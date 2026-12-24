//! The simulated world (shell): nodes with a disk and a clock of their own, a network between
//! them, a feed to each, all driven by one queue of events ordered by (virtual time, sequence
//! number) and the faults of a plan. Single threaded, no wall clock, no hash map: the same seed
//! and plan give the same run.

use super::auth::SimAuth;
use super::check::{adopted_in, HeldFrom, LOG_CEILING};
use super::plan::{Fault, Flip, Plan, Target, POWER_LEFT_S, WHOLE_RUN};
use super::rng::{mix, mix_all};
use crate::machine::{
    header_of, Action, AuditStats, Auth, Bugs, Config, Cover, Engine, Event, File, LaneKind,
    Machine, Message, Notice, Phase, Proof, SignedHeader, KEEP_WINDOWS,
};
use oa_record::{CheckpointBody, Hash, SHADOW_MATCHES};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

mod liar;

/// The run ends here (virtual milliseconds).
pub const END_MS: u64 = 250_000;
/// The feed gives its last cutoff here.
pub const FEED_END_MS: u64 = 220_000;
/// One feed cutoff every second.
pub const CUTOFF_MS: u64 = 1_000;

/// What the nodes are fed with, and the engine each runs.
pub trait Scenario {
    type E: Engine;
    fn engine(&self, id: usize) -> Result<Self::E, String>;
    /// The first window every comparison lane reconciles.
    fn first_window(&self) -> u64;
    /// Wall-clock milliseconds at virtual time zero (a node's clock reads this plus the virtual
    /// time, its skew and its drift).
    fn epoch_ms(&self) -> u64;
    /// Reports in the cutoff of this second.
    fn reports(&self, cutoff: u64) -> usize;
    /// The feed batch of a cutoff that a node received at `receipt_ns` by its clock, holding the
    /// reports of `keep`.
    fn input(&self, cutoff: u64, receipt_ns: i64, keep: &[bool]) -> <Self::E as Engine>::Input;
    /// The receipt time of a feed batch as a node's log holds it, and of every report in it that a
    /// comparison lane reconciles the measurement time and the leaf, whether or not a lane takes
    /// it: which it takes is for the checks to say (check (t)).
    fn logged(input: &<Self::E as Engine>::Input) -> Option<(i64, Vec<(i64, Hash)>)>;
    /// A report no honest node holds, for a lying member to list: with a measurement time inside
    /// the window, or (`stray`) outside it.
    fn fabricated(&self, window: u64, k: u64, stray: bool) -> Option<<Self::E as Engine>::Item>;
    /// Windows of snapshots, reports and summaries a node keeps behind the one it adopts.
    fn keep_windows(&self) -> u64 {
        KEEP_WINDOWS
    }
    /// The fewest reports a flooder lists for a window, and the number it adds to that at most
    /// (up to twice as many less one): half the most a window holds, which a member's byte
    /// budget is made for, unless the engine makes that too dear to run in a simulation.
    fn flood_leaves(&self) -> u64 {
        <Self::E as Engine>::MAX_ITEMS as u64 / 2
    }
    /// The most a healthy node's log holds at the end of a run of `END_MS` (check (j)): the toy's
    /// is `LOG_CEILING`; an engine whose reports are larger states its own and how it is derived,
    /// for a run of `members` members.
    fn log_ceiling(&self, _members: usize) -> usize {
        LOG_CEILING
    }
}

type In<S> = <<S as Scenario>::E as Engine>::Input;
type It<S> = <<S as Scenario>::E as Engine>::Item;

/// A checkpoint a node published: when it was first sent, the checkpoint, and the members it was
/// built from.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per checkpoint published in a test run
pub struct Pub {
    pub time: u64,
    pub body: CheckpointBody,
    pub cover: Cover,
}

/// A checkpoint a node received: who got it, the body, the cover and the time it first came.
pub type Received = (usize, CheckpointBody, Cover, u64);

/// A write a crash took off the disk: the node, the time of the crash, and the checkpoint of a
/// member it held (member, lane, window, hash of the body) or the summary of the node's own (window,
/// input hash), if it was one.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per write a crash took in a test run
pub struct Dropped {
    pub node: usize,
    pub time: u64,
    pub claim: Option<(usize, LaneKind, u64, Hash)>,
    pub summary: Option<(u64, Hash)>,
}

/// A checkpoint one node sent another.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per checkpoint sent in a test run
pub struct Sent {
    pub time: u64,
    pub from: usize,
    pub to: usize,
    pub lane: LaneKind,
    pub body: CheckpointBody,
}

/// Times of a run, each from the first to the second, in ms.
pub type Spans = Vec<(u64, u64)>;

/// What the run shows, for the checks.
#[derive(Clone, Debug, Default)]
// A7.2: cold struct, size guard waived: one per run
pub struct Record {
    /// Every distinct checkpoint each node intended to publish: (node, lane, window) to the
    /// bodies it sent, with the time of the first send.
    pub published: BTreeMap<(usize, LaneKind, u64), Vec<Pub>>,
    /// What each node received of other nodes' checkpoints, after the faults: (from, lane,
    /// window) to (receiver, body).
    pub received: BTreeMap<(usize, LaneKind, u64), Vec<Received>>,
    /// The first claims a node was handed and did not hold once it had handled them: (receiver,
    /// member, lane, window, hash of the body).
    pub refused: BTreeSet<(usize, usize, LaneKind, u64, Hash)>,
    /// The writes crashes took off the disks, in the order they happened.
    pub dropped: Vec<Dropped>,
    pub notices: Vec<(u64, usize, Notice)>,
    /// The time each node first adopted each window, and the last time it did (a restarted
    /// node adopts again the windows its disk did not keep). A replay of the log is not an adoption.
    pub adopts: BTreeMap<(usize, u64), u64>,
    pub adopts_last: BTreeMap<(usize, u64), u64>,
    /// The time each node adopted each window in each of its runs, the run counted from 1 at the
    /// first start (a restart begins run 2 or later): (node, run, window). A restart's matches are read from its own run, as a
    /// crash after the trust may take the window and have it adopted again.
    pub adopts_run: BTreeMap<(usize, u32, u64), u64>,
    /// What each node's log said it held of each window, from each time that changed: (node,
    /// window) to the times, `None` from a crash that took it.
    pub held_sets: BTreeMap<(usize, u64), Vec<HeldFrom>>,
    /// The comparison checkpoints a node held when it said how many matches it had, or that it was
    /// trusted, sent or not: (node, run as in `adopts_run`, window) to the bodies.
    pub held_at_match: BTreeMap<(usize, u32, u64), Vec<CheckpointBody>>,
    /// (node, time) of each restart.
    pub restarts: Vec<(usize, u64)>,
    /// Each node's disk at the end: the log and the marks.
    pub disks: Vec<(Vec<u8>, Vec<u8>)>,
    /// Whether each node is running at the end, and the window it adopts next.
    pub up: Vec<bool>,
    pub next: Vec<u64>,
    pub phases: Vec<Phase>,
    /// The bytes each running node holds of what each member made it keep, at the end.
    pub held: Vec<Vec<usize>>,
    /// The most bytes of its log each node held in memory at once, as it counted them after each
    /// event: for a session, for a replay, and the records a replay holds until the exchange; and
    /// the bytes of the log each was served in reads, over every life.
    pub log_held: Vec<(usize, usize, usize)>,
    /// For each node, over every life: the most windows a replay had adopted again while it held
    /// records, the largest record it held, and whether it ever held more records than windows.
    pub log_pending: Vec<(usize, usize, bool)>,
    pub log_read: Vec<u64>,
    /// The time each node asked its log for the blocks of a session (`Notice::Deep` comes when the
    /// last of them is in): (time, node), one for each session.
    pub reads_asked: Vec<(u64, usize)>,
    /// How many reads of a log were done after one that was asked for later.
    pub reads_overtaken: u64,
    /// For each node, over every life: what its audits did (`AuditStats`), and the most bytes
    /// its block digests took.
    pub audit: Vec<AuditStats>,
    pub digest_bytes: Vec<usize>,
    /// The first time each node was handed each signed value of a member: (member, window,
    /// hash of the leaves, count of them, receiver) to the time. A value is a summary, or one of
    /// the headers or the summary a proof holds; a copy handed on again, by anyone, keeps the
    /// time of the first. What was delivered, after the faults, not what the plan meant.
    pub arrivals: BTreeMap<(usize, u64, Hash, u32, usize), u64>,
    /// Those of the arrivals that were a summary of more reports than a window holds
    /// (`Engine::MAX_ITEMS`), which every node refuses, and the first time the node was handed the
    /// value in a form it may take (a header, or in a proof), if it was.
    pub over_cap: BTreeMap<(usize, u64, Hash, u32, usize), Option<u64>>,
    /// The time each node first held a summary of a member for a window, or a proof against it, after
    /// it was handed one: (node, member, window). One a node refuses is an arrival and not here.
    pub kept: BTreeMap<(usize, usize, u64), u64>,
    /// The reports a member lists for the window a node adopts next that the node lacks, when it first
    /// holds the summary and has come to the window: (node, member, window). None lacked is not here.
    pub lacked: BTreeMap<(usize, usize, u64), usize>,
    pub messages: u64,
    pub events: u64,
    /// Every send a node made while the plan had it on battery: (time, node). A standalone node
    /// sends nothing (OA-NOD-048).
    pub battery_sends: Vec<(u64, usize)>,
    /// What each running node did standalone, at the end of the run: messages dropped, windows
    /// adopted after mains returned, and steps held back for late frames.
    pub standalone: Vec<(u64, u64, u64)>,
    /// The most windows each node adopted for one event, over every life, and when: every window,
    /// the newest among them, whatever the node says.
    pub adopted_at_once: Vec<(u64, u64)>,
    /// The same from one tick of the node to the next, counted from the first time the node was
    /// told of battery or of a late frame (0 at a node that never was).
    pub adopted_in_tick: Vec<(u64, u64)>,
    /// What was compared with whom, as the messages show it and not as the nodes say it (check
    /// (u)). The spans in which each node held the comparison checkpoint of a window that the
    /// member itself gave it: (node, member, window, hash of the claim) to when it came and when a
    /// crash took it (a crash may take a later claim of the window and leave the one before, and a
    /// copy of a claim that the log holds another of).
    pub given: BTreeMap<(usize, usize, u64, Hash), Spans>,
    /// The blocks of old windows a member answered an audit of a node for: (node, member, block) to
    /// the first time its digests came and were the node's, or the heads of its claims came after
    /// digests that were not.
    pub answered: BTreeMap<(usize, usize, u64), u64>,
    /// The blocks whose claims in its log each node may read once for an audit: those a peer gave it
    /// the digests of, and the one of each question about claims it was given.
    pub claims_due: Vec<(usize, Range<u64>)>,
    /// The seconds in which each node was given a message of a member: (node, member, second).
    pub heard: BTreeSet<(usize, usize, u64)>,
    /// The first window each node says at the end it owes an audit of, for each member.
    pub owed: Vec<BTreeMap<usize, u64>>,
    /// The members the authority removed, and the first window each is not needed for.
    pub revoked: Vec<(usize, u64)>,
    /// A hash of the whole run: every event and what the nodes did with it.
    pub trace: u64,
}

impl Record {
    /// The spans in which `node` held a comparison checkpoint of `window` that `member` itself gave it.
    pub(super) fn given_spans(
        &self,
        node: usize,
        member: usize,
        window: u64,
    ) -> impl Iterator<Item = (u64, u64)> + '_ {
        let key = |hash| (node, member, window, hash);
        self.given
            .range(key([0; 32])..=key([0xff; 32]))
            .flat_map(|(_, spans)| spans.iter().copied())
    }
}

/// Time a read of a range of the log takes on a disk that finishes its reads in the order they
/// were asked for, and the longest it takes on one that does not.
const LOG_READ_MS: u64 = 20;
const LOG_READ_MAX_MS: u64 = 40;

/// A 64-bit FNV-1a, for the trace hash.
#[derive(Clone, Copy)]
// A7.2: cold struct, size guard waived: one per run
struct Fnv(u64);

impl Fnv {
    fn bytes(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn num(&mut self, n: u64) {
        self.bytes(&n.to_le_bytes());
    }
}

// A7.2: cold struct, size guard waived: one per file of a node
#[derive(Default)]
struct DiskFile {
    durable: Vec<u8>,
    pending: VecDeque<(u64, Vec<u8>)>,
    written: u64,
}

impl DiskFile {
    fn write(&mut self, bytes: Vec<u8>) {
        self.pending.push_back((self.written, bytes));
        self.written += 1;
    }

    /// The bytes of the file from `offset`, up to `len` of them (fewer if the file ends first).
    fn read(&self, offset: u64, len: u64) -> Vec<u8> {
        let end = offset.saturating_add(len);
        let mut out = Vec::new();
        let mut at = 0u64;
        let pieces = std::iter::once(self.durable.as_slice())
            .chain(self.pending.iter().map(|(_, bytes)| bytes.as_slice()));
        for piece in pieces {
            let (a, b) = (at, at.saturating_add(piece.len() as u64));
            at = b;
            if b <= offset {
                continue;
            }
            if a >= end {
                break;
            }
            let from = usize::try_from(offset.saturating_sub(a)).unwrap_or(0);
            let to = usize::try_from(end.min(b) - a).unwrap_or(0);
            out.extend_from_slice(piece.get(from..to).unwrap_or(&[]));
        }
        out
    }

    /// Makes the writes before the count durable.
    fn flush_upto(&mut self, count: u64) {
        while self.pending.front().is_some_and(|(i, _)| *i < count) {
            if let Some((_, bytes)) = self.pending.pop_front() {
                self.durable.extend_from_slice(&bytes);
            }
        }
    }

    /// A crash: some of the unsynced writes reached the disk, the next of them perhaps in part.
    /// Returns the writes it took (the part of a torn one does not read, so it is taken too).
    fn crash(&mut self, keep_permille: u16, torn: bool) -> Vec<Vec<u8>> {
        let keep = self.pending.len() * usize::from(keep_permille) / 1000;
        for _ in 0..keep {
            if let Some((_, bytes)) = self.pending.pop_front() {
                self.durable.extend_from_slice(&bytes);
            }
        }
        if torn {
            if let Some((_, bytes)) = self.pending.front() {
                let part = bytes.get(..bytes.len() / 2).unwrap_or(&[]);
                self.durable.extend_from_slice(part);
            }
        }
        std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect()
    }

    fn flip(&mut self, salt: u64) {
        if self.durable.is_empty() {
            return;
        }
        let len = u64::try_from(self.durable.len()).unwrap_or(1);
        let at = usize::try_from(mix(salt) % len).unwrap_or(0);
        if let Some(byte) = self.durable.get_mut(at) {
            *byte ^= 1 << (mix(salt ^ 7) % 8);
        }
    }
}

// A7.2: cold struct, size guard waived: one per node
struct NodeRt<E: Engine> {
    machine: Option<Machine<E>>,
    life: u32,
    log: DiskFile,
    marks: DiskFile,
    starts: u32,
    life_next: u64,
    /// Windows adopted since the last tick, or since the start.
    since_tick: u64,
    /// The node was told of battery or of a late frame, in this life or one before.
    told_to_shed: bool,
    last_sync_done: u64,
    /// The last asked for of the reads of the log that are done.
    last_read_done: u64,
    syncs: BTreeMap<u64, (u64, u64)>,
    compute_on: bool,
    /// What the audits of the lives that ended did, and of the one that runs.
    audit_base: AuditStats,
    audit_live: AuditStats,
}

// A7.2: cold enum, size guard waived: one per event in the queue
enum Ev<S: Scenario> {
    Feed {
        node: usize,
        cutoff: u64,
        keep: Vec<bool>,
    },
    Deliver {
        to: usize,
        from: usize,
        message: Message<It<S>>,
    },
    Tick {
        node: usize,
        life: u32,
    },
    DiskDone {
        node: usize,
        life: u32,
        token: u64,
    },
    LogRead {
        node: usize,
        life: u32,
        offset: u64,
        len: u64,
        /// The place of the read among all that were asked for in the run.
        asked: u64,
    },
    Crash {
        fault: usize,
    },
    Restart {
        node: usize,
    },
    ComputeOn {
        node: usize,
    },
    Flip {
        fault: usize,
    },
    Start {
        node: usize,
    },
    Die {
        node: usize,
    },
    Lie {
        node: usize,
    },
    Power {
        node: usize,
        on_mains: bool,
    },
}

/// A run in progress.
pub struct World<'a, S: Scenario> {
    scenario: &'a S,
    plan: &'a Plan,
    bugs: Bugs,
    now: u64,
    seq: u64,
    queue: BTreeMap<(u64, u64), Ev<S>>,
    nodes: Vec<NodeRt<S::E>>,
    msg_seq: u64,
    record: Record,
    revoked: Vec<(usize, u64)>,
    delivered_summary: BTreeMap<usize, u64>,
    /// The (node, member, window) that [`Record::lacked`] was counted for.
    lacks_known: BTreeSet<(usize, usize, u64)>,
    hash: Fnv,
    /// The member the plan makes lie, and whether the world is sending what it made up.
    liar: Option<usize>,
    in_lie: bool,
    /// How each window was lied about when the liar first sent it.
    lie_windows: BTreeMap<u64, u8>,
    /// The summaries a liar that drips keeps back, by peer and window.
    dripped: BTreeMap<(usize, u64), Message<It<S>>>,
    /// The header of its own summary that the liar gave each peer for a window, the first it gave:
    /// what it answers when a peer asks for the headers it holds, so that it lies the same way
    /// there (its machine is an honest one and holds the summary it made).
    told: BTreeMap<(usize, u64), SignedHeader>,
    /// How much of the summaries a hoarder kept back has been given: none, the first release, all.
    hoard_stage: u8,
    auth: Arc<SimAuth>,
}

/// What the trace hash takes of a message: its window, size or count, and its kind.
fn trace_of<I>(message: &Message<I>) -> u64 {
    match message {
        Message::Checkpoint { body, cover, .. } => {
            body.window.number
                ^ u64::from(body.state.first().copied().unwrap_or(0))
                ^ (cover.weight() << 20)
        }
        Message::Relay { body, .. } => body.window.number ^ 1,
        Message::Summary { summary, .. } => summary.window ^ 2,
        Message::Request { window, .. } => window ^ 3,
        Message::Report { window, .. } => window ^ 4,
        Message::Void { window, .. } => window ^ 5,
        Message::Probe { windows } => windows.first().copied().unwrap_or(0) ^ 6,
        Message::Points { entries } => entries.first().map_or(0, |e| e.0) ^ 7,
        Message::HeadsAsk { windows } => windows.first().copied().unwrap_or(0) ^ 8,
        Message::Heads { entries } => entries.len() as u64 ^ 9,
        Message::DigestAsk { first, .. } => first ^ 10,
        Message::Digests { first, entries } => first ^ entries.len() as u64 ^ 11,
        Message::ClaimsAsk { block } => block ^ 12,
        Message::ClaimHeads { block, entries } => block ^ entries.len() as u64 ^ 13,
        Message::ClaimsTooLarge { block } => block ^ 17,
        Message::ClaimAsk { window, .. } => window ^ 14,
        Message::ClaimGive { body, .. } => body.window.number ^ 15,
        Message::LogWait { ticks } => ticks ^ 16,
        Message::SummariesAsk { window, .. } => window ^ 18,
    }
}

fn active(now: u64, from: u64, to: u64) -> bool {
    now >= from && now < to
}

impl<'a, S: Scenario> World<'a, S> {
    pub fn new(scenario: &'a S, plan: &'a Plan, bugs: Bugs) -> Self {
        let nodes = (0..plan.members)
            .map(|_| NodeRt {
                machine: None,
                life: 0,
                log: DiskFile::default(),
                marks: DiskFile::default(),
                starts: 0,
                life_next: scenario.first_window(),
                since_tick: 0,
                told_to_shed: false,
                last_sync_done: 0,
                last_read_done: 0,
                syncs: BTreeMap::new(),
                compute_on: false,
                audit_base: AuditStats::default(),
                audit_live: AuditStats::default(),
            })
            .collect();
        Self {
            scenario,
            plan,
            bugs,
            now: 0,
            seq: 0,
            queue: BTreeMap::new(),
            nodes,
            msg_seq: 0,
            record: Record {
                log_held: vec![(0, 0, 0); plan.members],
                log_pending: vec![(0, 0, false); plan.members],
                log_read: vec![0; plan.members],
                adopted_at_once: vec![(0, 0); plan.members],
                adopted_in_tick: vec![(0, 0); plan.members],
                audit: vec![AuditStats::default(); plan.members],
                digest_bytes: vec![0; plan.members],
                ..Record::default()
            },
            revoked: Vec::new(),
            delivered_summary: BTreeMap::new(),
            lacks_known: BTreeSet::new(),
            hash: Fnv(0xcbf2_9ce4_8422_2325),
            liar: plan.liars().first().copied(),
            in_lie: false,
            lie_windows: BTreeMap::new(),
            dripped: BTreeMap::new(),
            told: BTreeMap::new(),
            hoard_stage: 0,
            auth: Arc::new(SimAuth::new(plan.seed)),
        }
    }

    fn schedule(&mut self, at: u64, ev: Ev<S>) {
        self.seq += 1;
        self.queue.insert((at, self.seq), ev);
    }

    fn node_mut(&mut self, node: usize) -> Option<&mut NodeRt<S::E>> {
        self.nodes.get_mut(node)
    }

    /// The wall clock of a node at virtual time `t`, in nanoseconds.
    fn clock_ns(&self, node: usize, t: u64) -> i64 {
        let (skew, drift) = self.plan.clock_of(node);
        let t = i128::from(t);
        let ms = i128::from(self.scenario.epoch_ms())
            + t
            + i128::from(skew)
            + t * i128::from(drift) / 1_000_000;
        i64::try_from(ms * 1_000_000).unwrap_or(0)
    }

    fn setup(&mut self) {
        for node in 0..self.plan.members {
            self.schedule(0, Ev::Start { node });
            self.schedule_feed(node);
        }
        let mut lie_nodes: Vec<usize> = Vec::new();
        for (i, fault) in self.plan.faults.iter().enumerate() {
            match *fault {
                Fault::Crash { at, .. } => self.schedule(at, Ev::Crash { fault: i }),
                Fault::MemoryFlip { at, .. } => self.schedule(at, Ev::Flip { fault: i }),
                Fault::Compute { node, from } => self.schedule(from, Ev::ComputeOn { node }),
                Fault::Dead { node, at } => self.schedule(at, Ev::Die { node }),
                Fault::Power { node, from, to } => {
                    self.schedule(
                        from,
                        Ev::Power {
                            node,
                            on_mains: false,
                        },
                    );
                    if to != WHOLE_RUN {
                        self.schedule(
                            to,
                            Ev::Power {
                                node,
                                on_mains: true,
                            },
                        );
                    }
                }
                Fault::ForgedRelay { node, .. }
                | Fault::Flood { node, .. }
                | Fault::DripSummaries { node, .. }
                | Fault::Hoard { node, .. } => {
                    lie_nodes.push(node);
                }
                _ => {}
            }
        }
        lie_nodes.sort_unstable();
        lie_nodes.dedup();
        for node in lie_nodes {
            self.schedule(liar::LIE_PERIOD_MS, Ev::Lie { node });
        }
    }

    fn schedule_feed(&mut self, node: usize) {
        let seed = self.plan.seed;
        let cutoffs = self.plan.end_ms().1 / CUTOFF_MS;
        for cutoff in 0..cutoffs {
            let base = (cutoff + 1) * CUTOFF_MS + 30 + mix_all(&[seed, node as u64, 1]) % 40;
            let count = self.scenario.reports(cutoff);
            let mut keep = vec![true; count];
            let mut at = base;
            let mut copies = 1u32;
            for fault in &self.plan.faults {
                match *fault {
                    Fault::FeedLoss {
                        node: n,
                        from,
                        to,
                        permille,
                        salt,
                    } if n == node && active(base, from, to) => {
                        for (j, k) in keep.iter_mut().enumerate() {
                            let h = mix_all(&[salt, cutoff, j as u64]);
                            if h % 1000 < u64::from(permille) {
                                *k = false;
                            }
                        }
                    }
                    Fault::FeedDup {
                        node: n,
                        from,
                        to,
                        permille,
                        salt,
                    } if n == node && active(base, from, to) => {
                        if mix_all(&[salt, cutoff]) % 1000 < u64::from(permille) {
                            copies = 2;
                        }
                    }
                    Fault::FeedDelay {
                        node: n,
                        from,
                        to,
                        add_ms,
                    } if n == node && active(base, from, to) => {
                        at += u64::from(add_ms);
                    }
                    Fault::FeedReorder {
                        node: n,
                        from,
                        to,
                        permille,
                        salt,
                    } if n == node && active(base, from, to) => {
                        if mix_all(&[salt, cutoff, 9]) % 1000 < u64::from(permille) {
                            at += 1_500;
                        }
                    }
                    _ => {}
                }
            }
            for copy in 0..copies {
                self.schedule(
                    at + u64::from(copy) * 200,
                    Ev::Feed {
                        node,
                        cutoff,
                        keep: keep.clone(),
                    },
                );
            }
        }
    }

    /// Runs the whole plan and returns the record.
    pub fn run(mut self) -> Result<Record, String> {
        self.setup();
        while let Some(((time, _), ev)) = self.queue.pop_first() {
            if time > self.plan.end_ms().0 {
                break;
            }
            self.now = time;
            self.record.events += 1;
            self.hash.num(time);
            self.process(ev)?;
        }
        let mut record = std::mem::take(&mut self.record);
        for node in &self.nodes {
            record
                .disks
                .push((node.log.durable.clone(), node.marks.durable.clone()));
            record
                .standalone
                .push(node.machine.as_ref().map_or((0, 0, 0), |m| {
                    (m.link_dropped(), m.caught_up(), m.held_steps())
                }));
            record.up.push(node.machine.is_some());
            record.owed.push(
                node.machine
                    .as_ref()
                    .map_or_else(BTreeMap::new, Machine::unaudited),
            );
            record.next.push(
                node.machine
                    .as_ref()
                    .map_or(node.life_next, Machine::next_window),
            );
            record.phases.push(
                node.machine
                    .as_ref()
                    .map_or(Phase::Starting, Machine::phase),
            );
            record
                .held
                .push(node.machine.as_ref().map_or_else(Vec::new, |m| {
                    (0..self.plan.members).map(|x| m.held_bytes(x)).collect()
                }));
            self.hash.bytes(&node.log.durable);
            self.hash.bytes(&node.marks.durable);
        }
        record.revoked = std::mem::take(&mut self.revoked);
        record.trace = self.hash.0;
        Ok(record)
    }

    fn process(&mut self, ev: Ev<S>) -> Result<(), String> {
        match ev {
            Ev::Start { node } => {
                self.hash.num(1);
                self.boot(node)
            }
            Ev::Restart { node } => {
                self.hash.num(2);
                self.boot(node)
            }
            Ev::Feed { node, cutoff, keep } => {
                self.hash.num(3 + node as u64);
                self.hash.num(cutoff);
                let receipt = self.clock_ns(node, self.now);
                let input = self.scenario.input(cutoff, receipt, &keep);
                self.dispatch(node, Event::Feed(input));
                // A frame that is late is told to the node after it was fed.
                if self.plan.frames_late(node, self.now) {
                    self.hash.num(110 + node as u64);
                    self.dispatch(node, Event::LateFrame);
                }
                Ok(())
            }
            Ev::Deliver { to, from, message } => {
                self.hash.num(20 + to as u64);
                self.deliver(to, from, message);
                Ok(())
            }
            Ev::Tick { node, life } => {
                if self.nodes.get(node).is_some_and(|n| n.life == life) {
                    self.hash.num(30 + node as u64);
                    self.dispatch(node, Event::Tick);
                }
                Ok(())
            }
            Ev::DiskDone { node, life, token } => {
                self.disk_done(node, life, token);
                Ok(())
            }
            Ev::LogRead {
                node,
                life,
                offset,
                len,
                asked,
            } => {
                let bytes = self
                    .nodes
                    .get(node)
                    .filter(|n| n.life == life && n.machine.is_some())
                    .map(|n| n.log.read(offset, len));
                if let Some(bytes) = bytes {
                    self.hash.num(80 + node as u64);
                    self.hash.num(offset);
                    if let Some(read) = self.record.log_read.get_mut(node) {
                        *read += bytes.len() as u64;
                    }
                    if let Some(rt) = self.nodes.get_mut(node) {
                        self.record.reads_overtaken += u64::from(asked < rt.last_read_done);
                        rt.last_read_done = rt.last_read_done.max(asked);
                    }
                    self.dispatch(node, Event::LogRead { offset, bytes });
                }
                Ok(())
            }
            Ev::Lie { node } => {
                self.hash.num(90 + node as u64);
                self.lie_tick(node);
                Ok(())
            }
            Ev::Power { node, on_mains } => {
                self.hash.num(120 + node as u64 * 2 + u64::from(on_mains));
                self.dispatch(
                    node,
                    Event::Power {
                        on_mains,
                        runtime_left_s: if on_mains { 0 } else { POWER_LEFT_S },
                    },
                );
                Ok(())
            }
            Ev::Crash { fault } => {
                self.crash(fault);
                Ok(())
            }
            Ev::ComputeOn { node } => {
                if let Some(n) = self.node_mut(node) {
                    n.compute_on = true;
                    if let Some(m) = n.machine.as_mut() {
                        m.engine_mut().corrupt_compute();
                    }
                }
                Ok(())
            }
            Ev::Flip { fault } => {
                self.memory_flip(fault);
                Ok(())
            }
            Ev::Die { node } => {
                self.hash.num(80 + node as u64);
                if let Some(rt) = self.nodes.get_mut(node) {
                    rt.machine = None;
                    rt.audit_base = rt.audit_base.plus(rt.audit_live);
                    rt.audit_live = AuditStats::default();
                    rt.life += 1;
                    rt.syncs.clear();
                }
                Ok(())
            }
        }
    }

    fn boot(&mut self, node: usize) -> Result<(), String> {
        let engine = self.scenario.engine(node)?;
        let cfg = Config {
            id: node,
            members: self.plan.members,
            first_window: self.scenario.first_window(),
            shadow_required: SHADOW_MATCHES,
            keep_windows: self.plan.keep_windows(self.scenario.keep_windows()),
            bugs: self.bugs,
        };
        let now = self.now;
        let revoked = self.revoked.clone();
        let Some(rt) = self.nodes.get_mut(node) else {
            return Ok(());
        };
        let auth: Arc<dyn Auth> = self.auth.clone();
        let mut machine =
            Machine::new(cfg, engine, auth).map_err(|e| format!("node {node}: {e}"))?;
        if rt.compute_on {
            machine.engine_mut().corrupt_compute();
        }
        let fresh = rt.starts == 0;
        rt.starts += 1;
        rt.machine = Some(machine);
        let (log, marks) = (rt.log.durable.clone(), rt.marks.durable.clone());
        if !fresh {
            self.record.restarts.push((node, now));
        }
        // The shell says what the host's power is now, at every start.
        let on_mains = !self.plan.on_battery(node, now);
        self.dispatch(
            node,
            Event::Start {
                fresh,
                log,
                marks,
                revoked,
                on_mains,
                runtime_left_s: if on_mains { 0 } else { POWER_LEFT_S },
            },
        );
        Ok(())
    }

    fn crash(&mut self, fault: usize) {
        let Some(Fault::Crash {
            node,
            down_ms,
            keep_permille,
            torn,
            flip,
            salt,
            ..
        }) = self.plan.faults.get(fault).copied()
        else {
            return;
        };
        let now = self.now;
        let Some(rt) = self.nodes.get_mut(node) else {
            return;
        };
        if rt.machine.is_none() {
            return;
        }
        rt.machine = None;
        rt.audit_base = rt.audit_base.plus(rt.audit_live);
        rt.audit_live = AuditStats::default();
        rt.life += 1;
        rt.syncs.clear();
        let taken = rt.log.crash(keep_permille, torn);
        rt.marks.crash(keep_permille, torn);
        match flip {
            Flip::None => {}
            Flip::Log => rt.log.flip(salt),
            Flip::Marks => rt.marks.flip(salt),
        }
        let kept = adopted_in(&rt.log.durable);
        for ((_, window), held) in self
            .record
            .held_sets
            .range_mut((node, 0)..=(node, u64::MAX))
        {
            let left = kept.get(window).copied();
            if held.last().is_some_and(|(_, last)| *last != left) {
                held.push((now, left));
            }
        }
        // A claim given again after it left memory is in the log twice: it is lost with the last.
        let still: BTreeSet<(usize, u64, Hash)> = crate::machine::store::frames(&rt.log.durable)
            .0
            .into_iter()
            .filter_map(crate::machine::frame_compared)
            .collect();
        for bytes in taken {
            let frames = crate::machine::store::frames(&bytes).0;
            let payload = frames.first();
            let claim = payload.and_then(|payload| crate::machine::frame_claim(payload));
            let compared = payload.and_then(|payload| crate::machine::frame_compared(payload));
            if let Some((member, window, claim)) = compared.filter(|c| !still.contains(c)) {
                let key = (node, member, window, claim);
                if let Some(spans) = self.record.given.get_mut(&key) {
                    for (_, until) in spans.iter_mut() {
                        *until = (*until).min(now);
                    }
                }
            }
            self.record.dropped.push(Dropped {
                node,
                time: now,
                claim,
                summary: payload.and_then(|payload| crate::machine::frame_own_summary(payload)),
            });
        }
        self.hash.num(40 + node as u64);
        self.schedule(now + down_ms, Ev::Restart { node });
    }

    fn memory_flip(&mut self, fault: usize) {
        let Some(Fault::MemoryFlip {
            node, target, pick, ..
        }) = self.plan.faults.get(fault).copied()
        else {
            return;
        };
        let Some(machine) = self.nodes.get_mut(node).and_then(|n| n.machine.as_mut()) else {
            return;
        };
        match target {
            Target::State => machine.engine_mut().flip_state(pick),
            Target::Report => {
                machine.corrupt_cache(pick);
            }
        }
    }

    /// Keeps the time `to` was first handed a value; `over_cap` for a summary every node refuses.
    fn note_arrival(&mut self, value: (usize, u64, Hash, u32), to: usize, over_cap: bool) {
        let (member, window, inputs, count) = value;
        let key = (member, window, inputs, count, to);
        let now = self.now;
        if over_cap {
            if !self.record.arrivals.contains_key(&key) {
                self.record.over_cap.insert(key, None);
            }
        } else if let Some(taken @ None) = self.record.over_cap.get_mut(&key) {
            *taken = Some(now);
        }
        self.record.arrivals.entry(key).or_insert(now);
    }

    fn deliver(&mut self, to: usize, from: usize, message: Message<It<S>>) {
        if self.nodes.get(to).is_none_or(|n| n.machine.is_none()) {
            return;
        }
        let mut first_claim = None;
        let of_window = match &message {
            Message::Summary {
                member, summary, ..
            } => Some((*member, summary.window)),
            Message::Void { member, window, .. } => Some((*member, *window)),
            _ => None,
        };
        // A node on battery drops what comes: it was not given it, as a node that is down is not.
        // By the plan and not by what the node says of itself.
        let dropped = self.plan.on_battery(to, self.now);
        if !dropped {
            match &message {
                Message::Checkpoint {
                    lane, body, cover, ..
                } => {
                    let key = (from, *lane, body.window.number);
                    let seen = self.record.received.entry(key).or_default();
                    if !seen
                        .iter()
                        .any(|(t, b, c, _)| *t == to && b == body && c == cover)
                    {
                        seen.push((to, body.clone(), cover.clone(), self.now));
                        first_claim = Some((*lane, body.clone()));
                    }
                }
                Message::Summary {
                    member, summary, ..
                } => {
                    let count = u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX);
                    let over_cap = summary.leaves.len() > <S::E as Engine>::MAX_ITEMS;
                    let value = (*member, summary.window, summary.inputs, count);
                    self.note_arrival(value, to, over_cap);
                    if *member == from {
                        let max = self.delivered_summary.entry(*member).or_insert(0);
                        *max = (*max).max(summary.window);
                    }
                }
                Message::Heads { entries } => {
                    // A header a node is handed is a value of the member's it may not have had.
                    for (member, signed) in entries {
                        let h = signed.header;
                        self.note_arrival((*member, h.window, h.inputs, h.count), to, false);
                    }
                }
                Message::Void { member, proof, .. } => {
                    let headers = match proof {
                        Proof::Two { a, b } => [a.header, b.header],
                        Proof::Wrong { summary, .. } => [header_of(&summary.summary); 2],
                    };
                    for h in headers {
                        self.note_arrival((*member, h.window, h.inputs, h.count), to, false);
                    }
                }
                _ => {}
            }
        }
        if self.liar == Some(to) {
            self.answer_for_liar(to, from, &message);
        }
        self.note_claims_due(to, &message);
        let given = self.note_given(to, from, &message);
        self.dispatch(to, Event::Message { from, message });
        if let Some((body, claim)) = given {
            self.note_held(to, from, &body, claim);
        }
        if let Some((member, window)) = of_window {
            let machine = self.nodes.get(to).and_then(|n| n.machine.as_ref());
            if machine.is_some_and(|m| m.holds_summary(member, window) || m.is_void(member, window))
            {
                let now = self.now;
                let key = (to, member, window);
                self.record.kept.entry(key).or_insert(now);
            }
        }
        // A claim the node dropped (the window is out of its memory and no session holds it, or the
        // claim does not check) is not one it holds, whatever came over the wire.
        if let Some((lane, body)) = first_claim {
            let held = self
                .nodes
                .get(to)
                .and_then(|n| n.machine.as_ref())
                .is_some_and(|m| m.claim_held(from, lane, &body));
            if !held {
                self.record.refused.insert((
                    to,
                    from,
                    lane,
                    body.window.number,
                    crate::machine::body_hash(&body),
                ));
            }
        }
    }

    /// Notes the blocks whose claims a node may read for a message of an audit that it is given.
    fn note_claims_due(&mut self, to: usize, message: &Message<It<S>>) {
        let keep = self.plan.keep_windows(self.scenario.keep_windows()).max(1);
        let one = |block: u64| block..block.saturating_add(1);
        let due = match message {
            Message::Digests { first, entries } => {
                (to, *first..first.saturating_add(entries.len() as u64))
            }
            Message::ClaimsAsk { block } => (to, one(*block)),
            Message::ClaimAsk { window, .. } => {
                let windows = window.saturating_sub(self.scenario.first_window());
                (to, one(windows / keep))
            }
            _ => return,
        };
        self.record.claims_due.push(due);
    }

    /// Notes what a message that reaches a node shows of the comparison of the two, before the node
    /// has it: that the member is heard, and the blocks of an audit it answers for. Returns the
    /// member's own comparison checkpoint and the hash of the claim, if the message is one.
    fn note_given(
        &mut self,
        to: usize,
        from: usize,
        message: &Message<It<S>>,
    ) -> Option<(CheckpointBody, Hash)> {
        if self.plan.on_battery(to, self.now) {
            return None;
        }
        let now = self.now;
        self.record.heard.insert((to, from, now / 1_000));
        let machine = self.nodes.get(to).and_then(|n| n.machine.as_ref())?;
        let mut blocks: Vec<u64> = Vec::new();
        match message {
            Message::Checkpoint {
                lane: lane @ LaneKind::Compare,
                body,
                cover,
                tag,
                ..
            } => {
                let hash = crate::machine::claim_hash(*lane, body, cover, tag);
                return Some((body.clone(), hash));
            }
            Message::Digests { first, entries } => {
                for (block, theirs) in (*first..).zip(entries) {
                    if machine
                        .digest_of(block)
                        .is_some_and(|mine| mine.claims == theirs.claims)
                    {
                        blocks.push(block);
                    }
                }
            }
            Message::ClaimHeads { block, .. } => blocks.push(*block),
            _ => {}
        }
        for block in blocks {
            let key = (to, from, block);
            self.record.answered.entry(key).or_insert(now);
        }
        None
    }

    /// The node was given a comparison checkpoint of `from` by itself: from now it holds it, if it
    /// took it.
    fn note_held(&mut self, to: usize, from: usize, body: &CheckpointBody, claim: Hash) {
        let held = self
            .nodes
            .get(to)
            .and_then(|n| n.machine.as_ref())
            .is_some_and(|m| {
                m.compares_with(from, body) || m.claim_held(from, LaneKind::Compare, body)
            });
        let now = self.now;
        let spans = self
            .record
            .given
            .entry((to, from, body.window.number, claim))
            .or_default();
        if held && spans.last().is_none_or(|(_, until)| *until <= now) {
            spans.push((now, u64::MAX));
        }
    }

    fn disk_done(&mut self, node: usize, life: u32, token: u64) {
        let Some(rt) = self.nodes.get_mut(node) else {
            return;
        };
        if rt.life != life || rt.machine.is_none() {
            return;
        }
        if let Some((log, marks)) = rt.syncs.remove(&token) {
            rt.log.flush_upto(log);
            rt.marks.flush_upto(marks);
        }
        self.hash.num(50 + node as u64);
        self.dispatch(node, Event::DiskDone { token });
    }

    /// Gives an event to a node and carries out what it asks.
    fn dispatch(&mut self, node: usize, event: Event<In<S>, It<S>>) {
        let starts = self.nodes.get(node).map_or(0, |n| n.starts);
        let Some(machine) = self.nodes.get_mut(node).and_then(|n| n.machine.as_mut()) else {
            return;
        };
        let start = matches!(event, Event::Start { .. });
        let ticked = start || matches!(event, Event::Tick);
        let sheds = matches!(
            event,
            Event::LateFrame
                | Event::Power {
                    on_mains: false,
                    ..
                }
                | Event::Start {
                    on_mains: false,
                    ..
                }
        );
        let (asked, sessions) = (machine.reading_log(), machine.deep_sessions());
        let actions = machine.handle(event);
        if !asked && (machine.reading_log() || machine.deep_sessions() > sessions) {
            self.record.reads_asked.push((self.now, node));
        }
        let next = machine.next_window();
        if actions
            .iter()
            .any(|a| matches!(a, Action::Publish(Notice::Phase(_))))
        {
            for window in self.scenario.first_window()..next {
                if let Some(body) = machine.own_checkpoint(LaneKind::Compare, window) {
                    let held = self.record.held_at_match.entry((node, starts, window));
                    let held = held.or_default();
                    if !held.contains(body) {
                        held.push(body.clone());
                    }
                }
            }
        }
        for member in (0..self.plan.members).filter(|m| *m != node) {
            let key = (node, member, next);
            if !self.lacks_known.contains(&key) && machine.holds_summary(member, next) {
                self.lacks_known.insert(key);
                let lacked = machine.reports_lacked(member, next);
                if lacked > 0 {
                    self.record.lacked.insert(key, lacked);
                }
            }
        }
        let replayed = machine.replayed_to();
        let (session, replay, revisions) = machine.log_held();
        let (frames, largest, windows) = machine.log_pending();
        let audit = machine.audit_stats();
        let digest_bytes = machine.digest_bytes();
        if let Some(most) = self.record.log_pending.get_mut(node) {
            most.0 = most.0.max(windows);
            most.1 = most.1.max(largest);
            most.2 |= frames > windows;
        }
        if let Some(most) = self.record.log_held.get_mut(node) {
            most.0 = most.0.max(session);
            most.1 = most.1.max(replay);
            most.2 = most.2.max(revisions);
        }
        if let Some(rt) = self.nodes.get_mut(node) {
            rt.audit_live = audit;
            if let Some(total) = self.record.audit.get_mut(node) {
                *total = rt.audit_base.plus(audit);
            }
        }
        if let Some(most) = self.record.digest_bytes.get_mut(node) {
            *most = (*most).max(digest_bytes);
        }
        for action in actions {
            self.apply(node, action);
        }
        let now = self.now;
        if let Some(rt) = self.nodes.get_mut(node) {
            let from = if start { replayed } else { rt.life_next };
            for w in from..next {
                self.record.adopts.entry((node, w)).or_insert(now);
                self.record.adopts_last.insert((node, w), now);
                self.record.adopts_run.insert((node, rt.starts, w), now);
            }
            if ticked {
                rt.since_tick = 0;
            }
            let adopted = next.saturating_sub(from);
            rt.since_tick += adopted;
            if let Some(most) = self.record.adopted_at_once.get_mut(node) {
                if adopted > most.0 {
                    *most = (adopted, now);
                }
            }
            if let Some(most) = self.record.adopted_in_tick.get_mut(node) {
                if rt.told_to_shed && adopted > 0 && rt.since_tick > most.0 {
                    *most = (rt.since_tick, now);
                }
            }
            rt.told_to_shed |= sheds;
            rt.life_next = next;
        }
    }

    fn apply(&mut self, node: usize, action: Action<It<S>>) {
        match action {
            Action::Send { to, message } => {
                if self.plan.on_battery(node, self.now) {
                    self.record.battery_sends.push((self.now, node));
                }
                self.send(node, to, message);
            }
            Action::Write { file, bytes } => {
                self.hash.num(file as u64 + 60);
                self.hash.bytes(&bytes);
                if file == File::Log {
                    for (window, held) in adopted_in(&bytes) {
                        let sets = self.record.held_sets.entry((node, window)).or_default();
                        sets.push((self.now, Some(held)));
                    }
                }
                if let Some(rt) = self.nodes.get_mut(node) {
                    match file {
                        File::Log => rt.log.write(bytes),
                        File::Marks => rt.marks.write(bytes),
                    }
                }
            }
            Action::Truncate { file, len } => {
                if let Some(rt) = self.nodes.get_mut(node) {
                    let len = usize::try_from(len).unwrap_or(0);
                    match file {
                        File::Log => rt.log.durable.truncate(len),
                        File::Marks => rt.marks.durable.truncate(len),
                    }
                }
            }
            Action::Sync { token } => self.sync(node, token),
            Action::SetTimer { after_ms } => {
                let (_, drift) = self.plan.clock_of(node);
                let real = i128::from(after_ms) * 1_000_000 / (1_000_000 + i128::from(drift));
                let at = self.now + u64::try_from(real).unwrap_or(after_ms).max(1);
                let life = self.nodes.get(node).map_or(0, |n| n.life);
                self.schedule(at, Ev::Tick { node, life });
            }
            Action::ReadLog { offset, len } => {
                let life = self.nodes.get(node).map_or(0, |n| n.life);
                let asked = self.seq + 1;
                self.schedule(
                    self.now + self.log_read_ms(asked),
                    Ev::LogRead {
                        node,
                        life,
                        offset,
                        len,
                        asked,
                    },
                );
            }
            Action::Publish(notice) => self.publish(node, notice),
        }
    }

    /// How long the read of the log asked for as number `asked` takes. `Action::ReadLog` promises
    /// no order, so in the runs of half of the seeds each read takes a time of its own and one may
    /// overtake another; in the others the reads are done in the order they were asked for.
    fn log_read_ms(&self, asked: u64) -> u64 {
        const READS: u64 = 0x5245_4144;
        if mix_all(&[self.plan.seed, READS]) % 2 == 0 {
            LOG_READ_MS
        } else {
            1 + mix_all(&[self.plan.seed, READS, asked]) % LOG_READ_MAX_MS
        }
    }

    fn sync(&mut self, node: usize, token: u64) {
        let now = self.now;
        let seed = self.plan.seed;
        let slow = self.plan.faults.iter().find_map(|f| match f {
            Fault::SlowDisk {
                node: n,
                from,
                to,
                latency_ms,
            } if *n == node && active(now, *from, *to) => Some(u64::from(*latency_ms)),
            _ => None,
        });
        let Some(rt) = self.nodes.get_mut(node) else {
            return;
        };
        let latency = slow.unwrap_or(5 + mix_all(&[seed, node as u64, token]) % 100);
        let at = (now + latency).max(rt.last_sync_done);
        rt.last_sync_done = at;
        rt.syncs.insert(token, (rt.log.written, rt.marks.written));
        let life = rt.life;
        self.schedule(at, Ev::DiskDone { node, life, token });
    }

    fn publish(&mut self, node: usize, notice: Notice) {
        self.hash.num(70 + node as u64);
        self.hash.bytes(format!("{notice:?}").as_bytes());
        if notice == Notice::Phase(Phase::Damaged) {
            self.revoke(node);
        }
        self.record.notices.push((self.now, node, notice));
    }

    /// The authority removes a damaged member from the windows no survivor can still hold its
    /// summary for: the window after the last one any node received of it.
    fn revoke(&mut self, member: usize) {
        let effective = self
            .delivered_summary
            .get(&member)
            .map_or(self.scenario.first_window(), |w| w + 1);
        self.revoked.push((member, effective));
        for node in 0..self.plan.members {
            if node != member {
                self.dispatch(
                    node,
                    Event::Revoke {
                        member,
                        effective_window: effective,
                    },
                );
            }
        }
    }

    /// What the liar gave a peer as its own summary of a window, the first time (`told`).
    fn note_told(&mut self, from: usize, to: usize, message: &Message<It<S>>) {
        if let (
            true,
            Message::Summary {
                member,
                summary,
                tag,
                ..
            },
        ) = (self.liar == Some(from), message)
        {
            if *member == from {
                self.told
                    .entry((to, summary.window))
                    .or_insert(SignedHeader {
                        header: header_of(summary),
                        tag: *tag,
                    });
            }
        }
    }

    fn send(&mut self, from: usize, to: usize, message: Message<It<S>>) {
        self.record.messages += 1;
        let now = self.now;
        // What the node meant to publish is what the record keeps, whatever a liar's world then
        // does to it; what the world makes up is not the node's.
        if let (
            false,
            Message::Checkpoint {
                lane, body, cover, ..
            },
        ) = (self.in_lie, &message)
        {
            let seen = self
                .record
                .published
                .entry((from, *lane, body.window.number))
                .or_default();
            if !seen.iter().any(|p| p.body == *body && p.cover == *cover) {
                seen.push(Pub {
                    time: now,
                    body: body.clone(),
                    cover: cover.clone(),
                });
            }
        }
        let Some(message) = self.bend(from, to, message) else {
            return;
        };
        self.note_told(from, to, &message);
        self.msg_seq += 1;
        let (seq, seed) = (self.msg_seq, self.plan.seed);
        let mut message = message;
        if let Message::Summary {
            member, summary, ..
        } = &message
        {
            self.hash.num(*member as u64 + summary.window);
        }
        if let Message::Checkpoint {
            lane,
            body,
            cover,
            tag,
            ..
        } = &mut message
        {
            let equivocating = self.plan.faults.iter().any(|f| {
                matches!(f, Fault::Equivocate { node, from: a, to: b }
                    if *node == from && active(now, *a, *b))
            });
            if equivocating {
                let at = to % 32;
                if let Some(byte) = body.state.get_mut(at) {
                    *byte ^= 1 << (to % 8);
                }
                // The equivocator signs what it sends each peer: both are its own.
                *tag = self
                    .auth
                    .sign(from, &crate::machine::claim_bytes(*lane, body, cover));
            }
        }
        self.hash.num(from as u64 * 8 + to as u64);
        self.hash.num(trace_of(&message));
        let mut delay = 5 + mix_all(&[seed, from as u64, to as u64, seq]) % 15;
        let mut copies = 1u32;
        for fault in &self.plan.faults {
            match *fault {
                Fault::Partition {
                    side,
                    from: a,
                    to: b,
                } if active(now, a, b) => {
                    let (x, y) = (side >> from & 1, side >> to & 1);
                    if x != y {
                        return;
                    }
                }
                Fault::Loss {
                    scope,
                    from: a,
                    to: b,
                    permille,
                    salt,
                } if active(now, a, b) && scope.touches(from, to) => {
                    if mix_all(&[salt, from as u64, to as u64, seq]) % 1000 < u64::from(permille) {
                        return;
                    }
                }
                Fault::Delay {
                    scope,
                    from: a,
                    to: b,
                    add_ms,
                    jitter_ms,
                    salt,
                } if active(now, a, b) && scope.touches(from, to) => {
                    delay += u64::from(add_ms) + mix_all(&[salt, seq]) % (u64::from(jitter_ms) + 1);
                }
                Fault::Dup {
                    scope,
                    from: a,
                    to: b,
                    permille,
                    salt,
                } if active(now, a, b) && scope.touches(from, to) => {
                    if mix_all(&[salt, seq, 5]) % 1000 < u64::from(permille) {
                        copies = 2;
                    }
                }
                Fault::Reorder {
                    scope,
                    from: a,
                    to: b,
                    permille,
                    extra_ms,
                    salt,
                } if active(now, a, b) && scope.touches(from, to) => {
                    if mix_all(&[salt, seq, 6]) % 1000 < u64::from(permille) {
                        delay += u64::from(extra_ms);
                    }
                }
                _ => {}
            }
        }
        for copy in 0..copies {
            let at = now + delay + u64::from(copy) * (3 + mix(seq) % 40);
            self.schedule(
                at,
                Ev::Deliver {
                    to,
                    from,
                    message: message.clone(),
                },
            );
        }
    }
}
