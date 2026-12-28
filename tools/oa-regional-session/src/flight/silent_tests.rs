#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::flight::{
    flight_driver_new_bounded, flight_driver_remove_retired, plan_gufi, FlightDriverConfig,
};
use crate::input::{EventKind, FlightOperation, Identity, SourceKind};

const CENTRE: [u8; 4] = *b"ZAU1";
const MINUTE_MS: i64 = 60 * 1000;
/// The flight whose messages keep the feed heard.
const HEARD: u128 = 99;

fn driver() -> FlightDriver {
    let config = FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 8,
        conflict_log_capacity: 8,
    };
    flight_driver_new_bounded(config, 64).expect("bounded driver config is valid")
}

fn event(gufi: u128, ms: i64, operation: FlightOperation) -> NormalizedEvent {
    NormalizedEvent {
        source_message_id: None,
        receipt_ns: ms * 1_000_000,
        input_receipt_ns: ms * 1_000_000,
        source_ns: ms * 1_000_000,
        sequence: u64::try_from(ms).unwrap_or(0),
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: 0,
        },
        centre: CENTRE,
        kind: EventKind::Flight(operation),
    }
}

/// A plan of status 1 proposed or 2 active.
fn filed(status: u8) -> FlightOperation {
    FlightOperation::SetPlan {
        plan_id: *b"PLAN00000001",
        status,
    }
}

/// A message of the feed about the plan of `gufi` at `ms`.
fn plan(d: &mut FlightDriver, gufi: u128, ms: i64, status: u8) {
    flight_apply_feed(d, &event(gufi, ms, filed(status))).expect("whole-millisecond stamps");
}

/// A message of the feed every minute from `from_ms` to `to_ms`.
fn heard(d: &mut FlightDriver, from_ms: i64, to_ms: i64) {
    let mut ms = from_ms;
    while ms < to_ms {
        plan(d, HEARD, ms, 2);
        ms += MINUTE_MS;
    }
    plan(d, HEARD, to_ms, 2);
}

fn held(d: &FlightDriver) -> Vec<u128> {
    let mut held: Vec<u128> = (0..8).filter_map(|slot| plan_gufi(d, slot)).collect();
    held.sort_unstable();
    held
}

/// Asks for room once; the flight that left, if any.
fn drop_one(d: &mut FlightDriver, kept: &[u128]) -> Option<u128> {
    let held = |_: u32, gufi: u128| kept.contains(&gufi);
    let at_ms = d.table.clock_ms;
    let key = flight_driver_drop_quiet(d, at_ms, CENTRE, &held).expect("removal");
    key.map(|key| key.gufi)
}

// Derivation: the feed is heard each minute. Plan 1 is two hours and one millisecond quiet, plan 2
// two hours and two, plan 3 exactly two hours: asked for room, 2 leaves, then 1, then none; a
// message about 1 brings it back.
// REQ: OA-FLT-092
#[test]
fn the_plan_quiet_the_longest_beyond_the_limit_gives_its_place_and_comes_back() {
    let mut d = driver();
    plan(&mut d, 2, 1_000, 2);
    plan(&mut d, 1, 1_001, 2);
    plan(&mut d, 3, 1_002, 2);
    heard(&mut d, 1_002, 1_002 + PLAN_GONE_MS);
    assert_eq!(drop_one(&mut d, &[]), Some(2));
    assert_eq!(drop_one(&mut d, &[]), Some(1));
    assert_eq!(drop_one(&mut d, &[]), None);
    assert_eq!(held(&d), [3, HEARD]);
    assert_eq!(d.silent_removals, 2);
    plan(&mut d, 1, 2_000 + PLAN_GONE_MS, 2);
    assert_eq!(held(&d), [1, 3, HEARD]);
}

// Derivation: every plan below is quiet past the limit. A controller entered data on 1, the
// caller holds 2 and 3 is only proposed, so only 4 leaves; under the rules before 11 none does.
// REQ: OA-FLT-092
#[test]
fn an_entered_a_held_and_a_proposed_plan_stay() {
    let mut d = driver();
    flight_apply_entry(&mut d, &event(1, 1_000, filed(2))).expect("an entry");
    plan(&mut d, 2, 1_000, 2);
    plan(&mut d, 3, 1_000, 1);
    plan(&mut d, 4, 1_000, 2);
    heard(&mut d, 1_000, 2_000 + PLAN_GONE_MS);
    d.set_quiet_ms(i64::MAX);
    assert_eq!(drop_one(&mut d, &[2]), None);
    d.set_quiet_ms(crate::plan_join::PLAN_QUIET_MS);
    assert_eq!(drop_one(&mut d, &[2]), Some(4));
    assert_eq!(drop_one(&mut d, &[2]), None);
    assert_eq!(held(&d), [1, 2, 3, HEARD]);
}

// Derivation: quiet active plans owned by or offered to a unit of the facility (its center's three
// letters first) stay; the one another facility owns leaves.
// REQ: OA-FLT-092
#[test]
fn a_plan_a_unit_of_the_facility_owns_or_is_offered_stays() {
    let mut d = driver();
    let owner = |unit| FlightOperation::SetOwner { unit };
    for (gufi, unit) in [(1, *b"ZAU 0001"), (2, *b"ZID 0001"), (3, *b"ZID 0002")] {
        plan(&mut d, gufi, 1_000, 2);
        flight_apply_feed(&mut d, &event(gufi, 1_000, owner(unit))).expect("an owner");
    }
    let offer = FlightOperation::Handoff {
        operation: crate::input::HandoffOperation::Offer,
        unit: *b"ZAU 0001",
    };
    flight_apply_feed(&mut d, &event(3, 1_000, offer)).expect("an offer");
    heard(&mut d, 1_000, 2_000 + PLAN_GONE_MS);
    assert_eq!(drop_one(&mut d, &[]), Some(2));
    assert_eq!(drop_one(&mut d, &[]), None);
    assert_eq!(held(&d), [1, 3, HEARD]);
}

// Derivation: the feed is silent for three hours and comes back. The plan from before it is three
// hours old by the clock and has been quiet no feed time: it stays until two hours of feed have
// passed without a word of it.
// REQ: OA-FLT-092
#[test]
fn a_silence_of_the_feed_makes_no_plan_quiet() {
    let mut d = driver();
    plan(&mut d, 1, 1_000, 2);
    heard(&mut d, 1_000, MINUTE_MS);
    let back = 3 * 60 * MINUTE_MS;
    // An entry after the silence is not the feed.
    flight_apply_entry(&mut d, &event(2, back, filed(2))).expect("an entry");
    assert_eq!(drop_one(&mut d, &[]), None);
    plan(&mut d, HEARD, back + 1, 2);
    assert_eq!(drop_one(&mut d, &[]), None);
    heard(&mut d, back + 1, back + 1 + PLAN_GONE_MS);
    assert_eq!(drop_one(&mut d, &[]), None);
    plan(&mut d, HEARD, back + 2 + PLAN_GONE_MS, 2);
    assert_eq!(drop_one(&mut d, &[]), Some(1));
}

// Derivation: an entry made under the rules before 11 is remembered all the same, so a session of
// those rules taken on by this one keeps the plan.
// REQ: OA-FLT-092
#[test]
fn an_entry_under_earlier_rules_is_remembered() {
    let mut d = driver();
    d.set_quiet_ms(i64::MAX);
    flight_apply_entry(&mut d, &event(1, 1_000, filed(2))).expect("an entry");
    d.set_quiet_ms(crate::plan_join::PLAN_QUIET_MS);
    heard(&mut d, 1_000, 2_000 + PLAN_GONE_MS);
    assert_eq!(drop_one(&mut d, &[]), None);
}

// Derivation: a flight a controller entered data on is completed and retired, so the list of
// entered flights names it no longer.
// REQ: OA-FLT-092
#[test]
fn a_retired_flight_leaves_the_list_of_entered_ones() {
    let mut d = driver();
    flight_apply_entry(&mut d, &event(1, 1_000, filed(2))).expect("an entry");
    assert_eq!(d.entered, [1]);
    let done = event(1, 1_001, FlightOperation::Complete);
    flight_apply_event(&mut d, &done).expect("completed");
    let key = d.table.flights[0].key;
    flight_driver_remove_retired(&mut d, &key, 1_002).expect("retired");
    assert!(d.entered.is_empty());
}
