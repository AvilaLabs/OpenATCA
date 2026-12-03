//! The pruned search against the full one it replaced, and the bounds against the solver.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use oa_geo::wgs84;

fn ll(lat: f64, lon: f64) -> LatLon {
    LatLon::new(lat, lon).unwrap()
}

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        let u = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        lo + (hi - lo) * u
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The full search, as it was before the bounds: every point and every leg solved, in order.
fn full(ell: &Ellipsoid, route: &[LatLon], p: LatLon) -> Option<Nearest> {
    let last = route.len().checked_sub(1)?;
    if last == 0 {
        return None;
    }
    let mut da = ell.inverse(*route.first()?, p).ok()?;
    let mut best = Nearest {
        distance_m: da.distance_m,
        place: Place::Along,
        candidate: 0,
        solutions: 0,
    };
    for (i, pair) in route.windows(2).enumerate() {
        let (a, b) = (pair[0], pair[1]);
        let db = ell.inverse(b, p).ok()?;
        let leg = ell.inverse(a, b).ok()?;
        let mut at_end = Place::Along;
        if leg.distance_m > 0.0 {
            let g0 = along_m(&da, leg.azimuth1_deg);
            let g1 = along_m(&db, leg.azimuth2_deg);
            if i == 0 && g0 < 0.0 {
                best.place = Place::BeforeStart;
            }
            if i + 1 == last && g1 > 0.0 {
                at_end = Place::PastEnd;
            }
            let ahead = !oa_math::is_sign_negative_canon_f64(g0);
            if ahead && oa_math::is_sign_negative_canon_f64(g1) {
                let (d, _) = foot_distance(ell, a, p, &leg, &da)?;
                if is_less(d, best.distance_m) {
                    best = Nearest {
                        distance_m: d,
                        place: Place::Along,
                        candidate: 2 * i + 1,
                        ..best
                    };
                }
            }
        }
        if is_less(db.distance_m, best.distance_m) {
            best = Nearest {
                distance_m: db.distance_m,
                place: at_end,
                candidate: 2 * i + 2,
                ..best
            };
        }
        da = db;
    }
    Some(best)
}

fn walk(rng: &mut Rng, legs: u64, lo: f64, hi: f64) -> Vec<LatLon> {
    let ell = wgs84();
    let mut pts = vec![start(rng)];
    for _ in 0..legs {
        let a = *pts.last().unwrap();
        let len = if rng.below(10) == 0 {
            0.0
        } else {
            rng.range(lo, hi)
        };
        pts.push(
            ell.direct(a, rng.range(-180.0, 180.0), len)
                .unwrap()
                .position,
        );
    }
    pts
}

fn start(rng: &mut Rng) -> LatLon {
    match rng.below(6) {
        0 => ll(
            if rng.below(2) == 0 { 90.0 } else { -90.0 },
            rng.range(-180.0, 180.0),
        ),
        1 => ll(
            rng.range(-90.0, 90.0),
            if rng.below(2) == 0 { 180.0 } else { -180.0 },
        ),
        2 => ll(rng.range(-90.0, 90.0), rng.range(179.0, 180.0)),
        _ => ll(rng.range(-85.0, 85.0), rng.range(-180.0, 180.0)),
    }
}

/// A route and a position, of one of several kinds: short legs, legs over 1000 km, repeated
/// points and ties, a 128-point ring around the position, a long 128-point walk.
fn case(rng: &mut Rng) -> (Vec<LatLon>, LatLon) {
    let ell = wgs84();
    let near_leg = |rng: &mut Rng, pts: &[LatLon]| {
        let k = rng.below(pts.len() as u64 - 1) as usize;
        let leg = ell.inverse(pts[k], pts[k + 1]).unwrap();
        let on = ell
            .direct(
                pts[k],
                leg.azimuth1_deg,
                rng.range(-0.05, 1.05) * leg.distance_m,
            )
            .unwrap();
        let reach = [300.0, 3_000.0, 30_000.0, 400_000.0][rng.below(4) as usize];
        let side = if rng.below(2) == 0 { 90.0 } else { -90.0 };
        ell.direct(on.position, on.azimuth2_deg + side, rng.range(0.0, reach))
            .unwrap()
            .position
    };
    match rng.below(20) {
        0 => {
            let c = start(rng);
            let r = rng.range(1_000.0, 50_000.0);
            let ring = (0..MAX_ROUTE_POINTS)
                .map(|k| {
                    let az = k as f64 * 360.0 / (MAX_ROUTE_POINTS - 1) as f64 - 180.0;
                    ell.direct(c, az, r).unwrap().position
                })
                .collect();
            (ring, c)
        }
        1 | 2 => {
            let pts = walk(rng, 127, 1_000.0, 20_000.0);
            let p = near_leg(rng, &pts);
            (pts, p)
        }
        3 | 4 => {
            let legs = 1 + rng.below(3);
            let pts = walk(rng, legs, 500_000.0, 6_000_000.0);
            let p = if rng.below(2) == 0 {
                near_leg(rng, &pts)
            } else {
                ll(rng.range(-90.0, 90.0), rng.range(-180.0, 180.0))
            };
            (pts, p)
        }
        5 => {
            let (a, b) = (start(rng), start(rng));
            let routes = [
                vec![a, b, a],
                vec![a, a, b],
                vec![a, b, b],
                vec![a, a],
                vec![a, b, a, b],
            ];
            let pts = routes[rng.below(5) as usize].clone();
            let p = [a, b, near_leg(rng, &[a, b])][rng.below(3) as usize];
            (pts, p)
        }
        _ => {
            let legs = 1 + rng.below(3);
            let pts = walk(rng, legs, 100.0, 200_000.0);
            let p = near_leg(rng, &pts);
            (pts, p)
        }
    }
}

fn same_as_full(seed: u64, cases: usize) -> (usize, usize) {
    let ell = wgs84();
    let mut rng = Rng(seed);
    let (mut pruned_work, mut full_work) = (0, 0);
    for k in 0..cases {
        let (route, p) = case(&mut rng);
        let got = nearest_on_route(&ell, &route, p).unwrap();
        let want = full(&ell, &route, p).unwrap();
        assert_eq!(
            got.distance_m.to_bits(),
            want.distance_m.to_bits(),
            "case {k}"
        );
        assert_eq!(
            (got.place, got.candidate),
            (want.place, want.candidate),
            "case {k}"
        );
        assert!(
            got.solutions as usize <= max_solutions(route.len()),
            "case {k}"
        );
        pruned_work += got.solutions as usize;
        full_work += 3 * route.len();
    }
    (pruned_work, full_work)
}

// REQ: OA-FLT-060
#[test]
fn pruned_search_equals_the_full_search_bit_for_bit() {
    let (pruned, full_min) = same_as_full(0x5EED_0001, 5_000);
    // The pruning does work: far fewer solutions than even the cheapest full search's three
    // per route point, over a mixed sweep.
    assert!(pruned < full_min, "{pruned} {full_min}");
}

// REQ: OA-FLT-060
#[test]
#[ignore = "100,000 cases, about a minute"]
fn pruned_search_equals_the_full_search_on_100000_cases() {
    same_as_full(0x5EED_0002, 100_000);
}

/// The smallest distance from `p` to any of `k + 1` points along the leg.
fn sampled_min(ell: &Ellipsoid, a: LatLon, b: LatLon, p: LatLon, k: usize) -> f64 {
    let leg = ell.inverse(a, b).unwrap();
    (0..=k)
        .map(|i| {
            let s = leg.distance_m * i as f64 / k as f64;
            let q = ell.direct(a, leg.azimuth1_deg, s).unwrap().position;
            ell.inverse(q, p).unwrap().distance_m
        })
        .fold(f64::INFINITY, f64::min)
}

fn bound_sweep(seed: u64, cases: usize) {
    let ell = wgs84();
    let mut rng = Rng(seed);
    let (mut tight, mut checked_tight) = (0, 0);
    for k in 0..cases {
        let a = start(&mut rng);
        let long = rng.below(5) == 0;
        let len = if long {
            rng.range(900_000.0, 2_500_000.0)
        } else {
            rng.range(0.0, 400_000.0)
        };
        let b = ell
            .direct(a, rng.range(-180.0, 180.0), len)
            .unwrap()
            .position;
        let mid = ell
            .direct(a, ell.inverse(a, b).unwrap().azimuth1_deg, len / 2.0)
            .unwrap()
            .position;
        let far = if rng.below(4) == 0 {
            3_000_000.0
        } else {
            150_000.0
        };
        let p = ell
            .direct(mid, rng.range(-180.0, 180.0), rng.range(0.0, far))
            .unwrap()
            .position;
        let (ea, eb, ep) = (ecef(&ell, a), ecef(&ell, b), ecef(&ell, p));
        let lb = leg_bound_m(ep, ea, eb);
        let truth = sampled_min(&ell, a, b, p, 32);
        assert!(lb <= truth, "case {k}: bound {lb} over {truth}");
        for (q, eq) in [(a, ea), (b, eb)] {
            let d = ell.inverse(q, p).unwrap().distance_m;
            assert!(
                point_bound_m(ep, eq) <= d,
                "case {k}: point bound {} {d} chord {}",
                point_bound_m(ep, eq),
                norm(sub(ep, eq))
            );
        }
        let chord = norm(sub(eb, ea));
        let leg = ell.inverse(a, b).unwrap().distance_m;
        if chord <= BOUND_MAX_CHORD_M {
            assert!(
                leg <= LEG_LENGTH_FACTOR * chord + 1e-6,
                "case {k}: leg {leg} chord {chord}"
            );
        } else {
            assert_eq!(lb, 0.0, "case {k}");
        }
        if chord <= 100_000.0 && truth > 20_000.0 && truth < 150_000.0 {
            checked_tight += 1;
            tight += usize::from(truth - lb < 1_500.0);
        }
    }
    // Useful, not only safe: close to the truth where the legs are short and the position far.
    assert!(
        checked_tight > 20 && tight == checked_tight,
        "{tight} of {checked_tight}"
    );
}

// REQ: OA-FLT-060
#[test]
fn the_leg_bound_never_exceeds_the_true_distance() {
    bound_sweep(0xB0_0001, 3_000);
}

// REQ: OA-FLT-060
#[test]
#[ignore = "20,000 cases"]
fn the_leg_bound_never_exceeds_the_true_distance_on_20000_cases() {
    bound_sweep(0xB0_0002, 20_000);
}

// REQ: OA-FLT-060
#[test]
fn the_bound_constants_are_what_the_comments_say() {
    let ell = wgs84();
    // The smallest radius of curvature, a (1 - e^2), is over R_MIN_M.
    let f = ell.flattening();
    let m = ell.equatorial_radius() * (1.0 - f * (2.0 - f));
    assert!((m - 6_335_439.327).abs() < 0.01 && m > R_MIN_M, "{m}");
    assert_eq!(BOUND_MAX_CHORD_M, 1.0e6);
    assert_eq!(BOUND_SLACK_M, 1e-3);
    assert_eq!(LEG_LENGTH_FACTOR, 1.01);
    // The true ratio of a 1000 km leg to its chord is under 1.002, so 1.01 has room.
    let (a, b) = (ll(0.0, 0.0), ll(0.0, 8.98));
    let chord = norm(sub(ecef(&ell, a), ecef(&ell, b)));
    assert!(chord < BOUND_MAX_CHORD_M);
    let ratio = ell.inverse(a, b).unwrap().distance_m / chord;
    assert!(ratio > 1.0 && ratio < 1.002, "{ratio}");
}

// REQ: OA-FLT-060
#[test]
fn ecef_points_are_on_the_ellipsoid() {
    let ell = wgs84();
    let e = ecef(&ell, ll(0.0, 0.0));
    assert!((e[0] - 6_378_137.0).abs() < 1e-6 && e[1].abs() < 1e-6 && e[2].abs() < 1e-6);
    let e = ecef(&ell, ll(90.0, 0.0));
    assert!(
        e[0].abs() < 1e-6 && (e[2] - 6_356_752.314_245).abs() < 1e-3,
        "{e:?}"
    );
    let e = ecef(&ell, ll(0.0, 90.0));
    assert!(e[0].abs() < 1e-6 && (e[1] - 6_378_137.0).abs() < 1e-6);
    let e = ecef(&ell, ll(-45.0, -90.0));
    assert!(e[1] < 0.0 && e[2] < 0.0 && e[0].abs() < 1e-6);
    // The chord between two points is the 3-D distance: 1 degree on the equator.
    let d = norm(sub(ecef(&ell, ll(0.0, 0.0)), ecef(&ell, ll(0.0, 1.0))));
    assert!((d - 2.0 * 6_378_137.0 * (0.5_f64.to_radians()).sin()).abs() < 1e-6);
}

// REQ: OA-FLT-060
#[test]
fn a_zero_length_leg_bound_is_the_point_bound() {
    let ell = wgs84();
    let a = ecef(&ell, ll(10.0, 10.0));
    let p = ecef(&ell, ll(10.0, 10.5));
    let lb = leg_bound_m(p, a, a);
    assert!(
        (lb - (norm(sub(p, a)) - BOUND_SLACK_M)).abs() < 1e-9,
        "{lb}"
    );
    // The bound is zero beside the leg and for a position on it.
    assert_eq!(leg_bound_m(a, a, p), 0.0);
}

// Derivation: the longest chord the bound is given for is 1,000 km. At that chord exactly it is
// still taken, with the foot of a point 10^9 m away abeam the first end at that end, so it is the
// distance less the bow margin and the slack. One metre longer, it is 0.
// REQ: OA-FLT-060
#[test]
fn the_longest_chord_keeps_its_bound_and_a_longer_one_gives_zero() {
    let far = [0.0, 1.0e9, 0.0];
    let start = [0.0, 0.0, 0.0];
    let s = LEG_LENGTH_FACTOR * BOUND_MAX_CHORD_M;
    let expect = 1.0e9 - s * s / (4.0 * R_MIN_M) - BOUND_SLACK_M;
    let at = leg_bound_m(far, start, [BOUND_MAX_CHORD_M, 0.0, 0.0]);
    assert!((at - expect).abs() < 1e-3, "{at}");
    let over = leg_bound_m(far, start, [BOUND_MAX_CHORD_M + 1.0, 0.0, 0.0]);
    assert_eq!(over, 0.0);
}
