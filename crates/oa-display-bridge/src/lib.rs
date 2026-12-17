#![forbid(unsafe_code)]
//! oa-display-bridge: the web demo's bridge (row w2-73, steps 6 and 7, OA-DIF-027,
//! `docs/interface/STREAM.md`). A browser is a display of the local stream: the bridge serves one
//! page and a WebSocket on 127.0.0.1, draws each frame with the reference display, sends the page
//! what was placed, and sends the engine the page's reports and entries.
//!
//! The bridge links the stream, the interface and the reference display, and nothing of the engine:
//! the adaptation the display draws on is given to [`serve`] as bytes. A test holds the crates
//! this can reach to the ones a display may link.

mod bridge;
mod json;

pub use bridge::{serve, Notes, PAGE};
