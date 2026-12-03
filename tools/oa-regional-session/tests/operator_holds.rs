//! Holds at the operated console: the commands a controller types, the refusals they get word for
//! word, and a session rebuilt from its input log alone with the same limits.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_holds, run_script_session_with_holds,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-holds-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn limits() -> Option<oa_hold::Config> {
    Some(oa_hold::Config {
        efc_warn_ns: 600_000_000_000,
        max_efc_ahead_ns: 86_400_000_000_000,
    })
}

/// Runs `script` over the example recording; the journal of the session and the log path.
fn session(script: &str, holds: Option<oa_hold::Config>) -> (String, PathBuf, PathBuf) {
    let input = temp_path("input");
    fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
        &input,
    )
    .unwrap();
    let script_path = temp_path("script");
    fs::write(&script_path, script).unwrap();
    let output = temp_path("out");
    let log = temp_path("log");
    run_script_session_with_holds(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script_path,
        Some(&log),
        holds,
    )
    .expect("the console session runs");
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script_path);
    (journal, output, log)
}

fn console_rows(journal: &str) -> Vec<String> {
    journal
        .lines()
        .filter(|line| line.starts_with("CONSOLE\t"))
        .map(|line| line.split('\t').nth(4).unwrap().to_owned())
        .collect()
}

// Derivation: the example recording's first receipt group is at 1 s on the session clock, which
// is 00:00:01 on day 0, so EFC=1230 is 12:30 the same day and 0000 is the next midnight. The
// first hold is entered; a second entry for the flight is refused by name; the EFC is revised to
// 1245 and withdrawn; the stack and the list name the hold; a cancel removes it.
// REQ: OA-FLT-061, OA-DSP-125
#[test]
fn a_controller_enters_amends_lists_and_cancels_a_hold_and_a_replay_agrees() {
    let script = "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\n\
        HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S ALT=5000 EFC=1230\n\
        HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S\n\
        HOLD EFC 1245\nHOLDS\nHOLDS FIX=KUBBS\nHOLD NOEFC\nHOLD NOEFC\n\
        HOLD AMEND FIX=KUBBS CRS=90 TURN=L LEG=2.5NM\nHOLDS\nHOLD CANCEL\nHOLDS\nHOLD CANCEL\n\
        HOLD FIX=KUBBS CRS=270 TURN=R LEG=60S EFC=0000\nQUIT\n";
    let (journal, output, log) = session(script, limits());
    let rows = console_rows(&journal);
    let expect = [
        "HOLD KUBBS ACCEPTED V1 AUDIT 1",
        "HOLD KUBBS REFUSED: the flight already has a hold; amend it",
        "HOLD EFC ACCEPTED V2 AUDIT 3",
        "HOLDS 1 EFC PASSED 0 DUE 0 | ABC101 KUBBS ALT 5000 EFC 1245Z EFC AHEAD",
        "HOLDS KUBBS 1 | ABC101 ALT 5000 EFC 1245Z",
        "HOLD NOEFC ACCEPTED V3 AUDIT 4",
        "HOLD NOEFC REFUSED: the hold has no EFC to withdraw",
        "HOLD AMEND KUBBS ACCEPTED V4 AUDIT 6",
        "HOLDS 1 EFC PASSED 0 DUE 0 | ABC101 KUBBS ALT NONE EFC NONE NO EFC",
        "HOLD CANCEL ACCEPTED V4 AUDIT 7",
        "HOLDS 0",
        "HOLD CANCEL REFUSED: the flight has no hold",
        "HOLD KUBBS ACCEPTED V5 AUDIT 9",
    ];
    let held: Vec<_> = rows.iter().filter(|r| r.starts_with("HOLD")).collect();
    assert_eq!(held, expect.iter().collect::<Vec<_>>(), "{rows:#?}");
    // The stack row has no EFC state word beyond the time, and the full lines are journaled.
    assert!(journal.contains("HOLDLIST\t"));
    assert!(journal.contains("HOLDSTACK\t"));
    // A replay from the log alone, with the same limits, matches the live evidence; without the
    // limits it differs at the first hold record.
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let report =
        replay_input_log_with_holds(&log, &ModelSource::Synthetic, Some(&evidence), limits())
            .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let without = replay_input_log_with_holds(&log, &ModelSource::Synthetic, Some(&evidence), None);
    assert!(without.unwrap_err().contains("differs"));
    cleanup(&[&log, &evidence], &output);
}

// REQ: OA-FLT-061
#[test]
fn without_limits_every_hold_command_is_refused_and_the_scope_says_nothing_of_holds() {
    let script =
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHOLD FIX=KUBBS CRS=270 TURN=R LEG=60S\nHOLDS\n\
        HOLDS FIX=KUBBS\nQUIT\n";
    let (journal, output, log) = session(script, None);
    let rows = console_rows(&journal);
    let refused: Vec<_> = rows
        .iter()
        .filter(|r| r.starts_with("HOLD") || r.contains("hold limits"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        refused,
        [
            "HOLD KUBBS REFUSED: hold limits not configured",
            "hold limits not configured",
            "HOLD LIST NOT SHOWN: hold limits not configured"
        ]
    );
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    cleanup(&[&log, &evidence], &output);
}

// REQ: OA-FLT-061
#[test]
fn an_unselected_flight_and_a_missing_actor_are_refused_never_guessed() {
    let script =
        "NEXT\nNEXT\nACTOR 1\nHOLD FIX=KUBBS CRS=270 TURN=R LEG=60S\nSELECT ABC101\nQUIT\n";
    let (journal, output, log) = session(script, limits());
    assert!(journal.contains("REFUSAL\t4\tHOLD requires a selected flight"));
    let script = "NEXT\nNEXT\nSELECT ABC101\nHOLD CANCEL\nQUIT\n";
    let (journal, output2, log2) = session(script, limits());
    assert!(journal.contains("HOLD requires an ACTOR"));
    for (l, o) in [(&log, &output), (&log2, &output2)] {
        let evidence = PathBuf::from(format!("{}.evidence", l.display()));
        cleanup(&[l, &evidence], o);
    }
}

fn args(extra: &[&str]) -> Result<Option<oa_hold::Config>, String> {
    let mut all: Vec<String> = [
        "--input",
        "i",
        "--out",
        "o",
        "--synthetic-model",
        "--script",
        "s",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    all.extend(extra.iter().map(|s| (*s).to_owned()));
    parse_args(&all).map(|o| o.holds)
}

// Derivation: the limits are given in whole seconds and both or neither. 600 s is 6e11 ns. The
// library bound is one day (86,400 s): at it the limit is taken and one second over it is refused
// by name; zero is refused as not positive.
// REQ: OA-FLT-061
#[test]
fn the_hold_limits_are_both_or_neither_and_are_checked_at_startup() {
    assert_eq!(args(&[]).unwrap(), None);
    assert_eq!(
        args(&[
            "--hold-efc-warn-s",
            "600",
            "--hold-max-efc-ahead-s",
            "86400"
        ])
        .unwrap()
        .unwrap(),
        oa_hold::Config {
            efc_warn_ns: 600_000_000_000,
            max_efc_ahead_ns: 86_400_000_000_000
        }
    );
    let together = "--hold-efc-warn-s and --hold-max-efc-ahead-s are given together or not at all";
    assert_eq!(args(&["--hold-efc-warn-s", "600"]).unwrap_err(), together);
    assert_eq!(
        args(&["--hold-max-efc-ahead-s", "600"]).unwrap_err(),
        together
    );
    assert_eq!(
        args(&["--hold-efc-warn-s", "0", "--hold-max-efc-ahead-s", "1"]).unwrap_err(),
        "hold EFC warning time must be positive"
    );
    assert_eq!(
        args(&["--hold-efc-warn-s", "86401", "--hold-max-efc-ahead-s", "1"]).unwrap_err(),
        "hold EFC warning time is over one day"
    );
    assert_eq!(
        args(&["--hold-efc-warn-s", "1", "--hold-max-efc-ahead-s", "86401"]).unwrap_err(),
        "hold limit for an EFC ahead is over one day"
    );
    assert_eq!(
        args(&["--hold-efc-warn-s", "x", "--hold-max-efc-ahead-s", "1"]).unwrap_err(),
        "--hold-efc-warn-s requires a whole number of seconds"
    );
    assert!(args(&[
        "--hold-efc-warn-s",
        "1",
        "--hold-efc-warn-s",
        "2",
        "--hold-max-efc-ahead-s",
        "1"
    ])
    .is_err());
}

fn cleanup(files: &[&Path], dir: &Path) {
    for file in files {
        let _ = fs::remove_file(file);
    }
    let _ = fs::remove_dir_all(dir);
}
