//! The engine on the stream: reports come back to the session, a display that goes is named by
//! the report rule and no other, and a browser's round trip through the bridge (OA-DIF-025 to
//! OA-DIF-027).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_bridge::{serve, Notes};
use oa_display_demo::engine::Engine;
use oa_display_interface as dif;
use oa_display_kit::{DisplayUnderTest, Reply, SilenceShown};
use oa_display_kit_reference::{reference_display, synthetic_adaptation};
use oa_display_stream::websocket::{accept_key, read_frame_unmasked, Opcode};
use oa_display_stream::{
    serve_display, Came, Client, Config, FromEngine, IncomingKind, Polled, Server,
};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-demo-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "waited for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Ticks once and waits for the report of the frame to come back and be taken.
fn tick_and_wait_for_report(engine: &mut Engine) -> oa_display_demo::engine::Tick {
    let before = engine.report_counts().taken;
    let tick = engine.tick().unwrap();
    wait_for("a report", || {
        engine.pump();
        engine.report_counts().taken > before
    });
    tick
}

// REQ: OA-DIF-025
#[test]
fn a_display_on_the_stream_reports_each_frame_and_the_engine_takes_each_report_in_time() {
    let dir = scratch("reports");
    let socket = dir.join("s.sock");
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    let path = socket.clone();
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let display = std::thread::spawn(move || {
        let mut d = reference_display().unwrap();
        serve_display(&path, 1, &mut d, |_| !stop.load(Ordering::Acquire))
    });
    wait_for("the display", || !engine.server.connected().is_empty());
    for _ in 0..8 {
        let tick = tick_and_wait_for_report(&mut engine);
        assert!(!tick.not_presenting);
        assert_eq!(engine.missed(), 0);
    }
    let counts = engine.report_counts();
    assert_eq!((counts.taken, counts.on_time, counts.late), (8, 8, 0));
    assert_eq!(counts.refused, [0; 4]);
    assert!(engine.refusals.is_empty());
    done.store(true, Ordering::Release);
    drop(engine);
    assert_eq!(display.join().unwrap(), 8);
    let _ = std::fs::remove_dir_all(dir);
}

/// What the display of the next test says at each look at its clock: the frames it has been given, and
/// the notice, if one stands.
type Said = Arc<Mutex<(u64, Option<SilenceShown>)>>;

// Derivation: the limit of the scene's frames is 5 s. An engine that is replaced at once gives its first
// frame long before that; its numbers begin at 1 again, which is new (PRESENTATION_FRAME.md, section 8).
// With no engine the notice stands from 5 s after the last frame, with that age, whatever the display has
// tried in between, and it goes with the first frame of the next engine.
// REQ: OA-DIF-057
#[test]
fn a_display_connects_again_by_itself_and_says_the_picture_is_old_only_when_no_engine_comes() {
    let dir = scratch("again");
    let socket = dir.join("s.sock");
    let said = Said::default();
    let done = Arc::new(AtomicBool::new(false));
    let (path, tell, stop) = (socket.clone(), Arc::clone(&said), Arc::clone(&done));
    // The display is there before any engine.
    let display = std::thread::spawn(move || {
        let mut d = reference_display().unwrap();
        let began = Instant::now();
        let mut frames = 0;
        serve_display(&path, 1, &mut Counted(&mut d, &mut frames), |d| {
            d.0.at(u64::try_from(began.elapsed().as_nanos()).unwrap());
            *tell.lock().unwrap() = (*d.1, d.0.silence());
            !stop.load(Ordering::Acquire)
        })
    });
    let shown = || *said.lock().unwrap();
    let stands = || shown().1.unwrap().shown;
    wait_for("the words that no frame has come", || {
        shown().1.is_some_and(|now| now.shown)
    });
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    wait_for("the display", || !engine.server.connected().is_empty());
    for _ in 0..3 {
        tick_and_wait_for_report(&mut engine);
    }
    wait_for("the picture", || !stands());
    let before = shown().0;
    drop(engine);
    let broke = Instant::now();
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    wait_for("the display again", || {
        !engine.server.connected().is_empty()
    });
    engine.tick().unwrap();
    wait_for("the new engine's frame", || {
        assert!(
            !stands(),
            "the notice stood {:?} after the break",
            broke.elapsed()
        );
        shown().0 > before
    });
    drop(engine);
    let broke = Instant::now();
    wait_for("the notice", stands);
    let (waited, notice) = (broke.elapsed(), shown().1.unwrap());
    eprintln!(
        "the notice stood {waited:?} after the break, of age {} ns",
        notice.age_ns
    );
    assert!(waited > Duration::from_millis(4_000), "{waited:?}");
    assert!((5_000_000_000..6_000_000_000).contains(&notice.age_ns));
    assert!(notice.picture_kept);
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    wait_for("the display a third time", || {
        !engine.server.connected().is_empty()
    });
    assert!(stands(), "a connection is no frame");
    // Its first frame has the number of the last one taken, so it is the second that is new.
    for _ in 0..2 {
        engine.tick().unwrap();
    }
    wait_for("the picture again", || !stands());
    done.store(true, Ordering::Release);
    display.join().unwrap();
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

/// Publishes pictures to the displays of `server` for 7 s, each with the look of 2.1 s before, so that
/// every one is refused as too old.
fn publish_stale(server: &Server) {
    let (began, mut looks) = (Instant::now(), std::collections::VecDeque::new());
    while began.elapsed() < Duration::from_secs(7) {
        looks.push_back((Instant::now(), server.look()));
        while looks
            .front()
            .is_some_and(|(at, _)| at.elapsed() >= Duration::from_millis(2_100))
        {
            let (_, look) = looks.pop_front().unwrap();
            server.publish_served(b"too old", &look);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// Derivation: a picture refused as too old is no frame to the silence rule. While such pictures arrive, a
// display that has had none says that no frame has come, and one that has had a picture says from 5 s after
// it that the picture is not updating.
// REQ: OA-DIF-065, OA-DIF-046
#[test]
fn pictures_that_are_all_refused_as_too_old_leave_the_notice_standing() {
    let dir = scratch("stale");
    let socket = dir.join("s.sock");
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    let said = Said::default();
    let done = Arc::new(AtomicBool::new(false));
    let (path, tell, stop) = (socket.clone(), Arc::clone(&said), Arc::clone(&done));
    let display = std::thread::spawn(move || {
        let mut d = reference_display().unwrap();
        let began = Instant::now();
        let mut frames = 0;
        serve_display(&path, 1, &mut Counted(&mut d, &mut frames), |d| {
            d.0.at(u64::try_from(began.elapsed().as_nanos()).unwrap());
            *tell.lock().unwrap() = (*d.1, d.0.silence());
            !stop.load(Ordering::Acquire)
        })
    });
    let shown = || *said.lock().unwrap();
    let stands = || shown().1.is_some_and(|now| now.shown);
    wait_for("the display", || !engine.server.connected().is_empty());
    let sent = |engine: &Engine| engine.server.stats().iter().map(|s| s.sent).sum::<u64>();
    publish_stale(&engine.server);
    assert!(sent(&engine) > 20, "no pictures arrived");
    let (given, notice) = shown();
    assert_eq!(given, 0);
    assert!(stands() && notice.unwrap().age_ns == 0, "{notice:?}");

    for _ in 0..3 {
        tick_and_wait_for_report(&mut engine);
    }
    wait_for("the picture", || !stands());
    // What is said of the display is that of its last message but one.
    std::thread::sleep(Duration::from_millis(500));
    let (given, before) = (shown().0, sent(&engine));
    publish_stale(&engine.server);
    assert!(sent(&engine) > before + 20, "no pictures arrived");
    let (after, notice) = shown();
    assert_eq!(after, given);
    assert!(stands(), "{notice:?}");
    assert!(notice.unwrap().age_ns >= 5_000_000_000, "{notice:?}");
    done.store(true, Ordering::Release);
    display.join().unwrap();
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

/// A display that counts the frames it is given.
struct Counted<'a, D>(&'a mut D, &'a mut u64);

impl<D: DisplayUnderTest> DisplayUnderTest for Counted<'_, D> {
    fn present(&mut self, frame: &[u8]) -> Reply {
        *self.1 += 1;
        self.0.present(frame)
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        self.0.enter(entry)
    }
}

// REQ: OA-DIF-025
#[test]
fn a_display_that_disconnects_is_named_not_presenting_after_the_missed_report_limit_and_no_sooner()
{
    let dir = scratch("gone");
    let socket = dir.join("s.sock");
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    let path = socket.clone();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let display = std::thread::spawn(move || {
        let mut d = reference_display().unwrap();
        let mut client = oa_display_stream::Client::connect(&path, 1).unwrap();
        // Presents three frames and goes.
        let mut n = 0;
        while let Ok(Some(oa_display_stream::FromEngine::Frame { frame, .. })) = client.receive() {
            client.send_reply(&d.present(&frame)).unwrap();
            n += 1;
            if n == 3 {
                break;
            }
        }
        drop(client);
        stop.send(()).unwrap();
    });
    wait_for("the display", || !engine.server.connected().is_empty());
    for _ in 0..3 {
        tick_and_wait_for_report(&mut engine);
    }
    stopped.recv().unwrap();
    display.join().unwrap();
    wait_for("the disconnect", || {
        engine
            .pump()
            .iter()
            .any(|m| m.kind == IncomingKind::Disconnected)
            || engine.server.connected().is_empty()
    });
    // The missed-report rule is the one of a display that went quiet: the status stands in the
    // frame after the limit's worth of frames with no good report, and in none before.
    let limit = 4;
    for n in 1..=8u64 {
        let tick = engine.tick().unwrap();
        engine.pump();
        assert_eq!(tick.not_presenting, n > limit, "frame {n}");
    }
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-024
#[test]
fn a_slow_display_costs_the_session_nothing_and_loses_only_its_own_frames() {
    let dir = scratch("slow");
    let socket = dir.join("s.sock");
    let config = Config {
        queue_depth: 2,
        ..Config::default()
    };
    let mut engine = Engine::new(&socket, config).unwrap();
    // The cost of a frame with no display on the stream.
    let mut alone = Vec::new();
    for _ in 0..10 {
        alone.push(engine.tick().unwrap());
    }
    // A display that reads one frame and then nothing.
    let mut slow = oa_display_stream::Client::connect(&socket, 9).unwrap();
    wait_for("the display", || !engine.server.connected().is_empty());
    let mut with = Vec::new();
    // The scene's frames are small, so a display's socket buffer would take forty of them; a
    // frame of 100 KB follows each, the size of a frame of several hundred aircraft.
    let large = vec![0u8; 100 * 1024];
    for _ in 0..40 {
        with.push(engine.tick().unwrap());
        engine.server.publish(&large);
    }
    let mean = |v: &[oa_display_demo::engine::Tick],
                f: fn(&oa_display_demo::engine::Tick) -> u64| {
        v.iter().map(f).sum::<u64>() / v.len() as u64
    };
    let publish_max = with.iter().map(|t| t.publish_ns).max().unwrap();
    eprintln!(
        "session step: mean {} ns alone, {} ns with a slow display; publish: mean {} ns, max {} ns; frames of {} bytes",
        mean(&alone, |t| t.step_ns),
        mean(&with, |t| t.step_ns),
        mean(&with, |t| t.publish_ns),
        publish_max,
        with[0].bytes
    );
    let s = engine.server.stats()[0];
    eprintln!(
        "slow display: offered {}, sent {}, dropped {}",
        s.offered, s.sent, s.dropped
    );
    // Its two queued frames and the one in the write are all it has; the rest are dropped.
    assert_eq!(s.offered, 81, "the newest as it connected, and 80 after it");
    assert!(s.dropped >= 30, "dropped {}", s.dropped);
    assert!(publish_max < 50_000_000, "publish {publish_max} ns");
    // It is told on the next frame it reads.
    let mut told = 0u64;
    while told == 0 {
        match slow.receive().unwrap().expect("a frame") {
            oa_display_stream::FromEngine::Frame { skipped, .. } => told += u64::from(skipped),
            oa_display_stream::FromEngine::Newest { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the two sessions are the same and step in turn, so what the machine does meanwhile falls
// on both. Their medians may differ by the machine's noise, which half as much again and 1 ms allow; a
// step that waited for the display once would wait for the write timeout, 200 ms.
// REQ: OA-DIF-055
#[test]
fn a_hung_display_is_dropped_and_counted_and_the_step_takes_the_time_it_takes_with_none() {
    let dir = scratch("hung");
    let config = Config {
        queue_depth: 2,
        write_timeout: Duration::from_millis(200),
        ..Config::default()
    };
    let mut alone = Engine::new(&dir.join("alone.sock"), config).unwrap();
    let path = dir.join("hung.sock");
    let mut hung = Engine::new(&path, config).unwrap();
    // It says hello and never reads.
    let _display = oa_display_stream::Client::connect(&path, 9).unwrap();
    wait_for("the display", || !hung.server.connected().is_empty());
    // A frame of 100 KB follows each of the scene's small ones, so that the socket's buffer fills.
    let large = vec![0u8; 100 * 1024];
    let cost = |engine: &mut Engine| {
        let tick = engine.tick().unwrap();
        let began = std::time::Instant::now();
        engine.server.publish(&large);
        let large = u64::try_from(began.elapsed().as_nanos()).unwrap();
        tick.step_ns + tick.publish_ns + large
    };
    let (mut without, mut with) = (Vec::new(), Vec::new());
    for _ in 0..40 {
        without.push(cost(&mut alone));
        with.push(cost(&mut hung));
    }
    without.sort_unstable();
    with.sort_unstable();
    let (without, with, longest) = (without[20], with[20], with[39]);
    eprintln!("step and publish: median {without} ns with no display, {with} ns with one hung, longest {longest} ns");
    assert!(
        with < without + without / 2 + 1_000_000,
        "{with} ns against {without} ns"
    );
    wait_for("the hung display to be dropped", || {
        hung.server.connected().is_empty()
    });
    let stats = hung.server.stats()[0];
    assert!(!stats.connected);
    assert!(stats.dropped > 0, "{stats:?}");
    drop((alone, hung));
    let _ = std::fs::remove_dir_all(dir);
}

/// A WebSocket client of the bridge: the handshake, and masked frames out.
struct Page {
    stream: TcpStream,
}

impl Page {
    fn open(port: u16) -> Page {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        write!(
            stream,
            "GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        .unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(head.contains(&accept_key(key)));
        Page { stream }
    }

    fn say(&mut self, text: &str) {
        let mask = [1u8, 2, 3, 4];
        let mut out = vec![0x81, 0x80 | u8::try_from(text.len()).unwrap()];
        out.extend_from_slice(&mask);
        out.extend(text.bytes().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.stream.write_all(&out).unwrap();
    }

    fn hear(&mut self) -> String {
        let (opcode, payload) = read_frame_unmasked(&mut self.stream)
            .unwrap_or_else(|e| panic!("the bridge sent the page nothing within 30 s: {e}"));
        assert_eq!(opcode, Opcode::Text);
        String::from_utf8(payload).unwrap()
    }
}

// REQ: OA-DIF-027
#[test]
fn a_page_on_the_bridge_is_sent_the_frames_and_its_report_and_entry_reach_the_engine() {
    let dir = scratch("page");
    let socket = dir.join("s.sock");
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let notes = Arc::new(Notes::default());
    let (n, s) = (Arc::clone(&notes), socket.clone());
    let adaptation = Arc::new(synthetic_adaptation().unwrap());
    std::thread::spawn(move || serve(&listener, &s, &n, &adaptation));
    // The page itself is served on /.
    let mut get = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(get, "GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut body = String::new();
    get.read_to_string(&mut body).unwrap();
    assert!(body.starts_with("HTTP/1.1 200"));
    assert!(body.contains("<canvas"));
    let mut page = Page::open(port);
    wait_for("the bridge's display", || {
        !engine.server.connected().is_empty()
    });
    let tick = engine.tick().unwrap();
    let frame = page.hear();
    assert!(frame.starts_with("{\"t\":\"frame\""), "{frame}");
    assert!(frame.contains(&format!("\"seq\":{}", tick.sequence)));
    // The frame has tracks and the report rows of the reference display's lists.
    assert!(frame.contains("\"tracks\":[["));
    // The page drew it: the report goes back and the engine takes it on time.
    page.say(&format!("{{\"t\":\"drawn\",\"seq\":{}}}", tick.sequence));
    assert!(page.hear().starts_with("{\"t\":\"reported\""));
    wait_for("the report", || {
        engine.pump();
        engine.report_counts().taken == 1
    });
    let counts = engine.report_counts();
    assert_eq!((counts.taken, counts.on_time), (1, 1));
    // An entry: the engine reads it as a request with the number the page gave.
    page.say("{\"t\":\"enter\",\"kind\":2,\"key\":4096}");
    assert!(page
        .hear()
        .starts_with("{\"t\":\"sent\",\"display_seq\":1,\"kind\":2"));
    wait_for("the entry", || {
        engine.pump();
        !engine.peek_entries().is_empty()
    });
    let entry = engine.take_entries().remove(0);
    assert_eq!((entry.display_seq, entry.kind), (1, 2));
    assert!(entry.read.is_ok());
    // An entry the interface does not take is not sent.
    page.say("{\"t\":\"enter\",\"kind\":9999}");
    assert!(page.hear().starts_with("{\"t\":\"notsent\""));
    // A page that says it drew a frame the bridge never sent is not answered with a report.
    page.say("{\"t\":\"drawn\",\"seq\":424242}");
    drop(page);
    drop(engine);
    let _ = dif::REPORT_MAGIC;
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the page's connection is to the bridge, which outlives the engine: the page hears that the
// engine is gone, an entry made then is not sent and is not held for the next engine, and the next
// engine's frame comes on the same connection. A page opened then has that frame at once, with its age.
// REQ: OA-DIF-057, OA-DIF-059
#[test]
fn a_page_stays_over_a_switch_and_an_entry_made_with_no_engine_is_said_not_to_be_sent() {
    let dir = scratch("page-switch");
    let socket = dir.join("s.sock");
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (path, adaptation) = (socket.clone(), Arc::new(synthetic_adaptation().unwrap()));
    std::thread::spawn(move || serve(&listener, &path, &Arc::default(), &adaptation));
    let mut page = Page::open(port);
    let connected = |engine: &Engine| !engine.server.connected().is_empty();
    wait_for("the bridge's display", || connected(&engine));
    engine.tick().unwrap();
    assert!(page.hear().starts_with("{\"t\":\"frame\""));
    drop(engine);
    assert_eq!(page.hear(), "{\"t\":\"link\",\"up\":false}");
    page.say("{\"t\":\"enter\",\"kind\":1}");
    assert_eq!(
        page.hear(),
        "{\"t\":\"notsent\",\"why\":\"no engine is connected\"}"
    );
    let mut engine = Engine::new(&socket, Config::default()).unwrap();
    assert_eq!(page.hear(), "{\"t\":\"link\",\"up\":true}");
    wait_for("the bridge's display again", || connected(&engine));
    let tick = engine.tick().unwrap();
    let frame = page.hear();
    assert!(frame.starts_with("{\"t\":\"frame\""));
    assert!(frame.contains("\"late_ns\":\"0\""));
    let newest = Page::open(port).hear();
    assert!(newest.contains(&format!("\"seq\":{}", tick.sequence)));
    assert!(!newest.contains("\"late_ns\":\"0\""), "{newest}");
    engine.pump();
    assert!(engine.peek_entries().is_empty());
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-026
#[test]
fn the_kit_through_the_stream_gives_the_verdicts_it_gives_in_process_and_no_frame_is_lost() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/kit");
    let run = oa_display_demo::check::compare(&dir).unwrap();
    assert!(
        run.same(),
        "{}\n---\n{}",
        run.in_process,
        run.through_stream
    );
    assert!(!run.failed);
    assert_eq!(run.dropped(), 0);
    assert!(run
        .through_stream
        .contains("18 passed, 0 failed, 2 not checkable"));
    // 128 frames handed over (24, the 34 of the aural scenarios, the 10 of the degraded scenario, the 6 of the os_faults scenario, the 13 of the four silence scenarios, the 9 of the power_shed scenario and the 21 of the six marked emergency scenarios:
    // 3 of emergency_7700_then_mark, 5 of emergency_details_handoff, 3 of emergency_mark_end_squawking, 3 of emergency_mark_no_code, 3 of emergency_mark_then_7700 and 4 of emergency_mark_track_lost), the 2 of the missing_entry_records scenario, the 1 of the crowded scenario the 4 of the switch_answers scenario, the 2 of the sector_list scenario and the 2 of the switch_over scenario, all presented through the stream.
    assert_eq!(run.presented, 128);
}

/// Keeps the count of the frames it is told it was not sent.
#[derive(Default)]
struct Told(u32);

impl DisplayUnderTest for Told {
    fn skipped(&mut self, frames: u32) {
        self.0 += frames;
    }

    fn present(&mut self, _frame: &[u8]) -> Reply {
        Reply::default()
    }
}

// Derivation: a frame over the server's limit and then one under it: a display run by `serve_display` is
// told of the one before it is given the other.
// REQ: OA-DIF-024
#[test]
fn a_display_that_serve_display_runs_is_told_the_frames_it_was_not_sent() {
    let dir = scratch("told");
    let socket = dir.join("s.sock");
    let config = Config {
        max_frame: 1000,
        ..Config::default()
    };
    let server = Server::bind(&socket, config).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let (path, stop) = (socket.clone(), Arc::clone(&done));
    let display = std::thread::spawn(move || {
        let mut told = Told::default();
        let frames = serve_display(&path, 1, &mut told, |_| !stop.load(Ordering::Acquire));
        (frames, told.0)
    });
    wait_for("the display", || !server.connected().is_empty());
    server.publish(&[0; 1001]);
    server.publish(b"next");
    wait_for("the frame", || server.stats()[0].sent == 1);
    std::thread::sleep(Duration::from_millis(500));
    done.store(true, Ordering::Release);
    assert_eq!(display.join().unwrap(), (1, 1));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// The next text the bridge sends `page`, of any length.
fn hear_long(page: &mut Page) -> String {
    let mut head = [0u8; 2];
    page.stream.read_exact(&mut head).unwrap();
    assert_eq!(head, [0x81, 127], "a text of over 64 KiB");
    let mut length = [0u8; 8];
    page.stream.read_exact(&mut length).unwrap();
    let mut text = vec![0; usize::try_from(u64::from_be_bytes(length)).unwrap()];
    page.stream.read_exact(&mut text).unwrap();
    String::from_utf8(text).unwrap()
}

/// `frame` with 10,000 tracks, 32,768 conflict alerts and 32,706 sounds: the counts of the frame that no
/// display had when the limit was 4 MiB.
fn crowded(frame: &[u8]) -> Vec<u8> {
    let (mut frame, _) = dif::decode(frame).unwrap();
    let track = frame.tracks[0];
    frame.tracks = (1..=10_000u32)
        .map(|key| dif::TrackRecord {
            key,
            lat_e7: track.lat_e7 + i32::try_from(key % 100).unwrap() * 100_000,
            lon_e7: track.lon_e7 + i32::try_from(key / 100).unwrap() * 100_000,
            ..track
        })
        .collect();
    let start_ns = frame.header.engine_time_ns;
    frame.alerts = (0..32_768u32)
        .map(|at| dif::AlertRecord {
            net: dif::NET_CONFLICT_ALERT,
            key_a: at % 10_000 + 1,
            key_b: 10_001 + at,
            start_ns,
            grade: 3,
            rank: u16::try_from(at).unwrap(),
            text: dif::Text::from_str_clipped("ABCDEFGHIJKLMNOPQRSTUVWXABCDEFGHIJKLMNOPQRSTUV").0,
            ..dif::AlertRecord::default()
        })
        .collect();
    frame.aural = frame
        .alerts
        .iter()
        .take(32_706)
        .map(|alert| dif::AuralEvent {
            kind: dif::AURAL_CONFLICT_ALERT,
            net: alert.net,
            key_a: alert.key_a,
            key_b: alert.key_b,
            key_c: 0,
            alert_start_ns: start_ns,
            grade: alert.grade,
            phase: dif::AURAL_START,
            stop_reason: dif::AURAL_NO_STOP,
            start_ns,
        })
        .collect();
    let mut bytes = Vec::new();
    dif::encode(&frame, &mut bytes).unwrap();
    bytes
}

// Derivation: the frame is longer than the 4 MiB a reader took. Each of the three readers of the stream is
// given it: the client and the polled reader give its bytes, and the bridge gives the page its every alert.
// The page is sent no sounds by the bridge, so they are counted in what the two others give.
// REQ: OA-DIF-023, OA-DIF-024, OA-DIF-027
#[test]
fn a_frame_of_over_4_mib_reaches_a_client_a_polled_reader_and_the_page_whole() {
    let dir = scratch("crowded");
    let mut engine = Engine::new(&dir.join("e.sock"), Config::default()).unwrap();
    let mut first = Client::connect(&dir.join("e.sock"), 1).unwrap();
    wait_for("the display", || !engine.server.connected().is_empty());
    engine.tick().unwrap();
    let Some(FromEngine::Frame { frame, .. }) = first.receive().unwrap() else {
        panic!("a frame");
    };
    let frame = crowded(&frame);
    assert!(frame.len() > 4_600_000, "{}", frame.len());

    let socket = dir.join("s.sock");
    let server = Server::bind(&socket, Config::default()).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (path, adaptation) = (socket.clone(), Arc::new(synthetic_adaptation().unwrap()));
    std::thread::spawn(move || serve(&listener, &path, &Arc::default(), &adaptation));
    let mut page = Page::open(port);
    page.stream
        .set_read_timeout(Some(Duration::from_secs(300)))
        .unwrap();
    let mut client = Client::connect(&socket, 2).unwrap();
    let mut polled = Polled::new(&socket, 3);
    assert_eq!(polled.look(Instant::now()), Some(Came::Up));
    wait_for("the three displays", || server.connected().len() == 3);
    server.publish(&frame);

    let Some(FromEngine::Frame { frame: got, .. }) = client.receive().unwrap() else {
        panic!("a frame");
    };
    let mut also = None;
    wait_for("the polled reader's frame", || {
        if let Some(Came::Said(FromEngine::Frame { frame, .. })) = polled.look(Instant::now()) {
            also = Some(frame);
        }
        also.is_some()
    });
    for got in [got, also.unwrap()] {
        assert!(got == frame, "the bytes published, whole");
        let (read, _) = dif::decode(&got).unwrap();
        assert_eq!((read.alerts.len(), read.aural.len()), (32_768, 32_706));
    }
    let said = hear_long(&mut page);
    let (_, alerts) = said.split_once("\"alerts\":[").unwrap();
    let (alerts, _) = alerts.split_once("],\"statuses\":[").unwrap();
    assert_eq!(alerts.matches('[').count(), 32_768);
    drop(server);
    drop(engine);
    let _ = std::fs::remove_dir_all(dir);
}
