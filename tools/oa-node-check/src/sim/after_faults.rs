//! The checks of what a run comes back to once a fault is over, listed in `check.rs`: (n) the records
//! of the healthy nodes, (s) a node that was on battery or had late frames, (t) its own summaries.

use super::check::{
    adopted_in, audit_bound_ms, can_talk, fail, nominal_ready_ms, required_windows, waits_until,
    Adopted, Facts, Failure, Stats, ADOPT_BOUND_MS,
};
use super::compared::check_u;
use super::plan::{Fault, Plan, WHOLE_RUN};
use super::world::{Record, Scenario};
use crate::machine::store::{frames, Reader};
use crate::machine::{
    head_cost, Engine, LaneKind, Notice, ANSWER_BURST_BYTES, ANSWER_REFILL_BYTES,
    SEARCH_STEP_TICKS, SEARCH_WAIT_TICKS, TAG_BATCH, TAG_SUMMARY, TICK_MS,
};
use oa_record::{Hash, WINDOW_NS};
use std::collections::{BTreeMap, BTreeSet};

/// (s), (t) and (u): the power faults, and what was compared with whom.
pub(super) fn check_power<S: Scenario>(
    scenario: &S,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let first = scenario.first_window();
    let replay = <S::E as Engine>::REPLAY_WINDOWS_PER_TICK;
    let keep = plan.keep_windows(scenario.keep_windows());
    check_s(first, replay, plan, f, record, out, stats);
    check_s_late(first, replay, plan, f, record, out);
    check_s_rate(replay, record, out);
    check_s_audited((first, keep, replay), plan, f, record, out, stats);
    check_t::<S>(plan, f, record, out);
    check_u((first, keep), plan, &f.healthy, record, out, stats);
}

/// The end of what keeps `node` from its catch-up: battery, late frames, or the node being down, if
/// it goes on at `to` or begins before the bound counted from there is over, and then of what
/// begins before the bound counted from that end. `None` if it lasts to the end of the run.
fn held_until(plan: &Plan, replay: u64, node: usize, to: u64) -> Option<u64> {
    let holds: Vec<(u64, u64)> = plan
        .faults
        .iter()
        .filter_map(|f| match *f {
            Fault::Power { node: n, from, to } | Fault::Late { node: n, from, to } if n == node => {
                Some((from, to))
            }
            Fault::Crash {
                node: n,
                at,
                down_ms,
                ..
            } if n == node => Some((at, at + down_ms)),
            _ => None,
        })
        .collect();
    let mut end = to;
    while end != WHOLE_RUN {
        let bound = end + heal_bound_ms(end, replay);
        let next = holds
            .iter()
            .filter(|(from, to)| *from < bound && *to > end)
            .map(|(_, to)| *to)
            .max();
        let Some(next) = next else {
            return Some(end);
        };
        end = next;
    }
    None
}

/// (s): a node the plan has on battery sends nothing and adopts no window in the span; when
/// mains is back every window it did not adopt before is adopted within the bound of `heal_bound_ms`
/// of `to`, or of the end of what held the node again before that (`held_until`), and its checkpoint
/// is published within it, the first publications in the order of the windows.
fn check_s(
    first: u64,
    replay: u64,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    for (node, from, to) in plan.battery_spans() {
        for (t, n) in &record.battery_sends {
            if *n == node && *t >= from && *t < to {
                fail(
                    out,
                    's',
                    format!("n{node} sent a message at {t} ms while on battery ({from}..{to} ms)"),
                );
            }
        }
        for ((n, w), t) in &record.adopts {
            if *n == node && *t > from && *t < to {
                fail(
                    out,
                    's',
                    format!("n{node} adopted window {w} at {t} ms, on battery ({from}..{to} ms), when its comparison lane takes no step"),
                );
            }
        }
        let Some(end) = held_until(plan, replay, node, to) else {
            continue;
        };
        let bound = end + heal_bound_ms(end, replay);
        let mut firsts: Vec<(u64, u64)> = Vec::new();
        for w in first..first + required_windows(plan) {
            // The windows it skipped are those that were ready, by every node's clock, before
            // mains came back and that it had not adopted by then.
            if nominal_ready_ms(first, w) >= to {
                continue;
            }
            // One it never adopts fails here whatever the number of healthy nodes, which checks
            // (g) and (h) need two of.
            let Some(adopted) = record.adopts.get(&(node, w)).copied() else {
                if f.healthy.contains(&node) {
                    fail(
                        out,
                        's',
                        format!("n{node} never adopted window {w}, skipped on battery; mains returned at {to} ms"),
                    );
                }
                continue;
            };
            if adopted < to {
                continue;
            }
            stats.skipped_windows += 1;
            if adopted > bound {
                fail(
                    out,
                    's',
                    format!("n{node} adopted window {w}, skipped on battery, at {adopted} ms; mains returned at {to} ms and the bound is {bound} ms"),
                );
            }
            let published = record
                .published
                .get(&(node, LaneKind::Compare, w))
                .and_then(|pubs| pubs.iter().map(|p| p.time).min());
            match published {
                // One with a fault of its processor makes another checkpoint from its log after a
                // restart than the one it marked, and publishes neither.
                None if !f.healthy.contains(&node) => {}
                None => fail(
                    out,
                    's',
                    format!("n{node} published no checkpoint of window {w}, skipped on battery"),
                ),
                Some(time) => {
                    stats.catch_up_ms = stats.catch_up_ms.max(time.saturating_sub(to));
                    if time > bound {
                        fail(
                            out,
                            's',
                            format!("n{node} published window {w}, skipped on battery, at {time} ms; the bound is {bound} ms"),
                        );
                    }
                    firsts.push((w, time));
                }
            }
        }
        for pair in firsts.windows(2) {
            if let [(a, ta), (b, tb)] = pair {
                if tb < ta {
                    fail(
                        out,
                        's',
                        format!("n{node} published window {b} at {tb} ms before window {a} at {ta} ms, windows it skipped on battery"),
                    );
                }
            }
        }
    }
}

/// (s), of late frames: every window ready before they ended is adopted within the bound of
/// `heal_bound_ms` of their end, and its checkpoint published within it.
fn check_s_late(
    first: u64,
    replay: u64,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
) {
    for (node, _, to) in plan.late_spans() {
        let end = held_until(plan, replay, node, to);
        let Some(end) = end.filter(|_| f.healthy.contains(&node)) else {
            continue;
        };
        let bound = end + heal_bound_ms(end, replay);
        for w in first..first + required_windows(plan) {
            if nominal_ready_ms(first, w) >= to {
                continue;
            }
            match record.adopts.get(&(node, w)) {
                None => fail(out, 's', format!("n{node} never adopted window {w}, held back by late frames that ended at {to} ms")),
                Some(t) if *t > bound => fail(out, 's', format!("n{node} adopted window {w}, held back by late frames, at {t} ms; they ended at {to} ms and the bound is {bound} ms")),
                Some(_) => {}
            }
            let published = record
                .published
                .get(&(node, LaneKind::Compare, w))
                .and_then(|pubs| pubs.iter().map(|p| p.time).min());
            if published.is_none_or(|time| time > bound) {
                fail(out, 's', format!("n{node} did not publish window {w}, held back by late frames, by {bound} ms: {published:?}"));
            }
        }
    }
}

/// (s), of the rate: for one event no node adopts more windows than the replay rate, the newest
/// among them, whatever made it late and whatever it says of itself; and none that has been on
/// battery or had late frames does so from one tick to the next.
fn check_s_rate(replay: u64, record: &Record, out: &mut Vec<Failure>) {
    for (node, (windows, t)) in record.adopted_at_once.iter().enumerate() {
        if *windows > replay {
            fail(out, 's', format!("n{node} adopted {windows} windows at once at {t} ms; the replay rate is {replay} a tick"));
        }
    }
    for (node, (windows, t)) in record.adopted_in_tick.iter().enumerate() {
        if *windows > replay {
            fail(out, 's', format!("n{node} adopted {windows} windows from one tick to the next, the last at {t} ms; the replay rate is {replay} a tick"));
        }
    }
}

/// The bytes of the heads of the claims in the log of `peer`, for each block through `last`, in
/// order: what it answers an audit with (OA-NOD-044), read from its log here.
fn heads_costs(first: u64, keep: u64, last: u64, record: &Record, peer: usize) -> Vec<u64> {
    let mut costs: BTreeMap<u64, u64> = BTreeMap::new();
    let log = record.disks.get(peer).map_or(&[][..], |(log, _)| log);
    for (window, bytes) in frames(log).0.into_iter().filter_map(head_cost) {
        let block = window.saturating_sub(first) / keep.max(1);
        if block <= last {
            *costs.entry(block).or_insert(0) += bytes;
        }
    }
    costs.into_values().collect()
}

/// How long the answers of a peer to an audit wait for its bucket of answered bytes, in virtual
/// ms, for blocks whose heads take `costs` bytes, in order (OA-NOD-044): nothing while a full
/// bucket (`ANSWER_BURST_BYTES`) pays for them all. What it does not pay for is earned at
/// `ANSWER_REFILL_BYTES` a tick, and the node asks again after waits that double, so after at most
/// two times that; and each block that waits costs the first of those waits, the ask that ran out
/// before it and the three ticks an audit settles in. A block that costs more than a full bucket is
/// never answered, and nothing is allowed for that.
pub fn answers_wait_ms(costs: &[u64]) -> u64 {
    let burst = ANSWER_BURST_BYTES as u64;
    let (mut total, mut waits) = (0u64, 0u64);
    for cost in costs {
        total += cost;
        waits += u64::from(total > burst);
    }
    let earned = total
        .saturating_sub(burst)
        .div_ceil(ANSWER_REFILL_BYTES as u64);
    (2 * earned + waits * (SEARCH_WAIT_TICKS + SEARCH_STEP_TICKS + 3)) * TICK_MS
}

/// (s), of the audit: for every window a node skipped on battery each healthy peer gave it its
/// checkpoint, or an audit with the peer covered it that ended after the window was adopted,
/// however often power was lost and the node restarted meanwhile. It is due once the last disturbance of the run is over, the node
/// has caught up (`heal_bound_ms`), the block of the window has left memory (at most two blocks of
/// `keep` windows after it) and the audits are made (`audit_bound_ms`, and `answers_wait_ms` for
/// what the peer's bucket does not pay for at once). A run too short for that asks nothing, nor
/// does a peer the node cannot reach in that time.
fn check_s_audited(
    (first, keep, replay): (u64, u64, u64),
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let window_ms = WINDOW_NS as u64 / 1_000_000;
    let over = plan
        .faults
        .iter()
        .filter_map(disturbance_over)
        .map(|(_, to)| to)
        .chain(record.restarts.iter().map(|(_, at)| *at))
        .max()
        .unwrap_or(0);
    for (node, from, to) in plan.battery_spans() {
        if to == WHOLE_RUN || !f.healthy.contains(&node) {
            continue;
        }
        let gap = over.saturating_sub(from) / window_ms + 1;
        let healed = over + heal_bound_ms(over, replay) + keep * window_ms;
        let last = to / window_ms / keep.max(1);
        for peer in f.healthy.iter().filter(|p| **p != node) {
            let costs = heads_costs(first, keep, last, record, *peer);
            let due = healed + audit_bound_ms(keep, gap) + answers_wait_ms(&costs);
            if due > plan.end_ms().1 || !can_talk(plan, node, *peer, over, due) {
                continue;
            }
            for w in first..first + required_windows(plan) {
                let adopted = record.adopts.get(&(node, w)).copied().unwrap_or(u64::MAX);
                if nominal_ready_ms(first, w) >= to || adopted < to || adopted > due {
                    continue;
                }
                stats.skipped_audited += 1;
                let block = (w - first) / keep.max(1);
                let covered = record.notices.iter().any(|(t, n, notice)| {
                    *n == node
                        && *t > adopted
                        && *t <= due
                        && matches!(notice, Notice::Audit { peer: with, first, end, .. }
                            if with == peer && (*first..*end).contains(&block))
                });
                let given = record.given_spans(node, *peer, w).any(|(at, _)| at <= due);
                if !covered && !given {
                    fail(
                        out,
                        's',
                        format!("n{node} was given no checkpoint and made no audit with n{peer} by {due} ms of window {w}, skipped on battery ({from}..{to} ms)"),
                    );
                }
            }
        }
    }
}

/// A report measured more than this after the cutoff it came with is not taken by a lane: 5 s
/// (docs/requirements, OA-NOD-056), stated here again so that the check does not ask the code it
/// checks.
const AHEAD_MS: i64 = 5_000;

/// (t): a node never signs a summary of a window that lacks a report its log held of the window
/// when it signed it, nor one that lists a report its log did not hold or that came too far ahead
/// of its cutoff to be taken. What the log holds is read from its batches here, and which of it
/// counts is worked out here.
fn check_t<S: Scenario>(plan: &Plan, f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    if plan.battery_spans().is_empty() && plan.late_spans().is_empty() {
        return;
    }
    for h in &f.healthy {
        if f.flipped.contains(h) {
            continue;
        }
        let Some((log, _)) = record.disks.get(*h) else {
            continue;
        };
        let mut logged: BTreeMap<u64, BTreeSet<Hash>> = BTreeMap::new();
        for payload in frames(log).0 {
            let mut r = Reader::new(payload);
            match r.u8() {
                Some(TAG_BATCH) => {
                    let bytes = payload.get(1..).unwrap_or(&[]);
                    let Some((receipt_ns, reports)) =
                        <S::E as Engine>::decode_input(bytes).and_then(|input| S::logged(&input))
                    else {
                        continue;
                    };
                    for (source_ns, leaf) in reports {
                        if source_ns - receipt_ns > AHEAD_MS * 1_000_000 {
                            continue;
                        }
                        let window = u64::try_from(source_ns / WINDOW_NS).unwrap_or(0);
                        logged.entry(window).or_default().insert(leaf);
                    }
                }
                Some(TAG_SUMMARY) => {
                    let (Some(window), Some(count)) = (r.u64(), r.u32()) else {
                        continue;
                    };
                    let leaves: BTreeSet<Hash> = (0..count).filter_map(|_| r.hash()).collect();
                    let want = logged.get(&window).map_or(0, BTreeSet::len);
                    let held = logged
                        .get(&window)
                        .map_or(0, |all| all.intersection(&leaves).count());
                    if held < want.min(<S::E as Engine>::MAX_ITEMS) {
                        fail(out, 't', format!("n{h} signed a summary of window {window} with {held} of the {want} reports its log held of it"));
                        return;
                    }
                    if held < leaves.len() {
                        fail(out, 't', format!("n{h} signed a summary of window {window} that lists {} reports its log did not hold of it or had too far ahead of their cutoff", leaves.len() - held));
                        return;
                    }
                }
                _ => {}
            }
        }
    }
}

/// The live checkpoints a node made, from its marks file: window to the record size or weight
/// and the hash of the body. A mark is written when a checkpoint is derived, whether or not it
/// was sent.
pub fn live_marks(record: &Record, node: usize) -> BTreeMap<u64, (u64, [u8; 32])> {
    let mut out = BTreeMap::new();
    let Some((_, marks)) = record.disks.get(node) else {
        return out;
    };
    for payload in frames(marks).0 {
        let mut r = Reader::new(payload);
        let read = (|| {
            let lane = LaneKind::from_tag(r.u8()?)?;
            Some((lane, r.u64()?, r.u64()?, r.hash()?))
        })();
        if let Some((LaneKind::Live, window, rank, hash)) = read {
            out.insert(window, (rank, hash));
        }
    }
    out
}

/// The windows in which the live lane of `node` made another checkpoint in `with` than in
/// `without`, two runs of one feed (one with a power fault, one without): the live lane takes the
/// node's own feed alone, so a power fault changes none of it. Windows only one run made are
/// counted but for the last, which the end of a run may leave unsynced in one and not the other.
pub fn live_lane_differences(with: &Record, without: &Record, node: usize) -> Vec<u64> {
    let (a, b) = (live_marks(with, node), live_marks(without, node));
    let last = a
        .keys()
        .next_back()
        .copied()
        .min(b.keys().next_back().copied())
        .unwrap_or(0);
    let mut windows: BTreeSet<u64> = a.keys().chain(b.keys()).copied().collect();
    windows.retain(|w| *w < last && a.get(w) != b.get(w));
    windows.into_iter().collect()
}

/// The time a fault disturbs the network, a node or the disk, if it does, from and to.
pub(super) fn disturbance(fault: &Fault) -> Option<(u64, u64)> {
    match *fault {
        Fault::Loss { from, to, .. }
        | Fault::Delay { from, to, .. }
        | Fault::Dup { from, to, .. }
        | Fault::Reorder { from, to, .. }
        | Fault::FeedLoss { from, to, .. }
        | Fault::FeedDup { from, to, .. }
        | Fault::FeedDelay { from, to, .. }
        | Fault::FeedReorder { from, to, .. }
        | Fault::Partition { from, to, .. }
        | Fault::SlowDisk { from, to, .. }
        | Fault::Equivocate { from, to, .. } => Some((from, to)),
        Fault::Crash { at, down_ms, .. } => Some((at, at + down_ms + ADOPT_BOUND_MS)),
        Fault::MemoryFlip { at, .. } => Some((at, at + ADOPT_BOUND_MS)),
        Fault::Power { from, to, .. } | Fault::Late { from, to, .. } => Some((from, to)),
        _ => None,
    }
}

/// The same, of a fault that ends: a node on battery to the end of the run is gone from the
/// others, as a dead one is.
pub(super) fn disturbance_over(fault: &Fault) -> Option<(u64, u64)> {
    disturbance(fault).filter(|(_, to)| *to != WHOLE_RUN)
}

/// The time after the last fault in which two healthy nodes settle on one record of every window:
/// `ADOPT_BOUND_MS`, and the time the node takes to go back over the windows there were when the
/// faults stopped, at the replay rate of its engine (the search finds a difference in a few
/// ticks, and the revision that follows replays the record from the first window it holds).
pub(super) fn heal_bound_ms(last_fault_ms: u64, replay: u64) -> u64 {
    let windows = last_fault_ms / (WINDOW_NS as u64 / 1_000_000) + 1;
    ADOPT_BOUND_MS + windows.div_ceil(replay.max(1)) * TICK_MS
}

/// (n): once the faults have stopped and the bound of `heal_bound_ms` has passed, with no wait of a node
/// still to settle at the end (`waits_until`: check (i) asks for every window then, in a run of the
/// usual length, and nothing does in a longer one), two healthy nodes
/// that hold the same members in every window up to a window (the same cover) hold the same
/// reports in it, for every window of the run and not only those in memory: the record of a node
/// (the root of its tree) carries every window before the latest, so two nodes with the same
/// cover and another set in an old window are apart for good, and compare nothing after it. Read
/// from the nodes' logs, which say what each adopted in each window and what it revised since.
pub(super) fn check_n(
    first: u64,
    replay: u64,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
) {
    let end = plan.end_ms().0;
    let last = plan
        .faults
        .iter()
        .filter_map(disturbance_over)
        .map(|(_, to)| to)
        .max()
        .unwrap_or(0);
    let bound = heal_bound_ms(last, replay);
    let waiting = waits_until(plan, record, &f.healthy, replay, (0, end)).is_some();
    if f.healthy.len() < 2 || last.saturating_add(bound) > end || waiting {
        return;
    }
    let adopted: Vec<(usize, Adopted)> = f
        .healthy
        .iter()
        .filter_map(|n| record.disks.get(*n).map(|(log, _)| (*n, adopted_in(log))))
        .collect();
    for (i, (a, mine)) in adopted.iter().enumerate() {
        for (b, theirs) in adopted.iter().skip(i + 1) {
            for (window, (cell, hash)) in mine {
                if nominal_ready_ms(first, *window) + bound > end {
                    break;
                }
                let Some((other_cell, other_hash)) = theirs.get(window) else {
                    break;
                };
                if cell != other_cell {
                    // The covers differ from here on: nothing more is the same.
                    break;
                }
                if hash != other_hash {
                    fail(out, 'n', format!("healthy n{a} and n{b} hold the same members in every window up to window {window} and different reports in it, so records that differ for good, {bound} ms after the faults stopped"));
                    break;
                }
            }
        }
    }
}
