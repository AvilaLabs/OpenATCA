#![forbid(unsafe_code)]
//! oa-track: the reusable surveillance tracker of OpenATCA (`docs/M3_DESIGN.md` section 3).
//! Core (pure, B1): filters, association, fusion and the track table depend on measurements and
//! times supplied by the caller; [`adsb`] adapts `oa-adsb` reports. The track scorecard and the synthetic
//! truth live in the measurement crate `oa-track-score`.
//!
//! * [`Measurement`] is the interface every sensor plugs into: time of applicability, sensor id,
//!   position with covariance, optional velocity with covariance, optional barometric or
//!   geometric altitude with quantisation, optional address and identity.
//! * [`tracker_update`], [`tracker_advance`] and [`tracker_flush`] are the whole interface. The
//!   engine implementation lives in `oa-track-core` and owns time ordering, initiation, coasting,
//!   dropping and fixed-rate output.
//! * The core crate holds the horizontal and vertical interacting-multiple-model filters and
//!   joins them to the local frame (`oa_geo::aeqd`, moved from `oa-truth` so both share it).
//! * Every parameter is a named constant in [`params`] with what will set it from data.
//!
//! # Honest limits of this step
//!
//! Qualification and comparison claims belong to the private `oa-track-tools` harness; they are
//! not guarantees of this reusable tracking API.

// The width of `usize` is fixed by construction: no 32-bit build of the core (B10).
#[cfg(not(target_pointer_width = "64"))]
compile_error!("this crate supports 64-bit targets only");

// The in-crate tests include the integration tests' world code, which names this crate.
#[cfg(test)]
extern crate self as oa_track;

pub mod core;
pub mod shell;

pub use crate::core::output_hash::{output_hash_into, OUTPUT_HASH_TAG};
pub use crate::core::{
    assoc, coarse, code_conflict, fixed_map, fusion_params, output_hash, params, primary, radar,
    radar_split, registration, scoring, types,
};
pub use crate::shell::{adsb, applied, cat048, footprint, fusion, wam};
pub use oa_track_core::source_contract;
pub use oa_track_core::types::{
    check_config, ident_conflict_emergency, ident_conflict_higher, ident_conflict_level,
    ident_conflict_rank, log_checkpoint, log_new, output_checkpoint, output_clear, output_len,
    output_new, output_new_with_meas, output_push, published_velocity_mmps, to_e7, Measurement,
    OutRow, PredictError, TrackError, TrackLog, TrackOutput, TrackerConfig, TrackerStats,
    DEFAULT_CONFIG, END_DROPPED, END_FLUSHED, END_KINDS, END_NAMES, END_TENTATIVE,
    IDENT_CONFLICT_MAX, MAX_AIRCRAFT_ADDRESS, MAX_TABLE_ROWS, MAX_TICK_NS, MIN_TICK_NS,
    M_ALT_GEOMETRIC, M_CORROBORATED, M_HAS_VEL, M_LOW_QUALITY, M_PRIMARY_ONLY, M_RADAR_PLOT,
    NONE_I32, NO_ADDR, NO_IDENT, NO_IDENT_NS, O_COAST, O_CODE_CONFLICT, O_HAS_ALT,
    O_IDENTITY_UNCONFIRMED, O_LOW_QUALITY, O_MOVE_UNCONFIRMED, O_RADARS_SPLIT, O_RADAR_DISAGREES,
    O_REACQUIRED, O_TICK, O_UNCERTAIN, O_VELOCITY_UNKNOWN, RADAR_KEY_BASE, REFUSE_KINDS,
    REFUSE_NAMES, REF_ALTITUDE, REF_IDENTITY, REF_NO_ADDRESS, REF_POSITION, REF_POS_COV, REF_TIME,
    REF_VELOCITY, TIME_LIMIT_NS,
};
pub use oa_track_core::{
    measurement_check, r95_m_of, tracker_advance, tracker_buffers, tracker_checkpoint,
    tracker_clear_radars_split, tracker_config, tracker_counts, tracker_flush, tracker_forecast,
    tracker_hold_on_ground, tracker_is_backed, tracker_last_update_ns, tracker_live,
    tracker_live_iter, tracker_log, tracker_log_clear, tracker_log_tables_mut,
    tracker_moves_active, tracker_new, tracker_newest_update_ns, tracker_note_radar_disagreement,
    tracker_predict, tracker_predict_checked, tracker_set_code_conflict,
    tracker_set_expected_interval, tracker_set_radars_split, tracker_set_shadow_check,
    tracker_shadow_check_counts, tracker_shadow_scan_counts, tracker_shown_velocity,
    tracker_snapshot_at, tracker_stats, tracker_stats_decode, tracker_stats_encode, tracker_update,
    Filter, HFilter, HModel, TrackSnap, Tracker, TrackerBuffers, VFilter, VModel,
};
