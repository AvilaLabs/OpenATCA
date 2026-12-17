#![forbid(unsafe_code)]
//! The conformance kit's reference display (row w2-73, step 5, OA-DIF-020 to OA-DIF-022): the
//! adapter that lets the kit (`crates/oa-display-kit`, which names nothing but the interface) play
//! its scenarios at the reference display, and the tool that records the scenarios from the
//! session and checks the committed bytes against a fresh recording.
//!
//! Class: shell. The kit crate stays free of the engine, and so does the reference display
//! (`oa-reference-adapter`): the session is linked here, to record the scenarios and to give the
//! display the adaptation they were recorded on.

mod adaptation;
pub mod record;

pub use adaptation::{reference_display, synthetic_adaptation};
pub use oa_reference_adapter::{encode_report, refusal_words, Drawn, ReferenceDisplay};
