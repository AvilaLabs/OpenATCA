//! The session's exchange with a neighbour: a handoff and a point-out sent and received through
//! the bridge, applied to the flight table and the point-out book, against the simulated neighbour
//! (row w4-17, OA-IFC-022, OA-IFC-023, OA-IFC-025).
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;

use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipLine, OwnershipPhase};
use oa_flight::{key_gufi, po_len, FlightKey, PoSubject};
use oa_ifc::message::Route;
use oa_ifc::sim::{Decision, Mode, Sim, SimConfig};
use oa_ifc::{Body, LinkState, Place, RejectReason, WIRE_MAX};
use oa_regional_session::flight::{
    flight_apply_event, flight_driver_new, flight_ownership, flight_pointouts, FlightDriver,
    FlightDriverConfig,
};
use oa_regional_session::interfacility::{unit8, Crossing, IfcError, Interfacility, PeerLink};
use oa_regional_session::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};

const US: [u8; 4] = *b"KZMP";
const THEM: [u8; 4] = *b"KZDC";
const GUFI: u128 = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
const NS: i64 = 1_000_000;

fn event(time_ms: i64, sequence: u64, operation: FlightOperation) -> NormalizedEvent {
    NormalizedEvent {
        source_message_id: None,
        receipt_ns: time_ms * NS,
        input_receipt_ns: time_ms * NS,
        source_ns: time_ms * NS,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: GUFI,
            aircraft_address: 0x00ab_cdef,
        },
        centre: US,
        kind: EventKind::Flight(operation),
    }
}

/// A held flight, DLH499 on 2543, from KMSP to KBWI, owned by sector 07 of ours.
fn driver() -> (FlightDriver, FlightKey) {
    driver_owned(unit8(US, *b"07"))
}

/// The same flight, owned by `owner`.
fn driver_owned(owner: [u8; 8]) -> (FlightDriver, FlightKey) {
    let mut table = flight_driver_new(FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .expect("bounded driver");
    let mut dep = [0u8; 12];
    dep[..4].copy_from_slice(b"KMSP");
    let mut arr = [0u8; 12];
    arr[..4].copy_from_slice(b"KBWI");
    for (time, sequence, operation) in [
        (
            1,
            1,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        ),
        (2, 2, FlightOperation::SetAddress),
        (
            3,
            3,
            FlightOperation::SetIdentity {
                callsign: *b"DLH499\0\0",
                departure: dep,
                arrival: arr,
            },
        ),
        (4, 4, FlightOperation::SetBeacon { code: 0o2543 }),
        (5, 5, FlightOperation::SetOwner { unit: owner }),
    ] {
        let outcome = flight_apply_event(&mut table, &event(time, sequence, operation))
            .expect("ordered seed");
        assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
    }
    (table, key_gufi(GUFI))
}

fn subject() -> PoSubject {
    PoSubject {
        gufi: GUFI,
        address: 0x00ab_cdef,
        centre: US,
        plan_id: *b"PLAN00000001",
    }
}

fn place() -> Place {
    Place {
        lat_udeg: 45_123_456,
        lon_udeg: -93_123_456,
        level_100ft: 349,
    }
}

/// Our facility, the flight table, a neighbour that is simulated, and the clock.
struct World {
    ifc: Interfacility,
    flights: FlightDriver,
    key: FlightKey,
    sim: Sim,
    now_ms: i64,
}

impl World {
    fn new(cfg: SimConfig) -> Self {
        let (flights, key) = driver();
        let mut ifc = Interfacility::new(facility(US), 100, 1);
        let n = ifc.add_neighbour(facility(THEM)).expect("a neighbour");
        assert_eq!(n, 0);
        ifc.bind(&flights, key, subject()).expect("bound");
        let mut world = Self {
            ifc,
            flights,
            key,
            sim: Sim::new(cfg, THEM, US),
            now_ms: 1_000,
        };
        world.ifc.open(0, world.now_ns()).expect("open");
        world.sim.start(world.now_ms);
        world.pump();
        world.run(1_000);
        assert_eq!(world.ifc.link_state(0), Some(LinkState::Up));
        world
    }

    fn now_ns(&self) -> i64 {
        self.now_ms * NS
    }

    /// What the bridge wants sent goes onto the wire.
    fn pump(&mut self) {
        for (_, frame) in self.ifc.take_outbound() {
            self.sim.deliver(self.now_ms, &frame);
        }
    }

    fn tick(&mut self) {
        self.now_ms += 1;
        let now = self.now_ns();
        self.ifc.tick(now, &mut self.flights);
        self.pump();
        self.sim.step(self.now_ms);
        let mut buf = [0u8; WIRE_MAX];
        while let Some(n) = self.sim.take_for_us(self.now_ms, &mut buf) {
            self.ifc
                .receive(0, now, &buf[..n], &mut self.flights)
                .expect("receive");
            self.pump();
        }
    }

    fn run(&mut self, ms: i64) {
        for _ in 0..ms {
            self.tick();
        }
    }

    fn ownership(&self) -> (OwnerField, HandoffField) {
        let line = flight_ownership(&self.flights, self.key)
            .expect("held")
            .line;
        let OwnershipLine::Flight { owner, handoff, .. } = line else {
            panic!("a flight line")
        };
        (owner, handoff)
    }

    fn handoff(&self) -> HandoffField {
        self.ownership().1
    }

    fn texts(&mut self) -> Vec<String> {
        self.ifc
            .take_notices()
            .into_iter()
            .map(|n| n.text)
            .collect()
    }
}

fn ours() -> OwnerField {
    OwnerField::Stated(unit8(US, *b"07"))
}

fn current() -> HandoffField {
    HandoffField::Phase(OwnershipPhase::Current)
}

// REQ: OA-IFC-022
#[test]
fn a_handoff_is_shown_offered_at_once_and_accepted_when_the_neighbours_controller_accepts() {
    let mut world = World::new(SimConfig::normal());
    assert_eq!(world.ownership(), (ours(), current()));
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    // Shown offered before any answer, to the sector asked of.
    assert_eq!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered {
            to: unit8(THEM, *b"42")
        })
    );
    world.run(500);
    // Acknowledged as asked: still offered, nothing doubtful, nothing to tell.
    assert_eq!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered {
            to: unit8(THEM, *b"42")
        })
    );
    assert!(world.texts().is_empty());
    // The neighbour's controller accepts after two seconds; the accept names our handoff.
    world.run(2_500);
    assert_eq!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Accepted {
            by: unit8(THEM, *b"A1")
        })
    );
    // Control does not move with an accept: the owner is still ours.
    assert_eq!(world.ownership().0, ours());
    assert_eq!(world.ifc.coordination_peer_state_differs(), 0);
    assert!(world.texts().is_empty());
}

// REQ: OA-IFC-022
#[test]
fn a_handoff_asked_of_no_sector_takes_the_sector_the_neighbour_routes_it_to() {
    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"00", &mut world.flights)
        .expect("offered");
    world.run(500);
    assert_eq!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered {
            to: unit8(THEM, *b"A1")
        })
    );
    assert_eq!(world.ifc.coordination_peer_state_differs(), 0);
}

// REQ: OA-IFC-022
#[test]
fn a_handoff_the_neighbour_refuses_is_cleared_and_the_controller_is_told_to_use_voice() {
    let mut cfg = SimConfig::normal();
    cfg.mode = Mode::Reject(RejectReason::NotAccepting);
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(500);
    // Cleared, and not in doubt: the neighbour said what it did.
    assert_eq!(world.handoff(), current());
    assert_eq!(
        world.texts(),
        ["HANDOFF DLH499 TO KZDC REFUSED: NOT ACCEPTING - COORDINATE BY VOICE"]
    );
}

// REQ: OA-IFC-022
#[test]
fn a_handoff_that_is_retracted_is_cleared_when_the_neighbour_acknowledges_the_retraction() {
    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(500);
    let at = world.now_ns();
    world
        .ifc
        .retract_handoff(0, at, world.key, &mut world.flights)
        .expect("retracted");
    // Still offered until the neighbour has said it took the retraction.
    assert!(matches!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered { .. })
    ));
    world.run(500);
    assert_eq!(world.handoff(), current());
    assert!(world.texts().is_empty());
    // Nothing is open to retract now.
    let at = world.now_ns();
    assert!(world
        .ifc
        .retract_handoff(0, at, world.key, &mut world.flights)
        .is_err());
}

// REQ: OA-IFC-022
#[test]
fn a_handoff_the_neighbour_offers_is_refused_until_the_flight_is_bound_then_offered_and_accepted() {
    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    // The neighbour's own flight: only the unit that holds one can offer it.
    let (flights, key) = driver_owned(unit8(THEM, *b"11"));
    let mut ifc = Interfacility::new(facility(US), 100, 1);
    ifc.add_neighbour(facility(THEM)).expect("a neighbour");
    // The flight is not bound: the offer is answered with a refusal and counted.
    let mut world = World {
        ifc,
        flights,
        key,
        sim: Sim::new(cfg, THEM, US),
        now_ms: 1_000,
    };
    world.ifc.open(0, world.now_ns()).expect("open");
    world.sim.start(world.now_ms);
    world.pump();
    world.run(1_000);
    assert_eq!(world.ifc.link_state(0), Some(LinkState::Up));
    let flight = oa_ifc::FlightId {
        acid: *b"DLH499\0",
        code: 0o2543,
        departure: *b"KMSP",
        destination: *b"KBWI",
    };
    let to = oa_ifc::Target {
        unit: US,
        sector: *b"07",
    };
    assert!(world.sim.offer_handoff(world.now_ms, flight, place(), to));
    world.run(500);
    assert_eq!(world.ifc.counters.unbound, 1);
    assert_eq!(world.handoff(), current());
    // Bound, the same offer (a new number) is taken: offered to us at sector 07.
    world
        .ifc
        .bind(&world.flights, world.key, subject())
        .expect("bound");
    assert!(world.sim.offer_handoff(world.now_ms, flight, place(), to));
    world.run(500);
    assert_eq!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered {
            to: unit8(US, *b"07")
        })
    );
    // Our controller accepts; the table shows it accepted when the neighbour acknowledges.
    let at = world.now_ns();
    world
        .ifc
        .accept_handoff(0, at, world.key, &mut world.flights)
        .expect("accepted");
    world.run(500);
    assert_eq!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Accepted {
            by: unit8(US, *b"07")
        })
    );
    assert!(world.texts().is_empty());
}

// REQ: OA-IFC-022
#[test]
fn a_point_out_goes_through_the_book_and_the_neighbours_approval_closes_it() {
    let mut world = World::new(SimConfig::normal());
    let at = world.now_ns();
    world
        .ifc
        .request_point_out(0, at, world.key, place(), *b"17", &mut world.flights)
        .expect("requested");
    assert_eq!(po_len(flight_pointouts(&world.flights)), 1);
    world.run(500);
    assert_eq!(
        po_len(flight_pointouts(&world.flights)),
        1,
        "open until decided"
    );
    world.run(2_500);
    assert_eq!(
        po_len(flight_pointouts(&world.flights)),
        0,
        "the approval ended it"
    );
    assert!(world.texts().is_empty());
    // A second request of the same flight to the same sector is refused by the book while one is open.
    let at = world.now_ns();
    world
        .ifc
        .request_point_out(0, at, world.key, place(), *b"17", &mut world.flights)
        .expect("a new one is open again");
    let again = world
        .ifc
        .request_point_out(0, at, world.key, place(), *b"17", &mut world.flights);
    assert!(again.is_err());
}

// REQ: OA-IFC-022
#[test]
fn a_point_out_that_is_refused_by_the_neighbour_leaves_the_book_and_is_told() {
    let mut cfg = SimConfig::normal();
    cfg.mode = Mode::Reject(RejectReason::UnknownSector);
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .request_point_out(0, at, world.key, place(), *b"17", &mut world.flights)
        .expect("requested");
    world.run(500);
    assert_eq!(po_len(flight_pointouts(&world.flights)), 0);
    assert_eq!(
        world.texts(),
        ["POINT OUT DLH499 TO KZDC REFUSED: SECTOR NOT HELD - COORDINATE BY VOICE"]
    );
}

// REQ: OA-IFC-022
#[test]
fn a_point_out_the_controller_cancels_leaves_the_book_when_it_asks_and_the_neighbour_takes_it() {
    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .request_point_out(0, at, world.key, place(), *b"17", &mut world.flights)
        .expect("requested");
    world.run(500);
    let at = world.now_ns();
    world
        .ifc
        .cancel_point_out(0, at, world.key, &mut world.flights)
        .expect("cancelled");
    assert_eq!(po_len(flight_pointouts(&world.flights)), 0);
    world.run(500);
    assert!(world.texts().is_empty());
    assert_eq!(world.ifc.coordination_peer_state_differs(), 0);
}

// REQ: OA-IFC-022
#[test]
fn a_handoff_with_no_answer_is_cleared_and_marked_in_doubt_and_the_controller_is_told() {
    let mut cfg = SimConfig::normal();
    cfg.mode = Mode::Silent;
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(17_900);
    assert!(matches!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered { .. })
    ));
    world.run(200);
    // Three waits of six seconds, then what became of it is not known.
    assert_eq!(world.handoff(), HandoffField::Doubtful);
    assert_eq!(world.ownership().0, ours());
    assert_eq!(
        world.texts(),
        ["HANDOFF DLH499 TO KZDC NOT COMPLETED, NO ANSWER - COORDINATE BY VOICE"]
    );
}

// REQ: OA-IFC-022, OA-IFC-025
#[test]
fn a_neighbour_that_states_another_picture_is_counted_and_the_handoff_is_in_doubt() {
    let mut cfg = SimConfig::normal();
    cfg.mode = Mode::Mismatch;
    let mut world = World::new(cfg);
    assert_eq!(world.ifc.coordination_peer_state_differs(), 0);
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(500);
    // Two exchanges stated another picture: the offer, and the failure we then told of it.
    assert_eq!(world.ifc.coordination_peer_state_differs(), 2);
    assert_eq!(
        world
            .ifc
            .link_counters(0)
            .map(|c| c.coordination_peer_state_differs),
        Some(2)
    );
    assert_eq!(world.handoff(), HandoffField::Doubtful);
    assert_eq!(
        world.texts(),
        ["HANDOFF DLH499 TO KZDC: NEIGHBOUR HOLDS A DIFFERENT PICTURE - COORDINATE BY VOICE"]
    );
}

// REQ: OA-IFC-023
#[test]
fn a_handoff_accepted_before_the_link_was_lost_is_not_put_in_doubt_by_the_loss() {
    let mut world = World::new(SimConfig::normal());
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(2_500);
    let accepted = HandoffField::Phase(OwnershipPhase::Accepted {
        by: unit8(THEM, *b"A1"),
    });
    assert_eq!(world.handoff(), accepted);
    // The accept is applied: it can no longer be taken back.
    let at = world.now_ns();
    assert_eq!(
        world
            .ifc
            .retract_handoff(0, at, world.key, &mut world.flights),
        Err(IfcError::Accepted)
    );
    world.sim.set_cut(true);
    world.run(20_000);
    assert_eq!(world.ifc.link_state(0), Some(LinkState::Lost));
    assert_eq!(world.handoff(), accepted);
    assert!(world.texts().is_empty());
}

// REQ: OA-IFC-023
#[test]
fn a_handoff_offered_and_acknowledged_when_the_link_is_lost_is_cleared_and_in_doubt() {
    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    let mut world = World::new(cfg);
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(500);
    assert!(matches!(
        world.handoff(),
        HandoffField::Phase(OwnershipPhase::Offered { .. })
    ));
    world.sim.set_cut(true);
    world.run(20_000);
    assert_eq!(world.ifc.link_state(0), Some(LinkState::Lost));
    assert_eq!(world.handoff(), HandoffField::Doubtful);
    assert_eq!(
        world.texts(),
        ["HANDOFF DLH499 TO KZDC NOT COMPLETED, LINK LOST - COORDINATE BY VOICE"]
    );
}

// REQ: OA-IFC-025
#[test]
fn a_run_in_which_the_neighbour_agrees_counts_no_differing_picture() {
    let mut world = World::new(SimConfig::normal());
    let at = world.now_ns();
    world
        .ifc
        .offer_handoff(0, at, world.key, place(), *b"42", &mut world.flights)
        .expect("offered");
    world.run(500);
    let at = world.now_ns();
    world
        .ifc
        .request_point_out(0, at, world.key, place(), *b"17", &mut world.flights)
        .expect("requested");
    world.run(5_000);
    assert_eq!(world.ifc.coordination_peer_state_differs(), 0);
    let counters = world.ifc.link_counters(0).expect("the link");
    assert_eq!(counters.exchanges_sent, 2);
    assert_eq!(counters.exchanges_acknowledged, 2);
}

// REQ: OA-IFC-023
#[test]
fn peer_links_are_lost_only_when_the_link_says_so() {
    let mut ifc = Interfacility::new(facility(US), 100, 1);
    let a = ifc.add_neighbour(facility(THEM)).expect("a neighbour");
    let b = ifc.add_neighbour(facility(*b"CZWG")).expect("a second");
    assert_eq!((a, b), (0, 1));
    // Not asked to open yet: not lost.
    assert!(ifc.peer_links().iter().all(|link| !link.lost));
    // Asked to open and not yet answered: still asking, not lost.
    ifc.open(a, 0).expect("open");
    assert!(ifc.peer_links().iter().all(|link| !link.lost));
    // Never answered, the link is lost after the tries of its opening (OA-IFC-008) and says so.
    let (mut flights, _) = driver();
    for ms in 1..15_000 {
        ifc.tick(ms * NS, &mut flights);
    }
    assert!(!ifc.peer_links()[0].lost);
    ifc.tick(15_000 * NS, &mut flights);
    let _ = ifc.take_outbound();
    assert_eq!(
        ifc.peer_links(),
        vec![
            PeerLink {
                name: THEM,
                lost: true
            },
            PeerLink {
                name: *b"CZWG",
                lost: false
            }
        ]
    );
    assert_eq!(ifc.neighbour_count(), 2);
}

fn crossing() -> Crossing {
    Crossing {
        fix: *b"DLL\0\0",
        estimate_min: 754,
        route: Route::new(b"KMSP..DLL.J34.BAE..KBWI").expect("a route"),
    }
}

/// The table takes the flight's type and assigned altitude.
fn filed(world: &mut World, altitude_ft: i32) {
    for operation in [
        FlightOperation::SetAircraftType { code: *b"B738" },
        FlightOperation::AssignAltitude { altitude_ft },
    ] {
        world.now_ms += 1;
        let row = event(world.now_ms, world.now_ms as u64, operation);
        let outcome = flight_apply_event(&mut world.flights, &row).expect("in order");
        assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
    }
}

fn send_plan(world: &mut World, crossing: Crossing) -> Result<(), IfcError> {
    let at = world.now_ns();
    world
        .ifc
        .send_plan(0, at, world.key, crossing, &mut world.flights)
}

// The neighbour is sent the flight, type and altitude the table holds with the crossing given, and
// nothing is told when it says it holds the plan.
// REQ: OA-IFC-022
#[test]
fn a_plan_sent_to_a_neighbour_has_the_tables_own_flight_type_and_altitude() {
    let mut world = World::new(SimConfig::normal());
    filed(&mut world, 35_000);
    send_plan(&mut world, crossing()).expect("sent");
    let out = world.ifc.take_outbound();
    let [(0, frame)] = out.as_slice() else {
        panic!("one frame: {out:?}")
    };
    let Body::Plan {
        flight,
        aircraft,
        boundary_fix,
        estimate_min,
        level_100ft,
        route,
    } = oa_ifc::decode(frame).expect("our own frame").body
    else {
        panic!("a plan")
    };
    assert_eq!((&flight.acid, flight.code), (b"DLH499\0", 0o2543));
    assert_eq!((&flight.departure, &flight.destination), (b"KMSP", b"KBWI"));
    assert_eq!((&aircraft, level_100ft), (b"B738", 350));
    assert_eq!((boundary_fix, estimate_min), (crossing().fix, 754));
    assert_eq!(route, crossing().route);
    world.sim.deliver(world.now_ms, frame);
    world.run(500);
    let counters = world.ifc.link_counters(0).expect("the link");
    assert_eq!(counters.exchanges_acknowledged, 1);
    assert!(world.texts().is_empty());
}

// REQ: OA-IFC-022
#[test]
fn a_plan_the_neighbour_refuses_is_told_to_the_controller() {
    let mut cfg = SimConfig::normal();
    cfg.mode = Mode::Reject(RejectReason::NotAccepting);
    let mut world = World::new(cfg);
    filed(&mut world, 35_000);
    send_plan(&mut world, crossing()).expect("sent");
    world.run(500);
    assert_eq!(
        world.texts(),
        ["PLAN DLH499 TO KZDC REFUSED: NOT ACCEPTING - COORDINATE BY VOICE"]
    );
}

// Nothing is sent of a flight another facility holds, of one with no altitude a plan can carry or no
// type, or with a crossing that breaks a rule of its field.
// REQ: OA-IFC-022
#[test]
fn a_plan_that_cannot_be_stated_in_full_is_not_sent() {
    let mut world = World::new(SimConfig::normal());
    assert_eq!(send_plan(&mut world, crossing()), Err(IfcError::BadFlight));
    let altitude = FlightOperation::AssignAltitude {
        altitude_ft: 35_000,
    };
    world.now_ms += 1;
    let row = event(world.now_ms, world.now_ms as u64, altitude);
    flight_apply_event(&mut world.flights, &row).expect("in order");
    let invalid = Err(IfcError::Send(oa_ifc::SendError::Invalid));
    assert_eq!(send_plan(&mut world, crossing()), invalid);
    filed(&mut world, 35_050);
    assert_eq!(send_plan(&mut world, crossing()), Err(IfcError::BadFlight));
    filed(&mut world, 35_000);
    let late = Crossing {
        estimate_min: 1_440,
        ..crossing()
    };
    assert_eq!(send_plan(&mut world, late), invalid);
    // The same flight, held by the neighbour.
    world.flights = driver_owned(unit8(THEM, *b"11")).0;
    assert_eq!(send_plan(&mut world, crossing()), Err(IfcError::Refused));
    assert!(world.ifc.take_outbound().is_empty());
    assert_eq!(
        world.texts(),
        ["PLAN DLH499 TO KZDC NOT ENTERED IN THE TABLE - COORDINATE BY VOICE"]
    );
}
