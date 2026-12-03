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
    h_predict_pos_moments, h_update, h_vel_gate_d2, HFilter, VelMeas,
};
use crate::params::{
    ALT_BASE_SIGMA_FT, ALT_GATE_SIGMAS, GATE_CHI2, NS_PER_S, PLAUSIBLE_SLACK_M, RESYNC_AFTER,
    VRATE_VAR_FPS2, V_PRIOR_RATE_STD_FPS,
};
use crate::types::{
    to_e7, Measurement, OutRow, PredictError, TrackerConfig, TrackerStats, M_ALT_GEOMETRIC,
    M_HAS_VEL, NONE_I32, O_HAS_ALT,
};
use crate::vfilter::{v_alt_innovation, v_combine, v_init, v_predict, v_update, VFilter};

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
// 664 with alignment. Stored twice per track: the current state and the ring anchor.
const _: () = assert!(core::mem::size_of::<Filter>() == 664);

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

/// Least reported vertical rate that restarts the altitude filter on the rate (`alt_restart_on_rate`).
const ALT_RATE_MIN_FPM: f64 = 500.0;
/// Least time since the last accepted altitude for the same rule: nearer reports hold too little
/// altitude change to tell a climb from quantisation. The most is that of `rate_evidence`
/// (`BARO_RATE_CHECK_MAX_GAP_NS`, 10 s), which the rule requires.
const ALT_RATE_MIN_GAP_NS: i64 = 2 * NS_PER_S;
/// The oldest the reported rate may be, seconds (`Measurement::vel_lag_s`, the age of the velocity
/// message the rate comes from): the nominal ADS-B lag. A rate no older than that has changed by
/// less than the agreement tolerance allows for.
const ALT_RATE_MAX_AGE_S: f64 = crate::params::VEL_LAG_S;

/// The gap in seconds since the last accepted altitude, if the refused altitude of `m` is a climb or descent that its own
/// reported rate describes (`alt_restart_on_rate`); `None` if not. Reads only `f`'s anchor (the
/// last accepted altitude, its time and step) and `m`, so a replay decides the same. All of: the
/// rate is corroborated against that anchor (`evidence`: it agrees within four standard deviations
/// of the two altitudes or one barometric quantum, 49.7 ft for two 25 ft altitudes and 165.7 ft for
/// two 100 ft ones, and the gap is at most 10 s and past the anchor); `ALT_RATE_MIN_FPM` or more in
/// size and not over `RISKY_VRATE_FPM`; the rate's age known (a velocity in the report) and at most
/// `ALT_RATE_MAX_AGE_S`; at least `ALT_RATE_MIN_GAP_NS` since the anchor; the altitude moved the way
/// the rate says. The tolerance is that of `evidence`, the only one there is: one of the
/// rule's own (quantisation, rate step, seconds of level flight, the rate's age) was never the
/// smaller for an altitude the gate refuses once the rate is a second old, the ADS-B lag (see the
/// test `an_own_tolerance_would_remove_almost_nothing_the_gate_refuses`), and was removed.
/// A climb that began `L` seconds after the anchor is read, at `rate`, with the altitude gained
/// short by `rate * L`: it agrees only if that is within the width, so with 25 ft steps `L` is at
/// most `49.7 / rate` (0.5 s at 6,000 fpm, 1 s at 3,000 fpm) less the quantisation, and later
/// starts stay refused.
fn rate_agreement(f: &Filter, m: &Measurement, evidence: BaroRateEvidence) -> Option<f64> {
    if evidence != BaroRateEvidence::Corroborated || f.last_baro_alt_ft == NONE_I32 {
        return None;
    }
    // No rate is `NONE_I32`, far beyond the risky limit, and fails the size test below.
    let rate_fpm = f64::from(m.vrate_fpm);
    if rate_fpm.abs() < ALT_RATE_MIN_FPM || rate_fpm.abs() > RISKY_VRATE_FPM {
        return None;
    }
    // The age of the rate is that of the velocity it came with; with none it is not known.
    let age_s = f64::from(m.vel_lag_s);
    if m.flags & M_HAS_VEL == 0 || !(0.0..=ALT_RATE_MAX_AGE_S).contains(&age_s) {
        return None;
    }
    let dt_ns = m.toa_ns.checked_sub(f.last_baro_t_ns)?;
    if dt_ns < ALT_RATE_MIN_GAP_NS {
        return None;
    }
    let observed_ft = (i64::from(m.alt_ft) - i64::from(f.last_baro_alt_ft)) as f64;
    if observed_ft * rate_fpm <= 0.0 {
        return None;
    }
    Some(dt_ns as f64 / NS_PER_S as f64)
}

/// The rate to restart the altitude filter with when `rate_agreement` holds: the reported rate
/// and its variance. A wrong altitude with a wrong rate can agree, so the rate is no better known
/// than the two altitudes tell over the gap: the variance is the altitudes' over the gap squared
/// (as `altitude_derived_rate` takes it) when that is more than that of a reported rate. (The
/// width the agreement allows over the gap squared was also measured, and did no better.)
fn rate_restart(f: &Filter, m: &Measurement, evidence: BaroRateEvidence) -> Option<(f64, f64)> {
    let dt = rate_agreement(f, m, evidence)?;
    let altitudes_ft2 = alt_var(m) + alt_var_quant(f.last_baro_quant_ft);
    Some((
        f64::from(m.vrate_fpm) / 60.0,
        oa_math::max_f64(VRATE_VAR_FPS2, altitudes_ft2 / (dt * dt)),
    ))
}

/// Whether a refused altitude restarts the altitude filter now, and with which rate: after `RESYNC_AFTER` refusals in a row (`rej_v` counts this one), or at once
/// when `cfg.alt_restart_on_rate` is on and the report's rate describes the altitude.
fn alt_restart(
    f: &Filter,
    m: &Measurement,
    evidence: BaroRateEvidence,
    rej_v: u8,
    rate: Option<(f64, f64)>,
    cfg: &TrackerConfig,
) -> Option<Option<(f64, f64)>> {
    if cfg.alt_restart_on_rate {
        if let Some(r) = rate_restart(f, m, evidence) {
            return Some(Some(r));
        }
    }
    (rej_v >= RESYNC_AFTER).then(|| {
        if evidence == BaroRateEvidence::Contradicted {
            altitude_derived_rate(f, m)
        } else {
            rate
        }
    })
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

/// Applies `m` (at `m.toa_ns >= f.t_ns`) to `f`. Counters go to `stats`. With `cfg.confirm_moves`
/// a move over `cfg.confirm_move_m` that passed the gate is returned as [`Applied::Large`],
/// unapplied.
pub(crate) fn filter_apply(
    f: &mut Filter,
    m: &Measurement,
    stats: &mut TrackerStats,
    cfg: &TrackerConfig,
) -> Applied {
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

/// The distance between two output rows' positions, metres.
pub(crate) fn filter_row_distance_m(a: &OutRow, b: &OutRow) -> f64 {
    let frame = frame_new(deg(a.lat_e7), deg(a.lon_e7));
    let (e, n) = project(&frame, deg(b.lat_e7), deg(b.lon_e7));
    oa_math::hypot(e, n)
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
    let Some(pred) = h_predict(&f.h, dt, u, f.h_mode) else {
        stats.numerical_refused = stats.numerical_refused.saturating_add(1);
        return Applied::NumericalRefused;
    };
    let (zx, zy) = project(&frame, deg(m.lat_e7), deg(m.lon_e7));
    // One differential serves the position covariance, the velocity and its covariance. A plot
    // at the frame's antipode, past the chart, is a jump: counted as one.
    let Some(from_true) = try_frame_from_true(&frame, zx, zy) else {
        return reject_jump(f, m, stats, cfg);
    };
    let r = pos_cov(m, &from_true);
    if gated {
        let nis = h_pos_nis(&pred, &[zx, zy], &r);
        // The manoeuvre allowance widens the gate only, never the update.
        let a = cfg.gate_manoeuvre_mps2;
        let r_gate = if a > 0.0 {
            let half = 0.5 * a * dt * dt;
            [r[0] + half * half, r[1], r[2] + half * half]
        } else {
            r
        };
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
        if d2.is_nan() || d2 > cfg.vel_gate_chi2 {
            vel = None;
            if gated {
                stats.velocity_gated += 1;
            }
        }
    }
    let mut h = h_update(&pred, &[zx, zy], &r, vel, f.h_mode);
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
                if let Some(restart_rate) = alt_restart(f, m, evidence, rej_v, rate, cfg) {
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
    use crate::types::NO_ADDR;
    use oa_geo::aeqd::Frame;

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

    // ---- the altitude restart on the reported rate (`alt_restart_on_rate`)

    fn on() -> TrackerConfig {
        TrackerConfig {
            alt_restart_on_rate: true,
            ..vg(f64::INFINITY)
        }
    }

    /// An ADS-B report at `t_ns` over the point of `still_track`, its velocity a second old.
    fn adsb(t_ns: i64, alt_ft: i32, quant: u16, rate: i32) -> Measurement {
        let mut m = meas(41.9, -88.3, 0, [25.0, 0.0, 25.0]);
        m.toa_ns = t_ns;
        m.flags = M_HAS_VEL;
        m.vel_cov_m2s2 = [1.0, 0.0, 1.0];
        m.vel_lag_s = 1.0;
        m.alt_ft = alt_ft;
        m.alt_quant_ft = quant;
        m.vrate_fpm = rate;
        m
    }

    /// Level at 20,000 ft in steps of `q` ft, reported with rate 0 every second for 10 s; the
    /// last accepted altitude is that of the 10 s report.
    fn level_track_q(q: u16) -> Filter {
        let mut f = filter_init(&adsb(0, 20_000, q, 0), 0);
        let mut st = TrackerStats::default();
        for t in 1..=10 {
            assert_eq!(
                filter_apply(&mut f, &adsb(t * NS_PER_S, 20_000, q, 0), &mut st, &on()),
                Applied::Yes
            );
        }
        assert_eq!(
            (f.last_baro_alt_ft, f.last_baro_t_ns),
            (20_000, 10 * NS_PER_S)
        );
        f
    }

    fn level_track() -> Filter {
        level_track_q(25)
    }

    fn agrees(f: &Filter, m: &Measurement, e: BaroRateEvidence) -> bool {
        rate_agreement(f, m, e).is_some()
    }

    /// Whether the rule's own conditions, given a corroborated rate, accept a report `dt_ns` after
    /// the anchor of `level_track` that is `delta_ft` above it with the rate `rate`.
    fn follows(rate: i32, dt_ns: i64, delta_ft: i32) -> bool {
        let f = level_track();
        let m = adsb(f.last_baro_t_ns + dt_ns, 20_000 + delta_ft, 25, rate);
        agrees(&f, &m, BaroRateEvidence::Corroborated)
    }

    const S: i64 = NS_PER_S;

    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_wants_500_fpm_or_more_and_not_over_the_risky_limit() {
        for sign in [1, -1] {
            let at = |rate: i32| follows(sign * rate, 6 * S, sign * 50);
            assert!(at(500) && !at(499));
        }
        let limit = RISKY_VRATE_FPM as i32;
        assert_eq!(limit, 7_200);
        for sign in [1, -1] {
            // 7,200 fpm over 2 s is 240 ft.
            let at = |rate: i32| follows(sign * rate, 2 * S, sign * 240);
            assert!(at(limit) && !at(limit + 1));
        }
    }

    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_wants_two_seconds_since_the_last_accepted_altitude() {
        assert!(follows(3_000, 2 * S, 100));
        assert!(!follows(3_000, 2 * S - 1, 100));
        assert!(!follows(3_000, S, 50));
        // At or before the anchor there is no gap.
        assert!(!follows(3_000, 0, 100));
        assert!(!follows(3_000, -S, 100));
    }

    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_wants_the_altitude_to_move_the_way_the_rate_says() {
        assert!(follows(500, 2 * S, 17));
        assert!(!follows(500, 2 * S, -10));
        assert!(!follows(500, 2 * S, 0));
        assert!(!follows(-500, 2 * S, 10));
        assert!(!follows(-500, 2 * S, 0));
    }

    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_wants_a_corroborated_rate_a_rate_and_an_anchor() {
        let f = level_track();
        let m = adsb(f.last_baro_t_ns + 5 * S, 20_000 + 125, 25, 1_500);
        assert!(agrees(&f, &m, BaroRateEvidence::Corroborated));
        for e in [
            BaroRateEvidence::NotRisky,
            BaroRateEvidence::Insufficient,
            BaroRateEvidence::Contradicted,
        ] {
            assert!(!agrees(&f, &m, e));
        }
        let none = Measurement {
            vrate_fpm: NONE_I32,
            ..m
        };
        assert!(!agrees(&f, &none, BaroRateEvidence::Corroborated));
        let mut bare = f;
        bare.last_baro_alt_ft = NONE_I32;
        assert!(!agrees(&bare, &m, BaroRateEvidence::Corroborated));
    }

    // The rate's age is that of the velocity it came with: a second at most, and known.
    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_wants_a_rate_no_older_than_the_nominal_lag() {
        let f = level_track();
        let m = adsb(f.last_baro_t_ns + 5 * S, 20_000 + 250, 25, 3_000);
        let with = |lag: f32, flags: u8| {
            let m = Measurement {
                vel_lag_s: lag,
                flags,
                ..m
            };
            agrees(&f, &m, BaroRateEvidence::Corroborated)
        };
        assert!(with(0.0, M_HAS_VEL) && with(1.0, M_HAS_VEL));
        assert!(!with(1.0 + f32::EPSILON, M_HAS_VEL));
        assert!(!with(-0.001, M_HAS_VEL) && !with(f32::NAN, M_HAS_VEL));
        assert!(!with(10.0, M_HAS_VEL));
        // No velocity in the report: the age is not known.
        assert!(!with(0.0, 0) && !with(1.0, 0));
    }

    /// Applies `m` to `base` with `cfg`: the filter and the counters.
    fn apply_to(base: &Filter, cfg: &TrackerConfig, m: &Measurement) -> (Filter, TrackerStats) {
        let mut f = *base;
        let mut st = TrackerStats::default();
        assert_eq!(filter_apply(&mut f, m, &mut st, cfg), Applied::Yes);
        (f, st)
    }

    fn apply_to_level(cfg: &TrackerConfig, m: &Measurement) -> (Filter, TrackerStats) {
        apply_to(&level_track(), cfg, m)
    }

    /// The restart rate's variance: the two altitudes' over the gap squared, or that of a
    /// reported rate if that is more.
    fn restart_var(base: &Filter, m: &Measurement) -> f64 {
        let dt = (m.toa_ns - base.last_baro_t_ns) as f64 / NS_PER_S as f64;
        f64::max(
            VRATE_VAR_FPS2,
            (alt_var(m) + alt_var_quant(base.last_baro_quant_ft)) / (dt * dt),
        )
    }

    // A refused altitude whose rate describes it restarts the altitude filter at once, with the
    // rate and the variance the agreement allows, and is counted; off, the same report is refused
    // as before.
    // REQ: OA-TRK-007, OA-TRK-355
    #[test]
    fn a_refused_altitude_the_rate_describes_restarts_the_altitude_filter_at_once() {
        let base = level_track();
        for (rate, delta) in [(3_000, 250), (-3_000, -250), (1_500, 125)] {
            let m = adsb(base.last_baro_t_ns + 5 * S, 20_000 + delta, 25, rate);
            let (off, st_off) = apply_to_level(&vg(f64::INFINITY), &m);
            assert_eq!((st_off.alt_rejected, off.rej_v), (1, 1), "premise {rate}");
            assert_eq!(off.last_baro_alt_ft, 20_000);
            let (new, st) = apply_to_level(&on(), &m);
            assert_eq!((st.alt_rejected, new.rej_v), (1, 0), "{rate}");
            let var = restart_var(&base, &m);
            assert!((var - 6.17).abs() < 0.01, "{var}");
            assert_eq!(
                new.v,
                v_init(
                    f64::from(m.alt_ft),
                    alt_var(&m),
                    Some((f64::from(rate) / 60.0, var))
                )
            );
            assert_eq!(
                (new.last_baro_alt_ft, new.last_baro_t_ns),
                (m.alt_ft, m.toa_ns)
            );
        }
    }

    // The limit that binds with 25 ft steps is that of `rate_evidence`, 49.67 ft: 1,500 fpm over
    // 5 s is 125 ft, so 175 ft of change is 50 ft off and refused, 174 is not. (With 3,000 fpm:
    // 250 ft, 201 to 299 agree.) Through `filter_apply`, with the rate's own limits far wider.
    // REQ: OA-TRK-007, OA-TRK-355
    #[test]
    fn with_25_ft_steps_the_limit_that_binds_is_that_of_the_rate_evidence() {
        let base = level_track();
        let at =
            |delta: i32, rate: i32| adsb(base.last_baro_t_ns + 5 * S, 20_000 + delta, 25, rate);
        let restarts = |m: &Measurement| {
            let (f, st) = apply_to_level(&on(), m);
            assert_eq!(st.alt_rejected, 1, "premise: {} is refused", m.alt_ft);
            f.rej_v == 0
        };
        for (rate, lo, hi) in [(1_500, 101, 174), (3_000, 201, 299)] {
            assert!(restarts(&at(lo, rate)) && restarts(&at(hi, rate)), "{rate}");
            assert_eq!(
                rate_evidence(&base, &at(hi, rate)),
                BaroRateEvidence::Corroborated
            );
            assert_eq!(
                rate_evidence(&base, &at(hi + 1, rate)),
                BaroRateEvidence::Contradicted
            );
            assert!(!restarts(&at(hi + 1, rate)), "{rate} above");
        }
        // The low edge of 1,500 fpm, 76 ft, is inside the altitude gate (100 ft): no refusal.
        assert_eq!(apply_to_level(&on(), &at(76, 1_500)).1.alt_rejected, 0);
        // The low edge of 3,000 fpm is 201 ft: 200 ft is 50 ft off and refused.
        assert!(!restarts(&at(200, 3_000)), "3000 below");
    }

    // With 100 ft steps `rate_evidence` allows 165.7 ft. 2,400 fpm over 10 s is 400 ft: 565 ft of
    // change is in, 566 out. The low side, 235 ft, is inside the altitude gate (308 ft) and is
    // no refusal at all, so nothing is decided there.
    // REQ: OA-TRK-007, OA-TRK-355
    #[test]
    fn with_100_ft_steps_the_limit_that_binds_is_that_of_the_rate_evidence_too() {
        let base = level_track_q(100);
        let at = |delta: i32| adsb(base.last_baro_t_ns + 10 * S, 20_000 + delta, 100, 2_400);
        let (f, st) = apply_to(&base, &on(), &at(565));
        assert_eq!((st.alt_rejected, f.rej_v), (1, 0));
        let (f, st) = apply_to(&base, &on(), &at(566));
        assert_eq!((st.alt_rejected, f.rej_v), (1, 1));
        assert_eq!(
            rate_evidence(&base, &at(566)),
            BaroRateEvidence::Contradicted
        );
        let (f, st) = apply_to(&base, &on(), &at(235));
        assert_eq!((st.alt_rejected, f.rej_v), (0, 0));
    }

    // An own tolerance (half a step of each altitude, one 64 fpm rate step over the gap, and a
    // second of level flight and a second of the rate's age at the reported rate) removes almost
    // nothing the altitude gate refuses that `rate_evidence` agrees with: the altitude changes
    // that are refused (more than the gate from the level) and agree to within the evidence's
    // tolerance but not the own one are under 1 ft wide with 25 ft steps and under 21 ft wide with 100 ft steps (long gaps, rates
    // under 1,850 fpm), over gaps
    // of 2 to 10 s and rates of 500 to 7,200 fpm. The own tolerance was removed.
    // REQ: OA-TRK-007
    #[test]
    fn an_own_tolerance_would_remove_almost_nothing_the_gate_refuses() {
        let mut worst = [0.0f64; 2];
        for (qi, q) in [25u16, 100].into_iter().enumerate() {
            let base = level_track_q(q);
            for gap_half_s in 4..=20 {
                let dt = f64::from(gap_half_s) / 2.0;
                let m = adsb(base.last_baro_t_ns + (dt * 1e9) as i64, 20_000, q, 0);
                let d = (m.toa_ns - base.t_ns) as f64 / 1e9;
                let (_, s2) = v_alt_innovation(
                    &v_predict(&base.v, d, dwell_decay(d)),
                    20_000.0,
                    alt_var(&m),
                );
                let gate = ALT_GATE_SIGMAS * oa_ieee::sqrt(s2);
                let evidence = oa_ieee::sqrt(baro_tolerance_sq(
                    alt_var(&m) + alt_var_quant(base.last_baro_quant_ft),
                ));
                for rate in (500..=7_200).step_by(10) {
                    let rate = f64::from(rate);
                    let reported = rate * dt / 60.0;
                    let own = f64::from(q) + 64.0 * dt / 60.0 + rate * (1.0 + 1.0) / 60.0;
                    // Changes above both the gate and the reported change plus the own tolerance,
                    // up to the reported change plus the evidence's.
                    let above = reported + evidence - f64::max(gate, reported + own);
                    // And below the reported change, down to its less the evidence's.
                    let below = reported - own - f64::max(gate, reported - evidence);
                    worst[qi] = f64::max(worst[qi], f64::max(above, below));
                }
            }
        }
        assert!(worst[0] < 1.0 && worst[1] < 21.0, "{worst:?}");
    }

    // A rate too old, or of unknown age, restarts nothing: the report is refused as before.
    // REQ: OA-TRK-007
    #[test]
    fn a_refused_altitude_with_a_stale_rate_is_refused_as_before() {
        let base = level_track();
        let m = adsb(base.last_baro_t_ns + 5 * S, 20_250, 25, 3_000);
        let (new, _) = apply_to(&base, &on(), &m);
        assert_eq!(new.rej_v, 0);
        for (lag, flags) in [(1.5, M_HAS_VEL), (10.0, M_HAS_VEL), (0.0, 0)] {
            let stale = Measurement {
                vel_lag_s: lag,
                flags,
                ..m
            };
            let (new, st) = apply_to(&base, &on(), &stale);
            assert_eq!((st.alt_rejected, new.rej_v), (1, 1), "{lag}");
        }
    }

    // A rate the altitude contradicts, a rate that is not there and a rate that says level
    // restart nothing; nor does the rule off.
    // REQ: OA-TRK-007, OA-TRK-355
    #[test]
    fn a_refused_altitude_without_a_rate_that_agrees_is_refused_as_before() {
        let base = level_track();
        let at =
            |delta: i32, rate: i32| adsb(base.last_baro_t_ns + 5 * S, 20_000 + delta, 25, rate);
        for (m, why) in [
            (at(175, 1_500), "contradicted"),
            (at(300, NONE_I32), "no rate"),
            (at(300, 0), "rate says level"),
        ] {
            let (new, st) = apply_to_level(&on(), &m);
            assert_eq!(
                (st.alt_rejected, new.rej_v, new.last_baro_alt_ft),
                (1, 1, 20_000),
                "{why}"
            );
        }
        let (off, st) = apply_to_level(&vg(f64::INFINITY), &at(174, 1_500));
        assert_eq!(
            (off.rej_v, off.last_baro_alt_ft, st.alt_rejected),
            (1, 20_000, 1)
        );
    }

    // Reports at the 10 s limit of `rate_evidence` restart; one nanosecond later they do not.
    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_reaches_no_further_than_ten_seconds_from_the_anchor() {
        let base = level_track();
        // 3,000 fpm over 10 s is 500 ft.
        let m = adsb(base.last_baro_t_ns + 10 * S, 20_500, 25, 3_000);
        assert_eq!(apply_to_level(&on(), &m).0.rej_v, 0);
        let late = Measurement {
            toa_ns: m.toa_ns + 1,
            ..m
        };
        assert_eq!(apply_to_level(&on(), &late).0.rej_v, 1);
    }

    // A geometric altitude never reaches the vertical filter: it is skipped, with the rule on.
    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_ignores_a_geometric_altitude() {
        let base = level_track();
        let mut m = adsb(base.last_baro_t_ns + 5 * S, 20_250, 25, 3_000);
        m.flags |= M_ALT_GEOMETRIC;
        let (new, st) = apply_to_level(&on(), &m);
        assert_eq!(
            (st.alt_geometric_skipped, st.alt_rejected, new.rej_v),
            (1, 0, 0)
        );
        assert_eq!(new.last_baro_alt_ft, 20_000);
    }

    // A garbled altitude with a wrong rate that agrees (250 ft up, 3,000 fpm) restarts the filter
    // at the wrong altitude with the rate's variance from the two altitudes over the gap (6.2 ft^2/s^2 at 5 s). What the
    // next true level reports do is bounded below. (With the reported rate's own variance, 4, or
    // with the agreement width's, 99, the same reports are refused and followed alike: within a
    // few feet of these.)
    // REQ: OA-TRK-007
    #[test]
    fn a_wrong_restart_is_undone_by_the_next_true_reports() {
        const BOUND_FT: f64 = 50.0;
        let base = level_track();
        let wrong = adsb(base.last_baro_t_ns + 5 * S, 20_250, 25, 3_000);
        let (restarted, st) = apply_to(&base, &on(), &wrong);
        assert_eq!((st.alt_rejected, restarted.rej_v), (1, 0));
        let err = |f: &Filter| (v_combine(&f.v).0[0] - 20_000.0).abs();
        assert!(err(&restarted) > 200.0);
        // True level reports every 1, 2 and 5 s after it. The one after 1 s is refused (the
        // restart predicts 300 ft up) and the track stays 260 ft out; the next report is in the
        // gate and the track is within 50 ft of the truth at the second report at the latest,
        // 2 s after the restart. At 2 s or more the first true report does it.
        for (step, at_report) in [(1i64, 2), (2, 1), (5, 1)] {
            let mut f = restarted;
            for k in 1..=at_report {
                let m = adsb(wrong.toa_ns + k * step * S, 20_000, 25, 0);
                let mut stats = TrackerStats::default();
                filter_apply(&mut f, &m, &mut stats, &on());
                assert_eq!(
                    stats.alt_rejected,
                    u64::from(step == 1 && k == 1),
                    "{step} {k}"
                );
                assert!(err(&f) < 270.0, "{step} {k}");
            }
            let after = err(&f);
            assert!(after < BOUND_FT, "step {step}: {after}");
        }
    }

    // Off is bit for bit what it was: with the rule off the filter after a refusal, a run of
    // five and any accepted report is that of the rule on wherever the rule does not fire.
    // REQ: OA-TRK-007
    #[test]
    fn the_rate_restart_changes_nothing_where_it_does_not_fire() {
        let base = level_track();
        let (mut a, mut b) = (base, base);
        let (mut sa, mut sb) = (TrackerStats::default(), TrackerStats::default());
        for k in 1..=8i64 {
            // Altitudes 300 and 600 ft off with no rate: refused, and restarted on the fifth.
            let m = adsb(
                base.last_baro_t_ns + k * S,
                20_000 + 300 * (k % 2 + 1) as i32,
                25,
                NONE_I32,
            );
            filter_apply(&mut a, &m, &mut sa, &vg(f64::INFINITY));
            filter_apply(&mut b, &m, &mut sb, &on());
            assert_eq!(a, b, "{k}");
        }
        assert_eq!(sa, sb);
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
