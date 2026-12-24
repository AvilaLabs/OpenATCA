//! The adapter's log of its runs (OA-AUDIT-024), through the real program.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const STREAM: &str = "DIS2 dis-thread 0.1.0\nC 1300000 300000 120000\n\
B 1796914802000\nT a1256a 322985749 -863690996 450 -31398 8237 A 80\n\
H status=ok ca_incomplete=0\nE 1796914802000 1 0\n";

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-dis-log-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

/// Runs the adapter on `stream`; whether it ended well, and its standard error.
fn run(dir: &Path, more: &[&str], stream: &str) -> (bool, String) {
    // seal-allow: runs this crate's own program on a stream written here
    let mut child = Command::new(env!("CARGO_BIN_EXE_oa-dis-adapter"))
        .arg("--socket")
        .arg(dir.join("s"))
        .args(more)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // One that refuses the stream closes the pipe, and the write may fail.
    let _ = child.stdin.take().unwrap().write_all(stream.as_bytes());
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), said)
}

// Derivation: a run of one block and a run that is refused append four lines to the file beside the
// socket: each start with who and from where, each end with the frames served (one, none) and why.
// REQ: OA-AUDIT-024
#[test]
fn each_run_appends_its_start_and_its_end() {
    let dir = folder("runs");
    let (ok, said) = run(&dir, &[], STREAM);
    assert!(ok && !said.contains("NOT LOGGED"), "{said}");
    assert!(!run(&dir, &[], "DIS9 other\n").0);
    // seal-allow: reads back a file the test's own run wrote in its temp dir
    let text = std::fs::read_to_string(dir.join("s.log")).unwrap();
    let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    let kinds: Vec<&str> = lines.iter().map(|fields| fields[0]).collect();
    assert_eq!(kinds, ["START", "END", "START", "END"], "{text}");
    assert_eq!(lines[0][2], lines[1][2], "one process");
    let user = lines[0][3].strip_prefix("user ").unwrap();
    assert!(user.parse::<u32>().is_ok(), "{text}");
    assert_eq!(lines[0][6], "from standard input");
    assert_eq!(lines[1][3..], ["1 frames", "\"the stream ended\""]);
    assert_eq!(lines[3][3], "0 frames");
    assert!(lines[3][4].contains("not a DIS2 stream"), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
}

// Derivation: a log that cannot be opened, and a pipe nobody reads, which blocks whoever opens it to
// write, both leave the run as it was, and standard error says that the lines are missing.
// REQ: OA-AUDIT-024
#[test]
fn a_log_that_takes_nothing_does_not_hold_the_picture() {
    let dir = folder("held");
    let pipe = dir.join("pipe");
    // seal-allow: makes an empty pipe in the test's own temp dir
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    for (log, missing) in [(&dir, "START NOT LOGGED"), (&pipe, "END NOT LOGGED")] {
        let (ok, said) = run(&dir, &["--log", log.to_str().unwrap()], STREAM);
        assert!(ok && said.contains(missing), "{said}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
