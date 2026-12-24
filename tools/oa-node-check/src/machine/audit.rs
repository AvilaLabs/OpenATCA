//! Old claims and records compared by block digests (shell): OA-NOD-040.
//!
//! Two nodes that could not reach each other for longer than their memory (64 windows) compare
//! nothing of the windows that left memory meanwhile: a claim is compared while its window is in
//! memory, and a search for two records that differ begins from a claim of a recent window and
//! looks at 1,024 windows at most. So a member that gave two checkpoints of one window to two
//! nodes on the two sides of a cut-off is never said to (L11), and two nodes that took two
//! summaries of a long run of windows from a member apart find them in steps of 256 windows,
//! each step a replay of the rest of the lane (OA-NOD-039).
//!
//! **Digests.** For each block of the log (the blocks of `index.rs`, `keep_windows` windows) that
//! has left memory a node keeps two 32-byte digests: of the inputs of its windows (the hash of the
//! points' input hashes, in window order) and of the tagged claims its log holds for them (the hash
//! of one entry for each claim, in window, member and lane order: the node's own final claim of a
//! window counts as the claim of itself, which the peers hold of it). 64 bytes a block, so
//! `64 * blocks` bytes: a day of 17,280 windows with 64 kept is 270 blocks, 17,280 bytes. A claim
//! taken in for a window already counted (a session holds its block) is kept in a set apart and
//! folded into the digest of the block as it is asked for.
//!
//! **The audit.** A window that leaves memory not compared with a peer is owed an audit with it,
//! whatever the cause (`unaudited.rs`). When blocks of those have left memory and the peer is heard
//! the node audits them with it, one audit at a time and none while a search goes on or while
//! the node adopts windows it skipped on battery. After a silence longer than its memory, and
//! after its own restart, a node also asks about the windows around it, those it has compared
//! since among them (`Ask`): their digests cost little, and a claim of another member that did not
//! come through shows in them. Nothing is owed or said for such a question.
//!
//! 1. it asks for the peer's digests of at most `AUDIT_BLOCKS` blocks (a day); a peer keeps the
//!    digests of the last `DIGEST_KEEP_BLOCKS` blocks only, and answers from the oldest it holds:
//!    the audit passes over the blocks before, which stay owed, and goes on without a wait;
//! 2. for each block whose claims digest differs it asks for the heads (member, lane, window,
//!    hash of the claim, tag, cover) of the claims the peer's log holds, one block an ask, reads its
//!    own the same way, and where one member has two claims of one window with the same cover or
//!    covers that cross, asks for the whole claim and holds it: the member's two claims
//!    contradict (`note_claim`, `Notice::Equivocation`) and the second is logged;
//! 3. for each block whose inputs digest differs it asks for the points of its windows (the
//!    search's `Probe`, with no limit of windows scanned) and the headers of those whose inputs
//!    differ (the search's `HeadsAsk`, one block an ask): the proofs of two summaries come in
//!    together. The blocks of the gap that have not left memory are asked the same way, window by
//!    window. A replay does not begin while the audit has blocks still asked of a peer that
//!    answers (`audit_holds`), nor, with proofs owed in more than one older block, while a peer is
//!    to be audited (`audit_open`). It waits `AUDIT_HOLD_TICKS` at most from when it could
//!    have begun, however long the audit lasts (`replay_held`): what the audit finds later is
//!    taken in by another.
//!
//! The peer answers digests from memory and heads or claims by a read of the claim frames of its
//! log (`ClaimRead`, one block a read), paid from the same answered-bytes bucket of the asker as
//! the search's. A peer that answers nonsense or not at all waits as a search does, with a wait of
//! its own (`SEARCH_WAIT_TICKS` doubling). An audit the peer answered ends whatever it found: what
//! it covered is not asked again, and the next is of the blocks that left memory since. One whose
//! peer stops partway through the claims (the bucket pays for some twenty blocks of four members
//! at once, and a long gap has more) ends with the blocks before, and the next goes on from there.
//!
//! **A block that is never answered** does not hold up the blocks after it. The heads of a block's
//! claims are one answer, and a block after a cut-off of two hours can take more bytes than a full
//! bucket (`ANSWER_BURST_BYTES`): the peer says so (`Message::ClaimsTooLarge`), and the audit passes
//! over the block at once. A peer that says nothing is asked again after each wait; when it has had
//! the ticks a bucket takes to fill (`ANSWER_FILL_TICKS`) and still does not answer for the block
//! the audit is at, that block is passed over too. A block passed over stays owed and is said to be.

use super::search::{HEADER_ENTRY_BYTES, POINT_BYTES, SEARCH_RESEND_TICKS};
use super::types::{BlockDigest, ClaimHead};
use super::*;

/// The most blocks one question about digests asks for: a day of 64-window blocks.
pub const AUDIT_BLOCKS: u64 = 270;
/// The blocks a node keeps digests of: seven days of `AUDIT_BLOCKS`. Older ones are let go as new
/// ones are made, and a peer asked for them says it does not hold them.
pub const DIGEST_KEEP_BLOCKS: u64 = 7 * AUDIT_BLOCKS;
/// The most ticks a replay that could begin waits for an audit, and a window owed a proof for its read
/// of the log: the time the peer has for one answer. Counted from the last answer, a peer that gave
/// each a little before its time ran out held a replay for as many times that as the audit had
/// blocks (180 ticks over 39 windows of the toy, 20 blocks).
pub const AUDIT_HOLD_TICKS: u64 = SEARCH_STEP_TICKS;
/// Windows before the one a node was at when it last heard a peer that count as not compared.
pub const AUDIT_SLACK_WINDOWS: u64 = 2;
/// Bytes of an answer of digests for one block: two 32-byte hashes.
pub const BLOCK_DIGEST_BYTES: usize = 64;
/// Bytes a head of a claim takes on the wire without its cover: member, lane, window, the hash of
/// the claim and its tag; the cover is 4 bytes and 20 for each of its runs.
const CLAIM_HEAD_BYTES: usize = 50;
const DIGEST_ASK_BYTES: u64 = 16;
const CLAIMS_ASK_BYTES: u64 = 8;
const CLAIM_ASK_BYTES: u64 = 42;
/// Ticks a node keeps the claims of the last block it read for a peer, so that the ask for a whole
/// claim after the heads costs no second read.
const SERVE_TICKS: u64 = 10;
/// The most claims taken in after their window was counted in a digest that a node folds in.
pub const LATE_CLAIMS_MAX: usize = 4_096;
/// Ticks after the last answer of headers that the node waits for proofs beside them.
const AUDIT_SETTLE_TICKS: u64 = 3;
/// Ticks an empty bucket of answered bytes takes to fill: a peer that waited so long and is asked
/// for one block has the bytes for any block it can ever answer for.
pub const ANSWER_FILL_TICKS: u64 = (ANSWER_BURST_BYTES / ANSWER_REFILL_BYTES) as u64;

/// A claim of a member from the log, with its lane.
type Held = (usize, LaneKind, Claim);
/// A claim named by its head: member, lane, window and the hash of the whole claim.
type Key = (usize, LaneKind, u64, Hash);

/// What a node counts of its audits, for the bounds the checks state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per node
pub struct AuditStats {
    /// Audits that ended.
    pub audits: u64,
    /// Blocks whose digests were compared, and of them those whose claims differed and those
    /// whose inputs differed.
    pub blocks: u64,
    pub claim_blocks: u64,
    pub input_blocks: u64,
    /// Bytes of questions sent and of answers taken by the node's own audits, as the formulas of
    /// this file count them.
    pub sent: u64,
    pub received: u64,
    /// Bytes of answers the node gave to its peers' audits.
    pub served: u64,
    /// Reads of the claims of a block of the log (the node's own and for a peer), and the bytes.
    pub reads: u64,
    pub read_bytes: u64,
}

impl AuditStats {
    /// The sum of the stats of two lives of a node.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        Self {
            audits: self.audits.saturating_add(other.audits),
            blocks: self.blocks.saturating_add(other.blocks),
            claim_blocks: self.claim_blocks.saturating_add(other.claim_blocks),
            input_blocks: self.input_blocks.saturating_add(other.input_blocks),
            sent: self.sent.saturating_add(other.sent),
            received: self.received.saturating_add(other.received),
            served: self.served.saturating_add(other.served),
            reads: self.reads.saturating_add(other.reads),
            read_bytes: self.read_bytes.saturating_add(other.read_bytes),
        }
    }
}

/// The digests of the blocks that left memory, and what feeds them.
// A7.2: cold struct, size guard waived: one per node
#[derive(Default)]
pub(super) struct Digests {
    blocks: BTreeMap<u64, BlockDigest>,
    /// The next window to feed into the claims digest of its block.
    fed: u64,
    acc: Option<InputHasher>,
    /// The claims the log holds for windows not yet fed: (window, member, lane, hash of the claim).
    logged: BTreeSet<(u64, usize, u8, Hash)>,
    /// Entries for claims taken in after their window was fed, for each block.
    late: BTreeMap<u64, BTreeSet<Hash>>,
    late_count: usize,
}

impl Digests {
    /// Lets go of the digests and late entries of the blocks before `from`; the count of late
    /// entries is of those still held.
    fn prune(&mut self, from: u64) {
        self.blocks = self.blocks.split_off(&from);
        let kept = self.late.split_off(&from);
        let gone = std::mem::replace(&mut self.late, kept);
        let size: usize = gone.values().map(BTreeSet::len).sum();
        self.late_count = self.late_count.saturating_sub(size);
    }

    /// Takes in the entry of a claim counted after its block was made. False if `LATE_CLAIMS_MAX`
    /// entries are held already.
    fn take_late(&mut self, block: u64, entry: Hash) -> bool {
        if self.late_count >= LATE_CLAIMS_MAX {
            return false;
        }
        if self.late.entry(block).or_default().insert(entry) {
            self.late_count += 1;
        }
        true
    }
}

/// Blocks to audit with a peer that are not owed an audit, or not for that: those of a silence of the
/// peer, or around a restart of the node.
#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived: one per peer at most
struct Ask {
    next: u64,
    last: u64,
}

/// What an audit is at, for one block of the claims or of the inputs.
#[derive(Clone, Debug)]
// A7.2: cold enum, size guard waived: one per audit
enum ClaimStep {
    /// The heads of the peer and the claims of the node's own log, as each arrives.
    Compare {
        own: Option<Vec<Held>>,
        theirs: Option<Vec<ClaimHead>>,
    },
    /// Whole claims asked for, `at` the first not yet given.
    Fetch {
        own: Vec<Held>,
        keys: Vec<Key>,
        at: usize,
    },
}

#[derive(Clone, Debug)]
// A7.2: cold enum, size guard waived: one per audit
enum InputStep {
    /// The points of the windows from `next` on, in the block; the windows that differ so far.
    Scan { next: u64, found: Vec<u64> },
    /// The headers of the windows that differ, `at` the first not yet answered.
    Heads { found: Vec<u64>, at: usize },
}

#[derive(Clone, Debug)]
// A7.2: cold enum, size guard waived: one per audit
enum Stage {
    Digests,
    Claims {
        at: usize,
        step: ClaimStep,
    },
    Inputs {
        at: usize,
        step: InputStep,
    },
    /// Everything is asked and answered: the verdict comes after `until`.
    Settle {
        until: u64,
    },
}

/// An audit with one peer.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived: one per node at most
pub(super) struct Audit {
    peer: usize,
    /// The tick of the last answer that moved the audit.
    moved: u64,
    /// The blocks asked, `first` up to but not including `end` (narrowed to the digests the peer
    /// had).
    first: u64,
    end: u64,
    claims: Vec<u64>,
    inputs: Vec<u64>,
    stage: Stage,
    /// Whether the peer gave the heads of a block's claims in this audit, so spent of its bucket.
    answered: bool,
    /// The windows of the question in flight, for the inputs half.
    asked: Vec<u64>,
}

/// Why a read of the claims of a block was made.
#[derive(Clone, Debug)]
// A7.2: cold enum, size guard waived: one per read
enum Why {
    Own,
    Heads(usize),
    Claim(usize, Key),
}

/// A read of the claim frames of one block of the log, under way.
// A7.2: cold struct, size guard waived: one per node at most
struct ClaimRead {
    block: u64,
    left: BTreeSet<u64>,
    got: Vec<Held>,
    why: Why,
}

/// What a node holds for the audit.
// A7.2: cold struct, size guard waived: one per node
#[derive(Default)]
pub(super) struct State {
    pub(super) digests: Digests,
    pub(super) run: Option<Audit>,
    /// The blocks to audit with each peer though nothing is owed.
    asks: BTreeMap<usize, Ask>,
    /// The tick before which no audit begins with each peer: it had no digests of the blocks yet.
    retry: BTreeMap<usize, u64>,
    /// The window the node was at when it last heard each peer.
    heard_at: Vec<u64>,
    /// For each peer whose audit found nothing where digests differed: how long it waits before
    /// the next, and the tick it may.
    wait: BTreeMap<usize, (u64, u64)>,
    /// The tick each peer was last audited with.
    audited: Vec<u64>,
    read: Option<ClaimRead>,
    reading: BTreeMap<u64, u64>,
    cache: Option<(u64, u64, Vec<Held>)>,
    stats: AuditStats,
}

impl State {
    /// Whether a range of the log at `offset` is one of the claims of a block that was asked for.
    pub(super) fn reading_offset(&self, offset: u64) -> bool {
        self.reading.contains_key(&offset)
    }

    pub(super) fn new(first_window: u64, members: usize) -> Self {
        Self {
            digests: Digests {
                fed: first_window,
                ..Digests::default()
            },
            audited: vec![0; members],
            heard_at: vec![first_window; members],
            ..Self::default()
        }
    }
}

/// The hash of a tagged claim, as the digests and the heads name it.
pub fn claim_hash(lane: LaneKind, body: &CheckpointBody, cover: &Cover, tag: &Tag) -> Hash {
    leaf_hash_parts(&[
        b"openatca.node.claim-hash\0",
        &claim_bytes(lane, body, cover),
        tag,
    ])
}

/// What a claim adds to the digest of its block.
fn entry_hash(window: u64, member: usize, lane: u8, claim: &Hash) -> Hash {
    leaf_hash_parts(&[
        b"openatca.node.digest-entry\0",
        &window.to_le_bytes(),
        &(member as u64).to_le_bytes(),
        &[lane],
        claim,
    ])
}

/// The digest of a block's claims with the entries taken in after it was counted.
fn folded(base: &Hash, late: &BTreeSet<Hash>) -> Hash {
    let mut hasher = InputHasher::new();
    hasher.add(base);
    late.iter().for_each(|e| hasher.add(e));
    hasher.finish()
}

/// The bytes a head takes on the wire.
fn head_bytes(head: &ClaimHead) -> usize {
    CLAIM_HEAD_BYTES + 4 + 20 * head.cover.runs().len()
}

/// The window of the claim a frame of the log holds and the bytes its head takes in an answer to
/// an ask for the heads of its block (OA-NOD-044); None for a frame of another kind.
pub fn head_cost(payload: &[u8]) -> Option<(u64, u64)> {
    let (_, _, claim) = parse_claim(payload)?;
    let bytes = CLAIM_HEAD_BYTES + 4 + 20 * claim.cover.runs().len();
    Some((claim.body.window.number, bytes as u64))
}

/// The member, the window and the hash ([`claim_hash`]) of the comparison claim a frame of the log
/// holds; None for a frame of another kind.
pub fn frame_compared(payload: &[u8]) -> Option<(usize, u64, Hash)> {
    let (member, lane, claim) = parse_claim(payload)?;
    let hash = claim_hash(lane, &claim.body, &claim.cover, &claim.tag);
    (lane == LaneKind::Compare).then_some((member, claim.body.window.number, hash))
}

/// The claim a frame of the log holds, with the member it is of and its lane.
fn parse_claim(payload: &[u8]) -> Option<Held> {
    let mut r = Reader::new(payload);
    if r.u8()? != TAG_CLAIM {
        return None;
    }
    let member = usize::from(r.u8()?);
    let lane = LaneKind::from_tag(r.u8()?)?;
    let body = get_body(&mut r)?;
    let cover = get_cover(&mut r)?;
    let tag = get_tag(&mut r)?;
    Some((member, lane, Claim { body, cover, tag }))
}

impl<E: Engine> Machine<E> {
    // ---- the digests ----

    /// Blocks of the log that have left memory and have digests.
    pub fn digested_blocks(&self) -> u64 {
        self.index_of(self.audit.digests.fed) / self.cfg.keep_windows.max(1)
    }

    /// The bytes the node keeps of digests: 64 for each block.
    pub fn digest_bytes(&self) -> usize {
        self.audit.digests.blocks.len() * BLOCK_DIGEST_BYTES
    }

    /// The digests of a block that has left memory: those kept, the claims digest folded with
    /// the claims taken in after.
    pub fn digest_of(&self, block: u64) -> Option<BlockDigest> {
        let base = self.audit.digests.blocks.get(&block)?;
        let claims = match self.audit.digests.late.get(&block) {
            Some(late) => folded(&base.claims, late),
            None => base.claims,
        };
        Some(BlockDigest {
            inputs: base.inputs,
            claims,
        })
    }

    /// What the audit has counted: audits ended, blocks compared, bytes asked and answered.
    pub fn audit_stats(&self) -> AuditStats {
        self.audit.stats
    }

    /// The tick before which no audit begins with `peer` because the last one found nothing where
    /// digests differed, or the peer did not answer.
    pub fn audit_waits_until(&self, peer: usize) -> Option<u64> {
        self.audit.wait.get(&peer).map(|(_, until)| *until)
    }

    /// Whether an audit is going on, and with whom.
    pub fn auditing(&self) -> Option<usize> {
        self.audit.run.as_ref().map(|a| a.peer)
    }

    /// The hash of the inputs of the windows of a block, in order, from the points.
    fn inputs_digest(&self, block: u64) -> Hash {
        let (first, end) = self.block_windows(block);
        let mut hasher = InputHasher::new();
        for window in first..end {
            hasher.add(&self.point_at(window).map_or([0; 32], |p| p.inputs));
        }
        hasher.finish()
    }

    /// A window of a block that has a digest was adopted again: its inputs may have changed.
    pub(super) fn refresh_inputs_digest(&mut self, window: u64) {
        let block = self.block_of(window);
        if self.audit.digests.blocks.contains_key(&block) {
            let inputs = self.inputs_digest(block);
            if let Some(d) = self.audit.digests.blocks.get_mut(&block) {
                d.inputs = inputs;
            }
        }
    }

    /// A claim of `member` is in the log (taken in from a peer, or read back at a start).
    pub(super) fn note_logged(&mut self, member: usize, lane: LaneKind, claim: &Claim) {
        let window = claim.body.window.number;
        if window < self.cfg.first_window {
            return;
        }
        let hash = claim_hash(lane, &claim.body, &claim.cover, &claim.tag);
        let digests = &mut self.audit.digests;
        if window >= digests.fed {
            digests.logged.insert((window, member, lane.tag(), hash));
            return;
        }
        // Its window is counted already: a session that holds the block took it in. A block older
        // than the digests kept is not counted again.
        let block = self.block_of(window);
        if block < self.digested_blocks().saturating_sub(DIGEST_KEEP_BLOCKS) {
            return;
        }
        let entry = entry_hash(window, member, lane.tag(), &hash);
        if !self.audit.digests.take_late(block, entry) {
            self.refused_bounds += 1;
        }
    }

    /// The claim of its own the node holds for a window and lane, if it published it.
    fn own_claim_hash(&self, lane: LaneKind, window: u64) -> Option<Hash> {
        let own = self.own.get(&(lane, window))?;
        let tag = own.tag?;
        (own.sendable && !own.diverged).then(|| claim_hash(lane, &own.body, &own.cover, &tag))
    }

    /// Counts the windows that left memory into the digests of their blocks, in order. A block's
    /// digests are made when its last window is counted.
    pub(super) fn feed_digests(&mut self) {
        // The headers of those windows are kept as they go (OA-NOD-032).
        self.keep_heads();
        let normal = self.normal_horizon();
        let size = self.cfg.keep_windows.max(1);
        let me = self.cfg.id;
        while self.audit.digests.fed < normal {
            let window = self.audit.digests.fed;
            self.window_left(window);
            let block = self.block_of(window);
            let mut entries: Vec<(usize, u8, Hash)> = self
                .audit
                .digests
                .logged
                .range((window, 0, 0, [0; 32])..)
                .take_while(|(w, ..)| *w == window)
                .map(|(_, member, lane, hash)| (*member, *lane, *hash))
                .collect();
            for lane in [LaneKind::Live, LaneKind::Compare] {
                if let Some(hash) = self.own_claim_hash(lane, window) {
                    entries.push((me, lane.tag(), hash));
                }
            }
            entries.sort_unstable();
            let mut acc = self.audit.digests.acc.take().unwrap_or_default();
            for (member, lane, hash) in entries {
                acc.add(&entry_hash(window, member, lane, &hash));
            }
            self.audit.digests.fed = window.saturating_add(1);
            if self.index_of(self.audit.digests.fed) % size == 0 {
                let claims = acc.finish();
                let inputs = self.inputs_digest(block);
                self.audit
                    .digests
                    .blocks
                    .insert(block, BlockDigest { inputs, claims });
                self.audit
                    .digests
                    .prune((block + 1).saturating_sub(DIGEST_KEEP_BLOCKS));
            } else {
                self.audit.digests.acc = Some(acc);
            }
        }
        let fed = self.audit.digests.fed;
        self.audit.digests.logged.retain(|(w, ..)| *w >= fed);
        self.close_never_paid();
        self.log_unaudited();
    }

    // ---- when an audit is made ----

    /// Called for a message from `from` before the tick of the last one is replaced: after a silence
    /// longer than the node's memory, and than `SILENT_TICKS`, it asks about the blocks since.
    pub(super) fn audit_heard(&mut self, from: usize) {
        let heard = self.last_heard.get(from).copied().unwrap_or(0);
        let memory = self.cfg.keep_windows.saturating_mul(WINDOW_TICKS);
        if heard > 0 && self.ticks.saturating_sub(heard) > memory.max(SILENT_TICKS) {
            let was = self.audit.heard_at.get(from).copied().unwrap_or(0);
            self.audit_ask(from, was);
        }
        if let Some(at) = self.audit.heard_at.get_mut(from) {
            *at = self.next;
        }
    }

    /// The node was down: it asks each peer about the last windows its log had.
    pub(super) fn audit_restarted(&mut self) {
        for peer in self.peers() {
            self.audit_ask(peer, self.next);
        }
        self.audit.heard_at.fill(self.next);
    }

    fn audit_ask(&mut self, peer: usize, was: u64) {
        if self.cfg.bugs.has(Bug::NoAudit) {
            return;
        }
        let from = was
            .saturating_sub(AUDIT_SLACK_WINDOWS)
            .max(self.cfg.first_window);
        let next = self.block_of(from);
        let last = self.block_of(self.next.max(from));
        self.audit
            .asks
            .entry(peer)
            .and_modify(|ask| {
                ask.next = ask.next.min(next);
                ask.last = ask.last.max(last);
            })
            .or_insert(Ask { next, last });
    }

    /// The first and the last block to audit with `peer`, of what is owed and what is asked.
    fn audit_blocks(&self, peer: usize) -> Option<(u64, u64)> {
        let owed = self.unaudited.with(peer).and_then(|owed| owed.due());
        let owed = owed.map(|(next, to)| (self.block_of(next), self.block_of(to - 1)));
        let ask = self.audit.asks.get(&peer).map(|ask| (ask.next, ask.last));
        match (owed, ask) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            (a, b) => a.or(b),
        }
    }

    /// Whether an audit with `peer` is going on or about to begin: a search that its claim shows
    /// a difference to start would look at the same windows.
    pub(super) fn audit_covers(&self, peer: usize) -> bool {
        if self.cfg.bugs.has(Bug::NoAudit) {
            return false;
        }
        let due = self.audit.run.is_none() && self.audit_ready(peer);
        due || (self.audit_active() && self.audit.run.as_ref().is_some_and(|a| a.peer == peer))
    }

    /// Whether an audit with `peer` may begin: the first block of it has left memory, the peer was
    /// heard and is not waiting out a wait, and the node is not adopting windows it skipped, which
    /// the audit is to cover too.
    fn audit_ready(&self, peer: usize) -> bool {
        self.audit_blocks(peer)
            .is_some_and(|(first, _)| first < self.digested_blocks())
            && self
                .audit
                .retry
                .get(&peer)
                .is_none_or(|at| self.ticks >= *at)
            && !self.power.skipping()
            && self.heard_within(peer, SEARCH_STEP_TICKS)
            && self
                .audit
                .wait
                .get(&peer)
                .is_none_or(|(_, until)| self.ticks >= *until)
    }

    /// Whether the audit has blocks of the inputs still asked and its peer is answering: a replay does not begin yet, so
    /// that the proofs of all of them are taken in by one. Not while a search goes on, as the audit stands still then.
    pub(super) fn audit_holds(&self) -> bool {
        if self.search.is_some() {
            return false;
        }
        let Some(audit) = self.audit.run.as_ref() else {
            return false;
        };
        // A peer that has not answered for `SEARCH_STEP_TICKS` (or is slow to read its log) does
        // not hold the node's replay up: the proofs that come later are taken in by another.
        if self.ticks.saturating_sub(audit.moved) > SEARCH_STEP_TICKS {
            return false;
        }
        match audit.stage {
            Stage::Settle { .. } => false,
            Stage::Digests | Stage::Inputs { .. } => true,
            Stage::Claims { .. } => !audit.inputs.is_empty(),
        }
    }

    /// Whether a replay from `first` that could begin now waits for an audit. Proofs owed in more than
    /// one older block, with a peer heard again that is to be audited, hold it as an audit under way
    /// does: it would begin from this window, with a second replay of the lane for the older ones.
    /// The wait is `AUDIT_HOLD_TICKS` at most, and it does not outlast the session that holds the
    /// block of `first`: with the log shut the window would wait `DEEP_COOLDOWN` ticks more to be read again
    /// (seed 26702339, where the replay of a proof held for two ticks ended 26 s after its peer's).
    pub(super) fn replay_held(&mut self, first: u64) -> bool {
        let older = self.audit_open() && self.owed_blocks_before(first) > 1;
        if !self.audit_holds() && !older {
            return false;
        }
        let from = *self.held_from.get_or_insert(self.ticks);
        let closing = first < self.data_floor()
            && self
                .deep
                .is_some_and(|until| until <= self.ticks.saturating_add(1));
        self.ticks.saturating_sub(from) < AUDIT_HOLD_TICKS && !closing
    }

    /// Whether an audit is going on and its peer answered within `SEARCH_STEP_TICKS`.
    pub(super) fn audit_active(&self) -> bool {
        self.audit
            .run
            .as_ref()
            .is_some_and(|a| self.ticks.saturating_sub(a.moved) <= SEARCH_STEP_TICKS)
    }

    /// Whether an audit is going on whose peer answers at once: a search waits for it. One that has
    /// asked everything, or whose last question is `SEARCH_RESEND_TICKS` old, does not hold a search
    /// up: a peer that answered each question a little before its time ran out kept a node from
    /// comparing records with every other peer for as many times that as the audit had blocks
    /// (seed 31351111, 18 ticks).
    pub(super) fn audit_goes_on(&self) -> bool {
        self.audit.run.as_ref().is_some_and(|a| {
            !matches!(a.stage, Stage::Settle { .. })
                && self.ticks.saturating_sub(a.moved) < SEARCH_RESEND_TICKS
        })
    }

    /// Drops an audit whose next headers are in logs that are not read yet, or that a node whose log
    /// failed was making (what it did not cover stays owed).
    pub(super) fn audit_yield(&mut self) {
        self.audit.run = None;
        self.audit.read = None;
        self.audit.reading.clear();
    }

    /// Whether a peer is to be asked about a silence or a restart, or an audit is about to begin.
    pub(super) fn audit_open(&self) -> bool {
        !self.cfg.bugs.has(Bug::NoAudit)
            && (!self.audit.asks.is_empty()
                || self.peers().into_iter().any(|p| self.audit_ready(p)))
    }

    /// The number of blocks, before the one of `window`, that windows owed a proof are in.
    pub(super) fn owed_blocks_before(&self, window: u64) -> usize {
        let blocks: BTreeSet<u64> = self
            .owed
            .keys()
            .filter(|w| **w < window)
            .map(|w| self.block_of(*w))
            .collect();
        blocks.len()
    }

    /// The peer of an audit that wants the headers of windows older than memory, and the windows
    /// of its next ask that the node does not hold.
    pub(super) fn audit_wants_log(&self) -> Option<(usize, Vec<u64>)> {
        let audit = self.audit.run.as_ref()?;
        match &audit.stage {
            Stage::Inputs {
                step: InputStep::Heads { found, at },
                ..
            } => {
                let missing: Vec<u64> = self
                    .heads_batch(found, *at)
                    .into_iter()
                    .filter(|w| *w < self.normal_horizon() && !self.holds(*w))
                    .collect();
                (!missing.is_empty()).then_some((audit.peer, missing))
            }
            _ => None,
        }
    }

    /// The peer of an audit whose next headers cannot be compared before a tick, and that tick.
    fn audit_closed(&self) -> Option<(usize, u64)> {
        let audit = self.audit.run.as_ref()?;
        match &audit.stage {
            Stage::Inputs {
                step: InputStep::Heads { found, at },
                ..
            } => self
                .heads_closed(audit.peer, found, *at)
                .map(|until| (audit.peer, until)),
            _ => None,
        }
    }

    // ---- the audit begins, goes on and ends ----

    /// The part of a tick that belongs to the audit.
    pub(super) fn audit_tick(&mut self) {
        let now = self.ticks;
        self.audit
            .wait
            .retain(|_, (_, until)| now < until.saturating_add(DEEP_BACKOFF_MAX));
        self.audit.cache.take_if(|(_, until, _)| now >= *until);
        // A read with no ranges to wait for is done.
        if self.audit.read.as_ref().is_some_and(|r| r.left.is_empty()) {
            self.claim_read_finish();
        }
        if self.search.is_some() {
            // A search goes on: the audit asks nothing, and the time does not count for its peer.
            if let Some(audit) = self.audit.run.as_mut() {
                audit.moved += 1;
            }
            return;
        }
        let Some(audit) = self.audit.run.as_ref() else {
            self.audit_begin();
            return;
        };
        if let Stage::Settle { until } = audit.stage {
            if now >= until {
                self.audit_finish();
            }
            return;
        }
        if let Some((peer, until)) = self.audit_closed() {
            // As a search is (`search_put_off`): the headers are in logs that are not read before
            // `until`, and the audit begins again then.
            self.audit_yield();
            self.audit_wait(peer);
            if let Some((_, at)) = self.audit.wait.get_mut(&peer) {
                *at = (*at).max(until);
            }
            return;
        }
        let patience = match audit.stage {
            Stage::Inputs {
                step: InputStep::Heads { .. },
                ..
            } => SEARCH_TIMEOUT_TICKS,
            _ => SEARCH_STEP_TICKS,
        };
        let (peer, since) = (audit.peer, now.saturating_sub(audit.moved));
        if since >= patience {
            if self.audit_gives_up() || self.audit_cut_short() {
                return;
            }
            // A peer that was heard and did not answer waits as a search's does; one that went
            // quiet again is held to nothing, and the audit begins again when it speaks.
            self.audit_yield();
            if self.heard_within(peer, patience) {
                self.audit_wait(peer);
            }
            return;
        }
        if since % SEARCH_RESEND_TICKS == 0 {
            self.audit_send();
        }
    }

    /// The peer answered for the claims of some blocks and then stopped: the audit is of the blocks
    /// before the one it stopped at, and goes on to their inputs. The rest is for the next audit,
    /// which would else begin at the first block again and spend the same bytes on the same blocks.
    /// False if the peer answered for none.
    fn audit_cut_short(&mut self) -> bool {
        let Some(audit) = self.audit.run.as_mut() else {
            return false;
        };
        let Stage::Claims { at, .. } = audit.stage else {
            return false;
        };
        let Some(end) = audit.claims.get(at).copied().filter(|_| at > 0) else {
            return false;
        };
        audit.end = end;
        audit.claims.truncate(at);
        audit.inputs.retain(|block| *block < end);
        self.audit.read = None;
        self.audit.reading.clear();
        self.audit_next_input(0);
        true
    }

    /// The peer does not answer for the block the audit is at, though it is heard and this node had
    /// waited, before the audit began, for as long as the bucket of answered bytes takes to fill: it
    /// never does, and the audit goes on past the block. False if it may answer yet (the bucket
    /// was spent on blocks of this audit; what the inputs half asks for is paid by the ticks
    /// the node waits for it), or if it gives no digests, so that there is no block to pass over.
    fn audit_gives_up(&mut self) -> bool {
        let Some(audit) = self.audit.run.as_ref() else {
            return false;
        };
        let peer = audit.peer;
        let waited = self.audit.wait.get(&peer).map_or(0, |(wait, _)| *wait);
        if waited < ANSWER_FILL_TICKS || !self.heard_within(peer, SEARCH_STEP_TICKS) {
            return false;
        }
        match audit.stage {
            Stage::Claims { at, .. } if !audit.answered => self.audit_pass_claims(at),
            Stage::Inputs { at, .. } => {
                if let Some(block) = audit.inputs.get(at).copied() {
                    self.audit_passes(peer, block);
                }
                self.audit_next_input(at + 1);
            }
            _ => return false,
        }
        true
    }

    /// Passes over the block of the claims half the audit is at, which stays owed.
    fn audit_pass_claims(&mut self, at: usize) {
        let Some(audit) = self.audit.run.take() else {
            return;
        };
        self.audit.read = None;
        self.audit.reading.clear();
        if let Some(block) = audit.claims.get(at).copied() {
            self.audit_passes(audit.peer, block);
        }
        self.audit_next_claim(audit, at + 1);
    }

    /// The peer says the heads of its claims for a block take more bytes than it ever answers with.
    pub(super) fn on_claims_too_large(&mut self, from: usize, block: u64) {
        let Some(audit) = self.audit.run.as_ref() else {
            return;
        };
        let Stage::Claims {
            at,
            step: ClaimStep::Compare { theirs: None, .. },
        } = &audit.stage
        else {
            return;
        };
        if audit.peer == from && audit.claims.get(*at) == Some(&block) {
            let at = *at;
            self.audit_pass_claims(at);
        }
    }

    /// Begins an audit with the peer of those whose windows were not compared that was audited
    /// longest ago, when blocks of them have left memory.
    fn audit_begin(&mut self) {
        if self.cfg.bugs.has(Bug::NoAudit) || self.search.is_some() || self.halted() {
            return;
        }
        let candidate = self
            .peers()
            .into_iter()
            .filter(|peer| self.audit_ready(*peer))
            .filter_map(|peer| Some((peer, self.audit_blocks(peer)?)))
            .min_by_key(|(peer, _)| (self.audit.audited.get(*peer).copied().unwrap_or(0), *peer));
        let Some((peer, (first, last))) = candidate else {
            return;
        };
        let ticks = self.ticks;
        let end = self
            .digested_blocks()
            .min(last + 1)
            .min(first + AUDIT_BLOCKS);
        self.audit_begins(peer, self.block_windows(first).0);
        if let Some(at) = self.audit.audited.get_mut(peer) {
            *at = ticks;
        }
        self.audit.run = Some(Audit {
            peer,
            moved: ticks,
            first,
            end,
            claims: Vec::new(),
            inputs: Vec::new(),
            stage: Stage::Digests,
            answered: false,
            asked: Vec::new(),
        });
        self.audit_send();
    }

    /// Asks the peer the question the audit is at.
    fn audit_send(&mut self) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        let peer = audit.peer;
        let mut message = None;
        let mut sent = 0u64;
        match audit.stage.clone() {
            Stage::Digests => {
                let count = u32::try_from(audit.end - audit.first).unwrap_or(u32::MAX);
                message = Some(Message::DigestAsk {
                    first: audit.first,
                    count,
                });
                sent = DIGEST_ASK_BYTES;
            }
            Stage::Claims { at, step } => {
                let Some(block) = audit.claims.get(at).copied() else {
                    self.audit.run = Some(audit);
                    return;
                };
                match step {
                    ClaimStep::Compare { own, theirs } => {
                        if theirs.is_none() {
                            message = Some(Message::ClaimsAsk { block });
                            sent = CLAIMS_ASK_BYTES;
                        }
                        if own.is_none() && self.audit.read.is_none() {
                            self.start_claim_read(block, Why::Own);
                        }
                    }
                    ClaimStep::Fetch { keys, at: k, .. } => {
                        if let Some((member, lane, window, hash)) = keys.get(k).copied() {
                            message = Some(Message::ClaimAsk {
                                member,
                                lane,
                                window,
                                hash,
                            });
                            sent = CLAIM_ASK_BYTES;
                        }
                    }
                }
            }
            Stage::Inputs { at, step } => {
                let Some(block) = audit.inputs.get(at).copied() else {
                    self.audit.run = Some(audit);
                    return;
                };
                let (_, block_end) = self.block_windows(block);
                match step {
                    InputStep::Scan { next, .. } => {
                        let end = block_end.min(self.next);
                        audit.asked = (next..end).take(PROBE_WINDOWS).collect();
                        message = Some(Message::Probe {
                            windows: audit.asked.clone(),
                        });
                        sent = 512;
                    }
                    InputStep::Heads { found, at: k } => {
                        audit.asked = self.heads_batch(&found, k);
                        if audit.asked.iter().all(|w| self.holds(*w)) {
                            message = Some(Message::HeadsAsk {
                                windows: audit.asked.clone(),
                            });
                            sent = 512;
                        }
                    }
                }
            }
            Stage::Settle { .. } => {}
        }
        self.audit.run = Some(audit);
        if let Some(message) = message {
            self.audit.stats.sent += sent;
            self.send(peer, message);
        }
    }

    fn audit_wait(&mut self, peer: usize) {
        let wait = self
            .audit
            .wait
            .get(&peer)
            .map_or(SEARCH_WAIT_TICKS, |(wait, _)| wait.saturating_mul(2))
            .min(DEEP_BACKOFF_MAX);
        self.audit
            .wait
            .insert(peer, (wait, self.ticks.saturating_add(wait)));
    }

    /// The audit is over: what it covered is not owed any more.
    fn audit_finish(&mut self) {
        let Some(audit) = self.audit.run.take() else {
            return;
        };
        self.audit.stats.audits += 1;
        self.audit.stats.blocks += audit.end.saturating_sub(audit.first);
        self.audit.stats.claim_blocks += audit.claims.len() as u64;
        self.audit.stats.input_blocks += audit.inputs.len() as u64;
        if let Some(ask) = self.audit.asks.get_mut(&audit.peer) {
            ask.next = ask.next.max(audit.end);
            if ask.next > ask.last {
                self.audit.asks.remove(&audit.peer);
            }
        }
        let covered = self.block_windows(audit.end).0;
        self.audit_covered(audit.peer, covered);
        // An audit the peer answered is over: what it covered is not asked again, and the next
        // one is of the blocks that left memory since. Only a peer that did not answer waits
        // (`audit_tick`).
        self.audit.wait.remove(&audit.peer);
        self.out.push(Action::Publish(Notice::Audit {
            peer: audit.peer,
            first: audit.first,
            end: audit.end,
            claims: audit.claims.len() as u64,
            inputs: audit.inputs.len() as u64,
        }));
    }

    /// The next block of the claims, or the inputs half, or the end.
    fn audit_next_claim(&mut self, mut audit: Audit, at: usize) {
        if at < audit.claims.len() {
            audit.stage = Stage::Claims {
                at,
                step: ClaimStep::Compare {
                    own: None,
                    theirs: None,
                },
            };
            audit.moved = self.ticks;
            self.audit.run = Some(audit);
            self.audit_send();
            return;
        }
        self.audit.run = Some(audit);
        self.audit_next_input(0);
    }

    /// The next block of the inputs, or the end.
    fn audit_next_input(&mut self, at: usize) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        audit.moved = self.ticks;
        audit.asked.clear();
        match audit.inputs.get(at).copied() {
            Some(block) => {
                audit.stage = Stage::Inputs {
                    at,
                    step: InputStep::Scan {
                        next: self.block_windows(block).0,
                        found: Vec::new(),
                    },
                };
                self.audit.run = Some(audit);
                self.audit_send();
            }
            None => {
                audit.stage = Stage::Settle {
                    until: self.ticks + AUDIT_SETTLE_TICKS,
                };
                self.audit.run = Some(audit);
            }
        }
    }

    // ---- what a peer asks ----

    /// A peer asks for the digests of some blocks: those the node has, from the first, in a row.
    pub(super) fn on_digest_ask(&mut self, from: usize, first: u64, count: u32) {
        let count = u64::from(count).min(AUDIT_BLOCKS);
        // Blocks older than the digests kept are not held: the answer begins at the oldest held,
        // and the asker leaves the blocks before it.
        let held = self.digested_blocks().saturating_sub(DIGEST_KEEP_BLOCKS);
        let end = first.saturating_add(count);
        let begin = first.max(held).min(end);
        let mut entries = Vec::new();
        for block in begin..end {
            match self.digest_of(block) {
                Some(d) => entries.push(d),
                None => break,
            }
        }
        if self.answer_fits(from, entries.len() * BLOCK_DIGEST_BYTES) {
            self.audit.stats.served += (entries.len() * BLOCK_DIGEST_BYTES) as u64;
            self.send(
                from,
                Message::Digests {
                    first: begin,
                    entries,
                },
            );
        }
    }

    /// A peer asks for the heads of the claims its log holds for a block.
    pub(super) fn on_claims_ask(&mut self, from: usize, block: u64) {
        if !self.audit.digests.blocks.contains_key(&block) {
            return;
        }
        match self.audit.cache.as_ref() {
            Some((cached, _, held)) if *cached == block => {
                let held = held.clone();
                self.give_heads(from, block, &held);
            }
            _ => {
                self.start_claim_read(block, Why::Heads(from));
            }
        }
    }

    /// A peer asks for the whole claim a head named.
    pub(super) fn on_claim_ask(&mut self, from: usize, key: Key) {
        let block = self.block_of(key.2);
        if !self.audit.digests.blocks.contains_key(&block) {
            return;
        }
        match self.audit.cache.as_ref() {
            Some((cached, _, held)) if *cached == block => {
                let held = held.clone();
                self.give_claim(from, key, &held);
            }
            _ => {
                self.start_claim_read(block, Why::Claim(from, key));
            }
        }
    }

    fn give_heads(&mut self, to: usize, block: u64, held: &[Held]) {
        let entries: Vec<ClaimHead> = held
            .iter()
            .map(|(member, lane, claim)| ClaimHead {
                member: *member,
                lane: *lane,
                window: claim.body.window.number,
                hash: claim_hash(*lane, &claim.body, &claim.cover, &claim.tag),
                tag: claim.tag,
                cover: claim.cover.clone(),
            })
            .collect();
        let cost: usize = entries.iter().map(head_bytes).sum();
        if cost > ANSWER_BURST_BYTES {
            // More than a full bucket: it is answered for never, and the peer is not left waiting.
            self.send(to, Message::ClaimsTooLarge { block });
        } else if self.answer_fits(to, cost) {
            self.audit.stats.served += cost as u64;
            self.send(to, Message::ClaimHeads { block, entries });
        }
    }

    fn give_claim(&mut self, to: usize, key: Key, held: &[Held]) {
        let found = held.iter().find(|(member, lane, claim)| {
            (*member, *lane, claim.body.window.number) == (key.0, key.1, key.2)
                && claim_hash(*lane, &claim.body, &claim.cover, &claim.tag) == key.3
        });
        let Some((member, lane, claim)) = found else {
            return;
        };
        let cost = claim_bytes(*lane, &claim.body, &claim.cover).len() + 8;
        if self.answer_fits(to, cost) {
            self.audit.stats.served += cost as u64;
            self.send(
                to,
                Message::ClaimGive {
                    member: *member,
                    lane: *lane,
                    body: claim.body.clone(),
                    cover: claim.cover.clone(),
                    tag: claim.tag,
                },
            );
        }
    }

    // ---- reading the claims of a block of the log ----

    /// Asks for the ranges of the log that hold the claims of a block. False if a read is going
    /// on already (the node reads one block of claims at a time).
    fn start_claim_read(&mut self, block: u64, why: Why) -> bool {
        if self.audit.read.is_some() {
            return false;
        }
        let ranges: Vec<(u64, u64)> = self.index.claim_ranges(block).to_vec();
        let mut left = BTreeSet::new();
        for (start, end) in ranges {
            self.audit.reading.insert(start, end - start);
            self.audit.stats.read_bytes += end - start;
            left.insert(start);
            self.out.push(Action::ReadLog {
                offset: start,
                len: end - start,
            });
        }
        self.audit.stats.reads += 1;
        self.audit.read = Some(ClaimRead {
            block,
            left,
            got: Vec::new(),
            why,
        });
        true
    }

    /// A range of the log that holds claims came back.
    pub(super) fn on_claim_range(&mut self, offset: u64, bytes: &[u8]) {
        let Some(len) = self.audit.reading.remove(&offset) else {
            return;
        };
        let (log_frames, used, tail) = frames(bytes);
        let whole = u64::try_from(bytes.len()).is_ok_and(|n| n == len)
            && tail == Tail::Clean
            && used == bytes.len();
        let parsed: Option<Vec<Held>> = log_frames.iter().map(|p| parse_claim(p)).collect();
        let (Some(parsed), true) = (parsed, whole) else {
            self.audit.read = None;
            self.audit.reading.clear();
            self.set_phase(Phase::Damaged);
            return;
        };
        if let Some(read) = self.audit.read.as_mut() {
            read.got.extend(parsed);
            read.left.remove(&offset);
        }
        if self.audit.read.as_ref().is_some_and(|r| r.left.is_empty()) {
            self.claim_read_finish();
        }
    }

    /// Every range of the claims of a block is in: they go to whoever wanted them.
    fn claim_read_finish(&mut self) {
        let Some(read) = self.audit.read.take() else {
            return;
        };
        let ClaimRead {
            block, got, why, ..
        } = read;
        match why {
            Why::Own => self.audit_own_read(block, got),
            Why::Heads(to) => {
                self.give_heads(to, block, &got);
                self.audit.cache = Some((block, self.ticks + SERVE_TICKS, got));
            }
            Why::Claim(to, key) => {
                self.give_claim(to, key, &got);
                self.audit.cache = Some((block, self.ticks + SERVE_TICKS, got));
            }
        }
    }

    // ---- the claims half ----

    /// The node's own claims of the block the audit is at came back.
    fn audit_own_read(&mut self, block: u64, got: Vec<Held>) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        if let Stage::Claims {
            at,
            step: ClaimStep::Compare { own, .. },
        } = &mut audit.stage
        {
            if audit.claims.get(*at) == Some(&block) {
                *own = Some(got);
            }
        }
        self.audit.run = Some(audit);
        self.audit_compare();
    }

    /// The peer sent the heads of the claims of its log for a block.
    pub(super) fn on_claim_heads(&mut self, from: usize, block: u64, entries: Vec<ClaimHead>) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        let size = self.cfg.keep_windows.max(1);
        let (first, end) = self.block_windows(block);
        let shaped = entries.len() as u64 <= size * 2 * MAX_MEMBERS as u64
            && entries.iter().all(|h| {
                h.member < self.cfg.members
                    && h.window >= first
                    && h.window < end
                    && match h.lane {
                        LaneKind::Live => h.cover.is_empty(),
                        LaneKind::Compare => h.cover.len() == self.index_of(h.window) + 1,
                    }
            });
        let mut taken = false;
        if let Stage::Claims {
            at,
            step: ClaimStep::Compare { theirs, .. },
        } = &mut audit.stage
        {
            if audit.peer == from
                && audit.claims.get(*at) == Some(&block)
                && theirs.is_none()
                && shaped
            {
                self.audit.stats.received += entries.iter().map(head_bytes).sum::<usize>() as u64;
                *theirs = Some(entries);
                audit.answered = true;
                audit.moved = self.ticks;
                taken = true;
            }
        }
        self.audit.run = Some(audit);
        if taken {
            self.audit_compare();
        }
    }

    /// With the heads of the peer and the node's own claims of a block, the claims of one member
    /// for one window that contradict: the same cover and another claim, or covers that cross.
    /// One whole claim is asked for each member.
    fn audit_compare(&mut self) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        let Stage::Claims { at, step } = audit.stage.clone() else {
            self.audit.run = Some(audit);
            return;
        };
        let ClaimStep::Compare {
            own: Some(own),
            theirs: Some(theirs),
        } = step
        else {
            self.audit.run = Some(audit);
            return;
        };
        let me = self.cfg.id;
        let mut keys: Vec<Key> = Vec::new();
        let mut seen = 0u64;
        for head in &theirs {
            if head.member == me
                || self.equivocators.contains(&head.member)
                || seen >> head.member & 1 == 1
            {
                continue;
            }
            let mine: Vec<&Claim> = own
                .iter()
                .filter(|(m, l, c)| {
                    (*m, *l, c.body.window.number) == (head.member, head.lane, head.window)
                })
                .map(|(_, _, c)| c)
                .collect();
            let same = mine
                .iter()
                .any(|c| claim_hash(head.lane, &c.body, &c.cover, &c.tag) == head.hash);
            let contradicts = mine.iter().any(|c| {
                matches!(
                    c.cover.relation(&head.cover),
                    Relation::Equal | Relation::Cross
                )
            });
            if !same && contradicts {
                keys.push((head.member, head.lane, head.window, head.hash));
                seen |= 1 << head.member;
            }
        }
        if keys.is_empty() {
            self.audit_next_claim(audit, at + 1);
            return;
        }
        audit.stage = Stage::Claims {
            at,
            step: ClaimStep::Fetch { own, keys, at: 0 },
        };
        audit.moved = self.ticks;
        self.audit.run = Some(audit);
        self.audit_send();
    }

    /// The peer gave a whole claim it named in its heads.
    pub(super) fn on_claim_give(
        &mut self,
        from: usize,
        member: usize,
        lane: LaneKind,
        claim: Claim,
    ) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        let Stage::Claims {
            at,
            step: ClaimStep::Fetch { own, keys, at: k },
        } = audit.stage.clone()
        else {
            self.audit.run = Some(audit);
            return;
        };
        let window = claim.body.window.number;
        let wanted = keys.get(k).copied();
        let asked = wanted.is_some_and(|key| {
            key.0 == member
                && key.1 == lane
                && key.2 == window
                && key.3 == claim_hash(lane, &claim.body, &claim.cover, &claim.tag)
        });
        let ok = audit.peer == from && asked && self.audit_claim_ok(member, lane, &claim);
        if !ok {
            self.audit.run = Some(audit);
            return;
        }
        self.audit.stats.received +=
            (claim_bytes(lane, &claim.body, &claim.cover).len() + 8) as u64;
        // Each of the node's own claims of the member for the window, and then the peer's: two that
        // contradict are the proof.
        for (m, l, mine) in &own {
            if (*m, *l, mine.body.window.number) == (member, lane, window) {
                self.note_claim(member, lane, mine);
            }
        }
        self.note_claim(member, lane, &claim);
        self.log_audit_claim(member, lane, &claim);
        audit.moved = self.ticks;
        if k + 1 < keys.len() {
            audit.stage = Stage::Claims {
                at,
                step: ClaimStep::Fetch {
                    own,
                    keys,
                    at: k + 1,
                },
            };
            self.audit.run = Some(audit);
            self.audit_send();
        } else {
            self.audit_next_claim(audit, at + 1);
        }
    }

    /// Whether a claim a peer gave for the audit is the member's: its tag, the shape of its
    /// cover and a window of the run. Like `claim_ok`, but for a window that is not in memory.
    fn audit_claim_ok(&mut self, member: usize, lane: LaneKind, claim: &Claim) -> bool {
        let window = claim.body.window.number;
        let shape = member < self.cfg.members
            && window >= self.cfg.first_window
            && window < self.next
            && claim.body.origin == origin_of(member)
            && match lane {
                LaneKind::Live => claim.cover.is_empty(),
                LaneKind::Compare => {
                    let bits = self.member_bits();
                    claim.cover.len() == self.index_of(window).saturating_add(1)
                        && claim.cover.runs().iter().all(|r| {
                            (r.cell.present | r.cell.void) & !bits == 0
                                && r.cell.present & r.cell.void == 0
                        })
                }
            };
        if !shape {
            self.refused_bounds += 1;
            return false;
        }
        if !self.auth.verify(
            member,
            &claim_bytes(lane, &claim.body, &claim.cover),
            &claim.tag,
        ) {
            self.refused_unsigned += 1;
            return false;
        }
        true
    }

    /// Writes a claim the audit took in to the log, as `on_checkpoint` writes one, within the
    /// member's bucket of claims.
    fn log_audit_claim(&mut self, member: usize, lane: LaneKind, claim: &Claim) {
        let mut w = Writer::default();
        w.u8(TAG_CLAIM)
            .u8(u8::try_from(member).unwrap_or(u8::MAX))
            .u8(lane.tag());
        put_body(&mut w, &claim.body);
        put_cover(&mut w, &claim.cover);
        put_tag(&mut w, &claim.tag);
        let cost = w.0.len() + store::FRAME_OVERHEAD;
        match self.claim_budget.get_mut(member) {
            Some(budget) if *budget >= cost => {
                *budget -= cost;
                self.write(File::Log, &w.0);
                self.unsynced.push(Pending::Kept);
                self.note_logged(member, lane, claim);
            }
            _ => self.throttled += 1,
        }
    }

    // ---- the digests are answered ----

    /// The peer answered the ask for digests: the blocks that differ are the ones to look into.
    pub(super) fn on_digests(&mut self, from: usize, first: u64, entries: &[BlockDigest]) {
        let Some(mut audit) = self.audit.run.take() else {
            return;
        };
        // The peer may begin later than asked: the blocks before are older than the digests it
        // keeps, and are passed over.
        let left = audit.end.saturating_sub(first);
        if audit.peer != from
            || !matches!(audit.stage, Stage::Digests)
            || first < audit.first
            || first > audit.end
            || entries.len() as u64 > left
        {
            self.audit.run = Some(audit);
            return;
        }
        let skipped = first > audit.first;
        for block in audit.first..first {
            self.audit_passes(from, block);
        }
        audit.first = first;
        self.audit.stats.received += (entries.len() * BLOCK_DIGEST_BYTES) as u64;
        // Blocks the peer has no digests of yet are for the next audit.
        audit.end = audit.first + entries.len() as u64;
        for (block, theirs) in (audit.first..audit.end).zip(entries) {
            // One the node itself no longer keeps the digests of cannot be compared.
            let Some(mine) = self.digest_of(block) else {
                self.audit_passes(from, block);
                continue;
            };
            if mine.claims != theirs.claims {
                audit.claims.push(block);
            }
            // The planted bug `NoOldSearch` leaves a difference older than memory unsearched,
            // whichever way it would be.
            if mine.inputs != theirs.inputs && !self.cfg.bugs.has(Bug::NoOldSearch) {
                audit.inputs.push(block);
            }
        }
        // The blocks after those the peer has digests of, as far as the question or the gap goes on,
        // have not left memory (or not at the peer): their windows are asked for directly, so that
        // the proofs of the whole gap come in together.
        if !self.cfg.bugs.has(Bug::NoOldSearch) {
            let last = self.block_of(self.next.saturating_sub(1));
            let room = AUDIT_BLOCKS.saturating_sub(audit.inputs.len() as u64);
            let asked = self.audit.asks.get(&from).map(|ask| ask.last);
            let gap: Vec<u64> = (audit.end..=last)
                .take_while(|b| asked >= Some(*b) || self.block_not_compared(from, *b))
                .take(usize::try_from(room).unwrap_or(0))
                .collect();
            audit.inputs.extend(gap);
        }
        audit.moved = self.ticks;
        if entries.is_empty() && !skipped {
            // The peer has no digest of these blocks yet: asked again after a while.
            let at = self.ticks + SEARCH_STEP_TICKS;
            self.audit.retry.insert(from, at);
            return;
        }
        self.audit_next_claim(audit, 0);
    }

    // ---- the inputs half ----

    /// The peer answered a probe of the points of a block of the audit: true if the audit took
    /// it.
    pub(super) fn audit_points(&mut self, from: usize, entries: &[(u64, Point)]) -> bool {
        let Some(mut audit) = self.audit.run.take() else {
            return false;
        };
        let Stage::Inputs {
            at,
            step: InputStep::Scan { mut found, .. },
        } = audit.stage.clone()
        else {
            self.audit.run = Some(audit);
            return false;
        };
        let shaped = audit.peer == from
            && !audit.asked.is_empty()
            && entries.len() <= audit.asked.len()
            && entries.iter().zip(&audit.asked).all(|((w, _), a)| w == a);
        if !shaped {
            self.audit.run = Some(audit);
            return true;
        }
        self.audit.stats.received += (entries.len() * POINT_BYTES) as u64;
        for (w, theirs) in entries {
            if self
                .point_at(*w)
                .is_none_or(|mine| mine.inputs != theirs.inputs)
            {
                found.push(*w);
            }
        }
        let block = audit.inputs.get(at).copied().unwrap_or(0);
        let block_end = self.block_windows(block).1.min(self.next);
        let reached = audit.asked.get(entries.len().saturating_sub(1)).copied();
        let more = reached.map(|w| w + 1).filter(|n| *n < block_end);
        audit.moved = self.ticks;
        audit.asked.clear();
        match more {
            Some(n) if entries.len() == PROBE_WINDOWS => {
                audit.stage = Stage::Inputs {
                    at,
                    step: InputStep::Scan { next: n, found },
                };
            }
            _ if found.is_empty() => {
                self.audit.run = Some(audit);
                self.audit_next_input(at + 1);
                return true;
            }
            _ => {
                audit.stage = Stage::Inputs {
                    at,
                    step: InputStep::Heads { found, at: 0 },
                };
            }
        }
        self.audit.run = Some(audit);
        self.audit_send();
        true
    }

    /// The peer answered an ask for headers of the audit: true if the audit took it.
    pub(super) fn audit_heads(&mut self, from: usize, entries: &[(usize, SignedHeader)]) -> bool {
        let Some(mut audit) = self.audit.run.take() else {
            return false;
        };
        let Stage::Inputs {
            at,
            step: InputStep::Heads { found, at: k },
        } = audit.stage.clone()
        else {
            self.audit.run = Some(audit);
            return false;
        };
        let stray = entries
            .iter()
            .any(|(_, signed)| !audit.asked.contains(&signed.header.window));
        if audit.peer != from || audit.asked.is_empty() || stray {
            self.audit.run = Some(audit);
            return true;
        }
        let asked = std::mem::take(&mut audit.asked);
        if !asked.iter().all(|w| self.holds(*w)) {
            // The node's own headers are not in memory: it reads its log first.
            audit.asked = asked;
            self.audit.run = Some(audit);
            return true;
        }
        self.audit.stats.received += (entries.len() * HEADER_ENTRY_BYTES) as u64;
        audit.moved = self.ticks;
        self.heads_proofs(entries, &asked);
        let k = k + asked.len();
        if k < found.len() {
            audit.stage = Stage::Inputs {
                at,
                step: InputStep::Heads { found, at: k },
            };
            self.audit.run = Some(audit);
            self.audit_send();
        } else {
            self.audit.run = Some(audit);
            self.audit_next_input(at + 1);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: u64) -> Hash {
        let mut h = [0u8; 32];
        h[..8].copy_from_slice(&n.to_le_bytes());
        h
    }

    // REQ: OA-NOD-040
    #[test]
    fn late_entries_are_counted_for_the_blocks_held_and_a_pruned_block_gives_its_count_back() {
        // Derivation: two entries come in for each block as it is made, over the retention
        // (`DIGEST_KEEP_BLOCKS`, 1,890) and 400 blocks more: 4,580 entries, more than
        // `LATE_CLAIMS_MAX` (4,096) in the node's life, and 3,780 at most held at once. The blocks
        // and late sets held never pass the retention, the count is the size of the sets held,
        // and no entry is refused. Without the prune the count only goes up, the 2,049th block's
        // entries are refused for good, and the blocks held grow without end.
        let mut d = Digests::default();
        let total = DIGEST_KEEP_BLOCKS + 400;
        for block in 0..total {
            d.blocks.insert(
                block,
                BlockDigest {
                    inputs: [0; 32],
                    claims: [0; 32],
                },
            );
            d.prune((block + 1).saturating_sub(DIGEST_KEEP_BLOCKS));
            for k in 0..2 {
                assert!(d.take_late(block, entry(block * 2 + k)), "block {block}");
            }
            let held: usize = d.late.values().map(BTreeSet::len).sum();
            assert_eq!(d.late_count, held, "block {block}");
            assert_eq!(
                d.blocks.len() as u64,
                (block + 1).min(DIGEST_KEEP_BLOCKS),
                "block {block}"
            );
        }
        assert_eq!(d.blocks.keys().next(), Some(&(total - DIGEST_KEEP_BLOCKS)));
        assert_eq!(d.late_count, 2 * DIGEST_KEEP_BLOCKS as usize);
        // Blocks let go give their entries back, and an entry is taken in a recent block after.
        d.prune(total - 10);
        assert_eq!(d.late_count, 20);
        assert_eq!(d.blocks.len(), 10);
        assert!(d.take_late(total - 1, entry(u64::MAX)));
        assert_eq!(d.late_count, 21);
        // At the cap an entry is refused, and taken again once blocks are let go.
        for k in 0..LATE_CLAIMS_MAX as u64 {
            d.take_late(total - 1, entry(1_000_000 + k));
        }
        assert_eq!(d.late_count, LATE_CLAIMS_MAX);
        assert!(!d.take_late(total - 1, entry(u64::MAX - 1)));
        d.prune(total);
        assert_eq!(d.late_count, 0);
        assert!(d.take_late(total, entry(u64::MAX - 1)));
    }
}
