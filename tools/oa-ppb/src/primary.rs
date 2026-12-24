//! `ppb-run primary`: the paths in the primary returns the session's fusion left
//! (`oa_track::primary`, OA-TRK-492), counted on a capture; with `--silence`, how many aircraft
//! would be tracked from their primary returns alone. Shell (B1). The session runs with the
//! capture's ADS-B reports, and nothing is given back to it.

use crate::plane::PlaneMap;
use crate::reader::{read_capture, Capture, Options};
use crate::run::{run_plots_with, site_plots, Engine, RunResult, Tweaks};
use crate::sites::{fit_sites, SiteFit};
use oa_track::fusion::{Untaken, FORENSIC_APPLIED, FORENSIC_INIT};
use oa_track::primary::{PrimaryCounts, PrimaryPaths, PrimaryPlot, PATHS_MAX, PLOTS_MAX};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;
use std::path::Path;

const NS: i64 = 1_000_000_000;
/// A radar whose scan fit is under this has no period to work with, and is left out.
const COHERENCE_MIN: f64 = 0.5;
/// An aircraft is silenced only when this many of its beacon and primary plots were applied.
const SILENCE_PLOTS_MIN: usize = 40;
/// The report codes of `PpbPlot::report` that hold a primary return.
const REINFORCED: u8 = 0;
const RADAR_ONLY: u8 = 1;

/// What one radar's primary returns gave. Plain data (A1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RadarLine {
    pub name: String,
    pub offered: u64,
    pub begun: u64,
    /// Targets shown at once, the mean over the capture: each from its beginning to its last
    /// plot and two turns more.
    pub shown: f64,
    pub held_drift: u64,
    pub shed_paths: u64,
    pub shed_plots: u64,
}

/// The aircraft whose primary returns were offered as if they had no transponder.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Silenced {
    pub aircraft: usize,
    /// Those with a plot in a path that began a target, mostly of silenced plots.
    pub tracked: usize,
    pub plots: u64,
    /// Those of the plots in such a path from its beginning on.
    pub in_track: u64,
    /// From such a path's first plot to its beginning, seconds.
    pub median_delay_s: f64,
}

/// What `measure` found. Plain data (A1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub radars: Vec<RadarLine>,
    /// Radars left out for want of a scan period.
    pub left_out: usize,
    pub hours: f64,
    pub counts: PrimaryCounts,
    pub pool_bytes: usize,
    /// Plots the fusion had no room to hand over.
    pub not_handed_over: u64,
    pub unlike: Unlike,
    pub silenced: Option<Silenced>,
}

/// A plot to offer: the radar (its place among those used), the plot and its place in the capture.
#[derive(Debug, Clone, Copy)]
struct Offered {
    radar: usize,
    plot: PrimaryPlot,
    label: u32,
}

/// What became of one path.
#[derive(Debug, Clone, Default)]
struct Seen {
    radar: usize,
    first_ns: i64,
    last_ns: i64,
    begun_ns: Option<i64>,
    plots: u64,
    /// Silenced plots: all of them, those from the beginning on, and whose.
    own: u64,
    own_in_track: u64,
    keys: BTreeSet<u32>,
}

/// Offers the plots, a radar's second at a time, and follows every path.
fn offer_all(
    layer: &mut PrimaryPaths,
    offered: &[Offered],
    own: &BTreeMap<u32, u32>,
    lines: &mut [RadarLine],
) -> BTreeMap<u64, Seen> {
    let mut seen: BTreeMap<u64, Seen> = BTreeMap::new();
    let mut plots = Vec::new();
    let second = |o: &Offered| (o.plot.t_ns.div_euclid(NS), o.radar);
    for batch in offered.chunk_by(|a, b| second(a) == second(b)) {
        let Some(radar) = batch.first().map(|o| o.radar) else {
            continue;
        };
        plots.clear();
        plots.extend(batch.iter().map(|o| o.plot));
        let before = *layer.counts();
        for (o, out) in batch.iter().zip(layer.offer(radar, &plots)) {
            if out.path == 0 {
                continue;
            }
            let s = seen.entry(out.path).or_insert_with(|| Seen {
                radar,
                first_ns: o.plot.t_ns,
                ..Seen::default()
            });
            s.plots += 1;
            s.last_ns = o.plot.t_ns;
            if out.begun.is_some() {
                s.begun_ns = Some(o.plot.t_ns);
            }
            if let Some(&key) = own.get(&o.label) {
                s.own += 1;
                s.own_in_track += u64::from(s.begun_ns.is_some());
                s.keys.insert(key);
            }
        }
        let after = layer.counts();
        if let Some(l) = lines.get_mut(radar) {
            l.offered += after.offered - before.offered;
            l.begun += after.begun - before.begun;
            l.held_drift += after.held_drift - before.held_drift;
            l.shed_paths += after.shed_paths - before.shed_paths;
            l.shed_plots += after.shed_plots - before.shed_plots;
        }
    }
    seen
}

/// The plots the fusion handed over, of the radars used, in the order a session offers them.
fn handed_over(given: &[Untaken], used: &[usize]) -> Vec<Offered> {
    let place = |u: &Untaken| used.iter().position(|&site| site == usize::from(u.radar));
    let mut v: Vec<Offered> = given
        .iter()
        .filter_map(|u| {
            let plot = PrimaryPlot {
                t_ns: u.t_ns,
                range_m: u.range_m,
                az_deg: u.az_deg,
            };
            let radar = place(u)?;
            Some(Offered {
                radar,
                plot,
                label: u32::MAX,
            })
        })
        .collect();
    v.sort_by_key(|o| {
        let p = o.plot;
        let place = (p.range_m.to_bits(), p.az_deg.to_bits());
        (p.t_ns.div_euclid(NS), o.radar, p.t_ns, place)
    });
    v
}

/// How the plots handed over differ from those the trace shows no track or candidate took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unlike {
    /// Left by the trace and not handed over.
    pub missing: u64,
    /// Of those, plots the trace has no decision on: the fusion never reached them.
    pub undecided: u64,
    /// Handed over and not left by the trace.
    pub extra: u64,
}

fn unlike(trace: &[Offered], given: &[Offered], done: &[u8]) -> Unlike {
    let key = |o: &Offered| {
        let p = o.plot;
        (o.radar, p.t_ns, p.range_m.to_bits(), p.az_deg.to_bits())
    };
    let mut handed: BTreeMap<_, u64> = BTreeMap::new();
    for o in given {
        *handed.entry(key(o)).or_default() += 1;
    }
    let mut u = Unlike::default();
    for o in trace {
        match handed.get_mut(&key(o)).filter(|n| **n > 0) {
            Some(n) => *n -= 1,
            None => {
                u.missing += 1;
                u.undecided += u64::from(done.get(o.label as usize).is_none_or(|&a| a == 0));
            }
        }
    }
    u.extra = handed.values().sum();
    u
}

/// The plots a silenced run offers: the primary-only plots no track took and no candidate used,
/// by the trace, and those of `own` besides, in the order offered.
fn untaken(
    plots: &[Vec<oa_track::radar::RadarPlot>],
    used: &[usize],
    done: &[u8],
    own: &BTreeMap<u32, u32>,
) -> Vec<Offered> {
    let mut v = Vec::new();
    for (radar, &site) in used.iter().enumerate() {
        for p in plots.get(site).into_iter().flatten() {
            let action = done.get(p.label as usize).copied().unwrap_or(0);
            let free = action != FORENSIC_APPLIED && action != FORENSIC_INIT;
            if (p.primary_only && free) || own.contains_key(&p.label) {
                let plot = PrimaryPlot {
                    t_ns: p.time_ns,
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                };
                v.push(Offered {
                    radar,
                    plot,
                    label: p.label,
                });
            }
        }
    }
    v.sort_by_key(|o| (o.plot.t_ns.div_euclid(NS), o.radar, o.plot.t_ns, o.label));
    v
}

/// The plots, by label with their aircraft, of every `every`-th ADS-B aircraft that had enough
/// plots applied: those applied that hold a primary return.
fn silenced_plots(cap: &Capture, res: &RunResult, every: usize) -> BTreeMap<u32, u32> {
    let ads: BTreeSet<u32> = cap.ads.iter().map(|a| a.icao).collect();
    let applied = || {
        let rows = res.trace.iter().filter(|t| t.action == FORENSIC_APPLIED);
        rows.filter_map(|t| Some((t.label, t.key, cap.plots.get(t.label as usize)?.report)))
    };
    let mut joint: BTreeMap<u32, usize> = BTreeMap::new();
    for (_, key, report) in applied() {
        if report == REINFORCED && ads.contains(&key) {
            *joint.entry(key).or_default() += 1;
        }
    }
    let picked: BTreeSet<u32> = joint
        .into_iter()
        .filter(|(_, n)| *n >= SILENCE_PLOTS_MIN)
        .map(|(key, _)| key)
        .step_by(every.max(1))
        .collect();
    applied()
        .filter(|(_, key, report)| picked.contains(key) && *report <= RADAR_ONLY)
        .map(|(label, key, _)| (label, key))
        .collect()
}

fn silenced_of(seen: &BTreeMap<u64, Seen>, own: &BTreeMap<u32, u32>) -> Silenced {
    let aircraft: BTreeSet<u32> = own.values().copied().collect();
    let mut tracked = BTreeSet::new();
    let mut delays = Vec::new();
    let mut in_track = 0;
    for s in seen.values().filter(|s| 2 * s.own >= s.plots) {
        if let Some(begun) = s.begun_ns {
            tracked.extend(s.keys.iter().copied());
            delays.push((begun - s.first_ns) as f64 / NS as f64);
            in_track += s.own_in_track;
        }
    }
    delays.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    Silenced {
        aircraft: aircraft.len(),
        tracked: tracked.len(),
        plots: own.len() as u64,
        in_track,
        median_delay_s: delays.get(delays.len() / 2).copied().unwrap_or(0.0),
    }
}

/// Runs the session's fusion with ADS-B over the capture and offers what it left to the paths.
/// With `silence`, a second pool is also offered the plots of every `silence`-th ADS-B aircraft.
pub fn measure(
    cap: &Capture,
    fits: &[SiteFit],
    silence: Option<usize>,
) -> Result<Report, Box<dyn std::error::Error>> {
    let tweaks = Tweaks {
        trace: true,
        hand_over: true,
        ..Tweaks::default()
    };
    let plots = site_plots(cap, fits, false);
    let how = (true, Engine::Session);
    let res = run_plots_with(cap, fits, (&plots, None), how, &tweaks)?;
    let mut done = vec![0u8; cap.plots.len()];
    for t in &res.trace {
        if let Some(d) = done.get_mut(t.label as usize) {
            *d = t.action;
        }
    }
    let used: Vec<usize> = (0..fits.len())
        .filter(|&i| fits.get(i).is_some_and(|f| f.coherence >= COHERENCE_MIN))
        .collect();
    let used_fits = || used.iter().filter_map(|&i| fits.get(i));
    let periods: Vec<i64> = used_fits().map(|f| f.site.period_ns).collect();
    let mut lines: Vec<RadarLine> = used_fits()
        .map(|f| RadarLine {
            name: f.name.clone(),
            ..RadarLine::default()
        })
        .collect();
    let mut layer = PrimaryPaths::new(&periods, PATHS_MAX, PLOTS_MAX);
    let none = BTreeMap::new();
    let given = handed_over(&res.untaken, &used);
    let unlike = unlike(&untaken(&plots, &used, &done, &none), &given, &done);
    let seen = offer_all(&mut layer, &given, &none, &mut lines);
    let span_s = ((res.last_ns - res.first_ns) as f64 / NS as f64).max(1.0);
    for s in seen.values() {
        if let (Some(begun), Some(l)) = (s.begun_ns, lines.get_mut(s.radar)) {
            let period = periods.get(s.radar).copied().unwrap_or(0);
            l.shown += (s.last_ns - begun + 2 * period) as f64 / NS as f64 / span_s;
        }
    }
    let silenced = silence.map(|every| {
        let own = silenced_plots(cap, &res, every);
        let mut layer = PrimaryPaths::new(&periods, PATHS_MAX, PLOTS_MAX);
        let offered = untaken(&plots, &used, &done, &own);
        let mut scratch = lines.clone();
        let seen = offer_all(&mut layer, &offered, &own, &mut scratch);
        silenced_of(&seen, &own)
    });
    Ok(Report {
        radars: lines,
        not_handed_over: res.untaken_lost,
        unlike,
        left_out: fits.len() - used.len(),
        hours: span_s / 3600.0,
        counts: *layer.counts(),
        pool_bytes: layer.bytes(),
        silenced,
    })
}

/// The report as text: a line a radar and one for all, the pool, and the silenced aircraft.
pub fn render(r: &Report) -> String {
    let mut out = String::from(
        "primary paths\nradar\tplots offered\tbegun an hour\tshown at once\theld as drift\tpaths shed\tplots shed\n",
    );
    let line = |l: &RadarLine| {
        format!(
            "{}\t{}\t{:.0}\t{:.2}\t{}\t{}\t{}\n",
            l.name,
            l.offered,
            l.begun as f64 / r.hours,
            l.shown,
            l.held_drift,
            l.shed_paths,
            l.shed_plots
        )
    };
    let mut all = RadarLine {
        name: "all".to_owned(),
        ..RadarLine::default()
    };
    for l in &r.radars {
        out.push_str(&line(l));
        all.offered += l.offered;
        all.begun += l.begun;
        all.shown += l.shown;
        all.held_drift += l.held_drift;
        all.shed_paths += l.shed_paths;
        all.shed_plots += l.shed_plots;
    }
    out.push_str(&line(&all));
    let c = &r.counts;
    out.push_str(&format!(
        "radars left out, no scan period\t{}\nplots joined, started\t{}\t{}\nplot and path pairs looked at\t{}\ta second\t{:.0}\nmost paths at once\t{}\npool bytes, {PATHS_MAX} paths\t{}\n",
        r.left_out,
        c.joined,
        c.started,
        c.pairs,
        c.pairs as f64 / (r.hours * 3600.0),
        c.paths_peak,
        r.pool_bytes
    ));
    let u = r.unlike;
    out.push_str(&format!(
        "left by the trace, not handed over\t{}\tnever decided by the fusion\t{}\nhanded over, not left by the trace\t{}\n",
        u.missing, u.undecided, u.extra
    ));
    if r.not_handed_over > 0 {
        out.push_str(&format!("plots not handed over\t{}\n", r.not_handed_over));
    }
    if let Some(s) = &r.silenced {
        out.push_str(&format!(
            "silenced aircraft\t{}\twith a track\t{}\nsilenced plots\t{}\tin a track\t{:.0} %\nmedian delay to a track, s\t{:.0}\n",
            s.aircraft,
            s.tracked,
            s.plots,
            100.0 * s.in_track as f64 / s.plots.max(1) as f64,
            s.median_delay_s
        ));
    }
    out
}

/// `ppb-run primary FILE --ads NAME[,NAME] [--silence N]`: the report as text.
pub fn command(path: &str, args: &[String]) -> Result<String, Box<dyn std::error::Error>> {
    let mut opts = Options::default();
    let mut silence = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ads" => {
                let v = it.next().ok_or("--ads needs names")?;
                opts.ads_sensors = v.split(',').map(str::to_owned).collect();
            }
            "--silence" => {
                let n = it.next().and_then(|v| v.parse::<usize>().ok());
                silence = Some(n.filter(|n| *n > 0).ok_or("--silence needs a count")?);
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let file = oa_sealed::open(Path::new(path))?;
    let cap = read_capture(&mut BufReader::with_capacity(1 << 20, file), &opts)?;
    let map = PlaneMap::fit(cap.header.ref_lat_deg, cap.header.ref_lon_deg, &cap.plane)
        .ok_or("plane map fit failed")?;
    Ok(render(&measure(&cap, &fit_sites(&cap, &map), silence)?))
}
