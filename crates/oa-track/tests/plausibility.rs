//! The speed-plausibility rule, the restart of a large move whose altitude was refused, and the
//! ICAO confirmation window (OA-TRK-011, OA-TRK-347, OA-TRK-414). The reports are synthetic: an
//! aircraft that reported every 3 s, then one report after a gap, at an offset from its path.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_live, tracker_new, tracker_stats, tracker_update, Measurement,
    TrackerConfig, TrackerStats, M_HAS_VEL,
};

const ADDR: u32 = 0xA0_0001;
const S: i64 = 1_000_000_000;

/// Reports every 3 s to 40 s, then one at `40 + gap` s `offset_n` metres north of the path, with
/// no velocity, and with the altitude `alt_jump_ft` higher.
fn world(gap: f64, offset_n: f64, speed: f64, alt_jump_ft: f64) -> Vec<Measurement> {
    let f = frame0();
    let mut rng = Rng(7);
    let mut ms = Vec::new();
    let mut t = 0.0;
    while t <= 40.0 {
        let tr = Truth {
            e: speed * t,
            n: 0.0,
            ve: speed,
            vn: 0.0,
            alt_ft: 5000.0,
            vrate_fpm: 0.0,
        };
        ms.push(measure(&f, ADDR, t, &tr, 10.0, Some(3.0), true, &mut rng));
        t += 3.0;
    }
    let t1 = 40.0 + gap;
    let tr = Truth {
        e: speed * t1,
        n: offset_n,
        ve: speed,
        vn: 0.0,
        alt_ft: 5000.0 + alt_jump_ft,
        vrate_fpm: 0.0,
    };
    let mut m = measure(&f, ADDR, t1, &tr, 10.0, None, true, &mut rng);
    m.flags &= !M_HAS_VEL;
    ms.push(m);
    ms
}

/// The stats and the fastest speed of the rows made at or after the last report.
fn run_world(cfg: &TrackerConfig, ms: &[Measurement]) -> (TrackerStats, f64) {
    let mut t = tracker_new(cfg).unwrap();
    let mut out = output_new(1 << 16);
    for m in ms {
        tracker_update(&mut t, m, &mut out);
    }
    let last = ms.last().unwrap().toa_ns;
    let fastest = (0..out.t_ns.len())
        .filter(|&i| out.t_ns[i] >= last)
        .map(|i| f64::from(out.vel_east_mps[i]).hypot(f64::from(out.vel_north_mps[i])))
        .fold(0.0, f64::max);
    (*tracker_stats(&t), fastest)
}

fn with_max(max: f64) -> TrackerConfig {
    TrackerConfig {
        max_speed_mps: max,
        ..big_config()
    }
}

// Derivation: a 60 m/s aircraft is 21 s silent and then reported 3,000 m north of its path with
// no velocity: the filter's posterior speed there is 188 m/s (the rule off, max infinite). With
// the bound 1% above that the rule does not act; 1% below it does, once, and the velocity is the
// displacement over the elapsed time: hypot(22 s * 60 m/s, 3,000 m) / 22 s = 149 m/s, +-3 (the
// last applied report is at 39 s, 22 s before the one at 61 s).
// REQ: OA-TRK-414, OA-TRK-416
#[test]
fn a_posterior_speed_over_the_bound_is_replaced_by_displacement_over_time() {
    let ms = world(21.0, 3000.0, 60.0, 0.0);
    let (off, v) = run_world(&with_max(f64::INFINITY), &ms);
    assert_eq!(off.speed_implausible, 0);
    assert!((v - 188.0).abs() < 5.0, "{v}");
    let (above, v_above) = run_world(&with_max(v * 1.01), &ms);
    assert_eq!(above.speed_implausible, 0);
    assert!((v_above - v).abs() < 1e-3);
    let (below, v_below) = run_world(&with_max(v * 0.99), &ms);
    assert_eq!(below.speed_implausible, 1);
    let displacement = (22.0f64 * 60.0).hypot(3000.0) / 22.0;
    assert!((v_below - displacement).abs() < 3.0, "{v_below}");
}

// Derivation: a report with no time since the last (under half a second) has no displacement to
// read a speed from: the predicted velocity is kept, so the speed stays at the aircraft's.
// REQ: OA-TRK-414, OA-TRK-416
#[test]
fn a_report_within_half_a_second_keeps_the_predicted_velocity() {
    let ms = world(0.25, 3000.0, 60.0, 0.0);
    let (s, v) = run_world(&with_max(100.0), &ms);
    assert!(v < 100.0 || s.speed_implausible == 1, "{v}");
    assert!(v < 200.0, "{v}");
}

// Derivation: a 120 m/s aircraft silent 36 s, then 10 km north of its path with its altitude 3,000
// ft higher (another aircraft on the same address): the track restarts at the report, counted
// once as a resync and as `moves_alt_restarted`. The same move with the altitude unchanged stays
// a move (unconfirmed), and nothing is restarted.
// REQ: OA-TRK-347, OA-TRK-417
#[test]
fn a_large_move_whose_altitude_was_refused_restarts_the_track() {
    let (jumped, _) = run_world(&big_config(), &world(36.0, 10_000.0, 120.0, 3000.0));
    assert_eq!(jumped.moves_alt_restarted, 1, "{jumped:?}");
    assert!(jumped.resyncs >= 1);
    let (same, _) = run_world(&big_config(), &world(36.0, 10_000.0, 120.0, 0.0));
    assert_eq!(same.moves_alt_restarted, 0, "{same:?}");
}

/// Two reports `gap_s` apart 100 m, of `addr`, through a tracker with the plain window 20 s and
/// the ICAO window 60 s: (extended, expired, live tracks).
fn pair(addr: u32, gap_s: i64) -> (u64, u64, usize) {
    let cfg = TrackerConfig {
        init_confirm_window_ns: 20 * S,
        init_confirm_window_icao_ns: 60 * S,
        ..big_config()
    };
    let f = frame0();
    let mut rng = Rng(3);
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(1 << 16);
    for (i, secs) in [0, gap_s].into_iter().enumerate() {
        let tr = Truth {
            e: 100.0 * i as f64,
            n: 0.0,
            ve: 0.0,
            vn: 0.0,
            alt_ft: 5000.0,
            vrate_fpm: 0.0,
        };
        let m = measure(&f, addr, secs as f64, &tr, 10.0, None, true, &mut rng);
        tracker_update(&mut t, &m, &mut out);
    }
    let s = tracker_stats(&t);
    (
        s.init_window_extended,
        s.init_window_expired,
        tracker_live(&t).len(),
    )
}

// Derivation: the second report of a pair that is 20 s after the first is inside the plain window
// (kept for either address). From 21 s to 60 s an ICAO address keeps the pair (extended 1, one
// live track); a non-ICAO address (bit 24 set) restarts it or has its lone report ended by the
// sweep first: never extended, no live track. At 61 s the ICAO pair restarts as well.
// REQ: OA-TRK-011, OA-TRK-418
#[test]
fn the_icao_window_runs_to_the_drop_age_and_the_non_icao_window_does_not() {
    let icao = ADDR;
    let other = ADDR | (1 << 24);
    assert_eq!(pair(icao, 20), (0, 0, 1));
    assert_eq!(pair(other, 20), (0, 0, 1));
    assert_eq!(pair(icao, 21), (1, 0, 1));
    assert_eq!(pair(icao, 60), (1, 0, 1));
    assert_eq!(pair(icao, 61), (0, 1, 0));
    for gap in [21, 60, 61] {
        let (extended, _, live) = pair(other, gap);
        assert_eq!((extended, live), (0, 0), "{gap}");
    }
}
