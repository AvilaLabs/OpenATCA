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

fn transfer(flight: u64, from: u32, to: u32) -> PlanItem {
    PlanItem::Transfer {
        flight,
        from: pid(from),
        to: pid(to),
        reason: TransferReason::SectorMoved,
    }
}

fn flag(flight: u64, owner: u32, reason: OwnerReason) -> PlanItem {
    PlanItem::OwnerNeedsAction {
        flight,
        owner: pid(owner),
        reason,
    }
}

fn handoff(
    flight: u64,
    from: u32,
    to: u32,
    flag: HandoffFlag,
    sending: Sending,
    receiving: Receiving,
) -> PlanItem {
    PlanItem::Handoff {
        flight,
        from: pid(from),
        to: pid(to),
        flag,
        sending,
        receiving,
    }
}

/// Runs the merge on `flights` and returns the plan.
fn merged(flights: &[FlightRecord]) -> Vec<PlanItem> {
    let mut p = four();
    let t = merge_1_into_0();
    let mut out = blank(16);
    let a = p.change(&req(&t, 10), flights, &mut out).unwrap();
    out.truncate(a.plan_len);
    out
}

// REQ: OA-FLT-050
#[test]
fn owner_still_holding_its_control_sector_is_unchanged() {
    let flights = [fl(1, 0, own(0)), fl(2, 2, own(2)), fl(3, 3, own(3))];
    assert_eq!(merged(&flights), Vec::<PlanItem>::new());
}

// REQ: OA-FLT-050
#[test]
fn owner_of_a_moved_control_sector_is_transferred() {
    assert_eq!(merged(&[fl(5, 1, own(1))]), vec![transfer(5, 1, 0)]);
}

// REQ: OA-FLT-050
#[test]
fn flight_accepted_early_follows_its_control_sector() {
    // Position 1 accepted a flight still physically in sector 2; its control sector is 1. Sector
    // 1 moves to position 3, and the flight goes with it.
    let mut p = four();
    let t = vec![asg(0, 0), asg(1, 3), asg(2, 2), asg(3, 3)];
    let mut out = blank(4);
    let a = p
        .change(&req(&t, 10), &[fl(1, 1, own(1))], &mut out)
        .unwrap();
    assert_eq!(a.plan_len, 1);
    assert_eq!(out[0], transfer(1, 1, 3));
}

// REQ: OA-FLT-050
#[test]
fn owner_that_never_held_the_control_sector_is_listed_not_moved() {
    // Position 3 owns a flight under sector 1. It is not the holder being replaced.
    assert_eq!(
        merged(&[fl(5, 1, own(3))]),
        vec![flag(5, 3, OwnerReason::OwnerDoesNotHoldSector)]
    );
    // And it is listed even when the change does not touch the sector.
    assert_eq!(
        merged(&[fl(5, 2, own(3))]),
        vec![flag(5, 3, OwnerReason::OwnerDoesNotHoldSector)]
    );
}

// REQ: OA-FLT-050
#[test]
fn owner_holding_no_sector_wins_over_not_holding_the_control_sector() {
    // Position 1 holds nothing after the merge and never held sector 2.
    assert_eq!(
        merged(&[fl(5, 2, own(1))]),
        vec![flag(5, 1, OwnerReason::OwnerHoldsNoSector)]
    );
}

// REQ: OA-FLT-050
#[test]
fn a_transferred_owner_is_not_also_flagged() {
    // Position 1 held sector 1 and holds nothing after: a transfer, not a flag.
    assert_eq!(merged(&[fl(5, 1, own(1))]), vec![transfer(5, 1, 0)]);
}

// REQ: OA-FLT-050
#[test]
fn flight_without_owner_is_never_listed() {
    let flights = [fl(5, 1, Owner::None), fl(6, 2, Owner::None)];
    assert_eq!(merged(&flights), Vec::<PlanItem>::new());
}

// REQ: OA-FLT-050
#[test]
fn a_swap_transfers_both_ways() {
    let mut p = four();
    let t = vec![asg(0, 1), asg(1, 0), asg(2, 2), asg(3, 3)];
    let flights = [fl(1, 0, own(0)), fl(2, 1, own(1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 2);
    assert_eq!((out[0], out[1]), (transfer(1, 0, 1), transfer(2, 1, 0)));
}

// REQ: OA-FLT-051
#[test]
fn handoff_with_both_sides_holding_is_retained() {
    let h = handoff(
        1,
        2,
        3,
        HandoffFlag::Retained,
        Sending::Holds,
        Receiving::Holds,
    );
    assert_eq!(merged(&[fl(1, 2, ho(2, 3, 3))]), vec![h]);
}

// REQ: OA-FLT-051
#[test]
fn receiving_sector_moved_names_the_new_holder() {
    let h = handoff(
        1,
        2,
        3,
        HandoffFlag::NeedsAction,
        Sending::Holds,
        Receiving::ReceivingSectorMoved { new_holder: pid(0) },
    );
    assert_eq!(merged(&[fl(1, 2, ho(2, 3, 1))]), vec![h]);
}

// REQ: OA-FLT-051
#[test]
fn receiver_holding_no_sector_wins_over_receiving_sector_moved() {
    // Position 1 holds nothing after the merge, and to_sector 1 went to position 0.
    let h = handoff(
        1,
        2,
        1,
        HandoffFlag::NeedsAction,
        Sending::Holds,
        Receiving::ReceiverHoldsNoSector,
    );
    assert_eq!(merged(&[fl(1, 2, ho(2, 1, 1))]), vec![h]);
}

// REQ: OA-FLT-051
#[test]
fn sending_sector_moved_names_the_new_holder_whatever_the_receiver_holds() {
    let h = handoff(
        1,
        1,
        2,
        HandoffFlag::NeedsAction,
        Sending::SendingSectorMoved { new_holder: pid(0) },
        Receiving::Holds,
    );
    assert_eq!(merged(&[fl(1, 1, ho(1, 2, 2))]), vec![h]);
    // Even when the receiver is the new holder of the control sector.
    let h = handoff(
        2,
        1,
        0,
        HandoffFlag::NeedsAction,
        Sending::SendingSectorMoved { new_holder: pid(0) },
        Receiving::Holds,
    );
    assert_eq!(merged(&[fl(2, 1, ho(1, 0, 1))]), vec![h]);
}

// REQ: OA-FLT-051
#[test]
fn both_sides_moved_gives_one_item_with_both_facts() {
    let h = handoff(
        1,
        1,
        3,
        HandoffFlag::NeedsAction,
        Sending::SendingSectorMoved { new_holder: pid(0) },
        Receiving::ReceivingSectorMoved { new_holder: pid(0) },
    );
    assert_eq!(merged(&[fl(1, 1, ho(1, 3, 1))]), vec![h]);
}

// REQ: OA-FLT-051
#[test]
fn sender_that_never_held_the_control_sector_is_flagged() {
    let h = handoff(
        1,
        3,
        2,
        HandoffFlag::NeedsAction,
        Sending::SenderDoesNotHoldSector { holder: pid(2) },
        Receiving::Holds,
    );
    assert_eq!(merged(&[fl(1, 2, ho(3, 2, 2))]), vec![h]);
}

// REQ: OA-FLT-051
#[test]
fn plan_is_transfers_then_owner_flags_then_handoffs_each_ascending() {
    let mut p = four();
    let t = vec![asg(0, 3), asg(1, 3), asg(2, 3), asg(3, 3)];
    let flights = [
        fl(30, 0, own(0)),
        fl(10, 1, own(1)),
        fl(20, 2, own(2)),
        fl(7, 3, own(0)),
        fl(4, 3, own(1)),
        fl(5, 2, ho(2, 3, 3)),
        fl(1, 0, ho(0, 1, 1)),
    ];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    let ids: Vec<(u8, u64)> = out[..a.plan_len]
        .iter()
        .map(|i| {
            let kind = match i {
                PlanItem::Transfer { .. } => 0,
                PlanItem::OwnerNeedsAction { .. } => 1,
                PlanItem::Handoff { .. } => 2,
            };
            (kind, item_flight(i))
        })
        .collect();
    assert_eq!(
        ids,
        vec![(0, 10), (0, 20), (0, 30), (1, 4), (1, 7), (2, 1), (2, 5)]
    );
    assert_eq!(a.audit.transfers, 3);
    assert_eq!(a.audit.owners_needing_action, 2);
}

// REQ: OA-FLT-052
#[test]
fn audit_record_says_what_changed() {
    let mut p = four();
    let t = vec![asg(0, 0), asg(1, 0), asg(2, 3), asg(3, 3)];
    let flights = [
        fl(1, 1, own(1)),
        fl(2, 2, ho(2, 0, 0)),
        fl(3, 3, ho(3, 3, 3)),
        fl(4, 0, own(3)),
    ];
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
    assert_eq!(r.owners_needing_action, 1);
    // Flight 2's sender lost sector 2; flight 3 holds on both sides.
    assert_eq!((r.handoffs_retained, r.handoffs_needs_action), (1, 1));
    assert_eq!(a.plan_len, 4);
    assert_eq!(p.version(), 11);
}

// REQ: OA-FLT-052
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

// REQ: OA-FLT-049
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

// REQ: OA-FLT-052
#[test]
fn undo_is_an_ordinary_change_with_a_new_version() {
    let mut p = four();
    let before = config_of(&p);
    let t = merge_1_into_0();
    let mut flights = vec![fl(1, 1, own(1)), fl(2, 0, own(0)), fl(3, 1, ho(1, 0, 1))];
    let mut out = blank(8);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 2);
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
    // Flight 1 goes back because it is owned by the holder just before the undo; flight 2 never
    // left sector 0 and stays. Flight 3's receiver no longer holds sector 1.
    assert_eq!(out[0], transfer(1, 0, 1));
    assert_eq!(u.plan_len, 2);
    assert_eq!(
        out[1],
        handoff(
            3,
            1,
            0,
            HandoffFlag::NeedsAction,
            Sending::Holds,
            Receiving::ReceivingSectorMoved { new_holder: pid(1) }
        )
    );
    // After the undo, the "previous" configuration is the merged one.
    assert_eq!(previous_of(&p).unwrap(), {
        let mut m = config_of(&p);
        m[1] = asg(1, 0);
        m
    });
}

// REQ: OA-FLT-052
#[test]
fn undo_does_not_move_a_flight_a_controller_handed_on_in_between_but_lists_it() {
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
    assert_eq!(u.plan_len, 1);
    assert_eq!(out[0], flag(1, 2, OwnerReason::OwnerDoesNotHoldSector));
}

// REQ: OA-FLT-052
#[test]
fn undo_moves_a_flight_whose_control_sector_is_back_in_play_and_not_one_that_left() {
    let mut p = four();
    let t = merge_1_into_0();
    // Flight 1 was transferred to position 0, then its control sector became 2 (not moved by
    // either change). Flight 2 came under sector 1 owned by position 0.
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
    assert_eq!(u.plan_len, 2);
    assert_eq!(out[0], transfer(2, 0, 1));
    assert_eq!(out[1], flag(1, 0, OwnerReason::OwnerDoesNotHoldSector));
}

// REQ: OA-FLT-052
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

// REQ: OA-FLT-052
#[test]
fn no_previous_before_the_first_change() {
    let p = four();
    assert!(p.previous_assignment_at(0).is_none());
    assert!(p.assignment_at(4).is_none());
    assert!(p.assignment_at(3).is_some());
    assert_eq!(p.holder_of(&sid(2)), Some(pid(2)));
    assert_eq!(p.holder_of(&sid(9)), None);
}

// REQ: OA-FLT-049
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

// REQ: OA-FLT-049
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
