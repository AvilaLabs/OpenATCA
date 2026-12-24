//! Which of the open alerts there would be by the minima of now alone (OA-CA-070). The minima of a
//! later place begin an alert sooner; they must not have it hidden, nor keep another out, when the pair
//! is lost by the minima of where it is.

use oa_safety::inhibit::{in_force, pair_suppressions, InhibitTable};

use crate::ahead::Loss;
use crate::cycle::{extend_alert, new_alert, pair_key, Deferred};
use crate::state::{alert_push, CaState};
use crate::types::{Alert, AlertLog, CycleStats};

/// An alert is shown this long after its last cycle in conflict, tenths of a second, and a pair
/// suppression ends with it: the session's display hold (OA-CA-076).
const SHOWN_DS: u8 = 30;

/// [`Alert::later_ds`] of an alert whose pair has not been lost by the minima of now.
const NEVER: u8 = u8::MAX;

/// By which minima a pair in conflict is lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LostBy {
    /// Those of a later place only: by those of now it is not in conflict.
    Later,
    Now,
    /// Those of now, and its open alert was suppressed while those alone would not have shown it: the
    /// alert ends, and one the suppression is not of begins.
    NowAnew,
}

impl LostBy {
    pub(crate) fn of(loss: &Loss, present: (f64, f64)) -> Self {
        if loss.minima == present || loss.present_loss_s.is_some() {
            Self::Now
        } else {
            Self::Later
        }
    }
}

fn tenths(ns: i64) -> u8 {
    u8::try_from(ns.saturating_add(99_999_999) / 100_000_000).unwrap_or(NEVER)
}

/// [`Alert::later_ds`] after a cycle at `t_ns` that found the pair in conflict, or kept its alert for a
/// later place it did not look at (`by` is then [`LostBy::Later`]). `a` is the alert before that cycle.
pub(crate) fn later_after(a: &Alert, by: LostBy, t_ns: i64) -> u8 {
    if by != LostBy::Later {
        0
    } else if a.ticks_conflict == 0 {
        NEVER
    } else {
        a.later_ds
            .saturating_add(tenths(t_ns.saturating_sub(a.end_ns)))
    }
}

/// Whether a pair suppression covers `a` at `t_ns` that would not by the minima of now alone: at the
/// cycle before, at `before_ns`, those would not have shown the alert, so either there was none to
/// suppress or its suppression had ended.
pub(crate) fn suppressed_too_soon(
    table: &InhibitTable,
    a: &Alert,
    before_ns: i64,
    t_ns: i64,
) -> bool {
    let since = a
        .later_ds
        .saturating_add(tenths(before_ns.saturating_sub(a.end_ns)));
    a.later_ds != 0
        && since >= SHOWN_DS
        && pair_suppressions(table).iter().any(|c| {
            (c.addr_a, c.addr_b, c.alert_start_ns) == (a.addr_a, a.addr_b, a.start_ns)
                && in_force(c.start_ns, c.end_ns, t_ns)
        })
}

/// Keeps `d` for [`second_pass`]. In a full waiting room a pair lost by the minima of now takes the
/// place of the last one that is not, which is dropped and counted.
pub(crate) fn defer(st: &mut CaState, d: Deferred, stats: &mut CycleStats) {
    if st.deferred.len() < st.cfg.max_open {
        st.deferred.push(d);
        return;
    }
    stats.open_dropped += 1;
    let later = |w: &Deferred| w.seen.by == LostBy::Later;
    if d.seen.by != LostBy::Later {
        if let Some(at) = st.deferred.iter().rposition(later) {
            st.deferred.remove(at);
            st.deferred.push(d);
        }
    }
}

/// The pairs that wait, now that every alert in conflict this cycle, and every alert the cycle keeps
/// alive, is known. One found the open table full in the first pass: it takes the place of the held
/// alert with the oldest last conflict, which is finished into the log as if its hold had run out
/// (counted in `open_evicted`), or, lost by the minima of now, of an alert that is there for a later place
/// only (`later_place`, counted as dropped too), or is dropped and counted when there is none.
/// When every held alert is under the 3 s display hold the oldest is still the one evicted: it leaves
/// the scope early (OA-CA-076). One whose alert begins anew ends the alert it had.
pub(crate) fn second_pass(st: &mut CaState, stats: &mut CycleStats, alerts: &mut AlertLog) {
    let mut k = 0;
    while let Some(d) = st.deferred.get(k).copied() {
        k += 1;
        let key = pair_key(d.addr_a, d.addr_b);
        let search =
            |open: &[Alert]| open.binary_search_by_key(&key, |a| pair_key(a.addr_a, a.addr_b));
        let mut p = match search(&st.open) {
            Err(p) => p,
            Ok(p) if d.seen.by == LostBy::NowAnew => {
                close(st, p, stats, alerts);
                p
            }
            Ok(_) => continue,
        };
        if st.open.len() >= st.cfg.max_open {
            let held = oldest_held(&st.open, d.seen.t_ns);
            let later = || (d.seen.by != LostBy::Later).then(|| later_place(&st.open))?;
            let Some(gives_up) = held.or_else(later) else {
                stats.open_dropped += 1;
                continue;
            };
            stats.open_dropped += u64::from(held.is_none());
            close(st, gives_up, stats, alerts);
            stats.open_evicted += 1;
            p = search(&st.open).unwrap_or_else(|at| at);
        }
        st.open
            .insert(p, new_alert(d.addr_a, d.addr_b, d.seen.t_ns, &d.seen.p));
        stats.opened += 1;
        extend_alert(st, p, &d.seen);
    }
    st.deferred.clear();
}

/// Finishes the open alert at `at` into the log.
fn close(st: &mut CaState, at: usize, stats: &mut CycleStats, alerts: &mut AlertLog) {
    if !alert_push(alerts, &st.open.remove(at)) {
        stats.alerts_dropped += 1;
    }
    stats.closed += 1;
}

/// The index of the alert in the table that is only held (its last conflict before `t_ns`) with
/// the oldest last conflict; the first of equals, so the choice is the same on every run.
fn oldest_held(open: &[Alert], t_ns: i64) -> Option<usize> {
    let mut best: Option<(usize, i64)> = None;
    for (k, a) in open.iter().enumerate() {
        if a.end_ns < t_ns && best.is_none_or(|(_, e)| a.end_ns < e) {
            best = Some((k, a.end_ns));
        }
    }
    best.map(|(k, _)| k)
}

/// The index of the alert that is there for a later place only and has been the farthest from its loss;
/// the first of equals.
fn later_place(open: &[Alert]) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (k, a) in open.iter().enumerate() {
        if a.later_ds != 0 && best.is_none_or(|(_, ttl)| a.ttl_peak_s > ttl) {
            best = Some((k, a.ttl_peak_s));
        }
    }
    best.map(|(k, _)| k)
}
