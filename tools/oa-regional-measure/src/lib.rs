#![forbid(unsafe_code)]
//! The measurement harness of the regional session (row w2-66, w2-68): the scale load runs, the
//! whole-NAS replay at one-times pace, the input-response and nuisance measurements and the
//! memory series. Class: shell (RULESET B1, B3, B7).
//!
//! This crate depends on `oa-regional-session`; the session does not depend on it, and no facility
//! program links it. Nothing here is read by a decision of the session: times are measured and
//! printed, never hashed.

#[cfg(test)]
mod flight_table_measure_tests;
pub mod memory_series;
#[cfg(test)]
mod memory_soak_tests;
mod mirror;
mod offer;
pub mod scale_alert_dump;
pub mod scale_alert_load;
#[cfg(test)]
mod scale_alert_load_tests;
pub mod scale_clip;
pub mod scale_frame_dump;
pub mod scale_inhibit;
#[cfg(test)]
mod scale_measure_tests;
pub mod scale_nuisance;
#[cfg(test)]
mod scale_nuisance_tests;
pub mod scale_radar;
pub mod scale_rate_dump;
pub mod scale_response;
pub mod scale_spells;
pub mod scale_stages;
pub mod scale_tracking_causes;
#[cfg(test)]
mod scale_tracking_causes_tests;
pub mod serving;
pub mod serving_feed;
mod serving_seat;
pub mod supervisor;
pub mod supervisor_pair;
pub mod update_summary;
pub mod whole_nas;
pub mod whole_nas_airspace;
pub mod whole_nas_commands;
pub mod whole_nas_days;
#[cfg(test)]
mod whole_nas_days_tests;
mod whole_nas_driver;
#[cfg(test)]
mod whole_nas_empty_tests;
pub mod whole_nas_frames;
#[cfg(test)]
mod whole_nas_held_tests;
pub mod whole_nas_pace;
pub mod whole_nas_plans;
pub mod whole_nas_record;
#[cfg(test)]
mod whole_nas_step_io_tests;
pub mod whole_nas_writer;

// The session's modules the harness reaches, under their own names, so the code moved here reads as it did.
use oa_regional_session::{
    alert_control, cli, display_report, entry_audit, entry_request, hold_console, input, input_log,
    input_log_file, mci_session, measure_access, msaw_bridge, operator, rate_stats,
    recordings_reader, recordings_stream, route_conform, runtime, scale_drill, scale_heap,
    scale_load, scale_memory, scale_resident, scale_run, session, stage_clock, surveillance,
};
// The ones only the tests of this crate use.
#[cfg(test)]
use oa_regional_session::{parse_event_line, recordings, scale_recovery};
