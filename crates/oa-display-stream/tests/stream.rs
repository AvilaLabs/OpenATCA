//! The local stream: the framing, the bounds on a display's queue, what a slow display costs, and
//! what the engine sees of a display that goes (OA-DIF-023 to OA-DIF-025).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_kit::SilenceShown;
use oa_display_stream::websocket::{accept_key, base64, sha1};
use oa_display_stream::{
    decode_silence, encode_silence, read_message, write_message, Client, Config, FromEngine,
    IncomingKind, Kind, ReadError, Server, DEFAULT_MAX_MESSAGE,
};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A socket path in a directory of this test's own.
fn socket(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("oa-stream-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    (dir.join("s.sock"), dir)
}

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

fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

// REQ: OA-DIF-023
#[test]
fn a_message_is_its_length_its_kind_and_its_payload_and_no_other_length_is_read() {
    let mut wire = Vec::new();
    write_message(&mut wire, Kind::Frame, &[&[1, 2], &[3]]).unwrap();
    assert_eq!(wire, [4, 0, 0, 0, 2, 1, 2, 3]);
    let (kind, body) = read_message(&mut wire.as_slice(), 16).unwrap();
    assert_eq!((kind, body), (Kind::Frame, vec![1, 2, 3]));
    // Over the reader's limit: refused before any of the message is read.
    let mut over = &[255u8, 255, 255, 127, 2][..];
    assert!(matches!(
        read_message(&mut over, 1024),
        Err(ReadError::Length(_))
    ));
    assert_eq!(over.len(), 1, "the kind byte was not read");
    // A length of zero cannot hold the kind.
    assert!(matches!(
        read_message(&mut &[0u8, 0, 0, 0][..], 16),
        Err(ReadError::Length(0))
    ));
    // A kind this version does not define.
    assert!(matches!(
        read_message(&mut &[1u8, 0, 0, 0, 99][..], 16),
        Err(ReadError::Kind(99))
    ));
    // Closed between messages, and torn inside one.
    assert!(matches!(
        read_message(&mut &[][..], 16),
        Err(ReadError::Closed)
    ));
    assert!(matches!(
        read_message(&mut &[9u8, 0, 0, 0, 2, 1][..], 16),
        Err(ReadError::Io(_))
    ));
    assert!(matches!(
        read_message(&mut &[1u8, 0][..], 16),
        Err(ReadError::Io(_))
    ));
}

// REQ: OA-DIF-023
#[test]
fn every_display_is_sent_every_frame_whole_and_in_order() {
    let (path, dir) = socket("order");
    let server = Server::bind(&path, Config::default()).unwrap();
    let mut a = Client::connect(&path, 1).unwrap();
    let mut b = Client::connect(&path, 2).unwrap();
    wait_for("two displays", || server.connected().len() == 2);
    let frames: Vec<Vec<u8>> = (0u8..3).map(|n| vec![n; 1000 + usize::from(n)]).collect();
    for f in &frames {
        server.publish(f);
    }
    for client in [&mut a, &mut b] {
        for f in &frames {
            let Some(FromEngine::Frame { skipped, frame }) = client.receive().unwrap() else {
                panic!("a frame");
            };
            assert_eq!((skipped, &frame), (0, f));
        }
    }
    let stats = server.stats();
    assert_eq!(stats.len(), 2);
    let mut positions: Vec<_> = stats.iter().map(|s| s.position).collect();
    positions.sort_unstable();
    assert_eq!(positions, [1, 2]);
    assert!(stats.iter().all(|s| s.offered == 3 && s.dropped == 0));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a killed engine leaves its socket file with nothing listening. A listener that never
// accepts is an engine that hangs: its queue still takes the connection, so it lives.
// REQ: OA-DIF-055
#[test]
fn a_dead_engines_path_is_taken_over_and_one_that_answers_or_is_no_socket_is_left() {
    let (path, dir) = socket("path");
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists(), "the dead engine's socket is still there");
    let server = Server::bind(&path, Config::default()).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o600
    );
    // The engine that lives keeps its path, and goes on serving.
    let refused = |path: &std::path::Path| {
        let error = Server::bind(path, Config::default()).err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        error.to_string()
    };
    assert!(refused(&path).ends_with("an engine that lives answers there"));
    let mut client = Client::connect(&path, 1).unwrap();
    wait_for("a display", || server.connected().len() == 1);
    server.publish(b"frame");
    assert!(matches!(
        client.receive().unwrap(),
        Some(FromEngine::Frame { .. })
    ));
    let hung = dir.join("hung.sock");
    let _never_accepts = std::os::unix::net::UnixListener::bind(&hung).unwrap();
    assert!(refused(&hung).ends_with("an engine that lives answers there"));
    let file = dir.join("file");
    std::fs::write(&file, b"kept").unwrap();
    assert!(refused(&file).ends_with("a file that is not a socket is there"));
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    let left = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(left, 3, "no name of an attempt is left behind");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-023
#[test]
fn what_a_display_sends_comes_back_with_its_kind_and_a_display_that_is_not_one_is_not_taken() {
    let (path, dir) = socket("back");
    let server = Server::bind(&path, Config::default()).unwrap();
    let mut client = Client::connect(&path, 7).unwrap();
    client.send_request(b"request").unwrap();
    client.send_report(b"report").unwrap();
    client.send_refused("words").unwrap();
    let mut got = Vec::new();
    wait_for("four messages", || {
        server.take_incoming(&mut got);
        got.len() >= 4
    });
    let kinds: Vec<_> = got.iter().map(|m| m.kind).collect();
    assert_eq!(
        kinds,
        [
            IncomingKind::Connected,
            IncomingKind::Request,
            IncomingKind::Report,
            IncomingKind::Refused
        ]
    );
    assert_eq!(got[2].bytes, b"report");
    // Something that does not say hello is dropped without a display being made of it.
    let mut stranger = std::os::unix::net::UnixStream::connect(&path).unwrap();
    write_message(&mut stranger, Kind::Hello, &[b"NOPE", &[1, 0], &[0; 4]]).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(server.connected().len(), 1);
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-024
#[test]
fn a_slow_display_loses_its_own_frames_and_is_told_how_many_and_the_others_lose_none() {
    let (path, dir) = socket("slow");
    let config = Config {
        queue_depth: 3,
        ..Config::default()
    };
    let server = Server::bind(&path, config).unwrap();
    let mut fast = Client::connect(&path, 1).unwrap();
    let mut slow = Client::connect(&path, 2).unwrap();
    wait_for("two displays", || server.connected().len() == 2);
    // The fast display says when it has each frame, and the next is published only then, so it
    // never falls behind however loaded the machine is.
    let (took, taken) = std::sync::mpsc::channel::<()>();
    let fast_thread = std::thread::spawn(move || {
        let mut n = 0u32;
        while let Some(FromEngine::Frame { skipped, .. }) = fast.receive().unwrap() {
            assert_eq!(skipped, 0);
            n += 1;
            let _ = took.send(());
            if n == 200 {
                break;
            }
        }
        // It stays connected, or the server would forget its counts before they are read.
        (n, fast)
    });
    // 200 frames of 256 KiB offered at once: far more than a socket buffer and a queue of 3 hold
    // for a display that reads none of them.
    let frame = vec![7u8; 256 * 1024];
    let mut longest = Duration::ZERO;
    for _ in 0..200 {
        let t = Instant::now();
        server.publish(&frame);
        longest = longest.max(t.elapsed());
        taken
            .recv_timeout(Duration::from_secs(20))
            .expect("the fast display took the frame");
    }
    let (had, _fast) = fast_thread.join().unwrap();
    assert_eq!(had, 200);
    let stats = server.stats();
    // The displays are told apart by the position each said it was.
    let f = *stats.iter().find(|s| s.position == 1).unwrap();
    let s = *stats.iter().find(|s| s.position == 2).unwrap();
    assert_eq!((f.offered, f.dropped), (200, 0));
    assert_eq!(s.offered, 200);
    assert!(s.dropped > 100, "the slow display lost {}", s.dropped);
    assert!(
        s.sent + s.dropped + 4 >= 200,
        "every frame is sent, dropped, queued or in the write"
    );
    // It is told how many it missed with the next frame it takes.
    let mut told = 0u64;
    while told < s.dropped {
        let Some(FromEngine::Frame { skipped, .. }) = slow.receive().unwrap() else {
            panic!("a frame");
        };
        told += u64::from(skipped);
    }
    assert!(told >= s.dropped);
    eprintln!(
        "slow display: offered {}, sent {}, dropped {}; fast display dropped {}; longest publish {:?}",
        s.offered, s.sent, s.dropped, f.dropped, longest
    );
    // The engine's call was never held up by the display that stopped reading.
    assert!(
        longest < Duration::from_millis(250),
        "longest publish {longest:?}"
    );
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// Gives `bytes`, then the end of the stream, and notes the most room it was offered at once.
struct Claims<'a> {
    bytes: &'a [u8],
    offered: usize,
}

impl std::io::Read for Claims<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.offered = self.offered.max(buf.len());
        std::io::Read::read(&mut self.bytes, buf)
    }
}

// Derivation: a message of the longest length of which ten bytes come. A reader that made room for what
// is claimed would offer the whole of it to the peer at its first read.
// REQ: OA-DIF-023
#[test]
fn a_length_that_is_only_claimed_reserves_no_room_for_it() {
    let len = u32::try_from(DEFAULT_MAX_MESSAGE).unwrap();
    let mut wire = len.to_le_bytes().to_vec();
    wire.push(Kind::Frame.byte());
    wire.extend_from_slice(&[0; 10]);
    let mut peer = Claims {
        bytes: &wire,
        offered: 0,
    };
    assert!(matches!(
        read_message(&mut peer, DEFAULT_MAX_MESSAGE),
        Err(ReadError::Io(_))
    ));
    assert!(peer.offered <= 64 * 1024, "offered {}", peer.offered);
}

// REQ: OA-DIF-024
#[test]
fn a_frame_over_the_size_bound_is_not_queued_and_is_counted() {
    let (path, dir) = socket("big");
    let config = Config {
        max_frame: 1000,
        ..Config::default()
    };
    let server = Server::bind(&path, config).unwrap();
    let mut client = Client::connect(&path, 1).unwrap();
    wait_for("a display", || server.connected().len() == 1);
    server.publish(&[0u8; 1001]);
    server.publish(&[1u8; 1000]);
    let Some(FromEngine::Frame { skipped, frame }) = client.receive().unwrap() else {
        panic!("a frame");
    };
    assert_eq!(
        (skipped, frame.as_slice()),
        (1, &[1u8; 1000][..]),
        "told of the one it missed"
    );
    // The writer thread counts a frame as sent after its write returns, which can be after the
    // display has already read it.
    wait_for("the sent count", || server.stats()[0].sent == 1);
    let s = server.stats()[0];
    assert_eq!((s.offered, s.oversize, s.sent, s.dropped), (2, 1, 1, 0));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-024
#[test]
fn publishing_with_no_display_connected_makes_none() {
    let (path, dir) = socket("none");
    let server = Server::bind(&path, Config::default()).unwrap();
    server.publish(&[0u8; 100]);
    assert!(server.stats().is_empty());
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

/// The next message, which is the newest frame: how long ago it was made, and its bytes.
fn newest(client: &mut Client) -> (Duration, Vec<u8>) {
    let Some(FromEngine::Newest { late_ns, frame }) = client.receive().unwrap() else {
        panic!("the newest frame");
    };
    (Duration::from_nanos(late_ns), frame)
}

// Derivation: three frames are made before a display connects. It is given the third alone, with the time
// since it was made, and then each frame as it is made. The same to one that connects again and again: one
// frame each time and no other, which is that display's one place in its queue.
// REQ: OA-DIF-059
#[test]
fn a_display_that_connects_is_given_the_newest_frame_once_with_its_age_and_then_the_next() {
    let (path, dir) = socket("newest");
    let server = Server::bind(&path, Config::default()).unwrap();
    for n in 1..=3u8 {
        server.publish(&[n; 10]);
    }
    let made = Instant::now();
    std::thread::sleep(Duration::from_millis(50));
    let connecting = Instant::now();
    let mut client = Client::connect(&path, 1).unwrap();
    let (late, frame) = newest(&mut client);
    assert_eq!(frame, [3; 10]);
    assert!((connecting - made..=made.elapsed() + Duration::from_millis(1)).contains(&late));
    wait_for("the display", || server.connected().len() == 1);
    server.publish(&[4; 10]);
    assert_eq!(
        client.receive().unwrap(),
        Some(FromEngine::Frame {
            skipped: 0,
            frame: vec![4; 10]
        })
    );
    drop(client);
    for _ in 0..20 {
        let mut again = Client::connect(&path, 1).unwrap();
        assert_eq!(newest(&mut again).1, [4; 10]);
    }
    wait_for("their end", || server.connected().is_empty());
    // A frame is counted as sent just after its display can have read it and gone.
    let counts = || -> Vec<_> { server.stats().iter().map(|s| (s.offered, s.sent)).collect() };
    let due: Vec<_> = std::iter::once((2, 2)).chain([(1, 1); 20]).collect();
    wait_for("each frame sent to be counted", || counts() == due);
    // A frame no display can be sent leaves the one before it as the newest, with its own age.
    server.publish(&vec![0; Config::default().max_frame + 1]);
    std::thread::sleep(Duration::from_millis(50));
    let mut client = Client::connect(&path, 1).unwrap();
    let (late, frame) = newest(&mut client);
    assert_eq!(frame, [4; 10]);
    assert!(late >= Duration::from_millis(50), "{late:?}");
    wait_for("the display", || server.connected().len() == 1);
    server.publish(b"next");
    assert!(matches!(
        client.receive().unwrap(),
        Some(FromEngine::Frame { .. })
    ));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a display of stream version 1 closes the stream at a kind it does not know, so it is sent
// none and has the next frame, as before. A version that is not made yet is not taken.
// REQ: OA-DIF-059
#[test]
fn a_display_of_stream_version_1_is_given_no_newest_frame_and_waits_for_the_next() {
    let (path, dir) = socket("version");
    let server = Server::bind(&path, Config::default()).unwrap();
    server.publish(b"old");
    let hello = |version: u8| {
        let mut stream = std::os::unix::net::UnixStream::connect(&path).unwrap();
        write_message(&mut stream, Kind::Hello, &[b"OADS", &[version, 0], &[0; 4]]).unwrap();
        stream
    };
    let _later = hello(3);
    let mut first = hello(1);
    wait_for("the display", || server.connected().len() == 1);
    server.publish(b"next");
    let (kind, body) = read_message(&mut first, 64).unwrap();
    assert_eq!((kind, &body[..]), (Kind::Frame, &b"\0\0\0\0next"[..]));
    assert_eq!(server.stats().len(), 1);
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-025
#[test]
fn a_display_that_goes_is_told_to_the_engine_and_the_others_go_on() {
    let (path, dir) = socket("gone");
    let server = Server::bind(&path, Config::default()).unwrap();
    let gone = Client::connect(&path, 1).unwrap();
    let mut stays = Client::connect(&path, 2).unwrap();
    wait_for("two displays", || server.connected().len() == 2);
    drop(gone);
    let mut seen = Vec::new();
    wait_for("the disconnect", || {
        server.take_incoming(&mut seen);
        seen.iter().any(|m| m.kind == IncomingKind::Disconnected)
    });
    assert_eq!(server.connected().len(), 1);
    server.publish(b"after");
    assert!(matches!(
        stays.receive().unwrap(),
        Some(FromEngine::Frame { .. })
    ));
    let stats = server.stats();
    assert_eq!(stats.iter().filter(|s| s.connected).count(), 1);
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-023
#[test]
fn the_time_from_publish_to_the_display_is_measured_on_a_frame_of_the_size_the_session_makes() {
    let (path, dir) = socket("latency");
    let server = Server::bind(&path, Config::default()).unwrap();
    let mut client = Client::connect(&path, 1).unwrap();
    wait_for("a display", || server.connected().len() == 1);
    let mut times = Vec::new();
    for _ in 0..300 {
        let mut frame = vec![0u8; 20_000];
        frame[..16].copy_from_slice(&now_ns().to_le_bytes());
        server.publish(&frame);
        let Some(FromEngine::Frame { frame, .. }) = client.receive().unwrap() else {
            panic!("a frame");
        };
        let sent = u128::from_le_bytes(frame[..16].try_into().unwrap());
        times.push(now_ns() - sent);
    }
    times.sort_unstable();
    let (p50, p95, max) = (times[150], times[285], times[299]);
    eprintln!(
        "engine to display, 20000-byte frame, 300 frames: p50 {p50} ns, p95 {p95} ns, max {max} ns"
    );
    assert!(p95 < 20_000_000, "p95 {p95} ns");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-DIF-027
#[test]
fn the_websocket_handshake_and_its_digests_are_the_ones_of_the_standards() {
    assert_eq!(
        sha1(b"abc")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        sha1(&[b'a'; 1000])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        "291e9a6c66994949b57ba5e650361e98fc36b1ba"
    );
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    // RFC 6455 section 1.3.
    assert_eq!(
        accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

// REQ: OA-DIF-048
#[test]
fn the_answer_of_the_silence_rule_is_fifteen_bytes_and_a_display_that_states_nothing_is_one() {
    // Derivation: 1 byte present, 1 shown, 1 kept, 8 of age, 4 of entries is 15; the leading
    // 0 of a display that states nothing is 1. Any other length, or a flag byte over 1, is not an
    // answer, and the display is read as stating nothing.
    let shown = SilenceShown {
        shown: true,
        age_ns: 7_250_000_000,
        picture_kept: true,
        entries_unanswered: 3,
        entries_not_made: None,
    };
    let bytes = encode_silence(Some(shown));
    assert_eq!(bytes.len(), 15);
    assert_eq!(bytes[..3], [1, 1, 1]);
    assert_eq!(decode_silence(&bytes), Some(Some(shown)));
    // A display that says how many entries were not made says it after them.
    let with = SilenceShown {
        entries_not_made: Some(2),
        ..shown
    };
    let longer = encode_silence(Some(with));
    assert_eq!(longer.len(), 19);
    assert_eq!(decode_silence(&longer), Some(Some(with)));
    assert_eq!(encode_silence(None), [0]);
    assert_eq!(decode_silence(&[0]), Some(None));
    assert_eq!(decode_silence(&bytes[..14]), None);
    assert_eq!(decode_silence(&[]), None);
    let mut flag = bytes.clone();
    flag[1] = 2;
    assert_eq!(decode_silence(&flag), None);
    let mut long = bytes;
    long.push(0);
    assert_eq!(decode_silence(&long), None);
}

// REQ: OA-DIF-048
#[test]
fn a_clock_a_frame_and_a_question_reach_the_display_in_the_order_they_were_given_and_it_answers() {
    // Derivation: the clock must be read before the frame it stamps, so the three go through the
    // one queue a display reads; the answer comes back as its own kind.
    let (path, dir) = socket("silence");
    let server = Server::bind(&path, Config::default()).unwrap();
    let mut client = Client::connect(&path, 1).unwrap();
    wait_for("the display", || !server.connected().is_empty());
    let id = server.connected()[0];
    assert!(server.clock(id, 41_000_000_000));
    server.publish(b"frame");
    assert!(server.clock(id, 42_000_000_000));
    assert!(server.ask(id));
    assert_eq!(
        client.receive().unwrap(),
        Some(FromEngine::Clock(41_000_000_000))
    );
    assert!(matches!(
        client.receive().unwrap(),
        Some(FromEngine::Frame { .. })
    ));
    assert_eq!(
        client.receive().unwrap(),
        Some(FromEngine::Clock(42_000_000_000))
    );
    assert_eq!(client.receive().unwrap(), Some(FromEngine::Ask));
    let shown = SilenceShown {
        shown: false,
        age_ns: 0,
        picture_kept: true,
        entries_unanswered: 0,
        entries_not_made: None,
    };
    client.send_silence(Some(shown)).unwrap();
    let mut got = Vec::new();
    wait_for("the answer", || {
        server.take_incoming(&mut got);
        got.iter().any(|m| m.kind == IncomingKind::Silence)
    });
    let answer = got
        .iter()
        .find(|m| m.kind == IncomingKind::Silence)
        .unwrap();
    assert_eq!(decode_silence(&answer.bytes), Some(Some(shown)));
    // Nobody to ask: false.
    assert!(!server.ask(id + 100));
    assert!(!server.clock(id + 100, 1));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-REG-157
#[test]
fn a_display_is_told_how_many_frames_the_engine_held_and_never_sent() {
    let (path, dir) = socket("missed");
    let server = Server::bind(&path, Config::default()).unwrap();
    let mut client = Client::connect(&path, 1).unwrap();
    wait_for("a display", || server.connected().len() == 1);
    server.miss();
    server.miss();
    server.publish(b"newest");
    let Some(FromEngine::Frame { skipped, frame }) = client.receive().unwrap() else {
        panic!("a frame");
    };
    assert_eq!((skipped, &frame[..]), (2, &b"newest"[..]));
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}
