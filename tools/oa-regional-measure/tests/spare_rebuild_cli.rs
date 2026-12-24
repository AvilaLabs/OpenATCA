#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! The spare node as a separate process (OA-REG-104).

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn program() -> Command {
    Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
}

fn run(args: &[&str]) -> Output {
    program().args(args).output().expect("run the program")
}

fn scratch(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("oa-spare-cli-{name}-{}", std::process::id()))
}

/// A kept log of 5 records in a new directory, written by the program itself.
fn written(name: &str, extra: &[&str]) -> (PathBuf, PathBuf) {
    let dir = scratch(name);
    let _ = std::fs::remove_dir_all(&dir);
    let mut args = vec!["--recovery", dir.to_str().expect("path"), "--keep"];
    args.extend_from_slice(&["--aircraft", "30", "--warmup", "2", "--seconds", "3"]);
    args.extend_from_slice(extra);
    assert_eq!(run(&args).status.code(), Some(0));
    let log = dir.join("session.oalog");
    (dir, log)
}

fn spare(log: &Path, extra: &[&str]) -> Output {
    let mut args = vec!["--spare-rebuild", log.to_str().expect("path")];
    args.extend_from_slice(extra);
    run(&args)
}

fn copy_of(log: &Path, name: &str, keep: Option<usize>) -> PathBuf {
    let mut bytes = std::fs::read(log).expect("log");
    if let Some(keep) = keep {
        bytes.truncate(keep);
    }
    let copy = log.with_file_name(name);
    std::fs::write(&copy, bytes).expect("copy");
    let evidence = std::fs::read(log.with_file_name("session.oalog.evidence")).expect("evidence");
    std::fs::write(log.with_file_name(format!("{name}.evidence")), evidence)
        .expect("evidence copy");
    copy
}

// Derivation: 30 aircraft for 2 s of warm-up and 3 s measured are 5 logged cutoffs. A fresh process
// rebuilds all 5, verifies all 5, prints the last frame's digests, the time, and exits 0.
// REQ: OA-REG-104
#[test]
fn a_fresh_process_rebuilds_a_finished_log_and_reports_the_digests() {
    let (dir, log) = written("finished", &[]);
    let result = spare(&log, &[]);
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert_eq!(result.status.code(), Some(0), "{stdout}");
    for want in [
        "spare-rebuild\tmode finished\nrecords\t5\nrecords_verified\t5\n",
        "last_frame_record\t4\n",
        "\nstate_sha256\t",
        "\nsafety_alerts_sha256\t",
        "\nterrain_volumes_sha256\t",
        "\nrebuild_wall_s\t",
        "\nresult\tmatch",
    ] {
        assert!(stdout.contains(want), "{want:?} not in {stdout}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a log of 5 records cut in the middle of its last record is what a log being written looks
// like. With --live the process rebuilds the 4 whole records and says it cut bytes; without it the cut
// log is refused at record 4 and the process exits 1.
// REQ: OA-REG-104
#[test]
fn a_log_cut_mid_record_is_rebuilt_to_its_last_whole_record_only_when_live() {
    let (dir, log) = written("cut", &[]);
    let size = std::fs::metadata(&log).expect("size").len() as usize;
    let cut = copy_of(&log, "cut.oalog", Some(size - 5));
    let live = spare(&cut, &["--live"]);
    let stdout = String::from_utf8_lossy(&live.stdout);
    assert_eq!(live.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("records\t4\nrecords_verified\t4\nevidence_lines_ahead_of_log\t1\n"),
        "{stdout}"
    );
    assert!(!stdout.contains("cut_bytes\t0\n"), "{stdout}");
    let finished = spare(&cut, &[]);
    assert_eq!(finished.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&finished.stderr);
    assert!(
        stderr.contains("spare rebuild MISMATCH: log refused at record 4: truncated"),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the pixel digest on the evidence line of record 2 is replaced. Records 0 and 1 match; the
// process stops at record 2, exits 1 and names the record and the digest.
// REQ: OA-REG-104
#[test]
fn a_digest_that_differs_exits_one_naming_the_record_and_the_digest() {
    let (dir, log) = written("digest", &[]);
    let evidence = log.with_file_name("session.oalog.evidence");
    let text = std::fs::read_to_string(&evidence).expect("evidence");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut cells: Vec<String> = lines[2].split('\t').map(str::to_owned).collect();
    cells[4] = "1".repeat(64);
    lines[2] = cells.join("\t");
    std::fs::write(&evidence, lines.join("\n") + "\n").expect("write");
    let result = spare(&log, &[]);
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("spare rebuild MISMATCH: record 2: the pixels digest of the frame differs"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&result.stdout).contains("rebuild_wall_s"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a log whose header names another adaptation is refused at record 0 by name. One byte flipped past the header is refused at the record it is in.
// REQ: OA-REG-104
#[test]
fn a_log_from_another_adaptation_and_a_flipped_byte_are_refused() {
    let (dir, log) = written("refused", &[]);
    let foreign = copy_of(&log, "foreign.oalog", None);
    let mut head = std::fs::read(&foreign).expect("log");
    head[20] ^= 1;
    std::fs::write(&foreign, head).expect("write");
    let other = spare(&foreign, &[]);
    assert_eq!(other.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&other.stderr);
    assert!(
        stderr.contains("log refused at record 0: log was written for a different adaptation"),
        "{stderr}"
    );
    let flipped = copy_of(&log, "flip.oalog", None);
    let mut bytes = std::fs::read(&flipped).expect("log");
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    std::fs::write(&flipped, bytes).expect("write");
    for extra in [&[][..], &["--live"][..]] {
        let result = spare(&flipped, extra);
        assert_eq!(result.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("spare rebuild MISMATCH: log refused at record"),
            "{stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the writer is a separate process still running when the spare reads its log. Whatever
// the writer has reached, the spare rebuilds to a whole record and verifies every record it can compare,
// and exits 0; once the writer has exited the same log rebuilds as a finished one, with all 30 records.
// REQ: OA-REG-104
#[test]
fn a_log_being_written_by_another_process_rebuilds_to_its_last_whole_record() {
    let dir = scratch("beside");
    let _ = std::fs::remove_dir_all(&dir);
    let mut writer = program()
        .args(["--recovery", dir.to_str().expect("path"), "--keep"])
        .args(["--aircraft", "300", "--warmup", "5", "--seconds", "25"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the writer");
    let log = dir.join("session.oalog");
    let evidence = dir.join("session.oalog.evidence");
    let started = std::time::Instant::now();
    let seen = loop {
        let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
        if size(&log) > 40 && size(&evidence) > 0 {
            break true;
        }
        if started.elapsed().as_secs() > 60 || writer.try_wait().expect("poll").is_some() {
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let live = spare(&log, &["--live"]);
    let stdout = String::from_utf8_lossy(&live.stdout);
    assert_eq!(
        live.status.code(),
        Some(0),
        "seen {seen}: {stdout}{}",
        String::from_utf8_lossy(&live.stderr)
    );
    assert!(stdout.contains("mode live"), "{stdout}");
    assert_eq!(writer.wait().expect("writer").code(), Some(0));
    let done = spare(&log, &[]);
    let stdout = String::from_utf8_lossy(&done.stdout);
    assert_eq!(done.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("records\t30\nrecords_verified\t30\n"),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a finished log of 5 records is followed to its end and the standby's own log is the same
// bytes, exit 0. The log of an engine that is gone (no closing line, a free lock) is followed too. A
// standby with no feed says so and leaves the session: one with a feed, all of it in the past, is the
// successor after it, and a second with a feed is refused with exit 1 and the reason.
// REQ: OA-REG-137, OA-REG-138
#[test]
fn a_standby_process_follows_a_log_to_its_end_and_a_second_successor_is_refused() {
    let (dir, log) = written("standby", &[]);
    let follow = |own: &str, feed: &[&str]| {
        let own = dir.join(own);
        let (log, own) = (log.to_str().expect("path"), own.to_str().expect("path"));
        run(&[&["--standby", log, own][..], feed].concat())
    };
    let past = ["--feed-from", "1"];
    let finished = follow("own", &[]);
    let stdout = String::from_utf8_lossy(&finished.stdout);
    assert_eq!(finished.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("\nstandby\trecords 5\tcutoffs 5\n"),
        "{stdout}"
    );
    let own = std::fs::read(dir.join("own").join("session.oalog")).expect("own log");
    assert_eq!(own, std::fs::read(&log).expect("log"));

    std::fs::remove_file(log.with_file_name("session.oalog.durable")).expect("the closing line");
    let gone = follow("no-feed", &[]);
    let stdout = String::from_utf8_lossy(&gone.stdout);
    assert_eq!(gone.status.code(), Some(0), "{stdout}");
    let said = "the live engine is gone, and this standby has no feed to go on with";
    assert!(stdout.contains(said), "{stdout}");
    let next = follow("successor", &past);
    let stdout = String::from_utf8_lossy(&next.stdout);
    assert_eq!(next.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("took over\tcutoffs 0"), "{stdout}");
    let second = follow("second", &past);
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("another standby went on from"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}
