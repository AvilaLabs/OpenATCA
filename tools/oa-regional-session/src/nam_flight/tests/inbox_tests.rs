//! MIS (OA-NAM-042): a free-text notice needs no plan, is held in a bounded list whose overwrites
//! are counted, answers with an LAM, and moves no flight, route or plan.

use super::*;
use crate::nam_flight::{
    nam_flight_notices, nam_flight_notices_overwritten, MisAddressee, MAX_MIS_HELD,
};

struct Rig {
    runtime: NamFlightRuntime,
    flights: FlightDriver,
    routes: RouteStore,
    ingress: NamSessionIngress,
    model: Model,
    next: u16,
}

impl Rig {
    fn new() -> Self {
        Self {
            runtime: nam_flight_runtime_new(4).expect("bounded NAM plans"),
            flights: flight_driver_new(FlightDriverConfig {
                flight_capacity: 4,
                refusal_log_capacity: 8,
                conflict_log_capacity: 8,
            })
            .expect("bounded flight driver"),
            routes: route::route_store_new([0; 32]),
            ingress: active_ingress(),
            model: model_fixture(),
            next: 1,
        }
    }

    fn send_message(&mut self, mut message: Message, context: NamFlightContext) -> NamFlightResult {
        message.header.id.number = self.next;
        self.next += 1;
        let bytes = frame(&encode(&message).expect("encodes")).expect("frames");
        let (session, applied) = nam_flight_receive(
            &mut self.runtime,
            &mut self.flights,
            &mut self.routes,
            &mut self.ingress,
            &bytes,
            u64::from(message.header.id.number) + 2,
            context,
            &self.model,
            &[],
            Profile::Core,
        )
        .expect("normal NAM ingress path");
        assert!(session.accepted.is_some());
        applied.expect("session token reaches flight application")
    }

    fn send_mis(&mut self, text: &str) -> NamFlightResult {
        let at = i64::from(self.next);
        self.send_mis_at(text, at)
    }

    fn send_mis_at(&mut self, text: &str, source_ms: i64) -> NamFlightResult {
        let message = mis(text);
        self.send_message(message, context(source_ms, 100 + self.next))
    }
}

fn mis(text: &str) -> Message {
    let mut message = parse(b"(MISKZMP/CZWG876-DAL1311-RMK/DAL1311 ABLE 350 AT 1322Z)")
        .expect("MIS fixture parses");
    message.header.id = model::MsgId {
        sender: PEER,
        receiver: LOCAL,
        number: 1,
    };
    message.f18 = Some(model::Field18::Items(vec![model::Indicator {
        name: "RMK".into(),
        text: text.into(),
    }]));
    message
}

// REQ: OA-NAM-042
#[test]
fn a_mis_is_held_with_its_sender_number_time_addressee_and_text_and_answers_with_an_lam() {
    let mut rig = Rig::new();
    let result = rig.send_mis_at("DAL1311 ABLE 350 AT 1322Z", 7_000);
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(result.reply.header.kind, Kind::Lam);
    assert_eq!(result.reply.header.reference.map(|id| id.number), Some(1));
    let held = nam_flight_notices(&rig.runtime);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].sender, *b"KZMP");
    assert_eq!(held[0].number, 1);
    assert_eq!(held[0].received_ms, 7_000);
    assert_eq!(held[0].addressee, MisAddressee::Flight("DAL1311".into()));
    assert_eq!(held[0].text, "DAL1311 ABLE 350 AT 1322Z");
    assert_eq!(nam_flight_notices_overwritten(&rig.runtime), 0);
}

// REQ: OA-NAM-042
#[test]
fn a_mis_to_a_functional_position_is_held_as_one_and_joins_no_flight() {
    let mut rig = Rig::new();
    let result = rig.send_message(
        parse(b"(MISCZQM/KZBW999-/S1-RMK/COMBINING SECTOR 21 INTO 22 AT 1415Z)")
            .map(|mut message| {
                message.header.id.sender = PEER;
                message.header.id.receiver = LOCAL;
                message
            })
            .expect("functional MIS parses"),
        context(5, 105),
    );
    assert!(result.applied, "{:?}", result.rejection);
    let held = nam_flight_notices(&rig.runtime);
    assert_eq!(held[0].addressee, MisAddressee::Functional("S1".into()));
    assert_eq!(held[0].text, "COMBINING SECTOR 21 INTO 22 AT 1415Z");
}

// REQ: OA-NAM-042
#[test]
fn a_mis_moves_no_plan_route_flight_or_estimate_even_for_a_callsign_that_is_held() {
    let mut rig = Rig::new();
    let fpl = {
        let mut fpl = message(Kind::Fpl, 1);
        fpl.f07 = Some(model::Field07 {
            ident: model::Ident::Acid("DAL1311".into()),
            ssr: None,
        });
        fpl
    };
    assert!(rig.send_message(fpl, context(1, 101)).applied);
    let plans = rig.runtime.plans.clone();
    let revisions = rig.routes.revisions.len();
    let flights = flight_driver_len(&rig.flights);
    let report = crate::flight::flight_driver_report(&rig.flights);
    assert!(rig.send_mis("DAL1311 ABLE 350 AT 1322Z").applied);
    assert_eq!(rig.runtime.plans, plans);
    assert_eq!(rig.routes.revisions.len(), revisions);
    assert_eq!(flight_driver_len(&rig.flights), flights);
    assert_eq!(crate::flight::flight_driver_report(&rig.flights), report);
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 0);
    // A flight message after the MIS is still in order.
    assert!(
        rig.send_message(message(Kind::Est, 3), context(3, 103))
            .applied
    );
}

// REQ: OA-NAM-042
#[test]
fn the_newest_32_are_held_and_each_one_dropped_for_a_newer_is_counted() {
    assert_eq!(MAX_MIS_HELD, 32);
    let mut rig = Rig::new();
    for index in 0..MAX_MIS_HELD {
        assert!(rig.send_mis(&format!("NOTE {index}")).applied);
    }
    assert_eq!(nam_flight_notices(&rig.runtime).len(), MAX_MIS_HELD);
    assert_eq!(nam_flight_notices_overwritten(&rig.runtime), 0);
    assert_eq!(nam_flight_notices(&rig.runtime)[0].text, "NOTE 0");
    // The 33rd takes the room of the first; the 34th that of the second.
    assert!(rig.send_mis("NOTE 32").applied);
    assert_eq!(nam_flight_notices_overwritten(&rig.runtime), 1);
    assert!(rig.send_mis("NOTE 33").applied);
    assert_eq!(nam_flight_notices_overwritten(&rig.runtime), 2);
    let held = nam_flight_notices(&rig.runtime);
    assert_eq!(held.len(), MAX_MIS_HELD);
    assert_eq!(held[0].text, "NOTE 2");
    assert_eq!(held[MAX_MIS_HELD - 1].text, "NOTE 33");
}

// REQ: OA-NAM-042
#[test]
fn a_mis_with_no_text_or_a_bad_capture_context_is_refused_and_holds_nothing() {
    let mut rig = Rig::new();
    // A MIS with no Field 18, or none with an RMK item, has no text to hold. It is not one the
    // codec can encode, so the reading of it is tested on the value.
    let mut empty = mis("x");
    empty.f18 = None;
    assert_eq!(crate::nam_flight::MisNotice::from_message(&empty, 0), None);
    empty.f18 = Some(model::Field18::Items(vec![model::Indicator {
        name: "DOF".into(),
        text: "261215".into(),
    }]));
    assert_eq!(crate::nam_flight::MisNotice::from_message(&empty, 0), None);
    // Receipt time that is not the source time, a negative time, and a response number past 999.
    let mut skewed = context(2, 102);
    skewed.receipt_ns += 1;
    let mut negative = context(3, 103);
    negative.source_ns = -1;
    negative.receipt_ns = -1;
    let over = context(4, 1_000);
    for bad in [skewed, negative, over] {
        let result = rig.send_message(mis("NOTE"), bad);
        assert!(!result.applied);
        assert_eq!(
            result.rejection,
            Some(NamFlightReject::MissingOrInvalidContext)
        );
    }
    // The edge of what is allowed is allowed.
    assert!(rig.send_message(mis("NOTE"), context(0, 999)).applied);
    assert_eq!(nam_flight_notices(&rig.runtime).len(), 1);
}

// REQ: OA-NAM-042
#[test]
fn the_notices_and_their_count_are_copied_at_a_checkpoint() {
    let mut rig = Rig::new();
    for index in 0..=MAX_MIS_HELD {
        assert!(rig.send_mis(&format!("NOTE {index}")).applied);
    }
    let copy = checkpoint_clone(&rig.runtime).expect("checkpoint");
    assert_eq!(nam_flight_notices(&copy), nam_flight_notices(&rig.runtime));
    assert_eq!(nam_flight_notices_overwritten(&copy), 1);
}
