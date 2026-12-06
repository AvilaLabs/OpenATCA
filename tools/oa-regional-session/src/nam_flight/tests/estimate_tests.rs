//! The boundary estimate of EST and ABI (OA-NAM-040): what is kept, what replaces it, what ends
//! it, what is refused, and that no flight, route or plan state moves.

use super::*;
use crate::nam_flight::estimate::MAX_POINT_TEXT;

const GUFI_KEY: fn() -> FlightKey = || context(1, 100).key;
const PLAN: [u8; 12] = *b"PLAN00000001";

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

    /// The next message of `kind`, the next number, at source time `next` ms.
    fn send(&mut self, kind: Kind) -> NamFlightResult {
        let number = self.next;
        self.next += 1;
        receive(
            &mut self.runtime,
            &mut self.flights,
            &mut self.routes,
            &mut self.ingress,
            kind,
            number,
            context(i64::from(number), 100 + number),
            &self.model,
        )
    }

    fn estimate(&self) -> Option<BoundaryEstimate> {
        nam_flight_estimate(&self.runtime, GUFI_KEY(), PLAN)
    }
}

fn point_text(estimate: &BoundaryEstimate) -> &str {
    estimate.point_text()
}

// REQ: OA-NAM-040
#[test]
fn an_est_is_kept_with_its_exact_data_and_changes_no_flight_route_or_plan() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    let plans = rig.runtime.plans.clone();
    let report = crate::flight::flight_driver_report(&rig.flights);
    let revisions = rig.routes.revisions.len();
    assert_eq!(rig.estimate(), None, "none before the first");

    let result = rig.send(Kind::Est);
    assert!(result.applied);
    assert_eq!(result.rejection, None);
    assert_eq!(result.reply.header.kind, Kind::Lam);
    assert_eq!(result.reply.header.reference.map(|id| id.number), Some(2));
    let kept = rig.estimate().expect("the estimate is kept");
    assert_eq!(point_text(&kept), "HML");
    assert_eq!(
        kept.time,
        Hhmm {
            hour: 20,
            minute: 42
        }
    );
    assert_eq!(
        kept.cleared,
        model::Cleared::Level(model::Level::FlightLevel(350))
    );
    assert_eq!(kept.crossing, None);
    assert_eq!((kept.kind, kept.number), (Kind::Est, 2));
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 1);
    // Nothing else moved.
    assert_eq!(rig.runtime.plans, plans);
    assert_eq!(crate::flight::flight_driver_report(&rig.flights), report);
    assert_eq!(rig.routes.revisions.len(), revisions);
}

// REQ: OA-NAM-040
#[test]
fn a_later_est_or_abi_replaces_the_estimate_of_the_plan() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    assert!(rig.send(Kind::Est).applied);
    assert!(rig.send(Kind::Abi).applied);
    let kept = rig.estimate().expect("the estimate is kept");
    assert_eq!(point_text(&kept), "41N040W");
    assert_eq!(kept.time, Hhmm { hour: 7, minute: 0 });
    assert_eq!(
        kept.cleared,
        model::Cleared::Level(model::Level::FlightLevel(330))
    );
    assert_eq!((kept.kind, kept.number), (Kind::Abi, 3));
    assert_eq!(
        nam_flight_estimate_count(&rig.runtime),
        1,
        "replaced, not added"
    );
    assert!(rig.send(Kind::Est).applied);
    assert_eq!(
        rig.estimate().map(|e| (e.kind, e.number)),
        Some((Kind::Est, 4))
    );
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 1);
}

// REQ: OA-NAM-040
#[test]
fn an_estimate_for_an_unknown_or_cancelled_plan_is_refused_and_a_cancel_ends_it() {
    let mut rig = Rig::new();
    // No plan yet.
    let none = rig.send(Kind::Est);
    assert!(!none.applied);
    assert_eq!(none.rejection, Some(NamFlightReject::UnknownPlan));
    assert_eq!(none.reply.header.kind, Kind::Lrm);
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 0);
    assert!(rig.send(Kind::Fpl).applied);
    assert!(rig.send(Kind::Abi).applied);
    assert!(rig.estimate().is_some());
    // A cancel takes the estimate with the plan, and a later one is refused.
    assert!(rig.send(Kind::Cnl).applied);
    assert_eq!(rig.estimate(), None);
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 0);
    let late = rig.send(Kind::Est);
    assert!(!late.applied);
    assert_eq!(late.rejection, Some(NamFlightReject::CancelledPlan));
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 0);
}

// REQ: OA-NAM-040
#[test]
fn an_estimate_without_a_field_14_or_with_a_point_too_long_is_refused_and_one_that_fits_is_kept() {
    let base = message(Kind::Est, 2);
    let mut fits = base.clone();
    fits.f14.as_mut().expect("EST Field 14").point = "A".repeat(MAX_POINT_TEXT);
    let kept = BoundaryEstimate::from_message(&fits).expect("a point of the limit fits");
    assert_eq!(kept.point_text(), "A".repeat(MAX_POINT_TEXT));
    let mut long = base.clone();
    long.f14.as_mut().expect("EST Field 14").point = "A".repeat(MAX_POINT_TEXT + 1);
    assert_eq!(BoundaryEstimate::from_message(&long), None);
    let mut empty = base.clone();
    empty.f14.as_mut().expect("EST Field 14").point = String::new();
    assert_eq!(BoundaryEstimate::from_message(&empty), None);
    let mut missing = base;
    missing.f14 = None;
    assert_eq!(BoundaryEstimate::from_message(&missing), None);
    assert_eq!(
        BoundaryEstimate::from_message(&message(Kind::Est, 2))
            .expect("the fixture")
            .point_text(),
        "HML"
    );
}

// REQ: OA-NAM-040
#[test]
fn an_est_out_of_order_is_refused_and_leaves_the_estimate_as_it_was() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    assert!(rig.send(Kind::Abi).applied);
    let before = rig.estimate();
    // The same number again is a duplicate to the session and is not applied.
    let number = rig.next - 1;
    let bytes = frame(
        &encode(&{
            let mut again = message(Kind::Est, number);
            again.header.id.number = number;
            again
        })
        .expect("encodes"),
    )
    .expect("frames");
    let (_, applied) = nam_flight_receive(
        &mut rig.runtime,
        &mut rig.flights,
        &mut rig.routes,
        &mut rig.ingress,
        &bytes,
        50,
        context(9, 200),
        &rig.model,
        &[],
        Profile::Core,
    )
    .expect("normal NAM ingress path");
    assert!(applied.is_none_or(|result| !result.applied));
    assert_eq!(rig.estimate(), before);
}

// REQ: OA-NAM-040
#[test]
fn the_same_messages_give_the_same_estimate_replies_and_checkpoint() {
    let run = || {
        let mut rig = Rig::new();
        let mut replies = Vec::new();
        for kind in [Kind::Fpl, Kind::Est, Kind::Abi, Kind::Est] {
            let result = rig.send(kind);
            replies.push(encode(&result.reply).expect("reply encodes"));
        }
        let copy = checkpoint_clone(&rig.runtime).expect("checkpoint");
        assert_eq!(
            nam_flight_estimate(&copy, GUFI_KEY(), PLAN),
            rig.estimate(),
            "the checkpoint holds the estimate"
        );
        assert_eq!(copy.estimates, rig.runtime.estimates);
        (replies, rig.estimate(), rig.runtime.plans.clone())
    };
    assert_eq!(run(), run());
    // And the plan table is what it is with no estimate at all.
    let mut bare = Rig::new();
    bare.send(Kind::Fpl);
    assert_eq!(run().2, bare.runtime.plans);
}
