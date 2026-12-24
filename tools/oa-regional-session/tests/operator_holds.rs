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
        "HOLD KUBBS ACCEPTED V1 AUDIT 3",
        "HOLD KUBBS REFUSED: the flight already has a hold; amend it",
        "HOLD EFC ACCEPTED V2 AUDIT 5",
        "HOLDS 1 EFC PASSED 0 DUE 0 | ABC101 KUBBS ALT 5000 EFC 1245Z EFC AHEAD FIX TIME AT NEXT FRAME",
        "HOLDS KUBBS 1 | ABC101 ALT 5000 EFC 1245Z",
        "HOLD NOEFC ACCEPTED V3 AUDIT 6",
        "HOLD NOEFC REFUSED: the hold has no EFC to withdraw",
        "HOLD AMEND KUBBS ACCEPTED V4 AUDIT 8",
        "HOLDS 1 EFC PASSED 0 DUE 0 | ABC101 KUBBS ALT NONE EFC NONE NO EFC FIX TIME AT NEXT FRAME",
        "HOLD CANCEL ACCEPTED V4 AUDIT 9",
        "HOLDS 0",
        "HOLD CANCEL REFUSED: the flight has no hold; enter the hold first",
        "HOLD KUBBS ACCEPTED V5 AUDIT 11",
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
            "HOLD KUBBS REFUSED: hold limits not configured; start with --hold-efc-warn-s and --hold-max-efc-ahead-s",
            "hold limits not configured; start with --hold-efc-warn-s and --hold-max-efc-ahead-s",
            "HOLD LIST NOT SHOWN: hold limits not configured; start with --hold-efc-warn-s and --hold-max-efc-ahead-s"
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
    assert!(journal.contains("REFUSAL\t4\tHOLD requires a selected flight; SELECT one"));
    let script = "NEXT\nNEXT\nSELECT ABC101\nHOLD CANCEL\nQUIT\n";
    let (journal, output2, log2) = session(script, limits());
    assert!(journal.contains("HOLD requires an ACTOR; enter ACTOR 1 or ACTOR 2"));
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
        "hold EFC warning time is over one day; give one day or less"
    );
    assert_eq!(
        args(&["--hold-efc-warn-s", "1", "--hold-max-efc-ahead-s", "86401"]).unwrap_err(),
        "hold limit for an EFC ahead is over one day; give one day or less"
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

/// The example recording and a later position row at 70 s, so the session clock passes 00:01.
fn long_recording() -> PathBuf {
    let mut text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap();
    text.push_str("v1\t70000000000\t70000000000\t20\tSURVEILLANCE\t00000000000000000000000000000002\tABC102\tZAU1\tPOS\t410000000\t-869800000\t10000\t-100000\t0\t0\n");
    let path = temp_path("long-input");
    fs::write(&path, text).unwrap();
    path
}

fn run_long(script: &str, holds: Option<oa_hold::Config>) -> (PathBuf, PathBuf) {
    // The frames of two runs are compared, whatever the load of the machine was in each.
    oa_regional_session::host_faults::set_thread_frame_time(Some(1_000_000));
    let input = long_recording();
    let script_path = temp_path("long-script");
    fs::write(&script_path, script).unwrap();
    let output = temp_path("long-out");
    let log = temp_path("long-log");
    run_script_session_with_holds(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script_path,
        Some(&log),
        holds,
    )
    .expect("the console session runs");
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script_path);
    (output, log)
}

fn frames(output: &Path) -> Vec<(String, Vec<u8>)> {
    let mut names: Vec<_> = fs::read_dir(output)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("frame-") && n.ends_with(".ppm"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let bytes = fs::read(output.join(&n)).unwrap();
            (n, bytes)
        })
        .collect()
}

// Derivation: the entry is taken at the first frame (a few seconds on the session clock), and
// EFC=0001 is 00:01, 60 s after the day's start. The recording's last group is at 70 s, so only
// the frames from the cutoff at 70 s carry EFC PASSED 1 on the track-loss row; the frames before
// have no such text. A run with the options and no hold, and a run without the options, draw the
// same frames byte for byte.
// REQ: OA-DSP-125
#[test]
fn a_passed_efc_shows_on_the_strip_from_the_cutoff_it_passes_and_a_session_without_holds_is_unchanged(
) {
    let nexts = "NEXT\n".repeat(14);
    let plain = format!("{nexts}QUIT\n");
    let (base, base_log) = run_long(&plain, None);
    let (with_options, with_log) = run_long(&plain, limits());
    assert_eq!(frames(&base), frames(&with_options));
    let script = format!(
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHOLD FIX=KUBBS CRS=270 TURN=R LEG=60S EFC=0001\n{}QUIT\n",
        "NEXT\n".repeat(12)
    );
    let (held, held_log) = run_long(&script, limits());
    let texts: Vec<_> = fs::read_dir(&held)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("frame-") && n.ends_with(".txt"))
        .collect();
    let mut with_notice: Vec<_> = texts
        .iter()
        .filter(|n| {
            fs::read_to_string(held.join(n))
                .unwrap()
                .contains("EFC PASSED 1")
        })
        .cloned()
        .collect();
    with_notice.sort();
    assert!(
        !with_notice.is_empty(),
        "the notice appears once the clock passes the EFC"
    );
    assert!(with_notice.len() < texts.len(), "and not before");
    // Nothing without the hold carries it, and a replay with the limits gives the same rows.
    for n in &texts {
        assert!(fs::read_to_string(base.join(n)).is_ok_and(|t| !t.contains("EFC PASSED")));
    }
    let evidence = PathBuf::from(format!("{}.evidence", held_log.display()));
    let report = replay_input_log_with_holds(
        &held_log,
        &ModelSource::Synthetic,
        Some(&evidence),
        limits(),
    )
    .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    for (o, l) in [
        (&base, &base_log),
        (&with_options, &with_log),
        (&held, &held_log),
    ] {
        let evidence = PathBuf::from(format!("{}.evidence", l.display()));
        cleanup(&[l, &evidence], o);
    }
}

/// The first second of the example recording, with ABC101 31 km west of FIXB, the end of its route, and
/// then a position each second: at 100 m/s to 6 s, 130 m/s to 14 s and 70 m/s to 40 s.
fn toward_fixb() -> PathBuf {
    let example = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap();
    let mut rows: String = example
        .lines()
        .filter(|l| l.starts_with("OA-RS") || l.starts_with("v1\t1000000000\t"))
        .map(|l| format!("{l}\n"))
        .collect();
    let west = "POS\t410000000\t-870000000";
    assert_eq!(rows.matches(west).count(), 1);
    rows = rows.replace(west, "POS\t410000000\t-853700000");
    // A degree of longitude at 41 N is 83.92 km on the sphere.
    let mut lon_e7 = -853_700_000.0 + 100.0 / 83_920.0 * 1e7;
    for t in 2..=40u64 {
        let speed = match t {
            2..=6 => 100.0,
            7..=14 => 130.0,
            _ => 70.0,
        };
        let ns = t * 1_000_000_000;
        let row = |rest: &str| format!("v1\t{ns}\t{ns}\t{}\t{rest}\n", 100 + t);
        let flight = "00000000000000000000000000000001\tABC101\tZAU1";
        rows.push_str(&row(&format!(
            "SURVEILLANCE\t{flight}\tPOS\t410000000\t{lon_e7:.0}\t10000\t{:.0}\t0\t0\tCALLSIGN\tABC101",
            speed * 1000.0
        )));
        rows.push_str(&row(&format!("FLIGHT\t{flight}\tFLIGHT\tADDRESS")));
        lon_e7 += speed / 83_920.0 * 1e7;
    }
    let path = temp_path("fixb-input");
    fs::write(&path, rows).unwrap();
    path
}

// Derivation: FIXB is 31.05 km ahead, 310 s at 100 m/s, so the hold entered then is not told of. At 130
// m/s it is under 240 s away, inside the 5 minutes, and at 70 m/s 420 s, outside them: the row stays,
// with the longer time, until the EFC is entered.
// REQ: OA-FLT-087
#[test]
fn a_hold_with_no_efc_is_told_of_from_five_minutes_before_the_fix_until_the_efc_is_entered() {
    let input = toward_fixb();
    let script_path = temp_path("fixb-script");
    let script = format!(
        "NEXT\nNEXT\nSELECT ABC101\nACTOR 1\nHOLD FIX=FIXB CRS=90 TURN=R LEG=60S ALT=10000\n{}\
         HOLDS\nSELECT ABC101\nHOLD EFC 0030\n{}QUIT\n",
        "NEXT\n".repeat(20),
        "NEXT\n".repeat(10)
    );
    fs::write(&script_path, script).unwrap();
    let (output, log) = (temp_path("fixb-out"), temp_path("fixb-log"));
    run_script_session_with_holds(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script_path,
        Some(&log),
        limits(),
    )
    .expect("the console session runs");
    let mut names: Vec<_> = fs::read_dir(&output)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("frame-") && n.ends_with(".txt"))
        .collect();
    names.sort();
    let told: Vec<Option<String>> = names
        .iter()
        .map(|n| {
            let text = fs::read_to_string(output.join(n)).unwrap();
            let at = text.find("ABC101 FIXB IN ")?;
            let row = text[at..].lines().next().unwrap();
            assert!(row.contains(": NO EFC ENTERED"), "{row}");
            Some(row.to_owned())
        })
        .collect();
    let first = told.iter().position(Option::is_some).expect("told of");
    let last = told.iter().rposition(Option::is_some).unwrap();
    assert!(first > 2, "not told of while over 5 minutes: {told:#?}");
    assert!(told[first..=last].iter().all(Option::is_some), "{told:#?}");
    assert!(told[last].as_ref().unwrap().contains(" IN 6M"), "{told:#?}");
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    assert!(
        last + 1 < told.len(),
        "it ends once the EFC is entered: {journal}"
    );
    assert!(journal.contains("NO EFC FIX IN 6M"), "{journal}");
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let report =
        replay_input_log_with_holds(&log, &ModelSource::Synthetic, Some(&evidence), limits())
            .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    cleanup(&[&input, &script_path, &log, &evidence], &output);
}
