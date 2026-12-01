//! Every measurement the tracker is offered has exactly one outcome, and each outcome is one
//! count (OA-TRK-414): applied, refused by validation, a duplicate, a rejected jump, a restart of
//! the filter, a tentative track's restart (implausible or window expired), too late, or no
//! room. A restart is not also a rejected jump or an applied report. A restart the filter makes
//! because its own update is not finite, and a numerical refusal, need state the public interface
//! cannot set: their one-count test is in the tracker's own unit tests
//! (`a_numerical_restart_is_counted_in_resyncs_alone`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_new, tracker_stats, tracker_update, Measurement, Tracker, TrackerConfig,
    TrackerStats,
};

/// The counts that are one measurement's outcome each. Measurements held back by the time gate
/// are outside this (they are counted when the gate lets them through, as applied).
fn outcomes(s: &TrackerStats) -> u64 {
    s.applied
        + s.refused.iter().sum::<u64>()
        + s.duplicates
        + s.jump_rejected
        + s.resyncs
        + s.init_implausible
        + s.init_window_expired
        + s.late_window
        + s.late_ring
        + s.capacity_refused
        + s.numerical_refused
}

fn offer(t: &mut Tracker, m: &Measurement, what: &str) {
    let before = *tracker_stats(t);
    let mut out = output_new(1 << 10);
    tracker_update(t, m, &mut out);
    let after = tracker_stats(t);
    assert_eq!(after.offered, before.offered + 1, "{what}");
    assert_eq!(
        outcomes(after),
        outcomes(&before) + 1,
        "{what}: exactly one outcome count"
    );
}

fn at(addr: u32, t: f64, east: f64, north: f64, sensor: u16, rng: &mut Rng) -> Measurement {
    let tr = Truth {
        e: east,
        n: north,
        ve: 0.0,
        vn: 0.0,
        alt_ft: 5_000.0,
        vrate_fpm: 0.0,
    };
    let mut m = measure(&frame0(), addr, t, &tr, 3.0, None, true, rng);
    m.sensor = sensor;
    m
}

// REQ: OA-TRK-414
#[test]
fn every_outcome_of_a_measurement_increments_exactly_one_count() {
    let cfg = TrackerConfig {
        max_tracks: 2,
        ..big_config()
    };
    let mut t = tracker_new(&cfg).unwrap();
    let mut rng = Rng(3);
    let a = 0xA0_0001;
    offer(
        &mut t,
        &at(a, 0.0, 0.0, 0.0, 1, &mut rng),
        "a new track's first report",
    );
    for k in 1..=6 {
        offer(
            &mut t,
            &at(a, f64::from(k), 0.0, 0.0, 1, &mut rng),
            "applied in order",
        );
    }
    offer(
        &mut t,
        &at(a, 6.0, 0.0, 0.0, 1, &mut rng),
        "same time and sensor",
    );
    let mut bad = at(a, 7.0, 0.0, 0.0, 1, &mut rng);
    bad.alt_ft = 900_000;
    offer(&mut t, &bad, "refused by validation");
    // A report older than the newest but inside the window, from another sensor: re-filtered.
    offer(
        &mut t,
        &at(a, 5.5, 0.0, 0.0, 2, &mut rng),
        "late, applied by re-filtering",
    );
    // Four wild reports are refused; the fifth restarts the filter (one outcome: the restart).
    for k in 0..4 {
        offer(
            &mut t,
            &at(a, 7.0 + f64::from(k), 90_000.0, 0.0, 1, &mut rng),
            "a rejected jump",
        );
    }
    let before = *tracker_stats(&t);
    offer(
        &mut t,
        &at(a, 11.0, 90_000.0, 0.0, 1, &mut rng),
        "the restart",
    );
    let after = tracker_stats(&t);
    assert_eq!(
        (after.resyncs, after.jump_rejected, after.applied),
        (before.resyncs + 1, before.jump_rejected, before.applied)
    );
    // Older than the out-of-order window.
    offer(
        &mut t,
        &at(a, 0.5, 0.0, 0.0, 3, &mut rng),
        "too late for the window",
    );
    // A tentative track whose second report no aircraft could make.
    let b = 0xA0_0002;
    offer(
        &mut t,
        &at(b, 12.0, 0.0, 0.0, 1, &mut rng),
        "a second track's first report",
    );
    offer(
        &mut t,
        &at(b, 13.0, 200_000.0, 0.0, 1, &mut rng),
        "implausible for a tentative track",
    );
    // No room for a third track.
    offer(
        &mut t,
        &at(0xA0_0003, 14.0, 0.0, 0.0, 1, &mut rng),
        "no room",
    );
    let s = tracker_stats(&t);
    assert_eq!(s.late_window, 1);
    assert_eq!(s.init_implausible, 1);
    assert_eq!(s.capacity_refused, 1);
    assert_eq!(outcomes(s), s.offered);
}
