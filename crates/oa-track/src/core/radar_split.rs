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
//! [`SPLIT_PERSIST`] observations in a row. **Cleared** when [`SPLIT_CALM_PLOTS`] observations
//! in a row find no such pair, or at once when fewer than two radars have a plot on the track in
//! the last [`CODE_SILENT_SCANS`] of their scans. It never moves a plot, a gate or a position,
//! and it reads no scoring label.
//!
//! **The radar to free.** Of the pair with the largest statistic, the radar that first had a
//! plot applied to the track later is the one whose plots a caller that frees them leaves free
//! ([`TrackSplit::frees`]); the radar that built the track keeps it.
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
    bias_cov_sigma(range_m, az_deg, SPLIT_BIAS.range_m, SPLIT_BIAS.az_deg)
}

/// [`bias_cov`] for a radar bias of `range_sigma_m` and `az_sigma_deg` (1 sigma), as a
/// registration filter's own variances give them.
pub fn bias_cov_sigma(
    range_m: f64,
    az_deg: f64,
    range_sigma_m: f64,
    az_sigma_deg: f64,
) -> [f64; 3] {
    let az = az_deg.to_radians();
    let (s, c) = (oa_math::sin(az), oa_math::cos(az));
    let along = range_sigma_m * range_sigma_m;
    let across = range_m * az_sigma_deg.to_radians();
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

/// One track's per-radar plot histories and flag state. Plain data (A7.2: cold, per track).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackSplit {
    base_ns: i64,
    origin_e7: Option<(i32, i32)>,
    slots: [RadarFit; SPLIT_RADAR_SLOTS],
    born: u32,
    active: bool,
    calm: u8,
    run: u8,
    freed: u16,
    /// The least pair statistic of the last [`SPLIT_PERSIST`] observations (what a threshold has
    /// to be under for the flag to be up).
    stat_run: f64,
    last_stats: [f64; 3],
    /// Plots accepted over the record's life (what a caller counts observations by).
    seen: u32,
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

/// Weighted least squares of `pts` = (dt s, value, variance) with a polynomial of `degree` (1 or
/// 2) in dt: (value at dt = 0, its variance, chi-square, degrees of freedom).
fn wls(pts: &[(f64, f64, f64)], degree: usize) -> Option<(f64, f64, f64, usize)> {
    let dof = pts.len().checked_sub(degree + 1)?;
    let (mut s0, mut s1, mut s2, mut s3, mut s4) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut r0, mut r1, mut r2) = (0.0, 0.0, 0.0);
    for &(dt, x, var) in pts {
        if !(var > 0.0 && var.is_finite()) {
            return None;
        }
        let w = 1.0 / var;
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
        if det.is_nan() || det <= 0.0 {
            return None;
        }
        (
            (r0 * s2 - s1 * r1) / det,
            (s0 * r1 - s1 * r0) / det,
            0.0,
            s2 / det,
        )
    } else {
        let det = s0 * (s2 * s4 - s3 * s3) - s1 * (s1 * s4 - s3 * s2) + s2 * (s1 * s3 - s2 * s2);
        if det.is_nan() || det.abs() <= 0.0 {
            return None;
        }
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
    (chi2.is_finite() && var_a > 0.0 && var_a.is_finite()).then_some((a, var_a, chi2, dof))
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
            (f64::from(p.t_ms) - f64::from(tc_ms)) / 1000.0,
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

/// The difference of two radars' fits at the middle of their common span and the covariance
/// `[ee, en, nn]` of that difference (the fits' and both radars' bias), `None` when the pair has
/// no evidence (too few plots in the common span, or a radar whose fit is bad).
fn fit_diff(a: &RadarFit, b: &RadarFit) -> Option<([f64; 2], [f64; 3])> {
    let lo = a.first_ms().max(b.first_ms());
    let hi = a.last_ms().min(b.last_ms());
    if hi < lo || a.inside(lo, hi) < SPLIT_OVERLAP_PLOTS || b.inside(lo, hi) < SPLIT_OVERLAP_PLOTS {
        return None;
    }
    let tc = i32::try_from(i64::div_euclid(i64::from(lo) + i64::from(hi), 2)).ok()?;
    let (ae, an) = (axis_fit(a.held(), 0, tc)?, axis_fit(a.held(), 1, tc)?);
    let (be, bn) = (axis_fit(b.held(), 0, tc)?, axis_fit(b.held(), 1, tc)?);
    let d = [ae.0 - be.0, an.0 - bn.0];
    let [bee, ben, bnn] = a.bias.map(f64::from);
    let [cee, cen, cnn] = b.bias.map(f64::from);
    Some((
        d,
        [ae.1 + be.1 + bee + cee, ben + cen, an.1 + bn.1 + bnn + cnn],
    ))
}

/// The pair statistic of two radars' fits, `None` when the pair has no evidence.
fn pair_stat(a: &RadarFit, b: &RadarFit) -> Option<f64> {
    let (d, c) = fit_diff(a, b)?;
    chi2_of(d, c)
}

/// The chi-square (2 degrees of freedom) of the difference `d` on covariance `c`.
fn chi2_of(d: [f64; 2], c: [f64; 3]) -> Option<f64> {
    let det = c[0] * c[2] - c[1] * c[1];
    if !(det > 0.0 && c[0] > 0.0) {
        return None;
    }
    let chi2 = (d[0] * d[0] * c[2] - 2.0 * d[0] * d[1] * c[1] + d[1] * d[1] * c[0]) / det;
    (chi2.is_finite() && chi2 >= 0.0).then_some(chi2)
}

/// The comparison of one radar's fit on one track's record with another radar's on another's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossFit {
    /// Distance between the two fits at the middle of their common span, metres.
    pub dist_m: f64,
    /// One sigma of the difference along its worst axis (the fits' covariance plus both radars'
    /// bias covariances), metres.
    pub sigma_m: f64,
    /// The pair statistic, as for two radars on one track.
    pub chi2: f64,
}

/// Compares radar `ra`'s plots on `a` with radar `rb`'s plots on `b` (two tracks' records). `shift_m`
/// is where `b`'s frame origin lies in `a`'s frame (east, north, metres). `None` without evidence.
pub fn cross_fit(
    a: &TrackSplit,
    ra: u16,
    b: &TrackSplit,
    rb: u16,
    shift_m: (f64, f64),
) -> Option<CrossFit> {
    let fa = a.slots.iter().find(|s| s.radar == ra)?;
    let fb = b.slots.iter().find(|s| s.radar == rb)?;
    let dt = i32::try_from(i64::div_euclid(b.base_ns.checked_sub(a.base_ns)?, MS)).ok()?;
    let mut moved = *fb;
    for p in &mut moved.plots {
        p.t_ms = p.t_ms.checked_add(dt)?;
        p.pos = [p.pos[0] + shift_m.0 as f32, p.pos[1] + shift_m.1 as f32];
    }
    let (d, c) = fit_diff(fa, &moved)?;
    let chi2 = chi2_of(d, c)?;
    let half = 0.5 * (c[0] + c[2]);
    let spread = oa_ieee::sqrt(0.25 * (c[0] - c[2]) * (c[0] - c[2]) + c[1] * c[1]);
    Some(CrossFit {
        dist_m: oa_ieee::sqrt(d[0] * d[0] + d[1] * d[1]),
        sigma_m: oa_ieee::sqrt(half + spread),
        chi2,
    })
}

impl TrackSplit {
    pub const fn new() -> Self {
        TrackSplit {
            base_ns: 0,
            origin_e7: None,
            slots: [FREE_FIT; SPLIT_RADAR_SLOTS],
            born: 0,
            active: false,
            calm: 0,
            run: 0,
            freed: FREE_RADAR,
            stat_run: 0.0,
            last_stats: [0.0; 3],
            seen: 0,
        }
    }

    /// The origin of the record's local frame, latitude and longitude in 1e-7 degrees, once set.
    pub fn origin_e7(&self) -> Option<(i32, i32)> {
        self.origin_e7
    }

    /// Sets the origin of the record's local frame (the caller's first plot's position).
    pub fn set_origin_e7(&mut self, origin: (i32, i32)) {
        self.origin_e7 = Some(origin);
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
        self.stat_run
    }

    /// Radars with a slot in use.
    pub fn radars_held(&self) -> usize {
        self.slots.iter().filter(|s| s.radar != FREE_RADAR).count()
    }

    /// Plots accepted over the record's life.
    pub fn seen(&self) -> u32 {
        self.seen
    }

    /// Time of the record's base in ns (what [`cross_fit`] aligns two records by).
    pub fn base_ns(&self) -> i64 {
        self.base_ns
    }

    /// Notes a plot of `radar` at `t_ns`, applied to the track, at `plot`. `period_ns` is the
    /// radar's scan period (under a millisecond or over about 49 days it is refused as no
    /// evidence). A plot with a value that is not finite is ignored. Plots arrive in time order
    /// for one radar; an older one than the radar's newest is ignored.
    pub fn observe(&mut self, radar: u16, t_ns: i64, period_ns: i64, plot: &SplitPlot) -> SplitObs {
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
            if s.len == 0 || now >= s.last_ms() {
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
                self.seen = self.seen.saturating_add(1);
            }
        }
        if fresh {
            self.born = self.born.saturating_add(1);
        }
        // A radar silent for more than its allowance no longer speaks for the track.
        for s in &mut self.slots {
            let hold = i64::from(s.period_ms).saturating_mul(CODE_SILENT_SCANS);
            if s.radar != FREE_RADAR && i64::from(now).saturating_sub(i64::from(s.last_ms())) > hold
            {
                *s = FREE_FIT;
            }
        }
        let edge = self.judge();
        SplitObs { edge, evicted }
    }

    fn judge(&mut self) -> SplitEdge {
        // The pair with the largest statistic among those with evidence.
        let mut best = 0.0f64;
        let mut best_pair: Option<(u16, u32, u16, u32)> = None;
        let mut any_pair = false;
        let mut rest = self.slots.as_slice();
        while let Some((a, others)) = rest.split_first() {
            for b in others {
                if a.radar == FREE_RADAR || b.radar == FREE_RADAR {
                    continue;
                }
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
        let [x, y, z] = self.last_stats;
        let lo = if x < y { x } else { y };
        self.stat_run = if lo < z { lo } else { z };
        let conflict = best > SPLIT_RAISE_CHI2;
        if conflict {
            self.run = self.run.saturating_add(1);
            self.calm = 0;
            if let Some((ra, ba, rb, bb)) = best_pair {
                self.freed = if ba > bb || (ba == bb && ra > rb) {
                    ra
                } else {
                    rb
                };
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

    // REQ: OA-TRK-323
    #[test]
    fn cross_fit_compares_two_tracks_records_across_their_frames() {
        // Radar 1 on one record, radar 2 on another with its own origin and time base, one path
        // for both: the fits agree; the second record's path 600 m north: they are 600 m apart.
        let rec = |radar: u16, base: i64, org: (f64, f64), north: f64| {
            let mut t = TrackSplit::new();
            for i in 0..10 {
                let at = (
                    1200.0 * i as f64 + 100.0 * f64::from(radar) - org.0,
                    north - org.1,
                );
                t.observe(radar, base + i * P, P, &plot(at.0, at.1));
            }
            t
        };
        let a = rec(1, 0, (0.0, 0.0), 0.0);
        let same = rec(2, 1000 * MS, (5000.0, -300.0), 0.0);
        let near = cross_fit(&a, 1, &same, 2, (5000.0, -300.0)).unwrap();
        assert!(near.dist_m < 150.0, "{}", near.dist_m);
        assert!(
            near.sigma_m > 20.0 && near.chi2 < SPLIT_RAISE_CHI2,
            "{near:?}"
        );
        let apart = rec(2, 1000 * MS, (5000.0, -300.0), 600.0);
        let far = cross_fit(&a, 1, &apart, 2, (5000.0, -300.0)).unwrap();
        assert!((far.dist_m - 600.0).abs() < 150.0, "{}", far.dist_m);
        // A radar the record does not hold gives no evidence.
        assert!(cross_fit(&a, 3, &same, 2, (0.0, 0.0)).is_none());
    }
}
