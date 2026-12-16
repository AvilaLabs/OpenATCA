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
        self.send_for(kind, context(i64::from(number), 100 + number))
    }

    /// The next message of `kind` for the plan `context` names.
    fn send_for(&mut self, kind: Kind, context: NamFlightContext) -> NamFlightResult {
        let message = message(kind, self.next);
        self.send_message(message, context)
    }

    /// `message`, given the next number, for the plan `context` names.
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

    /// An EST whose Field 14 is replaced.
    fn est_with(point: &str, time: Hhmm, cleared: model::Cleared) -> Message {
        let mut est = message(Kind::Est, 1);
        let field = est.f14.as_mut().expect("EST Field 14");
        field.point = point.into();
        field.time = time;
        field.cleared = cleared;
        field.crossing = None;
        est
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
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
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
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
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
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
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
    let kept = BoundaryEstimate::from_message(&fits, 0).expect("a point of the limit fits");
    assert_eq!(kept.point_text(), "A".repeat(MAX_POINT_TEXT));
    let mut long = base.clone();
    long.f14.as_mut().expect("EST Field 14").point = "A".repeat(MAX_POINT_TEXT + 1);
    assert_eq!(BoundaryEstimate::from_message(&long, 0), None);
    let mut empty = base.clone();
    empty.f14.as_mut().expect("EST Field 14").point = String::new();
    assert_eq!(BoundaryEstimate::from_message(&empty, 0), None);
    let mut missing = base;
    missing.f14 = None;
    assert_eq!(BoundaryEstimate::from_message(&missing, 0), None);
    assert_eq!(
        BoundaryEstimate::from_message(&message(Kind::Est, 2), 0)
            .expect("the fixture")
            .point_text(),
        "HML"
    );
}

// REQ: OA-NAM-040
#[test]
fn an_est_out_of_order_is_refused_and_leaves_the_estimate_as_it_was() {
    let mut rig = Rig::new();
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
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

fn other_plan(number: u16) -> NamFlightContext {
    capacity_context(1, i64::from(number), 100 + number)
}

fn other_key() -> FlightKey {
    capacity_context(1, 0, 0).key
}

fn other_plan_id() -> [u8; 12] {
    capacity_context(1, 0, 0).plan_id
}

fn hhmm(hour: u8, minute: u8) -> Hhmm {
    Hhmm { hour, minute }
}

// REQ: OA-NAM-040
#[test]
fn two_plans_keep_their_own_estimates_through_replace_and_cancel_of_one() {
    let mut rig = Rig::new();
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
    let n = rig.next;
    assert!(rig.send_for(Kind::Fpl, other_plan(n)).applied);
    let level = |n| model::Cleared::Level(model::Level::FlightLevel(n));
    let n = rig.next;
    let a = rig.send_message(
        Rig::est_with("AAA", hhmm(10, 1), level(310)),
        context(i64::from(n), 100 + n),
    );
    assert!(a.applied);
    let n = rig.next;
    let b = rig.send_message(Rig::est_with("BBB", hhmm(11, 2), level(330)), other_plan(n));
    assert!(b.applied);
    let b_est = || nam_flight_estimate(&rig.runtime, other_key(), other_plan_id());
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 2);
    assert_eq!(
        rig.estimate().map(|e| e.point_text().to_owned()),
        Some("AAA".into())
    );
    assert_eq!(
        b_est().map(|e| e.point_text().to_owned()),
        Some("BBB".into())
    );
    // An estimate for the first plan replaces only its own.
    let before_b = b_est();
    let n = rig.next;
    assert!(
        rig.send_message(
            Rig::est_with("CCC", hhmm(12, 3), level(350)),
            context(i64::from(n), 100 + n)
        )
        .applied
    );
    assert_eq!(
        rig.estimate().map(|e| e.point_text().to_owned()),
        Some("CCC".into())
    );
    assert_eq!(rig.estimate().map(|e| e.time), Some(hhmm(12, 3)));
    assert_eq!(
        nam_flight_estimate(&rig.runtime, other_key(), other_plan_id()),
        before_b
    );
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 2);
    // A cancel of the first plan takes only its estimate.
    assert!(rig.send(Kind::Cnl).applied);
    assert_eq!(rig.estimate(), None);
    assert_eq!(
        nam_flight_estimate(&rig.runtime, other_key(), other_plan_id()),
        before_b
    );
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 1);
    // The second plan's estimate is not reachable through the first plan's identity.
    assert_eq!(
        nam_flight_estimate(&rig.runtime, GUFI_KEY(), other_plan_id()),
        None
    );
    assert_eq!(nam_flight_estimate(&rig.runtime, other_key(), PLAN), None);
}

// REQ: OA-NAM-040
#[test]
fn a_block_level_and_a_crossing_are_kept_exactly_for_est_and_abi() {
    let mut rig = Rig::new();
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
    let mut est = Rig::est_with(
        "HML",
        hhmm(20, 42),
        model::Cleared::Block {
            flight_level: true,
            low: 300,
            high: 350,
        },
    );
    est.f14.as_mut().expect("EST Field 14").crossing =
        Some((model::Level::FlightLevel(310), model::Condition::AtOrAbove));
    let context = context(2, 102);
    assert!(rig.send_message(est, context).applied);
    let kept = rig.estimate().expect("kept");
    assert_eq!(
        kept.cleared,
        model::Cleared::Block {
            flight_level: true,
            low: 300,
            high: 350
        }
    );
    assert_eq!(
        kept.crossing,
        Some((model::Level::FlightLevel(310), model::Condition::AtOrAbove))
    );
    assert_eq!((kept.kind, kept.number), (Kind::Est, 2));
    let mut abi = message(Kind::Abi, 1);
    abi.f14.as_mut().expect("ABI Field 14").crossing =
        Some((model::Level::Altitude(120), model::Condition::AtOrBelow));
    assert!(rig.send_message(abi, self::context(3, 103)).applied);
    let kept = rig.estimate().expect("kept");
    assert_eq!(
        kept.crossing,
        Some((model::Level::Altitude(120), model::Condition::AtOrBelow))
    );
    assert_eq!((kept.kind, kept.number), (Kind::Abi, 3));
}

// REQ: OA-NAM-040
#[test]
fn a_point_the_codec_refuses_never_reaches_the_estimate_and_an_invalid_context_is_refused() {
    let mut rig = Rig::new();
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
    assert!(rig.send(Kind::Est).applied);
    let before = rig.estimate().expect("kept");
    // A point of 17 characters is refused by the NAM codec before any session can deliver it, so
    // the held estimate is as it was. (`from_message` also refuses it, tested above.)
    let mut long = message(Kind::Est, rig.next);
    long.f14.as_mut().expect("EST Field 14").point = "A".repeat(MAX_POINT_TEXT + 1);
    assert_eq!(
        encode(&long).map_err(|error| error.kind),
        Err(oa_nam::ErrorKind::BoundaryPoint)
    );
    assert_eq!(rig.estimate(), Some(before));
    // An EST with an invalid flight context is refused with a correlated LRM and keeps it too.
    let mut bad = context(10, 301);
    bad.key.gufi = 0;
    let result = rig.send_for(Kind::Est, bad);
    assert!(!result.applied);
    assert_eq!(
        result.rejection,
        Some(NamFlightReject::MissingOrInvalidContext)
    );
    assert_eq!(result.reply.header.kind, Kind::Lrm);
    assert_eq!(
        result.reply.header.reference.map(|id| id.number),
        Some(rig.next - 1)
    );
    assert_eq!(rig.estimate(), Some(before));
}

// REQ: OA-NAM-040
#[test]
fn a_chg_of_the_route_or_the_estimate_drops_the_estimate_and_any_other_chg_keeps_it() {
    // A CHG of the callsign only, and a CHG of the estimate (Field 14) only.
    let chg_of = |amended: &[u8]| {
        let mut chg = parse(amended).expect("CHG parses");
        chg.header.id = message(Kind::Chg, 1).header.id;
        chg
    };
    let callsign =
        || chg_of(b"(CHGKZMP/CZWG776KZMP/CZWG603-AAL72-KSEA2042-CYOW-RMK/TEXT-07/AAL73)");
    let estimate =
        || chg_of(b"(CHGKZMP/CZWG776KZMP/CZWG603-AAL72-KSEA2042-CYOW-RMK/TEXT-14/HML/2042F350)");
    // The fixture CHG amends Field 15.
    let mut rig = Rig::new();
    {
        let r = rig.send(Kind::Fpl);
        assert!(r.applied, "{:?}", r.rejection);
    }
    assert!(rig.send(Kind::Est).applied);
    assert!(rig.estimate().is_some());
    assert!(rig.send(Kind::Chg).applied);
    assert_eq!(rig.estimate(), None, "a route change drops it");
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 0);
    // The next EST refreshes it.
    assert!(rig.send(Kind::Est).applied);
    assert!(rig.estimate().is_some());
    // A CHG of Field 14 drops it.
    let result = rig.send_message(estimate(), context(20, 120));
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(rig.estimate(), None, "an estimate change drops it");
    // A CHG of anything else keeps it.
    assert!(rig.send(Kind::Est).applied);
    let held = rig.estimate();
    assert!(held.is_some());
    let result = rig.send_message(callsign(), context(30, 130));
    assert!(result.applied, "{:?}", result.rejection);
    assert_eq!(rig.estimate(), held, "another change keeps it");
    assert_eq!(nam_flight_estimate_count(&rig.runtime), 1);
}

// REQ: OA-NAM-040
#[test]
fn a_chg_with_other_amendments_beside_a_route_or_estimate_change_still_drops_the_estimate() {
    let chg_of = |amended: &[u8]| {
        let mut chg = parse(amended).expect("CHG parses");
        chg.header.id = message(Kind::Chg, 1).header.id;
        chg
    };
    let other =
        || chg_of(b"(CHGKZMP/CZWG776KZMP/CZWG603-AAL72-KSEA2042-CYOW-RMK/TEXT-18/RMK/NOTE)");
    let estimate =
        || chg_of(b"(CHGKZMP/CZWG776KZMP/CZWG603-AAL72-KSEA2042-CYOW-RMK/TEXT-14/HML/2042F350)");
    // The route amendment after another amendment, then before it.
    let route_last = || {
        let mut chg = other();
        chg.f22.extend(message(Kind::Chg, 1).f22);
        chg
    };
    let route_first = || {
        let mut chg = message(Kind::Chg, 1);
        chg.f22.extend(other().f22);
        chg
    };
    let estimate_last = || {
        let mut chg = other();
        chg.f22.extend(estimate().f22);
        chg
    };
    let estimate_first = || {
        let mut chg = estimate();
        chg.f22.extend(other().f22);
        chg
    };
    let cases: [Message; 4] = [
        route_last(),
        route_first(),
        estimate_last(),
        estimate_first(),
    ];
    for chg in cases {
        let mut rig = Rig::new();
        assert!(rig.send(Kind::Fpl).applied);
        assert!(rig.send(Kind::Est).applied);
        assert!(rig.estimate().is_some());
        let result = rig.send_message(chg, context(40, 140));
        assert!(result.applied, "{:?}", result.rejection);
        assert_eq!(rig.estimate(), None);
    }
}

// REQ: OA-NAM-040
#[test]
fn a_refused_chg_leaves_the_estimate_in_place() {
    let mut rig = Rig::new();
    assert!(rig.send(Kind::Fpl).applied);
    assert!(rig.send(Kind::Est).applied);
    let held = rig.estimate();
    assert!(held.is_some());
    let mut bad = message(Kind::Chg, 1);
    bad.f22
        .iter_mut()
        .find_map(|amendment| match &mut amendment.data {
            AmendData::F15(field) => Some(field),
            _ => None,
        })
        .expect("CHG Field 15")
        .route = vec!["FIXA".into(), "MISSING".into()];
    let result = rig.send_message(bad, context(40, 140));
    assert!(!result.applied);
    assert_eq!(result.reply.header.kind, Kind::Lrm);
    assert_eq!(rig.estimate(), held, "a refused change keeps the estimate");
}

const DAY_2026_12_15_MS: i64 = 1_797_292_800_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;

fn date(year: i32, month: u8, day: u8) -> CivilDate {
    CivilDate { year, month, day }
}

// REQ: OA-NAM-043
#[test]
fn a_time_just_after_midnight_in_a_message_just_before_it_is_the_next_day_and_the_reverse() {
    let before_midnight = DAY_2026_12_15_MS + 23 * HOUR_MS + 58 * MINUTE_MS;
    let after_midnight = DAY_2026_12_15_MS + 2 * MINUTE_MS;
    assert_eq!(
        resolve_date(before_midnight, hhmm(0, 5)),
        date(2026, 12, 16)
    );
    assert_eq!(
        resolve_date(before_midnight, hhmm(23, 59)),
        date(2026, 12, 15)
    );
    assert_eq!(
        resolve_date(after_midnight, hhmm(23, 58)),
        date(2026, 12, 14)
    );
    assert_eq!(resolve_date(after_midnight, hhmm(0, 5)), date(2026, 12, 15));
    // A 23:59 and a 00:01 estimate, read at 23:59 and at 00:01, are two minutes apart in both.
    let at = |received: i64, time: Hhmm| {
        let date = resolve_date(received, time);
        crate::nam_flight::BoundaryEstimate {
            point: [0; 16],
            time,
            date,
            received_ms: received,
            cleared: model::Cleared::Level(model::Level::FlightLevel(350)),
            crossing: None,
            kind: Kind::Est,
            number: 1,
        }
        .at_ms()
    };
    let late = DAY_2026_12_15_MS + 23 * HOUR_MS + 59 * MINUTE_MS;
    let early = DAY_2026_12_15_MS + 24 * HOUR_MS + MINUTE_MS;
    assert_eq!(at(late, hhmm(0, 1)) - at(late, hhmm(23, 59)), 2 * MINUTE_MS);
    assert_eq!(
        at(early, hhmm(0, 1)) - at(early, hhmm(23, 59)),
        2 * MINUTE_MS
    );
    assert_eq!(at(late, hhmm(23, 59)), late);
    assert_eq!(at(early, hhmm(0, 1)), early);
}

// REQ: OA-NAM-043
#[test]
fn twelve_hours_ahead_is_ahead_and_twelve_hours_behind_is_the_day_after() {
    // Received at 06:00: 18:00 is exactly 12 h ahead, the same day; 18:01 is 12 h 1 min ahead
    // and so is 11 h 59 min behind, the day before.
    let at_six = DAY_2026_12_15_MS + 6 * HOUR_MS;
    assert_eq!(resolve_date(at_six, hhmm(18, 0)), date(2026, 12, 15));
    assert_eq!(resolve_date(at_six, hhmm(17, 59)), date(2026, 12, 15));
    assert_eq!(resolve_date(at_six, hhmm(18, 1)), date(2026, 12, 14));
    // Received at 18:00: 06:00 is exactly 12 h behind, which is ahead: the next day; 06:01 is
    // 11 h 59 min behind, the same day.
    let at_eighteen = DAY_2026_12_15_MS + 18 * HOUR_MS;
    assert_eq!(resolve_date(at_eighteen, hhmm(6, 0)), date(2026, 12, 16));
    assert_eq!(resolve_date(at_eighteen, hhmm(6, 1)), date(2026, 12, 15));
    // To the millisecond: 100 ms later is 12 h and 100 ms behind, the day after; 100 ms earlier
    // is 11 h 59 min 59.9 s behind, the same day.
    assert_eq!(
        resolve_date(at_eighteen + 100, hhmm(6, 0)),
        date(2026, 12, 16)
    );
    assert_eq!(
        resolve_date(at_eighteen - 100, hhmm(6, 0)),
        date(2026, 12, 15)
    );
}

// REQ: OA-NAM-043
#[test]
fn the_date_is_right_across_month_and_year_ends_leap_days_and_before_1970() {
    let ms =
        |days: i64, hour: i64, minute: i64| days * 86_400_000 + hour * HOUR_MS + minute * MINUTE_MS;
    // 2024-02-28 23:59 is day 19_781 of the epoch; 2024 is a leap year.
    assert_eq!(
        resolve_date(ms(19_781, 23, 59), hhmm(0, 10)),
        date(2024, 2, 29)
    );
    assert_eq!(
        resolve_date(ms(19_782, 23, 59), hhmm(0, 10)),
        date(2024, 3, 1)
    );
    // 2025-02-28 had no 29th.
    assert_eq!(
        resolve_date(ms(20_147, 23, 59), hhmm(0, 10)),
        date(2025, 3, 1)
    );
    // 2024-12-31 23:58 reads 00:05 as 2025-01-01.
    assert_eq!(
        resolve_date(1_735_689_480_000, hhmm(0, 5)),
        date(2025, 1, 1)
    );
    // The epoch itself, and just before it.
    assert_eq!(resolve_date(0, hhmm(0, 0)), date(1970, 1, 1));
    assert_eq!(resolve_date(-1, hhmm(23, 59)), date(1969, 12, 31));
    assert_eq!(resolve_date(-1, hhmm(0, 5)), date(1970, 1, 1));
    // 2000-02-29 and 1900 (not a leap year; before 1970, and the days are still right).
    assert_eq!(resolve_date(951_782_400_000, hhmm(0, 0)), date(2000, 2, 29));
    assert_eq!(
        resolve_date(-2_203_891_200_000, hhmm(0, 0)),
        date(1900, 3, 1)
    );
}

// REQ: OA-NAM-043
#[test]
fn an_estimate_kept_near_midnight_carries_its_date_and_its_time_in_milliseconds() {
    let mut rig = Rig::new();
    let received = DAY_2026_12_15_MS + 23 * HOUR_MS + 58 * MINUTE_MS;
    let result = rig.send_for(Kind::Fpl, context(received - 5, 100));
    assert!(result.applied, "{:?}", result.rejection);
    let mut est = Rig::est_with(
        "HML",
        hhmm(0, 5),
        model::Cleared::Level(model::Level::FlightLevel(350)),
    );
    est.header.id.number = 2;
    let result = rig.send_message(est, context(received, 101));
    assert!(result.applied, "{:?}", result.rejection);
    let kept = rig.estimate().expect("kept");
    assert_eq!(kept.date, date(2026, 12, 16));
    assert_eq!(kept.received_ms, received);
    assert_eq!(
        kept.at_ms(),
        DAY_2026_12_15_MS + 24 * HOUR_MS + 5 * MINUTE_MS
    );
}
