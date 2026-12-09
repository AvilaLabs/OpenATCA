#![forbid(unsafe_code)]
//! Bounded normalized regional-session input and receipt-time staging. Class: shell (RULESET
//! B1, B3, B7). Runtime bridges use explicitly approved existing workspace components.
//!
//! MSAW attachment uses the checked runtime entry point; callers cannot bypass its budget
//! admission through the internal surveillance setter.
//! ```compile_fail
//! let _unchecked = oa_regional_session::surveillance::surveillance_enable_msaw;
//! ```

pub mod alert_control;
mod block_grid;
mod block_marks;
pub mod bundle;
pub mod ca_console;
mod ca_onset;
pub mod cli;
pub mod code_bank_session;
#[cfg(test)]
mod code_bank_session_tests;
pub mod commands;
pub mod conflict_probe;
pub mod crda_session;
#[cfg(test)]
mod crda_session_tests;
pub mod entry_audit;
pub mod feed_interval;
pub mod fill_monitor;
pub mod final_monitor;
pub mod flight;
#[cfg(test)]
mod frame_buffer_tests;
pub mod hold_console;
pub mod holds;
#[cfg(test)]
mod holds_tests;
pub mod input_log;
mod input_log_codec;
mod input_log_codec_ext;
#[cfg(test)]
mod input_log_codec_tests;
#[cfg(test)]
mod input_log_cost_tests;
#[cfg(test)]
mod input_log_ext_tests;
pub mod input_log_file;
pub mod input_log_more;
#[cfg(test)]
mod input_log_more_codec_tests;
#[cfg(test)]
mod input_log_overlap_tests;
#[cfg(test)]
mod input_log_radar_tests;
mod input_log_state;
#[cfg(test)]
mod input_log_state_tests;
#[cfg(test)]
mod input_log_stream_tests;
#[cfg(test)]
mod input_log_tests;
pub mod liveview;
#[cfg(test)]
mod liveview_tests;
mod map;
pub mod mci_session;
#[cfg(test)]
mod mci_session_tests;
pub mod memory_guard;
pub mod memory_series;
#[cfg(test)]
mod memory_soak_tests;
pub mod msaw_bridge;
mod msaw_provider;
pub mod nam_flight;
pub mod nam_handoff;
pub mod nam_pointout;
pub mod operator;
pub mod performance;
pub mod probe_cycle;
mod probe_grid;
mod probe_segments;
pub mod processor_inventory;
pub mod radar_fusion;
pub mod radar_input;
pub mod radar_merge;
pub mod rate_stats;
pub mod raw_fallback;
mod redraw_window;
pub mod relief_brief;
pub mod route;
pub mod route_conform;
#[cfg(test)]
mod route_session_tests;
pub mod runtime;
pub mod scale_clip;
pub mod scale_drill;
pub mod scale_heap;
pub mod scale_load;
#[cfg(test)]
mod scale_measure_tests;
pub mod scale_memory;
pub mod scale_nuisance;
#[cfg(test)]
mod scale_nuisance_tests;
pub mod scale_recovery;
pub mod scale_resident;
pub mod scale_response;
pub mod scale_run;
pub mod scale_stages;
pub mod sector_console;
pub mod sectors;
#[cfg(test)]
mod sectors_tests;
pub mod separation_mode;
pub mod signin;
#[cfg(test)]
mod signin_tests;
pub mod stage_clock;
mod strip_row;
pub mod sua;
#[cfg(test)]
mod sua_tests;
pub mod surveillance;
pub mod track_counts;
pub mod update_summary;
pub mod wake_session;
#[cfg(test)]
mod wake_session_tests;
pub mod whole_nas;
pub mod whole_nas_commands;
pub mod whole_nas_frames;
pub mod whole_nas_pace;
pub mod whole_nas_record;

pub use oa_regional_input::{
    feed_gap, input, recordings, recordings_cli, recordings_reader, recordings_stream, session,
};
// The shared clone and hash helpers stay crate-private here.
use oa_regional_input::checkpoint;
#[cfg(test)]
mod recordings_runtime_tests;

pub use input::{
    parse_event_line, parse_event_line_counted, EventKind, FlightOperation, HandoffOperation,
    Identity, InputError, NormalizedEvent, PositionAccuracy, RouteFixInput, SourceKind,
    MAX_EVENT_LINE_BYTES,
};
pub use runtime::{
    regional_last_cutoff_audit, regional_new_with_profile, regional_phase_candidate_totals,
    regional_profile_limits, PhaseCandidateTotals, RegionalRunProfile,
    DEFAULT_REGIONAL_RUN_PROFILE,
};
pub use session::{
    flush_receipt_group, push_event, session_cursor_new, session_cursor_new_with_limit,
    session_cursor_new_with_profile_limits, session_total_events, summarize_input_batch,
    summarize_input_batch_with_limit, CutoffAudit, FrameEvidence, ReceiptBatch, SessionCursor,
    SessionError, MAX_EVENTS_PER_RECEIPT, MAX_RECORDED_PROFILE_EVENTS, MAX_SESSION_EVENTS,
    RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
};
