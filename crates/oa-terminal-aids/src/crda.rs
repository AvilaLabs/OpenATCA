//! The converging-runway ghost. Core (pure).
//!
//! An approach is a reference point, an inbound course (the direction of flight, degrees
//! clockwise from north), a maximum distance back from the reference point along the course, and
//! a half-width either side of it. For a position the plane gives two numbers: the distance `d`
//! back from the reference point along the course (negative past it) and the signed lateral
//! offset `l` to the right of the course. The position is inside the region when
//! `0 <= d <= max_distance` and `|l| <= half_width`, both edges included.
//!
//! The ghost of an aircraft inside its own region is the point on the other approach with
//! distance `d + offset` and the same signed lateral offset `l`. The offset is zero in tie mode
//! and the stagger distance in stagger mode. The ghost is not tested against the other region:
//! it is where the aircraft would be, and the caller decides what to do with it.
//!
//! The limits below are our own choices, not FAA values. They keep every product finite and make
//! a unit or frame mistake a refusal.

/// The largest coordinate magnitude, metres, on either axis, for a position or a reference point.
pub const MAX_COORD_M: f64 = 200_000.0;
/// The smallest maximum distance and the smallest half-width, metres.
pub const MIN_EXTENT_M: f64 = 1.0;
/// The largest maximum distance, metres.
pub const MAX_DISTANCE_M: f64 = 100_000.0;
/// The largest half-width, metres.
pub const MAX_HALF_WIDTH_M: f64 = 20_000.0;
/// The largest stagger distance, metres.
pub const MAX_STAGGER_M: f64 = 20_000.0;

/// A position in the local plane, metres east and north of its origin. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Point {
    pub east_m: f64,
    pub north_m: f64,
}

/// One approach configuration. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Approach {
    /// The reference point the distance is measured to.
    pub reference: Point,
    /// The inbound course, degrees clockwise from north, in `[0, 360)`.
    pub course_deg: f64,
    /// The region's length back from the reference point, metres.
    pub max_distance_m: f64,
    /// The region's half-width either side of the course, metres.
    pub half_width_m: f64,
}

/// How the ghost's distance is adapted.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub enum Mode {
    /// The ghost is at the aircraft's own distance.
    Tie,
    /// The ghost is this many metres further back than the aircraft's own distance.
    Stagger { distance_m: f64 },
}

/// The ghost of an aircraft. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Ghost {
    /// Where the ghost is, in the same plane.
    pub position: Point,
    /// The ghost's distance back from the other approach's reference point, metres.
    pub distance_m: f64,
    /// The signed lateral offset, metres, positive to the right of the course. The aircraft's own.
    pub lateral_m: f64,
}

/// What the ghost computation decided for an accepted input.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub enum Outcome {
    /// The aircraft is outside its own region.
    NoGhost,
    /// The aircraft is inside its own region.
    Ghost(Ghost),
}

/// Why an input was refused. Each has a slot in [`RefusalCounts`]. A refusal is never reported
/// as [`Outcome::NoGhost`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A coordinate of the aircraft's position is not finite.
    PositionNotFinite,
    /// A coordinate of the aircraft's position is past [`MAX_COORD_M`].
    PositionOutOfRange,
    /// A coordinate of a reference point is not finite.
    ReferenceNotFinite,
    /// A coordinate of a reference point is past [`MAX_COORD_M`].
    ReferenceOutOfRange,
    /// A course is not finite.
    CourseNotFinite,
    /// A course is outside `[0, 360)`.
    CourseOutOfRange,
    /// A maximum distance is not finite.
    MaxDistanceNotFinite,
    /// A maximum distance is outside `[MIN_EXTENT_M, MAX_DISTANCE_M]`.
    MaxDistanceOutOfRange,
    /// A half-width is not finite.
    HalfWidthNotFinite,
    /// A half-width is outside `[MIN_EXTENT_M, MAX_HALF_WIDTH_M]`.
    HalfWidthOutOfRange,
    /// A stagger distance is not finite.
    StaggerNotFinite,
    /// A stagger distance is outside `[0, MAX_STAGGER_M]`.
    StaggerOutOfRange,
}

/// Every reason, in the order of [`RefusalCounts`].
pub const REFUSALS: [Refusal; 12] = [
    Refusal::PositionNotFinite,
    Refusal::PositionOutOfRange,
    Refusal::ReferenceNotFinite,
    Refusal::ReferenceOutOfRange,
    Refusal::CourseNotFinite,
    Refusal::CourseOutOfRange,
    Refusal::MaxDistanceNotFinite,
    Refusal::MaxDistanceOutOfRange,
    Refusal::HalfWidthNotFinite,
    Refusal::HalfWidthOutOfRange,
    Refusal::StaggerNotFinite,
    Refusal::StaggerOutOfRange,
];

/// How many inputs gave a ghost, gave none, and were refused for each reason. Counts saturate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
// A7.2: cold struct, size guard waived
pub struct RefusalCounts {
    pub ghosts: u32,
    pub no_ghosts: u32,
    pub refused: [u32; REFUSALS.len()],
}

/// The slot of a reason in [`RefusalCounts::refused`].
pub fn refusal_index(r: Refusal) -> usize {
    match r {
        Refusal::PositionNotFinite => 0,
        Refusal::PositionOutOfRange => 1,
        Refusal::ReferenceNotFinite => 2,
        Refusal::ReferenceOutOfRange => 3,
        Refusal::CourseNotFinite => 4,
        Refusal::CourseOutOfRange => 5,
        Refusal::MaxDistanceNotFinite => 6,
        Refusal::MaxDistanceOutOfRange => 7,
        Refusal::HalfWidthNotFinite => 8,
        Refusal::HalfWidthOutOfRange => 9,
        Refusal::StaggerNotFinite => 10,
        Refusal::StaggerOutOfRange => 11,
    }
}

/// The count for a reason.
pub fn refusal_count(c: &RefusalCounts, r: Refusal) -> u32 {
    c.refused.get(refusal_index(r)).copied().unwrap_or(0)
}

fn finite_in(v: f64, lo: f64, hi: f64, not_finite: Refusal, out: Refusal) -> Result<(), Refusal> {
    if !v.is_finite() {
        Err(not_finite)
    } else if !(lo..=hi).contains(&v) {
        Err(out)
    } else {
        Ok(())
    }
}

fn check_point(p: Point, not_finite: Refusal, out: Refusal) -> Result<(), Refusal> {
    finite_in(p.east_m, -MAX_COORD_M, MAX_COORD_M, not_finite, out)?;
    finite_in(p.north_m, -MAX_COORD_M, MAX_COORD_M, not_finite, out)
}

fn check_approach(a: &Approach) -> Result<(), Refusal> {
    check_point(
        a.reference,
        Refusal::ReferenceNotFinite,
        Refusal::ReferenceOutOfRange,
    )?;
    if !a.course_deg.is_finite() {
        return Err(Refusal::CourseNotFinite);
    }
    if !(0.0..360.0).contains(&a.course_deg) {
        return Err(Refusal::CourseOutOfRange);
    }
    finite_in(
        a.max_distance_m,
        MIN_EXTENT_M,
        MAX_DISTANCE_M,
        Refusal::MaxDistanceNotFinite,
        Refusal::MaxDistanceOutOfRange,
    )?;
    finite_in(
        a.half_width_m,
        MIN_EXTENT_M,
        MAX_HALF_WIDTH_M,
        Refusal::HalfWidthNotFinite,
        Refusal::HalfWidthOutOfRange,
    )
}

/// The distance the mode adds, metres, or the reason the mode is refused.
fn offset_of(mode: Mode) -> Result<f64, Refusal> {
    match mode {
        Mode::Tie => Ok(0.0),
        Mode::Stagger { distance_m } => {
            finite_in(
                distance_m,
                0.0,
                MAX_STAGGER_M,
                Refusal::StaggerNotFinite,
                Refusal::StaggerOutOfRange,
            )?;
            Ok(distance_m)
        }
    }
}

/// The distance back from the reference point and the signed lateral offset (right positive) of
/// a position, in the approach's frame. The approach is already checked.
fn to_frame(a: &Approach, p: Point) -> (f64, f64) {
    let (s, c) = oa_math::sin_cos(a.course_deg.to_radians());
    let de = p.east_m - a.reference.east_m;
    let dn = p.north_m - a.reference.north_m;
    // The direction of flight is (s, c); the right of it is (c, -s).
    (-(de * s + dn * c), de * c - dn * s)
}

/// The position at a distance back and a signed lateral offset in the approach's frame.
fn from_frame(a: &Approach, distance_m: f64, lateral_m: f64) -> Point {
    let (s, c) = oa_math::sin_cos(a.course_deg.to_radians());
    Point {
        east_m: a.reference.east_m - distance_m * s + lateral_m * c,
        north_m: a.reference.north_m - distance_m * c - lateral_m * s,
    }
}

/// The ghost on `other` of an aircraft at `position`, when `position` is inside `own`'s region
/// (both edges included). Outside it, [`Outcome::NoGhost`]. Any input that is not finite or is
/// out of range is refused; the order of checks is the position, `own`, `other`, then the mode.
pub fn ghost(
    position: Point,
    own: &Approach,
    other: &Approach,
    mode: Mode,
) -> Result<Outcome, Refusal> {
    check_point(
        position,
        Refusal::PositionNotFinite,
        Refusal::PositionOutOfRange,
    )?;
    check_approach(own)?;
    check_approach(other)?;
    let offset = offset_of(mode)?;
    let (distance, lateral) = to_frame(own, position);
    let inside = (0.0..=own.max_distance_m).contains(&distance)
        && (-own.half_width_m..=own.half_width_m).contains(&lateral);
    if !inside {
        return Ok(Outcome::NoGhost);
    }
    let ghost_distance = distance + offset;
    Ok(Outcome::Ghost(Ghost {
        position: from_frame(other, ghost_distance, lateral),
        distance_m: ghost_distance,
        lateral_m: lateral,
    }))
}

/// [`ghost`], counting the outcome: a ghost, no ghost, or the reason for the refusal. `None` for
/// a refusal.
pub fn ghost_counted(
    position: Point,
    own: &Approach,
    other: &Approach,
    mode: Mode,
    counts: &mut RefusalCounts,
) -> Option<Outcome> {
    match ghost(position, own, other, mode) {
        Ok(outcome) => {
            let slot = match outcome {
                Outcome::Ghost(_) => &mut counts.ghosts,
                Outcome::NoGhost => &mut counts.no_ghosts,
            };
            *slot = slot.saturating_add(1);
            Some(outcome)
        }
        Err(why) => {
            if let Some(slot) = counts.refused.get_mut(refusal_index(why)) {
                *slot = slot.saturating_add(1);
            }
            None
        }
    }
}
