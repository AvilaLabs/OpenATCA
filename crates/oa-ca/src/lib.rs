#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
//! oa-ca: conflict alert, the first of the M5 safety nets (`docs/M5_DESIGN.md` section 2, the
//! five rules). Class: core (RULESET B1, B7).
//!
//! At each cycle the tracker's live tracks are given to [`ca_cycle`]. Pairs that could come
//! within the horizontal and vertical minima inside the look-ahead are found with a spatial
//! grid, predicted in a straight line ([`solve`]) and kept as one [`Alert`] per pair from the
//! first cycle in conflict to the last (with a hysteresis, as `oa-encounter` keeps encounters).
//!
//! * Nothing here has a default: the look-ahead, the minima of every volume (a list of areas
//!   with an altitude band, and a required default volume for a pair outside them all), the
//!   hysteresis and every budget come from the caller in a [`CaConfig`]. The tests use made-up
//!   values and say so; no ERAM, STARS or 7110.65 number is in this crate. The one constant,
//!   [`COAST_V_ALLOWANCE_FT`], is this crate's own widening of the vertical minimum for a poor
//!   track.
//! * A poor track widens the alert and never hides it (rule 4): the horizontal minimum grows by
//!   both 95 % radii, the vertical by [`COAST_V_ALLOWANCE_FT`] per coasting or uncertain track.
//!   A pair with an altitude unknown on either track is tested horizontally only and carries
//!   [`AF_ALT_UNKNOWN`]; a track that loses a known altitude raises an [`AltLost`] event.
//! * Work is bounded (RULESET C7, rule 5): the grid scan has a budget of band steps,
//!   searches for the first track of a run of cells and tracks visited, the exact evaluation a
//!   budget of pairs per cycle. Over budget, pairs
//!   are evaluated in order of smallest current horizontal separation (ties by address), the
//!   rest are counted, and an open alert whose pair was not evaluated is kept alive and marked,
//!   never ended by the gap.
//! * Every cycle publishes the net's state to the `oa-safety` table (rule 1): running when
//!   everything was evaluated, degraded with the count otherwise ([`net_report_of`]), and
//!   unavailable when the cycle was refused.
//!
//! Limits, stated: the grid tests a pair by a local flat approximation (east-west scale at the
//! first track's latitude) where that is a superset test for the pair's own radius and latitudes,
//! and by the chord between the two positions on the sphere (no latitude limit) where it is not
//! ([`CycleStats::pairs_chord`]); the cell search reaches every pair within the radius up to 85
//! degrees of latitude. Rows above 85 degrees are used and counted
//! ([`CycleStats::rows_high_lat`]) and the net reports degraded, as it does for a 95 % radius held
//! to the cap ([`CycleStats::r95_clamped`]). Prediction is a straight line from the cycle's
//! position and velocity; a turning aircraft is not yet predicted (build order step 6).

// RULESET B10: fixed-layout CA core also supports the audited browser target.
#[cfg(not(any(
    target_pointer_width = "64",
    all(
        target_arch = "wasm32",
        target_pointer_width = "32",
        target_os = "unknown",
        target_vendor = "unknown"
    )
)))]
compile_error!("core supports native64 and audited wasm32-unknown-unknown only");

extern crate alloc;

mod ahead;
mod area_hide;
mod bytes;
mod cycle;
pub mod grade;
mod grid;
pub mod keys;
mod preset;
pub mod probe;
mod probe_bound;
pub mod probe_minima;
mod rename;
pub mod solve;
mod standing;
mod state;
mod stretch;
mod types;
mod volume;

pub use area_hide::AREA_REHIDE_S;
pub use bytes::{
    alert_log_decode, alert_log_encode, ca_config, ca_decode, ca_encode, event_log_decode,
    event_log_encode,
};
pub use cycle::{
    ca_cycle, ca_cycle_with_inhibits, ca_finish, ca_publish_refused, net_report_of, CycleOut,
};
pub use preset::{ca_preset_apply, ca_preset_parse, CaPreset, PresetError, CA_PRESET_MAX_BYTES};
pub use rename::{ca_rename_key, CaRenamed};
pub use state::{
    alert_log_clear, alert_log_new, ca_buffers, ca_check, ca_checkpoint, ca_clamped,
    ca_judge_by_now_only, ca_last_max_track_work, ca_new, ca_note_lost_input, ca_open, ca_open_len,
    ca_set_untracked, ca_tables_mut, ca_totals, ca_untracked_begin, ca_untracked_end,
    ca_untracked_push, event_log_clear, event_log_new, AltRec, CaBuffers, CaState, CaTables, Cand,
    R95_CAP_M,
};
pub use types::{
    Alert, AlertLog, AltLost, Area, CaConfig, CaTrack, CycleStats, EventLog, Volume,
    AF_ALT_UNKNOWN, AF_COAST, AF_GROUND_CLOSED, AF_IDENTITY_UNCONFIRMED, AF_ONE_GROUND,
    AF_RADAR_ONLY, AF_RATE_UNKNOWN, AF_SAME_AIRCRAFT, AF_SUPPRESSED, AF_UNCERTAIN, AIRBORNE,
    ALT_AGE_UNKNOWN_DS, COAST_V_ALLOWANCE_FT, DEFAULT_VRATE_BOUND_FPM, FIVE_NM_M, F_COAST,
    F_IDENTITY_UNCONFIRMED, F_R95_CLAMPED, F_RADAR_ONLY, F_SEP_INELIGIBLE, F_UNBACKED, F_UNCERTAIN,
    F_UNSCANNED, GROUND_UNKNOWN, MAX_ABS_ALT_FT, MAX_ABS_VRATE_FPM, MAX_VOLUMES,
    MIN_VRATE_BOUND_FPM, NO_RANGE_END, NO_REPORT_RATE, NO_TRACKER_RANGE, ON_GROUND, THREE_NM_M,
    TRACKER_RANGE_STEP_FPM,
};
pub use volume::{
    has_reduced_minimum, in_reduced_position, in_three_nm_area, minima_differ, pair_minima,
    pair_minima_over, volume_maxima, volume_minima, widest_minima, Place, RVSM_FLOOR_FT,
    RVSM_SEPARATION_FT,
};

#[cfg(test)]
mod ahead_oracle;
#[cfg(test)]
mod ahead_work_tests;
#[cfg(test)]
mod cycle_equiv;
#[cfg(test)]
mod cycle_oracle;
#[cfg(test)]
mod cycle_overflow_tests;
#[cfg(test)]
mod probe_minima_tests;
#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod rvsm_tests;
#[cfg(test)]
mod standing_tests;
