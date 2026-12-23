//! A full candidate table keeps every pair with a backed track before any pair of two unbacked
//! tracks, and takes the unbacked pairs in a rotation across cycles (OA-CA-073). Every
//! configuration value below is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use alloc::vec::Vec;

use oa_safety::net::{state_table_new, NetReport};

use crate::cycle_equiv::config;
use crate::grid::TRACK_WORK_CAP;
use crate::types::{CaTrack, AIRBORNE, F_UNBACKED, NO_REPORT_RATE, NO_TRACKER_RANGE};
use crate::{
    alert_log_clear, alert_log_new, ca_cycle, ca_new, event_log_clear, event_log_new, CaState,
};

const S: i64 = 1_000_000_000;

/// A still aircraft at 9,000 ft, `n` hundredths of a degree east of the origin, so that every pair
/// of the set is a candidate.
fn still(addr: u32, n: u32, unbacked: bool) -> CaTrack {
    CaTrack {
        lat_deg: 40.0,
        lon_deg: -90.0 + f64::from(n) * 0.001,
        addr,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 50.0,
        alt_ft: 9_000.0,
        vrate_fpm: 0.0,
        flags: if unbacked { F_UNBACKED } else { 0 },
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: NO_TRACKER_RANGE,
    }
}

struct Run {
    st: CaState,
    alerts: crate::AlertLog,
    events: crate::EventLog,
    net: oa_safety::net::StateTable,
    t: i64,
}

impl Run {
    fn new(room: usize) -> Self {
        let mut c = config();
        c.max_candidates = room;
        c.eval_budget = room;
        let st = ca_new(&c).unwrap();
        Run {
            st,
            alerts: alert_log_new(64).unwrap(),
            events: event_log_new(64).unwrap(),
            net: state_table_new(10 * S, S).unwrap(),
            t: 0,
        }
    }

    /// One cycle: the report, the pairs it kept as `(backed, key)`, and its drops.
    fn cycle(&mut self, rows: &[CaTrack]) -> (NetReport, Vec<(bool, u64)>, u64) {
        self.t += S;
        alert_log_clear(&mut self.alerts);
        event_log_clear(&mut self.events);
        let out = ca_cycle(
            &mut self.st,
            self.t,
            rows,
            &mut self.alerts,
            &mut self.events,
            &mut self.net,
        );
        let kept = self
            .st
            .cands
            .iter()
            .map(|c| {
                let (a, b) = (rows[c.i as usize].addr, rows[c.j as usize].addr);
                (c.rank == 0, u64::from(a) << 32 | u64::from(b))
            })
            .collect();
        (out.report, kept, out.stats.candidates_dropped)
    }
}

// Two backed and three unbacked tracks: 7 pairs have a backed track and 3 are unbacked only. With
// room for 8 pairs, all 7 backed pairs are kept every cycle and one unbacked pair is taken a
// cycle, so each of the 3 is evaluated within ceil(3 / 1) = 3 cycles, and the net is degraded for
// as long as pairs are left out.
// REQ: OA-CA-073
#[test]
fn backed_pairs_are_never_dropped_and_every_unbacked_pair_is_taken_within_its_wait() {
    let rows = [
        still(1, 0, false),
        still(2, 1, false),
        still(3, 2, true),
        still(4, 3, true),
        still(5, 4, true),
    ];
    let mut run = Run::new(8);
    let mut taken: Vec<u64> = Vec::new();
    for cycle in 1..=3 {
        let (report, kept, dropped) = run.cycle(&rows);
        assert_eq!(
            kept.iter().filter(|(backed, _)| *backed).count(),
            7,
            "{cycle}"
        );
        assert_eq!(kept.len(), 8, "{cycle}");
        assert_eq!(dropped, 2, "{cycle}");
        assert!(
            matches!(report, NetReport::Degraded { count, .. } if count == 2),
            "{cycle}: {report:?}"
        );
        taken.extend(
            kept.iter()
                .filter(|(backed, _)| !*backed)
                .map(|(_, key)| *key),
        );
    }
    taken.sort_unstable();
    taken.dedup();
    assert_eq!(taken.len(), 3, "{taken:?}");
}

// With room for every pair nothing is dropped, the net is not degraded, and the rotation cursor is
// left alone: the flood is over and the picture is whole again.
// REQ: OA-CA-073
#[test]
fn the_degraded_state_clears_when_the_pairs_fit_again() {
    let rows = [
        still(1, 0, false),
        still(2, 1, false),
        still(3, 2, true),
        still(4, 3, true),
        still(5, 4, true),
    ];
    let mut run = Run::new(8);
    assert!(matches!(run.cycle(&rows).0, NetReport::Degraded { .. }));
    let cursor = run.st.rot;
    assert_ne!(cursor, 0);
    let (report, kept, dropped) = run.cycle(&rows[..4]);
    assert_eq!((dropped, kept.len()), (0, 6));
    assert!(matches!(report, NetReport::Running), "{report:?}");
    assert_eq!(run.st.rot, cursor);
}

// A full table of backed pairs alone leaves no room for an unbacked one, which is the rule's cost:
// the cursor stays and the pairs wait until the backed ones fit.
// REQ: OA-CA-073
#[test]
fn a_table_full_of_backed_pairs_takes_no_unbacked_pair_and_keeps_the_cursor() {
    let rows = [
        still(1, 0, false),
        still(2, 1, false),
        still(3, 2, false),
        still(4, 3, true),
        still(5, 4, true),
    ];
    let mut run = Run::new(9);
    let (_, kept, dropped) = run.cycle(&rows);
    assert_eq!(kept.iter().filter(|(backed, _)| !*backed).count(), 0);
    assert_eq!((kept.len(), dropped), (9, 1));
    assert_eq!(run.st.rot, 0);
}

/// A stack of `stack` tracks on one spot with the lowest addresses, then `spread` aircraft apart.
fn stack_and_spread(stack: u32, spread: u32) -> Vec<CaTrack> {
    let mut rows: Vec<CaTrack> = (0..stack).map(|k| still(k + 1, 0, true)).collect();
    for k in 0..spread {
        let mut t = still(100_000 + k, 0, true);
        // One degree of longitude apart: far outside any search radius of another.
        t.lon_deg = -120.0 + f64::from(k) * 0.9;
        t.lat_deg = 30.0 + f64::from(k % 5);
        rows.push(t);
    }
    rows
}

fn run_with(rows: &[CaTrack], work_budget: u64, cycles: usize) -> (Run, Vec<Vec<bool>>) {
    let mut c = config();
    c.max_tracks = rows.len();
    c.max_candidates = 64;
    c.eval_budget = 64;
    c.work_budget = work_budget;
    let mut run = Run::new(64);
    run.st = ca_new(&c).unwrap();
    let mut reached = Vec::new();
    for _ in 0..cycles {
        run.cycle(rows);
        reached.push(
            run.st
                .obs
                .iter()
                .map(|o| o.flags & crate::types::F_UNSCANNED == 0)
                .collect(),
        );
    }
    (run, reached)
}

// A stack of 500 tracks with the lowest addresses spends the whole work budget before the 100
// aircraft after them are reached. The scan starts each cycle at the first track the last one did
// not reach, so every aircraft is reached within ceil(tracks x TRACK_WORK_CAP / work budget)
// cycles, and the net says so (tracks_unscanned) in each cycle that left tracks out.
// REQ: OA-CA-073
#[test]
fn a_stack_that_spends_the_work_budget_leaves_no_track_unscanned_for_more_than_the_stated_cycles() {
    let rows = stack_and_spread(500, 100);
    let budget = 40_000u64;
    let bound = (rows.len() as u64 * TRACK_WORK_CAP).div_ceil(budget) as usize;
    let (run, reached) = run_with(&rows, budget, bound);
    assert!(
        run.st.totals.tracks_unscanned > 0,
        "the stack must exhaust the budget"
    );
    let first_reached = |k: usize| reached.iter().position(|cycle| cycle[k]);
    for k in 0..rows.len() {
        let at = first_reached(k);
        assert!(
            at.is_some_and(|c| c < bound),
            "track {k} reached at {at:?}, bound {bound}"
        );
    }
    // The stack is cut short each cycle and the aircraft after it are reached long before the bound.
    let last = rows.len() - 1;
    assert!(
        first_reached(last).unwrap() <= 10,
        "{:?}",
        first_reached(last)
    );
}

// A spread of aircraft such as the 17 Nov hour holds never meets the limit of a track's work and
// leaves none unscanned.
// REQ: OA-CA-073
#[test]
fn a_real_hour_like_spread_never_meets_the_per_track_limit() {
    let rows = stack_and_spread(0, 2_000);
    let (run, reached) = run_with(&rows, 10_000_000, 3);
    assert_eq!(run.st.totals.tracks_unscanned, 0);
    assert!(reached.iter().all(|cycle| cycle.iter().all(|r| *r)));
    assert!(crate::ca_last_max_track_work(&run.st) * 10 < TRACK_WORK_CAP);
}

// A stack bigger than a track's limit cuts every one of its tracks at the limit, counts each as
// unscanned, and still reaches the aircraft after it in the same cycle.
// REQ: OA-CA-073
#[test]
fn a_track_in_a_stack_stops_at_its_limit_and_is_counted() {
    let stack = TRACK_WORK_CAP as u32 + 100;
    let rows = stack_and_spread(stack, 20);
    let (run, reached) = run_with(&rows, u64::MAX / 2, 1);
    assert_eq!(crate::ca_last_max_track_work(&run.st), TRACK_WORK_CAP);
    assert_eq!(run.st.totals.tracks_unscanned, u64::from(stack));
    assert!(reached[0][stack as usize..].iter().all(|r| *r));
    assert!(reached[0][..stack as usize].iter().all(|r| !*r));
}

// A track's work is one unit for each band its window reaches, one for each piece of a band it
// searches and one for each track it meets there. A stack of one size over the last that fits meets
// all its tracks and then reaches its limit at the start of a later band's piece: every track of the
// stack is counted unscanned, as when it is cut among the tracks, and at the size that fits none is.
// REQ: OA-CA-073
#[test]
fn a_track_that_reaches_its_limit_between_two_bands_is_counted_and_one_unit_less_is_not() {
    let alone = 100u32;
    let (run, _) = run_with(&stack_and_spread(alone, 0), u64::MAX / 2, 1);
    let steps = crate::ca_last_max_track_work(&run.st) - u64::from(alone);
    let fits = (TRACK_WORK_CAP - steps) as u32;
    let (run, _) = run_with(&stack_and_spread(fits, 0), u64::MAX / 2, 1);
    assert_eq!(crate::ca_last_max_track_work(&run.st), TRACK_WORK_CAP);
    assert_eq!(run.st.totals.tracks_unscanned, 0);
    let (run, reached) = run_with(&stack_and_spread(fits + 1, 0), u64::MAX / 2, 1);
    assert_eq!(crate::ca_last_max_track_work(&run.st), TRACK_WORK_CAP);
    assert_eq!(run.st.totals.tracks_unscanned, u64::from(fits) + 1);
    assert!(reached[0].iter().all(|r| !*r));
}

// The totals of a state renamed after 2^64 - 1 closed and dropped alerts stay at their largest and
// say they overflowed. (The count is set here; no session reaches it.)
// REQ: OA-CA-076
#[test]
fn a_rename_that_passes_the_largest_total_holds_it_and_says_so() {
    let mut run = Run::new(64);
    let mut apart = still(3, 1, false);
    apart.addr = 3;
    run.cycle(&[still(1, 0, false), apart]);
    assert_eq!(run.st.open.len(), 1);
    run.st.totals.closed = u64::MAX;
    run.st.totals.alerts_dropped = u64::MAX;
    assert!(!run.st.totals.count_overflow);
    let mut none = alert_log_new(0).unwrap();
    let renamed = crate::ca_rename_key(&mut run.st, &mut none, 1, 3);
    assert_eq!(renamed.self_pairs, 1);
    assert_eq!(run.st.totals.closed, u64::MAX);
    assert_eq!(run.st.totals.alerts_dropped, u64::MAX);
    assert!(run.st.totals.count_overflow);
}
