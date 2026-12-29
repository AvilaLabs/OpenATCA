#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use oa_flight::key_gufi;

fn name(text: &str) -> [u8; 8] {
    crate::sectors::parse_name(text).unwrap()
}

fn feet(a_ft: i32) -> Alt {
    Alt {
        form: ALT_SIMPLE,
        a_ft,
        b_ft: 0,
    }
}

fn ours(callsign: &str, code: u16, owner: &str) -> FlightFact {
    FlightFact {
        key: key_gufi(u128::from(code) + 1),
        ident: name(callsign),
        owner: OwnerFact::Stated(name(owner)),
        handoff: HandoffFact::None,
        callsign: name(callsign),
        code,
        assigned: feet(35_000),
        ended: false,
    }
}

fn theirs(callsign: &str, code: u16) -> Row {
    Row {
        callsign: name(callsign),
        code,
        owner: name("S1"),
        handoff_to: [0; 8],
        assigned: feet(35_000),
    }
}

fn held(rows: Vec<Row>) -> Held {
    let mut held = Held::default();
    held.take(&Statement {
        sector: name("S1"),
        second: 1_000,
        rows,
    });
    held
}

const AT_NS: i64 = 1_010_000_000_000;

// Derivation: AAL1 is held alike; UAL2 has another code and altitude; code 0023 is N3 here and
// N4 on legacy; DAL5 is here only and JBU6 on legacy only. JBU6 cannot be accepted, the others
// can. With a match by callsign alone UAL2's code would pass; with one by code alone N4 would be
// taken for N3.
// REQ: OA-MIG-505
#[test]
fn each_flight_that_differs_is_named_with_what_differs() {
    let mut ual = theirs("UAL2", 0o24);
    ual.assigned = feet(33_000);
    let held = held(vec![
        theirs("AAL1", 0o21),
        ual,
        theirs("N4", 0o23),
        theirs("JBU6", 0o26),
    ]);
    let flights = [
        ours("AAL1", 0o21, "S1"),
        ours("UAL2", 0o22, "S1"),
        ours("N3", 0o23, "S1"),
        ours("DAL5", 0o25, "S1"),
        ours("SWA7", 0o27, "S2"),
    ];
    let lines = held.lines(&name("S1"), &flights);
    assert_eq!(
        lines,
        [
            "UAL2 CODE 0022 HERE, 0024 ON LEGACY, ASSIGNED 35000 HERE, 33000 ON LEGACY",
            "N4 CODE 0023 IS N3 HERE, N4 ON LEGACY",
            "JBU6 ON LEGACY, NOT HERE (CANNOT BE ACCEPTED)",
            "DAL5 HERE, NOT ON LEGACY",
        ]
    );
    let all = ["UAL2", "N4", "JBU6", "DAL5"].map(name);
    let why = held.stands_against(&name("S1"), &flights, &all, AT_NS);
    assert_eq!(why.as_deref(), Some("S1 DIFFERS FROM LEGACY: JBU6"));
}

// Derivation: two flights of one callsign cannot be matched to legacy's one, so they are refused
// by name and no ACCEPT passes them.
// REQ: OA-MIG-505
#[test]
fn two_flights_of_one_callsign_are_not_told_apart() {
    let held = held(vec![theirs("AAL1", 0o21)]);
    let flights = [ours("AAL1", 0o21, "S1"), ours("AAL1", 0o22, "S1")];
    let why = held.stands_against(&name("S1"), &flights, &[name("AAL1")], AT_NS);
    assert_eq!(why.as_deref(), Some("S1 DIFFERS FROM LEGACY: AAL1"));
}

// Derivation: no statement is no match, and one 31 s old neither; one 30 s old is judged. A
// statement no newer than the one held does not replace it.
// REQ: OA-MIG-505
#[test]
fn no_statement_and_an_old_one_are_not_a_match() {
    let held = held(Vec::new());
    let none = held.stands_against(&name("S2"), &[], &[], AT_NS);
    assert_eq!(none.as_deref(), Some("NO LEGACY STATEMENT FOR S2"));
    let at = |second: i64| held.stands_against(&name("S1"), &[], &[], second * 1_000_000_000);
    assert_eq!(at(1_030), None);
    assert_eq!(
        at(1_031).as_deref(),
        Some("LEGACY STATEMENT FOR S1 IS 31 S OLD, LIMIT 30 S")
    );
    let mut held = held.clone();
    held.take(&Statement {
        sector: name("S1"),
        second: 1_000,
        rows: vec![theirs("JBU6", 0o26)],
    });
    assert_eq!(held.stands_against(&name("S1"), &[], &[], AT_NS), None);
}

// Derivation: a flight with no callsign is named by the address its block shows, and an ACCEPT of
// that name passes it; unnamed it would refuse every cutover of its sector.
// REQ: OA-MIG-505
#[test]
fn a_flight_with_no_callsign_is_named_by_its_address() {
    let held = held(Vec::new());
    let mut flight = ours("AAL1", 0, "S1");
    (flight.callsign, flight.ident) = ([0; 8], name("A1B2C3"));
    let why = held.stands_against(&name("S1"), &[flight], &[], AT_NS);
    assert_eq!(why.as_deref(), Some("S1 DIFFERS FROM LEGACY: A1B2C3"));
    let accept = [name("A1B2C3")];
    assert_eq!(
        held.stands_against(&name("S1"), &[flight], &accept, AT_NS),
        None
    );
}
