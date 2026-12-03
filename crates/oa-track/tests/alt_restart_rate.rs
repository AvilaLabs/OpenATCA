//! The altitude restart on the reported rate (`alt_restart_on_rate`) through the whole tracker:
//! a late report is re-filtered to the in-order state with the rule on, and with the rule on
//! nothing changes for a flight where it does not fire.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{tracker_stats, Measurement, TrackOutput, TrackerConfig, DEFAULT_CONFIG};

const ADDR: u32 = 0xA0_4321;
/// Seconds between reports.
const SCAN_S: i64 = 5;
/// The climb starts this long after the 100 s report: 0.5 s into the interval.
const CLIMB_START_S: f64 = 100.5;

fn config(on: bool) -> TrackerConfig {
    TrackerConfig {
        alt_restart_on_rate: on,
        ..big_config()
    }
}

/// ADS-B reports every 5 s from 0 to 200 s of an aircraft level at 20,000 ft that climbs at
/// `rate_fpm` from `CLIMB_START_S` (the rate is reported from then on).
fn reports(rate_fpm: f64) -> Vec<Measurement> {
    let mut rng = Rng(11);
    (0..=200 / SCAN_S)
        .map(|k| {
            let t = (k * SCAN_S) as f64;
            let climbing = t > CLIMB_START_S;
            let tr = Truth {
                e: 200.0 * t,
                n: 0.0,
                ve: 200.0,
                vn: 0.0,
                alt_ft: 20_000.0 + rate_fpm / 60.0 * (t - CLIMB_START_S).max(0.0),
                vrate_fpm: if climbing { rate_fpm } else { 0.0 },
            };
            measure(
                &frame0(),
                ADDR,
                t,
                &tr,
                SIGMA_POS,
                Some(SIGMA_VEL),
                true,
                &mut rng,
            )
        })
        .collect()
}

/// The altitude, rate and rate variance of every row from `from_s` on, as bits.
fn tail(o: &TrackOutput, from_s: i64) -> Vec<(i64, u32, u32, u32)> {
    (0..o.t_ns.len())
        .filter(|&i| o.t_ns[i] >= from_s * 1_000_000_000)
        .map(|i| {
            (
                o.t_ns[i],
                o.alt_ft[i].to_bits(),
                o.vrate_fpm[i].to_bits(),
                o.vrate_var_fps2[i].to_bits(),
            )
        })
        .collect()
}

// The 105 s report is refused with the rule off (the climb began 0.5 s after the 100 s report,
// 3,000 fpm), and restarts the filter with it on: the rows then follow the climb.
#[test]
fn the_rule_restarts_the_altitude_at_the_first_refused_report_of_a_climb() {
    let ms = reports(3_000.0);
    let (t_off, out_off) = run(&config(false), &ms, 200.0);
    let (_, out_on) = run(&config(true), &ms, 200.0);
    assert!(tracker_stats(&t_off).alt_rejected >= 1);
    // The row at the 105 s report: 225 ft above the level, within a few feet of it with the
    // rule on, still near the level with it off.
    let at = |o: &TrackOutput| {
        let i = (0..o.t_ns.len())
            .find(|&i| o.t_ns[i] == 105_000_000_000)
            .unwrap();
        o.alt_ft[i]
    };
    assert!((at(&out_on) - 20_225.0).abs() < 30.0, "{}", at(&out_on));
    assert!(at(&out_off) < 20_100.0, "{}", at(&out_off));
}

// A report that arrives after the one that followed it is applied at its place in time, and the
// rule decides from the stored state and the report alone: with the rule on the final rows are
// those of the in-order run, bit for bit. (With it off they are not, in this run: the late
// replay keeps the live run of refused altitudes, which differs there. That is the existing
// behaviour and the rule, which ends the run, does not change it.)
// REQ: OA-TRK-009
#[test]
fn a_late_report_is_refiltered_to_the_in_order_state_with_the_rule_on() {
    let ms = reports(3_000.0);
    let i105 = ms.iter().position(|m| m.toa_ns == 105_000_000_000).unwrap();
    let (_, in_order) = run(&config(true), &ms, 200.0);
    // 110 s arrives before 105 s.
    let mut swapped = ms.clone();
    swapped.swap(i105, i105 + 1);
    let (t, late) = run(&config(true), &swapped, 200.0);
    let s = tracker_stats(&t);
    assert_eq!((s.refiltered, s.replayed), (1, 1));
    assert_eq!(s.late_window + s.late_ring + s.duplicates, 0);
    let want = tail(&in_order, 120);
    assert!(want.len() > 20);
    assert_eq!(tail(&late, 120), want);
    // The rule matters in this run: the rows differ between on and off.
    let (_, off) = run(&config(false), &ms, 200.0);
    assert_ne!(tail(&in_order, 105), tail(&off, 105));
}

// A flight with no refused altitude, level and then a 1,000 fpm climb the tracker follows by
// itself: every row is the same with the rule on and off.
#[test]
fn with_no_refused_altitude_the_rule_changes_no_row() {
    let ms = reports(1_000.0);
    let (t_off, off) = run(&config(false), &ms, 200.0);
    let (_, on) = run(&config(true), &ms, 200.0);
    assert_eq!(tracker_stats(&t_off).alt_rejected, 0);
    assert_eq!(tail(&off, 0), tail(&on, 0));
    assert_eq!(off.lat_e7, on.lat_e7);
    assert_eq!(
        config(false).alt_restart_on_rate,
        DEFAULT_CONFIG.alt_restart_on_rate
    );
}
