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
//! - **The set of a window only grows.** Each member freezes a summary of the reports it holds
//!   once a window is ready. A node waits [`ABSENT_NS`] for the summary of each member, then
//!   adopts the window with the summaries it holds; the set of members it used is the window's
//!   cover, and travels with the checkpoint. A summary that comes later is added: the node goes
//!   back to its state before that window (a snapshot in memory for the last
//!   [`KEEP_WINDOWS`] windows, its own log further back), adopts the union, replays the windows
//!   after it and publishes revised checkpoints, each with a cover strictly larger than the one it
//!   replaces. Nodes that can talk end at the same union in any order of messages. Checkpoints
//!   are compared for a compute fault only when the window and its inputs are the same; a
//!   different set is a difference of inputs and never an alarm. A member that is silent costs
//!   nobody anything; the authority removes only a member that is wrong or damaged
//!   (`Event::Revoke`).
//! - **Peers are compared by what they published.** A node is named for a compute fault only
//!   when two peers that agree hold another state for the same inputs; an even split is reported
//!   and decided by nobody.
//! - **A restarted node is not trusted** until its comparison checkpoints have matched the
//!   peers' `SHADOW_MATCHES` times in a row.
//!
//! - **Who said it.** A summary and a checkpoint carry a tag of the member they are of, made and
//!   checked through an [`Auth`] the node is given (`auth.rs`); what does not verify is dropped and
//!   counted, whoever passed it on. The simulator's tag stands in for a signature; no cryptography
//!   is written here.
//! - **A member's part of a window only goes up**: nothing, one summary, void. Two different
//!   summaries signed by one member for a window, or one that lists a report of another window, make
//!   it void for that window; the proof is logged, synced, passed on and published, and the
//!   member's reports are left out of the window (`on_summary`, `on_report`, `make_void`).
//! - **What a peer can make a node hold is bounded**: windows within a fixed range, leaves up to
//!   `Engine::MAX_ITEMS`, a few claims per checkpoint, a bucket for what it logs, and 64 members.
//!
//! A snapshot of an engine is an in-memory copy, so a restart replays the node's own log.

mod audit;
pub mod auth;
mod deep;
pub mod engine;
mod index;
mod revise;
mod search;
pub mod store;
pub mod types;

pub use audit::{
    claim_hash, AuditStats, AUDIT_BLOCKS, AUDIT_SLACK_WINDOWS, BLOCK_DIGEST_BYTES,
    DIGEST_KEEP_BLOCKS, LATE_CLAIMS_MAX,
};
pub use auth::Auth;
pub use engine::Engine;
pub use index::{frame_claim, frame_window};
pub use search::{
    ANSWER_BURST_BYTES, ANSWER_REFILL_BYTES, PROBE_WINDOWS, SEARCH_AFTER_TICKS,
    SEARCH_HEADS_WINDOWS, SEARCH_SCAN_WINDOWS, SEARCH_STEP_TICKS, SEARCH_TIMEOUT_TICKS,
    SEARCH_WAIT_TICKS,
};
pub use types::{
    Action, BlockDigest, Cell, ClaimHead, Cover, Event, File, LaneKind, Message, Notice, Phase,
    Point, Proof, Relation, Run, Signed, SignedHeader, SummaryHeader, Tag,
};

use crate::lane::Summary;
use oa_record::{
    agreed_checkpoint, compare, leaf_hash_parts, majority_checkpoint, Agreement, CheckpointBody,
    Hash, InputHasher, Majority, Shadow, Verdict, Window, WINDOW_NS,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use store::{frame, frames, Reader, Tail, Writer};

/// The timer period of a node: 1 s, one feed cutoff.
pub const TICK_MS: u64 = 1_000;
/// Windows of state a node keeps behind the one it is adopting (5 minutes at 5 s a window): the
/// depth a revision goes back to from memory.
pub const KEEP_WINDOWS: u64 = 64;
/// Snapshots of the comparison lane kept for each of the newest windows. Behind them only the
/// windows whose number is a multiple of a step that doubles each time the age doubles are kept
/// (`snap_step`), so the copies held grow with the logarithm of the memory and not with it: an
/// engine that copies its memory (the regional lane's is 17 MB) cannot hold one for each of 64
/// windows, let alone for a whole log.
pub const SNAPS_NEWEST: u64 = 8;
/// The distance between the windows whose snapshots are kept at an age: 1 for the newest
/// [`SNAPS_NEWEST`] windows, then 2 for ages 8 to 15, 4 for 16 to 31, and so on. Steps are powers
/// of two, so a window that is not a multiple of one is not a multiple of any after it: what is
/// dropped is never wanted again.
pub const fn snap_step(age: u64) -> u64 {
    if age < SNAPS_NEWEST {
        1
    } else {
        1 << (age.ilog2() - SNAPS_NEWEST.ilog2() + 1)
    }
}
/// Whether the snapshot of `window` is kept by the node that is on `next`, the window it adopts
/// next, with `keep` windows of memory: the age of a window is how many windows were adopted
/// after it. Within `keep` it is as `snap_step` says. Behind `keep` one is kept for each
/// doubling of the age: those at a multiple of the largest power of two not above the age, so
/// that a revision of a window of any age goes back to a snapshot near it, and not to the
/// start, at the cost of a copy of the lane for each doubling of the run's length. The steps are
/// powers of two that do not decrease with the age, so a window that is dropped is never
/// wanted again, as within `keep`. Windows are counted from the first the lane adopts.
pub const fn snap_kept(window: u64, next: u64, keep: u64) -> bool {
    let age = next.saturating_sub(window.saturating_add(1));
    let mut step = snap_step(age);
    if age >= keep && age > 0 {
        let doubled = 1u64 << age.ilog2();
        if doubled > step {
            step = doubled;
        }
    }
    window % step == 0
}
/// Ticks a node keeps the blocks of its log in memory after it read them (60 s), and ticks it
/// waits after that before it reads again.
pub const DEEP_TICKS: u64 = 60;
pub const DEEP_COOLDOWN: u64 = 20;
/// Blocks of windows of the log a session of reads holds at most, and blocks a replay holds at
/// once: the one it adopts in and the next, read ahead. A block is [`Config::keep_windows`]
/// windows, 64 for a node, 5 minutes of them.
pub const SESSION_BLOCKS: u64 = 4;
pub const REPLAY_BLOCKS: u64 = 2;
/// Ticks after the one a revision in the second lane began in that it may begin again, from an
/// older window that changed.
pub const REPLAY_AGAIN_TICKS: u64 = 2;
/// Ticks a session holds a block at least before it lets it go for another that is wanted, and
/// the blocks a session reads at most: each of its places filled again every time it may be.
pub const SESSION_STAY: u64 = 6;
pub const SESSION_READS: u64 = SESSION_BLOCKS * (DEEP_TICKS / SESSION_STAY + 1);
/// The longest a member that made a node read its log for nothing can be made to wait before it
/// can cause another read: the wait doubles with each, from the 80 ticks a read costs, up to an
/// hour.
pub const DEEP_BACKOFF_MAX: u64 = 3_600;
/// Ticks after its end that such a wait is remembered (5 h). A member that lets its wait be
/// forgotten gets the short ones again, 7 reads for the 5 hours: fewer than the hourly reads it gets
/// by going on.
pub const DEEP_FORGET_TICKS: u64 = 5 * DEEP_BACKOFF_MAX;
/// Windows by which two nodes may be apart without one asking the other for what it no longer
/// holds: a question about a window this much older than its memory makes it read its log.
pub const DEEP_MARGIN: u64 = 2;
/// Ticks without a message from a member after which the node stops asking it for what the
/// others hold (30 s).
pub const SILENT_TICKS: u64 = 30;
/// How long past the readiness of a window a node waits for the summary of each member before it
/// adopts the window without it: 10 s of the node's own time.
pub const ABSENT_NS: u64 = 10_000_000_000;
/// The most distinct claims one member can make a node keep for one checkpoint: two that
/// contradict are the proof, and the rest are revisions that came in turn.
pub const MAX_CLAIMS: usize = 4;
/// What one member can make a node write to its log with the checkpoints it sends: a bucket of
/// 128 KB that fills 2 KB each tick (an honest member sends about 0.05 KB a second).
pub const CLAIM_BUCKET_BYTES: usize = 128 * 1024;
pub const CLAIM_REFILL_BYTES: usize = 2 * 1024;
/// Ticks in a window period (5 s of 1 s).
pub const WINDOW_TICKS: u64 = WINDOW_NS as u64 / 1_000_000 / TICK_MS;
/// Ticks a bucket takes to fill from empty, and so how long a member's budget counts as run out
/// after the last thing of its that was not kept: a refill of one summary a window period.
pub const fn budget_episode_ticks(keep_windows: u64) -> u64 {
    (keep_windows + SUMMARY_AHEAD_WINDOWS + 1) * WINDOW_TICKS
}
/// Windows ahead of the one a node is on that a summary of a peer is kept for. An honest member
/// signs a window once it is ready, so its summary is for a window a node is on or a few ahead
/// of, when its feed is a little late; a summary for one further ahead is not kept (and not
/// charged), and is asked for again when the node comes to the window. Without this a member
/// could sign valid summaries for every window the bounds allow, `3 * keep + 2` of them, and each
/// peer would keep the 16 the bucket holds of whichever reached it first: peers holding
/// different member sets for the same windows, and comparing no two of them.
pub const SUMMARY_AHEAD_WINDOWS: u64 = 4;
/// The bytes of a summary of `items` reports as the log holds it: a leaf is 32 bytes, the rest
/// (window, input hash, count, member, tag, frame) 80.
pub const fn summary_bytes_of(items: usize) -> usize {
    items * 32 + 80
}
/// What one member may make a node keep of summaries and proofs against it, for an engine and a
/// memory of `keep_windows`: the bucket's size and the bytes it fills each tick. A summary of the
/// most reports a window holds (`Engine::MAX_ITEMS`) is `one`; a window period fills `one`, and
/// the bucket holds one for each window the node takes a summary of at once.
///
/// Why the bucket cannot run out for a member that signs only what is valid. Every summary
/// charged to a member is for a window of its own that the node does not hold a summary of
/// yet: a second one for a window makes the member void, through the other bucket, and costs a
/// proof of two headers, and one that is held, or one passed on by another member, is not
/// charged again. The windows a node takes summaries for are those from the oldest it keeps
/// (`next - keep_windows`) to `SUMMARY_AHEAD_WINDOWS` past the one it is on (`next`), which are
/// `keep_windows + SUMMARY_AHEAD_WINDOWS + 1` windows, and a new one opens each time the node
/// adopts a window, which a node does once a window period when it keeps up with its feed. So
/// in any `T` ticks a member is charged for at most `keep_windows + SUMMARY_AHEAD_WINDOWS + 1`
/// summaries, plus one for each window the node adopts in `T`, and the bucket holds the first
/// and the refill (one for each window period) fills the second. However such a member orders
/// its summaries, or hoards them, each node keeps every one on arrival, so nodes do not hold
/// different sets of the windows they keep. The argument does not cover a node that opens
/// windows faster than its feed gives them, and a restart refills the buckets: see OA-NOD-028.
///
/// The summaries of windows older than memory, which a node takes while it holds blocks of its log, are
/// charged to a second bucket of the same size and refill (`Bucket::Old`). They are none of the
/// windows counted above: charged to the first, a node back from a cut-off emptied it with them,
/// and refused the member's summaries of the windows in its memory, which its peers held, for as
/// long as the member signed full windows (seed 28611365). The log keeps every summary charged, so
/// a window is charged once to one of the two: together they let in one summary for each window
/// the network has had, and in a day at most twice what one bucket lets in.
pub const fn summary_budget(max_items: usize, keep_windows: u64) -> (usize, usize) {
    let one = summary_bytes_of(max_items);
    (
        one * (keep_windows as usize + SUMMARY_AHEAD_WINDOWS as usize + 1),
        one.div_ceil(WINDOW_TICKS as usize),
    )
}
/// Which of a member's buckets a thing is charged to: summaries of the windows in memory and ahead,
/// summaries of older windows, or proofs against the member.
#[derive(Clone, Copy)]
enum Bucket {
    Summaries,
    Old,
    Proofs,
}

/// The most members a network has: a set of members is a `u64`.
pub const MAX_MEMBERS: usize = 64;
/// Messages of one kind a node sends in a tick to ask for what it lacks.
pub const PULL_BATCH: usize = 8;
/// Leaf hashes in one request.
pub const REQUEST_LEAVES: usize = 256;

/// The tag of a feed batch in the log (the simulator reads the log back with it).
pub const TAG_BATCH: u8 = 1;
const TAG_SUMMARY: u8 = 2;
/// The tag of an adopted window in the log, and of a revised one (the simulator reads them back).
pub const TAG_ADOPT: u8 = 3;
const TAG_PEER_SUMMARY: u8 = 4;
const TAG_CLAIM: u8 = 5;
pub const TAG_REVISE: u8 = 6;
const TAG_VOID: u8 = 7;

/// A bug planted to show the checks can fail. Each is consulted at one place only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold enum, size guard waived: configuration
pub enum Bug {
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
    /// A summary that comes after its window was adopted is not added to the window.
    NeverRevise,
    /// A revision drops a member the window had, in the place of one it adds.
    ShrinkRevision,
    /// Checkpoints of different sets are compared as if they were of one.
    SetsIgnored,
    /// The first summary of a member for a window is kept and a different one is ignored.
    FirstSummaryWins,
    /// A summary or a checkpoint of a member that a peer passes on is taken on the peer's word.
    TrustRelay,
    /// Only the members that listed a report are asked for it.
    AskListersOnly,
    /// The members not heard from are left out of the list a majority is counted of.
    UnheardLeftOut,
    /// A revision that goes back far adopts all its windows in one tick, in the lane it goes
    /// on in, and not a few each tick.
    NoReplayBudget,
    /// A difference between two records older than memory is not searched for.
    NoOldSearch,
    /// A claim held by half of the members, and not more than half, is decided.
    NameOnHalf,
    /// A restarted node is trusted at its eleventh match, one short of the twelve.
    TrustAfterEleven,
    /// A restarted node counts its matches without the row: a window that does not match does
    /// not set the count back.
    MatchesNotInARow,
    /// The first comparison lane adopts no new window while a second lane replays.
    FirstLaneWaits,
    /// A read of the log is of the whole log, a block after another, and not of the blocks asked
    /// about.
    WholeLogRead,
    /// A node that hears again from a peer after a cut-off longer than its memory does not
    /// audit the blocks that left memory meanwhile.
    NoAudit,
    /// A member that ran out of its byte budget is given no more: what it sends is refused for good.
    BudgetStaysEmpty,
    /// Summaries of windows older than memory are charged to the bucket of those in memory.
    OneSummaryBucket,
}

/// A set of planted bugs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: configuration
pub struct Bugs(u32);

impl Bugs {
    pub const fn none() -> Self {
        Self(0)
    }

    pub const fn with(self, bug: Bug) -> Self {
        Self(self.0 | (1 << bug as u32))
    }

    pub const fn has(self, bug: Bug) -> bool {
        self.0 & (1 << bug as u32) != 0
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
    /// Windows of snapshots, reports and summaries kept behind the window being adopted.
    pub keep_windows: u64,
    pub bugs: Bugs,
}

/// Up to `count` of the entries, starting at a place that moves on with `turn`, so that over
/// the ticks every entry is taken.
fn rotate(list: &[u64], turn: u64, count: usize) -> Vec<u64> {
    if list.len() <= count {
        return list.to_vec();
    }
    let start = usize::try_from(turn).unwrap_or(0).wrapping_mul(count) % list.len();
    list.iter()
        .cycle()
        .skip(start)
        .take(count)
        .copied()
        .collect()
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

fn put_cover(w: &mut Writer, cover: &Cover) {
    w.u32(u32::try_from(cover.runs().len()).unwrap_or(u32::MAX));
    cover.runs().iter().for_each(|run| {
        w.u32(run.count).u64(run.cell.present).u64(run.cell.void);
    });
}

fn get_cover(r: &mut Reader) -> Option<Cover> {
    let count = r.u32()? as usize;
    let mut runs = Vec::new();
    for _ in 0..count {
        runs.push(Run {
            count: r.u32()?,
            cell: Cell {
                present: r.u64()?,
                void: r.u64()?,
            },
        });
    }
    Some(Cover::from_runs(runs))
}

/// The header of a summary: what a member signs for it.
pub fn header_of(summary: &Summary) -> SummaryHeader {
    SummaryHeader {
        window: summary.window,
        count: u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX),
        inputs: summary.inputs,
    }
}

/// The bytes a member signs for a header: a domain string, the window, the number of leaves and
/// the hash of them. `InputHasher` is SHA-256 over a domain string and the leaf hashes, 32 bytes
/// each, in the order of the sorted list, so two lists of different content give different
/// hashes unless SHA-256 collides; it is not a sum or an XOR of the leaves, and the order is part
/// of it. The hash does not hold the count, so the header carries it beside the hash (lists of
/// different lengths are different byte strings at 32 bytes a leaf, so they hash differently
/// too). A node that holds the leaves checks them against the hash (`summary_ok`), so the
/// signature covers the leaf list as much as a signature over all of it would.
pub fn header_bytes(header: &SummaryHeader) -> Vec<u8> {
    let mut w = Writer::default();
    w.bytes(b"openatca.node.summary-header\0")
        .u64(header.window)
        .u32(header.count)
        .hash(&header.inputs);
    w.0
}

/// The bytes a member signs for a summary of a window.
pub fn summary_bytes(summary: &Summary) -> Vec<u8> {
    header_bytes(&header_of(summary))
}

/// The bytes a member signs for a checkpoint it publishes.
pub fn claim_bytes(lane: LaneKind, body: &CheckpointBody, cover: &Cover) -> Vec<u8> {
    let mut w = Writer::default();
    w.bytes(b"openatca.node.claim\0").u8(lane.tag());
    put_body(&mut w, body);
    put_cover(&mut w, cover);
    w.0
}

fn put_summary(w: &mut Writer, summary: &Summary) {
    w.u64(summary.window)
        .u32(u32::try_from(summary.leaves.len()).unwrap_or(u32::MAX));
    summary.leaves.iter().for_each(|leaf| {
        w.hash(leaf);
    });
}

fn get_summary(r: &mut Reader) -> Option<Summary> {
    let window = r.u64()?;
    let count = r.u32()? as usize;
    let mut leaves = Vec::new();
    for _ in 0..count {
        leaves.push(r.hash()?);
    }
    Some(summary_of(window, leaves))
}

fn put_tag(w: &mut Writer, tag: &Tag) {
    w.bytes(tag);
}

fn get_tag(r: &mut Reader) -> Option<Tag> {
    r.bytes()?.try_into().ok()
}

fn put_signed(w: &mut Writer, signed: &Signed) {
    put_summary(w, &signed.summary);
    put_tag(w, &signed.tag);
}

fn get_signed(r: &mut Reader) -> Option<Signed> {
    Some(Signed {
        summary: get_summary(r)?,
        tag: get_tag(r)?,
    })
}

fn put_header(w: &mut Writer, signed: &SignedHeader) {
    w.u64(signed.header.window)
        .u32(signed.header.count)
        .hash(&signed.header.inputs);
    put_tag(w, &signed.tag);
}

fn get_header(r: &mut Reader) -> Option<SignedHeader> {
    Some(SignedHeader {
        header: SummaryHeader {
            window: r.u64()?,
            count: r.u32()?,
            inputs: r.hash()?,
        },
        tag: get_tag(r)?,
    })
}

/// The header a member signed in a summary, with its tag.
fn signed_header(signed: &Signed) -> SignedHeader {
    SignedHeader {
        header: header_of(&signed.summary),
        tag: signed.tag,
    }
}

fn put_proof<E: Engine>(w: &mut Writer, member: usize, window: u64, proof: &Proof<E::Item>) {
    w.u8(u8::try_from(member).unwrap_or(u8::MAX)).u64(window);
    match proof {
        Proof::Two { a, b } => {
            w.u8(0);
            put_header(w, a);
            put_header(w, b);
        }
        Proof::Wrong { summary, item } => {
            w.u8(1);
            put_signed(w, summary);
            w.bytes(&E::encode_item(item));
        }
    }
}

fn get_proof<E: Engine>(r: &mut Reader) -> Option<(usize, u64, Proof<E::Item>)> {
    let member = usize::from(r.u8()?);
    let window = r.u64()?;
    let proof = match r.u8()? {
        0 => Proof::Two {
            a: get_header(r)?,
            b: get_header(r)?,
        },
        1 => Proof::Wrong {
            summary: get_signed(r)?,
            item: E::decode_item(r.bytes()?)?,
        },
        _ => return None,
    };
    Some((member, window, proof))
}

/// A checkpoint with the members it was built from, and the tag of the member it is of.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per claim held
pub struct Claim {
    pub body: CheckpointBody,
    pub cover: Cover,
    pub tag: Tag,
}

/// What a checkpoint is worth against an older one of the same window: the record size of the
/// live lane, and the member-windows of the comparison lane, which grow with every revision.
fn rank(lane: LaneKind, body: &CheckpointBody, cover: &Cover) -> u64 {
    match lane {
        LaneKind::Live => body.size,
        LaneKind::Compare => cover.weight(),
    }
}

/// A checkpoint of its own that a node holds.
// A7.2: cold struct, size guard waived: one per window and lane
struct Own {
    body: CheckpointBody,
    cover: Cover,
    /// Counts the checkpoints derived for this window and lane: a sync that finishes for an older
    /// one does not make a newer one sendable.
    version: u64,
    /// On disk and may be sent. False for a checkpoint that differs from the one the marks say
    /// was published (it is never sent again) or that is not yet synced.
    sendable: bool,
    /// The node's own work this time differs from what it published before the restart: it is
    /// not a claim the node makes and is left out of the comparisons.
    diverged: bool,
    /// The node's tag on this version, made once when it is first wanted and kept with the mark.
    tag: Option<Tag>,
}

/// What waits for a sync before it is sent.
#[derive(Clone, Copy, Debug)]
// A7.2: cold enum, size guard waived: one per write
enum Pending {
    Checkpoint(LaneKind, u64, u64),
    Summary(u64),
    /// A checkpoint a peer gave, now on disk: it may be passed on.
    Claim(usize, LaneKind, u64),
    /// A proof that a member is void, now on disk: it may be passed on.
    Void(usize, u64),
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
    /// The latest mark of each checkpoint: its rank, the hash of the body and the node's tag.
    marked: BTreeMap<(LaneKind, u64), (u64, Hash, Tag)>,
    /// What each member gave directly (the claim with the largest cover), and every distinct claim
    /// about a member's checkpoint (given directly or passed on).
    direct: BTreeMap<(usize, LaneKind, u64), Claim>,
    claims: BTreeMap<(usize, LaneKind, u64), Vec<Claim>>,
    /// Relays owed: (peer, member, lane, window) the peer has not yet answered.
    relay_todo: BTreeSet<(usize, usize, LaneKind, u64)>,
    /// The summaries held, each with the tag of its member; one for a member and window, and when
    /// a member signed two, the first it was heard to sign (the proof is in `voids`).
    summaries: BTreeMap<(u64, usize), Signed>,
    /// The windows a member is void for, each with the proof.
    voids: BTreeMap<(u64, usize), Proof<E::Item>>,
    items: BTreeMap<(u64, Hash), E::Item>,
    revoked: BTreeMap<usize, u64>,
    dirty: BTreeSet<(LaneKind, u64)>,
    named: BTreeSet<(usize, LaneKind, u64)>,
    reported: BTreeSet<(u8, LaneKind, u64)>,
    equivocators: BTreeSet<usize>,
    ticks: u64,
    rejected: u64,
    /// What each adopted window was built from (whose summaries, and who is void), from the first
    /// window, as runs.
    cells: Cover,
    /// The leaves each adopted window holds, for the windows still held.
    unions: BTreeMap<u64, BTreeSet<Hash>>,
    /// The comparison lane before each window still held, and before the first.
    snaps: BTreeMap<u64, E::Snap>,
    genesis: E::Snap,
    /// The tick at which each window's own summary was frozen.
    frozen_at: BTreeMap<u64, u64>,
    /// The windows whose own summary is not on disk yet: it is given to nobody. A crash would take
    /// it, the node would freeze another one after its restart (the reports it had received are
    /// gone with it), and two summaries of one window are the proof that a member lies.
    unsynced_own: BTreeSet<u64>,
    /// The sync of a restart that is not done yet: until it is the node sends nothing. What it read
    /// may be in the memory of the system only (the process stopped, the machine did not), and
    /// a loss of power would take it, with a summary a peer was given.
    start_sync: Option<u64>,
    /// Adopted windows that may lack a member's summary the node now holds.
    stale: BTreeSet<u64>,
    last_revise_tick: u64,
    /// The revision going on in a second comparison lane, if there is one.
    replay: Option<revise::Replaying<E>>,
    /// Windows the comparison lane adopted again in the tick that is going on.
    replayed_tick: u64,
    /// The next window the revision in a second lane adopts (`u64::MAX` with none): the node
    /// holds what it has of the windows from it on.
    replay_at: u64,
    /// The horizon of the node when the revision in a second lane began.
    replay_floor: u64,
    /// The oldest window in memory when the node last dropped what it no longer holds.
    kept_from: u64,
    /// The tick before which the node does not go back again: the windows the last revision
    /// replayed, over [`Engine::REPLAY_WINDOWS_PER_TICK`], after it.
    replay_ready: u64,
    last_idle_tick: u64,
    last_absent: u64,
    revisions: u64,
    /// Windows already counted by a restarted node that were adopted again.
    rechecks: BTreeSet<u64>,
    /// The tick of the last message from each member.
    last_heard: Vec<u64>,
    /// Windows adopted whole whose reports are not all held now, that keep a revision from going over them
    /// (a report of a window long adopted that was lost, say): asked for like those of a stale one.
    blocked: BTreeSet<u64>,
    /// The blocks of the log read for such a window, each with the tick it was asked for.
    lost_read: BTreeMap<u64, u64>,
    /// The tick a late summary of a window came, for the windows adopted without it.
    stale_since: BTreeMap<u64, u64>,
    /// The tick the blocks of the session are dropped again, while one is held.
    deep: Option<u64>,
    /// Whether the reads of a session are on their way.
    deep_reading: bool,
    /// The peers whose messages about windows older than memory ask for the log, and the windows
    /// they asked about.
    deep_wanted_by: BTreeSet<usize>,
    deep_wanted: BTreeSet<u64>,
    /// Where in the log the frames of each block of windows are.
    index: index::LogIndex,
    /// Where in the log the newest frame of each window's set is, for the sets a read brought.
    union_at: BTreeMap<u64, u64>,
    /// The length of the log: where the next frame is written.
    log_len: u64,
    /// The blocks a session holds, with the tick each was read, those it waits for, and those a
    /// replay holds and waits for.
    session: BTreeMap<u64, u64>,
    session_wait: BTreeSet<u64>,
    replay_blocks: BTreeSet<u64>,
    replay_wait: BTreeSet<u64>,
    /// The reads on their way: the offset of each, with its block and length; and for each block
    /// that is loading, the reads it has left.
    reading: BTreeMap<u64, (u64, u64)>,
    loading: BTreeMap<u64, usize>,
    /// The members the read now going on is for, one bit each: those whose checkpoints want
    /// windows older than memory, and those whose messages asked about them.
    deep_blame: u64,
    /// Times the node went back to a window older than memory, those of them that had windows to
    /// replay, and the two counts when this read began.
    deep_gain: u64,
    deep_replays: u64,
    deep_gain_at_read: (u64, u64),
    /// For each member whose checkpoints or questions made the node read its log for nothing:
    /// how long it had to wait the last time (the level), and the tick it can cause another.
    deep_backoff: BTreeMap<usize, (u64, u64)>,
    deep_ready: u64,
    deep_sessions: u64,
    auth: Arc<dyn Auth>,
    /// Bytes of checkpoints each member may still make the node write to its log: a bucket that
    /// [`CLAIM_REFILL_BYTES`] fills each tick up to [`CLAIM_BUCKET_BYTES`].
    claim_budget: Vec<usize>,
    /// Larger checkpoints of a member that were held in memory and not logged (nor passed on)
    /// because its bucket was empty.
    throttled: u64,
    /// Bytes of summaries, of summaries of windows older than memory, and of proofs against it, each
    /// member may still make the node keep: buckets that [`summary_budget`] sizes and fills each tick.
    summary_budget: Vec<usize>,
    old_budget: Vec<usize>,
    proof_budget: Vec<usize>,
    /// The members whose budget has run out, each with the tick of the last thing refused: an
    /// episode lasts while something is refused within the time a bucket takes to fill, and is
    /// said once.
    budget_out: BTreeMap<usize, u64>,
    /// Summaries and proofs not kept because their member's budget was empty.
    throttled_summaries: u64,
    /// What the node dropped without keeping: not signed by the member it is of, and out of the
    /// bounds a peer may make it hold.
    refused_unsigned: u64,
    refused_bounds: u64,
    refused_ahead: u64,
    /// What the node's record holds at each window it adopted, from the first (`search.rs`).
    points: Vec<Point>,
    /// The search for the first window in which the node's record differs from a peer's, if one
    /// is going on.
    search: Option<search::Search>,
    /// For each peer whose search found nothing: how long it waits before the next, and the tick it
    /// may.
    search_wait: BTreeMap<usize, (u64, u64)>,
    /// The tick each peer was last searched with; 0 for one that never was.
    searched: Vec<u64>,
    /// For each peer whose claims show the same members in every window and a record that differs
    /// from the node's: the newest window they differ in, and the tick it was first seen.
    mismatch: BTreeMap<usize, (u64, u64)>,
    /// Bytes of answers to probes each peer may still make the node send.
    answer_budget: Vec<usize>,
    /// Windows older than memory that a proof made void a member of and the node has not adopted
    /// again yet: the node reads its log to go back over them.
    owed: BTreeMap<u64, u64>,
    /// The tick from which a replay that waits for an audit could have begun, and the one from which
    /// a window is owed, since the last revision (`AUDIT_HOLD_TICKS`).
    held_from: Option<u64>,
    owed_from: Option<u64>,
    /// Reads of the log for those that brought nothing, in a row.
    owed_futile: u32,
    /// Proofs the node made.
    proofs_made: u64,
    /// What the node keeps and does to compare old blocks of its log with a peer's (`audit.rs`).
    audit: audit::State,
}

/// The most bytes a signed header takes in a proof: a window (8), a count (4), a hash (32), a
/// tag (4 and 8) and slack.
pub const SUMMARY_HEADER_BYTES: usize = 64;
/// The most bytes a proof against a member takes: two signed headers, or one summary and the
/// report that is of another window, and the words around them.
pub const fn proof_bytes_max(max_items: usize, max_item_bytes: usize) -> usize {
    let one = summary_bytes_of(max_items);
    let two = 2 * SUMMARY_HEADER_BYTES + 16;
    let wrong = one + max_item_bytes + 16;
    if two > wrong {
        two
    } else {
        wrong
    }
}

impl<E: Engine> Machine<E> {
    /// The largest summary and the largest proof each fit a bucket that is empty to full: if
    /// they did not, a member's valid summary, or the proof that it signed two, could never be
    /// kept. Checked for each engine, at compile time, when a machine is made.
    const BUCKETS_FIT: () = {
        let (burst, _) = summary_budget(E::MAX_ITEMS, 0);
        assert!(summary_bytes_of(E::MAX_ITEMS) <= burst);
        assert!(proof_bytes_max(E::MAX_ITEMS, E::MAX_ITEM_BYTES) <= burst);
    };

    /// A node. Refused: no members, more than [`MAX_MEMBERS`], or an id that is not one of them.
    pub fn new(cfg: Config, engine: E, auth: Arc<dyn Auth>) -> Result<Self, String> {
        let () = Self::BUCKETS_FIT;
        let (burst, _) = summary_budget(E::MAX_ITEMS, cfg.keep_windows);
        if cfg.members == 0 || cfg.members > MAX_MEMBERS {
            return Err(format!(
                "a network has 1 to {MAX_MEMBERS} members, not {}",
                cfg.members
            ));
        }
        if cfg.id >= cfg.members {
            return Err(format!(
                "node {} is not one of {} members",
                cfg.id, cfg.members
            ));
        }
        let required = shadow_required(&cfg);
        let next = cfg.first_window;
        let genesis = engine.snapshot()?;
        let members = cfg.members;
        let audit = audit::State::new(cfg.first_window, members);
        Ok(Self {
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
            voids: BTreeMap::new(),
            items: BTreeMap::new(),
            revoked: BTreeMap::new(),
            dirty: BTreeSet::new(),
            named: BTreeSet::new(),
            reported: BTreeSet::new(),
            equivocators: BTreeSet::new(),
            ticks: 0,
            rejected: 0,
            cells: Cover::default(),
            unions: BTreeMap::new(),
            snaps: BTreeMap::new(),
            genesis,
            frozen_at: BTreeMap::new(),
            unsynced_own: BTreeSet::new(),
            start_sync: None,
            stale: BTreeSet::new(),
            last_revise_tick: u64::MAX,
            replay: None,
            replayed_tick: 0,
            replay_at: u64::MAX,
            replay_floor: 0,
            kept_from: 0,
            replay_ready: 0,
            last_idle_tick: 0,
            last_absent: 0,
            revisions: 0,
            rechecks: BTreeSet::new(),
            last_heard: vec![0; members],
            stale_since: BTreeMap::new(),
            blocked: BTreeSet::new(),
            lost_read: BTreeMap::new(),
            deep: None,
            deep_reading: false,
            deep_wanted_by: BTreeSet::new(),
            deep_wanted: BTreeSet::new(),
            index: index::LogIndex::default(),
            union_at: BTreeMap::new(),
            log_len: 0,
            session: BTreeMap::new(),
            session_wait: BTreeSet::new(),
            replay_blocks: BTreeSet::new(),
            replay_wait: BTreeSet::new(),
            reading: BTreeMap::new(),
            loading: BTreeMap::new(),
            deep_blame: 0,
            deep_gain: 0,
            deep_replays: 0,
            deep_gain_at_read: (0, 0),
            deep_backoff: BTreeMap::new(),
            deep_ready: 0,
            deep_sessions: 0,
            auth,
            claim_budget: vec![CLAIM_BUCKET_BYTES; members],
            throttled: 0,
            summary_budget: vec![burst; members],
            old_budget: vec![burst; members],
            proof_budget: vec![burst; members],
            budget_out: BTreeMap::new(),
            throttled_summaries: 0,
            refused_unsigned: 0,
            refused_bounds: 0,
            refused_ahead: 0,
            points: Vec::new(),
            search: None,
            search_wait: BTreeMap::new(),
            searched: vec![0; members],
            mismatch: BTreeMap::new(),
            answer_budget: vec![ANSWER_BURST_BYTES; members],
            owed: BTreeMap::new(),
            held_from: None,
            owed_from: None,
            owed_futile: 0,
            proofs_made: 0,
            audit,
        })
    }

    pub fn id(&self) -> usize {
        self.cfg.id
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

    /// What each adopted window was built from, from the first window.
    pub fn cover(&self) -> &Cover {
        &self.cells
    }

    /// Messages dropped because the tag did not verify for the member they were of.
    pub fn refused_unsigned(&self) -> u64 {
        self.refused_unsigned
    }

    /// Larger checkpoints of a member that were not logged because its bucket was empty.
    pub fn throttled(&self) -> u64 {
        self.throttled
    }

    /// Summaries and proofs not kept because the budget of their member was empty.
    pub fn throttled_summaries(&self) -> u64 {
        self.throttled_summaries
    }

    /// Messages dropped because they were outside the bounds a peer may make a node hold.
    pub fn refused_bounds(&self) -> u64 {
        self.refused_bounds
    }

    /// Summaries of a peer not kept because their window is too far ahead.
    pub fn refused_ahead(&self) -> u64 {
        self.refused_ahead
    }

    /// The summaries, voids, claims and reports the node holds, and the claims it logged: what a
    /// peer's messages can make it keep. For the bounds the tests state.
    pub fn held(&self) -> (usize, usize, usize, usize) {
        (
            self.summaries.len(),
            self.voids.len(),
            self.claims.values().map(Vec::len).sum(),
            self.items.len(),
        )
    }

    /// The claims the node holds of one member for one window, in the order it took them.
    pub fn held_claims(&self, member: usize, lane: LaneKind, window: u64) -> Vec<Claim> {
        self.claims
            .get(&(member, lane, window))
            .cloned()
            .unwrap_or_default()
    }

    /// What is left of `member`'s buckets: the one for summaries, the one for proofs, and the one
    /// for summaries of windows older than memory.
    pub fn budget_left(&self, member: usize) -> (usize, usize, usize) {
        (
            self.summary_budget.get(member).copied().unwrap_or(0),
            self.proof_budget.get(member).copied().unwrap_or(0),
            self.old_budget.get(member).copied().unwrap_or(0),
        )
    }

    /// The bytes the node holds in memory that `member` made it keep: its summaries and the
    /// proofs against it.
    pub fn held_bytes(&self, member: usize) -> usize {
        let summaries: usize = self
            .summaries
            .iter()
            .filter(|((_, m), _)| *m == member)
            .map(|(_, s)| {
                let mut w = Writer::default();
                put_signed(&mut w, s);
                w.0.len()
            })
            .sum();
        let voids: usize = self
            .voids
            .iter()
            .filter(|((_, m), _)| *m == member)
            .map(|((window, m), proof)| {
                let mut w = Writer::default();
                put_proof::<E>(&mut w, *m, *window, proof);
                w.0.len()
            })
            .sum();
        summaries + voids
    }

    /// Whether `member` is void for `window` here.
    pub fn is_void(&self, member: usize, window: u64) -> bool {
        self.voids.contains_key(&(window, member))
    }

    /// The bytes of its log the node holds in memory, as its index counts them: those of the
    /// blocks a session holds or waits for, those of the blocks a replay holds or waits for, and
    /// apart the records of the revision in a second lane, which are written when the lanes are
    /// exchanged. The log a node reads to start is not counted: it is all in memory until the
    /// first pruning.
    pub fn log_held(&self) -> (usize, usize, usize) {
        let bytes = |blocks: BTreeSet<u64>| -> usize {
            let sum: u64 = blocks.iter().map(|b| self.index.bytes(*b)).sum();
            usize::try_from(sum).unwrap_or(usize::MAX)
        };
        let session = bytes(
            self.session
                .keys()
                .chain(&self.session_wait)
                .copied()
                .collect(),
        );
        let replay = bytes(
            self.replay_blocks
                .union(&self.replay_wait)
                .copied()
                .collect(),
        );
        let revisions = self.replay.as_ref().map_or(0, |rp| rp.held_bytes());
        (session, replay, revisions)
    }

    /// The records a replay in the second lane holds until the exchange: how many, the largest
    /// in bytes, and the windows adopted again so far (a record is for one of them at most).
    pub fn log_pending(&self) -> (usize, usize, usize) {
        self.replay.as_ref().map_or((0, 0, 0), |rp| rp.pending())
    }

    /// The most bytes of the log any one block of it takes, as the index counts them.
    pub fn log_block_bytes_max(&self) -> u64 {
        self.index.largest()
    }

    /// The size of the index of the log, in ranges.
    pub fn log_index_ranges(&self) -> usize {
        self.index.ranges_held()
    }

    /// The byte ranges of the log that hold the checkpoints of members for the windows of the
    /// block of `window` (kept in the index for a later use).
    pub fn log_claim_ranges(&self, window: u64) -> Vec<(u64, u64)> {
        self.index.claim_ranges(self.block_of(window)).to_vec()
    }

    /// The byte ranges of the log that hold the frames of the block of `window`.
    pub fn log_ranges(&self, window: u64) -> Vec<(u64, u64)> {
        self.index.ranges(self.block_of(window)).to_vec()
    }

    /// The windows the node holds a snapshot of the lane for, oldest first.
    pub fn snapshot_windows(&self) -> Vec<u64> {
        self.snaps.keys().copied().collect()
    }

    /// Times the node read blocks of its log for windows older than its memory.
    pub fn deep_sessions(&self) -> u64 {
        self.deep_sessions
    }

    /// Whether the node waits for the blocks of a session it asked its log for.
    pub fn reading_log(&self) -> bool {
        self.deep_reading
    }

    /// Times the node went back and adopted windows again with summaries that came late.
    pub fn revisions(&self) -> u64 {
        self.revisions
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
        self.revoked.get(&member).is_none_or(|from| window < *from)
    }

    /// The members whose summary the window needs, as a bit each.
    fn needed_mask(&self, window: u64) -> u64 {
        (0..self.cfg.members)
            .filter(|m| self.needs(*m, window))
            .fold(0u64, |mask, m| mask | (1 << m))
    }

    /// The members void for the window, as a bit each.
    fn void_mask(&self, window: u64) -> u64 {
        self.voids
            .range((window, 0)..=(window, usize::MAX))
            .fold(0u64, |mask, ((_, m), _)| mask | (1 << m))
    }

    /// The members whose summary of the window the node holds (and the window needs, and that are
    /// not void for it).
    fn held_mask(&self, window: u64) -> u64 {
        let void = self.void_mask(window);
        (0..self.cfg.members)
            .filter(|m| self.needs(*m, window) && self.summaries.contains_key(&(window, *m)))
            .fold(0u64, |mask, m| mask | (1 << m))
            & !void
    }

    /// The place of a window among the windows adopted so far.
    fn index_of(&self, window: u64) -> u64 {
        window.saturating_sub(self.cfg.first_window)
    }

    /// What the window was adopted with (nothing, if it was not).
    fn have(&self, window: u64) -> Cell {
        if window < self.cfg.first_window {
            return Cell::default();
        }
        self.cells.get(self.index_of(window)).unwrap_or_default()
    }

    /// The cover of the comparison checkpoint of a window: the cells up to and including it.
    fn cover_through(&self, window: u64) -> Cover {
        self.cells.prefix(self.index_of(window).saturating_add(1))
    }

    /// The block of windows a window is in: [`Config::keep_windows`] windows, from the first.
    fn block_of(&self, window: u64) -> u64 {
        self.index_of(window) / self.cfg.keep_windows.max(1)
    }

    /// The windows of a block, from the first to one past the last.
    fn block_windows(&self, block: u64) -> (u64, u64) {
        let size = self.cfg.keep_windows.max(1);
        let first = self
            .cfg
            .first_window
            .saturating_add(block.saturating_mul(size));
        (first, first.saturating_add(size))
    }

    /// The windows older than memory that the blocks held from the log have, in order.
    fn held_old_windows(&self) -> Vec<u64> {
        let (floor, next) = (self.normal_horizon(), self.next);
        let blocks: BTreeSet<u64> = self
            .session
            .keys()
            .chain(&self.replay_blocks)
            .copied()
            .collect();
        blocks
            .into_iter()
            .flat_map(|block| {
                let (first, end) = self.block_windows(block);
                first..end.min(floor).min(next)
            })
            .collect()
    }

    /// Whether the blocks the node holds from its log include the block.
    fn block_held(&self, block: u64) -> bool {
        self.session.contains_key(&block) || self.replay_blocks.contains(&block)
    }

    /// Whether the node holds what it has of the window: its summaries, reports and sets. That is
    /// so for the windows of its memory (`data_floor`) and those of the blocks of its log that a
    /// session or a replay holds.
    fn holds(&self, window: u64) -> bool {
        window >= self.data_floor() || self.block_held(self.block_of(window))
    }

    fn normal_horizon(&self) -> u64 {
        self.next
            .saturating_sub(self.cfg.keep_windows)
            .max(self.cfg.first_window)
    }

    /// Ticks a node waits past the readiness of a window for each member's summary.
    fn absent_ticks(&self) -> u64 {
        ABSENT_NS / (TICK_MS * 1_000_000)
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
        if self.start_sync.is_none() {
            self.out.push(Action::Send { to, message });
        }
    }

    fn write(&mut self, file: File, payload: &[u8]) {
        let bytes = frame(payload);
        if file == File::Log {
            self.note_frame(payload, bytes.len());
        }
        self.out.push(Action::Write { file, bytes });
    }

    /// Notes in the index of the log a frame of `size` bytes written at its end.
    fn note_frame(&mut self, payload: &[u8], size: usize) {
        let start = self.log_len;
        self.log_len = start.saturating_add(size as u64);
        if let Some((window, claim)) = frame_window(payload) {
            if window >= self.cfg.first_window {
                let block = self.block_of(window);
                self.index.add(claim, block, start, self.log_len);
            }
        }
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
            Event::LogRead { offset, bytes } => self.on_log_read(offset, &bytes),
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
                let rank = r.u64()?;
                let hash = r.hash()?;
                Some((lane, window, rank, hash, get_tag(&mut r)?))
            })();
            if let Some((lane, window, rank, hash, tag)) = entry {
                self.marked.insert((lane, window), (rank, hash, tag));
            }
        }
        let (log_frames, log_len, log_tail) = frames(log);
        let mut applied = 0usize;
        // The comparison lane is built after the whole log is read: the last record of a window
        // (its adoption or its latest revision) is the set it holds, in the order of the windows.
        let mut finals: BTreeMap<u64, (Cell, Vec<E::Item>)> = BTreeMap::new();
        for payload in log_frames {
            if !self.replay(payload, &mut finals) {
                break;
            }
            applied += payload.len() + store::FRAME_OVERHEAD;
            self.note_frame(payload, payload.len() + store::FRAME_OVERHEAD);
        }
        let applied = applied.min(log_len);
        let mut rebuilt = true;
        let mut window = self.cfg.first_window;
        while let Some((cell, set)) = finals.remove(&window) {
            if !self.replay_adopt(window, cell, set) {
                rebuilt = false;
                break;
            }
            window = window.saturating_add(1);
        }
        // A damaged disk is left as it is, so that the next start finds it damaged too.
        if !rebuilt || self.damaged() || mark_tail == Tail::Corrupt || log_tail == Tail::Corrupt {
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
            let own_rank = self.own.get(&key).map(|o| rank(key.0, &o.body, &o.cover));
            match (self.marked.get(&key), own_rank) {
                (Some((marked, hash, tag)), Some(r)) if r == *marked => {
                    let same = self
                        .own
                        .get(&key)
                        .is_some_and(|o| body_hash(&o.body) == *hash);
                    let tag = *tag;
                    if let Some(o) = self.own.get_mut(&key) {
                        o.sendable = same;
                        o.diverged = !same;
                        // What the node signed before the restart is not signed again.
                        o.tag = same.then_some(tag);
                    }
                }
                // The log is ahead of the marks (a revision that was not published): publish it.
                _ => self.queue_publish(key),
            }
        }
        self.shadow_next = self.next;
        self.replayed_to = self.next;
        if !fresh {
            // What the peers did while the node was down it did not compare with them.
            for peer in self.peers() {
                self.audit_blind(peer, self.next);
            }
        }
        self.audit.heard_all_at(self.next);
        for w in self.next..self.next.saturating_add(self.cfg.keep_windows) {
            if self.summaries.contains_key(&(w, self.cfg.id)) {
                self.frozen_at.entry(w).or_insert(0);
            }
        }
        // Summaries kept in the log for windows the adoption did not use are late too.
        for window in self.normal_horizon()..self.next {
            let have = self.have(window);
            if self.held_mask(window) & !have.present != 0
                || self.void_mask(window) & !have.void != 0
            {
                self.stale.insert(window);
            }
        }
        // What the node read of its log to start is not kept beyond its memory: the index says
        // where the rest is.
        self.prune();
        if !fresh {
            // The sync that `pump` asks for next.
            self.unsynced.push(Pending::Kept);
            self.start_sync = Some(self.token + 1);
        }
        self.out.push(Action::SetTimer { after_ms: TICK_MS });
        if fresh {
            self.set_phase(Phase::Trusted);
        } else {
            self.set_phase(Phase::Shadow { matched: 0 });
        }
    }

    /// Applies one record of the log, as it was applied the first time. False if the record does
    /// not read (the log ends there). Adoptions and revisions are collected, not applied.
    fn replay(&mut self, payload: &[u8], finals: &mut BTreeMap<u64, (Cell, Vec<E::Item>)>) -> bool {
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
                let (Some(summary), Some(tag)) = (get_summary(&mut r), get_tag(&mut r)) else {
                    return false;
                };
                self.summaries
                    .insert((summary.window, self.cfg.id), Signed { summary, tag });
                true
            }
            Some(tag @ (TAG_ADOPT | TAG_REVISE)) => {
                let read = (|| {
                    let window = r.u64()?;
                    let present = r.u64()?;
                    let void = r.u64()?;
                    let count = r.u32()? as usize;
                    let mut set = Vec::new();
                    for _ in 0..count {
                        set.push(E::decode_item(r.bytes()?)?);
                    }
                    Some((window, Cell { present, void }, set))
                })();
                let Some((window, cell, set)) = read else {
                    return false;
                };
                // A revision follows the adoption it revises; an adoption cannot follow one.
                if tag == TAG_ADOPT && finals.contains_key(&window) {
                    return false;
                }
                finals.insert(window, (cell, set));
                true
            }
            Some(TAG_PEER_SUMMARY) => {
                let read = (|| {
                    let member = usize::from(r.u8()?);
                    Some((member, get_signed(&mut r)?))
                })();
                let Some((member, signed)) = read else {
                    return false;
                };
                self.summaries
                    .insert((signed.summary.window, member), signed);
                true
            }
            Some(TAG_CLAIM) => {
                let read = (|| {
                    let member = usize::from(r.u8()?);
                    let lane = LaneKind::from_tag(r.u8()?)?;
                    let body = get_body(&mut r)?;
                    let cover = get_cover(&mut r)?;
                    Some((
                        member,
                        lane,
                        Claim {
                            body,
                            cover,
                            tag: get_tag(&mut r)?,
                        },
                    ))
                })();
                let Some((member, lane, claim)) = read else {
                    return false;
                };
                self.note_logged(member, lane, &claim);
                self.keep_claim(member, lane, claim);
                true
            }
            Some(TAG_VOID) => {
                let mut r = Reader::new(payload.get(1..).unwrap_or(&[]));
                let Some((member, window, proof)) = get_proof::<E>(&mut r) else {
                    return false;
                };
                if self.proof_holds(member, window, &proof) {
                    self.voids.insert((window, member), proof);
                }
                true
            }
            _ => false,
        }
    }

    /// Adopts a window of the log in the comparison lane. False if the lane refuses it.
    fn replay_adopt(&mut self, window: u64, cell: Cell, set: Vec<E::Item>) -> bool {
        let Ok(snap) = self.engine.snapshot() else {
            return false;
        };
        match self.engine.adopt(window, &set) {
            Ok(body) => {
                self.snaps.insert(window, snap);
                self.unions
                    .insert(window, set.iter().map(E::leaf).collect());
                for item in set {
                    self.items.insert((window, E::leaf(&item)), item);
                }
                self.cells.push(cell);
                self.note_point(&body);
                let cover = self.cover_through(window);
                self.derive(LaneKind::Compare, body, cover);
                self.next = window.saturating_add(1);
                self.thin_snapshots();
                true
            }
            Err(_) => false,
        }
    }

    /// Whether the disk does not reach what was published: a marked checkpoint that replay did not
    /// derive, or derived with less than was marked.
    fn damaged(&self) -> bool {
        self.marked.iter().any(|(key, (marked, _, _))| {
            self.own
                .get(key)
                .is_none_or(|own| rank(key.0, &own.body, &own.cover) < *marked)
        })
    }

    // ---- feed ----

    fn consume(&mut self, input: &E::Input) {
        match self.engine.consume(input) {
            Ok(Some(body)) => self.derive(LaneKind::Live, body, Cover::default()),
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
    fn derive(&mut self, lane: LaneKind, body: CheckpointBody, cover: Cover) {
        let key = (lane, body.window.number);
        let version = self.own.get(&key).map_or(0, |o| o.version) + 1;
        self.dirty.insert(key);
        self.own.insert(
            key,
            Own {
                body,
                cover,
                version,
                sendable: false,
                diverged: false,
                tag: None,
            },
        );
        // During a replay the mark may already be on disk; `start` settles that after it.
        if self.phase != Phase::Starting {
            self.queue_publish(key);
        }
    }

    /// The node's tag on its checkpoint of `key`: made the first time it is wanted for the
    /// version and kept, so that a checkpoint is signed once however often it is sent.
    fn own_tag(&mut self, key: (LaneKind, u64)) -> Option<Tag> {
        let own = self.own.get(&key)?;
        if let Some(tag) = own.tag {
            return Some(tag);
        }
        let tag = self.sign_claim(key.0, &own.body, &own.cover);
        if let Some(o) = self.own.get_mut(&key) {
            o.tag = Some(tag);
        }
        Some(tag)
    }

    fn queue_publish(&mut self, key: (LaneKind, u64)) {
        let Some(tag) = self.own_tag(key) else {
            return;
        };
        let Some(own) = self.own.get(&key) else {
            return;
        };
        let version = own.version;
        let mut w = Writer::default();
        w.u8(key.0.tag())
            .u64(key.1)
            .u64(rank(key.0, &own.body, &own.cover))
            .hash(&body_hash(&own.body));
        put_tag(&mut w, &tag);
        let payload = w.0;
        self.write(File::Marks, &payload);
        if self.cfg.bugs.has(Bug::PublishBeforeSync) {
            if let Some(o) = self.own.get_mut(&key) {
                o.sendable = true;
            }
            self.broadcast_checkpoint(key);
        }
        self.unsynced
            .push(Pending::Checkpoint(key.0, key.1, version));
    }

    fn broadcast_checkpoint(&mut self, key: (LaneKind, u64)) {
        let Some((body, cover)) = self
            .own
            .get(&key)
            .map(|o| (o.body.clone(), o.cover.clone()))
        else {
            return;
        };
        let Some(tag) = self.own_tag(key) else {
            return;
        };
        for to in self.peers() {
            self.send(
                to,
                Message::Checkpoint {
                    lane: key.0,
                    body: body.clone(),
                    cover: cover.clone(),
                    tag,
                    reply: false,
                },
            );
        }
    }

    fn sign_claim(&self, lane: LaneKind, body: &CheckpointBody, cover: &Cover) -> Tag {
        self.auth.sign(self.cfg.id, &claim_bytes(lane, body, cover))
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
        // A sync makes every write before it durable, so a later one does for that of the start.
        self.start_sync.take_if(|start| token >= *start);
        for pending in list {
            match pending {
                Pending::Checkpoint(lane, window, version) => {
                    let current = self
                        .own
                        .get(&(lane, window))
                        .is_some_and(|o| o.version == version);
                    if !current {
                        continue;
                    }
                    if let Some(o) = self.own.get_mut(&(lane, window)) {
                        o.sendable = true;
                    }
                    if !self.cfg.bugs.has(Bug::PublishBeforeSync) {
                        self.broadcast_checkpoint((lane, window));
                    }
                }
                Pending::Summary(window) => {
                    self.unsynced_own.remove(&window);
                    self.broadcast_summary(window);
                }
                Pending::Void(member, window) => self.broadcast_void(member, window),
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

    /// Whether a peer may be given the summary of `member` for `window`: the node's own only once
    /// it is on disk (log first, send second).
    fn may_give(&self, member: usize, window: u64) -> bool {
        member != self.cfg.id || !self.unsynced_own.contains(&window)
    }

    fn broadcast_summary(&mut self, window: u64) {
        let Some(signed) = self.summaries.get(&(window, self.cfg.id)).cloned() else {
            return;
        };
        for to in self.peers() {
            self.send(
                to,
                Message::Summary {
                    member: self.cfg.id,
                    summary: signed.summary.clone(),
                    tag: signed.tag,
                    reply: false,
                },
            );
        }
    }

    fn broadcast_void(&mut self, member: usize, window: u64) {
        let Some(proof) = self.voids.get(&(window, member)).cloned() else {
            return;
        };
        for to in self.peers() {
            self.send(
                to,
                Message::Void {
                    member,
                    window,
                    proof: proof.clone(),
                },
            );
        }
    }

    // ---- the comparison lane: freeze, adopt, revise ----

    fn pump(&mut self) {
        loop {
            let froze = self.freeze();
            let adopted = self.adopt();
            if !(froze || adopted) {
                break;
            }
        }
        self.revise();
        self.issue_sync();
        self.evaluate();
        self.shadow_step();
    }

    /// Freezes the summaries of the windows that are ready, from the one to adopt next, each as
    /// soon as it is ready, so that waiting for a member that is gone costs one wait and not one
    /// for every window.
    fn freeze(&mut self) -> bool {
        let me = self.cfg.id;
        let mut froze = false;
        let mut window = self.next;
        let end = self.next.saturating_add(self.cfg.keep_windows);
        while window < end {
            if self.summaries.contains_key(&(window, me)) {
                window += 1;
                continue;
            }
            if !self.engine.is_ready(window) {
                break;
            }
            let local: Vec<E::Item> = self
                .engine
                .local(window)
                .into_iter()
                .filter(|item| E::verify(item, window))
                .collect();
            let summary = summary_of(window, local.iter().map(E::leaf).collect());
            // Signed once, here: the tag is kept with the summary in the log.
            let tag = self.auth.sign(me, &summary_bytes(&summary));
            let mut w = Writer::default();
            w.u8(TAG_SUMMARY);
            put_summary(&mut w, &summary);
            put_tag(&mut w, &tag);
            self.write(File::Log, &w.0);
            for item in local {
                self.items.entry((window, E::leaf(&item))).or_insert(item);
            }
            self.summaries.insert((window, me), Signed { summary, tag });
            self.frozen_at.insert(window, self.ticks);
            self.unsynced_own.insert(window);
            self.unsynced.push(Pending::Summary(window));
            froze = true;
            window += 1;
        }
        froze
    }

    /// The reports of a window's set (the union of the summaries of the members in `mask`), each
    /// verified; `None` if one is not held yet.
    fn set_of(&mut self, window: u64, mask: u64) -> Option<(Vec<E::Item>, BTreeSet<Hash>)> {
        let mut union: BTreeSet<Hash> = BTreeSet::new();
        for m in 0..self.cfg.members {
            if mask >> m & 1 == 1 {
                if let Some(signed) = self.summaries.get(&(window, m)) {
                    union.extend(signed.summary.leaves.iter().copied());
                }
            }
        }
        // Reports that reached the engine since the freeze, and any that were corrupted in the
        // meantime, are settled here: only a verified report of the union is used.
        let check = !self.cfg.bugs.has(Bug::SkipFetchedHashCheck);
        if window >= self.next {
            for item in self.engine.local(window) {
                let leaf = E::leaf(&item);
                if union.contains(&leaf) && (!check || E::verify(&item, window)) {
                    self.items.entry((window, leaf)).or_insert(item);
                }
            }
        }
        let mut set = Vec::with_capacity(union.len());
        let mut missing = false;
        for leaf in &union {
            match self.items.get(&(window, *leaf)) {
                Some(item) if !check || E::verify(item, window) => set.push(item.clone()),
                Some(_) => {
                    self.items.remove(&(window, *leaf));
                    missing = true;
                }
                None => missing = true,
            }
        }
        (!missing).then_some((set, union))
    }

    /// Adopts the next window once its own summary is frozen and each member's summary is in or
    /// has been waited for as long as `ABSENT_NS`; with the summaries it holds.
    fn adopt(&mut self) -> bool {
        if self.replay.is_some() && self.cfg.bugs.has(Bug::FirstLaneWaits) {
            return false;
        }
        let window = self.next;
        let me = self.cfg.id;
        let Some(frozen) = self.frozen_at.get(&window).copied() else {
            return false;
        };
        let void = self.void_mask(window);
        let needed = self.needed_mask(window) & !void;
        let held = self.held_mask(window);
        let waited = self.ticks.saturating_sub(frozen) >= self.absent_ticks();
        if needed & !held != 0 && !waited {
            return false;
        }
        // A member whose summary is in but whose reports are not all in is waited for as long as
        // a member whose summary is not, and left out after that.
        let mut mask = held | (1 << me);
        if waited {
            for m in 0..self.cfg.members {
                if m != me && mask >> m & 1 == 1 && self.set_of(window, 1 << m).is_none() {
                    mask &= !(1 << m);
                }
            }
        }
        let Some((set, union)) = self.set_of(window, mask) else {
            return false;
        };
        let cell = Cell {
            present: mask,
            void,
        };
        let mut w = Writer::default();
        w.u8(TAG_ADOPT)
            .u64(window)
            .u64(cell.present)
            .u64(cell.void)
            .u32(u32::try_from(set.len()).unwrap_or(u32::MAX));
        set.iter().for_each(|item| {
            w.bytes(&E::encode_item(item));
        });
        let snap = match self.engine.snapshot() {
            Ok(snap) => snap,
            Err(error) => {
                self.out.push(Action::Publish(Notice::Stuck(error)));
                self.set_phase(Phase::Stuck);
                return false;
            }
        };
        match self.engine.adopt(window, &set) {
            Ok(body) => {
                self.write(File::Log, &w.0);
                self.snaps.insert(window, snap);
                self.unions.insert(window, union);
                self.cells.push(cell);
                self.note_point(&body);
                let cover = self.cover_through(window);
                self.derive(LaneKind::Compare, body, cover);
                self.next = window.saturating_add(1);
                self.thin_snapshots();
                if mask != held | (1 << me) {
                    // A member whose summary is in and whose reports were not: added when they come.
                    self.stale.insert(window);
                }
                self.note_absent(window);
                true
            }
            Err(error) => {
                self.out.push(Action::Publish(Notice::Stuck(error)));
                self.set_phase(Phase::Stuck);
                false
            }
        }
    }

    /// Tells what the latest adopted window lacks, when that changes.
    fn note_absent(&mut self, window: u64) {
        let have = self.have(window);
        let absent = self.needed_mask(window) & !have.present & !have.void;
        if absent != self.last_absent {
            self.last_absent = absent;
            let members = (0..self.cfg.members)
                .filter(|m| absent >> m & 1 == 1)
                .collect();
            self.out
                .push(Action::Publish(Notice::Without { window, members }));
        }
    }

    /// Whether a peer's own checkpoint, for this window or a later one, covers `member`'s summary
    /// of the window: the peer adopted its reports, so it holds them.
    fn backs(&self, peer: usize, member: usize, window: u64) -> bool {
        self.direct
            .range((peer, LaneKind::Compare, window)..=(peer, LaneKind::Compare, u64::MAX))
            .next_back()
            .and_then(|(_, claim)| claim.cover.get(self.index_of(window)))
            .is_some_and(|cell| cell.present >> member & 1 == 1)
    }

    /// The leaf hashes of the set of `window` the node lacks a report for, each with a peer to ask:
    /// a member that listed it, or a peer whose checkpoint covers a member that listed it (only the
    /// latter for a report of the node's own, which it lacks only if a bit of it flipped). The
    /// peer changes from tick to tick, so one that does not answer does not hold the node up.
    fn lacking(&self, window: u64) -> Vec<(usize, Hash)> {
        let mut holders: BTreeMap<Hash, Vec<usize>> = BTreeMap::new();
        let void = self.void_mask(window);
        for m in 0..self.cfg.members {
            if !self.needs(m, window) || void >> m & 1 == 1 {
                continue;
            }
            let Some(signed) = self.summaries.get(&(window, m)) else {
                continue;
            };
            let backers: Vec<usize> = if self.cfg.bugs.has(Bug::AskListersOnly) {
                Vec::new()
            } else {
                self.peers()
                    .into_iter()
                    .filter(|q| *q != m && self.backs(*q, m, window))
                    .collect()
            };
            for leaf in &signed.summary.leaves {
                let have = self
                    .items
                    .get(&(window, *leaf))
                    .is_some_and(|item| E::verify(item, window));
                if !have {
                    let list = holders.entry(*leaf).or_default();
                    // A report of the node's own is held until a bit of it flips in memory; then
                    // it is asked of the peers that hold it, as any other, or the window could not
                    // be adopted again until it left memory and came back from the log.
                    if m != self.cfg.id {
                        list.push(m);
                    }
                    list.extend(backers.iter().copied());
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
        self.audit_heard(from);
        if let Some(heard) = self.last_heard.get_mut(from) {
            *heard = self.ticks;
        }
        match message {
            Message::Checkpoint {
                lane,
                body,
                cover,
                tag,
                reply,
            } => self.on_checkpoint(from, lane, Claim { body, cover, tag }, reply),
            Message::Relay {
                lane,
                body,
                cover,
                tag,
                reply,
            } => self.on_relay(from, lane, Claim { body, cover, tag }, reply),
            Message::Summary {
                member,
                summary,
                tag,
                reply,
            } => self.on_summary(from, member, Signed { summary, tag }, reply),
            Message::Void {
                member,
                window,
                proof,
            } => self.on_void(from, member, window, proof),
            Message::Probe { windows } => self.on_probe(from, &windows),
            Message::Points { entries } => self.on_points(from, &entries),
            Message::HeadsAsk { windows } => self.on_heads_ask(from, &windows),
            Message::Heads { entries } => self.on_heads(from, &entries),
            Message::DigestAsk { first, count } => self.on_digest_ask(from, first, count),
            Message::Digests { first, entries } => self.on_digests(from, first, &entries),
            Message::ClaimsAsk { block } => self.on_claims_ask(from, block),
            Message::ClaimHeads { block, entries } => self.on_claim_heads(from, block, entries),
            Message::ClaimAsk {
                member,
                lane,
                window,
                hash,
            } => self.on_claim_ask(from, (member, lane, window, hash)),
            Message::ClaimGive {
                member,
                lane,
                body,
                cover,
                tag,
            } => self.on_claim_give(from, member, lane, Claim { body, cover, tag }),
            Message::LogWait { ticks } => self.on_log_wait(from, ticks),
            Message::Request { window, leaves } => self.on_request(from, window, &leaves),
            Message::Report { window, items } => self.on_report(window, items),
        }
    }

    /// The latest window a peer may make the node hold something for: what it is about to adopt
    /// and the windows it freezes ahead, twice over.
    fn window_ceiling(&self) -> u64 {
        self.next
            .saturating_add(self.cfg.keep_windows.saturating_mul(2))
            .saturating_add(DEEP_MARGIN)
    }

    /// Whether a window is one a peer's message may be about.
    fn window_in_bounds(&self, window: u64) -> bool {
        window >= self.cfg.first_window && window <= self.window_ceiling()
    }

    /// The members that exist, as a mask.
    fn member_bits(&self) -> u64 {
        if self.cfg.members >= 64 {
            u64::MAX
        } else {
            (1u64 << self.cfg.members) - 1
        }
    }

    /// Whether a claim of `member` is one the node keeps: the tag is the member's over what it
    /// says, the window is in bounds, and the cover has the shape of the window's (one cell for
    /// each window from the first, naming members that exist and no one both present and void).
    /// `relayed` is whether a peer passed it on. Counts what it drops.
    fn claim_ok(&mut self, member: usize, lane: LaneKind, claim: &Claim, relayed: bool) -> bool {
        let window = claim.body.window.number;
        let shape = self.window_in_bounds(window)
            && self.holds(window)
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
        let trust = relayed && self.cfg.bugs.has(Bug::TrustRelay);
        if !trust
            && !self.auth.verify(
                member,
                &claim_bytes(lane, &claim.body, &claim.cover),
                &claim.tag,
            )
        {
            self.refused_unsigned += 1;
            return false;
        }
        true
    }

    /// Notes a claim about a member's checkpoint. Two claims of one member for one window are
    /// each other's revision (one cover inside the other) or the same claim; with the same cover
    /// and a different body, or covers neither of which is inside the other, the member has
    /// contradicted itself. Two that contradict are the proof, and a node keeps no more than
    /// [`MAX_CLAIMS`] of a member's, and no more than two once it has the proof.
    fn note_claim(&mut self, member: usize, lane: LaneKind, claim: &Claim) {
        let window = claim.body.window.number;
        let known = self.equivocators.contains(&member);
        let held = self.claims.entry((member, lane, window)).or_default();
        if held.contains(claim) {
            return;
        }
        let contradicts = |a: &Claim, b: &Claim| match a.cover.relation(&b.cover) {
            Relation::Equal => a.body != b.body,
            Relation::Cross => true,
            Relation::Under | Relation::Over => false,
        };
        let proof = held.iter().position(|e| contradicts(claim, e));
        let limit = if known { 2 } else { MAX_CLAIMS };
        if held.len() >= limit {
            // Once the set holds a pair that contradicts, nothing more is taken: the accusation
            // is made and the proof is held, and a claim that came back from a peer would only
            // swap one of the pair for another.
            let proved = held
                .iter()
                .enumerate()
                .any(|(i, a)| held.iter().skip(i + 1).any(|b| contradicts(a, b)));
            if proved {
                self.refused_bounds += 1;
                return;
            }
            // A full set still takes a claim that contradicts one of its own: the accusation is
            // made, and the claim that proves it takes the place of one that is no part of the
            // proof, so a liar cannot fill the set with growing claims and then lie unseen.
            let spare = proof.and_then(|p| (0..held.len()).rev().find(|&i| i != p));
            match spare {
                Some(i) => {
                    held.remove(i);
                }
                None => {
                    self.refused_bounds += 1;
                    return;
                }
            }
        }
        held.push(claim.clone());
        if proof.is_some() && self.equivocators.insert(member) {
            self.out.push(Action::Publish(Notice::Equivocation {
                member,
                lane,
                window,
            }));
        }
    }

    /// Keeps a checkpoint a peer gave directly, with the claims about its member: the claim with
    /// the largest cover is the one compared.
    fn keep_claim(&mut self, member: usize, lane: LaneKind, claim: Claim) {
        let window = claim.body.window.number;
        self.note_claim(member, lane, &claim);
        let key = (member, lane, window);
        let larger = self
            .direct
            .get(&key)
            .is_none_or(|d| claim.cover.relation(&d.cover) == Relation::Over);
        if larger {
            self.direct.insert(key, claim);
        }
        self.dirty.insert((lane, window));
    }

    /// Whether the node holds this claim of `member` (for the sim's record of what it dropped).
    pub fn claim_held(&self, member: usize, lane: LaneKind, body: &CheckpointBody) -> bool {
        self.claims
            .get(&(member, lane, body.window.number))
            .is_some_and(|held| held.iter().any(|c| c.body == *body))
    }

    fn on_checkpoint(&mut self, from: usize, lane: LaneKind, claim: Claim, reply: bool) {
        if claim.body.origin != origin_of(from) || !self.claim_ok(from, lane, &claim, false) {
            return;
        }
        let window = claim.body.window.number;
        let larger = self
            .direct
            .get(&(from, lane, window))
            .is_none_or(|d| claim.cover.relation(&d.cover) == Relation::Over);
        if larger {
            // What a peer says is kept on disk before it is passed on, so evidence that a member
            // told two peers different things does not die with a restart. How much one member
            // can make the node write is bounded: when its bucket is empty the claim is compared
            // from memory and not logged or passed on.
            let mut w = Writer::default();
            w.u8(TAG_CLAIM)
                .u8(u8::try_from(from).unwrap_or(u8::MAX))
                .u8(lane.tag());
            put_body(&mut w, &claim.body);
            put_cover(&mut w, &claim.cover);
            put_tag(&mut w, &claim.tag);
            let cost = w.0.len() + store::FRAME_OVERHEAD;
            match self.claim_budget.get_mut(from) {
                Some(budget) if *budget >= cost => {
                    *budget -= cost;
                    self.write(File::Log, &w.0);
                    self.unsynced.push(Pending::Claim(from, lane, window));
                    self.note_logged(from, lane, &claim);
                }
                _ => self.throttled += 1,
            }
            self.keep_claim(from, lane, claim);
        } else {
            self.note_claim(from, lane, &claim);
        }
        if reply {
            let mine = self
                .own
                .get(&(lane, window))
                .filter(|o| o.sendable)
                .map(|o| (o.body.clone(), o.cover.clone()));
            if let (Some((body, cover)), Some(tag)) = (mine, self.own_tag((lane, window))) {
                self.send(
                    from,
                    Message::Checkpoint {
                        lane,
                        body,
                        cover,
                        tag,
                        reply: false,
                    },
                );
            }
        }
    }

    fn on_relay(&mut self, from: usize, lane: LaneKind, claim: Claim, reply: bool) {
        let Some(member) = member_of(&claim.body.origin) else {
            return;
        };
        let window = claim.body.window.number;
        if member >= self.cfg.members || member == self.cfg.id {
            return;
        }
        if !self.claim_ok(member, lane, &claim, true) {
            return;
        }
        self.note_claim(member, lane, &claim);
        self.relay_todo.remove(&(from, member, lane, window));
        if reply {
            // The answer is the claim the node heard from the member, which the peer may lack; a
            // node that heard none gives the peer's back, so that the peer knows it came and does
            // not send it every tick for ever, ahead of the claims it has yet to send.
            let mine = self
                .direct
                .get(&(member, lane, window))
                .cloned()
                .unwrap_or(claim);
            self.send(
                from,
                Message::Relay {
                    lane,
                    body: mine.body,
                    cover: mine.cover,
                    tag: mine.tag,
                    reply: false,
                },
            );
        }
    }

    /// Whether `proof` shows that `member` signed what makes it void for `window`, to anyone:
    /// two different summaries of the window with its tag on both, or one that lists a report
    /// of another window, with the report.
    fn proof_holds(&self, member: usize, window: u64, proof: &Proof<E::Item>) -> bool {
        let signed = |s: &Signed| {
            s.summary.window == window
                && summary_ok(&s.summary)
                && self.auth.verify(member, &summary_bytes(&s.summary), &s.tag)
        };
        let header = |h: &SignedHeader| {
            h.header.window == window && self.auth.verify(member, &header_bytes(&h.header), &h.tag)
        };
        match proof {
            // Two headers that differ in the count or in the hash of the leaves are two
            // different summaries; the same header twice is one.
            Proof::Two { a, b } => a.header != b.header && header(a) && header(b),
            Proof::Wrong { summary, item } => {
                signed(summary)
                    && summary.summary.leaves.binary_search(&E::leaf(item)).is_ok()
                    && E::intact(item)
                    && !E::in_window(item, window)
            }
        }
    }

    /// Makes `member` void for `window`: its reports are left out of the window, the proof is
    /// logged and, once synced, passed on. A node that has the proof checks it first.
    fn make_void(&mut self, member: usize, window: u64, proof: Proof<E::Item>) {
        if member == self.cfg.id
            || member >= self.cfg.members
            || self.voids.contains_key(&(window, member))
            // The node went back over the window for a proof it holds in its log and no longer in
            // memory: a copy that comes late (or that the member itself sends again and again) asks
            // for nothing. Owed again, it would have the node read its log for nothing and put
            // off every search for a difference meanwhile.
            || self.have(window).void >> member & 1 == 1
            // Nor does one of a proof that is in the log and waits for that revision.
            || self.owed.get(&window).is_some_and(|m| m >> member & 1 == 1)
            || !self.proof_holds(member, window, &proof)
        {
            return;
        }
        let mut w = Writer::default();
        w.u8(TAG_VOID);
        put_proof::<E>(&mut w, member, window, &proof);
        if !self.charge(member, w.0.len() + store::FRAME_OVERHEAD, Bucket::Proofs) {
            return;
        }
        self.write(File::Log, &w.0);
        self.unsynced.push(Pending::Void(member, window));
        self.voids.insert((window, member), proof);
        self.proofs_made += 1;
        self.out
            .push(Action::Publish(Notice::Voided { member, window }));
        self.last_idle_tick = 0;
        if window < self.next {
            self.stale.insert(window);
            self.stale_since.entry(window).or_insert(self.ticks);
            if window < self.data_floor() {
                // Older than memory: the node reads its log and goes back over it.
                *self.owed.entry(window).or_insert(0) |= 1 << member;
            }
        }
        self.dirty.insert((LaneKind::Compare, window));
    }

    /// Takes `cost` bytes from a member's bucket. If they are not there, the member is named once,
    /// and the thing is not kept now: it is asked for again.
    fn charge(&mut self, member: usize, cost: usize, bucket: Bucket) -> bool {
        let bucket = match bucket {
            Bucket::Summaries => &mut self.summary_budget,
            Bucket::Old => &mut self.old_budget,
            Bucket::Proofs => &mut self.proof_budget,
        };
        match bucket.get_mut(member) {
            Some(left) if *left >= cost => {
                *left -= cost;
                true
            }
            _ => {
                self.throttled_summaries += 1;
                if self.budget_out.insert(member, self.ticks).is_none() {
                    self.out.push(Action::Publish(Notice::Budget { member }));
                }
                false
            }
        }
    }

    fn on_void(&mut self, _from: usize, member: usize, window: u64, proof: Proof<E::Item>) {
        if !self.window_in_bounds(window) {
            self.refused_bounds += 1;
            return;
        }
        // A proof is kept whatever the age of the window: it holds without the summaries, two tags
        // are all it needs, and it is charged to the member's bucket of proofs.
        self.make_void(member, window, proof);
    }

    fn on_summary(&mut self, from: usize, member: usize, signed: Signed, reply: bool) {
        let window = signed.summary.window;
        if member >= self.cfg.members || member == self.cfg.id || !summary_ok(&signed.summary) {
            return;
        }
        if !self.window_in_bounds(window) || signed.summary.leaves.len() > E::MAX_ITEMS {
            self.refused_bounds += 1;
            return;
        }
        if window > self.next.saturating_add(SUMMARY_AHEAD_WINDOWS) {
            self.refused_ahead += 1;
            return;
        }
        // Who said it: a summary a peer passes on is the member's own if its tag says so.
        let trust = member != from && self.cfg.bugs.has(Bug::TrustRelay);
        if !trust
            && !self
                .auth
                .verify(member, &summary_bytes(&signed.summary), &signed.tag)
        {
            self.refused_unsigned += 1;
            return;
        }
        if !self.holds(window) {
            // Older than memory by more than the windows two nodes may differ by: the log is read,
            // and the question asked again after.
            if window.saturating_add(DEEP_MARGIN) < self.normal_horizon() {
                self.deep_wanted_by.insert(from);
                self.deep_wanted.insert(window);
            }
            return;
        }
        if let Some(proof) = self.voids.get(&(window, member)).cloned() {
            // The member is void here: the sender is told why.
            if reply || member != from {
                self.send(
                    from,
                    Message::Void {
                        member,
                        window,
                        proof,
                    },
                );
            }
        } else if let Some(held) = self.summaries.get(&(window, member)).cloned() {
            if held.summary != signed.summary && !self.cfg.bugs.has(Bug::FirstSummaryWins) {
                // Two different summaries of one window with the member's tag on both.
                self.make_void(
                    member,
                    window,
                    Proof::Two {
                        a: signed_header(&held),
                        b: signed_header(&signed),
                    },
                );
            }
        } else {
            let mut w = Writer::default();
            w.u8(TAG_PEER_SUMMARY)
                .u8(u8::try_from(member).unwrap_or(u8::MAX));
            put_signed(&mut w, &signed);
            let old = window < self.normal_horizon();
            let bucket = if old && !self.cfg.bugs.has(Bug::OneSummaryBucket) {
                Bucket::Old
            } else {
                Bucket::Summaries
            };
            if self.charge(member, w.0.len() + store::FRAME_OVERHEAD, bucket) {
                self.write(File::Log, &w.0);
                self.unsynced.push(Pending::Kept);
                self.summaries.insert((window, member), signed);
                self.last_idle_tick = 0;
                if window < self.next {
                    self.stale.insert(window);
                    self.stale_since.entry(window).or_insert(self.ticks);
                }
            }
        }
        if reply {
            self.answer_window(from, window);
        }
    }

    /// Sends a peer what the node holds of each member for a window: the proof against one that is
    /// void, though the node holds no summary of it (the proof came first), or its summary.
    fn answer_window(&mut self, to: usize, window: u64) {
        for member in (0..self.cfg.members).filter(|m| *m != to) {
            if !self.may_give(member, window) {
                continue;
            }
            if let Some(proof) = self.voids.get(&(window, member)).cloned() {
                self.send(
                    to,
                    Message::Void {
                        member,
                        window,
                        proof,
                    },
                );
            } else if let Some(signed) = self.summaries.get(&(window, member)).cloned() {
                self.send(
                    to,
                    Message::Summary {
                        member,
                        summary: signed.summary,
                        tag: signed.tag,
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
        if items.is_empty() {
            if window >= self.cfg.first_window
                && window.saturating_add(DEEP_MARGIN) < self.normal_horizon()
            {
                self.deep_wanted_by.insert(from);
                self.deep_wanted.insert(window);
            }
        } else {
            self.send(from, Message::Report { window, items });
        }
    }

    fn on_report(&mut self, window: u64, items: Vec<E::Item>) {
        if !self.holds(window) || window > self.window_ceiling() {
            return;
        }
        let check = !self.cfg.bugs.has(Bug::SkipFetchedHashCheck);
        for item in items.into_iter().take(REQUEST_LEAVES) {
            let leaf = E::leaf(&item);
            if check && !E::intact(&item) {
                continue;
            }
            let listing: Vec<(usize, Signed)> = self
                .summaries
                .range((window, 0)..=(window, usize::MAX))
                .filter(|(_, s)| s.summary.leaves.binary_search(&leaf).is_ok())
                .map(|((_, m), s)| (*m, s.clone()))
                .collect();
            if listing.is_empty() {
                continue;
            }
            if check && !E::in_window(&item, window) {
                // A summary that lists a report of another window is void, by its own signature.
                for (member, summary) in listing {
                    let proof = Proof::Wrong {
                        summary,
                        item: item.clone(),
                    };
                    self.make_void(member, window, proof);
                }
                continue;
            }
            if self.cfg.bugs.has(Bug::PeerDataInLiveLane) {
                self.engine.ingest_peer(&item);
            }
            let slot = self
                .items
                .entry((window, leaf))
                .or_insert_with(|| item.clone());
            if check && !E::verify(slot, window) {
                *slot = item;
            }
            if window < self.next {
                self.stale.insert(window);
                self.last_idle_tick = 0;
            }
        }
    }

    // ---- the timer ----

    fn tick(&mut self) {
        self.ticks += 1;
        self.replayed_tick = 0;
        for budget in &mut self.claim_budget {
            *budget = (*budget + CLAIM_REFILL_BYTES).min(CLAIM_BUCKET_BYTES);
        }
        let (burst, refill) = summary_budget(E::MAX_ITEMS, self.cfg.keep_windows);
        let shut = self.cfg.bugs.has(Bug::BudgetStaysEmpty);
        for buckets in [
            &mut self.summary_budget,
            &mut self.old_budget,
            &mut self.proof_budget,
        ] {
            for (member, bucket) in buckets.iter_mut().enumerate() {
                if !(shut && self.budget_out.contains_key(&member)) {
                    *bucket = (*bucket + refill).min(burst);
                }
            }
        }
        let now = self.ticks;
        self.budget_out.retain(|_, last| {
            now.saturating_sub(*last) < budget_episode_ticks(self.cfg.keep_windows)
        });
        self.out.push(Action::SetTimer { after_ms: TICK_MS });
        self.deep_step();
        self.search_tick();
        self.audit_tick();
        if self.ticks % 4 == 0 {
            // Look again at what is held every few ticks, whatever has come meanwhile.
            self.dirty.extend(self.own.keys().copied());
        }
        self.pull_summaries();
        self.pull_reports();
        self.pull_checkpoints();
        self.pull_relays();
        if self.ticks % 16 == 0 {
            self.prune();
        }
    }

    /// Asks every peer for the summaries of the windows that lack one: those frozen and not yet
    /// adopted, and (a few of them each tick, so that a member that is gone is not asked about
    /// all of them at once) those adopted without a member whose summary may exist.
    fn pull_summaries(&mut self) {
        let me = self.cfg.id;
        let mut windows: Vec<u64> = Vec::new();
        let end = self.next.saturating_add(self.cfg.keep_windows);
        for window in self.next..end {
            if !self.summaries.contains_key(&(window, me)) {
                break;
            }
            let void = self.void_mask(window);
            if self.needed_mask(window) & !self.held_mask(window) & !void != 0 {
                windows.push(window);
            }
        }
        windows.truncate(PULL_BATCH);
        // Adopted windows that lack a member whose summary may exist. Those lacking a member that
        // is not gone are asked about a few each tick, in turn, so that windows lacking a member
        // that never had a summary for them do not hold the others back; the rest now and then.
        let wants = self.cover_wants();
        let normal = self.normal_horizon();
        let mut live: Vec<u64> = Vec::new();
        let mut quiet: Vec<u64> = Vec::new();
        let mut held = self.held_old_windows();
        held.extend(self.normal_horizon()..self.next);
        for window in held {
            if !self.summaries.contains_key(&(window, me)) {
                continue;
            }
            if window < normal && !wants.contains_key(&window) {
                continue;
            }
            let have = self.have(window);
            let void = self.void_mask(window);
            let lacking = (self.needed_mask(window) & !have.present & !have.void & !void)
                | wants.get(&window).copied().unwrap_or(0);
            if lacking == 0 {
                continue;
            }
            if (0..self.cfg.members).any(|m| lacking >> m & 1 == 1 && !self.silent(m)) {
                live.push(window);
            } else {
                quiet.push(window);
            }
        }
        windows.extend(rotate(&live, self.ticks, PULL_BATCH));
        windows.extend(rotate(&quiet, self.ticks / 8, 2));
        windows.sort_unstable();
        windows.dedup();
        for window in windows {
            if !self.may_give(me, window) {
                continue;
            }
            let Some(mine) = self.summaries.get(&(window, me)).cloned() else {
                continue;
            };
            for to in self.peers() {
                self.send(
                    to,
                    Message::Summary {
                        member: me,
                        summary: mine.summary.clone(),
                        tag: mine.tag,
                        reply: true,
                    },
                );
            }
        }
    }

    /// Asks for the reports of the windows it lacks: the one to adopt next and the adopted ones
    /// that summaries came late for.
    fn pull_reports(&mut self) {
        let me = self.cfg.id;
        let mut windows: Vec<u64> = Vec::new();
        if self.summaries.contains_key(&(self.next, me)) {
            windows.push(self.next);
        }
        let stale: Vec<u64> = self.stale.iter().copied().collect();
        windows.extend(rotate(&stale, self.ticks, PULL_BATCH));
        let blocked: Vec<u64> = self.blocked.iter().copied().collect();
        windows.extend(rotate(&blocked, self.ticks, PULL_BATCH));
        for window in windows {
            let lacking = self.lacking(window);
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
                let behind = self
                    .direct
                    .get(&(peer, key.0, key.1))
                    .is_none_or(|d| d.cover.relation(&own.cover) == Relation::Under);
                if *count < PULL_BATCH && self.needs(peer, key.1) && behind {
                    *count += 1;
                    asks.push((peer, *key));
                }
            }
        }
        for (peer, key) in asks {
            let Some((body, cover)) = self
                .own
                .get(&key)
                .map(|o| (o.body.clone(), o.cover.clone()))
            else {
                continue;
            };
            let Some(tag) = self.own_tag(key) else {
                continue;
            };
            self.send(
                peer,
                Message::Checkpoint {
                    lane: key.0,
                    body,
                    cover,
                    tag,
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
            let Some(claim) = held.filter(|_| self.needs(q, window)) else {
                self.relay_todo.remove(&(q, member, lane, window));
                continue;
            };
            self.send(
                q,
                Message::Relay {
                    lane,
                    body: claim.body,
                    cover: claim.cover,
                    tag: claim.tag,
                    reply: true,
                },
            );
        }
    }

    /// The oldest window whose reports and summaries are held in memory: the window before which
    /// the node keeps nothing but what a session or a replay loaded from its log. That is the
    /// horizon, less two things. A replay in a second lane still has to adopt the windows from
    /// where it stands. And a window that is late waits for the reports of its member, or for the
    /// revision before it to end, and may pass the horizon meanwhile: what came for it would be
    /// lost, and only a read of the log would find it again. So the memory goes back to the oldest
    /// late window of the `late_windows` before the horizon. A member that never gives the reports
    /// has the node hold that many more and no more.
    fn data_floor(&self) -> u64 {
        let normal = self.normal_horizon();
        let from = normal
            .saturating_sub(self.late_windows())
            .max(self.kept_from);
        let late = self.stale.range(from..).next().copied().unwrap_or(normal);
        normal.min(self.replay_at).min(late).max(self.kept_from)
    }

    /// The windows that become ready while a late one waits as long as an honest member may have
    /// it wait: for its reports (`ABSENT_NS`), for the part in memory of a replay that has passed
    /// it, and two ticks to ask and adopt. 3 for the toy with 6 windows kept, 4 for a node.
    fn late_windows(&self) -> u64 {
        let replay = self
            .cfg
            .keep_windows
            .div_ceil(E::REPLAY_WINDOWS_PER_TICK.max(1));
        let ticks = self.absent_ticks().saturating_add(replay).saturating_add(2);
        ticks.div_ceil(WINDOW_TICKS.max(1))
    }

    /// Whether the snapshot of `window` is kept now (`snap_kept`).
    fn kept(&self, window: u64) -> bool {
        self.kept_at(window, self.next)
    }

    fn kept_at(&self, window: u64, next: u64) -> bool {
        snap_kept(
            self.index_of(window),
            self.index_of(next),
            self.cfg.keep_windows,
        )
    }

    /// Drops the snapshots that are not kept at the age they have now (`snap_kept`).
    fn thin_snapshots(&mut self) {
        let (first, next, keep) = (self.cfg.first_window, self.next, self.cfg.keep_windows);
        self.snaps
            .retain(|w, _| snap_kept(w.saturating_sub(first), next.saturating_sub(first), keep));
    }

    /// Drops what the node holds for windows it no longer holds: older than its memory and in no
    /// block of its log that a session or a replay holds.
    fn prune(&mut self) {
        let floor = self.data_floor();
        self.kept_from = floor;
        self.feed_digests();
        self.thin_snapshots();
        // A block that is on its way holds what its first ranges brought.
        let mut blocks: BTreeSet<u64> = self
            .session
            .keys()
            .chain(&self.replay_blocks)
            .copied()
            .collect();
        blocks.extend(self.loading.keys().copied());
        let (first, size) = (self.cfg.first_window, self.cfg.keep_windows.max(1));
        let held = |w: &u64| *w >= floor || blocks.contains(&(w.saturating_sub(first) / size));
        let normal = self.normal_horizon();
        self.summaries.retain(|(w, _), _| held(w));
        // A proof whose window leaves memory before a revision took it in (a long replay had passed
        // the window) is in the log: the node owes the window a revision.
        for (window, member) in self.voids.keys() {
            let at = self.index_of(*window);
            if !held(window)
                && *window < self.next
                && self.cells.get(at).unwrap_or_default().void >> member & 1 == 0
            {
                *self.owed.entry(*window).or_insert(0) |= 1 << member;
            }
        }
        self.voids.retain(|(w, _), _| held(w));
        self.items.retain(|(w, _), _| held(w));
        self.own.retain(|(_, w), _| *w >= normal);
        self.direct.retain(|(_, _, w), _| *w >= normal);
        self.claims.retain(|(_, _, w), _| *w >= normal);
        self.relay_todo.retain(|(_, _, _, w)| *w >= normal);
        self.unions.retain(|w, _| held(w));
        self.union_at.retain(|w, _| held(w));
        self.frozen_at.retain(|w, _| *w >= normal);
        self.blocked.retain(held);
    }

    // ---- comparing what peers published ----

    fn evaluate(&mut self) {
        let keys: Vec<(LaneKind, u64)> = std::mem::take(&mut self.dirty).into_iter().collect();
        for (lane, window) in keys {
            self.evaluate_window(lane, window);
        }
    }

    /// The same inputs, in the sense of a comparison: the window, the record up to it and the
    /// inputs of it. (A planted bug compares the windows alone.)
    fn same_inputs(&self, a: &CheckpointBody, b: &CheckpointBody) -> bool {
        if self.cfg.bugs.has(Bug::SetsIgnored) {
            return a.window.number == b.window.number;
        }
        a.inputs == b.inputs && a.size == b.size && a.root == b.root && a.window == b.window
    }

    /// How two checkpoints of one window stand: the planted bug takes any difference of state
    /// for a compute fault, whatever the sets.
    fn verdict(&self, a: &CheckpointBody, b: &CheckpointBody) -> Verdict {
        if self.cfg.bugs.has(Bug::SetsIgnored) {
            return if a.state == b.state {
                Verdict::Agree
            } else {
                Verdict::Compute
            };
        }
        compare(a, b)
    }

    fn evaluate_window(&mut self, lane: LaneKind, window: u64) {
        let me = self.cfg.id;
        // What the node's own work of the window is, whether or not it is a claim it makes: the
        // inputs it holds are what the claims of the others are held against. A checkpoint that
        // differs from the one it published before a restart is left out of the count.
        let mine = self
            .own
            .get(&(lane, window))
            .map(|o| (o.body.clone(), o.cover.clone(), o.diverged));
        let own = mine.as_ref().map(|(b, c, _)| (b.clone(), c.clone()));
        // The members the window counts, less those the node holds proof against: a member void
        // for the window, or one that gave two claims that contradict. Their claims are no part
        // of the count, and they are no part of the list it is a majority of.
        let void = self.void_mask(window) | self.have(window).void;
        let counted: Vec<usize> = (0..self.cfg.members)
            .filter(|m| {
                *m == me
                    || (self.needs(*m, window)
                        && void >> *m & 1 == 0
                        && !self.proved_equivocator(*m, lane, window))
            })
            .collect();
        let mut set: Vec<CheckpointBody> = Vec::new();
        let mut heard = 0usize;
        if let Some((body, _, false)) = &mine {
            set.push(body.clone());
            heard += 1;
        }
        // Peers whose checkpoint covers the same members in every window and holds another
        // record: some member signed two summaries of a window, and the two nodes took
        // different ones (`search.rs` finds it).
        let mut apart: Vec<(usize, bool)> = Vec::new();
        for m in 0..self.cfg.members {
            if m == me || !self.needs(m, window) {
                continue;
            }
            // No claim from the member itself (a link of the two is down): the claim a peer
            // passed on, which carries the member's own tag, is what it said.
            let claim = match self.direct.get(&(m, lane, window)) {
                Some(claim) => {
                    if lane == LaneKind::Compare {
                        let differs = own.as_ref().is_some_and(|(body, cover)| {
                            claim.cover.relation(cover) == Relation::Equal
                                && !self.same_inputs(&claim.body, body)
                        });
                        apart.push((m, differs));
                    }
                    Some(claim.clone())
                }
                None => self.relayed_claim(m, lane, window),
            };
            let Some(claim) = claim else {
                continue;
            };
            if counted.contains(&m) {
                heard += 1;
                if own
                    .as_ref()
                    .is_some_and(|(body, _)| self.same_inputs(body, &claim.body))
                {
                    set.push(claim.body);
                }
            }
        }
        for (peer, differs) in apart {
            if differs {
                self.note_mismatch(peer, window);
            } else {
                self.clear_mismatch(peer, window);
            }
        }
        // Only checkpoints of the same inputs as the node's own are compared for a compute fault;
        // a difference in the inputs is a difference of sets, which the nodes settle by adding what
        // is missing, not by alarm. A member not heard counts in the list all the same.
        if own.is_none() {
            return;
        }
        let list = if self.cfg.bugs.has(Bug::UnheardLeftOut) {
            heard
        } else if self.cfg.bugs.has(Bug::NameOnHalf) {
            counted.len().saturating_sub(1)
        } else {
            counted.len()
        };
        self.evaluate_group(&set, list, lane, window);
    }

    /// Whether the node holds two claims of the member for the window that contradict.
    fn proved_equivocator(&self, member: usize, lane: LaneKind, window: u64) -> bool {
        let Some(held) = self.claims.get(&(member, lane, window)) else {
            return false;
        };
        held.iter().enumerate().any(|(i, a)| {
            held.iter()
                .skip(i + 1)
                .any(|b| match a.cover.relation(&b.cover) {
                    Relation::Equal => a.body != b.body,
                    Relation::Cross => true,
                    Relation::Under | Relation::Over => false,
                })
        })
    }

    /// The claim of `member` for a window that a peer passed on, the one with the largest cover:
    /// held only when the member's own was not heard (a claim heard from it is kept as it came).
    fn relayed_claim(&self, member: usize, lane: LaneKind, window: u64) -> Option<Claim> {
        self.claims
            .get(&(member, lane, window))?
            .iter()
            .max_by_key(|c| c.cover.weight())
            .cloned()
    }

    /// Whether the node has not heard from the member for `SILENT_TICKS`: it is not asked for
    /// what the others hold, and a node it was searching with is not held to an answer.
    fn silent(&self, member: usize) -> bool {
        self.ticks
            .saturating_sub(self.last_heard.get(member).copied().unwrap_or(0))
            >= SILENT_TICKS
    }

    /// What the claims of the node's own inputs say, with `list` members to count a majority of:
    /// a claim more than half of them hold is decided and the members that hold another are
    /// named; otherwise nobody is, and the difference is said at once.
    fn evaluate_group(&mut self, set: &[CheckpointBody], list: usize, lane: LaneKind, window: u64) {
        match majority_checkpoint(set, list) {
            Majority::Decided(i) => self.name_against(set, i, lane, window),
            Majority::Split => {
                if self.cfg.bugs.has(Bug::PickSideInSplit) {
                    self.name_against(set, 0, lane, window);
                } else if self.reported.insert((0, lane, window)) {
                    self.out
                        .push(Action::Publish(Notice::Split { lane, window }));
                }
            }
            Majority::Disagree => {
                if self.reported.insert((1, lane, window)) {
                    self.out
                        .push(Action::Publish(Notice::Disagree { lane, window }));
                }
            }
            Majority::Same => {}
        }
    }

    fn name_against(&mut self, set: &[CheckpointBody], index: usize, lane: LaneKind, window: u64) {
        if self.cfg.bugs.has(Bug::NeverName) {
            return;
        }
        let Some(reference) = set.get(index) else {
            return;
        };
        for body in set {
            if self.verdict(reference, body) != Verdict::Compute {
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

    /// The checkpoints of the peers that hold the same inputs as the node's own for a window, and
    /// the one of them that is agreed.
    fn agreed_peer(&self, window: u64, own: &CheckpointBody) -> Option<CheckpointBody> {
        let peers: Vec<CheckpointBody> = (0..self.cfg.members)
            .filter(|m| *m != self.cfg.id && self.needs(*m, window))
            .filter_map(|m| self.direct.get(&(m, LaneKind::Compare, window)))
            .filter(|c| self.same_inputs(&c.body, own))
            .map(|c| c.body.clone())
            .collect();
        match agreed_checkpoint(&peers) {
            Agreement::Agreed(i) => peers.get(i).cloned(),
            _ => None,
        }
    }

    /// Counts a restarted node's matches with the peers, window by window, in order. A window is
    /// counted once, with the peers that hold the same set; a revision of a window already counted
    /// that disagrees with them sets the count back to nothing.
    fn shadow_step(&mut self) {
        let rechecks: Vec<u64> = std::mem::take(&mut self.rechecks).into_iter().collect();
        for window in rechecks {
            let Some(own) = self.own.get(&(LaneKind::Compare, window)) else {
                continue;
            };
            if own.diverged {
                continue;
            }
            let body = own.body.clone();
            match self.agreed_peer(window, &body) {
                Some(reference) if matches!(self.phase, Phase::Shadow { .. }) => {
                    if compare(&reference, &body) == Verdict::Compute {
                        self.shadow.observe(Verdict::Compute);
                        self.set_phase(Phase::Shadow { matched: 0 });
                    }
                }
                Some(_) => {}
                None => {
                    self.rechecks.insert(window);
                }
            }
        }
        // Windows the node no longer holds cannot be compared: matching starts again after them.
        let floor = self.normal_horizon();
        if matches!(self.phase, Phase::Shadow { .. }) && self.shadow_next < floor {
            self.shadow_next = floor;
            self.shadow = Shadow::new(shadow_required(&self.cfg));
            self.set_phase(Phase::Shadow { matched: 0 });
        }
        while matches!(self.phase, Phase::Shadow { .. }) {
            let window = self.shadow_next;
            let Some(own) = self.own.get(&(LaneKind::Compare, window)) else {
                break;
            };
            let body = own.body.clone();
            let Some(reference) = self.agreed_peer(window, &body) else {
                break;
            };
            let verdict = if self.cfg.bugs.has(Bug::MatchesNotInARow) {
                Verdict::Agree
            } else {
                compare(&reference, &body)
            };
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

    /// A window the node adopted again: if the count of a restarted node already took it in, the
    /// new checkpoint is held against the peers' once they have it.
    fn recheck_shadow(&mut self, window: u64) {
        if matches!(self.phase, Phase::Shadow { .. }) && window < self.shadow_next {
            self.rechecks.insert(window);
        }
    }
}

/// How many matches in a row a restarted node needs before it is trusted.
fn shadow_required(cfg: &Config) -> u32 {
    if cfg.bugs.has(Bug::TrustAfterOneMatch) {
        1
    } else if cfg.bugs.has(Bug::TrustAfterEleven) {
        11
    } else {
        cfg.shadow_required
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
