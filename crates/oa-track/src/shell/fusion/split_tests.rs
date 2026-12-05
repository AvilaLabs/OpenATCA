//! The radars-split detector's part of the fusion (OA-TRK-431): the table's size, the statistic
//! read for a track, the residual a plot adds to a track's record and the count of plots a flagged
//! track would have been offered. Exact values from hand-worked cases. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::core::radar_split::SplitPlot;
use crate::radar::NONE_CODE;
use crate::types::{DEFAULT_CONFIG, M_HAS_VEL, NO_IDENT};

const SITE: RadarSite = RadarSite {
    lat_deg: 41.976_940_27,
    lon_deg: -87.908_149_72,
    height_m: 207.0,
    sigma_range_m: 70.0,
    sigma_az_deg: 0.08,
    range_quantum_m: 0.0,
    alt_quantum_ft: 100,
    period_ns: 12_000_000_000,
    epoch_ns: 0,
    sensor: 1,
};
const KEY: u32 = KEY_RADAR_BASE + 5;
const SCAN: i64 = 12_000_000_000;

fn fusion() -> Fusion {
    let sites = [SITE, RadarSite { sensor: 2, ..SITE }];
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 12,
            ..DEFAULT_CONFIG
        },
        &sites,
    );
    let mut c = fusion_config(tc);
    c.registration = false;
    fusion_new(&c, &sites).unwrap()
}

fn fix(lat_e7: i32, lon_e7: i32) -> Measurement {
    Measurement {
        toa_ns: 0,
        pos_cov_m2: [10_000.0, 0.0, 10_000.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7,
        lon_e7,
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr: KEY,
        alt_quant_ft: 25,
        sensor: 1,
        ident: NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

fn plot_at(range_m: f64, az_deg: f64) -> RadarPlot {
    RadarPlot {
        time_ns: 0,
        range_m,
        az_deg,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: 0,
        mode_a: NONE_CODE,
    }
}

/// A record of two radars (0 and 1) whose paths are 900 m apart, 30 rounds: raised, with radar 1
/// (the later) the one freed.
fn raised_record() -> TrackSplit {
    let mut t = TrackSplit::new();
    for i in 0..30i64 {
        for radar in [0u16, 1] {
            let p = SplitPlot {
                east_m: 1200.0 * i as f64 + 100.0 * f64::from(radar),
                north_m: if radar == 0 { 450.0 } else { -450.0 },
                cov: [1e4, 0.0, 1e4],
                bias: [0.0; 3],
            };
            t.observe(radar, i * SCAN + i64::from(radar) * 1_000_000_000, SCAN, &p);
        }
    }
    assert!(t.frees(1) && !t.frees(0));
    t
}

#[test]
fn the_detector_is_on_in_a_new_fusion_and_its_table_is_counted_in_bytes() {
    let mut f = fusion();
    let slots = f.split.as_ref().unwrap().table.slots.len();
    assert_eq!(slots, 2 * SPLIT_RECORDS_MAX);
    let each = core::mem::size_of::<Option<(u32, TrackSplit)>>();
    assert!(each > 100, "{each}");
    assert_eq!(fusion_split_bytes(&f), slots * each);
    fusion_set_radar_split(&mut f, false, false);
    assert_eq!(fusion_split_bytes(&f), 0);
    assert!(f.split.is_none());
    fusion_set_radar_split(&mut f, true, true);
    assert_eq!(fusion_split_bytes(&f), slots * each);
    assert!(f.split.as_ref().unwrap().free_plots);
}

#[test]
fn the_statistic_read_for_a_track_is_that_of_its_record() {
    let mut f = fusion();
    assert_eq!(fusion_split_stat(&f, KEY), None);
    let rec = raised_record();
    let stat = rec.stat_run();
    assert!(stat > 18.4, "{stat}");
    assert!(f.split.as_mut().unwrap().table.insert(KEY, rec));
    assert_eq!(fusion_split_stat(&f, KEY), Some(stat));
    assert_eq!(fusion_split_stat(&f, KEY + 1), None);
    fusion_set_radar_split(&mut f, false, false);
    assert_eq!(fusion_split_stat(&f, KEY), None);
}

#[test]
fn a_plot_adds_its_position_in_the_frame_of_the_first_plot_to_the_record() {
    let mut f = fusion();
    let p = plot_at(50_000.0, 90.0);
    note_plot_residual(&mut f, KEY, 0, &fix(421_500_000, -879_000_000), &p);
    let st = f.split.as_ref().unwrap();
    let rec = st.table.get(&KEY).unwrap();
    // The first plot is the origin of the record's frame.
    assert_eq!(rec.origin_e7(), Some((421_500_000, -879_000_000)));
    let [e, n] = rec.newest_pos(0).unwrap();
    assert!(e.abs() < 1e-3 && n.abs() < 1e-3, "{e} {n}");
    // 0.001 degree north is 111.2 m; 0.001 degree east at 42.15 degrees is 82.6 m.
    note_plot_residual(&mut f, KEY, 0, &fix(421_510_000, -879_000_000), &p);
    let [e, n] = f
        .split
        .as_ref()
        .unwrap()
        .table
        .get(&KEY)
        .unwrap()
        .newest_pos(0)
        .unwrap();
    assert!(e.abs() < 0.5 && (n - 111.2).abs() < 0.5, "{e} {n}");
    note_plot_residual(&mut f, KEY, 0, &fix(421_500_000, -878_990_000), &p);
    let [e, n] = f
        .split
        .as_ref()
        .unwrap()
        .table
        .get(&KEY)
        .unwrap()
        .newest_pos(0)
        .unwrap();
    assert!((e - 82.6).abs() < 0.5 && n.abs() < 0.5, "{e} {n}");
    // The origin is kept from the first plot.
    assert_eq!(
        f.split
            .as_ref()
            .unwrap()
            .table
            .get(&KEY)
            .unwrap()
            .origin_e7(),
        Some((421_500_000, -879_000_000))
    );
}

#[test]
fn only_keys_of_radar_only_tracks_are_noted_and_a_site_that_is_not_there_is_refused() {
    let mut f = fusion();
    let p = plot_at(50_000.0, 90.0);
    let m = fix(421_500_000, -879_000_000);
    // The first radar-only key is the least one noted; a key below it, an address, is not.
    note_plot_residual(&mut f, KEY_RADAR_BASE - 1, 0, &m, &p);
    note_plot_residual(&mut f, NO_ADDR, 0, &m, &p);
    note_plot_residual(&mut f, 0xA0_0001, 0, &m, &p);
    assert_eq!(f.split.as_ref().unwrap().table.len(), 0);
    note_plot_residual(&mut f, KEY, 7, &m, &p);
    assert_eq!(f.split.as_ref().unwrap().table.len(), 0);
    note_plot_residual(&mut f, KEY_RADAR_BASE, 0, &m, &p);
    assert_eq!(f.split.as_ref().unwrap().table.len(), 1);
    assert!(f
        .split
        .as_ref()
        .unwrap()
        .table
        .contains_key(&KEY_RADAR_BASE));
    // With the detector off nothing is kept and nothing fails.
    fusion_set_radar_split(&mut f, false, false);
    note_plot_residual(&mut f, KEY, 0, &m, &p);
    assert_eq!(fusion_split_stats(&f), SplitStats::default());
}

#[test]
fn a_full_table_drops_the_records_of_ended_tracks_to_take_a_new_one() {
    let mut f = fusion();
    let p = plot_at(50_000.0, 90.0);
    let m = fix(421_500_000, -879_000_000);
    {
        let st = f.split.as_mut().unwrap();
        for k in 0..SPLIT_RECORDS_MAX as u32 {
            assert!(st
                .table
                .insert(KEY_RADAR_BASE + 1000 + k, TrackSplit::new()));
        }
        assert_eq!(st.table.len(), SPLIT_RECORDS_MAX);
    }
    // None of those keys is a live track of the tracker, so they all go and the new one is kept.
    note_plot_residual(&mut f, KEY, 0, &m, &p);
    let st = f.split.as_ref().unwrap();
    assert_eq!(st.table.len(), 1);
    assert!(st.table.contains_key(&KEY));
    assert_eq!(st.table_full, 0);
}

#[test]
fn the_plots_a_flagged_track_would_have_been_offered_are_counted_once_each() {
    let mut f = fusion();
    fusion_set_radar_split(&mut f, true, true);
    assert!(f.split.as_mut().unwrap().table.insert(KEY, raised_record()));
    // A track 100 km out due east, ground range 100 km, no extra spread: the window is 3 km.
    let track = TrackAt {
        key: KEY,
        rho: 100_000.0,
        az: 90.0,
        ground: 100_000.0,
        sigma: 0.0,
    };
    // The radar's bias is 50 km of range and 30 degrees of azimuth, so a plot at 150 km and 120
    // degrees is the track's place once corrected. The second plot is 20 km off in range, the
    // third has the right range and is 30 degrees off.
    let bias = Bias {
        range_m: 50_000.0,
        az_deg: 30.0,
        var_range_m2: 0.0,
        var_az_deg2: 0.0,
    };
    let plots = [
        plot_at(150_000.0, 120.0),
        plot_at(170_000.0, 120.0),
        plot_at(150_000.0, 150.0),
        plot_at(150_000.0, 120.0),
    ];
    // Radar 1 is the one freed; radar 0 is not.
    count_freed_plots(&mut f, 0, &[track], &plots, &[0, 1, 2, 3], &bias);
    assert_eq!(fusion_split_stats(&f).freed_plots, 0);
    count_freed_plots(&mut f, 1, &[track], &plots, &[0, 1, 2, 3], &bias);
    // The first and the last plots are in the window; the plot indices not offered are not.
    assert_eq!(fusion_split_stats(&f).freed_plots, 2);
    count_freed_plots(&mut f, 1, &[track], &plots, &[1, 2], &bias);
    assert_eq!(fusion_split_stats(&f).freed_plots, 2);
    // Two tracks that both take the plot count it once.
    let other = TrackAt {
        key: KEY + 1,
        ..track
    };
    assert!(f
        .split
        .as_mut()
        .unwrap()
        .table
        .insert(KEY + 1, raised_record()));
    count_freed_plots(&mut f, 1, &[track, other], &plots, &[0], &bias);
    assert_eq!(fusion_split_stats(&f).freed_plots, 3);
    // Switched off the freeing, nothing is counted.
    fusion_set_radar_split(&mut f, true, false);
    count_freed_plots(&mut f, 1, &[track], &plots, &[0], &bias);
    assert_eq!(fusion_split_stats(&f).freed_plots, 0);
}
