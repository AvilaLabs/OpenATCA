#![forbid(unsafe_code)]
//! oa-display-demo: the engine's end of the local display stream, and the web demo's bridge (row
//! w2-73, step 6, OA-DIF-023 to OA-DIF-027, `docs/interface/STREAM.md`).
//!
//! [`engine::Engine`] steps the session's synthetic dense scene, publishes each presentation frame
//! to the displays on the stream, and takes what they send back: reports go to the session's one
//! entry point for reports, and entry requests are read and noted. The bridge lets a browser be one
//! of those displays through `oa-display-bridge`, which links nothing of the engine.
//!
//! Class: shell, role demo. Nothing links this crate.

pub mod check;
pub mod engine;
