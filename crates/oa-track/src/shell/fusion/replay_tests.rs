//! The corners of the fusion layer's track starts that the bucket tests do not reach: the replay of
//! a candidate that confirms when the tracker has no room, the check of a new radar-only track
//! against a dissenting reference, and the snapshot of the live tracks at the start of a bucket in
//! the network profile. Exact values from hand-worked cases. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::core::registration::reg_set_reference_for_test;
use crate::radar::polar_to_geodetic;
use crate::types::{DEFAULT_CONFIG, M_HAS_VEL, M_RADAR_PLOT, NONE_I32, NO_IDENT};
use oa_track_core::{tracker_config, tracker_counts};

fn live(f: &Fusion) -> usize {
    let (tentative, confirmed) = tracker_counts(&f.tracker);
    tentative + confirmed
}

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
const LAT_E7: i32 = 421_500_000;
const LON_E7: i32 = -879_000_000;
const S: i64 = NS_PER_S;

fn fusion_of(max_tracks: usize, network: bool) -> Fusion {
    fusion_made(max_tracks, network, false)
}

/// A layer that registers its radar, so that it keeps references.
fn fusion_registered(max_tracks: usize) -> Fusion {
    fusion_made(max_tracks, false, true)
}

fn fusion_made(max_tracks: usize, network: bool, registration: bool) -> Fusion {
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 12,
            max_tracks,
            ..DEFAULT_CONFIG
        },
        &[SITE],
    );
    let mut c = fusion_config(tc);
    c.registration = registration;
    if network {
        fusion_new_network(&c, &[SITE]).unwrap()
    } else {
        fusion_new(&c, &[SITE]).unwrap()
    }
}

fn adsb(addr: u32, t_ns: i64) -> Measurement {
    Measurement {
        toa_ns: t_ns,
        pos_cov_m2: [144.0, 0.0, 144.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: LAT_E7,
        lon_e7: LON_E7,
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr,
        alt_quant_ft: 25,
        sensor: 7,
        ident: NO_IDENT,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// A radar plot of the track's place, as the candidate keeps it.
fn plot_meas(lat_e7: i32, lon_e7: i32, t_ns: i64) -> Measurement {
    Measurement {
        pos_cov_m2: [10_000.0, 0.0, 10_000.0],
        vel_cov_m2s2: [0.0; 3],
        lat_e7,
        lon_e7,
        vrate_fpm: NONE_I32,
        alt_quant_ft: 100,
        sensor: 1,
        flags: M_RADAR_PLOT,
        ..adsb(NO_ADDR, t_ns)
    }
}

fn cand_of(addr: u32, meas: &[Measurement]) -> Cand {
    let mut c = Cand {
        radar: 0,
        addr,
        n: 0,
        first_scan: 0,
        last_scan: i64::MIN,
        meas: [meas[0]; 4],
        label: [0; 4],
    };
    for (i, m) in meas.iter().enumerate() {
        add_hit(&mut c, *m, 0, i as i64);
    }
    assert_eq!(usize::from(c.n), meas.len());
    c
}

fn fill(f: &mut Fusion, keys: &[u32], t_ns: i64) {
    let mut out = output_new(1 << 12);
    for key in keys {
        tracker_update(&mut f.tracker, &adsb(*key, t_ns), &mut out);
    }
    assert_eq!(live(f), keys.len());
}

// Derivation: a candidate whose replay finds every slot of the tracker held makes no track, and the
// refusal is counted once for the candidate; with one slot free the same candidate makes its track and
// nothing is counted. A replay refused for another reason is not a capacity refusal.
// REQ: OA-TRK-084
#[test]
fn a_confirming_replay_with_no_free_slot_makes_no_track_and_is_counted_once() {
    let plots = [
        plot_meas(LAT_E7, LON_E7, 10 * S),
        plot_meas(LAT_E7, LON_E7, 11 * S),
    ];
    for (max_tracks, tracks, made) in [(2usize, 2usize, false), (3, 2, true)] {
        let mut f = fusion_of(max_tracks, false);
        let keys = [0xA00001u32, 0xA00002];
        fill(&mut f, &keys[..tracks], 9 * S);
        let mut out = output_new(1 << 12);
        let c = cand_of(NO_ADDR, &plots);
        let serial = f.next_serial;
        let got = confirm(&mut f, 0, &c, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(got.is_some(), made, "{max_tracks}");
        assert_eq!(st.track_refused, u64::from(!made), "{st:?}");
        assert_eq!(st.cand_confirmed, u64::from(made), "{st:?}");
        assert_eq!(
            tracker_stats(&f.tracker).capacity_refused,
            if made { 0 } else { 2 }
        );
        assert_eq!(f.next_serial, if made { serial + 1 } else { serial });
        assert_eq!(live(&f), if made { 3 } else { 2 });
    }
    // The same full tracker and a plot the tracker cannot take for its position: refused, but not
    // for capacity, so the count of track refusals stays at zero.
    let mut f = fusion_of(2, false);
    fill(&mut f, &[0xA00001, 0xA00002], 9 * S);
    let bad = [
        plot_meas(900_000_001, LON_E7, 10 * S),
        plot_meas(900_000_001, LON_E7, 11 * S),
    ];
    let mut out = output_new(1 << 12);
    let got = confirm(&mut f, 0, &cand_of(NO_ADDR, &bad), &mut out);
    let st = fusion_stats(&f);
    assert_eq!(got, None);
    assert_eq!(st.track_refused, 0, "{st:?}");
    assert_eq!(tracker_stats(&f.tracker).capacity_refused, 0);
}

// Derivation: a full tracker whose silent tracks are dropped between the first plot of the candidate and
// the second leaves the first plot refused for capacity and takes the second, so the track is made
// and the refusal is still counted, once.
// REQ: OA-TRK-084
#[test]
fn a_replay_that_loses_its_first_plot_for_capacity_still_makes_the_track_and_counts_it() {
    let mut f = fusion_of(2, false);
    fill(&mut f, &[0xA00001, 0xA00002], 10 * S);
    let cfg = tracker_config(&f.tracker);
    let (step_ns, drop_ns) = (cfg.clock_step_limit_ns, cfg.drop_after_ns);
    // The silent tracks are younger than the drop age at the first plot and older at the second, and
    // each plot is within the clock's step limit of the one before.
    let (t0, t1) = (10 * S + step_ns, 10 * S + 2 * step_ns);
    assert!(
        step_ns < drop_ns && 2 * step_ns > drop_ns,
        "{step_ns} {drop_ns}"
    );
    let plots = [plot_meas(LAT_E7, LON_E7, t0), plot_meas(LAT_E7, LON_E7, t1)];
    let mut out = output_new(1 << 12);
    let c = cand_of(0xA00009, &plots);
    let got = confirm(&mut f, 0, &c, &mut out);
    let st = fusion_stats(&f);
    assert_eq!(got, Some((0xA00009, t1)));
    assert!(tracker_has_key(&f.tracker, 0xA00009));
    assert_eq!(tracker_stats(&f.tracker).capacity_refused, 1);
    assert_eq!(st.track_refused, 1, "{st:?}");
    assert_eq!(st.cand_confirmed, 1, "{st:?}");
}

/// A radar plot's place, as a measurement, `dr_m` farther and `daz_deg` clockwise of where the
/// track of ADS-B (`LAT_E7`, `LON_E7`, 20,000 ft) is seen from the site.
fn plot_beside_track(f: &Fusion, dr_m: f64, daz_deg: f64, t_ns: i64) -> Measurement {
    let g = &f.geoms[0];
    let h = 20_000.0 * FT_M;
    let (rho, az) = polar_of(g, f64::from(LAT_E7) / 1.0e7, f64::from(LON_E7) / 1.0e7, h);
    let geo = polar_to_geodetic(g, rho + dr_m, az + daz_deg, h).unwrap();
    plot_meas(
        (geo.lat_deg * 1.0e7).round() as i32,
        (geo.lon_deg * 1.0e7).round() as i32,
        t_ns,
    )
}

// Derivation: a new radar-only track counts as born at dissenting plots only where a stable reference
// that is a confirmed track says the plots of its aircraft fall: 1,000 m beyond its ADS-B track within 4
// standard deviations of the residual's variance (100 m^2, so 40 m) and 0.4 degree (0.01 deg^2). A
// reference whose track is gone or still tentative is passed over, and the next one is looked at.
// REQ: OA-TRK-074
#[test]
fn a_new_track_is_born_at_dissenting_plots_only_for_a_reference_that_is_a_confirmed_track() {
    let mut f = fusion_registered(16);
    let (gone, tentative, confirmed) = (0xA00001u32, 0xA00002u32, 0xA00003u32);
    fill(&mut f, &[tentative], 0);
    let mut out = output_new(1 << 12);
    for k in 0..10i64 {
        tracker_update(&mut f.tracker, &adsb(confirmed, k * S), &mut out);
    }
    assert!(tracker_is_confirmed(&f.tracker, confirmed));
    assert!(!tracker_is_confirmed(&f.tracker, tentative));
    assert!(!tracker_has_key(&f.tracker, gone));
    let t = 12 * S;
    let at = |f: &Fusion, dr: f64, daz: f64| cand_of(NO_ADDR, &[plot_beside_track(f, dr, daz, t)]);
    let set = |f: &mut Fusion, keys: &[u32]| {
        for (slot, key) in keys.iter().enumerate() {
            assert!(reg_set_reference_for_test(
                &mut f.reg[0],
                slot,
                *key,
                t,
                (1_000.0, 0.0),
                (100.0, 0.01)
            ));
        }
    };
    // No reference at all: nothing dissents.
    assert!(!born_at_dissenting_plots(&f, 0, &at(&f, 1_000.0, 0.0)));
    // A reference that has no track, then one that is tentative: not the aircraft's plots.
    set(&mut f, &[gone]);
    assert!(!born_at_dissenting_plots(&f, 0, &at(&f, 1_000.0, 0.0)));
    set(&mut f, &[tentative]);
    assert!(!born_at_dissenting_plots(&f, 0, &at(&f, 1_000.0, 0.0)));
    // Behind both of them, a confirmed one at the same offset: the plots fall where its own do.
    set(&mut f, &[gone, tentative, confirmed]);
    assert!(born_at_dissenting_plots(&f, 0, &at(&f, 1_000.0, 0.0)));
    // Each axis at its tolerance and just past it, on both sides (1 m and 0.01 degree).
    for (dr, daz, want) in [
        (1_039.0, 0.0, true),
        (1_041.0, 0.0, false),
        (961.0, 0.0, true),
        (959.0, 0.0, false),
        (1_000.0, 0.39, true),
        (1_000.0, 0.41, false),
        (1_000.0, -0.39, true),
        (1_000.0, -0.41, false),
    ] {
        assert_eq!(
            born_at_dissenting_plots(&f, 0, &at(&f, dr, daz)),
            want,
            "{dr} {daz}"
        );
    }
    // A reference that is a confirmed track but agrees with the estimate (0 m, 0 degrees away from
    // it) dissents from nothing.
    assert!(reg_set_reference_for_test(
        &mut f.reg[0],
        2,
        confirmed,
        t,
        (0.0, 0.0),
        (100.0, 0.01)
    ));
    assert!(!born_at_dissenting_plots(&f, 0, &at(&f, 0.0, 0.0)));
}

fn anon_plot(dlat_e7: i32, t_ns: i64) -> PendPlot {
    let lat = f64::from(LAT_E7 + dlat_e7) / 1.0e7;
    let (rho, az) = polar_of(
        &radar_geom(&SITE),
        lat,
        f64::from(LON_E7) / 1.0e7,
        20_000.0 * FT_M,
    );
    PendPlot {
        radar: 0,
        plot: RadarPlot {
            time_ns: t_ns,
            range_m: rho,
            az_deg: az,
            alt_ft: 20_000,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a: crate::radar::NONE_CODE,
            primary_only: false,
        },
    }
}

// Derivation: a bucket whose work limit is used up exactly by the plots gated so far leaves the
// plots behind them ungated and deferred, and a limit one unit short of a plot's work cuts that plot
// short instead. Three plots over three tracks cost 6 units of the exact-test limit each (measured: 3
// tests of 2 units) and 37, then 19 and 19, of the index work.
// REQ: OA-TRK-300
#[test]
fn a_limit_used_up_exactly_defers_the_plots_behind_it_and_one_short_cuts_the_plot_itself() {
    let run = |tests: usize, polar: usize| {
        let mut f = fusion_of(16, false);
        let mut out = output_new(1 << 12);
        for second in [0, S / 2] {
            for key in [0xA00001u32, 0xA00002, 0xA00003] {
                let mut m = adsb(key, second);
                m.lat_e7 += 100 * (key as i32 - 0xA00001);
                tracker_update(&mut f.tracker, &m, &mut out);
            }
        }
        f.bucket_tests_max = tests;
        f.polar_work_max = polar;
        let plots: Vec<PendPlot> = (0..3).map(|i| anon_plot(100 * i, S)).collect();
        process_bucket(&mut f, &[], &plots, &mut out);
        let st = *fusion_stats(&f);
        assert_eq!(st.unassigned, 0, "{tests} {polar} {st:?}");
        st.anon_plots_ungated
    };
    for (tests, ungated) in [(5, 3), (6, 2), (11, 2), (12, 1), (17, 1), (18, 0)] {
        assert_eq!(run(tests, usize::MAX), ungated, "{tests}");
    }
    for (polar, ungated) in [(36, 3), (37, 2), (55, 2), (56, 1), (74, 1), (75, 0)] {
        assert_eq!(run(usize::MAX, polar), ungated, "{polar}");
    }
}

/// A candidate of radar 0 whose two plots are a millisecond apart and 5 km one from the other, so
/// that the velocity they imply takes any later plot far past the chart.
fn runaway_candidate(i: i32) -> Cand {
    let at = |dlat: i32, t_ns: i64| plot_meas(LAT_E7 + 20_000 * i + dlat, LON_E7, t_ns);
    cand_of(NO_ADDR, &[at(-450_000, S), at(0, S + 1_000_000)])
}

// Derivation: a candidate whose two plots imply a velocity that carries it off the chart can be anywhere
// a later plot is, so it goes on the wide list as one of any width does: with room it is tested, and a
// list that is full leaves it out and counts it, the boundary at the list's size.
// REQ: OA-TRK-301
#[test]
fn a_candidate_that_can_be_anywhere_takes_a_place_on_the_wide_list_or_is_left_out_and_counted() {
    let frame = frame_new(SITE.lat_deg, SITE.lon_deg);
    let c = runaway_candidate(0);
    // The two plots imply 5,000 km/s: 3.9 s after the last the offset is 19,500 km and the chart (to
    // 20,015 km) holds it, 4.1 s after it is 20,500 km and the chart does not.
    let last = S + 1_000_000;
    assert!(matches!(
        cand_reach(&c, &frame, last + 3_900_000_000, last + 3_900_000_000),
        CandReach::At(..)
    ));
    for after in [4_100_000_000, 9_000_000_000] {
        assert_eq!(
            cand_reach(&c, &frame, last + after, last + after),
            CandReach::Anywhere,
            "{after}"
        );
    }
    for (wide_max, full) in [(2usize, 1u64), (3, 0), (1, 2)] {
        let mut f = fusion_of(16, false);
        f.init_wide_max = wide_max;
        for i in 0..3 {
            f.cands.push(runaway_candidate(i));
        }
        let mut out = output_new(1 << 12);
        process_bucket(&mut f, &[], &[anon_plot(0, 10 * S)], &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.init_wide_full, full, "{wide_max} {st:?}");
    }
}
