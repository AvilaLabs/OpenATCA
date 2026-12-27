//! The display's end of the stream, and the engine-side stand-in that lets the conformance kit
//! test a display through it.
//!
//! For each frame a display sends the entry requests it made, oldest first, and then one closing
//! message: its report, or the words of a refusal. The engine side of the kit reads up to the
//! closing message, so a reply is whole.

use crate::choose::Choice;
use crate::codec::{
    decode_silence, encode_silence, read_message, write_message, Kind, ReadError,
    DEFAULT_MAX_MESSAGE, HELLO_MAGIC, HELLO_VERSION, PLAIN_VERSION,
};
use crate::server::{IncomingKind, Server};
use oa_display_kit::{dif, DisplayUnderTest, Reply, SilenceShown};
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

/// A display connected to an engine's socket.
pub struct Client {
    stream: UnixStream,
}

/// One message from the engine.
#[derive(Debug, PartialEq, Eq)]
pub enum FromEngine {
    /// A frame, and how many frames the engine dropped for this display since the last it sent.
    Frame { skipped: u32, frame: Vec<u8> },
    /// The engine's newest frame, which it had made `late_ns` before it sent it to a display that had just
    /// connected.
    Newest { late_ns: u64, frame: Vec<u8> },
    /// An entry to make, as an encoded request (the conformance kit's).
    Drive(Vec<u8>),
    /// The display's clock reads this many nanoseconds from now on (the conformance kit's).
    Clock(u64),
    /// Say what the display shows of the silence rule (the conformance kit's).
    Ask,
    /// Its term and whether it serves.
    Standing { term: u64, serves: bool },
    /// A frame in `term`, with the counter the display had sent before the engine asked whether it may
    /// serve.
    ServedFrame {
        term: u64,
        counter: u64,
        skipped: u32,
        frame: Vec<u8>,
    },
    /// [`FromEngine::Newest`] in `term`.
    ServedNewest {
        term: u64,
        late_ns: u64,
        frame: Vec<u8>,
    },
}

impl Client {
    /// Connects to the socket at `path` as the display at `position` and says hello, as a display of one
    /// engine that judges no frame (stream version 2).
    pub fn connect(path: &Path, position: u32) -> io::Result<Client> {
        Self::hello(path, position, PLAIN_VERSION)
    }

    /// Connects as a display of the newest version, which is told who serves. The engine takes it for a
    /// display once [`Client::send_beat`] has been called.
    pub fn connect_served(path: &Path, position: u32) -> io::Result<Client> {
        Self::hello(path, position, HELLO_VERSION)
    }

    pub fn send_beat(&mut self, counter: u64, highest_term: u64) -> io::Result<()> {
        let parts: [&[u8]; 2] = [&counter.to_le_bytes(), &highest_term.to_le_bytes()];
        write_message(&mut self.stream, Kind::Beat, &parts)
    }

    fn hello(path: &Path, position: u32, version: u16) -> io::Result<Client> {
        let mut stream = UnixStream::connect(path)?;
        write_message(
            &mut stream,
            Kind::Hello,
            &[
                &HELLO_MAGIC,
                &version.to_le_bytes(),
                &position.to_le_bytes(),
            ],
        )?;
        Ok(Client { stream })
    }

    /// A second handle on the same stream, for a thread that writes while another reads.
    pub fn try_clone(&self) -> io::Result<Client> {
        Ok(Client {
            stream: self.stream.try_clone()?,
        })
    }

    /// Ends the stream, for every handle on it.
    pub fn close(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    pub(crate) fn into_stream(self) -> UnixStream {
        self.stream
    }

    /// Waits for the engine's next message; `None` when the engine closed the stream.
    pub fn receive(&mut self) -> io::Result<Option<FromEngine>> {
        loop {
            match read_message(&mut self.stream, DEFAULT_MAX_MESSAGE) {
                Ok((kind, body)) => {
                    // The engine sends nothing else; a message of another kind is passed over.
                    if let Some(said) = from_engine(kind, body)? {
                        return Ok(Some(said));
                    }
                }
                Err(ReadError::Closed) => return Ok(None),
                Err(ReadError::Io(e)) => return Err(e),
                Err(ReadError::Length(_) | ReadError::Kind(_)) => {
                    return Err(io::Error::from(io::ErrorKind::InvalidData))
                }
            }
        }
    }

    pub fn send_request(&mut self, request: &[u8]) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Request, &[request])
    }

    pub fn send_report(&mut self, report: &[u8]) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Report, &[report])
    }

    pub fn send_refused(&mut self, words: &str) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Refused, &[words.as_bytes()])
    }

    /// Answers a question of the silence rule: what the display shows, or that it states nothing.
    pub fn send_silence(&mut self, shown: Option<SilenceShown>) -> io::Result<()> {
        write_message(&mut self.stream, Kind::Silence, &[&encode_silence(shown)])
    }

    /// Answers a frame as the kit's trait gives it: the entries, then the report or the refusal.
    pub fn send_reply(&mut self, reply: &Reply) -> io::Result<()> {
        for entry in &reply.entries {
            self.send_request(entry)?;
        }
        match (&reply.refused, &reply.report) {
            (Some(words), _) => self.send_refused(words),
            (None, Some(report)) => self.send_report(report),
            // A frame answered with neither is a refusal with no words.
            (None, None) => self.send_refused(""),
        }
    }
}

/// A message of `kind` as what an engine says; none for a kind that only a display sends.
pub(crate) fn from_engine(kind: Kind, body: Vec<u8>) -> io::Result<Option<FromEngine>> {
    let short = || io::Error::from(io::ErrorKind::InvalidData);
    Ok(Some(match kind {
        Kind::Frame => FromEngine::Frame {
            skipped: u32::from_le_bytes(*body.first_chunk().ok_or_else(short)?),
            frame: body.get(4..).unwrap_or_default().to_vec(),
        },
        Kind::Newest => {
            let (late, frame) = body.split_first_chunk().ok_or_else(short)?;
            FromEngine::Newest {
                late_ns: u64::from_le_bytes(*late),
                frame: frame.to_vec(),
            }
        }
        Kind::Drive => FromEngine::Drive(body),
        Kind::Clock => {
            let ns = <[u8; 8]>::try_from(body.as_slice()).map_err(|_| short())?;
            FromEngine::Clock(u64::from_le_bytes(ns))
        }
        Kind::Ask => FromEngine::Ask,
        Kind::Standing => {
            let (term, serves) = body.split_first_chunk().ok_or_else(short)?;
            let &[serves @ (0 | 1)] = serves else {
                return Err(short());
            };
            FromEngine::Standing {
                term: u64::from_le_bytes(*term),
                serves: serves == 1,
            }
        }
        Kind::ServedFrame => {
            let (term, rest) = body.split_first_chunk().ok_or_else(short)?;
            let (counter, rest) = rest.split_first_chunk().ok_or_else(short)?;
            let (skipped, frame) = rest.split_first_chunk().ok_or_else(short)?;
            FromEngine::ServedFrame {
                term: u64::from_le_bytes(*term),
                counter: u64::from_le_bytes(*counter),
                skipped: u32::from_le_bytes(*skipped),
                frame: frame.to_vec(),
            }
        }
        Kind::ServedNewest => {
            let (term, rest) = body.split_first_chunk().ok_or_else(short)?;
            let (late, frame) = rest.split_first_chunk().ok_or_else(short)?;
            FromEngine::ServedNewest {
                term: u64::from_le_bytes(*term),
                late_ns: u64::from_le_bytes(*late),
                frame: frame.to_vec(),
            }
        }
        _ => return Ok(None),
    }))
}

/// How often a display that is not connected tries to connect (`docs/interface/STREAM.md`, section 4),
/// and how long [`serve_display`] waits for a message before it lets its caller look at the clock.
pub const CONNECT_EVERY: Duration = Duration::from_millis(100);

/// The path of the engine a display hears, or of each of two.
#[derive(Clone, Debug)]
pub struct Paths(pub(crate) Vec<PathBuf>);

impl Paths {
    /// The engine at `first` and, when there is a second, the one at `also`.
    pub fn new(first: &Path, also: Option<&Path>) -> Self {
        Paths(
            [Some(first), also]
                .into_iter()
                .flatten()
                .map(Path::to_owned)
                .collect(),
        )
    }
}

impl<P: AsRef<Path> + ?Sized> From<&P> for Paths {
    fn from(path: &P) -> Self {
        Paths::new(path.as_ref(), None)
    }
}

/// The choice of a display with the real time it is told in, and what it is handed on.
pub(crate) struct Heard {
    pub(crate) choice: Choice,
    start: Instant,
    /// Frames each engine dropped before frames that were not taken.
    skipped: [u32; 2],
}

impl Heard {
    pub(crate) fn new(paths: usize, start: Instant) -> Self {
        Self {
            choice: Choice::new(paths, 0),
            start,
            skipped: [0; 2],
        }
    }

    pub(crate) fn ns(&self, at: Instant) -> u64 {
        let since = at.saturating_duration_since(self.start);
        u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
    }

    /// What the display is given of what engine `i` `said`, at `now`: a frame it takes as a frame, and
    /// nothing for one it does not.
    pub(crate) fn said(&mut self, i: usize, said: FromEngine, now: Instant) -> Option<FromEngine> {
        let now = self.ns(now);
        let held = self.skipped.get_mut(i)?;
        match said {
            FromEngine::Standing { term, serves } => {
                self.choice.standing(i, term, serves, now);
                None
            }
            FromEngine::ServedFrame {
                term,
                counter,
                skipped,
                frame,
            } => {
                let skipped = held.saturating_add(skipped);
                let taken = self.choice.frame(i, term, Some(counter), now).is_ok();
                *held = if taken { 0 } else { skipped };
                taken.then_some(FromEngine::Frame { skipped, frame })
            }
            FromEngine::ServedNewest {
                term,
                late_ns,
                frame,
            } => {
                let taken = self.choice.frame(i, term, None, now).is_ok();
                taken.then_some(FromEngine::Newest { late_ns, frame })
            }
            said => Some(said),
        }
    }
}

/// What a thread that keeps a display connected hands on.
enum Link {
    /// The stream is up; the display answers on this handle.
    Up(Client),
    /// What the engine said, and when it came.
    Said(FromEngine, Instant),
    /// There is no stream: it ended, or a try found no engine.
    Down,
}

/// Runs `display` against the engine at a path, or the engines at two: each frame it takes (OA-DIF-065) is
/// presented and answered, each entry an engine drives is made and its request sent. When a stream ends, or
/// no engine is there yet, it connects again until one is. `each` is called when a message has come, before
/// the display is given it, and at least every [`CONNECT_EVERY`] when none has: there the caller gives the
/// display its clock and has it say what it shows of the silence, and ends the run with `false`. The newest
/// frame an engine gives as the display connects is presented when it is new to the display. An entry that
/// goes to no engine, or to one that is lost or gone on for before a frame gives its result, is told to the
/// display ([`DisplayUnderTest::entry_without_result`]). Returns the number of frames presented.
pub fn serve_display<D: DisplayUnderTest>(
    paths: impl Into<Paths>,
    position: u32,
    display: &mut D,
    mut each: impl FnMut(&mut D) -> bool,
) -> u64 {
    let paths = paths.into().0;
    // One message waits at most, so a display that is slow stays behind at the engine, which drops
    // its old frames and counts them.
    let (tell, link) = sync_channel(1);
    let mut heard = Heard::new(paths.len(), Instant::now());
    for (i, to) in paths.into_iter().enumerate() {
        let tell = tell.clone();
        std::thread::spawn(move || keep_connected(i, &to, position, &tell));
    }
    drop(tell);
    let mut engines: [Option<Client>; 2] = [None, None];
    let (mut taken, mut two) = (Taken::default(), false);
    loop {
        let came = link.recv_timeout(CONNECT_EVERY);
        if !each(display) || matches!(came, Err(RecvTimeoutError::Disconnected)) {
            break;
        }
        let now = Instant::now();
        let mut message = None;
        match came {
            Ok((i, Link::Up(client))) => {
                heard.choice.up(i);
                if let Some(engine) = engines.get_mut(i) {
                    *engine = Some(client);
                }
            }
            Ok((i, Link::Down)) => {
                heard.choice.down(i, heard.ns(now));
                if let Some(engine) = engines.get_mut(i) {
                    *engine = None;
                }
                lose(&mut taken.open, |to| to == i, display);
            }
            Ok((i, Link::Said(said, at))) => {
                message = heard.said(i, said, now).map(|said| (i, said, at))
            }
            Err(_) => {}
        }
        beat(&mut heard, &mut engines);
        let states = heard.choice.two(heard.ns(now));
        if states != two {
            two = states;
            display.two_engines(two);
        }
        if let Some((i, message, at)) = message {
            let entries = heard.choice.entries(heard.ns(now));
            answer(&mut engines, i, entries, display, message, at, &mut taken);
        }
    }
    engines.iter().flatten().for_each(Client::close);
    taken.presented
}

/// What a display has taken so far, and what it still waits for.
#[derive(Default)]
struct Taken {
    presented: u64,
    /// The entries sent that no frame has given the result of.
    open: Vec<Open>,
}

/// An entry sent to engine `to`.
struct Open {
    to: usize,
    number: u64,
    request: Vec<u8>,
}

/// Tells the display of the entries sent to an engine that `gone` names, which wait no more.
fn lose(open: &mut Vec<Open>, gone: impl Fn(usize) -> bool, display: &mut impl DisplayUnderTest) {
    for lost in open.extract_if(.., |entry| gone(entry.to)) {
        display.entry_without_result(&lost.request, true);
    }
}

/// What a frame of engine `i` that the display took says of the entries that wait: those it gives the result
/// of are done, and those sent to the other engine are lost with it. A frame is read only while one waits.
fn settle(open: &mut Vec<Open>, i: usize, frame: &[u8], display: &mut impl DisplayUnderTest) {
    if open.is_empty() {
        return;
    }
    if let Ok((picture, _)) = dif::decode(frame) {
        let waits = [dif::ENTRY_RECORDING, dif::ENTRY_RECORDING_LATE];
        open.retain(|entry| {
            !picture.entries.iter().any(|result| {
                result.channel == dif::ENTRY_CHANNEL_CONSOLE
                    && result.entry_seq == entry.number
                    && !waits.contains(&result.state)
            })
        });
    }
    lose(open, |to| to != i, display);
}

/// Sends each engine its beat when one is due. A stream that does not take it is closed.
fn beat(heard: &mut Heard, engines: &mut [Option<Client>; 2]) {
    let now = heard.ns(Instant::now());
    for (i, engine) in engines.iter_mut().enumerate() {
        let Some(client) = engine else { continue };
        if let Some((counter, term)) = heard.choice.beat(i, now) {
            if client.send_beat(counter, term).is_err() {
                client.close();
            }
        }
    }
}

/// How long an answer may wait for an engine to take it, so that one that hangs holds up nothing of the
/// other.
const SEND_WAIT: Duration = Duration::from_millis(500);

/// Connects to the engine at `path` again and again, and hands on what it says, until nobody listens.
/// It has a thread of its own, since the connection to an engine that hangs may wait for ever.
fn keep_connected(i: usize, path: &Path, position: u32, tell: &SyncSender<(usize, Link)>) {
    loop {
        if let Ok(mut client) = Client::connect_served(path, position) {
            let answers = client.try_clone();
            let bounded = client.stream.set_write_timeout(Some(SEND_WAIT));
            if let (Ok(answers), Ok(())) = (answers, bounded) {
                if tell.send((i, Link::Up(answers))).is_err() {
                    return;
                }
                while let Ok(Some(message)) = client.receive() {
                    let said = Link::Said(message, Instant::now());
                    if tell.send((i, said)).is_err() {
                        return;
                    }
                }
            }
        }
        if tell.send((i, Link::Down)).is_err() {
            return;
        }
        std::thread::sleep(CONNECT_EVERY);
    }
}

/// Answers what engine `i` said. The report goes to it, and the entries made at a frame to the engine
/// `entries` go to.
fn answer(
    engines: &mut [Option<Client>; 2],
    i: usize,
    entries: Option<usize>,
    display: &mut impl DisplayUnderTest,
    message: FromEngine,
    at: Instant,
    taken: &mut Taken,
) {
    let mut shown = None;
    let reply = match message {
        FromEngine::Frame { skipped, frame } => {
            if skipped > 0 {
                display.skipped(skipped);
            }
            let reply = display.present(&frame);
            shown = Some(frame);
            Some(reply)
        }
        FromEngine::Newest { late_ns, frame } => {
            let waited = u64::try_from(at.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let reply = display.present_late(&frame, late_ns.saturating_add(waited));
            shown = Some(frame);
            reply
        }
        FromEngine::Clock(ns) => {
            display.at(ns);
            None
        }
        said => {
            let Some(Some(client)) = engines.get_mut(i) else {
                return;
            };
            let sent = match said {
                FromEngine::Ask => client.send_silence(display.silence()),
                FromEngine::Drive(bytes) => match dif::decode_request(&bytes) {
                    Ok(entry) => match display.enter(&entry) {
                        Some(request) => client.send_request(&request),
                        None => client.send_refused(""),
                    },
                    Err(e) => client.send_refused(e.reason()),
                },
                // What is not handed on by [`Heard`].
                _ => Ok(()),
            };
            return ended_unless(sent, client);
        }
    };
    let Some(mut reply) = reply else {
        return;
    };
    taken.presented += 1;
    if let Some(frame) = shown {
        settle(&mut taken.open, i, &frame, display);
    }
    for request in std::mem::take(&mut reply.entries) {
        let to = entries.and_then(|to| Some((to, engines.get_mut(to)?.as_mut()?)));
        let sent = to.and_then(|(to, client)| {
            let sent = client.send_request(&request);
            let went = sent.is_ok();
            ended_unless(sent, client);
            went.then_some(to)
        });
        let Some(to) = sent else {
            display.entry_without_result(&request, false);
            continue;
        };
        // One that does not read as a request is the engine's to refuse, and no frame will answer it.
        if let Ok(read) = dif::decode_request(&request) {
            let number = read.display_seq;
            taken.open.push(Open {
                to,
                number,
                request,
            });
        }
    }
    if let Some(Some(client)) = engines.get_mut(i) {
        ended_unless(client.send_reply(&reply), client);
    }
}

/// Closes a stream that did not take the whole of a message: the engine would read the next one as the
/// rest of it. The stream's thread tells of the end and connects again.
fn ended_unless(sent: io::Result<()>, client: &Client) {
    if sent.is_err() {
        client.close();
    }
}

/// How long [`StreamDisplay`] waits for a display before it gives the kit nothing.
const REPLY_WAIT: Duration = Duration::from_secs(10);

/// A display on a [`Server`], as the kit's [`DisplayUnderTest`]: the frame goes out on the
/// stream, and the reply is what the display sends back. The checks do not change, so the kit's
/// verdicts through the stream are those of the display in process.
pub struct StreamDisplay<'a> {
    server: &'a Server,
    display: u64,
    held: Vec<crate::server::Incoming>,
}

impl<'a> StreamDisplay<'a> {
    /// The kit's view of the display with id `display` on `server`.
    pub fn new(server: &'a Server, display: u64) -> Self {
        Self {
            server,
            display,
            held: Vec::new(),
        }
    }

    /// Waits for the display's next message of this display's, or `None` at the deadline or when
    /// the display is gone.
    fn next_message(&mut self, deadline: Instant) -> Option<(IncomingKind, Vec<u8>)> {
        loop {
            self.server.take_incoming(&mut self.held);
            if let Some(at) = self.held.iter().position(|m| m.display == self.display) {
                let m = self.held.remove(at);
                return match m.kind {
                    IncomingKind::Disconnected => None,
                    kind => Some((kind, m.bytes)),
                };
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

impl DisplayUnderTest for StreamDisplay<'_> {
    fn present(&mut self, frame: &[u8]) -> Reply {
        let mut reply = Reply::default();
        self.server.publish(frame);
        let deadline = Instant::now() + REPLY_WAIT;
        while let Some((kind, bytes)) = self.next_message(deadline) {
            match kind {
                IncomingKind::Request => reply.entries.push(bytes),
                IncomingKind::Report => {
                    reply.report = Some(bytes);
                    break;
                }
                IncomingKind::Refused => {
                    reply.refused = Some(String::from_utf8_lossy(&bytes).into_owned());
                    break;
                }
                IncomingKind::Silence | IncomingKind::Connected | IncomingKind::Disconnected => {}
            }
        }
        reply
    }

    fn at(&mut self, mono_ns: u64) {
        // In order with the frames: the display reads the clock before the frame that follows it.
        self.server.clock(self.display, mono_ns);
    }

    fn silence(&mut self) -> Option<SilenceShown> {
        if !self.server.ask(self.display) {
            return None;
        }
        let deadline = Instant::now() + REPLY_WAIT;
        loop {
            // An entry the display sent and nothing asked for is not the answer.
            if let (IncomingKind::Silence, bytes) = self.next_message(deadline)? {
                return decode_silence(&bytes).flatten();
            }
        }
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        dif::encode_request(entry, &mut bytes).ok()?;
        if !self.server.drive(self.display, &bytes) {
            return None;
        }
        let deadline = Instant::now() + REPLY_WAIT;
        match self.next_message(deadline)? {
            (IncomingKind::Request, request) => Some(request),
            _ => None,
        }
    }
}
