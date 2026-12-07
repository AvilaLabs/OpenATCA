#![allow(clippy::expect_used)]

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regional-scale-load"))
        .args(args)
        .output()
        .expect("run the scale-load binary")
}

// REQ: OA-REG-061
#[test]
fn an_unknown_flag_is_refused_with_the_usage_and_exit_code_two() {
    let result = run(&["--no-such-flag"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("usage"));
}

// REQ: OA-REG-061
#[test]
fn a_clip_flag_is_accepted_and_a_missing_clip_fails_the_run_with_exit_code_one() {
    let result = run(&["--clip", "/nonexistent/oa-no-such.clip"]);
    assert_eq!(result.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("run failed"), "stderr: {stderr}");
    assert!(!stderr.contains("usage"), "stderr: {stderr}");
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("oa-recovery-cli-{name}-{}", std::process::id()))
}

// Derivation: 30 aircraft for 2 s of warm-up and 3 s measured are 5 logged cutoffs, so the run
// reports 5 session seconds and 5 records, replays them in a process of its own, matches, exits 0
// and removes the log and its evidence.
// REQ: OA-REG-079
#[test]
fn recovery_replays_the_logged_load_in_a_fresh_process_and_matches() {
    let dir = scratch("match");
    let _ = std::fs::remove_dir_all(&dir);
    let result = run(&[
        "--recovery",
        dir.to_str().expect("path"),
        "--aircraft",
        "30",
        "--warmup",
        "2",
        "--seconds",
        "3",
    ]);
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert_eq!(result.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("session_seconds 5\nrecords\t5\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("replay matches live evidence: 5 records"),
        "{stdout}"
    );
    assert!(!dir.exists(), "a match removes the log and its directory");
}

// Derivation: the replay process compares the log with the evidence file beside it. With the
// first evidence line changed it says where the replay differs and exits 1; the run keeps the
// files, as the parent does on a mismatch.
// REQ: OA-REG-079
#[test]
fn a_replay_process_whose_evidence_differs_exits_one() {
    use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
    use oa_regional_session::scale_run::RunConfig;
    let dir = scratch("differ");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("directory");
    let log = dir.join("session.oalog");
    let config = RunConfig {
        load: LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        },
        seconds: 3,
        warmup_s: 2,
        render: false,
        msaw: false,
        ca_reference: false,
    };
    oa_regional_session::scale_recovery::record(&config, &log).expect("record");
    let evidence = oa_regional_session::input_log_file::evidence_path(&log);
    let (mut file, _) = oa_sealed::open_regular(&evidence).expect("evidence");
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text).expect("read");
    drop(file);
    let changed = text.replacen("frame\t", "frame\t7", 1);
    assert_ne!(changed, text);
    std::io::Write::write_all(
        &mut std::fs::File::create(&evidence).expect("create"),
        changed.as_bytes(),
    )
    .expect("write");
    let result = run(&["--recovery-replay", log.to_str().expect("path")]);
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert_eq!(result.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("differs"), "{stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-079
#[test]
fn recovery_keeps_the_log_and_its_evidence_when_asked_and_replays_in_a_fresh_process() {
    let dir = scratch("keep");
    let _ = std::fs::remove_dir_all(&dir);
    let args = [
        "--recovery",
        dir.to_str().expect("path"),
        "--keep",
        "--aircraft",
        "30",
        "--warmup",
        "2",
        "--seconds",
        "3",
    ];
    let result = run(&args);
    assert_eq!(result.status.code(), Some(0));
    let log = dir.join("session.oalog");
    assert!(log.exists() && dir.join("session.oalog.evidence").exists());
    let fresh = run(&["--recovery-replay", log.to_str().expect("path")]);
    let stdout = String::from_utf8_lossy(&fresh.stdout);
    assert_eq!(fresh.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("replay matches live evidence: 5 records"),
        "{stdout}"
    );
    // The directory is new: a second run into it is refused with its reason.
    let again = run(&args);
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("recovery directory"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the load tool replays a log in its own process and spawns none, so the path of the
// rounds it prints at the start is the path the replay hashes on. A run with `--scalar-sha256` says
// `scalar`, and a replay of its log with the flag says it too; a replay without the flag is a fresh
// process on the CPU's own path, and it matches the evidence of the scalar run (the digests are the
// same on both paths).
// REQ: OA-SHA-005
#[test]
fn the_scalar_flag_names_the_rounds_of_the_run_and_its_replay_and_the_digests_are_the_same_either_way(
) {
    let dir = scratch("scalar");
    let _ = std::fs::remove_dir_all(&dir);
    let live = run(&[
        "--recovery",
        dir.to_str().expect("path"),
        "--keep",
        "--scalar-sha256",
        "--aircraft",
        "30",
        "--warmup",
        "2",
        "--seconds",
        "3",
    ]);
    let stdout = String::from_utf8_lossy(&live.stdout);
    assert_eq!(live.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("sha256 rounds\tscalar"), "{stdout}");
    assert!(
        stdout.contains("replay matches live evidence: 5 records"),
        "{stdout}"
    );
    let log = dir.join("session.oalog");
    let log = log.to_str().expect("path");
    let flagged = run(&["--recovery-replay", log, "--scalar-sha256"]);
    let flagged_out = String::from_utf8_lossy(&flagged.stdout);
    assert_eq!(flagged.status.code(), Some(0), "{flagged_out}");
    assert!(
        flagged_out.contains("sha256 rounds\tscalar"),
        "{flagged_out}"
    );
    let plain = run(&["--recovery-replay", log]);
    let plain_out = String::from_utf8_lossy(&plain.stdout);
    assert_eq!(plain.status.code(), Some(0), "{plain_out}");
    assert!(plain_out.contains("sha256 rounds\t"), "{plain_out}");
    assert!(
        plain_out.contains("replay matches live evidence: 5 records"),
        "{plain_out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
