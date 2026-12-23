//! The shell (RULESET B1, B3): the decoder-facing adapter, the stateful fusion layer, allocation
//! accounting and the policy wrappers around the core tracker. Every module states its class in
//! its header; the modules are re-exported at the crate root.

pub mod adsb;
pub mod applied;
pub mod cat048;
pub mod footprint;
pub mod fusion;
pub(crate) mod tracker;
pub mod wam;
