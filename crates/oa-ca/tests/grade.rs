//! The severity grade and the list order of a conflict alert (OA-CA-073) and the test for a pair
//! moving apart (OA-CA-074). Every time and distance is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use core::cmp::Ordering;
use oa_ca::grade::{
    grade_at, grade_now, list_order, list_order_cmp, pair_diverging, Grade, CAUTION_TTL_S,
    GRADE_HOLD_NS, WARNING_TTL_S,
};
use oa_ca::{Alert, CaTrack};

const S: i64 = 1_000_000_000;

fn alert(a: u32, b: u32, start_s: i64, ttl_first: f32, ttl_peak: f32) -> Alert {
    Alert {
        addr_a: a,
        addr_b: b,
        start_ns: start_s * S,
        end_ns: start_s * S,
        peak_ns: start_s * S,
        ttl_first_s: ttl_first,
        ttl_peak_s: ttl_peak,
        h_now_peak_m: 9000.0,
        h_miss_peak_m: 1000.0,
        min_h_miss_m: 1000.0,
        min_v_miss_ft: 0.0,
        h_eff_m: 9260.0,
        v_eff_ft: 1000.0,
        alt_ft: 35_000.0,
        lat_e7: 0,
        lon_e7: 0,
        ticks_conflict: 1,
        ticks_current: 0,
        ticks_unevaluated: 0,
        flags: 0,
        ground_either: 0,
    }
}

fn track(lat: f64, lon: f64, east: f32, north: f32) -> CaTrack {
    CaTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr: 1,
        vel_east_mps: east,
        vel_north_mps: north,
        r95_m: 100.0,
        alt_ft: 35_000.0,
        vrate_fpm: 0.0,
        flags: 0,
        ground: oa_ca::AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
    }
}

// REQ: OA-CA-073
#[test]
fn the_grade_follows_the_time_to_loss_at_the_two_limits() {
    assert_eq!(Grade::of_ttl(0.0), Grade::Warning);
    assert_eq!(Grade::of_ttl(WARNING_TTL_S), Grade::Warning);
    assert_eq!(Grade::of_ttl(WARNING_TTL_S + 0.5), Grade::Caution);
    assert_eq!(Grade::of_ttl(CAUTION_TTL_S), Grade::Caution);
    assert_eq!(Grade::of_ttl(CAUTION_TTL_S + 0.5), Grade::Advisory);
    // A time that is not a number is the least urgent grade, never the most.
    assert_eq!(Grade::of_ttl(f32::NAN), Grade::Advisory);
    assert_eq!(Grade::of_ttl(f32::INFINITY), Grade::Advisory);
    assert!(Grade::Warning > Grade::Caution && Grade::Caution > Grade::Advisory);
}

// REQ: OA-CA-073
#[test]
fn a_grade_never_changes_in_the_first_cycles_of_an_alert() {
    // The alert opens at 100 s with 90 s to loss; the next cycles find the loss 20 s away.
    let mut a = alert(1, 2, 100, 90.0, 90.0);
    let at_open = grade_at(&a, 100 * S);
    assert_eq!(at_open, Grade::Advisory);
    a.ttl_peak_s = 20.0;
    for t in [100 * S, 105 * S, 111 * S, 100 * S + GRADE_HOLD_NS - 1] {
        assert_eq!(grade_at(&a, t), at_open, "at {t}");
    }
    // After the hold the grade takes the sooner loss.
    assert_eq!(grade_at(&a, 100 * S + GRADE_HOLD_NS), Grade::Warning);
}

// REQ: OA-CA-073
#[test]
fn a_grade_never_falls_while_the_alert_is_open() {
    let mut a = alert(1, 2, 0, 50.0, 50.0);
    let mut last = Grade::Advisory;
    // The peak only ever gets sooner; whatever the first time was, the grade never drops.
    for (step, peak) in [50.0f32, 40.0, 25.0, 25.0, 10.0, 0.0]
        .into_iter()
        .enumerate()
    {
        a.ttl_peak_s = peak;
        let g = grade_at(&a, (step as i64 + 1) * 10 * S);
        assert!(g >= last, "step {step}");
        last = g;
    }
    assert_eq!(last, Grade::Warning);
    // An alert that opened at Warning stays there however late the clock reads.
    let w = alert(1, 2, 0, 5.0, 5.0);
    assert_eq!(grade_at(&w, 0), Grade::Warning);
    assert_eq!(grade_at(&w, 3_600 * S), Grade::Warning);
}

// REQ: OA-CA-073
#[test]
fn the_list_is_ordered_by_grade_then_time_to_loss_then_time_open() {
    let mut v = vec![
        alert(9, 10, 900, 70.0, 70.0), // advisory, open 100 s
        alert(1, 2, 990, 20.0, 20.0),  // warning, 20 s
        alert(3, 4, 950, 20.0, 20.0),  // warning, 20 s, open longer: before 1/2
        alert(5, 6, 980, 5.0, 5.0),    // warning, 5 s: first of all
        alert(7, 8, 800, 45.0, 45.0),  // caution
    ];
    v.iter_mut().for_each(|a| a.end_ns = 1_000 * S);
    v.sort_by(list_order);
    let pairs: Vec<(u32, u32)> = v.iter().map(|a| (a.addr_a, a.addr_b)).collect();
    assert_eq!(pairs, [(5, 6), (3, 4), (1, 2), (7, 8), (9, 10)]);
    // Equal alerts keep one order by address, whichever way they are compared.
    let (p, q) = (alert(1, 2, 0, 20.0, 20.0), alert(1, 3, 0, 20.0, 20.0));
    assert_eq!(list_order(&p, &q), Ordering::Less);
    assert_eq!(list_order(&q, &p), Ordering::Greater);
    assert_eq!(list_order(&p, &p), Ordering::Equal);
}

// REQ: OA-CA-073
#[test]
fn a_time_that_is_not_a_number_sorts_last_in_its_grade() {
    let nan = alert(1, 2, 0, f32::NAN, f32::NAN);
    let late = alert(3, 4, 50, 80.0, 80.0);
    assert_eq!(list_order(&late, &nan), Ordering::Less);
    // Without the address tie-break two alerts alike in grade, time and start are equal.
    let (p, q) = (alert(1, 2, 0, 20.0, 20.0), alert(1, 3, 0, 20.0, 20.0));
    assert_eq!(list_order_cmp(&p, &q), Ordering::Equal);
    // The grade of a listed alert is the grade at its own last cycle.
    let mut open = alert(1, 2, 0, 90.0, 20.0);
    open.end_ns = 5 * S;
    assert_eq!(grade_now(&open), Grade::Advisory);
    open.end_ns = 30 * S;
    assert_eq!(grade_now(&open), Grade::Warning);
}

// REQ: OA-CA-073
#[test]
fn the_tags_words_and_marks_differ_by_grade() {
    let all = [Grade::Advisory, Grade::Caution, Grade::Warning];
    for (n, g) in all.iter().enumerate() {
        assert_eq!(usize::from(g.rank()), n + 1);
        assert!(g.word().len() <= 4);
        assert!(g.tag().starts_with("CA"));
        assert_eq!(g.tag().len(), 2 + g.marks().len());
        for h in &all[..n] {
            assert_ne!(g.tag(), h.tag());
            assert_ne!(g.word(), h.word());
        }
    }
}

// REQ: OA-CA-074
#[test]
fn a_pair_moving_apart_is_diverging_and_a_pair_closing_is_not() {
    // B is 10 km east of A. A flies east at 250 m/s and B west at 250 m/s: closing.
    let lon_10km = 10_000.0 / (111_194.9 * std::f64::consts::FRAC_1_SQRT_2);
    let (a, b) = (
        track(45.0, 0.0, 250.0, 0.0),
        track(45.0, lon_10km, -250.0, 0.0),
    );
    assert!(!pair_diverging(&a, &b));
    // The same two with the directions reversed are moving apart.
    let (a, b) = (
        track(45.0, 0.0, -250.0, 0.0),
        track(45.0, lon_10km, 250.0, 0.0),
    );
    assert!(pair_diverging(&a, &b));
    // Two on one velocity keep their distance: no closing, so no reason to sound.
    let (a, b) = (
        track(45.0, 0.0, 200.0, 0.0),
        track(45.0, lon_10km, 200.0, 0.0),
    );
    assert!(pair_diverging(&a, &b));
    // Crossing tracks that are still closing are not diverging; the same crossing after the
    // closest approach is.
    let (a, b) = (track(45.0, 0.0, 0.0, 250.0), track(45.1, 0.1, 250.0, 0.0));
    assert!(!pair_diverging(&a, &b));
    let (a, b) = (track(45.2, 0.0, 0.0, 250.0), track(45.1, 0.1, 250.0, 0.0));
    assert!(pair_diverging(&a, &b));
}

// REQ: OA-CA-074
#[test]
fn the_test_for_diverging_takes_the_short_way_over_the_antimeridian() {
    // 100 km apart over the antimeridian, closing: east of 179.8 and west of -179.8.
    let (a, b) = (
        track(0.0, 179.9, 100.0, 0.0),
        track(0.0, -179.9, -100.0, 0.0),
    );
    assert!(!pair_diverging(&a, &b));
    let (a, b) = (
        track(0.0, 179.9, -100.0, 0.0),
        track(0.0, -179.9, 100.0, 0.0),
    );
    assert!(pair_diverging(&a, &b));
}
