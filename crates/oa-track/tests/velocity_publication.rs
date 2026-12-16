//! The speed a track publishes (OA-TRK-453).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_advance, tracker_new, tracker_update, TrackOutput, Tracker, TrackerConfig,
    O_TICK, O_VELOCITY_UNKNOWN,
};

const ADDR: u32 = 0xA0_0007;
const SPEED: f64 = 100.0;

fn config() -> TrackerConfig {
    TrackerConfig {
        out_capacity: 1 << 16,
        tick_ns: 1_000_000_000,
        drop_after_ns: 60 * 1_000_000_000,
        ..big_config()
    }
}

fn eastbound(t_s: f64) -> Truth {
    Truth {
        e: SPEED * t_s,
        n: 0.0,
        ve: SPEED,
        vn: 0.0,
        alt_ft: 5_000.0,
        vrate_fpm: 0.0,
    }
}

/// Feeds one eastbound report at `t_s`, with a velocity or without.
fn report(t: &mut Tracker, out: &mut TrackOutput, t_s: f64, with_velocity: bool, rng: &mut Rng) {
    let m = measure(
        &frame0(),
        ADDR,
        t_s,
        &eastbound(t_s),
        SIGMA_POS,
        with_velocity.then_some(SIGMA_VEL),
        true,
        rng,
    );
    tracker_update(t, &m, out);
}

/// Whether the newest tick row at or before `t_s` says the speed is not provided.
fn unknown_at(out: &TrackOutput, t_s: f64) -> bool {
    let i = (0..out.t_ns.len())
        .filter(|&i| out.flags[i] & O_TICK != 0 && out.t_ns[i] as f64 / 1e9 <= t_s)
        .next_back()
        .unwrap();
    out.flags[i] & O_VELOCITY_UNKNOWN != 0
}

/// A track whose reports carry no velocity, one every `step_s`, for `reports` reports; ticks run
/// to the last report.
fn position_only(step_s: f64, reports: usize) -> TrackOutput {
    let cfg = config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(5);
    for k in 0..reports {
        let at = k as f64 * step_s;
        report(&mut t, &mut out, at, false, &mut rng);
        tracker_advance(&mut t, (at * 1e9) as i64, &mut out);
    }
    // One more second of ticks, so the row after the last report is there to read.
    let end = (reports - 1) as f64 * step_s + 1.0;
    tracker_advance(&mut t, (end * 1e9) as i64, &mut out);
    out
}

// REQ: OA-TRK-453
#[test]
fn a_track_of_position_only_reports_has_no_speed_until_four_reports_span_ten_seconds() {
    // Reports 2.5 s apart: four span 7.5 s and five span 10 s.
    let out = position_only(2.5, 4);
    assert!(unknown_at(&out, 8.0));
    let out = position_only(2.5, 5);
    assert!(!unknown_at(&out, 11.0));
    // Four reports a second apart span 3 s: not yet; twelve span 11 s.
    let out = position_only(1.0, 4);
    assert!(unknown_at(&out, 4.0));
    let out = position_only(1.0, 12);
    assert!(!unknown_at(&out, 12.0));
}

// REQ: OA-TRK-453
#[test]
fn a_report_with_a_velocity_gives_the_speed_at_once_and_the_filter_state_is_the_same() {
    let cfg = config();
    let (mut with, mut without) = (tracker_new(&cfg).unwrap(), tracker_new(&cfg).unwrap());
    let (mut out_with, mut out_without) =
        (output_new(cfg.out_capacity), output_new(cfg.out_capacity));
    let mut rng = Rng(9);
    for k in 0..3 {
        let at = f64::from(k);
        report(&mut with, &mut out_with, at, true, &mut rng);
        report(&mut without, &mut out_without, at, false, &mut rng);
        tracker_advance(&mut with, (at * 1e9) as i64, &mut out_with);
        tracker_advance(&mut without, (at * 1e9) as i64, &mut out_without);
    }
    assert!(!unknown_at(&out_with, 2.0));
    assert!(unknown_at(&out_without, 2.0));
    // The rows say the same of the filter's own velocity covariance: not a published speed only.
    let last = out_without.t_ns.len() - 1;
    assert!(out_without.vel_cov_m2s2[last][0] > 0.0);
    // A track that began again after it was dropped starts unknown again.
    let mut out = output_new(cfg.out_capacity);
    let mut t = tracker_new(&cfg).unwrap();
    for k in 0..12 {
        let at = f64::from(k);
        report(&mut t, &mut out, at, true, &mut rng);
        tracker_advance(&mut t, (at * 1e9) as i64, &mut out);
    }
    assert!(!unknown_at(&out, 11.0));
    tracker_advance(&mut t, 200 * 1_000_000_000, &mut out);
    for at in [200.0, 201.0] {
        report(&mut t, &mut out, at, false, &mut rng);
        tracker_advance(&mut t, (at * 1e9) as i64, &mut out);
    }
    assert!(unknown_at(&out, 201.0));
}

// REQ: OA-TRK-453
#[test]
fn a_row_with_an_unknown_speed_publishes_the_not_provided_value_for_both_components() {
    use oa_track::published_velocity_mmps;
    assert_eq!(published_velocity_mmps(O_TICK, 5_000, -7), (5_000, -7));
    assert_eq!(
        published_velocity_mmps(O_TICK | O_VELOCITY_UNKNOWN, 5_000, -7),
        (i32::MIN, i32::MIN)
    );
}

/// Velocity reports to 30 s, then silence; after the gap one position of 4 m sigma that is
/// `miss_m` north of the line it was flying (the aircraft turned in the gap), with a velocity or
/// without. Returns the tick rows' unknown flag at 31 s (before the gap), and at 1 s and 6 s
/// after the report that ends the gap.
fn after_a_gap(gap_end: f64, miss_m: f64, with_velocity: bool) -> [bool; 3] {
    let cfg = config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(23);
    for k in 0..=30 {
        report(&mut t, &mut out, f64::from(k), true, &mut rng);
    }
    let late = measure(
        &frame0(),
        ADDR,
        gap_end,
        &Truth {
            n: miss_m,
            ..eastbound(gap_end)
        },
        4.0,
        with_velocity.then_some(SIGMA_VEL),
        true,
        &mut rng,
    );
    tracker_update(&mut t, &late, &mut out);
    for k in 1..=6 {
        let m = measure(
            &frame0(),
            ADDR,
            gap_end + f64::from(k),
            &Truth {
                n: miss_m,
                ..eastbound(gap_end + f64::from(k))
            },
            4.0,
            None,
            true,
            &mut rng,
        );
        tracker_update(&mut t, &m, &mut out);
    }
    tracker_advance(&mut t, ((gap_end + 7.0) * 1e9) as i64, &mut out);
    [30.0, gap_end + 1.0, gap_end + 6.0].map(|at| unknown_at(&out, at))
}

// REQ: OA-TRK-453
#[test]
fn a_track_that_comes_back_after_a_gap_has_no_speed_until_measured_again() {
    // ADD7D2's shape: a gap of 7 s, then one tight position with a large miss. No speed is
    // published for the rows after it until four position reports span ten seconds.
    let [before, soon, later] = after_a_gap(37.0, 400.0, false);
    assert!(!before);
    assert!(soon);
    // Six more position reports a second apart span 6 s: still not enough.
    assert!(later);
}

// REQ: OA-TRK-453
#[test]
fn a_gap_under_the_coast_rule_or_a_velocity_report_after_it_keeps_the_speed() {
    // One second late is within the coast rule: nothing to measure again.
    assert_eq!(after_a_gap(31.0, 0.0, false), [false, false, false]);
    // A report that carries a velocity brings the speed back at once.
    let [_, soon, later] = after_a_gap(37.0, 400.0, true);
    assert!(!soon && !later);
}
