//! The session binary's own options, through the built binary: what it refuses before it
//! touches a file, and a logged run replayed from its log alone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;
use common::RunCopiedBinary;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SECOND: i64 = 1_000_000_000;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-session-args-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A private copy of the binary: the executable seal refuses Cargo's hard-linked artifact.
fn binary_copy() -> &'static Path {
    static COPY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    COPY.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("oa-session-args-bin-{}", std::process::id()));
        fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    })
}

fn session(args: &[&str]) -> Output {
    Command::new(binary_copy())
        .args(args)
        .output_retrying()
        .expect("run the session binary")
}

fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for second in 1..=3_i64 {
        let t = second * SECOND;
        let lon = -869_990_000 + second * 12_000;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    text
}

fn assert_usage(args: &[&str]) {
    let result = session(args);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(2), "{args:?}: {stderr}");
    assert!(
        stderr.starts_with("oa-regional-session: usage: oa-regional-session run --input FILE"),
        "{args:?} must be a usage error: {stderr}"
    );
}

// REQ: OA-REG-077
#[test]
fn every_log_and_evidence_option_misuse_is_a_usage_error_before_any_file_is_read() {
    // Nothing named here exists: an accepted shape would fail on the file, not as usage.
    let gone = "/nonexistent-oa-session-args";
    let run = ["run", "--input", gone, "--out", gone, "--synthetic-model"];
    let with = |extra: &[&str]| -> Vec<String> {
        run.iter().chain(extra).map(|s| (*s).to_owned()).collect()
    };
    let cases: Vec<Vec<String>> = vec![
        with(&["--input-log", "a", "--input-log", "b"]),
        with(&["--input-log", "a", "--input-log", "a"]),
        with(&["--check-evidence", "e"]),
        // The log and evidence belong to `run` and `replay-log`, not to `stage`.
        ["stage", "--input", gone, "--out", gone, "--input-log", "a"]
            .map(String::from)
            .to_vec(),
        [
            "stage",
            "--input",
            gone,
            "--out",
            gone,
            "--check-evidence",
            "e",
        ]
        .map(String::from)
        .to_vec(),
        // A replay needs its log and takes no recording or output.
        ["replay-log", "--synthetic-model"]
            .map(String::from)
            .to_vec(),
        ["replay-log", "--synthetic-model", "--input", gone]
            .map(String::from)
            .to_vec(),
        ["replay-log", "--synthetic-model", "--out", gone]
            .map(String::from)
            .to_vec(),
        [
            "replay-log",
            "--synthetic-model",
            "--input-log",
            "a",
            "--input",
            gone,
        ]
        .map(String::from)
        .to_vec(),
        [
            "replay-log",
            "--synthetic-model",
            "--input-log",
            "a",
            "--out",
            gone,
        ]
        .map(String::from)
        .to_vec(),
        [
            "replay-log",
            "--synthetic-model",
            "--input-log",
            "a",
            "--input",
            gone,
            "--out",
            gone,
        ]
        .map(String::from)
        .to_vec(),
        [
            "replay-log",
            "--synthetic-model",
            "--input-log",
            "a",
            "--input-log",
            "b",
        ]
        .map(String::from)
        .to_vec(),
        [
            "replay-log",
            "--synthetic-model",
            "--input-log",
            "a",
            "--check-evidence",
            "e",
            "--check-evidence",
            "f",
        ]
        .map(String::from)
        .to_vec(),
        // A model is needed to run or replay.
        ["replay-log", "--input-log", "a"]
            .map(String::from)
            .to_vec(),
        ["run", "--input", gone, "--out", gone]
            .map(String::from)
            .to_vec(),
    ];
    for case in cases {
        let refs: Vec<&str> = case.iter().map(String::as_str).collect();
        assert_usage(&refs);
    }
}

// REQ: OA-REG-077
#[test]
fn a_logged_run_replays_from_its_log_and_a_changed_evidence_line_is_refused() {
    let dir = temp("replay");
    let input = dir.join("input.tsv");
    let out = dir.join("out");
    let log = dir.join("input.oalog");
    fs::write(&input, rows()).unwrap();
    let live = session(&[
        "run",
        "--input",
        input.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--synthetic-model",
        "--input-log",
        log.to_str().unwrap(),
    ]);
    assert!(
        live.status.success(),
        "{}",
        String::from_utf8_lossy(&live.stderr)
    );
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let lines = fs::read_to_string(&evidence).unwrap();
    assert!(lines.lines().any(|l| l.contains("\tframe\t")), "{lines}");

    let log_text = log.to_str().unwrap();
    let ok = session(&[
        "replay-log",
        "--synthetic-model",
        "--input-log",
        log_text,
        "--check-evidence",
        evidence.to_str().unwrap(),
    ]);
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let said = String::from_utf8_lossy(&ok.stdout);
    assert!(said.starts_with("replay matches live evidence: "), "{said}");
    let records: usize = said
        .trim_end()
        .strip_prefix("replay matches live evidence: ")
        .and_then(|rest| rest.strip_suffix(" records"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(records, lines.lines().count());

    // Evidence that differs is refused, and the refusal names the difference.
    let altered = dir.join("altered.evidence");
    fs::write(&altered, lines.replacen("\tframe\t", "\tframe\t00", 1)).unwrap();
    let refused = session(&[
        "replay-log",
        "--synthetic-model",
        "--input-log",
        log_text,
        "--check-evidence",
        altered.to_str().unwrap(),
    ]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("differs"));
    assert!(refused.stdout.is_empty());

    // Without a check, the replay prints one evidence line per record: the live evidence.
    let plain = session(&["replay-log", "--synthetic-model", "--input-log", log_text]);
    assert!(plain.status.success());
    assert_eq!(
        String::from_utf8_lossy(&plain.stdout).trim_end(),
        lines.trim_end()
    );

    // A log that does not exist is refused, not replayed as empty.
    let missing = session(&[
        "replay-log",
        "--synthetic-model",
        "--input-log",
        dir.join("absent.oalog").to_str().unwrap(),
    ]);
    assert_eq!(missing.status.code(), Some(2));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(binary_copy());
}
