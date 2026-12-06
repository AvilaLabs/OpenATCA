//! The single-aircraft, turn, climb, crossing, close-pair and converging cells of the radar-split
//! study, on synthetic aircraft seen by two radars, with the fusion as it stands (no detector
//! switch). Counts hidden runs, duplicate tracks and swapped keys per cell. Synthetic only. The
//! report is `#[ignore]`d for its size: run it in release mode with
//! `cargo test --release -p oa-track --test radar_split -- --ignored --nocapture`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::type_complexity,
    dead_code
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::{project, unproject};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_plots_for_sensor, fusion_tracker, Fusion,
};
use oa_track::radar::RadarPlot;
use oa_track::{output_clear, tracker_live, tracker_predict};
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

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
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
    last_uncovered_s: i64,
    joined: u64,
    blocked_disagree: u64,
    blocked_formation: u64,
    blocked_alt: u64,
    blocked_code: u64,
    equal_code: u64,
    blocked_nocode: u64,
    blocked_dup: u64,
    joined_wrong: u64,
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
fn plots_of(
    w: &World,
    c: &Cell,
    (site, label): (usize, u32),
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

/// One second's ADS-B reports of the registration cells' reference neighbours.
fn feed_neighbours(f: &mut Fusion, w: &World, c: &Cell, until: i64, rng: &mut Rng) {
    for k in 0..neigh() {
        let toa = until - NS / 2;
        let (x, y, alt) = truth(w, c, 100 + k, toa as f64 / 1e9);
        let (lat, lon) =
            unproject(&w.frame, x + 5.0 * rng.normal(), y + 5.0 * rng.normal()).unwrap();
        let var = 10.0f32 * 10.0;
        oa_track::fusion::fusion_adsb(
            f,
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

/// A cell's world, its random stream after the draws, its plots, each radar's bias and errors,
/// and the labels of its aircraft.
struct Setup {
    w: World,
    rng: Rng,
    plots: Vec<Vec<RadarPlot>>,
    bias: Vec<(f64, f64)>,
    errs: Vec<Errs>,
    labels: &'static [u32],
}

fn setup(c: &Cell, seed: u64) -> Setup {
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
                c,
                (site, label),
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
                    c,
                    (site, 100 + k),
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
                plots_of(&w, c, (site, 2), (off, 0), bias[i], &errs[i], &mut rng)
                    .into_iter()
                    .filter(|p| p.time_ns >= from),
            );
        }
        degrade(&mut plots[site], i, &mut rng);
        plots[site].sort_by_key(|p| p.time_ns);
    }
    Setup {
        w,
        rng,
        plots,
        bias,
        errs,
        labels,
    }
}

/// [`run`], optionally keeping a per-second trace of a Converge run.
#[allow(clippy::too_many_lines)]
fn run_with(c: Cell, seed: u64, mode: Mode, trace: bool) -> Outcome {
    let Setup {
        w,
        mut rng,
        plots,
        bias,
        errs,
        labels,
    } = setup(&c, seed);
    let radars = [c.pair.0, c.pair.1];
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
    if std::env::var("JOIN").as_deref() == Ok("0") {
        oa_track::fusion::fusion_set_birth_join(&mut f, false);
    }
    let Mode::Off = mode;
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
        if c.reg {
            feed_neighbours(&mut f, &w, &c, until, &mut rng);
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
            o.rows.push((
                out.t_ns[i],
                out.addr[i],
                out.lat_e7[i],
                out.lon_e7[i],
                flags,
            ));
        }
        output_clear(&mut out);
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
    }
    o.live = tracker_live(fusion_tracker(&f)).len();
    let st = oa_track::fusion::fusion_stats(&f);
    (o.joined, o.blocked_disagree, o.blocked_formation) = (
        st.join_made,
        st.join_blocked_disagree,
        st.join_blocked_formation,
    );
    (o.blocked_alt, o.blocked_code, o.equal_code) = (
        st.join_blocked_altitude,
        st.join_blocked_code_differs,
        st.join_made,
    );
    (o.blocked_nocode, o.blocked_dup) = (st.join_blocked_no_code, st.join_blocked_code_shared);
    o.joined_wrong = st.join_undone_split + st.join_undone_code + st.join_undone_altitude;
    let a = fusion_assign_log(&f);
    let mut by_key: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..a.key.len() {
        by_key
            .entry(a.key[i])
            .or_default()
            .push((a.t_ns[i], a.label[i]));
    }
    for (&key, v) in by_key.iter_mut() {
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
            if x != y && std::env::var("SWAPDUMP").is_ok() {
                let mut runs: Vec<(u32, u16, i64, i64, usize)> = Vec::new();
                let idx: Vec<usize> = (0..a.key.len()).filter(|&i| a.key[i] == key).collect();
                let mut idx = idx;
                idx.sort_by_key(|&i| a.t_ns[i]);
                for i in idx {
                    let (l, r, t) = (a.label[i], a.radar[i], a.t_ns[i] / NS);
                    match runs.last_mut() {
                        Some(g) if g.0 == l && g.1 == r => {
                            g.3 = t;
                            g.4 += 1;
                        }
                        _ => runs.push((l, r, t, t, 1)),
                    }
                }
                eprintln!("SWAP sep {} seed {seed} key {key} {x}->{y}: {runs:?}", c.sep_m);
            }
        }
    }
    o
}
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

/// One line of the table: a cell.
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
    let mut errs: Vec<f64> = outs.iter().flat_map(|o| o.errs.iter().copied()).collect();
    let chi = 0;
    format!(
        "{name} | {mname} | n {n} | CHI {chi} | JOIN joined {} blocked-disagree {} blocked-formation {} blocked-altitude {} blocked-code {} joined-equal-code {} blocked-nocode {} blocked-dup {} joins-undone {} | hidden runs {hidden} secs {secs} extra-at-end runs {extra} | nolabel runs {nl_runs} secs {nl} far runs {fr_runs} secs {fr} | dup runs {} secs {dup_secs} | wrong joins {} | switches {} swapped keys {} | err p50 {:.0} p95 {:.0} | hidden-last {}\n",
        outs.iter().map(|o| o.joined).sum::<u64>(),
        outs.iter().map(|o| o.blocked_disagree).sum::<u64>(),
        outs.iter().map(|o| o.blocked_formation).sum::<u64>(),
        outs.iter().map(|o| o.blocked_alt).sum::<u64>(),
        outs.iter().map(|o| o.blocked_code).sum::<u64>(),
        outs.iter().map(|o| o.equal_code).sum::<u64>(),
        outs.iter().map(|o| o.blocked_nocode).sum::<u64>(),
        outs.iter().map(|o| o.blocked_dup).sum::<u64>(),
        outs.iter().map(|o| o.joined_wrong).sum::<u64>(),
        dups.len(),
        outs.iter().map(|o| o.wrong_joins).sum::<usize>(),
        outs.iter().map(|o| o.switches).sum::<usize>(),
        outs.iter().map(|o| o.swapped_keys).sum::<usize>(),
        pct(&mut errs, 0.5),
        pct(&mut errs, 0.95),
        outs.iter().map(|o| o.last_uncovered_s).max().unwrap_or(0),
    )
}

/// The tables. `SET` (0 looked at, 1 held out), `ERR` (1 for ATC-302 errors), `REG` (1 for the
/// registration filter on), `GEOM` (near or far), `KINDS` (a comma list of names), `END_S` (run
/// length). Report only.
// REQ: OA-TRK-323
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn local_tracks_report() {
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let set: u64 = var("SET", "0").parse().unwrap();
    let err = var("ERR", "0") == "1";
    let (gname, pair) = if var("GEOM", "near") == "far" {
        ("far", (7usize, 8usize))
    } else {
        ("near", near())
    };
    let kinds = var("KINDS", "single,turn,climb,crossing,pair,converge,smooth");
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
            all += &local_line(
                &format!("[set{set} err{} {gname}] {name}", u8::from(err)),
                "off",
                c,
                Mode::Off,
                set,
            );
        }
    }
    panic!("\n{all}");
}
