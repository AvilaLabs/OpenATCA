//! Checks of a loaded chart. The loader and the queries do not use them.
//!
//! * [`rings`]: ring integrity per sector (self-intersection, spikes, holes), counted and never
//!   repaired.

pub mod rings;
