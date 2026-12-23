//! Two radars' plots on one radar-only track lie apart (RULESET E7). Core (pure).
//!
//! One aircraft seen by two radars gives two radars' plots that follow one path; two aircraft
//! joined into one track give each radar a path of its own, apart from the other's, whatever
//! Mode 3/A codes they squawk. The track's filter is left out of the comparison: this module
//! keeps, per radar-only track and radar, that radar's own last [`SPLIT_PLOTS`] applied plots
//! (time, east and north in a local frame in metres, and the plot's covariance).
//!
//! **The test.** For each pair of radars the plots of both, from the longer scan period before
//! the later of their two oldest plots, are fitted together: one path over time (a straight
//! line, weighted least squares, each axis alone; a quadratic when the line's chi-square is
//! above the 1e-4 quantile for its degrees of freedom) and a constant offset of the first
//! radar's plots from it. A pair needs [`SPLIT_JOINT_PLOTS`] plots of each radar in that window
//! and [`SPLIT_COMMON_PLOTS`] of each inside the span both cover; a pair whose quadratic is also
//! bad gives no evidence (a turn too sharp for its plots, or a track that is not one path). The
//! offset, less what the pair's calibration expects, is tested with a chi-square (2 degrees of
//! freedom) on the covariance of the fitted offset, each radar's floor at its newest plot
//! ([`floor_cov`], not divided by any count) and the calibration's own uncertainty. The fits'
//! east-north cross terms are left out.
//!
//! **The calibration.** Two radars' plots of one aircraft differ by each radar's range and
//! azimuth bias and by the difference of their time stamps, which moves a plot along the
//! aircraft's course by its speed. Those five numbers are learned per pair of radars
//! ([`SplitCals`], [`PairCal`]) from the radar-only tracks both feed: each track offers a pair
//! one offset per [`SPLIT_PLOTS`] new plots of the pair's leading radar, and the first that a
//! track offers is taken in by one Kalman update from the prior [`SPLIT_PRIOR`]. The later ones
//! of that track are left out: they share the track's own error (the floor, which no count of
//! plots takes away), and a track that is the two aircraft the detector looks for would teach
//! the pair its own offset. A calibration is used once [`SPLIT_CAL_TRACKS`] tracks have given it
//! a sample, and from then on a sample above [`SPLIT_CAL_GATE_CHI2`] is left out of it. Until
//! then the pair is judged on the prior alone: nothing expected, and the prior's covariance,
//! which hides more.
//!
//! **Raised** when some pair's statistic is above [`SPLIT_RAISE_CHI2`] (the 1e-4 quantile), or
//! [`SPLIT_RAISE_NEAR_CHI2`] with both radars near, on
//! [`SPLIT_PERSIST`] applied plots in a row. **Cleared** when [`SPLIT_CALM_PLOTS`] applied plots
//! in a row find every pair at or under [`SPLIT_CALM_CHI2`] (half the threshold: a pair between
//! the two neither raises nor clears), or at once when fewer than two radars have an applied plot on the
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
//! least [`SPLIT_OVERLAP_PLOTS`] applied plots on the track whose own fit (a line, or a quadratic,
//! of that radar's plots alone) is good. The caller takes from the residual what the calibration
//! of the two radars expects ([`TrackSplit::expected_offset`]). The same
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
/// Applied plots of a different radar that a track needs before rejected plots count against it.
pub const SPLIT_OVERLAP_PLOTS: usize = 4;
/// Plots of each radar inside the pair's window that a pair needs before it is compared, and
/// plots of each inside the span both cover.
pub const SPLIT_JOINT_PLOTS: usize = 3;
/// Plots of each radar inside the span both radars cover that a pair needs.
pub const SPLIT_COMMON_PLOTS: usize = 2;
/// Pairs of radars with a calibration at once ([`SplitCals`]).
pub const SPLIT_CAL_PAIRS: usize = 256;
/// Tracks that must have given a pair of radars a sample before its calibration is used.
pub const SPLIT_CAL_TRACKS: u16 = 8;
/// A sample above this on the calibration in use (chi-square, 2 degrees of freedom, the 1e-3
/// quantile) is not learned from: it may be the second aircraft the detector looks for.
pub const SPLIT_CAL_GATE_CHI2: f64 = 13.8;
/// Parameters of a pair's calibration: each radar's range bias (m) and azimuth bias (degrees),
/// and the difference of the two radars' time stamps (s).
pub const SPLIT_CAL_PARAMS: usize = 5;
/// Observations in a row above the threshold that raise the flag.
pub const SPLIT_PERSIST: u8 = 3;
/// Observations in a row with every pair at or under [`SPLIT_CALM_CHI2`] that clear a raised
/// flag.
pub const SPLIT_CALM_PLOTS: u8 = 3;
/// The chi-square (2 degrees of freedom) above which a pair counts as apart: the 1e-4 quantile.
pub const SPLIT_RAISE_CHI2: f64 = 18.4;
/// A raised flag is cleared by observations whose largest pair statistic, as a share of its own
/// threshold times [`SPLIT_RAISE_CHI2`], is at or under this: half the threshold, the 1e-2
/// quantile of chi-square with 2 degrees of freedom, under which 99 of 100 observations of one
/// aircraft lie (97 of 100 on the near threshold). An observation between this and the threshold neither raises nor clears.
pub const SPLIT_CALM_CHI2: f64 = SPLIT_RAISE_CHI2 / 2.0;
/// The chi-square above which a pair counts as apart when both its radars are within
/// [`SPLIT_NEAR_RANGE_M`] of their newest plots on the track: the 1e-3 quantile. Beyond that
/// range it is [`SPLIT_RAISE_CHI2`] (OA-TRK-486).
pub const SPLIT_RAISE_NEAR_CHI2: f64 = 13.8;
/// The range within which a radar's plots are judged on [`SPLIT_RAISE_NEAR_CHI2`], metres.
pub const SPLIT_NEAR_RANGE_M: f64 = 150_000.0;
/// Applied plots in a row with nothing to judge (no pair of radars with evidence, or a plot with
/// no height of its own) through which a raised flag and its counts are held as they are; one
/// more clears the flag.
pub const SPLIT_HOLD_PLOTS: u8 = 24;
/// First samples in a row, of as many tracks, that the gate left out and that lie on one side
/// of what the calibration expects, after which a pair's calibration starts again.
pub const SPLIT_RELEARN_TRACKS: u8 = 8;
/// What two radars' velocities of one aircraft may differ by, each axis (1 sigma, m/s), whatever
/// the fits say: ours.
pub const SPLIT_VEL_FLOOR_MPS: f64 = 1.0;
/// The chi-square (2 degrees of freedom) above which two radars' velocities on one track count
/// as apart. Far above the 18.4 of an offset: on the Knoxville and first Potomac recordings the
/// velocities of one aircraft's two paths were over 18.4 on 3 plots in a row on 28 and 9 tracks,
/// over 40 on 6 and none, and never over 100 (OA-TRK-485).
pub const SPLIT_VEL_RAISE_CHI2: f64 = 100.0;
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
/// The unit of a slot's stored range, metres (65,535 of them are 1,048 km).
const RANGE_UNIT_M: f64 = 16.0;
/// The units of a slot's stored azimuth to the circle.
const AZ_UNITS: f64 = 65_536.0;

/// What a pair of radars may differ by before anything is known of it (1 sigma): each radar's
/// range and azimuth bias, and the difference of their time stamps. The range and azimuth
/// figures are half the registration prior's (OA-TRK-445, `REG_PRIOR_SIGMA_RANGE_M`,
/// `REG_PRIOR_SIGMA_AZ_DEG`): a pair's offset carries each radar's floor ([`SPLIT_BIAS`]) as
/// well, and with it the largest difference of two radars on the four STARS recordings (150 m,
/// 0.22 degrees) sits at 2 sigma of the pair. The time figure is ours, from the same recordings,
/// where a long-range radar's plots are stamped 0.9 to 1.5 s later than a terminal radar's.
pub struct SplitPrior {
    pub range_m: f64,
    pub az_deg: f64,
    pub time_s: f64,
}
pub const SPLIT_PRIOR: SplitPrior = SplitPrior {
    range_m: 37.5,
    az_deg: 0.06,
    time_s: 1.5,
};
/// What a rejected plot's radar may differ from the radar feeding its track by before their
/// calibration is in use (1 sigma): the registration prior whole (OA-TRK-445) and the same time
/// figure. Wider than [`SPLIT_PRIOR`] because a rejected plot is one plot against the track's
/// prediction, with no fit of its own; OA-TRK-480 gives what the narrower one raised on the
/// recordings.
pub const SPLIT_REJECT_PRIOR: SplitPrior = SplitPrior {
    range_m: 75.0,
    az_deg: 0.12,
    time_s: 1.5,
};
/// What a calibration may drift by between two samples (1 sigma), so that it follows a slow
/// change and never closes: ours.
pub const SPLIT_DRIFT: SplitPrior = SplitPrior {
    range_m: 0.5,
    az_deg: 0.0005,
    time_s: 0.005,
};
/// The height error a plot's slant range is turned to a ground position with (1 sigma): this many
/// metres and this share of the height above the antenna. A Mode C height is a pressure height;
/// ours, from the same recordings.
pub const SPLIT_HEIGHT_M: f64 = 60.0;
pub const SPLIT_HEIGHT_SHARE: f64 = 0.04;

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

/// The covariance `[ee, en, nn]` in m^2 a track's own share of a radar's error adds to a plot of
/// range `range_m` and azimuth `az_deg`: [`bias_cov`] and, along the beam, the height error
/// ([`SPLIT_HEIGHT_M`], [`SPLIT_HEIGHT_SHARE`]) of a target `above_m` above the antenna, which
/// moves the ground position by the error times the tangent of the elevation.
pub fn floor_cov(range_m: f64, az_deg: f64, above_m: f64) -> [f64; 3] {
    let [ee, en, nn] = bias_cov(range_m, az_deg);
    let above = above_m.abs();
    let ground2 = range_m * range_m - above * above;
    // A target at or above the slant range has no ground position to be wrong about here; the
    // conversion refuses such a plot.
    if !positive(ground2) {
        return [ee, en, nn];
    }
    let sigma_h = SPLIT_HEIGHT_M + SPLIT_HEIGHT_SHARE * above;
    let slant = sigma_h * sigma_h * above * above / ground2;
    let az = az_deg.to_radians();
    let (s, c) = (oa_math::sin(az), oa_math::cos(az));
    [ee + slant * s * s, en + slant * s * c, nn + slant * c * c]
}

/// The 1e-4 upper quantile of chi-square with `dof` degrees of freedom (1 to 13).
fn chi2_limit(dof: usize) -> Option<f64> {
    match dof {
        1 => Some(15.14),
        2 => Some(18.42),
        3 => Some(21.11),
        4 => Some(23.51),
        5 => Some(25.74),
        6 => Some(27.86),
        7 => Some(29.88),
        8 => Some(31.83),
        9 => Some(33.72),
        10 => Some(35.56),
        11 => Some(37.37),
        12 => Some(39.13),
        13 => Some(40.87),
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

/// One applied plot: position in the record's local frame, metres, covariances `[ee, en, nn]`,
/// m^2 (the plot's own and the track's own share of the radar's error at the plot,
/// [`floor_cov`]), and the plot's range (m) and azimuth (degrees clockwise from north) at its
/// radar, which say how a bias of that radar moves it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitPlot {
    pub east_m: f64,
    pub north_m: f64,
    pub cov: [f64; 3],
    pub bias: [f64; 3],
    pub range_m: f64,
    pub az_deg: f64,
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
    /// The order in which the radar first had a plot applied (the record's counter, held at
    /// 65,535).
    born: u16,
    /// Plots taken, counted round [`SPLIT_PLOTS`]: 0 when a whole record of new plots is held.
    fresh: u8,
    /// Whole scans from the radar's newest held plot to its newest plot applied with no height
    /// of its own (held at 255): such a plot is not kept, but the radar is not silent.
    quiet: u8,
    period_ms: u32,
    plots: [PlotRec; SPLIT_PLOTS],
    /// The radar's floor covariance at its newest plot, `[ee, en, nn]`.
    bias: [f32; 3],
    /// The newest plot's azimuth, [`AZ_UNITS`] to the circle, and range, in [`RANGE_UNIT_M`].
    az_q: u16,
    range_q: u16,
}

const FREE_FIT: RadarFit = RadarFit {
    radar: FREE_RADAR,
    len: 0,
    born: 0,
    fresh: 0,
    quiet: 0,
    period_ms: 0,
    plots: [BLANK_PLOT; SPLIT_PLOTS],
    bias: [0.0; 3],
    az_q: 0,
    range_q: 0,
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

    /// The time the radar was last heard on the track: its newest held plot, or the newest plot
    /// with no height after it.
    fn heard_ms(&self) -> i64 {
        i64::from(self.last_ms())
            .saturating_add(i64::from(self.quiet).saturating_mul(i64::from(self.period_ms)))
    }

    /// The held plots at or after `lo`.
    fn since(&self, lo: i32) -> &[PlotRec] {
        let held = self.held();
        let at = held.iter().position(|p| p.t_ms >= lo).unwrap_or(held.len());
        held.get(at..).unwrap_or(&[])
    }

    /// The newest plot's range, metres, and the unit vector `(east, north)` of its beam.
    fn beam(&self) -> (f64, [f64; 2]) {
        let az = (f64::from(self.az_q) * 360.0 / AZ_UNITS).to_radians();
        (
            f64::from(self.range_q) * RANGE_UNIT_M,
            [oa_math::sin(az), oa_math::cos(az)],
        )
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
    born: u16,
    /// The pairs of radars this track has offered a sample for, for its whole life: one bit of
    /// sixteen a pair ([`pair_bit`]).
    taught: u16,
    active: bool,
    calm: u8,
    run: u8,
    /// Applied plots in a row with nothing to judge.
    unjudged: u8,
    /// The last observation found a pair above the threshold.
    apart: bool,
    freed: u16,
    /// The best pair statistic of each of the last [`SPLIT_PERSIST`] observations, oldest first.
    last_stats: [f32; 3],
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

/// The normal equations of one axis of a joint fit, at most four unknowns.
type Normal = ([[f64; 4]; 4], [f64; 4]);

/// The inverse of the leading `n` by `n` block of the symmetric positive definite `m` (Gauss and
/// Jordan, no pivoting: a pivot that is not above zero means the system is singular or not
/// positive definite and gives `None`).
fn invert(m: &[[f64; 4]; 4], n: usize) -> Option<[[f64; 4]; 4]> {
    let mut a = *m;
    let mut inv = [[0.0f64; 4]; 4];
    for (i, row) in inv.iter_mut().enumerate().take(n) {
        if let Some(v) = row.get_mut(i) {
            *v = 1.0;
        }
    }
    for col in 0..n {
        let pivot = *a.get(col)?.get(col)?;
        if !positive(pivot) {
            return None;
        }
        for k in 0..n {
            *a.get_mut(col)?.get_mut(k)? /= pivot;
            *inv.get_mut(col)?.get_mut(k)? /= pivot;
        }
        let (arow, irow) = (*a.get(col)?, *inv.get(col)?);
        for r in (0..n).filter(|r| *r != col) {
            let f = *a.get(r)?.get(col)?;
            for k in 0..n {
                *a.get_mut(r)?.get_mut(k)? -= f * arow.get(k)?;
                *inv.get_mut(r)?.get_mut(k)? -= f * irow.get(k)?;
            }
        }
    }
    Some(inv)
}

/// One axis of a joint fit: the offset of the first radar's plots from the second's, its
/// variance, and the slope of the common path at the evaluation time, per second.
#[derive(Debug, Clone, Copy, PartialEq)]
struct JointAxis {
    offset: f64,
    var: f64,
    slope: f64,
}

/// Weighted least squares of one axis of two radars' plots `a` and `b` with one path, a
/// polynomial of `degree` (1 or 2) in time from `tc_ms`, and a constant offset of `a` from it:
/// the offset, its variance, the slope at `tc_ms`, the chi-square and the degrees of freedom.
/// Time is taken in units of ten seconds so that the sums of its powers stay near one.
fn joint_wls(
    (a, b): (&[PlotRec], &[PlotRec]),
    axis: usize,
    tc_ms: i32,
    degree: usize,
) -> Option<(JointAxis, f64, usize)> {
    let n = degree + 2;
    let dof = (a.len() + b.len()).checked_sub(n)?;
    let (mut m, mut y): Normal = ([[0.0; 4]; 4], [0.0; 4]);
    let row_of = |p: &PlotRec, first: bool| -> Option<([f64; 4], f64, f64)> {
        let dt = (f64::from(p.t_ms) - f64::from(tc_ms)) / 10_000.0;
        let w = 1.0 / f64::from(*p.var.get(axis)?);
        // Zero, negative, infinite and NaN variances all give a weight that is not a positive
        // finite number.
        if !(w > 0.0 && w.is_finite()) {
            return None;
        }
        let mut h = [1.0, dt, 0.0, 0.0];
        if degree == 2 {
            h[2] = dt * dt;
        }
        if let Some(v) = h.get_mut(n - 1) {
            *v = if first { 1.0 } else { 0.0 };
        }
        Some((h, f64::from(*p.pos.get(axis)?), w))
    };
    let all = a
        .iter()
        .map(|p| (p, true))
        .chain(b.iter().map(|p| (p, false)));
    for (p, first) in all.clone() {
        let (h, x, w) = row_of(p, first)?;
        for (i, hi) in h.iter().enumerate().take(n) {
            for (k, hk) in h.iter().enumerate().take(n) {
                *m.get_mut(i)?.get_mut(k)? += w * hi * hk;
            }
            *y.get_mut(i)? += w * hi * x;
        }
    }
    let inv = invert(&m, n)?;
    let mut th = [0.0f64; 4];
    for (i, t) in th.iter_mut().enumerate().take(n) {
        *t = inv
            .get(i)?
            .iter()
            .zip(y.iter())
            .take(n)
            .map(|(c, v)| c * v)
            .sum();
    }
    let mut chi2 = 0.0;
    for (p, first) in all {
        let (h, x, w) = row_of(p, first)?;
        let fit: f64 = h.iter().zip(th.iter()).take(n).map(|(c, v)| c * v).sum();
        chi2 += w * (x - fit) * (x - fit);
    }
    let var = *inv.get(n - 1)?.get(n - 1)?;
    let axis = JointAxis {
        offset: *th.get(n - 1)?,
        var,
        slope: th[1] / 10.0,
    };
    (chi2.is_finite() && axis.offset.is_finite() && positive(var)).then_some((axis, chi2, dof))
}

/// The joint fit of one axis: the line, or the quadratic when the line's chi-square is above its
/// limit; `None` when neither is good.
fn joint_axis(pair: (&[PlotRec], &[PlotRec]), axis: usize, tc_ms: i32) -> Option<JointAxis> {
    [1usize, 2].into_iter().find_map(|degree| {
        let (fit, chi2, dof) = joint_wls(pair, axis, tc_ms, degree)?;
        chi2_limit(dof).is_some_and(|q| chi2 <= q).then_some(fit)
    })
}

/// What two radars' plots on one track say of each other: the offset of the first radar's path
/// from the second's (east, north, metres), its covariance `[ee, en, nn]` (the fit's and the two
/// radars' floors), the track's velocity (m/s), and how each calibration parameter moves the
/// offset ([`SPLIT_CAL_PARAMS`] columns of east and north).
#[derive(Debug, Clone, Copy, PartialEq)]
struct PairOffset {
    d: [f64; 2],
    cov: [f64; 3],
    partials: [[f64; SPLIT_CAL_PARAMS]; 2],
}

/// The plots of a pair of radars that are compared: those in the pair's window, the middle of
/// the window, and the middle of the span both radars cover.
struct PairWindow<'a> {
    a: &'a [PlotRec],
    b: &'a [PlotRec],
    mid_ms: i32,
    /// The span both radars cover: from the later of their first plots in the window to the
    /// earlier of their newest.
    common_ms: (i32, i32),
}

/// The window of a pair: from the later of the two radars' oldest plots, less the longer scan
/// period, to now. `None` unless each radar has [`SPLIT_JOINT_PLOTS`] plots in it and
/// [`SPLIT_COMMON_PLOTS`] inside the span both cover.
fn pair_window<'a>(a: &'a RadarFit, b: &'a RadarFit) -> Option<PairWindow<'a>> {
    if a.radar == FREE_RADAR || b.radar == FREE_RADAR {
        return None;
    }
    let period = i64::from(a.period_ms.max(b.period_ms));
    let from = i64::from(a.first_ms().max(b.first_ms())).saturating_sub(period);
    let from = i32::try_from(from).unwrap_or(i32::MIN);
    let (pa, pb) = (a.since(from), b.since(from));
    if pa.len() < SPLIT_JOINT_PLOTS || pb.len() < SPLIT_JOINT_PLOTS {
        return None;
    }
    let first = pa.first()?.t_ms.max(pb.first()?.t_ms);
    let last = a.last_ms().min(b.last_ms());
    let common = |p: &[PlotRec]| {
        p.iter()
            .filter(|x| x.t_ms >= first && x.t_ms <= last)
            .count()
    };
    if common(pa) < SPLIT_COMMON_PLOTS || common(pb) < SPLIT_COMMON_PLOTS {
        return None;
    }
    let lo = i64::from(pa.first()?.t_ms.min(pb.first()?.t_ms));
    let hi = i64::from(a.last_ms().max(b.last_ms()));
    Some(PairWindow {
        a: pa,
        b: pb,
        mid_ms: i32::try_from(i64::div_euclid(lo + hi, 2)).ok()?,
        common_ms: (first, last),
    })
}

/// One radar's own path along one axis at a time: where it is (metres) and how fast it moves
/// (metres a second), each with its variance.
#[derive(Debug, Clone, Copy, PartialEq)]
struct OwnAxis {
    at: f64,
    at_var: f64,
    slope: f64,
    slope_var: f64,
}

/// One radar's own path along one axis at `tc_ms`: the line through its plots, or the quadratic
/// when the line's chi-square is above its limit; `None` when neither is good.
fn own_path(plots: &[PlotRec], axis: usize, tc_ms: i32) -> Option<OwnAxis> {
    let mut pts = [(0.0, 0.0, 0.0); SPLIT_PLOTS];
    let mut n = 0;
    for (slot, p) in pts.iter_mut().zip(plots.iter()) {
        // Seconds, so that the slope is in metres a second.
        *slot = (
            (f64::from(p.t_ms) - f64::from(tc_ms)) / 1000.0,
            f64::from(*p.pos.get(axis)?),
            f64::from(*p.var.get(axis)?),
        );
        n += 1;
    }
    let pts = pts.get(..n)?;
    [1usize, 2].into_iter().find_map(|degree| {
        let (at, at_var, chi2, dof) = wls(pts, degree)?;
        if !chi2_limit(dof).is_some_and(|q| chi2 <= q) {
            return None;
        }
        let (mut s0, mut s1, mut s2, mut s3, mut s4) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut r0, mut r1, mut r2) = (0.0, 0.0, 0.0);
        for &(dt, x, var) in pts {
            let w = 1.0 / var;
            let d2 = dt * dt;
            s0 += w;
            s1 += w * dt;
            s2 += w * d2;
            s3 += w * d2 * dt;
            s4 += w * d2 * d2;
            r0 += w * x;
            r1 += w * x * dt;
            r2 += w * x * d2;
        }
        let (slope, slope_var) = if degree == 1 {
            let det = s0 * s2 - s1 * s1;
            ((s0 * r1 - s1 * r0) / det, s0 / det)
        } else {
            let det =
                s0 * (s2 * s4 - s3 * s3) - s1 * (s1 * s4 - s3 * s2) + s2 * (s1 * s3 - s2 * s2);
            let db = s0 * (r1 * s4 - s3 * r2) - r0 * (s1 * s4 - s3 * s2) + s2 * (s1 * r2 - r1 * s2);
            (db / det, (s0 * s4 - s2 * s2) / det)
        };
        (slope.is_finite() && positive(slope_var)).then_some(OwnAxis {
            at,
            at_var,
            slope,
            slope_var,
        })
    })
}

/// What two radars' plots say of each other when they lie on no one path with a constant offset
/// (the joint fit of an axis is bad) while each radar's own plots lie well on a path of their
/// own: the offset of the first radar's path from the second's at the middle of the span both
/// cover, as [`pair_offset`] gives it, and the chi-square (2 degrees of freedom, each axis alone)
/// of the difference of the two velocities there, on the two fits' variances and
/// [`SPLIT_VEL_FLOOR_MPS`] for each radar. Each radar's path is that of its plots inside that
/// span alone ([`SPLIT_JOINT_PLOTS`] of them or more), so that an aircraft in a turn gives both
/// radars one stretch of the turn. Two aircraft whose velocities differ, crossing or one
/// overtaking the other, give this; no calibration enters the velocities (a bias moves a path
/// and does not turn it). `None` when the pair has no window, its joint fit is good, a radar
/// has too few plots in the span or its own path there is not good.
fn pair_paths(a: &RadarFit, b: &RadarFit) -> Option<(PairOffset, f64)> {
    let w = pair_window(a, b)?;
    let joint_good = [0usize, 1]
        .iter()
        .all(|axis| joint_axis((w.a, w.b), *axis, w.mid_ms).is_some());
    if joint_good {
        return None;
    }
    let (first, last) = w.common_ms;
    let inside = |p: &'_ [PlotRec]| -> Option<(usize, usize)> {
        let from = p.iter().position(|x| x.t_ms >= first)?;
        let to = p.iter().rposition(|x| x.t_ms <= last)? + 1;
        (to >= from + SPLIT_JOINT_PLOTS).then_some((from, to))
    };
    let ((a0, a1), (b0, b1)) = (inside(w.a)?, inside(w.b)?);
    let (ca, cb) = (w.a.get(a0..a1)?, w.b.get(b0..b1)?);
    let mid = i32::try_from(i64::div_euclid(i64::from(first) + i64::from(last), 2)).ok()?;
    let (ae, an) = (own_path(ca, 0, mid)?, own_path(ca, 1, mid)?);
    let (be, bn) = (own_path(cb, 0, mid)?, own_path(cb, 1, mid)?);
    let floor = 2.0 * SPLIT_VEL_FLOOR_MPS * SPLIT_VEL_FLOOR_MPS;
    let apart = |x: &OwnAxis, y: &OwnAxis| {
        (x.slope - y.slope) * (x.slope - y.slope) / (x.slope_var + y.slope_var + floor)
    };
    let vel_chi2 = apart(&ae, &be) + apart(&an, &bn);
    let [bee, ben, bnn] = a.bias.map(f64::from);
    let [cee, cen, cnn] = b.bias.map(f64::from);
    let o = PairOffset {
        d: [ae.at - be.at, an.at - bn.at],
        cov: [
            ae.at_var + be.at_var + bee + cee,
            ben + cen,
            an.at_var + bn.at_var + bnn + cnn,
        ],
        partials: design(
            a.beam(),
            b.beam(),
            [(ae.slope + be.slope) / 2.0, (an.slope + bn.slope) / 2.0],
        ),
    };
    vel_chi2.is_finite().then_some((o, vel_chi2))
}

/// The bit of a track's sixteen that stands for the pair of radars `(lo, hi)`. Two pairs can
/// share a bit; a track that has offered one of them then offers the other no first sample.
fn pair_bit((lo, hi): (u16, u16)) -> u16 {
    1 << ((u32::from(lo) * 7 + u32::from(hi) * 13) % 16)
}

/// The offset of two radars' paths, `None` when the pair has no evidence. The window runs from
/// the later of the two radars' oldest plots, less the longer scan period, to now; each radar
/// needs [`SPLIT_JOINT_PLOTS`] plots in it and [`SPLIT_COMMON_PLOTS`] inside the span both
/// cover, and the joint fit of each axis must be good.
fn pair_offset(a: &RadarFit, b: &RadarFit) -> Option<PairOffset> {
    let w = pair_window(a, b)?;
    let (pa, pb, tc) = (w.a, w.b, w.mid_ms);
    let (e, n) = (joint_axis((pa, pb), 0, tc)?, joint_axis((pa, pb), 1, tc)?);
    let [bee, ben, bnn] = a.bias.map(f64::from);
    let [cee, cen, cnn] = b.bias.map(f64::from);
    Some(PairOffset {
        d: [e.offset, n.offset],
        cov: [e.var + bee + cee, ben + cen, n.var + bnn + cnn],
        partials: design(a.beam(), b.beam(), [e.slope, n.slope]),
    })
}

/// How each calibration parameter moves the offset of the first radar's plot from the second's,
/// east and north: the beams are each radar's range (m) and unit vector (east, north), `vel` the
/// track's velocity (m/s). A range bias moves a plot along its beam; an azimuth bias of one
/// degree moves it across, clockwise, by the range times one degree in radians; a time stamp
/// that is late by a second leaves the plot a second of flight behind.
fn design(
    (ra, ua): (f64, [f64; 2]),
    (rb, ub): (f64, [f64; 2]),
    vel: [f64; 2],
) -> [[f64; SPLIT_CAL_PARAMS]; 2] {
    let (ka, kb) = (ra.to_radians(), rb.to_radians());
    [
        [ua[0], ua[1] * ka, -ub[0], -ub[1] * kb, vel[0]],
        [ua[1], -ua[0] * ka, -ub[1], ub[0] * kb, vel[1]],
    ]
}

/// One pair of radars' calibration: what the two radars' plots of one aircraft differ by, learned
/// from the tracks both feed. Plain data (A7.2: cold, per pair). `theta` is the first radar's
/// range bias (m) and azimuth bias (degrees), the second's, and the time difference (s); `p` its
/// covariance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairCal {
    /// The pair, lower radar first; [`FREE_RADAR`] in a slot not in use.
    lo: u16,
    hi: u16,
    /// Tracks that have given a sample (held at 65,535), and samples taken.
    tracks: u16,
    samples: u32,
    /// First samples in a row that the gate left out and that lie on one side, the mean of what
    /// they lay from the expected offset (east and north, whole metres), and the times the
    /// calibration has started again for [`SPLIT_RELEARN_TRACKS`] of them (held at 255).
    gated_run: u8,
    gated_mean: [i16; 2],
    restarts: u8,
    theta: [f64; SPLIT_CAL_PARAMS],
    p: [[f64; SPLIT_CAL_PARAMS]; SPLIT_CAL_PARAMS],
}

/// The variance `prior` gives each calibration parameter.
fn prior_var(prior: &SplitPrior) -> [f64; SPLIT_CAL_PARAMS] {
    let (r, a, t) = (prior.range_m, prior.az_deg, prior.time_s);
    [r * r, a * a, r * r, a * a, t * t]
}

/// The drift variance each sample adds to each calibration parameter.
fn drift_var() -> [f64; SPLIT_CAL_PARAMS] {
    let (r, a, t) = (SPLIT_DRIFT.range_m, SPLIT_DRIFT.az_deg, SPLIT_DRIFT.time_s);
    [r * r, a * a, r * r, a * a, t * t]
}

const FREE_CAL: PairCal = PairCal {
    lo: FREE_RADAR,
    hi: FREE_RADAR,
    tracks: 0,
    samples: 0,
    gated_run: 0,
    gated_mean: [0; 2],
    restarts: 0,
    theta: [0.0; SPLIT_CAL_PARAMS],
    p: [[0.0; SPLIT_CAL_PARAMS]; SPLIT_CAL_PARAMS],
};

impl PairCal {
    fn new(lo: u16, hi: u16) -> Self {
        Self::with_prior(lo, hi, &SPLIT_PRIOR)
    }

    /// A calibration that knows nothing but `prior`.
    fn with_prior(lo: u16, hi: u16, prior: &SplitPrior) -> Self {
        let mut c = PairCal { lo, hi, ..FREE_CAL };
        for ((row, i), v) in c.p.iter_mut().zip(0..).zip(prior_var(prior)) {
            if let Some(d) = row.get_mut(i) {
                *d = v;
            }
        }
        c
    }

    /// Tracks that have given the pair a sample.
    pub fn tracks(&self) -> u16 {
        self.tracks
    }

    /// Samples the calibration has learned from.
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// The times the calibration has started again because the gate left out
    /// [`SPLIT_RELEARN_TRACKS`] tracks in a row on one side.
    pub fn restarts(&self) -> u8 {
        self.restarts
    }

    /// Notes a first sample that the gate left out, `resid` from the expected offset (east and
    /// north, metres). One that lies on the side of those before it (their mean and it make an
    /// angle under a right angle) lengthens the run; one that does not starts a run of its own.
    /// True when the run has reached [`SPLIT_RELEARN_TRACKS`]: the radars no longer differ by what
    /// was learned, and the calibration is to start again.
    fn gated_sample(&mut self, resid: [f64; 2]) -> bool {
        let r = resid.map(|v| oa_math::min_f64(oa_math::max_f64(v, -32_000.0), 32_000.0));
        let mean = self.gated_mean.map(f64::from);
        let same_side = self.gated_run > 0 && r[0] * mean[0] + r[1] * mean[1] > 0.0;
        let n = if same_side {
            self.gated_run.saturating_add(1)
        } else {
            1
        };
        let k = f64::from(n);
        let from = if same_side { mean } else { [0.0; 2] };
        self.gated_mean = [0, 1].map(|i| {
            let (m, x) = (
                from.get(i).copied().unwrap_or(0.0),
                r.get(i).copied().unwrap_or(0.0),
            );
            oa_ieee::round(m + (x - m) / k) as i16
        });
        self.gated_run = n;
        n >= SPLIT_RELEARN_TRACKS
    }

    /// The parameters: the lower radar's range bias (m) and azimuth bias (degrees), the higher
    /// radar's, and the time difference (s).
    pub fn theta(&self) -> [f64; SPLIT_CAL_PARAMS] {
        self.theta
    }

    /// Whether the calibration is used: [`SPLIT_CAL_TRACKS`] tracks have given it a sample.
    pub fn in_use(&self) -> bool {
        self.tracks >= SPLIT_CAL_TRACKS
    }

    /// `H P` for the two rows of `h`.
    fn hp(&self, h: &[[f64; SPLIT_CAL_PARAMS]; 2]) -> [[f64; SPLIT_CAL_PARAMS]; 2] {
        let mut out = [[0.0; SPLIT_CAL_PARAMS]; 2];
        for (o, hr) in out.iter_mut().zip(h.iter()) {
            for (k, v) in o.iter_mut().enumerate() {
                *v = hr
                    .iter()
                    .zip(self.p.iter())
                    .map(|(x, prow)| x * prow.get(k).copied().unwrap_or(0.0))
                    .sum();
            }
        }
        out
    }

    /// What the calibration expects the offset to be, and the covariance `[ee, en, nn]` that
    /// its uncertainty adds.
    fn expect(&self, h: &[[f64; SPLIT_CAL_PARAMS]; 2]) -> ([f64; 2], [f64; 3]) {
        let dot = |x: &[f64; SPLIT_CAL_PARAMS], y: &[f64; SPLIT_CAL_PARAMS]| -> f64 {
            x.iter().zip(y.iter()).map(|(p, q)| p * q).sum()
        };
        let hp = self.hp(h);
        (
            [dot(&h[0], &self.theta), dot(&h[1], &self.theta)],
            [dot(&hp[0], &h[0]), dot(&hp[0], &h[1]), dot(&hp[1], &h[1])],
        )
    }

    /// Takes the offset `o` as a sample (one Kalman update of the parameters, then the drift).
    /// A sample whose covariance with the calibration's is not positive definite changes nothing.
    fn learn(&mut self, o: &PairOffset) {
        let (mean, add) = self.expect(&o.partials);
        let s = [o.cov[0] + add[0], o.cov[1] + add[1], o.cov[2] + add[2]];
        let det = s[0] * s[2] - s[1] * s[1];
        if !(positive(det) && positive(s[0])) {
            return;
        }
        let si = [s[2] / det, -s[1] / det, s[0] / det];
        let r = [o.d[0] - mean[0], o.d[1] - mean[1]];
        let hp = self.hp(&o.partials);
        // The gain's two columns: `P H' S^-1`.
        let mut gain = [[0.0f64; 2]; SPLIT_CAL_PARAMS];
        for (g, (x, y)) in gain.iter_mut().zip(hp[0].iter().zip(hp[1].iter())) {
            *g = [x * si[0] + y * si[1], x * si[1] + y * si[2]];
        }
        for (t, g) in self.theta.iter_mut().zip(gain.iter()) {
            *t += g[0] * r[0] + g[1] * r[1];
        }
        let drift = drift_var();
        let old = self.p;
        for (i, row) in self.p.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                // Symmetric by construction: the mean of the two halves keeps it so in rounding.
                let half = |i: usize, k: usize| -> f64 {
                    let g = gain.get(i).copied().unwrap_or([0.0; 2]);
                    let (x, y) = (
                        hp[0].get(k).copied().unwrap_or(0.0),
                        hp[1].get(k).copied().unwrap_or(0.0),
                    );
                    old.get(i).and_then(|r| r.get(k)).copied().unwrap_or(0.0) - g[0] * x - g[1] * y
                };
                *v = 0.5 * (half(i, k) + half(k, i));
                if i == k {
                    *v += drift.get(i).copied().unwrap_or(0.0);
                }
            }
        }
        self.samples = self.samples.saturating_add(1);
    }
}

/// What the calibrations have counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CalCounts {
    /// Samples learned from, and samples left out as above [`SPLIT_CAL_GATE_CHI2`].
    pub samples: u64,
    pub gated: u64,
    /// Pairs with a calibration, and those of them in use.
    pub pairs: u32,
    pub pairs_in_use: u32,
    /// Samples of a pair that found the table full: the pair has no calibration.
    pub table_full: u64,
    /// Samples left out because their track had given the pair one.
    pub later: u64,
    /// Times a calibration started again: for [`SPLIT_RELEARN_TRACKS`] tracks in a row that the
    /// gate left out on one side, or for its radar's registration starting again.
    pub restarts: u64,
}

/// The calibrations of the pairs of radars: [`SPLIT_CAL_PAIRS`] at most, never dropped. A pair
/// past the limit has none and is judged on the prior alone. Plain data (A7.2: cold, one per
/// fusion).
#[derive(Debug, Clone, PartialEq)]
pub struct SplitCals {
    pairs: [PairCal; SPLIT_CAL_PAIRS],
    used: usize,
    samples: u64,
    gated: u64,
    table_full: u64,
    later: u32,
    restarts: u16,
    /// The threshold of a pair near both its radars, in hundredths
    /// ([`SPLIT_RAISE_NEAR_CHI2`] unless set).
    near_centi: u16,
}

impl Default for SplitCals {
    fn default() -> Self {
        Self::new()
    }
}

impl SplitCals {
    pub const fn new() -> Self {
        SplitCals {
            pairs: [FREE_CAL; SPLIT_CAL_PAIRS],
            used: 0,
            samples: 0,
            gated: 0,
            table_full: 0,
            later: 0,
            restarts: 0,
            near_centi: (SPLIT_RAISE_NEAR_CHI2 * 100.0) as u16,
        }
    }

    /// Sets the threshold of a pair near both its radars, for measurement, to the hundredth:
    /// [`SPLIT_RAISE_CHI2`] makes every pair judged on one threshold. A value outside 1 to 600
    /// is ignored.
    pub fn set_near_chi2(&mut self, chi2: f64) {
        if (1.0..=600.0).contains(&chi2) {
            self.near_centi = oa_ieee::round(chi2 * 100.0) as u16;
        }
    }

    /// The threshold of a pair near both its radars.
    pub fn near_chi2(&self) -> f64 {
        f64::from(self.near_centi) / 100.0
    }

    /// Starts again the calibration of every pair that `radar` is in: the radar was re-aligned
    /// or its clock stepped, and what was learned of it no longer holds. Until
    /// [`SPLIT_CAL_TRACKS`] tracks have taught a pair again it is judged on the prior.
    pub fn restart_radar(&mut self, radar: u16) {
        let mut n = 0u16;
        for c in self.pairs.iter_mut().take(self.used) {
            if (c.lo == radar || c.hi == radar) && (c.tracks > 0 || c.samples > 0) {
                let restarts = c.restarts.saturating_add(1);
                *c = PairCal {
                    restarts,
                    ..PairCal::new(c.lo, c.hi)
                };
                n += 1;
            }
        }
        self.restarts = self.restarts.saturating_add(n);
    }

    /// The calibration of the pair of radars `x` and `y`, in either order, if it has one.
    pub fn pair(&self, x: u16, y: u16) -> Option<&PairCal> {
        let (lo, hi) = (x.min(y), x.max(y));
        self.pairs
            .get(..self.used)?
            .iter()
            .find(|c| c.lo == lo && c.hi == hi)
    }

    pub fn counts(&self) -> CalCounts {
        let held = self.pairs.get(..self.used).unwrap_or(&[]);
        CalCounts {
            samples: self.samples,
            gated: self.gated,
            pairs: u32::try_from(held.len()).unwrap_or(u32::MAX),
            pairs_in_use: u32::try_from(held.iter().filter(|c| c.in_use()).count())
                .unwrap_or(u32::MAX),
            table_full: self.table_full,
            later: u64::from(self.later),
            restarts: u64::from(self.restarts),
        }
    }

    /// The statistic of the offset `o` of the pair `(lo, hi)`, lower radar first: the chi-square
    /// (2 degrees of freedom) of the offset less what the pair's calibration expects, on the
    /// offset's covariance and the calibration's. A pair with no calibration in use is judged
    /// on the prior: nothing expected, and the prior's covariance.
    fn stat(&self, (lo, hi): (u16, u16), o: &PairOffset) -> Option<f64> {
        let prior = PairCal::new(lo, hi);
        let cal = self.pair(lo, hi).filter(|c| c.in_use()).unwrap_or(&prior);
        let (mean, add) = cal.expect(&o.partials);
        quad_form(
            [o.d[0] - mean[0], o.d[1] - mean[1]],
            [o.cov[0] + add[0], o.cov[1] + add[1], o.cov[2] + add[2]],
        )
    }

    /// What a plot of the radar `x` is expected to lie from the path of the radar `y` by, with
    /// the covariance `[ee, en, nn]` of that expectation: the calibration of the pair when it is
    /// in use, else nothing expected and the covariance of [`SPLIT_REJECT_PRIOR`]. The beams and
    /// `vel` are as for [`design`], `x`'s first.
    fn expect_between(
        &self,
        (x, bx): (u16, (f64, [f64; 2])),
        (y, by): (u16, (f64, [f64; 2])),
        vel: [f64; 2],
    ) -> ([f64; 2], [f64; 3]) {
        let prior = PairCal::with_prior(x.min(y), x.max(y), &SPLIT_REJECT_PRIOR);
        let cal = self.pair(x, y).filter(|c| c.in_use()).unwrap_or(&prior);
        if x <= y {
            return cal.expect(&design(bx, by, vel));
        }
        // The calibration is of the lower radar from the higher: the other way round.
        let (mean, cov) = cal.expect(&design(by, bx, vel));
        ([-mean[0], -mean[1]], cov)
    }

    /// Offers the offset `o` of the pair `(lo, hi)` as a sample; `first` when the track has
    /// offered this pair none before. Only a track's first sample is learned from: its later
    /// ones are counted and left out. Once the calibration is in use, a first sample whose
    /// statistic is above [`SPLIT_CAL_GATE_CHI2`] is counted and left out as well; when
    /// [`SPLIT_RELEARN_TRACKS`] of those in a row lie on one side, the calibration starts again
    /// from the prior (it is two aircraft on one track that the gate is for, and that many
    /// tracks in a row on one side are the radars, not aircraft). True when it was learned from.
    fn offer(&mut self, (lo, hi): (u16, u16), o: &PairOffset, first: bool) -> bool {
        let at = match self
            .pairs
            .get(..self.used)
            .and_then(|p| p.iter().position(|c| c.lo == lo && c.hi == hi))
        {
            Some(i) => i,
            None => {
                let Some(slot) = self.pairs.get_mut(self.used) else {
                    self.table_full = self.table_full.saturating_add(1);
                    return false;
                };
                *slot = PairCal::new(lo, hi);
                self.used += 1;
                self.used - 1
            }
        };
        if !first {
            self.later = self.later.saturating_add(1);
            return false;
        }
        let in_use = self.pairs.get(at).is_some_and(PairCal::in_use);
        let gated = in_use
            && !self
                .stat((lo, hi), o)
                .is_some_and(|c| c <= SPLIT_CAL_GATE_CHI2);
        let Some(cal) = self.pairs.get_mut(at) else {
            return false;
        };
        if gated {
            self.gated = self.gated.saturating_add(1);
            let (mean, _) = cal.expect(&o.partials);
            if cal.gated_sample([o.d[0] - mean[0], o.d[1] - mean[1]]) {
                let restarts = cal.restarts.saturating_add(1);
                *cal = PairCal {
                    restarts,
                    ..PairCal::new(lo, hi)
                };
                self.restarts = self.restarts.saturating_add(1);
            }
            return false;
        }
        cal.learn(o);
        cal.gated_run = 0;
        cal.tracks = cal.tracks.saturating_add(1);
        self.samples = self.samples.saturating_add(1);
        true
    }
}

/// The offset of the pair as the lower radar's from the higher's, with the pair in that order.
fn ordered_offset(a: &RadarFit, b: &RadarFit) -> Option<((u16, u16), PairOffset)> {
    let (x, y) = if a.radar <= b.radar { (a, b) } else { (b, a) };
    Some(((x.radar, y.radar), pair_offset(x, y)?))
}

/// The pair statistic of two radars' plots, `None` when the pair has no evidence: that of the
/// offset of their paths ([`pair_offset`]). When the two lie on no one path ([`pair_paths`]) it
/// is the larger of the statistic of the offset of the two paths where both are seen and that
/// of their velocities as a share of its own threshold ([`SPLIT_VEL_RAISE_CHI2`]) times
/// [`SPLIT_RAISE_CHI2`], and only when it is above [`SPLIT_RAISE_CHI2`]: two paths that are
/// close and alike where they cross are no evidence of one aircraft, so they are nothing to
/// judge. With no calibrations (`None`) an offset is judged on its own covariance alone.
fn pair_stat(a: &RadarFit, b: &RadarFit, cals: Option<&SplitCals>) -> Option<f64> {
    let (x, y) = if a.radar <= b.radar { (a, b) } else { (b, a) };
    let of = |o: &PairOffset| match cals {
        Some(c) => c.stat((x.radar, y.radar), o),
        None => quad_form(o.d, o.cov),
    };
    if let Some(o) = pair_offset(x, y) {
        return of(&o);
    }
    let (o, vel) = pair_paths(x, y)?;
    let vel = vel * SPLIT_RAISE_CHI2 / SPLIT_VEL_RAISE_CHI2;
    let chi2 = oa_math::max_f64(of(&o).unwrap_or(0.0), vel);
    (chi2 > SPLIT_RAISE_CHI2).then_some(chi2)
}

/// [`pair_stat`] as a share of the pair's own threshold, times [`SPLIT_RAISE_CHI2`], so that one
/// number is compared with that for every pair: a pair whose two radars are both within
/// [`SPLIT_NEAR_RANGE_M`] of their newest plots is judged on the calibrations' near threshold
/// ([`SPLIT_RAISE_NEAR_CHI2`] unless set), any other on [`SPLIT_RAISE_CHI2`].
fn pair_stat_scaled(a: &RadarFit, b: &RadarFit, cals: Option<&SplitCals>) -> Option<f64> {
    let chi2 = pair_stat(a, b, cals)?;
    let near = oa_math::max_f64(a.beam().0, b.beam().0) < SPLIT_NEAR_RANGE_M;
    let limit = cals
        .filter(|_| near)
        .map_or(SPLIT_RAISE_CHI2, SplitCals::near_chi2);
    Some(chi2 * SPLIT_RAISE_CHI2 / limit)
}

/// How a pair of radars on one track was judged ([`PairView`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairKind {
    /// Nothing to judge: a radar has too few plots in the pair's window or in the span both
    /// cover ([`pair_window`]).
    Few,
    /// Nothing to judge: the plots are there and lie on no one path, nor each radar's on a
    /// path of its own.
    NoPath,
    /// One path with a constant offset holds both radars' plots ([`pair_offset`]).
    Joint,
    /// Each radar's plots lie on a path of their own and on no common one ([`pair_paths`]).
    Paths,
}

/// What the detector makes of one pair of radars on a track, for measurement: no decision reads
/// it. A7.2: cold. `radars` is the pair, lower first, and `plots` the plots each holds; `chi2`
/// is the statistic as a share of the pair's own threshold times [`SPLIT_RAISE_CHI2`] (what
/// [`SPLIT_RAISE_CHI2`] is compared with; 0 with nothing to judge, or for two paths that are
/// alike); `limit` the pair's own threshold; `resid` the offset of the lower radar's path from
/// the higher's less what the calibration expects (east, north, metres) and `cov` the
/// covariance `[ee, en, nn]` it is judged on; `in_use` whether the pair's calibration is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairView {
    pub radars: (u16, u16),
    pub plots: (u8, u8),
    pub kind: PairKind,
    pub chi2: f64,
    pub limit: f64,
    pub resid: [f64; 2],
    pub cov: [f64; 3],
    pub in_use: bool,
}

impl SplitCals {
    /// The offset `o` of the pair `(lo, hi)` less what its calibration expects, and the
    /// covariance it is judged on, as [`SplitCals::stat`] takes them.
    fn judged(&self, (lo, hi): (u16, u16), o: &PairOffset) -> ([f64; 2], [f64; 3]) {
        let prior = PairCal::new(lo, hi);
        let cal = self.pair(lo, hi).filter(|c| c.in_use()).unwrap_or(&prior);
        let (mean, add) = cal.expect(&o.partials);
        (
            [o.d[0] - mean[0], o.d[1] - mean[1]],
            [o.cov[0] + add[0], o.cov[1] + add[1], o.cov[2] + add[2]],
        )
    }
}

/// [`PairView`] of two radars' plots; `None` when either slot is free.
fn pair_view(a: &RadarFit, b: &RadarFit, cals: Option<&SplitCals>) -> Option<PairView> {
    if a.radar == FREE_RADAR || b.radar == FREE_RADAR {
        return None;
    }
    let (x, y) = if a.radar <= b.radar { (a, b) } else { (b, a) };
    let near = oa_math::max_f64(x.beam().0, y.beam().0) < SPLIT_NEAR_RANGE_M;
    let limit = cals
        .filter(|_| near)
        .map_or(SPLIT_RAISE_CHI2, SplitCals::near_chi2);
    let (kind, o) = match (pair_offset(x, y), pair_paths(x, y)) {
        (Some(o), _) => (PairKind::Joint, Some(o)),
        (None, Some((o, _))) => (PairKind::Paths, Some(o)),
        (None, None) if pair_window(x, y).is_none() => (PairKind::Few, None),
        (None, None) => (PairKind::NoPath, None),
    };
    let (resid, cov) = match (o, cals) {
        (Some(o), Some(c)) => c.judged((x.radar, y.radar), &o),
        (Some(o), None) => (o.d, o.cov),
        (None, _) => ([0.0; 2], [0.0; 3]),
    };
    Some(PairView {
        radars: (x.radar, y.radar),
        plots: (x.len, y.len),
        kind,
        chi2: pair_stat_scaled(x, y, cals).unwrap_or(0.0),
        limit,
        resid,
        cov,
        in_use: cals
            .and_then(|c| c.pair(x.radar, y.radar))
            .is_some_and(PairCal::in_use),
    })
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
            taught: 0,
            active: false,
            calm: 0,
            run: 0,
            unjudged: 0,
            apart: false,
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

    /// Whether the last observation found a pair of radars' applied plots apart.
    pub fn is_apart(&self) -> bool {
        self.apart
    }

    /// Whether a caller that frees plots leaves `radar`'s plots on this track free: the flag is up
    /// and `radar` is the later of the pair that disagrees.
    pub fn frees(&self, radar: u16) -> bool {
        self.active && self.freed == radar
    }

    /// The statistic a threshold has to be under for the flag to be up now: the least pair
    /// statistic of the last [`SPLIT_PERSIST`] observations, 0 before there have been that many.
    pub fn stat_run(&self) -> f64 {
        let [x, y, z] = self.last_stats.map(f64::from);
        oa_math::min_f64(oa_math::min_f64(x, y), z)
    }

    /// The newest plot held for `radar`, east and north in the record's frame, metres (tests).
    #[cfg(test)]
    pub(crate) fn newest_pos(&self, radar: u16) -> Option<[f32; 2]> {
        let fit = self.slots.iter().find(|s| s.radar == radar)?;
        fit.held().last().map(|p| p.pos)
    }

    /// The floor covariance held for `radar`, that of its newest plot (tests).
    #[cfg(test)]
    pub(crate) fn newest_floor(&self, radar: u16) -> Option<[f32; 3]> {
        self.slots.iter().find(|s| s.radar == radar).map(|s| s.bias)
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
        self.observe_cal((radar, t_ns, period_ns), plot, evidence, None)
    }

    /// [`TrackSplit::observe_with`] with the calibrations of the pairs of radars
    /// ([`SplitCals`]): each pair is judged on its calibration, and a pair whose two radars
    /// have each taken a whole record of new plots since they last gave a sample gives one.
    pub fn observe_cal(
        &mut self,
        (radar, t_ns, period_ns): (u16, i64, i64),
        plot: &SplitPlot,
        evidence: Option<&SplitEvidence>,
        cals: Option<&mut SplitCals>,
    ) -> SplitObs {
        let none = SplitObs {
            edge: SplitEdge::Same,
            evicted: false,
        };
        let finite = [plot.east_m, plot.north_m]
            .iter()
            .chain(plot.cov.iter())
            .chain(plot.bias.iter())
            .chain([plot.range_m, plot.az_deg].iter())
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
        let (mut fresh, mut took) = (false, false);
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
                took = true;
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
                s.quiet = 0;
                s.bias = plot.bias.map(|v| v as f32);
                s.fresh = (s.fresh + 1) % SPLIT_PLOTS as u8;
                // Whole units, wrapped to the circle and held at the largest range.
                let az = oa_ieee::round(oa_math::rem_euclid(plot.az_deg, 360.0) * AZ_UNITS / 360.0);
                s.az_q = (az as u32 % AZ_UNITS as u32) as u16;
                let range = oa_ieee::round(plot.range_m / RANGE_UNIT_M);
                s.range_q = oa_math::min_f64(oa_math::max_f64(range, 0.0), 65_535.0) as u16;
            }
        }
        if fresh {
            self.born = self.born.saturating_add(1);
        }
        self.drop_silent(now);
        let mut cals = cals;
        if let (Some(c), Some(at)) = (cals.as_deref_mut(), at.filter(|_| took)) {
            self.give_samples(at, c);
        }
        let edge = self.judge_cal(evidence.map(|e| (e, t_ns)), cals.as_deref());
        SplitObs { edge, evicted }
    }

    /// Offers the calibrations a sample of this track for each pair that the radar in slot `at`,
    /// which has just taken a plot, leads: the radar of a pair with the longer scan period (the
    /// lower radar when they are equal) leads it. A sample is offered each time the leading radar
    /// has taken [`SPLIT_PLOTS`] more plots, both radars holding that many, and only the first
    /// that the track offers a pair in its life is a first sample ([`SplitCals::offer`]).
    fn give_samples(&mut self, at: usize, cals: &mut SplitCals) {
        let Some(lead) = self.slots.get(at).copied() else {
            return;
        };
        let whole = |s: &RadarFit| s.radar != FREE_RADAR && usize::from(s.len) == SPLIT_PLOTS;
        if !(whole(&lead) && lead.fresh == 0) {
            return;
        }
        for k in (0..SPLIT_RADAR_SLOTS).filter(|k| *k != at) {
            let Some(other) = self.slots.get(k).copied().filter(whole) else {
                continue;
            };
            let leads = (lead.period_ms, other.radar) > (other.period_ms, lead.radar);
            if !leads {
                continue;
            }
            let Some((pair, o)) = ordered_offset(&lead, &other) else {
                continue;
            };
            // One sample a pair for the track's life, learned from or not: a radar that fades
            // and comes back does not make the track count twice, and a sample the gate left
            // out is not offered again until noise lets one through.
            let bit = pair_bit(pair);
            let first = self.taught & bit == 0;
            self.taught |= bit;
            cals.offer(pair, &o, first);
        }
    }

    /// A radar silent for more than its allowance at `now_ms` (from the record's base) no longer
    /// speaks for the track.
    fn drop_silent(&mut self, now_ms: i32) {
        for s in &mut self.slots {
            let hold = i64::from(s.period_ms).saturating_mul(CODE_SILENT_SCANS);
            if s.radar != FREE_RADAR && i64::from(now_ms).saturating_sub(s.heard_ms()) > hold {
                *s = FREE_FIT;
            }
        }
    }

    /// Notes a plot of `radar` at `t_ns` that was applied to the track but has no height of its
    /// own, so that where it lies says nothing (OA-TRK-479). The radar is heard, not silent; the
    /// plot is one with nothing to judge, through [`SPLIT_HOLD_PLOTS`] of which a raised flag is
    /// held. A radar with no plot held on the track is not noted.
    pub fn touch(&mut self, radar: u16, t_ns: i64) -> SplitEdge {
        let Some(now) = offset_ms(self.base_ns, t_ns) else {
            return SplitEdge::Same;
        };
        let Some(s) = self
            .slots
            .iter_mut()
            .find(|s| s.radar == radar && s.len > 0)
        else {
            return SplitEdge::Same;
        };
        let scans = i64::from(now)
            .saturating_sub(i64::from(s.last_ms()))
            .checked_div(i64::from(s.period_ms))
            .unwrap_or(0);
        s.quiet = s
            .quiet
            .max(u8::try_from(scans.clamp(0, 255)).unwrap_or(u8::MAX));
        self.drop_silent(now);
        self.unjudged_plot()
    }

    /// One more applied plot with nothing to judge: the flag and its counts stay as they are
    /// through [`SPLIT_HOLD_PLOTS`] of them in a row, and the next clears a raised flag. Fewer
    /// than two radars clear it at once, as always.
    fn unjudged_plot(&mut self) -> SplitEdge {
        self.unjudged = self.unjudged.saturating_add(1);
        if self.active && (self.radars_held() < 2 || self.unjudged > SPLIT_HOLD_PLOTS) {
            self.active = false;
            self.run = 0;
            self.calm = 0;
            self.unjudged = 0;
            self.apart = false;
            self.freed = FREE_RADAR;
            self.last_stats = [0.0; 3];
            return SplitEdge::Cleared;
        }
        SplitEdge::Same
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
        let held = self.apart || evidence.is_some_and(|e| self.evidence_radar(e, now_ns).is_some());
        if !self.active || held {
            return false;
        }
        self.active = false;
        self.run = 0;
        self.calm = 0;
        self.freed = FREE_RADAR;
        true
    }

    /// What a plot of `radar`, at `range_m` and `az_deg` from it, is expected to lie from this
    /// track by, and the covariance of that, on the calibration of `radar` with the radar that
    /// feeds the track: the one with the most applied plots held, at least
    /// [`SPLIT_OVERLAP_PLOTS`] (the first slot on a tie). `vel` is the track's velocity, m/s.
    /// `None` when no other radar feeds the track so.
    pub fn expected_offset(
        &self,
        radar: u16,
        (range_m, az_deg): (f64, f64),
        vel: [f64; 2],
        cals: &SplitCals,
    ) -> Option<([f64; 2], [f64; 3])> {
        let mut feeder: Option<&RadarFit> = None;
        for s in &self.slots {
            let fit = s.radar != FREE_RADAR
                && s.radar != radar
                && usize::from(s.len) >= SPLIT_OVERLAP_PLOTS;
            if fit && feeder.is_none_or(|f| s.len > f.len) {
                feeder = Some(s);
            }
        }
        let feeder = feeder?;
        let az = az_deg.to_radians();
        let beam = (range_m, [oa_math::sin(az), oa_math::cos(az)]);
        Some(cals.expect_between((radar, beam), (feeder.radar, feeder.beam()), vel))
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

    /// Each pair of radars that holds plots on the track as the detector judges it now
    /// ([`PairView`]), into `out`; the number written. For measurement: nothing is changed.
    pub fn views(&self, cals: Option<&SplitCals>, out: &mut [PairView; 6]) -> usize {
        let mut n = 0;
        let mut rest = self.slots.as_slice();
        while let Some((a, others)) = rest.split_first() {
            for b in others {
                if let (Some(v), Some(slot)) = (pair_view(a, b, cals), out.get_mut(n)) {
                    *slot = v;
                    n += 1;
                }
            }
            rest = others;
        }
        n
    }

    /// The observations in a row over the threshold, the calm ones in a row while raised, and
    /// the applied plots in a row with nothing to judge. For measurement.
    pub fn counts(&self) -> (u8, u8, u8) {
        (self.run, self.calm, self.unjudged)
    }

    #[cfg(test)]
    fn judge(&mut self) -> SplitEdge {
        self.judge_with(None)
    }

    fn judge_with(&mut self, ev: Option<(&SplitEvidence, i64)>) -> SplitEdge {
        self.judge_cal(ev, None)
    }

    fn judge_cal(
        &mut self,
        ev: Option<(&SplitEvidence, i64)>,
        cals: Option<&SplitCals>,
    ) -> SplitEdge {
        // The pair with the largest statistic among those with evidence.
        let mut best = 0.0f64;
        let mut best_pair: Option<(u16, u16, u16, u16)> = None;
        let mut any_pair = false;
        let mut rest = self.slots.as_slice();
        while let Some((a, others)) = rest.split_first() {
            for b in others {
                // A free slot holds no plots, so a pair with one has no evidence.
                let Some(chi2) = pair_stat_scaled(a, b, cals) else {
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
        let evidence = ev.and_then(|(e, now_ns)| self.evidence_radar(e, now_ns));
        if !any_pair && evidence.is_none() {
            // Nothing to judge is not a judgement that the track is one aircraft: the flag and
            // its counts stay as they are (two aircraft whose paths part give no pair for a few
            // plots just as they separate).
            return self.unjudged_plot();
        }
        self.unjudged = 0;
        if any_pair {
            self.last_stats = [self.last_stats[1], self.last_stats[2], best as f32];
        }
        let pair_conflict = best > SPLIT_RAISE_CHI2;
        self.apart = pair_conflict;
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
        if any_pair && best > SPLIT_CALM_CHI2 && self.radars_held() >= 2 {
            // Short of raising it is not agreement: two aircraft at a separation the radars
            // can only just tell sit about the threshold, and the flag would come and go.
            self.calm = 0;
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
            range_m: 50_000.0,
            az_deg: 0.0,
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

    /// For values that pass through the joint fit's elimination: equal to nine places.
    fn near(got: f64, want: f64) {
        let tol = 1e-9 * want.abs().max(1.0);
        assert!((got - want).abs() <= tol, "got {got}, want {want}");
    }

    #[test]
    fn the_limits_are_the_1e_4_quantiles_for_one_to_thirteen_degrees_of_freedom() {
        let want = [
            15.14, 18.42, 21.11, 23.51, 25.74, 27.86, 29.88, 31.83, 33.72, 35.56, 37.37, 39.13,
            40.87,
        ];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(chi2_limit(i + 1), Some(*w), "dof {}", i + 1);
        }
        assert_eq!(chi2_limit(0), None);
        assert_eq!(chi2_limit(14), None);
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
        born: u16,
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

    /// Two radars' plots at 0, 5, 10 and 15 s on parallel straight lines: radar one east
    /// 100 + 4 dt and north 50 - 2 dt with variances 4 and 16, radar two (60, 40) from it with
    /// variances 12 and 8. Both radars' plots are at the same times, so the joint fit's offset is
    /// the difference of the two radars' means, (60, 40), with variances 4/4 + 12/4 = 4 and
    /// 16/4 + 8/4 = 6.
    fn lines(bias_a: [f32; 3], bias_b: [f32; 3]) -> (RadarFit, RadarFit) {
        let at = |de: f32, dn: f32| -> Vec<(i32, f32, f32)> {
            [-7.5f32, -2.5, 2.5, 7.5]
                .iter()
                .zip([0, 5000, 10_000, 15_000])
                .map(|(dt, t)| (t, 100.0 + 4.0 * dt - de, 50.0 - 2.0 * dt - dn))
                .collect()
        };
        (
            radar_fit(1, 0, &at(0.0, 0.0), [4.0, 16.0], bias_a),
            radar_fit(2, 1, &at(60.0, 40.0), [12.0, 8.0], bias_b),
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
            near(pair_stat(&a, &b, None).unwrap(), want);
            // The order of the two radars does not matter.
            near(pair_stat(&b, &a, None).unwrap(), want);
        }
    }

    #[test]
    fn a_covariance_that_is_not_positive_definite_gives_no_statistic() {
        // Bias terms that leave c = [1, 2, 1] (determinant -3): the quotient of the two negatives
        // for the difference (60, 40) is +1466.7, which must not be taken for a statistic.
        let (a, b) = lines([-1.5, 1.0, -2.5], [-1.5, 1.0, -2.5]);
        assert!(pair_stat(&a, &b, None).is_none());
        // c = [4, 2, 1]: determinant exactly zero.
        let (a, b) = lines([0.0, 1.0, -2.5], [0.0, 1.0, -2.5]);
        assert!(pair_stat(&a, &b, None).is_none());
        // A negative-definite covariance (c0 and c2 at -8, determinant 64) with no difference
        // between the fits would give a statistic of zero: still none.
        let flat = |r: u16, born: u16, bias: [f32; 3]| {
            radar_fit(
                r,
                born,
                &[
                    (0, 1.0, 1.0),
                    (5000, 1.0, 1.0),
                    (10_000, 1.0, 1.0),
                    (15_000, 1.0, 1.0),
                ],
                [4.0, 4.0],
                bias,
            )
        };
        let (a, b) = (flat(1, 0, [-5.0, 0.0, -5.0]), flat(2, 1, [-5.0, 0.0, -5.0]));
        assert!(pair_stat(&a, &b, None).is_none());
        // The same radars with positive bias are a pair with a statistic of zero.
        let (a, b) = (flat(1, 0, [5.0, 0.0, 5.0]), flat(2, 1, [5.0, 0.0, 5.0]));
        assert_eq!(pair_stat(&a, &b, None), Some(0.0));
    }

    // REQ: OA-TRK-476
    #[test]
    fn a_pair_needs_three_plots_of_each_radar_in_the_window_and_two_in_the_common_span() {
        let grid = |t0: i32, step: i32, n: usize| -> Vec<(i32, f32, f32)> {
            (0..n as i32)
                .map(|k| (t0 + k * step, 10.0 + (t0 + k * step) as f32 / 1000.0, 5.0))
                .collect()
        };
        let fit = |r: u16, at: &[(i32, f32, f32)]| radar_fit(r, r, at, [1.0, 1.0], [0.0; 3]);
        // Radar two every second from 0 to 7 s; radar one at 1, 3 and 5 s: three is enough.
        let two = fit(2, &grid(0, 1000, 8));
        let one3 = fit(1, &grid(1000, 2000, 3));
        assert!(pair_stat(&one3, &two, None).is_some());
        assert!(pair_stat(&two, &one3, None).is_some());
        // Two plots are not, whichever side they are on.
        let one2 = fit(1, &grid(1000, 2000, 2));
        assert!(pair_stat(&one2, &two, None).is_none());
        assert!(pair_stat(&two, &one2, None).is_none());
        // Radar one at 5, 7 and 10 s: two of its plots are inside the span both cover (5 to 7 s).
        let at = |ts: [i32; 3]| ts.map(|t| (t, 10.0 + t as f32 / 1000.0, 5.0));
        assert!(pair_stat(&fit(1, &at([5000, 7000, 10_000])), &two, None).is_some());
        // At 5, 9 and 10 s only one is.
        assert!(pair_stat(&fit(1, &at([5000, 9000, 10_000])), &two, None).is_none());
        assert!(pair_stat(&two, &fit(1, &at([5000, 9000, 10_000])), None).is_none());
        // Spans that do not meet.
        let late = fit(1, &grid(20_000, 1000, 5));
        assert!(pair_stat(&late, &two, None).is_none());
        // The window starts the longer scan period before the later of the two oldest plots.
        // With half-second periods and radar one starting at 5.5 s, radar two's plots from 5 s
        // count (5, 6 and 7 s: three); with radar one starting at 5.75 s they are two, though
        // two are inside the common span.
        let short = |mut f: RadarFit| {
            f.period_ms = 500;
            f
        };
        let two = short(two);
        assert!(pair_stat(&short(fit(1, &grid(5500, 750, 3))), &two, None).is_some());
        assert!(pair_stat(&short(fit(1, &grid(5750, 625, 3))), &two, None).is_none());
        // The longer of the two periods sets it: radar one at 12 s a scan reaches back past 0 s.
        assert!(pair_stat(&fit(1, &grid(5750, 625, 3)), &two, None).is_some());
        // A pair whose plots fit neither one line nor one curve gives nothing.
        let mut wild = fit(1, &grid(1000, 1000, 6));
        wild.plots[1].pos[1] = 5000.0;
        assert!(pair_stat(&wild, &two, None).is_none());
        wild.plots[1].pos = [5000.0, 5.0];
        assert!(pair_stat(&wild, &two, None).is_none());
        assert!(pair_stat(&two, &wild, None).is_none());
    }

    /// Two radars with four plots each at 0, 5, 10 and 15 s, flat in east at `ea` and `eb` and
    /// in north at zero, plot variance 1 each way, bias covariances `[ba, 0, 0]` and
    /// `[bb, 0, 0]`. The offset is `ea - eb` with variance 1/4 + 1/4, so with no bias the
    /// statistic is `2 (ea - eb)^2`. (The times from their middle are quarters of the fit's ten
    /// seconds, so the fit's sums are exact.)
    fn flat_pair(ea: f32, eb: f32, ba: f32, bb: f32) -> TrackSplit {
        let at = |e: f32| [0, 5000, 10_000, 15_000].map(|t| (t, e, 0.0));
        let mut s = TrackSplit::new();
        s.slots[0] = radar_fit(1, 0, &at(ea), [1.0, 1.0], [ba, 0.0, 0.0]);
        s.slots[1] = radar_fit(2, 1, &at(eb), [1.0, 1.0], [bb, 0.0, 0.0]);
        s
    }

    fn stat_of(t: &TrackSplit) -> f64 {
        pair_stat(&t.slots[0], &t.slots[1], None).unwrap()
    }

    // REQ: OA-TRK-481
    #[test]
    fn the_view_of_a_pair_is_what_it_is_judged_on_and_changes_nothing() {
        // 4 m apart east with no bias: the offset is 4 on a variance of a half each way, 32.
        let t = flat_pair(4.0, 0.0, 0.0, 0.0);
        let before = t;
        let blank = PairView {
            radars: (0, 0),
            plots: (0, 0),
            kind: PairKind::Few,
            chi2: 0.0,
            limit: 0.0,
            resid: [0.0; 2],
            cov: [0.0; 3],
            in_use: false,
        };
        let mut out = [blank; 6];
        assert_eq!(t.views(None, &mut out), 1);
        assert_eq!(t, before);
        let v = out[0];
        assert_eq!(
            (v.radars, v.plots, v.kind),
            ((1, 2), (4, 4), PairKind::Joint)
        );
        assert_eq!((v.chi2, v.limit, v.in_use), (32.0, SPLIT_RAISE_CHI2, false));
        assert_eq!((v.resid, v.cov), ([4.0, 0.0], [0.5, 0.0, 0.5]));
        assert_eq!(out[1], blank);
        assert_eq!(t.counts(), (0, 0, 0));
        // A radar with one plot: the pair is there and has nothing to judge.
        let mut few = flat_pair(4.0, 0.0, 0.0, 0.0);
        few.slots[1].len = 1;
        assert_eq!(few.views(None, &mut out), 1);
        assert_eq!(
            (out[0].kind, out[0].chi2, out[0].plots),
            (PairKind::Few, 0.0, (4, 1))
        );
        // One radar: no pair.
        few.slots[1] = FREE_FIT;
        assert_eq!(few.views(None, &mut out), 0);
        // The counts are the run, the calm run and the plots with nothing to judge.
        let mut up = flat_pair(4.0, 0.0, 0.0, 0.0);
        up.judge();
        up.judge();
        assert_eq!(up.counts(), (2, 0, 0));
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

    // REQ: OA-TRK-487
    #[test]
    fn a_raised_flag_clears_at_half_the_threshold_and_not_between_it_and_the_threshold() {
        assert_eq!(SPLIT_CALM_CHI2, 9.2);
        // The pair of `the_flag_is_raised_above_18_4_and_not_at_it` with every variance
        // doubled: each statistic is exactly half, so 18.4 becomes 9.2.
        let pair = |bias_b: f32| {
            let at = |e: f32| [0, 5000, 10_000, 15_000].map(|t| (t, e, 0.0));
            let mut s = TrackSplit::new();
            s.slots[0] = radar_fit(1, 0, &at(4.0), [2.0, 2.0], [2.0 * BIAS_A, 0.0, 0.0]);
            s.slots[1] = radar_fit(2, 1, &at(0.0), [2.0, 2.0], [2.0 * bias_b, 0.0, 0.0]);
            s
        };
        assert_eq!(stat_of(&pair(BIAS_B_ON)), 9.2);
        assert!(stat_of(&pair(BIAS_B_OVER)) > 9.2);
        assert!(stat_of(&pair(BIAS_B_UNDER)) < 9.2);
        // At it and under it a raised flag clears with the third observation.
        for bias_b in [BIAS_B_ON, BIAS_B_UNDER] {
            let mut t = pair(bias_b);
            t.active = true;
            assert_eq!(t.judge(), SplitEdge::Same);
            assert_eq!(t.judge(), SplitEdge::Same);
            assert_eq!(t.counts(), (0, 2, 0));
            assert_eq!(t.judge(), SplitEdge::Cleared);
        }
        // Over it the flag stays up and no calm observation is counted, however many come.
        let mut t = pair(BIAS_B_OVER);
        t.active = true;
        for _ in 0..10 {
            assert_eq!(t.judge(), SplitEdge::Same);
            assert_eq!(t.counts(), (0, 0, 0));
        }
        assert!(t.is_active());
        // The same observations raise nothing on a track with no flag.
        let mut t = pair(BIAS_B_OVER);
        for _ in 0..10 {
            assert_eq!(t.judge(), SplitEdge::Same);
        }
        assert!(!t.is_active());
        // An observation between the two starts the count of calm ones again: 3 m apart is
        // a statistic of 18 on the flat pair.
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        t.active = true;
        set_east(&mut t, 0, SAME);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        set_east(&mut t, 0, 3.0);
        assert_eq!(stat_of(&t), 18.0);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.counts(), (0, 0, 0));
        set_east(&mut t, 0, SAME);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert!(t.is_active());
        assert_eq!(t.judge(), SplitEdge::Cleared);
        // With one radar left the flag clears at once whatever the last statistic was.
        let mut t = pair(BIAS_B_OVER);
        t.active = true;
        t.judge();
        t.slots[1] = FREE_FIT;
        assert_eq!(t.judge(), SplitEdge::Cleared);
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
        let freed_of = |first: u16, second: u16, born: [u16; 2]| {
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
            (10.0f32, 30.0f32, 10.0f64),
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
        // No pair with evidence is no judgement: the history is as it was.
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        t.slots[1] = FREE_FIT;
        t.last_stats = [1.0, 2.0, 3.0];
        t.judge();
        assert_eq!(t.last_stats, [1.0, 2.0, 3.0]);
        assert_eq!(t.stat_run(), 1.0);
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
    // The joint fit, the calibrations and the floor (OA-TRK-476 to OA-TRK-480).

    // REQ: OA-TRK-476
    #[test]
    fn the_joint_fit_gives_the_offset_its_variance_and_the_slope_exactly() {
        // Radar one at -7.5, -2.5, 2.5 and 7.5 s on x = 100 + 4 dt, radar two at the same times
        // 60 below it: offset 60, variance 4/4 + 12/4, slope 4 m/s, chi-square 0, 8 - 3 degrees
        // of freedom.
        let (a, b) = lines([0.0; 3], [0.0; 3]);
        let (fit, chi2, dof) = joint_wls((a.held(), b.held()), 0, 7500, 1).unwrap();
        near(fit.offset, 60.0);
        near(fit.var, 4.0);
        near(fit.slope, 4.0);
        assert!(chi2 < 1e-9, "{chi2}");
        assert_eq!(dof, 5);
        let (fit, _, dof) = joint_wls((a.held(), b.held()), 1, 7500, 1).unwrap();
        near(fit.offset, 40.0);
        near(fit.var, 6.0);
        near(fit.slope, -2.0);
        assert_eq!(dof, 5);
        // The quadratic has one more unknown; on a line it gives the same offset.
        let (fit, _, dof) = joint_wls((a.held(), b.held()), 0, 7500, 2).unwrap();
        near(fit.offset, 60.0);
        assert_eq!(dof, 4);
        // The offset is of the first radar from the second.
        let (fit, _, _) = joint_wls((b.held(), a.held()), 0, 7500, 1).unwrap();
        near(fit.offset, -60.0);
        // Radars at different times on one curve x = 2 (dt/1 s)^2: the line fails its limit and
        // the curve is taken, with no offset.
        let curve = |ts: [i32; 4]| -> Vec<(i32, f32, f32)> {
            ts.iter()
                .map(|&t| (t, 2.0 * (t as f32 / 1000.0).powi(2), 0.0))
                .collect()
        };
        let a = radar_fit(1, 0, &curve([0, 4000, 8000, 12_000]), [1.0, 1.0], [0.0; 3]);
        let b = radar_fit(
            2,
            1,
            &curve([2000, 6000, 10_000, 14_000]),
            [1.0, 1.0],
            [0.0; 3],
        );
        let (_, chi2, dof) = joint_wls((a.held(), b.held()), 0, 7000, 1).unwrap();
        assert!(chi2 > chi2_limit(dof).unwrap());
        let fit = joint_axis((a.held(), b.held()), 0, 7000).unwrap();
        assert!(fit.offset.abs() < 1e-6, "{}", fit.offset);
        // Too few plots for the unknowns, and a variance that is not positive, give nothing.
        assert!(joint_wls((&a.held()[..1], &b.held()[..1]), 0, 0, 1).is_none());
        let mut bad = a;
        bad.plots[0].var[0] = 0.0;
        assert!(joint_wls((bad.held(), b.held()), 0, 7000, 1).is_none());
    }

    // REQ: OA-TRK-476
    #[test]
    fn the_inverse_refuses_a_pivot_that_is_not_above_zero() {
        let m = [
            [4.0, 2.0, 0.0, 0.0],
            [2.0, 3.0, 0.0, 0.0],
            [0.0; 4],
            [0.0; 4],
        ];
        let inv = invert(&m, 2).unwrap();
        near(inv[0][0], 3.0 / 8.0);
        near(inv[0][1], -2.0 / 8.0);
        near(inv[1][0], -2.0 / 8.0);
        near(inv[1][1], 4.0 / 8.0);
        // The third pivot is zero.
        assert!(invert(&m, 3).is_none());
        // Singular: the second pivot is 1 - 2 * 2 / 4 = 0.
        let s = [
            [4.0, 2.0, 0.0, 0.0],
            [2.0, 1.0, 0.0, 0.0],
            [0.0; 4],
            [0.0; 4],
        ];
        assert!(invert(&s, 2).is_none());
    }

    // REQ: OA-TRK-479
    #[test]
    fn the_floor_adds_the_height_error_along_the_beam() {
        // No height above the antenna: the bias alone.
        assert_eq!(floor_cov(100_000.0, 30.0, 0.0), bias_cov(100_000.0, 30.0));
        // 10 km slant, 6 km above: ground^2 = 6.4e7, sigma = 60 + 0.04 * 6000 = 300, so the
        // ground error is 300^2 * 3.6e7 / 6.4e7 = 50,625 m^2 along the beam (north at azimuth 0).
        let (b, f) = (bias_cov(10_000.0, 0.0), floor_cov(10_000.0, 0.0, 6000.0));
        close(f[0], b[0]);
        close(f[1], b[1]);
        close(f[2], b[2] + 50_625.0);
        // Below the antenna is the same as above it.
        assert_eq!(floor_cov(10_000.0, 0.0, -6000.0), f);
        // Due east it is on the east term; at 45 degrees half on each and half on the cross term.
        let (b, f) = (bias_cov(10_000.0, 90.0), floor_cov(10_000.0, 90.0, 6000.0));
        close(f[0], b[0] + 50_625.0);
        close(f[2], b[2]);
        let (b, f) = (bias_cov(10_000.0, 45.0), floor_cov(10_000.0, 45.0, 6000.0));
        close(f[0], b[0] + 25_312.5);
        close(f[1], b[1] + 25_312.5);
        close(f[2], b[2] + 25_312.5);
        // At the slant range or above it there is no ground position: the bias alone.
        assert_eq!(floor_cov(10_000.0, 0.0, 10_000.0), bias_cov(10_000.0, 0.0));
        assert_eq!(floor_cov(10_000.0, 0.0, 12_000.0), bias_cov(10_000.0, 0.0));
        assert_eq!(SPLIT_HEIGHT_M, 60.0);
        assert_eq!(SPLIT_HEIGHT_SHARE, 0.04);
    }

    // REQ: OA-TRK-477
    #[test]
    fn each_calibration_parameter_moves_the_offset_as_its_radar_and_the_velocity_say() {
        // Radar one's beam north at 10 km, radar two's east at 20 km, velocity (3, 4) m/s.
        let h = design((10_000.0, [0.0, 1.0]), (20_000.0, [1.0, 0.0]), [3.0, 4.0]);
        let (ka, kb) = (10_000.0f64.to_radians(), 20_000.0f64.to_radians());
        assert_eq!(h[0], [0.0, ka, -1.0, 0.0, 3.0]);
        assert_eq!(h[1], [1.0, 0.0, 0.0, kb, 4.0]);
        // A beam to the north-east: the range bias along it, the azimuth bias across, clockwise.
        let u = [0.6, 0.8];
        let h = design((1000.0, u), (1000.0, u), [0.0, 0.0]);
        let k = 1000.0f64.to_radians();
        assert_eq!(h[0], [0.6, 0.8 * k, -0.6, -0.8 * k, 0.0]);
        assert_eq!(h[1], [0.8, -0.6 * k, -0.8, 0.6 * k, 0.0]);
    }

    fn offset(d: [f64; 2], cov: [f64; 3], h: [[f64; SPLIT_CAL_PARAMS]; 2]) -> PairOffset {
        PairOffset {
            d,
            cov,
            partials: h,
        }
    }

    /// East measures the first radar's range bias and north the second's.
    const H_RANGES: [[f64; SPLIT_CAL_PARAMS]; 2] =
        [[1.0, 0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0, 0.0]];

    // REQ: OA-TRK-477
    #[test]
    fn a_new_calibration_holds_the_prior_and_is_used_from_eight_tracks() {
        let c = PairCal::new(3, 9);
        assert_eq!((c.lo, c.hi, c.tracks(), c.samples()), (3, 9, 0, 0));
        assert_eq!(c.theta(), [0.0; SPLIT_CAL_PARAMS]);
        let want = [1406.25, 0.0036, 1406.25, 0.0036, 2.25];
        for (i, row) in c.p.iter().enumerate() {
            for (k, v) in row.iter().enumerate() {
                assert_eq!(*v, if i == k { want[i] } else { 0.0 }, "{i} {k}");
            }
        }
        assert_eq!(SPLIT_CAL_TRACKS, 8);
        let mut c = c;
        c.tracks = 7;
        assert!(!c.in_use());
        c.tracks = 8;
        assert!(c.in_use());
        // The prior expects nothing and adds each parameter's variance through its column.
        let h = design((10_000.0, [0.0, 1.0]), (20_000.0, [1.0, 0.0]), [3.0, 4.0]);
        let (ka, kb) = (10_000.0f64.to_radians(), 20_000.0f64.to_radians());
        let (mean, cov) = PairCal::new(1, 2).expect(&h);
        assert_eq!(mean, [0.0, 0.0]);
        close(cov[0], ka * ka * 0.0036 + 1406.25 + 9.0 * 2.25);
        close(cov[1], 12.0 * 2.25);
        close(cov[2], 1406.25 + kb * kb * 0.0036 + 16.0 * 2.25);
    }

    // REQ: OA-TRK-477
    #[test]
    fn a_sample_moves_the_calibration_by_the_gain_and_adds_the_drift() {
        // No cross term: each axis is its own update. East: S = 468.75 + 1406.25, gain 3/4, so
        // the range bias is 75 and its variance 1406.25 / 4 and the drift 0.25. North:
        // S = 2 * 1406.25, gain 1/2.
        let mut c = PairCal::new(1, 2);
        c.learn(&offset([100.0, -50.0], [468.75, 0.0, 1406.25], H_RANGES));
        near(c.theta[0], 75.0);
        near(c.theta[2], -25.0);
        assert_eq!([c.theta[1], c.theta[3], c.theta[4]], [0.0; 3]);
        near(c.p[0][0], 351.5625 + 0.25);
        near(c.p[2][2], 703.125 + 0.25);
        near(c.p[0][2], 0.0);
        near(c.p[1][1], 0.0036 + 0.0005 * 0.0005);
        near(c.p[3][3], 0.0036 + 0.0005 * 0.0005);
        near(c.p[4][4], 2.25 + 0.005 * 0.005);
        assert_eq!(c.samples(), 1);
        assert_eq!(c.tracks(), 0);
        // With a cross term 600: S = [[1875, 600], [600, 2812.5]], determinant 4,913,437.5.
        let mut c = PairCal::new(1, 2);
        c.learn(&offset([100.0, -50.0], [468.75, 600.0, 1406.25], H_RANGES));
        let (v, det) = (1406.25, 4_913_437.5);
        near(c.theta[0], v * (2812.5 * 100.0 + 600.0 * 50.0) / det);
        near(c.theta[2], v * (-600.0 * 100.0 - 1875.0 * 50.0) / det);
        near(c.p[0][0], v - v * v * 2812.5 / det + 0.25);
        near(c.p[0][2], v * v * 600.0 / det);
        near(c.p[2][0], c.p[0][2]);
        near(c.p[2][2], v - v * v * 1875.0 / det + 0.25);
        // What it then expects of a like offset is the parameters through the columns.
        let (mean, _) = c.expect(&H_RANGES);
        assert_eq!(mean, [c.theta[0], c.theta[2]]);
        // A sample whose covariance is not positive definite changes nothing.
        let before = c;
        c.learn(&offset([1.0, 1.0], [-1.0e9, 0.0, 1.0], H_RANGES));
        c.learn(&offset([1.0, 1.0], [1.0, 1.0e9, 1.0], H_RANGES));
        assert_eq!(c, before);
    }

    const H_NONE: [[f64; SPLIT_CAL_PARAMS]; 2] = [[0.0; SPLIT_CAL_PARAMS]; 2];

    // REQ: OA-TRK-478
    #[test]
    fn a_calibration_in_use_leaves_out_a_sample_above_13_8_and_takes_one_at_it() {
        assert_eq!(SPLIT_CAL_GATE_CHI2, 13.8);
        // (8, 1) on [5, 0, 1] is (64 + 5) / 5 = 13.8 exactly; no parameter moves the offset.
        let at = offset([8.0, 1.0], [5.0, 0.0, 1.0], H_NONE);
        let over = offset([8.0, 1.000_001], [5.0, 0.0, 1.0], H_NONE);
        let mut cals = SplitCals::new();
        // Before it is in use a track's first sample is learned from, whatever its statistic.
        // A later sample of a track is counted and left out, before and after.
        assert!(cals.offer((1, 2), &over, true));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 1);
        assert!(!cals.offer((1, 2), &over, false));
        assert!(!cals.offer((1, 2), &at, false));
        assert_eq!(cals.pair(2, 1).unwrap().tracks(), 1);
        assert_eq!(cals.pair(1, 2).unwrap().samples(), 1);
        assert_eq!((cals.counts().later, cals.counts().samples), (2, 1));
        for _ in 0..6 {
            assert!(cals.offer((1, 2), &over, true));
        }
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 7);
        assert!(!cals.pair(1, 2).unwrap().in_use());
        assert!(cals.offer((1, 2), &over, true));
        assert!(cals.pair(1, 2).unwrap().in_use());
        assert_eq!(cals.stat((1, 2), &at), Some(13.8));
        assert!(!cals.offer((1, 2), &over, true));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 8);
        assert!(cals.offer((1, 2), &at, true));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 9);
        assert!(!cals.offer((1, 2), &at, false));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 9);
        let c = cals.counts();
        assert_eq!((c.samples, c.gated, c.later), (9, 1, 3));
        assert_eq!((c.pairs, c.pairs_in_use), (1, 1));
        // Another pair is not in use yet.
        assert!(cals.offer((1, 3), &over, true));
        let c = cals.counts();
        assert_eq!((c.pairs, c.pairs_in_use, c.table_full), (2, 1, 0));
        assert!(cals.pair(2, 3).is_none());
    }

    // REQ: OA-TRK-478
    #[test]
    fn the_table_of_calibrations_holds_256_pairs_and_counts_the_rest() {
        assert_eq!(SPLIT_CAL_PAIRS, 256);
        let o = offset([0.0, 0.0], [1.0, 0.0, 1.0], H_NONE);
        let mut cals = SplitCals::new();
        for hi in 1..=256u16 {
            assert!(cals.offer((0, hi), &o, true));
        }
        assert_eq!(cals.counts().pairs, 256);
        assert!(!cals.offer((0, 257), &o, true));
        assert!(!cals.offer((0, 257), &o, true));
        assert_eq!(cals.counts().table_full, 2);
        assert!(cals.pair(0, 257).is_none());
        // A pair it holds still learns.
        assert!(cals.offer((0, 256), &o, true));
        assert_eq!(cals.counts().samples, 257);
    }

    // REQ: OA-TRK-477
    #[test]
    fn a_pair_is_judged_on_the_prior_until_its_calibration_is_in_use_and_then_on_it() {
        // The offset (60, 40) with fit covariance [4, 0, 6] and slopes (4, -2) m/s; the beams are
        // north at range zero, so the columns are east [0, 0, 0, 0, 4], north [1, 0, -1, 0, -2].
        // The prior adds [16 * 2.25, -8 * 2.25, 2 * 1406.25 + 4 * 2.25].
        let (a, b) = lines([0.0; 3], [0.0; 3]);
        let mut cals = SplitCals::new();
        let c = [40.0, -18.0, 2827.5];
        let want = (3600.0 * c[2] - 2.0 * 2400.0 * c[1] + 1600.0 * c[0]) / (c[0] * c[2] - 324.0);
        near(pair_stat(&a, &b, Some(&cals)).unwrap(), want);
        near(pair_stat(&b, &a, Some(&cals)).unwrap(), want);
        // A calibration with seven tracks is not used.
        let mut cal = PairCal::new(1, 2);
        cal.theta = [0.0, 0.0, -40.0, 0.0, 15.0];
        cal.p = [[0.0; SPLIT_CAL_PARAMS]; SPLIT_CAL_PARAMS];
        cal.tracks = 7;
        cals.pairs[0] = cal;
        cals.used = 1;
        near(pair_stat(&a, &b, Some(&cals)).unwrap(), want);
        // With eight it is: it expects (4 * 15, 40 - 2 * 15) = (60, 10), so (0, 30) is left on
        // the fit's own covariance: 900 / 6.
        cals.pairs[0].tracks = 8;
        near(pair_stat(&a, &b, Some(&cals)).unwrap(), 150.0);
        near(pair_stat(&b, &a, Some(&cals)).unwrap(), 150.0);
        // With no table at all the offset is judged on its own covariance.
        near(pair_stat(&a, &b, None).unwrap(), 3500.0 / 3.0);
    }

    // REQ: OA-TRK-480
    #[test]
    fn a_rejected_plot_is_expected_where_the_calibration_puts_its_radar_from_the_feeder() {
        let north = (50_000.0, [0.0, 1.0]);
        let mut cals = SplitCals::new();
        // Not in use: nothing expected, and the covariance of the prior for rejected plots,
        // 75 m and 0.12 degrees a radar.
        let (mean, cov) = cals.expect_between((2, north), (1, north), [0.0, 0.0]);
        assert_eq!(mean, [0.0, 0.0]);
        let k = 50_000.0f64.to_radians();
        close(cov[0], 2.0 * k * k * 0.0144);
        close(cov[2], 2.0 * 5625.0);
        // With a velocity the 1.5 s between the two radars adds its square times the speed's.
        let (_, cov) = cals.expect_between((2, north), (1, north), [10.0, 0.0]);
        close(cov[0], 2.0 * k * k * 0.0144 + 100.0 * 2.25);
        let mut cal = PairCal::new(1, 2);
        cal.theta = [100.0, 0.0, 0.0, 0.0, 2.0];
        cal.tracks = 8;
        cals.pairs[0] = cal;
        cals.used = 1;
        // Radar 1's plot from radar 2's path: its range bias north, and two seconds of flight.
        let (mean, _) = cals.expect_between((1, north), (2, north), [10.0, -5.0]);
        assert_eq!(mean, [20.0, 90.0]);
        // Radar 2's plot from radar 1's path is the other way.
        let (mean, _) = cals.expect_between((2, north), (1, north), [10.0, -5.0]);
        assert_eq!(mean, [-20.0, -90.0]);
        // A track fed by radar 1 (four plots or more) expects radar 2's plot there; fed by
        // three plots, or by radar 2 alone, it expects nothing of it.
        let mut t = TrackSplit::new();
        for i in 0..3 {
            t.observe(1, i * P, P, &plot(0.0, 0.0));
        }
        assert!(t
            .expected_offset(2, (50_000.0, 0.0), [10.0, -5.0], &cals)
            .is_none());
        t.observe(1, 3 * P, P, &plot(0.0, 0.0));
        let (mean, _) = t
            .expected_offset(2, (50_000.0, 0.0), [10.0, -5.0], &cals)
            .unwrap();
        assert!(
            (mean[0] + 20.0).abs() < 1e-9 && (mean[1] + 90.0).abs() < 1e-9,
            "{mean:?}"
        );
        assert!(t
            .expected_offset(1, (50_000.0, 0.0), [10.0, -5.0], &cals)
            .is_none());
    }

    /// `rounds` rounds of one plot from each of radars 1 and 2 on one path, with calibrations.
    fn feed_cal(t: &mut TrackSplit, cals: &mut SplitCals, from: i64, rounds: i64, off_n: f64) {
        for i in from..from + rounds {
            for radar in [1u16, 2] {
                let (e, n) = along(radar, i, if radar == 1 { off_n } else { 0.0 });
                let at = (radar, i * P + i64::from(radar) * 1000 * MS, P);
                t.observe_cal(at, &plot(e, n), None, Some(&mut *cals));
            }
        }
    }

    // REQ: OA-TRK-478
    #[test]
    fn a_track_gives_a_pair_a_sample_each_eight_plots_of_the_leading_radar() {
        let mut cals = SplitCals::new();
        let mut t = TrackSplit::new();
        // Seven rounds: neither radar holds eight plots.
        feed_cal(&mut t, &mut cals, 0, 7, 0.0);
        assert_eq!(cals.counts().samples, 0);
        // The eighth plot of radar 1 (the lower radar leads at equal periods) comes before radar
        // 2's eighth, so the first sample waits for radar 1's sixteenth, in round 16.
        feed_cal(&mut t, &mut cals, 7, 8, 0.0);
        assert_eq!(cals.counts().samples, 0);
        feed_cal(&mut t, &mut cals, 15, 1, 0.0);
        assert_eq!(cals.counts().samples, 1);
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 1);
        assert_eq!(t.taught, pair_bit((1, 2)));
        // Eight more plots of it: a second sample of the same track, which is left out.
        feed_cal(&mut t, &mut cals, 16, 7, 0.0);
        assert_eq!((cals.counts().samples, cals.counts().later), (1, 0));
        feed_cal(&mut t, &mut cals, 23, 1, 0.0);
        assert_eq!((cals.counts().samples, cals.counts().later), (1, 1));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 1);
        // Another track counts as another.
        let mut u = TrackSplit::new();
        feed_cal(&mut u, &mut cals, 0, 16, 0.0);
        assert_eq!(cals.counts().samples, 2);
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 2);
        // In use it is the same: the second sample of a track is left out.
        cals.pairs[0].tracks = SPLIT_CAL_TRACKS;
        feed_cal(&mut u, &mut cals, 16, 8, 0.0);
        assert_eq!((cals.counts().samples, cals.counts().later), (2, 2));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), SPLIT_CAL_TRACKS);
        // A radar that takes the place of another has given nothing with what it holds.
        t.slots[1].radar = 9;
        let obs = t.observe_cal((2, 30 * P, P), &plot(0.0, 0.0), None, Some(&mut cals));
        assert!(!obs.evicted);
        assert_eq!(t.slots[2].radar, 2);
    }

    // REQ: OA-TRK-477, OA-TRK-478
    #[test]
    fn eight_tracks_teach_a_pair_its_bias_and_the_ninth_is_judged_on_it() {
        // Radar 1's plots lie 200 m north of radar 2's on every track (its beam is north: a
        // range bias). Cold, 200 m is inside the prior and nothing is raised.
        let mut cals = SplitCals::new();
        for k in 0..8 {
            assert!(!cals.pair(1, 2).is_some_and(PairCal::in_use), "{k}");
            let mut t = TrackSplit::new();
            feed_cal(&mut t, &mut cals, 0, 16, 200.0);
            assert!(!t.is_active());
        }
        let cal = *cals.pair(1, 2).unwrap();
        assert!(cal.in_use());
        let bias = cal.theta()[0] - cal.theta()[2];
        assert!((bias - 200.0).abs() < 30.0, "{bias}");
        // A ninth track with the same 200 m is calm; one a further 240 m off is raised, which
        // cold it is not (240 m on the prior's 2 * 37.5^2 and the fit is under the threshold,
        // 13.8 for these radars at 50 km).
        let mut t = TrackSplit::new();
        feed_cal(&mut t, &mut cals, 0, 16, 200.0);
        assert!(!t.is_active());
        assert!(t.stat_run() < 3.0, "{}", t.stat_run());
        let mut t = TrackSplit::new();
        feed_cal(&mut t, &mut cals, 0, 16, 440.0);
        assert!(t.is_active() && t.is_apart());
        let mut cold = SplitCals::new();
        let mut t = TrackSplit::new();
        feed_cal(&mut t, &mut cold, 0, 12, 240.0);
        assert!(!t.is_active(), "{}", t.stat_run());
        // The two-aircraft track was not learned from once the calibration was in use.
        assert!(cals.counts().gated >= 1);
    }

    // REQ: OA-TRK-477
    #[test]
    fn a_slot_keeps_its_newest_plots_range_and_azimuth_in_whole_units() {
        let mut t = TrackSplit::new();
        let mut p = plot(0.0, 0.0);
        (p.range_m, p.az_deg) = (50_000.0, 90.0);
        t.observe(1, 0, P, &p);
        assert_eq!((t.slots[0].range_q, t.slots[0].az_q), (3125, 16_384));
        let (r, u) = t.slots[0].beam();
        assert_eq!(r, 50_000.0);
        assert!((u[0] - 1.0).abs() < 1e-12 && u[1].abs() < 1e-12);
        // An azimuth below zero or just under the circle wraps; a range past the last unit is
        // held there.
        (p.range_m, p.az_deg) = (2_000_000.0, -90.0);
        t.observe(1, P, P, &p);
        assert_eq!((t.slots[0].range_q, t.slots[0].az_q), (65_535, 49_152));
        (p.range_m, p.az_deg) = (23.9, 359.999);
        t.observe(1, 2 * P, P, &p);
        assert_eq!((t.slots[0].range_q, t.slots[0].az_q), (1, 0));
        (p.range_m, p.az_deg) = (24.1, 359.99);
        t.observe(1, 3 * P, P, &p);
        assert_eq!((t.slots[0].range_q, t.slots[0].az_q), (2, 65_534));
        // A range or azimuth that is not finite is not taken.
        (p.range_m, p.az_deg) = (f64::NAN, 0.0);
        t.observe(1, 4 * P, P, &p);
        (p.range_m, p.az_deg) = (1.0, f64::INFINITY);
        t.observe(1, 5 * P, P, &p);
        assert_eq!(t.slots[0].len, 4);
    }

    /// Makes radar 2's plots of a flat pair lie on no path, so that the pair has nothing to judge.
    fn waver(t: &mut TrackSplit) {
        for (i, p) in t.slots[1].plots.iter_mut().enumerate() {
            p.pos[1] = if i % 2 == 0 { 5000.0 } else { -5000.0 };
        }
    }

    fn steady(t: &mut TrackSplit) {
        for p in &mut t.slots[1].plots {
            p.pos[1] = 0.0;
        }
    }

    // REQ: OA-TRK-482
    #[test]
    fn plots_with_nothing_to_judge_hold_the_flag_and_its_counts_and_the_25th_clears_it() {
        assert_eq!(SPLIT_HOLD_PLOTS, 24);
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        // Two apart, one with nothing to judge, one apart: the run was kept and the flag rises.
        t.judge();
        t.judge();
        waver(&mut t);
        assert!(pair_stat(&t.slots[0], &t.slots[1], None).is_none());
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!((t.run, t.unjudged), (2, 1));
        steady(&mut t);
        assert_eq!(t.judge(), SplitEdge::Raised);
        assert_eq!(t.unjudged, 0);
        // Raised: 24 plots with nothing to judge leave it up and count no calm.
        waver(&mut t);
        for k in 0..24 {
            assert_eq!(t.judge(), SplitEdge::Same, "{k}");
            assert!(t.is_active() && t.calm == 0, "{k}");
        }
        // Plots that are judged and agree clear it as before, three of them; the plots with
        // nothing to judge before them counted for nothing.
        steady(&mut t);
        set_east(&mut t, 0, SAME);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Cleared);
        // Raised again, and held with nothing to judge: the 25th such plot in a row clears it.
        set_east(&mut t, 0, APART);
        for _ in 0..3 {
            t.judge();
        }
        assert!(t.is_active());
        waver(&mut t);
        for k in 0..24 {
            assert_eq!(t.judge(), SplitEdge::Same, "{k}");
        }
        assert_eq!(t.judge(), SplitEdge::Cleared);
        assert!(!t.is_active() && t.freed == FREE_RADAR && !t.is_apart());
        // With fewer than two radars it clears at once, as it did.
        let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
        for _ in 0..3 {
            t.judge();
        }
        t.slots[1] = FREE_FIT;
        assert_eq!(t.judge(), SplitEdge::Cleared);
    }

    /// Radar 1 on a path east at `v1` m/s and radar 2 on `path2` (east, north at t ms).
    fn two_paths(v1: f32, path2: impl Fn(f32) -> (f32, f32)) -> TrackSplit {
        let times = [0i32, 5000, 10_000, 15_000];
        let a = times.map(|t| (t, v1 * t as f32 / 1000.0, 0.0));
        let b = times.map(|t| {
            let (e, n) = path2(t as f32);
            (t, e, n)
        });
        let mut s = TrackSplit::new();
        s.slots[0] = radar_fit(1, 0, &a, [1.0, 1.0], [0.0; 3]);
        s.slots[1] = radar_fit(2, 1, &b, [1.0, 1.0], [0.0; 3]);
        s
    }

    // REQ: OA-TRK-485
    #[test]
    fn two_paths_of_different_velocity_are_judged_on_their_velocities() {
        assert_eq!((SPLIT_VEL_FLOOR_MPS, SPLIT_VEL_RAISE_CHI2), (1.0, 100.0));
        // A velocity statistic is given as a share of 100, times 18.4: 0.184 of itself.
        // Radar 1's aircraft flies east at 100 m/s and radar 2's north at 100 m/s through its
        // path (crossing). No one path with a constant offset holds both, so the joint fit is
        // bad; each radar's own plots lie on a line. The slopes are (100, 0) and (0, 100) m/s,
        // each with variance 4 / 500 (four plots 5 s apart, 1 m^2 each), and the floor adds 2:
        // 2 * 100^2 / 2.016.
        let mut t = two_paths(100.0, |ms| (750.0, 0.1 * (ms - 7500.0)));
        assert!(pair_offset(&t.slots[0], &t.slots[1]).is_none());
        near(stat_of(&t), 0.184 * 2.0 * 10_000.0 / 2.016);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Same);
        assert_eq!(t.judge(), SplitEdge::Raised);
        // One overtaking the other on one course, 150 against 100 m/s, level with it at the
        // middle of the span: 50^2 / 2.016.
        let t = two_paths(100.0, |ms| (0.15 * ms - 375.0, 0.0));
        assert!(pair_offset(&t.slots[0], &t.slots[1]).is_none());
        near(stat_of(&t), 0.184 * 2500.0 / 2.016);
        // One velocity and a constant offset is one path: the joint fit is good and the
        // velocities are not asked.
        let t = two_paths(100.0, |ms| (0.1 * ms + 3.0, 0.0));
        assert!(pair_offset(&t.slots[0], &t.slots[1]).is_some());
        assert!(pair_paths(&t.slots[0], &t.slots[1]).is_none());
        // A radar whose own plots lie on no path gives no velocity: nothing to judge.
        let mut t = two_paths(100.0, |ms| (750.0, 0.1 * (ms - 7500.0)));
        waver(&mut t);
        assert!(pair_stat(&t.slots[0], &t.slots[1], None).is_none());
        // Velocities that agree are nothing to judge, whatever else is wrong with the joint fit:
        // 14 m/s apart is 196 / 2.016, under 100, and 15 m/s is 225 / 2.016, over it.
        // (Radar 1's object stands still and radar 2's moves north.) At the middle of the span
        // the two are 7.5 s of that speed apart, 30 m on a variance of 0.5 (two means of four
        // plots of 1 m^2 each), which is apart whatever the velocities say. With the paths
        // made to meet there, the velocities alone are left.
        let slow = |v2: f32| two_paths(0.0, |ms| (0.0, v2 * ms / 1000.0));
        let t = slow(4.0);
        assert!(pair_offset(&t.slots[0], &t.slots[1]).is_none());
        let (o, vel) = pair_paths(&t.slots[0], &t.slots[1]).unwrap();
        near(vel, 16.0 / 2.016);
        near(o.d[0], 0.0);
        near(o.d[1], -30.0);
        near(o.cov[2], 0.5);
        near(stat_of(&t), 900.0 / 0.5);
        let meet = |v2: f32| two_paths(0.0, |ms| (0.0, v2 * (ms - 7500.0) / 1000.0));
        let t = meet(14.0);
        near(
            pair_paths(&t.slots[0], &t.slots[1]).unwrap().1,
            196.0 / 2.016,
        );
        assert!(pair_stat(&t.slots[0], &t.slots[1], None).is_none());
        let t = meet(15.0);
        near(stat_of(&t), 0.184 * 225.0 / 2.016);
        // Plots before the span both radars cover are left out of a radar's velocity: radar 1
        // flew north until 0 s and east after; radar 2, east at 150 m/s, is seen from 0 s.
        let mut t = two_paths(100.0, |ms| (0.15 * ms - 375.0, 0.0));
        let mut plots = [(0i32, 0.0f32, 0.0f32); 6];
        for (i, p) in plots.iter_mut().enumerate() {
            let ms = (i as i32 - 2) * 5000;
            *p = if ms < 0 {
                (ms, 0.0, 0.1 * ms as f32)
            } else {
                (ms, 0.1 * ms as f32, 0.0)
            };
        }
        t.slots[0] = radar_fit(1, 0, &plots, [1.0, 1.0], [0.0; 3]);
        assert!(pair_offset(&t.slots[0], &t.slots[1]).is_none());
        near(stat_of(&t), 0.184 * 2500.0 / 2.016);
    }

    // REQ: OA-TRK-478
    #[test]
    fn a_radar_that_fades_and_returns_does_not_make_the_track_teach_its_pair_twice() {
        let mut cals = SplitCals::new();
        let mut t = TrackSplit::new();
        feed_cal(&mut t, &mut cals, 0, 16, 0.0);
        assert_eq!((cals.counts().samples, cals.counts().later), (1, 0));
        // Radar 2 is silent for five scans and is dropped; radar 1 goes on.
        for i in 16..21 {
            let (e, n) = along(1, i, 0.0);
            t.observe_cal(
                (1, i * P + 1000 * MS, P),
                &plot(e, n),
                None,
                Some(&mut cals),
            );
        }
        assert!(!t.is_fed_by(2));
        // It returns and both fill again: the track offers the pair a sample, which is no first
        // sample, though no slot remembers the first.
        feed_cal(&mut t, &mut cals, 21, 24, 0.0);
        assert!(t.is_fed_by(2));
        let c = cals.counts();
        assert_eq!(c.samples, 1);
        assert!(c.later >= 1, "{c:?}");
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 1);
        // The bit of a pair is one of sixteen and the same either way a pair is found.
        assert_eq!(pair_bit((1, 2)), 1 << 1);
        assert_eq!(pair_bit((0, 1)), 1 << 13);
        assert_eq!(pair_bit((3, 9)), 1 << ((21 + 117) % 16));
    }

    // REQ: OA-TRK-478
    #[test]
    fn a_sample_the_gate_left_out_is_not_offered_again_as_a_first() {
        // A pair in use that expects nothing, and a track 2 km off it.
        let mut cals = SplitCals::new();
        let o = offset([0.0, 0.0], [1.0, 0.0, 1.0], H_NONE);
        for _ in 0..8 {
            assert!(cals.offer((1, 2), &o, true));
        }
        assert!(cals.pair(1, 2).unwrap().in_use());
        let mut t = TrackSplit::new();
        feed_cal(&mut t, &mut cals, 0, 16, 2000.0);
        assert_eq!((cals.counts().gated, cals.counts().later), (1, 0));
        // Forty more scans of it: it is offered again and never as a first sample, so the gate
        // is asked once for the track's life.
        feed_cal(&mut t, &mut cals, 16, 40, 2000.0);
        let c = cals.counts();
        assert_eq!((c.gated, c.samples), (1, 8));
        assert!(c.later >= 4, "{c:?}");
    }

    // REQ: OA-TRK-483
    #[test]
    fn eight_tracks_in_a_row_left_out_on_one_side_start_the_calibration_again() {
        assert_eq!(SPLIT_RELEARN_TRACKS, 8);
        let in_use = || {
            let mut cals = SplitCals::new();
            let o = offset([0.0, 0.0], [1.0, 0.0, 1.0], H_NONE);
            for _ in 0..8 {
                assert!(cals.offer((1, 2), &o, true));
            }
            cals
        };
        let east = offset([100.0, 5.0], [5.0, 0.0, 1.0], H_NONE);
        let west = offset([-100.0, 5.0], [5.0, 0.0, 1.0], H_NONE);
        let fits = offset([1.0, 0.0], [5.0, 0.0, 1.0], H_NONE);
        // Seven tracks in a row on one side are left out and the calibration stands.
        let mut cals = in_use();
        for k in 0..7 {
            assert!(!cals.offer((1, 2), &east, true), "{k}");
        }
        let cal = *cals.pair(1, 2).unwrap();
        assert!(cal.in_use() && cal.restarts() == 0);
        assert_eq!((cal.gated_run, cal.gated_mean), (7, [100, 5]));
        // The eighth starts it again: nothing learned, not in use, counted.
        assert!(!cals.offer((1, 2), &east, true));
        let cal = *cals.pair(1, 2).unwrap();
        assert_eq!((cal.tracks(), cal.samples(), cal.restarts()), (0, 0, 1));
        assert!(!cal.in_use());
        assert_eq!(cal.theta(), [0.0; SPLIT_CAL_PARAMS]);
        let c = cals.counts();
        assert_eq!((c.gated, c.restarts, c.pairs_in_use), (8, 1, 0));
        // It then learns from the next tracks as a new one does.
        assert!(cals.offer((1, 2), &east, true));
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 1);
        // A track on the other side starts the run again: four east, seven west, and the
        // eighth west restarts.
        let mut cals = in_use();
        for _ in 0..4 {
            cals.offer((1, 2), &east, true);
        }
        for _ in 0..7 {
            cals.offer((1, 2), &west, true);
        }
        assert_eq!(cals.pair(1, 2).unwrap().gated_run, 7);
        assert!(cals.pair(1, 2).unwrap().in_use());
        cals.offer((1, 2), &west, true);
        assert_eq!(cals.pair(1, 2).unwrap().restarts(), 1);
        // A track that the calibration takes in ends the run.
        let mut cals = in_use();
        for _ in 0..7 {
            cals.offer((1, 2), &east, true);
        }
        assert!(cals.offer((1, 2), &fits, true));
        for _ in 0..7 {
            cals.offer((1, 2), &east, true);
        }
        assert!(cals.pair(1, 2).unwrap().in_use());
        assert_eq!(cals.counts().restarts, 0);
        // One track alone never does it: its later samples are not first samples.
        let mut cals = in_use();
        cals.offer((1, 2), &east, true);
        for _ in 0..40 {
            cals.offer((1, 2), &east, false);
        }
        assert_eq!(cals.pair(1, 2).unwrap().gated_run, 1);
        assert_eq!(cals.counts().restarts, 0);
    }

    // REQ: OA-TRK-483
    #[test]
    fn a_calibration_that_started_wrong_starts_again_and_a_radars_restart_restarts_its_pairs() {
        // The first eight tracks of a pair all lie 500 m off (two aircraft on each, or a radar
        // that was then moved): the calibration learns it.
        let mut cals = SplitCals::new();
        let off = offset([500.0, 0.0], [100.0, 0.0, 100.0], H_RANGES);
        let honest = offset([0.0, 0.0], [100.0, 0.0, 100.0], H_RANGES);
        for _ in 0..8 {
            assert!(cals.offer((1, 2), &off, true));
        }
        assert!(cals.pair(1, 2).unwrap().theta()[0] > 450.0);
        // Honest tracks are then left out; the eighth in a row starts it again, and the next
        // eight teach it what the radars do differ by.
        for k in 0..8 {
            assert!(!cals.offer((1, 2), &honest, true), "{k}");
        }
        assert_eq!(cals.pair(1, 2).unwrap().restarts(), 1);
        for _ in 0..8 {
            assert!(cals.offer((1, 2), &honest, true));
        }
        let cal = *cals.pair(1, 2).unwrap();
        assert!(
            cal.in_use() && cal.theta()[0].abs() < 1.0,
            "{:?}",
            cal.theta()
        );
        // A radar whose registration starts again restarts every pair it is in and no other.
        assert!(cals.offer((2, 3), &honest, true));
        assert!(cals.offer((4, 5), &honest, true));
        cals.restart_radar(2);
        assert_eq!(cals.pair(1, 2).unwrap().tracks(), 0);
        assert_eq!(cals.pair(1, 2).unwrap().restarts(), 2);
        assert_eq!(cals.pair(2, 3).unwrap().tracks(), 0);
        assert_eq!(cals.pair(4, 5).unwrap().tracks(), 1);
        assert_eq!(cals.counts().restarts, 3);
        // A pair that has learned nothing is not counted again.
        cals.restart_radar(2);
        assert_eq!(cals.counts().restarts, 3);
    }

    // REQ: OA-TRK-479, OA-TRK-482
    #[test]
    fn a_plot_with_no_height_keeps_its_radar_heard_and_holds_the_flag() {
        const S: i64 = 1000 * MS;
        let raised = || {
            let mut t = flat_pair(APART, 0.0, 0.0, 0.0);
            for _ in 0..3 {
                t.judge();
            }
            t
        };
        // The radars' newest plots are at 15 s and their period is 12 s: with nothing more they
        // are silent after 51 s and the flag clears.
        let mut t = raised();
        assert_eq!(t.expire(52 * S), SplitEdge::Cleared);
        // With a plot with no height from each every 12 s they are heard and the flag stays.
        let mut t = raised();
        for k in 1..=4 {
            let at = (15 + 12 * k) * S;
            assert_eq!(t.touch(1, at), SplitEdge::Same);
            assert_eq!(t.touch(2, at), SplitEdge::Same);
        }
        assert_eq!((t.slots[0].quiet, t.slots[1].quiet), (4, 4));
        assert_eq!(t.expire(64 * S), SplitEdge::Same);
        assert!(t.is_active());
        // Each is a plot with nothing to judge: the 25th in a row clears the flag.
        assert_eq!(t.unjudged, 8);
        for k in 0..16 {
            assert_eq!(
                t.touch(1 + (k % 2) as u16, (64 + k) * S),
                SplitEdge::Same,
                "{k}"
            );
        }
        assert_eq!(t.touch(1, 80 * S), SplitEdge::Cleared);
        // A plot with a height is the radar's newest again.
        let mut t = raised();
        t.touch(2, 27 * S);
        assert_eq!(t.slots[1].quiet, 1);
        t.observe(2, 39 * S, 12 * S, &plot(0.0, 0.0));
        assert_eq!(t.slots[1].quiet, 0);
        // A radar with no plot held on the track is not noted, and a record that is not raised
        // is not cleared.
        let mut t = raised();
        assert_eq!(t.touch(9, 20 * S), SplitEdge::Same);
        assert_eq!(t.unjudged, 0);
        let mut t = flat_pair(SAME, 0.0, 0.0, 0.0);
        for k in 0..40 {
            assert_eq!(t.touch(1, (16 + k) * S), SplitEdge::Same);
        }
    }

    // REQ: OA-TRK-486
    #[test]
    fn a_pair_near_both_radars_is_judged_on_13_8_and_one_beyond_150_km_on_18_4() {
        assert_eq!(
            (SPLIT_RAISE_NEAR_CHI2, SPLIT_NEAR_RANGE_M),
            (13.8, 150_000.0)
        );
        // A calibration in use that expects nothing and adds nothing.
        let mut cals = SplitCals::new();
        let mut cal = PairCal::new(1, 2);
        cal.p = [[0.0; SPLIT_CAL_PARAMS]; SPLIT_CAL_PARAMS];
        cal.tracks = 8;
        cals.pairs[0] = cal;
        cals.used = 1;
        // 2.75 m east on a variance of 0.5: 15.125, between the two thresholds.
        let mut t = flat_pair(2.75, 0.0, 0.0, 0.0);
        near(stat_of(&t), 15.125);
        let scaled = |t: &TrackSplit, c: &SplitCals| {
            pair_stat_scaled(&t.slots[0], &t.slots[1], Some(c)).unwrap()
        };
        // Both radars at range 0: near, and apart.
        near(scaled(&t, &cals), 15.125 * 18.4 / 13.8);
        t.judge_cal(None, Some(&cals));
        assert!(t.is_apart());
        // One radar's newest plot at 150 km (9,375 units of 16 m): not near, and not apart; a
        // unit less is near.
        t.slots[1].range_q = 9375;
        near(scaled(&t, &cals), 15.125);
        t.judge_cal(None, Some(&cals));
        assert!(!t.is_apart());
        t.slots[1].range_q = 9374;
        near(scaled(&t, &cals), 15.125 * 18.4 / 13.8);
        // With the near threshold set to 18.4 there is one threshold; a value out of range is
        // ignored.
        cals.set_near_chi2(SPLIT_RAISE_CHI2);
        assert_eq!(cals.near_chi2(), 18.4);
        near(scaled(&t, &cals), 15.125);
        cals.set_near_chi2(0.0);
        cals.set_near_chi2(f64::NAN);
        assert_eq!(cals.near_chi2(), 18.4);
        assert_eq!(SplitCals::new().near_chi2(), 13.8);
        // With no calibrations at all (the plain observation) every pair is on 18.4.
        near(
            pair_stat_scaled(&t.slots[0], &t.slots[1], None).unwrap(),
            15.125,
        );
    }

    // The record's size is what the shell's table figure is made of (OA-TRK-431).
    #[test]
    fn the_record_is_792_bytes() {
        assert_eq!(core::mem::size_of::<RadarFit>(), 188);
        assert_eq!(core::mem::size_of::<TrackSplit>(), 792);
        // The calibrations take what they took: a pair 256 bytes, the table eight more than
        // 256 of them.
        assert_eq!(core::mem::size_of::<PairCal>(), 256);
        assert_eq!(core::mem::size_of::<SplitCals>(), 256 * 256 + 40);
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_plot_a_month_after_the_base_restarts_the_record_at_that_plot() {
        let mut t = TrackSplit::new();
        t.observe(1, 0, P, &plot(0.0, 0.0));
        assert_eq!(t.radars_held(), 1);
        let month = 30 * 24 * 3600 * 1000 * MS;
        t.observe(2, month, P, &plot(0.0, 0.0));
        assert_eq!(t.radars_held(), 1);
        assert!(t.newest_pos(1).is_none());
        assert!(t.newest_pos(2).is_some());
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_defaults_are_the_empty_records() {
        assert_eq!(SplitEvidence::default(), SplitEvidence::new());
        assert_eq!(TrackSplit::default(), TrackSplit::new());
    }
}
