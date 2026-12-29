//! First-slice conflict probe over caller-aligned shared-trajectory samples.
//!
//! The probe does not forecast aircraft motion. Its caller supplies the positions emitted by
//! the shared issue-time predictor; each adjacent pair of knots is joined by the straight-line
//! segment used by `solve`. The result is bounded to 20 minutes.
//!
//! The horizontal minimum is a constant, 5 NM at every place, a 3 NM area too. The vertical one is
//! that of the caller's conflict-alert volumes for each segment, at least 1,000 ft
//! ([`ProbeMinima`]). Neither constant is a facility minimum or an operational claim.

use oa_geo::{wgs84, LatLon};

use crate::probe_bound::{segment_floor, SegmentFloor};
use crate::probe_minima::ProbeMinima;
use crate::solve::{
    closest_time, horizontal_miss, horizontal_span, meet, vertical_miss, vertical_span,
};

pub const PROBE_MAX_SAMPLES: usize = 553;
pub const PROBE_HORIZON_MS: i64 = 1_200_000;
pub const PROBE_MAX_GAP_MS: i64 = 30_000;
pub const PROBE_HORIZONTAL_M: f64 = 9_260.0;

/// The horizontal separation under which a pair is in loss, metres: the fixed value widened by the
/// position radius of each flight, so a track that has coasted, and is less certain, is given a
/// wider berth (OA-REG-073).
pub fn horizontal_limit_m(a: &ProbeTrajectory, b: &ProbeTrajectory) -> f64 {
    PROBE_HORIZONTAL_M + f64::from(a.r95_mm) / 1_000.0 + f64::from(b.r95_mm) / 1_000.0
}
/// The vertical minimum where the volumes of [`ProbeMinima`] give no larger one, feet.
pub const PROBE_VERTICAL_FT: f64 = 1_000.0;
pub const NO_PROBE_TIME_MS: i64 = i64::MIN;
pub const NO_PROBE_DISTANCE_M: f64 = -1.0;
pub const NO_PROBE_VERTICAL_FT: f64 = -1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ProbeStatus {
    Clear = 0,
    Loss = 1,
    Unavailable = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ProbeRefusal {
    None = 0,
    SameAircraft = 1,
    InvalidIdentity = 2,
    InvalidTimeAxis = 3,
    InvalidPosition = 4,
    UnknownAltitude = 5,
    ProjectionOutOfBounds = 6,
}

/// Shared-predictor samples in structure-of-arrays form. Capacity is the union of 41 uniform
/// 30-second samples and up to 256 actual route vertices from each flight. Times are absolute
/// Unix milliseconds, positions are degrees × 1e7, altitude feet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct ProbeTrajectory {
    pub gufi: [u8; 16],
    pub aircraft_address: u32,
    pub centre: [u8; 4],
    pub plan_id: [u8; 12],
    /// The tracker's 95 percent position radius of the flight at the cutoff, millimetres. Two
    /// flights are in horizontal loss within [`PROBE_HORIZONTAL_M`] plus both radii
    /// ([`horizontal_limit_m`]); the caller refuses a flight that has none.
    pub r95_mm: u32,
    pub state_ms: i64,
    pub sample_count: u16,
    /// 1 when the flight's center states an equipment suffix with no RVSM (OA-CA-008).
    pub no_rvsm: u8,
    /// Nonzero: its track is coasting or uncertain, and its pairs' vertical minimum is wider by
    /// conflict alert's allowance.
    pub coasting: u8,
    pub reserved_sample_count: [u8; 4],
    pub time_ms: [i64; PROBE_MAX_SAMPLES],
    pub lat_e7: [i32; PROBE_MAX_SAMPLES],
    pub lon_e7: [i32; PROBE_MAX_SAMPLES],
    pub altitude_ft: [i32; PROBE_MAX_SAMPLES],
}
const _: () = assert!(core::mem::size_of::<ProbeTrajectory>() == 11_120);

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct ProbeResult {
    pub status: ProbeStatus,
    pub refusal: ProbeRefusal,
    pub examined_segments: u16,
    pub reserved_header: [u8; 4],
    pub first_gufi: [u8; 16],
    pub first_aircraft_address: u32,
    pub second_gufi: [u8; 16],
    pub second_aircraft_address: u32,
    pub first_loss_ms: i64,
    pub cpa_ms: i64,
    pub cpa_horizontal_m: f64,
    pub cpa_vertical_ft: f64,
    pub reserved_tail: [u8; 8],
}
const _: () = assert!(core::mem::size_of::<ProbeResult>() == 88);

fn result(
    a: &ProbeTrajectory,
    b: &ProbeTrajectory,
    status: ProbeStatus,
    refusal: ProbeRefusal,
) -> ProbeResult {
    ProbeResult {
        status,
        refusal,
        examined_segments: 0,
        reserved_header: [0; 4],
        first_gufi: a.gufi,
        first_aircraft_address: a.aircraft_address,
        second_gufi: b.gufi,
        second_aircraft_address: b.aircraft_address,
        first_loss_ms: NO_PROBE_TIME_MS,
        cpa_ms: NO_PROBE_TIME_MS,
        cpa_horizontal_m: NO_PROBE_DISTANCE_M,
        cpa_vertical_ft: NO_PROBE_VERTICAL_FT,
        reserved_tail: [0; 8],
    }
}

fn identity_ok(t: &ProbeTrajectory) -> bool {
    t.gufi != [0; 16]
        && t.aircraft_address != 0
        && t.aircraft_address <= 0x01ff_ffff
        && padded_ascii(&t.centre)
        && padded_ascii(&t.plan_id)
}

fn padded_ascii(bytes: &[u8]) -> bool {
    let mut padding = false;
    let mut present = false;
    for byte in bytes {
        if *byte == 0 {
            padding = true;
        } else if padding || !byte.is_ascii_graphic() {
            return false;
        } else {
            present = true;
        }
    }
    present
}

fn position_ok(t: &ProbeTrajectory, count: usize) -> bool {
    t.lat_e7
        .iter()
        .take(count)
        .all(|v| (-900_000_000..=900_000_000).contains(v))
        && t.lon_e7
            .iter()
            .take(count)
            .all(|v| (-1_800_000_000..=1_800_000_000).contains(v))
}

fn time_axis_ok(t: &ProbeTrajectory, count: usize) -> bool {
    let Some(times) = t.time_ms.get(..count) else {
        return false;
    };
    times.first().copied() == Some(t.state_ms)
        && times
            .last()
            .and_then(|last| last.checked_sub(t.state_ms))
            .is_some_and(|span| span == PROBE_HORIZON_MS)
        && times
            .windows(2)
            .all(|pair| match (pair.first(), pair.get(1)) {
                (Some(a), Some(b)) => b
                    .checked_sub(*a)
                    .is_some_and(|gap| (1..=PROBE_MAX_GAP_MS).contains(&gap)),
                _ => false,
            })
}

fn local(origin: LatLon, point: LatLon) -> Option<(f64, f64)> {
    let separation = wgs84().inverse(origin, point).ok()?;
    if !separation.distance_m.is_finite() || separation.distance_m > 1_000_000.0 {
        return None;
    }
    let radians = separation.azimuth1_deg.to_radians();
    let (sin, cos) = oa_math::sin_cos(radians);
    Some((separation.distance_m * sin, separation.distance_m * cos))
}

fn quantized_time_ms(start_ms: i64, seconds: f64) -> Option<i64> {
    if !seconds.is_finite() || seconds < 0.0 || seconds > PROBE_HORIZON_MS as f64 / 1_000.0 {
        return None;
    }
    let offset = oa_ieee::round(seconds * 1_000.0);
    if !offset.is_finite() || offset < 0.0 || offset > PROBE_HORIZON_MS as f64 {
        return None;
    }
    start_ms.checked_add(offset as i64)
}

fn first_inside_ms(start_ms: i64, seconds: f64) -> Option<i64> {
    if !seconds.is_finite() || seconds < 0.0 || seconds > PROBE_HORIZON_MS as f64 / 1_000.0 {
        return None;
    }
    // The OA-CA loss edges are strict. Report the first integer millisecond after the open entry
    // boundary; a loss already present at the knot is represented by `Span::now` and time zero.
    let offset = oa_ieee::floor(seconds * 1_000.0) + 1.0;
    if !offset.is_finite() || offset < 1.0 || offset > PROBE_HORIZON_MS as f64 {
        return None;
    }
    start_ms.checked_add(offset as i64)
}

/// Validate the pair and return its sample count, or the refusal.
fn checked_count(a: &ProbeTrajectory, b: &ProbeTrajectory) -> Result<usize, ProbeResult> {
    if !identity_ok(a) || !identity_ok(b) {
        return Err(result(
            a,
            b,
            ProbeStatus::Unavailable,
            ProbeRefusal::InvalidIdentity,
        ));
    }
    if a.gufi == b.gufi || a.aircraft_address == b.aircraft_address {
        return Err(result(
            a,
            b,
            ProbeStatus::Unavailable,
            ProbeRefusal::SameAircraft,
        ));
    }
    let count = usize::from(a.sample_count);
    if a.reserved_sample_count != [0; 4]
        || b.reserved_sample_count != [0; 4]
        || !(2..=PROBE_MAX_SAMPLES).contains(&count)
        || a.sample_count != b.sample_count
        || a.state_ms != b.state_ms
        || !time_axis_ok(a, count)
        || !time_axis_ok(b, count)
        || a.time_ms.get(..count) != b.time_ms.get(..count)
    {
        return Err(result(
            a,
            b,
            ProbeStatus::Unavailable,
            ProbeRefusal::InvalidTimeAxis,
        ));
    }
    if !position_ok(a, count) || !position_ok(b, count) {
        return Err(result(
            a,
            b,
            ProbeStatus::Unavailable,
            ProbeRefusal::InvalidPosition,
        ));
    }
    if a.altitude_ft
        .get(..count)
        .is_none_or(|values| values.contains(&i32::MIN))
        || b.altitude_ft
            .get(..count)
            .is_none_or(|values| values.contains(&i32::MIN))
    {
        return Err(result(
            a,
            b,
            ProbeStatus::Unavailable,
            ProbeRefusal::UnknownAltitude,
        ));
    }
    Ok(count)
}

/// Compare two forecasts emitted by the shared issue-time predictor. The local chart is
/// azimuthal-equidistant from the first aircraft at each segment start. Segment velocity is the
/// straight line between adjacent shared knots; CPA is quantized to the nearest millisecond, ties
/// away from zero, and the first strict loss is the first integer millisecond after its boundary.
/// This is a probe over predictor knots, not an independent trajectory predictor.
///
/// A segment is not solved when it provably cannot change any value this returns: it cannot hold
/// a loss, it cannot refuse, and its closest approach cannot beat another segment's (see
/// `probe_bound`). The result equals the one that solves every segment ([`probe_pair_unskipped`]).
///
/// The vertical minimum is 1,000 ft everywhere; a session's pairs are judged by its volumes
/// ([`probe_pair_counting_skips`]).
pub fn probe_pair(a: &ProbeTrajectory, b: &ProbeTrajectory) -> ProbeResult {
    probe_pair_counting_skips(a, b, &ProbeMinima::UNIFORM).0
}

/// [`probe_pair`] by the vertical minima of `minima`, and how many of its segments were skipped
/// (zero for a pair refused before its segments), so a caller can charge the work the pair took.
pub fn probe_pair_counting_skips(
    a: &ProbeTrajectory,
    b: &ProbeTrajectory,
    minima: &ProbeMinima<'_>,
) -> (ProbeResult, usize) {
    match checked_count(a, b) {
        Ok(count) => probe_segments(a, b, count, minima),
        Err(refused) => (refused, 0),
    }
}

/// The solved geometry of one segment: the relative position and velocity in the local chart
/// (metres, metres per second), the vertical separation and rate (feet, feet per second).
#[derive(Clone, Copy)]
struct Segment {
    time0: i64,
    duration_ms: i64,
    duration_s: f64,
    rx: f64,
    ry: f64,
    vx: f64,
    vy: f64,
    dz: f64,
    dvz: f64,
}

/// True when `value` is within `limit` of zero. A NaN is not.
fn within(value: f64, limit: f64) -> bool {
    value.abs() <= limit
}

/// The relative position (metres) and velocity (metres per second) the probe accepts.
fn projection_in_range(rx: f64, ry: f64, vx: f64, vy: f64) -> bool {
    within(rx, 1_000_000.0) && within(ry, 1_000_000.0) && within(vx, 4_000.0) && within(vy, 4_000.0)
}

/// The vertical separation at both knots (feet) and its rate (feet per second) the probe accepts.
fn vertical_in_range(dz: f64, dz_end: f64, dvz: f64) -> bool {
    within(dz, 1_000_000.0) && within(dz_end, 1_000_000.0) && within(dvz, 2_000.0)
}

/// True when a closest approach is usable: both misses finite and not negative.
fn miss_valid(horizontal_m: f64, vertical_ft: f64) -> bool {
    horizontal_m.is_finite() && vertical_ft.is_finite() && horizontal_m >= 0.0 && vertical_ft >= 0.0
}

/// The offset in the segment, milliseconds, of the first strict loss, `None` when it falls after
/// the segment's end (the next segment holds it), or the refusal when it cannot be represented.
fn loss_offset_ms(
    loss: &crate::solve::Span,
    duration_ms: i64,
) -> Result<Option<i64>, ProbeRefusal> {
    if loss.now {
        return Ok(Some(0));
    }
    match first_inside_ms(0, loss.lo) {
        Some(value) if value <= duration_ms => Ok(Some(value)),
        Some(_) => Ok(None),
        None => Err(ProbeRefusal::InvalidTimeAxis),
    }
}

/// Solve segment `index` (the three geodesic inverse problems) and check what it needs. The
/// refusals and their order are the probe's.
fn solve_segment(
    a: &ProbeTrajectory,
    b: &ProbeTrajectory,
    index: usize,
) -> Result<Segment, ProbeRefusal> {
    let (
        Some(&alat0),
        Some(&alon0),
        Some(&alat1),
        Some(&alon1),
        Some(&blat0),
        Some(&blon0),
        Some(&blat1),
        Some(&blon1),
    ) = (
        a.lat_e7.get(index),
        a.lon_e7.get(index),
        a.lat_e7.get(index + 1),
        a.lon_e7.get(index + 1),
        b.lat_e7.get(index),
        b.lon_e7.get(index),
        b.lat_e7.get(index + 1),
        b.lon_e7.get(index + 1),
    )
    else {
        return Err(ProbeRefusal::InvalidPosition);
    };
    let (Some(&time0), Some(&time1), Some(&aa0), Some(&aa1), Some(&ba0), Some(&ba1)) = (
        a.time_ms.get(index),
        a.time_ms.get(index + 1),
        a.altitude_ft.get(index),
        a.altitude_ft.get(index + 1),
        b.altitude_ft.get(index),
        b.altitude_ft.get(index + 1),
    ) else {
        return Err(ProbeRefusal::InvalidPosition);
    };
    let (Ok(a0), Ok(a1), Ok(b0), Ok(b1)) = (
        LatLon::new(f64::from(alat0) * 1e-7, f64::from(alon0) * 1e-7),
        LatLon::new(f64::from(alat1) * 1e-7, f64::from(alon1) * 1e-7),
        LatLon::new(f64::from(blat0) * 1e-7, f64::from(blon0) * 1e-7),
        LatLon::new(f64::from(blat1) * 1e-7, f64::from(blon1) * 1e-7),
    ) else {
        return Err(ProbeRefusal::InvalidPosition);
    };
    let (Some((bx0, by0)), Some((ax1, ay1)), Some((bx1, by1))) =
        (local(a0, b0), local(a0, a1), local(a0, b1))
    else {
        return Err(ProbeRefusal::ProjectionOutOfBounds);
    };
    let duration_ms = time1 - time0;
    let duration_s = duration_ms as f64 / 1_000.0;
    let (rx, ry) = (bx0, by0);
    let (avx, avy) = (ax1 / duration_s, ay1 / duration_s);
    let (bvx, bvy) = ((bx1 - bx0) / duration_s, (by1 - by0) / duration_s);
    let (vx, vy) = (bvx - avx, bvy - avy);
    if !projection_in_range(rx, ry, vx, vy) {
        return Err(ProbeRefusal::ProjectionOutOfBounds);
    }
    let dz = f64::from(ba0) - f64::from(aa0);
    let dz_end = f64::from(ba1) - f64::from(aa1);
    let dvz = (dz_end - dz) / duration_s;
    if !vertical_in_range(dz, dz_end, dvz) {
        return Err(ProbeRefusal::ProjectionOutOfBounds);
    }
    Ok(Segment {
        time0,
        duration_ms,
        duration_s,
        rx,
        ry,
        vx,
        vy,
        dz,
        dvz,
    })
}

/// Fold one solved segment into `out`: its first loss, and its closest approach when it beats
/// `best_cpa_m`. Returns the segment's horizontal miss.
fn fold_segment(
    out: &mut ProbeResult,
    best_cpa_m: &mut f64,
    segment: &Segment,
    (limit_m, limit_ft): (f64, f64),
) -> Result<f64, ProbeRefusal> {
    let Segment {
        time0,
        duration_ms,
        duration_s,
        rx,
        ry,
        vx,
        vy,
        dz,
        dvz,
    } = *segment;
    if let Some(horizontal) = horizontal_span(rx, ry, vx, vy, limit_m, duration_s) {
        if let Some(vertical) = vertical_span(dz, dvz, limit_ft, duration_s) {
            if let Some(loss) = meet(&horizontal, &vertical) {
                if let Some(offset_ms) = loss_offset_ms(&loss, duration_ms)? {
                    let Some(loss_ms) = time0.checked_add(offset_ms) else {
                        return Err(ProbeRefusal::InvalidTimeAxis);
                    };
                    // Segments run in time order, so the first loss found is the earliest.
                    if out.first_loss_ms == NO_PROBE_TIME_MS {
                        out.first_loss_ms = loss_ms;
                    }
                }
            }
        }
    }
    let tc = closest_time(rx, ry, vx, vy, duration_s);
    let hm = horizontal_miss(rx, ry, vx, vy, duration_s);
    let vm = vertical_miss(dz, dvz, duration_s);
    if !miss_valid(hm, vm) {
        return Err(ProbeRefusal::ProjectionOutOfBounds);
    }
    if hm < *best_cpa_m {
        let Some(cpa) = quantized_time_ms(time0, tc) else {
            return Err(ProbeRefusal::InvalidTimeAxis);
        };
        *best_cpa_m = hm;
        out.cpa_ms = cpa;
        out.cpa_horizontal_m = hm;
        out.cpa_vertical_ft = (dz + dvz * tc).abs();
    }
    out.examined_segments = out.examined_segments.saturating_add(1);
    Ok(hm)
}

/// The smallest closest approach found so far, with the segment it is in, for deciding which
/// segments cannot beat it. The probe keeps the first segment of the smallest miss.
#[derive(Clone, Copy)]
struct Known {
    miss_m: f64,
    index: usize,
}

impl Known {
    fn note(&mut self, miss_m: f64, index: usize) {
        if miss_m < self.miss_m {
            *self = Known { miss_m, index };
        } else if miss_m == self.miss_m {
            self.index = usize::min(self.index, index);
        }
    }

    /// True when a segment at `index` whose miss is at least `floor_m` cannot be the probe's
    /// closest approach: it misses by more, or by the same with a later segment holding it.
    fn beats(&self, floor_m: f64, index: usize) -> bool {
        floor_m > self.miss_m || (floor_m == self.miss_m && index > self.index)
    }
}

/// The segment with the smallest horizontal floor, the first of equal ones.
fn lowest_floor(floors: &[Option<SegmentFloor>]) -> Option<usize> {
    let mut lowest: Option<(usize, f64)> = None;
    for (index, floor) in floors.iter().enumerate() {
        if let Some(floor) = floor {
            if lowest.is_none_or(|(_, low)| floor.horizontal_m < low) {
                lowest = Some((index, floor.horizontal_m));
            }
        }
    }
    lowest.map(|(index, _)| index)
}

/// The result, and how many segments were skipped.
fn probe_segments(
    a: &ProbeTrajectory,
    b: &ProbeTrajectory,
    count: usize,
    minima: &ProbeMinima<'_>,
) -> (ProbeResult, usize) {
    let unavailable = |refusal| (result(a, b, ProbeStatus::Unavailable, refusal), 0);
    let segments = count - 1;
    let limit_m = horizontal_limit_m(a, b);
    let mut floors = [None::<SegmentFloor>; PROBE_MAX_SAMPLES];
    for (index, slot) in floors.iter_mut().enumerate().take(segments) {
        *slot = segment_floor(a, b, index);
    }
    // The segment with the smallest floor is the likeliest closest approach: solve it first, so
    // every other segment can be tested against a real miss.
    let lowest = lowest_floor(floors.get(..segments).unwrap_or_default());
    let mut known = Known {
        miss_m: f64::INFINITY,
        // No segment: past every index.
        index: PROBE_MAX_SAMPLES,
    };
    // A refusal in the seed is ignored here and found in its turn, in segment order.
    let seed = lowest.and_then(|index| {
        let segment = solve_segment(a, b, index).ok()?;
        let miss = horizontal_miss(
            segment.rx,
            segment.ry,
            segment.vx,
            segment.vy,
            segment.duration_s,
        );
        miss.is_finite().then(|| {
            known.note(miss, index);
            (index, segment)
        })
    });
    let mut out = result(a, b, ProbeStatus::Clear, ProbeRefusal::None);
    let mut best_cpa_m = f64::INFINITY;
    let mut skipped = 0usize;
    for (index, floor) in floors.iter().enumerate().take(segments) {
        let seeded = seed.filter(|(seeded, _)| *seeded == index).map(|(_, s)| s);
        if seeded.is_none() {
            if let Some(floor) = floor {
                if known.beats(floor.horizontal_m, index)
                    && floor.cannot_lose(limit_m, || minima.of_segment(a, b, index))
                {
                    out.examined_segments = out.examined_segments.saturating_add(1);
                    skipped += 1;
                    continue;
                }
            }
        }
        let segment = match seeded {
            Some(segment) => segment,
            None => match solve_segment(a, b, index) {
                Ok(segment) => segment,
                Err(refusal) => return unavailable(refusal),
            },
        };
        let limits = (limit_m, minima.of_segment(a, b, index));
        match fold_segment(&mut out, &mut best_cpa_m, &segment, limits) {
            Ok(miss) => known.note(miss, index),
            Err(refusal) => return unavailable(refusal),
        }
    }
    if out.first_loss_ms != NO_PROBE_TIME_MS {
        out.status = ProbeStatus::Loss;
    }
    (out, skipped)
}

/// The reference path of [`probe_pair_counting_skips`]: every segment is solved. Kept so tests can
/// prove that skipping a segment never changes a result.
#[cfg(any(test, feature = "probe-oracle"))]
pub fn probe_pair_unskipped(
    a: &ProbeTrajectory,
    b: &ProbeTrajectory,
    minima: &ProbeMinima<'_>,
) -> ProbeResult {
    let count = match checked_count(a, b) {
        Ok(count) => count,
        Err(refused) => return refused,
    };
    let mut out = result(a, b, ProbeStatus::Clear, ProbeRefusal::None);
    let mut best_cpa_m = f64::INFINITY;
    for index in 0..(count - 1) {
        let (
            Some(&alat0),
            Some(&alon0),
            Some(&alat1),
            Some(&alon1),
            Some(&blat0),
            Some(&blon0),
            Some(&blat1),
            Some(&blon1),
        ) = (
            a.lat_e7.get(index),
            a.lon_e7.get(index),
            a.lat_e7.get(index + 1),
            a.lon_e7.get(index + 1),
            b.lat_e7.get(index),
            b.lon_e7.get(index),
            b.lat_e7.get(index + 1),
            b.lon_e7.get(index + 1),
        )
        else {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::InvalidPosition,
            );
        };
        let (Some(&time0), Some(&time1), Some(&aa0), Some(&aa1), Some(&ba0), Some(&ba1)) = (
            a.time_ms.get(index),
            a.time_ms.get(index + 1),
            a.altitude_ft.get(index),
            a.altitude_ft.get(index + 1),
            b.altitude_ft.get(index),
            b.altitude_ft.get(index + 1),
        ) else {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::InvalidPosition,
            );
        };
        let (Ok(a0), Ok(a1), Ok(b0), Ok(b1)) = (
            LatLon::new(f64::from(alat0) * 1e-7, f64::from(alon0) * 1e-7),
            LatLon::new(f64::from(alat1) * 1e-7, f64::from(alon1) * 1e-7),
            LatLon::new(f64::from(blat0) * 1e-7, f64::from(blon0) * 1e-7),
            LatLon::new(f64::from(blat1) * 1e-7, f64::from(blon1) * 1e-7),
        ) else {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::InvalidPosition,
            );
        };
        let (Some((bx0, by0)), Some((ax1, ay1)), Some((bx1, by1))) =
            (local(a0, b0), local(a0, a1), local(a0, b1))
        else {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::ProjectionOutOfBounds,
            );
        };
        let duration_ms = time1 - time0;
        let duration_s = duration_ms as f64 / 1_000.0;
        let (rx, ry) = (bx0, by0);
        let (avx, avy) = (ax1 / duration_s, ay1 / duration_s);
        let (bvx, bvy) = ((bx1 - bx0) / duration_s, (by1 - by0) / duration_s);
        let (vx, vy) = (bvx - avx, bvy - avy);
        if ![rx, ry, vx, vy].iter().all(|v| v.is_finite())
            || rx.abs() > 1_000_000.0
            || ry.abs() > 1_000_000.0
            || vx.abs() > 4_000.0
            || vy.abs() > 4_000.0
        {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::ProjectionOutOfBounds,
            );
        }
        let dz = f64::from(ba0) - f64::from(aa0);
        let dz_end = f64::from(ba1) - f64::from(aa1);
        let dvz = (dz_end - dz) / duration_s;
        if dz.abs() > 1_000_000.0 || dz_end.abs() > 1_000_000.0 || dvz.abs() > 2_000.0 {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::ProjectionOutOfBounds,
            );
        }
        if let Some(horizontal) =
            horizontal_span(rx, ry, vx, vy, horizontal_limit_m(a, b), duration_s)
        {
            let limit_ft = minima.of_segment(a, b, index);
            if let Some(vertical) = vertical_span(dz, dvz, limit_ft, duration_s) {
                if let Some(loss) = meet(&horizontal, &vertical) {
                    let loss_offset_ms = if loss.now {
                        Some(0)
                    } else {
                        match first_inside_ms(0, loss.lo) {
                            Some(value) if value <= duration_ms => Some(value),
                            Some(_) => None,
                            None => {
                                return result(
                                    a,
                                    b,
                                    ProbeStatus::Unavailable,
                                    ProbeRefusal::InvalidTimeAxis,
                                );
                            }
                        }
                    };
                    if let Some(loss_offset_ms) = loss_offset_ms {
                        let loss_ms = match time0.checked_add(loss_offset_ms) {
                            Some(value) => value,
                            None => {
                                return result(
                                    a,
                                    b,
                                    ProbeStatus::Unavailable,
                                    ProbeRefusal::InvalidTimeAxis,
                                );
                            }
                        };
                        if out.first_loss_ms == NO_PROBE_TIME_MS || loss_ms < out.first_loss_ms {
                            out.first_loss_ms = loss_ms;
                        }
                    }
                }
            }
        }
        let tc = closest_time(rx, ry, vx, vy, duration_s);
        let hm = horizontal_miss(rx, ry, vx, vy, duration_s);
        let vm = vertical_miss(dz, dvz, duration_s);
        if !hm.is_finite() || !vm.is_finite() || hm < 0.0 || vm < 0.0 {
            return result(
                a,
                b,
                ProbeStatus::Unavailable,
                ProbeRefusal::ProjectionOutOfBounds,
            );
        }
        if hm < best_cpa_m {
            let cpa = match quantized_time_ms(time0, tc) {
                Some(value) => value,
                None => {
                    return result(
                        a,
                        b,
                        ProbeStatus::Unavailable,
                        ProbeRefusal::InvalidTimeAxis,
                    );
                }
            };
            best_cpa_m = hm;
            out.cpa_ms = cpa;
            out.cpa_horizontal_m = hm;
            out.cpa_vertical_ft = (dz + dvz * tc).abs();
        }
        out.examined_segments = out.examined_segments.saturating_add(1);
    }
    if out.first_loss_ms != NO_PROBE_TIME_MS {
        out.status = ProbeStatus::Loss;
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]

    use super::*;

    const UNIFORM: &ProbeMinima<'_> = &ProbeMinima::UNIFORM;

    fn trajectory(
        address: u32,
        gufi_byte: u8,
        lon: [i32; 4],
        altitude: [i32; 4],
    ) -> ProbeTrajectory {
        let mut time_ms = [0; PROBE_MAX_SAMPLES];
        let lat_e7 = [0; PROBE_MAX_SAMPLES];
        let mut lon_e7 = [0; PROBE_MAX_SAMPLES];
        let mut altitude_ft = [0; PROBE_MAX_SAMPLES];
        for sample in 0..=40 {
            let (segment, numerator, denominator) = if sample <= 10 {
                (0, sample, 10)
            } else if sample <= 20 {
                (1, sample - 10, 10)
            } else {
                (2, sample - 20, 20)
            };
            let interpolate = |values: [i32; 4]| {
                i64::from(values[segment])
                    + (i64::from(values[segment + 1]) - i64::from(values[segment]))
                        * i64::try_from(numerator).unwrap()
                        / i64::from(denominator)
            };
            time_ms[sample] = 1_000_000 + i64::try_from(sample).unwrap() * PROBE_MAX_GAP_MS;
            lon_e7[sample] = i32::try_from(interpolate(lon)).unwrap();
            altitude_ft[sample] = i32::try_from(interpolate(altitude)).unwrap();
        }
        ProbeTrajectory {
            gufi: [gufi_byte; 16],
            aircraft_address: address,
            centre: *b"KZNY",
            plan_id: *b"PLAN1\0\0\0\0\0\0\0",
            r95_mm: 0,
            state_ms: 1_000_000,
            sample_count: 41,
            no_rvsm: 0,
            coasting: 0,
            reserved_sample_count: [0; 4],
            time_ms,
            lat_e7,
            lon_e7,
            altitude_ft,
        }
    }

    // The limit is 9,260 m plus the radius of each flight in millimetres over 1,000, so each value
    // below is one that only the right operators give: 0 and 0 is 9,260 and 1,000 mm is 9,261 (a
    // product or a difference gives another); 61,000 and 281,000 mm are 61 m and 281 m, in either
    // order (each radius is added, and in metres: a product by 1,000 or a remainder of it is
    // another figure); 7 mm and 3 mm are 0.007 m and 0.003 m (a remainder would give 7 and 3).
    //
    // Kills mutations: `+` made `*` or `-`, and `/` made `*` or `%`, in `horizontal_limit_m`.
    // REQ: OA-REG-073
    #[test]
    fn the_horizontal_limit_is_the_fixed_value_plus_each_flights_radius_in_metres() {
        let with_radius = |r95_mm: u32| ProbeTrajectory {
            r95_mm,
            ..trajectory(1, 1, [0; 4], [10_000; 4])
        };
        let limit = |a: u32, b: u32| horizontal_limit_m(&with_radius(a), &with_radius(b));
        assert_eq!(limit(0, 0), 9_260.0);
        assert_eq!(limit(1_000, 0), 9_261.0);
        assert_eq!(limit(0, 1_000), 9_261.0);
        assert_eq!(limit(61_000, 281_000), 9_602.0);
        assert_eq!(limit(281_000, 61_000), 9_602.0);
        assert_eq!(limit(500, 1_500), 9_262.0);
        assert!((limit(7, 3) - 9_260.01).abs() < 1e-9, "{}", limit(7, 3));
        assert!((limit(7, 0) - 9_260.007).abs() < 1e-9);
        assert!((limit(0, 3) - 9_260.003).abs() < 1e-9);
        assert!((limit(u32::MAX, 0) - (9_260.0 + 4_294_967.295)).abs() < 1e-6);
    }

    #[test]
    fn converging_pair_reports_first_loss_and_cpa() {
        let a = trajectory(1, 1, [0; 4], [10_000; 4]);
        let b = trajectory(
            2,
            2,
            [2_000_000, 500_000, -500_000, -2_500_000],
            [10_000; 4],
        );
        let out = probe_pair(&a, &b);
        assert_eq!(out.status, ProbeStatus::Loss);
        assert_ne!(out.first_loss_ms, NO_PROBE_TIME_MS);
        assert_ne!(out.cpa_ms, NO_PROBE_TIME_MS);
        assert!(out.cpa_horizontal_m < PROBE_HORIZONTAL_M);
    }

    #[test]
    fn diverging_pair_is_clear_but_still_reports_cpa() {
        let a = trajectory(1, 1, [0; 4], [10_000; 4]);
        let b = trajectory(
            2,
            2,
            [2_000_000, 3_000_000, 4_000_000, 6_000_000],
            [10_000; 4],
        );
        let out = probe_pair(&a, &b);
        assert_eq!(out.status, ProbeStatus::Clear);
        assert_eq!(out.first_loss_ms, NO_PROBE_TIME_MS);
        assert_ne!(out.cpa_ms, NO_PROBE_TIME_MS);
    }

    #[test]
    fn vertical_only_closure_reports_loss() {
        let a = trajectory(1, 1, [0; 4], [10_000; 4]);
        let b = trajectory(2, 2, [50_000; 4], [12_000, 11_000, 10_000, 8_000]);
        let out = probe_pair(&a, &b);
        assert_eq!(out.status, ProbeStatus::Loss);
        assert_ne!(out.first_loss_ms, NO_PROBE_TIME_MS);
        assert!(out.cpa_horizontal_m < PROBE_HORIZONTAL_M);
    }

    #[test]
    fn identical_aircraft_identity_is_unavailable() {
        let a = trajectory(1, 1, [0; 4], [10_000; 4]);
        let b = trajectory(1, 2, [0; 4], [10_000; 4]);
        let out = probe_pair(&a, &b);
        assert_eq!(out.status, ProbeStatus::Unavailable);
        assert_eq!(out.refusal, ProbeRefusal::SameAircraft);
    }

    // REQ: OA-ENC-023
    #[test]
    fn pair_requires_full_horizon_and_matching_sample_epochs() {
        let a = trajectory(1, 1, [0; 4], [10_000; 4]);
        let mut short = trajectory(2, 2, [0; 4], [10_000; 4]);
        short.sample_count = 40;
        let truncated = probe_pair(&a, &short);
        assert_eq!(truncated.status, ProbeStatus::Unavailable);
        assert_eq!(truncated.refusal, ProbeRefusal::InvalidTimeAxis);

        let mut sparse = trajectory(2, 2, [0; 4], [10_000; 4]);
        sparse.sample_count = 2;
        sparse.time_ms[1] = sparse.state_ms + PROBE_MAX_GAP_MS;
        let sparse_result = probe_pair(&a, &sparse);
        assert_eq!(sparse_result.status, ProbeStatus::Unavailable);
        assert_eq!(sparse_result.refusal, ProbeRefusal::InvalidTimeAxis);

        let mut wide_gap = trajectory(2, 2, [0; 4], [10_000; 4]);
        wide_gap.sample_count = 2;
        wide_gap.time_ms[1] = wide_gap.state_ms + PROBE_HORIZON_MS;
        let wide_gap_result = probe_pair(&a, &wide_gap);
        assert_eq!(wide_gap_result.status, ProbeStatus::Unavailable);
        assert_eq!(wide_gap_result.refusal, ProbeRefusal::InvalidTimeAxis);

        let mut shifted = trajectory(2, 2, [0; 4], [10_000; 4]);
        shifted.state_ms += 1_000;
        for time in shifted
            .time_ms
            .iter_mut()
            .take(usize::from(shifted.sample_count))
        {
            *time += 1_000;
        }
        let shifted_result = probe_pair(&a, &shifted);
        assert_eq!(shifted_result.status, ProbeStatus::Unavailable);
        assert_eq!(shifted_result.refusal, ProbeRefusal::InvalidTimeAxis);
    }

    // Segments that cannot hold a loss or beat the closest approach are skipped, and nothing the
    // probe returns changes: not the closest approach (the first of equal ones), not the loss, not
    // the count of segments examined.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn skipped_segments_leave_every_value_as_solving_them_gives() {
        let a = trajectory(1, 1, [0; 4], [10_000; 4]);
        // Far, close from sample 10 to 20 at a constant separation, then far again: the flat
        // bottom ties every segment in it, so the first holds the closest approach.
        let flat = trajectory(
            2,
            2,
            [3_000_000, 1_000_000, 1_000_000, 3_000_000],
            [10_000; 4],
        );
        let (out, skipped) = probe_pair_counting_skips(&a, &flat, UNIFORM);
        assert_eq!(out, probe_pair_unskipped(&a, &flat, UNIFORM));
        assert_eq!(out.status, ProbeStatus::Clear);
        assert_eq!(out.examined_segments, 40);
        assert_eq!(out.cpa_ms, a.time_ms[10]);
        assert!(skipped >= 20, "{skipped}");
        // The same with a loss at the bottom: the loss and its time are kept.
        let close = trajectory(2, 2, [3_000_000, 50_000, 50_000, 3_000_000], [10_000; 4]);
        let (out, skipped) = probe_pair_counting_skips(&a, &close, UNIFORM);
        assert_eq!(out, probe_pair_unskipped(&a, &close, UNIFORM));
        assert_eq!(out.status, ProbeStatus::Loss);
        assert_eq!(out.first_loss_ms, 1_220_491);
        assert!(skipped >= 15, "{skipped}");
        // Far apart and drawing further apart, at different altitudes: only the nearest segments are solved.
        let far = trajectory(
            2,
            2,
            [9_000_000, 12_000_000, 14_000_000, 16_000_000],
            [30_000; 4],
        );
        let (out, skipped) = probe_pair_counting_skips(&a, &far, UNIFORM);
        assert_eq!(out, probe_pair_unskipped(&a, &far, UNIFORM));
        assert_eq!(out.examined_segments, 40);
        assert_eq!(skipped, 36);
        // A refusal in a segment is still found, and nothing is skipped past it that matters.
        let mut bad = flat;
        bad.altitude_ft[5] = 2_000_000_000;
        let (out, _) = probe_pair_counting_skips(&a, &bad, UNIFORM);
        assert_eq!(out, probe_pair_unskipped(&a, &bad, UNIFORM));
        assert_eq!(out.refusal, ProbeRefusal::ProjectionOutOfBounds);
        assert_eq!(out.examined_segments, 0);
    }

    /// A pair's trajectory from a function of the sample index: (lat, lon, altitude) at each of
    /// the 41 samples, 30 s apart.
    fn flown(address: u32, gufi_byte: u8, at: impl Fn(i32) -> (i32, i32, i32)) -> ProbeTrajectory {
        let mut out = trajectory(address, gufi_byte, [0; 4], [0; 4]);
        for sample in 0..41 {
            let (lat, lon, altitude) = at(i32::try_from(sample).unwrap());
            out.lat_e7[sample] = lat;
            out.lon_e7[sample] = lon;
            out.altitude_ft[sample] = altitude;
        }
        out
    }

    /// Pairs whose two flights move in both axes and change altitude; each is A and B.
    fn moving_pairs() -> [(ProbeTrajectory, ProbeTrajectory); 4] {
        let north_east = |k: i32| (400_000_000 + 20_000 * k, -900_000_000 + 25_000 * k, 10_000);
        let beside = |dlat: i32, dlon: i32, climb: i32| {
            move |k: i32| {
                let (lat, lon, altitude) = north_east(k);
                (lat + dlat, lon + dlon, altitude + climb)
            }
        };
        // B meets A near sample 25, 400 m off and 50 ft above, closing from every side.
        let converge = |k: i32| {
            let (lat, lon, altitude) = north_east(k);
            (
                lat + (25 - k) * 30_000 + 36_000,
                lon - (25 - k) * 40_000 + 12_000,
                altitude + (k - 25) * 20 + 50,
            )
        };
        // B starts 3 km east of A at the same height and flies away north-east, faster.
        let leaving = |k: i32| {
            let (lat, lon, altitude) = north_east(k);
            (lat + 5_000 * k, lon + 3_000 * k + 30_000, altitude + 30 * k)
        };
        // B flies the same ground track 1 km south of A and climbs through A's height.
        let climbing = |k: i32| {
            let (lat, lon, altitude) = north_east(k);
            (lat - 9_000, lon, altitude - 3_000 + 150 * k)
        };
        [
            (flown(1, 1, north_east), flown(2, 2, converge)),
            (flown(1, 1, north_east), flown(2, 2, leaving)),
            (flown(1, 1, north_east), flown(2, 2, climbing)),
            (
                flown(1, 1, north_east),
                flown(2, 2, beside(900_000, 900_000, 0)),
            ),
        ]
    }

    // The values the probe returns for pairs that move in both axes and change altitude: a loss
    // in a later segment, a loss already present at the start, a vertical closure, and a pair
    // that stays clear. Each number is what the solver gives; a wrong coordinate, scale, index or
    // sign moves them.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn values_for_pairs_that_move_in_every_axis() {
        let expected = [
            (
                ProbeStatus::Loss,
                1_180_944,
                1_762_952,
                357.592_808_606_206_3,
                58.634_849_981_73,
            ),
            (
                ProbeStatus::Loss,
                1_000_000,
                1_000_000,
                256.181_570_863_069_6,
                0.0,
            ),
            (
                ProbeStatus::Loss,
                1_400_001,
                1_000_000,
                99.931_161_153_716_7,
                3_000.0,
            ),
            (
                ProbeStatus::Clear,
                NO_PROBE_TIME_MS,
                2_200_000,
                12_598.304_387_708_547,
                0.0,
            ),
        ];
        for ((a, b), (status, loss, cpa, miss, vertical)) in moving_pairs().iter().zip(expected) {
            let (out, _) = probe_pair_counting_skips(a, b, UNIFORM);
            assert_eq!(out, probe_pair_unskipped(a, b, UNIFORM));
            assert_eq!(
                (out.status, out.first_loss_ms, out.cpa_ms),
                (status, loss, cpa)
            );
            assert!((out.cpa_horizontal_m - miss).abs() < 1e-6, "{out:?}");
            assert!((out.cpa_vertical_ft - vertical).abs() < 1e-6, "{out:?}");
            assert_eq!(out.examined_segments, 40);
        }
    }

    // A limit is inclusive: a value exactly at it is inside, one ulp over is not, a NaN never is.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn range_checks_hold_at_their_limits() {
        let over = |limit: f64| f64::from_bits(limit.to_bits() + 1);
        for (value, limit) in [
            (1_000_000.0, 1_000_000.0),
            (4_000.0, 4_000.0),
            (2_000.0, 2_000.0),
        ] {
            assert!(within(value, limit) && within(-value, limit));
            assert!(!within(over(value), limit) && !within(-over(value), limit));
        }
        assert!(!within(f64::NAN, 1.0) && !within(f64::INFINITY, 1.0));
        let (r, v) = (1_000_000.0, 4_000.0);
        assert!(projection_in_range(r, -r, v, -v));
        for (rx, ry, vx, vy) in [
            (over(r), 0.0, 0.0, 0.0),
            (0.0, over(r), 0.0, 0.0),
            (0.0, 0.0, over(v), 0.0),
            (0.0, 0.0, 0.0, over(v)),
            (f64::NAN, 0.0, 0.0, 0.0),
            (0.0, 0.0, 0.0, f64::INFINITY),
        ] {
            assert!(!projection_in_range(rx, ry, vx, vy), "{rx} {ry} {vx} {vy}");
        }
        assert!(vertical_in_range(1_000_000.0, -1_000_000.0, -2_000.0));
        for (dz, dz_end, dvz) in [
            (over(1_000_000.0), 0.0, 0.0),
            (0.0, over(1_000_000.0), 0.0),
            (0.0, 0.0, over(2_000.0)),
        ] {
            assert!(!vertical_in_range(dz, dz_end, dvz));
        }
    }

    // Each vertical limit refuses a pair alone at one foot over, and a pair exactly at it is solved.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn a_pair_at_each_vertical_limit_is_solved_and_one_foot_over_is_refused() {
        let level = |k: i32| (400_000_000, -900_000_000 + 1_000 * k, 10_000);
        let a = flown(1, 1, level);
        // B 10 km east of A, higher by `offset(k)` feet at sample k.
        let pair = |offset: &dyn Fn(i32) -> i32| {
            flown(2, 2, |k| {
                let (lat, lon, altitude) = level(k);
                (lat, lon + 1_000_000, altitude + offset(k))
            })
        };
        let refusal = |b: &ProbeTrajectory| probe_pair(&a, b).refusal;
        let over = ProbeRefusal::ProjectionOutOfBounds;
        // Exactly 1,000,000 ft above A throughout: inside.
        assert_eq!(refusal(&pair(&|_| 1_000_000)), ProbeRefusal::None);
        assert_eq!(refusal(&pair(&|_| -1_000_000)), ProbeRefusal::None);
        // The first sample alone over, then back in range at a legal rate; and the last alone.
        assert_eq!(
            refusal(&pair(&|k| if k == 0 { 1_000_001 } else { 970_000 })),
            over
        );
        assert_eq!(
            refusal(&pair(&|k| if k == 0 { -1_000_001 } else { -970_000 })),
            over
        );
        assert_eq!(
            refusal(&pair(&|k| if k == 40 { 1_000_001 } else { 970_000 })),
            over
        );
        assert_eq!(
            refusal(&pair(&|k| if k == 40 { -1_000_001 } else { -970_000 })),
            over
        );
        // The rate alone: 60,000 ft in a 30 s segment is exactly 2,000 ft/s, one foot more is not.
        assert_eq!(
            refusal(&pair(&|k| if k == 1 { 60_000 } else { 0 })),
            ProbeRefusal::None
        );
        assert_eq!(
            refusal(&pair(&|k| if k == 1 { -60_000 } else { 0 })),
            ProbeRefusal::None
        );
        assert_eq!(refusal(&pair(&|k| if k == 1 { 60_001 } else { 0 })), over);
        assert_eq!(refusal(&pair(&|k| if k == 1 { -60_001 } else { 0 })), over);
        // A steady climb at exactly 2,000 ft/s for sixteen segments is inside.
        assert_eq!(refusal(&pair(&|k| 60_000 * k.min(16))), ProbeRefusal::None);
    }

    // Either flight alone being invalid refuses the pair, whichever it is.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn either_flight_alone_makes_a_pair_unavailable() {
        let good = |address, byte| trajectory(address, byte, [0; 4], [10_000; 4]);
        type Spoil = fn(&mut ProbeTrajectory);
        let spoil: [(Spoil, ProbeRefusal); 4] = [
            (|t| t.centre = [0; 4], ProbeRefusal::InvalidIdentity),
            (
                |t| t.reserved_sample_count[3] = 1,
                ProbeRefusal::InvalidTimeAxis,
            ),
            (|t| t.lat_e7[7] = 910_000_000, ProbeRefusal::InvalidPosition),
            (
                |t| t.altitude_ft[7] = i32::MIN,
                ProbeRefusal::UnknownAltitude,
            ),
        ];
        for (change, refusal) in spoil {
            let (mut first, second) = (good(1, 1), good(2, 2));
            assert_eq!(probe_pair(&first, &second).refusal, ProbeRefusal::None);
            change(&mut first);
            assert_eq!(probe_pair(&first, &second).refusal, refusal);
            let (first, mut second) = (good(1, 1), good(2, 2));
            change(&mut second);
            assert_eq!(probe_pair(&first, &second).refusal, refusal);
        }
    }

    // The position check comes before the altitude check whichever flight fails it: a pair with one
    // flight at an impossible latitude and the other at an unknown altitude is refused for the
    // position.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn a_bad_position_in_either_flight_is_refused_before_an_unknown_altitude() {
        let good = |address, byte| trajectory(address, byte, [0; 4], [10_000; 4]);
        let (mut first, mut second) = (good(1, 1), good(2, 2));
        first.lat_e7[7] = 910_000_000;
        second.altitude_ft[7] = i32::MIN;
        assert_eq!(
            probe_pair(&first, &second).refusal,
            ProbeRefusal::InvalidPosition
        );
        let (mut first, mut second) = (good(1, 1), good(2, 2));
        first.altitude_ft[7] = i32::MIN;
        second.lat_e7[7] = 910_000_000;
        assert_eq!(
            probe_pair(&first, &second).refusal,
            ProbeRefusal::InvalidPosition
        );
    }

    // The vertical rate limit counts A's own climb as it counts B's: 60,000 ft in a 30 s segment is
    // exactly 2,000 ft/s, one foot more is refused.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn the_rate_limit_applies_to_the_first_flights_climb_alone() {
        let level = |k: i32| (400_000_000, -900_000_000 + 1_000 * k, 10_000);
        let b = flown(2, 2, |k| {
            let (lat, lon, altitude) = level(k);
            (lat, lon + 1_000_000, altitude)
        });
        let climbing = |climb: i32| {
            flown(1, 1, |k| {
                let (lat, lon, altitude) = level(k);
                (lat, lon, altitude + if k == 1 { climb } else { 0 })
            })
        };
        let refusal = |a: &ProbeTrajectory| probe_pair(a, &b).refusal;
        let over = ProbeRefusal::ProjectionOutOfBounds;
        assert_eq!(refusal(&climbing(60_000)), ProbeRefusal::None);
        assert_eq!(refusal(&climbing(-60_000)), ProbeRefusal::None);
        assert_eq!(refusal(&climbing(60_001)), over);
        assert_eq!(refusal(&climbing(-60_001)), over);
    }

    // The closest approach known is the smaller miss; equal misses keep the earlier segment.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn the_known_miss_keeps_the_smallest_and_the_earliest_of_equals() {
        let known = |miss_m, index| Known { miss_m, index };
        let noted = |start: Known, miss_m, index| {
            let mut k = start;
            k.note(miss_m, index);
            (k.miss_m, k.index)
        };
        assert_eq!(noted(known(10.0, 5), 9.0, 7), (9.0, 7));
        assert_eq!(noted(known(10.0, 5), 11.0, 2), (10.0, 5));
        assert_eq!(noted(known(10.0, 5), 10.0, 2), (10.0, 2));
        assert_eq!(noted(known(10.0, 5), 10.0, 5), (10.0, 5));
        assert_eq!(noted(known(10.0, 5), 10.0, 7), (10.0, 5));
        assert_eq!(
            noted(known(f64::INFINITY, PROBE_MAX_SAMPLES), 3.0, 0),
            (3.0, 0)
        );
        let k = known(10.0, 5);
        assert!(k.beats(10.5, 0) && k.beats(10.5, 9));
        assert!(!k.beats(9.5, 0) && !k.beats(9.5, 9));
        assert!(k.beats(10.0, 6) && !k.beats(10.0, 5) && !k.beats(10.0, 4));
    }

    // The seed is the segment with the smallest floor, the first of equals; none when no segment
    // has a floor.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn the_seed_segment_is_the_first_smallest_floor() {
        let floor = |horizontal_m| {
            Some(SegmentFloor {
                horizontal_m,
                vertical_ft: 0.0,
            })
        };
        assert_eq!(lowest_floor(&[]), None);
        assert_eq!(lowest_floor(&[None, None]), None);
        assert_eq!(lowest_floor(&[floor(5.0), floor(3.0), floor(4.0)]), Some(1));
        assert_eq!(
            lowest_floor(&[None, floor(3.0), floor(3.0), floor(4.0)]),
            Some(1)
        );
        assert_eq!(lowest_floor(&[floor(3.0), floor(3.0)]), Some(0));
        assert_eq!(lowest_floor(&[floor(2.0), floor(3.0), None]), Some(0));
    }

    // A loss starting after a segment's last millisecond belongs to the next segment; one that
    // starts inside it, or at the knot, is offset by its first strict millisecond.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn a_loss_offset_is_the_first_strict_millisecond_inside_the_segment() {
        let span = |lo: f64, now: bool| crate::solve::Span {
            lo,
            hi: lo + 1.0,
            now,
        };
        assert_eq!(loss_offset_ms(&span(9.0, true), 30_000), Ok(Some(0)));
        assert_eq!(loss_offset_ms(&span(0.0, false), 30_000), Ok(Some(1)));
        assert_eq!(
            loss_offset_ms(&span(29.998, false), 30_000),
            Ok(Some(29_999))
        );
        assert_eq!(
            loss_offset_ms(&span(29.999, false), 30_000),
            Ok(Some(30_000))
        );
        assert_eq!(loss_offset_ms(&span(30.0, false), 30_000), Ok(None));
        assert_eq!(
            loss_offset_ms(&span(f64::NAN, false), 30_000),
            Err(ProbeRefusal::InvalidTimeAxis)
        );
        assert_eq!(
            loss_offset_ms(&span(-1.0, false), 30_000),
            Err(ProbeRefusal::InvalidTimeAxis)
        );
    }

    // A closest approach with a NaN, infinite or negative miss in either axis is refused.
    // REQ: OA-ENC-023, OA-REG-074
    #[test]
    fn a_miss_must_be_finite_and_not_negative_in_both_axes() {
        assert!(miss_valid(0.0, 0.0) && miss_valid(5.0, 7.0));
        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            assert!(!miss_valid(bad, 1.0), "{bad}");
            assert!(!miss_valid(1.0, bad), "{bad}");
        }
    }

    type Spoil = fn(&mut ProbeTrajectory);

    fn plain(address: u32, gufi_byte: u8) -> ProbeTrajectory {
        trajectory(address, gufi_byte, [0; 4], [10_000; 4])
    }

    fn refused_with(a: &ProbeTrajectory, b: &ProbeTrajectory, refusal: ProbeRefusal) {
        for out in [
            probe_pair(a, b),
            probe_pair_unskipped(a, b, UNIFORM),
            probe_pair_counting_skips(a, b, UNIFORM).0,
        ] {
            assert_eq!(out.status, ProbeStatus::Unavailable);
            assert_eq!(out.refusal, refusal);
            assert_eq!(out.examined_segments, 0);
            assert_eq!(out.first_loss_ms, NO_PROBE_TIME_MS);
            assert_eq!(out.cpa_ms, NO_PROBE_TIME_MS);
            assert_eq!(out.cpa_horizontal_m, NO_PROBE_DISTANCE_M);
            assert_eq!(out.cpa_vertical_ft, NO_PROBE_VERTICAL_FT);
        }
        assert_eq!(probe_pair_counting_skips(a, b, UNIFORM).1, 0);
    }

    // Derivation: a padded identifier is printable graphic ASCII, then zero padding to its end, with
    // at least one character; a space is not graphic, a character after a zero is refused, and an
    // empty one is refused.
    #[test]
    fn a_padded_identifier_is_graphic_ascii_then_zeros_and_not_empty() {
        assert!(padded_ascii(b"KZNY"));
        assert!(padded_ascii(b"K\0\0\0"));
        assert!(padded_ascii(b"~~~~"));
        assert!(padded_ascii(b"!"));
        assert!(!padded_ascii(b"\0\0\0\0"));
        assert!(!padded_ascii(b"AB\0C"));
        assert!(!padded_ascii(b"\0ABC"));
        assert!(!padded_ascii(b"A B\0"));
        assert!(!padded_ascii(b"AB\x7f\0"));
        assert!(!padded_ascii(b"AB\x80\0"));
        assert!(!padded_ascii(b" "));
        assert!(!padded_ascii(b""));
    }

    // Derivation: an identity is a nonzero key, an address from 1 to 0x01ffffff (24 bits and a spare
    // bit), centre and plan identifiers that are padded ASCII, and zero spare bytes; each condition
    // in either aircraft is the one refusal, and the same key or address in both is another.
    // REQ: OA-ENC-023
    #[test]
    fn each_identity_condition_of_either_aircraft_is_refused_alone() {
        let good = plain(1, 1);
        assert!(identity_ok(&good));
        let other = plain(2, 2);
        let cases: [(&str, Spoil); 7] = [
            ("zero key", |t| t.gufi = [0; 16]),
            ("zero address", |t| t.aircraft_address = 0),
            ("address over 24 bits", |t| t.aircraft_address = 0x0200_0000),
            ("empty centre", |t| t.centre = [0; 4]),
            ("centre with a space", |t| t.centre = *b"KZ Y"),
            ("plan with a character after zero", |t| {
                t.plan_id = *b"PL\0AN1\0\0\0\0\0\0"
            }),
            ("empty plan", |t| t.plan_id = [0; 12]),
        ];
        for (what, spoil) in cases {
            let mut bad = other;
            spoil(&mut bad);
            assert!(!identity_ok(&bad), "{what}");
            refused_with(&good, &bad, ProbeRefusal::InvalidIdentity);
            refused_with(&bad, &good, ProbeRefusal::InvalidIdentity);
        }
        let mut top = other;
        top.aircraft_address = 0x01ff_ffff;
        assert!(identity_ok(&top));
        assert_eq!(probe_pair(&good, &top).refusal, ProbeRefusal::None);
        let mut same_key = other;
        same_key.gufi = good.gufi;
        refused_with(&good, &same_key, ProbeRefusal::SameAircraft);
        let mut same_address = other;
        same_address.aircraft_address = good.aircraft_address;
        refused_with(&good, &same_address, ProbeRefusal::SameAircraft);
    }

    // Derivation: the time axis is refused when the spare count bytes are not zero in either, the
    // sample count is under 2 or over 553, the counts or the issue times differ, the first time is not
    // the issue time, the last is not exactly 20 minutes after it, a gap is 0 or over 30 s, or a time of
    // one differs from the other's; a gap of exactly 30 s and of 1 ms are allowed by themselves.
    // REQ: OA-ENC-023
    #[test]
    fn each_time_axis_condition_is_refused_alone_and_the_gap_edges_hold() {
        let a = plain(1, 1);
        let cases: [(&str, Spoil); 9] = [
            ("spare count byte", |t| {
                t.reserved_sample_count = [0, 0, 0, 1]
            }),
            ("one sample", |t| t.sample_count = 1),
            ("554 samples", |t| t.sample_count = 554),
            ("count differs", |t| t.sample_count = 40),
            ("issue time differs", |t| t.state_ms += 1),
            ("first time is not the issue time", |t| t.time_ms[0] += 1),
            ("last time short by 1 ms", |t| t.time_ms[40] -= 1),
            ("repeated time", |t| t.time_ms[7] = t.time_ms[6]),
            ("a time of one differs", |t| t.time_ms[5] += 1),
        ];
        for (what, spoil) in cases {
            let mut bad = plain(2, 2);
            spoil(&mut bad);
            assert_eq!(
                probe_pair(&a, &bad).refusal,
                ProbeRefusal::InvalidTimeAxis,
                "{what}"
            );
            refused_with(&a, &bad, ProbeRefusal::InvalidTimeAxis);
            refused_with(&bad, &a, ProbeRefusal::InvalidTimeAxis);
        }
        // gaps: 40 of exactly 30,000 ms are the good axis; one of 30,001 (the next shortened) is not
        let mut wide = plain(2, 2);
        wide.time_ms[10] += 1;
        let mut wide_a = plain(1, 1);
        wide_a.time_ms[10] += 1;
        refused_with(&wide_a, &wide, ProbeRefusal::InvalidTimeAxis);
        // 553 samples over 20 minutes: 552 gaps of at most 30 s that add up to 1,200,000 ms
        let many = |address: u32, byte: u8| {
            let mut t = plain(address, byte);
            t.sample_count = 553;
            for k in 0..553usize {
                t.time_ms[k] = t.state_ms + (1_200_000 * k as i64) / 552;
            }
            t
        };
        assert_eq!(
            probe_pair(&many(1, 1), &many(2, 2)).refusal,
            ProbeRefusal::None
        );
        assert_eq!(probe_pair(&many(1, 1), &many(2, 2)).examined_segments, 552);
        // one sample too many in the count against its array is out of range for the pair
        let mut huge = many(2, 2);
        huge.sample_count = 554;
        refused_with(&many(1, 1), &huge, ProbeRefusal::InvalidTimeAxis);
    }

    // Derivation: a position is within +-90 degrees and +-180 degrees in 1e-7 degree units, at the
    // edge included and one unit past refused; only the samples counted are looked at.
    // REQ: OA-ENC-023
    #[test]
    fn a_position_is_refused_one_unit_past_the_edge_and_only_inside_the_count() {
        let mut t = plain(1, 1);
        for (lat, lon, ok) in [
            (900_000_000, 1_800_000_000, true),
            (-900_000_000, -1_800_000_000, true),
            (900_000_001, 0, false),
            (-900_000_001, 0, false),
            (0, 1_800_000_001, false),
            (0, -1_800_000_001, false),
        ] {
            t.lat_e7[3] = lat;
            t.lon_e7[3] = lon;
            assert_eq!(position_ok(&t, 41), ok, "{lat} {lon}");
            // the same value past the count is not looked at
            assert!(position_ok(&t, 3), "{lat} {lon}");
        }
        let a = plain(1, 1);
        let mut bad = plain(2, 2);
        bad.lat_e7[40] = 900_000_001;
        refused_with(&a, &bad, ProbeRefusal::InvalidPosition);
        refused_with(&bad, &a, ProbeRefusal::InvalidPosition);
        let mut beyond = plain(2, 2);
        beyond.lat_e7[41] = i32::MAX;
        assert_eq!(probe_pair(&a, &beyond).refusal, ProbeRefusal::None);
    }

    // Derivation: an altitude of i32::MIN means unknown, in either aircraft at any counted sample, and
    // is refused as that; the same value past the count is not looked at, and the least known
    // altitude (i32::MIN + 1) is.
    // REQ: OA-ENC-023
    #[test]
    fn an_unknown_altitude_in_either_aircraft_is_refused_inside_the_count_only() {
        let a = plain(1, 1);
        for k in [0usize, 20, 40] {
            let mut bad = plain(2, 2);
            bad.altitude_ft[k] = i32::MIN;
            refused_with(&a, &bad, ProbeRefusal::UnknownAltitude);
            refused_with(&bad, &a, ProbeRefusal::UnknownAltitude);
        }
        let mut beyond = plain(2, 2);
        beyond.altitude_ft[41] = i32::MIN;
        assert_eq!(probe_pair(&a, &beyond).refusal, ProbeRefusal::None);
        let mut low = plain(2, 2);
        low.altitude_ft[5] = i32::MIN + 1;
        // a dz this large is out of the probe's vertical range, which is its own refusal
        assert_eq!(
            probe_pair(&a, &low).refusal,
            ProbeRefusal::ProjectionOutOfBounds
        );
    }

    // Derivation: a quantized time is the start plus the seconds in milliseconds rounded half away from
    // zero, for seconds from 0 to 1,200 inclusive; anything outside, not a number or an overflowing
    // sum is none. The first inside time is the next whole millisecond after the open boundary: floor
    // of the milliseconds plus 1, so 0 s is 1 ms and 1,199.9999 s is 1,200,000 ms; 1,200 s is past the horizon.
    #[test]
    fn the_two_time_quantizers_are_exact_at_their_edges() {
        assert_eq!(quantized_time_ms(1_000, 0.0), Some(1_000));
        assert_eq!(quantized_time_ms(1_000, 0.000_4), Some(1_000));
        assert_eq!(quantized_time_ms(1_000, 0.000_5), Some(1_001));
        assert_eq!(quantized_time_ms(1_000, 1_200.0), Some(1_201_000));
        assert_eq!(quantized_time_ms(1_000, 1_200.000_1), None);
        assert_eq!(quantized_time_ms(1_000, -0.000_1), None);
        assert_eq!(quantized_time_ms(1_000, f64::NAN), None);
        assert_eq!(quantized_time_ms(1_000, f64::INFINITY), None);
        assert_eq!(quantized_time_ms(i64::MAX, 1.0), None);
        assert_eq!(quantized_time_ms(i64::MAX - 1_000, 1.0), Some(i64::MAX));

        assert_eq!(first_inside_ms(1_000, 0.0), Some(1_001));
        assert_eq!(first_inside_ms(1_000, 1.5), Some(2_501));
        assert_eq!(first_inside_ms(0, 1_199.999_9), Some(1_200_000));
        assert_eq!(first_inside_ms(0, 1_200.0), None);
        assert_eq!(first_inside_ms(0, 1_200.000_1), None);
        assert_eq!(first_inside_ms(0, -0.001), None);
        assert_eq!(first_inside_ms(0, f64::NAN), None);
        assert_eq!(first_inside_ms(i64::MAX, 0.0), None);
    }

    // Derivation: the first loss is at time 0 when the pair is inside now, else the first whole
    // millisecond after the span's start when that is within the segment (equal to it included), none
    // when it is after the segment's end, and a refusal when it cannot be represented.
    #[test]
    fn the_first_loss_offset_is_exact_at_the_segment_edge() {
        let span = |lo: f64, now: bool| crate::solve::Span {
            lo,
            hi: lo + 1.0,
            now,
        };
        assert_eq!(loss_offset_ms(&span(5.0, true), 30_000), Ok(Some(0)));
        assert_eq!(loss_offset_ms(&span(0.0, false), 30_000), Ok(Some(1)));
        assert_eq!(
            loss_offset_ms(&span(29.999, false), 30_000),
            Ok(Some(30_000))
        );
        assert_eq!(loss_offset_ms(&span(30.0, false), 30_000), Ok(None));
        assert_eq!(
            loss_offset_ms(&span(f64::NAN, false), 30_000),
            Err(ProbeRefusal::InvalidTimeAxis)
        );
        assert_eq!(
            loss_offset_ms(&span(1_300.0, false), 30_000),
            Err(ProbeRefusal::InvalidTimeAxis)
        );
    }

    // Derivation: the known closest approach keeps the smaller miss and its segment; an equal miss
    // keeps the lower segment; a larger one changes nothing. A segment cannot beat it when its floor
    // is larger, or equal with a later segment, and can when it is smaller, or equal in an earlier
    // or the same segment.
    #[test]
    fn the_known_miss_keeps_the_smaller_and_the_earlier_and_judges_floors_exactly() {
        let mut known = Known {
            miss_m: f64::INFINITY,
            index: PROBE_MAX_SAMPLES,
        };
        known.note(500.0, 7);
        assert_eq!((known.miss_m, known.index), (500.0, 7));
        known.note(500.0, 9);
        assert_eq!((known.miss_m, known.index), (500.0, 7));
        known.note(500.0, 3);
        assert_eq!((known.miss_m, known.index), (500.0, 3));
        known.note(600.0, 1);
        assert_eq!((known.miss_m, known.index), (500.0, 3));
        known.note(400.0, 12);
        assert_eq!((known.miss_m, known.index), (400.0, 12));
        assert!(known.beats(400.1, 0));
        assert!(known.beats(400.0, 13));
        assert!(!known.beats(400.0, 12));
        assert!(!known.beats(400.0, 11));
        assert!(!known.beats(399.9, 99));
        assert!(!known.beats(f64::NAN, 99));
    }

    // Derivation: the lowest floor is the first segment of the smallest horizontal floor, segments with
    // no floor are passed over, and none at all is none.
    #[test]
    fn the_lowest_floor_is_the_first_of_the_smallest_and_none_when_there_is_none() {
        let floor = |m: f64| {
            Some(SegmentFloor {
                horizontal_m: m,
                vertical_ft: 0.0,
            })
        };
        assert_eq!(lowest_floor(&[]), None);
        assert_eq!(lowest_floor(&[None, None]), None);
        assert_eq!(
            lowest_floor(&[None, floor(9.0), None, floor(5.0), floor(5.0), floor(6.0)]),
            Some(3)
        );
        assert_eq!(lowest_floor(&[floor(2.0), floor(3.0)]), Some(0));
        assert_eq!(lowest_floor(&[floor(f64::NAN), floor(3.0)]), Some(0));
    }

    // Derivation: the accepted ranges are the limits themselves (inclusive) and a number that is not a
    // number is outside; a miss is usable when finite and not negative in both parts, zero included.
    #[test]
    fn the_range_checks_hold_at_their_limits_and_refuse_what_is_not_a_number() {
        assert!(within(1_000_000.0, 1_000_000.0));
        assert!(within(-1_000_000.0, 1_000_000.0));
        assert!(!within(1_000_000.1, 1_000_000.0));
        assert!(!within(f64::NAN, 1.0));
        assert!(within(f64::INFINITY, f64::INFINITY));
        assert!(projection_in_range(
            1_000_000.0,
            -1_000_000.0,
            4_000.0,
            -4_000.0
        ));
        for (rx, ry, vx, vy) in [
            (1_000_000.1, 0.0, 0.0, 0.0),
            (0.0, -1_000_000.1, 0.0, 0.0),
            (0.0, 0.0, 4_000.1, 0.0),
            (0.0, 0.0, 0.0, -4_000.1),
            (f64::NAN, 0.0, 0.0, 0.0),
            (0.0, 0.0, 0.0, f64::NAN),
        ] {
            assert!(!projection_in_range(rx, ry, vx, vy), "{rx} {ry} {vx} {vy}");
        }
        assert!(vertical_in_range(1_000_000.0, -1_000_000.0, 2_000.0));
        for (dz, dz_end, dvz) in [
            (1_000_000.1, 0.0, 0.0),
            (0.0, -1_000_000.1, 0.0),
            (0.0, 0.0, 2_000.1),
            (0.0, 0.0, f64::NAN),
        ] {
            assert!(!vertical_in_range(dz, dz_end, dvz), "{dz} {dz_end} {dvz}");
        }
        assert!(miss_valid(0.0, 0.0));
        assert!(!miss_valid(-0.1, 0.0));
        assert!(!miss_valid(0.0, -0.1));
        assert!(!miss_valid(f64::NAN, 0.0));
        assert!(!miss_valid(0.0, f64::INFINITY));
    }

    // Derivation: two aircraft more than 1,000 km apart cannot be put on one chart, a relative speed
    // over 4,000 m/s is out of the probe's range, and a vertical closure over 2,000 ft/s is too; each
    // is the one refusal of the segment, found whether or not the segment is the likeliest closest one.
    // REQ: OA-ENC-023
    #[test]
    fn a_pair_beyond_the_chart_or_the_speed_or_the_climb_range_is_refused() {
        let a = plain(1, 1);
        // 100 degrees of longitude apart on the equator: over 1,000 km
        let apart = trajectory(2, 2, [1_000_000_000; 4], [10_000; 4]);
        refused_with(&a, &apart, ProbeRefusal::ProjectionOutOfBounds);
        // B moves 1.5 degrees of longitude (about 167 km) between two samples 30 s apart: 5.6 km/s
        let mut fast = plain(2, 2);
        for k in 20..41 {
            fast.lon_e7[k] = 15_000_000;
        }
        refused_with(&a, &fast, ProbeRefusal::ProjectionOutOfBounds);
        // B climbs 70,000 ft between two samples 30 s apart: 2,333 ft/s
        let mut climb = plain(2, 2);
        for k in 20..41 {
            climb.altitude_ft[k] = 80_000;
        }
        refused_with(&a, &climb, ProbeRefusal::ProjectionOutOfBounds);
    }

    // Derivation: two axes that are each valid (553 samples whose gaps are all 2,174 or 2,173 ms
    // and whose last time is 1,200,000 ms after the issue time) but that differ at one interior
    // knot, by 1 ms (the gaps either side become 2,174 and 2,173 ms), are not one shared axis; the pair is refused.
    // REQ: OA-ENC-023
    #[test]
    fn two_valid_time_axes_that_differ_at_one_knot_are_refused() {
        let many = |address: u32, byte: u8| {
            let mut t = plain(address, byte);
            t.sample_count = 553;
            for k in 0..553usize {
                t.time_ms[k] = t.state_ms + (1_200_000 * k as i64) / 552;
            }
            t
        };
        let a = many(1, 1);
        let mut b = many(2, 2);
        assert_eq!(probe_pair(&a, &b).refusal, ProbeRefusal::None);
        let gap_before = b.time_ms[300] - b.time_ms[299];
        let gap_after = b.time_ms[301] - b.time_ms[300];
        assert_eq!((gap_before, gap_after), (2_173, 2_174));
        b.time_ms[300] += 1;
        assert!(time_axis_ok(&b, 553));
        assert_eq!(
            (
                b.time_ms[300] - b.time_ms[299],
                b.time_ms[301] - b.time_ms[300]
            ),
            (2_174, 2_173)
        );
        refused_with(&a, &b, ProbeRefusal::InvalidTimeAxis);
        refused_with(&b, &a, ProbeRefusal::InvalidTimeAxis);
    }

    // Derivation: a segment whose loss begins exactly at its last instant has no strict
    // millisecond inside it (the first is the next one, 1,001 ms into a 1,000 ms segment), so the
    // segment gives no loss time, and its closest approach is still taken: A and B level 5 m
    // vertically apart, B 9,260 m + 100 m away closing at 100 m/s, which enters the 9,260 m limit
    // at 1 s, the end of the segment, and at its end is 9,260 m away.
    // REQ: OA-ENC-023
    #[test]
    fn a_loss_that_begins_at_the_end_of_its_segment_gives_no_loss_time_in_it() {
        let segment = Segment {
            time0: 5_000,
            duration_ms: 1_000,
            duration_s: 1.0,
            rx: PROBE_HORIZONTAL_M + 100.0,
            ry: 0.0,
            vx: -100.0,
            vy: 0.0,
            dz: 5.0,
            dvz: 0.0,
        };
        let entry = horizontal_span(
            segment.rx,
            segment.ry,
            segment.vx,
            segment.vy,
            PROBE_HORIZONTAL_M,
            1.0,
        )
        .unwrap();
        assert_eq!(entry.lo, 1.0);
        let a = plain(1, 1);
        let b = plain(2, 2);
        let mut out = result(&a, &b, ProbeStatus::Clear, ProbeRefusal::None);
        let mut best = f64::INFINITY;
        let limits = (PROBE_HORIZONTAL_M, PROBE_VERTICAL_FT);
        let miss = fold_segment(&mut out, &mut best, &segment, limits).unwrap();
        assert_eq!(out.first_loss_ms, NO_PROBE_TIME_MS);
        assert_eq!(miss, PROBE_HORIZONTAL_M);
        assert_eq!(out.cpa_ms, 6_000);
        assert_eq!(out.cpa_horizontal_m, PROBE_HORIZONTAL_M);
        assert_eq!(out.cpa_vertical_ft, 5.0);
        assert_eq!(out.examined_segments, 1);
    }

    // Derivation: the geodesic inverse is solved, with a finite distance, for pairs on the poles, on
    // either side of the date line, antipodal and nearly antipodal, and coincident; `local` keeps
    // the pairs within 1,000 km (a pair a pole apart, 10,002 km, is out of range) with the exact
    // distance of a degree of latitude, and the azimuth of the pole to pole pair is due north.
    // REQ: OA-ENC-023
    #[test]
    fn the_local_chart_is_finite_or_refused_at_the_poles_the_date_line_and_the_antipode() {
        let at = |lat: f64, lon: f64| LatLon::new(lat, lon).unwrap();
        let pairs = [
            (at(90.0, 0.0), at(-90.0, 0.0)),
            (at(90.0, 0.0), at(90.0, 180.0)),
            (at(0.0, 179.9999999), at(0.0, -179.9999999)),
            (at(0.0, 0.0), at(0.0, 180.0)),
            (at(0.0, 0.0), at(0.5, 179.5)),
            (at(45.0, 10.0), at(-45.0, -170.0)),
            (at(0.0, 0.0), at(0.0, 0.0)),
            (at(89.9999999, 0.0), at(89.9999999, 180.0)),
        ];
        for (a, b) in pairs {
            let inverse = wgs84().inverse(a, b).unwrap();
            assert!(inverse.distance_m.is_finite() && inverse.distance_m >= 0.0);
            assert!(inverse.azimuth1_deg.is_finite());
        }
        assert_eq!(local(at(90.0, 0.0), at(-90.0, 0.0)), None);
        assert_eq!(local(at(0.0, 0.0), at(0.0, 180.0)), None);
        assert_eq!(local(at(0.0, 0.0), at(0.0, 0.0)), Some((0.0, 0.0)));
        let (x, y) = local(at(0.0, 179.9999999), at(0.0, -179.9999999)).unwrap();
        assert!(x > 0.0 && x < 1.0 && y.abs() < 1.0e-6);
    }
}
