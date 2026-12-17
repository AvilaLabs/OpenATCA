//! The Mode C intruder alert: a pair alert between a controlled track and an untracked Mode C
//! target that are, or within a look-ahead time will be, closer than the caller's horizontal and
//! vertical limits. Core (pure).
//!
//! Source. The Pilot/Controller Glossary defines the alert as "a function of certain air traffic
//! control automated systems designed to alert radar controllers to existing or pending
//! situations between a tracked target ... and an untracked target ... that requires immediate
//! attention/action". JO 7210.3 para 12-6-12 says the alert parameters are the nominal values of
//! the NAS Configuration Management Document and Site Program Bulletins, and that the base
//! altitude is set "between ground level and 500 feet AGL". Those documents are not public, so
//! every number here is the caller's: there is no default, and none is claimed to be an FAA value.
//!
//! Shared with conflict alert. The prediction is the conflict-alert one, not a second predictor:
//! [`oa_ca::solve::predict`] takes the relative position, the relative velocity, the horizontal
//! limit and the vertical part (relative altitude, relative climb rate, vertical limit) of the
//! pair, and finds the span of the loss inside the look-ahead, as `oa-ca` does for two tracks.
//! What is this alert's own: which of the two is controlled, the base altitude, and the counts.
//!
//! Edges. They are the solver's: a pair exactly at the horizontal or the vertical limit is not
//! yet in loss. A target at or below the base altitude is not judged. A pair whose
//! altitude or climb rate is unknown on either side is judged horizontally only, as conflict alert
//! judges it, and counted. A track with a plan and a non-VFR code is controlled; one with no plan,
//! or a VFR code, is untracked.
//!
//! A poor track widens the pair as it does in conflict alert: the horizontal limit grows by both
//! 95 % radii (each held to [`MAX_R95_M`], so a very long coast is covered only up to that cap) and
//! the vertical limit by conflict alert's allowance for each coasting or uncertain track. The
//! widening applies to every track, as it does in conflict alert, whatever its flags.
//!
//! Every target not judged is counted by its reason; none is dropped silently.

use oa_ca::solve::{predict, Vertical};
use oa_ca::COAST_V_ALLOWANCE_FT;

/// The largest distance of a point from the plane's origin, either axis, metres: the range of the
/// solver the prediction calls (`oa_ca::solve::MAX_COORD_M`), so a pair that closes at the fastest
/// speeds over the longest look-ahead is still inside it (the reach of such a pair is 958 km).
pub const MAX_COORD_M: f64 = 1_000_000.0;
/// The lowest and highest altitude, feet, a target may state.
pub const MIN_ALT_FT: i32 = -2_000;
/// See [`MIN_ALT_FT`].
pub const MAX_ALT_FT: i32 = 60_000;
/// The largest speed, metres per second, on either axis.
pub const MAX_SPEED_MPS: f64 = 500.0;
/// The largest climb or descent rate, feet per minute.
pub const MAX_RATE_FPM: f64 = 20_000.0;
/// The largest look-ahead, seconds.
pub const MAX_LOOK_AHEAD_S: f64 = 600.0;
/// The most a track's 95 % position radius widens the horizontal limit, metres. Our own choice;
/// a larger or unknown radius is held to it, so a poor track widens the alert by at most this much.
pub const MAX_R95_M: f64 = 5_000.0;
/// The largest horizontal limit, metres.
pub const MAX_H_M: f64 = 100_000.0;
/// The largest vertical limit, feet.
pub const MAX_V_FT: f64 = 20_000.0;

/// A point of the plane, metres.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Point {
    pub x_m: f64,
    pub y_m: f64,
}

/// One target. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Target {
    /// The caller's name for the target (its aircraft address), echoed in nothing here.
    pub key: u32,
    pub position: Point,
    /// The reported pressure altitude, feet; `None` for a track that reports none.
    pub altitude_ft: Option<i32>,
    /// Velocity in the plane, metres per second.
    pub vx_mps: f64,
    pub vy_mps: f64,
    /// Climb rate, feet per minute (negative is descending); `None` when not known.
    pub rate_fpm: Option<f64>,
    /// A flight plan is associated with the track.
    pub has_plan: bool,
    /// The track squawks a VFR code.
    pub code_vfr: bool,
    /// The track's 95 % position radius, metres. An untracked target's value that is not finite or
    /// is negative is held to [`MAX_R95_M`], as is a larger one. A controlled track is judged on
    /// its full radius, never a smaller one than the cap ([`controlled_r95`]).
    pub r95_m: f64,
    /// The track is coasting or uncertain: the vertical limit grows by conflict alert's allowance.
    pub poor: bool,
}

impl Target {
    /// Under our control: a plan is associated and the code is not VFR.
    pub fn controlled(&self) -> bool {
        self.has_plan && !self.code_vfr
    }
}

/// What the caller adapts. No field has a default.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Params {
    /// How far ahead a loss is alerted, seconds, in `[0, MAX_LOOK_AHEAD_S]`.
    pub look_ahead_s: f64,
    /// An untracked target at or below this pressure altitude, feet, is not judged.
    pub base_ft: i32,
    /// The horizontal limit of a pair, metres, in `(0, MAX_H_M]`.
    pub h_m: f64,
    /// The vertical limit of a pair, feet, in `(0, MAX_V_FT]`.
    pub v_ft: f64,
}

/// Why a target or a pair was not judged. Each has a slot in [`Counts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The first target of the pair is not controlled.
    NotControlled,
    /// The second target of the pair is controlled: it is not untracked.
    UnderControl,
    /// The untracked target reports no altitude.
    NoAltitude,
    /// The untracked target is at or below the base altitude.
    BelowBase,
    PositionNotFinite,
    PositionOutOfRange,
    AltitudeOutOfRange,
    SpeedNotFinite,
    SpeedOutOfRange,
    RateNotFinite,
    RateOutOfRange,
    LookAheadNotFinite,
    LookAheadOutOfRange,
    BaseOutOfRange,
    LimitNotFinite,
    LimitOutOfRange,
    /// The tracker contradicts the track (a radar disagrees, or a jump is unconfirmed).
    TrackUnreliable,
    /// The track has no flag row.
    NoFlags,
    /// The frame's pair budget ran out before this target was checked.
    PairBudget,
    /// More than one flying flight claims the track's address, so which plan it flies is not known.
    AmbiguousFlight,
    /// An untracked target within the reach of a controlled track that was not judged: it is judged
    /// against the other tracks only, so it is never read as clear.
    SkippedNeighbour,
    /// The track's aircraft reports on the ground (OA-CA-079): not an intruder and not controlled
    /// in the air, so it is not judged and does not make its neighbours not clear.
    OnGround,
}

/// Every reason, in the order of [`Counts::not_judged`].
pub const REASONS: [Reason; 22] = [
    Reason::NotControlled,
    Reason::UnderControl,
    Reason::NoAltitude,
    Reason::BelowBase,
    Reason::PositionNotFinite,
    Reason::PositionOutOfRange,
    Reason::AltitudeOutOfRange,
    Reason::SpeedNotFinite,
    Reason::SpeedOutOfRange,
    Reason::RateNotFinite,
    Reason::RateOutOfRange,
    Reason::LookAheadNotFinite,
    Reason::LookAheadOutOfRange,
    Reason::BaseOutOfRange,
    Reason::LimitNotFinite,
    Reason::LimitOutOfRange,
    Reason::TrackUnreliable,
    Reason::NoFlags,
    Reason::PairBudget,
    Reason::AmbiguousFlight,
    Reason::SkippedNeighbour,
    Reason::OnGround,
];

/// The slot of a reason in [`Counts::not_judged`].
pub fn reason_index(r: Reason) -> usize {
    REASONS.iter().position(|x| *x == r).unwrap_or(0)
}

/// The state of an alert.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// Inside both limits now.
    Inside,
    /// Not inside now; inside after this many seconds, at most the look-ahead.
    Entering { in_s: f64 },
}

/// An alert and the smallest separations the prediction found.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Alert {
    pub state: State,
    /// Smallest predicted horizontal separation over the look-ahead, metres.
    pub h_miss_m: f64,
    /// Smallest predicted vertical separation over the look-ahead, feet; NaN when either
    /// altitude or climb rate is unknown (judged horizontally only).
    pub v_miss_ft: f64,
}

/// What one pair came to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Judgement {
    /// Judged and no loss within the look-ahead.
    Clear,
    Alert(Alert),
    NotJudged(Reason),
}

fn check_target(t: &Target) -> Result<(), Reason> {
    if !t.position.x_m.is_finite() || !t.position.y_m.is_finite() {
        return Err(Reason::PositionNotFinite);
    }
    if t.position.x_m.abs() > MAX_COORD_M || t.position.y_m.abs() > MAX_COORD_M {
        return Err(Reason::PositionOutOfRange);
    }
    if !t.vx_mps.is_finite() || !t.vy_mps.is_finite() {
        return Err(Reason::SpeedNotFinite);
    }
    if t.vx_mps.abs() > MAX_SPEED_MPS || t.vy_mps.abs() > MAX_SPEED_MPS {
        return Err(Reason::SpeedOutOfRange);
    }
    if let Some(rate) = t.rate_fpm {
        if !rate.is_finite() {
            return Err(Reason::RateNotFinite);
        }
        if rate.abs() > MAX_RATE_FPM {
            return Err(Reason::RateOutOfRange);
        }
    }
    if let Some(alt) = t.altitude_ft {
        if !(MIN_ALT_FT..=MAX_ALT_FT).contains(&alt) {
            return Err(Reason::AltitudeOutOfRange);
        }
    }
    Ok(())
}

/// The reason the parameters are refused, if any.
pub fn check_params(p: &Params) -> Result<(), Reason> {
    if !p.look_ahead_s.is_finite() {
        return Err(Reason::LookAheadNotFinite);
    }
    if !(0.0..=MAX_LOOK_AHEAD_S).contains(&p.look_ahead_s) {
        return Err(Reason::LookAheadOutOfRange);
    }
    if !(MIN_ALT_FT..=MAX_ALT_FT).contains(&p.base_ft) {
        return Err(Reason::BaseOutOfRange);
    }
    if !p.h_m.is_finite() || !p.v_ft.is_finite() {
        return Err(Reason::LimitNotFinite);
    }
    if !(p.h_m > 0.0 && p.h_m <= MAX_H_M && p.v_ft > 0.0 && p.v_ft <= MAX_V_FT) {
        return Err(Reason::LimitOutOfRange);
    }
    Ok(())
}

/// Screens a controlled target: the reason it is not judged, if any.
pub fn screen_controlled(t: &Target, p: &Params) -> Result<(), Reason> {
    check_params(p)?;
    check_target(t)?;
    if !t.controlled() {
        return Err(Reason::NotControlled);
    }
    Ok(())
}

/// Screens an untracked target: the reason it is not judged, if any. The base altitude applies
/// to it and not to the controlled target.
pub fn screen_untracked(t: &Target, p: &Params) -> Result<(), Reason> {
    check_params(p)?;
    check_target(t)?;
    if t.controlled() {
        return Err(Reason::UnderControl);
    }
    match t.altitude_ft {
        None => Err(Reason::NoAltitude),
        Some(alt) if alt <= p.base_ft => Err(Reason::BelowBase),
        Some(_) => Ok(()),
    }
}

/// The 95 % radius the library widens a pair by: the given radius held to [`MAX_R95_M`], and
/// [`MAX_R95_M`] for one that is not finite or is negative.
pub fn held_r95(r95_m: f64) -> f64 {
    if r95_m.is_finite() && r95_m >= 0.0 {
        oa_math::min_f64(r95_m, MAX_R95_M)
    } else {
        MAX_R95_M
    }
}

/// The 95 % radius a controlled track is judged on: its own, whole, when it is a number that is not
/// negative (a track with a radius over [`MAX_R95_M`] is judged on all of it, so that its alerts
/// are those of the cap and more), and [`MAX_R95_M`] when it is not a number or is negative.
pub fn controlled_r95(r95_m: f64) -> f64 {
    if r95_m.is_finite() && r95_m >= 0.0 {
        r95_m
    } else {
        MAX_R95_M
    }
}

/// Whether a controlled track's radius is over [`MAX_R95_M`] or not a number: judged on more than
/// the cap, or on the cap for want of a number.
pub fn r95_over_cap(r95_m: f64) -> bool {
    !(r95_m.is_finite() && (0.0..=MAX_R95_M).contains(&r95_m))
}

/// The limits of a pair as conflict alert widens them for poor tracks: the horizontal limit by
/// both 95 % radii and the vertical limit by its allowance for each coasting or uncertain track.
fn effective_limits(a: &Target, b: &Target, params: &Params) -> (f64, f64) {
    let mut v = params.v_ft;
    for t in [a, b] {
        if t.poor {
            v += COAST_V_ALLOWANCE_FT;
        }
    }
    (params.h_m + controlled_r95(a.r95_m) + held_r95(b.r95_m), v)
}

/// Judges one pair. The positions are in one plane, metres, the second relative to nothing in
/// particular: only the difference is used. The motion is a straight line at each target's own
/// velocity and climb rate, for at most the look-ahead.
pub fn judge_pair(controlled: &Target, untracked: &Target, params: &Params) -> Judgement {
    if let Err(why) = screen_controlled(controlled, params) {
        return Judgement::NotJudged(why);
    }
    if let Err(why) = screen_untracked(untracked, params) {
        return Judgement::NotJudged(why);
    }
    let (h_eff, v_eff) = effective_limits(controlled, untracked, params);
    let vert = match (
        controlled.altitude_ft,
        untracked.altitude_ft,
        controlled.rate_fpm,
        untracked.rate_fpm,
    ) {
        (Some(ca), Some(ua), Some(cr), Some(ur)) => Some(Vertical {
            dz_ft: f64::from(ua) - f64::from(ca),
            dvz_fps: (ur - cr) / 60.0,
            v_eff_ft: v_eff,
        }),
        _ => None,
    };
    let predicted = predict(
        untracked.position.x_m - controlled.position.x_m,
        untracked.position.y_m - controlled.position.y_m,
        untracked.vx_mps - controlled.vx_mps,
        untracked.vy_mps - controlled.vy_mps,
        h_eff,
        vert.as_ref(),
        params.look_ahead_s,
    );
    match predicted {
        None => Judgement::Clear,
        Some(p) => Judgement::Alert(Alert {
            state: if p.now {
                State::Inside
            } else {
                State::Entering { in_s: p.ttl_s }
            },
            h_miss_m: p.h_miss_m,
            v_miss_ft: p.v_miss_ft,
        }),
    }
}

/// What a run of calls came to. Counts saturate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
// A7.2: cold struct, size guard waived
pub struct Counts {
    pub clear: u32,
    pub inside: u32,
    pub entering: u32,
    pub not_judged: [u32; REASONS.len()],
}

impl Counts {
    /// Every outcome counted: judged and not judged.
    pub fn total(&self) -> u64 {
        self.not_judged
            .iter()
            .fold(self.judged(), |sum, n| sum + u64::from(*n))
    }

    /// The count for a reason.
    pub fn count(&self, r: Reason) -> u32 {
        self.not_judged.get(reason_index(r)).copied().unwrap_or(0)
    }

    /// Targets judged: clear, inside and entering.
    pub fn judged(&self) -> u64 {
        u64::from(self.clear) + u64::from(self.inside) + u64::from(self.entering)
    }

    pub fn add(&mut self, j: &Judgement) {
        let slot = match j {
            Judgement::Clear => &mut self.clear,
            Judgement::Alert(Alert {
                state: State::Inside,
                ..
            }) => &mut self.inside,
            Judgement::Alert(Alert {
                state: State::Entering { .. },
                ..
            }) => &mut self.entering,
            Judgement::NotJudged(r) => match self.not_judged.get_mut(reason_index(*r)) {
                Some(slot) => slot,
                None => return,
            },
        };
        *slot = slot.saturating_add(1);
    }
}
