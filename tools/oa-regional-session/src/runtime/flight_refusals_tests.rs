//! The standing notice of flights not taken for a full table: when it comes, what it counts and
//! when it goes.
#![allow(clippy::unwrap_used)]

use super::super::key_reclaim::tests::{event, full, plan, step};
use super::super::{regional_set_rules, surveillance, RegionalRuntime};
use super::{regional_flights_not_taken_told, FlightsNotTaken, LISTED, NOT_TAKEN, OVER_LISTED};
use crate::input::{FlightOperation, NormalizedEvent};
use crate::session_rules::{changes_since, NOT_TAKEN_ADDED, NOT_TAKEN_TOLD};
use crate::surveillance::SECOND_NS;

/// The notice on the strip: the capacity status of subject 4.
fn notice(runtime: &RegionalRuntime) -> Option<String> {
    surveillance::surveillance_strip_notices(&runtime.surveillance)
        .into_iter()
        .find_map(|(subject, text)| (subject == 4).then_some(text))
}

fn flights(count: usize) -> Option<String> {
    Some(format!("FLIGHT TABLE FULL {count}{NOT_TAKEN}"))
}

/// A cutoff at `second` with a new active plan for each of `gufis`.
fn file(runtime: &mut RegionalRuntime, second: i64, gufis: &[u128]) {
    let events = (1u64..)
        .zip(gufis)
        .map(|(sequence, &gufi)| event(second, sequence, gufi, plan(oa_flight::ST_ACTIVE)))
        .collect();
    step(runtime, second, events);
}

// Derivation: a full table of 4. Nothing is said until a flight is refused. Flight 5 at 2 s and
// flights 5 and 6 at 3 s are two flights. Flight 5 again at 300 s keeps it counted to 900 s, and
// flight 6 is counted for 600 s from 3 s, to 603 s. Both messages have the numbers of the message
// table. Without the notice the first assertion after the refusal fails.
// REQ: OA-REG-146
#[test]
fn the_notice_counts_each_refused_flight_once_for_ten_minutes_after_its_last_refusal() {
    let mut runtime = full(4);
    assert_eq!(notice(&runtime), None);
    file(&mut runtime, 2, &[5]);
    assert_eq!(notice(&runtime), flights(1));
    file(&mut runtime, 3, &[5, 6]);
    assert_eq!(notice(&runtime), flights(2));
    file(&mut runtime, 4, &[]);
    assert_eq!(notice(&runtime), flights(2));
    file(&mut runtime, 300, &[5]);
    assert_eq!(notice(&runtime), flights(2));
    file(&mut runtime, 602, &[]);
    assert_eq!(notice(&runtime), flights(2));
    file(&mut runtime, 603, &[]);
    assert_eq!(notice(&runtime), flights(1));
    let copy = runtime.checkpoint_clone().unwrap();
    assert_eq!(notice(&copy), flights(1));
    file(&mut runtime, 899, &[]);
    assert_eq!(notice(&runtime), flights(1));
    file(&mut runtime, 900, &[]);
    assert_eq!(notice(&runtime), None);
    let text = flights(1).unwrap();
    assert_eq!(
        crate::runtime::message_numbers(&[&text, OVER_LISTED]),
        [890, 891]
    );
}

// Derivation: a full table of 4 refuses flights 5 and 6. Flight 1 ends; the message that names a
// flight next frees its place, and the notice goes with the cutoff, which has room. Flight 5, filed
// again, is taken and is no longer counted; the table is full again and flight 6 alone is.
// REQ: OA-REG-146
#[test]
fn the_notice_goes_when_there_is_room_and_a_flight_taken_is_no_longer_counted() {
    let mut runtime = full(4);
    file(&mut runtime, 2, &[5, 6]);
    assert_eq!(notice(&runtime), flights(2));
    let cancel = event(3, 1, 1, FlightOperation::Cancel);
    step(&mut runtime, 3, vec![cancel]);
    assert_eq!(notice(&runtime), flights(2));
    file(&mut runtime, 4, &[2]);
    assert_eq!(notice(&runtime), None);
    file(&mut runtime, 5, &[5]);
    assert_eq!(notice(&runtime), flights(1));
}

/// A plan of flight `gufi` received at `second`.
fn refused_at(second: i64, gufi: u128) -> NormalizedEvent {
    event(second, 1, gufi, plan(oa_flight::ST_ACTIVE))
}

// Derivation: 1,024 flights refused at 1 s fill the list and are counted as 1,024, one of them
// refused twice. A 1,025th at 2 s takes the place of one of them, so more than 1,024 are counted
// until that one's 600 s end at 601 s; then only the 1,025th, to 602 s.
// REQ: OA-REG-146
#[test]
fn past_the_listed_flights_the_notice_says_over_them() {
    let mut table = FlightsNotTaken::new();
    for gufi in 1..=LISTED as u128 {
        table.refused(&refused_at(1, gufi));
    }
    table.refused(&refused_at(1, 7));
    assert_eq!(table.notice(SECOND_NS, true), flights(LISTED));
    table.refused(&refused_at(2, 5_000));
    assert_eq!(table.listed.len(), LISTED);
    assert_eq!(table.listed.capacity(), LISTED);
    let over = Some(OVER_LISTED.to_owned());
    assert_eq!(table.notice(600 * SECOND_NS, true), over);
    assert_eq!(table.notice(601 * SECOND_NS, true), flights(1));
    assert_eq!(table.notice(602 * SECOND_NS, true), None);
}

// Derivation: a replay is told the strip has changed only when the log is of rules before 9 and its
// session showed the notice.
// REQ: OA-REG-146, OA-REG-136
#[test]
fn a_replay_says_the_strip_changed_only_for_a_log_of_earlier_rules_with_a_full_table() {
    let mut runtime = full(4);
    let said = |runtime: &mut RegionalRuntime, number| {
        regional_set_rules(runtime, number);
        changes_since(runtime).contains(&Some(NOT_TAKEN_ADDED))
    };
    assert!(!regional_flights_not_taken_told(&runtime));
    assert!(!said(&mut runtime, NOT_TAKEN_TOLD - 1));
    file(&mut runtime, 2, &[5]);
    assert!(said(&mut runtime, NOT_TAKEN_TOLD - 1));
    assert!(!said(&mut runtime, NOT_TAKEN_TOLD));
}
