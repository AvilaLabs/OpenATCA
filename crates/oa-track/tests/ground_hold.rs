//! A track held on the ground (OA-TRK-454).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_clear, output_new, tracker_advance, tracker_hold_on_ground, tracker_new, tracker_update,
    TrackOutput, Tracker, TrackerConfig, O_TICK,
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

/// A track at 100 m/s eastbound with velocity reports for 20 s, then ticks to 40 s; held on the
/// ground at 20 s when `hold`. Returns the east position of the 40 s row and its speed.
fn run_hold(hold: bool) -> (f64, f64) {
    let cfg = config();
    let f = frame0();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(21);
    for k in 0..=20 {
        report(&mut t, &mut out, f64::from(k), true, &mut rng);
    }
    if hold {
        assert!(tracker_hold_on_ground(&mut t, ADDR, 20_000_000_000));
    }
    output_clear(&mut out);
    tracker_advance(&mut t, 40 * 1_000_000_000, &mut out);
    let i = (0..out.t_ns.len())
        .filter(|&i| out.flags[i] & O_TICK != 0)
        .next_back()
        .unwrap();
    assert_eq!(out.t_ns[i], 40_000_000_000);
    let (e, _) = oa_geo::aeqd::project(
        &f,
        f64::from(out.lat_e7[i]) / 1.0e7,
        f64::from(out.lon_e7[i]) / 1.0e7,
    );
    let speed = f64::from(out.vel_east_mps[i]).hypot(f64::from(out.vel_north_mps[i]));
    (e, speed)
}

// REQ: OA-TRK-454
#[test]
fn a_track_held_on_the_ground_stops_where_it_was_instead_of_flying_on() {
    let (flown, flown_speed) = run_hold(false);
    let (held, held_speed) = run_hold(true);
    // Unheld it carries on at 100 m/s for 20 s: about 4,000 m, 2,000 m on from where it was.
    assert!(
        flown > 3_800.0 && flown_speed > 90.0,
        "{flown} {flown_speed}"
    );
    // Held, it stays within the position's uncertainty of where it was at 20 s.
    assert!((held - 2_000.0).abs() < 100.0, "{held}");
    assert!(held_speed < 1.0, "{held_speed}");
}

// REQ: OA-TRK-454
#[test]
fn only_a_confirmed_track_can_be_held_and_a_time_before_the_filters_holds_it_where_it_is() {
    let cfg = config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(2);
    // No track, then a first report that is not yet a confirmed track.
    assert!(!tracker_hold_on_ground(&mut t, ADDR, 1_000_000_000));
    report(&mut t, &mut out, 0.0, true, &mut rng);
    assert!(!tracker_hold_on_ground(&mut t, ADDR, 1_000_000_000));
    report(&mut t, &mut out, 1.0, true, &mut rng);
    assert!(tracker_hold_on_ground(&mut t, ADDR, 0));
    tracker_advance(&mut t, 5_000_000_000, &mut out);
    let last = out.t_ns.len() - 1;
    assert!(f64::from(out.vel_east_mps[last]).abs() < 1.0);
}
