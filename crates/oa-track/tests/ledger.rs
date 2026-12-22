//! The ledger of the reports the fusion takes in (OA-DSP-146): each ADS-B report and each plot
//! ends in exactly one counted disposition, and one that ends in none shows as unaccounted.
//! In normal running none does; the drill that drops a report where it is applied makes some.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
mod network_world;

use common::{frame0, measure, Manoeuvre, Rng};
use network_world::*;
use oa_track::fusion::{
    fusion_adsb, fusion_adsb_unaccounted, fusion_advance, fusion_apply_drill, fusion_config,
    fusion_finish, fusion_new, fusion_plots_unaccounted, fusion_set_apply_drill, fusion_stats,
    fusion_tracker_config, tracker_report_mark, Fusion,
};
use oa_track::fusion_params::MAX_PENDING;
use oa_track::radar::RadarSite;
use oa_track::{output_new, Measurement, TrackOutput, TrackerConfig, TrackerStats, DEFAULT_CONFIG};

const S: i64 = 1_000_000_000;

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
    sensor: 17,
};

fn adsb_fusion() -> (Fusion, TrackOutput) {
    let mut cfg = fusion_config(fusion_tracker_config(
        &TrackerConfig {
            max_tracks: 16,
            out_capacity: 1 << 16,
            log_capacity: 256,
            ..DEFAULT_CONFIG
        },
        &[SITE],
    ));
    cfg.registration = false;
    // A report of a closed bucket is late at once, so the ledger's late count has a case here.
    cfg.late_bound_ns = 0;
    let f = fusion_new(&cfg, &[SITE]).unwrap();
    (f, output_new(cfg.tracker.out_capacity))
}

fn report(t_s: f64, address: u32) -> Measurement {
    let mut rng = Rng(0x17);
    let truth = Manoeuvre::straight(190.0, 75.0).at(t_s, 0.0, 0.0);
    measure(
        &frame0(),
        address,
        t_s,
        &truth,
        6.0,
        Some(1.0),
        false,
        &mut rng,
    )
}

/// Reports of `n` seconds of one track, one a second, applied a second at a time.
fn feed(f: &mut Fusion, out: &mut TrackOutput, from: i64, n: i64) {
    for second in from..from + n {
        fusion_adsb(f, &report(second as f64, 0xA10001));
        fusion_advance(f, (second + 1) * S, out);
    }
}

// REQ: OA-DSP-146
#[test]
fn every_adsb_report_ends_in_one_counted_disposition_in_normal_running() {
    let (mut f, mut out) = adsb_fusion();
    feed(&mut f, &mut out, 1, 40);
    fusion_finish(&mut f, 50 * S, &mut out);
    let st = *fusion_stats(&f);
    assert_eq!(st.adsb_in, 40);
    assert_eq!(st.adsb_applied, 40, "{st:?}");
    assert_eq!((st.adsb_unexplained, st.adsb_drill_dropped), (0, 0));
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
}

// A report refused at the offer, one displaced from a full queue, one timed in a closed bucket and
// one the tracker refuses each end in their own count, and the ledger stays closed.
// REQ: OA-DSP-146
#[test]
fn refusals_displacements_late_reports_and_tracker_refusals_are_each_counted() {
    let (mut f, mut out) = adsb_fusion();
    // An address no aircraft has.
    fusion_adsb(&mut f, &report(1.0, 0x0200_0000));
    assert_eq!(fusion_stats(&f).adsb_address_refused, 1);
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
    // Reports still waiting count as waiting, not lost.
    fusion_adsb(&mut f, &report(2.0, 0xA10001));
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
    feed(&mut f, &mut out, 3, 5);
    // A report from a second the fusion has closed.
    fusion_adsb(&mut f, &report(3.0, 0xA10001));
    fusion_advance(&mut f, 9 * S, &mut out);
    assert!(fusion_stats(&f).adsb_late >= 1, "{:?}", fusion_stats(&f));
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
    // A measurement the tracker refuses (invalid covariance) is the tracker's own count.
    let mut bad = report(10.0, 0xA10001);
    bad.pos_cov_m2 = [f32::NAN, 0.0, 1.0];
    fusion_adsb(&mut f, &bad);
    fusion_advance(&mut f, 12 * S, &mut out);
    assert_eq!(
        fusion_stats(&f).adsb_unexplained,
        0,
        "{:?}",
        fusion_stats(&f)
    );
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
}

// A full queue displaces or refuses reports, each counted; the ledger stays closed.
// REQ: OA-DSP-146
#[test]
fn a_full_queue_counts_every_report_it_loses() {
    let (mut f, mut out) = adsb_fusion();
    for k in 0..i64::try_from(MAX_PENDING).unwrap() + 100 {
        fusion_adsb(&mut f, &report(1.0 + (k % 3) as f64, 0xA10001));
    }
    let st = *fusion_stats(&f);
    assert!(st.pending_displaced + st.pending_refused + st.pending_protected_refused > 0);
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
    fusion_advance(&mut f, 10 * S, &mut out);
    assert_eq!(fusion_adsb_unaccounted(&f), 0);
}

// The drill drops one report in N where it is applied: the drill counts it, nothing else does, so
// the ledger shows exactly those reports as unaccounted. Off, it changes nothing.
// REQ: OA-DSP-146
#[test]
fn the_drill_drops_reports_silently_and_the_ledger_finds_each() {
    let (mut f, mut out) = adsb_fusion();
    fusion_set_apply_drill(&mut f, 4);
    feed(&mut f, &mut out, 1, 40);
    fusion_finish(&mut f, 50 * S, &mut out);
    let st = *fusion_stats(&f);
    assert_eq!(st.adsb_drill_dropped, 10);
    assert_eq!(st.adsb_applied, 30);
    assert_eq!(fusion_adsb_unaccounted(&f), 10);
    // Turned off, the same input takes every report.
    let (mut g, mut out) = adsb_fusion();
    fusion_set_apply_drill(&mut g, 4);
    fusion_set_apply_drill(&mut g, 0);
    feed(&mut g, &mut out, 1, 40);
    assert_eq!(fusion_stats(&g).adsb_drill_dropped, 0);
    assert_eq!(fusion_adsb_unaccounted(&g), 0);
}

fn crossing_world() -> (World, Vec<Flight>, i64) {
    let w = world(24, 12);
    let pairs = boundary_pairs(&w, 3);
    let flights: Vec<Flight> = pairs
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| {
            crossing(
                &w,
                a,
                b,
                alt_of(k),
                220.0,
                10_000.0 + 3_000.0 * (k % 7) as f64,
            )
        })
        .collect();
    let t_end = flights.iter().map(|f| f.t1_s as i64).max().unwrap() + 5;
    (w, flights, t_end)
}

// Every plot of the network ends in a counted decision, and each plot decided to be applied in
// the tracker's counters: nothing is unaccounted.
// REQ: OA-DSP-146
#[test]
fn every_plot_ends_in_one_counted_decision_in_normal_running() {
    let (w, flights, t_end) = crossing_world();
    let mut f = network_fusion(&w.sites, false, DEFAULT_CONFIG.max_tracks);
    let (plots, _) = world_plots(&w, &flights, &|_, _| false);
    let mut out = big_output();
    drive(&mut f, &w, &plots, t_end, &mut out);
    fusion_finish(&mut f, t_end * S, &mut out);
    let st = *fusion_stats(&f);
    assert!(st.plots_in > 100, "{st:?}");
    assert_eq!(fusion_plots_unaccounted(&f), 0, "{st:?}");
    assert_eq!(st.plots_apply_unexplained, 0, "{st:?}");
    assert_eq!(st.plots_decided_unknown, 0);
    assert!(st.plots_decided_apply > 0 && st.plots_applied > 0);
}

// The drill drops plots where they are applied, with only its own count: the ledger finds each.
// REQ: OA-DSP-146
#[test]
fn the_drill_drops_plots_silently_and_the_ledger_finds_each() {
    let (w, flights, t_end) = crossing_world();
    let mut f = network_fusion(&w.sites, false, DEFAULT_CONFIG.max_tracks);
    fusion_set_apply_drill(&mut f, 5);
    let (plots, _) = world_plots(&w, &flights, &|_, _| false);
    let mut out = big_output();
    drive(&mut f, &w, &plots, t_end, &mut out);
    fusion_finish(&mut f, t_end * S, &mut out);
    let st = *fusion_stats(&f);
    assert!(st.plots_drill_dropped > 5, "{st:?}");
    assert_eq!(
        fusion_plots_unaccounted(&f),
        st.plots_drill_dropped,
        "{st:?}"
    );
}

// The mark moves for each counter that says what became of a report, and for no other.
// REQ: OA-DSP-146
#[test]
fn the_mark_moves_for_exactly_the_counters_that_account_for_a_report() {
    let base = TrackerStats::default();
    let moved: [fn(&mut TrackerStats); 18] = [
        |s| s.applied += 1,
        |s| s.started += 1,
        |s| s.refiltered += 1,
        |s| s.resyncs += 1,
        |s| s.duplicates += 1,
        |s| s.late_window += 1,
        |s| s.late_ring += 1,
        |s| s.time_held += 1,
        |s| s.time_future_dropped += 1,
        |s| s.init_implausible += 1,
        |s| s.init_window_expired += 1,
        |s| s.refused[0] += 1,
        |s| s.refused[s.refused.len() - 1] += 1,
        |s| s.jump_rejected += 1,
        |s| s.numerical_refused += 1,
        |s| s.capacity_refused += 1,
        |s| s.moves_internal_refused += 1,
        |s| s.moves_decision_rejected += 1,
    ];
    for (n, bump) in moved.into_iter().enumerate() {
        let mut after = base;
        bump(&mut after);
        assert_ne!(
            tracker_report_mark(&base),
            tracker_report_mark(&after),
            "{n}"
        );
    }
    let other: [fn(&mut TrackerStats); 6] = [
        |s| s.offered += 1,
        |s| s.ticks += 1,
        |s| s.rows_computed += 1,
        |s| s.ended[0] += 1,
        |s| s.confirmed += 1,
        |s| s.alt_rejected += 1,
    ];
    for (n, bump) in other.into_iter().enumerate() {
        let mut after = base;
        bump(&mut after);
        assert_eq!(
            tracker_report_mark(&base),
            tracker_report_mark(&after),
            "{n}"
        );
    }
}

// The drill's rate reads back as set, and is off by default.
// REQ: OA-DSP-146
#[test]
fn the_drills_rate_reads_back_as_set() {
    let (mut f, _) = adsb_fusion();
    assert_eq!(fusion_apply_drill(&f), 0);
    fusion_set_apply_drill(&mut f, 7);
    assert_eq!(fusion_apply_drill(&f), 7);
    fusion_set_apply_drill(&mut f, 0);
    assert_eq!(fusion_apply_drill(&f), 0);
}
