//! Check (o): a replay does not hold the first lane up (shell).

use super::*;
use crate::machine::{budget_episode_ticks, REQUEST_LEAVES, SUMMARY_AHEAD_WINDOWS};

/// How long past the time it would have without a replay a healthy node may take to adopt a
/// window while one of its replays goes on in the second lane, in virtual ms: three ticks (ask
/// for the reports, receive them, adopt) and 1 s for the clocks' skew. The replay is no part of
/// it: the first lane does not wait for it.
pub const PROMPT_MS: u64 = 4_000;

/// The spans in which a node had a replay going on in its second lane, as (from, to): from the
/// first slice to the exchange (the revision it ends in), or to the restart that dropped it. A
/// revision of no more windows than the replay rate is made at once in the first lane, in one
/// tick, and says its replay and its revision at the same time: that is no span.
pub(super) fn replay_spans(record: &Record, node: usize) -> Vec<(u64, u64)> {
    let mut spans = Vec::new();
    let mut open: Option<u64> = None;
    let mut restarts = record
        .restarts
        .iter()
        .filter(|(n, _)| *n == node)
        .map(|(_, at)| *at)
        .peekable();
    for (time, n, notice) in &record.notices {
        if *n != node {
            continue;
        }
        while let Some(at) = restarts.next_if(|at| *at <= *time) {
            if let Some(from) = open.take() {
                spans.push((from, at));
            }
        }
        match notice {
            Notice::Replay { .. } => {
                open.get_or_insert(*time);
            }
            Notice::Revised { .. } => {
                if let Some(from) = open.take().filter(|from| from < time) {
                    spans.push((from, *time));
                }
            }
            _ => {}
        }
    }
    if let Some(from) = open {
        spans.push((from, u64::MAX));
    }
    spans
}

/// The time `node` should adopt `window` by when it is not held up: when it holds a summary of
/// every other member (the first of each to reach it, as the world recorded), or, when a member
/// has none for it, `ABSENT_NS` after the window is ready; and not before it is ready. A member
/// whose summary is in and whose reports are not is waited for as long as one whose summary is
/// not (`Machine::adopt`): a member the plan has list reports it does not serve, from before the
/// window is ready, is waited for until `ABSENT_NS` or a proof that it is void for the window. A
/// member that has run out of its byte budget at the node (`out_of_budget`) has its summaries
/// refused until the bucket fills again, so its summary is in when the node first holds it and not
/// when it first arrives. A member that lists reports the node lacks (`Record::lacked`) is waited
/// for until they are in: the node asks for the reports of the window it adopts next, so from the
/// adoption of the one before, [`REQUEST_LEAVES`] of them a tick. Each full ask counts a tick here;
/// the last one, for the rest, is the ask `PROMPT_MS` has room for. None of these is waited for
/// longer than `ABSENT_NS`, as a member that says nothing.
///
/// A node that is behind takes a window in hand when it comes to it, and not when the window is
/// ready. It freezes its own summary of the `keep` windows from the one it adopts next, and the
/// wait for a member counts from there (`Machine::freeze`): so from the adoption of the window
/// `keep` before, when that is after the window is ready. And it keeps a summary of a peer only
/// for a window up to `SUMMARY_AHEAD_WINDOWS` past the one it is on (OA-NOD-028): one that came
/// before is asked for again when the node comes to the window, and is in when the node first
/// holds it, as that of a member out of its budget is.
fn expected_adoption_ms(
    plan: &Plan,
    record: &Record,
    (members, keep): (usize, u64),
    node: usize,
    window: u64,
    ready: u64,
) -> u64 {
    let adopted = |back: u64| {
        window
            .checked_sub(back)
            .and_then(|w| record.adopts.get(&(node, w)))
    };
    let in_hand = adopted(keep).map_or(ready, |came| ready.max(*came));
    let absent = in_hand + ABSENT_NS / 1_000_000;
    let ahead = |at: u64| adopted(SUMMARY_AHEAD_WINDOWS + 1).is_some_and(|came| *came > at);
    let partial = plan.faults.iter().any(|fault| {
        matches!(fault, Fault::PartialReports { node: m, from, to }
            if *m != node && *from <= ready && *to >= ready.saturating_sub(5_000))
    });
    if partial {
        return absent;
    }
    let mut latest = ready;
    for m in (0..members).filter(|m| *m != node) {
        let low = (m, window, [0u8; 32], 0u32, 0usize);
        let high = (m, window, [0xffu8; 32], u32::MAX, usize::MAX);
        let first = record
            .arrivals
            .range(low..=high)
            .filter(|((_, _, _, _, receiver), _)| *receiver == node)
            .map(|(_, time)| *time)
            .min();
        let first = match first {
            Some(at) if ahead(at) || out_of_budget(record, keep, node, m, at.min(absent)) => {
                record.kept.get(&(node, m, window)).copied()
            }
            _ => first,
        };
        match first {
            Some(time) => latest = latest.max(time),
            None => return absent,
        }
        let lacked = record.lacked.get(&(node, m, window));
        let before = window
            .checked_sub(1)
            .and_then(|w| record.adopts.get(&(node, w)));
        if let (Some(lacked), Some(before)) = (lacked, before) {
            let asks = (lacked / REQUEST_LEAVES) as u64;
            latest = latest.max(before + asks * TICK_MS);
        }
    }
    latest.min(absent)
}

/// Whether `member` was out of its byte budget at `node` at `t`: in the episode of a
/// `Notice::Budget` as the node counts it, which is said once and lasts while something of the
/// member is refused within the time a bucket takes to fill (`budget_episode_ticks`) of the last
/// refusal.
fn out_of_budget(record: &Record, keep: u64, node: usize, member: usize, t: u64) -> bool {
    let episode = budget_episode_ticks(keep) * TICK_MS;
    let low = (member, 0, [0u8; 32], 0u32, 0usize);
    let high = (member, u64::MAX, [0xffu8; 32], u32::MAX, usize::MAX);
    let mut refused: Vec<u64> = record
        .arrivals
        .range(low..=high)
        .filter(|((_, window, _, _, receiver), at)| {
            *receiver == node
                && record
                    .kept
                    .get(&(node, member, *window))
                    .is_none_or(|kept| kept > at)
        })
        .map(|(_, at)| *at)
        .collect();
    refused.sort_unstable();
    record
        .notices
        .iter()
        .filter(|(said, n, notice)| {
            *n == node && *said <= t && *notice == Notice::Budget { member }
        })
        .any(|(said, _, _)| {
            let last = refused
                .iter()
                .filter(|at| **at >= *said && **at <= t)
                .try_fold(*said, |last, at| {
                    if at - last <= episode {
                        Ok(*at)
                    } else {
                        Err(last)
                    }
                })
                .unwrap_or_else(|last| last);
            t - last <= episode
        })
}

/// (o): while a replay goes on in the second lane, a healthy node adopts each window within
/// `PROMPT_MS` of when it would have without one (`expected_adoption_ms`), or of the adoption of
/// the window before it when that is later. A window in a
/// disturbance is left out, as in (m), and so is one at a node that is down or has a slow disk or
/// feed.
pub(super) fn check_o(
    (first, keep): (u64, u64),
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    for h in &f.healthy {
        let spans = replay_spans(record, *h);
        if spans.is_empty() {
            continue;
        }
        // When the window before this one was adopted. The comparison lane adopts in order, so no
        // window behind it can be adopted sooner; how long that one may take is asked of it, here
        // or, of one skipped or held back, by check (s).
        let mut ahead = 0;
        for w in first..first + required_windows(plan) {
            let ready = nominal_ready_ms(first, w);
            let expected = expected_adoption_ms(plan, record, (f.members, keep), *h, w, ready);
            let by = expected + PROMPT_MS;
            let start = expected.max(ahead);
            ahead = ahead.max(record.adopts.get(&(*h, w)).copied().unwrap_or(0));
            if !spans.iter().any(|(from, to)| *from < by && *to > ready)
                || disturbed(plan, ready.saturating_sub(5_000), by)
            {
                continue;
            }
            match record.adopts.get(&(*h, w)) {
                None => fail(out, 'o', format!("n{h} did not adopt window {w} (ready by {ready} ms) while a replay of its went on")),
                Some(t) => {
                    stats.replay_adopt_lag_ms = stats.replay_adopt_lag_ms.max(t.saturating_sub(expected));
                    if *t > start + PROMPT_MS {
                        fail(out, 'o', format!("n{h} adopted window {w} at {t} ms, {} ms after the {start} ms it had every summary or had waited for them and what was ahead of it, while a replay of its went on; the bound is {PROMPT_MS} ms", t - start));
                    }
                }
            }
        }
    }
}
