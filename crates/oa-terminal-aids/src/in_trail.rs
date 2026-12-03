//! In-trail distance on final. Core (pure).
//!
//! The aircraft in one final region are ordered by distance to the threshold, nearest first. Each
//! aircraft but the first is a follower, and its leader is the aircraft next ahead of it in that
//! order. Two aircraft at the same distance are ordered by their caller-supplied key, the lower
//! key ahead, so the order never depends on the order of the input.
//!
//! The required separation of a pair is supplied by the caller, in a matrix indexed by the
//! positions of the leader and the follower in the input. This crate holds no separation table.
//!
//! A pair is below its requirement now when the gap is under it. It will be below it within the
//! horizon when the follower is closing on the leader (a positive closure rate, the follower's
//! speed less the leader's) and the gap, closing at that constant rate, drops under the
//! requirement before the horizon ends. Reaching the requirement exactly is not below it.
//!
//! The limits below are our own choices, not FAA values.

/// The most aircraft one call takes. More is refused and counted.
pub const MAX_AIRCRAFT: usize = 16;
/// The largest distance to the threshold, metres.
pub const MAX_DISTANCE_M: f64 = 200_000.0;
/// The largest speed, metres per second, in either direction.
pub const MAX_SPEED_MPS: f64 = 500.0;
/// The largest required separation, metres.
pub const MAX_REQUIRED_M: f64 = 100_000.0;
/// The largest horizon, seconds.
pub const MAX_HORIZON_S: f64 = 3_600.0;

/// The required separation, metres, of each pair: `[leader][follower]`, by position in the input.
pub type Required = [[f64; MAX_AIRCRAFT]; MAX_AIRCRAFT];

/// One aircraft on final. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Aircraft {
    /// Breaks a tie in distance: the lower key is ahead. Keys must differ.
    pub key: u32,
    /// The distance to the threshold, metres.
    pub distance_m: f64,
    /// The speed toward the threshold, metres per second. Negative is moving away.
    pub speed_mps: f64,
}

/// Where a pair stands against its requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Not below, and not going to be within the horizon at the current closure rate.
    Clear,
    /// The gap is under the requirement now.
    BelowNow,
    /// Not below now, but will be within the horizon at the current closure rate.
    BelowWithin,
}

/// One follower, its leader and the state of the pair. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Row {
    /// The follower's position in the input.
    pub follower: usize,
    /// The leader's position in the input.
    pub leader: usize,
    /// The follower's distance less the leader's, metres. Never negative.
    pub gap_m: f64,
    /// The required separation of the pair, metres.
    pub required_m: f64,
    /// The follower's speed less the leader's, metres per second. Positive is closing.
    pub closure_mps: f64,
    pub status: Status,
}

const EMPTY_ROW: Row = Row {
    follower: 0,
    leader: 0,
    gap_m: 0.0,
    required_m: 0.0,
    closure_mps: 0.0,
    status: Status::Clear,
};

/// The rows of one call, followers in order from the second aircraft to the last. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Report {
    len: usize,
    rows: [Row; MAX_AIRCRAFT],
}

impl Report {
    /// The rows: one per aircraft but the first, nearest follower first.
    pub fn rows(&self) -> &[Row] {
        self.rows.get(..self.len).unwrap_or(&[])
    }
}

/// Why an input was refused. Each has a slot in [`RefusalCounts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// More than [`MAX_AIRCRAFT`] aircraft.
    OverCapacity,
    /// Two aircraft with the same key.
    DuplicateKey,
    /// A distance that is not finite.
    DistanceNotFinite,
    /// A distance outside `[0, MAX_DISTANCE_M]`.
    DistanceOutOfRange,
    /// A speed that is not finite.
    SpeedNotFinite,
    /// A speed outside `[-MAX_SPEED_MPS, MAX_SPEED_MPS]`.
    SpeedOutOfRange,
    /// A required separation, of a pair that is used, that is not finite.
    RequiredNotFinite,
    /// A required separation, of a pair that is used, outside `[0, MAX_REQUIRED_M]`.
    RequiredOutOfRange,
    /// A horizon that is not finite.
    HorizonNotFinite,
    /// A horizon outside `[0, MAX_HORIZON_S]`.
    HorizonOutOfRange,
}

/// Every reason, in the order of [`RefusalCounts`].
pub const REFUSALS: [Refusal; 10] = [
    Refusal::OverCapacity,
    Refusal::DuplicateKey,
    Refusal::DistanceNotFinite,
    Refusal::DistanceOutOfRange,
    Refusal::SpeedNotFinite,
    Refusal::SpeedOutOfRange,
    Refusal::RequiredNotFinite,
    Refusal::RequiredOutOfRange,
    Refusal::HorizonNotFinite,
    Refusal::HorizonOutOfRange,
];

/// How many calls were accepted and refused for each reason. Counts saturate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
// A7.2: cold struct, size guard waived
pub struct RefusalCounts {
    pub accepted: u32,
    pub refused: [u32; REFUSALS.len()],
}

/// The slot of a reason in [`RefusalCounts::refused`].
pub fn refusal_index(r: Refusal) -> usize {
    match r {
        Refusal::OverCapacity => 0,
        Refusal::DuplicateKey => 1,
        Refusal::DistanceNotFinite => 2,
        Refusal::DistanceOutOfRange => 3,
        Refusal::SpeedNotFinite => 4,
        Refusal::SpeedOutOfRange => 5,
        Refusal::RequiredNotFinite => 6,
        Refusal::RequiredOutOfRange => 7,
        Refusal::HorizonNotFinite => 8,
        Refusal::HorizonOutOfRange => 9,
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

fn check_inputs(aircraft: &[Aircraft], horizon_s: f64) -> Result<(), Refusal> {
    if aircraft.len() > MAX_AIRCRAFT {
        return Err(Refusal::OverCapacity);
    }
    finite_in(
        horizon_s,
        0.0,
        MAX_HORIZON_S,
        Refusal::HorizonNotFinite,
        Refusal::HorizonOutOfRange,
    )?;
    for a in aircraft {
        finite_in(
            a.distance_m,
            0.0,
            MAX_DISTANCE_M,
            Refusal::DistanceNotFinite,
            Refusal::DistanceOutOfRange,
        )?;
        finite_in(
            a.speed_mps,
            -MAX_SPEED_MPS,
            MAX_SPEED_MPS,
            Refusal::SpeedNotFinite,
            Refusal::SpeedOutOfRange,
        )?;
    }
    for (i, a) in aircraft.iter().enumerate() {
        if aircraft.iter().skip(i + 1).any(|b| b.key == a.key) {
            return Err(Refusal::DuplicateKey);
        }
    }
    Ok(())
}

/// Whether `a` is ahead of `b`: nearer the threshold, or at the same distance with the lower key.
fn ahead(a: &Aircraft, b: &Aircraft) -> bool {
    a.distance_m < b.distance_m || (a.distance_m == b.distance_m && a.key < b.key)
}

/// The aircraft at a place in the order (0 is nearest the threshold), with its input position.
fn at_rank(aircraft: &[Aircraft], rank: usize) -> Option<(usize, &Aircraft)> {
    aircraft
        .iter()
        .enumerate()
        .find(|(_, a)| aircraft.iter().filter(|b| ahead(b, a)).count() == rank)
}

fn status_of(gap_m: f64, required_m: f64, closure_mps: f64, horizon_s: f64) -> Status {
    if gap_m < required_m {
        Status::BelowNow
    // Here `gap_m >= required_m` and the horizon is not negative, so a closure that is not
    // positive gives a reach that is not positive and never exceeds the margin.
    } else if gap_m - required_m < closure_mps * horizon_s {
        Status::BelowWithin
    } else {
        Status::Clear
    }
}

/// The required separation of a pair, checked.
fn required_of(required: &Required, leader: usize, follower: usize) -> Result<f64, Refusal> {
    let r = required
        .get(leader)
        .and_then(|row| row.get(follower))
        .copied()
        .unwrap_or(f64::NAN);
    finite_in(
        r,
        0.0,
        MAX_REQUIRED_M,
        Refusal::RequiredNotFinite,
        Refusal::RequiredOutOfRange,
    )?;
    Ok(r)
}

/// For each follower, its leader, the gap and the state against the requirement, with a closure
/// horizon in seconds. Refuses (and gives no rows) on over-capacity, a duplicate key, a value that
/// is not finite or out of range, including the required separation of any pair used.
pub fn assess(
    aircraft: &[Aircraft],
    required: &Required,
    horizon_s: f64,
) -> Result<Report, Refusal> {
    check_inputs(aircraft, horizon_s)?;
    let mut report = Report {
        len: 0,
        rows: [EMPTY_ROW; MAX_AIRCRAFT],
    };
    for rank in 1..aircraft.len() {
        let (Some((f_idx, f)), Some((l_idx, l))) =
            (at_rank(aircraft, rank), at_rank(aircraft, rank - 1))
        else {
            continue;
        };
        let required_m = required_of(required, l_idx, f_idx)?;
        let gap_m = f.distance_m - l.distance_m;
        let closure_mps = f.speed_mps - l.speed_mps;
        if let Some(slot) = report.rows.get_mut(report.len) {
            *slot = Row {
                follower: f_idx,
                leader: l_idx,
                gap_m,
                required_m,
                closure_mps,
                status: status_of(gap_m, required_m, closure_mps, horizon_s),
            };
            report.len += 1;
        }
    }
    Ok(report)
}

/// [`assess`], counting the outcome: accepted, or the reason for the refusal. `None` for a
/// refusal.
pub fn assess_counted(
    aircraft: &[Aircraft],
    required: &Required,
    horizon_s: f64,
    counts: &mut RefusalCounts,
) -> Option<Report> {
    match assess(aircraft, required, horizon_s) {
        Ok(report) => {
            counts.accepted = counts.accepted.saturating_add(1);
            Some(report)
        }
        Err(why) => {
            if let Some(slot) = counts.refused.get_mut(refusal_index(why)) {
                *slot = slot.saturating_add(1);
            }
            None
        }
    }
}
