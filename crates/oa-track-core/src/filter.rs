//! One track's filter: horizontal and vertical interacting-multiple-model filters, the local
//! frame, and the time step. Core (pure).
//!
//! The horizontal state lives in a local east-north plane (the azimuthal equidistant frame of
//! `oa_geo::aeqd`) centred on the track's own last position and re-centred on every update, so
//! the geometry is accurate anywhere in the NAS without one projection's distortion. After an
//! update the frame origin moves to the filtered position (rounded to 1e-7 degree, the unit the
//! output uses), the positions are shifted to it and the velocity block is rotated by the change
//! of the frame's axes (the meridian convergence, about 0.03 degree per 4 km of east travel at
//! mid latitudes, and large near a pole). The whole state covariance, position and velocity
//! blocks and their cross terms, is carried through the differential of the change of frame
//! at the point. A measurement's covariance is in the target's own east-north axes and is
//! mapped into the frame's plane as `J R J^T` (J the differential of the projection at the
//! plot); the output covariances are mapped back to east-north at the output point. The filter state is stored as `f64` metres in that
//! local frame, an exception to A9 recorded here: fixed point would force a conversion at every
//! step of a calculation that is all products and sums; the positions that leave the module
//! (the output) are 1e-7 degree integers.
//!
//! The vertical filter keeps barometric altitude only; it is advanced to every update time
//! whether or not the update carries an altitude.

use oa_adsb_model::{jump_verdict, JumpPair, JumpVerdict, CAP_ORDINARY_KT, NONE_U16};
#[cfg(test)]
use oa_geo::aeqd::unproject;
use oa_geo::aeqd::{
    frame_at_fix, frame_from_trig, frame_new, frame_trig, mat2_apply, mat2_congruence, project,
    try_frame_change, try_frame_from_true, unproject_fix, unproject_with_frame_to_true, Frame,
    Mat2,
};

use crate::confirm::move_is_large;
use crate::hfilter::{
    dwell_decay, h_change_frame, h_combine, h_gate_d2, h_init, h_pos_moments, h_pos_nis, h_predict,
    h_predict_pos_moments, h_predict_with, h_reach_m, h_step, h_vel_gate_d2, HFilter, VelMeas,
};
use crate::linalg::{sym_pack, Sym5, V5};
use crate::params::{
    ACCEL_CAP_MPS2, ACCEL_MAX_GAP_S, ACCEL_NIS_CHI2, ALT_BASE_SIGMA_FT, ALT_GATE_SIGMAS, GATE_CHI2,
    NS_PER_S, PLAUSIBLE_SLACK_M, RESYNC_AFTER, VRATE_VAR_FPS2, V_PRIOR_RATE_STD_FPS,
};
use crate::types::{
    to_e7, Measurement, OutRow, PredictError, TrackerConfig, TrackerStats, M_ALT_GEOMETRIC,
    M_HAS_VEL, M_RADAR_PLOT, NONE_I32, O_HAS_ALT,
};
use crate::vfilter::{v_alt_innovation, v_combine, v_init, v_predict, v_update, VFilter};

mod hold;
pub(crate) mod state;
mod velocity;
pub(crate) use hold::{filter_hold, is_held};
pub(crate) use velocity::{held_difference_bound, velocity_after};

/// One track's filter state. Hot (A7): stored per track and per stored update.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Filter {
    pub h: HFilter,
    pub v: VFilter,
    /// Time of the state, Unix ns.
    pub t_ns: i64,
    /// Origin of the local frame, 1e-7 degree.
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Sine and cosine of the origin's latitude, `[sin lat, cos lat]`, carried so the frame is
    /// rebuilt without a library call.
    pub trig: [f64; 2],
    /// Time, Unix ns, and position, 1e-7 degree, of the newest rejected report of the current
    /// run (meaningful while `rej_c` is not 0).
    pub rej_t_ns: i64,
    pub rej_lat_e7: i32,
    pub rej_lon_e7: i32,
    /// Consecutive horizontal rejections.
    pub rej_h: u8,
    /// Consecutive altitude rejections.
    pub rej_v: u8,
    /// The vertical filter holds an altitude.
    pub has_alt: u8,
    /// Accepted raw barometric altitude used as the anchor for checking reported rates.
    pub last_baro_alt_ft: i32,
    /// Time of `last_baro_alt_ft`.
    pub last_baro_t_ns: i64,
    /// Quantisation step of `last_baro_alt_ft`.
    pub last_baro_quant_ft: u16,
    /// Horizontal filter mode: 0 interacting pair, 1 to 3 single straight-model baselines.
    pub h_mode: u8,
    /// Length of the run of rejected reports each plausible after the one before it.
    pub rej_c: u8,
    /// The next update row is a reacquisition: set by a gap over `reacquire_gap_ns`, a re-anchor
    /// on a report or an uncertain row; cleared by the update row that carries the flag.
    pub reacq: u8,
}
// Budget: 496 (horizontal) + 96 (vertical) + 8 (time) + 8 (origin) + 16 (origin trig) + 16
// (newest rejected report) + 14 (raw barometric history) + 6 counters/flags = 660 packed;
// 664 with alignment.
const _: () = assert!(core::mem::size_of::<Filter>() == 664);

/// A [`Filter`] as the tracker's two columns of them hold it (the current state and the ring
/// anchor, one each per track): the same values, with each 5 by 5 covariance, which is symmetric
/// to the bit, by its upper triangle. The scalar fields are those of [`Filter`] and are read in
/// place; the whole state is taken out and put back by value.
#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
pub struct StoredFilter {
    x: [V5; 2],
    p: [Sym5; 2],
    mu: [f64; 2],
    v: VFilter,
    pub(crate) t_ns: i64,
    pub(crate) lat_e7: i32,
    pub(crate) lon_e7: i32,
    trig: [f64; 2],
    pub(crate) rej_t_ns: i64,
    pub(crate) rej_lat_e7: i32,
    pub(crate) rej_lon_e7: i32,
    pub(crate) rej_h: u8,
    pub(crate) rej_v: u8,
    pub(crate) has_alt: u8,
    pub(crate) last_baro_alt_ft: i32,
    pub(crate) last_baro_t_ns: i64,
    pub(crate) last_baro_quant_ft: u16,
    pub(crate) h_mode: u8,
    pub(crate) rej_c: u8,
    pub(crate) reacq: u8,
}
// 160 bytes under [`Filter`]: 10 repeated values in each of the two models.
const _: () = assert!(core::mem::size_of::<StoredFilter>() == 504);

impl StoredFilter {
    /// Whether the state is as a hold leaves it (OA-TRK-454): all the weight on the straight model
    /// and no velocity at all. An update leaves weight on both models, and a new track starts with
    /// weight on both.
    pub(crate) fn is_held(&self) -> bool {
        self.mu[1] == 0.0 && self.x.iter().all(|x| x[2] == 0.0 && x[3] == 0.0)
    }

    pub(crate) fn new(f: &Filter) -> Self {
        let [a, b] = &f.h.m;
        Self {
            x: [a.x, b.x],
            p: [sym_pack(&a.p), sym_pack(&b.p)],
            mu: f.h.mu,
            v: f.v,
            t_ns: f.t_ns,
            lat_e7: f.lat_e7,
            lon_e7: f.lon_e7,
            trig: f.trig,
            rej_t_ns: f.rej_t_ns,
            rej_lat_e7: f.rej_lat_e7,
            rej_lon_e7: f.rej_lon_e7,
            rej_h: f.rej_h,
            rej_v: f.rej_v,
            has_alt: f.has_alt,
            last_baro_alt_ft: f.last_baro_alt_ft,
            last_baro_t_ns: f.last_baro_t_ns,
            last_baro_quant_ft: f.last_baro_quant_ft,
            h_mode: f.h_mode,
            rej_c: f.rej_c,
            reacq: f.reacq,
        }
    }

    pub(crate) fn get(&self) -> Filter {
        Filter {
            h: self.horizontal(),
            v: self.v,
            t_ns: self.t_ns,
            lat_e7: self.lat_e7,
            lon_e7: self.lon_e7,
            trig: self.trig,
            rej_t_ns: self.rej_t_ns,
            rej_lat_e7: self.rej_lat_e7,
            rej_lon_e7: self.rej_lon_e7,
            rej_h: self.rej_h,
            rej_v: self.rej_v,
            has_alt: self.has_alt,
            last_baro_alt_ft: self.last_baro_alt_ft,
            last_baro_t_ns: self.last_baro_t_ns,
            last_baro_quant_ft: self.last_baro_quant_ft,
            h_mode: self.h_mode,
            rej_c: self.rej_c,
            reacq: self.reacq,
        }
    }
}

/// What [`filter_apply`] did with a measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Applied {
    /// Applied.
    Yes,
    /// The position innovation was too large: not applied.
    Rejected,
    /// Numerical prediction failed; no filter state changed.
    NumericalRefused,
    /// Too many rejections in a row: the filter was re-initialised at this measurement.
    Resync,
    /// Passed the position gate but lies farther than `confirm_move_m` from the predicted
    /// position: not applied here, no state changed; the caller notes the move and applies it
    /// again with the check off, which is exactly the application of a tracker without it
    /// (RT-239, `crate::confirm`).
    Large,
}

fn deg(e7: i32) -> f64 {
    f64::from(e7) / 1.0e7
}

/// The frame about the filter's origin, from its carried sines and cosines.
pub(crate) fn filter_frame(f: &Filter) -> Frame {
    frame_from_trig(deg(f.lat_e7), deg(f.lon_e7), f.trig)
}

/// The measurement's position covariance in the plane at the plot's plane position: its
/// east-north covariance carried through the plane-from-true differential `from_true` there.
fn pos_cov(m: &Measurement, from_true: &Mat2) -> [f64; 3] {
    let [a, b, c] = m.pos_cov_m2;
    mat2_congruence(from_true, &[f64::from(a), f64::from(b), f64::from(c)])
}

/// The measurement's velocity and its covariance in the plane, through the plane-from-true
/// differential `from_true` at the plot's plane position.
fn vel_of(m: &Measurement, from_true: &Mat2) -> Option<VelMeas> {
    if m.flags & M_HAS_VEL == 0 {
        return None;
    }
    let (vx, vy) = mat2_apply(
        from_true,
        (f64::from(m.vel_east_mps), f64::from(m.vel_north_mps)),
    );
    let [a, b, c] = m.vel_cov_m2s2;
    let cov = mat2_congruence(from_true, &[f64::from(a), f64::from(b), f64::from(c)]);
    Some(([vx, vy], cov, f64::from(m.vel_lag_s)))
}

/// Altitude variance: quantisation `step^2 / 12` plus the base term.
fn alt_var(m: &Measurement) -> f64 {
    alt_var_quant(m.alt_quant_ft)
}

fn alt_var_quant(quant_ft: u16) -> f64 {
    let q = f64::from(quant_ft);
    q * q / 12.0 + ALT_BASE_SIGMA_FT * ALT_BASE_SIGMA_FT
}

/// Squared displacement tolerance: four standard deviations or one barometric quantum.
fn baro_tolerance_sq(variance_ft2: f64) -> f64 {
    let quantum_ft = f64::from(crate::params::BARO_QUANT_FT);
    oa_math::max_f64(16.0 * variance_ft2, quantum_ft * quantum_ft)
}

/// Rates beyond four unknown-state prior sigmas are held back until raw altitude movement
/// corroborates them. This preserves ordinary climb starts while blocking extreme initial rates.
const RISKY_VRATE_FPM: f64 = 4.0 * V_PRIOR_RATE_STD_FPS * 60.0;
/// Rate corroboration is local in time, bounded by the existing velocity-lag horizon.
const BARO_RATE_CHECK_MAX_GAP_NS: i64 = crate::params::VEL_LAG_MAX_S as i64 * NS_PER_S;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BaroRateEvidence {
    NotRisky,
    Insufficient,
    Corroborated,
    Contradicted,
}

/// A rate can aid the vertical filter only when it agrees with the change between independent
/// raw barometric observations. Replay reconstructs this history with the rest of the state.
fn rate_evidence(f: &Filter, m: &Measurement) -> BaroRateEvidence {
    if m.vrate_fpm == NONE_I32 {
        return BaroRateEvidence::NotRisky;
    }
    let risky = f64::from(m.vrate_fpm).abs() > RISKY_VRATE_FPM;
    let Some(dt_ns) = m.toa_ns.checked_sub(f.last_baro_t_ns) else {
        return if risky {
            BaroRateEvidence::Insufficient
        } else {
            BaroRateEvidence::NotRisky
        };
    };
    if dt_ns <= 0 || dt_ns > BARO_RATE_CHECK_MAX_GAP_NS || f.last_baro_alt_ft == NONE_I32 {
        return if risky {
            BaroRateEvidence::Insufficient
        } else {
            BaroRateEvidence::NotRisky
        };
    }
    let dt = dt_ns as f64 / NS_PER_S as f64;
    let observed_ft = (i64::from(m.alt_ft) - i64::from(f.last_baro_alt_ft)) as f64;
    let reported_ft = f64::from(m.vrate_fpm) * dt / 60.0;
    let tolerance_sq = baro_tolerance_sq(alt_var(m) + alt_var_quant(f.last_baro_quant_ft));
    let error_ft = reported_ft - observed_ft;
    if error_ft * error_ft > tolerance_sq {
        BaroRateEvidence::Contradicted
    } else if risky
        && (reported_ft * reported_ft <= tolerance_sq || observed_ft * observed_ft <= tolerance_sq)
    {
        BaroRateEvidence::Insufficient
    } else {
        BaroRateEvidence::Corroborated
    }
}

fn altitude_derived_rate(f: &Filter, m: &Measurement) -> Option<(f64, f64)> {
    if f.last_baro_alt_ft == NONE_I32 {
        return None;
    }
    let dt_ns = m.toa_ns.checked_sub(f.last_baro_t_ns)?;
    if dt_ns <= 0 || dt_ns > BARO_RATE_CHECK_MAX_GAP_NS {
        return None;
    }
    let dt = dt_ns as f64 / NS_PER_S as f64;
    let delta_ft = (i64::from(m.alt_ft) - i64::from(f.last_baro_alt_ft)) as f64;
    let variance_ft2 = alt_var(m) + alt_var_quant(f.last_baro_quant_ft);
    if delta_ft * delta_ft <= baro_tolerance_sq(variance_ft2) {
        return None;
    }
    let rate_fps = delta_ft / dt;
    let rate_var = variance_ft2 / (dt * dt);
    (rate_fps.is_finite() && rate_fps.abs() <= 30_000.0 / 60.0 && rate_var.is_finite())
        .then_some((rate_fps, rate_var))
}

fn advance_baro_history(f: &mut Filter, m: &Measurement, evidence: BaroRateEvidence) {
    // An insufficient high-rate sample leaves the anchor in place so dense quantized reports can
    // accumulate enough independent displacement to corroborate or contradict it. A stale anchor
    // is replaced so a new local rate can be judged after a long outage.
    let has_history = f.last_baro_alt_ft != NONE_I32;
    if has_history && m.toa_ns <= f.last_baro_t_ns {
        return;
    }
    let gap_ns = m.toa_ns.checked_sub(f.last_baro_t_ns);
    let stale = has_history && gap_ns.is_none_or(|gap| gap > BARO_RATE_CHECK_MAX_GAP_NS);
    if evidence == BaroRateEvidence::Insufficient && has_history && !stale {
        return;
    }
    f.last_baro_alt_ft = m.alt_ft;
    f.last_baro_t_ns = m.toa_ns;
    f.last_baro_quant_ft = m.alt_quant_ft;
}

fn has_baro_alt(m: &Measurement) -> bool {
    m.alt_ft != NONE_I32 && m.flags & M_ALT_GEOMETRIC == 0
}

fn vertical_init(m: &Measurement) -> VFilter {
    let rate = (m.vrate_fpm != NONE_I32 && f64::from(m.vrate_fpm).abs() <= RISKY_VRATE_FPM)
        .then(|| (f64::from(m.vrate_fpm) / 60.0, VRATE_VAR_FPS2));
    v_init(f64::from(m.alt_ft), alt_var(m), rate)
}

/// A filter started at `m`. The measurement is assumed valid (see `measurement_check`).
pub(crate) fn filter_init(m: &Measurement, mode: u8) -> Filter {
    let frame = frame_new(deg(m.lat_e7), deg(m.lon_e7));
    // The frame's origin is inside its chart, so the differential exists there.
    let from_true = try_frame_from_true(&frame, 0.0, 0.0).unwrap_or([[1.0, 0.0], [0.0, 1.0]]);
    let has_alt = has_baro_alt(m);
    let zero = VFilter {
        m: [crate::vfilter::VModel {
            x: [0.0; 2],
            p: [0.0; 3],
        }; 2],
        mu: [1.0, 0.0],
    };
    Filter {
        h: h_init(
            &pos_cov(m, &from_true),
            vel_of(m, &from_true).map(|(v, vr, _)| (v, vr)),
            mode,
        ),
        v: if has_alt { vertical_init(m) } else { zero },
        t_ns: m.toa_ns,
        lat_e7: m.lat_e7,
        lon_e7: m.lon_e7,
        trig: frame_trig(&frame),
        rej_t_ns: 0,
        rej_lat_e7: 0,
        rej_lon_e7: 0,
        rej_h: 0,
        rej_v: 0,
        has_alt: u8::from(has_alt),
        last_baro_alt_ft: if has_alt { m.alt_ft } else { NONE_I32 },
        last_baro_t_ns: if has_alt { m.toa_ns } else { 0 },
        last_baro_quant_ft: if has_alt { m.alt_quant_ft } else { 0 },
        h_mode: mode,
        rej_c: 0,
        reacq: 0,
    }
}

/// Starts the vertical channel of a filter that has none at the altitude of `m`, the measurement the
/// filter started at. The horizontal state stays.
pub(crate) fn filter_begin_altitude(f: &mut Filter, m: &Measurement) {
    let begun = filter_init(m, f.h_mode);
    take_vertical(f, &begun);
}

/// Gives `f` the vertical channel of `from`, with its altitude history and refusals, and nothing else.
pub(crate) fn take_vertical(f: &mut Filter, from: &Filter) {
    f.v = from.v;
    f.has_alt = from.has_alt;
    f.last_baro_alt_ft = from.last_baro_alt_ft;
    f.last_baro_t_ns = from.last_baro_t_ns;
    f.last_baro_quant_ft = from.last_baro_quant_ft;
    f.rej_v = from.rej_v;
}

/// Applies `m` (at `m.toa_ns >= f.t_ns`) to `f`. Counters go to `stats`. With `cfg.confirm_moves`
/// a move over `cfg.confirm_move_m` that passed the gate is returned as [`Applied::Large`],
/// unapplied.
pub(crate) fn filter_apply(
    f: &mut Filter,
    m: &Measurement,
    stats: &mut TrackerStats,
    cfg: &TrackerConfig,
) -> Applied {
    if radar_latched(f, m, stats) {
        return Applied::Rejected;
    }
    apply(f, m, stats, true, cfg)
}

/// Applies again a measurement that [`filter_apply`] applied to the same state (the ring's
/// replay): the same state results, bit for bit, without computing the position gate and the
/// innovation statistic, which only decide whether to apply and feed counters.
pub(crate) fn filter_replay(
    f: &mut Filter,
    m: &Measurement,
    stats: &mut TrackerStats,
    cfg: &TrackerConfig,
) -> Applied {
    apply(f, m, stats, false, cfg)
}

/// Whether a displacement of `dist_m` in `dt_s` seconds ending at `m` is one the speed rule
/// (`oa_adsb_model::jump_verdict`, no ground speed for the first end) allows.
fn plausible_move(dist_m: f64, dt_s: f64, m: &Measurement) -> bool {
    let pair = JumpPair {
        dist_m,
        dt_s,
        slack_m: PLAUSIBLE_SLACK_M,
        category: m.category,
        gs_a_dkt: NONE_U16,
        gs_b_dkt: gs_dkt(m),
    };
    jump_verdict(&pair, CAP_ORDINARY_KT) == JumpVerdict::Plausible
}

const MPS_PER_KT: f64 = 0.514_444_444_444;

/// A measurement's ground speed in 0.1 kt for the jump rule, [`NONE_U16`] without a velocity.
fn gs_dkt(m: &Measurement) -> u16 {
    if m.flags & M_HAS_VEL == 0 {
        return NONE_U16;
    }
    let kt = oa_math::hypot(f64::from(m.vel_east_mps), f64::from(m.vel_north_mps)) / MPS_PER_KT;
    oa_math::clamp_f64(oa_ieee::round(kt * 10.0), 0.0, f64::from(NONE_U16 - 1)) as u16
}

/// Adds `m` to the run of consistent rejected reports; true when the run is long enough to
/// re-anchor at `m`: `k` reports each plausible after the one before, and `m` plausible after
/// the track's last applied position (the hard limit).
fn consistent_run_resync(f: &mut Filter, m: &Measurement, k: u8) -> bool {
    let frame = filter_frame(f);
    let at = |lat_e7: i32, lon_e7: i32| project(&frame, deg(lat_e7), deg(lon_e7));
    let (bx, by) = at(m.lat_e7, m.lon_e7);
    let consistent = f.rej_c > 0 && {
        let (ax, ay) = at(f.rej_lat_e7, f.rej_lon_e7);
        let dt = i64::max(m.toa_ns - f.rej_t_ns, 0) as f64 / NS_PER_S as f64;
        plausible_move(oa_math::hypot(bx - ax, by - ay), dt, m)
    };
    f.rej_c = if consistent {
        f.rej_c.saturating_add(1)
    } else {
        1
    };
    f.rej_t_ns = m.toa_ns;
    f.rej_lat_e7 = m.lat_e7;
    f.rej_lon_e7 = m.lon_e7;
    // The frame's origin is the track's last applied position.
    let since = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    f.rej_c >= k && plausible_move(oa_math::hypot(bx, by), since, m)
}

/// Whether `m` is plausible after the track's last applied position, by the speed rule (the hard
/// limit of a re-anchor, OA-TRK-342): not a number of reports in a row, one report's distance from
/// where the track last was over the time since.
pub fn filter_plausible_after_last(f: &Filter, m: &Measurement) -> bool {
    let frame = filter_frame(f);
    let (bx, by) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
    let since = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    plausible_move(oa_math::hypot(bx, by), since, m)
}

/// The filter after a resynchronisation at `m`: the horizontal state restarts at the report, the
/// vertical channel does so only if it must (OA-TRK-414). The refused reports that trigger a
/// resync are horizontal, so a vertical channel that still agrees with the report is carried:
/// predicted to the report's time and updated with its altitude as an ordinary report would be,
/// with the altitude, rate, covariance and baro history it had. If the report's altitude is outside
/// the existing vertical gate (`ALT_GATE_SIGMAS`) the channel restarts at it with the rate unknown
/// (the prior, so the track publishes no valid rate until it reconverges). A report with no
/// barometric altitude carries the predicted channel as it was: nothing contradicts it.
fn filter_resync(old: &Filter, m: &Measurement) -> Filter {
    let mut f = filter_init(m, old.h_mode);
    f.reacq = 1;
    if old.has_alt == 0 {
        return f;
    }
    let dt = i64::max(m.toa_ns - old.t_ns, 0) as f64 / NS_PER_S as f64;
    let v = v_predict(&old.v, dt, dwell_decay(dt));
    if !has_baro_alt(m) {
        f.v = v;
        f.has_alt = 1;
        f.last_baro_alt_ft = old.last_baro_alt_ft;
        f.last_baro_t_ns = old.last_baro_t_ns;
        f.last_baro_quant_ft = old.last_baro_quant_ft;
        return f;
    }
    let var = alt_var(m);
    let (y, s) = v_alt_innovation(&v, f64::from(m.alt_ft), var);
    if y.abs() <= ALT_GATE_SIGMAS * oa_ieee::sqrt(s) {
        let evidence = rate_evidence(old, m);
        let rate = (m.vrate_fpm != NONE_I32
            && matches!(
                evidence,
                BaroRateEvidence::NotRisky | BaroRateEvidence::Corroborated
            ))
        .then(|| (f64::from(m.vrate_fpm) / 60.0, VRATE_VAR_FPS2));
        f.v = v_update(&v, Some((f64::from(m.alt_ft), var)), rate);
        let mut history = *old;
        advance_baro_history(&mut history, m, evidence);
        f.last_baro_alt_ft = history.last_baro_alt_ft;
        f.last_baro_t_ns = history.last_baro_t_ns;
        f.last_baro_quant_ft = history.last_baro_quant_ft;
    } else {
        f.v = v_init(f64::from(m.alt_ft), var, None);
    }
    f
}

/// Counts a measurement too far from the track to apply; after `RESYNC_AFTER` in a row, or
/// `resync_consistent_k` consistent ones, the filter restarts at it. A report is one outcome: a
/// refusal is counted in `jump_rejected`, a restart in `resyncs` only (not also as refused or as
/// applied).
fn reject_jump(
    f: &mut Filter,
    m: &Measurement,
    stats: &mut TrackerStats,
    cfg: &TrackerConfig,
) -> Applied {
    f.rej_h = f.rej_h.saturating_add(1);
    // A radar plot never re-anchors a track (OA-TRK-438): the plots refused as jumps are another
    // object's, and a restart on them would carry this track's identity to it.
    if m.flags & M_RADAR_PLOT != 0 {
        stats.jump_rejected += 1;
        return Applied::Rejected;
    }
    let k = cfg.resync_consistent_k;
    let run = k >= 2 && consistent_run_resync(f, m, k);
    if f.rej_h >= RESYNC_AFTER || run {
        *f = filter_resync(f, m);
        stats.resyncs += 1;
        return Applied::Resync;
    }
    stats.jump_rejected += 1;
    Applied::Rejected
}

/// A step shorter than this has no displacement worth dividing by its time (the least separation
/// at which a second report is taken as one, `CONFIRM_MIN_SEP_NS`), seconds.
const MIN_SPEED_STEP_S: f64 = 0.5;

/// Sets the velocity of both models to the displacement `z` (from the last applied position, the
/// frame's origin) over `dt` seconds, with the covariance of that displacement (the report's
/// position covariance `r` and the prior position variance, over `dt` squared), when the combined
/// posterior speed is above `max_mps`; for a step under [`MIN_SPEED_STEP_S`], or a displacement that
/// is itself over `max_mps`, the velocity is kept at its prediction instead (in the second case with
/// its variance grown by the displacement speed squared). Its correlation with every other state is dropped. True if it did.
fn repair_speed(
    h: &mut HFilter,
    pred: &HFilter,
    old: &Filter,
    z: [f64; 2],
    r: &[f64; 3],
    dt: f64,
    max_mps: f64,
) -> bool {
    let (x, _) = h_combine(h);
    let speed = oa_math::hypot(
        x.get(2).copied().unwrap_or(0.0),
        x.get(3).copied().unwrap_or(0.0),
    );
    if speed.is_nan() || speed <= max_mps {
        return false;
    }
    let (_, prior) = h_combine(&old.h);
    let pv = |i: usize| {
        prior
            .get(i)
            .and_then(|row| row.get(i))
            .copied()
            .unwrap_or(0.0)
    };
    let vel = [z[0] / dt, z[1] / dt];
    // A displacement that is itself over the bound is no speed to believe either (the report or
    // the track is wrong, not the filter's reading of it): the predicted velocity stays and its
    // variance grows by the displacement speed squared, which makes the rows uncertain.
    let displacement_mps = oa_math::hypot(vel[0], vel[1]);
    let long_step = dt >= MIN_SPEED_STEP_S && displacement_mps <= max_mps;
    let extra = if dt >= MIN_SPEED_STEP_S && !long_step {
        displacement_mps * displacement_mps
    } else {
        0.0
    };
    let var = [(r[0] + pv(0)) / (dt * dt), (r[2] + pv(1)) / (dt * dt)];
    for (m, p) in h.m.iter_mut().zip(pred.m.iter()) {
        for k in 0..crate::linalg::N {
            for i in [2, 3] {
                if let Some(c) = m.p.get_mut(i).and_then(|row| row.get_mut(k)) {
                    *c = 0.0;
                }
                if let Some(c) = m.p.get_mut(k).and_then(|row| row.get_mut(i)) {
                    *c = 0.0;
                }
            }
        }
        for (i, (&dv, &dvar)) in vel.iter().zip(var.iter()).enumerate() {
            let (v, v_var) = if long_step {
                (dv, dvar)
            } else {
                (
                    p.x.get(2 + i).copied().unwrap_or(0.0),
                    p.p.get(2 + i)
                        .and_then(|row| row.get(2 + i))
                        .copied()
                        .unwrap_or(0.0)
                        + extra,
                )
            };
            if let Some(c) = m.x.get_mut(2 + i) {
                *c = v;
            }
            if let Some(c) = m.p.get_mut(2 + i).and_then(|row| row.get_mut(2 + i)) {
                *c = v_var;
            }
        }
    }
    true
}

/// The filter restarted at `m` as a resynchronisation does it, for a report taken as another
/// aircraft's (the tracker's decision, counted there).
pub(crate) fn filter_restart(old: &Filter, m: &Measurement) -> Filter {
    filter_resync(old, m)
}

/// Distance of the plane position `(zx, zy)` from the predicted mean position, metres.
fn pred_miss_m(pred: &HFilter, zx: f64, zy: f64) -> f64 {
    let mean = |i: usize| {
        pred.m
            .iter()
            .zip(pred.mu.iter())
            .map(|(m, w)| w * m.x.get(i).copied().unwrap_or(f64::NAN))
            .sum::<f64>()
    };
    oa_math::hypot(zx - mean(0), zy - mean(1))
}

/// How far `m` lies from the filter's predicted position at `m`'s time, metres; not a number if
/// the prediction fails. Reads only.
pub(crate) fn filter_miss_m(f: &Filter, m: &Measurement) -> f64 {
    let dt = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    let frame = filter_frame(f);
    let Some(pred) = h_predict(&f.h, dt, dwell_decay(dt), f.h_mode) else {
        return f64::NAN;
    };
    let (zx, zy) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
    pred_miss_m(&pred, zx, zy)
}

/// True only when `m` is provably farther than `radius_m` from the position [`filter_miss_m`]
/// measures it from: its distance from the filter's first-model position, less twice the reach
/// bound [`h_reach_m`] and a metre, is still over the radius. False means "not shown": the full
/// prediction decides. Reads only. False too for the single-model comparison filters, a negative
/// or non-finite `dt`, one past `coast_limit_s`, or anything the bound cannot cover.
pub(crate) fn filter_out_of_reach(
    f: &Filter,
    m: &Measurement,
    radius_m: f64,
    coast_limit_s: f64,
) -> bool {
    let dt = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    if f.h_mode != 0 || !dt.is_finite() || dt > coast_limit_s || !radius_m.is_finite() {
        return false;
    }
    let Some(reach) = h_reach_m(&f.h, dt, dwell_decay(dt)) else {
        return false;
    };
    let frame = filter_frame(f);
    let (zx, zy) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
    let away = oa_math::hypot(zx - f.h.m[0].x[0], zy - f.h.m[0].x[1]);
    away.is_finite() && away - 2.0 * reach - 1.0 > radius_m
}

/// The distance between two output rows' positions, metres.
pub(crate) fn filter_row_distance_m(a: &OutRow, b: &OutRow) -> f64 {
    let frame = frame_new(deg(a.lat_e7), deg(a.lon_e7));
    let (e, n) = project(&frame, deg(b.lat_e7), deg(b.lon_e7));
    oa_math::hypot(e, n)
}

/// The white acceleration density, m^2/s^3, to add to the process noise of the step that ends at a
/// report, from the velocity change the report shows. None (zero) unless the report carries a
/// velocity, the gap `dt` is at most [`ACCEL_MAX_GAP_S`] (a gap of 0 gives none), and the velocity's normalised
/// squared distance from the predicted velocity, through the report's own declared velocity
/// covariance, is above [`ACCEL_NIS_CHI2`]. Then the acceleration the change implies, the
/// straight model's velocity change over the gap, is held to [`ACCEL_CAP_MPS2`], and the density is
/// the one whose velocity variance over the gap is that acceleration's change squared:
/// `q = a^2 dt`. A velocity the report claims can widen the covariance by no more than that.
fn accel_extra_q(dt: f64, vel: Option<VelMeas>, pred: &HFilter, vel_gate_chi2: f64) -> f64 {
    let Some((v, vr, lag)) = vel else {
        return 0.0;
    };
    if dt.is_nan() || dt > ACCEL_MAX_GAP_S {
        return 0.0;
    }
    let nis = h_vel_gate_d2(pred, &v, &vr, lag);
    // A velocity the velocity gate drops (a stale or default one) is no evidence of an acceleration.
    if nis.is_nan() || nis <= ACCEL_NIS_CHI2 || nis > vel_gate_chi2 {
        return 0.0;
    }
    let dv = oa_math::hypot(v[0] - pred.m[0].x[2], v[1] - pred.m[0].x[3]);
    if !dv.is_finite() {
        return 0.0;
    }
    // `a^2 dt` with `a = min(dv / dt, cap)`, written so that a gap of 0 gives 0 (and never a
    // quotient that is not a number): `min(dv^2 / dt, cap^2 dt)`.
    oa_math::min_f64(dv * dv / dt, ACCEL_CAP_MPS2 * ACCEL_CAP_MPS2 * dt)
}

/// `pred`, the plain prediction over `dt`, or the one with the process noise [`accel_extra_q`]
/// asks for when the report's velocity shows a change; `None` if that prediction fails.
fn predict_for_velocity(
    f: &Filter,
    dt: f64,
    u: f64,
    vel: Option<VelMeas>,
    pred: HFilter,
    cfg: &TrackerConfig,
) -> Option<HFilter> {
    let extra_q = accel_extra_q(dt, vel, &pred, cfg.vel_gate_chi2);
    if extra_q == 0.0 {
        Some(pred)
    } else {
        h_predict_with(&f.h, dt, u, f.h_mode, extra_q)
    }
}

/// The position variance the gate tests against: the report's, widened by the manoeuvre allowance
/// (`a` m/s^2 over `dt` s) and by the report's own timing error (an ADS-B report's, which carries a velocity,
/// sigma times the speed, which moves it along the track). The widening is for the gate only, never the update.
fn gate_variance(r: &[f64; 3], a: f64, dt: f64, m: &Measurement, pred: &HFilter) -> [f64; 3] {
    let half = 0.5 * oa_math::max_f64(a, 0.0) * dt * dt;
    let sigma_t = if m.flags & M_HAS_VEL != 0 {
        crate::params::TIME_SIGMA_S
    } else {
        0.0
    };
    let along = sigma_t * oa_math::hypot(pred.m[0].x[2], pred.m[0].x[3]);
    [
        r[0] + half * half + along * along,
        r[1],
        r[2] + half * half + along * along,
    ]
}

/// After RESYNC_AFTER refused jumps a track takes no more radar plots and coasts to its drop; only
/// an ADS-B report (or no report at all) ends the run (OA-TRK-438). Counts the refusal.
fn radar_latched(f: &Filter, m: &Measurement, stats: &mut TrackerStats) -> bool {
    let latched = m.flags & M_RADAR_PLOT != 0 && f.rej_h >= RESYNC_AFTER;
    stats.jump_rejected += u64::from(latched);
    latched
}

/// Gives the trace what the update is about to test `m` against.
#[cfg(feature = "velocity-trace")]
#[allow(clippy::too_many_arguments)]
fn trace_tested(
    f: &Filter,
    m: &Measurement,
    dt: f64,
    u: f64,
    plain: &HFilter,
    used: &HFilter,
    vel: Option<VelMeas>,
    z: [f64; 2],
    r: &[f64; 3],
    cfg: &TrackerConfig,
) {
    let r_gate = gate_variance(r, cfg.gate_manoeuvre_mps2, dt, m, used);
    let turned = |deg: f64| {
        let (s, c) = oa_math::sin_cos(deg.to_radians());
        let v = vel.map(|(v, vr, lag)| ([c * v[0] + s * v[1], c * v[1] - s * v[0]], vr, lag));
        predict_for_velocity(f, dt, u, v, *plain, cfg).map_or(f64::NAN, |p| {
            let r = gate_variance(r, cfg.gate_manoeuvre_mps2, dt, m, &p);
            h_gate_d2(&p, &z, &r)
        })
    };
    let (s, c) = oa_math::sin_cos(((m.toa_ns / 1_000_000 % 360) as f64).to_radians());
    let moved = [100.0 * s, 100.0 * c];
    crate::velocity_trace::tested(
        m,
        &crate::velocity_trace::Tested {
            dt,
            plain,
            used,
            extra_q: accel_extra_q(dt, vel, plain, cfg.vel_gate_chi2),
            vel,
            d2_first: vel.map_or(f64::NAN, |(v, vr, lag)| h_vel_gate_d2(plain, &v, &vr, lag)),
            miss_m: pred_miss_m(used, z[0], z[1]),
            pos_gate_d2: h_gate_d2(used, &z, &r_gate),
            miss: [z[0] - plain.m[0].x[0], z[1] - plain.m[0].x[1]],
            gate_turned: [turned(40.0), turned(90.0)],
            gate_moved: h_gate_d2(used, &[z[0] + moved[0], z[1] + moved[1]], &r_gate),
            moved,
        },
    );
}

fn apply(
    f: &mut Filter,
    m: &Measurement,
    stats: &mut TrackerStats,
    gated: bool,
    cfg: &TrackerConfig,
) -> Applied {
    let dt = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    let t_before = f.t_ns;
    let frame = filter_frame(f);
    let u = dwell_decay(dt);
    let Some(pred) = hold::predicted(f, m, dt, u) else {
        stats.numerical_refused = stats.numerical_refused.saturating_add(1);
        return Applied::NumericalRefused;
    };
    let (zx, zy) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
    // One differential serves the position covariance, the velocity and its covariance. A plot
    // at the frame's antipode, past the chart, is a jump: counted as one.
    let Some(from_true) = try_frame_from_true(&frame, zx, zy) else {
        return reject_jump(f, m, stats, cfg);
    };
    // A velocity that has changed by more than the covariance allows asks for the process noise
    // that change needs: the step is predicted again with it, so the gate and the update both
    // test against the uncertainty the model now admits to.
    #[cfg(feature = "velocity-trace")]
    let plain = pred;
    let Some(pred) = predict_for_velocity(f, dt, u, vel_of(m, &from_true), pred, cfg) else {
        stats.numerical_refused = stats.numerical_refused.saturating_add(1);
        return Applied::NumericalRefused;
    };
    let r = pos_cov(m, &from_true);
    #[cfg(feature = "velocity-trace")]
    trace_tested(
        f,
        m,
        dt,
        u,
        &plain,
        &pred,
        vel_of(m, &from_true),
        [zx, zy],
        &r,
        cfg,
    );
    if gated {
        let nis = h_pos_nis(&pred, &[zx, zy], &r);
        let a = cfg.gate_manoeuvre_mps2;
        let r_gate = gate_variance(&r, a, dt, m, &pred);
        let gate = if f.h_mode == 0 {
            h_gate_d2(&pred, &[zx, zy], &r_gate)
        } else if a > 0.0 {
            h_pos_nis(&pred, &[zx, zy], &r_gate)
        } else {
            nis
        };
        if gate.is_nan() || gate > GATE_CHI2 {
            return reject_jump(f, m, stats, cfg);
        }
        // A fixed distance, not the covariance's: the gate widens with the gap, this does not.
        if cfg.confirm_moves && move_is_large(pred_miss_m(&pred, zx, zy), cfg.confirm_move_m) {
            return Applied::Large;
        }
        stats.nis_sum += nis;
        stats.nis_n += 1;
    }
    // One decision for both models: a velocity that no model explains is dropped, the position
    // is kept. The replay takes the same decision from the same state (the count is the first
    // application's).
    let mut vel = vel_of(m, &from_true);
    if let Some((v, vr, lag)) = vel {
        // The baseline modes keep one model; the second slot is not a prediction.
        let one = HFilter {
            m: [pred.m[0], pred.m[0]],
            mu: pred.mu,
        };
        let d2 = h_vel_gate_d2(if f.h_mode == 0 { &pred } else { &one }, &v, &vr, lag);
        #[cfg(feature = "velocity-trace")]
        crate::velocity_trace::gated(m, d2, d2.is_nan() || d2 > cfg.vel_gate_chi2);
        if d2.is_nan() || d2 > cfg.vel_gate_chi2 {
            vel = None;
            if gated {
                stats.velocity_gated += 1;
            }
        }
    }
    let mut h = h_step(&pred, &[zx, zy], &r, vel, f.h_mode, dt);
    // A speed no aircraft has, read from a displacement through a covariance that grew with a
    // coast, is replaced; a replay decides the same and the first application counts it.
    let fixed = repair_speed(&mut h, &pred, f, [zx, zy], &r, dt, cfg.max_speed_mps);
    stats.speed_implausible += u64::from(fixed && gated);
    // Re-centre on the filtered position.
    let (x, _) = h_combine(&h);
    let (px, py) = (
        x.first().copied().unwrap_or(0.0),
        x.get(1).copied().unwrap_or(0.0),
    );
    if !(px.is_finite() && py.is_finite() && x.iter().all(|v| v.is_finite())) {
        *f = filter_init(m, f.h_mode);
        f.reacq = 1;
        stats.resyncs += 1;
        return Applied::Resync;
    }
    let Some(fix) = unproject_fix(&frame, px, py) else {
        *f = filter_init(m, f.h_mode);
        f.reacq = 1;
        stats.resyncs += 1;
        return Applied::Resync;
    };
    let (la, lo) = (fix.lat_deg, fix.lon_deg);
    let (Some(lat_e7), Some(lon_e7)) = (to_e7(la), to_e7(lo)) else {
        *f = filter_init(m, f.h_mode);
        f.reacq = 1;
        stats.resyncs += 1;
        return Applied::Resync;
    };
    let frame2 = frame_at_fix(&fix, deg(lat_e7), deg(lon_e7));
    let (sx, sy) = project(&frame2, la, lo);
    let Some(d) = try_frame_change(&frame, px, py, &frame2, sx, sy) else {
        *f = filter_init(m, f.h_mode);
        f.reacq = 1;
        stats.resyncs += 1;
        return Applied::Resync;
    };
    h_change_frame(&mut h, [px, py], [sx, sy], &d);
    // Vertical: always advanced to the update time; updated when the report has an altitude.
    let mut v = f.v;
    let mut has_alt = f.has_alt;
    let mut rej_v = f.rej_v;
    if m.alt_ft != NONE_I32 && m.flags & M_ALT_GEOMETRIC != 0 {
        stats.alt_geometric_skipped += 1;
    }
    if has_alt != 0 {
        v = v_predict(&v, dt, u);
    }
    if has_baro_alt(m) {
        let var = alt_var(m);
        let evidence = rate_evidence(f, m);
        let rate_ok = matches!(
            evidence,
            BaroRateEvidence::NotRisky | BaroRateEvidence::Corroborated
        );
        // Read only when the channel exists: the first altitude starts it and advances no history.
        let mut accepted_alt = false;
        let rate = (m.vrate_fpm != NONE_I32 && rate_ok)
            .then(|| (f64::from(m.vrate_fpm) / 60.0, VRATE_VAR_FPS2));
        if has_alt == 0 {
            v = vertical_init(m);
            has_alt = 1;
            rej_v = 0;
        } else {
            let (y, s) = v_alt_innovation(&v, f64::from(m.alt_ft), var);
            if y.abs() > ALT_GATE_SIGMAS * oa_ieee::sqrt(s) {
                stats.alt_rejected += 1;
                rej_v = rej_v.saturating_add(1);
                if rej_v >= RESYNC_AFTER {
                    let restart_rate = if evidence == BaroRateEvidence::Contradicted {
                        altitude_derived_rate(f, m)
                    } else {
                        rate
                    };
                    v = v_init(f64::from(m.alt_ft), var, restart_rate);
                    accepted_alt = true;
                    rej_v = 0;
                }
            } else {
                accepted_alt = true;
                v = v_update(&v, Some((f64::from(m.alt_ft), var)), rate);
                rej_v = 0;
            }
            if accepted_alt {
                advance_baro_history(f, m, evidence);
            }
        }
    }
    f.h = h;
    f.v = v;
    f.t_ns = m.toa_ns;
    f.lat_e7 = lat_e7;
    f.lon_e7 = lon_e7;
    f.trig = frame_trig(&frame2);
    f.rej_h = 0;
    f.rej_c = 0;
    if m.toa_ns - t_before > cfg.reacquire_gap_ns {
        f.reacq = 1;
    }
    f.rej_v = rej_v;
    f.has_alt = has_alt;
    Applied::Yes
}

/// The track's state at `t_ns >= f.t_ns` as an output row (without address, kind and coast
/// flags): the filter predicted to that time, nothing stored. `None` if the predicted position
/// cannot be represented (past the projection's chart, or not a number): such a row has no
/// coordinate and is never given a zero one.
pub(crate) fn filter_output(f: &Filter, t_ns: i64) -> Option<OutRow> {
    filter_output_checked(f, t_ns).ok()
}

/// Forecast with a typed failure so a missing track cannot hide failed numerical work.
pub(crate) fn filter_output_checked(f: &Filter, t_ns: i64) -> Result<OutRow, PredictError> {
    let dt = filter_forecast_seconds(f, t_ns)?;
    let frame = filter_frame(f);
    let (h, vf) = if dt > 0.0 {
        let u = dwell_decay(dt);
        (
            h_predict(&f.h, dt, u, f.h_mode).ok_or(PredictError::Numerical)?,
            v_predict(&f.v, dt, u),
        )
    } else {
        (f.h, f.v)
    };
    let (x, p) = h_combine(&h);
    let xg = |i: usize| x.get(i).copied().unwrap_or(0.0);
    let pg = |i: usize, j: usize| p.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0);
    // A state past the chart has no position.
    let ((la, lo), jt) =
        unproject_with_frame_to_true(&frame, xg(0), xg(1)).ok_or(PredictError::Unrepresentable)?;
    let (lat_e7, lon_e7) = (
        to_e7(la).ok_or(PredictError::Unrepresentable)?,
        to_e7(lo).ok_or(PredictError::Unrepresentable)?,
    );
    // The state is in the plane of the frame; the output is in east and north at the point.
    let (ve, vn) = mat2_apply(&jt, (xg(2), xg(3)));
    let pc = mat2_congruence(&jt, &[pg(0, 0), pg(0, 1), pg(1, 1)]);
    let vc = mat2_congruence(&jt, &[pg(2, 2), pg(2, 3), pg(3, 3)]);
    let (xv, pv) = v_combine(&vf);
    let has_alt = f.has_alt != 0;
    Ok(OutRow {
        t_ns,
        addr: 0,
        ident: crate::types::NO_IDENT,
        ident_ns: crate::types::NO_IDENT_NS,
        ident_conflict: 0,
        lat_e7,
        lon_e7,
        vel_east_mps: ve as f32,
        vel_north_mps: vn as f32,
        pos_cov_m2: [pc[0] as f32, pc[1] as f32, pc[2] as f32],
        vel_cov_m2s2: [vc[0] as f32, vc[1] as f32, vc[2] as f32],
        // The model's turn rate is counter-clockwise; the output is the heading rate (clockwise
        // positive, as a pilot reads it).
        turn_rate_rps: -xg(4) as f32,
        // An absent altitude is NaN, never 0 ft: a consumer that forgets the flag gets a value
        // that cannot be mistaken for sea level (and that propagates through any arithmetic).
        alt_ft: if has_alt { xv[0] as f32 } else { f32::NAN },
        alt_var_ft2: if has_alt { pv[0] as f32 } else { f32::NAN },
        vrate_fpm: if has_alt {
            (xv[1] * 60.0) as f32
        } else {
            f32::NAN
        },
        // The mixture rate variance `pv[2]`, as `alt_var_ft2` is `pv[0]`: it includes the spread
        // between the level and climb models' rates.
        vrate_var_fps2: if has_alt { pv[2] as f32 } else { f32::NAN },
        mu_h: [h.mu[0] as f32, h.mu[1] as f32],
        mu_v: [vf.mu[0] as f32, vf.mu[1] as f32],
        flags: if has_alt { O_HAS_ALT } else { 0 },
    })
}

/// Forecast fields used by radar association. Position, position covariance, altitude and
/// altitude variance are bit-identical to [`filter_output_checked`]; velocity output, turn rate
/// and model-probability presentation fields are deliberately not computed because association
/// never reads them.
pub(crate) fn filter_association_output_checked(
    f: &Filter,
    t_ns: i64,
) -> Result<OutRow, PredictError> {
    let dt = filter_forecast_seconds(f, t_ns)?;
    let frame = filter_frame(f);
    let (position, vf) = if dt > 0.0 {
        let u = dwell_decay(dt);
        (
            h_predict_pos_moments(&f.h, dt, u, f.h_mode).ok_or(PredictError::Numerical)?,
            v_predict(&f.v, dt, u),
        )
    } else {
        (h_pos_moments(&f.h), f.v)
    };
    let ([east, north], position_covariance) = position;
    let ((la, lo), jt) =
        unproject_with_frame_to_true(&frame, east, north).ok_or(PredictError::Unrepresentable)?;
    let (lat_e7, lon_e7) = (
        to_e7(la).ok_or(PredictError::Unrepresentable)?,
        to_e7(lo).ok_or(PredictError::Unrepresentable)?,
    );
    let pc = mat2_congruence(&jt, &position_covariance);
    let (xv, pv) = v_combine(&vf);
    let has_alt = f.has_alt != 0;
    Ok(OutRow {
        t_ns,
        addr: 0,
        ident: crate::types::NO_IDENT,
        ident_ns: crate::types::NO_IDENT_NS,
        ident_conflict: 0,
        lat_e7,
        lon_e7,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        pos_cov_m2: [pc[0] as f32, pc[1] as f32, pc[2] as f32],
        vel_cov_m2s2: [0.0; 3],
        turn_rate_rps: 0.0,
        alt_ft: if has_alt { xv[0] as f32 } else { f32::NAN },
        alt_var_ft2: if has_alt { pv[0] as f32 } else { f32::NAN },
        vrate_fpm: 0.0,
        // The rate is not forecast here, so it is not claimed to be known.
        vrate_var_fps2: f32::NAN,
        mu_h: [0.0; 2],
        mu_v: [0.0; 2],
        flags: if has_alt { O_HAS_ALT } else { 0 },
    })
}

fn filter_forecast_seconds(f: &Filter, t_ns: i64) -> Result<f64, PredictError> {
    let elapsed = t_ns
        .checked_sub(f.t_ns)
        .ok_or(PredictError::Unrepresentable)?;
    Ok(i64::max(elapsed, 0) as f64 / NS_PER_S as f64)
}

/// Forecasts the output altitude and variance using the same vertical model and output
/// precision as the full forecast. A missing altitude supplies no rejection evidence.
pub(crate) fn filter_altitude_forecast(
    f: &Filter,
    t_ns: i64,
) -> Result<Option<(f32, f32)>, PredictError> {
    let dt = filter_forecast_seconds(f, t_ns)?;
    if f.has_alt == 0 {
        return Ok(None);
    }
    let vertical = if dt > 0.0 {
        v_predict(&f.v, dt, dwell_decay(dt))
    } else {
        f.v
    };
    let (state, covariance) = v_combine(&vertical);
    Ok(Some((state[0] as f32, covariance[0] as f32)))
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
    use crate::hfilter::HModel;
    use crate::types::NO_ADDR;
    use oa_geo::aeqd::Frame;

    // REQ: OA-REG-064
    #[test]
    fn a_stored_filter_leaves_out_only_the_repeated_covariances_and_gives_the_filter_back() {
        // 10,000 tracks hold two of these each: 160 bytes a time under the filter itself.
        assert_eq!(core::mem::size_of::<StoredFilter>(), 504);
        // Every entry of each covariance's upper triangle, and every scalar, is its own number.
        let mut n = 0.0;
        let mut next = || {
            n += 1.0;
            n
        };
        let mut model = || {
            let mut m = HModel {
                x: [next(), next(), next(), next(), next()],
                p: [[0.0; 5]; 5],
            };
            for i in 0..5 {
                for j in i..5 {
                    m.p[i][j] = next();
                    m.p[j][i] = m.p[i][j];
                }
            }
            m
        };
        let h = HFilter {
            m: [model(), model()],
            mu: [0.25, 0.75],
        };
        let mut v = v_init(31_000.0, 400.0, Some((12.0, 4.0)));
        v.mu = [0.125, 0.875];
        let f = Filter {
            h,
            v,
            t_ns: 1,
            lat_e7: 2,
            lon_e7: 3,
            trig: [0.6, 0.8],
            rej_t_ns: 4,
            rej_lat_e7: 5,
            rej_lon_e7: 6,
            rej_h: 7,
            rej_v: 8,
            has_alt: 9,
            last_baro_alt_ft: 10,
            last_baro_t_ns: 11,
            last_baro_quant_ft: 12,
            h_mode: 13,
            rej_c: 14,
            reacq: 15,
        };
        let stored = StoredFilter::new(&f);
        assert_eq!(stored.get(), f);
        assert_eq!(format!("{stored:?}"), format!("{f:?}"));
    }

    const A: f64 = 6_378_137.0;
    const E2: f64 = 0.006_694_379_990_141_316;

    /// WGS-84 prime-vertical and meridian radii at a latitude, degrees.
    fn radii_at(lat_deg: f64) -> (f64, f64) {
        let s = lat_deg.to_radians().sin();
        let w2 = 1.0 - E2 * s * s;
        (A / w2.sqrt(), A * (1.0 - E2) / (w2 * w2.sqrt()))
    }

    /// The map from plane displacement to true east-north metres at `(x, y)` by central
    /// differences of `unproject` over 1 cm, independent of the closed form.
    fn num_to_true(f: &Frame, x: f64, y: f64) -> [[f64; 2]; 2] {
        let h = 0.01;
        let mut j = [[0.0; 2]; 2];
        for (c, d) in [(1.0, 0.0), (0.0, 1.0)].iter().enumerate() {
            let (la1, lo1) = unproject(f, x + h * d.0, y + h * d.1).unwrap();
            let (la0, lo0) = unproject(f, x - h * d.0, y - h * d.1).unwrap();
            let mut dlon = lo1 - lo0;
            if dlon > 180.0 {
                dlon -= 360.0;
            } else if dlon < -180.0 {
                dlon += 360.0;
            }
            let mid = (la0 + la1) / 2.0;
            let (n, m) = radii_at(mid);
            j[0][c] = dlon.to_radians() * n * mid.to_radians().cos() / (2.0 * h);
            j[1][c] = (la1 - la0).to_radians() * m / (2.0 * h);
        }
        j
    }

    fn inv(j: &[[f64; 2]; 2]) -> [[f64; 2]; 2] {
        let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
        [
            [j[1][1] / det, -j[0][1] / det],
            [-j[1][0] / det, j[0][0] / det],
        ]
    }

    /// `j s j^T` for `s = [a, b, c]`.
    fn cong(j: &[[f64; 2]; 2], s: &[f64; 3]) -> [f64; 3] {
        let m = [[s[0], s[1]], [s[1], s[2]]];
        let mut jm = [[0.0; 2]; 2];
        for i in 0..2 {
            for k in 0..2 {
                jm[i][k] = j[i][0] * m[0][k] + j[i][1] * m[1][k];
            }
        }
        let e = |i: usize, k: usize| jm[i][0] * j[k][0] + jm[i][1] * j[k][1];
        [e(0, 0), e(0, 1), e(1, 1)]
    }

    /// A configuration with the velocity gate at `chi2`, no manoeuvre allowance (the default has
    /// one since OA-TRK-346; these tests pin the plain gate) and everything else the default.
    fn vg(chi2: f64) -> TrackerConfig {
        TrackerConfig {
            vel_gate_chi2: chi2,
            gate_manoeuvre_mps2: 0.0,
            ..crate::types::DEFAULT_CONFIG
        }
    }

    /// `cfg` without the speed rule: a plot too coarse to move the estimate is no displacement to
    /// read a speed from, and the recentring tests compare the plain update.
    fn no_speed_rule(cfg: TrackerConfig) -> TrackerConfig {
        TrackerConfig {
            max_speed_mps: f64::INFINITY,
            ..cfg
        }
    }

    fn meas(lat: f64, lon: f64, t_s: i64, pos_cov: [f32; 3]) -> Measurement {
        Measurement {
            toa_ns: t_s * NS_PER_S,
            pos_cov_m2: pos_cov,
            vel_cov_m2s2: [0.0; 3],
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            lat_e7: to_e7(lat).unwrap(),
            lon_e7: to_e7(lon).unwrap(),
            alt_ft: NONE_I32,
            vrate_fpm: NONE_I32,
            addr: NO_ADDR,
            alt_quant_ft: 0,
            sensor: 0,
            ident: crate::types::NO_IDENT,
            flags: 0,
            category: 0,
            vel_lag_s: 0.0,
        }
    }

    /// A two-model filter at rest (the models' velocities and variances set as given) whose
    /// positions are the origin, with position variance 100 m^2.
    fn rest_pair(vel: [f64; 2], var: f64) -> HFilter {
        let f = filter_init(&meas(42.0, -88.0, 0, [100.0, 0.0, 100.0]), 0);
        let mut h = f.h;
        for m in &mut h.m {
            m.x[2] = vel[0];
            m.x[3] = vel[1];
            m.p[2][2] = var;
            m.p[3][3] = var;
            m.p[2][3] = 0.0;
            m.p[3][2] = 0.0;
        }
        h
    }

    // REQ: OA-TRK-414, OA-TRK-416
    #[test]
    fn a_speed_over_the_bound_becomes_the_displacement_over_the_time_with_its_covariance() {
        // Derivation: both models carry the velocity (600, 0) m/s, speed 600. A displacement of
        // (3,000, 4,000) m over 10 s is (300, 400) m/s, speed 500. The velocity variance is the
        // report's position variance plus the prior's, over the time squared: with the report
        // covariance (25, 36) and the prior position variance (p0, p1) of the old filter,
        // ((25 + p0) / 100, (36 + p1) / 100). Bounded at 599.9 the rule acts, at exactly 600 it
        // does not (the test is `>`), and a NaN speed is left alone.
        let old = filter_init(&meas(42.0, -88.0, 0, [100.0, 0.0, 100.0]), 0);
        let (_, prior) = h_combine(&old.h);
        let r = [25.0, 0.0, 36.0];
        let go_z = |vel: [f64; 2], max: f64, dt: f64, z: [f64; 2]| {
            let pred = rest_pair([1.0, 2.0], 7.0);
            let mut h = rest_pair(vel, 1.0e6);
            let fixed = repair_speed(&mut h, &pred, &old, z, &r, dt, max);
            (fixed, h)
        };
        let go = |vel: [f64; 2], max: f64, dt: f64| go_z(vel, max, dt, [3000.0, 4000.0]);
        let (fixed, h) = go([600.0, 0.0], 599.9, 10.0);
        assert!(fixed);
        for m in &h.m {
            assert!((m.x[2] - 300.0).abs() < 1e-9 && (m.x[3] - 400.0).abs() < 1e-9);
            assert!((m.p[2][2] - (25.0 + prior[0][0]) / 100.0).abs() < 1e-9);
            assert!((m.p[3][3] - (36.0 + prior[1][1]) / 100.0).abs() < 1e-9);
            assert_eq!(
                (m.p[2][3], m.p[3][2], m.p[0][2], m.p[2][0], m.p[1][3]),
                (0.0, 0.0, 0.0, 0.0, 0.0)
            );
        }
        assert!(!go([600.0, 0.0], 600.0, 10.0).0);
        assert!(!go([f64::NAN, 0.0], 10.0, 10.0).0);
        // A step of 0.5 s is long enough to read a displacement from; one under it keeps the
        // predicted velocity (1, 2) and its predicted variance (7).
        let (fixed, h) = go_z([600.0, 0.0], 100.0, 0.5, [30.0, 40.0]);
        assert!(fixed);
        assert!((h.m[0].x[2] - 60.0).abs() < 1e-9 && (h.m[0].x[3] - 80.0).abs() < 1e-9);
        // A displacement over the bound is not believed: 5,000 m in 1 s is 5,000 m/s, so the
        // predicted velocity stays and its variance (7) grows by 5,000^2. Exactly at the bound
        // (displacement 500 m/s, bound 500) it is believed.
        let (fixed, h) = go([600.0, 0.0], 100.0, 1.0);
        assert!(fixed);
        for m in &h.m {
            assert_eq!((m.x[2], m.x[3]), (1.0, 2.0));
            assert!(
                (m.p[2][2] - (7.0 + 25.0e6)).abs() < 1e-3
                    && (m.p[3][3] - (7.0 + 25.0e6)).abs() < 1e-3
            );
        }
        let (fixed, h) = go([600.0, 0.0], 500.0, 10.0);
        assert!(fixed);
        assert!((h.m[0].x[2] - 300.0).abs() < 1e-9);
        let (fixed, h) = go_z([600.0, 0.0], 100.0, 0.499, [30.0, 40.0]);
        assert!(fixed);
        for m in &h.m {
            assert_eq!((m.x[2], m.x[3], m.p[2][2], m.p[3][3]), (1.0, 2.0, 7.0, 7.0));
        }
    }

    // REQ: OA-TRK-414, OA-TRK-416
    #[test]
    fn only_the_first_application_counts_a_repaired_speed_and_a_replay_does_not() {
        // Derivation: with the bound at 1 m/s a 1 km step in 10 s repairs the velocity either way;
        // `filter_apply` counts it once, `filter_replay` (the same decision again) counts nothing.
        let cfg = TrackerConfig {
            max_speed_mps: 1.0,
            confirm_moves: false,
            ..vg(f64::INFINITY)
        };
        let start = filter_init(&meas(42.0, -88.0, 0, [100.0, 0.0, 100.0]), 0);
        let far = meas(42.009, -88.0, 10, [100.0, 0.0, 100.0]);
        let (mut first, mut again) = (start, start);
        let (mut s1, mut s2) = (TrackerStats::default(), TrackerStats::default());
        filter_apply(&mut first, &far, &mut s1, &cfg);
        filter_replay(&mut again, &far, &mut s2, &cfg);
        assert_eq!((s1.speed_implausible, s2.speed_implausible), (1, 0));
        assert_eq!(first, again);
        let off = no_speed_rule(cfg);
        let mut plain = start;
        let mut s3 = TrackerStats::default();
        filter_apply(&mut plain, &far, &mut s3, &off);
        assert_eq!(s3.speed_implausible, 0);
        assert_ne!(plain, first);
    }

    // REQ: OA-TRK-330
    #[test]
    fn invalid_filter_covariance_refuses_an_update_without_changing_the_state() {
        let initial = meas(42.0, -88.0, 0, [100.0, 0.0, 100.0]);
        let mut f = filter_init(&initial, 0);
        for model in &mut f.h.m {
            model.p[2][2] = -1.0;
        }
        let before = f;
        let mut stats = TrackerStats::default();
        let next = meas(42.0, -88.0, 1, [100.0, 0.0, 100.0]);
        assert_eq!(
            filter_apply(&mut f, &next, &mut stats, &vg(f64::INFINITY)),
            Applied::NumericalRefused
        );
        assert_eq!(f, before);
        assert_eq!(stats.numerical_refused, 1);
        assert_eq!(stats.jump_rejected, 0);
        assert!(filter_output(&f, next.toa_ns).is_none());
    }

    // REQ: OA-TRK-332
    #[test]
    fn an_unrepresentable_forecast_interval_is_an_error_without_state_changes() {
        let mut f = filter_init(&meas(42.0, -88.0, 0, [100.0, 0.0, 100.0]), 0);
        f.t_ns = -1;
        let before = f;
        assert!(matches!(
            filter_output_checked(&f, i64::MAX),
            Err(PredictError::Unrepresentable)
        ));
        assert!(filter_output(&f, i64::MAX).is_none());
        assert_eq!(f, before);
    }

    #[test]
    fn association_forecast_matches_every_gate_input_of_the_full_row() {
        let moving = moving_track(42.0, 0.05, 2.0, [100.0, 2.0, 144.0], [4.0, 0.5, 9.0]);
        let mut altitude_measurement = meas(42.0, -88.0, 0, [81.0, -1.0, 121.0]);
        altitude_measurement.alt_ft = 20_000;
        altitude_measurement.alt_quant_ft = 25;
        let altitude = filter_init(&altitude_measurement, 0);
        for filter in [moving, altitude] {
            for at_ns in [
                filter.t_ns,
                filter.t_ns + NS_PER_S,
                filter.t_ns + 6 * NS_PER_S,
            ] {
                let full = filter_output_checked(&filter, at_ns).unwrap();
                let association = filter_association_output_checked(&filter, at_ns).unwrap();
                assert_eq!(association.t_ns, full.t_ns);
                assert_eq!(
                    (association.lat_e7, association.lon_e7),
                    (full.lat_e7, full.lon_e7)
                );
                assert_eq!(
                    association.pos_cov_m2.map(f32::to_bits),
                    full.pos_cov_m2.map(f32::to_bits)
                );
                assert_eq!(association.alt_ft.to_bits(), full.alt_ft.to_bits());
                assert_eq!(
                    association.alt_var_ft2.to_bits(),
                    full.alt_var_ft2.to_bits()
                );
                assert_eq!(association.flags & O_HAS_ALT, full.flags & O_HAS_ALT);
            }
        }
    }

    /// A track at `(lat, 0)` with the true velocity that takes it to `(lat, lon_t)` in `dt` s
    /// along its frame's straight line, with the given position and velocity covariances.
    fn moving_track(lat: f64, lon_t: f64, dt: f64, pc: [f32; 3], vc: [f32; 3]) -> Filter {
        let frame = frame_new(lat, 0.0);
        let (zx, zy) = project(&frame, lat, lon_t);
        let (n, m) = radii_at(lat);
        let mut m0 = meas(lat, 0.0, 0, pc);
        m0.flags = M_HAS_VEL;
        m0.vel_east_mps = (zx / dt * n / r_of(lat)) as f32;
        m0.vel_north_mps = (zy / dt * m / r_of(lat)) as f32;
        m0.vel_cov_m2s2 = vc;
        filter_init(&m0, 0)
    }

    /// The frame's sphere radius at a latitude (the Gaussian mean radius of curvature).
    fn r_of(lat_deg: f64) -> f64 {
        let (n, m) = radii_at(lat_deg);
        (n * m).sqrt()
    }

    // REQ: OA-TRK-260
    #[test]
    fn the_gate_uses_the_plot_covariance_in_the_frame_of_the_projection() {
        for (lat, lon_t) in [(89.99, 90.0), (89.99, 45.0), (-89.99, 90.0), (45.0, 0.05)] {
            let dt = 2.0;
            let f0 = moving_track(lat, lon_t, dt, [1.0, 0.0, 1.0], [1e-4, 0.0, 1e-4]);
            let frame = frame_new(lat, 0.0);
            let pred = h_predict(&f0.h, dt, dwell_decay(dt), 0).expect("valid prediction");
            let (pp, _) = h_pos_moments(&pred);
            // 30 m along the target's own east, at the predicted position.
            let u = inv(&num_to_true(&frame, pp[0], pp[1]));
            let (la, lo) =
                unproject(&frame, pp[0] + 30.0 * u[0][0], pp[1] + 30.0 * u[1][0]).unwrap();
            let m = meas(la, lo, 2, [10000.0, 0.0, 1.0]);
            let (zx, zy) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
            let jz = inv(&num_to_true(&frame, zx, zy));
            let r = cong(&jz, &[10000.0, 0.0, 1.0]);
            let want = h_pos_nis(&pred, &[zx, zy], &r);
            let mut f = f0;
            let mut stats = TrackerStats::default();
            let got = filter_apply(&mut f, &m, &mut stats, &vg(f64::INFINITY));
            assert_eq!(got, Applied::Yes, "{lat} {lon_t}: nis {want}");
            assert!(
                (stats.nis_sum - want).abs() < 2e-3 * want.max(1.0),
                "{lat} {lon_t}: {} vs {want}",
                stats.nis_sum
            );
        }
    }

    // REQ: OA-TRK-261
    #[test]
    fn a_known_ellipse_is_the_same_ellipse_after_recentring() {
        for (lat, lon_t) in [
            (89.99, 90.0),
            (89.99, 45.0),
            (-89.99, 90.0),
            (89.9, 90.0),
            (45.0, 0.05),
        ] {
            let dt = 2.0;
            let f0 = moving_track(lat, lon_t, dt, [10000.0, 0.0, 1.0], [4.0, 0.0, 0.25]);
            let frame = frame_new(lat, 0.0);
            let pred = h_predict(&f0.h, dt, dwell_decay(dt), 0).expect("valid prediction");
            let (x, p) = h_combine(&pred);
            // The same physical ellipse in the target's own east-north axes.
            let jt = num_to_true(&frame, x[0], x[1]);
            let want_pos = cong(&jt, &[p[0][0], p[0][1], p[1][1]]);
            let want_vel = cong(&jt, &[p[2][2], p[2][3], p[3][3]]);
            let want_v = (
                jt[0][0] * x[2] + jt[0][1] * x[3],
                jt[1][0] * x[2] + jt[1][1] * x[3],
            );
            // A plot too coarse to move the estimate recentres the frame on it.
            let (la, lo) = unproject(&frame, x[0], x[1]).unwrap();
            let m = meas(la, lo, 2, [1.0e10, 0.0, 1.0e10]);
            let mut f = f0;
            let mut stats = TrackerStats::default();
            assert_eq!(
                filter_apply(&mut f, &m, &mut stats, &no_speed_rule(vg(f64::INFINITY))),
                Applied::Yes
            );
            assert!(f.lon_e7 != f0.lon_e7 || f.lat_e7 != f0.lat_e7);
            let o = filter_output(&f, 2 * NS_PER_S).unwrap();
            let rel = |a: &[f64; 3], b: [f32; 3]| {
                let scale = a[0].abs().max(a[2].abs());
                (0..3)
                    .map(|i| (a[i] - f64::from(b[i])).abs() / scale)
                    .fold(0.0, f64::max)
            };
            assert!(
                rel(&want_pos, o.pos_cov_m2) < 3e-3,
                "{lat} {lon_t}: pos {want_pos:?} vs {:?}",
                o.pos_cov_m2
            );
            assert!(
                rel(&want_vel, o.vel_cov_m2s2) < 3e-3,
                "{lat} {lon_t}: vel {want_vel:?} vs {:?}",
                o.vel_cov_m2s2
            );
            let sp = want_v.0.hypot(want_v.1);
            assert!(
                (want_v.0 - f64::from(o.vel_east_mps)).abs() < 3e-3 * sp
                    && (want_v.1 - f64::from(o.vel_north_mps)).abs() < 3e-3 * sp,
                "{lat} {lon_t}: v {want_v:?} vs {} {}",
                o.vel_east_mps,
                o.vel_north_mps
            );
        }
    }

    // REQ: OA-TRK-263
    #[test]
    fn a_new_track_returns_its_covariance_and_velocity_in_east_and_north() {
        for lat in [45.0, 41.9, 89.9999, -89.99, 89.99] {
            let mut m = meas(lat, 20.0, 0, [10000.0, 30.0, 1.0]);
            m.flags = M_HAS_VEL;
            m.vel_east_mps = 100.0;
            m.vel_north_mps = -40.0;
            m.vel_cov_m2s2 = [4.0, 0.5, 0.25];
            let f = filter_init(&m, 0);
            let o = filter_output(&f, 0).unwrap();
            for (a, b) in o.pos_cov_m2.iter().zip([10000.0, 30.0, 1.0]) {
                assert!(
                    (f64::from(*a) - b).abs() < 1e-4 * 10000.0,
                    "{lat}: {:?}",
                    o.pos_cov_m2
                );
            }
            for (a, b) in o.vel_cov_m2s2.iter().zip([4.0, 0.5, 0.25]) {
                assert!(
                    (f64::from(*a) - b).abs() < 1e-4 * 4.0,
                    "{lat}: {:?}",
                    o.vel_cov_m2s2
                );
            }
            assert!(
                (o.vel_east_mps - 100.0).abs() < 1e-3 && (o.vel_north_mps + 40.0).abs() < 1e-3,
                "{lat}: {} {}",
                o.vel_east_mps,
                o.vel_north_mps
            );
        }
    }

    // REQ: OA-TRK-295
    #[test]
    fn the_carried_sines_follow_the_origin_through_many_updates() {
        let (lat, lon) = (41.9, -88.3);
        let mut f = filter_init(&meas(lat, lon, 0, [100.0, 0.0, 100.0]), 0);
        let mut stats = TrackerStats::default();
        let mut worst = 0.0f64;
        for k in 1..3000i64 {
            // A track turning through a circle of 4 km, one fix a second.
            let a = 0.01 * k as f64;
            let m = meas(
                lat + 0.036 * a.sin(),
                lon + 0.05 * (1.0 - a.cos()),
                k,
                [100.0, 0.0, 100.0],
            );
            filter_apply(&mut f, &m, &mut stats, &vg(f64::INFINITY));
            let (sa, ca) = oa_math::sin_cos(deg(f.lat_e7).to_radians());
            for (g, w) in f.trig.iter().zip([sa, ca]) {
                worst = worst.max((g - w).abs());
            }
        }
        assert!(stats.nis_n > 2500, "{stats:?}");
        assert!(worst < 1.0e-13, "{worst}");
        // The frame rebuilt from them is the frame of the origin.
        let (a, b) = (filter_frame(&f), frame_new(deg(f.lat_e7), deg(f.lon_e7)));
        let (pa, pb) = (project(&a, lat, lon), project(&b, lat, lon));
        assert!((pa.0 - pb.0).abs() < 1e-6 && (pa.1 - pb.1).abs() < 1e-6);
    }

    // REQ: OA-TRK-313
    #[test]
    fn a_plot_at_the_antipode_of_the_frame_is_a_counted_jump_and_never_a_nan_state() {
        let m0 = meas(0.0, 0.0, 0, [100.0, 0.0, 100.0]);
        let f0 = filter_init(&m0, 0);
        // The frame's antipode is past the chart's margin: no differential there.
        let far = meas(0.0, 180.0, 1, [100.0, 0.0, 100.0]);
        let mut f = f0;
        let mut stats = TrackerStats::default();
        assert_eq!(
            filter_apply(&mut f, &far, &mut stats, &vg(f64::INFINITY)),
            Applied::Rejected
        );
        assert_eq!((stats.jump_rejected, stats.resyncs), (1, 0));
        assert_eq!(
            (f.h, f.t_ns, f.rej_h),
            (f0.h, f0.t_ns, 1),
            "only the rejection count moved"
        );
        let o = filter_output(&f, NS_PER_S).unwrap();
        assert!(o.vel_east_mps.is_finite() && o.pos_cov_m2.iter().all(|v| v.is_finite()));
    }

    // REQ: OA-TRK-312
    #[test]
    fn a_coordinate_that_is_not_a_number_or_does_not_fit_is_refused() {
        assert_eq!(to_e7(41.9), Some(419_000_000));
        assert_eq!(to_e7(-180.0), Some(-1_800_000_000));
        assert_eq!(to_e7(0.5e-7), Some(1));
        assert_eq!(to_e7(-0.5e-7), Some(-1));
        for d in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            215.0,
            -215.0,
            1e300,
        ] {
            assert_eq!(to_e7(d), None, "{d}");
        }
    }

    /// A track moving east at 100 m/s and its next report one second later at the matching
    /// position, carrying the east velocity `ve`.
    fn gate_case(ve: f32) -> (Filter, Measurement) {
        let (lat, lon) = (41.9, -88.3);
        let mut m0 = meas(lat, lon, 0, [25.0, 0.0, 25.0]);
        m0.flags = M_HAS_VEL;
        m0.vel_east_mps = 100.0;
        m0.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        let f = filter_init(&m0, 0);
        let frame = frame_new(lat, lon);
        let (la, lo) = unproject(&frame, 100.0, 0.0).unwrap();
        let mut m1 = meas(la, lo, 1, [25.0, 0.0, 25.0]);
        m1.flags = M_HAS_VEL;
        m1.vel_east_mps = ve;
        m1.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        (f, m1)
    }

    // REQ: OA-TRK-340
    #[test]
    fn a_velocity_far_off_the_track_is_dropped_and_the_position_kept() {
        let chi2 = crate::params::VEL_GATE_CHI2_STRICT;
        let (f0, m1) = gate_case(160.0);
        let mut f = f0;
        let mut stats = TrackerStats::default();
        assert_eq!(
            filter_apply(&mut f, &m1, &mut stats, &vg(chi2)),
            Applied::Yes
        );
        assert_eq!((stats.velocity_gated, stats.jump_rejected), (1, 0));
        assert_eq!(stats.nis_n, 1, "the position was applied");
        assert_eq!(f.t_ns, NS_PER_S);
        let o = filter_output(&f, NS_PER_S).unwrap();
        assert!(
            (o.vel_east_mps - 100.0).abs() < 5.0,
            "velocity stays near its prior: {}",
            o.vel_east_mps
        );
        // Without the gate the same report drags the velocity far off.
        let mut g = f0;
        let mut st2 = TrackerStats::default();
        filter_apply(&mut g, &m1, &mut st2, &vg(f64::INFINITY));
        assert_eq!(st2.velocity_gated, 0);
        let og = filter_output(&g, NS_PER_S).unwrap();
        assert!(og.vel_east_mps > 130.0, "{}", og.vel_east_mps);
        // The replay of the same report from the same state takes the same decision, without
        // counting it again.
        let mut r = f0;
        let mut st3 = TrackerStats::default();
        assert_eq!(
            filter_replay(&mut r, &m1, &mut st3, &vg(chi2)),
            Applied::Yes
        );
        assert_eq!((r, st3.velocity_gated), (f, 0));
        // A velocity that is not a number is dropped too.
        let (f1, mut m2) = gate_case(100.0);
        m2.vel_east_mps = f32::NAN;
        let mut h = f1;
        let mut st4 = TrackerStats::default();
        assert_eq!(filter_apply(&mut h, &m2, &mut st4, &vg(chi2)), Applied::Yes);
        assert_eq!(st4.velocity_gated, 1);
        assert!(filter_output(&h, NS_PER_S)
            .unwrap()
            .vel_east_mps
            .is_finite());
    }

    // REQ: OA-TRK-340
    #[test]
    fn a_consistent_velocity_is_not_gated() {
        let chi2 = crate::params::VEL_GATE_CHI2_STRICT;
        let (f0, m1) = gate_case(100.5);
        let mut f = f0;
        let mut stats = TrackerStats::default();
        assert_eq!(
            filter_apply(&mut f, &m1, &mut stats, &vg(chi2)),
            Applied::Yes
        );
        assert_eq!(stats.velocity_gated, 0);
        // The gate changes nothing for a velocity it passes.
        let mut g = f0;
        filter_apply(
            &mut g,
            &m1,
            &mut TrackerStats::default(),
            &vg(f64::INFINITY),
        );
        assert_eq!(f, g);
    }

    // REQ: OA-TRK-340
    #[test]
    fn the_sixty_metre_per_second_case_is_far_beyond_a_gross_outlier_gate() {
        let (f0, m1) = gate_case(160.0);
        let frame = filter_frame(&f0);
        let pred = h_predict(&f0.h, 1.0, dwell_decay(1.0), 0).expect("valid prediction");
        let (zx, zy) = project(&frame, deg(m1.lat_e7), deg(m1.lon_e7));
        let from_true = try_frame_from_true(&frame, zx, zy).expect("differential");
        let (v, vr, lag) = vel_of(&m1, &from_true).expect("velocity");
        let d2 = h_vel_gate_d2(&pred, &v, &vr, lag);
        println!("velocity gate d2 of the +60 m/s case: {d2}");
        assert!(d2 > 400.0, "{d2}");
        let mut f = f0;
        let mut stats = TrackerStats::default();
        assert_eq!(
            filter_apply(&mut f, &m1, &mut stats, &vg(400.0)),
            Applied::Yes
        );
        assert_eq!(stats.velocity_gated, 1);
    }

    /// A track known to be at rest at the point.
    fn still_track(lat: f64, lon: f64) -> Filter {
        let mut m0 = meas(lat, lon, 0, [25.0, 0.0, 25.0]);
        m0.flags = M_HAS_VEL;
        m0.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        filter_init(&m0, 0)
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_manoeuvre_allowance_widens_the_gate_and_not_the_update() {
        // A stationary track and a report 150 m off 12 s later: refused without the allowance,
        // accepted with it, and then updated exactly as the plain gate would have updated it.
        let (lat, lon) = (41.9, -88.3);
        let f0 = still_track(lat, lon);
        let (la, lo) = unproject(&frame_new(lat, lon), 150.0, 0.0).unwrap();
        let m = meas(la, lo, 12, [25.0, 0.0, 25.0]);
        let plain = vg(f64::INFINITY);
        let wide = TrackerConfig {
            gate_manoeuvre_mps2: 3.0,
            ..plain
        };
        let mut f = f0;
        let mut st = TrackerStats::default();
        assert_eq!(filter_apply(&mut f, &m, &mut st, &plain), Applied::Rejected);
        let mut g = f0;
        assert_eq!(
            filter_apply(&mut g, &m, &mut TrackerStats::default(), &wide),
            Applied::Yes
        );
        // Bypass the gate (a huge limit through the replay path) to get the plain update.
        let mut h = f0;
        filter_replay(&mut h, &m, &mut TrackerStats::default(), &plain);
        assert_eq!(g, h);
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_timing_term_widens_the_gate_of_a_report_with_a_velocity_and_not_the_update() {
        // A track flying east at 200 m/s and a report 1 s later that is 60 m ahead of the straight
        // line: a time error of 0.3 s at that speed. Refused when the report has no velocity (a
        // radar plot), accepted when it has one (ADS-B: sigma 0.073 s is 14.6 m, 213 m^2 of gate
        // variance) and updated exactly as the plain gate would have updated it; 100 m ahead is
        // beyond what the term allows.
        let (lat, lon) = (41.9, -88.3);
        let mut m0 = meas(lat, lon, 0, [25.0, 0.0, 25.0]);
        m0.flags = M_HAS_VEL;
        m0.vel_east_mps = 200.0;
        m0.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        let f0 = filter_init(&m0, 0);
        let at = |ahead_m: f64, flags: u8| {
            let (la, lo) = unproject(&frame_new(lat, lon), 200.0 + ahead_m, 0.0).unwrap();
            let mut m = meas(la, lo, 1, [25.0, 0.0, 25.0]);
            m.flags = flags;
            m.vel_east_mps = 200.0;
            m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
            m
        };
        let plain = vg(f64::INFINITY);
        let apply_to = |m: &Measurement| {
            let mut f = f0;
            let r = filter_apply(&mut f, m, &mut TrackerStats::default(), &plain);
            (r, f)
        };
        assert_eq!(apply_to(&at(60.0, 0)).0, Applied::Rejected);
        assert_eq!(apply_to(&at(60.0, M_HAS_VEL)).0, Applied::Yes);
        assert_eq!(apply_to(&at(100.0, M_HAS_VEL)).0, Applied::Rejected);
        let mut h = f0;
        filter_replay(
            &mut h,
            &at(60.0, M_HAS_VEL),
            &mut TrackerStats::default(),
            &plain,
        );
        assert_eq!(apply_to(&at(60.0, M_HAS_VEL)).1, h);
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_gate_variance_adds_the_manoeuvre_and_timing_terms_exactly() {
        // 3 m/s^2 over 4 s is 24 m (576 m^2); 0.073 s at 5 m/s (a 3-4-5 velocity) is 0.365 m.
        let mut h = still_track(41.9, -88.3).h;
        h.m[0].x[2] = 3.0;
        h.m[0].x[3] = 4.0;
        let r = [10.0, 1.0, 20.0];
        let along2 = (crate::params::TIME_SIGMA_S * 5.0) * (crate::params::TIME_SIGMA_S * 5.0);
        let with = |flags: u8, a: f64| {
            let mut m = meas(41.9, -88.3, 0, [0.0; 3]);
            m.flags = flags;
            gate_variance(&r, a, 4.0, &m, &h)
        };
        let close = |got: [f64; 3], want: [f64; 3]| {
            assert!(
                got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-9),
                "{got:?} {want:?}"
            );
        };
        close(with(0, 0.0), r);
        close(with(0, 3.0), [586.0, 1.0, 596.0]);
        close(with(M_HAS_VEL, 0.0), [10.0 + along2, 1.0, 20.0 + along2]);
        close(with(M_HAS_VEL, 3.0), [586.0 + along2, 1.0, 596.0 + along2]);
        // A negative allowance is none.
        close(with(0, -3.0), r);
    }

    // Kills mutations: the plausibility of a report after the last applied position is judged from
    // the report before it, from the wrong time, or against the wrong bound (200 m of slack, then
    // 800 kt, the ceiling of a transport with no ground speed, over the time since the track's last
    // applied report).
    // REQ: OA-TRK-342
    #[test]
    fn a_report_is_plausible_after_the_last_applied_position_by_distance_and_time_since_it() {
        let (lat, lon) = (41.9, -88.3);
        let f0 = still_track(lat, lon);
        let frame = frame_new(lat, lon);
        let at = |x: f64, t: i64| {
            let (la, lo) = unproject(&frame, x, 0.0).unwrap();
            let mut m = meas(la, lo, t, [25.0, 0.0, 25.0]);
            m.category = 0xa3;
            m
        };
        // 800 kt for 10 s is 4,115.55 m, and the slack 200 m.
        assert!(filter_plausible_after_last(&f0, &at(4_300.0, 10)));
        assert!(!filter_plausible_after_last(&f0, &at(4_330.0, 10)));
        // The same distance after half the time is not, after twice the time is.
        assert!(!filter_plausible_after_last(&f0, &at(4_300.0, 5)));
        assert!(filter_plausible_after_last(&f0, &at(4_300.0, 20)));
        // Within the slack at any time, and not before the last applied report.
        assert!(filter_plausible_after_last(&f0, &at(190.0, 0)));
        assert!(!filter_plausible_after_last(&f0, &at(210.0, 0)));
        assert!(!filter_plausible_after_last(&f0, &at(210.0, -5)));
        // Judged from the track's last applied report, not the run of refusals before the report.
        let mut run = f0;
        run.rej_c = 3;
        run.rej_t_ns = 9 * NS_PER_S;
        (run.rej_lat_e7, run.rej_lon_e7) = (at(4_300.0, 9).lat_e7, at(4_300.0, 9).lon_e7);
        assert!(!filter_plausible_after_last(&run, &at(4_330.0, 10)));
    }

    /// The straight and turn models' prediction from a track at rest, whose velocity variance is
    /// 1 m^2/s^2, over `dt` s, and the extra density a report of velocity `v` (variance 1) asks of it.
    fn accel_case(v: [f64; 2], dt: f64) -> (HFilter, f64) {
        let h = still_track(41.9, -88.3).h;
        let pred = h_predict(&h, dt, dwell_decay(dt), 0).expect("valid prediction");
        let q = accel_extra_q(dt, Some((v, [1.0, 0.0, 1.0], 0.0)), &pred, f64::INFINITY);
        (pred, q)
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_extra_process_noise_is_the_implied_acceleration_squared_times_the_gap_and_stops_at_the_cap(
    ) {
        use crate::params::{ACCEL_CAP_MPS2, ACCEL_MAX_GAP_S, ACCEL_NIS_CHI2};
        assert_eq!(ACCEL_CAP_MPS2, 22.5);
        assert_eq!(ACCEL_MAX_GAP_S, 3.0);
        // 99 % point of two degrees of freedom: exp(-9.21 / 2) = 0.01.
        assert!((oa_math::exp(-0.5 * ACCEL_NIS_CHI2) - 0.01).abs() < 1e-12);
        // 10 m/s east in 2 s is 5 m/s^2: q = 25 * 2.
        assert_eq!(accel_case([10.0, 0.0], 2.0).1, 50.0);
        assert_eq!(accel_case([0.0, 10.0], 2.0).1, 50.0);
        // The components combine: (6, 8) is 10 m/s.
        assert_eq!(accel_case([6.0, 8.0], 2.0).1, 50.0);
        assert_eq!(accel_case([-6.0, -8.0], 2.0).1, 50.0);
        // At the cap (45 m/s in 2 s is 22.5 m/s^2) and above it, held to it.
        assert_eq!(accel_case([45.0, 0.0], 2.0).1, 22.5 * 22.5 * 2.0);
        assert_eq!(accel_case([44.0, 0.0], 2.0).1, 22.0 * 22.0 * 2.0);
        assert_eq!(accel_case([46.0, 0.0], 2.0).1, 22.5 * 22.5 * 2.0);
        assert_eq!(accel_case([1.0e9, 1.0e9], 2.0).1, 22.5 * 22.5 * 2.0);
        assert_eq!(accel_case([1.0e9, 0.0], 1.0).1, 22.5 * 22.5);
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_extra_process_noise_needs_a_velocity_change_over_the_99_percent_point_and_a_gap_to_3_s()
    {
        use crate::params::{ACCEL_MAX_GAP_S, ACCEL_NIS_CHI2};
        // The velocity at which the normalised squared distance is the point: found by bisection
        // on the gate's own distance, so the edge is the edge of the code and not of a formula.
        let h = still_track(41.9, -88.3).h;
        let pred = h_predict(&h, 2.0, dwell_decay(2.0), 0).expect("valid prediction");
        let d2 = |v: f64| h_vel_gate_d2(&pred, &[v, 0.0], &[1.0, 0.0, 1.0], 0.0);
        let (mut lo, mut hi) = (0.0_f64, 100.0_f64);
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if d2(mid) > ACCEL_NIS_CHI2 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let at = |v: f64| {
            accel_extra_q(
                2.0,
                Some(([v, 0.0], [1.0, 0.0, 1.0], 0.0)),
                &pred,
                f64::INFINITY,
            )
        };
        assert_eq!(at(lo), 0.0);
        assert!(at(hi) > 0.0);
        assert_eq!(at(lo * 0.999), 0.0);
        assert!(at(hi * 1.001) > 0.0);
        // A change that is a fifth of the covariance's own spread learns nothing, a large one does.
        assert_eq!(at(1.0), 0.0);
        assert_eq!(at(0.0), 0.0);
        // The gap: counted up to 3 s, not past it, never at 0 or not a number.
        for (dt, learns) in [
            (0.5, true),
            (3.0, true),
            (ACCEL_MAX_GAP_S, true),
            (3.001, false),
            (10.0, false),
            (40.0, false),
            (0.0, false),
            (f64::NAN, false),
            (-1.0, false),
        ] {
            let pred = h_predict(&h, 2.0, dwell_decay(2.0), 0).expect("valid prediction");
            let q = accel_extra_q(
                dt,
                Some(([1.0e3, 0.0], [1.0, 0.0, 1.0], 0.0)),
                &pred,
                f64::INFINITY,
            );
            assert_eq!(q > 0.0, learns, "gap {dt}");
        }
        // A velocity the velocity gate drops earns nothing: the gate's own distance, at the edge.
        let big = hi * 1.5;
        let nis_big = d2(big);
        assert!(nis_big > ACCEL_NIS_CHI2);
        let q_at =
            |gate: f64| accel_extra_q(2.0, Some(([big, 0.0], [1.0, 0.0, 1.0], 0.0)), &pred, gate);
        assert!(q_at(nis_big) > 0.0);
        assert_eq!(q_at(nis_big * (1.0 - 1e-9)), 0.0);
        assert!(q_at(f64::INFINITY) > 0.0);
        // No velocity on the report, or one that is not a number or not finite: nothing.
        assert_eq!(accel_extra_q(2.0, None, &pred, f64::INFINITY), 0.0);
        let bad =
            |v: [f64; 2]| accel_extra_q(2.0, Some((v, [1.0, 0.0, 1.0], 0.0)), &pred, f64::INFINITY);
        assert_eq!(bad([f64::NAN, 0.0]), 0.0);
        assert_eq!(bad([0.0, f64::NAN]), 0.0);
        assert_eq!(bad([f64::INFINITY, 0.0]), 0.0);
        assert_eq!(bad([0.0, f64::NEG_INFINITY]), 0.0);
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_velocity_change_is_measured_from_the_straight_models_predicted_velocity() {
        // The straight model predicts (3, 4) m/s; (9, 12) is 6 east and 8 north off it, 10 m/s,
        // 5 m/s^2 over 2 s, and (3, 4) itself is no change.
        let mut h = still_track(41.9, -88.3).h;
        h.m[0].x[2] = 3.0;
        h.m[0].x[3] = 4.0;
        h.m[1].x[2] = 3.0;
        h.m[1].x[3] = 4.0;
        let pred = h_predict(&h, 2.0, dwell_decay(2.0), 0).expect("valid prediction");
        let q =
            |v: [f64; 2]| accel_extra_q(2.0, Some((v, [1.0, 0.0, 1.0], 0.0)), &pred, f64::INFINITY);
        assert_eq!(q([3.0, 4.0]), 0.0);
        assert_eq!(q([9.0, 12.0]), 50.0);
        assert_eq!(q([-3.0, -4.0]), 50.0);
        assert_eq!(q([9.0, -4.0]), 50.0);
        assert_eq!(q([-3.0, 12.0]), 50.0);
        // 7 m/s east of it: 3.5 m/s^2 over 2 s, q = 12.25 * 2.
        assert_eq!(q([10.0, 4.0]), 24.5);
        assert_eq!(q([3.0, 11.0]), 24.5);
    }

    // REQ: OA-TRK-341
    #[test]
    fn the_prediction_for_a_report_is_the_plain_one_or_the_one_with_its_extra_process_noise() {
        let f = still_track(41.9, -88.3);
        let u = dwell_decay(2.0);
        let plain = h_predict(&f.h, 2.0, u, 0).expect("valid prediction");
        let cfg = vg(f64::INFINITY);
        let of = |v: Option<([f64; 2], [f64; 3], f64)>| {
            predict_for_velocity(&f, 2.0, u, v, plain, &cfg).expect("valid prediction")
        };
        // No change in velocity, or none given: the plain prediction, bit for bit.
        assert_eq!(of(None), plain);
        assert_eq!(of(Some(([0.0, 0.0], [1.0, 0.0, 1.0], 0.0))), plain);
        // 10 m/s east in 2 s (q = 50): the prediction with that density, and a wider one.
        let wide = h_predict_with(&f.h, 2.0, u, 0, 50.0).expect("valid prediction");
        let got = of(Some(([10.0, 0.0], [1.0, 0.0, 1.0], 0.0)));
        assert_eq!(got, wide);
        assert!(got.m[0].p[0][0] > plain.m[0].p[0][0] && got.m[1].p[2][2] > plain.m[1].p[2][2]);
        // The velocity gate of the configuration is the one the extra noise honours.
        let strict = vg(1.0);
        let dropped = predict_for_velocity(
            &f,
            2.0,
            u,
            Some(([10.0, 0.0], [1.0, 0.0, 1.0], 0.0)),
            plain,
            &strict,
        )
        .expect("valid prediction");
        assert_eq!(dropped, plain);
    }

    // REQ: OA-TRK-341
    #[test]
    fn a_forged_velocity_widens_the_covariance_by_no_more_than_the_cap_allows_and_not_past_3_s() {
        // The widest it can make the position variance of either model over the gap is the cap's
        // q dt^3 / 3 = a^2 dt^4 / 3 (the density the cap allows is a^2 dt): exact at 1 and 3 s,
        // none at 10 and 40.
        let h = still_track(41.9, -88.3).h;
        for (dt, extra) in [(1.0, true), (3.0, true), (10.0, false), (40.0, false)] {
            let plain = h_predict(&h, dt, dwell_decay(dt), 0).expect("valid prediction");
            let q = accel_extra_q(
                dt,
                Some(([1.0e4, -1.0e4], [1.0, 0.0, 1.0], 0.0)),
                &plain,
                f64::INFINITY,
            );
            let wide = h_predict_with(&h, dt, dwell_decay(dt), 0, q).expect("valid prediction");
            let bound = 22.5 * 22.5 * dt * dt * dt * dt / 3.0;
            for j in 0..2 {
                let grew = wide.m[j].p[0][0] - plain.m[j].p[0][0];
                if extra {
                    assert!(
                        (grew - bound).abs() <= 1e-9 * bound,
                        "model {j} gap {dt}: {grew} vs {bound}"
                    );
                } else {
                    assert_eq!(grew, 0.0, "model {j} gap {dt}");
                }
                // The velocity variance grows by (a dt)^2 and no more.
                let vgrew = wide.m[j].p[2][2] - plain.m[j].p[2][2];
                let vbound = if extra { 22.5 * 22.5 * dt * dt } else { 0.0 };
                assert!(
                    (vgrew - vbound).abs() <= 1e-9 * (1.0 + vbound),
                    "model {j} gap {dt}: {vgrew}"
                );
            }
        }
    }

    // REQ: OA-TRK-341
    #[test]
    fn a_forged_two_kilometre_jump_with_a_forged_velocity_is_held_at_every_gap() {
        // A track flying east at 200 m/s; a report on the straight line plus 2 km north, carrying a
        // velocity change as large as a forger likes. The process noise it earns is at most the
        // cap's (about 116 m of position sigma at 3 s, 600 m of gate radius): the report is still
        // not applied as a plain update, as without the velocity, at 1, 3, 10 and 40 s.
        let (lat, lon) = (41.9, -88.3);
        let mut m0 = meas(lat, lon, 0, [25.0, 0.0, 25.0]);
        m0.flags = M_HAS_VEL;
        m0.vel_east_mps = 200.0;
        m0.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        let f0 = filter_init(&m0, 0);
        let forged = |gap_s: i64, vn: f32, ve: f32| {
            let (la, lo) = unproject(&frame_new(lat, lon), 200.0 * gap_s as f64, 2000.0).unwrap();
            let mut m = meas(la, lo, gap_s, [25.0, 0.0, 25.0]);
            m.flags = M_HAS_VEL;
            m.vel_east_mps = ve;
            m.vel_north_mps = vn;
            m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
            m
        };
        let plain = vg(f64::INFINITY);
        let shipped = crate::types::DEFAULT_CONFIG;
        for gap in [1_i64, 3, 10, 40] {
            for cfg in [plain, shipped] {
                let outcome = |m: &Measurement| {
                    let mut f = f0;
                    let mut st = TrackerStats::default();
                    let r = filter_apply(&mut f, m, &mut st, &cfg);
                    (r, st.jump_rejected)
                };
                let unchanged = outcome(&forged(gap, 0.0, 200.0));
                assert_ne!(unchanged.0, Applied::Yes, "gap {gap}");
                for (vn, ve) in [
                    (2000.0 / gap as f32, 200.0),
                    (500.0, -300.0),
                    (1.0e4, 1.0e4),
                    (-1.0e4, 1.0e4),
                ] {
                    assert_eq!(
                        outcome(&forged(gap, vn, ve)),
                        unchanged,
                        "gap {gap} velocity ({ve}, {vn})"
                    );
                }
            }
        }
    }

    // REQ: OA-TRK-342
    #[test]
    fn consistent_rejected_reports_re_anchor_only_when_the_move_is_possible() {
        let (lat, lon) = (41.9, -88.3);
        let f0 = still_track(lat, lon);
        let frame = frame_new(lat, lon);
        let at = |x: f64, t: i64| {
            let (la, lo) = unproject(&frame, x, 0.0).unwrap();
            // Reports of an aircraft at rest: the speed rule then allows little.
            let mut m = meas(la, lo, t, [25.0, 0.0, 25.0]);
            m.flags = M_HAS_VEL;
            m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
            m
        };
        let two = TrackerConfig {
            resync_consistent_k: 2,
            ..vg(f64::INFINITY)
        };
        // Two reports 330 m off, 20 and 21 s after the track's last report: both fail the gate;
        // the second agrees with the first and 330 m in 21 s is possible.
        let mut f = f0;
        let mut st = TrackerStats::default();
        assert_eq!(
            filter_apply(&mut f, &at(330.0, 20), &mut st, &two),
            Applied::Rejected
        );
        assert_eq!(
            filter_apply(&mut f, &at(330.0, 21), &mut st, &two),
            Applied::Resync
        );
        assert_eq!((st.jump_rejected, st.resyncs), (1, 1));
        assert_eq!((f.lat_e7, f.rej_c), (at(330.0, 21).lat_e7, 0));
        // With the rule off (k = 0, the default until OA-TRK-414) both are refused and the run is
        // kept.
        let off = TrackerConfig {
            resync_consistent_k: 0,
            ..vg(f64::INFINITY)
        };
        let mut g = f0;
        let mut s2 = TrackerStats::default();
        for t in [20, 21] {
            assert_eq!(
                filter_apply(&mut g, &at(330.0, t), &mut s2, &off),
                Applied::Rejected
            );
        }
        assert_eq!((s2.resyncs, g.rej_h), (0, 2));
        // Two reports that disagree with each other (330 m, then 3 km) do not form a run, and
        // 3 km in 3 s is not a move the aircraft could make.
        let mut h = f0;
        let mut s3 = TrackerStats::default();
        assert_eq!(
            filter_apply(&mut h, &at(330.0, 20), &mut s3, &two),
            Applied::Rejected
        );
        assert_eq!(
            filter_apply(&mut h, &at(3000.0, 23), &mut s3, &two),
            Applied::Rejected
        );
        assert_eq!((s3.resyncs, h.rej_c), (0, 1));
    }

    // REQ: OA-TRK-438
    #[test]
    fn radar_plots_refused_as_jumps_never_re_anchor_a_track_and_ads_b_still_does() {
        let (lat, lon) = (41.9, -88.3);
        let f0 = still_track(lat, lon);
        let frame = frame_new(lat, lon);
        let at = |x: f64, t: i64, flags: u8| {
            let (la, lo) = unproject(&frame, x, 0.0).unwrap();
            let mut m = meas(la, lo, t, [25.0, 0.0, 25.0]);
            m.flags = M_HAS_VEL | flags;
            m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
            m
        };
        let two = TrackerConfig {
            resync_consistent_k: 2,
            ..vg(f64::INFINITY)
        };
        // Two consistent far reports re-anchor the track when they are ADS-B (the control: this
        // is OA-TRK-342's case) and do not when they are radar plots.
        let mut a = f0;
        let mut sa = TrackerStats::default();
        let _ = filter_apply(&mut a, &at(330.0, 20, 0), &mut sa, &two);
        assert_eq!(
            filter_apply(&mut a, &at(330.0, 21, 0), &mut sa, &two),
            Applied::Resync
        );
        let mut r = f0;
        let mut sr = TrackerStats::default();
        for t in [20, 21] {
            assert_eq!(
                filter_apply(&mut r, &at(330.0, t, M_RADAR_PLOT), &mut sr, &two),
                Applied::Rejected
            );
        }
        assert_eq!((sr.resyncs, sr.jump_rejected, r.lat_e7), (0, 2, f0.lat_e7));
        // The run of RESYNC_AFTER refusals does not re-anchor a radar-fed track either; from the
        // RESYNC_AFTER-th refusal the track takes no radar plot at all, even one on its own path,
        // and counts each as refused (the track coasts to its drop).
        let mut g = f0;
        let mut sg = TrackerStats::default();
        for i in 0..RESYNC_AFTER {
            assert_eq!(
                filter_apply(
                    &mut g,
                    &at(
                        3000.0 + 100.0 * f64::from(i),
                        20 + i64::from(i),
                        M_RADAR_PLOT
                    ),
                    &mut sg,
                    &two
                ),
                Applied::Rejected,
                "refusal {i}"
            );
        }
        assert_eq!(
            (g.rej_h, sg.resyncs, sg.jump_rejected),
            (RESYNC_AFTER, 0, u64::from(RESYNC_AFTER))
        );
        let own = at(0.0, 30, M_RADAR_PLOT);
        assert_eq!(filter_apply(&mut g, &own, &mut sg, &two), Applied::Rejected);
        assert_eq!(sg.jump_rejected, u64::from(RESYNC_AFTER) + 1);
        assert_eq!((g.rej_h, g.t_ns), (RESYNC_AFTER, f0.t_ns));
        // One refusal short of the run, a plot on the track's own path is applied and ends the run.
        let mut h = f0;
        let mut sh = TrackerStats::default();
        for i in 0..RESYNC_AFTER - 1 {
            let _ = filter_apply(
                &mut h,
                &at(3000.0, 20 + i64::from(i), M_RADAR_PLOT),
                &mut sh,
                &two,
            );
        }
        assert_eq!(h.rej_h, RESYNC_AFTER - 1);
        assert_eq!(
            filter_apply(&mut h, &at(0.0, 30, M_RADAR_PLOT), &mut sh, &two),
            Applied::Yes
        );
        assert_eq!(h.rej_h, 0);
        // An ADS-B report ends the run of a latched track.
        assert_eq!(
            filter_apply(&mut g, &at(0.0, 31, 0), &mut sg, &two),
            Applied::Yes
        );
        assert_eq!(g.rej_h, 0);
    }

    // The model of the refusal the Kani harnesses of `update_in_order_held` stub in
    // (`refuse_as_the_real_path` in tracker/proofs.rs), checked against the real code: with the
    // default k = 2, a refused report that starts a run of consistent refusals and does not
    // complete the run of RESYNC_AFTER leaves the filter as the model says.
    // REQ: OA-TRK-354, OA-TRK-414
    #[test]
    fn a_first_refusal_with_the_default_resync_is_what_the_proofs_model() {
        let (lat, lon) = (41.9, -88.3);
        let frame = frame_new(lat, lon);
        let (la, lo) = unproject(&frame, 330.0, 0.0).unwrap();
        let mut m = meas(la, lo, 20, [25.0, 0.0, 25.0]);
        m.flags = M_HAS_VEL;
        m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        let cfg = TrackerConfig {
            resync_consistent_k: 2,
            ..vg(f64::INFINITY)
        };
        for rej_h in 0..RESYNC_AFTER - 1 {
            let mut f = still_track(lat, lon);
            f.rej_h = rej_h;
            let mut st = TrackerStats::default();
            assert_eq!(filter_apply(&mut f, &m, &mut st, &cfg), Applied::Rejected);
            assert_eq!(st.jump_rejected, 1);
            assert_eq!(f.rej_h, rej_h + 1);
            assert_eq!(
                (f.rej_c, f.rej_t_ns, f.rej_lat_e7, f.rej_lon_e7),
                (1, m.toa_ns, m.lat_e7, m.lon_e7)
            );
        }
    }

    /// A track at rest descending at 1,283 fpm (21.4 ft/s), after 15 reports a second apart whose
    /// altitude and rate agree: its vertical rate is known (std within `RATE_KNOWN_MAX_STD_FPS`).
    fn descending_track(lat: f64, lon: f64) -> Filter {
        let alt = |t: i64| 6_000.0 - 1_283.0 / 60.0 * t as f64;
        let report = |t: i64| {
            let mut m = meas(lat, lon, t, [25.0, 0.0, 25.0]);
            m.flags = M_HAS_VEL;
            m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
            m.alt_ft = (alt(t) / 25.0).round() as i32 * 25;
            m.alt_quant_ft = 25;
            m.vrate_fpm = -1_283;
            m
        };
        let mut f = filter_init(&report(0), 0);
        let mut st = TrackerStats::default();
        for t in 1..=15 {
            assert_eq!(
                filter_apply(&mut f, &report(t), &mut st, &vg(f64::INFINITY)),
                Applied::Yes
            );
        }
        let (x, p) = v_combine(&f.v);
        assert!(oa_ieee::sqrt(p[2]) <= crate::params::RATE_KNOWN_MAX_STD_FPS);
        assert!((x[1] * 60.0 + 1_283.0).abs() < 30.0, "{}", x[1] * 60.0);
        f
    }

    /// A report 3 s after the track's newest update, 2 km off (the kind a resync restarts at), at
    /// altitude `alt_ft`, still reporting the descent.
    fn resync_report(f: &Filter, alt_ft: i32) -> Measurement {
        let frame = frame_new(deg(f.lat_e7), deg(f.lon_e7));
        let (la, lo) = unproject(&frame, 0.0, 2_000.0).unwrap();
        let mut m = meas(la, lo, f.t_ns / NS_PER_S + 3, [25.0, 0.0, 25.0]);
        m.flags = M_HAS_VEL;
        m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        m.alt_ft = alt_ft;
        m.alt_quant_ft = 25;
        m.vrate_fpm = -1_283;
        m
    }

    /// The altitude the vertical channel predicts at the report's time, and the gate's half width.
    fn vertical_gate(f: &Filter, m: &Measurement) -> (f64, f64) {
        let dt = (m.toa_ns - f.t_ns) as f64 / NS_PER_S as f64;
        let pred = v_predict(&f.v, dt, dwell_decay(dt));
        let (y, s) = v_alt_innovation(&pred, 0.0, alt_var(m));
        (-y, ALT_GATE_SIGMAS * oa_ieee::sqrt(s))
    }

    fn rate_std_fps(f: &Filter) -> f64 {
        oa_ieee::sqrt(v_combine(&f.v).1[2])
    }

    // A resync is triggered by horizontal reports. A vertical channel that still agrees with the
    // report is carried through it: the rate stays known, the altitude follows the report.
    // REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
    #[test]
    fn a_resync_carries_a_vertical_channel_that_agrees_with_the_report() {
        let (lat, lon) = (41.9, -88.3);
        let old = descending_track(lat, lon);
        let (centre, _) = vertical_gate(&old, &resync_report(&old, 0));
        let m = resync_report(&old, ((centre / 25.0).round() * 25.0) as i32);
        let new = filter_resync(&old, &m);
        assert_eq!(
            (new.t_ns, new.lat_e7, new.lon_e7),
            (m.toa_ns, m.lat_e7, m.lon_e7)
        );
        assert_eq!((new.reacq, new.has_alt, new.rej_h, new.rej_v), (1, 1, 0, 0));
        let (x, _) = v_combine(&new.v);
        assert!(rate_std_fps(&new) <= crate::params::RATE_KNOWN_MAX_STD_FPS);
        assert!((x[1] * 60.0 + 1_283.0).abs() < 30.0, "{}", x[1] * 60.0);
        assert!((x[0] - f64::from(m.alt_ft)).abs() < 50.0);
        // The epoch is the carried history's (the report is its newest altitude).
        assert_eq!(
            (new.last_baro_alt_ft, new.last_baro_t_ns),
            (m.alt_ft, m.toa_ns)
        );
        // No horizontal state is carried.
        assert_eq!(new.h, filter_init(&m, 0).h);
    }

    // An altitude outside the existing vertical gate restarts the channel with the rate unknown,
    // so the track publishes no rate as known until it reconverges.
    // REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
    #[test]
    fn a_resync_where_the_altitude_also_jumped_restarts_with_the_rate_unknown() {
        let (lat, lon) = (41.9, -88.3);
        let old = descending_track(lat, lon);
        let m = resync_report(&old, 9_000);
        let new = filter_resync(&old, &m);
        let (x, _) = v_combine(&new.v);
        assert_eq!(new.has_alt, 1);
        assert!((x[0] - 9_000.0).abs() < 1.0);
        assert!(rate_std_fps(&new) > crate::params::RATE_KNOWN_MAX_STD_FPS);
        assert_eq!(
            (new.last_baro_alt_ft, new.last_baro_t_ns),
            (9_000, m.toa_ns)
        );
        // The row it publishes says the same: the rate's variance is above the known limit.
        let row = filter_output(&new, m.toa_ns).unwrap();
        assert!(
            f64::from(row.vrate_var_fps2) > 25.0,
            "{}",
            row.vrate_var_fps2
        );
        // It reconverges: ten more reports on the new descent make the rate known again.
        let mut f = new;
        let mut st = TrackerStats::default();
        for k in 1..=10_i64 {
            let mut r = resync_report(&old, 0);
            r.lat_e7 = m.lat_e7;
            r.lon_e7 = m.lon_e7;
            r.toa_ns = m.toa_ns + k * NS_PER_S;
            r.alt_ft = ((9_000.0 - 1_283.0 / 60.0 * k as f64) / 25.0).round() as i32 * 25;
            assert_eq!(
                filter_apply(&mut f, &r, &mut st, &vg(f64::INFINITY)),
                Applied::Yes
            );
        }
        assert!(rate_std_fps(&f) <= crate::params::RATE_KNOWN_MAX_STD_FPS);
    }

    // The vertical gate is at `ALT_GATE_SIGMAS` times the standard deviation of the innovation:
    // the report at the limit is carried, one step (one integer foot) beyond restarts.
    // REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
    #[test]
    fn the_resync_carries_up_to_the_vertical_gate_limit_and_restarts_one_step_beyond() {
        let (lat, lon) = (41.9, -88.3);
        let old = descending_track(lat, lon);
        let probe = resync_report(&old, 0);
        let (centre, limit) = vertical_gate(&old, &probe);
        let carried = |alt: i32| {
            let new = filter_resync(&old, &resync_report(&old, alt));
            rate_std_fps(&new) <= crate::params::RATE_KNOWN_MAX_STD_FPS
        };
        let inside = |alt: i32| (f64::from(alt) - centre).abs() <= limit;
        for sign in [1.0, -1.0] {
            let mut edge = (centre + sign * limit).round() as i32;
            // The last integer foot inside the gate on this side.
            while !inside(edge) {
                edge -= sign as i32;
            }
            while inside(edge + sign as i32) {
                edge += sign as i32;
            }
            assert!(carried(edge - sign as i32), "one step inside, side {sign}");
            assert!(carried(edge), "at the limit, side {sign}");
            assert!(!carried(edge + sign as i32), "one step beyond, side {sign}");
        }
    }

    // A report with no barometric altitude does not contradict the channel: it is carried as it
    // was, predicted to the report's time. With none to carry, the channel starts empty.
    // REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
    #[test]
    fn a_resync_report_without_altitude_carries_the_channel_and_a_track_without_one_has_none() {
        let (lat, lon) = (41.9, -88.3);
        let old = descending_track(lat, lon);
        let mut m = resync_report(&old, 0);
        m.alt_ft = NONE_I32;
        m.vrate_fpm = NONE_I32;
        let new = filter_resync(&old, &m);
        let (x, _) = v_combine(&new.v);
        assert_eq!(new.has_alt, 1);
        // Exactly the old channel predicted over the 3 s: its covariance has grown as it would
        // have without the report, nothing is made known that was not.
        assert_eq!(new.v, v_predict(&old.v, 3.0, dwell_decay(3.0)));
        assert!((x[1] * 60.0 + 1_283.0).abs() < 100.0, "{}", x[1] * 60.0);
        assert_eq!(new.last_baro_alt_ft, old.last_baro_alt_ft);
        let mut bare = still_track(lat, lon);
        bare.t_ns = old.t_ns;
        let new = filter_resync(&bare, &resync_report(&old, 5_000));
        let mut fresh = filter_init(&resync_report(&old, 5_000), 0);
        fresh.reacq = 1;
        assert_eq!(new, fresh);
    }

    // The carried channel is updated with the report exactly as an ordinary report would update
    // it: its altitude, and its rate when the rate is not contradicted by the altitude it comes
    // with (and none when the report has none).
    // REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
    #[test]
    fn a_resync_updates_the_carried_channel_as_an_ordinary_report_would() {
        let (lat, lon) = (41.9, -88.3);
        let old = descending_track(lat, lon);
        // Three seconds at 1,500 fpm: 75 ft down from the last altitude, which the rate agrees with.
        let alt = old.last_baro_alt_ft - 75;
        let expected = |m: &Measurement, rate: Option<(f64, f64)>| {
            let dt = (m.toa_ns - old.t_ns) as f64 / NS_PER_S as f64;
            let pred = v_predict(&old.v, dt, dwell_decay(dt));
            v_update(&pred, Some((f64::from(m.alt_ft), alt_var(m))), rate)
        };
        let mut m = resync_report(&old, alt);
        m.vrate_fpm = -1_500;
        assert_eq!(
            filter_resync(&old, &m).v,
            expected(&m, Some((-25.0, VRATE_VAR_FPS2)))
        );
        // No rate in the report: none is used.
        m.vrate_fpm = NONE_I32;
        assert_eq!(filter_resync(&old, &m).v, expected(&m, None));
        // A rate the altitude contradicts (it says a climb, the altitude a descent) is not used.
        m.vrate_fpm = 3_000;
        assert_eq!(filter_resync(&old, &m).v, expected(&m, None));
    }

    // A new vertical channel takes a reported rate up to the risky limit and none beyond it.
    // REQ: OA-TRK-007
    #[test]
    fn a_new_vertical_channel_takes_a_reported_rate_up_to_the_risky_limit_only() {
        let mut m = meas(41.9, -88.3, 0, [25.0, 0.0, 25.0]);
        m.alt_ft = 6_000;
        m.alt_quant_ft = 25;
        let limit = RISKY_VRATE_FPM as i32;
        assert_eq!(f64::from(limit), RISKY_VRATE_FPM);
        let init = |rate: i32| {
            vertical_init(&Measurement {
                vrate_fpm: rate,
                ..m
            })
        };
        let expect = |rate: Option<i32>| {
            let rate = rate.map(|r| (f64::from(r) / 60.0, VRATE_VAR_FPS2));
            v_init(6_000.0, alt_var(&m), rate)
        };
        for r in [limit, -limit, 0] {
            assert_eq!(init(r), expect(Some(r)), "{r}");
        }
        for r in [limit + 1, -limit - 1, NONE_I32] {
            assert_eq!(init(r), expect(None), "{r}");
        }
    }

    // An altitude the vertical gate rejects leaves the raw barometric history as it was; one it
    // accepts advances it.
    // REQ: OA-TRK-007, OA-TRK-355
    #[test]
    fn a_rejected_altitude_leaves_the_barometric_history_as_it_was() {
        let (lat, lon) = (41.9, -88.3);
        let f = descending_track(lat, lon);
        // Ten seconds on: the descent the history last saw has moved the aircraft about 214 ft.
        let report = |alt_ft: i32| {
            let mut m = meas(lat, lon, 25, [25.0, 0.0, 25.0]);
            m.flags = M_HAS_VEL;
            m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
            m.alt_ft = alt_ft;
            m.alt_quant_ft = 25;
            m.vrate_fpm = -1_283;
            m
        };
        let history = |f: &Filter| (f.last_baro_alt_ft, f.last_baro_t_ns, f.last_baro_quant_ft);
        let mut st = TrackerStats::default();
        let mut rejected = f;
        let far = report(f.last_baro_alt_ft + 5_000);
        assert_eq!(
            filter_apply(&mut rejected, &far, &mut st, &vg(f64::INFINITY)),
            Applied::Yes
        );
        assert_eq!(st.alt_rejected, 1);
        assert_eq!(history(&rejected), history(&f));
        let mut accepted = f;
        let near = report(f.last_baro_alt_ft - 200);
        assert_eq!(
            filter_apply(&mut accepted, &near, &mut st, &vg(f64::INFINITY)),
            Applied::Yes
        );
        assert_eq!(st.alt_rejected, 1);
        assert_eq!(history(&accepted).0, near.alt_ft);
        assert_eq!(history(&accepted).1, near.toa_ns);
    }
}
