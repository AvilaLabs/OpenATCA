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
    fusion_advance, fusion_assign_log, fusion_local_stats, fusion_plots_for_sensor,
    fusion_set_local_registered, fusion_set_local_tracks, fusion_set_radar_split,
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
    /// `Crossing` with the second aircraft 2,000 ft above the first (the shape of the DOT OIG
    /// AV-2012-179 figure: two aircraft crossing at different altitudes).
    CrossAlt,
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
    /// Local tracks joined within this many metres ([`fusion_set_local_tracks`]).
    Local(f64),
    /// [`Mode::Local`] with the registration filter's covariance for a registered radar.
    LocalReg(f64),
    /// The calibrated join with this many plots in a window (delta 0.25 NM).
    Cal(usize),
    /// The log-determinant term of the association cost, with local tracks at this distance
    /// (0 for none).
    LogDet(f64),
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
    /// Keys whose commonest aircraft in 200 to 270 s differs from that in 340 to 420 s.
    swapped_keys: usize,
    /// Plots in runs of one or two of an aircraft other than the key's commonest.
    stray_plots: usize,
    /// Wrong joins (as `wrong_joins`) that ended on another aircraft than they began on, for
    /// three plots or more.
    stayed_keys: usize,
    /// The rows with the flag bit removed, for byte comparison.
    rows: Vec<(i64, u32, i32, i32, u16)>,
    /// Diagnosis runs only: one record per plot.
    events: Vec<Ev>,
    /// Diagnosis runs only: the plots' assignments, `(t_ns, key, label, radar)`.
    assigns: Vec<(i64, u32, u32, u16)>,
}

/// A live track as forecast to a plot's time before the plot reaches the tracker (diagnosis).
#[derive(Clone, Default)]
struct Cand {
    key: u32,
    /// The plot less the forecast position, east and north, metres.
    d: (f64, f64),
    /// The forecast position covariance (east, east-north, north), m2.
    cov: [f64; 3],
    /// Plain Mahalanobis distance squared of that offset against the forecast covariance alone.
    chi2: f64,
}

/// What happened to one plot (diagnosis): its forensics row and the tracks near it.
#[derive(Clone, Default)]
struct Ev {
    t_ns: i64,
    radar: usize,
    label: u32,
    action: u8,
    sel: u32,
    sel_cost: f64,
    alt: u32,
    alt_cost: f64,
    ambiguous: bool,
    hold_run: u8,
    forced: bool,
    /// The plot's own aircraft: distance from the plot to it, and between the two aircraft, m.
    plot_err_m: f64,
    sep_m: f64,
    /// Cross-range and range sigma of the radar at the plot, m.
    sigma_cross_m: f64,
    sigma_range_m: f64,
    cands: Vec<Cand>,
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
    let north = if label == 1 && c.kind == Kind::Pair {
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
    run_full(c, seed, mode, trace, false)
}

/// [`run_with`] with the diagnosis switch: association forensics on, and each plot's neighbouring
/// tracks forecast to its time kept in `events`. It changes no decision.
#[allow(clippy::too_many_lines)]
fn run_full(c: Cell, seed: u64, mode: Mode, trace: bool, diag: bool) -> Outcome {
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
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let start_s = if c.kind == Kind::Pair { 10 + 12 } else { 0 };
    let run_s = if matches!(c.kind, Kind::Converge | Kind::Lone) {
        420
    } else {
        end_s_env().map_or(300, |e| e + 3)
    };
    let mut f = if c.reg || diag {
        let mut tc = oa_track::fusion::fusion_tracker_config(&oa_track::DEFAULT_CONFIG, &w.sites);
        tc.out_capacity = 1 << 18;
        tc.max_tracks = 4096;
        let mut cfg = oa_track::fusion::fusion_config(tc);
        cfg.registration = c.reg;
        cfg.log_assign = true;
        cfg.association_forensics = diag;
        oa_track::fusion::fusion_new_network(&cfg, &w.sites).unwrap()
    } else {
        network_fusion(&w.sites, true, 4096)
    };
    match mode {
        Mode::Off => {}
        Mode::Flag => fusion_set_radar_split(&mut f, true, false),
        Mode::Free => fusion_set_radar_split(&mut f, true, true),
        Mode::Local(m) => fusion_set_local_tracks(&mut f, true, m),
        Mode::LogDet(m) => {
            oa_track::fusion::fusion_set_assoc_logdet(&mut f, true);
            fusion_set_local_tracks(&mut f, m > 0.0, m);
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
    let mut next = vec![0usize; plots.len()];
    let mut o = Outcome {
        aircraft: labels.len(),
        ..Outcome::default()
    };
    let mut pending: Vec<Ev> = Vec::new();
    for sec in 1..=run_s {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if diag {
                for p in &list[next[si]..to] {
                    pending.push(snapshot(&w, &c, &f, si, p, &errs, &radars));
                }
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
        if diag {
            let fo = oa_track::fusion::fusion_forensics(&f);
            for i in 0..fo.t_ns.len() {
                let at = pending.iter().position(|e| {
                    e.t_ns == fo.t_ns[i]
                        && e.label == fo.label[i]
                        && e.radar == usize::from(fo.radar[i])
                });
                let mut e = at.map_or_else(
                    || Ev {
                        t_ns: fo.t_ns[i],
                        label: fo.label[i],
                        radar: usize::from(fo.radar[i]),
                        ..Ev::default()
                    },
                    |a| pending.swap_remove(a),
                );
                e.action = fo.action[i];
                e.sel = fo.selected_key[i];
                e.sel_cost = fo.selected_cost[i];
                e.alt = fo.alternate_key[i];
                e.alt_cost = fo.alternate_cost[i];
                e.ambiguous = fo.ambiguous[i];
                e.hold_run = fo.hold_run[i];
                e.forced = fo.forced[i];
                o.events.push(e);
            }
            oa_track::fusion::fusion_clear_forensics(&mut f);
            pending.clear();
        }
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
    let a = fusion_assign_log(&f);
    if diag {
        for i in 0..a.key.len() {
            o.assigns
                .push((a.t_ns[i], a.key[i], a.label[i], a.radar[i]));
        }
    }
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
        {
            let home = count
                .iter()
                .max_by_key(|&(l, n)| (*n, std::cmp::Reverse(*l)))
                .map_or(0, |(l, _)| *l);
            let mut runs: Vec<(u32, usize)> = Vec::new();
            for (_, l) in v.iter() {
                match runs.last_mut() {
                    Some(r) if r.0 == *l => r.1 += 1,
                    _ => runs.push((*l, 1)),
                }
            }
            o.stray_plots += runs
                .iter()
                .filter(|r| r.0 != home && r.1 <= 2)
                .map(|r| r.1)
                .sum::<usize>();
            if count.values().filter(|n| **n >= 3).count() > 1 {
                let (first, last) = (runs[0].0, runs[runs.len() - 1]);
                o.stayed_keys += usize::from(last.0 != first && last.1 >= 3);
            }
        }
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

/// The live tracks near a plot, forecast to its time, and what the plot's own aircraft and the
/// other one are doing (diagnosis).
fn snapshot(
    w: &World,
    c: &Cell,
    f: &Fusion,
    si: usize,
    p: &RadarPlot,
    errs: &[Errs],
    radars: &[usize],
) -> Ev {
    let ri = radars.iter().position(|&r| r == si).unwrap_or(0);
    let g = oa_track::radar::radar_geom(&w.sites[si]);
    let h = f64::from(p.alt_ft) * oa_track::radar::FT_M;
    let mut e = Ev {
        t_ns: p.time_ns,
        radar: si,
        label: p.label,
        ..Ev::default()
    };
    let Ok(geo) = oa_track::radar::polar_to_geodetic(&g, p.range_m, p.az_deg, h) else {
        return e;
    };
    let pp = project(&w.frame, geo.lat_deg, geo.lon_deg);
    let t_s = (p.time_ns - errs[ri].clock_ns) as f64 / 1e9;
    let (a, b) = (truth(w, c, 0, t_s), truth(w, c, 1, t_s));
    let own = if p.label == 0 { a } else { b };
    e.plot_err_m = ((pp.0 - own.0).powi(2) + (pp.1 - own.1).powi(2)).sqrt();
    e.sep_m = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
    e.sigma_range_m = errs[ri].sigma_range_m;
    e.sigma_cross_m = p.range_m * errs[ri].sigma_az_deg.to_radians();
    for (k, _) in tracker_live(fusion_tracker(f)) {
        let Some((row, _, _)) = tracker_predict(fusion_tracker(f), k, p.time_ns) else {
            continue;
        };
        let q = project(
            &w.frame,
            f64::from(row.lat_e7) / 1e7,
            f64::from(row.lon_e7) / 1e7,
        );
        let d = (pp.0 - q.0, pp.1 - q.1);
        if d.0.hypot(d.1) > 8000.0 {
            continue;
        }
        let cv = [
            f64::from(row.pos_cov_m2[0]),
            f64::from(row.pos_cov_m2[1]),
            f64::from(row.pos_cov_m2[2]),
        ];
        let det = cv[0] * cv[2] - cv[1] * cv[1];
        let chi2 = if det > 0.0 {
            (cv[2] * d.0 * d.0 - 2.0 * cv[1] * d.0 * d.1 + cv[0] * d.1 * d.1) / det
        } else {
            f64::NAN
        };
        e.cands.push(Cand {
            key: k,
            d,
            cov: cv,
            chi2,
        });
    }
    e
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
    format!(
        "{name} | {mname} | n {n} | hidden runs {hidden} secs {secs} extra-at-end runs {extra} | nolabel runs {nl_runs} secs {nl} far runs {fr_runs} secs {fr} | dup runs {} secs {dup_secs} last-dup t {join_t:.0} | wrong joins {} | switches {} swapped keys {} | err p50 {:.0} p95 {:.0} | joins {} unjoins {} refused {} | cal turn {} uncal {} unmeetable {} unresolved {} same {} latched {} refs {} | stray plots {} stayed keys {}\n",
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
        outs.iter().map(|o| o.stray_plots).sum::<usize>(),
        outs.iter().map(|o| o.stayed_keys).sum::<usize>(),
    )
}

/// The local-tracks tables. `SET` (0 looked at, 1 held out), `ERR` (1 for ATC-302 errors),
/// `GEOM` (near or far), `KINDS` (a comma list of names), `MODES` (comma list of off, free, 200,
/// 400, 800). Report only.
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
                    "ld" => Mode::LogDet(0.0),
                    "400ld" => Mode::LogDet(400.0),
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

/// Per wrong crossing run: the assignment history around the first wrong plot of each key, and
/// the causes counted. `SET` (1 held out), `ERR`, `GEOM`, `REG` as for the local-tracks report,
/// `JOIN` the join distance in metres (0 for off), `VERBOSE=1` to print every history. Report only.
// REQ: OA-TRK-323
#[test]
#[ignore = "report: always fails to print"]
#[allow(clippy::too_many_lines)]
fn crossing_mix_diagnosis() {
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let set: u64 = var("SET", "1").parse().unwrap();
    let join: f64 = var("JOIN", "400").parse().unwrap();
    let verbose = var("VERBOSE", "0") != "0";
    let verbose_all = var("VERBOSE", "0") == "2";
    let mut by_radar: BTreeMap<(u16, char), usize> = BTreeMap::new();
    let mode = if join > 0.0 {
        Mode::Local(join)
    } else {
        Mode::Off
    };
    let pair = if var("GEOM", "far") == "far" {
        (7usize, 8usize)
    } else {
        near()
    };
    let c = Cell {
        kind: Kind::Crossing,
        pair,
        sep_m: 0.0,
        bias: 0.0,
        err: var("ERR", "1") == "1",
        smooth: false,
        code: 0,
        reg: var("REG", "1") == "1",
    };
    let mut text = String::new();
    let mut causes: BTreeMap<String, usize> = BTreeMap::new();
    let (mut wrong_keys, mut stayed, mut stray_keys, mut stray_plots, mut runs_wrong) =
        (0, 0, 0, 0, 0);
    let (mut stray_only_runs, mut stayed_runs) = (0, 0);
    for seed in seeds(set) {
        let o = run_full(c, seed, mode, false, true);
        let mut by_key: BTreeMap<u32, Vec<(i64, u32, u16)>> = BTreeMap::new();
        for &(t, k, l, r) in &o.assigns {
            by_key.entry(k).or_default().push((t, l, r));
        }
        let mut home: BTreeMap<u32, u32> = BTreeMap::new();
        for (k, v) in &mut by_key {
            v.sort_unstable();
            let mut n: BTreeMap<u32, usize> = BTreeMap::new();
            for x in v.iter() {
                *n.entry(x.1).or_default() += 1;
            }
            home.insert(
                *k,
                n.into_iter()
                    .max_by_key(|&(l, m)| (m, std::cmp::Reverse(l)))
                    .map_or(0, |x| x.0),
            );
        }
        let (mut run_stayed, mut run_wrong) = (false, false);
        for (k, v) in &by_key {
            let mut n: BTreeMap<u32, usize> = BTreeMap::new();
            for x in v {
                *n.entry(x.1).or_default() += 1;
            }
            let is_wrong = n.values().filter(|m| **m >= 3).count() > 1;
            // Plots in a run of at most two of a label other than the key's commonest one.
            let h = home[k];
            let labels: Vec<u32> = v.iter().map(|x| x.1).collect();
            let mut i = 0;
            let mut runs: Vec<(u32, usize)> = Vec::new();
            while i < labels.len() {
                let mut j = i;
                while j < labels.len() && labels[j] == labels[i] {
                    j += 1;
                }
                runs.push((labels[i], j - i));
                i = j;
            }
            let short_other: usize = runs
                .iter()
                .filter(|r| r.0 != h && r.1 <= 2)
                .map(|r| r.1)
                .sum();
            stray_plots += short_other;
            if !is_wrong {
                continue;
            }
            wrong_keys += 1;
            run_wrong = true;
            // The key ends on a label other than the one it began with, for three plots or more.
            let first = labels[0];
            let last_run = runs.last().copied().unwrap_or((first, 0));
            let kept = last_run.0 != first && last_run.1 >= 3;
            stayed += usize::from(kept);
            stray_keys += usize::from(!kept);
            run_stayed |= kept;
            // First plot after the key's first run whose label differs from it.
            let Some(fw) = labels.iter().position(|&l| l != first) else {
                continue;
            };
            let (t_w, l_w, r_w) = v[fw];
            let ev = o
                .events
                .iter()
                .find(|e| e.t_ns == t_w && e.label == l_w && e.radar == usize::from(r_w));
            let other = 1 - l_w;
            let other_ev = o
                .events
                .iter()
                .filter(|e| e.label == other && e.radar == usize::from(r_w))
                .min_by_key(|e| (e.t_ns - t_w).abs());
            let Some(e) = ev else { continue };
            let sig = e.sigma_cross_m.max(e.sigma_range_m);
            let own_trk = e
                .cands
                .iter()
                .filter(|cd| home.get(&cd.key) == Some(&l_w) && cd.key != *k)
                .min_by(|a, b| a.chi2.total_cmp(&b.chi2));
            let chosen = e.cands.iter().find(|cd| cd.key == *k);
            let other_present = other_ev.is_some_and(|x| (x.t_ns - t_w).abs() < 6 * NS);
            let cause = if e.sep_m < 2.0 * sig {
                "A separation under twice the radar's own plot sigma (cannot be told apart)"
                    .to_string()
            } else if e.forced {
                "B hold ran out (forced plot)".to_string()
            } else if own_trk.is_none() {
                "C aircraft's own track not near (absent, lost or not yet formed)".to_string()
            } else if let (Some(ot), Some(ch)) = (own_trk, chosen) {
                if ot.chi2 < ch.chi2 {
                    "D own track had the lower chi-square, plot went elsewhere (solver or cost cap)"
                        .to_string()
                } else {
                    "E own track had the higher chi-square (noise, separation over the resolution)"
                        .to_string()
                }
            } else {
                "F chosen track not in the snapshot".to_string()
            };
            *causes.entry(cause.clone()).or_default() += 1;
            text += &format!(
                "seed {seed} key {k:x} radar {r_w} first wrong plot t={:.1}s label {l_w} (key began on {first}, commonest {h}) runs {runs:?} stayed {kept}\n   cause: {cause}\n   sep {:.0} m, sigma cross {:.0} range {:.0}, plot error {:.0} m, other aircraft's plot in this scan: {} ({}), action {} ambiguous {} hold_run {} forced {} sel {:x} cost {:.2} alt {:x} cost {:.2}\n",
                t_w as f64 / 1e9, e.sep_m, e.sigma_cross_m, e.sigma_range_m, e.plot_err_m,
                other_present, other_ev.map_or(-1, |x| x.action as i32),
                e.action, e.ambiguous, e.hold_run, e.forced, e.sel & 0xffff, e.sel_cost, e.alt & 0xffff, e.alt_cost
            );
            *by_radar
                .entry((r_w, cause.chars().next().unwrap_or('?')))
                .or_default() += 1;
            if verbose && (verbose_all || !cause.starts_with('A')) {
                let mut near_evs: Vec<&Ev> = o
                    .events
                    .iter()
                    .filter(|x| {
                        x.label < 100
                            && x.radar == usize::from(r_w)
                            && (x.t_ns - t_w).abs() <= 30 * NS
                    })
                    .collect();
                near_evs.sort_by_key(|x| x.t_ns);
                for x in near_evs {
                    text += &format!(
                        "     t={:.1} label {} act {} sel {:x} c {:.1} alt {:x} c {:.1} amb {} hr {} forced {} sep {:.0} perr {:.0} |",
                        x.t_ns as f64 / 1e9, x.label, x.action, x.sel & 0xffff, x.sel_cost, x.alt & 0xffff, x.alt_cost, x.ambiguous, x.hold_run, x.forced, x.sep_m, x.plot_err_m
                    );
                    for cd in x
                        .cands
                        .iter()
                        .filter(|cd| home.get(&cd.key).is_some_and(|h| *h < 100))
                    {
                        text += &format!(
                            " [{:x} home {} d ({:.0},{:.0}) sig ({:.0},{:.0}) chi2 {:.1}]",
                            cd.key & 0xffff,
                            home.get(&cd.key).copied().map_or(-1, |h| h as i64),
                            cd.d.0,
                            cd.d.1,
                            cd.cov[0].sqrt(),
                            cd.cov[2].sqrt(),
                            cd.chi2
                        );
                    }
                    text += "\n";
                }
            }
        }
        runs_wrong += usize::from(run_wrong);
        stayed_runs += usize::from(run_stayed);
        stray_only_runs += usize::from(run_wrong && !run_stayed);
    }
    let mut sum = String::new();
    for (k, v) in &causes {
        sum += &format!("{v:>4}  {k}\n");
    }
    for ((r, k), v) in &by_radar {
        sum += &format!("radar {r} cause {k}: {v}\n");
    }
    panic!(
        "\nset {set} err {} reg {} join {join} {}\nwrong keys (test's count) {wrong_keys}: ended on the other aircraft {stayed}, did not {stray_keys}; runs with any wrong key {runs_wrong} (stayed {stayed_runs}, stray only {stray_only_runs}); stray plots (runs of 1-2 plots of the other label) over all keys {stray_plots}\n{sum}\n{text}",
        u8::from(c.err), u8::from(c.reg), if pair == (7, 8) { "far" } else { "near" }
    );
}
