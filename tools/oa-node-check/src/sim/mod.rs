//! The deterministic simulation of the nodes' shell (shell), docs/NODE_NETWORK.md section 11.
//!
//! One `u64` seed makes a [`plan::Plan`]: an explicit list of faults of the network, the
//! disks, the clocks, the feeds and the nodes themselves. A [`world::World`] runs the nodes'
//! state machines (`crate::machine`) under that plan in virtual time, and [`check`] asks of the
//! record of the run what the design promises. A failure is replayed from its seed, and the plan
//! is reduced by dropping faults while it still fails ([`run::shrink`]).

pub mod after_faults;
pub mod auth;
pub mod check;
mod compared;
pub mod plan;
pub mod real;
pub mod rng;
pub mod run;
pub mod toy;
pub mod world;
