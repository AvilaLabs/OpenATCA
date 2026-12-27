//! A display that hears two engines (OA-DIF-065), with real servers and the real clock.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_kit::{dif, DisplayUnderTest, Reply};
use oa_display_stream::{
    read_message, serve_display, write_message, Came, Config, FromEngine, IncomingKind, Kind,
    Paths, Polled, Server,
};
use std::io::Read;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-two-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

fn engine(path: &Path, term: u64, serves: bool) -> Server {
    let server = Server::bind(path, Config::default()).unwrap();
    server.set_standing(term, serves);
    server
}

#[track_caller]
fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Frame(Vec<u8>),
    Two(bool),
    /// An entry with no result: its request, and whether it was sent.
    NoResult(Vec<u8>, bool),
}

/// The request a display makes at the frame of `sequence`.
fn request(sequence: u64) -> Vec<u8> {
    let request = dif::EntryRequest {
        display_seq: sequence,
        kind: dif::request_kind::SIGN_OUT,
        args: vec![dif::Arg::U32(1)],
        position: 1,
        principal: *b"C000\0\0\0\0",
        flags: 0,
    };
    let mut bytes = Vec::new();
    dif::encode_request(&request, &mut bytes).unwrap();
    bytes
}

/// The bytes of the frame of `sequence` that gives the result of each entry of `answered`.
fn pictured(sequence: u64, answered: &[u64]) -> Vec<u8> {
    let mut picture = dif::PresentationFrame::default();
    picture.header.sequence = sequence;
    picture.entries = answered
        .iter()
        .map(|&entry_seq| dif::EntryResult {
            entry_seq,
            channel: dif::ENTRY_CHANNEL_CONSOLE,
            state: dif::ENTRY_ACCEPTED,
            ..Default::default()
        })
        .collect();
    let mut bytes = Vec::new();
    dif::encode(&picture, &mut bytes).unwrap();
    bytes
}

/// A display that answers a frame with the frame as its report and one entry that names it: a request with
/// the sequence of a frame that reads as one, and the frame's bytes otherwise.
struct Recorder(Sender<Seen>);

impl DisplayUnderTest for Recorder {
    fn present(&mut self, frame: &[u8]) -> Reply {
        let _ = self.0.send(Seen::Frame(frame.to_vec()));
        Reply {
            report: Some(frame.to_vec()),
            entries: vec![dif::decode(frame).map_or_else(
                |_| frame.to_vec(),
                |(picture, _)| request(picture.header.sequence),
            )],
            refused: None,
        }
    }

    fn two_engines(&mut self, serving: bool) {
        let _ = self.0.send(Seen::Two(serving));
    }

    fn entry_without_result(&mut self, request: &[u8], sent: bool) {
        let _ = self.0.send(Seen::NoResult(request.to_vec(), sent));
    }
}

/// A display on the engines at `paths`, on a thread of its own, until it is dropped.
struct Display {
    seen: Receiver<Seen>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<u64>>,
}

impl Display {
    fn on(first: &Path, second: &Path) -> Self {
        let (tell, seen) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (paths, stopped) = (Paths::new(first, Some(second)), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            serve_display(paths, 1, &mut Recorder(tell), |_| {
                !stopped.load(Ordering::SeqCst)
            })
        });
        Display {
            seen,
            stop,
            thread: Some(thread),
        }
    }

    #[track_caller]
    fn next(&self) -> Seen {
        self.seen.recv_timeout(Duration::from_secs(20)).unwrap()
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn frame(of: &[u8]) -> Seen {
    Seen::Frame(of.to_vec())
}

/// The requests and reports `server` was sent since the last call, once `count` have come.
#[track_caller]
fn said(server: &Server, count: usize) -> Vec<(IncomingKind, Vec<u8>)> {
    let mut came = Vec::new();
    wait_for("what the display says", || {
        let mut some = Vec::new();
        server.take_incoming(&mut some);
        let own = |kind| matches!(kind, IncomingKind::Request | IncomingKind::Report);
        came.extend(
            some.into_iter()
                .filter(|m| own(m.kind))
                .map(|m| (m.kind, m.bytes)),
        );
        came.len() >= count
    });
    came
}

fn answered(of: &[u8]) -> [(IncomingKind, Vec<u8>); 2] {
    [
        (IncomingKind::Request, of.to_vec()),
        (IncomingKind::Report, of.to_vec()),
    ]
}

// Derivation: an engine held between its look and its frame may have lost its seat meanwhile. The
// display's counter went on rising, so the frame carries one that is too old; a counter read at the
// write would be a new one. With another engine heard in a higher term it is refused by that too.
// REQ: OA-DIF-065
#[test]
fn an_engine_held_after_its_look_is_not_shown_and_one_of_an_older_term_is_told() {
    let dir = folder("held");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let a = engine(&a_path, 1, true);
    let display = Display::on(&a_path, &b_path);
    wait_for("a display", || a.connected().len() == 1);
    // With one engine heard and not both, the display waits a second.
    std::thread::sleep(Duration::from_millis(1_100));
    let look = a.look();
    std::thread::sleep(Duration::from_secs(3));
    a.publish_served(b"old", &look);
    a.publish(b"new");
    assert_eq!(display.next(), frame(b"new"));

    let b = engine(&b_path, 2, false);
    wait_for("the term", || a.highest_term() == 2);
    let look = a.look();
    a.publish_served(b"of term 1", &look);
    assert_eq!(said(&a, 2), answered(b"new"));
    b.set_standing(2, true);
    b.publish(b"of term 2");
    assert_eq!(display.next(), frame(b"of term 2"));
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-065
#[test]
fn a_switch_goes_over_at_the_new_engines_first_frame_and_entries_go_with_it() {
    let dir = folder("switch");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let (a, b) = (engine(&a_path, 1, true), engine(&b_path, 1, false));
    let display = Display::on(&a_path, &b_path);
    wait_for("both", || {
        a.connected().len() == 1 && b.connected().len() == 1
    });
    // Until both have said their standing, or a second is over, the display takes nothing.
    std::thread::sleep(Duration::from_millis(1_100));
    a.publish(b"a1");
    assert_eq!(display.next(), frame(b"a1"));
    assert_eq!(said(&a, 2), answered(b"a1"));
    // One that does not serve sends nothing, keeps its displays and counts.
    b.publish(b"withheld");
    assert_eq!(b.stats()[0].withheld, 1);

    b.set_standing(2, true);
    b.publish(b"b1");
    assert_eq!(display.next(), frame(b"b1"));
    assert_eq!(said(&b, 2), answered(b"b1"));
    // The old engine has not heard that it lost and sends on.
    a.publish(b"a2");
    b.publish(b"b2");
    assert_eq!(display.next(), frame(b"b2"));
    assert_eq!(said(&b, 2), answered(b"b2"));
    assert_eq!(said(&a, 0), []);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-065
#[test]
fn of_two_that_serve_in_one_term_one_is_shown_no_entry_leaves_and_it_is_stated() {
    let dir = folder("two");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let a = engine(&a_path, 3, true);
    let display = Display::on(&a_path, &b_path);
    wait_for("a", || a.connected().len() == 1);
    std::thread::sleep(Duration::from_millis(1_100));
    a.publish(b"a1");
    assert_eq!(display.next(), frame(b"a1"));
    assert_eq!(said(&a, 2), answered(b"a1"));

    let b = engine(&b_path, 3, true);
    assert_eq!(display.next(), Seen::Two(true));
    b.publish(b"b1");
    a.publish(b"a2");
    assert_eq!(display.next(), frame(b"a2"));
    assert_eq!(display.next(), Seen::NoResult(b"a2".to_vec(), false));
    // The report alone: the entry went to neither.
    assert_eq!(said(&a, 1), answered(b"a2")[1..]);
    assert_eq!(said(&b, 0), []);
    b.set_standing(3, false);
    assert_eq!(display.next(), Seen::Two(false));
    a.publish(b"a3");
    assert_eq!(display.next(), frame(b"a3"));
    assert_eq!(said(&a, 2), answered(b"a3"));
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the display enters at each frame. The entry of frame 1 is answered by frame 2 and said no more
// of. That of frame 2 has no result when the other engine's frame is taken, and that of frame 3, sent to that
// one, none when it ends.
// REQ: OA-DIF-065
#[test]
fn an_entry_with_no_result_from_an_engine_that_is_lost_is_told_to_the_display() {
    let dir = folder("lost-entry");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let (a, b) = (engine(&a_path, 1, true), engine(&b_path, 1, false));
    let display = Display::on(&a_path, &b_path);
    wait_for("both", || {
        a.connected().len() == 1 && b.connected().len() == 1
    });
    std::thread::sleep(Duration::from_millis(1_100));
    let first = pictured(1, &[]);
    a.publish(&first);
    assert_eq!(display.next(), Seen::Frame(first.clone()));
    assert_eq!(said(&a, 2)[0].1, request(1));
    let second = pictured(2, &[1]);
    a.publish(&second);
    assert_eq!(display.next(), Seen::Frame(second.clone()));
    assert_eq!(said(&a, 2)[0].1, request(2));

    b.set_standing(2, true);
    let third = pictured(3, &[]);
    b.publish(&third);
    assert_eq!(display.next(), Seen::Frame(third.clone()));
    assert_eq!(display.next(), Seen::NoResult(request(2), true));
    assert_eq!(said(&b, 2)[0].1, request(3));
    drop(b);
    assert_eq!(display.next(), Seen::NoResult(request(3), true));
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: an engine that hangs takes a connection, or has one, and says nothing. A display that read
// its engines in turn would wait on it for ever.
// REQ: OA-DIF-065
#[test]
fn an_engine_that_hangs_holds_up_nothing_of_the_other() {
    let dir = folder("hung");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let hung = UnixListener::bind(&b_path).unwrap();
    let a = engine(&a_path, 1, true);
    let display = Display::on(&a_path, &b_path);
    let (_held, _) = hung.accept().unwrap();
    wait_for("a", || a.connected().len() == 1);
    std::thread::sleep(Duration::from_millis(1_100));
    for n in 0..20u8 {
        a.publish(&[n]);
        assert_eq!(display.next(), frame(&[n]));
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-065
#[test]
fn the_highest_term_is_kept_when_both_go_and_the_older_comes_back_first() {
    let dir = folder("breaks");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let (a, b) = (engine(&a_path, 2, true), engine(&b_path, 1, false));
    let display = Display::on(&a_path, &b_path);
    wait_for("both", || {
        a.connected().len() == 1 && b.connected().len() == 1
    });
    // Until both have said their standing, or a second is over, the display takes nothing.
    std::thread::sleep(Duration::from_millis(1_100));
    a.publish(b"a1");
    assert_eq!(display.next(), frame(b"a1"));
    // The entry made at it has gone: one that finds no engine would be told to the display.
    assert_eq!(said(&a, 2), answered(b"a1"));
    drop((a, b));

    let b = engine(&b_path, 1, true);
    wait_for("b", || b.connected().len() == 1);
    assert_eq!(b.highest_term(), 2);
    b.publish(b"of term 1");
    // Its newest frame, given to the next that connects, is refused as its frames are.
    std::thread::sleep(Duration::from_millis(500));
    let a = engine(&a_path, 2, true);
    wait_for("a", || a.connected().len() == 1);
    a.publish(b"a2");
    assert_eq!(display.next(), frame(b"a2"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Looks at `display` until `done`, and gives the frames and breaks of it in order.
#[track_caller]
fn look_until(display: &mut Polled, mut done: impl FnMut(&[Came]) -> bool) -> Vec<Came> {
    let mut came = Vec::new();
    wait_for("the display", || {
        while let Some(one) = display.look(Instant::now()) {
            if matches!(one, Came::Down | Came::Said(FromEngine::Frame { .. })) {
                came.push(one);
            }
        }
        done(&came)
    });
    came
}

fn is_frame(came: Option<&Came>, of: &[u8]) -> bool {
    matches!(came, Some(Came::Said(FromEngine::Frame { frame, .. })) if frame == of)
}

// REQ: OA-DIF-065
#[test]
fn a_display_on_one_thread_says_that_its_engine_changed_and_enters_at_the_new_one() {
    let dir = folder("polled");
    let (a_path, b_path) = (dir.join("a"), dir.join("b"));
    let (a, b) = (engine(&a_path, 1, true), engine(&b_path, 1, false));
    let mut display = Polled::new(Paths::new(&a_path, Some(&b_path)), 1);
    let start = Instant::now();
    look_until(&mut display, |_| {
        start.elapsed() > Duration::from_millis(1_100)
            && a.connected().len() == 1
            && b.connected().len() == 1
    });
    a.publish(b"a1");
    look_until(&mut display, |came| is_frame(came.last(), b"a1"));
    assert!(display.send(Kind::Request, b"entry"));
    assert_eq!(said(&a, 1)[0].1, b"entry");
    b.set_standing(2, true);
    b.publish(b"b1");
    let came = look_until(&mut display, |came| is_frame(came.last(), b"b1"));
    assert_eq!(came[0], Came::Down);
    assert!(display.send(Kind::Request, b"entry"));
    assert_eq!(said(&b, 1)[0].1, b"entry");
    let _ = std::fs::remove_dir_all(dir);
}

/// One message as its bytes on the wire.
fn wire(stream: &mut UnixStream, length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).unwrap();
    bytes
}

// Derivation: the bytes of versions 1 and 2 as `docs/interface/STREAM.md` section 2 gives them, so a
// display built before is served as before by an engine that has a seat.
// REQ: OA-DIF-065
#[test]
fn a_display_of_version_1_or_2_is_sent_the_bytes_it_was() {
    let dir = folder("old");
    let path = dir.join("s");
    let server = engine(&path, 7, true);
    server.publish(b"abc");
    let hello = |version: u8| {
        let mut stream = UnixStream::connect(&path).unwrap();
        write_message(&mut stream, Kind::Hello, &[b"OADS", &[version, 0], &[0; 4]]).unwrap();
        stream
    };
    let (mut one, mut two) = (hello(1), hello(2));
    wait_for("two displays", || server.connected().len() == 2);
    server.set_standing(8, true);
    server.publish(b"xy");
    let next = [7, 0, 0, 0, 2, 0, 0, 0, 0, b'x', b'y'];
    assert_eq!(wire(&mut one, 11), next);
    let newest = wire(&mut two, 16);
    assert_eq!(newest[..5], [12, 0, 0, 0, 10]);
    assert_eq!(newest[13..], *b"abc");
    assert_eq!(wire(&mut two, 11), next);
    // A display of version 2 sends no beat: one ends it.
    write_message(&mut two, Kind::Beat, &[&[1; 16]]).unwrap();
    wait_for("its end", || server.connected().len() == 1);
    assert!(read_message(&mut two, 64).is_err());
    let _ = std::fs::remove_dir_all(dir);
}
