//! The equipment statement of a flight record.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use oa_flight::*;

const FLOOR: i64 = 60_000;
const ZAU: [u8; 4] = *b"ZAU\0";

fn cfg() -> FlightConfig {
    FlightConfig {
        capacity: 16,
        lag_floor_ms: FLOOR,
        max_future_ms: 5_000,
        refusal_log: 64,
        conflict_log: 64,
        removal_log: 64,
    }
}

fn table() -> FlightTable {
    flights_new(&cfg()).unwrap()
}

fn gk(n: u128) -> FlightKey {
    key_gufi(n)
}

fn code<const N: usize>(s: &str) -> [u8; N] {
    let mut o = [0u8; N];
    for (d, b) in o.iter_mut().zip(s.bytes()) {
        *d = b;
    }
    o
}

/// An operation stamped `ts` and seen `ts + 61 s` later.
fn op(kind: u8, key: FlightKey, centre: [u8; 4], ts: i64) -> Op {
    op_new(kind, key, centre, ts, ts + 61_000, ts as u64)
}

fn set_plan(key: FlightKey, centre: [u8; 4], ts: i64, state: u8) -> Op {
    let mut o = op(OP_SET_PLAN, key, centre, ts);
    o.state = state;
    o
}

fn apply(t: &mut FlightTable, o: &Op) -> Outcome {
    let r = flights_apply(t, o);
    flights_check(t).unwrap();
    r
}

fn live(t: &mut FlightTable, key: FlightKey) {
    assert_eq!(
        apply(t, &set_plan(key, ZAU, 1_000, ST_ACTIVE)),
        Outcome::Applied
    );
}

// REQ: OA-CA-008
#[test]
fn an_equipment_statement_is_held_and_digested_only_when_made() {
    let stated = |ts: i64, state: u8| {
        let mut o = op(OP_TYPE, gk(1), ZAU, ts);
        o.state = state;
        o
    };
    let mut t = table();
    let k = gk(1);
    live(&mut t, k);
    let before = flights_digest(&t);
    assert_eq!(flight_get(&t, &k).unwrap().rvsm, oa_flight::RVSM_NOT_STATED);
    let not = oa_flight::RVSM_NOT_APPROVED;
    assert_eq!(apply(&mut t, &stated(2_000, not)), Outcome::Applied);
    assert_eq!(flight_get(&t, &k).unwrap().rvsm, not);
    // It names no type and leaves the one held, and the digest has it.
    assert_eq!(flight_get(&t, &k).unwrap().aircraft_type, [0; 4]);
    assert_ne!(flights_digest(&t), before);
    assert_eq!(apply(&mut t, &stated(3_000, not)), Outcome::Unchanged);
    let approved = oa_flight::RVSM_APPROVED;
    assert_eq!(apply(&mut t, &stated(4_000, approved)), Outcome::Applied);
    assert_eq!(flight_get(&t, &k).unwrap().rvsm, approved);
    // Stale, and a value that is no statement, change nothing.
    assert_ne!(apply(&mut t, &stated(3_500, not)), Outcome::Applied);
    assert_ne!(apply(&mut t, &stated(5_000, 4)), Outcome::Applied);
    let mut both = stated(5_000, not);
    both.aircraft_type = code("B738");
    assert_ne!(apply(&mut t, &both), Outcome::Applied);
    assert_eq!(flight_get(&t, &k).unwrap().rvsm, approved);
    // A statement that no longer holds leaves the record saying nothing.
    let unknown = stated(6_000, oa_flight::RVSM_UNKNOWN);
    assert_eq!(apply(&mut t, &unknown), Outcome::Applied);
    assert_eq!(flight_get(&t, &k).unwrap().rvsm, oa_flight::RVSM_NOT_STATED);
}
