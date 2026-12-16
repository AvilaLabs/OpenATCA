//! The handoffs and transfers of control the runtime holds (OA-A7-011): an RTI or a TOC opens
//! one in a bounded table, its answers close it, the flight table follows, a refusal changes
//! nothing, and the flight-plan messages after a handoff message stay in order.

use super::*;
use crate::nam_flight::{
    nam_flight_transfer_begun, nam_flight_transfer_count, nam_handoff_apply, NamHandoffMap,
    NamHandoffRequest, NamHandoffResult, MAX_NAM_TRANSFERS,
};
use crate::nam_handoff::{
    nam_session_ingress_local_event, nam_session_ingress_new, nam_session_ingress_receive,
    nam_session_ingress_sent, NamHandoffError,
};

const ORIGIN_UNIT: [u8; 8] = *b"KZMP4200";
const TARGET_UNIT: [u8; 8] = *b"CZWG1A00";
const FIRST: model::MsgId = model::MsgId {
    sender: PEER,
    receiver: LOCAL,
    number: 801,
};

/// A session between `local` and `peer` that is up.
fn up(local: Facility, peer: Facility) -> NamSessionIngress {
    let mut ingress = nam_session_ingress_new(session::default_config(local, peer));
    let actions = nam_session_ingress_local_event(&mut ingress, session::Event::Activate, 0)
        .expect("activate local session");
    let [session::Action::SendIrq { number }] = actions.as_slice() else {
        panic!("activation requests IRQ");
    };
    let irs = model::bare(model::Header {
        kind: Kind::Irs,
        id: model::MsgId {
            sender: peer,
            receiver: local,
            number: 0,
        },
        reference: Some(model::MsgId {
            sender: local,
            receiver: peer,
            number: *number,
        }),
    });
    let bytes = frame(&encode(&irs).expect("IRS encodes")).expect("IRS frames");
    nam_session_ingress_receive(&mut ingress, &bytes, 1).expect("IRS admitted");
    ingress
}

fn map() -> NamHandoffMap {
    NamHandoffMap {
        expected_destination_sector: Some(*b"1A"),
        origin_unit: ORIGIN_UNIT,
        destination_unit: TARGET_UNIT,
        rla_route: None,
    }
}

struct Rig {
    runtime: NamFlightRuntime,
    flights: FlightDriver,
    routes: RouteStore,
    /// Messages from the peer to us.
    inbound: NamSessionIngress,
    model: Model,
    /// The next message number from the peer, and from us.
    next: u16,
    out_next: u16,
    /// The number of the last message admitted.
    last: u16,
    /// The capture clock in milliseconds: every event is later than the one before.
    ms: i64,
    clock: u64,
}

impl Rig {
    fn new(plans: usize) -> Self {
        Self {
            runtime: nam_flight_runtime_new(plans).expect("bounded NAM plans"),
            flights: crate::flight::flight_driver_new_bounded(
                FlightDriverConfig {
                    flight_capacity: plans,
                    refusal_log_capacity: 8,
                    conflict_log_capacity: 8,
                },
                plans.max(1),
            )
            .expect("bounded flight driver"),
            routes: route::route_store_new([0; 32]),
            inbound: up(LOCAL, PEER),
            model: model_fixture(),
            next: 1,
            out_next: 1,
            last: 0,
            ms: 1_000,
            clock: 10,
        }
    }

    fn tick(&mut self) -> i64 {
        self.ms += 10;
        self.ms
    }

    /// The context of plan `index` at `source_ms`.
    fn at(index: u64, source_ms: i64) -> NamFlightContext {
        capacity_context(index, source_ms, 500)
    }

    /// Files plan `index` by an FPL and gives its flight the origin's unit as owner.
    fn file(&mut self, index: u64) {
        self.file_owned(index, ORIGIN_UNIT);
    }

    /// Files plan `index` and gives its flight `unit` as owner.
    fn file_owned(&mut self, index: u64, unit: [u8; 8]) {
        let number = self.next;
        self.next += 1;
        let mut fpl = message(Kind::Fpl, number);
        fpl.header.id.number = number;
        let bytes = frame(&encode(&fpl).expect("encodes")).expect("frames");
        let ms = self.tick();
        let (_, applied) = nam_flight_receive(
            &mut self.runtime,
            &mut self.flights,
            &mut self.routes,
            &mut self.inbound,
            &bytes,
            u64::from(number) + 2,
            capacity_context(index, ms, number % 1000),
            &self.model,
            &[],
            Profile::Core,
        )
        .expect("normal NAM ingress path");
        let applied = applied.expect("the FPL reaches flight application");
        assert!(applied.applied, "{:?}", applied.rejection);
        let seeded = self.tick();
        self.seed(Self::at(index, 0).key, seeded, 1_000 + index, unit);
    }

    /// The flight feed states `unit` as the owner of plan `index` again.
    fn seed_owner(&mut self, index: u64, unit: [u8; 8]) {
        let at = self.tick();
        self.seed(Self::at(index, 0).key, at, 5_000 + at as u64, unit);
    }

    fn seed(&mut self, key: FlightKey, source_ms: i64, sequence: u64, unit: [u8; 8]) {
        let event = NormalizedEvent {
            receipt_ns: source_ms * 1_000_000,
            input_receipt_ns: source_ms * 1_000_000,
            source_ns: source_ms * 1_000_000,
            sequence,
            source: crate::input::SourceKind::Flight,
            source_message_id: None,
            identity: crate::input::Identity {
                flight_gufi: 0,
                aircraft_address: 0,
            },
            centre: *b"KZMP",
            kind: crate::input::EventKind::Flight(FlightOperation::SetOwnerByKey { key, unit }),
        };
        crate::flight::flight_apply_event(&mut self.flights, &event).expect("owner seeded");
    }

    /// The message `build` makes from the next number of the direction, admitted by the session
    /// of that direction.
    fn admit_with(
        &mut self,
        from_peer: bool,
        build: impl FnOnce(u16) -> Message,
    ) -> SessionAcceptedMessage {
        self.clock += 1;
        let number = if from_peer {
            &mut self.next
        } else {
            &mut self.out_next
        };
        let held = *number;
        *number += 1;
        self.last = held;
        let message = build(held);
        let bytes = frame(&encode(&message).expect("encodes")).expect("frames");
        if !from_peer {
            // A message this centre sends reaches the runtime as sent, not as received.
            return nam_session_ingress_sent(&self.inbound, &bytes).expect("a message we send");
        }
        nam_session_ingress_receive(&mut self.inbound, &bytes, self.clock)
            .expect("NAM session processes frame")
            .accepted
            .expect("the session admits the message")
    }

    fn apply(&mut self, accepted: &SessionAcceptedMessage, index: u64) -> NamHandoffResult {
        self.apply_with(accepted, index, map())
    }

    fn apply_with(
        &mut self,
        accepted: &SessionAcceptedMessage,
        index: u64,
        map: NamHandoffMap,
    ) -> NamHandoffResult {
        let at = self.tick();
        nam_handoff_apply(
            &mut self.runtime,
            &mut self.flights,
            accepted,
            NamHandoffRequest {
                context: Self::at(index, at),
                map,
            },
        )
    }

    fn owner(&mut self, index: u64) -> [u8; 8] {
        crate::flight::flight_view_for_key(
            &mut self.flights,
            Self::at(index, 0).key,
            *b"KZMP",
            i64::MAX,
        )
        .expect("the flight is held")
        .owner_unit
    }

    fn open_handoff(&self, index: u64) -> Option<[u8; 8]> {
        crate::flight::flight_open_handoff(&self.flights, &Self::at(index, 0).key)
    }

    fn begun(&self, index: u64) -> bool {
        let context = Self::at(index, 0);
        nam_flight_transfer_begun(&self.runtime, context.key, context.plan_id)
    }

    /// A flight-plan message of `kind` for plan `index` from the peer.
    fn send_flight(&mut self, kind: Kind, index: u64) -> NamFlightResult {
        let number = self.next;
        self.next += 1;
        let mut message = message(kind, number);
        message.header.id.number = number;
        let bytes = frame(&encode(&message).expect("encodes")).expect("frames");
        let ms = self.tick();
        let (_, applied) = nam_flight_receive(
            &mut self.runtime,
            &mut self.flights,
            &mut self.routes,
            &mut self.inbound,
            &bytes,
            u64::from(number) + 2,
            capacity_context(index, ms, number % 1000),
            &self.model,
            &[],
            Profile::Core,
        )
        .expect("normal NAM ingress path");
        applied.expect("token")
    }
}

/// A TOC of the plans the FPL fixture files, from the peer to us, the first message `first`.
fn toc(first: model::MsgId, number: u16) -> Message {
    let mut toc =
        parse(b"(TOCKZMP/CZWG802KZMP/CZWG801-DLH499-KMSP1500-CYOW)").expect("TOC fixture parses");
    toc.header.id = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number,
    };
    toc.header.reference = Some(first);
    toc.f07 = Some(model::Field07 {
        ident: model::Ident::Acid("N12345".into()),
        ssr: None,
    });
    toc.f13 = Some(Field13 {
        aerodrome: Aerodrome(*b"KAAA"),
        time: Some(Hhmm {
            hour: 15,
            minute: 0,
        }),
    });
    toc.f16 = Some(Field16 {
        aerodrome: Aerodrome(*b"KBBB"),
        eet: None,
        alternates: Vec::new(),
    });
    toc
}

/// The AOC of that TOC, from us to the peer.
fn aoc(first: model::MsgId, number: u16) -> Message {
    aoc_between(first, number, LOCAL, PEER)
}

fn aoc_between(first: model::MsgId, number: u16, sender: Facility, receiver: Facility) -> Message {
    let mut aoc = toc(first, number);
    aoc.header.kind = Kind::Aoc;
    aoc.header.id = model::MsgId {
        sender,
        receiver,
        number,
    };
    aoc
}

/// The TOC of the plans the FPL fixture files, from us to the peer.
fn toc_sent(first: model::MsgId, number: u16) -> Message {
    let mut toc = toc(first, number);
    toc.header.id = model::MsgId {
        sender: LOCAL,
        receiver: PEER,
        number,
    };
    toc
}

fn rti(number: u16) -> Message {
    let mut rti = parse(
        b"(RTIKZMP/CZWG812KZMP/CZWG801-DLH499/A3407-KMSP-CYOW-CZWG-13242934462034N0780521WN043327629F349)",
    )
    .expect("RTI fixture parses");
    rti.header.id = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number,
    };
    rti.header.reference = Some(FIRST);
    rti.f31 = Some(oa_nam::Field31 {
        facility: LOCAL,
        sector: Some(*b"1A"),
        text: None,
    });
    rti
}

/// The origin's RTA for that RTI, which retracts the handoff.
fn retract(rti: model::MsgId, number: u16) -> Message {
    let mut rta = parse(b"(RTACZWG/KZMP438KZMP/CZWG812-DLH499/A4222-KZMP-CYOW-CZWGAA)")
        .expect("RTA fixture parses");
    rta.header.id = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number,
    };
    rta.header.reference = Some(rti);
    rta
}

fn lrm_code(reply: &Message) -> u8 {
    let text = match reply.f18.as_ref() {
        Some(model::Field18::Items(items)) => items.first().map(|item| item.text.as_str()),
        _ => None,
    }
    .expect("an LRM carries its RMK");
    oa_nam::field::parse_lrm_text(text)
        .expect("stable LRM text")
        .code
}

// REQ: OA-A7-011, OA-A7-009
#[test]
fn a_toc_opens_a_transfer_and_its_aoc_takes_the_flight_for_the_target_unit() {
    let mut rig = Rig::new(4);
    rig.file(0);
    assert_eq!(rig.owner(0), ORIGIN_UNIT);
    assert!(!rig.begun(0));
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    let toc_number = rig.last;
    let result = rig.apply(&accepted, 0);
    assert!(result.applied, "{:?}", result.refusal);
    assert!(result.flight_operation);
    assert_eq!(result.refusal, None);
    let reply = result.reply.expect("a TOC is answered");
    assert_eq!(reply.header.kind, Kind::Lam);
    assert_eq!(reply.header.reference.map(|id| id.number), Some(toc_number));
    assert_eq!(reply.header.id.number, 500);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    assert!(rig.begun(0));
    // The flight is offered to the target and still the origin's.
    assert_eq!(rig.open_handoff(0), Some(TARGET_UNIT));
    assert_eq!(rig.owner(0), ORIGIN_UNIT);
    // Our AOC takes it; the table frees its row, and the peer, not we, answers it.
    let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
    let result = rig.apply(&accepted, 0);
    assert!(result.applied, "{:?}", result.refusal);
    assert_eq!(result.reply, None);
    assert_eq!(rig.owner(0), TARGET_UNIT);
    assert_eq!(rig.open_handoff(0), None);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 0);
    assert!(
        rig.begun(0),
        "the plan keeps that its flight was handed over"
    );
}

// REQ: OA-A7-011
#[test]
fn a_handoff_message_leaves_the_flight_plan_messages_after_it_in_order() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&accepted, 0).applied);
    // The next flight-plan message follows the TOC's number: in order.
    let result = rig.send_flight(Kind::Est, 0);
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(result.rejection, None);
}

// REQ: OA-A7-011
#[test]
fn a_duplicate_handoff_delivery_is_refused_and_does_not_move_the_cursor() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let number = rig.next;
    let first = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&first, 0).applied);
    // The same frame again: the session does not deliver it as new.
    let bytes = frame(&encode(&toc(FIRST, number)).expect("encodes")).expect("frames");
    let again = nam_session_ingress_receive(&mut rig.inbound, &bytes, 99)
        .expect("session processes frame")
        .accepted;
    if let Some(again) = again {
        let result = rig.apply(&again, 0);
        assert!(!result.applied);
        assert_eq!(result.refusal, Some(NamHandoffError::SessionNotAdmitted));
    }
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    assert!(rig.send_flight(Kind::Est, 0).applied);
}

// REQ: OA-A7-011, OA-A7-009
#[test]
fn a_toc_is_refused_with_an_lrm_unless_it_names_a_held_plan_and_changes_nothing() {
    let mut rig = Rig::new(4);
    // No plan held.
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    let result = rig.apply(&accepted, 0);
    assert!(!result.applied);
    assert_eq!(result.refusal, Some(NamHandoffError::UnknownPlan));
    assert_eq!(
        lrm_code(&result.reply.expect("a TOC refusal is answered")),
        62
    );
    rig.file(0);
    let report = crate::flight::flight_driver_report(&rig.flights);
    let plans = rig.runtime.plans.clone();
    // Other callsign, departure and destination than the plan's.
    let cases: [fn(&mut Message); 3] = [
        |toc| {
            toc.f07 = Some(model::Field07 {
                ident: model::Ident::Acid("N54321".into()),
                ssr: None,
            })
        },
        |toc| toc.f13.as_mut().expect("Field 13").aerodrome = Aerodrome(*b"KCCC"),
        |toc| toc.f16.as_mut().expect("Field 16").aerodrome = Aerodrome(*b"KCCC"),
    ];
    for change in cases {
        let accepted = rig.admit_with(true, |n| {
            let mut other = toc(FIRST, n);
            change(&mut other);
            other
        });
        let result = rig.apply(&accepted, 0);
        assert_eq!(result.refusal, Some(NamHandoffError::IdentityMismatch));
        assert_eq!(result.reply.map(|reply| reply.header.kind), Some(Kind::Lrm));
        assert!(!result.flight_operation);
        assert_eq!(crate::flight::flight_driver_report(&rig.flights), report);
        assert_eq!(rig.runtime.plans, plans);
        assert_eq!(nam_flight_transfer_count(&rig.runtime), 0);
        assert!(!rig.begun(0));
    }
    // A cancelled plan is as unknown as none.
    assert!(rig.send_flight(Kind::Cnl, 0).applied);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::UnknownPlan));
}

// REQ: OA-A7-011
#[test]
fn a_second_transfer_for_a_flight_that_has_one_open_is_refused_and_the_first_is_kept() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&accepted, 0).applied);
    let report = crate::flight::flight_driver_report(&rig.flights);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::InvalidTransition));
    assert_eq!(lrm_code(&result.reply.expect("answered")), 62);
    let accepted = rig.admit_with(true, rti);
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::InvalidTransition));
    assert_eq!(crate::flight::flight_driver_report(&rig.flights), report);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
}

// REQ: OA-A7-011, OA-A7-009
#[test]
fn an_aoc_for_no_open_transfer_or_for_another_flight_is_refused_and_changes_nothing() {
    let mut rig = Rig::new(4);
    rig.file(0);
    rig.file(1);
    // None open.
    let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::UnknownHandoff));
    assert_eq!(
        result.reply, None,
        "a message we sent is not answered by us"
    );
    // One open for flight 0; the AOC is applied for flight 1's context.
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&accepted, 0).applied);
    let report = crate::flight::flight_driver_report(&rig.flights);
    let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
    let result = rig.apply(&accepted, 1);
    assert_eq!(result.refusal, Some(NamHandoffError::IdentityMismatch));
    assert_eq!(crate::flight::flight_driver_report(&rig.flights), report);
    assert_eq!(rig.owner(0), ORIGIN_UNIT);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    // Another reference is not this transfer.
    let other = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number: 999,
    };
    let accepted = rig.admit_with(false, |n| aoc(other, n));
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::UnknownHandoff));
    assert_eq!(rig.open_handoff(0), Some(TARGET_UNIT));
}

// REQ: OA-A7-011
#[test]
fn an_invalid_context_or_a_kind_that_is_no_handoff_is_refused() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    let mut bad = Rig::at(0, 9_000);
    bad.key.gufi = 0;
    let result = nam_handoff_apply(
        &mut rig.runtime,
        &mut rig.flights,
        &accepted,
        NamHandoffRequest {
            context: bad,
            map: map(),
        },
    );
    assert_eq!(result.refusal, Some(NamHandoffError::InvalidContext));
    assert!(!result.applied);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 0);
    // An EST is a flight-plan message and not for this entry.
    let accepted = rig.admit_with(true, |n| message(Kind::Est, n));
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::UnexpectedKind));
    assert_eq!(result.reply, None);
}

// REQ: OA-A7-011
#[test]
fn an_rti_opens_a_radar_handoff_and_the_origins_rta_retracts_it_and_clears_the_mark() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, rti);
    let rti_number = rig.last;
    let result = rig.apply(&accepted, 0);
    assert!(result.applied, "{:?}", result.refusal);
    assert!(result.flight_operation);
    assert_eq!(
        result.reply, None,
        "an RTI is answered by the controller's RLA"
    );
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    assert!(rig.begun(0));
    assert_eq!(rig.open_handoff(0), Some(TARGET_UNIT));
    let rti_id = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number: rti_number,
    };
    let accepted = rig.admit_with(true, |n| retract(rti_id, n));
    let result = rig.apply(&accepted, 0);
    assert!(result.applied, "{:?}", result.refusal);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 0);
    assert!(!rig.begun(0), "a retracted handoff is no transfer");
    assert_eq!(rig.open_handoff(0), None);
    assert_eq!(rig.owner(0), ORIGIN_UNIT);
}

// REQ: OA-A7-011
#[test]
fn the_table_holds_64_open_transfers_and_refuses_the_65th_and_frees_a_row_when_one_is_taken() {
    assert_eq!(MAX_NAM_TRANSFERS, 64);
    let mut rig = Rig::new(MAX_NAM_TRANSFERS + 2);
    let held = u64::try_from(MAX_NAM_TRANSFERS).expect("small");
    for index in 0..=held {
        rig.file(index);
    }
    for index in 0..held {
        let accepted = rig.admit_with(true, |n| toc(FIRST, n));
        let result = rig.apply(&accepted, index);
        assert!(result.applied, "{index}: {:?}", result.refusal);
    }
    assert_eq!(nam_flight_transfer_count(&rig.runtime), MAX_NAM_TRANSFERS);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    let result = rig.apply(&accepted, held);
    assert_eq!(result.refusal, Some(NamHandoffError::TableFull));
    assert_eq!(lrm_code(&result.reply.expect("answered")), 62);
    assert_eq!(rig.open_handoff(held), None);
    assert!(!rig.begun(held));
    // One AOC frees a row, and the refused flight can then be offered.
    let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
    assert!(rig.apply(&accepted, 0).applied);
    assert_eq!(
        nam_flight_transfer_count(&rig.runtime),
        MAX_NAM_TRANSFERS - 1
    );
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&accepted, held).applied);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), MAX_NAM_TRANSFERS);
}

// REQ: OA-A7-011
#[test]
fn the_open_transfers_are_copied_at_a_checkpoint_and_the_copy_is_its_own() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&accepted, 0).applied);
    let mut copy = checkpoint_clone(&rig.runtime).expect("checkpoint");
    assert_eq!(nam_flight_transfer_count(&copy), 1);
    assert_eq!(copy.plans, rig.runtime.plans);
    // The AOC applied to the copy frees its row and leaves the original's.
    let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
    let at = rig.tick();
    let on_copy = nam_handoff_apply(
        &mut copy,
        &mut rig.flights,
        &accepted,
        NamHandoffRequest {
            context: Rig::at(0, at),
            map: map(),
        },
    );
    assert!(on_copy.applied, "{:?}", on_copy.refusal);
    assert_eq!(nam_flight_transfer_count(&copy), 0);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
}

const OUR_UNIT: [u8; 8] = *b"CZWG1A00";
const PEER_UNIT: [u8; 8] = *b"KZMP4200";

/// The mapping of a transfer this centre starts: its own unit is the origin.
fn our_map() -> NamHandoffMap {
    NamHandoffMap {
        expected_destination_sector: None,
        origin_unit: OUR_UNIT,
        destination_unit: PEER_UNIT,
        rla_route: None,
    }
}

// REQ: OA-A7-011
#[test]
fn a_toc_we_send_completes_on_the_peers_aoc() {
    let mut rig = Rig::new(4);
    rig.file_owned(0, OUR_UNIT);
    let first = model::MsgId {
        sender: LOCAL,
        receiver: PEER,
        number: 801,
    };
    let accepted = rig.admit_with(false, |n| toc_sent(first, n));
    let result = rig.apply_with(&accepted, 0, our_map());
    assert!(result.applied, "{:?}", result.refusal);
    assert_eq!(result.reply, None, "the peer answers a message we sent");
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    assert_eq!(rig.open_handoff(0), Some(PEER_UNIT));
    assert_eq!(rig.owner(0), OUR_UNIT);
    // The peer's AOC arrives on the session and takes the flight.
    let accepted = rig.admit_with(true, |n| aoc_between(first, n, PEER, LOCAL));
    let result = rig.apply_with(&accepted, 0, our_map());
    assert!(result.applied, "{:?}", result.refusal);
    assert_eq!(result.reply.expect("answered").header.kind, Kind::Lam);
    assert_eq!(rig.owner(0), PEER_UNIT);
    assert_eq!(rig.open_handoff(0), None);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 0);
}

// REQ: OA-A7-011
#[test]
fn a_toc_the_peer_sends_completes_on_our_aoc() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, |n| toc(FIRST, n));
    assert!(rig.apply(&accepted, 0).applied);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
    let result = rig.apply(&accepted, 0);
    assert!(result.applied, "{:?}", result.refusal);
    assert_eq!(rig.owner(0), TARGET_UNIT);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 0);
    // Our sent message moved no inbound cursor: the peer's next message is in order.
    assert!(rig.send_flight(Kind::Est, 0).applied);
}

// REQ: OA-A7-011
#[test]
fn a_message_that_is_not_ours_to_send_or_a_session_that_is_down_is_refused_as_sent() {
    let rig = Rig::new(4);
    let from_peer = frame(&encode(&toc(FIRST, 1)).expect("encodes")).expect("frames");
    assert_eq!(
        nam_session_ingress_sent(&rig.inbound, &from_peer).err(),
        Some(NamHandoffError::WrongPeer)
    );
    let ours = frame(&encode(&aoc(FIRST, 1)).expect("encodes")).expect("frames");
    let down = nam_session_ingress_new(session::default_config(LOCAL, PEER));
    assert_eq!(
        nam_session_ingress_sent(&down, &ours).err(),
        Some(NamHandoffError::SessionNotAdmitted)
    );
    assert!(nam_session_ingress_sent(&rig.inbound, &ours).is_ok());
}

// REQ: OA-A7-011
#[test]
fn an_rla_we_send_for_the_peers_rti_is_applied_and_leaves_the_handoff_open() {
    let mut rig = Rig::new(4);
    rig.file(0);
    let accepted = rig.admit_with(true, rti);
    let rti_number = rig.last;
    assert!(rig.apply(&accepted, 0).applied);
    let rti_id = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number: rti_number,
    };
    let accepted = rig.admit_with(false, |n| {
        let mut rla = parse(b"(RLAKZBW/CZUL202CZUL/KZBW445-KBTV1A)").expect("RLA fixture parses");
        rla.header.id = model::MsgId {
            sender: LOCAL,
            receiver: PEER,
            number: n,
        };
        rla.header.reference = Some(rti_id);
        rla
    });
    let route = crate::nam_handoff::RlaRoute {
        facility: *b"KBTV",
        sector: Some(*b"1A"),
        unit: TARGET_UNIT,
    };
    let mut routed = map();
    routed.rla_route = Some(route);
    let result = rig.apply_with(&accepted, 0, routed);
    assert!(result.applied, "{:?}", result.refusal);
    assert!(result.flight_operation, "an RLA is the update of the offer");
    assert_eq!(result.reply, None);
    assert_eq!(nam_flight_transfer_count(&rig.runtime), 1);
    assert_eq!(rig.open_handoff(0), Some(TARGET_UNIT));
    // Without the mapping the RLA is refused and changes nothing.
    let accepted = rig.admit_with(false, |n| {
        let mut rla = parse(b"(RLAKZBW/CZUL202CZUL/KZBW445-KBTV1A)").expect("RLA fixture parses");
        rla.header.id = model::MsgId {
            sender: LOCAL,
            receiver: PEER,
            number: n,
        };
        rla.header.reference = Some(rti_id);
        rla
    });
    let report = crate::flight::flight_driver_report(&rig.flights);
    let result = rig.apply(&accepted, 0);
    assert_eq!(result.refusal, Some(NamHandoffError::MissingRoutingMap));
    assert_eq!(crate::flight::flight_driver_report(&rig.flights), report);
}

// REQ: OA-A7-011
#[test]
fn two_hundred_completed_transfers_in_either_direction_never_fill_the_table() {
    let mut rig = Rig::new(8);
    for round in 0..200u64 {
        // The plans are filed and taken one at a time, a few slots reused as plans are cancelled.
        let index = round % 4;
        if round < 4 {
            rig.file_owned(
                index,
                if round % 2 == 0 {
                    ORIGIN_UNIT
                } else {
                    OUR_UNIT
                },
            );
        }
        let ours = rig.owner(index) == OUR_UNIT;
        if ours {
            let first = model::MsgId {
                sender: LOCAL,
                receiver: PEER,
                number: 801,
            };
            let accepted = rig.admit_with(false, |n| toc_sent(first, n));
            assert!(
                rig.apply_with(&accepted, index, our_map()).applied,
                "{round}"
            );
            let accepted = rig.admit_with(true, |n| aoc_between(first, n, PEER, LOCAL));
            assert!(
                rig.apply_with(&accepted, index, our_map()).applied,
                "{round}"
            );
            assert_eq!(rig.owner(index), PEER_UNIT);
        } else {
            let accepted = rig.admit_with(true, |n| toc(FIRST, n));
            assert!(rig.apply(&accepted, index).applied, "{round}");
            let accepted = rig.admit_with(false, |n| aoc(FIRST, n));
            assert!(rig.apply(&accepted, index).applied, "{round}");
            assert_eq!(rig.owner(index), TARGET_UNIT);
        }
        assert_eq!(nam_flight_transfer_count(&rig.runtime), 0, "{round}");
        assert_eq!(rig.open_handoff(index), None);
        // The next round for this flight goes the other way from where it now is.
        if rig.owner(index) == PEER_UNIT {
            rig.seed_owner(index, OUR_UNIT);
        } else {
            rig.seed_owner(index, PEER_UNIT);
        }
    }
}
