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

// ---- the flag and the detector stay together (OA-TRK-431) -------------------------------------

/// A fusion of two radars whose tracker keeps a track tentative for 16 reports or 120 s, so a late
/// report restarts it (and clears its marks).
fn slow_fusion() -> Fusion {
    let sites = [SITE, RadarSite { sensor: 2, ..SITE }];
    let tc = TrackerConfig {
        init_confirm_window_ns: 120_000_000_000,
        ..fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 12,
                init_m: 16,
                init_n: 16,
                ..DEFAULT_CONFIG
            },
            &sites,
        )
    };
    let mut c = fusion_config(tc);
    c.registration = false;
    fusion_new(&c, &sites).unwrap()
}

/// The plot of radar `radar` (0 or 1) in round `round` of an aircraft flying east at 100 m/s,
/// `north_m` north of the frame's origin; radar 1's plot is a second after radar 0's.
fn path_plot(radar: usize, round: i64, north_m: f64) -> (Measurement, RadarPlot) {
    let east_m = 1200.0 * round as f64 + 100.0 * radar as f64;
    let time_ns = round * SCAN + radar as i64 * 1_000_000_000;
    let m = Measurement {
        toa_ns: time_ns,
        lat_e7: 421_500_000 + (north_m * 89.93) as i32,
        lon_e7: -879_000_000 + (east_m * 121.4) as i32,
        sensor: radar as u16 + 1,
        flags: 0,
        ..fix(0, 0)
    };
    (
        m,
        RadarPlot {
            time_ns,
            ..plot_at(50_000.0, 90.0)
        },
    )
}

/// The decision to apply `m` to the track `KEY`, and the plot it came from, through the fusion's
/// own per-plot step.
fn apply(f: &mut Fusion, radar: usize, mp: &(Measurement, RadarPlot), out: &mut TrackOutput) {
    let dj = Decision {
        kind: D_APPLY,
        key: KEY,
        how: 0,
        m: mp.0,
        resid: None,
    };
    apply_plot(f, &dj, radar, &mp.1, out);
}

/// `rounds` rounds from round `from`: radar 0's plots (450 m north of the origin's line) go through
/// the fusion's per-plot step, so the tracker follows them, and radar 1's (450 m south) are only
/// noted to the detector, as the plots of a second aircraft the tracker's gate refuses would be
/// were they offered. The two paths are 900 m apart.
fn feed_apart(f: &mut Fusion, from: i64, rounds: i64, out: &mut TrackOutput) {
    for i in from..from + rounds {
        apply(f, 0, &path_plot(0, i, 450.0), out);
        let (m, p) = path_plot(1, i, -450.0);
        note_plot_residual(f, KEY, 1, &m, &p);
    }
}

/// The marks byte of the tracker's first slot (bit 0 code conflict, bit 1 radars split).
fn marks(f: &Fusion) -> u8 {
    crate::tracker_buffers(fusion_tracker(f))
        .code_conflict
        .first()
        .copied()
        .unwrap()
}

fn applied(f: &Fusion) -> u64 {
    tracker_stats(&f.tracker).applied
}

fn record(f: &Fusion) -> TrackSplit {
    *f.split.as_ref().unwrap().table.get(&KEY).unwrap()
}

fn raised_fusion(out: &mut TrackOutput) -> Fusion {
    raised(slow_fusion(), out)
}

/// `f` after 8 rounds of [`feed_apart`]: the record of the track is raised and marked.
fn raised(mut f: Fusion, out: &mut TrackOutput) -> Fusion {
    feed_apart(&mut f, 0, 8, out);
    assert_eq!(marks(&f), 2);
    assert!(record(&f).is_active());
    f
}

// REQ: OA-TRK-431
#[test]
fn a_restart_of_a_raised_track_keeps_its_mark_on_the_next_applied_plot() {
    let mut out = output_new(1 << 12);
    let mut f = raised_fusion(&mut out);
    feed_apart(&mut f, 8, 3, &mut out);
    assert_eq!((applied(&f), marks(&f)), (11, 2));
    assert_eq!(fusion_split_stats(&f).onsets, 1);
    let held = record(&f);
    // Radar 0's plot of round 11 comes 132 s after the track's first, past its 120 s to be
    // confirmed in: the tracker starts the track again at it, which is no applied plot and clears
    // the marks. The detector does not see the plot and its record is as it was.
    apply(&mut f, 0, &path_plot(0, 11, 450.0), &mut out);
    assert_eq!(tracker_stats(&f.tracker).init_window_expired, 1);
    assert_eq!((applied(&f), marks(&f)), (11, 0));
    assert_eq!(record(&f), held);
    // The next plot is applied; the record is still raised, so the mark is put back.
    apply(&mut f, 0, &path_plot(0, 12, 450.0), &mut out);
    assert_eq!((applied(&f), marks(&f)), (12, 2));
    assert!(record(&f).is_active());
    assert_ne!(record(&f), held);
    // It is not counted as a second onset, and the key is listed once.
    assert_eq!(fusion_split_stats(&f).onsets, 1);
    assert_eq!(f.split.as_ref().unwrap().flagged, [KEY]);
}

// REQ: OA-TRK-431
#[test]
fn a_plot_the_tracker_refused_or_rejected_does_not_reach_the_detector() {
    let mut out = output_new(1 << 12);
    // The tracker confirms the track after two plots, so its gate is on.
    let mut f = raised(fusion(), &mut out);
    let held = record(&f);
    let (n, stats) = (applied(&f), fusion_split_stats(&f));
    // Radar 1's plot 20 km from the track the tracker follows: the gate rejects it.
    apply(&mut f, 1, &path_plot(1, 8, -20_000.0), &mut out);
    assert_eq!(applied(&f), n);
    assert_eq!(tracker_stats(&f.tracker).offered, n + 1);
    // Older than its out-of-order window: late, dropped.
    let mut late = path_plot(0, 8, 450.0);
    late.0.toa_ns = -1_000 * SCAN;
    apply(&mut f, 0, &late, &mut out);
    assert_eq!(tracker_stats(&f.tracker).late_window, 1);
    // Not a valid measurement: refused.
    let mut bad = path_plot(0, 9, 450.0);
    bad.0.pos_cov_m2 = [f32::NAN; 3];
    apply(&mut f, 0, &bad, &mut out);
    assert_eq!(tracker_stats(&f.tracker).refused.iter().sum::<u64>(), 1);
    assert_eq!(applied(&f), n);
    assert_eq!(record(&f), held);
    assert_eq!(fusion_split_stats(&f), stats);
    // An applied plot changes it.
    apply(&mut f, 0, &path_plot(0, 8, 450.0), &mut out);
    assert_eq!(applied(&f), n + 1);
    assert_ne!(record(&f), held);
}

// REQ: OA-TRK-431
#[test]
fn an_onset_is_counted_only_when_the_tracker_took_the_mark() {
    let mut out = output_new(1 << 12);
    let mut f = slow_fusion();
    // No track of that key in the tracker: the record rises, the mark has nowhere to go.
    let key = KEY + 7;
    for i in 0..8 {
        for (radar, north) in [(0usize, 450.0), (1, -450.0)] {
            let (m, p) = path_plot(radar, i, north);
            note_plot_residual(&mut f, key, radar, &m, &p);
        }
    }
    let st = f.split.as_ref().unwrap();
    assert!(st.table.get(&key).unwrap().is_active());
    assert_eq!(st.flagged, [key]);
    assert_eq!(fusion_split_stats(&f).onsets, 0);
    // With a track it is counted once, however many plots follow.
    feed_apart(&mut f, 0, 12, &mut out);
    assert_eq!(fusion_split_stats(&f).onsets, 1);
    assert_eq!(f.split.as_ref().unwrap().flagged, [key, KEY]);
}

// REQ: OA-TRK-431
#[test]
fn a_restored_fusion_has_no_radars_split_mark_and_keeps_the_code_conflict_mark() {
    let mut out = output_new(1 << 12);
    let mut f = raised_fusion(&mut out);
    assert!(tracker_set_code_conflict(&mut f.tracker, KEY, true));
    assert_eq!(marks(&f), 3);
    // The checkpoint holds both marks.
    let checkpoint = crate::tracker_checkpoint(fusion_tracker(&f)).unwrap();
    assert_eq!(
        crate::tracker_buffers(&checkpoint).code_conflict.first(),
        Some(&3)
    );
    // A new fusion with freeing on takes it: the split mark is cleared, the code mark is not, and
    // the detector's table is new.
    let mut g = slow_fusion();
    fusion_set_radar_split(&mut g, true, true);
    fusion_restore_tracker(&mut g, checkpoint);
    assert_eq!(marks(&g), 1);
    let st = g.split.as_ref().unwrap();
    assert!(st.free_plots && st.table.is_empty() && st.flagged.is_empty());
    assert_eq!(fusion_split_stats(&g), SplitStats::default());
    // The restored tracker is the checkpoint's.
    assert_eq!(applied(&g), applied(&f));
    // With the detector off it stays off and the mark is cleared as well.
    let checkpoint = crate::tracker_checkpoint(fusion_tracker(&f)).unwrap();
    let mut h = slow_fusion();
    fusion_set_radar_split(&mut h, false, false);
    fusion_restore_tracker(&mut h, checkpoint);
    assert_eq!(marks(&h), 1);
    assert!(h.split.is_none());
}

// REQ: OA-TRK-431
#[test]
fn turning_the_detector_off_or_starting_it_again_clears_the_radars_split_marks() {
    let mut out = output_new(1 << 12);
    let mut f = raised_fusion(&mut out);
    assert!(tracker_set_code_conflict(&mut f.tracker, KEY, true));
    let on = fusion_network_owned_bytes(&f);
    fusion_set_radar_split(&mut f, false, false);
    assert_eq!(marks(&f), 1);
    assert!(f.split.is_none());
    // The footprint no longer holds the table, and the stat is the sum as it stands.
    let off = fusion_network_owned_bytes(&f);
    assert!(off < on);
    assert_eq!(f.stats.network_fusion_owned_bytes, off);
    // On again, a new table: the mark is not there and the track has no record.
    let mut g = raised_fusion(&mut out);
    assert!(tracker_set_code_conflict(&mut g.tracker, KEY, true));
    fusion_set_radar_split(&mut g, true, false);
    assert_eq!(marks(&g), 1);
    assert!(g.split.as_ref().unwrap().table.is_empty());
    assert_eq!(g.stats.network_fusion_owned_bytes, on);
}

// REQ: OA-TRK-431
#[test]
fn a_coasting_raised_track_is_cleared_when_a_radar_has_been_silent_past_its_limit() {
    let mut out = output_new(1 << 12);
    let mut f = raised_fusion(&mut out);
    // Radar 0's last plot is round 7's, at 84 s; radar 1's a second later. Three scans of 12 s
    // is the limit: at exactly 36 s, and a millisecond short of 36.001 s, both radars still
    // speak for the track.
    let last0 = 7 * SCAN;
    split_expire(&mut f, last0 + 36_000_999_999);
    assert_eq!(marks(&f), 2);
    assert!(record(&f).is_active());
    assert_eq!(f.split.as_ref().unwrap().flagged, [KEY]);
    // One millisecond more and radar 0 has gone: one radar is not two.
    split_expire(&mut f, last0 + 36_001_000_000);
    assert_eq!(marks(&f), 0);
    assert!(!record(&f).is_active());
    assert!(f.split.as_ref().unwrap().flagged.is_empty());
    // Nothing is left to do, and a track not flagged is not touched.
    let held = record(&f);
    split_expire(&mut f, last0 + 1_000 * SCAN);
    assert_eq!((marks(&f), record(&f)), (0, held));
}

// REQ: OA-TRK-431
#[test]
fn the_cycle_and_the_finish_clear_a_coasting_raised_track_without_a_plot() {
    let mut out = output_new(1 << 12);
    let last0 = 7 * SCAN;
    // 36 s after radar 0's last plot is not past the limit (the last instant of the second
    // before it is the time looked at); 37 s is.
    let mut f = raised_fusion(&mut out);
    fusion_advance(&mut f, last0 + 36 * 1_000_000_000, &mut out);
    assert_eq!(marks(&f), 2);
    fusion_advance(&mut f, last0 + 37 * 1_000_000_000, &mut out);
    assert_eq!(marks(&f), 0);
    assert!(f.split.as_ref().unwrap().flagged.is_empty());
    let mut g = raised_fusion(&mut out);
    fusion_finish(&mut g, last0 + 36_000_999_999, &mut out);
    assert_eq!(marks(&g), 2);
    let mut g = raised_fusion(&mut out);
    fusion_finish(&mut g, last0 + 36_001_000_000, &mut out);
    assert_eq!(marks(&g), 0);
}

// REQ: OA-TRK-431
#[test]
fn a_listed_key_whose_record_has_cleared_or_gone_leaves_the_list_at_the_next_cycle() {
    let mut out = output_new(1 << 12);
    let mut f = raised_fusion(&mut out);
    let st = f.split.as_mut().unwrap();
    // A key with no record, and a record that is not raised.
    assert!(st.table.insert(KEY + 1, TrackSplit::new()));
    st.flagged.extend([KEY + 1, KEY + 2]);
    split_expire(&mut f, 7 * SCAN);
    assert_eq!(f.split.as_ref().unwrap().flagged, [KEY]);
    // Off: nothing to look at.
    fusion_set_radar_split(&mut f, false, false);
    split_expire(&mut f, 7 * SCAN);
}

// REQ: OA-TRK-431
#[test]
fn a_full_table_is_swept_once_a_bucket_and_refuses_in_one_step_between() {
    let mut out = output_new(1 << 12);
    let mut f = slow_fusion();
    f.split.as_mut().unwrap().records_max = 3;
    let key = |k: u32| KEY + 100 + k;
    for k in 0..4 {
        tracker_update(
            &mut f.tracker,
            &Measurement {
                addr: key(k),
                ..path_plot(0, 0, 0.0).0
            },
            &mut out,
        );
    }
    let (m, p) = path_plot(0, 0, 0.0);
    // The table fills to its three records with no sweep: it is swept only once it is full.
    for k in 0..3 {
        note_plot_residual(&mut f, key(k), 0, &m, &p);
        let st = fusion_split_stats(&f);
        assert_eq!((st.sweeps, st.table_full), (0, 0), "{k}");
    }
    assert_eq!(f.split.as_ref().unwrap().table.len(), 3);
    // Ten plots of a fourth track in one bucket: one sweep, which finds three live tracks, and
    // ten refusals.
    for _ in 0..10 {
        note_plot_residual(&mut f, key(3), 0, &m, &p);
    }
    let st = fusion_split_stats(&f);
    assert_eq!((st.sweeps, st.table_full), (1, 10));
    assert_eq!(f.split.as_ref().unwrap().table.len(), 3);
    // The next bucket sweeps once more, and no more.
    f.stats.buckets += 1;
    for _ in 0..5 {
        note_plot_residual(&mut f, key(3), 0, &m, &p);
    }
    let st = fusion_split_stats(&f);
    assert_eq!((st.sweeps, st.table_full), (2, 15));
    // A plot of a track that has a record never sweeps and is never refused.
    f.stats.buckets += 1;
    note_plot_residual(&mut f, key(0), 0, &m, &p);
    assert_eq!(fusion_split_stats(&f).sweeps, 2);
    // A record of a track that is gone is what a sweep removes, and its key leaves the list; the
    // new track takes the room, in that bucket's one sweep.
    let st = f.split.as_mut().unwrap();
    assert!(st.table.remove(&key(2)).is_some());
    assert!(st.table.insert(KEY, TrackSplit::new()));
    st.flagged.extend([KEY, key(0)]);
    f.stats.buckets += 1;
    note_plot_residual(&mut f, key(3), 0, &m, &p);
    let st = f.split.as_ref().unwrap();
    assert_eq!(fusion_split_stats(&f).sweeps, 3);
    assert_eq!(fusion_split_stats(&f).table_full, 15);
    assert!(st.table.contains_key(&key(3)) && !st.table.contains_key(&KEY));
    assert_eq!(st.flagged, [key(0)]);
}

// REQ: OA-TRK-431
#[test]
fn the_table_is_in_the_footprint_and_the_buffer_list() {
    let mut f = fusion();
    let slot = core::mem::size_of::<Option<(u32, TrackSplit)>>();
    // 8,192 slots of 800 bytes.
    assert_eq!(slot, 800);
    assert_eq!(fusion_split_bytes(&f), 6_553_600);
    let on = fusion_network_owned_bytes(&f);
    let buffers = fusion_buffers(&f);
    assert_eq!(f.stats.network_fusion_owned_bytes, on);
    fusion_set_radar_split(&mut f, false, false);
    let off = fusion_network_owned_bytes(&f);
    // The table and the list of raised keys, 4 bytes for each of 4,096 records.
    assert_eq!(on - off, 6_553_600 + 4 * SPLIT_RECORDS_MAX as u64);
    assert_eq!(fusion_buffers(&f).len() + 2, buffers.len());
}

#[test]
fn a_raised_radars_split_flag_undoes_a_join_of_the_track_and_frees_the_joined_radars_plots() {
    let mut f = fusion();
    fusion_set_birth_join(&mut f, true);
    birth_join::join_record(&mut f, KEY, 1, 0, 0o4321);
    assert!(f.split.as_mut().unwrap().table.insert(KEY, raised_record()));
    // A join of another track is not touched, and a plot after the window is not watched.
    birth_join::join_record(&mut f, KEY + 1, 1, 0, 0o4321);
    birth_join::join_watch_split(&mut f, KEY, 120_000_000_000);
    assert!(!birth_join::join_frees(&f, KEY, 1));
    birth_join::join_watch_split(&mut f, KEY, 10_000_000_000);
    assert!(birth_join::join_frees(&f, KEY, 1));
    assert!(!birth_join::join_frees(&f, KEY, 0));
    assert!(!birth_join::join_frees(&f, KEY + 1, 1));
    assert_eq!(fusion_stats(&f).join_undone_split, 1);
}
