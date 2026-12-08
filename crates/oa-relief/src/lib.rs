#![forbid(unsafe_code)]
//! oa-relief: sign-in per position and the position relief briefing (OA-FLT-066, OA-FLT-067), the
//! state and the text of them. Class: split (RULESET B1, B7); the state and the text are `core`, the
//! registry file's text is `shell`.
//!
//! The operated console (`oa-regional-session`) and the web demo (`oa-demo-engine`) read the same
//! code, so what a controller sees in the browser is the console's own wording.
//!
//! * `core::signin`: who holds each position, the relief offer, the plan of every command and the
//!   words of its answers. It keeps no file, no audit record and no clock; the console writes the
//!   record before a plan takes effect and the demo has none to write.
//! * `core::brief`: the relief briefing, facts in and lines out, following JO 7210.3EE 2-2-4c.1.
//! * `core::text`: names and printable text.
//! * `shell::registry`: the controller registry file.

// B10: 64-bit native targets and the audited wasm32-unknown-unknown target are supported.
#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("oa-relief supports 64-bit targets and audited wasm32-unknown-unknown only");

pub mod core;
pub mod shell;

pub use crate::core::{brief, signin, text};
pub use crate::shell::registry::{parse_registry, MAX_REGISTRY_BYTES};
