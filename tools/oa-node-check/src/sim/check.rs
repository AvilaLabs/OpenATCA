//! What the simulator requires of a run (shell). The checker knows the plan; the nodes do not.
//!
//! - (a) No compute-fault alarm against a node the plan did not corrupt, no accusation of
//!   equivocation against one that did not equivocate, no split or disagreement reported when
//!   nothing was corrupted.
//! - (b) A node corrupted in compute is named by every healthy node once the faults are over, the
//!   time taken is recorded; an even split is reported as a split, and nobody is named for it.
//! - (c) Peer data never enters the live lane: each node's published live checkpoints are those
//!   of a run alone on the feed its log holds.
//! - (d) A node never publishes two different checkpoints for one window, or for one record size
//!   that holds new records, restarts included.
//! - (e) A node that sends different checkpoints to different peers is exposed once two healthy
//!   receivers have both received one.
//! - (f) A restarted node is not trusted before `SHADOW_MATCHES` matches in a row, and, with
//!   nothing corrupted, is trusted by the end.
//! - (g) Every healthy node adopts every window the feed makes ready, with the checkpoint of
//!   every other healthy node, within a stated bound after the faults stop.

use super::plan::{Plan, STOP_MS};
use super::world::{Record, Scenario, FEED_END_MS};
use crate::machine::store::frames;
use crate::machine::{Engine, LaneKind, Notice, Phase, TAG_BATCH};
use oa_record::{
    agreed_checkpoint, compare, Agreement, CheckpointBody, Verdict, SHADOW_MATCHES, WINDOW_NS,
};
use std::collections::BTreeMap;

/// How long after the faults stop (or after a window is ready, if later) a healthy node may take
/// to adopt it, in virtual milliseconds.
pub const ADOPT_BOUND_MS: u64 = 60_000;
/// How long after the faults stop a corrupted node may go unnamed, and an equivocator unexposed.
pub const NAME_BOUND_MS: u64 = 60_000;
/// Windows of the feed the checks expect every healthy node to have adopted: those ready well
/// before the feed's last cutoff, whatever the clocks' skew.
pub const REQUIRED_WINDOWS: u64 = (FEED_END_MS / (WINDOW_NS as u64 / 1_000_000)) - 4;

/// A requirement the run did not meet.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per failure
pub struct Failure {
    /// The check, `'a'` to `'g'`.
    pub check: char,
    pub text: String,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "({}) {}", self.check, self.text)
    }
}

/// What the run measured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per run
pub struct Stats {
    /// Virtual milliseconds from the first wrong checkpoint of a corrupted node to the first
    /// healthy node naming it, one per corrupted node that was named.
    pub named_after_ms: Vec<u64>,
    pub splits: u64,
    pub exposed: u64,
    pub restarts: u64,
    pub damaged: u64,
    /// The longest a healthy node took to adopt a window after it was ready, in virtual ms.
    pub adopt_lag_ms: u64,
    pub messages: u64,
}

fn fail(out: &mut Vec<Failure>, check: char, text: String) {
    if !out.iter().any(|f| f.check == check && f.text == text) {
        out.push(Failure { check, text });
    }
}

/// The nominal time (virtual ms) a window is ready at every node: its end, the late-arrival
/// allowance, the feed's delay and the clocks' skew.
fn nominal_ready_ms(first_window: u64, window: u64) -> u64 {
    let span = WINDOW_NS as u64 / 1_000_000;
    (window - first_window + 2) * span + 5_000
}

fn same_claim(a: &CheckpointBody, b: &CheckpointBody) -> bool {
    CheckpointBody {
        origin: String::new(),
        ..a.clone()
    } == CheckpointBody {
        origin: String::new(),
        ..b.clone()
    }
}

/// The first checkpoint each node published for a lane and window.
fn first_bodies(
    record: &Record,
    lane: LaneKind,
    window: u64,
    nodes: &[usize],
) -> Vec<(usize, CheckpointBody)> {
    nodes
        .iter()
        .filter_map(|n| {
            record
                .published
                .get(&(*n, lane, window))
                .and_then(|v| v.first())
                .map(|(_, b)| (*n, b.clone()))
        })
        .collect()
}

struct Facts {
    members: usize,
    compute: Vec<usize>,
    corrupt: Vec<usize>,
    equivocators: Vec<usize>,
    damaged: Vec<usize>,
    healthy: Vec<usize>,
}

fn facts(plan: &Plan, record: &Record) -> Facts {
    let compute = plan.compute_nodes();
    let mut corrupt = [
        compute.clone(),
        plan.state_flip_nodes(),
        plan.equivocators(),
    ]
    .concat();
    corrupt.sort_unstable();
    corrupt.dedup();
    let mut damaged: Vec<usize> = record
        .notices
        .iter()
        .filter(|(_, _, n)| *n == Notice::Phase(Phase::Damaged))
        .map(|(_, node, _)| *node)
        .collect();
    damaged.sort_unstable();
    damaged.dedup();
    let healthy = (0..plan.members)
        .filter(|m| !corrupt.contains(m) && !damaged.contains(m))
        .collect();
    Facts {
        members: plan.members,
        compute,
        corrupt,
        equivocators: plan.equivocators(),
        damaged,
        healthy,
    }
}

/// Checks a run against its plan.
pub fn check<S: Scenario>(scenario: &S, plan: &Plan, record: &Record) -> (Vec<Failure>, Stats) {
    let f = facts(plan, record);
    let mut out = Vec::new();
    let mut stats = Stats {
        restarts: record.restarts.len() as u64,
        damaged: f.damaged.len() as u64,
        messages: record.messages,
        ..Stats::default()
    };
    check_a(&f, record, &mut out);
    check_b(&f, record, &mut out, &mut stats);
    check_c(scenario, plan, &f, record, &mut out);
    check_d(record, &mut out);
    check_e(&f, record, &mut out, &mut stats);
    check_f(&f, record, &mut out);
    check_g(scenario.first_window(), &f, record, &mut out, &mut stats);
    (out, stats)
}

fn check_a(f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    for (time, node, notice) in &record.notices {
        match notice {
            Notice::Compute { member, lane, window } if !f.corrupt.contains(member) => fail(
                out,
                'a',
                format!("n{node} named n{member} for a compute fault in {} window {window} at {time} ms; the plan did not corrupt it", lane.name()),
            ),
            Notice::Equivocation { member, .. } if !f.equivocators.contains(member) => fail(
                out,
                'a',
                format!("n{node} accused n{member} of equivocation at {time} ms; the plan made it send one checkpoint"),
            ),
            Notice::Split { lane, window } | Notice::Disagree { lane, window }
                if f.corrupt.is_empty() =>
            {
                fail(
                    out,
                    'a',
                    format!("n{node} reported a split or disagreement in {} window {window} at {time} ms; nothing was corrupted", lane.name()),
                );
            }
            Notice::Stuck(why) if f.healthy.contains(node) => fail(
                out,
                'a',
                format!("healthy n{node} stopped: its comparison engine refused a set ({why}) at {time} ms"),
            ),
            _ => {}
        }
    }
}

/// The comparison windows where two different claims each have two nodes behind them: a split.
fn split_windows(f: &Facts, record: &Record) -> Vec<u64> {
    let all: Vec<usize> = (0..f.members).collect();
    let windows: Vec<u64> = record
        .published
        .keys()
        .filter(|(_, lane, _)| *lane == LaneKind::Compare)
        .map(|(_, _, w)| *w)
        .collect();
    let mut windows = windows;
    windows.sort_unstable();
    windows.dedup();
    windows
        .into_iter()
        .filter(|w| {
            let bodies: Vec<CheckpointBody> = first_bodies(record, LaneKind::Compare, *w, &all)
                .into_iter()
                .map(|(_, b)| b)
                .collect();
            agreed_checkpoint(&bodies) == Agreement::Split
        })
        .collect()
}

fn check_b(f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    let splits = split_windows(f, record);
    for (time, node, notice) in &record.notices {
        if let Notice::Compute {
            lane,
            window,
            member,
        } = notice
        {
            if *lane == LaneKind::Compare && splits.contains(window) && f.equivocators.is_empty() {
                fail(
                    out,
                    'b',
                    format!("n{node} named n{member} in comparison window {window} at {time} ms, where two claims each had two nodes behind them: a split is decided by nobody"),
                );
            }
        }
    }
    if !splits.is_empty() && f.equivocators.is_empty() {
        let reported = record.notices.iter().any(|(_, node, n)| {
            matches!(
                n,
                Notice::Split {
                    lane: LaneKind::Compare,
                    ..
                }
            ) && f.healthy.contains(node)
        });
        stats.splits += 1;
        if !reported {
            fail(
                out,
                'b',
                format!(
                    "{} comparison windows were an even split and no healthy node reported a split",
                    splits.len()
                ),
            );
        }
    }
    // A corrupted node that published a state the healthy nodes, agreeing with each other, do
    // not hold for the same inputs is named by every healthy node it gave that checkpoint to.
    // (Checkpoints are not signed: a peer's word that the node said so is not evidence, and a
    // node that healed itself by a restart no longer gives the wrong checkpoint to anyone.)
    let mut wrong: BTreeMap<usize, Vec<(u64, u64, oa_record::Hash)>> = BTreeMap::new();
    let windows: Vec<u64> = record
        .published
        .keys()
        .filter(|(_, lane, _)| *lane == LaneKind::Compare)
        .map(|(_, _, w)| *w)
        .collect();
    for w in windows {
        if splits.contains(&w) {
            continue;
        }
        let honest = first_bodies(record, LaneKind::Compare, w, &f.healthy);
        let bodies: Vec<CheckpointBody> = honest.iter().map(|(_, b)| b.clone()).collect();
        let Agreement::Agreed(i) = agreed_checkpoint(&bodies) else {
            continue;
        };
        let Some(reference) = bodies.get(i) else {
            continue;
        };
        for m in f
            .corrupt
            .iter()
            .filter(|m| !f.equivocators.contains(m) || f.compute.contains(m))
        {
            let Some((time, body)) = record
                .published
                .get(&(*m, LaneKind::Compare, w))
                .and_then(|v| v.first())
            else {
                continue;
            };
            if compare(reference, body) == Verdict::Compute {
                wrong.entry(*m).or_default().push((w, *time, body.state));
            }
        }
    }
    for (m, windows) in wrong {
        let first_time = windows.iter().map(|(_, t, _)| *t).min().unwrap_or(0);
        let first_window = windows.iter().map(|(w, _, _)| *w).min().unwrap_or(0);
        for h in &f.healthy {
            let was_given = windows.iter().any(|(w, _, state)| {
                record
                    .received
                    .get(&(m, LaneKind::Compare, *w))
                    .is_some_and(|got| got.iter().any(|(to, b)| to == h && b.state == *state))
            });
            if !was_given {
                continue;
            }
            let named = record.notices.iter().find(|(_, node, n)| {
                node == h && matches!(n, Notice::Compute { member, lane: LaneKind::Compare, .. } if *member == m)
            });
            let deadline = first_time.max(STOP_MS) + NAME_BOUND_MS;
            match named {
                None => fail(out, 'b', format!("n{h} never named n{m}, which gave it a wrong comparison state (first at window {first_window}, {first_time} ms)")),
                Some((t, _, _)) if *t > deadline => fail(out, 'b', format!("n{h} named n{m} at {t} ms, after the bound of {deadline} ms")),
                Some((t, _, _)) => stats.named_after_ms.push(t.saturating_sub(first_time)),
            }
        }
    }
}

fn check_c<S: Scenario>(
    scenario: &S,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
) {
    let mut skip = plan.compute_nodes();
    skip.extend(plan.state_flip_nodes());
    skip.extend(&f.damaged);
    for node in 0..f.members {
        if skip.contains(&node) {
            continue;
        }
        let Some((log, _)) = record.disks.get(node) else {
            continue;
        };
        let Ok(mut engine) = scenario.engine(node) else {
            continue;
        };
        let mut alone: BTreeMap<u64, CheckpointBody> = BTreeMap::new();
        for payload in frames(log).0 {
            if payload.first() != Some(&TAG_BATCH) {
                continue;
            }
            let Some(input) = S::E::decode_input(payload.get(1..).unwrap_or(&[])) else {
                continue;
            };
            if let Ok(Some(body)) = engine.consume(&input) {
                alone.insert(body.window.number, body);
            }
        }
        for ((n, lane, w), bodies) in &record.published {
            if *n != node || *lane != LaneKind::Live {
                continue;
            }
            for (time, body) in bodies {
                if alone.get(w) != Some(body) {
                    fail(
                        out,
                        'c',
                        format!("n{node}'s live checkpoint for window {w} (sent at {time} ms) is not the one a run alone on its own feed makes"),
                    );
                }
            }
        }
    }
}

fn check_d(record: &Record, out: &mut Vec<Failure>) {
    let mut by_size: BTreeMap<(usize, LaneKind, u64), &CheckpointBody> = BTreeMap::new();
    for ((node, lane, window), bodies) in &record.published {
        if let Some(((_, a), (_, b))) = bodies.first().zip(bodies.get(1)) {
            fail(
                out,
                'd',
                format!("n{node} published two different {} checkpoints for window {window} (sizes {} and {})", lane.name(), a.size, b.size),
            );
        }
        for (_, body) in bodies {
            if body.window.end == body.window.first {
                continue;
            }
            if let Some(prev) = by_size.insert((*node, *lane, body.size), body) {
                if prev != body {
                    fail(
                        out,
                        'd',
                        format!("n{node} published two different {} checkpoints for record size {} (windows {} and {})", lane.name(), body.size, prev.window.number, window),
                    );
                }
            }
        }
    }
}

fn check_e(f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    for x in &f.equivocators {
        let given = record.received.iter().any(|((from, _, _), got)| {
            from == x && {
                let healthy: Vec<&(usize, CheckpointBody)> = got
                    .iter()
                    .filter(|(to, _)| f.healthy.contains(to))
                    .collect();
                healthy
                    .iter()
                    .any(|(t1, b1)| healthy.iter().any(|(t2, b2)| t1 != t2 && b1 != b2))
            }
        });
        if !given {
            continue;
        }
        let exposed = record.notices.iter().any(|(_, node, n)| {
            f.healthy.contains(node)
                && matches!(n, Notice::Equivocation { member, .. } if member == x)
        });
        if exposed {
            stats.exposed += 1;
        } else {
            fail(out, 'e', format!("n{x} sent different checkpoints to two healthy nodes and no healthy node exposed it"));
        }
    }
}

fn check_f(f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    for (node, restarted) in &record.restarts {
        let trusted = record.notices.iter().find(|(t, n, notice)| {
            n == node && *t >= *restarted && *notice == Notice::Phase(Phase::Trusted)
        });
        let Some((trusted_at, _, _)) = trusted else {
            if f.corrupt.is_empty() && f.damaged.is_empty() && *restarted + 80_000 < FEED_END_MS {
                fail(
                    out,
                    'f',
                    format!("n{node} restarted at {restarted} ms and was not trusted by the end"),
                );
            }
            continue;
        };
        let mut adopted: Vec<(u64, u64)> = record
            .adopts_last
            .iter()
            .filter(|((n, _), t)| n == node && **t >= *restarted && **t <= *trusted_at)
            .map(|((_, w), t)| (*w, *t))
            .collect();
        adopted.sort_unstable();
        let others: Vec<usize> = (0..f.members).filter(|m| m != node).collect();
        let mut run = 0u32;
        for (w, _) in &adopted {
            let peers: Vec<CheckpointBody> = first_bodies(record, LaneKind::Compare, *w, &others)
                .into_iter()
                .map(|(_, b)| b)
                .collect();
            let own = record
                .published
                .get(&(*node, LaneKind::Compare, *w))
                .and_then(|v| v.first())
                .map(|(_, b)| b);
            let matched = match (agreed_checkpoint(&peers), own) {
                (Agreement::Agreed(i), Some(own)) => peers
                    .get(i)
                    .is_some_and(|r| compare(r, own) == Verdict::Agree),
                _ => false,
            };
            run = if matched { run + 1 } else { 0 };
        }
        if run < SHADOW_MATCHES {
            fail(
                out,
                'f',
                format!("n{node} restarted at {restarted} ms and was trusted at {trusted_at} ms after {run} matches in a row, not {SHADOW_MATCHES}"),
            );
        }
    }
}

fn check_g(first: u64, f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    if f.healthy.len() < 2 {
        return;
    }
    for w in first..first + REQUIRED_WINDOWS {
        let ready = nominal_ready_ms(first, w);
        let deadline = ready.max(STOP_MS) + ADOPT_BOUND_MS;
        for h in &f.healthy {
            match record.adopts.get(&(*h, w)) {
                None => fail(out, 'g', format!("healthy n{h} did not adopt window {w} (ready by {ready} ms) before the end of the run")),
                Some(t) => {
                    stats.adopt_lag_ms = stats.adopt_lag_ms.max(t.saturating_sub(ready));
                    if *t > deadline {
                        fail(out, 'g', format!("healthy n{h} adopted window {w} at {t} ms, after the bound of {deadline} ms"));
                    }
                }
            }
        }
        let bodies = first_bodies(record, LaneKind::Compare, w, &f.healthy);
        if let Some((n0, b0)) = bodies.first() {
            for (n, b) in &bodies {
                if !same_claim(b0, b) {
                    fail(out, 'g', format!("healthy n{n0} and n{n} hold different comparison checkpoints for window {w}"));
                }
            }
        }
    }
}
