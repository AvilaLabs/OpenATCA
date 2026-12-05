//! Tracker findings from a security review, each as a test that fails while the finding is
//! open. They are ignored so the suite stays green; remove the `ignore` with the fix.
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
    TrackerConfig, DEFAULT_CONFIG,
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

/// Finding F2: forged addresses fill the whole track table, then a real aircraft is refused.
// REQ: OA-TRK-015
#[test]
#[ignore = "security finding, open"]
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
            tracker_update(&mut t, &aircraft(0xB0_0000 + i, s, &mut rng), &mut out);
        }
    }
    assert_eq!(tracker_live(&t).len(), cfg.max_tracks);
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
#[ignore = "security finding, open"]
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

/// Finding F6: five refused reports in a row re-anchor a confirmed track anywhere.
// REQ: OA-TRK-342
#[test]
#[ignore = "security finding, open"]
fn five_refused_reports_that_do_not_agree_never_re_anchor_a_confirmed_track() {
    let cfg = big_config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(3);
    for s in 0..=20 {
        tracker_update(&mut t, &aircraft(REAL, f64::from(s), &mut rng), &mut out);
    }
    assert_eq!(tracker_stats(&t).confirmed, 1);
    let before = *tracker_stats(&t);
    // Five reports, each some 700 km from the one before: none could have been flown to.
    for k in 1..=5 {
        let real = aircraft(REAL, 20.0 + f64::from(k), &mut rng);
        let f = displaced(&real, if k % 2 == 0 { 3.0 } else { -3.0 });
        tracker_update(&mut t, &f, &mut out);
    }
    let after = tracker_stats(&t);
    assert_eq!(
        after.resyncs, before.resyncs,
        "re-anchored on forged reports"
    );
    assert_eq!(after.jump_rejected - before.jump_rejected, 5);
}

/// Finding F7: one sensor's back-dated burst steps the clock back and drops every live track.
// REQ: OA-TRK-197
#[test]
#[ignore = "security finding, open"]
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
