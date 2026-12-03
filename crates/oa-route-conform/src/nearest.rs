//! The distance from a position to the whole route polyline, on the WGS-84 ellipsoid.
//!
//! Built only on `oa_geo`'s geodesic inverse and direct solutions. The foot of the
//! perpendicular on a leg is found by the step `s <- s + d cos(theta)`, where `d` is the
//! distance from the point at `s` to the position and `theta` the angle between the leg's
//! direction there and the direction to the position. It is the iteration `oa-geo` uses for
//! its own boundary work, kept here because `oa-geo` does not export it.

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
    /// Geodesic solutions (direct and inverse) taken to find it: the work done, at most
    /// [`max_solutions`] for a route of that many points.
    pub solutions: u32,
}

/// The most geodesic solutions [`nearest_on_route`] can take for a route of `points` points:
/// one to the first point, then two per leg and `FOOT_STEPS` direct and inverse pairs per leg.
pub const fn max_solutions(points: usize) -> usize {
    1 + points.saturating_sub(1) * (2 + 2 * FOOT_STEPS)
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

/// The nearest point of the whole polyline `route` to `p`, not only of one leg. `None` when
/// `route` has fewer than two points or a geodesic solution fails (not expected for any valid
/// points). A leg of zero length (a repeated point) is a point, and a route whose first (last)
/// leg has zero length has no first (last) leg to be behind (beyond): its positions are `Along`.
/// A position exactly at the
/// first (last) point is `Along`, never before (past) it. At most `route.len()` position
/// solutions, `route.len() - 1` leg solutions and `FOOT_STEPS` direct and inverse solutions per
/// leg are taken; a distance above 1000 km from the route may be above the true distance (the
/// foot search is only exact for the short offsets a lateral limit is about).
pub fn nearest_on_route(ell: &Ellipsoid, route: &[LatLon], p: LatLon) -> Option<Nearest> {
    let last = route.len().checked_sub(1)?;
    if last == 0 {
        return None;
    }
    let mut da = ell.inverse(*route.first()?, p).ok()?;
    let mut best = Nearest {
        distance_m: da.distance_m,
        place: Place::Along,
        solutions: 1,
    };
    for (i, pair) in route.windows(2).enumerate() {
        let (a, b) = (*pair.first()?, *pair.get(1)?);
        let db = ell.inverse(b, p).ok()?;
        let leg = ell.inverse(a, b).ok()?;
        best.solutions += 2;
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
                let (d, solutions) = foot_distance(ell, a, p, &leg, &da)?;
                best.solutions += solutions;
                if is_less(d, best.distance_m) {
                    best = Nearest {
                        distance_m: d,
                        place: Place::Along,
                        ..best
                    };
                }
            }
        }
        if is_less(db.distance_m, best.distance_m) {
            best = Nearest {
                distance_m: db.distance_m,
                place: at_end,
                ..best
            };
        }
        da = db;
    }
    Some(best)
}
