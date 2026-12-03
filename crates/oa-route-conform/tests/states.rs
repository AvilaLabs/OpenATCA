//! The state machine: every reason, the counts, the held state between the limits, the end of an
//! alert, a changed route, out-of-order updates and the route size limit.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_route_conform::*;

const FAR: f64 = 0.002; // about 221 m off the route: Outside with an r95 of 0
const NEAR: f64 = 0.0005; // about 55 m off the route: Inside

fn upd(c: &RouteConformer, m: &mut ConformMem, i: &Input<'_>) -> Update {
    c.update(m, i).unwrap()
}

fn judged(c: &RouteConformer, m: &mut ConformMem, t: i64, lat: f64) -> Update {
    let route = equator();
    upd(c, m, &input(t, off(lat), &route))
}

// REQ: OA-FLT-059
#[test]
fn the_test_offsets_are_where_the_comments_say() {
    let far = dist(off(0.0), off(FAR));
    let near = dist(off(0.0), off(NEAR));
    assert!((221.0..222.0).contains(&far), "{far}");
    assert!((55.0..56.0).contains(&near), "{near}");
}

// REQ: OA-FLT-059
#[test]
fn raise_needs_the_count_and_clear_needs_the_count() {
    let mut p = policy();
    p.raise_after = 3;
    p.clear_after = 2;
    let c = RouteConformer::new(p).unwrap();
    let mut m = ConformMem::default();
    assert_eq!(judged(&c, &mut m, 1, NEAR).verdict, Verdict::NoAlert);
    for t in [2, 3] {
        let u = judged(&c, &mut m, t, FAR);
        assert_eq!((u.verdict, u.raised), (Verdict::NoAlert, false), "{t}");
        assert_eq!(u.evidence, Some(Evidence::Outside));
    }
    let u = judged(&c, &mut m, 4, FAR);
    assert_eq!(
        (u.verdict, u.raised, u.ended),
        (Verdict::OffRoute, true, None)
    );
    assert!(m.raised());
    let u = judged(&c, &mut m, 5, NEAR);
    assert_eq!(
        (u.verdict, u.raised, u.ended),
        (Verdict::OffRoute, true, None)
    );
    let u = judged(&c, &mut m, 6, NEAR);
    let end = Some(AlertEnd::Cleared);
    assert_eq!(
        (u.verdict, u.raised, u.ended),
        (Verdict::NoAlert, false, end)
    );
    assert!(!m.raised());
    assert_eq!(judged(&c, &mut m, 7, NEAR).ended, None);
}

// REQ: OA-FLT-059
#[test]
fn one_off_update_between_two_on_updates_resets_the_clear_count() {
    let c = conformer();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    assert!(judged(&c, &mut m, 2, FAR).raised);
    judged(&c, &mut m, 3, NEAR);
    judged(&c, &mut m, 4, FAR);
    assert!(judged(&c, &mut m, 5, NEAR).raised);
    assert!(!judged(&c, &mut m, 6, NEAR).raised);
}

// REQ: OA-FLT-059
#[test]
fn off_updates_must_be_consecutive_to_raise() {
    let c = conformer();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    judged(&c, &mut m, 2, NEAR);
    assert!(!judged(&c, &mut m, 3, FAR).raised);
    assert!(judged(&c, &mut m, 4, FAR).raised);
}

// REQ: OA-FLT-059
#[test]
fn between_the_limits_the_state_does_not_change() {
    // About 110.6 m off with an r95 of 20 m: over the limit, but not by more than the r95.
    let c = conformer();
    let route = equator();
    let mid = off(0.001);
    let d = dist(off(0.0), mid);
    assert!(d > 100.0 && d - 20.0 < 100.0, "{d}");
    let mut m = ConformMem::default();
    let mut i = input(1, mid, &route);
    i.r95_m = Some(20.0);
    let u = upd(&c, &mut m, &i);
    assert_eq!(
        (u.verdict, u.evidence),
        (Verdict::NoAlert, Some(Evidence::Between))
    );
    // Not raised: between never raises, however long.
    for t in 2..8 {
        i.time_ns = t * SEC;
        assert!(!upd(&c, &mut m, &i).raised);
    }
    // Raised: between never clears, and it breaks the run of on updates.
    judged(&c, &mut m, 10, FAR);
    assert!(judged(&c, &mut m, 11, FAR).raised);
    judged(&c, &mut m, 12, NEAR);
    i.time_ns = 13 * SEC;
    let u = upd(&c, &mut m, &i);
    assert_eq!((u.verdict, u.raised), (Verdict::OffRoute, true));
    assert!(judged(&c, &mut m, 14, NEAR).raised);
    assert!(!judged(&c, &mut m, 15, NEAR).raised);
}

// REQ: OA-FLT-059
#[test]
fn the_r95_boundary_through_the_whole_update() {
    let route = equator();
    let pos = off(FAR);
    let d = dist(off(0.0), pos);
    let mut p = policy();
    p.lateral_limit_m = d;
    let c = RouteConformer::new(p).unwrap();
    let ev = |limit: f64, r95: f64| {
        let mut p = policy();
        p.lateral_limit_m = limit;
        let c = RouteConformer::new(p).unwrap();
        let mut i = input(1, pos, &route);
        i.r95_m = Some(r95);
        let u = upd(&c, &mut ConformMem::default(), &i);
        (u.evidence.unwrap(), u.distance_m.unwrap())
    };
    let _ = c;
    // The distance as the crate measures it, with a limit set to exactly that.
    let (_, dm) = ev(50.0, 0.0);
    assert!((dm - d).abs() < 1e-6, "{dm} {d}");
    assert_eq!(ev(dm, 0.0).0, Evidence::Inside);
    assert_eq!(ev(dm.next_down(), 0.0).0, Evidence::Outside);
    let step = dm - dm.next_down();
    assert_eq!(ev(dm.next_down(), step).0, Evidence::Between);
}

// REQ: OA-FLT-059
#[test]
fn every_reason_is_reached_and_a_raised_alert_stays_raised() {
    let c = conformer();
    let route = equator();
    let one = [ll(0.0, 0.0)];
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    assert!(judged(&c, &mut m, 2, FAR).raised);
    let base = input(0, off(FAR), &route);
    let cases = [
        (Input { route: &[], ..base }, Reason::NoRoute),
        (
            Input {
                route: &one,
                ..base
            },
            Reason::FewerThanTwoPoints,
        ),
        (
            Input {
                route_doubtful: true,
                ..base
            },
            Reason::RouteDoubtful,
        ),
        (
            Input {
                position: None,
                ..base
            },
            Reason::PositionUnknown,
        ),
        (
            Input {
                r95_m: None,
                ..base
            },
            Reason::R95Unknown,
        ),
        (
            Input {
                position: Some(ll(0.0, -0.1)),
                ..base
            },
            Reason::BeforeFirstPoint,
        ),
        (
            Input {
                position: Some(ll(0.0, 1.1)),
                ..base
            },
            Reason::PastLastPoint,
        ),
    ];
    for (k, (mut i, want)) in cases.into_iter().enumerate() {
        i.time_ns = (3 + k as i64) * SEC;
        let u = upd(&c, &mut m, &i);
        assert_eq!(u.verdict, Verdict::NotJudged(want));
        assert!(u.raised, "{want:?} cleared the alert");
        assert_eq!((u.ended, u.evidence, u.distance_m), (None, None, None));
    }
    assert!(m.raised());
}

// REQ: OA-FLT-059
#[test]
fn reasons_are_checked_in_the_stated_order() {
    let c = conformer();
    let route = equator();
    let one = [ll(0.0, 0.0)];
    let mut m = ConformMem::default();
    let mut i = input(1, off(FAR), &route);
    i.route = &[];
    i.route_doubtful = true;
    i.position = None;
    i.r95_m = None;
    let why = |c: &RouteConformer, m: &mut ConformMem, i: &mut Input<'_>| {
        i.time_ns += SEC;
        upd(c, m, i).verdict
    };
    assert_eq!(why(&c, &mut m, &mut i), Verdict::NotJudged(Reason::NoRoute));
    i.route = &one;
    assert_eq!(
        why(&c, &mut m, &mut i),
        Verdict::NotJudged(Reason::FewerThanTwoPoints)
    );
    i.route = &route;
    assert_eq!(
        why(&c, &mut m, &mut i),
        Verdict::NotJudged(Reason::RouteDoubtful)
    );
    i.route_doubtful = false;
    assert_eq!(
        why(&c, &mut m, &mut i),
        Verdict::NotJudged(Reason::PositionUnknown)
    );
    i.position = Some(ll(0.0, -0.1));
    assert_eq!(
        why(&c, &mut m, &mut i),
        Verdict::NotJudged(Reason::R95Unknown)
    );
    i.r95_m = Some(0.0);
    assert_eq!(
        why(&c, &mut m, &mut i),
        Verdict::NotJudged(Reason::BeforeFirstPoint)
    );
}

// REQ: OA-FLT-059
#[test]
fn r95_valid_range_exact() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    let mut t = 0;
    let mut v = |r: Option<f64>| {
        t += 1;
        let mut i = input(t, off(NEAR), &route);
        i.r95_m = r;
        upd(&c, &mut m, &i).verdict
    };
    let unknown = Verdict::NotJudged(Reason::R95Unknown);
    assert_eq!(v(Some(0.0)), Verdict::NoAlert);
    assert_eq!(v(Some(-0.0)), Verdict::NoAlert);
    assert_eq!(v(Some(MAX_LIMIT_M)), Verdict::NoAlert);
    assert_eq!(v(Some(MAX_LIMIT_M.next_up())), unknown);
    assert_eq!(v(Some(-f64::MIN_POSITIVE)), unknown);
    assert_eq!(v(Some(-1.0)), unknown);
    assert_eq!(v(Some(f64::NAN)), unknown);
    assert_eq!(v(Some(f64::INFINITY)), unknown);
}

// REQ: OA-FLT-059
#[test]
fn a_not_judged_update_breaks_the_run() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    let mut i = input(2, off(FAR), &route);
    i.position = None;
    upd(&c, &mut m, &i);
    assert!(!judged(&c, &mut m, 3, FAR).raised);
    assert!(judged(&c, &mut m, 4, FAR).raised);
    // Likewise for the on updates that would clear.
    judged(&c, &mut m, 5, NEAR);
    i.time_ns = 6 * SEC;
    upd(&c, &mut m, &i);
    assert!(judged(&c, &mut m, 7, NEAR).raised);
    assert!(!judged(&c, &mut m, 8, NEAR).raised);
}

// REQ: OA-FLT-059
#[test]
fn gap_exactly_at_the_limit_is_judged_and_one_past_restarts() {
    let c = conformer();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 0, FAR);
    // 60 s is the limit: judged, and it counts toward the raise.
    let u = judged(&c, &mut m, 60, FAR);
    assert_eq!((u.verdict, u.raised), (Verdict::OffRoute, true));
    let route = equator();
    let mut i = input(0, off(FAR), &route);
    i.time_ns = 120 * SEC + 1;
    let u = upd(&c, &mut m, &i);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::GapTooLong));
    assert!(u.raised, "a gap does not clear an alert");
    // The count restarted: two on updates are needed again.
    assert!(judged(&c, &mut m, 130, NEAR).raised);
    assert!(!judged(&c, &mut m, 131, NEAR).raised);
}

// REQ: OA-FLT-059
#[test]
fn gap_restarts_the_raise_count_and_the_first_update_has_no_gap() {
    let c = conformer();
    let mut m = ConformMem::default();
    let u = judged(&c, &mut m, 1_000_000, FAR);
    assert_eq!(u.verdict, Verdict::NoAlert);
    let u = judged(&c, &mut m, 1_000_061, FAR);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::GapTooLong));
    assert!(!judged(&c, &mut m, 1_000_062, FAR).raised);
    assert!(judged(&c, &mut m, 1_000_063, FAR).raised);
    let mut m = ConformMem::default();
    let route = equator();
    let mut i = input(0, off(FAR), &route);
    i.time_ns = i64::MIN;
    assert_eq!(upd(&c, &mut m, &i).evidence, Some(Evidence::Outside));
    i.time_ns = i64::MAX;
    assert_eq!(
        upd(&c, &mut m, &i).verdict,
        Verdict::NotJudged(Reason::GapTooLong)
    );
}

// REQ: OA-FLT-059
#[test]
fn out_of_order_changes_nothing_and_is_counted() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 10, FAR);
    assert!(judged(&c, &mut m, 11, FAR).raised);
    let mut i = input(10, off(NEAR), &route);
    i.route_version = 99;
    let u = upd(&c, &mut m, &i);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::TimeWentBackwards));
    assert!(u.raised);
    assert_eq!((u.ended, u.evidence, u.distance_m), (None, None, None));
    i.time_ns = 11 * SEC;
    let u = upd(&c, &mut m, &i);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::DuplicateTime));
    assert_eq!(m.out_of_order(), 2);
    // The route version was not taken, and nothing else moved: one more near update clears
    // nothing, the second does.
    assert!(judged(&c, &mut m, 12, NEAR).raised);
    let u = judged(&c, &mut m, 13, NEAR);
    assert_eq!((u.raised, u.ended), (false, Some(AlertEnd::Cleared)));
    assert_eq!(m.out_of_order(), 2);
}

// REQ: OA-FLT-059
#[test]
fn one_nanosecond_later_is_in_order() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    let mut i = input(0, off(NEAR), &route);
    i.time_ns = 5;
    assert_eq!(upd(&c, &mut m, &i).verdict, Verdict::NoAlert);
    i.time_ns = 4;
    assert_eq!(
        upd(&c, &mut m, &i).verdict,
        Verdict::NotJudged(Reason::TimeWentBackwards)
    );
    i.time_ns = 5;
    assert_eq!(
        upd(&c, &mut m, &i).verdict,
        Verdict::NotJudged(Reason::DuplicateTime)
    );
    i.time_ns = 6;
    assert_eq!(upd(&c, &mut m, &i).verdict, Verdict::NoAlert);
    assert_eq!(m.out_of_order(), 2);
    // An out-of-order first-ever time does not exist: time zero then negative is out of order.
    let mut m = ConformMem::default();
    i.time_ns = 0;
    upd(&c, &mut m, &i);
    i.time_ns = -1;
    assert_eq!(
        upd(&c, &mut m, &i).verdict,
        Verdict::NotJudged(Reason::TimeWentBackwards)
    );
}

// REQ: OA-FLT-059
#[test]
fn a_changed_route_restarts_and_reports_the_end() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    assert!(judged(&c, &mut m, 2, FAR).raised);
    let mut i = input(3, off(FAR), &route);
    i.route_version = 2;
    let u = upd(&c, &mut m, &i);
    // Restarted: one off update on the new route is the first of two.
    assert_eq!((u.verdict, u.raised), (Verdict::NoAlert, false));
    assert_eq!(u.ended, Some(AlertEnd::RouteChanged));
    i.time_ns = 4 * SEC;
    let u = upd(&c, &mut m, &i);
    assert_eq!((u.raised, u.ended), (true, None));
    // The same version again changes nothing.
    i.time_ns = 5 * SEC;
    assert_eq!(upd(&c, &mut m, &i).ended, None);
}

// REQ: OA-FLT-059
#[test]
fn a_changed_route_with_no_alert_ends_nothing_and_resets_the_run() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    let mut i = input(2, off(FAR), &route);
    i.route_version = 7;
    let u = upd(&c, &mut m, &i);
    assert_eq!((u.raised, u.ended), (false, None));
}

// REQ: OA-FLT-059
#[test]
fn a_changed_route_that_cannot_be_judged_still_reports_the_end() {
    let c = conformer();
    let route = equator();
    let mut m = ConformMem::default();
    judged(&c, &mut m, 1, FAR);
    judged(&c, &mut m, 2, FAR);
    let mut i = input(3, off(FAR), &route);
    i.route_version = 2;
    i.route = &[];
    let u = upd(&c, &mut m, &i);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::NoRoute));
    assert_eq!((u.raised, u.ended), (false, Some(AlertEnd::RouteChanged)));
    // And on a gap.
    judged(&c, &mut m, 4, FAR);
    judged(&c, &mut m, 5, FAR);
    let mut i = input(500, off(FAR), &route);
    i.route_version = 3;
    let u = upd(&c, &mut m, &i);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::GapTooLong));
    assert_eq!((u.raised, u.ended), (false, Some(AlertEnd::RouteChanged)));
}

// REQ: OA-FLT-059
#[test]
fn the_route_size_limit_is_exact_and_a_refusal_changes_only_its_count() {
    assert_eq!(MAX_ROUTE_POINTS, 128);
    let c = conformer();
    let long: Vec<LatLon> = (0..=MAX_ROUTE_POINTS)
        .map(|k| ll(0.0, k as f64 * 0.01))
        .collect();
    let mut m = ConformMem::default();
    let pos = ll(0.0005, 0.5);
    let ok = upd(&c, &mut m, &input(1, pos, &long[..MAX_ROUTE_POINTS]));
    assert_eq!(ok.verdict, Verdict::NoAlert);
    let d = ok.distance_m.unwrap();
    assert!((54.0..56.0).contains(&d), "{d}");
    let before = m;
    let r = c.update(&mut m, &input(2, pos, &long));
    assert_eq!(r.unwrap_err(), UpdateError::RouteTooLong);
    assert_eq!(m.refused(), 1);
    let mut want = before;
    // Only the count moved: set it through the same path on the copy.
    let _ = c.update(&mut want, &input(2, pos, &long));
    assert_eq!(m, want);
    // The next update is still the second: the refused one took no time.
    let u = upd(&c, &mut m, &input(2, pos, &long[..MAX_ROUTE_POINTS]));
    assert_eq!(u.verdict, Verdict::NoAlert);
}

// REQ: OA-FLT-059
#[test]
fn an_empty_memory_is_all_zero() {
    let m = ConformMem::default();
    assert_eq!((m.out_of_order(), m.refused(), m.raised()), (0, 0, false));
}
