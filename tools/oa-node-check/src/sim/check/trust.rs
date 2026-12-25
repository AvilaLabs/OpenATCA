//! Check (f), of a restarted node that is not trusted when the run ends (shell).

use super::*;
use crate::sim::after_faults::heal_bound_ms;

/// The time a restarted node has to be trusted in: its twelve matches in a row, each of a window
/// of 5 s, and 20 s.
pub const TRUST_MS: u64 = 80_000;

/// When `node` had adopted every window that was ready before battery or late frames that ended
/// at `to` let its comparison lane step again: not before `to`, and for a node that never adopted
/// the last of them the bound check (s) holds it to.
fn caught_up_ms(record: &Record, (first, replay): (u64, u64), node: usize, to: u64) -> u64 {
    let span = WINDOW_NS as u64 / 1_000_000;
    let Some(last) = (to.saturating_sub(5_001) / span).checked_sub(2) else {
        return to;
    };
    let adopted = record.adopts.get(&(node, first + last));
    adopted.map_or(to + heal_bound_ms(to, replay), |t| (*t).max(to))
}

/// By when a node that restarted at `restarted` is to be trusted: `TRUST_MS` after the restart,
/// or, when battery or late frames hold its comparison lane before that, `TRUST_MS` after it has
/// adopted what it skipped (`caught_up_ms`), and so again for what holds it before that time. A
/// match needs a window that the node and two peers hold, and a peer holds the last `keep`: the
/// windows skipped match nothing, the count begins again behind them (`Machine::shadow_step`),
/// and the node is then where one that has just restarted is. `None` if what holds it lasts to
/// the end of the run: a node that stays on battery compares nothing.
pub fn trust_due_ms(
    plan: &Plan,
    record: &Record,
    (first, replay): (u64, u64),
    (node, restarted): (usize, u64),
) -> Option<u64> {
    let spans = plan.battery_spans().into_iter().chain(plan.late_spans());
    let spans: Vec<(u64, u64)> = spans
        .filter(|(n, _, _)| *n == node)
        .map(|(_, from, to)| (from, to))
        .collect();
    let mut from = restarted;
    loop {
        let due = from + TRUST_MS;
        let held = spans.iter().filter(|(a, b)| *a < due && *b > from);
        let Some(to) = held.map(|(_, to)| *to).max() else {
            return Some(due);
        };
        if to == WHOLE_RUN {
            return None;
        }
        from = caught_up_ms(record, (first, replay), node, to);
    }
}

/// Whether a restarted node read its log for nothing so late that the next read, and then the
/// matches of `SHADOW_MATCHES` windows, run past the end of the feed.
fn waiting_on_a_read(plan: &Plan, record: &Record, node: usize, restarted: u64) -> bool {
    reads_of(record, node).any(|t| {
        t >= restarted
            && t + REREAD_MS + u64::from(SHADOW_MATCHES) * 5_000 + 15_000 > FEED_END_MS
            && empty_read(plan, record, node, t)
    })
}

/// (f), of a node that restarted at `restarted` and is not trusted when the run ends: it fails if
/// the time it had (`trust_due_ms`) was over before the feed ended, unless it waits on a read.
pub(super) fn not_trusted(
    (plan, f): (&Plan, &Facts),
    record: &Record,
    rate: (u64, u64),
    (node, restarted): (usize, u64),
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let faulty =
        !(f.corrupt.is_empty() && f.liars.is_empty() && f.damaged.is_empty() && f.dead.is_empty());
    let due = trust_due_ms(plan, record, rate, (node, restarted));
    if faulty || due.is_none_or(|due| due >= FEED_END_MS) {
        return;
    }
    if waiting_on_a_read(plan, record, node, restarted) {
        stats.excused += 1;
    } else {
        let text = format!("n{node} restarted at {restarted} ms and was not trusted by the end");
        fail(out, 'f', text);
    }
}
