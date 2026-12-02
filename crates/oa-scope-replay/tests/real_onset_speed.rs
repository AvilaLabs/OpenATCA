//! The two real onsets of the 1,600 m/s rows seen on a recorded adsb.lol hour (13 November 2026,
//! the ZAU box): the reports of two addresses over 150 s each, 47 rows, cut from the published
//! globe history (`testdata/adsblol`, ODbL 1.0, credited, written permission of 2026-11-30).
//! One is a non-ICAO key (a shared address with altitude jumps, a 37 s gap and a 10.8 km jump), the
//! other an ICAO address that coasted 21 s and reported a position 3.1 km further without a
//! velocity. Through the live ADS-B adapter and a tracker the old rule (no speed bound) reaches
//! speeds far over any aircraft's, and the new rule holds the bound.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_adsb::{reports_extend, Reports};
use oa_track::adsb::{adsb_measurements_with_cache_indexed, AdsbQualityCache, LIVE_ADSB_CONFIG};
use oa_track::{
    output_len, output_new, tracker_advance, tracker_flush, tracker_new, tracker_stats,
    tracker_update, TrackerConfig, TrackerStats, DEFAULT_CONFIG,
};
use std::path::PathBuf;

const FILE: &str = "onset-fast-speed-2026.11.13.oaf";
/// The bound the new rule holds, m/s (1,000 kt).
const BOUND_MPS: f64 = 514.45;

fn load() -> Reports {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol")
        .join(FILE);
    // seal-allow: a committed public excerpt (ODbL), read in CI where no data root or guard exists
    let bytes = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    assert_eq!(
        oa_sha256::to_hex(&oa_sha256::sha256(&bytes)),
        "ab2b8d8260cd97c08eb45f11560233b203c2bc72cf7e460d254286f2d7d0760d",
        "the onset excerpt differs from the one described in the README"
    );
    let mut reports = Reports::default();
    let damaged = oa_feed::read_frames(&mut std::io::Cursor::new(&bytes), &mut |fr| {
        let mut rows = Reports::default();
        oa_adsb::decode_payload_lenient(fr.payload, &mut rows).unwrap();
        reports_extend(&mut reports, &rows);
    })
    .unwrap();
    assert_eq!(damaged, 0);
    reports
}

/// The fastest row any track of the run publishes, m/s, and the tracker's counters.
fn run(cfg: &TrackerConfig) -> (f64, TrackerStats) {
    let reports = load();
    let mut quality = AdsbQualityCache::new(usize::MAX);
    let (indexed, _) =
        adsb_measurements_with_cache_indexed(&reports, &LIVE_ADSB_CONFIG, &mut quality);
    let mut t = tracker_new(cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut fastest = 0.0f64;
    let mut last = 0;
    let mut scan = |out: &mut oa_track::TrackOutput| {
        for i in 0..output_len(out) {
            fastest =
                fastest.max(f64::from(out.vel_east_mps[i]).hypot(f64::from(out.vel_north_mps[i])));
        }
        oa_track::output_clear(out);
    };
    for (_, m) in &indexed {
        last = m.toa_ns;
        tracker_update(&mut t, m, &mut out);
        scan(&mut out);
    }
    tracker_advance(&mut t, last + 30_000_000_000, &mut out);
    scan(&mut out);
    tracker_flush(&mut t, last + 30_000_000_000, &mut out);
    scan(&mut out);
    (fastest, *tracker_stats(&t))
}

fn live(max_speed_mps: f64) -> TrackerConfig {
    TrackerConfig {
        init_confirm_window_ns: oa_track::params::ADSB_CONFIRM_WINDOW_NS,
        max_speed_mps,
        out_capacity: 1 << 16,
        log_capacity: 1024,
        ..DEFAULT_CONFIG
    }
}

// REQ: OA-TRK-414, OA-TRK-416
#[test]
fn the_real_onsets_reach_far_over_the_bound_without_the_rule_and_stay_under_it_with_it() {
    let (old, old_stats) = run(&live(f64::INFINITY));
    let (new, new_stats) = run(&live(DEFAULT_CONFIG.max_speed_mps));
    // Measured: 1,726 m/s without the rule (the fastest row of the ICAO onset), 238 with it.
    assert!(old > 880.0, "without the rule the rows reach {old}");
    assert!(new <= BOUND_MPS, "with the rule the rows reach {new}");
    assert_eq!(old_stats.speed_implausible, 0);
    assert!(new_stats.speed_implausible >= 1);
}
