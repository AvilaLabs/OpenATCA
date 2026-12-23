//! Self alerts and low-altitude alerts per tagged track with the radars-split flag on (OA-TRK-431),
//! counted in runs of the real fusion (detector on from `fusion_new`) feeding the conflict-alert
//! and low-altitude nets the regional session calls (the session has no radar fusion yet, so the
//! nets are driven from the fusion's rows directly). One aircraft, or two aircraft close together
//! and each seen by one radar, flying level or descending, with the ATC-302 radar errors. Synthetic
//! only. The report is `#[ignore]`d for its size: run it in release mode with
//! `cargo test --release -p oa-track --test tag_alerts -- --ignored --nocapture`.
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
    output_clear, r95_m_of, tracker_live, tracker_predict, O_COAST, O_HAS_ALT, O_RADARS_SPLIT,
    O_UNCERTAIN,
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
                primary_only: false,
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
        vrate_bound_fpm: 8_000.0,
        work_budget: 50_000_000,
        eval_budget: n * 16,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 20_000.0,
        default_volume: volume,
        volumes: [volume; oa_ca::MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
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
    }
}

/// One cycle of both nets at `t_ns` over `rows`.
fn cycle(n: &mut Nets, t_ns: i64, rows: &[Row]) {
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
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
            tracker_rate_q4: 0,
            tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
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
    oa_ca::event_log_clear(ev);
    oa_ca::ca_cycle(st, t_ns, &n.ca_rows, closed, ev, net);
    if n.with_msaw {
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

/// One run's counts.
#[derive(Default, Clone, Copy)]
struct Tagged {
    /// Keys that carried the flag on any row.
    tagged_keys: usize,
    /// Closed conflict alerts by kind (0 two tracks of one aircraft, 1 two aircraft, 2 other) and
    /// those among them with a tagged key at either end.
    ca: [usize; 3],
    ca_with_tagged: usize,
    /// Low-altitude alerts, those on a tagged key, and the most opened for one tagged key.
    ms: usize,
    ms_tagged: usize,
    ms_per_tagged_max: usize,
    /// The aircraft's own two tracks at the end (a duplicate).
    dup: bool,
}

/// The world and the cell's plots, drawn as `radar_split.rs` draws them so a seed means the same radars.
fn cell_plots(c: &Cell, rng: &mut Rng) -> (World, Vec<Vec<RadarPlot>>) {
    let mut w = world(16, 8);
    let radars = [c.pair.0, c.pair.1];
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
            plots[site].extend(plots_of(&w, c, site, label, off, &errs[i], rng));
        }
        for k in 0..NEIGH {
            plots[site].extend(plots_of(&w, c, site, 100 + k, off, &errs[i], rng));
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    (w, plots)
}

fn run(c: Cell, seed: u64) -> Tagged {
    let mut rng = Rng::from_seed(seed);
    let (w, plots) = cell_plots(&c, &mut rng);
    let n_ac = if matches!(c.sc, Sc::Pair { .. }) {
        2
    } else {
        1
    };
    let mut tc = oa_track::fusion::fusion_tracker_config(&oa_track::DEFAULT_CONFIG, &w.sites);
    tc.out_capacity = 1 << 18;
    tc.max_tracks = 4096;
    let mut cfg = oa_track::fusion::fusion_config(tc);
    cfg.registration = true;
    cfg.log_assign = true;
    let mut f: Fusion = oa_track::fusion::fusion_new_network(&cfg, &w.sites).unwrap();
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut n = nets_new(c.sc == Sc::Descent || matches!(c.sc, Sc::Pair { .. }));
    let mut tagged: BTreeMap<u32, ()> = BTreeMap::new();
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
            if fl & O_RADARS_SPLIT != 0 {
                tagged.insert(*a, ());
            }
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
        cycle(&mut n, until, &rows);
    }
    let log = fusion_assign_log(&f);
    let mut count: BTreeMap<u32, [u32; 2]> = BTreeMap::new();
    for i in 0..log.key.len() {
        if log.label[i] < 2 {
            count.entry(log.key[i]).or_default()[log.label[i] as usize] += 1;
        }
    }
    let label_of = |k: u32| count.get(&k).map(|c| u32::from(c[1] > c[0]));
    // Alerts keep their keys: read them before `finish` takes the closed log.
    let live_keys: Vec<u32> = tracker_live(fusion_tracker(&f))
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| !(NEIGH_ADDR..NEIGH_ADDR + 0x1_0000).contains(k))
        .collect();
    let ca_pairs: Vec<(u32, u32)> = {
        let (st, closed, _, net) = &mut n.ca;
        oa_ca::ca_finish(st, closed, net);
        closed.items.iter().map(|a| (a.addr_a, a.addr_b)).collect()
    };
    oa_msaw::msaw_finish(&mut n.ms, &mut n.ms_alerts);
    let ms_keys: Vec<u32> = n.ms_alerts.items.iter().map(|a| a.addr).collect();
    let mut t = Tagged {
        tagged_keys: tagged.len(),
        ..Tagged::default()
    };
    for (a, b) in &ca_pairs {
        let kind = match (label_of(*a), label_of(*b)) {
            (Some(x), Some(y)) if x == y => 0,
            (Some(_), Some(_)) => 1,
            _ => 2,
        };
        t.ca[kind] += 1;
        t.ca_with_tagged += usize::from(tagged.contains_key(a) || tagged.contains_key(b));
    }
    let mut per: BTreeMap<u32, usize> = BTreeMap::new();
    for k in &ms_keys {
        t.ms += 1;
        if tagged.contains_key(k) {
            t.ms_tagged += 1;
            *per.entry(*k).or_default() += 1;
        }
    }
    t.ms_per_tagged_max = per.values().copied().max().unwrap_or(0);
    let alive: Vec<u32> = live_keys
        .iter()
        .copied()
        .filter(|k| label_of(*k) == Some(0))
        .collect();
    t.dup = n_ac == 1 && alive.len() > 1;
    t
}

fn near() -> (usize, usize) {
    (8, 9)
}

fn far() -> (usize, usize) {
    (7, 8)
}

/// Runs the cells over the seeds and prints the counts.
// REQ: OA-TRK-431
#[test]
#[ignore = "report: 100 seeds per cell, always fails to print"]
fn tag_alerts_report() {
    let seeds: Vec<u64> = (1..=100).collect();
    let mut all = String::new();
    for (gname, pair) in [("near", near()), ("far", far())] {
        for (sname, sc, vis) in [
            ("one aircraft, level", Sc::Level, [3u8, 0]),
            ("one aircraft, descending", Sc::Descent, [3, 0]),
            ("one aircraft, turning", Sc::Turn, [3, 0]),
            (
                "two aircraft 0.2 NM apart, one radar each, descending",
                Sc::Pair {
                    d_m: 0.2 * NM,
                    dz_ft: 0,
                },
                [1, 2],
            ),
        ] {
            let c = Cell { sc, pair, vis };
            let outs: Vec<Tagged> = std::thread::scope(|sc_| {
                let hs: Vec<_> = seeds
                    .chunks(seeds.len().div_ceil(3))
                    .map(|ch| sc_.spawn(move || ch.iter().map(|&s| run(c, s)).collect::<Vec<_>>()))
                    .collect();
                hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
            });
            let sum = |f: &dyn Fn(&Tagged) -> usize| outs.iter().map(f).sum::<usize>();
            all += &format!(
                "{gname} | {sname} | runs {} | runs with a tagged track {} | tagged keys {} | conflict alerts closed: same aircraft {} two aircraft {} other {} (with a tagged key {}) | low-altitude alerts {} (on a tagged key {}, most for one tagged key {}) | runs with two tracks of one aircraft {}\n",
                outs.len(),
                outs.iter().filter(|o| o.tagged_keys > 0).count(),
                sum(&|o| o.tagged_keys),
                sum(&|o| o.ca[0]),
                sum(&|o| o.ca[1]),
                sum(&|o| o.ca[2]),
                sum(&|o| o.ca_with_tagged),
                sum(&|o| o.ms),
                sum(&|o| o.ms_tagged),
                outs.iter().map(|o| o.ms_per_tagged_max).max().unwrap_or(0),
                outs.iter().filter(|o| o.dup).count()
            );
        }
    }
    panic!("\n{all}");
}
