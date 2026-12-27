#![forbid(unsafe_code)]
//! oa-fresh-day: the tools of the fresh-day row (w2-66, docs/design/FRESH_DAY.md). Shell (B1, B3).
//!
//! [`stdds_extract`] makes the compact copy of one day's STDDS TAIS tracks inside the ZJX box, the
//! reference the daily grade is made against, and checks it. [`tracks_file`] reads the track files of a
//! replay, and [`grade`] sets our tracks against the STDDS ones. The shadow row (w5-03,
//! docs/design/SHADOW_COMPARISON.md) adds [`feeds`] (the recorded feeds, read for comparison),
//! [`census`] (what each feed carries) and [`shadow`] (the comparison per output, over the same
//! grader). [`day_compare`] sets two records of the same days against each other, second by second
//! (row w2-67).

pub mod by_hour;
pub mod causes;
pub mod census;
pub mod centre;
pub mod class;
pub mod day_compare;
pub mod feeds;
pub mod grade;
pub mod judges;
pub mod own_path;
pub mod shadow;
mod shadow_lost;
pub mod shadow_scope;
mod shadow_unfed;
pub mod stdds_extract;
pub mod tracks_file;
