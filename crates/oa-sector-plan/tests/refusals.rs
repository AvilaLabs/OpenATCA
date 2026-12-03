//! Each refusal has its own variant and counter, a boundary at the limit and one past, and a
//! refused call changes nothing but its own counter.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_sector_plan::*;

/// Every count except `which` is zero, and `which` is `n`.
fn only(p: &SectorPlan, which: Refusal, n: u64) {
    for r in REFUSALS {
        let want = if r == which { n } else { 0 };
        assert_eq!(p.counts().refused(r), want, "count of {r:?}");
    }
}

// REQ: OA-FLT-049
#[test]
fn refusal_table_matches_the_indexes() {
    assert_eq!(REFUSALS.len(), REFUSAL_COUNT);
    for (i, r) in REFUSALS.iter().enumerate() {
        assert_eq!(r.index(), i);
    }
}

// REQ: OA-FLT-053
#[test]
fn limits_are_the_stated_ones() {
    assert_eq!(MAX_SECTORS, 128);
    assert_eq!(MAX_POSITIONS, 128);
    assert_eq!(MAX_FLIGHTS, 4096);
}

/// A refused change leaves the plan, the output slice and the flights as they were.
fn refused(
    p: &mut SectorPlan,
    target: &[Assignment],
    version: u64,
    flights: &[FlightRecord],
    out_len: usize,
) -> Refusal {
    let before = p.clone();
    let mut out = vec![SENTINEL; out_len];
    let e = p
        .change(&req(target, version), flights, &mut out)
        .unwrap_err();
    assert!(p.same_state(&before), "state changed by a refusal");
    assert!(
        out.iter().all(|i| *i == SENTINEL),
        "output written by a refusal"
    );
    e
}

// REQ: OA-FLT-053
#[test]
fn sector_table_boundary() {
    let mut p = SectorPlan::new(1);
    for n in 0..MAX_SECTORS as u32 {
        p.add_sector(sid(n)).unwrap();
    }
    assert_eq!(p.sector_count(), MAX_SECTORS);
    only(&p, Refusal::SectorTableFull, 0);
    assert_eq!(
        p.add_sector(sid(MAX_SECTORS as u32)),
        Err(Refusal::SectorTableFull)
    );
    assert_eq!(p.sector_count(), MAX_SECTORS);
    only(&p, Refusal::SectorTableFull, 1);
    // A repeat is a duplicate, even in a full table.
    assert_eq!(p.add_sector(sid(5)), Err(Refusal::DuplicateSector));
    assert_eq!(p.counts().refused(Refusal::DuplicateSector), 1);
}

// REQ: OA-FLT-053
#[test]
fn position_table_boundary() {
    let mut p = SectorPlan::new(1);
    for n in 0..MAX_POSITIONS as u32 {
        p.add_position(pid(n)).unwrap();
    }
    assert_eq!(p.position_count(), MAX_POSITIONS);
    assert_eq!(
        p.add_position(pid(MAX_POSITIONS as u32)),
        Err(Refusal::PositionTableFull)
    );
    only(&p, Refusal::PositionTableFull, 1);
    assert_eq!(p.add_position(pid(0)), Err(Refusal::DuplicatePosition));
    assert_eq!(p.counts().refused(Refusal::DuplicatePosition), 1);
}

// REQ: OA-FLT-053
#[test]
fn full_tables_still_configure_and_change() {
    let mut p = SectorPlan::new(1);
    for n in 0..MAX_SECTORS as u32 {
        p.add_sector(sid(n)).unwrap();
        p.add_position(pid(n)).unwrap();
    }
    let init: Vec<Assignment> = (0..128).map(|n| asg(n, n)).collect();
    p.configure(&init).unwrap();
    let all_to_zero: Vec<Assignment> = (0..128).map(|n| asg(n, 0)).collect();
    let mut out = blank(0);
    let a = p.change(&req(&all_to_zero, 1), &[], &mut out).unwrap();
    assert_eq!(a.audit.moved_len, 127);
    assert_eq!(a.audit.moved[0].sector, sid(1));
    assert_eq!(a.audit.moved[126].sector, sid(127));
}

// REQ: OA-FLT-049
#[test]
fn zero_ids_are_not_stated() {
    let mut p = SectorPlan::new(1);
    assert_eq!(p.add_sector([0; 8]), Err(Refusal::IdNotStated));
    assert_eq!(p.add_position([0; 8]), Err(Refusal::IdNotStated));
    assert_eq!(p.counts().refused(Refusal::IdNotStated), 2);
    // One nonzero byte is enough.
    p.add_sector([0, 0, 0, 0, 0, 0, 0, 1]).unwrap();
    p.add_position([1, 0, 0, 0, 0, 0, 0, 0]).unwrap();
}

// REQ: OA-FLT-049
#[test]
fn nothing_is_registered_after_configure_and_configure_is_once() {
    let mut p = plan_of(2, 2);
    assert_eq!(p.add_sector(sid(9)), Err(Refusal::AlreadyConfigured));
    assert_eq!(p.add_position(pid(9)), Err(Refusal::AlreadyConfigured));
    assert_eq!(
        p.configure(&[asg(0, 0), asg(1, 1)]),
        Err(Refusal::AlreadyConfigured)
    );
    assert_eq!(p.counts().refused(Refusal::AlreadyConfigured), 3);
    assert_eq!(p.sector_count(), 2);
}

// REQ: OA-FLT-049
#[test]
fn a_bad_first_configuration_is_refused_and_leaves_it_open() {
    let mut p = SectorPlan::new(1);
    p.add_sector(sid(1)).unwrap();
    p.add_position(pid(1)).unwrap();
    assert_eq!(p.configure(&[]), Err(Refusal::SectorUnassigned));
    assert!(!p.is_configured());
    p.configure(&[asg(1, 1)]).unwrap();
    assert!(p.is_configured());
    assert_eq!(p.version(), 1);
}

// REQ: OA-FLT-049
#[test]
fn change_before_configure_is_refused() {
    let mut p = SectorPlan::new(1);
    let mut out = blank(1);
    assert_eq!(
        p.change(&req(&[], 1), &[], &mut out),
        Err(Refusal::NotConfigured)
    );
    only(&p, Refusal::NotConfigured, 1);
}

// REQ: OA-FLT-049
#[test]
fn stale_version_boundary() {
    let mut p = plan_of(2, 2);
    let t = config_of(&p);
    assert_eq!(refused(&mut p, &t, 9, &[], 1), Refusal::StaleVersion);
    assert_eq!(refused(&mut p, &t, 11, &[], 1), Refusal::StaleVersion);
    only(&p, Refusal::StaleVersion, 2);
    let mut out = blank(1);
    p.change(&req(&t, 10), &[], &mut out).unwrap();
    // The old version is stale now.
    assert_eq!(refused(&mut p, &t, 10, &[], 1), Refusal::StaleVersion);
    assert_eq!(p.counts().refused(Refusal::StaleVersion), 3);
    p.change(&req(&t, 11), &[], &mut out).unwrap();
    assert_eq!(p.version(), 12);
}

// REQ: OA-FLT-049
#[test]
fn version_exhaustion_boundary() {
    let mut p = SectorPlan::new(u64::MAX - 1);
    p.add_sector(sid(1)).unwrap();
    p.add_position(pid(1)).unwrap();
    p.configure(&[asg(1, 1)]).unwrap();
    let t = config_of(&p);
    let mut out = blank(1);
    let a = p.change(&req(&t, u64::MAX - 1), &[], &mut out).unwrap();
    assert_eq!(a.audit.version_after, u64::MAX);
    assert_eq!(
        refused(&mut p, &t, u64::MAX, &[], 1),
        Refusal::VersionExhausted
    );
    // A stale version is still stale first.
    assert_eq!(refused(&mut p, &t, 3, &[], 1), Refusal::StaleVersion);
    assert_eq!(p.counts().refused(Refusal::VersionExhausted), 1);
}

// REQ: OA-FLT-053
#[test]
fn target_length_boundary() {
    let mut p = SectorPlan::new(1);
    for n in 0..MAX_SECTORS as u32 {
        p.add_sector(sid(n)).unwrap();
    }
    p.add_position(pid(0)).unwrap();
    let init: Vec<Assignment> = (0..128).map(|n| asg(n, 0)).collect();
    p.configure(&init).unwrap();
    let mut out = blank(1);
    p.change(&req(&init, 1), &[], &mut out).unwrap();
    // 129 lines: one past, whatever they say.
    let mut long = init.clone();
    long.push(asg(0, 0));
    assert_eq!(refused(&mut p, &long, 2, &[], 1), Refusal::TargetTooLong);
    only_count(&p, Refusal::TargetTooLong, 1);
    // 127 lines: a sector is left out, which is a different refusal.
    let short = &init[..127];
    assert_eq!(refused(&mut p, short, 2, &[], 1), Refusal::SectorUnassigned);
}

fn only_count(p: &SectorPlan, which: Refusal, n: u64) {
    assert_eq!(p.counts().refused(which), n);
}

// REQ: OA-FLT-049
#[test]
fn target_faults_each_have_their_own_variant() {
    let mut p = plan_of(3, 3);
    let (s, d, u) = (
        vec![asg(0, 0), asg(1, 1), asg(7, 2)],
        vec![asg(0, 0), asg(1, 1), asg(1, 1), asg(2, 2)],
        vec![asg(0, 0), asg(1, 1)],
    );
    assert_eq!(refused(&mut p, &s, 10, &[], 1), Refusal::UnknownSector);
    let q = vec![asg(0, 0), asg(1, 1), asg(2, 9)];
    assert_eq!(refused(&mut p, &q, 10, &[], 1), Refusal::UnknownPosition);
    assert_eq!(
        refused(&mut p, &d, 10, &[], 1),
        Refusal::SectorAssignedTwice
    );
    assert_eq!(refused(&mut p, &u, 10, &[], 1), Refusal::SectorUnassigned);
    for r in [
        Refusal::UnknownSector,
        Refusal::UnknownPosition,
        Refusal::SectorAssignedTwice,
        Refusal::SectorUnassigned,
    ] {
        assert_eq!(p.counts().refused(r), 1);
    }
    assert_eq!(p.counts().accepted, 0);
}

// REQ: OA-FLT-049
#[test]
fn a_sector_assigned_twice_to_different_positions_is_refused() {
    let mut p = plan_of(2, 2);
    let t = vec![asg(0, 0), asg(0, 1), asg(1, 1)];
    assert_eq!(
        refused(&mut p, &t, 10, &[], 1),
        Refusal::SectorAssignedTwice
    );
}

// REQ: OA-FLT-049
#[test]
fn target_fault_class_does_not_depend_on_line_order() {
    let mut p = plan_of(3, 3);
    // Twice, unassigned and an unknown position at once: the unknown position is reported
    // whichever line comes first.
    let t = vec![asg(0, 0), asg(0, 1), asg(1, 9)];
    let mut r = t.clone();
    r.reverse();
    assert_eq!(refused(&mut p, &t, 10, &[], 1), Refusal::UnknownPosition);
    assert_eq!(refused(&mut p, &r, 10, &[], 1), Refusal::UnknownPosition);
    // Twice and unassigned: twice first.
    let t = vec![asg(0, 0), asg(0, 1), asg(1, 1)];
    assert_eq!(
        refused(&mut p, &t, 10, &[], 1),
        Refusal::SectorAssignedTwice
    );
}

// REQ: OA-FLT-053
#[test]
fn flight_count_boundary() {
    let mut p = plan_of(2, 2);
    let t = config_of(&p);
    let flights: Vec<FlightRecord> = (0..4097).map(|n| fl(n, 0, own(0))).collect();
    // 4096 flights, none affected: accepted, and an empty output is enough.
    let mut out = blank(0);
    let a = p.change(&req(&t, 10), &flights[..4096], &mut out).unwrap();
    assert_eq!(a.plan_len, 0);
    // 4097: refused.
    assert_eq!(
        refused(&mut p, &t, 11, &flights, 1),
        Refusal::TooManyFlights
    );
    only_count(&p, Refusal::TooManyFlights, 1);
    assert_eq!(p.version(), 11);
}

// REQ: OA-FLT-053
#[test]
fn full_flight_list_can_all_be_in_the_plan() {
    let mut p = plan_of(2, 2);
    let t = vec![asg(0, 0), asg(1, 0)];
    let flights: Vec<FlightRecord> = (0..4096).rev().map(|n| fl(n, 1, own(1))).collect();
    let mut out = blank(4096);
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 4096);
    assert_eq!(a.audit.transfers, 4096);
    for (i, item) in out.iter().enumerate() {
        match item {
            PlanItem::Transfer { flight, .. } => assert_eq!(*flight, i as u64),
            other => panic!("{other:?}"),
        }
    }
}

// REQ: OA-FLT-049
#[test]
fn flight_faults_each_have_their_own_variant() {
    let mut p = plan_of(2, 2);
    let t = config_of(&p);
    let bad_sector = [fl(1, 0, own(0)), fl(2, 7, own(0))];
    assert_eq!(
        refused(&mut p, &t, 10, &bad_sector, 1),
        Refusal::UnknownFlightSector
    );
    let bad_owner = [fl(1, 0, own(9))];
    assert_eq!(
        refused(&mut p, &t, 10, &bad_owner, 1),
        Refusal::UnknownFlightPosition
    );
    let bad_from = [fl(1, 0, ho(9, 0, 0))];
    assert_eq!(
        refused(&mut p, &t, 10, &bad_from, 1),
        Refusal::UnknownFlightPosition
    );
    let bad_to = [fl(1, 0, ho(0, 9, 0))];
    assert_eq!(
        refused(&mut p, &t, 10, &bad_to, 1),
        Refusal::UnknownFlightPosition
    );
    let bad_to_sector = [fl(1, 0, ho(0, 1, 7))];
    assert_eq!(
        refused(&mut p, &t, 10, &bad_to_sector, 1),
        Refusal::UnknownHandoffSector
    );
    let twice = [fl(4, 0, own(0)), fl(4, 1, Owner::None)];
    assert_eq!(refused(&mut p, &t, 10, &twice, 1), Refusal::DuplicateFlight);
    assert_eq!(p.counts().refused(Refusal::UnknownFlightSector), 1);
    assert_eq!(p.counts().refused(Refusal::UnknownFlightPosition), 3);
    assert_eq!(p.counts().refused(Refusal::DuplicateFlight), 1);
    assert_eq!(p.counts().refused(Refusal::UnknownHandoffSector), 1);
    // An unknown sector with no owner is still refused: the flight must be known.
    let none = [fl(1, 7, Owner::None)];
    assert_eq!(
        refused(&mut p, &t, 10, &none, 1),
        Refusal::UnknownFlightSector
    );
}

// REQ: OA-FLT-049
#[test]
fn flight_fault_class_does_not_depend_on_flight_order() {
    let mut p = plan_of(2, 2);
    let t = config_of(&p);
    let mut f = vec![
        fl(1, 0, own(9)),
        fl(2, 7, own(0)),
        fl(3, 0, own(0)),
        fl(3, 0, own(0)),
    ];
    for _ in 0..4 {
        assert_eq!(refused(&mut p, &t, 10, &f, 1), Refusal::UnknownFlightSector);
        f.rotate_left(1);
    }
    let mut f = vec![
        fl(1, 0, own(9)),
        fl(2, 0, ho(0, 1, 7)),
        fl(3, 0, own(0)),
        fl(3, 0, own(0)),
    ];
    for _ in 0..4 {
        assert_eq!(
            refused(&mut p, &t, 10, &f, 1),
            Refusal::UnknownHandoffSector
        );
        f.rotate_left(1);
    }
    let mut f = vec![fl(1, 0, own(9)), fl(3, 0, own(0)), fl(3, 0, own(0))];
    for _ in 0..3 {
        assert_eq!(
            refused(&mut p, &t, 10, &f, 1),
            Refusal::UnknownFlightPosition
        );
        f.rotate_left(1);
    }
}

// REQ: OA-FLT-053
#[test]
fn output_slice_boundary() {
    let t = vec![asg(0, 0), asg(1, 0)];
    let flights = [fl(1, 1, own(1)), fl(2, 1, ho(1, 0, 1)), fl(3, 1, own(1))];
    // Three items. A slice of three is enough, a slice of two is refused with nothing written.
    let mut p = plan_of(2, 2);
    assert_eq!(
        refused(&mut p, &t, 10, &flights, 2),
        Refusal::OutputTooShort
    );
    assert_eq!(
        refused(&mut p, &t, 10, &flights, 0),
        Refusal::OutputTooShort
    );
    only_count(&p, Refusal::OutputTooShort, 2);
    let mut out = vec![SENTINEL; 3];
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 3);
    assert!(out.iter().all(|i| *i != SENTINEL));
    // A longer slice is written only up to the plan.
    let mut p = plan_of(2, 2);
    let mut out = vec![SENTINEL; 4];
    let a = p.change(&req(&t, 10), &flights, &mut out).unwrap();
    assert_eq!(a.plan_len, 3);
    assert_eq!(out[3], SENTINEL);
}

// REQ: OA-FLT-053
#[test]
fn an_empty_plan_needs_no_output() {
    let mut p = plan_of(2, 2);
    let t = config_of(&p);
    let mut out: Vec<PlanItem> = Vec::new();
    assert_eq!(p.change(&req(&t, 10), &[], &mut out).unwrap().plan_len, 0);
}

// REQ: OA-FLT-049
#[test]
fn refusal_order_is_the_documented_one() {
    let mut p = plan_of(2, 2);
    let good = config_of(&p);
    let bad_target = vec![asg(0, 0)];
    let bad_flights = [fl(1, 7, Owner::None)];
    // Stale beats a bad target; a bad target beats a bad flight; a bad flight beats a short out.
    assert_eq!(
        refused(&mut p, &bad_target, 3, &bad_flights, 0),
        Refusal::StaleVersion
    );
    assert_eq!(
        refused(&mut p, &bad_target, 10, &bad_flights, 0),
        Refusal::SectorUnassigned
    );
    assert_eq!(
        refused(&mut p, &good, 10, &bad_flights, 0),
        Refusal::UnknownFlightSector
    );
    // An unknown flight sector beats an unknown to_sector, which beats an unknown position.
    let mixed = [fl(1, 0, ho(9, 0, 7)), fl(2, 7, Owner::None)];
    assert_eq!(
        refused(&mut p, &good, 10, &mixed, 0),
        Refusal::UnknownFlightSector
    );
    let mixed = [fl(1, 0, ho(9, 0, 7))];
    assert_eq!(
        refused(&mut p, &good, 10, &mixed, 0),
        Refusal::UnknownHandoffSector
    );
    let t = vec![asg(0, 0), asg(1, 0)];
    let moving = [fl(1, 1, own(1))];
    assert_eq!(refused(&mut p, &t, 10, &moving, 0), Refusal::OutputTooShort);
    let mut p = plan_of(2, 2);
    // Position fault beats a duplicate handle.
    let both = [fl(1, 0, own(9)), fl(1, 0, own(0))];
    assert_eq!(
        refused(&mut p, &good, 10, &both, 0),
        Refusal::UnknownFlightPosition
    );
}
