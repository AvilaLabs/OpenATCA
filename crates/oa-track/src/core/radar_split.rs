//! Two radars' plots on one radar-only track lie apart (RULESET E7). Core (pure).
//!
//! One aircraft seen by two radars gives each radar's plots a residual (plot minus the track's
//! predicted position) that scatters about a small bias the two radars share. Two aircraft
//! joined into one track give each radar's residuals an offset from the other's that lasts, and
//! that does not depend on any Mode 3/A code. This module keeps, per radar-only track and radar,
//! the running mean of the applied plots' residuals in a common east-north frame (metres), the
//! running mean of the plots' own covariances, and a count. It tests every pair of radars with a
//! chi-square on the difference of the means, whose covariance is the sum of the two means'
//! covariances. It never moves a plot, a gate or a position, and it reads no scoring label.
//!
//! **Raised** when the statistic of some pair, both radars with at least [`SPLIT_MIN_PLOTS`]
//! residuals, is above [`SPLIT_RAISE_CHI2`] on [`SPLIT_PERSIST`] observations in a row, and the
//! means are at least [`SPLIT_MIN_APART_M`] apart (a floor under the radars' own small biases).
//! **Cleared** when [`SPLIT_CALM_PLOTS`] observations in a row find no such pair, or at once when
//! fewer than two radars have a plot on the track in the last [`CODE_SILENT_SCANS`] of their
//! scans. The means are kept over at most [`SPLIT_WINDOW`] plots of a radar (an exponential mean
//! after that), so a pair that was joined long ago and a bias that drifts are both followed.
//!
//! **The radar to free.** Of the pair with the largest statistic, the radar that first had a
//! plot applied to the track later is the one whose plots a caller that frees them leaves free
//! ([`TrackSplit::freed_radar`]); the radar that built the track keeps it.
//!
//! **What this cannot see.** Two aircraft that no two radars both see on one track, two aircraft
//! so close, or radars so far, that the difference of the means is under the plot noise (the
//! statistic then stays low, which is the honest answer), and a radar bias larger than
//! [`SPLIT_MIN_APART_M`] that registration has not removed (a raised flag then says only that the
//! radars disagree). A raised flag means "this track may be two aircraft"; no flag does not mean
//! "one aircraft".
//!
//! Storage is fixed and small: [`SPLIT_RADAR_SLOTS`] radars per track. A fifth radar takes the
//! place of the radar silent longest and the loss is reported, so a miss is counted, not silent.

use crate::core::code_conflict::CODE_SILENT_SCANS;

/// Residuals a radar needs on a track before it is compared.
pub const SPLIT_MIN_PLOTS: u8 = 6;
/// Plots of a radar the mean is a plain mean over; past this it is exponential with this weight.
pub const SPLIT_WINDOW: u8 = 16;
/// Observations in a row above the threshold that raise the flag.
pub const SPLIT_PERSIST: u8 = 3;
/// Observations in a row without a pair that clear a raised flag.
pub const SPLIT_CALM_PLOTS: u8 = 3;
/// The chi-square (2 degrees of freedom) above which a pair counts as apart: the 1e-4 quantile.
pub const SPLIT_RAISE_CHI2: f64 = 18.4;
/// The track's heading change, degrees, between a radar's last two plots above which its plot is
/// held out of the means (a turn the filter lags in shows as a residual that is not a bias).
pub const SPLIT_HOLD_DEG: f64 = 3.0;
/// The ordinary registration bias of a radar, whose covariance every plot's mean carries and
/// that a mean over more plots does not shrink.
pub struct SplitBias {
    /// Range bias, metres (1 sigma).
    pub range_m: f64,
    /// Azimuth bias, degrees (1 sigma).
    pub az_deg: f64,
}
/// The biases the report test applies (up to 50 m and 0.05 degrees per radar).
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
/// Radars remembered per track.
pub const SPLIT_RADAR_SLOTS: usize = 4;
/// Tracks with a record at once, whatever the tracker's capacity.
pub const SPLIT_RECORDS_MAX: usize = 4096;
/// The marker of a slot not in use.
const FREE_RADAR: u16 = u16::MAX;
const MS: i64 = 1_000_000;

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

#[derive(Debug, Clone, Copy, PartialEq)]
struct RadarMean {
    radar: u16,
    /// Residuals in the mean (at most [`SPLIT_WINDOW`]).
    n: u8,
    /// The order in which the radar first had a plot applied (the record's counter).
    born: u32,
    period_ms: u32,
    /// Time of the radar's newest plot, ms from the record's base.
    last_ms: i32,
    /// Mean residual, east and north, metres.
    mean: [f64; 2],
    /// Mean plot covariance, `[ee, en, nn]`, m^2.
    cov: [f64; 3],
    /// Mean bias covariance of the plots, `[ee, en, nn]`, m^2.
    bias: [f64; 3],
    /// The track's heading at the radar's newest plot, degrees, if known.
    heading: Option<f64>,
}

const FREE_MEAN: RadarMean = RadarMean {
    radar: FREE_RADAR,
    n: 0,
    born: 0,
    period_ms: 0,
    last_ms: 0,
    mean: [0.0; 2],
    cov: [0.0; 3],
    bias: [0.0; 3],
    heading: None,
};

/// One track's per-radar mean residuals and flag state. Plain data (A7.2: cold, per track).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackSplit {
    base_ns: i64,
    slots: [RadarMean; SPLIT_RADAR_SLOTS],
    born: u32,
    active: bool,
    calm: u8,
    run: u8,
    freed: u16,
    /// The pair statistic of the last observation that had a pair, the least of the last
    /// [`SPLIT_PERSIST`] of them (what a threshold has to be under for the flag to be up).
    stat_run: f64,
    last_stats: [f64; 3],
    /// The same two for the statistic without the bias term and with a 100 m floor (the first
    /// version, kept to report beside the new one).
    stat_old_run: f64,
    last_old: [f64; 3],
    /// The heading change that holds a plot out of the means ([`SPLIT_HOLD_DEG`]).
    hold_deg: f64,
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

/// The chi-square of the difference of two means with the covariance of the two means plus the
/// two radars' bias covariances (`with_bias`), 0 when it is not a number or the covariance is not
/// positive definite (no evidence), with the distance between the means.
fn pair_stat(a: &RadarMean, b: &RadarMean, with_bias: bool) -> (f64, f64) {
    let d = [a.mean[0] - b.mean[0], a.mean[1] - b.mean[1]];
    let apart = oa_math::hypot(d[0], d[1]);
    let (na, nb) = (f64::from(a.n), f64::from(b.n));
    if na <= 0.0 || nb <= 0.0 {
        return (0.0, apart);
    }
    let mut c = [
        a.cov[0] / na + b.cov[0] / nb,
        a.cov[1] / na + b.cov[1] / nb,
        a.cov[2] / na + b.cov[2] / nb,
    ];
    if with_bias {
        for (v, (x, y)) in c.iter_mut().zip(a.bias.iter().zip(b.bias.iter())) {
            *v += x + y;
        }
    }
    let det = c[0] * c[2] - c[1] * c[1];
    if !(det > 0.0 && c[0] > 0.0) {
        return (0.0, apart);
    }
    let chi2 = (d[0] * d[0] * c[2] - 2.0 * d[0] * d[1] * c[1] + d[1] * d[1] * c[0]) / det;
    if chi2.is_finite() && chi2 > 0.0 {
        (chi2, apart)
    } else {
        (0.0, apart)
    }
}

impl TrackSplit {
    pub const fn new() -> Self {
        TrackSplit {
            base_ns: 0,
            slots: [FREE_MEAN; SPLIT_RADAR_SLOTS],
            born: 0,
            active: false,
            calm: 0,
            run: 0,
            freed: FREE_RADAR,
            stat_run: 0.0,
            last_stats: [0.0; 3],
            stat_old_run: 0.0,
            last_old: [0.0; 3],
            hold_deg: SPLIT_HOLD_DEG,
        }
    }

    /// Sets the heading change, degrees, that holds a plot out of the means (infinite: never).
    pub fn set_hold_deg(&mut self, deg: f64) {
        self.hold_deg = deg;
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

    /// [`Self::stat_run`] of the first version: no bias term, pairs under 100 m apart left out.
    pub fn stat_old_run(&self) -> f64 {
        self.stat_old_run
    }

    /// Radars with a slot in use.
    pub fn radars_held(&self) -> usize {
        self.slots.iter().filter(|s| s.radar != FREE_RADAR).count()
    }

    /// Notes a plot of `radar` at `t_ns`, applied to the track, whose residual from the track's
    /// predicted position is `resid` (east, north, metres) and whose covariance is `cov`
    /// (`[ee, en, nn]`, m^2). `period_ns` is the radar's scan period (under a millisecond or over
    /// about 49 days it is refused as no evidence). A residual or covariance that is not finite
    /// is ignored. Plots arrive in time order for one radar; an older one than the radar's newest
    /// is ignored.
    pub fn observe(
        &mut self,
        radar: u16,
        t_ns: i64,
        period_ns: i64,
        resid: [f64; 2],
        covs: [[f64; 3]; 2],
        heading: Option<f64>,
    ) -> SplitObs {
        let [cov, bias] = covs;
        let none = SplitObs {
            edge: SplitEdge::Same,
            evicted: false,
        };
        let finite = resid
            .iter()
            .chain(cov.iter())
            .chain(bias.iter())
            .all(|v| v.is_finite());
        if radar == FREE_RADAR || !finite || cov[0] < 0.0 || cov[2] < 0.0 {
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
                self.slots = [FREE_MEAN; SPLIT_RADAR_SLOTS];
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
                        .min_by_key(|(_, s)| (s.last_ms, s.radar))
                        .map(|(i, _)| i)
                }
            },
        };
        let born = self.born;
        let self_hold = self.hold_deg;
        let mut fresh = false;
        if let Some(s) = at.and_then(|i| self.slots.get_mut(i)) {
            if s.radar != radar {
                *s = RadarMean {
                    radar,
                    born,
                    last_ms: now,
                    ..FREE_MEAN
                };
                fresh = true;
            }
            // A turn the filter lags in: this radar's track heading moved since its last plot.
            let turning = match (s.heading, heading) {
                (Some(h0), Some(h1)) => {
                    let d = oa_math::rem_euclid(h1 - h0 + 540.0, 360.0) - 180.0;
                    d.abs() > self_hold
                }
                _ => false,
            };
            s.heading = heading;
            if now >= s.last_ms && turning {
                s.last_ms = now;
                s.period_ms = period_ms;
                return none;
            }
            if now >= s.last_ms {
                if s.n < SPLIT_WINDOW {
                    s.n += 1;
                }
                let w = 1.0 / f64::from(s.n);
                s.mean[0] += (resid[0] - s.mean[0]) * w;
                s.mean[1] += (resid[1] - s.mean[1]) * w;
                s.cov[0] += (cov[0] - s.cov[0]) * w;
                s.cov[1] += (cov[1] - s.cov[1]) * w;
                s.cov[2] += (cov[2] - s.cov[2]) * w;
                s.bias[0] += (bias[0] - s.bias[0]) * w;
                s.bias[1] += (bias[1] - s.bias[1]) * w;
                s.bias[2] += (bias[2] - s.bias[2]) * w;
                s.last_ms = now;
                s.period_ms = period_ms;
            }
        }
        if fresh {
            self.born = self.born.saturating_add(1);
        }
        // A radar silent for more than its allowance no longer speaks for the track.
        for s in &mut self.slots {
            let hold = i64::from(s.period_ms).saturating_mul(CODE_SILENT_SCANS);
            if s.radar != FREE_RADAR && i64::from(now).saturating_sub(i64::from(s.last_ms)) > hold {
                *s = FREE_MEAN;
            }
        }
        let edge = self.judge();
        SplitObs { edge, evicted }
    }

    fn judge(&mut self) -> SplitEdge {
        // The pair with the largest statistic among those with both radars known.
        let mut best = 0.0f64;
        let mut old = 0.0f64;
        let mut best_pair: Option<(u16, u32, u16, u32)> = None;
        let mut any_pair = false;
        let mut rest = self.slots.as_slice();
        while let Some((a, others)) = rest.split_first() {
            for b in others {
                if a.n < SPLIT_MIN_PLOTS || b.n < SPLIT_MIN_PLOTS {
                    continue;
                }
                any_pair = true;
                let (chi2, _) = pair_stat(a, b, true);
                if chi2 > best {
                    best = chi2;
                    best_pair = Some((a.radar, a.born, b.radar, b.born));
                }
                let (chi_old, apart) = pair_stat(a, b, false);
                if apart >= 100.0 && chi_old > old {
                    old = chi_old;
                }
            }
            rest = others;
        }
        let least = |x: [f64; 3]| {
            let lo = if x[0] < x[1] { x[0] } else { x[1] };
            if lo < x[2] {
                lo
            } else {
                x[2]
            }
        };
        if any_pair {
            self.last_stats = [self.last_stats[1], self.last_stats[2], best];
            self.last_old = [self.last_old[1], self.last_old[2], old];
        } else {
            self.last_stats = [0.0; 3];
            self.last_old = [0.0; 3];
        }
        self.stat_run = least(self.last_stats);
        self.stat_old_run = least(self.last_old);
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

    /// `n` plots of each radar, alternating, 12 s apart, with these residuals; the edges seen.
    fn feed(t: &mut TrackSplit, n: i64, a: [f64; 2], b: [f64; 2]) -> Vec<(i64, SplitEdge)> {
        let mut edges = Vec::new();
        for i in 0..n {
            for (radar, r) in [(1u16, a), (2u16, b)] {
                let e = t
                    .observe(
                        radar,
                        i * P + i64::from(radar) * MS,
                        P,
                        r,
                        [COV, [0.0; 3]],
                        None,
                    )
                    .edge;
                if e != SplitEdge::Same {
                    edges.push((i, e));
                }
            }
        }
        edges
    }

    // REQ: OA-TRK-431
    #[test]
    fn two_radars_with_the_same_residual_never_raise() {
        let mut t = TrackSplit::new();
        assert!(feed(&mut t, 40, [10.0, -5.0], [10.0, -5.0]).is_empty());
        assert_eq!(t.stat_run(), 0.0);
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_pair_900_m_apart_raises_once_both_have_six_plots_and_three_observations() {
        // 900 m apart with 100 m sigma and 6 plots each: 900^2 / (2 * 10^4 / 6) = 243 > 100.
        let mut t = TrackSplit::new();
        let edges = feed(&mut t, 20, [450.0, 0.0], [-450.0, 0.0]);
        // Radar 2's sixth plot (round 5) is the first observation with a pair, radar 1's plot of
        // round 6 the second and radar 2's of round 6 the third: raised there.
        assert_eq!(edges, vec![(6, SplitEdge::Raised)]);
        assert!(t.is_active());
        // The later radar to have a plot applied is radar 2.
        assert!(t.frees(2));
        assert!(!t.frees(1));
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_bias_term_is_added_once_and_is_not_divided_by_the_plot_count() {
        let mk = |x: f64, n: u8| RadarMean {
            radar: 1,
            n,
            mean: [x, 0.0],
            cov: [400.0, 0.0, 100.0],
            bias: [900.0, 0.0, 0.0],
            ..FREE_MEAN
        };
        // C_ee = 400/4 + 400/16 + 900 + 900 = 1925; chi2 = 3600 / 1925 (the nn term is
        // 100/4 + 100/16 = 31.25, which cancels in a difference along east).
        let (chi2, _) = pair_stat(&mk(60.0, 4), &mk(0.0, 16), true);
        assert!((chi2 - 3600.0 / 1925.0).abs() < 1e-9, "{chi2}");
        // The bias covariance of a plot due north at 100 km: range bias along north, azimuth
        // bias across (east) of 100,000 m * 0.05 degrees.
        let b = bias_cov(100_000.0, 0.0);
        assert_eq!(b[2], 2500.0);
        assert!((b[0] - (100_000.0 * 0.05f64.to_radians()).powi(2)).abs() < 1e-6);
        assert!(b[1].abs() < 1e-9);
        // Due east the two swap.
        let e = bias_cov(100_000.0, 90.0);
        assert!((e[0] - 2500.0).abs() < 1e-6);
        assert!((e[2] - b[0]).abs() < 1e-6);
    }

    // REQ: OA-TRK-431
    #[test]
    fn a_plot_after_a_turn_is_held_out_of_the_means() {
        let mut t = TrackSplit::new();
        for i in 0..3 {
            t.observe(1, i * P, P, [0.0; 2], [COV, [0.0; 3]], Some(90.0));
        }
        // 3.1 degrees: held, the count stays 3.
        t.observe(1, 3 * P, P, [0.0; 2], [COV, [0.0; 3]], Some(93.1));
        assert_eq!(t.slots[0].n, 3);
        // 3 degrees from that heading is not a turn.
        t.observe(1, 4 * P, P, [0.0; 2], [COV, [0.0; 3]], Some(96.0));
        assert_eq!(t.slots[0].n, 4);
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_flag_clears_after_three_calm_observations_and_a_silent_radar_clears_it_at_once() {
        let mut t = TrackSplit::new();
        feed(&mut t, 20, [450.0, 0.0], [-450.0, 0.0]);
        assert!(t.is_active());
        // Both radars now agree: the means follow with weight 1/16, so it takes a while; feed a
        // long run and the flag clears exactly once.
        let mut cleared = 0;
        for i in 20..200 {
            for (radar, r) in [(1u16, [0.0, 0.0]), (2u16, [0.0, 0.0])] {
                cleared += usize::from(
                    t.observe(
                        radar,
                        i * P + i64::from(radar) * MS,
                        P,
                        r,
                        [COV, [0.0; 3]],
                        None,
                    )
                    .edge
                        == SplitEdge::Cleared,
                );
            }
        }
        assert_eq!(cleared, 1);
        assert!(!t.is_active());
        // A radar silent for more than three of its periods drops out and the flag clears.
        let mut t = TrackSplit::new();
        feed(&mut t, 20, [450.0, 0.0], [-450.0, 0.0]);
        let e = t
            .observe(1, 20 * P + 4 * P, P, [450.0, 0.0], [COV, [0.0; 3]], None)
            .edge;
        assert_eq!(e, SplitEdge::Cleared);
        assert_eq!(t.radars_held(), 1);
        assert!(!t.frees(2));
    }

    // REQ: OA-TRK-431
    #[test]
    fn bad_input_is_ignored_and_a_fifth_radar_takes_the_silent_one() {
        let mut t = TrackSplit::new();
        assert_eq!(
            t.observe(FREE_RADAR, 0, P, [0.0; 2], [COV, [0.0; 3]], None)
                .edge,
            SplitEdge::Same
        );
        assert_eq!(
            t.observe(1, 0, P, [f64::NAN, 0.0], [COV, [0.0; 3]], None)
                .edge,
            SplitEdge::Same
        );
        assert_eq!(
            t.observe(1, 0, 0, [0.0; 2], [COV, [0.0; 3]], None).edge,
            SplitEdge::Same
        );
        assert_eq!(
            t.observe(1, 0, P, [0.0; 2], [[-1.0, 0.0, 1.0], [0.0; 3]], None)
                .edge,
            SplitEdge::Same
        );
        assert_eq!(t.radars_held(), 0);
        for r in 1..=4u16 {
            assert!(
                !t.observe(r, i64::from(r) * MS, P, [0.0; 2], [COV, [0.0; 3]], None)
                    .evicted
            );
        }
        assert_eq!(t.radars_held(), 4);
        assert!(
            t.observe(5, 5 * MS, P, [0.0; 2], [COV, [0.0; 3]], None)
                .evicted
        );
        assert_eq!(t.radars_held(), 4);
    }

    // REQ: OA-TRK-431
    #[test]
    fn the_statistic_is_the_difference_over_the_summed_mean_covariance() {
        let mk = |x: f64, n: u8| RadarMean {
            radar: 1,
            n,
            mean: [x, 0.0],
            cov: [400.0, 0.0, 100.0],
            ..FREE_MEAN
        };
        // d = 60 east; C_ee = 400/4 + 400/16 = 125; chi2 = 3600 / 125 = 28.8; apart 60.
        let (chi2, apart) = pair_stat(&mk(60.0, 4), &mk(0.0, 16), false);
        assert_eq!(apart, 60.0);
        assert!((chi2 - 28.8).abs() < 1e-9, "{chi2}");
        // A singular covariance is no evidence.
        let z = RadarMean {
            cov: [0.0; 3],
            ..mk(60.0, 4)
        };
        assert_eq!(pair_stat(&z, &z, false).0, 0.0);
    }
}
