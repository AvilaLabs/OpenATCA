//! The network profile leaves out of a radar's association the tracks that cannot reach any of its
//! plots (`tracks_at_within`). The reference is the same run with the filter off (`prefilter_off`):
//! the output, the assignment log and the tracker's counters must be equal.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[path = "../../../tests/network_world/mod.rs"]
mod network_world;

use super::*;
use crate::radar::{polar_of, NONE_CODE};
use crate::types::{DEFAULT_CONFIG, NONE_I32};

/// O'Hare as a test radar site (the values of the main tests' `SITE`).
const SITE: RadarSite = RadarSite {
    lat_deg: 41.976_940_27,
    lon_deg: -87.908_149_72,
    height_m: 207.0,
    sigma_range_m: 70.0,
    sigma_az_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    period_ns: 4_800_000_000,
    epoch_ns: 0,
    sensor: 1,
};
use crate::shell::tracker::tracker_live;
use network_world::{
    big_output, boundary_pairs, crossing, drive, network_fusion, world, world_plots, Flight, World,
};
use oa_sensorsim::prng::Rng;

/// What a run leaves: everything a consumer of the fusion layer reads.
type Result3 = (TrackOutput, AssignLog, TrackerStats, Vec<(u32, i64)>);

fn run(w: &World, plots: &[Vec<RadarPlot>], t_end_s: i64, prefilter_off: bool) -> (Result3, u64) {
    let mut f = network_fusion(&w.sites, true, 16_384);
    f.prefilter_off = prefilter_off;
    let mut out = big_output();
    drive(&mut f, w, plots, t_end_s, &mut out);
    let r = (
        out,
        fusion_assign_log(&f).clone(),
        *fusion_tracker_stats(&f),
        tracker_live(fusion_tracker(&f)),
    );
    (r, fusion_stats(&f).tracks_at_sum)
}

fn assert_same(w: &World, flights: &[Flight], t_end_s: i64) {
    let (plots, _) = world_plots(w, flights, &|_, _| false);
    let (filtered, kept) = run(w, &plots, t_end_s, false);
    let (reference, all) = run(w, &plots, t_end_s, true);
    assert!(filtered.0 == reference.0, "track output differs");
    assert!(filtered.1 == reference.1, "assignment log differs");
    assert!(filtered.2 == reference.2, "tracker counters differ");
    assert_eq!(filtered.3, reference.3);
    assert!(!filtered.3.is_empty());
    assert!(
        kept < all,
        "the filter left no track out ({kept} of {all} forecast)"
    );
}

// REQ: OA-TRK-291, OA-TRK-420
#[test]
fn the_range_prefilter_changes_nothing_on_the_crossing_flights_at_120_sites() {
    let w = world(120, 12);
    let flights: Vec<Flight> = boundary_pairs(&w, 12)
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| crossing(&w, a, b, 10_000 + 3_000 * (k % 7) as i32, 220.0, 20_000.0))
        .collect();
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    assert_same(&w, &flights, t_end);
}

// REQ: OA-TRK-291, OA-TRK-420
#[test]
fn the_range_prefilter_changes_nothing_on_the_crossing_flights_at_543_sites() {
    let w = world(543, 24);
    let flights: Vec<Flight> = boundary_pairs(&w, 24)
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| crossing(&w, a, b, 10_000 + 3_000 * (k % 7) as i32, 220.0, 20_000.0))
        .collect();
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    assert_same(&w, &flights, t_end);
}

// REQ: OA-TRK-291, OA-TRK-420
#[test]
fn the_range_prefilter_changes_nothing_on_a_dense_random_sky() {
    // 160 aircraft at random places and velocities (each component within 300 m/s, GUESS: a
    // little above the cruise range) over the 120-site grid, 20 to 160 s of flying.
    let w = world(120, 12);
    let mut rng = Rng::from_seed(0xD3_5E);
    let span = 12.0 * network_world::SPACING_M;
    let flights: Vec<Flight> = (0..160)
        .map(|k| Flight {
            x0: (rng.unit() - 0.5) * span * 0.6,
            y0: (rng.unit() - 0.5) * span * 0.6 * 10.0 / 12.0,
            vx: (rng.unit() - 0.5) * 600.0,
            vy: (rng.unit() - 0.5) * 600.0,
            alt_ft: 5_000 + 1_000 * (k % 35),
            t0_s: 20.0,
            t1_s: 160.0,
        })
        .collect();
    assert_same(&w, &flights, 165);
}

fn adsb_at(addr: u32, t_ns: i64, lat: f64, lon: f64, alt_ft: i32) -> Measurement {
    Measurement {
        toa_ns: t_ns,
        pos_cov_m2: [144.0, 0.0, 144.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: (lat * 1.0e7).round() as i32,
        lon_e7: (lon * 1.0e7).round() as i32,
        alt_ft,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 7,
        ident: crate::types::NO_IDENT,
        flags: crate::types::M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// The latitude due north of `site` at which a target at `alt_ft` is `slant_m` from it.
fn lat_at_slant(site: &RadarSite, alt_ft: i32, slant_m: f64) -> f64 {
    let g = radar_geom(site);
    let (mut lo, mut hi) = (site.lat_deg, site.lat_deg + 6.0);
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        let (rho, _) = polar_of(&g, mid, site.lon_deg, f64::from(alt_ft) * FT_M);
        if rho < slant_m {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// A two-site network fusion holding one confirmed track per `slants` (metres from site 0, due
/// north, at 20,000 ft, or without altitude if `no_alt`), a plot of site 0 waiting at 6 s.
fn fusion_with_tracks(slants: &[f64], no_alt: bool) -> Fusion {
    let sites = [
        RadarSite { sensor: 1, ..SITE },
        RadarSite { sensor: 2, ..SITE },
    ];
    let mut cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    cfg.registration = false;
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    let mut out = output_new(1 << 18);
    for (i, &s) in slants.iter().enumerate() {
        let lat = lat_at_slant(&SITE, 20_000, s);
        for k in 0..4i64 {
            let mut m = adsb_at(
                0xA0_0000 + i as u32,
                k * NS_PER_S,
                lat,
                SITE.lon_deg,
                20_000,
            );
            if no_alt {
                m.alt_ft = NONE_I32;
                m.alt_quant_ft = 0;
            }
            fusion_adsb(&mut f, &m);
        }
    }
    fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
    assert_eq!(f.rscratch[0].n_plots, 0);
    f.rscratch[0].n_plots = 1;
    f.pool_plots[f.rscratch[0].start] = RadarPlot {
        time_ns: 6 * NS_PER_S,
        range_m: 50_000.0,
        az_deg: 0.0,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: 0,
        mode_a: NONE_CODE,
    };
    f
}

// REQ: OA-TRK-291, OA-TRK-420
#[test]
fn a_track_is_left_out_exactly_when_it_cannot_reach_the_radars_plots() {
    let probe = {
        let mut f = fusion_with_tracks(&[100_000.0], false);
        snapshot_tracks(&mut f);
        assert!(f.snap_valid);
        f.snap[0].sigma_m
    };
    assert!(probe > 1.0 && probe < 200.0, "sigma {probe}");
    let dt_ns = 2 * NS_PER_S;
    let travel = (514.444_444_444 + 100.0 * 0.3048) * 2.0;
    let window = 3_000.0 + 8.0 * (2.0 * probe + 50.0);
    let reach = 80_000.0;
    let edge = reach + travel + window + 100.0;
    let mut f = fusion_with_tracks(&[edge - 20.0, edge + 20.0, 30_000.0], false);
    snapshot_tracks(&mut f);
    assert_eq!(f.snap.len(), 3);
    assert!(f.snap.iter().all(|s| s.ecef.is_some()));
    let mut v = Vec::with_capacity(8);
    tracks_at_within(&f, 0, f.snap_ns + dt_ns, reach, &mut v);
    let kept: Vec<u32> = v.iter().map(|t| t.key).collect();
    // The track a hair inside the edge and the near one stay; the one a hair outside goes.
    assert_eq!(kept, [0xA0_0000, 0xA0_0002], "edge {edge}");
    // With no reach limit every track is forecast.
    tracks_at_within(&f, 0, f.snap_ns + dt_ns, f64::INFINITY, &mut v);
    assert_eq!(v.len(), 3);
    // Only a track that has no altitude is never left out; a failed or missing snapshot too.
    let mut g = fusion_with_tracks(&[edge + 20.0], true);
    snapshot_tracks(&mut g);
    assert_eq!(g.snap.len(), 1);
    assert!(g.snap[0].ecef.is_none());
    tracks_at_within(&g, 0, g.snap_ns + dt_ns, reach, &mut v);
    assert_eq!(v.len(), 1);
    // The filter also yields to the reference switch and to a stale snapshot.
    f.prefilter_off = true;
    tracks_at_within(&f, 0, f.snap_ns + dt_ns, reach, &mut v);
    assert_eq!(v.len(), 3);
}

// REQ: OA-TRK-291, OA-TRK-420
#[test]
fn the_reach_of_a_radar_is_its_farthest_plot_plus_the_registration_limit() {
    let mut p = RadarPlot {
        time_ns: 0,
        range_m: 1_000.0,
        az_deg: 0.0,
        alt_ft: 0,
        addr: NO_ADDR,
        label: 0,
        mode_a: NONE_CODE,
    };
    let near = p;
    p.range_m = 5_000.0;
    assert_eq!(plot_reach(&[near, p, near]), 5_000.0 + REG_LIMIT_RANGE_M);
    assert_eq!(plot_reach(&[]), REG_LIMIT_RANGE_M);
}

fn plot_at_az(az_deg: f64) -> RadarPlot {
    RadarPlot {
        time_ns: 6 * NS_PER_S,
        range_m: 50_000.0,
        az_deg,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: 0,
        mode_a: NONE_CODE,
    }
}

// REQ: OA-TRK-420
#[test]
fn a_track_outside_the_azimuth_sector_of_the_radars_plots_is_left_out() {
    // Tracks due north of site 0, 20 km and 100 km out, and one 1 km out.
    let mut f = fusion_with_tracks(&[1_000.0, 20_000.0, 100_000.0], false);
    snapshot_tracks(&mut f);
    assert_eq!(f.snap.len(), 3);
    let mut v = Vec::with_capacity(8);
    let at = f.snap_ns + NS_PER_S;
    let kept = |plots: &[RadarPlot], f: &Fusion, v: &mut Vec<TrackAt>| {
        tracks_at_sector(f, 0, at, 150_000.0, plot_sector(plots), v);
        v.iter().map(|t| t.key).collect::<Vec<u32>>()
    };
    // Plots to the north keep all three; plots to the south leave out the track 100 km out, and
    // the tracks 1 km and 20 km out (nearer than their own reach) stay; a half-turn wide sector is no filter.
    assert_eq!(kept(&[plot_at_az(0.0)], &f, &mut v).len(), 3);
    assert_eq!(
        kept(&[plot_at_az(358.0), plot_at_az(3.0)], &f, &mut v).len(),
        3
    );
    assert_eq!(
        kept(&[plot_at_az(180.0)], &f, &mut v),
        [0xA0_0000, 0xA0_0001]
    );
    assert_eq!(
        kept(&[plot_at_az(90.0), plot_at_az(180.0)], &f, &mut v),
        [0xA0_0000, 0xA0_0001]
    );
    assert_eq!(
        kept(&[plot_at_az(0.0), plot_at_az(170.0)], &f, &mut v).len(),
        3
    );
    assert!(plot_sector(&[plot_at_az(0.0), plot_at_az(170.0)]).is_none());
    assert!(plot_sector(&[]).is_none());
    // Just outside the sector's widened edge at 100 km (the angle the reach subtends there) the
    // track goes; just inside it stays.
    let mut near_edge = |deg: f64| kept(&[plot_at_az(deg)], &f, &mut v).contains(&0xA0_0002);
    assert!(near_edge(2.0 + 1.0));
    assert!(!near_edge(60.0));
    // The reference switch and a failed snapshot leave every track.
    f.prefilter_off = true;
    assert_eq!(kept(&[plot_at_az(180.0)], &f, &mut v).len(), 3);
}

fn sector_of(az: &[f64]) -> PlotSector {
    let plots: Vec<RadarPlot> = az.iter().map(|&a| plot_at_az(a)).collect();
    plot_sector(&plots).unwrap()
}

// REQ: OA-TRK-420
#[test]
fn the_sector_is_the_plots_azimuths_widened_by_the_registration_turn() {
    // 350 to 20 degrees (across north), then 80 to 100: widths 30 and 20 degrees plus 2 either side.
    for (az, mid, half) in [
        (vec![350.0, 5.0, 20.0], 5.0f64, 15.0f64 + REG_LIMIT_AZ_DEG),
        (vec![100.0, 80.0, 90.0], 90.0, 10.0 + REG_LIMIT_AZ_DEG),
        (vec![200.0], 200.0, REG_LIMIT_AZ_DEG),
    ] {
        let s = sector_of(&az);
        let m = mid.to_radians();
        assert!(
            (s.mid[0] - oa_math::sin(m)).abs() < 1e-12
                && (s.mid[1] - oa_math::cos(m)).abs() < 1e-12
        );
        assert!((s.cos_half - oa_math::cos(half.to_radians())).abs() < 1e-12);
        assert!((s.sin_half - oa_math::sin(half.to_radians())).abs() < 1e-12);
    }
    // A sector of 80 degrees or more either side, or a plot with no azimuth, is no sector.
    assert!(plot_sector(&[plot_at_az(0.0), plot_at_az(156.0)]).is_none());
    assert!(plot_sector(&[plot_at_az(0.0), plot_at_az(155.0)]).is_some());
    assert!(plot_sector(&[plot_at_az(0.0), plot_at_az(f64::NAN)]).is_none());
}

// REQ: OA-TRK-420
#[test]
fn a_point_is_outside_the_sector_exactly_past_the_angle_its_reach_subtends() {
    for (centre, width) in [(0.0f64, 0.0f64), (90.0, 20.0), (250.0, 6.0)] {
        let s = sector_of(&[centre - width / 2.0, centre + width / 2.0]);
        let half = width / 2.0 + REG_LIMIT_AZ_DEG;
        for (ground, reach) in [
            (100_000.0f64, 20_000.0f64),
            (60_000.0, 30_000.0),
            (200_000.0, 1_000.0),
        ] {
            let edge = half + oa_math::asin(reach / (0.9 * ground)).to_degrees();
            for side in [-1.0, 1.0] {
                let at = |off_deg: f64| {
                    let a = (centre + side * off_deg).to_radians();
                    (ground * oa_math::sin(a), ground * oa_math::cos(a))
                };
                let (e, n) = at(edge - 0.01);
                assert!(
                    !outside_sector(&s, e, n, reach),
                    "{centre} {ground} {reach}"
                );
                let (e, n) = at(edge + 0.01);
                assert!(outside_sector(&s, e, n, reach), "{centre} {ground} {reach}");
            }
        }
    }
    // The track straight behind is outside; a reach of 0.9 of the ground range or more leaves
    // every point in (at exactly 0.9 too).
    let s = sector_of(&[0.0]);
    assert!(outside_sector(&s, 0.0, -100_000.0, 1_000.0));
    let ground = 50_000.0;
    let reach = 0.9 * ground;
    assert!(!outside_sector(&s, 0.0, -ground, reach));
    assert!(!outside_sector(&s, 0.0, -ground, reach + 1.0));
    assert!(outside_sector(&s, 0.0, -ground, reach - 1.0));
}

/// Ground range from `SITE` (east and north parts, as the sector test sees them) of a target at
/// 20,000 ft due north at slant range `slant_m`.
fn ground_at_slant(slant_m: f64) -> f64 {
    let g = radar_geom(&SITE);
    let lat = lat_at_slant(&SITE, 20_000, slant_m);
    let p = ecef(lat, SITE.lon_deg, 20_000.0 * FT_M);
    let d = [p[0] - g.origin[0], p[1] - g.origin[1], p[2] - g.origin[2]];
    let (e, n) = (dot3(&d, &g.east), dot3(&d, &g.north));
    oa_ieee::sqrt(e * e + n * n)
}

/// The slant range at which a target 20,000 ft up due north is `ground_m` out.
fn slant_at_ground(ground_m: f64) -> f64 {
    let (mut lo, mut hi) = (10_000.0, 400_000.0);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if ground_at_slant(mid) < ground_m {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

// REQ: OA-TRK-420
#[test]
fn the_sector_leaves_a_track_out_exactly_beyond_ninety_percent_of_its_reach_in_ground_range() {
    let sigma = {
        let mut f = fusion_with_tracks(&[100_000.0], false);
        snapshot_tracks(&mut f);
        f.snap[0].sigma_m
    };
    let dt_ns = 3 * NS_PER_S;
    let travel = (514.444_444_444 + 100.0 * 0.3048) * 3.0;
    let window = 3_000.0 + 8.0 * (2.0 * sigma + 50.0);
    let reach = travel + 2.0 * window + 2_000.0 + 20_000.0 + 100.0;
    let edge = reach / 0.9;
    let (inside, outside) = (slant_at_ground(edge - 20.0), slant_at_ground(edge + 20.0));
    let mut f = fusion_with_tracks(&[inside, outside], false);
    snapshot_tracks(&mut f);
    assert_eq!(f.snap.len(), 2);
    let mut v = Vec::with_capacity(8);
    // Plots due south: both tracks are due north, behind the sector.
    let sector = plot_sector(&[plot_at_az(180.0)]);
    tracks_at_sector(&f, 0, f.snap_ns + dt_ns, 400_000.0, sector, &mut v);
    let kept: Vec<u32> = v.iter().map(|t| t.key).collect();
    assert_eq!(kept, [0xA0_0000], "reach {reach} edge {edge}");
}

// REQ: OA-TRK-420
#[test]
fn the_dot_product_of_two_vectors_is_their_sum_of_products() {
    assert_eq!(dot3(&[1.0, 10.0, 100.0], &[2.0, 3.0, 5.0]), 532.0);
    assert_eq!(dot3(&[0.0, 0.0, 0.0], &[2.0, 3.0, 5.0]), 0.0);
}
