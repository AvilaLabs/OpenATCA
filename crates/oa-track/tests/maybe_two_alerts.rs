//! The same cells as `double_alerts.rs` (w1-10) with the suspected-split table of the nets
//! filled from the truth: every live track is given its aircraft's label from the assignment log
//! so far (the commonest label of the plots it has taken), and the tracks of one aircraft are one
//! group, the group id the least key. This is the BEST CASE of the feature: the table the tracker
//! would give if it knew which tracks were one aircraft, never wrong and never late. Synthetic
//! only. The cells are `#[ignore]`d for their size; run in release mode with
//! `cargo test --release -p oa-track --test maybe_two_alerts -- --ignored --nocapture`.
//! Environment: `DA_CELLS` (a comma list of `a`, `b`, `c`, `d`, default all), `DA_SEEDS` (default
//! 200), `DA_THREADS` (default 3), `DA_GEOM` (`near`, `far` or `both`), `DA_GROUPS` (`1`, the
//! default, gives the table; `0` gives none, which must reproduce `double_alerts.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::single_element_loop
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::unproject;
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_adsb, fusion_advance, fusion_assign_log, fusion_plots_for_sensor, fusion_tracker, Fusion,
};
use oa_track::radar::RadarPlot;
use oa_track::{
    output_clear, r95_m_of, tracker_live, tracker_predict, O_COAST, O_CODE_CONFLICT, O_HAS_ALT,
    O_SHOWN_UNDER, O_UNCERTAIN,
};
use std::collections::BTreeMap;

const NM: f64 = 1852.0;
const NEIGH: u32 = 20;
const NEIGH_ADDR: u32 = 0x00A1_0000;
const V: f64 = 120.0;

/// What flies.
#[derive(Clone, Copy, PartialEq)]
enum Sc {
    /// One aircraft, level at 20,000 ft.
    Level,
    /// One aircraft climbing 27 ft a second.
    Climb,
    /// One aircraft turning 90 degrees at 1.5 degrees a second from 100 s.
    Turn,
    /// One aircraft descending 25 ft a second (1,500 ft/min) from 10,000 ft over flat terrain.
    Descent,
    /// Aircraft 0 level at 20,000 ft; aircraft 1 flies north-east at the same speed and passes
    /// it at 150 s, its closest approach `d_m` metres horizontally and `dz_ft` feet above.
    Pair { d_m: f64, dz_ft: i32 },
}

#[derive(Clone, Copy)]
struct Cell {
    sc: Sc,
    pair: (usize, usize),
    /// Which radars see aircraft 0 and aircraft 1: bit 0 the first radar, bit 1 the second.
    vis: [u8; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    /// No table at all, the tracker as it is today.
    Plain,
    /// The tracker's own may-be-two groups give the table (row w1-10), as the session does.
    Maybe,
}

fn truth(w: &World, c: &Cell, label: u32, t_s: f64) -> (f64, f64, i32) {
    let x0 = (w.xy[c.pair.0].0 + w.xy[c.pair.1].0) / 2.0;
    let y0 = w.xy[c.pair.0].1 + 40_000.0;
    if label >= 100 {
        let k = f64::from(label - 100);
        return (
            x0 + V * t_s + (k % 5.0 - 2.0) * 3000.0,
            y0 + 6000.0 + (k / 5.0).floor() * 3000.0,
            15_000 + 250 * (label - 100) as i32,
        );
    }
    match (c.sc, label) {
        (Sc::Turn, _) => {
            let (t0, rate) = (100.0, f64::to_radians(1.5));
            let t1 = t0 + 90.0 / 1.5;
            let r = V / rate;
            if t_s <= t0 {
                (x0 + V * t_s, y0, 20_000)
            } else if t_s <= t1 {
                let a = rate * (t_s - t0);
                (x0 + V * t0 + r * a.sin(), y0 + r * (1.0 - a.cos()), 20_000)
            } else {
                (x0 + V * t0 + r, y0 + r + V * (t_s - t1), 20_000)
            }
        }
        (Sc::Climb, _) => (x0 + V * t_s, y0, 20_000 + (t_s * 27.0) as i32),
        (Sc::Descent, _) => (x0 + V * t_s, y0, 10_000 - (t_s * 25.0) as i32),
        (Sc::Pair { d_m, dz_ft }, 1) => {
            // Relative to aircraft 0 the second flies a line whose closest approach, at 150 s, is
            // `d_m` along the perpendicular of the relative velocity.
            let vb = V * std::f64::consts::FRAC_1_SQRT_2;
            let (ux, uy) = (vb - V, vb);
            let un = (ux * ux + uy * uy).sqrt();
            let (nx, ny) = (uy / un, -ux / un);
            let (ax, ay) = (x0 + V * 150.0, y0);
            (
                ax + d_m * nx + vb * (t_s - 150.0),
                ay + d_m * ny + vb * (t_s - 150.0),
                20_000 + dz_ft,
            )
        }
        _ => (x0 + V * t_s, y0, 20_000),
    }
}

/// ATC-302 errors of one radar, as in `radar_split.rs`: noise, azimuth bias, sensor offset, clock
/// offset, scan period.
#[derive(Clone, Copy)]
struct Errs {
    sigma_range_m: f64,
    sigma_az_deg: f64,
    az_bias_deg: f64,
    offset_m: (f64, f64),
    clock_ns: i64,
    period_s: i64,
}

#[allow(clippy::too_many_arguments)]
fn plots_of(
    w: &World,
    c: &Cell,
    site: usize,
    label: u32,
    offset_ns: i64,
    e: &Errs,
    rng: &mut Rng,
) -> Vec<RadarPlot> {
    let g = oa_track::radar::radar_geom(&w.sites[site]);
    (0..)
        .map(|k| (10 + e.period_s * k) * NS + offset_ns + i64::from(label) * 10_000_000)
        .take_while(|t| *t <= 297 * NS)
        .map(|t_ns| {
            let (x, y, alt) = truth(w, c, label, t_ns as f64 / 1e9);
            let (lat, lon) = unproject(&w.frame, x + e.offset_m.0, y + e.offset_m.1).unwrap();
            let h = f64::from(alt) * oa_track::radar::FT_M;
            let (rho, az) = oa_track::radar::polar_of(&g, lat, lon, h);
            RadarPlot {
                time_ns: t_ns + e.clock_ns,
                range_m: rho + e.sigma_range_m * rng.normal(),
                az_deg: (az + e.sigma_az_deg * rng.normal() + e.az_bias_deg).rem_euclid(360.0),
                alt_ft: alt,
                addr: if label >= 100 {
                    NEIGH_ADDR + label
                } else {
                    oa_track::NO_ADDR
                },
                label,
                mode_a: oa_track::radar::NONE_CODE,
            }
        })
        .collect()
}

/// The conflict-alert settings the replay and the demonstration engine use (a preview adaptation:
/// 3 NM, 1,000 ft, 60 s look-ahead, 5 s hysteresis). Not a facility's.
fn ca_state() -> (
    oa_ca::CaState,
    oa_ca::AlertLog,
    oa_ca::EventLog,
    oa_safety::net::StateTable,
) {
    let volume = oa_ca::Volume {
        area: oa_ca::Area::Box {
            lat_min_e7: -900_000_000,
            lat_max_e7: 900_000_000,
            lon_min_e7: -1_800_000_000,
            lon_max_e7: 1_800_000_000,
        },
        alt_lo_ft: i32::MIN,
        alt_hi_ft: i32::MAX,
        h_m: 3.0 * NM,
        v_ft: 1000.0,
    };
    let n = 256;
    let cfg = oa_ca::CaConfig {
        max_tracks: n,
        max_open: n * 16,
        max_candidates: n * 16,
        look_ahead_ns: 60 * NS,
        hysteresis_ns: 5 * NS,
        work_budget: 50_000_000,
        eval_budget: n * 16,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 20_000.0,
        default_volume: volume,
        volumes: [volume; oa_ca::MAX_VOLUMES],
        n_volumes: 0,
    };
    (
        oa_ca::ca_new(&cfg).unwrap(),
        oa_ca::alert_log_new(100_000).unwrap(),
        oa_ca::event_log_new(n).unwrap(),
        oa_safety::net::state_table_new(10 * NS, 0).unwrap(),
    )
}

fn msaw_cfg() -> oa_msaw::MsawConfig {
    oa_msaw::MsawConfig {
        max_tracks: 256,
        max_open: 64,
        track_budget: 256,
        look_ahead_s: 60.0,
        warning_s: 20.0,
        samples: 13,
        hysteresis_ns: 5 * NS,
        terrain_clearance_ft: 500,
        obstacle_clearance_ft: 500,
        max_speed_mps: 400.0,
        wide_degrade_share: 0.5,
        approach_allowance_ft: 300,
        approach_min_clearance_ft: 100,
        departure_min_clearance_ft: 100,
        velocity_uncertainty_mps: 5.0,
        max_altitude_age_s: 12.0,
        stale_hold_s: 30.0,
        altitude_loss_degrade_share: 0.5,
        terminal_lookahead_s: 15.0,
        capture_heading_deg: 30.0,
        corridors: Box::default(),
    }
}

/// Flat terrain at 6,000 ft: the floor is 6,500 ft with the 500 ft clearance.
fn flat_floor(_: &oa_msaw::SamplePoint) -> oa_msaw::FloorSample {
    oa_msaw::FloorSample {
        terrain_ft: 6000,
        obstacle_ft: oa_msaw::FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: oa_msaw::FLOOR_NONE,
        gtm_clearance_ft: oa_msaw::FLOOR_NONE,
        apt_clearance_ft: oa_msaw::FLOOR_NONE,
        apt_ceiling_ft: oa_msaw::FLOOR_NONE,
    }
}

/// One row of the nets: a track forecast to the second.
struct Row {
    addr: u32,
    lat: f64,
    lon: f64,
    ve: f32,
    vn: f32,
    r95: f32,
    alt: f32,
    vr: f32,
    flags: u16,
}

/// The nets and their records over one run.
struct Nets {
    ca: (
        oa_ca::CaState,
        oa_ca::AlertLog,
        oa_ca::EventLog,
        oa_safety::net::StateTable,
    ),
    ca_rows: Vec<oa_ca::CaTrack>,
    ms: oa_msaw::MsawState,
    ms_alerts: oa_msaw::AlertLog,
    ms_skips: oa_msaw::SkipLog,
    ms_net: oa_safety::net::StateTable,
    ms_inh: Box<oa_safety::inhibit::InhibitTable>,
    ms_rows: Vec<oa_msaw::MsawTrack>,
    with_msaw: bool,
    /// Closed alerts before the run's end (stops).
    ca_stops: usize,
    /// Group rows refused by the tables, both nets.
    refused: u64,
}

fn nets_new(with_msaw: bool) -> Nets {
    let cfg = msaw_cfg();
    Nets {
        ca: ca_state(),
        ca_rows: Vec::new(),
        ms: oa_msaw::msaw_new(&cfg).unwrap(),
        ms_alerts: oa_msaw::alert_log_new(10_000).unwrap(),
        ms_skips: oa_msaw::skip_log_new(100_000).unwrap(),
        ms_net: oa_safety::net::state_table_new(10 * NS, 2 * NS).unwrap(),
        ms_inh: Box::new(oa_safety::inhibit::inhibits_new()),
        ms_rows: Vec::new(),
        with_msaw,
        ca_stops: 0,
        refused: 0,
    }
}

/// One cycle of both nets at `t_ns` over `rows`.
fn cycle(n: &mut Nets, t_ns: i64, rows: &[Row], groups: &[(u32, u32)]) {
    n.ca_rows.clear();
    n.ms_rows.clear();
    for r in rows {
        let flags_ca = (if r.flags & O_COAST != 0 {
            oa_ca::F_COAST
        } else {
            0
        }) | (if r.flags & O_UNCERTAIN != 0 {
            oa_ca::F_UNCERTAIN
        } else {
            0
        });
        n.ca_rows.push(oa_ca::CaTrack {
            lat_deg: r.lat,
            lon_deg: r.lon,
            addr: r.addr,
            vel_east_mps: r.ve,
            vel_north_mps: r.vn,
            r95_m: r.r95,
            alt_ft: r.alt,
            vrate_fpm: r.vr,
            flags: flags_ca,
            ground: oa_ca::AIRBORNE,
        });
        n.ms_rows.push(oa_msaw::MsawTrack {
            lat_deg: r.lat,
            lon_deg: r.lon,
            addr: r.addr,
            vel_east_mps: r.ve,
            vel_north_mps: r.vn,
            r95_m: r.r95,
            alt_ft: r.alt,
            vrate_fpm: r.vr,
            flags: (if r.flags & O_COAST != 0 {
                oa_msaw::F_COAST
            } else {
                0
            }) | (if r.flags & O_UNCERTAIN != 0 {
                oa_msaw::F_UNCERTAIN
            } else {
                0
            }),
            ground: oa_msaw::AIRBORNE,
            alt_age_s: 0.0,
            alt_change_10s_ft: f32::NAN,
            ground_ft: f32::NAN,
        });
    }
    let (st, closed, ev, net) = &mut n.ca;
    n.refused += oa_ca::ca_set_groups(st, groups);
    oa_ca::event_log_clear(ev);
    oa_ca::ca_cycle(st, t_ns, &n.ca_rows, closed, ev, net);
    n.ca_stops = closed.items.len();
    if n.with_msaw {
        n.refused += oa_msaw::msaw_set_groups(&mut n.ms, groups);
        oa_msaw::msaw_plan(&mut n.ms, t_ns, &n.ms_rows, &mut n.ms_skips);
        let floors: Vec<oa_msaw::FloorSample> =
            oa_msaw::msaw_points(&n.ms).iter().map(flat_floor).collect();
        oa_msaw::msaw_evaluate(
            &mut n.ms,
            &floors,
            &mut n.ms_alerts,
            &mut n.ms_skips,
            &mut n.ms_net,
            &mut n.ms_inh,
        );
    }
}

/// A closed conflict alert: the pair's addresses, start and end (s), the labels of their tracks.
#[derive(Clone, Copy)]
struct CaRec {
    start_s: f64,
    end_s: f64,
    /// 0 two tracks of one aircraft, 1 two aircraft, 2 a track whose aircraft is not known.
    kind: u8,
}

/// An low-altitude alert: the track, the start, and the first caution and warning (s).
#[derive(Clone, Copy)]
struct MsRec {
    addr: u32,
    start_s: f64,
    end_s: f64,
    warning_s: Option<f64>,
}

/// What the session's setting would have drawn, per second (the `Maybe` mode only).
#[derive(Default, Clone, Copy)]
struct Seen {
    groups: u64,
    groups_max: u64,
    group_cycles: u64,
    drawn_last: usize,
    tag_last: usize,
    drawn_max: usize,
    tag_max: usize,
    /// The second the first group was in the table, and the second after the last one.
    first_group_s: i64,
    last_group_s: i64,
}

#[derive(Default)]
struct Res {
    seen: Seen,
    ca: Vec<CaRec>,
    stops: usize,
    ms: Vec<MsRec>,
    /// Live tracks at the end.
    live: usize,
    /// Pairs the conflict alert left out as one group, tracks the warning folded, rows refused.
    skipped: u64,
    folded: u64,
    refused: u64,
}

fn finish(n: &mut Nets, label_of: &dyn Fn(u32) -> Option<u32>) -> Res {
    let stops = n.ca_stops;
    let (st, closed, _, net) = &mut n.ca;
    oa_ca::ca_finish(st, closed, net);
    let ca = closed
        .items
        .iter()
        .map(|a| CaRec {
            start_s: a.start_ns as f64 / 1e9,
            end_s: a.end_ns as f64 / 1e9,
            kind: match (label_of(a.addr_a), label_of(a.addr_b)) {
                (Some(x), Some(y)) if x == y => 0,
                (Some(_), Some(_)) => 1,
                _ => 2,
            },
        })
        .collect();
    oa_msaw::msaw_finish(&mut n.ms, &mut n.ms_alerts);
    let ms = n
        .ms_alerts
        .items
        .iter()
        .map(|a| MsRec {
            addr: a.addr,
            start_s: a.start_ns as f64 / 1e9,
            end_s: a.end_ns as f64 / 1e9,
            warning_s: a.warning_ns.map(|t| t as f64 / 1e9),
        })
        .collect();
    Res {
        seen: Seen::default(),
        ca,
        stops,
        ms,
        live: 0,
        skipped: oa_ca::ca_group_counts(&n.ca.0).pairs_skipped_total,
        folded: oa_msaw::msaw_group_counts(&n.ms).tracks_folded_total,
        refused: n.refused,
    }
}

/// The nets over the exact truth of the cell (one row per aircraft, address 1 and 2, no radius).
fn truth_run(c: Cell) -> Res {
    let w = world(16, 8);
    let n_ac = if matches!(c.sc, Sc::Pair { .. }) {
        2
    } else {
        1
    };
    let mut n = nets_new(true);
    for sec in 1..=300i64 {
        let t = sec as f64;
        let rows: Vec<Row> = (0..n_ac)
            .map(|l| {
                let (x, y, alt) = truth(&w, &c, l, t);
                let (x2, y2, alt2) = truth(&w, &c, l, t + 0.5);
                let (x1, y1, alt1) = truth(&w, &c, l, t - 0.5);
                let (lat, lon) = unproject(&w.frame, x, y).unwrap();
                let _ = (alt1, alt2);
                Row {
                    addr: l + 1,
                    lat,
                    lon,
                    ve: (x2 - x1) as f32,
                    vn: (y2 - y1) as f32,
                    r95: 0.0,
                    alt: alt as f32,
                    vr: (f64::from(alt2 - alt1) * 60.0) as f32,
                    flags: O_HAS_ALT,
                }
            })
            .collect();
        cycle(&mut n, sec * NS, &rows, &[]);
    }
    finish(&mut n, &|a| Some(a))
}

fn run(c: Cell, seed: u64, mode: Mode) -> Res {
    let mut w = world(16, 8);
    let mut rng = Rng::from_seed(seed);
    let radars = [c.pair.0, c.pair.1];
    // Drawn as radar_split.rs draws them (bias of zero), so a seed means the same radars.
    for _ in &radars {
        let _ = (rng.unit(), rng.unit());
    }
    let errs: Vec<Errs> = radars
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let ang = std::f64::consts::TAU * rng.unit();
            let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
            let off = 0.16 * NM;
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
    w.sites[radars[1]].period_ns = 5 * NS;
    let n_ac = if matches!(c.sc, Sc::Pair { .. }) {
        2
    } else {
        1
    };
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        for label in 0..n_ac {
            if c.vis[label as usize] & (1 << i) == 0 {
                continue;
            }
            plots[site].extend(plots_of(&w, &c, site, label, off, &errs[i], &mut rng));
        }
        for k in 0..NEIGH {
            plots[site].extend(plots_of(&w, &c, site, 100 + k, off, &errs[i], &mut rng));
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let mut tc = oa_track::fusion::fusion_tracker_config(&oa_track::DEFAULT_CONFIG, &w.sites);
    tc.out_capacity = 1 << 18;
    tc.max_tracks = 4096;
    let mut cfg = oa_track::fusion::fusion_config(tc);
    cfg.registration = true;
    cfg.log_assign = true;
    let mut f: Fusion = oa_track::fusion::fusion_new_network(&cfg, &w.sites).unwrap();
    if mode == Mode::Maybe {
        oa_track::fusion::fusion_set_local_tracks(&mut f, true, 0.25 * NM);
        oa_track::fusion::fusion_set_local_calibrated(&mut f, 8, 0.25 * NM);
        oa_track::fusion::fusion_set_local_maybe(&mut f);
    }
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut n = nets_new(c.sc == Sc::Descent);
    let give_groups = mode == Mode::Off && std::env::var("DA_GROUPS").map_or(true, |v| v != "0");
    let mut flags_of: BTreeMap<u32, u16> = BTreeMap::new();
    let mut seen = Seen::default();
    // The commonest label of each key's plots in the log so far, read incrementally.
    let mut count: BTreeMap<u32, [u32; 2]> = BTreeMap::new();
    let mut read = 0usize;
    for sec in 1..=300i64 {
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
        for k in 0..NEIGH {
            let toa = until - NS / 2;
            let (x, y, alt) = truth(&w, &c, 100 + k, toa as f64 / 1e9);
            let (lat, lon) =
                unproject(&w.frame, x + 5.0 * rng.normal(), y + 5.0 * rng.normal()).unwrap();
            let var = 10.0f32 * 10.0;
            fusion_adsb(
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
        fusion_advance(&mut f, until, &mut out);
        for (a, fl) in out.addr.iter().zip(&out.flags) {
            flags_of.insert(*a, *fl);
        }
        output_clear(&mut out);
        let mut rows = Vec::new();
        for (key, _) in tracker_live(fusion_tracker(&f)) {
            if (NEIGH_ADDR..NEIGH_ADDR + 0x1_0000).contains(&key) {
                continue;
            }
            let Some((row, _, _)) = tracker_predict(fusion_tracker(&f), key, until) else {
                continue;
            };
            let has_alt = row.flags & O_HAS_ALT != 0;
            rows.push(Row {
                addr: key,
                lat: f64::from(row.lat_e7) * 1e-7,
                lon: f64::from(row.lon_e7) * 1e-7,
                ve: row.vel_east_mps,
                vn: row.vel_north_mps,
                r95: r95_m_of(&row.pos_cov_m2) as f32,
                alt: if has_alt { row.alt_ft } else { f32::NAN },
                vr: if has_alt { row.vrate_fpm } else { f32::NAN },
                flags: row.flags,
            });
        }
        let log = fusion_assign_log(&f);
        for i in read..log.key.len() {
            if log.label[i] < 2 {
                count.entry(log.key[i]).or_default()[log.label[i] as usize] += 1;
            }
        }
        read = log.key.len();
        let mut groups: Vec<(u32, u32)> = Vec::new();
        if give_groups {
            for label in 0..2u32 {
                let keys: Vec<u32> = rows
                    .iter()
                    .map(|r| r.addr)
                    .filter(|k| {
                        count
                            .get(k)
                            .is_some_and(|c| u32::from(c[1] > c[0]) == label)
                    })
                    .collect();
                if keys.len() >= 2 {
                    let id = keys.iter().copied().min().unwrap();
                    groups.extend(keys.iter().map(|k| (*k, id)));
                }
            }
        }
        if mode == Mode::Maybe {
            let keys: Vec<u32> = rows.iter().map(|r| r.addr).collect();
            seen.groups = oa_track::fusion::fusion_maybe_pairs(&f, &keys, &mut groups);
            seen.groups_max = seen.groups_max.max(seen.groups);
            seen.group_cycles += u64::from(seen.groups > 0);
            if seen.groups > 0 {
                if seen.first_group_s == 0 {
                    seen.first_group_s = sec;
                }
                seen.last_group_s = sec;
            }
            // Targets drawn: live tracks not shown under another; `2AC?` on the presenters.
            let fl = |r: &Row| flags_of.get(&r.addr).copied().unwrap_or(0);
            let drawn = rows.iter().filter(|r| fl(r) & O_SHOWN_UNDER == 0).count();
            let tag = rows
                .iter()
                .filter(|r| fl(r) & O_SHOWN_UNDER == 0 && fl(r) & O_CODE_CONFLICT != 0)
                .count();
            seen.drawn_last = drawn;
            seen.tag_last = tag;
            seen.drawn_max = seen.drawn_max.max(drawn);
            seen.tag_max = seen.tag_max.max(tag);
        }
        cycle(&mut n, until, &rows, &groups);
    }
    // The aircraft of a key: the commonest label of its plots in the assignment log.
    let log = fusion_assign_log(&f);
    let mut count: BTreeMap<u32, [u32; 2]> = BTreeMap::new();
    for i in 0..log.key.len() {
        if log.label[i] < 2 {
            count.entry(log.key[i]).or_default()[log.label[i] as usize] += 1;
        }
    }
    let label_of = |k: u32| count.get(&k).map(|c| u32::from(c[1] > c[0]));
    let mut r = finish(&mut n, &label_of);
    r.live = tracker_live(fusion_tracker(&f)).len();
    r.seen = seen;
    r
}

fn seeds_n() -> u64 {
    std::env::var("DA_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
}

fn runs(c: Cell, mode: Mode) -> Vec<Res> {
    let threads: u64 = std::env::var("DA_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let n = seeds_n();
    let mut all: Vec<(u64, Res)> = Vec::new();
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    (1..=n)
                        .filter(|x| x % threads == t)
                        .map(|seed| (seed, run(c, seed, mode)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in hs {
            all.extend(h.join().unwrap());
        }
    });
    all.sort_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}

fn stats(v: &mut [f64]) -> String {
    if v.is_empty() {
        return "none".into();
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    format!(
        "n {} min {:.0} p50 {:.0} p95 {:.0} max {:.0} mean {:.1}",
        v.len(),
        v[0],
        q(0.5),
        q(0.95),
        v[v.len() - 1],
        v.iter().sum::<f64>() / v.len() as f64
    )
}

/// What the group tables did over the runs of a cell, in total.
fn gsum(rs: &[Res]) -> String {
    format!(
        "group pairs skipped {} tracks folded {} rows refused {}",
        rs.iter().map(|r| r.skipped).sum::<u64>(),
        rs.iter().map(|r| r.folded).sum::<u64>(),
        rs.iter().map(|r| r.refused).sum::<u64>()
    )
}

fn mname(m: Mode) -> &'static str {
    match m {
        Mode::Off => "B off",
        Mode::Plain => "B plain",
        Mode::Maybe => "B maybe",
    }
}

fn geoms() -> Vec<(&'static str, (usize, usize))> {
    let g = std::env::var("DA_GEOM").unwrap_or_else(|_| "both".into());
    let mut v = Vec::new();
    if g != "near" {
        v.push(("far", (7usize, 8usize)));
    }
    if g != "far" {
        v.push(("near", (8usize, 9usize)));
    }
    v
}

fn wanted(k: &str) -> bool {
    std::env::var("DA_CELLS").map_or(true, |v| v.split(',').any(|x| x == k))
}

/// One aircraft: conflict alerts against itself.
fn line_a(name: &str, c: Cell, mode: Mode) -> String {
    let rs = runs(c, mode);
    let n = rs.len();
    let with: Vec<&Res> = rs.iter().filter(|r| !r.ca.is_empty()).collect();
    let mut first: Vec<f64> = with
        .iter()
        .map(|r| r.ca.iter().map(|a| a.start_s).fold(f64::INFINITY, f64::min))
        .collect();
    let mut secs: Vec<f64> = with
        .iter()
        .map(|r| r.ca.iter().map(|a| a.end_s - a.start_s).sum())
        .collect();
    let starts: usize = rs.iter().map(|r| r.ca.len()).sum();
    let stops: usize = rs.iter().map(|r| r.stops).sum();
    let mut starts_per: Vec<f64> = with.iter().map(|r| r.ca.len() as f64).collect();
    let g = gsum(&rs);
    format!(
        "[a {name}] {} | runs {n} | runs with an alert {} | alert starts {starts} stops before the end {stops} | first start (s) {} | alert seconds per run with alert {} | starts per run with alert {} | live tracks at end mean {:.2} | {g}",
        mname(mode),
        with.len(),
        stats(&mut first),
        stats(&mut secs),
        stats(&mut starts_per),
        rs.iter().map(|r| r.live as f64).sum::<f64>() / n as f64,
    )
}

/// Two aircraft: the conflict alert's lateness against the exact truth, the alerts raised, and
/// the alerts between two tracks of one aircraft.
fn line_pair(name: &str, c: Cell, mode: Mode, truth_first: Option<f64>) -> String {
    let rs = runs(c, mode);
    let n = rs.len();
    let mut late = Vec::new();
    let (mut missed, mut cross_runs, mut self_runs, mut other_runs) = (0, 0, 0, 0);
    let (mut cross_n, mut self_n, mut other_n) = (0usize, 0usize, 0usize);
    let mut cross_per = Vec::new();
    for r in &rs {
        let cr: Vec<&CaRec> = r.ca.iter().filter(|a| a.kind == 1).collect();
        cross_n += cr.len();
        self_n += r.ca.iter().filter(|a| a.kind == 0).count();
        other_n += r.ca.iter().filter(|a| a.kind == 2).count();
        cross_runs += usize::from(!cr.is_empty());
        self_runs += usize::from(r.ca.iter().any(|a| a.kind == 0));
        other_runs += usize::from(r.ca.iter().any(|a| a.kind == 2));
        if !cr.is_empty() {
            cross_per.push(cr.len() as f64);
        }
        let first = cr.iter().map(|a| a.start_s).fold(f64::INFINITY, f64::min);
        match truth_first {
            Some(t) if first.is_finite() => late.push(first - t),
            Some(_) => missed += 1,
            None => {}
        }
    }
    let first_all: Vec<f64> = rs
        .iter()
        .filter_map(|r| {
            let f =
                r.ca.iter()
                    .filter(|a| a.kind == 1)
                    .map(|a| a.start_s)
                    .fold(f64::INFINITY, f64::min);
            f.is_finite().then_some(f)
        })
        .collect();
    let g = gsum(&rs);
    let late_n = late.iter().filter(|x| **x > 0.0).count();
    format!(
        "[{name}] {} | runs {n} | truth first alert {} | runs with a two-aircraft alert {cross_runs} (alerts {cross_n}, per run with {}) | missed vs truth {missed} | lateness vs truth (s, negative early) {} | first two-aircraft start (s) {} | runs with a same-aircraft alert {self_runs} (alerts {self_n}) | runs with an alert of unknown aircraft {other_runs} (alerts {other_n}) | runs later than truth {late_n} | {g}",
        mname(mode),
        truth_first.map_or("none".into(), |t| format!("{t:.0} s")),
        stats(&mut cross_per),
        stats(&mut late),
        stats(&mut first_all.clone()),
    )
}

fn truth_first(c: Cell) -> Option<f64> {
    let t = truth_run(c);
    t.ca.iter()
        .map(|a| a.start_s)
        .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |y| y.min(x))))
}

fn line_msaw(
    name: &str,
    c: Cell,
    mode: Mode,
    truth_warn: Option<f64>,
    truth_start: Option<f64>,
) -> String {
    let rs = runs(c, mode);
    let n = rs.len();
    let (mut none, mut two, mut late_w) = (0, 0, Vec::new());
    let mut late_s = Vec::new();
    let mut warn_missed = 0;
    let mut alerts_per = Vec::new();
    for r in &rs {
        alerts_per.push(r.ms.len() as f64);
        none += usize::from(r.ms.is_empty());
        let mut sorted: Vec<&MsRec> = r.ms.iter().collect();
        sorted.sort_by(|a, b| a.start_s.partial_cmp(&b.start_s).unwrap());
        // Two warnings at once: two alerts of different tracks whose spans overlap.
        two += usize::from(sorted.iter().enumerate().any(|(i, a)| {
            sorted
                .iter()
                .skip(i + 1)
                .any(|b| b.addr != a.addr && b.start_s <= a.end_s)
        }));
        let w =
            r.ms.iter()
                .filter_map(|a| a.warning_s)
                .fold(f64::INFINITY, f64::min);
        let s = r.ms.iter().map(|a| a.start_s).fold(f64::INFINITY, f64::min);
        if let (Some(t), true) = (truth_warn, w.is_finite()) {
            late_w.push(w - t);
        } else if truth_warn.is_some() {
            warn_missed += 1;
        }
        if let (Some(t), true) = (truth_start, s.is_finite()) {
            late_s.push(s - t);
        }
    }
    let g = gsum(&rs);
    format!(
        "[d {name}] {} | runs {n} | truth first alert {} first warning {} | runs with no alert {none} | runs with two tracks alerting at once {two} | alerts per run {} | first warning missed vs truth {warn_missed} | first-alert lateness (s) {} | first-warning lateness (s) {} | {g}",
        mname(mode),
        truth_start.map_or("none".into(), |t| format!("{t:.0} s")),
        truth_warn.map_or("none".into(), |t| format!("{t:.0} s")),
        stats(&mut alerts_per),
        stats(&mut late_s),
        stats(&mut late_w),
    )
}

// REQ: OA-CA-063, OA-MSAW-206
#[test]
#[ignore = "report: 200 seeds per cell, always fails to print"]
fn maybe_two_alerts_report() {
    let mut all = String::new();
    for (gname, pair) in geoms() {
        let both = [3u8, 3u8];
        for m in [Mode::Off] {
            if wanted("a") {
                for (kn, sc) in [
                    ("level", Sc::Level),
                    ("climb", Sc::Climb),
                    ("turn", Sc::Turn),
                ] {
                    let c = Cell {
                        sc,
                        pair,
                        vis: both,
                    };
                    all += &format!("{gname} {}\n", line_a(kn, c, m));
                }
            }
        }
        if wanted("b") || wanted("c") {
            let cases: [(&str, f64, i32, bool); 6] = [
                ("b 0 NM 0 ft", 0.0, 0, true),
                ("b 2.5 NM 800 ft", 2.5 * NM, 800, true),
                ("b 3 NM 800 ft", 3.0 * NM, 800, true),
                ("c 5 NM 0 ft", 5.0 * NM, 0, false),
                ("c 10 NM 0 ft", 10.0 * NM, 0, false),
                ("c 5 NM 2000 ft", 5.0 * NM, 2000, false),
            ];
            for (cname, d, dz, is_b) in cases {
                if !wanted(if is_b { "b" } else { "c" }) {
                    continue;
                }
                let doubling: [(&str, [u8; 2]); 4] = [
                    ("both doubled", [3, 3]),
                    ("first doubled", [3, 2]),
                    ("second doubled", [1, 3]),
                    ("neither doubled", [1, 2]),
                ];
                for (dn, vis) in doubling {
                    let c = Cell {
                        sc: Sc::Pair { d_m: d, dz_ft: dz },
                        pair,
                        vis,
                    };
                    let tf = truth_first(c);
                    for m in [Mode::Off] {
                        all += &format!(
                            "{gname} {}\n",
                            line_pair(&format!("{cname}, {dn}"), c, m, tf)
                        );
                    }
                }
            }
        }
        if wanted("d") {
            let c = Cell {
                sc: Sc::Descent,
                pair,
                vis: both,
            };
            let t = truth_run(c);
            let ts = t.ms.iter().map(|a| a.start_s).fold(f64::INFINITY, f64::min);
            let tw =
                t.ms.iter()
                    .filter_map(|a| a.warning_s)
                    .fold(f64::INFINITY, f64::min);
            for m in [Mode::Off] {
                all += &format!(
                    "{gname} {}\n",
                    line_msaw(
                        "descent",
                        c,
                        m,
                        tw.is_finite().then_some(tw),
                        ts.is_finite().then_some(ts)
                    )
                );
            }
        }
    }
    panic!("\n{all}");
}

// REQ: OA-CA-015
#[test]
fn the_truth_run_of_a_close_pair_alerts_and_of_a_far_pair_does_not() {
    let w = world(16, 8);
    let _ = &w;
    let c = |d_m: f64| Cell {
        sc: Sc::Pair { d_m, dz_ft: 0 },
        pair: (8, 9),
        vis: [3, 3],
    };
    assert!(truth_first(c(0.0)).is_some_and(|t| (1.0..150.0).contains(&t)));
    assert_eq!(truth_first(c(10.0 * NM)), None);
}

// REQ: OA-MSAW-010
#[test]
fn the_truth_run_of_a_descent_warns_before_it_reaches_the_floor() {
    let c = Cell {
        sc: Sc::Descent,
        pair: (8, 9),
        vis: [3, 3],
    };
    let t = truth_run(c);
    let w =
        t.ms.iter()
            .filter_map(|a| a.warning_s)
            .fold(f64::INFINITY, f64::min);
    // The floor, 6,500 ft, is reached at 140 s.
    assert!(w.is_finite() && w < 140.0 && w > 100.0, "{w}");
}

// Row w1-10: the tracker's own may-be-two groups give the table, as the session's setting does.
// The pair is in the table on the first cycle both tracks reach the nets, so one aircraft never
// alerts against itself, not even for one cycle. Per seed: (cycles in a group, the second the
// group first held, the second it last held, targets drawn and `2AC?` tags at the end). A group
// that ends at 202 s, 286 s or 282 s is the two tracks joining into one untagged target, 168, 252
// and 248 s after it formed.
// REQ: OA-CA-015
#[test]
fn one_aircraft_seen_by_two_radars_never_alerts_against_itself() {
    let c = Cell {
        sc: Sc::Level,
        pair: (8, 9),
        vis: [3, 0],
    };
    let want = [
        (168, 35, 202, 1, 0),
        (168, 35, 202, 1, 0),
        (266, 35, 300, 1, 1),
        (252, 35, 286, 1, 0),
        (248, 35, 282, 1, 0),
        (266, 35, 300, 1, 1),
    ];
    for (seed, w) in (1..=6u64).zip(want) {
        let r = run(c, seed, Mode::Maybe);
        assert!(r.ca.is_empty(), "seed {seed}");
        assert!(r.ms.is_empty(), "seed {seed}");
        assert_eq!(r.refused, 0, "seed {seed}");
        assert_eq!(r.skipped, w.0, "seed {seed}");
        let got = (
            r.seen.group_cycles,
            r.seen.first_group_s,
            r.seen.last_group_s,
            r.seen.drawn_last,
            r.seen.tag_last,
        );
        assert_eq!(got, w, "seed {seed}");
        // On no cycle, the birth cycle included, is the one aircraft drawn as two targets.
        assert_eq!(r.seen.drawn_max, 1, "seed {seed}");
        assert!(run(c, seed, Mode::Plain).ca.is_empty(), "seed {seed}");
    }
}

// REQ: OA-MSAW-010
#[test]
fn a_descending_aircraft_seen_by_two_radars_has_one_terrain_warning_under_the_presented_key() {
    let c = Cell {
        sc: Sc::Descent,
        pair: (8, 9),
        vis: [3, 0],
    };
    let r = run(c, 3, Mode::Maybe);
    let plain = run(c, 3, Mode::Plain);
    let ms = |r: &Res| -> Vec<(u32, f64)> { r.ms.iter().map(|a| (a.addr, a.start_s)).collect() };
    assert_eq!(ms(&r), vec![(1_073_741_825, 83.0)]);
    assert_eq!(ms(&r), ms(&plain));
    assert_eq!((r.folded, r.refused), (214, 0));
    assert_eq!((r.seen.drawn_last, r.seen.tag_last), (1, 1));
}

// REQ: OA-CA-015
#[test]
fn two_aircraft_in_conflict_each_seen_by_one_radar_are_two_targets_and_the_same_alert() {
    let c = Cell {
        sc: Sc::Pair {
            d_m: 2.0 * NM,
            dz_ft: 0,
        },
        pair: (8, 9),
        vis: [1, 2],
    };
    let r = run(c, 1, Mode::Maybe);
    let plain = run(c, 1, Mode::Plain);
    let ca = |r: &Res| -> Vec<(f64, f64, u8)> {
        r.ca.iter().map(|a| (a.start_s, a.end_s, a.kind)).collect()
    };
    // Two targets all along, no group, no tag, nothing skipped, and the alert is the same one.
    assert_eq!((r.seen.drawn_last, r.seen.drawn_max), (2, 2));
    assert_eq!((r.seen.tag_last, r.seen.tag_max), (0, 0));
    assert_eq!(
        (r.seen.groups_max, r.skipped, r.folded, r.refused),
        (0, 0, 0, 0)
    );
    assert_eq!(ca(&r), vec![(35.0, 202.0, 1)]);
    assert_eq!(ca(&r), ca(&plain));
}
