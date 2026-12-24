//! Check (u), the standing rule of what is compared with whom (OA-NOD-059), from outside.
//!
//! The world notes which checkpoints of which member reached each node from the member itself
//! (`Record::given`) and which blocks a member answered an audit for (`Record::answered`). From
//! those alone this works out which windows were compared with whom, and holds what the nodes
//! say of it against that:
//!
//! - at the end of the run every window that left a healthy node's memory was compared with each
//!   member it needed, or was covered by an audit with it, or the node owes an audit with it from
//!   that window or an earlier one, or it said that the two were never compared then, and why, and
//!   that is so (the member was removed, or the window is older than the digests kept); and what it
//!   owes it has said;
//! - whenever a node said it had caught up, every member had been heard in the time a silence is told
//!   from (`SILENT_TICKS`), and every window it had adopted but the newest was compared with each,
//!   covered by an audit or said never to be compared. For a window in memory compared means that the
//!   two checkpoints were made of the same members' reports in it and in every window before it, and
//!   of all the members it needs, so that the states in them were looked at: two checkpoints of
//!   different reports say nothing of each other. The two are read from what the nodes sent.
//!
//! It asks this of every run, whatever its faults.

use super::check::{Failure, Stats};
use super::plan::Plan;
use super::world::Record;
use crate::machine::{Alone, LaneKind, Never, Notice, DIGEST_KEEP_BLOCKS, SILENT_TICKS, TICK_MS};
use oa_record::{CheckpointBody, WINDOW_NS};

/// How long after the last window that keeps it in memory a node decides what a window owes, in
/// virtual ms: it drops what left its memory every 16 ticks, and a clock may run slow.
const DECIDED_MS: u64 = 18_000;
const WINDOW_MS: u64 = WINDOW_NS as u64 / 1_000_000;
/// The newest windows a node that has caught up may still wait for the checkpoints of.
const ON_THEIR_WAY: u64 = 4;
/// How long after a node took a window its checkpoint of it may go out, in virtual ms: it is synced
/// first, and after a time on battery what the node owes goes out a few each tick.
const SENT_MS: u64 = 10_000;

struct View<'a> {
    first: u64,
    keep: u64,
    record: &'a Record,
}

impl View<'_> {
    fn compared(&self, node: usize, peer: usize, window: u64, t: u64) -> bool {
        self.record
            .given_spans(node, peer, window)
            .any(|(from, until)| from <= t && until > t)
    }

    fn audited(&self, node: usize, peer: usize, window: u64, t: u64) -> bool {
        let block = window.saturating_sub(self.first) / self.keep.max(1);
        self.record
            .answered
            .get(&(node, peer, block))
            .is_some_and(|at| *at <= t)
    }

    /// Whether the node said by `t` that `window` was never compared with `peer`, and it was so: the
    /// member was removed, or the window left memory longer ago than the digests of it are kept.
    fn never(&self, node: usize, peer: usize, window: u64, t: u64) -> bool {
        self.record.notices.iter().any(|(at, n, notice)| {
            let Notice::NeverCompared {
                peer: with,
                from,
                to,
                why,
            } = notice
            else {
                return false;
            };
            let removed = self.record.revoked.iter().any(|(m, _)| *m == peer);
            let kept = DIGEST_KEEP_BLOCKS * self.keep * WINDOW_MS;
            let old = *at > (window - self.first) * WINDOW_MS + kept;
            *at <= t
                && *n == node
                && *with == peer
                && (*from..=*to).contains(&window)
                && match why {
                    Never::Removed => removed,
                    Never::Old => old,
                }
        })
    }

    /// Whether the checkpoint of `window` that stood for `node` at `t`, and one that `peer` had given
    /// it by then, were made of the same reports, of every member the window needs.
    fn same(&self, node: usize, peer: usize, window: u64, needed: u64, t: u64) -> bool {
        let key = |n| (n, LaneKind::Compare, window);
        let inputs = |b: &CheckpointBody| (b.window, b.size, b.root, b.inputs);
        let none = Vec::new();
        let mine = self.record.published.get(&key(node)).unwrap_or(&none);
        let none = Vec::new();
        let theirs = self.record.received.get(&key(peer)).unwrap_or(&none);
        let index = window - self.first;
        let stood = mine.iter().enumerate().filter(|(i, own)| {
            own.time <= t + SENT_MS && mine.get(i + 1).is_none_or(|next| next.time > t)
        });
        stood.into_iter().any(|(_, own)| {
            let cell = own.cover.get(index).unwrap_or_default();
            needed & !cell.present & !cell.void == 0
                && theirs.iter().any(|(to, body, cover, at)| {
                    *to == node
                        && *at <= t
                        && *cover == own.cover
                        && inputs(body) == inputs(&own.body)
                })
        })
    }

    /// The members other than `node` that `window` needs.
    fn needed(&self, members: usize, node: usize, window: u64) -> Vec<usize> {
        (0..members)
            .filter(|p| *p != node)
            .filter(|p| {
                !self
                    .record
                    .revoked
                    .iter()
                    .any(|(member, from)| member == p && window >= *from)
            })
            .collect()
    }
}

/// Whether the node may not have decided yet, at the end of the run, about a window that left its
/// memory at `left`: it was on battery or without its log, when it drops nothing.
fn undecided(plan: &Plan, record: &Record, node: usize, left: u64, end: u64) -> bool {
    let by = left + DECIDED_MS;
    by > end
        || plan
            .battery_spans()
            .iter()
            .any(|(n, from, to)| *n == node && *from < by && to.saturating_add(DECIDED_MS) > end)
        || record.notices.iter().any(|(t, n, notice)| {
            *n == node && *t < by && *notice == Notice::Standalone { why: Alone::Log }
        })
}

/// (u): see the head of this file.
pub(super) fn check_u(
    (first, keep): (u64, u64),
    plan: &Plan,
    healthy: &[usize],
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let view = View {
        first,
        keep,
        record,
    };
    for node in healthy {
        if !record.up.get(*node).copied().unwrap_or(false) {
            continue;
        }
        check_left(&view, plan, *node, out, stats);
        check_owed_said(plan, *node, record, out);
        check_caught_up(&view, plan, *node, out);
    }
}

fn fail(out: &mut Vec<Failure>, text: String) {
    out.push(Failure { check: 'u', text });
}

/// Every window that left memory was compared, or audited, or is owed.
fn check_left(
    view: &View<'_>,
    plan: &Plan,
    node: usize,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let record = view.record;
    let end = plan.end_ms().0;
    let mut told = 0u64;
    let next = record.next.get(node).copied().unwrap_or(view.first);
    for window in view.first..next.saturating_sub(view.keep) {
        let left = record.adopts_last.get(&(node, window + view.keep));
        let Some(left) = left
            .copied()
            .filter(|t| !undecided(plan, record, node, *t, end))
        else {
            continue;
        };
        for peer in view.needed(plan.members, node, window) {
            let owed = record
                .owed
                .get(node)
                .and_then(|owed| owed.get(&peer))
                .is_some_and(|from| *from <= window);
            if view.compared(node, peer, window, end) {
                stats.standing[0] += 1;
            } else if view.audited(node, peer, window, end) {
                stats.standing[1] += 1;
            } else if owed {
                stats.standing[2] += 1;
            } else if view.never(node, peer, window, end) {
                stats.standing[3] += 1;
            } else if told >> peer & 1 == 0 {
                told |= 1 << peer;
                fail(out, format!("window {window} left the memory of healthy n{node} at {left} ms; n{peer} never gave it its checkpoint of it nor answered an audit of it, and n{node} owes none from there at the end of the run"));
            }
        }
    }
}

/// What a node owes at the end it has said, and nothing since that the comparison is whole.
fn check_owed_said(plan: &Plan, node: usize, record: &Record, out: &mut Vec<Failure>) {
    let end = plan.end_ms().0;
    let held = plan
        .late_spans()
        .iter()
        .any(|(n, _, to)| *n == node && to.saturating_add(DECIDED_MS) > end);
    let Some(owed) = record.owed.get(node).filter(|o| !o.is_empty() && !held) else {
        return;
    };
    let last = record
        .notices
        .iter()
        .rev()
        .filter(|(_, n, _)| *n == node)
        .map(|(_, _, notice)| notice)
        .find(|notice| {
            matches!(
                notice,
                Notice::Owed { .. }
                    | Notice::CaughtUp
                    | Notice::CatchingUp { .. }
                    | Notice::Standalone { .. }
                    | Notice::Stopped { .. }
            )
        });
    let said = match last {
        Some(Notice::Owed { audits, .. }) => owed
            .iter()
            .all(|(peer, from)| audits.iter().any(|a| a.peer == *peer && a.from <= *from)),
        Some(Notice::CaughtUp) | None => false,
        Some(_) => true,
    };
    if !said {
        fail(out, format!("healthy n{node} owes audits at the end of the run ({owed:?}) and the last it said of the comparison is {last:?}"));
    }
}

/// A node that says it caught up has heard every member and compared every window but the newest.
fn check_caught_up(view: &View<'_>, plan: &Plan, node: usize, out: &mut Vec<Failure>) {
    let record = view.record;
    let silent_s = SILENT_TICKS * TICK_MS / 1_000 + 2;
    for (t, _, _) in record
        .notices
        .iter()
        .filter(|(_, n, notice)| *n == node && *notice == Notice::CaughtUp)
    {
        // One adopted in the same millisecond may be adopted after the node said so.
        let adopted = record
            .adopts_last
            .range((node, view.first)..=(node, u64::MAX))
            .take_while(|(_, at)| *at < t)
            .count() as u64;
        let next = view.first + adopted;
        let second = t / 1_000;
        for peer in view.needed(plan.members, node, next) {
            let heard = (second.saturating_sub(silent_s)..=second)
                .any(|s| record.heard.contains(&(node, peer, s)));
            if !heard {
                fail(out, format!("healthy n{node} said it caught up at {t} ms and had heard nothing of n{peer} for {silent_s} s"));
            }
        }
        for window in view.first..next.saturating_sub(ON_THEIR_WAY) {
            let needed = view.needed(plan.members, node, window);
            let mask = needed.iter().fold(1u64 << node, |mask, m| mask | 1 << m);
            // The node drops what left its memory every 16 ticks.
            let in_memory = window >= next.saturating_sub(view.keep);
            for peer in needed {
                let whole = if in_memory {
                    view.compared(node, peer, window, *t) && view.same(node, peer, window, mask, *t)
                } else {
                    view.compared(node, peer, window, *t)
                        || view.audited(node, peer, window, *t)
                        || view.never(node, peer, window, *t)
                };
                if whole {
                    continue;
                }
                let lacks = if in_memory {
                    format!("not compared with n{peer} on the same reports of every member")
                } else {
                    format!("neither compared with n{peer} nor covered by an audit with it, nor said never to be,")
                };
                fail(out, format!("healthy n{node} said it caught up at {t} ms, and window {window} was {lacks} by then"));
                return;
            }
        }
    }
}
