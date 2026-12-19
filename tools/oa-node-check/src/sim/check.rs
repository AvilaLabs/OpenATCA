//! What the simulator requires of a run (shell). The checker knows the plan; the nodes do not.
//!
//! - (a) No compute-fault alarm against a node the plan did not corrupt, no accusation of
//!   equivocation against one that did not equivocate, no split or disagreement reported when
//!   nothing was corrupted.
//! - (b) A node corrupted in compute is named by every healthy node once the faults are over, the
//!   time taken is recorded; an even split is reported as a split, and nobody is named for it.
//! - (c) Peer data never enters the live lane: each node's published live checkpoints are those
//!   of a run alone on the feed its log holds.
//! - (d) A node never publishes two different checkpoints for one window and one set of members,
//!   restarts included, and a revision of a checkpoint is a strict superset of the set it
//!   replaces; and, in the live lane, never two for one record size that holds new records.
//! - (e) A node that sends different checkpoints to different peers is exposed once two healthy
//!   receivers have both received one.
//! - (f) A restarted node is not trusted before `SHADOW_MATCHES` matches in a row, and, with
//!   nothing corrupted, is trusted by the end.
//! - (g) Every healthy node adopts every window the feed makes ready within a stated bound after
//!   the faults stop.
//! - (h) With a member dead for the whole run, and in each side of a partition with at least two
//!   healthy members, comparison goes on within a stated lag, and a compute fault in that side is
//!   named where the naming rule allows.
//! - (i) After the faults stop, all healthy nodes hold the same member set and the same
//!   checkpoint for every window.
//! - (j) What a lying member can make a healthy node write or hold is bounded: its log stays
//!   below a fixed ceiling, and what it holds in memory of one member stays within that member's
//!   byte budget.
//! - (k) However a member times its summaries, a node does not replay more windows in a minute
//!   than the replay budget gives it, plus the one revision that began the stretch.
//! - (l) However a member asks, a node does not read its log again within a stated time of a read
//!   that brought it nothing, for the same member.
//! - (m) While a member floods, the healthy nodes hold the same member set and checkpoint of each
//!   window within a stated bound of its being ready, and a compute fault is named.

use super::plan::{Fault, Plan, STOP_MS, WHOLE_RUN};
use super::world::{Pub, Record, Scenario, END_MS, FEED_END_MS};
use crate::machine::store::frames;
use crate::machine::{
    summary_budget, Cover, Engine, LaneKind, Notice, Phase, Relation, ABSENT_NS, TAG_BATCH,
};
use oa_record::{
    agreed_checkpoint, compare, Agreement, CheckpointBody, Verdict, SHADOW_MATCHES, WINDOW_NS,
};
use std::collections::BTreeMap;

/// How long after the faults stop (or after a window is ready, if later) a healthy node may take
/// to adopt it, in virtual milliseconds.
pub const ADOPT_BOUND_MS: u64 = 60_000;
/// How long after the faults stop a corrupted node may go unnamed, and an equivocator unexposed.
pub const NAME_BOUND_MS: u64 = 60_000;
/// How long past the time a window is ready a node in a cut-off side, or with a member gone, may
/// take to adopt it: the wait for the absent member and a margin, in virtual milliseconds.
pub const CUT_OFF_LAG_MS: u64 = ABSENT_NS / 1_000_000 + 20_000;
/// The most a healthy node's log holds at the end of a run, whatever one member does (bytes): about
/// 2.3 times the largest log of seeds 0 to 6,399 (432,893 bytes, with a member that floods).
pub const LOG_CEILING: usize = 1_000_000;
/// How long a node may go without a second read of its log for the same member after a read that
/// brought nothing: the read's own time (60 s) and the wait (80 s) the first fruitless one costs,
/// less a tenth for the clocks' drift and skew.
pub const REREAD_MS: u64 = 126_000;
/// How long after a window is ready the healthy nodes may take to hold the same member set and
/// checkpoint of it while a member floods, in virtual ms: the wait for a summary that has not
/// come (`ABSENT_NS`, 10 s), the longest a claim is held back before a naming (`WITHHOLD_TICKS`,
/// 30 s), and 20 s for the pulls, the revision and its replay wait (3 ticks in the toy) and the
/// claim round, the margin `CUT_OFF_LAG_MS` has. The longest of seeds 0 to 6,399 is 57,109 ms
/// (seed 3542: the flood with dripped summaries and withheld checkpoints of one member), shown in
/// the summary the simulator prints (`floods ... ms`).
pub const FLOOD_LAG_MS: u64 = 60_000;
/// How long after a read of the log a revision still counts as what it brought, in virtual ms.
pub const REREAD_FRUIT_MS: u64 = 80_000;
/// The span in which a node's replay is counted, in virtual ms.
pub const REPLAY_SPAN_MS: u64 = 60_000;
/// Windows of the feed the checks expect every healthy node to have adopted: those ready well
/// before the feed's last cutoff, whatever the clocks' skew.
pub const REQUIRED_WINDOWS: u64 = (FEED_END_MS / (WINDOW_NS as u64 / 1_000_000)) - 4;

/// A requirement the run did not meet.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per failure
pub struct Failure {
    /// The check, `'a'` to `'m'`.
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
    /// Times a node went back and adopted windows again with summaries that came late.
    pub revisions: u64,
    pub deep_sessions: u64,
    /// The longest a healthy node took to adopt a window in a cut-off side or with a member gone,
    /// past the time it was ready, in virtual ms.
    pub cut_off_lag_ms: u64,
    /// The largest log a healthy node ended with, in bytes.
    pub log_bytes: usize,
    /// The most bytes a healthy node held of what one member made it keep.
    pub held_bytes: usize,
    /// The most windows a node replayed in one minute beyond its largest revision there.
    pub replayed: u64,
    /// The most times a healthy node read its log in a run.
    pub log_reads: u64,
    /// The longest the healthy nodes took, while a member flooded, to hold one member set of a
    /// window after it was ready, in virtual ms.
    pub flood_lag_ms: u64,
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

/// The last checkpoint each node published for a lane and window: the one with the largest set.
fn final_pubs<'a>(
    record: &'a Record,
    lane: LaneKind,
    window: u64,
    nodes: &[usize],
) -> Vec<(usize, &'a Pub)> {
    nodes
        .iter()
        .filter_map(|n| {
            record
                .published
                .get(&(*n, lane, window))
                .and_then(|v| v.iter().max_by_key(|p| (p.cover.weight(), p.time)))
                .map(|p| (*n, p))
        })
        .collect()
}

/// The groups of checkpoints that hold the same inputs.
fn same_inputs_groups(pubs: &[(usize, &Pub)]) -> Vec<Vec<(usize, CheckpointBody)>> {
    let mut groups: Vec<Vec<(usize, CheckpointBody)>> = Vec::new();
    for (n, p) in pubs {
        let at = groups.iter().position(|g| {
            g.first().is_some_and(|(_, f)| {
                f.inputs == p.body.inputs
                    && f.size == p.body.size
                    && f.root == p.body.root
                    && f.window == p.body.window
            })
        });
        match at.and_then(|i| groups.get_mut(i)) {
            Some(group) => group.push((*n, p.body.clone())),
            None => groups.push(vec![(*n, p.body.clone())]),
        }
    }
    groups
}

struct Facts {
    members: usize,
    dead: Vec<(usize, u64)>,
    compute: Vec<usize>,
    corrupt: Vec<usize>,
    equivocators: Vec<usize>,
    /// Nodes that may be accused of equivocation: those that equivocate on a checkpoint, those
    /// that flood with different ones, and those that inflate a cover (two of its claims
    /// that cannot both be true are the proof, when it revises its claim after it stops).
    accusable: Vec<usize>,
    /// Nodes that may be voided.
    voidable: Vec<usize>,
    liars: Vec<usize>,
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
    let dead = plan.dead_nodes();
    let liars = plan.liars();
    let healthy = (0..plan.members)
        .filter(|m| {
            !corrupt.contains(m)
                && !damaged.contains(m)
                && !liars.contains(m)
                && !dead.iter().any(|(d, _)| d == m)
        })
        .collect();
    let mut accusable = plan.equivocators();
    accusable.extend(plan.faults.iter().filter_map(|f| match f {
        Fault::Flood { node, .. } | Fault::InflatedCover { node, .. } => Some(*node),
        _ => None,
    }));
    Facts {
        members: plan.members,
        dead,
        compute,
        corrupt,
        equivocators: plan.equivocators(),
        accusable,
        voidable: plan.summary_liars(),
        liars,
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
        revisions: record
            .notices
            .iter()
            .filter(|(_, _, n)| matches!(n, Notice::Revised { .. }))
            .count() as u64,
        deep_sessions: record
            .notices
            .iter()
            .filter(|(_, _, n)| matches!(n, Notice::Deep { .. }))
            .count() as u64,
        ..Stats::default()
    };
    check_a(&f, record, &mut out);
    check_b(&f, record, &mut out, &mut stats);
    check_c(scenario, plan, &f, record, &mut out);
    check_d(record, &mut out);
    check_e(&f, record, &mut out, &mut stats);
    check_f(&f, record, &mut out);
    check_g(scenario.first_window(), &f, record, &mut out, &mut stats);
    check_h(
        scenario.first_window(),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_j::<S::E>(&f, record, &mut out, &mut stats);
    check_k::<S::E>(&f, record, &mut out, &mut stats);
    check_l(&f, record, &mut out, &mut stats);
    check_m(
        scenario.first_window(),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_i(
        scenario.first_window(),
        plan.keep_windows(scenario.keep_windows()),
        &f,
        record,
        &mut out,
    );
    (out, stats)
}

fn check_a(f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    for (time, node, notice) in &record.notices {
        // What the machine of a liar concludes is not asked of it: the world bends what it says.
        if f.liars.contains(node) {
            continue;
        }
        match notice {
            Notice::Compute { member, lane, window }
                if !f.corrupt.contains(member) && !f.accusable.contains(member) =>
            {
                fail(
                out,
                'a',
                format!("n{node} named n{member} for a compute fault in {} window {window} at {time} ms; the plan did not corrupt it", lane.name()),
            )
            }
            Notice::Equivocation { member, .. } if !f.accusable.contains(member) => fail(
                out,
                'a',
                format!("n{node} accused n{member} of equivocation at {time} ms; the plan made it send one checkpoint"),
            ),
            Notice::Voided { member, window } if !f.voidable.contains(member) => fail(
                out,
                'a',
                format!("n{node} voided n{member} for window {window} at {time} ms; the plan made it send one summary of reports of the window"),
            ),
            Notice::Split { lane, window } | Notice::Disagree { lane, window }
                if f.corrupt.is_empty() && f.liars.is_empty() =>
            {
                fail(
                    out,
                    'a',
                    format!("n{node} reported a split or disagreement in {} window {window} at {time} ms; nothing was corrupted", lane.name()),
                );
            }
            Notice::Budget { member } if !f.liars.contains(member) => fail(
                out,
                'a',
                format!("n{node} said n{member} ran out of its byte budget at {time} ms; the plan made it send nothing beyond what an honest member sends"),
            ),
            Notice::Stuck(why) if f.healthy.contains(node) => fail(
                out,
                'a',
                format!("healthy n{node} stopped: its comparison engine refused a set ({why}) at {time} ms"),
            ),
            _ => {}
        }
    }
}

/// Whether two different claims of the same inputs each have two nodes behind them in what the
/// nodes had published for a comparison window by `until` ms: a split at that time.
fn split_by(f: &Facts, record: &Record, window: u64, until: u64) -> bool {
    let pubs: Vec<(usize, &Pub)> = (0..f.members)
        .filter_map(|n| {
            record
                .published
                .get(&(n, LaneKind::Compare, window))
                .and_then(|v| {
                    v.iter()
                        .filter(|p| p.time <= until)
                        .max_by_key(|p| (p.cover.weight(), p.time))
                })
                .map(|p| (n, p))
        })
        .collect();
    same_inputs_groups(&pubs).iter().any(|g| {
        let bodies: Vec<CheckpointBody> = g.iter().map(|(_, b)| b.clone()).collect();
        agreed_checkpoint(&bodies) == Agreement::Split
    })
}

/// The comparison windows where two different claims of the same inputs each have two nodes
/// behind them, in what the nodes finally published: a split.
fn split_windows(f: &Facts, record: &Record) -> Vec<u64> {
    let all: Vec<usize> = (0..f.members).collect();
    let mut windows: Vec<u64> = record
        .published
        .keys()
        .filter(|(_, lane, _)| *lane == LaneKind::Compare)
        .map(|(_, _, w)| *w)
        .collect();
    windows.sort_unstable();
    windows.dedup();
    windows
        .into_iter()
        .filter(|w| {
            let pubs = final_pubs(record, LaneKind::Compare, *w, &all);
            same_inputs_groups(&pubs).iter().any(|g| {
                let bodies: Vec<CheckpointBody> = g.iter().map(|(_, b)| b.clone()).collect();
                agreed_checkpoint(&bodies) == Agreement::Split
            })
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
            // A node that began to compute wrong after a window was named can make the window a
            // split by replaying it: what counts is the split at the time of the naming.
            if *lane == LaneKind::Compare
                && splits.contains(window)
                && split_by(f, record, *window, *time)
                && f.equivocators.is_empty()
                && !f.liars.contains(node)
            {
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
    let mut wrong: BTreeMap<usize, Vec<(u64, u64, oa_record::Hash, Cover)>> = BTreeMap::new();
    let mut windows: Vec<u64> = record
        .published
        .keys()
        .filter(|(_, lane, _)| *lane == LaneKind::Compare)
        .map(|(_, _, w)| *w)
        .collect();
    windows.sort_unstable();
    windows.dedup();
    for w in windows {
        if splits.contains(&w) {
            continue;
        }
        let honest = final_pubs(record, LaneKind::Compare, w, &f.healthy);
        // A node holds back a name while a member its window counts has not given its checkpoint
        // (the rule of an even split), or while a member that is not gone is left out of its window, so
        // only windows counting every member that is not dead, each of which published, count here.
        let counted = honest
            .iter()
            .map(|(_, p)| p.cover.last().map_or(0, |c| c.present | c.void))
            .fold(0u64, |a, m| a | m);
        // A member that lies is not waited for, in either way: it may be void, and it may never
        // give a checkpoint.
        let complete = (0..f.members)
            .filter(|m| counted >> m & 1 == 1 && !f.liars.contains(m))
            .all(|m| record.published.contains_key(&(m, LaneKind::Compare, w)))
            && (0..f.members)
                .filter(|m| !f.dead.iter().any(|(d, _)| d == m) && !f.liars.contains(m))
                .all(|m| counted >> m & 1 == 1);
        if !complete {
            continue;
        }
        for group in same_inputs_groups(&honest) {
            let bodies: Vec<CheckpointBody> = group.iter().map(|(_, b)| b.clone()).collect();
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
                let Some(p) = record
                    .published
                    .get(&(*m, LaneKind::Compare, w))
                    .and_then(|v| v.iter().max_by_key(|p| (p.cover.weight(), p.time)))
                else {
                    continue;
                };
                if compare(reference, &p.body) == Verdict::Compute {
                    wrong
                        .entry(*m)
                        .or_default()
                        .push((w, p.time, p.body.state, p.cover.clone()));
                }
            }
        }
    }
    for (m, windows) in wrong {
        let first_time = windows.iter().map(|(_, t, _, _)| *t).min().unwrap_or(0);
        let first_window = windows.iter().map(|(w, _, _, _)| *w).min().unwrap_or(0);
        for h in &f.healthy {
            let was_given = windows.iter().any(|(w, _, state, cover)| {
                record
                    .received
                    .get(&(m, LaneKind::Compare, *w))
                    .is_some_and(|got| {
                        got.iter()
                            .any(|(to, b, c)| to == h && b.state == *state && c == cover)
                    })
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
        for ((n, lane, w), pubs) in &record.published {
            if *n != node || *lane != LaneKind::Live {
                continue;
            }
            for p in pubs {
                if alone.get(w) != Some(&p.body) {
                    fail(
                        out,
                        'c',
                        format!("n{node}'s live checkpoint for window {w} (sent at {} ms) is not the one a run alone on its own feed makes", p.time),
                    );
                }
            }
        }
    }
}

fn check_d(record: &Record, out: &mut Vec<Failure>) {
    let mut by_size: BTreeMap<(usize, u64), &CheckpointBody> = BTreeMap::new();
    for ((node, lane, window), pubs) in &record.published {
        // Any two checkpoints of one window are one of: the same, or one a revision of the other
        // (its set strictly larger in every window it differs in, and not smaller in any).
        for (i, a) in pubs.iter().enumerate() {
            for b in pubs.iter().skip(i + 1) {
                match a.cover.relation(&b.cover) {
                    Relation::Equal if a.body != b.body => fail(
                        out,
                        'd',
                        format!("n{node} published two different {} checkpoints for window {window} and one set of members (sizes {} and {})", lane.name(), a.body.size, b.body.size),
                    ),
                    Relation::Cross => fail(
                        out,
                        'd',
                        format!("n{node} published a {} checkpoint for window {window} whose set is not a superset of the one it replaces (sets of {} and {} member-windows)", lane.name(), a.cover.weight(), b.cover.weight()),
                    ),
                    Relation::Over if a.time < b.time => fail(
                        out,
                        'd',
                        format!("n{node} published a {} checkpoint for window {window} at {} ms with a smaller set than the one it sent at {} ms", lane.name(), b.time, a.time),
                    ),
                    Relation::Under if b.time < a.time => fail(
                        out,
                        'd',
                        format!("n{node} published a {} checkpoint for window {window} at {} ms with a smaller set than the one it sent at {} ms", lane.name(), a.time, b.time),
                    ),
                    _ => {}
                }
            }
        }
        if *lane != LaneKind::Live {
            continue;
        }
        for p in pubs {
            if p.body.window.end == p.body.window.first {
                continue;
            }
            if let Some(prev) = by_size.insert((*node, p.body.size), &p.body) {
                if *prev != p.body {
                    fail(
                        out,
                        'd',
                        format!("n{node} published two different {} checkpoints for record size {} (windows {} and {})", lane.name(), p.body.size, prev.window.number, window),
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
                let healthy: Vec<&(usize, CheckpointBody, Cover)> = got
                    .iter()
                    .filter(|(to, _, _)| f.healthy.contains(to))
                    .collect();
                healthy.iter().any(|(t1, b1, c1)| {
                    healthy
                        .iter()
                        .any(|(t2, b2, c2)| t1 != t2 && b1 != b2 && c1 == c2)
                })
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
            if f.corrupt.is_empty()
                && f.liars.is_empty()
                && f.damaged.is_empty()
                && f.dead.is_empty()
                && *restarted + 80_000 < FEED_END_MS
            {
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
            // A window counts as matched when, among the checkpoints of the same inputs that the
            // node and its peers published, two peers agree and the node holds their state.
            let matched = record
                .published
                .get(&(*node, LaneKind::Compare, *w))
                .is_some_and(|own| {
                    own.iter().any(|mine| {
                        let peers: Vec<CheckpointBody> = others
                            .iter()
                            .flat_map(|o| {
                                record
                                    .published
                                    .get(&(*o, LaneKind::Compare, *w))
                                    .into_iter()
                                    .flatten()
                                    .filter(|p| compare(&p.body, &mine.body) != Verdict::DataPath)
                                    .map(|p| p.body.clone())
                            })
                            .collect();
                        peers.iter().any(|r| {
                            compare(r, &mine.body) == Verdict::Agree
                                && peers.iter().filter(|p| p.state == r.state).count() >= 2
                        })
                    })
                });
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
    }
}

/// (h): with a member gone for the whole run, and in each side of a partition with two healthy
/// members or more, the nodes go on adopting windows within `CUT_OFF_LAG_MS` of their being ready,
/// and a node of the side that computes wrong is named where the naming rule allows.
fn check_h(
    first: u64,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let crashed = |node: usize, from: u64, to: u64| {
        plan.faults.iter().any(|fault| match fault {
            Fault::Crash {
                node: n,
                at,
                down_ms,
                ..
            } => *n == node && *at < to && at + down_ms + 10_000 > from,
            _ => false,
        })
    };
    let slowed = |node: usize, from: u64, to: u64| {
        plan.faults.iter().any(|fault| match fault {
            Fault::SlowDisk {
                node: n,
                from: a,
                to: b,
                ..
            } => *n == node && *a < to && *b > from,
            Fault::FeedDelay {
                node: n,
                from: a,
                to: b,
                ..
            } => *n == node && *a < to + 10_000 && *b + 10_000 > from,
            _ => false,
        })
    };
    // The spans in which some members are cut off: from the member's death on, and a partition's
    // two sides while it lasts.
    let mut spans: Vec<(u64, u64, Vec<usize>)> = Vec::new();
    for (dead, at) in &f.dead {
        let alive: Vec<usize> = (0..f.members).filter(|m| m != dead).collect();
        spans.push((*at, u64::MAX, alive));
    }
    for fault in &plan.faults {
        if let Fault::Partition { side, from, to } = fault {
            let a: Vec<usize> = (0..f.members).filter(|m| side >> m & 1 == 1).collect();
            let b: Vec<usize> = (0..f.members).filter(|m| side >> m & 1 == 0).collect();
            spans.push((*from, *to, a));
            spans.push((*from, *to, b));
        }
    }
    for (from, to, group) in spans {
        let members: Vec<usize> = group
            .iter()
            .copied()
            .filter(|m| f.healthy.contains(m))
            .collect();
        if members.len() < 2 {
            continue;
        }
        for w in first..first + REQUIRED_WINDOWS {
            let ready = nominal_ready_ms(first, w);
            // A window is held to the bound when it became ready after the cut-off began and its
            // bound falls inside the cut-off.
            if ready < from + 5_000 || ready + CUT_OFF_LAG_MS > to {
                continue;
            }
            for h in &members {
                if crashed(*h, ready, ready + CUT_OFF_LAG_MS)
                    || slowed(*h, ready, ready + CUT_OFF_LAG_MS)
                {
                    continue;
                }
                match record.adopts.get(&(*h, w)) {
                    None => fail(out, 'h', format!("n{h} did not adopt window {w} (ready by {ready} ms) while cut off from some members in {from}..{to} ms")),
                    Some(t) => {
                        stats.cut_off_lag_ms = stats.cut_off_lag_ms.max(t.saturating_sub(ready));
                        if *t > ready + CUT_OFF_LAG_MS {
                            fail(out, 'h', format!("n{h} adopted window {w} at {t} ms, {} ms after it was ready, while cut off from some members in {from}..{to} ms; the bound is {CUT_OFF_LAG_MS} ms", t - ready));
                        }
                    }
                }
            }
        }
        check_naming(
            &Naming {
                check: 'h',
                first,
                group: &group,
                members: &members,
                from,
                to,
                lag: CUT_OFF_LAG_MS,
                what: "in a cut-off side",
                crashed: &crashed,
            },
            f,
            record,
            out,
        );
    }
}

/// What a naming check needs: the members it covers and the span it holds in.
// A7.2: cold struct, size guard waived: one per span of a run
struct Naming<'a> {
    check: char,
    first: u64,
    /// Every member of the group, and the healthy ones.
    group: &'a [usize],
    members: &'a [usize],
    from: u64,
    to: u64,
    lag: u64,
    what: &'a str,
    crashed: &'a dyn Fn(usize, u64, u64) -> bool,
}

/// A node of the group that computes wrong, and that two of the healthy nodes of the group
/// agree against, is named by them within `lag` after the checkpoint reached them, when that
/// falls inside the span.
fn check_naming(n: &Naming, f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    let Naming {
        check,
        first,
        group,
        members,
        from,
        to,
        lag,
        what,
        crashed,
    } = *n;
    for m in group.iter().filter(|m| f.compute.contains(m)) {
        if f.corrupt.iter().any(|c| c != m && group.contains(c)) {
            continue;
        }
        for w in first..first + REQUIRED_WINDOWS {
            let ready = nominal_ready_ms(first, w);
            if ready < from + lag || ready + 2 * lag > to {
                continue;
            }
            let pubs = final_pubs(record, LaneKind::Compare, w, members);
            for g in same_inputs_groups(&pubs) {
                let bodies: Vec<CheckpointBody> = g.iter().map(|(_, b)| b.clone()).collect();
                let Agreement::Agreed(i) = agreed_checkpoint(&bodies) else {
                    continue;
                };
                let Some(reference) = bodies.get(i) else {
                    continue;
                };
                let Some(theirs) = record
                    .published
                    .get(&(*m, LaneKind::Compare, w))
                    .and_then(|v| v.iter().max_by_key(|p| (p.cover.weight(), p.time)))
                else {
                    continue;
                };
                if compare(reference, &theirs.body) != Verdict::Compute
                    || theirs.time < from
                    || theirs.time + lag > to
                {
                    continue;
                }
                for (h, _) in &g {
                    if crashed(*h, theirs.time, theirs.time + lag) {
                        continue;
                    }
                    let given = record
                        .received
                        .get(&(*m, LaneKind::Compare, w))
                        .is_some_and(|got| {
                            got.iter().any(|(to_, b, c)| {
                                to_ == h && *b == theirs.body && *c == theirs.cover
                            })
                        });
                    if !given {
                        continue;
                    }
                    let named = record.notices.iter().any(|(t, node, n)| {
                        node == h
                            && *t <= theirs.time + lag + 10_000
                            && matches!(n, Notice::Compute { member, .. } if member == m)
                    });
                    let hold = record.notices.iter().any(|(_, node, n)| {
                        node == h && matches!(n, Notice::Split { .. } | Notice::Disagree { .. })
                    });
                    if !named && !hold {
                        fail(out, check, format!("n{h} did not name n{m}, which computes wrong, within {} ms of its window {w} checkpoint at {} ms, {what} ({from}..{to} ms)", lag + 10_000, theirs.time));
                    }
                }
            }
        }
    }
}

/// (m): while a member floods, the healthy nodes, which can talk to each other, reach the same
/// member set and the same comparison checkpoint for each window within `FLOOD_LAG_MS` of its
/// being ready, and a node that computes wrong is named where the naming rule allows. A window
/// is held to it when nothing else disturbs the network around it: no loss, delay, partition,
/// crash or slow disk from 15 s before it is ready to the end of the bound.
fn check_m(
    first: u64,
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let disturbed = |from: u64, to: u64| {
        plan.faults.iter().any(|fault| {
            let span = match *fault {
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
                _ => None,
            };
            span.is_some_and(|(a, b)| a < to && b > from)
        })
    };
    for fault in &plan.faults {
        let Fault::Flood {
            node: liar,
            from,
            to,
        } = *fault
        else {
            continue;
        };
        let to = if to == WHOLE_RUN { FEED_END_MS } else { to };
        let healthy: Vec<usize> = f.healthy.iter().copied().filter(|h| *h != liar).collect();
        if healthy.len() < 2 {
            continue;
        }
        for w in first..first + REQUIRED_WINDOWS {
            let ready = nominal_ready_ms(first, w);
            let by = ready + FLOOD_LAG_MS;
            if ready < from + 5_000 || by > to || disturbed(ready.saturating_sub(15_000), by) {
                continue;
            }
            // What each healthy node had published by then: its largest set.
            let pubs: Vec<(usize, &Pub)> = healthy
                .iter()
                .filter_map(|n| {
                    record
                        .published
                        .get(&(*n, LaneKind::Compare, w))
                        .and_then(|v| {
                            v.iter()
                                .filter(|p| p.time <= by)
                                .max_by_key(|p| (p.cover.weight(), p.time))
                        })
                        .map(|p| (*n, p))
                })
                .collect();
            for h in &healthy {
                if !pubs.iter().any(|(n, _)| n == h) {
                    fail(out, 'm', format!("healthy n{h} had published no checkpoint of window {w} by {by} ms, {FLOOD_LAG_MS} ms after it was ready, while n{liar} floods in {from}..{to} ms"));
                }
            }
            if let Some((first_node, reference)) = pubs.first() {
                for (n, p) in &pubs {
                    if p.cover != reference.cover || !same_claim(&p.body, &reference.body) {
                        fail(out, 'm', format!("healthy n{n} and n{first_node} did not hold the same member set and checkpoint of window {w} by {by} ms, {FLOOD_LAG_MS} ms after it was ready, while n{liar} floods in {from}..{to} ms"));
                    }
                }
                stats.flood_lag_ms = stats.flood_lag_ms.max(
                    pubs.iter()
                        .filter_map(|(_, p)| (p.cover == reference.cover).then_some(p.time))
                        .max()
                        .unwrap_or(0)
                        .saturating_sub(ready),
                );
            }
        }
        let group: Vec<usize> = (0..f.members).collect();
        let crashed = |_: usize, _: u64, _: u64| false;
        check_naming(
            &Naming {
                check: 'm',
                first,
                group: &group,
                members: &healthy,
                from,
                to,
                lag: FLOOD_LAG_MS,
                what: "while a member floods",
                crashed: &crashed,
            },
            f,
            record,
            out,
        );
    }
}

/// (j): what a member can make a healthy node write or hold is bounded: its log, at the end of
/// the run, is below `LOG_CEILING` bytes however a liar floods it, and the bytes it holds of what
/// one member made it keep are within what that member's two buckets let in over the run: each
/// its burst and a refill for each tick.
fn check_j<E: Engine>(f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    let (burst, refill) = summary_budget(E::MAX_ITEMS);
    // A bucket lets in no more than its burst and a refill for each tick of the run, and there are
    // two: the summaries kept of the member and the proofs against it. The run a tenth longer for
    // the clocks' drift.
    let ticks = usize::try_from(END_MS / 1_000).unwrap_or(usize::MAX) / 10 * 11;
    let ceiling = 2 * (burst + refill * ticks);
    for n in &f.healthy {
        let len = record.disks.get(*n).map_or(0, |(log, _)| log.len());
        stats.log_bytes = stats.log_bytes.max(len);
        if len > LOG_CEILING {
            fail(
                out,
                'j',
                format!(
                    "healthy n{n} wrote {len} bytes to its log, above the ceiling of {LOG_CEILING}"
                ),
            );
        }
        for (m, held) in record.held.get(*n).into_iter().flatten().enumerate() {
            stats.held_bytes = stats.held_bytes.max(*held);
            if *held > ceiling {
                fail(
                    out,
                    'j',
                    format!("healthy n{n} holds {held} bytes of what n{m} made it keep, above the budget's {ceiling}"),
                );
            }
        }
    }
}

/// The revisions of a node, as (time, windows replayed, restarts of the node before it).
fn revisions_of(record: &Record, node: usize) -> Vec<(u64, u64, usize)> {
    record
        .notices
        .iter()
        .filter_map(|(time, n, notice)| match notice {
            Notice::Revised { replayed, .. } if *n == node => {
                let lives = record
                    .restarts
                    .iter()
                    .filter(|(r, at)| *r == node && at <= time)
                    .count();
                Some((*time, *replayed, lives))
            }
            _ => None,
        })
        .collect()
}

/// (k): in any minute, the windows a node replayed, less the largest of its revisions in it, are
/// at most what the replay budget of the engine gives a minute (and a tenth more for the clocks'
/// drift). A revision that began the minute is paid for by the wait after it, which may end in
/// the next.
fn check_k<E: Engine>(f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    let bound = REPLAY_SPAN_MS / 1_000 * E::REPLAY_WINDOWS_PER_TICK * 11 / 10;
    for node in 0..f.members {
        let revs = revisions_of(record, node);
        for (i, (start, _, life)) in revs.iter().enumerate() {
            let group: Vec<&(u64, u64, usize)> = revs
                .iter()
                .skip(i)
                .take_while(|(t, _, l)| l == life && *t < start + REPLAY_SPAN_MS)
                .collect();
            let total: u64 = group.iter().map(|(_, k, _)| *k).sum();
            let largest = group.iter().map(|(_, k, _)| *k).max().unwrap_or(0);
            stats.replayed = stats.replayed.max(total - largest);
            if total - largest > bound {
                fail(
                    out,
                    'k',
                    format!("n{node} replayed {total} windows in {} revisions within {} ms of {start} ms; the replay budget allows {bound} beside the largest of them ({largest})", group.len(), REPLAY_SPAN_MS),
                );
            }
        }
    }
}

/// (l): a healthy node does not read its log a second time, for the same member, within
/// `REREAD_MS` of a read that brought nothing: no revision followed it within `REREAD_FRUIT_MS`.
fn check_l(f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    for node in &f.healthy {
        let reads: Vec<(u64, u64, usize)> = record
            .notices
            .iter()
            .filter_map(|(time, n, notice)| match notice {
                Notice::Deep { asked_by, .. } if n == node => {
                    let lives = record
                        .restarts
                        .iter()
                        .filter(|(r, at)| r == node && at <= time)
                        .count();
                    Some((*time, *asked_by, lives))
                }
                _ => None,
            })
            .collect();
        stats.log_reads = stats.log_reads.max(reads.len() as u64);
        let revised: Vec<u64> = revisions_of(record, *node)
            .iter()
            .map(|(t, _, _)| *t)
            .collect();
        for (i, (t1, asked, life)) in reads.iter().enumerate() {
            let fruitless = !revised
                .iter()
                .any(|r| *r >= *t1 && *r <= t1 + REREAD_FRUIT_MS);
            if !fruitless {
                continue;
            }
            for (t2, asked2, life2) in reads.iter().skip(i + 1) {
                let both = asked & asked2;
                if both != 0 && life == life2 && *t2 < t1 + REREAD_MS {
                    fail(
                        out,
                        'l',
                        format!("n{node} read its log at {t1} ms and again at {t2} ms for the same member (mask {both:#b}); the first brought nothing"),
                    );
                }
            }
        }
    }
}

/// (i): once the faults stop, all healthy nodes hold the same members and the same checkpoint for
/// every window within the bound: the windows a node still holds in memory, the last `keep` it
/// adopted (an older window is not published again after a revision, and a checkpoint of a
/// later window covers it).
fn check_i(first: u64, keep: u64, f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    if f.healthy.len() < 2 {
        return;
    }
    let end = f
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
        .min()
        .unwrap_or(first);
    let from = end.saturating_sub(keep).max(first);
    for w in from..(first + REQUIRED_WINDOWS).min(end) {
        let pubs = final_pubs(record, LaneKind::Compare, w, &f.healthy);
        if let Some((n0, p0)) = pubs.first() {
            for (n, p) in &pubs {
                if p.cover != p0.cover {
                    fail(out, 'i', format!("healthy n{n0} and n{n} hold different member sets for window {w} ({} and {} member-windows)", p0.cover.weight(), p.cover.weight()));
                } else if !same_claim(&p0.body, &p.body) {
                    fail(out, 'i', format!("healthy n{n0} and n{n} hold different comparison checkpoints for window {w}"));
                }
            }
        }
    }
}
