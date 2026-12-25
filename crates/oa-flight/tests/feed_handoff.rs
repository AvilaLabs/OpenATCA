//! The handoff events of the feed (OA-FLT-088): one test a row of the table, the handoff an entry
//! made, which the feed does not change, and the rule for one time.
#![allow(clippy::unwrap_used)]

use oa_flight::*;

const ZAU: [u8; 4] = *b"ZAU\0";
const A: [u8; 8] = *b"ZAU12\0\0\0";
const B: [u8; 8] = *b"ZAU34\0\0\0";
const C: [u8; 8] = *b"ZMP56\0\0\0";
const NONE: [u8; 8] = [0; 8];

fn op(kind: u8, ts: i64) -> Op {
    op_new(kind, key_gufi(1), ZAU, ts, ts + 61_000, ts as u64)
}

fn feed(step: u8, ts: i64, from: [u8; 8], to: [u8; 8]) -> Op {
    let mut o = op(OP_HO_FEED, ts);
    o.state = step;
    o.unit_a = from;
    o.unit_b = to;
    o
}

fn entry(kind: u8, ts: i64, from: [u8; 8], to: [u8; 8]) -> Op {
    let mut o = op(kind, ts);
    o.unit_a = from;
    o.unit_b = to;
    o
}

/// A table with one active flight, owned by `owner` when one is given.
fn table(owner: [u8; 8]) -> FlightTable {
    let mut t = flights_new(&FlightConfig {
        capacity: 4,
        lag_floor_ms: 60_000,
        max_future_ms: 5_000,
        refusal_log: 16,
        conflict_log: 16,
        removal_log: 16,
    })
    .unwrap();
    let mut plan = op(OP_SET_PLAN, 1_000);
    plan.state = ST_ACTIVE;
    apply(&mut t, &plan);
    if owner != NONE {
        apply(&mut t, &entry(OP_OWNER, 2_000, owner, NONE));
    }
    t
}

fn apply(t: &mut FlightTable, o: &Op) -> Outcome {
    let outcome = flights_apply(t, o);
    flights_check(t).unwrap();
    outcome
}

/// State, from, to, accepting unit and owner.
fn held(t: &FlightTable) -> (u8, [u8; 8], [u8; 8], [u8; 8], [u8; 8]) {
    let f = flight_get(t, &key_gufi(1)).unwrap();
    (f.ho_state, f.ho_from, f.ho_to, f.ho_accepted_by, f.owner)
}

// REQ: OA-FLT-088
#[test]
fn an_offer_is_from_the_unit_named_else_the_owner_else_unknown_and_replaces_what_was_pending() {
    let mut t = table(A);
    assert_eq!(
        apply(&mut t, &feed(OP_HO_INITIATE, 3_000, NONE, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_OFFERED, A, B, NONE, A));
    // The entry rules refuse a second offer while one is pending.
    assert_eq!(
        apply(&mut t, &feed(OP_HO_INITIATE, 4_000, C, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_OFFERED, C, B, NONE, A));
    let mut t = table(NONE);
    assert_eq!(
        apply(&mut t, &feed(OP_HO_INITIATE, 3_000, NONE, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_OFFERED, NONE, B, NONE, NONE));
}

// REQ: OA-FLT-088
#[test]
fn an_update_changes_the_unit_offered_to_and_is_an_offer_with_none_pending_or_after_acceptance() {
    let mut t = table(A);
    assert_eq!(
        apply(&mut t, &feed(OP_HO_UPDATE, 3_000, NONE, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_OFFERED, A, B, NONE, A));
    assert_eq!(
        apply(&mut t, &feed(OP_HO_UPDATE, 4_000, NONE, C)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_OFFERED, A, C, NONE, A));
    apply(&mut t, &feed(OP_HO_ACCEPT, 5_000, NONE, C));
    assert_eq!(
        apply(&mut t, &feed(OP_HO_UPDATE, 6_000, NONE, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_OFFERED, A, B, NONE, A));
}

// REQ: OA-FLT-088
#[test]
fn an_acceptance_is_by_the_unit_named_whatever_was_pending_and_the_owner_ends_the_handoff() {
    let mut t = table(A);
    apply(&mut t, &feed(OP_HO_INITIATE, 3_000, NONE, B));
    // The entry rules take an acceptance only from the unit the offer is held for.
    assert_eq!(
        apply(&mut t, &feed(OP_HO_ACCEPT, 4_000, NONE, C)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_ACCEPTED, A, C, C, A));
    let mut t = table(A);
    assert_eq!(
        apply(&mut t, &feed(OP_HO_ACCEPT, 3_000, NONE, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_ACCEPTED, A, B, B, A));
    assert_eq!(
        apply(&mut t, &feed(OP_HO_ACCEPT, 4_000, NONE, A)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_NONE, NONE, NONE, NONE, A));
    assert_eq!(t.stats.handoffs_completed, 1);
}

// REQ: OA-FLT-088
#[test]
fn a_retraction_and_a_failure_end_what_is_pending_and_are_refused_with_nothing_pending() {
    for step in [OP_HO_RETRACT, OP_HO_FAIL] {
        let mut t = table(A);
        assert_eq!(
            apply(&mut t, &feed(step, 3_000, NONE, NONE)),
            Outcome::Refused(R_NO_HANDOFF)
        );
        apply(&mut t, &feed(OP_HO_INITIATE, 4_000, NONE, B));
        assert_eq!(
            apply(&mut t, &feed(step, 5_000, NONE, NONE)),
            Outcome::Applied
        );
        assert_eq!(held(&t), (HO_NONE, NONE, NONE, NONE, A));
    }
}

// REQ: OA-FLT-088
#[test]
fn a_take_of_control_makes_the_unit_named_the_owner_with_or_without_an_offer() {
    let mut t = table(A);
    // The entry rules refuse a take with no handoff pending.
    assert_eq!(
        apply(&mut t, &feed(OP_HO_TAKE, 3_000, NONE, B)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_NONE, NONE, NONE, NONE, B));
    apply(&mut t, &feed(OP_HO_INITIATE, 4_000, NONE, A));
    apply(&mut t, &feed(OP_HO_ACCEPT, 5_000, NONE, A));
    // ... and a take by another unit than the one that accepted.
    assert_eq!(
        apply(&mut t, &feed(OP_HO_TAKE, 6_000, NONE, C)),
        Outcome::Applied
    );
    assert_eq!(held(&t), (HO_NONE, NONE, NONE, NONE, C));
}

// REQ: OA-FLT-088
#[test]
fn the_feed_does_not_change_a_handoff_an_entry_offered_or_accepted() {
    let mut t = table(A);
    apply(&mut t, &entry(OP_HO_INITIATE, 3_000, A, B));
    for step in [OP_HO_INITIATE, OP_HO_ACCEPT, OP_HO_TAKE, OP_HO_RETRACT] {
        assert_eq!(
            apply(&mut t, &feed(step, 4_000, NONE, C)),
            Outcome::Refused(R_HANDOFF_PENDING)
        );
    }
    assert_eq!(held(&t), (HO_OFFERED, A, B, NONE, A));
    // An entry that accepts an offer of the feed makes the handoff an entry's.
    let mut t = table(A);
    apply(&mut t, &feed(OP_HO_INITIATE, 3_000, NONE, B));
    apply(&mut t, &entry(OP_HO_ACCEPT, 4_000, NONE, B));
    assert_eq!(
        apply(&mut t, &feed(OP_HO_INITIATE, 5_000, NONE, C)),
        Outcome::Refused(R_HANDOFF_PENDING)
    );
}

// REQ: OA-FLT-088
#[test]
fn at_one_time_a_later_step_replaces_an_earlier_one_and_nothing_else_does() {
    let same = |step, msg, to| {
        let mut o = feed(step, 3_000, NONE, to);
        o.msg = msg;
        o
    };
    let mut t = table(A);
    apply(&mut t, &same(OP_HO_INITIATE, 1, B));
    let tied = Outcome::Refused(R_SAME_STAMP_DIFFERENT);
    assert_eq!(apply(&mut t, &same(OP_HO_INITIATE, 2, C)), tied);
    assert_eq!(apply(&mut t, &same(OP_HO_UPDATE, 3, C)), Outcome::Applied);
    assert_eq!(apply(&mut t, &same(OP_HO_ACCEPT, 4, C)), Outcome::Applied);
    assert_eq!(apply(&mut t, &same(OP_HO_UPDATE, 5, B)), tied);
    assert_eq!(
        apply(&mut t, &same(OP_HO_RETRACT, 6, NONE)),
        Outcome::Applied
    );
    assert_eq!(apply(&mut t, &same(OP_HO_ACCEPT, 7, B)), tied);
    assert_eq!(
        apply(&mut t, &feed(OP_HO_INITIATE, 2_999, NONE, B)),
        Outcome::Refused(R_STALE)
    );
}
