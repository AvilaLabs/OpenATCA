//! The distance to the whole route: exact cases, the places, and a seeded sweep against an
//! independent reference.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_geo::{wgs84, LatLon};
use oa_route_conform::*;

fn near(route: &[LatLon], p: LatLon) -> Nearest {
    nearest_on_route(&wgs84(), route, p).unwrap()
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} vs {b}");
}

// REQ: OA-FLT-060
#[test]
fn constants_are_what_the_comments_say() {
    assert_eq!(FOOT_STEPS, 40);
    assert_eq!(FOOT_TOL_M, 1e-6);
}

// REQ: OA-FLT-060
#[test]
fn fewer_than_two_points_has_no_nearest() {
    let p = ll(0.0, 0.0);
    assert!(nearest_on_route(&wgs84(), &[], p).is_none());
    assert!(nearest_on_route(&wgs84(), &[p], p).is_none());
}

// REQ: OA-FLT-060
#[test]
fn the_equator_leg_distance_is_the_meridian_arc() {
    for lat in [0.0005, 0.001, 0.1, 1.0, 5.0, 20.0] {
        for lon in [0.001, 0.25, 0.5, 0.999] {
            let n = near(&equator(), ll(lat, lon));
            close(n.distance_m, dist(ll(0.0, lon), ll(lat, lon)));
            assert_eq!(n.place, Place::Along);
        }
    }
}

// REQ: OA-FLT-060
#[test]
fn either_side_of_the_leg_gives_the_same_distance() {
    let route = [ll(60.0, 10.0), ll(80.0, 10.0)];
    for off_lon in [0.1, 0.5, 2.0] {
        let a = near(&route, ll(70.0, 10.0 + off_lon)).distance_m;
        let b = near(&route, ll(70.0, 10.0 - off_lon)).distance_m;
        close(a, b);
        assert!(a > 1000.0);
    }
    let a = near(&equator(), ll(0.01, 0.5)).distance_m;
    let b = near(&equator(), ll(-0.01, 0.5)).distance_m;
    close(a, b);
    // The sign of the offset is not lost: farther out is farther.
    assert!(near(&equator(), ll(0.02, 0.5)).distance_m > a);
}

// REQ: OA-FLT-060
#[test]
fn a_point_on_the_route_is_zero_away() {
    let route = [ll(60.0, 10.0), ll(80.0, 10.0)];
    let on = wgs84().direct(route[0], 0.0, 1_000_000.0).unwrap().position;
    let n = near(&route, on);
    assert!(n.distance_m < 1e-4, "{}", n.distance_m);
    assert_eq!(n.place, Place::Along);
}

// REQ: OA-FLT-060
#[test]
fn the_nearest_is_over_the_whole_route_not_one_leg() {
    // An L: east along the equator, then north along longitude 1.
    let route = [ll(0.0, 0.0), ll(0.0, 1.0), ll(1.0, 1.0)];
    let p = ll(0.5, 1.0003);
    let n = near(&route, p);
    close(n.distance_m, dist(ll(0.5, 1.0), p));
    assert_eq!(n.place, Place::Along);
    // The same point against only the first leg is far.
    assert!(near(&route[..2], p).distance_m > 50_000.0);
    // Nearest at the inside corner is the corner itself.
    let q = ll(0.001, 0.999);
    let m = near(&route, q);
    assert!(m.distance_m < dist(ll(0.0, 0.999), q) + 1e-6);
    close(
        m.distance_m,
        dist(ll(0.0, 0.999), q).min(dist(ll(0.001, 1.0), q)),
    );
}

// REQ: OA-FLT-060
#[test]
fn before_the_first_and_past_the_last_point() {
    let r = equator();
    let b = near(&r, ll(0.0, -0.1));
    assert_eq!(b.place, Place::BeforeStart);
    close(b.distance_m, dist(ll(0.0, -0.1), r[0]));
    let b = near(&r, ll(0.001, -0.001));
    assert_eq!(b.place, Place::BeforeStart);
    let e = near(&r, ll(0.0, 1.1));
    assert_eq!(e.place, Place::PastEnd);
    close(e.distance_m, dist(ll(0.0, 1.1), r[1]));
    let e = near(&r, ll(0.001, 1.001));
    assert_eq!(e.place, Place::PastEnd);
    // Beside the first or last point, not behind or past it.
    assert_eq!(near(&r, ll(0.001, 0.0005)).place, Place::Along);
    assert_eq!(near(&r, ll(0.001, 0.9995)).place, Place::Along);
}

// REQ: OA-FLT-060
#[test]
fn a_position_exactly_at_an_end_point_is_along() {
    let r = equator();
    let a = near(&r, r[0]);
    assert_eq!((a.distance_m, a.place), (0.0, Place::Along));
    let b = near(&r, r[1]);
    assert_eq!((b.distance_m, b.place), (0.0, Place::Along));
}

// REQ: OA-FLT-060
#[test]
fn a_tie_between_the_first_and_last_point_keeps_the_first() {
    // A there and back route: the first and last points are one point. A position beyond it
    // is behind the first leg and past the last, at the same distance from both. The first
    // wins the tie, so it is before the start and not past the end.
    let (a, b) = (ll(0.0, 0.0), ll(0.0, 1.0));
    let n = near(&[a, b, a], ll(0.0, -0.1));
    assert_eq!(n.place, Place::BeforeStart);
    close(n.distance_m, dist(ll(0.0, -0.1), a));
}

// REQ: OA-FLT-060
#[test]
fn only_the_nearest_end_is_before_or_past() {
    // Beside the first leg's middle, nothing is before or past.
    let r = [ll(0.0, 0.0), ll(0.0, 1.0), ll(1.0, 1.0)];
    assert_eq!(near(&r, ll(-0.5, 0.5)).place, Place::Along);
    // A route that returns beside its start: the nearest is the interior of the last leg.
    let loop_r = [ll(0.0, 0.0), ll(0.0, 1.0), ll(0.001, 0.0)];
    let n = near(&loop_r, ll(0.0003, 0.5));
    assert_eq!(n.place, Place::Along);
    assert!(n.distance_m < dist(ll(0.0, 0.5), ll(0.0003, 0.5)));
}

// REQ: OA-FLT-060
#[test]
fn zero_length_legs_and_repeated_points() {
    let (a, b) = (ll(10.0, 20.0), ll(10.0, 21.0));
    // Every side of the leg and both ends: the answer is the same with a repeated point.
    let around = [
        ll(10.002, 20.5),
        ll(9.998, 20.5),
        ll(10.0, 19.9),
        ll(10.0, 21.1),
        ll(9.99, 19.99),
        ll(10.01, 21.01),
        a,
        b,
    ];
    for p in around {
        let plain = near(&[a, b], p);
        for r in [
            vec![a, a, b],
            vec![a, b, b],
            vec![a, a, b, b],
            vec![a, b, b, b],
        ] {
            let n = near(&r, p);
            close(n.distance_m, plain.distance_m);
            if plain.place == Place::Along {
                assert_eq!(n.place, Place::Along, "{r:?} {p:?}");
            }
        }
    }
    // A repeated first (last) point has no leg to be behind (beyond): the position is judged by
    // its distance to that point, not held back as before the start (past the end).
    let behind = ll(10.0, 19.9);
    assert_eq!(near(&[a, b], behind).place, Place::BeforeStart);
    assert_eq!(near(&[a, a, b], behind).place, Place::Along);
    let beyond = ll(10.0, 21.1);
    assert_eq!(near(&[a, b], beyond).place, Place::PastEnd);
    assert_eq!(near(&[a, b, b], beyond).place, Place::Along);
    // A route of one repeated point is that point.
    let n = near(&[a, a], ll(10.002, 20.5));
    close(n.distance_m, dist(a, ll(10.002, 20.5)));
    assert_eq!(n.place, Place::Along);
    let n = near(&[a, a, a], a);
    assert_eq!((n.distance_m, n.place), (0.0, Place::Along));
}

fn line() -> Vec<LatLon> {
    (0..MAX_ROUTE_POINTS)
        .map(|k| ll(0.0, -0.5 + k as f64 * 0.01))
        .collect()
}

fn ring(centre: LatLon, radius_m: f64) -> Vec<LatLon> {
    (0..MAX_ROUTE_POINTS)
        .map(|k| {
            let az = k as f64 * 360.0 / (MAX_ROUTE_POINTS - 1) as f64 - 180.0;
            wgs84().direct(centre, az, radius_m).unwrap().position
        })
        .collect()
}

// REQ: OA-FLT-060
#[test]
fn work_is_counted_and_bounded() {
    assert_eq!(max_solutions(0), 0);
    assert_eq!(max_solutions(1), 1);
    assert_eq!(max_solutions(2), 83);
    assert_eq!(max_solutions(MAX_ROUTE_POINTS), 10_415);
    // Two points: both end distances and the leg, then two steps of the foot search.
    let n = near(&equator(), ll(0.001, 0.5));
    assert_eq!((n.solutions, n.candidate), (7, 1));
    // Beyond an end: no foot search at all.
    assert_eq!(near(&equator(), ll(0.0, -0.1)).solutions, 3);
    assert_eq!(near(&equator(), ll(0.0, 1.1)).solutions, 3);
    // A zero-length leg takes its solutions and no search.
    let a = ll(1.0, 1.0);
    assert_eq!(near(&[a, a], ll(1.0, 1.1)).solutions, 3);
}

// REQ: OA-FLT-060
#[test]
fn a_long_route_solves_only_the_legs_that_could_be_nearest() {
    // 128 points, 127 legs: beside the middle, the first and the last leg, a handful of
    // solutions each, and not the 255 candidates (or the 381 solutions of a full search).
    let r = line();
    for (p, solutions, candidate) in [
        (ll(0.001, 0.205), 5, 141),
        (ll(0.001, -0.495), 5, 1),
        (ll(0.001, 0.72), 7, 244),
        (ll(1.0, 0.2), 7, 140),
        (ll(0.9, 0.2), 7, 140),
    ] {
        let n = near(&r, p);
        assert_eq!((n.solutions, n.candidate), (solutions, candidate), "{p:?}");
        assert_eq!(n.place, Place::Along);
    }
    // The ring around the position: every leg is as near as the next, so nearly all are
    // solved; the count is pinned so a search that does more shows up.
    let c = ll(40.0, -100.0);
    let n = near(&ring(c, 10_000.0), c);
    assert_eq!((n.solutions, n.candidate), (763, 205));
    // A position thousands of km away: no bound separates the points, all are solved.
    let n = near(&r, ll(60.0, 100.0));
    assert_eq!((n.solutions, n.place), (255, Place::PastEnd));
}

// REQ: OA-FLT-060
#[test]
fn offsets_to_1000_km_are_exact_and_beyond_never_below_the_truth() {
    let ell = wgs84();
    let leg = [ll(10.0, 10.0), ll(10.0, 12.0)];
    let mut rng = Rng(0xFA12);
    for k in 0..200 {
        let reach = if k < 100 { 1_000_000.0 } else { 4_000_000.0 };
        let on = ell.direct(leg[0], 90.0, rng.range(0.0, 200_000.0)).unwrap();
        let side = if k % 2 == 0 { 90.0 } else { -90.0 };
        let off = rng.range(0.0, reach);
        let p = ell
            .direct(on.position, on.azimuth2_deg + side, off)
            .unwrap()
            .position;
        let got = near(&leg, p).distance_m;
        let want = sampled(&leg, p);
        assert!(got <= want + 1e-6, "{k}: {got} {want}");
        if want <= 1_000_000.0 {
            assert!(want - got <= 0.05, "{k}: {got} vs {want}");
        } else {
            // Past 1000 km the foot search may stop short; the answer is still far over
            // every limit plus r95 (2 x MAX_LIMIT_M), however far it is from the truth.
            assert!(got > 2.0 * MAX_LIMIT_M, "{k}: {got}");
        }
    }
}

// REQ: OA-FLT-060
#[test]
fn legs_across_the_antimeridian() {
    let r = [ll(0.0, 170.0), ll(0.0, -170.0)];
    for lon in [175.0, 179.999, 180.0, -179.999, -175.0] {
        let n = near(&r, ll(0.001, lon));
        close(n.distance_m, dist(ll(0.0, lon), ll(0.001, lon)));
        assert_eq!(n.place, Place::Along, "{lon}");
    }
    assert_eq!(near(&r, ll(0.0, 169.0)).place, Place::BeforeStart);
    assert_eq!(near(&r, ll(0.0, -169.0)).place, Place::PastEnd);
    // A leg that ends on the antimeridian and one that starts on it.
    let r = [ll(5.0, 179.5), ll(5.0, 180.0), ll(6.0, -179.5)];
    let n = near(&r, ll(5.0, -179.9));
    assert!(n.distance_m < 20_000.0);
    assert_eq!(n.place, Place::Along);
}

// REQ: OA-FLT-060
#[test]
fn high_latitudes_and_the_pole() {
    let r = [ll(80.0, 0.0), ll(80.0, 120.0)];
    let p = ll(80.5, 60.0);
    let n = near(&r, p);
    assert_eq!(n.place, Place::Along);
    let want = sampled(&r, p);
    assert!(
        (n.distance_m - want).abs() < 5.0,
        "{} {}",
        n.distance_m,
        want
    );
    let pole = [ll(89.0, 0.0), ll(89.0, 90.0)];
    let n = near(&pole, ll(90.0, 0.0));
    assert!((n.distance_m - sampled(&pole, ll(90.0, 0.0))).abs() < 5.0);
    assert!(n.distance_m < dist(ll(89.0, 0.0), ll(90.0, 0.0)));
    let n = near(&[ll(-70.0, 100.0), ll(-70.0, 101.0)], ll(-70.01, 100.5));
    assert!(n.distance_m < 3_000.0);
}

/// Intervals per level of the sampling reference.
const K: usize = 32;

/// A plain reference: dense sampling along every leg, three levels of `K` intervals each, the
/// finer ones around the best sample of the coarser. Never below the true distance.
fn sampled(route: &[LatLon], p: LatLon) -> f64 {
    let ell = wgs84();
    let mut best = f64::INFINITY;
    for w in route.windows(2) {
        let leg = ell.inverse(w[0], w[1]).unwrap();
        let (mut lo, mut hi) = (0.0, leg.distance_m);
        for _ in 0..3 {
            let mut at = (lo, f64::INFINITY);
            for k in 0..=K {
                let s = lo + (hi - lo) * k as f64 / K as f64;
                let q = ell.direct(w[0], leg.azimuth1_deg, s).unwrap().position;
                let d = ell.inverse(q, p).unwrap().distance_m;
                if d < at.1 {
                    at = (s, d);
                }
            }
            best = best.min(at.1);
            let h = (hi - lo) / K as f64;
            (lo, hi) = ((at.0 - h).max(0.0), (at.0 + h).min(leg.distance_m));
        }
    }
    best
}

/// A seeded route of 1 to 3 legs, some of zero length, starting anywhere (the whole globe
/// including the antimeridian and the high latitudes), and a position near it.
fn case(rng: &mut Rng) -> (Vec<LatLon>, LatLon) {
    let ell = wgs84();
    let mut pts = vec![ll(rng.range(-85.0, 85.0), rng.range(-180.0, 180.0))];
    for _ in 0..(1 + rng.next() % 3) {
        let from = *pts.last().unwrap();
        let len = if rng.next() % 10 == 0 {
            0.0
        } else {
            rng.range(100.0, 200_000.0)
        };
        let q = ell
            .direct(from, rng.range(-180.0, 180.0), len)
            .unwrap()
            .position;
        pts.push(q);
    }
    let k = (rng.next() % (pts.len() as u64 - 1)) as usize;
    let leg = ell.inverse(pts[k], pts[k + 1]).unwrap();
    let s = rng.range(-0.05, 1.05) * leg.distance_m;
    let on = ell.direct(pts[k], leg.azimuth1_deg, s).unwrap();
    let side = if rng.next() % 2 == 0 { 90.0 } else { -90.0 };
    let reach = if rng.next() % 4 == 0 {
        30_000.0
    } else {
        3_000.0
    };
    let p = ell
        .direct(on.position, on.azimuth2_deg + side, rng.range(0.0, reach))
        .unwrap()
        .position;
    (pts, p)
}

/// The sampling error bound of `sampled` for a position `d` metres from a leg of `len` metres:
/// the finest spacing is `4 len / K^3` (each window is two intervals of the level before), so the
/// nearest sample is at most `u = 2 len / K^3` from the foot,
/// and the distance grows by at most `u` for an offset `u`, and by `u^2 / (2 d)` (planar) when
/// the position is farther than `u`. The factor 1.1 and 1 mm cover the ellipsoid's curvature
/// and the solvers' own error.
fn bound(len: f64, d: f64) -> f64 {
    let u = 2.0 * len / (K * K * K) as f64;
    let e = if d > u { u * u / (2.0 * d) } else { u };
    1.1 * e + 1e-3
}

// REQ: OA-FLT-060
#[test]
fn seeded_sweep_of_2500_cases_against_the_sampling_reference() {
    sweep(0x0A7C_A001, 2_500);
}

// REQ: OA-FLT-060
#[test]
#[ignore = "20,000 cases, about 10 s"]
fn seeded_sweep_of_20000_cases_against_the_sampling_reference() {
    sweep(0x0A7C_A001, 20_000);
}

fn sweep(seed: u64, cases: usize) {
    let mut rng = Rng(seed);
    let ell = wgs84();
    let (mut tight, mut near_zero) = (0, 0);
    for k in 0..cases {
        let (route, p) = case(&mut rng);
        let n = near(&route, p);
        let got = n.distance_m;
        assert!(
            n.solutions as usize <= max_solutions(route.len()),
            "case {k}"
        );
        let want = sampled(&route, p);
        let longest = route
            .windows(2)
            .map(|w| ell.inverse(w[0], w[1]).unwrap().distance_m)
            .fold(0.0, f64::max);
        let b = bound(longest, got);
        assert!(got <= want + 1e-6, "case {k}: {got} above reference {want}");
        assert!(want - got <= b, "case {k}: {got} vs {want}, bound {b}");
        tight += usize::from(want - got <= 0.01);
        near_zero += usize::from(got < 1.0);
    }
    // Most cases agree with the reference to 1 cm (the rest are bounded by the sampling error,
    // checked above), and few are on the route itself: the sweep is not trivially easy.
    assert!(tight * 4 > cases * 3, "{tight}");
    assert!(near_zero * 10 < cases);
}

// REQ: OA-FLT-060
#[test]
fn the_maximum_route_is_judged_at_every_leg() {
    let route: Vec<LatLon> = (0..MAX_ROUTE_POINTS)
        .map(|k| ll(0.0, -0.5 + k as f64 * 0.01))
        .collect();
    for k in [0, 1, 63, 64, 125, 126] {
        let p = ll(0.001, -0.5 + (k as f64 + 0.5) * 0.01);
        let n = near(&route, p);
        close(n.distance_m, dist(ll(0.0, p.lon()), p));
        assert_eq!(n.place, Place::Along, "{k}");
    }
    let last = route[MAX_ROUTE_POINTS - 1];
    assert_eq!(
        near(&route, ll(0.0, last.lon() + 0.1)).place,
        Place::PastEnd
    );
}

// REQ: OA-FLT-060
#[test]
#[ignore = "timing, prints only"]
fn worst_case_time_per_update() {
    let c = conformer();
    let route = line();
    let mut m = ConformMem::default();
    let t0 = std::time::Instant::now();
    let n = 2000;
    for k in 0..n {
        let p = ll(0.001, -0.5 + (k % 126) as f64 * 0.01 + 0.005);
        c.update(&mut m, &input(k + 1, p, &route)).unwrap();
    }
    eprintln!("per update: {:?}", t0.elapsed() / n as u32);
}

// REQ: OA-FLT-060
#[test]
#[ignore = "timing, prints only"]
fn worst_case_time_per_update_ring() {
    // Every leg of a ring of 128 points around the position has its foot inside it: the most
    // foot searches one update can take.
    let c = conformer();
    let ell = wgs84();
    let centre = ll(40.0, -100.0);
    let ring: Vec<LatLon> = (0..MAX_ROUTE_POINTS)
        .map(|k| {
            let az = k as f64 * 360.0 / (MAX_ROUTE_POINTS - 1) as f64 - 180.0;
            ell.direct(centre, az, 10_000.0).unwrap().position
        })
        .collect();
    let mut m = ConformMem::default();
    let t0 = std::time::Instant::now();
    let n = 500;
    for k in 0..n {
        c.update(&mut m, &input(k + 1, centre, &ring)).unwrap();
    }
    eprintln!("per update (ring): {:?}", t0.elapsed() / n as u32);
}

// REQ: OA-FLT-060
#[test]
#[ignore = "timing, prints only"]
fn worst_case_time_per_update_far() {
    // A position thousands of km from the route: no bound separates the points.
    let c = conformer();
    let route = line();
    let mut m = ConformMem::default();
    let t0 = std::time::Instant::now();
    let n = 2000;
    for k in 0..n {
        let i = input(k + 1, ll(60.0, 100.0), &route);
        c.update(&mut m, &i).unwrap();
    }
    eprintln!("per update (far): {:?}", t0.elapsed() / n as u32);
}
