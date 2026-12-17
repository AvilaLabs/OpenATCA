#![forbid(unsafe_code)]
//! The conformance kit's reference display (row w2-73, step 5, OA-DIF-020 to OA-DIF-022): the
//! adapter that lets the kit (`crates/oa-display-kit`, which names nothing but the interface) play
//! its scenarios at the reference display, and the tool that records the scenarios from the
//! session and checks the committed bytes against a fresh recording.
//!
//! Class: shell. The kit crate stays free of the engine because the adapter is here: the reference
//! display draws through the session's scope state, so the adapter links the session.

mod adapter;
pub mod record;

pub use adapter::{encode_report, refusal_words, Drawn, ReferenceDisplay};
