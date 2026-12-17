#![forbid(unsafe_code)]
//! oa-scope-core: the scope's picture from plain inputs (the core of `oa-scope-replay`, moved
//! here so that a display can draw without linking the tracker). Class: split (RULESET B7).
//!
//! * [`rows`]: tracker output rows kept per address as plain columns, and the pure conversion of
//!   the rows at a time into a target set. It sees no tracker or decoder type: only slices.
//! * [`frame`]: the per-frame state to display list to pixels chain over the map and the traffic,
//!   with every table allocated once.
//! * [`raw`] and [`position`]: the raw picture's targets and the position model.
//!
//! The tracker, the decoder, the files and the clock stay in `oa-scope-replay`, which re-exports
//! these modules under its own name.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("this crate supports 64-bit targets only");

pub mod core;
pub mod shell;

pub use crate::core::{frame, position, raw, rows};
