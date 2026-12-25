//! The plan status of the feed (OA-FLT-089): one test a row of its table, the rule for one time,
//! what an opening again does not bring back, and that the rules for entries are as they were.
#![allow(clippy::unwrap_used)]

use oa_flight::*;

const ZAU: [u8; 4] = *b"ZAU\0";
const A: [u8; 8] = *b"ZAU12\0\0\0";
const B: [u8; 8] = *b"ZAU34\0\0\0";

fn op(kind: u8, ts: i64) -> Op {
    op_new(kind, key_gufi(1), ZAU, ts, ts + 61_000, ts as u64)
}

/// The status the feed publishes at `ts`, received as message `msg`.
fn published(status: u8, ts: i64, msg: u64) -> Op {
    let kind = match status {
        ST_COMPLETED => OP_COMPLETE,
        ST_CANCELLED => OP_CANCEL,
        ST_DROPPED => OP_DROP,
        _ => OP_SET_PLAN,
    };
    let mut o = op(kind, ts);
    o.msg = msg;
    o.state = status;
    o.feed = true;
    o
}

/// A table with one flight whose plan is in `status`.
fn table(status: u8) -> FlightTable {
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
    plan.state = if status == ST_PROPOSED {
        ST_PROPOSED
    } else {
        ST_ACTIVE
    };
    apply(&mut t, &plan);
    if status != plan.state {
        apply(&mut t, &published(status, 2_000, 2));
    }
    assert_eq!(state(&t), status);
    t
}

fn apply(t: &mut FlightTable, o: &Op) -> Outcome {
    let outcome = flights_apply(t, o);
    flights_check(t).unwrap();
    outcome
}

fn flight(t: &FlightTable) -> Flight {
    flight_get(t, &key_gufi(1)).unwrap()
}

fn state(t: &FlightTable) -> u8 {
    view_of(&flight(t), &ZAU).unwrap().state
}

// REQ: OA-FLT-089
#[test]
fn an_ended_plan_published_live_has_that_status_again_and_is_counted_as_opened_again() {
    for ended in [ST_COMPLETED, ST_CANCELLED, ST_DROPPED] {
        for live in [ST_ACTIVE, ST_PROPOSED] {
            let mut t = table(ended);
            assert_eq!(apply(&mut t, &published(live, 3_000, 3)), Outcome::Applied);
            assert_eq!(state(&t), live);
            assert_eq!(t.stats.reinstated, 1);
            // Taken as of any live plan.
            let mut owner = op(OP_OWNER, 4_000);
            owner.unit_a = B;
            assert_eq!(apply(&mut t, &owner), Outcome::Applied);
        }
    }
}

// REQ: OA-FLT-089
#[test]
fn a_proposed_plan_published_active_at_the_same_source_time_is_active() {
    let mut t = table(ST_PROPOSED);
    assert_eq!(
        apply(&mut t, &published(ST_ACTIVE, 1_000, 7)),
        Outcome::Applied
    );
    assert_eq!(state(&t), ST_ACTIVE);
}

// REQ: OA-FLT-089
#[test]
fn a_live_plan_published_ended_is_ended() {
    for live in [ST_PROPOSED, ST_ACTIVE] {
        for ended in [ST_COMPLETED, ST_CANCELLED, ST_DROPPED] {
            let mut t = table(live);
            assert_eq!(apply(&mut t, &published(ended, 3_000, 3)), Outcome::Applied);
            assert_eq!(state(&t), ended);
        }
    }
}

// REQ: OA-FLT-089
#[test]
fn an_active_plan_published_proposed_is_proposed() {
    let mut t = table(ST_ACTIVE);
    assert_eq!(
        apply(&mut t, &published(ST_PROPOSED, 3_000, 3)),
        Outcome::Applied
    );
    assert_eq!(state(&t), ST_PROPOSED);
}

// REQ: OA-FLT-089
#[test]
fn a_status_older_than_the_one_held_is_stale_and_of_one_time_the_later_received_wins() {
    let mut t = table(ST_CANCELLED);
    assert_eq!(
        apply(&mut t, &published(ST_ACTIVE, 1_500, 3)),
        Outcome::Refused(R_STALE)
    );
    assert_eq!(state(&t), ST_CANCELLED);
    assert_eq!(
        apply(&mut t, &published(ST_ACTIVE, 2_000, 4)),
        Outcome::Applied
    );
    assert_eq!(state(&t), ST_ACTIVE);
}

/// The status the feed publishes of flight `gufi`.
fn of(gufi: u128, status: u8, ts: i64) -> Op {
    let mut o = published(status, ts, ts as u64);
    o.key = key_gufi(gufi);
    o
}

// REQ: OA-FLT-089
#[test]
fn a_flight_first_published_dropped_is_held_and_one_first_published_ended_is_refused() {
    let mut t = table(ST_ACTIVE);
    for ended in [ST_COMPLETED, ST_CANCELLED] {
        assert_eq!(
            apply(&mut t, &of(2, ended, 3_000)),
            Outcome::Refused(R_UNKNOWN_FLIGHT)
        );
    }
    let mut entry = op(OP_DROP, 3_000);
    entry.key = key_gufi(2);
    assert_eq!(apply(&mut t, &entry), Outcome::Refused(R_UNKNOWN_FLIGHT));
    assert_eq!(apply(&mut t, &of(2, ST_DROPPED, 3_000)), Outcome::Applied);
    let held = flight_get(&t, &key_gufi(2)).unwrap();
    assert_eq!(view_of(&held, &ZAU).unwrap().state, ST_DROPPED);
    assert!(flight_is_live(&held) && !flight_is_flying(&held));
    // Silent from then on, the sweep removes it.
    assert_eq!(flights_sweep(&mut t, 3_000_000, 1, 1_000_000), 2);
    assert!(flight_get(&t, &key_gufi(2)).is_none());
}

// REQ: OA-FLT-089
#[test]
fn a_handoff_completed_on_a_dropped_flight_stands_when_its_plan_is_active() {
    let mut t = table(ST_ACTIVE);
    apply(&mut t, &of(2, ST_DROPPED, 3_000));
    for (step, ts) in [(OP_HO_INITIATE, 4_000), (OP_HO_ACCEPT, 5_000)] {
        let mut o = op(OP_HO_FEED, ts);
        o.key = key_gufi(2);
        o.state = step;
        o.unit_b = B;
        assert_eq!(apply(&mut t, &o), Outcome::Applied);
    }
    assert_eq!(apply(&mut t, &of(2, ST_ACTIVE, 6_000)), Outcome::Applied);
    let f = flight_get(&t, &key_gufi(2)).unwrap();
    assert_eq!((f.ho_state, f.ho_accepted_by), (HO_ACCEPTED, B));
}

// REQ: OA-FLT-089, OA-FLT-012
#[test]
fn room_is_made_from_the_dropped_flight_silent_longest_and_from_no_flying_one() {
    let mut t = table(ST_ACTIVE);
    apply(&mut t, &of(2, ST_DROPPED, 3_000));
    apply(&mut t, &of(3, ST_DROPPED, 4_000));
    apply(&mut t, &of(2, ST_DROPPED, 5_000));
    apply(&mut t, &of(4, ST_PROPOSED, 5_000));
    assert_eq!(flights_make_room(&mut t, 70_000), Some(key_gufi(3)));
    assert_eq!(flights_make_room(&mut t, 70_000), Some(key_gufi(2)));
    assert_eq!(flights_make_room(&mut t, 70_000), None);
    assert_eq!(flights_len(&t), 2);
    assert_eq!(t.removals.last().map(|r| r.reason), Some(REM_ROOM));
    flights_check(&t).unwrap();
}

// REQ: OA-FLT-089
#[test]
fn a_dropped_flight_is_given_no_code_of_the_bank() {
    let mut t = table(ST_ACTIVE);
    apply(&mut t, &of(2, ST_DROPPED, 3_000));
    let mut bank = bank_synthetic();
    assert_eq!(
        bank_assign(&mut bank, &t, &key_gufi(2)),
        Err(BankRefusal::NoLiveFlight)
    );
    let code = bank_assign(&mut bank, &t, &key_gufi(1)).unwrap();
    apply(&mut t, &published(ST_DROPPED, 4_000, 4));
    assert_eq!(bank_assign(&mut bank, &t, &key_gufi(1)), Ok(code));
}

// REQ: OA-FLT-089
#[test]
fn a_flight_opened_again_after_it_ended_has_no_unit_or_handoff_from_before() {
    let mut t = table(ST_ACTIVE);
    let mut owner = op(OP_OWNER, 2_000);
    owner.unit_a = A;
    apply(&mut t, &owner);
    let mut offer = op(OP_HO_FEED, 2_500);
    offer.state = OP_HO_INITIATE;
    offer.unit_b = B;
    apply(&mut t, &offer);
    apply(&mut t, &published(ST_CANCELLED, 3_000, 3));
    apply(&mut t, &published(ST_ACTIVE, 4_000, 4));
    let f = flight(&t);
    assert_eq!((f.owner, f.ho_state, f.ho_to), ([0; 8], HO_NONE, [0; 8]));
    // A dropped plan never stopped being the feed's flight: what it held stands.
    let mut t = table(ST_DROPPED);
    let mut owner = op(OP_OWNER, 2_500);
    owner.unit_a = A;
    apply(&mut t, &owner);
    apply(&mut t, &published(ST_ACTIVE, 3_000, 3));
    assert_eq!(flight(&t).owner, A);
}

// REQ: OA-FLT-089, OA-FLT-007
#[test]
fn an_entry_of_a_plan_is_still_refused_where_it_was() {
    let mut proposed = op(OP_SET_PLAN, 3_000);
    proposed.state = ST_PROPOSED;
    assert_eq!(
        apply(&mut table(ST_ACTIVE), &proposed),
        Outcome::Refused(R_BAD_TRANSITION)
    );
    proposed.state = ST_ACTIVE;
    assert_eq!(
        apply(&mut table(ST_CANCELLED), &proposed),
        Outcome::Refused(R_TERMINAL)
    );
}
