//! Exact limits, one test per refusal, the order of the checks, and that a refusal changes
//! nothing but its count.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_hold::*;

const T: i64 = 1000;

fn table() -> HoldTable {
    HoldTable::new(config()).unwrap()
}

fn e(flight: u64, efc: Efc) -> HoldEntry {
    entry(flight, 1, Some(5000), efc)
}

/// A table with flight 1 held with no EFC, entered at `T` by principal 7.
fn with_one() -> HoldTable {
    let mut t = table();
    t.enter(&e(1, Efc::NotStated), 7, T).unwrap();
    t
}

/// Runs `f` and checks it was refused with `want`, counted once, and changed nothing else.
fn refused_with<F>(t: &mut HoldTable, want: Refusal, f: F)
where
    F: FnOnce(&mut HoldTable) -> Result<(), Refusal>,
{
    let before = t.clone();
    let c0 = *t.counts();
    assert_eq!(f(t), Err(want));
    assert!(t.same_state(&before), "{want:?} changed the table");
    assert_eq!(t.counts().accepted, c0.accepted);
    for r in REFUSALS {
        let n = c0.refused(r) + u64::from(r == want);
        assert_eq!(t.counts().refused(r), n, "{want:?} counted {r:?}");
    }
}

fn ok<T2>(r: Result<T2, Refusal>) -> Result<(), Refusal> {
    r.map(|_| ())
}

// REQ: OA-FLT-054
#[test]
fn config_limits_are_exact_and_checked_in_order() {
    let mk = |w, a| {
        HoldTable::new(Config {
            efc_warn_ns: w,
            max_efc_ahead_ns: a,
        })
        .map(|_| ())
    };
    assert_eq!(MAX_CONFIG_NS, 86_400_000_000_000);
    assert_eq!(mk(0, 5), Err(ConfigError::EfcWarnNotPositive));
    assert_eq!(mk(-1, 5), Err(ConfigError::EfcWarnNotPositive));
    assert_eq!(mk(i64::MIN, 5), Err(ConfigError::EfcWarnNotPositive));
    assert_eq!(mk(1, 5), Ok(()));
    assert_eq!(mk(MAX_CONFIG_NS, 5), Ok(()));
    assert_eq!(mk(MAX_CONFIG_NS + 1, 5), Err(ConfigError::EfcWarnTooLarge));
    assert_eq!(mk(5, 0), Err(ConfigError::MaxEfcAheadNotPositive));
    assert_eq!(mk(5, -1), Err(ConfigError::MaxEfcAheadNotPositive));
    assert_eq!(mk(5, 1), Ok(()));
    assert_eq!(mk(5, MAX_CONFIG_NS), Ok(()));
    assert_eq!(
        mk(5, MAX_CONFIG_NS + 1),
        Err(ConfigError::MaxEfcAheadTooLarge)
    );
    // Both bad: the warning field is named first, and a small warning does not hide a large one.
    assert_eq!(mk(0, 0), Err(ConfigError::EfcWarnNotPositive));
    assert_eq!(mk(MAX_CONFIG_NS + 1, 0), Err(ConfigError::EfcWarnTooLarge));
    assert_eq!(
        mk(1, MAX_CONFIG_NS + 1),
        Err(ConfigError::MaxEfcAheadTooLarge)
    );
    let t = table();
    assert_eq!(*t.config(), config());
    assert!(t.is_empty());
    assert_eq!(t.len(), 0);
}

// REQ: OA-FLT-054
#[test]
fn capacity_is_our_own_limit_of_1024() {
    assert_eq!(MAX_HOLDS, 1024);
}

// REQ: OA-FLT-056
#[test]
fn efc_at_entry_time_and_the_limit_ahead_are_exact() {
    let mut t = table();
    for (flight, at, want) in [
        (1, T - 1, Err(Refusal::EfcNotAfterEntry)),
        (2, T, Err(Refusal::EfcNotAfterEntry)),
        (3, T + 1, Ok(())),
        (4, T + AHEAD, Ok(())),
        (5, T + AHEAD + 1, Err(Refusal::EfcTooFarAhead)),
    ] {
        assert_eq!(ok(t.enter(&e(flight, Efc::At(at)), 1, T)), want, "efc {at}");
    }
    assert_eq!(t.len(), 2);
    // The same limits for a revision, against the time of the revision.
    let now = T + 1900;
    for (at, want) in [
        (now - 1, Err(Refusal::EfcNotAfterEntry)),
        (now, Err(Refusal::EfcNotAfterEntry)),
        (now + 1, Ok(())),
        (now + AHEAD, Ok(())),
        (now + AHEAD + 1, Err(Refusal::EfcTooFarAhead)),
    ] {
        let v = t.get(3).unwrap().version;
        assert_eq!(ok(t.revise_efc(3, v, at, 1, now)), want, "revise {at}");
    }
    // And for an amendment.
    for (at, want) in [
        (now, Err(Refusal::EfcNotAfterEntry)),
        (now + AHEAD + 1, Err(Refusal::EfcTooFarAhead)),
        (now + AHEAD, Ok(())),
    ] {
        let v = t.get(3).unwrap().version;
        assert_eq!(
            ok(t.amend(&e(3, Efc::At(at)), v, 1, now)),
            want,
            "amend {at}"
        );
    }
}

// REQ: OA-FLT-057
#[test]
fn extreme_times_do_not_overflow() {
    let mut t = table();
    assert_eq!(
        ok(t.enter(&e(1, Efc::At(i64::MAX)), 1, i64::MIN)),
        Err(Refusal::EfcTooFarAhead)
    );
    assert_eq!(
        ok(t.enter(&e(1, Efc::At(i64::MIN)), 1, i64::MAX)),
        Err(Refusal::EfcNotAfterEntry)
    );
    assert_eq!(
        ok(t.enter(&e(1, Efc::At(i64::MAX)), 1, i64::MAX - 5)),
        Ok(())
    );
    let mut out = [Due::BLANK; 2];
    // Now at the very bottom of the range is before the entry; at the top it is passed.
    assert_eq!(
        t.due_list(i64::MIN, &mut out),
        Err(Refusal::NowBeforeLastChange)
    );
    assert_eq!(t.due_list(i64::MAX - 5, &mut out), Ok(1));
    assert_eq!(out[0].state, DueState::Due { ns: 5 });
    assert_eq!(t.due_list(i64::MAX, &mut out), Ok(1));
    assert_eq!(out[0].state, DueState::Passed { ns: 0 });
    let mut t = table();
    t.enter(&e(1, Efc::NotStated), 1, i64::MIN).unwrap();
    t.revise_efc(1, 1, i64::MIN + 5, 1, i64::MIN).unwrap();
    assert_eq!(t.due_list(i64::MAX, &mut out), Ok(1));
    assert_eq!(out[0].state, DueState::Passed { ns: i64::MAX });
}

// REQ: OA-FLT-057
#[test]
fn due_state_boundaries_are_exact() {
    let mut t = table();
    t.enter(&e(1, Efc::At(T + AHEAD)), 1, T).unwrap();
    let mut out = [Due::BLANK; 1];
    for (now, want) in [
        (T, DueState::Ahead { ns: 100 }),
        (T + 89, DueState::Ahead { ns: 11 }),
        (T + 90, DueState::Due { ns: 10 }),
        (T + 91, DueState::Due { ns: 9 }),
        (T + 99, DueState::Due { ns: 1 }),
        (T + 100, DueState::Passed { ns: 0 }),
        (T + 101, DueState::Passed { ns: 1 }),
        (T + 500, DueState::Passed { ns: 400 }),
    ] {
        assert_eq!(t.due_list(now, &mut out), Ok(1));
        assert_eq!(out[0].state, want, "now {now}");
    }
    t.withdraw_efc(1, 1, 1, T).unwrap();
    assert_eq!(t.due_list(T + 5, &mut out), Ok(1));
    assert_eq!(out[0].state, DueState::NoEfc);
}

// REQ: OA-FLT-054
#[test]
fn field_limits_are_exact() {
    let mut t = table();
    let mut try_one = |flight: u64, f: &dyn Fn(&mut HoldEntry)| {
        let mut x = e(flight, Efc::NotStated);
        f(&mut x);
        ok(t.enter(&x, 1, T))
    };
    assert_eq!(
        try_one(1, &|x| x.course_deg = 0),
        Err(Refusal::CourseOutOfRange)
    );
    assert_eq!(try_one(2, &|x| x.course_deg = 1), Ok(()));
    assert_eq!(try_one(3, &|x| x.course_deg = 360), Ok(()));
    assert_eq!(
        try_one(4, &|x| x.course_deg = 361),
        Err(Refusal::CourseOutOfRange)
    );
    assert_eq!(
        try_one(4, &|x| x.course_deg = u16::MAX),
        Err(Refusal::CourseOutOfRange)
    );
    assert_eq!(
        try_one(5, &|x| x.leg = Leg::TimeS(0)),
        Err(Refusal::LegZero)
    );
    assert_eq!(
        try_one(5, &|x| x.leg = Leg::DistanceTenthNm(0)),
        Err(Refusal::LegZero)
    );
    assert_eq!(try_one(5, &|x| x.leg = Leg::TimeS(1)), Ok(()));
    assert_eq!(try_one(6, &|x| x.leg = Leg::DistanceTenthNm(1)), Ok(()));
    assert_eq!(try_one(7, &|x| x.fix = [0; 8]), Err(Refusal::FixNotStated));
    assert_eq!(try_one(7, &|x| x.fix = [0, 0, 0, 0, 0, 0, 0, 1]), Ok(()));
    assert_eq!(try_one(8, &|x| x.altitude_ft = None), Ok(()));
    assert_eq!(try_one(9, &|x| x.altitude_ft = Some(0)), Ok(()));
    assert_eq!(t.get(8).unwrap().record.altitude_ft, None);
    assert_eq!(t.get(9).unwrap().record.altitude_ft, Some(0));
    assert_eq!(t.get(6).unwrap().record.leg, Leg::DistanceTenthNm(1));
}

// REQ: OA-FLT-055
#[test]
fn enter_stores_everything_and_returns_the_audit_record() {
    let mut t = table();
    let x = HoldEntry {
        flight: 42,
        fix: fix(9),
        course_deg: 270,
        turn: Turn::Left,
        leg: Leg::DistanceTenthNm(50),
        altitude_ft: Some(11_000),
        efc: Efc::At(T + 60),
    };
    let a = t.enter(&x, 5, T).unwrap();
    let want = HoldRecord {
        flight: 42,
        fix: fix(9),
        course_deg: 270,
        turn: Turn::Left,
        leg: Leg::DistanceTenthNm(50),
        altitude_ft: Some(11_000),
        efc: Efc::At(T + 60),
        entered_by: 5,
        entered_ns: T,
        changed_by: 5,
        changed_ns: T,
    };
    assert_eq!(
        a,
        AuditRecord {
            op: AuditOp::Enter,
            flight: 42,
            before: None,
            after: Some(want),
            version_before: 0,
            version_after: 1,
            principal: 5,
            time_ns: T,
        }
    );
    assert_eq!(
        t.get(42),
        Some(Hold {
            record: want,
            version: 1
        })
    );
    assert_eq!(t.get(43), None);
    assert_eq!(t.len(), 1);
    assert!(!t.is_empty());
    assert_eq!(t.counts().accepted, 1);
}

// REQ: OA-FLT-055
#[test]
fn amend_replaces_the_whole_record_by_compare_and_set() {
    let mut t = with_one();
    let old = t.get(1).unwrap().record;
    let new = HoldEntry {
        flight: 1,
        fix: fix(2),
        course_deg: 45,
        turn: Turn::Left,
        leg: Leg::TimeS(90),
        altitude_ft: None,
        efc: Efc::At(T + 50),
    };
    refused_with(&mut t, Refusal::StaleVersion, |t| {
        ok(t.amend(&new, 2, 8, T + 5))
    });
    refused_with(&mut t, Refusal::StaleVersion, |t| {
        ok(t.amend(&new, 0, 8, T + 5))
    });
    let a = t.amend(&new, 1, 8, T + 5).unwrap();
    let after = HoldRecord {
        flight: 1,
        fix: fix(2),
        course_deg: 45,
        turn: Turn::Left,
        leg: Leg::TimeS(90),
        altitude_ft: None,
        efc: Efc::At(T + 50),
        entered_by: 7,
        entered_ns: T,
        changed_by: 8,
        changed_ns: T + 5,
    };
    assert_eq!(
        a,
        AuditRecord {
            op: AuditOp::Amend,
            flight: 1,
            before: Some(old),
            after: Some(after),
            version_before: 1,
            version_after: 2,
            principal: 8,
            time_ns: T + 5,
        }
    );
    assert_eq!(
        t.get(1),
        Some(Hold {
            record: after,
            version: 2
        })
    );
    assert_eq!(t.len(), 1);
    assert_eq!(t.counts().accepted, 2);
}

// REQ: OA-FLT-056
#[test]
fn revise_and_withdraw_change_only_the_efc() {
    let mut t = with_one();
    let before = t.get(1).unwrap().record;
    let a = t.revise_efc(1, 1, T + 40, 9, T + 3).unwrap();
    let mut want = before;
    want.efc = Efc::At(T + 40);
    want.changed_by = 9;
    want.changed_ns = T + 3;
    assert_eq!(a.op, AuditOp::ReviseEfc);
    assert_eq!((a.before, a.after), (Some(before), Some(want)));
    assert_eq!((a.version_before, a.version_after), (1, 2));
    assert_eq!((a.principal, a.time_ns, a.flight), (9, T + 3, 1));
    assert_eq!(
        t.get(1),
        Some(Hold {
            record: want,
            version: 2
        })
    );
    let b = t.withdraw_efc(1, 2, 4, T + 6).unwrap();
    let mut gone = want;
    gone.efc = Efc::NotStated;
    gone.changed_by = 4;
    gone.changed_ns = T + 6;
    assert_eq!(b.op, AuditOp::WithdrawEfc);
    assert_eq!((b.before, b.after), (Some(want), Some(gone)));
    assert_eq!((b.version_before, b.version_after), (2, 3));
    assert_eq!((b.principal, b.time_ns, b.flight), (4, T + 6, 1));
    assert_eq!(
        t.get(1),
        Some(Hold {
            record: gone,
            version: 3
        })
    );
}

// REQ: OA-FLT-056
#[test]
fn an_efc_is_never_lost_by_omission() {
    let mut t = table();
    t.enter(&e(1, Efc::At(T + 50)), 1, T).unwrap();
    let omit = e(1, Efc::NotStated);
    refused_with(&mut t, Refusal::EfcLostByAmend, |t| {
        ok(t.amend(&omit, 1, 1, T + 1))
    });
    // Stating no EFC where there was none is an ordinary amendment, and so is adding one.
    let mut u = with_one();
    assert_eq!(ok(u.amend(&omit, 1, 1, T + 1)), Ok(()));
    assert_eq!(ok(u.amend(&e(1, Efc::At(T + 60)), 2, 1, T + 2)), Ok(()));
    // Withdrawing is explicit, and then an amendment without one is fine.
    t.withdraw_efc(1, 1, 1, T + 1).unwrap();
    assert_eq!(ok(t.amend(&omit, 2, 1, T + 2)), Ok(()));
    refused_with(&mut t, Refusal::NothingToWithdraw, |t| {
        ok(t.withdraw_efc(1, 3, 1, T + 3))
    });
}

// REQ: OA-FLT-056
#[test]
fn time_never_goes_back_for_one_hold() {
    let mut t = with_one();
    let x = e(1, Efc::NotStated);
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.amend(&x, 1, 1, T - 1))
    });
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.revise_efc(1, 1, T + 10, 1, T - 1))
    });
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.cancel(1, 1, 1, T - 1))
    });
    t.revise_efc(1, 1, T + 10, 1, T).unwrap();
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.withdraw_efc(1, 2, 1, T - 1))
    });
    assert_eq!(ok(t.withdraw_efc(1, 2, 1, T)), Ok(()));
    // The last write sets the floor.
    t.amend(&x, 3, 1, T + 20).unwrap();
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.cancel(1, 4, 1, T + 19))
    });
    assert_eq!(ok(t.cancel(1, 4, 1, T + 20)), Ok(()));
}

// REQ: OA-FLT-054
#[test]
fn a_second_enter_is_refused_never_a_replace() {
    let mut t = with_one();
    let other = entry(1, 2, None, Efc::NotStated);
    refused_with(&mut t, Refusal::HoldAlreadyExists, |t| {
        ok(t.enter(&other, 2, T + 1))
    });
    assert_eq!(t.get(1).unwrap().record.entered_by, 7);
    assert_eq!(t.len(), 1);
}

// REQ: OA-FLT-054
#[test]
fn unknown_flights_are_named() {
    let mut t = with_one();
    let x = e(2, Efc::NotStated);
    refused_with(&mut t, Refusal::UnknownHold, |t| ok(t.amend(&x, 1, 1, T)));
    refused_with(&mut t, Refusal::UnknownHold, |t| {
        ok(t.revise_efc(2, 1, T + 5, 1, T))
    });
    refused_with(&mut t, Refusal::UnknownHold, |t| {
        ok(t.withdraw_efc(2, 1, 1, T))
    });
    refused_with(&mut t, Refusal::UnknownHold, |t| ok(t.cancel(2, 1, 1, T)));
}

// REQ: OA-FLT-055
#[test]
fn cancel_removes_the_hold_and_returns_it() {
    let mut t = table();
    for f in [5u64, 3, 9] {
        t.enter(&e(f, Efc::At(T + 20)), f, T).unwrap();
    }
    let before = t.get(3).unwrap();
    refused_with(&mut t, Refusal::StaleVersion, |t| {
        ok(t.cancel(3, 1, 1, T + 1))
    });
    let a = t.cancel(3, 2, 6, T + 2).unwrap();
    assert_eq!(
        a,
        AuditRecord {
            op: AuditOp::Cancel,
            flight: 3,
            before: Some(before.record),
            after: None,
            version_before: 2,
            version_after: 2,
            principal: 6,
            time_ns: T + 2,
        }
    );
    assert_eq!(t.get(3), None);
    assert_eq!(t.len(), 2);
    assert!(t.get(5).is_some() && t.get(9).is_some());
    refused_with(&mut t, Refusal::UnknownHold, |t| {
        ok(t.cancel(3, 2, 1, T + 3))
    });
    // The flight can be entered again, as a new hold with the next number of the table.
    t.enter(&e(3, Efc::NotStated), 1, T + 4).unwrap();
    assert_eq!(t.get(3).unwrap().version, 4);
    // A cancelled hold is gone from the lists.
    t.cancel(5, 1, 1, T + 5).unwrap();
    let mut out = [Due::BLANK; 3];
    assert_eq!(t.due_list(T + 6, &mut out), Ok(2));
    assert_eq!(out[0].flight, 3);
    assert_eq!(out[1].flight, 9);
}

// REQ: OA-FLT-054
#[test]
fn the_1025th_hold_is_refused_by_its_own_name_and_count() {
    let mut t = table();
    // Descending handles, so every insertion is at the front.
    for i in 0..MAX_HOLDS as u64 {
        assert!(t.enter(&e(5000 - i, Efc::NotStated), 1, T).is_ok());
    }
    assert_eq!(t.len(), MAX_HOLDS);
    refused_with(&mut t, Refusal::TableFull, |t| {
        ok(t.enter(&e(1, Efc::NotStated), 1, T))
    });
    assert_eq!(t.counts().refused(Refusal::TableFull), 1);
    assert_eq!(t.len(), 1024);
    // Every hold is still listed, once.
    let mut out = vec![Due::BLANK; 1024];
    assert_eq!(t.due_list(T, &mut out), Ok(1024));
    let mut short = vec![Due::BLANK; 1023];
    assert_eq!(t.due_list(T, &mut short), Err(Refusal::OutputTooShort));
    // A cancel makes room for exactly one.
    t.cancel(5000, 1, 1, T).unwrap();
    assert_eq!(t.get(5000), None);
    assert!(t.enter(&e(1, Efc::NotStated), 1, T).is_ok());
    refused_with(&mut t, Refusal::TableFull, |t| {
        ok(t.enter(&e(2, Efc::NotStated), 1, T))
    });
    assert_eq!(t.counts().refused(Refusal::TableFull), 2);
}

// REQ: OA-FLT-057
#[test]
fn the_due_list_has_the_stated_order() {
    let mut t = table();
    let now = T + 50;
    // Entered at T unless noted. Flight: EFC.
    //  Passed: 10 by 30, 11 by 30 (tie, by handle), 12 by 5 (T+45).
    //  Due: 20 in 4, 21 in 10, 22 in 4 (tie).
    //  Ahead: 30 in 11, 31 in 11, 32 in 60.
    //  None: 40 entered at T+3, 41 at T+1, 42 at T+1.
    for (f, at) in [(10, T + 20), (11, T + 20), (12, T + 45)] {
        t.enter(&e(f, Efc::At(at)), 1, T).unwrap();
    }
    for (f, at) in [(20, now + 4), (21, now + 10), (22, now + 4)] {
        t.enter(&e(f, Efc::At(at)), 1, T + 40).unwrap();
    }
    for (f, at) in [(30, now + 11), (31, now + 11), (32, now + 60)] {
        t.enter(&e(f, Efc::At(at)), 1, T + 45).unwrap();
    }
    t.enter(&e(40, Efc::NotStated), 1, T + 3).unwrap();
    t.enter(&e(42, Efc::NotStated), 1, T + 1).unwrap();
    t.enter(&e(41, Efc::NotStated), 1, T + 1).unwrap();
    let mut out = [Due::BLANK; 12];
    assert_eq!(t.due_list(now, &mut out), Ok(12));
    let got: Vec<(u64, DueState)> = out.iter().map(|d| (d.flight, d.state)).collect();
    assert_eq!(
        got,
        vec![
            (10, DueState::Passed { ns: 30 }),
            (11, DueState::Passed { ns: 30 }),
            (12, DueState::Passed { ns: 5 }),
            (20, DueState::Due { ns: 4 }),
            (22, DueState::Due { ns: 4 }),
            (21, DueState::Due { ns: 10 }),
            (41, DueState::NoEfc),
            (42, DueState::NoEfc),
            (40, DueState::NoEfc),
            (30, DueState::Ahead { ns: 11 }),
            (31, DueState::Ahead { ns: 11 }),
            (32, DueState::Ahead { ns: 60 }),
        ]
    );
    assert_eq!(out[6].entered_ns, T + 1);
    assert_eq!(out[0].efc, Efc::At(T + 20));
    assert_eq!(out[0].fix, fix(1));
    assert_eq!(out[0].altitude_ft, Some(5000));
    // A passed hold stays until it is cancelled or its EFC is revised.
    let mut out = [Due::BLANK; 12];
    assert_eq!(t.due_list(now + 1_000_000, &mut out), Ok(12));
    assert_eq!(out[0].flight, 10);
    t.revise_efc(10, 1, now + 1_000_000 + 7, 1, now + 1_000_000)
        .unwrap();
    assert_eq!(t.due_list(now + 1_000_000, &mut out), Ok(12));
    assert_eq!(out.iter().position(|d| d.flight == 10), Some(8));
}

// REQ: OA-FLT-057
#[test]
fn the_due_list_is_never_truncated_and_writes_nothing_when_refused() {
    let mut t = table();
    for f in 1..=3u64 {
        t.enter(&e(f, Efc::NotStated), 1, T).unwrap();
    }
    let mut out = [Due::BLANK; 3];
    refused_with(&mut t, Refusal::OutputTooShort, |t| {
        let mut s = [Due::BLANK; 2];
        let r = t.due_list(T, &mut s).map(|_| ());
        assert_eq!(s, [Due::BLANK; 2]);
        r
    });
    assert_eq!(t.due_list(T, &mut out), Ok(3));
    let mut big = [Due::BLANK; 5];
    assert_eq!(t.due_list(T, &mut big), Ok(3));
    assert_eq!(big[3], Due::BLANK);
    assert_eq!(t.due_list(T, &mut []), Err(Refusal::OutputTooShort));
    assert_eq!(table().due_list(T, &mut []), Ok(0));
}

// REQ: OA-FLT-057
#[test]
fn a_now_before_an_entry_is_refused_by_name() {
    let mut t = with_one();
    t.enter(&e(2, Efc::NotStated), 1, T + 10).unwrap();
    let mut out = [Due::BLANK; 2];
    refused_with(&mut t, Refusal::NowBeforeLastChange, |t| {
        ok(t.due_list(T + 9, &mut out))
    });
    assert_eq!(out, [Due::BLANK; 2]);
    assert_eq!(t.due_list(T + 10, &mut out), Ok(2));
    // Before the older hold's entry too: any hold is enough.
    refused_with(&mut t, Refusal::NowBeforeLastChange, |t| {
        ok(t.due_list(T - 1, &mut out))
    });
}

// REQ: OA-FLT-058
#[test]
fn the_stack_is_by_altitude_and_shows_shared_altitudes_without_dropping_any() {
    let mut t = table();
    let rows: [(u64, u8, Option<i32>); 9] = [
        (1, 1, Some(7000)),
        (2, 1, None),
        (3, 1, Some(5000)),
        (4, 1, Some(7000)),
        (5, 2, Some(5000)),
        (6, 1, None),
        (7, 1, Some(7000)),
        (8, 1, Some(-100)),
        (9, 1, Some(6000)),
    ];
    for (f, fx, alt) in rows {
        t.enter(&entry(f, fx, alt, Efc::NotStated), 1, T).unwrap();
    }
    let mut out = [StackEntry::BLANK; 9];
    assert_eq!(t.stack(&fix(1), &mut out), Ok(8));
    let got: Vec<(u64, Option<i32>, StackFlag)> = out[..8]
        .iter()
        .map(|s| (s.flight, s.altitude_ft, s.flag))
        .collect();
    use StackFlag::{Alone, SharedAltitude as Sh};
    assert_eq!(
        got,
        vec![
            (8, Some(-100), Alone),
            (3, Some(5000), Alone),
            (9, Some(6000), Alone),
            (1, Some(7000), Sh),
            (4, Some(7000), Sh),
            (7, Some(7000), Sh),
            (2, None, Alone),
            (6, None, Alone),
        ]
    );
    assert_eq!(out[8], StackEntry::BLANK);
    assert_eq!(out[0].efc, Efc::NotStated);
    assert_eq!(t.stack(&fix(2), &mut out), Ok(1));
    assert_eq!((out[0].flight, out[0].flag), (5, Alone));
    assert_eq!(t.stack(&fix(3), &mut out), Ok(0));
    // Exactly two sharing: both flagged, and the pair does not flag its neighbours.
    let mut u = table();
    for (f, alt) in [(1, 4000), (2, 5000), (3, 5000), (4, 6000)] {
        u.enter(&entry(f, 1, Some(alt), Efc::NotStated), 1, T)
            .unwrap();
    }
    assert_eq!(u.stack(&fix(1), &mut out), Ok(4));
    let flags: Vec<StackFlag> = out[..4].iter().map(|s| s.flag).collect();
    assert_eq!(flags, vec![Alone, Sh, Sh, Alone]);
    // Two holds with no altitude are not "the same altitude".
    let mut v = table();
    v.enter(&entry(1, 1, None, Efc::NotStated), 1, T).unwrap();
    v.enter(&entry(2, 1, None, Efc::NotStated), 1, T).unwrap();
    assert_eq!(v.stack(&fix(1), &mut out), Ok(2));
    assert_eq!((out[0].flag, out[1].flag), (Alone, Alone));
}

// REQ: OA-FLT-058
#[test]
fn a_stack_refuses_a_short_slice_and_an_unstated_fix_and_writes_nothing() {
    let mut t = table();
    for f in 1..=3u64 {
        t.enter(&entry(f, 1, Some(1000), Efc::NotStated), 1, T)
            .unwrap();
    }
    let mut short = [StackEntry::BLANK; 2];
    refused_with(&mut t, Refusal::OutputTooShort, |t| {
        ok(t.stack(&fix(1), &mut short))
    });
    assert_eq!(short, [StackEntry::BLANK; 2]);
    refused_with(&mut t, Refusal::FixNotStated, |t| {
        ok(t.stack(&[0; 8], &mut short))
    });
    assert_eq!(short, [StackEntry::BLANK; 2]);
    let mut exact = [StackEntry::BLANK; 3];
    assert_eq!(t.stack(&fix(1), &mut exact), Ok(3));
    assert_eq!(t.stack(&fix(2), &mut []), Ok(0));
}

// REQ: OA-FLT-054
#[test]
fn every_refusal_has_its_own_counter_and_is_reached() {
    // `VersionExhausted` is reached by the unit test in `table.rs`.
    let mut t = with_one();
    let bad = |f: &dyn Fn(&mut HoldEntry)| {
        let mut x = e(1, Efc::NotStated);
        f(&mut x);
        x
    };
    let _ = t.amend(&e(9, Efc::NotStated), 1, 1, T); // UnknownHold
    let _ = t.amend(&e(1, Efc::NotStated), 5, 1, T); // StaleVersion
    let _ = t.amend(&e(1, Efc::NotStated), 1, 1, T - 1); // TimeWentBack
    let _ = t.withdraw_efc(1, 1, 1, T); // NothingToWithdraw
    let _ = t.enter(&e(1, Efc::NotStated), 1, T); // HoldAlreadyExists
    let _ = t.enter(&bad(&|x| x.fix = [0; 8]), 1, T); // (exists first)
    let _ = t.enter(&entry(2, 0, None, Efc::NotStated), 1, T); // FixNotStated
    let _ = t.enter(
        &HoldEntry {
            course_deg: 0,
            ..e(2, Efc::NotStated)
        },
        1,
        T,
    );
    let _ = t.enter(
        &HoldEntry {
            leg: Leg::TimeS(0),
            ..e(2, Efc::NotStated)
        },
        1,
        T,
    );
    let _ = t.enter(&e(2, Efc::At(T)), 1, T); // EfcNotAfterEntry
    let _ = t.enter(&e(2, Efc::At(T + AHEAD + 1)), 1, T); // EfcTooFarAhead
    t.revise_efc(1, 1, T + 5, 1, T).unwrap();
    let _ = t.amend(&e(1, Efc::NotStated), 2, 1, T); // EfcLostByAmend
    let _ = t.due_list(T - 1, &mut [Due::BLANK; 1]); // NowBeforeLastChange
    let _ = t.due_list(T, &mut []); // OutputTooShort
    for r in REFUSALS {
        let want = if r == Refusal::HoldAlreadyExists {
            2
        } else {
            u64::from(r != Refusal::VersionExhausted && r != Refusal::TableFull)
        };
        assert_eq!(t.counts().refused(r), want, "{r:?}");
    }
    assert_eq!(t.counts().accepted, 2);
}

// REQ: OA-FLT-054
#[test]
fn checks_run_in_the_documented_order() {
    // The order is the order of REFUSALS. Each case has two faults at once; the earlier wins.
    let mut t = with_one();
    t.enter(&e(2, Efc::At(T + 20)), 1, T).unwrap();
    let junk = HoldEntry {
        fix: [0; 8],
        course_deg: 0,
        leg: Leg::TimeS(0),
        efc: Efc::At(T),
        ..e(1, Efc::NotStated)
    };
    // Unknown beats stale and every field fault.
    let ghost = HoldEntry { flight: 9, ..junk };
    assert_eq!(t.amend(&ghost, 77, 1, T - 5), Err(Refusal::UnknownHold));
    assert_eq!(t.revise_efc(9, 77, T, 1, T - 5), Err(Refusal::UnknownHold));
    assert_eq!(t.withdraw_efc(9, 77, 1, T - 5), Err(Refusal::UnknownHold));
    assert_eq!(t.cancel(9, 77, 1, T - 5), Err(Refusal::UnknownHold));
    // Stale beats time and fields; time beats nothing-to-withdraw and fields.
    assert_eq!(t.amend(&junk, 77, 1, T - 5), Err(Refusal::StaleVersion));
    assert_eq!(t.withdraw_efc(1, 77, 1, T - 5), Err(Refusal::StaleVersion));
    assert_eq!(t.amend(&junk, 1, 1, T - 5), Err(Refusal::TimeWentBack));
    assert_eq!(t.withdraw_efc(1, 1, 1, T - 5), Err(Refusal::TimeWentBack));
    assert_eq!(
        t.revise_efc(1, 1, T - 9, 1, T - 5),
        Err(Refusal::TimeWentBack)
    );
    // Field faults one at a time, peeling the earlier one off.
    assert_eq!(
        t.enter(&HoldEntry { flight: 1, ..junk }, 1, T),
        Err(Refusal::HoldAlreadyExists)
    );
    let f3 = HoldEntry { flight: 3, ..junk };
    assert_eq!(t.enter(&f3, 1, T), Err(Refusal::FixNotStated));
    let f3 = HoldEntry { fix: fix(1), ..f3 };
    assert_eq!(t.enter(&f3, 1, T), Err(Refusal::CourseOutOfRange));
    let f3 = HoldEntry {
        course_deg: 90,
        ..f3
    };
    assert_eq!(t.enter(&f3, 1, T), Err(Refusal::LegZero));
    let f3 = HoldEntry {
        leg: Leg::TimeS(5),
        ..f3
    };
    assert_eq!(t.enter(&f3, 1, T), Err(Refusal::EfcNotAfterEntry));
}

// REQ: OA-FLT-054
#[test]
fn lost_by_amend_and_full_table_and_lists_come_in_their_place() {
    let mut t = with_one();
    t.enter(&e(2, Efc::At(T + 20)), 1, T).unwrap();
    let junk = HoldEntry {
        fix: [0; 8],
        course_deg: 0,
        leg: Leg::TimeS(0),
        efc: Efc::At(T),
        ..e(1, Efc::NotStated)
    };
    // Lost-by-amend comes after the other fields and before the EFC time checks.
    let lost = HoldEntry {
        efc: Efc::NotStated,
        ..junk
    };
    assert_eq!(
        t.amend(&HoldEntry { flight: 2, ..lost }, 2, 1, T),
        Err(Refusal::FixNotStated)
    );
    let l = HoldEntry {
        fix: fix(1),
        ..lost
    };
    assert_eq!(
        t.amend(&HoldEntry { flight: 2, ..l }, 2, 1, T),
        Err(Refusal::CourseOutOfRange)
    );
    let l = HoldEntry {
        course_deg: 90,
        ..l
    };
    assert_eq!(
        t.amend(&HoldEntry { flight: 2, ..l }, 2, 1, T),
        Err(Refusal::LegZero)
    );
    let l = HoldEntry {
        leg: Leg::TimeS(5),
        ..l
    };
    assert_eq!(
        t.amend(&HoldEntry { flight: 2, ..l }, 2, 1, T),
        Err(Refusal::EfcLostByAmend)
    );
    // A full table: duplicates and field faults still win over TableFull.
    let mut full = table();
    for i in 0..MAX_HOLDS as u64 {
        full.enter(&e(i + 1, Efc::NotStated), 1, T).unwrap();
    }
    assert_eq!(
        full.enter(&e(1, Efc::NotStated), 1, T),
        Err(Refusal::HoldAlreadyExists)
    );
    assert_eq!(
        full.enter(
            &HoldEntry {
                flight: 5000,
                ..junk
            },
            1,
            T
        ),
        Err(Refusal::FixNotStated)
    );
    assert_eq!(
        full.enter(&e(5000, Efc::At(T)), 1, T),
        Err(Refusal::EfcNotAfterEntry)
    );
    assert_eq!(
        full.enter(&e(5000, Efc::NotStated), 1, T),
        Err(Refusal::TableFull)
    );
    // Lists: now before an entry wins over a short slice, and over nothing else to check.
    assert_eq!(
        t.due_list(T - 1, &mut []),
        Err(Refusal::NowBeforeLastChange)
    );
    assert_eq!(t.due_list(T, &mut []), Err(Refusal::OutputTooShort));
    assert_eq!(t.stack(&[0; 8], &mut []), Err(Refusal::FixNotStated));
    assert_eq!(t.stack(&fix(1), &mut []), Err(Refusal::OutputTooShort));
}

// REQ: OA-FLT-054
#[test]
fn every_refusal_leaves_the_table_unchanged_byte_for_byte() {
    // Many holds, then one refusal of every kind, each compared with a clone.
    let mut t = table();
    for i in 0..30u64 {
        t.enter(
            &entry(
                i + 1,
                1 + (i % 3) as u8,
                Some(1000 * (i as i32 % 4)),
                Efc::At(T + 5 + i as i64),
            ),
            1,
            T,
        )
        .unwrap();
    }
    refused_with(&mut t, Refusal::UnknownHold, |t| ok(t.cancel(99, 1, 1, T)));
    refused_with(&mut t, Refusal::StaleVersion, |t| ok(t.cancel(4, 3, 1, T)));
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.cancel(4, 4, 1, T - 1))
    });
    refused_with(&mut t, Refusal::HoldAlreadyExists, |t| {
        ok(t.enter(&e(4, Efc::NotStated), 1, T))
    });
    refused_with(&mut t, Refusal::FixNotStated, |t| {
        ok(t.enter(&entry(99, 0, None, Efc::NotStated), 1, T))
    });
    refused_with(&mut t, Refusal::EfcLostByAmend, |t| {
        ok(t.amend(&e(4, Efc::NotStated), 4, 1, T))
    });
    refused_with(&mut t, Refusal::EfcTooFarAhead, |t| {
        ok(t.revise_efc(4, 4, T + 500, 1, T))
    });
    refused_with(&mut t, Refusal::NowBeforeLastChange, |t| {
        ok(t.due_list(T - 1, &mut [Due::BLANK; 30]))
    });
    refused_with(&mut t, Refusal::OutputTooShort, |t| {
        ok(t.due_list(T, &mut [Due::BLANK; 29]))
    });
    // A cancel leaves no residue in the holds. The version counter has moved on, so the two
    // tables are not the same state.
    let mut a = table();
    let mut b = table();
    for f in [1u64, 2, 3] {
        a.enter(&e(f, Efc::NotStated), 1, T).unwrap();
    }
    for f in [1u64, 3] {
        b.enter(&e(f, Efc::NotStated), 1, T).unwrap();
    }
    a.cancel(2, 2, 1, T).unwrap();
    assert_eq!((a.len(), a.get(2)), (2, None));
    assert_eq!(a.get(1).unwrap().record, b.get(1).unwrap().record);
    assert_eq!(a.get(3).unwrap().record, b.get(3).unwrap().record);
    assert!(!a.same_state(&b));
    assert!(a.same_state(&a.clone()));
    let mut c = with_one();
    c.cancel(1, 1, 1, T).unwrap();
    assert!(c.is_empty());
    assert!(!c.same_state(&table()));
}

// REQ: OA-FLT-054
#[test]
fn the_table_does_not_depend_on_the_order_of_entry() {
    let mut a = table();
    let mut b = table();
    for f in [3u64, 1, 2] {
        a.enter(&e(f, Efc::NotStated), 1, T).unwrap();
    }
    for f in [1u64, 2, 3] {
        b.enter(&e(f, Efc::NotStated), 1, T).unwrap();
    }
    // The records are the same; the versions are the order the writes came in.
    assert_eq!(a.len(), b.len());
    for f in 1..=3u64 {
        assert_eq!(a.get(f).unwrap().record, b.get(f).unwrap().record);
    }
    assert_eq!(a.get(3).unwrap().version, 1);
    assert_eq!(b.get(3).unwrap().version, 3);
    let mut out_a = [Due::BLANK; 3];
    let mut out_b = [Due::BLANK; 3];
    a.due_list(T, &mut out_a).unwrap();
    b.due_list(T, &mut out_b).unwrap();
    assert_eq!(out_a, out_b);
}

/// A hold entered at `T` by 7 with an EFC at `T + 50`, then passed: now is `T + 80`.
fn passed_hold() -> HoldTable {
    let mut t = table();
    t.enter(&e(1, Efc::At(T + 50)), 7, T).unwrap();
    t
}

// REQ: OA-FLT-056
#[test]
fn an_amend_with_an_unchanged_efc_is_not_checked_against_the_time() {
    // The stored EFC is T + 50; amend at times where it is far ahead, one ahead, now, passed.
    let stored = Efc::At(T + 50);
    let mut t = passed_hold();
    let mut v = 1;
    for at in [T + 49, T + 50, T + 51, T + 80, T + 5000] {
        let a = t
            .amend(&entry(1, 1, Some(v as i32), stored), v, 2, at)
            .unwrap();
        assert_eq!(a.after.unwrap().efc, stored, "amend at {at}");
        v += 1;
    }
    // More than the maximum ahead of the amend time: the stored EFC was valid when entered.
    let mut far = HoldTable::new(config()).unwrap();
    far.enter(&e(1, Efc::At(T + AHEAD)), 7, T).unwrap();
    let a = far.amend(&e(1, Efc::At(T + AHEAD)), 1, 2, T).unwrap();
    assert_eq!(a.version_after, 2);
    // A hold whose EFC passed keeps its place as Passed after an amend of the altitude.
    let mut out = [Due::BLANK; 1];
    assert_eq!(t.due_list(T + 5000, &mut out), Ok(1));
    assert_eq!(out[0].state, DueState::Passed { ns: 4950 });
    assert_eq!(out[0].altitude_ft, Some(5));
}

// REQ: OA-FLT-056
#[test]
fn an_amend_that_changes_the_efc_is_checked_as_an_enter_is() {
    let mut t = passed_hold();
    let now = T + 80;
    let at_now = e(1, Efc::At(now));
    refused_with(&mut t, Refusal::EfcNotAfterEntry, |t| {
        ok(t.amend(&at_now, 1, 2, now))
    });
    let before = e(1, Efc::At(now - 1));
    refused_with(&mut t, Refusal::EfcNotAfterEntry, |t| {
        ok(t.amend(&before, 1, 2, now))
    });
    let far = e(1, Efc::At(now + AHEAD + 1));
    refused_with(&mut t, Refusal::EfcTooFarAhead, |t| {
        ok(t.amend(&far, 1, 2, now))
    });
    // Dropping the EFC is still refused, passed or not.
    let none = e(1, Efc::NotStated);
    refused_with(&mut t, Refusal::EfcLostByAmend, |t| {
        ok(t.amend(&none, 1, 2, now))
    });
    let a = t.amend(&e(1, Efc::At(now + 1)), 1, 2, now).unwrap();
    assert_eq!(a.after.unwrap().efc, Efc::At(now + 1));
    assert_eq!(
        ok(t.amend(&e(1, Efc::At(now + 1 + AHEAD)), 2, 2, now + 1)),
        Ok(())
    );
}

// REQ: OA-FLT-056
#[test]
fn enter_revise_and_withdraw_keep_their_efc_checks() {
    let mut t = passed_hold();
    let now = T + 80;
    // A revision to the stored value is still a revision, and is checked.
    refused_with(&mut t, Refusal::EfcNotAfterEntry, |t| {
        ok(t.revise_efc(1, 1, T + 50, 2, now))
    });
    refused_with(&mut t, Refusal::EfcNotAfterEntry, |t| {
        ok(t.enter(&e(2, Efc::At(now)), 2, now))
    });
    assert_eq!(ok(t.withdraw_efc(1, 1, 2, now)), Ok(()));
}

// REQ: OA-FLT-057
#[test]
fn the_noefc_order_is_by_entry_and_an_amend_does_not_reset_it() {
    let mut t = table();
    t.enter(&e(1, Efc::NotStated), 1, T).unwrap();
    t.enter(&e(2, Efc::NotStated), 1, T + 10).unwrap();
    t.enter(&e(3, Efc::NotStated), 1, T + 5).unwrap();
    let mut out = [Due::BLANK; 3];
    t.due_list(T + 100, &mut out).unwrap();
    let order = |o: &[Due; 3]| o.iter().map(|d| d.flight).collect::<Vec<_>>();
    assert_eq!(order(&out), vec![1, 3, 2]);
    // Amending the first, much later, leaves it first and its entry time as it was.
    t.amend(&entry(1, 2, Some(9000), Efc::NotStated), 1, 4, T + 90)
        .unwrap();
    t.due_list(T + 100, &mut out).unwrap();
    assert_eq!(order(&out), vec![1, 3, 2]);
    assert_eq!(out[0].entered_ns, T);
    // The refusal for a now before the last change uses the change time.
    refused_with(&mut t, Refusal::NowBeforeLastChange, |t| {
        ok(t.due_list(T + 89, &mut [Due::BLANK; 3]))
    });
    assert_eq!(t.due_list(T + 90, &mut out), Ok(3));
}

// REQ: OA-FLT-056
#[test]
fn entered_fields_never_change_and_changed_fields_follow_every_write() {
    let mut t = with_one(); // entered by 7 at T
    let check = |t: &HoldTable, by: u64, at: i64| {
        let r = t.get(1).unwrap().record;
        assert_eq!((r.entered_by, r.entered_ns), (7, T));
        assert_eq!((r.changed_by, r.changed_ns), (by, at));
    };
    check(&t, 7, T);
    t.amend(&entry(1, 2, None, Efc::NotStated), 1, 8, T + 10)
        .unwrap();
    check(&t, 8, T + 10);
    t.revise_efc(1, 2, T + 40, 9, T + 20).unwrap();
    check(&t, 9, T + 20);
    t.withdraw_efc(1, 3, 6, T + 30).unwrap();
    check(&t, 6, T + 30);
    // Time is checked against the last change, not the entry.
    refused_with(&mut t, Refusal::TimeWentBack, |t| {
        ok(t.amend(&e(1, Efc::NotStated), 4, 1, T + 29))
    });
    assert_eq!(ok(t.amend(&e(1, Efc::NotStated), 4, 1, T + 30)), Ok(()));
    // A refusal changes neither.
    check(&t, 1, T + 30);
    // The audit record carries both, before and after.
    let a = t.revise_efc(1, 5, T + 60, 3, T + 31).unwrap();
    let (b, f) = (a.before.unwrap(), a.after.unwrap());
    assert_eq!(
        (b.entered_by, b.entered_ns, b.changed_by, b.changed_ns),
        (7, T, 1, T + 30)
    );
    assert_eq!(
        (f.entered_by, f.entered_ns, f.changed_by, f.changed_ns),
        (7, T, 3, T + 31)
    );
}

// REQ: OA-FLT-055
#[test]
fn an_enter_after_a_cancel_begins_a_new_hold() {
    let mut t = with_one();
    t.amend(&e(1, Efc::NotStated), 1, 8, T + 10).unwrap();
    t.cancel(1, 2, 8, T + 20).unwrap();
    t.enter(&e(1, Efc::NotStated), 5, T + 30).unwrap();
    let h = t.get(1).unwrap();
    assert_eq!(h.version, 3);
    assert_eq!((h.record.entered_by, h.record.entered_ns), (5, T + 30));
    assert_eq!((h.record.changed_by, h.record.changed_ns), (5, T + 30));
}

/// Flight 1 entered (version 1), amended (2), cancelled, entered again with another fix, altitude
/// and EFC (3). The caller holding version 1 or 2 of the old hold must not change the new one.
fn reentered() -> HoldTable {
    let mut t = with_one();
    t.amend(&e(1, Efc::NotStated), 1, 7, T + 1).unwrap();
    t.cancel(1, 2, 7, T + 2).unwrap();
    t.enter(&entry(1, 2, Some(9000), Efc::At(T + 60)), 8, T + 3)
        .unwrap();
    t
}

// REQ: OA-FLT-055
#[test]
fn a_late_call_with_the_old_hold_s_version_is_refused_on_the_new_hold() {
    let mut t = reentered();
    assert_eq!(t.get(1).unwrap().version, 3);
    for old in [1u64, 2] {
        let x = entry(1, 1, Some(5000), Efc::NotStated);
        refused_with(&mut t, Refusal::StaleVersion, |t| {
            ok(t.amend(&x, old, 1, T + 10))
        });
        refused_with(&mut t, Refusal::StaleVersion, |t| {
            ok(t.revise_efc(1, old, T + 20, 1, T + 10))
        });
        refused_with(&mut t, Refusal::StaleVersion, |t| {
            ok(t.withdraw_efc(1, old, 1, T + 10))
        });
        refused_with(&mut t, Refusal::StaleVersion, |t| {
            ok(t.cancel(1, old, 1, T + 10))
        });
    }
    let r = t.get(1).unwrap().record;
    assert_eq!(
        (r.fix, r.altitude_ft, r.efc),
        (fix(2), Some(9000), Efc::At(T + 60))
    );
    assert_eq!(ok(t.cancel(1, 3, 1, T + 10)), Ok(()));
}

// REQ: OA-FLT-055
#[test]
fn versions_rise_across_flights_and_a_refused_write_takes_no_number() {
    let mut t = table();
    let a = t.enter(&e(5, Efc::NotStated), 1, T).unwrap();
    let b = t.enter(&e(2, Efc::NotStated), 1, T).unwrap();
    assert_eq!((a.version_before, a.version_after), (0, 1));
    assert_eq!((b.version_before, b.version_after), (0, 2));
    let c = t.revise_efc(5, 1, T + 9, 1, T).unwrap();
    assert_eq!((c.version_before, c.version_after), (1, 3));
    let d = t.amend(&e(2, Efc::NotStated), 2, 1, T).unwrap();
    assert_eq!((d.version_before, d.version_after), (2, 4));
    let w = t.withdraw_efc(5, 3, 1, T).unwrap();
    assert_eq!((w.version_before, w.version_after), (3, 5));
    // Refused writes of every kind take none.
    assert!(t.enter(&e(5, Efc::NotStated), 1, T).is_err());
    assert!(t.enter(&e(7, Efc::At(T)), 1, T).is_err());
    assert!(t.amend(&e(2, Efc::NotStated), 1, 1, T).is_err());
    assert!(t.revise_efc(2, 4, T, 1, T).is_err());
    assert!(t.withdraw_efc(2, 4, 1, T).is_err());
    // A cancel takes none either.
    let x = t.cancel(5, 5, 1, T).unwrap();
    assert_eq!((x.version_before, x.version_after), (5, 5));
    let n = t.enter(&e(5, Efc::NotStated), 1, T).unwrap();
    assert_eq!(n.version_after, 6);
    assert_eq!(t.get(2).unwrap().version, 4);
    assert_eq!(t.get(5).unwrap().version, 6);
}
