//! The one entry point through the operated session (row w2-73, OA-DIF-009 to OA-DIF-011): a typed
//! line and the same request from a display leave the same journal, the request is on the input
//! log and the log replays, a claim that does not hold refuses the entry, and the result is
//! published under the display's own sequence.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::log_limit_tests::{logged_runner_with, run_line};
use super::*;
use crate::entry_request::{parse_request, POSITION_NOT_ACTOR};
use oa_display_interface::{decode_request, encode_request};

fn stamp_zero() -> ClockStamp {
    ClockStamp {
        wall_ms: 1_000,
        monotonic_ns: 0,
    }
}

/// What a display does: the request as bytes, read back by the engine's decoder, then submitted.
fn from_display(runner: &mut SessionRunner, line: &str, display_seq: u64) -> bool {
    let (position, principal) = runner.console_claim();
    let request = parse_request(line, display_seq, position, principal).unwrap();
    let mut bytes = Vec::new();
    encode_request(&request, &mut bytes).unwrap();
    runner
        .request(&decode_request(&bytes).unwrap(), stamp_zero())
        .unwrap()
}

/// The journal with the wall clock of a console row left out: a refusal is drawn at the time it is
/// made, which is not what the entry did.
fn journal_text(runner: &SessionRunner) -> String {
    String::from_utf8(operator_journal_bytes(&runner.journal).to_vec())
        .unwrap()
        .lines()
        .map(|line| {
            let mut fields: Vec<&str> = line.split('\t').collect();
            if fields.first() == Some(&"CONSOLE") && fields.len() > 3 {
                fields[2] = "-";
                fields[3] = "-";
            }
            fields.join("\t") + "\n"
        })
        .collect()
}

/// The synthetic session without its recorded controller entries, run without a log.
fn plain_runner(name: &str) -> (SessionRunner, PathBuf) {
    // seal-allow: test reads the synthetic session the crate ships
    let source = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap();
    let recording: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    let output = std::env::temp_dir().join(format!("oa-entry-req-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let batches = parse_recording(recording.as_bytes()).unwrap();
    let (runner, _, _) =
        init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
    (runner, output)
}

const LINES: &[&str] = &[
    "NEXT",
    "NEXT",
    "SELECT ABC101",
    "ACTOR 1",
    "HO_OFFER 2",
    "PREVIEW ASSIGNED 31000",
    "ASSIGNED 31000",
    "RBL ABC101 41.5,-87.25",
    "HALO ABC101 5",
    "CLEAR ALL",
    "UNDO",
    "NEXT",
];

// REQ: OA-DIF-009
#[test]
fn a_typed_entry_and_the_same_request_from_a_display_leave_the_same_session() {
    let log_typed =
        std::env::temp_dir().join(format!("oa-entry-typed-{}.oalog", std::process::id()));
    let log_display =
        std::env::temp_dir().join(format!("oa-entry-display-{}.oalog", std::process::id()));
    let (mut typed, out_typed) = logged_runner_with("entry-typed", &log_typed, false);
    let (mut display, out_display) = logged_runner_with("entry-display", &log_display, false);
    for (at, line) in LINES.iter().enumerate() {
        run_line(&mut typed, line);
        from_display(&mut display, line, 1_000 + at as u64);
    }
    // The journal rows of an entry carry the actions as the engine took them, so the same actions
    // give the same rows whichever way they were made.
    assert_eq!(journal_text(&typed), journal_text(&display));
    assert_eq!(typed.actor, display.actor);
    assert_eq!(typed.next_action, display.next_action);
    let (a, b) = (
        typed.log.take().unwrap().finish(),
        display.log.take().unwrap().finish(),
    );
    assert_eq!(a.records, b.records);
    for path in [&out_typed, &out_display] {
        let _ = fs::remove_dir_all(path);
    }
}

/// The kinds of the records of a log file, in order.
fn record_kinds(log: &[u8]) -> Vec<u8> {
    let mut kinds = Vec::new();
    let mut at = 40;
    while at + 13 <= log.len() {
        kinds.push(log[at + 8]);
        let len = u32::from_le_bytes(log[at + 9..at + 13].try_into().unwrap()) as usize;
        at += 8 + 1 + 4 + len + 64;
    }
    kinds
}

// REQ: OA-DIF-010
#[test]
fn each_entry_is_on_the_input_log_as_its_request_and_the_log_replays() {
    let log = std::env::temp_dir().join(format!("oa-entry-log-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("entry-log", &log, false);
    let made = LINES.len();
    // seal-allow: test reads back the log it wrote in its temp dir
    let before = record_kinds(&std::fs::read(&log).unwrap_or_default()).len();
    for (at, line) in LINES.iter().enumerate() {
        from_display(&mut runner, line, 1 + at as u64);
    }
    let summary = runner.log.take().unwrap().finish();
    assert_eq!(summary.stop, None);
    // seal-allow: test reads back the log it wrote in its temp dir
    let kinds = record_kinds(&std::fs::read(&log).unwrap());
    let requests = kinds.iter().filter(|k| **k == 40).count();
    // Every entry that was taken (the ordinal ran) is on the log, the five NEXT of the setup too.
    assert_eq!(requests, made + 5, "{kinds:?} from {before}");
    let evidence = crate::input_log_file::evidence_path(&log);
    assert_eq!(
        super::log_limit_tests::first_line(replay_input_log_with_files(
            &log,
            &crate::cli::ModelSource::Synthetic,
            Some(&evidence),
            None,
            &ConsoleFiles::default(),
        )),
        Ok(format!(
            "replay matches live evidence: {} records",
            summary.records
        ))
    );
    let _ = fs::remove_dir_all(output);
}

// REQ: OA-DIF-009
#[test]
fn a_claim_that_does_not_hold_refuses_the_entry_and_changes_nothing() {
    let log = std::env::temp_dir().join(format!("oa-entry-claim-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_with("entry-claim", &log, false);
    let request = |kind_line: &str, position, seq| {
        let mut r = parse_request(kind_line, seq, position, [0; 8]).unwrap();
        r.position = position;
        r
    };
    // The console acts for no unit: a request for position 2 is refused with the claim's text.
    let before = runner.next_action;
    let refused = request("SELECT ABC101", 2, 77);
    assert!(!runner.request(&refused, stamp_zero()).unwrap());
    let text = journal_text(&runner);
    assert!(
        text.contains(&format!("REFUSAL\t{}\t{POSITION_NOT_ACTOR}", before + 1)),
        "{text}"
    );
    assert!(runner.selected.is_none());
    // The same request with the claim of the actor is taken.
    run_line(&mut runner, "ACTOR 1");
    let taken = request("SELECT ABC101", 1, 78);
    assert!(!runner.request(&taken, stamp_zero()).unwrap());
    assert!(runner.selected.is_some());
    let _ = runner.log.take().unwrap().finish();
    let _ = fs::remove_dir_all(output);
}

// REQ: OA-DIF-011
#[test]
fn a_result_is_published_under_the_display_sequence_of_its_request() {
    let (mut runner, output) = plain_runner("echo");
    run(&mut runner, "NEXT");
    run(&mut runner, "NEXT");
    // A request refused by its value, under a sequence of the display's own.
    let make = |action: Action, seq| crate::entry_request::request_for(&action, seq, 0, [0; 8]);
    assert!(!runner
        .request(&make(Action::Select(0), 900), stamp_zero())
        .unwrap());
    // A request the console's number does not equal.
    assert!(!runner
        .request(&make(Action::Actor(3), 12_345), stamp_zero())
        .unwrap());
    run(&mut runner, "NEXT");
    let entries = &runner.runtime.presentation_frame().unwrap().entries;
    let refused: Vec<(u64, u8)> = entries
        .iter()
        .filter(|e| e.channel == oa_display_interface::ENTRY_CHANNEL_CONSOLE)
        .map(|e| (e.entry_seq, e.state))
        .collect();
    assert!(
        refused.contains(&(900, oa_display_interface::ENTRY_REFUSED)),
        "{refused:?}"
    );
    assert!(
        refused.contains(&(12_345, oa_display_interface::ENTRY_REFUSED)),
        "{refused:?}"
    );
    let _ = fs::remove_dir_all(output);
}

fn run(runner: &mut SessionRunner, line: &str) {
    run_line(runner, line);
}

// Derivation: a word that is the hexadecimal key of one aircraft and the callsign another reports
// says neither: the mark is refused and nothing is marked. The flight's own callsign, which is its
// own key, is taken.
// REQ: OA-CA-095
#[test]
fn a_mark_by_a_word_that_is_another_aircrafts_callsign_is_refused() {
    let source = include_str!("../examples/synthetic-session.tsv");
    let recording: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .map(|line| {
            if line.contains("\tABC102\t") && line.contains("\tPOS\t") {
                format!("{line}\tCALLSIGN\tACA123\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    let output = std::env::temp_dir().join(format!("oa-entry-word-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let batches = parse_recording(recording.as_bytes()).unwrap();
    let (mut runner, _, _) =
        init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
    for line in [
        "NEXT",
        "NEXT",
        "ACTOR 1",
        "EMERGENCY ACA123",
        "EMERGENCY ABC101",
        "EMERGENCY_FLIGHT ABC101",
        "EMERGENCY_FLIGHT ZZZ9",
        "NEXT",
        "EMERGENCY_LIST",
    ] {
        run(&mut runner, line);
    }
    let journal = journal_text(&runner);
    for part in [
        "EMERGENCY refused: ACA123 is also a callsign",
        "EMERGENCY ACCEPTED EMERGENCY E1 ABC101",
        "the aircraft already has this emergency; enter its details by that number: E1",
        "EMERGENCIES 2 PAGE 1/1: E1 ABC101; E2 ZZZ9 NO FLIGHT PLAN, NO TRACK",
    ] {
        assert!(journal.contains(part), "{part}: {journal}");
    }
    let _ = fs::remove_dir_all(output);
}

// Derivation: the console's own path to a mark. ABC102 has no flight: SELECT takes it all the same
// and EMERGENCY with no key marks it. A selection one position made is refused to the other. Each
// accepted entry's reply names the aircraft, an end of an unselected one needs its name, and the
// list shows what is held.
// REQ: OA-CA-095
#[test]
fn any_aircraft_is_selected_and_marked_at_the_console() {
    let source = include_str!("../examples/synthetic-session.tsv");
    let recording: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .filter(|line| !line.contains("\tABC102\t") || line.contains("\tSURVEILLANCE\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    let output = std::env::temp_dir().join(format!("oa-entry-mark-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let batches = parse_recording(recording.as_bytes()).unwrap();
    let (mut runner, _, _) =
        init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
    for line in [
        "NEXT",
        "NEXT",
        "ACTOR 1",
        "SELECT ABC102",
        "EMERGENCY",
        "NEXT",
        "SELECT ABC101",
        "ACTOR 2",
        "EMERGENCY",
        "SELECT ABC101",
        "EMERGENCY",
        "NEXT",
        "EMERGENCY_END 1 LANDED",
        "EMERGENCY_END 1 ABC102 LANDED",
        "NEXT",
        "EMERGENCY_LIST",
    ] {
        run(&mut runner, line);
    }
    let journal = journal_text(&runner);
    for part in [
        "SELECT 00ABC102 NO FLIGHT",
        "EMERGENCY ACCEPTED EMERGENCY E1 ABC102",
        "selection was made by another position",
        "EMERGENCY ACCEPTED EMERGENCY E2 ABC101",
        "EMERGENCY_END 1 REFUSED",
        "EMERGENCY_END 1 ACCEPTED EMERGENCY E1 ABC102",
        "EMERGENCIES 1 PAGE 1/1: E2 ABC101",
    ] {
        assert!(journal.contains(part), "{part}: {journal}");
    }
    let _ = fs::remove_dir_all(output);
}

// Derivation: the track feed is lost, so the picture is withheld. A track the tracker still holds
// is selected, said to be not shown, and marked by that selection.
// REQ: OA-CA-095
#[test]
fn a_held_track_is_selected_and_marked_while_the_picture_is_withheld() {
    let source = include_str!("../examples/synthetic-session.tsv");
    let recording: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    let output = std::env::temp_dir().join(format!("oa-entry-withheld-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let batches = parse_recording(recording.as_bytes()).unwrap();
    let (mut runner, _, _) =
        init_runner(&output, &crate::cli::ModelSource::Synthetic, batches, None).unwrap();
    for _ in 0..5 {
        run(&mut runner, "NEXT");
    }
    for line in ["ACTOR 1", "SELECT ABC102", "EMERGENCY", "NEXT"] {
        run(&mut runner, line);
    }
    let journal = journal_text(&runner);
    for part in [
        "SELECT 00ABC102 NOT SHOWN",
        "EMERGENCY ACCEPTED EMERGENCY E1",
    ] {
        assert!(journal.contains(part), "{part}: {journal}");
    }
    let _ = fs::remove_dir_all(output);
}
