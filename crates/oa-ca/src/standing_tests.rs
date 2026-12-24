//! An alert that began for a later place, once its pair is lost by the minima of now (OA-CA-070): it is
//! hidden no longer, and keeps no other out. Every value below is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::vec::Vec;

use oa_safety::inhibit::{
    inhibit_config_none, inhibits_new, pair_suppress_create, AlertControlText, InhibitTable,
    PairSuppressRequest,
};
use oa_safety::net::state_table_new;

use crate::ahead::WORK_MAX;
use crate::ahead_oracle::at;
use crate::ahead_work_tests::{abreast, cycle, square, S};
use crate::cycle::{ca_cycle_inner, CycleOut};
use crate::types::{AlertLog, CaTrack, AF_SUPPRESSED};
use crate::{alert_log_new, ca_open, event_log_new, CaState};

/// Suppresses the open alert of aircraft 1 and 2 for 120 s from `second`, as CA_SUPPRESS does.
fn suppress(st: &CaState, table: &mut InhibitTable, second: i64) {
    suppress_start(table, ca_open(st)[0].start_ns, second);
}

/// The same for the alert of the pair that began at `alert_start_ns`.
fn suppress_start(table: &mut InhibitTable, alert_start_ns: i64, second: i64) {
    let mut policy = inhibit_config_none();
    policy.max_alert_suppression_ns = Some(120 * S);
    let request = PairSuppressRequest {
        addr_a: 1,
        addr_b: 2,
        alert_start_ns,
        start_ns: second * S,
        end_ns: (second + 120) * S,
        text: AlertControlText {
            reason: "TEST",
            author: "TEST",
        },
    };
    pair_suppress_create(table, &policy, &request, second * S).unwrap();
}

/// The seconds of `1..=150` at which the alert of `rows` is shown, with one suppression made after the
/// cycle of each of `at`, and `work` for later places.
fn shown(rows: impl Fn(i64) -> [CaTrack; 2], at: &[i64], work: u64) -> Vec<i64> {
    let (mut st, mut table) = (square(), inhibits_new());
    let mut seconds = Vec::new();
    for second in 1..=150 {
        cycle(&mut st, second, &rows(second), work, &mut table);
        let open = ca_open(&st).iter();
        let mut now = open.filter(|a| a.end_ns == second * S && a.flags & AF_SUPPRESSED == 0);
        seconds.extend(now.next().map(|_| second));
        if at.contains(&second) {
            suppress(&st, &mut table, second);
        }
    }
    seconds
}

// Derivation: 7 km abreast, the pair leaves the 3 NM square about second 100 and is lost there by 5 NM. By the
// minima of now its alert begins then. Begun a look-ahead sooner and suppressed long before or just before,
// it is hidden from the suppression to that second and shown from it on. The suppression made then, or when
// the pair is in conflict by the minima of now already, hides it to the end as it does without later places.
// REQ: OA-CA-070, OA-CA-061, OA-CA-076
#[test]
fn a_suppression_made_for_a_later_place_ends_when_the_pair_is_lost_by_the_minima_of_now() {
    let rows = |second: i64| abreast(1, 0.0, 20_000.0 - 200.0 * second as f64);
    let by_now = shown(rows, &[], 0);
    let first = by_now[0];
    assert!((90..=110).contains(&first), "{first}");
    assert_eq!(shown(rows, &[], WORK_MAX), (1..=150).collect::<Vec<_>>());
    for at in [2, first - 40, first - 2, first - 1] {
        let expected: Vec<_> = (1..=at).chain(first..=150).collect();
        assert_eq!(shown(rows, &[at], WORK_MAX), expected, "{at}");
    }
    for again in [first, first + 10] {
        let without = shown(rows, &[again], 0);
        assert_eq!(without, (first..=again).collect::<Vec<_>>());
        let expected: Vec<_> = (1..=2).chain(without).collect();
        assert_eq!(shown(rows, &[2, again], WORK_MAX), expected, "{again}");
    }
}

// Derivation: 7 km abreast, 200 m outside the square's edge the pair is lost now by 5 NM, and 200 m inside it only
// a second later. Suppressed at second 12, it is inside from second 20 for the seconds given. By the minima of
// now it is out of conflict for those: after 1 or 2 s its alert would still be on the scope and the suppression in
// force, after 3 s it would not.
// REQ: OA-CA-070, OA-CA-076
#[test]
fn a_suppression_outlives_a_gap_of_the_minima_of_now_as_long_as_the_display_does() {
    for (gap, hidden) in [(1, true), (2, true), (3, false), (20, false)] {
        let rows = |second: i64| {
            let out = !(20..20 + gap).contains(&second) && second >= 10;
            abreast(1, 0.0, if out { -200.0 } else { 200.0 })
        };
        let after: Vec<_> = shown(rows, &[12], WORK_MAX)
            .into_iter()
            .filter(|s| (13..100).contains(s))
            .collect();
        let expected: Vec<_> = if hidden {
            Vec::new()
        } else {
            (20 + gap..100).collect()
        };
        assert_eq!(after, expected, "{gap}");
    }
}

// Derivation: the pair of the first test. By the minima of now only its alert begins when the pair is lost by those.
// With later places it begins at second 1, and a suppression that names another start of the same pair is not of
// it: the alert goes on as it was when the pair is lost by the minima of now.
// REQ: OA-CA-070, OA-CA-061
#[test]
fn a_suppression_of_another_alert_of_the_pair_does_not_begin_this_one_anew() {
    let rows = |second: i64| abreast(1, 0.0, 20_000.0 - 200.0 * second as f64);
    let start = |by_now_only: bool| {
        let (mut st, mut table) = (square(), inhibits_new());
        if by_now_only {
            crate::ca_judge_by_now_only(&mut st);
        }
        let work = st.ahead_work_max;
        for second in 1..=150 {
            cycle(&mut st, second, &rows(second), work, &mut table);
            if second == 1 && !by_now_only {
                suppress_start(&mut table, 0, 1);
            }
        }
        ca_open(&st)[0].start_ns / S
    };
    assert_eq!(start(true), shown(rows, &[], 0)[0]);
    assert_eq!(start(false), 1);
}

/// One cycle of a table with room for one alert.
fn full(st: &mut CaState, second: i64, rows: &[CaTrack], alerts: &mut AlertLog) -> CycleOut {
    let (mut events, mut net) = (
        event_log_new(8).unwrap(),
        state_table_new(200 * S, S).unwrap(),
    );
    ca_cycle_inner(st, second * S, rows, alerts, &mut events, &mut net, None)
}

// Derivation: aircraft 1 and 2 are lost 40 s on by the minimum of a later place only, 3 and 4 are 1 km apart now. With
// room for one alert the pair lost now has it, whichever began first; the other is finished into the log if it had
// one, and is dropped and counted. It never takes the place back while the pair of now is in conflict.
// REQ: OA-CA-070, OA-CA-076
#[test]
fn a_pair_lost_by_the_minima_of_now_takes_the_place_of_one_that_is_not() {
    let later = abreast(1, 0.0, 8_000.0);
    let now = [
        at(3, (-20_000.0, 0.0), (0.0, 0.0), 5_000.0),
        at(4, (-19_000.0, 0.0), (0.0, 0.0), 5_000.0),
    ];
    let all: Vec<_> = later.into_iter().chain(now).collect();
    for sooner in [&later[..], &now[..], &[]] {
        let mut st = square();
        st.cfg.max_open = 1;
        let mut log = alert_log_new(8).unwrap();
        full(&mut st, 10, sooner, &mut log);
        assert_eq!(ca_open(&st).len(), sooner.len() / 2);
        for second in 11..=13 {
            let out = full(&mut st, second, &all, &mut log).stats;
            let open: Vec<_> = ca_open(&st).iter().map(|a| a.addr_a).collect();
            assert_eq!((open, out.open_dropped), (std::vec![3], 1), "{second}");
        }
        let gave_up = u64::from(sooner == &later[..]);
        let totals = crate::ca_totals(&st);
        assert_eq!((totals.open_evicted, totals.closed), (gave_up, gave_up));
        assert_eq!(log.items.len() as u64, gave_up);
        assert!(log.items.iter().all(|a| (a.addr_a, a.later_ds) == (1, 255)));
    }
}
