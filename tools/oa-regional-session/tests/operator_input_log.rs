//! The operated console writes every state-changing call to the input log with `--input-log`, and
//! a session rebuilt from that file alone gives the evidence the live run wrote beside it.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;
use common::RunCopiedBinary;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-log-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// A private copy of the console: the executable seal refuses Cargo's hard-linked artifact.
fn console_copy() -> PathBuf {
    let path = temp_path("bin");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-console"), &path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn run(executable: &Path, args: &[&str]) -> std::process::Output {
    Command::new(executable)
        .args(args)
        .output_retrying()
        .unwrap()
}

// REQ: OA-REG-006
#[test]
fn a_console_session_log_replays_from_its_file_with_identical_evidence() {
    // The example recording without its controller commands: each command is an entry-chain
    // record stamped with the process clock, which is not an input the log holds.
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv");
    let rows = fs::read_to_string(example).unwrap();
    let input = temp_path("input");
    let kept: Vec<&str> = rows
        .lines()
        .filter(|row| !row.contains("\tCOMMAND\t"))
        .collect();
    fs::write(&input, kept.join("\n") + "\n").unwrap();
    let script = temp_path("script");
    let output = temp_path("out");
    let log = temp_path("log");
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let executable = console_copy();
    // A selection, a preview, a take armed and then cancelled by the next frame, a controller
    // tool. No entry is sent.
    fs::write(
        &script,
        b"NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nPREVIEW ASSIGNED 15000\nHO_TAKE 2\nTRAIL 5\nNEXT\nQUIT\n",
    )
    .unwrap();
    let live = run(
        &executable,
        &[
            "--input",
            input.to_str().unwrap(),
            "--synthetic-model",
            "--out",
            output.to_str().unwrap(),
            "--script",
            script.to_str().unwrap(),
            "--input-log",
            log.to_str().unwrap(),
        ],
    );
    assert!(
        live.status.success(),
        "{}",
        String::from_utf8_lossy(&live.stderr)
    );
    let lines = fs::read_to_string(&evidence).unwrap();
    for needle in ["\tframe\t", "\tcontrol\t", "\ttake\t", "\tdone\t"] {
        assert!(lines.contains(needle), "evidence lacks {needle}:\n{lines}");
    }
    // The console's entry chain is the first record, so the replay rebuilds it too.
    assert!(lines
        .lines()
        .next()
        .unwrap()
        .contains("audit chain Entry started"));

    let replay = run(
        &executable,
        &[
            "--synthetic-model",
            "--replay-log",
            log.to_str().unwrap(),
            "--check-evidence",
            evidence.to_str().unwrap(),
        ],
    );
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    assert!(String::from_utf8_lossy(&replay.stdout).contains("replay matches live evidence"));

    // An altered evidence line is named by its record.
    let altered = temp_path("altered");
    fs::write(&altered, lines.replacen("\tframe\t", "\tframe\t00", 1)).unwrap();
    let refused = run(
        &executable,
        &[
            "--synthetic-model",
            "--replay-log",
            log.to_str().unwrap(),
            "--check-evidence",
            altered.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("differs"));
    for path in [&input, &script, &log, &evidence, &altered, &executable] {
        let _ = fs::remove_file(path);
    }
    let _ = fs::remove_dir_all(&output);
}
