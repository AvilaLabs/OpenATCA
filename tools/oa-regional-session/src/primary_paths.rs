//! Paths in the primary returns the radar fusion left (OA-TRK-492), in a session run with
//! `--primary-paths`. Nothing here is drawn and no alert net reads it.

mod bytes;

use std::collections::VecDeque;
use std::path::Path;

use oa_track::fusion::Untaken;
use oa_track::primary::{
    pool_bytes, PathState, PrimaryCounts, PrimaryPaths, PrimaryPlot, PATHS_MAX, PLOTS_MAX,
};
use oa_track::radar::RadarSite;

use crate::runtime::RegionalRuntime;

/// Limit: targets begun that are kept to be read, the newest; [`PrimaryCounts::begun`] counts all.
pub const BEGUN_KEPT: usize = 1024;
const SECOND_NS: i64 = 1_000_000_000;

/// A target begun: its path, the radar, the plot that began it and the velocity east and north.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BegunTarget {
    pub path: u64,
    pub radar: u16,
    pub t_ns: i64,
    pub vel_mps: (f64, f64),
}

/// The pool of paths of a session's radars and what it takes a step. A7.2: cold, one a session.
#[derive(Debug)]
pub struct Targets {
    paths: PrimaryPaths,
    radars: usize,
    /// The plots of one radar and second, as one call takes them.
    group: Vec<PrimaryPlot>,
    begun: VecDeque<BegunTarget>,
    /// Plots of one radar and second beyond [`PLOTS_MAX`].
    over: u64,
}

impl Targets {
    pub fn new(sites: &[RadarSite]) -> Self {
        let periods: Vec<i64> = sites.iter().map(|s| s.period_ns).collect();
        Self {
            paths: PrimaryPaths::new(&periods, PATHS_MAX, PLOTS_MAX),
            radars: periods.len(),
            group: Vec::with_capacity(PLOTS_MAX),
            begun: VecDeque::with_capacity(BEGUN_KEPT),
            over: 0,
        }
    }

    /// Offers the plots the fusion handed over this step, a radar and a second of its own a call,
    /// in time order. Sorts them where they lie.
    pub fn step(&mut self, plots: &mut [Untaken]) {
        let second = |p: &Untaken| p.t_ns.div_euclid(SECOND_NS);
        plots.sort_unstable_by_key(|p| {
            let place = (p.range_m.to_bits(), p.az_deg.to_bits());
            (second(p), p.radar, p.t_ns, place)
        });
        for run in plots.chunk_by(|a, b| a.radar == b.radar && second(a) == second(b)) {
            let Some(radar) = run.first().map(|p| p.radar) else {
                continue;
            };
            self.group.clear();
            self.group
                .extend(run.iter().take(PLOTS_MAX).map(|p| PrimaryPlot {
                    t_ns: p.t_ns,
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                }));
            self.over += (run.len() - self.group.len()) as u64;
            let outcomes = self.paths.offer(usize::from(radar), &self.group);
            for (outcome, plot) in outcomes.iter().zip(&self.group) {
                let Some(vel_mps) = outcome.begun else {
                    continue;
                };
                if self.begun.len() == BEGUN_KEPT {
                    self.begun.pop_front();
                }
                self.begun.push_back(BegunTarget {
                    path: outcome.path,
                    radar,
                    t_ns: plot.t_ns,
                    vel_mps,
                });
            }
        }
    }

    /// The targets begun, oldest first, the newest [`BEGUN_KEPT`].
    pub fn begun(&self) -> impl Iterator<Item = &BegunTarget> {
        self.begun.iter()
    }

    /// The pool's counts, the plots over one call's limit added to those shed.
    pub fn counts(&self) -> PrimaryCounts {
        let mut counts = *self.paths.counts();
        counts.offered += self.over;
        counts.shed_plots += self.over;
        counts
    }

    /// Paths held back as drift and still standing.
    pub fn held_now(&self) -> usize {
        let held = |radar| {
            let paths = self.paths.paths(radar);
            paths.filter(|p| p.state == PathState::HeldDrift).count()
        };
        (0..self.radars).map(held).sum()
    }

    /// Bytes reserved, all of them at the start.
    pub fn bytes(&self) -> usize {
        pool_bytes(self.radars, PATHS_MAX, PLOTS_MAX)
            + self.group.capacity() * std::mem::size_of::<PrimaryPlot>()
            + self.begun.capacity() * std::mem::size_of::<BegunTarget>()
    }

    /// Commits the pages of what is reserved by capacity alone.
    pub fn prefault(&mut self) {
        self.paths.prefault();
    }

    /// The report of a run, one figure a line and `lost` the returns over one of the fusion's two limits.
    fn report(&self, lost: u64) -> String {
        let c = self.counts();
        let figures = [
            ("offered", c.offered),
            ("joined", c.joined),
            ("started", c.started),
            ("shed_plots", c.shed_plots),
            ("ended", c.ended),
            ("shed_paths", c.shed_paths),
            ("begun", c.begun),
            ("held_drift", c.held_drift),
            ("pairs", c.pairs),
            ("paths_peak", c.paths_peak),
            ("held_drift_now", self.held_now() as u64),
            ("over_a_limit", lost),
        ];
        let mut report = String::from("OA_REGIONAL_PRIMARY_PATHS\t1\n");
        for (name, value) in figures {
            report.push_str(&format!("{name}\t{value}\n"));
        }
        report
    }

    /// The console's line.
    fn line(&self, lost: u64) -> String {
        let c = self.counts();
        format!(
            "primary paths (not shown): begun={} held-as-drift={} offered={} shed-plots={} shed-paths={} peak-paths={} over-a-limit={lost}",
            c.begun,
            self.held_now(),
            c.offered,
            c.shed_plots,
            c.shed_paths,
            c.paths_peak,
        )
    }
}

/// At the end of a run with `--primary-paths`: writes `primary-paths.tsv`, names it in the
/// manifest and says the console's line. Nothing without the option.
pub(crate) fn write_report(
    runtime: &RegionalRuntime,
    output: &Path,
    manifest: &mut String,
) -> Result<(), String> {
    let Some((targets, lost)) = crate::runtime::regional_primary_targets(runtime) else {
        return Ok(());
    };
    let report = targets.report(lost);
    crate::cli::write_new(&output.join("primary-paths.tsv"), report.as_bytes())?;
    manifest.push_str(&format!(
        "primary_paths\tprimary-paths.tsv\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(report.as_bytes()))
    ));
    eprintln!("{}", targets.line(lost));
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn sites(count: usize) -> Vec<RadarSite> {
        let site = RadarSite {
            lat_deg: 40.5,
            lon_deg: -87.8,
            height_m: 30.0,
            sigma_range_m: 70.0,
            sigma_az_deg: 0.16,
            range_quantum_m: 0.0,
            alt_quantum_ft: 100,
            period_ns: 5 * SECOND_NS,
            epoch_ns: 0,
            sensor: 0,
        };
        vec![site; count]
    }

    /// Scan `k` of an aircraft 30 km north of radar `radar`, flying east at 100 m/s.
    fn seen(radar: u16, k: i64) -> Untaken {
        let (x, y) = (-10_000.0 + 500.0 * k as f64, 30_000.0_f64);
        Untaken {
            radar,
            t_ns: k * 5 * SECOND_NS + SECOND_NS,
            range_m: x.hypot(y),
            az_deg: x.atan2(y).to_degrees().rem_euclid(360.0),
        }
    }

    fn fly(targets: &mut Targets, scans: std::ops::Range<i64>) {
        for k in scans {
            targets.step(&mut [seen(0, k)]);
        }
    }

    // A plot that comes late, a candidate's given back among them, ends and breaks no path that
    // stood: it starts one of its own, which the next plots end.
    // REQ: OA-TRK-492
    #[test]
    fn a_late_plot_neither_ends_nor_breaks_a_path() {
        let mut clean = Targets::new(&sites(1));
        fly(&mut clean, 0..12);
        let begun: Vec<_> = clean.begun().copied().collect();
        assert_eq!(begun.len(), 1, "{:?}", clean.counts());
        let mut with = Targets::new(&sites(1));
        fly(&mut with, 0..6);
        let mut late = seen(0, 1);
        late.range_m += 20_000.0;
        with.step(&mut [late]);
        fly(&mut with, 6..12);
        let got: Vec<_> = with.begun().copied().collect();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].t_ns, got[0].vel_mps),
            (begun[0].t_ns, begun[0].vel_mps)
        );
        assert_eq!(with.counts().ended, 1);
        assert_eq!(with.counts().started, clean.counts().started + 1);
    }

    // More plots of a radar's second than a call takes, and more paths than the pool holds, are
    // counted, and the next step goes on.
    // REQ: OA-TRK-492
    #[test]
    fn a_call_or_a_pool_that_is_full_counts_what_it_cannot_hold_and_goes_on() {
        const RADARS: usize = 50;
        let mut targets = Targets::new(&sites(RADARS));
        let mut plots = Vec::new();
        for radar in 0..RADARS as u16 {
            for i in 0..PLOTS_MAX + 1 {
                let mut p = seen(radar, 0);
                p.range_m = 5_000.0 + 40.0 * i as f64;
                plots.push(p);
            }
        }
        targets.step(&mut plots);
        let counts = targets.counts();
        assert_eq!(counts.offered, plots.len() as u64);
        assert_eq!(counts.shed_plots, RADARS as u64);
        assert_eq!(counts.paths_peak, PATHS_MAX as u64);
        assert_eq!(counts.shed_paths, (RADARS * PLOTS_MAX - PATHS_MAX) as u64);
        fly(&mut targets, 8..20);
        assert_eq!(targets.counts().begun, 1);
    }
}
