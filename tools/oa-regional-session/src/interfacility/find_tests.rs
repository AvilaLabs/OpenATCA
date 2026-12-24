#![allow(clippy::expect_used, clippy::indexing_slicing)]

use super::{Found, Interfacility, Search};
use crate::flight::{
    flight_apply_event, flight_driver_new_bounded, FlightDriver, FlightDriverConfig,
};
use crate::interfacility::Facility;
use crate::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};
use oa_flight::{key_gufi, key_tfms, PoSubject};
use oa_ifc::FlightId;

const CALLSIGNS: [&[u8; 8]; 3] = [b"AB1\0\0\0\0\0", b"AB2\0\0\0\0\0", b"AB3\0\0\0\0\0"];
const PLACES: [&[u8; 12]; 3] = [
    b"KMSP\0\0\0\0\0\0\0\0",
    b"KBWI\0\0\0\0\0\0\0\0",
    b"KORD\0\0\0\0\0\0\0\0",
];

fn write(driver: &mut FlightDriver, sequence: &mut u64, gufi: u128, operation: FlightOperation) {
    *sequence += 1;
    let at = *sequence as i64 * 1_000_000;
    let event = NormalizedEvent {
        source_message_id: None,
        receipt_ns: at,
        input_receipt_ns: at,
        source_ns: at,
        sequence: *sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: 0,
        },
        centre: *b"KZMP",
        kind: EventKind::Flight(operation),
    };
    let outcome = flight_apply_event(driver, &event).expect("in order");
    assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
}

/// Flights with a GUFI and without, some with the same name, some with all but one part of it.
fn table() -> FlightDriver {
    let config = FlightDriverConfig {
        flight_capacity: 16,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    };
    let mut driver = flight_driver_new_bounded(config, 16).expect("bounded driver");
    let mut sequence = 0;
    let plan_id = *b"PLAN00000001";
    let named = [
        (1, 0, 0),
        (2, 0, 0),
        (3, 1, 0),
        (4, 0, 0o1001),
        (5, 1, 0o1001),
    ];
    for (gufi, callsign, code) in named {
        let beacon = (code != 0).then_some(FlightOperation::SetBeacon { code });
        let operations = [
            FlightOperation::SetPlan { plan_id, status: 2 },
            FlightOperation::SetIdentity {
                callsign: *CALLSIGNS[callsign],
                departure: *PLACES[0],
                arrival: *PLACES[1],
            },
        ];
        for operation in operations.into_iter().chain(beacon) {
            write(&mut driver, &mut sequence, gufi, operation);
        }
    }
    for (callsign, from, to) in [(0, 0, 1), (1, 0, 1), (2, 2, 1)] {
        let key = key_tfms(*CALLSIGNS[callsign], *PLACES[from], *PLACES[to]);
        let operation = FlightOperation::SetPlanByKey {
            key,
            plan_id,
            status: 2,
        };
        write(&mut driver, &mut sequence, 0, operation);
    }
    driver
}

// REQ: OA-IFC-032
#[test]
fn the_flights_found_together_are_those_found_one_by_one() {
    let flights = table();
    let mut names = Vec::new();
    for gufi in [0, 3, 77] {
        for acid in CALLSIGNS {
            for code in [0, 0o1001, 0o2002] {
                for from in PLACES {
                    for to in PLACES {
                        let id = FlightId {
                            acid: std::array::from_fn(|i| acid[i]),
                            code,
                            departure: std::array::from_fn(|i| from[i]),
                            destination: std::array::from_fn(|i| to[i]),
                        };
                        names.push((gufi, id));
                    }
                }
            }
        }
    }
    let own = Facility::new(*b"KZMP", &["ZMP"]).expect("a facility");
    let mut ifc = Interfacility::new(own, 1_000, 1);
    // With nothing bound, and with one of two flights of the same name bound.
    for bound in [None, Some(key_gufi(2))] {
        if let Some(key) = bound {
            let subject = PoSubject {
                gufi: 2,
                address: 0,
                centre: *b"KZMP",
                plan_id: *b"PLAN00000001",
            };
            ifc.bind(&flights, key, subject).expect("bound");
        }
        let mut searches: Vec<Search> = names.iter().map(|&n| Search::new(n)).collect();
        ifc.search(&flights, &mut searches);
        let mut kinds = [0; 3];
        for (named, search) in names.iter().zip(&searches) {
            // A GUFI of ours needs no search.
            if named.0 == 3 {
                assert_eq!(ifc.find(&flights, *named), Found::Here(key_gufi(3)));
                continue;
            }
            let found = search.found();
            assert_eq!(found, ifc.find(&flights, *named), "{named:?}");
            kinds[match found {
                Found::Here(_) => 0,
                Found::Unlike => 1,
                Found::Nowhere => 2,
            }] += 1;
        }
        assert!(kinds.iter().all(|&n| n > 0), "{kinds:?}");
        let id = FlightId {
            acid: *b"AB1\0\0\0\0",
            code: 0,
            departure: *b"KMSP",
            destination: *b"KBWI",
        };
        let several = names.iter().position(|n| *n == (0, id)).expect("named");
        let found = searches[several].found();
        assert_eq!(found, bound.map_or(Found::Unlike, Found::Here));
    }
}
