//! The fusion's switch for the tracker's shadow-scan check: with it on, the tracker runs the full
//! scan beside the bounded one on each call that needs it and counts the comparison; off, it
//! counts nothing.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{frame0, measure, Manoeuvre, Rng};
use oa_track::fusion::{
    fusion_adsb, fusion_config, fusion_finish, fusion_new, fusion_set_shadow_check, fusion_tracker,
    fusion_tracker_config, Fusion,
};
use oa_track::radar::RadarSite;
use oa_track::{
    output_new, tracker_shadow_check_counts, tracker_shadow_scan_counts, Measurement,
    TrackerConfig, DEFAULT_CONFIG,
};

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

fn report(addr: u32, t_s: f64, off_n: f64) -> Measurement {
    let mut rng = Rng(u64::from(addr));
    let truth = Manoeuvre::straight(190.0, 75.0).at(t_s, 0.0, off_n);
    measure(
        &frame0(),
        addr,
        t_s,
        &truth,
        6.0,
        Some(1.0),
        false,
        &mut rng,
    )
}

/// A confirmed aircraft reported each second to 30 s, and a second address on top of it (100 m
/// north) at 2 s and 25 s: the second report is past the plain window of a new track, so the shadow
/// scan runs for it.
fn run(check: Option<bool>) -> Fusion {
    let cfg = fusion_config(fusion_tracker_config(
        &TrackerConfig {
            max_tracks: 16,
            out_capacity: 1 << 16,
            log_capacity: 256,
            ..DEFAULT_CONFIG
        },
        &[SITE],
    ));
    let mut f = fusion_new(&cfg, &[SITE]).unwrap();
    if let Some(on) = check {
        fusion_set_shadow_check(&mut f, on);
    }
    for s in 1..=30 {
        fusion_adsb(&mut f, &report(0xA1_0001, f64::from(s), 0.0));
        if s == 2 || s == 25 {
            fusion_adsb(&mut f, &report(0xA1_0002, f64::from(s), 100.0));
        }
    }
    let mut out = output_new(1 << 16);
    fusion_finish(&mut f, 31 * S, &mut out);
    f
}

// REQ: OA-TRK-434
#[test]
fn the_fusion_switch_turns_the_trackers_shadow_check_on_and_off() {
    let on = run(Some(true));
    let (compared, mismatches) = tracker_shadow_check_counts(fusion_tracker(&on));
    assert!(compared >= 1, "{compared}");
    assert_eq!(mismatches, 0);
    // The scan itself ran as many times as it was compared.
    let (skipped, full) = tracker_shadow_scan_counts(fusion_tracker(&on));
    assert!(skipped + full >= 1);
    // Off, and left alone, the product build compares nothing.
    for check in [Some(false), None] {
        let off = run(check);
        assert_eq!(tracker_shadow_check_counts(fusion_tracker(&off)), (0, 0));
    }
}
