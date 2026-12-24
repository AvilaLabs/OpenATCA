//! One node: the engine, its record and its checkpoints (shell).

use crate::lane::Lane;
use oa_record::{
    check_snapshot, compare, leaf_hash_parts, picture_hash, window_number, CheckpointBody, Hash,
    InputHasher, MerkleError, MerkleTree, SnapshotClaim, SnapshotRefusal, Verdict, Window,
};
use oa_regional_session::input_log::{
    apply_with, record_kind_and_body, Evidence, InputSide, LogInput, StreamReader,
};
use oa_regional_session::input_log_audit::AuditInput;
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_checkpoint_clone, RegionalRuntime,
};
use std::collections::VecDeque;
use std::path::Path;

/// Checkpoints a node keeps for comparison: 32,768. A day of 5 s windows is 17,280, so the node
/// holds the last day and three quarters; an older one was published long before and is dropped
/// as a newer one comes (the oldest first), never a reallocation.
pub const MAX_CHECKPOINTS: usize = 32_768;
/// Snapshots a node keeps when asked to: the one at the window that just closed and the one
/// before it, which is the last the node knows its peers agreed with when the newest does not.
pub const SNAPSHOTS_KEPT: usize = 2;

/// What a node is made with.
// A7.2: cold struct, size guard waived: one per node
#[derive(Clone, Debug)]
pub struct NodeConfig {
    /// The origin line of its checkpoints.
    pub origin: String,
    /// Leaves its record holds at most (`oa_record::MAX_LEAVES` at the most).
    pub capacity: u64,
    /// Keep a snapshot of the engine at each window that closes (the last [`SNAPSHOTS_KEPT`]).
    pub keep_snapshots: bool,
}

/// Why a node did not consume an input.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum NodeError {
    /// The input has no log form (the record could not encode it).
    Encode(String),
    /// A cutoff with a receipt time before the epoch.
    Time,
    /// A cutoff in an earlier window than the one open.
    WindowRegression,
    /// The record is at its capacity; the input was not applied.
    Record(MerkleError),
    /// A checkpoint or a snapshot could not be made.
    Checkpoint(String),
}

/// What consuming one input produced.
// A7.2: cold struct, size guard waived: one per input
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consumed {
    /// The checkpoint of the window this input closed, if it did.
    pub closed: Option<CheckpointBody>,
    /// Why the engine refused the input, if it did: it is in the record all the same, and the
    /// picture stays what it was (a cutoff whose receipt time is not a whole second, or not later
    /// than the last, is one).
    pub refused: Option<String>,
}

/// An engine at the end of a window with the record up to it. The engine has no serialised form,
/// so the snapshot is an in-memory copy of the runtime; its hashes are those the node had when
/// the window closed.
// A7.2: cold struct, size guard waived: one per snapshot
pub struct Snapshot {
    pub claim: SnapshotClaim,
    /// The hashes of every leaf of the record up to the position of the snapshot.
    pub leaves: Vec<Hash>,
    pub runtime: RegionalRuntime,
}

/// Why a snapshot was not accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum CatchUpError {
    /// Its position or hashes are not those of the agreed checkpoint.
    Refused(SnapshotRefusal),
    /// The leaf hashes it carries do not make the root it claims.
    Leaves,
    Record(MerkleError),
}

/// One node.
// A7.2: cold struct, size guard waived: one per node
pub struct Node {
    origin: String,
    runtime: RegionalRuntime,
    side: InputSide,
    tree: MerkleTree,
    window_inputs: InputHasher,
    window: Option<u64>,
    window_first: u64,
    picture: Hash,
    checkpoints: VecDeque<CheckpointBody>,
    snapshots: VecDeque<Snapshot>,
    keep_snapshots: bool,
    lane: Option<Box<Lane>>,
}

fn initial_picture() -> Hash {
    picture_hash(&[])
}

impl Node {
    /// A node on a fresh engine, with an empty record.
    pub fn new(
        config: &NodeConfig,
        runtime: RegionalRuntime,
        side: InputSide,
    ) -> Result<Self, MerkleError> {
        Ok(Self {
            origin: config.origin.clone(),
            runtime,
            side,
            tree: MerkleTree::new(config.capacity)?,
            window_inputs: InputHasher::new(),
            window: None,
            window_first: 0,
            picture: initial_picture(),
            checkpoints: VecDeque::new(),
            snapshots: VecDeque::new(),
            keep_snapshots: config.keep_snapshots,
            lane: None,
        })
    }

    /// A node that starts from a snapshot. The snapshot is accepted only if its position and
    /// hashes are those of `agreed`, a checkpoint peers agreed on, and the leaf hashes it carries
    /// make the root it claims. The node has no checkpoints of its own until its first window
    /// closes.
    pub fn from_snapshot(
        snapshot: Snapshot,
        agreed: &CheckpointBody,
        config: &NodeConfig,
        side: InputSide,
    ) -> Result<Self, CatchUpError> {
        check_snapshot(&snapshot.claim, agreed).map_err(CatchUpError::Refused)?;
        let tree = MerkleTree::from_leaf_hashes(&snapshot.leaves, config.capacity)
            .map_err(CatchUpError::Record)?;
        if tree.size() != snapshot.claim.size || tree.root() != snapshot.claim.root {
            return Err(CatchUpError::Leaves);
        }
        Ok(Self {
            origin: config.origin.clone(),
            runtime: snapshot.runtime,
            side,
            tree,
            window_inputs: InputHasher::new(),
            window: None,
            window_first: snapshot.claim.size,
            picture: snapshot.claim.picture,
            checkpoints: VecDeque::new(),
            snapshots: VecDeque::new(),
            keep_snapshots: config.keep_snapshots,
            lane: None,
        })
    }

    /// Gives the node its comparison lane (a second engine; see `lane`).
    pub fn with_lane(mut self, lane: Lane) -> Self {
        self.lane = Some(Box::new(lane));
        self
    }

    pub fn lane(&self) -> Option<&Lane> {
        self.lane.as_deref()
    }

    pub fn lane_mut(&mut self) -> Option<&mut Lane> {
        self.lane.as_deref_mut()
    }

    /// Records in the node's record.
    pub fn size(&self) -> u64 {
        self.tree.size()
    }

    pub fn record(&self) -> &MerkleTree {
        &self.tree
    }

    /// The picture hash after the last frame.
    pub fn picture(&self) -> Hash {
        self.picture
    }

    /// The checkpoints it still holds, oldest first.
    pub fn checkpoints(&self) -> Vec<CheckpointBody> {
        self.checkpoints.iter().cloned().collect()
    }

    /// Takes the snapshot made when window `window` closed, if the node still holds it.
    pub fn take_snapshot(&mut self, window: u64) -> Option<Snapshot> {
        let at = self
            .snapshots
            .iter()
            .position(|s| s.claim.window == window)?;
        self.snapshots.remove(at)
    }

    /// The leaf hash of an input: the hash of its kind byte and body as the input log writes
    /// them, so the same input has the same leaf at every node and every position.
    pub fn leaf_of(input: &LogInput) -> Result<Hash, NodeError> {
        let (kind, body) = record_kind_and_body(input).map_err(NodeError::Encode)?;
        Ok(leaf_hash_parts(&[&[kind], &body]))
    }

    /// Records one input and applies it ("log first, then apply"). A cutoff in a later window
    /// than the open one first closes that window and emits its checkpoint.
    pub fn consume(&mut self, input: &LogInput) -> Result<Consumed, NodeError> {
        let leaf = Self::leaf_of(input)?;
        let cutoff = match input {
            LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. } => {
                Some(window_number(batch.receipt_ns).ok_or(NodeError::Time)?)
            }
            _ => None,
        };
        if self.tree.size() >= self.tree.capacity() {
            return Err(NodeError::Record(MerkleError::Full));
        }
        let mut closed = None;
        if let Some(number) = cutoff {
            match self.window {
                Some(open) if number < open => return Err(NodeError::WindowRegression),
                Some(open) if number > open => closed = Some(self.close(open)?),
                _ => {}
            }
            self.window = Some(number);
        }
        self.tree.append(leaf).map_err(NodeError::Record)?;
        self.window_inputs.add(&leaf);
        let refused = self.apply(input);
        if let (
            Some(lane),
            LogInput::Step { batch, .. } | LogInput::StepPerformance { batch, .. },
        ) = (self.lane.as_mut(), input)
        {
            lane.observe(batch);
        }
        Ok(Consumed { closed, refused })
    }

    /// Applies an input to the engine; the reason it refused it, if it did.
    fn apply(&mut self, input: &LogInput) -> Option<String> {
        let applied = apply_with(&mut self.runtime, &mut self.side, input);
        match applied.evidence {
            Evidence::Frame {
                frame,
                pixels,
                state,
                alerts,
                entry,
                ..
            } => {
                self.picture = picture_hash(&[frame, pixels, state, alerts, entry]);
                None
            }
            Evidence::Refused(reason) => Some(reason),
            _ => None,
        }
    }

    /// Applies an input to the engine without recording it: a bit flip in the engine's own
    /// memory, for the fault injection of section 11. The record does not show it, which is what
    /// makes the fault a compute fault and not a data-path one.
    pub fn inject_unrecorded(&mut self, input: &LogInput) {
        self.apply(input);
    }

    fn close(&mut self, number: u64) -> Result<CheckpointBody, NodeError> {
        let size = self.tree.size();
        let body = CheckpointBody {
            origin: self.origin.clone(),
            size,
            root: self.tree.root(),
            window: Window {
                number,
                first: self.window_first,
                end: size,
            },
            inputs: self.window_inputs.finish(),
            state: self.picture,
        };
        if self.keep_snapshots {
            let runtime =
                regional_checkpoint_clone(&self.runtime).map_err(NodeError::Checkpoint)?;
            if self.snapshots.len() >= SNAPSHOTS_KEPT {
                self.snapshots.pop_front();
            }
            self.snapshots.push_back(Snapshot {
                claim: SnapshotClaim {
                    window: number,
                    size,
                    root: body.root,
                    picture: body.state,
                },
                leaves: self.tree.leaves(0, size).to_vec(),
                runtime,
            });
        }
        if self.checkpoints.len() >= MAX_CHECKPOINTS {
            self.checkpoints.pop_front();
        }
        self.checkpoints.push_back(body.clone());
        self.window_first = size;
        Ok(body)
    }
}

/// The verdict on one window two nodes both reached.
// A7.2: cold struct, size guard waived: one per window
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowVerdict {
    pub window: u64,
    pub verdict: Verdict,
}

/// Compares two nodes' checkpoints window by window, oldest first, for the windows both hold.
pub fn compare_histories(a: &[CheckpointBody], b: &[CheckpointBody]) -> Vec<WindowVerdict> {
    a.iter()
        .filter_map(|x| {
            let y = b.iter().find(|y| y.window.number == x.window.number)?;
            Some(WindowVerdict {
                window: x.window.number,
                verdict: compare(x, y),
            })
        })
        .collect()
}

/// Reads every input of a log file, with the sealed-path and chain checks the session's own
/// replay makes, for an engine built the way the log's run built it. The rules a log names, for its
/// entry records and for its traffic, say how the log is read and are no inputs of the node, which
/// runs under the present ones: they are left out, as is the record that a log goes on in a new file, and a log that names none, from before the rule, is refused.
pub fn read_inputs(log: &Path, runtime: &RegionalRuntime) -> Result<Vec<LogInput>, String> {
    let source = oa_regional_session::input_log_file::open_log(log)?;
    let adaptation = regional_adaptation_sha256(runtime);
    let mut reader = StreamReader::new(source, &adaptation)
        .map_err(|fault| oa_regional_session::input_log_file::fault_text(&fault))?;
    let mut inputs = Vec::new();
    let mut named = false;
    loop {
        match reader.next_record() {
            Ok(Some((_, LogInput::Audit(AuditInput::EntryRule)))) => named = true,
            Ok(Some((_, LogInput::SessionRules { .. } | LogInput::GoesOn))) => {}
            Ok(Some((_, input))) => inputs.push(input),
            Ok(None) if named => return Ok(inputs),
            Ok(None) => return Err("the log names no rule for its entry records; replay it".into()),
            Err(fault) => return Err(oa_regional_session::input_log_file::fault_text(&fault)),
        }
    }
}
