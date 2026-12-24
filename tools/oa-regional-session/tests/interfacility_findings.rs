//! One case for each way two facilities could be left disagreeing about a handoff, or a controller
//! left untold (row w4-17, OA-IFC-022, OA-IFC-023, OA-IFC-026 to OA-IFC-032). Two or three bridges,
//! each with its own flight table, are joined by a wire the test controls.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
// A side's number names its place in every list alike.
#![allow(clippy::needless_range_loop)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;
#[path = "interfacility_findings/clock.rs"]
mod clock;
#[path = "interfacility_findings/codes.rs"]
mod codes;
#[path = "interfacility_findings/ended.rs"]
mod ended;
#[path = "interfacility_findings/notices.rs"]
mod notices;
#[path = "interfacility_findings/point_outs.rs"]
mod point_outs;
#[path = "interfacility_findings/statements.rs"]
mod statements;

use std::collections::VecDeque;

use oa_display::core::ownership::{HandoffField, OwnershipLine, OwnershipPhase};
use oa_flight::{
    key_gufi, po_len, FlightKey, PoSubject, DOUBT_HANDOFF, HO_ACCEPTED, HO_NONE, HO_OFFERED,
};
use oa_ifc::{Body, Holder, Kind, Message, Place, WIRE_MAX};
use oa_regional_session::flight::{
    flight_apply_event, flight_driver_new_bounded, flight_ownership, flight_pointouts,
    flight_view_for_gufi, FlightDriver, FlightDriverConfig,
};
use oa_regional_session::interfacility::{unit8, IfcError, Interfacility, MAX_NOTICES, MAX_OPEN};
use oa_regional_session::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind,
};

const UNITS: [[u8; 4]; 3] = [*b"KZMP", *b"KZDC", *b"CZWG"];
const US: usize = 0;
const THEM: usize = 1;
const OTHER: usize = 2;
const NS: i64 = 1_000_000;

fn gufi(flight: usize) -> u128 {
    1_000 + flight as u128
}

fn key(flight: usize) -> FlightKey {
    key_gufi(gufi(flight))
}

fn event(
    local: [u8; 4],
    flight: usize,
    sequence: u64,
    operation: FlightOperation,
) -> NormalizedEvent {
    NormalizedEvent {
        source_message_id: None,
        receipt_ns: sequence as i64 * NS,
        input_receipt_ns: sequence as i64 * NS,
        source_ns: sequence as i64 * NS,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi(flight),
            aircraft_address: 0x00ab_0000 + flight as u32,
        },
        centre: local,
        kind: EventKind::Flight(operation),
    }
}

/// A table of `flights` flights, each held by sector 07 of ours.
fn table(local: [u8; 4], flights: usize) -> FlightDriver {
    let unit = unit8(UNITS[US], *b"07");
    table_owned(local, flights, Some(FlightOperation::SetOwner { unit }))
}

/// The same with the owner written so, or not at all.
fn table_owned(local: [u8; 4], flights: usize, owner: Option<FlightOperation>) -> FlightDriver {
    let config = FlightDriverConfig {
        flight_capacity: flights.max(4),
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    };
    let mut driver =
        flight_driver_new_bounded(config, config.flight_capacity).expect("bounded driver");
    let mut dep = [0u8; 12];
    dep[..4].copy_from_slice(b"KMSP");
    let mut arr = [0u8; 12];
    arr[..4].copy_from_slice(b"KBWI");
    let mut sequence = 0;
    for flight in 0..flights {
        let mut callsign = [0u8; 8];
        callsign[..5].copy_from_slice(format!("AB{flight:03}").as_bytes());
        for operation in [
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
            FlightOperation::SetAddress,
            FlightOperation::SetIdentity {
                callsign,
                departure: dep,
                arrival: arr,
            },
            FlightOperation::SetBeacon {
                code: 0o1000 + flight as u16,
            },
        ]
        .into_iter()
        .chain(owner)
        {
            sequence += 1;
            let outcome =
                flight_apply_event(&mut driver, &event(local, flight, sequence, operation))
                    .expect("ordered seed");
            assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
        }
    }
    driver
}

fn subject(local: [u8; 4], flight: usize) -> PoSubject {
    PoSubject {
        gufi: gufi(flight),
        address: 0x00ab_0000 + flight as u32,
        centre: local,
        plan_id: *b"PLAN00000001",
    }
}

fn place() -> Place {
    Place {
        lat_udeg: 45_000_000,
        lon_udeg: -93_000_000,
        level_100ft: 350,
    }
}

struct Side {
    ifc: Interfacility,
    flights: FlightDriver,
    told: Vec<String>,
}

/// Our facility (first) and its neighbours; `wire[from][to]` holds what is on its way.
struct World {
    sides: Vec<Side>,
    wire: Vec<Vec<VecDeque<Vec<u8>>>>,
    cut: Vec<Vec<bool>>,
    now_ms: i64,
    /// How far the clock of each side is ahead of that.
    ahead_ms: [i64; 3],
}

/// The place of side `peer` in the list of neighbours of side `of`.
fn place_of(of: usize, peer: usize) -> usize {
    if of == US {
        peer - 1
    } else {
        0
    }
}

fn started(side: usize, sides: usize, flights: &FlightDriver, count: usize, start: u32) -> Side {
    let local = UNITS[side];
    let mut ifc = Interfacility::new(facility(local), 100, start);
    if side == US {
        for peer in 1..sides {
            ifc.add_neighbour(facility(UNITS[peer]))
                .expect("a neighbour");
        }
    } else {
        ifc.add_neighbour(facility(UNITS[US])).expect("a neighbour");
    }
    for f in 0..count.min(64) {
        ifc.bind(flights, key(f), subject(local, f)).expect("bound");
    }
    Side {
        ifc,
        flights: table(local, count),
        told: Vec::new(),
    }
}

impl World {
    fn new(sides: usize, flights: usize) -> Self {
        let unit = unit8(UNITS[US], *b"07");
        Self::owned(sides, flights, Some(FlightOperation::SetOwner { unit }))
    }

    fn owned(sides: usize, flights: usize, owner: Option<FlightOperation>) -> Self {
        let mut world = Self {
            sides: (0..sides)
                .map(|s| {
                    let held = table_owned(UNITS[s], flights, owner);
                    let mut side = started(s, sides, &held, flights, 1);
                    side.flights = held;
                    side
                })
                .collect(),
            wire: vec![vec![VecDeque::new(); sides]; sides],
            cut: vec![vec![false; sides]; sides],
            now_ms: 1_000,
            ahead_ms: [0; 3],
        };
        for peer in 1..sides {
            let now = world.now_ns();
            world.sides[US].ifc.open(peer - 1, now).expect("open");
            world.sides[peer].ifc.open(0, now).expect("open");
        }
        world.pump();
        world.deliver_all();
        world
    }

    fn pair() -> Self {
        Self::new(2, 1)
    }

    fn now_ns(&self) -> i64 {
        self.now_ms * NS
    }

    fn pump(&mut self) {
        for (from, side) in self.sides.iter_mut().enumerate() {
            for (neighbour, frame) in side.ifc.take_outbound() {
                let to = if from == US { neighbour + 1 } else { US };
                if !self.cut[from][to] {
                    self.wire[from][to].push_back(frame);
                }
            }
            side.told
                .extend(side.ifc.take_notices().into_iter().map(|n| n.text));
        }
    }

    fn give(&mut self, from: usize, to: usize, frame: &[u8]) {
        let now = self.now_ns() + self.ahead_ms[to] * NS;
        let side = &mut self.sides[to];
        side.ifc
            .receive(place_of(to, from), now, frame, &mut side.flights)
            .expect("receive");
        self.pump();
    }

    /// Delivers everything, dropping what `drop` names.
    fn deliver_but(&mut self, drop: impl Fn(&Message) -> bool) {
        for _ in 0..500 {
            let n = self.sides.len();
            let Some((from, to)) = (0..n)
                .flat_map(|a| (0..n).map(move |b| (a, b)))
                .find(|&(a, b)| !self.wire[a][b].is_empty())
            else {
                return;
            };
            let frame = self.wire[from][to].pop_front().expect("a frame");
            if !drop(&oa_ifc::decode(&frame).expect("our own frame")) {
                self.give(from, to, &frame);
            }
        }
        panic!("the exchange does not come to rest");
    }

    fn deliver_all(&mut self) {
        self.deliver_but(|_| false);
    }

    fn pass_but(&mut self, seconds: usize, drop: impl Fn(&Message) -> bool + Copy) {
        for _ in 0..seconds {
            self.now_ms += 1_000;
            let now = self.now_ns();
            for (side, ahead_ms) in self.sides.iter_mut().zip(self.ahead_ms) {
                side.ifc.tick(now + ahead_ms * NS, &mut side.flights);
            }
            self.pump();
            self.deliver_but(drop);
        }
    }

    fn pass(&mut self, seconds: usize) {
        self.pass_but(seconds, |_| false);
    }

    fn offer(&mut self, peer: usize, flight: usize) -> Result<(), IfcError> {
        let now = self.now_ns();
        let side = &mut self.sides[US];
        let done = side.ifc.offer_handoff(
            peer - 1,
            now,
            key(flight),
            place(),
            *b"42",
            &mut side.flights,
        );
        self.pump();
        done
    }

    fn retract(&mut self) -> Result<(), IfcError> {
        let now = self.now_ns();
        let side = &mut self.sides[US];
        let done = side.ifc.retract_handoff(0, now, key(0), &mut side.flights);
        self.pump();
        done
    }

    fn accept(&mut self) -> Result<(), IfcError> {
        let now = self.now_ns();
        let side = &mut self.sides[THEM];
        let done = side.ifc.accept_handoff(0, now, key(0), &mut side.flights);
        self.pump();
        done
    }

    /// The handoff state the side's table holds of a flight, and whether it is in doubt.
    fn handoff(&mut self, side: usize, flight: usize) -> (u8, bool) {
        let view = flight_view_for_gufi(
            &mut self.sides[side].flights,
            gufi(flight),
            UNITS[side],
            i64::MAX,
        )
        .expect("held");
        (view.handoff_state, view.doubt & DOUBT_HANDOFF != 0)
    }

    fn told(&self, side: usize, words: &str) -> bool {
        self.sides[side].told.iter().any(|t| t.contains(words))
    }

    /// Offers the flight and lets the neighbour hear of it.
    fn offered() -> Self {
        let mut world = Self::pair();
        world.offer(THEM, 0).expect("offered");
        world.deliver_all();
        world
    }
}

/// The frame with its body changed.
fn changed(frame: &[u8], edit: impl Fn(&mut Body)) -> Vec<u8> {
    let mut message = oa_ifc::decode(frame).expect("our own frame");
    edit(&mut message.body);
    let mut bytes = [0u8; WIRE_MAX];
    let n = oa_ifc::encode(&message, &mut bytes).expect("still valid");
    bytes[..n].to_vec()
}

// Finding 1: the owner decides. A retraction that crosses an accept stands on both sides.
// REQ: OA-IFC-028
#[test]
fn a_retraction_that_crosses_an_accept_stands_on_both_sides_and_the_acceptor_is_told() {
    let mut world = World::offered();
    world.accept().expect("asked");
    // A request until the owner answers: shown pending, not accepted.
    assert!(world.sides[THEM].ifc.accept_pending(key(0)));
    assert_eq!(world.handoff(THEM, 0).0, HO_OFFERED);
    world.retract().expect("retracted");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_NONE);
    assert_eq!(world.handoff(THEM, 0).0, HO_NONE);
    assert!(!world.sides[THEM].ifc.accept_pending(key(0)));
    assert!(
        world.told(THEM, "RETRACTED"),
        "{:?}",
        world.sides[THEM].told
    );
}

// Finding 1: once the owner has applied the accept, a retraction is refused where it is entered.
// REQ: OA-IFC-028
#[test]
fn once_the_owner_has_applied_an_accept_a_retraction_is_refused_and_nothing_is_sent() {
    let mut world = World::offered();
    world.accept().expect("asked");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
    assert_eq!(world.handoff(THEM, 0).0, HO_ACCEPTED);
    assert_eq!(world.retract(), Err(IfcError::Accepted));
    assert!(world.wire[US][THEM].is_empty());
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
}

// Finding 2: a second offer of a live handoff is refused here and the first is left as it was.
// REQ: OA-IFC-028
#[test]
fn a_second_offer_of_a_live_handoff_is_refused_before_anything_is_sent() {
    let mut world = World::new(3, 1);
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    for peer in [THEM, OTHER] {
        assert_eq!(world.offer(peer, 0), Err(IfcError::AlreadyOpen), "{peer}");
        assert!(world.wire[US][peer].is_empty());
    }
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, false));
    // The first is still the one that can be accepted.
    world.accept().expect("asked");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
    assert_eq!(world.handoff(THEM, 0).0, HO_ACCEPTED);
}

// Finding 3: a message acts only on the handoff whose identity it names.
// REQ: OA-IFC-028
#[test]
fn an_accept_that_names_another_handoff_changes_nothing_and_is_answered_so() {
    let mut world = World::offered();
    world.accept().expect("asked");
    let frame = world.wire[THEM][US].pop_front().expect("the accept");
    let other = changed(&frame, |body| {
        if let Body::HandoffAccept { id, .. } = body {
            id.counter += 1;
        }
    });
    world.give(THEM, US, &other);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, false));
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_OFFERED);
}

// Finding 3: the flight table takes a handoff's end only from the unit that offered it, by key as
// on the other path.
// REQ: OA-IFC-030
#[test]
fn the_table_ends_a_handoff_by_key_only_for_the_unit_that_offered_it() {
    let mut world = World::offered();
    for operation in [
        oa_regional_session::HandoffOperation::Fail,
        oa_regional_session::HandoffOperation::Retract,
    ] {
        let flights = &mut world.sides[US].flights;
        let mut stray = event(
            UNITS[US],
            0,
            1_000,
            FlightOperation::HandoffByKey {
                key: key(0),
                operation,
                from_unit: unit8(UNITS[THEM], *b"42"),
                to_unit: [0; 8],
            },
        );
        stray.receipt_ns = 5_000 * NS;
        stray.input_receipt_ns = stray.receipt_ns;
        stray.source_ns = stray.receipt_ns;
        let outcome = flight_apply_event(flights, &stray).expect("ordered");
        assert!(outcome.adapter_refusal.is_some(), "{operation:?}");
        assert_eq!(world.handoff(US, 0).0, HO_OFFERED);
    }
}

// Finding 4: a neighbour that has started again is found by its session number.
// REQ: OA-IFC-027
#[test]
fn a_neighbour_that_started_again_leaves_both_controllers_told_of_what_was_open() {
    let mut world = World::offered();
    let held = std::mem::replace(&mut world.sides[THEM].flights, table(UNITS[THEM], 0));
    let mut again = started(THEM, 2, &held, 1, 2);
    again.flights = held;
    world.sides[THEM] = again;
    let now = world.now_ns();
    world.sides[THEM].ifc.open(0, now).expect("open");
    world.pump();
    world.deliver_all();
    world.pass(30);
    // Cleared and told on both sides, and no longer in doubt once each has stated it so.
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
    assert!(world.told(US, "DLH") || world.told(US, "AB000"));
    assert!(world.told(THEM, "AB000"), "{:?}", world.sides[THEM].told);
}

// Finding 5: a side that hears and is not heard loses the link too.
// REQ: OA-IFC-029
#[test]
fn a_link_that_carries_one_way_only_is_lost_on_both_sides_within_the_bound() {
    for (from, to) in [(US, THEM), (THEM, US)] {
        let mut world = World::pair();
        world.cut[from][to] = true;
        let mut lost = [false; 2];
        for _ in 0..60 {
            world.pass(1);
            for side in [US, THEM] {
                lost[side] |= world.sides[side].ifc.peer_links()[0].lost;
            }
        }
        assert_eq!(lost, [true, true], "cut {from} to {to}");
    }
}

// Finding 6: an accept the table refuses is rejected to the neighbour, the offer stands and our
// controller is told. Here another source has written the handoff at the time the bridge writes.
// REQ: OA-IFC-030
#[test]
fn an_accept_the_table_refuses_is_rejected_and_the_offer_stands() {
    let mut world = World::offered();
    world.accept().expect("asked");
    let mut later = event(
        UNITS[US],
        0,
        1_000,
        FlightOperation::HandoffByKey {
            key: key(0),
            operation: oa_regional_session::HandoffOperation::Update,
            from_unit: unit8(UNITS[US], *b"07"),
            to_unit: unit8(UNITS[THEM], *b"43"),
        },
    );
    later.receipt_ns = world.now_ns() + 10_000 * NS;
    later.input_receipt_ns = later.receipt_ns;
    later.source_ns = later.receipt_ns;
    let outcome = flight_apply_event(&mut world.sides[US].flights, &later).expect("ordered");
    assert_eq!(outcome.adapter_refusal, None);
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_OFFERED);
    assert_eq!(world.handoff(THEM, 0).0, HO_OFFERED);
    assert!(world.told(US, "NOT ENTERED"), "{:?}", world.sides[US].told);
    assert!(world.told(THEM, "REFUSED"), "{:?}", world.sides[THEM].told);
    // Still open: it can be accepted again.
    world.pass(20);
    world.accept().expect("asked again");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
}

// Finding 7: the offer's own acknowledgements are lost, the accept is applied, and the offer then
// failing clears nothing.
// REQ: OA-IFC-028
#[test]
fn an_applied_accept_is_not_cleared_when_the_older_offer_gets_no_answer() {
    let mut world = World::pair();
    // The confirmation is lost too, so the owner still holds the handoff when the offer gives up.
    let lost = |m: &Message| {
        matches!(
            m.body,
            Body::Ack {
                state: oa_ifc::AckState::HandoffOffered,
                ..
            } | Body::HandoffConfirm { .. }
        )
    };
    world.offer(THEM, 0).expect("offered");
    world.deliver_but(lost);
    world.accept().expect("asked");
    world.deliver_but(lost);
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
    world.pass_but(40, lost);
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
    assert_eq!(world.handoff(THEM, 0).0, HO_ACCEPTED);
}

// Finding 9: a flight that ends releases its binding, and what was open for it is told.
// REQ: OA-IFC-031
#[test]
fn a_flight_that_ends_releases_its_binding_and_what_was_open_is_told() {
    let mut world = World::offered();
    let mut cancel = event(UNITS[US], 0, 1_000, FlightOperation::Cancel);
    cancel.receipt_ns = world.now_ns();
    cancel.input_receipt_ns = cancel.receipt_ns;
    cancel.source_ns = cancel.receipt_ns;
    let outcome = flight_apply_event(&mut world.sides[US].flights, &cancel).expect("ordered");
    assert_eq!(outcome.adapter_refusal, None);
    world.pass(1);
    assert!(world.told(US, "AB000"), "{:?}", world.sides[US].told);
    assert_eq!(world.offer(THEM, 0), Err(IfcError::NotBound));
}

// Finding 9: a point-out open when the link is lost is told, as a handoff is.
// REQ: OA-IFC-031
#[test]
fn a_point_out_open_when_the_link_is_lost_is_told_and_leaves_the_book() {
    let mut world = World::pair();
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc
        .request_point_out(0, now, key(0), place(), *b"17", &mut side.flights)
        .expect("requested");
    world.pump();
    world.deliver_all();
    world.cut[US][THEM] = true;
    world.cut[THEM][US] = true;
    world.pass(30);
    assert!(
        world.told(US, "POINT OUT AB000"),
        "{:?}",
        world.sides[US].told
    );
    assert!(
        world.told(THEM, "POINT OUT AB000"),
        "{:?}",
        world.sides[THEM].told
    );
    assert_eq!(po_len(flight_pointouts(&world.sides[US].flights)), 0);
}

// Finding 9: a table with no room tells the controller.
// REQ: OA-IFC-031
#[test]
fn a_flight_that_cannot_be_bound_for_room_is_told() {
    let flights = table(UNITS[US], 65);
    let mut side = started(US, 2, &flights, 65, 1);
    assert_eq!(
        side.ifc.bind(&flights, key(64), subject(UNITS[US], 64)),
        Err(IfcError::TableFull)
    );
    let texts: Vec<String> = side
        .ifc
        .take_notices()
        .into_iter()
        .map(|n| n.text)
        .collect();
    assert!(texts.iter().any(|t| t.contains("AB064")), "{texts:?}");
}

// Finding 10: a clock that steps back neither stretches a time-out nor stops a write.
// REQ: OA-IFC-031
#[test]
fn a_clock_that_steps_back_does_not_stretch_a_time_out_or_stop_a_write() {
    let mut world = World::pair();
    world.pass(2);
    world.offer(THEM, 0).expect("offered");
    // The clock goes back an hour; the neighbour is gone.
    world.now_ms -= 3_600_000;
    world.cut[US][THEM] = true;
    world.cut[THEM][US] = true;
    world.wire[US][THEM].clear();
    world.pass(30);
    assert_eq!(world.handoff(US, 0), (HO_NONE, true));
    assert!(world.told(US, "AB000"), "{:?}", world.sides[US].told);
    world.cut[US][THEM] = false;
    world.cut[THEM][US] = false;
    world.pass(30);
    world.offer(THEM, 0).expect("a write after the step");
    assert_eq!(world.handoff(US, 0).0, HO_OFFERED);
}

// A restarted neighbour given the start number it had is found by its asking to open again.
// REQ: OA-IFC-027
#[test]
fn a_neighbour_that_started_again_under_its_old_number_leaves_both_controllers_told() {
    let mut world = World::offered();
    let held = std::mem::replace(&mut world.sides[THEM].flights, table(UNITS[THEM], 0));
    let mut again = started(THEM, 2, &held, 1, 1);
    again.flights = held;
    world.sides[THEM] = again;
    let now = world.now_ns();
    world.sides[THEM].ifc.open(0, now).expect("open");
    world.pump();
    world.deliver_all();
    world.pass(30);
    // Cleared and told on both sides, and no longer in doubt once each has stated it so.
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
    assert!(world.told(US, "AB000"), "{:?}", world.sides[US].told);
    assert!(world.told(THEM, "AB000"), "{:?}", world.sides[THEM].told);
    // The link is up again and carries a handoff the restarted neighbour can take.
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    world.accept().expect("asked");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_ACCEPTED);
}

// Who accepts inside the neighbour is its business: the sector that did is what is shown.
// REQ: OA-IFC-030
#[test]
fn the_sector_that_accepted_is_shown_when_it_is_not_the_one_offered() {
    let mut world = World::offered();
    world.accept().expect("asked");
    let frame = world.wire[THEM][US].pop_front().expect("the accept");
    let elsewhere = changed(&frame, |body| {
        if let Body::HandoffAccept { by, .. } = body {
            by.sector = *b"43";
        }
    });
    world.give(THEM, US, &elsewhere);
    world.deliver_all();
    let line = flight_ownership(&world.sides[US].flights, key(0))
        .expect("held")
        .line;
    let OwnershipLine::Flight { handoff, .. } = line else {
        panic!("a flight line")
    };
    assert_eq!(
        handoff,
        HandoffField::Phase(OwnershipPhase::Accepted {
            by: unit8(UNITS[THEM], *b"43")
        })
    );
}

/// How many of the side's notices have these words.
fn count(world: &World, side: usize, words: &str) -> usize {
    world.sides[side]
        .told
        .iter()
        .filter(|t| t.contains(words))
        .count()
}

/// The side's own sources write to its table.
fn record(world: &mut World, side: usize, operation: FlightOperation) {
    let sequence = world.now_ms as u64 + 1;
    world.now_ms += 2;
    let outcome = flight_apply_event(
        &mut world.sides[side].flights,
        &event(UNITS[side], 0, sequence, operation),
    )
    .expect("in order");
    assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
}

/// The side's sources move control of the first flight from our sector to the unit, as the table
/// allows it: a handoff to the unit and its take.
fn taken_by(world: &mut World, side: usize, unit: [u8; 8]) {
    taken_from(world, side, unit8(UNITS[US], *b"07"), unit);
}

/// The same from any unit the side's table has as the owner.
fn taken_from(world: &mut World, side: usize, owner: [u8; 8], unit: [u8; 8]) {
    for operation in [HandoffOperation::Offer, HandoffOperation::Take] {
        record(
            world,
            side,
            FlightOperation::HandoffByKey {
                key: key(0),
                operation,
                from_unit: owner,
                to_unit: unit,
            },
        );
    }
}

/// The side's record takes another code and the flight is bound again.
fn amend(world: &mut World, side: usize) {
    record(world, side, FlightOperation::SetBeacon { code: 0o3000 });
    let held = &mut world.sides[side];
    held.ifc
        .bind(&held.flights, key(0), subject(UNITS[side], 0))
        .expect("bound again");
}

// The accept is given up with its failure lost: the two tables differ, the check tells both, and
// the owner's retraction then ends it.
// REQ: OA-IFC-028, OA-IFC-032
#[test]
fn an_acceptor_that_gave_up_unheard_is_told_with_the_owner_and_a_retraction_ends_it() {
    let mut world = World::offered();
    world.accept().expect("asked");
    // The accept and every word of its end are lost.
    let lost = |m: &Message| {
        matches!(
            m.body,
            Body::HandoffAccept { .. } | Body::HandoffFail { .. }
        )
    };
    world.pass_but(60, lost);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, true));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, true));
    assert!(world.told(
        US,
        "CHECK AB000: KZDC SAYS KZMP HAS IT; HERE KZMP HAS IT, OFFERED TO KZDC"
    ));
    assert!(world.told(
        THEM,
        "CHECK AB000: KZMP SAYS KZMP HAS IT, OFFERED TO KZDC; HERE KZMP HAS IT"
    ));
    world.retract().expect("retracted");
    world.pass_but(11, lost);
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
}

// An amendment during a handoff, on either side, at each step: the exchange keeps to the flight.
// REQ: OA-IFC-031
#[test]
fn an_amended_code_during_a_handoff_does_not_stop_it() {
    for side in [US, THEM] {
        for step in 0..4 {
            for retract in [false, true] {
                let mut world = World::pair();
                world.offer(THEM, 0).expect("offered");
                if step == 0 {
                    // The offer is on its way; our own amendment only, theirs comes after it.
                    if side == US {
                        amend(&mut world, US);
                    }
                }
                world.deliver_all();
                if step == 0 && side == THEM || step == 1 {
                    amend(&mut world, side);
                }
                if retract {
                    world.retract().expect("retracted");
                } else {
                    world.accept().expect("asked");
                }
                if step == 2 {
                    amend(&mut world, side);
                }
                if let Some(frame) = world.wire[if retract { US } else { THEM }]
                    [if retract { THEM } else { US }]
                .pop_front()
                {
                    let (from, to) = if retract { (US, THEM) } else { (THEM, US) };
                    world.give(from, to, &frame);
                }
                if step == 3 {
                    amend(&mut world, side);
                }
                world.deliver_all();
                world.pass(60);
                let ended = if retract { HO_NONE } else { HO_ACCEPTED };
                let states = (world.handoff(US, 0).0, world.handoff(THEM, 0).0);
                assert_eq!(states, (ended, ended), "{side} {step} {retract}");
                for side in [US, THEM] {
                    assert!(world.sides[side].told.is_empty(), "{side} {step} {retract}");
                }
            }
        }
    }
}

// A flight bound after the bridge's first tick is looked at when it is bound.
// REQ: OA-IFC-031
#[test]
fn a_flight_bound_late_has_the_handoff_its_table_shows_looked_at() {
    let mut world = World::offered();
    let held = std::mem::replace(&mut world.sides[US].flights, table(UNITS[US], 0));
    let mut again = started(US, 2, &held, 0, 2);
    again.flights = held;
    world.sides[US] = again;
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc.open(0, now).expect("open");
    side.ifc.tick(now, &mut side.flights);
    side.ifc
        .bind(&side.flights, key(0), subject(UNITS[US], 0))
        .expect("bound");
    world.pass(1);
    assert_eq!(world.handoff(US, 0), (HO_NONE, true));
    assert_eq!(count(&world, US, "NOT KNOWN AFTER RESTART"), 1);
}

// Another source clears the offer under an open exchange: it is ended on both sides, told once.
// REQ: OA-IFC-031
#[test]
fn an_exchange_the_table_no_longer_shows_is_ended_and_told_once() {
    for side in [US, THEM] {
        let mut world = World::offered();
        record(
            &mut world,
            side,
            FlightOperation::HandoffByKey {
                key: key(0),
                operation: HandoffOperation::Fail,
                from_unit: unit8(UNITS[US], *b"07"),
                to_unit: [0; 8],
            },
        );
        world.pass(30);
        assert_eq!(world.handoff(US, 0), (HO_NONE, false), "{side}");
        assert_eq!(world.handoff(THEM, 0), (HO_NONE, false), "{side}");
        assert_eq!(count(&world, side, "FLIGHT DATA CHANGED"), 1, "{side}");
        assert_eq!(count(&world, 1 - side, "FAILED AT NEIGHBOUR"), 1, "{side}");
        assert_eq!(world.accept(), Err(IfcError::NothingOpen), "{side}");
    }
}

// Another source writes a handoff with a neighbour: nothing explains it, and both are told.
// REQ: OA-IFC-032
#[test]
fn a_handoff_in_the_table_that_no_exchange_explains_is_doubted_and_told_once() {
    let mut world = World::pair();
    record(
        &mut world,
        US,
        FlightOperation::HandoffByKey {
            key: key(0),
            operation: HandoffOperation::Offer,
            from_unit: unit8(UNITS[US], *b"07"),
            to_unit: unit8(UNITS[THEM], *b"42"),
        },
    );
    // Not within the time an exchange in good order may take.
    world.pass(30);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, false));
    world.pass(15);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, true));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, true));
    for side in [US, THEM] {
        assert_eq!(count(&world, side, "CHECK AB000"), 1, "{side}");
    }
}

// Past the room for notices the oldest go, and the next taking says how many.
// REQ: OA-IFC-031
#[test]
fn notices_past_the_room_for_them_are_counted_to_the_controller_and_the_doubt_stays() {
    assert_eq!(MAX_NOTICES, 32);
    let mut world = World::new(2, MAX_OPEN + 1);
    for f in 0..MAX_OPEN {
        world.offer(THEM, f).expect("offered");
        world.deliver_all();
    }
    let now = world.now_ns();
    let side = &mut world.sides[US];
    // Two more for which there is no room, and then every one that was open.
    for _ in 0..2 {
        let more =
            side.ifc
                .offer_handoff(0, now, key(MAX_OPEN), place(), *b"42", &mut side.flights);
        assert_eq!(more, Err(IfcError::TableFull));
    }
    side.ifc.close(0, now, &mut side.flights).expect("closed");
    side.ifc.tick(now, &mut side.flights);
    let dropped = side.ifc.counters.notices_dropped;
    assert_eq!(dropped, 2);
    let notices = side.ifc.take_notices();
    assert_eq!(notices.len(), MAX_NOTICES + 1);
    assert_eq!(
        notices[0].text,
        format!("{dropped} EARLIER NOTICES LOST - CHECK HANDOFFS AND POINT OUTS")
    );
    assert!(side.ifc.take_notices().is_empty());
    for f in 0..MAX_OPEN {
        assert!(world.handoff(US, f).1, "{f}");
    }
}

/// The side's own controller cancels the handoff its table shows.
fn cancel(world: &mut World, side: usize) {
    record(
        world,
        side,
        FlightOperation::HandoffByKey {
            key: key(0),
            operation: HandoffOperation::Fail,
            from_unit: unit8(UNITS[US], *b"07"),
            to_unit: [0; 8],
        },
    );
}

// An accepted handoff cancelled in either table: each side then believes it has the flight itself,
// or that the other does. Both are told so, and both tables have it in doubt.
// REQ: OA-IFC-026, OA-IFC-032
#[test]
fn an_accepted_handoff_that_vanishes_is_told_on_both_sides() {
    for side in [US, THEM] {
        for confirmed in [false, true] {
            let mut world = World::offered();
            world.accept().expect("asked");
            world.deliver_but(|m| !confirmed && matches!(m.body, Body::HandoffConfirm { .. }));
            assert_eq!(world.handoff(US, 0), (HO_ACCEPTED, false));
            assert_eq!(world.handoff(THEM, 0), (HO_ACCEPTED, false));
            cancel(&mut world, side);
            world.pass(45);
            let other = 1 - side;
            assert_eq!(world.handoff(other, 0), (HO_ACCEPTED, true), "{side}");
            assert_eq!(world.handoff(side, 0), (HO_NONE, true), "{side}");
            for end in [US, THEM] {
                let (here, there) = if end == side {
                    ("KZMP", "KZDC")
                } else {
                    ("KZDC", "KZMP")
                };
                let peer = ["KZDC", "KZMP"][end];
                let words =
                    format!("CHECK AB000: {peer} SAYS {there} HAS IT; HERE {here} HAS IT - ");
                assert_eq!(
                    count(&world, end, &words),
                    1,
                    "{side} {:?}",
                    world.sides[end].told
                );
            }
        }
    }
}

// What the neighbour sent us is said to come from it.
// REQ: OA-IFC-021, OA-IFC-022
#[test]
fn an_incoming_handoff_is_said_to_come_from_the_neighbour() {
    let mut world = World::offered();
    cancel(&mut world, US);
    world.pass(30);
    assert!(
        world.told(THEM, "HANDOFF AB000 FROM KZMP"),
        "{:?}",
        world.sides[THEM].told
    );
    assert!(
        world.told(US, "HANDOFF AB000 TO KZDC"),
        "{:?}",
        world.sides[US].told
    );
}

// A handoff with a unit that is no end of ours is not touched, doubted or told, whichever end is
// the neighbour.
// REQ: OA-IFC-031
#[test]
fn a_handoff_we_are_no_end_of_is_left_alone() {
    for (from, to) in [
        (unit8(UNITS[US], *b"07"), unit8(*b"CZUL", *b"11")),
        (unit8(UNITS[THEM], *b"42"), unit8(*b"CZUL", *b"11")),
        (unit8(*b"CZUL", *b"11"), unit8(UNITS[THEM], *b"42")),
    ] {
        for late in [false, true] {
            let mut world = World::pair();
            if late {
                // Written before the bridge has looked at the flight.
                let held = std::mem::replace(&mut world.sides[US].flights, table(UNITS[US], 0));
                let mut again = started(US, 2, &held, 1, 2);
                again.flights = held;
                world.sides[US] = again;
            }
            if from != unit8(UNITS[US], *b"07") {
                taken_by(&mut world, US, from);
            }
            record(
                &mut world,
                US,
                FlightOperation::HandoffByKey {
                    key: key(0),
                    operation: HandoffOperation::Offer,
                    from_unit: from,
                    to_unit: to,
                },
            );
            world.pass(30);
            assert_eq!(world.handoff(US, 0), (HO_OFFERED, false));
            assert!(
                world.sides[US].told.is_empty(),
                "{:?}",
                world.sides[US].told
            );
        }
    }
}

// A plan confirms a flight the table has under the whole of the identity, and changes nothing of it.
// With another code it is no flight of ours: refused, and told.
// REQ: OA-IFC-022
#[test]
fn a_flight_plan_from_a_neighbour_confirms_a_flight_we_hold_and_no_other() {
    for held in [true, false] {
        let mut world = World::pair();
        world.offer(THEM, 0).expect("offered");
        // The offer's frame, with a plan for a body.
        let frame = world.wire[US][THEM].pop_front().expect("the offer");
        let plan = changed(&frame, |body| {
            if let Body::HandoffInitiate { flight, .. } = *body {
                let code = flight.code ^ u16::from(!held);
                *body = Body::Plan {
                    flight: oa_ifc::FlightId { code, ..flight },
                    aircraft: *b"B738",
                    boundary_fix: *b"DLL\0\0",
                    estimate_min: 600,
                    level_100ft: 350,
                    route: oa_ifc::message::Route::new(b"KMSP..DLL..KBWI").expect("a route"),
                };
            }
        });
        let mut message = oa_ifc::decode(&plan).expect("a plan");
        message.header.reference = None;
        let mut bytes = [0u8; WIRE_MAX];
        let n = oa_ifc::encode(&message, &mut bytes).expect("still valid");
        let of_table = |world: &mut World| {
            flight_view_for_gufi(
                &mut world.sides[THEM].flights,
                gufi(0),
                UNITS[THEM],
                i64::MAX,
            )
        };
        let before = format!("{:?}", of_table(&mut world));
        world.give(US, THEM, &bytes[..n]);
        let answer = oa_ifc::decode(world.wire[THEM][US].back().expect("an answer")).expect("ours");
        let as_wanted = match answer.body {
            Body::Ack { state, .. } => held && state == oa_ifc::AckState::PlanHeld,
            Body::Reject { reason, .. } => !held && reason == oa_ifc::RejectReason::UnknownFlight,
            _ => false,
        };
        assert!(as_wanted, "{held}: {:?}", answer.body);
        let refused = u64::from(!held);
        assert_eq!(world.sides[THEM].ifc.counters.plans_refused, refused);
        let told = count(&world, THEM, "PLAN AB000 FROM KZMP NOT TAKEN");
        assert_eq!(told, usize::from(!held));
        assert_eq!(format!("{:?}", of_table(&mut world)), before);
    }
}

/// Writes a source event of the side at the bridge's own clock; whether it was taken.
fn record_now(world: &mut World, side: usize, operation: FlightOperation) -> bool {
    let at = world.now_ns();
    let mut row = event(UNITS[side], 0, 1_000_000 + world.now_ms as u64, operation);
    row.receipt_ns = at;
    row.input_receipt_ns = at;
    row.source_ns = at;
    flight_apply_event(&mut world.sides[side].flights, &row)
        .is_ok_and(|o| o.adapter_refusal.is_none())
}

// After the clock steps back the bridge's writes are not stamped ahead of the facility's own
// sources, which the table would then refuse.
// REQ: OA-IFC-031
#[test]
fn a_write_after_a_clock_step_leaves_the_sources_able_to_write() {
    let mut world = World::pair();
    world.pass(120);
    world.now_ms -= 60_000;
    world.pass(1);
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    world.pass(1);
    let code = FlightOperation::SetBeacon { code: 0o3000 };
    assert!(record_now(&mut world, US, code));
}

// What a lost link ended stays ended when the neighbour is back after a restart, and the mark goes
// when the two agree, or on the side that restarted when its controller settles it.
// REQ: OA-IFC-027
#[test]
fn an_offer_ended_by_a_lost_link_stays_ended_when_the_neighbour_has_started_again() {
    let mut world = World::offered();
    world.cut[US][THEM] = true;
    world.cut[THEM][US] = true;
    world.pass(30);
    // The loss ends the offer on both sides, whoever made it.
    assert_eq!(world.handoff(US, 0), (HO_NONE, true));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, true));
    let held = std::mem::replace(&mut world.sides[US].flights, table(UNITS[US], 0));
    let mut again = started(US, 2, &held, 1, 2);
    again.flights = held;
    world.sides[US] = again;
    for row in &mut world.wire {
        row.iter_mut().for_each(VecDeque::clear);
    }
    world.cut[US][THEM] = false;
    world.cut[THEM][US] = false;
    let now = world.now_ns();
    world.sides[US].ifc.open(0, now).expect("open");
    world.pump();
    world.deliver_all();
    world.pass(30);
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
    // The start that set our mark is gone and the new one does not know whose it is: it stays till
    // our controller settles it.
    assert_eq!(world.handoff(US, 0), (HO_NONE, true));
    settle(&mut world).expect("in doubt");
    world.pass(70);
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
}

/// Our controller settles the first flight's handoff.
fn settle(world: &mut World) -> Result<(), IfcError> {
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc.settle_handoff(now, key(0), &mut side.flights)
}

// A doubt is not ended by a restated offer. The controller ends it, but what still differs is told
// and marked again; it ends for good when the two agree.
// REQ: OA-IFC-031, OA-IFC-032
#[test]
fn a_settled_doubt_comes_back_while_the_two_still_differ_and_goes_when_they_agree() {
    let mut world = World::pair();
    let offer = FlightOperation::HandoffByKey {
        key: key(0),
        operation: HandoffOperation::Offer,
        from_unit: unit8(UNITS[US], *b"07"),
        to_unit: unit8(UNITS[THEM], *b"42"),
    };
    assert_eq!(settle(&mut world), Err(IfcError::NothingOpen));
    record(&mut world, US, offer);
    world.pass(45);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, true));
    record(&mut world, US, offer);
    world.pass(1);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, true), "restated");
    settle(&mut world).expect("in doubt");
    world.sides[US].told.clear();
    world.pass(55);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, false), "settled");
    assert!(world.sides[US].told.is_empty());
    world.pass(10);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, true), "still differing");
    assert_eq!(count(&world, US, "CHECK AB000"), 1);
    // The table agrees with the neighbour's again.
    cancel(&mut world, US);
    world.pass(11);
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
}

// Settling takes the mark off a flight that shows no handoff, and does not answer Ok when there is
// nothing to settle or the flight has ended.
// REQ: OA-IFC-032
#[test]
fn settling_takes_the_mark_off_a_flight_with_no_handoff() {
    let mut world = World::offered();
    world.cut[US][THEM] = true;
    world.cut[THEM][US] = true;
    world.pass(30);
    assert_eq!(world.handoff(US, 0), (HO_NONE, true));
    settle(&mut world).expect("in doubt");
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    world.pass(1);
    assert_eq!(world.handoff(US, 0), (HO_NONE, false));
    assert_eq!(settle(&mut world), Err(IfcError::NothingOpen));
    record(&mut world, US, FlightOperation::Cancel);
    assert_eq!(settle(&mut world), Err(IfcError::BadFlight));
}

// Only the neighbour that holds a flight speaks for it.
// REQ: OA-IFC-031
#[test]
fn a_third_neighbour_has_no_say_in_a_flight_another_holds() {
    let mut world = World::new(3, 1);
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    world.accept().expect("asked");
    world.deliver_all();
    let now = world.now_ns();
    let side = &mut world.sides[OTHER];
    side.ifc
        .request_point_out(0, now, key(0), place(), *b"17", &mut side.flights)
        .expect("requested");
    world.pump();
    world.deliver_all();
    taken_by(&mut world, OTHER, unit8(UNITS[OTHER], *b"11"));
    let now = world.now_ns();
    let side = &mut world.sides[OTHER];
    side.ifc
        .offer_handoff(0, now, key(0), place(), *b"07", &mut side.flights)
        .expect("offered");
    world.pump();
    world.deliver_all();
    assert_eq!(world.sides[US].ifc.counters.not_holder, 2);
    assert_eq!(world.handoff(US, 0), (HO_ACCEPTED, false));
    assert!(
        world.sides[US].told.is_empty(),
        "{:?}",
        world.sides[US].told
    );
    assert_eq!(po_len(flight_pointouts(&world.sides[US].flights)), 0);
}

// Each neighbour has its share of the notices: one with more than its share does not push out
// another's, and its own wait their turn.
// REQ: OA-IFC-031
#[test]
fn one_neighbours_notices_do_not_push_out_anothers() {
    let flights = MAX_NOTICES + 1;
    let mut world = World::new(3, flights);
    for f in 0..flights {
        let peer = if f == 0 { OTHER } else { THEM };
        let sequence = world.now_ms as u64 + 1;
        world.now_ms += 2;
        let operation = FlightOperation::HandoffByKey {
            key: key(f),
            operation: HandoffOperation::Offer,
            from_unit: unit8(UNITS[US], *b"07"),
            to_unit: unit8(UNITS[peer], *b"42"),
        };
        flight_apply_event(
            &mut world.sides[US].flights,
            &event(UNITS[US], f, sequence, operation),
        )
        .expect("in order");
    }
    world.pass(45);
    assert!(
        world.told(US, "CHECK AB000: CZWG SAYS"),
        "{:?}",
        world.sides[US].told
    );
    assert_eq!(world.sides[US].ifc.counters.notices_dropped, 0);
    assert_eq!(world.sides[US].told.len(), flights);
}

// A lost link stays lost when it is asked to open again, until the neighbour is heard.
// REQ: OA-IFC-029
#[test]
fn a_lost_link_asked_to_open_is_still_lost() {
    let mut world = World::pair();
    world.cut[US][THEM] = true;
    world.cut[THEM][US] = true;
    world.pass(30);
    let now = world.now_ns();
    world.sides[US].ifc.open(0, now).expect("asked");
    assert!(world.sides[US].ifc.peer_links()[0].lost);
}

/// Asks the neighbour for a point-out of the flight.
fn point_out(world: &mut World) {
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc
        .request_point_out(0, now, key(0), place(), *b"17", &mut side.flights)
        .expect("requested");
    world.pump();
}

fn open_point_outs(world: &World) -> [usize; 2] {
    [US, THEM].map(|side| po_len(flight_pointouts(&world.sides[side].flights)))
}

// An accepted handoff that both tables still show after a restart is agreed, and nothing is told of
// it; one that changed on a side while the link was down is told on both.
// REQ: OA-IFC-027, OA-IFC-032
#[test]
fn after_a_restart_an_accepted_handoff_is_told_only_if_the_two_differ() {
    for side in [US, THEM] {
        for changed in [false, true] {
            let mut world = World::offered();
            world.accept().expect("asked");
            world.deliver_all();
            if changed {
                cancel(&mut world, side);
            }
            let held = std::mem::replace(&mut world.sides[side].flights, table(UNITS[side], 0));
            let mut again = started(side, 2, &held, 1, 2);
            again.flights = held;
            world.sides[side] = again;
            let now = world.now_ns();
            world.sides[side].ifc.open(0, now).expect("open");
            world.pump();
            world.deliver_all();
            world.pass(60);
            for end in [US, THEM] {
                assert_eq!(world.handoff(end, 0).1, changed, "{side} {end}");
                assert_eq!(world.told(end, "CHECK AB000"), changed, "{side} {end}");
            }
        }
    }
}

// A point-out cancelled before the neighbour had it is withdrawn when it gets there.
// REQ: OA-IFC-031
#[test]
fn a_point_out_cancelled_before_it_arrived_is_not_left_open_at_the_neighbour() {
    let mut world = World::pair();
    point_out(&mut world);
    world.wire[US][THEM].clear();
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc
        .cancel_point_out(0, now, key(0), &mut side.flights)
        .expect("cancelled");
    world.pump();
    world.deliver_all();
    world.pass(20);
    assert_eq!(open_point_outs(&world), [0, 0]);
}

// One decision of a point-out at a time.
// REQ: OA-IFC-031
#[test]
fn a_second_decision_of_a_point_out_is_refused_while_the_first_waits() {
    let mut world = World::pair();
    point_out(&mut world);
    world.deliver_all();
    let now = world.now_ns();
    let side = &mut world.sides[THEM];
    side.ifc
        .decide_point_out(0, now, key(0), false, &mut side.flights)
        .expect("refused");
    assert_eq!(
        side.ifc
            .decide_point_out(0, now, key(0), true, &mut side.flights),
        Err(IfcError::AlreadyOpen)
    );
    world.pump();
    world.deliver_all();
    assert_eq!(open_point_outs(&world), [0, 0]);
}

// A point-out the book still holds after a restart, which no exchange knows, is ended and told.
// REQ: OA-IFC-031
#[test]
fn a_point_out_found_after_a_restart_is_ended_and_told() {
    let mut world = World::pair();
    point_out(&mut world);
    world.deliver_all();
    assert_eq!(open_point_outs(&world), [1, 1]);
    let held = std::mem::replace(&mut world.sides[THEM].flights, table(UNITS[THEM], 0));
    let mut again = started(THEM, 2, &held, 1, 2);
    again.flights = held;
    world.sides[THEM] = again;
    let now = world.now_ns();
    world.sides[THEM].ifc.open(0, now).expect("open");
    world.pump();
    world.deliver_all();
    world.pass(10);
    assert_eq!(open_point_outs(&world), [0, 0]);
    assert_eq!(count(&world, THEM, "NOT KNOWN AFTER RESTART"), 1);
    assert!(
        world.told(US, "POINT OUT AB000"),
        "{:?}",
        world.sides[US].told
    );
}

/// The next frame from a side to another that is of the kind; those before it are lost.
fn next_of(world: &mut World, from: usize, to: usize, kind: Kind) -> Vec<u8> {
    while let Some(frame) = world.wire[from][to].pop_front() {
        if oa_ifc::decode(&frame).expect("our own frame").body.kind() == kind {
            return frame;
        }
    }
    panic!("no {kind:?}");
}

// A flight that ends at its owner is said on the other side, which holds it as the owner's.
// REQ: OA-IFC-031, OA-IFC-032
#[test]
fn a_flight_that_ends_while_its_retraction_is_on_the_way_is_said_on_the_other_side() {
    let mut world = World::pair();
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    world.retract().expect("retracted");
    record(&mut world, US, FlightOperation::Cancel);
    world.deliver_all();
    world.pass(45);
    let words = "CHECK AB000: KZMP SAYS NOT HELD; HERE KZMP HAS IT - ";
    assert_eq!(
        count(&world, THEM, words),
        1,
        "{:?}",
        world.sides[THEM].told
    );
    let words = "CHECK AB000: KZDC SAYS KZMP HAS IT; HERE NOT HELD - ";
    assert_eq!(count(&world, US, words), 1, "{:?}", world.sides[US].told);
}

// Finding a: control moved on one side only, and then the other side's handoff cancelled.
// REQ: OA-IFC-026, OA-IFC-032
#[test]
fn a_take_entered_on_one_side_and_a_cancel_on_the_other_are_told_on_both() {
    for taker in [US, THEM] {
        let mut world = World::offered();
        world.accept().expect("asked");
        world.deliver_all();
        let unit = unit8(UNITS[THEM], *b"42");
        record(&mut world, taker, FlightOperation::SetOwner { unit });
        // The one shows it accepted by the other, which has it: the same belief.
        world.pass(60);
        assert!(!world.told(US, "CHECK") && !world.told(THEM, "CHECK"));
        cancel(&mut world, 1 - taker);
        world.pass(60);
        for side in [US, THEM] {
            assert!(world.told(side, "CHECK AB000"), "{taker} {side}");
            assert!(world.handoff(side, 0).1, "{taker} {side}");
        }
    }
}

// Finding b: a handoff the neighbour's table showed with no exchange does not stop its later
// offers, whether or not it was told as failed.
// REQ: OA-IFC-028
#[test]
fn an_offer_after_a_handoff_that_no_exchange_explained_is_taken() {
    let mut world = World::pair();
    for _ in 0..2 {
        record(
            &mut world,
            US,
            FlightOperation::HandoffByKey {
                key: key(0),
                operation: HandoffOperation::Offer,
                from_unit: unit8(UNITS[US], *b"07"),
                to_unit: unit8(UNITS[THEM], *b"42"),
            },
        );
        world.pass(5);
        cancel(&mut world, US);
        world.pass(5);
    }
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    assert_eq!(world.handoff(US, 0).0, HO_OFFERED);
    assert_eq!(world.handoff(THEM, 0).0, HO_OFFERED);
}

// Finding c: cancelled and offered again to the same unit between two calls of the bridge.
// REQ: OA-IFC-026, OA-IFC-032
#[test]
fn an_accepted_handoff_cancelled_and_offered_again_between_two_calls_is_told_on_both_sides() {
    let mut world = World::offered();
    world.accept().expect("asked");
    world.deliver_all();
    cancel(&mut world, US);
    record(
        &mut world,
        US,
        FlightOperation::HandoffByKey {
            key: key(0),
            operation: HandoffOperation::Offer,
            from_unit: unit8(UNITS[US], *b"07"),
            to_unit: unit8(UNITS[THEM], *b"42"),
        },
    );
    world.pass(45);
    assert_eq!(world.handoff(US, 0), (HO_OFFERED, true));
    assert_eq!(world.handoff(THEM, 0), (HO_ACCEPTED, true));
    assert!(world.told(
        US,
        "CHECK AB000: KZDC SAYS KZDC HAS IT; HERE KZMP HAS IT, OFFERED"
    ));
    assert!(world.told(
        THEM,
        "CHECK AB000: KZMP SAYS KZMP HAS IT, OFFERED TO KZDC; HERE KZDC"
    ));
}

// Finding d: a failure the neighbour refuses is owed still, and one it takes is not.
// REQ: OA-IFC-028
#[test]
fn a_failure_the_neighbour_refuses_is_sent_again_until_it_is_taken() {
    let mut world = World::offered();
    cancel(&mut world, US);
    let now = world.now_ns();
    let side = &mut world.sides[US];
    side.ifc.tick(now, &mut side.flights);
    world.pump();
    let failure = next_of(&mut world, US, THEM, Kind::HandoffFail);
    world.give(US, THEM, &failure);
    let taken = next_of(&mut world, THEM, US, Kind::Ack);
    // As if it had not been bound there: the answer is a refusal.
    let refusal = changed(&taken, |body| {
        *body = Body::Reject {
            reason: oa_ifc::RejectReason::UnknownFlight,
            id: None,
        }
    });
    world.give(THEM, US, &refusal);
    let owed = |world: &World| {
        let kinds = |f: &Vec<u8>| oa_ifc::decode(f).expect("our own frame").body.kind();
        world.wire[US][THEM]
            .iter()
            .any(|f| kinds(f) == Kind::HandoffFail)
    };
    assert!(!owed(&world), "not at once");
    let mut again = false;
    for _ in 0..12 {
        world.now_ms += 1_000;
        let now = world.now_ns();
        let side = &mut world.sides[US];
        side.ifc.tick(now, &mut side.flights);
        world.pump();
        again |= owed(&world);
        world.deliver_all();
    }
    assert!(again);
    world.pass(1);
    for _ in 0..30 {
        world.now_ms += 1_000;
        let now = world.now_ns();
        let side = &mut world.sides[US];
        side.ifc.tick(now, &mut side.flights);
        world.pump();
        assert!(!owed(&world), "taken");
        world.deliver_all();
    }
}

// Finding e: what one neighbour says does not end the doubt about another.
// REQ: OA-IFC-032
#[test]
fn a_neighbour_that_agrees_does_not_end_the_doubt_about_another() {
    let mut world = World::new(3, 1);
    taken_by(&mut world, OTHER, unit8(UNITS[OTHER], *b"11"));
    world.pass(45);
    assert!(world.told(US, "CHECK AB000: CZWG SAYS CZWG HAS IT; HERE KZMP HAS IT"));
    assert!(!world.told(US, "CHECK AB000: KZDC"));
    assert!(world.handoff(US, 0).1);
    // A whole handoff with the one that agrees, offered and taken back.
    world.offer(THEM, 0).expect("offered");
    world.deliver_all();
    world.retract().expect("retracted");
    world.deliver_all();
    world.pass(12);
    assert_eq!(world.handoff(US, 0), (HO_NONE, true));
    assert_eq!(world.handoff(THEM, 0), (HO_NONE, false));
}

// Finding f: one point-out of a flight to a neighbour at a time.
// REQ: OA-IFC-031
#[test]
fn a_second_point_out_of_a_flight_to_the_same_neighbour_is_refused() {
    let mut world = World::pair();
    point_out(&mut world);
    world.deliver_all();
    for sector in [*b"17", *b"18"] {
        let now = world.now_ns();
        let side = &mut world.sides[US];
        assert_eq!(
            side.ifc
                .request_point_out(0, now, key(0), place(), sector, &mut side.flights),
            Err(IfcError::AlreadyOpen)
        );
        world.pump();
        assert!(world.wire[US][THEM].is_empty());
    }
    assert_eq!(open_point_outs(&world), [1, 1]);
}

// Finding g: an offer heard again after its kept answer was forgotten, while it is still open.
// REQ: OA-IFC-028
#[test]
fn an_offer_repeated_after_its_kept_answer_was_forgotten_is_acknowledged_again() {
    let mut world = World::new(2, oa_ifc::INBOUND_CAP + 1);
    world.offer(THEM, 0).expect("offered");
    let first = world.wire[US][THEM].front().cloned().expect("the offer");
    world.deliver_all();
    // As many more pushed the answer out: each is retracted, so there is room for the next.
    for f in 1..=oa_ifc::INBOUND_CAP {
        world.offer(THEM, f).expect("offered");
        world.deliver_all();
        let now = world.now_ns();
        let side = &mut world.sides[US];
        side.ifc
            .retract_handoff(0, now, key(f), &mut side.flights)
            .expect("retracted");
        world.pump();
        world.deliver_all();
    }
    world.give(US, THEM, &first);
    let answer = oa_ifc::decode(world.wire[THEM][US].back().expect("an answer")).expect("ours");
    assert!(
        matches!(
            answer.body,
            Body::Ack {
                state: oa_ifc::AckState::HandoffOffered,
                ..
            }
        ),
        "{:?}",
        answer.body
    );
    assert_eq!(world.handoff(THEM, 0).0, HO_OFFERED);
}

// A neighbour whose statements do not come is told of, flight by flight, and only while the link
// is up.
// REQ: OA-IFC-032
#[test]
fn a_neighbour_that_states_nothing_of_a_flight_is_told_of() {
    let mut world = World::pair();
    let lost = |m: &Message| m.header.from == UNITS[THEM] && m.body.kind() == Kind::Holding;
    world.pass_but(36, lost);
    assert!(world.sides[US].told.is_empty());
    world.pass_but(5, lost);
    assert_eq!(
        count(
            &world,
            US,
            "CHECK AB000: NO WORD FROM KZDC; HERE KZMP HAS IT - "
        ),
        1
    );
    assert!(world.handoff(US, 0).1);
    assert!(world.sides[THEM].told.is_empty());
    // Told again after a minute, and over with the first statement that agrees.
    world.pass_but(61, lost);
    assert_eq!(count(&world, US, "NO WORD FROM KZDC"), 2);
    world.pass(11);
    assert!(!world.handoff(US, 0).1);
    world.pass(120);
    assert_eq!(count(&world, US, "NO WORD FROM KZDC"), 2);
}

/// Our facility starts again and its flights are not bound.
fn unbound(world: &mut World) {
    let held = std::mem::replace(&mut world.sides[US].flights, table(UNITS[US], 0));
    let mut again = started(US, 2, &held, 0, 2);
    again.flights = held;
    world.sides[US] = again;
    let now = world.now_ns();
    world.sides[US].ifc.open(0, now).expect("open");
    world.pump();
    world.deliver_all();
}

// A flight the neighbour has bound and we have not is compared from the table all the same, by its
// GUFI though its code was amended here, and both controllers are told of a difference.
// REQ: OA-IFC-032
#[test]
fn a_flight_bound_on_one_side_only_is_compared_all_the_same() {
    let mut world = World::pair();
    unbound(&mut world);
    record(&mut world, US, FlightOperation::SetBeacon { code: 0o3000 });
    world.pass(60);
    assert!(
        world.sides[US].told.is_empty(),
        "{:?}",
        world.sides[US].told
    );
    assert!(world.sides[THEM].told.is_empty());
    taken_by(&mut world, US, unit8(*b"CZUL", *b"11"));
    world.pass(60);
    assert!(world.told(US, "CHECK AB000: KZDC SAYS KZMP HAS IT; HERE ELSEWHERE"));
    assert!(world.told(THEM, "CHECK AB000: KZMP SAYS ELSEWHERE; HERE KZMP HAS IT"));
    assert!(world.handoff(US, 0).1 && world.handoff(THEM, 0).1);
}

// The doubt of a flight only the neighbour had bound ends when the two agree, though the neighbour
// has started again and has not bound it, or it is bound here meanwhile.
// REQ: OA-IFC-032
#[test]
fn a_doubt_about_a_flight_not_bound_here_ends_when_the_two_agree() {
    for bound_here in [false, true] {
        let mut world = World::pair();
        unbound(&mut world);
        taken_by(&mut world, THEM, unit8(*b"CZUL", *b"11"));
        world.pass(60);
        assert!(world.told(US, "CHECK AB000"));
        assert!(world.handoff(US, 0).1);
        if bound_here {
            let held = &mut world.sides[US];
            held.ifc
                .bind(&held.flights, key(0), subject(UNITS[US], 0))
                .expect("bound");
        }
        // Down for longer than a statement is kept.
        world.cut[US][THEM] = true;
        world.cut[THEM][US] = true;
        world.pass(60);
        world.cut[US][THEM] = false;
        world.cut[THEM][US] = false;
        let held = std::mem::replace(&mut world.sides[THEM].flights, table(UNITS[THEM], 0));
        let mut again = started(THEM, 2, &held, 0, 2);
        again.flights = held;
        world.sides[THEM] = again;
        let now = world.now_ns();
        world.sides[THEM].ifc.open(0, now).expect("open");
        world.pump();
        world.deliver_all();
        world.pass(60);
        assert!(world.handoff(US, 0).1, "{bound_here}");
        // Ended by the neighbour's table: a write to ours would take the mark off by itself.
        let (theirs, ours) = (unit8(*b"CZUL", *b"11"), unit8(UNITS[US], *b"07"));
        taken_from(&mut world, THEM, theirs, ours);
        world.pass(12);
        assert_eq!(world.handoff(US, 0), (HO_NONE, false), "{bound_here}");
    }
}

/// The neighbour's next statement, taken off the wire.
fn next_statement(world: &mut World) -> Vec<u8> {
    let mut stated = None;
    while stated.is_none() {
        world.now_ms += 1_000;
        let now = world.now_ns();
        for side in &mut world.sides {
            side.ifc.tick(now, &mut side.flights);
        }
        world.pump();
        let at = world.wire[THEM][US]
            .iter()
            .position(|f| oa_ifc::decode(f).is_ok_and(|m| m.body.kind() == Kind::Holding));
        stated = at.and_then(|at| world.wire[THEM][US].remove(at));
        world.deliver_all();
    }
    stated.expect("a statement")
}

/// The neighbour's next statement as one with no GUFI and an identity of our making, given to us.
fn stated_as(world: &mut World, edit: impl Fn(&mut oa_ifc::FlightId)) -> Body {
    let frame = next_statement(world);
    let frame = changed(&frame, |body| {
        if let Body::Holding { gufi, flight, .. } = body {
            *gufi = 0;
            edit(flight);
        }
    });
    world.give(THEM, US, &frame);
    let answer = next_of(world, US, THEM, Kind::Holding);
    oa_ifc::decode(&answer).expect("ours").body
}

// With no GUFI a flight is found by the whole of its identity; all but one part of it is another
// flight, which agrees with nothing, and anything less is not held.
// REQ: OA-IFC-032
#[test]
fn a_flight_stated_with_no_gufi_is_found_only_by_the_whole_of_its_identity() {
    let holder = |body: Body| match body {
        Body::Holding { held, .. } => held.holder,
        _ => panic!("a statement"),
    };
    let mut world = World::pair();
    unbound(&mut world);
    assert_eq!(
        holder(stated_as(&mut world, |_| {})),
        Holder::Unit(UNITS[US])
    );
    let code = stated_as(&mut world, |f| f.code = 0o7000);
    assert_eq!(holder(code), Holder::Unlike);
    let two = stated_as(&mut world, |f| {
        f.code = 0o7000;
        f.destination = *b"KORD";
    });
    assert_eq!(holder(two), Holder::NotHeld);
}

// A statement that arrives after a later one says nothing: not that the two agree still.
// REQ: OA-IFC-032
#[test]
fn a_statement_overtaken_by_a_later_one_is_not_taken_for_the_present() {
    let mut world = World::pair();
    let old = next_statement(&mut world);
    world.give(THEM, US, &old);
    taken_by(&mut world, THEM, unit8(*b"CZUL", *b"11"));
    for _ in 0..45 {
        world.pass(1);
        world.give(THEM, US, &old);
    }
    assert!(world.told(US, "CHECK AB000: KZDC SAYS ELSEWHERE; HERE KZMP HAS IT"));
}

// The load of the check: each side states each bound flight once in ten seconds when nothing
// changes, and answers none that is bound.
// REQ: OA-IFC-032
#[test]
fn each_bound_flight_is_stated_once_in_the_interval_and_no_oftener() {
    let mut world = World::new(2, 64);
    world.pass(5);
    let sent = |world: &World| {
        let counters = world.sides[US].ifc.link_counters(0).expect("a neighbour");
        (counters.statements_sent, counters.statements_received)
    };
    let before = sent(&world);
    world.pass(100);
    let after = sent(&world);
    assert_eq!(after.0 - before.0, 640);
    assert_eq!(after.1 - before.1, 640);
    assert!(world.sides[US].told.is_empty());
}
