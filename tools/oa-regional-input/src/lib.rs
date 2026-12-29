#![forbid(unsafe_code)]
//! Bounded normalized regional-session input, receipt-time staging and the recording importers.
//! Class: shell (RULESET B1, B3, B7). The session crate re-exports every module, so existing
//! `oa_regional_session::input`-style paths keep working.

mod accuracy_words;
pub mod checkpoint;
pub mod feed_gap;
pub mod input;
pub mod limits;
pub mod meter;
pub mod recordings;
pub mod recordings_cli;
pub mod recordings_reader;
pub mod recordings_stream;
#[cfg(test)]
mod route_text_tests;
pub mod session;
#[cfg(any(test, feature = "test-support"))]
pub mod test_texts;
