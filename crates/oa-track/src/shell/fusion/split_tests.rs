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
        primary_only: false,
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
                range_m: 50_000.0,
                az_deg: 0.0,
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
        // The low bits are the fusion's marks; the tracker keeps its own above them (OA-TRK-450).
        & 3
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
fn a_plot_the_tracker_did_not_apply_changes_no_record_and_only_a_jump_is_evidence() {
    let mut out = output_new(1 << 12);
    // The tracker confirms the track after two plots, so its gate is on.
    let mut f = raised(fusion(), &mut out);
    f.cfg.log_assign = true;
    let held = record(&f);
    let (n, stats) = (applied(&f), fusion_split_stats(&f));
    // Radar 1's plot 20 km from the track the tracker follows: the gate rejects it as a jump, and
    // the log says the tracker did not apply it. It is evidence for the track, not part of its record.
    apply(&mut f, 1, &path_plot(1, 8, -20_000.0), &mut out);
    assert_eq!(applied(&f), n);
    assert_eq!(tracker_stats(&f.tracker).jump_rejected, 1);
    assert_eq!(tracker_stats(&f.tracker).offered, n + 1);
    assert_eq!(fusion_assign_log(&f).how, [HOW_UNAPPLIED]);
    assert_eq!(record(&f), held);
    let after = fusion_split_stats(&f);
    assert_eq!(after.reject_used_unapplied, stats.reject_used_unapplied + 1);
    assert_eq!(
        SplitStats {
            reject_used_unapplied: stats.reject_used_unapplied,
            ..after
        },
        stats
    );
    // Older than its out-of-order window: late, dropped. Not a valid measurement: refused. Neither
    // is evidence, and neither moves any count.
    let mut late = path_plot(0, 8, 450.0);
    late.0.toa_ns = -1_000 * SCAN;
    apply(&mut f, 0, &late, &mut out);
    assert_eq!(tracker_stats(&f.tracker).late_window, 1);
    let mut bad = path_plot(0, 9, 450.0);
    bad.0.pos_cov_m2 = [f32::NAN; 3];
    apply(&mut f, 0, &bad, &mut out);
    assert_eq!(tracker_stats(&f.tracker).refused.iter().sum::<u64>(), 1);
    assert_eq!(applied(&f), n);
    assert_eq!(record(&f), held);
    assert_eq!(fusion_split_stats(&f), after);
    assert_eq!(
        fusion_assign_log(&f).how,
        [HOW_UNAPPLIED, HOW_UNAPPLIED, HOW_UNAPPLIED]
    );
    // An applied plot changes the record.
    apply(&mut f, 0, &path_plot(0, 8, 450.0), &mut out);
    assert_eq!(applied(&f), n + 1);
    assert_ne!(record(&f), held);
    assert_eq!(fusion_assign_log(&f).how.last(), Some(&HOW_HARD));
}

/// Radar 1's plot of round `round` 20 km north of the prediction of the track `KEY`, with the
/// measurement it converts to (the tracker's gate rejects it as a jump).
fn jump_plot(f: &Fusion, round: i64) -> (Measurement, RadarPlot) {
    let p = plot_off(f, 1, round * SCAN + 1_000_000_000, 0.0, 20_000.0);
    let (row, _) = tracker_predict_for_association(&f.tracker, KEY, p.time_ns).unwrap();
    let c = plot_convert(
        &f.geoms[1],
        &f.sites[1],
        &p,
        &NO_BIAS,
        track_height(&row),
        KEY,
    )
    .unwrap();
    (c.m, p)
}

// REQ: OA-TRK-431
#[test]
fn plots_the_tracker_rejects_as_jumps_raise_the_flag_through_the_evidence() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    // Radar 1's plots, each far from the track, given to it and rejected as jumps; radar 0 goes on.
    for i in 8..14 {
        feed_radar_0(&mut f, i, i + 1, &mut out);
        if i <= 10 {
            let jump = jump_plot(&f, i);
            apply(&mut f, 1, &jump, &mut out);
        }
        if i == 10 {
            assert_eq!(run_of(&f, 1), 3);
            assert_eq!(marks(&f), 0);
        }
    }
    assert_eq!(marks(&f), 2);
    assert!(record(&f).is_active() && record(&f).frees(1));
    let st = fusion_split_stats(&f);
    assert_eq!((st.reject_used_unapplied, st.onsets), (3, 1));
    assert_eq!(tracker_stats(&f.tracker).jump_rejected, 3);
}

const OTHER: u32 = KEY_RADAR_BASE + 6;

/// Radar 1's plot of round `round`, `north_m` north of the prediction of the track `KEY` (as
/// [`plot_off`] has it), with the measurement it converts to for the track `OTHER`.
fn other_plot(f: &Fusion, round: i64, north_m: f64) -> (Measurement, RadarPlot) {
    let p = plot_off(f, 1, round * SCAN + 1_000_000_000, 0.0, north_m);
    let (row, _) = tracker_predict_for_association(&f.tracker, KEY, p.time_ns).unwrap();
    let c = plot_convert(
        &f.geoms[1],
        &f.sites[1],
        &p,
        &NO_BIAS,
        track_height(&row),
        OTHER,
    )
    .unwrap();
    (c.m, p)
}

fn apply_other(f: &mut Fusion, mp: &(Measurement, RadarPlot), out: &mut TrackOutput) {
    let dj = Decision {
        kind: D_APPLY,
        key: OTHER,
        how: 0,
        m: mp.0,
        resid: None,
    };
    apply_plot(f, &dj, 1, &mp.1, out);
}

/// As [`raised_by_evidence`], but radar 1's plot of round 12 (at 145 s) is taken by a second track,
/// `OTHER`, 2,500 m south of `KEY`, where the rejected plots of rounds 8 to 10 lay. At round 13
/// the flag is up on `KEY`. Returns the fusion and `OTHER`'s plot of round 13 (at 157 s), the
/// last second the run of rejected plots (newest at 121 s) is fresh.
fn flagged_beside_another(out: &mut TrackOutput) -> (Fusion, RadarPlot) {
    let mut f = fed_fusion(out);
    for i in 8..14 {
        feed_radar_0(&mut f, i, i + 1, out);
        if i <= 10 {
            reject_far(&mut f, i, -2500.0);
        }
        if i == 12 {
            let first = other_plot(&f, 12, -2500.0);
            apply_other(&mut f, &first, out);
        }
    }
    assert_eq!((marks(&f), run_of(&f, 1)), (2, 3));
    assert!(record(&f).is_active() && record(&f).frees(1));
    // The first plot of a track explains nothing.
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_explained_runs, st.reject_flag_cleared_explained),
        (0, 0)
    );
    let second = other_plot(&f, 13, -2500.0);
    assert_eq!(second.1.time_ns, 157_000_000_000);
    (f, second.1)
}

/// The tracker's scan note of `OTHER` for radar 1 is set to `t_ns`.
fn set_other_scan(f: &mut Fusion, t_ns: i64) {
    *f.plot_scan[0].get_mut(&(OTHER, 1)).unwrap() = t_ns;
}

// REQ: OA-TRK-431
#[test]
fn a_plot_another_track_took_drops_the_evidence_it_agrees_with_and_clears_the_flag() {
    let mut out = output_new(1 << 12);
    let (mut f, _) = flagged_beside_another(&mut out);
    // Its second plot of the radar, a scan after the first: the run goes and the flag with it.
    let second = other_plot(&f, 13, -2500.0);
    apply_other(&mut f, &second, &mut out);
    assert_eq!(run_of(&f, 1), 0);
    assert!(!record(&f).is_active() && !record(&f).frees(1));
    assert_eq!(marks(&f), 0);
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_explained_runs, st.reject_flag_cleared_explained),
        (1, 1)
    );
    assert_eq!(st.onsets, 1);
    // The track that took the plots has a record of its own, not flagged.
    assert!(!f
        .split
        .as_ref()
        .unwrap()
        .table
        .get(&OTHER)
        .unwrap()
        .is_active());
    // The next plot finds no run to drop.
    let third = other_plot(&f, 14, -2500.0);
    apply_other(&mut f, &third, &mut out);
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_explained_runs, st.reject_flag_cleared_explained),
        (1, 1)
    );
}

// REQ: OA-TRK-431
#[test]
fn only_a_track_fed_by_the_radar_in_its_last_three_scans_explains_the_evidence() {
    let mut out = output_new(1 << 12);
    // The other track's previous plot of the radar three scans (36 s) back counts, a millisecond
    // further back does not.
    let (mut f, p) = flagged_beside_another(&mut out);
    set_other_scan(&mut f, p.time_ns - 3 * SCAN - 1_000_000);
    explain_evidence(&mut f, OTHER, 1, &p);
    assert_eq!((run_of(&f, 1), marks(&f)), (3, 2));
    set_other_scan(&mut f, p.time_ns - 3 * SCAN);
    explain_evidence(&mut f, OTHER, 1, &p);
    assert_eq!((run_of(&f, 1), marks(&f)), (0, 0));
    // A track with no note of the radar at all explains nothing.
    let (mut f, p) = flagged_beside_another(&mut out);
    assert!(f.plot_scan[0].remove(&(OTHER, 1)).is_some());
    explain_evidence(&mut f, OTHER, 1, &p);
    assert_eq!((run_of(&f, 1), marks(&f)), (3, 2));
}

// REQ: OA-TRK-431
#[test]
fn the_evidence_is_explained_only_by_another_track_of_its_radar_that_the_plot_agrees_with() {
    let mut out = output_new(1 << 12);
    let (mut f, p) = flagged_beside_another(&mut out);
    // The track's own plot is no other track's.
    f.plot_scan[0].insert((KEY, 1), p.time_ns - SCAN);
    explain_evidence(&mut f, KEY, 1, &p);
    assert_eq!(run_of(&f, 1), 3);
    // Radar 0's plot, though the other track has taken radar 0's plots as well: the run is radar 1's.
    f.plot_scan[0].insert((OTHER, 0), p.time_ns - SCAN);
    explain_evidence(&mut f, OTHER, 0, &p);
    assert_eq!(run_of(&f, 1), 3);
    // A plot 3,000 m north of the track, 5,500 m from the rejected plots: not the same object.
    let away = other_plot(&f, 13, 3000.0).1;
    explain_evidence(&mut f, OTHER, 1, &away);
    assert_eq!((run_of(&f, 1), marks(&f)), (3, 2));
    // A run silent for more than three scans (157 s is the last second of the 121 s run's).
    let mut late = p;
    late.time_ns += 1_000_000;
    set_other_scan(&mut f, late.time_ns - SCAN);
    explain_evidence(&mut f, OTHER, 1, &late);
    assert_eq!((run_of(&f, 1), marks(&f)), (3, 2));
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_explained_runs, st.reject_flag_cleared_explained),
        (0, 0)
    );
    // The plot itself explains it.
    explain_evidence(&mut f, OTHER, 1, &p);
    assert_eq!((run_of(&f, 1), marks(&f)), (0, 0));
}

// REQ: OA-TRK-431
#[test]
fn the_cap_of_four_tracks_looked_at_is_counted_when_a_fifth_holds_a_run() {
    let mut out = output_new(1 << 12);
    // Besides KEY, `extra` tracks hold a fresh run of radar 1; OTHER's plot looks at 4 at most.
    let hit = |extra: u32, out: &mut TrackOutput| {
        let (mut f, p) = flagged_beside_another(out);
        for i in 0..extra {
            evidence_table(&mut f.split.as_mut().unwrap().evidence);
            let mut ev = SplitEvidence::new();
            let rej = SplitReject {
                resid_m: [0.0, -2500.0],
                cov: [2e4, 0.0, 2e4],
            };
            ev.note(1, p.time_ns - SCAN, SCAN, &rej);
            assert!(f.split.as_mut().unwrap().evidence.insert(KEY + 100 + i, ev));
        }
        set_other_scan(&mut f, p.time_ns - SCAN);
        explain_evidence(&mut f, OTHER, 1, &p);
        // KEY is one of the holders, and the last in the table's order is the one left out, so
        // the run on KEY is looked at only when it is among the first four.
        fusion_split_stats(&f).reject_explain_cap_hit
    };
    // KEY and 3 more: 4 holders, none left out. KEY and 4 more: 5, one is.
    assert_eq!(hit(0, &mut out), 0);
    assert_eq!(hit(3, &mut out), 0);
    assert_eq!(hit(4, &mut out), 1);
    assert_eq!(hit(6, &mut out), 1);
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
        crate::tracker_buffers(&checkpoint)
            .code_conflict
            .first()
            .map(|marks| marks & 3),
        Some(3)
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
    // The table, the rejected-plot evidence (2 slots of 176 bytes until the first rejected plot
    // is noted, 2,048 after) and the list of raised keys, 4 bytes for each of 4,096 records.
    let slot = core::mem::size_of::<Option<(u32, SplitEvidence)>>();
    assert_eq!(2 * slot, 352);
    assert_eq!(
        on - off,
        6_553_600 + 2 * slot as u64 + 4 * SPLIT_RECORDS_MAX as u64
    );
    assert_eq!(fusion_buffers(&f).len() + 3, buffers.len());
}

// ---- the evidence of rejected plots (OA-TRK-431) ------------------------------------------------

/// A plot of `radar` at `time_ns` that lies `east_m` and `north_m` from the prediction of the
/// track `KEY` at that time, as the radar would measure it.
fn plot_off(f: &Fusion, radar: usize, time_ns: i64, east_m: f64, north_m: f64) -> RadarPlot {
    let (row, _) = tracker_predict_for_association(&f.tracker, KEY, time_ns).unwrap();
    let frame = frame_new(f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
    let (lat, lon) = oa_geo::aeqd::unproject(&frame, east_m, north_m).unwrap();
    let (range_m, az_deg) = crate::radar::polar_of(&f.geoms[radar], lat, lon, 20_000.0 * FT_M);
    RadarPlot {
        time_ns,
        range_m,
        az_deg,
        ..plot_at(0.0, 0.0)
    }
}

/// The decision of a plot no track took whose nearest track is `key`, and radar 1's plot of round
/// `round` `north_m` north of the prediction of the track `KEY`.
fn unassigned(f: &Fusion, key: u32, round: i64, north_m: f64) -> (Decision, RadarPlot) {
    let p = plot_off(f, 1, round * SCAN + 1_000_000_000, 0.0, north_m);
    (decision(D_UNASSIGNED, key, &p), p)
}

fn decision(kind: u8, key: u32, p: &RadarPlot) -> Decision {
    Decision {
        kind,
        key,
        how: 0,
        m: Measurement {
            toa_ns: p.time_ns,
            ..fix(0, 0)
        },
        resid: None,
    }
}

fn reject_far(f: &mut Fusion, round: i64, north_m: f64) {
    let (dj, p) = unassigned(f, KEY, round, north_m);
    note_rejected_plot(f, &dj, 1, &p);
}

/// Radar 0's applied plots of rounds `from` to `to`, on the track's own line.
fn feed_radar_0(f: &mut Fusion, from: i64, to: i64, out: &mut TrackOutput) {
    for i in from..to {
        apply(f, 0, &path_plot(0, i, 0.0), out);
    }
}

/// A fusion whose track has 8 applied plots of radar 0 (rounds 0 to 7, the last at 84 s). The
/// tracker confirms the track after two plots, so no late plot restarts it.
fn fed_fusion(out: &mut TrackOutput) -> Fusion {
    let mut f = fusion();
    feed_radar_0(&mut f, 0, 8, out);
    assert_eq!((applied(&f), marks(&f)), (8, 0));
    f
}

/// `f` with radar 1's rejected plots of rounds 8 to 10 (at 97, 109 and 121 s) noted and radar 0's
/// applied plots of rounds 8 to 13 (the last at 156 s): flagged by the evidence at the last.
fn raised_by_evidence(out: &mut TrackOutput) -> Fusion {
    let mut f = fed_fusion(out);
    for i in 8..14 {
        feed_radar_0(&mut f, i, i + 1, out);
        if i <= 10 {
            reject_far(&mut f, i, -2500.0);
        }
    }
    assert_eq!(marks(&f), 2);
    assert!(record(&f).is_active() && record(&f).frees(1));
    assert_eq!(fusion_split_stats(&f).onsets, 1);
    f
}

fn run_of(f: &Fusion, radar: u16) -> u8 {
    f.split
        .as_ref()
        .and_then(|s| s.evidence.get(&KEY))
        .map_or(0, |e| e.run_of(radar))
}

// REQ: OA-TRK-431
#[test]
fn the_flag_rises_on_the_third_rejected_plot_in_a_row_and_never_before() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    // Two rejected plots, however many applied plots follow while the evidence is fresh: nothing.
    reject_far(&mut f, 8, -2500.0);
    reject_far(&mut f, 9, -2500.0);
    assert_eq!(run_of(&f, 1), 2);
    feed_radar_0(&mut f, 8, 11, &mut out);
    assert_eq!((marks(&f), record(&f).is_active()), (0, false));
    // The third makes the run; the flag needs the persistence of three applied plots after it.
    reject_far(&mut f, 10, -2500.0);
    assert_eq!(run_of(&f, 1), 3);
    assert_eq!((marks(&f), record(&f).is_active()), (0, false));
    feed_radar_0(&mut f, 11, 13, &mut out);
    assert_eq!((marks(&f), record(&f).is_active()), (0, false));
    assert_eq!(fusion_split_stats(&f).onsets, 0);
    feed_radar_0(&mut f, 13, 14, &mut out);
    assert_eq!((marks(&f), record(&f).is_active()), (2, true));
    assert_eq!(fusion_split_stats(&f).onsets, 1);
    assert_eq!(f.split.as_ref().unwrap().flagged, [KEY]);
    let stats = fusion_split_stats(&f);
    assert_eq!(
        (stats.reject_used_unassigned, stats.reject_used_held),
        (3, 0)
    );
    // The applied-plot record holds radar 0's plots only: a rejected plot never entered it.
    assert_eq!(record(&f).radars_held(), 1);
}

// REQ: OA-TRK-431
#[test]
fn rejected_plots_alone_never_set_the_mark_and_a_held_plot_counts_the_same() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    let before = record(&f);
    for i in 0..12 {
        let p = plot_off(
            &f,
            1,
            8 * SCAN + 1_000_000_000 + i * 1_000_000,
            0.0,
            -2500.0,
        );
        note_rejected_plot(&mut f, &decision(D_HELD, KEY, &p), 1, &p);
    }
    // Twelve held plots in a row: the run is full, and no mark, no record change, no onset.
    assert_eq!(run_of(&f, 1), 3);
    assert_eq!((marks(&f), applied(&f)), (0, 8));
    assert_eq!(record(&f), before);
    assert!(f.split.as_ref().unwrap().flagged.is_empty());
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_used_held, st.reject_used_unassigned, st.onsets),
        (12, 0, 0)
    );
    // One applied plot is the earliest the record can say anything, and it takes three.
    feed_radar_0(&mut f, 8, 9, &mut out);
    assert_eq!(marks(&f), 0);
}

// REQ: OA-TRK-431
#[test]
fn every_plot_that_is_not_evidence_is_counted_by_its_reason_and_changes_nothing() {
    let case = |dj: Decision, p: RadarPlot, radar: usize, want: SplitStats| {
        let mut f = fed_fusion(&mut output_new(1 << 12));
        let before = record(&f);
        note_rejected_plot(&mut f, &dj, radar, &p);
        assert_eq!(fusion_split_stats(&f), want);
        assert_eq!(run_of(&f, 1), 0);
        assert_eq!((marks(&f), record(&f)), (0, before));
    };
    let s = SplitStats::default;
    let f = fed_fusion(&mut output_new(1 << 12));
    let (_, p) = unassigned(&f, KEY, 8, -2500.0);
    let with = |kind: u8, key: u32| decision(kind, key, &p);
    case(
        with(D_REFUSED, NO_ADDR),
        p,
        1,
        SplitStats {
            reject_ignored_invalid: 1,
            ..s()
        },
    );
    case(
        with(D_DEFERRED, KEY),
        p,
        1,
        SplitStats {
            reject_ignored_capacity: 1,
            ..s()
        },
    );
    case(
        with(D_MISMATCH, KEY),
        p,
        1,
        SplitStats {
            reject_ignored_addressed: 1,
            ..s()
        },
    );
    // An addressed plot that no track took.
    let addressed = RadarPlot {
        addr: 0xA0_0001,
        ..p
    };
    case(
        with(D_UNASSIGNED, NO_ADDR),
        addressed,
        1,
        SplitStats {
            reject_ignored_addressed: 1,
            ..s()
        },
    );
    // The nearest track is an address's, not a radar-only track.
    case(
        with(D_UNASSIGNED, KEY_RADAR_BASE - 1),
        p,
        1,
        SplitStats {
            reject_ignored_other_track: 1,
            ..s()
        },
    );
    case(
        with(D_UNASSIGNED, NO_ADDR),
        p,
        1,
        SplitStats {
            reject_ignored_other_track: 1,
            ..s()
        },
    );
    // A radar-only track with no record in the detector, and the first key of the range.
    case(
        with(D_UNASSIGNED, KEY + 1),
        p,
        1,
        SplitStats {
            reject_ignored_no_record: 1,
            ..s()
        },
    );
    case(
        with(D_UNASSIGNED, KEY_RADAR_BASE),
        p,
        1,
        SplitStats {
            reject_ignored_no_record: 1,
            ..s()
        },
    );
    // The nearest track is fed by the plot's own radar (radar 0 has applied plots on it); a held
    // plot of that radar is used all the same.
    case(
        with(D_UNASSIGNED, KEY),
        p,
        0,
        SplitStats {
            reject_ignored_feeding: 1,
            ..s()
        },
    );
    // A radar that is not a site of the fusion has no scan period; a plot that cannot be
    // converted is unusable.
    case(
        with(D_UNASSIGNED, KEY),
        p,
        7,
        SplitStats {
            reject_ignored_unusable: 1,
            ..s()
        },
    );
    let bad = RadarPlot {
        range_m: f64::NAN,
        ..p
    };
    case(
        with(D_UNASSIGNED, KEY),
        bad,
        1,
        SplitStats {
            reject_ignored_unusable: 1,
            ..s()
        },
    );
    // An applied plot is none of these, and is not counted here at all.
    case(with(D_APPLY, KEY), p, 1, s());
    // A plot older than the radar's newest rejected plot on the track is out of order; the one
    // before it was used.
    let mut f = fed_fusion(&mut output_new(1 << 12));
    reject_far(&mut f, 9, -2500.0);
    reject_far(&mut f, 8, -2500.0);
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_used_unassigned, st.reject_ignored_out_of_order),
        (1, 1)
    );
    assert_eq!(run_of(&f, 1), 1);
    // The detector off: nothing is counted and nothing fails.
    fusion_set_radar_split(&mut f, false, false);
    reject_far(&mut f, 10, -2500.0);
    assert_eq!(fusion_split_stats(&f), SplitStats::default());
}

// REQ: OA-TRK-431
#[test]
fn a_held_plot_of_the_feeding_radar_is_used_and_an_unassigned_one_is_not() {
    let mut f = fed_fusion(&mut output_new(1 << 12));
    let p = plot_off(&f, 0, 8 * SCAN, 0.0, -2500.0);
    note_rejected_plot(&mut f, &decision(D_HELD, KEY, &p), 0, &p);
    let st = fusion_split_stats(&f);
    assert_eq!((st.reject_used_held, st.reject_ignored_feeding), (1, 0));
    note_rejected_plot(&mut f, &decision(D_UNASSIGNED, KEY, &p), 0, &p);
    assert_eq!(fusion_split_stats(&f).reject_ignored_feeding, 1);
}

// REQ: OA-TRK-431
#[test]
fn a_full_evidence_table_sweeps_the_tracks_without_a_record_and_then_refuses() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    // Entries of tracks with no record are swept, once a bucket, to make room.
    {
        let st = f.split.as_mut().unwrap();
        evidence_table(&mut st.evidence);
        for k in 0..SPLIT_EVIDENCE_MAX as u32 {
            assert!(st
                .evidence
                .insert(KEY_RADAR_BASE + 10_000 + k, SplitEvidence::new()));
        }
    }
    reject_far(&mut f, 8, -2500.0);
    assert_eq!(f.split.as_ref().unwrap().evidence.len(), 1);
    assert_eq!(fusion_split_stats(&f).reject_ignored_table_full, 0);
    // Entries of tracks that have a record are kept: the table is full for a new track.
    let mut g = fed_fusion(&mut out);
    {
        let st = g.split.as_mut().unwrap();
        evidence_table(&mut st.evidence);
        for k in 0..SPLIT_EVIDENCE_MAX as u32 {
            let key = KEY_RADAR_BASE + 10_000 + k;
            assert!(st.table.insert(key, TrackSplit::new()));
            assert!(st.evidence.insert(key, SplitEvidence::new()));
        }
    }
    reject_far(&mut g, 8, -2500.0);
    let st = fusion_split_stats(&g);
    assert_eq!(
        (st.reject_ignored_table_full, st.reject_used_unassigned),
        (1, 0)
    );
    assert!(!g.split.as_ref().unwrap().evidence.contains_key(&KEY));
}

// REQ: OA-TRK-431
#[test]
fn a_plot_within_reach_of_the_prediction_ends_the_run_and_is_counted() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    // A round of radar 0's applied plots and radar 1's rejected plot, which lies 2,500 m from the
    // prediction twice and then 50 m: a plot that lies on the track, though no track took it.
    for (i, north) in [(8, -2500.0), (9, -2500.0), (10, -50.0), (11, -2500.0)] {
        feed_radar_0(&mut f, i, i + 1, &mut out);
        reject_far(&mut f, i, north);
        if i == 10 {
            assert_eq!(run_of(&f, 1), 0);
            let st = fusion_split_stats(&f);
            assert_eq!((st.reject_used_unassigned, st.reject_ended_runs), (3, 1));
        }
    }
    // The next makes a run again, from nothing.
    assert_eq!(run_of(&f, 1), 1);
}

// REQ: OA-TRK-431
#[test]
fn a_radar_whose_plot_is_applied_gives_no_evidence_and_its_run_ends() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    for i in 8..11 {
        feed_radar_0(&mut f, i, i + 1, &mut out);
        reject_far(&mut f, i, -2500.0);
    }
    assert_eq!(run_of(&f, 1), 3);
    // A plot of radar 1 is applied to the track: it feeds it now, and its run ends.
    apply(&mut f, 1, &path_plot(1, 11, 0.0), &mut out);
    assert_eq!(run_of(&f, 1), 0);
    assert!(record(&f).is_fed_by(1));
}

// REQ: OA-TRK-431
#[test]
fn late_plots_are_counted_where_they_are_dropped_and_are_never_evidence() {
    let mut out = output_new(1 << 12);
    let mut f = slow_fusion();
    f.done_bucket = i64::MAX - 1;
    let p = path_plot(0, 3, 0.0).1;
    fusion_plots(
        &mut f,
        0,
        &[
            p,
            RadarPlot {
                time_ns: p.time_ns + 1,
                ..p
            },
        ],
    );
    fusion_advance(&mut f, 1_000 * SCAN, &mut out);
    assert_eq!(f.stats.late, 2);
    assert_eq!(fusion_split_stats(&f).reject_ignored_late, 2);
    let st = f.split.as_ref().unwrap();
    assert!(st.evidence.is_empty() && st.table.is_empty());
}

// REQ: OA-TRK-431
#[test]
fn a_restore_the_switch_off_and_a_coast_clear_the_flag_with_the_evidence_present() {
    let mut out = output_new(1 << 12);
    // Restored: the checkpoint holds the mark, the detector's table and evidence are new.
    let f = raised_by_evidence(&mut out);
    assert_eq!(run_of(&f, 1), 3);
    let checkpoint = crate::tracker_checkpoint(fusion_tracker(&f)).unwrap();
    let mut g = raised_by_evidence(&mut out);
    fusion_restore_tracker(&mut g, checkpoint);
    assert_eq!(marks(&g), 0);
    let st = g.split.as_ref().unwrap();
    assert!(st.evidence.is_empty() && st.table.is_empty() && st.flagged.is_empty());
    // Switched off, and on again: the mark is cleared and the evidence is new.
    let mut g = raised_by_evidence(&mut out);
    fusion_set_radar_split(&mut g, false, false);
    assert_eq!(marks(&g), 0);
    assert!(g.split.is_none());
    let mut g = raised_by_evidence(&mut out);
    fusion_set_radar_split(&mut g, true, false);
    assert_eq!(marks(&g), 0);
    assert!(g.split.as_ref().unwrap().evidence.is_empty());
    // A coast: radar 0, the one feeding the track, last spoke at 156 s. Radar 1's rejected plots
    // go on (to 181 s), so the evidence is fresh at 192 s; the track is flagged at 192 s exactly
    // and not a millisecond after, when radar 0 has been silent past three scans.
    let mut g = raised_by_evidence(&mut out);
    for round in 11..16 {
        reject_far(&mut g, round, -2500.0);
    }
    assert_eq!(run_of(&g, 1), 3);
    let last0 = 13 * SCAN;
    split_expire(&mut g, last0 + 36_000_000_000);
    assert_eq!(marks(&g), 2);
    assert!(record(&g).is_active());
    split_expire(&mut g, last0 + 36_001_000_000);
    assert_eq!(marks(&g), 0);
    assert!(!record(&g).is_active());
    assert!(g.split.as_ref().unwrap().flagged.is_empty());
    // Without a plot of radar 1 after 121 s the evidence goes stale past 157 s: the flag, which
    // needs both, clears at that cycle though radar 0 has been heard from.
    let mut h = raised_by_evidence(&mut out);
    split_expire(&mut h, 121_000_000_000 + 36_000_000_000);
    assert_eq!(marks(&h), 2);
    split_expire(&mut h, 121_000_000_000 + 36_001_000_000);
    assert_eq!(marks(&h), 0);
}

// REQ: OA-TRK-431
#[test]
fn the_evidence_table_is_made_at_the_first_rejected_plot_and_only_with_the_detector_on() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    let slot = core::mem::size_of::<Option<(u32, SplitEvidence)>>();
    // 176 bytes a slot: two slots with the detector, nothing in them, and a world of applied
    // plots alone keeps it so.
    assert_eq!(slot, 176);
    assert_eq!(f.split.as_ref().unwrap().evidence.slots.len(), 2);
    let small = fusion_network_owned_bytes(&f);
    assert_eq!(f.stats.network_fusion_owned_bytes, small);
    // The first rejected plot makes the table, 2,048 slots, 360,448 bytes, and the footprint
    // the fusion reports follows it.
    reject_far(&mut f, 8, -2500.0);
    assert_eq!(
        f.split.as_ref().unwrap().evidence.slots.len(),
        2 * SPLIT_EVIDENCE_MAX
    );
    assert_eq!(slot * 2 * SPLIT_EVIDENCE_MAX, 360_448);
    let on = fusion_network_owned_bytes(&f);
    assert_eq!(on - small, 360_448 - 2 * slot as u64);
    assert_eq!(f.stats.network_fusion_owned_bytes, on);
    // A second one leaves the table as it is.
    let table = f.split.as_ref().unwrap().evidence.slots.as_ptr();
    reject_far(&mut f, 9, -2500.0);
    assert_eq!(f.split.as_ref().unwrap().evidence.slots.as_ptr(), table);
    fusion_set_radar_split(&mut f, false, false);
    let off = fusion_network_owned_bytes(&f);
    assert_eq!(on - off, 6_553_600 + 360_448 + 4 * SPLIT_RECORDS_MAX as u64);
}

// REQ: OA-TRK-431
#[test]
fn the_reject_adds_the_bias_twice_to_the_covariance() {
    let r = split_reject([1.0, -2.0], [10.0, 3.0, 20.0], [100.0, 7.0, 200.0]);
    assert_eq!(r.resid_m, [1.0, -2.0]);
    assert_eq!(r.cov, [210.0, 17.0, 420.0]);
}

// REQ: OA-TRK-431
#[test]
fn the_offset_of_a_plot_from_the_prediction_and_the_sum_of_their_covariances() {
    let row = OutRow {
        t_ns: 0,
        addr: 1,
        ident: u16::MAX,
        ident_ns: i64::MIN,
        ident_conflict: 0,
        lat_e7: 421_500_000,
        lon_e7: -879_000_000,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        pos_cov_m2: [100.0, 20.0, 400.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        turn_rate_rps: 0.0,
        alt_ft: 5_000.0,
        alt_var_ft2: 100.0,
        vrate_fpm: 0.0,
        vrate_var_fps2: 0.0,
        mu_h: [1.0, 0.0],
        mu_v: [1.0, 0.0],
        flags: 0,
    };
    // 0.001 degree east is 82.6 m, 0.001 degree north 111.2 m.
    let m = Measurement {
        lat_e7: 421_510_000,
        lon_e7: -878_990_000,
        pos_cov_m2: [10.0, 5.0, 30.0],
        ..fix(0, 0)
    };
    let ([east, north], cov) = plot_offset(&row, &m);
    assert!(
        (east - 82.6).abs() < 0.5 && (north - 111.2).abs() < 0.5,
        "{east} {north}"
    );
    assert_eq!(cov, [110.0, 25.0, 430.0]);
    let m = Measurement {
        lat_e7: 421_490_000,
        lon_e7: -879_010_000,
        ..m
    };
    let ([east, north], _) = plot_offset(&row, &m);
    assert!(east < -82.0 && north < -111.0, "{east} {north}");
}

// REQ: OA-TRK-480
#[test]
fn a_rejected_plot_is_judged_with_the_tracks_velocity() {
    // A track going east at 150 m/s and north at 80: the offset of a plot from it comes with that
    // velocity, which the calibration's time difference is multiplied by.
    let mut f = fusion();
    let mut out = output_new(64);
    let m = Measurement {
        vel_east_mps: 150.0,
        vel_north_mps: 80.0,
        ..fix(421_500_000, -879_000_000)
    };
    tracker_update(&mut f.tracker, &m, &mut out);
    let plot = RadarPlot {
        time_ns: SCAN,
        ..plot_at(20_000.0, 15.0)
    };
    let (_, _, [east, north]) = plot_offset_vel(&f, KEY, 1, &plot).unwrap();
    assert!(
        (east - 150.0).abs() < 5.0 && (north - 80.0).abs() < 5.0,
        "{east} {north}"
    );
}

fn track_at(key: u32, rho: f64, az: f64) -> TrackAt {
    TrackAt {
        key,
        rho,
        az,
        ground: rho,
        sigma: 0.0,
    }
}

// REQ: OA-TRK-431
#[test]
fn the_window_is_three_nautical_miles_or_three_times_the_95_percent_error() {
    let s = RadarSite {
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        ..SITE
    };
    // Near: the error is small, the window is 3 NM.
    assert_eq!(evidence_window_m(&s, 50_000.0), 5_556.0);
    // At 600 km the cross-range sigma is 0.08 degrees of 600 km = 837.8 m: 3 x 2 x 837.8 = 5,027 m,
    // still under 3 NM; at 800 km it is 1,117 m: 6,702 m.
    let near = evidence_window_m(&s, 600_000.0);
    assert_eq!(near, 5_556.0);
    let far = evidence_window_m(&s, 800_000.0);
    assert!((far - 6_702.0).abs() < 1.0, "{far}");
    // The range error counts when it is the larger.
    let big = RadarSite {
        sigma_range_m: 1_500.0,
        ..s
    };
    assert_eq!(evidence_window_m(&big, 50_000.0), 9_000.0);
}

// REQ: OA-TRK-431
#[test]
fn the_nearest_track_is_found_in_the_window_and_the_plots_that_end_here_are_counted() {
    let mut f = fed_fusion(&mut output_new(1 << 12));
    let tracks = [
        track_at(KEY + 2, 50_000.0, 90.05),
        track_at(KEY + 1, 50_000.0, 90.01),
        track_at(KEY_RADAR_BASE - 1, 50_000.0, 90.0),
        track_at(KEY + 3, 50_000.0, 91.0),
    ];
    let p = plot_at(50_000.0, 90.0);
    let s = SITE;
    let mut searched = 0;
    let near = |f: &mut Fusion, pairs: &[Pair], searched: &mut usize, p: &RadarPlot| {
        nearest_track(f, &tracks, pairs, 0, p, (&NO_BIAS, &s), searched)
    };
    // The nearest radar-only track: the address track and the farther ones are not taken.
    assert_eq!(near(&mut f, &[], &mut searched, &p), Some(KEY + 1));
    assert_eq!(searched, 1);
    // 3 NM is 5,556 m: a track 5,500 m out is in, one 5,600 m out is not.
    let edge = |d: f64| [track_at(KEY + 4, 50_000.0 + d, 90.0)];
    let at =
        |f: &mut Fusion, d: f64| nearest_track(f, &edge(d), &[], 0, &p, (&NO_BIAS, &s), &mut 0);
    assert_eq!(at(&mut f, 5_500.0), Some(KEY + 4));
    assert_eq!(at(&mut f, 5_600.0), None);
    assert_eq!(fusion_split_stats(&f).reject_ignored_no_track, 1);
    // A plot some track gated is not a gate rejection: counted as lost to another's assignment.
    let pair = Pair {
        track: 0,
        plot: 0,
        cost: 1.0,
    };
    assert_eq!(near(&mut f, &[pair], &mut searched, &p), None);
    assert_eq!(fusion_split_stats(&f).reject_ignored_lost_assignment, 1);
    // Another plot's pair does not count.
    let other = Pair { plot: 1, ..pair };
    assert_eq!(near(&mut f, &[other], &mut searched, &p), Some(KEY + 1));
    // The search limit is 16 a bucket: the 17th is counted and not searched.
    let mut n = 0;
    for _ in 0..20 {
        n += usize::from(near(&mut f, &[], &mut searched, &p).is_some());
    }
    assert_eq!(searched, EVIDENCE_SEARCH_MAX);
    assert_eq!(n, EVIDENCE_SEARCH_MAX - 2);
    assert_eq!(
        fusion_split_stats(&f).reject_ignored_search_cap,
        20 - (EVIDENCE_SEARCH_MAX as u64 - 2)
    );
    // Off: nothing is searched.
    fusion_set_radar_split(&mut f, false, false);
    assert_eq!(near(&mut f, &[], &mut 0, &p), None);
}

// REQ: OA-TRK-431
#[test]
fn a_plot_no_track_took_reaches_the_evidence_through_the_whole_association() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    // Radar 1's plots 900 m north of the track, in one bucket: no track gates them, the nearest
    // track is the one fed by radar 0, and each is an event. The list has room for one: the other
    // two are counted as refused.
    let t = 8 * SCAN + 1_000_000_000;
    let plots: Vec<RadarPlot> = [0i64, 1, 2]
        .iter()
        .map(|i| plot_off(&f, 1, t + i * 1_000_000, 0.0, -2500.0 - 1000.0 * *i as f64))
        .collect();
    f.evs = Vec::with_capacity(1);
    let cap = f.evs.capacity() as u64;
    fusion_plots(&mut f, 1, &plots);
    fusion_advance(&mut f, 1_000_000_000_000, &mut out);
    assert_eq!(f.stats.scratch_full, 3 - cap);
    let st = fusion_split_stats(&f);
    assert_eq!(
        st.reject_used_unassigned + st.reject_ignored_no_record,
        cap.min(3)
    );
    // With the detector off none of them is an event.
    let mut g = fed_fusion(&mut out);
    fusion_set_radar_split(&mut g, false, false);
    g.evs = Vec::with_capacity(1);
    fusion_plots(&mut g, 1, &plots);
    fusion_advance(&mut g, 1_000_000_000_000, &mut out);
    assert_eq!(g.stats.scratch_full, 0);
}

// REQ: OA-TRK-431
#[test]
fn only_plots_with_something_to_tell_become_events_and_only_with_the_detector_on() {
    let run = |on: bool, addr_on: bool, plots: &[RadarPlot]| {
        let mut out = output_new(1 << 12);
        let mut f = fed_fusion(&mut out);
        f.cfg.use_address = addr_on;
        fusion_set_radar_split(&mut f, on, false);
        f.evs = Vec::with_capacity(1);
        fusion_plots(&mut f, 1, plots);
        fusion_advance(&mut f, 1_000_000_000_000, &mut out);
        (f.stats.scratch_full, fusion_split_stats(&f))
    };
    let t = 8 * SCAN + 1_000_000_000;
    // A plot far from every track gated by none: no event, so counted as no track alone.
    let far = RadarPlot {
        time_ns: t,
        ..plot_at(200_000.0, 10.0)
    };
    let (full, st) = run(true, true, &[far, far, far]);
    assert_eq!(
        (
            full,
            st.reject_ignored_no_track,
            st.reject_ignored_other_track
        ),
        (0, 3, 0)
    );
    // An addressed plot no track took is an event with addresses on, and not with them off.
    let addressed = RadarPlot {
        addr: 0xA0_0001,
        ..far
    };
    let (full, st) = run(true, true, &[addressed, addressed, addressed]);
    assert_eq!((full, st.reject_ignored_addressed), (3 - 1, 1));
    let (full, st) = run(true, false, &[addressed, addressed, addressed]);
    assert_eq!((full, st.reject_ignored_addressed), (0, 0));
    assert_eq!(run(false, true, &[addressed, addressed, addressed]).0, 0);
}

// REQ: OA-TRK-431
#[test]
fn the_sweep_runs_only_when_full_and_once_a_bucket() {
    let mut out = output_new(1 << 12);
    let mut f = fed_fusion(&mut out);
    // Not full: an entry of a track with no record stays.
    let st = f.split.as_mut().unwrap();
    evidence_table(&mut st.evidence);
    st.evidence
        .insert(KEY_RADAR_BASE + 9_999, SplitEvidence::new());
    reject_far(&mut f, 8, -2500.0);
    assert_eq!(f.split.as_ref().unwrap().evidence.len(), 2);
    // Full of tracks with no record, and already swept in this bucket: refused.
    let mut g = fed_fusion(&mut out);
    let buckets = g.stats.buckets;
    let st = g.split.as_mut().unwrap();
    evidence_table(&mut st.evidence);
    for k in 0..SPLIT_EVIDENCE_MAX as u32 {
        assert!(st
            .evidence
            .insert(KEY_RADAR_BASE + 10_000 + k, SplitEvidence::new()));
    }
    st.evidence_swept_at = buckets;
    reject_far(&mut g, 8, -2500.0);
    let stats = fusion_split_stats(&g);
    assert_eq!(
        (
            stats.reject_ignored_table_full,
            stats.reject_used_unassigned
        ),
        (1, 0)
    );
    assert_eq!(g.split.as_ref().unwrap().evidence.len(), SPLIT_EVIDENCE_MAX);
}

// REQ: OA-TRK-431
#[test]
fn the_registration_bias_is_taken_off_the_plot_before_the_search() {
    let mut f = fusion();
    let s = SITE;
    let p = plot_at(56_000.0, 100.0);
    let bias = Bias {
        range_m: 6_000.0,
        az_deg: 10.0,
        var_range_m2: 0.0,
        var_az_deg2: 0.0,
    };
    let tracks = [track_at(KEY + 1, 50_000.0, 90.0)];
    let found = nearest_track(&mut f, &tracks, &[], 0, &p, (&bias, &s), &mut 0);
    assert_eq!(found, Some(KEY + 1));
    // The azimuth wraps: 5 degrees with a bias of 10 is 355, near a track at 355.
    let q = plot_at(50_000.0, 5.0);
    let bias = Bias {
        range_m: 0.0,
        az_deg: 10.0,
        ..bias
    };
    let tracks = [track_at(KEY + 2, 50_000.0, 355.0)];
    assert_eq!(
        nearest_track(&mut f, &tracks, &[], 0, &q, (&bias, &s), &mut 0),
        Some(KEY + 2)
    );
}

// REQ: OA-TRK-431
#[test]
fn a_plot_with_no_live_track_at_all_is_counted_apart_from_one_with_no_track_near() {
    let p = plot_at(50_000.0, 90.0);
    let s = SITE;
    let none = [track_at(KEY + 4, 80_000.0, 90.0)];
    // The tracker has no track: the plot is one the first track is made of.
    let mut f = fusion();
    assert_eq!(
        nearest_track(&mut f, &none, &[], 0, &p, (&NO_BIAS, &s), &mut 0),
        None
    );
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_ignored_no_track_yet, st.reject_ignored_no_track),
        (1, 0)
    );
    // A live track, none within the window.
    let mut f = fed_fusion(&mut output_new(1 << 12));
    assert_eq!(
        nearest_track(&mut f, &none, &[], 0, &p, (&NO_BIAS, &s), &mut 0),
        None
    );
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_ignored_no_track_yet, st.reject_ignored_no_track),
        (0, 1)
    );
}

// REQ: OA-TRK-479
#[test]
fn a_plot_with_no_height_of_its_own_is_counted_and_not_noted() {
    let mut f = fusion();
    let mut p = plot_at(50_000.0, 90.0);
    p.alt_ft = NONE_ALT;
    note_plot_residual(&mut f, KEY, 0, &fix(421_500_000, -879_000_000), &p);
    assert!(f.split.as_ref().unwrap().table.get(&KEY).is_none());
    assert_eq!(fusion_split_stats(&f).no_height, 1);
    // With a height it is noted, and the count stays.
    p.alt_ft = 20_000;
    note_plot_residual(&mut f, KEY, 0, &fix(421_500_000, -879_000_000), &p);
    assert!(f.split.as_ref().unwrap().table.get(&KEY).is_some());
    assert_eq!(fusion_split_stats(&f).no_height, 1);
}

// REQ: OA-TRK-479
#[test]
fn the_floor_of_a_plot_is_taken_at_its_height_above_the_antenna() {
    let mut f = fusion();
    let p = plot_at(50_000.0, 90.0);
    note_plot_residual(&mut f, KEY, 0, &fix(421_500_000, -879_000_000), &p);
    let got = f
        .split
        .as_ref()
        .unwrap()
        .table
        .get(&KEY)
        .unwrap()
        .newest_floor(0)
        .unwrap();
    // 20,000 ft less the antenna's 207 m.
    let want = floor_cov(50_000.0, 90.0, 20_000.0 * FT_M - 207.0).map(|v| v as f32);
    assert_eq!(got, want);
    assert!(want[0] > bias_cov(50_000.0, 90.0)[0] as f32 + 100.0);
}

/// Eight tracks of 16 rounds of both radars on one path: the pair's calibration comes into use.
fn teach(f: &mut Fusion) {
    let p = plot_at(50_000.0, 90.0);
    for k in 0..8u32 {
        for i in 0..16i64 {
            for radar in [0usize, 1] {
                let mut m = fix(
                    421_500_000 + 20_000 * k as i32,
                    -879_000_000 + 15_000 * i as i32,
                );
                m.toa_ns = i * SCAN + radar as i64 * 1_000_000_000;
                note_plot_residual(f, KEY + k, radar, &m, &p);
            }
        }
    }
}

// REQ: OA-TRK-481
#[test]
fn calibrations_put_in_place_are_the_ones_the_detector_holds() {
    let mut taught = fusion();
    teach(&mut taught);
    let mut f = fusion();
    fusion_set_split_cals(&mut f, fusion_split_cals(&taught));
    let cal = fusion_split_cal(&f, 0, 1).unwrap();
    assert!(cal.in_use());
    assert_eq!(Some(cal), fusion_split_cal(&taught, 0, 1));
    assert_eq!(fusion_split_stats(&f).cal, fusion_split_stats(&taught).cal);
}

// REQ: OA-TRK-478
#[test]
fn the_calibrations_are_learned_in_the_fusion_and_start_again_with_the_table() {
    let mut f = fusion();
    assert!(fusion_split_cal(&f, 0, 1).is_none());
    let bytes = (fusion_split_bytes(&f), fusion_network_owned_bytes(&f));
    teach(&mut f);
    let cal = fusion_split_cal(&f, 1, 0).unwrap();
    assert!(cal.in_use());
    assert_eq!((cal.tracks(), cal.samples()), (8, 8));
    let c = fusion_split_stats(&f).cal;
    assert_eq!((c.samples, c.gated, c.pairs, c.pairs_in_use), (8, 0, 1, 1));
    // They live in the fusion's own struct: no buffer grew.
    assert_eq!(
        (fusion_split_bytes(&f), fusion_network_owned_bytes(&f)),
        bytes
    );
    // Switching the detector, on or off, starts them again; off, none is read.
    fusion_set_radar_split(&mut f, true, false);
    assert!(fusion_split_cal(&f, 0, 1).is_none());
    assert_eq!(fusion_split_stats(&f).cal, CalCounts::default());
    teach(&mut f);
    assert!(fusion_split_cal(&f, 0, 1).is_some());
    fusion_set_radar_split(&mut f, false, false);
    assert!(fusion_split_cal(&f, 0, 1).is_none());
}

// REQ: OA-TRK-431
#[test]
fn a_rejected_plot_of_a_radar_whose_period_is_under_a_millisecond_is_unusable_evidence() {
    let mut f = fed_fusion(&mut output_new(1 << 12));
    f.sites[1].period_ns = 500_000;
    reject_far(&mut f, 8, -2500.0);
    let st = fusion_split_stats(&f);
    assert_eq!(
        (st.reject_ignored_unusable, st.reject_used_unassigned),
        (1, 0)
    );
    assert_eq!(run_of(&f, 1), 0);
}

// REQ: OA-TRK-431
#[test]
fn the_nearest_track_for_evidence_skips_a_track_with_no_key_or_a_geometry_that_is_not_finite() {
    let mut f = fed_fusion(&mut output_new(1 << 12));
    let p = plot_off(&f, 1, 8 * SCAN + 1_000_000_000, 0.0, -2500.0);
    let site = f.sites[1];
    let at = |key: u32, rho: f64, az: f64, ground: f64| TrackAt {
        key,
        rho,
        az,
        ground,
        sigma: 10.0,
    };
    let (rho, az, ground) = (p.range_m, p.az_deg, p.range_m);
    let bad = [
        at(NO_ADDR, rho, az, ground),
        at(KEY_RADAR_BASE + 1, f64::NAN, az, ground),
        at(KEY_RADAR_BASE + 2, rho, f64::NAN, ground),
        at(KEY_RADAR_BASE + 3, rho, az, f64::NAN),
    ];
    let mut searched = 0;
    let found = nearest_track(&mut f, &bad, &[], 0, &p, (&NO_BIAS, &site), &mut searched);
    assert_eq!(found, None);
    let good = [
        bad[0],
        bad[1],
        bad[2],
        bad[3],
        at(KEY_RADAR_BASE + 4, rho, az, ground),
    ];
    let found = nearest_track(&mut f, &good, &[], 0, &p, (&NO_BIAS, &site), &mut searched);
    assert_eq!(found, Some(KEY_RADAR_BASE + 4));
}
