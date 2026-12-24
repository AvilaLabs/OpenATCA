#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

//! A session served by one process and taken over by another (OA-REG-139).

use std::io::{BufRead, BufReader, Lines, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The longest a switch may leave a display without a new frame, in milliseconds (row w5-04).
const GAP_LIMIT_MS: i64 = 5_000;
/// The cutoffs of the feed, one a second.
const LAST: &str = "40";

/// A process this test started, killed and waited for when dropped.
struct Engine {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One frame line: the number of the frame, its receipt second, and when it was made.
#[derive(Clone, Copy, Debug)]
struct Frame {
    number: u64,
    second: i64,
    made_ms: i64,
}

impl Engine {
    fn start(args: &[&str], feed_from: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
            .args(args)
            .args(["--feed-from", feed_from, "--seconds", LAST])
            .args(["--aircraft", "30", "--variant", "conus"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, lines }
    }

    /// Its next frame, and none when it has ended; what else it said goes to `said`.
    fn frame(&mut self, said: &mut Vec<String>) -> Option<Frame> {
        for line in self.lines.by_ref().map_while(Result::ok) {
            let cells: Vec<&str> = line.split('\t').collect();
            if cells[0] == "frame" {
                return Some(Frame {
                    number: cells[1].parse().unwrap(),
                    second: cells[2].parse().unwrap(),
                    made_ms: cells[3].parse().unwrap(),
                });
            }
            said.push(line);
        }
        None
    }

    fn tell(&mut self, word: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{word}").unwrap();
    }
}

fn length(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |found| found.len())
}

/// A session and its standby, which has followed it to where it is, with the last frame read.
fn in_step(name: &str) -> (PathBuf, Engine, Engine, Frame) {
    let dir = std::env::temp_dir().join(format!("oa-serving-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let (log, own) = (dir.join("live.oalog"), dir.join("own"));
    let (log_arg, own_arg) = (log.to_str().unwrap(), own.to_str().unwrap());
    let from = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let from = from.as_secs().to_string();
    let mut live = Engine::start(&["--serve", log_arg], &from);
    let mut last = live.frame(&mut Vec::new()).unwrap();
    let standby = Engine::start(&["--standby", log_arg, own_arg], &from);
    let begun = Instant::now();
    while length(&own.join("session.oalog")) < length(&log) {
        assert!(begun.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    // A frame made with the standby in step: one after all that was said while it joined.
    let joined = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    while last.made_ms <= i64::try_from(joined.as_millis()).unwrap() {
        last = live.frame(&mut Vec::new()).unwrap();
    }
    (dir, live, standby, last)
}

/// The frames of the standby to its end follow `last` with no cutoff left out or shown twice, the first
/// under a new number and inside the limit.
fn assert_goes_on(mut standby: Engine, last: Frame) {
    let mut said = Vec::new();
    let mut frames = Vec::new();
    while let Some(frame) = standby.frame(&mut said) {
        frames.push(frame);
    }
    assert_eq!(standby.child.wait().unwrap().code(), Some(0), "{said:?}");
    assert!(said.iter().any(|line| line.starts_with("took over")));
    let taken = said.iter().find_map(|line| line.strip_prefix("taken\t"));
    let taken: i64 = taken.unwrap().parse().unwrap();
    assert!((last.made_ms..=frames[0].made_ms).contains(&taken));
    let gap = frames[0].made_ms - last.made_ms;
    println!("gap\t{gap} ms\ttaken\t{} ms", taken - last.made_ms);
    assert!(gap < GAP_LIMIT_MS, "{gap} ms");
    assert!(frames[0].number > last.number + (1 << 20));
    for (frame, due) in frames.iter().zip(last.second + 1..) {
        assert_eq!(frame.second, due);
    }
}

// Derivation: the session is killed right after a frame, with the standby in step. The feed goes on, so
// the next cutoff is due within a second, and the standby makes every frame from the one after the last.
// REQ: OA-REG-139
#[test]
fn a_killed_session_is_taken_over_by_its_standby_with_no_cutoff_left_out() {
    let (dir, mut live, standby, mut last) = in_step("killed");
    live.child.kill().unwrap();
    // What it had said before the kill was shown as well.
    while let Some(frame) = live.frame(&mut Vec::new()) {
        last = frame;
    }
    assert_goes_on(standby, last);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the operator orders the switch at the standby and then closes the session, which ends as it
// should, exit 0.
// REQ: OA-REG-139
#[test]
fn an_ordered_switch_closes_the_session_and_the_standby_goes_on() {
    let (dir, mut live, mut standby, mut last) = in_step("ordered");
    standby.tell("switch");
    live.tell("close");
    while let Some(frame) = live.frame(&mut Vec::new()) {
        last = frame;
    }
    assert_eq!(live.child.wait().unwrap().code(), Some(0));
    assert_goes_on(standby, last);
    let _ = std::fs::remove_dir_all(&dir);
}
