//! The velocity after a gap (OA-TRK-494).
#![allow(clippy::unwrap_used)]

use super::*;

const R: [f64; 3] = [100.0, 0.0, 100.0];

/// 100 m/s east predicted `dt` seconds on, and a report `ahead` metres past it stating `east` m/s.
fn step(dt: f64, ahead: f64, east: f64) -> (HFilter, [f64; 2], VelMeas) {
    let start = h_init(&R, Some(([100.0, 0.0], [1.0, 0.0, 1.0])), 0);
    let pred = h_predict(&start, dt, dwell_decay(dt), 0).unwrap();
    let (at, _) = h_combine(&pred);
    (pred, [at[0] + ahead, at[1]], ([east, 0.0], R, 0.0))
}

fn speed(h: &HFilter) -> f64 {
    let (x, _) = h_combine(h);
    oa_math::hypot(x[2], x[3])
}

// Derivation: after 12 s, at the expected place, a report of 160 with sigma 10: the position holds
// the speed near 100, so it stays what the update gives, though far from the report's.
// REQ: OA-TRK-494
#[test]
fn a_report_that_alone_states_another_speed_after_a_gap_is_weighed_as_any_other() {
    let (pred, z, vel) = step(12.0, 0.0, 160.0);
    let plain = h_update(&pred, &z, &R, Some(vel), 0);
    assert!((speed(&plain) - 100.0).abs() < GAP_SPEED_MPS);
    assert_eq!(h_step(&pred, &z, &R, Some(vel), 0, 12.0), plain);
}

// Derivation: 2,000 m past the expected place after 12 s, stating the predicted 100: the update
// alone raises the speed far over 40 kt (20.6 m/s), so both models take the report's velocity.
// REQ: OA-TRK-494
#[test]
fn the_rule_leaves_the_reports_velocity_alone_in_both_models() {
    let (pred, z, vel) = step(12.0, 2_000.0, 100.0);
    let plain = h_update(&pred, &z, &R, Some(vel), 0);
    assert!(speed(&plain) - 100.0 > GAP_SPEED_MPS);
    let got = h_step(&pred, &z, &R, Some(vel), 0, 12.0);
    assert_eq!(got.mu, plain.mu);
    for (m, was) in got.m.iter().zip(plain.m.iter()) {
        assert_eq!(m.x, [was.x[0], was.x[1], 100.0, 0.0, was.x[4]]);
        assert_eq!([m.p[2][2], m.p[2][3], m.p[3][3]], R);
        for i in [0, 1, 4] {
            for k in [2, 3] {
                assert_eq!((m.p[i][k], m.p[k][i]), (0.0, 0.0));
            }
            for k in [0, 1, 4] {
                assert_eq!(m.p[i][k], was.p[i][k]);
            }
        }
    }
}

// Derivation: a gap is over 3 s, so at 3 s the same miss is the plain update and past it is not.
// REQ: OA-TRK-494
#[test]
fn a_step_of_three_seconds_is_the_plain_update() {
    let (pred, z, vel) = step(3.0, 2_000.0, 100.0);
    let plain = h_update(&pred, &z, &R, Some(vel), 0);
    assert_eq!(h_step(&pred, &z, &R, Some(vel), 0, 3.0), plain);
    assert!(h_step(&pred, &z, &R, Some(vel), 0, 3.001) != plain);
}
