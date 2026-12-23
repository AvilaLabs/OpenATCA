//! The refusals that keep a track on its own aircraft (OA-TRK-437, OA-TRK-439, OA-TRK-440): the
//! speed reach, the coast gate and code allowance, and the ADS-B-silent address track. Exact
//! boundaries from hand-worked cases, then whole scenarios through the fusion. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar::NONE_CODE;
use crate::types::{
    output_len, to_e7, DEFAULT_CONFIG, M_HAS_VEL, NO_IDENT, O_IDENTITY_UNCONFIRMED,
};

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
const KEY: u32 = 0xA0_0001;
const SCAN: i64 = 12_000_000_000;
const S: i64 = 1_000_000_000;

fn fusion() -> Fusion {
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 18,
            init_m: 1,
            ..DEFAULT_CONFIG
        },
        &[SITE],
    );
    let mut c = fusion_config(tc);
    c.registration = false;
    c.log_assign = true;
    fusion_new(&c, &[SITE]).unwrap()
}

/// A measurement `x` m east and `y` m north of the site's plane origin.
fn at(x: f64, y: f64, t_ns: i64, addr: u32, ident: u16) -> Measurement {
    let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
    let (la, lo) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
    Measurement {
        toa_ns: t_ns,
        pos_cov_m2: [10_000.0, 0.0, 10_000.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: to_e7(la).unwrap(),
        lon_e7: to_e7(lo).unwrap(),
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 1,
        ident,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// As [`at`], moving east at `ve` m/s.
fn moving(x: f64, y: f64, t_ns: i64, addr: u32, ident: u16, ve: f32) -> Measurement {
    Measurement {
        vel_east_mps: ve,
        ..at(x, y, t_ns, addr, ident)
    }
}

fn plot_at(x: f64, y: f64, t_ns: i64, code: u16) -> RadarPlot {
    let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
    let (la, lo) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
    let (rho, az) = polar_of(&radar_geom(&SITE), la, lo, 20_000.0 * FT_M);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho,
        az_deg: az,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: NO_ADDR,
        mode_a: code,
        primary_only: false,
    }
}

fn pc(miss_m: f64) -> PairCost {
    PairCost {
        dh: 0.0,
        dh_gate: 0.0,
        dv: 0.0,
        dv_gate: 0.0,
        miss_m,
    }
}

/// A fusion with one address track last updated at `t0` at (20 km, 0) with `ident`, and an ADS-B
/// bookkeeping record for it.
fn with_track(t0: i64, ident: u16) -> Fusion {
    let mut f = fusion();
    let m = at(20_000.0, 0.0, t0, KEY, ident);
    let mut out = output_new(64);
    tracker_update(&mut f.tracker, &m, &mut out);
    note_adsb(&mut f, &m);
    f
}

/// The refusal of `plot` (a plot `miss_m` from where the track was predicted to be, `east` m east
/// of the track's last position) at `dt_ns` after the track's last update.
fn refused(f: &mut Fusion, east: f64, dt_ns: i64, code: u16, miss_m: f64, period: i64) -> bool {
    let t = 100 * S + dt_ns;
    let m = at(20_000.0 + east, 0.0, t, KEY, NO_IDENT);
    let mut p = plot_at(20_000.0 + east, 0.0, t, code);
    p.alt_ft = 20_000;
    refuse_gated_pair(f, KEY, &p, &m, &pc(miss_m), (100 * S, period, 0.0))
}

// REQ: OA-TRK-437
#[test]
fn a_plot_beyond_the_reach_since_the_last_update_is_refused_and_one_inside_it_is_not() {
    // Plot sigma 100 m, 5 s after the last update: reach is 514.444 x 5 + 3 x 100 = 2,872.2 m.
    let mut f = with_track(100 * S, NO_IDENT);
    assert!(!refused(&mut f, 2_860.0, 5 * S, NONE_CODE, 0.0, 0));
    assert_eq!(f.stats.pairs_refused_speed, 0);
    assert!(refused(&mut f, 2_885.0, 5 * S, NONE_CODE, 0.0, 0));
    assert_eq!(f.stats.pairs_refused_speed, 1);
    // The same distance west of the track: the reach is a circle.
    assert!(refused(&mut f, -2_885.0, 5 * S, NONE_CODE, 0.0, 0));
    assert!(!refused(&mut f, -2_860.0, 5 * S, NONE_CODE, 0.0, 0));
    // At the same time the reach grows with the time since the last update, 514.444 m a second.
    assert!(!refused(&mut f, 5_400.0, 10 * S, NONE_CODE, 0.0, 0));
    assert!(refused(&mut f, 5_480.0, 10 * S, NONE_CODE, 0.0, 0));
    // No time since the last update leaves the plot's own three sigma, 300 m.
    assert!(!refused(&mut f, 290.0, 0, NONE_CODE, 0.0, 0));
    assert!(refused(&mut f, 310.0, 0, NONE_CODE, 0.0, 0));
    // A track with no such key refuses nothing.
    let mut g = fusion();
    assert!(!refused(&mut g, 50_000.0, S, NONE_CODE, 0.0, 0));
}

// REQ: OA-TRK-439
#[test]
fn the_coarse_window_stops_growing_at_the_speed_bound_over_one_scan() {
    let f = fusion();
    let cap = coast_sigma_cap_m(&f, 0);
    let want = f.cfg.tracker.max_speed_mps * 12.0 / 8.0;
    assert!((cap - want).abs() < 1e-9, "{cap} vs {want}");
    assert!((cap - 771.67).abs() < 0.01, "{cap}");
    // The window it allows is the standard one plus one scan's flight at the bound: 9.2 km.
    assert!((COARSE_M + 8.0 * cap - 9_173.3).abs() < 0.1);
    // A radar that is not in the list is not capped.
    assert!(coast_sigma_cap_m(&f, 5).is_infinite());
}

// REQ: OA-TRK-439
#[test]
fn a_track_that_missed_three_scans_takes_a_plot_inside_the_tight_gate_or_on_its_code() {
    let mut f = with_track(100 * S, 0o4321);
    let coast = COAST_SCANS * SCAN;
    // Exactly three 12 s scans: 3 x hypot(500, 15 x 36) = 2,207.7 m.
    assert!(!refused(&mut f, 10.0, coast, NONE_CODE, 2_207.5, SCAN));
    assert!(refused(&mut f, 10.0, coast, NONE_CODE, 2_208.0, SCAN));
    assert_eq!(f.stats.pairs_refused_coast, 1);
    // One nanosecond short of three scans the tight gate does not apply.
    assert!(!refused(&mut f, 10.0, coast - 1, NONE_CODE, 3_000.0, SCAN));
    // The track's own discrete code allows the plot; another code, a shared code and no code do not.
    assert!(!refused(&mut f, 10.0, coast, 0o4321, 3_000.0, SCAN));
    assert!(refused(&mut f, 10.0, coast, 0o4322, 3_000.0, SCAN));
    assert!(refused(&mut f, 10.0, coast, 0o1200, 3_000.0, SCAN));
    assert!(refused(&mut f, 10.0, coast, NONE_CODE, 3_000.0, SCAN));
    // A track whose own code is shared is matched by nothing.
    let mut g = with_track(100 * S, 0o1200);
    assert!(refused(&mut g, 10.0, coast, 0o1200, 3_000.0, SCAN));
    // A track whose own deviation is 772 m (the cap) has a gate of three of them, 2,316 m.
    let wide = |f: &mut Fusion, miss: f64| {
        let m = at(20_010.0, 0.0, 100 * S + coast, KEY, NO_IDENT);
        let p = plot_at(20_010.0, 0.0, 100 * S + coast, NONE_CODE);
        refuse_gated_pair(f, KEY, &p, &m, &pc(miss), (100 * S, SCAN, 772.0))
    };
    assert!(!wide(&mut f, 2_316.0));
    assert!(wide(&mut f, 2_317.0));
    // No scan period, no coast rule.
    assert!(!refused(&mut f, 10.0, coast, NONE_CODE, 3_000.0, 0));
}

// Derivation: a radar-keyed track has no ADS-B record, so the silent-track rule leaves the plots of another
// code to the coast rule: after three scans it takes a plot past the tight gate (2,207.7 m for a 12 s
// scan) only on its own discrete code, and a plot of another code, a shared code or no code inside the
// gate is not refused.
// REQ: OA-TRK-439
#[test]
fn a_radar_keyed_track_that_missed_three_scans_takes_a_plot_past_the_tight_gate_only_on_its_own_code(
) {
    let t0 = 100 * S;
    let coast = COAST_SCANS * SCAN;
    let key = KEY_RADAR_BASE + 3;
    let mut h = fusion();
    let mut out = output_new(64);
    tracker_update(
        &mut h.tracker,
        &at(20_000.0, 0.0, t0, key, 0o4321),
        &mut out,
    );
    let offer = |h: &mut Fusion, code: u16, miss: f64| {
        let m = at(20_010.0, 0.0, t0 + coast, key, NO_IDENT);
        let p = plot_at(20_010.0, 0.0, t0 + coast, code);
        refuse_gated_pair(h, key, &p, &m, &pc(miss), (t0, SCAN, 0.0))
    };
    assert!(!offer(&mut h, 0o4321, 3_000.0));
    assert_eq!(h.stats.pairs_refused_coast, 0);
    for (n, code) in [0o4322, 0o1200, NONE_CODE].into_iter().enumerate() {
        assert!(offer(&mut h, code, 3_000.0), "{code:o}");
        assert_eq!(h.stats.pairs_refused_coast, n as u64 + 1, "{code:o}");
    }
    assert_eq!(h.stats.pairs_refused_code, 0);
    // Inside the tight gate the code does not matter; one half metre past it another code is refused.
    assert!(!offer(&mut h, 0o4322, 2_207.5));
    assert!(offer(&mut h, 0o4322, 2_208.0));
    assert_eq!(h.stats.pairs_refused_coast, 4);
}

// REQ: OA-TRK-440
#[test]
fn an_address_track_silent_for_fifteen_seconds_ends_on_the_second_off_path_plot_of_another_code() {
    let t0 = 100 * S;
    let silent = 15 * S;
    // Not yet silent one nanosecond short: nothing is refused for the code.
    let mut f = with_track(t0, 0o4321);
    assert!(!refused(&mut f, 10.0, silent - 1, 0o1234, 1_001.0, SCAN));
    assert_eq!(f.stats.pairs_refused_code, 0);
    // Silent: the first plot of another code more than 1 km off is refused and counted; the
    // track stays.
    assert!(!refused(&mut f, 10.0, silent, 0o1234, 1_000.0, SCAN));
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert_eq!(f.stats.pairs_refused_code, 1);
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 1);
    assert!(tracker_has_key(&f.tracker, KEY));
    // A plot on its own code resets the run, so one more is again the first.
    assert!(!refused(&mut f, 10.0, silent, 0o4321, 3_000.0, SCAN));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 0);
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert!(tracker_has_key(&f.tracker, KEY));
    // The second in a row ends the track, and the code on it was never overwritten.
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert_eq!(f.stats.pairs_refused_code, 3);
    assert!(!tracker_has_key(&f.tracker, KEY));
    // A plot with no code, a shared code, or a track with no discrete code is not a mismatch.
    for (own, code) in [
        (0o4321, NONE_CODE),
        (0o4321, 0o1200),
        (0o1200, 0o1234),
        (NO_IDENT, 0o1234),
    ] {
        let mut g = with_track(t0, own);
        assert!(!refused(&mut g, 10.0, silent, code, 5_000.0, SCAN));
        assert_eq!(g.stats.pairs_refused_code, 0, "{own:o} {code:o}");
    }
    // A track with no ADS-B record (a radar-keyed one) is not an address track.
    let mut h = fusion();
    let mut out = output_new(64);
    let key = KEY_RADAR_BASE + 3;
    tracker_update(
        &mut h.tracker,
        &at(20_000.0, 0.0, t0, key, 0o4321),
        &mut out,
    );
    let m = at(20_010.0, 0.0, t0 + silent, key, NO_IDENT);
    let p = plot_at(20_010.0, 0.0, t0 + silent, 0o1234);
    assert!(!refuse_gated_pair(
        &mut h,
        key,
        &p,
        &m,
        &pc(5_000.0),
        (t0, SCAN, 0.0)
    ));
}

/// Offers `plots` (time-ordered) to the fusion with `adsb` and returns the rows.
fn run_scene(f: &mut Fusion, plots: &[RadarPlot], adsb: &[Measurement]) -> TrackOutput {
    let mut out = output_new(1 << 18);
    let end = plots
        .iter()
        .map(|p| p.time_ns)
        .chain(adsb.iter().map(|m| m.toa_ns))
        .max()
        .unwrap_or(0);
    let (mut pi, mut ai) = (0, 0);
    let mut clock = 0;
    while pi < plots.len() || ai < adsb.len() {
        // The clock ticks every second, as a replay's does: the silent mark is read at each tick.
        let next = plots
            .get(pi)
            .map_or(i64::MAX, |p| p.time_ns)
            .min(adsb.get(ai).map_or(i64::MAX, |m| m.toa_ns));
        while clock + S < next {
            clock += S;
            fusion_advance(f, clock, &mut out);
        }
        let tp = plots.get(pi).map_or(i64::MAX, |p| p.time_ns);
        let ta = adsb.get(ai).map_or(i64::MAX, |m| m.toa_ns);
        if tp <= ta {
            fusion_plots(f, 0, &plots[pi..=pi]);
            pi += 1;
            fusion_advance(f, tp, &mut out);
        } else {
            fusion_adsb(f, &adsb[ai]);
            ai += 1;
            fusion_advance(f, ta, &mut out);
        }
    }
    fusion_finish(f, end, &mut out);
    out
}

fn keys_of(out: &TrackOutput) -> std::collections::BTreeSet<u32> {
    out.addr.iter().copied().collect()
}

// REQ: OA-TRK-437
#[test]
fn a_real_fast_aircraft_is_never_refused_for_its_speed() {
    // 340 m/s (661 kt), the fastest a radar track starts at (360 m/s): 4.08 km a scan against a
    // reach of 6.17 km + 3 sigma.
    let mut f = fusion();
    let plots: Vec<RadarPlot> = (0..16)
        .map(|k| {
            plot_at(
                -60_000.0 + 340.0 * (k * 12) as f64,
                30_000.0,
                k * SCAN,
                0o2200,
            )
        })
        .collect();
    let out = run_scene(&mut f, &plots, &[]);
    assert_eq!(f.stats.pairs_refused_speed, 0);
    let keys = keys_of(&out);
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(f.stats.applied_assoc >= 10, "{:?}", f.stats);
    // An address track at 480 m/s (933 kt, under the 1,000 kt bound), with ADS-B and a plot a scan:
    // 5.76 km a scan against a reach of 6.47 km.
    let mut g = fusion();
    let adsb: Vec<Measurement> = (0..=150)
        .map(|t| {
            moving(
                -60_000.0 + 480.0 * t as f64,
                30_000.0,
                t * S,
                KEY,
                0o2200,
                480.0,
            )
        })
        .collect();
    let plots: Vec<RadarPlot> = (0..=12)
        .map(|k| {
            plot_at(
                -60_000.0 + 480.0 * (k * 12) as f64,
                30_000.0,
                k * SCAN,
                0o2200,
            )
        })
        .collect();
    let out = run_scene(&mut g, &plots, &adsb);
    assert_eq!(g.stats.pairs_refused_speed, 0);
    assert_eq!(keys_of(&out).len(), 1, "{:?}", keys_of(&out));
}

// REQ: OA-TRK-439
#[test]
fn a_track_that_misses_three_scans_and_resumes_on_its_path_is_the_same_track() {
    let mut f = fusion();
    let mut plots: Vec<RadarPlot> = Vec::new();
    let pos = |k: i64| (-30_000.0 + 200.0 * (k * 12) as f64, 20_000.0);
    for k in (0..8).chain(12..22) {
        let (x, y) = pos(k);
        plots.push(plot_at(x, y, k * SCAN, 0o2200));
    }
    let out = run_scene(&mut f, &plots, &[]);
    let keys = keys_of(&out);
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(f.stats.applied_assoc >= 15, "{:?}", f.stats);
}

/// The unconfirmed rows of the track `key`: (first time, count) of rows with the flag.
fn unconfirmed(out: &TrackOutput, key: u32) -> (Option<i64>, usize) {
    let mut first = None;
    let mut n = 0;
    for i in 0..output_len(out) {
        if out.addr[i] == key && out.flags[i] & O_IDENTITY_UNCONFIRMED != 0 {
            first = first.or(Some(out.t_ns[i]));
            n += 1;
        }
    }
    (first, n)
}

// REQ: OA-TRK-440
#[test]
fn an_address_track_is_unconfirmed_from_fifteen_seconds_without_ads_b_and_confirmed_again_by_a_report(
) {
    let mut f = fusion();
    // ADS-B every second to t = 40 s, silent to 80 s, then a report at 80 s and 81 s.
    let adsb: Vec<Measurement> = (0..=40)
        .chain(80..=81)
        .map(|t| moving(20_000.0 + 100.0 * t as f64, 0.0, t * S, KEY, 0o4321, 100.0))
        .collect();
    let plots: Vec<RadarPlot> = (0..=6)
        .map(|k| plot_at(20_000.0 + 100.0 * (k * 12) as f64, 0.0, k * SCAN, 0o4321))
        .collect();
    let out = run_scene(&mut f, &plots, &adsb);
    let (first, n) = unconfirmed(&out, KEY);
    let first = first.expect("the silent track is flagged");
    assert!(
        (55 * S..=56 * S + 1).contains(&first),
        "first flagged row at {first}"
    );
    assert!(n > 15, "{n}");
    // No row before the silence carries it, and the report at 80 s clears it.
    for i in 0..output_len(&out) {
        if out.addr[i] == KEY && (out.t_ns[i] < 55 * S || out.t_ns[i] > 81 * S) {
            assert_eq!(
                out.flags[i] & O_IDENTITY_UNCONFIRMED,
                0,
                "row at {}",
                out.t_ns[i]
            );
        }
    }
}

// REQ: OA-TRK-440
#[test]
fn a_landing_aircrafts_address_track_does_not_take_the_next_aircrafts_plots_or_code() {
    let mut f = fusion();
    // A: ADS-B and plots with code 4321 to 36 s, standing at (20 km, 0) from 24 s (landed). B:
    // code 1234, arrives at 48 s 1.5 km from A's track and goes on at 70 m/s.
    let adsb: Vec<Measurement> = (0..=36)
        .map(|t| at(20_000.0, 0.0, t * S, KEY, 0o4321))
        .collect();
    let mut plots: Vec<RadarPlot> = (0..=3)
        .map(|k| plot_at(20_000.0, 0.0, k * SCAN, 0o4321))
        .collect();
    for k in 4..14 {
        plots.push(plot_at(
            21_500.0 + 70.0 * ((k - 4) * 12) as f64,
            0.0,
            k * SCAN,
            0o1234,
        ));
    }
    let out = run_scene(&mut f, &plots, &adsb);
    // The address track never carries B's code.
    for i in 0..output_len(&out) {
        if out.addr[i] == KEY {
            assert!(
                out.ident[i] == 0o4321 || out.ident[i] == NO_IDENT,
                "code {:o} at {}",
                out.ident[i],
                out.t_ns[i]
            );
        }
    }
    // B has a radar-keyed track of its own with its code.
    let b_rows = (0..output_len(&out))
        .filter(|&i| out.addr[i] >= KEY_RADAR_BASE && out.ident[i] == 0o1234)
        .count();
    assert!(b_rows > 10, "{b_rows} rows of B's own track; {:?}", f.stats);
}

// REQ: OA-TRK-440
#[test]
fn a_code_change_on_a_continuous_position_is_taken_by_the_address_track() {
    let mut f = fusion();
    // The aircraft changes squawk 4321 to 1234 at 48 s with no change of path, ADS-B silent from 36 s.
    let adsb: Vec<Measurement> = (0..=36)
        .map(|t| moving(20_000.0 + 100.0 * t as f64, 0.0, t * S, KEY, 0o4321, 100.0))
        .collect();
    let plots: Vec<RadarPlot> = (0..=8)
        .map(|k| {
            plot_at(
                20_000.0 + 100.0 * (k * 12) as f64,
                0.0,
                k * SCAN,
                if k < 4 { 0o4321 } else { 0o1234 },
            )
        })
        .collect();
    let out = run_scene(&mut f, &plots, &adsb);
    assert_eq!(f.stats.pairs_refused_code, 0, "{:?}", f.stats);
    let keys = keys_of(&out);
    assert_eq!(keys.len(), 1, "{keys:?}");
    let last = (0..output_len(&out))
        .rfind(|&i| out.addr[i] == KEY)
        .unwrap();
    assert_eq!(out.ident[last], 0o1234);
}

// REQ: OA-TRK-439
#[test]
fn a_radar_with_no_period_is_not_capped_and_one_with_a_period_is() {
    let mut f = fusion();
    assert!(coast_sigma_cap_m(&f, 0).is_finite());
    f.sites[0].period_ns = 0;
    assert!(coast_sigma_cap_m(&f, 0).is_infinite());
    f.sites[0].period_ns = 1;
    assert!(coast_sigma_cap_m(&f, 0).is_finite());
}

// REQ: OA-TRK-439
#[test]
fn a_track_coasting_for_fifty_minutes_has_its_coarse_sigma_stopped_at_the_cap() {
    let f = with_track(100 * S, NO_IDENT);
    let cap = coast_sigma_cap_m(&f, 0);
    let mut v = Vec::with_capacity(8);
    tracks_at_within(&f, 0, 100 * S, 1.0e6, &mut v);
    let own = v[0].sigma;
    assert!(own < cap, "{own} vs {cap}");
    // Fifty minutes on, the forecast covariance is wider than the cap and the window takes the cap.
    tracks_at_within(&f, 0, 3_000 * S, 1.0e9, &mut v);
    assert_eq!(v.len(), 1);
    assert!((v[0].sigma - cap).abs() < 1e-9, "{} vs {cap}", v[0].sigma);
}

// REQ: OA-TRK-437
#[test]
fn a_plot_exactly_on_the_last_position_with_no_uncertainty_is_not_refused() {
    let mut f = with_track(100 * S, NO_IDENT);
    let mut m = at(20_000.0, 0.0, 100 * S, KEY, NO_IDENT);
    m.pos_cov_m2 = [0.0, 0.0, 0.0];
    let p = plot_at(20_000.0, 0.0, 100 * S, NONE_CODE);
    assert!(!refuse_gated_pair(
        &mut f,
        KEY,
        &p,
        &m,
        &pc(0.0),
        (100 * S, 0, 0.0)
    ));
    assert_eq!(f.stats.pairs_refused_speed, 0);
}

// REQ: OA-TRK-440
#[test]
fn only_a_key_below_the_radar_base_with_an_ads_b_report_is_an_address_track() {
    let t0 = 100 * S;
    let silent = 15 * S;
    // The first radar key, with an ADS-B record, is not an address track.
    let key = KEY_RADAR_BASE;
    let mut f = fusion();
    let mut out = output_new(64);
    tracker_update(
        &mut f.tracker,
        &at(20_000.0, 0.0, t0, key, 0o4321),
        &mut out,
    );
    f.keyinfo.insert(
        key,
        KeyInfo {
            last_adsb_ns: t0,
            adsb_n: 1,
            direct_n: 0,
            high_integrity: false,
            code_mismatch: 0,
        },
    );
    let m = at(20_010.0, 0.0, t0 + silent, key, NO_IDENT);
    let p = plot_at(20_010.0, 0.0, t0 + silent, 0o1234);
    assert!(!refuse_gated_pair(
        &mut f,
        key,
        &p,
        &m,
        &pc(5_000.0),
        (t0, SCAN, 0.0)
    ));
    assert_eq!(f.stats.pairs_refused_code, 0);
    // An address key whose record has no ADS-B report in it is not silent, it never spoke.
    let mut g = with_track(t0, 0o4321);
    g.keyinfo.insert(
        KEY,
        KeyInfo {
            last_adsb_ns: 0,
            adsb_n: 0,
            direct_n: 0,
            high_integrity: false,
            code_mismatch: 0,
        },
    );
    assert!(!refused(&mut g, 10.0, silent, 0o1234, 5_000.0, SCAN));
    assert_eq!(g.stats.pairs_refused_code, 0);
}

// REQ: OA-TRK-440
#[test]
fn the_run_of_mismatches_is_consecutive_a_plot_that_is_not_one_ends_it() {
    let mut f = with_track(100 * S, 0o4321);
    let silent = 15 * S;
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 1);
    // Another code but on the path (within 1 km), or no code at all: taken, and the run is over.
    assert!(!refused(&mut f, 10.0, silent, 0o1234, 500.0, SCAN));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 0);
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert!(!refused(&mut f, 10.0, silent, NONE_CODE, 500.0, SCAN));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 0);
    // So a mismatch after those is the first again and the track stays.
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert!(tracker_has_key(&f.tracker, KEY));
}

// REQ: OA-TRK-440
#[test]
fn an_ads_b_report_ends_the_run_of_mismatches_and_an_ended_key_starts_clean() {
    let silent = 15 * S;
    let mut f = with_track(100 * S, 0o4321);
    assert!(refused(&mut f, 10.0, silent, 0o1234, 1_001.0, SCAN));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 1);
    // ADS-B comes back: the run is over, and one mismatch after it does not end the track.
    note_adsb(&mut f, &at(20_000.0, 0.0, 100 * S + silent, KEY, 0o4321));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 0);
    let later = 100 * S + 2 * silent;
    let g = |f: &mut Fusion, t: i64| {
        let m = at(20_010.0, 0.0, t, KEY, NO_IDENT);
        let p = plot_at(20_010.0, 0.0, t, 0o1234);
        refuse_gated_pair(f, KEY, &p, &m, &pc(1_001.0), (100 * S + silent, SCAN, 0.0))
    };
    assert!(g(&mut f, later));
    assert!(tracker_has_key(&f.tracker, KEY));
    // The second in a row ends the track and leaves the count at zero, so a key that comes back
    // with ADS-B starts clean.
    assert!(g(&mut f, later));
    assert!(!tracker_has_key(&f.tracker, KEY));
    assert_eq!(f.keyinfo.get(&KEY).unwrap().code_mismatch, 0);
}

// REQ: OA-TRK-440
#[test]
fn the_residual_that_ends_a_track_is_a_kilometre_or_three_of_its_own_sigma() {
    let silent = 15 * S;
    let off = |sigma: f64, miss: f64| {
        let mut f = with_track(100 * S, 0o4321);
        let t = 100 * S + silent;
        let m = at(20_010.0, 0.0, t, KEY, NO_IDENT);
        let p = plot_at(20_010.0, 0.0, t, 0o1234);
        refuse_gated_pair(&mut f, KEY, &p, &m, &pc(miss), (100 * S, SCAN, sigma))
    };
    assert!(!off(0.0, 1_000.0));
    assert!(off(0.0, 1_000.5));
    // A track of 600 m standard deviation: 3 sigma is 1,800 m.
    assert!(!off(600.0, 1_800.0));
    assert!(off(600.0, 1_800.5));
    // A small sigma leaves the kilometre.
    assert!(!off(100.0, 1_000.0));
}

// REQ: OA-TRK-437
#[test]
fn a_plot_before_the_last_update_has_the_reach_of_the_time_between() {
    // 5 s before the last update: reach 514.444 x 5 + 3 x 100 = 2,872.2 m, not the 300 m of no time.
    let mut f = with_track(100 * S, NO_IDENT);
    assert!(!refused(&mut f, 2_860.0, -5 * S, NONE_CODE, 0.0, 0));
    assert!(refused(&mut f, 2_885.0, -5 * S, NONE_CODE, 0.0, 0));
}

// REQ: OA-TRK-437
#[test]
fn the_reach_is_the_larger_of_the_two_axes_standard_deviations_three_times() {
    let reach = |cov: [f32; 3], east: f64| {
        let mut f = with_track(100 * S, NO_IDENT);
        let t = 100 * S;
        let mut m = at(20_000.0 + east, 0.0, t, KEY, NO_IDENT);
        m.pos_cov_m2 = cov;
        let p = plot_at(20_000.0 + east, 0.0, t, NONE_CODE);
        refuse_gated_pair(&mut f, KEY, &p, &m, &pc(0.0), (t, 0, 0.0))
    };
    // East 50 m, north 200 m: 3 x 200 = 600 m; and the other way round.
    for cov in [[2_500.0, 0.0, 40_000.0], [40_000.0, 0.0, 2_500.0]] {
        assert!(!reach(cov, 590.0), "{cov:?}");
        assert!(reach(cov, 610.0), "{cov:?}");
    }
}

// REQ: OA-TRK-439
#[test]
fn the_coast_gate_is_three_sigma_of_the_larger_of_the_speed_term_and_the_tracks_own() {
    let g = |dt: f64, sigma: f64| coast_gate_m(dt, sigma);
    assert!((g(36.0, 0.0) - 2_207.8).abs() < 0.05, "{}", g(36.0, 0.0));
    assert!((g(60.0, 0.0) - 3_088.7).abs() < 0.05, "{}", g(60.0, 0.0));
    assert!((g(0.0, 0.0) - 1_500.0).abs() < 1e-9);
    // The track's own sigma wins when it is larger than hypot(500, 15 dt).
    assert!((g(36.0, 1_000.0) - 3_000.0).abs() < 1e-9);
    assert!((g(36.0, 700.0) - 2_207.8).abs() < 0.05);
}

// REQ: OA-TRK-439
#[test]
fn a_track_wider_than_the_cap_keeps_its_own_sigma_and_no_more() {
    let mut f = fusion();
    let mut out = output_new(64);
    let mut m = at(20_000.0, 0.0, 100 * S, KEY, NO_IDENT);
    m.pos_cov_m2 = [2.5e6, 0.0, 2.5e6];
    tracker_update(&mut f.tracker, &m, &mut out);
    let cap = coast_sigma_cap_m(&f, 0);
    let mut v = Vec::with_capacity(4);
    tracks_at_within(&f, 0, 100 * S, 1.0e9, &mut v);
    let own = v[0].sigma;
    assert!((own - 1_581.1).abs() < 1.0 && own > cap, "{own} vs {cap}");
    // Coasting for 50 minutes, the window takes the cap or the track's own sigma, whichever is
    // larger: here its own.
    tracks_at_within(&f, 0, 3_000 * S, 1.0e9, &mut v);
    assert!((v[0].sigma - own).abs() < 1e-6, "{} vs {own}", v[0].sigma);
}
// REQ: OA-TRK-440
#[test]
fn the_silent_mark_is_set_at_exactly_fifteen_seconds_and_not_a_nanosecond_before() {
    let t0 = 100 * S;
    let flagged = |f: &mut Fusion, now: i64| {
        let mut out = output_new(64);
        tracker_advance(&mut f.tracker, now, &mut out);
        (0..output_len(&out))
            .any(|i| out.addr[i] == KEY && out.flags[i] & O_IDENTITY_UNCONFIRMED != 0)
    };
    let mut f = with_track(t0, 0o4321);
    mark_adsb_silent(&mut f, t0 + ADSB_SILENT_NS - 1);
    assert!(!flagged(&mut f, t0 + ADSB_SILENT_NS));
    mark_adsb_silent(&mut f, t0 + ADSB_SILENT_NS);
    assert!(flagged(&mut f, t0 + ADSB_SILENT_NS + S));
    // A key that has had no ADS-B report at all is not silent, it never spoke.
    let mut g = with_track(t0, 0o4321);
    g.keyinfo.insert(
        KEY,
        KeyInfo {
            last_adsb_ns: 0,
            adsb_n: 0,
            direct_n: 0,
            high_integrity: false,
            code_mismatch: 0,
        },
    );
    mark_adsb_silent(&mut g, t0 + 10 * ADSB_SILENT_NS);
    assert!(!flagged(&mut g, t0 + 10 * ADSB_SILENT_NS + S));
}

/// Offers one plot to the fusion and runs its clock to the plot's time.
fn feed(f: &mut Fusion, out: &mut TrackOutput, p: &RadarPlot) {
    fusion_plots(f, 0, std::slice::from_ref(p));
    fusion_advance(f, p.time_ns, out);
}

/// The rows of `key` after `t_ns`, and the first time of a row of any key but `key` after it.
fn rows_after(out: &TrackOutput, key: u32, t_ns: i64) -> (usize, Option<i64>) {
    let mut n = 0;
    let mut other = None;
    for i in 0..output_len(out) {
        if out.t_ns[i] <= t_ns {
            continue;
        }
        if out.addr[i] == key {
            n += 1;
        } else {
            other = other.or(Some(out.t_ns[i]));
        }
    }
    (n, other)
}

// REQ: OA-TRK-438
#[test]
fn a_radar_track_that_latches_ends_at_once_and_the_aircrafts_plots_start_a_track() {
    let mut f = fusion();
    let mut out = output_new(1 << 16);
    let pos = |k: i64| (-30_000.0 + 150.0 * (k * 12) as f64, 20_000.0);
    for k in 0..10 {
        let (x, y) = pos(k);
        feed(&mut f, &mut out, &plot_at(x, y, k * SCAN, 0o2200));
    }
    let key = *keys_of(&out).iter().next().expect("a track");
    assert!(key >= KEY_RADAR_BASE);
    // The track has refused five jumps in a row, as the tracker counts them.
    assert!(tracker_latch_radar_for_test(&mut f.tracker, key));
    assert!(tracker_radar_latched(&f.tracker, key));
    // The aircraft's own plots go on: the first is refused for the latch and ends the track, and
    // the aircraft has a track of its own within five scans, with no ghost on the old one.
    let end = 14 * SCAN;
    for k in 15..30 {
        let (x, y) = pos(k);
        feed(&mut f, &mut out, &plot_at(x, y, k * SCAN, 0o2200));
    }
    assert!(f.stats.pairs_refused_latched >= 1, "{:?}", f.stats);
    assert!(!tracker_has_key(&f.tracker, key));
    let (_, other) = rows_after(&out, key, end);
    let other = other.expect("a new track");
    assert!(other <= 20 * SCAN, "new track at {} s", other / S);
    let (ghost, _) = rows_after(&out, key, 15 * SCAN);
    assert_eq!(ghost, 0, "{ghost} ghost rows");
    assert_eq!(keys_of(&out).len(), 2);
}

// REQ: OA-TRK-438
#[test]
fn a_latched_address_track_stays_and_the_first_radar_key_ends() {
    let t0 = 100 * S;
    for (key, stays) in [(KEY_RADAR_BASE - 1, true), (KEY_RADAR_BASE, false)] {
        let mut f = fusion();
        let mut out = output_new(64);
        tracker_update(
            &mut f.tracker,
            &at(20_000.0, 0.0, t0, key, NO_IDENT),
            &mut out,
        );
        assert!(tracker_latch_radar_for_test(&mut f.tracker, key));
        let m = at(20_010.0, 0.0, t0 + SCAN, key, NO_IDENT);
        let p = plot_at(20_010.0, 0.0, t0 + SCAN, NONE_CODE);
        // Refused either way; only the radar-keyed track ends.
        assert!(refuse_gated_pair(
            &mut f,
            key,
            &p,
            &m,
            &pc(0.0),
            (t0, SCAN, 0.0)
        ));
        assert_eq!(tracker_has_key(&f.tracker, key), stays, "{key:#x}");
        assert_eq!(f.stats.pairs_refused_latched, 1);
    }
}

// REQ: OA-TRK-440
#[test]
fn an_adopted_track_whose_ads_b_stops_is_flagged_unconfirmed_by_its_address() {
    let mut f = fusion();
    fusion_set_addr_adopt(&mut f, true);
    let pos = |t_s: i64| (-30_000.0 + 150.0 * t_s as f64, 20_000.0);
    let plots: Vec<RadarPlot> = (0..=14)
        .map(|k| {
            let (x, y) = pos(k * 12);
            plot_at(x, y, k * SCAN, 0o4321)
        })
        .collect();
    // Two reports of the address at 60 s and 61 s, on the radar track's path with its code; then
    // the aircraft is heard by radar only.
    let adsb: Vec<Measurement> = [60, 61]
        .iter()
        .map(|&t| {
            let (x, y) = pos(t);
            moving(x, y, t * S, KEY, 0o4321, 150.0)
        })
        .collect();
    let out = run_scene(&mut f, &plots, &adsb);
    assert_eq!(fusion_stats(&f).adopt_taken, 1, "{:?}", fusion_stats(&f));
    let keys = keys_of(&out);
    assert!(keys.contains(&KEY), "{keys:?}");
    // The adopted track has the address key. Its rows are confirmed while the address is heard and
    // flagged from 15 s after the last report, for the rest of the aircraft's radar track.
    let (first, n) = unconfirmed(&out, KEY);
    let first = first.expect("the silent adopted track is flagged");
    assert!(
        (76 * S..=77 * S + 1).contains(&first),
        "first flagged row at {first}"
    );
    assert!(n > 60, "{n}");
    for i in 0..output_len(&out) {
        if out.addr[i] == KEY && out.t_ns[i] < 76 * S {
            assert_eq!(
                out.flags[i] & O_IDENTITY_UNCONFIRMED,
                0,
                "row at {}",
                out.t_ns[i]
            );
        }
    }
}

// REQ: OA-TRK-437
#[test]
fn the_reach_is_the_distance_to_the_plot_not_the_larger_of_its_two_axes() {
    // No time since the last update: the reach is three sigma of the plot, 300 m. A plot 180 m
    // east and 240 m north is 300 m off, past it on neither axis alone and inside it by the
    // longer axis alone; only the hypotenuse puts it on the edge.
    let mut f = with_track(100 * S, NO_IDENT);
    let diagonal = |f: &mut Fusion, e: f64, n: f64| {
        let t = 100 * S;
        let m = at(20_000.0 + e, n, t, KEY, NO_IDENT);
        let p = plot_at(20_000.0 + e, n, t, NONE_CODE);
        refuse_gated_pair(f, KEY, &p, &m, &pc(0.0), (t, 0, 0.0))
    };
    assert!(!diagonal(&mut f, 179.9, 239.9));
    assert!(diagonal(&mut f, 180.2, 240.2));
    assert!(diagonal(&mut f, -180.2, -240.2));
}

// REQ: OA-TRK-440
#[test]
fn a_plot_whose_key_ended_in_the_same_bucket_is_dropped_and_starts_no_track_under_its_address() {
    let mut f = with_track(100 * S, 0o4321);
    let t = 100 * S + 240 * S;
    // The first plot is on the track and is paired with it. The next two are off its path by 3 km
    // with another code: the second of them ends the track while the bucket is associated.
    let on = plot_at(20_000.0, 0.0, t, NONE_CODE);
    let off1 = plot_at(23_000.0, 0.0, t, 0o1234);
    let off2 = plot_at(23_000.0, 500.0, t, 0o1234);
    let mut out = output_new(1 << 12);
    fusion_plots(&mut f, 0, &[on, off1, off2]);
    fusion_advance(&mut f, t + 2 * S, &mut out);
    assert_eq!(f.stats.pairs_refused_code, 2, "{:?}", f.stats);
    assert_eq!(f.stats.plots_stale_key, 1, "{:?}", f.stats);
    assert!(!tracker_has_key(&f.tracker, KEY));
    assert_eq!(
        (0..output_len(&out))
            .filter(|&i| out.addr[i] == KEY && out.t_ns[i] > t)
            .count(),
        0
    );
}

// REQ: OA-TRK-440
#[test]
fn the_silent_mark_is_set_by_the_finish_at_exactly_fifteen_seconds() {
    let flagged = |finish_ns: i64| {
        let mut f = fusion();
        let mut out = output_new(1 << 16);
        for t in 0..=10 {
            fusion_adsb(
                &mut f,
                &moving(20_000.0 + 100.0 * t as f64, 0.0, t * S, KEY, 0o4321, 100.0),
            );
            fusion_advance(&mut f, t * S, &mut out);
        }
        fusion_finish(&mut f, finish_ns, &mut out);
        unconfirmed(&out, KEY).1
    };
    assert_eq!(flagged(25 * S - 1), 0);
    assert!(flagged(25 * S) > 0);
}

// REQ: OA-TRK-440
#[test]
fn past_eight_keys_ended_in_one_bucket_a_plot_for_any_key_that_is_gone_is_dropped() {
    let t0 = 100 * S;
    let mut f = fusion();
    let mut out = output_new(256);
    let keys: Vec<u32> = (0..10).map(|i| KEY + i).collect();
    for &k in &keys {
        tracker_update(
            &mut f.tracker,
            &at(20_000.0, 0.0, t0, k, NO_IDENT),
            &mut out,
        );
    }
    // Ten ends in one bucket: eight are noted, the count stops there.
    for &k in &keys {
        end_key_in_bucket(&mut f, k);
    }
    assert_eq!(f.ended_n, ENDED_KEYS_MAX);
    assert!(!f.ended.contains(&keys[9]), "the last two were not noted");
    // A plot for the tenth, which was not noted, is dropped all the same, and starts no track.
    let p = plot_at(20_000.0, 0.0, t0 + SCAN, NONE_CODE);
    let dj = Decision {
        kind: D_APPLY,
        key: keys[9],
        how: 0,
        m: at(20_000.0, 0.0, t0 + SCAN, keys[9], NO_IDENT),
        resid: None,
    };
    apply_plot(&mut f, &dj, 0, &p, &mut out);
    assert_eq!(f.stats.plots_stale_key, 1);
    assert!(!tracker_has_key(&f.tracker, keys[9]));
    // Below the limit only a noted key is dropped: a key that is not there and was not noted is
    // the caller's to create.
    let mut g = fusion();
    end_key_in_bucket(&mut g, KEY);
    assert_eq!(g.ended_n, 0, "a key that is not there is not noted");
    let dj = Decision { key: KEY + 1, ..dj };
    apply_plot(&mut g, &dj, 0, &p, &mut out);
    assert_eq!(g.stats.plots_stale_key, 0);
    assert_eq!(tracker_stats(&g.tracker).applied, 1);
}
