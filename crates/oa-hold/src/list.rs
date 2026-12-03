//! The due list and the stack. Pure: the same table and time give the same answer.

use crate::{Due, DueState, Efc, FixId, Hold, Refusal, StackEntry, StackFlag};

/// Where a hold stands against its EFC at `now_ns`. `0 < remaining <= warn_ns` is due; at or
/// past the EFC is passed. Differences saturate, so no input overflows.
pub(crate) fn state_at(efc: Efc, now_ns: i64, warn_ns: i64) -> DueState {
    match efc {
        Efc::NotStated => DueState::NoEfc,
        Efc::At(at) => {
            if now_ns >= at {
                DueState::Passed {
                    ns: now_ns.saturating_sub(at),
                }
            } else {
                let ns = at.saturating_sub(now_ns);
                if ns <= warn_ns {
                    DueState::Due { ns }
                } else {
                    DueState::Ahead { ns }
                }
            }
        }
    }
}

/// The order of the due list: passed (longest first), due (soonest first), no EFC (earliest
/// entered first), ahead (soonest first); ties by flight handle ascending.
fn due_key(d: &Due) -> (u8, i64, u64) {
    match d.state {
        DueState::Passed { ns } => (0, 0i64.saturating_sub(ns), d.flight),
        DueState::Due { ns } => (1, ns, d.flight),
        DueState::NoEfc => (2, d.entered_ns, d.flight),
        DueState::Ahead { ns } => (3, ns, d.flight),
    }
}

/// Writes every hold once into `out` and returns how many. Refuses, writing nothing, when `now_ns`
/// is before a hold's last change or `out` is short.
pub(crate) fn write_due(
    holds: &[Hold],
    now_ns: i64,
    warn_ns: i64,
    out: &mut [Due],
) -> Result<usize, Refusal> {
    if holds.iter().any(|h| now_ns < h.record.changed_ns) {
        return Err(Refusal::NowBeforeLastChange);
    }
    if out.len() < holds.len() {
        return Err(Refusal::OutputTooShort);
    }
    for (h, slot) in holds.iter().zip(out.iter_mut()) {
        let r = &h.record;
        *slot = Due {
            flight: r.flight,
            fix: r.fix,
            altitude_ft: r.altitude_ft,
            efc: r.efc,
            entered_ns: r.entered_ns,
            state: state_at(r.efc, now_ns, warn_ns),
        };
    }
    if let Some(list) = out.get_mut(..holds.len()) {
        list.sort_unstable_by_key(due_key);
    }
    Ok(holds.len())
}

/// The order of a stack: ascending altitude, none last, ties by flight handle.
fn stack_key(s: &StackEntry) -> (bool, i32, u64) {
    (
        s.altitude_ft.is_none(),
        s.altitude_ft.unwrap_or(0),
        s.flight,
    )
}

/// Writes the holds at `fix` into `out`, ascending by altitude, and returns how many. Refuses,
/// writing nothing, when the fix is not stated or `out` is short. Two holds at one stated
/// altitude are both listed, both flagged.
pub(crate) fn write_stack(
    holds: &[Hold],
    fix: &FixId,
    out: &mut [StackEntry],
) -> Result<usize, Refusal> {
    if *fix == [0; 8] {
        return Err(Refusal::FixNotStated);
    }
    let n = holds.iter().filter(|h| h.record.fix == *fix).count();
    if out.len() < n {
        return Err(Refusal::OutputTooShort);
    }
    let at_fix = holds.iter().filter(|h| h.record.fix == *fix);
    for (h, slot) in at_fix.zip(out.iter_mut()) {
        *slot = StackEntry {
            flight: h.record.flight,
            altitude_ft: h.record.altitude_ft,
            efc: h.record.efc,
            flag: StackFlag::Alone,
        };
    }
    let Some(list) = out.get_mut(..n) else {
        return Err(Refusal::OutputTooShort);
    };
    list.sort_unstable_by_key(stack_key);
    // Equal altitudes are neighbours after the sort; flag both of every pair.
    for i in 1..n {
        let (a, b) = (
            list.get(i.saturating_sub(1)).and_then(|s| s.altitude_ft),
            list.get(i).and_then(|s| s.altitude_ft),
        );
        if a.is_some() && a == b {
            for j in [i.saturating_sub(1), i] {
                if let Some(s) = list.get_mut(j) {
                    s.flag = StackFlag::SharedAltitude;
                }
            }
        }
    }
    Ok(n)
}
