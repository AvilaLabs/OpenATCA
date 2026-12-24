//! The records of what the console refuses and drops, read back from the chain of a real session.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::operator::log_limit_tests::run_line;
use crate::operator::loop_tests::runner_with;
use crate::operator::session_tests::{remove, replayed_chain, Told};
use oa_audit_core::CONSOLE_PRINCIPAL;

/// A session of its own whose position 1 is set, with its log, and what `made` does in it, closed.
/// The chain it left is the one its log replays to.
fn told(name: &str, made: impl FnOnce(&mut SessionRunner)) -> Told {
    let log = std::env::temp_dir().join(format!("oa-refused-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = runner_with(&format!("refused-{name}"), &log, 20, true);
    made(&mut runner);
    runner.ended = Some("the test is over".into());
    runner.finish_log().unwrap();
    let chain = output.join(ENTRY_AUDIT_FILE);
    let told = Told::of(&chain);
    assert_eq!(
        crate::runtime::regional_entries_unrecorded(&runner.runtime),
        0
    );
    assert_eq!(
        replayed_chain(&log, &output),
        oa_sealed::read(&chain).unwrap()
    );
    remove(&output, &log);
    told
}

/// The records behind the start and the position's, and ahead of the end.
fn between(told: &Told) -> Vec<&str> {
    let targets = told.targets();
    assert_eq!(targets[..2], ["SESSION START", "POSITION SELECTED"]);
    assert_eq!(targets.last(), Some(&"SESSION END"));
    targets[2..targets.len() - 1].to_vec()
}

/// The count of refusals the record at `at` stands for.
fn times(told: &Told, at: usize) -> u64 {
    told.field(at, "times").parse().unwrap()
}

// Derivation: ENTER with no take pending, five times, is one run: recorded at the first, second and
// fourth, and as five when another refusal ends it. A line that is no entry is the other, by the same
// position. A halo of an unknown aircraft asks for nothing but a drawing and has no record.
// REQ: OA-AUDIT-020
#[test]
fn a_refused_entry_is_on_the_chain_and_the_same_one_again_is_counted() {
    let told = told("run", |runner| {
        for _ in 0..5 {
            run_line(runner, "ENTER");
        }
        run_line(runner, "HALO ABC999 3");
        let stamp = clock_stamp(Instant::now()).unwrap();
        runner
            .reject_input("unknown console action", stamp)
            .unwrap();
    });
    assert_eq!(between(&told), ["ENTRY REFUSED"; 5]);
    let counts: Vec<u64> = (2..7).map(|at| times(&told, at)).collect();
    assert_eq!(counts, [1, 2, 4, 5, 1]);
    assert!(told.records[2..7].iter().all(|(_, by, _)| *by == 1));
    assert_eq!(told.field(2, "entry"), "Enter");
    assert_eq!(told.field(2, "claimed"), "unit 1 controller none");
    assert_eq!(
        told.field(2, "reason"),
        "NO TAKE PENDING; enter HO_TAKE first"
    );
    assert_eq!(told.field(6, "reason"), "unknown console action");
}

// Derivation: a run that the end of the session cuts at three is recorded as three, ahead of the end.
// An entry that claims position 2 at a console set to 1, though it only selects, is recorded by 1
// with what it claimed. With no position set the console refused it.
// REQ: OA-AUDIT-020
#[test]
fn a_refusal_says_what_was_claimed_and_a_run_the_end_cuts_is_recorded_whole() {
    let told = told("claim", |runner| {
        let mut request =
            crate::entry_request::parse_request("SELECT ABC101", 1, 2, *b"BRAVO\0\0\0").unwrap();
        request.position = 2;
        let stamp = clock_stamp(Instant::now()).unwrap();
        assert!(!runner.request(&request, stamp).unwrap());
        runner.actor = None;
        for _ in 0..3 {
            run_line(runner, "ASSIGNED 15000");
        }
    });
    assert_eq!(between(&told), ["ENTRY REFUSED"; 4]);
    assert_eq!(told.records[2].1, 1);
    assert_eq!(told.field(2, "claimed"), "unit 2 controller BRAVO");
    assert_eq!(told.field(2, "entry"), format!("Select {}", 0xABC101));
    assert_eq!(
        told.field(2, "reason"),
        crate::entry_request::POSITION_NOT_ACTOR
    );
    assert_eq!((times(&told, 4), times(&told, 5)), (2, 3));
    assert_eq!(told.records[5].1, CONSOLE_PRINCIPAL);
    assert_eq!(told.field(5, "claimed"), "unit 0 controller none");
}

// Derivation: a take waits for its second entry and is dropped by another take, by the next frame, by
// a lost keyboard and by the end of the session: four records, each with the flight and why.
// REQ: OA-AUDIT-020
#[test]
fn a_take_that_is_dropped_is_on_the_chain_with_why() {
    let told = told("take", |runner| {
        run_line(runner, "HO_TAKE 2");
        run_line(runner, "HO_TAKE 2");
        run_line(runner, "NEXT");
        run_line(runner, "SELECT ABC101");
        run_line(runner, "HO_TAKE 2");
        let stamp = clock_stamp(Instant::now()).unwrap();
        runner.input_lost(9, "TEST", stamp).unwrap();
        runner.actor = Some(1);
        run_line(runner, "SELECT ABC101");
        run_line(runner, "HO_TAKE 2");
    });
    assert_eq!(between(&told), ["TAKE DROPPED"; 4]);
    let why: Vec<&str> = (2..6).map(|at| told.field(at, "reason")).collect();
    assert_eq!(
        why,
        [
            "another take was entered",
            "the next frame was entered",
            "the keyboard's input was lost",
            "the session ended"
        ]
    );
    assert!(told.field(2, "flight").starts_with("00abc101 gufi "));
    assert_eq!(told.field(2, "entered"), "HO_TAKE 2");
}
