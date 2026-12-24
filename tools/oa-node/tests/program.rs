//! The program as an operator runs it: real processes, killed, out of disk space, started again.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use common::{input_log, Fresh};
use oa_node::NOTICE;
use oa_node_check::machine::store::frames;
use std::fs::{read, read_to_string, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// No test waits for a time: each waits for what it asks for, and this long at most.
const LIMIT: Duration = Duration::from_secs(300);

/// A process that is killed when a test ends, a test that fails included.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A node of two members, its recording begun `starts_in_s` from now at four times its speed.
fn settings(dir: &Fresh, starts_in_s: i64) -> PathBuf {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let zero = i64::try_from(now.as_millis()).unwrap() + starts_in_s * 1_000;
    let log = dir.path("input.oalog");
    if !log.exists() {
        input_log(&log);
    }
    let file = dir.path("node.conf");
    let text = format!(
        "member = 0\nmembers = 2\ndirectory = {}\ninput_log = {}\ntime_zero_ms = {zero}\nrate = 4\nstart = new\nnetwork = off\n",
        dir.path("node").display(),
        log.display()
    );
    std::fs::write(&file, text).unwrap();
    file
}

fn started(mut command: Command, out: &Path) -> Running {
    let out = File::create(out).unwrap();
    let child = command
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn();
    Running(child.unwrap())
}

fn node(file: &Path, out: &Path) -> Running {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oa-node"));
    command.arg("run").arg(file);
    started(command, out)
}

fn text(path: &Path) -> String {
    read_to_string(path).unwrap_or_default()
}

fn wait_for(what: &str, out: &Path, mut there: impl FnMut() -> bool) {
    let start = Instant::now();
    while !there() {
        assert!(start.elapsed() < LIMIT, "no {what}: {}", text(out));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The whole lines of the file of checkpoints that are of a lane.
fn lines(dir: &Fresh, lane: &str) -> Vec<String> {
    let text = text(&dir.path("node/checkpoints.txt"));
    let whole = text.rfind('\n').map_or("", |end| &text[..end]);
    let of_lane = whole.lines().filter(|l| l.starts_with(lane));
    of_lane.map(str::to_owned).collect()
}

/// Starts the node of `dir` again and has it go on until it has `more` new checkpoints of the
/// comparison lane. What it had written before stays, in the log and among the checkpoints, and it says
/// that it made the same ones again.
fn goes_on(dir: &Fresh, file: &Path, more: usize) {
    let log = read(dir.path("node/log")).unwrap();
    let (_, whole, _) = frames(&log);
    let checkpoints = text(&dir.path("node/checkpoints.txt"));
    let whole_lines = checkpoints.rfind('\n').map_or(0, |end| end + 1);
    let had = lines(dir, "comparison").len();
    let out = dir.path("again.txt");
    let running = node(file, &out);
    wait_for("new checkpoints", &out, || {
        lines(dir, "comparison").len() >= had + more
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
    let file = settings(&dir, 15);
    let out = dir.path("first.txt");
    let running = node(&file, &out);
    wait_for("four windows", &out, || {
        lines(&dir, "comparison").len() >= 4
    });
    drop(running);
    let golden = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../oa-node-check/tests/golden/excerpt.checkpoints");
    let golden = read_to_string(golden).unwrap();
    for lane in ["live", "comparison"] {
        let written = lines(&dir, lane);
        let committed: Vec<&str> = golden.lines().filter(|l| l.starts_with(lane)).collect();
        assert_eq!(written, committed[..written.len()]);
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
    let file = settings(&dir, 15);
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
    assert!(!lines(&dir, "live").is_empty(), "{said}");
    goes_on(&dir, &file, 3);
}

// REQ: OA-NOD-061, OA-NOD-062, OA-NOD-064
#[test]
fn a_node_with_its_network_off_opens_no_socket_and_its_folder_is_its_own() {
    // Derivation: the recording begins in an hour, so the node only stands. Its first cutoff is the end of
    // the first second after 21:00:00Z. Linux names each open file of a process in /proc, a socket as
    // `socket:[number]`. A node with no peers does not say that its results count with them.
    let dir = Fresh::new("off");
    let file = settings(&dir, 3_600);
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
