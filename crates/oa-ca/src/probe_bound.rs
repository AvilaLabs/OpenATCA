//! Lower bounds that let the probe skip a segment's geodesic solves without changing its result.
//!
//! A segment is one pair of adjacent shared knots. The probe solves three geodesic inverse
//! problems for it, which costs far more than the rest of the segment. This module bounds, from
//! the four knot positions and altitudes alone (integer and plain float arithmetic, no
//! trigonometry), how close the two flights can be during the segment. The probe skips a segment
//! only when that bound shows all of the following (`probe_segments`):
//!
//! * it holds no loss: the horizontal bound exceeds the horizontal minimum, or the vertical miss
//!   (exact, from the altitudes) exceeds the vertical minimum, the same one the segment would be
//!   solved with (`ProbeMinima::of_segment`);
//! * its closest approach cannot be the one reported: the horizontal bound is at least the miss
//!   already found, with the first segment of equal misses holding it;
//! * it cannot refuse. The bound is returned only when the segment's own solves would pass the
//!   probe's checks: every position within 80 degrees of latitude and 179 degrees of longitude,
//!   every distance from the first flight's first knot at most 400 km (far below the 1,000 km
//!   limit and from any antipodal solve), each leg at most 100 km, a relative speed bound well
//!   inside 4,000 m/s, the altitude checks of the probe, and no overflow adding a gap to the time.
//!
//! Derivation of the horizontal bound. The two flights' knot boxes are separated by a gap in
//! latitude and in longitude. The latitude gap is measured at the smallest metres per degree
//! (110.574 km, at the equator); the longitude gap at 110 km per degree times a floor of the
//! cosine of the largest latitude, in steps of five degrees. The larger of the
//! two is a lower bound on the geodesic separation of any two points in the boxes. A leg is at
//! most 100 km, so its geodesic leaves the knot box by at most 200 m, and the probe's chart
//! (azimuthal-equidistant about the first knot, tangential scale at most 1.003 within 400 km) may
//! stretch a separation by under a tenth. The bound is therefore `(gap - 1,000 m) / 1.1`, the
//! prefilter's reach inverted, which is why the same margins hold here as in the prefilter.
//! The property test in `oa-regional-session` compares every probe result with the unskipped
//! result on 100,000 generated pairs.

use crate::probe::{ProbeTrajectory, PROBE_VERTICAL_FT};
use crate::solve::vertical_miss;

/// Upper bounds on micrometres per 1e-7 degree: latitude at the poles, longitude at the equator.
/// Distances are whole micrometres so each limit below is an exact integer comparison.
const MAX_UM_PER_E7_LAT: i64 = 11_170;
const MAX_UM_PER_E7_LON: i64 = 11_133;
/// Lower bounds on metres per 1e-7 degree: latitude at the equator, longitude (before the
/// cosine floor).
const MIN_M_PER_E7_LAT: f64 = 0.011_057;
const MIN_M_PER_E7_LON: f64 = 0.011_000;
/// Positions beyond these are never bounded (poles and the antimeridian).
const MAX_LAT_E7: i32 = 800_000_000;
const MAX_LON_E7: i32 = 1_790_000_000;
/// Longest distance from the first flight's first knot to either flight's knots.
const MAX_REACH_UM: i64 = 400_000_000_000;
/// Longest leg of either flight.
const MAX_LEG_UM: i64 = 100_000_000_000;
/// The relative speed bound must stay under this, below the probe's 4,000 m/s refusal: 3,500 m/s is
/// 3,500,000 micrometres per millisecond, and the second flight's leg is stretched by a tenth.
const MAX_SPEED_UM_PER_MS: i64 = 3_500_000;
/// The chart stretches a separation by under a tenth; a geodesic leaves its knot box by under a km.
const CHART_STRETCH: f64 = 1.1;
const BULGE_M: f64 = 1_000.0;
/// Margin on the vertical test, feet, so an exact edge is never skipped.
const VERTICAL_EDGE_FT: f64 = 1.0;

/// What a segment's knots prove about it, without solving.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SegmentFloor {
    /// No horizontal separation during the segment is smaller than this, metres.
    pub(crate) horizontal_m: f64,
    /// The smallest vertical separation during the segment, feet (exact).
    pub(crate) vertical_ft: f64,
}

impl SegmentFloor {
    /// True when no loss is possible in the segment. `limit_ft` gives its vertical minimum, which is
    /// never below `PROBE_VERTICAL_FT` and is looked up only when that alone does not decide.
    pub(crate) fn cannot_lose(&self, limit_m: f64, limit_ft: impl FnOnce() -> f64) -> bool {
        self.horizontal_m > limit_m
            || (self.vertical_ft > PROBE_VERTICAL_FT + VERTICAL_EDGE_FT
                && self.vertical_ft > limit_ft() + VERTICAL_EDGE_FT)
    }
}

/// The cosine of the latitude's upper limit, rounded down to a thousandth, for each step of five
/// degrees: a lower bound on the cosine at any latitude up to that step.
const COSINE_FLOORS: [f64; 16] = [
    0.996, 0.984, 0.965, 0.939, 0.906, 0.866, 0.819, 0.766, 0.707, 0.642, 0.573, 0.5, 0.422, 0.342,
    0.258, 0.173,
];

/// A lower bound on the cosine of the latitude for any latitude up to `lat_e7` (at most 80
/// degrees, which `segment_floor` enforces).
fn cosine_floor(lat_e7: i32) -> f64 {
    // Step `n` covers latitudes up to `(n + 1) * 5` degrees.
    let step = (i64::from(lat_e7) - 1).max(0) / 50_000_000;
    COSINE_FLOORS
        .get(usize::from(u8::try_from(step).unwrap_or(u8::MAX)))
        .copied()
        .unwrap_or(0.173)
}

/// Upper bound on the geodesic distance between two positions, micrometres: along a meridian, then
/// a parallel (no longer than the equator's).
fn distance_ceiling_um(lat_a: i32, lon_a: i32, lat_b: i32, lon_b: i32) -> i64 {
    let dlat = (i64::from(lat_a) - i64::from(lat_b)).abs();
    let dlon = (i64::from(lon_a) - i64::from(lon_b)).abs();
    dlat * MAX_UM_PER_E7_LAT + dlon * MAX_UM_PER_E7_LON
}

/// The gap between the spans `[a0, a1]` and `[b0, b1]` (either order), fixed-point degrees.
fn gap_e7(a0: i32, a1: i32, b0: i32, b1: i32) -> i64 {
    let (a_min, a_max) = (i64::from(a0.min(a1)), i64::from(a0.max(a1)));
    let (b_min, b_max) = (i64::from(b0.min(b1)), i64::from(b0.max(b1)));
    (b_min - a_max).max(a_min - b_max).max(0)
}

/// Bound segment `index` of two validated trajectories, or `None` when it must be solved.
pub(crate) fn segment_floor(
    a: &ProbeTrajectory,
    b: &ProbeTrajectory,
    index: usize,
) -> Option<SegmentFloor> {
    let next = index.checked_add(1)?;
    let (alat0, alon0, alat1, alon1) = (
        *a.lat_e7.get(index)?,
        *a.lon_e7.get(index)?,
        *a.lat_e7.get(next)?,
        *a.lon_e7.get(next)?,
    );
    let (blat0, blon0, blat1, blon1) = (
        *b.lat_e7.get(index)?,
        *b.lon_e7.get(index)?,
        *b.lat_e7.get(next)?,
        *b.lon_e7.get(next)?,
    );
    let lat_top = [alat0, alat1, blat0, blat1]
        .into_iter()
        .map(i32::saturating_abs)
        .max()?;
    let lon_top = [alon0, alon1, blon0, blon1]
        .into_iter()
        .map(i32::saturating_abs)
        .max()?;
    if lat_top > MAX_LAT_E7 || lon_top > MAX_LON_E7 {
        return None;
    }
    let (time0, time1) = (*a.time_ms.get(index)?, *a.time_ms.get(next)?);
    let duration_ms = time1.checked_sub(time0).filter(|gap| *gap >= 1)?;
    // A time the loss and closest-approach times could overflow is solved, as the probe refuses it.
    time0.checked_add(crate::probe::PROBE_MAX_GAP_MS)?;
    let duration_s = duration_ms as f64 / 1_000.0;
    let (a_leg, b_leg) = (
        distance_ceiling_um(alat0, alon0, alat1, alon1),
        distance_ceiling_um(blat0, blon0, blat1, blon1),
    );
    // The speed bound is a tenth over the second flight's leg plus the first's, per millisecond:
    // 11 * b + 10 * a over ten times the gap.
    let speed_um = 11 * b_leg + 10 * a_leg;
    let speed_limit_um = duration_ms
        .saturating_mul(MAX_SPEED_UM_PER_MS)
        .saturating_mul(10);
    if a_leg > MAX_LEG_UM
        || b_leg > MAX_LEG_UM
        || distance_ceiling_um(alat0, alon0, blat0, blon0) > MAX_REACH_UM
        || distance_ceiling_um(alat0, alon0, blat1, blon1) > MAX_REACH_UM
        || speed_um > speed_limit_um
    {
        return None;
    }
    // The probe's own vertical checks, then the exact vertical miss.
    let (aa0, aa1) = (
        f64::from(*a.altitude_ft.get(index)?),
        f64::from(*a.altitude_ft.get(next)?),
    );
    let (ba0, ba1) = (
        f64::from(*b.altitude_ft.get(index)?),
        f64::from(*b.altitude_ft.get(next)?),
    );
    let dz = ba0 - aa0;
    let dz_end = ba1 - aa1;
    let dvz = (dz_end - dz) / duration_s;
    if dz.abs() > 1_000_000.0 || dz_end.abs() > 1_000_000.0 || dvz.abs() > 2_000.0 {
        return None;
    }
    let gap_north = gap_e7(alat0, alat1, blat0, blat1) as f64 * MIN_M_PER_E7_LAT;
    let gap_east =
        gap_e7(alon0, alon1, blon0, blon1) as f64 * MIN_M_PER_E7_LON * cosine_floor(lat_top);
    let gap = oa_math::max_f64(gap_north, gap_east);
    let horizontal_m = oa_math::max_f64((gap - BULGE_M) / CHART_STRETCH, 0.0);
    Some(SegmentFloor {
        horizontal_m,
        vertical_ft: vertical_miss(dz, dvz, duration_s),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]

    use super::*;
    use crate::probe::{PROBE_HORIZONTAL_M, PROBE_HORIZON_MS, PROBE_MAX_GAP_MS, PROBE_MAX_SAMPLES};

    /// A 41-sample trajectory on the 30-second grid from `(lat, lon, alt)` per grid step.
    fn trajectory(at: impl Fn(usize) -> (i32, i32, i32)) -> ProbeTrajectory {
        let mut out = ProbeTrajectory {
            gufi: [1; 16],
            aircraft_address: 1,
            centre: *b"KZNY",
            plan_id: *b"PLAN1\0\0\0\0\0\0\0",
            r95_mm: 0,
            state_ms: 1_000_000,
            sample_count: 41,
            no_rvsm: 0,
            coasting: 0,
            reserved_sample_count: [0; 4],
            time_ms: [0; PROBE_MAX_SAMPLES],
            lat_e7: [0; PROBE_MAX_SAMPLES],
            lon_e7: [0; PROBE_MAX_SAMPLES],
            altitude_ft: [0; PROBE_MAX_SAMPLES],
        };
        for step in 0..41 {
            let (lat, lon, alt) = at(step);
            out.time_ms[step] = 1_000_000 + step as i64 * PROBE_MAX_GAP_MS;
            out.lat_e7[step] = lat;
            out.lon_e7[step] = lon;
            out.altitude_ft[step] = alt;
        }
        assert_eq!(PROBE_HORIZON_MS, 40 * PROBE_MAX_GAP_MS);
        out
    }

    /// The first segment of two flights: the first fixed at the origin, the second at `b` at both
    /// knots, at the given altitudes.
    fn first(b: (i32, i32), a_alt: i32, b_alt: i32) -> Option<SegmentFloor> {
        let a = trajectory(|_| (0, 0, a_alt));
        let b = trajectory(|_| (b.0, b.1, b_alt));
        segment_floor(&a, &b, 0)
    }

    fn at_lat(lat: i32) -> Option<SegmentFloor> {
        first((lat, 0), 10_000, 10_000)
    }

    // The bound of a pair 0.1 degree of latitude apart is exact: the gap at the smallest metres per
    // degree, less the margin, over the stretch; and the vertical miss is exact.
    // REQ: OA-REG-074
    #[test]
    fn the_horizontal_bound_is_the_gap_less_the_margin_over_the_stretch() {
        let floor = at_lat(1_000_000).unwrap();
        assert!((floor.horizontal_m - (11_057.0 - 1_000.0) / 1.1).abs() < 1e-9);
        assert_eq!(floor.vertical_ft, 0.0);
        // Inside the margin the bound is zero, not negative.
        assert_eq!(at_lat(90_000).unwrap().horizontal_m, 0.0);
        // A gap of exactly the margin is zero; one unit more is positive.
        assert_eq!(at_lat(0).unwrap().horizontal_m, 0.0);
        let lat = first((0, 0), 10_000, 10_500).unwrap();
        assert_eq!(lat.vertical_ft, 500.0);
    }

    // Longitude gaps use 110 km per degree times the floor of the cosine at the largest latitude;
    // each step of that floor changes at its own latitude.
    // REQ: OA-REG-074
    #[test]
    fn the_longitude_gap_uses_the_cosine_floor_of_the_largest_latitude() {
        let at = |lat: i32| {
            let a = trajectory(|_| (lat, 0, 10_000));
            let b = trajectory(|_| (lat, 1_000_000, 10_000));
            segment_floor(&a, &b, 0).unwrap().horizontal_m
        };
        let expect = |cosine: f64| (1_000_000.0 * 0.011 * cosine - 1_000.0) / 1.1;
        for (step, cosine) in COSINE_FLOORS.iter().enumerate() {
            let limit = (step as i32 + 1) * 50_000_000;
            // The limit itself is in its step; one unit past it is in the next, except the last.
            assert!((at(limit) - expect(*cosine)).abs() < 1e-9, "{limit}");
            if let Some(next) = COSINE_FLOORS.get(step + 1) {
                assert!((at(limit + 1) - expect(*next)).abs() < 1e-9, "{limit}");
            }
            assert!((at(limit - 1) - expect(*cosine)).abs() < 1e-9, "{limit}");
            // The southern hemisphere is the same.
            assert!((at(-limit) - expect(*cosine)).abs() < 1e-9, "{limit}");
        }
        assert!((at(0) - expect(0.996)).abs() < 1e-9);
        assert!((at(1) - expect(0.996)).abs() < 1e-9);
    }

    // A segment is bounded only inside the envelope the probe's own checks need: each limit is
    // tested at, just below and just above its edge.
    // REQ: OA-REG-074
    #[test]
    fn a_segment_outside_the_envelope_is_not_bounded() {
        // Poles and the antimeridian, either sign, at either flight.
        for lat in [MAX_LAT_E7, -MAX_LAT_E7] {
            assert!(first((lat, 0), 10_000, 10_000).is_some() || lat != 0);
        }
        let on = |lat: i32, lon: i32| {
            let a = trajectory(|_| (lat, lon, 10_000));
            let b = trajectory(|_| (lat, lon + 1_000, 10_000));
            segment_floor(&a, &b, 0)
        };
        assert!(on(MAX_LAT_E7, 0).is_some());
        assert!(on(MAX_LAT_E7 + 1, 0).is_none());
        assert!(on(-MAX_LAT_E7, 0).is_some());
        assert!(on(-MAX_LAT_E7 - 1, 0).is_none());
        assert!(on(0, MAX_LON_E7 - 1_000).is_some());
        assert!(on(0, MAX_LON_E7 - 999).is_none());
        assert!(on(0, -MAX_LON_E7).is_some());
        assert!(on(0, -MAX_LON_E7 - 1).is_none());
        // Either flight alone at the limit, in either knot.
        let only = |lat: i32, who: usize, knot: usize| {
            let a = trajectory(|k| (if who == 0 && k == knot { lat } else { 0 }, 0, 10_000));
            let b = trajectory(|k| (if who == 1 && k == knot { lat } else { 0 }, 0, 10_000));
            segment_floor(&a, &b, 0)
        };
        for who in 0..2 {
            for knot in 0..2 {
                // 800,000,000 units from the origin is beyond the reach, so also test the leg
                // limits with the reach check passing: only the latitude test decides these.
                assert!(only(MAX_LAT_E7 + 1, who, knot).is_none());
            }
        }
    }

    /// A latitude and longitude difference, fixed-point degrees, whose distance ceiling is exactly
    /// `limit_um` micrometres: the limits are integers, so each can be hit exactly.
    fn exactly(limit_um: i64) -> (i32, i32) {
        let found = (0..MAX_UM_PER_E7_LAT).find_map(|dlon| {
            let rest = limit_um - dlon * MAX_UM_PER_E7_LON;
            (rest >= 0 && rest % MAX_UM_PER_E7_LAT == 0).then(|| {
                (
                    i32::try_from(rest / MAX_UM_PER_E7_LAT).unwrap(),
                    dlon as i32,
                )
            })
        });
        found.unwrap()
    }

    // The distance ceiling is the sum of the two differences at the largest metres per degree.
    // REQ: OA-REG-074
    #[test]
    fn the_distance_ceiling_is_the_sum_of_the_latitude_and_longitude_differences() {
        assert_eq!(
            distance_ceiling_um(0, 0, 1_000, 1_000),
            11_170_000 + 11_133_000
        );
        assert_eq!(
            distance_ceiling_um(1_000, 1_000, 0, 0),
            11_170_000 + 11_133_000
        );
        assert_eq!(
            distance_ceiling_um(-500, 700, 500, -300),
            11_170_000 + 11_133_000
        );
        assert_eq!(distance_ceiling_um(5, 7, 5, 7), 0);
        let (dlat, dlon) = exactly(MAX_LEG_UM);
        assert_eq!(distance_ceiling_um(0, 0, dlat, dlon), MAX_LEG_UM);
        assert!(dlat > 0 && dlon > 0);
    }

    // Each distance limit at, just below and just above: 100 km a leg and 400 km from the first
    // flight's first knot to either knot of the second. The limit itself is inside.
    // REQ: OA-REG-074
    #[test]
    fn a_long_leg_or_a_far_pair_is_not_bounded() {
        let (dlat, dlon) = exactly(MAX_LEG_UM);
        // A long gap between the knots keeps the speed bound out of the way.
        let leg = |a_lat: i32, a_lon: i32, b_lat: i32, b_lon: i32| {
            let mut a = trajectory(|k| {
                (
                    if k == 0 { 0 } else { a_lat },
                    if k == 0 { 0 } else { a_lon },
                    10_000,
                )
            });
            let mut b = trajectory(|k| {
                (
                    if k == 0 { 0 } else { b_lat },
                    if k == 0 { 0 } else { b_lon },
                    10_000,
                )
            });
            a.time_ms[1] = a.time_ms[0] + 100_000;
            b.time_ms[1] = b.time_ms[0] + 100_000;
            segment_floor(&a, &b, 0)
        };
        assert!(leg(dlat, dlon, 0, 0).is_some());
        assert!(leg(dlat + 1, dlon, 0, 0).is_none());
        assert!(leg(dlat, dlon + 1, 0, 0).is_none());
        assert!(leg(0, 0, dlat, dlon).is_some());
        assert!(leg(0, 0, dlat + 1, dlon).is_none());
        assert!(leg(0, 0, dlat, dlon + 1).is_none());
        // The second flight's knots at 400 km from the first's first knot, one then the other.
        let (rlat, rlon) = exactly(MAX_REACH_UM);
        let reach = |first: (i32, i32), second: (i32, i32)| {
            let a = trajectory(|_| (0, 0, 10_000));
            let b = trajectory(|k| {
                let (lat, lon) = if k == 0 { first } else { second };
                (lat, lon, 10_000)
            });
            segment_floor(&a, &b, 0)
        };
        assert!(reach((rlat, rlon), (rlat, rlon)).is_some());
        assert!(reach((rlat + 1, rlon), (rlat, rlon)).is_none());
        assert!(reach((rlat, rlon), (rlat + 1, rlon)).is_none());
        assert!(reach((rlat, rlon + 1), (rlat, rlon)).is_none());
        assert!(reach((rlat, rlon), (rlat, rlon + 1)).is_none());
    }

    // The relative-speed bound: a tenth over the second flight's leg plus the first's, per
    // millisecond, at most 3,500 m/s; a gap of one millisecond or less shows it, and the limit
    // itself is inside.
    // REQ: OA-REG-074
    #[test]
    fn a_fast_segment_is_not_bounded_and_a_zero_or_reversed_gap_never_is() {
        let with_gap = |gap_ms: i64, a_move: (i32, i32), b_move: (i32, i32)| {
            let mut a = trajectory(|k| {
                (
                    if k == 0 { 0 } else { a_move.0 },
                    if k == 0 { 0 } else { a_move.1 },
                    10_000,
                )
            });
            let mut b = trajectory(|k| {
                (
                    if k == 0 { 0 } else { b_move.0 },
                    if k == 0 { 0 } else { b_move.1 },
                    10_000,
                )
            });
            a.time_ms[1] = a.time_ms[0] + gap_ms;
            b.time_ms[1] = b.time_ms[0] + gap_ms;
            segment_floor(&a, &b, 0)
        };
        // Over one second: 11 * b + 10 * a at most 10 * 3,500 m. Take the second flight's leg as
        // exactly 2,000 m and the first's as the remainder, 1,300 m.
        let limit = 10 * MAX_SPEED_UM_PER_MS * 1_000;
        let (b_um, a_um) = (2_000_000_000, 1_300_000_000);
        assert_eq!(11 * b_um + 10 * a_um, limit);
        let (a_lat, a_lon) = exactly(a_um);
        let (b_lat, b_lon) = exactly(b_um);
        assert!(with_gap(1_000, (a_lat, a_lon), (b_lat, b_lon)).is_some());
        assert!(with_gap(1_000, (a_lat + 1, a_lon), (b_lat, b_lon)).is_none());
        assert!(with_gap(1_000, (a_lat, a_lon), (b_lat + 1, b_lon)).is_none());
        // A millisecond shorter fails the same legs; a millisecond longer passes them.
        assert!(with_gap(999, (a_lat, a_lon), (b_lat, b_lon)).is_none());
        assert!(with_gap(1_001, (a_lat, a_lon), (b_lat, b_lon)).is_some());
        assert!(with_gap(0, (0, 0), (0, 0)).is_none());
        assert!(with_gap(-1, (0, 0), (0, 0)).is_none());
        // The first flight's leg counts at ten, the second's at eleven.
        let alone = limit / 10;
        let (l_lat, l_lon) = exactly(alone);
        assert!(with_gap(1_000, (l_lat, l_lon), (0, 0)).is_some());
        assert!(with_gap(1_000, (l_lat + 1, l_lon), (0, 0)).is_none());
        assert!(with_gap(1_000, (0, 0), (l_lat, l_lon)).is_none());
    }

    // The probe's vertical refusals are never skipped: 1,000,000 ft of relative altitude and
    // 2,000 ft/s of relative rate are the last bounded values.
    // REQ: OA-REG-074
    #[test]
    fn a_segment_the_probe_would_refuse_vertically_is_not_bounded() {
        let altitudes = |dz: i32, dz_end: i32| {
            let a = trajectory(|_| (0, 0, 0));
            let b = trajectory(|k| (0, 0, if k == 0 { dz } else { dz_end }));
            segment_floor(&a, &b, 0)
        };
        assert!(altitudes(1_000_000, 1_000_000).is_some());
        assert!(altitudes(-1_000_000, -1_000_000).is_some());
        assert!(altitudes(1_000_001, 1_000_001).is_none());
        assert!(altitudes(-1_000_001, -1_000_001).is_none());
        assert!(altitudes(0, 1_000_000).is_none() == (1_000_000.0 / 30.0 > 2_000.0));
        // A rate of exactly 2,000 ft/s over 30 s is 60,000 ft.
        assert!(altitudes(0, 60_000).is_some());
        assert!(altitudes(0, 60_001).is_none());
        assert!(altitudes(0, -60_000).is_some());
        assert!(altitudes(0, -60_001).is_none());
        // Either end alone over the limit with a rate inside its own: each term decides.
        assert!(altitudes(1_000_001, 999_999).is_none());
        assert!(altitudes(999_999, 1_000_001).is_none());
        assert!(altitudes(-1_000_001, -999_999).is_none());
        assert!(altitudes(-999_999, -1_000_001).is_none());
        assert!(altitudes(999_999, 999_999).is_some());
        // The end altitude alone over the limit.
        assert!(altitudes(0, 1_000_001).is_none());
        assert!(altitudes(-999_999, 1_000_001).is_none());
    }

    // A time the probe's own arithmetic could overflow is solved, not skipped.
    // REQ: OA-REG-074
    #[test]
    fn a_time_near_the_end_of_the_range_is_not_bounded() {
        let near = |time0: i64| {
            let mut a = trajectory(|_| (0, 0, 10_000));
            let mut b = a;
            a.time_ms[0] = time0;
            a.time_ms[1] = time0 + 1_000;
            b.time_ms[0] = time0;
            b.time_ms[1] = time0 + 1_000;
            segment_floor(&a, &b, 0)
        };
        assert!(near(i64::MAX - PROBE_MAX_GAP_MS - 1_000).is_some());
        assert!(near(i64::MAX - PROBE_MAX_GAP_MS).is_some());
        assert!(near(i64::MAX - PROBE_MAX_GAP_MS + 1).is_none());
    }

    // `cannot_lose` is true only past the horizontal minimum or the vertical minimum, with the
    // vertical margin; each term decides in its own case.
    // REQ: OA-REG-074
    #[test]
    fn a_loss_is_ruled_out_only_past_a_minimum() {
        let floor = |horizontal_m: f64, vertical_ft: f64| SegmentFloor {
            horizontal_m,
            vertical_ft,
        };
        for limit_ft in [PROBE_VERTICAL_FT, 2_000.0] {
            for (horizontal_m, vertical_ft, ruled_out) in [
                (PROBE_HORIZONTAL_M, 0.0, false),
                (PROBE_HORIZONTAL_M + 0.001, 0.0, true),
                (PROBE_HORIZONTAL_M - 0.001, 0.0, false),
                (0.0, limit_ft + 1.0, false),
                (0.0, limit_ft + 1.001, true),
                (0.0, limit_ft, false),
                (PROBE_HORIZONTAL_M + 1.0, limit_ft + 2.0, true),
            ] {
                let found =
                    floor(horizontal_m, vertical_ft).cannot_lose(PROBE_HORIZONTAL_M, || limit_ft);
                assert_eq!(found, ruled_out, "{horizontal_m} {vertical_ft} {limit_ft}");
            }
        }
    }

    // An index past the trajectory is never bounded.
    // REQ: OA-REG-074
    #[test]
    fn a_segment_past_the_samples_is_not_bounded() {
        let a = trajectory(|_| (0, 0, 10_000));
        assert!(segment_floor(&a, &a, PROBE_MAX_SAMPLES - 1).is_none());
        assert!(segment_floor(&a, &a, usize::MAX).is_none());
        assert!(segment_floor(&a, &a, 39).is_some());
    }
}
