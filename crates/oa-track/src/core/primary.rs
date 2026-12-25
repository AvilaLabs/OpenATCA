//! Paths in primary returns that no track took (OA-TRK-492). Core (pure): plots and times are
//! inputs, everything is allocated by [`PrimaryPaths::new`], and no session calls it yet.
//!
//! A path is one radar's, in that radar's own plane: x east and y north of the antenna, the
//! slant range taken as ground range (a primary radar reports no height). Plots are joined to
//! paths by a constant-velocity filter, a second at a time, cheapest pair first. A path begins a
//! target when its newest plots fit one straight line at an aircraft's speed, unless it goes with
//! the drift: the median velocity of the radar's paths of the last ten minutes, which is what the
//! wind carries. Such a path is held back, counted, and kept where a caller can read it.
//!
//! The limits: a radar keeps its [`DRIFT_SAMPLES_MAX`] newest drift samples; a plot is judged
//! against its [`PATHS_PER_PLOT`] cheapest paths; a full pool sheds a path of the fewest plots
//! (all paths of [`BUCKETS`] plots or more count as equally long); paths of a radar end when that
//! radar's next plots arrive.

/// Plots on the straight line that begins a target: chosen on four recordings (OA-TRK-492).
pub const BEGIN_HITS: usize = 8;
/// Turns those plots may span: chosen with [`BEGIN_HITS`].
pub const BEGIN_TURNS: u32 = 10;
/// Plots of the window that gives a path's drift sample: the counting that chose the rule.
pub const DRIFT_HITS: usize = 5;
/// Turns those plots may span, as [`DRIFT_HITS`].
pub const DRIFT_TURNS: u32 = 6;
/// What a window of `M` turns may span beyond `M - 1` periods, in periods: the stamps' jitter.
const WINDOW_SLACK_TURNS: f64 = 0.3;
/// Least speed of a target, m/s: decided; under it are mostly things carried by the wind.
pub const SPEED_MIN_MPS: f64 = 25.0;
/// Most speed of a path or a target, m/s: above any aircraft a terminal radar sees.
pub const SPEED_MAX_MPS: f64 = 360.0;
/// Most mean squared residual of a straight line, in sigmas, over its degrees of freedom.
pub const FIT_MAX: f64 = 2.0;
/// Gate of a plot on a path's prediction, chi-square with 2 degrees of freedom (0.999).
pub const GATE_CHI2: f64 = 13.8;
/// Process noise of the path's filter, m/s2: a standard-rate turn of a slow aircraft.
pub const ACCEL_MPS2: f64 = 2.0;
/// A path ends after this many periods with no plot: three plots missed.
pub const END_TURNS: f64 = 3.6;
/// Least time from a path's newest plot to its next, in periods: one plot a turn.
pub const MIN_GAP_TURNS: f64 = 0.6;
/// Range error of a primary plot, metres (BENCHMARKS.md, ASR-9).
pub const SIGMA_RANGE_M: f64 = 70.0;
/// Azimuth error of a primary plot, degrees (BENCHMARKS.md, ASR-9).
pub const SIGMA_AZ_DEG: f64 = 0.16;
/// How far back the drift looks.
pub const DRIFT_WINDOW_NS: i64 = 600_000_000_000;
/// Fewest paths that make a drift.
pub const DRIFT_PATHS_MIN: usize = 8;
/// Half the paths must lie within this of their median velocity for it to be a drift, m/s.
pub const DRIFT_AGREE_MPS: f64 = 15.0;
/// A path within this of the drift is held back, m/s.
pub const DRIFT_HOLD_MPS: f64 = 30.0;
/// Limit: drift samples a radar keeps, its newest.
pub const DRIFT_SAMPLES_MAX: usize = 256;
/// Limit: paths of the pool, all radars together; the most recorded at once was 2,278.
pub const PATHS_MAX: usize = 49_152;
/// Limit: plots of one radar the pool takes in one call.
pub const PLOTS_MAX: usize = 1024;
/// Limit: paths a plot is judged against, the cheapest.
pub const PATHS_PER_PLOT: usize = 8;
/// Limit: path lengths told apart when the pool sheds.
pub const BUCKETS: usize = 32;

/// Distance beyond `SPEED_MAX_MPS x time` at which a plot is not looked at further, metres.
const PREFILTER_SLACK_M: f64 = 1200.0;
/// Sigmas of two plots' noise allowed beyond the most speed, for the second plot of a path.
const LONE_SIGMAS: f64 = 3.0;
/// Cost of joining a lone plot: above any path with a course ([`GATE_CHI2`] at most).
const LONE_COST: f64 = 20.0;
/// A path's plots, up to this many, come off its cost, so that the longer of two paths is served
/// first.
const LENGTH_CREDIT_MAX: u32 = 15;
/// No path: the end of a list, and an outcome's slot when the plot was not held.
const NIL: u32 = u32::MAX;

mod bytes;
mod fit;
mod lists;

use fit::{cand_order, cost_of, join, line_fit, t_ms, Cand, Sample, Samples, Spot};
use lists::{bucket, push_back, unlink, Link, List, EMPTY, NO_LINK, OF_LENGTH, OF_RADAR};

/// A primary return as the radar gives it. There is no height: the type cannot carry one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrimaryPlot {
    pub t_ns: i64,
    /// Slant range, metres.
    pub range_m: f64,
    /// Azimuth clockwise from north, degrees.
    pub az_deg: f64,
}

/// Where a path stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PathState {
    /// Not yet a target.
    #[default]
    Forming,
    /// Fits the rule, but goes with the drift.
    HeldDrift,
    /// A target.
    Begun,
}

/// What `offer` did with one plot.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Outcome {
    /// The path that holds the plot, numbered from 1 in the order begun; 0 if none does.
    pub path: u64,
    /// The velocity east and north, m/s, if this plot made the path a target.
    pub begun: Option<(f64, f64)>,
}

/// Counts since the start. Every plot offered is joined, started or shed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrimaryCounts {
    pub offered: u64,
    pub joined: u64,
    pub started: u64,
    /// Plots no path could hold: a full pool of none, more than one call takes, or not a plot.
    pub shed_plots: u64,
    /// Paths ended for want of plots.
    pub ended: u64,
    /// Paths given up to make room.
    pub shed_paths: u64,
    /// Targets begun.
    pub begun: u64,
    /// Paths held back as drift, each counted once.
    pub held_drift: u64,
    /// Pairs of a plot and a path looked at: the work done.
    pub pairs: u64,
    /// Most paths held at once.
    pub paths_peak: u64,
}

/// One of a path's newest plots: the time in milliseconds (wrapping; only differences over a few
/// minutes are taken) and the place in the radar's plane, metres.
#[derive(Debug, Clone, Copy, Default)]
struct Dot {
    t_ms: u32,
    x: f32,
    y: f32,
}

#[derive(Debug, Clone, Copy)]
struct Path {
    id: u64,
    last_t_ns: i64,
    /// The newest plots, newest last; the first `BEGIN_HITS - count` of them are not the path's.
    dots: [Dot; BEGIN_HITS],
    /// East, north, and their rates.
    state: [f32; 4],
    /// The state's covariance: position xx, xy, yy; position against rate xx, xy, yx, yy;
    /// rate xx, xy, yy.
    cov: [f32; 10],
    count: u32,
    links: [Link; 2],
    /// The call of `offer` that last gave it a plot.
    stamp: u64,
    radar: u32,
    mark: PathState,
    drift_sampled: bool,
    held_counted: bool,
}

const NO_PATH: Path = Path {
    id: 0,
    last_t_ns: 0,
    dots: [Dot {
        t_ms: 0,
        x: 0.0,
        y: 0.0,
    }; BEGIN_HITS],
    state: [0.0; 4],
    cov: [0.0; 10],
    count: 0,
    links: [NO_LINK; 2],
    stamp: 0,
    radar: 0,
    mark: PathState::Forming,
    drift_sampled: false,
    held_counted: false,
};

/// A path as a caller reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathView {
    pub id: u64,
    pub state: PathState,
    /// Plots joined to it.
    pub count: u32,
    pub last_t_ns: i64,
    /// The filter's velocity east and north, m/s (zero for a lone plot).
    pub vel_mps: (f64, f64),
    newest: [(i64, f32, f32); BEGIN_HITS],
}

impl PathView {
    /// Its newest plots, oldest first: time, and metres east and north of the radar.
    pub fn plots(&self) -> impl Iterator<Item = (i64, f64, f64)> + '_ {
        let skip = BEGIN_HITS.saturating_sub(self.count as usize);
        let own = self.newest.iter().skip(skip);
        own.map(|&(t, x, y)| (t, f64::from(x), f64::from(y)))
    }
}

#[derive(Debug)]
struct Radar {
    period_ns: i64,
    paths: List,
    samples: Samples,
}

/// Sizes of what the pool holds, asserted, so that the pool's bytes are the same figure anywhere.
const PATH_BYTES: usize = 208;
const RADAR_BYTES: usize = 48;
const SAMPLE_BYTES: usize = 16;
const SPOT_BYTES: usize = 32;
const CAND_BYTES: usize = 24;
const OUTCOME_BYTES: usize = 32;
/// A slot's number, and a velocity in the drift's working space.
const SLOT_BYTES: usize = 4;
const VALUE_BYTES: usize = 8;
const _: () = assert!(core::mem::size_of::<Path>() == PATH_BYTES);
const _: () = assert!(core::mem::size_of::<Radar>() == RADAR_BYTES);
const _: () = assert!(core::mem::size_of::<Sample>() == SAMPLE_BYTES);
const _: () = assert!(core::mem::size_of::<Spot>() == SPOT_BYTES);
const _: () = assert!(core::mem::size_of::<Cand>() == CAND_BYTES);
const _: () = assert!(core::mem::size_of::<Outcome>() == OUTCOME_BYTES);

/// Bytes a pool for `radars` radars, of `paths` paths and `plots` plots a call, holds.
pub const fn pool_bytes(radars: usize, paths: usize, plots: usize) -> usize {
    let a_radar = RADAR_BYTES + DRIFT_SAMPLES_MAX * SAMPLE_BYTES;
    let a_path = PATH_BYTES + SLOT_BYTES;
    let a_plot = SPOT_BYTES + PATHS_PER_PLOT * CAND_BYTES + OUTCOME_BYTES + SLOT_BYTES;
    paths * a_path + radars * a_radar + plots * a_plot + 2 * DRIFT_SAMPLES_MAX * VALUE_BYTES
}

// The pool of a session of the most radars it takes, within what OA-REG-098 leaves.
const _: () = assert!(
    pool_bytes(
        crate::core::fusion_params::MAX_NETWORK_RADARS,
        PATHS_MAX,
        PLOTS_MAX
    ) == 12_944_896
);

/// The paths of every radar, in one pool.
#[derive(Debug)]
pub struct PrimaryPaths {
    radars: Vec<Radar>,
    slots: Vec<Path>,
    free: Vec<u32>,
    lengths: [List; BUCKETS],
    plots_max: usize,
    spots: Vec<Spot>,
    cands: Vec<Cand>,
    outcomes: Vec<Outcome>,
    /// The slot that took each plot of the call, or `NIL`.
    took: Vec<u32>,
    work: [Vec<f64>; 2],
    calls: u64,
    next_id: u64,
    counts: PrimaryCounts,
}

impl PrimaryPaths {
    /// A pool of `paths_max` paths for the radars whose scan periods are `periods_ns`, taking up
    /// to `plots_max` plots a call. Nothing is allocated after this.
    pub fn new(periods_ns: &[i64], paths_max: usize, plots_max: usize) -> PrimaryPaths {
        let paths_max = paths_max.min(NIL as usize);
        PrimaryPaths {
            radars: periods_ns
                .iter()
                .map(|&period_ns| Radar {
                    period_ns,
                    paths: EMPTY,
                    samples: Samples {
                        ring: Vec::with_capacity(DRIFT_SAMPLES_MAX),
                        next: 0,
                    },
                })
                .collect(),
            slots: vec![NO_PATH; paths_max],
            free: (0..paths_max as u32).rev().collect(),
            lengths: [EMPTY; BUCKETS],
            plots_max,
            spots: Vec::with_capacity(plots_max),
            cands: Vec::with_capacity(plots_max.saturating_mul(PATHS_PER_PLOT)),
            outcomes: Vec::with_capacity(plots_max),
            took: Vec::with_capacity(plots_max),
            work: [
                Vec::with_capacity(DRIFT_SAMPLES_MAX),
                Vec::with_capacity(DRIFT_SAMPLES_MAX),
            ],
            calls: 0,
            next_id: 0,
            counts: PrimaryCounts::default(),
        }
    }

    /// Writes the pages of the room `new` reserved by capacity alone, once, before traffic.
    pub fn prefault(&mut self) {
        fn commit<T: Clone + Default>(v: &mut Vec<T>, room: usize) {
            if v.is_empty() {
                v.resize(room, T::default());
                v.clear();
            }
        }
        let plots = self.plots_max;
        for r in &mut self.radars {
            commit(&mut r.samples.ring, DRIFT_SAMPLES_MAX);
        }
        commit(&mut self.spots, plots);
        commit(&mut self.cands, plots.saturating_mul(PATHS_PER_PLOT));
        commit(&mut self.outcomes, plots);
        commit(&mut self.took, plots);
        self.work
            .iter_mut()
            .for_each(|w| commit(w, DRIFT_SAMPLES_MAX));
    }

    pub fn counts(&self) -> &PrimaryCounts {
        &self.counts
    }

    /// Bytes the pool holds, all of them taken by `new`.
    pub fn bytes(&self) -> usize {
        pool_bytes(self.radars.len(), self.slots.len(), self.plots_max)
    }

    /// Takes a radar's plots of up to a second, in time order. The answer has one outcome a plot,
    /// for as many as the call takes.
    pub fn offer(&mut self, radar: usize, plots: &[PrimaryPlot]) -> &[Outcome] {
        self.calls += 1;
        self.counts.offered += plots.len() as u64;
        self.spots.clear();
        self.outcomes.clear();
        self.took.clear();
        let period_ns = self.radars.get(radar).map_or(0, |r| r.period_ns);
        if period_ns <= 0 {
            self.counts.shed_plots += plots.len() as u64;
            return &self.outcomes;
        }
        let taken = plots.len().min(self.plots_max);
        self.counts.shed_plots += (plots.len() - taken) as u64;
        self.spots.extend(plots.iter().take(taken).map(Spot::of));
        self.outcomes.resize(taken, Outcome::default());
        self.took.resize(taken, NIL);
        if let Some(t0) = self.spots.iter().find(|s| s.valid).map(|s| s.t_ns) {
            self.end_old(radar, t0, period_ns);
        }
        self.pair(radar, period_ns);
        self.start_lone(radar);
        self.judge(radar, period_ns);
        &self.outcomes
    }

    /// The paths of a radar, held and begun ones among them.
    pub fn paths(&self, radar: usize) -> impl Iterator<Item = PathView> + '_ {
        let head = self.radars.get(radar).map_or(NIL, |r| r.paths.head);
        let first = self.slots.get(head as usize);
        core::iter::successors(first, |p| {
            let next = p.links.get(OF_RADAR).map_or(NIL, |l| l.next);
            self.slots.get(next as usize)
        })
        .map(|p| {
            let last = t_ms(p.last_t_ns);
            PathView {
                id: p.id,
                state: p.mark,
                count: p.count,
                last_t_ns: p.last_t_ns,
                vel_mps: (f64::from(p.state[2]), f64::from(p.state[3])),
                newest: p.dots.map(|d| {
                    let back = i64::from(last.wrapping_sub(d.t_ms));
                    (p.last_t_ns.saturating_sub(back * 1_000_000), d.x, d.y)
                }),
            }
        })
    }

    /// Takes a path out of both its lists and frees its slot.
    fn remove(&mut self, slot: u32) {
        let Some(p) = self.slots.get(slot as usize) else {
            return;
        };
        let (radar, at) = (p.radar as usize, bucket(p.count));
        if let Some(r) = self.radars.get_mut(radar) {
            unlink(&mut self.slots, &mut r.paths, OF_RADAR, slot);
        }
        if let Some(list) = self.lengths.get_mut(at) {
            unlink(&mut self.slots, list, OF_LENGTH, slot);
        }
        self.free.push(slot);
    }

    fn end_old(&mut self, radar: usize, t0: i64, period_ns: i64) {
        let mut at = self.radars.get(radar).map_or(NIL, |r| r.paths.head);
        while let Some(p) = self.slots.get(at as usize) {
            let next = p.links.get(OF_RADAR).map_or(NIL, |l| l.next);
            if t0.saturating_sub(p.last_t_ns) as f64 > END_TURNS * period_ns as f64 {
                self.remove(at);
                self.counts.ended += 1;
            }
            at = next;
        }
    }

    /// The pairs of each plot with the paths, the cheapest [`PATHS_PER_PLOT`] of them.
    fn find(&mut self, radar: usize, period_ns: i64) {
        self.cands.clear();
        let head = self.radars.get(radar).map_or(NIL, |r| r.paths.head);
        for (m, spot) in self.spots.iter().enumerate().filter(|(_, s)| s.valid) {
            let mut best = [Cand::default(); PATHS_PER_PLOT];
            let mut n = 0;
            let mut at = head;
            while let Some(p) = self.slots.get(at as usize) {
                self.counts.pairs += 1;
                if let Some(cost) = cost_of(p, spot, period_ns) {
                    let c = Cand {
                        cost,
                        plot: m as u32,
                        slot: at,
                        id: p.id,
                    };
                    let worse = |b: &Cand| cand_order(b, &c).is_gt();
                    let i = best.iter().take(n).position(worse).unwrap_or(n);
                    // Past the last place when the plot has its fill of cheaper paths.
                    if let Some(tail) = best.get_mut(i..).filter(|t| !t.is_empty()) {
                        tail.rotate_right(1);
                        if let Some(first) = tail.first_mut() {
                            *first = c;
                        }
                        n = (n + 1).min(PATHS_PER_PLOT);
                    }
                }
                at = p.links.get(OF_RADAR).map_or(NIL, |l| l.next);
            }
            self.cands.extend(best.iter().take(n).copied());
        }
    }

    /// Joins plots to paths, cheapest pair first, one plot a path.
    fn pair(&mut self, radar: usize, period_ns: i64) {
        self.find(radar, period_ns);
        self.cands.sort_unstable_by(cand_order);
        for i in 0..self.cands.len() {
            let Some(&c) = self.cands.get(i) else { break };
            let m = c.plot as usize;
            let free = self.took.get(m) == Some(&NIL)
                && self
                    .slots
                    .get(c.slot as usize)
                    .is_some_and(|p| p.stamp != self.calls);
            let Some(&spot) = self.spots.get(m).filter(|_| free) else {
                continue;
            };
            let Some(before) = self.slots.get(c.slot as usize).map(|p| bucket(p.count)) else {
                continue;
            };
            if let Some(list) = self.lengths.get_mut(before) {
                unlink(&mut self.slots, list, OF_LENGTH, c.slot);
            }
            let Some(p) = self.slots.get_mut(c.slot as usize) else {
                continue;
            };
            join(p, &spot);
            p.stamp = self.calls;
            let (id, after) = (p.id, bucket(p.count));
            if let Some(list) = self.lengths.get_mut(after) {
                push_back(&mut self.slots, list, OF_LENGTH, c.slot);
            }
            if let (Some(t), Some(o)) = (self.took.get_mut(m), self.outcomes.get_mut(m)) {
                (*t, o.path) = (c.slot, id);
            }
            self.counts.joined += 1;
        }
    }

    /// A free slot, made by shedding the longest-waiting of the shortest paths if there is none.
    fn room(&mut self) -> Option<u32> {
        if let Some(slot) = self.free.pop() {
            return Some(slot);
        }
        let shortest = self.lengths.iter().map(|l| l.head).find(|&h| h != NIL)?;
        self.remove(shortest);
        self.counts.shed_paths += 1;
        self.free.pop()
    }

    fn start_lone(&mut self, radar: usize) {
        for m in 0..self.spots.len() {
            let Some(&spot) = self.spots.get(m) else {
                break;
            };
            if self.took.get(m) != Some(&NIL) {
                continue;
            }
            let Some(slot) = (if spot.valid { self.room() } else { None }) else {
                self.counts.shed_plots += 1;
                continue;
            };
            self.next_id += 1;
            let mut p = Path {
                id: self.next_id,
                radar: radar as u32,
                ..NO_PATH
            };
            join(&mut p, &spot);
            if let Some(s) = self.slots.get_mut(slot as usize) {
                *s = p;
            }
            if let Some(r) = self.radars.get_mut(radar) {
                push_back(&mut self.slots, &mut r.paths, OF_RADAR, slot);
            }
            if let Some(list) = self.lengths.get_mut(bucket(1)) {
                push_back(&mut self.slots, list, OF_LENGTH, slot);
            }
            if let Some(o) = self.outcomes.get_mut(m) {
                o.path = self.next_id;
            }
            self.counts.started += 1;
            let held = (self.slots.len() - self.free.len()) as u64;
            self.counts.paths_peak = self.counts.paths_peak.max(held);
        }
    }

    /// Takes each path's drift sample, and tests the ones that took a plot for a target.
    fn judge(&mut self, radar: usize, period_ns: i64) {
        let Some(r) = self.radars.get_mut(radar) else {
            return;
        };
        for m in 0..self.took.len() {
            let slot = self.took.get(m).copied().unwrap_or(NIL);
            // A path shed since it took the plot gave its slot to a lone plot, which fits nothing.
            let Some(p) = self.slots.get_mut(slot as usize) else {
                continue;
            };
            let t_ns = p.last_t_ns;
            if !p.drift_sampled {
                if let Some(v) = line_fit(p, DRIFT_HITS, DRIFT_TURNS, period_ns) {
                    p.drift_sampled = true;
                    let vel = (v.0 as f32, v.1 as f32);
                    r.samples.put(Sample { t_ns, vel });
                }
            }
            if p.mark == PathState::Begun {
                continue;
            }
            let Some(v) = line_fit(p, BEGIN_HITS, BEGIN_TURNS, period_ns) else {
                continue;
            };
            let speed = oa_math::hypot(v.0, v.1);
            if !(SPEED_MIN_MPS..=SPEED_MAX_MPS).contains(&speed) {
                continue;
            }
            let drifts = r
                .samples
                .drift(t_ns, &mut self.work)
                .is_some_and(|d| oa_math::hypot(v.0 - d.0, v.1 - d.1) < DRIFT_HOLD_MPS);
            if drifts {
                p.mark = PathState::HeldDrift;
                self.counts.held_drift += u64::from(!p.held_counted);
                p.held_counted = true;
            } else {
                p.mark = PathState::Begun;
                self.counts.begun += 1;
                if let Some(o) = self.outcomes.get_mut(m) {
                    o.begun = Some(v);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
