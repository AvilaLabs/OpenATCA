//! The program as an operator runs it: real processes, killed, out of disk space, started again.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{begins_in, golden, lines, node, settings, started, text, wait_for, Fresh};
use oa_node::NOTICE;
use oa_node_check::machine::store::frames;
use std::fs::read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A node of two members with its network off, its peer in the file all the same.
fn alone(dir: &Fresh, starts_in_s: i64) -> PathBuf {
    let zero = begins_in(dir, starts_in_s);
    settings(
        dir,
        "node",
        (0, 2),
        zero,
        "start = new\nnetwork = off\npeer = 1 listen\n",
    )
}

/// Starts the node of `dir` again and has it go on until it has `more` new checkpoints of the
/// comparison lane. What it had written before stays, in the log and among the checkpoints, and it says
/// that it made the same ones again.
fn goes_on(dir: &Fresh, file: &Path, more: usize) {
    let log = read(dir.path("node/log")).unwrap();
    let (_, whole, _) = frames(&log);
    let checkpoints = text(&dir.path("node/checkpoints.txt"));
    let whole_lines = checkpoints.rfind('\n').map_or(0, |end| end + 1);
    let had = lines(&dir.path("node"), "comparison").len();
    let out = dir.path("again.txt");
    let running = node(file, &out);
    wait_for("new checkpoints", &out, || {
        lines(&dir.path("node"), "comparison").len() >= had + more
    });
    drop(running);
    let said = text(&out);
    let made = checkpoints[..whole_lines].lines().count();
    assert!(made > 0);
    assert!(
        said.contains(&format!(
            ": {made} CHECKPOINTS MADE AGAIN ARE THE SAME BYTES, 0 ARE NOT."
        )),
        "{made}: {said}"
    );
    assert!(
        said.contains("NODE RESTARTED AND NOT YET TRUSTED"),
        "{said}"
    );
    let after = read(dir.path("node/log")).unwrap();
    assert!(after.len() > whole);
    assert_eq!(after[..whole], log[..whole]);
    let later = text(&dir.path("node/checkpoints.txt"));
    assert_eq!(later[..whole_lines], checkpoints[..whole_lines]);
}

// REQ: OA-NOD-061, OA-NOD-064
#[test]
fn a_node_that_is_killed_goes_on_from_its_log_and_its_checkpoints_are_the_same_bytes() {
    // Derivation: a node that is fed the whole recording from its first second computes what the committed
    // file has for each window, since both are functions of the recording and the engine alone. It is
    // killed with SIGKILL after four windows of the comparison lane, which are on the disk 40 s into the
    // recording or so, and has the other 260 s, 65 s of real time, to be started again in.
    let dir = Fresh::new("killed");
    let file = alone(&dir, 15);
    let out = dir.path("first.txt");
    let running = node(&file, &out);
    wait_for("four windows", &out, || {
        lines(&dir.path("node"), "comparison").len() >= 4
    });
    drop(running);
    for lane in ["live", "comparison"] {
        let written = lines(&dir.path("node"), lane);
        assert_eq!(written, golden(lane)[..written.len()]);
    }
    goes_on(&dir, &file, 6);
}

// REQ: OA-NOD-063
#[test]
fn a_node_whose_disk_is_full_stops_and_says_so_and_goes_on_when_there_is_room() {
    // Derivation: a limit of 600 blocks of 512 bytes on the size of a file, with its signal ignored,
    // makes a write fail in the middle as a full disk does. The log grows by 10 kB a second and more, so
    // it is there in the first half minute of the recording.
    let dir = Fresh::new("full");
    let file = alone(&dir, 15);
    let out = dir.path("first.txt");
    let mut command = Command::new("dash");
    command
        .arg("-c")
        .arg("trap '' XFSZ; ulimit -f 600; exec \"$0\" run \"$1\"")
        .arg(env!("CARGO_BIN_EXE_oa-node"))
        .arg(&file);
    let mut running = started(command, &out);
    wait_for("end", &out, || running.0.try_wait().unwrap().is_some());
    assert_eq!(running.0.wait().unwrap().code(), Some(1));
    let said = text(&out);
    assert!(said.contains("oa-node: THE DISK FAILED: "), "{said}");
    assert!(said.contains("NODE STOPPED"), "{said}");
    assert!(!lines(&dir.path("node"), "live").is_empty(), "{said}");
    goes_on(&dir, &file, 3);
}

// REQ: OA-NOD-061, OA-NOD-062, OA-NOD-064
#[test]
fn a_node_with_its_network_off_opens_no_socket_and_its_folder_is_its_own() {
    // Derivation: the recording begins in an hour, so the node only stands. Its first cutoff is the end of
    // the first second after 21:00:00Z. Linux names each open file of a process in /proc, a socket as
    // `socket:[number]`. A node with no peers does not say that its results count with them.
    let dir = Fresh::new("off");
    let file = alone(&dir, 3_600);
    let out = dir.path("first.txt");
    let running = node(&file, &out);
    wait_for("status", &out, || text(&out).contains("WINDOWS COMPUTED"));
    let open = std::fs::read_dir(format!("/proc/{}/fd", running.0.id())).unwrap();
    let open: Vec<PathBuf> = open
        .filter_map(|entry| std::fs::read_link(entry.unwrap().path()).ok())
        .collect();
    assert!(open.contains(&dir.path("node/log")), "{open:?}");
    assert!(
        !open.iter().any(|f| f.to_string_lossy().contains("socket")),
        "{open:?}"
    );
    assert!(!dir.path("node/peer-1.sock").exists());
    let second = dir.path("second.txt");
    let mut other = node(&file, &second);
    wait_for("end", &second, || other.0.try_wait().unwrap().is_some());
    assert_eq!(other.0.wait().unwrap().code(), Some(1));
    assert!(text(&second).contains("another program runs this node"));
    drop(running);
    let begins = format!(
        "{NOTICE} RECORDED TRAFFIC OF 2026-11-14 21:00:01Z, NOT BEGUN, 4 TIMES AS FAST, NOT LIVE. "
    );
    let said = text(&out);
    assert!(said.contains("NODE NETWORK OFF."), "{said}");
    assert!(!said.contains("PEERS"), "{said}");
    assert!(said.lines().all(|l| l.starts_with(&begins)), "{said}");
}
