//! CPL and MOD (OA-NAM-041): a CPL files a plan as an FPL does or amends the plan it names, a MOD
//! amends as a CHG does, the route goes through the one Item 15 pipeline, and a refusal changes
//! nothing.

use super::*;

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

    fn send(&mut self, kind: Kind) -> NamFlightResult {
        let message = message(kind, self.next);
        self.send_message(message)
    }

    fn send_message(&mut self, message: Message) -> NamFlightResult {
        let number = self.next;
        self.send_message_at(message, i64::from(number))
    }

    /// `message` received at `source_ms`, which is also its receipt time.
    fn send_message_at(&mut self, mut message: Message, source_ms: i64) -> NamFlightResult {
        let number = self.next;
        self.next += 1;
        message.header.id.number = number;
        let bytes = frame(&encode(&message).expect("encodes")).expect("frames");
        let (session, applied) = nam_flight_receive(
            &mut self.runtime,
            &mut self.flights,
            &mut self.routes,
            &mut self.ingress,
            &bytes,
            u64::from(number) + 2,
            context(source_ms, 100 + number),
            &self.model,
            &[],
            Profile::Core,
        )
        .expect("normal NAM ingress path");
        assert!(session.accepted.is_some());
        applied.expect("session token reaches flight application")
    }

    /// The route label `index` of revision `revision`, as text.
    fn label(&self, revision: usize, index: usize) -> Option<String> {
        let label = self
            .routes
            .revisions
            .get(revision)?
            .converted
            .ident
            .get(index)?;
        Some(String::from_utf8_lossy(label.bytes.get(..4)?).into_owned())
    }

    /// The boundary estimate held for the plan the fixtures use.
    fn estimate(&self) -> Option<crate::nam_flight::BoundaryEstimate> {
        let context = context(1, 100);
        nam_flight_estimate(&self.runtime, context.key, context.plan_id)
    }

    fn unchanged_since(&self, plans: &[FiledPlan], revisions: usize, flights: usize) -> bool {
        self.runtime.plans == plans
            && self.routes.revisions.len() == revisions
            && flight_driver_len(&self.flights) == flights
    }
}

fn with_route(mut message: Message, route: &[&str]) -> Message {
    let route: Vec<String> = route.iter().map(|fix| (*fix).into()).collect();
    match message.header.kind {
        Kind::Cpl => message.f15.as_mut().expect("CPL Field 15").route = route,
        _ => {
            message
                .f22
                .iter_mut()
                .find_map(|amendment| match &mut amendment.data {
                    AmendData::F15(field) => Some(field),
                    _ => None,
                })
                .expect("MOD Field 15")
                .route = route
        }
    }
    message
}

fn lrm_code(result: &NamFlightResult) -> u8 {
    let text = match result.reply.f18.as_ref() {
        Some(model::Field18::Items(items)) => items.first().map(|item| item.text.as_str()),
        _ => None,
    }
    .expect("an LRM carries its RMK");
    oa_nam::field::parse_lrm_text(text)
        .expect("stable LRM text")
        .code
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_files_a_plan_as_an_fpl_does() {
    let mut rig = Rig::new();
    let result = rig.send(Kind::Cpl);
    assert!(result.applied);
    assert_eq!(result.rejection, None);
    assert_eq!(result.reply.header.kind, Kind::Lam);
    assert_eq!(result.reply.header.reference.map(|id| id.number), Some(1));
    assert_eq!(flight_driver_len(&rig.flights), 1);
    assert_eq!(rig.runtime.plans.len(), 1);
    let plan = &rig.runtime.plans[0];
    assert_eq!(plan.departure_airport, *b"KAAA");
    assert_eq!(plan.destination_airport, *b"KBBB");
    assert_eq!(plan.departure_time, None, "a CPL has no departure time");
    assert!(!plan.cancelled);
    assert_eq!(rig.routes.revisions.len(), 1);
    assert_eq!(rig.routes.revisions[0].converted.len, 2);
    assert_eq!(rig.label(0, 1).as_deref(), Some("FIXB"));
    // The same route filed by an FPL converts to the same labels.
    let mut fpl = Rig::new();
    assert!(fpl.send(Kind::Fpl).applied);
    assert_eq!(fpl.label(0, 0), rig.label(0, 0));
    assert_eq!(fpl.label(0, 1), rig.label(0, 1));
    assert_eq!(
        fpl.routes.revisions[0].converted.len,
        rig.routes.revisions[0].converted.len
    );
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_for_a_held_plan_replaces_its_route_and_keeps_one_plan() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let again = with_route(message(Kind::Cpl, 2), &["FIXA", "FIXC"]);
    let result = rig.send_message(again);
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(rig.runtime.plans.len(), 1, "one plan, not two");
    assert_eq!(flight_driver_len(&rig.flights), 1);
    assert_eq!(rig.routes.revisions.len(), 2);
    assert_eq!(rig.label(0, 1).as_deref(), Some("FIXB"), "history kept");
    assert_eq!(rig.label(1, 1).as_deref(), Some("FIXC"));
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_after_a_cancel_is_treated_as_the_fpl_after_it_would_be() {
    let run = |refile: Kind| {
        let mut rig = Rig::new();
        assert!(rig.send(Kind::Fpl).applied);
        assert!(rig.send(Kind::Cnl).applied);
        let result = rig.send(refile);
        (result.applied, result.rejection, rig.runtime.plans.len())
    };
    assert_eq!(run(Kind::Cpl), run(Kind::Fpl));
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_naming_other_airports_than_the_held_plan_is_refused_and_changes_nothing() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let plans = rig.runtime.plans.clone();
    // Each airport has its own refusal and its own Table A-1 code: 18 INVALID DEPARTURE
    // AERODROME (Field 13) and 19 INVALID DESTINATION AERODROME (Field 16); the departure is
    // checked first.
    for (departure, destination, field, code) in [
        (*b"KCCC", *b"KBBB", MismatchField::Departure, 18),
        (*b"KAAA", *b"KCCC", MismatchField::Destination, 19),
        (*b"KCCC", *b"KDDD", MismatchField::Departure, 18),
    ] {
        let mut other = message(Kind::Cpl, 2);
        other.f13.as_mut().expect("Field 13").aerodrome = Aerodrome(departure);
        other.f16.as_mut().expect("Field 16").aerodrome = Aerodrome(destination);
        let result = rig.send_message(other);
        assert!(!result.applied);
        assert_eq!(
            result.rejection,
            Some(NamFlightReject::AirportMismatch(field))
        );
        assert_eq!(result.reply.header.kind, Kind::Lrm);
        assert_eq!(lrm_code(&result), code);
        assert!(rig.unchanged_since(&plans, 1, 1));
    }
}

// REQ: OA-NAM-041
#[test]
fn a_mod_amends_the_route_of_the_held_plan() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let result = rig.send(Kind::Mod);
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(result.reply.header.kind, Kind::Lam);
    assert_eq!(rig.runtime.plans.len(), 1);
    assert_eq!(rig.routes.revisions.len(), 2);
    assert_eq!(rig.label(1, 1).as_deref(), Some("FIXC"));
    assert_eq!(rig.runtime.plans[0].departure_airport, *b"KAAA");
}

// REQ: OA-NAM-041
#[test]
fn a_mod_without_item_15_changes_no_route() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let mut callsign = parse(b"(MODKZMP/CZWG776KZMP/CZWG603-N12345-KAAA-KBBB-07/AAL73)")
        .expect("MOD of the callsign parses");
    callsign.header.id = message(Kind::Mod, 1).header.id;
    let result = rig.send_message(callsign);
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(rig.routes.revisions.len(), 1, "no new revision");
}

// REQ: OA-NAM-041
#[test]
fn a_mod_for_an_unknown_or_cancelled_plan_or_other_airports_is_refused_and_changes_nothing() {
    let mut rig = Rig::new();
    let none = rig.send(Kind::Mod);
    assert!(!none.applied);
    assert_eq!(none.rejection, Some(NamFlightReject::UnknownPlan));
    assert_eq!(none.reply.header.kind, Kind::Lrm);
    assert_eq!(rig.routes.revisions.len(), 0);
    assert_eq!(flight_driver_len(&rig.flights), 0);
    assert!(rig.send(Kind::Fpl).applied);
    let plans = rig.runtime.plans.clone();
    let mut other = message(Kind::Mod, 3);
    other.f16.as_mut().expect("Field 16").aerodrome = Aerodrome(*b"KCCC");
    let wrong = rig.send_message(other);
    assert_eq!(
        wrong.rejection,
        Some(NamFlightReject::AirportMismatch(MismatchField::Destination))
    );
    let mut other = message(Kind::Mod, 4);
    other.f13.as_mut().expect("Field 13").aerodrome = Aerodrome(*b"KCCC");
    let wrong = rig.send_message(other);
    assert_eq!(
        wrong.rejection,
        Some(NamFlightReject::AirportMismatch(MismatchField::Departure))
    );
    assert!(rig.unchanged_since(&plans, 1, 1));
    assert!(rig.send(Kind::Cnl).applied);
    let late = rig.send(Kind::Mod);
    assert!(!late.applied);
    assert_eq!(late.rejection, Some(NamFlightReject::CancelledPlan));
}

// REQ: OA-NAM-041
#[test]
fn a_route_that_does_not_resolve_is_refused_with_the_item_15_lrm_and_changes_nothing() {
    let mut rig = Rig::new();
    let bad = with_route(message(Kind::Cpl, 1), &["FIXA", "MISSING"]);
    let result = rig.send_message(bad);
    assert!(!result.applied);
    assert_eq!(
        result.rejection,
        Some(NamFlightReject::Route(Item15Reject::UnknownPoint))
    );
    assert_eq!(
        lrm_code(&result),
        Item15Reject::UnknownPoint.lrm(Profile::Core, Kind::Cpl).0
    );
    assert_eq!(rig.runtime.plans.len(), 0);
    assert_eq!(rig.routes.revisions.len(), 0);
    assert_eq!(flight_driver_len(&rig.flights), 0);
    assert!(rig.send(Kind::Fpl).applied);
    let plans = rig.runtime.plans.clone();
    let bad = with_route(message(Kind::Mod, 1), &["FIXA", "MISSING"]);
    let result = rig.send_message(bad);
    assert!(!result.applied);
    assert_eq!(
        lrm_code(&result),
        Item15Reject::UnknownPoint.lrm(Profile::Core, Kind::Mod).0
    );
    assert_eq!(rig.runtime.plans, plans);
    assert_eq!(rig.routes.revisions.len(), 1, "the filed route stays");
    // A CPL for the held plan with a bad route refuses too and keeps the filed route.
    let bad = with_route(message(Kind::Cpl, 1), &["FIXA", "MISSING"]);
    assert!(!rig.send_message(bad).applied);
    assert_eq!(rig.routes.revisions.len(), 1);
    assert_eq!(rig.runtime.plans, plans);
}

// REQ: OA-NAM-041
#[test]
fn the_same_cpl_and_mod_messages_give_the_same_replies_plans_and_routes() {
    let run = || {
        let mut rig = Rig::new();
        let mut replies = Vec::new();
        for kind in [Kind::Cpl, Kind::Mod, Kind::Cnl] {
            let result = rig.send(kind);
            replies.push(encode(&result.reply).expect("reply encodes"));
        }
        let hashes: Vec<[u8; 32]> = rig
            .routes
            .revisions
            .iter()
            .map(|revision| revision.text_sha256)
            .collect();
        (replies, rig.runtime.plans.clone(), hashes)
    };
    assert_eq!(run(), run());
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_or_mod_that_replaces_the_route_drops_the_held_estimate_and_another_mod_keeps_it() {
    let amend_callsign = || {
        let mut chg = parse(b"(MODKZMP/CZWG776KZMP/CZWG603-N12345-KAAA-KBBB-07/AAL73)")
            .expect("MOD of the callsign parses");
        chg.header.id = message(Kind::Mod, 1).header.id;
        chg
    };
    let held = |amendment: Message| {
        let mut rig = Rig::new();
        assert!(rig.send(Kind::Fpl).applied);
        assert!(rig.send(Kind::Est).applied);
        assert!(rig.estimate().is_some());
        let result = rig.send_message(amendment);
        assert!(result.applied, "{:?}", result.rejection);
        rig.estimate().is_some()
    };
    // A CPL for the live plan replaces its route through Field 15 with no Field 22.
    assert!(!held(message(Kind::Cpl, 1)));
    // So does a MOD of the route.
    assert!(!held(message(Kind::Mod, 1)));
    // A MOD of the callsign alone changes no route, so the estimate stays.
    assert!(held(amend_callsign()));
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_or_mod_without_field_13_or_16_cannot_be_encoded() {
    for kind in [Kind::Cpl, Kind::Mod] {
        let mut no_departure = message(kind, 1);
        no_departure.f13 = None;
        assert!(encode(&no_departure).is_err(), "{kind:?} without Field 13");
        let mut no_destination = message(kind, 1);
        no_destination.f16 = None;
        assert!(
            encode(&no_destination).is_err(),
            "{kind:?} without Field 16"
        );
    }
}

// REQ: OA-NAM-041
#[test]
fn a_cpl_reuses_a_cancelled_slot_only_after_the_history_watermark() {
    let run = |refile: Kind| {
        let mut rig = Rig::new();
        rig.routes.reclaim_current_by_key = true;
        assert!(rig.send_message_at(message(Kind::Fpl, 1), 1).applied);
        assert!(rig.send_message_at(message(Kind::Cnl, 1), 2).applied);
        // Inside the retention window the cancelled plan still holds its slot.
        let early = rig.send_message_at(message(refile, 1), 3);
        assert!(!early.applied);
        assert_eq!(early.rejection, Some(NamFlightReject::DuplicatePlan));
        assert_eq!(rig.runtime.plans.len(), 1);
        assert!(rig.runtime.plans[0].cancelled);
        // Past it the slot is reused: the same plan table length, now live.
        let late_ms = 2 + crate::route::CURRENT_ROUTE_HISTORY_RETENTION_MS + 1;
        let late = rig.send_message_at(message(refile, 1), late_ms);
        assert!(late.applied, "{:?}", late.rejection);
        assert_eq!(rig.runtime.plans.len(), 1);
        assert!(!rig.runtime.plans[0].cancelled);
        (
            late.applied,
            rig.runtime.plans.clone(),
            rig.routes.revisions.len(),
        )
    };
    let (_, cpl_plans, cpl_revisions) = run(Kind::Cpl);
    let (_, fpl_plans, fpl_revisions) = run(Kind::Fpl);
    assert_eq!(cpl_revisions, fpl_revisions);
    assert_eq!(
        cpl_plans[0].departure_airport,
        fpl_plans[0].departure_airport
    );
    assert_eq!(
        cpl_plans[0].departure_time, None,
        "a CPL has no departure time"
    );
}
