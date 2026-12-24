//! What a call of the exchange costs with everything full (OA-IFC-032): the most live flights a table
//! holds, with no GUFI, 64 of them bound with each of the most neighbours there can be, and each neighbour stating
//! 64 flights as ours that we do not hold, so that all of those are in doubt and looked for by name.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;

use std::collections::BTreeSet;
use std::io::Write;
use std::time::{Duration, Instant};

use oa_flight::{key_tfms, FlightKey, PoSubject};
use oa_regional_session::flight::{
    flight_apply_event, flight_driver_new_bounded, FlightDriver, FlightDriverConfig,
    MAX_OFFLINE_DRIVER_FLIGHTS,
};
use oa_regional_session::interfacility::{
    unit8, Interfacility, MAX_BOUND, MAX_FRAMES_A_STEP, MAX_NEIGHBOURS,
};
use oa_regional_session::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};

const FLIGHTS: usize = MAX_OFFLINE_DRIVER_FLIGHTS;
const NS: i64 = 1_000_000;
const US: [u8; 4] = *b"KZMP";
/// The longest a call may take: a tenth of the second between two ticks.
const LIMIT: Duration = Duration::from_millis(100);
/// When every flight has been told of. The flights differ in their callsigns alone, so each side has
/// the other's as held under another identity: all 128 checks with a neighbour are in doubt after 38
/// seconds, and are named four a second.
const NAMED_S: usize = 75;

fn key(flight: usize) -> FlightKey {
    let mut callsign = [0; 8];
    callsign[..6].copy_from_slice(format!("T{flight:05}").as_bytes());
    let place = |name: &[u8; 4]| {
        let mut wide = [0; 12];
        wide[..4].copy_from_slice(name);
        wide
    };
    key_tfms(callsign, place(b"KMSP"), place(b"KBWI"))
}

/// A table of the flights numbered so, all owned by us.
fn table(local: [u8; 4], flights: std::ops::Range<usize>) -> FlightDriver {
    let config = FlightDriverConfig {
        flight_capacity: flights.len(),
        refusal_log_capacity: 4,
        conflict_log_capacity: 4,
    };
    let mut driver = flight_driver_new_bounded(config, flights.len()).expect("bounded driver");
    let mut sequence = 0;
    for flight in flights {
        let key = key(flight);
        for operation in [
            FlightOperation::SetPlanByKey {
                key,
                plan_id: *b"PLAN00000001",
                status: 2,
            },
            FlightOperation::SetOwnerByKey {
                key,
                unit: unit8(US, *b"07"),
            },
        ] {
            sequence += 1;
            let at = sequence as i64 * NS;
            let event = NormalizedEvent {
                source_message_id: None,
                receipt_ns: at,
                input_receipt_ns: at,
                source_ns: at,
                sequence,
                source: SourceKind::Flight,
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: 0,
                },
                centre: local,
                kind: EventKind::Flight(operation),
            };
            let outcome = flight_apply_event(&mut driver, &event).expect("in order");
            assert_eq!(outcome.adapter_refusal, None);
        }
    }
    driver
}

fn bridge(local: [u8; 4], flights: &FlightDriver, bound: std::ops::Range<usize>) -> Interfacility {
    let mut ifc = Interfacility::new(facility(local), 1_000_000, 1);
    for flight in bound {
        let subject = PoSubject {
            gufi: 0,
            address: 0,
            centre: local,
            plan_id: *b"PLAN00000001",
        };
        ifc.bind(flights, key(flight), subject).expect("bound");
    }
    ifc
}

// No requirement's evidence: it runs only by name.
#[test]
#[ignore = "a measurement; run in release"]
fn a_call_with_every_check_and_the_table_full_is_in_its_time() {
    let mut flights = table(US, 0..FLIGHTS);
    let mut ifc = bridge(US, &flights, 0..MAX_BOUND);
    let mut peers = Vec::new();
    for n in 0..MAX_NEIGHBOURS {
        let local = [b'C', b'Z', b'Q', b'A' + n as u8];
        ifc.add_neighbour(facility(local)).expect("a neighbour");
        let theirs = FLIGHTS + n * MAX_BOUND..FLIGHTS + (n + 1) * MAX_BOUND;
        let table = table(local, theirs.clone());
        let mut peer = bridge(local, &table, theirs);
        peer.add_neighbour(facility(US)).expect("a neighbour");
        peers.push((peer, table));
    }
    let mut now = 100_000 * NS;
    for (n, (peer, _)) in peers.iter_mut().enumerate() {
        ifc.open(n, now).expect("open");
        peer.open(0, now).expect("open");
    }
    let mut told = BTreeSet::new();
    let mut longest = [Duration::ZERO; 4];
    for second in 0..=NAMED_S + 60 {
        now += 1_000 * NS;
        let started = Instant::now();
        ifc.tick(now, &mut flights);
        let tick = started.elapsed();
        let mut heard = Duration::ZERO;
        let mut each = Vec::new();
        for (peer, table) in &mut peers {
            peer.take_notices();
            peer.tick(now, table);
        }
        // Until nothing is on its way.
        loop {
            let mut quiet = true;
            for (n, frame) in ifc.take_outbound() {
                quiet = false;
                let (peer, table) = &mut peers[n];
                peer.receive(0, now, &frame, table).expect("receive");
            }
            for (n, (peer, _)) in peers.iter_mut().enumerate() {
                for (_, frame) in peer.take_outbound() {
                    quiet = false;
                    let started = Instant::now();
                    ifc.receive(n, now, &frame, &mut flights).expect("receive");
                    let took = started.elapsed();
                    heard += took;
                    each.push(took);
                }
            }
            if quiet {
                break;
            }
        }
        for notice in ifc.take_notices() {
            told.extend(
                notice
                    .text
                    .strip_prefix("CHECK ")
                    .map(|t| t[..6].to_owned()),
            );
        }
        if second == NAMED_S {
            assert_eq!(told.len(), MAX_BOUND + MAX_NEIGHBOURS * MAX_BOUND);
        }
        if second > NAMED_S {
            // No cutoff of a session can cost more: it takes that many frames, whichever they are.
            each.sort_unstable_by(|a, b| b.cmp(a));
            let one = each.first().copied().unwrap_or_default();
            let step = each.iter().take(MAX_FRAMES_A_STEP).sum();
            for (all, took) in longest.iter_mut().zip([tick, one, heard, step]) {
                *all = (*all).max(took);
            }
        }
    }
    // Written past the test harness, which keeps what a passing test prints.
    writeln!(
        std::io::stderr(),
        "the longest of 60 s: a tick {:?}, a frame {:?}, the frames of a second {:?}, the \
         {MAX_FRAMES_A_STEP} costliest of a second {:?}",
        longest[0],
        longest[1],
        longest[2],
        longest[3]
    )
    .expect("written");
    assert!(longest[0] < LIMIT && longest[1] < LIMIT, "{longest:?}");
}
