//! Policy limits, exact at each bound and one step past it, and the evidence boundaries.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_route_conform::*;

fn with(f: impl FnOnce(&mut Policy)) -> Result<RouteConformer, PolicyError> {
    let mut p = policy();
    f(&mut p);
    RouteConformer::new(p)
}

// REQ: OA-FLT-059
#[test]
fn a_good_policy_is_kept_as_given() {
    let c = conformer();
    assert_eq!(*c.policy(), policy());
}

// REQ: OA-FLT-059
#[test]
fn limit_must_be_finite() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let e = with(|p| p.lateral_limit_m = bad).unwrap_err();
        assert_eq!(e, PolicyError::LimitNotFinite, "{bad}");
    }
}

// REQ: OA-FLT-059
#[test]
fn limit_over_zero_exactly() {
    for bad in [0.0, -0.0, -1.0, f64::MIN] {
        let e = with(|p| p.lateral_limit_m = bad).unwrap_err();
        assert_eq!(e, PolicyError::LimitNotPositive, "{bad}");
    }
    assert!(with(|p| p.lateral_limit_m = f64::MIN_POSITIVE).is_ok());
    assert!(with(|p| p.lateral_limit_m = 5e-324).is_ok());
}

// REQ: OA-FLT-059
#[test]
fn limit_at_most_the_maximum_exactly() {
    assert_eq!(MAX_LIMIT_M, 100_000.0);
    assert!(with(|p| p.lateral_limit_m = MAX_LIMIT_M).is_ok());
    let e = with(|p| p.lateral_limit_m = MAX_LIMIT_M.next_up()).unwrap_err();
    assert_eq!(e, PolicyError::LimitTooLarge);
}

// REQ: OA-FLT-059
#[test]
fn counts_of_zero_are_refused_and_one_is_not() {
    assert_eq!(
        with(|p| p.raise_after = 0).unwrap_err(),
        PolicyError::RaiseCountZero
    );
    assert_eq!(
        with(|p| p.clear_after = 0).unwrap_err(),
        PolicyError::ClearCountZero
    );
    assert!(with(|p| {
        p.raise_after = 1;
        p.clear_after = 1;
    })
    .is_ok());
    assert!(with(|p| {
        p.raise_after = 255;
        p.clear_after = 255;
    })
    .is_ok());
}

// REQ: OA-FLT-059
#[test]
fn gap_in_one_to_the_maximum_exactly() {
    assert_eq!(MAX_GAP_NS, 86_400_000_000_000);
    for bad in [0, -1, i64::MIN] {
        let e = with(|p| p.max_gap_ns = bad).unwrap_err();
        assert_eq!(e, PolicyError::GapNotPositive, "{bad}");
    }
    assert!(with(|p| p.max_gap_ns = 1).is_ok());
    assert!(with(|p| p.max_gap_ns = MAX_GAP_NS).is_ok());
    let e = with(|p| p.max_gap_ns = MAX_GAP_NS + 1).unwrap_err();
    assert_eq!(e, PolicyError::GapTooLarge);
    assert_eq!(
        with(|p| p.max_gap_ns = i64::MAX).unwrap_err(),
        PolicyError::GapTooLarge
    );
}

// REQ: OA-FLT-059
#[test]
fn policy_errors_are_checked_in_the_stated_order() {
    let all_bad = Policy {
        lateral_limit_m: f64::NAN,
        raise_after: 0,
        clear_after: 0,
        max_gap_ns: 0,
    };
    let mut p = all_bad;
    let want = [
        PolicyError::LimitNotFinite,
        PolicyError::LimitNotPositive,
        PolicyError::RaiseCountZero,
        PolicyError::ClearCountZero,
        PolicyError::GapNotPositive,
    ];
    let fix = |p: &mut Policy, i: usize| match i {
        0 => p.lateral_limit_m = -1.0,
        1 => p.lateral_limit_m = 1.0,
        2 => p.raise_after = 1,
        3 => p.clear_after = 1,
        _ => p.max_gap_ns = 1,
    };
    for (i, w) in want.iter().enumerate() {
        assert_eq!(RouteConformer::new(p).unwrap_err(), *w);
        fix(&mut p, i);
    }
    assert!(RouteConformer::new(p).is_ok());
}

// REQ: OA-FLT-059
#[test]
fn evidence_at_and_one_step_past_each_boundary() {
    // Outside needs the distance minus the r95 to be OVER the limit.
    assert_eq!(classify(150.0, 50.0, 100.0), Evidence::Between);
    assert_eq!(
        classify(150.0_f64.next_up(), 50.0, 100.0),
        Evidence::Outside
    );
    assert_eq!(
        classify(150.0_f64.next_down(), 50.0, 100.0),
        Evidence::Between
    );
    // Inside is the distance AT MOST the limit.
    assert_eq!(classify(100.0, 0.0, 100.0), Evidence::Inside);
    assert_eq!(classify(100.0_f64.next_up(), 0.0, 100.0), Evidence::Outside);
    assert_eq!(
        classify(100.0_f64.next_down(), 0.0, 100.0),
        Evidence::Inside
    );
    // With an r95 the same distance is Between, not Outside.
    assert_eq!(classify(100.0_f64.next_up(), 1.0, 100.0), Evidence::Between);
    assert_eq!(classify(100.0, 1.0, 100.0), Evidence::Inside);
}

// REQ: OA-FLT-059
#[test]
fn evidence_signs_and_terms() {
    // A larger r95 only ever moves Outside toward Between, never the other way.
    assert_eq!(classify(300.0, 0.0, 100.0), Evidence::Outside);
    assert_eq!(classify(300.0, 199.0, 100.0), Evidence::Outside);
    assert_eq!(classify(300.0, 200.0, 100.0), Evidence::Between);
    assert_eq!(classify(300.0, 250.0, 100.0), Evidence::Between);
    // The difference, not the sum or the ratio.
    assert_eq!(classify(120.0, 30.0, 100.0), Evidence::Between);
    assert_eq!(classify(120.0, 10.0, 100.0), Evidence::Outside);
    // A zero distance is inside whatever the r95.
    assert_eq!(classify(0.0, 5.0, 100.0), Evidence::Inside);
}
