//! The track scorecard in three modes on one input: ADS-B only, radar only (every Mode S address
//! stripped from the plots, so the tracker works from anonymous returns) and fused (the same
//! plots with the addresses they carry, plus ADS-B). The truth is synthetic (`oa-sensorsim` paths
//! through `build_synthetic_truth`) or, in the ignored real-hour run, the truth `oa-truth` builds
//! from a recorded clip; either way `oa_track::track_score` scores the published rows against it
//! and never reads a plot's label.
//!
//! Run the scorecards (release mode, one command):
//!
//! ```text
//! cargo test --release -p oa-track --test scorecard -- --ignored --nocapture scorecard
//! ```
//!
//! `scorecard_120_sites_synthetic` is the 120-site grid; `scorecard_real_hour` needs
//! `OPENATCA_SCORE_CLIP` (an OAF1 clip of ADS-B payload frames) and prints aggregates only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::too_many_arguments
)]

use oa_geo::aeqd::{frame_new, project, unproject};
use oa_sensorsim::plots::{plots_len, Plots};
use oa_sensorsim::prng::Rng;
use oa_sensorsim::profile::{
    RadarProfile, EARTH_K_STANDARD, MODE_S_ATC302, REALISTIC_MSSR, SCAN_EN_ROUTE_S,
};
use oa_sensorsim::radar::{period_ns, simulate_radar, RadarSite as SimSite};
use oa_track::fusion::{
    fusion_adsb, fusion_advance, fusion_config, fusion_finish, fusion_new_network,
    fusion_plots_for_sensor, fusion_stats, fusion_tracker_config, fusion_tracker_stats,
};
use oa_track::radar::{RadarPlot, RadarSite};
use oa_track::synth_truth::{build_synthetic_truth, Seg, Traj};
use oa_track::track_score::{score_tracks, Scorecard, TruthPoint, DEFAULT_PARAMS};
use oa_track::{
    output_new, Measurement, TrackOutput, DEFAULT_CONFIG, M_HAS_VEL, NONE_I32, NO_ADDR, NO_IDENT,
    RADAR_KEY_BASE,
};
use oa_truth::core::query::{aircraft_addrs, truth_at};
use oa_truth::core::types::{Truth, TruthQuery};

const NS: i64 = 1_000_000_000;
/// The scenes start here (any time inside the valid clock range will do).
const EPOCH_NS: i64 = 1_800_000_000 * NS;
/// Centre of the synthetic grid, near the middle of the contiguous US.
const CENTRE: (f64, f64) = (39.0, -98.0);
/// Site spacing of the generated grid, 122 km (543 sites over the contiguous US).
const SPACING_M: f64 = 122_000.0;
/// Detection range of a site, 150 km.
const RANGE_M: f64 = 150_000.0;
/// Standard deviation of a synthetic ADS-B position, metres. GUESS: NACp 9-10 class.
const ADSB_SIGMA_M: f64 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    AdsbOnly,
    RadarOnly,
    Fused,
}

impl Mode {
    const ALL: [Mode; 3] = [Mode::AdsbOnly, Mode::RadarOnly, Mode::Fused];
    fn name(self) -> &'static str {
        match self {
            Mode::AdsbOnly => "ADS-B only",
            Mode::RadarOnly => "radar only",
            Mode::Fused => "fused",
        }
    }
}

/// What a run read, for the report.
#[derive(Debug, Default)]
struct RunInfo {
    plots_in: u64,
    plots_with_address: u64,
    addresses_stripped: u64,
    adsb_in: u64,
    rows: usize,
    refused: u64,
}

/// The same input for every mode: truth, the simulated plots of every site and the sites.
struct Scene {
    truth: Truth,
    sites: Vec<RadarSite>,
    plots: Vec<Vec<RadarPlot>>,
    /// Plots that carried a Mode S address as the simulator made them.
    addressed: u64,
    start_ns: i64,
    t_end_s: i64,
}

/// `cols * rows` sensors on a rectangular grid about `centre` with the given spacing (east, north), as
/// simulator sites and tracker sites (sensor ids 1.. in row-major order, staggered phases).
fn grid_sites(
    cols: usize,
    rows: usize,
    spacing_m: (f64, f64),
    centre: (f64, f64),
    start_ns: i64,
    profile: RadarProfile,
) -> (Vec<SimSite>, Vec<RadarSite>) {
    let f = frame_new(centre.0, centre.1);
    let (mut sim, mut trk) = (Vec::new(), Vec::new());
    for i in 0..cols * rows {
        let (r, c) = (i / cols, i % cols);
        let x = (c as f64 - (cols as f64 - 1.0) / 2.0) * spacing_m.0;
        let y = (r as f64 - (rows as f64 - 1.0) / 2.0) * spacing_m.1;
        let (lat, lon) = unproject(&f, x, y).unwrap();
        let epoch_ns = start_ns - (i as i64 * 1_000_003_979) % (SCAN_EN_ROUTE_S as i64 * NS);
        let s = SimSite {
            lat_deg: lat,
            lon_deg: lon,
            height_m: 300.0,
            rotation_period_s: SCAN_EN_ROUTE_S,
            initial_az_deg: 0.0,
            epoch_ns,
            coverage_range_m: RANGE_M,
            earth_k: EARTH_K_STANDARD,
            profile,
            bias_range_m: 0.0,
            bias_az_deg: 0.0,
            split_dr_m: 300.0,
            split_daz_deg: 0.3,
            sac: 0,
            sic: (i % 250) as u8 + 1,
        };
        trk.push(RadarSite {
            lat_deg: lat,
            lon_deg: lon,
            height_m: 300.0,
            sigma_range_m: profile.range_sigma_m,
            sigma_az_deg: profile.az_sigma_deg,
            range_quantum_m: profile.range_quantum_m,
            alt_quantum_ft: profile.alt_quantum_ft as u16,
            period_ns: period_ns(&s),
            epoch_ns,
            sensor: (i + 1) as u16,
        });
        sim.push(s);
    }
    (sim, trk)
}

/// The simulated plots of every site over `[start_ns, start_ns + t_end_s)`, as the tracker takes
/// them (the address is kept here; a mode that strips it does so when it feeds the tracker).
fn simulate_plots(
    truth: &Truth,
    sim: &[SimSite],
    start_ns: i64,
    t_end_s: i64,
) -> (Vec<Vec<RadarPlot>>, u64) {
    let mut addressed = 0;
    let plots = sim
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (p, _): (Plots, _) = simulate_radar(
                truth,
                s,
                0x5C0 + i as u64,
                start_ns,
                start_ns + t_end_s * NS,
            )
            .unwrap();
            (0..plots_len(&p))
                .map(|k| {
                    addressed += u64::from(p.addr[k] != NO_ADDR);
                    RadarPlot {
                        time_ns: p.time_ns[k],
                        range_m: p.range_m[k],
                        az_deg: p.az_deg[k],
                        alt_ft: p.alt_ft[k],
                        addr: p.addr[k],
                        label: p.truth_addr[k],
                        mode_a: p.mode_a[k],
                    }
                })
                .collect()
        })
        .collect();
    (plots, addressed)
}

/// `n` synthetic flights in the plane about `CENTRE`, from a seeded stream: random start within
/// half the grid, heading towards the middle within 45 degrees, 200 to 250 m/s, 1,000 ft apart
/// from 10,000 ft, every fifth with a standard-rate turn and every seventh climbing. The last
/// two fly a 3 km-apart pair at one altitude on crossing headings' parallel course.
fn synthetic_truth(n: usize, half_extent: (f64, f64), t_end_s: f64) -> Truth {
    let mut rng = Rng::from_seed(0xA1B2);
    let mut trajs = Vec::new();
    for k in 0..n.saturating_sub(2) {
        let (x, y) = (
            (rng.unit() - 0.5) * half_extent.0,
            (rng.unit() - 0.5) * half_extent.1,
        );
        let to_centre = oa_math::atan2(-x, -y).to_degrees();
        let heading = (to_centre + (rng.unit() - 0.5) * 90.0).rem_euclid(360.0);
        let mut segs = vec![Seg {
            dur_s: t_end_s + 30.0,
            turn_dps: 0.0,
            vrate_fpm: if k % 7 == 3 { 1_500.0 } else { 0.0 },
        }];
        if k % 5 == 2 {
            segs = vec![
                Seg {
                    dur_s: 120.0,
                    turn_dps: 0.0,
                    vrate_fpm: 0.0,
                },
                Seg {
                    dur_s: 60.0,
                    turn_dps: 3.0,
                    vrate_fpm: 0.0,
                },
                Seg {
                    dur_s: t_end_s,
                    turn_dps: 0.0,
                    vrate_fpm: 0.0,
                },
            ];
        }
        trajs.push(Traj {
            addr: 0x00A0_0000 + k as u32,
            t0_s: rng.unit() * 20.0,
            x0: x,
            y0: y,
            heading_deg: heading,
            speed_mps: 200.0 + 50.0 * rng.unit(),
            alt_ft: 10_000.0 + 1_000.0 * (k % 25) as f64,
            segs,
        });
    }
    // A close pair: parallel, 3 km apart, same altitude and speed.
    for j in 0..2.min(n) {
        trajs.push(Traj {
            addr: 0x00B0_0000 + j as u32,
            t0_s: 0.0,
            x0: -half_extent.0 * 0.25,
            y0: 3_000.0 * j as f64,
            heading_deg: 90.0,
            speed_mps: 220.0,
            alt_ft: 34_000.0,
            segs: vec![Seg {
                dur_s: t_end_s + 30.0,
                turn_dps: 0.0,
                vrate_fpm: 0.0,
            }],
        });
    }
    build_synthetic_truth(CENTRE.0, CENTRE.1, EPOCH_NS, &trajs).unwrap()
}

/// The truth at every scoring time in `[start_ns, start_ns + t_end_s]`, every `step_ns`.
fn truth_points(truth: &Truth, start_ns: i64, t_end_s: i64, step_ns: i64) -> Vec<TruthPoint> {
    assert!(step_ns > 0);
    let mut v = Vec::new();
    let mut t = start_ns;
    while t <= start_ns + t_end_s * NS {
        for &id in aircraft_addrs(truth) {
            if let TruthQuery::Ok(s) = truth_at(truth, id, t / 1_000_000) {
                v.push(TruthPoint {
                    id,
                    t_ns: t,
                    lat_deg: s.lat_deg,
                    lon_deg: s.lon_deg,
                    alt_ft: s.baro_alt_ft.unwrap_or(f64::NAN),
                });
            }
        }
        t += step_ns;
    }
    v
}

/// The ADS-B reports of every aircraft in the second `[from_ns, from_ns + 1 s)`: the truth plus
/// seeded position noise of `ADSB_SIGMA_M`, with velocity and altitude.
fn adsb_second(truth: &Truth, from_ns: i64, rng: &mut Rng) -> Vec<Measurement> {
    let mut v = Vec::new();
    for &id in aircraft_addrs(truth) {
        let t_ns = from_ns + 500_000_000;
        let TruthQuery::Ok(s) = truth_at(truth, id, t_ns / 1_000_000) else {
            continue;
        };
        let f = frame_new(s.lat_deg, s.lon_deg);
        let (lat, lon) =
            unproject(&f, ADSB_SIGMA_M * rng.normal(), ADSB_SIGMA_M * rng.normal()).unwrap();
        let var = (ADSB_SIGMA_M * ADSB_SIGMA_M) as f32;
        v.push(Measurement {
            toa_ns: t_ns,
            pos_cov_m2: [var, 0.0, var],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            vel_east_mps: s.vel_east_mps as f32,
            vel_north_mps: s.vel_north_mps as f32,
            lat_e7: (lat * 1e7).round() as i32,
            lon_e7: (lon * 1e7).round() as i32,
            alt_ft: s
                .baro_alt_ft
                .map_or(NONE_I32, |a| ((a / 25.0).round() * 25.0) as i32),
            vrate_fpm: NONE_I32,
            addr: id,
            alt_quant_ft: 25,
            sensor: 0,
            ident: NO_IDENT,
            flags: M_HAS_VEL,
            category: 0,
            vel_lag_s: oa_track::params::VEL_LAG_S as f32,
        });
    }
    v
}

/// Runs the tracker over the scene in one mode and returns its published rows.
/// The vertical-gate study variant the scorecard runs use (0, the design, unless a study test
/// sets it; those run alone, filtered by name).
static VGATE_STUDY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn run_mode(scene: &Scene, mode: Mode) -> (TrackOutput, RunInfo) {
    let mut tc = fusion_tracker_config(&DEFAULT_CONFIG, &scene.sites);
    tc.out_capacity = 1 << 20;
    let mut cfg = fusion_config(tc);
    // GUESS: the generated sites have no registration bias, so the estimator is left off, as in
    // the network-scale tests.
    cfg.registration = false;
    cfg.vgate_study = VGATE_STUDY.load(std::sync::atomic::Ordering::Relaxed);
    let mut f = fusion_new_network(&cfg, &scene.sites).unwrap();
    let mut out = output_new(1 << 20);
    let mut info = RunInfo::default();
    let mut rng = Rng::from_seed(0xAD5B);
    let mut next = vec![0usize; scene.plots.len()];
    for sec in 0..scene.t_end_s {
        let from = scene.start_ns + sec * NS;
        let until = from + NS;
        if mode != Mode::RadarOnly {
            for m in adsb_second(&scene.truth, from, &mut rng) {
                fusion_adsb(&mut f, &m);
            }
        }
        if mode != Mode::AdsbOnly {
            for (si, list) in scene.plots.iter().enumerate() {
                let from_ix = next[si];
                let mut to = from_ix;
                while to < list.len() && list[to].time_ns < until {
                    to += 1;
                }
                if to > from_ix {
                    let mut batch: Vec<RadarPlot> = list[from_ix..to].to_vec();
                    for p in &mut batch {
                        info.plots_with_address += u64::from(p.addr != NO_ADDR);
                        if mode == Mode::RadarOnly && p.addr != NO_ADDR {
                            p.addr = NO_ADDR;
                            info.addresses_stripped += 1;
                        }
                    }
                    assert!(fusion_plots_for_sensor(
                        &mut f,
                        scene.sites[si].sensor,
                        &batch
                    ));
                }
                next[si] = to;
            }
        }
        fusion_advance(&mut f, until, &mut out);
    }
    fusion_finish(&mut f, scene.start_ns + scene.t_end_s * NS, &mut out);
    let st = fusion_stats(&f);
    info.plots_in = st.plots_in;
    info.adsb_in = st.adsb_in;
    info.refused = st.plots_refused + st.plots_source_refused + st.pending_overflow;
    info.rows = out.t_ns.len();
    assert_eq!(out.overflow, 0, "output table full");
    let _ = fusion_tracker_stats(&f);
    (out, info)
}

/// Scores every mode of `scene` against `truth`, printing and returning the three cards.
fn score_scene(
    scene: &Scene,
    pts: &[TruthPoint],
    label: &str,
    print: bool,
) -> Vec<(Mode, Scorecard, TrackOutput, RunInfo)> {
    let mut cards = Vec::new();
    for mode in Mode::ALL {
        let (out, info) = run_mode(scene, mode);
        let card = score_tracks(pts, &out, &DEFAULT_PARAMS);
        if print {
            let text = format!(
                "{}\n  {info:?}",
                card.render(&format!("{label}, {}", mode.name()))
            );
            // The study's cards go to stderr, which the harness does not capture, so a lane run
            // shows them.
            if label.starts_with("vgate") {
                use std::io::Write;
                let _ = writeln!(std::io::stderr(), "{text}");
            } else {
                println!("{text}");
            }
        }
        cards.push((mode, card, out, info));
    }
    cards
}

fn synthetic_scene(
    cols: usize,
    rows: usize,
    aircraft: usize,
    t_end_s: i64,
    profile: RadarProfile,
) -> Scene {
    let (sim, sites) = grid_sites(
        cols,
        rows,
        (SPACING_M, SPACING_M),
        CENTRE,
        EPOCH_NS,
        profile,
    );
    let half = (cols as f64 * SPACING_M * 0.8, rows as f64 * SPACING_M * 0.8);
    let truth = synthetic_truth(aircraft, half, t_end_s as f64);
    let (plots, addressed) = simulate_plots(&truth, &sim, EPOCH_NS, t_end_s);
    Scene {
        truth,
        sites,
        plots,
        addressed,
        start_ns: EPOCH_NS,
        t_end_s,
    }
}

// REQ: OA-TRK-423, OA-TRK-055
#[test]
fn the_three_modes_score_one_synthetic_input_and_radar_only_has_no_addresses() {
    // 4 x 4 sites (two work units), 16 aircraft, 4 minutes.
    let scene = synthetic_scene(4, 4, 16, 240, MODE_S_ATC302);
    assert!(scene.addressed > 0, "the simulated plots carry addresses");
    let pts = truth_points(
        &scene.truth,
        scene.start_ns,
        scene.t_end_s,
        DEFAULT_PARAMS.step_ns,
    );
    let r = score_scene(&scene, &pts, "4x4 synthetic", false);
    let by = |m: Mode| r.iter().find(|x| x.0 == m).unwrap();
    let (_, adsb, out_a, ia) = by(Mode::AdsbOnly);
    let (_, radar, out_r, ir) = by(Mode::RadarOnly);
    let (_, fused, _, if_) = by(Mode::Fused);
    // The same truth in every mode.
    assert_eq!(adsb.aircraft, 16);
    assert_eq!((radar.aircraft, fused.aircraft), (16, 16));
    // Radar only: no plot reached the tracker with an address, no ADS-B, and every key is a
    // radar handle, never an aircraft address.
    assert_eq!(ir.plots_with_address, ir.addresses_stripped);
    assert!(ir.addresses_stripped > 0);
    assert_eq!(ir.adsb_in, 0);
    assert!(out_r.addr.iter().all(|&k| k >= RADAR_KEY_BASE));
    assert!(radar.tracks > 0 && radar.tracked > 8, "{radar:?}");
    // ADS-B only: no plots, every key is an aircraft address.
    assert_eq!(ia.plots_in, 0);
    assert!(ia.adsb_in > 0);
    assert!(out_a.addr.iter().all(|&k| k < RADAR_KEY_BASE));
    assert!(adsb.tracked >= 15, "{adsb:?}");
    assert_eq!(adsb.false_tracks, 0);
    assert_eq!(adsb.swaps, 0);
    // Fused: both inputs.
    assert!(if_.adsb_in > 0 && if_.plots_in > 0);
    assert!(fused.tracked >= 15, "{fused:?}");
    // Position error stays inside the gate wherever a track is claimed.
    for c in [adsb, radar, fused] {
        assert!(c.horizontal_m.p99 <= DEFAULT_PARAMS.gate_m, "{c:?}");
        assert!(c.horizontal_m.n > 0);
    }
    assert_eq!(ia.refused + ir.refused + if_.refused, 0);
}

/// The 120-site grid (12 x 10 sites, 15 work units), 100 aircraft, 10 minutes, in the clean
/// sourced Mode S profile and in the realistic one (fades, FRUIT, ring-around, garble).
// REQ: OA-TRK-423, OA-TRK-055
#[test]
#[ignore = "the 120-site scorecard: release mode, prints the cards"]
fn scorecard_120_sites_synthetic() {
    for (name, profile) in [
        ("clean Mode S", MODE_S_ATC302),
        ("realistic, anonymous plots", REALISTIC_MSSR),
    ] {
        let scene = synthetic_scene(12, 10, 100, 600, profile);
        let pts = truth_points(
            &scene.truth,
            scene.start_ns,
            scene.t_end_s,
            DEFAULT_PARAMS.step_ns,
        );
        println!(
            "120 sites ({name}): {} aircraft, {} plots simulated ({} with an address), {} s",
            aircraft_addrs(&scene.truth).len(),
            scene.plots.iter().map(Vec::len).sum::<usize>(),
            scene.addressed,
            scene.t_end_s
        );
        score_scene(&scene, &pts, &format!("120 sites {name}"), true);
    }
}

/// The real hour: truth from the recorded clip named by `OPENATCA_SCORE_CLIP`, 120 simulated
/// sites on a grid over the clip's extent plus 100 km, the first `OPENATCA_SCORE_SECONDS`
/// (default 600). Aggregates only: nothing per flight, callsign or address is printed.
// REQ: OA-TRK-025
#[test]
#[ignore = "needs a recorded clip: OPENATCA_SCORE_CLIP"]
fn scorecard_real_hour() {
    let Ok(path) = std::env::var("OPENATCA_SCORE_CLIP") else {
        panic!("OPENATCA_SCORE_CLIP is not set: this run needs an OAF1 clip of ADS-B frames");
    };
    let secs: i64 = std::env::var("OPENATCA_SCORE_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let (reports, bad, dropped, sealed) = oa_truth::clip::read_clip_counted(
        &path,
        oa_truth::clip::MAX_CLIP_BYTES,
        oa_truth::clip::MAX_CLIP_ROWS,
    )
    .unwrap();
    // A clip that touches a sealed window loses those rows in the reader; a run must not use one.
    assert_eq!(sealed, 0, "the clip has rows in a sealed window");
    let (truth, _) = oa_truth::build_truth(&reports, &oa_truth::DEFAULT_CONFIG).unwrap();
    let first = reports.time_ns.iter().copied().min().unwrap();
    let (mut lat_lo, mut lat_hi, mut lon_lo, mut lon_hi) = (90.0f64, -90.0f64, 180.0f64, -180.0f64);
    for (la, lo) in reports.lat_e7.iter().zip(&reports.lon_e7) {
        let (la, lo) = (f64::from(*la) * 1e-7, f64::from(*lo) * 1e-7);
        lat_lo = lat_lo.min(la);
        lat_hi = lat_hi.max(la);
        lon_lo = lon_lo.min(lo);
        lon_hi = lon_hi.max(lo);
    }
    let centre = ((lat_lo + lat_hi) / 2.0, (lon_lo + lon_hi) / 2.0);
    let f = frame_new(centre.0, centre.1);
    let (w, _) = project(&f, centre.0, lon_hi);
    let (_, h) = project(&f, lat_hi, centre.1);
    // 12 x 10 sites over the extent plus a 100 km margin.
    let (cols, rows) = (12usize, 10usize);
    let sx = (2.0 * (w + 100_000.0)) / (cols as f64 - 1.0);
    let sy = (2.0 * (h + 100_000.0)) / (rows as f64 - 1.0);
    let (sim, sites) = grid_sites(cols, rows, (sx, sy), centre, first, MODE_S_ATC302);
    let (plots, addressed) = simulate_plots(&truth, &sim, first, secs);
    let scene = Scene {
        truth,
        sites,
        plots,
        addressed,
        start_ns: first,
        t_end_s: secs,
    };
    println!(
        "real hour: {} aircraft in the truth, {bad} frames and {dropped} records not decoded, {} plots, {secs} s, {} sites",
        aircraft_addrs(&scene.truth).len(),
        scene.plots.iter().map(Vec::len).sum::<usize>(),
        scene.sites.len()
    );
    let pts = truth_points(&scene.truth, first, secs, DEFAULT_PARAMS.step_ns);
    score_scene(&scene, &pts, "real hour, 120 sites", true);
}

/// The vertical-gate study (`FusionConfig::vgate_study`) on the synthetic scorecard worlds: the
/// 16-site clean scene and the 120-site realistic one, each variant on the same scenes. Run one
/// at a time through the name filter `scorecard_vgate`: the variant is a process-wide setting.
fn vgate_scorecard(variant: u8) {
    VGATE_STUDY.store(variant, std::sync::atomic::Ordering::Relaxed);
    for (name, scene) in [
        (
            "16 sites clean",
            synthetic_scene(4, 4, 16, 240, MODE_S_ATC302),
        ),
        (
            "120 sites realistic",
            synthetic_scene(12, 10, 100, 600, REALISTIC_MSSR),
        ),
    ] {
        let pts = truth_points(
            &scene.truth,
            scene.start_ns,
            scene.t_end_s,
            DEFAULT_PARAMS.step_ns,
        );
        {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "== vgate_study {variant}: {name}");
        }
        score_scene(&scene, &pts, &format!("vgate {variant} {name}"), true);
    }
    VGATE_STUDY.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// Every variant in turn (the variant is a process-wide setting, so one test runs them all).
#[test]
#[ignore = "vertical-gate study on the synthetic scorecard worlds: release mode"]
fn scorecard_vgate_all() {
    for variant in 0..=5 {
        vgate_scorecard(variant);
    }
}
