//! The values that cross the state machine's boundary: events in, actions out (shell).

use crate::lane::Summary;
use oa_record::{CheckpointBody, Hash};

/// A checkpoint is of one of the two lanes of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold enum, size guard waived: a key of a map of checkpoints
pub enum LaneKind {
    Live,
    Compare,
}

impl LaneKind {
    pub fn tag(self) -> u8 {
        match self {
            Self::Live => 0,
            Self::Compare => 1,
        }
    }

    pub fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Live),
            1 => Some(Self::Compare),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Compare => "comparison",
        }
    }
}

/// What one window of the comparison lane holds of the members: whose summary it was built from
/// (`present`) and whose is void (`void`), a bit each. A member's part of a window only goes up:
/// nothing, then one summary, then void (two different summaries of its own, or a summary that
/// lists a report of another window). Two nodes that can talk end with the same value for each
/// member, in whatever order they hear of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per window of a cover
pub struct Cell {
    pub present: u64,
    pub void: u64,
}

impl Cell {
    pub const fn of(present: u64) -> Self {
        Self { present, void: 0 }
    }

    /// The members this cell has a higher value for than `other`, and the members `other` has a
    /// higher value for.
    fn against(self, other: Self) -> (u64, u64) {
        let above =
            |a: Self, b: Self| (a.void & !b.void) | (!a.void & !b.void & a.present & !b.present);
        (above(self, other), above(other, self))
    }

    /// The members that count in this cell, void ones twice: the value of the cell.
    pub fn weight(self) -> u64 {
        u64::from(self.present.count_ones()) + 2 * u64::from(self.void.count_ones())
    }
}

/// `count` windows in a row that hold the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per run of a cover
pub struct Run {
    pub count: u32,
    pub cell: Cell,
}

/// What each adopted window of the comparison lane holds, from the first window to the window of
/// the checkpoint it travels with, as runs of windows that hold the same: after a revision fills
/// a hole in, a day of running is one run. A checkpoint of the live lane has none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per checkpoint sent
pub struct Cover {
    runs: Vec<Run>,
}

/// How two covers stand to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per comparison of two claims
pub enum Relation {
    Equal,
    /// The first is below the second in every window, and below it in at least one.
    Under,
    /// The second is below the first in every window, and below it in at least one.
    Over,
    /// Neither holds: one of them is not a revision of the other.
    Cross,
}

impl Cover {
    /// A cover of windows that hold these members and no void ones.
    pub fn of_masks(masks: &[u64]) -> Self {
        let mut cover = Self::default();
        masks.iter().for_each(|m| cover.push(Cell::of(*m)));
        cover
    }

    pub fn from_runs(runs: Vec<Run>) -> Self {
        let mut cover = Self::default();
        for run in runs {
            cover.push_run(run);
        }
        cover
    }

    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    /// Windows covered.
    pub fn len(&self) -> u64 {
        self.runs.iter().map(|r| u64::from(r.count)).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The window at `at` (0 is the first window), if covered.
    pub fn get(&self, at: u64) -> Option<Cell> {
        let mut left = at;
        for run in &self.runs {
            if left < u64::from(run.count) {
                return Some(run.cell);
            }
            left -= u64::from(run.count);
        }
        None
    }

    pub fn last(&self) -> Option<Cell> {
        self.runs.last().map(|r| r.cell)
    }

    fn push_run(&mut self, run: Run) {
        if run.count == 0 {
            return;
        }
        match self.runs.last_mut() {
            Some(last) if last.cell == run.cell && last.count.checked_add(run.count).is_some() => {
                last.count += run.count;
            }
            _ => self.runs.push(run),
        }
    }

    /// Adds a window at the end.
    pub fn push(&mut self, cell: Cell) {
        self.push_run(Run { count: 1, cell });
    }

    /// Puts `cell` in the window at `at`, if covered.
    pub fn set(&mut self, at: u64, cell: Cell) {
        if self.get(at).is_none_or(|old| old == cell) {
            return;
        }
        let old = std::mem::take(&mut self.runs);
        let mut seen = 0u64;
        for run in old {
            let (start, end) = (seen, seen + u64::from(run.count));
            seen = end;
            if at < start || at >= end {
                self.push_run(run);
                continue;
            }
            let before = u32::try_from(at - start).unwrap_or(0);
            let after = u32::try_from(end - at - 1).unwrap_or(0);
            self.push_run(Run {
                count: before,
                cell: run.cell,
            });
            self.push_run(Run { count: 1, cell });
            self.push_run(Run {
                count: after,
                cell: run.cell,
            });
        }
    }

    /// The first `n` windows.
    pub fn prefix(&self, n: u64) -> Self {
        let mut out = Self::default();
        let mut left = n;
        for run in &self.runs {
            if left == 0 {
                break;
            }
            let take = u32::try_from(left.min(u64::from(run.count))).unwrap_or(run.count);
            out.push_run(Run {
                count: take,
                cell: run.cell,
            });
            left -= u64::from(take);
        }
        out
    }

    pub fn relation(&self, other: &Self) -> Relation {
        self.relation_ignoring(other, 0)
    }

    /// How the covers stand to each other, with what they hold of the members in `ignore` left
    /// out of both: a member's part of its own claim is its own business, and a claim that is
    /// below another only in what it says of its own member is not behind.
    pub fn relation_ignoring(&self, other: &Self, ignore: u64) -> Relation {
        let keep = |cell: Cell| Cell {
            present: cell.present & !ignore,
            void: cell.void & !ignore,
        };
        if self.len() != other.len() {
            return Relation::Cross;
        }
        let (mut under, mut over) = (false, false);
        let (mut a, mut b) = (self.runs.iter(), other.runs.iter());
        let (mut x, mut y) = (a.next().copied(), b.next().copied());
        while let (Some(rx), Some(ry)) = (x, y) {
            let (over_mask, under_mask) = keep(rx.cell).against(keep(ry.cell));
            over |= over_mask != 0;
            under |= under_mask != 0;
            let step = rx.count.min(ry.count);
            x = if rx.count == step {
                a.next().copied()
            } else {
                Some(Run {
                    count: rx.count - step,
                    cell: rx.cell,
                })
            };
            y = if ry.count == step {
                b.next().copied()
            } else {
                Some(Run {
                    count: ry.count - step,
                    cell: ry.cell,
                })
            };
        }
        match (under, over) {
            (false, false) => Relation::Equal,
            (true, false) => Relation::Under,
            (false, true) => Relation::Over,
            (true, true) => Relation::Cross,
        }
    }

    /// The windows, as runs `(first window, count, members)`, where this cover has a higher value
    /// than `other` for those members. Windows `other` does not reach count as holding nothing.
    pub fn above(&self, other: &Self) -> Vec<(u64, u32, u64)> {
        let mut out = Vec::new();
        let mut theirs = other.runs.iter().copied();
        let mut y = theirs.next();
        let mut at = 0u64;
        for run in &self.runs {
            let mut left = run.count;
            while left > 0 {
                let (cell, room) = match y {
                    Some(ry) => (ry.cell, ry.count),
                    None => (Cell::default(), left),
                };
                let step = left.min(room);
                let (over, _) = run.cell.against(cell);
                if over != 0 {
                    out.push((at, step, over));
                }
                at += u64::from(step);
                left -= step;
                if let Some(ry) = y {
                    y = if ry.count == step {
                        theirs.next()
                    } else {
                        Some(Run {
                            count: ry.count - step,
                            cell: ry.cell,
                        })
                    };
                }
            }
        }
        out
    }

    /// The value of the cover: the sum over windows of the value of each, so a revision, which
    /// only raises a member's part of a window, always raises it.
    pub fn weight(&self) -> u64 {
        self.runs
            .iter()
            .map(|r| u64::from(r.count) * r.cell.weight())
            .sum()
    }
}

/// The two files of a node: the log of what it consumed, froze and adopted, and the marks that
/// say which checkpoints it has published.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold enum, size guard waived: names a file in an action
pub enum File {
    Log,
    Marks,
}

/// What a node may say about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per node
pub enum Phase {
    /// Before its start event.
    Starting,
    /// Trusted: it began fresh, or matched its peers `SHADOW_MATCHES` times in a row since its restart.
    Trusted,
    /// Restarted and not yet trusted: it computes and publishes, and serves no position.
    Shadow { matched: u32 },
    /// What its disk holds does not reach what it published: it publishes nothing more.
    Damaged,
    /// The comparison engine refused a set: it does nothing more until it is rebuilt.
    Stuck,
}

/// What the node publishes besides its checkpoints: what a technician would be told.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per notice
pub enum Notice {
    Phase(Phase),
    /// Two peers that agree hold another state than `member`'s for the same inputs.
    Compute {
        member: usize,
        lane: LaneKind,
        window: u64,
    },
    /// Two different claims are each held by two peers or more: nobody is named.
    Split {
        lane: LaneKind,
        window: u64,
    },
    /// Two checkpoints of one window differ in state with the same inputs and no two peers agree:
    /// they disagree, and nobody is named.
    Disagree {
        lane: LaneKind,
        window: u64,
    },
    /// `member` gave two different checkpoints for one window to different peers.
    Equivocation {
        member: usize,
        lane: LaneKind,
        window: u64,
    },
    /// The comparison engine refused a set of reports.
    Stuck(String),
    /// The node adopted `window`, the latest, without the summaries of these members: it compares
    /// without them until they come (the set of a window only grows).
    Without {
        window: u64,
        members: Vec<usize>,
    },
    /// The node went back to `from` and adopted the windows up to `to` again, with summaries
    /// that came after it first adopted them.
    Revised {
        from: u64,
        to: u64,
        /// Windows the lane adopted again: from the first whose set changed to `to`.
        replayed: u64,
    },
    /// The comparison lane adopted `windows` windows again in tick `tick` of the node, in a
    /// revision (a second lane's slice of one, or a revision of few windows done at once).
    Replay {
        tick: u64,
        windows: u64,
    },
    /// The node went back to a window older than it holds in memory (the start of a revision that
    /// the read of its log brought): `first` is the first window that was late.
    Gone {
        first: u64,
    },
    /// `member` is void for `window`: two different summaries of its own for it, or a summary that
    /// lists a report of another window. Its reports are left out of the window.
    Voided {
        member: usize,
        window: u64,
    },
    /// The node read its log to go back further than it holds in memory.
    Deep {
        from: u64,
        /// The members whose checkpoints or questions made the node read, one bit each.
        asked_by: u64,
    },
    /// The records of the node and of `peer` differ in `window` and the signed headers each holds
    /// of it are the same: the record of one of them is not what its summaries make. Nothing
    /// is voided, and the node does not search with that peer again until its wait is over.
    Record {
        peer: usize,
        window: u64,
    },
    /// What `member` sent that the node keeps ran past the member's byte budget: it is not kept
    /// now and is asked for again later. Said once each time the budget runs out.
    Budget {
        member: usize,
    },
    /// The audit with `peer` of the blocks `first` up to but not including `end` ended: in how
    /// many the digests of the claims held differed, and in how many those of the inputs.
    Audit {
        peer: usize,
        first: u64,
        end: u64,
        claims: u64,
        inputs: u64,
    },
}

/// What a member signs a summary or a checkpoint with: eight bytes, checked by the `Auth` the
/// machine is given. In the simulator it stands in for a signature; the real key arrives with the
/// signing of stage 2.
pub type Tag = [u8; 8];

/// A summary with the tag of the member it is of.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per summary held
pub struct Signed {
    pub summary: Summary,
    pub tag: Tag,
}

/// What a member signs for a summary: its window, the number of leaves and the hash of them
/// (`inputs`, a hash over the sorted leaf list, which `summary_ok` checks the leaves against). The
/// leaves are bound by the hash, so the header stands for the summary and is a hundred bytes
/// whatever the summary's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: two per proof of two summaries
pub struct SummaryHeader {
    pub window: u64,
    pub count: u32,
    pub inputs: Hash,
}

/// A header with the tag of the member it is of: what a proof of two summaries holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: two per proof of two summaries
pub struct SignedHeader {
    pub header: SummaryHeader,
    pub tag: Tag,
}

/// Why a member is void for a window, as two nodes can check it without trusting each other.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per void member and window
pub enum Proof<T> {
    /// Two different headers of one window (they differ in the count or the hash of the leaves:
    /// two different summaries), both tagged by the member.
    Two { a: SignedHeader, b: SignedHeader },
    /// A tagged summary that lists a report of another window, and the report.
    Wrong { summary: Signed, item: T },
}

/// What a node's record holds at a window of the comparison lane: the number of reports in the
/// record through it, its root (which carries every window before it) and the hash of the
/// window's own inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per window of a node's record
pub struct Point {
    pub size: u64,
    pub root: Hash,
    pub inputs: Hash,
}

/// The two digests the node keeps of a block of its log once the block has left memory: the hash
/// of the inputs of each of its windows (one 32-byte hash each, from the points), and the hash of
/// the tagged claims it holds of the windows (OA-NOD-040).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per block of the log
pub struct BlockDigest {
    pub inputs: Hash,
    pub claims: Hash,
}

/// What a node says of one checkpoint it holds in its log, for the audit: whose, of which lane
/// and window, the hash of the whole tagged claim, and the cover it was made with (what two claims
/// of one member are told apart by: the same cover and another claim, or covers that cross, are
/// two claims that contradict; one cover inside the other is a revision).
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per claim named in an answer
pub struct ClaimHead {
    pub member: usize,
    pub lane: LaneKind,
    pub window: u64,
    pub hash: Hash,
    pub tag: Tag,
    pub cover: Cover,
}

/// Peer-to-peer messages. Summaries and checkpoints carry the tag of the member they are of, and
/// whoever sends one on, a node checks the tag against the member before it keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per message
pub enum Message<T> {
    /// A checkpoint of the sender's own. `reply` asks for the receiver's of the same window.
    Checkpoint {
        lane: LaneKind,
        body: CheckpointBody,
        cover: Cover,
        tag: Tag,
        reply: bool,
    },
    /// A checkpoint the sender holds from the member named by its origin, passed on so two
    /// receivers can compare what one member told them. `reply` asks for the receiver's own copy.
    Relay {
        lane: LaneKind,
        body: CheckpointBody,
        cover: Cover,
        tag: Tag,
        reply: bool,
    },
    /// The frozen summary of `member` for a window: its input hash and leaf hashes. `reply` asks
    /// for every summary of the window the receiver holds.
    Summary {
        member: usize,
        summary: Summary,
        tag: Tag,
        reply: bool,
    },
    /// The proof that `member` is void for `window`.
    Void {
        member: usize,
        window: u64,
        proof: Proof<T>,
    },
    /// A request for what the sender's record holds at these windows (at most `PROBE_WINDOWS`,
    /// in order): the search for the first window in which two records differ.
    Probe { windows: Vec<u64> },
    /// What the record of the sender holds at the windows it was asked about and has: for each,
    /// the size and root of its record through the window and the hash of the window's inputs.
    Points { entries: Vec<(u64, Point)> },
    /// A request for the signed headers the sender holds of these windows, one for each member
    /// it holds a summary of (at most `PROBE_WINDOWS` windows).
    HeadsAsk { windows: Vec<u64> },
    /// The signed headers of the windows asked about, with the member each is of.
    Heads { entries: Vec<(usize, SignedHeader)> },
    /// The audit: a request for the two digests of `count` blocks of the sender's log from block
    /// `first` (at most `AUDIT_BLOCKS`).
    DigestAsk { first: u64, count: u32 },
    /// The digests of the blocks asked, from `first`, as many in a row as the sender has.
    Digests {
        first: u64,
        entries: Vec<BlockDigest>,
    },
    /// The audit: a request for what the sender's log holds of the checkpoints of members in the
    /// windows of one block.
    ClaimsAsk { block: u64 },
    /// What the log of the sender holds of them, one head for each tagged claim.
    ClaimHeads { block: u64, entries: Vec<ClaimHead> },
    /// The audit: a request for the whole claim a head named.
    ClaimAsk {
        member: usize,
        lane: LaneKind,
        window: u64,
        hash: Hash,
    },
    /// The whole claim, as the member signed it.
    ClaimGive {
        member: usize,
        lane: LaneKind,
        body: CheckpointBody,
        cover: Cover,
        tag: Tag,
    },
    /// The sender does not read its log for the receiver for this many ticks more (a read for it
    /// brought nothing): what the receiver asks of windows older than memory waits until then.
    LogWait { ticks: u64 },
    /// A request for the reports with these leaf hashes.
    Request { window: u64, leaves: Vec<Hash> },
    /// Reports, each with the leaf hash it was given.
    Report { window: u64, items: Vec<T> },
}

/// What happens to a node.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per event
pub enum Event<I, T> {
    /// The node starts: `fresh` on first start, and not after a crash. `log` and `marks` are what
    /// the disk holds; `revoked` is the membership list the authority keeps (member, first window
    /// that no longer needs it).
    Start {
        fresh: bool,
        log: Vec<u8>,
        marks: Vec<u8>,
        revoked: Vec<(usize, u64)>,
    },
    /// A feed batch received, stamped by the shell with the node's clock.
    Feed(I),
    Message {
        from: usize,
        message: Message<T>,
    },
    /// The timer the node set.
    Tick,
    /// The disk finished the sync with this token.
    DiskDone {
        token: u64,
    },
    /// The bytes of the log at `offset` as the disk holds them now, in answer to
    /// `Action::ReadLog`: as many as were asked for, or fewer if the log is shorter.
    LogRead {
        offset: u64,
        bytes: Vec<u8>,
    },
    /// The authority removes `member` from the windows from `effective_window` on.
    Revoke {
        member: usize,
        effective_window: u64,
    },
}

/// What the node asks of its shell.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per action
pub enum Action<T> {
    Send {
        to: usize,
        message: Message<T>,
    },
    /// Append bytes (a whole frame) to a file.
    Write {
        file: File,
        bytes: Vec<u8>,
    },
    /// Cut a file to this length (after a read that found a torn or damaged tail).
    Truncate {
        file: File,
        len: u64,
    },
    /// Make every earlier write durable, and tell the node with `DiskDone`.
    Sync {
        token: u64,
    },
    /// Read `len` bytes of the log from `offset` and give them back as `LogRead`: a range of
    /// the frames of some windows older than the node holds in memory, for a revision that goes
    /// back further, or a peer asking for something older.
    ReadLog {
        offset: u64,
        len: u64,
    },
    /// Wake the node with a `Tick` after this long by its own clock.
    SetTimer {
        after_ms: u64,
    },
    Publish(Notice),
}
