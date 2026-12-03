//! What a change does to each kind of flight, the plan's order, the audit record and undo.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_sector_plan::*;

/// Sectors 0..4, positions 0..4: sector s at position s. Version 10.
fn four() -> SectorPlan {
    plan_of(4, 4)
}

/// Sector 1 moves from position 1 to position 0.
fn merge_1_into_0() -> Vec<Assignment> {
    vec![asg(0, 0), asg(1, 0), asg(2, 2), asg(3, 3)]
}

#[test]
fn owner_still_holding_its_sector_is_unchanged() {
    let mut p = four();
    let t = merge_1_into_0();
    let flights = [fl(1, 0, own(0)), fl(2, 2, own(2)), fl(3, 3, own(3))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 0);
    assert_eq!(a.audit.transfers, 0);
}

#[test]
fn owner_of_a_moved_sector_is_transferred() {
    let mut p = four();
    let t = merge_1_into_0();
    let flights = [fl(5, 1, own(1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 1);
    assert_eq!(
        out[0],
        PlanItem::Transfer {
            flight: 5,
            from: pid(1),
            to: pid(0),
            reason: TransferReason::SectorMoved
        }
    );
    assert_eq!(a.audit.transfers, 1);
}

#[test]
fn owner_that_never_held_the_sector_is_left_alone_even_when_the_sector_moves() {
    let mut p = four();
    let t = merge_1_into_0();
    // Position 3 owns a flight in sector 1; sector 1 moves from 1 to 0. Position 3 is not the
    // holder it is leaving, so nothing is taken from it.
    let flights = [fl(5, 1, own(3))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 0);
}

#[test]
fn flight_without_owner_stays_without_one() {
    let mut p = four();
    let t = merge_1_into_0();
    let flights = [fl(5, 1, Owner::None)];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 0);
}

#[test]
fn a_swap_transfers_both_ways() {
    let mut p = four();
    let t = vec![asg(0, 1), asg(1, 0), asg(2, 2), asg(3, 3)];
    let flights = [fl(1, 0, own(0)), fl(2, 1, own(1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 2);
    assert_eq!(
        (out[0], out[1]),
        (
            PlanItem::Transfer {
                flight: 1,
                from: pid(0),
                to: pid(1),
                reason: TransferReason::SectorMoved
            },
            PlanItem::Transfer {
                flight: 2,
                from: pid(1),
                to: pid(0),
                reason: TransferReason::SectorMoved
            }
        )
    );
}

fn handoff_item(out: &PlanItem) -> (u64, PositionId, PositionId, HandoffFlag, HandoffReason) {
    match out {
        PlanItem::Handoff {
            flight,
            from,
            to,
            flag,
            reason,
        } => (*flight, *from, *to, *flag, *reason),
        other => panic!("not a handoff: {other:?}"),
    }
}

#[test]
fn handoff_in_an_unmoved_sector_is_retained() {
    let mut p = four();
    let t = merge_1_into_0();
    let flights = [fl(1, 2, ho(2, 3))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 1);
    assert_eq!(
        handoff_item(&out[0]),
        (
            1,
            pid(2),
            pid(3),
            HandoffFlag::Retained,
            HandoffReason::SectorUnchanged
        )
    );
    assert_eq!(
        (a.audit.handoffs_retained, a.audit.handoffs_needs_action),
        (1, 0)
    );
}

#[test]
fn handoff_to_the_new_holder_of_a_moved_sector_is_retained() {
    let mut p = four();
    let t = merge_1_into_0();
    // Flight in sector 1, handed from position 1 to position 0, which now holds sector 1.
    let flights = [fl(1, 1, ho(1, 0))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(
        handoff_item(&out[0]),
        (
            1,
            pid(1),
            pid(0),
            HandoffFlag::Retained,
            HandoffReason::ReceiverHoldsSector
        )
    );
    assert_eq!(a.plan_len, 1);
}

#[test]
fn handoff_in_a_moved_sector_to_someone_else_needs_action() {
    let mut p = four();
    let t = merge_1_into_0();
    let flights = [fl(1, 1, ho(1, 2))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(
        handoff_item(&out[0]),
        (
            1,
            pid(1),
            pid(2),
            HandoffFlag::NeedsAction,
            HandoffReason::SectorMoved
        )
    );
    assert_eq!(
        (a.audit.handoffs_retained, a.audit.handoffs_needs_action),
        (0, 1)
    );
}

#[test]
fn handoff_to_a_position_left_with_no_sector_needs_action() {
    let mut p = four();
    let t = merge_1_into_0();
    // Position 1 holds nothing after the change. The flight's sector (2) did not move.
    let flights = [fl(1, 2, ho(2, 1))];
    let mut out = blank(8);
    p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(
        handoff_item(&out[0]),
        (
            1,
            pid(2),
            pid(1),
            HandoffFlag::NeedsAction,
            HandoffReason::ReceiverHoldsNoSector
        )
    );
}

#[test]
fn the_empty_receiver_reason_wins_over_the_moved_sector_reason() {
    let mut p = four();
    let t = merge_1_into_0();
    // Sector 1 moved and the receiver, position 1, holds nothing now.
    let flights = [fl(1, 1, ho(0, 1))];
    let mut out = blank(8);
    p.change(&req(&t, 10), &flights, &mut out).unwrap();
    let (_, _, _, flag, reason) = handoff_item(&out[0]);
    assert_eq!(
        (flag, reason),
        (
            HandoffFlag::NeedsAction,
            HandoffReason::ReceiverHoldsNoSector
        )
    );
}

#[test]
fn handoff_is_listed_even_when_the_owner_would_have_moved() {
    let mut p = four();
    let t = merge_1_into_0();
    let flights = [fl(1, 1, ho(1, 0)), fl(2, 1, own(1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    // The transfer comes first, the handoff after, though flight 1 has the lower handle.
    assert_eq!(a.plan_len, 2);
    assert!(matches!(out[0], PlanItem::Transfer { flight: 2, .. }));
    assert!(matches!(out[1], PlanItem::Handoff { flight: 1, .. }));
}

#[test]
fn plan_is_ascending_by_flight_within_each_kind() {
    let mut p = four();
    let t = vec![asg(0, 3), asg(1, 3), asg(2, 3), asg(3, 3)];
    let flights = [
        fl(30, 0, own(0)),
        fl(10, 1, own(1)),
        fl(20, 2, own(2)),
        fl(5, 2, ho(2, 3)),
        fl(1, 0, ho(0, 1)),
    ];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    let ids: Vec<(bool, u64)> = out[..a.plan_len]
        .iter()
        .map(|i| match i {
            PlanItem::Transfer { flight, .. } => (false, *flight),
            PlanItem::Handoff { flight, .. } => (true, *flight),
        })
        .collect();
    assert_eq!(
        ids,
        vec![(false, 10), (false, 20), (false, 30), (true, 1), (true, 5)]
    );
}

#[test]
fn audit_record_says_what_changed() {
    let mut p = four();
    let t = vec![asg(0, 0), asg(1, 0), asg(2, 3), asg(3, 3)];
    let flights = [fl(1, 1, own(1)), fl(2, 2, ho(2, 0)), fl(3, 3, ho(3, 3))];
    let mut out = blank(8);
    let c = Change {
        target: &t,
        expected_version: 10,
        principal: 4242,
        time_ns: 99_000_000_001,
    };
    let a = p.change(&c, &flights, &mut out).unwrap();
    let r = a.audit;
    assert_eq!((r.version_before, r.version_after), (10, 11));
    assert_eq!((r.principal, r.time_ns), (4242, 99_000_000_001));
    assert_eq!(r.moved_len, 2);
    assert_eq!(
        r.moved[0],
        SectorMove {
            sector: sid(1),
            from: pid(1),
            to: pid(0)
        }
    );
    assert_eq!(
        r.moved[1],
        SectorMove {
            sector: sid(2),
            from: pid(2),
            to: pid(3)
        }
    );
    assert_eq!(r.transfers, 1);
    // Flight 2: sector 2 moved to 3, receiver 0 does not hold it: needs action. Flight 3: its
    // sector did not move.
    assert_eq!((r.handoffs_retained, r.handoffs_needs_action), (1, 1));
    assert_eq!(a.plan_len, 3);
    assert_eq!(p.version(), 11);
}

#[test]
fn a_change_that_moves_nothing_is_still_a_change() {
    let mut p = four();
    let t = config_of(&p);
    let mut out = blank(1);
    let a = p.change(&req(&t, 10), &[], &mut out).unwrap();
    assert_eq!((a.audit.version_before, a.audit.version_after), (10, 11));
    assert_eq!(a.audit.moved_len, 0);
    assert_eq!(p.counts().accepted, 1);
}

#[test]
fn target_order_does_not_matter() {
    let mut a = four();
    let mut b = four();
    let t = merge_1_into_0();
    let mut r = t.clone();
    r.reverse();
    let flights = [fl(1, 1, own(1))];
    let mut o1 = blank(4);
    let mut o2 = blank(4);
    let x = a.change(&req(&t, 10), &flights, &mut o1).unwrap();
    let y = b.change(&req(&r, 10), &flights, &mut o2).unwrap();
    assert_eq!(x, y);
    assert_eq!(o1, o2);
    assert!(a.same_state(&b));
}

#[test]
fn undo_is_an_ordinary_change_with_a_new_version() {
    let mut p = four();
    let before = config_of(&p);
    let t = merge_1_into_0();
    let mut flights = vec![fl(1, 1, own(1)), fl(2, 0, own(0)), fl(3, 1, ho(1, 0))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    apply(&mut flights, &out[..a.plan_len]);
    assert_eq!(flights[0].owner, own(0));

    // The undo target is the previous configuration, at the current version.
    let back: Vec<Assignment> = (0..4)
        .map(|i| p.previous_assignment_at(i).unwrap())
        .collect();
    assert_eq!(back, before);
    let u = p.change(&req(&back, 11), &flights, &mut out).unwrap();
    assert_eq!((u.audit.version_before, u.audit.version_after), (11, 12));
    assert_eq!(config_of(&p), before);
    // Flight 1 goes back to position 1 only because it is owned by the sector's holder just
    // before the undo; flight 2 never left sector 0 and stays.
    assert_eq!(
        out[0],
        PlanItem::Transfer {
            flight: 1,
            from: pid(0),
            to: pid(1),
            reason: TransferReason::SectorMoved
        }
    );
    assert_eq!(u.plan_len, 2);
    assert!(matches!(out[1], PlanItem::Handoff { flight: 3, .. }));
    // After the undo, the "previous" configuration is the merged one: undo of undo is a change.
    assert_eq!(previous_of(&p).unwrap(), {
        let mut m = config_of(&p);
        m[1] = asg(1, 0);
        m
    });
}

#[test]
fn undo_leaves_a_flight_a_controller_handed_on_in_between() {
    let mut p = four();
    let t = merge_1_into_0();
    let mut flights = vec![fl(1, 1, own(1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    apply(&mut flights, &out[..a.plan_len]);
    // A controller hands the flight to position 2 afterwards.
    flights[0].owner = own(2);
    let back: Vec<Assignment> = (0..4)
        .map(|i| p.previous_assignment_at(i).unwrap())
        .collect();
    let u = p.change(&req(&back, 11), &flights, &mut out).unwrap();
    assert_eq!(u.plan_len, 0);
}

#[test]
fn undo_moves_a_flight_that_arrived_after_the_first_change_and_not_one_that_left() {
    let mut p = four();
    let t = merge_1_into_0();
    // Flight 1 was in sector 1 and was transferred to position 0, then flew into sector 2
    // (not moved by either change). Flight 2 entered sector 1 under position 0.
    let mut flights = vec![fl(1, 1, own(1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    apply(&mut flights, &out[..a.plan_len]);
    flights[0].sector = sid(2);
    flights.push(fl(2, 1, own(0)));
    let back: Vec<Assignment> = (0..4)
        .map(|i| p.previous_assignment_at(i).unwrap())
        .collect();
    let u = p.change(&req(&back, 11), &flights, &mut out).unwrap();
    assert_eq!(u.plan_len, 1);
    assert!(matches!(
        out[0],
        PlanItem::Transfer {
            flight: 2,
            from: _,
            to: _,
            ..
        }
    ));
    assert_eq!(
        out[0],
        PlanItem::Transfer {
            flight: 2,
            from: pid(0),
            to: pid(1),
            reason: TransferReason::SectorMoved
        }
    );
}

#[test]
fn undo_with_the_old_version_is_stale() {
    let mut p = four();
    let t = merge_1_into_0();
    let mut out = blank(2);
    p.change(&req(&t, 10), &[], &mut out).unwrap();
    let back: Vec<Assignment> = (0..4)
        .map(|i| p.previous_assignment_at(i).unwrap())
        .collect();
    assert_eq!(
        p.change(&req(&back, 10), &[], &mut out).unwrap_err(),
        Refusal::StaleVersion
    );
}

#[test]
fn no_previous_before_the_first_change() {
    let p = four();
    assert!(p.previous_assignment_at(0).is_none());
    assert!(p.assignment_at(4).is_none());
    assert!(p.assignment_at(3).is_some());
    assert_eq!(p.holder_of(&sid(2)), Some(pid(2)));
    assert_eq!(p.holder_of(&sid(9)), None);
}

#[test]
fn registration_order_does_not_matter() {
    let mut a = SectorPlan::new(1);
    let mut b = SectorPlan::new(1);
    for n in [3, 1, 2] {
        a.add_sector(sid(n)).unwrap();
        a.add_position(pid(n)).unwrap();
    }
    for n in [1, 2, 3] {
        b.add_sector(sid(n)).unwrap();
        b.add_position(pid(n)).unwrap();
    }
    let init = [asg(1, 1), asg(2, 1), asg(3, 3)];
    a.configure(&init).unwrap();
    b.configure(&init).unwrap();
    assert!(a.same_state(&b));
    assert_eq!(config_of(&a), vec![asg(1, 1), asg(2, 1), asg(3, 3)]);
}

#[test]
fn a_position_may_hold_no_sector_and_one_may_hold_all() {
    let mut p = SectorPlan::new(1);
    p.add_sector(sid(1)).unwrap();
    p.add_sector(sid(2)).unwrap();
    p.add_position(pid(1)).unwrap();
    p.add_position(pid(2)).unwrap();
    p.configure(&[asg(1, 1), asg(2, 1)]).unwrap();
    let mut out = blank(1);
    p.change(&req(&[asg(1, 2), asg(2, 2)], 1), &[], &mut out)
        .unwrap();
    assert_eq!(p.holder_of(&sid(1)), Some(pid(2)));
}
