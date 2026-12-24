#![forbid(unsafe_code)]
//! The reference display on a real screen, as a process of its own (OA-DIF-058, row w5-04). It gets its frames
//! over the local stream (`docs/interface/STREAM.md`) and sends the entries typed at it, so it stays on the
//! screen when the engine it shows is lost and another goes on. Shell (B1, B3, B7).
//!
//! The process that owns the terminal may have no second thread (`oa-display-present`), so everything here
//! is one loop: [`desk::Desk`] is that loop without the devices, and the program adds them.

pub mod desk;
pub mod entries;
pub mod screen;
