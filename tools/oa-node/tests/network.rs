//! Two nodes as an operator runs them, linked by Unix sockets: cut off, killed, and beside peers that
//! hang, flood and send rubbish.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{begins_in, golden, lines, node, settings, text, wait_for, Fresh};
use oa_node::disk::Done;
use oa_node::link::{End, Link, OUT_MAX, STALL};
use oa_node::marks::Marks;
use oa_node_check::machine::wire::{message_bytes, message_of};
use oa_node_check::machine::{summary_bytes, summary_of, Auth, Message};
use oa_node_check::sim::real::RealEngine;
use oa_node_check::EventLeaf;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The first window of the excerpt.
const FIRST_WINDOW: u64 = 358_938_000;

/// Connects whoever comes to `from` with the socket at `to`, and holds the bytes of both ways while
/// `held` is set.
fn forward(from: &Path, to: PathBuf, held: &Arc<AtomicBool>) {
    let (listener, held) = (UnixListener::bind(from).unwrap(), Arc::clone(held));
    std::thread::spawn(move || {
        while let Ok((near, _)) = listener.accept() {
            let Ok(far) = UnixStream::connect(&to) else {
                continue;
            };
            let ways = [
                (near.try_clone().unwrap(), far.try_clone().unwrap()),
                (far, near),
            ];
            for (mut one, mut other) in ways {
                let held = Arc::clone(&held);
                std::thread::spawn(move || {
                    let mut bytes = vec![0; 65_536];
                    while let Ok(n @ 1..) = one.read(&mut bytes) {
                        while held.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if other.write_all(&bytes[..n]).is_err() {
                            break;
                        }
                    }
                    let _ = other.shutdown(std::net::Shutdown::Both);
                });
            }
        }
    });
}

/// The last line the node wrote for each window of the comparison lane, by window: a window that was
/// computed again has another line.
fn last_lines(folder: &Path) -> BTreeMap<u64, String> {
    let lines = lines(folder, "comparison").into_iter();
    lines
        .map(|l| (l.split(' ').nth(1).unwrap().parse().unwrap(), l))
        .collect()
}

// REQ: OA-NOD-066, OA-NOD-067
#[test]
fn two_nodes_agree_in_every_window_past_a_cut_off_and_a_kill() {
    // Derivation: both nodes are fed the same recording, so what they hold together of a window is what
    // each was fed, and each window has the committed checkpoint. A cut-off of three windows and more, by
    // a forwarder that holds the bytes, and the windows node 1 was dead for change that only until the
    // nodes have told each other what they hold. A node that was started again is trusted when it matches
    // two peers that agree, and here it has one.
    let dir = Fresh::new("pair");
    let zero = begins_in(&dir, 5);
    let (one, two) = (dir.path("n0"), dir.path("n1"));
    let held = Arc::new(AtomicBool::new(false));
    forward(&dir.path("cut.sock"), one.join("peer-1.sock"), &held);
    let far = format!(
        "start = new\nnetwork = on\npeer = 0 dial {}\n",
        dir.path("cut.sock").display()
    );
    let first = settings(
        &dir,
        "n0",
        (0, 2),
        zero,
        "start = new\nnetwork = on\npeer = 1 listen\n",
    );
    let second = settings(&dir, "n1", (1, 2), zero, &far);
    let outs = [dir.path("0.txt"), dir.path("1.txt"), dir.path("again.txt")];
    let _first = node(&first, &outs[0]);
    let running = node(&second, &outs[1]);
    let both =
        |windows: usize| last_lines(&one).len() >= windows && last_lines(&two).len() >= windows;
    wait_for("three windows", &outs[0], || both(3));

    held.store(true, Ordering::Relaxed);
    let live = lines(&two, "live").len();
    wait_for("live windows while cut off", &outs[1], || {
        lines(&two, "live").len() >= live + 3
    });
    held.store(false, Ordering::Relaxed);
    wait_for("the cut-off made up", &outs[0], || both(live + 4));

    drop(running);
    let live = lines(&one, "live").len();
    wait_for("live windows while node 1 is dead", &outs[0], || {
        lines(&one, "live").len() >= live + 2
    });
    let _running = node(&second, &outs[2]);
    let committed: BTreeSet<String> = golden("comparison").into_iter().collect();
    wait_for("the committed checkpoints", &outs[2], || {
        [&one, &two].iter().all(|folder| {
            let last = last_lines(folder);
            let windows: Vec<u64> = last.keys().copied().collect();
            let all = FIRST_WINDOW..FIRST_WINDOW + last.len() as u64;
            last.len() == committed.len()
                && windows == all.collect::<Vec<_>>()
                && last.values().all(|l| committed.contains(l))
        })
    });
    assert!(text(&outs[0]).contains("LINK TO NODE 1 CLOSED"));
    assert!(text(&outs[2]).contains("NODE RESTARTED AND NOT YET TRUSTED"));
    assert!(!text(&outs[2]).contains("NODE IN SERVICE"));
    for out in &outs {
        let said = text(out);
        assert!(!said.contains("THE NODE FOUND"), "{said}");
    }
}

// REQ: OA-NOD-069
#[test]
fn a_third_node_that_joins_late_is_trusted_after_twelve_matches_with_every_window() {
    // Derivation: two nodes have ten windows when the third starts with no log. It takes the record from
    // them and computes each window itself, so each has the committed checkpoint, from the first window
    // on. It is in service after 12 matches (`SHADOW_MATCHES`) and says so after it said 11.
    let dir = Fresh::new("join");
    let zero = begins_in(&dir, 5);
    let folders = ["n0", "n1", "n2"].map(|name| dir.path(name));
    let outs = ["0.txt", "1.txt", "2.txt"].map(|name| dir.path(name));
    let dial = |to: usize, me: usize| {
        let socket = folders[to].join(format!("peer-{me}.sock"));
        format!("peer = {to} dial {}\n", socket.display())
    };
    let peers = [
        "start = new\nnetwork = on\npeer = 1 listen\npeer = 2 listen\n".to_owned(),
        format!("start = new\nnetwork = on\npeer = 2 listen\n{}", dial(0, 1)),
        format!("start = join\nnetwork = on\n{}{}", dial(0, 2), dial(1, 2)),
    ];
    let start = |at: usize| {
        let file = settings(&dir, &format!("n{at}"), (at, 3), zero, &peers[at]);
        node(&file, &outs[at])
    };
    let (_first, _second) = (start(0), start(1));
    wait_for("ten windows", &outs[1], || {
        folders[..2].iter().all(|f| last_lines(f).len() >= 10)
    });
    let _third = start(2);
    wait_for("trust", &outs[2], || {
        text(&outs[2]).contains("NODE IN SERVICE")
    });
    let said = text(&outs[2]);
    let (before, _) = said.split_once("NODE IN SERVICE").unwrap();
    assert!(
        before.contains("REPLAYED FROM THE FIRST WINDOW, NOT FROM A CHECKPOINT"),
        "{said}"
    );
    assert!(
        before.contains("NOT YET TRUSTED: 11 RESULTS IN A ROW MATCH PEERS"),
        "{said}"
    );
    let committed = golden("comparison");
    wait_for("the committed checkpoints", &outs[2], || {
        let mut all = folders.iter().map(|f| last_lines(f));
        all.all(|last| last.into_values().collect::<Vec<_>>() == committed)
    });
    for out in &outs {
        let said = text(out);
        assert!(!said.contains("THE NODE FOUND"), "{said}");
    }
}

/// What a member says first on a link to node 0 of a network of four.
fn hello(member: usize) -> Vec<u8> {
    framed(
        format!("oa-node link 1\nopenatca.test\n{member} of 4\nfirst window {FIRST_WINDOW}\n")
            .as_bytes(),
    )
}

fn framed(bytes: &[u8]) -> Vec<u8> {
    let len = u32::try_from(bytes.len()).unwrap().to_le_bytes();
    [&len[..], bytes].concat()
}

/// A summary of `leaves` leaves, no report of which there is, with a good mark.
fn summary(member: usize, window: u64, leaves: u32) -> Message<EventLeaf> {
    let leaf = |n: u32| {
        let mut leaf = [0u8; 32];
        leaf[..4].copy_from_slice(&n.to_be_bytes());
        leaf
    };
    let summary = summary_of(window, (0..leaves).map(leaf).collect());
    let tag = Marks.sign(member, &summary_bytes(&summary));
    Message::Summary {
        member,
        summary,
        tag,
        reply: true,
    }
}

/// The dearest message there is, one of each of 64 windows.
fn dearest() -> Vec<Vec<u8>> {
    (FIRST_WINDOW..FIRST_WINDOW + 64)
        .map(|window| framed(&message_bytes::<RealEngine>(&summary(3, window, 32_768))))
        .collect()
}

/// The longest step a node has said it took, in milliseconds.
fn longest_step(out: &Path) -> Option<u64> {
    let text = text(out);
    let (_, after) = text.rsplit_once("LONGEST STEP ")?;
    after.split(' ').next()?.parse().ok()
}

// REQ: OA-NOD-067, OA-NOD-068
#[test]
fn a_peer_that_floods_hangs_or_sends_rubbish_is_dropped_and_takes_no_turn_of_the_others() {
    // Derivation: node 0 has three peers. Node 1 is a node. Member 3 sends the dearest message there is
    // for as long as the test runs. Member 2 connects four times and does another wrong thing each time.
    // The two nodes go on in the same windows with the same checkpoints, and their link is opened once and
    // never closed, and neither ever goes on without the other's reports. A step of node 0 is shorter than
    // the second a cutoff has.
    let dir = Fresh::new("hostile");
    let zero = begins_in(&dir, 5);
    let (one, two) = (dir.path("n0"), dir.path("n1"));
    let three = "start = new\nnetwork = on\npeer = 1 listen\npeer = 2 listen\npeer = 3 listen\n";
    let first = settings(&dir, "n0", (0, 4), zero, three);
    let near = one.join("peer-1.sock");
    let peer = format!(
        "start = new\nnetwork = on\npeer = 0 dial {}\n",
        near.display()
    );
    let second = settings(&dir, "n1", (1, 4), zero, &peer);
    let outs = [dir.path("0.txt"), dir.path("1.txt")];
    let _first = node(&first, &outs[0]);
    let _second = node(&second, &outs[1]);
    let said = |words: &str| text(&outs[0]).contains(words);
    wait_for("links", &outs[0], || said("LINK TO NODE 1 OPEN"));

    let to = one.join("peer-3.sock");
    std::thread::spawn(move || {
        let dearest = dearest();
        while let Ok(mut stream) = UnixStream::connect(&to) {
            let mut sent = stream.write_all(&hello(3));
            for message in dearest.iter().cycle() {
                if sent.is_err() {
                    break;
                }
                sent = stream.write_all(message);
            }
        }
    });
    let long = u32::MAX.to_le_bytes().to_vec();
    let cut_short = [&1_000u32.to_le_bytes()[..], &[4; 10]].concat();
    for (bytes, why) in [
        (hello(1), "IT IS NOT THAT NODE OF THIS NETWORK."),
        (
            [hello(2), long].concat(),
            "IT SENT A MESSAGE OF 4294967295 BYTES",
        ),
        (
            [hello(2), framed(&[200])].concat(),
            "IT SENT WHAT IS NO MESSAGE.",
        ),
        (
            [hello(2), cut_short].concat(),
            "IT STOPPED INSIDE A MESSAGE FOR 5 S.",
        ),
    ] {
        let mut stream = UnixStream::connect(one.join("peer-2.sock")).unwrap();
        stream.write_all(&bytes).unwrap();
        // The socket stays open here: the node is the one that closes it.
        wait_for(why, &outs[0], || {
            said(&format!("LINK TO NODE 2 CLOSED: {why}"))
        });
    }
    let windows = last_lines(&one).len().max(4);
    wait_for("windows in both nodes", &outs[0], || {
        let (a, b) = (last_lines(&one), last_lines(&two));
        a.len() > windows
            && b.len() > windows
            && b.iter().all(|(w, l)| a.get(w).is_none_or(|m| m == l))
    });
    let words = text(&outs[0]);
    assert!(words.contains("LINK TO NODE 3 OPEN"), "{words}");
    assert_eq!(words.matches("LINK TO NODE 1 OPEN").count(), 1, "{words}");
    assert!(!words.contains("LINK TO NODE 1 CLOSED"), "{words}");
    assert!(!words.contains("member: 1,"), "{words}");
    for out in &outs {
        let said = text(out);
        assert!(
            !said.contains("WITHOUT N0") && !said.contains("WITHOUT N1"),
            "{said}"
        );
    }
    for folder in [&one, &two] {
        let live = lines(folder, "live");
        assert_eq!(live, golden("live")[..live.len()]);
    }
    let longest = longest_step(&outs[0]).unwrap();
    // Past the test's capture, so that a run that passes shows the figure.
    let figure = format!("longest step beside a flood: {longest} ms\n");
    std::io::stderr().write_all(figure.as_bytes()).unwrap();
    assert!(longest < 1_000, "{longest} ms: {words}");
}

// REQ: OA-NOD-067
#[test]
fn what_is_passed_on_of_a_member_waits_for_the_nodes_own_words_and_for_the_other_members() {
    // Derivation: the peer reads nothing until all is given to the link. The first large summary of member
    // 3 is then on its way and fills the socket. Of what waits behind it, the node's own words go first,
    // then a member's summary in turn: 2's one, then 3's others, the one given three times once.
    let dir = Fresh::new("passed");
    let (wake, done) = channel();
    let ends = BTreeMap::from([(1, End::Listen)]);
    let link = Link::start(&ends, &dir.0, |m| format!("node {m}"), 0, 16, &wake).unwrap();
    let mut peer = UnixStream::connect(dir.path("peer-1.sock")).unwrap();
    peer.write_all(&framed(b"node 1")).unwrap();
    let mut next = || {
        let mut len = [0; 4];
        peer.read_exact(&mut len).unwrap();
        let mut bytes = vec![0; u32::from_le_bytes(len) as usize];
        peer.read_exact(&mut bytes).unwrap();
        bytes
    };
    assert_eq!(next(), b"node 0");
    assert!(matches!(done.recv_timeout(STALL), Ok(Done::Said(words)) if words.ends_with("OPEN.")));
    link.send(1, &summary(3, 1, 32_768));
    std::thread::sleep(Duration::from_millis(500));
    for window in [2, 2, 2, 3] {
        link.send(1, &summary(3, window, 32_768));
    }
    link.send(1, &summary(2, 1, 10));
    link.send(1, &summary(0, 1, 10));
    let came = std::array::from_fn(|_| match message_of::<RealEngine>(&next()) {
        Some(Message::Summary {
            member, summary, ..
        }) => (member, summary.window),
        other => panic!("{other:?}"),
    });
    assert_eq!(came, [(3, 1), (0, 1), (2, 1), (3, 2), (3, 3)]);
    assert_eq!(link.stand(), (1, 1, 0));
}

// REQ: OA-NOD-067
#[test]
fn a_peer_that_takes_nothing_holds_no_send_up_and_is_closed() {
    // Derivation: the peer says hello and then stops inside a message without ever reading. What is sent
    // to it fills the socket, then its queue of 8 MiB, and then the oldest messages go. No send waits for
    // it, and it is closed 5 s after the first byte of its message, or of the first write it did not take.
    let dir = Fresh::new("deaf");
    let (wake, done) = channel();
    let ends = BTreeMap::from([(1, End::Listen)]);
    let hello = |member: usize| format!("node {member}");
    let link = Link::start(&ends, &dir.0, hello, 0, 1, &wake).unwrap();
    let mut peer = UnixStream::connect(dir.path("peer-1.sock")).unwrap();
    peer.write_all(&framed(b"node 1")).unwrap();
    peer.write_all(&[9, 0, 0, 0, 4]).unwrap();
    let said = || match done.recv_timeout(STALL * 4).unwrap() {
        Done::Said(words) => words,
        other => panic!("{other:?}"),
    };
    assert_eq!(said(), "LINK TO NODE 1 OPEN.");
    let message = Message::Request {
        window: 1,
        leaves: vec![[0; 32]; 32_000],
    };
    let begun = Instant::now();
    for _ in 0..2 * OUT_MAX / (32 * 32_000) {
        link.send(1, &message);
    }
    let took = begun.elapsed();
    let (_, open, lost) = link.stand();
    assert!(took < STALL, "{took:?}");
    assert_eq!(open, 1);
    assert!(lost > 0);
    let closed = said();
    assert!(
        [
            "IT TOOK NOTHING FOR 5 S.",
            "IT STOPPED INSIDE A MESSAGE FOR 5 S."
        ]
        .iter()
        .any(|why| closed == format!("LINK TO NODE 1 CLOSED: {why}")),
        "{closed}"
    );
    assert_eq!(link.stand().1, 0);
}
