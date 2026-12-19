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

/// The members each adopted window of the comparison lane is built from, from the first window to
/// the window of the checkpoint it travels with: a bit per member, in window order. A checkpoint
/// of the live lane has none. The set of a window only grows, so two covers of one member are
/// ordered, or the member contradicted itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived: one per checkpoint sent
pub struct Cover(pub Vec<u64>);

/// How two covers stand to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per comparison of two claims
pub enum Relation {
    Equal,
    /// The first is inside the second, in every window, and smaller in at least one.
    Under,
    /// The second is inside the first, in every window, and smaller in at least one.
    Over,
    /// Neither holds: one of them is not a revision of the other.
    Cross,
}

impl Cover {
    pub fn relation(&self, other: &Self) -> Relation {
        if self.0.len() != other.0.len() {
            return Relation::Cross;
        }
        let (mut under, mut over) = (false, false);
        for (a, b) in self.0.iter().zip(&other.0) {
            if a & !b != 0 {
                over = true;
            }
            if b & !a != 0 {
                under = true;
            }
        }
        match (under, over) {
            (false, false) => Relation::Equal,
            (true, false) => Relation::Under,
            (false, true) => Relation::Over,
            (true, true) => Relation::Cross,
        }
    }

    /// Member-windows inside the cover: it grows with every revision.
    pub fn weight(&self) -> u64 {
        self.0.iter().map(|m| u64::from(m.count_ones())).sum()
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
    },
    /// The node read its log to go back further than it holds in memory.
    Deep {
        from: u64,
    },
}

/// Peer-to-peer messages. The link vouches for the sender: checkpoints are not signed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: one per message
pub enum Message<T> {
    /// A checkpoint of the sender's own. `reply` asks for the receiver's of the same window.
    Checkpoint {
        lane: LaneKind,
        body: CheckpointBody,
        cover: Cover,
        reply: bool,
    },
    /// A checkpoint the sender holds from the member named by its origin, passed on so two
    /// receivers can compare what one member told them. `reply` asks for the receiver's own copy.
    Relay {
        lane: LaneKind,
        body: CheckpointBody,
        cover: Cover,
        reply: bool,
    },
    /// The frozen summary of `member` for a window: its input hash and leaf hashes. `reply` asks
    /// for every summary of the window the receiver holds.
    Summary {
        member: usize,
        summary: Summary,
        reply: bool,
    },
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
    /// The whole log as the disk holds it now, in answer to `Action::ReadLog`.
    LogRead {
        log: Vec<u8>,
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
    /// Read the whole log and give it back as `LogRead`: a revision that goes back further than
    /// the node holds in memory, or a peer asking for something older.
    ReadLog,
    /// Wake the node with a `Tick` after this long by its own clock.
    SetTimer {
        after_ms: u64,
    },
    Publish(Notice),
}
