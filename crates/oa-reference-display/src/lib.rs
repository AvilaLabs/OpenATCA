#![forbid(unsafe_code)]
//! The reference display's drawing of the scope (row w2-73, step 1b, OA-DIF-007): the picture is
//! drawn from the decoded presentation frame (`docs/interface/PRESENTATION_FRAME.md`), the
//! adaptation and the display's own state, and from nothing the engine holds. This crate depends
//! on no engine crate, so a drawing that reads the engine's state does not compile. Class: shell.

pub mod block_grid;
pub mod block_marks;
pub mod controls;
pub mod declutter;
pub mod display;
pub mod emergency_list;
pub mod isr;
#[cfg(test)]
mod place_switch_tests;
pub mod report;
pub mod route_status;
pub mod scope;
pub mod setup;
pub mod silence;
mod source_marks;
pub mod stage_clock;
pub mod strip_row;
