//! What the cycle does once its work for later places is done (OA-CA-070). Every value below is a
//! SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_safety::inhibit::{
    inhibit_create, inhibits_new, InhibitConfig, InhibitRequest, InhibitTable,
};
use oa_safety::net::{state_table_new, NetId, NetReport, Reason, NET_COUNT};

use crate::ahead::WORK_MAX;
use crate::ahead_oracle::at;
use crate::cycle::{ca_cycle_with_inhibits, CycleOut};
use crate::cycle_equiv::{config, vol};
use crate::types::{Area, CaTrack, Volume, AF_SUPPRESSED, FIVE_NM_M};
use crate::{alert_log_new, ca_new, ca_open, event_log_new, CaState};

pub(crate) const S: i64 = 1_000_000_000;

/// 3 NM in a square of half a degree about 0 N 0 E, 5 NM outside it.
pub(crate) fn square() -> CaState {
    let mut c = config();
    c.default_volume = vol(FIVE_NM_M, 1_000.0);
    c.n_volumes = 1;
    c.volumes[0] = Volume {
        area: Area::Box {
            lat_min_e7: -2_500_000,
            lat_max_e7: 2_500_000,
            lon_min_e7: -2_500_000,
            lon_max_e7: 2_500_000,
        },
        alt_lo_ft: 0,
        alt_hi_ft: 10_000,
        ..vol(5_556.0, 1_000.0)
    };
    ca_new(&c).unwrap()
}

/// One cycle at `second` that may do `work` for later places.
pub(crate) fn cycle(
    st: &mut CaState,
    second: i64,
    rows: &[CaTrack],
    work: u64,
    table: &mut InhibitTable,
) -> CycleOut {
    st.ahead_work_max = work;
    ca_cycle_with_inhibits(
        st,
        second * S,
        rows,
        &mut alert_log_new(8).unwrap(),
        &mut event_log_new(8).unwrap(),
        &mut state_table_new(200 * S, S).unwrap(),
        table,
    )
}

/// Two aircraft 7 km abreast and eastbound at 200 m/s, `short_m` from the square's east edge: lost by
/// 5 NM, the minimum outside, when they are there, and never by 3 NM.
pub(crate) fn abreast(addr: u32, north_m: f64, short_m: f64) -> [CaTrack; 2] {
    let one = |addr, north| at(addr, (north, 27_830.0 - short_m), (0.0, 200.0), 5_000.0);
    [one(addr, north_m), one(addr + 1, north_m + 7_000.0)]
}

// Derivation: the pair is lost 80 s on by the minimum of a later place only. With no work left it has no
// alert, as by the minima of now, and is counted; the net reads degraded by it. An alert it has is kept
// through such a cycle, marked as one not evaluated, and goes on as the same one after it.
// REQ: OA-CA-070, OA-CA-011
#[test]
fn an_alert_is_kept_through_a_cycle_that_has_no_work_left_to_look_ahead_for_it() {
    let table = &mut inhibits_new();
    let rows = |second: i64| abreast(1, 0.0, 16_000.0 - 200.0 * second as f64);
    let mut st = square();
    let out = cycle(&mut st, 10, &rows(0), 0, table);
    assert_eq!(ca_open(&st).len(), 0);
    let s = out.stats;
    assert_eq!((s.not_looked_ahead, s.ahead_pairs, s.ahead_work), (1, 0, 0));
    assert_eq!((s.evaluated, s.not_evaluated, out.work_short), (1, 0, 1));
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            count: 1,
            ..
        }
    ));

    let out = cycle(&mut st, 15, &rows(5), WORK_MAX, table);
    let s = out.stats;
    assert_eq!((s.not_looked_ahead, s.ahead_pairs, s.opened), (0, 1, 1));
    assert!(s.ahead_work > 0 && out.report == NetReport::Running);
    for second in [20, 25, 30] {
        let out = cycle(&mut st, second, &rows(second - 10), 0, table);
        assert_eq!((out.stats.not_looked_ahead, out.stats.closed), (1, 0));
        assert_eq!(ca_open(&st)[0].end_ns, second * S);
    }
    let out = cycle(&mut st, 35, &rows(25), WORK_MAX, table);
    let a = ca_open(&st)[0];
    assert_eq!((out.stats.opened, out.stats.closed), (0, 0));
    assert_eq!((a.start_ns, a.end_ns), (15 * S, 35 * S));
    assert_eq!((a.ticks_conflict, a.ticks_unevaluated), (2, 3));
}

// Derivation: both pairs are out of the square in the look-ahead, and 5 NM is under what they are apart now,
// so both can be lost now for all the order knows: the first by it is the one whose aircraft are nearer to one
// another. One unit is enough to begin one pair, which is then finished. The order of the rows changes nothing.
// REQ: OA-CA-070
#[test]
fn the_work_goes_to_the_pair_that_can_be_lost_soonest_whatever_the_order_of_the_rows() {
    let far = abreast(1, -20_000.0, 8_000.0);
    let mut near = abreast(3, 10_000.0, 8_000.0);
    near[1] = at(4, (16_500.0, 19_830.0), (0.0, 200.0), 5_000.0);
    let mut rows = [far[0], near[0], far[1], near[1]];
    for _ in 0..2 {
        let mut st = square();
        let out = cycle(&mut st, 10, &rows, 1, &mut inhibits_new());
        assert_eq!((out.stats.ahead_pairs, out.stats.not_looked_ahead), (1, 1));
        let open: std::vec::Vec<_> = ca_open(&st).iter().map(|a| a.addr_a).collect();
        assert_eq!(open, [3]);
        rows.reverse();
    }
}

// Derivation: 7 km apart in the square and closing at 20 m/s the pair is lost by 3 NM in 72 s, and could be by 5 NM
// now if it were outside. An area inhibit over all of it hides its alert at once when the cycle has looked
// there, and not when it has not: what it is shown for may be what was not looked at. Hidden once, it stays so.
// REQ: OA-CA-070, OA-CA-035
#[test]
fn an_area_does_not_hide_a_shown_alert_for_want_of_a_look_ahead() {
    let rows = [
        at(1, (0.0, 0.0), (10.0, 0.0), 5_000.0),
        at(2, (7_000.0, 0.0), (-10.0, 0.0), 5_000.0),
    ];
    let policy = InhibitConfig {
        max_duration_ns: [Some(200 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let request = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &[
            (-2_000_000, -2_000_000),
            (2_000_000, -2_000_000),
            (2_000_000, 2_000_000),
            (-2_000_000, 2_000_000),
        ],
        alt_low_ft: 0,
        alt_high_ft: 9_000,
        start_ns: S,
        end_ns: 100 * S,
        reason: "TEST",
        author: "TEST",
    };
    let mut over = inhibits_new();
    inhibit_create(&mut over, &policy, &request, S).unwrap();
    let hidden = |st: &CaState| ca_open(st)[0].flags & AF_SUPPRESSED != 0;
    for (work, hides) in [(WORK_MAX, true), (0, false)] {
        let mut st = square();
        cycle(&mut st, 10, &rows, WORK_MAX, &mut inhibits_new());
        assert!(!hidden(&st));
        let out = cycle(&mut st, 11, &rows, work, &mut over);
        assert_eq!(out.stats.not_looked_ahead, u64::from(!hides));
        assert_eq!((out.stats.in_conflict, hidden(&st)), (1, hides));
    }
    let mut st = square();
    for work in [WORK_MAX, 0] {
        cycle(&mut st, 10 + i64::from(work == 0), &rows, work, &mut over);
        assert!(hidden(&st));
    }
}

// Derivation: the evidence of a recorded session is a digest over this text, so a cycle that looks ahead
// for no pair must print what it did before the four counts were there, and any other must print them.
// REQ: OA-CA-070, OA-REG-077
#[test]
fn the_counts_of_the_look_ahead_are_in_the_text_of_a_cycle_that_has_them_only() {
    let names = [
        "ahead_pairs",
        "ahead_stepped",
        "ahead_work",
        "not_looked_ahead",
    ];
    let rows = abreast(1, 0.0, 6_000.0);
    let text = |rows: &[CaTrack], work| {
        let out = cycle(&mut square(), 10, rows, work, &mut inhibits_new());
        std::format!("{:?}", out.stats)
    };
    for work in [WORK_MAX, 0] {
        assert!(names.iter().all(|name| text(&rows, work).contains(name)));
        let alone = text(&rows[..1], work);
        assert!(names.iter().all(|name| !alone.contains(name)));
        assert!(
            alone.contains("eval_failed: 0, ground_excluded: 0")
                && alone.ends_with("count_overflow: false }")
        );
    }
}
