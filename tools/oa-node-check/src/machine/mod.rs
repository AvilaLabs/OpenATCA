//! The behaviour of one node as a state machine: `(state, event) -> actions` (shell).
//!
//! No thread, clock, file or socket is touched here. Events come in (a feed batch, a message
//! from a peer, the timer, a finished disk sync, the start), actions go out (send, write, sync,
//! set the timer, publish a notice). The simulator (`sim`) drives it today; the link between
//! facilities will drive the same code.
//!
//! What the machine holds to, and the simulator checks:
//!
//! - **Log first, send second.** Everything a peer relies on (a checkpoint, a frozen summary) is
//!   written and synced before it is sent, so a node that crashes never says one thing and, after
//!   its restart, another. The marks file records each checkpoint published; a node whose disk
//!   does not reach what it published says so and publishes nothing more.
//! - **Peer data never enters the live lane.** The live lane takes the node's own feed batches
//!   only; what peers send goes to the comparison lane's set for a window, after its hash is
//!   checked.
//! - **One set for a window, the same at every node.** Each member freezes a summary of the
//!   reports it holds once a window is ready, and the comparison lane adopts a window only
//!   with the summaries of every member that window needs, in the order of the windows. The set
//!   is the union of those frozen summaries, so every node that adopts a window adopts the same
//!   set. A member that is gone stops that: the authority removes it from a window on
//!   (`Event::Revoke`).
//! - **Peers are compared by what they published.** A node is named for a compute fault only
//!   when two peers that agree hold another state for the same inputs; an even split is reported
//!   and decided by nobody.
//! - **A restarted node is not trusted** until its comparison checkpoints have matched the
//!   peers' `SHADOW_MATCHES` times in a row.
//!
//! Checkpoints are not signed yet: the link vouches for the sender, and a relayed checkpoint is
//! what the relaying peer says it was given. A snapshot of an engine is an in-memory copy, so a
//! restart replays the node's own log.

pub mod engine;
pub mod store;
pub mod types;

pub use engine::Engine;
pub use types::{Action, Event, File, LaneKind, Message, Notice, Phase};

use crate::lane::Summary;
use oa_record::{
    agreed_checkpoint, compare, leaf_hash_parts, Agreement, CheckpointBody, Hash, InputHasher,
    Shadow, Verdict, Window,
};
use std::collections::{BTreeMap, BTreeSet};
use store::{frame, frames, Reader, Tail, Writer};

/// The timer period of a node: 1 s, one feed cutoff.
pub const TICK_MS: u64 = 1_000;
/// Windows of state a node keeps behind the one it is adopting (5 minutes at 5 s a window).
pub const KEEP_WINDOWS: u64 = 64;
/// Messages of one kind a node sends in a tick to ask for what it lacks.
pub const PULL_BATCH: usize = 8;
/// Leaf hashes in one request.
pub const REQUEST_LEAVES: usize = 256;

/// The tag of a feed batch in the log (the simulator reads the log back with it).
pub const TAG_BATCH: u8 = 1;
const TAG_SUMMARY: u8 = 2;
const TAG_ADOPT: u8 = 3;
const TAG_PEER_SUMMARY: u8 = 4;
const TAG_CLAIM: u8 = 5;

/// A bug planted to show the checks can fail. Each is consulted at one place only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold enum, size guard waived: configuration
pub enum Bug {
    /// A window is adopted before the peers' summaries are in.
    CompareBeforeReconcile,
    /// A checkpoint is sent before its sync is done.
    PublishBeforeSync,
    /// A restarted node is trusted at its first match.
    TrustAfterOneMatch,
    /// A fetched report is taken without checking that it hashes to its leaf.
    SkipFetchedHashCheck,
    /// An even split is resolved by naming the nodes that differ from the first claim.
    PickSideInSplit,
    /// A fetched report is also fed to the live lane.
    PeerDataInLiveLane,
    /// Peers' checkpoints are not passed on.
    NoRelay,
    /// A compute fault is never named.
    NeverName,
}

/// A set of planted bugs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: configuration
pub struct Bugs(u16);

impl Bugs {
    pub const fn none() -> Self {
        Self(0)
    }

    pub const fn with(self, bug: Bug) -> Self {
        Self(self.0 | (1 << bug as u16))
    }

    pub const fn has(self, bug: Bug) -> bool {
        self.0 & (1 << bug as u16) != 0
    }
}

/// What a node is made with.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived: one per node
pub struct Config {
    pub id: usize,
    /// Members of the network, this node among them.
    pub members: usize,
    /// The first window the comparison lane reconciles, the same at every member.
    pub first_window: u64,
    /// Consecutive matches a restarted node needs before it is trusted.
    pub shadow_required: u32,
    pub bugs: Bugs,
}

/// The origin line of member `id`.
pub fn origin_of(id: usize) -> String {
    format!("n{id}")
}

fn member_of(origin: &str) -> Option<usize> {
    origin.strip_prefix('n')?.parse().ok()
}

/// A hash of every field of a checkpoint, as the marks file records it.
pub fn body_hash(body: &CheckpointBody) -> Hash {
    leaf_hash_parts(&[
        b"openatca.node.sim.body\0",
        body.origin.as_bytes(),
        &body.size.to_le_bytes(),
        &body.root,
        &body.window.number.to_le_bytes(),
        &body.window.first.to_le_bytes(),
        &body.window.end.to_le_bytes(),
        &body.inputs,
        &body.state,
    ])
}

/// The summary of a set of leaves: sorted, with the hash of the window's inputs.
pub fn summary_of(window: u64, mut leaves: Vec<Hash>) -> Summary {
    leaves.sort_unstable();
    leaves.dedup();
    let mut hasher = InputHasher::new();
    leaves.iter().for_each(|leaf| hasher.add(leaf));
    Summary {
        window,
        inputs: hasher.finish(),
        leaves,
    }
}

fn summary_ok(summary: &Summary) -> bool {
    summary_of(summary.window, summary.leaves.clone()) == *summary
}

fn put_body(w: &mut Writer, body: &CheckpointBody) {
    w.bytes(body.origin.as_bytes())
        .u64(body.size)
        .hash(&body.root)
        .u64(body.window.number)
        .u64(body.window.first)
        .u64(body.window.end)
        .hash(&body.inputs)
        .hash(&body.state);
}

fn get_body(r: &mut Reader) -> Option<CheckpointBody> {
    Some(CheckpointBody {
        origin: String::from_utf8(r.bytes()?.to_vec()).ok()?,
        size: r.u64()?,
        root: r.hash()?,
        window: Window {
            number: r.u64()?,
            first: r.u64()?,
            end: r.u64()?,
        },
        inputs: r.hash()?,
        state: r.hash()?,
    })
}

/// A checkpoint of its own that a node holds.
// A7.2: cold struct, size guard waived: one per window and lane
struct Own {
    body: CheckpointBody,
    /// On disk and may be sent. False for a checkpoint that differs from the one the marks say
    /// was published (it is never sent again) or that is not yet synced.
    sendable: bool,
    /// The node's own work this time differs from what it published before the restart: it is
    /// not a claim the node makes and is left out of the comparisons.
    diverged: bool,
}

/// What waits for a sync before it is sent.
#[derive(Clone, Copy, Debug)]
// A7.2: cold enum, size guard waived: one per write
enum Pending {
    Checkpoint(LaneKind, u64),
    Summary(u64),
    /// A checkpoint a peer gave, now on disk: it may be passed on.
    Claim(usize, LaneKind, u64),
    /// Something received that the node keeps, with nothing to send after.
    Kept,
}

/// One node.
// A7.2: cold struct, size guard waived: one per node
pub struct Machine<E: Engine> {
    cfg: Config,
    engine: E,
    phase: Phase,
    shadow: Shadow,
    shadow_next: u64,
    replayed_to: u64,
    next: u64,
    out: Vec<Action<E::Item>>,
    token: u64,
    unsynced: Vec<Pending>,
    awaiting: BTreeMap<u64, Vec<Pending>>,
    own: BTreeMap<(LaneKind, u64), Own>,
    marked: BTreeMap<(LaneKind, u64), (u64, Hash)>,
    /// What each member gave directly, and every distinct claim about a member's checkpoint
    /// (given directly or passed on).
    direct: BTreeMap<(usize, LaneKind, u64), CheckpointBody>,
    claims: BTreeMap<(usize, LaneKind, u64), Vec<CheckpointBody>>,
    /// Relays owed: (peer, member, lane, window) the peer has not yet answered.
    relay_todo: BTreeSet<(usize, usize, LaneKind, u64)>,
    summaries: BTreeMap<(u64, usize), Summary>,
    items: BTreeMap<(u64, Hash), E::Item>,
    revoked: BTreeMap<usize, u64>,
    dirty: BTreeSet<(LaneKind, u64)>,
    named: BTreeSet<(usize, LaneKind, u64)>,
    reported: BTreeSet<(u8, LaneKind, u64)>,
    equivocators: BTreeSet<usize>,
    ticks: u64,
    rejected: u64,
}

impl<E: Engine> Machine<E> {
    pub fn new(cfg: Config, engine: E) -> Self {
        let required = if cfg.bugs.has(Bug::TrustAfterOneMatch) {
            1
        } else {
            cfg.shadow_required
        };
        let next = cfg.first_window;
        Self {
            cfg,
            engine,
            phase: Phase::Starting,
            shadow: Shadow::new(required),
            shadow_next: next,
            replayed_to: next,
            next,
            out: Vec::new(),
            token: 0,
            unsynced: Vec::new(),
            awaiting: BTreeMap::new(),
            own: BTreeMap::new(),
            marked: BTreeMap::new(),
            direct: BTreeMap::new(),
            claims: BTreeMap::new(),
            relay_todo: BTreeSet::new(),
            summaries: BTreeMap::new(),
            items: BTreeMap::new(),
            revoked: BTreeMap::new(),
            dirty: BTreeSet::new(),
            named: BTreeSet::new(),
            reported: BTreeSet::new(),
            equivocators: BTreeSet::new(),
            ticks: 0,
            rejected: 0,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The window the comparison lane adopts next.
    pub fn next_window(&self) -> u64 {
        self.next
    }

    pub fn engine(&self) -> &E {
        &self.engine
    }

    pub fn engine_mut(&mut self) -> &mut E {
        &mut self.engine
    }

    /// Feed batches the engine refused (out of order, or in an earlier window than the open one).
    pub fn rejected(&self) -> u64 {
        self.rejected
    }

    /// The window the node adopted up to by replaying its log at its start (those are not
    /// adoptions made now); windows from here on are.
    pub fn replayed_to(&self) -> u64 {
        self.replayed_to
    }

    /// The checkpoint of its own the node holds for a lane and window.
    pub fn own_checkpoint(&self, lane: LaneKind, window: u64) -> Option<&CheckpointBody> {
        self.own.get(&(lane, window)).map(|o| &o.body)
    }

    /// Whether the node holds the summary of `member` for `window`.
    pub fn holds_summary(&self, member: usize, window: u64) -> bool {
        self.summaries.contains_key(&(window, member))
    }

    /// A bit flip in the reports the node holds for serving and adopting (a bad page of memory:
    /// up to eight of them in a row, from the one `pick` chooses). False if it holds none.
    pub fn corrupt_cache(&mut self, pick: u64) -> bool {
        let count = self.items.len();
        if count == 0 {
            return false;
        }
        let at = usize::try_from(pick % u64::try_from(count).unwrap_or(1)).unwrap_or(0);
        for item in self.items.values_mut().skip(at).take(8) {
            E::flip_item(item, pick >> 8);
        }
        true
    }

    fn peers(&self) -> Vec<usize> {
        (0..self.cfg.members)
            .filter(|m| *m != self.cfg.id)
            .collect()
    }

    fn needs(&self, member: usize, window: u64) -> bool {
        !self
            .revoked
            .get(&member)
            .is_some_and(|from| window >= *from)
    }

    fn halted(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Damaged | Phase::Stuck)
    }

    fn set_phase(&mut self, phase: Phase) {
        if self.phase != phase {
            self.phase = phase;
            self.out.push(Action::Publish(Notice::Phase(phase)));
        }
    }

    fn send(&mut self, to: usize, message: Message<E::Item>) {
        self.out.push(Action::Send { to, message });
    }

    fn write(&mut self, file: File, payload: &[u8]) {
        self.out.push(Action::Write {
            file,
            bytes: frame(payload),
        });
    }

    /// Handles one event and returns what the node asks of its shell.
    pub fn handle(&mut self, event: Event<E::Input, E::Item>) -> Vec<Action<E::Item>> {
        match event {
            Event::Start {
                fresh,
                log,
                marks,
                revoked,
            } => self.start(fresh, &log, &marks, revoked),
            _ if self.halted() => {}
            Event::Feed(input) => self.feed(&input),
            Event::Message { from, message } => self.message(from, message),
            Event::Tick => self.tick(),
            Event::DiskDone { token } => self.disk_done(token),
            Event::Revoke {
                member,
                effective_window,
            } => {
                self.revoked.insert(member, effective_window);
            }
        }
        if !self.halted() {
            self.pump();
        }
        std::mem::take(&mut self.out)
    }

    // ---- start and replay ----

    fn start(&mut self, fresh: bool, log: &[u8], marks: &[u8], revoked: Vec<(usize, u64)>) {
        self.revoked = revoked.into_iter().collect();
        let (mark_frames, mark_len, mark_tail) = frames(marks);
        for payload in mark_frames {
            let mut r = Reader::new(payload);
            let entry = (|| {
                let lane = LaneKind::from_tag(r.u8()?)?;
                let window = r.u64()?;
                let size = r.u64()?;
                Some((lane, window, size, r.hash()?))
            })();
            if let Some((lane, window, size, hash)) = entry {
                self.marked.insert((lane, window), (size, hash));
            }
        }
        let (log_frames, log_len, log_tail) = frames(log);
        let mut applied = 0usize;
        for payload in log_frames {
            if !self.replay(payload) {
                break;
            }
            applied += payload.len() + 12;
        }
        let applied = applied.min(log_len);
        // A damaged disk is left as it is, so that the next start finds it damaged too.
        if self.damaged() || mark_tail == Tail::Corrupt || log_tail == Tail::Corrupt {
            self.replayed_to = self.next;
            self.set_phase(Phase::Damaged);
            return;
        }
        if !self.cfg.bugs.has(Bug::NoRelay) {
            let kept: Vec<(usize, LaneKind, u64)> = self.direct.keys().copied().collect();
            for (member, lane, window) in kept {
                for q in self.peers() {
                    if q != member {
                        self.relay_todo.insert((q, member, lane, window));
                    }
                }
            }
        }
        if mark_len < marks.len() {
            self.out.push(Action::Truncate {
                file: File::Marks,
                len: mark_len as u64,
            });
        }
        if applied < log.len() {
            self.out.push(Action::Truncate {
                file: File::Log,
                len: applied as u64,
            });
        }
        let keys: Vec<(LaneKind, u64)> = self.own.keys().copied().collect();
        for key in keys {
            match self.marked.get(&key) {
                Some((_, hash)) => {
                    let same = self
                        .own
                        .get(&key)
                        .is_some_and(|o| body_hash(&o.body) == *hash);
                    if let Some(o) = self.own.get_mut(&key) {
                        o.sendable = same;
                        o.diverged = !same;
                    }
                }
                None => self.queue_publish(key),
            }
        }
        self.shadow_next = self.next;
        self.replayed_to = self.next;
        self.out.push(Action::SetTimer { after_ms: TICK_MS });
        if fresh {
            self.set_phase(Phase::Trusted);
        } else {
            self.set_phase(Phase::Shadow { matched: 0 });
        }
    }

    /// Applies one record of the log to the engine, as it was applied the first time. False if
    /// the record does not read (the log ends there).
    fn replay(&mut self, payload: &[u8]) -> bool {
        let mut r = Reader::new(payload);
        match r.u8() {
            Some(TAG_BATCH) => {
                let Some(input) = E::decode_input(payload.get(1..).unwrap_or(&[])) else {
                    return false;
                };
                self.consume(&input);
                true
            }
            Some(TAG_SUMMARY) => {
                let read = (|| {
                    let window = r.u64()?;
                    let count = r.u32()? as usize;
                    let mut leaves = Vec::new();
                    for _ in 0..count {
                        leaves.push(r.hash()?);
                    }
                    Some(summary_of(window, leaves))
                })();
                let Some(summary) = read else { return false };
                self.summaries
                    .insert((summary.window, self.cfg.id), summary);
                true
            }
            Some(TAG_ADOPT) => {
                let read = (|| {
                    let window = r.u64()?;
                    let count = r.u32()? as usize;
                    let mut set = Vec::new();
                    for _ in 0..count {
                        set.push(E::decode_item(r.bytes()?)?);
                    }
                    Some((window, set))
                })();
                let Some((window, set)) = read else {
                    return false;
                };
                match self.engine.adopt(window, &set) {
                    Ok(body) => {
                        for item in set {
                            self.items.insert((window, E::leaf(&item)), item);
                        }
                        self.derive(LaneKind::Compare, body);
                        self.next = window.saturating_add(1);
                        true
                    }
                    Err(_) => false,
                }
            }
            Some(TAG_PEER_SUMMARY) => {
                let read = (|| {
                    let member = usize::from(r.u8()?);
                    let window = r.u64()?;
                    let count = r.u32()? as usize;
                    let mut leaves = Vec::new();
                    for _ in 0..count {
                        leaves.push(r.hash()?);
                    }
                    Some((member, summary_of(window, leaves)))
                })();
                let Some((member, summary)) = read else {
                    return false;
                };
                self.summaries.insert((summary.window, member), summary);
                true
            }
            Some(TAG_CLAIM) => {
                let read = (|| {
                    let member = usize::from(r.u8()?);
                    let lane = LaneKind::from_tag(r.u8()?)?;
                    Some((member, lane, get_body(&mut r)?))
                })();
                let Some((member, lane, body)) = read else {
                    return false;
                };
                self.keep_claim(member, lane, body);
                true
            }
            _ => false,
        }
    }

    /// Whether the disk does not reach what was published: a marked checkpoint that replay did not
    /// derive, or derived at another size.
    fn damaged(&self) -> bool {
        self.marked
            .iter()
            .any(|(key, (size, _))| self.own.get(key).is_none_or(|own| own.body.size != *size))
    }

    // ---- feed ----

    fn consume(&mut self, input: &E::Input) {
        match self.engine.consume(input) {
            Ok(Some(body)) => self.derive(LaneKind::Live, body),
            Ok(None) => {}
            Err(_) => self.rejected += 1,
        }
    }

    fn feed(&mut self, input: &E::Input) {
        let mut w = Writer::default();
        w.u8(TAG_BATCH);
        w.0.extend_from_slice(&E::encode_input(input));
        self.write(File::Log, &w.0);
        self.consume(input);
    }

    /// A checkpoint of the node's own has been derived; it is published once its mark is on
    /// disk.
    fn derive(&mut self, lane: LaneKind, body: CheckpointBody) {
        let key = (lane, body.window.number);
        self.dirty.insert(key);
        self.own.insert(
            key,
            Own {
                body,
                sendable: false,
                diverged: false,
            },
        );
        // During a replay the mark may already be on disk; `start` settles that after it.
        if self.phase != Phase::Starting {
            self.queue_publish(key);
        }
    }

    fn queue_publish(&mut self, key: (LaneKind, u64)) {
        let Some(own) = self.own.get(&key) else {
            return;
        };
        let mut w = Writer::default();
        w.u8(key.0.tag())
            .u64(key.1)
            .u64(own.body.size)
            .hash(&body_hash(&own.body));
        let payload = w.0;
        self.write(File::Marks, &payload);
        if self.cfg.bugs.has(Bug::PublishBeforeSync) {
            if let Some(o) = self.own.get_mut(&key) {
                o.sendable = true;
            }
            self.broadcast_checkpoint(key);
        }
        self.unsynced.push(Pending::Checkpoint(key.0, key.1));
    }

    fn broadcast_checkpoint(&mut self, key: (LaneKind, u64)) {
        let Some(body) = self.own.get(&key).map(|o| o.body.clone()) else {
            return;
        };
        for to in self.peers() {
            self.send(
                to,
                Message::Checkpoint {
                    lane: key.0,
                    body: body.clone(),
                    reply: false,
                },
            );
        }
    }

    fn issue_sync(&mut self) {
        if self.unsynced.is_empty() {
            return;
        }
        self.token += 1;
        let list = std::mem::take(&mut self.unsynced);
        self.awaiting.insert(self.token, list);
        self.out.push(Action::Sync { token: self.token });
    }

    fn disk_done(&mut self, token: u64) {
        let Some(list) = self.awaiting.remove(&token) else {
            return;
        };
        for pending in list {
            match pending {
                Pending::Checkpoint(lane, window) => {
                    if let Some(o) = self.own.get_mut(&(lane, window)) {
                        o.sendable = true;
                    }
                    if !self.cfg.bugs.has(Bug::PublishBeforeSync) {
                        self.broadcast_checkpoint((lane, window));
                    }
                }
                Pending::Summary(window) => self.broadcast_summary(window),
                Pending::Claim(member, lane, window) => {
                    if !self.cfg.bugs.has(Bug::NoRelay) {
                        for q in self.peers() {
                            if q != member {
                                self.relay_todo.insert((q, member, lane, window));
                            }
                        }
                    }
                }
                Pending::Kept => {}
            }
        }
    }

    fn broadcast_summary(&mut self, window: u64) {
        let Some(summary) = self.summaries.get(&(window, self.cfg.id)).cloned() else {
            return;
        };
        for to in self.peers() {
            self.send(
                to,
                Message::Summary {
                    member: self.cfg.id,
                    summary: summary.clone(),
                    reply: false,
                },
            );
        }
    }

    // ---- the comparison lane: freeze, reconcile, adopt ----

    fn pump(&mut self) {
        loop {
            let froze = self.freeze();
            let adopted = self.adopt();
            if !(froze || adopted) {
                break;
            }
        }
        self.issue_sync();
        self.evaluate();
        self.shadow_step();
    }

    /// Freezes the summary of the window to adopt once it is ready.
    fn freeze(&mut self) -> bool {
        let window = self.next;
        let me = self.cfg.id;
        if self.summaries.contains_key(&(window, me)) || !self.engine.is_ready(window) {
            return false;
        }
        let local: Vec<E::Item> = self
            .engine
            .local(window)
            .into_iter()
            .filter(|item| E::verify(item))
            .collect();
        let summary = summary_of(window, local.iter().map(E::leaf).collect());
        let mut w = Writer::default();
        w.u8(TAG_SUMMARY)
            .u64(window)
            .u32(u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX));
        summary.leaves.iter().for_each(|leaf| {
            w.hash(leaf);
        });
        self.write(File::Log, &w.0);
        for item in local {
            self.items.entry((window, E::leaf(&item))).or_insert(item);
        }
        self.summaries.insert((window, me), summary);
        self.unsynced.push(Pending::Summary(window));
        true
    }

    /// Adopts the next window if the summaries it needs are in and every report of the union is held.
    fn adopt(&mut self) -> bool {
        let window = self.next;
        let me = self.cfg.id;
        if !self.summaries.contains_key(&(window, me)) {
            return false;
        }
        let reconciling = !self.cfg.bugs.has(Bug::CompareBeforeReconcile);
        let members: Vec<usize> = (0..self.cfg.members)
            .filter(|m| self.needs(*m, window) && (reconciling || *m == me))
            .collect();
        if members
            .iter()
            .any(|m| !self.summaries.contains_key(&(window, *m)))
        {
            return false;
        }
        let mut union: BTreeSet<Hash> = BTreeSet::new();
        for m in &members {
            if let Some(summary) = self.summaries.get(&(window, *m)) {
                union.extend(summary.leaves.iter().copied());
            }
        }
        // Reports that reached the engine since the freeze, and any that were corrupted in the
        // meantime, are settled here: only a verified report of the union is used.
        let check = !self.cfg.bugs.has(Bug::SkipFetchedHashCheck);
        for item in self.engine.local(window) {
            let leaf = E::leaf(&item);
            if union.contains(&leaf) && (!check || E::verify(&item)) {
                self.items.entry((window, leaf)).or_insert(item);
            }
        }
        let mut set = Vec::with_capacity(union.len());
        let mut missing = false;
        for leaf in &union {
            match self.items.get(&(window, *leaf)) {
                Some(item) if !check || E::verify(item) => set.push(item.clone()),
                Some(_) => {
                    self.items.remove(&(window, *leaf));
                    missing = true;
                }
                None => missing = true,
            }
        }
        if missing {
            return false;
        }
        let mut w = Writer::default();
        w.u8(TAG_ADOPT)
            .u64(window)
            .u32(u32::try_from(set.len()).unwrap_or(u32::MAX));
        set.iter().for_each(|item| {
            w.bytes(&E::encode_item(item));
        });
        match self.engine.adopt(window, &set) {
            Ok(body) => {
                self.write(File::Log, &w.0);
                self.derive(LaneKind::Compare, body);
                self.next = window.saturating_add(1);
                true
            }
            Err(error) => {
                self.out.push(Action::Publish(Notice::Stuck(error)));
                self.set_phase(Phase::Stuck);
                false
            }
        }
    }

    /// The leaf hashes of the union the node lacks a report for, each with a member that listed
    /// it. The member changes from tick to tick, so one that does not answer does not hold the
    /// node up.
    fn lacking(&self) -> Vec<(usize, Hash)> {
        let window = self.next;
        let mut holders: BTreeMap<Hash, Vec<usize>> = BTreeMap::new();
        for m in 0..self.cfg.members {
            if m == self.cfg.id || !self.needs(m, window) {
                continue;
            }
            let Some(summary) = self.summaries.get(&(window, m)) else {
                continue;
            };
            for leaf in &summary.leaves {
                let have = self
                    .items
                    .get(&(window, *leaf))
                    .is_some_and(|item| E::verify(item));
                if !have {
                    holders.entry(*leaf).or_default().push(m);
                }
            }
        }
        let turn = usize::try_from(self.ticks).unwrap_or(0);
        holders
            .into_iter()
            .enumerate()
            .filter_map(|(i, (leaf, from))| {
                let pick = turn.wrapping_add(i) % from.len().max(1);
                from.get(pick).map(|m| (*m, leaf))
            })
            .collect()
    }

    // ---- messages ----

    fn message(&mut self, from: usize, message: Message<E::Item>) {
        if from >= self.cfg.members || from == self.cfg.id {
            return;
        }
        match message {
            Message::Checkpoint { lane, body, reply } => {
                self.on_checkpoint(from, lane, body, reply)
            }
            Message::Relay { lane, body, reply } => self.on_relay(from, lane, body, reply),
            Message::Summary {
                member,
                summary,
                reply,
            } => self.on_summary(from, member, summary, reply),
            Message::Request { window, leaves } => self.on_request(from, window, &leaves),
            Message::Report { window, items } => self.on_report(window, items),
        }
    }

    fn note_claim(&mut self, member: usize, lane: LaneKind, body: &CheckpointBody) {
        let key = (member, lane, body.window.number);
        let claims = self.claims.entry(key).or_default();
        if !claims.contains(body) {
            claims.push(body.clone());
        }
        if claims.len() >= 2 && self.equivocators.insert(member) {
            self.out.push(Action::Publish(Notice::Equivocation {
                member,
                lane,
                window: body.window.number,
            }));
        }
    }

    /// Keeps a checkpoint a peer gave directly, with the claims about its member.
    fn keep_claim(&mut self, member: usize, lane: LaneKind, body: CheckpointBody) {
        let window = body.window.number;
        self.note_claim(member, lane, &body);
        self.direct.entry((member, lane, window)).or_insert(body);
        self.dirty.insert((lane, window));
    }

    fn on_checkpoint(&mut self, from: usize, lane: LaneKind, body: CheckpointBody, reply: bool) {
        if body.origin != origin_of(from) {
            return;
        }
        let window = body.window.number;
        if self.direct.contains_key(&(from, lane, window)) {
            self.note_claim(from, lane, &body);
        } else {
            // What a peer says is kept on disk before it is passed on, so evidence that a member
            // told two peers different things does not die with a restart.
            let mut w = Writer::default();
            w.u8(TAG_CLAIM)
                .u8(u8::try_from(from).unwrap_or(u8::MAX))
                .u8(lane.tag());
            put_body(&mut w, &body);
            self.write(File::Log, &w.0);
            self.unsynced.push(Pending::Claim(from, lane, window));
            self.keep_claim(from, lane, body);
        }
        if reply {
            let mine = self
                .own
                .get(&(lane, window))
                .filter(|o| o.sendable)
                .map(|o| o.body.clone());
            if let Some(body) = mine {
                self.send(
                    from,
                    Message::Checkpoint {
                        lane,
                        body,
                        reply: false,
                    },
                );
            }
        }
    }

    fn on_relay(&mut self, from: usize, lane: LaneKind, body: CheckpointBody, reply: bool) {
        let Some(member) = member_of(&body.origin) else {
            return;
        };
        let window = body.window.number;
        if member >= self.cfg.members || member == self.cfg.id {
            return;
        }
        self.note_claim(member, lane, &body);
        self.relay_todo.remove(&(from, member, lane, window));
        if reply {
            if let Some(mine) = self.direct.get(&(member, lane, window)).cloned() {
                self.send(
                    from,
                    Message::Relay {
                        lane,
                        body: mine,
                        reply: false,
                    },
                );
            }
        }
    }

    fn on_summary(&mut self, from: usize, member: usize, summary: Summary, reply: bool) {
        if member >= self.cfg.members || member == self.cfg.id || !summary_ok(&summary) {
            return;
        }
        let window = summary.window;
        if !self.summaries.contains_key(&(window, member)) {
            let mut w = Writer::default();
            w.u8(TAG_PEER_SUMMARY)
                .u8(u8::try_from(member).unwrap_or(u8::MAX))
                .u64(window)
                .u32(u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX));
            summary.leaves.iter().for_each(|leaf| {
                w.hash(leaf);
            });
            self.write(File::Log, &w.0);
            self.unsynced.push(Pending::Kept);
            self.summaries.insert((window, member), summary);
        }
        if reply {
            let held: Vec<(usize, Summary)> = self
                .summaries
                .range((window, 0)..=(window, usize::MAX))
                .filter(|((_, m), _)| *m != from)
                .map(|((_, m), s)| (*m, s.clone()))
                .collect();
            for (member, summary) in held {
                self.send(
                    from,
                    Message::Summary {
                        member,
                        summary,
                        reply: false,
                    },
                );
            }
        }
    }

    fn on_request(&mut self, from: usize, window: u64, leaves: &[Hash]) {
        let mut items = Vec::new();
        for leaf in leaves.iter().take(REQUEST_LEAVES) {
            if let Some(item) = self.items.get(&(window, *leaf)) {
                items.push(item.clone());
            }
        }
        if !items.is_empty() {
            self.send(from, Message::Report { window, items });
        }
    }

    fn on_report(&mut self, window: u64, items: Vec<E::Item>) {
        if window < self.next {
            return;
        }
        let check = !self.cfg.bugs.has(Bug::SkipFetchedHashCheck);
        for item in items {
            let leaf = E::leaf(&item);
            if check && !E::verify(&item) {
                continue;
            }
            let wanted = self
                .summaries
                .range((window, 0)..=(window, usize::MAX))
                .any(|(_, s)| s.leaves.binary_search(&leaf).is_ok());
            if !wanted {
                continue;
            }
            if self.cfg.bugs.has(Bug::PeerDataInLiveLane) {
                self.engine.ingest_peer(&item);
            }
            let slot = self
                .items
                .entry((window, leaf))
                .or_insert_with(|| item.clone());
            if check && !E::verify(slot) {
                *slot = item;
            }
        }
    }

    // ---- the timer ----

    fn tick(&mut self) {
        self.ticks += 1;
        self.out.push(Action::SetTimer { after_ms: TICK_MS });
        self.pull_summaries();
        self.pull_reports();
        self.pull_checkpoints();
        self.pull_relays();
        if self.ticks % 16 == 0 {
            self.prune();
        }
    }

    fn pull_summaries(&mut self) {
        let window = self.next;
        let me = self.cfg.id;
        let Some(mine) = self.summaries.get(&(window, me)).cloned() else {
            return;
        };
        let lacks = (0..self.cfg.members)
            .any(|m| self.needs(m, window) && !self.summaries.contains_key(&(window, m)));
        if !lacks {
            return;
        }
        for to in self.peers() {
            self.send(
                to,
                Message::Summary {
                    member: me,
                    summary: mine.clone(),
                    reply: true,
                },
            );
        }
    }

    fn pull_reports(&mut self) {
        let window = self.next;
        let me = self.cfg.id;
        if !self.summaries.contains_key(&(window, me)) {
            return;
        }
        let lacking = self.lacking();
        for peer in self.peers() {
            let leaves: Vec<Hash> = lacking
                .iter()
                .filter(|(m, _)| *m == peer)
                .map(|(_, l)| *l)
                .take(REQUEST_LEAVES)
                .collect();
            if !leaves.is_empty() {
                self.send(peer, Message::Request { window, leaves });
            }
        }
    }

    fn pull_checkpoints(&mut self) {
        let mut asks: Vec<(usize, (LaneKind, u64))> = Vec::new();
        let mut asked: BTreeMap<usize, usize> = BTreeMap::new();
        for (key, own) in &self.own {
            if !own.sendable {
                continue;
            }
            for peer in self.peers() {
                let count = asked.entry(peer).or_insert(0);
                if *count < PULL_BATCH
                    && self.needs(peer, key.1)
                    && !self.direct.contains_key(&(peer, key.0, key.1))
                {
                    *count += 1;
                    asks.push((peer, *key));
                }
            }
        }
        for (peer, key) in asks {
            let Some(body) = self.own.get(&key).map(|o| o.body.clone()) else {
                continue;
            };
            self.send(
                peer,
                Message::Checkpoint {
                    lane: key.0,
                    body,
                    reply: true,
                },
            );
        }
    }

    fn pull_relays(&mut self) {
        let mut asked: BTreeMap<usize, usize> = BTreeMap::new();
        let mut todo: Vec<(usize, usize, LaneKind, u64)> = Vec::new();
        for entry in &self.relay_todo {
            let count = asked.entry(entry.0).or_insert(0);
            if *count < PULL_BATCH {
                *count += 1;
                todo.push(*entry);
            }
        }
        for (q, member, lane, window) in todo {
            let held = self.direct.get(&(member, lane, window)).cloned();
            let Some(body) = held.filter(|_| self.needs(q, window)) else {
                self.relay_todo.remove(&(q, member, lane, window));
                continue;
            };
            self.send(
                q,
                Message::Relay {
                    lane,
                    body,
                    reply: true,
                },
            );
        }
    }

    fn prune(&mut self) {
        let floor = self.next.saturating_sub(KEEP_WINDOWS);
        self.summaries.retain(|(w, _), _| *w >= floor);
        self.items.retain(|(w, _), _| *w >= floor);
        self.own.retain(|(_, w), _| *w >= floor);
        self.direct.retain(|(_, _, w), _| *w >= floor);
        self.claims.retain(|(_, _, w), _| *w >= floor);
        self.relay_todo.retain(|(_, _, _, w)| *w >= floor);
    }

    // ---- comparing what peers published ----

    fn evaluate(&mut self) {
        let keys: Vec<(LaneKind, u64)> = std::mem::take(&mut self.dirty).into_iter().collect();
        for (lane, window) in keys {
            self.evaluate_window(lane, window);
        }
    }

    fn evaluate_window(&mut self, lane: LaneKind, window: u64) {
        let mut set: Vec<CheckpointBody> = Vec::new();
        if let Some(own) = self.own.get(&(lane, window)).filter(|o| !o.diverged) {
            set.push(own.body.clone());
        }
        for m in 0..self.cfg.members {
            if m != self.cfg.id && self.needs(m, window) {
                if let Some(body) = self.direct.get(&(m, lane, window)) {
                    set.push(body.clone());
                }
            }
        }
        // Only checkpoints of the same inputs are compared for a compute fault; a difference in
        // the inputs is a data-path difference, which the node settles by fetching, not by
        // alarm.
        let unknown = (0..self.cfg.members)
            .filter(|m| self.needs(*m, window))
            .count()
            .saturating_sub(set.len());
        let mut groups: Vec<Vec<CheckpointBody>> = Vec::new();
        for body in set {
            let at = groups.iter().position(|g| {
                g.first().is_some_and(|f| {
                    f.inputs == body.inputs
                        && f.size == body.size
                        && f.root == body.root
                        && f.window == body.window
                })
            });
            match at.and_then(|i| groups.get_mut(i)) {
                Some(group) => group.push(body),
                None => groups.push(vec![body]),
            }
        }
        for group in groups.iter().filter(|g| g.len() >= 2) {
            self.evaluate_group(group, unknown, lane, window);
        }
    }

    fn evaluate_group(
        &mut self,
        set: &[CheckpointBody],
        unknown: usize,
        lane: LaneKind,
        window: u64,
    ) {
        match agreed_checkpoint(set) {
            Agreement::Agreed(i) => self.name_against(set, i, unknown, lane, window),
            Agreement::Split => {
                if self.cfg.bugs.has(Bug::PickSideInSplit) {
                    self.name_against(set, 0, unknown, lane, window);
                } else if self.reported.insert((0, lane, window)) {
                    self.out
                        .push(Action::Publish(Notice::Split { lane, window }));
                }
            }
            Agreement::None => {
                let pair = set.iter().enumerate().any(|(i, a)| {
                    set.iter()
                        .skip(i + 1)
                        .any(|b| compare(a, b) == Verdict::Compute)
                });
                if pair && self.reported.insert((1, lane, window)) {
                    self.out
                        .push(Action::Publish(Notice::Disagree { lane, window }));
                }
            }
        }
    }

    fn name_against(
        &mut self,
        set: &[CheckpointBody],
        index: usize,
        unknown: usize,
        lane: LaneKind,
        window: u64,
    ) {
        if self.cfg.bugs.has(Bug::NeverName) {
            return;
        }
        let Some(reference) = set.get(index) else {
            return;
        };
        // A claim that members not heard from yet could still make a second one with two peers
        // behind it is not named against: if they join it, the answer is a split.
        let rival = set
            .iter()
            .filter(|b| compare(reference, b) != Verdict::Agree)
            .map(|b| set.iter().filter(|o| o.state == b.state).count())
            .max()
            .unwrap_or(0);
        if rival + unknown >= oa_record::AGREEING_PEERS && !self.cfg.bugs.has(Bug::PickSideInSplit)
        {
            return;
        }
        for body in set {
            if compare(reference, body) != Verdict::Compute {
                continue;
            }
            let Some(member) = member_of(&body.origin) else {
                continue;
            };
            if self.named.insert((member, lane, window)) {
                self.out.push(Action::Publish(Notice::Compute {
                    member,
                    lane,
                    window,
                }));
            }
        }
    }

    /// Counts a restarted node's matches with the peers, window by window, in order.
    fn shadow_step(&mut self) {
        while matches!(self.phase, Phase::Shadow { .. }) {
            let window = self.shadow_next;
            let Some(own) = self.own.get(&(LaneKind::Compare, window)) else {
                break;
            };
            let peers: Vec<CheckpointBody> = (0..self.cfg.members)
                .filter(|m| *m != self.cfg.id && self.needs(*m, window))
                .filter_map(|m| self.direct.get(&(m, LaneKind::Compare, window)).cloned())
                .collect();
            let Agreement::Agreed(i) = agreed_checkpoint(&peers) else {
                break;
            };
            let Some(reference) = peers.get(i) else {
                break;
            };
            let verdict = compare(reference, &own.body);
            self.shadow.observe(verdict);
            self.shadow_next = window.saturating_add(1);
            if self.shadow.trusted() {
                self.set_phase(Phase::Trusted);
            } else {
                let matched = self.shadow.matched();
                self.set_phase(Phase::Shadow { matched });
            }
        }
    }
}

/// The checkpoint of a window with the given fields.
pub fn body_with(
    origin: &str,
    size: u64,
    root: Hash,
    window: Window,
    inputs: Hash,
    state: Hash,
) -> CheckpointBody {
    CheckpointBody {
        origin: origin.to_owned(),
        size,
        root,
        window,
        inputs,
        state,
    }
}
