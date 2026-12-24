#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-route-conform: route conformance, whether an aircraft keeps to its cleared route. The
//! lateral half of tracker row w4-13; the altitude half is `alt_conform` in `oa-track-core`
//! (OA-DSP-118) and this crate has the same shape. Class: core (RULESET B1, B7). The regional
//! session runs it (OA-FLT-062).
//!
//! * [`RouteConformer`] holds a checked [`Policy`] and the ellipsoid. [`ConformMem`] is one
//!   track's memory, plain data, zero is the empty state. [`RouteConformer::update`] folds one
//!   track update into it and returns an [`Update`].
//! * The distance is to the nearest point of the whole route polyline, not only the current
//!   leg ([`nearest_on_route`]), so a turn inside a fix is not a deviation.
//! * Off route needs positive evidence: the distance minus the position's own r95 is over the
//!   limit. Back on route needs the distance itself within the limit. Between the two nothing
//!   is decided and the state is unchanged ([`classify`]).
//! * There are three results, never two: [`Verdict::NoAlert`], [`Verdict::OffRoute`] and
//!   [`Verdict::NotJudged`] with a named [`Reason`]. A `NotJudged` update never clears a raised
//!   alert: [`Update::raised`] keeps it, and the reason is shown beside it.
//! * A segment that follows an open or vector procedure leg is not judged laterally
//!   ([`Input::after_vectors`]): the route has no path there, so a straight line through it is no
//!   corridor. A track is in such a segment from the first update nearest it until an update
//!   nearest a leg beyond the segment's end point and back within the limit of the route there
//!   (a vectored track wide of the line is often nearest the next leg before it has passed the
//!   point); each update in between is
//!   [`Verdict::NotJudged`] with [`Reason::InVectors`], never "no alert". The position and the
//!   path across the gap are never invented (OA-FLT-085).
//! * Nothing here suppresses or alters any safety alert. The output is advice to the display.
//!
//! No FAA value is written here. The lateral limit, the number of updates to raise and to clear,
//! and the longest gap between updates are fields of [`Policy`], which the caller must give and
//! which [`RouteConformer::new`] checks. The only numbers in this crate are our own limits,
//! named as such below. Nothing allocates after construction, reads a clock or a file, or
//! panics on any input.
//!
//! Work per update is bounded by [`max_solutions`]: a cheap proven lower bound on each point and
//! leg (3-D chord distance, less the leg's possible bow) lets the search solve exactly only the
//! candidates that could still be nearest, nearest bound first. The answer is the one a full
//! exact search gives, bit for bit.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

mod nearest;

pub use nearest::{
    ecef, leg_bound_m, max_solutions, nearest_on_route, point_bound_m, Nearest, Place,
    BOUND_MAX_CHORD_M, BOUND_SLACK_M, FOOT_STEPS, FOOT_TOL_M, LEG_LENGTH_FACTOR,
};
pub use oa_geo::LatLon;

use oa_field_codec::{CodecError, Dec, Enc};
use oa_geo::Ellipsoid;

/// The most points in one route. Our own limit, not an FAA value; a longer route is refused by
/// name ([`UpdateError::RouteTooLong`]).
pub const MAX_ROUTE_POINTS: usize = 128;

/// The largest lateral limit, and the largest r95, in metres. Our own sanity bound, not an FAA
/// value, and the range over which the distance is exact. An r95 above it is unknown.
pub const MAX_LIMIT_M: f64 = 100_000.0;

/// The largest gap setting, one day in nanoseconds. Our own sanity bound, not an FAA value.
pub const MAX_GAP_NS: i64 = 86_400_000_000_000;

/// The limits the caller must give. There are no defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: configuration, size guard waived
pub struct Policy {
    /// The lateral limit in metres. Finite, over 0 and at most [`MAX_LIMIT_M`].
    pub lateral_limit_m: f64,
    /// Consecutive off-route updates that raise the alert. At least 1.
    pub raise_after: u8,
    /// Consecutive on-route updates that end a raised alert. At least 1.
    pub clear_after: u8,
    /// A gap between updates longer than this restarts the count. In `1..=MAX_GAP_NS`.
    pub max_gap_ns: i64,
}

/// Why a [`Policy`] was refused. Checked in the order listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    /// The lateral limit is NaN or infinite.
    LimitNotFinite,
    /// The lateral limit is zero or negative.
    LimitNotPositive,
    /// The lateral limit is over [`MAX_LIMIT_M`].
    LimitTooLarge,
    /// `raise_after` is zero.
    RaiseCountZero,
    /// `clear_after` is zero.
    ClearCountZero,
    /// `max_gap_ns` is zero or negative.
    GapNotPositive,
    /// `max_gap_ns` is over [`MAX_GAP_NS`].
    GapTooLarge,
}

/// One track update.
#[derive(Debug, Clone, Copy)]
// A7.2: a per-call argument, size guard waived
pub struct Input<'a> {
    /// The update's time in nanoseconds. Must be later than the last accepted update's.
    pub time_ns: i64,
    /// The track position, or `None` when unknown.
    pub position: Option<LatLon>,
    /// The position's own 95 percent radius in metres, or `None` when unknown. Negative,
    /// non-finite or over [`MAX_LIMIT_M`] counts as unknown.
    pub r95_m: Option<f64>,
    /// The cleared route, at most [`MAX_ROUTE_POINTS`] points.
    pub route: &'a [LatLon],
    /// The caller's number for this route. A different number restarts the judgement.
    pub route_version: u64,
    /// The caller doubts the route (for example it is not the one last cleared).
    pub route_doubtful: bool,
    /// One flag for each route point, true where the segment into that point follows an open or
    /// vector procedure leg, so the route has no path between the two points. Empty, or a point
    /// beyond the end of the slice, means false. The flag of the first point is not read.
    pub after_vectors: &'a [bool],
}

/// What the evidence of one judged update says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    /// The distance is within the limit.
    Inside,
    /// Over the limit, but not by more than the r95: no evidence either way.
    Between,
    /// The distance minus the r95 is over the limit.
    Outside,
}

/// Why an update was not judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The route has no points.
    NoRoute,
    /// The route has one point.
    FewerThanTwoPoints,
    /// The caller flagged the route as doubtful.
    RouteDoubtful,
    /// The position is unknown.
    PositionUnknown,
    /// The r95 is unknown or invalid.
    R95Unknown,
    /// The nearest point is the first point and the position is behind the first leg.
    BeforeFirstPoint,
    /// The nearest point is the last point and the position is beyond the last leg.
    PastLastPoint,
    /// The update's time is earlier than the last accepted one. Nothing else changed.
    TimeWentBackwards,
    /// The update's time equals the last accepted one. Nothing else changed.
    DuplicateTime,
    /// The gap since the last update is over the policy's. The count restarted.
    GapTooLong,
    /// A geodesic solution failed (not expected for any valid points).
    GeometryFailed,
    /// The track is in a segment the route has no path for (it follows an open or vector
    /// procedure leg) and has not yet passed the segment's end point. Level conformance is not
    /// affected.
    InVectors,
}

/// What one update decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// No alert is raised. This is NOT a statement that the aircraft is on its route: the
    /// update may have measured it off the route but not yet for `raise_after` updates, or
    /// between the two limits. [`Update::evidence`] tells what was measured.
    NoAlert,
    /// The alert is raised.
    OffRoute,
    /// This update could not be judged. See [`Update::raised`] for a standing alert.
    NotJudged(Reason),
}

/// How a raised alert ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertEnd {
    /// The track was back within the limit for `clear_after` updates.
    Cleared,
    /// The route's version changed.
    RouteChanged,
}

/// The result of one update.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: a per-call result, size guard waived
pub struct Update {
    /// The result.
    pub verdict: Verdict,
    /// An alert is raised, also while the verdict is `NotJudged`.
    pub raised: bool,
    /// Set on the update on which a raised alert ended.
    pub ended: Option<AlertEnd>,
    /// The evidence, when the update was judged.
    pub evidence: Option<Evidence>,
    /// The distance to the nearest point of the route in metres, when it was found.
    pub distance_m: Option<f64>,
}

/// Why an update was refused. Nothing but the refusal's count changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateError {
    /// The route has more than [`MAX_ROUTE_POINTS`] points.
    RouteTooLong,
}

/// One track's memory: plain data, zero is the empty state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConformMem {
    version: u64,
    last_time_ns: i64,
    has_version: bool,
    has_time: bool,
    raised: bool,
    off_run: u8,
    on_run: u8,
    /// The index of the end point of the vectored segment the track is in; 0 for none (a
    /// segment into point 0 does not exist).
    vectors_to: u8,
    out_of_order: u32,
    refused: u32,
}

impl ConformMem {
    /// Updates ignored for being out of order (not later than the last accepted).
    pub const fn out_of_order(&self) -> u32 {
        self.out_of_order
    }

    /// Updates refused for a route over [`MAX_ROUTE_POINTS`].
    pub const fn refused(&self) -> u32 {
        self.refused
    }

    /// An alert is raised.
    pub const fn raised(&self) -> bool {
        self.raised
    }

    /// The index of the end point of the vectored segment the track is in, if it is in one.
    pub const fn in_vectors_to(&self) -> Option<u8> {
        if self.vectors_to == 0 {
            None
        } else {
            Some(self.vectors_to)
        }
    }

    fn restart_count(&mut self) {
        self.off_run = 0;
        self.on_run = 0;
    }
}

/// Appends one track's memory (OA-REG-153).
pub fn conform_mem_encode(mem: &ConformMem, enc: &mut Enc) {
    let ConformMem {
        version,
        last_time_ns,
        has_version,
        has_time,
        raised,
        off_run,
        on_run,
        vectors_to,
        out_of_order,
        refused,
    } = mem;
    enc.u64(*version);
    enc.i64(*last_time_ns);
    enc.bool(*has_version);
    enc.bool(*has_time);
    enc.bool(*raised);
    enc.u8(*off_run);
    enc.u8(*on_run);
    enc.u8(*vectors_to);
    enc.u32(*out_of_order);
    enc.u32(*refused);
}

/// Reads the memory [`conform_mem_encode`] wrote.
pub fn conform_mem_decode(dec: &mut Dec<'_>) -> Result<ConformMem, CodecError> {
    Ok(ConformMem {
        version: dec.u64()?,
        last_time_ns: dec.i64()?,
        has_version: dec.bool()?,
        has_time: dec.bool()?,
        raised: dec.bool()?,
        off_run: dec.u8()?,
        on_run: dec.u8()?,
        vectors_to: dec.u8()?,
        out_of_order: dec.u32()?,
        refused: dec.u32()?,
    })
}

/// Decides what the evidence of one measured distance says. `Outside` is when `distance_m -
/// r95_m` is over `limit_m`; `Inside` when `distance_m` is at most `limit_m`; else `Between`.
pub fn classify(distance_m: f64, r95_m: f64, limit_m: f64) -> Evidence {
    if distance_m - r95_m > limit_m {
        Evidence::Outside
    } else if distance_m <= limit_m {
        Evidence::Inside
    } else {
        Evidence::Between
    }
}

/// The checker and the ellipsoid. Build once and reuse.
#[derive(Debug, Clone)]
// A7.2: configuration, size guard waived
pub struct RouteConformer {
    policy: Policy,
    ell: Ellipsoid,
}

/// Whether the track is in a vectored segment, updating `mem`'s segment. `candidate` is the
/// nearest candidate of the route ([`Nearest::candidate`]): `2 j` is point `j` and `2 i + 1` the
/// inside of leg `i`. A track nearest a point or the inside of a leg is on the leg that begins
/// there, whose end point is the next. It enters a segment the first time that leg is one that
/// follows vectors, and leaves it only when the nearest candidate is beyond the segment's end
/// point `k`, that is over `2 k` (at the point itself it is still in the segment), and the
/// track is not `outside` the limit of the route there: being nearest the next leg is not having
/// passed the point.
fn in_vectors(
    mem: &mut ConformMem,
    after_vectors: &[bool],
    candidate: usize,
    outside: bool,
) -> bool {
    if mem.vectors_to != 0 && candidate > 2 * usize::from(mem.vectors_to) && !outside {
        mem.vectors_to = 0;
    }
    if mem.vectors_to == 0 {
        let end = candidate / 2 + 1;
        if after_vectors.get(end) == Some(&true) {
            mem.vectors_to = u8::try_from(end).unwrap_or(0);
        }
    }
    mem.vectors_to != 0
}

fn not_judged(raised: bool, ended: Option<AlertEnd>, reason: Reason) -> Update {
    Update {
        verdict: Verdict::NotJudged(reason),
        raised,
        ended,
        evidence: None,
        distance_m: None,
    }
}

impl RouteConformer {
    /// Checks `policy` and builds the checker.
    pub fn new(policy: Policy) -> Result<RouteConformer, PolicyError> {
        if !policy.lateral_limit_m.is_finite() {
            return Err(PolicyError::LimitNotFinite);
        }
        if policy.lateral_limit_m <= 0.0 {
            return Err(PolicyError::LimitNotPositive);
        }
        if policy.lateral_limit_m > MAX_LIMIT_M {
            return Err(PolicyError::LimitTooLarge);
        }
        if policy.raise_after == 0 {
            return Err(PolicyError::RaiseCountZero);
        }
        if policy.clear_after == 0 {
            return Err(PolicyError::ClearCountZero);
        }
        if policy.max_gap_ns <= 0 {
            return Err(PolicyError::GapNotPositive);
        }
        if policy.max_gap_ns > MAX_GAP_NS {
            return Err(PolicyError::GapTooLarge);
        }
        Ok(RouteConformer {
            policy,
            ell: oa_geo::wgs84(),
        })
    }

    /// The policy in force.
    pub const fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The nearest point of the route and its distance, or the reason there is none.
    fn measure(&self, input: &Input<'_>, mem: &mut ConformMem) -> Result<(Nearest, f64), Reason> {
        if input.route.is_empty() {
            return Err(Reason::NoRoute);
        }
        if input.route.len() < 2 {
            return Err(Reason::FewerThanTwoPoints);
        }
        if input.route_doubtful {
            return Err(Reason::RouteDoubtful);
        }
        let Some(position) = input.position else {
            return Err(Reason::PositionUnknown);
        };
        let r95 = match input.r95_m {
            Some(r) if (0.0..=MAX_LIMIT_M).contains(&r) => r,
            _ => return Err(Reason::R95Unknown),
        };
        let Some(near) = nearest_on_route(&self.ell, input.route, position) else {
            return Err(Reason::GeometryFailed);
        };
        match near.place {
            Place::BeforeStart => Err(Reason::BeforeFirstPoint),
            Place::PastEnd => {
                mem.vectors_to = 0;
                Err(Reason::PastLastPoint)
            }
            Place::Along => {
                let outside = classify(near.distance_m, r95, self.policy.lateral_limit_m)
                    == Evidence::Outside;
                if in_vectors(mem, input.after_vectors, near.candidate, outside) {
                    Err(Reason::InVectors)
                } else {
                    Ok((near, r95))
                }
            }
        }
    }

    /// Folds the judged `evidence` into `mem`; returns how a raised alert ended, if it did.
    fn fold(&self, mem: &mut ConformMem, evidence: Evidence) -> Option<AlertEnd> {
        match evidence {
            Evidence::Outside => {
                mem.on_run = 0;
                mem.off_run = mem.off_run.saturating_add(1);
                if mem.off_run >= self.policy.raise_after {
                    mem.raised = true;
                }
                None
            }
            Evidence::Inside => {
                mem.off_run = 0;
                mem.on_run = mem.on_run.saturating_add(1);
                if mem.raised && mem.on_run >= self.policy.clear_after {
                    mem.raised = false;
                    return Some(AlertEnd::Cleared);
                }
                None
            }
            Evidence::Between => {
                mem.restart_count();
                None
            }
        }
    }

    /// Folds one track update into `mem`.
    ///
    /// An update not later than the last accepted one changes nothing but the out-of-order
    /// count. A new route version restarts the judgement and, if an alert was raised, reports
    /// its end as [`AlertEnd::RouteChanged`]. Any update that is not judged restarts the
    /// consecutive counts and leaves a raised alert raised; so does a track in a vectored
    /// segment, which it leaves only when nearest a leg beyond the segment's end point and not
    /// outside the limit of the route there (a track whose updates are never nearest the leg that
    /// starts the segment is never marked as in it). A route over [`MAX_ROUTE_POINTS`] is
    /// refused and changes nothing but the refusal count.
    pub fn update(&self, mem: &mut ConformMem, input: &Input<'_>) -> Result<Update, UpdateError> {
        if input.route.len() > MAX_ROUTE_POINTS {
            mem.refused = mem.refused.saturating_add(1);
            return Err(UpdateError::RouteTooLong);
        }
        if mem.has_time && input.time_ns <= mem.last_time_ns {
            mem.out_of_order = mem.out_of_order.saturating_add(1);
            let reason = if input.time_ns < mem.last_time_ns {
                Reason::TimeWentBackwards
            } else {
                Reason::DuplicateTime
            };
            return Ok(not_judged(mem.raised, None, reason));
        }
        let mut ended = None;
        if mem.has_version && mem.version != input.route_version {
            if mem.raised {
                ended = Some(AlertEnd::RouteChanged);
            }
            mem.raised = false;
            mem.vectors_to = 0;
            mem.restart_count();
        }
        mem.version = input.route_version;
        mem.has_version = true;
        let gap = input.time_ns.saturating_sub(mem.last_time_ns) > self.policy.max_gap_ns;
        let long_gap = mem.has_time && gap;
        mem.last_time_ns = input.time_ns;
        mem.has_time = true;
        if long_gap {
            mem.restart_count();
            return Ok(not_judged(mem.raised, ended, Reason::GapTooLong));
        }
        let (near, r95) = match self.measure(input, mem) {
            Ok(m) => m,
            Err(reason) => {
                mem.restart_count();
                return Ok(not_judged(mem.raised, ended, reason));
            }
        };
        let evidence = classify(near.distance_m, r95, self.policy.lateral_limit_m);
        let cleared = self.fold(mem, evidence);
        Ok(Update {
            verdict: if mem.raised {
                Verdict::OffRoute
            } else {
                Verdict::NoAlert
            },
            raised: mem.raised,
            ended: cleared.or(ended),
            evidence: Some(evidence),
            distance_m: Some(near.distance_m),
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn route() -> [LatLon; 2] {
        [
            LatLon::new(0.0, 0.0).unwrap(),
            LatLon::new(0.0, 1.0).unwrap(),
        ]
    }

    fn input(route: &[LatLon], t: i64) -> Input<'_> {
        Input {
            time_ns: t,
            position: LatLon::new(0.0, 0.5).ok(),
            r95_m: Some(0.0),
            route,
            route_version: 1,
            route_doubtful: false,
            after_vectors: &[],
        }
    }

    fn conformer() -> RouteConformer {
        RouteConformer::new(Policy {
            lateral_limit_m: 100.0,
            raise_after: 2,
            clear_after: 2,
            max_gap_ns: 1_000,
        })
        .unwrap()
    }

    // REQ: OA-FLT-059
    #[test]
    fn the_two_counts_saturate_and_never_wrap() {
        let c = conformer();
        let r = route();
        let mut m = ConformMem::default();
        c.update(&mut m, &input(&r, 10)).unwrap();
        m.out_of_order = u32::MAX - 1;
        m.refused = u32::MAX - 1;
        let long = [LatLon::new(0.0, 0.0).unwrap(); MAX_ROUTE_POINTS + 1];
        for want in [u32::MAX, u32::MAX, u32::MAX] {
            let bad = Input {
                route: &long,
                ..input(&r, 20)
            };
            assert_eq!(
                c.update(&mut m, &bad).unwrap_err(),
                UpdateError::RouteTooLong
            );
            c.update(&mut m, &input(&r, 5)).unwrap();
            assert_eq!((m.refused(), m.out_of_order()), (want, want));
        }
        // One below the top steps to the top, exactly.
        let mut m = ConformMem::default();
        c.update(&mut m, &input(&r, 10)).unwrap();
        m.out_of_order = u32::MAX - 1;
        c.update(&mut m, &input(&r, 5)).unwrap();
        assert_eq!(m.out_of_order(), u32::MAX);
    }
}
