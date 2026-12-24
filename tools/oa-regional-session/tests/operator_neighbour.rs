//! The operated console with a simulated neighbouring facility (`--simulated-neighbour`, OA-IFC-034):
//! the exchange is in the input log and replays to the same evidence, and a session without the
//! option has no record of one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_regional_session::cli::{synthetic_model, ModelSource};
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::fs;
use std::path::{Path, PathBuf};

const NEIGHBOUR: &str = "KZMP=ZMP,KZDC=ZDC";

/// Runs a script of three cutoffs in `dir`; gives its evidence.
fn session(dir: &Path, name: &str, neighbour: Option<&str>) -> Result<String, String> {
    let script = dir.join("script");
    fs::write(&script, "NEXT\nNEXT\nNEXT\nQUIT\n").unwrap();
    let log = dir.join(format!("{name}.oalog"));
    let files = ConsoleFiles {
        simulated_neighbour: neighbour,
        ..ConsoleFiles::default()
    };
    run_script_session_with_files(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &dir.join(format!("{name}.out")),
        &model(dir),
        &script,
        Some(&log),
        None,
        &files,
    )?;
    Ok(fs::read_to_string(evidence(dir, name)).unwrap())
}

fn evidence(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.oalog.evidence"))
}

fn model(dir: &Path) -> ModelSource {
    let path = dir.join("snapshot");
    let bytes = oa_airspace::core::snapshot::encode(&synthetic_model().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    ModelSource::Snapshot(path)
}

// REQ: OA-IFC-034
#[test]
fn a_console_with_a_simulated_neighbour_logs_the_exchange_and_its_log_replays() {
    let dir = std::env::temp_dir().join(format!("oa-console-neighbour-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let with = session(&dir, "with", Some(NEIGHBOUR)).unwrap();
    for line in [
        "neighbours 1",
        "neighbour link opened",
        "neighbour frame",
        "neighbour tick",
    ] {
        assert!(with.contains(line), "{line}: {with}");
    }
    // The neighbour's own request to open, and its answer to ours, which was sent for it to be there.
    assert!(with.matches("neighbour frame").count() >= 2, "{with}");
    let report = replay_input_log_with_files(
        &dir.join("with.oalog"),
        &model(&dir),
        Some(&evidence(&dir, "with")),
        None,
        &ConsoleFiles::default(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let without = session(&dir, "without", None).unwrap();
    assert!(!without.contains("neighbour"), "{without}");
    fs::remove_dir_all(&dir).unwrap();
}

// REQ: OA-IFC-034
#[test]
fn a_simulated_exchange_is_refused_at_a_display_without_a_log_and_in_a_replay() {
    let parse = |line: &str| {
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        parse_args(&args).map(|options| options.simulated_neighbour)
    };
    let script = "--input i --out o --synthetic-model --script s";
    let taken = parse(&format!(
        "{script} --input-log l --simulated-neighbour {NEIGHBOUR}"
    ));
    assert_eq!(taken.unwrap().as_deref(), Some(NEIGHBOUR));
    let device =
        "--input i --out o --synthetic-model --drm d --tty t --connector 1 --input-device e";
    for (line, said) in [
        (
            format!("{script} --simulated-neighbour {NEIGHBOUR}"),
            "needs --input-log",
        ),
        (
            format!("{script} --input-log l --simulated-neighbour KZMP"),
            "OURS=CODE,THEIRS=CODE",
        ),
        (
            format!("{device} --simulated-neighbour {NEIGHBOUR}"),
            "its traffic is not real",
        ),
        (
            format!("--synthetic-model --replay-log l --simulated-neighbour {NEIGHBOUR}"),
            "takes the neighbour from the log",
        ),
    ] {
        let refused = parse(&line).unwrap_err();
        assert!(refused.contains(said), "{line}: {refused}");
    }
}
