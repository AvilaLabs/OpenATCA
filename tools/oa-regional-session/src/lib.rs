#![forbid(unsafe_code)]
//! Bounded normalized regional-session input and receipt-time staging. Class: shell (RULESET
//! B1, B3, B7). Runtime bridges use explicitly approved existing workspace components.
//!
//! MSAW attachment uses the checked runtime entry point; callers cannot bypass its budget
//! admission through the internal surveillance setter.
//! ```compile_fail
//! let _unchecked = oa_regional_session::surveillance::surveillance_enable_msaw;
//! ```

mod active_leg;
pub mod adsb_check;
pub mod alert_control;
mod alert_position;
pub(crate) mod archive_writer;
pub mod aural_events;
mod block_marks;
pub(crate) mod bounded_call;
mod callsign;
mod chain_rollbacks;
pub(crate) use oa_reference_display::block_grid;
pub mod bundle;
pub mod bundle_program;
pub mod bundle_signature;
pub mod ca_console;
mod ca_onset;
pub mod cli;
pub mod code_bank_session;
#[cfg(test)]
mod code_bank_session_tests;
#[cfg(test)]
mod code_confirm_session_tests;
pub mod commands;
pub mod conflict_probe;
pub mod crda_session;
#[cfg(test)]
mod crda_session_tests;
pub mod display_report;
#[cfg(test)]
mod display_report_tests;
pub mod durable_sync;
pub mod emergency_alerts;
pub mod emergency_console;
pub mod emergency_marks;
pub mod entry_audit;
mod entry_chain_start;
pub(crate) mod entry_chain_writer;
#[cfg(test)]
mod entry_family_failure_tests;
mod entry_held;
#[cfg(test)]
mod entry_inline_tests;
pub mod entry_outcome;
pub mod entry_pending;
#[cfg(test)]
mod entry_pending_tests;
pub mod entry_request;
#[cfg(test)]
mod entry_request_tests;
pub mod feed_interval;
pub mod field_counts;
pub mod fill_monitor;
pub mod final_monitor;
pub mod flight;
#[cfg(test)]
mod frame_buffer_tests;
pub mod frame_hold;
mod frame_text;
pub mod frame_work;
pub mod hold_console;
mod hold_fix_time;
mod hold_watch;
pub mod holds;
#[cfg(test)]
mod holds_tests;
pub mod host_faults;
pub mod identity_book;
pub mod identity_claims;
pub mod identity_measure;
pub mod input_log;
pub mod input_log_audit;
mod input_log_codec;
mod input_log_codec_ext;
#[cfg(test)]
mod input_log_codec_tests;
#[cfg(test)]
mod input_log_cost_tests;
#[cfg(test)]
mod input_log_ext_tests;
pub mod input_log_file;
#[cfg(test)]
mod input_log_group_tests;
pub mod input_log_host;
pub mod input_log_identity;
pub mod input_log_more;
#[cfg(test)]
mod input_log_more_codec_tests;
pub mod input_log_newest;
#[cfg(test)]
mod input_log_overlap_tests;
#[cfg(test)]
mod input_log_radar_tests;
pub mod input_log_reader;
pub mod input_log_recover;
#[cfg(test)]
mod input_log_recover_tests;
#[cfg(test)]
mod input_log_resume_tests;
pub mod input_log_set;
mod input_log_state;
mod input_log_state_between;
#[cfg(test)]
mod input_log_state_tests;
#[cfg(test)]
mod input_log_stream_tests;
#[cfg(test)]
mod input_log_tests;
pub mod interfacility;
pub mod interference;
pub mod liveview;
#[cfg(test)]
mod liveview_tests;
pub mod log_lock;
pub mod log_stop;
#[cfg(test)]
mod loop_files_tests;
pub mod loop_wake;
mod map;
pub mod mci_session;
#[cfg(test)]
mod mci_session_tests;
#[cfg(feature = "measure")]
pub mod measure_access;
pub mod memory_guard;
pub mod meter;
pub mod msaw_bridge;
mod msaw_provider;
pub mod nam_flight;
pub mod nam_handoff;
pub mod nam_pointout;
pub mod nas_route_stage;
pub mod operator;
mod operator_frames;
mod operator_journal;
pub mod other_copy;
pub mod performance;
pub mod plan_confirm;
#[cfg(test)]
mod plan_confirm_tests;
pub mod plan_join;
#[cfg(test)]
mod plan_join_tests;
pub mod positions;
pub mod power_status;
pub mod primary_paths;
pub mod probe_cycle;
mod probe_grid;
mod probe_open;
mod probe_segments;
#[cfg(test)]
mod procedure_set_tests;
pub mod processor_inventory;
pub mod radar_fusion;
pub mod radar_input;
pub mod radar_merge;
pub mod rate_stats;
pub mod raw_fallback;
mod redraw_window;
pub(crate) mod refusal_writer;
pub mod relief_brief;
pub mod review_view;
pub mod route;
pub mod route_conform;
#[cfg(test)]
mod route_session_tests;
pub mod runtime;
pub mod scale_drill;
pub mod scale_heap;
pub mod scale_load;
pub mod scale_memory;
pub mod scale_recovery;
pub mod scale_resident;
pub mod scale_run;
pub mod scale_state;
pub mod sector_console;
pub mod sectors;
#[cfg(test)]
mod sectors_tests;
pub mod separation_mode;
pub mod served_again;
pub mod session_change;
pub mod session_rules;
pub mod signin;
#[cfg(test)]
mod signin_tests;
pub mod spare_rebuild;
pub mod standby;
mod standby_seat;
mod start_view;
mod state_column;
pub use oa_reference_display::stage_clock;
pub mod step_io;
#[cfg(test)]
pub(crate) use oa_reference_display::strip_row;
pub(crate) mod metar_watch;
mod notam_shape;
pub(crate) mod notam_sua;
pub(crate) mod stopped_replay;
pub mod sua;
#[cfg(test)]
mod sua_tests;
pub mod surveillance;
mod switch_answers;
pub mod terrain_volumes;
pub mod track_control;
pub mod track_counts;
pub mod training;
pub mod wait_split;
pub mod wake_session;
#[cfg(test)]
mod wake_session_tests;
pub mod wam_input;
#[cfg(test)]
mod wam_input_tests;
pub mod weather;
pub mod weather_watch;

pub use oa_regional_input::{
    feed_gap, input, recordings, recordings_cli, recordings_reader, recordings_stream, session,
};
// The shared clone and hash helpers stay crate-private here.
use oa_regional_input::checkpoint;
#[cfg(test)]
mod nas_route_stage_tests;
#[cfg(test)]
mod recordings_runtime_tests;
#[cfg(test)]
mod run_log_options_tests;
#[cfg(test)]
mod test_texts;

pub use input::{
    parse_event_line, parse_event_line_counted, parse_event_line_counted_into,
    parse_event_line_into, EventKind, FlightOperation, HandoffOperation, Identity, InputError,
    NormalizedEvent, PositionAccuracy, RouteFixInput, RouteTextRef, RouteTexts, SourceKind,
    MAX_EVENT_LINE_BYTES,
};
/// Sends a served session's flights as FIXM, where its frame goes to the displays (OA-FIXM-029).
pub use runtime::fixm_out::{send as send_fixm, ENV as FIXM_OUT_ENV};
pub use runtime::{
    regional_last_cutoff_audit, regional_new_with_profile, regional_phase_candidate_totals,
    regional_profile_limits, PhaseCandidateTotals, RegionalRunProfile,
    DEFAULT_REGIONAL_RUN_PROFILE,
};
pub use session::{
    flush_receipt_group, push_event, push_event_with_text, session_cursor_new,
    session_cursor_new_continuous, session_cursor_new_with_limit,
    session_cursor_new_with_profile_limits, session_source_refused, session_total_events,
    summarize_input_batch, summarize_input_batch_with_limit, CutoffAudit, FrameEvidence,
    ReceiptBatch, SessionCursor, SessionError, MAX_EVENTS_PER_RECEIPT, MAX_RECORDED_PROFILE_EVENTS,
    MAX_SESSION_EVENTS, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
};
