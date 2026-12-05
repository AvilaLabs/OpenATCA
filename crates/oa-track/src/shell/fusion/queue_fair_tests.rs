//! A full addressed input queue spreads its losses over the aircraft (row w2-58). Measured on
//! 2 Dec 2026 with the queue at 8,192 and 8,400 reports a second, the same 208 aircraft lost
//! nearly every report because the newest report was the one refused and reports arrive in the
//! same order every second. These tests use a queue of 64 and 80 aircraft reporting once a second
//! for 180 seconds, so 16 reports a second cannot be held.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::radar::NONE_CODE;
use crate::types::{DEFAULT_CONFIG, M_HAS_VEL, NO_IDENT};
use std::collections::BTreeSet;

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
const BASE: u32 = 0xA0_0000;
const SECONDS: usize = 180;
const QUEUE: usize = 64;

fn report(i: usize, sec: usize, ident: u16) -> Measurement {
    Measurement {
        toa_ns: sec as i64 * NS_PER_S + i as i64 * 1_000,
        pos_cov_m2: [144.0, 0.0, 144.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: 421_500_000,
        lon_e7: -879_000_000,
        alt_ft: 20_000,
        vrate_fpm: 0,
        addr: BASE + i as u32,
        alt_quant_ft: 25,
        sensor: 7,
        ident,
        flags: M_HAS_VEL,
        category: 0,
        vel_lag_s: 0.0,
    }
}

/// What a run left: per aircraft, the seconds it lost its report in; the layer's counters; the
/// output.
struct Run {
    lost: Vec<Vec<usize>>,
    stats: FusionStats,
    out: TrackOutput,
}

/// `aircraft` report once a second for [`SECONDS`] seconds, in address order, into a queue of
/// `queue` places; `ident_of` gives each aircraft's Mode A code.
fn run(aircraft: usize, queue: usize, ident_of: &dyn Fn(usize) -> u16) -> Run {
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    f.pending_max = queue;
    let mut out = output_new(1 << 18);
    let mut lost = vec![Vec::new(); aircraft];
    for sec in 0..SECONDS {
        for i in 0..aircraft {
            fusion_adsb(&mut f, &report(i, sec, ident_of(i)));
        }
        let waiting: BTreeSet<u32> = f.pend_adsb.iter().map(|m| m.addr).collect();
        for (i, seconds) in lost.iter_mut().enumerate() {
            if !waiting.contains(&(BASE + i as u32)) {
                seconds.push(sec);
            }
        }
        fusion_advance(&mut f, (sec as i64 + 1) * NS_PER_S, &mut out);
    }
    Run {
        lost,
        stats: *fusion_stats(&f),
        out,
    }
}

fn plain(_: usize) -> u16 {
    NO_IDENT
}

/// The most reports any one aircraft lost.
fn worst(r: &Run) -> usize {
    r.lost.iter().map(Vec::len).max().unwrap()
}

/// Mode A emergency codes, octal.
const EMERGENCY: [u16; 3] = [0o7500, 0o7600, 0o7700];

/// Times an aircraft lost its report in the second after losing one, over all aircraft.
fn consecutive_losses(r: &Run) -> usize {
    r.lost
        .iter()
        .map(|l| l.windows(2).filter(|w| w[1] == w[0] + 1).count())
        .sum()
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn losses_are_spread_over_every_aircraft_and_never_two_seconds_running() {
    let r = run(80, QUEUE, &plain);
    // Derivation: 80 reports a second into 64 places is 16 lost a second, 2,880 in all, a share
    // of 16 / 80 = 0.2. Before the fix 16 aircraft lost all 180 and 64 lost none.
    assert_eq!(r.stats.pending_overflow, 16 * SECONDS as u64);
    let total: usize = r.lost.iter().map(Vec::len).sum();
    assert_eq!(total, 2_880);
    // The bound: at most ceil(0.2 x 180) + 1 = 37 for the worst aircraft.
    assert!(worst(&r) <= 37, "worst {}", worst(&r));
    // The losses go round the 80 reports of a circle, one stretch of 16 a second, so each
    // aircraft loses once in every 5 seconds: 36 times in 180.
    assert_eq!(worst(&r), 36);
    assert!(r.lost.iter().all(|l| l.len() == 36), "{:?}", r.lost);
    assert_eq!(consecutive_losses(&r), 0);
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn every_loss_is_counted_under_one_reason() {
    let r = run(80, QUEUE, &plain);
    let s = r.stats;
    assert_eq!(
        s.pending_overflow,
        s.pending_displaced + s.pending_refused + s.pending_protected_refused
    );
    // The first drain has no lost count to size the circle with, so only waiting reports are
    // displaced (16 in the first second); afterwards a fifth of the turns fall beyond the queue.
    assert_eq!(s.pending_displaced + s.pending_refused, 2_880);
    assert_eq!(s.pending_refused, 16 * 36);
    assert_eq!(s.pending_displaced, 2_880 - 16 * 36);
    assert_eq!(s.pending_protected_refused, 0);
    assert_eq!(s.pending_emergency_lost, 0);
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn emergency_code_reports_survive_an_overload_that_drops_others() {
    // Eight aircraft squawk an emergency code, spread over the queue and the refused tail: 3, 9,
    // 20, 33, 47, 60 (waiting places) and 66, 79 (the tail that would be refused).
    let emergency = [3usize, 9, 20, 33, 47, 60, 66, 79];
    let ident = |i: usize| match emergency.iter().position(|&e| e == i) {
        Some(k) => EMERGENCY[k % 3],
        None => NO_IDENT,
    };
    let r = run(80, QUEUE, &ident);
    for &e in &emergency {
        assert!(r.lost[e].is_empty(), "aircraft {e} lost {:?}", r.lost[e]);
    }
    assert_eq!(r.stats.pending_emergency_lost, 0);
    // Sixteen are lost a second all the same, all of them ordinary reports.
    assert_eq!(r.stats.pending_overflow, 16 * SECONDS as u64);
    let others: usize = r.lost.iter().map(Vec::len).sum();
    assert_eq!(others, 2_880);
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn a_queue_of_nothing_but_emergencies_refuses_new_reports_and_counts_them() {
    // 64 emergencies fill the queue; one more of each kind arrives.
    let sites = [SITE];
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    f.pending_max = QUEUE;
    for i in 0..QUEUE {
        fusion_adsb(&mut f, &report(i, 0, 0o7700));
    }
    fusion_adsb(&mut f, &report(64, 0, NO_IDENT));
    fusion_adsb(&mut f, &report(65, 0, 0o7500));
    let s = fusion_stats(&f);
    assert_eq!(f.pend_adsb.len(), QUEUE);
    assert_eq!((s.pending_overflow, s.pending_protected_refused), (2, 2));
    assert_eq!(s.pending_emergency_lost, 1);
    assert_eq!(s.pending_displaced + s.pending_refused, 0);
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn the_same_input_gives_the_same_drops() {
    let a = run(80, QUEUE, &plain);
    let b = run(80, QUEUE, &plain);
    assert_eq!(a.lost, b.lost);
    assert_eq!(a.stats, b.stats);
    assert!(a.out == b.out);
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn under_capacity_nothing_is_dropped_and_the_output_is_unchanged() {
    // 60 reports a second fit 64 places. The reference queue is 1,024 places: where nothing is
    // dropped the queue size changes nothing, so the two runs are byte for byte the same.
    let small = run(60, QUEUE, &plain);
    let big = run(60, 1024, &plain);
    assert_eq!(small.stats.pending_overflow, 0);
    assert_eq!(small.stats.pending_displaced, 0);
    assert_eq!(small.stats.pending_refused, 0);
    assert!(small.lost.iter().all(Vec::is_empty));
    assert_eq!(small.stats.pending_peak, 60);
    assert!(small.out == big.out);
    assert_eq!(small.stats, big.stats);
    // Exactly full is not overflowing.
    let full = run(QUEUE, QUEUE, &plain);
    assert_eq!(full.stats.pending_overflow, 0);
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn the_measured_overload_of_2_dec_is_spread() {
    // 8,400 reports a second into 8,192 places: 208 lost a second. Measured then: the same 208
    // aircraft lost at least 162 of 180, the worst all 180.
    let r = run(8_400, 8_192, &plain);
    assert_eq!(r.stats.pending_overflow, 208 * SECONDS as u64);
    // ceil(208 / 8,400 x 180) + 1 = 6.
    assert!(worst(&r) <= 6, "worst {}", worst(&r));
    assert_eq!(consecutive_losses(&r), 0);
    assert!(r.lost.iter().all(|l| !l.is_empty()));
}

const RADARS: usize = 4;
const PER_RADAR: usize = 20;

fn plot(r: usize, i: usize, sec: usize, mode_a: u16) -> RadarPlot {
    RadarPlot {
        time_ns: sec as i64 * NS_PER_S + r as i64 * 100_000 + i as i64 * 1_000,
        range_m: 30_000.0 + 100.0 * i as f64,
        az_deg: 10.0 * i as f64,
        alt_ft: 20_000,
        addr: NO_ADDR,
        label: (r * PER_RADAR + i) as u32,
        mode_a,
    }
}

/// What a plot run left: per radar, the seconds in which it lost plots and how many.
struct PlotRun {
    lost: Vec<Vec<(usize, usize)>>,
    stats: FusionStats,
}

/// [`RADARS`] radars each deliver [`PER_RADAR`] plots a second, radar after radar, for
/// [`SECONDS`] seconds, into a queue of `queue` places; `code_of` gives a plot's Mode A code.
fn run_plots(queue: usize, code_of: &dyn Fn(usize, usize) -> u16) -> PlotRun {
    let sites: Vec<RadarSite> = (1..=RADARS as u16)
        .map(|sensor| RadarSite { sensor, ..SITE })
        .collect();
    let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
    let mut f = fusion_new_network(&cfg, &sites).unwrap();
    f.pending_max = queue;
    let mut out = output_new(1 << 18);
    let mut lost = vec![Vec::new(); RADARS];
    for sec in 0..SECONDS {
        for r in 0..RADARS {
            let rows: Vec<RadarPlot> = (0..PER_RADAR)
                .map(|i| plot(r, i, sec, code_of(r, i)))
                .collect();
            assert!(fusion_plots_for_sensor(&mut f, r as u16 + 1, &rows));
        }
        for (r, seconds) in lost.iter_mut().enumerate() {
            let waiting = f.pend_plots.iter().filter(|p| usize::from(p.radar) == r);
            let n = PER_RADAR - waiting.count();
            if n > 0 {
                seconds.push((sec, n));
            }
        }
        fusion_advance(&mut f, (sec as i64 + 1) * NS_PER_S, &mut out);
    }
    PlotRun {
        lost,
        stats: *fusion_stats(&f),
    }
}

fn no_code(_: usize, _: usize) -> u16 {
    NONE_CODE
}

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn the_last_radar_loses_its_plots_every_second_before_the_fix() {
    // 4 radars x 20 plots = 80 a second into 64 places: 16 lost a second, 2,880 in all.
    let r = run_plots(QUEUE, &no_code);
    assert_eq!(r.stats.pending_overflow, 16 * SECONDS as u64);
    // The last radar's newest 16 plots go every second; the other three lose nothing.
    assert_eq!(r.lost[3].len(), SECONDS);
    assert!(r.lost[3].iter().all(|&(_, n)| n == 16));
    assert!(r.lost[..3].iter().all(Vec::is_empty));
}
