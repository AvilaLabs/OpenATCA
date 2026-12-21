//! The tracker's plain-data types, re-exported from `oa-track-core` so that `oa_track::types` keeps
//! its path. Core (pure).

pub use crate::core::output_hash::{output_hash_into, OUTPUT_HASH_TAG};

/// The low byte of a track output `O_*` flag word: the part the canonical row, the output
/// digest and the spill files hold (their layouts predate `O_LOW_QUALITY`).
pub fn low_flag_byte(flags: u16) -> u8 {
    u8::try_from(flags & 0xff).unwrap_or(0)
}

pub use oa_track_core::types::{
    check_config, ident_conflict_emergency, ident_conflict_higher, ident_conflict_level,
    ident_conflict_rank, log_new, output_clear, output_len, output_new, output_push, to_e7,
    Measurement, OutRow, PredictError, TrackError, TrackLog, TrackOutput, TrackerConfig,
    TrackerStats, DEFAULT_CONFIG, END_DROPPED, END_FLUSHED, END_KINDS, END_NAMES, END_TENTATIVE,
    IDENT_CONFLICT_MAX, MAX_AIRCRAFT_ADDRESS, MAX_TABLE_ROWS, MAX_TICK_NS, MIN_TICK_NS,
    M_ALT_GEOMETRIC, M_CORROBORATED, M_HAS_VEL, M_LOW_QUALITY, M_PRIMARY_ONLY, M_RADAR_PLOT,
    NONE_I32, NO_ADDR, NO_IDENT, NO_IDENT_NS, O_COAST, O_HAS_ALT, O_IDENTITY_UNCONFIRMED,
    O_LOW_QUALITY, O_MOVE_UNCONFIRMED, O_RADAR_DISAGREES, O_REACQUIRED, O_TICK, O_UNCERTAIN,
    RADAR_KEY_BASE, REFUSE_KINDS, REFUSE_NAMES, REF_ALTITUDE, REF_IDENTITY, REF_NO_ADDRESS,
    REF_POSITION, REF_POS_COV, REF_TIME, REF_VELOCITY, TIME_LIMIT_NS,
};
