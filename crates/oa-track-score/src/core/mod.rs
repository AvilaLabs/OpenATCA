//! The core (RULESET B1, B2): pure functions of plain data. No file, clock, environment or thread
//! appears under this module; time is an input. The modules are re-exported at the crate root, so
//! `oa_track_score::track_score` is `oa_track_score::core::track_score`.

pub mod esassp;
pub mod esassp_data;
pub mod track_score;
