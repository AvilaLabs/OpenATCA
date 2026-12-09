//! Tracker findings from a security review, each as a test that fails while the finding is
//! open. A finding still open is ignored so the suite stays green; the `ignore` goes with the fix.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_len, output_new, tracker_live, tracker_moves_active, tracker_new, tracker_stats,
    tracker_update, Measurement, TrackerConfig, DEFAULT_CONFIG, M_CORROBORATED, M_HAS_VEL,
    O_MOVE_UNCONFIRMED,
};

const S: i64 = 1_000_000_000;
const REAL: u32 = 0xA0_0001;

fn aircraft(addr: u32, t_s: f64, rng: &mut Rng) -> Measurement {
    let man = Manoeuvre::straight(200.0, 45.0);
    measure(
        &frame0(),
        addr,
        t_s,
        &man.at(t_s, 0.0, 0.0),
        SIGMA_POS,
        Some(SIGMA_VEL),
        true,
        rng,
    )
}

/// `m` moved by `d_lat_deg` degrees of latitude.
fn displaced(m: &Measurement, d_lat_deg: f64) -> Measurement {
    let mut f = *m;
    f.lat_e7 += (d_lat_deg * 1.0e7) as i32;
    f
}

/// Finding F2, closed by OA-TRK-450: forged addresses (nothing backs them) cannot fill the table.
/// 4,096 forged addresses with two reports each are offered; they take the table down to the reserve
/// of 512 places, the rest are refused and counted, and a real aircraft that a flight plan backs is
/// taken and confirmed. An unbacked real newcomer shares the pool with the forged ones; that limit is
/// measured in `crates/oa-track-core/tests/flood_bound.rs`.
// REQ: OA-TRK-015, OA-TRK-450
#[test]
fn forged_addresses_cannot_lock_a_real_aircraft_out_of_the_table() {
    let cfg = TrackerConfig {
        out_capacity: 1 << 16,
        log_capacity: 1024,
        ..DEFAULT_CONFIG
    };
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(5);
    for i in 0..cfg.max_tracks as u32 {
        for s in [0.0, 1.0] {
            let mut forged = aircraft(0xB0_0000 + i, s, &mut rng);
            forged.flags &= !M_CORROBORATED;
            tracker_update(&mut t, &forged, &mut out);
        }
    }
    let st = tracker_stats(&t);
    // The tracker is new, so the 120 s without a bucket apply and forged pairs confirm: they stop at
    // the reserve of 512 places that only backed aircraft may use.
    assert!(
        tracker_live(&t).len() + 512 <= cfg.max_tracks,
        "{} forged tracks held",
        tracker_live(&t).len()
    );
    assert!(st.pool_refused > 0);
    for s in 2..8 {
        tracker_update(&mut t, &aircraft(REAL, f64::from(s), &mut rng), &mut out);
    }
    let st = tracker_stats(&t);
    assert_eq!(
        st.capacity_refused, 0,
        "real reports refused for want of a slot"
    );
    assert!(tracker_live(&t).iter().any(|l| l.0 == REAL));
}

/// Finding F5: forged reports under a real address keep its tentative track restarting.
// REQ: OA-TRK-011
#[test]
fn forged_reports_under_a_real_address_cannot_keep_it_from_confirming() {
    let cfg = big_config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(9);
    let mut ms = Vec::new();
    for k in 0..20 {
        let t0 = f64::from(k) * 0.5;
        let real = aircraft(REAL, t0, &mut rng);
        ms.push(real);
        for j in 1..=4 {
            let mut f = displaced(&real, if (k + j) % 2 == 0 { 3.0 } else { -3.0 });
            f.toa_ns += i64::from(j) * 100_000_000;
            ms.push(f);
        }
    }
    ms.sort_by_key(|m| m.toa_ns);
    for m in &ms {
        tracker_update(&mut t, m, &mut out);
    }
    let st = tracker_stats(&t);
    // Either the aircraft is confirmed, or the refusals that kept it hidden are counted as
    // window expiries (which the session reports as tracks not shown).
    assert!(
        st.confirmed > 0 || st.init_window_expired > 0,
        "never confirmed, restarted {} times, nothing counted as not shown",
        st.init_implausible
    );
}

/// Finding F6: five refused reports in a row that the aircraft could not have flown to restart a
/// confirmed track, which is then held as an unconfirmed move and rolled back by the old path.
// REQ: OA-TRK-342
#[test]
fn five_refused_reports_that_do_not_agree_hold_the_restarted_track_as_a_move() {
    let cfg = big_config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(3);
    for s in 0..=20 {
        tracker_update(&mut t, &aircraft(REAL, f64::from(s), &mut rng), &mut out);
    }
    assert_eq!(tracker_stats(&t).confirmed, 1);
    let before = *tracker_stats(&t);
    assert_eq!(tracker_moves_active(&t), 0);
    // Five reports, each some 700 km from the one before: none could have been flown to.
    for k in 1..=5 {
        let real = aircraft(REAL, 20.0 + f64::from(k), &mut rng);
        let f = displaced(&real, if k % 2 == 0 { 3.0 } else { -3.0 });
        tracker_update(&mut t, &f, &mut out);
        let st = tracker_stats(&t);
        if k < 5 {
            assert_eq!((st.resyncs, st.moves_unconfirmed), (0, 0));
        } else {
            assert_eq!(st.resyncs - before.resyncs, 1);
            assert_eq!(st.moves_unconfirmed - before.moves_unconfirmed, 1);
        }
    }
    assert_eq!(tracker_moves_active(&t), 1);
    let last = output_len(&out) - 1;
    assert_ne!(out.flags[last] & O_MOVE_UNCONFIRMED, 0);
    // The aircraft's own reports: the first is the old path's vote, the second rolls the move back.
    for s in [26.0, 28.0] {
        tracker_update(&mut t, &aircraft(REAL, s, &mut rng), &mut out);
    }
    let st = tracker_stats(&t);
    assert_eq!(st.moves_rolled_back - before.moves_rolled_back, 1);
    assert_eq!(tracker_moves_active(&t), 0);
    let last = output_len(&out) - 1;
    assert_eq!(out.flags[last] & O_MOVE_UNCONFIRMED, 0);
    let man = Manoeuvre::straight(200.0, 45.0).at(28.0, 0.0, 0.0);
    assert!(pos_err(&frame0(), &out, last, &man) < 500.0);
}

/// A restart after five refusals at a report the aircraft could have flown to since its last
/// applied report (a long gap) is not held as a move.
// REQ: OA-TRK-342
#[test]
fn five_refused_reports_that_are_possible_after_the_last_applied_one_restart_unmarked() {
    let cfg = big_config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(3);
    for s in 0..=20 {
        tracker_update(&mut t, &aircraft(REAL, f64::from(s), &mut rng), &mut out);
    }
    let before = *tracker_stats(&t);
    // 20 s on, five reports 6 km north or south of the track, 12 km from each other in 1 s: the
    // gate refuses them, no two agree, each is within reach of the last applied report.
    for k in 0..5 {
        let real = aircraft(REAL, 28.0 + f64::from(k), &mut rng);
        let mut f = displaced(&real, if k % 2 == 0 { 0.036 } else { -0.036 });
        // No velocity: the speed rule judges the displacement alone.
        f.flags &= !M_HAS_VEL;
        tracker_update(&mut t, &f, &mut out);
    }
    let st = tracker_stats(&t);
    assert_eq!(st.resyncs - before.resyncs, 1);
    assert_eq!(st.moves_unconfirmed, before.moves_unconfirmed);
    assert_eq!(tracker_moves_active(&t), 0);
}

/// Finding F7: one sensor's back-dated burst steps the clock back and drops every live track.
// REQ: OA-TRK-197
#[test]
fn one_sensors_back_dated_burst_does_not_step_the_clock_back() {
    let mut t = tracker_new(&big_config()).unwrap();
    let mut out = output_new(1 << 20);
    let mut rng = Rng(7);
    // Six aircraft on sensors 1 and 2, the clock at 30 s.
    for s in 0..=30 {
        for a in 0..6u32 {
            let man = Manoeuvre::straight(200.0, 45.0);
            let mut m = measure(
                &frame0(),
                0xA0_0000 + a,
                f64::from(s),
                &man.at(f64::from(s), f64::from(a) * 5000.0, 0.0),
                SIGMA_POS,
                Some(SIGMA_VEL),
                false,
                &mut rng,
            );
            m.sensor = 1 + ((s as u32 + a) % 2) as u16;
            tracker_update(&mut t, &m, &mut out);
        }
    }
    assert_eq!(tracker_live(&t).len(), 6);
    // Six records from one other sensor, three addresses, 10 s of span, all older than the
    // out-of-order window.
    for k in 0..6u32 {
        let mut m = aircraft(0xA0_0000 + k % 3, f64::from(k) * 2.0, &mut rng);
        m.sensor = 9;
        tracker_update(&mut t, &m, &mut out);
    }
    assert_eq!(tracker_stats(&t).time_steps_back, 0);
    assert_eq!(tracker_live(&t).len(), 6);
    assert!(tracker_live(&t).iter().all(|l| l.1 >= 30 * S));
}
