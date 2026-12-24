//! The web demo's bridge: one loopback port that serves the page and, on `/ws`, a WebSocket for
//! it. For each page the bridge is a display of the engine's stream: the frames it reads are drawn
//! with the reference display (the session's scope state, `oa-display-kit-reference`), the page
//! is sent what was placed, and when the page says it has drawn the frame the bridge sends the
//! engine the report, timed from the frame's arrival to the page's word. The page's entries become
//! entry requests.
//!
//! A browser can speak neither a Unix socket nor this crate's stream, so the bridge is the one
//! place a loopback TCP socket is used. It binds to 127.0.0.1 and serves no file but its page.

use crate::json::{field_str, field_u64, quote};
use oa_display_interface as dif;
use oa_display_kit::DisplayUnderTest;
use oa_display_stream::websocket::{handshake_reply, read_frame, write_frame, Opcode};
use oa_display_stream::{Client, FromEngine, CONNECT_EVERY};
use oa_reference_adapter::{encode_report, refusal_words, Adaptation, Drawn, ReferenceDisplay};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The page: one file, with its style and script in it; it loads nothing.
pub const PAGE: &str = include_str!("../web/index.html");
/// Frames drawn and waiting for the page's word, at most.
const PENDING_MAX: usize = 8;
/// The position the browser display claims.
const POSITION: u32 = 1;

/// What the engine says to the pages beside the frames: what it took of their entries and
/// reports. Each page reads from the place it had reached.
#[derive(Default)]
pub struct Notes {
    lines: Mutex<Vec<String>>,
}

impl Notes {
    pub fn push(&self, line: String) {
        lock(&self.lines).push(line);
    }

    fn from(&self, at: usize) -> Vec<String> {
        lock(&self.lines).get(at..).unwrap_or_default().to_vec()
    }

    fn len(&self) -> usize {
        lock(&self.lines).len()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Serves the page and its WebSocket on `listener` until the process ends; each connection has a
/// thread of its own. `socket` is the engine's stream.
pub fn serve(
    listener: &TcpListener,
    socket: &Path,
    notes: &Arc<Notes>,
    adaptation: &Arc<Adaptation>,
) {
    for stream in listener.incoming().flatten() {
        let socket: PathBuf = socket.to_path_buf();
        let notes = Arc::clone(notes);
        let adaptation = Arc::clone(adaptation);
        std::thread::spawn(move || {
            let _ = connection(stream, &socket, &notes, &adaptation);
        });
    }
}

/// The head of an HTTP request: up to the blank line, and no more than 8 KiB.
fn read_head(stream: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= 8192 || stream.read(&mut byte)? == 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn connection(
    mut stream: TcpStream,
    socket: &Path,
    notes: &Arc<Notes>,
    adaptation: &Adaptation,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let head = read_head(&mut stream)?;
    let target = head
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("GET "))
        .and_then(|l| l.split(' ').next())
        .unwrap_or("");
    match target {
        "/" | "/index.html" => {
            let body = PAGE.as_bytes();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src ws://127.0.0.1:*\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            stream.write_all(body)
        }
        "/ws" => match handshake_reply(&head) {
            Some(reply) => {
                stream.write_all(reply.as_bytes())?;
                stream.set_read_timeout(None)?;
                page_session(stream, socket, notes, adaptation)
            }
            None => stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ),
        },
        _ => stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    }
}

/// A frame drawn, waiting for the page to say it has drawn it.
struct Pending {
    sequence: u64,
    arrived: Instant,
    /// How long before that the engine had made it, when it was not sent as it was made.
    late_ns: u64,
    engine_time_ns: i64,
    report: dif::PresentationReport,
}

/// The state the two threads of a page share.
struct Shared {
    /// The engine's stream, while there is one.
    out: Mutex<Option<Client>>,
    /// The page has gone.
    gone: AtomicBool,
    ws: Mutex<TcpStream>,
    pending: Mutex<VecDeque<Pending>>,
    next_request: Mutex<u64>,
}

/// A time by a clock of this program, in nanoseconds.
fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// Sends the engine what `say` says; false when no engine is connected or it did not take it.
fn tell_engine(shared: &Shared, say: impl FnOnce(&mut Client) -> io::Result<()>) -> bool {
    lock(&shared.out)
        .as_mut()
        .is_some_and(|client| say(client).is_ok())
}

fn send_text(shared: &Shared, text: &str) -> io::Result<()> {
    write_frame(&mut *lock(&shared.ws), Opcode::Text, text.as_bytes())
}

/// One page: this thread reads the engine's frames and sends the page what was placed, and a
/// second reads the page's words. When the stream ends the page stays, and is told; the bridge
/// connects again until an engine is there (`docs/interface/STREAM.md`, section 4).
fn page_session(
    stream: TcpStream,
    socket: &Path,
    notes: &Arc<Notes>,
    adaptation: &Adaptation,
) -> io::Result<()> {
    let mut display = ReferenceDisplay::new(adaptation).map_err(io::Error::other)?;
    let shared = Arc::new(Shared {
        out: Mutex::new(None),
        gone: AtomicBool::new(false),
        ws: Mutex::new(stream.try_clone()?),
        pending: Mutex::new(VecDeque::new()),
        next_request: Mutex::new(0),
    });
    let from_page = Arc::clone(&shared);
    let mut page = stream;
    let reader = std::thread::spawn(move || page_words(&mut page, &from_page));
    let mut seen = notes.len();
    let mut result = Ok(());
    let mut lost = false;
    let began = Instant::now();
    while result.is_ok() && !shared.gone.load(Ordering::SeqCst) {
        if let Ok(mut client) = Client::connect(socket, POSITION) {
            *lock(&shared.out) = client.try_clone().ok();
            // The reports of the old engine's frames mean nothing to this one.
            lock(&shared.pending).clear();
            if std::mem::take(&mut lost) {
                result = send_text(&shared, "{\"t\":\"link\",\"up\":true}");
            }
            while result.is_ok() && !shared.gone.load(Ordering::SeqCst) {
                let Ok(Some(message)) = client.receive() else {
                    lost = true;
                    break;
                };
                display.at(nanos(began.elapsed()));
                let (skipped, frame, late_ns) = match message {
                    FromEngine::Frame { skipped, frame } => (skipped, frame, None),
                    FromEngine::Newest { late_ns, frame } => (0, frame, Some(late_ns)),
                    _ => continue,
                };
                let taken = take_frame(&shared, &mut display, skipped, &frame, late_ns);
                result = taken.and_then(|()| {
                    let lines = notes.from(seen);
                    seen += lines.len();
                    lines.iter().try_for_each(|line| send_text(&shared, line))
                });
            }
            *lock(&shared.out) = None;
            if lost && result.is_ok() {
                result = send_text(&shared, "{\"t\":\"link\",\"up\":false}");
            }
        }
        std::thread::sleep(CONNECT_EVERY);
    }
    let _ = lock(&shared.ws).shutdown(std::net::Shutdown::Both);
    let _ = reader.join();
    result
}

/// Draws a frame and sends the page what was placed, or tells the engine and the page that the frame
/// was refused. The engine's newest frame, made `late_ns` ago, is passed over when the display has shown it
/// or a later one. An error is the page's.
fn take_frame(
    shared: &Shared,
    display: &mut ReferenceDisplay,
    skipped: u32,
    frame: &[u8],
    late_ns: Option<u64>,
) -> io::Result<()> {
    let arrived = Instant::now();
    let drawn = match late_ns {
        None => display.draw(frame),
        Some(late_ns) => match display.draw_late(frame, late_ns) {
            Ok(None) => return Ok(()),
            Ok(Some(drawn)) => Ok(drawn),
            Err(why) => Err(why),
        },
    };
    let late_ns = late_ns.unwrap_or(0);
    let Ok(drawn) = drawn else {
        let words = dif::decode(frame)
            .err()
            .map_or_else(|| "FRAME NOT DRAWN".to_owned(), refusal_words);
        tell_engine(shared, |engine| engine.send_refused(&words));
        return send_text(
            shared,
            &format!("{{\"t\":\"refused\",\"words\":{}}}", quote(&words)),
        );
    };
    // The frame is waiting for its report before the page is sent it: a page that answers at once
    // must find it, or its report is dropped unanswered.
    let json = frame_json(&drawn, skipped, late_ns, &lock(&shared.pending));
    {
        let mut pending = lock(&shared.pending);
        if pending.len() >= PENDING_MAX {
            pending.pop_front();
        }
        pending.push_back(Pending {
            sequence: drawn.frame.header.sequence,
            arrived,
            late_ns,
            engine_time_ns: drawn.frame.header.engine_time_ns,
            report: drawn.report,
        });
    }
    send_text(shared, &json)
}

/// What the page sends: that it drew a frame, or an entry.
fn page_words(page: &mut TcpStream, shared: &Arc<Shared>) {
    while let Ok((opcode, payload)) = read_frame(page) {
        match opcode {
            Opcode::Close => break,
            Opcode::Ping => {
                let _ = write_frame(&mut *lock(&shared.ws), Opcode::Pong, &payload);
            }
            Opcode::Text => {
                let text = String::from_utf8_lossy(&payload);
                let sent = match field_str(&text, "t") {
                    Some("drawn") => field_u64(&text, "seq").map(|s| report_drawn(shared, s)),
                    Some("enter") => Some(make_entry(shared, &text)),
                    _ => None,
                };
                if let Some(Err(_)) = sent {
                    break;
                }
            }
            Opcode::Binary | Opcode::Pong => {}
        }
    }
    shared.gone.store(true, Ordering::SeqCst);
    if let Some(client) = lock(&shared.out).as_ref() {
        client.close();
    }
    let _ = lock(&shared.ws).shutdown(std::net::Shutdown::Both);
}

/// The page has drawn frame `sequence`: the report goes to the engine, timed from the frame's
/// arrival at the bridge to the page's word.
fn report_drawn(shared: &Shared, sequence: u64) -> io::Result<()> {
    let found = {
        let mut pending = lock(&shared.pending);
        pending
            .iter()
            .position(|p| p.sequence == sequence)
            .and_then(|at| pending.remove(at))
    };
    let Some(mut p) = found else { return Ok(()) };
    let took = i64::try_from(p.arrived.elapsed().as_nanos()).unwrap_or(i64::MAX);
    let late = i64::try_from(p.late_ns).unwrap_or(i64::MAX);
    p.report.visible_ns = p.engine_time_ns.saturating_add(late).saturating_add(took);
    let bytes =
        encode_report(&p.report).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if !tell_engine(shared, |engine| engine.send_report(&bytes)) {
        return Ok(());
    }
    send_text(
        shared,
        &format!(
            "{{\"t\":\"reported\",\"seq\":{sequence},\"took_us\":{}}}",
            took / 1000
        ),
    )
}

/// An entry of the page as a request: the kind, and one address when the page gives one.
fn make_entry(shared: &Shared, text: &str) -> io::Result<()> {
    let kind = field_u64(text, "kind")
        .and_then(|k| u16::try_from(k).ok())
        .unwrap_or(0);
    let args = field_u64(text, "key")
        .and_then(|k| u32::try_from(k).ok())
        .map(|k| vec![dif::Arg::U32(k)])
        .unwrap_or_default();
    let display_seq = {
        let mut next = lock(&shared.next_request);
        *next += 1;
        *next
    };
    let request = dif::EntryRequest {
        display_seq,
        kind,
        flags: 0,
        position: 0,
        principal: [0; 8],
        args,
    };
    let mut bytes = Vec::new();
    match dif::encode_request(&request, &mut bytes) {
        // An entry no engine took is not held for the next one: the controller is told.
        Ok(()) if !tell_engine(shared, |engine| engine.send_request(&bytes)) => send_text(
            shared,
            "{\"t\":\"notsent\",\"why\":\"no engine is connected\"}",
        ),
        Ok(()) => send_text(
            shared,
            &format!("{{\"t\":\"sent\",\"display_seq\":{display_seq},\"kind\":{kind}}}"),
        ),
        Err(e) => send_text(
            shared,
            &format!("{{\"t\":\"notsent\",\"why\":{}}}", quote(e.reason())),
        ),
    }
}

/// What the page is sent of a frame: the tracks, the alerts and statuses, and the rows of the
/// lists as the reference display placed them.
fn frame_json(drawn: &Drawn, skipped: u32, late_ns: u64, waiting: &VecDeque<Pending>) -> String {
    let f = &drawn.frame;
    let mut out = format!(
        "{{\"t\":\"frame\",\"seq\":{},\"engine_ns\":{},\"limit_ns\":\"{}\",\"late_ns\":\"{late_ns}\",\"skipped\":{skipped},\"waiting\":{},\"tracks\":[",
        f.header.sequence,
        f.header.engine_time_ns,
        f.facts.map_or(0, |facts| facts.frozen_limit_ns),
        waiting.len()
    );
    for (i, t) in f.tracks.iter().enumerate() {
        let call = String::from_utf8_lossy(&t.callsign).trim().to_owned();
        let sep = if i == 0 { "" } else { "," };
        out.push_str(&format!(
            "{sep}[{},{},{},{}]",
            t.key,
            t.lat_e7,
            t.lon_e7,
            quote(&call)
        ));
    }
    out.push_str("],\"alerts\":[");
    for (i, a) in f.alerts.iter().enumerate() {
        let sep = if i == 0 { "" } else { "," };
        out.push_str(&format!(
            "{sep}[{},{},{},{},{}]",
            a.net,
            a.key_a,
            a.key_b,
            a.grade,
            quote(a.text.as_str())
        ));
    }
    out.push_str("],\"statuses\":[");
    for (i, s) in f.statuses.iter().enumerate() {
        let sep = if i == 0 { "" } else { "," };
        out.push_str(&format!("{sep}[{},{}]", s.kind, quote(s.text.as_str())));
    }
    out.push_str("],\"rows\":[");
    for (i, r) in drawn.report.rows.iter().enumerate() {
        let sep = if i == 0 { "" } else { "," };
        out.push_str(&format!("{sep}[{},{}]", r.list, r.index));
    }
    let presented = drawn
        .report
        .items
        .iter()
        .filter(|i| i.outcome == dif::OUTCOME_PRESENTED)
        .count();
    out.push_str(&format!(
        "],\"items\":{},\"presented\":{presented}}}",
        drawn.report.items.len()
    ));
    out
}
