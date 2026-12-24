//! The severity grade and the list order of a conflict alert (OA-CA-074) and the test for a pair
//! moving apart (OA-CA-075). Every time and distance is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use core::cmp::Ordering;
use oa_ca::grade::{
    grade_at, grade_now, list_order, list_order_cmp, pair_diverging, Grade, CAUTION_TTL_S,
    WARNING_TTL_S,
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
        later_ds: 0,
        area_shown: 0,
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
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

// REQ: OA-CA-074
#[test]
fn the_grade_follows_the_time_to_loss_at_the_two_limits() {
    assert_eq!(Grade::of_ttl(0.0), Grade::Warning);
    assert_eq!(Grade::of_ttl(WARNING_TTL_S), Grade::Warning);
    assert_eq!(Grade::of_ttl(WARNING_TTL_S + 0.5), Grade::Caution);
    assert_eq!(Grade::of_ttl(CAUTION_TTL_S), Grade::Caution);
    assert_eq!(Grade::of_ttl(CAUTION_TTL_S + 0.5), Grade::Advisory);
    // A time that is not a number is the most urgent grade, never the least.
    assert_eq!(Grade::of_ttl(f32::NAN), Grade::Warning);
    assert_eq!(Grade::of_ttl(f32::INFINITY), Grade::Advisory);
    assert!(Grade::Warning > Grade::Caution && Grade::Caution > Grade::Advisory);
}

// REQ: OA-CA-074
#[test]
fn a_grade_rises_in_the_cycle_that_finds_the_loss_sooner() {
    // The alert opens at 100 s with 90 s to loss; the next cycle, 1 s on, finds the loss 5 s away.
    let mut a = alert(1, 2, 100, 90.0, 90.0);
    assert_eq!(grade_at(&a), Grade::Advisory);
    a.ttl_peak_s = 5.0;
    a.end_ns = 101 * S;
    assert_eq!(grade_at(&a), Grade::Warning);
    assert_eq!(grade_now(&a), Grade::Warning);
}

// REQ: OA-CA-074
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
        let g = grade_at(&a);
        assert!(g >= last, "step {step}");
        last = g;
    }
    assert_eq!(last, Grade::Warning);
    // An alert that opened at Warning stays there.
    let w = alert(1, 2, 0, 5.0, 5.0);
    assert_eq!(grade_at(&w), Grade::Warning);
}

// REQ: OA-CA-074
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

// REQ: OA-CA-074
#[test]
fn a_time_that_is_not_a_number_grades_warning_and_sorts_first_in_its_grade() {
    let nan = alert(1, 2, 0, f32::NAN, f32::NAN);
    let soon = alert(3, 4, 50, 5.0, 5.0);
    let late = alert(5, 6, 50, 80.0, 80.0);
    assert_eq!(grade_now(&nan), Grade::Warning);
    assert_eq!(list_order(&nan, &soon), Ordering::Less);
    assert_eq!(list_order(&nan, &late), Ordering::Less);
    // Either time alone not a number is the same.
    let half = alert(7, 8, 0, 90.0, f32::NAN);
    assert_eq!(grade_now(&half), Grade::Warning);
    assert_eq!(list_order(&half, &soon), Ordering::Less);
    let first = alert(7, 8, 0, f32::NAN, 25.0);
    assert_eq!(grade_now(&first), Grade::Warning);
    assert_eq!(list_order(&first, &soon), Ordering::Less);
    // Without the address tie-break two alerts alike in grade, time and start are equal.
    let (p, q) = (alert(1, 2, 0, 20.0, 20.0), alert(1, 3, 0, 20.0, 20.0));
    assert_eq!(list_order_cmp(&p, &q), Ordering::Equal);
    // The grade of a listed alert follows its most urgent prediction.
    let open = alert(1, 2, 0, 90.0, 20.0);
    assert_eq!(grade_now(&open), Grade::Warning);
}

// REQ: OA-CA-074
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

// REQ: OA-CA-075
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
    // Two on one velocity keep their distance. They are not opening, so a pair of them inside the
    // minima is a standing loss, and the alert sounds.
    let (a, b) = (
        track(45.0, 0.0, 200.0, 0.0),
        track(45.0, lon_10km, 200.0, 0.0),
    );
    assert!(!pair_diverging(&a, &b));
    // Crossing tracks that are still closing are not diverging; the same crossing after the
    // closest approach is.
    let (a, b) = (track(45.0, 0.0, 0.0, 250.0), track(45.1, 0.1, 250.0, 0.0));
    assert!(!pair_diverging(&a, &b));
    let (a, b) = (track(45.2, 0.0, 0.0, 250.0), track(45.1, 0.1, 250.0, 0.0));
    assert!(pair_diverging(&a, &b));
}

// REQ: OA-CA-075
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
    // The same pair named the other way round reads the same.
    assert!(pair_diverging(&b, &a));
    let (a, b) = (
        track(0.0, -179.9, -100.0, 0.0),
        track(0.0, 179.9, 100.0, 0.0),
    );
    assert!(!pair_diverging(&a, &b));
}

/// `track` at an altitude and a vertical rate.
fn climbing(mut t: CaTrack, alt_ft: f32, vrate_fpm: f32) -> CaTrack {
    t.alt_ft = alt_ft;
    t.vrate_fpm = vrate_fpm;
    t
}

// Derivation: B is 10 km east of A and both fly apart horizontally (A west, B east, 250 m/s each).
// Level at 35,000 ft, or at 34,000 and 35,000 ft, the vertical separation is not shrinking: diverging.
// B 1,000 ft above A and descending at 1,000 ft/min against A level: the 1,000 ft closes at 1,000
// ft/min, so the pair is not diverging whatever it does horizontally. The same B climbing is opening
// vertically as well: diverging. A below B and climbing at it is closing: not diverging.
// REQ: OA-CA-083
#[test]
fn a_pair_closing_vertically_is_not_diverging_whatever_it_does_horizontally() {
    let lon_10km = 10_000.0 / (111_194.9 * std::f64::consts::FRAC_1_SQRT_2);
    let apart = |a_alt, a_rate, b_alt, b_rate| {
        (
            climbing(track(45.0, 0.0, -250.0, 0.0), a_alt, a_rate),
            climbing(track(45.0, lon_10km, 250.0, 0.0), b_alt, b_rate),
        )
    };
    let (a, b) = apart(35_000.0, 0.0, 35_000.0, 0.0);
    assert!(pair_diverging(&a, &b), "level at one altitude");
    let (a, b) = apart(34_000.0, 0.0, 35_000.0, 0.0);
    assert!(pair_diverging(&a, &b), "level, apart in altitude");
    let (a, b) = apart(34_000.0, 0.0, 35_000.0, -1_000.0);
    assert!(
        !pair_diverging(&a, &b),
        "the upper one descending to the lower"
    );
    let (a, b) = apart(34_000.0, 0.0, 35_000.0, 1_000.0);
    assert!(pair_diverging(&a, &b), "the upper one climbing away");
    let (a, b) = apart(34_000.0, 1_000.0, 35_000.0, 0.0);
    assert!(
        !pair_diverging(&a, &b),
        "the lower one climbing to the upper"
    );
    let (a, b) = apart(36_000.0, 0.0, 35_000.0, 1_000.0);
    assert!(
        !pair_diverging(&a, &b),
        "the upper one is A, and B climbs to it"
    );
    // One aircraft above the other and moving apart in both: both opening.
    let (a, b) = apart(36_000.0, 500.0, 35_000.0, -500.0);
    assert!(pair_diverging(&a, &b), "apart in altitude and in the plane");
    // A rate the track does not have cannot rule a closing out: the alert sounds.
    let (a, b) = apart(34_000.0, f32::NAN, 35_000.0, 0.0);
    assert!(!pair_diverging(&a, &b), "a vertical rate not known");
    let (a, b) = apart(34_000.0, 0.0, 35_000.0, f32::NAN);
    assert!(!pair_diverging(&a, &b), "the other's rate not known");
    // An altitude the track does not have leaves the vertical out: judged horizontally only.
    let (a, b) = apart(f32::NAN, 0.0, 35_000.0, -1_000.0);
    assert!(pair_diverging(&a, &b), "an altitude not known");
    let (a, b) = apart(35_000.0, -1_000.0, f32::NAN, 0.0);
    assert!(pair_diverging(&a, &b), "the other's altitude not known");
}

// Derivation: relative speed under STATIONARY_SPEED_MPS (5e-5 m/s) is taken as zero by the solver; a
// pair at that speed keeps its separation and is not opening. A relative speed of exactly 1 m/s
// along the line between them is opening (the range grows 1 m each second).
// REQ: OA-CA-083
#[test]
fn a_pair_that_keeps_its_distance_is_not_diverging_and_one_that_opens_slowly_is() {
    let lon_10km = 10_000.0 / (111_194.9 * std::f64::consts::FRAC_1_SQRT_2);
    let a = track(45.0, 0.0, 0.0, 0.0);
    let b = track(45.0, lon_10km, 1.0e-5, 0.0);
    assert!(!pair_diverging(&a, &b));
    let b = track(45.0, lon_10km, 1.0, 0.0);
    assert!(pair_diverging(&a, &b));
    // At the closest approach (the relative velocity at right angles to the line between them) the
    // distance is neither shrinking nor growing: not diverging.
    let b = track(45.0, lon_10km, 0.0, 100.0);
    assert!(!pair_diverging(&a, &b));
}
