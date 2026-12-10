//! Exact-value tests of the tracking-error causes of the nuisance measurement (row w2-78).
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use crate::scale_nuisance::Fix;
use crate::scale_tracking_causes::*;
use std::collections::VecDeque;

const S: i64 = 1_000_000_000;

fn fix(time_s: i64, lat_e7: i32, alt_ft: Option<i32>) -> Fix {
    Fix {
        time_ns: time_s * S,
        lat_e7,
        lon_e7: -980_000_000,
        alt_ft,
    }
}

fn list(fixes: &[Fix]) -> VecDeque<Fix> {
    fixes.iter().copied().collect()
}

// REQ: OA-REG-103
#[test]
fn a_jump_is_over_a_nautical_mile_at_over_1000_kt_between_consecutive_reports() {
    // 0.1 degree of latitude is about 11.1 km. In 10 s that is 2,160 kt: a jump.
    let jump = list(&[fix(0, 390_000_000, None), fix(10, 391_000_000, None)]);
    assert_eq!(
        fix_faults(&jump, 10 * S),
        Faults {
            jump: true,
            alt_error: false
        }
    );
    // The same displacement in 30 s is 720 kt: no jump.
    let fast = list(&[fix(0, 390_000_000, None), fix(30, 391_000_000, None)]);
    assert_eq!(fix_faults(&fast, 30 * S), Faults::default());
    // Under a nautical mile at no time between the reports is not a jump either.
    let near = list(&[fix(0, 390_000_000, None), fix(0, 390_050_000, None)]);
    assert_eq!(fix_faults(&near, 0), Faults::default());
    // Reports before the window of 30 s are not looked at, nor those after the start.
    let old = list(&[fix(0, 390_000_000, None), fix(10, 391_000_000, None)]);
    assert_eq!(fix_faults(&old, 41 * S), Faults::default());
    assert_eq!(fix_faults(&old, 5 * S), Faults::default());
}

// REQ: OA-REG-103
#[test]
fn an_altitude_error_is_a_step_of_1000_ft_at_over_10000_ft_per_minute() {
    // 2,000 ft in 5 s is 24,000 ft/min.
    let step = list(&[
        fix(0, 390_000_000, Some(10_000)),
        fix(5, 390_000_000, Some(12_000)),
    ]);
    assert_eq!(
        fix_faults(&step, 5 * S),
        Faults {
            jump: false,
            alt_error: true
        }
    );
    // 2,000 ft in 12 s is 10,000 ft/min exactly: not over it.
    let climb = list(&[
        fix(0, 390_000_000, Some(10_000)),
        fix(12, 390_000_000, Some(12_000)),
    ]);
    assert_eq!(fix_faults(&climb, 12 * S), Faults::default());
    // A fast but small step (500 ft in 1 s) and a report without altitude are not errors.
    let small = list(&[
        fix(0, 390_000_000, Some(10_000)),
        fix(1, 390_000_000, Some(10_500)),
        fix(2, 390_000_000, None),
        fix(3, 390_000_000, Some(14_000)),
    ]);
    assert_eq!(fix_faults(&small, 3 * S), Faults::default());
}

// REQ: OA-REG-103
#[test]
fn the_cause_is_the_first_property_an_alert_has_and_other_when_it_has_none() {
    let none = Faults::default();
    let both = Faults {
        jump: true,
        alt_error: true,
    };
    // Co-located with matching Mode C is one aircraft, before everything else; so is the flag.
    let one = properties(false, 100.0, 100.0, both, true);
    assert_eq!((one, cause_of(&one)), ([true, true, true, true], 0));
    assert_eq!(
        cause_of(&properties(true, f64::NAN, f64::NAN, none, false)),
        0
    );
    // 100 ft apart is matching, 101 ft is not; 185.2 m is not under 0.1 NM.
    assert_eq!(cause_of(&properties(false, 185.0, 101.0, none, false)), 4);
    assert_eq!(cause_of(&properties(false, 185.2, 0.0, none, false)), 4);
    assert_eq!(cause_of(&properties(false, 1000.0, 0.0, both, true)), 1);
    let alt = Faults {
        jump: false,
        alt_error: true,
    };
    assert_eq!(cause_of(&properties(false, 1000.0, 0.0, alt, true)), 2);
    assert_eq!(cause_of(&properties(false, 1000.0, 0.0, none, true)), 3);
    assert_eq!(cause_of(&properties(false, 1000.0, 0.0, none, false)), 4);
}

// REQ: OA-REG-103
#[test]
fn the_table_counts_each_alert_once_and_the_open_alerts_of_each_frame_by_cause() {
    // Episode 0 is a coast, 1 is another coast that is also a jump, 2 is not a tracking error,
    // 3 is one aircraft.
    let episodes = [
        Some([false, false, false, true]),
        Some([false, true, false, true]),
        None,
        Some([true, false, false, false]),
    ];
    // Three frames: {0, 1, 2}, {0, 2, 3}, {2}.
    let open = [0, 1, 2, 0, 2, 3, 2];
    let lens = [3, 3, 1];
    let text = table(&episodes, &open, &lens);
    let row = |name: &str| {
        text.lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("{name}: {text}"))
            .to_owned()
    };
    // cause, alerts, share, with the property, mean, share of open, most.
    assert_eq!(
        row("one aircraft"),
        format!("{}\t1\t33.33%\t1\t0.333\t14.29%\t1", CAUSE_NAMES[0])
    );
    assert_eq!(
        row("position jump"),
        format!("{}\t1\t33.33%\t1\t0.333\t14.29%\t1", CAUSE_NAMES[1])
    );
    assert_eq!(
        row("coast or extrapolation"),
        format!("{}\t1\t33.33%\t2\t0.667\t28.57%\t1", CAUSE_NAMES[3])
    );
    assert_eq!(
        row("altitude error"),
        format!("{}\t0\t0.00%\t0\t0.000\t0.00%\t0", CAUSE_NAMES[2])
    );
    // Seven open alerts in three frames: 2.333 on average, 3 at most; four of them tracking errors.
    assert_eq!(
        row("all tracking errors"),
        "all tracking errors\t3\t100.00%\t\t1.333\t57.14%\t"
    );
    assert_eq!(
        row("all open alerts"),
        "all open alerts\t\t\t\t2.333\t100.00%\t3"
    );
}
