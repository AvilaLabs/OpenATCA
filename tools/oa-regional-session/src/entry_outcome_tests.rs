//! The list of commands recorded and not applied: its line, its bound, and the refusal that waits
//! for the flush that says where its record landed (OA-REG-116).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

fn unapplied(sequence: u64) -> Unapplied {
    Unapplied {
        sequence,
        command: "Track(Initiate)".into(),
        position: 3,
        why: Why::Refused("a later entry took effect first".into()),
    }
}

fn awaiting(list: &mut UnappliedList, ticket: u64) {
    list.awaiting.push(Awaiting {
        ticket,
        command: "Track(Initiate)".into(),
        position: 3,
        reason: "restarted".into(),
    });
}

#[test]
fn a_line_names_the_record_the_command_the_position_and_why() {
    assert_eq!(
        unapplied(41).line(),
        "recorded_not_applied\t41\tTrack(Initiate)\t3\trefused by its refusal record: a later entry took effect first"
    );
    let waiting = Unapplied {
        why: Why::NoOutcome,
        ..unapplied(42)
    };
    assert_eq!(
        waiting.line(),
        "recorded_not_applied\t42\tTrack(Initiate)\t3\tno outcome: the session ended first"
    );
}

// Derivation: a refusal that came while its record was queued is not a refusal of a record on the
// chain until the flush says the record landed; one whose record was not written is not listed.
// REQ: OA-REG-116
#[test]
fn a_refusal_waits_for_its_flush_and_is_listed_only_if_its_record_landed() {
    let mut list = UnappliedList::new();
    awaiting(&mut list, 7);
    awaiting(&mut list, 8);
    list.flushed(7, Some(12));
    list.flushed(8, None);
    list.flushed(9, Some(13));
    let (listed, omitted) = list.refused();
    let listed: Vec<_> = listed.collect();
    assert_eq!(omitted, 0);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].sequence, 12);
    assert_eq!(listed[0].why, Why::Refused("restarted".into()));
}

#[test]
fn the_list_is_bounded_and_counts_what_it_let_go() {
    let mut list = UnappliedList::new();
    for n in 0..(MAX_LISTED as u64 + 3) {
        list.push(unapplied(n));
    }
    let (listed, omitted) = list.refused();
    let listed: Vec<_> = listed.collect();
    assert_eq!(listed.len(), MAX_LISTED);
    assert_eq!(omitted, 3);
    assert_eq!(listed[0].sequence, 3);
}

#[test]
fn two_lists_are_equal_whatever_they_hold() {
    let mut full = UnappliedList::new();
    full.push(unapplied(1));
    assert_eq!(full, UnappliedList::new());
}
