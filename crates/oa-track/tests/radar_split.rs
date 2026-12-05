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
    fusion_advance, fusion_assign_log, fusion_local_stats, fusion_maybe_presenter,
    fusion_plots_for_sensor, fusion_set_local_registered, fusion_set_local_tracks,
    fusion_set_radar_split, fusion_split_stat, fusion_split_stats, fusion_tracker, Fusion,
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
    /// `Crossing` with the second aircraft 2,000 ft above the first (the shape of the DOT OIG
    /// AV-2012-179 figure: two aircraft crossing at different altitudes).
    CrossAlt,
    /// Two aircraft `sep_m` apart, the first seen only by the first radar and the second, starting
    /// one scan later, only by the second.
    Pair,
    /// Two aircraft `sep_m` apart on one course and speed, both seen by both radars.
    Two,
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
    /// Local tracks joined within this many metres ([`fusion_set_local_tracks`]).
    Local(f64),
    /// [`Mode::Local`] with the registration filter's covariance for a registered radar.
    LocalReg(f64),
    /// The calibrated join with this many plots in a window (delta 0.25 NM).
    Cal(usize),
    /// The counting join with this many scans, coverage known everywhere.
    Count(u16),
    /// The calibrated join (this many plots in a window) with the may-be-two group on top.
    Maybe(usize),
    /// [`Mode::Maybe`] with plots fused unless the track is contested (mode 7 of the capacity runs).
    Contested(usize),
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
    /// ATC-302 errors: noise, azimuth bias, sensor offset, a clock offset and mixed periods.
    err: bool,
    /// Converge: the closing path eases in and out (no velocity jump at 120 s).
    smooth: bool,
    /// Mode 3/A codes on the plots: 0 none, 1 each aircraft its own discrete code, 2 all 1200,
    /// 3 every aircraft the same discrete code.
    code: u8,
    /// Twenty ADS-B neighbours in view of both radars and the registration filter on.
    reg: bool,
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
    trace: String,
    /// Lone and Converge only: seconds from [`COVER_FROM_S`] with fewer than two live tracks each within 1 NM of its own
    /// aircraft, and runs that did not have both at 60 s.
    uncovered_s: i64,
    not_both_at_60: bool,
    /// Distance of each aircraft from its nearest fresh live track forecast to the second, from
    /// [`COVER_FROM_S`], metres.
    errs: Vec<f64>,
    /// From [`COVER_FROM_S`]: aircraft-seconds with no live track fed by that aircraft's plots in
    /// [`STALE_S`] (by label), and with such a track but none within 1 NM of it.
    nolabel_s: i64,
    /// Registration cells: (second, radar, [range est, sigma, az est, sigma], true [range, az], used).
    reg: Vec<(i64, usize, [f64; 4], [f64; 2], u64)>,
    far_s: i64,
    log_cursor: usize,
    last_by: BTreeMap<(u32, u32), i64>,
    /// One-aircraft cells: seconds from 40 s with two fresh tracks within 1 NM of the aircraft, and
    /// the last such second.
    dup_s: i64,
    last_dup_s: Option<i64>,
    /// Keys fed from two radars by plots of two aircraft (three plots or more of each).
    wrong_joins: usize,
    /// Local tracks' counters.
    joins: u64,
    unjoins: u64,
    refused: u64,
    cal: oa_track::fusion::CalStats,
    count: oa_track::fusion::CountStats,
    last_uncovered_s: i64,
    /// Presented level, from [`COVER_FROM_S`] (a track in a may-be-two group counts as shown):
    /// aircraft-seconds with no live fresh track within 1 NM (hidden), one-aircraft seconds with
    /// two plain tracks within 1 NM (duplicates), one-aircraft seconds with a tagged group within
    /// 1 NM, pair seconds shown as one tagged target, and pair seconds shown as one plain target.
    hid_s: i64,
    pdup_s: i64,
    tag_single_s: i64,
    pair_tag_s: i64,
    one_plain_s: i64,
    /// Pair seconds shown as two targets of which at least one is a tagged group.
    pair_mixed_s: i64,
    /// Group starts, ends and presenter changes (a key moving between presenting and shown under).
    flip_start: u64,
    flip_end: u64,
    flip_swap: u64,
    /// One-aircraft cells: the second a second fresh track is within 1 NM, and the first second
    /// after that with a tagged track near.
    second_at: Option<i64>,
    tagged_after_s: Option<i64>,
    maybe: oa_track::fusion::MaybeStats,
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
    if label >= 100 {
        // An ADS-B neighbour: a grid of 3 km spacing 6 km or more north of the aircraft's line.
        let k = f64::from(label - 100);
        return (
            x0 + v * t_s + (k % 5.0 - 2.0) * 3000.0,
            y0 + 6000.0 + (k / 5.0).floor() * 3000.0,
            15_000 + 250 * (label - 100) as i32,
        );
    }
    let north = if label == 2 {
        // The joiner of the counting cells: half a mile north of the first aircraft's line.
        0.5 * 1852.0
    } else if label == 1 && matches!(c.kind, Kind::Pair | Kind::Two) {
        c.sep_m
    } else if label == 1 && c.kind == Kind::Converge {
        let far = 10.0 * 1852.0;
        let ease = |u: f64| if c.smooth { u * u * (3.0 - 2.0 * u) } else { u };
        if t_s <= 120.0 {
            far + (c.sep_m - far) * ease(t_s / 120.0)
        } else if t_s <= 270.0 {
            c.sep_m
        } else {
            (c.sep_m + (far - c.sep_m) * ease((t_s - 270.0) / 120.0)).min(far)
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
        (Kind::Crossing | Kind::CrossAlt, 1) => {
            // Meets the first aircraft's position at 150 s, flying at 45 degrees to it.
            let s = v * (t_s - 150.0);
            let alt = if c.kind == Kind::CrossAlt {
                22_000
            } else {
                20_000
            };
            (x0 + v * 150.0 + s * 0.707, y0 + s * 0.707, alt)
        }
        _ => (x0 + v * t_s, y0 + north, 20_000),
    }
}

/// ADS-B neighbours of a registration cell and the first of their addresses.
const NEIGH_DEFAULT: u32 = 20;

/// The neighbours (references) of a registration cell: `NEIGH` in the environment, 20 if unset.
fn neigh() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("NEIGH")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(NEIGH_DEFAULT)
    })
}

/// What the counting cells do to the plots (all ASSUMPTION models, off unless set): `DET` the
/// detection probability of every aircraft at every radar, `WEAK` `label,radar,p` one aircraft's
/// own probability at one radar (0 is a terrain shadow the coverage flag does not know), `GARBLE`
/// `p,f|r` the chance a radar loses one of two aircraft within 1.64 NM slant range and 3 degrees
/// (always the second, or at random), `MERGE` one plot between two aircraft within 0.5 degree and
/// 0.25 NM, `JOIN_AT` the second a third aircraft starts, seen by the first radar only.
struct Sim {
    det: f64,
    weak: Vec<(u32, usize, f64)>,
    garble: Option<(f64, bool)>,
    merge: bool,
    join_at: Option<i64>,
}

fn sim() -> &'static Sim {
    static S: std::sync::OnceLock<Sim> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let var = |k: &str| std::env::var(k).ok();
        Sim {
            det: var("DET").and_then(|v| v.parse().ok()).unwrap_or(1.0),
            weak: var("WEAK")
                .map(|v| {
                    v.split(';')
                        .filter_map(|w| {
                            let p: Vec<&str> = w.split(',').collect();
                            Some((
                                p.first()?.parse().ok()?,
                                p.get(1)?.parse().ok()?,
                                p.get(2)?.parse().ok()?,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            garble: var("GARBLE").and_then(|v| {
                let (p, m) = v.split_once(',')?;
                Some((p.parse().ok()?, m == "r"))
            }),
            merge: var("MERGE").is_some(),
            join_at: var("JOIN_AT").and_then(|v| v.parse().ok()),
        }
    })
}

/// Applies [`Sim`] to one radar's plots of the two aircraft (labels 0 and 1) and the joiner.
fn degrade(plots: &mut Vec<RadarPlot>, radar_i: usize, rng: &mut Rng) {
    let s = sim();
    if s.det >= 1.0 && s.weak.is_empty() && s.garble.is_none() && !s.merge {
        return;
    }
    let mut by_scan: BTreeMap<i64, Vec<RadarPlot>> = BTreeMap::new();
    for p in plots.drain(..) {
        by_scan
            .entry(p.time_ns - i64::from(p.label) * 10_000_000)
            .or_default()
            .push(p);
    }
    for (_, mut g) in by_scan {
        g.retain(|p| {
            let pd = s
                .weak
                .iter()
                .find(|(l, r, _)| *l == p.label && *r == radar_i)
                .map_or(s.det, |w| w.2);
            p.label >= 100 || pd >= 1.0 || rng.unit() < pd
        });
        let both = g
            .iter()
            .position(|p| p.label == 0)
            .zip(g.iter().position(|p| p.label == 1));
        if let Some((a, b)) = both {
            let (pa, pb) = (g[a], g[b]);
            let dr = (pa.range_m - pb.range_m).abs();
            let da = ((pa.az_deg - pb.az_deg + 540.0).rem_euclid(360.0) - 180.0).abs();
            if let Some((pg, random)) = s.garble {
                if dr < 1.64 * 1852.0 && da < 3.0 && rng.unit() < pg {
                    let drop = if random && rng.unit() < 0.5 { 0 } else { 1 };
                    g.retain(|p| p.label != drop);
                }
            }
            if s.merge && dr < 0.25 * 1852.0 && da < 0.5 {
                if let (Some(a), Some(b)) = (
                    g.iter().position(|p| p.label == 0),
                    g.iter().position(|p| p.label == 1),
                ) {
                    g[a].range_m = 0.5 * (pa.range_m + pb.range_m);
                    g[a].az_deg = pa.az_deg
                        + 0.5 * ((pb.az_deg - pa.az_deg + 540.0).rem_euclid(360.0) - 180.0);
                    g.remove(b);
                }
            }
        }
        plots.extend(g);
    }
}

/// Run length of the plain cells, seconds: `END_S` in the environment, else 297.
fn end_s_env() -> Option<i64> {
    static N: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("END_S").ok().and_then(|v| v.parse().ok()))
}
const NEIGH_ADDR: u32 = 0x00A1_0000;

/// What one radar does wrong beyond the world's noise (ATC-302 cells): the noise it draws with,
/// a fixed azimuth bias (degrees), a fixed position offset (east, north, metres) of the sensor,
/// a clock offset (ns) on the plots' stamps and its scan period (s).
#[derive(Clone, Copy)]
struct Errs {
    sigma_range_m: f64,
    sigma_az_deg: f64,
    az_bias_deg: f64,
    offset_m: (f64, f64),
    clock_ns: i64,
    period_s: i64,
}

const NO_ERRS: Errs = Errs {
    sigma_range_m: SIGMA_RANGE_M,
    sigma_az_deg: SIGMA_AZ_DEG,
    az_bias_deg: 0.0,
    offset_m: (0.0, 0.0),
    clock_ns: 0,
    period_s: 12,
};

/// The radar's plots of aircraft `label`, every `period_s` from 10 s plus `offset_ns`, `delay` scans
/// later for a delayed aircraft, to 300 s, with the radar's noise and bias.
#[allow(clippy::too_many_arguments)]
fn plots_of(
    w: &World,
    c: &Cell,
    site: usize,
    label: u32,
    (offset_ns, delay): (i64, i64),
    bias: (f64, f64),
    e: &Errs,
    rng: &mut Rng,
) -> Vec<RadarPlot> {
    let g = oa_track::radar::radar_geom(&w.sites[site]);
    let end_s = if matches!(c.kind, Kind::Converge | Kind::Lone) {
        409
    } else {
        end_s_env().unwrap_or(297)
    };
    (delay..)
        .map(|k| (10 + e.period_s * k) * NS + offset_ns + i64::from(label) * 10_000_000)
        .take_while(|t| *t <= end_s * NS)
        .map(|t_ns| {
            let (x, y, alt) = truth(w, c, label, t_ns as f64 / 1e9);
            let (lat, lon) = unproject(&w.frame, x + e.offset_m.0, y + e.offset_m.1).unwrap();
            let h = f64::from(alt) * oa_track::radar::FT_M;
            let (rho, az) = oa_track::radar::polar_of(&g, lat, lon, h);
            RadarPlot {
                time_ns: t_ns + e.clock_ns,
                range_m: rho + e.sigma_range_m * rng.normal() + bias.0,
                az_deg: (az + e.sigma_az_deg * rng.normal() + bias.1 + e.az_bias_deg)
                    .rem_euclid(360.0),
                alt_ft: alt,
                addr: if label >= 100 {
                    NEIGH_ADDR + label
                } else {
                    oa_track::NO_ADDR
                },
                label,
                mode_a: match c.code {
                    1 => 0o2101 + 0o221 * label as u16,
                    2 => 0o1200,
                    3 => 0o2101,
                    _ => oa_track::radar::NONE_CODE,
                },
            }
        })
        .collect()
}

/// One 300 s run of the cell with this seed.
fn run(c: Cell, seed: u64, mode: Mode) -> Outcome {
    run_with(c, seed, mode, false)
}

/// [`run`], optionally keeping a per-second trace of a Converge run.
#[allow(clippy::too_many_lines)]
fn run_with(c: Cell, seed: u64, mode: Mode, trace: bool) -> Outcome {
    let mut w = world(16, 8);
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
    // ATC-302: radar one is a Mode S radar (25 ft, 1 mrad), radar two a CD2 radar (100 ft,
    // 3 mrad) with a clock 2 s off and a 5 s scan; both have 0.13 degree of azimuth bias and the
    // sensor 0.16 NM out of place, signs and directions drawn per radar. Drawn after the plain
    // draws so a cell without errors draws what it always drew.
    let errs: Vec<Errs> = radars
        .iter()
        .enumerate()
        .map(|(i, _)| {
            if !c.err {
                return NO_ERRS;
            }
            let ang = std::f64::consts::TAU * rng.unit();
            let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
            let off = 0.16 * 1852.0;
            Errs {
                sigma_range_m: if i == 0 {
                    25.0 * 0.3048
                } else {
                    100.0 * 0.3048
                },
                sigma_az_deg: (if i == 0 { 1e-3f64 } else { 3e-3f64 }).to_degrees(),
                az_bias_deg: sign * 0.13,
                offset_m: (off * ang.cos(), off * ang.sin()),
                clock_ns: if i == 1 { 2 * NS } else { 0 },
                period_s: if i == 1 { 5 } else { 12 },
            }
        })
        .collect();
    if c.err {
        w.sites[radars[1]].period_ns = 5 * NS;
    }
    let labels: &[u32] = match c.kind {
        Kind::Single | Kind::Turn | Kind::Turn3 | Kind::Climb | Kind::Lone => &[0],
        _ => &[0, 1],
    };
    let joiner = sim().join_at.is_some() && c.kind == Kind::Single;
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
                &errs[i],
                &mut rng,
            ));
        }
        if c.reg {
            for k in 0..neigh() {
                plots[site].extend(plots_of(
                    &w,
                    &c,
                    site,
                    100 + k,
                    (off, 0),
                    bias[i],
                    &errs[i],
                    &mut rng,
                ));
            }
        }
        if joiner && i == 0 {
            let from = sim().join_at.unwrap_or(0) * NS;
            plots[site].extend(
                plots_of(&w, &c, site, 2, (off, 0), bias[i], &errs[i], &mut rng)
                    .into_iter()
                    .filter(|p| p.time_ns >= from),
            );
        }
        degrade(&mut plots[site], i, &mut rng);
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let start_s = if c.kind == Kind::Pair { 10 + 12 } else { 0 };
    let run_s = if matches!(c.kind, Kind::Converge | Kind::Lone) {
        420
    } else {
        end_s_env().map_or(300, |e| e + 3)
    };
    let mut f = if c.reg {
        let mut tc = oa_track::fusion::fusion_tracker_config(&oa_track::DEFAULT_CONFIG, &w.sites);
        tc.out_capacity = 1 << 18;
        tc.max_tracks = 4096;
        let mut cfg = oa_track::fusion::fusion_config(tc);
        cfg.registration = true;
        cfg.log_assign = true;
        oa_track::fusion::fusion_new_network(&cfg, &w.sites).unwrap()
    } else {
        network_fusion(&w.sites, true, 4096)
    };
    match mode {
        Mode::Off => {}
        Mode::Flag => fusion_set_radar_split(&mut f, true, false),
        Mode::Free => fusion_set_radar_split(&mut f, true, true),
        Mode::Local(m) => fusion_set_local_tracks(&mut f, true, m),
        Mode::Count(n) => {
            fusion_set_local_tracks(&mut f, true, 0.25 * NM);
            let gate_nm: f64 = std::env::var("GATE_NM")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3.0);
            oa_track::fusion::fusion_set_local_count(&mut f, n, gate_nm * NM, |_, _, _, _| true);
        }
        Mode::Contested(win) => {
            fusion_set_local_tracks(&mut f, true, 0.25 * NM);
            oa_track::fusion::fusion_set_local_calibrated(&mut f, win, 0.25 * NM);
            oa_track::fusion::fusion_set_local_maybe(&mut f);
            oa_track::fusion::fusion_set_local_contested(&mut f, true);
        }
        Mode::Maybe(win) => {
            fusion_set_local_tracks(&mut f, true, 0.25 * NM);
            oa_track::fusion::fusion_set_local_calibrated(&mut f, win, 0.25 * NM);
            oa_track::fusion::fusion_set_local_maybe(&mut f);
        }
        Mode::Cal(win) => {
            fusion_set_local_tracks(&mut f, true, 0.25 * NM);
            oa_track::fusion::fusion_set_local_calibrated(&mut f, win, 0.25 * NM);
        }
        Mode::LocalReg(m) => {
            fusion_set_local_tracks(&mut f, true, m);
            fusion_set_local_registered(&mut f, true);
        }
    }
    let mut out = big_output();
    let mut roles: BTreeMap<u32, u8> = BTreeMap::new();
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
        if c.reg {
            for k in 0..neigh() {
                let toa = until - NS / 2;
                let (x, y, alt) = truth(&w, &c, 100 + k, toa as f64 / 1e9);
                let (lat, lon) =
                    unproject(&w.frame, x + 5.0 * rng.normal(), y + 5.0 * rng.normal()).unwrap();
                let var = 10.0f32 * 10.0;
                oa_track::fusion::fusion_adsb(
                    &mut f,
                    &oa_track::Measurement {
                        toa_ns: toa,
                        pos_cov_m2: [var, 0.0, var],
                        vel_cov_m2s2: [0.0; 3],
                        vel_east_mps: 0.0,
                        vel_north_mps: 0.0,
                        lat_e7: oa_track::to_e7(lat).unwrap(),
                        lon_e7: oa_track::to_e7(lon).unwrap(),
                        alt_ft: alt,
                        vrate_fpm: oa_track::NONE_I32,
                        addr: NEIGH_ADDR + 100 + k,
                        alt_quant_ft: 25,
                        sensor: 900,
                        ident: oa_track::NO_IDENT,
                        flags: 0,
                        category: 0,
                        vel_lag_s: 0.0,
                    },
                );
            }
        }
        fusion_advance(&mut f, until, &mut out);
        if c.reg && [60, 120, 180, 300].contains(&sec) {
            for (i, &r) in radars.iter().enumerate() {
                if let Some((st, _)) = oa_track::fusion::fusion_registration(&f, r) {
                    o.reg.push((
                        sec,
                        i,
                        [
                            st.range_m,
                            st.var_range_m2.sqrt(),
                            st.az_deg,
                            st.var_az_deg2.sqrt(),
                        ],
                        [bias[i].0, errs[i].az_bias_deg + bias[i].1],
                        st.used,
                    ));
                }
            }
        }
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
        presented(&w, &c, &f, sec, &mut roles, &mut o);
        if sec >= 60 {
            measure(&w, &c, &f, sec, &mut o);
            if trace {
                o.trace += &format!("{sec}:");
            }
            let ok = covered(&w, &c, &f, sec, &mut o.trace, trace);
            if sec == 60 {
                o.not_both_at_60 = !ok;
            } else if sec >= COVER_FROM_S {
                o.uncovered_s += i64::from(!ok);
                if !ok {
                    o.last_uncovered_s = sec;
                }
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
    let ls = fusion_local_stats(&f);
    (o.joins, o.unjoins, o.refused) = (ls.joins, ls.unjoins, ls.refused);
    o.cal = ls.cal;
    o.count = ls.count;
    o.maybe = ls.maybe;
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
        o.wrong_joins += usize::from(count.values().filter(|n| **n >= 3).count() > 1);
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

/// The presented level at second `sec`: what a controller would see, by each fresh live track's
/// role in the may-be-two groups (plain, presenting a tagged group, shown under). Counts the
/// presented columns from [`COVER_FROM_S`], and the role changes from 60 s.
fn presented(
    w: &World,
    c: &Cell,
    f: &Fusion,
    sec: i64,
    roles: &mut BTreeMap<u32, u8>,
    o: &mut Outcome,
) {
    let until = sec * NS;
    let n = aircraft_of(c.kind);
    // Role of every live track: 0 plain, 1 presents, 2 shown under.
    let mut now: BTreeMap<u32, u8> = BTreeMap::new();
    // (role, presenter, near each aircraft) of the fresh ones.
    let mut fresh: Vec<(u8, u32, [bool; 2])> = Vec::new();
    let tracing = std::env::var("TRACE_ONE").is_ok();
    let tracing_hid = std::env::var("TRACE_HID").is_ok();
    let mut desc = String::new();
    let mut all_desc = String::new();
    let labels_of = |k: u32| -> String {
        let a = fusion_assign_log(f);
        let mut c: BTreeMap<u32, usize> = BTreeMap::new();
        for i in 0..a.key.len() {
            if a.key[i] == k && until - a.t_ns[i] <= 60 * NS {
                *c.entry(a.label[i]).or_default() += 1;
            }
        }
        format!("{c:?}")
    };
    for (k, _) in tracker_live(fusion_tracker(f)) {
        let role = match fusion_maybe_presenter(f, k) {
            None => 0u8,
            Some(p) if p == k => 1,
            Some(_) => 2,
        };
        let pres = fusion_maybe_presenter(f, k).unwrap_or(k);
        now.insert(k, role);
        let Some((_, _, last)) = tracker_predict(fusion_tracker(f), k, until) else {
            continue;
        };
        let Some((row, _, _)) = tracker_predict(fusion_tracker(f), k, last) else {
            continue;
        };
        if tracing_hid {
            let pp = {
                let (row2, _, _) = tracker_predict(fusion_tracker(f), k, last).unwrap();
                project(
                    &w.frame,
                    f64::from(row2.lat_e7) / 1e7,
                    f64::from(row2.lon_e7) / 1e7,
                )
            };
            let t = last as f64 / 1e9;
            let d = |l: u32| {
                let a = truth(w, c, l, t);
                ((pp.0 - a.0).powi(2) + (pp.1 - a.1).powi(2)).sqrt()
            };
            all_desc += &format!(
                " [{k} role{role} age{} d0 {:.0} d1 {:.0} plots60 {}]",
                (until - last) / NS,
                d(0),
                d(1),
                labels_of(k)
            );
        }
        if (until - last) / NS > STALE_S {
            if tracing {
                desc += &format!(" [{k} STALE role{role}]");
            }
            continue;
        }
        let p = project(
            &w.frame,
            f64::from(row.lat_e7) / 1e7,
            f64::from(row.lon_e7) / 1e7,
        );
        let t = last as f64 / 1e9;
        if tracing && n == 2 {
            let d = |l: u32| {
                let a = truth(w, c, l, t);
                ((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt()
            };
            if d(0).min(d(1)) < 3000.0 {
                desc += &format!(
                    " [{k} role{role} pres{pres} age{} d0 {:.0} d1 {:.0}]",
                    (until - last) / NS,
                    d(0),
                    d(1)
                );
            }
        }
        let mut near = [false; 2];
        for (l, nr) in near.iter_mut().enumerate().take(n) {
            let a = truth(w, c, l as u32, t);
            *nr = ((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt() <= NM;
        }
        fresh.push((role, pres, near));
    }
    if n == 1 {
        let near_n = fresh.iter().filter(|t| t.2[0]).count();
        if o.second_at.is_none() && near_n >= 2 {
            o.second_at = Some(sec);
        }
        if let (Some(s0), None) = (o.second_at, o.tagged_after_s) {
            if fresh.iter().any(|t| t.0 != 0 && t.2[0]) {
                o.tagged_after_s = Some(sec - s0);
            }
        }
    }
    if sec < 60 {
        *roles = now;
        return;
    }
    for (k, r) in &now {
        match (roles.get(k).copied().unwrap_or(0), *r) {
            (0, 1) => o.flip_start += 1,
            (1, 0) => o.flip_end += 1,
            (1, 2) | (2, 1) => o.flip_swap += 1,
            _ => {}
        }
    }
    for (k, r) in roles.iter() {
        if *r == 1 && !now.contains_key(k) {
            o.flip_end += 1;
        }
    }
    *roles = now;
    if sec < COVER_FROM_S {
        return;
    }
    for l in 0..n {
        if !fresh.iter().any(|t| t.2[l]) {
            o.hid_s += 1;
            if tracing_hid {
                o.trace += &format!("{sec} hidden a{l}:{all_desc}\n");
            }
        }
    }
    let plain: Vec<&(u8, u32, [bool; 2])> = fresh.iter().filter(|t| t.0 == 0).collect();
    if n == 1 {
        o.pdup_s += i64::from(plain.iter().filter(|t| t.2[0]).count() >= 2);
        o.tag_single_s += i64::from(fresh.iter().any(|t| t.0 != 0 && t.2[0]));
    } else {
        let two_plain = plain.iter().enumerate().any(|(i, a)| {
            plain
                .iter()
                .enumerate()
                .any(|(j, b)| i != j && a.2[0] && b.2[1])
        });
        let tagged = fresh.iter().filter(|t| t.0 == 1).any(|g| {
            fresh.iter().any(|a| a.1 == g.1 && a.2[0]) && fresh.iter().any(|b| b.1 == g.1 && b.2[1])
        });
        // Targets a controller sees: each plain track, and each group once (it covers every
        // aircraft any of its tracks is near). Two aircraft are shown as two when two different
        // targets each cover one of them.
        let mut targets: Vec<[bool; 2]> = plain.iter().map(|t| t.2).collect();
        for g in fresh.iter().filter(|t| t.0 == 1) {
            let cov = |l: usize| fresh.iter().any(|a| a.1 == g.1 && a.2[l]);
            targets.push([cov(0), cov(1)]);
        }
        let two_shown = targets.iter().enumerate().any(|(i, a)| {
            targets
                .iter()
                .enumerate()
                .any(|(j, b)| i != j && a[0] && b[1])
        });
        if !two_plain {
            if tagged {
                o.pair_tag_s += 1;
            } else if two_shown {
                o.pair_mixed_s += 1;
            } else if plain.iter().any(|t| t.2[0] && t.2[1]) {
                o.one_plain_s += 1;
                if tracing {
                    o.trace += &format!("{sec}:{desc}\n");
                }
            }
        }
    }
}

/// Aircraft flown in a cell of this kind.
fn aircraft_of(kind: Kind) -> usize {
    match kind {
        Kind::Single | Kind::Turn | Kind::Turn3 | Kind::Climb | Kind::Lone => 1,
        _ => 2,
    }
}

/// Position errors and duplicates at second `sec`: each aircraft's distance to its nearest track
/// fed within [`STALE_S`] (forecast to the second), and for one aircraft the number of such tracks
/// within 1 NM of it at their last plot.
fn measure(w: &World, c: &Cell, f: &Fusion, sec: i64, o: &mut Outcome) {
    let until = sec * NS;
    let n = aircraft_of(c.kind);
    let mut near = 0;
    let mut best = [f64::INFINITY; 2];
    for (k, _) in tracker_live(fusion_tracker(f)) {
        let Some((row, _, last)) = tracker_predict(fusion_tracker(f), k, until) else {
            continue;
        };
        if (until - last) / NS > STALE_S {
            continue;
        }
        let p = project(
            &w.frame,
            f64::from(row.lat_e7) / 1e7,
            f64::from(row.lon_e7) / 1e7,
        );
        for (l, b) in best.iter_mut().enumerate().take(n) {
            let a = truth(w, c, l as u32, sec as f64);
            *b = b.min(((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt());
        }
        if n == 1 {
            let Some((row, _, _)) = tracker_predict(fusion_tracker(f), k, last) else {
                continue;
            };
            let q = project(
                &w.frame,
                f64::from(row.lat_e7) / 1e7,
                f64::from(row.lon_e7) / 1e7,
            );
            let a = truth(w, c, 0, last as f64 / 1e9);
            near += usize::from(((q.0 - a.0).powi(2) + (q.1 - a.1).powi(2)).sqrt() <= NM);
        }
    }
    let a = fusion_assign_log(f);
    for i in o.log_cursor..a.key.len() {
        let e = o.last_by.entry((a.label[i], a.key[i])).or_insert(i64::MIN);
        *e = (*e).max(a.t_ns[i]);
    }
    o.log_cursor = a.key.len();
    if sec >= COVER_FROM_S {
        let live: Vec<u32> = tracker_live(fusion_tracker(f))
            .into_iter()
            .map(|x| x.0)
            .collect();
        for l in 0..n as u32 {
            let mut d = f64::INFINITY;
            let mut fed = false;
            for (&(lab, k), &t) in &o.last_by {
                if lab != l || until - t > STALE_S * NS || !live.contains(&k) {
                    continue;
                }
                fed = true;
                if let Some((row, _, _)) = tracker_predict(fusion_tracker(f), k, until) {
                    let p = project(
                        &w.frame,
                        f64::from(row.lat_e7) / 1e7,
                        f64::from(row.lon_e7) / 1e7,
                    );
                    let a = truth(w, c, l, sec as f64);
                    d = d.min(((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt());
                }
            }
            o.nolabel_s += i64::from(!fed);
            o.far_s += i64::from(fed && d > NM);
        }
    }
    if sec >= COVER_FROM_S {
        o.errs.extend(best.iter().take(n).filter(|b| b.is_finite()));
    }
    if n == 1 && sec >= 40 && near >= 2 {
        o.dup_s += 1;
        o.last_dup_s = Some(sec);
    }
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
    let n = aircraft_of(c.kind);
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
                    err: false,
                    smooth: false,
                    code: 0,
                    reg: false,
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
                        err: false,
                        smooth: false,
                        code: 0,
                        reg: false,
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
            err: false,
            smooth: false,
            code: 0,
            reg: false,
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
            err: false,
            smooth: false,
            code: 0,
            reg: false,
        };
        let o = run(c, seed, Mode::Flag);
        assert_eq!(o.flagged_rows, 0, "seed {seed}");
        assert_eq!(o.live, 1, "seed {seed}");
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
                err: false,
                smooth: false,
                code: 0,
                reg: false,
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
        err: false,
        smooth: false,
        code: 0,
        reg: false,
    };
    let mode = if std::env::var("FREE").is_ok() {
        Mode::Free
    } else {
        Mode::Off
    };
    let o = run_with(c, seed, mode, true);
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
            err: false,
            smooth: false,
            code: 0,
            reg: false,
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
    let c = Cell {
        kind: Kind::Converge,
        pair: near(),
        sep_m: 0.3 * NM,
        bias: 0.0,
        err: false,
        smooth: false,
        code: 0,
        reg: false,
    };
    let freed: Vec<u64> = (1..=3)
        .map(|seed| run(c, seed, Mode::Free).freed_plots)
        .collect();
    assert_eq!(freed, [4, 4, 5]);
    for seed in 1..=3 {
        assert_eq!(run(c, seed, Mode::Off).freed_plots, 0, "off, seed {seed}");
        assert_eq!(
            run(c, seed, Mode::Flag).freed_plots,
            0,
            "flag only, seed {seed}"
        );
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p) as usize]
}

/// The runs of a cell and mode over the seeds of a set, four threads.
fn runs_of(c: Cell, mode: Mode, set: u64) -> Vec<Outcome> {
    let all: Vec<u64> = seeds(set).collect();
    let mut outs: Vec<(u64, Outcome)> = std::thread::scope(|sc| {
        let hs: Vec<_> = all
            .chunks(all.len().div_ceil(4))
            .map(|ch| {
                sc.spawn(move || ch.iter().map(|&s| (s, run(c, s, mode))).collect::<Vec<_>>())
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    outs.sort_by_key(|(s, _)| *s);
    outs.into_iter().map(|(_, o)| o).collect()
}

/// One line of the local-tracks tables: a cell in a mode.
fn local_line(name: &str, mname: &str, c: Cell, mode: Mode, set: u64) -> String {
    let outs = runs_of(c, mode, set);
    let n = outs.len();
    let hidden = outs.iter().filter(|o| o.uncovered_s > 0).count();
    let secs: i64 = outs.iter().map(|o| o.uncovered_s).sum();
    let nl_runs = outs.iter().filter(|o| o.nolabel_s > 0).count();
    let nl: i64 = outs.iter().map(|o| o.nolabel_s).sum();
    let fr_runs = outs.iter().filter(|o| o.far_s > 0).count();
    let fr: i64 = outs.iter().map(|o| o.far_s).sum();
    let extra = outs.iter().filter(|o| o.live > o.aircraft).count();
    let dups: Vec<&Outcome> = outs.iter().filter(|o| o.dup_s > 0).collect();
    let dup_secs: i64 = dups.iter().map(|o| o.dup_s).sum();
    let join_t =
        dups.iter().filter_map(|o| o.last_dup_s).sum::<i64>() as f64 / dups.len().max(1) as f64;
    let mut errs: Vec<f64> = outs.iter().flat_map(|o| o.errs.iter().copied()).collect();
    let runs = |f: &dyn Fn(&Outcome) -> i64| outs.iter().filter(|o| f(o) > 0).count();
    let secs_of = |f: &dyn Fn(&Outcome) -> i64| outs.iter().map(f).sum::<i64>();
    let mb = |f: &dyn Fn(&oa_track::fusion::MaybeStats) -> u64| {
        outs.iter().map(|o| f(&o.maybe)).sum::<u64>()
    };
    let pres = format!(
        "PRESENTED hidden runs {} secs {} | dup runs {} secs {} | single-tagged runs {} secs {} | pair-tagged runs {} secs {} | pair-mixed runs {} secs {} | pair-one-plain runs {} secs {} | flips start {} end {} swap {} | maybe started {} ended {} calobs {} designobs {} birth_refused {} birth_over {} apart_latched {} apart_refusals {} latch_ended {} edge_refused {} group_refused {} apart_refused {} rekey_births {}",
        runs(&|o| o.hid_s),
        secs_of(&|o| o.hid_s),
        runs(&|o| o.pdup_s),
        secs_of(&|o| o.pdup_s),
        runs(&|o| o.tag_single_s),
        secs_of(&|o| o.tag_single_s),
        runs(&|o| o.pair_tag_s),
        secs_of(&|o| o.pair_tag_s),
        runs(&|o| o.pair_mixed_s),
        secs_of(&|o| o.pair_mixed_s),
        runs(&|o| o.one_plain_s),
        secs_of(&|o| o.one_plain_s),
        outs.iter().map(|o| o.flip_start).sum::<u64>(),
        outs.iter().map(|o| o.flip_end).sum::<u64>(),
        outs.iter().map(|o| o.flip_swap).sum::<u64>(),
        mb(&|m| m.started),
        mb(&|m| m.ended),
        mb(&|m| m.obs_calibrated),
        mb(&|m| m.obs_design),
        mb(&|m| m.birth_refused),
        mb(&|m| m.birth_over),
        mb(&|m| m.apart_latched),
        mb(&|m| m.apart_refusals),
        mb(&|m| m.latch_ended),
        mb(&|m| m.edge_refused),
        mb(&|m| m.group_refused),
        mb(&|m| m.apart_refused),
        mb(&|m| m.rekey_births),
    );
    let mut tt: Vec<f64> = outs
        .iter()
        .filter_map(|o| o.tagged_after_s.map(|v| v as f64))
        .collect();
    let seen2 = outs.iter().filter(|o| o.second_at.is_some()).count();
    let tag_time = format!(
        "second-track-to-tag: runs with a second track {seen2}, tagged {} , p50 {:.0} p95 {:.0} max {:.0} s",
        tt.len(),
        pct(&mut tt, 0.5),
        pct(&mut tt, 0.95),
        tt.iter().copied().fold(f64::NAN, f64::max),
    );
    let pres = format!("{pres} | {tag_time}");
    format!(
        "{name} | {mname} | n {n} | {pres} | hidden runs {hidden} secs {secs} extra-at-end runs {extra} | nolabel runs {nl_runs} secs {nl} far runs {fr_runs} secs {fr} | dup runs {} secs {dup_secs} last-dup t {join_t:.0} | wrong joins {} | switches {} swapped keys {} | err p50 {:.0} p95 {:.0} | joins {} unjoins {} refused {} | cal turn {} uncal {} unmeetable {} unresolved {} same {} latched {} refs {} | count counted {} cover {} second {} conflict {} undone {} | hidden-last {}\n",
        dups.len(),
        outs.iter().map(|o| o.wrong_joins).sum::<usize>(),
        outs.iter().map(|o| o.switches).sum::<usize>(),
        outs.iter().map(|o| o.swapped_keys).sum::<usize>(),
        pct(&mut errs, 0.5),
        pct(&mut errs, 0.95),
        outs.iter().map(|o| o.joins).sum::<u64>(),
        outs.iter().map(|o| o.unjoins).sum::<u64>(),
        outs.iter().map(|o| o.refused).sum::<u64>(),
        outs.iter().map(|o| o.cal.turn_refused).sum::<u64>(),
        outs.iter().map(|o| o.cal.uncal_refused).sum::<u64>(),
        outs.iter().map(|o| o.cal.unmeetable).sum::<u64>(),
        outs.iter().map(|o| o.cal.unresolved).sum::<u64>(),
        outs.iter().map(|o| o.cal.same_obs).sum::<u64>(),
        outs.iter().map(|o| o.cal.latched).sum::<u64>(),
        outs.iter().map(|o| o.cal.refs_taken).sum::<u64>(),
        outs.iter().map(|o| o.count.counted).sum::<u64>(),
        outs.iter().map(|o| o.count.reset_cover).sum::<u64>(),
        outs.iter().map(|o| o.count.reset_second).sum::<u64>(),
        outs.iter().map(|o| o.count.reset_conflict).sum::<u64>(),
        outs.iter().map(|o| o.count.undone).sum::<u64>(),
        outs.iter().map(|o| o.last_uncovered_s).max().unwrap_or(0),
    )
}

/// The local-tracks tables. `SET` (0 looked at, 1 held out), `ERR` (1 for ATC-302 errors),
/// `GEOM` (near or far), `KINDS` (a comma list of names), `MODES` (comma list of off, free, 200,
/// 400, 800). Report only.
// REQ: OA-TRK-323
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn local_tracks_report() {
    for (i, name) in [(5usize, "PERSIST"), (6, "SPACING")] {
        if let Some(v) = std::env::var(name)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
        {
            oa_track::fusion::LOCAL_SIZES[i].store(v, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Some(m) = std::env::var("SIZEMUL")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        for (slot, v) in oa_track::fusion::LOCAL_SIZES
            .iter()
            .zip([4096usize, 8192, 256, 256, 4096, 0, 0, 0])
        {
            slot.store(m * v, std::sync::atomic::Ordering::Relaxed);
        }
    }
    if let Some(v) = std::env::var("FSKIP")
        .ok()
        .and_then(|v| v.parse::<u8>().ok())
    {
        oa_track::fusion::FORCED_SKIP.store(v, std::sync::atomic::Ordering::Relaxed);
    }
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let set: u64 = var("SET", "0").parse().unwrap();
    let err = var("ERR", "0") == "1";
    let (gname, pair) = if var("GEOM", "near") == "far" {
        ("far", (7usize, 8usize))
    } else {
        ("near", near())
    };
    let kinds = var("KINDS", "single,turn,climb,crossing,pair,converge,smooth");
    let modes = var("MODES", "off,free,200,400,800");
    let mut all = String::new();
    let code: u8 = var("CODE", "0").parse().unwrap();
    let mk = |kind, sep_m, smooth| Cell {
        kind,
        pair,
        sep_m,
        bias: 0.0,
        err,
        smooth,
        code,
        reg: var("REG", "0") == "1",
    };
    for kname in kinds.split(',') {
        let cells: Vec<(String, Cell)> = match kname {
            "single" => vec![("single".into(), mk(Kind::Single, 0.0, false))],
            "turn" => vec![("turn".into(), mk(Kind::Turn, 0.0, false))],
            "climb" => vec![("climb".into(), mk(Kind::Climb, 0.0, false))],
            "crossing" => vec![("crossing".into(), mk(Kind::Crossing, 0.0, false))],
            "crossalt" => vec![("crossalt".into(), mk(Kind::CrossAlt, 0.0, false))],
            "two" => [0.3, 0.5, 1.0, 1.5]
                .iter()
                .map(|m| (format!("two {m} NM"), mk(Kind::Two, m * NM, false)))
                .collect(),
            "pair" | "converge" | "smooth" => [0.1, 0.2, 0.3, 0.5, 1.0, 1.5]
                .iter()
                .map(|m| {
                    let kind = if kname == "pair" {
                        Kind::Pair
                    } else {
                        Kind::Converge
                    };
                    (
                        format!("{kname} {m} NM"),
                        mk(kind, m * NM, kname == "smooth"),
                    )
                })
                .collect(),
            "pair2" | "smooth2" => [100.0, 200.0]
                .iter()
                .map(|m| {
                    let kind = if kname == "pair2" {
                        Kind::Pair
                    } else {
                        Kind::Converge
                    };
                    (format!("{kname} {m} m"), mk(kind, *m, kname == "smooth2"))
                })
                .collect(),
            _ => Vec::new(),
        };
        for (name, c) in cells {
            for m in modes.split(',') {
                let mode = match m {
                    "off" => Mode::Off,
                    "free" => Mode::Free,
                    "reg" => Mode::LocalReg(400.0),
                    "maybe" => Mode::Maybe(8),
                    "contested" => Mode::Contested(8),
                    v if v.starts_with("count") => Mode::Count(v[5..].parse().unwrap()),
                    v if v.starts_with("cal") => Mode::Cal(v[3..].parse().unwrap()),
                    v => Mode::Local(v.parse().unwrap()),
                };
                all += &local_line(
                    &format!("[set{set} err{} {gname}] {name}", u8::from(err)),
                    m,
                    c,
                    mode,
                    set,
                );
            }
        }
    }
    panic!("\n{all}");
}

// REQ: OA-TRK-323
#[test]
fn local_tracks_join_one_aircraft_and_keep_two_apart() {
    let c = |kind, sep_m| Cell {
        kind,
        pair: near(),
        sep_m,
        bias: 0.0,
        err: false,
        smooth: false,
        code: 0,
        reg: false,
    };
    // One aircraft seen by two radars: a track each at first, then one.
    let joined: u64 = (1..=5)
        .map(|s| run(c(Kind::Single, 0.0), s, Mode::Local(400.0)).joins)
        .sum();
    assert!(joined >= 4, "{joined}");
    // Two aircraft 1 NM apart, one radar each: never one track.
    for seed in 1..=5 {
        let o = run(c(Kind::Pair, NM), seed, Mode::Local(200.0));
        assert_eq!(o.joins, 0, "seed {seed}");
        assert_eq!(o.live, 2, "seed {seed}");
    }
    // Two aircraft crossing at different altitudes: neither vanishes, no third track.
    for seed in 1..=5 {
        let o = run(c(Kind::CrossAlt, 0.0), seed, Mode::Local(400.0));
        assert_eq!(o.uncovered_s, 0, "seed {seed}");
        assert!(o.live <= 2, "seed {seed}");
    }
}

// REQ: OA-TRK-323
#[test]
fn local_tracks_off_is_the_detector_off() {
    for kind in [Kind::Single, Kind::Pair, Kind::Crossing] {
        let c = Cell {
            kind,
            pair: near(),
            sep_m: 0.5 * NM,
            bias: 1.0,
            err: false,
            smooth: false,
            code: 0,
            reg: false,
        };
        let off = run(c, 3, Mode::Off);
        assert_eq!((off.joins, off.unjoins, off.refused), (0, 0, 0));
    }
}

/// Registration estimates against the injected bias at 60, 120, 180, 300 s, averaged over the
/// seeds: range and azimuth estimate, their sigma, the true bias and the mean absolute error.
/// `ERR`, `GEOM`, `SET` as for the local-tracks report. Report only.
// REQ: OA-TRK-323
#[test]
#[ignore = "report: always fails to print"]
fn registration_report() {
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let err = var("ERR", "1") == "1";
    let set: u64 = var("SET", "0").parse().unwrap();
    let pair = if var("GEOM", "near") == "far" {
        (7, 8)
    } else {
        near()
    };
    let c = Cell {
        kind: Kind::Single,
        pair,
        sep_m: 0.0,
        bias: if err { 0.0 } else { 1.0 },
        err,
        smooth: false,
        code: 0,
        reg: true,
    };
    let outs = runs_of(c, Mode::Off, set);
    let mut text = String::new();
    for sec in [60i64, 120, 180, 300] {
        for r in 0..2usize {
            let rows: Vec<_> = outs
                .iter()
                .flat_map(|o| o.reg.iter())
                .filter(|x| x.0 == sec && x.1 == r)
                .collect();
            let n = rows.len().max(1) as f64;
            let m = |f: &dyn Fn(&&(i64, usize, [f64; 4], [f64; 2], u64)) -> f64| {
                rows.iter().map(f).sum::<f64>() / n
            };
            text += &format!(
                "t={sec:>3} radar {r} err{} {}: used {:.0} | range est {:+.1} sigma {:.1} true {:+.1} mean|err| {:.1} m | az est {:+.4} sigma {:.4} true {:+.4} mean|err| {:.4} deg\n",
                u8::from(err),
                if pair == (7, 8) { "far" } else { "near" },
                m(&|x| x.4 as f64),
                m(&|x| x.2[0]),
                m(&|x| x.2[1]),
                m(&|x| x.3[0]),
                m(&|x| (x.2[0] - x.3[0]).abs()),
                m(&|x| x.2[2]),
                m(&|x| x.2[3]),
                m(&|x| x.3[1]),
                m(&|x| (x.2[2] - x.3[1]).abs()),
            );
        }
    }
    panic!("\n{text}");
}

// REQ: OA-TRK-323
#[test]
fn the_counting_join_counts_nothing_when_off_and_never_joins_two_seen_aircraft() {
    let c = |kind| Cell {
        kind,
        pair: near(),
        sep_m: 0.5 * NM,
        bias: 0.0,
        err: false,
        smooth: false,
        code: 0,
        reg: false,
    };
    let off = run(c(Kind::Single), 3, Mode::Local(400.0));
    assert_eq!(off.count, oa_track::fusion::CountStats::default());
    // Two aircraft each seen by both radars all the time: each radar holds two tracks in the
    // gate, so the count never starts and nothing joins.
    for seed in 1..=3 {
        let o = run(c(Kind::Two), seed, Mode::Count(8));
        assert_eq!(o.joins, 0, "seed {seed}");
        assert!(o.count.reset_second > 0, "seed {seed}");
    }
}

// REQ: OA-TRK-323
#[test]
fn the_may_be_two_group_only_marks_rows_and_the_off_modes_carry_no_mark() {
    let marks = oa_track::O_CODE_CONFLICT | oa_track::O_SHOWN_UNDER;
    let c = Cell {
        kind: Kind::Single,
        pair: near(),
        sep_m: 0.0,
        bias: 0.0,
        err: false,
        smooth: false,
        code: 0,
        reg: false,
    };
    let mut seen_mark = false;
    for seed in 1..=3 {
        let off = run(c, seed, Mode::Cal(8));
        assert!(off.rows.iter().all(|r| r.4 & marks == 0), "seed {seed}");
        assert_eq!(off.maybe, oa_track::fusion::MaybeStats::default());
        let on = run(c, seed, Mode::Maybe(8));
        // The group never changes a position or a time, only the two flag bits (a join, which
        // the group does not make, would change the rows).
        if on.joins == off.joins && on.rows.len() == off.rows.len() {
            for (a, b) in on.rows.iter().zip(&off.rows) {
                assert_eq!(
                    (a.0, a.1, a.2, a.3, a.4 & !marks),
                    (b.0, b.1, b.2, b.3, b.4)
                );
            }
        }
        seen_mark |= on.rows.iter().any(|r| r.4 & marks != 0);
        // A group has one presenter for every key shown under it.
        assert!(
            on.maybe.under == 0 || on.maybe.presenting > 0,
            "seed {seed}"
        );
    }
    assert!(seen_mark);
}

// REQ: OA-TRK-323
#[test]
fn a_pair_seen_apart_is_latched_and_refused_as_a_group_and_a_join() {
    // Two aircraft each seen by one radar close from 10 NM to 0.3 NM: their tracks pass the band
    // between one and two pair gates, are latched apart, and every later observation of the pair
    // is refused. (A track that is dropped and born again close by is a new key with no record:
    // such a pair can still start once, which the report counts.)
    let c = Cell {
        kind: Kind::Converge,
        pair: near(),
        sep_m: 0.3 * NM,
        bias: 0.0,
        err: false,
        smooth: false,
        code: 0,
        reg: false,
    };
    for seed in 1..=3 {
        let o = run(c, seed, Mode::Maybe(8));
        assert!(o.maybe.apart_latched > 0, "seed {seed} {:?}", o.maybe);
        assert!(o.maybe.apart_refusals > 0, "seed {seed} {:?}", o.maybe);
        assert_eq!(o.maybe.presenting + o.maybe.under, 0, "seed {seed}");
        assert_eq!(o.joins, 0, "seed {seed}");
    }
}

/// One run of a cell with the seconds that show a real pair as one plain target listed with every
/// live track's role, presenter, age and distance to each aircraft. `SEED`, `KIND` (two, pair,
/// smooth), `SEP` (NM), `GEOM`, `REG`, `ERR`, `MODE` (cal8 or maybe). Report only.
#[test]
#[ignore = "diagnostic"]
fn one_plain_trace() {
    if std::env::var("TRACE_HID").is_err() {
        std::env::set_var("TRACE_ONE", "1");
    }
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let kind = match var("KIND", "two").as_str() {
        "pair" => Kind::Pair,
        "smooth" => Kind::Converge,
        _ => Kind::Two,
    };
    let sep: f64 = var("SEP", "1").parse().unwrap();
    let c = Cell {
        kind,
        pair: if var("GEOM", "near") == "far" {
            (7, 8)
        } else {
            near()
        },
        sep_m: sep * NM,
        bias: 0.0,
        err: var("ERR", "1") == "1",
        smooth: var("KIND", "two") == "smooth",
        code: 0,
        reg: var("REG", "1") == "1",
    };
    let mode = if var("MODE", "maybe") == "maybe" {
        Mode::Maybe(8)
    } else {
        Mode::Cal(8)
    };
    let o = run_with(c, var("SEED", "1").parse().unwrap(), mode, false);
    panic!(
        "one-plain secs {} pair-tag {}\n{}",
        o.one_plain_s, o.pair_tag_s, o.trace
    );
}
