//! Two radars' plots on one radar-only track lie apart (RULESET E7). Core (pure).
//!
//! One aircraft seen by two radars gives two radars' plots that follow one path; two aircraft
//! joined into one track give each radar a path of its own, apart from the other's, whatever
//! Mode 3/A codes they squawk. The track's filter is left out of the comparison: this module
//! keeps, per radar-only track and radar, that radar's own last [`SPLIT_PLOTS`] applied plots
//! (time, east and north in a local frame in metres, and the plot's covariance), fits them with
//! a straight line over time (weighted least squares, each axis alone), and falls back to a
//! quadratic when the line's own chi-square is above the 1e-4 quantile for its degrees of
//! freedom. A radar whose quadratic is also bad gives no evidence (a turn too sharp for its
//! plots, or a track that is not one aircraft's path), judged on its own plots alone.
//!
//! **The test.** For each pair of radars with at least [`SPLIT_OVERLAP_PLOTS`] plots each inside
//! their common time span, both fits are evaluated at the middle of that span and the difference
//! is tested with a chi-square (2 degrees of freedom) on the covariance of the two fitted values
//! plus the two radars' registration bias covariances ([`bias_cov`], not divided by any count).
//! The fits' east-north cross terms are left out.
//!
//! **Raised** when some pair's statistic is above [`SPLIT_RAISE_CHI2`] (the 1e-4 quantile) on
//! [`SPLIT_PERSIST`] applied plots in a row. **Cleared** when [`SPLIT_CALM_PLOTS`] applied plots
//! in a row find no such pair, or at once when fewer than two radars have an applied plot on the
//! track in the last [`CODE_SILENT_SCANS`] of their scans, whether or not a plot arrives
//! ([`TrackSplit::expire`]). It never moves a plot, a gate or a position, and it reads no scoring
//! label.
//!
//! **The radar to free.** Of the pair with the largest statistic, the radar that first had a
//! plot applied to the track later is the one whose plots a caller that frees them leaves free
//! ([`TrackSplit::frees`]); the radar that built the track keeps it.
//!
//! **Rejected plots.** A plot that association gate-rejected or held as ambiguous, whose nearest
//! track is this one, is kept apart from the applied plots in a [`SplitEvidence`] of its own: per
//! radar, its residual against the track's prediction, and a run of such plots that lie apart
//! from the prediction (chi-square above [`SPLIT_RAISE_CHI2`]) and agree with one another
//! (chi-square of their difference not above it). The flag may rise on that evidence only when it
//! holds for [`SPLIT_REJECT_PLOTS`] plots in a row of one radar *and* a different radar has at
//! least [`SPLIT_OVERLAP_PLOTS`] applied plots on the track whose fit is good. The same
//! [`SPLIT_PERSIST`] and clearing rules apply, the flag is still set only by the caller after an
//! applied plot, and a rejected plot never changes the applied-plot record.
//!
//! **What this cannot see.** Two aircraft that no two radars both see on one track, and two
//! aircraft so close, or radars so far, that the difference of the fits is under the plot noise
//! and bias (the statistic then stays low, which is the honest answer). A raised flag means
//! "this track may be two aircraft"; no flag does not mean "one aircraft".
//!
//! Storage is fixed: [`SPLIT_RADAR_SLOTS`] radars per track, [`SPLIT_PLOTS`] plots each. A fifth
//! radar takes the place of the radar silent longest and the loss is reported.

use crate::core::code_conflict::CODE_SILENT_SCANS;

/// Plots of one radar kept for its fit.
pub const SPLIT_PLOTS: usize = 8;
/// Plots of each radar inside the common span that a pair needs before it is compared.
pub const SPLIT_OVERLAP_PLOTS: usize = 4;
/// Observations in a row above the threshold that raise the flag.
pub const SPLIT_PERSIST: u8 = 3;
/// Observations in a row without a pair that clear a raised flag.
pub const SPLIT_CALM_PLOTS: u8 = 3;
/// The chi-square (2 degrees of freedom) above which a pair counts as apart: the 1e-4 quantile.
pub const SPLIT_RAISE_CHI2: f64 = 18.4;
/// Rejected plots of one radar in a row, apart from the track and agreeing with one another, that
/// make evidence of a second object.
pub const SPLIT_REJECT_PLOTS: u8 = 3;
/// Tracks with rejected-plot evidence at once.
pub const SPLIT_EVIDENCE_MAX: usize = 1024;
/// Radars whose rejected plots are remembered per track.
pub const SPLIT_EVIDENCE_RADARS: usize = 2;
/// Radars remembered per track.
pub const SPLIT_RADAR_SLOTS: usize = 4;
/// Tracks with a record at once, whatever the tracker's capacity.
pub const SPLIT_RECORDS_MAX: usize = 4096;
/// The marker of a slot not in use.
const FREE_RADAR: u16 = u16::MAX;
const MS: i64 = 1_000_000;

/// The ordinary registration bias of a radar, whose covariance a pair carries whole (a fit over
/// more plots does not shrink it).
pub struct SplitBias {
    /// Range bias, metres (1 sigma).
    pub range_m: f64,
    /// Azimuth bias, degrees (1 sigma).
    pub az_deg: f64,
}
/// The biases the report test applies (up to 50 m and 0.05 degrees per radar). The repository
/// states no figure for what registration leaves behind, so these stand.
pub const SPLIT_BIAS: SplitBias = SplitBias {
    range_m: 50.0,
    az_deg: 0.05,
};

/// The covariance `[ee, en, nn]` in m^2 of a radar's bias at a plot of range `range_m` and
/// azimuth `az_deg` (degrees clockwise from north): the range bias along the beam and the azimuth
/// bias, times the range, across it.
pub fn bias_cov(range_m: f64, az_deg: f64) -> [f64; 3] {
    let az = az_deg.to_radians();
    let (s, c) = (oa_math::sin(az), oa_math::cos(az));
    let along = SPLIT_BIAS.range_m * SPLIT_BIAS.range_m;
    let across = range_m * SPLIT_BIAS.az_deg.to_radians();
    let across = across * across;
    // Along the beam (s, c); across it (c, -s).
    [
        along * s * s + across * c * c,
        (along - across) * s * c,
        along * c * c + across * s * s,
    ]
}

/// The 1e-4 upper quantile of chi-square with `dof` degrees of freedom (1 to 6).
fn chi2_limit(dof: usize) -> Option<f64> {
    match dof {
        1 => Some(15.14),
        2 => Some(18.42),
        3 => Some(21.11),
        4 => Some(23.51),
        5 => Some(25.74),
        6 => Some(27.86),
        _ => None,
    }
}

/// What an observation did to the track's flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitEdge {
    /// The flag is as it was.
    Same,
    /// The flag is now raised.
    Raised,
    /// The flag is now cleared.
    Cleared,
}

/// The result of one observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitObs {
    pub edge: SplitEdge,
    /// A radar's slot was taken over because all [`SPLIT_RADAR_SLOTS`] were in use.
    pub evicted: bool,
}

/// One applied plot: position in the record's local frame, metres, and covariances `[ee, en, nn]`,
/// m^2 (the plot's own and the radar's bias at the plot, [`bias_cov`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitPlot {
    pub east_m: f64,
    pub north_m: f64,
    pub cov: [f64; 3],
    pub bias: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PlotRec {
    /// Time, ms from the record's base.
    t_ms: i32,
    pos: [f32; 2],
    var: [f32; 2],
}

const BLANK_PLOT: PlotRec = PlotRec {
    t_ms: 0,
    pos: [0.0; 2],
    var: [0.0; 2],
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct RadarFit {
    radar: u16,
    /// Plots held (at most [`SPLIT_PLOTS`]), oldest first.
    len: u8,
    /// The order in which the radar first had a plot applied (the record's counter).
    born: u32,
    period_ms: u32,
    plots: [PlotRec; SPLIT_PLOTS],
    /// The radar's bias covariance at its newest plot, `[ee, en, nn]`.
    bias: [f32; 3],
}

const FREE_FIT: RadarFit = RadarFit {
    radar: FREE_RADAR,
    len: 0,
    born: 0,
    period_ms: 0,
    plots: [BLANK_PLOT; SPLIT_PLOTS],
    bias: [0.0; 3],
};

impl RadarFit {
    fn held(&self) -> &[PlotRec] {
        self.plots.get(..usize::from(self.len)).unwrap_or(&[])
    }

    fn first_ms(&self) -> i32 {
        self.held().first().map_or(i32::MAX, |p| p.t_ms)
    }

    fn last_ms(&self) -> i32 {
        self.held().last().map_or(i32::MIN, |p| p.t_ms)
    }

    fn inside(&self, lo: i32, hi: i32) -> usize {
        self.held()
            .iter()
            .filter(|p| p.t_ms >= lo && p.t_ms <= hi)
            .count()
    }
}

/// One rejected plot: its residual against the prediction of the track nearest it, and the
/// covariance of that residual, `[ee, en, nn]` in m^2 (the plot's, the prediction's and the
/// radar's bias, the caller's sum).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitReject {
    /// East and north of the plot from the predicted position, metres.
    pub resid_m: [f64; 2],
    pub cov: [f64; 3],
}

/// What one rejected plot did to its radar's run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectNote {
    /// The plot lies apart from the prediction and agrees with the run before it (or starts one);
    /// the run is now this many plots long (at most [`SPLIT_REJECT_PLOTS`]).
    Run(u8),
    /// The plot lies within the prediction's reach: the radar's run is ended.
    Near,
    /// A value that is not finite, a covariance that is not positive definite, or a scan period
    /// out of range: nothing is kept.
    Unusable,
    /// The plot is older than the radar's newest rejected plot: nothing is kept.
    OutOfOrder,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RejRec {
    resid: [f32; 2],
    cov: [f32; 3],
}

const BLANK_REJ: RejRec = RejRec {
    resid: [0.0; 2],
    cov: [0.0; 3],
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct RejRun {
    radar: u16,
    /// Plots in the run, oldest first in `recs`.
    n: u8,
    period_ms: u32,
    last_ns: i64,
    recs: [RejRec; SPLIT_REJECT_PLOTS as usize],
}

const FREE_RUN: RejRun = RejRun {
    radar: FREE_RADAR,
    n: 0,
    period_ms: 0,
    last_ns: i64::MIN,
    recs: [BLANK_REJ; SPLIT_REJECT_PLOTS as usize],
};

/// Whether the rejected plot `rej` agrees with the record `prev`: the chi-square of their
/// difference, on the sum of their covariances, is not above [`SPLIT_RAISE_CHI2`].
fn agrees_with(prev: &RejRec, rej: &SplitReject) -> bool {
    let d = [
        rej.resid_m[0] - f64::from(prev.resid[0]),
        rej.resid_m[1] - f64::from(prev.resid[1]),
    ];
    let c = [
        rej.cov[0] + f64::from(prev.cov[0]),
        rej.cov[1] + f64::from(prev.cov[1]),
        rej.cov[2] + f64::from(prev.cov[2]),
    ];
    quad_form(d, c).is_some_and(|chi2| chi2 <= SPLIT_RAISE_CHI2)
}

/// One track's rejected-plot evidence, per radar. Plain data (A7.2: cold, per track), kept apart
/// from the applied-plot record ([`TrackSplit`]), which a rejected plot never changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitEvidence {
    runs: [RejRun; SPLIT_EVIDENCE_RADARS],
}

impl Default for SplitEvidence {
    fn default() -> Self {
        Self::new()
    }
}

impl SplitEvidence {
    pub const fn new() -> Self {
        SplitEvidence {
            runs: [FREE_RUN; SPLIT_EVIDENCE_RADARS],
        }
    }

    /// The length of `radar`'s run of rejected plots (0 when it has none).
    pub fn run_of(&self, radar: u16) -> u8 {
        self.runs
            .iter()
            .find(|r| r.radar == radar)
            .map_or(0, |r| r.n)
    }

    /// Notes a plot of `radar` at `t_ns` that was rejected near the track. It counts toward a run
    /// when it lies apart from the prediction (chi-square above [`SPLIT_RAISE_CHI2`]) and agrees
    /// with the run's newest plot (the chi-square of their difference, on the sum of their
    /// covariances, not above it); one that lies apart but does not agree starts a run of its own;
    /// one that lies within reach ends the run. A run silent for more than
    /// [`CODE_SILENT_SCANS`] of the radar's scans starts again. The second value is whether
    /// another radar's run was taken over for want of a slot.
    pub fn note(
        &mut self,
        radar: u16,
        t_ns: i64,
        period_ns: i64,
        rej: &SplitReject,
    ) -> (RejectNote, bool) {
        let unusable = (RejectNote::Unusable, false);
        let finite = rej
            .resid_m
            .iter()
            .chain(rej.cov.iter())
            .all(|v| v.is_finite());
        let Some(period_ms) = u32::try_from(i64::div_euclid(period_ns, MS))
            .ok()
            .filter(|p| *p > 0)
        else {
            return unusable;
        };
        // A covariance that is not positive definite is refused by `quad_form` below.
        if radar == FREE_RADAR || !finite {
            return unusable;
        }
        let Some(apart) = quad_form(rej.resid_m, rej.cov) else {
            return unusable;
        };
        let mut evicted = false;
        let at = match self.runs.iter().position(|r| r.radar == radar) {
            Some(i) => i,
            None => match self.runs.iter().position(|r| r.radar == FREE_RADAR) {
                Some(i) => i,
                None => {
                    // The radar silent longest goes (the lowest radar on a tie).
                    evicted = true;
                    self.runs
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, r)| (r.last_ns, r.radar))
                        .map_or(0, |(i, _)| i)
                }
            },
        };
        let Some(run) = self.runs.get_mut(at) else {
            return unusable;
        };
        if run.radar != radar {
            *run = RejRun { radar, ..FREE_RUN };
        }
        if t_ns < run.last_ns {
            return (RejectNote::OutOfOrder, evicted);
        }
        let hold = i64::from(run.period_ms)
            .saturating_mul(CODE_SILENT_SCANS)
            .saturating_mul(MS);
        if t_ns.saturating_sub(run.last_ns) > hold {
            run.n = 0;
        }
        run.period_ms = period_ms;
        if apart <= SPLIT_RAISE_CHI2 {
            run.n = 0;
            run.last_ns = t_ns;
            return (RejectNote::Near, evicted);
        }
        let rec = RejRec {
            resid: rej.resid_m.map(|v| v as f32),
            cov: rej.cov.map(|v| v as f32),
        };
        let agrees = run.n > 0
            && run
                .recs
                .get(usize::from(run.n) - 1)
                .is_some_and(|prev| agrees_with(prev, rej));
        if agrees && run.n < SPLIT_REJECT_PLOTS {
            if let Some(slot) = run.recs.get_mut(usize::from(run.n)) {
                *slot = rec;
            }
            run.n += 1;
        } else if agrees {
            run.recs.copy_within(1.., 0);
            if let Some(last) = run.recs.last_mut() {
                *last = rec;
            }
        } else {
            run.recs = [BLANK_REJ; SPLIT_REJECT_PLOTS as usize];
            if let Some(first) = run.recs.first_mut() {
                *first = rec;
            }
            run.n = 1;
        }
        run.last_ns = t_ns;
        (RejectNote::Run(run.n), evicted)
    }

    /// Whether `radar` has a run of rejected plots that is not silent for more than
    /// [`CODE_SILENT_SCANS`] of the radar's scans at `now_ns`.
    pub fn has_fresh_run(&self, radar: u16, now_ns: i64) -> bool {
        self.runs.iter().any(|r| {
            let hold = i64::from(r.period_ms)
                .saturating_mul(CODE_SILENT_SCANS)
                .saturating_mul(MS);
            r.radar == radar && r.n > 0 && now_ns.saturating_sub(r.last_ns) <= hold
        })
    }

    /// Another track applied a plot of `radar` at `now_ns`, `rej` being its offset from this
    /// track's prediction. A plot that agrees with the newest plot of a fresh run of the radar
    /// is that object seen again, and that other track explains it: the run is dropped. True
    /// when it was.
    pub fn explain(&mut self, radar: u16, now_ns: i64, rej: &SplitReject) -> bool {
        if !self.has_fresh_run(radar, now_ns) {
            return false;
        }
        let Some(run) = self.runs.iter_mut().find(|r| r.radar == radar) else {
            return false;
        };
        let agrees = run
            .recs
            .get(usize::from(run.n) - 1)
            .is_some_and(|prev| agrees_with(prev, rej));
        if agrees {
            run.n = 0;
        }
        agrees
    }

    /// A plot of `radar` was applied to the track: the radar feeds the track, so its rejected
    /// plots no longer stand for a second object, and its run ends.
    pub fn applied(&mut self, radar: u16) {
        if let Some(run) = self.runs.iter_mut().find(|r| r.radar == radar) {
            run.n = 0;
        }
    }

    /// The radars whose run is [`SPLIT_REJECT_PLOTS`] long and not silent for more than
    /// [`CODE_SILENT_SCANS`] of their scans at `now_ns`, lowest radar first.
    fn full_runs(&self, now_ns: i64) -> impl Iterator<Item = u16> + '_ {
        let mut full: [u16; SPLIT_EVIDENCE_RADARS] = [FREE_RADAR; SPLIT_EVIDENCE_RADARS];
        for (slot, run) in full.iter_mut().zip(self.runs.iter()) {
            let hold = i64::from(run.period_ms)
                .saturating_mul(CODE_SILENT_SCANS)
                .saturating_mul(MS);
            if run.radar != FREE_RADAR
                && run.n >= SPLIT_REJECT_PLOTS
                && now_ns.saturating_sub(run.last_ns) <= hold
            {
                *slot = run.radar;
            }
        }
        full.sort_unstable();
        full.into_iter().filter(|r| *r != FREE_RADAR)
    }
}

/// One track's per-radar plot histories and flag state. Plain data (A7.2: cold, per track).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackSplit {
    base_ns: i64,
    /// The origin of the record's local frame, 1e-7 degrees (read only while `has_origin`).
    origin_e7: (i32, i32),
    has_origin: bool,
    slots: [RadarFit; SPLIT_RADAR_SLOTS],
    born: u32,
    active: bool,
    calm: u8,
    run: u8,
    freed: u16,
    /// The best pair statistic of each of the last [`SPLIT_PERSIST`] observations, oldest first.
    last_stats: [f64; 3],
}

impl Default for TrackSplit {
    fn default() -> Self {
        Self::new()
    }
}

/// `t_ns` in whole milliseconds from `base_ns`, if it fits.
fn offset_ms(base_ns: i64, t_ns: i64) -> Option<i32> {
    i32::try_from(i64::div_euclid(t_ns.checked_sub(base_ns)?, MS)).ok()
}

/// A fit of one axis: the value at the evaluation time and its variance.
type AxisFit = (f64, f64);

/// Weighted least squares of `pts` = (dt, value, variance) with a polynomial of `degree` (1 or 2)
/// in dt: (value at dt = 0, its variance, chi-square, degrees of freedom). The value, variance
/// and chi-square do not depend on the unit of dt (a scaled time axis spans the same
/// polynomials), so the caller's milliseconds are used as they are.
///
/// A singular system (a determinant of zero, or NaN) needs no check of its own: the value, the
/// chi-square or the variance then comes out as infinity or NaN and the last line refuses it; a
/// determinant that rounds negative gives a variance that is not above zero.
fn wls(pts: &[(f64, f64, f64)], degree: usize) -> Option<(f64, f64, f64, usize)> {
    let dof = pts.len().checked_sub(degree + 1)?;
    let (mut s0, mut s1, mut s2, mut s3, mut s4) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut r0, mut r1, mut r2) = (0.0, 0.0, 0.0);
    for &(dt, x, var) in pts {
        let w = 1.0 / var;
        // Zero, negative, infinite and NaN variances all give a weight that is not a positive
        // finite number.
        if !(w > 0.0 && w.is_finite()) {
            return None;
        }
        let (d2, d3, d4) = (dt * dt, dt * dt * dt, dt * dt * dt * dt);
        s0 += w;
        s1 += w * dt;
        s2 += w * d2;
        s3 += w * d3;
        s4 += w * d4;
        r0 += w * x;
        r1 += w * x * dt;
        r2 += w * x * d2;
    }
    let (a, b, c, var_a) = if degree == 1 {
        let det = s0 * s2 - s1 * s1;
        (
            (r0 * s2 - s1 * r1) / det,
            (s0 * r1 - s1 * r0) / det,
            0.0,
            s2 / det,
        )
    } else {
        let det = s0 * (s2 * s4 - s3 * s3) - s1 * (s1 * s4 - s3 * s2) + s2 * (s1 * s3 - s2 * s2);
        let da = r0 * (s2 * s4 - s3 * s3) - s1 * (r1 * s4 - s3 * r2) + s2 * (r1 * s3 - s2 * r2);
        let db = s0 * (r1 * s4 - s3 * r2) - r0 * (s1 * s4 - s3 * s2) + s2 * (s1 * r2 - r1 * s2);
        let dc = s0 * (s2 * r2 - r1 * s3) - s1 * (s1 * r2 - r1 * s2) + r0 * (s1 * s3 - s2 * s2);
        (da / det, db / det, dc / det, (s2 * s4 - s3 * s3) / det)
    };
    let chi2: f64 = pts
        .iter()
        .map(|&(dt, x, var)| {
            let e = x - a - b * dt - c * dt * dt;
            e * e / var
        })
        .sum();
    (chi2.is_finite() && var_a > 0.0).then_some((a, var_a, chi2, dof))
}

/// The fit of one axis of one radar's plots at `tc_ms`: the line, or the quadratic when the
/// line's chi-square is above its limit; `None` when neither is good.
fn axis_fit(plots: &[PlotRec], axis: usize, tc_ms: i32) -> Option<AxisFit> {
    let mut pts = [(0.0, 0.0, 0.0); SPLIT_PLOTS];
    let mut n = 0;
    for (slot, p) in pts.iter_mut().zip(plots.iter()) {
        let x = *p.pos.get(axis)?;
        let v = *p.var.get(axis)?;
        *slot = (
            f64::from(p.t_ms) - f64::from(tc_ms),
            f64::from(x),
            f64::from(v),
        );
        n += 1;
    }
    let pts = pts.get(..n)?;
    for degree in [1usize, 2] {
        if let Some((a, var, chi2, dof)) = wls(pts, degree) {
            if chi2_limit(dof).is_some_and(|q| chi2 <= q) {
                return Some((a, var));
            }
        }
    }
    None
}

/// Whether `v` is above zero (false for NaN). Written as an ordering so that a value of exactly
/// zero, for which the quotient after it is infinite or NaN and refused anyway, has no
/// comparison of its own.
fn positive(v: f64) -> bool {
    v.partial_cmp(&0.0) == Some(core::cmp::Ordering::Greater)
}

/// The pair statistic of two radars' fits, `None` when the pair has no evidence (too few plots in
/// the common span, or a radar whose fit is bad).
fn pair_stat(a: &RadarFit, b: &RadarFit) -> Option<f64> {
    let lo = a.first_ms().max(b.first_ms());
    let hi = a.last_ms().min(b.last_ms());
    // Spans that do not meet hold no plot of either radar, so they fall under the count below.
    if a.inside(lo, hi) < SPLIT_OVERLAP_PLOTS || b.inside(lo, hi) < SPLIT_OVERLAP_PLOTS {
        return None;
    }
    let tc = i32::try_from(i64::div_euclid(i64::from(lo) + i64::from(hi), 2)).ok()?;
    let (ae, an) = (axis_fit(a.held(), 0, tc)?, axis_fit(a.held(), 1, tc)?);
    let (be, bn) = (axis_fit(b.held(), 0, tc)?, axis_fit(b.held(), 1, tc)?);
    let d = [ae.0 - be.0, an.0 - bn.0];
    let [bee, ben, bnn] = a.bias.map(f64::from);
    let [cee, cen, cnn] = b.bias.map(f64::from);
    let c = [ae.1 + be.1 + bee + cee, ben + cen, an.1 + bn.1 + bnn + cnn];
    quad_form(d, c)
}

/// The chi-square (2 degrees of freedom) of the difference `d` on the covariance `c` =
/// `[ee, en, nn]`; `None` when the covariance is not positive definite or the statistic is NaN.
fn quad_form(d: [f64; 2], c: [f64; 3]) -> Option<f64> {
    let det = c[0] * c[2] - c[1] * c[1];
    // A covariance that is not positive definite (a determinant or a leading term that is not
    // above zero, or NaN) gives no statistic.
    if !(positive(det) && positive(c[0])) {
        return None;
    }
    let chi2 = (d[0] * d[0] * c[2] - 2.0 * d[0] * d[1] * c[1] + d[1] * d[1] * c[0]) / det;
    // The inputs are f32 values, whose products and quotients here cannot overflow an f64, so
    // the only non-finite statistic is NaN, which this comparison refuses.
    (chi2 >= 0.0).then_some(chi2)
}

impl TrackSplit {
    pub const fn new() -> Self {
        TrackSplit {
            base_ns: 0,
            origin_e7: (0, 0),
            has_origin: false,
            slots: [FREE_FIT; SPLIT_RADAR_SLOTS],
            born: 0,
            active: false,
            calm: 0,
            run: 0,
            freed: FREE_RADAR,
            last_stats: [0.0; 3],
        }
    }

    /// The origin of the record's local frame, latitude and longitude in 1e-7 degrees, once set.
    pub fn origin_e7(&self) -> Option<(i32, i32)> {
        self.has_origin.then_some(self.origin_e7)
    }

    /// Sets the origin of the record's local frame (the caller's first plot's position).
    pub fn set_origin_e7(&mut self, origin: (i32, i32)) {
        self.origin_e7 = origin;
        self.has_origin = true;
    }

    /// Whether the flag is raised.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether a caller that frees plots leaves `radar`'s plots on this track free: the flag is up
    /// and `radar` is the later of the pair that disagrees.
    pub fn frees(&self, radar: u16) -> bool {
        self.active && self.freed == radar
    }

    /// The statistic a threshold has to be under for the flag to be up now: the least pair
    /// statistic of the last [`SPLIT_PERSIST`] observations, 0 before there have been that many.
    pub fn stat_run(&self) -> f64 {
        let [x, y, z] = self.last_stats;
        oa_math::min_f64(oa_math::min_f64(x, y), z)
    }

    /// The newest plot held for `radar`, east and north in the record's frame, metres (tests).
    #[cfg(test)]
    pub(crate) fn newest_pos(&self, radar: u16) -> Option<[f32; 2]> {
        let fit = self.slots.iter().find(|s| s.radar == radar)?;
        fit.held().last().map(|p| p.pos)
    }

    /// Whether `radar` has a slot, so applied plots, on the track.
    pub fn is_fed_by(&self, radar: u16) -> bool {
        self.slots.iter().any(|s| s.radar == radar)
    }

    /// Radars with a slot in use.
    pub fn radars_held(&self) -> usize {
        self.slots.iter().filter(|s| s.radar != FREE_RADAR).count()
    }

    /// Notes a plot of `radar` at `t_ns`, applied to the track, at `plot`. `period_ns` is the
    /// radar's scan period (under a millisecond or over about 49 days it is refused as no
    /// evidence). A plot with a value that is not finite is ignored. Plots arrive in time order
    /// for one radar; an older one than the radar's newest is ignored.
    pub fn observe(&mut self, radar: u16, t_ns: i64, period_ns: i64, plot: &SplitPlot) -> SplitObs {
        self.observe_with(radar, t_ns, period_ns, plot, None)
    }

    /// [`TrackSplit::observe`] with the track's rejected-plot evidence (see [`SplitEvidence`]),
    /// which can raise the flag as well. The evidence is only read.
    pub fn observe_with(
        &mut self,
        radar: u16,
        t_ns: i64,
        period_ns: i64,
        plot: &SplitPlot,
        evidence: Option<&SplitEvidence>,
    ) -> SplitObs {
        let none = SplitObs {
            edge: SplitEdge::Same,
            evicted: false,
        };
        let finite = [plot.east_m, plot.north_m]
            .iter()
            .chain(plot.cov.iter())
            .chain(plot.bias.iter())
            .all(|v| v.is_finite());
        if radar == FREE_RADAR || !finite || plot.cov[0] <= 0.0 || plot.cov[2] <= 0.0 {
            return none;
        }
        let Some(period_ms) = u32::try_from(i64::div_euclid(period_ns, MS))
            .ok()
            .filter(|p| *p > 0)
        else {
            return none;
        };
        if self.radars_held() == 0 {
            self.base_ns = t_ns;
        }
        let now = match offset_ms(self.base_ns, t_ns) {
            Some(v) => v,
            None => {
                self.slots = [FREE_FIT; SPLIT_RADAR_SLOTS];
                self.base_ns = t_ns;
                0
            }
        };
        let mut evicted = false;
        let at = match self.slots.iter().position(|s| s.radar == radar) {
            Some(i) => Some(i),
            None => match self.slots.iter().position(|s| s.radar == FREE_RADAR) {
                Some(i) => Some(i),
                None => {
                    // The radar silent longest goes (the lowest radar on a tie).
                    evicted = true;
                    self.slots
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, s)| (s.last_ms(), s.radar))
                        .map(|(i, _)| i)
                }
            },
        };
        let born = self.born;
        let mut fresh = false;
        if let Some(s) = at.and_then(|i| self.slots.get_mut(i)) {
            if s.radar != radar {
                *s = RadarFit {
                    radar,
                    born,
                    ..FREE_FIT
                };
                fresh = true;
            }
            // An empty slot's newest time is the least there is, so the first plot always fits.
            if now >= s.last_ms() {
                let rec = PlotRec {
                    t_ms: now,
                    pos: [plot.east_m as f32, plot.north_m as f32],
                    var: [plot.cov[0] as f32, plot.cov[2] as f32],
                };
                if usize::from(s.len) == SPLIT_PLOTS {
                    s.plots.copy_within(1.., 0);
                    if let Some(last) = s.plots.last_mut() {
                        *last = rec;
                    }
                } else {
                    if let Some(slot) = s.plots.get_mut(usize::from(s.len)) {
                        *slot = rec;
                    }
                    s.len += 1;
                }
                s.period_ms = period_ms;
                s.bias = plot.bias.map(|v| v as f32);
            }
        }
        if fresh {
            self.born = self.born.saturating_add(1);
        }
        self.drop_silent(now);
        let edge = self.judge_with(evidence.map(|e| (e, t_ns)));
        SplitObs { edge, evicted }
    }

    /// A radar silent for more than its allowance at `now_ms` (from the record's base) no longer
    /// speaks for the track.
    fn drop_silent(&mut self, now_ms: i32) {
        for s in &mut self.slots {
            let hold = i64::from(s.period_ms).saturating_mul(CODE_SILENT_SCANS);
            if s.radar != FREE_RADAR
                && i64::from(now_ms).saturating_sub(i64::from(s.last_ms())) > hold
            {
                *s = FREE_FIT;
            }
        }
    }

    /// A raised flag at `t_ns` with no plot to judge: drops the radars silent for more than
    /// [`CODE_SILENT_SCANS`] of their scans and clears the flag when fewer than two radars are
    /// left, as an observation would. It is no observation: a record that is not raised, or that
    /// still has two radars, is left exactly as it is. A time too far from the record's base to
    /// fit leaves every radar silent.
    pub fn expire(&mut self, t_ns: i64) -> SplitEdge {
        self.expire_with(t_ns, None)
    }

    /// [`TrackSplit::expire`] where rejected-plot evidence that still holds at `t_ns` keeps a
    /// flag that the applied plots of one radar alone could not.
    pub fn expire_with(&mut self, t_ns: i64, evidence: Option<&SplitEvidence>) -> SplitEdge {
        if !self.active {
            return SplitEdge::Same;
        }
        self.drop_silent(offset_ms(self.base_ns, t_ns).unwrap_or(i32::MAX));
        if self.radars_held() < 2 {
            self.judge_with(evidence.map(|e| (e, t_ns)))
        } else {
            SplitEdge::Same
        }
    }

    /// Clears a raised flag that rejected-plot evidence alone holds, once that evidence is gone
    /// at `now_ns` (dropped as explained by another track): no pair of applied fits disagrees
    /// at the last observation and no run stands. True when it cleared.
    pub fn clear_explained(&mut self, now_ns: i64, evidence: Option<&SplitEvidence>) -> bool {
        let held = self.last_stats[2] > SPLIT_RAISE_CHI2
            || evidence.is_some_and(|e| self.evidence_radar(e, now_ns).is_some());
        if !self.active || held {
            return false;
        }
        self.active = false;
        self.run = 0;
        self.calm = 0;
        self.freed = FREE_RADAR;
        true
    }

    /// The radar whose rejected plots stand for a second object at `now_ns`: its run is full and
    /// fresh, and a different radar has at least [`SPLIT_OVERLAP_PLOTS`] applied plots on the
    /// track whose fit, on both axes, is good (the track is consistently fed).
    fn evidence_radar(&self, ev: &SplitEvidence, now_ns: i64) -> Option<u16> {
        let feeding = |other: u16| {
            self.slots.iter().any(|a| {
                let tc = a.last_ms();
                a.radar != FREE_RADAR
                    && a.radar != other
                    && usize::from(a.len) >= SPLIT_OVERLAP_PLOTS
                    && axis_fit(a.held(), 0, tc).is_some()
                    && axis_fit(a.held(), 1, tc).is_some()
            })
        };
        ev.full_runs(now_ns).find(|r| feeding(*r))
    }

    #[cfg(test)]
    fn judge(&mut self) -> SplitEdge {
        self.judge_with(None)
    }

    fn judge_with(&mut self, ev: Option<(&SplitEvidence, i64)>) -> SplitEdge {
        // The pair with the largest statistic among those with evidence.
        let mut best = 0.0f64;
        let mut best_pair: Option<(u16, u32, u16, u32)> = None;
        let mut any_pair = false;
        let mut rest = self.slots.as_slice();
        while let Some((a, others)) = rest.split_first() {
            for b in others {
                // A free slot holds no plots, so a pair with one has no evidence.
                let Some(chi2) = pair_stat(a, b) else {
                    continue;
                };
                any_pair = true;
                if chi2 > best {
                    best = chi2;
                    best_pair = Some((a.radar, a.born, b.radar, b.born));
                }
            }
            rest = others;
        }
        if any_pair {
            self.last_stats = [self.last_stats[1], self.last_stats[2], best];
        } else {
            self.last_stats = [0.0; 3];
        }
        let pair_conflict = best > SPLIT_RAISE_CHI2;
        let evidence = ev.and_then(|(e, now_ns)| self.evidence_radar(e, now_ns));
        let conflict = pair_conflict || evidence.is_some();
        if conflict {
            self.run = self.run.saturating_add(1);
            self.calm = 0;
            if let Some((ra, ba, rb, bb)) = best_pair.filter(|_| pair_conflict) {
                // Radars in one record are born in distinct order; on a tie (the counter saturated) the
                // second of the pair is taken.
                self.freed = if ba > bb { ra } else { rb };
            } else if let Some(radar) = evidence {
                // No pair of applied fits disagrees: the radar whose plots were rejected is the
                // one a caller that frees plots leaves free.
                self.freed = radar;
            }
            if self.active {
                return SplitEdge::Same;
            }
            if self.run >= SPLIT_PERSIST {
                self.active = true;
                return SplitEdge::Raised;
            }
            return SplitEdge::Same;
        }
        self.run = 0;
        if !self.active {
            self.freed = FREE_RADAR;
            return SplitEdge::Same;
        }
        self.calm = self.calm.saturating_add(1);
        if self.radars_held() < 2 || self.calm >= SPLIT_CALM_PLOTS {
            self.active = false;
            self.calm = 0;
            self.freed = FREE_RADAR;
            return SplitEdge::Cleared;
        }
        SplitEdge::Same
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const P: i64 = 12_000 * MS;
    const COV: [f64; 3] = [100.0 * 100.0, 0.0, 100.0 * 100.0];

    fn plot(e: f64, n: f64) -> SplitPlot {
        SplitPlot {
            east_m: e,
            north_m: n,
            cov: COV,
            bias: [0.0; 3],
        }
    }

    /// `rounds` rounds of one plot from each of radars 1 and 2, 12 s apart (radar 2 a second
    /// later), each at the position `at(radar, round)`; the (round, edge) of every change.
    fn feed(
        t: &mut TrackSplit,
        rounds: i64,
        at: impl Fn(u16, i64) -> (f64, f64),
    ) -> Vec<(i64, SplitEdge)> {
        let mut edges = Vec::new();
        for i in 0..rounds {
            for radar in [1u16, 2] {
                let (e, n) = at(radar, i);
                let e = t
                    .observe(radar, i * P + i64::from(radar) * 1000 * MS, P, &plot(e, n))
                    .edge;
                if e != SplitEdge::Same {
                    edges.push((i, e));
                }
            }
        }
        edges
    }

    /// An aircraft flying east at 100 m/s, one plot a round; radar `r`'s plot is `r` s later.
    fn along(r: u16, i: i64, off_n: f64) -> (f64, f64) {
        (1200.0 * i as f64 + 100.0 * f64::from(r), off_n)
    }

    // REQ: OA-TRK-431
    #[test]
    fn two_radars_on_one_path_never_raise() {
        let mut t = TrackSplit::new();
        assert!(feed(&mut t, 40, |r, i| along(r, i, 0.0)).is_empty());
        assert!(t.stat_run() < 1.0, "{}", t.stat_run());
    }

    // REQ: OA-TRK-431
    #[test]
    fn two_radars_on_paths_900_m_apart_raise_after_three_observations() {
        // Each radar's path is straight; the paths are 900 m apart in north with 100 m plot
        // sigma: the fitted values differ by 900 with variance about 2 * 10^4 / 4 or less.
        let mut t = TrackSplit::new();
        let edges = feed(&mut t, 30, |r, i| {
            along(r, i, if r == 1 { 450.0 } else { -450.0 })
        });
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].1, SplitEdge::Raised);
        assert!(t.is_active());
        // Radar 2 had its first plot applied later: it is the one freed.
        assert!(t.frees(2));
        assert!(!t.frees(1));
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_turn_seen_by_both_radars_is_one_curve_and_raises_nothing() {
        let mut t = TrackSplit::new();
        // 15 degrees a round for 6 rounds on a 4 km radius arc, then straight on.
        let at = |r: u16, i: i64| {
            let a = (15.0f64 * i.min(6) as f64).to_radians();
            let (x, y) = (4000.0 * oa_math::sin(a), 4000.0 * (1.0 - oa_math::cos(a)));
            let past = (i - 6).max(0) as f64 * 1200.0 + 100.0 * f64::from(r);
            (x + past * oa_math::cos(a), y + past * oa_math::sin(a))
        };
        assert!(feed(&mut t, 30, at).is_empty());
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_wavering_radar_gives_no_evidence() {
        // Radar 1's plots alternate 1500 m either side of a line with 100 m sigma: a line and a
        // quadratic both fail, so the pair has no evidence and nothing is raised.
        let mut t = TrackSplit::new();
        let edges = feed(&mut t, 30, |r, i| {
            let off = if r == 1 {
                if i % 2 == 0 {
                    1500.0
                } else {
                    -1500.0
                }
            } else {
                -3000.0
            };
            along(r, i, off)
        });
        assert!(edges.is_empty());
        assert_eq!(t.stat_run(), 0.0);
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_flag_clears_after_three_calm_observations_and_a_silent_radar_clears_it_at_once() {
        let mut t = TrackSplit::new();
        feed(&mut t, 20, |r, i| {
            along(r, i, if r == 1 { 450.0 } else { -450.0 })
        });
        assert!(t.is_active());
        // A silent radar drops out after more than three of its periods.
        let e = t
            .observe(1, 20 * P + 5 * P, P, &plot(1200.0 * 25.0, 450.0))
            .edge;
        assert_eq!(e, SplitEdge::Cleared);
        assert_eq!(t.radars_held(), 1);
        assert!(!t.frees(2));
        // Both radars on one path again: the pair's fits agree within a few rounds and it clears
        // once, three observations after that.
        let mut t = TrackSplit::new();
        feed(&mut t, 20, |r, i| {
            along(r, i, if r == 1 { 450.0 } else { -450.0 })
        });
        let mut cleared = 0;
        for i in 20..60 {
            for radar in [1u16, 2] {
                cleared += usize::from(
                    t.observe(
                        radar,
                        i * P + i64::from(radar) * 1000 * MS,
                        P,
                        &plot(1200.0 * i as f64 + 100.0 * f64::from(radar), 0.0),
                    )
                    .edge
                        == SplitEdge::Cleared,
                );
            }
        }
        assert_eq!(cleared, 1);
        assert!(!t.is_active());
    }

    // REQ: OA-TRK-431
    #[test]
    fn bad_input_is_ignored_and_a_fifth_radar_takes_the_silent_one() {
        let mut t = TrackSplit::new();
        assert_eq!(
            t.observe(FREE_RADAR, 0, P, &plot(0.0, 0.0)).edge,
            SplitEdge::Same
        );
        assert_eq!(
            t.observe(1, 0, P, &plot(f64::NAN, 0.0)).edge,
            SplitEdge::Same
        );
        assert_eq!(t.observe(1, 0, 0, &plot(0.0, 0.0)).edge, SplitEdge::Same);
        let mut zero = plot(0.0, 0.0);
        zero.cov = [0.0; 3];
        assert_eq!(t.observe(1, 0, P, &zero).edge, SplitEdge::Same);
        assert_eq!(t.radars_held(), 0);
        for r in 1..=4u16 {
            assert!(!t.observe(r, i64::from(r) * MS, P, &plot(0.0, 0.0)).evicted);
        }
        assert_eq!(t.radars_held(), 4);
        assert!(t.observe(5, 5 * MS, P, &plot(0.0, 0.0)).evicted);
        assert_eq!(t.radars_held(), 4);
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_line_fit_is_exact_for_a_line_and_the_quadratic_takes_a_curve() {
        let rec = |t_ms: i32, x: f32| PlotRec {
            t_ms,
            pos: [x, 0.0],
            var: [1.0, 1.0],
        };
        // x = 10 + 2 dt (dt in s), evaluated at the middle plot: value 10, variance 1/5.
        let line: Vec<PlotRec> = (-2..=2)
            .map(|k| rec(k * 1000, 10.0 + 2.0 * k as f32))
            .collect();
        let (a, v) = axis_fit(&line, 0, 0).unwrap();
        assert!((a - 10.0).abs() < 1e-4, "{a}");
        assert!((v - 0.2).abs() < 1e-4, "{v}");
        // x = 30 dt^2 over -3..3 s: the line's chi-square is far above its limit, the quadratic's
        // is zero and its value at 0 is 0.
        let curve: Vec<PlotRec> = (-3..=3)
            .map(|k| rec(k * 1000, 30.0 * (k * k) as f32))
            .collect();
        let (a, _) = axis_fit(&curve, 0, 0).unwrap();
        assert!(a.abs() < 1e-3, "{a}");
        // The same curve with only four plots: the quadratic has one degree of freedom left and
        // the line fails, so it still fits.
        assert!(axis_fit(&curve[..4], 0, 0).is_some());
        // Three plots on a curve: the line fails and there are too few for a quadratic.
        assert!(axis_fit(&curve[..3], 0, 0).is_none());
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_bias_term_is_by_range_and_azimuth_and_not_divided_by_the_plot_count() {
        // Due north at 100 km: range bias along north (2,500), azimuth bias across (east).
        let b = bias_cov(100_000.0, 0.0);
        assert_eq!(b[2], 2500.0);
        assert!((b[0] - (100_000.0 * 0.05f64.to_radians()).powi(2)).abs() < 1e-6);
        assert!(b[1].abs() < 1e-9);
        // Due east the two swap.
        let e = bias_cov(100_000.0, 90.0);
        assert!((e[0] - 2500.0).abs() < 1e-6);
        assert!((e[2] - b[0]).abs() < 1e-6);
        // A pair 900 m apart with each radar's bias 600 m across is not apart: chi2 is
        // 900^2 / (2 * 600^2 + the fits' variance), well under the limit.
        let mut t = TrackSplit::new();
        for i in 0..30 {
            for radar in [1u16, 2] {
                let mut p = plot(
                    1200.0 * i as f64 + 100.0 * f64::from(radar),
                    if radar == 1 { 450.0 } else { -450.0 },
                );
                p.bias = [0.0, 0.0, 600.0 * 600.0];
                let e = t
                    .observe(radar, i * P + i64::from(radar) * 1000 * MS, P, &p)
                    .edge;
                assert_eq!(e, SplitEdge::Same);
            }
        }
        assert!(
            t.stat_run() > 0.5 && t.stat_run() < SPLIT_RAISE_CHI2,
            "{}",
            t.stat_run()
        );
    }

    // Exact-value tests of the pieces (RULESET E7). Expected numbers are worked out in rationals
    // from the normal equations of the weighted fit, `(sum w dt^(i+j)) c = sum w x dt^i`.

    fn close(got: f64, want: f64) {
        let tol = 1e-12 * want.abs().max(1.0);
        assert!((got - want).abs() <= tol, "got {got}, want {want}");
    }

    #[test]
    fn the_limits_are_the_1e_4_quantiles_for_one_to_six_degrees_of_freedom() {
        let want = [15.14, 18.42, 21.11, 23.51, 25.74, 27.86];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(chi2_limit(i + 1), Some(*w), "dof {}", i + 1);
        }
        assert_eq!(chi2_limit(0), None);
        assert_eq!(chi2_limit(7), None);
    }

    #[test]
    fn the_bias_covariance_at_45_degrees_has_the_cross_term() {
        // Along the beam 50 m (2,500 m^2), across it 100 km * 0.05 degrees.
        let across = (100_000.0 * 0.05f64.to_radians()).powi(2);
        let b = bias_cov(100_000.0, 45.0);
        close(b[0], (2500.0 + across) / 2.0);
        close(b[1], (2500.0 - across) / 2.0);
        close(b[2], (2500.0 + across) / 2.0);
        // At 30 degrees: s^2 = 1/4, c^2 = 3/4, s c = sqrt(3)/4.
        let b = bias_cov(100_000.0, 30.0);
        close(b[0], 2500.0 / 4.0 + across * 0.75);
        close(b[1], (2500.0 - across) * 3.0f64.sqrt() / 4.0);
        close(b[2], 2500.0 * 0.75 + across / 4.0);
    }

    #[test]
    fn wls_gives_the_fit_value_variance_chi_square_and_degrees_of_freedom_exactly() {
        // Line through four unequal points: a = 374/135, var 58/135, chi2 293/135, dof 2.
        let pts = [
            (-1.0, 1.0, 1.0),
            (0.0, 4.0, 2.0),
            (2.0, 5.0, 1.0),
            (3.0, 9.0, 4.0),
        ];
        let (a, v, c, dof) = wls(&pts, 1).unwrap();
        close(a, 374.0 / 135.0);
        close(v, 58.0 / 135.0);
        close(c, 293.0 / 135.0);
        assert_eq!(dof, 2);
        // The same points with a quadratic: a = 44/17, var 18/17, chi2 36/17, dof 1.
        let (a, v, c, dof) = wls(&pts, 2).unwrap();
        close(a, 44.0 / 17.0);
        close(v, 18.0 / 17.0);
        close(c, 36.0 / 17.0);
        assert_eq!(dof, 1);
        // Three points and a line: a = 29/14, var 5/14, chi2 25/14, dof 1.
        let (a, v, c, dof) = wls(&[(-1.0, 2.0, 1.0), (0.0, 1.0, 1.0), (2.0, 4.0, 1.0)], 1).unwrap();
        close(a, 29.0 / 14.0);
        close(v, 5.0 / 14.0);
        close(c, 25.0 / 14.0);
        assert_eq!(dof, 1);
        // Points on the curve 1 + 2 dt + 3 dt^2: a = 1, chi2 = 0, var 1985/2908 whatever the values.
        let curve = [
            (-2.0, 9.0, 1.0),
            (-1.0, 2.0, 2.0),
            (0.0, 1.0, 1.0),
            (1.0, 6.0, 4.0),
            (3.0, 34.0, 1.0),
        ];
        let (a, v, c, dof) = wls(&curve, 2).unwrap();
        close(a, 1.0);
        close(v, 1985.0 / 2908.0);
        assert!(c.abs() < 1e-9, "{c}");
        assert_eq!(dof, 2);
        // Nudge the middle point: the fit moves to 7419/5816 and the chi-square to 16927/11632.
        let off = [
            (-2.0, 11.0, 1.0),
            (-1.0, 2.5, 2.0),
            (0.0, 1.0, 1.0),
            (1.0, 7.0, 4.0),
            (3.0, 29.0, 1.0),
        ];
        let (a, v, c, dof) = wls(&off, 2).unwrap();
        close(a, 7419.0 / 5816.0);
        close(v, 1985.0 / 2908.0);
        close(c, 16927.0 / 11632.0);
        assert_eq!(dof, 2);
        // The unit of dt does not matter: a thousand times the dt, the same fit.
        let ms: Vec<_> = off.iter().map(|&(t, x, v)| (t * 1000.0, x, v)).collect();
        let (a2, v2, c2, _) = wls(&ms, 2).unwrap();
        close(a2, a);
        close(v2, v);
        close(c2, c);
    }

    #[test]
    fn wls_refuses_what_it_cannot_fit() {
        let ok = [
            (-1.0, 1.0, 1.0),
            (0.0, 4.0, 2.0),
            (2.0, 5.0, 1.0),
            (3.0, 9.0, 4.0),
        ];
        assert!(wls(&ok, 1).is_some());
        // Too few points: a line needs two (no degree of freedom left), a quadratic three.
        assert!(wls(&ok[..1], 1).is_none());
        assert!(wls(&ok[..2], 2).is_none());
        assert_eq!(wls(&ok[..2], 1).unwrap().3, 0);
        assert_eq!(wls(&ok[..3], 2).unwrap().3, 0);
        // A variance that is zero, negative, infinite or NaN refuses the whole fit, each in turn.
        for bad in [0.0, -1.0, f64::INFINITY, f64::NAN] {
            for degree in [1, 2] {
                let mut pts = ok;
                pts[2].2 = bad;
                assert!(wls(&pts, degree).is_none(), "{bad} {degree}");
            }
        }
        // One negative variance among positive ones is not averaged away.
        let mut pts = [
            (-2.0, 1.0, 1.0),
            (-1.0, 2.0, 1.0),
            (0.0, 3.0, 1.0),
            (1.0, 5.0, 1.0),
            (2.0, 4.0, -0.5),
        ];
        assert!(wls(&pts, 1).is_none());
        pts[4].2 = 1.0;
        assert!(wls(&pts, 1).is_some());
        // All plots at one time: no slope, no fit.
        let same = [
            (1.0, 1.0, 1.0),
            (1.0, 2.0, 1.0),
            (1.0, 3.0, 1.0),
            (1.0, 4.0, 1.0),
        ];
        assert!(wls(&same, 1).is_none());
        assert!(wls(&same, 2).is_none());
        // Plots so close in time that the sum of squares of dt underflows to zero, with weights
        // that keep the sum of dt: the variance of the value comes out as -0.0, not above zero.
        let tiny = [(1e-170, 1.0, 1e-10), (1e-170, 2.0, 1e-10)];
        assert!(wls(&tiny, 1).is_none());
        // A chi-square that overflows to infinity is refused although the variance is fine.
        let huge = [
            (-1.0, 1e200, 1.0),
            (0.0, -1e200, 1.0),
            (1.0, 1e200, 1.0),
            (2.0, 0.0, 1.0),
        ];
        assert!(wls(&huge, 1).is_none());
        // A point of infinite variance adds nothing and is no fault of the others: it is refused,
        // as a weight of zero.
        let mut inf = ok;
        inf[1].2 = f64::INFINITY;
        assert!(wls(&inf, 1).is_none());
    }

    fn rec(t_ms: i32, e: f32, n: f32, ve: f32, vn: f32) -> PlotRec {
        PlotRec {
            t_ms,
            pos: [e, n],
            var: [ve, vn],
        }
    }

    #[test]
    fn axis_fit_takes_the_line_when_it_is_good_and_the_quadratic_when_it_is_not() {
        let fit = |pts: &[(i32, f32, f32)], tc: i32| {
            let recs: Vec<PlotRec> = pts
                .iter()
                .map(|&(t, x, v)| rec(t, x, 0.0, v, 1.0))
                .collect();
            axis_fit(&recs, 0, tc)
        };
        // Four unequal points, line chi2 293/135 is under the limit for two degrees of freedom
        // (18.42): the line's value and variance are returned, not the quadratic's.
        let l1 = [
            (-1000, 1.0, 1.0),
            (0, 4.0, 2.0),
            (2000, 5.0, 1.0),
            (3000, 9.0, 4.0),
        ];
        let (a, v) = fit(&l1, 0).unwrap();
        close(a, 374.0 / 135.0);
        close(v, 58.0 / 135.0);
        // The same evaluated 1 s later: the line's value moves by its slope.
        let (a1, v1) = fit(&l1, 1000).unwrap();
        assert!(a1 != a && v1 != v);
        // Seven plots on a line (five degrees of freedom) are fitted; 1.5 s of dt is not special.
        let seven: Vec<(i32, f32, f32)> = (0..7)
            .map(|k| (k * 1000, 3.0 + 2.0 * k as f32, 1.0))
            .collect();
        let (a, v) = fit(&seven, 3000).unwrap();
        close(a, 9.0);
        close(v, 1.0 / 7.0);
        // Five plots on a curve: the line fails, the quadratic is exact there.
        let q1 = [
            (-2000, 9.0, 1.0),
            (-1000, 2.0, 2.0),
            (0, 1.0, 1.0),
            (1000, 6.0, 4.0),
            (3000, 34.0, 1.0),
        ];
        let (a, v) = fit(&q1, 0).unwrap();
        close(a, 1.0);
        close(v, 1985.0 / 2908.0);
        // The curve with one wild point: neither fit is good, nothing is returned.
        let mut bad = q1;
        bad[3].1 = 600.0;
        assert!(fit(&bad, 0).is_none());
        // Two plots, or none, cannot be fitted.
        assert!(fit(&l1[..2], 0).is_none());
        assert!(fit(&[], 0).is_none());
        // The north axis is read as well as the east.
        let recs: Vec<PlotRec> = l1.iter().map(|&(t, x, v)| rec(t, 0.0, x, 1.0, v)).collect();
        close(axis_fit(&recs, 1, 0).unwrap().0, 374.0 / 135.0);
        assert!(axis_fit(&recs, 2, 0).is_none());
    }

    fn radar_fit(
        radar: u16,
        born: u32,
        at: &[(i32, f32, f32)],
        var: [f32; 2],
        bias: [f32; 3],
    ) -> RadarFit {
        let mut f = RadarFit {
            radar,
            born,
            period_ms: 12_000,
            bias,
            ..FREE_FIT
        };
        for (slot, &(t, e, n)) in f.plots.iter_mut().zip(at) {
            *slot = rec(t, e, n, var[0], var[1]);
        }
        f.len = at.len() as u8;
        f
    }

    /// Two radars' plots at 0, 2, 4 and 6 s on straight lines: radar one east 100 + 4 dt and north
    /// 50 - 2 dt with variances 4 and 16, radar two east 40 + dt and north 10 + 3 dt with
    /// variances 12 and 8 (dt from 3 s). The fits at 3 s differ by (60, 40) and have variances
    /// 1 and 4 (radar one), 3 and 2 (radar two).
    fn lines(bias_a: [f32; 3], bias_b: [f32; 3]) -> (RadarFit, RadarFit) {
        let t = [0, 2000, 4000, 6000];
        let a: Vec<_> = t
            .iter()
            .zip([88.0, 96.0, 104.0, 112.0])
            .zip([56.0, 52.0, 48.0, 44.0])
            .map(|((&t, e), n)| (t, e, n))
            .collect();
        let b: Vec<_> = t
            .iter()
            .zip([37.0, 39.0, 41.0, 43.0])
            .zip([1.0, 7.0, 13.0, 19.0])
            .map(|((&t, e), n)| (t, e, n))
            .collect();
        (
            radar_fit(1, 0, &a, [4.0, 16.0], bias_a),
            radar_fit(2, 1, &b, [12.0, 8.0], bias_b),
        )
    }

    #[test]
    fn the_pair_statistic_carries_each_covariance_term_exactly() {
        // c = [4 + bee, ben, 6 + bnn] with the two radars' bias terms added; chi2 =
        // (60^2 c2 - 2 60 40 c1 + 40^2 c0) / (c0 c2 - c1^2).
        let cases: [([f32; 3], [f32; 3], f64); 8] = [
            ([0.0; 3], [0.0; 3], 3500.0 / 3.0),
            ([9.0, 0.0, 0.0], [0.0; 3], 21200.0 / 39.0),
            ([0.0, 3.0, 0.0], [0.0; 3], 2720.0 / 3.0),
            ([0.0, 0.0, 7.0], [0.0; 3], 13300.0 / 13.0),
            ([0.0; 3], [5.0, 0.0, 0.0], 2000.0 / 3.0),
            ([0.0; 3], [0.0, 2.0, 0.0], 920.0),
            ([0.0; 3], [0.0, 0.0, 11.0], 16900.0 / 17.0),
            ([2.0, 3.0, 5.0], [7.0, 11.0, 13.0], 10000.0 / 29.0),
        ];
        for (ba, bb, want) in cases {
            let (a, b) = lines(ba, bb);
            close(pair_stat(&a, &b).unwrap(), want);
            // The order of the two radars does not matter.
            close(pair_stat(&b, &a).unwrap(), want);
        }
    }

    #[test]
    fn a_covariance_that_is_not_positive_definite_gives_no_statistic() {
        // Bias terms that leave c = [1, 2, 1] (determinant -3): the quotient of the two negatives
        // for the difference (60, 40) is +1466.7, which must not be taken for a statistic.
        let (a, b) = lines([-1.5, 1.0, -2.5], [-1.5, 1.0, -2.5]);
        assert!(pair_stat(&a, &b).is_none());
        // c = [4, 2, 1]: determinant exactly zero.
        let (a, b) = lines([0.0, 1.0, -2.5], [0.0, 1.0, -2.5]);
        assert!(pair_stat(&a, &b).is_none());
        // A negative-definite covariance (c0 and c2 at -8, determinant 64) with no difference
        // between the fits would give a statistic of zero: still none.
        let flat = |r: u16, born: u32, bias: [f32; 3]| {
            radar_fit(
                r,
                born,
                &[
                    (0, 1.0, 1.0),
                    (2000, 1.0, 1.0),
                    (4000, 1.0, 1.0),
                    (6000, 1.0, 1.0),
                ],
                [4.0, 4.0],
                bias,
            )
        };
        let (a, b) = (flat(1, 0, [-5.0, 0.0, -5.0]), flat(2, 1, [-5.0, 0.0, -5.0]));
        assert!(pair_stat(&a, &b).is_none());
        // The same radars with positive bias are a pair with a statistic of zero.
        let (a, b) = (flat(1, 0, [5.0, 0.0, 5.0]), flat(2, 1, [5.0, 0.0, 5.0]));
        assert_eq!(pair_stat(&a, &b), Some(0.0));
    }

    #[test]
    fn a_pair_needs_four_plots_of_each_radar_inside_the_common_span() {
        let grid = |t0: i32, step: i32, n: usize| -> Vec<(i32, f32, f32)> {
            (0..n as i32)
                .map(|k| (t0 + k * step, 10.0 + k as f32, 5.0))
                .collect()
        };
        // Radar two every second from 0, eight plots; radar one 1 s, 3 s, 5 s, 7 s: four inside
        // 1 s to 7 s for each. Exactly four is enough.
        let two = radar_fit(2, 1, &grid(0, 1000, 8), [1.0, 1.0], [0.0; 3]);
        let one4 = radar_fit(1, 0, &grid(1000, 2000, 4), [1.0, 1.0], [0.0; 3]);
        assert!(pair_stat(&one4, &two).is_some());
        assert!(pair_stat(&two, &one4).is_some());
        // Radar one's first three plots: three inside, whichever side it is on.
        let one3 = radar_fit(1, 0, &grid(1000, 2000, 3), [1.0, 1.0], [0.0; 3]);
        assert!(pair_stat(&one3, &two).is_none());
        assert!(pair_stat(&two, &one3).is_none());
        // Spans that do not meet.
        let late = radar_fit(1, 0, &grid(20_000, 1000, 5), [1.0, 1.0], [0.0; 3]);
        assert!(pair_stat(&late, &two).is_none());
        // A radar with one axis that fits neither line nor curve gives nothing.
        let mut wild = one4;
        wild.plots[1].pos[1] = 5000.0;
        assert!(pair_stat(&wild, &two).is_none());
        wild.plots[1].pos = [5000.0, 5.0];
        assert!(pair_stat(&wild, &two).is_none());
        assert!(pair_stat(&two, &wild).is_none());
    }

    /// Two radars with four plots each at 0, 2, 4 and 6 s, flat in east at `ea` and `eb` and in
    /// north at zero, plot variance 1 each way, bias covariances `[ba, 0, 0]` and `[bb, 0, 0]`.
    /// The fits have variance 1/4 each, so with no bias the statistic is `2 (ea - eb)^2`.
    fn flat_pair(ea: f32, eb: f32, ba: f32, bb: f32) -> TrackSplit {
        let at = |e: f32| [0, 2000, 4000, 6000].map(|t| (t, e, 0.0));
        let mut s = TrackSplit::new();
        s.slots[0] = radar_fit(1, 0, &at(ea), [1.0, 1.0], [ba, 0.0, 0.0]);
        s.slots[1] = radar_fit(2, 1, &at(eb), [1.0, 1.0], [bb, 0.0, 0.0]);
        s
    }

    fn stat_of(t: &TrackSplit) -> f64 {
        pair_stat(&t.slots[0], &t.slots[1]).unwrap()
    }

    // The covariance 0.5 + bias with bias 0.3695652186870575 and -1.2957530604040812e-9 (both
    // exactly f32) is 0.8695652173913044, and 8 / (that / 2) is exactly the double 18.4; the
    // neighbours below move that covariance by one unit in the last place.
    const BIAS_A: f32 = 3.6956522e-01;
    const BIAS_B_ON: f32 = -1.2957531e-09;
    const BIAS_B_OVER: f32 = -1.2957532e-09;
    const BIAS_B_UNDER: f32 = -1.295753e-09;

    #[test]
    fn the_flag_is_raised_above_18_4_and_not_at_it() {
        assert_eq!(SPLIT_RAISE_CHI2, 18.4);
        assert_eq!(f64::from(BIAS_A), 0.369_565_218_687_057_5);
        assert_eq!(f64::from(BIAS_B_ON), -1.295_753_060_404_081_2e-9);
        assert_eq!(f64::from(BIAS_B_OVER), -1.295_753_171_426_383_7e-9);
        assert_eq!(f64::from(BIAS_B_UNDER), -1.295_752_949_381_778_8e-9);
        let on = flat_pair(4.0, 0.0, BIAS_A, BIAS_B_ON);
        let over = flat_pair(4.0, 0.0, BIAS_A, BIAS_B_OVER);
        let under = flat_pair(4.0, 0.0, BIAS_A, BIAS_B_UNDER);
        assert_eq!(stat_of(&on), 18.4);
        assert!(stat_of(&over) > 18.4, "{}", stat_of(&over));
        assert!(stat_of(&under) < 18.4, "{}", stat_of(&under));
        // At it and under it, three observations raise nothing; over it, the third does.
        for mut t in [on, under] {
            for _ in 0..5 {
                assert_eq!(t.judge(), SplitEdge::Same);
            }
            assert!(!t.is_active());
        }
        let mut t = over;
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Raised);
        assert!(t.is_active());
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_pair_statistic_at_18_4_does_not_hold_the_flag_but_one_over_it_does() {
        let held = |bias_b: f32| {
            let mut t = flat_pair(4.0, 0.0, BIAS_A, bias_b);
            t.judge();
            t.active = true;
            let cleared = t.clear_explained(0, None);
            (cleared, t.is_active())
        };
        assert_eq!(held(BIAS_B_ON), (true, false));
        assert_eq!(held(BIAS_B_UNDER), (true, false));
        assert_eq!(held(BIAS_B_OVER), (false, true));
    }

    /// Sets the east of every plot of slot `i` (the track's two radars flat, `gap` m apart).
    fn set_east(t: &mut TrackSplit, i: usize, e: f32) {
        for p in &mut t.slots[i].plots {
            p.pos[0] = e;
        }
    }

    const APART: f32 = 5.0; // statistic 2 * 25 = 50
    const SAME: f32 = 0.0; // statistic 0

    #[test]
    fn three_observations_in_a_row_raise_it_and_one_calm_one_starts_the_count_again() {
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        assert_eq!(stat_of(&t), 50.0);
        let mut seen = Vec::new();
        for gap in [APART, APART, SAME, APART, APART] {
            set_east(&mut t, 0, gap);
            seen.push(t.judge());
        }
        assert_eq!(seen, [SplitEdge::Same; 5]);
        assert!(!t.is_active());
        set_east(&mut t, 0, APART);
        assert_eq!(t.judge(), SplitEdge::Raised);
        assert!(t.is_active());
        // Further disagreement is not a new edge.
        assert_eq!(t.judge(), SplitEdge::Same);
        assert!(t.is_active());
    }

    #[test]
    fn three_calm_observations_in_a_row_clear_it_and_a_disagreement_starts_the_count_again() {
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        for _ in 0..2 {
            t.judge();
        }
        assert_eq!(t.judge(), SplitEdge::Raised);
        set_east(&mut t, 0, SAME);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        // A disagreement in between: the calm count starts again.
        set_east(&mut t, 0, APART);
        assert_eq!(t.judge(), SplitEdge::Same);
        set_east(&mut t, 0, SAME);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert!(t.is_active());
        assert_eq!(t.judge(), SplitEdge::Cleared);
        assert!(!t.is_active());
        assert!(!t.frees(1) && !t.frees(2));
        assert_eq!(t.freed, FREE_RADAR);
        // Cleared stays cleared.
        assert_eq!(t.judge(), SplitEdge::Same);
    }

    #[test]
    fn fewer_than_two_radars_clear_it_at_once_and_two_radars_wait_for_the_count() {
        let mut t = flat_pair(SAME, 0.0, 0.0, 0.0);
        t.active = true;
        // Two radars agreeing: the first calm observation does not clear.
        assert_eq!(t.judge(), SplitEdge::Same);
        assert!(t.is_active());
        // One radar left: cleared at once, with the count at one.
        t.slots[1] = FREE_FIT;
        assert_eq!(t.radars_held(), 1);
        assert_eq!(t.judge(), SplitEdge::Cleared);
        assert!(!t.is_active());
        // One radar with the flag set and nothing to compare.
        let mut t = flat_pair(SAME, 0.0, 0.0, 0.0);
        t.slots[1] = FREE_FIT;
        t.active = true;
        assert_eq!(t.judge(), SplitEdge::Cleared);
    }

    #[test]
    fn the_radar_freed_is_the_one_born_later_whichever_slot_it_is_in() {
        let freed_of = |first: u16, second: u16, born: [u32; 2]| {
            let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
            t.slots[0].radar = first;
            t.slots[0].born = born[0];
            t.slots[1].radar = second;
            t.slots[1].born = born[1];
            for _ in 0..3 {
                t.judge();
            }
            assert!(t.is_active());
            t
        };
        let t = freed_of(5, 3, [0, 1]);
        assert!(t.frees(3) && !t.frees(5));
        let t = freed_of(5, 3, [1, 0]);
        assert!(t.frees(5) && !t.frees(3));
        let t = freed_of(3, 5, [1, 0]);
        assert!(t.frees(3) && !t.frees(5));
        // A tie in birth order takes the second of the pair.
        let t = freed_of(5, 3, [7, 7]);
        assert!(t.frees(3) && !t.frees(5));
        // Three radars: the pairs (1, 2) and (1, 3) tie; the first of them, with the radar born
        // second, decides.
        let mut t = flat_pair(0.0, APART, 0.0, 0.0);
        t.slots[2] = t.slots[1];
        t.slots[2].radar = 3;
        t.slots[2].born = 2;
        for _ in 0..3 {
            t.judge();
        }
        assert!(t.frees(2) && !t.frees(3) && !t.frees(1));
    }

    #[test]
    fn the_least_of_the_last_three_statistics_is_what_the_threshold_has_to_be_under() {
        // The track's own statistic is 50 (its pair 5 m apart); the two before it are set.
        for (q, r, want) in [
            (10.0, 30.0, 10.0),
            (30.0, 10.0, 10.0),
            (10.0, 90.0, 10.0),
            (90.0, 10.0, 10.0),
            (60.0, 90.0, 50.0),
            (90.0, 60.0, 50.0),
        ] {
            let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
            t.last_stats = [0.0, q, r];
            t.judge();
            assert_eq!(t.last_stats, [q, r, 50.0]);
            assert_eq!(t.stat_run(), want, "{q} {r}");
        }
        // No pair with evidence: the history is zeroed.
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        t.slots[1] = FREE_FIT;
        t.last_stats = [1.0, 2.0, 3.0];
        t.judge();
        assert_eq!(t.last_stats, [0.0; 3]);
        assert_eq!(t.stat_run(), 0.0);
    }

    #[test]
    fn the_radar_to_free_is_forgotten_when_the_disagreement_ends_before_the_flag_rose() {
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        t.judge();
        t.judge();
        assert_eq!(t.freed, 2);
        set_east(&mut t, 0, SAME);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.freed, FREE_RADAR);
        assert!(!t.frees(2));
    }

    fn ignored(radar: u16, plot: &SplitPlot, period_ns: i64) -> bool {
        let mut t = TrackSplit::new();
        let obs = t.observe(radar, 0, period_ns, plot);
        obs.edge == SplitEdge::Same && !obs.evicted && t.radars_held() == 0
    }

    #[test]
    fn a_plot_with_anything_unusable_is_ignored_and_a_good_one_is_taken() {
        let good = plot(1.0, 2.0);
        assert!(!ignored(1, &good, P));
        assert!(ignored(FREE_RADAR, &good, P));
        assert!(ignored(1, &plot(f64::NAN, 0.0), P));
        assert!(ignored(1, &plot(0.0, f64::INFINITY), P));
        for k in 0..3 {
            let mut p = good;
            p.cov[k] = f64::NAN;
            assert!(ignored(1, &p, P), "cov {k}");
            let mut p = good;
            p.bias[k] = f64::NEG_INFINITY;
            assert!(ignored(1, &p, P), "bias {k}");
        }
        // Each variance must be above zero on its own; the cross term may be anything finite.
        for (k, v) in [(0, 0.0), (0, -1.0), (2, 0.0), (2, -1.0)] {
            let mut p = good;
            p.cov[k] = v;
            assert!(ignored(1, &p, P), "cov {k} {v}");
        }
        let mut p = good;
        p.cov[1] = -50.0;
        assert!(!ignored(1, &p, P));
        // A scan period of under a millisecond, zero or negative is no evidence.
        for period in [0, -P, 999_999] {
            assert!(ignored(1, &good, period), "{period}");
        }
        assert!(!ignored(1, &good, MS));
    }

    #[test]
    fn a_radar_silent_for_more_than_three_of_its_scans_is_dropped_at_the_next_plot() {
        let mut t = TrackSplit::new();
        t.observe(2, 0, P, &plot(0.0, 0.0));
        // Exactly three scans (36 s) of silence: still held. One millisecond more: dropped.
        t.observe(1, 36_000 * MS, P, &plot(0.0, 0.0));
        assert_eq!(t.radars_held(), 2);
        let mut t = TrackSplit::new();
        t.observe(2, 0, P, &plot(0.0, 0.0));
        t.observe(1, 36_001 * MS, P, &plot(0.0, 0.0));
        assert_eq!(t.radars_held(), 1);
        assert!(t.slots.iter().all(|s| s.radar != 2));
    }

    #[test]
    fn a_plot_older_than_the_radars_newest_is_ignored_and_one_at_the_same_time_is_kept() {
        let mut t = TrackSplit::new();
        t.observe(1, 10_000 * MS, P, &plot(1.0, 0.0));
        t.observe(1, 5_000 * MS, P, &plot(2.0, 0.0));
        assert_eq!(t.slots[0].len, 1);
        assert_eq!(t.slots[0].plots[0].pos[0], 1.0);
        t.observe(1, 10_000 * MS, P, &plot(3.0, 0.0));
        assert_eq!(t.slots[0].len, 2);
        // Eight plots are kept, the oldest dropping out.
        for k in 1..=9 {
            t.observe(1, (10_000 + k * 1000) * MS, P, &plot(10.0 + k as f64, 0.0));
        }
        assert_eq!(t.slots[0].len as usize, SPLIT_PLOTS);
        assert_eq!(t.slots[0].plots[SPLIT_PLOTS - 1].pos[0], 19.0);
        assert_eq!(t.slots[0].plots[0].pos[0], 12.0);
    }

    #[test]
    fn the_origin_is_none_until_set() {
        let mut t = TrackSplit::new();
        assert_eq!(t.origin_e7(), None);
        t.set_origin_e7((123_456_789, -987_654_321));
        assert_eq!(t.origin_e7(), Some((123_456_789, -987_654_321)));
        // An origin of (0, 0) is one.
        let mut t = TrackSplit::new();
        t.set_origin_e7((0, 0));
        assert_eq!(t.origin_e7(), Some((0, 0)));
    }

    #[test]
    fn a_radar_that_replaces_a_silent_one_in_a_lower_slot_is_the_later_born_and_is_freed() {
        // Radars 1 and 2 feed the track (slots 0 and 1); radar 1 stops and is dropped; radar 7
        // takes slot 0 and flies 900 m from radar 2's path. Radar 7 was born later and is freed
        // although radar 2 sits in the higher slot.
        let mut t = TrackSplit::new();
        let at = |r: i64, i: i64| {
            (
                1200.0 * i as f64 + 100.0 * r as f64,
                if r == 7 { -450.0 } else { 450.0 },
            )
        };
        let mut edges = Vec::new();
        for i in 0..40 {
            for r in [1i64, 2, 7] {
                if (r == 1 && i >= 8) || (r == 7 && i < 12) {
                    continue;
                }
                let (e, n) = at(r, i);
                let o = t.observe(r as u16, i * P + r * 1000 * MS, P, &plot(e, n));
                if o.edge != SplitEdge::Same {
                    edges.push((i, r, o.edge));
                }
            }
        }
        assert_eq!(
            edges.iter().filter(|e| e.2 == SplitEdge::Raised).count(),
            1,
            "{edges:?}"
        );
        assert!(t.is_active());
        assert!(t.frees(7), "{:?}", t.slots.map(|s| (s.radar, s.born)));
        assert!(!t.frees(2));
    }

    /// A raised record after 20 rounds of two paths 900 m apart: radar 1's last plot is at
    /// `19 * P + 1000 ms`, radar 2's a second later.
    fn raised_apart() -> (TrackSplit, i64) {
        let mut t = TrackSplit::new();
        feed(&mut t, 20, |r, i| {
            along(r, i, if r == 1 { 450.0 } else { -450.0 })
        });
        assert!(t.is_active());
        (t, 19 * P + 1000 * MS)
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_raised_record_with_no_plot_clears_when_a_radar_is_silent_for_more_than_three_scans() {
        // Three scans of 12 s are 36000 ms: a radar silent for exactly that still counts, and
        // 36001 ms is too long (the time is taken in whole milliseconds, rounded down).
        let (mut t, last1) = raised_apart();
        assert_eq!(t.expire(last1 + 36_000 * MS), SplitEdge::Same);
        assert_eq!(t.expire(last1 + 36_000 * MS + MS - 1), SplitEdge::Same);
        assert!(t.is_active() && t.frees(2));
        assert_eq!(t.radars_held(), 2);
        let stat = t.stat_run();
        assert!(stat > SPLIT_RAISE_CHI2);
        assert_eq!(t.expire(last1 + 36_001 * MS), SplitEdge::Cleared);
        assert!(!t.is_active() && !t.frees(2));
        assert_eq!(t.radars_held(), 1);
        // The record is as a judgement of one radar leaves it.
        assert_eq!((t.run, t.calm, t.freed), (0, 0, FREE_RADAR));
        assert_eq!(t.stat_run(), 0.0);
        // Cleared once; later calls change nothing.
        let held = t;
        assert_eq!(t.expire(last1 + 1_000_000 * MS), SplitEdge::Same);
        assert_eq!(t, held);
    }

    // REQ: OA-TRK-431
    #[test]
    fn expiring_a_record_is_not_an_observation() {
        // Two radars still speak for the track: nothing moves, not even the count of calm plots
        // (a judgement would zero it, the paths being apart still).
        let (mut t, last1) = raised_apart();
        t.calm = 2;
        let held = t;
        assert_eq!(t.expire(last1 + 10 * MS), SplitEdge::Same);
        assert_eq!(t, held);
        // A record not raised is not touched either, though it has one radar only.
        let mut t = TrackSplit::new();
        t.observe(1, 0, P, &plot(0.0, 0.0));
        t.last_stats = [1.0, 2.0, 3.0];
        t.run = 2;
        let held = t;
        assert_eq!(t.expire(10 * MS), SplitEdge::Same);
        assert_eq!(t, held);
        assert_eq!(t.expire(i64::MAX), SplitEdge::Same);
        assert_eq!(t, held);
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_time_too_far_from_the_base_leaves_every_radar_silent() {
        let (mut t, last1) = raised_apart();
        assert_eq!(
            t.expire(last1 + 30 * 24 * 3600 * 1000 * MS),
            SplitEdge::Cleared
        );
        assert_eq!(t.radars_held(), 0);
    }

    // ---- rejected-plot evidence --------------------------------------------------------------

    /// A rejected plot `north` metres north of the track's prediction, 2e4 m^2 of covariance on
    /// each axis in all (the plot's, the prediction's and the bias): 900 m is 40.5 on the
    /// chi-square, 500 m is 12.5.
    fn rej(north: f64) -> SplitReject {
        SplitReject {
            resid_m: [0.0, north],
            cov: [2e4, 0.0, 2e4],
        }
    }

    const S: i64 = 1000 * MS;

    /// A record fed only by radar 1: `n` applied plots two seconds apart from 0.
    fn fed_by_one(n: i64) -> TrackSplit {
        let mut t = TrackSplit::new();
        for i in 0..n {
            t.observe(1, 2 * i * S, P, &plot(200.0 * i as f64, 0.0));
        }
        t
    }

    // REQ: OA-TRK-431
    #[test]
    fn rejected_plots_that_lie_apart_and_agree_make_a_run_of_three_at_most() {
        let mut e = SplitEvidence::new();
        assert_eq!(e.run_of(2), 0);
        assert_eq!(e.note(2, 0, P, &rej(900.0)), (RejectNote::Run(1), false));
        // The next plot is 100 m from the first: the difference is 0.25 on 4e4, well under 18.4.
        assert_eq!(
            e.note(2, 12 * S, P, &rej(1000.0)),
            (RejectNote::Run(2), false)
        );
        assert_eq!(e.run_of(2), 2);
        assert_eq!(
            e.note(2, 24 * S, P, &rej(900.0)),
            (RejectNote::Run(3), false)
        );
        // The run stays at three however many follow.
        assert_eq!(
            e.note(2, 36 * S, P, &rej(950.0)),
            (RejectNote::Run(3), false)
        );
        assert_eq!(e.run_of(2), SPLIT_REJECT_PLOTS);
        assert_eq!(e.run_of(1), 0);
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_plot_near_the_prediction_ends_the_run_and_one_that_disagrees_starts_another() {
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &rej(900.0));
        e.note(2, 12 * S, P, &rej(900.0));
        // 500 m on 2e4 is 12.5: not apart.
        assert_eq!(e.note(2, 24 * S, P, &rej(500.0)), (RejectNote::Near, false));
        assert_eq!(e.run_of(2), 0);
        // Apart again: one plot, not three.
        assert_eq!(
            e.note(2, 36 * S, P, &rej(900.0)),
            (RejectNote::Run(1), false)
        );
        // 900 m to -900 m is 1800 m: 3240000 / 4e4 = 81 on the difference, above 18.4: a run of one.
        assert_eq!(
            e.note(2, 48 * S, P, &rej(-900.0)),
            (RejectNote::Run(1), false)
        );
        assert_eq!(
            e.note(2, 60 * S, P, &rej(-900.0)),
            (RejectNote::Run(2), false)
        );
        // The edge of the difference test: d*d/4e4 at 18.4 is a difference of 858 m. 850 m agrees
        // (18.06), 870 m does not (18.92).
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &rej(900.0));
        assert_eq!(
            e.note(2, 12 * S, P, &rej(1750.0)),
            (RejectNote::Run(2), false)
        );
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &rej(900.0));
        assert_eq!(
            e.note(2, 12 * S, P, &rej(1770.0)),
            (RejectNote::Run(1), false)
        );
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_distance_from_the_prediction_is_tested_at_18_4_on_its_own_covariance() {
        // On 2e4 the limit 18.4 is 606.6 m: 607 m is 18.42 (apart), 606 m is 18.36 (near).
        let mut e = SplitEvidence::new();
        assert_eq!(e.note(2, 0, P, &rej(607.0)), (RejectNote::Run(1), false));
        let mut e = SplitEvidence::new();
        assert_eq!(e.note(2, 0, P, &rej(606.0)), (RejectNote::Near, false));
    }

    // REQ: OA-TRK-431
    #[test]
    fn an_applied_plot_of_the_radar_ends_its_run_and_another_radar_does_not() {
        let mut e = SplitEvidence::new();
        for i in 0..3 {
            e.note(2, i * 12 * S, P, &rej(900.0));
        }
        e.applied(1);
        assert_eq!(e.run_of(2), 3);
        e.applied(2);
        assert_eq!(e.run_of(2), 0);
        // Nothing to end for a radar with no run.
        e.applied(9);
        assert_eq!(e.run_of(9), 0);
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_run_silent_for_more_than_three_scans_starts_again() {
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &rej(900.0));
        // Exactly three scans (36 s) later it is still the run; a millisecond more and it is not.
        assert_eq!(
            e.note(2, 36 * S, P, &rej(900.0)),
            (RejectNote::Run(2), false)
        );
        assert_eq!(
            e.note(2, 72 * S + MS, P, &rej(900.0)),
            (RejectNote::Run(1), false)
        );
    }

    // REQ: OA-TRK-431
    #[test]
    fn values_that_cannot_be_judged_and_plots_out_of_order_are_not_kept() {
        let mut e = SplitEvidence::new();
        let un = (RejectNote::Unusable, false);
        let mut bad = rej(900.0);
        bad.resid_m[1] = f64::NAN;
        assert_eq!(e.note(2, 0, P, &bad), un);
        let mut bad = rej(900.0);
        bad.cov[0] = f64::INFINITY;
        assert_eq!(e.note(2, 0, P, &bad), un);
        for cov in [[0.0, 0.0, 2e4], [2e4, 0.0, 0.0], [2e4, 3e4, 2e4]] {
            let bad = SplitReject {
                resid_m: [0.0, 900.0],
                cov,
            };
            assert_eq!(e.note(2, 0, P, &bad), un);
        }
        assert_eq!(e.note(2, 0, 0, &rej(900.0)), un);
        assert_eq!(e.note(2, 0, MS - 1, &rej(900.0)), un);
        assert_eq!(e.note(2, 0, i64::MAX, &rej(900.0)), un);
        assert_eq!(e.note(FREE_RADAR, 0, P, &rej(900.0)), un);
        assert_eq!(e.run_of(2), 0);
        // A plot older than the radar's newest is out of order, and changes nothing.
        e.note(2, 24 * S, P, &rej(900.0));
        let held = e;
        assert_eq!(
            e.note(2, 12 * S, P, &rej(900.0)),
            (RejectNote::OutOfOrder, false)
        );
        assert_eq!(e, held);
        // The same time is in order.
        assert_eq!(
            e.note(2, 24 * S, P, &rej(900.0)),
            (RejectNote::Run(2), false)
        );
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_third_radar_takes_the_place_of_the_radar_silent_longest() {
        let mut e = SplitEvidence::new();
        for (i, r) in [5u16, 3].into_iter().enumerate() {
            assert_eq!(
                e.note(r, i as i64 * S, P, &rej(900.0)),
                (RejectNote::Run(1), false)
            );
        }
        // Radar 5 spoke first: it goes.
        assert_eq!(
            e.note(7, 10 * S, P, &rej(900.0)),
            (RejectNote::Run(1), true)
        );
        assert_eq!(e.run_of(5), 0);
        assert_eq!(e.run_of(7), 1);
        assert_eq!(e.run_of(3), 1);
    }

    // REQ: OA-TRK-431
    #[test]
    fn three_rejected_plots_raise_the_flag_and_two_do_not() {
        // Radar 1 feeds the track (4 applied plots, a good line); radar 2's plots are rejected.
        let mut two = SplitEvidence::new();
        let mut three = SplitEvidence::new();
        for i in 0..2 {
            two.note(2, 5 * i * S, P, &rej(900.0));
            three.note(2, 5 * i * S, P, &rej(900.0));
        }
        three.note(2, 10 * S, P, &rej(900.0));
        assert_eq!((two.run_of(2), three.run_of(2)), (2, 3));
        let mut a = fed_by_one(4);
        let mut b = fed_by_one(4);
        for i in 4..12 {
            let (t_ns, pl) = (2 * i * S, plot(200.0 * i as f64, 0.0));
            let e2 = a.observe_with(1, t_ns, P, &pl, Some(&two)).edge;
            assert_eq!((e2, a.is_active()), (SplitEdge::Same, false), "{i}");
            let e3 = b.observe_with(1, t_ns, P, &pl, Some(&three)).edge;
            // The third observation with the evidence (applied plots 4, 5, 6 of radar 1 at 8, 10
            // and 12 s, the evidence last noted at 10 s) raises it; none before.
            let want = if i == 6 {
                SplitEdge::Raised
            } else {
                SplitEdge::Same
            };
            assert_eq!(e3, want, "{i}");
            assert_eq!(b.is_active(), i >= 6, "{i}");
        }
        // Radar 2 is the one a caller that frees plots leaves free.
        assert!(b.frees(2) && !b.frees(1));
        assert!(!a.frees(2));
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_evidence_needs_a_different_radar_with_four_applied_plots_and_a_good_fit() {
        let mut ev = SplitEvidence::new();
        for i in 0..3 {
            ev.note(2, 5 * i * S, P, &rej(900.0));
        }
        let run = |t: &mut TrackSplit, from: i64, to: i64, ev: &SplitEvidence| {
            let mut last = SplitEdge::Same;
            for i in from..to {
                last = t
                    .observe_with(1, 2 * i * S, P, &plot(200.0 * i as f64, 0.0), Some(ev))
                    .edge;
            }
            last
        };
        // Three applied plots of radar 1 are one short; the fourth and the persistence follows.
        let mut t = TrackSplit::new();
        assert_eq!(run(&mut t, 0, 3, &ev), SplitEdge::Same);
        assert!(!t.is_active());
        // Radar 2's own plots are the feeding radar here: no other radar feeds the track.
        let mut u = TrackSplit::new();
        for i in 0..8 {
            u.observe_with(2, 2 * i * S, P, &plot(200.0 * i as f64, 0.0), Some(&ev));
        }
        assert!(!u.is_active());
        // Radar 1's plots on a line that does not fit (a zigzag far over the noise): no evidence.
        let mut z = TrackSplit::new();
        for i in 0..8i64 {
            let north = if i % 2 == 0 { 0.0 } else { 3000.0 };
            z.observe_with(1, 2 * i * S, P, &plot(200.0 * i as f64, north), Some(&ev));
        }
        assert!(!z.is_active());
        // With four, the third observation raises.
        let mut w = TrackSplit::new();
        assert_eq!(run(&mut w, 0, 6, &ev), SplitEdge::Raised);
    }

    // REQ: OA-TRK-431
    #[test]
    fn evidence_gone_stale_or_ended_does_not_hold_the_flag_up() {
        let mut ev = SplitEvidence::new();
        for i in 0..3 {
            ev.note(2, 5 * i * S, P, &rej(900.0));
        }
        let mut t = fed_by_one(4);
        let at = |i: i64| (2 * i * S, plot(200.0 * i as f64, 0.0));
        for i in 4..7 {
            let (t_ns, pl) = at(i);
            t.observe_with(1, t_ns, P, &pl, Some(&ev));
        }
        assert!(t.is_active());
        // The evidence last spoke at 10 s: at 46 s it is three scans old and holds; a millisecond
        // later it is stale, and with one radar only the flag clears.
        let held = t;
        assert_eq!(t.expire_with(46 * S, Some(&ev)), SplitEdge::Same);
        assert!(t.is_active() && t.frees(2));
        assert_eq!(t.expire_with(46 * S + MS, Some(&ev)), SplitEdge::Cleared);
        assert!(!t.is_active() && !t.frees(2));
        // Without the evidence the same record clears at once.
        let mut u = held;
        assert_eq!(u.expire(14 * S), SplitEdge::Cleared);
        // An applied plot of radar 2 ends its run: the next observation clears the flag.
        let mut v = held;
        ev.applied(2);
        let (t_ns, pl) = at(8);
        assert_eq!(
            v.observe_with(1, t_ns, P, &pl, Some(&ev)).edge,
            SplitEdge::Cleared
        );
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_radar_silent_past_its_limit_ends_the_evidence_of_the_flag() {
        let mut ev = SplitEvidence::new();
        for i in 0..3 {
            ev.note(2, 5 * i * S, P, &rej(900.0));
        }
        // Radar 2's plots keep coming; radar 1, the one that feeds the track, stops at 12 s.
        let mut t = fed_by_one(7);
        assert!(!t.is_active());
        for i in 4..7 {
            t.observe_with(1, 2 * i * S, P, &plot(200.0 * i as f64, 0.0), Some(&ev));
        }
        assert!(t.is_active());
        ev.note(2, 40 * S, P, &rej(900.0));
        // Radar 1 last spoke at 12 s: at 48 s it is within three scans, at 48.001 s it has gone.
        assert_eq!(t.expire_with(48 * S, Some(&ev)), SplitEdge::Same);
        assert_eq!(t.expire_with(48 * S + MS, Some(&ev)), SplitEdge::Cleared);
    }
    // REQ: OA-TRK-431
    #[test]
    fn a_plot_another_track_took_drops_the_run_it_agrees_with_and_no_other() {
        let run_at = |norths: &[f64]| {
            let mut e = SplitEvidence::new();
            for (i, n) in norths.iter().enumerate() {
                e.note(2, 12 * i as i64 * S, P, &rej(*n));
            }
            e
        };
        // No run: nothing to drop. A run of another radar is not this radar's.
        let mut e = SplitEvidence::new();
        assert!(!e.explain(2, 0, &rej(900.0)));
        let mut e = run_at(&[900.0, 1000.0, 900.0]);
        assert!(!e.explain(1, 24 * S, &rej(900.0)));
        assert_eq!(e.run_of(2), 3);
        // The same radar, a plot at the run's place: the whole run goes.
        assert!(e.explain(2, 24 * S, &rej(900.0)));
        assert_eq!(e.run_of(2), 0);
        // And a run that is gone is not dropped twice.
        assert!(!e.explain(2, 24 * S, &rej(900.0)));
        // The newest plot of the run is the one compared with: 900, 1700 (800 m on, which
        // agrees), then 2500 agrees with the newest and 100 with neither it nor the run.
        let mut e = run_at(&[900.0, 1700.0]);
        assert_eq!(e.run_of(2), 2);
        assert!(!e.explain(2, 12 * S, &rej(100.0)));
        assert_eq!(e.run_of(2), 2);
        assert!(e.explain(2, 12 * S, &rej(2500.0)));
        // The edge of the agreement, 858 m on 4e4: 850 m agrees (18.06), 870 m does not (18.92).
        let mut e = run_at(&[900.0]);
        assert!(!e.explain(2, 0, &rej(1770.0)));
        assert_eq!(e.run_of(2), 1);
        assert!(e.explain(2, 0, &rej(1750.0)));
        // The east offset counts as well as the north one.
        let mut e = run_at(&[900.0]);
        let east = SplitReject {
            resid_m: [870.0, 900.0],
            cov: [2e4, 0.0, 2e4],
        };
        assert!(!e.explain(2, 0, &east));
        let east = SplitReject {
            resid_m: [850.0, 900.0],
            ..east
        };
        assert!(e.explain(2, 0, &east));
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_run_is_fresh_for_three_scans_after_its_newest_plot() {
        let mut e = SplitEvidence::new();
        assert!(!e.has_fresh_run(2, 0));
        e.note(2, 12 * S, P, &rej(900.0));
        // The newest plot at 12 s: three scans of 12 s on, at 48 s, it still counts; not after.
        assert!(e.has_fresh_run(2, 48 * S));
        assert!(!e.has_fresh_run(2, 48 * S + MS));
        assert!(!e.has_fresh_run(1, 12 * S));
        // A stale run is not dropped by a plot that agrees with it.
        assert!(!e.explain(2, 48 * S + MS, &rej(900.0)));
        assert_eq!(e.run_of(2), 1);
        assert!(e.explain(2, 48 * S, &rej(900.0)));
        // A run that ended (its plots dropped) is not fresh.
        assert!(!e.has_fresh_run(2, 12 * S));
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_flag_that_only_the_evidence_held_clears_when_the_evidence_is_dropped() {
        let mut ev = SplitEvidence::new();
        for i in 0..3 {
            ev.note(2, 5 * i * S, P, &rej(900.0));
        }
        let mut t = fed_by_one(4);
        // Not raised: nothing to clear, with the evidence standing or gone.
        let mut quiet = t;
        assert!(!quiet.clear_explained(14 * S, Some(&ev)));
        assert!(!quiet.clear_explained(14 * S, None));
        for i in 4..7 {
            t.observe_with(1, 2 * i * S, P, &plot(200.0 * i as f64, 0.0), Some(&ev));
        }
        assert!(t.is_active() && t.frees(2));
        // The evidence stands: the flag stays, as it does with no evidence given for a record
        // that does not need it.
        let mut held = t;
        assert!(!held.clear_explained(14 * S, Some(&ev)));
        assert!(held.is_active() && held.frees(2));
        // Dropped: it clears, wholly.
        assert!(ev.explain(2, 14 * S, &rej(900.0)));
        assert!(t.clear_explained(14 * S, Some(&ev)));
        assert!(!t.is_active() && !t.frees(2));
        // A second time there is no flag to clear.
        assert!(!t.clear_explained(14 * S, Some(&ev)));
        // The flag cleared starts over: three more observations to raise it again.
        let mut fresh = SplitEvidence::new();
        for i in 0..3 {
            fresh.note(2, 5 * i * S, P, &rej(900.0));
        }
        assert_eq!(
            t.observe_with(1, 14 * S, P, &plot(1400.0, 0.0), Some(&fresh))
                .edge,
            SplitEdge::Same
        );
        assert!(!t.is_active());
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_flag_that_two_radars_applied_plots_hold_does_not_clear_as_explained() {
        let mut t = TrackSplit::new();
        for i in 0..30i64 {
            for radar in [1u16, 2] {
                let north = if radar == 1 { 450.0 } else { -450.0 };
                let p = plot(1200.0 * i as f64 + 100.0 * f64::from(radar), north);
                t.observe(radar, i * 12 * S + i64::from(radar) * S, P, &p);
            }
        }
        assert!(t.is_active() && t.stat_run() > SPLIT_RAISE_CHI2);
        let ev = SplitEvidence::new();
        assert!(!t.clear_explained(360 * S, Some(&ev)));
        assert!(!t.clear_explained(360 * S, None));
        assert!(t.is_active());
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_plot_before_the_end_of_an_ended_run_is_out_of_order() {
        let mut e = SplitEvidence::new();
        // A plot within reach ends the run at 24 s but is the radar's newest all the same.
        assert_eq!(e.note(2, 24 * S, P, &rej(100.0)), (RejectNote::Near, false));
        assert_eq!(
            e.note(2, 12 * S, P, &rej(900.0)),
            (RejectNote::OutOfOrder, false)
        );
        assert_eq!(
            e.note(2, 24 * S, P, &rej(900.0)),
            (RejectNote::Run(1), false)
        );
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_cross_terms_of_the_covariances_add_in_the_agreement_test() {
        // Each plot has 1e4 m^2 of north-east covariance: apart (54 on the plot) and, 700 m from
        // the one before, in agreement (16.3 on the summed covariance, whose cross term is 2e4).
        let r = |north: f64| SplitReject {
            resid_m: [0.0, north],
            cov: [2e4, 1e4, 2e4],
        };
        let mut e = SplitEvidence::new();
        assert_eq!(e.note(2, 0, P, &r(900.0)), (RejectNote::Run(1), false));
        assert_eq!(
            e.note(2, 12 * S, P, &r(1600.0)),
            (RejectNote::Run(2), false)
        );
        // 800 m from the one before: 21.3 with the cross term (16 without it), not in agreement.
        assert_eq!(
            e.note(2, 24 * S, P, &r(2400.0)),
            (RejectNote::Run(1), false)
        );
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_east_offsets_and_variances_enter_the_agreement_test() {
        let r = |east: f64| SplitReject {
            resid_m: [east, 0.0],
            cov: [2e4, 0.0, 2e4],
        };
        // 2e4 + 2e4 on the east: the limit 18.4 is a difference of 858 m. 850 m is 18.06 and
        // 870 m is 18.9.
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &r(900.0));
        assert_eq!(
            e.note(2, 12 * S, P, &r(1750.0)),
            (RejectNote::Run(2), false)
        );
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &r(900.0));
        assert_eq!(
            e.note(2, 12 * S, P, &r(1770.0)),
            (RejectNote::Run(1), false)
        );
        // To the west the same.
        let mut e = SplitEvidence::new();
        e.note(2, 0, P, &r(-900.0));
        assert_eq!(
            e.note(2, 12 * S, P, &r(-1750.0)),
            (RejectNote::Run(2), false)
        );
        assert_eq!(
            e.note(2, 24 * S, P, &r(-900.0)),
            (RejectNote::Run(3), false)
        );
        assert_eq!(
            e.note(2, 36 * S, P, &r(-2000.0)),
            (RejectNote::Run(1), false)
        );
    }
}
