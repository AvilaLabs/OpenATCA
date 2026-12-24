//! The flight data of a session as bytes, through the session's own step (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::runtime::{
    regional_code_readout, regional_enable_code_bank, regional_enable_holds,
    regional_enable_sectors, regional_enable_signin, regional_new_with_profile, regional_step,
    RegionalFrame, DEFAULT_REGIONAL_RUN_PROFILE,
};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_flight::trajectory as t;

const S: i64 = 1_000_000_000;
const ROUTE: &str = "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-";
const AMENDED: &str = "FIX:FIXB:K1:1:- DCT:FIXA:K1:1:-";
/// Two codes, so that a third live flight is refused one.
const BANK: &[u8] = b"RANGE 4001 4002\n";

fn runtime_of(max_flights: usize, banked: bool) -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.max_flights = max_flights;
    profile.reclaim_current_route_by_key = true;
    let view = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    let sha = oa_sha256::sha256(&bytes);
    let mut runtime = regional_new_with_profile(model, sha, *b"ZAU1", view, profile).unwrap();
    if banked {
        let config = crate::code_bank_session::parse_bank_file(BANK).unwrap();
        regional_enable_code_bank(&mut runtime, &config).unwrap();
    }
    runtime
}

fn runtime() -> RegionalRuntime {
    runtime_of(5, true)
}

/// The rows of one cutoff, numbered so that every row's sequence is its own.
struct Cutoff {
    second: i64,
    rows: Vec<crate::NormalizedEvent>,
}

impl Cutoff {
    fn new(second: i64) -> Self {
        Self {
            second,
            rows: Vec::new(),
        }
    }

    fn row(&mut self, source: &str, flight: u128, body: &str) {
        let t = self.second * S;
        let seq = self.second * 100 + i64::try_from(self.rows.len()).unwrap();
        let line = format!(
            "v1\t{t}\t{t}\t{seq}\t{source}\t{flight:032X}\t{:06X}\tZAU1\t{body}",
            0xabc100 + flight
        );
        self.rows.push(crate::test_texts::parse(&line).unwrap());
    }

    fn flight(&mut self, flight: u128, body: &str) {
        self.row("FLIGHT", flight, &format!("FLIGHT\t{body}"));
    }

    fn filed(&mut self, flight: u128, route: &str) {
        let body = format!("FILED_ROUTE\tPLAN{flight:08}\tFIXB\t{route}");
        self.row("ROUTE", flight, &body);
    }

    fn new_flight(&mut self, flight: u128) {
        self.flight(flight, &format!("PLAN\tPLAN{flight:08}\t2"));
        self.flight(flight, "ADDRESS");
        self.flight(flight, &format!("IDENTITY_PARTIAL\tABC10{flight}\t-\t-"));
        self.flight(flight, "OWNER\tSECTOR1");
    }

    fn step(mut self, runtime: &mut RegionalRuntime) -> RegionalFrame {
        let batch = ReceiptBatch {
            route_text: crate::test_texts::compact(&mut self.rows),
            receipt_ns: self.second * S,
            source_clock_regressions: 0,
            events: self.rows,
        };
        regional_step(runtime, &batch).unwrap()
    }
}

fn code_of(runtime: &RegionalRuntime, gufi: u128) -> String {
    regional_code_readout(runtime, &oa_flight::key_gufi(gufi)).unwrap_or_default()
}

/// A flight in handoff, one with an open point-out, two holding bank codes, one refused one, one
/// with an amended route, one ended and not retired, and a freed slot; a NAS text resolved and one
/// refused, and an active cursor.
fn original() -> RegionalRuntime {
    let mut runtime = runtime();
    let mut first = Cutoff::new(1);
    for flight in 1..=5 {
        first.new_flight(flight);
    }
    first.filed(1, ROUTE);
    first.filed(2, ROUTE);
    first.step(&mut runtime);
    let mut second = Cutoff::new(2);
    second.flight(1, "HO_OFFER\tSECTOR2");
    second.flight(4, "COMPLETE");
    second.flight(5, "COMPLETE");
    second.step(&mut runtime);
    // Flight 6 finds the key ledger full: 4 and 5 are retired and it takes one of their slots.
    let mut third = Cutoff::new(3);
    third.new_flight(6);
    third.filed(1, AMENDED);
    third.filed(2, "KAAA..NOPE..KBBB");
    third.filed(6, "KAAA..FIXA..FIXB..KBBB");
    third.step(&mut runtime);
    let mut fourth = Cutoff::new(4);
    fourth.flight(3, "COMPLETE");
    fourth.step(&mut runtime);
    let subject = oa_flight::PoSubject {
        gufi: 1,
        address: 0xabc101,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000001",
    };
    let mut book = crate::flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_request_during(
        &mut book,
        subject,
        *b"SECTOR1\0",
        *b"SECTOR3\0",
        oa_flight::HO_OFFERED,
        4_000,
    )
    .unwrap();
    crate::flight::flight_pointouts_set(&mut runtime.flights, book);
    let blank = t::RouteIdentifier {
        len: 0,
        bytes: [0; 12],
    };
    runtime.routes.cursors.push(t::ActiveRouteCursor {
        source_ms: 4_000,
        available_ms: 4_000,
        message_id: 7,
        route_payload_sha256: [5; 32],
        key: t::FlightKey {
            gufi: [9; 16],
            aircraft_address: 1,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000009",
        },
        next_fix: t::FixIdentity {
            ident: blank,
            region: *b"K1\0\0",
            scope: blank,
            class: 2,
        },
        reserved: [0; 5],
    });
    runtime.routes.cursor_text_hashes.push([6; 32]);
    // Two flights the full table did not take.
    let mut refused = Cutoff::new(4);
    refused.new_flight(9);
    refused.new_flight(8);
    for row in &refused.rows {
        runtime.flights_not_taken.refused(row);
    }
    runtime.stale_offer = Some(StaleOffer {
        gufi: 1,
        to: *b"SECTOR2\0",
    });
    runtime.ownership_flight = Some(OwnershipFlight {
        gufi: 1,
        ident: *b"ABC101\0\0",
        gone_in_frame: Some(3),
    });
    runtime
}

fn written(runtime: &RegionalRuntime) -> Vec<u8> {
    let mut enc = Enc::new();
    flight_state_encode(runtime, &mut enc).unwrap();
    enc.bytes
}

fn read(into: &mut RegionalRuntime, bytes: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    flight_state_decode(into, &mut dec)?;
    dec.finish()
}

/// What a cutoff says of the flights and their routes.
fn said(runtime: &RegionalRuntime, frame: &RegionalFrame) -> String {
    let codes: Vec<String> = (1..=8).map(|g| code_of(runtime, g)).collect();
    format!(
        "{:?}\n{:?}\n{:?}\n{:?} {}\n{:?}\n{codes:?}\n{:?}\n{:?}",
        frame.flight_operations,
        frame.flights,
        frame.flight_data,
        frame.flight_data_as_of,
        frame.flight_data_unavailable,
        frame.flight_report,
        runtime.nas_routes.counts,
        crate::flight::flight_pointouts(&runtime.flights),
    )
}

/// The 60 cutoffs that follow: an accept, a new flight in the freed slot, a route change, a code
/// that comes free and is given, and a retirement.
fn later(second: i64) -> Cutoff {
    let mut cutoff = Cutoff::new(second);
    match second {
        10 => cutoff.flight(1, "HO_ACCEPT\tSECTOR2"),
        11 => cutoff.flight(2, "HO_ACCEPT\tSECTOR2"),
        20 => cutoff.new_flight(7),
        30 => cutoff.filed(2, AMENDED),
        31 => cutoff.filed(2, "KAAA..NOPE..KBBB"),
        35 => cutoff.flight(2, "COMPLETE"),
        40 => cutoff.new_flight(8),
        41 => cutoff.flight(1, "HO_TAKE\tSECTOR2"),
        _ => {}
    }
    cutoff
}

// REQ: OA-REG-152
#[test]
fn a_session_read_back_says_the_same_of_every_later_cutoff() {
    let mut live = original();
    let refused_code = "NO CODE: EVERY ISSUABLE CODE IS HELD";
    assert_eq!(code_of(&live, 6), refused_code);
    assert_eq!(live.known_flights.len(), 4);
    // Flights 1 and 2 by their filed fixes, flight 6 by its NAS text.
    assert_eq!(live.routes.revisions.len(), 3);
    assert_eq!(live.routes.history_expiries.len(), 1);
    // One NAS text resolved and one refused, so a refusal is counted by its name.
    let counts = &live.nas_routes.counts;
    assert_eq!(
        (counts.texts, counts.resolved, counts.refused.len()),
        (2, 1, 1)
    );
    let bytes = written(&live);
    let mut back = runtime();
    read(&mut back, &bytes).unwrap();
    assert_eq!(written(&back), bytes);
    assert_eq!(
        back.routes.revisions[0].converted,
        live.routes.revisions[0].converted
    );
    let retired_before = crate::flight::flight_driver_report(&live.flights).retirements_consumed;
    for second in 5..65 {
        let frame = later(second).step(&mut live);
        let expected = said(&live, &frame);
        let frame = later(second).step(&mut back);
        assert_eq!(said(&back, &frame), expected, "cutoff {second}");
    }
    assert_eq!(written(&back), written(&live));
    // The cutoffs did what they are there for.
    assert!(code_of(&live, 6).starts_with("CODE "));
    let report = crate::flight::flight_driver_report(&live.flights);
    assert!(report.retirements_consumed > retired_before);
    assert!(live.nas_routes.counts.texts > 2);
}

// REQ: OA-REG-152
#[test]
fn bytes_that_do_not_fit_the_session_are_refused_by_field() {
    let bytes = written(&original());
    let field = CodecError::BadValue;
    let refused = |mut into: RegionalRuntime, bytes: &[u8]| read(&mut into, bytes).unwrap_err();
    let cut = &bytes[..bytes.len() - 1];
    assert_eq!(refused(runtime(), cut), CodecError::Truncated);
    let mut long = bytes.clone();
    long.push(0);
    assert_eq!(refused(runtime(), &long), CodecError::TrailingBytes);
    assert_eq!(refused(runtime_of(6, true), &bytes), field("config"));
    assert_eq!(refused(runtime_of(5, false), &bytes), field("code_bank"));
    let mut other = runtime();
    other.centre = *b"ZOB1";
    assert_eq!(refused(other, &bytes), field("centre"));
    let mut other = runtime_of(5, false);
    other.code_bank_sha256 = runtime().code_bank_sha256;
    assert_eq!(refused(other, &bytes), field("bank"));
    let mut other = runtime();
    other.routes.snapshot_sha256 = [0; 32];
    assert_eq!(refused(other, &bytes), field("snapshot_sha256"));

    let changed = |change: fn(&mut RegionalRuntime)| {
        let mut live = original();
        change(&mut live);
        refused(runtime(), &written(&live))
    };
    assert_eq!(
        changed(|r| r.known_flights.push(r.known_flights[0])),
        field("known_flights")
    );
    assert_eq!(
        changed(|r| r.known_flights.resize(6, r.known_flights[0])),
        field("known_flights")
    );
    assert_eq!(
        changed(|r| {
            assert_eq!(r.flights_not_taken.listed.len(), 2);
            r.flights_not_taken.listed.swap(0, 1);
        }),
        field("flights_not_taken")
    );
    assert_eq!(
        changed(|r| r.routes.cursor_text_hashes.push([1; 32])),
        field("routes.cursor_text_hashes")
    );
    assert_eq!(
        changed(|r| {
            r.nas_routes.counts.refused.insert("no such reason", 1);
        }),
        field("nas_routes.refused")
    );
    // Two revisions in a store with room for one.
    let mut live = original();
    live.routes.revision_capacity = 1;
    let mut small = runtime();
    small.routes.revision_capacity = 1;
    assert_eq!(refused(small, &written(&live)), field("routes.revisions"));
}

/// Gives a session one part the writer does not write yet.
type Give = fn(&mut RegionalRuntime);

// REQ: OA-REG-152
#[test]
fn a_session_with_a_part_not_yet_written_is_refused_by_its_name() {
    let parts: [(&str, Give); 6] = [
        ("holds", |r| {
            let limits = oa_hold::Config {
                efc_warn_ns: 600 * S,
                max_efc_ahead_ns: 7200 * S,
            };
            regional_enable_holds(r, limits).unwrap();
        }),
        ("sectors", |r| {
            let text = b"sector SECTOR1\nposition POSA\nassign SECTOR1 POSA\n";
            let sectors = crate::sectors::parse_config(text).unwrap();
            regional_enable_sectors(r, &sectors).unwrap();
        }),
        ("sign-ins", |r| {
            let registry = crate::signin::parse_registry(b"controller ALPHA\n").unwrap();
            regional_enable_signin(r, &registry).unwrap();
        }),
        ("waiting entries", |r| {
            r.pending_entries = Some(crate::commands::PendingEntries::new());
        }),
        ("neighbours", |r| {
            let own = crate::interfacility::Facility::new(*b"KZAU", &["ZAU"]).unwrap();
            let start = crate::interfacility::NeighbourInput::Start {
                session: 1,
                own,
                neighbours: Vec::new(),
            };
            crate::interfacility::logged::apply(r, &start);
        }),
        ("NAM peer session", |r| r.nam_flights.mark_received()),
    ];
    for (name, give) in parts {
        let mut session = runtime();
        give(&mut session);
        let mut enc = Enc::new();
        assert_eq!(flight_state_encode(&session, &mut enc), Err(name));
        assert!(enc.bytes.is_empty(), "{name}");
    }
}
