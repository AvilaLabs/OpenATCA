#![forbid(unsafe_code)]
//! oa-fresh-day: the tools of the fresh-day row (w2-66, docs/design/FRESH_DAY.md). Shell (B1, B3).
//!
//! [`stdds_extract`] makes the compact copy of one day's STDDS TAIS tracks inside the ZJX box, the
//! reference the daily grade is made against, and checks it. [`tracks_file`] reads the track files of a
//! replay, and [`grade`] sets our tracks against the STDDS ones.

pub mod grade;
pub mod stdds_extract;
pub mod tracks_file;
