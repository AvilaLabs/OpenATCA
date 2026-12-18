//! Fetching what a node missed and replaying to agreement (shell, docs/NODE_NETWORK.md
//! section 6).

use crate::node::{CatchUpError, Node, NodeConfig, NodeError, Snapshot};
use oa_record::{CheckpointBody, InputHasher, MerkleTree};
use oa_regional_session::input_log::{InputSide, LogInput};

/// Why the inputs a node fetched were not used.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold enum, size guard waived: error value on the refusal path
pub enum RepairError {
    /// The snapshot of the last agreed window was refused.
    Snapshot(CatchUpError),
    /// The agreed window does not start where the snapshot ends.
    Position,
    /// The fetched inputs are not the ones the agreed checkpoint hashes: their hash over the
    /// window, or the root of the record with them, differs. Nothing is changed.
    Hash,
    Node(NodeError),
}

/// Rebuilds a node that missed an input in window `agreed.window`. It starts from `last_agreed`,
/// the snapshot of the window before, which `last_agreed_checkpoint` vouches for, and takes
/// `fetched`, the inputs of the agreed window as a peer served them, only if their window input
/// hash and the root of the record with them are those of `agreed`. It then replays them. The
/// returned node has consumed the whole agreed window; its checkpoint for it is emitted when the
/// first cutoff of the next window arrives, and equals `agreed` if the replay reached agreement.
pub fn rebuild_missing(
    last_agreed: Snapshot,
    last_agreed_checkpoint: &CheckpointBody,
    agreed: &CheckpointBody,
    fetched: &[LogInput],
    config: &NodeConfig,
    side: InputSide,
) -> Result<Node, RepairError> {
    let leaves = fetched
        .iter()
        .map(Node::leaf_of)
        .collect::<Result<Vec<_>, _>>()
        .map_err(RepairError::Node)?;
    let prefix = last_agreed.leaves.clone();
    if agreed.window.first != last_agreed.claim.size
        || agreed.window.end.checked_sub(agreed.window.first) != u64::try_from(leaves.len()).ok()
    {
        return Err(RepairError::Position);
    }
    let mut hasher = InputHasher::new();
    leaves.iter().for_each(|leaf| hasher.add(leaf));
    let mut check = MerkleTree::from_leaf_hashes(&prefix, config.capacity)
        .map_err(|e| RepairError::Snapshot(CatchUpError::Record(e)))?;
    for leaf in &leaves {
        check
            .append(*leaf)
            .map_err(|e| RepairError::Node(NodeError::Record(e)))?;
    }
    if hasher.finish() != agreed.inputs
        || check.size() != agreed.size
        || check.root() != agreed.root
    {
        return Err(RepairError::Hash);
    }
    let mut node = Node::from_snapshot(last_agreed, last_agreed_checkpoint, config, side)
        .map_err(RepairError::Snapshot)?;
    for input in fetched {
        node.consume(input).map_err(RepairError::Node)?;
    }
    Ok(node)
}
