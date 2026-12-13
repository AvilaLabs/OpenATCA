//! ESASSP data-item metrics of the track scorecard: R5, R6, R10, R11, R16, R17 and R18 (and, in
//! [`crate::esassp`], R7 and R14). Core (pure): a function of its arguments.
//!
//! The standard is EUROCONTROL-SPEC-0147 Edition 1.3, Volume 1 (ESASSP); the copy read is the
//! one in `raw/standards/esassp-vol1/` of the data repository. Each metric cites its section where
//! it is computed. The limits are those of docs/BENCHMARKS.md 3.1 (3 NM Recommended column, or the
//! Mandatory one where there is no Recommended value).
//!
//! # The reference
//!
//! The truth is a sample per scoring time, not a continuous trajectory. The reference of §4.2.4
//! at a time `t` inside a run of consecutive samples is built from it:
//! * altitude: linear between the two samples around `t`;
//! * velocity and rate of climb: the difference of those two samples over the step (so a value
//!   per step, not smoothed);
//! * transversal acceleration (§4.2.14, straight line at or below 1.5 m/s^2): the change of that
//!   velocity from the step before (or, at a run's first step, to the step after), taken across
//!   the velocity.
//!
//! A time with no sample after it in the same run has no reference and is not scored.
//!
//! # Definitions
//!
//! * **Reports.** The rows of the primary track that are not ticks, one per scoring period
//!   `(t - step, t]` at most per row; each row once. Position, altitude, rate and velocity are the
//!   row's own, compared with the reference at the row's time (§4.2.4: "at the time when the
//!   updated position was output").
//! * **Correlated errors (R5, §4.2.5).** At each tracked scoring sample the error vector (track
//!   minus truth) is split along and across the truth velocity. A direction (ahead, backward,
//!   right, left) holds when its component exceeds the threshold. A series is at least 3
//!   consecutive samples of one run in one direction; the share is the samples in any series over
//!   the tracked samples. Thresholds 926 m (0.5 NM, 5 NM service) and 555 m (0.3 NM, 3 NM).
//!   Outliers (§4.2.5) are not applied: a claim is within the scorer's gate.
//! * **Relative time of applicability (R6, §4.2.6).** At each scoring time, of two tracked
//!   aircraft whose truth positions are within 11,110 m (3 NM service) or 18,520 m (5 NM), take
//!   the latest report of each in the period; when they are less than half the measurement
//!   interval apart (6 s for 5 NM, 5 s for 3 NM), the unsigned difference of their times is one sample. The
//!   RMS (Eq. 23) of the samples is the metric. The optional altitude criterion is not used.
//! * **Incorrect pressure altitude (R10, §4.2.8).** Of the reports with an altitude, those whose
//!   altitude differs from the reference by more than 200 ft (the 1,000 ft VSM tolerance; the
//!   airspace is not known to the scorer).
//! * **Unsigned altitude error (R11, §4.2.9).** The share of altitude reports within 200 ft and
//!   within 300 ft of the reference, for stable flights (reference rate at most 300 ft/min) and
//!   climbing or descending ones (200 to 8,000 ft/min). Reports in the overlap count in both.
//! * **Rate of climb error (R16, §4.2.13).** RMS of the absolute difference of the row's rate and
//!   the reference rate, for stable and for climbing or descending flights as above.
//! * **Velocity errors (R17, R18, §4.2.14).** RMS of the speed difference (m/s) and of the track
//!   angle difference (degrees, wrapped to 180), for straight flight and for turns (reference
//!   transversal acceleration over 1.5 m/s^2). The angle is not scored below 1 m/s of reference
//!   speed, where it is undefined.

use crate::core::esassp::GridPt;
use oa_geo::aeqd::{frame_new, project};
use oa_track::core::types::{TrackOutput, O_HAS_ALT, O_TICK};
use std::collections::BTreeMap;

/// The services of every pair below are in the order of [`crate::esassp::SERVICES`]: 5 NM, then
/// 3 NM.
/// R5 thresholds, metres: 0.5 NM (5 NM service; docs/BENCHMARKS.md 3.1 gives 926 m) and 0.3 NM
/// (3 NM service, 555 m).
pub const CORR_THRESHOLDS_M: [f64; 2] = [926.0, 555.0];
/// R5: consecutive errors that make a series (§4.2.5).
pub const CORR_MIN_RUN: usize = 3;
/// R6 proximity radius, metres: 10 NM for the 5 NM service and 6 NM for the 3 NM one (§4.2.6).
pub const PROX_M: [f64; 2] = [18_520.0, 11_110.0];
/// Latitude difference, degrees, past which two aircraft are farther apart than the larger of
/// [`PROX_M`] (18,520 m is 0.1666 degrees at 111,120 m per degree; this is a little over it).
pub const PROX_BAND_DEG: f64 = 0.17;
/// R6 measurement intervals, ns, per service.
pub const PROX_MI_NS: [i64; 2] = [6_000_000_000, 5_000_000_000];
/// R10 and R11: tolerance at VSM 1,000 ft and at VSM 2,000 ft, feet (§4.2.8).
pub const ALT_TOL_FT: f64 = 200.0;
pub const ALT_TOL_VSM2_FT: f64 = 300.0;
/// Stable flight: reference rate at most this, ft/min; climbing or descending: from
/// [`CLIMB_MIN_FPM`] to [`CLIMB_MAX_FPM`] (§4.2.9).
pub const STABLE_MAX_FPM: f64 = 300.0;
pub const CLIMB_MIN_FPM: f64 = 200.0;
pub const CLIMB_MAX_FPM: f64 = 8_000.0;
/// Turn when the transversal acceleration of the reference is over this, m/s^2 (§4.2.14).
pub const TURN_ACC_MPS2: f64 = 1.5;
/// Reference speed under which the track angle is not scored, m/s.
pub const MIN_ANGLE_SPEED_MPS: f64 = 1.0;
/// R10 limit 0.1%; R11 limits: 99.9% stable at 200 ft and 98.5% climbing at 300 ft.
pub const ALT_WRONG_MAX: f64 = 0.001;
pub const ALT_STABLE_MIN: f64 = 0.999;
pub const ALT_CLIMB_MIN: f64 = 0.985;
/// R5 limit (Recommended) 0.03%; R6 limit (Recommended) 0.3 s RMS.
pub const CORR_MAX: f64 = 0.0003;
pub const PROX_RMS_MAX_S: f64 = 0.3;
/// R16 limits, ft/min: stable and climbing (Mandatory, the same at 3 NM and 5 NM).
pub const RATE_RMS_MAX_FPM: [f64; 2] = [250.0, 500.0];
/// R17 limits, m/s, straight and turn: 3 NM Recommended 4 and 8; 3 NM Mandatory 6 and 11.
pub const SPEED_RMS_MAX_MPS: [f64; 2] = [4.0, 8.0];
/// R18 limits, degrees, straight and turn (Mandatory; no Recommended value).
pub const ANGLE_RMS_MAX_DEG: [f64; 2] = [10.0, 25.0];
/// R7 limit: probability of update of pressure altitude with a correct value, global, 96%.
pub const PUC_ALT_MIN: f64 = 0.96;
/// R14 limit (Recommended): identity correct, per flight, above 98%.
pub const PUC_ID_MIN: f64 = 0.98;

/// Count and RMS of a set of errors. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rms {
    pub n: u64,
    pub rms: f64,
}

/// Running sum of squares behind an [`Rms`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SumSq {
    n: u64,
    sq: f64,
}

impl SumSq {
    pub(crate) fn add(&mut self, e: f64) {
        if e.is_finite() {
            self.n += 1;
            self.sq += e * e;
        }
    }

    pub(crate) fn rms(self) -> Rms {
        Rms {
            n: self.n,
            rms: if self.n == 0 {
                0.0
            } else {
                oa_ieee::sqrt(self.sq / self.n as f64)
            },
        }
    }
}

/// R5 for one service. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Corr {
    /// Tracked samples, and those in a series of at least [`CORR_MIN_RUN`].
    pub samples: u64,
    pub in_series: u64,
}

/// R11 for one class of flight. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AltClass {
    pub n: u64,
    pub within_200: u64,
    pub within_300: u64,
}

/// Probability of update of a correct data item (§4.2.2.1.2), for one item and service. Plain
/// data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Puc {
    /// Flights with a portion holding a valid report.
    pub flights: u64,
    /// Portions with a valid report (NR) and with a correct data item (NC), all flights.
    pub nr: u64,
    pub nc: u64,
    /// Lowest flight, and flights above [`PUC_ID_MIN`] (R14 per flight) or at 96%.
    pub pu_min: f64,
    pub meeting: u64,
}

/// The data-item metrics of one run. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DataItems {
    /// R5 at 926 m (5 NM service) and at 555 m (3 NM).
    pub corr: [Corr; 2],
    /// R6 for the 5 NM and the 3 NM service, and the pairs whose distance was computed.
    pub prox: [Rms; 2],
    pub prox_pairs: u64,
    /// R10: altitude reports, and those over [`ALT_TOL_FT`] from the reference.
    pub alt_valid: u64,
    pub alt_wrong: u64,
    /// R11: stable, then climbing or descending.
    pub alt_class: [AltClass; 2],
    /// R16, R17, R18: stable or straight first, then climbing or turning.
    pub rate: [Rms; 2],
    pub speed: [Rms; 2],
    pub angle: [Rms; 2],
    /// R7 (altitude) and R14 (identity), for the 5 NM and the 3 NM service.
    pub puc_alt: [Puc; 2],
    pub puc_id: [Puc; 2],
}

/// The reference at one time. Plain data (A1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct RefState {
    pub alt_ft: f64,
    pub rate_fpm: f64,
    pub speed_mps: f64,
    pub angle_deg: f64,
    /// Transversal acceleration, m/s^2; NaN when it cannot be formed.
    pub acc_mps2: f64,
}

/// One flight's truth samples in the plane of its first sample.
pub(crate) struct FlightRef {
    t: Vec<i64>,
    e: Vec<f64>,
    n: Vec<f64>,
    alt: Vec<f64>,
    /// Sample `k` continues sample `k - 1` (same life segment).
    cont: Vec<bool>,
}

impl FlightRef {
    pub(crate) fn new(pts: &[&GridPt]) -> Self {
        let mut r = FlightRef {
            t: Vec::new(),
            e: Vec::new(),
            n: Vec::new(),
            alt: Vec::new(),
            cont: Vec::new(),
        };
        let Some(first) = pts.first() else { return r };
        let f = frame_new(first.lat_deg, first.lon_deg);
        for g in pts {
            let (e, n) = project(&f, g.lat_deg, g.lon_deg);
            r.t.push(g.t_ns);
            r.e.push(e);
            r.n.push(n);
            r.alt.push(g.alt_ft);
            r.cont.push(!g.seg_start);
        }
        r
    }

    /// Velocity (east, north, m/s) and rate (ft/min) of the step `k -> k + 1`.
    fn step(&self, k: usize) -> Option<(f64, f64, f64)> {
        if !*self.cont.get(k + 1)? {
            return None;
        }
        let dt = (self.t.get(k + 1)? - self.t.get(k)?) as f64 / 1e9;
        if dt <= 0.0 {
            return None;
        }
        let ve = (self.e.get(k + 1)? - self.e.get(k)?) / dt;
        let vn = (self.n.get(k + 1)? - self.n.get(k)?) / dt;
        let rate = (self.alt.get(k + 1)? - self.alt.get(k)?) / dt * 60.0;
        Some((ve, vn, rate))
    }

    /// The step `k -> k + 1` as a unit direction and speed for the error split at sample `k`.
    pub(crate) fn heading_at_sample(&self, k: usize) -> Option<(f64, f64)> {
        let (ve, vn, _) = self.step(k).or_else(|| self.step(k.checked_sub(1)?))?;
        let s = oa_math::hypot(ve, vn);
        (s > 0.0).then_some((ve / s, vn / s))
    }

    /// The reference at `t`, or `None` outside a run of samples.
    pub(crate) fn at(&self, t: i64) -> Option<RefState> {
        let k = self.t.partition_point(|&x| x <= t).checked_sub(1)?;
        let (ve, vn, rate) = self.step(k)?;
        let (t0, t1) = (*self.t.get(k)?, *self.t.get(k + 1)?);
        let w = (t - t0) as f64 / (t1 - t0) as f64;
        let (a0, a1) = (*self.alt.get(k)?, *self.alt.get(k + 1)?);
        let speed = oa_math::hypot(ve, vn);
        // Acceleration across the velocity: from the step before, else the step after.
        let acc = k
            .checked_sub(1)
            .and_then(|p| self.step(p).map(|(ae, an, _)| (ve - ae, vn - an, t1 - t0)))
            .or_else(|| {
                self.step(k + 1)
                    .map(|(be, bn, _)| (be - ve, bn - vn, t1 - t0))
            })
            .map_or(f64::NAN, |(de, dn, dt)| {
                // At a speed of zero this is 0 / 0, which is the NaN of "cannot be formed".
                (de * vn - dn * ve).abs() / speed / (dt as f64 / 1e9)
            });
        Some(RefState {
            alt_ft: a0 + (a1 - a0) * w,
            rate_fpm: rate,
            speed_mps: speed,
            angle_deg: oa_math::atan2(ve, vn).to_degrees(),
            acc_mps2: acc,
        })
    }
}

fn wrap_deg(d: f64) -> f64 {
    let x = d % 360.0;
    if x > 180.0 {
        x - 360.0
    } else if x < -180.0 {
        x + 360.0
    } else {
        x
    }
}

/// Whether a row has a usable altitude.
pub(crate) fn row_alt(out: &TrackOutput, r: usize) -> Option<f64> {
    if out.flags.get(r)? & O_HAS_ALT == 0 {
        return None;
    }
    let a = f64::from(*out.alt_ft.get(r)?);
    a.is_finite().then_some(a)
}

/// The non-tick rows of `ix` in `(lo, hi]`.
pub(crate) fn rows_in<'a>(
    out: &'a TrackOutput,
    ix: &'a [usize],
    lo: i64,
    hi: i64,
) -> impl Iterator<Item = usize> + 'a {
    let at = move |r: usize| out.t_ns.get(r).copied().unwrap_or(i64::MAX);
    let a = ix.partition_point(|&r| at(r) <= lo);
    let b = ix.partition_point(|&r| at(r) <= hi);
    ix.get(a..b)
        .unwrap_or(&[])
        .iter()
        .copied()
        .filter(move |&r| out.flags.get(r).is_some_and(|f| f & O_TICK == 0))
}

/// Tallies of the row-level metrics, folded into [`DataItems`] at the end.
#[derive(Default)]
pub(crate) struct RowAcc {
    alt_valid: u64,
    alt_wrong: u64,
    alt_class: [AltClass; 2],
    rate: [SumSq; 2],
    speed: [SumSq; 2],
    angle: [SumSq; 2],
}

impl RowAcc {
    /// One report of a tracked flight against the reference at its time.
    fn row(&mut self, out: &TrackOutput, r: usize, rf: &RefState) {
        if let Some(a) = row_alt(out, r) {
            self.alt_valid += 1;
            let err = (a - rf.alt_ft).abs();
            self.alt_wrong += u64::from(err > ALT_TOL_FT);
            let abs_rate = rf.rate_fpm.abs();
            let classes = [
                abs_rate <= STABLE_MAX_FPM,
                (CLIMB_MIN_FPM..=CLIMB_MAX_FPM).contains(&abs_rate),
            ];
            for (c, on) in self.alt_class.iter_mut().zip(classes) {
                if on {
                    c.n += 1;
                    c.within_200 += u64::from(err <= ALT_TOL_FT);
                    c.within_300 += u64::from(err <= ALT_TOL_VSM2_FT);
                }
            }
            let rate = f64::from(out.vrate_fpm.get(r).copied().unwrap_or(f32::NAN));
            for (s, on) in self.rate.iter_mut().zip(classes) {
                if on {
                    s.add(rate - rf.rate_fpm);
                }
            }
        }
        let (Some(&ve), Some(&vn)) = (out.vel_east_mps.get(r), out.vel_north_mps.get(r)) else {
            return;
        };
        if rf.acc_mps2.is_nan() {
            return;
        }
        let k = usize::from(rf.acc_mps2 > TURN_ACC_MPS2);
        let (ve, vn) = (f64::from(ve), f64::from(vn));
        if let Some(s) = self.speed.get_mut(k) {
            s.add(oa_math::hypot(ve, vn) - rf.speed_mps);
        }
        if rf.speed_mps >= MIN_ANGLE_SPEED_MPS {
            if let Some(s) = self.angle.get_mut(k) {
                s.add(wrap_deg(oa_math::atan2(ve, vn).to_degrees() - rf.angle_deg));
            }
        }
    }
}

/// R10, R11, R16, R17 and R18 of one flight: the reports of its primary track in each period.
pub(crate) fn flight_rows(
    out: &TrackOutput,
    keys: &BTreeMap<u32, Vec<usize>>,
    pts: &[&GridPt],
    fref: &FlightRef,
    step_ns: i64,
    acc: &mut RowAcc,
) {
    for g in pts {
        let Some(ix) = g.key.and_then(|k| keys.get(&k)) else {
            continue;
        };
        for r in rows_in(out, ix, g.t_ns.saturating_sub(step_ns), g.t_ns) {
            let Some(rt) = out.t_ns.get(r) else { continue };
            if let Some(rf) = fref.at(*rt) {
                acc.row(out, r, &rf);
            }
        }
    }
}

/// R5 of one flight at the thresholds of [`CORR_THRESHOLDS_M`].
pub(crate) fn flight_corr(pts: &[&GridPt], fref: &FlightRef, corr: &mut [Corr; 2]) {
    for (c, thr) in corr.iter_mut().zip(CORR_THRESHOLDS_M) {
        // Per sample: tracked, and the directions held (ahead, backward, right, left).
        let marks: Vec<Option<[bool; 4]>> = pts
            .iter()
            .enumerate()
            .map(|(k, g)| {
                g.key?;
                let (hx, hy) = fref.heading_at_sample(k)?;
                let (along, across) = (
                    g.err_e_m * hx + g.err_n_m * hy,
                    g.err_e_m * hy - g.err_n_m * hx,
                );
                Some([along > thr, along < -thr, across > thr, across < -thr])
            })
            .collect();
        c.samples += marks.iter().flatten().count() as u64;
        let mut involved = vec![false; marks.len()];
        for dir in 0..4 {
            let mut start: Option<usize> = None;
            for k in 0..=marks.len() {
                let held = marks
                    .get(k)
                    .copied()
                    .flatten()
                    .is_some_and(|m| m.get(dir).copied() == Some(true));
                let broken = pts.get(k).is_none_or(|g| g.seg_start);
                if held && !broken && start.is_some() {
                    continue;
                }
                if let Some(s) = start.take() {
                    if k - s >= CORR_MIN_RUN {
                        involved.iter_mut().take(k).skip(s).for_each(|v| *v = true);
                    }
                }
                if held {
                    start = Some(k);
                }
            }
        }
        c.in_series += involved.iter().filter(|&&v| v).count() as u64;
    }
}

/// R6 at one scoring time: `rows` is, per tracked aircraft, its truth position and the time of its
/// latest report in the period. Adds to the sums of the two services and returns the number of
/// pairs whose distance was computed (those inside the latitude band), the cost of the step.
pub(crate) fn proximity(rows: &[(f64, f64, i64)], sums: &mut [SumSq; 2]) -> u64 {
    let mut examined = 0;
    let mut by_lat: Vec<&(f64, f64, i64)> = rows.iter().collect();
    by_lat.sort_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0).then(a.2.cmp(&b.2)));
    for (i, a) in by_lat.iter().enumerate() {
        let f = frame_new(a.0, a.1);
        for b in by_lat.iter().skip(i + 1) {
            // The band only skips pairs that are too far apart anyway; the distance tests below
            // decide. A pair at exactly the band's edge is still examined (see the tests).
            if b.0 - a.0 > PROX_BAND_DEG {
                break;
            }
            examined += 1;
            let (e, n) = project(&f, b.0, b.1);
            let d = oa_math::hypot(e, n);
            let dt = a.2.abs_diff(b.2) as i64;
            for ((s, lim), mi) in sums.iter_mut().zip(PROX_M).zip(PROX_MI_NS) {
                if d < lim && dt < mi / 2 {
                    s.add(dt as f64 / 1e9);
                }
            }
        }
    }
    examined
}

impl RowAcc {
    /// Folds the row tallies into `items`.
    pub(crate) fn finish(self, items: &mut DataItems) {
        items.alt_valid = self.alt_valid;
        items.alt_wrong = self.alt_wrong;
        items.alt_class = self.alt_class;
        for k in 0..2 {
            for (dst, src) in [
                (&mut items.rate, &self.rate),
                (&mut items.speed, &self.speed),
                (&mut items.angle, &self.angle),
            ] {
                if let (Some(d), Some(s)) = (dst.get_mut(k), src.get(k)) {
                    *d = s.rms();
                }
            }
        }
    }
}

fn verdict(ok: bool) -> &'static str {
    if ok {
        "PASS"
    } else {
        "FAIL"
    }
}

fn pct(n: u64, d: u64) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64 * 100.0
    }
}

impl DataItems {
    /// The block's lines for these metrics, one per metric, each starting with four spaces and
    /// ending with a newline. A metric with nothing to compare says "not measured".
    pub fn render(&self) -> String {
        let svc = ["5 NM", "3 NM"];
        let mut s = String::new();
        for ((c, name), thr) in self.corr.iter().zip(svc).zip(CORR_THRESHOLDS_M) {
            s += &format!(
                "    correlated errors (R5) at {thr:.0} m ({name}): {} of {} samples in a series of {CORR_MIN_RUN} or more = {:.4}% (limit {:.2}%) {}\n",
                c.in_series,
                c.samples,
                pct(c.in_series, c.samples),
                CORR_MAX * 100.0,
                verdict(c.in_series as f64 <= CORR_MAX * c.samples as f64)
            );
        }
        for (p, name) in self.prox.iter().zip(svc) {
            s += &if p.n == 0 {
                format!("    relative time of applicability (R6) at {name}: not measured (no pair in proximity)\n")
            } else {
                format!(
                    "    relative time of applicability (R6) at {name}: {} pairs, RMS {:.3} s (limit {PROX_RMS_MAX_S:.1} s) {}\n",
                    p.n,
                    p.rms,
                    verdict(p.rms <= PROX_RMS_MAX_S)
                )
            };
        }
        s += &format!(
            "    pairs examined for R6 (latitude band {PROX_BAND_DEG} degrees): {}\n",
            self.prox_pairs
        );
        for (p, name) in self.puc_alt.iter().zip(svc) {
            s += &puc_line(
                "pressure altitude with correct value (R7)",
                p,
                name,
                PUC_ALT_MIN,
                "global",
                96.0,
            );
        }
        for (p, name) in self.puc_id.iter().zip(svc) {
            s += &puc_line(
                "aircraft identity with correct value (R14)",
                p,
                name,
                PUC_ID_MIN,
                "per flight",
                98.0,
            );
        }
        s += &if self.alt_valid == 0 {
            "    incorrect pressure altitude (R10): not measured (no altitude report)\n".to_string()
        } else {
            format!(
                "    incorrect pressure altitude (R10): {} of {} reports over {ALT_TOL_FT:.0} ft = {:.4}% (limit {:.1}%) {}\n",
                self.alt_wrong,
                self.alt_valid,
                pct(self.alt_wrong, self.alt_valid),
                ALT_WRONG_MAX * 100.0,
                verdict(self.alt_wrong as f64 <= ALT_WRONG_MAX * self.alt_valid as f64)
            )
        };
        let names = ["stable", "climbing or descending"];
        for (k, (c, name)) in self.alt_class.iter().zip(names).enumerate() {
            let (tol, within, min) = if k == 0 {
                (ALT_TOL_FT, c.within_200, ALT_STABLE_MIN)
            } else {
                (ALT_TOL_VSM2_FT, c.within_300, ALT_CLIMB_MIN)
            };
            s += &if c.n == 0 {
                format!("    pressure altitude error (R11), {name}: not measured\n")
            } else {
                format!(
                    "    pressure altitude error (R11), {name}: {} reports, within {tol:.0} ft {:.3}% (limit {:.1}%) {}\n",
                    c.n,
                    pct(within, c.n),
                    min * 100.0,
                    verdict(within as f64 >= min * c.n as f64)
                )
            };
        }
        s += &rms_lines(
            "rate of climb/descent error (R16)",
            "ft/min",
            ["stable", "climbing or descending"],
            &self.rate,
            RATE_RMS_MAX_FPM,
        );
        s += &rms_lines(
            "track speed error (R17)",
            "m/s",
            ["straight", "turn"],
            &self.speed,
            SPEED_RMS_MAX_MPS,
        );
        s += &rms_lines(
            "track angle error (R18)",
            "degrees",
            ["straight", "turn"],
            &self.angle,
            ANGLE_RMS_MAX_DEG,
        );
        s
    }
}

fn puc_line(what: &str, p: &Puc, name: &str, min: f64, level: &str, limit_pct: f64) -> String {
    if p.nr == 0 {
        return format!("    probability of update of {what} at {name}: not measured\n");
    }
    let global = pct(p.nc, p.nr);
    let ok = if level == "global" {
        p.nc as f64 >= min * p.nr as f64 - 1e-9
    } else {
        p.meeting == p.flights
    };
    format!(
        "    probability of update of {what} at {name}: {} flights, global {global:.2}% ({} of {} portions), lowest flight {:.2}%, {} flights at or above {limit_pct:.0}% (limit {level}) {}\n",
        p.flights,
        p.nc,
        p.nr,
        p.pu_min * 100.0,
        p.meeting,
        verdict(ok)
    )
}

fn rms_lines(what: &str, unit: &str, names: [&str; 2], v: &[Rms; 2], lim: [f64; 2]) -> String {
    let mut s = String::new();
    for ((r, name), l) in v.iter().zip(names).zip(lim) {
        s += &if r.n == 0 {
            format!("    {what}, {name}: not measured\n")
        } else {
            format!(
                "    {what}, {name}: {} reports, RMS {:.2} {unit} (limit {l:.0} {unit}) {}\n",
                r.n,
                r.rms,
                verdict(r.rms <= l)
            )
        };
    }
    s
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

    const D: f64 = 0.001;

    /// A truth sample `t` seconds in, `x` and `y` steps of 0.001 degrees east and north of the origin.
    fn gp(t: i64, x: f64, y: f64, alt: f64, err: (f64, f64), seg_start: bool) -> GridPt {
        GridPt {
            id: 1,
            t_ns: t * 1_000_000_000,
            key: Some(1),
            dist_m: 0.0,
            lat_deg: y * D,
            lon_deg: x * D,
            alt_ft: alt,
            err_e_m: err.0,
            err_n_m: err.1,
            seg_start,
            cl_lo: 0,
            cl_hi: 0,
        }
    }

    fn flight(steps: &[(f64, f64)], err: (f64, f64)) -> Vec<GridPt> {
        steps
            .iter()
            .enumerate()
            .map(|(k, &(x, y))| gp(6 * k as i64, x, y, 0.0, err, k == 0))
            .collect()
    }

    fn xy(a: &GridPt, b: &GridPt) -> (f64, f64) {
        let f = frame_new(0.0, 0.0);
        let (e0, n0) = project(&f, a.lat_deg, a.lon_deg);
        let (e1, n1) = project(&f, b.lat_deg, b.lon_deg);
        ((e1 - e0) / 6.0, (n1 - n0) / 6.0)
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-6 * b.abs().max(1.0), "{a} != {b}");
    }

    // Transversal acceleration of §4.2.14 as the module comment states it: the change of velocity
    // `d` taken across the velocity `cur`, per step.
    fn across(d: (f64, f64), cur: (f64, f64)) -> f64 {
        (d.0 * cur.1 - d.1 * cur.0).abs() / cur.0.hypot(cur.1) / 6.0
    }

    fn change(prev: (f64, f64), cur: (f64, f64)) -> (f64, f64) {
        (cur.0 - prev.0, cur.1 - prev.1)
    }

    #[test]
    fn wrap_deg_folds_to_half_a_turn() {
        for (d, want) in [
            (0.0, 0.0),
            (190.0, -170.0),
            (-190.0, 170.0),
            (180.0, 180.0),
            (-180.0, -180.0),
            (181.0, -179.0),
            (-181.0, 179.0),
            (540.0, 180.0),
            (-540.0, -180.0),
            (360.0, 0.0),
            (-725.0, -5.0),
        ] {
            near(wrap_deg(d), want);
        }
    }

    #[test]
    fn the_reference_interpolates_altitude_and_takes_velocity_rate_and_acceleration_from_the_steps()
    {
        let mut pts = flight(
            &[(0.0, 0.0), (2.0, 1.0), (3.0, 4.0), (4.0, 6.0)],
            (0.0, 0.0),
        );
        for (g, a) in pts.iter_mut().zip([1000.0, 1100.0, 1100.0, 900.0]) {
            g.alt_ft = a;
        }
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        let v: Vec<(f64, f64)> = (0..3).map(|k| xy(&pts[k], &pts[k + 1])).collect();
        // First step: no step before, so the acceleration comes from the step after.
        let r = fr.at(3_000_000_000).unwrap();
        near(r.alt_ft, 1050.0);
        near(r.rate_fpm, 1000.0);
        near(r.speed_mps, v[0].0.hypot(v[0].1));
        near(r.angle_deg, v[0].0.atan2(v[0].1).to_degrees());
        near(r.acc_mps2, across(change(v[0], v[1]), v[0]));
        // Middle step: from the step before.
        let r = fr.at(9_000_000_000).unwrap();
        near(r.alt_ft, 1100.0);
        near(r.rate_fpm, 0.0);
        near(r.acc_mps2, across(change(v[0], v[1]), v[1]));
        // Last step, a quarter of the way: altitude falls, the rate is negative.
        let r = fr.at(13_500_000_000).unwrap();
        near(r.alt_ft, 1050.0);
        near(r.rate_fpm, -2000.0);
        near(r.acc_mps2, across(change(v[1], v[2]), v[2]));
        // On a sample, at the end and before the start.
        near(fr.at(12_000_000_000).unwrap().alt_ft, 1100.0);
        assert!(fr.at(18_000_000_000).is_none());
        assert!(fr.at(-1).is_none());
    }

    #[test]
    fn the_fallback_acceleration_does_not_depend_on_the_clock_origin() {
        let mut pts = flight(&[(0.0, 0.0), (2.0, 1.0), (3.0, 4.0)], (0.0, 0.0));
        for g in &mut pts {
            g.t_ns += 1_000_000_000_000;
        }
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        let v: Vec<(f64, f64)> = (0..2).map(|k| xy(&pts[k], &pts[k + 1])).collect();
        let r = fr.at(1_000_003_000_000_000 - 999_000_000_000_000).unwrap();
        near(r.acc_mps2, across(change(v[0], v[1]), v[0]));
    }

    #[test]
    fn a_new_life_segment_breaks_the_reference() {
        let mut pts = flight(
            &[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (3.0, 0.0)],
            (0.0, 0.0),
        );
        pts[2].seg_start = true;
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        assert!(fr.at(9_000_000_000).is_none());
        assert!(fr.at(3_000_000_000).is_some());
        // Neither neighbouring step continues it, so no acceleration can be formed.
        assert!(fr.at(3_000_000_000).unwrap().acc_mps2.is_nan());
    }

    #[test]
    fn a_stationary_reference_has_no_heading_and_no_acceleration() {
        let pts = flight(&[(1.0, 1.0), (1.0, 1.0), (1.0, 1.0)], (0.0, 0.0));
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        assert!(fr.heading_at_sample(0).is_none());
        assert!(fr.at(3_000_000_000).unwrap().acc_mps2.is_nan());
    }

    #[test]
    fn the_heading_is_the_unit_step_with_the_step_before_for_the_last_sample() {
        let pts = flight(&[(0.0, 0.0), (3.0, 4.0), (6.0, 8.0)], (0.0, 0.0));
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        for k in 0..3 {
            let (hx, hy) = fr.heading_at_sample(k).unwrap();
            near(hx, 0.6);
            near(hy, 0.8);
        }
        let west = flight(&[(0.0, 0.0), (-1.0, 0.0)], (0.0, 0.0));
        let refs: Vec<&GridPt> = west.iter().collect();
        let (hx, hy) = FlightRef::new(&refs).heading_at_sample(0).unwrap();
        assert_eq!((hx, hy), (-1.0, 0.0));
        let south = flight(&[(0.0, 0.0), (0.0, -1.0)], (0.0, 0.0));
        let refs: Vec<&GridPt> = south.iter().collect();
        let (hx, hy) = FlightRef::new(&refs).heading_at_sample(0).unwrap();
        assert_eq!((hx, hy), (0.0, -1.0));
        let mut cut = flight(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)], (0.0, 0.0));
        cut[1].seg_start = true;
        let refs: Vec<&GridPt> = cut.iter().collect();
        assert!(FlightRef::new(&refs).heading_at_sample(0).is_none());
    }

    /// Samples in a series of R5 at 555 m for a run of tracked samples with these errors.
    fn series(steps: &[(f64, f64)], errs: &[(f64, f64)]) -> (u64, u64) {
        let mut pts = flight(steps, (0.0, 0.0));
        for (g, e) in pts.iter_mut().zip(errs) {
            g.err_e_m = e.0;
            g.err_n_m = e.1;
        }
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        let mut c = [Corr::default(); 2];
        flight_corr(&refs, &fr, &mut c);
        (c[1].samples, c[1].in_series)
    }

    const EAST: [(f64, f64); 4] = [(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (3.0, 0.0)];
    const DIAG: [(f64, f64); 4] = [(0.0, 0.0), (3.0, 4.0), (6.0, 8.0), (9.0, 12.0)];

    #[test]
    fn a_series_needs_three_samples_one_direction_and_an_error_over_the_threshold() {
        // On a heading of (0.6, 0.8): ahead and behind alternate (no series), all ahead (series).
        let p = (1000.0, 0.0);
        let q = (0.0, 1000.0);
        assert_eq!(series(&DIAG, &[p, q, p, q]), (4, 4));
        assert_eq!(series(&DIAG, &[p, (-p.0, -p.1), p, (-p.0, -p.1)]), (4, 0));
        // Quiet errors, each component under its threshold: no series.
        assert_eq!(series(&DIAG, &[(555.0, 0.0); 4]), (4, 0));
        assert_eq!(series(&DIAG, &[(554.9, 0.0); 4]), (4, 0));
        assert_eq!(series(&DIAG, &[(0.0, -600.0); 4]), (4, 0));
        // Across the heading: right, then three to the right in a row; left is the other sign.
        let s = (800.0, -600.0);
        assert_eq!(series(&DIAG, &[s, s, s, (0.0, 0.0)]), (4, 3));
        assert_eq!(
            series(
                &DIAG,
                &[(-s.0, -s.1), (-s.0, -s.1), (-s.0, -s.1), (0.0, 0.0)]
            ),
            (4, 3)
        );
        assert_eq!(series(&DIAG, &[s, s, (-s.0, -s.1), (-s.0, -s.1)]), (4, 0));
    }

    #[test]
    fn the_threshold_itself_is_not_over_it_in_any_direction() {
        // Heading east: along is the east error, across is minus the north error.
        for e in [(555.0, 0.0), (-555.0, 0.0), (0.0, 555.0), (0.0, -555.0)] {
            assert_eq!(series(&EAST, &[e; 4]), (4, 0), "{e:?}");
        }
        for e in [(555.1, 0.0), (-555.1, 0.0), (0.0, 555.1), (0.0, -555.1)] {
            assert_eq!(series(&EAST, &[e; 4]), (4, 4), "{e:?}");
        }
        // Three in a row is a series, two is not, and an untracked sample ends a run.
        assert_eq!(
            series(
                &EAST,
                &[(600.0, 0.0), (600.0, 0.0), (0.0, 0.0), (600.0, 0.0)]
            ),
            (4, 0)
        );
        assert_eq!(
            series(
                &EAST,
                &[(600.0, 0.0), (600.0, 0.0), (600.0, 0.0), (0.0, 0.0)]
            ),
            (4, 3)
        );
    }

    #[test]
    fn a_new_life_segment_ends_a_series() {
        let mut pts = flight(&EAST, (600.0, 0.0));
        pts[2].seg_start = true;
        let refs: Vec<&GridPt> = pts.iter().collect();
        let fr = FlightRef::new(&refs);
        let mut c = [Corr::default(); 2];
        flight_corr(&refs, &fr, &mut c);
        assert_eq!(c[1].in_series, 0);
        // The 926 m threshold is the other service's: 600 m is under it.
        assert_eq!(c[0].in_series, 0);
    }

    #[test]
    fn the_acceleration_split_is_at_one_and_a_half_metres_per_second_squared() {
        let mut out = TrackOutput::default();
        out.t_ns.push(0);
        out.flags.push(O_HAS_ALT);
        out.alt_ft.push(1000.0);
        out.vrate_fpm.push(0.0);
        out.vel_east_mps.push(10.0);
        out.vel_north_mps.push(0.0);
        let rf = |acc: f64| RefState {
            alt_ft: 1000.0,
            rate_fpm: 0.0,
            speed_mps: 10.0,
            angle_deg: 90.0,
            acc_mps2: acc,
        };
        for (acc, k) in [(1.5, 0), (1.5000001, 1), (0.0, 0), (3.0, 1)] {
            let mut a = RowAcc::default();
            a.row(&out, 0, &rf(acc));
            assert_eq!(
                [a.speed[0].n, a.speed[1].n],
                if k == 0 { [1, 0] } else { [0, 1] },
                "{acc}"
            );
        }
        let mut a = RowAcc::default();
        a.row(&out, 0, &rf(f64::NAN));
        assert_eq!([a.speed[0].n, a.speed[1].n], [0, 0]);
        // A row without the altitude flag has no altitude, whatever the column holds.
        assert_eq!(row_alt(&out, 0), Some(1000.0));
        out.flags[0] = 0;
        assert_eq!(row_alt(&out, 0), None);
        assert_eq!(row_alt(&out, 5), None);
    }

    fn prox_rows(rows: &[(f64, f64)]) -> (u64, [SumSq; 2]) {
        let rows: Vec<(f64, f64, i64)> = rows.iter().map(|&(la, lo)| (la, lo, 0)).collect();
        let mut sums = [SumSq::default(); 2];
        (proximity(&rows, &mut sums), sums)
    }

    #[test]
    fn a_pair_exactly_at_the_latitude_band_is_examined_and_one_past_it_is_not() {
        // 0.0 and PROX_BAND_DEG differ by exactly the band (the first is zero).
        let (n, _) = prox_rows(&[(0.0, 0.0), (PROX_BAND_DEG, 0.0), (0.4, 0.0)]);
        assert_eq!(n, 1);
        let (n, _) = prox_rows(&[(0.0, 0.0), (0.171875, 0.0)]);
        assert_eq!(n, 0);
        let (n, _) = prox_rows(&[(0.0, 0.0), (0.125, 0.0), (0.25, 0.0)]);
        assert_eq!(n, 2);
    }

    /// The smallest longitude east of the origin on the equator whose projected distance is not
    /// under `lim`, found by bisection over the bit patterns of the floats.
    fn lon_reaching(lim: f64) -> f64 {
        let f = frame_new(0.0, 0.0);
        let d = |lon: f64| {
            let (e, n) = project(&f, 0.0, lon);
            oa_math::hypot(e, n)
        };
        let (mut lo, mut hi) = (0.05f64.to_bits(), 0.2f64.to_bits());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if d(f64::from_bits(mid)) < lim {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        f64::from_bits(hi)
    }

    #[test]
    fn a_pair_at_exactly_the_radius_is_not_within_it() {
        for (k, lim) in PROX_M.into_iter().enumerate() {
            let lon = lon_reaching(lim);
            let f = frame_new(0.0, 0.0);
            let (e, n) = project(&f, 0.0, lon);
            // The search finds a point whose distance is the radius to the last bit.
            assert_eq!(oa_math::hypot(e, n), lim);
            let (_, sums) = prox_rows(&[(0.0, 0.0), (0.0, lon)]);
            let counted: Vec<u64> = sums.iter().map(|s| s.rms().n).collect();
            // Within the larger radius for the smaller service only, and never at the radius itself.
            assert_eq!(
                counted,
                if k == 0 { vec![0, 0] } else { vec![1, 0] },
                "{lim}"
            );
        }
    }

    #[test]
    fn the_probability_of_update_line_passes_at_exactly_the_limit() {
        let p = |nc, nr, flights, meeting| Puc {
            flights,
            nr,
            nc,
            pu_min: 0.5,
            meeting,
        };
        let line = |p: &Puc, level| puc_line("x", p, "3 NM", 0.96, level, 96.0);
        assert!(line(&p(96, 100, 2, 2), "global").ends_with("PASS\n"));
        assert!(line(&p(95, 100, 2, 2), "global").ends_with("FAIL\n"));
        assert!(line(&p(100, 100, 2, 2), "global").ends_with("PASS\n"));
        assert!(line(&p(0, 100, 2, 2), "global").ends_with("FAIL\n"));
        assert!(line(&p(0, 100, 2, 2), "per flight").ends_with("PASS\n"));
        assert!(line(&p(100, 100, 2, 1), "per flight").ends_with("FAIL\n"));
        assert!(line(&p(0, 0, 0, 0), "global").ends_with("not measured\n"));
    }
}
