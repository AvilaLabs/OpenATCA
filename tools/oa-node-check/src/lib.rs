#![forbid(unsafe_code)]
//! Nodes of the network (docs/NODE_NETWORK.md sections 2 to 6), as a shell around the regional
//! engine. Class: shell (RULESET B1, B3, B7).
//!
//! A [`node::Node`] runs the engine on the inputs it is given, keeps its own record (a Merkle
//! tree over every input, `oa-record`) and emits a checkpoint for each comparison window once the
//! first cutoff of a later window shows the window is complete. Two or more nodes fed the same
//! inputs emit checkpoints that [`oa_record::compare`] classifies; [`repair`] rebuilds a node that
//! missed an input, and [`node::Node::from_snapshot`] starts a node from a snapshot.
//!
//! No network, file or clock is touched here: the inputs, the peers' checkpoints and the inputs
//! a node fetches are values the caller passes in. The engine, its input log encoding and its
//! replay are the ones the session itself uses.

pub mod checkpoint_file;
pub mod excerpt;
pub mod lane;
pub mod machine;
pub mod node;
pub mod repair;
pub mod shed;
pub mod sim;

pub use lane::{
    alarm_nodes, event_leaf, reconcile_ready, EventLeaf, Lane, LaneCounters, LaneError,
    LaneSnapshot, Summary, WindowReport, LATE_NS, MAX_EVENTS_PER_WINDOW, MAX_OPEN_WINDOWS,
};
pub use node::{
    compare_histories, read_inputs, CatchUpError, Consumed, Node, NodeConfig, NodeError, Snapshot,
    WindowVerdict, MAX_CHECKPOINTS, SNAPSHOTS_KEPT,
};
pub use repair::{rebuild_missing, RepairError};
