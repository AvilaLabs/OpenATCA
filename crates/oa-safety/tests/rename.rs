//! The pair and group controls of an aircraft that is given another key (OA-CA-072): they follow
//! it, in canonical order, with their windows and ids as they were.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_safety::inhibit::*;
use oa_safety::net::{NetId, NET_COUNT};

const S: i64 = 1_000_000_000;
const H: i64 = 3600 * S;

fn cfg() -> InhibitConfig {
    InhibitConfig {
        max_duration_ns: [Some(H); NET_COUNT],
        max_start_ahead_ns: Some(24 * H),
        max_extent_e7: Some(20_000_000),
        max_alert_suppression_ns: Some(H),
        allow_military_group_suppression: true,
    }
}

fn table() -> Box<InhibitTable> {
    Box::new(inhibits_new())
}

fn pair(t: &mut InhibitTable, a: u32, b: u32, alert_start_ns: i64) -> u32 {
    pair_window(t, a, b, alert_start_ns, (5 * S, 50 * S))
}

fn pair_window(
    t: &mut InhibitTable,
    a: u32,
    b: u32,
    alert_start_ns: i64,
    (start_ns, end_ns): (i64, i64),
) -> u32 {
    pair_suppress_create(
        t,
        &cfg(),
        &PairSuppressRequest {
            addr_a: a,
            addr_b: b,
            alert_start_ns,
            start_ns,
            end_ns,
            text: AlertControlText {
                reason: "COORDINATED",
                author: "SUP A",
            },
        },
        5 * S,
    )
    .unwrap()
}

fn group(t: &mut InhibitTable, members: &[u32]) -> u32 {
    group_suppress_create(
        t,
        &cfg(),
        &GroupSuppressRequest {
            members,
            start_ns: 5 * S,
            end_ns: 50 * S,
            purpose: GroupSuppressPurpose::MilitarySpecialOperation,
            text: AlertControlText {
                reason: "MIL SPECIAL OPS",
                author: "SUP A",
            },
        },
        5 * S,
    )
    .unwrap()
}

fn candidate(a: u32, b: u32, alert_start_ns: i64) -> AlertCandidate {
    AlertCandidate {
        net: NetId::ConflictAlert,
        addr_a: a,
        addr_b: b,
        alert_start_ns,
        lat_e7: 420_000_000,
        lon_e7: -880_000_000,
        alt_ft: Some(2000),
        own: [(420_000_000, -880_000_000, Some(2000)); 2],
        now_ns: 6 * S,
        control_work_budget: CONTROL_LOOKUP_WORK_MAX,
    }
}

/// The time the changes of key are made at: the pair controls of `pair` run from 5 s to 50 s.
const NOW: i64 = 6 * S;

fn rk(t: &mut InhibitTable, old: u32, new: u32) -> ControlsRenamed {
    rk_listed(t, old, new).0
}

fn rk_listed(t: &mut InhibitTable, old: u32, new: u32) -> (ControlsRenamed, ControlChanges) {
    let mut changes = ControlChanges::default();
    let done = controls_rename_key(t, old, new, NOW, &mut changes);
    (done, changes)
}

fn suppressed(t: &mut InhibitTable, a: u32, b: u32, alert_start_ns: i64) -> bool {
    alert_control_suppress(t, &candidate(a, b, alert_start_ns)).unwrap()
}

// REQ: OA-CA-072
#[test]
fn a_pair_control_follows_the_renamed_key_and_stays_in_canonical_order() {
    // The old key is the smaller and the new one passes the partner: the pair reverses.
    let mut t = table();
    let id = pair(&mut t, 10, 20, 4 * S);
    let done = rk(&mut t, 10, 30);
    assert_eq!(
        done,
        ControlsRenamed {
            pairs: 1,
            ..ControlsRenamed::default()
        }
    );
    let c = pair_suppressions(&t)[0];
    assert_eq!((c.addr_a, c.addr_b, c.id), (20, 30, id));
    assert_eq!(
        (c.start_ns, c.end_ns, c.alert_start_ns),
        (5 * S, 50 * S, 4 * S)
    );
    assert!(suppressed(&mut t, 30, 20, 4 * S));
    assert!(!suppressed(&mut t, 10, 20, 4 * S));
    // The old key is the larger and the new one is below the partner: the pair reverses.
    let mut t = table();
    pair(&mut t, 10, 20, 4 * S);
    rk(&mut t, 20, 5);
    let c = pair_suppressions(&t)[0];
    assert_eq!((c.addr_a, c.addr_b), (5, 10));
    // The old key is the smaller and stays below the partner: no reversal.
    let mut t = table();
    pair(&mut t, 10, 20, 4 * S);
    rk(&mut t, 10, 5);
    let c = pair_suppressions(&t)[0];
    assert_eq!((c.addr_a, c.addr_b), (5, 20));
    // The old key is the larger and stays above the partner: no reversal.
    let mut t = table();
    pair(&mut t, 10, 20, 4 * S);
    rk(&mut t, 20, 30);
    let c = pair_suppressions(&t)[0];
    assert_eq!((c.addr_a, c.addr_b), (10, 30));
}

// REQ: OA-CA-072
#[test]
fn only_the_controls_that_name_the_old_key_move_and_each_is_counted() {
    let mut t = table();
    pair(&mut t, 10, 20, 4 * S);
    pair(&mut t, 20, 40, 4 * S);
    pair(&mut t, 30, 40, 4 * S);
    let done = rk(&mut t, 20, 25);
    assert_eq!(done.pairs, 2);
    let pairs: Vec<(u32, u32)> = pair_suppressions(&t)
        .iter()
        .map(|c| (c.addr_a, c.addr_b))
        .collect();
    assert_eq!(pairs, [(10, 25), (25, 40), (30, 40)]);
    assert_eq!(rk(&mut t, 99, 100), ControlsRenamed::default());
}

// REQ: OA-CA-072
#[test]
fn a_pair_control_between_the_two_keys_is_ended_counted_and_listed() {
    for (old, new) in [(10, 20), (20, 10)] {
        let mut t = table();
        let id = pair(&mut t, 10, 20, 4 * S);
        let (done, changes) = rk_listed(&mut t, old, new);
        assert_eq!(
            done,
            ControlsRenamed {
                pairs_removed: 1,
                ..ControlsRenamed::default()
            },
            "{old}->{new}"
        );
        // The record stays, as after an explicit removal, with its window cut at the change.
        let c = pair_suppressions(&t)[0];
        assert_eq!((c.addr_a, c.addr_b, c.id), (10, 20, id));
        assert_eq!((c.start_ns, c.end_ns), (5 * S, NOW));
        assert_eq!(
            changes.listed(),
            [ControlChange {
                id,
                kind: CONTROL_PAIR_REMOVED,
                alert_start_from_ns: 4 * S,
                alert_start_to_ns: 4 * S,
            }]
        );
        assert_eq!(changes.unlisted, 0);
        // Not in force from the change, and in force just before it.
        let mut before = candidate(10, 20, 4 * S);
        before.now_ns = NOW - 1;
        assert!(alert_control_suppress(&mut t, &before).unwrap());
        assert!(!suppressed(&mut t, 10, 20, 4 * S));
    }
}

// REQ: OA-CA-072
#[test]
fn a_pair_control_between_the_two_keys_that_has_ended_or_not_begun_is_cut_or_left_exactly() {
    // Ends exactly at the change: not in force, left, not counted.
    let mut t = table();
    pair_window(&mut t, 10, 20, 4 * S, (5 * S, NOW));
    let (done, changes) = rk_listed(&mut t, 10, 20);
    assert_eq!(done, ControlsRenamed::default());
    assert_eq!(changes.len, 0);
    assert_eq!(pair_suppressions(&t)[0].end_ns, NOW);
    // One tick after the change: in force, so ended.
    let mut t = table();
    let id2 = pair_window(&mut t, 10, 20, 4 * S, (5 * S, NOW + 1));
    let (done, changes) = rk_listed(&mut t, 10, 20);
    assert_eq!(done.pairs_removed, 1);
    assert_eq!(changes.listed()[0].id, id2);
    assert_eq!(pair_suppressions(&t)[0].end_ns, NOW);
    // Not begun (starts after the change): never in force.
    let mut t = table();
    pair_window(&mut t, 10, 20, 4 * S, (NOW + 5 * S, 50 * S));
    let (done, _) = rk_listed(&mut t, 10, 20);
    assert_eq!(done.pairs_removed, 1);
    let c = pair_suppressions(&t)[0];
    assert_eq!((c.start_ns, c.end_ns), (NOW, NOW));
}

// REQ: OA-CA-072
#[test]
fn every_control_a_change_touches_is_listed_with_its_id_and_kind() {
    let mut t = table();
    let carried = pair(&mut t, 10, 20, 4 * S);
    let between = pair(&mut t, 10, 30, 4 * S);
    let untouched = pair(&mut t, 20, 40, 4 * S);
    let g_carried = group(&mut t, &[10, 40, 50]);
    let g_joined = group(&mut t, &[10, 30, 60]);
    let (done, changes) = rk_listed(&mut t, 10, 30);
    assert_eq!(
        done,
        ControlsRenamed {
            pairs: 1,
            pairs_removed: 1,
            groups: 1,
            groups_joined: 1,
        }
    );
    let at = |id: u32, kind: u8, start: i64| ControlChange {
        id,
        kind,
        alert_start_from_ns: start,
        alert_start_to_ns: start,
    };
    assert_eq!(
        changes.listed(),
        [
            at(carried, CONTROL_PAIR_CARRIED, 4 * S),
            at(between, CONTROL_PAIR_REMOVED, 4 * S),
            at(g_carried, CONTROL_GROUP_CARRIED, 0),
            at(g_joined, CONTROL_GROUP_JOINED, 0),
        ]
    );
    assert_ne!(untouched, 0);
}

// REQ: OA-CA-072
#[test]
fn the_list_of_controls_holds_eight_and_counts_the_rest() {
    let mut t = table();
    let ids: Vec<u32> = (0..10).map(|n| pair(&mut t, 10, 100 + n, 4 * S)).collect();
    let (done, changes) = rk_listed(&mut t, 10, 5);
    assert_eq!(done.pairs, 10);
    assert_eq!(CONTROL_CHANGES_MAX, 8);
    assert_eq!(changes.len, 8);
    assert_eq!(changes.unlisted, 2);
    let listed: Vec<u32> = changes.listed().iter().map(|c| c.id).collect();
    assert_eq!(listed, ids[..8]);
    // Exactly eight is all listed.
    let mut t = table();
    for n in 0..8 {
        pair(&mut t, 10, 100 + n, 4 * S);
    }
    let (_, changes) = rk_listed(&mut t, 10, 5);
    assert_eq!((changes.len, changes.unlisted), (8, 0));
}

// REQ: OA-CA-072
#[test]
fn equal_or_zero_keys_change_nothing() {
    let mut t = table();
    pair(&mut t, 10, 20, 4 * S);
    group(&mut t, &[10, 20, 30]);
    for (old, new) in [(10, 10), (0, 10), (10, 0), (0, 0)] {
        assert_eq!(rk(&mut t, old, new), ControlsRenamed::default());
    }
    assert_eq!(pair_suppressions(&t)[0].addr_a, 10);
    assert_eq!(group_suppressions(&t)[0].members[..3], [10, 20, 30]);
}

fn members(t: &InhibitTable) -> (u8, Vec<u32>) {
    let g = group_suppressions(t)[0];
    (g.member_count, g.members[..4].to_vec())
}

// REQ: OA-CA-072
#[test]
fn a_group_control_follows_the_renamed_key_and_stays_sorted() {
    let mut t = table();
    let id = group(&mut t, &[10, 20, 30]);
    let done = rk(&mut t, 20, 35);
    assert_eq!(
        done,
        ControlsRenamed {
            groups: 1,
            ..ControlsRenamed::default()
        }
    );
    assert_eq!(members(&t), (3, vec![10, 30, 35, 0]));
    assert_eq!(group_suppressions(&t)[0].id, id);
    assert!(suppressed(&mut t, 10, 35, 4 * S));
    assert!(!suppressed(&mut t, 10, 20, 4 * S));
    rk(&mut t, 30, 5);
    assert_eq!(members(&t), (3, vec![5, 10, 35, 0]));
    // A key that is not a member leaves it.
    assert_eq!(rk(&mut t, 99, 100), ControlsRenamed::default());
    assert_eq!(members(&t), (3, vec![5, 10, 35, 0]));
}

// REQ: OA-CA-072
#[test]
fn a_group_that_held_both_keys_loses_the_old_member() {
    // The old member is the first, the middle and the last in turn.
    for (old, expected) in [(10, vec![20, 30]), (20, vec![10, 30]), (30, vec![10, 20])] {
        let kept = expected[0];
        let mut t = table();
        group(&mut t, &[10, 20, 30]);
        let done = rk(&mut t, old, kept);
        assert_eq!(
            done,
            ControlsRenamed {
                groups_joined: 1,
                ..ControlsRenamed::default()
            },
            "{old}"
        );
        let (count, listed) = members(&t);
        assert_eq!(count, 2, "{old}");
        assert_eq!(listed[..2], expected, "{old}");
        assert_eq!(listed[2..], [0, 0], "{old}");
    }
}

// REQ: OA-CA-072
#[test]
fn the_alert_start_of_the_pair_controls_of_a_joined_alert_follows_the_kept_alert() {
    let mut t = table();
    pair(&mut t, 10, 20, 4 * S);
    pair(&mut t, 10, 20, 3 * S);
    pair(&mut t, 10, 30, 4 * S);
    pair(&mut t, 20, 30, 4 * S);
    let mut changes = ControlChanges::default();
    assert_eq!(
        controls_move_alert_start(&mut t, &mut changes, 10, 20, 4 * S, 2 * S),
        1
    );
    let starts: Vec<(u32, u32, i64)> = pair_suppressions(&t)
        .iter()
        .map(|c| (c.addr_a, c.addr_b, c.alert_start_ns))
        .collect();
    assert_eq!(
        starts,
        [
            (10, 20, 2 * S),
            (10, 20, 3 * S),
            (10, 30, 4 * S),
            (20, 30, 4 * S)
        ]
    );
    assert!(suppressed(&mut t, 20, 10, 2 * S));
    assert_eq!(
        controls_move_alert_start(&mut t, &mut changes, 10, 20, 4 * S, 2 * S),
        0
    );
}

// The pair control names the alert start of its own alert. When the alerts of the pair join, the
// control of the alert that goes follows the one that stands (from its start to the kept start), and
// the control of any other start of the pair, including the kept alert's own, does not move: a
// control whose start differs from the kept alert's still hides only the alert it named.
// REQ: OA-CA-072
#[test]
fn only_the_control_of_the_alert_that_goes_moves_to_the_start_of_the_alert_that_stands() {
    let mut t = table();
    // The alert of the old key (10, 20) began at 4 s; the new key (30) had the alert (20, 30) from 2 s
    // and a control for another start of the pair, 3 s.
    let goes = pair(&mut t, 10, 20, 4 * S);
    let stands = pair(&mut t, 20, 30, 2 * S);
    let other = pair(&mut t, 20, 30, 3 * S);
    // Carried first, as the session does; then the controls of the alert that goes follow.
    let (done, mut changes) = rk_listed(&mut t, 10, 30);
    assert_eq!(done.pairs, 1);
    let moved = controls_move_alert_start(&mut t, &mut changes, 20, 30, 4 * S, 2 * S);
    assert_eq!(moved, 1);
    let starts: Vec<(u32, u32, u32, i64)> = pair_suppressions(&t)
        .iter()
        .map(|c| (c.id, c.addr_a, c.addr_b, c.alert_start_ns))
        .collect();
    assert_eq!(
        starts,
        [
            (goes, 20, 30, 2 * S),
            (stands, 20, 30, 2 * S),
            (other, 20, 30, 3 * S)
        ]
    );
    assert_eq!(
        changes.listed(),
        [ControlChange {
            id: goes,
            kind: CONTROL_PAIR_ON_JOINED_ALERT,
            alert_start_from_ns: 4 * S,
            alert_start_to_ns: 2 * S,
        }]
    );
    // The control of the other start hides the 3 s alert only: not the kept alert's start through
    // it, and not the start that went.
    assert!(suppressed(&mut t, 20, 30, 3 * S));
    assert!(suppressed(&mut t, 20, 30, 2 * S));
    assert!(!suppressed(&mut t, 20, 30, 4 * S));
    // A start no control names is not hidden.
    assert!(!suppressed(&mut t, 20, 30, 5 * S));
}

// A control moved that the change did not list as carried is listed with both starts.
// REQ: OA-CA-072
#[test]
fn a_moved_control_not_listed_as_carried_is_listed_with_both_starts() {
    let mut t = table();
    let id = pair(&mut t, 10, 20, 4 * S);
    let mut changes = ControlChanges::default();
    controls_move_alert_start(&mut t, &mut changes, 10, 20, 4 * S, 2 * S);
    assert_eq!(
        changes.listed(),
        [ControlChange {
            id,
            kind: CONTROL_PAIR_ON_JOINED_ALERT,
            alert_start_from_ns: 4 * S,
            alert_start_to_ns: 2 * S,
        }]
    );
}

// Of several controls carried by one change, the move of one alert start rewrites the entry of
// that control only; the others keep their kind and starts.
// REQ: OA-CA-072
#[test]
fn a_move_of_one_alert_start_changes_the_list_entry_of_that_control_only() {
    let mut t = table();
    let first = pair(&mut t, 10, 20, 4 * S);
    let second = pair(&mut t, 10, 30, 4 * S);
    let (done, mut changes) = rk_listed(&mut t, 10, 5);
    assert_eq!(done.pairs, 2);
    assert_eq!(
        controls_move_alert_start(&mut t, &mut changes, 5, 30, 4 * S, 2 * S),
        1
    );
    let at = |id: u32, kind: u8, to: i64| ControlChange {
        id,
        kind,
        alert_start_from_ns: 4 * S,
        alert_start_to_ns: to,
    };
    assert_eq!(
        changes.listed(),
        [
            at(first, CONTROL_PAIR_CARRIED, 4 * S),
            at(second, CONTROL_PAIR_ON_JOINED_ALERT, 2 * S),
        ]
    );
    // And the other way round: the first moves, the second is as it was.
    let mut t = table();
    let first = pair(&mut t, 10, 20, 4 * S);
    let second = pair(&mut t, 10, 30, 4 * S);
    let (_, mut changes) = rk_listed(&mut t, 10, 5);
    controls_move_alert_start(&mut t, &mut changes, 5, 20, 4 * S, 3 * S);
    assert_eq!(
        changes.listed(),
        [
            at(first, CONTROL_PAIR_ON_JOINED_ALERT, 3 * S),
            at(second, CONTROL_PAIR_CARRIED, 4 * S),
        ]
    );
}
