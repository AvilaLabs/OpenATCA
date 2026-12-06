//! The core (RULESET B1, B2): pure functions of plain data. No file, clock, environment or thread
//! appears under this module; time is an input. Every module states its class in its header; the
//! modules are re-exported at the crate root, so `oa_track::radar` is `oa_track::core::radar`.

pub mod assoc;
pub mod cat048;
pub mod coarse;
pub(crate) mod coarse_polar;
pub mod code_conflict;
pub mod esassp;
pub mod esassp_data;
pub mod fixed_map;
pub mod fusion_params;
pub mod output_hash;
pub mod params;
pub mod radar;
pub mod radar_split;
pub mod registration;
pub mod scoring;
pub mod track_score;
pub mod types;
