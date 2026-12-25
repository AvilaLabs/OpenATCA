//! A walk of the key ledger is left out only when it would change nothing: the ledger, the flights
//! and the refusals are those of a session that walks every time.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::super::{
    regional_new_with_profile, regional_step, RegionalRunProfile, RegionalRuntime,
    SMALL_EDGE_TEST_PROFILE,
};
use super::WALKS;
use crate::flight;
use crate::input::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};
use crate::session::{ReceiptBatch, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT};
use crate::surveillance::{SurveillanceConfig, SECOND_NS};
use oa_flight::key_gufi;

const PLAN_ID: [u8; 12] = *b"PLAN00000001";

/// A session whose flight table and key ledger hold `flights`, with a bank of `codes` codes.
pub(crate) fn session(flights: usize, codes: Option<u16>) -> RegionalRuntime {
    let mut profile: RegionalRunProfile = SMALL_EDGE_TEST_PROFILE;
    profile.max_flights = flights;
    profile.max_events_per_receipt = RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let view = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    let mut runtime =
        regional_new_with_profile(model, oa_sha256::sha256(&snapshot), *b"ZAU1", view, profile)
            .unwrap();
    if let Some(codes) = codes {
        let bank = oa_flight::bank_parse(&format!("RANGE 4001 400{codes}\n")).unwrap();
        flight::flight_driver_set_bank(&mut runtime.flights, bank);
    }
    runtime
}

pub(crate) fn event(
    second: i64,
    sequence: u64,
    gufi: u128,
    operation: FlightOperation,
) -> NormalizedEvent {
    let receipt_ns = second * SECOND_NS;
    NormalizedEvent {
        receipt_ns,
        input_receipt_ns: receipt_ns,
        source_ns: receipt_ns,
        sequence,
        source_message_id: None,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: 0,
        },
        centre: *b"ZAU1",
        kind: EventKind::Flight(operation),
    }
}

pub(crate) fn plan(status: u8) -> FlightOperation {
    FlightOperation::SetPlan {
        plan_id: PLAN_ID,
        status,
    }
}

/// Steps one cutoff and gives the items it set aside, each with its reason bits.
pub(crate) fn step(
    runtime: &mut RegionalRuntime,
    second: i64,
    events: Vec<NormalizedEvent>,
) -> Vec<(u16, u16)> {
    let frame = regional_step(
        runtime,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * SECOND_NS,
            source_clock_regressions: 0,
            events,
        },
    )
    .unwrap();
    frame
        .quarantine
        .records
        .iter()
        .map(|record| (record.item_index, record.reasons.0))
        .collect()
}

fn ledger(runtime: &RegionalRuntime) -> Vec<(u128, Option<i64>)> {
    runtime
        .known_flights
        .iter()
        .map(|known| (known.key.gufi, known.last_consumed_receipt_ns))
        .collect()
}

fn walks() -> u64 {
    WALKS.with(std::cell::Cell::get)
}

/// Everything the two sessions must agree on: the ledger, the flight table's counts, every flight,
/// its beacon code and the flights waiting for one.
fn state(runtime: &RegionalRuntime, gufis: u128) -> impl PartialEq + std::fmt::Debug {
    let flights: Vec<_> = (1..=gufis)
        .map(|gufi| {
            let key = key_gufi(gufi);
            let code = flight::flight_driver_bank(&runtime.flights)
                .and_then(|bank| oa_flight::bank_code_of(bank, &key));
            (flight::flight_record(&runtime.flights, &key), code)
        })
        .collect();
    (
        ledger(runtime),
        flight::flight_driver_report(&runtime.flights),
        flights,
        flight::flight_driver_unplaced(&runtime.flights),
    )
}

// Derivation: the reference is forced to walk at every reclaim, which is what the session did
// before a walk could be left out. 60 made sequences of 250 messages run on tables of 4 to 16
// flights, two in three with a bank of 3 codes, over 3 more keys than the table holds: plans,
// departures, ends, drops and assigned altitudes, and, as the NAM flight path does, operations on
// the table that enter no key and retirements that leave a key with no flight. State and refusals
// are compared after every message. Without the mark on an end or on a retirement the walk is
// left out and the ledger keeps a key the reference frees.
// REQ: OA-REG-018
#[test]
fn a_walk_left_out_changes_no_key_no_flight_and_no_refusal() {
    let (mut reference_walks, mut new_walks, mut retired, mut refused) = (0, 0, 0, 0);
    for seed in 1..=60u64 {
        let mut draw = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next = |bound: u64| {
            draw ^= draw << 13;
            draw ^= draw >> 7;
            draw ^= draw << 17;
            draw % bound
        };
        let flights = 4 + next(13) as usize;
        let codes = (seed % 3 != 0).then_some(3);
        let gufis = flights as u128 + 3;
        let mut reference = session(flights, codes);
        let mut session = session(flights, codes);
        for second in 1..=250i64 {
            let gufi = 1 + u128::from(next(gufis as u64));
            let operation = match next(9) {
                0..=2 => plan(oa_flight::ST_ACTIVE),
                3 => plan(oa_flight::ST_PROPOSED),
                4 => FlightOperation::Depart,
                5 => FlightOperation::Complete,
                6 => FlightOperation::Cancel,
                7 => FlightOperation::Drop,
                _ => FlightOperation::AssignAltitude {
                    altitude_ft: 10_000,
                },
            };
            let message = event(second, 1, gufi, operation);
            let path = next(10);
            let mut answers = Vec::new();
            for (forced, runtime) in [(true, &mut reference), (false, &mut session)] {
                let before = walks();
                let answer = match path {
                    0 => {
                        let applied =
                            flight::flight_apply_event(&mut runtime.flights, &message).unwrap();
                        format!("{applied:?}")
                    }
                    1 => {
                        let removed = flight::flight_driver_remove_retired(
                            &mut runtime.flights,
                            &key_gufi(gufi),
                            second * 1_000,
                        );
                        format!("{removed:?}")
                    }
                    _ => {
                        if forced {
                            flight::flight_driver_walk_force(&mut runtime.flights);
                        }
                        format!("{:?}", step(runtime, second, vec![message]))
                    }
                };
                if forced {
                    reference_walks += walks() - before;
                } else {
                    new_walks += walks() - before;
                }
                answers.push(answer);
            }
            assert_eq!(answers[0], answers[1], "seed {seed} second {second}");
            assert_eq!(
                state(&reference, gufis),
                state(&session, gufis),
                "seed {seed} second {second}"
            );
        }
        let report = flight::flight_driver_report(&session.flights);
        retired += report.retirements_consumed;
        refused += report.adapter.output_capacity_refusals;
    }
    // The sequences do reach the cases, and walks were left out.
    assert!(
        retired > 0 && refused > 0 && new_walks > 0 && new_walks < reference_walks,
        "{retired} {refused} {new_walks} {reference_walks}"
    );
}

/// A full table of `flights` live active plans, the flights 1 up.
pub(crate) fn full(flights: u128) -> RegionalRuntime {
    let mut runtime = session(flights as usize, None);
    let events = (1..=flights)
        .map(|gufi| event(1, gufi as u64, gufi, plan(oa_flight::ST_ACTIVE)))
        .collect();
    assert!(step(&mut runtime, 1, events).is_empty());
    assert!(!flight::flight_driver_walk_due(&runtime.flights));
    runtime
}

pub(crate) fn keys(runtime: &RegionalRuntime) -> Vec<u128> {
    ledger(runtime).into_iter().map(|(gufi, _)| gufi).collect()
}

// Derivation: a table of 4 live flights. Each way a flight can stop being live marks the ledger,
// the walk of the next new plan frees it and the plan is taken: keys 2 to 5 are left. A dropped
// flight is still live: it marks nothing. Without the mark on an end the new plan is refused.
// REQ: OA-REG-018
#[test]
fn every_end_of_a_flight_marks_the_ledger_and_a_drop_does_not() {
    let ends = [
        FlightOperation::Cancel,
        FlightOperation::Complete,
        FlightOperation::CancelPlanByKey {
            key: key_gufi(1),
            plan_id: PLAN_ID,
        },
    ];
    for end in ends {
        let mut runtime = full(4);
        assert!(step(&mut runtime, 2, vec![event(2, 1, 1, end)]).is_empty());
        assert!(flight::flight_driver_walk_due(&runtime.flights), "{end:?}");
        let new = event(3, 1, 5, plan(oa_flight::ST_ACTIVE));
        assert!(step(&mut runtime, 3, vec![new]).is_empty(), "{end:?}");
        assert_eq!(keys(&runtime), [2, 3, 4, 5], "{end:?}");
        assert!(!flight::flight_driver_walk_due(&runtime.flights));
    }

    let mut runtime = full(4);
    let dropped = event(2, 1, 1, FlightOperation::Drop);
    assert!(step(&mut runtime, 2, vec![dropped]).is_empty());
    assert!(!flight::flight_driver_walk_due(&runtime.flights));
}

/// The status the feed publishes, with no plan identifier for a dropped one.
fn status(status: u8) -> FlightOperation {
    let plan_id = if status == oa_flight::ST_DROPPED {
        [0; 12]
    } else {
        PLAN_ID
    };
    FlightOperation::StatusFromFeed { status, plan_id }
}

// Derivation: a table of 4 holds three live plans and one the feed first published dropped. A
// second dropped one is refused: it takes no flight's place. A live plan takes the dropped one's,
// and the next, with every flight flying, is refused.
// REQ: OA-FLT-089, OA-REG-018
#[test]
fn a_live_plan_takes_the_place_of_a_dropped_one_in_a_full_table() {
    let mut runtime = session(4, None);
    let mut events: Vec<_> = (1..=3u64)
        .map(|n| event(1, n, u128::from(n), plan(oa_flight::ST_ACTIVE)))
        .collect();
    events.push(event(1, 4, 4, status(oa_flight::ST_DROPPED)));
    assert!(step(&mut runtime, 1, events).is_empty());
    assert_eq!(keys(&runtime), [1, 2, 3, 4]);
    let other = event(2, 1, 5, status(oa_flight::ST_DROPPED));
    assert_eq!(step(&mut runtime, 2, vec![other]).len(), 1);
    assert_eq!(keys(&runtime), [1, 2, 3, 4]);
    let live = event(3, 1, 6, status(oa_flight::ST_ACTIVE));
    assert!(step(&mut runtime, 3, vec![live]).is_empty());
    assert_eq!(keys(&runtime), [1, 2, 3, 6]);
    let more = event(4, 1, 7, plan(oa_flight::ST_ACTIVE));
    assert_eq!(step(&mut runtime, 4, vec![more]).len(), 1);
    assert_eq!(keys(&runtime), [1, 2, 3, 6]);
}

// Derivation: an ended flight retired past the ledger, as the NAM flight path retires one whose
// plan slot it takes, leaves a key with no flight; the walk of the next new plan drops it. Without
// the mark on a retirement, and the walk already made, the key would stay and the plan be refused.
// REQ: OA-REG-018
#[test]
fn a_flight_retired_past_the_ledger_marks_it() {
    let mut runtime = full(4);
    let cancel = event(2, 1, 1, FlightOperation::Cancel);
    flight::flight_apply_event(&mut runtime.flights, &cancel).unwrap();
    flight::flight_driver_walk_done(&mut runtime.flights);
    flight::flight_driver_remove_retired(&mut runtime.flights, &key_gufi(1), 2_000)
        .unwrap()
        .unwrap();
    assert!(flight::flight_driver_walk_due(&runtime.flights));
    let new = event(3, 1, 5, plan(oa_flight::ST_ACTIVE));
    assert!(step(&mut runtime, 3, vec![new]).is_empty());
    assert_eq!(keys(&runtime), [2, 3, 4, 5]);
}

// Derivation: a table of 16 live flights and one cutoff of 1,000 messages, 500 restating plans it
// has and 500 filing new ones it has no room for: no walk, where each of them made at least one.
// REQ: OA-REG-018
#[test]
fn a_full_table_of_live_flights_is_not_walked() {
    let mut runtime = full(16);
    let events = (0..1_000u64)
        .map(|index| {
            let gufi = if index < 500 {
                1 + u128::from(index % 16)
            } else {
                u128::from(index)
            };
            event(2, index + 1, gufi, plan(oa_flight::ST_ACTIVE))
        })
        .collect();
    let before = walks();
    let refused = step(&mut runtime, 2, events);
    assert_eq!((walks() - before, refused.len()), (0, 500));
}
