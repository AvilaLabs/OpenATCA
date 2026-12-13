#![forbid(unsafe_code)]
//! oa-track-score: the track scorecard and the exact synthetic truth it is scored against, moved
//! out of `oa-track` so the tracker that a facility runs holds no scoring code (row w2-68).
//! Measurement only: nothing in a product program links this crate.
//!
//! * [`track_score`] scores a tracker's published rows against truth points; [`esassp`] and
//!   [`esassp_data`] are the ESASSP metrics it hands them to.
//! * [`synth_truth`] builds exact synthetic trajectories as an `oa-truth` `Truth`.
//!
//! The interval statistics of `oa_track::scoring` stay in `oa-track`: `openatca-core` uses them.

// The width of `usize` is fixed by construction: no 32-bit build (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("this crate supports 64-bit targets only");

pub mod core;
pub mod shell;

pub use crate::core::{esassp, esassp_data, track_score};
pub use crate::shell::synth_truth;
