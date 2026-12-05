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

// REQ: OA-TRK-291, OA-TRK-421
#[test]
fn the_same_aircraft_lose_every_second_before_the_fix() {
    let r = run(80, QUEUE, &plain);
    // Derivation: 80 reports a second into 64 places is 16 lost a second, 2,880 in all.
    assert_eq!(r.stats.pending_overflow, 16 * SECONDS as u64);
    // The newest 16 (aircraft 64 to 79) lose all 180; the other 64 lose nothing.
    assert_eq!(worst(&r), SECONDS);
    let losers = r.lost.iter().filter(|l| !l.is_empty()).count();
    assert_eq!(losers, 16);
}
