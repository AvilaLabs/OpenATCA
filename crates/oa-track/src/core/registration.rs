//! Radar registration: each radar's range and azimuth bias, estimated online against ADS-B
//! tracks of high integrity, with their uncertainty. Core (pure).
//!
//! # Estimator
//!
//! The two biases are independent scalars, each a constant (a random walk of small density,
//! [`crate::core::fusion_params::REG_Q_RANGE_M2_PER_S`]) observed directly: a Kalman filter per bias
//! with state `b`, variance `P`, prediction `P += q dt`, and measurement `z = plot - predicted`
//! where the prediction is the reference track's position seen from the radar by the exact
//! forward model (`radar::polar_of`). The measurement variance is the plot's random error
//! (range or azimuth sigma, range quantum) plus the reference track's own position variance
//! projected on the radial or tangential direction, plus the height term, so an imprecise
//! reference counts less. The starting variance is the prior
//! ([`crate::core::fusion_params::REG_PRIOR_SIGMA_RANGE_M`], 75 m and 0.12 degree, ours from 20
//! measured radars: OA-TRK-445), and a radar's plots are widened by it until references narrow it.
//! A radar that has taken no reference and whose agreeing references the gate refuses, all on one
//! side, is further from its stations than the prior says: after [`REG_WIDEN_AFTER_GATED`]
//! such residuals on an axis the prior of that axis doubles in sigma, up to
//! [`REG_PRIOR_SIGMA_RANGE_MAX_M`] and [`REG_PRIOR_SIGMA_AZ_MAX_DEG`]; at the largest, another run
//! raises [`RegState::not_converging`].
//!
//! A residual more than [`REG_GATE_SIGMAS`] standard deviations from the estimate is rejected
//! and counted (a wrong association or an outlier must not pull the estimate). The estimate is
//! clamped to a limit and the clamp counted.
//!
//! # Agreement between references, and a step change
//!
//! A residual is offered with the key of the reference aircraft that made it ([`reg_offer`]).
//! One reference is never trusted alone: a spoofed ADS-B position (or a bad GNSS fix) shifts
//! every residual of that aircraft, and used directly it would shift the estimate for every
//! plot of the radar. The estimator keeps, for each of up to a configured number of slots
//! ([`REG_REF_SLOTS`] by default) of references, the mean of its last residuals ([`REG_REF_MEMORY`] of them at most) with the
//! variance of that mean, and uses a residual only when
//!
//! 1. its reference has at least [`REG_REF_MIN_SAMPLES`] residuals (so the mean is no longer
//!    one noisy plot), and at least [`REG_MIN_REFS`] distinct references are current (seen
//!    within [`REG_REF_WINDOW_NS`]); until then the residual is counted in
//!    [`RegState::building`] and not used;
//! 2. the reference's mean agrees with the median of the other current references' means, within
//!    [`REG_AGREE_SIGMAS`] standard deviations of the two means' difference; a reference that
//!    disagrees is counted in [`RegState::inconsistent`] and not used. The median is robust to
//!    a minority of references: with [`REG_MIN_REFS`] references one can lie.
//!
//! # What a consistent lie needs, and what stops it
//!
//! A reference counts only after it has made [`REG_STABLE_SCANS`] residuals whose spread is
//! within [`REG_STABLE_SIGMAS`] of the residual's own noise (the plot against the ADS-B
//! position, the radar's own view of that aircraft). That refuses a reference whose position
//! drifts or jumps against the radar's plots. It cannot refuse a constant offset: a majority of
//! references displaced by the same amount agree with each other and with the radar's bias, as
//! far as the residuals can say. Two further limits bound that case. An update that would move the
//! estimate by more than [`REG_SUSPECT_SIGMAS`] of its own standard deviation while
//! [`REG_SUSPECT_BIRTHS`] new radar-only tracks have started within the reference window where a
//! dissenting reference's plots fall ([`reg_dissenters`]; aircraft with no transponder do not count)
//! is not applied: the last estimate stays, [`RegState::suspect`] is raised and counted in
//! [`RegState::suspect_events`], and no update is applied. Suspect clears by itself
//! ([`REG_SUSPECT_CLEAR_NS`] with no such track and [`REG_SUSPECT_CLEAR_RESIDUALS`] residuals of
//! agreeing references that hold together; each such track restarts the wait) or by
//! [`reg_clear_suspect`], and the held alignment is then applied by the ordinary update. And
//! once an axis is established ([`REG_RATE_ARM_SIGMA_M`], in use for [`REG_RATE_ARM_NS`]) it moves at most
//! [`REG_RATE_LIMIT_RANGE_M_PER_MIN`] (azimuth [`REG_RATE_LIMIT_AZ_DEG_PER_MIN`]) a minute; each
//! clipped step is counted in [`RegState::rate_clipped`].
//!
//! A radar that is realigned steps its true bias, after which every residual is far from an
//! estimate whose variance has shrunk to a metre or two, and the Kalman filter moves a few
//! percent of a metre per update: it would never recover. A CUSUM per axis ([`REG_CUSUM_K`],
//! [`REG_CUSUM_H`]) runs over the residuals that passed the agreement test (so a lone reference
//! cannot trigger it), each standardised by the plot's own scatter and clipped at
//! [`REG_CUSUM_CLIP`] so a few wild plots do not count as a shift. When a sum passes the
//! threshold the estimate restarts at the mean of the residuals since the sum last left zero,
//! with the variance of that mean (at least the plot's own variance over the count); the
//! restart is counted in [`RegState::resets`] and published in [`RegSample`]. The first residual
//! used from a reference is its mean so far (with the variance of that mean), so the residuals
//! made while it was being checked still count.
//!
//! The estimate is *subtracted* from the radar's plots and its variance added to theirs
//! (`radar::plot_convert`), so a radar that is not yet registered is weighted as the
//! uncertainty says. [`RegSample`] rows are the published history per radar over time.
//!
//! # Reference slots
//!
//! A reference keeps its slot for as long as its aircraft keeps producing residuals. A slot is
//! given up only when its aircraft has produced none for [`REG_REF_STALE_SCANS`] scans of the
//! radar (it left coverage, or stopped being eligible); an aircraft that finds every slot held
//! by a live reference is ignored and counted in [`RegState::ignored`]. Replacing the stalest
//! slot on demand instead would, with more aircraft than slots, give each a fresh slot before
//! it had made the residuals it needs, and registration would never start in busy airspace.

use crate::core::fusion_params::{
    REG_AGREE_SIGMAS, REG_CUSUM_CLIP, REG_CUSUM_H, REG_CUSUM_K, REG_DEFAULT_SCAN_NS,
    REG_GATE_SIGMAS, REG_LIMIT_AZ_DEG, REG_LIMIT_RANGE_M, REG_MIN_REFS, REG_PRIOR_SIGMA_AZ_DEG,
    REG_PRIOR_SIGMA_AZ_MAX_DEG, REG_PRIOR_SIGMA_RANGE_M, REG_PRIOR_SIGMA_RANGE_MAX_M,
    REG_Q_AZ_DEG2_PER_S, REG_Q_RANGE_M2_PER_S, REG_RATE_ARM_NS, REG_RATE_ARM_SIGMA_AZ_DEG,
    REG_RATE_ARM_SIGMA_M, REG_RATE_LIMIT_AZ_DEG_PER_MIN, REG_RATE_LIMIT_RANGE_M_PER_MIN,
    REG_RATE_WINDOW_NS, REG_REF_MEMORY, REG_REF_MIN_SAMPLES, REG_REF_SLOTS, REG_REF_SLOTS_MAX,
    REG_REF_STALE_SCANS, REG_REF_WINDOW_NS, REG_STABLE_SCANS, REG_STABLE_SIGMAS,
    REG_SUSPECT_BIRTHS, REG_SUSPECT_CLEAR_NS, REG_SUSPECT_CLEAR_RESIDUALS, REG_SUSPECT_HOLD_NS,
    REG_SUSPECT_SIGMAS, REG_WIDEN_AFTER_GATED, REG_WIDEN_FACTOR,
};
use crate::core::radar::{polar_of, Bias, RadarGeom, RadarPlot, RadarSite, FT_M};

/// What one reference aircraft's residuals have averaged to. Plain data (A1); A7.2: cold struct
/// (a slot of a radar's estimator).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegRef {
    /// The reference's key; [`crate::core::types::NO_ADDR`] for an empty slot.
    pub key: u32,
    /// Residuals seen.
    pub n: u32,
    /// Time of the newest, Unix ns.
    pub t_ns: i64,
    pub range_m: f64,
    pub az_deg: f64,
    /// Mean variance of one residual (the mean's own variance is this over the count, at most
    /// [`REG_REF_MEMORY`]).
    pub var_range_m2: f64,
    pub var_az_deg2: f64,
    /// The reference's mean (all the residuals it made before it qualified) has been used.
    pub seeded: bool,
    /// The reference's last completed block of [`REG_STABLE_SCANS`] residuals was steady.
    pub stable: bool,
    /// Residuals in the block being counted.
    pub block_n: u8,
    /// Running mean and sum of squared deviations (Welford) of the block, range then azimuth.
    pub block_mean_r: f32,
    pub block_m2_r: f32,
    pub block_mean_a: f32,
    pub block_m2_a: f32,
}

const EMPTY_REF: RegRef = RegRef {
    key: crate::core::types::NO_ADDR,
    n: 0,
    t_ns: i64::MIN,
    range_m: 0.0,
    az_deg: 0.0,
    var_range_m2: 0.0,
    var_az_deg2: 0.0,
    seeded: false,
    stable: false,
    block_n: 0,
    block_mean_r: 0.0,
    block_m2_r: 0.0,
    block_mean_a: 0.0,
    block_m2_a: 0.0,
};

/// A one-sided and a two-sided CUSUM of one axis. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cusum {
    pos: f64,
    neg: f64,
}

/// One radar's bias estimate. Plain data (A1); A7.2: cold struct (one per radar).
#[derive(Debug, Clone, PartialEq)]
pub struct RegState {
    pub range_m: f64,
    pub var_range_m2: f64,
    pub az_deg: f64,
    pub var_az_deg2: f64,
    /// Time of the last prediction or update, Unix ns; `i64::MIN` before the first.
    pub t_ns: i64,
    /// Residual pairs used.
    pub used: u64,
    /// Residual pairs rejected by the gate.
    pub rejected: u64,
    /// Updates that hit the limit.
    pub clamped: u64,
    /// Residuals held back: the reference or the radar did not yet have enough references.
    pub building: u64,
    /// Residuals not used because their reference disagrees with the others.
    pub inconsistent: u64,
    /// Times the estimate restarted on a persistent shift.
    pub resets: u64,
    /// Residuals from aircraft that found every reference slot held by a live reference.
    pub ignored: u64,
    /// Times registration was raised suspect: an update that would have moved the estimate by
    /// more than [`REG_SUSPECT_SIGMAS`] while new radar-only tracks were appearing, or such tracks
    /// appearing after a large move.
    pub suspect_events: u64,
    /// Registration is suspect: updates are withheld (counted in [`Self::suspect_held`]) and the
    /// estimate is the last good one, until [`reg_clear_suspect`] is called.
    pub suspect: bool,
    /// Updates withheld while suspect, the one that raised it included.
    pub suspect_held: u64,
    /// Times suspect cleared by itself, a quiet [`REG_SUSPECT_CLEAR_NS`] with the references'
    /// residuals agreeing (see [`reg_offer`]), or by [`reg_clear_suspect`].
    pub suspect_cleared: u64,
    /// When suspect was last raised, Unix ns, and how long the last episode that cleared lasted, ns;
    /// `i64::MIN` for never.
    pub suspect_raised_ns: i64,
    pub suspect_episode_ns: i64,
    /// Steps of the estimate cut back by the rate limit, either axis.
    pub rate_clipped: u64,
    /// Steps by which the prior was widened because the references were refused by the gate on
    /// one side, with no reference taken (`REG_WIDEN_AFTER_GATED`), either axis.
    pub widened: u64,
    /// No reference has been taken though the prior has widened to its largest and the gate has
    /// refused `REG_WIDEN_AFTER_GATED` more agreeing residuals on one side: the radar's bias is
    /// beyond what registration can reach. Clears when a reference is taken.
    pub not_converging: bool,
    /// Times `not_converging` was raised.
    pub not_converging_events: u64,
    /// Runs of refused residuals on each axis since the last step: their count and the side
    /// they were on (+1 or -1).
    gate_n_r: u32,
    gate_side_r: i8,
    gate_n_a: u32,
    gate_side_a: i8,
    /// Times of the newest radar-only tracks that started where a dissenting reference's plots
    /// fall (see [`reg_dissenters`]), oldest first; `i64::MIN` for none.
    births: [i64; REG_SUSPECT_BIRTHS],
    /// Since when the radar has been quiet while suspect: the time it was raised or the last such
    /// track, Unix ns; `i64::MIN` when not suspect.
    quiet_ns: i64,
    /// The residuals of agreeing references since then: count, and mean and sum of squared
    /// deviations (Welford) of range then azimuth, and the sum of their variances.
    sup_n: u32,
    sup_mean_r: f64,
    sup_m2_r: f64,
    sup_mean_a: f64,
    sup_m2_a: f64,
    sup_var_r: f64,
    sup_var_a: f64,
    /// The estimate as it stood before the last update that moved it by more than
    /// [`REG_SUSPECT_SIGMAS`] with no new radar-only tracks about, and when; kept for
    /// [`REG_SUSPECT_HOLD_NS`] so that tracks appearing afterwards can take the move back.
    anchor: Option<(i64, Estimate)>,
    /// Until when the rate limit holds whatever the time in use and the deviation, Unix ns: an
    /// hour after suspect last cleared, so the alignment it let through is walked to, not jumped
    /// to; `i64::MIN` for never.
    limited_until_ns: i64,
    /// Time of the first update applied, Unix ns; `i64::MIN` before it.
    in_use_ns: i64,
    /// Start of the rate-limit window and the estimate at that start.
    rate_t_ns: i64,
    rate0_range_m: f64,
    rate0_az_deg: f64,
    /// The reference slots, all allocated when the estimator is made.
    refs: Vec<RegRef>,
    /// Scratch of the agreement test (four columns of one slot count each).
    scratch: Vec<f64>,
    /// A slot is free for another aircraft when its own has made no residual for this long, ns.
    stale_ns: i64,
    cs_r: Cusum,
    cs_a: Cusum,
    /// Residuals, and their sums, since the sums last left zero.
    cs_n: u32,
    cs_sum_r: f64,
    cs_sum_a: f64,
    cs_var_r: f64,
    cs_var_a: f64,
}

/// One published estimate. Plain data (A1); A7.2: cold struct (a log row).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegSample {
    pub t_ns: i64,
    pub range_m: f64,
    pub range_sigma_m: f64,
    pub az_deg: f64,
    pub az_sigma_deg: f64,
    pub used: u64,
    /// Restarts on a persistent shift so far.
    pub resets: u64,
    /// Residuals refused for disagreeing with the other references so far.
    pub inconsistent: u64,
}

/// A residual of a plot against a reference position, with variances. Plain data (A1); A7.2:
/// transient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Residual {
    pub range_m: f64,
    pub var_range_m2: f64,
    pub az_deg: f64,
    pub var_az_deg2: f64,
}

/// The estimator at the prior, with the default slot count and scan period.
pub fn reg_new() -> RegState {
    reg_new_with(REG_REF_SLOTS, REG_DEFAULT_SCAN_NS)
}

/// The estimator at the prior with `slots` reference slots (at least one) for a radar whose scan
/// takes `scan_ns`: a slot is given up after [`REG_REF_STALE_SCANS`] scans without a residual.
pub fn reg_new_with(slots: usize, scan_ns: i64) -> RegState {
    let slots = slots.clamp(1, REG_REF_SLOTS_MAX);
    RegState {
        range_m: 0.0,
        var_range_m2: REG_PRIOR_SIGMA_RANGE_M * REG_PRIOR_SIGMA_RANGE_M,
        az_deg: 0.0,
        var_az_deg2: REG_PRIOR_SIGMA_AZ_DEG * REG_PRIOR_SIGMA_AZ_DEG,
        t_ns: i64::MIN,
        used: 0,
        rejected: 0,
        clamped: 0,
        building: 0,
        inconsistent: 0,
        resets: 0,
        ignored: 0,
        suspect_events: 0,
        suspect: false,
        suspect_held: 0,
        suspect_cleared: 0,
        suspect_raised_ns: i64::MIN,
        suspect_episode_ns: i64::MIN,
        rate_clipped: 0,
        widened: 0,
        not_converging: false,
        not_converging_events: 0,
        births: [i64::MIN; REG_SUSPECT_BIRTHS],
        quiet_ns: i64::MIN,
        sup_n: 0,
        sup_mean_r: 0.0,
        sup_m2_r: 0.0,
        sup_mean_a: 0.0,
        sup_m2_a: 0.0,
        sup_var_r: 0.0,
        sup_var_a: 0.0,
        gate_n_r: 0,
        gate_side_r: 0,
        gate_n_a: 0,
        gate_side_a: 0,
        anchor: None,
        limited_until_ns: i64::MIN,
        in_use_ns: i64::MIN,
        rate_t_ns: i64::MIN,
        rate0_range_m: 0.0,
        rate0_az_deg: 0.0,
        refs: vec![EMPTY_REF; slots],
        scratch: vec![0.0; 4 * slots],
        stale_ns: i64::from(REG_REF_STALE_SCANS).saturating_mul(scan_ns.max(1)),
        cs_r: Cusum { pos: 0.0, neg: 0.0 },
        cs_a: Cusum { pos: 0.0, neg: 0.0 },
        cs_n: 0,
        cs_sum_r: 0.0,
        cs_sum_a: 0.0,
        cs_var_r: 0.0,
        cs_var_a: 0.0,
    }
}

/// How many reference slots the estimator was made with.
pub fn reg_ref_slot_count(r: &RegState) -> usize {
    r.refs.len()
}

/// The correction to apply: the estimate and its variance.
pub fn reg_bias(r: &RegState) -> Bias {
    Bias {
        range_m: r.range_m,
        az_deg: r.az_deg,
        var_range_m2: r.var_range_m2,
        var_az_deg2: r.var_az_deg2,
    }
}

/// The estimate as a published row.
pub fn reg_sample(r: &RegState, t_ns: i64) -> RegSample {
    RegSample {
        t_ns,
        range_m: r.range_m,
        range_sigma_m: oa_ieee::sqrt(oa_math::max_f64(r.var_range_m2, 0.0)),
        az_deg: r.az_deg,
        az_sigma_deg: oa_ieee::sqrt(oa_math::max_f64(r.var_az_deg2, 0.0)),
        used: r.used,
        resets: r.resets,
        inconsistent: r.inconsistent,
    }
}

/// Wraps a difference of azimuths in degrees to `[-180, 180)`.
fn wrap180(d: f64) -> f64 {
    let w = oa_math::rem_euclid(d, 360.0);
    if w >= 180.0 {
        w - 360.0
    } else {
        w
    }
}

/// The residual of `plot` against a reference at geodetic `(lat, lon, h_m)` whose position
/// covariance in the local plane is `cov = [ee, en, nn]` (m^2) and height variance `var_h_m2`.
// Eight plain inputs of one residual; a struct would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn reg_residual(
    g: &RadarGeom,
    s: &RadarSite,
    plot: &RadarPlot,
    lat_deg: f64,
    lon_deg: f64,
    h_m: f64,
    cov: [f64; 3],
    var_h_m2: f64,
) -> Residual {
    let (rho, az) = polar_of(g, lat_deg, lon_deg, h_m);
    let dh = h_m - g.height_m;
    let ground = oa_ieee::sqrt(oa_math::max_f64(rho * rho - dh * dh, 1.0));
    let cos_e = oa_math::clamp_f64(ground / rho, 0.05, 1.0);
    let sin_e = dh / rho;
    let (st, ct) = oa_math::sin_cos(az.to_radians());
    // Radial (u) and tangential (v) horizontal unit vectors.
    let (u, v) = ([st, ct], [ct, -st]);
    let quad =
        |a: [f64; 2]| a[0] * a[0] * cov[0] + 2.0 * a[0] * a[1] * cov[1] + a[1] * a[1] * cov[2];
    let var_r_track = cos_e * cos_e * quad(u) + sin_e * sin_e * var_h_m2;
    let var_t_track = quad(v) / (ground * ground);
    let sa = s.sigma_az_deg.to_radians();
    let deg2 = oa_math::powi(180.0 / core::f64::consts::PI, 2);
    Residual {
        range_m: plot.range_m - rho,
        var_range_m2: s.sigma_range_m * s.sigma_range_m
            + s.range_quantum_m * s.range_quantum_m / 12.0
            + var_r_track,
        az_deg: wrap180(plot.az_deg - az),
        var_az_deg2: (sa * sa + var_t_track) * deg2,
    }
}

/// Advances the estimate to `t_ns` (adds the random walk). Time never goes backwards.
pub fn reg_predict(r: &mut RegState, t_ns: i64) {
    if r.t_ns != i64::MIN && t_ns > r.t_ns {
        let dt = (t_ns - r.t_ns) as f64 / 1.0e9;
        r.var_range_m2 += REG_Q_RANGE_M2_PER_S * dt;
        r.var_az_deg2 += REG_Q_AZ_DEG2_PER_S * dt;
    }
    if r.t_ns == i64::MIN || t_ns > r.t_ns {
        r.t_ns = t_ns;
    }
}

/// Applies a residual at `t_ns`; returns whether it was used (false: rejected by the gate).
pub fn reg_update(r: &mut RegState, t_ns: i64, z: &Residual) -> bool {
    reg_predict(r, t_ns);
    let (sr, sa) = (
        oa_ieee::sqrt(r.var_range_m2 + z.var_range_m2),
        oa_ieee::sqrt(r.var_az_deg2 + z.var_az_deg2),
    );
    let (dr, da) = (z.range_m - r.range_m, z.az_deg - r.az_deg);
    if !(dr.is_finite() && da.is_finite())
        || dr.abs() > REG_GATE_SIGMAS * sr
        || da.abs() > REG_GATE_SIGMAS * sa
    {
        r.rejected += 1;
        note_gated(r, (dr, da), (REG_GATE_SIGMAS * sr, REG_GATE_SIGMAS * sa));
        return false;
    }
    let kr = r.var_range_m2 / (r.var_range_m2 + z.var_range_m2);
    let ka = r.var_az_deg2 / (r.var_az_deg2 + z.var_az_deg2);
    r.range_m += kr * dr;
    r.var_range_m2 *= 1.0 - kr;
    r.az_deg += ka * da;
    r.var_az_deg2 *= 1.0 - ka;
    let (cr, ca) = (
        oa_math::clamp_f64(r.range_m, -REG_LIMIT_RANGE_M, REG_LIMIT_RANGE_M),
        oa_math::clamp_f64(r.az_deg, -REG_LIMIT_AZ_DEG, REG_LIMIT_AZ_DEG),
    );
    if cr != r.range_m || ca != r.az_deg {
        r.clamped += 1;
    }
    r.range_m = cr;
    r.az_deg = ca;
    r.used += 1;
    r.not_converging = false;
    true
}

/// The residual `z` of an eligible reference whose plot the wide gate of the association refused, so
/// it never reached [`reg_offer`]: counted toward the widening of the prior
/// ([`REG_WIDEN_AFTER_GATED`]) only while the radar has taken no reference and is not suspect, and
/// used for nothing else. Any eligible reference counts, whether or not the references agree; what
/// bounds the effect is the largest prior ([`REG_PRIOR_SIGMA_RANGE_MAX_M`],
/// [`REG_PRIOR_SIGMA_AZ_MAX_DEG`]) and that no reference is taken by it.
pub fn reg_note_refused(r: &mut RegState, z: &Residual) {
    let (dr, da) = (z.range_m - r.range_m, z.az_deg - r.az_deg);
    if !(dr.is_finite() && da.is_finite() && z.var_range_m2 > 0.0 && z.var_az_deg2 > 0.0) {
        return;
    }
    let gate = (
        REG_GATE_SIGMAS * oa_ieee::sqrt(r.var_range_m2 + z.var_range_m2),
        REG_GATE_SIGMAS * oa_ieee::sqrt(r.var_az_deg2 + z.var_az_deg2),
    );
    note_gated(r, (dr, da), gate);
}

/// The side of `d` (+1, -1), or 0 for none.
fn side(d: f64) -> i8 {
    if d > 0.0 {
        1
    } else if d < 0.0 {
        -1
    } else {
        0
    }
}

/// A residual the gate refused, `(dr, da)` from the estimate against `(gr, ga)` the gate. While
/// the radar has taken no reference and is not suspect, a run of [`REG_WIDEN_AFTER_GATED`] on one
/// axis, all on the same side (from any eligible references), is taken for a bias beyond the
/// prior, not noise: the prior of that axis widens one step
/// ([`REG_WIDEN_FACTOR`], at most [`REG_PRIOR_SIGMA_RANGE_MAX_M`] and
/// [`REG_PRIOR_SIGMA_AZ_MAX_DEG`]); a run at the largest raises [`RegState::not_converging`].
fn note_gated(r: &mut RegState, d: (f64, f64), gate: (f64, f64)) {
    // A suspect radar's references are in doubt: it widens nothing until the doubt is cleared.
    if r.used != 0 || r.suspect {
        return;
    }
    let (nr, sr) = gated_run(r.gate_n_r, r.gate_side_r, d.0, gate.0);
    (r.gate_n_r, r.gate_side_r) = (nr, sr);
    let (na, sa) = gated_run(r.gate_n_a, r.gate_side_a, d.1, gate.1);
    (r.gate_n_a, r.gate_side_a) = (na, sa);
    let mut stuck = false;
    if r.gate_n_r >= REG_WIDEN_AFTER_GATED {
        let cap = REG_PRIOR_SIGMA_RANGE_MAX_M * REG_PRIOR_SIGMA_RANGE_MAX_M;
        stuck |= widen(&mut r.var_range_m2, cap, &mut r.widened);
        (r.gate_n_r, r.gate_side_r) = (0, 0);
    }
    if r.gate_n_a >= REG_WIDEN_AFTER_GATED {
        let cap = REG_PRIOR_SIGMA_AZ_MAX_DEG * REG_PRIOR_SIGMA_AZ_MAX_DEG;
        stuck |= widen(&mut r.var_az_deg2, cap, &mut r.widened);
        (r.gate_n_a, r.gate_side_a) = (0, 0);
    }
    if stuck && !r.not_converging {
        r.not_converging = true;
        r.not_converging_events += 1;
    }
}

/// One axis's run of refused residuals after one more at `d` against its gate `gate`: the new
/// count and side. A residual inside the gate on this axis (the other axis was what refused it)
/// leaves the run as it was; one on the other side starts a new run.
fn gated_run(n: u32, side_was: i8, d: f64, gate: f64) -> (u32, i8) {
    // Inside the gate, or a residual or gate that is not a number: the run is as it was.
    if d.is_nan() || !gate.is_finite() || d.abs() <= gate {
        return (n, side_was);
    }
    let s = side(d);
    if s == side_was {
        (n.saturating_add(1), s)
    } else {
        (1, s)
    }
}

/// Widens a variance one step, up to `cap`; returns whether it was already at the cap.
fn widen(var: &mut f64, cap: f64, count: &mut u64) -> bool {
    if *var >= cap {
        return true;
    }
    *var = oa_math::min_f64(*var * REG_WIDEN_FACTOR * REG_WIDEN_FACTOR, cap);
    *count += 1;
    false
}

/// What [`reg_offer`] did with a residual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegOutcome {
    /// Used: the estimate moved.
    Used,
    /// Not used: the estimate's own gate rejected it (an outlier).
    Gated,
    /// Not used: too few references or too few residuals from this one yet.
    Building,
    /// Not used: the reference disagrees with the other references.
    Inconsistent,
    /// The residual was part of a persistent shift: the estimate restarted (and then used it).
    Reset,
    /// Not used: every reference slot is held by an aircraft that is still making residuals, so
    /// this aircraft was not taken as a reference (counted in [`RegState::ignored`]).
    Ignored,
    /// Not used: the estimate would have moved by more than [`REG_SUSPECT_SIGMAS`] while new
    /// radar-only tracks were appearing; the last estimate stands ([`RegState::suspect`]).
    Suspect,
}

/// The median of `v[..n]` (reordered); `n` at least 1.
fn median(v: &mut [f64], n: usize) -> f64 {
    let s = v.get_mut(..n).unwrap_or(&mut []);
    s.sort_unstable_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    let h = n / 2;
    let at = |i: usize| s.get(i).copied().unwrap_or(0.0);
    if n % 2 == 1 {
        at(h)
    } else {
        0.5 * (at(h.saturating_sub(1)) + at(h))
    }
}

/// The variance of a reference's mean residual: one residual's over the count it holds.
fn mean_var(s: &RegRef) -> (f64, f64) {
    let m = f64::from(Ord::clamp(s.n, 1, REG_REF_MEMORY));
    (s.var_range_m2 / m, s.var_az_deg2 / m)
}

/// Folds `z` into the slot of reference `key`: its own, else an empty one, else the stalest
/// whose aircraft has made no residual for the stale time. `None` when every slot is held by a
/// live reference (the residual is ignored).
fn note_reference(r: &mut RegState, t_ns: i64, key: u32, z: &Residual) -> Option<usize> {
    let stale_before = t_ns.saturating_sub(r.stale_ns);
    let at = r
        .refs
        .iter()
        .position(|s| s.key == key)
        .or_else(|| {
            r.refs
                .iter()
                .position(|s| s.key == crate::core::types::NO_ADDR)
        })
        .or_else(|| {
            r.refs
                .iter()
                .enumerate()
                .filter(|(_, s)| s.t_ns < stale_before)
                .min_by_key(|(_, s)| s.t_ns)
                .map(|(i, _)| i)
        })?;
    if let Some(s) = r.refs.get_mut(at) {
        if s.key != key {
            *s = RegRef { key, ..EMPTY_REF };
        }
        s.n = s.n.saturating_add(1);
        let m = f64::from(Ord::min(s.n, REG_REF_MEMORY));
        // A running mean over the last `m` residuals (an exponential one once the memory is
        // full), and the variance of that mean.
        if s.n == 1 {
            s.range_m = z.range_m;
            s.az_deg = z.az_deg;
            s.var_range_m2 = z.var_range_m2;
            s.var_az_deg2 = z.var_az_deg2;
        } else {
            s.range_m += (z.range_m - s.range_m) / m;
            s.az_deg += wrap180(z.az_deg - s.az_deg) / m;
            s.var_range_m2 += (z.var_range_m2 - s.var_range_m2) / m;
            s.var_az_deg2 += (z.var_az_deg2 - s.var_az_deg2) / m;
        }
        s.t_ns = t_ns;
        fold_spread(s, z);
    }
    Some(at)
}

/// Folds `z` into the reference's block of residuals; when the block holds [`REG_STABLE_SCANS`],
/// decides whether its spread is steady and starts the next block.
fn fold_spread(s: &mut RegRef, z: &Residual) {
    s.block_n = s.block_n.saturating_add(1);
    let n = f64::from(s.block_n);
    let dr = z.range_m - f64::from(s.block_mean_r);
    let mean_r = f64::from(s.block_mean_r) + dr / n;
    s.block_m2_r = (f64::from(s.block_m2_r) + dr * (z.range_m - mean_r)) as f32;
    s.block_mean_r = mean_r as f32;
    let da = wrap180(z.az_deg - f64::from(s.block_mean_a));
    let mean_a = f64::from(s.block_mean_a) + da / n;
    s.block_m2_a = (f64::from(s.block_m2_a) + da * wrap180(z.az_deg - mean_a)) as f32;
    s.block_mean_a = mean_a as f32;
    if u32::from(s.block_n) < REG_STABLE_SCANS {
        return;
    }
    let dof = n - 1.0;
    let sd_r = oa_ieee::sqrt(oa_math::max_f64(f64::from(s.block_m2_r), 0.0) / dof);
    let sd_a = oa_ieee::sqrt(oa_math::max_f64(f64::from(s.block_m2_a), 0.0) / dof);
    s.stable = sd_r <= REG_STABLE_SIGMAS * oa_ieee::sqrt(z.var_range_m2)
        && sd_a <= REG_STABLE_SIGMAS * oa_ieee::sqrt(z.var_az_deg2);
    s.block_n = 0;
    s.block_mean_r = 0.0;
    s.block_m2_r = 0.0;
    s.block_mean_a = 0.0;
    s.block_m2_a = 0.0;
}

/// The reference in slot `at` agrees with the median of the other current references (at least
/// `REG_MIN_REFS - 1` of them, each with enough residuals): `None` if there are too few others
/// to say, else whether it agrees.
fn agrees(r: &mut RegState, t_ns: i64, at: usize) -> Option<bool> {
    // The columns are views of the scratch allocated with the slots (taken out so the slots can
    // be read beside them, and put back: no allocation).
    let mut scratch = std::mem::take(&mut r.scratch);
    let verdict = agrees_in(r, &mut scratch, t_ns, at);
    r.scratch = scratch;
    verdict
}

fn agrees_in(r: &RegState, scratch: &mut [f64], t_ns: i64, at: usize) -> Option<bool> {
    let slots = r.refs.len();
    let (rs, rest) = scratch.split_at_mut(slots);
    let (az, rest) = rest.split_at_mut(slots);
    let (vr, va) = rest.split_at_mut(slots);
    let mut n = 0usize;
    for (i, s) in r.refs.iter().enumerate() {
        if i == at
            || s.key == crate::core::types::NO_ADDR
            || s.n < REG_REF_MIN_SAMPLES
            || !s.stable
            || t_ns - s.t_ns > REG_REF_WINDOW_NS
        {
            continue;
        }
        if let (Some(a), Some(b), Some(c), Some(d)) =
            (rs.get_mut(n), az.get_mut(n), vr.get_mut(n), va.get_mut(n))
        {
            let (mvr, mva) = mean_var(s);
            (*a, *b, *c, *d) = (s.range_m, s.az_deg, mvr, mva);
            n += 1;
        }
    }
    if n + 1 < REG_MIN_REFS {
        return None;
    }
    let me = r.refs.get(at)?;
    // The azimuths are compared as differences from this reference's, so the 0/360 seam does
    // not split them.
    for a in az.iter_mut().take(n) {
        *a = me.az_deg + wrap180(*a - me.az_deg);
    }
    let (mr, ma) = (median(rs, n), median(az, n));
    // The median of n means has about pi/2 times the variance of one mean over n.
    let k = core::f64::consts::FRAC_PI_2 / n as f64;
    let (vmr, vma) = (median(vr, n) * k, median(va, n) * k);
    let (mvr, mva) = mean_var(me);
    let tr = REG_AGREE_SIGMAS * oa_ieee::sqrt(mvr + vmr);
    let ta = REG_AGREE_SIGMAS * oa_ieee::sqrt(mva + vma);
    Some((me.range_m - mr).abs() <= tr && wrap180(me.az_deg - ma).abs() <= ta)
}

/// Offers the residual `z` of reference `key` at `t_ns`: used (through [`reg_update`]) only if
/// the references agree, and a persistent shift of the agreed residuals restarts the estimate
/// (see the module documentation). Returns what became of it.
pub fn reg_offer(r: &mut RegState, t_ns: i64, key: u32, z: &Residual) -> RegOutcome {
    if !(z.range_m.is_finite()
        && z.az_deg.is_finite()
        && z.var_range_m2 > 0.0
        && z.var_az_deg2 > 0.0)
    {
        r.rejected += 1;
        return RegOutcome::Gated;
    }
    reg_predict(r, t_ns);
    take_back_if_ghosts(r, t_ns);
    let Some(at) = note_reference(r, t_ns, key, z) else {
        r.ignored += 1;
        return RegOutcome::Ignored;
    };
    let enough = r
        .refs
        .get(at)
        .is_some_and(|s| s.n >= REG_REF_MIN_SAMPLES && s.stable);
    let verdict = if enough { agrees(r, t_ns, at) } else { None };
    match verdict {
        None => {
            r.building += 1;
            return RegOutcome::Building;
        }
        Some(false) => {
            r.inconsistent += 1;
            return RegOutcome::Inconsistent;
        }
        Some(true) => {}
    }
    if r.suspect {
        r.suspect_held += 1;
        fold_support(r, z);
        clear_if_quiet(r, t_ns);
        return RegOutcome::Suspect;
    }
    let before = Estimate::of(r);
    let reset = cusum_step(r, z);
    // The first residual used from a reference is its mean so far: the residuals it made while
    // it was being checked are not thrown away.
    let seed = r.refs.get_mut(at).filter(|s| !s.seeded).map(|s| {
        s.seeded = true;
        let (vr, va) = mean_var(s);
        Residual {
            range_m: s.range_m,
            var_range_m2: vr,
            az_deg: s.az_deg,
            var_az_deg2: va,
        }
    });
    let seeded_now = seed.is_some();
    if !reg_update(r, t_ns, seed.as_ref().unwrap_or(z)) {
        return RegOutcome::Gated;
    }
    let far = moved_far(r, &before);
    if far && (r.suspect || births_recent(r, t_ns)) {
        before.restore(r);
        if let Some(s) = r.refs.get_mut(at) {
            s.seeded &= !seeded_now;
        }
        raise_suspect(r, t_ns);
        r.suspect_held += 1;
        return RegOutcome::Suspect;
    }
    if far {
        // A large move with no new radar-only tracks about: kept, and held to be taken back if
        // some appear within the hold.
        r.anchor.get_or_insert((t_ns, before.clone()));
    }
    if r.in_use_ns == i64::MIN {
        r.in_use_ns = t_ns;
    }
    rate_limit(r, &before, t_ns);
    if reset {
        RegOutcome::Reset
    } else {
        RegOutcome::Used
    }
}

/// What an update can change in the estimate, kept to put it back.
#[derive(Debug, Clone, PartialEq)]
struct Estimate {
    range_m: f64,
    var_range_m2: f64,
    az_deg: f64,
    var_az_deg2: f64,
    used: u64,
    rejected: u64,
    clamped: u64,
    resets: u64,
    cs_r: Cusum,
    cs_a: Cusum,
    cs: (u32, f64, f64, f64, f64),
}

impl Estimate {
    fn of(r: &RegState) -> Self {
        Self {
            range_m: r.range_m,
            var_range_m2: r.var_range_m2,
            az_deg: r.az_deg,
            var_az_deg2: r.var_az_deg2,
            used: r.used,
            rejected: r.rejected,
            clamped: r.clamped,
            resets: r.resets,
            cs_r: r.cs_r,
            cs_a: r.cs_a,
            cs: (r.cs_n, r.cs_sum_r, r.cs_sum_a, r.cs_var_r, r.cs_var_a),
        }
    }

    fn restore(&self, r: &mut RegState) {
        r.range_m = self.range_m;
        r.var_range_m2 = self.var_range_m2;
        r.az_deg = self.az_deg;
        r.var_az_deg2 = self.var_az_deg2;
        r.used = self.used;
        r.rejected = self.rejected;
        r.clamped = self.clamped;
        r.resets = self.resets;
        r.cs_r = self.cs_r;
        r.cs_a = self.cs_a;
        (r.cs_n, r.cs_sum_r, r.cs_sum_a, r.cs_var_r, r.cs_var_a) = self.cs;
        // The runs of refused residuals counted since the estimate was taken do not carry over.
        (r.gate_n_r, r.gate_side_r, r.gate_n_a, r.gate_side_a) = (0, 0, 0, 0);
    }
}

/// Clears the suspect state (an operator's decision that the references can be trusted again,
/// or the quiet of [`REG_SUSPECT_CLEAR_NS`]); the next residuals are applied as from any estimate.
pub fn reg_clear_suspect(r: &mut RegState) {
    clear_suspect(r, r.t_ns);
}

fn clear_suspect(r: &mut RegState, t_ns: i64) {
    if r.suspect {
        r.suspect_cleared += 1;
        r.suspect_episode_ns = t_ns.saturating_sub(r.suspect_raised_ns);
        r.limited_until_ns = t_ns.saturating_add(REG_RATE_ARM_NS);
    }
    r.suspect = false;
    r.anchor = None;
    r.births = [i64::MIN; REG_SUSPECT_BIRTHS];
    reset_support(r, i64::MIN);
}

/// Raises suspect at `t_ns`: counted, and the quiet starts now.
fn raise_suspect(r: &mut RegState, t_ns: i64) {
    r.suspect = true;
    r.suspect_events += 1;
    r.suspect_raised_ns = t_ns;
    reset_support(r, t_ns);
}

/// Starts the quiet at `t_ns` with no residuals counted.
fn reset_support(r: &mut RegState, t_ns: i64) {
    r.quiet_ns = t_ns;
    r.sup_n = 0;
    r.sup_mean_r = 0.0;
    r.sup_m2_r = 0.0;
    r.sup_mean_a = 0.0;
    r.sup_m2_a = 0.0;
    r.sup_var_r = 0.0;
    r.sup_var_a = 0.0;
}

/// Folds a residual of an agreeing reference into the support of the new alignment.
fn fold_support(r: &mut RegState, z: &Residual) {
    r.sup_n = r.sup_n.saturating_add(1);
    let n = f64::from(r.sup_n);
    let dr = z.range_m - r.sup_mean_r;
    r.sup_mean_r += dr / n;
    r.sup_m2_r += dr * (z.range_m - r.sup_mean_r);
    let da = wrap180(z.az_deg - r.sup_mean_a);
    r.sup_mean_a += da / n;
    r.sup_m2_a += da * wrap180(z.az_deg - r.sup_mean_a);
    r.sup_var_r += z.var_range_m2;
    r.sup_var_a += z.var_az_deg2;
}

/// Clears suspect when no track has started where a dissenting reference's plots fall for
/// [`REG_SUSPECT_CLEAR_NS`], and the agreeing references' residuals since (at least
/// [`REG_SUSPECT_CLEAR_RESIDUALS`]) hold together: their spread within [`REG_STABLE_SIGMAS`] of
/// the residual's own noise, as a stable reference's must, so the references say the same thing
/// about the radar. The held alignment is then applied by the ordinary update and its limits.
fn clear_if_quiet(r: &mut RegState, t_ns: i64) {
    if r.quiet_ns == i64::MIN
        || t_ns.saturating_sub(r.quiet_ns) < REG_SUSPECT_CLEAR_NS
        || r.sup_n < REG_SUSPECT_CLEAR_RESIDUALS
    {
        return;
    }
    let n = f64::from(r.sup_n);
    let dof = n - 1.0;
    let sd_r = oa_ieee::sqrt(oa_math::max_f64(r.sup_m2_r, 0.0) / dof);
    let sd_a = oa_ieee::sqrt(oa_math::max_f64(r.sup_m2_a, 0.0) / dof);
    if sd_r <= REG_STABLE_SIGMAS * oa_ieee::sqrt(r.sup_var_r / n)
        && sd_a <= REG_STABLE_SIGMAS * oa_ieee::sqrt(r.sup_var_a / n)
    {
        clear_suspect(r, t_ns);
    }
}

/// A reference whose residuals disagree with the estimate, and where its plots fall.
// A7.2: transient value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dissenter {
    pub key: u32,
    /// What its plots differ from the reference track by, beyond what the estimate removes.
    pub range_m: f64,
    pub az_deg: f64,
    /// A plot of it is near that place within these, [`REG_GATE_SIGMAS`] standard deviations of
    /// a residual's own error.
    pub tol_range_m: f64,
    pub tol_az_deg: f64,
}

/// Whether a plot that is `range_m` and `az_deg` from its reference track as seen from the radar
/// (the estimate already removed from the plot) is where dissenter `d`'s plots fall: within its
/// tolerance of its offset on both axes, the tolerance included.
pub fn reg_at_dissenter(d: &Dissenter, range_m: f64, az_deg: f64) -> bool {
    (range_m - d.range_m).abs() <= d.tol_range_m && wrap180(az_deg - d.az_deg).abs() <= d.tol_az_deg
}

/// The current stable references (seen within [`REG_REF_WINDOW_NS`] of `t_ns`) whose mean residual
/// is more than [`REG_SUSPECT_SIGMAS`] standard deviations from the estimate on either axis.
/// A new radar-only track starting where one of these reference aircraft's plots fall, offset
/// from its ADS-B track by [`Dissenter::range_m`] and [`Dissenter::az_deg`], is an orphaned plot
/// of an aircraft the radar and its ADS-B no longer agree about, not ordinary traffic.
pub fn reg_dissenters(r: &RegState, t_ns: i64) -> impl Iterator<Item = Dissenter> + '_ {
    r.refs.iter().filter_map(move |s| {
        if s.key == crate::core::types::NO_ADDR
            || s.n < REG_REF_MIN_SAMPLES
            || !s.stable
            || t_ns.saturating_sub(s.t_ns) > REG_REF_WINDOW_NS
        {
            return None;
        }
        let (mvr, mva) = mean_var(s);
        let range_m = s.range_m - r.range_m;
        let az_deg = wrap180(s.az_deg - r.az_deg);
        let far = range_m.abs() > REG_SUSPECT_SIGMAS * oa_ieee::sqrt(r.var_range_m2 + mvr)
            || az_deg.abs() > REG_SUSPECT_SIGMAS * oa_ieee::sqrt(r.var_az_deg2 + mva);
        far.then_some(Dissenter {
            key: s.key,
            range_m,
            az_deg,
            tol_range_m: REG_GATE_SIGMAS * oa_ieee::sqrt(s.var_range_m2),
            tol_az_deg: REG_GATE_SIGMAS * oa_ieee::sqrt(s.var_az_deg2),
        })
    })
}

/// Puts a stable reference for `key` in slot `slot` of `r`, with its mean residual `range_m` and
/// `az_deg` and the variance of one residual, as the residuals of an aircraft would have left it,
/// for a test of the layer above that cannot reach the private table of references. Returns
/// whether there is such a slot.
#[cfg(test)]
pub(crate) fn reg_set_reference_for_test(
    r: &mut RegState,
    slot: usize,
    key: u32,
    t_ns: i64,
    residual: (f64, f64),
    var: (f64, f64),
) -> bool {
    let Some(s) = r.refs.get_mut(slot) else {
        return false;
    };
    *s = RegRef {
        key,
        n: REG_REF_MIN_SAMPLES,
        t_ns,
        range_m: residual.0,
        az_deg: residual.1,
        var_range_m2: var.0,
        var_az_deg2: var.1,
        seeded: true,
        stable: true,
        ..EMPTY_REF
    };
    true
}

/// Notes that a new radar-only track started at `t_ns` where a dissenting reference's plots fall
/// (see [`reg_dissenters`]). While suspect it restarts the quiet.
pub fn reg_note_birth(r: &mut RegState, t_ns: i64) {
    if r.suspect {
        reset_support(r, t_ns);
    }
    r.births.rotate_left(1);
    if let Some(last) = r.births.last_mut() {
        *last = t_ns;
    }
}

/// True if [`REG_SUSPECT_BIRTHS`] radar-only tracks appeared within [`REG_REF_WINDOW_NS`] of
/// `t_ns`.
fn births_recent(r: &RegState, t_ns: i64) -> bool {
    r.births.first().is_some_and(|oldest| {
        *oldest != i64::MIN && t_ns.saturating_sub(*oldest) <= REG_REF_WINDOW_NS
    })
}

/// Whether the update just made moved the estimate by more than [`REG_SUSPECT_SIGMAS`] of its
/// standard deviation before it, on either axis.
fn moved_far(r: &RegState, before: &Estimate) -> bool {
    (r.range_m - before.range_m).abs() > REG_SUSPECT_SIGMAS * oa_ieee::sqrt(before.var_range_m2)
        || (r.az_deg - before.az_deg).abs() > REG_SUSPECT_SIGMAS * oa_ieee::sqrt(before.var_az_deg2)
}

/// A large move kept without new radar-only tracks about is taken back when [`REG_SUSPECT_BIRTHS`]
/// of them appear after it and within its [`REG_SUSPECT_HOLD_NS`]; after the hold it stands.
fn take_back_if_ghosts(r: &mut RegState, t_ns: i64) {
    let Some((since, _)) = r.anchor.as_ref() else {
        return;
    };
    let since = *since;
    if t_ns.saturating_sub(since) > REG_SUSPECT_HOLD_NS {
        r.anchor = None;
        return;
    }
    let after = r.births.first().is_some_and(|oldest| *oldest > since);
    if after && births_recent(r, t_ns) {
        if let Some((_, back)) = r.anchor.take() {
            back.restore(r);
        }
        raise_suspect(r, t_ns);
    }
}

/// Holds each established axis to its step per minute from where it stood when the window opened. A
/// residual timed before the window opened (a late plot's) is held by it too and opens none.
fn rate_limit(r: &mut RegState, before: &Estimate, t_ns: i64) {
    if r.rate_t_ns == i64::MIN || t_ns.saturating_sub(r.rate_t_ns) >= REG_RATE_WINDOW_NS {
        r.rate_t_ns = t_ns;
        r.rate0_range_m = before.range_m;
        r.rate0_az_deg = before.az_deg;
    }
    // After a suspect clear the limit holds at once, on any radar: the alignment that suspect held
    // back is walked to at the limit, and a track that starts at the references' plots meanwhile
    // stops the walk.
    let forced = t_ns < r.limited_until_ns;
    // The hour is over for a late plot too, once the radar's newest has passed it.
    let newest_ns = t_ns.max(r.t_ns);
    if !forced && newest_ns.saturating_sub(r.in_use_ns) < REG_RATE_ARM_NS {
        return;
    }
    if forced || oa_ieee::sqrt(before.var_range_m2) <= REG_RATE_ARM_SIGMA_M {
        let held = oa_math::clamp_f64(
            r.range_m,
            r.rate0_range_m - REG_RATE_LIMIT_RANGE_M_PER_MIN,
            r.rate0_range_m + REG_RATE_LIMIT_RANGE_M_PER_MIN,
        );
        if held != r.range_m {
            r.range_m = held;
            r.rate_clipped += 1;
        }
    }
    if forced || oa_ieee::sqrt(before.var_az_deg2) <= REG_RATE_ARM_SIGMA_AZ_DEG {
        let held = oa_math::clamp_f64(
            r.az_deg,
            r.rate0_az_deg - REG_RATE_LIMIT_AZ_DEG_PER_MIN,
            r.rate0_az_deg + REG_RATE_LIMIT_AZ_DEG_PER_MIN,
        );
        if held != r.az_deg {
            r.az_deg = held;
            r.rate_clipped += 1;
        }
    }
}

/// One step of the shift detector on an agreed residual; on detection the estimate restarts at
/// the mean since the sums left zero. Returns whether it did.
fn cusum_step(r: &mut RegState, z: &Residual) -> bool {
    let nr = oa_math::clamp_f64(
        (z.range_m - r.range_m) / oa_ieee::sqrt(r.var_range_m2 + z.var_range_m2),
        -REG_CUSUM_CLIP,
        REG_CUSUM_CLIP,
    );
    let na = oa_math::clamp_f64(
        wrap180(z.az_deg - r.az_deg) / oa_ieee::sqrt(r.var_az_deg2 + z.var_az_deg2),
        -REG_CUSUM_CLIP,
        REG_CUSUM_CLIP,
    );
    let step = |c: &mut Cusum, x: f64| {
        c.pos = oa_math::max_f64(c.pos + x - REG_CUSUM_K, 0.0);
        c.neg = oa_math::max_f64(c.neg - x - REG_CUSUM_K, 0.0);
    };
    step(&mut r.cs_r, nr);
    step(&mut r.cs_a, na);
    let quiet = |c: &Cusum| c.pos == 0.0 && c.neg == 0.0;
    if quiet(&r.cs_r) && quiet(&r.cs_a) {
        r.cs_n = 0;
        r.cs_sum_r = 0.0;
        r.cs_sum_a = 0.0;
        r.cs_var_r = 0.0;
        r.cs_var_a = 0.0;
        return false;
    }
    r.cs_n += 1;
    r.cs_sum_r += z.range_m;
    r.cs_sum_a += z.az_deg;
    r.cs_var_r += z.var_range_m2;
    r.cs_var_a += z.var_az_deg2;
    let hit = |c: &Cusum| c.pos > REG_CUSUM_H || c.neg > REG_CUSUM_H;
    if !(hit(&r.cs_r) || hit(&r.cs_a)) || r.cs_n == 0 {
        return false;
    }
    let n = f64::from(r.cs_n);
    // Restart: the shifted axis at the mean since onset; an axis that did not shift keeps its
    // estimate (its variance is only widened to the prior's, so it can follow too).
    if hit(&r.cs_r) {
        r.range_m = oa_math::clamp_f64(r.cs_sum_r / n, -REG_LIMIT_RANGE_M, REG_LIMIT_RANGE_M);
        r.var_range_m2 = r.cs_var_r / (n * n);
    }
    if hit(&r.cs_a) {
        r.az_deg = oa_math::clamp_f64(r.cs_sum_a / n, -REG_LIMIT_AZ_DEG, REG_LIMIT_AZ_DEG);
        r.var_az_deg2 = r.cs_var_a / (n * n);
    }
    r.resets += 1;
    r.cs_r = Cusum { pos: 0.0, neg: 0.0 };
    r.cs_a = Cusum { pos: 0.0, neg: 0.0 };
    r.cs_n = 0;
    r.cs_sum_r = 0.0;
    r.cs_sum_a = 0.0;
    r.cs_var_r = 0.0;
    r.cs_var_a = 0.0;
    true
}

/// The height of a track in metres from its altitude in feet (the model's pressure-altitude
/// convention, `radar` module documentation).
pub fn height_of_ft(alt_ft: f64) -> f64 {
    alt_ft * FT_M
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
    use crate::core::params::NS_PER_S;
    use crate::core::radar::{polar_to_geodetic, radar_geom, NONE_CODE};
    use oa_sensorsim::prng::Rng;

    const SITE: RadarSite = RadarSite {
        lat_deg: 41.976_940_27,
        lon_deg: -87.908_149_72,
        height_m: 207.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 4_800_000_000,
        epoch_ns: 0,
        sensor: 1,
    };

    // REQ: OA-TRK-037
    #[test]
    fn the_estimate_converges_to_the_true_bias_with_an_honest_uncertainty() {
        let g = radar_geom(&SITE);
        let mut rng = Rng::from_seed(11);
        let (true_r, true_a) = (120.0, 0.12);
        let mut r = reg_new();
        let mut errs = Vec::new();
        for trial in 0..40 {
            let mut st = reg_new();
            let mut t = 0i64;
            for k in 0..150 {
                // A reference aircraft somewhere in the coverage, its position known to 5 m.
                let (lat, lon, h) = (
                    41.0 + 2.0 * rng.unit(),
                    -89.0 + 2.5 * rng.unit(),
                    3_000.0 + 8_000.0 * rng.unit(),
                );
                let (rho, az) = polar_of(&g, lat, lon, h);
                let plot = RadarPlot {
                    time_ns: t,
                    range_m: rho + true_r + 70.0 * rng.normal(),
                    az_deg: az + true_a + 0.08 * rng.normal(),
                    alt_ft: 0,
                    addr: u32::MAX,
                    label: u32::MAX,
                    mode_a: NONE_CODE,
                    primary_only: false,
                };
                let z = reg_residual(&g, &SITE, &plot, lat, lon, h, [25.0, 0.0, 25.0], 100.0);
                reg_update(&mut st, t, &z);
                t += 1_000_000_000 * (1 + i64::from(k % 3));
            }
            errs.push((
                (st.range_m - true_r) / st.var_range_m2.sqrt(),
                (st.az_deg - true_a) / st.var_az_deg2.sqrt(),
            ));
            if trial == 0 {
                r = st;
            }
        }
        // 150 residuals of 70 m: standard error about 5.7 m and 0.0065 degree.
        assert!(r.var_range_m2.sqrt() < 8.0, "{}", r.var_range_m2.sqrt());
        assert!(r.var_az_deg2.sqrt() < 0.01, "{}", r.var_az_deg2.sqrt());
        // Honest: the standardised error has unit-order spread across trials.
        let n = errs.len() as f64;
        let rms_r = (errs.iter().map(|e| e.0 * e.0).sum::<f64>() / n).sqrt();
        let rms_a = (errs.iter().map(|e| e.1 * e.1).sum::<f64>() / n).sqrt();
        assert!((0.6..1.5).contains(&rms_r), "range z rms {rms_r}");
        assert!((0.6..1.5).contains(&rms_a), "az z rms {rms_a}");
    }

    /// What a reference aircraft's residual looks like: the radar's true bias, the plot's own
    /// scatter, and `lie_r` / `lie_a` of a position the reference misreports.
    fn residual(rng: &mut Rng, bias: (f64, f64), lie: (f64, f64)) -> Residual {
        Residual {
            range_m: bias.0 + lie.0 + 70.0 * rng.normal(),
            var_range_m2: 70.0 * 70.0 + 25.0,
            az_deg: bias.1 + lie.1 + 0.08 * rng.normal(),
            var_az_deg2: 0.08 * 0.08 + 1.0e-6,
        }
    }

    /// Feeds one residual the way the fusion layer does.
    fn feed(st: &mut RegState, t_ns: i64, key: u32, z: &Residual) {
        reg_offer(st, t_ns, key, z);
    }

    /// `rounds` rounds, one residual from each of `refs` references per round (the first
    /// `liars` of them misreport by `lie`), against a bias that is `bias(round)`.
    fn run_rounds(
        st: &mut RegState,
        rng: &mut Rng,
        refs: u32,
        liars: u32,
        lie: (f64, f64),
        rounds: std::ops::Range<i64>,
        bias: impl Fn(i64) -> (f64, f64),
    ) {
        run_rounds_spaced(st, rng, refs, liars, lie, rounds, bias, 100_000_000);
    }

    /// [`run_rounds`] with `stride_ns` between the references of a round (rounds are 5 s).
    #[allow(clippy::too_many_arguments)]
    fn run_rounds_spaced(
        st: &mut RegState,
        rng: &mut Rng,
        refs: u32,
        liars: u32,
        lie: (f64, f64),
        rounds: std::ops::Range<i64>,
        bias: impl Fn(i64) -> (f64, f64),
        stride_ns: i64,
    ) {
        for round in rounds {
            for k in 0..refs {
                let l = if k < liars { lie } else { (0.0, 0.0) };
                let z = residual(rng, bias(round), l);
                feed(
                    st,
                    round * 5_000_000_000 + i64::from(k) * stride_ns,
                    0xA00000 + k,
                    &z,
                );
            }
        }
    }

    // REQ: OA-TRK-174
    #[test]
    fn registration_starts_in_busy_airspace_with_hundreds_of_eligible_aircraft_a_scan() {
        // 300 aircraft make a residual every scan, two of them misreporting. With the 32 slots
        // and replacement of the stalest this replaced, no reference ever held its five
        // residuals; now each keeps its slot.
        let mut rng = Rng::from_seed(3);
        let mut st = reg_new();
        run_rounds_spaced(
            &mut st,
            &mut rng,
            300,
            2,
            (250.0, 0.25),
            0..8,
            |_| (120.0, 0.12),
            10_000_000,
        );
        assert!(
            st.used > 0,
            "nothing used in 8 scans: building {}",
            st.building
        );
        run_rounds_spaced(
            &mut st,
            &mut rng,
            300,
            2,
            (250.0, 0.25),
            8..120,
            |_| (120.0, 0.12),
            10_000_000,
        );
        // The same estimate quality as with twelve references.
        assert!(
            (st.range_m - 120.0).abs() < 10.0,
            "range est {}",
            st.range_m
        );
        assert!((st.az_deg - 0.12).abs() < 0.015, "az est {}", st.az_deg);
        assert!(st.inconsistent > 100, "inconsistent {}", st.inconsistent);
        assert!(st.used > 800, "used {}", st.used);
        assert_eq!(st.resets, 0);
    }

    // REQ: OA-TRK-174
    #[test]
    fn a_slot_is_held_while_its_aircraft_makes_residuals_and_freed_after_six_scans() {
        let mut rng = Rng::from_seed(9);
        let z = |rng: &mut Rng| residual(rng, (120.0, 0.12), (0.0, 0.0));
        let mut st = reg_new_with(4, 5_000_000_000);
        // Six aircraft every scan for five scans: the first four hold the slots throughout
        // and the other two are ignored and counted every time.
        for round in 0..5i64 {
            for k in 0..6u32 {
                let r = z(&mut rng);
                let out = reg_offer(
                    &mut st,
                    round * 5_000_000_000 + i64::from(k) * 1_000_000,
                    0xA00000 + k,
                    &r,
                );
                assert_eq!(
                    out == RegOutcome::Ignored,
                    k >= 4,
                    "round {round} aircraft {k}"
                );
            }
        }
        assert_eq!(st.ignored, 10);
        assert!(st.refs.iter().all(|s| s.n == 5 && s.key < 0xA00004));
        // The four stop; two others turn up. Until six scans (30 s) pass since the last residual
        // of an aircraft its slot is held (the first of them made its last at `last`), then the new ones take them.
        let last = 4 * 5_000_000_000; // the oldest of the four residuals made last
        let r = z(&mut rng);
        assert_eq!(
            reg_offer(&mut st, last + 30_000_000_000, 0xB00000, &r),
            RegOutcome::Ignored
        );
        assert_ne!(
            reg_offer(&mut st, last + 30_000_000_000 + 1, 0xB00000, &r),
            RegOutcome::Ignored
        );
        assert!(st.refs.iter().any(|s| s.key == 0xB00000 && s.n == 1));
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_few_lying_references_cannot_move_the_estimate() {
        // Twelve references, two of which misreport their position by 250 m and 0.25 degree.
        let mut rng = Rng::from_seed(3);
        let mut st = reg_new();
        run_rounds(&mut st, &mut rng, 12, 2, (250.0, 0.25), 0..120, |_| {
            (120.0, 0.12)
        });
        assert!(
            (st.range_m - 120.0).abs() < 10.0,
            "range est {}",
            st.range_m
        );
        assert!((st.az_deg - 0.12).abs() < 0.015, "az est {}", st.az_deg);
        // The liars were seen and refused, the honest majority was used.
        assert!(st.inconsistent > 100, "inconsistent {}", st.inconsistent);
        assert!(st.used > 800, "used {}", st.used);
        assert_eq!(st.resets, 0);
    }

    // REQ: OA-TRK-074
    #[test]
    fn nothing_is_learned_from_too_few_references() {
        // Two references, however many residuals, are never enough to tell a liar from the
        // truth.
        let mut rng = Rng::from_seed(4);
        let mut st = reg_new();
        run_rounds(&mut st, &mut rng, 2, 0, (0.0, 0.0), 0..100, |_| {
            (120.0, 0.12)
        });
        assert_eq!(st.used, 0);
        assert_eq!(st.range_m, 0.0);
        assert_eq!(st.building, 200);
    }

    // REQ: OA-TRK-075
    #[test]
    fn a_step_change_of_the_radar_bias_is_followed() {
        // The radar is realigned at round 150: 50 m and 0.05 degree become 200 m and 0.2 degree.
        let mut rng = Rng::from_seed(5);
        let mut st = reg_new();
        let bias = |r: i64| if r < 150 { (50.0, 0.05) } else { (200.0, 0.20) };
        run_rounds(&mut st, &mut rng, 12, 0, (0.0, 0.0), 0..150, bias);
        assert!(
            (st.range_m - 50.0).abs() < 10.0,
            "before the step {}",
            st.range_m
        );
        run_rounds(&mut st, &mut rng, 12, 0, (0.0, 0.0), 150..230, bias);
        assert!(
            (st.range_m - 200.0).abs() < 15.0,
            "after the step {}",
            st.range_m
        );
        assert!(
            (st.az_deg - 0.20).abs() < 0.02,
            "az after the step {}",
            st.az_deg
        );
        // Found once (or twice at most: range and azimuth may fire separately), and published.
        assert!((1..=3).contains(&st.resets), "resets {}", st.resets);
        assert_eq!(reg_sample(&st, 0).resets, st.resets);
    }

    // REQ: OA-TRK-075
    #[test]
    fn an_honest_steady_radar_is_never_restarted() {
        // 24 references for 400 rounds against a constant bias: 9,600 residuals, no restart and
        // none refused as inconsistent beyond the stated tail rate.
        let mut rng = Rng::from_seed(6);
        let mut st = reg_new();
        run_rounds(&mut st, &mut rng, 24, 0, (0.0, 0.0), 0..400, |_| {
            (90.0, 0.07)
        });
        assert_eq!(st.resets, 0);
        assert!(st.inconsistent < 200, "inconsistent {}", st.inconsistent);
        assert!((st.range_m - 90.0).abs() < 5.0, "{}", st.range_m);
    }

    // REQ: OA-TRK-038
    #[test]
    fn outliers_are_rejected_and_the_estimate_is_clamped() {
        let mut r = reg_new();
        let ok = Residual {
            range_m: 10.0,
            var_range_m2: 5_000.0,
            az_deg: 0.01,
            var_az_deg2: 0.01,
        };
        for k in 0..60 {
            reg_update(&mut r, k * 1_000_000_000, &ok);
        }
        let before = r.clone();
        // A residual 3 km away (a wrong association) is rejected, estimate unchanged.
        let wild = Residual {
            range_m: 3_000.0,
            ..ok
        };
        assert!(!reg_update(&mut r, 61_000_000_000, &wild));
        assert_eq!(r.rejected, before.rejected + 1);
        assert!((r.range_m - before.range_m).abs() < 1e-9);
        // An estimate near the limit, pulled further by a consistent residual, is clamped and
        // counted.
        let mut r2 = RegState {
            range_m: 1_990.0,
            var_range_m2: 400.0,
            ..reg_new()
        };
        let beyond = Residual {
            range_m: 2_050.0,
            var_range_m2: 400.0,
            az_deg: 0.0,
            var_az_deg2: 0.01,
        };
        assert!(reg_update(&mut r2, 0, &beyond));
        assert!((r2.range_m - REG_LIMIT_RANGE_M).abs() < 1e-9);
        assert_eq!(r2.clamped, 1);
    }

    // REQ: OA-TRK-039
    #[test]
    fn a_less_certain_reference_counts_less() {
        let g = radar_geom(&SITE);
        let (lat, lon, h) = (42.3, -87.5, 9_000.0);
        let (rho, az) = polar_of(&g, lat, lon, h);
        let plot = RadarPlot {
            time_ns: 0,
            range_m: rho + 50.0,
            az_deg: az,
            alt_ft: 0,
            addr: u32::MAX,
            label: u32::MAX,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        let tight = reg_residual(&g, &SITE, &plot, lat, lon, h, [16.0, 0.0, 16.0], 25.0);
        let loose = reg_residual(&g, &SITE, &plot, lat, lon, h, [2_500.0, 0.0, 2_500.0], 25.0);
        assert!((tight.range_m - 50.0).abs() < 1e-6);
        assert!(loose.var_range_m2 > tight.var_range_m2 + 1_000.0);
        assert!(loose.var_az_deg2 > tight.var_az_deg2);
        // The unpredictable part: variance never below the plot's own.
        assert!(tight.var_range_m2 >= 70.0 * 70.0);
        // The conversion round trip is consistent with the residual's geometry.
        let geo = polar_to_geodetic(&g, rho, az, h).unwrap();
        assert!((geo.lat_deg - lat).abs() < 1e-6);
    }

    /// A reference slot with ten residuals, all in the agreement window at time 0.
    fn full_ref(key: u32, range_m: f64, az_deg: f64) -> RegRef {
        RegRef {
            key,
            n: 10,
            t_ns: 0,
            range_m,
            az_deg,
            var_range_m2: 1_000.0,
            var_az_deg2: 0.1,
            seeded: false,
            stable: true,
            block_n: 0,
            block_mean_r: 0.0,
            block_m2_r: 0.0,
            block_mean_a: 0.0,
            block_m2_a: 0.0,
        }
    }

    /// Four slots: slot 0 at `(range, az)` and three others at the origin.
    fn agreement_of(range_m: f64, az_deg: f64) -> Option<bool> {
        let mut r = reg_new_with(4, 5_000_000_000);
        r.refs = vec![
            full_ref(1, range_m, az_deg),
            full_ref(2, 0.0, 0.0),
            full_ref(3, 0.0, 0.0),
            full_ref(4, 0.0, 0.0),
        ];
        let mut scratch = vec![0.0; 16];
        agrees_in(&r, &mut scratch, 0, 0)
    }

    #[test]
    fn wrap180_maps_to_minus_180_inclusive_to_180_exclusive() {
        for (d, want) in [
            (0.0, 0.0),
            (179.5, 179.5),
            (180.0, -180.0),
            (180.5, -179.5),
            (-179.5, -179.5),
            (-180.0, -180.0),
            (-180.5, 179.5),
            (190.0, -170.0),
            (-190.0, 170.0),
            (360.0, 0.0),
            (540.0, -180.0),
            (-360.0, 0.0),
            (720.5, 0.5),
        ] {
            assert_eq!(wrap180(d), want, "{d}");
        }
    }

    #[test]
    fn the_residual_of_a_plot_over_a_reference_due_north_is_worked_by_hand() {
        let g = radar_geom(&SITE);
        // Half a degree of latitude north of the antenna at 9,000 m: the azimuth is 0 and the
        // radial and tangential axes are north and east.
        let (lat, lon, h) = (SITE.lat_deg + 0.5, SITE.lon_deg, 9_000.0);
        let (rho, az) = polar_of(&g, lat, lon, h);
        assert!(az.abs() < 1e-9 || (360.0 - az).abs() < 1e-9, "az {az}");
        let dh = h - 207.0;
        assert_eq!(dh, 8_793.0);
        let ground2 = rho * rho - dh * dh;
        let site = RadarSite {
            range_quantum_m: 30.0,
            ..SITE
        };
        let plot = RadarPlot {
            time_ns: 0,
            range_m: rho + 37.5,
            az_deg: az + 0.25,
            alt_ft: 0,
            addr: 1,
            label: 1,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        // Position covariance east-east 400, east-north 50, north-north 900, height 100 m^2.
        let z = reg_residual(&g, &site, &plot, lat, lon, h, [400.0, 50.0, 900.0], 100.0);
        // The wrap of 0.25 + a seam azimuth stays 0.25.
        assert!((z.range_m - 37.5).abs() < 1e-6, "{}", z.range_m);
        assert!((z.az_deg - 0.25).abs() < 1e-9, "{}", z.az_deg);
        // Radial variance: (ground / rho)^2 of the north variance + (dh / rho)^2 of the height's.
        let var_r = (ground2 * 900.0 + dh * dh * 100.0) / (rho * rho);
        let want_r = 70.0 * 70.0 + 30.0 * 30.0 / 12.0 + var_r;
        assert!(
            (z.var_range_m2 - want_r).abs() < 1e-6 * want_r,
            "{}",
            z.var_range_m2
        );
        // Tangential: the east variance over the ground distance squared, in degrees squared,
        // beside the beam's 0.08 degrees.
        let deg2 = (180.0 / core::f64::consts::PI) * (180.0 / core::f64::consts::PI);
        let sa = 0.08f64.to_radians();
        let want_a = (sa * sa + 400.0 / ground2) * deg2;
        assert!(
            (z.var_az_deg2 - want_a).abs() < 1e-6 * want_a,
            "{}",
            z.var_az_deg2
        );
    }

    #[test]
    fn the_residual_azimuth_wraps_across_north() {
        let g = radar_geom(&SITE);
        let (lat, lon, h) = (SITE.lat_deg + 0.5, SITE.lon_deg + 0.5, 9_000.0);
        let (rho, az) = polar_of(&g, lat, lon, h);
        let plot = |a: f64| RadarPlot {
            time_ns: 0,
            range_m: rho,
            az_deg: a,
            alt_ft: 0,
            addr: 1,
            label: 1,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        let res = |a: f64| reg_residual(&g, &SITE, &plot(a), lat, lon, h, [1.0; 3], 1.0).az_deg;
        assert!((res(az + 359.5) - -0.5).abs() < 1e-9);
        assert!((res(az - 359.5) - 0.5).abs() < 1e-9);
    }

    fn resid_of(range_m: f64, var_range_m2: f64, az_deg: f64, var_az_deg2: f64) -> Residual {
        Residual {
            range_m,
            var_range_m2,
            az_deg,
            var_az_deg2,
        }
    }

    /// `n` residuals from `reg_update` at range `dr` and azimuth `da`, variances 100 m^2 and
    /// 0.01 deg^2.
    fn refuse(r: &mut RegState, n: u32, dr: f64, da: f64) {
        for _ in 0..n {
            assert!(!reg_update(r, 0, &resid_of(dr, 100.0, da, 0.01)));
        }
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_run_of_refused_residuals_on_one_side_widens_the_range_prior_one_step() {
        let mut r = reg_new();
        // Gate: 4 sqrt(5,625 + 100) = 302.6 m. 400 m is out, 300 m is in.
        refuse(&mut r, REG_WIDEN_AFTER_GATED - 1, 400.0, 0.0);
        assert_eq!((r.widened, r.var_range_m2), (0, 5_625.0));
        refuse(&mut r, 1, 400.0, 0.0);
        assert_eq!((r.widened, r.var_range_m2), (1, 22_500.0));
        assert_eq!((r.gate_n_r, r.gate_side_r), (0, 0));
        assert_eq!(r.var_az_deg2, 0.0144);
        assert!(!r.not_converging);
        // The widened prior takes the 400 m residual: gate 4 sqrt(22,500 + 100) = 601 m.
        assert!(reg_update(&mut r, 0, &resid_of(400.0, 100.0, 0.0, 0.01)));
        assert_eq!(r.used, 1);
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_run_on_the_azimuth_axis_widens_the_azimuth_prior_alone() {
        let mut r = reg_new();
        // Gate: 4 sqrt(0.0144 + 0.01) = 0.625 deg. 0.8 is out.
        refuse(&mut r, REG_WIDEN_AFTER_GATED, 0.0, -0.8);
        assert_eq!((r.widened, r.var_range_m2), (1, 5_625.0));
        assert!((r.var_az_deg2 - 0.0576).abs() < 1e-12, "{}", r.var_az_deg2);
        // Gate now 4 sqrt(0.0576 + 0.01) = 1.04 deg.
        assert!(reg_update(&mut r, 0, &resid_of(0.0, 100.0, -0.8, 0.01)));
    }

    // REQ: OA-TRK-445
    #[test]
    fn residuals_that_change_side_or_stay_inside_the_gate_widen_nothing() {
        let mut r = reg_new();
        for k in 0..4 * REG_WIDEN_AFTER_GATED {
            let side = if k % 2 == 0 { 400.0 } else { -400.0 };
            refuse(&mut r, 1, side, 0.0);
        }
        assert_eq!((r.widened, r.var_range_m2, r.gate_n_r), (0, 5_625.0, 1));
        // Nineteen on one side, then one inside the gate: a reference is taken, and nothing widens.
        let mut r = reg_new();
        refuse(&mut r, REG_WIDEN_AFTER_GATED - 1, 400.0, 0.0);
        assert!(reg_update(&mut r, 0, &resid_of(0.0, 100.0, 0.0, 0.01)));
        assert_eq!((r.widened, r.used), (0, 1));
    }

    // REQ: OA-TRK-445
    #[test]
    fn at_the_largest_prior_another_run_raises_not_converging_once_and_a_reference_clears_it() {
        let mut r = reg_new();
        // 75 m, 150 m, then 250 m (capped), where the gate is 4 sqrt(62,500 + 100) = 1,001 m.
        refuse(&mut r, REG_WIDEN_AFTER_GATED, 2_000.0, 0.0);
        assert_eq!((r.widened, r.var_range_m2), (1, 22_500.0));
        refuse(&mut r, REG_WIDEN_AFTER_GATED, 2_000.0, 0.0);
        assert_eq!((r.widened, r.var_range_m2), (2, 62_500.0));
        assert!(!r.not_converging);
        refuse(&mut r, REG_WIDEN_AFTER_GATED - 1, 2_000.0, 0.0);
        assert!(!r.not_converging);
        refuse(&mut r, 1, 2_000.0, 0.0);
        assert_eq!(
            (r.not_converging, r.not_converging_events, r.widened),
            (true, 1, 2)
        );
        refuse(&mut r, 3 * REG_WIDEN_AFTER_GATED, 2_000.0, 0.0);
        assert_eq!((r.not_converging, r.not_converging_events), (true, 1));
        assert_eq!(r.var_range_m2, 62_500.0);
        // A residual inside the gate is a reference taken: the status clears, the count stays.
        assert!(reg_update(&mut r, 0, &resid_of(900.0, 100.0, 0.0, 0.01)));
        assert_eq!((r.not_converging, r.not_converging_events), (false, 1));
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_radar_that_has_taken_a_reference_does_not_widen() {
        let mut r = reg_new();
        assert!(reg_update(&mut r, 0, &resid_of(0.0, 100.0, 0.0, 0.01)));
        let var = r.var_range_m2;
        refuse(&mut r, 3 * REG_WIDEN_AFTER_GATED, 400.0, 0.0);
        assert_eq!((r.widened, r.var_range_m2, r.gate_n_r), (0, var, 0));
        assert!(!r.not_converging);
    }

    // REQ: OA-TRK-445
    #[test]
    fn the_gate_of_a_refused_residual_is_four_sigma_of_the_two_variances_on_each_axis() {
        // Range: 4 sqrt(5,625 + 100) = 302.65 m. 302 is inside it, 303 outside, whatever the
        // azimuth did: only the axis outside its gate counts.
        let mut r = reg_new();
        assert!(!reg_update(&mut r, 0, &resid_of(302.0, 100.0, 5.0, 0.01)));
        assert_eq!(
            (r.gate_n_r, r.gate_side_r, r.gate_n_a, r.gate_side_a),
            (0, 0, 1, 1)
        );
        assert!(!reg_update(&mut r, 0, &resid_of(303.0, 100.0, 5.0, 0.01)));
        assert_eq!((r.gate_n_r, r.gate_side_r, r.gate_n_a), (1, 1, 2));
        // Azimuth: 4 sqrt(0.0144 + 0.01) = 0.6252 degree.
        let mut r = reg_new();
        assert!(!reg_update(&mut r, 0, &resid_of(400.0, 100.0, 0.62, 0.01)));
        assert_eq!((r.gate_n_r, r.gate_n_a), (1, 0));
        assert!(!reg_update(&mut r, 0, &resid_of(400.0, 100.0, 0.63, 0.01)));
        assert_eq!((r.gate_n_r, r.gate_n_a, r.gate_side_a), (2, 1, 1));
        // A range that is not a number, with the azimuth inside its gate, leaves the runs as they were.
        let before = (r.gate_n_r, r.gate_n_a);
        assert!(!reg_update(
            &mut r,
            0,
            &resid_of(f64::NAN, 100.0, 0.01, 0.01)
        ));
        assert_eq!((r.gate_n_r, r.gate_n_a), before);
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_refused_plot_of_a_reference_counts_against_the_estimate_it_would_have_moved() {
        // The estimate is at 200 m and 0.3 degree; the gates are 302.65 m and 0.6252 degree.
        let at = |r: &mut RegState| {
            r.range_m = 200.0;
            r.az_deg = 0.3;
        };
        let mut r = reg_new();
        at(&mut r);
        // 450 m is 250 m from the estimate (inside); 0.8 degree is 0.5 (inside).
        reg_note_refused(&mut r, &resid_of(450.0, 100.0, 0.8, 0.01));
        assert_eq!((r.gate_n_r, r.gate_n_a), (0, 0));
        // 510 m is 310 m from it (outside); 0.95 degree is 0.65 (outside).
        reg_note_refused(&mut r, &resid_of(510.0, 100.0, 0.95, 0.01));
        assert_eq!(
            (r.gate_n_r, r.gate_side_r, r.gate_n_a, r.gate_side_a),
            (1, 1, 1, 1)
        );
        // Below the estimate: the other side.
        reg_note_refused(&mut r, &resid_of(-200.0, 100.0, -0.5, 0.01));
        assert_eq!(
            (r.gate_n_r, r.gate_side_r, r.gate_n_a, r.gate_side_a),
            (1, -1, 1, -1)
        );
        // A residual that is not a number, or has no variance, on either axis counts for neither.
        let mut r = reg_new();
        for z in [
            resid_of(f64::NAN, 100.0, 5.0, 0.01),
            resid_of(500.0, 100.0, f64::NAN, 0.01),
            resid_of(500.0, 0.0, 5.0, 0.01),
            resid_of(500.0, 100.0, 5.0, 0.0),
            resid_of(500.0, -1.0, 5.0, 0.01),
            resid_of(500.0, 100.0, 5.0, -1.0),
        ] {
            reg_note_refused(&mut r, &z);
            assert_eq!((r.gate_n_r, r.gate_n_a), (0, 0), "{z:?}");
        }
        reg_note_refused(&mut r, &resid_of(500.0, 100.0, 5.0, 0.01));
        assert_eq!((r.gate_n_r, r.gate_n_a), (1, 1));
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_residual_at_exactly_the_gate_is_inside_it_and_one_past_it_is_a_refusal() {
        assert_eq!(gated_run(4, 1, 300.0, 300.0), (4, 1));
        assert_eq!(gated_run(4, 1, -300.0, 300.0), (4, 1));
        assert_eq!(gated_run(4, 1, 300.001, 300.0), (5, 1));
        assert_eq!(gated_run(4, 1, -300.001, 300.0), (1, -1));
        assert_eq!(gated_run(4, 1, f64::NAN, 300.0), (4, 1));
        assert_eq!(gated_run(u32::MAX, 1, 301.0, 300.0), (u32::MAX, 1));
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_suspect_radar_widens_nothing_and_a_take_back_clears_the_runs() {
        let mut r = reg_new();
        r.suspect = true;
        refuse(&mut r, 3 * REG_WIDEN_AFTER_GATED, 2_000.0, 0.0);
        assert_eq!((r.widened, r.gate_n_r, r.var_range_m2), (0, 0, 5_625.0));
        reg_note_refused(&mut r, &resid_of(2_000.0, 100.0, 0.0, 0.01));
        assert_eq!((r.widened, r.gate_n_r, r.gate_n_a), (0, 0, 0));
        // A run counted before the estimate is restored does not carry over.
        let mut r = reg_new();
        let kept = Estimate::of(&r);
        refuse(&mut r, REG_WIDEN_AFTER_GATED - 1, 2_000.0, 0.7);
        assert_eq!(
            (r.gate_n_r, r.gate_n_a),
            (REG_WIDEN_AFTER_GATED - 1, REG_WIDEN_AFTER_GATED - 1)
        );
        kept.restore(&mut r);
        assert_eq!(
            (r.gate_n_r, r.gate_side_r, r.gate_n_a, r.gate_side_a),
            (0, 0, 0, 0)
        );
        refuse(&mut r, 1, 2_000.0, 0.7);
        assert_eq!((r.widened, r.gate_n_r), (0, 1));
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_gate_that_is_not_finite_leaves_the_run_as_it_was() {
        assert_eq!(gated_run(4, 1, 500.0, f64::NAN), (4, 1));
        assert_eq!(gated_run(4, 1, 500.0, f64::INFINITY), (4, 1));
        assert_eq!(gated_run(4, 1, 500.0, f64::NEG_INFINITY), (4, 1));
        assert_eq!(gated_run(4, 1, 500.0, 300.0), (5, 1));
        // An estimate whose variance is not a number gives such a gate, on the update path too.
        let mut r = reg_new();
        r.var_range_m2 = f64::NAN;
        for _ in 0..3 {
            reg_note_refused(&mut r, &resid_of(500.0, 100.0, 0.0, 0.01));
        }
        assert_eq!((r.gate_n_r, r.gate_side_r, r.widened), (0, 0, 0));
        assert_eq!((r.gate_n_a, r.not_converging), (0, false));
    }

    // REQ: OA-TRK-445
    #[test]
    fn the_side_of_a_residual_is_its_sign() {
        assert_eq!(
            (
                side(1.0),
                side(1e-300),
                side(0.0),
                side(-1e-300),
                side(-1.0)
            ),
            (1, 1, 0, -1, -1)
        );
    }

    // REQ: OA-TRK-445
    #[test]
    fn the_azimuth_prior_widens_to_its_largest_and_its_run_raises_not_converging() {
        let mut r = reg_new();
        // 0.12 degree, then 0.24, then the largest 0.25 (variance 0.0625).
        refuse(&mut r, REG_WIDEN_AFTER_GATED, 0.0, 5.0);
        assert!((r.var_az_deg2 - 0.0576).abs() < 1e-12, "{}", r.var_az_deg2);
        refuse(&mut r, REG_WIDEN_AFTER_GATED, 0.0, 5.0);
        assert!((r.var_az_deg2 - 0.0625).abs() < 1e-12, "{}", r.var_az_deg2);
        assert_eq!(
            (r.widened, r.not_converging, r.var_range_m2),
            (2, false, 5_625.0)
        );
        refuse(&mut r, REG_WIDEN_AFTER_GATED, 0.0, 5.0);
        assert_eq!(
            (r.widened, r.not_converging, r.not_converging_events),
            (2, true, 1)
        );
        assert!((r.var_az_deg2 - 0.0625).abs() < 1e-12);
        // The same on the range axis alone leaves the azimuth prior where it is.
        let mut r = reg_new();
        for _ in 0..3 {
            refuse(&mut r, REG_WIDEN_AFTER_GATED, 2_000.0, 0.0);
        }
        assert_eq!((r.not_converging, r.var_az_deg2), (true, 0.0144));
    }

    // REQ: OA-TRK-445
    #[test]
    fn the_prior_spread_puts_the_largest_measured_bias_at_two_sigma_rounded_up() {
        // The largest biases of the 20 radars measured (OA-TRK-445): 150.0 m and 0.2216 degree.
        let (max_r, max_a) = (150.0, 0.2216);
        assert!(REG_PRIOR_SIGMA_RANGE_M * 2.0 >= max_r);
        assert!(REG_PRIOR_SIGMA_RANGE_M * 2.0 < max_r + 1.0);
        assert!(REG_PRIOR_SIGMA_AZ_DEG * 2.0 >= max_a);
        assert!(REG_PRIOR_SIGMA_AZ_DEG * 2.0 < max_a + 0.02);
        // A new radar carries the prior as its variance, and so widens its plots by it.
        let b = reg_bias(&reg_new());
        assert_eq!(
            b.var_range_m2,
            REG_PRIOR_SIGMA_RANGE_M * REG_PRIOR_SIGMA_RANGE_M
        );
        assert_eq!(
            b.var_az_deg2,
            REG_PRIOR_SIGMA_AZ_DEG * REG_PRIOR_SIGMA_AZ_DEG
        );
    }

    #[test]
    fn an_update_inside_the_gate_moves_by_the_gain_and_shrinks_the_variance() {
        let mut r = reg_new();
        // Prior variances 5,625 m^2 and 0.0144 deg^2. Gains 5,625 / 8,125 and 0.0144 / 0.0269.
        assert!(reg_update(&mut r, 0, &resid_of(0.0, 2_500.0, 0.1, 0.0125)));
        assert_eq!(r.range_m, 0.0);
        assert!((r.var_range_m2 - 5_625.0 * 2_500.0 / 8_125.0).abs() < 1e-9);
        assert!((r.az_deg - 0.1 * 0.0144 / 0.0269).abs() < 1e-12);
        assert!((r.var_az_deg2 - 0.0144 * 0.0125 / 0.0269).abs() < 1e-15);
        assert_eq!((r.used, r.rejected, r.clamped), (1, 0, 0));
    }

    #[test]
    fn an_update_beyond_four_sigma_of_the_sum_of_variances_is_rejected() {
        // Range: sqrt(5,625 + 2,500) = 90.14, so the gate is 360.6 m: 365 m is out.
        let mut r = reg_new();
        let before = r.clone();
        assert!(!reg_update(
            &mut r,
            0,
            &resid_of(365.0, 2_500.0, 0.0, 0.0125)
        ));
        assert_eq!(r.rejected, 1);
        assert_eq!(
            (r.range_m, r.var_range_m2),
            (before.range_m, before.var_range_m2)
        );
        // Just inside it passes.
        let mut r = reg_new();
        assert!(reg_update(
            &mut r,
            0,
            &resid_of(360.0, 2_500.0, 0.0, 0.0125)
        ));
        // Azimuth: sqrt(0.0144 + 0.0125) = 0.16401, so the gate is 0.65604 deg: 0.66 is out, 0.65 in.
        let mut r = reg_new();
        assert!(!reg_update(
            &mut r,
            0,
            &resid_of(0.0, 2_500.0, 0.66, 0.0125)
        ));
        assert_eq!(r.rejected, 1);
        let mut r = reg_new();
        assert!(reg_update(&mut r, 0, &resid_of(0.0, 2_500.0, 0.65, 0.0125)));
    }

    #[test]
    fn a_reference_agrees_within_three_sigma_of_the_median_of_the_others() {
        // Three others at 0, each mean variance 100 m^2 and 0.01 deg^2. The median of three means
        // has pi/2 / 3 times that: thresholds 3 sqrt(100 (1 + pi/6)) = 37.03 m and
        // 3 sqrt(0.01 (1 + pi/6)) = 0.3703 deg.
        assert_eq!(agreement_of(36.0, 0.0), Some(true));
        assert_eq!(agreement_of(38.0, 0.0), Some(false));
        assert_eq!(agreement_of(-36.0, 0.0), Some(true));
        assert_eq!(agreement_of(-38.0, 0.0), Some(false));
        assert_eq!(agreement_of(0.0, 0.36), Some(true));
        assert_eq!(agreement_of(0.0, 0.38), Some(false));
        assert_eq!(agreement_of(0.0, -0.38), Some(false));
        assert_eq!(agreement_of(36.0, 0.36), Some(true));
        assert_eq!(agreement_of(38.0, 0.36), Some(false));
        assert_eq!(agreement_of(36.0, 0.5), Some(false));
    }

    #[test]
    fn a_reference_is_never_one_of_its_own_others() {
        // Counted among them it would bring the threshold down to 35.4 m (four values): 36 m
        // would disagree. Without it, the three others at 0 allow 37.03 m.
        assert_eq!(agreement_of(36.0, 0.0), Some(true));
    }

    #[test]
    fn too_few_others_leave_the_agreement_unsaid() {
        let mut r = reg_new_with(4, 5_000_000_000);
        r.refs = vec![
            full_ref(1, 0.0, 0.0),
            full_ref(2, 0.0, 0.0),
            full_ref(3, 0.0, 0.0),
            RegRef {
                n: REG_REF_MIN_SAMPLES - 1,
                ..full_ref(4, 0.0, 0.0)
            },
        ];
        let mut scratch = vec![0.0; 16];
        assert_eq!(agrees_in(&r, &mut scratch, 0, 0), None);
        // An aircraft out of the window does not count either.
        r.refs[3] = full_ref(4, 0.0, 0.0);
        assert_eq!(
            agrees_in(&r, &mut scratch, REG_REF_WINDOW_NS, 0),
            Some(true)
        );
        assert_eq!(agrees_in(&r, &mut scratch, REG_REF_WINDOW_NS + 1, 0), None);
    }

    /// A state whose range axis has a prior variance of 9,000 and whose az axis sits still.
    fn cusum_state() -> RegState {
        let mut r = reg_new();
        r.var_range_m2 = 9_000.0;
        r.var_az_deg2 = 1.0;
        r
    }

    #[test]
    fn the_cusum_accumulates_a_negative_shift_and_fires_just_past_twelve() {
        let mut r = cusum_state();
        // (-250 - 0) / sqrt(9,000 + 1,000) = -2.5 each time: the sum grows by 2.5 - 0.5 = 2.
        let z = resid_of(-250.0, 1_000.0, 0.0, 1.0);
        assert!(!cusum_step(&mut r, &z));
        assert_eq!((r.cs_r.pos, r.cs_r.neg), (0.0, 2.0));
        assert_eq!((r.cs_a.pos, r.cs_a.neg), (0.0, 0.0));
        for step in 2..=6 {
            assert!(!cusum_step(&mut r, &z), "step {step}");
            assert_eq!(r.cs_r.neg, 2.0 * step as f64);
        }
        // Exactly twelve is not past the threshold.
        assert_eq!(r.cs_r.neg, 12.0);
        assert_eq!(r.cs_n, 6);
        assert!(cusum_step(&mut r, &z));
        // The restart: the mean since onset, the variance of that mean, and the sums cleared.
        assert_eq!(r.range_m, -250.0);
        assert_eq!(r.var_range_m2, 7.0 * 1_000.0 / 49.0);
        assert_eq!((r.az_deg, r.var_az_deg2), (0.0, 1.0));
        assert_eq!(r.resets, 1);
        assert_eq!(
            (r.cs_r.neg, r.cs_n, r.cs_sum_r, r.cs_var_r),
            (0.0, 0, 0.0, 0.0)
        );
    }

    #[test]
    fn the_cusum_accumulates_a_positive_shift_and_fires_just_past_twelve() {
        let mut r = cusum_state();
        let z = resid_of(250.0, 1_000.0, 0.0, 1.0);
        for step in 1..=6 {
            assert!(!cusum_step(&mut r, &z), "step {step}");
            assert_eq!((r.cs_r.pos, r.cs_r.neg), (2.0 * step as f64, 0.0));
        }
        assert!(cusum_step(&mut r, &z));
        assert_eq!(r.range_m, 250.0);
        assert_eq!(r.resets, 1);
    }

    #[test]
    fn the_cusum_clips_each_step_at_three_sigma_and_an_azimuth_shift_restarts_only_its_axis() {
        let mut r = cusum_state();
        // 100 deg over sqrt(1 + 0.0) = 100 sigma, clipped to 3: each step adds 2.5 and the sum
        // passes 12 on the fifth. The azimuth differences wrap: 190 is -170, so 3 sigma negative.
        let z = resid_of(0.0, 1_000.0, 190.0, 0.0);
        for step in 1..=4 {
            assert!(!cusum_step(&mut r, &z), "step {step}");
            assert_eq!((r.cs_a.pos, r.cs_a.neg), (0.0, 2.5 * step as f64));
        }
        assert!(cusum_step(&mut r, &z));
        assert_eq!(r.resets, 1);
        // The azimuth axis restarted at the mean of the plots (190), held at its limit, with
        // no variance in them; the range axis kept its estimate.
        assert_eq!((r.az_deg, r.var_az_deg2), (REG_LIMIT_AZ_DEG, 0.0));
        assert_eq!((r.range_m, r.var_range_m2), (0.0, 9_000.0));
    }

    #[test]
    fn the_cross_term_of_the_covariance_enters_the_radial_and_tangential_variances_with_its_sign() {
        let g = radar_geom(&SITE);
        // North-east of the antenna, so the azimuth is neither an axis nor its mirror.
        let (lat, lon, h) = (SITE.lat_deg + 0.4, SITE.lon_deg + 0.6, 7_000.0);
        let (rho, az) = polar_of(&g, lat, lon, h);
        assert!(az > 20.0 && az < 70.0, "{az}");
        let (s, c) = (az.to_radians().sin(), az.to_radians().cos());
        let dh = h - 207.0;
        let ground2 = rho * rho - dh * dh;
        let plot = RadarPlot {
            time_ns: 0,
            range_m: rho,
            az_deg: az,
            alt_ft: 0,
            addr: 1,
            label: 1,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        let (ee, en, nn, vh) = (400.0, 300.0, 900.0, 100.0);
        let z = reg_residual(&g, &SITE, &plot, lat, lon, h, [ee, en, nn], vh);
        // Radial axis (sin az, cos az), tangential axis (cos az, -sin az), east then north.
        let radial = ee * s * s + 2.0 * en * s * c + nn * c * c;
        let tangential = ee * c * c - 2.0 * en * s * c + nn * s * s;
        let var_r = (ground2 * radial + dh * dh * vh) / (rho * rho);
        let want_r = 70.0 * 70.0 + var_r;
        assert!(
            (z.var_range_m2 - want_r).abs() < 1e-6 * want_r,
            "{}",
            z.var_range_m2
        );
        let deg2 = (180.0 / core::f64::consts::PI) * (180.0 / core::f64::consts::PI);
        let sa = 0.08f64.to_radians();
        let want_a = (sa * sa + tangential / ground2) * deg2;
        assert!(
            (z.var_az_deg2 - want_a).abs() < 1e-6 * want_a,
            "{}",
            z.var_az_deg2
        );
    }

    /// A residual with the given spread-test inputs: one residual's variances 100 m^2 (10 m) and
    /// 4 deg^2 (2 degrees), so the steady limits are 30 m and 6 degrees.
    fn spread_z(range_m: f64, az_deg: f64) -> Residual {
        resid_of(range_m, 100.0, az_deg, 4.0)
    }

    /// A block of `n` residuals alternating `a_r` and `a_a` either side of zero, starting positive.
    fn block_of(n: u32, a_r: f64, a_a: f64) -> RegRef {
        let mut s = EMPTY_REF;
        for k in 0..n {
            let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
            fold_spread(&mut s, &spread_z(sign * a_r, sign * a_a));
        }
        s
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_reference_is_judged_on_exactly_five_residuals() {
        assert_eq!(REG_STABLE_SCANS, 5);
        // Four steady residuals do not make a block; the fifth does, and starts the next.
        let four = block_of(4, 0.0, 0.0);
        assert!(!four.stable);
        assert_eq!(four.block_n, 4);
        let five = block_of(5, 0.0, 0.0);
        assert!(five.stable);
        assert_eq!(five.block_n, 0);
        assert_eq!((five.block_mean_r, five.block_m2_r), (0.0, 0.0));
        // A sixth residual opens the next block; the verdict stands until it completes.
        let mut six = five;
        fold_spread(&mut six, &spread_z(1_000.0, 0.0));
        assert!(six.stable);
        assert_eq!(six.block_n, 1);
        // An unsteady block marks the reference unsteady, and a steady one after it clears that.
        let mut s = block_of(5, 100.0, 0.0);
        assert!(!s.stable);
        for _ in 0..5 {
            fold_spread(&mut s, &spread_z(0.0, 0.0));
        }
        assert!(s.stable);
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_block_keeps_the_running_mean_and_squared_deviations_of_each_axis() {
        // 10, 20, 60 m: mean 30, deviations -20, -10, 30, so 1,400 m^2. Azimuths 1, 2, 6 degrees:
        // mean 3, deviations -2, -1, 3, so 14 degrees^2.
        let mut s = EMPTY_REF;
        for (r, a) in [(10.0, 1.0), (20.0, 2.0), (60.0, 6.0)] {
            fold_spread(&mut s, &spread_z(r, a));
        }
        assert_eq!((s.block_mean_r, s.block_m2_r), (30.0, 1_400.0));
        assert_eq!((s.block_mean_a, s.block_m2_a), (3.0, 14.0));
        assert_eq!(s.block_n, 3);
        // The azimuth is taken across north: 359 and 1 degree are 2 apart, mean 0.
        let mut s = EMPTY_REF;
        fold_spread(&mut s, &spread_z(0.0, 359.0));
        fold_spread(&mut s, &spread_z(0.0, 1.0));
        assert_eq!((s.block_mean_a, s.block_m2_a), (0.0, 2.0));
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_spread_of_a_block_is_steady_up_to_three_times_the_residual_noise() {
        // Five values +a, -a, +a, -a, +a have a sample standard deviation of a sqrt(1.2), so the
        // 30 m limit (3 x 10 m) is a = 27.386 m and the 6 degree limit (3 x 2 degrees) is 5.477.
        assert!(block_of(5, 27.3, 0.0).stable);
        assert!(!block_of(5, 27.5, 0.0).stable);
        assert!(block_of(5, 0.0, 5.46).stable);
        assert!(!block_of(5, 0.0, 5.49).stable);
        // Both axes must be steady.
        assert!(block_of(5, 27.3, 5.46).stable);
        assert!(!block_of(5, 27.3, 5.49).stable);
        assert!(!block_of(5, 27.5, 5.46).stable);
        // The limit is on the spread, not the mean: a constant offset is steady however large.
        let mut s = EMPTY_REF;
        for _ in 0..5 {
            fold_spread(&mut s, &spread_z(900.0, 0.5));
        }
        assert!(s.stable);
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_reference_that_is_not_steady_is_not_counted_or_counted_on() {
        // Four references agreeing at 100 m; the first is not steady, so it is not used and the
        // others do not count it among themselves.
        let mut r = reg_new_with(4, 5_000_000_000);
        r.refs = vec![
            RegRef {
                stable: false,
                ..full_ref(1, 100.0, 0.0)
            },
            full_ref(2, 100.0, 0.0),
            full_ref(3, 100.0, 0.0),
            full_ref(4, 100.0, 0.0),
        ];
        let z = resid_of(100.0, 100.0, 0.0, 0.01);
        assert_eq!(reg_offer(&mut r, 0, 1, &z), RegOutcome::Building);
        assert_eq!(reg_offer(&mut r, 0, 2, &z), RegOutcome::Building);
        assert_eq!(r.used, 0);
        // Steady, the same references are used.
        r.refs[0].stable = true;
        assert_eq!(reg_offer(&mut r, 0, 1, &z), RegOutcome::Used);
    }

    /// A state whose references are four steady ones all at `lie` metres.
    fn lied_state(lie: f64) -> RegState {
        let mut r = reg_new_with(4, 5_000_000_000);
        r.refs = (1..=4).map(|k| full_ref(k, lie, 0.0)).collect();
        r
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_large_move_with_new_radar_only_tracks_about_is_withheld_and_latches() {
        let z = resid_of(250.0, 100.0, 0.0, 0.01);
        let mut r = lied_state(250.0);
        reg_note_birth(&mut r, 1_000_000_000);
        reg_note_birth(&mut r, 2_000_000_000);
        assert_eq!(reg_offer(&mut r, 3_000_000_000, 1, &z), RegOutcome::Suspect);
        assert_eq!((r.range_m, r.var_range_m2, r.used), (0.0, 5_625.0, 0));
        assert_eq!((r.suspect, r.suspect_events, r.suspect_held), (true, 1, 1));
        // Latched: the next residual is withheld however small its move, and counted, not
        // raised again.
        let small = resid_of(250.0, 100.0, 0.0, 0.01);
        assert_eq!(
            reg_offer(&mut r, 4_000_000_000, 2, &small),
            RegOutcome::Suspect
        );
        assert_eq!((r.suspect_events, r.suspect_held, r.used), (1, 2, 0));
        // Cleared by the operator, an update inside the limit is used again.
        reg_clear_suspect(&mut r);
        assert!(!r.suspect);
        // (A move of 900 m is inside three deviations of a wide estimate.)
        r.var_range_m2 = 1.0e12;
        assert_eq!(
            reg_offer(&mut r, 5_000_000_000, 3, &small),
            RegOutcome::Used
        );
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_withheld_update_gives_back_the_seed_it_took_and_only_that() {
        let z = resid_of(250.0, 100.0, 0.0, 0.01);
        for already_seeded in [false, true] {
            let mut r = lied_state(250.0);
            r.refs[0].seeded = already_seeded;
            reg_note_birth(&mut r, 1_000_000_000);
            reg_note_birth(&mut r, 2_000_000_000);
            assert_eq!(reg_offer(&mut r, 3_000_000_000, 1, &z), RegOutcome::Suspect);
            // Its mean was not used, so it is seeded only if it was before.
            assert_eq!(r.refs[0].seeded, already_seeded);
        }
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_large_move_with_no_tracks_about_stands_until_they_appear_within_the_hold() {
        let z = resid_of(250.0, 100.0, 0.0, 0.01);
        let mut r = lied_state(250.0);
        reg_note_birth(&mut r, 1_000_000_000);
        // One birth is not enough: the move is kept and the estimate before it is held.
        assert_eq!(reg_offer(&mut r, 3_000_000_000, 1, &z), RegOutcome::Used);
        assert!(r.range_m > 200.0, "{}", r.range_m);
        assert_eq!(r.anchor.as_ref().map(|(t, _)| *t), Some(3_000_000_000));
        // Two births after the move take it back at the next offer.
        reg_note_birth(&mut r, 3_500_000_000);
        reg_note_birth(&mut r, 4_000_000_000);
        assert_eq!(reg_offer(&mut r, 5_000_000_000, 2, &z), RegOutcome::Suspect);
        assert_eq!((r.range_m, r.var_range_m2), (0.0, 5_625.0));
        assert!(r.suspect && r.anchor.is_none());
        assert_eq!(r.suspect_events, 1);
        assert_eq!(r.used, 0);
    }

    /// The estimate moved from `start` by `dr` metres, with `sigma` metres of deviation before.
    fn moved(start: f64, dr: f64, sigma: f64) -> bool {
        let mut r = reg_new();
        r.range_m = start;
        r.var_range_m2 = sigma * sigma;
        r.var_az_deg2 = 1.0;
        let before = Estimate::of(&r);
        r.range_m += dr;
        moved_far(&r, &before)
    }

    /// The same on the azimuth axis, with 2 degrees of deviation (a limit of 6).
    fn moved_az(start: f64, da: f64) -> bool {
        let mut r = reg_new();
        r.az_deg = start;
        r.var_range_m2 = 100.0;
        r.var_az_deg2 = 4.0;
        let before = Estimate::of(&r);
        r.az_deg += da;
        moved_far(&r, &before)
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_move_is_large_when_it_passes_three_of_its_own_standard_deviations() {
        for start in [0.0, 100.0, -100.0] {
            assert!(!moved(start, 30.0, 10.0));
            assert!(!moved(start, -30.0, 10.0));
            assert!(moved(start, 30.000_1, 10.0));
            assert!(moved(start, -30.000_1, 10.0));
            assert!(!moved(start, 0.0, 10.0));
        }
        // The azimuth axis has its own: 3 of its 2 degrees of deviation.
        for start in [0.0, 1.0, -1.0] {
            assert!(!moved_az(start, 6.0));
            assert!(!moved_az(start, -6.0));
            assert!(moved_az(start, 6.000_1));
            assert!(moved_az(start, -6.000_1));
            assert!(!moved_az(start, 0.0));
        }
    }

    // REQ: OA-TRK-074
    #[test]
    fn new_tracks_count_as_about_when_two_are_within_the_reference_window() {
        assert_eq!(REG_SUSPECT_BIRTHS, 2);
        let mut r = reg_new();
        assert!(!births_recent(&r, 0));
        reg_note_birth(&mut r, 1_000);
        assert!(!births_recent(&r, 1_000));
        reg_note_birth(&mut r, 2_000);
        // The older of the two sets the window, and it is inclusive.
        assert!(births_recent(&r, 1_000 + REG_REF_WINDOW_NS));
        assert!(!births_recent(&r, 1_000 + REG_REF_WINDOW_NS + 1));
        // A third pushes the oldest out.
        reg_note_birth(&mut r, 3_000);
        assert!(births_recent(&r, 2_000 + REG_REF_WINDOW_NS));
        assert!(!births_recent(&r, 2_000 + REG_REF_WINDOW_NS + 1));
    }

    /// A move taken back needs the tracks to appear after it: `births` and a move at `since`.
    fn taken_back(since: i64, births: [i64; 2], now: i64) -> bool {
        let mut r = reg_new();
        r.range_m = 500.0;
        let mut before = reg_new();
        before.range_m = 7.0;
        r.anchor = Some((since, Estimate::of(&before)));
        for b in births {
            reg_note_birth(&mut r, b);
        }
        take_back_if_ghosts(&mut r, now);
        r.suspect
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_kept_move_is_taken_back_only_by_tracks_after_it_and_within_the_hold() {
        let ten = 10 * NS_PER_S;
        assert!(taken_back(ten, [ten + 1, ten + 2], ten + 3));
        // The older birth must be after the move, strictly.
        assert!(!taken_back(ten, [ten, ten + 2], ten + 3));
        // The hold is inclusive: at exactly the hold the move can still be taken back.
        let end = ten + REG_SUSPECT_HOLD_NS;
        assert!(taken_back(ten, [end - 2, end - 1], end));
        assert!(!taken_back(ten, [end - 1, end], end + 1));
        // Taken back, the estimate is the held one.
        let mut r = reg_new();
        r.range_m = 500.0;
        let mut before = reg_new();
        before.range_m = 7.0;
        r.anchor = Some((ten, Estimate::of(&before)));
        reg_note_birth(&mut r, ten + 1);
        reg_note_birth(&mut r, ten + 2);
        take_back_if_ghosts(&mut r, ten + 3);
        assert_eq!(r.range_m, 7.0);
        assert!(r.anchor.is_none());
        assert_eq!(r.suspect_events, 1);
    }

    /// A state in use since time 0 whose estimate is `range_m` and `az_deg` with the deviations
    /// at the arming limits, and the rate limit applied to a move to `new_range` / `new_az` at
    /// `t_ns`; returns the state after.
    fn limited_at(t_ns: i64, new_range: f64, new_az: f64, var: (f64, f64)) -> RegState {
        let mut r = reg_new();
        r.in_use_ns = 0;
        r.var_range_m2 = var.0;
        r.var_az_deg2 = var.1;
        let before = Estimate::of(&r);
        r.range_m = new_range;
        r.az_deg = new_az;
        rate_limit(&mut r, &before, t_ns);
        r
    }

    fn armed_var() -> (f64, f64) {
        (
            REG_RATE_ARM_SIGMA_M * REG_RATE_ARM_SIGMA_M,
            REG_RATE_ARM_SIGMA_AZ_DEG * REG_RATE_ARM_SIGMA_AZ_DEG,
        )
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_range_bias_moves_at_most_two_metres_a_minute_once_established() {
        assert_eq!(REG_RATE_LIMIT_RANGE_M_PER_MIN, 2.0);
        let t = REG_RATE_ARM_NS;
        // Exactly the limit passes; past it is held to it, either way, and counted.
        let r = limited_at(t, 2.0, 0.0, armed_var());
        assert_eq!((r.range_m, r.rate_clipped), (2.0, 0));
        let r = limited_at(t, 2.000_1, 0.0, armed_var());
        assert_eq!((r.range_m, r.rate_clipped), (2.0, 1));
        let r = limited_at(t, -2.0, 0.0, armed_var());
        assert_eq!((r.range_m, r.rate_clipped), (-2.0, 0));
        let r = limited_at(t, -2.000_1, 0.0, armed_var());
        assert_eq!((r.range_m, r.rate_clipped), (-2.0, 1));
        // A step that is not a move at all is not a clip.
        let r = limited_at(t, 0.0, 0.0, armed_var());
        assert_eq!(r.rate_clipped, 0);
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_azimuth_bias_moves_at_most_two_thousandths_of_a_degree_a_minute() {
        assert_eq!(REG_RATE_LIMIT_AZ_DEG_PER_MIN, 0.002);
        let t = REG_RATE_ARM_NS;
        let r = limited_at(t, 0.0, 0.002, armed_var());
        assert_eq!((r.az_deg, r.rate_clipped), (0.002, 0));
        let r = limited_at(t, 0.0, 0.002_1, armed_var());
        assert_eq!((r.az_deg, r.rate_clipped), (0.002, 1));
        let r = limited_at(t, 0.0, -0.002_1, armed_var());
        assert_eq!((r.az_deg, r.rate_clipped), (-0.002, 1));
        // Both axes past their limits are two clips.
        let r = limited_at(t, 5.0, 0.5, armed_var());
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (2.0, 0.002, 2));
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_rate_limit_arms_after_an_hour_in_use_and_at_ten_metres_of_deviation() {
        let (vr, va) = armed_var();
        // One nanosecond short of the hour nothing is held; at the hour it is.
        let r = limited_at(REG_RATE_ARM_NS - 1, 50.0, 0.5, (vr, va));
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (50.0, 0.5, 0));
        let r = limited_at(REG_RATE_ARM_NS, 50.0, 0.5, (vr, va));
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (2.0, 0.002, 2));
        // At 10 m and 0.02 degree it holds; a hair above, that axis moves freely.
        let r = limited_at(REG_RATE_ARM_NS, 50.0, 0.5, (vr * 1.000_001, va));
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (50.0, 0.002, 1));
        let r = limited_at(REG_RATE_ARM_NS, 50.0, 0.5, (vr, va * 1.000_001));
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (2.0, 0.5, 1));
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_rate_limit_counts_from_the_start_of_each_minute() {
        let t0 = REG_RATE_ARM_NS;
        let mut r = reg_new();
        r.in_use_ns = 0;
        r.var_range_m2 = 1.0;
        r.var_az_deg2 = 1.0e-6;
        // First step of the window: from 0 to 1.5 is inside it.
        let before = Estimate::of(&r);
        r.range_m = 1.5;
        rate_limit(&mut r, &before, t0);
        assert_eq!((r.range_m, r.rate_clipped), (1.5, 0));
        // Later in the same minute the limit is still from 0, so 1.5 -> 3 holds at 2.
        let before = Estimate::of(&r);
        r.range_m = 3.0;
        rate_limit(&mut r, &before, t0 + REG_RATE_WINDOW_NS - 1);
        assert_eq!((r.range_m, r.rate_clipped), (2.0, 1));
        // At a full minute a new window opens from where the estimate stood.
        let before = Estimate::of(&r);
        r.range_m = 4.0;
        rate_limit(&mut r, &before, t0 + REG_RATE_WINDOW_NS);
        assert_eq!((r.range_m, r.rate_clipped), (4.0, 1));
        let before = Estimate::of(&r);
        r.range_m = 9.0;
        rate_limit(&mut r, &before, t0 + REG_RATE_WINDOW_NS + 1);
        // From where it stood when this window opened (2), not from where it was last.
        assert_eq!((r.range_m, r.rate_clipped), (4.0, 2));
        assert_eq!(REG_RATE_WINDOW_NS, 60 * NS_PER_S);
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_step_at_the_same_instant_or_back_in_time_stays_in_the_window() {
        // Past the arming hour by a window, so that a step a little back in time is past it too.
        let t0 = REG_RATE_ARM_NS + REG_RATE_WINDOW_NS;
        let start = |r: &mut RegState| {
            r.in_use_ns = 0;
            r.var_range_m2 = 1.0;
            r.var_az_deg2 = 1.0e-6;
            let before = Estimate::of(r);
            r.range_m = 1.5;
            rate_limit(r, &before, t0);
            assert_eq!((r.range_m, r.rate_clipped), (1.5, 0));
        };
        // At the same instant the window is the same: 1.5 -> 3.0 is held at 2.
        let mut r = reg_new();
        start(&mut r);
        let before = Estimate::of(&r);
        r.range_m = 3.0;
        rate_limit(&mut r, &before, t0);
        assert_eq!((r.range_m, r.rate_clipped), (2.0, 1));
        // A step stamped before the window opened, as a late plot's is, is held by it and opens
        // none: with every other plot late the estimate still moves 2 m in the minute and no more.
        let mut r = reg_new();
        start(&mut r);
        for k in 1..=20 {
            let before = Estimate::of(&r);
            r.range_m += 1.0;
            let late = if k % 2 == 1 { 3 * NS_PER_S } else { 0 };
            rate_limit(&mut r, &before, t0 + k * NS_PER_S - late);
            assert_eq!((r.range_m, r.rate_t_ns), (2.0, t0), "{k}");
        }
        assert_eq!(r.rate_clipped, 20);
    }

    // Once the radar's newest plot is past the arming hour, a late plot timed before the hour ended is
    // held like any other; before that nothing is.
    // REQ: OA-TRK-074
    #[test]
    fn a_late_step_from_before_the_arming_hour_is_held_once_the_hour_is_over() {
        for (newest_ns, want) in [
            (REG_RATE_ARM_NS - 1, 100.0),
            (REG_RATE_ARM_NS, REG_RATE_LIMIT_RANGE_M_PER_MIN),
        ] {
            let mut r = reg_new();
            (r.in_use_ns, r.t_ns) = (0, newest_ns);
            (r.var_range_m2, r.var_az_deg2) = (1.0, 1.0e-6);
            let before = Estimate::of(&r);
            r.range_m = 100.0;
            rate_limit(&mut r, &before, REG_RATE_ARM_NS - 5 * NS_PER_S);
            assert_eq!(r.range_m, want, "{newest_ns}");
        }
    }

    // REQ: OA-TRK-074
    #[test]
    fn the_rate_limit_and_suspect_figures_are_the_stated_ones() {
        assert_eq!(REG_RATE_ARM_NS, 3_600 * NS_PER_S);
        assert_eq!(REG_RATE_ARM_SIGMA_M, 10.0);
        assert_eq!(REG_RATE_ARM_SIGMA_AZ_DEG, 0.02);
        assert_eq!(REG_SUSPECT_SIGMAS, 3.0);
        assert_eq!(REG_SUSPECT_HOLD_NS, 600 * NS_PER_S);
        assert_eq!(REG_STABLE_SIGMAS, 3.0);
    }
    /// A state whose estimate has no variance and whose four references have the means given.
    fn dissent_state(means: [(f64, f64); 4]) -> RegState {
        let mut r = reg_new_with(4, 5_000_000_000);
        r.var_range_m2 = 0.0;
        r.var_az_deg2 = 0.0;
        r.refs = means
            .iter()
            .enumerate()
            .map(|(i, (a, b))| full_ref(i as u32 + 1, *a, *b))
            .collect();
        r
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_dissenter_is_a_reference_more_than_three_sigma_from_the_estimate() {
        // A residual mean of ten references over their variance 1,000 is 100 m^2 (10 m) and
        // 0.01 deg^2 (0.1 deg): the limits are 30 m and 0.3 deg from an estimate of no variance.
        let r = dissent_state([(30.0, 0.0), (30.001, 0.0), (-30.001, 0.0), (0.0, 0.0)]);
        let keys: Vec<u32> = reg_dissenters(&r, 0).map(|d| d.key).collect();
        assert_eq!(keys, vec![2, 3]);
        let r = dissent_state([(0.0, 0.3), (0.0, 0.300_1), (0.0, -0.300_1), (0.0, 359.9)]);
        let keys: Vec<u32> = reg_dissenters(&r, 0).map(|d| d.key).collect();
        assert_eq!(keys, vec![2, 3]);
        // What it reports: the mean beyond the estimate, wrapped, and the plot tolerance.
        let mut r = dissent_state([(100.0, 359.0), (40.0, 1.0), (40.0, 1.0), (40.0, 1.0)]);
        r.range_m = 40.0;
        r.az_deg = 1.0;
        let d: Vec<Dissenter> = reg_dissenters(&r, 0).collect();
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].key, d[0].range_m, d[0].az_deg), (1, 60.0, -2.0));
        assert_eq!(d[0].tol_range_m, REG_GATE_SIGMAS * oa_ieee::sqrt(1_000.0));
        assert_eq!(d[0].tol_az_deg, REG_GATE_SIGMAS * oa_ieee::sqrt(0.1));
        // The estimate's own variance widens the limit: 60 m is three times the root of 300 + 100.
        let mut r = dissent_state([(60.0, 0.0); 4]);
        r.var_range_m2 = 300.0;
        assert_eq!(reg_dissenters(&r, 0).count(), 0);
        r.var_range_m2 = 299.9;
        assert_eq!(reg_dissenters(&r, 0).count(), 4);
        // And likewise the azimuth's: 0.6 deg is three times the root of 0.03 + 0.01.
        let mut r = dissent_state([(0.0, 0.6); 4]);
        r.var_az_deg2 = 0.031;
        assert_eq!(reg_dissenters(&r, 0).count(), 0);
        r.var_az_deg2 = 0.029;
        assert_eq!(reg_dissenters(&r, 0).count(), 4);
    }

    // REQ: OA-TRK-074
    #[test]
    fn only_current_stable_references_with_enough_residuals_can_dissent() {
        let mut r = dissent_state([(500.0, 0.0), (500.0, 0.0), (500.0, 0.0), (500.0, 0.0)]);
        r.refs[0].stable = false;
        r.refs[1].n = REG_REF_MIN_SAMPLES - 1;
        r.refs[2].key = crate::core::types::NO_ADDR;
        assert_eq!(
            reg_dissenters(&r, 0).map(|d| d.key).collect::<Vec<_>>(),
            vec![4]
        );
        // Current up to the window, inclusive.
        assert_eq!(reg_dissenters(&r, REG_REF_WINDOW_NS).count(), 1);
        assert_eq!(reg_dissenters(&r, REG_REF_WINDOW_NS + 1).count(), 0);
    }

    /// A suspect state raised at `at`, with `n` residuals of `a` range and `b` azimuth either side
    /// of nothing folded in.
    fn suspect_with_support(at: i64, n: u32, a: f64, b: f64) -> RegState {
        let mut r = reg_new_with(4, 5_000_000_000);
        raise_suspect(&mut r, at);
        for i in 0..n {
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            fold_support(&mut r, &resid_of(sign * a, 100.0, sign * b, 0.01));
        }
        r
    }

    // REQ: OA-TRK-074
    #[test]
    fn suspect_clears_after_exactly_ten_quiet_minutes() {
        assert_eq!(REG_SUSPECT_CLEAR_NS, 600 * NS_PER_S);
        let at = 7 * NS_PER_S;
        let mut r = suspect_with_support(at, 20, 1.0, 0.001);
        clear_if_quiet(&mut r, at + REG_SUSPECT_CLEAR_NS - 1);
        assert!(r.suspect);
        clear_if_quiet(&mut r, at + REG_SUSPECT_CLEAR_NS);
        assert!(!r.suspect);
        assert_eq!((r.suspect_cleared, r.suspect_events), (1, 1));
        assert_eq!(r.suspect_raised_ns, at);
        assert_eq!(r.suspect_episode_ns, REG_SUSPECT_CLEAR_NS);
        assert_eq!((r.sup_n, r.quiet_ns), (0, i64::MIN));
    }

    // REQ: OA-TRK-074
    #[test]
    fn suspect_needs_twenty_residuals_of_agreeing_references_to_clear() {
        assert_eq!(REG_SUSPECT_CLEAR_RESIDUALS, 20);
        let late = REG_SUSPECT_CLEAR_NS;
        let mut r = suspect_with_support(0, 19, 1.0, 0.001);
        clear_if_quiet(&mut r, late);
        assert!(r.suspect);
        fold_support(&mut r, &resid_of(-1.0, 100.0, -0.001, 0.01));
        clear_if_quiet(&mut r, late);
        assert!(!r.suspect);
    }

    // REQ: OA-TRK-074
    #[test]
    fn suspect_clears_only_if_the_residuals_hold_together_on_both_axes() {
        // Twenty residuals alternating by plus and minus `a` have a spread of a * sqrt(20 / 19);
        // the limit is three times the root of their mean variance: 30 m and 0.3 deg.
        let late = REG_SUSPECT_CLEAR_NS;
        for (a, b, clears) in [
            (29.0, 0.0, true),
            (30.0, 0.0, false),
            (0.0, 0.29, true),
            (0.0, 0.30, false),
        ] {
            let mut r = suspect_with_support(0, 20, a, b);
            clear_if_quiet(&mut r, late);
            assert_eq!(!r.suspect, clears, "{a} m {b} deg");
        }
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_track_at_a_dissenting_plot_restarts_the_quiet_of_a_suspect_radar_only() {
        let mut r = suspect_with_support(0, 25, 1.0, 0.001);
        reg_note_birth(&mut r, 400 * NS_PER_S);
        assert_eq!((r.quiet_ns, r.sup_n), (400 * NS_PER_S, 0));
        // Ten minutes from the raise is not ten quiet minutes any more.
        for i in 0..25 {
            fold_support(
                &mut r,
                &resid_of(if i % 2 == 0 { 1.0 } else { -1.0 }, 100.0, 0.0, 0.01),
            );
        }
        clear_if_quiet(&mut r, REG_SUSPECT_CLEAR_NS);
        assert!(r.suspect);
        clear_if_quiet(&mut r, 400 * NS_PER_S + REG_SUSPECT_CLEAR_NS);
        assert!(!r.suspect);
        // A radar that is not suspect keeps no quiet.
        let mut q = reg_new_with(4, 5_000_000_000);
        reg_note_birth(&mut q, 9);
        assert_eq!((q.quiet_ns, q.sup_n), (i64::MIN, 0));
    }

    // REQ: OA-TRK-074
    #[test]
    fn clearing_forgets_the_births_and_the_anchor_and_counts_only_a_suspect_radar() {
        let mut r = reg_new_with(4, 5_000_000_000);
        reg_note_birth(&mut r, 1);
        r.anchor = Some((1, Estimate::of(&r)));
        reg_clear_suspect(&mut r);
        assert_eq!(r.suspect_cleared, 0);
        assert_eq!(r.suspect_episode_ns, i64::MIN);
        assert!(r.anchor.is_none());
        assert!(!births_recent(&r, 2));
        raise_suspect(&mut r, 5);
        r.t_ns = 25;
        reg_clear_suspect(&mut r);
        assert_eq!((r.suspect_cleared, r.suspect_episode_ns), (1, 20));
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_quiet_suspect_radar_accepts_the_alignment_its_references_agree_on() {
        let z = resid_of(250.0, 100.0, 0.0, 0.01);
        let mut r = lied_state(250.0);
        reg_note_birth(&mut r, NS_PER_S);
        reg_note_birth(&mut r, 2 * NS_PER_S);
        assert_eq!(reg_offer(&mut r, 3 * NS_PER_S, 1, &z), RegOutcome::Suspect);
        // Four references go on saying the same thing every five seconds.
        let mut t = 3 * NS_PER_S;
        let mut k = 0u32;
        while r.suspect {
            t += 5 * NS_PER_S;
            k += 1;
            assert_eq!(
                reg_offer(&mut r, t, k % 4 + 1, &z),
                RegOutcome::Suspect,
                "{k}"
            );
            assert!(t < 3 * NS_PER_S + REG_SUSPECT_CLEAR_NS + 10 * NS_PER_S);
        }
        assert!(t >= 3 * NS_PER_S + REG_SUSPECT_CLEAR_NS);
        assert_eq!(r.suspect_cleared, 1);
        // The next residual is applied by the ordinary update.
        t += 5 * NS_PER_S;
        assert_ne!(reg_offer(&mut r, t, 1, &z), RegOutcome::Suspect);
        // Out of a clear the move is walked at the limit, on a radar with no time in use.
        assert_eq!(r.range_m, REG_RATE_LIMIT_RANGE_M_PER_MIN);
        assert!(!r.suspect && r.anchor.is_some());
    }
    // REQ: OA-TRK-074
    #[test]
    fn a_plot_is_at_a_dissenter_within_its_tolerance_on_both_axes() {
        let d = Dissenter {
            key: 1,
            range_m: 100.0,
            az_deg: -2.0,
            tol_range_m: 20.0,
            tol_az_deg: 0.5,
        };
        assert!(reg_at_dissenter(&d, 100.0, -2.0));
        // The edge of the range tolerance, either side, and a hair past it.
        assert!(reg_at_dissenter(&d, 120.0, -2.0) && reg_at_dissenter(&d, 80.0, -2.0));
        assert!(!reg_at_dissenter(&d, 120.001, -2.0) && !reg_at_dissenter(&d, 79.999, -2.0));
        // And of the azimuth's, across the north seam as well.
        assert!(reg_at_dissenter(&d, 100.0, -1.5) && reg_at_dissenter(&d, 100.0, -2.5));
        assert!(!reg_at_dissenter(&d, 100.0, -1.499) && !reg_at_dissenter(&d, 100.0, -2.501));
        let north = Dissenter { az_deg: 359.8, ..d };
        assert!(reg_at_dissenter(&north, 100.0, -0.2) && reg_at_dissenter(&north, 100.0, 0.1));
        // Both axes are needed, and the sign of each offset matters.
        assert!(!reg_at_dissenter(&d, 100.0, 5.0) && !reg_at_dissenter(&d, 500.0, -2.0));
        assert!(!reg_at_dissenter(&d, -100.0, -2.0) && !reg_at_dissenter(&d, 100.0, 2.0));
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_dissenter_in_azimuth_is_judged_at_exactly_three_sigma() {
        // A residual mean of ten references over a variance of 0.625 deg^2 is 0.0625 deg^2: its
        // root is 0.25 deg and three of them 0.75 deg, exactly.
        let mut r = dissent_state([(0.0, 0.75), (0.0, 0.750_01), (0.0, -0.75), (0.0, -0.750_01)]);
        for s in &mut r.refs {
            s.var_az_deg2 = 0.625;
        }
        let keys: Vec<u32> = reg_dissenters(&r, 0).map(|d| d.key).collect();
        assert_eq!(keys, vec![2, 4]);
    }

    // REQ: OA-TRK-074
    #[test]
    fn residuals_that_agree_on_a_nonzero_alignment_hold_together_and_clear() {
        let mut r = reg_new_with(4, 5_000_000_000);
        raise_suspect(&mut r, 0);
        for _ in 0..20 {
            fold_support(&mut r, &resid_of(900.0, 100.0, -1.5, 0.01));
        }
        assert_eq!((r.sup_mean_r, r.sup_mean_a), (900.0, -1.5));
        assert_eq!(r.sup_var_r, 2_000.0);
        assert!((r.sup_var_a - 0.2).abs() < 1e-12, "{}", r.sup_var_a);
        clear_if_quiet(&mut r, REG_SUSPECT_CLEAR_NS);
        assert!(!r.suspect);
    }
    // REQ: OA-TRK-074
    #[test]
    fn a_move_out_of_a_suspect_clear_is_limited_on_a_cold_radar_for_an_hour() {
        // A radar with no time in use and a wide estimate, as at a cold start.
        let cold = |t_ns: i64| {
            let mut r = reg_new_with(4, 5_000_000_000);
            r.in_use_ns = t_ns;
            raise_suspect(&mut r, t_ns);
            r.t_ns = t_ns + REG_SUSPECT_CLEAR_NS;
            reg_clear_suspect(&mut r);
            r
        };
        let at = 1_000 * NS_PER_S;
        let t = at + REG_SUSPECT_CLEAR_NS;
        assert_eq!(cold(at).limited_until_ns, t + REG_RATE_ARM_NS);
        // A big move at once is cut to two metres and 0.002 degree, both counted.
        let mut r = cold(at);
        let before = Estimate::of(&r);
        (r.range_m, r.az_deg) = (900.0, 1.5);
        rate_limit(&mut r, &before, t);
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (2.0, 0.002, 2));
        // The next minute walks another step from where it stood, not more.
        let before = Estimate::of(&r);
        (r.range_m, r.az_deg) = (900.0, 1.5);
        rate_limit(&mut r, &before, t + REG_RATE_WINDOW_NS);
        assert_eq!((r.range_m, r.az_deg, r.rate_clipped), (4.0, 0.004, 4));
        // Held to the last instant of the hour, and not after it.
        let mut r = cold(at);
        let before = Estimate::of(&r);
        r.range_m = 900.0;
        rate_limit(&mut r, &before, t + REG_RATE_ARM_NS - 1);
        assert_eq!(r.range_m, 2.0);
        let mut r = cold(at);
        let before = Estimate::of(&r);
        r.range_m = 900.0;
        rate_limit(&mut r, &before, t + REG_RATE_ARM_NS);
        assert_eq!(r.range_m, 900.0);
        // A radar that never was suspect keeps the hour of arming.
        let mut r = reg_new_with(4, 5_000_000_000);
        r.in_use_ns = t;
        let before = Estimate::of(&r);
        r.range_m = 900.0;
        rate_limit(&mut r, &before, t);
        assert_eq!(r.range_m, 900.0);
    }

    // REQ: OA-TRK-037
    #[test]
    fn a_residual_that_is_not_finite_is_rejected_and_an_azimuth_past_its_limit_is_clamped() {
        for (range_m, az_deg) in [(f64::NAN, 0.0), (0.0, f64::INFINITY)] {
            let mut r = reg_new();
            assert!(!reg_update(
                &mut r,
                0,
                &resid_of(range_m, 2_500.0, az_deg, 0.0125)
            ));
            assert_eq!((r.used, r.rejected), (0, 1));
        }
        let mut r = reg_new();
        r.az_deg = 1.99;
        assert!(reg_update(&mut r, 0, &resid_of(0.0, 2_500.0, 2.5, 0.0125)));
        assert_eq!((r.az_deg, r.clamped), (REG_LIMIT_AZ_DEG, 1));
    }

    // REQ: OA-TRK-037
    #[test]
    fn an_offer_that_is_not_finite_or_has_no_variance_is_gated_without_touching_the_slots() {
        let mut r = reg_new();
        for z in [
            resid_of(f64::NAN, 2_500.0, 0.0, 0.0125),
            resid_of(0.0, 2_500.0, f64::NAN, 0.0125),
            resid_of(0.0, 0.0, 0.0, 0.0125),
            resid_of(0.0, 2_500.0, 0.0, 0.0),
        ] {
            assert_eq!(reg_offer(&mut r, 0, 1, &z), RegOutcome::Gated);
        }
        assert_eq!((r.rejected, r.ignored, r.building), (4, 0, 0));
        assert!(r.refs.iter().all(|s| s.n == 0));
    }

    // REQ: OA-TRK-074
    #[test]
    fn tracks_after_a_kept_move_that_are_older_than_the_reference_window_do_not_take_it_back() {
        let ten = 10 * NS_PER_S;
        let now = ten + REG_REF_WINDOW_NS + 5 * NS_PER_S;
        assert!(!taken_back(ten, [ten + 1, ten + 2], now));
        assert!(taken_back(ten, [now - 2, now - 1], now));
    }
}
