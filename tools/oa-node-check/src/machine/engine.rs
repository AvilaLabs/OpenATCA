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
    /// The comparison lane's state at a window boundary, held in memory so that the lane can go
    /// back to it. A snapshot is an in-memory copy: a restart replays the node's own log.
    type Snap: Clone;

    /// Records and applies a feed batch in the live lane and takes its reports into the
    /// comparison lane. Returns the checkpoint of the live window the batch closed, if it
    /// closed one. An `Err` means the input was refused and changed nothing.
    fn consume(&mut self, input: &Self::Input) -> Result<Option<CheckpointBody>, String>;
    /// Whether the window has waited out the late-arrival allowance at this node.
    fn is_ready(&self, window: u64) -> bool;
    /// The reports this node holds for a window, each with the leaf hash it was given.
    fn local(&self, window: u64) -> Vec<Self::Item>;
    /// The reports of a feed batch that the comparison lane takes, each with the window of its
    /// measurement time: what the node's log holds of a window. The lane takes the same of it:
    /// a report measured too far ahead of the cutoff is left out of both.
    fn reports_of(input: &Self::Input) -> Vec<(u64, Self::Item)>;
    /// The windows [`Engine::reports_of`] has reports of, without the work of the leaves.
    fn windows_of(input: &Self::Input) -> Vec<u64>;
    /// Whether the comparison lane dropped, or may have dropped, a report of the window for lack
    /// of room: what it holds of it is then not all the node was fed.
    fn dropped(&self, window: u64) -> bool;
    /// The leaf an item says it has.
    fn leaf(item: &Self::Item) -> Hash;
    /// The most reports a window holds: a summary that lists more is refused. A member's byte
    /// budget for summaries carries one summary of this size per window period, so it always
    /// carries the most a member can validly sign for a new window.
    const MAX_ITEMS: usize;
    /// The most bytes one report encodes to (`encode_item`): a proof that a summary lists a
    /// report of another window holds the summary and the report.
    const MAX_ITEM_BYTES: usize;
    /// Windows the comparison lane can adopt again in one tick without holding up the live lane:
    /// after a revision that replayed `k` windows the next waits `k` over this many ticks.
    const REPLAY_WINDOWS_PER_TICK: u64;
    /// Whether the item hashes to the leaf it says it has.
    fn intact(item: &Self::Item) -> bool;
    /// Whether the item's measurement time is inside the window.
    fn in_window(item: &Self::Item, window: u64) -> bool;
    /// Whether the item may be part of the window's set: it hashes to its leaf and belongs to the
    /// window. A set with an item that does not is refused by the lane whole.
    fn verify(item: &Self::Item, window: u64) -> bool {
        Self::intact(item) && Self::in_window(item, window)
    }
    /// Steps the comparison lane once over `set` (every item already verified) and returns its
    /// checkpoint. Windows come in order; a window comes again only after `restore`.
    fn adopt(&mut self, window: u64, set: &[Self::Item]) -> Result<CheckpointBody, String>;

    /// The comparison lane as it is now. An `Err` means a copy could not be made (an engine that
    /// copies its memory can run out of it): the node stops, as when the lane refuses a set.
    fn snapshot(&self) -> Result<Self::Snap, String>;
    /// Puts the comparison lane back to a snapshot (the live lane is left as it is), which stays
    /// as it is, so that the lane can go back to it again.
    fn restore(&mut self, snap: &Self::Snap) -> Result<(), String>;

    /// A second comparison lane, made from a snapshot: a revision that goes back far adopts its
    /// windows in it, a few each tick, while the first lane goes on, and the two are exchanged
    /// when it has caught up. It holds what a snapshot holds and none of the first lane's open
    /// windows or counters.
    type Replay;
    /// A second lane in the state of `snap`. An `Err` means it could not be made (a copy of the
    /// memory of an engine can run out of it).
    fn replay_begin(&self, snap: &Self::Snap) -> Result<Self::Replay, String>;
    /// Steps the second lane once over `set` (every item verified) and returns its checkpoint,
    /// as `adopt` does for the first lane, with the faults of the engine in the same way.
    fn replay_adopt(
        &self,
        lane: &mut Self::Replay,
        window: u64,
        set: &[Self::Item],
    ) -> Result<CheckpointBody, String>;
    /// The second lane as it is now.
    fn replay_snapshot(&self, lane: &Self::Replay) -> Result<Self::Snap, String>;
    /// Makes the second lane the comparison lane, in one step: what the first lane holds for the
    /// windows still waiting and its counters stay with the engine.
    fn replay_exchange(&mut self, lane: &mut Self::Replay) -> Result<(), String>;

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
