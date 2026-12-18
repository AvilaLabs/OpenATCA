//! What the node's state machine needs of an engine (shell).
//!
//! The state machine (`machine`) is the same code whether the engine behind it is the regional
//! engine (a [`crate::Node`] with its [`crate::Lane`]) or the toy engine of `sim::toy`, a hash
//! over its inputs that lets thousands of seeds test the protocol cheaply.

use oa_record::{CheckpointBody, Hash};

/// One node's engines: the live lane, which computes from the node's own feed only, and the
/// comparison lane, which computes over the reconciled input set of each window.
pub trait Engine {
    /// One feed batch, as the node's log holds it.
    type Input: Clone + std::fmt::Debug;
    /// One report, as nodes exchange it: the report and the leaf hash that names it.
    type Item: Clone + std::fmt::Debug;

    /// Records and applies a feed batch in the live lane and takes its reports into the
    /// comparison lane. Returns the checkpoint of the live window the batch closed, if it
    /// closed one. An `Err` means the input was refused and changed nothing.
    fn consume(&mut self, input: &Self::Input) -> Result<Option<CheckpointBody>, String>;
    /// Whether the window has waited out the late-arrival allowance at this node.
    fn is_ready(&self, window: u64) -> bool;
    /// The reports this node holds for a window, each with the leaf hash it was given.
    fn local(&self, window: u64) -> Vec<Self::Item>;
    /// The leaf an item says it has.
    fn leaf(item: &Self::Item) -> Hash;
    /// Whether the item hashes to the leaf it says it has.
    fn verify(item: &Self::Item) -> bool;
    /// Steps the comparison lane once over `set` (every item already verified) and returns its
    /// checkpoint. Windows come in order, each once.
    fn adopt(&mut self, window: u64, set: &[Self::Item]) -> Result<CheckpointBody, String>;

    fn encode_input(input: &Self::Input) -> Vec<u8>;
    fn decode_input(bytes: &[u8]) -> Option<Self::Input>;
    fn encode_item(item: &Self::Item) -> Vec<u8>;
    fn decode_item(bytes: &[u8]) -> Option<Self::Item>;

    /// Makes the engine compute wrong on every cycle (the fault of section 11). The same
    /// wrong answer at every machine given it.
    fn corrupt_compute(&mut self);
    /// A bit flip in the engine's memory, once; `pick` chooses the bit.
    fn flip_state(&mut self, pick: u64);
    /// A bit flip in a held report; `pick` chooses the bit.
    fn flip_item(item: &mut Self::Item, pick: u64);
    /// Lets a peer's report into the live lane. Only the planted bug of the simulator's proof
    /// calls it: peer data never enters the live lane.
    fn ingest_peer(&mut self, item: &Self::Item);
}
