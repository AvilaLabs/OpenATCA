//! How long healthy nodes may take to settle on one record (shell), for checks (i), (m) and (n).
//!
//! After a disturbance they have [`heal_bound_ms`]. A difference in windows that left memory is settled
//! only while both nodes have their logs open. A read of the log that a disturbance left empty costs
//! the node a wait before the next (OA-NOD-023), and the nodes have [`settle_ms`] from the end of that wait
//! ([`waits_until`]), as they have from when a node could first take a value of such a window that a
//! liar kept back (`late_until`, `could_take`). Each check asks when the last of the times that bear
//! on it is over, in the run gone on with when that is past the end of the run.

use super::*;
use crate::machine::DEEP_MARGIN;
use crate::sim::after_faults::{disturbance_over, heal_bound_ms};

/// When the last wait is over that a read of its log, which a disturbance left empty, cost one of
/// `nodes`, of the reads made by `t`: the read's own time and a wait that doubles with each such read of
/// the node in a row. A disturbance left it empty when the node could not talk with another of `nodes` for
/// `TALK_MS` at any time of it. A read that brought nothing with the links up (the other's log was
/// shut, say) is the nodes' own doing, and gives them no time.
fn wait_over(plan: &Plan, record: &Record, nodes: &[usize], t: u64) -> Option<u64> {
    let time = DEEP_TICKS * TICK_MS;
    let cut_off = |n: usize, p: usize, read: u64| {
        let mut starts = (read..=read + time - TALK_MS).step_by(1_000);
        p != n && !starts.any(|at| can_talk(plan, n, p, at, at + TALK_MS))
    };
    let of = |n: &usize| {
        let mut wait = 0;
        let mut over = None;
        for read in reads_of(record, *n).take_while(|read| *read <= t) {
            if read_brought(record, *n, read) {
                wait = 0;
            } else if nodes.iter().any(|p| cut_off(*n, *p, read)) {
                wait = (2 * wait).max(DEEP_TICKS + DEEP_COOLDOWN);
                over = over.max(Some(read + time + wait * TICK_MS));
            }
        }
        over
    };
    nodes.iter().filter_map(of).max()
}

/// The time by which `nodes` hold one record after such a wait, when it is later than `t`: a wait that
/// was over by `from` bears on nothing asked at `t`.
pub(in crate::sim) fn waits_until(
    plan: &Plan,
    record: &Record,
    nodes: &[usize],
    replay: u64,
    (from, t): (u64, u64),
) -> Option<u64> {
    wait_over(plan, record, nodes, t)
        .filter(|over| *over > from)
        .map(|over| over + settle_ms(over, replay))
        .filter(|until| *until > t)
}

/// The time by which the healthy nodes hold one record through window `w`, which they do not at
/// `by`, when they had something older to settle first: a window before `w` that a disturbance fell on (or
/// that was given this time itself, `allowed`) was apart at `base`, where the bound of `w` begins, or is
/// at `by`; or a wait was not over when `w` was ready (`waits_until`). The older windows have the bound of
/// check (n) after the last disturbance that ended by then, or that of the wait if later, and, when
/// another disturbance falls before that time, the same bound after that one (the second value says
/// so); and `w` has its own bound, `lag`, after them. None when neither is so, or when that time is
/// not after `by`: then the bound of `w` itself stands.
pub(super) fn healing_until(
    plan: &Plan,
    record: &Record,
    healthy: &[usize],
    (first, w): (u64, u64),
    (base, by): (u64, u64),
    (lag, replay): (u64, u64),
    allowed: &BTreeSet<u64>,
) -> Option<(u64, bool)> {
    let older = (first..w).any(|v| {
        let ready = nominal_ready_ms(first, v);
        [base, by].iter().any(|t| apart_at(record, healthy, v, *t))
            && (allowed.contains(&v) || disturbed(plan, ready.saturating_sub(15_000), ready + lag))
    });
    let from = nominal_ready_ms(first, w).saturating_sub(15_000);
    let from = if older { 0 } else { from };
    let wait = waits_until(plan, record, healthy, replay, (from, by)).map(|over| over + lag);
    let spans: Vec<(u64, u64)> = plan.faults.iter().filter_map(disturbance_over).collect();
    let bound = |last: u64| last.saturating_add(heal_bound_ms(last, replay) + lag);
    let ended = spans.iter().map(|(_, to)| *to).filter(|to| *to <= by);
    let fault = ended.max().filter(|_| older).map(bound);
    let mut until = fault.max(wait).filter(|until| *until > by)?;
    let mut last = by;
    while let Some(next) = spans
        .iter()
        .filter(|(from, to)| *from < until && *to > last)
        .map(|(_, to)| *to)
        .max()
    {
        last = next;
        until = bound(last);
    }
    Some((until, last > by))
}

/// (i): once the faults stop, all healthy nodes hold the same members and the same checkpoint for
/// every window within the bound: the windows every node still holds in memory, the last `keep`
/// each adopted (an older window is not published again after a revision, and a checkpoint of a
/// later window covers it; a node that adopted one window more has dropped one more).
pub(super) fn check_i(
    first: u64,
    (keep, replay): (u64, u64),
    (plan, f): (&Plan, &Facts),
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    if f.healthy.len() < 2 {
        return;
    }
    let mut found: Vec<Failure> = Vec::new();
    // Of those, the claims of the same inputs with another state, which no window apart explains.
    let mut same_inputs: Vec<Failure> = Vec::new();
    // Each node's end is the window after the last it adopted; it holds the `keep` before that,
    // so a window is held by all of them from the newest of those starts.
    let ends: Vec<u64> = f
        .healthy
        .iter()
        .filter_map(|n| {
            record
                .adopts_last
                .keys()
                .filter(|(m, _)| m == n)
                .map(|(_, w)| *w + 1)
                .max()
        })
        .collect();
    let end = ends.iter().copied().min().unwrap_or(first);
    let from = ends
        .iter()
        .map(|e| e.saturating_sub(keep))
        .max()
        .unwrap_or(first)
        .max(first);
    for w in from..(first + REQUIRED_WINDOWS).min(end) {
        let pubs = final_pubs(record, LaneKind::Compare, w, &f.healthy);
        if let Some((n0, p0)) = pubs.first() {
            for (n, p) in &pubs {
                if p.cover != p0.cover {
                    fail(&mut found, 'i', format!("healthy n{n0} and n{n} hold different member sets for window {w} ({} and {} member-windows)", p0.cover.weight(), p.cover.weight()));
                } else if !same_claim(&p0.body, &p.body) {
                    let text = format!("healthy n{n0} and n{n} hold different comparison checkpoints for window {w}");
                    if same_inputs_as(&p0.body, &p.body) {
                        fail(&mut same_inputs, 'i', text.clone());
                    }
                    fail(&mut found, 'i', text);
                }
            }
        }
    }
    // While a wait is still to settle check (n) asks nothing, so a window that left memory counts here.
    let wait = waits_until(plan, record, &f.healthy, replay, (0, END_MS));
    let older = |w| apart_at(record, &f.healthy, w, END_MS);
    if found.is_empty() && (wait.is_none() || !(first..first + REQUIRED_WINDOWS).any(older)) {
        return;
    }
    // The nodes may still have the time of a wait or of a value that came late: they are asked then, in
    // the run gone on with.
    let until = late_until(first, (keep, replay), f, record, END_MS).max(wait);
    if let Some(until) = until.filter(|until| *until > END_MS && plan.end_ms().0 == END_MS) {
        stats.settle_later = until;
        out.extend(same_inputs);
    } else {
        out.extend(found);
    }
}

/// How long the healthy nodes may take to hold one record of windows that left memory from `t` on, in
/// virtual ms, for a node that replays `replay` windows a tick, when what they lack can first be had
/// at `t`: a value of such a window that a liar kept back first reaches one of them, or the wait after an
/// empty read is over. The windows are in the log only, so a node may first have to see out a session
/// that has just begun and the wait after it (`DEEP_TICKS` and `DEEP_COOLDOWN`), then waits for the
/// reports a value lists (`ABSENT_NS`), sees out a replay of all the windows there are that began
/// just before, and makes its own; and three ticks and 1 s for the clocks, as in `flood_lag_ms`.
pub fn settle_ms(t: u64, replay: u64) -> u64 {
    let windows = t / (WINDOW_NS as u64 / 1_000_000) + 1;
    (DEEP_TICKS + DEEP_COOLDOWN + 2 * windows.div_ceil(replay.max(1)) + 3) * TICK_MS
        + ABSENT_NS / 1_000_000
        + 1_000
}

/// The time by which the healthy nodes hold one record, when every window they hold apart at `t` had
/// a value of a liar come to one of them late, after it had left that node's memory, and the time a node
/// has for the last such value (`settle_ms`) is not over at `t`. A value comes when it is in a
/// form a node may take (`takeable_at`), as in check (m), and the time counts from when that node
/// could take it (`could_take`). None when they hold a window apart for
/// which that is not so. A window whose set changed in the last tick counts as apart: the checkpoint
/// of it is sent after a sync, for which a tick is more than enough.
fn late_until(
    first: u64,
    (keep, replay): (u64, u64),
    f: &Facts,
    record: &Record,
    t: u64,
) -> Option<u64> {
    let healthy = &f.healthy;
    let mut until = None;
    let sent = t.saturating_sub(TICK_MS);
    let apart = |w: &u64| [sent, t].iter().any(|t| apart_at(record, healthy, *w, *t));
    for w in (first..first + REQUIRED_WINDOWS).filter(apart) {
        // The first time each value of a liar for the window reached a healthy node in a form it may
        // take, and the node.
        let mut firsts: BTreeMap<(usize, [u8; 32], u32), (u64, usize)> = BTreeMap::new();
        let left = |(at, node): &(u64, usize)| {
            let gone = record.adopts.get(&(*node, w + keep));
            gone.is_some_and(|gone| gone <= at)
        };
        for (key, at) in &record.arrivals {
            let (member, window, inputs, count, node) = key;
            if *window != w || !f.liars.contains(member) || !healthy.contains(node) {
                continue;
            }
            if let Some(at) = takeable_at(record, key, *at) {
                let seen = firsts
                    .entry((*member, *inputs, *count))
                    .or_insert((at, *node));
                *seen = (*seen).min((at, *node));
            }
        }
        let late = firsts
            .into_iter()
            .filter(|(_, first)| left(first))
            .map(|((member, ..), (at, node))| could_take(record, keep, (node, member, w), at))
            .filter(|from| *from <= t)
            .map(|from| from + settle_ms(from, replay))
            .max()
            .filter(|bound| *bound >= t)?;
        until = until.max(Some(late));
    }
    until
}

/// When a node could take a value of `member` for window `w` that first came to it at `at`, after the
/// window had left its memory. A summary of a window that left memory less than `DEEP_MARGIN`
/// windows before is neither kept nor read for (OA-NOD-023: two nodes may differ by that much in
/// what they hold), so the node can take the value only when it is given again: when it first
/// holds a summary of the member for the window after `at`. For an older window the log is read
/// when the value comes, and so is it for one never held after: the time counts from `at`.
fn could_take(record: &Record, keep: u64, (node, member, w): (usize, usize, u64), at: u64) -> u64 {
    let came = |window: u64| record.adopts.get(&(node, window)).is_some_and(|t| *t <= at);
    let kept = record.kept.get(&(node, member, w)).copied();
    match kept.filter(|kept| *kept > at) {
        Some(kept) if !came(w + keep + DEEP_MARGIN) => kept,
        _ => at,
    }
}

/// (i) at `until`, the time a wait or a value that came late gives the nodes, in the run gone on with:
/// every window the check asks about is the same at all of them by then, or by the time of a wait
/// or a value that came later still. Whether it could be asked, and what it fails, with which of the
/// two gave the time that ran out.
pub fn check_i_later<S: Scenario>(
    scenario: &S,
    longer: &Plan,
    record: &Record,
    mut until: u64,
) -> (bool, Option<Failure>) {
    let first = scenario.first_window();
    let f = facts(longer, record);
    let rates = (
        longer.keep_windows(scenario.keep_windows()),
        <S::E as Engine>::REPLAY_WINDOWS_PER_TICK,
    );
    let later = |t: u64| {
        let waits = waits_until(longer, record, &f.healthy, rates.1, (0, t));
        let waits = waits.map(|until| (until, "a wait after an empty read of the log"));
        let value = late_until(first, rates, &f, record, t);
        let value = value.map(|until| (until, "a value of an old window that came late"));
        value.max(waits)
    };
    let mut rule = later(END_MS).map_or("the run", |(_, rule)| rule);
    while let Some((next, its)) = later(until).filter(|(next, _)| *next > until) {
        (until, rule) = (next, its);
    }
    if until > longer.end_ms().0 {
        return (false, None);
    }
    let apart = (first..first + REQUIRED_WINDOWS).find(|w| apart_at(record, &f.healthy, *w, until));
    if apart.is_none() && !agreed_by(record, &f.healthy, first, until) {
        let text = format!("healthy nodes published no checkpoint that is the same at all of them by {until} ms, the bound of {rule} (sim/check/settle.rs)");
        return (true, Some(Failure { check: 'i', text }));
    }
    let failure = apart.map(|w| Failure {
        check: 'i',
        text: format!("healthy nodes hold different members or reports of window {w} at {until} ms, the bound of {rule} (sim/check/settle.rs)"),
    });
    (true, failure)
}
