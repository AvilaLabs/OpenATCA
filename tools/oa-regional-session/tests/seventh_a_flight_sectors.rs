//! What the sectors read of the flight table (owner and handoff facts, the open handoff of one
//! flight) and whether the session has sectors, at their exact values.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use oa_flight::{FlightKey, DOUBT_HANDOFF, DOUBT_INTERIM, DOUBT_OWNER};
use oa_regional_session::flight::{
    flight_apply_event, flight_driver_new, flight_open_handoff, flight_sector_facts, FlightDriver,
    FlightDriverConfig,
};
use oa_regional_session::runtime::{regional_enable_sectors, regional_has_sectors, regional_new};
use oa_regional_session::sectors::{parse_config, FlightFact, HandoffFact, OwnerFact};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind,
};

const ONE: [u8; 8] = *b"SECTOR1\0";
const TWO: [u8; 8] = *b"SECTOR2\0";
const BAD: [u8; 8] = *b"sector9\0";

fn driver() -> FlightDriver {
    flight_driver_new(FlightDriverConfig {
        flight_capacity: 16,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .expect("bounded driver config is valid")
}

struct Feed {
    driver: FlightDriver,
    time_ms: i64,
    sequence: u64,
}

impl Feed {
    fn new() -> Self {
        Self {
            driver: driver(),
            time_ms: 100,
            sequence: 1,
        }
    }

    fn send(&mut self, gufi: u128, operation: FlightOperation) {
        let time_ns = self.time_ms * 1_000_000;
        let event = NormalizedEvent {
            source_message_id: None,
            receipt_ns: time_ns,
            input_receipt_ns: time_ns,
            source_ns: time_ns,
            sequence: self.sequence,
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: gufi,
                aircraft_address: 0x00ab_0000 + u32::try_from(gufi).unwrap(),
            },
            centre: *b"ZAU1",
            kind: EventKind::Flight(operation),
        };
        self.time_ms += 1;
        self.sequence += 1;
        let outcome = flight_apply_event(&mut self.driver, &event).expect("whole milliseconds");
        assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
        assert_eq!(
            outcome.operation,
            Some(oa_flight::Outcome::Applied),
            "{operation:?}"
        );
    }

    /// A held flight `gufi` called `ABC10<gufi>`, with the owner if given.
    fn flight(&mut self, gufi: u128, owner: Option<[u8; 8]>) {
        self.send(
            gufi,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        );
        self.send(gufi, FlightOperation::SetAddress);
        let mut callsign = *b"ABC100\0\0";
        callsign[5] = b'0' + u8::try_from(gufi).unwrap();
        self.send(
            gufi,
            FlightOperation::SetIdentity {
                callsign,
                departure: [0; 12],
                arrival: [0; 12],
            },
        );
        if let Some(unit) = owner {
            self.send(gufi, FlightOperation::SetOwner { unit });
        }
    }

    fn handoff(&mut self, gufi: u128, operation: HandoffOperation, unit: [u8; 8]) {
        self.send(gufi, FlightOperation::Handoff { operation, unit });
    }

    fn doubt(&mut self, gufi: u128, mask: u8) {
        self.send(gufi, FlightOperation::SetDoubt { mask });
    }

    fn fact(&self, gufi: u128) -> FlightFact {
        let key = oa_flight::key_gufi(gufi);
        let facts = flight_sector_facts(&self.driver, false);
        *facts
            .iter()
            .find(|fact| fact.key == key)
            .expect("the flight is held")
    }
}

fn key(gufi: u128) -> FlightKey {
    oa_flight::key_gufi(gufi)
}

// REQ: OA-FLT-063
#[test]
fn the_owner_fact_is_stated_unstated_or_in_doubt_as_the_ownership_line_reads_it() {
    let mut feed = Feed::new();
    feed.flight(1, Some(ONE));
    feed.flight(2, None);
    feed.flight(3, None);
    feed.doubt(3, DOUBT_OWNER);
    feed.flight(4, None);
    feed.doubt(4, DOUBT_HANDOFF);
    feed.flight(5, Some(ONE));
    feed.doubt(5, DOUBT_OWNER);
    feed.flight(6, Some(BAD));
    feed.flight(7, Some(ONE));
    feed.doubt(7, DOUBT_INTERIM);
    let owner = |gufi| feed.fact(gufi).owner;
    assert_eq!(owner(1), OwnerFact::Stated(ONE));
    assert_eq!(owner(2), OwnerFact::Unstated);
    // An owner in doubt that was never stated is in doubt, not unstated.
    assert_eq!(owner(3), OwnerFact::Doubtful);
    // A doubt on another field does not touch it.
    assert_eq!(owner(4), OwnerFact::Unstated);
    assert_eq!(owner(5), OwnerFact::Doubtful);
    // A name the display cannot draw is in doubt, with no doubt marked by the source.
    assert_eq!(owner(6), OwnerFact::Doubtful);
    assert_eq!(owner(7), OwnerFact::Stated(ONE));
    // Every fact names the flight and its callsign.
    let fact = feed.fact(1);
    assert_eq!((fact.key, fact.ident), (key(1), *b"ABC101\0\0"));
    assert_eq!(flight_sector_facts(&feed.driver, false).len(), 7);
}

// REQ: OA-FLT-063
#[test]
fn the_handoff_fact_is_open_to_a_drawable_sector_and_in_doubt_otherwise() {
    let mut feed = Feed::new();
    feed.flight(1, Some(ONE));
    feed.flight(2, Some(ONE));
    feed.handoff(2, HandoffOperation::Offer, TWO);
    feed.flight(3, Some(ONE));
    feed.handoff(3, HandoffOperation::Offer, TWO);
    feed.handoff(3, HandoffOperation::Accept, TWO);
    feed.flight(4, Some(ONE));
    feed.handoff(4, HandoffOperation::Offer, TWO);
    feed.doubt(4, DOUBT_HANDOFF);
    feed.flight(5, Some(ONE));
    feed.handoff(5, HandoffOperation::Offer, BAD);
    let handoff = |gufi| feed.fact(gufi).handoff;
    assert_eq!(handoff(1), HandoffFact::None);
    assert_eq!(handoff(2), HandoffFact::Open { to: TWO });
    assert_eq!(handoff(3), HandoffFact::Open { to: TWO });
    assert_eq!(handoff(4), HandoffFact::Doubtful);
    assert_eq!(handoff(5), HandoffFact::Doubtful);
    // A taken handoff is no longer open.
    feed.handoff(2, HandoffOperation::Accept, TWO);
    feed.handoff(2, HandoffOperation::Take, TWO);
    assert_eq!(feed.fact(2).handoff, HandoffFact::None);
}

// REQ: OA-FLT-063
#[test]
fn the_open_handoff_of_a_flight_is_the_sector_it_goes_to_and_nothing_otherwise() {
    let mut feed = Feed::new();
    feed.flight(1, Some(ONE));
    feed.flight(2, Some(ONE));
    feed.handoff(2, HandoffOperation::Offer, TWO);
    feed.flight(3, Some(ONE));
    feed.handoff(3, HandoffOperation::Offer, TWO);
    feed.handoff(3, HandoffOperation::Accept, TWO);
    assert_eq!(flight_open_handoff(&feed.driver, &key(1)), None);
    assert_eq!(flight_open_handoff(&feed.driver, &key(2)), Some(TWO));
    assert_eq!(flight_open_handoff(&feed.driver, &key(3)), Some(TWO));
    // A flight that is not held has none.
    assert_eq!(flight_open_handoff(&feed.driver, &key(9)), None);
    feed.handoff(3, HandoffOperation::Take, TWO);
    assert_eq!(flight_open_handoff(&feed.driver, &key(3)), None);
}

// REQ: OA-FLT-063
#[test]
fn a_session_has_sectors_only_once_it_was_given_a_config() {
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 410000000,
        centre_lon_e7: -870000000,
        range_nm: 180.0,
    };
    let mut runtime = regional_new(model, oa_sha256::sha256(&bytes), *b"ZAU1", config).unwrap();
    assert!(!regional_has_sectors(&runtime));
    let sectors = parse_config(b"sector A\nposition P\nassign A P\n").unwrap();
    regional_enable_sectors(&mut runtime, &sectors).unwrap();
    assert!(regional_has_sectors(&runtime));
}
