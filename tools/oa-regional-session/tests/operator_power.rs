//! The shell's reading of the host's power at the operated console (row w5-13, OA-REG-121): a
//! change in the directory named by `--power-status` is written to the input log before the cutoff
//! whose frame shows it, a host on mains writes nothing, and the log replays to the same evidence.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{synthetic_model, ModelSource};
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-power-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn supply(dir: &Path, name: &str, files: &[(&str, &str)]) {
    let at = dir.join(name);
    fs::create_dir_all(&at).unwrap();
    for (file, text) in files {
        fs::write(at.join(file), format!("{text}\n")).unwrap();
    }
}

struct Run {
    log: PathBuf,
    evidence: String,
    output: PathBuf,
}

fn session(power: Option<&Path>, snapshot: &Path) -> Run {
    let input = temp_path("input");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let script = temp_path("script");
    fs::write(&script, "NEXT\nNEXT\nNEXT\nQUIT\n").unwrap();
    let output = temp_path("out");
    let log = temp_path("log");
    let files = ConsoleFiles {
        power_status: power,
        ..ConsoleFiles::default()
    };
    run_script_session_with_files(
        &input,
        &output,
        &ModelSource::Snapshot(snapshot.to_path_buf()),
        &script,
        Some(&log),
        None,
        &files,
    )
    .unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script);
    let evidence = fs::read_to_string(format!("{}.evidence", log.display())).unwrap();
    Run {
        log,
        evidence,
        output,
    }
}

fn snapshot() -> PathBuf {
    let path = temp_path("snapshot");
    fs::write(
        &path,
        oa_airspace::core::snapshot::encode(&synthetic_model().unwrap()).unwrap(),
    )
    .unwrap();
    path
}

fn cleanup(run: &Run) {
    let _ = fs::remove_file(&run.log);
    let _ = fs::remove_file(format!("{}.evidence", run.log.display()));
    let _ = fs::remove_dir_all(&run.output);
}

// REQ: OA-REG-121
#[test]
fn a_host_on_battery_writes_one_power_record_before_its_first_cutoff_and_the_log_replays() {
    let snap = snapshot();
    let dir = temp_path("battery");
    supply(&dir, "AC", &[("type", "Mains"), ("online", "0")]);
    supply(
        &dir,
        "BAT0",
        &[("type", "Battery"), ("time_to_empty_now", "1800")],
    );
    let run = session(Some(&dir), &snap);
    // The record is in the evidence once, and ahead of the first frame.
    assert_eq!(
        run.evidence.matches("power battery 1800 s").count(),
        1,
        "{}",
        run.evidence
    );
    let at_power = run.evidence.find("power battery").unwrap();
    let at_frame = run.evidence.find("frame").unwrap_or(usize::MAX);
    assert!(at_power < at_frame, "{}", run.evidence);
    let evidence = PathBuf::from(format!("{}.evidence", run.log.display()));
    let report = replay_input_log_with_files(
        &run.log,
        &ModelSource::Snapshot(snap.clone()),
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    cleanup(&run);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_file(&snap);
}

// REQ: OA-REG-121
#[test]
fn a_host_on_mains_or_with_no_power_directory_writes_no_power_record() {
    let snap = snapshot();
    let dir = temp_path("mains");
    supply(&dir, "AC", &[("type", "Mains"), ("online", "1")]);
    let on_mains = session(Some(&dir), &snap);
    assert!(
        !on_mains.evidence.contains("power"),
        "{}",
        on_mains.evidence
    );
    let none = temp_path("none");
    fs::create_dir_all(&none).unwrap();
    let silent = session(Some(&none), &snap);
    assert!(!silent.evidence.contains("power"));
    let off = session(None, &snap);
    assert!(!off.evidence.contains("power"));
    for run in [&on_mains, &silent, &off] {
        cleanup(run);
    }
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&none);
    let _ = fs::remove_file(&snap);
}

// REQ: OA-REG-121
#[test]
fn the_console_takes_the_power_status_directory_as_an_option() {
    let args: Vec<String> = [
        "--input",
        "in.tsv",
        "--out",
        "out",
        "--synthetic-model",
        "--script",
        "s.txt",
        "--power-status",
        "/tmp/power",
    ]
    .iter()
    .map(|a| (*a).to_owned())
    .collect();
    let options = parse_args(&args).unwrap();
    assert_eq!(options.power_status, Some(PathBuf::from("/tmp/power")));
    let mut twice = args.clone();
    twice.extend(["--power-status".to_owned(), "/tmp/other".to_owned()]);
    assert!(parse_args(&twice).is_err());
}
