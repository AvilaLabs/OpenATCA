//! The radars-split flag (OA-TRK-431) and the switch that frees the later radar's plots on a flagged
//! track, on synthetic aircraft seen by two radars: one aircraft with radar bias, a turn or a climb;
//! two real aircraft that cross; and two close aircraft each seen by only one radar (the stated
//! limit of OA-TRK-323). Synthetic only. The detector reads no Mode 3/A code, so no case here sets
//! one. The report is `#[ignore]`d for its size: run it in release mode with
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
    fusion_split_stat, fusion_split_stats, fusion_tracker, Fusion,
};
use oa_track::radar::RadarPlot;
use oa_track::{output_clear, tracker_live, tracker_predict, O_RADARS_SPLIT};
use std::collections::BTreeMap;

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

#[derive(Default, Clone)]
struct Outcome {
    /// Live tracks at the end.
    live: usize,
    /// Aircraft flown.
    aircraft: usize,
    /// First row second after the second aircraft's start with the flag, relative to its start.
    flag_after_s: Option<i64>,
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
    /// Converge only: seconds from 70 s with fewer than two live tracks each within 1 NM of its own
    /// aircraft, and runs that did not have both at 60 s.
    uncovered_s: i64,
    not_both_at_60: bool,
    /// Keys whose commonest aircraft in 200 to 270 s differs from that in 340 to 420 s.
    swapped_keys: usize,
    /// The rows with the flag bit removed, for byte comparison.
    rows: Vec<(i64, u32, i32, i32, u16)>,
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
    (delay..if c.kind == Kind::Converge { 34 } else { 24 })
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
            }
        })
        .collect()
}

/// One 300 s run of the cell with this seed.
fn run(c: Cell, seed: u64, mode: Mode) -> Outcome {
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
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        for &label in labels {
            if matches!(c.kind, Kind::Pair | Kind::Converge) && label as usize != i {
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
    let run_s = if c.kind == Kind::Converge { 420 } else { 300 };
    let mut f = network_fusion(&w.sites, true, 4096);
    match mode {
        Mode::Off => {}
        Mode::Flag => fusion_set_radar_split(&mut f, true, false),
        Mode::Free => fusion_set_radar_split(&mut f, true, true),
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
        for i in 0..out.addr.len() {
            let flags = out.flags[i];
            o.total_rows += 1;
            o.flagged_rows += usize::from(flags & O_RADARS_SPLIT != 0);
            if flags & O_RADARS_SPLIT != 0 && o.flag_after_s.is_none() {
                o.flag_after_s = Some(sec - start_s);
            }
            o.rows.push((
                out.t_ns[i],
                out.addr[i],
                out.lat_e7[i],
                out.lon_e7[i],
                flags & !O_RADARS_SPLIT,
            ));
        }
        output_clear(&mut out);
        if c.kind == Kind::Converge && sec >= 60 {
            let pos: Vec<(f64, f64)> = tracker_live(fusion_tracker(&f))
                .into_iter()
                .filter_map(|(k, _)| {
                    let (row, _, _) = tracker_predict(fusion_tracker(&f), k, until)?;
                    Some(project(
                        &w.frame,
                        f64::from(row.lat_e7) / 1e7,
                        f64::from(row.lon_e7) / 1e7,
                    ))
                })
                .collect();
            let t = sec as f64;
            let (a, b) = (truth(&w, &c, 0, t), truth(&w, &c, 1, t));
            let d = |p: (f64, f64), q: (f64, f64, i32)| {
                ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt()
            };
            let mut ok = false;
            for (i, &pa) in pos.iter().enumerate() {
                for (j, &pb) in pos.iter().enumerate() {
                    ok |= i != j && d(pa, a) <= NM && d(pb, b) <= NM;
                }
            }
            if sec == 60 {
                o.not_both_at_60 = !ok;
            } else if sec >= 70 && !ok {
                o.uncovered_s += 1;
            }
        }
        if sec >= 40 {
            for (k, _) in tracker_live(fusion_tracker(&f)) {
                o.track_scans += 1;
                let s = fusion_split_stat(&f, k).unwrap_or(0.0);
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
    }
    o.live = tracker_live(fusion_tracker(&f)).len();
    o.freed_plots = fusion_split_stats(&f).freed_plots;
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

fn line(name: &str, c: Cell, mode: Mode, set: u64) -> String {
    let outs: Vec<Outcome> = seeds(set).map(|s| run(c, s, mode)).collect();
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
/// the detector flagging only and with it freeing. Report only.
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
                all += &line(&format!("[{mname} set{set}] {name}"), *c, m, set);
                all += "\n";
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

#[allow(dead_code)]
fn _unused(_: &Fusion) {}

/// Two radar-only aircraft that close from 10 NM to 0.3, 0.5 and 1 NM, fly parallel for 150 s and
/// separate again, each seen by one radar (`Kind::Converge`), 200 seeds, flag-only and freeing,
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
            for (mode, mname) in [(Mode::Flag, "flag"), (Mode::Free, "free")] {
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
