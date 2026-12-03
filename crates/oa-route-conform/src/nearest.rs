//! The distance from a position to the whole route polyline, on the WGS-84 ellipsoid.
//!
//! Built only on `oa_geo`'s geodesic inverse and direct solutions. The foot of the
//! perpendicular on a leg is found by the step `s <- s + d cos(theta)`, where `d` is the
//! distance from the point at `s` to the position and `theta` the angle between the leg's
//! direction there and the direction to the position. It is the iteration `oa-geo` uses for
//! its own boundary work, kept here because `oa-geo` does not export it.

use crate::MAX_ROUTE_POINTS;
use core::cmp::Ordering;
use oa_geo::{Ellipsoid, Inverse, LatLon};

/// The most steps taken to find one foot. The step converges quadratically for any offset of
/// interest here (a lateral limit is at most `MAX_LIMIT_M`); an offset so long that it does not
/// settle returns the distance from the last point tried, which is never below the true minimum.
pub const FOOT_STEPS: usize = 40;

/// A step shorter than this many metres ends the search for a foot. The distance from the last
/// point tried then differs from the true minimum by far less than a micrometre (second order).
pub const FOOT_TOL_M: f64 = 1e-6;

/// Where the nearest point of the route lies along it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The nearest point is the first point and the position lies behind the first leg.
    BeforeStart,
    /// The nearest point is a point of the route, or on a leg between two.
    Along,
    /// The nearest point is the last point and the position lies beyond the last leg.
    PastEnd,
}

/// The nearest point of the whole route.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: a per-call result, size guard waived
pub struct Nearest {
    /// Geodesic distance in metres to the nearest point of the route.
    pub distance_m: f64,
    /// Where along the route that point is.
    pub place: Place,
    /// Which candidate it is: `2 j` for point `j` of the route, `2 i + 1` for the inside of leg
    /// `i`. Of equal distances the lowest wins.
    pub candidate: usize,
    /// Geodesic solutions (direct and inverse) taken to find it: the work done, at most
    /// [`max_solutions`] for a route of that many points.
    pub solutions: u32,
}

/// The most geodesic solutions [`nearest_on_route`] can take for a route of `points` points:
/// one to each point, then one per leg and `FOOT_STEPS` direct and inverse pairs per leg.
pub const fn max_solutions(points: usize) -> usize {
    points + points.saturating_sub(1) * (1 + 2 * FOOT_STEPS)
}

/// `a < b` by `oa_math`'s order, as RULESET B8 asks for a float order.
fn is_less(a: f64, b: f64) -> bool {
    oa_math::cmp_canon_f64(a, b) == Ordering::Less
}

/// `d cos(theta)` for the offset `inv` (from a point on a leg to the position) against the
/// leg's azimuth `leg_azimuth_deg` at that point: positive when the position is ahead.
fn along_m(inv: &Inverse, leg_azimuth_deg: f64) -> f64 {
    inv.distance_m * oa_math::cos((inv.azimuth1_deg - leg_azimuth_deg).to_radians())
}

/// The distance from `p` to the geodesic leg `a` to `b`, which has the inverse solution `leg`
/// and for which `da` is the inverse solution from `a` to `p`. The foot is inside the leg.
fn foot_distance(
    ell: &Ellipsoid,
    a: LatLon,
    p: LatLon,
    leg: &Inverse,
    da: &Inverse,
) -> Option<(f64, u32)> {
    let mut s = oa_math::clamp_f64(along_m(da, leg.azimuth1_deg), 0.0, leg.distance_m);
    let mut d = da.distance_m;
    let mut solutions = 0;
    for _ in 0..FOOT_STEPS {
        solutions += 2;
        let q = ell.direct(a, leg.azimuth1_deg, s).ok()?;
        let inv = ell.inverse(q.position, p).ok()?;
        let g = along_m(&inv, q.azimuth2_deg);
        d = inv.distance_m;
        if is_less(g.abs(), FOOT_TOL_M) {
            break;
        }
        s = oa_math::clamp_f64(s + g, 0.0, leg.distance_m);
    }
    Some((d, solutions))
}

/// The smallest radius of curvature of any normal section of WGS-84 is the meridian radius at
/// the equator, `a (1 - e^2)` = 6 335 439 m. A geodesic's curvature is that of a normal section
/// at most, so it is at most `1 / R_MIN_M` with this slightly smaller radius.
const R_MIN_M: f64 = 6.3e6;

/// The cheap lower bound holds for legs whose chord is at most this long (1000 km); for a longer
/// leg the bound is 0 and the leg is always solved exactly.
pub const BOUND_MAX_CHORD_M: f64 = 1.0e6;

/// The geodesic of a leg is at most this many times its chord, for a chord within
/// [`BOUND_MAX_CHORD_M`] (the true ratio is under 1.002; tested).
pub const LEG_LENGTH_FACTOR: f64 = 1.01;

/// Taken off every bound, metres: covers the rounding of the 3-D coordinates (under 1e-7 m) and
/// the geodesic solver's own error (nanometres), so a bound never exceeds the solver's answer.
pub const BOUND_SLACK_M: f64 = 1e-3;

type V3 = [f64; 3];

/// The 3-D (earth-fixed) coordinates in metres of a point on the ellipsoid.
pub fn ecef(ell: &Ellipsoid, p: LatLon) -> V3 {
    let f = ell.flattening();
    let e2 = f * (2.0 - f);
    let (sp, cp) = oa_math::sin_cos(p.lat().to_radians());
    let (sl, cl) = oa_math::sin_cos(p.lon().to_radians());
    let n = ell.equatorial_radius() / oa_ieee::sqrt(1.0 - e2 * sp * sp);
    [n * cp * cl, n * cp * sl, n * (1.0 - e2) * sp]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: V3) -> f64 {
    oa_ieee::sqrt(dot(a, a))
}

/// A lower bound in metres on the geodesic distance between two points, from their 3-D chord: a
/// geodesic is never shorter than the straight line. `ep` and `eq` are their [`ecef`] points.
pub fn point_bound_m(ep: V3, eq: V3) -> f64 {
    oa_math::max_f64(0.0, norm(sub(ep, eq)) - BOUND_SLACK_M)
}

/// A lower bound in metres on the geodesic distance from the point `ep` to ANY point of the
/// geodesic leg whose end points are `ea` and `eb` (all [`ecef`] points).
///
/// The straight-line distance from `ep` to a point of the leg is at least the distance to the
/// chord segment minus how far the leg bows away from its chord. The leg's curvature is at most
/// `1 / R_MIN_M`, so for length `s` it bows by at most `s^2 / (8 R_MIN_M)`; the margin used is
/// twice that, `s^2 / (4 R_MIN_M)`, with `s` taken as `LEG_LENGTH_FACTOR` times the chord. The
/// geodesic distance is at least the straight-line one. For a chord over `BOUND_MAX_CHORD_M` the
/// bound is 0.
pub fn leg_bound_m(ep: V3, ea: V3, eb: V3) -> f64 {
    let ab = sub(eb, ea);
    let chord = norm(ab);
    if chord > BOUND_MAX_CHORD_M {
        return 0.0;
    }
    let len2 = dot(ab, ab);
    let ap = sub(ep, ea);
    let t = if len2 > 0.0 {
        oa_math::clamp_f64(dot(ap, ab) / len2, 0.0, 1.0)
    } else {
        0.0
    };
    let foot = [ab[0] * t, ab[1] * t, ab[2] * t];
    let seg = norm(sub(ap, foot));
    let s = LEG_LENGTH_FACTOR * chord;
    let margin = s * s / (4.0 * R_MIN_M);
    oa_math::max_f64(0.0, seg - margin - BOUND_SLACK_M)
}

/// The route's exact solutions, taken once each and kept for the search.
struct Search<'a> {
    ell: &'a Ellipsoid,
    route: &'a [LatLon],
    p: LatLon,
    vertex: [Option<Inverse>; MAX_ROUTE_POINTS],
    leg: [Option<Inverse>; MAX_ROUTE_POINTS],
    solutions: u32,
}

impl Search<'_> {
    /// The inverse solution from route point `j` to the position.
    fn vertex(&mut self, j: usize) -> Option<Inverse> {
        if let Some(Some(v)) = self.vertex.get(j) {
            return Some(*v);
        }
        let v = self.ell.inverse(*self.route.get(j)?, self.p).ok()?;
        self.solutions += 1;
        *self.vertex.get_mut(j)? = Some(v);
        Some(v)
    }

    /// The inverse solution along leg `i`.
    fn leg(&mut self, i: usize) -> Option<Inverse> {
        if let Some(Some(v)) = self.leg.get(i) {
            return Some(*v);
        }
        let v = self
            .ell
            .inverse(*self.route.get(i)?, *self.route.get(i + 1)?)
            .ok()?;
        self.solutions += 1;
        *self.leg.get_mut(i)? = Some(v);
        Some(v)
    }

    /// The distance of candidate `key`, if it has one: a point always, the inside of a leg only
    /// when the position is ahead of the leg's start and behind its end.
    fn candidate(&mut self, key: usize) -> Option<Option<f64>> {
        let i = key / 2;
        if key % 2 == 0 {
            return Some(Some(self.vertex(i)?.distance_m));
        }
        let leg = self.leg(i)?;
        let da = self.vertex(i)?;
        let db = self.vertex(i + 1)?;
        let live = is_less(0.0, leg.distance_m);
        if !live {
            return Some(None);
        }
        let ahead = !oa_math::is_sign_negative_canon_f64(along_m(&da, leg.azimuth1_deg));
        if !(ahead && oa_math::is_sign_negative_canon_f64(along_m(&db, leg.azimuth2_deg))) {
            return Some(None);
        }
        let a = *self.route.get(i)?;
        let (d, n) = foot_distance(self.ell, a, self.p, &leg, &da)?;
        self.solutions += n;
        Some(Some(d))
    }

    /// Before the first or past the last point, once the winner is known.
    fn place(&mut self, key: usize, last: usize) -> Option<Place> {
        if key == 0 {
            let leg = self.leg(0)?;
            let g0 = along_m(&self.vertex(0)?, leg.azimuth1_deg);
            if leg.distance_m > 0.0 && g0 < 0.0 {
                return Some(Place::BeforeStart);
            }
        } else if key == 2 * last {
            let leg = self.leg(last - 1)?;
            let g1 = along_m(&self.vertex(last)?, leg.azimuth2_deg);
            if leg.distance_m > 0.0 && g1 > 0.0 {
                return Some(Place::PastEnd);
            }
        }
        Some(Place::Along)
    }
}

/// Whether `(d, key)` beats `(bd, bkey)`: nearer, or as near and earlier in the route.
fn beats(d: f64, key: usize, bd: f64, bkey: usize) -> bool {
    match oa_math::cmp_canon_f64(d, bd) {
        Ordering::Less => true,
        Ordering::Equal => key < bkey,
        Ordering::Greater => false,
    }
}

/// The nearest point of the whole polyline `route` to `p`, not only of one leg. `None` when
/// `route` has fewer than two points, more than `MAX_ROUTE_POINTS`, or a geodesic solution fails
/// (not expected for any valid points).
///
/// The candidates are the route's points and the inside of each leg (where the position is
/// ahead of the leg's start and behind its end, the foot of the perpendicular). Each has a cheap
/// proven lower bound ([`point_bound_m`], [`leg_bound_m`]); they are solved exactly nearest bound
/// first, and the search stops when the next bound is over the best exact distance. So the
/// answer is the one an exact solution of every candidate would give, bit for bit, with the
/// lowest candidate winning a tie. A leg of zero length is a point. A route whose first (last)
/// leg has zero length has no first (last) leg to be behind (beyond): its positions are `Along`.
/// A position exactly at the first (last) point is `Along`.
///
/// A distance over 1000 km from the route may be above the true one: the foot search is only
/// exact for short offsets. Any such distance is far over every lateral limit plus r95
/// (`MAX_LIMIT_M` each), so the judgement is the same.
pub fn nearest_on_route(ell: &Ellipsoid, route: &[LatLon], p: LatLon) -> Option<Nearest> {
    let n = route.len();
    if !(2..=MAX_ROUTE_POINTS).contains(&n) {
        return None;
    }
    let ep = ecef(ell, p);
    let mut e = [[0.0; 3]; MAX_ROUTE_POINTS];
    for (slot, q) in e.iter_mut().zip(route) {
        *slot = ecef(ell, *q);
    }
    // bound[k] for candidate k: 2 j for point j, 2 i + 1 for leg i; unused slots are infinite.
    let mut bound = [f64::INFINITY; 2 * MAX_ROUTE_POINTS];
    for j in 0..n {
        *bound.get_mut(2 * j)? = point_bound_m(ep, *e.get(j)?);
    }
    for i in 0..n - 1 {
        *bound.get_mut(2 * i + 1)? = leg_bound_m(ep, *e.get(i)?, *e.get(i + 1)?);
    }
    let mut s = Search {
        ell,
        route,
        p,
        vertex: [None; MAX_ROUTE_POINTS],
        leg: [None; MAX_ROUTE_POINTS],
        solutions: 0,
    };
    let mut best: Option<(f64, usize)> = None;
    loop {
        let mut next: Option<(f64, usize)> = None;
        for (k, b) in bound.iter().enumerate() {
            if b.is_finite() && next.is_none_or(|(nb, _)| is_less(*b, nb)) {
                next = Some((*b, k));
            }
        }
        let Some((nb, nk)) = next else {
            break;
        };
        if let Some((bd, _)) = best {
            if is_less(bd, nb) {
                break;
            }
        }
        *bound.get_mut(nk)? = f64::INFINITY;
        if let Some(d) = s.candidate(nk)? {
            if best.is_none_or(|(bd, bk)| beats(d, nk, bd, bk)) {
                best = Some((d, nk));
            }
        }
    }
    let (distance_m, candidate) = best?;
    let place = s.place(candidate, n - 1)?;
    Some(Nearest {
        distance_m,
        place,
        candidate,
        solutions: s.solutions,
    })
}

#[cfg(test)]
mod tests;
