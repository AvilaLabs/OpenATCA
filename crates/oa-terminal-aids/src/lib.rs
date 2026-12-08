#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-terminal-aids: the geometry core of two terminal aids, first slice (tracker row w4-14).
//! Class: core (RULESET B1, B7).
//!
//! * [`crda`]: the converging-runway ghost: where an aircraft inside its own approach region
//!   appears on the other approach of a pair.
//! * [`in_trail`]: the leader, the gap and the separation state of each aircraft on one final.
//! * [`mci`]: the Mode C intruder alert, a pair alert between a controlled track and an untracked
//!   Mode C target, predicted by conflict alert's own solver.
//! * [`wake`]: the wake turbulence table for aircraft on approach (JO 7110.65BB, TBL 5-5-2): an
//!   aircraft type to its category, and a pair of categories to the separation required in trail.
//!
//! No function allocates or panics on any input, and nothing here reads a file, a clock or the
//! network: the caller passes plain values in. Every region size, limit and offset is a value the
//! caller supplies; this crate holds no look-ahead constant and no display symbol; its only table
//! is [`wake`], whose every figure is the Order's.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("the core crates support 64-bit targets only, so that usize is 64 bits everywhere");

pub mod crda;
pub mod in_trail;
pub mod mci;
pub mod wake;
pub mod wake_types;
