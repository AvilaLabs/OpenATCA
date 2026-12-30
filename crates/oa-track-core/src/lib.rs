#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! Pure fixed-width tracker engine. Sensor parsing, truth selection, sealed inputs and
//! operational commands stay in the `oa-track` façade and tool packages.

#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("core supports native 64-bit targets and wasm32-unknown-unknown only");

extern crate alloc;

use alloc::vec::Vec;

// Checkpoint allocation belongs to the offline caller; no live update invokes this helper.
fn checkpoint_vec<T: Clone>(source: &[T], capacity: usize) -> Option<Vec<T>> {
    if source.len() > capacity {
        return None;
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(capacity).ok()?;
    copy.extend_from_slice(source);
    Some(copy)
}

pub mod alt_conform;
mod confirm;
pub mod emergency;
mod filter;
mod flood;
mod hfilter;
mod linalg;
pub mod params;
pub mod source_contract;
mod time_gate;
mod tracker;
pub mod types;
#[cfg(feature = "velocity-trace")]
pub mod velocity_trace;
mod vfilter;

pub use filter::{Filter, StoredFilter};
pub use hfilter::{HFilter, HModel};
pub use params::RATE_KNOWN_MAX_STD_FPS;
pub use tracker::state::{
    measurement_decode, measurement_encode, tracker_stats_decode, tracker_stats_encode,
};
#[cfg(any(test, feature = "test-hooks"))]
pub use tracker::tracker_latch_radar_for_test;
pub use tracker::velocity::tracker_shown_velocity;
pub use tracker::{
    check_advance_time, measurement_check, r95_m_of, tracker_advance, tracker_altitude_forecast,
    tracker_buffers, tracker_checkpoint, tracker_clear_radars_split, tracker_complete_report,
    tracker_config, tracker_counts, tracker_decode, tracker_encode, tracker_end_key, tracker_flush,
    tracker_forecast, tracker_forecast_before, tracker_has_key, tracker_held_code,
    tracker_held_ident, tracker_hold_on_ground, tracker_is_backed, tracker_is_confirmed,
    tracker_last_update_ns, tracker_live, tracker_live_iter, tracker_log, tracker_log_clear,
    tracker_log_tables_mut, tracker_moves_active, tracker_new, tracker_newest_update_ns,
    tracker_note_radar_disagreement, tracker_observed_ident, tracker_predict,
    tracker_predict_checked, tracker_predict_for_association, tracker_radar_latched, tracker_rekey,
    tracker_report_said, tracker_retire, tracker_set_adsb_silent, tracker_set_code_conflict,
    tracker_set_expected_interval, tracker_set_radars_split, tracker_set_shadow_check,
    tracker_shadow_check_counts, tracker_shadow_scan_counts, tracker_snapshot_at,
    tracker_source_pool, tracker_stats, tracker_tentative_iter, tracker_update, AltitudeForecast,
    ReportExtra, TrackSnap, Tracker, TrackerBuffers,
};
pub use types::{
    check_config, ident_conflict_emergency, ident_conflict_higher, ident_conflict_level,
    ident_conflict_rank, log_new, output_clear, output_len, output_new, output_new_with_meas,
    output_push, output_push_meas, published_velocity_mmps, to_e7, Measurement, OutRow,
    PredictError, TrackError, TrackLog, TrackOutput, TrackerConfig, TrackerStats, DEFAULT_CONFIG,
    END_DROPPED, END_FLUSHED, END_KINDS, END_NAMES, END_TENTATIVE, IDENT_CONFLICT_MAX,
    MAX_AIRCRAFT_ADDRESS, MAX_TABLE_ROWS, MAX_TICK_NS, MIN_TICK_NS, M_ALT_GEOMETRIC,
    M_CORROBORATED, M_HAS_VEL, M_LOW_QUALITY, M_PRIMARY_ONLY, M_RADAR_PLOT, NONE_I32, NO_ADDR,
    NO_IDENT, NO_IDENT_NS, O_COAST, O_CODE_CONFLICT, O_HAS_ALT, O_IDENTITY_UNCONFIRMED,
    O_LOW_QUALITY, O_MOVE_UNCONFIRMED, O_RADARS_SPLIT, O_RADAR_DISAGREES, O_REACQUIRED, O_TICK,
    O_UNCERTAIN, O_VELOCITY_UNKNOWN, RADAR_KEY_BASE, REFUSE_KINDS, REFUSE_NAMES, REF_ALTITUDE,
    REF_IDENTITY, REF_NO_ADDRESS, REF_POSITION, REF_POS_COV, REF_TIME, REF_VELOCITY, TIME_LIMIT_NS,
};
pub use vfilter::{VFilter, VModel};
