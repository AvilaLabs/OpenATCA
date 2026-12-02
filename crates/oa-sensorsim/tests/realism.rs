//! The opt-in realism effects on synthetic truth with known geometry: fades in runs, range and
//! blind-spot detection, clutter, ghosts, garbled replies, registration, timing jitter, labels.
//! Counts at a fixed seed are pinned exactly; statistical checks state their tolerance.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{reports_push, Reports, ROW_EMPTY};
use oa_asterix::{decode_stream, Block};
use oa_sensorsim::geom::{az_diff, central_angle, elevation_deg, offset_geodesic_deg, FT_M};
use oa_sensorsim::plots::{
    plots_len, to_cat048, Plots, KIND_CLUTTER, KIND_FALSE, KIND_FRUIT, KIND_GHOST, KIND_RING,
    KIND_SPLIT, KIND_TRUE, NONE_ADDR, NONE_ALT, NONE_CODE,
};
use oa_sensorsim::profile::*;
use oa_sensorsim::radar::{simulate_radar, RadarSite, SimStats};
use oa_sensorsim::realism::*;
use oa_sensorsim::SimError;
use oa_truth::{build_truth, truth_at, Truth, TruthQuery, DEFAULT_CONFIG};

const T0: i64 = 1_700_000_000_000_000_000;
const RLAT: f64 = 41.0;
const RLON: f64 = -88.0;

/// A stationary aircraft `dist_m` from the radar on bearing `brg`, reporting every 5 s.
fn fixed(r: &mut Reports, addr: u32, brg: f64, dist_m: f64, alt_ft: i32, dur_s: f64) {
    let (e, n) = (
        dist_m * brg.to_radians().sin(),
        dist_m * brg.to_radians().cos(),
    );
    let (lat, lon) = offset_geodesic_deg(RLAT, RLON, e, n).unwrap();
    let mut t = 0.0;
    while t <= dur_s + 1e-9 {
        let mut row = ROW_EMPTY;
        row.icao = addr;
        row.time_ns = T0 + (t * 1e9).round() as i64;
        row.lat_e7 = (lat * 1e7).round() as i32;
        row.lon_e7 = (lon * 1e7).round() as i32;
        row.baro_alt_ft = alt_ft;
        row.nic = 8;
        row.nac_p = 10;
        row.sil = 3;
        row.version = 2;
        reports_push(r, &row);
        t += 5.0;
    }
}

fn truth_of(r: &Reports) -> Truth {
    build_truth(r, &DEFAULT_CONFIG).unwrap().0
}

/// Eight aircraft 40 to 75 km out on spread bearings.
fn field(dur_s: f64) -> Truth {
    let mut r = Reports::default();
    for k in 0..8u32 {
        fixed(
            &mut r,
            0xa00000 + k,
            f64::from(k) * 45.0 + 20.0,
            40_000.0 + f64::from(k) * 5_000.0,
            35_000,
            dur_s,
        );
    }
    truth_of(&r)
}

/// Certain detection, no false or split plots, no errors: plots are exactly the geometry.
fn exact(realism: Realism) -> RadarProfile {
    RadarProfile {
        range_sigma_m: 0.0,
        az_sigma_deg: 0.0,
        pd: 1.0,
        pd_mode_a: 1.0,
        pd_alt: 1.0,
        false_rate: 0.0,
        split_rate: 0.0,
        realism,
        ..MSSR_EUROCONTROL_1997
    }
}

fn site(profile: RadarProfile) -> RadarSite {
    RadarSite {
        lat_deg: RLAT,
        lon_deg: RLON,
        height_m: 30.0,
        rotation_period_s: SCAN_TERMINAL_S,
        initial_az_deg: 10.0,
        epoch_ns: T0,
        coverage_range_m: 150_000.0,
        earth_k: EARTH_K_STANDARD,
        profile,
        bias_range_m: 0.0,
        bias_az_deg: 0.0,
        split_dr_m: 400.0,
        split_daz_deg: 0.3,
        sac: 7,
        sic: 9,
    }
}

fn run(t: &Truth, s: &RadarSite, seed: u64) -> (Plots, SimStats) {
    simulate_radar(t, s, seed, i64::MIN / 2, i64::MAX / 2).unwrap()
}

fn count_kind(p: &Plots, kind: u8) -> usize {
    p.kind.iter().filter(|&&k| k == kind).count()
}

/// The scans at which aircraft `addr` has a true plot.
fn scans_of(p: &Plots, addr: u32) -> Vec<i64> {
    (0..plots_len(p))
        .filter(|&i| p.kind[i] == KIND_TRUE && p.truth_addr[i] == addr)
        .map(|i| p.scan[i])
        .collect()
}

/// Lengths of the runs of consecutive scans of `all` that are not in `seen` (both ascending).
fn miss_runs(all: &[i64], seen: &[i64]) -> Vec<u64> {
    let mut runs = Vec::new();
    let mut cur = 0u64;
    for s in all {
        if seen.binary_search(s).is_ok() {
            if cur > 0 {
                runs.push(cur);
            }
            cur = 0;
        } else {
            cur += 1;
        }
    }
    if cur > 0 {
        runs.push(cur);
    }
    runs
}

const FADE: Fade = Fade {
    mean_len_scans: 4.0,
    pd: 0.9,
};

// REQ: OA-SIM-051
#[test]
fn fades_keep_the_long_run_pd_and_come_in_runs_of_the_stated_mean() {
    let truth = field(20_000.0);
    let reference = run(&truth, &site(exact(Realism::OFF)), 21).0;
    let faded = run(
        &truth,
        &site(exact(Realism {
            fade: Some(FADE),
            ..Realism::OFF
        })),
        21,
    );
    let (mut scans, mut seen, mut runs) = (0u64, 0u64, Vec::new());
    for k in 0..8u32 {
        let addr = 0xa00000 + k;
        let all = scans_of(&reference, addr);
        let got = scans_of(&faded.0, addr);
        scans += all.len() as u64;
        seen += got.len() as u64;
        runs.extend(miss_runs(&all, &got));
    }
    let pd = seen as f64 / scans as f64;
    let mean_run = runs.iter().sum::<u64>() as f64 / runs.len() as f64;
    // Tolerances: 33 000 scan samples (but correlated in runs of 4): Pd within 0.01 of 0.9, the
    // mean run within 0.2 of 4.
    assert!((pd - 0.9).abs() < 0.01, "{pd}");
    assert!((mean_run - 4.0).abs() < 0.2, "{mean_run}");
    assert_eq!((scans, seen, runs.len()), (33_334, 29_790, 878));
    assert_eq!(faded.1.missed, scans - seen);
    // Independent misses at the same Pd are almost all runs of one: a fade is not that.
    let indep = run(
        &truth,
        &site(RadarProfile {
            pd: 0.9,
            ..exact(Realism::OFF)
        }),
        21,
    );
    let mut indep_runs = Vec::new();
    for k in 0..8u32 {
        let addr = 0xa00000 + k;
        indep_runs.extend(miss_runs(
            &scans_of(&reference, addr),
            &scans_of(&indep.0, addr),
        ));
    }
    let mean_indep = indep_runs.iter().sum::<u64>() as f64 / indep_runs.len() as f64;
    assert!((mean_indep - 1.0 / 0.9).abs() < 0.05, "{mean_indep}");
}

/// The elevation of aircraft `addr` seen from the site, by the crate's own geometry.
fn elevation_of(t: &Truth, s: &RadarSite, addr: u32) -> f64 {
    let TruthQuery::Ok(p) = truth_at(t, addr, T0 / 1_000_000 + 10_000) else {
        panic!("no truth")
    };
    let theta = central_angle(s.lat_deg, s.lon_deg, p.lat_deg, p.lon_deg);
    let h = p.baro_alt_ft.unwrap() * FT_M;
    elevation_deg(s.height_m, h, theta, s.earth_k)
}

// REQ: OA-SIM-053
#[test]
fn elevation_is_ninety_overhead_zero_level_and_curves_below_the_flat_angle() {
    assert_eq!(elevation_deg(30.0, 10_030.0, 0.0, 4.0 / 3.0), 90.0);
    assert_eq!(elevation_deg(30.0, 30.0, 0.0, 4.0 / 3.0), 0.0);
    // 10 km out and 10 km up: 45 degrees on a flat earth, a little less on the sphere.
    let theta = 10_000.0 / 6_371_000.0;
    let e = elevation_deg(0.0, 10_000.0, theta, 4.0 / 3.0);
    assert!((44.9..45.0).contains(&e), "{e}");
}

// REQ: OA-SIM-053
#[test]
fn the_cone_of_silence_hides_a_target_only_above_its_elevation_limit() {
    // One aircraft 10 km out at 10 000 ft, about 15 degrees up; one 3 km out at 30 000 ft, about
    // 72 degrees up.
    let mut r = Reports::default();
    fixed(&mut r, 0xa00001, 20.0, 10_000.0, 10_000, 100.0);
    fixed(&mut r, 0xa00002, 200.0, 3_000.0, 30_000, 100.0);
    let truth = truth_of(&r);
    let s0 = site(exact(Realism::OFF));
    let (el_low, el_high) = (
        elevation_of(&truth, &s0, 0xa00001),
        elevation_of(&truth, &s0, 0xa00002),
    );
    assert!(el_low > 10.0 && el_low < 20.0, "{el_low}");
    assert!(el_high > 60.0 && el_high < 80.0, "{el_high}");
    let with_limit = |lim: f64| {
        let p = exact(Realism {
            cone_elev_deg: Some(lim),
            ..Realism::OFF
        });
        let (plots, st) = run(&truth, &site(p), 1);
        (
            scans_of(&plots, 0xa00001).len(),
            scans_of(&plots, 0xa00002).len(),
            st,
        )
    };
    let all = run(&truth, &s0, 1).0;
    let n = scans_of(&all, 0xa00001).len();
    assert_eq!(n, scans_of(&all, 0xa00002).len());
    assert!(n > 15);
    // Limit just above the high aircraft: both seen. Just below it: only the low one. Below
    // both: none, and every miss is a blind crossing, not a detection miss.
    let (a, b, st) = with_limit(el_high + 1.0e-6);
    assert_eq!((a, b, st.blind), (n, n, 0));
    let (a, b, st) = with_limit(el_high - 1.0e-6);
    assert_eq!((a, b, st.blind, st.missed), (n, 0, n as u64, 0));
    let (a, b, st) = with_limit(el_low - 1.0e-6);
    assert_eq!((a, b, st.blind, st.in_coverage), (0, 0, 2 * n as u64, 0));
    let (a, _, _) = with_limit(el_low + 1.0e-6);
    assert_eq!(a, n);
}

static NORTH_BLOCKED: [f64; 4] = [30.0, 0.0, 0.0, 0.0];

// REQ: OA-SIM-053
#[test]
fn a_terrain_horizon_hides_targets_in_its_sector_below_the_horizon() {
    let mut r = Reports::default();
    // Sector 0 is [0, 90) degrees: a 30 degree horizon hides the aircraft at 60 degrees (about
    // 15 degrees up), not the one at 120.
    fixed(&mut r, 0xa00001, 60.0, 10_000.0, 10_000, 100.0);
    fixed(&mut r, 0xa00002, 120.0, 10_000.0, 10_000, 100.0);
    let truth = truth_of(&r);
    let p = exact(Realism {
        terrain: Some(TerrainMask {
            horizon_deg: &NORTH_BLOCKED,
        }),
        ..Realism::OFF
    });
    let (plots, st) = run(&truth, &site(p), 1);
    assert_eq!(scans_of(&plots, 0xa00001).len(), 0);
    assert_eq!(scans_of(&plots, 0xa00002).len(), 21);
    assert_eq!(st.blind, 21);
}

// REQ: OA-SIM-051
#[test]
fn detection_falls_along_the_stated_range_curve() {
    // Coverage 150 km, knee at 50% (75 km), 40% left at the edge. Aircraft at 60 and 70 km (before
    // the knee), 112.5 km (factor about 0.7) and 148.5 km (about 0.41); the slant range adds a
    // little to each, so the factor is taken from the plot's true range. The exact knee and edge
    // are pinned on the pure function in the library tests.
    let mut r = Reports::default();
    for (k, d) in [60_000.0, 70_000.0, 112_500.0, 148_500.0]
        .into_iter()
        .enumerate()
    {
        fixed(
            &mut r,
            0xa00000 + k as u32,
            30.0 + 90.0 * k as f64,
            d,
            40_000,
            20_000.0,
        );
    }
    let truth = truth_of(&r);
    let p = exact(Realism {
        pd_range: Some(PdRange {
            knee_frac: 0.5,
            edge_factor: 0.4,
        }),
        ..Realism::OFF
    });
    let (plots, st) = run(&truth, &site(p), 33);
    let got: Vec<usize> = (0..4)
        .map(|k| scans_of(&plots, 0xa00000 + k).len())
        .collect();
    let reference = run(&truth, &site(exact(Realism::OFF)), 33).0;
    let all: Vec<usize> = (0..4)
        .map(|k| scans_of(&reference, 0xa00000 + k).len())
        .collect();
    // Before the knee and at it, every scan; beyond it, the factor within 3 sigma of binomial.
    assert_eq!(got[0], all[0]);
    assert_eq!(got[1], all[1]);
    for i in [2usize, 3] {
        let at = (0..plots_len(&reference))
            .find(|&j| reference.truth_addr[j] == 0xa00000 + i as u32)
            .unwrap();
        let f = 1.0 - 0.6 * (reference.truth_range_m[at] - 75_000.0) / 75_000.0;
        let n = all[i] as f64;
        let sd = (n * f * (1.0 - f)).sqrt();
        assert!(
            (got[i] as f64 - n * f).abs() < 3.0 * sd,
            "{i}: {} of {n}",
            got[i]
        );
    }
    assert_eq!(got, vec![4167, 4167, 2896, 1658]);
    assert_eq!(st.missed, 3779);
}

const REFLECTOR: Reflector = Reflector {
    az_deg: 90.0,
    range_m: 10_000.0,
    half_width_m: 2_500.0,
    pd: 1.0,
};

// REQ: OA-SIM-052
#[test]
fn a_ghost_is_at_the_mirror_of_the_real_plot_with_its_own_time_and_a_not_real_label() {
    // Radar 41, -88. Aircraft 5 km north (low, so its slant range is its ground range plus a
    // little): its image in a wall 10 km east is about 20 km east, 5 km north.
    let mut r = Reports::default();
    fixed(&mut r, 0xa00001, 0.0, 5_000.0, 500, 100.0);
    let truth = truth_of(&r);
    let wide = Reflector {
        half_width_m: 3_000.0,
        ..REFLECTOR
    };
    let p = exact(Realism {
        reflector: Some(wide),
        ..Realism::OFF
    });
    let s = site(p);
    let (plots, st) = run(&truth, &s, 1);
    let ghosts: Vec<usize> = (0..plots_len(&plots))
        .filter(|&i| plots.kind[i] == KIND_GHOST)
        .collect();
    let trues: Vec<usize> = (0..plots_len(&plots))
        .filter(|&i| plots.kind[i] == KIND_TRUE)
        .collect();
    assert_eq!((trues.len(), ghosts.len(), st.ghost_plots), (20, 20, 20));
    for &g in &ghosts {
        let t = *trues
            .iter()
            .find(|&&t| plots.scan[t] == plots.scan[g])
            .unwrap();
        // The mirror, worked independently: image = P + 2 d n with n the surface normal (east).
        let (r0, az0) = (plots.range_m[t], plots.az_deg[t].to_radians());
        let (px, py) = (r0 * az0.sin(), r0 * az0.cos());
        let (gx, gy) = (px + 2.0 * (10_000.0 - px), py);
        let (gr, gaz) = (gx.hypot(gy), gx.atan2(gy).to_degrees());
        assert!(
            (plots.range_m[g] - gr).abs() < 1e-6,
            "{} {gr}",
            plots.range_m[g]
        );
        assert!(az_diff(plots.az_deg[g], gaz).abs() < 1e-9);
        // About 20 km out and 14 degrees east of north.
        assert!(
            (plots.range_m[g] - 20_650.0).abs() < 100.0,
            "{}",
            plots.range_m[g]
        );
        assert!(
            plots.az_deg[g] > 75.0 && plots.az_deg[g] < 76.5,
            "{}",
            plots.az_deg[g]
        );
        // Its own time: the beam is at the ghost's azimuth then, in the same revolution.
        assert!(
            az_diff(
                oa_sensorsim::radar::beam_az_deg(&s, plots.time_ns[g]),
                plots.az_deg[g]
            )
            .abs()
                < 1e-4
        );
        assert_ne!(plots.time_ns[g], plots.time_ns[t]);
        // It carries the real aircraft's codes and address, and is labelled as no aircraft.
        assert_eq!(plots.mode_a[g], plots.mode_a[t]);
        assert_eq!(plots.alt_ft[g], plots.alt_ft[t]);
        assert_eq!(plots.truth_addr[g], NONE_ADDR);
        assert_eq!((plots.truth_range_m[g], plots.truth_az_deg[g]), (0.0, 0.0));
    }
}

// REQ: OA-SIM-052
#[test]
fn a_ghost_needs_the_reflector_geometry_and_its_own_detection() {
    // The aircraft 12 km north has its image 20 km east and 12 km north; the line to it crosses
    // the wall 6 km from the wall's centre.
    let mut r = Reports::default();
    fixed(&mut r, 0xa00001, 0.0, 12_000.0, 500, 100.0);
    fixed(&mut r, 0xa00002, 90.0, 11_000.0, 500, 100.0);
    let truth = truth_of(&r);
    let count = |rf: Reflector| {
        let p = exact(Realism {
            reflector: Some(rf),
            ..Realism::OFF
        });
        count_kind(&run(&truth, &site(p), 4).0, KIND_GHOST)
    };
    // The aircraft at 11 km east is behind the wall (no image); the one 12 km north is outside
    // the wall's width.
    let wall = |half_width_m, pd| Reflector {
        half_width_m,
        pd,
        ..REFLECTOR
    };
    assert_eq!(count(wall(5_900.0, 1.0)), 0);
    assert_eq!(count(wall(6_100.0, 1.0)), 20);
    // Detection of the ghost is its own chance: 20 scans, pinned at this seed.
    assert_eq!(count(wall(6_100.0, 0.5)), 9);
    assert_eq!(count(wall(6_100.0, 0.0)), 0);
}

fn garble_field(dur_s: f64) -> Truth {
    let mut r = Reports::default();
    // A pair 0.5 degrees and about 1 km apart; a trio each within 1 degree and 2 km of the others;
    // one aircraft alone.
    for (i, (brg, d)) in [(20.0, 40_000.0), (20.5, 41_000.0)].into_iter().enumerate() {
        fixed(&mut r, 0xa00000 + i as u32, brg, d, 30_000, dur_s);
    }
    for (i, (brg, d)) in [(100.0, 40_000.0), (100.5, 41_000.0), (101.0, 42_000.0)]
        .into_iter()
        .enumerate()
    {
        fixed(&mut r, 0xa00010 + i as u32, brg, d, 30_000, dur_s);
    }
    fixed(&mut r, 0xa00020, 200.0, 40_000.0, 30_000, dur_s);
    truth_of(&r)
}

fn garbling(dr_m: f64, daz_deg: f64, base_rate: f64, pair_rate: f64) -> RadarProfile {
    exact(Realism {
        garble: Some(Garble {
            dr_m,
            daz_deg,
            base_rate,
            pair_rate,
            mode_s_ac_share: 0.0,
        }),
        ..Realism::OFF
    })
}

fn garbled_of(p: &Plots, addr: u32) -> usize {
    (0..plots_len(p))
        .filter(|&i| p.truth_addr[i] == addr && p.garbled[i])
        .count()
}

// REQ: OA-SIM-054
#[test]
fn the_garble_rate_rises_with_the_number_of_overlapping_neighbours() {
    let truth = garble_field(2_000.0);
    let (plots, st) = run(&truth, &site(garbling(3_000.0, 2.4, 0.0, 0.5)), 8);
    let reference = run(&truth, &site(exact(Realism::OFF)), 8).0;
    let n = scans_of(&reference, 0xa00020).len();
    assert_eq!(n, 417);
    let pair: usize = (0..2).map(|i| garbled_of(&plots, 0xa00000 + i)).sum();
    let trio: usize = (0..3).map(|i| garbled_of(&plots, 0xa00010 + i)).sum();
    let alone = garbled_of(&plots, 0xa00020);
    // No neighbour, no garble; one neighbour 0.5 each; two neighbours 0.75 each (3 sigma bands).
    assert_eq!(alone, 0);
    let band = |got: usize, plots: usize, p: f64| {
        let n = plots as f64;
        (got as f64 - n * p).abs() < 3.0 * (n * p * (1.0 - p)).sqrt()
    };
    assert!(band(pair, 2 * n, 0.5), "{pair}");
    assert!(band(trio, 3 * n, 0.75), "{trio}");
    assert!((pair, trio) == (391, 921), "{pair} {trio}");
    assert_eq!(st.garbled_plots as usize, pair + trio);
    // The trio's rate is above the pair's.
    assert!(trio as f64 / (3 * n) as f64 > pair as f64 / (2 * n) as f64);
}

// REQ: OA-SIM-054
#[test]
fn the_overlap_window_includes_exactly_its_edge_in_range_and_in_azimuth() {
    let mut r = Reports::default();
    fixed(&mut r, 0xa00000, 20.0, 40_000.0, 30_000, 100.0);
    fixed(&mut r, 0xa00001, 20.5, 41_000.0, 30_000, 100.0);
    let truth = truth_of(&r);
    let plain = run(&truth, &site(exact(Realism::OFF)), 2).0;
    // One revolution: the stationary plots differ between revolutions by float rounding in the
    // sub-millisecond step, so the edge is taken from, and tested on, a single one.
    let scan = plain.scan[0];
    let at = |addr: u32| {
        (0..plots_len(&plain))
            .find(|&i| plain.truth_addr[i] == addr && plain.scan[i] == scan)
            .unwrap()
    };
    let (a, b) = (at(0xa00000), at(0xa00001));
    let dr = (plain.range_m[b] - plain.range_m[a]).abs();
    let daz = plain.az_deg[b] - plain.az_deg[a];
    assert!(dr > 900.0 && daz > 0.4 && daz < 0.6, "{dr} {daz}");
    let below = |x: f64| f64::from_bits(x.to_bits() - 1);
    let above = |x: f64| f64::from_bits(x.to_bits() + 1);
    let count = |dr_m: f64, daz_deg: f64| {
        let (p, _) = run(&truth, &site(garbling(dr_m, daz_deg, 0.0, 1.0)), 2);
        (0..plots_len(&p))
            .filter(|&i| p.scan[i] == scan && p.garbled[i])
            .count()
    };
    // Each condition decisive: at the edge on both axes (and just past it) both plots of the
    // revolution are garbled; one hair short on either axis, none.
    assert_eq!(count(dr, daz), 2);
    assert_eq!(count(above(dr), above(daz)), 2);
    assert_eq!(count(below(dr), daz), 0);
    assert_eq!(count(dr, below(daz)), 0);
    assert_eq!(count(below(dr), below(daz)), 0);
}

// REQ: OA-SIM-054
#[test]
fn a_garbled_plot_has_its_codes_corrupted_and_the_flag_set_in_cat048() {
    let truth = garble_field(300.0);
    let s = site(garbling(3_000.0, 2.4, 0.0, 0.5));
    let (plots, st) = run(&truth, &s, 12);
    let reference = run(&truth, &site(exact(Realism::OFF)), 12).0;
    assert_eq!(plots_len(&plots), plots_len(&reference));
    let mut garbled = 0;
    for i in 0..plots_len(&plots) {
        assert_eq!(
            (plots.scan[i], plots.truth_addr[i]),
            (reference.scan[i], reference.truth_addr[i])
        );
        if plots.garbled[i] {
            garbled += 1;
            assert_ne!(plots.mode_a[i], reference.mode_a[i]);
            assert!(plots.mode_a[i] <= 0o7777 && plots.mode_a[i] != NONE_CODE);
            let d = (plots.alt_ft[i] - reference.alt_ft[i]).abs();
            assert!(d % 100 == 0 && (100..=500).contains(&d), "{d}");
            // Range and azimuth are the same: the reply overlapped, the position did not move.
            assert_eq!(plots.range_m[i].to_bits(), reference.range_m[i].to_bits());
        } else {
            assert_eq!(plots.mode_a[i], reference.mode_a[i]);
            assert_eq!(plots.alt_ft[i], reference.alt_ft[i]);
        }
    }
    assert_eq!(garbled as u64, st.garbled_plots);
    assert!(garbled > 20);
    let bytes = to_cat048(&plots, oa_asterix::SourceId { sac: 7, sic: 9 }).unwrap();
    let (mut g3a, mut gfl, mut total) = (0, 0, 0);
    for b in decode_stream(&bytes).unwrap() {
        if let Block::Cat048(recs) = b {
            for r in recs {
                total += 1;
                g3a += usize::from(r.mode3a.unwrap().garbled);
                gfl += usize::from(r.flight_level.unwrap().garbled);
            }
        }
    }
    assert_eq!((total, g3a, gfl), (plots_len(&plots), garbled, garbled));
    // No garble configured: no G bit anywhere.
    let bytes = to_cat048(&reference, oa_asterix::SourceId { sac: 7, sic: 9 }).unwrap();
    for b in decode_stream(&bytes).unwrap() {
        if let Block::Cat048(recs) = b {
            assert!(recs
                .iter()
                .all(|r| !r.mode3a.unwrap().garbled && !r.flight_level.unwrap().garbled));
        }
    }
}

// REQ: OA-SIM-054
#[test]
fn overlapping_replies_across_north_are_neighbours() {
    let mut r = Reports::default();
    fixed(&mut r, 0xa00000, 359.8, 40_000.0, 30_000, 100.0);
    fixed(&mut r, 0xa00001, 0.3, 40_500.0, 30_000, 100.0);
    let truth = truth_of(&r);
    let (p, _) = run(&truth, &site(garbling(3_000.0, 0.6, 0.0, 1.0)), 2);
    let n = plots_len(&p);
    assert!(n > 30);
    assert_eq!((0..n).filter(|&i| p.garbled[i]).count(), n);
    // 0.5 degrees apart through north; a 0.4 degree window is not enough.
    let (p, _) = run(&truth, &site(garbling(3_000.0, 0.4, 0.0, 1.0)), 2);
    assert_eq!((0..plots_len(&p)).filter(|&i| p.garbled[i]).count(), 0);
}

// REQ: OA-SIM-054
#[test]
fn the_base_rate_garbles_an_isolated_plot() {
    let truth = garble_field(300.0);
    let (p, _) = run(&truth, &site(garbling(3_000.0, 2.4, 1.0, 0.0)), 2);
    assert_eq!(garbled_of(&p, 0xa00020), scans_of(&p, 0xa00020).len());
    let (p, _) = run(&truth, &site(garbling(3_000.0, 2.4, 0.0, 0.0)), 2);
    assert_eq!(p.garbled.iter().filter(|&&g| g).count(), 0);
}

fn cluster_scene() -> Truth {
    // Aircraft 40 km out, only to give the run its revolutions (about 1000 s: 208 of them).
    let mut r = Reports::default();
    fixed(&mut r, 0xa00000, 20.0, 40_000.0, 30_000, 1_000.0);
    truth_of(&r)
}

fn clutter_of(p: &Plots) -> Vec<usize> {
    (0..plots_len(p))
        .filter(|&i| p.kind[i] == KIND_CLUTTER)
        .collect()
}

fn xy(p: &Plots, i: usize) -> (f64, f64) {
    let a = p.az_deg[i].to_radians();
    (p.range_m[i] * a.sin(), p.range_m[i] * a.cos())
}

// REQ: OA-SIM-055
#[test]
fn ground_clutter_sits_in_fixed_clusters_near_the_site() {
    let truth = cluster_scene();
    let p = exact(Realism {
        ground: Some(GroundClutter {
            clusters: 2,
            mean_plots: 3.0,
            radius_m: 0.0,
            max_range_m: 20_000.0,
        }),
        ..Realism::OFF
    });
    let s = site(p);
    let (plots, st) = run(&truth, &s, 14);
    let c = clutter_of(&plots);
    assert_eq!(c.len() as u64, st.clutter_plots);
    // Radius 0: every plot of a cluster is at its centre, so two distinct positions in all.
    let mut pos: Vec<(u64, u64)> = c
        .iter()
        .map(|&i| (plots.range_m[i].to_bits(), plots.az_deg[i].to_bits()))
        .collect();
    pos.sort_unstable();
    pos.dedup();
    assert_eq!(pos.len(), 2);
    assert!(c.iter().all(|&i| plots.range_m[i] <= 20_000.0));
    // Mean 3 per cluster per revolution over 209 revolutions: 1254 expected, 4 sigma of Poisson.
    let n = c.len() as f64;
    assert!((n - 1_254.0).abs() < 4.0 * 1_254.0_f64.sqrt(), "{n}");
    assert_eq!(c.len(), 1_276);
    for &i in &c {
        assert_eq!(plots.truth_addr[i], NONE_ADDR);
        assert_eq!(plots.addr[i], NONE_ADDR);
        assert_eq!(plots.mode_a[i], NONE_CODE);
        assert_eq!(plots.alt_ft[i], NONE_ALT);
        // Timed when the beam is on it.
        assert!(
            az_diff(
                oa_sensorsim::radar::beam_az_deg(&s, plots.time_ns[i]),
                plots.az_deg[i]
            )
            .abs()
                < 1e-4
        );
    }
}

// REQ: OA-SIM-055
#[test]
fn a_weather_cell_drifts_with_the_wind() {
    let truth = cluster_scene();
    let p = exact(Realism {
        weather: Some(WeatherClutter {
            cells: 1,
            mean_plots: 4.0,
            radius_m: 0.0,
            wind_east_mps: 10.0,
            wind_north_mps: -5.0,
        }),
        ..Realism::OFF
    });
    let (plots, _) = run(&truth, &site(p), 6);
    let c = clutter_of(&plots);
    // One position per revolution that has any plot; neighbouring revolutions are 4.8 s apart.
    let mut by_scan: Vec<(i64, (f64, f64))> = Vec::new();
    for &i in &c {
        if by_scan.last().map(|l| l.0) != Some(plots.scan[i]) {
            by_scan.push((plots.scan[i], xy(&plots, i)));
        }
    }
    assert!(by_scan.len() > 150);
    for w in by_scan.windows(2) {
        let dt = (w[1].0 - w[0].0) as f64 * 4.8;
        assert!((w[1].1 .0 - w[0].1 .0 - 10.0 * dt).abs() < 1e-5, "{w:?}");
        assert!((w[1].1 .1 - w[0].1 .1 + 5.0 * dt).abs() < 1e-5, "{w:?}");
    }
}

// REQ: OA-SIM-055
#[test]
fn anomalous_propagation_patches_come_and_go_at_long_range() {
    let truth = cluster_scene();
    let p = exact(Realism {
        anomalous: Some(AnomalousProp {
            patches: 1,
            p_active: 0.2,
            mean_plots: 3.0,
            radius_m: 0.0,
            min_range_m: 40_000.0,
            max_range_m: 120_000.0,
        }),
        ..Realism::OFF
    });
    let (plots, _) = run(&truth, &site(p), 6);
    let c = clutter_of(&plots);
    assert!(c
        .iter()
        .all(|&i| (40_000.0..=120_000.0).contains(&plots.range_m[i])));
    let mut scans: Vec<i64> = c.iter().map(|&i| plots.scan[i]).collect();
    scans.dedup();
    // Present in about 0.2 of 209 revolutions (and some present revolutions draw no plot): the
    // revolutions with plots are well under half, and the count is pinned.
    assert!(scans.len() > 10 && scans.len() < 60, "{}", scans.len());
    assert_eq!((scans.len(), c.len()), (42, 118));
    // p_active 0 and 1 are never and always.
    let with = |pa: f64| {
        let p = exact(Realism {
            anomalous: Some(AnomalousProp {
                patches: 1,
                p_active: pa,
                mean_plots: 50.0,
                radius_m: 0.0,
                min_range_m: 40_000.0,
                max_range_m: 120_000.0,
            }),
            ..Realism::OFF
        });
        let (plots, _) = run(&truth, &site(p), 6);
        clutter_of(&plots).len()
    };
    assert_eq!(with(0.0), 0);
    assert!(with(1.0) > 10_000);
}

fn bits(p: &Plots, i: usize) -> (u64, u64) {
    (p.range_m[i].to_bits(), p.az_deg[i].to_bits())
}

// REQ: OA-SIM-056
#[test]
fn two_sites_misalign_the_same_aircraft_by_exactly_the_difference_of_their_biases() {
    let truth = field(300.0);
    let at = |dr: f64, daz: f64| {
        let mut s = site(exact(Realism::OFF));
        s.bias_range_m = dr;
        s.bias_az_deg = daz;
        run(&truth, &s, 3).0
    };
    let (a, b) = (at(30.0, 0.1), at(-20.0, -0.2));
    assert_eq!(plots_len(&a), plots_len(&b));
    assert!(plots_len(&a) > 300);
    for i in 0..plots_len(&a) {
        assert_eq!((a.scan[i], a.truth_addr[i]), (b.scan[i], b.truth_addr[i]));
        assert!((a.range_m[i] - b.range_m[i] - 50.0).abs() < 1e-9);
        assert!((az_diff(a.az_deg[i], b.az_deg[i]) - 0.3).abs() < 1e-9);
        assert!((a.range_m[i] - a.truth_range_m[i] - 30.0).abs() < 1e-9);
        assert!((az_diff(b.az_deg[i], b.truth_az_deg[i]) + 0.2).abs() < 1e-9);
    }
}

// REQ: OA-SIM-056
#[test]
fn registration_drift_grows_linearly_from_the_epoch_and_zero_drift_changes_nothing() {
    let truth = field(600.0);
    let mut s = site(exact(Realism {
        drift: Some(Drift {
            range_m_per_h: 3_600.0,
            az_deg_per_h: 1.8,
        }),
        ..Realism::OFF
    }));
    s.bias_range_m = 10.0;
    s.bias_az_deg = 0.05;
    let (p, _) = run(&truth, &s, 3);
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for i in 0..plots_len(&p) {
        let secs = (p.time_ns[i] - T0) as f64 * 1e-9;
        // 1 m per second and 0.0005 degree per second, on top of the constant bias.
        let dr = p.range_m[i] - p.truth_range_m[i];
        assert!((dr - (10.0 + secs)).abs() < 1e-6, "{dr} {secs}");
        let da = az_diff(p.az_deg[i], p.truth_az_deg[i]);
        assert!((da - (0.05 + 0.0005 * secs)).abs() < 1e-9, "{da} {secs}");
        lo = lo.min(dr);
        hi = hi.max(dr);
    }
    assert!(hi - lo > 500.0);
    let mut z = s;
    z.profile.realism.drift = Some(Drift {
        range_m_per_h: 0.0,
        az_deg_per_h: 0.0,
    });
    let mut none = s;
    none.profile.realism.drift = None;
    let (pz, _) = run(&truth, &z, 3);
    let (pn, _) = run(&truth, &none, 3);
    assert_eq!(pz, pn);
}

// REQ: OA-SIM-057
#[test]
fn timing_jitter_moves_only_the_time_with_the_stated_sigma() {
    let truth = field(20_000.0);
    let plain = run(&truth, &site(exact(Realism::OFF)), 5).0;
    let jit = run(
        &truth,
        &site(exact(Realism {
            time_jitter_s: 0.5,
            ..Realism::OFF
        })),
        5,
    )
    .0;
    // Time order may differ, so match plots by (aircraft, revolution).
    let key = |p: &Plots, i: usize| (p.truth_addr[i], p.scan[i]);
    let mut base: Vec<((u32, i64), usize)> = (0..plots_len(&plain))
        .map(|i| (key(&plain, i), i))
        .collect();
    base.sort_unstable();
    let mut d = Vec::new();
    for i in 0..plots_len(&jit) {
        let j = base.binary_search_by_key(&key(&jit, i), |b| b.0).unwrap();
        let j = base[j].1;
        assert_eq!(bits(&jit, i), bits(&plain, j));
        d.push((jit.time_ns[i] - plain.time_ns[j]) as f64 * 1e-9);
    }
    assert_eq!(d.len(), 33_334);
    let mean = d.iter().sum::<f64>() / d.len() as f64;
    let sd = (d.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (d.len() - 1) as f64).sqrt();
    // 33 000 samples: the mean is within 0.01 of 0 (5 standard errors), the sigma within 2%.
    assert!(mean.abs() < 0.01, "{mean}");
    assert!((sd - 0.5).abs() < 0.01, "{sd}");
    assert_eq!(d.iter().filter(|&&x| x > 0.0).count(), 16_589);
    // The plots come out time-ordered all the same.
    assert!(jit.time_ns.windows(2).all(|w| w[0] <= w[1]));
}

// REQ: OA-SIM-058
#[test]
fn every_false_ghost_clutter_fruit_and_ring_plot_is_labelled_not_real() {
    let truth = field(2_000.0);
    let mut s = site(REALISTIC_MSSR);
    s.profile.false_rate = 0.2;
    s.profile.split_rate = 0.2;
    let z = &mut s.profile.realism;
    z.reflector = Some(Reflector {
        az_deg: 45.0,
        range_m: 60_000.0,
        half_width_m: 60_000.0,
        pd: 1.0,
    });
    // The primary-radar clutter is off in the profile; here it is switched on to label it.
    z.ground = Some(GroundClutter {
        clusters: 3,
        mean_plots: 1.0,
        radius_m: 800.0,
        max_range_m: 20_000.0,
    });
    z.fruit = Some(Fruit { mean_per_scan: 2.0 });
    z.ring_around = Some(RingAround {
        max_range_m: 100_000.0,
        plots_at_zero: 4.0,
        suppression: 0.5,
        spread_deg: 3.0,
    });
    let (p, st) = run(&truth, &s, 17);
    let mut by_kind = [0usize; 7];
    for i in 0..plots_len(&p) {
        by_kind[p.kind[i] as usize] += 1;
        match p.kind[i] {
            KIND_TRUE | KIND_SPLIT => {
                assert!((0xa00000..0xa00008).contains(&p.truth_addr[i]));
                assert!(p.truth_range_m[i] > 0.0);
            }
            KIND_FALSE | KIND_GHOST | KIND_CLUTTER | KIND_FRUIT | KIND_RING => {
                assert_eq!(p.truth_addr[i], NONE_ADDR);
                assert_eq!((p.truth_range_m[i], p.truth_az_deg[i]), (0.0, 0.0));
                assert!(!p.garbled[i]);
            }
            k => panic!("kind {k}"),
        }
    }
    let counted = by_kind.map(|n| n as u64);
    assert_eq!(
        [counted[0], counted[1], counted[2], counted[3], counted[4], counted[5], counted[6]],
        [
            st.detected,
            st.false_plots,
            st.split_plots,
            st.clutter_plots,
            st.ghost_plots,
            st.fruit_plots,
            st.ring_plots
        ]
    );
    assert_eq!(by_kind, [3224, 645, 630, 1232, 2037, 852, 2564]);
}

// REQ: OA-SIM-059
#[test]
fn the_realistic_profile_is_named_documented_and_the_sourced_profiles_are_off() {
    assert_eq!(profile_by_name("realistic_mssr"), Some(REALISTIC_MSSR));
    assert_eq!(REALISTIC_MSSR.name, "realistic_mssr");
    for p in PROFILES {
        assert_eq!(p.realism, Realism::OFF);
    }
    let z = &REALISTIC_MSSR.realism;
    // The sourced base is untouched.
    assert_eq!(
        RadarProfile {
            name: MSSR_EUROCONTROL_1997.name,
            realism: Realism::OFF,
            ..REALISTIC_MSSR
        },
        MSSR_EUROCONTROL_1997
    );
    assert_eq!(z.fade.unwrap().pd, SSR_PD);
    assert!((z.garble.unwrap().dr_m - 3_042.893).abs() < 1e-3);
    assert!((z.time_jitter_s - 0.212_132_034).abs() < 1e-8);
    // Every effect is on, the terrain hook aside.
    assert!(z.fade.is_some() && z.pd_range.is_some() && z.cone_elev_deg.is_some());
    // Primary-radar clutter is off in a secondary radar's profile; its false targets are on.
    assert!(z.ground.is_none() && z.weather.is_none() && z.anomalous.is_none());
    assert!(z.fruit.is_some() && z.ring_around.is_some());
    assert!(z.reflector.is_some() && z.garble.is_some() && z.drift.is_some());
    assert!(z.terrain.is_none() && z.time_jitter_s > 0.0);
    // And it runs.
    let (p, _) = run(&field(300.0), &site(REALISTIC_MSSR), 1);
    assert!(plots_len(&p) > 100);
}

fn refuses(r: Realism, why: &str) {
    let truth = field(10.0);
    match simulate_radar(&truth, &site(exact(r)), 1, 0, i64::MAX / 2) {
        Err(SimError::BadSite(w)) => assert_eq!(w, why),
        other => panic!("{why}: {other:?}"),
    }
}

fn accepts(r: Realism) {
    let truth = field(10.0);
    assert!(simulate_radar(&truth, &site(exact(r)), 1, 0, i64::MAX / 2).is_ok());
}

fn with_fade(mean_len_scans: f64, pd: f64) -> Realism {
    Realism {
        fade: Some(Fade { mean_len_scans, pd }),
        ..Realism::OFF
    }
}

// REQ: OA-SIM-060
#[test]
fn invalid_fade_and_range_curve_values_are_refused_by_name() {
    refuses(with_fade(0.99, 0.9), "fade length");
    refuses(with_fade(f64::NAN, 0.9), "fade length");
    refuses(with_fade(3.0, 0.0), "fade detection probability");
    refuses(with_fade(3.0, 1.1), "fade detection probability");
    accepts(with_fade(1.0, 1.0));
    let curve = |knee_frac, edge_factor| Realism {
        pd_range: Some(PdRange {
            knee_frac,
            edge_factor,
        }),
        ..Realism::OFF
    };
    refuses(curve(1.0, 0.5), "range detection curve");
    refuses(curve(-0.1, 0.5), "range detection curve");
    refuses(curve(0.5, 1.1), "range detection curve");
    refuses(curve(0.5, -0.1), "range detection curve");
    accepts(curve(0.0, 0.0));
    accepts(curve(0.999, 1.0));
}

// REQ: OA-SIM-060
#[test]
fn invalid_blind_spot_values_are_refused_by_name() {
    let cone = |e| Realism {
        cone_elev_deg: Some(e),
        ..Realism::OFF
    };
    refuses(cone(90.1), "cone of silence");
    refuses(cone(-0.1), "cone of silence");
    refuses(cone(f64::INFINITY), "cone of silence");
    accepts(cone(90.0));
    accepts(cone(0.0));
    let terrain = |t: &'static [f64]| Realism {
        terrain: Some(TerrainMask { horizon_deg: t }),
        ..Realism::OFF
    };
    refuses(terrain(&[]), "terrain mask");
    refuses(terrain(&[0.0, f64::NAN]), "terrain mask");
    accepts(terrain(&[0.0, -2.0]));
}

// REQ: OA-SIM-060
#[test]
fn invalid_clutter_values_are_refused_by_name() {
    let g = GroundClutter {
        clusters: 1,
        mean_plots: 1.0,
        radius_m: 1.0,
        max_range_m: 1.0,
    };
    let ground = |g| Realism {
        ground: Some(g),
        ..Realism::OFF
    };
    refuses(
        ground(GroundClutter {
            clusters: MAX_CLUSTERS + 1,
            ..g
        }),
        "ground clutter",
    );
    refuses(
        ground(GroundClutter {
            mean_plots: MAX_MEAN_PLOTS + 0.1,
            ..g
        }),
        "ground clutter",
    );
    refuses(
        ground(GroundClutter {
            mean_plots: -0.1,
            ..g
        }),
        "ground clutter",
    );
    refuses(
        ground(GroundClutter {
            radius_m: -1.0,
            ..g
        }),
        "ground clutter",
    );
    refuses(
        ground(GroundClutter {
            max_range_m: -1.0,
            ..g
        }),
        "ground clutter",
    );
    accepts(ground(GroundClutter {
        clusters: MAX_CLUSTERS,
        mean_plots: MAX_MEAN_PLOTS,
        ..g
    }));
    let w = WeatherClutter {
        cells: 1,
        mean_plots: 1.0,
        radius_m: 1.0,
        wind_east_mps: 0.0,
        wind_north_mps: 0.0,
    };
    let weather = |w| Realism {
        weather: Some(w),
        ..Realism::OFF
    };
    refuses(
        weather(WeatherClutter {
            wind_east_mps: f64::NAN,
            ..w
        }),
        "weather clutter",
    );
    refuses(
        weather(WeatherClutter {
            wind_north_mps: f64::INFINITY,
            ..w
        }),
        "weather clutter",
    );
    refuses(
        weather(WeatherClutter {
            cells: MAX_CLUSTERS + 1,
            ..w
        }),
        "weather clutter",
    );
    accepts(weather(w));
    let a = AnomalousProp {
        patches: 1,
        p_active: 0.5,
        mean_plots: 1.0,
        radius_m: 1.0,
        min_range_m: 1.0,
        max_range_m: 2.0,
    };
    let ap = |a| Realism {
        anomalous: Some(a),
        ..Realism::OFF
    };
    refuses(
        ap(AnomalousProp { p_active: 1.1, ..a }),
        "anomalous propagation",
    );
    refuses(
        ap(AnomalousProp {
            p_active: -0.1,
            ..a
        }),
        "anomalous propagation",
    );
    refuses(
        ap(AnomalousProp {
            max_range_m: 0.9,
            ..a
        }),
        "anomalous propagation",
    );
    refuses(
        ap(AnomalousProp {
            min_range_m: -1.0,
            ..a
        }),
        "anomalous propagation",
    );
    accepts(ap(AnomalousProp {
        max_range_m: 1.0,
        ..a
    }));
    accepts(ap(AnomalousProp { p_active: 1.0, ..a }));
}

// REQ: OA-SIM-060
#[test]
fn invalid_reflector_garble_drift_and_jitter_values_are_refused_by_name() {
    let r = Reflector {
        az_deg: 10.0,
        range_m: 100.0,
        half_width_m: 1.0,
        pd: 0.5,
    };
    let refl = |r| Realism {
        reflector: Some(r),
        ..Realism::OFF
    };
    refuses(refl(Reflector { az_deg: 360.0, ..r }), "reflector");
    refuses(refl(Reflector { az_deg: -0.1, ..r }), "reflector");
    refuses(refl(Reflector { range_m: 0.0, ..r }), "reflector");
    refuses(
        refl(Reflector {
            half_width_m: -1.0,
            ..r
        }),
        "reflector",
    );
    refuses(refl(Reflector { pd: 1.1, ..r }), "reflector");
    accepts(refl(Reflector {
        az_deg: 0.0,
        half_width_m: 0.0,
        pd: 1.0,
        ..r
    }));
    let gb = Garble {
        dr_m: 1.0,
        daz_deg: 1.0,
        base_rate: 0.0,
        pair_rate: 0.5,
        mode_s_ac_share: 0.0,
    };
    let garble = |g| Realism {
        garble: Some(g),
        ..Realism::OFF
    };
    refuses(garble(Garble { daz_deg: 0.0, ..gb }), "garble");
    refuses(
        garble(Garble {
            daz_deg: 90.1,
            ..gb
        }),
        "garble",
    );
    refuses(garble(Garble { dr_m: -1.0, ..gb }), "garble");
    refuses(
        garble(Garble {
            base_rate: 1.1,
            ..gb
        }),
        "garble",
    );
    refuses(
        garble(Garble {
            pair_rate: 1.1,
            ..gb
        }),
        "garble",
    );
    accepts(garble(Garble {
        daz_deg: 90.0,
        dr_m: 0.0,
        base_rate: 1.0,
        pair_rate: 1.0,
        mode_s_ac_share: 1.0,
    }));
    let drift = |range_m_per_h, az_deg_per_h| Realism {
        drift: Some(Drift {
            range_m_per_h,
            az_deg_per_h,
        }),
        ..Realism::OFF
    };
    refuses(drift(f64::NAN, 0.0), "registration drift");
    refuses(drift(0.0, f64::INFINITY), "registration drift");
    accepts(drift(-5.0, -0.1));
    let jitter = |time_jitter_s| Realism {
        time_jitter_s,
        ..Realism::OFF
    };
    refuses(jitter(10.1), "time jitter");
    refuses(jitter(-0.1), "time jitter");
    refuses(jitter(f64::NAN), "time jitter");
    accepts(jitter(10.0));
    accepts(jitter(0.0));
}

/// 24 aircraft 15 to 110 km out, a third of them flying at 200 m/s, for 1 200 s.
fn comparison_clip() -> Truth {
    let mut r = Reports::default();
    for k in 0..24u32 {
        let brg = f64::from(k) * 15.0 + 3.0;
        let d = 15_000.0 + f64::from(k) * 4_000.0;
        let alt = if k % 4 == 0 {
            3_000
        } else {
            20_000 + 500 * k as i32
        };
        let (e, n) = (d * brg.to_radians().sin(), d * brg.to_radians().cos());
        let p0 = offset_geodesic_deg(RLAT, RLON, e, n).unwrap();
        let v = if k % 3 == 0 {
            (
                200.0 * (brg + 90.0).to_radians().sin(),
                200.0 * (brg + 90.0).to_radians().cos(),
            )
        } else {
            (0.0, 0.0)
        };
        let mut t = 0.0;
        while t <= 1_200.0 {
            let (lat, lon) = offset_geodesic_deg(p0.0, p0.1, v.0 * t, v.1 * t).unwrap();
            let mut row = ROW_EMPTY;
            row.icao = 0xb00000 + k;
            row.time_ns = T0 + (t * 1e9).round() as i64;
            row.lat_e7 = (lat * 1e7).round() as i32;
            row.lon_e7 = (lon * 1e7).round() as i32;
            row.baro_alt_ft = alt;
            row.nic = 8;
            row.nac_p = 10;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
            t += 2.0;
        }
    }
    truth_of(&r)
}

/// (plots by kind [true, false, split, clutter, ghost, fruit, ring], miss runs of 1, 2, 3, 4 and 5+ scans,
/// garbled plots) of one profile on the comparison clip.
fn summary(truth: &Truth, profile: RadarProfile) -> ([usize; 7], [usize; 5], usize) {
    let mut s = site(profile);
    s.bias_range_m = 40.0;
    s.bias_az_deg = 0.05;
    let reference = {
        let mut r = s;
        r.profile = exact(Realism::OFF);
        run(truth, &r, 99).0
    };
    let (p, _) = run(truth, &s, 99);
    let mut kinds = [0usize; 7];
    for &k in &p.kind {
        kinds[k as usize] += 1;
    }
    let mut hist = [0usize; 5];
    for k in 0..24u32 {
        let all = scans_of(&reference, 0xb00000 + k);
        for run_len in miss_runs(&all, &scans_of(&p, 0xb00000 + k)) {
            hist[(run_len as usize).min(5) - 1] += 1;
        }
    }
    let garbled = (0..plots_len(&p)).filter(|&i| p.garbled[i]).count();
    (kinds, hist, garbled)
}

// REQ: OA-SIM-061
#[test]
fn the_old_profile_and_the_realistic_one_on_the_same_clip() {
    let truth = comparison_clip();
    let old = summary(&truth, MSSR_EUROCONTROL_1997);
    let new = summary(&truth, REALISTIC_MSSR);
    eprintln!("old {old:?}\nnew {new:?}");
    // Old profile: independent misses (runs of one, rarely two) and no garbling.
    assert_eq!(old.2, 0);
    assert!(
        old.1[0] > 50 && old.1[2] + old.1[3] + old.1[4] <= 1,
        "{:?}",
        old.1
    );
    // Realistic: runs of three and more appear, there is no primary-radar clutter but there are
    // ghosts, FRUIT, ring-around and some garbling.
    assert!(new.1[2] + new.1[3] + new.1[4] > 20, "{:?}", new.1);
    assert!(new.0[3] == 0 && new.0[4] > 0 && new.0[5] > 0 && new.0[6] > 0 && new.2 > 0);
    assert_eq!(old, ([4973, 6, 17, 0, 0, 0, 0], [134, 7, 0, 0, 0], 0));
    assert_eq!(new, ([4860, 6, 16, 0, 14, 42, 2], [35, 18, 11, 9, 16], 53));
}

fn fruit_of(p: &Plots) -> Vec<usize> {
    (0..plots_len(p))
        .filter(|&i| p.kind[i] == KIND_FRUIT)
        .collect()
}

// REQ: OA-SIM-055
#[test]
fn fruit_residuals_carry_a_real_code_at_a_random_place_and_are_labelled_not_real() {
    let truth = field(1_000.0);
    let plain = run(&truth, &site(exact(Realism::OFF)), 31).0;
    let codes: Vec<u16> = (0..plots_len(&plain)).map(|i| plain.mode_a[i]).collect();
    let fr = |mean_per_scan| {
        let p = exact(Realism {
            fruit: Some(Fruit { mean_per_scan }),
            ..Realism::OFF
        });
        let s = site(p);
        (s, run(&truth, &s, 31))
    };
    let (s, (plots, st)) = fr(2.0);
    let f = fruit_of(&plots);
    assert_eq!(f.len() as u64, st.fruit_plots);
    // 209 revolutions at a mean of 2: 418 expected, 4 sigma of Poisson.
    assert!(
        (f.len() as f64 - 418.0).abs() < 4.0 * 418.0_f64.sqrt(),
        "{}",
        f.len()
    );
    assert_eq!(f.len(), 401);
    let mut az_hi = 0;
    for &i in &f {
        assert_eq!(plots.truth_addr[i], NONE_ADDR);
        assert_eq!(plots.addr[i], NONE_ADDR);
        assert_eq!(plots.alt_ft[i], NONE_ALT);
        assert_eq!((plots.truth_range_m[i], plots.truth_az_deg[i]), (0.0, 0.0));
        assert!(codes.contains(&plots.mode_a[i]));
        assert!((0.0..=150_000.0).contains(&plots.range_m[i]));
        assert!(
            az_diff(
                oa_sensorsim::radar::beam_az_deg(&s, plots.time_ns[i]),
                plots.az_deg[i]
            )
            .abs()
                < 1e-4
        );
        az_hi += usize::from(plots.az_deg[i] >= 180.0);
    }
    // Spread over the turn and the range: about half in each azimuth half.
    assert!((az_hi as f64 - f.len() as f64 / 2.0).abs() < 4.0 * (f.len() as f64 / 4.0).sqrt());
    let ranges: Vec<f64> = f.iter().map(|&i| plots.range_m[i]).collect();
    let mean_range = ranges.iter().sum::<f64>() / ranges.len() as f64;
    assert!((mean_range - 75_000.0).abs() < 5_000.0, "{mean_range}");
    assert_eq!(fruit_of(&fr(0.0).1 .0).len(), 0);
}

fn ring_of(p: &Plots) -> Vec<usize> {
    (0..plots_len(p))
        .filter(|&i| p.kind[i] == KIND_RING)
        .collect()
}

// REQ: OA-SIM-055
#[test]
fn ring_around_copies_a_close_plot_at_its_range_over_adjacent_azimuths() {
    // One aircraft 5 km north, low: a plot per revolution.
    let mut r = Reports::default();
    fixed(&mut r, 0xa00001, 0.0, 5_000.0, 500, 1_000.0);
    let truth = truth_of(&r);
    let ring = |max_range_m: f64, plots_at_zero: f64, suppression: f64| {
        exact(Realism {
            ring_around: Some(RingAround {
                max_range_m,
                plots_at_zero,
                suppression,
                spread_deg: 3.0,
            }),
            ..Realism::OFF
        })
    };
    let plain = run(&truth, &site(exact(Realism::OFF)), 7).0;
    let r0 = plain.range_m[0];
    let n = plots_len(&plain);
    // Mean 4 x 0.5 x (1 - 5000/10000) = 1 copy a revolution.
    let (plots, st) = run(&truth, &site(ring(10_000.0, 4.0, 0.5)), 7);
    let copies = ring_of(&plots);
    assert_eq!(copies.len() as u64, st.ring_plots);
    assert!(
        (copies.len() as f64 - n as f64).abs() < 4.0 * (n as f64).sqrt(),
        "{}",
        copies.len()
    );
    assert_eq!(copies.len(), 217);
    for &i in &copies {
        let parent = (0..plots_len(&plots))
            .find(|&j| plots.kind[j] == KIND_TRUE && plots.scan[j] == plots.scan[i])
            .unwrap();
        // The same range, the same codes and address, an azimuth within the spread, and not real.
        assert_eq!(plots.range_m[i].to_bits(), plots.range_m[parent].to_bits());
        assert!(az_diff(plots.az_deg[i], plots.az_deg[parent]).abs() <= 3.0);
        assert_eq!(plots.mode_a[i], plots.mode_a[parent]);
        assert_eq!(plots.alt_ft[i], plots.alt_ft[parent]);
        assert_eq!(plots.addr[i], plots.addr[parent]);
        assert_eq!(plots.truth_addr[i], NONE_ADDR);
        assert_eq!((plots.truth_range_m[i], plots.truth_az_deg[i]), (0.0, 0.0));
    }
    // Some copies are off the target's azimuth on each side.
    let side = |f: fn(f64) -> bool| {
        copies
            .iter()
            .filter(|&&i| f(az_diff(plots.az_deg[i], plots.truth_az_deg[0])))
            .count()
    };
    assert!(side(|d| d > 0.5) > 20 && side(|d| d < -0.5) > 20);
    // Full suppression leaves none; none beyond the range limit; the limit itself is exclusive.
    let none = |max, zero, sup| ring_of(&run(&truth, &site(ring(max, zero, sup)), 7).0).len();
    assert_eq!(none(10_000.0, 4.0, 1.0), 0);
    assert_eq!(none(r0, 50.0, 0.0), 0);
    assert_eq!(none(r0 - 1.0, 50.0, 0.0), 0);
    assert!(none(r0 * 1.01, 50.0, 0.0) > 20);
    assert_eq!(none(10_000.0, 0.0, 0.0), 0);
    // Nearer the site the ring is heavier: the same radar with the aircraft at 2 km.
    let mut near = Reports::default();
    fixed(&mut near, 0xa00001, 0.0, 2_000.0, 500, 1_000.0);
    let tn = truth_of(&near);
    let heavy = ring_of(&run(&tn, &site(ring(10_000.0, 4.0, 0.5)), 7).0).len();
    assert!(heavy > copies.len() * 3 / 2, "{heavy} {}", copies.len());
}

// REQ: OA-SIM-054
#[test]
fn only_mode_a_c_replies_garble_and_a_mode_s_address_is_never_corrupted() {
    let truth = garble_field(2_000.0);
    let garble = Garble {
        dr_m: 3_000.0,
        daz_deg: 2.4,
        base_rate: 0.0,
        pair_rate: 0.5,
        mode_s_ac_share: 0.0,
    };
    let with = |mode_s: bool, share: f64| {
        let p = RadarProfile {
            mode_s,
            ..exact(Realism {
                garble: Some(Garble {
                    mode_s_ac_share: share,
                    ..garble
                }),
                ..Realism::OFF
            })
        };
        run(&truth, &site(p), 8).0
    };
    let total = |p: &Plots| p.garbled.iter().filter(|&&g| g).count();
    // Not a Mode S sensor: every plot is a Mode A/C reply, as before.
    let ac = with(false, 0.0);
    assert_eq!(total(&ac), 391 + 921);
    // A Mode S sensor with no Mode S aircraft answering Mode A/C: nothing garbles.
    let s0 = with(true, 0.0);
    assert_eq!(total(&s0), 0);
    assert!(s0.addr.iter().all(|&a| a != NONE_ADDR));
    // All of them answering Mode A/C: the same garbling as the Mode A/C sensor, address intact.
    let s1 = with(true, 1.0);
    assert_eq!(s1.garbled, ac.garbled);
    assert_eq!(s1.mode_a, ac.mode_a);
    assert!((0..plots_len(&s1)).all(|i| s1.addr[i] == s1.truth_addr[i]));
    // Half: fewer garbled, more than none, and a plot's neighbours must be Mode A/C too.
    let s5 = with(true, 0.5);
    assert!(
        total(&s5) > 0 && total(&s5) < total(&ac) / 2 + 100,
        "{}",
        total(&s5)
    );
    assert_eq!(total(&s5), 387);
    assert!((0..plots_len(&s5)).all(|i| s5.addr[i] == s5.truth_addr[i]));
}

// REQ: OA-SIM-060
#[test]
fn invalid_fruit_and_ring_around_values_are_refused_by_name() {
    let fruit = |mean_per_scan| Realism {
        fruit: Some(Fruit { mean_per_scan }),
        ..Realism::OFF
    };
    refuses(fruit(-0.1), "fruit");
    refuses(fruit(MAX_MEAN_PLOTS + 0.1), "fruit");
    refuses(fruit(f64::NAN), "fruit");
    accepts(fruit(0.0));
    accepts(fruit(MAX_MEAN_PLOTS));
    let ra = RingAround {
        max_range_m: 1_000.0,
        plots_at_zero: 1.0,
        suppression: 0.5,
        spread_deg: 3.0,
    };
    let ring = |r| Realism {
        ring_around: Some(r),
        ..Realism::OFF
    };
    refuses(
        ring(RingAround {
            max_range_m: 0.0,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            max_range_m: f64::NAN,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            plots_at_zero: -0.1,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            plots_at_zero: MAX_MEAN_PLOTS + 0.1,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            suppression: 1.1,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            suppression: -0.1,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            spread_deg: 0.0,
            ..ra
        }),
        "ring-around",
    );
    refuses(
        ring(RingAround {
            spread_deg: 90.1,
            ..ra
        }),
        "ring-around",
    );
    accepts(ring(RingAround {
        suppression: 1.0,
        spread_deg: 90.0,
        plots_at_zero: 0.0,
        ..ra
    }));
    let share = |mode_s_ac_share| Realism {
        garble: Some(Garble {
            dr_m: 1.0,
            daz_deg: 1.0,
            base_rate: 0.0,
            pair_rate: 0.5,
            mode_s_ac_share,
        }),
        ..Realism::OFF
    };
    refuses(share(1.1), "garble");
    refuses(share(-0.1), "garble");
    accepts(share(1.0));
}
