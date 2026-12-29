//! Time-synchronous segment boxes: a second, exact prefilter behind the whole-horizon box test
//! (shell, A8; OA-REG-074).
//!
//! The probe compares two flights on one shared timeline, so two flights whose whole-horizon boxes
//! overlap can still be nowhere near each other at the same time (crossing paths flown minutes
//! apart). Each flight's 40 thirty-second segments get a box of every position and altitude the
//! flight takes in that segment, computed once per cycle. A pair is provably clear when, in every
//! segment, the two boxes widened by the probe's reach are disjoint horizontally or vertically.
//!
//! Derivation of the reach. The probe reports a loss when two flights are within
//! `PROBE_HORIZONTAL_M` and `PROBE_VERTICAL_FT` at the same instant, measuring in a local
//! projection. The reach used here is the whole-horizon prefilter's: the probe's values with a tenth
//! added for the projection and a fixed margin (1,000 m, 100 ft) for the bulge of a geodesic between
//! two samples and the rounding of the integer reach (`PREFILTER_REACH_M`, `PREFILTER_REACH_FT`).
//! Widening one segment's box by the reach and finding the other flight's box outside it means no
//! point of one flight's path in that segment, at any time, is within the reach of any point of the
//! other's, so none is within the probe's separation at the shared instant. The longitude reach is
//! taken at the larger of the two flights' absolute latitudes, which is the widest. Where conflict
//! alert's volumes give a larger vertical minimum, the higher flight's boxes reach lower by the
//! difference ([`widen_for_minima`]).
//!
//! A pair is never cleared here when its flights have different state epochs (the probe refuses
//! those), when either has no complete segment boxes, or when either is at a position the
//! whole-horizon test always admits (near a pole or the antimeridian).

use crate::conflict_probe::{RouteLegs, EMPTY_PROBE_TRAJECTORY, EMPTY_ROUTE_LEGS};
use crate::probe_cycle::{
    r95_whole_m, reach_lat_e7, reach_lon_e7, span_lat_e7, span_lon_e7, spans_meet, FlightBox,
    PREFILTER_REACH_FT, PREFILTER_REACH_M,
};
use oa_ca::probe::{ProbeTrajectory, PROBE_HORIZON_MS, PROBE_MAX_GAP_MS, PROBE_VERTICAL_FT};
use oa_ca::probe_minima::{ProbeMinima, Stretch};
use oa_ca::{COAST_V_ALLOWANCE_FT, RVSM_FLOOR_FT, RVSM_SEPARATION_FT};
use oa_flight::trajectory as t;

/// Segment length: the probe's longest gap between samples, which its time axis requires.
const SEGMENT_MS: i64 = PROBE_MAX_GAP_MS;
/// Segments in the probe's horizon.
pub(crate) const SEGMENTS: usize = (PROBE_HORIZON_MS / PROBE_MAX_GAP_MS) as usize;

/// The extent of one flight in one segment, fixed-point degrees and feet. An unknown altitude
/// makes the band unbounded, so the segment is never cleared on altitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SegmentBox {
    lat_min: i32,
    lat_max: i32,
    lon_min: i32,
    lon_max: i32,
    alt_min: i32,
    alt_max: i32,
}

const EMPTY_BOX: SegmentBox = SegmentBox {
    lat_min: i32::MAX,
    lat_max: i32::MIN,
    lon_min: i32::MAX,
    lon_max: i32::MIN,
    alt_min: i32::MAX,
    alt_max: i32::MIN,
};

/// One flight's boxes over the horizon.
pub(crate) type FlightSegments = [SegmentBox; SEGMENTS];

/// No boxes yet, for fixed tables sized at start.
pub(crate) const EMPTY_SEGMENTS: FlightSegments = [EMPTY_BOX; SEGMENTS];

impl SegmentBox {
    fn add(&mut self, lat: i32, lon: i32, alt: i32) {
        self.lat_min = self.lat_min.min(lat);
        self.lat_max = self.lat_max.max(lat);
        self.lon_min = self.lon_min.min(lon);
        self.lon_max = self.lon_max.max(lon);
        if alt == t::NO_ALTITUDE_FT {
            self.alt_min = i32::MIN;
            self.alt_max = i32::MAX;
        } else {
            self.alt_min = self.alt_min.min(alt);
            self.alt_max = self.alt_max.max(alt);
        }
    }
}

/// Fill `out` from a sampled trajectory: a sample at a segment's end belongs to that segment and
/// the next. False, with `out` not to be used, unless every segment holds at least its two end
/// samples (a trajectory that does not cover the whole horizon is never cleared).
pub(crate) fn segments_of(trajectory: &ProbeTrajectory, out: &mut FlightSegments) -> bool {
    let mut counts = [0u16; SEGMENTS];
    for slot in out.iter_mut() {
        *slot = EMPTY_BOX;
    }
    let count = usize::from(trajectory.sample_count);
    let samples = trajectory
        .time_ms
        .iter()
        .zip(&trajectory.lat_e7)
        .zip(&trajectory.lon_e7)
        .zip(&trajectory.altitude_ft)
        .take(count);
    for (((&time, &lat), &lon), &alt) in samples {
        let Some(offset) = time.checked_sub(trajectory.state_ms) else {
            return false;
        };
        if !(0..=PROBE_HORIZON_MS).contains(&offset) {
            return false;
        }
        let index = (offset / SEGMENT_MS) as usize;
        let on_edge = offset % SEGMENT_MS == 0;
        // A sample on a boundary closes the segment before it and opens the one after.
        for segment in [index.checked_sub(1).filter(|_| on_edge), Some(index)]
            .into_iter()
            .flatten()
        {
            if let (Some(slot), Some(seen)) = (out.get_mut(segment), counts.get_mut(segment)) {
                slot.add(lat, lon, alt);
                *seen += 1;
            }
        }
    }
    // Widen each segment's box by the flight's radius (see `FlightBox::of`).
    let radius_m = r95_whole_m(trajectory.r95_mm);
    if radius_m > 0 {
        let lat_span = span_lat_e7(radius_m);
        for slot in out.iter_mut() {
            if slot.lat_min <= slot.lat_max {
                let lon_span = span_lon_e7(
                    radius_m,
                    i64::from(slot.lat_min.abs().max(slot.lat_max.abs())).saturating_add(lat_span),
                );
                let (lat_span, lon_span) = (
                    i32::try_from(lat_span).unwrap_or(i32::MAX),
                    i32::try_from(lon_span).unwrap_or(i32::MAX),
                );
                slot.lat_min = slot.lat_min.saturating_sub(lat_span);
                slot.lat_max = slot.lat_max.saturating_add(lat_span);
                slot.lon_min = slot.lon_min.saturating_sub(lon_span);
                slot.lon_max = slot.lon_max.saturating_add(lon_span);
            }
        }
    }
    counts.iter().all(|&seen| seen >= 2)
}

/// How far to the side one flight can be from the box of another it loses separation with in the
/// same segment, beyond the prefilter's reach: the most any flight moves in one segment, on each
/// axis, and the radii.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Aside {
    radii_m: i64,
    lat_e7: i64,
    lon_e7: i64,
}

/// [`Aside`] over the flights of a cycle. One that every pair of is admitted has no part in it.
pub(crate) fn aside_of(
    widest_radius_m: i64,
    boxes: &[FlightBox],
    segments: &[FlightSegments],
) -> Aside {
    let mut aside = Aside {
        radii_m: 2 * widest_radius_m,
        ..Aside::default()
    };
    let screened = boxes.iter().zip(segments);
    for (_, of_flight) in screened.filter(|(extent, _)| !extent.always_admitted()) {
        for slot in of_flight {
            let moved = |low: i32, high: i32| i64::from(high) - i64::from(low);
            aside.lat_e7 = aside.lat_e7.max(moved(slot.lat_min, slot.lat_max));
            aside.lon_e7 = aside.lon_e7.max(moved(slot.lon_min, slot.lon_max));
        }
    }
    aside
}

/// Lower the floors of a flight's whole-horizon box and segment boxes by what the vertical minimum
/// of its pairs can be over `PROBE_VERTICAL_FT`, with a tenth added, so that `PREFILTER_REACH_FT`
/// stays the reach between any two boxes. A flight with no larger minimum near its path keeps its
/// boxes.
///
/// The higher flight of a pair at a loss answers for the pair, so the lower one's box needs
/// nothing. The pair's minimum is the largest at its places and their midpoint's in the segment
/// (`ProbeMinima`), and those lie no further below the higher flight's box than the widest minimum
/// and no further to the side than the reach and `aside`. One above the higher flight's box means
/// that the lower flight has been above it, and then the two boxes meet as they are. A segment lies
/// in the whole horizon, so its minimum is no larger.
pub(crate) fn widen_for_minima(
    minima: &ProbeMinima<'_>,
    aside: &Aside,
    extent: &mut FlightBox,
    segments: &mut FlightSegments,
) {
    let aside_m = PREFILTER_REACH_M + aside.radii_m;
    let lat_aside = span_lat_e7(aside_m) + aside.lat_e7;
    let lon_aside =
        span_lon_e7(aside_m, extent.abs_lat_e7().saturating_add(lat_aside)) + aside.lon_e7;
    let below_ft = minima.widest_ft().ceil() as i64;
    let anywhere = extent.always_admitted();
    let extra_ft = |lat: (i64, i64), lon: (i64, i64), alt: (i64, i64)| {
        let minimum_ft = if anywhere {
            minima.widest_ft()
        } else {
            minima.over(&Stretch {
                lat_e7: (lat.0 - lat_aside, lat.1 + lat_aside),
                lon_e7: (lon.0 - lon_aside, lon.1 + lon_aside),
                alt_ft: (alt.0.saturating_sub(below_ft), alt.1),
            })
        };
        ((minimum_ft - PROBE_VERTICAL_FT) * 1.1).ceil() as i64
    };
    let whole = extra_ft(
        (extent.lat_min, extent.lat_max),
        (extent.lon_min, extent.lon_max),
        (extent.alt_min, extent.alt_max),
    );
    if whole == 0 {
        return;
    }
    extent.alt_min = extent.alt_min.saturating_sub(whole);
    for slot in segments.iter_mut() {
        let extra = extra_ft(
            (i64::from(slot.lat_min), i64::from(slot.lat_max)),
            (i64::from(slot.lon_min), i64::from(slot.lon_max)),
            (i64::from(slot.alt_min), i64::from(slot.alt_max)),
        );
        slot.alt_min = slot
            .alt_min
            .saturating_sub(i32::try_from(extra).unwrap_or(i32::MAX));
    }
}

/// Widen the boxes of a flight by what its pairs' vertical minimum can be over the prefilter's
/// there, up and down, for its own part: the coasting allowance of a coasting track, and for a flight
/// not approved for RVSM that comes to FL 290 the rest of the 2,000 ft, so that the other flight's
/// boxes need nothing, whichever is higher.
pub(crate) fn widen_vertical(
    trajectory: &ProbeTrajectory,
    extent: &mut FlightBox,
    segments: Option<&mut FlightSegments>,
) {
    let unapproved = trajectory.no_rvsm != 0 && (extent.alt_max as f64) >= RVSM_FLOOR_FT;
    let mut extra_ft = 0.0;
    if unapproved {
        extra_ft += RVSM_SEPARATION_FT - PROBE_VERTICAL_FT;
    }
    if trajectory.coasting != 0 {
        extra_ft += COAST_V_ALLOWANCE_FT;
    }
    if extra_ft == 0.0 {
        return;
    }
    let extra = (extra_ft * 1.1).ceil() as i64;
    extent.alt_min = extent.alt_min.saturating_sub(extra);
    extent.alt_max = extent.alt_max.saturating_add(extra);
    let extra = i32::try_from(extra).unwrap_or(i32::MAX);
    for slot in segments.into_iter().flatten() {
        slot.alt_min = slot.alt_min.saturating_sub(extra);
        slot.alt_max = slot.alt_max.saturating_add(extra);
    }
}

/// Write the tables' entries up to and including `slot`, never more than the reserved capacity,
/// so nothing is allocated. A slot is at most the number of entries already written.
pub(crate) fn fill_to(
    trajectories: &mut Vec<ProbeTrajectory>,
    segments: &mut Vec<FlightSegments>,
    legs: &mut Vec<RouteLegs>,
    slot: usize,
    capacity: usize,
) {
    let end = slot.saturating_add(1).min(capacity);
    while trajectories.len() < end {
        trajectories.push(EMPTY_PROBE_TRAJECTORY);
    }
    while segments.len() < end {
        segments.push(EMPTY_SEGMENTS);
    }
    while legs.len() < end {
        legs.push(EMPTY_ROUTE_LEGS);
    }
}

/// The first segment in which the two flights' boxes, widened by the reach, are disjoint neither
/// horizontally nor in altitude, so the pair cannot be inside its minimum before it starts. `None`
/// when there is none: the pair is provably clear. `a_box` and `b_box` are the whole-horizon boxes.
pub(crate) fn first_meeting(
    a: &FlightSegments,
    a_box: &FlightBox,
    b: &FlightSegments,
    b_box: &FlightBox,
) -> Option<usize> {
    if a_box.always_admitted() || b_box.always_admitted() {
        return Some(0);
    }
    let reach_lat = reach_lat_e7();
    let reach_lon = reach_lon_e7(
        a_box
            .abs_lat_e7()
            .max(b_box.abs_lat_e7())
            .saturating_add(reach_lat),
    );
    // Each segment is separated by latitude, by longitude or by altitude; the cheapest test first.
    a.iter().zip(b).position(|(x, y)| {
        !(disjoint(x.lat_min, x.lat_max, y.lat_min, y.lat_max, reach_lat)
            || disjoint(x.lon_min, x.lon_max, y.lon_min, y.lon_max, reach_lon)
            || disjoint(
                x.alt_min,
                x.alt_max,
                y.alt_min,
                y.alt_max,
                PREFILTER_REACH_FT,
            ))
    })
}

/// True when [`first_meeting`] finds no segment.
#[cfg(test)]
pub(crate) fn provably_clear(
    a: &FlightSegments,
    a_box: &FlightBox,
    b: &FlightSegments,
    b_box: &FlightBox,
) -> bool {
    first_meeting(a, a_box, b, b_box).is_none()
}

/// True when two closed spans stay more than `reach` apart (the complement of `spans_meet`).
fn disjoint(a_min: i32, a_max: i32, b_min: i32, b_max: i32, reach: i64) -> bool {
    !spans_meet(
        i64::from(a_min),
        i64::from(a_max),
        i64::from(b_min),
        i64::from(b_max),
        reach,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::conflict_probe::EMPTY_PROBE_TRAJECTORY;

    /// A trajectory on the 30-second grid whose position at grid step `k` is `at(k)` (lat, lon, alt),
    /// plus the given extra samples (offset in ms, lat, lon, alt) in time order.
    fn trajectory(
        at: impl Fn(usize) -> (i32, i32, i32),
        extra: &[(i64, i32, i32, i32)],
    ) -> ProbeTrajectory {
        let mut samples: Vec<(i64, i32, i32, i32)> = (0..=SEGMENTS)
            .map(|k| {
                let (lat, lon, alt) = at(k);
                (k as i64 * SEGMENT_MS, lat, lon, alt)
            })
            .collect();
        samples.extend_from_slice(extra);
        samples.sort_by_key(|sample| sample.0);
        let mut out = EMPTY_PROBE_TRAJECTORY;
        out.state_ms = 1_000_000;
        out.sample_count = u16::try_from(samples.len()).unwrap();
        for (index, (offset, lat, lon, alt)) in samples.into_iter().enumerate() {
            out.time_ms[index] = 1_000_000 + offset;
            out.lat_e7[index] = lat;
            out.lon_e7[index] = lon;
            out.altitude_ft[index] = alt;
        }
        out
    }

    fn boxes(trajectory: &ProbeTrajectory) -> (FlightSegments, FlightBox) {
        let mut segments = EMPTY_SEGMENTS;
        assert!(segments_of(trajectory, &mut segments));
        (segments, FlightBox::of(trajectory))
    }

    // A sample on a segment's boundary closes that segment and opens the next; one inside belongs
    // to its segment alone; an unknown altitude makes that segment's band unbounded.
    // REQ: OA-REG-074
    #[test]
    fn a_segment_box_holds_every_sample_inside_it_and_both_its_ends() {
        let walk = trajectory(
            |k| (0, i32::try_from(k).unwrap() * 1_000, 10_000),
            // A turn between grid steps 1 and 2: the path goes 5,000 north at 45 s.
            &[(45_000, 5_000, 1_500, 10_000)],
        );
        let (segments, _) = boxes(&walk);
        // Segment 0 runs from step 0 to step 1.
        assert_eq!((segments[0].lon_min, segments[0].lon_max), (0, 1_000));
        // Segment 1 runs from step 1 to step 2 and holds the 45 s vertex.
        assert_eq!((segments[1].lat_min, segments[1].lat_max), (0, 5_000));
        assert_eq!((segments[1].lon_min, segments[1].lon_max), (1_000, 2_000));
        // The vertex is in no other segment.
        assert_eq!(segments[0].lat_max, 0);
        assert_eq!(segments[2].lat_max, 0);
        assert_eq!(
            segments[SEGMENTS - 1].lon_max,
            i32::try_from(SEGMENTS).unwrap() * 1_000
        );
        let unknown = trajectory(
            |k| (0, 0, if k == 4 { t::NO_ALTITUDE_FT } else { 10_000 }),
            &[],
        );
        let (segments, _) = boxes(&unknown);
        // Grid step 4 closes segment 3 and opens segment 4.
        assert_eq!(
            (segments[3].alt_min, segments[3].alt_max),
            (i32::MIN, i32::MAX)
        );
        assert_eq!(
            (segments[4].alt_min, segments[4].alt_max),
            (i32::MIN, i32::MAX)
        );
        assert_eq!((segments[2].alt_min, segments[2].alt_max), (10_000, 10_000));
        assert_eq!((segments[5].alt_min, segments[5].alt_max), (10_000, 10_000));
    }

    // A trajectory that does not cover the whole horizon, or has a sample outside it, has no
    // boxes and is never cleared.
    // REQ: OA-REG-074
    #[test]
    fn a_trajectory_that_does_not_cover_the_horizon_has_no_segment_boxes() {
        let full = trajectory(|_| (0, 0, 10_000), &[]);
        let mut segments = EMPTY_SEGMENTS;
        assert!(segments_of(&full, &mut segments));
        let mut short = full;
        short.sample_count = 20;
        assert!(!segments_of(&short, &mut segments));
        let mut late = full;
        late.time_ms[40] = late.state_ms + 1_200_001;
        assert!(!segments_of(&late, &mut segments));
        let mut early = full;
        early.time_ms[0] = early.state_ms - 1;
        assert!(!segments_of(&early, &mut segments));
        assert!(!segments_of(&EMPTY_PROBE_TRAJECTORY, &mut segments));
    }

    const DEGREE: i32 = 10_000_000;

    // Paths that cross but are never in the same place at the same time are cleared; the same paths
    // flown together are not.
    // REQ: OA-REG-074
    #[test]
    fn paths_crossed_at_different_times_are_cleared_and_at_the_same_time_are_not() {
        // One flies east along the equator, one flies north along longitude 0.5 degrees.
        let east = |lead: usize| {
            trajectory(
                move |k| (0, i32::try_from(k + lead).unwrap() * 1_000_000, 10_000),
                &[],
            )
        };
        let north = |lead: usize| {
            trajectory(
                move |k| {
                    (
                        i32::try_from(k + lead).unwrap() * 100_000 - 2_000_000,
                        DEGREE / 2,
                        10_000,
                    )
                },
                &[],
            )
        };
        // East reaches longitude 0.5 degrees (step 5) as north reaches latitude 0 (step 20 less lead).
        let (e, e_box) = boxes(&east(0));
        let (n_same_time, n_box) = boxes(&north(0));
        assert!(boxes_overlap(&e_box, &n_box));
        // North at step 20 is at latitude 0: east is there at step 5, so 15 steps apart: cleared.
        assert!(provably_clear(&e, &e_box, &n_same_time, &n_box));
        // North starting 15 steps further on is at latitude 0 at step 5, when east is at 0.5 degrees.
        let (n_together, n_together_box) = boxes(&north(15));
        assert!(!provably_clear(&e, &e_box, &n_together, &n_together_box));
    }

    fn boxes_overlap(a: &FlightBox, b: &FlightBox) -> bool {
        crate::probe_cycle::boxes_may_conflict(a, b)
    }

    // Disjoint altitude bands clear a pair in every segment even when the paths coincide; an
    // unknown altitude never does; and the reach is inclusive at its edge.
    // REQ: OA-REG-074
    #[test]
    fn altitude_bands_and_the_reach_edge_decide_each_segment() {
        let low = trajectory(|_| (0, 0, 10_000), &[]);
        let (low_segments, low_box) = boxes(&low);
        let above = |apart: i32| trajectory(move |_| (0, 0, 10_000 + apart), &[]);
        let reach_ft = i32::try_from(PREFILTER_REACH_FT).unwrap();
        let (high, high_box) = boxes(&above(reach_ft));
        assert!(!provably_clear(&low_segments, &low_box, &high, &high_box));
        let (higher, higher_box) = boxes(&above(reach_ft + 1));
        assert!(provably_clear(
            &low_segments,
            &low_box,
            &higher,
            &higher_box
        ));
        let unknown = trajectory(|_| (0, 0, t::NO_ALTITUDE_FT), &[]);
        let (unknown_segments, unknown_box) = boxes(&unknown);
        assert!(!provably_clear(
            &low_segments,
            &low_box,
            &unknown_segments,
            &unknown_box
        ));
        // Horizontally: the same altitude, apart in latitude by the reach and by one more.
        let reach_lat = i32::try_from(reach_lat_e7()).unwrap();
        let north = |apart: i32| trajectory(move |_| (apart, 0, 10_000), &[]);
        let (touch, touch_box) = boxes(&north(reach_lat));
        assert!(!provably_clear(&low_segments, &low_box, &touch, &touch_box));
        let (past, past_box) = boxes(&north(reach_lat + 1));
        assert!(provably_clear(&low_segments, &low_box, &past, &past_box));
        // A flight at an edge is never cleared, however far away.
        let polar = trajectory(|_| (850_000_000, 0, 10_000), &[]);
        let (polar_segments, polar_box) = boxes(&polar);
        assert!(!provably_clear(
            &low_segments,
            &low_box,
            &polar_segments,
            &polar_box
        ));
    }
}
