//! The parts of the program on their own: its settings, its clock, its folder and its disk.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{input_log, Fresh};
use oa_node::clock::Clock;
use oa_node::config::{parse, Settings};
use oa_node::disk::{Disk, Done, Job};
use oa_node::folder;
use oa_node::host::{identity, Host, Past};
use oa_node::link::End;
use oa_node::marks::Marks;
use oa_node::recording;
use oa_node_check::excerpt::FROM_NS;
use oa_node_check::machine::{Auth, File};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::Duration;

const GOOD: &str = "# a node\nmember = 1\nmembers = 3\ndirectory = /n\ninput_log = /i\ntime_zero_ms = 5\nstart = new\n";

// REQ: OA-NOD-061
#[test]
fn a_file_of_settings_is_taken_whole_or_refused_by_name() {
    // Derivation: the network is off and the rate 1 when the file does not say. Each other text differs
    // from the good one in one line, and is refused with what is wrong with it.
    let settings = parse(GOOD).unwrap();
    let want = Settings {
        member: 1,
        members: 3,
        directory: PathBuf::from("/n"),
        input_log: PathBuf::from("/i"),
        time_zero_ms: 5,
        rate: 1,
        joins: false,
        network: None,
    };
    assert_eq!(settings, want);
    let peers = "peer = 0 listen\npeer = 2 dial /n2/peer-1.sock\n";
    let with = |network: &str| parse(&format!("{GOOD}{peers}network = {network}\n")).unwrap();
    assert_eq!(with("off"), want);
    let ends = [(0, End::Listen), (2, End::Dial("/n2/peer-1.sock".into()))];
    assert_eq!(with("on").network, Some(BTreeMap::from(ends)));
    for (from, to, why) in [
        ("member = 1", "", "member is missing"),
        ("member = 1", "member = 3", "member 3 of 3"),
        ("members = 3", "members = 65", "2 to 64 members"),
        ("members = 3", "members = many", "not a number"),
        ("directory = /n", "directory = n", "give the whole path"),
        ("start = new", "", "start is missing"),
        ("start = new", "start = join", "it needs its peers"),
        ("start = new", "start = old", "it is `new` or `join`"),
        ("start = new", "start = checkpoint", "is not built"),
        ("# a node", "network = on", "no peer is given"),
        ("# a node", "peer = 1 listen", "not another member"),
        ("# a node", "peer = 3 listen", "not another member"),
        ("# a node", "peer = 2 dial n2", "a peer is `N listen`"),
        (
            "# a node",
            "peer = 0 listen\npeer = 0 listen",
            "given twice",
        ),
        ("# a node", "network = yes", "`on` or `off`"),
        ("# a node", "rate = 21", "rate is 1 to 20"),
        ("# a node", "rate = 0", "rate is 1 to 20"),
        ("# a node", "role = observer", "there is no setting role"),
        ("# a node", "start = new", "given twice"),
        ("# a node", "a node", "not `name = value`"),
    ] {
        let refused = parse(&GOOD.replace(from, to)).unwrap_err();
        assert!(refused.contains(why), "{to}: {refused}");
    }
}

// REQ: OA-NOD-062
#[test]
fn whatever_the_time_zero_and_the_rate_a_line_says_that_the_traffic_is_recorded_and_of_when() {
    // Derivation: the recording is the 300 s from 21:00:00Z. 10 s after a start 20 s past the time zero, a
    // rate of 1 is 30 s into it and a rate of 4 120 s. A time zero in 1970 has it long over, and one
    // ahead has it not begun.
    let words = |started_ms, rate| {
        let clock = Clock {
            first_ns: FROM_NS,
            last_ns: FROM_NS + 299_000_000_000,
            started_ms,
            rate,
        };
        clock.words(Duration::from_secs(10))
    };
    let of = "RECORDED TRAFFIC OF 2026-11-14";
    for (started_ms, rate, want) in [
        (20_000, 1, "21:00:30Z, NOT LIVE."),
        (20_000, 4, "21:02:00Z, 4 TIMES AS FAST, NOT LIVE."),
        (-10_001, 1, "21:00:00Z, NOT BEGUN, NOT LIVE."),
        (1_798_000_000_000, 1, "21:04:59Z, ENDED, NOT LIVE."),
        (
            i64::MAX,
            20,
            "21:04:59Z, ENDED, 20 TIMES AS FAST, NOT LIVE.",
        ),
        (
            i64::MIN,
            20,
            "21:00:00Z, NOT BEGUN, 20 TIMES AS FAST, NOT LIVE.",
        ),
    ] {
        assert_eq!(words(started_ms, rate), format!("{of} {want}"));
    }
    let clock = Clock {
        first_ns: 1_000,
        last_ns: 9_000_000_000,
        started_ms: 0,
        rate: 4,
    };
    let up = Duration::from_secs(1);
    assert_eq!(clock.at_ns(up), 4_000_001_000);
    assert_eq!(clock.until(8_000_001_000, up), Duration::from_secs(1));
    assert_eq!(clock.until(5, up), Duration::ZERO);
    assert_eq!(clock.real(1_000), Duration::from_millis(250));
}

// REQ: OA-NOD-065
#[test]
fn a_mark_is_of_one_member_and_of_the_bytes_and_anyone_can_make_it() {
    // Derivation: a mark has no key, so one made elsewhere for the same member and bytes is the same
    // mark. Another member or a changed byte gives another one.
    let mark = Marks.sign(1, b"words");
    assert!(Marks.verify(1, b"words", &mark));
    assert!(!Marks.verify(2, b"words", &mark));
    assert!(!Marks.verify(1, b"word", &mark));
}

// REQ: OA-NOD-064
#[test]
fn a_folder_that_is_not_this_nodes_or_lost_its_log_is_refused() {
    // Derivation: the folder is made with an identity and an empty log, and is opened again by the same
    // node. Each change to it then has its own refusal, and none of them writes a log.
    let dir = Fresh::new("folder");
    let node = dir.path("node");
    assert!(folder::open(&node, "node 0\n").unwrap().fresh);
    assert!(!folder::open(&node, "node 0\n").unwrap().fresh);
    let refused = |identity: &str| folder::open(&node, identity).err().unwrap();
    assert!(refused("node 1\n").contains("of another node"));
    let log = OpenOptions::new().write(true).open(node.join("log"));
    log.unwrap().set_len(folder::MAX_LOG_BYTES + 1).unwrap();
    assert!(refused("node 0\n").contains("a start reads"));
    std::fs::remove_file(node.join("log")).unwrap();
    assert!(refused("node 0\n").contains("must not join again under its number"));
    assert!(!node.join("log").exists());
    std::fs::write(node.join("log"), "a log").unwrap();
    std::fs::remove_file(node.join("identity")).unwrap();
    assert!(refused("node 0\n").contains("does not say whose it is"));
}

// REQ: OA-NOD-063
#[test]
fn marks_are_not_written_before_the_log_they_speak_of_is_synced() {
    // Derivation: the thread does its work in order, so when a read is answered the write before it was
    // done. The mark was given first and is not in its file then; after a sync both are. A read past the
    // end gives what there is.
    let dir = Fresh::new("order");
    let node = dir.path("node");
    let disk = Disk::start(folder::open(&node, "node 0\n").unwrap().files).unwrap();
    let write = |file, bytes: &[u8]| {
        disk.push(Job::Write {
            file,
            bytes: bytes.to_vec(),
        });
    };
    write(File::Marks, b"mark");
    write(File::Log, b"log line");
    disk.push(Job::Read { offset: 4, len: 99 });
    let done = disk.done.recv().unwrap();
    assert!(
        matches!(&done, Done::Read { offset: 4, bytes } if bytes == b"line"),
        "{done:?}"
    );
    let held = |name: &str| std::fs::read(node.join(name)).unwrap();
    assert_eq!((held("log"), held("marks")), (b"log line".to_vec(), vec![]));
    disk.push(Job::Sync { token: 7 });
    let done = disk.done.recv().unwrap();
    assert!(matches!(done, Done::Synced { token: 7 }), "{done:?}");
    assert_eq!(held("marks"), b"mark");
    assert_eq!(disk.waiting(), 0);
}

/// A node with the disk given, on the excerpt from its first second.
fn host(name: &str, disk: Disk) -> Host {
    let dir = Fresh::new(name);
    let log = dir.path("input.oalog");
    input_log(&log);
    let recording = recording::load(&log).unwrap();
    let settings = Settings {
        member: 0,
        members: 2,
        directory: dir.path("node"),
        input_log: log,
        time_zero_ms: 0,
        rate: 1,
        joins: false,
        network: None,
    };
    let clock = Clock {
        first_ns: recording.cutoffs[0].0,
        last_ns: recording.cutoffs[299].0,
        started_ms: 0,
        rate: 1,
    };
    let past = Past {
        fresh: true,
        log: Vec::new(),
        marks: Vec::new(),
        lines: String::new(),
    };
    assert!(identity(&settings, 5).contains("NOTHING IS SIGNED"));
    Host::start(&settings, clock, recording, past, disk, Duration::ZERO).unwrap()
}

/// Runs `test` on a stack of the size of a main thread's, which is where the program runs a node: a debug
/// build moves the engine's parts through temporaries that a test thread's 2 MiB no longer hold.
fn roomy(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

// REQ: OA-NOD-063
#[test]
fn a_disk_that_hangs_stops_what_is_published_and_not_the_nodes_step_until_too_much_waits() {
    roomy(a_disk_that_hangs);
}

fn a_disk_that_hangs() {
    // Derivation: the thread holds every job. The node goes on taking a cutoff a second, says after 10 s
    // that the disk does not answer, and writes no checkpoint, since none is on the disk. When the thread
    // does its work the node says so and the checkpoints come. The time given to the node is made up, so
    // 40 s of the recording take as long as the engine does.
    let (open, lines) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let (opened, written) = (Arc::clone(&open), Arc::clone(&lines));
    let disk = Disk::with(u64::MAX, move |jobs, done, _| {
        let mut held = Vec::new();
        loop {
            match jobs.recv_timeout(Duration::from_millis(1)) {
                Ok(job) => held.push(job),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if !opened.load(Ordering::Relaxed) {
                continue;
            }
            for job in held.drain(..) {
                match job {
                    Job::Sync { token } => drop(done.send(Done::Synced { token })),
                    Job::Line(_) => drop(written.fetch_add(1, Ordering::Relaxed)),
                    _ => {}
                }
            }
        }
    });
    let mut node = host("hung", disk.unwrap());
    let mut up = Duration::ZERO;
    let mut said = String::new();
    while up < Duration::from_secs(40) {
        up += node.turn(up).unwrap().max(Duration::from_millis(1));
        said += &node.said(up).join("\n");
    }
    assert!(said.contains("THE DISK DOES NOT ANSWER"), "{said}");
    assert!(!said.contains("ANSWERS AGAIN"), "{said}");
    assert_eq!(lines.load(Ordering::Relaxed), 0);
    open.store(true, Ordering::Relaxed);
    while lines.load(Ordering::Relaxed) == 0 || !said.contains("ANSWERS AGAIN") {
        std::thread::sleep(Duration::from_millis(1));
        node.turn(up).unwrap();
        said += &node.said(up).join("\n");
    }

    // One that never answers stops the node when more than the limit waits, and by then the node has said so.
    let limit = 200_000;
    let disk = Disk::with(limit, |jobs, _done, _| {
        drop(jobs.iter().collect::<Vec<_>>())
    });
    let mut node = host("stopped", disk.unwrap());
    let mut up = Duration::ZERO;
    let why = loop {
        match node.turn(up) {
            Ok(wait) => up += wait.max(Duration::from_millis(1)),
            Err(why) => break why,
        }
    };
    assert!(why.contains("THE DISK DOES NOT KEEP UP"), "{why}");
}
