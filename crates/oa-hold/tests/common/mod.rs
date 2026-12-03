//! A plain reference model of the hold table, written from the stated rules, and the glue that
//! runs one operation on both the table and the model and compares everything.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_hold::*;
use std::cmp::Ordering;

pub const WARN: i64 = 10;
pub const AHEAD: i64 = 100;

pub fn config() -> Config {
    Config {
        efc_warn_ns: WARN,
        max_efc_ahead_ns: AHEAD,
    }
}

pub fn fix(n: u8) -> FixId {
    [n, 0, 0, 0, 0, 0, 0, 0]
}

pub fn entry(flight: u64, fx: u8, alt: Option<i32>, efc: Efc) -> HoldEntry {
    HoldEntry {
        flight,
        fix: fix(fx),
        course_deg: 90,
        turn: Turn::Right,
        leg: Leg::TimeS(60),
        altitude_ft: alt,
        efc,
    }
}

#[derive(Clone, Debug)]
pub enum Op {
    Enter(HoldEntry, u64, i64),
    Amend(HoldEntry, u64, u64, i64),
    Revise(u64, u64, i64, u64, i64),
    Withdraw(u64, u64, u64, i64),
    Cancel(u64, u64, u64, i64),
    Due(i64, usize),
    Stack(FixId, usize),
}

/// What kind of thing happened, for coverage counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Accepted(usize),
    Refused(Refusal),
    ListOk,
}

#[derive(Clone, Default)]
pub struct Model {
    pub holds: Vec<(HoldRecord, u64)>,
    pub refused: [u64; REFUSAL_COUNT],
    pub accepted: u64,
    /// The last version given; every accepted write takes the next one.
    pub last: u64,
}

fn rec(e: &HoldEntry, by: u64, at: i64) -> HoldRecord {
    HoldRecord {
        flight: e.flight,
        fix: e.fix,
        course_deg: e.course_deg,
        turn: e.turn,
        leg: e.leg,
        altitude_ft: e.altitude_ft,
        efc: e.efc,
        entered_by: by,
        entered_ns: at,
        changed_by: by,
        changed_ns: at,
    }
}

impl Model {
    fn pos(&self, f: u64) -> Option<usize> {
        self.holds.iter().position(|h| h.0.flight == f)
    }

    fn efc_ok(efc: Efc, t: i64) -> Result<(), Refusal> {
        if let Efc::At(a) = efc {
            if i128::from(a) <= i128::from(t) {
                return Err(Refusal::EfcNotAfterEntry);
            }
            if i128::from(a) - i128::from(t) > i128::from(AHEAD) {
                return Err(Refusal::EfcTooFarAhead);
            }
        }
        Ok(())
    }

    fn fields_ok(e: &HoldEntry, t: i64, prior: Option<Efc>) -> Result<(), Refusal> {
        if e.fix.iter().all(|b| *b == 0) {
            return Err(Refusal::FixNotStated);
        }
        if !(1..=360).contains(&e.course_deg) {
            return Err(Refusal::CourseOutOfRange);
        }
        let zero = match e.leg {
            Leg::TimeS(n) | Leg::DistanceTenthNm(n) => n == 0,
        };
        if zero {
            return Err(Refusal::LegZero);
        }
        if let Some(Efc::At(_)) = prior {
            if e.efc == Efc::NotStated {
                return Err(Refusal::EfcLostByAmend);
            }
        }
        // An amendment that states the EFC the hold already has is not checked against time.
        if prior == Some(e.efc) {
            return Ok(());
        }
        Self::efc_ok(e.efc, t)
    }

    /// Finds the hold for an operation on an existing one: unknown, stale, exhausted, time.
    fn existing(&self, f: u64, ver: u64, t: i64, bumps: bool) -> Result<usize, Refusal> {
        let i = self.pos(f).ok_or(Refusal::UnknownHold)?;
        let (r, v) = &self.holds[i];
        if *v != ver {
            return Err(Refusal::StaleVersion);
        }
        if bumps && self.last == u64::MAX {
            return Err(Refusal::VersionExhausted);
        }
        if t < r.changed_ns {
            return Err(Refusal::TimeWentBack);
        }
        Ok(i)
    }

    fn audit(
        op: AuditOp,
        f: u64,
        records: (Option<HoldRecord>, Option<HoldRecord>),
        versions: (u64, u64),
        by: u64,
        t: i64,
    ) -> AuditRecord {
        AuditRecord {
            op,
            flight: f,
            before: records.0,
            after: records.1,
            version_before: versions.0,
            version_after: versions.1,
            principal: by,
            time_ns: t,
        }
    }

    fn put(&mut self, i: usize, new: HoldRecord, op: AuditOp, by: u64, t: i64) -> AuditRecord {
        let (old, v) = self.holds[i];
        self.last += 1;
        self.holds[i] = (new, self.last);
        Self::audit(
            op,
            new.flight,
            (Some(old), Some(new)),
            (v, self.last),
            by,
            t,
        )
    }

    pub fn apply(&mut self, op: &Op) -> Result<AuditRecord, Refusal> {
        match op {
            Op::Enter(e, by, t) => {
                if self.pos(e.flight).is_some() {
                    return Err(Refusal::HoldAlreadyExists);
                }
                if self.last == u64::MAX {
                    return Err(Refusal::VersionExhausted);
                }
                Self::fields_ok(e, *t, None)?;
                if self.holds.len() >= 1024 {
                    return Err(Refusal::TableFull);
                }
                let r = rec(e, *by, *t);
                self.last += 1;
                self.holds.push((r, self.last));
                Ok(Self::audit(
                    AuditOp::Enter,
                    e.flight,
                    (None, Some(r)),
                    (0, self.last),
                    *by,
                    *t,
                ))
            }
            Op::Amend(e, ver, by, t) => {
                let i = self.existing(e.flight, *ver, *t, true)?;
                Self::fields_ok(e, *t, Some(self.holds[i].0.efc))?;
                let mut r = rec(e, *by, *t);
                r.entered_by = self.holds[i].0.entered_by;
                r.entered_ns = self.holds[i].0.entered_ns;
                Ok(self.put(i, r, AuditOp::Amend, *by, *t))
            }
            Op::Revise(f, ver, efc, by, t) => {
                let i = self.existing(*f, *ver, *t, true)?;
                Self::efc_ok(Efc::At(*efc), *t)?;
                let mut r = self.holds[i].0;
                r.efc = Efc::At(*efc);
                r.changed_by = *by;
                r.changed_ns = *t;
                Ok(self.put(i, r, AuditOp::ReviseEfc, *by, *t))
            }
            Op::Withdraw(f, ver, by, t) => {
                let i = self.existing(*f, *ver, *t, true)?;
                if self.holds[i].0.efc == Efc::NotStated {
                    return Err(Refusal::NothingToWithdraw);
                }
                let mut r = self.holds[i].0;
                r.efc = Efc::NotStated;
                r.changed_by = *by;
                r.changed_ns = *t;
                Ok(self.put(i, r, AuditOp::WithdrawEfc, *by, *t))
            }
            Op::Cancel(f, ver, by, t) => {
                let i = self.existing(*f, *ver, *t, false)?;
                let (r, v) = self.holds.remove(i);
                Ok(Self::audit(
                    AuditOp::Cancel,
                    *f,
                    (Some(r), None),
                    (v, v),
                    *by,
                    *t,
                ))
            }
            Op::Due(..) | Op::Stack(..) => unreachable!("lists are checked by `check_list`"),
        }
    }

    fn state(efc: Efc, now: i64) -> DueState {
        match efc {
            Efc::NotStated => DueState::NoEfc,
            Efc::At(a) => {
                let diff = i128::from(a) - i128::from(now);
                if diff <= 0 {
                    DueState::Passed {
                        ns: i64::try_from(-diff).unwrap(),
                    }
                } else if diff <= i128::from(WARN) {
                    DueState::Due {
                        ns: i64::try_from(diff).unwrap(),
                    }
                } else {
                    DueState::Ahead {
                        ns: i64::try_from(diff).unwrap(),
                    }
                }
            }
        }
    }

    pub fn due(&self, now: i64) -> Result<Vec<Due>, Refusal> {
        if self.holds.iter().any(|h| h.0.changed_ns > now) {
            return Err(Refusal::NowBeforeLastChange);
        }
        let mut v: Vec<Due> = self
            .holds
            .iter()
            .map(|(r, _)| Due {
                flight: r.flight,
                fix: r.fix,
                altitude_ft: r.altitude_ft,
                efc: r.efc,
                entered_ns: r.entered_ns,
                state: Self::state(r.efc, now),
            })
            .collect();
        v.sort_by(Self::due_cmp);
        Ok(v)
    }

    fn rank(s: DueState) -> u8 {
        match s {
            DueState::Passed { .. } => 0,
            DueState::Due { .. } => 1,
            DueState::NoEfc => 2,
            DueState::Ahead { .. } => 3,
        }
    }

    fn due_cmp(a: &Due, b: &Due) -> Ordering {
        let by_rank = Self::rank(a.state).cmp(&Self::rank(b.state));
        let within = match (a.state, b.state) {
            (DueState::Passed { ns: x }, DueState::Passed { ns: y }) => y.cmp(&x),
            (DueState::Due { ns: x }, DueState::Due { ns: y }) => x.cmp(&y),
            (DueState::Ahead { ns: x }, DueState::Ahead { ns: y }) => x.cmp(&y),
            (DueState::NoEfc, DueState::NoEfc) => a.entered_ns.cmp(&b.entered_ns),
            _ => Ordering::Equal,
        };
        by_rank.then(within).then(a.flight.cmp(&b.flight))
    }

    pub fn stack(&self, fx: &FixId) -> Result<Vec<StackEntry>, Refusal> {
        if fx.iter().all(|b| *b == 0) {
            return Err(Refusal::FixNotStated);
        }
        let here: Vec<&HoldRecord> = self
            .holds
            .iter()
            .map(|h| &h.0)
            .filter(|r| r.fix == *fx)
            .collect();
        let mut v: Vec<StackEntry> = here
            .iter()
            .map(|r| {
                let shared = r.altitude_ft.is_some()
                    && here
                        .iter()
                        .filter(|o| o.altitude_ft == r.altitude_ft)
                        .count()
                        > 1;
                StackEntry {
                    flight: r.flight,
                    altitude_ft: r.altitude_ft,
                    efc: r.efc,
                    flag: if shared {
                        StackFlag::SharedAltitude
                    } else {
                        StackFlag::Alone
                    },
                }
            })
            .collect();
        v.sort_by(|a, b| {
            let alt = match (a.altitude_ft, b.altitude_ft) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            };
            alt.then(a.flight.cmp(&b.flight))
        });
        Ok(v)
    }
}

/// Runs `op` on the table and the model. Panics, with `ctx`, on any difference.
pub fn step(t: &mut HoldTable, m: &mut Model, op: &Op, ctx: &str) -> Outcome {
    let before = t.clone();
    let out = match op {
        Op::Due(now, cap) => step_due(t, m, *now, *cap, ctx),
        Op::Stack(fx, cap) => step_stack(t, m, fx, *cap, ctx),
        _ => step_mutation(t, m, op, ctx),
    };
    if let Outcome::Refused(r) = out {
        m.refused[r.index()] += 1;
        assert!(t.same_state(&before), "{ctx}: refusal changed the table");
    }
    // Content, counts.
    assert_eq!(t.len(), m.holds.len(), "{ctx}");
    for (r, v) in &m.holds {
        assert_eq!(
            t.get(r.flight),
            Some(Hold {
                record: *r,
                version: *v
            }),
            "{ctx}"
        );
    }
    assert_eq!(t.counts().refused, m.refused, "{ctx}");
    let mut_ops = matches!(out, Outcome::Accepted(_));
    if !mut_ops {
        assert!(
            t.same_state(&before),
            "{ctx}: a non-mutating call changed the table"
        );
    }
    assert_eq!(t.counts().accepted, m.accepted, "{ctx}");
    out
}

fn step_due(t: &mut HoldTable, m: &Model, now: i64, cap: usize, ctx: &str) -> Outcome {
    let want = m.due(now);
    let mut buf = vec![Due::BLANK; cap];
    let got = t.due_list(now, &mut buf);
    let want = want.and_then(|w| {
        if cap < w.len() {
            Err(Refusal::OutputTooShort)
        } else {
            Ok(w)
        }
    });
    match (got, want) {
        (Ok(n), Ok(w)) => {
            assert_eq!(&buf[..n], &w[..], "{ctx}");
            assert!(
                buf[n..].iter().all(|d| *d == Due::BLANK),
                "{ctx}: wrote past n"
            );
            Outcome::ListOk
        }
        (Err(g), Err(w)) => {
            assert_eq!(g, w, "{ctx}");
            assert!(
                buf.iter().all(|d| *d == Due::BLANK),
                "{ctx}: wrote on refusal"
            );
            Outcome::Refused(g)
        }
        (g, w) => panic!("{ctx}: table {g:?} model {w:?}"),
    }
}

fn step_stack(t: &mut HoldTable, m: &Model, fx: &FixId, cap: usize, ctx: &str) -> Outcome {
    let want = m.stack(fx);
    let mut buf = vec![StackEntry::BLANK; cap];
    let got = t.stack(fx, &mut buf);
    let want = want.and_then(|w| {
        if cap < w.len() {
            Err(Refusal::OutputTooShort)
        } else {
            Ok(w)
        }
    });
    match (got, want) {
        (Ok(n), Ok(w)) => {
            assert_eq!(&buf[..n], &w[..], "{ctx}");
            assert!(
                buf[n..].iter().all(|d| *d == StackEntry::BLANK),
                "{ctx}: wrote past n"
            );
            Outcome::ListOk
        }
        (Err(g), Err(w)) => {
            assert_eq!(g, w, "{ctx}");
            assert!(
                buf.iter().all(|d| *d == StackEntry::BLANK),
                "{ctx}: wrote on refusal"
            );
            Outcome::Refused(g)
        }
        (g, w) => panic!("{ctx}: table {g:?} model {w:?}"),
    }
}

fn step_mutation(t: &mut HoldTable, m: &mut Model, op: &Op, ctx: &str) -> Outcome {
    let want = m.apply(op);
    let got = match op {
        Op::Enter(e, by, at) => t.enter(e, *by, *at),
        Op::Amend(e, v, by, at) => t.amend(e, *v, *by, *at),
        Op::Revise(f, v, x, by, at) => t.revise_efc(*f, *v, *x, *by, *at),
        Op::Withdraw(f, v, by, at) => t.withdraw_efc(*f, *v, *by, *at),
        Op::Cancel(f, v, by, at) => t.cancel(*f, *v, *by, *at),
        _ => unreachable!(),
    };
    assert_eq!(got, want, "{ctx}");
    match got {
        Ok(a) => {
            m.accepted += 1;
            Outcome::Accepted(a.op as usize)
        }
        Err(r) => Outcome::Refused(r),
    }
}
