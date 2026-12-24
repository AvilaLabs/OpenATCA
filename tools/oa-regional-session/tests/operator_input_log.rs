//! The operated console writes every state-changing call to the input log with `--input-log`, and
//! a session rebuilt from that file alone gives the evidence the live run wrote beside it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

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

// REQ: OA-REG-077
#[test]
fn a_console_session_log_replays_from_its_file_with_identical_evidence() {
    // The example recording with its controller commands: each is an entry-chain record whose
    // clock stamp the log holds.
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv");
    let input = temp_path("input");
    fs::copy(example, &input).unwrap();
    let script = temp_path("script");
    let output = temp_path("out");
    let log = temp_path("log");
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let executable = console_copy();
    // A selection, a preview, a take armed and then cancelled by the next frame, a controller
    // tool, and one entry sent through the bridge.
    let mut text = String::from(
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nPREVIEW ASSIGNED 15000\nHO_TAKE 2\nTRAIL 5\nCA_RESTORE 7\nASSIGNED 15000\nENTER\n",
    );
    // Past every receipt group of the recording, so each of its commands is dispatched.
    text.push_str(&"NEXT\n".repeat(12));
    text.push_str("QUIT\n");
    fs::write(&script, text).unwrap();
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
    // The removal of a control that does not exist is refused, and the refusal is in the log.
    assert!(
        lines
            .lines()
            .any(|line| line.contains("audited=") && line.contains("chain=")),
        "evidence lacks the alert control:\n{lines}"
    );
    // The rule of the entry records, the rules of the traffic and then the console's entry chain come first, so the
    // replay rebuilds the chain under the rules it was written under.
    let first: Vec<&str> = lines.lines().take(3).collect();
    assert!(first[0].contains("entry record rule 1"), "{}", first[0]);
    let rules = format!(
        "session rules {}",
        oa_regional_session::session_rules::PRESENT
    );
    assert!(first[1].contains(&rules), "{}", first[1]);
    assert!(
        first[2].contains("audit chain Entry started"),
        "{}",
        first[2]
    );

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

fn console_run(input: &Path, script: &Path, log: Option<&Path>) -> PathBuf {
    let output = temp_path("run");
    oa_regional_session::operator::run_script_session(
        input,
        &output,
        &oa_regional_session::cli::ModelSource::Synthetic,
        script,
        log,
    )
    .expect("the console session runs");
    output
}

// REQ: OA-REG-078
#[test]
fn a_console_whose_log_fills_publishes_every_frame_and_says_so() {
    let input = temp_path("fill-input");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let script = temp_path("fill-script");
    let mut text = String::from("NEXT\nSELECT ABC101\nACTOR 1\nASSIGNED 15000\nENTER\n");
    text.push_str(&"NEXT\n".repeat(9));
    text.push_str("QUIT\n");
    fs::write(&script, text).unwrap();
    let free = console_run(&input, &script, None);
    let log = temp_path("fill-log");
    // The next file cannot be made: a folder has its unnamed name.
    let unnamed = PathBuf::from(format!(
        "{}.000001.new-{}",
        log.display(),
        std::process::id()
    ));
    fs::create_dir(&unnamed).unwrap();
    // Room for a handful of records: the two rules, the chain start, the start of the session, a step
    // or two, then the bound.
    oa_regional_session::input_log_file::set_thread_limits(Some((9, u64::MAX)));
    let logged = console_run(&input, &script, Some(&log));
    oa_regional_session::input_log_file::set_thread_limits(None);
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let lines = fs::read_to_string(&evidence).unwrap();
    let stopped = lines
        .lines()
        .find(|line| line.starts_with("stopped\t"))
        .expect("the evidence file says where the log stopped");
    assert!(
        stopped.starts_with("stopped\t9\tinput log full"),
        "{stopped}"
    );
    assert!(lines.lines().last().unwrap().starts_with("unlogged\t"));
    // Every frame of the free run was published, and the ones before the stop are the same.
    let frames = |dir: &Path| -> Vec<String> {
        fs::read_to_string(dir.join("manifest.tsv"))
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("frame\t"))
            .map(str::to_owned)
            .collect()
    };
    let (live, free_frames) = (frames(&logged), frames(&free));
    assert_eq!(live.len(), free_frames.len());
    assert!(live.len() >= 8, "{} frames", live.len());
    assert_eq!(live[0], free_frames[0]);
    assert!(
        live.iter().zip(&free_frames).any(|(a, b)| a != b),
        "a frame after the stop carries the strip line"
    );
    // The records it holds replay to the live evidence of those records.
    let report = oa_regional_session::operator::replay_input_log(
        &log,
        &oa_regional_session::cli::ModelSource::Synthetic,
        Some(&evidence),
    )
    .expect("the valid prefix matches the live evidence");
    assert!(
        report.contains("replay matches live evidence: 9 records"),
        "{report}"
    );
    assert!(report.ends_with("AND FOR NOTHING AFTER IT"), "{report}");
    assert!(!logged.join("COMPLETE").exists());
    assert!(logged.join("CLOSED_LOG_PARTIAL").exists());
    for path in [&input, &script, &log, &evidence] {
        let _ = fs::remove_file(path);
    }
    let _ = fs::remove_dir_all(&logged);
    let _ = fs::remove_dir_all(&free);
    let _ = fs::remove_dir_all(&unnamed);
}
