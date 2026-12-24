//! The radars-split flag (OA-TRK-431) and the switch that frees the later radar's plots on a flagged
//! track, on synthetic aircraft seen by two radars: one aircraft with radar bias, a turn or a climb;
//! two real aircraft that cross; and two close aircraft each seen by only one radar (the stated
//! limit of OA-TRK-323). Synthetic only. The detector reads no Mode 3/A code, so no case here sets
//! one. A run alone teaches no pair of radars its calibration (OA-TRK-477), so a cell is flown
//! untaught, judged on the prior, and taught ([`taught_cals`]). The report is `#[ignore]`d for its size: run it in release mode with
//! `cargo test --release -p oa-track --test radar_split -- --ignored --nocapture`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::{project, unproject};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_plots_for_sensor, fusion_set_radar_split,
    fusion_set_split_cals, fusion_split_cal, fusion_split_cals, fusion_split_stat,
    fusion_split_stats, fusion_tracker, Fusion, SplitStats,
};
use oa_track::radar::RadarPlot;
use oa_track::radar_split::SplitCals;
use oa_track::{output_clear, tracker_live, tracker_predict, O_RADARS_SPLIT};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// How the aircraft fly.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// One aircraft, flying straight, seen by both radars.
    Single,
    /// One aircraft turning 90 degrees at 1.5 degrees a second from 100 s, seen by both radars.
    Turn,
    /// The same turn at 3 degrees a second.
    Turn3,
    /// One aircraft climbing 8,000 ft over the run, seen by both radars.
    Climb,
    /// Two aircraft on crossing courses (the second flies north-east and meets the first at 150 s),
    /// both seen by both radars.
    Crossing,
    /// Two aircraft `sep_m` apart, the first seen only by the first radar and the second, starting
    /// one scan later, only by the second.
    Pair,
    /// Two aircraft each seen by one radar, 10 NM apart with a track each, closing to `sep_m` by
    /// 120 s, flying parallel to 270 s, then separating to 10 NM by 390 s (420 s run).
    Converge,
    /// The first aircraft of `Converge` alone, seen by the first radar only (a control).
    Lone,
}

/// What the detector is asked to do.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    Flag,
    Free,
}

#[derive(Clone, Copy)]
struct Cell {
    kind: Kind,
    /// The radars: (7, 8) are about 226 NM from the aircraft's line, (8, 9) about 40 NM.
    pair: (usize, usize),
    sep_m: f64,
    /// Radar bias scale: 0 none, 1 range 50 m and azimuth 0.05 degrees, 2 twice that. Each radar
    /// draws its own sign and size up to the limit.
    bias: f64,
}

/// Thresholds the report counts the statistic against.
const TS: [f64; 5] = [13.8, 18.4, 30.0, 50.0, 100.0];

/// What a flag sat on, by the plots the tracker applied in the 36 s before it: one track holding
/// both aircraft's plots (merged), an aircraft with no track holding its plots (untracked), each
/// aircraft held by a track of its own (own tracks), or neither clearly (unclear).
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum FlagClass {
    #[default]
    None,
    Merged,
    Untracked,
    OwnTracks,
    Unclear,
}

#[derive(Default, Clone)]
struct Outcome {
    /// Live tracks at the end.
    live: usize,
    /// Aircraft flown.
    aircraft: usize,
    /// First row second after the second aircraft's start with the flag, relative to its start.
    flag_after_s: Option<i64>,
    /// The second the flag first went up, and the second from which the run has had fewer live
    /// tracks than aircraft up to its end (an aircraft hidden), if it has.
    flag_sec: Option<i64>,
    hidden_since: Option<i64>,
    /// An aircraft had no track holding its plots for 3 or more scans at some time (0 none, 1 yes).
    transient_hidden: bool,
    /// What the flag sat on, for a run that flagged: see [`FlagClass`].
    flag_class: FlagClass,
    /// The key the flag first went up on, and the plots of the other aircraft the tracker did not apply
    /// on it in the 36 s before and applied on any other key.
    flag_key: Option<u32>,
    flag_unapplied: usize,
    flag_elsewhere: usize,
    /// First second the statistic of any track was above each threshold, relative to the start.
    stat_after_s: [Option<i64>; 5],
    /// Track-scans (live tracks at each second from 40 s) and those with the flag up.
    track_scans: u64,
    /// Output rows and those with the flag up.
    total_rows: usize,
    flagged_rows: usize,
    /// Track-scans whose statistic is above each threshold.
    above: [u64; 5],
    /// Keys fed by plots of more than one aircraft, plots on a key that are not its commonest
    /// aircraft's, and changes of aircraft within a key's plots in time order.
    mixed_keys: usize,
    wrong_plots: usize,
    switches: usize,
    freed_plots: u64,
    /// The detector's counters at the end, with the rejected-plot figures.
    stats: SplitStats,
    trace: String,
    /// Lone and Converge only: seconds from [`COVER_FROM_S`] with fewer than two live tracks each within 1 NM of its own
    /// aircraft, and runs that did not have both at 60 s.
    uncovered_s: i64,
    not_both_at_60: bool,
    /// Keys whose commonest aircraft in 200 to 270 s differs from that in 340 to 420 s.
    swapped_keys: usize,
    /// The rows with the flag bit removed, for byte comparison.
    rows: Vec<(i64, u32, i32, i32, u16)>,
    /// The rows with the flag up: time, key, latitude and longitude (1e-7 degrees).
    flag_rows: Vec<(i64, u32, i32, i32)>,
    /// Flagged rows by [`RowClass`], and the length in seconds of each stretch of one class on a key.
    class_rows: [usize; 4],
    class_stretches: [Vec<i64>; 4],
}

/// What a flagged output row was, at its second, in a two-aircraft run: an aircraft hidden (its
/// last 3 plots, from its fifth, applied by no track), the other aircraft with a track of its own
/// within 1 NM of the flagged track though none hidden, or neither. A flagged track that holds at
/// least 2 applied plots of each aircraft in the 36 s before (merged) is counted apart: two
/// aircraft are on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowClass {
    Hidden = 0,
    Merged = 1,
    OwnTrackNear = 2,
    Rest = 3,
}

/// An aircraft's east-north position and altitude (ft) at `t_s` seconds.
fn truth(w: &World, c: &Cell, label: u32, t_s: f64) -> (f64, f64, i32) {
    let x0 = (w.xy[c.pair.0].0 + w.xy[c.pair.1].0) / 2.0;
    let y0 = w.xy[c.pair.0].1 + 40_000.0;
    let v = 120.0;
    let north = if label == 1 && c.kind == Kind::Pair {
        c.sep_m
    } else if label == 1 && c.kind == Kind::Converge {
        let far = 10.0 * 1852.0;
        if t_s <= 120.0 {
            far + (c.sep_m - far) * t_s / 120.0
        } else if t_s <= 270.0 {
            c.sep_m
        } else {
            (c.sep_m + (far - c.sep_m) * (t_s - 270.0) / 120.0).min(far)
        }
    } else {
        0.0
    };
    match (c.kind, label) {
        (Kind::Turn | Kind::Turn3, _) => {
            let deg = if c.kind == Kind::Turn { 1.5 } else { 3.0 };
            let (t0, rate) = (100.0, f64::to_radians(deg));
            let t1 = t0 + 90.0 / deg;
            let r = v / rate;
            if t_s <= t0 {
                (x0 + v * t_s, y0, 20_000)
            } else if t_s <= t1 {
                let a = rate * (t_s - t0);
                (x0 + v * t0 + r * a.sin(), y0 + r * (1.0 - a.cos()), 20_000)
            } else {
                (x0 + v * t0 + r, y0 + r + v * (t_s - t1), 20_000)
            }
        }
        (Kind::Climb, _) => (x0 + v * t_s, y0, 20_000 + (t_s * 27.0) as i32),
        (Kind::Crossing, 1) => {
            // Meets the first aircraft's position at 150 s, flying at 45 degrees to it.
            let s = v * (t_s - 150.0);
            (x0 + v * 150.0 + s * 0.707, y0 + s * 0.707, 20_000)
        }
        _ => (x0 + v * t_s, y0 + north, 20_000),
    }
}

/// The radar's plots of aircraft `label`, every 12 s from 10 s plus `offset_ns`, `delay` scans
/// later for a delayed aircraft, to 300 s, with the world's noise and the radar's bias.
fn plots_of(
    w: &World,
    c: &Cell,
    site: usize,
    label: u32,
    (offset_ns, delay): (i64, i64),
    bias: (f64, f64),
    rng: &mut Rng,
) -> Vec<RadarPlot> {
    let g = oa_track::radar::radar_geom(&w.sites[site]);
    (delay..if matches!(c.kind, Kind::Converge | Kind::Lone) {
        34
    } else {
        24
    })
        .map(|k| {
            let t_ns = (10 + 12 * k) * NS + offset_ns + i64::from(label) * 10_000_000;
            let (x, y, alt) = truth(w, c, label, t_ns as f64 / 1e9);
            let (lat, lon) = unproject(&w.frame, x, y).unwrap();
            let h = f64::from(alt) * oa_track::radar::FT_M;
            let (rho, az) = oa_track::radar::polar_of(&g, lat, lon, h);
            RadarPlot {
                time_ns: t_ns,
                range_m: rho + SIGMA_RANGE_M * rng.normal() + bias.0,
                az_deg: (az + SIGMA_AZ_DEG * rng.normal() + bias.1).rem_euclid(360.0),
                alt_ft: alt,
                addr: oa_track::NO_ADDR,
                label,
                mode_a: oa_track::radar::NONE_CODE,
                primary_only: false,
            }
        })
        .collect()
}

/// Counts the live tracks of second `sec` whose statistic is over each threshold.
fn note_stats(o: &mut Outcome, f: &Fusion, sec: i64, start_s: i64) {
    for (k, _) in tracker_live(fusion_tracker(f)) {
        o.track_scans += 1;
        let s = fusion_split_stat(f, k).unwrap_or(0.0);
        for (i, t) in TS.iter().enumerate() {
            if s > *t {
                o.above[i] += 1;
                if o.stat_after_s[i].is_none() && sec >= start_s {
                    o.stat_after_s[i] = Some(sec - start_s);
                }
            }
        }
    }
}

/// The plots of each aircraft the tracker applied to each key in the 36 s up to `t_ns`.
fn applied_in_36s(a: &oa_track::fusion::AssignLog, t_ns: i64) -> [BTreeMap<u32, usize>; 2] {
    let mut held: [BTreeMap<u32, usize>; 2] = [BTreeMap::new(), BTreeMap::new()];
    for i in 0..a.key.len() {
        let applied = a.how[i] & oa_track::fusion::HOW_UNAPPLIED == 0;
        if applied && a.t_ns[i] <= t_ns && a.t_ns[i] > t_ns - 36 * NS {
            *held[(a.label[i] as usize).min(1)]
                .entry(a.key[i])
                .or_default() += 1;
        }
    }
    held
}

/// Sets the transient-hiding flag and the class of the first flag of a two-aircraft run from the
/// assignment log. An aircraft's plot is held by a track of its own when the tracker applied it to a
/// key that took at most 1 plot of the other aircraft in the 36 s up to it; an aircraft is hidden
/// transiently when 3 or more of its plots in a row, from its fifth scan, are not held so.
fn note_holding(o: &mut Outcome, a: &oa_track::fusion::AssignLog) {
    for label in 0..2 {
        let mut plots: Vec<(i64, bool)> = Vec::new();
        for i in 0..a.key.len() {
            if (a.label[i] as usize).min(1) != label {
                continue;
            }
            let own = a.how[i] & oa_track::fusion::HOW_UNAPPLIED == 0 && {
                let other = applied_in_36s(a, a.t_ns[i])[1 - label]
                    .get(&a.key[i])
                    .copied()
                    .unwrap_or(0);
                other <= 1
            };
            plots.push((a.t_ns[i], own));
        }
        plots.sort_unstable_by_key(|p| p.0);
        let mut run = 0;
        for (_, own) in plots.iter().skip(4) {
            run = if *own { 0 } else { run + 1 };
            o.transient_hidden |= run >= 3;
        }
    }
    if let (Some(fs), Some(key)) = (o.flag_sec, o.flag_key) {
        // The plots of the aircraft that is not the flagged key's commonest in the 36 s before.
        let counts = |applied: bool, on_key: bool| {
            let mut n = [0usize; 2];
            for i in 0..a.key.len() {
                let ok = (a.how[i] & oa_track::fusion::HOW_UNAPPLIED == 0) == applied;
                if ok
                    && (a.key[i] == key) == on_key
                    && a.t_ns[i] <= fs * NS
                    && a.t_ns[i] > (fs - 36) * NS
                {
                    n[(a.label[i] as usize).min(1)] += 1;
                }
            }
            n
        };
        let on = counts(true, true);
        let other = usize::from(on[1] < on[0]);
        o.flag_unapplied = counts(false, true)[other];
        o.flag_elsewhere = counts(true, false)[other];
    }
    if let Some(fs) = o.flag_sec {
        let held = applied_in_36s(a, fs * NS);
        let strong = |l: usize| {
            held[l]
                .iter()
                .filter(|(_, n)| **n >= 2)
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
        };
        let (s0, s1) = (strong(0), strong(1));
        let weak = |l: usize| held[l].values().copied().max().unwrap_or(0) == 1;
        o.flag_class = if !s0.is_empty() && !s1.is_empty() {
            if s0.iter().any(|k| s1.contains(k)) {
                FlagClass::Merged
            } else {
                FlagClass::OwnTracks
            }
        } else if weak(0) || weak(1) {
            FlagClass::Unclear
        } else {
            FlagClass::Untracked
        };
    }
}

/// Keeps the output rows of second `sec` in `o`, counting those with the flag up.
fn note_rows(o: &mut Outcome, out: &oa_track::TrackOutput, sec: i64, start_s: i64) {
    for i in 0..out.addr.len() {
        let flags = out.flags[i];
        o.total_rows += 1;
        o.flagged_rows += usize::from(flags & O_RADARS_SPLIT != 0);
        if flags & O_RADARS_SPLIT != 0 {
            o.flag_rows
                .push((out.t_ns[i], out.addr[i], out.lat_e7[i], out.lon_e7[i]));
            if o.flag_after_s.is_none() {
                o.flag_after_s = Some(sec - start_s);
                o.flag_sec = Some(sec);
                o.flag_key = Some(out.addr[i]);
            }
        }
        o.rows.push((
            out.t_ns[i],
            out.addr[i],
            out.lat_e7[i],
            out.lon_e7[i],
            flags & !O_RADARS_SPLIT,
        ));
    }
}

/// Whether an aircraft is hidden at `t_ns`: its last 3 plots up to then, from its fifth, were
/// applied by no track. `times` are its plot times, `applied` the (label, time) of applied plots.
fn hidden_at(
    times: &[Vec<i64>; 2],
    applied: &std::collections::BTreeSet<(usize, i64)>,
    t_ns: i64,
) -> bool {
    (0..2).any(|l| {
        let past: Vec<i64> = times[l].iter().copied().filter(|t| *t <= t_ns).collect();
        past.len() >= 5
            && past[past.len() - 3..]
                .iter()
                .all(|t| !applied.contains(&(l, *t)))
    })
}

/// A time and a position (latitude and longitude in 1e-7 degrees).
type TimedPos = (i64, (i32, i32));

/// Metres between two positions given in 1e-7 degrees.
fn apart_m(a: (i32, i32), b: (i32, i32)) -> f64 {
    let dn = f64::from(a.0 - b.0) * 1e-7 * 111_195.0;
    let de = f64::from(a.1 - b.1) * 1e-7 * 111_195.0 * (f64::from(a.0) * 1e-7).to_radians().cos();
    dn.hypot(de)
}

/// Classes every flagged row of a two-aircraft run by [`RowClass`], and measures the stretches
/// (runs of rows of one class on one key, not more than 14 s apart).
fn note_row_classes(o: &mut Outcome, plots: &[Vec<RadarPlot>], a: &oa_track::fusion::AssignLog) {
    let mut times: [Vec<i64>; 2] = [Vec::new(), Vec::new()];
    for p in plots.iter().flatten() {
        times[(p.label as usize).min(1)].push(p.time_ns);
    }
    let applied: std::collections::BTreeSet<(usize, i64, u32)> = (0..a.key.len())
        .filter(|&i| a.how[i] & oa_track::fusion::HOW_UNAPPLIED == 0)
        .map(|i| ((a.label[i] as usize).min(1), a.t_ns[i], a.key[i]))
        .collect();
    let any: std::collections::BTreeSet<(usize, i64)> =
        applied.iter().map(|(l, t, _)| (*l, *t)).collect();
    let mut by_key: BTreeMap<u32, Vec<TimedPos>> = BTreeMap::new();
    for &(t, k, lat, lon, _) in &o.rows {
        by_key.entry(k).or_default().push((t, (lat, lon)));
    }
    let mut rows = o.flag_rows.clone();
    rows.sort_unstable_by_key(|r| (r.1, r.0));
    let mut stretch: Option<(u32, usize, i64, i64)> = None;
    for (t, key, lat, lon) in rows {
        let class = if hidden_at(&times, &any, t) {
            RowClass::Hidden
        } else if (0..2).all(|l| {
            applied
                .iter()
                .filter(|(al, at, ak)| *al == l && *ak == key && *at <= t && *at > t - 36 * NS)
                .count()
                >= 2
        }) {
            RowClass::Merged
        } else if by_key.iter().any(|(k, v)| {
            *k != key
                && v.iter()
                    .rev()
                    .find(|(rt, _)| *rt <= t)
                    .is_some_and(|(rt, pos)| t - rt <= 24 * NS && apart_m((lat, lon), *pos) <= NM)
        }) {
            RowClass::OwnTrackNear
        } else {
            RowClass::Rest
        } as usize;
        o.class_rows[class] += 1;
        match stretch {
            Some((k, c, from, last)) if k == key && c == class && t - last <= 14 * NS => {
                stretch = Some((k, c, from, t));
            }
            _ => {
                if let Some((_, c, from, last)) = stretch {
                    o.class_stretches[c].push((last - from) / NS + 1);
                }
                stretch = Some((key, class, t, t));
            }
        }
    }
    if let Some((_, c, from, last)) = stretch {
        o.class_stretches[c].push((last - from) / NS + 1);
    }
}

/// The assignment log from 72 s before to 24 s after the first flag, a line a plot: time,
/// aircraft, radar, key and whether the tracker applied it.
fn window_log(o: &Outcome, a: &oa_track::fusion::AssignLog) -> String {
    let Some(fs) = o.flag_sec else {
        return String::new();
    };
    let mut lines: Vec<(i64, String)> = (0..a.key.len())
        .filter(|&i| (fs - 72) * NS <= a.t_ns[i] && a.t_ns[i] <= (fs + 24) * NS)
        .map(|i| {
            let how = if a.how[i] & oa_track::fusion::HOW_UNAPPLIED != 0 {
                "unapplied"
            } else {
                "applied"
            };
            (
                a.t_ns[i],
                format!(
                    "  t {:.1} aircraft {} radar {} key {} {how}",
                    a.t_ns[i] as f64 / 1e9,
                    a.label[i],
                    a.radar[i],
                    a.key[i]
                ),
            )
        })
        .collect();
    lines.sort();
    lines.into_iter().map(|l| l.1 + "\n").collect()
}

/// Keeps in `o` the second from which an aircraft has stayed hidden, given whether one is now.
fn note_hidden(o: &mut Outcome, hidden: bool, sec: i64) {
    o.hidden_since = match (hidden, o.hidden_since) {
        (true, None) => Some(sec),
        (true, kept) => kept,
        (false, _) => None,
    };
}

/// One 300 s run of the cell with this seed.
fn run(c: Cell, seed: u64, mode: Mode) -> Outcome {
    run_with(c, seed, mode, false, false)
}

/// The calibrations a fusion learns from 24 lone aircraft, 5 km apart to the north of the cells'
/// line, that both radars of `pair` see without bias for 48 scans: what a taught cell is judged
/// on. Made once for each pair of radars.
fn taught_cals(w: &World, pair: (usize, usize)) -> SplitCals {
    static HELD: Mutex<Vec<((usize, usize), SplitCals)>> = Mutex::new(Vec::new());
    let mut held = HELD.lock().unwrap();
    if let Some((_, cals)) = held.iter().find(|(p, _)| *p == pair) {
        return cals.clone();
    }
    let mut rng = Rng::from_seed(7_000_000 + pair.0 as u64);
    let x0 = (w.xy[pair.0].0 + w.xy[pair.1].0) / 2.0;
    let y0 = w.xy[pair.0].1 + 40_000.0;
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (&site, off) in [pair.0, pair.1].iter().zip([0i64, NS / 10]) {
        for j in 0..24u32 {
            for k in 0..48i64 {
                let t_ns = (10 + 12 * k) * NS + off + i64::from(j) * 10_000_000;
                let x = x0 + 120.0 * t_ns as f64 / 1e9;
                let at = (x, y0 + 5_000.0 * f64::from(j + 1), 20_000);
                plots[site].push(plot_of(w, site, (t_ns, j), at, (0.0, 0.0), &mut rng));
            }
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let mut f = network_fusion(&w.sites, false, 4096);
    fusion_set_radar_split(&mut f, true, false);
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    for sec in 1..=600i64 {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > next[si] {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[next[si]..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        output_clear(&mut out);
    }
    assert!(
        fusion_split_cal(&f, pair.0, pair.1).is_some_and(|c| c.in_use()),
        "the pair {pair:?} has no calibration in use"
    );
    let cals = fusion_split_cals(&f).clone();
    held.push((pair, cals.clone()));
    cals
}

/// [`run`], optionally keeping a per-second trace of a Converge run, and optionally with the
/// cell's pair of radars taught first ([`taught_cals`]; for a cell without bias).
fn run_with(c: Cell, seed: u64, mode: Mode, trace: bool, taught: bool) -> Outcome {
    let w = world(16, 8);
    let mut rng = Rng::from_seed(seed);
    let radars = [c.pair.0, c.pair.1];
    let bias: Vec<(f64, f64)> = radars
        .iter()
        .map(|_| {
            (
                c.bias * 50.0 * (2.0 * rng.unit() - 1.0),
                c.bias * 0.05 * (2.0 * rng.unit() - 1.0),
            )
        })
        .collect();
    let labels: &[u32] = match c.kind {
        Kind::Single | Kind::Turn | Kind::Turn3 | Kind::Climb | Kind::Lone => &[0],
        _ => &[0, 1],
    };
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        for &label in labels {
            if matches!(c.kind, Kind::Pair | Kind::Converge | Kind::Lone) && label as usize != i {
                continue;
            }
            let delay = i64::from(label == 1 && c.kind == Kind::Pair);
            plots[site].extend(plots_of(
                &w,
                &c,
                site,
                label,
                (off, delay),
                bias[i],
                &mut rng,
            ));
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let start_s = if c.kind == Kind::Pair { 10 + 12 } else { 0 };
    let run_s = if matches!(c.kind, Kind::Converge | Kind::Lone) {
        420
    } else {
        300
    };
    let mut f = network_fusion(&w.sites, true, 4096);
    match mode {
        Mode::Off => fusion_set_radar_split(&mut f, false, false),
        Mode::Flag => fusion_set_radar_split(&mut f, true, false),
        Mode::Free => fusion_set_radar_split(&mut f, true, true),
    }
    if taught {
        // After the mode is set, which starts the calibrations again.
        fusion_set_split_cals(&mut f, &taught_cals(&w, c.pair));
    }
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut o = Outcome {
        aircraft: labels.len(),
        ..Outcome::default()
    };
    for sec in 1..=run_s {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > next[si] {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[next[si]..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        note_rows(&mut o, &out, sec, start_s);
        output_clear(&mut out);
        if matches!(c.kind, Kind::Converge | Kind::Lone) && sec >= 60 {
            if trace {
                o.trace += &format!("{sec}:");
            }
            let ok = covered(&w, &c, &f, sec, &mut o.trace, trace);
            if sec == 60 {
                o.not_both_at_60 = !ok;
            } else if sec >= COVER_FROM_S {
                o.uncovered_s += i64::from(!ok);
            }
        }
        if sec >= start_s {
            note_hidden(
                &mut o,
                tracker_live(fusion_tracker(&f)).len() < labels.len(),
                sec,
            );
        }
        if sec >= 40 {
            note_stats(&mut o, &f, sec, start_s);
        }
    }
    if labels.len() == 2 {
        note_holding(&mut o, fusion_assign_log(&f));
        note_row_classes(&mut o, &plots, fusion_assign_log(&f));
        if trace {
            o.trace = window_log(&o, fusion_assign_log(&f));
        }
    }
    o.live = tracker_live(fusion_tracker(&f)).len();
    o.stats = fusion_split_stats(&f);
    o.freed_plots = o.stats.freed_plots;
    let a = fusion_assign_log(&f);
    let mut by_key: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..a.key.len() {
        by_key
            .entry(a.key[i])
            .or_default()
            .push((a.t_ns[i], a.label[i]));
    }
    for v in by_key.values_mut() {
        v.sort_unstable();
        let mut count: BTreeMap<u32, usize> = BTreeMap::new();
        for (_, l) in v.iter() {
            *count.entry(*l).or_default() += 1;
        }
        o.mixed_keys += usize::from(count.len() > 1);
        let top = count.values().copied().max().unwrap_or(0);
        o.wrong_plots += v.len() - top;
        o.switches += v.windows(2).filter(|p| p[0].1 != p[1].1).count();
        let dominant = |lo: i64, hi: i64| {
            let mut c: BTreeMap<u32, usize> = BTreeMap::new();
            for (t, l) in v.iter().filter(|(t, _)| (lo * NS..hi * NS).contains(t)) {
                let _ = t;
                *c.entry(*l).or_default() += 1;
            }
            c.into_iter()
                .max_by_key(|&(l, n)| (n, std::cmp::Reverse(l)))
                .map(|(l, _)| l)
        };
        if let (Some(x), Some(y)) = (dominant(200, 270), dominant(340, 421)) {
            o.swapped_keys += usize::from(x != y);
        }
    }
    o
}

/// The first second counted. Before about 120 s the harness's tracks are fed at long and uneven
/// gaps (a Single aircraft seen by two radars went 48 s between plots on a track, with a duplicate track alongside),
/// so the controls are not zero there; from here on they are.
const COVER_FROM_S: i64 = 130;

/// A track last fed longer ago than this (three scans) no longer counts as following anything.
const STALE_S: i64 = 36;

/// Whether each aircraft of the cell has a live track of its own at second `sec` (one track for
/// each of the one or two aircraft, none serving two): fed within [`STALE_S`] and, at the time of
/// its last plot, within 1 NM of that aircraft. The track is taken where it was at its last plot
/// and not forecast to the second: the plots reach the tracker a scan late and the filter's
/// extrapolation over that time errs by up to 2 km, which has nothing to do with whether the
/// track follows the aircraft. A track that has stopped being fed coasts away and fails the age.
/// Appends each track's distances and the age of its last plot to `trace` if asked.
fn covered(w: &World, c: &Cell, f: &Fusion, sec: i64, trace: &mut String, keep: bool) -> bool {
    let until = sec * NS;
    let n = if c.kind == Kind::Lone { 1 } else { 2 };
    let d = |p: (f64, f64), q: (f64, f64, i32)| ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt();
    // Per live track, its distance to each aircraft at its last plot, if fed lately.
    let mut dist: Vec<[f64; 2]> = Vec::new();
    for (k, _) in tracker_live(fusion_tracker(f)) {
        let Some((_, _, last)) = tracker_predict(fusion_tracker(f), k, until) else {
            continue;
        };
        let Some((row, _, _)) = tracker_predict(fusion_tracker(f), k, last) else {
            continue;
        };
        let p = project(
            &w.frame,
            f64::from(row.lat_e7) / 1e7,
            f64::from(row.lon_e7) / 1e7,
        );
        let t = last as f64 / 1e9;
        let (a, b) = (truth(w, c, 0, t), truth(w, c, 1, t));
        let age = (until - last) / NS;
        let got = [d(p, a), if n == 2 { d(p, b) } else { f64::INFINITY }];
        if keep {
            *trace += &format!(" [key {k} a{:.0} b{:.0} age {age}]", got[0], got[1]);
        }
        if age <= STALE_S {
            dist.push(got);
        }
    }
    if keep {
        *trace += "\n";
    }
    if n == 1 {
        dist.iter().any(|x| x[0] <= NM)
    } else {
        dist.iter().enumerate().any(|(i, x)| {
            dist.iter()
                .enumerate()
                .any(|(j, y)| i != j && x[0] <= NM && y[1] <= NM)
        })
    }
}

const NM: f64 = 1852.0;

fn near() -> (usize, usize) {
    (8, 9)
}

/// The seeds of a cheap cell.
fn seeds(set: u64) -> std::ops::RangeInclusive<u64> {
    1 + 1000 * set..=200 + 1000 * set
}

fn mean_opt(v: &[Option<i64>]) -> String {
    let got: Vec<i64> = v.iter().flatten().copied().collect();
    let sum: i64 = got.iter().sum();
    format!(
        "{}/{} found, mean {:.1} s",
        got.len(),
        v.len(),
        sum as f64 / got.len().max(1) as f64
    )
}

fn line(name: &str, c: Cell, mode: Mode, set: u64, taught: bool) -> String {
    let outs: Vec<Outcome> = seeds(set)
        .map(|s| run_with(c, s, mode, false, taught))
        .collect();
    let n = outs.len();
    let hidden = outs.iter().filter(|o| o.live < o.aircraft).count();
    let extra: usize = outs.iter().map(|o| o.live.saturating_sub(o.aircraft)).sum();
    let ts: u64 = outs.iter().map(|o| o.track_scans).sum();
    let fl: usize = outs.iter().map(|o| o.flagged_rows).sum();
    let rows: usize = outs.iter().map(|o| o.total_rows).sum();
    let mut text = format!(
        "{name}: {n} runs; hidden aircraft {hidden}/{n} runs; extra tracks {extra} over {n} runs; mixed keys {} wrong plots {} switches {}; flag up in {}/{n} runs ({}); flagged output rows {fl}/{rows} = {:.2} per 1000; freed plots {}",
        outs.iter().map(|o| o.mixed_keys).sum::<usize>(),
        outs.iter().map(|o| o.wrong_plots).sum::<usize>(),
        outs.iter().map(|o| o.switches).sum::<usize>(),
        outs.iter().filter(|o| o.flag_after_s.is_some()).count(),
        mean_opt(&outs.iter().map(|o| o.flag_after_s).collect::<Vec<_>>()),
        1000.0 * fl as f64 / rows.max(1) as f64,
        outs.iter().map(|o| o.freed_plots).sum::<u64>(),
    );
    // The true miss: of the runs with an aircraft hidden (fewer live tracks than aircraft at the
    // end), those the flag never went up in; the median time from hiding to the flag in the rest;
    // and the runs with nothing hidden that the flag went up in.
    let hid: Vec<&Outcome> = outs.iter().filter(|o| o.hidden_since.is_some()).collect();
    let missed = hid.iter().filter(|o| o.flag_sec.is_none()).count();
    let mut gaps: Vec<i64> = hid
        .iter()
        .filter_map(|o| Some((o.flag_sec? - o.hidden_since?).max(0)))
        .collect();
    gaps.sort_unstable();
    let median = match gaps.len() {
        0 => "none".to_string(),
        n if n % 2 == 1 => format!("{} s", gaps[n / 2]),
        n => format!("{:.1} s", (gaps[n / 2 - 1] + gaps[n / 2]) as f64 / 2.0),
    };
    let clear = outs.len() - hid.len();
    let false_up = outs
        .iter()
        .filter(|o| o.hidden_since.is_none() && o.flag_sec.is_some())
        .count();
    text += &format!(
        "\n    true miss: hidden in {} of {n} runs, never flagged in {missed} of those; median time from hiding to the flag {median} over {} flagged; flag up in {false_up} of {clear} runs with nothing hidden",
        hid.len(),
        gaps.len(),
    );
    // The same with a transient hiding counted (no track holding an aircraft's plots for 3 scans or
    // more at some time), and what the flags in runs with nothing hidden at the end sat on.
    let tr: Vec<&Outcome> = outs.iter().filter(|o| o.transient_hidden).collect();
    let tr_missed = tr.iter().filter(|o| o.flag_sec.is_none()).count();
    let tr_false = outs
        .iter()
        .filter(|o| !o.transient_hidden && o.flag_sec.is_some())
        .count();
    let class = |c: FlagClass| {
        outs.iter()
            .filter(|o| o.hidden_since.is_none() && o.flag_class == c)
            .count()
    };
    text += &format!(
        "\n    transient hiding: hidden at some time in {} of {n} runs, never flagged in {tr_missed} of those; flag up in {tr_false} of {} runs never hidden; flags in runs with nothing hidden at the end sat on: merged {} untracked {} own tracks {} unclear {}",
        tr.len(),
        n - tr.len(),
        class(FlagClass::Merged),
        class(FlagClass::Untracked),
        class(FlagClass::OwnTracks),
        class(FlagClass::Unclear),
    );
    let own: Vec<&Outcome> = outs
        .iter()
        .filter(|o| o.hidden_since.is_none() && o.flag_class == FlagClass::OwnTracks)
        .collect();
    let mean = |f: fn(&Outcome) -> usize| {
        own.iter().map(|o| f(o)).sum::<usize>() as f64 / own.len().max(1) as f64
    };
    text += &format!(
        "\n    on own tracks: of the other aircraft's plots in the 36 s before the flag, mean {:.1} not applied on the flagged key and {:.1} applied on another key (over {} runs)",
        mean(|o| o.flag_unapplied),
        mean(|o| o.flag_elsewhere),
        own.len()
    );
    if outs.iter().any(|o| o.aircraft == 2) {
        let med = |c: usize| {
            let mut v: Vec<i64> = outs
                .iter()
                .flat_map(|o| o.class_stretches[c].clone())
                .collect();
            v.sort_unstable();
            (v.get(v.len() / 2).copied().unwrap_or(0), v.len())
        };
        let n = |c: usize| outs.iter().map(|o| o.class_rows[c]).sum::<usize>();
        let (h, m, w, r) = (med(0), med(1), med(2), med(3));
        text += &format!(
            "\n    flagged rows by what was true at that second: an aircraft hidden {} (median stretch {} s over {} stretches); both aircraft on the flagged track {} ({} s over {}); the other aircraft on a track of its own within 1 NM {} ({} s over {}); neither {} ({} s over {})",
            n(0), h.0, h.1, n(1), m.0, m.1, n(2), w.0, w.1, n(3), r.0, r.1
        );
    }
    let sum = |f: fn(&SplitStats) -> u64| outs.iter().map(|o| f(&o.stats)).sum::<u64>();
    text += &format!(
        "\n    rejected plots used: unassigned {} held {} unapplied {} (ended runs {}, explained runs {}, flags cleared as explained {}, explain cap hit {}); ignored: late {} invalid {} capacity {} addressed {} no track yet {} no track {} lost assignment {} other track {} no record {} unusable {} out of order {} table full {} feeding {} search cap {}",
        sum(|s| s.reject_used_unassigned),
        sum(|s| s.reject_used_held),
        sum(|s| s.reject_used_unapplied),
        sum(|s| s.reject_ended_runs),
        sum(|s| s.reject_explained_runs),
        sum(|s| s.reject_flag_cleared_explained),
        sum(|s| s.reject_explain_cap_hit),
        sum(|s| s.reject_ignored_late),
        sum(|s| s.reject_ignored_invalid),
        sum(|s| s.reject_ignored_capacity),
        sum(|s| s.reject_ignored_addressed),
        sum(|s| s.reject_ignored_no_track_yet),
        sum(|s| s.reject_ignored_no_track),
        sum(|s| s.reject_ignored_lost_assignment),
        sum(|s| s.reject_ignored_other_track),
        sum(|s| s.reject_ignored_no_record),
        sum(|s| s.reject_ignored_unusable),
        sum(|s| s.reject_ignored_out_of_order),
        sum(|s| s.reject_ignored_table_full),
        sum(|s| s.reject_ignored_feeding),
        sum(|s| s.reject_ignored_search_cap),
    );
    for (i, t) in TS.iter().enumerate() {
        let above: u64 = outs.iter().map(|o| o.above[i]).sum();
        text += &format!(
            "\n    stat > {t}: {above}/{ts} track-scans = {:.2} per 1000; first above, {}",
            1000.0 * above as f64 / ts.max(1) as f64,
            mean_opt(&outs.iter().map(|o| o.stat_after_s[i]).collect::<Vec<_>>()),
        );
    }
    text
}

/// Every cell: the pairs, the single aircraft with bias, the turn, the climb and the crossing, with
/// the detector flagging only and with it freeing; each pair cell untaught and then taught. Report
/// only.
// REQ: OA-TRK-323, OA-TRK-431
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn radar_split_report() {
    let mut all = String::new();
    let mut cells: Vec<(String, Cell)> = Vec::new();
    for (gname, pair) in [("far (7,8)", (7usize, 8usize)), ("near (8,9)", near())] {
        for m in [100.0f64, 200.0, 300.0, 0.3 * NM, 0.5 * NM, NM, 1.5 * NM] {
            cells.push((
                format!("pair {gname} {m:.0} m"),
                Cell {
                    kind: Kind::Pair,
                    pair,
                    sep_m: m,
                    bias: 0.0,
                },
            ));
        }
        for bias in [0.0f64, 1.0, 2.0] {
            for (kname, kind) in [
                ("single", Kind::Single),
                ("turn", Kind::Turn),
                ("turn3", Kind::Turn3),
                ("climb", Kind::Climb),
                ("crossing", Kind::Crossing),
            ] {
                cells.push((
                    format!("{kname} {gname} bias x{bias}"),
                    Cell {
                        kind,
                        pair,
                        sep_m: 0.0,
                        bias,
                    },
                ));
            }
        }
    }
    // Set 0 is the seeds 1 to 200 the build was looked at with; set 1 is 1001 to 1200, run once.
    for set in [0u64, 1] {
        for (name, c) in &cells {
            for (m, mname) in [(Mode::Flag, "flag"), (Mode::Free, "free")] {
                all += &line(&format!("[{mname} set{set}] {name}"), *c, m, set, false);
                all += "\n";
                if c.kind == Kind::Pair {
                    all += &line(
                        &format!("[{mname} set{set}] taught {name}"),
                        *c,
                        m,
                        set,
                        true,
                    );
                    all += "\n";
                }
            }
        }
    }
    panic!("{all}");
}

// REQ: OA-TRK-431
#[test]
fn the_detector_off_and_on_give_the_same_rows_but_for_its_flag() {
    for kind in [Kind::Single, Kind::Pair, Kind::Crossing] {
        let c = Cell {
            kind,
            pair: near(),
            sep_m: 0.5 * NM,
            bias: 1.0,
        };
        let off = run(c, 3, Mode::Off);
        let on = run(c, 3, Mode::Flag);
        assert_eq!(off.rows, on.rows);
        assert_eq!(off.live, on.live);
        assert_eq!(off.flag_after_s, None);
        assert_eq!(fusion_split_stats_off(c), 0);
    }
}

fn fusion_split_stats_off(c: Cell) -> u64 {
    run(c, 3, Mode::Off).freed_plots
}

// REQ: OA-TRK-431
#[test]
fn a_single_aircraft_without_bias_raises_no_flag() {
    for seed in 1..=5 {
        let c = Cell {
            kind: Kind::Single,
            pair: (7, 8),
            sep_m: 0.0,
            bias: 0.0,
        };
        let o = run(c, seed, Mode::Flag);
        assert_eq!(o.flagged_rows, 0, "seed {seed}");
        assert_eq!(o.live, 1, "seed {seed}");
    }
}

// REQ: OA-TRK-431
#[test]
fn a_second_aircraft_the_gate_leaves_out_reaches_the_evidence_only_with_the_detector_on() {
    let c = Cell {
        kind: Kind::Pair,
        pair: near(),
        sep_m: 0.5 * NM,
        bias: 0.0,
    };
    let on = run(c, 3, Mode::Flag);
    assert!(on.stats.reject_used_unassigned > 0, "{:?}", on.stats);
    // Nothing the detector counts is a plot it moved: the rows are the same with it off.
    let off = run(c, 3, Mode::Off);
    assert_eq!(off.rows, on.rows);
    assert_eq!(off.stats, SplitStats::default());
}

/// The report's worst cell, held: two aircraft 926 m apart, each seen by one of the two near
/// radars, over the report's first seed set, with the pair of radars untaught and taught. In the
/// runs that end with an aircraft hidden (39 of the 200) the flag is all that says a second
/// aircraft is there, and it has gone up in every one. The bound is a quarter of them never
/// flagged, far from that and far from the 31 of 39 that a wider prior for the rejected plots of an
/// untaught pair once left; and the cell must still hide an aircraft in 10 runs, or this measures
/// nothing and is to be aimed again.
// REQ: OA-TRK-431, OA-TRK-480
#[test]
fn an_aircraft_hidden_926_m_from_a_track_is_flagged() {
    let c = Cell {
        kind: Kind::Pair,
        pair: near(),
        sep_m: 0.5 * NM,
        bias: 0.0,
    };
    for taught in [false, true] {
        let outs: Vec<Outcome> = seeds(0)
            .map(|s| run_with(c, s, Mode::Flag, false, taught))
            .collect();
        let hidden = outs.iter().filter(|o| o.hidden_since.is_some()).count();
        let missed = outs
            .iter()
            .filter(|o| o.hidden_since.is_some() && o.flag_sec.is_none())
            .count();
        assert!(hidden >= 10, "taught {taught}: hidden in {hidden} runs");
        assert!(
            4 * missed <= hidden,
            "taught {taught}: {missed} of {hidden} hidden runs never flagged"
        );
    }
}

#[allow(dead_code)]
fn _unused(_: &Fusion) {}

/// Two radar-only aircraft that close from 10 NM to 0.3, 0.5 and 1 NM, fly parallel for 150 s and
/// separate again, each seen by one radar (`Kind::Converge`), 200 seeds, detector off and freeing,
/// near and far radars. Report only.
// REQ: OA-TRK-323, OA-TRK-431
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn radar_split_converge_report() {
    let mut all = String::new();
    for (gname, pair) in [("far (7,8)", (7usize, 8usize)), ("near (8,9)", near())] {
        for m in [0.3 * NM, 0.5 * NM, NM] {
            let c = Cell {
                kind: Kind::Converge,
                pair,
                sep_m: m,
                bias: 0.0,
            };
            for (mode, mname) in [(Mode::Off, "off"), (Mode::Free, "free")] {
                let outs: Vec<Outcome> = seeds(0).map(|s| run(c, s, mode)).collect();
                let n = outs.len();
                let lost = outs.iter().filter(|o| o.uncovered_s > 0).count();
                let secs: i64 = outs.iter().map(|o| o.uncovered_s).sum();
                let worst = outs.iter().map(|o| o.uncovered_s).max().unwrap_or(0);
                all += &format!(
                    "[{mname}] converge {gname} {m:.0} m: {n} runs; not both tracked at 60 s {}; runs with a second without its own track {lost}; seconds without (sum {secs}, worst run {worst}); wrong-aircraft plots {}; keys that changed aircraft across the encounter {}; label changes within keys {}; live tracks at the end (sum {}, runs with exactly 2: {}); flag up in {}; freed plots {}\n",
                    outs.iter().filter(|o| o.not_both_at_60).count(),
                    outs.iter().map(|o| o.wrong_plots).sum::<usize>(),
                    outs.iter().map(|o| o.swapped_keys).sum::<usize>(),
                    outs.iter().map(|o| o.switches).sum::<usize>(),
                    outs.iter().map(|o| o.live).sum::<usize>(),
                    outs.iter().filter(|o| o.live == 2).count(),
                    outs.iter().filter(|o| o.flag_after_s.is_some()).count(),
                    outs.iter().map(|o| o.freed_plots).sum::<u64>(),
                );
            }
        }
    }
    panic!("{all}");
}

/// One Converge run second by second: each live track's distance to each aircraft, metres.
/// Report only.
#[test]
#[ignore = "diagnostic"]
fn converge_trace() {
    let seed: u64 = std::env::var("SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let m: f64 = std::env::var("SEP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(NM);
    let kind = if std::env::var("SINGLE").is_ok() {
        Kind::Lone
    } else {
        Kind::Converge
    };
    let c = Cell {
        kind,
        pair: near(),
        sep_m: m,
        bias: 0.0,
    };
    let mode = if std::env::var("FREE").is_ok() {
        Mode::Free
    } else {
        Mode::Off
    };
    let o = run_with(c, seed, mode, true, false);
    panic!("{}", o.trace);
}

/// Seconds without a track of its own, from [`COVER_FROM_S`], of the control cells: one aircraft alone (`Kind::Lone`), and
/// two 5 NM apart (the converge cell with a 5 NM closest approach), for 200 seeds each.
// REQ: OA-TRK-431
#[test]
fn the_cover_metric_is_zero_for_one_aircraft_alone_and_for_two_5_nm_apart() {
    for (kind, sep_m) in [(Kind::Lone, 0.0), (Kind::Converge, 5.0 * NM)] {
        let c = Cell {
            kind,
            pair: near(),
            sep_m,
            bias: 0.0,
        };
        for seed in seeds(0) {
            for mode in [Mode::Off, Mode::Flag, Mode::Free] {
                let o = run(c, seed, mode);
                assert_eq!(o.uncovered_s, 0, "seed {seed}");
                assert!(!o.not_both_at_60, "seed {seed}");
            }
        }
    }
}

/// Freeing counts the plots it leaves out of association: exact counts in a small run where it
/// happens, and none with the detector off or flagging only.
// REQ: OA-TRK-431
#[test]
fn freed_plots_counts_the_plots_freeing_leaves_out_and_is_zero_otherwise() {
    // A pair 0.4 NM apart with no other traffic, so judged on the prior (OA-TRK-477). It was a
    // pair converging to 0.3 NM, which the fixed allowance of before raised and the prior does
    // not.
    let c = Cell {
        kind: Kind::Pair,
        pair: near(),
        sep_m: 0.4 * NM,
        bias: 0.0,
    };
    let freed: Vec<u64> = (1..=3)
        .map(|seed| run(c, seed, Mode::Free).freed_plots)
        .collect();
    assert_eq!(freed, [4, 3, 3]);
    for seed in 1..=3 {
        assert_eq!(run(c, seed, Mode::Off).freed_plots, 0, "off, seed {seed}");
        assert_eq!(
            run(c, seed, Mode::Flag).freed_plots,
            0,
            "flag only, seed {seed}"
        );
    }
}

/// The assignment log around the first flag of the first 5 runs of near 926 m (seed set 0) whose
/// flag sat on own tracks, to see why the rule did not clear them. Report only.
// REQ: OA-TRK-431
#[test]
#[ignore = "diagnostic"]
fn radar_split_own_track_diag() {
    let c = Cell {
        kind: Kind::Pair,
        pair: near(),
        sep_m: 0.5 * NM,
        bias: 0.0,
    };
    let mut text = String::new();
    let mut shown = 0;
    for seed in seeds(0) {
        let o = run_with(c, seed, Mode::Flag, true, false);
        if o.hidden_since.is_some() || o.flag_class != FlagClass::OwnTracks {
            continue;
        }
        shown += 1;
        text += &format!(
            "seed {seed}: flag at {:?} s on key {:?}; explained runs {} cleared {} cap hit {}\n{}\n",
            o.flag_sec,
            o.flag_key,
            o.stats.reject_explained_runs,
            o.stats.reject_flag_cleared_explained,
            o.stats.reject_explain_cap_hit,
            o.trace
        );
        if shown == 5 {
            break;
        }
    }
    panic!("\n{text}");
}

// The calibrated cells (OA-TRK-477, OA-TRK-478): the same aircraft as the cells above, flown cold
// (alone in the world, as above) and warm (ten other aircraft that both radars see have flown for
// 264 s before, so the pair of radars has a calibration in use).

/// What one cold or warm run came to.
#[derive(Default, Clone, Copy)]
struct WarmOutcome {
    /// The cell's aircraft were on one track at the end (a key took plots of both in the last 36 s).
    joined: bool,
    /// Seconds from the cell's start with such a key, and those of them with the flag up on it.
    joined_s: i64,
    joined_flagged_s: i64,
    /// A track that took a plot of the cell's aircraft carried the flag at some second.
    flagged: bool,
    /// A track that took no plot of the cell's aircraft carried the flag (a background aircraft).
    background_flagged: bool,
}

/// Background aircraft `k` (0 to 9) at `t_s`: lines 15 to 105 km north and south of the cell's,
/// the even ones eastbound and the odd ones westbound, at 100 to 190 m/s and 15,000 to 24,000 ft.
fn background(w: &World, c: &Cell, k: u32, t_s: f64) -> (f64, f64, i32) {
    let (x0, y0, _) = truth(w, c, 0, 0.0);
    let side = if k % 2 == 0 { 1.0 } else { -1.0 };
    let v = 100.0 + 10.0 * f64::from(k);
    (
        x0 + 30_000.0 + side * (v * t_s - 30_000.0),
        y0 + side * (15_000.0 + 10_000.0 * f64::from(k)),
        15_000 + 1000 * k as i32,
    )
}

/// One radar's plot of a point, with the world's noise and the radar's bias.
fn plot_of(
    w: &World,
    site: usize,
    (t_ns, label): (i64, u32),
    (x, y, alt): (f64, f64, i32),
    bias: (f64, f64),
    rng: &mut Rng,
) -> RadarPlot {
    let g = oa_track::radar::radar_geom(&w.sites[site]);
    let (lat, lon) = unproject(&w.frame, x, y).unwrap();
    let h = f64::from(alt) * oa_track::radar::FT_M;
    let (rho, az) = oa_track::radar::polar_of(&g, lat, lon, h);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho + SIGMA_RANGE_M * rng.normal() + bias.0,
        az_deg: (az + SIGMA_AZ_DEG * rng.normal() + bias.1).rem_euclid(360.0),
        alt_ft: alt,
        addr: oa_track::NO_ADDR,
        label,
        mode_a: oa_track::radar::NONE_CODE,
        primary_only: false,
    }
}

/// The cell `c` flown cold or warm with the detector flagging.
fn run_warm(c: Cell, seed: u64, warm: bool) -> WarmOutcome {
    let w = world(16, 8);
    let mut rng = Rng::from_seed(seed);
    let radars = [c.pair.0, c.pair.1];
    let bias: Vec<(f64, f64)> = radars
        .iter()
        .map(|_| {
            (
                c.bias * 50.0 * (2.0 * rng.unit() - 1.0),
                c.bias * 0.05 * (2.0 * rng.unit() - 1.0),
            )
        })
        .collect();
    let labels: &[u32] = match c.kind {
        Kind::Single | Kind::Turn | Kind::Turn3 | Kind::Climb => &[0],
        _ => &[0, 1],
    };
    // The cell's aircraft start 22 scans in when warm.
    let shift = if warm { 22 } else { 0 };
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        for &label in labels {
            if c.kind == Kind::Pair && label as usize != i {
                continue;
            }
            for k in i64::from(label == 1 && c.kind == Kind::Pair)..24 {
                let t_ns = (10 + 12 * k) * NS + off + i64::from(label) * 10_000_000;
                let at = truth(&w, &c, label, t_ns as f64 / 1e9);
                let t_ns = t_ns + shift * 12 * NS;
                plots[site].push(plot_of(&w, site, (t_ns, label), at, bias[i], &mut rng));
            }
        }
        for k in 0..if warm { 46 } else { 0 } {
            for b in 0..10u32 {
                let t_ns = (10 + 12 * k) * NS + off + i64::from(10 + b) * 10_000_000;
                let at = background(&w, &c, b, t_ns as f64 / 1e9);
                plots[site].push(plot_of(&w, site, (t_ns, 10 + b), at, bias[i], &mut rng));
            }
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let mut f = network_fusion(&w.sites, true, 4096);
    fusion_set_radar_split(&mut f, true, false);
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut o = WarmOutcome::default();
    let mut flagged: Vec<(i64, u32)> = Vec::new();
    let run_s = 300 + shift * 12;
    for sec in 1..=run_s {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > next[si] {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[next[si]..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        for r in 0..out.addr.len() {
            if out.flags[r] & O_RADARS_SPLIT != 0 {
                flagged.push((out.t_ns[r].div_euclid(NS), out.addr[r]));
            }
        }
        output_clear(&mut out);
    }
    // Which keys took the cell's aircraft's plots, and when.
    let a = fusion_assign_log(&f);
    let mut cell_keys: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..a.key.len() {
        if a.label[i] < 10 && a.how[i] & oa_track::fusion::HOW_UNAPPLIED == 0 {
            cell_keys
                .entry(a.key[i])
                .or_default()
                .push((a.t_ns[i], a.label[i]));
        }
    }
    let joined_at = |key: u32, sec: i64| -> bool {
        let took = |label: u32| {
            cell_keys[&key]
                .iter()
                .any(|(t, l)| *l == label && *t <= sec * NS && *t > (sec - 36) * NS)
        };
        took(0) && took(1)
    };
    if labels.len() == 2 {
        for sec in shift * 12..=run_s {
            let keys: Vec<u32> = cell_keys
                .keys()
                .copied()
                .filter(|k| joined_at(*k, sec))
                .collect();
            if keys.is_empty() {
                continue;
            }
            o.joined_s += 1;
            o.joined = sec == run_s;
            let up = flagged
                .iter()
                .any(|(t, k)| keys.contains(k) && *t <= sec && *t > sec - 13);
            o.joined_flagged_s += i64::from(up);
        }
    }
    o.flagged = flagged.iter().any(|(_, k)| cell_keys.contains_key(k));
    o.background_flagged = flagged.iter().any(|(_, k)| !cell_keys.contains_key(k));
    o
}

/// The cells of [`radar_split_report`] with the detector flagging, each flown cold and warm over
/// `SPLIT_SEEDS` seeds (6 unless set) from `SPLIT_SEED_FROM` (1 unless set). Report only: one
/// line a cell, tab-separated, so that runs of six seeds a process can be summed: runs, runs
/// with the flag up, runs with the pair on one track at the end, those of them never flagged,
/// seconds on one track, those of them flagged, and runs with a background aircraft flagged.
// REQ: OA-TRK-477, OA-TRK-478
#[test]
#[ignore = "report: always fails to print"]
fn radar_split_calibrated_report() {
    let var = |name: &str, or: u64| -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(or)
    };
    let (from, n) = (var("SPLIT_SEED_FROM", 1), var("SPLIT_SEEDS", 6));
    let mut all = String::new();
    for (gname, pair) in [("far (7,8)", (7usize, 8usize)), ("near (8,9)", near())] {
        let mut cells: Vec<(String, Cell)> = Vec::new();
        for m in [100.0f64, 200.0, 300.0, 0.3 * NM, 0.5 * NM, NM, 1.5 * NM] {
            let cell = Cell {
                kind: Kind::Pair,
                pair,
                sep_m: m,
                bias: 1.0,
            };
            cells.push((format!("pair {m:.0} m bias x1"), cell));
        }
        for bias in [0.0f64, 1.0, 2.0] {
            for (kname, kind) in [
                ("single", Kind::Single),
                ("turn", Kind::Turn),
                ("turn3", Kind::Turn3),
                ("climb", Kind::Climb),
                ("crossing", Kind::Crossing),
            ] {
                let cell = Cell {
                    kind,
                    pair,
                    sep_m: 0.0,
                    bias,
                };
                cells.push((format!("{kname} bias x{bias}"), cell));
            }
        }
        for (name, c) in &cells {
            for warm in [false, true] {
                let outs: Vec<WarmOutcome> =
                    (from..from + n).map(|s| run_warm(*c, s, warm)).collect();
                let count = |f: fn(&WarmOutcome) -> bool| outs.iter().filter(|o| f(o)).count();
                let (js, jf): (i64, i64) = outs
                    .iter()
                    .fold((0, 0), |a, o| (a.0 + o.joined_s, a.1 + o.joined_flagged_s));
                all += &format!(
                    "CELL\t{gname} {name} [{}]\t{n}\t{}\t{}\t{}\t{js}\t{jf}\t{}\n",
                    if warm { "warm" } else { "cold" },
                    count(|o| o.flagged),
                    count(|o| o.joined),
                    count(|o| o.joined && !o.flagged),
                    count(|o| o.background_flagged),
                );
            }
        }
    }
    panic!("{all}");
}

// Two aircraft whose codes, heights or velocities differ (OA-TRK-484, OA-TRK-485): each seen by
// one radar of the near pair, after ten other aircraft that both radars see have flown for 384 s.

/// How the second aircraft flies against the first (east at 120 m/s, 20,000 ft).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Second {
    /// Beside it, this many metres north, at its velocity.
    Beside(f64),
    /// Across its path at this many degrees, through its position at 150 s.
    Crossing(f64),
    /// Along its path at this many m/s more, passing it at 150 s.
    Overtaking(f64),
}

/// One case of two aircraft. A7.2: cold.
#[derive(Clone, Copy, Debug)]
struct Two {
    second: Second,
    /// The two aircraft's Mode 3/A codes, when they have one.
    codes: (Option<u16>, Option<u16>),
    /// The second aircraft is this many feet above the first.
    dalt_ft: i32,
    /// The rule that keeps a plot off a track by its code is on.
    code_apart: bool,
}

/// What one run of a [`Two`] came to, over the 300 s the two aircraft fly.
#[derive(Default, Clone, Copy, Debug)]
struct TwoOutcome {
    /// Seconds with one key that took plots of both in the last 36 s, those of them with either
    /// two-aircraft flag on such a key, and the longest run of them with neither.
    joined_s: i64,
    tagged_s: i64,
    silent_s: i64,
    /// Seconds with each aircraft's plots on a key of its own and no key with both.
    two_s: i64,
    /// A flag on a track that took no plot of the two aircraft.
    background_flagged: bool,
}

fn run_two(c: Two, seed: u64) -> TwoOutcome {
    let w = world(16, 8);
    let mut rng = Rng::from_seed(seed);
    let base = Cell {
        kind: Kind::Single,
        pair: near(),
        sep_m: 0.0,
        bias: 1.0,
    };
    let radars = [base.pair.0, base.pair.1];
    let bias: Vec<(f64, f64)> = radars
        .iter()
        .map(|_| {
            (
                50.0 * (2.0 * rng.unit() - 1.0),
                0.05 * (2.0 * rng.unit() - 1.0),
            )
        })
        .collect();
    let at = |label: u32, t_s: f64| -> (f64, f64, i32) {
        let (x, y, alt) = truth(&w, &base, 0, t_s);
        if label == 0 {
            return (x, y, alt);
        }
        let (x150, _, _) = truth(&w, &base, 0, 150.0);
        match c.second {
            Second::Beside(m) => (x, y + m, alt + c.dalt_ft),
            Second::Crossing(deg) => {
                let (s, a) = (120.0 * (t_s - 150.0), deg.to_radians());
                (x150 + s * a.cos(), y + s * a.sin(), alt + c.dalt_ft)
            }
            Second::Overtaking(dv) => (x150 + (120.0 + dv) * (t_s - 150.0), y, alt + c.dalt_ft),
        }
    };
    // The two aircraft start 32 scans in: the calibration of the pair of radars is in use from
    // about 340 s (a track gives its sample at the sixteenth plot its record holds).
    let shift = 32i64;
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        let label = i as u32;
        let code = if i == 0 { c.codes.0 } else { c.codes.1 };
        for k in i64::from(label)..24 {
            let t_ns = (10 + 12 * k) * NS + off + i64::from(label) * 10_000_000;
            let truth_at = at(label, t_ns as f64 / 1e9);
            let t_ns = t_ns + shift * 12 * NS;
            let mut p = plot_of(&w, site, (t_ns, label), truth_at, bias[i], &mut rng);
            p.mode_a = code.unwrap_or(oa_track::radar::NONE_CODE);
            plots[site].push(p);
        }
        for k in 0..56 {
            for b in 0..10u32 {
                let t_ns = (10 + 12 * k) * NS + off + i64::from(10 + b) * 10_000_000;
                let truth_at = background(&w, &base, b, t_ns as f64 / 1e9);
                plots[site].push(plot_of(
                    &w,
                    site,
                    (t_ns, 10 + b),
                    truth_at,
                    bias[i],
                    &mut rng,
                ));
            }
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let mut f = network_fusion(&w.sites, true, 4096);
    fusion_set_radar_split(&mut f, true, false);
    oa_track::fusion::fusion_set_code_apart(&mut f, c.code_apart);
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut flagged: Vec<(i64, u32)> = Vec::new();
    let tag = O_RADARS_SPLIT | oa_track::O_CODE_CONFLICT;
    let run_s = 300 + shift * 12;
    for sec in 1..=run_s {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > next[si] {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[next[si]..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        for r in 0..out.addr.len() {
            if out.flags[r] & tag != 0 {
                flagged.push((out.t_ns[r].div_euclid(NS), out.addr[r]));
            }
        }
        output_clear(&mut out);
    }
    let a = fusion_assign_log(&f);
    let mut keys: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..a.key.len() {
        if a.label[i] < 10 && a.how[i] & oa_track::fusion::HOW_UNAPPLIED == 0 {
            keys.entry(a.key[i])
                .or_default()
                .push((a.t_ns[i], a.label[i]));
        }
    }
    let took = |key: u32, label: u32, sec: i64| {
        keys[&key]
            .iter()
            .any(|(t, l)| *l == label && *t <= sec * NS && *t > (sec - 36) * NS)
    };
    let mut o = TwoOutcome::default();
    let mut silent = 0i64;
    for sec in shift * 12..=run_s {
        let both: Vec<u32> = keys
            .keys()
            .copied()
            .filter(|k| took(*k, 0, sec) && took(*k, 1, sec))
            .collect();
        if both.is_empty() {
            silent = 0;
            let own = |label: u32| keys.keys().any(|k| took(*k, label, sec));
            o.two_s += i64::from(own(0) && own(1));
            continue;
        }
        o.joined_s += 1;
        let up = flagged
            .iter()
            .any(|(t, k)| both.contains(k) && *t <= sec && *t > sec - 13);
        o.tagged_s += i64::from(up);
        silent = if up { 0 } else { silent + 1 };
        o.silent_s = o.silent_s.max(silent);
    }
    o.background_flagged = flagged.iter().any(|(_, k)| !keys.contains_key(k));
    o
}

/// With the code rule on, two aircraft 0.3 NM apart on codes of their own (or one of them on 1200),
/// each seen by one radar, are two tracks from the start; with it off they are one track with the
/// tag; and two aircraft on one code are what they were either way (OA-TRK-484).
// REQ: OA-TRK-484
#[test]
fn two_aircraft_on_codes_of_their_own_stay_two_tracks_with_the_code_rule_on() {
    let (a, b, vfr) = (Some(0o4321u16), Some(0o2345u16), Some(0o1200u16));
    let case = |codes, code_apart| Two {
        second: Second::Beside(0.3 * NM),
        codes,
        dalt_ft: 0,
        code_apart,
    };
    for seed in 1..=3 {
        for codes in [(a, b), (a, vfr), (vfr, a)] {
            let on = run_two(case(codes, true), seed);
            assert_eq!(on.joined_s, 0, "seed {seed} {codes:?}: {on:?}");
            assert!(on.two_s >= 200, "seed {seed} {codes:?}: {on:?}");
            assert!(!on.background_flagged, "seed {seed} {codes:?}");
        }
        let off = run_two(case((a, b), false), seed);
        assert!(
            off.joined_s >= 200 && off.tagged_s > 0,
            "seed {seed}: {off:?}"
        );
        // One code: the rule has nothing to say, and the run is the same with it.
        let same_on = run_two(case((a, a), true), seed);
        let same_off = run_two(case((a, a), false), seed);
        assert_eq!(
            (same_on.joined_s, same_on.tagged_s, same_on.two_s),
            (same_off.joined_s, same_off.tagged_s, same_off.two_s),
            "seed {seed}"
        );
        assert!(same_off.joined_s >= 200, "seed {seed}: {same_off:?}");
    }
}

/// Two aircraft whose codes, heights or velocities differ, with the code rule off and on, over
/// `SPLIT_SEEDS` seeds (6 unless set) from `SPLIT_SEED_FROM` (`TWO_ONLY` keeps the cases whose
/// name has that text). Report only: one line a case,
/// tab-separated: runs, seconds joined, seconds of them tagged, the longest silent run of any
/// seed, seconds on two tracks, runs with a background aircraft flagged.
// REQ: OA-TRK-484, OA-TRK-485
#[test]
#[ignore = "report: always fails to print"]
fn two_aircraft_report() {
    let var = |name: &str, or: u64| -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(or)
    };
    let (from, n) = (var("SPLIT_SEED_FROM", 1), var("SPLIT_SEEDS", 6));
    let (a, b, vfr) = (Some(0o4321u16), Some(0o2345u16), Some(0o1200u16));
    let code_cases = [
        ("one code", (a, a)),
        ("own codes", (a, b)),
        ("discrete and 1200", (a, vfr)),
        ("both 1200", (vfr, vfr)),
        ("code and none", (a, None)),
    ];
    let mut all = String::new();
    let only = std::env::var("TWO_ONLY").ok();
    let mut line = |name: String, c: Two| {
        // `TWO_ONLY` keeps the cases whose name has it.
        if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            return;
        }
        let outs: Vec<TwoOutcome> = (from..from + n).map(|s| run_two(c, s)).collect();
        let sum = |f: fn(&TwoOutcome) -> i64| outs.iter().map(f).sum::<i64>();
        all += &format!(
            "TWO\t{name} [{}]\t{n}\t{}\t{}\t{}\t{}\t{}\n",
            if c.code_apart { "apart" } else { "as is" },
            sum(|o| o.joined_s),
            sum(|o| o.tagged_s),
            outs.iter().map(|o| o.silent_s).max().unwrap_or(0),
            sum(|o| o.two_s),
            outs.iter().filter(|o| o.background_flagged).count(),
        );
    };
    for code_apart in [false, true] {
        for (cname, codes) in code_cases {
            for m in [300.0, 0.3 * NM, 0.4 * NM] {
                for dalt_ft in [0, 500, 1000] {
                    if dalt_ft != 0 && m != 0.3 * NM {
                        continue;
                    }
                    let c = Two {
                        second: Second::Beside(m),
                        codes,
                        dalt_ft,
                        code_apart,
                    };
                    line(format!("beside {m:.0} m, {dalt_ft} ft, {cname}"), c);
                }
            }
            for (sname, second) in [
                ("crossing at 45 degrees", Second::Crossing(45.0)),
                ("crossing at 10 degrees", Second::Crossing(10.0)),
                ("crossing at 4 degrees", Second::Crossing(4.0)),
                ("overtaking by 30 m/s", Second::Overtaking(30.0)),
                ("overtaking by 10 m/s", Second::Overtaking(10.0)),
                ("overtaking by 4 m/s", Second::Overtaking(4.0)),
            ] {
                let c = Two {
                    second,
                    codes,
                    dalt_ft: 0,
                    code_apart,
                };
                line(format!("{sname}, {cname}"), c);
            }
        }
    }
    panic!("{all}");
}
