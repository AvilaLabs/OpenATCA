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
//!   checkpoint for every window. When a liar gave a value of an old window so near the end of the
//!   run that the nodes are still taking it in, that is asked in the run gone on with (`late_until`).
//! - (j) What a lying member can make a healthy node write or hold is bounded: its log stays
//!   below a fixed ceiling, and what it holds in memory of one member stays within that member's
//!   byte budget.
//! - (k) However a member times its summaries, a node does not replay more windows in a minute
//!   than the replay budget gives it, plus the one revision that began the stretch.
//! - (l) However a member asks, a node does not read its log again within a stated time of a read
//!   that brought it nothing, for the same member.
//! - (m) While a member floods, the healthy nodes hold the same member set and checkpoint of each
//!   window within a stated bound of its being ready, and a compute fault is named.
//! - (q) A member that gave two healthy nodes different claims of one window while they could not
//!   talk, until the claims left their memory, is said to have equivocated by a healthy node within
//!   `audit_bound_ms` of the nodes talking again (OA-NOD-040 to 043).
//! - (r) No two healthy nodes hold different members or different reports of a window for good, for
//!   the windows of the first 220 s of a run of the usual length: a run that ends with such a
//!   window apart is gone on with to `SETTLE_END_MS`, and there is none then.

use super::plan::{Fault, Plan, STOP_MS, WHOLE_RUN};
use super::world::{Pub, Received, Record, Scenario, END_MS, FEED_END_MS};
use crate::machine::store::{frames, Reader, FRAME_OVERHEAD};
use crate::machine::{
    body_hash, budget_episode_ticks, frame_window, summary_budget, Cell, Engine, LaneKind, Notice,
    Phase, Relation, ABSENT_NS, DEEP_COOLDOWN, DEEP_TICKS, REPLAY_BLOCKS, SEARCH_STEP_TICKS,
    SESSION_BLOCKS, SESSION_READS, TAG_ADOPT, TAG_BATCH, TAG_REVISE, TICK_MS,
};
use oa_record::{
    compare, majority_checkpoint, CheckpointBody, Majority, Verdict, SHADOW_MATCHES, WINDOW_NS,
};
use std::collections::{BTreeMap, BTreeSet};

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
/// How long the healthy nodes may take to hold the same member set and the same comparison
/// checkpoint of a window while a member floods, after the later of the window being ready and
/// the last value of the liar for it or any window before to first reach one of them, in virtual
/// ms, for a node that keeps `keep` windows and replays `replay` of them a tick. What the nodes
/// do after the last value: they may wait `ABSENT_NS` (10 s) for the reports of a summary that
/// the liar does not serve, before the window is adopted without it; a revision begun a moment
/// before has them wait out its replay (`keep` windows at most, over `replay` a tick) before
/// the next, or, when a value for a window older than the snapshots held made a node go back to
/// the start of the lane, the replay of all of those windows (the wait of the largest revision
/// a healthy node made in the bound is added by `check_m`); and three ticks (ask, answer, adopt
/// and publish) and 1 s for the clocks' skew. The naming of a member is no part of it: the nodes
/// hold one set without the claim of a node that gives none (the naming has its own bound,
/// `FLOOD_NAME_LAG_MS`). For the toy that is 17 s with its memory of 6 windows and 34 s with the
/// 40 of a plan that drips summaries. The longest measured over seeds 0 to 6,399 is 10,082 ms
/// (seed 1669, a flood with two summaries, dripped summaries and a feed loss at the liar): the
/// 10 s wait and a tick.
pub fn flood_lag_ms(keep: u64, replay: u64) -> u64 {
    ABSENT_NS / 1_000_000 + keep.div_ceil(replay.max(1)) * TICK_MS + 3 * TICK_MS + 1_000
}
/// How long after the checkpoint of a node that computes wrong reached them the healthy nodes
/// may take to name it while a member floods, before the allowance `check_naming` adds: the
/// 10 s wait for a summary, and 20 s for the pulls and a revision, the margin `CUT_OFF_LAG_MS`
/// has, and the same again for the claims of the members that the naming needs to come (the
/// longest measured over seeds 0 to 12,799 is 30.9 s).
pub const FLOOD_NAME_LAG_MS: u64 = 60_000;
/// How long past the time it would have without a replay a healthy node may take to adopt a
/// window while one of its replays goes on in the second lane, in virtual ms: three ticks (ask
/// for the reports, receive them, adopt) and 1 s for the clocks' skew. The replay is no part of
/// it: the first lane does not wait for it.
pub const PROMPT_MS: u64 = 4_000;
/// How long a run is gone on with when two healthy nodes hold different records at its end (check
/// (r)), or when it ends before check (m) can ask for a window it gave more time, in virtual ms. The
/// last window asked about is ready at 220 s and the last fault is over at 180 s (a crash at 120 s
/// and `ADOPT_BOUND_MS`). A difference that old is settled by reads of the log, which wait 80 ticks
/// after a session of 60 that brought nothing and 160 after the second; a third read for nothing
/// would have to begin after the faults. So the read that settles it begins by 180 + 60 + 160 =
/// 400 s, and has its session of 60 s and 40 s for the replay of 74 windows at two a tick.
pub const SETTLE_END_MS: u64 = 500_000;
/// Windows of the feed the checks expect every healthy node to have adopted: those ready well
/// before the feed's last cutoff, whatever the clocks' skew.
pub const REQUIRED_WINDOWS: u64 = (FEED_END_MS / (WINDOW_NS as u64 / 1_000_000)) - 4;

/// A requirement the run did not meet.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per failure
pub struct Failure {
    /// The check, `'a'` to `'r'`.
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
    /// Namings check (b) demanded: one for each healthy node and corrupted node it was given a
    /// wrong checkpoint by, of a window more than half of the members agree on.
    pub demanded: u64,
    /// Healthy node and corrupted node pairs that check (b) did not demand a naming of, though
    /// the node was given the wrong checkpoint of the same inputs: it held the claim it differs
    /// from by half of the list or less (a difference is said instead), the wrong checkpoint came
    /// after the window left its memory, or the node's last claim of the window had other inputs.
    /// Each pair is counted once, in the first of the three it falls in.
    pub undecided: u64,
    pub late: u64,
    pub other_inputs: u64,
    /// What checks (f), (i) and (m) would have failed and did not, because a healthy node waited
    /// for its next read of the log after one that a disturbance left empty (`empty_read`): the
    /// restarted nodes, the runs and the windows.
    pub excused: [u64; 3],
    /// The windows check (m) gave the time of an older one that a disturbance left apart.
    pub healing: Healing,
    /// Those of them whose time is past the end of the run, by the liar and the window: they are
    /// asked in the run gone on with.
    pub heal_later: BTreeSet<(usize, u64)>,
    /// When check (i) asks for one record in the run gone on with, for a value of an old window that
    /// came too near the end of the run (`late_until`), in virtual ms; zero for a run it asked at
    /// its end. And the runs so asked and not asked, because such values went on coming.
    pub settle_later: u64,
    pub settled_later: (u64, u64),
    /// When the healthy nodes came to hold one record of every window, for a run that ended before
    /// (check (r)), in virtual ms; zero for a run that did not.
    pub healed_ms: u64,
    /// Members that sent different checkpoints to two healthy nodes and that check (e) asked
    /// nobody to expose: in no window could two that held the two claims talk while both had it
    /// in memory.
    pub never_met: u64,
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
    /// The longest a healthy node took to adopt a window past the time it held every summary, while
    /// a replay of its went on in the second lane, in virtual ms.
    pub replay_adopt_lag_ms: u64,
    /// The most bytes of its log a healthy node held at once (for a session and for a replay,
    /// and the records of a replay until the exchange), and the most bytes of its log one read.
    pub log_held_bytes: usize,
    pub log_read_bytes: u64,
    /// The most windows a node adopted again in one tick.
    pub replayed: u64,
    /// The most times a healthy node read its log in a run.
    pub log_reads: u64,
    /// The longest the healthy nodes took, while a member flooded, to hold one member set of a
    /// window after it was ready and the liar's last value for it had reached one of them, in
    /// virtual ms.
    pub flood_lag_ms: u64,
    /// The same, counted from the window being ready.
    pub flood_since_ready_ms: u64,
    /// Times a node said a member ran out of its budget (`Notice::Budget`).
    pub budget_notices: u64,
    /// Members that gave two healthy nodes different claims that were cut off from each other
    /// until the claims left their memory, and that check (q) asked a healthy node to say after
    /// the heal; the longest from the heal to the first saying, in virtual ms; and the audits of
    /// the run: those that ended, the bytes they sent and took in, and the most bytes the block
    /// digests of one node took.
    pub audited: u64,
    pub audit_said_ms: u64,
    pub audits: u64,
    pub audit_sent_bytes: u64,
    pub audit_received_bytes: u64,
    pub digest_bytes: usize,
}

/// What became of the windows check (m) gave the time of an older one that was still apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per run
pub struct Healing {
    /// Asked at the bound of the last disturbance before the window's own bound.
    pub asked: u64,
    /// Asked at a later one, for a disturbance that fell before the first was over.
    pub moved: u64,
    /// Asked in the run gone on with, for a time past the end of the run.
    pub later: u64,
    /// Not asked: the time is past the end of the run gone on with too, or of a run of another
    /// length, which is not gone on with.
    pub past_end: u64,
    /// Not asked: in the run gone on with the window is no longer one the check holds (the liar
    /// gave another value of it, or it waits for a read of the log that brought nothing).
    pub released: u64,
}

impl Healing {
    /// The sum of the counts of two runs.
    pub fn plus(self, other: Self) -> Self {
        Self {
            asked: self.asked + other.asked,
            moved: self.moved + other.moved,
            later: self.later + other.later,
            past_end: self.past_end + other.past_end,
            released: self.released + other.released,
        }
    }
}

fn fail(out: &mut Vec<Failure>, check: char, text: String) {
    if !out.iter().any(|f| f.check == check && f.text == text) {
        out.push(Failure { check, text });
    }
}

/// The nominal time (virtual ms) a window is ready at every node: its end, the late-arrival
/// allowance, the feed's delay and the clocks' skew.
pub fn nominal_ready_ms(first_window: u64, window: u64) -> u64 {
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
    /// Nodes whose disk or memory the plan flips: after a restart they may give a second claim
    /// of a window that contradicts the first, and a node then sets them aside.
    flipped: Vec<usize>,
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
        flipped: [plan.disk_flip_nodes(), plan.state_flip_nodes()].concat(),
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
        budget_notices: record
            .notices
            .iter()
            .filter(|(_, _, n)| matches!(n, Notice::Budget { .. }))
            .count() as u64,
        ..Stats::default()
    };
    check_a(&f, record, &mut out);
    let slow = plan
        .faults
        .iter()
        .filter_map(|fault| match fault {
            Fault::SlowDisk { latency_ms, .. } => Some(u64::from(*latency_ms)),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    check_b(
        (
            scenario.first_window(),
            plan.keep_windows(scenario.keep_windows()),
            TICK_MS + slow,
        ),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_c(scenario, plan, &f, record, &mut out);
    check_d(record, &mut out);
    check_e(
        (
            scenario.first_window(),
            plan.keep_windows(scenario.keep_windows()),
        ),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_f(plan, &f, record, &mut out, &mut stats);
    check_g(scenario.first_window(), &f, record, &mut out, &mut stats);
    check_h(
        scenario.first_window(),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_j::<S::E>(
        plan,
        (
            plan.keep_windows(scenario.keep_windows()),
            scenario.log_ceiling(plan.members),
        ),
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_k::<S::E>(&f, record, &mut out, &mut stats);
    check_l(&f, record, &mut out, &mut stats);
    check_m(
        (scenario.first_window(), None),
        (
            plan.keep_windows(scenario.keep_windows()),
            <S::E as Engine>::REPLAY_WINDOWS_PER_TICK,
        ),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_i(
        scenario.first_window(),
        (
            plan.keep_windows(scenario.keep_windows()),
            <S::E as Engine>::REPLAY_WINDOWS_PER_TICK,
        ),
        (plan, &f),
        record,
        &mut out,
        &mut stats,
    );
    check_n(
        scenario.first_window(),
        <S::E as Engine>::REPLAY_WINDOWS_PER_TICK,
        plan,
        &f,
        record,
        &mut out,
    );
    check_o(
        (
            scenario.first_window(),
            plan.keep_windows(scenario.keep_windows()),
        ),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_p(
        scenario.first_window(),
        plan.keep_windows(scenario.keep_windows()),
        &f,
        record,
        &mut out,
        &mut stats,
    );
    check_q(
        (
            scenario.first_window(),
            plan.keep_windows(scenario.keep_windows()),
        ),
        plan,
        &f,
        record,
        &mut out,
        &mut stats,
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
            Notice::Record { peer, window }
                if f.healthy.contains(node) && f.healthy.contains(peer) =>
            {
                fail(
                    out,
                    'a',
                    format!("healthy n{node} said at {time} ms that the record of healthy n{peer} is not what its summaries make (window {window})"),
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

/// The members a majority is counted of at the least: the list less those the plan makes lie,
/// whose claims a node may set aside (void, or proved to contradict: those that lie, and those
/// whose disk or memory is flipped, which give a second claim after a restart), so a count here is never
/// harder to meet than the node's own.
fn list_least(f: &Facts) -> usize {
    let mut out: Vec<usize> = [
        f.liars.clone(),
        f.accusable.clone(),
        f.voidable.clone(),
        f.equivocators.clone(),
        f.flipped.clone(),
        f.damaged.clone(),
    ]
    .concat();
    out.sort_unstable();
    out.dedup();
    f.members.saturating_sub(out.len())
}

fn same_inputs_as(a: &CheckpointBody, b: &CheckpointBody) -> bool {
    a.inputs == b.inputs && a.size == b.size && a.root == b.root && a.window == b.window
}

/// (b): a node is named only against a claim more than half of the list held among what the
/// nodes had published when it was named; and a corrupted node that gave a healthy node a wrong
/// checkpoint is named by that node within the bound when more than half of the list holds the
/// claim it differs from, and is at least said to disagree (`Split` or `Disagree`) when not.
fn check_b(
    (first_window, keep, slack): (u64, u64, u64),
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    check_b_namings(slack, plan, f, record, out);
    check_b_differences(first_window, keep, f, record, out, stats);
}

/// The namings of (b): each is made against a claim more than half of the list held.
fn check_b_namings(slack: u64, plan: &Plan, f: &Facts, record: &Record, out: &mut Vec<Failure>) {
    let list = list_least(f);
    for (time, node, notice) in &record.notices {
        let Notice::Compute {
            lane: LaneKind::Compare,
            window,
            member,
        } = notice
        else {
            continue;
        };
        if !f.equivocators.is_empty() || f.liars.contains(node) {
            continue;
        }
        // A member that sends different claims to different peers (it floods, or lies) is named
        // for what it sent a node, which the record of what it published does not hold.
        if f.accusable.contains(member) || f.voidable.contains(member) || f.liars.contains(member) {
            continue;
        }
        // A node's own claim counts from the moment it has it, which a slow disk can put long
        // before the record shows it (a claim of its own at any time counts), and the claims it
        // holds of the others may be of any version they published by then.
        let by = *time + slack;
        // The claim of the member that was named, in any form it had (it may be sent only after
        // a sync, a little after a node that holds it names it), and the nodes that held another
        // state of the same inputs, in any version published by then: more than half of the list
        // held one of them.
        let mut references: Vec<(&CheckpointBody, Option<[u8; 32]>)> = record
            .published
            .get(&(*member, LaneKind::Compare, *window))
            .into_iter()
            .flatten()
            .map(|t| (&t.body, Some(t.body.state)))
            .collect();
        if references.is_empty() || member == node {
            // A node names its own claim before it is sent or synced (a slow disk, or a stop
            // first), so what the record holds of it may be another, later claim: the claims the
            // others held are all there is to judge by.
            references.extend(
                (0..f.members)
                    .filter(|n| n != member)
                    .filter_map(|n| record.published.get(&(n, LaneKind::Compare, *window)))
                    .flatten()
                    .map(|p| (&p.body, None)),
            );
        }
        let right = references.iter().any(|(reference, state)| {
            let mut by_state: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
            for n in (0..f.members).filter(|n| n != member) {
                for p in record
                    .published
                    .get(&(n, LaneKind::Compare, *window))
                    .into_iter()
                    .flatten()
                    .filter(|p| (p.time <= by || n == *node) && same_inputs_as(&p.body, reference))
                    .filter(|p| state.is_none_or(|s| p.body.state != s))
                {
                    let holders = by_state.entry(p.body.state).or_default();
                    if !holders.contains(&n) {
                        holders.push(n);
                    }
                }
            }
            // A node that stops just after it names, to start again or for good, has its own claim in
            // memory only, which never reaches the record: it counts for the claim the others hold. So does one that
            // revises the window just after it names (a summary came late), whose claim is
            // replaced before its mark is on disk and is never sent (seed 26006951: named at the
            // adoption with three of four holding the claim, revised 17 ms later).
            let lost = plan.faults.iter().any(|fault| {
                matches!(*fault, Fault::Crash { node: n, at, .. } | Fault::Dead { node: n, at }
                    if n == *node && at >= *time && at <= by)
            }) || record.notices.iter().any(|(t, n, notice)| {
                n == node
                    && *t >= *time
                    && *t <= by
                    && matches!(notice, Notice::Revised { from, to, .. } if from <= window && window <= to)
            });
            by_state
                .values()
                .any(|h| (h.len() + usize::from(lost && !h.contains(node))) * 2 > list)
        });
        if !right {
            fail(
                out,
                'b',
                format!("n{node} named n{member} in comparison window {window} at {time} ms, where no claim of the same inputs had more than half of the {list} members behind it: a naming is made on a majority only"),
            );
        }
    }
}

/// The healthy nodes, each with a comparison window, that held two claims of their own inputs with
/// two nodes behind each and neither with more than half: a split, which that node is to say.
/// Counted from what the node had, as the namings are: its own claim and those that reached it
/// while the window was in its memory. Two wrong claims against two right ones are no split to
/// say when the second right one reached no healthy node in time (seed 27400564: its node was cut
/// off from all until the window had left memory, and the other, with one against two, said that
/// the claims disagree).
fn even_splits(
    (first_window, keep): (u64, u64),
    f: &Facts,
    record: &Record,
    windows: &[u64],
) -> Vec<(usize, u64)> {
    let list = list_least(f);
    let mut out = Vec::new();
    for w in windows {
        // A member a healthy node proved void for the window is no part of its count (the
        // naming rule), so its claim is no holder of a split here either (seed 18506037: the
        // claim of a member that gave two summaries made two against two, where the nodes
        // counted one against two and said they disagree).
        let counted: Vec<usize> = (0..f.members)
            .filter(|m| {
                !record.notices.iter().any(|(_, n, notice)| {
                    f.healthy.contains(n)
                        && matches!(notice, Notice::Voided { member, window } if member == m && window == w)
                })
            })
            .collect();
        let pubs = final_pubs(record, LaneKind::Compare, *w, &counted);
        let kept_until = kept_until_ms(first_window, keep, *w);
        for (h, own) in pubs.iter().filter(|(n, _)| f.healthy.contains(n)) {
            let held: Vec<CheckpointBody> = pubs
                .iter()
                .filter(|(n, p)| {
                    n == h
                        || (same_inputs_as(&p.body, &own.body)
                            && record
                                .received
                                .get(&(*n, LaneKind::Compare, *w))
                                .is_some_and(|got| {
                                    got.iter().any(|(to, b, _, at)| {
                                        to == h && *b == p.body && *at <= kept_until
                                    })
                                }))
                })
                .map(|(_, p)| p.body.clone())
                .collect();
            if majority_checkpoint(&held, list) == Majority::Split {
                out.push((*h, *w));
            }
        }
    }
    out
}

/// Until when a claim of the window counts for a node: the window is in its memory so long.
fn kept_until_ms(first_window: u64, keep: u64, window: u64) -> u64 {
    (window - first_window + 1 + keep) * (WINDOW_NS as u64 / 1_000_000)
}

/// The splits and the namings (b) demands: what is said or named of the claims that differ.
fn check_b_differences(
    first_window: u64,
    keep: u64,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let mut windows: Vec<u64> = record
        .published
        .keys()
        .filter(|(_, lane, _)| *lane == LaneKind::Compare)
        .map(|(_, _, w)| *w)
        .collect();
    windows.sort_unstable();
    windows.dedup();
    let splits = even_splits((first_window, keep), f, record, &windows);
    if !splits.is_empty() && f.equivocators.is_empty() {
        stats.splits += 1;
        // A node that named a member in the window had decided it with a claim another passed on,
        // which is not on the record of what reached it (seed 30000992); whether more than half
        // held that claim is for the namings above.
        for (h, w) in splits {
            let reported = record.notices.iter().any(|(_, node, n)| {
                *node == h
                    && matches!(n, Notice::Split { lane: LaneKind::Compare, window }
                        | Notice::Compute { lane: LaneKind::Compare, window, .. } if *window == w)
            });
            if !reported {
                fail(
                    out,
                    'b',
                    format!("n{h} held an even split of comparison window {w} and did not report a split"),
                );
            }
        }
    }
    // A corrupted node's wrong checkpoint that reached a healthy node whose own claim of the
    // window holds the same inputs: if more than half of the list hold the claim it differs
    // from, the node names it; if not, it says the claims disagree.
    let said = |h: &usize, w: u64| {
        record.notices.iter().any(|(_, node, n)| {
            node == h
                && matches!(n, Notice::Split { lane: LaneKind::Compare, window }
                    | Notice::Disagree { lane: LaneKind::Compare, window } if *window == w)
        })
    };
    let named_by = |h: &usize, m: usize| {
        record.notices.iter().any(|(_, node, n)| {
            node == h && matches!(n, Notice::Compute { member, lane: LaneKind::Compare, .. } if *member == m)
        })
    };
    let mut demanded: BTreeMap<(usize, usize), (u64, u64)> = BTreeMap::new();
    let mut undecided: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut late: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut other: BTreeSet<(usize, usize)> = BTreeSet::new();
    for w in windows {
        let healthy = final_pubs(record, LaneKind::Compare, w, &f.healthy);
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
            // A claim counts for a node only if it came while the window was in its memory.
            let kept_until = kept_until_ms(first_window, keep, w);
            for (h, own) in &healthy {
                let arrivals: Vec<u64> = record
                    .received
                    .get(&(*m, LaneKind::Compare, w))
                    .into_iter()
                    .flatten()
                    .filter(|(to, b, c, _)| to == h && *b == p.body && *c == p.cover)
                    .map(|(_, _, _, at)| *at)
                    .collect();
                if arrivals.is_empty() || own.body.state == p.body.state {
                    continue;
                }
                if !same_inputs_as(&own.body, &p.body) {
                    other.insert((*h, *m));
                    continue;
                }
                if arrivals.iter().all(|at| *at > kept_until) {
                    late.insert((*h, *m));
                    continue;
                }
                // The claims it holds of that window: its own, and those of the healthy nodes
                // that reached it while the window was in its memory (a claim that comes after
                // that, or never reaches it, is not one it can count).
                let mine = 1 + healthy
                    .iter()
                    .filter(|(n, _)| {
                        n != h
                            && record
                                .received
                                .get(&(*n, LaneKind::Compare, w))
                                .is_some_and(|got| {
                                    got.iter().any(|(to, b, _, at)| {
                                        to == h && same_claim(b, &own.body) && *at <= kept_until
                                    })
                                })
                    })
                    .count();
                if mine * 2 > f.members {
                    demanded
                        .entry((*h, *m))
                        .and_modify(|e| e.0 = e.0.min(p.time))
                        .or_insert((p.time, w));
                } else {
                    undecided.insert((*h, *m));
                    if f.equivocators.is_empty() && !said(h, w) && !named_by(h, *m) {
                        fail(
                            out,
                            'b',
                            format!("n{h} was given a wrong checkpoint of window {w} by n{m} and held by {mine} of {} members the claim it differs from, and said nothing of a disagreement", f.members),
                        );
                    }
                }
            }
        }
    }
    let apart = |set: &BTreeSet<(usize, usize)>, before: &[&BTreeSet<(usize, usize)>]| {
        set.iter()
            .filter(|pair| {
                !demanded.contains_key(*pair) && !before.iter().any(|b| b.contains(*pair))
            })
            .count() as u64
    };
    stats.undecided += apart(&undecided, &[]);
    stats.late += apart(&late, &[&undecided]);
    stats.other_inputs += apart(&other, &[&undecided, &late]);
    for ((h, m), (first_time, first_window)) in demanded {
        stats.demanded += 1;
        let named = record.notices.iter().find(|(_, node, n)| {
            *node == h && matches!(n, Notice::Compute { member, lane: LaneKind::Compare, .. } if *member == m)
        });
        let deadline = first_time.max(STOP_MS) + NAME_BOUND_MS;
        match named {
            None => fail(out, 'b', format!("n{h} never named n{m}, which gave it a wrong comparison state (first at window {first_window}, {first_time} ms) that more than half of the members held against")),
            Some((t, _, _)) if *t > deadline => fail(out, 'b', format!("n{h} named n{m} at {t} ms, after the bound of {deadline} ms")),
            Some((t, _, _)) => stats.named_after_ms.push(t.saturating_sub(first_time)),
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

/// Ticks the audit takes for one block whose claims differ: the ask for its heads, the peer's
/// read of its log and the answer, the node's read of its own, the ask for the whole claim and its
/// answer, each read of a range being one more tick for the sim's disk, and a tick between steps.
pub const AUDIT_BLOCK_TICKS: u64 = 8;

/// How long two nodes must be able to talk for a claim one holds to reach the other: a claim is
/// passed on each tick, a batch at a time, and asked for again when it is not answered.
const TALK_MS: u64 = 10_000;

/// Whether a plan lets `a` and `b` reach each other all through `from..to`: both up, on one side
/// of every partition, and with less than half of the messages between them lost.
fn can_talk(plan: &Plan, a: usize, b: usize, from: u64, to: u64) -> bool {
    !plan.faults.iter().any(|fault| {
        let (start, end) = match *fault {
            Fault::Partition {
                side,
                from: x,
                to: y,
            } if (side >> a & 1) != (side >> b & 1) => (x, y),
            Fault::Loss {
                scope,
                from: x,
                to: y,
                permille,
                ..
            } if scope.touches(a, b) && permille >= 500 => (x, y),
            Fault::Crash {
                node, at, down_ms, ..
            } if node == a || node == b => (at, at + down_ms),
            Fault::Dead { node, at } if node == a || node == b => (at, u64::MAX),
            _ => return false,
        };
        start < to && end > from
    })
}

/// Whether the claim `node` received at `at` (of `member`, in `lane`, with this `body`) is one a
/// crash of the node later took off its disk with the unsynced tail: the node then never held it,
/// could not pass it on, and nothing is expected of it (OA-NOD-021). A claim a crash kept is
/// held, and stays under the check.
fn lost_in_crash(
    record: &Record,
    node: usize,
    at: u64,
    (member, lane, body): (usize, LaneKind, &CheckpointBody),
) -> bool {
    let claim = Some((member, lane, body.window.number, body_hash(body)));
    record
        .dropped
        .iter()
        .any(|d| d.node == node && d.time >= at && d.claim == claim)
}

/// Whether `node` dropped the claim of `member` it was first handed, as it came.
fn refused(
    record: &Record,
    node: usize,
    (member, lane, body): (usize, LaneKind, &CheckpointBody),
) -> bool {
    record
        .refused
        .contains(&(node, member, lane, body.window.number, body_hash(body)))
}

/// (e): a node that gave two healthy nodes different checkpoints of one window with the same
/// cover is exposed by one of them, if the two could talk for `TALK_MS` after both had theirs
/// and while the window was in the memory of both (`keep` windows). Two that were cut off from
/// each other for longer hold the two claims in their logs and not in memory, and nothing
/// compares them (OA-NOD-025, L11).
fn check_e(
    (first, keep): (u64, u64),
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    for x in &f.equivocators {
        let (mut given, mut met) = (false, false);
        for ((_, lane, window), got) in record.received.iter().filter(|((from, _, _), _)| from == x)
        {
            // A liar may claim a window that is none of the run's.
            let Some(index) = window.checked_sub(first) else {
                continue;
            };
            let kept_until = index
                .saturating_add(1 + keep)
                .saturating_mul(WINDOW_NS as u64 / 1_000_000)
                .min(END_MS);
            let healthy: Vec<&Received> = got
                .iter()
                .filter(|(to, _, _, _)| f.healthy.contains(to))
                .collect();
            for (i, (t1, b1, c1, at1)) in healthy.iter().enumerate() {
                for (t2, b2, c2, at2) in healthy.iter().skip(i + 1) {
                    if t1 == t2
                        || b1 == b2
                        || c1 != c2
                        || lost_in_crash(record, *t1, *at1, (*x, *lane, b1))
                        || lost_in_crash(record, *t2, *at2, (*x, *lane, b2))
                    {
                        continue;
                    }
                    given = true;
                    let both = *at1.max(at2);
                    met |= (both..kept_until.saturating_sub(TALK_MS))
                        .step_by(1_000)
                        .any(|t| can_talk(plan, *t1, *t2, t, t + TALK_MS));
                }
            }
        }
        if !given {
            continue;
        }
        let exposed = record.notices.iter().any(|(_, node, n)| {
            f.healthy.contains(node)
                && matches!(n, Notice::Equivocation { member, .. } if member == x)
        });
        if exposed {
            stats.exposed += 1;
        } else if met {
            fail(out, 'e', format!("n{x} sent different checkpoints to two healthy nodes that could talk while they held them and no healthy node exposed it"));
        } else {
            stats.never_met += 1;
        }
    }
}

/// How long after two nodes that held different claims of a member can talk again (and after the
/// claims left their memory) a healthy node says the member equivocated, in virtual ms, for nodes
/// that keep `keep` windows, `gap` of them since they last talked: the time to talk (`TALK_MS`);
/// the wait for the block of the claims to leave memory, a block being `keep` windows; one ask
/// for digests and its answer; and for each block of the gap the ask for the heads of its claims
/// (the peer reads its log to answer, the node reads its own), the ask for the whole claim and its
/// answer, `AUDIT_BLOCK_TICKS` ticks, and a margin of three ticks and a second for the clocks.
pub fn audit_bound_ms(keep: u64, gap: u64) -> u64 {
    let window_ms = WINDOW_NS as u64 / 1_000_000;
    let blocks = gap.div_ceil(keep.max(1)) + 1;
    TALK_MS
        + keep * window_ms
        + (SEARCH_STEP_TICKS + 3 + AUDIT_BLOCK_TICKS * blocks) * TICK_MS
        + 1_000
}

/// (q): a member that gave two healthy nodes different claims of one window while they could not
/// talk, and that none of them exposed while it was in memory (check (e) counts it in
/// `never_met`), is said to have equivocated by a healthy node within `audit_bound_ms` of the
/// first time two of those nodes can talk for `TALK_MS` after the claims left their memory. A
/// cut-off that lasts to the end of the run, or that ends too near it for the bound, asks
/// nothing: the case the audit does not cover (OA-NOD-025, L11).
fn check_q(
    (first, keep): (u64, u64),
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let window_ms = WINDOW_NS as u64 / 1_000_000;
    for x in &f.equivocators {
        let (mut met, mut heal): (bool, Option<(u64, u64)>) = (false, None);
        for ((_, lane, window), got) in record.received.iter().filter(|((from, _, _), _)| from == x)
        {
            let Some(index) = window.checked_sub(first) else {
                continue;
            };
            let kept_until = index
                .saturating_add(1 + keep)
                .saturating_mul(window_ms)
                .min(END_MS);
            let healthy: Vec<&Received> = got
                .iter()
                .filter(|(to, _, _, _)| f.healthy.contains(to))
                .collect();
            for (i, (t1, b1, c1, at1)) in healthy.iter().enumerate() {
                for (t2, b2, c2, at2) in healthy.iter().skip(i + 1) {
                    if t1 == t2
                        || b1 == b2
                        || c1 != c2
                        || lost_in_crash(record, *t1, *at1, (*x, *lane, b1))
                        || lost_in_crash(record, *t2, *at2, (*x, *lane, b2))
                    {
                        continue;
                    }
                    // A claim the node dropped when it came (its window was out of the node's
                    // memory and no session held it, OA-NOD-042) is not held, and no pair of
                    // nodes holds two.
                    if refused(record, *t1, (*x, *lane, b1))
                        || refused(record, *t2, (*x, *lane, b2))
                    {
                        continue;
                    }
                    let both = *at1.max(at2);
                    met |= (both..kept_until.saturating_sub(TALK_MS))
                        .step_by(1_000)
                        .any(|t| can_talk(plan, *t1, *t2, t, t + TALK_MS));
                    let from = both.max(kept_until);
                    if let Some(t) = (from..END_MS)
                        .step_by(1_000)
                        .find(|t| can_talk(plan, *t1, *t2, *t, t + TALK_MS))
                    {
                        let gap = t.saturating_sub(both) / window_ms;
                        if heal.is_none_or(|(h, _)| t < h) {
                            heal = Some((t, gap));
                        }
                    }
                }
            }
        }
        let said = record
            .notices
            .iter()
            .filter(|(_, node, n)| {
                f.healthy.contains(node)
                    && matches!(n, Notice::Equivocation { member, .. } if member == x)
            })
            .map(|(t, _, _)| *t)
            .min();
        let (false, Some((healed, gap))) = (met, heal) else {
            continue;
        };
        let bound = healed + audit_bound_ms(keep, gap);
        if bound > FEED_END_MS {
            continue;
        }
        stats.audited += 1;
        match said {
            Some(t) => stats.audit_said_ms = stats.audit_said_ms.max(t.saturating_sub(healed)),
            None => fail(out, 'q', format!("n{x} gave two healthy nodes different checkpoints of one window while they could not talk, and no healthy node said it equivocated within {} ms of the nodes talking again at {healed} ms", audit_bound_ms(keep, gap))),
        }
        if said.is_some_and(|t| t > bound) {
            fail(out, 'q', format!("n{x} equivocated while two healthy nodes were cut off from each other; the first healthy node to say so did at {} ms, more than {} ms after the nodes talked again at {healed} ms", said.unwrap_or(0), audit_bound_ms(keep, gap)));
        }
    }
    for (stat, total) in [
        (
            &mut stats.audits,
            record.audit.iter().map(|a| a.audits).sum::<u64>(),
        ),
        (
            &mut stats.audit_sent_bytes,
            record.audit.iter().map(|a| a.sent).sum(),
        ),
        (
            &mut stats.audit_received_bytes,
            record.audit.iter().map(|a| a.received).sum(),
        ),
    ] {
        *stat = total;
    }
    stats.digest_bytes = record.digest_bytes.iter().copied().max().unwrap_or(0);
}

/// Whether the read of its log that `node` made at `t` brought something: from when the node asked
/// for the blocks until the read was over it went back to a window older than its memory
/// (`Notice::Gone`), with windows to replay or a member only. `t` is when the last block was in: the
/// blocks come one by one, and the first can bring what the node goes back for some ms before the
/// last (seeds 30501884 and 31306605). The node counts from when it asked, too
/// (`deep_gain_at_read`). The node itself forgives the member a read was for only when there was
/// something to replay (`settle_blame`), so it may wait after a read this counts as one that brought
/// something.
fn read_brought(record: &Record, node: usize, t: u64) -> bool {
    let until = t + (DEEP_TICKS + 2) * TICK_MS;
    let first = record
        .notices
        .iter()
        .find_map(|(at, n, notice)| match notice {
            Notice::Deep { from, .. } if *n == node && *at == t => Some(*from),
            _ => None,
        });
    let asked = record
        .reads_asked
        .iter()
        .rfind(|(at, n)| *n == node && *at <= t)
        .map_or(t, |(at, _)| *at);
    first.is_some_and(|_| {
        record.notices.iter().any(|(at, n, notice)| {
            *n == node && (asked..=until).contains(at) && matches!(notice, Notice::Gone { .. })
        })
    })
}

/// Whether `node` read its log at `t` in a disturbance and the read brought nothing. The next
/// read for the same member then waits out `REREAD_MS` (OA-NOD-023), and what only a read
/// settles waits with it.
fn empty_read(plan: &Plan, record: &Record, node: usize, t: u64) -> bool {
    disturbed(plan, t.saturating_sub(15_000), t + 1) && !read_brought(record, node, t)
}

/// The times at which `node` read its log.
fn reads_of(record: &Record, node: usize) -> impl Iterator<Item = u64> + '_ {
    record
        .notices
        .iter()
        .filter(move |(_, n, notice)| *n == node && matches!(notice, Notice::Deep { .. }))
        .map(|(t, _, _)| *t)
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

fn check_f(plan: &Plan, f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    for (node, restarted) in &record.restarts {
        // The run that began at this restart ends at the node's next restart, if it crashes again.
        let ends = record
            .restarts
            .iter()
            .find(|(n, t)| n == node && *t > *restarted)
            .map(|(_, t)| *t);
        let trusted = record.notices.iter().find(|(t, n, notice)| {
            n == node && *t >= *restarted && *notice == Notice::Phase(Phase::Trusted)
        });
        // A node that crashed again before it was trusted is held to the same at its next restart.
        if trusted.is_some_and(|(t, _, _)| ends.is_some_and(|end| *t >= end)) {
            continue;
        }
        let Some((trusted_at, _, _)) = trusted else {
            if f.corrupt.is_empty()
                && f.liars.is_empty()
                && f.damaged.is_empty()
                && f.dead.is_empty()
                && *restarted + 80_000 < FEED_END_MS
            {
                if waiting_on_a_read(plan, record, *node, *restarted) {
                    stats.excused[0] += 1;
                } else {
                    fail(
                        out,
                        'f',
                        format!(
                            "n{node} restarted at {restarted} ms and was not trusted by the end"
                        ),
                    );
                }
            }
            continue;
        };
        // The run that began at this restart: a crash after the trust can take a window the node
        // adopted before it, and the node adopts it again, so the last adoption of a window may
        // belong to a later run.
        let run_of = 2 + record
            .restarts
            .iter()
            .take_while(|r| **r != (*node, *restarted))
            .filter(|(n, _)| n == node)
            .count() as u32;
        let mut adopted: Vec<(u64, u64)> = record
            .adopts_run
            .range((*node, run_of, 0)..=(*node, run_of, u64::MAX))
            .filter(|(_, t)| **t >= *restarted && **t <= *trusted_at)
            .map(|((_, _, w), t)| (*w, *t))
            .collect();
        adopted.sort_unstable();
        let others: Vec<usize> = (0..f.members).filter(|m| m != node).collect();
        // The node counts matches window by window in order, and is trusted at the twelfth; the
        // windows it adopted after that, before the check reads the record, are no part of it.
        let (mut run, mut best) = (0u32, 0u32);
        for (w, _) in &adopted {
            // A window counts as matched when, among the checkpoints of the same inputs that the
            // node and its peers published, two peers agree and the node holds their state.
            // The node compares a checkpoint once it has made it, and one that a crash took, or whose
            // window left memory before the sync that lets it be sent, is sent to nobody: those it
            // held when it counted its matches count too.
            let sent = record.published.get(&(*node, LaneKind::Compare, *w));
            let unsent = record
                .held_at_match
                .get(&(*node, run_of, *w))
                .into_iter()
                .flatten();
            let matched = sent
                .into_iter()
                .flatten()
                .map(|p| &p.body)
                .chain(unsent)
                .any(|mine| {
                    let peers: Vec<CheckpointBody> = others
                        .iter()
                        .flat_map(|o| {
                            record
                                .published
                                .get(&(*o, LaneKind::Compare, *w))
                                .into_iter()
                                .flatten()
                                .filter(|p| compare(&p.body, mine) != Verdict::DataPath)
                                .map(|p| p.body.clone())
                        })
                        .collect();
                    peers.iter().any(|r| {
                        compare(r, mine) == Verdict::Agree
                            && peers.iter().filter(|p| p.state == r.state).count() >= 2
                    })
                });
            run = if matched { run + 1 } else { 0 };
            best = best.max(run);
        }
        if best < SHADOW_MATCHES {
            fail(
                out,
                'f',
                format!("n{node} restarted at {restarted} ms and was trusted at {trusted_at} ms after {best} matches in a row, not {SHADOW_MATCHES}"),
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
                let Majority::Decided(i) = majority_checkpoint(&bodies, f.members) else {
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
                            got.iter().any(|(to_, b, c, _)| {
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

/// When the node of an arrival was first handed the value in a form it may take: at `time`, when it
/// came, or, for a summary of more reports than a window holds, which every node refuses, with its
/// first header or proof, if one came.
fn takeable_at(
    record: &Record,
    arrival: &(usize, u64, [u8; 32], u32, usize),
    time: u64,
) -> Option<u64> {
    record.over_cap.get(arrival).copied().unwrap_or(Some(time))
}

/// The time the last value of `member` for `window` first reached one of the `healthy` nodes: for
/// each value (a summary, or a header or summary in a proof) the first time any of them was
/// handed it in a form it may take (`takeable_at`: in seed 31358051 a header 175 s after a summary that
/// every node refused), and of those the latest. Zero when none did.
pub fn last_new_value(record: &Record, member: usize, window: u64, healthy: &[usize]) -> u64 {
    let mut firsts: BTreeMap<([u8; 32], u32), u64> = BTreeMap::new();
    let low = (member, window, [0u8; 32], 0u32, 0usize);
    let high = (member, window, [0xffu8; 32], u32::MAX, usize::MAX);
    for (key, time) in record.arrivals.range(low..=high) {
        let (_, _, inputs, count, receiver) = key;
        let taken = takeable_at(record, key, *time);
        if let (true, Some(time)) = (healthy.contains(receiver), taken) {
            let first = firsts.entry((*inputs, *count)).or_insert(time);
            *first = (*first).min(time);
        }
    }
    firsts.values().copied().max().unwrap_or(0)
}

/// Whether the plan has a loss, delay, partition, crash or slow disk (or a lie that gives one
/// side a summary and the other another) at any time of `from..to`; a crash lasts until the node
/// has had `ADOPT_BOUND_MS` to adopt again.
fn disturbed(plan: &Plan, from: u64, to: u64) -> bool {
    plan.faults
        .iter()
        .filter_map(disturbance)
        .any(|(a, b)| a < to && b > from)
}

/// (m): while a member floods, the healthy nodes, which can talk to each other, reach the same
/// member set and the same comparison checkpoint for each window within `flood_lag_ms` of the
/// later of its being ready and the last value of the liar for it first reaching a healthy node,
/// and a node that computes wrong is named where the naming rule allows. A window
/// is held to it when nothing else disturbs the network around it: no loss, delay, partition,
/// crash or slow disk from 15 s before it is ready to the end of the bound. With `only`, the run is
/// one gone on with (`check_m_later`) and nothing but those windows is asked.
fn check_m(
    (first, only): (u64, Option<&BTreeSet<(usize, u64)>>),
    (keep, replay): (u64, u64),
    plan: &Plan,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let lag = flood_lag_ms(keep, replay);
    let disturbed = |from: u64, to: u64| disturbed(plan, from, to);
    let logs: Vec<(usize, Adopted)> = f
        .healthy
        .iter()
        .filter_map(|n| record.disks.get(*n).map(|(log, _)| (*n, adopted_in(log))))
        .collect();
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
        let mut latest_value = 0;
        let mut allowed: BTreeSet<u64> = BTreeSet::new();
        for w in first..first + REQUIRED_WINDOWS {
            let ready = nominal_ready_ms(first, w);
            // The bound runs from the later of the window being ready and the last value of the
            // liar (a summary, or a header or summary in a proof) to first reach a healthy node,
            // for this window or any before it, since the checkpoint of a window covers all of
            // them: what the liar chooses to release late is its own doing, and a copy of a value
            // a healthy node already had does not move it.
            latest_value = latest_value.max(last_new_value(record, liar, w, &healthy));
            let base = ready.max(latest_value);
            let left_out = only.is_some_and(|only| !only.contains(&(liar, w)));
            // A value for a window older than the snapshots held has a node go back to the start
            // of the lane (a deep revision), and the next revision waits out the replay of all
            // those windows, not only of the `keep` the bound counts. The wait of the largest
            // revision a healthy node began in the bound is what is added to it. A revision is
            // said when it ends, as many ticks after it began as its windows take at the rate of
            // the replay.
            let waits = |until: u64| {
                record
                    .notices
                    .iter()
                    .filter(|(t, n, _)| *t >= base && healthy.contains(n))
                    .filter_map(|(t, _, notice)| match notice {
                        Notice::Revised { replayed, .. } => {
                            Some((*t, replayed.div_ceil(replay.max(1))))
                        }
                        _ => None,
                    })
                    .filter(|(t, ticks)| t.saturating_sub(ticks * TICK_MS) <= until)
                    .map(|(_, ticks)| ticks)
                    .max()
                    .unwrap_or(0)
            };
            let extra = waits(base + lag).saturating_sub(keep.div_ceil(replay.max(1))) * TICK_MS;
            let by = base + lag + extra;
            // A log read that a disturbance left empty is not made again for `REREAD_MS`
            // (OA-NOD-023): a difference only that read could settle is not held to the bound
            // until the wait is over.
            let waiting = healthy.iter().any(|n| {
                reads_of(record, *n).any(|t| {
                    t + REREAD_MS > ready.saturating_sub(15_000)
                        && t <= by
                        && empty_read(plan, record, *n, t)
                })
            });
            if ready < from + 5_000 || by > to || disturbed(ready.saturating_sub(15_000), by) {
                continue;
            }
            // What each healthy node had published by then: its largest set.
            let pubs: Vec<(usize, &Pub)> = healthy
                .iter()
                .filter_map(|n| largest_by(record, *n, w, by).map(|p| (*n, p)))
                .collect();
            let apart = pubs.first().is_some_and(|(_, reference)| {
                pubs.iter().any(|(_, p)| {
                    p.cover != reference.cover || !same_claim(&p.body, &reference.body)
                })
            });
            if waiting && (apart || pubs.len() < healthy.len()) {
                stats.excused[2] += u64::from(!left_out);
                continue;
            }
            // The checkpoint of a window covers every window before it: with one of a disturbance
            // still to be settled the window has until the bound of that one.
            let healing = (apart && !records_equal_by(record, &logs, first, w, by))
                .then(|| {
                    healing_until(
                        plan,
                        record,
                        &healthy,
                        (first, w, by),
                        (lag, replay),
                        &allowed,
                    )
                })
                .flatten();
            if let Some((until, moved)) = healing {
                allowed.insert(w);
                if left_out {
                    continue;
                }
                let of = (first, w, keep);
                if let Some(why) =
                    ask_healing(plan, record, (liar, &healthy), of, (until, moved), stats)
                {
                    fail(out, 'm', format!("{why} by {until} ms, the bound of the disturbance that left a window before {w} apart, while n{liar} floods in {from}..{to} ms"));
                }
                continue;
            }
            if left_out {
                continue;
            }
            for h in &healthy {
                if !pubs.iter().any(|(n, _)| n == h) {
                    fail(out, 'm', format!("healthy n{h} had published no checkpoint of window {w} by {by} ms, {lag} ms after it was ready and the last value of the liar for it had come, while n{liar} floods in {from}..{to} ms"));
                }
            }
            if let Some((first_node, reference)) = pubs.first() {
                let in_logs = apart && records_equal_by(record, &logs, first, w, by);
                for (n, p) in &pubs {
                    if (p.cover != reference.cover || !same_claim(&p.body, &reference.body))
                        && !in_logs
                    {
                        fail(out, 'm', format!("healthy n{n} and n{first_node} did not hold the same member set and checkpoint of window {w} by {by} ms, {lag} ms after it was ready and the last value of the liar for it had come, while n{liar} floods in {from}..{to} ms"));
                    }
                }
                let agreed = pubs
                    .iter()
                    .filter_map(|(_, p)| (p.cover == reference.cover).then_some(p.time))
                    .max()
                    .unwrap_or(0);
                stats.flood_lag_ms = stats.flood_lag_ms.max(agreed.saturating_sub(base));
                stats.flood_since_ready_ms =
                    stats.flood_since_ready_ms.max(agreed.saturating_sub(ready));
            }
        }
        if only.is_some() {
            continue;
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
                lag: FLOOD_NAME_LAG_MS,
                what: "while a member floods",
                crashed: &crashed,
            },
            f,
            record,
            out,
        );
    }
}

/// The checkpoint of the largest set of a window that a node had published in the comparison lane
/// by `t`.
fn largest_by(record: &Record, node: usize, window: u64, t: u64) -> Option<&Pub> {
    record
        .published
        .get(&(node, LaneKind::Compare, window))?
        .iter()
        .filter(|p| p.time <= t)
        .max_by_key(|p| (p.cover.weight(), p.time))
}

/// Asks for the record through window `w` at `until`, the time `healing_until` gave it, if the run
/// goes on so long, and counts it; why it fails, if it does.
fn ask_healing(
    plan: &Plan,
    record: &Record,
    (liar, healthy): (usize, &[usize]),
    (first, w, keep): (u64, u64, u64),
    (until, moved): (u64, bool),
    stats: &mut Stats,
) -> Option<String> {
    let (end, _) = plan.end_ms();
    if until > end {
        if end == END_MS && until <= SETTLE_END_MS {
            stats.heal_later.insert((liar, w));
        } else {
            stats.healing.past_end += 1;
        }
        return None;
    }
    if moved {
        stats.healing.moved += 1;
    } else {
        stats.healing.asked += 1;
    }
    not_healed(record, healthy, (first, w, keep), until)
}

/// (m) of the windows in `later`, whose time (`healing_until`) was past the end of the run, in the
/// same run gone on with: what they fail, and what became of them.
pub fn check_m_later<S: Scenario>(
    scenario: &S,
    longer: &Plan,
    record: &Record,
    later: &BTreeSet<(usize, u64)>,
) -> (Vec<Failure>, Healing) {
    let mut out = Vec::new();
    let mut stats = Stats::default();
    check_m(
        (scenario.first_window(), Some(later)),
        (
            longer.keep_windows(scenario.keep_windows()),
            <S::E as Engine>::REPLAY_WINDOWS_PER_TICK,
        ),
        longer,
        &facts(longer, record),
        record,
        &mut out,
        &mut stats,
    );
    let asked = stats.healing.asked + stats.healing.moved;
    let healing = Healing {
        later: asked,
        past_end: stats.healing.past_end,
        released: (later.len() as u64).saturating_sub(asked + stats.healing.past_end),
        ..Healing::default()
    };
    (out, healing)
}

/// Why the healthy nodes were not of one record through window `w` at `until`, if they were not:
/// what they held of a window up to it, no checkpoint of it published, or two that differ. A
/// window that left a node's memory before the last change to the record through it is not
/// published again, so the checkpoints are compared for the nodes that had it in memory then; what
/// all of them held is compared whatever its age.
fn not_healed(
    record: &Record,
    healthy: &[usize],
    (first, w, keep): (u64, u64, u64),
    until: u64,
) -> Option<String> {
    if (first..=w).any(|v| apart_at(record, healthy, v, until)) {
        return Some(format!(
            "healthy nodes did not hold the same members and reports in every window up to {w}"
        ));
    }
    let mut last: Option<(usize, &Pub)> = None;
    for n in healthy {
        let Some(published) = largest_by(record, *n, w, until) else {
            return Some(format!(
                "healthy n{n} had published no checkpoint of window {w}"
            ));
        };
        let changed = (first..=w)
            .filter_map(|v| record.held_sets.get(&(*n, v)))
            .flatten()
            .map(|(t, _)| *t)
            .filter(|t| *t <= until)
            .max()
            .unwrap_or(0);
        // The checkpoint is sent after a sync, for which a tick is more than enough.
        let sent = changed + TICK_MS;
        let dropped = record.adopts.get(&(*n, w + keep));
        if sent > until || dropped.is_some_and(|t| *t <= sent) {
            continue;
        }
        if let Some((m, other)) = last {
            if published.cover != other.cover || !same_claim(&published.body, &other.body) {
                return Some(format!(
                    "healthy n{n} and n{m} had not published the same checkpoint of window {w}"
                ));
            }
        }
        last = Some((*n, published));
    }
    None
}

/// What a node held of a window at `t`, as its log said it then.
fn held_at(record: &Record, node: usize, window: u64, t: u64) -> Option<Held> {
    record
        .held_sets
        .get(&(node, window))
        .and_then(|v| v.iter().rev().find(|(at, _)| *at <= t))
        .and_then(|(_, held)| *held)
}

/// Whether two of the nodes held different members or reports of a window at `t`, or one held it
/// and another did not.
fn apart_at(record: &Record, nodes: &[usize], window: u64, t: u64) -> bool {
    let mut held = nodes.iter().map(|n| held_at(record, *n, window, t));
    let first = held.next().flatten();
    held.any(|h| h != first)
}

/// The time by which the healthy nodes hold one record through window `w`, which they do not at
/// `by`, when what is left to settle is older: a window before `w` that a disturbance fell on (or
/// that was given this time itself, `allowed`) is apart at `by`. The time is the bound of check
/// (n) after the last disturbance that ended by then, and, when another falls before that time,
/// the same bound after that one (the second value says so). None when no such window is
/// apart, or when that time is not after `by`: then the bound of `w` itself stands.
fn healing_until(
    plan: &Plan,
    record: &Record,
    healthy: &[usize],
    (first, w, by): (u64, u64, u64),
    (lag, replay): (u64, u64),
    allowed: &BTreeSet<u64>,
) -> Option<(u64, bool)> {
    let older = (first..w).any(|v| {
        let ready = nominal_ready_ms(first, v);
        apart_at(record, healthy, v, by)
            && (allowed.contains(&v) || disturbed(plan, ready.saturating_sub(15_000), ready + lag))
    });
    if !older {
        return None;
    }
    let spans: Vec<(u64, u64)> = plan.faults.iter().filter_map(disturbance).collect();
    let bound = |last: u64| last.saturating_add(heal_bound_ms(last, replay));
    let ended = spans.iter().map(|(_, to)| *to).filter(|to| *to <= by);
    let mut until = Some(bound(ended.max()?)).filter(|until| *until > by)?;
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

/// (j): what a member can make a healthy node write or hold is bounded: its log, at the end of
/// the run, is below the scenario's ceiling (`LOG_CEILING` for the toy) however a liar floods it, and the bytes it holds of what
/// one member made it keep are within what a bucket of summaries and one of proofs let in over the
/// run, each its burst and a refill for each tick: a window is charged once, whichever of the two
/// buckets of summaries it is charged to.
fn check_j<E: Engine>(
    plan: &Plan,
    (keep, log_ceiling): (u64, usize),
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    let (burst, refill) = summary_budget(E::MAX_ITEMS, keep);
    // A node keeps one summary of the member for a window and one proof against it, and the windows
    // it takes them for are those it holds at its start and ahead, which are a burst, and one more each
    // window period, which is the refill: so a burst and a refill for each tick of the run, once for
    // the summaries, whichever of their two buckets each is charged to, and once for the proofs. The
    // run a tenth longer for the clocks' drift.
    let ticks = usize::try_from(plan.end_ms().0 / 1_000).unwrap_or(usize::MAX) / 10 * 11;
    let ceiling = 2 * (burst + refill * ticks);
    // The log grows with the run, and the ceiling with it: the scenario's is for a run of `END_MS`.
    let ceiling_log =
        log_ceiling * usize::try_from(plan.end_ms().0 / (END_MS / 10)).unwrap_or(10) / 10;
    for n in &f.healthy {
        let len = record.disks.get(*n).map_or(0, |(log, _)| log.len());
        stats.log_bytes = stats.log_bytes.max(len);
        if len > ceiling_log {
            fail(
                out,
                'j',
                format!(
                    "healthy n{n} wrote {len} bytes to its log, above the ceiling of {ceiling_log}"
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

/// The windows each node adopted again in each tick of its own, as (node, restarts of the node
/// before, tick, windows): the slices of a revision in a second lane, and revisions of few windows
/// done at once.
fn replays_of(record: &Record, node: usize) -> BTreeMap<(usize, u64), u64> {
    let mut ticks: BTreeMap<(usize, u64), u64> = BTreeMap::new();
    for (time, n, notice) in &record.notices {
        if let Notice::Replay { tick, windows } = notice {
            if *n == node {
                let lives = record
                    .restarts
                    .iter()
                    .filter(|(r, at)| *r == node && at <= time)
                    .count();
                *ticks.entry((lives, *tick)).or_insert(0) += windows;
            }
        }
    }
    ticks
}

/// (k): in no tick does a node adopt again more windows than the replay budget of the engine
/// gives a tick. A revision of more windows goes on over the ticks, in a second lane.
fn check_k<E: Engine>(f: &Facts, record: &Record, out: &mut Vec<Failure>, stats: &mut Stats) {
    let bound = E::REPLAY_WINDOWS_PER_TICK;
    for node in 0..f.members {
        for ((life, tick), windows) in replays_of(record, node) {
            stats.replayed = stats.replayed.max(windows);
            if windows > bound {
                fail(
                    out,
                    'k',
                    format!("n{node} adopted {windows} windows again in tick {tick} of its life {life}; the replay budget allows {bound} a tick"),
                );
            }
        }
    }
}

/// The spans in which a node had a replay going on in its second lane, as (from, to): from the
/// first slice to the exchange (the revision it ends in), or to the restart that dropped it. A
/// revision of no more windows than the replay rate is made at once in the first lane, in one
/// tick, and says its replay and its revision at the same time: that is no span (seed 18500157
/// with the regional engine counted each such revision as a replay going on, and a window late
/// for a flood as late for it).
fn replay_spans(record: &Record, node: usize) -> Vec<(u64, u64)> {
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
/// when it first arrives.
fn expected_adoption_ms(
    plan: &Plan,
    record: &Record,
    (members, keep): (usize, u64),
    node: usize,
    window: u64,
    ready: u64,
) -> u64 {
    let absent = ready + ABSENT_NS / 1_000_000;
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
            Some(at) if out_of_budget(record, keep, node, m, at.min(absent)) => {
                record.kept.get(&(node, m, window)).copied()
            }
            _ => first,
        };
        match first {
            Some(time) => latest = latest.max(time),
            None => return absent,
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
/// `PROMPT_MS` of when it would have without one (`expected_adoption_ms`). A window in a
/// disturbance is left out, as in (m), and so is one at a node that is down or has a slow disk or
/// feed.
fn check_o(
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
        for w in first..first + REQUIRED_WINDOWS {
            let ready = nominal_ready_ms(first, w);
            let expected = expected_adoption_ms(plan, record, (f.members, keep), *h, w, ready);
            let by = expected + PROMPT_MS;
            if !spans.iter().any(|(from, to)| *from < by && *to > ready)
                || disturbed(plan, ready.saturating_sub(5_000), by)
            {
                continue;
            }
            match record.adopts.get(&(*h, w)) {
                None => fail(out, 'o', format!("n{h} did not adopt window {w} (ready by {ready} ms) while a replay of its went on")),
                Some(t) => {
                    stats.replay_adopt_lag_ms = stats.replay_adopt_lag_ms.max(t.saturating_sub(expected));
                    if *t > by {
                        fail(out, 'o', format!("n{h} adopted window {w} at {t} ms, {} ms after the {expected} ms it had every summary or had waited for them, while a replay of its went on; the bound is {PROMPT_MS} ms", t - expected));
                    }
                }
            }
        }
    }
}

/// The block of windows a window is in, as the machine counts them: `keep` windows from the first.
fn block_of(first: u64, keep: u64, window: u64) -> u64 {
    window.saturating_sub(first) / keep.max(1)
}

/// The bytes of each block of a log, and the largest frame of it, as its frames say.
fn log_blocks(first: u64, keep: u64, log: &[u8]) -> (BTreeMap<u64, u64>, u64) {
    let (payloads, _, _) = frames(log);
    let mut blocks: BTreeMap<u64, u64> = BTreeMap::new();
    let mut largest = 0;
    for payload in payloads {
        let size = (payload.len() + FRAME_OVERHEAD) as u64;
        largest = largest.max(size);
        if let Some((window, false)) = frame_window(payload) {
            if window >= first {
                *blocks.entry(block_of(first, keep, window)).or_insert(0) += size;
            }
        }
    }
    (blocks, largest)
}

/// (p): what a healthy node holds of its log at once, and how much of it a run reads, stay under
/// what its blocks allow. With `B` the most bytes any block of its log takes (a block is `keep`
/// windows) and `F` the largest frame of it, a node holds at most `SESSION_BLOCKS * B` for a
/// session and `REPLAY_BLOCKS * B` for a replay, and the records of a revision it has not yet
/// exchanged (one for a window at most, which the world checks as they are held) take at most
/// `F` for each window the replay had adopted again, where `F` is the larger of the largest
/// frame of the log and the largest record held (a replay that never ended wrote none). It reads
/// at most `SESSION_READS * B` for each session it held (one more may have been cut short)
/// and, for each replay, `B` for each `keep` windows of it and two more. The log a node reads to
/// start is not counted: it is all in memory until the first pruning.
fn check_p(
    first: u64,
    keep: u64,
    f: &Facts,
    record: &Record,
    out: &mut Vec<Failure>,
    stats: &mut Stats,
) {
    for h in &f.healthy {
        let Some((log, _)) = record.disks.get(*h) else {
            continue;
        };
        let (blocks, largest) = log_blocks(first, keep, log);
        let block = blocks.values().copied().max().unwrap_or(0);
        let (session, replay, pending) = record.log_held.get(*h).copied().unwrap_or((0, 0, 0));
        let read = record.log_read.get(*h).copied().unwrap_or(0);
        stats.log_held_bytes = stats.log_held_bytes.max(session + replay + pending);
        stats.log_read_bytes = stats.log_read_bytes.max(read);
        let (mut sessions, mut windows, mut replays, mut most) = (0u64, 0u64, 0u64, 0u64);
        for (_, n, notice) in &record.notices {
            if n != h {
                continue;
            }
            match notice {
                Notice::Deep { .. } => sessions += 1,
                Notice::Replay { windows: w, .. } => windows += w,
                Notice::Revised { replayed, .. } => most = most.max(*replayed),
                _ => {}
            }
        }
        replays += replay_spans(record, *h).len() as u64;
        let session_bound = SESSION_BLOCKS * block;
        let replay_bound = REPLAY_BLOCKS * block;
        let (done, held_largest, over) =
            record.log_pending.get(*h).copied().unwrap_or((0, 0, false));
        let largest = largest.max(held_largest as u64);
        let most = most.max(done as u64);
        let pending_bound = most * largest;
        let read_bound =
            ((sessions + 1) * SESSION_READS + windows.div_ceil(keep.max(1)) + 2 * replays) * block;
        if session as u64 > session_bound {
            fail(out, 'p', format!("n{h} held {session} bytes of its log for a session; {SESSION_BLOCKS} blocks of at most {block} bytes allow {session_bound}"));
        }
        if replay as u64 > replay_bound {
            fail(out, 'p', format!("n{h} held {replay} bytes of its log for a replay; {REPLAY_BLOCKS} blocks of at most {block} bytes allow {replay_bound}"));
        }
        if pending as u64 > pending_bound {
            fail(out, 'p', format!("n{h} held {pending} bytes of the records of a revision; {most} windows of at most {largest} bytes allow {pending_bound}"));
        }
        if over {
            fail(out, 'p', format!("n{h} held more records of a revision than the windows its replay had adopted again"));
        }
        if read > read_bound {
            fail(out, 'p', format!("n{h} read {read} bytes of its log in {sessions} sessions and {replays} replays of {windows} windows; blocks of at most {block} bytes allow {read_bound}"));
        }
    }
}

/// (l): a healthy node does not read its log a second time, for the same member, within
/// `REREAD_MS` of a read that brought nothing (`read_brought`).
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
        for (i, (t1, asked, life)) in reads.iter().enumerate() {
            if read_brought(record, *node, *t1) {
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
/// every window within the bound: the windows every node still holds in memory, the last `keep`
/// each adopted (an older window is not published again after a revision, and a checkpoint of a
/// later window covers it; a node that adopted one window more has dropped one more).
fn check_i(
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
    // After a read that a disturbance left empty the next waits out `REREAD_MS` (OA-NOD-023). When
    // that next read brings its revision with less of the run left than the replay of the windows
    // takes, the sets are still on their way to one at the end: that is counted and not a failure.
    let on_its_way = f.healthy.iter().any(|n| {
        reads_of(record, *n).any(|late| {
            late + 40_000 > END_MS
                && revisions_of(record, *n)
                    .iter()
                    .any(|(r, _, _)| *r >= late && *r <= late + 5_000)
                && reads_of(record, *n)
                    .any(|t| t + REREAD_MS <= late && empty_read(plan, record, *n, t))
        })
    });
    if found.is_empty() {
        return;
    }
    // A member that lies may give a value of an old window near the end of the run. The nodes have
    // the bound of that value to come to one record, and are asked then, in the run gone on with.
    let late = late_until(first, (keep, replay), f, record, END_MS);
    if on_its_way {
        stats.excused[1] += 1;
    } else if let Some(until) = late.filter(|until| *until > END_MS && plan.end_ms().0 == END_MS) {
        stats.settle_later = until;
        out.extend(same_inputs);
    } else {
        out.extend(found);
    }
}

/// How long the healthy nodes may take to hold one record after a value of a window older than their
/// memory first reached one of them at `t`, in virtual ms, for a node that replays `replay`
/// windows a tick: such a window is in the log only, so the node may first have to see out a session
/// that has just begun and the wait after it (`DEEP_TICKS` and `DEEP_COOLDOWN`), then waits
/// for the reports the value lists (`ABSENT_NS`), sees out a replay of all the windows there are
/// that began just before, and makes its own; and three ticks and 1 s for the clocks, as in
/// `flood_lag_ms`.
pub fn late_value_ms(t: u64, replay: u64) -> u64 {
    let windows = t / (WINDOW_NS as u64 / 1_000_000) + 1;
    (DEEP_TICKS + DEEP_COOLDOWN + 2 * windows.div_ceil(replay.max(1)) + 3) * TICK_MS
        + ABSENT_NS / 1_000_000
        + 1_000
}

/// The time by which the healthy nodes hold one record, when every window they hold apart at `t` had
/// a value of a liar come to one of them late, after it had left that node's memory, and the time a node
/// has for the last such value (`late_value_ms`) is not over at `t`. A value comes when it is in a
/// form a node may take (`takeable_at`), as in check (m). None when they hold a window apart for
/// which that is not so.
fn late_until(
    first: u64,
    (keep, replay): (u64, u64),
    f: &Facts,
    record: &Record,
    t: u64,
) -> Option<u64> {
    let healthy = &f.healthy;
    let mut until = None;
    for w in (first..first + REQUIRED_WINDOWS).filter(|w| apart_at(record, healthy, *w, t)) {
        // The first time each value of a liar for the window reached a healthy node in a form it may
        // take, and the node.
        let mut firsts: BTreeMap<(usize, [u8; 32], u32), (u64, usize)> = BTreeMap::new();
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
            .into_values()
            .filter(|(at, node)| {
                *at <= t
                    && record
                        .adopts
                        .get(&(*node, w + keep))
                        .is_some_and(|left| left <= at)
            })
            .map(|(at, _)| at + late_value_ms(at, replay))
            .max()
            .filter(|bound| *bound >= t)?;
        until = until.max(Some(late));
    }
    until
}

/// (i) at `until`, the time a value that came late gives the nodes (`late_until`), in the run gone on
/// with: every window the check asks about is the same at all of them by then, or by the time of
/// a value that came later still. Whether it could be asked, and what it fails.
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
    while let Some(next) = late_until(first, rates, &f, record, until).filter(|next| *next > until)
    {
        until = next;
    }
    if until > longer.end_ms().0 {
        return (false, None);
    }
    let apart = (first..first + REQUIRED_WINDOWS).find(|w| apart_at(record, &f.healthy, *w, until));
    if apart.is_none() && !agreed_by(record, &f.healthy, first, until) {
        let text = format!("healthy nodes published no checkpoint that is the same at all of them by {until} ms, the bound of a value of an old window that came late");
        return (true, Some(Failure { check: 'i', text }));
    }
    let failure = apart.map(|w| Failure {
        check: 'i',
        text: format!("healthy nodes hold different members or reports of window {w} at {until} ms, the bound of a value of an old window that came late"),
    });
    (true, failure)
}

/// The cell of a window a node adopted and a hash of its reports.
pub type Held = (Cell, u64);

/// What a node held of a window from a time on, or that it held nothing.
pub type HeldFrom = (u64, Option<Held>);

/// What a node holds of each window it adopted, the last time it did.
pub type Adopted = BTreeMap<u64, Held>;

/// (r): the first window of the usual length of a run of which two healthy nodes hold different
/// members or different reports at the end of this one, and the two nodes. Checks (i) and (n) do
/// not ask this: the first sees only the windows in memory, and the second stops at the first
/// window of which the members differ.
pub fn records_apart(first: u64, plan: &Plan, record: &Record) -> Option<(u64, usize, usize)> {
    let healthy = facts(plan, record).healthy;
    let logs: Vec<(usize, Adopted)> = healthy
        .iter()
        .filter_map(|n| record.disks.get(*n).map(|(log, _)| (*n, adopted_in(log))))
        .collect();
    let (a, reference) = logs.first()?;
    (first..first + REQUIRED_WINDOWS).find_map(|w| {
        logs.iter()
            .find(|(_, log)| log.get(&w) != reference.get(&w))
            .map(|(b, _)| (w, *a, *b))
    })
}

/// Whether the nodes had all published the same checkpoint of one window after the usual length
/// of a run by `until`. The sets of their logs may be the same and their records not; a record is
/// of every window before it, so one such checkpoint is enough to show they are.
fn agreed_by(record: &Record, nodes: &[usize], first: u64, until: u64) -> bool {
    let ready = |w: &u64| nominal_ready_ms(first, *w) <= until;
    (first + REQUIRED_WINDOWS..).take_while(ready).any(|w| {
        let mut claims = nodes.iter().map(|n| largest_by(record, *n, w, until));
        let Some(Some(one)) = claims.next() else {
            return false;
        };
        claims.all(|c| c.is_some_and(|c| c.cover == one.cover && same_claim(&c.body, &one.body)))
    })
}

/// (r) of the run gone on with: what keeps the healthy nodes apart at its end, if anything does.
/// The same sets in the logs are not enough, their records must be the same too (`agreed_by`).
pub fn check_r_later(first: u64, longer: &Plan, record: &Record) -> Option<Failure> {
    let text = match records_apart(first, longer, record) {
        Some((window, a, b)) => format!("healthy n{a} and n{b} hold different members or reports of window {window} at the end and still do at {SETTLE_END_MS} ms, in the same run gone on with"),
        None if agreed_by(record, &facts(longer, record).healthy, first, SETTLE_END_MS) => return None,
        None => format!("healthy nodes were apart at the end, hold the same members and reports at {SETTLE_END_MS} ms, in the same run gone on with, and published no checkpoint that is the same at all of them"),
    };
    Some(Failure { check: 'r', text })
}

/// The time from which on the healthy nodes held one record of every window that check (r) asks
/// about, in a run that ended with one, as their logs said it.
pub fn healed_at(first: u64, plan: &Plan, record: &Record) -> u64 {
    let healthy = facts(plan, record).healthy;
    let windows = first..first + REQUIRED_WINDOWS;
    let mut times: Vec<u64> = record
        .held_sets
        .iter()
        .filter(|((n, w), _)| healthy.contains(n) && windows.contains(w))
        .flat_map(|(_, held)| held.iter().map(|(t, _)| *t))
        .collect();
    times.sort_unstable();
    times.dedup();
    let mut healed = 0;
    for t in times.into_iter().rev() {
        if windows.clone().any(|w| apart_at(record, &healthy, w, t)) {
            break;
        }
        healed = t;
    }
    healed
}

/// Whether the healthy nodes of `logs` held the same records through window `w` at `by`, as their
/// logs say: the same members and reports in every window from the first to `w`, at the end of
/// the run, and no revision of any of them after `by`. A window revised after it left a node's
/// memory is not published again (no peer would take a claim of it), so this is how check (m)
/// sees that the nodes came to one set of it; the record of a node carries every window before
/// it, so the windows before `w` are asked too.
fn records_equal_by(
    record: &Record,
    logs: &[(usize, Adopted)],
    first: u64,
    w: u64,
    by: u64,
) -> bool {
    let Some((_, reference)) = logs.first() else {
        return false;
    };
    let same = logs.iter().all(|(_, log)| {
        (first..=w).all(|window| {
            let (a, b) = (log.get(&window), reference.get(&window));
            a.is_some() && a == b
        })
    });
    let settled = record.notices.iter().all(|(t, n, notice)| {
        !logs.iter().any(|(h, _)| h == n)
            || !matches!(notice, Notice::Revised { from, .. } if *from <= w)
            || *t <= by
    });
    let adopted = logs
        .iter()
        .all(|(h, _)| record.adopts_last.get(&(*h, w)).is_some_and(|t| *t <= by));
    same && settled && adopted
}

/// What a node's log says it adopted in each window, as the last frame of the window says it
/// (a revision is written after the adoption it replaces): the members the window holds and a
/// hash of its set of reports, whatever the order the frame lists them in.
pub(super) fn adopted_in(log: &[u8]) -> Adopted {
    let (log_frames, _, _) = frames(log);
    let mut out = BTreeMap::new();
    for payload in log_frames {
        let mut r = Reader::new(payload);
        if !matches!(r.u8(), Some(TAG_ADOPT | TAG_REVISE)) {
            continue;
        }
        let read = (|| {
            let window = r.u64()?;
            let present = r.u64()?;
            let void = r.u64()?;
            let count = r.u32()? as usize;
            let mut items: Vec<&[u8]> = Vec::new();
            for _ in 0..count {
                items.push(r.bytes()?);
            }
            Some((window, Cell { present, void }, items))
        })();
        if let Some((window, cell, mut items)) = read {
            items.sort_unstable();
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for item in items {
                for byte in item.iter().chain(&[0xff]) {
                    hash ^= u64::from(*byte);
                    hash = hash.wrapping_mul(0x0100_0000_01b3);
                }
            }
            out.insert(window, (cell, hash));
        }
    }
    out
}

/// The time a fault disturbs the network, a node or the disk, if it does, from and to.
fn disturbance(fault: &Fault) -> Option<(u64, u64)> {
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
        _ => None,
    }
}

/// The time after the last fault in which two healthy nodes settle on one record of every window:
/// `ADOPT_BOUND_MS`, and the time the node takes to go back over the windows there were when the
/// faults stopped, at the replay rate of its engine (the search finds a difference in a few
/// ticks, and the revision that follows replays the record from the first window it holds).
fn heal_bound_ms(last_fault_ms: u64, replay: u64) -> u64 {
    let windows = last_fault_ms / (WINDOW_NS as u64 / 1_000_000) + 1;
    ADOPT_BOUND_MS + windows.div_ceil(replay.max(1)) * TICK_MS
}

/// (n): once the faults have stopped and the bound of `heal_bound_ms` has passed, two healthy nodes
/// that hold the same members in every window up to a window (the same cover) hold the same
/// reports in it, for every window of the run and not only those in memory: the record of a node
/// (the root of its tree) carries every window before the latest, so two nodes with the same
/// cover and another set in an old window are apart for good, and compare nothing after it. Read
/// from the nodes' logs, which say what each adopted in each window and what it revised since.
fn check_n(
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
        .filter_map(disturbance)
        .map(|(_, to)| to)
        .max()
        .unwrap_or(0);
    let bound = heal_bound_ms(last, replay);
    if f.healthy.len() < 2 || last.saturating_add(bound) > end {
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
