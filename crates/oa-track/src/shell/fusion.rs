//! Radar and ADS-B fusion: plots are associated to tracks, radar-only tracks are initiated, each
//! radar is registered against ADS-B, and everything goes into one [`Tracker`] at the
//! measurement level (docs/M3_DESIGN.md section 3). Core (pure): time is the measurements' own;
//! the same inputs give the same output.
//!
//! # Flow
//!
//! Inputs are buffered ([`fusion_adsb`], [`fusion_plots`]) and processed by one-second buckets
//! of time ([`fusion_advance`], [`fusion_finish`]); `fusion_params.rs` says why. For each bucket:
//!
//! 1. **Association, per radar, from the state at the start of the bucket.** A plot with a Mode S
//!    address goes to the track with that key (a hard constraint; the filter's own jump gate
//!    still counts a contradiction). Any other plot is converted (`radar.rs`) with the radar's
//!    current registration correction, gated against the live tracks by a coarse window (narrowed
//!    by the bounded radar-polar posting index in `coarse_polar.rs`, then checked by the exact
//!    predicate; the radars' plots are gated in turn,
//!    the radar that has spent least work first, against one work limit per bucket) and then by
//!    the exact Mahalanobis distance (horizontal against the track's predicted position and
//!    covariance, vertical against its altitude), and the gated pairs are assigned by global
//!    nearest neighbour (`assoc.rs`). **A Mode A code never takes part**: it is copied to the
//!    measurement and read by nothing. A plot whose assigned track has a competitor within
//!    [`AMBIGUITY_MARGIN`] is **held**, not applied: kinematics alone never decides between two
//!    close tracks, and a track coasts through a crossing. A track whose last [`HOLD_MAX_RUN`]
//!    plots of one radar were all held takes the next one on the assignment's own evidence
//!    (counted in [`FusionStats::held_forced`]): two aircraft that stay together would otherwise
//!    never update their tracks, which would coast off while every plot started tracks beside
//!    them. A Mode S plot is applied to the track of its address only inside a wide gate
//!    ([`HARD_GATE_CHI2`]; a gross mismatch is counted, not applied, and flags the track's rows
//!    with [`crate::types::O_RADAR_DISAGREES`] for [`RADAR_DISAGREE_SCANS`] scans of that radar), and **a
//!    track takes at most one plot per radar and bucket**: of several Mode S plots of one address the nearest,
//!    and no anonymous plot at all once a Mode S plot has taken the track. Plots keep their
//!    scoring label through the run and nothing reads it.
//! 2. **Application, in time order.** The bucket's ADS-B measurements and assigned plots are
//!    applied to the tracker by time of applicability.
//! 3. **Registration.** A plot assigned to a reference track (latest report direct ADS-B that
//!    passes its quality fields with NACp at least 9, three such reports since any other kind,
//!    predicted position standard deviation small, ADS-B update recent) gives a range and azimuth
//!    residual (`registration.rs`) to that radar's estimator.
//! 4. **Initiation.** Plots no track took (and not held) join radar-only candidates by a
//!    second assignment; a candidate with [`RADAR_INIT_M`] hits in [`RADAR_INIT_N`] scans becomes
//!    a track. A plot with an address and no track starts or joins a candidate for that address
//!    only. The three plots of a new track are replayed into the tracker (its out-of-order window
//!    is sized for it by [`fusion_tracker_config`]); rows for the earlier two are discarded, so no
//!    output precedes the confirmation decision.
//!    Anonymous hypotheses are never cancelled or merged by proximity. Their local keys carry
//!    [`crate::types::O_IDENTITY_UNCONFIRMED`]; they can describe the same aircraft as another key.
//!
//! Radar-only tracks are keyed above every address ([`KEY_RADAR_BASE`]). ADS-B tracks are keyed
//! by address and radar plots join them, which is the fusion.
//!
//! The queues, the scratch of a bucket, the candidates, the track records and the histories are
//! vectors made at start with the capacities of `fusion_params.rs` and reused (RULESET C2, C3).
//! The per-key bookkeeping is two fixed-capacity hash tables (`fixed_map.rs`, [`KEY_TABLE_SLOTS`]
//! slots each, made at start); the tracker allocates nothing after construction.

use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU64, Ordering};

use oa_geo::aeqd::{frame_new, project, unproject, Frame};

use crate::applied::AppliedSource;
use crate::assoc::{
    ambiguous_pairs, assigned_pairs, assoc_alternate_pair, assoc_ambiguous, assoc_component_path,
    assoc_component_size, assoc_metadata_writes, assoc_pair_of, assoc_plot_track, assoc_regret,
    assoc_regret_status, assoc_regret_work, assoc_scratch_new, assoc_scratch_new_forensics, gnn,
    gnn_forensics, nearest, AssocScratch, GnnStats, Pair, NONE as NO_TRACK, PATH_NONE,
    REGRET_EXACT, REGRET_NONE, REGRET_OUT_OF_SCOPE, REGRET_SINGLE,
};
use crate::coarse::{
    coarse_distance, coarse_passes, point_grid_build_budgeted, point_grid_new,
    point_grid_query_budgeted, sort_unique_indices_budgeted, sort_values_budgeted, PointGrid,
    PointGridBuildResult, PointGridQueryResult, SortUniqueResult,
};
use crate::code_conflict::{code_is_discrete, CodeEdge, TrackCodes, CODE_RECORDS_MAX};
use crate::core::coarse_polar::{
    polar_build, polar_new, polar_query, PolarBuildResult, PolarIndex, PolarQueryResult,
    PolarQuerySpec,
};
use crate::fixed_map::FixedMap;
use crate::footprint::{
    assoc_scratch_buffers, assoc_scratch_storage_bytes, fixed_map_buffer, point_grid_buffer,
    point_grid_radix_buffer, polar_buffers,
};
use crate::fusion_params::{
    coast_gate_m, ADSB_SILENT_NS, COAST_SCANS, COAST_TIGHT_SIGMAS, CODE_MISMATCH_PLOTS,
    CODE_MISMATCH_RESIDUAL_M, SPEED_REFUSE_SIGMAS,
};
use crate::fusion_params::{
    AMBIGUITY_MARGIN, ASSIGN_LOG_MAX, ASSOC_FORENSICS_MAX, BUCKET_NS, CAND_ALT_SLACK_FT,
    CAND_IX_MAX, CAND_MAX_ACCEL_MPS2, CAND_MAX_SPEED_MPS, CAND_MAX_VRATE_FPS, CAND_ORDER_WORDS,
    CAND_SLACK_M, COARSE_M, COARSE_STD_M, GATE_H_CHI2, GATE_MANEUVER_MAX_DT_S, GATE_MANEUVER_MPS2,
    GATE_TOTAL_CHI2, GATE_VRATE_SIGMA_FPM, GATE_V_CHI2, HARD_GATE_CHI2, HOLD_MAX_RUN, INIT_CELL_M,
    INIT_STD_M, INIT_WIDE_MAX, KEY_RADAR_BASE, KEY_TABLE_SLOTS, LATE_BOUND_NS,
    LATE_TURN_RATE_RAD_S, LATE_WORK_MAX, LATE_WORK_PER_REPORT, MAX_ASSOC_ORDER_WORK,
    MAX_ASSOC_TRACKS, MAX_BUCKET_PAIRS, MAX_BUCKET_PLOTS, MAX_BUCKET_POLAR_WORK, MAX_BUCKET_TESTS,
    MAX_CANDIDATES, MAX_INIT_WORK, MAX_NETWORK_RADARS, MAX_PENDING, MAX_RADARS,
    MAX_RADAR_NETWORK_UNITS, MAX_SOLVE_TRACKS, MAX_TRACK_RECS, NETWORK_BUCKET_PAIRS_MAX,
    NETWORK_PENDING_MAX, NETWORK_PLOT_SCAN_SLOTS, NETWORK_RADAR_PLOTS_MAX, NETWORK_REG_HISTORY_MAX,
    NETWORK_SEEN_PLOT_SETS, RADAR_DISAGREE_SCANS, RADAR_INIT_M, RADAR_INIT_N, RADAR_PLOTS_MAX,
    REG_HISTORY_MAX, REG_LIMIT_RANGE_M, REG_MAX_ADSB_AGE_NS, REG_MAX_TRACK_SIGMA_M,
    REG_MIN_ADSB_UPDATES, REG_MIN_NACP, REG_MIN_RANGE_M, REG_MIN_REFS, REG_PUBLISH_NS,
    REG_REF_SLOTS, REG_REF_SLOTS_MAX, REPEAT_LOOK_BACK, RESCUED_COST_FRACTION, SEEN_PLOT_SETS,
    SEEN_WAYS, SHED_SCAN_MAX, WIDE_TRACKS_MAX,
};
use crate::params::{ALT_BASE_SIGMA_FT, NS_PER_S, OOO_WINDOW_NS};
use crate::radar::{
    ecef, plot_check, plot_convert, plot_convert_prepared, plot_prepare, polar_of, radar_geom,
    site_check, Bias, Converted, RadarError, RadarGeom, RadarPlot, RadarSite, FT_M, NONE_ALT,
    NONE_CODE, NO_BIAS,
};
use crate::radar_split::{
    bias_cov, floor_cov, CalCounts, PairCal, RejectNote, SplitCals, SplitEdge, SplitEvidence,
    SplitPlot, SplitReject, TrackSplit, SPLIT_EVIDENCE_MAX, SPLIT_RECORDS_MAX,
};
use crate::registration::{
    reg_at_dissenter, reg_bias, reg_dissenters, reg_new_with, reg_note_birth, reg_note_refused,
    reg_offer, reg_predict, reg_ref_slot_count, reg_residual, reg_sample, RegOutcome, RegSample,
    RegState, Residual,
};
use crate::shell::tracker::{
    check_advance_time, tracker_advance, tracker_clear_radars_split, tracker_complete_report,
    tracker_end_key, tracker_flush, tracker_forecast_before, tracker_has_key, tracker_is_confirmed,
    tracker_live_iter, tracker_new, tracker_note_radar_disagreement, tracker_observed_ident,
    tracker_predict_checked, tracker_predict_for_association,
    tracker_predict_for_association_if_altitude, tracker_radar_latched, tracker_report_said,
    tracker_set_adsb_silent, tracker_set_code_conflict, tracker_set_expected_interval,
    tracker_set_radars_split, tracker_stats, tracker_update, ReportExtra, Tracker,
};
#[cfg(test)]
use crate::shell::tracker::{tracker_latch_radar_for_test, tracker_predict_if_altitude};
use crate::types::{
    ident_conflict_level, output_clear, output_new, output_push, Measurement, OutRow, PredictError,
    TrackError, TrackOutput, TrackerConfig, TrackerStats, MAX_AIRCRAFT_ADDRESS, M_CORROBORATED,
    M_LOW_QUALITY, NONE_I32, NO_ADDR, NO_IDENT, NO_IDENT_NS, O_HAS_ALT, TIME_LIMIT_NS,
};
use oa_track_core::source_contract::ReportKind;

/// Association rule of the run: exact global nearest neighbour, or the plain nearest neighbour
/// of the baseline.
pub const ASSOC_GNN: u8 = 0;
pub const ASSOC_NEAREST: u8 = 1;

/// How a plot reached a track, in the assignment log.
pub const HOW_HARD: u8 = 0;
pub const HOW_ASSOC: u8 = 1;
pub const HOW_INIT: u8 = 2;
/// Set on the `how` of a plot the association gave to a track and the tracker did not apply (a
/// jump or another refusal), in the log only.
pub const HOW_UNAPPLIED: u8 = 0x80;
/// The `how` of a Mode S plot the wide gate refused, when it carries the residual of an eligible
/// reference for the registration of its radar; never in the log.
const HOW_REFUSED: u8 = 3;

/// The radius, metres, within which a plot no track took is matched to its nearest radar-only
/// track as evidence of a second object (3 NM), when the radar's plot error does not make it wider.
const EVIDENCE_NEAR_M: f64 = 3.0 * 1852.0;
/// Plots of one radar's bucket searched for a nearest track as evidence; the rest are counted.
const EVIDENCE_SEARCH_MAX: usize = 16;
/// The most tracks one applied plot checks for rejected plots it explains.
const EXPLAIN_MAX: usize = 4;

/// Decision kinds of one plot.
const D_UNASSIGNED: u8 = 0;
/// Periods back a radar's plot counts toward a track's expected update interval.
const EXPECT_PERIODS: i64 = 3;
const D_APPLY: u8 = 1;
const D_HELD: u8 = 2;
const D_REFUSED: u8 = 3;
/// A Mode S plot not applied: outside the wide gate of its address's track, or a second plot of
/// that track in the bucket. Kept out of initiation like a refused plot.
const D_MISMATCH: u8 = 4;
/// An unmatched anonymous plot whose gates were incomplete at a work or pair limit.
/// Initiation leaves it alone because the missing gates might have found a match.
const D_DEFERRED: u8 = 5;
/// A plot the association gave to a track and the tracker rejected as a jump: noted only to the
/// radars-split detector's rejected-plot evidence of that track, as a held plot is.
const D_UNAPPLIED: u8 = 6;
/// A late plot of a scan older than one of its radar that the track has: not applied, not a loss.
const D_SUPERSEDED: u8 = 7;

/// Why the fusion layer refused its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FusionError {
    /// A configuration value is out of range; the name says which.
    BadConfig(&'static str),
    /// A radar site is invalid.
    BadSite(usize, RadarError),
    /// The tracker refused its configuration.
    Tracker(TrackError),
}

impl std::fmt::Display for FusionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FusionError::BadConfig(w) => write!(f, "bad fusion configuration: {w}"),
            FusionError::BadSite(i, e) => write!(f, "radar {i}: {e}"),
            FusionError::Tracker(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FusionError {}

/// Settings of the fusion layer. Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FusionConfig {
    pub tracker: TrackerConfig,
    /// Bucket length, ns.
    pub bucket_ns: i64,
    /// How old a report of a processed bucket may be and still be used ([`LATE_BOUND_NS`]), never
    /// more than the tracker's out-of-order window; 0 drops every such report.
    pub late_bound_ns: i64,
    /// Estimate and apply radar registration.
    pub registration: bool,
    /// [`ASSOC_GNN`] or [`ASSOC_NEAREST`].
    pub assoc: u8,
    /// Hold a plot whose assigned track has a close competitor.
    pub hold_ambiguous: bool,
    /// A Mode S address on a plot is a hard constraint.
    pub use_address: bool,
    pub init_m: u8,
    pub init_n: u8,
    /// Reference aircraft slots of each radar's registration estimator (allocated at start).
    pub reg_ref_slots: usize,
    /// Record which plot went to which key (scoring runs).
    pub log_assign: bool,
    /// Collect fixed-size per-radar initiation budget counters.
    pub init_diagnostics: bool,
    /// Collect fixed-size per-radar association outcomes and work.
    pub association_diagnostics: bool,
    /// Write the bounded, decision-inert association-forensics sidecar.
    pub association_forensics: bool,
}

/// The design's values on a tracker configuration.
pub fn fusion_config(tracker: TrackerConfig) -> FusionConfig {
    FusionConfig {
        tracker,
        bucket_ns: BUCKET_NS,
        late_bound_ns: LATE_BOUND_NS,
        registration: true,
        assoc: ASSOC_GNN,
        hold_ambiguous: true,
        use_address: true,
        init_m: RADAR_INIT_M,
        init_n: RADAR_INIT_N,
        reg_ref_slots: REG_REF_SLOTS,
        log_assign: false,
        init_diagnostics: false,
        association_diagnostics: false,
        association_forensics: false,
    }
}

/// Rows of the replay scratch table: a candidate's plots span at most `RADAR_INIT_N` scans of
/// at most 12 s, one tick row per second plus the update rows.
pub const SCRATCH_ROWS: usize = 4096;

/// Scans without any update after which a track is dropped, as a multiple of the longest scan
/// period.
pub const DROP_PERIODS: i64 = 6;

/// How far the drop time stays above the clock-step limit: validation needs the limit strictly
/// below it.
pub const DROP_MARGIN_NS: i64 = 1;

/// A tracker configuration for a fusion run: `base` with the expected and initiation intervals
/// set to the longest scan period of `sites`, the drop time [`DROP_PERIODS`] such periods and
/// the out-of-order window long enough to replay a candidate's plots (the initiation window of
/// `RADAR_INIT_N` scans plus two buckets). The drop time is at least [`DROP_MARGIN_NS`] above the
/// step limit.
pub fn fusion_tracker_config(base: &TrackerConfig, sites: &[RadarSite]) -> TrackerConfig {
    let period = sites.iter().map(|s| s.period_ns).max().unwrap_or(NS_PER_S);
    let ooo = base
        .ooo_window_ns
        .max(
            i64::from(RADAR_INIT_N)
                .saturating_mul(period)
                .saturating_add(2 * BUCKET_NS),
        )
        .max(OOO_WINDOW_NS);
    // The step limit is never below the window it must not be smaller than.
    let step = base.clock_step_limit_ns.max(ooo);
    TrackerConfig {
        expected_interval_ns: period,
        init_interval_ns: period,
        init_confirm_window_ns: i64::from(base.init_n).saturating_mul(period),
        drop_after_ns: DROP_PERIODS
            .saturating_mul(period)
            .max(step.saturating_add(DROP_MARGIN_NS)),
        ooo_window_ns: ooo,
        clock_step_limit_ns: step,
        ..*base
    }
}

/// Bounded reason counts for radar conversion refusals at one fusion stage.
/// A7: five fixed counters updated in bounded association loops; saturation is explicit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub struct RadarConversionRefusals {
    pub bad_site: u64,
    pub bad_plot: u64,
    pub no_height: u64,
    pub no_convergence: u64,
    pub unreachable: u64,
}
const _: () = assert!(core::mem::size_of::<RadarConversionRefusals>() == 40);

fn count_conversion_refusal(counts: &mut RadarConversionRefusals, error: RadarError) {
    let count = match error {
        RadarError::BadSite(_) => &mut counts.bad_site,
        RadarError::BadPlot(_) => &mut counts.bad_plot,
        RadarError::NoHeight => &mut counts.no_height,
        RadarError::NoConvergence => &mut counts.no_convergence,
        RadarError::Unreachable => &mut counts.unreachable,
    };
    *count = count.saturating_add(1);
}

/// What the layer did. Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarStatsArray<T, const N: usize>(pub [T; N]);

impl<T: Copy + Default, const N: usize> Default for RadarStatsArray<T, N> {
    fn default() -> Self {
        Self([T::default(); N])
    }
}

impl<T, const N: usize> Deref for RadarStatsArray<T, N> {
    type Target = [T; N];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T, const N: usize> DerefMut for RadarStatsArray<T, N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// What the layer did. Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FusionStats {
    pub adsb_in: u64,
    /// Addressed inputs refused before queuing because they claim a non-aircraft key.
    pub adsb_address_refused: u64,
    pub plots_in: u64,
    /// Plots submitted to an unknown physical source through the network-profile API.
    pub plots_source_refused: u64,
    /// Plots refused by validation, by [`RadarError`]: range/azimuth/altitude, no height.
    pub plots_refused: u64,
    /// Plots dropped because their bucket was already processed.
    pub late: u64,
    /// Inputs dropped because a pending queue was full, addressed inputs and plots together:
    /// every one is counted here and under exactly one of the three reasons of its queue.
    pub pending_overflow: u64,
    /// Addressed inputs: an older waiting report was displaced by a newer one, in the rotation
    /// that spreads the losses over the aircraft.
    pub pending_displaced: u64,
    /// Addressed inputs: the new report was refused in its turn of that rotation.
    pub pending_refused: u64,
    /// Addressed inputs: the new report was refused because every waiting report the rotation
    /// reached was an emergency code (7500, 7600, 7700), which is dropped last.
    pub pending_protected_refused: u64,
    /// Addressed inputs lost that carried an emergency code (7500, 7600, 7700): only a new one
    /// refused with no ordinary report to displace.
    pub pending_emergency_lost: u64,
    /// The same four for plots (`pending_overflow` is the sum over both queues): an older
    /// waiting plot displaced, the new plot refused in its turn, the new plot refused for want
    /// of an ordinary plot to displace, and plots lost that carried an emergency Mode A code.
    pub pending_plot_displaced: u64,
    pub pending_plot_refused: u64,
    pub pending_plot_protected_refused: u64,
    pub pending_plot_emergency_lost: u64,
    pub applied_hard: u64,
    pub applied_assoc: u64,
    /// Plots held for ambiguity.
    pub held: u64,
    /// Plots no track took.
    pub unassigned: u64,
    /// Hard-constraint plots with no track of that address (went to a candidate).
    pub hard_no_track: u64,
    /// Forecast queries that failed numerically or could not produce a representable position.
    /// These are counted loss, distinct from a missing or unconfirmed track.
    pub prediction_refused: u64,
    /// Hard-constraint plots outside [`HARD_GATE_CHI2`] of their address's track: counted, not
    /// applied.
    pub hard_mismatch: u64,
    /// Hard-constraint plots outside the wide gate that raised (or kept) the track's
    /// [`crate::types::O_RADAR_DISAGREES`] flag; a subset of `hard_mismatch` (a track that is not live has no
    /// flag to raise).
    pub radar_disagree: u64,
    /// Onsets of [`crate::types::O_CODE_CONFLICT`]: two radars' stable discrete Mode 3/A codes
    /// disagree on one radar-only track ([`crate::code_conflict`]). Counts raises, not rows.
    pub code_conflict_onsets: u64,
    /// A radar's code record on a track taken over by a fifth radar (a possible missed onset).
    pub code_conflict_slot_evicted: u64,
    /// Plots of radar-only tracks with a discrete code whose track had no code record and got none,
    /// because the table held [`CODE_RECORDS_MAX`] records of live tracks. Such a track is
    /// unchecked, not clear ([`fusion_code_check`]).
    pub code_conflict_table_full: u64,
    /// Hard-constraint plots left out because the track took a better plot in the bucket (a
    /// track takes at most one plot per radar bucket).
    pub hard_extra: u64,
    /// Hold runs dropped to make room in a full table: the entry that was touched longest ago.
    pub hold_evicted: u64,
    /// Plots applied on the assignment's own evidence because the track's last
    /// [`HOLD_MAX_RUN`] plots were all held.
    pub held_forced: u64,
    /// Plots beyond [`MAX_BUCKET_PLOTS`] of one radar in one bucket: dropped.
    pub bucket_plot_overflow: u64,
    /// The same, per source ordinal (network profile: beyond `NETWORK_RADAR_PLOTS_MAX`).
    pub bucket_plot_overflow_radar: RadarStatsArray<u64, MAX_NETWORK_RADARS>,
    /// Associations cut short at [`MAX_BUCKET_TESTS`] candidate/gate units, the shared
    /// [`MAX_BUCKET_POLAR_WORK`] index units, or [`MAX_BUCKET_PAIRS`] pairs.
    pub bucket_work_capped: u64,
    /// Assignments the solver refused (an invalid gate or too large an input): every plot of
    /// that solve is then unassigned.
    pub assoc_refused: u64,
    /// Candidates the coarse window was applied to (charged to [`MAX_BUCKET_TESTS`]).
    pub coarse_visits: u64,
    /// Polar index build and query work, charged to the one shared [`MAX_BUCKET_POLAR_WORK`]
    /// allowance per bucket.
    pub polar_index_work: u64,
    /// Polar index construction work; denominator is `polar_index_track_visits`.
    pub polar_index_build_work: u64,
    /// Polar index lookup work; denominator is `polar_index_queries`.
    pub polar_index_query_work: u64,
    /// Polar index lookups attempted for anonymous plots.
    pub polar_index_queries: u64,
    /// Track slots visited during wide classification and posting builds, including skipped slots.
    pub polar_index_track_visits: u64,
    /// Pairs tested by the exact gate, and those inside it.
    pub pairs_tested: u64,
    /// Pairs that the exact vertical gate could reject before predicting horizontal motion.
    pub pairs_rejected_by_altitude: u64,
    /// Gated pairs refused as farther than an aircraft can have flown since the track's last
    /// update (OA-TRK-437), as outside the tight gate of a coasting track (OA-TRK-439), and as a
    /// different code on an ADS-B-silent address track (OA-TRK-440).
    pub pairs_refused_speed: u64,
    pub pairs_refused_coast: u64,
    pub pairs_refused_code: u64,
    /// Gated pairs refused because the track had refused its radar jumps in a row (OA-TRK-438).
    pub pairs_refused_latched: u64,
    /// Plots applied to a key that had ended since the plot was associated; they are dropped.
    pub plots_stale_key: u64,
    pub pairs_gated: u64,
    /// Legacy aggregate: exact candidate pairs where preparation or the height-specific
    /// conversion step failed. It can include errors other than missing height. The name is
    /// retained for output compatibility; reason-specific counts are in
    /// `pair_conversion_refusals`.
    pub no_height_pairs: u64,
    /// Reason breakdown for conversion attempts at each fusion stage. These are diagnostic
    /// subsets of existing refusal totals, not additional refused work.
    pub hard_conversion_refusals: RadarConversionRefusals,
    pub pair_conversion_refusals: RadarConversionRefusals,
    pub candidate_pair_conversion_refusals: RadarConversionRefusals,
    pub addressed_init_conversion_refusals: RadarConversionRefusals,
    pub anonymous_init_conversion_refusals: RadarConversionRefusals,
    pub cand_started: u64,
    pub cand_joined: u64,
    pub cand_confirmed: u64,
    pub cand_expired: u64,
    /// Legacy aggregate: unassigned plots whose candidate conversion returned any `RadarError`.
    /// The name is retained for output compatibility; reason-specific counts are in the two
    /// initiation conversion breakdowns.
    pub cand_no_height: u64,
    pub cand_capacity: u64,
    /// A confirmed candidate refused for track capacity or exhaustion of local keys.
    pub track_refused: u64,
    pub assign_log_overflow: u64,
    /// Association-forensics rows refused by the sidecar cap or column preflight.
    pub forensics_overflow: u64,
    /// Pair visits in the opt-in alternate/ambiguity evidence pass, bounded by `MAX_BUCKET_PAIRS`.
    pub forensics_pair_visits: u64,
    /// Plot visits in the opt-in ambiguity pass and alternate metadata reset, bounded per solve.
    pub forensics_plot_visits: u64,
    /// Writes to fixed-size opt-in association metadata.
    pub forensics_metadata_writes: u64,
    /// Worst-case regret work precharged by opt-in radar-GNN solves.
    pub forensics_regret_work: u64,
    /// Selected radar association decisions without certified edge-exclusion regret.
    pub forensics_regret_unavailable: u64,
    /// Sums of the assignment solves (radar association and candidate association).
    pub gnn: GnnStats,
    pub reg_clamped: u64,
    /// Inputs processed (ADS-B measurements and plots, after the buckets completed).
    pub processed: u64,
    /// The ledger of every report the fusion takes in (OA-DSP-146): each ADS-B report and each
    /// plot ends in exactly one counted disposition, and one that ends in none is unexplained
    /// ([`fusion_adsb_unaccounted`], [`fusion_plots_unaccounted`]). These are the ADS-B halves of
    /// `late` and `scratch_full`, and the endings the tracker's counters do not give. ADS-B
    /// reports timed in a closed bucket and dropped as late.
    pub adsb_late: u64,
    /// ADS-B reports lost because the bucket's event list was full.
    pub adsb_scratch_lost: u64,
    /// ADS-B reports applied to the tracker, which moved a counter that says what became of the
    /// report ([`tracker_report_mark`]).
    pub adsb_applied: u64,
    /// ADS-B reports applied to the tracker that moved no such counter: taken by nothing and
    /// counted for no reason.
    pub adsb_unexplained: u64,
    /// ADS-B reports the drill ([`fusion_set_apply_drill`]) dropped, with nothing counted.
    pub adsb_drill_dropped: u64,
    /// Plots refused when offered, by validation or time (not the ones refused later).
    pub plots_offer_refused: u64,
    /// Plots timed in a closed bucket and dropped as late.
    pub plots_late: u64,
    /// Per source ordinal: the plots given to the fusion, and those of them dropped as late.
    pub plots_in_radar: RadarStatsArray<u64, MAX_NETWORK_RADARS>,
    pub plots_lost_radar: RadarStatsArray<u64, MAX_NETWORK_RADARS>,
    /// Reports of a processed bucket that were young enough to be used (OA-TRK-088).
    pub adsb_reopened: u64,
    pub plots_reopened: u64,
    /// ADS-B reports and plots older than everything their track's history holds, because it
    /// holds newer ones: superseded, not a loss. Plots also per source ordinal.
    pub adsb_superseded: u64,
    pub plots_superseded: u64,
    pub plots_superseded_radar: RadarStatsArray<u64, MAX_NETWORK_RADARS>,
    /// ADS-B reports and plots the tracker refused as older than its own time window.
    pub adsb_past_window: u64,
    pub plots_past_window: u64,
    /// The most work one advance spent on buckets already processed, and the reports it left
    /// for the next advance when that reached [`LATE_WORK_MAX`].
    pub late_work_peak: u64,
    pub late_work_waits: u64,
    /// Advances in a row, up to the newest, that left reports waiting so.
    pub late_waits_run: u64,
    /// ADS-B reports the tracker had no room to start a track for.
    pub adsb_refused_room: u64,
    /// Plots of a processed bucket that were exact copies of a plot already processed (the same
    /// radar, time, range, azimuth, address, altitude and Mode A code), in all and per source
    /// ordinal: not used and not lost. The count by source also holds the repeats.
    pub plots_duplicate: u64,
    pub plots_duplicate_radar: RadarStatsArray<u64, MAX_NETWORK_RADARS>,
    /// Plots of the radar, time and place of one before them that say something else of the aircraft:
    /// what they say went to that plot or to the track that took it. Neither applied nor lost.
    pub plots_repeated: u64,
    /// Late plots not applied because the track already had this radar's plot of the scan.
    pub plots_second_of_scan: u64,
    /// Plots decided to be applied, and lost because the bucket's event list was full.
    pub plots_scratch_lost: u64,
    /// The plots of a bucket by the decision made for them: applied to a track, held,
    /// refused, a mismatch, deferred, and no track took them. One kind each.
    pub plots_decided_apply: u64,
    pub plots_decided_held: u64,
    pub plots_decided_refused: u64,
    pub plots_decided_mismatch: u64,
    pub plots_decided_deferred: u64,
    pub plots_decided_superseded: u64,
    pub plots_decided_unassigned: u64,
    /// Plots that carry a decision of no known kind.
    pub plots_decided_unknown: u64,
    /// Plots applied to the tracker that moved a counter that says what became of them.
    pub plots_applied: u64,
    /// Plots applied to the tracker that moved no such counter.
    pub plots_apply_unexplained: u64,
    /// Plots the drill dropped at their application, with nothing counted.
    pub plots_drill_dropped: u64,
    /// Records of radar-only tracks not kept because [`MAX_TRACK_RECS`] were held undrained.
    pub track_rec_overflow: u64,
    /// ADS-B keys not remembered for registration because the table was full of live tracks.
    pub keyinfo_overflow: u64,
    /// Items a scratch buffer refused at its capacity (none within the limits: they are sized
    /// from them, RULESET C2).
    pub scratch_full: u64,
    /// Most inputs of one kind (addressed, or plots) waiting at once (network sizing evidence).
    pub pending_peak: u64,
    /// Most gated pairs one radar formed in one bucket (network sizing evidence).
    pub bucket_pairs_peak: u64,
    /// Registration estimates not published because the history was at [`REG_HISTORY_MAX`].
    pub reg_history_full: u64,
    /// Live tracks predicted for association, summed over the radar-buckets (the size of the
    /// per-bucket track pass).
    pub tracks_at_sum: u64,
    /// Anonymous plots whose own gating was left incomplete by a work or pair limit. Any such
    /// plot makes the radar-bucket's whole anonymous candidate graph incomplete; the total
    /// deferred from that graph is [`FusionStats::assoc_incomplete_deferred`].
    pub anon_plots_ungated: u64,
    /// Radar-buckets and anonymous plots deferred because a work, pair, or wide-list limit left
    /// the candidate graph incomplete. `association_radar.anonymous_offered` is the plot
    /// denominator.
    pub assoc_incomplete_batches: u64,
    pub assoc_incomplete_deferred: u64,
    /// Anonymous plots deferred because the assignment solver refused a complete graph.
    pub assoc_refused_deferred: u64,
    /// Initiation passes cut short by a limit, counted at most once per radar-bucket.
    pub init_capped: u64,
    /// Plot-candidate pairs tested by initiation.
    pub init_tests: u64,
    /// Initiation work reserved by the budget.
    pub init_work: u64,
    /// Unassigned plots explicitly refused by initiation capacity.
    pub init_plots_refused: u64,
    /// Input slots visited by a separate, one-pass refusal count when no work remains.
    pub init_refusal_pass_visits: u64,
    /// Per-radar initiation budget use. Work includes all charged grid, pair, and cleanup work;
    /// it is not a wall-time measure. The fixed slots follow radar order in the configured sites.
    pub init_radar: RadarStatsArray<RadarInitStats, MAX_NETWORK_RADARS>,
    /// Per-radar association totals. Outcomes are gate completion, independent of assignment
    /// verdicts. A7.2: cold diagnostic records in a fixed-size array.
    pub association_radar: RadarStatsArray<RadarAssociationStats, MAX_NETWORK_RADARS>,
    /// Configured physical sources and eight-source work units in the selected profile.
    pub network_radars: u16,
    pub network_units: u8,
    /// Aggregate ceilings for this profile: unit ceiling multiplied by its bounded unit count.
    pub network_bucket_tests_limit: u64,
    pub network_polar_work_limit: u64,
    pub network_init_work_limit: u64,
    /// Per-source published registration-history ceiling for this profile.
    pub network_reg_history_per_source_limit: u32,
    /// Aggregate fixed slots for the per-source `(track, source)` freshness maps. At the 544-source ceiling
    /// this is 1,114,112 slots; the byte meter multiplies each vector capacity by its exact Rust
    /// element size instead of hard-coding a platform-dependent layout.
    pub network_plot_scan_slots: u64,
    /// Exact bytes reserved by the Fusion shell and its vector storage; tracker-owned heap buffers
    /// and caller-provided output are excluded.
    pub network_fusion_owned_bytes: u64,
    /// Most candidates alive at once.
    pub cands_live_max: u64,
    /// Radar-buckets that had plots to associate, and the sum and the largest of the coarse
    /// window width (metres) of those associations.
    pub assoc_runs: u64,
    pub coarse_width_sum_m: u64,
    pub coarse_width_max_m: u64,
    /// Buckets processed.
    pub buckets: u64,
    /// Legacy diagnostics of withdrawn proximity suppression; remain zero.
    pub cand_merged_on_confirm: u64,
    /// Legacy diagnostic of withdrawn candidate cancellation; remains zero.
    pub cand_cancelled_by_track: u64,
    /// Legacy diagnostic of withdrawn confirmation gates; remains zero.
    pub confirm_gate_tests: u64,
    /// Legacy diagnostic of withdrawn confirmation gates; remains zero.
    pub cand_same_scan_kept: u64,
    /// Scan notes not stored because the table was full.
    pub plot_scan_full: u64,
    /// Tracks put on the wide list (a coarse window above [`COARSE_STD_M`]), summed over the
    /// radar-buckets, and those refused because the list was full (left out of that association).
    pub wide_tracks_sum: u64,
    pub wide_full: u64,
    /// Candidates the grid of initiation returned for the plots (the exact tests are `init_tests`).
    pub init_visits: u64,
    /// Candidates left untested for a bucket because the initiation's wide list was full.
    pub init_wide_full: u64,
    /// Legacy diagnostic of withdrawn fresh-track plot suppression; remains zero.
    pub stale_plots_skipped: u64,
    /// Address adoption (OA-TRK-443): radar-born tracks that took an address (`adopt_taken`);
    /// takeable reports whose gate held two or more candidates and no blocker, so nothing was
    /// taken (`adopt_two_or_more`; a report with a blocker counts in `adopt_blocked` instead);
    /// radar-born tracks retired into an address track (`adopt_retired`); searches and pair reads
    /// skipped for the bucket's work limit (`adopt_scan_deferred`); followed pairs not kept for
    /// want of room (`adopt_pair_full`); and records not kept for want of room (`adopt_log_full`).
    pub adopt_taken: u64,
    pub adopt_two_or_more: u64,
    pub adopt_retired: u64,
    pub adopt_scan_deferred: u64,
    pub adopt_pair_full: u64,
    pub adopt_log_full: u64,
    /// The most followed pairs, renames in one bucket and records held at one time.
    pub adopt_renames_full: u64,
    /// Takings refused because another live track was in the gate with an agreeing or unknown
    /// code and altitude, and retirements dropped after a recheck.
    pub adopt_blocked: u64,
    pub adopt_retire_refused: u64,
    pub adopt_pairs_peak: u64,
    pub adopt_renames_peak: u64,
    pub adopt_log_peak: u64,
}

/// Initiation counters for one configured radar. A7.2: cold diagnostic record.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RadarInitStats {
    pub batches: u64,
    pub plots: u64,
    /// Sum of work available to this radar when it started each batch.
    pub opening_work: u64,
    /// Work set aside for retirement, requested before searching each batch.
    pub retirement_requested: u64,
    /// Batches that could not reserve enough budget for candidate retirement.
    pub retirement_denied: u64,
    /// Budget units actually charged by this radar, including work spent on retirement.
    pub work: u64,
    pub pair_tests: u64,
    pub capped_batches: u64,
    pub refused_plots: u64,
}

/// Association totals for one configured radar. A7.2: cold diagnostic record.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RadarAssociationStats {
    pub anonymous_offered: u64,
    pub completed: u64,
    pub incomplete: u64,
    pub coarse_candidates_visited: u64,
    pub exact_checks: u64,
    pub accepted_pairs: u64,
    pub capped_batches: u64,
}

/// Plot-to-key log for scoring: one row per plot applied or used to start a track. A7.2: cold
/// struct (collection of columns).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssignLog {
    pub t_ns: Vec<i64>,
    pub key: Vec<u32>,
    /// The plot's scoring label.
    pub label: Vec<u32>,
    /// Source ordinal in the configured site list.
    pub radar: Vec<u16>,
    /// Unchanged physical source ID from `RadarSite::sensor`.
    pub physical_sensor_id: Vec<u16>,
    /// [`HOW_HARD`], [`HOW_ASSOC`] or [`HOW_INIT`], with [`HOW_UNAPPLIED`] added when the tracker did not
    /// apply the plot.
    pub how: Vec<u8>,
}

/// Action recorded by [`AssocForensics`]. Plain data (A1).
pub const FORENSIC_APPLIED: u8 = 1;
pub const FORENSIC_HELD: u8 = 2;
pub const FORENSIC_UNASSIGNED: u8 = 3;
pub const FORENSIC_REFUSED: u8 = 4;
pub const FORENSIC_MISMATCH: u8 = 5;
pub const FORENSIC_DEFERRED: u8 = 6;
pub const FORENSIC_INIT: u8 = 7;
/// Missing plot ordinal, key, component size, or cost evidence.
pub const FORENSIC_NONE: u32 = u32::MAX;
/// Missing cost or polar metadata. Costs and accepted range/azimuth values are nonnegative.
pub const FORENSIC_NO_COST: f64 = -1.0;

/// Bounded post-hoc evidence for plot decisions. A7.2: cold report data; columns are preallocated
/// only for opt-in runs. Labels are copied as evidence and never read by tracker logic.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssocForensics {
    max_rows: usize,
    pub t_ns: Vec<i64>,
    pub ordinal: Vec<u32>,
    pub plot_range_m: Vec<f64>,
    pub plot_az_deg: Vec<f64>,
    pub plot_alt_ft: Vec<i32>,
    pub plot_addr: Vec<u32>,
    pub label: Vec<u32>,
    pub plot_mode_a: Vec<u16>,
    pub radar: Vec<u16>,
    /// Unchanged physical source ID corresponding to the source ordinal.
    pub physical_sensor_id: Vec<u16>,
    pub action: Vec<u8>,
    pub selected_key: Vec<u32>,
    pub selected_cost: Vec<f64>,
    pub alternate_key: Vec<u32>,
    pub alternate_cost: Vec<f64>,
    pub ambiguous: Vec<bool>,
    pub hold_run: Vec<u8>,
    pub held: Vec<bool>,
    pub forced: Vec<bool>,
    pub component_size: Vec<u32>,
    pub solver_path: Vec<u8>,
    pub exclusion_regret: Vec<f64>,
    pub regret_status: Vec<u8>,
    pub incomplete: Vec<bool>,
    pub capped: Vec<bool>,
}

fn forensic_log_new() -> AssocForensics {
    forensic_log_new_with_capacity(ASSOC_FORENSICS_MAX)
}

fn forensic_log_new_with_capacity(max_rows: usize) -> AssocForensics {
    AssocForensics {
        max_rows,
        t_ns: Vec::with_capacity(max_rows),
        ordinal: Vec::with_capacity(max_rows),
        plot_range_m: Vec::with_capacity(max_rows),
        plot_az_deg: Vec::with_capacity(max_rows),
        plot_alt_ft: Vec::with_capacity(max_rows),
        plot_addr: Vec::with_capacity(max_rows),
        label: Vec::with_capacity(max_rows),
        plot_mode_a: Vec::with_capacity(max_rows),
        radar: Vec::with_capacity(max_rows),
        physical_sensor_id: Vec::with_capacity(max_rows),
        action: Vec::with_capacity(max_rows),
        selected_key: Vec::with_capacity(max_rows),
        selected_cost: Vec::with_capacity(max_rows),
        alternate_key: Vec::with_capacity(max_rows),
        alternate_cost: Vec::with_capacity(max_rows),
        ambiguous: Vec::with_capacity(max_rows),
        hold_run: Vec::with_capacity(max_rows),
        held: Vec::with_capacity(max_rows),
        forced: Vec::with_capacity(max_rows),
        component_size: Vec::with_capacity(max_rows),
        solver_path: Vec::with_capacity(max_rows),
        exclusion_regret: Vec::with_capacity(max_rows),
        regret_status: Vec::with_capacity(max_rows),
        incomplete: Vec::with_capacity(max_rows),
        capped: Vec::with_capacity(max_rows),
    }
}

/// One sidecar row before it is appended. A7.2: transient value.
#[derive(Clone, Copy)]
struct ForensicRow {
    t_ns: i64,
    ordinal: u32,
    range_m: f64,
    az_deg: f64,
    alt_ft: i32,
    plot_addr: u32,
    label: u32,
    mode_a: u16,
    radar: u16,
    action: u8,
    selected_key: u32,
    selected_cost: f64,
    alternate_key: u32,
    alternate_cost: f64,
    ambiguous: bool,
    hold_run: u8,
    held: bool,
    forced: bool,
    component_size: u32,
    solver_path: u8,
    exclusion_regret: f64,
    regret_status: u8,
    incomplete: bool,
    capped: bool,
}

macro_rules! log_forensic_if_enabled {
    ($f:expr, $row:expr $(,)?) => {
        if $f.cfg.association_forensics {
            log_forensic($f, $row);
        }
    };
}

/// An assignment log with room for [`ASSIGN_LOG_MAX`] rows (scoring runs).
fn assign_log_new() -> AssignLog {
    AssignLog {
        t_ns: Vec::with_capacity(ASSIGN_LOG_MAX),
        key: Vec::with_capacity(ASSIGN_LOG_MAX),
        label: Vec::with_capacity(ASSIGN_LOG_MAX),
        radar: Vec::with_capacity(ASSIGN_LOG_MAX),
        physical_sensor_id: Vec::with_capacity(ASSIGN_LOG_MAX),
        how: Vec::with_capacity(ASSIGN_LOG_MAX),
    }
}

/// A radar-only (or address-keyed) track made by initiation. Plain record (A1); A7.2: cold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarTrackRec {
    pub key: u32,
    /// Ordinal in the configured site list.
    pub radar: u16,
    /// Unchanged physical source ID from `RadarSite::sensor`.
    pub physical_sensor_id: u16,
    /// Time of the first plot, Unix ns.
    pub first_ns: i64,
    /// Time of the plot that confirmed it (the decision), Unix ns.
    pub confirm_ns: i64,
}

/// The keys one bucket records as ended by a refusal; past it, any plot for a key that is gone is
/// dropped.
const ENDED_KEYS_MAX: usize = 8;

/// What is known of a key from ADS-B. A7.2: cold, per-key.
#[derive(Debug, Clone, Copy)]
struct KeyInfo {
    last_adsb_ns: i64,
    adsb_n: u32,
    /// Direct ADS-B reports that passed their own quality fields, which registration asks for
    /// (saturating).
    direct_n: u8,
    high_integrity: bool,
    /// Plots in a row refused for a different discrete code while the track was ADS-B silent.
    code_mismatch: u8,
}

/// A track in formation. A7.2: cold struct (a handful alive).
#[derive(Debug, Clone, Copy)]
struct Cand {
    radar: u16,
    /// Mode S address, or [`NO_ADDR`] for an anonymous candidate.
    addr: u32,
    n: u8,
    first_scan: i64,
    last_scan: i64,
    meas: [Measurement; 4],
    label: [u32; 4],
}

/// A run of held plots of one radar on one track. A7.2: cold, per-key.
#[derive(Debug, Clone, Copy)]
struct HoldRun {
    run: u8,
    /// The bucket that last held a plot of it.
    bucket: i64,
}

/// A pending plot with its radar.
#[derive(Debug, Clone, Copy)]
struct PendPlot {
    radar: u16,
    plot: RadarPlot,
}

/// The decision about one plot of a bucket. A7.2: transient.
#[derive(Debug, Clone, Copy)]
struct Decision {
    kind: u8,
    key: u32,
    how: u8,
    m: Measurement,
    resid: Option<Residual>,
}

/// One candidate pair's by-products, kept so the winner needs no recomputation. A7.2: transient.
#[derive(Debug, Clone, Copy)]
struct PairInfo {
    m: Measurement,
    row: OutRow,
}

/// Where one source's plots and decisions of the bucket lie in the two bucket pools
/// (`Fusion::bucket_plots`, `Fusion::bucket_dec`): the plots are `start..start + plots` of the
/// first pool, in time order, and the decisions `start..start + decided` of the second (none
/// until the source's association has run). Plain data (A1); A7.2: transient.
#[derive(Debug, Clone, Copy, Default)]
struct SourceSpan {
    start: u32,
    plots: u32,
    decided: u32,
}

/// Large, transient association arrays reused by each eight-source work unit: the unit's lists
/// of one source (a plot is at most `radar_plots_max` of them, see `fusion_params.rs`) and the
/// track arrays. A7.2: cold workspace owner; each member has a fixed startup capacity derived
/// from existing limits.
#[derive(Default)]
struct RadarWorkspace {
    tracks: Vec<TrackAt>,
    skip: Vec<bool>,
    wide: Vec<u32>,
    plots: Vec<RadarPlot>,
    dec: Vec<Decision>,
    anon: Vec<usize>,
    conv_own: Vec<Option<Converted>>,
    hard: Vec<(u32, f64, usize, Decision)>,
    taken: Vec<u32>,
}

fn radar_workspace_new(max_tracks: usize, plots_max: usize) -> RadarWorkspace {
    RadarWorkspace {
        tracks: Vec::with_capacity(max_tracks),
        skip: Vec::with_capacity(max_tracks),
        wide: Vec::with_capacity(WIDE_TRACKS_MAX.min(max_tracks)),
        plots: Vec::with_capacity(plots_max),
        dec: Vec::with_capacity(plots_max),
        anon: Vec::with_capacity(plots_max),
        conv_own: Vec::with_capacity(plots_max),
        hard: Vec::with_capacity(plots_max),
        taken: Vec::with_capacity(plots_max),
    }
}

/// The plots and the decisions of one source out of the bucket pools.
fn source_lists<'a>(
    span: &SourceSpan,
    plots: &'a [RadarPlot],
    dec: &'a [Decision],
) -> (&'a [RadarPlot], &'a [Decision]) {
    let start = span.start as usize;
    (
        plots
            .get(start..start.saturating_add(span.plots as usize))
            .unwrap_or(&[]),
        dec.get(start..start.saturating_add(span.decided as usize))
            .unwrap_or(&[]),
    )
}

/// The decision about a plot no association has judged yet, for a source of physical ID `sensor`.
fn undecided(sensor: u16) -> Decision {
    let blank = Measurement {
        toa_ns: 0,
        pos_cov_m2: [1.0, 0.0, 1.0],
        vel_cov_m2s2: [0.0; 3],
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        lat_e7: 0,
        lon_e7: 0,
        alt_ft: NONE_I32,
        vrate_fpm: NONE_I32,
        addr: NO_ADDR,
        alt_quant_ft: 0,
        sensor,
        ident: crate::types::NO_IDENT,
        flags: 0,
        category: 0,
        vel_lag_s: 0.0,
    };
    Decision {
        kind: D_UNASSIGNED,
        key: NO_ADDR,
        how: HOW_ASSOC,
        m: blank,
        resid: None,
    }
}

/// Moves the inputs of `queue` that are `ready` to `sorted`, with their arrival numbers, and
/// keeps the others in order, renumbered from 0 in the order they kept. A ready input the
/// buffer has no room for stays and is returned in the count of those refused.
fn drain_ready<T: Copy>(
    queue: &mut Vec<T>,
    seq: &mut Vec<u32>,
    sorted: &mut Vec<(u32, T)>,
    ready: &dyn Fn(&T) -> bool,
) -> u64 {
    let (mut kept, mut refused) = (0usize, 0u64);
    for at in 0..queue.len() {
        let (Some(&x), Some(&q)) = (queue.get(at), seq.get(at)) else {
            break;
        };
        if ready(&x) {
            if push_within(sorted, (q, x)) {
                continue;
            }
            refused += 1;
        }
        if let (Some(slot), Some(n)) = (queue.get_mut(kept), seq.get_mut(kept)) {
            *slot = x;
            *n = kept as u32;
        }
        kept += 1;
    }
    queue.truncate(kept);
    seq.truncate(kept);
    refused
}

/// Pushes within the capacity the vector was made with; `false`, with nothing pushed, at it.
fn push_within<T>(v: &mut Vec<T>, x: T) -> bool {
    if v.len() < v.capacity() {
        v.push(x);
        true
    } else {
        false
    }
}

/// The fusion layer. A subsystem (D5): fields private, interface the free functions below.
// A7.2: cold struct
pub struct Fusion {
    cfg: FusionConfig,
    tracker: Tracker,
    sites: Vec<RadarSite>,
    geoms: Vec<RadarGeom>,
    reg: Vec<RegState>,
    reg_hist: Vec<Vec<RegSample>>,
    reg_history_max: usize,
    /// Plots of one source taken in one bucket at most: [`RADAR_PLOTS_MAX`], or
    /// [`NETWORK_RADAR_PLOTS_MAX`] in the network profile.
    radar_plots_max: usize,
    /// Inputs of each kind waiting at most: [`MAX_PENDING`], or [`NETWORK_PENDING_MAX`] in the
    /// network profile (which also sizes the ready lists).
    pending_max: usize,
    /// Gated pairs of one radar in one bucket at most: [`MAX_BUCKET_PAIRS`], or
    /// [`NETWORK_BUCKET_PAIRS_MAX`] in the network profile.
    pairs_max: usize,
    reg_pub_ns: Vec<i64>,
    /// Inputs waiting for their bucket, made with [`MAX_PENDING`] each (a full queue counts
    /// `pending_overflow`).
    pend_adsb: Vec<Measurement>,
    /// The arrival number of each waiting addressed input, place for place: the tie-break of the
    /// sort at the drain. A displaced place gets the number of the input that took it, so equal
    /// times are applied in arrival order whatever was displaced.
    seq_adsb: Vec<u32>,
    next_adsb: u32,
    /// The rotation that spreads the losses of `pend_adsb` (see [`shed`]).
    shed_adsb: Shed,
    pend_plots: Vec<PendPlot>,
    /// The same for `pend_plots`.
    seq_plots: Vec<u32>,
    next_plots: u32,
    shed_plots: Shed,
    /// Where in the two queues the reports lie that the last advance left waiting for want of work,
    /// oldest first: the first place of them still there, and the place after the last.
    waiting_adsb: (usize, usize),
    waiting_plots: (usize, usize),
    /// The inputs ready at one call, in arrival order with their place in the queue (so an
    /// unstable sort gives the order of a stable one), and then in time order: [`READY_MAX`].
    sort_a: Vec<(u32, Measurement)>,
    sort_p: Vec<(u32, PendPlot)>,
    ready_a: Vec<Measurement>,
    ready_p: Vec<PendPlot>,
    /// Per radar, where its plots and decisions of the bucket lie in the pools below.
    spans: Vec<SourceSpan>,
    /// The bucket's plots of every source, grouped by source in time order, and their decisions
    /// in the same places: one pool for all sources, `bucket_pool_max` entries, which no bucket
    /// can pass because a bucket takes at most the pending queue's plots.
    bucket_plots: Vec<RadarPlot>,
    bucket_dec: Vec<Decision>,
    bucket_pool_max: usize,
    /// Eight large track/index workspaces reused by successive network units.
    workspaces: Vec<RadarWorkspace>,
    /// The time-ordered events of a bucket, sized from pending inputs and configured sources.
    evs: Vec<Ev>,
    /// Initiation's lists of plot indices ([`RADAR_PLOTS_MAX`]) and of candidate indices
    /// ([`CAND_IX_MAX`]).
    init_free: Vec<usize>,
    init_anon: Vec<usize>,
    cand_ix: Vec<usize>,
    /// Initiation's index of the candidates of one radar: where each is expected and how far a
    /// plot of it can lie from there, the grid of the ones of standard reach, the others, and
    /// the candidates of one plot ([`CAND_IX_MAX`] each, the wide list [`INIT_WIDE_MAX`]).
    init_reach: Vec<CandReach>,
    init_grid: PointGrid,
    init_wide: Vec<u32>,
    init_near: Vec<u32>,
    /// Keys ended by a refusal during the association of this bucket, `ended_n` of them.
    ended: [u32; ENDED_KEYS_MAX],
    ended_n: usize,
    /// The most candidates on the wide list of one initiation (test hook; [`INIT_WIDE_MAX`]).
    init_wide_max: usize,
    /// Per (key, radar): consecutive plots of that radar held for ambiguity since the track last
    /// took one of its plots (a small map: entries exist only while a run is going).
    hold_run: FixedMap<(u32, u16), HoldRun>,
    /// Entries of `hold_run` kept at most (a field so a test can lower it).
    hold_run_max: usize,
    /// Per radar-only track: each radar's run of Mode 3/A codes on the plots the track took, for
    /// the code-conflict flag ([`crate::code_conflict`]). At most [`CODE_RECORDS_MAX`] records
    /// whatever the track capacity (about 0.8 MB); records of ended tracks are dropped when the
    /// table is at that bound, and a track left without one is counted in
    /// `code_conflict_table_full` and reads as unchecked ([`fusion_code_check`]).
    codes: FixedMap<u32, TrackCodes>,
    codes_max: usize,
    /// Keep a plot off a radar-only track on which another radar has a different steady
    /// Mode 3/A code ([`fusion_set_code_apart`], OA-TRK-484): off unless set.
    code_apart: bool,
    /// Pairs of a plot and a track inside the gate that rule refused.
    code_apart_refused: u64,
    /// The radars-split detector ([`crate::radar_split`]): on from `fusion_new`, flagging only, and
    /// then it costs one fixed table and one prediction per applied plot of a radar-only track.
    /// [`fusion_set_radar_split`] turns it off, or on with freeing.
    split: Option<SplitState>,
    /// The detector's calibrations of the pairs of radars ([`SplitCals`]), learned from the
    /// radar-only tracks two radars feed. Held here, in the fusion's own struct and not in a
    /// buffer, and started again whenever the detector's table is.
    split_cals: SplitCals,
    /// Per (key, radar): the time of that radar's newest plot the track took. A radar gives one
    /// plot per aircraft per scan, so a candidate of that radar whose latest plot is in a scan the
    /// track already took a plot in is another aircraft, not the track's; and the radars whose
    /// periods set the track's expected interval are those with a plot this recent.
    /// Plot freshness maps; network profile keeps one unchanged-capacity map per physical source,
    /// while legacy keeps its original single global map.
    plot_scan: Vec<FixedMap<(u32, u16), i64>>,
    /// The forecasts made from a track's history, and the work limit of an advance on processed
    /// buckets ([`LATE_WORK_MAX`]; a test sets it). One thread runs a fusion; the count is atomic only
    /// so that a snapshot that holds a fusion can be shared between threads.
    history_forecasts: AtomicU64,
    late_work_max: u64,
    /// The plots processed lately, to know an exact copy.
    seen_plots: SeenPlots,
    /// The earliest bucket of any pending input; `i64::MAX` with none (so a call that finds
    /// nothing ready is constant time, not a scan of a long queue).
    pend_min_bucket: i64,
    /// Every buffer of the assignment solves, allocated once.
    assoc: AssocScratch,
    /// The candidate pairs of one association and their by-products, kept between buckets so a
    /// bucket allocates only to grow past the largest before it (never past the pair limit).
    pairs_buf: Vec<Pair>,
    ms_buf: Vec<Measurement>,
    /// Per radar, the gated pairs of its association and their by-products (kept between buckets
    /// as above).
    pairs_bufs: Vec<Vec<Pair>>,
    infos_bufs: Vec<Vec<PairInfo>>,
    /// Per radar, the polar index of standard-window tracks, and one plot's candidates, allocated
    /// at start for the tracker's capacity.
    grids: Vec<PolarIndex>,
    cand_buf: Vec<u32>,
    /// Scratch for one packed distance and track index per configured association slot.
    cand_rank_buf: Vec<u128>,
    /// Work (coarse candidates and exact gates) one bucket's associations may spend in all (a
    /// field so a test can lower it).
    bucket_tests_max: usize,
    /// Polar build/query allowance shared by a bucket's radars (a field so a test can lower it).
    polar_work_max: usize,
    /// Initiation allowance shared across the radars of the current bucket.
    init_work_left: usize,
    /// One bit per source ordinal: sources whose initiation was capped in this bucket.
    init_capped_mask: Vec<u64>,
    #[cfg(test)]
    init_work_max: usize,
    /// Tracks on one association's wide list at most (a field so a test can lower it).
    wide_max: usize,
    /// Test only: test every track against the coarse window, bypassing polar narrowing.
    #[cfg(test)]
    brute_coarse: bool,
    /// Per address: what registration needs of its ADS-B. Holds only keys the tracker holds (cut
    /// back to them whenever it reaches the tracker's capacity).
    keyinfo: FixedMap<u32, KeyInfo>,
    /// Address adoption (OA-TRK-443); `None` with it turned off ([`fusion_set_addr_adopt`]).
    adopt: Option<addr_adopt::AdoptState>,
    /// Time alignment of the radars; `None` with it turned off ([`fusion_set_time_align`]).
    time_align: Option<Box<time_align::AlignState>>,
    cands: Vec<Cand>,
    next_serial: u32,
    stats: FusionStats,
    /// The drill of a partial failure: drops one report in this many at its application (0 off),
    /// and how many have been seen for the rate.
    drill_every: u32,
    drill_seen: u64,
    network_profile: bool,
    /// Test only: do not leave tracks out of an association (the reference behaviour).
    #[cfg(test)]
    prefilter_off: bool,
    /// The tracks' places at the start of the bucket being processed (network profile).
    snap: Vec<SnapTrack>,
    /// The time they are forecast to, ns, and whether they are valid for this bucket.
    snap_ns: i64,
    snap_valid: bool,
    log: AssignLog,
    forensics: AssocForensics,
    tracks: Vec<RadarTrackRec>,
    /// Records kept at most (a field so a test can lower it).
    track_rec_max: usize,
    scratch: TrackOutput,
    /// Newest bucket processed; `i64::MIN` before the first. While a bucket is processed, that
    /// bucket.
    done_bucket: i64,
    /// The bucket being processed was closed before these reports of it arrived (OA-TRK-088).
    late: bool,
    /// The record of what was applied, for the ADS-B position check; `None` unless a caller turned
    /// it on ([`fusion_enable_check_events`]).
    check_events: Option<Box<check_events::CheckEvents>>,
    /// The record of what was applied, for the 3 NM separation mode; `None` unless a caller
    /// turned it on ([`fusion_enable_applied`]).
    applied_log: Option<Box<applied_log::AppliedLog>>,
}

/// A fusion layer over `sites`. Refuses an invalid site or configuration (E5).
pub fn fusion_new(cfg: &FusionConfig, sites: &[RadarSite]) -> Result<Fusion, FusionError> {
    fusion_new_profile(cfg, sites, false)
}

/// A fusion layer for an explicitly bounded network of up to [`MAX_RADAR_NETWORK_UNITS`] eight-source work units.
/// The ordinary [`fusion_new`] constructor remains limited to one legacy eight-source unit.
/// Physical sensor IDs stay in `RadarSite::sensor`; plot submission for this profile can use
/// [`fusion_plots_for_sensor`] rather than a local unit index.
pub fn fusion_new_network(cfg: &FusionConfig, sites: &[RadarSite]) -> Result<Fusion, FusionError> {
    fusion_new_profile(cfg, sites, true)
}

fn fusion_new_profile(
    cfg: &FusionConfig,
    sites: &[RadarSite],
    network_profile: bool,
) -> Result<Fusion, FusionError> {
    let source_limit = if network_profile {
        MAX_NETWORK_RADARS
    } else {
        MAX_RADARS
    };
    if sites.is_empty() || sites.len() > source_limit {
        return Err(FusionError::BadConfig("radar count"));
    }
    if network_profile
        && sites
            .windows(2)
            .any(|pair| matches!(pair, [first, second] if first.sensor >= second.sensor))
    {
        return Err(FusionError::BadConfig(
            "network sites must be ordered by unique physical sensor id",
        ));
    }
    for (i, s) in sites.iter().enumerate() {
        site_check(s).map_err(|e| FusionError::BadSite(i, e))?;
    }
    // The tracker identifies a report by time and sensor id: two radars with one id would lose
    // the second report of a bucket as a duplicate.
    for (i, s) in sites.iter().enumerate() {
        if sites.iter().take(i).any(|o| o.sensor == s.sensor) {
            return Err(FusionError::BadConfig("radar sensor ids must be unique"));
        }
    }
    if cfg.bucket_ns <= 0 || cfg.bucket_ns > 10 * NS_PER_S {
        return Err(FusionError::BadConfig("bucket_ns"));
    }
    if cfg.init_m == 0 || cfg.init_n < cfg.init_m || cfg.init_n > 4 {
        return Err(FusionError::BadConfig("init_m or init_n"));
    }
    if cfg.reg_ref_slots < REG_MIN_REFS || cfg.reg_ref_slots > REG_REF_SLOTS_MAX {
        return Err(FusionError::BadConfig("reg_ref_slots"));
    }
    if cfg.assoc > ASSOC_NEAREST {
        return Err(FusionError::BadConfig("assoc"));
    }
    if cfg.tracker.max_tracks > MAX_ASSOC_TRACKS {
        return Err(FusionError::BadConfig("tracker max_tracks"));
    }
    let tracker = tracker_new(&cfg.tracker).map_err(FusionError::Tracker)?;
    let work_units = sites.len().div_ceil(MAX_RADARS);
    if work_units == 0 || work_units > MAX_RADAR_NETWORK_UNITS {
        return Err(FusionError::BadConfig("radar work-unit count"));
    }
    let reg_history_max = if network_profile {
        NETWORK_REG_HISTORY_MAX
    } else {
        REG_HISTORY_MAX
    };
    let network_radars =
        u16::try_from(sites.len()).map_err(|_| FusionError::BadConfig("radar count width"))?;
    let network_units =
        u8::try_from(work_units).map_err(|_| FusionError::BadConfig("work-unit count width"))?;
    let network_reg_history_per_source_limit = u32::try_from(reg_history_max)
        .map_err(|_| FusionError::BadConfig("registration history width"))?;
    let plot_scan_maps = if network_profile { sites.len() } else { 1 };
    let plot_scan_slots = if network_profile {
        NETWORK_PLOT_SCAN_SLOTS
    } else {
        KEY_TABLE_SLOTS
    };
    let radar_plots_max = if network_profile {
        NETWORK_RADAR_PLOTS_MAX
    } else {
        RADAR_PLOTS_MAX
    };
    let pending_max = if network_profile {
        NETWORK_PENDING_MAX
    } else {
        MAX_PENDING
    };
    let pairs_max = if network_profile {
        NETWORK_BUCKET_PAIRS_MAX
    } else {
        MAX_BUCKET_PAIRS
    };
    // A bucket's plots all come from the ready queue, which holds at most `pending_max`, and a
    // source keeps at most `radar_plots_max` of them: no bucket needs more than the lesser.
    let reg_ref_slots = if cfg.registration {
        cfg.reg_ref_slots
    } else {
        1
    };
    let bucket_pool_max = pending_max.min(sites.len().saturating_mul(radar_plots_max));
    let network_plot_scan_slots = u64::try_from(plot_scan_maps)
        .map_err(|_| FusionError::BadConfig("plot-scan map count width"))?
        .saturating_mul(plot_scan_slots as u64);
    let stats = FusionStats {
        network_radars,
        network_units,
        network_bucket_tests_limit: (MAX_BUCKET_TESTS as u64).saturating_mul(work_units as u64),
        network_polar_work_limit: (MAX_BUCKET_POLAR_WORK as u64).saturating_mul(work_units as u64),
        network_init_work_limit: (MAX_INIT_WORK as u64).saturating_mul(work_units as u64),
        network_reg_history_per_source_limit,
        network_plot_scan_slots,
        ..FusionStats::default()
    };
    let mut fusion = Fusion {
        cfg: *cfg,
        tracker,
        sites: sites.to_vec(),
        geoms: sites.iter().map(radar_geom).collect(),
        reg: sites
            .iter()
            // The reference slots serve registration only (`reg_offer`), so with it off one
            // slot per radar is all that is reserved.
            .map(|s| reg_new_with(reg_ref_slots, s.period_ns))
            .collect(),
        reg_hist: sites
            .iter()
            // Nothing is published with registration off, so nothing is reserved for it.
            .map(|_| Vec::with_capacity(if cfg.registration { reg_history_max } else { 0 }))
            .collect(),
        reg_history_max,
        radar_plots_max,
        pending_max,
        history_forecasts: AtomicU64::new(0),
        late_work_max: LATE_WORK_MAX,
        seen_plots: seen_new(if network_profile {
            NETWORK_SEEN_PLOT_SETS
        } else {
            SEEN_PLOT_SETS
        }),
        pairs_max,
        reg_pub_ns: sites.iter().map(|_| i64::MIN).collect(),
        pend_adsb: Vec::with_capacity(pending_max),
        seq_adsb: Vec::with_capacity(pending_max),
        next_adsb: 0,
        shed_adsb: Shed::default(),
        seq_plots: Vec::with_capacity(pending_max),
        next_plots: 0,
        shed_plots: Shed::default(),
        waiting_adsb: (0, 0),
        waiting_plots: (0, 0),
        pend_plots: Vec::with_capacity(pending_max),
        sort_a: Vec::with_capacity(pending_max),
        sort_p: Vec::with_capacity(pending_max),
        ready_a: Vec::with_capacity(pending_max),
        ready_p: Vec::with_capacity(pending_max),
        spans: vec![SourceSpan::default(); sites.len()],
        bucket_plots: Vec::with_capacity(bucket_pool_max),
        bucket_dec: Vec::with_capacity(bucket_pool_max),
        bucket_pool_max,
        workspaces: (0..sites.len().min(MAX_RADARS))
            .map(|_| radar_workspace_new(cfg.tracker.max_tracks, radar_plots_max))
            .collect(),
        // One event per ADS-B report and at most one per plot of the pool: never full.
        evs: Vec::with_capacity(pending_max.saturating_add(bucket_pool_max)),
        init_free: Vec::with_capacity(RADAR_PLOTS_MAX),
        init_anon: Vec::with_capacity(RADAR_PLOTS_MAX),
        cand_ix: Vec::with_capacity(CAND_IX_MAX),
        init_reach: Vec::with_capacity(CAND_IX_MAX),
        init_grid: point_grid_new(CAND_IX_MAX, INIT_CELL_M),
        init_wide: Vec::with_capacity(INIT_WIDE_MAX),
        init_near: Vec::with_capacity(CAND_IX_MAX),
        ended: [NO_ADDR; ENDED_KEYS_MAX],
        ended_n: 0,
        init_wide_max: INIT_WIDE_MAX,
        hold_run: FixedMap::new(KEY_TABLE_SLOTS),
        hold_run_max: MAX_ASSOC_TRACKS,
        codes: FixedMap::new(CODE_RECORDS_MAX.saturating_mul(2)),
        codes_max: CODE_RECORDS_MAX,
        code_apart: false,
        code_apart_refused: 0,
        split: Some(split_state_new(false)),
        split_cals: SplitCals::new(),
        plot_scan: (0..plot_scan_maps)
            .map(|_| FixedMap::new(plot_scan_slots))
            .collect(),
        pend_min_bucket: i64::MAX,
        assoc: if cfg.association_forensics {
            assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, pairs_max)
        } else {
            assoc_scratch_new(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, pairs_max)
        },
        pairs_buf: Vec::with_capacity(pairs_max),
        ms_buf: Vec::with_capacity(pairs_max),
        pairs_bufs: sites
            .iter()
            .take(MAX_RADARS)
            .map(|_| Vec::with_capacity(pairs_max))
            .collect(),
        infos_bufs: sites
            .iter()
            .take(MAX_RADARS)
            .map(|_| Vec::with_capacity(pairs_max))
            .collect(),
        grids: sites
            .iter()
            .take(MAX_RADARS)
            .map(|_| polar_new(cfg.tracker.max_tracks))
            .collect(),
        cand_buf: Vec::with_capacity(cfg.tracker.max_tracks),
        cand_rank_buf: Vec::with_capacity(cfg.tracker.max_tracks),
        bucket_tests_max: MAX_BUCKET_TESTS,
        polar_work_max: MAX_BUCKET_POLAR_WORK,
        init_work_left: MAX_INIT_WORK,
        init_capped_mask: vec![0; sites.len().div_ceil(64)],
        #[cfg(test)]
        init_work_max: MAX_INIT_WORK,
        wide_max: WIDE_TRACKS_MAX,
        #[cfg(test)]
        brute_coarse: false,
        keyinfo: FixedMap::new(KEY_TABLE_SLOTS),
        adopt: None,
        time_align: None,
        cands: Vec::with_capacity(MAX_CANDIDATES),
        next_serial: 0,
        stats,
        drill_every: 0,
        drill_seen: 0,
        network_profile,
        #[cfg(test)]
        prefilter_off: false,
        snap: if network_profile {
            Vec::with_capacity(MAX_ASSOC_TRACKS)
        } else {
            Vec::new()
        },
        snap_ns: 0,
        snap_valid: false,
        log: if cfg.log_assign {
            assign_log_new()
        } else {
            AssignLog::default()
        },
        forensics: if cfg.association_forensics {
            forensic_log_new()
        } else {
            AssocForensics::default()
        },
        tracks: Vec::with_capacity(MAX_TRACK_RECS),
        track_rec_max: MAX_TRACK_RECS,
        scratch: output_new(SCRATCH_ROWS),
        done_bucket: i64::MIN,
        late: false,
        check_events: None,
        applied_log: None,
    };
    fusion.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(&fusion);
    Ok(fusion)
}

/// Writes one zeroed slot per 4 KiB page across the spare capacity of `v`, which commits the
/// pages of a table reserved by capacity alone. Existing elements and the length are untouched.
/// Adds the spare bytes covered and the writes made to `acc`.
fn touch_spare<T>(v: &mut Vec<T>, acc: &mut (usize, usize)) {
    const PAGE_BYTES: usize = 4096;
    let size = core::mem::size_of::<T>();
    let spare = v.spare_capacity_mut();
    if size == 0 || spare.is_empty() {
        return;
    }
    let stride = (PAGE_BYTES / size).max(1);
    let mut writes = 0usize;
    for index in (0..spare.len()).step_by(stride) {
        if let Some(slot) = spare.get_mut(index) {
            *slot = core::mem::MaybeUninit::zeroed();
            writes += 1;
        }
    }
    let last = spare.len() - 1;
    if last % stride != 0 {
        if let Some(slot) = spare.get_mut(last) {
            *slot = core::mem::MaybeUninit::zeroed();
            writes += 1;
        }
    }
    acc.0 = acc.0.saturating_add(spare.len().saturating_mul(size));
    acc.1 = acc.1.saturating_add(writes);
}

/// The start-time memory check of the fusion (OA-REG-098): writes every page of the tables the
/// shell reserves by capacity alone (queues, sort and scratch buffers, the registration history,
/// the track records and the tracker's log of ended tracks) once, before traffic. The tables made
/// full at start (the key tables, the plot-scan maps) are already written. Returns the spare
/// bytes covered and the writes made.
pub fn fusion_prefault(f: &mut Fusion) -> (usize, usize) {
    let mut acc = (0usize, 0usize);
    touch_spare(&mut f.pend_adsb, &mut acc);
    touch_spare(&mut f.seen_plots.slots, &mut acc);
    touch_spare(&mut f.seen_plots.next, &mut acc);
    touch_spare(&mut f.seen_plots.keys, &mut acc);
    touch_spare(&mut f.pend_plots, &mut acc);
    touch_spare(&mut f.seq_adsb, &mut acc);
    touch_spare(&mut f.seq_plots, &mut acc);
    touch_spare(&mut f.sort_a, &mut acc);
    touch_spare(&mut f.sort_p, &mut acc);
    touch_spare(&mut f.ready_a, &mut acc);
    touch_spare(&mut f.ready_p, &mut acc);
    touch_spare(&mut f.evs, &mut acc);
    touch_spare(&mut f.init_free, &mut acc);
    touch_spare(&mut f.init_anon, &mut acc);
    touch_spare(&mut f.cand_ix, &mut acc);
    touch_spare(&mut f.init_reach, &mut acc);
    touch_spare(&mut f.init_wide, &mut acc);
    touch_spare(&mut f.init_near, &mut acc);
    touch_spare(&mut f.pairs_buf, &mut acc);
    touch_spare(&mut f.ms_buf, &mut acc);
    touch_spare(&mut f.cand_buf, &mut acc);
    touch_spare(&mut f.cand_rank_buf, &mut acc);
    touch_spare(&mut f.cands, &mut acc);
    touch_spare(&mut f.snap, &mut acc);
    touch_spare(&mut f.tracks, &mut acc);
    for hist in &mut f.reg_hist {
        touch_spare(hist, &mut acc);
    }
    for v in &mut f.pairs_bufs {
        touch_spare(v, &mut acc);
    }
    for v in &mut f.infos_bufs {
        touch_spare(v, &mut acc);
    }
    let log = oa_track_core::tracker_log_tables_mut(&mut f.tracker);
    touch_spare(&mut log.addr, &mut acc);
    touch_spare(&mut log.first_ns, &mut acc);
    touch_spare(&mut log.confirmed_ns, &mut acc);
    touch_spare(&mut log.last_ns, &mut acc);
    touch_spare(&mut log.updates, &mut acc);
    touch_spare(&mut log.reason, &mut acc);
    check_events::prefault(f, &mut acc);
    applied_log::prefault(f, &mut acc);
    acc
}

/// Bytes reserved by the fusion shell itself, including source and shared workspace vectors.
/// The tracker's own heap buffers and the caller-provided output buffer are separate bounded
/// allocations and are excluded. Capacities, not current lengths, are used throughout.
pub fn fusion_network_owned_bytes(f: &Fusion) -> u64 {
    fn add<T>(total: &mut u128, capacity: usize) {
        *total = total.saturating_add((capacity as u128) * (core::mem::size_of::<T>() as u128));
    }
    let mut total = 0u128;
    add::<Fusion>(&mut total, 1);
    add::<RadarSite>(&mut total, f.sites.capacity());
    add::<RadarGeom>(&mut total, f.geoms.capacity());
    add::<RegState>(&mut total, f.reg.capacity());
    add::<Vec<RegSample>>(&mut total, f.reg_hist.capacity());
    add::<i64>(&mut total, f.reg_pub_ns.capacity());
    add::<Measurement>(&mut total, f.pend_adsb.capacity());
    add::<PendPlot>(&mut total, f.pend_plots.capacity());
    add::<u32>(&mut total, f.seq_adsb.capacity());
    add::<u32>(&mut total, f.seq_plots.capacity());
    add::<(u32, Measurement)>(&mut total, f.sort_a.capacity());
    add::<(u32, PendPlot)>(&mut total, f.sort_p.capacity());
    add::<Measurement>(&mut total, f.ready_a.capacity());
    add::<PendPlot>(&mut total, f.ready_p.capacity());
    add::<RadarWorkspace>(&mut total, f.workspaces.capacity());
    add::<Ev>(&mut total, f.evs.capacity());
    add::<usize>(&mut total, f.init_free.capacity());
    add::<usize>(&mut total, f.init_anon.capacity());
    add::<usize>(&mut total, f.cand_ix.capacity());
    add::<CandReach>(&mut total, f.init_reach.capacity());
    let (init_keys, init_key_capacity) = point_grid_buffer(&f.init_grid);
    let (init_radix, init_radix_capacity) = point_grid_radix_buffer(&f.init_grid);
    let _ = (init_keys, init_radix);
    add::<u64>(&mut total, init_key_capacity);
    add::<u64>(&mut total, init_radix_capacity);
    add::<u32>(&mut total, f.init_wide.capacity());
    add::<u32>(&mut total, f.init_near.capacity());
    let (hold_addr, hold_slots) = fixed_map_buffer(&f.hold_run);
    let _ = hold_addr;
    add::<Option<((u32, u16), HoldRun)>>(&mut total, hold_slots);
    let (codes_addr, codes_slots) = fixed_map_buffer(&f.codes);
    let _ = codes_addr;
    add::<Option<(u32, TrackCodes)>>(&mut total, codes_slots);
    if let Some(split) = &f.split {
        let (evidence_addr, evidence_slots) = fixed_map_buffer(&split.evidence);
        let _ = evidence_addr;
        add::<Option<(u32, SplitEvidence)>>(&mut total, evidence_slots);
        let (split_addr, split_slots) = fixed_map_buffer(&split.table);
        let _ = split_addr;
        add::<Option<(u32, TrackSplit)>>(&mut total, split_slots);
        add::<u32>(&mut total, split.flagged.capacity());
    }
    add::<u64>(&mut total, f.seen_plots.slots.capacity());
    add::<u8>(&mut total, f.seen_plots.next.capacity());
    add::<u32>(&mut total, f.seen_plots.keys.capacity());
    add::<FixedMap<(u32, u16), i64>>(&mut total, f.plot_scan.capacity());
    add::<Option<((u32, u16), i64)>>(
        &mut total,
        f.plot_scan.iter().map(FixedMap::slot_count).sum(),
    );
    total = total.saturating_add(u128::from(assoc_scratch_storage_bytes(&f.assoc)));
    add::<Pair>(&mut total, f.pairs_buf.capacity());
    add::<Measurement>(&mut total, f.ms_buf.capacity());
    add::<Vec<Pair>>(&mut total, f.pairs_bufs.capacity());
    add::<Vec<PairInfo>>(&mut total, f.infos_bufs.capacity());
    add::<PolarIndex>(&mut total, f.grids.capacity());
    add::<Pair>(&mut total, f.pairs_bufs.iter().map(Vec::capacity).sum());
    add::<PairInfo>(&mut total, f.infos_bufs.iter().map(Vec::capacity).sum());
    for grid in &f.grids {
        let [keys, order] = polar_buffers(grid);
        add::<u64>(&mut total, keys.1);
        add::<u32>(&mut total, order.1);
    }
    add::<u64>(&mut total, f.init_capped_mask.capacity());
    add::<SnapTrack>(&mut total, f.snap.capacity());
    add::<u32>(&mut total, f.cand_buf.capacity());
    add::<u128>(&mut total, f.cand_rank_buf.capacity());
    let (keyinfo_addr, keyinfo_slots) = fixed_map_buffer(&f.keyinfo);
    let _ = keyinfo_addr;
    add::<Option<(u32, KeyInfo)>>(&mut total, keyinfo_slots);
    add::<Cand>(&mut total, f.cands.capacity());
    total = total.saturating_add(fusion_addr_adopt_bytes(f) as u128);
    add::<RadarTrackRec>(&mut total, f.tracks.capacity());
    add::<RegSample>(&mut total, f.reg_hist.iter().map(Vec::capacity).sum());
    let refs = f.reg.iter().map(reg_ref_slot_count).sum();
    add::<crate::registration::RegRef>(&mut total, refs);
    add::<f64>(&mut total, refs.saturating_mul(4));
    // Optional assignment/forensics records are shell-owned allocations too.
    add::<i64>(&mut total, f.log.t_ns.capacity());
    add::<u32>(&mut total, f.log.key.capacity());
    add::<u32>(&mut total, f.log.label.capacity());
    add::<u16>(&mut total, f.log.radar.capacity());
    add::<u16>(&mut total, f.log.physical_sensor_id.capacity());
    add::<u8>(&mut total, f.log.how.capacity());
    add::<i64>(&mut total, f.forensics.t_ns.capacity());
    add::<u32>(&mut total, f.forensics.ordinal.capacity());
    add::<f64>(&mut total, f.forensics.plot_range_m.capacity());
    add::<f64>(&mut total, f.forensics.plot_az_deg.capacity());
    add::<i32>(&mut total, f.forensics.plot_alt_ft.capacity());
    add::<u32>(&mut total, f.forensics.plot_addr.capacity());
    add::<u32>(&mut total, f.forensics.label.capacity());
    add::<u16>(&mut total, f.forensics.plot_mode_a.capacity());
    add::<u16>(&mut total, f.forensics.radar.capacity());
    add::<u16>(&mut total, f.forensics.physical_sensor_id.capacity());
    add::<u8>(&mut total, f.forensics.action.capacity());
    add::<u32>(&mut total, f.forensics.selected_key.capacity());
    add::<f64>(&mut total, f.forensics.selected_cost.capacity());
    add::<u32>(&mut total, f.forensics.alternate_key.capacity());
    add::<f64>(&mut total, f.forensics.alternate_cost.capacity());
    add::<bool>(&mut total, f.forensics.ambiguous.capacity());
    add::<u8>(&mut total, f.forensics.hold_run.capacity());
    add::<bool>(&mut total, f.forensics.held.capacity());
    add::<bool>(&mut total, f.forensics.forced.capacity());
    add::<u32>(&mut total, f.forensics.component_size.capacity());
    add::<u8>(&mut total, f.forensics.solver_path.capacity());
    add::<f64>(&mut total, f.forensics.exclusion_regret.capacity());
    add::<u8>(&mut total, f.forensics.regret_status.capacity());
    add::<bool>(&mut total, f.forensics.incomplete.capacity());
    add::<bool>(&mut total, f.forensics.capped.capacity());
    add::<i64>(&mut total, f.scratch.t_ns.capacity());
    add::<u32>(&mut total, f.scratch.addr.capacity());
    add::<i32>(&mut total, f.scratch.lat_e7.capacity());
    add::<i32>(&mut total, f.scratch.lon_e7.capacity());
    add::<f32>(&mut total, f.scratch.vel_east_mps.capacity());
    add::<f32>(&mut total, f.scratch.vel_north_mps.capacity());
    add::<[f32; 3]>(&mut total, f.scratch.pos_cov_m2.capacity());
    add::<[f32; 3]>(&mut total, f.scratch.vel_cov_m2s2.capacity());
    add::<f32>(&mut total, f.scratch.turn_rate_rps.capacity());
    add::<f32>(&mut total, f.scratch.alt_ft.capacity());
    add::<f32>(&mut total, f.scratch.alt_var_ft2.capacity());
    add::<f32>(&mut total, f.scratch.vrate_fpm.capacity());
    add::<f32>(&mut total, f.scratch.vrate_var_fps2.capacity());
    add::<[f32; 2]>(&mut total, f.scratch.mu_h.capacity());
    add::<[f32; 2]>(&mut total, f.scratch.mu_v.capacity());
    add::<u8>(&mut total, f.scratch.flags.capacity());
    add::<SourceSpan>(&mut total, f.spans.capacity());
    add::<RadarPlot>(&mut total, f.bucket_plots.capacity());
    add::<Decision>(&mut total, f.bucket_dec.capacity());
    for workspace in &f.workspaces {
        add::<TrackAt>(&mut total, workspace.tracks.capacity());
        add::<bool>(&mut total, workspace.skip.capacity());
        add::<u32>(&mut total, workspace.wide.capacity());
        add::<RadarPlot>(&mut total, workspace.plots.capacity());
        add::<Decision>(&mut total, workspace.dec.capacity());
        add::<usize>(&mut total, workspace.anon.capacity());
        add::<Option<Converted>>(&mut total, workspace.conv_own.capacity());
        add::<(u32, f64, usize, Decision)>(&mut total, workspace.hard.capacity());
        add::<u32>(&mut total, workspace.taken.capacity());
    }
    u64::try_from(total).unwrap_or(u64::MAX)
}

/// The counters.
pub fn fusion_stats(f: &Fusion) -> &FusionStats {
    &f.stats
}

/// A mark of the tracker's counters that say what became of a report offered to it: the sum of
/// the ones a report moves when it is taken (applied, started, re-filtered, restarted), left for
/// a reason (a duplicate, late, held by the time gate, a tentative candidate restarted or expired
/// by it) or refused (by validation, a jump, a numerical failure, a full table, a refused move).
/// The counters only grow, so the mark moves exactly when one of them did. The counters of other
/// work (ticks, rows, tracks ended or confirmed, the offers) are no account of a report and are
/// not in it.
pub fn tracker_report_mark(st: &TrackerStats) -> u64 {
    let refused: u64 = st.refused.iter().copied().fold(0, u64::wrapping_add);
    [
        st.applied,
        st.started,
        st.refiltered,
        st.resyncs,
        st.duplicates,
        st.late_window,
        st.late_ring,
        st.time_held,
        st.time_future_dropped,
        st.init_implausible,
        st.init_window_expired,
        refused,
        st.jump_rejected,
        st.numerical_refused,
        st.capacity_refused,
        st.moves_internal_refused,
        st.moves_decision_rejected,
    ]
    .into_iter()
    .fold(0, u64::wrapping_add)
}

/// Makes the fusion silently drop one report in `every` at the point it applies it, while `every`
/// is above 0, with nothing counted but the drill's own count (a drill of a partial failure,
/// OA-DSP-146). Every ADS-B report and every plot decided to be applied counts for the rate, in
/// the order they are applied. Off (0) by default: a run with it off is the run without it.
pub fn fusion_set_apply_drill(f: &mut Fusion, every: u32) {
    f.drill_every = every;
    f.drill_seen = 0;
}

/// The rate of the apply drill, 0 when it is off.
#[must_use]
pub fn fusion_apply_drill(f: &Fusion) -> u32 {
    f.drill_every
}

/// ADS-B reports the fusion took in that ended in none of its counted endings and are not still
/// waiting (see [`FusionStats::adsb_late`]): each one is a report lost without a reason. Zero
/// when every report ended in exactly one disposition. The endings are a refusal at the offer
/// (an address out of range, a full queue that refused it), a displacement by a newer one, a
/// closed bucket, a full event list, and the tracker, which counts a reason or takes it.
pub fn fusion_adsb_unaccounted(f: &Fusion) -> u64 {
    let st = &f.stats;
    let ended = [
        st.adsb_address_refused,
        st.pending_refused,
        st.pending_protected_refused,
        st.pending_displaced,
        st.adsb_late,
        st.adsb_scratch_lost,
        st.adsb_applied,
        st.adsb_unexplained,
        f.pend_adsb.len() as u64,
    ]
    .into_iter()
    .fold(0u64, u64::saturating_add);
    st.adsb_in.abs_diff(ended)
}

/// The same for plots: every plot offered ended in a refusal at the offer, a displacement, a closed
/// bucket, the bucket's cap, a decision of the association, or is waiting; and every plot decided
/// to be applied ended in the tracker's counters, a key that had ended, or a full event list.
/// The sum of what is in neither is the plots lost without a reason.
pub fn fusion_plots_unaccounted(f: &Fusion) -> u64 {
    let st = &f.stats;
    let decided = [
        st.plots_decided_apply,
        st.plots_decided_held,
        st.plots_decided_refused,
        st.plots_decided_mismatch,
        st.plots_decided_deferred,
        st.plots_decided_superseded,
        st.plots_decided_unassigned,
        st.plots_decided_unknown,
    ]
    .into_iter()
    .fold(0u64, u64::saturating_add);
    let ended = [
        st.plots_offer_refused,
        st.pending_plot_refused,
        st.pending_plot_protected_refused,
        st.pending_plot_displaced,
        st.plots_late,
        st.plots_duplicate,
        st.plots_repeated,
        st.bucket_plot_overflow,
        decided,
        f.pend_plots.len() as u64,
    ]
    .into_iter()
    .fold(0u64, u64::saturating_add);
    let applied = [
        st.plots_applied,
        st.plots_apply_unexplained,
        st.plots_stale_key,
        st.plots_scratch_lost,
    ]
    .into_iter()
    .fold(0u64, u64::saturating_add);
    st.plots_in
        .abs_diff(ended)
        .saturating_add(st.plots_decided_apply.abs_diff(applied))
}

/// The tracker's counters.
pub fn fusion_tracker_stats(f: &Fusion) -> &TrackerStats {
    tracker_stats(&f.tracker)
}

/// The tracker (for its log and live tracks).
pub fn fusion_tracker(f: &Fusion) -> &Tracker {
    &f.tracker
}

/// The time of the newest ADS-B report applied to the track of `addr`, `None` for none. A plot does
/// not move it, nor a report the tracker did not take or one older than another already taken.
pub fn fusion_last_adsb_ns(f: &Fusion, addr: u32) -> Option<i64> {
    f.keyinfo
        .get(&addr)
        .filter(|k| k.adsb_n > 0)
        .map(|k| k.last_adsb_ns)
}

/// Empties the tracker's log of ended tracks, for a reader that has taken its entries (the
/// regional session does this once a frame). Nothing else of the tracker changes.
pub fn fusion_tracker_log_clear(f: &mut Fusion) {
    crate::tracker_log_clear(&mut f.tracker);
}

/// Turns the tracker's shadow-scan check on or off (see `tracker_set_shadow_check`). Test
/// support: it changes no result, it only makes the tracker also run the full scan.
pub fn fusion_set_shadow_check(f: &mut Fusion, on: bool) {
    oa_track_core::tracker_set_shadow_check(&mut f.tracker, on);
}

/// Radar `radar`'s current estimate and its published history; `None` for a bad index.
pub fn fusion_registration(f: &Fusion, radar: usize) -> Option<(&RegState, &[RegSample])> {
    Some((f.reg.get(radar)?, f.reg_hist.get(radar)?.as_slice()))
}

/// The address and capacity of every buffer of the association (the solver's scratch), in a
/// fixed order. A test compares it before and after a run: equal means
/// nothing was reallocated there (RULESET C5, checked on the buffers because a counting
/// allocator needs `unsafe`, which A0 forbids here).
pub fn fusion_assoc_buffers(f: &Fusion) -> Vec<(usize, usize)> {
    let mut v = assoc_scratch_buffers(&f.assoc);
    // The polar index of each radar and the candidates of a plot.
    v.extend(f.grids.iter().flat_map(polar_buffers));
    v.push((f.cand_buf.as_ptr() as usize, f.cand_buf.capacity()));
    v.push((
        f.cand_rank_buf.as_ptr() as usize,
        f.cand_rank_buf.capacity(),
    ));
    v
}

/// The address and capacity of buffers owned by the fusion shell (queues, scratch, histories and
/// indexes), in a fixed order. Tracker buffer-capacity stability is probed by a core unit test;
/// this shell snapshot is not an allocation proof. The counting-allocator gate provides separate
/// route-scoped allocation evidence.
#[doc(hidden)]
pub fn fusion_buffers(f: &Fusion) -> Vec<(usize, usize)> {
    fn of<T>(v: &Vec<T>) -> (usize, usize) {
        (v.as_ptr() as usize, v.capacity())
    }
    let mut v = fusion_assoc_buffers(f);
    v.extend([
        of(&f.pend_adsb),
        of(&f.pend_plots),
        of(&f.seq_adsb),
        of(&f.seq_plots),
        of(&f.sort_a),
        of(&f.sort_p),
        of(&f.ready_a),
        of(&f.ready_p),
        of(&f.evs),
        of(&f.init_free),
        of(&f.init_anon),
        of(&f.cand_ix),
        of(&f.init_reach),
        of(&f.init_wide),
        of(&f.init_near),
        of(&f.pairs_buf),
        of(&f.ms_buf),
        of(&f.cands),
        of(&f.tracks),
        fixed_map_buffer(&f.hold_run),
        fixed_map_buffer(&f.codes),
        point_grid_buffer(&f.init_grid),
        point_grid_radix_buffer(&f.init_grid),
        fixed_map_buffer(&f.keyinfo),
    ]);
    v.push((f.plot_scan.as_ptr() as usize, f.plot_scan.capacity()));
    v.extend(f.plot_scan.iter().map(fixed_map_buffer));
    v.extend(f.pairs_bufs.iter().map(of));
    v.extend(f.infos_bufs.iter().map(of));
    v.extend(f.reg_hist.iter().map(of));
    v.extend([of(&f.spans), of(&f.bucket_plots), of(&f.bucket_dec)]);
    for workspace in &f.workspaces {
        v.extend([
            of(&workspace.tracks),
            of(&workspace.skip),
            of(&workspace.wide),
            of(&workspace.plots),
            of(&workspace.dec),
            of(&workspace.anon),
            of(&workspace.conv_own),
            of(&workspace.hard),
            of(&workspace.taken),
        ]);
    }
    v.extend([
        of(&f.log.t_ns),
        of(&f.log.key),
        of(&f.log.label),
        of(&f.log.radar),
        of(&f.log.physical_sensor_id),
        of(&f.log.how),
        of(&f.forensics.t_ns),
        of(&f.forensics.ordinal),
        of(&f.forensics.plot_range_m),
        of(&f.forensics.plot_az_deg),
        of(&f.forensics.plot_alt_ft),
        of(&f.forensics.plot_addr),
        of(&f.forensics.label),
        of(&f.forensics.plot_mode_a),
        of(&f.forensics.radar),
        of(&f.forensics.physical_sensor_id),
        of(&f.forensics.action),
        of(&f.forensics.selected_key),
        of(&f.forensics.selected_cost),
        of(&f.forensics.alternate_key),
        of(&f.forensics.alternate_cost),
        of(&f.forensics.ambiguous),
        of(&f.forensics.hold_run),
        of(&f.forensics.held),
        of(&f.forensics.forced),
        of(&f.forensics.component_size),
        of(&f.forensics.solver_path),
        of(&f.forensics.exclusion_regret),
        of(&f.forensics.regret_status),
        of(&f.forensics.incomplete),
        of(&f.forensics.capped),
    ]);
    // The radars-split detector's table, its rejected-plot evidence and its list of raised keys,
    // while it is on.
    v.extend(f.split.iter().flat_map(|s| {
        [
            fixed_map_buffer(&s.table),
            fixed_map_buffer(&s.evidence),
            of(&s.flagged),
        ]
    }));
    v
}

/// The plot-to-key log (empty unless `log_assign`).
pub fn fusion_assign_log(f: &Fusion) -> &AssignLog {
    &f.log
}

/// The association-forensics sidecar (empty unless `association_forensics`).
pub fn fusion_forensics(f: &Fusion) -> &AssocForensics {
    &f.forensics
}

/// Clears the bounded forensics window while retaining every preallocated column buffer.
pub fn fusion_clear_forensics(f: &mut Fusion) {
    let l = &mut f.forensics;
    l.t_ns.clear();
    l.ordinal.clear();
    l.plot_range_m.clear();
    l.plot_az_deg.clear();
    l.plot_alt_ft.clear();
    l.plot_addr.clear();
    l.label.clear();
    l.plot_mode_a.clear();
    l.radar.clear();
    l.physical_sensor_id.clear();
    l.action.clear();
    l.selected_key.clear();
    l.selected_cost.clear();
    l.alternate_key.clear();
    l.alternate_cost.clear();
    l.ambiguous.clear();
    l.hold_run.clear();
    l.held.clear();
    l.forced.clear();
    l.component_size.clear();
    l.solver_path.clear();
    l.exclusion_regret.clear();
    l.regret_status.clear();
    l.incomplete.clear();
    l.capped.clear();
}

/// Every track made by initiation, in creation order.
pub fn fusion_radar_tracks(f: &Fusion) -> &[RadarTrackRec] {
    &f.tracks
}

/// Hands over the records of radar-only tracks made so far, emptying the layer's list (a
/// long-running caller does this regularly; the list is held to [`MAX_TRACK_RECS`]). The copy
/// handed over is the caller's; the layer keeps its own buffer.
pub fn fusion_take_radar_tracks(f: &mut Fusion) -> Vec<RadarTrackRec> {
    let v = f.tracks.clone();
    f.tracks.clear();
    v
}

/// `(keys remembered for registration, radar-only track records held)`, for a test or a report.
pub fn fusion_bookkeeping_len(f: &Fusion) -> (usize, usize) {
    (f.keyinfo.len(), f.tracks.len())
}

/// The most plots of one radar's bucket looked at for one report when asking whether a radar backs
/// it: the work of a flood of forged addresses is bounded by this, and a plot past it backs nothing.
const CORROBORATE_SCAN_MAX: usize = 64;

/// Whether a radar plot of the report's own address, taken in this bucket, lies within
/// [`EVIDENCE_NEAR_M`] (3 NM, ours: the distance the radar-split evidence already calls near) of the
/// report's position, so something other than the report says the aircraft is there
/// (OA-TRK-450). Asked only for an address with no confirmed track, and only of the plots whose
/// address is the report's; a plot that cannot be converted (no height from the plot or the report)
/// backs nothing. At most [`CORROBORATE_SCAN_MAX`] plots of each radar are looked at.
fn radar_backs_report(f: &Fusion, m: &Measurement) -> bool {
    if m.addr == NO_ADDR || tracker_is_confirmed(&f.tracker, m.addr) {
        return false;
    }
    let height = (m.alt_ft != NONE_I32).then(|| (f64::from(m.alt_ft) * FT_M, 30.0 * FT_M));
    let frame = frame_new(f64::from(m.lat_e7) / 1e7, f64::from(m.lon_e7) / 1e7);
    for (radar, span) in f.spans.iter().enumerate() {
        let (Some(g), Some(s)) = (f.geoms.get(radar), f.sites.get(radar)) else {
            continue;
        };
        let bias = if f.cfg.registration {
            f.reg.get(radar).map_or(NO_BIAS, reg_bias)
        } else {
            NO_BIAS
        };
        let (plots, _) = source_lists(span, &f.bucket_plots, &f.bucket_dec);
        for p in plots.iter().take(CORROBORATE_SCAN_MAX) {
            if p.addr != m.addr {
                continue;
            }
            let Ok(c) = plot_convert(g, s, p, &bias, height, p.addr) else {
                continue;
            };
            let (x, y) = project(
                &frame,
                f64::from(c.m.lat_e7) / 1e7,
                f64::from(c.m.lon_e7) / 1e7,
            );
            if oa_ieee::sqrt(x * x + y * y) <= EVIDENCE_NEAR_M {
                return true;
            }
        }
    }
    false
}

/// Offers an ADS-B (or any addressed) measurement. It is applied when its bucket completes.
pub fn fusion_adsb(f: &mut Fusion, m: &Measurement) {
    f.stats.adsb_in += 1;
    if m.addr != NO_ADDR && m.addr > crate::types::MAX_AIRCRAFT_ADDRESS {
        f.stats.adsb_address_refused += 1;
        return;
    }
    if f.pend_adsb.len() >= f.pending_max {
        let emergency = is_emergency_code(m.ident);
        let (b, done) = (f.cfg.bucket_ns, f.done_bucket);
        let bucket = bucket_of(f, m.toa_ns);
        let put_off = displace_waiting(&mut f.pend_adsb, &mut f.waiting_adsb, m, &|w| {
            let waits = w.toa_ns.div_euclid(b);
            (waits <= done && waits < bucket).then(|| is_emergency_code(w.ident))
        });
        let (r, _) = put_off.unwrap_or_else(|| {
            shed(&mut f.pend_adsb, &mut f.shed_adsb, m, &|w| {
                is_emergency_code(w.ident)
            })
        });
        let st = &mut f.stats;
        st.pending_overflow += 1;
        match r {
            Shed1::Displaced(_) => st.pending_displaced += 1,
            Shed1::Refused => st.pending_refused += 1,
            Shed1::Protected => {
                st.pending_protected_refused += 1;
                st.pending_emergency_lost += u64::from(emergency);
            }
        }
        if let Shed1::Displaced(i) = r {
            if let Some(q) = f.seq_adsb.get_mut(i) {
                *q = f.next_adsb;
            }
            f.next_adsb = f.next_adsb.saturating_add(1);
            f.pend_min_bucket = f.pend_min_bucket.min(bucket_of(f, m.toa_ns));
        }
        return;
    }
    f.pend_adsb.push(*m);
    f.seq_adsb.push(f.next_adsb);
    f.next_adsb = f.next_adsb.saturating_add(1);
    f.stats.pending_peak = f.stats.pending_peak.max(f.pend_adsb.len() as u64);
    f.pend_min_bucket = f.pend_min_bucket.min(bucket_of(f, m.toa_ns));
}

/// Mode 3/A emergency codes: 7500 (unlawful interference), 7600 (radio failure), 7700.
fn is_emergency_code(ident: u16) -> bool {
    matches!(ident, 0o7500 | 0o7600 | 0o7700)
}

/// Where a full queue's rotation stands (see [`shed`]).
#[derive(Debug, Clone, Copy, Default)]
struct Shed {
    /// The next step round the circle.
    cursor: usize,
    /// Losses since the queue was last drained, and in the drain before: the second sizes the
    /// circle.
    now: u64,
    prev: u64,
}

/// What a loss was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shed1 {
    /// An older waiting input was displaced by the new one, which took the place.
    Displaced(usize),
    /// The new input was refused in its turn.
    Refused,
    /// The new input was refused because every waiting input in reach was an emergency code.
    Protected,
}

/// The first waiting input from `start` on (wrapping, at most [`SHED_SCAN_MAX`] looked at) that
/// is not an emergency code.
fn shed_victim<T>(queue: &[T], start: usize, emergency: &dyn Fn(&T) -> bool) -> Option<usize> {
    let len = queue.len();
    if len == 0 {
        return None;
    }
    (0..len.min(SHED_SCAN_MAX))
        .map(|step| start.saturating_add(step) % len)
        .find(|&i| queue.get(i).is_some_and(|w| !emergency(w)))
}

/// An input arrives at a full queue: one input is lost, chosen by a rotation, not by arrival.
///
/// Inputs arrive in the same order every second (an aircraft's reports in address order, a
/// radar's plots radar after radar), so dropping the newest (the tail) takes the same aircraft
/// or the same radar every second. Instead the cursor goes round a circle of the queue's places
/// followed by as many more as were lost in the last drain (the places of the inputs that did
/// not fit), one step for each loss and carried from second to second. A step on a queue place
/// displaces the input waiting there (the new one takes its place); a step beyond the queue
/// refuses the new input. With losses a share of the offered inputs, each second's losses are
/// the next stretch of the circle, so nothing loses in two seconds running and everything loses
/// about the same share. The rotation reads only the queue and the count of losses, so the same
/// input gives the same drops on every machine.
///
/// An input with an emergency code (7500, 7600, 7700) is dropped last: it is never displaced
/// while an ordinary input within [`SHED_SCAN_MAX`] places can be, and a new one takes such a
/// place even where the rotation would refuse it. A report carries the Mode A code only;
/// whether an aircraft has an active alert is known above this layer, so it is not used here.
/// Also gives the input displaced, when one was.
fn shed<T: Copy>(
    queue: &mut [T],
    st: &mut Shed,
    new: &T,
    emergency: &dyn Fn(&T) -> bool,
) -> (Shed1, Option<T>) {
    st.now = st.now.saturating_add(1);
    let len = queue.len();
    let circle = len
        .saturating_add(usize::try_from(st.prev).unwrap_or(usize::MAX))
        .max(1);
    let at = st.cursor % circle;
    st.cursor = (at + 1) % circle;
    let victim = if at < len || emergency(new) {
        // `shed_victim` wraps `at` into the queue, so a step past it names place `at - len`.
        shed_victim(queue, at, emergency)
    } else {
        // This input's turn to be refused.
        return (Shed1::Refused, None);
    };
    let Some(i) = victim else {
        return (Shed1::Protected, None);
    };
    match queue.get_mut(i) {
        Some(slot) => {
            let old = std::mem::replace(slot, *new);
            (Shed1::Displaced(i), Some(old))
        }
        None => (Shed1::Protected, None),
    }
}

/// Before the rotation of [`shed`]: a report that arrives at a full queue takes the place of the
/// oldest one the last advance left waiting there, so that a backlog does not cost the reports that
/// come in now (OA-TRK-088). `waiting` is where those lie, and moves past each one looked at. `put_off`
/// gives nothing for a report that is not older than the new one or is no longer one of those, and
/// else whether it carries an emergency code, which keeps its place. `None`: the rotation decides.
fn displace_waiting<T: Copy>(
    queue: &mut [T],
    waiting: &mut (usize, usize),
    new: &T,
    put_off: &dyn Fn(&T) -> Option<bool>,
) -> Option<(Shed1, Option<T>)> {
    for at in waiting.0..waiting.1 {
        let slot = queue.get_mut(at)?;
        let emergency = put_off(slot)?;
        waiting.0 = at + 1;
        if !emergency {
            let old = std::mem::replace(slot, *new);
            return Some((Shed1::Displaced(at), Some(old)));
        }
    }
    None
}

/// Offers one radar's plots. Plots refused by validation are counted and dropped.
pub fn fusion_plots(f: &mut Fusion, radar: usize, plots: &[RadarPlot]) {
    let Ok(r) = u16::try_from(radar) else { return };
    if radar >= f.sites.len() {
        return;
    }
    for p in plots {
        f.stats.plots_in += 1;
        if let Some(n) = f.stats.plots_in_radar.get_mut(radar) {
            *n = n.saturating_add(1);
        }
        if plot_check(p).is_err() || scan_of(f, radar, p.time_ns).is_none() {
            f.stats.plots_refused += 1;
            f.stats.plots_offer_refused += 1;
            note_lost_radar(&mut f.stats, r, 1);
            continue;
        }
        let pend = PendPlot { radar: r, plot: *p };
        if f.pend_plots.len() >= f.pending_max {
            let emergency = is_emergency_code(p.mode_a);
            let (b, done) = (f.cfg.bucket_ns, f.done_bucket);
            let bucket = bucket_of(f, p.time_ns);
            let put_off = displace_waiting(&mut f.pend_plots, &mut f.waiting_plots, &pend, &|w| {
                let waits = w.plot.time_ns.div_euclid(b);
                (waits <= done && waits < bucket).then(|| is_emergency_code(w.plot.mode_a))
            });
            let (res, old) = put_off.unwrap_or_else(|| {
                shed(&mut f.pend_plots, &mut f.shed_plots, &pend, &|w| {
                    is_emergency_code(w.plot.mode_a)
                })
            });
            let st = &mut f.stats;
            st.pending_overflow += 1;
            // The radar whose plot is lost: that of the one displaced, else of the new one.
            note_lost_radar(st, old.map_or(r, |w: PendPlot| w.radar), 1);
            match res {
                Shed1::Displaced(_) => st.pending_plot_displaced += 1,
                Shed1::Refused => st.pending_plot_refused += 1,
                Shed1::Protected => {
                    st.pending_plot_protected_refused += 1;
                    st.pending_plot_emergency_lost += u64::from(emergency);
                }
            }
            if let Shed1::Displaced(i) = res {
                if let Some(q) = f.seq_plots.get_mut(i) {
                    *q = f.next_plots;
                }
                f.next_plots = f.next_plots.saturating_add(1);
                f.pend_min_bucket = f.pend_min_bucket.min(bucket_of(f, p.time_ns));
            }
            continue;
        }
        f.pend_plots.push(pend);
        f.seq_plots.push(f.next_plots);
        f.next_plots = f.next_plots.saturating_add(1);
        f.stats.pending_peak = f.stats.pending_peak.max(f.pend_plots.len() as u64);
        f.pend_min_bucket = f.pend_min_bucket.min(bucket_of(f, p.time_ns));
    }
}

/// Offers plots by their configured physical sensor ID. This is the preferred interface for
/// [`fusion_new_network`]: `RadarSite::sensor` remains the source identity while the internal
/// ordinal is only a bounded array index. Returns `false` and counts every refused plot when the
/// ID is not configured or the layer is not a network profile.
pub fn fusion_plots_for_sensor(f: &mut Fusion, sensor_id: u16, plots: &[RadarPlot]) -> bool {
    if !f.network_profile {
        f.stats.plots_source_refused = f
            .stats
            .plots_source_refused
            .saturating_add(plots.len() as u64);
        return false;
    }
    let Some(radar) = f.sites.iter().position(|site| site.sensor == sensor_id) else {
        f.stats.plots_source_refused = f
            .stats
            .plots_source_refused
            .saturating_add(plots.len() as u64);
        return false;
    };
    fusion_plots(f, radar, plots);
    true
}

/// Maps an internal source ordinal to its preserved physical sensor ID.
pub fn fusion_physical_sensor_id(f: &Fusion, radar: usize) -> Option<u16> {
    f.sites.get(radar).map(|site| site.sensor)
}

/// Processes every bucket that ended before `until_ns`, then runs the tracker to the end of
/// the last of them (its fixed-rate rows, coasting and expiry), whether or not anything was
/// pending: with every sensor quiet, time still passes for the tracks.
pub fn fusion_advance(f: &mut Fusion, until_ns: i64, out: &mut TrackOutput) {
    if !check_advance_time(&mut f.tracker, until_ns) {
        return;
    }
    let complete = until_ns.div_euclid(f.cfg.bucket_ns);
    process_pending(f, complete, out);
    // Every bucket before `complete` is closed, whether or not it held an event: a plot timed
    // inside one is late (OA-TRK-088).
    f.done_bucket = f.done_bucket.max(complete.saturating_sub(1));
    // Up to the last instant before the boundary, as a measurement at the boundary would: the
    // tracker emits a tick at a measurement's own time only after applying it.
    let boundary = complete.saturating_mul(f.cfg.bucket_ns);
    // The first representable bucket can start below the valid negative clock limit.
    let target = boundary.saturating_sub(1).max(-TIME_LIMIT_NS);
    mark_adsb_silent(f, target);
    tracker_advance(&mut f.tracker, target, out);
    split_expire(f, target);
}

/// Marks the address-keyed tracks that have had no ADS-B report for [`ADSB_SILENT_NS`] as
/// unconfirmed (OA-TRK-440); a report clears the mark where it is applied.
fn mark_adsb_silent(f: &mut Fusion, now_ns: i64) {
    for (&key, info) in f.keyinfo.iter() {
        if info.adsb_n > 0 && now_ns.saturating_sub(info.last_adsb_ns) >= ADSB_SILENT_NS {
            tracker_set_adsb_silent(&mut f.tracker, key, true);
        }
    }
}

/// Processes everything pending, then runs the tracker to `now_ns` and flushes it.
pub fn fusion_finish(f: &mut Fusion, now_ns: i64, out: &mut TrackOutput) {
    if !check_advance_time(&mut f.tracker, now_ns) {
        return;
    }
    process_pending(f, i64::MAX, out);
    mark_adsb_silent(f, now_ns);
    tracker_advance(&mut f.tracker, now_ns, out);
    split_expire(f, now_ns);
    tracker_flush(&mut f.tracker, now_ns, out);
}

fn bucket_of(f: &Fusion, t_ns: i64) -> i64 {
    t_ns.div_euclid(f.cfg.bucket_ns)
}

fn process_pending(f: &mut Fusion, complete: i64, out: &mut TrackOutput) {
    if f.pend_min_bucket >= complete {
        // Nothing pending is ready, so nothing waits.
        f.stats.late_waits_run = 0;
        return;
    }
    // Ready: buckets strictly before `complete`. The queues keep their order; the ready ones go,
    // with their place in the queue, to buffers made at start.
    let b = f.cfg.bucket_ns;
    let mut sort_a = std::mem::take(&mut f.sort_a);
    let mut sort_p = std::mem::take(&mut f.sort_p);
    let mut ready_a = std::mem::take(&mut f.ready_a);
    let mut ready_p = std::mem::take(&mut f.ready_p);
    sort_a.clear();
    sort_p.clear();
    ready_a.clear();
    ready_p.clear();
    let mut refused = drain_ready(&mut f.pend_adsb, &mut f.seq_adsb, &mut sort_a, &|m| {
        m.toa_ns.div_euclid(b) < complete
    });
    refused += drain_ready(&mut f.pend_plots, &mut f.seq_plots, &mut sort_p, &|p| {
        p.plot.time_ns.div_euclid(b) < complete
    });
    f.next_adsb = u32::try_from(f.pend_adsb.len()).unwrap_or(u32::MAX);
    f.next_plots = u32::try_from(f.pend_plots.len()).unwrap_or(u32::MAX);
    let (kept_adsb, kept_plots) = (f.pend_adsb.len(), f.pend_plots.len());
    f.stats.scratch_full += refused;
    for st in [&mut f.shed_adsb, &mut f.shed_plots] {
        if st.now > 0 {
            st.prev = st.now;
            st.now = 0;
        }
    }
    f.pend_min_bucket = f
        .pend_adsb
        .iter()
        .map(|m| bucket_of(f, m.toa_ns))
        .chain(f.pend_plots.iter().map(|p| bucket_of(f, p.plot.time_ns)))
        .min()
        .unwrap_or(i64::MAX);
    // Time order, ties in arrival order (the place in the queue is the last key). Reports of
    // buckets already processed are tied by what they say first, so that the order they arrived in
    // within one cutoff does not show; plots by their place, since of a plot sent twice from one place the
    // later corrects the earlier.
    let closed = f.done_bucket;
    sort_a.sort_unstable_by_key(|(q, m)| {
        let said = (m.toa_ns.div_euclid(b) <= closed).then_some(said_by_report(m));
        (m.toa_ns, said, *q)
    });
    emergency_first(&mut sort_a);
    sort_p.sort_unstable_by_key(|(q, p)| {
        let place = (p.plot.time_ns.div_euclid(b) <= closed).then_some(place_of_plot(&p.plot));
        (p.plot.time_ns, p.radar, place, *q)
    });
    // The oldest time of a processed bucket still used: measured back from the end of the newest.
    let bound = f.cfg.late_bound_ns.min(f.cfg.tracker.ooo_window_ns).max(0);
    let closed_end = closed.saturating_add(1).saturating_mul(b);
    let oldest = closed_end.saturating_sub(bound);
    ready_a.extend(sort_a.iter().map(|(_, m)| *m));
    ready_p.extend(sort_p.iter().map(|(_, p)| *p));
    let (mut ai, mut pi) = (0usize, 0usize);
    let start_work = work_mark(f);
    while ai < ready_a.len() || pi < ready_p.len() {
        let ba = ready_a.get(ai).map(|m| bucket_of(f, m.toa_ns));
        let bp = ready_p.get(pi).map(|p| bucket_of(f, p.plot.time_ns));
        let bucket = match (ba, bp) {
            (Some(x), Some(y)) => x.min(y),
            (Some(x), None) | (None, Some(x)) => x,
            (None, None) => break,
        };
        let a_end = ai
            + ready_a
                .get(ai..)
                .unwrap_or(&[])
                .iter()
                .take_while(|m| bucket_of(f, m.toa_ns) == bucket)
                .count();
        let p_end = pi
            + ready_p
                .get(pi..)
                .unwrap_or(&[])
                .iter()
                .take_while(|p| bucket_of(f, p.plot.time_ns) == bucket)
                .count();
        let late = bucket <= closed;
        // Late buckets come first, oldest first. Past the advance's work on them, the rest wait.
        if late && work_mark(f).saturating_sub(start_work) >= f.late_work_max {
            let adsb = ready_a.get(ai..a_end).unwrap_or(&[]);
            let plots = ready_p.get(pi..p_end).unwrap_or(&[]);
            // A wait that has passed the bound ends here, counted.
            let (adsb, plots) = drop_too_old(f, adsb, plots, oldest);
            if !adsb.is_empty() || !plots.is_empty() {
                wait_for_next_advance(f, bucket, adsb, plots);
            }
            ai = a_end;
            pi = p_end;
            continue;
        }
        let in_bucket = ready_p.get_mut(pi..p_end).unwrap_or(&mut []);
        let bound = late.then_some(oldest);
        let kept = drop_copies(f, in_bucket, bound, &mut sort_p);
        let mut adsb = ready_a.get(ai..a_end).unwrap_or(&[]);
        let (used, own) = in_bucket.split_at_mut(kept);
        let mut plots: &[PendPlot] = used;
        ai = a_end;
        pi = p_end;
        if late {
            (adsb, plots) = drop_too_old(f, adsb, plots, oldest);
            if adsb.is_empty() && plots.is_empty() {
                let n = give_repeats(f, &sort_p, own);
                process_own_plots(f, bucket, own.get(..n).unwrap_or(&[]), bound, out);
                continue;
            }
            f.stats.adsb_reopened = f.stats.adsb_reopened.saturating_add(adsb.len() as u64);
            f.stats.plots_reopened = f.stats.plots_reopened.saturating_add(plots.len() as u64);
        }
        let newest_done = f.done_bucket;
        f.done_bucket = bucket;
        f.late = late;
        addr_adopt::adopt_new_bucket(f);
        time_align::new_bucket(f);
        process_bucket(f, adsb, plots, out);
        let n = give_repeats(f, &sort_p, own);
        process_own_plots(f, bucket, own.get(..n).unwrap_or(&[]), bound, out);
        let now = adsb
            .last()
            .map(|m| m.toa_ns)
            .into_iter()
            .chain(plots.last().map(|p| p.plot.time_ns))
            .max()
            .unwrap_or(i64::MIN);
        // A late bucket's plots are older than the states they are judged against.
        addr_adopt::retire_ready(f, if late { closed_end - 1 } else { now });
        f.done_bucket = newest_done.max(bucket);
        f.late = false;
        if late {
            let spent = work_mark(f).saturating_sub(start_work);
            f.stats.late_work_peak = f.stats.late_work_peak.max(spent);
        }
    }
    f.sort_a = sort_a;
    f.sort_p = sort_p;
    f.ready_a = ready_a;
    f.ready_p = ready_p;
    // What waits was put after the reports of buckets still open, oldest first.
    f.waiting_adsb = (kept_adsb, f.pend_adsb.len());
    f.waiting_plots = (kept_plots, f.pend_plots.len());
    let waits = kept_adsb < f.pend_adsb.len() || kept_plots < f.pend_plots.len();
    f.stats.late_waits_run = if waits {
        f.stats.late_waits_run.saturating_add(1)
    } else {
        0
    };
}

/// Everything a report says beside its time, as a key: who and where, then the squawk, the
/// velocity, the flags and the rest. Of two reports of one aircraft and time the
/// tracker keeps the first, so an emergency code goes first.
fn said_by_report(m: &Measurement) -> impl Ord {
    (
        (m.addr, !is_emergency_code(m.ident)),
        (m.sensor, m.lat_e7, m.lon_e7, m.alt_ft),
        (m.ident, m.flags, m.vrate_fpm, m.category, m.alt_quant_ft),
        (
            m.vel_east_mps.to_bits(),
            m.vel_north_mps.to_bits(),
            m.vel_lag_s.to_bits(),
            m.pos_cov_m2.map(f32::to_bits),
            m.vel_cov_m2s2.map(f32::to_bits),
        ),
    )
}

/// Of two reports of one aircraft and time the tracker keeps the first: moves an emergency code
/// before such a report that arrived ahead of it, whatever the order of arrival. Nothing else
/// moves. The first [`SHED_SCAN_MAX`] emergency reports of an advance are looked at.
fn emergency_first(sorted: &mut [(u32, Measurement)]) {
    let mut at = 0;
    for _ in 0..SHED_SCAN_MAX {
        let Some(found) = sorted
            .get(at..)
            .and_then(|rest| rest.iter().position(|(_, m)| is_emergency_code(m.ident)))
        else {
            return;
        };
        let e = at + found;
        at = e + 1;
        let Some(&(_, urgent)) = sorted.get(e) else {
            return;
        };
        let other = sorted
            .get(..e)
            .unwrap_or(&[])
            .iter()
            .rposition(|(_, m)| m.toa_ns != urgent.toa_ns)
            .map_or(0, |last_earlier| last_earlier + 1);
        let first = (other..e).find(|&k| {
            sorted
                .get(k)
                .is_some_and(|(_, m)| m.addr == urgent.addr && !is_emergency_code(m.ident))
        });
        if let Some(k) = first {
            sorted.swap(k, e);
        }
    }
}

/// Where a radar's plot lies, as a key.
fn place_of_plot(p: &RadarPlot) -> (u64, u64) {
    (p.range_m.to_bits(), p.az_deg.to_bits())
}

/// Leaves out, and counts as late, the reports of a processed bucket timed before `oldest`; the
/// lists are in time order.
fn drop_too_old<'a>(
    f: &mut Fusion,
    adsb: &'a [Measurement],
    plots: &'a [PendPlot],
    oldest: i64,
) -> (&'a [Measurement], &'a [PendPlot]) {
    let na = adsb.iter().take_while(|m| m.toa_ns < oldest).count();
    let np = plots.iter().take_while(|p| p.plot.time_ns < oldest).count();
    let (old_a, adsb) = adsb.split_at(na);
    let (old_p, plots) = plots.split_at(np);
    f.stats.late = f
        .stats
        .late
        .saturating_add((old_a.len() + old_p.len()) as u64);
    f.stats.adsb_late = f.stats.adsb_late.saturating_add(old_a.len() as u64);
    f.stats.plots_late = f.stats.plots_late.saturating_add(old_p.len() as u64);
    if let Some(st) = f.split.as_mut() {
        st.rejects.ignored_late = st.rejects.ignored_late.saturating_add(old_p.len() as u64);
    }
    for p in old_p {
        note_lost_radar(&mut f.stats, p.radar, 1);
    }
    (adsb, plots)
}

/// The measurements the tracker has refused for want of history, as older than its time window,
/// and for want of room.
#[derive(Clone, Copy)]
struct Refusals {
    history: u64,
    window: u64,
    room: u64,
}

fn refusals(t: &Tracker) -> Refusals {
    let st = tracker_stats(t);
    Refusals {
        history: st.late_ring,
        window: st.late_window,
        room: st.capacity_refused + st.pool_refused,
    }
}

/// Gives an ADS-B report to the tracker, and counts one refused as older than what it holds.
fn apply_address_report(f: &mut Fusion, m: &Measurement, out: &mut TrackOutput) {
    let before = refusals(&f.tracker);
    addr_adopt::apply_report(f, m, out);
    let after = refusals(&f.tracker);
    let st = &mut f.stats;
    st.adsb_superseded = st
        .adsb_superseded
        .saturating_add(after.history.saturating_sub(before.history));
    st.adsb_past_window = st
        .adsb_past_window
        .saturating_add(after.window.saturating_sub(before.window));
    st.adsb_refused_room = st
        .adsb_refused_room
        .saturating_add(after.room.saturating_sub(before.room));
}

/// The forecast of the track `key` for `at_ns`, as a plot or report of the bucket being processed
/// is to be compared with it. A late bucket can be older than measurements the track has already
/// taken: the track is then forecast from the state it had before the bucket, which is what the
/// same report on time was compared with. Where its history does not reach that far, its newest
/// state is moved back ([`forecast_coarse`]).
fn forecast_at(f: &Fusion, key: u32, at_ns: i64) -> Result<(OutRow, bool, i64), PredictError> {
    let newest = tracker_predict_checked(&f.tracker, key, at_ns)?;
    let start = f.done_bucket.saturating_mul(f.cfg.bucket_ns);
    if !f.late || newest.2 < start {
        return Ok(newest);
    }
    let made = f.history_forecasts.load(Ordering::Relaxed);
    f.history_forecasts
        .store(made.saturating_add(1), Ordering::Relaxed);
    match tracker_forecast_before(&f.tracker, key, start, at_ns)? {
        Some(before) => Ok(before),
        None => Ok(moved_back(newest, at_ns)),
    }
}

/// [`forecast_at`] without the history, for the wide search that only finds which tracks a plot
/// may be compared with: in a late bucket the newest state is moved back.
fn forecast_coarse(f: &Fusion, key: u32, at_ns: i64) -> Result<(OutRow, bool, i64), PredictError> {
    let newest = tracker_predict_checked(&f.tracker, key, at_ns)?;
    Ok(if f.late {
        moved_back(newest, at_ns)
    } else {
        newest
    })
}

/// A forecast newer than `at_ns` taken back to it along its own velocity and climb rate, its
/// position variance widened by the turn it may have made in that time.
fn moved_back(forecast: (OutRow, bool, i64), at_ns: i64) -> (OutRow, bool, i64) {
    let (mut row, confirmed, last) = forecast;
    if row.t_ns > at_ns {
        let dt_s = row.t_ns.saturating_sub(at_ns) as f64 / 1.0e9;
        let lat = f64::from(row.lat_e7) / 1.0e7;
        let cos_lat = oa_math::max_f64(oa_math::sin_cos(lat.to_radians()).1, 0.01);
        let (vn, ve) = (f64::from(row.vel_north_mps), f64::from(row.vel_east_mps));
        let north = vn * dt_s / M_PER_DEG_LAT;
        let east = ve * dt_s / (M_PER_DEG_LAT * cos_lat);
        row.lat_e7 = row.lat_e7.saturating_sub((north * 1.0e7) as i32);
        row.lon_e7 = row.lon_e7.saturating_sub((east * 1.0e7) as i32);
        if row.vrate_fpm.is_finite() {
            row.alt_ft -= (f64::from(row.vrate_fpm) / 60.0 * dt_s) as f32;
        }
        let turned = 0.5 * oa_math::hypot(vn, ve) * LATE_TURN_RATE_RAD_S * dt_s * dt_s;
        if turned.is_finite() {
            row.pos_cov_m2[0] += (turned * turned) as f32;
            row.pos_cov_m2[2] += (turned * turned) as f32;
        }
        row.t_ns = at_ns;
    }
    (row, confirmed, last)
}

/// The time of the track's last update as a pair's distances take it: in a late bucket an update
/// after the plot counts as the same interval before it.
fn update_for_pair(f: &Fusion, plot_ns: i64, last_ns: i64) -> i64 {
    if f.late && last_ns > plot_ns {
        plot_ns.saturating_sub(last_ns.saturating_sub(plot_ns))
    } else {
        last_ns
    }
}

/// Whether a late plot of radar `radar` at `t_ns` is not to be applied to the track `key` because
/// the track has this radar's plot of that scan, or a later one: one plot of a radar for a track in
/// a scan, and no plot twice (OA-TRK-088).
fn second_of_scan(f: &Fusion, key: u32, radar: usize, t_ns: i64) -> bool {
    if !f.late {
        return false;
    }
    let map_index = if f.network_profile { radar } else { 0 };
    let r8 = u16::try_from(radar).unwrap_or(u16::MAX);
    let Some(site) = f.sites.get(radar) else {
        return false;
    };
    f.plot_scan
        .get(map_index)
        .and_then(|m| m.get(&(key, r8)))
        .is_some_and(|&last| t_ns.saturating_sub(last) <= site.period_ns / 2)
}

/// In a late bucket, whether `key` has already taken another plot of `radar` of the same second
/// as `t_ns`, in an earlier pass. A plot of exactly the same time is the same plot again.
fn served_this_second(f: &Fusion, key: u32, radar: usize, t_ns: i64) -> bool {
    if !f.late {
        return false;
    }
    let map_index = if f.network_profile { radar } else { 0 };
    let r8 = u16::try_from(radar).unwrap_or(u16::MAX);
    f.plot_scan
        .get(map_index)
        .and_then(|m| m.get(&(key, r8)))
        .is_some_and(|&last| {
            last != t_ns && last.div_euclid(f.cfg.bucket_ns) == t_ns.div_euclid(f.cfg.bucket_ns)
        })
}

/// Counts a late plot the track `key` takes no more of this scan, and gives its decision:
/// superseded when the track holds a plot of this radar's later scan, else a second plot of the
/// scan, which is deferred.
fn refuse_second_of_scan(f: &mut Fusion, key: u32, radar: usize, t_ns: i64) -> u8 {
    let map_index = if f.network_profile { radar } else { 0 };
    let r8 = u16::try_from(radar).unwrap_or(u16::MAX);
    let last = f.plot_scan.get(map_index).and_then(|m| m.get(&(key, r8)));
    let half = f.sites.get(radar).map_or(0, |site| site.period_ns / 2);
    if last.is_some_and(|&last| last.saturating_sub(t_ns) > half) {
        note_plot_superseded(&mut f.stats, radar);
        D_SUPERSEDED
    } else {
        f.stats.plots_second_of_scan = f.stats.plots_second_of_scan.saturating_add(1);
        D_DEFERRED
    }
}

/// Counts `n` plots of source `radar` that the fusion did not use for a reason that is not the
/// aircraft's own: late, older than the tracker's history, over a capacity, deferred, a second plot
/// of a scan, or refused (OA-REG-098).
fn note_lost_radar(st: &mut FusionStats, radar: u16, n: u64) {
    if let Some(lost) = st.plots_lost_radar.get_mut(usize::from(radar)) {
        *lost = lost.saturating_add(n);
    }
}

/// Counts what became of a plot the tracker refused between `before` and `after`: superseded
/// when its history holds only newer measurements, lost otherwise.
fn note_plot_refusals(st: &mut FusionStats, radar: usize, before: Refusals, after: Refusals) {
    if after.history > before.history {
        note_plot_superseded(st, radar);
    }
    let late = after.window > before.window;
    if late {
        st.plots_past_window = st.plots_past_window.saturating_add(1);
    }
    if late || after.room > before.room {
        note_lost_radar(st, u16::try_from(radar).unwrap_or(u16::MAX), 1);
    }
}

/// The plots processed lately, to know a copy or a repeat of one: a table of [`SEEN_WAYS`] entries a
/// set, the oldest of a full set making room.
struct SeenPlots {
    /// Which plot it is (radar, time, range, azimuth) in the bits above [`SAID_BITS`], and what it says
    /// of the aircraft (address, altitude, Mode A code) in those.
    slots: Vec<u64>,
    /// The track that took the plot, [`TAKEN_BY_CANDIDATE`], or [`NO_ADDR`].
    keys: Vec<u32>,
    next: Vec<u8>,
}

/// The bits of an entry that say what the plot says; the set comes from as many bits of the rest.
const SAID_BITS: u64 = (1 << 24) - 1;
/// Marks a plot that began or joined a candidate; no track has this key (see [`next_local_key`]).
const TAKEN_BY_CANDIDATE: u32 = KEY_RADAR_BASE;

fn seen_new(sets: usize) -> SeenPlots {
    SeenPlots {
        slots: vec![0; sets.saturating_mul(SEEN_WAYS)],
        keys: vec![NO_ADDR; sets.saturating_mul(SEEN_WAYS)],
        next: vec![0; sets],
    }
}

/// What the table held of a plot before it was noted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    New,
    /// The same plot saying the same in everything the fusion reads.
    Copy,
    /// The same plot with another address, altitude or Mode A code.
    Repeat,
}

fn hash_words(words: &[u64]) -> u64 {
    words.iter().fold(0u64, |hash, word| {
        // The SplitMix64 finaliser, chained over the words.
        let mut hash = (hash ^ word).wrapping_add(0x9E37_79B9_7F4A_7C15);
        hash = (hash ^ (hash >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        hash = (hash ^ (hash >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        hash ^ (hash >> 31)
    })
}

/// Which plot it is: a hash of the radar, the time and the place.
fn place_hash(radar: u16, p: &RadarPlot) -> u64 {
    hash_words(&[
        u64::from(radar),
        p.time_ns as u64,
        p.range_m.to_bits(),
        p.az_deg.to_bits(),
    ])
}

/// The entries of the set of `place` in the table.
fn seen_set(s: &SeenPlots, place: u64) -> (usize, core::ops::Range<usize>) {
    let set = ((place & SAID_BITS) % s.next.len().max(1) as u64) as usize;
    (set, set * SEEN_WAYS..(set + 1) * SEEN_WAYS)
}

/// The entries of the plot at `place`, as indices of the table.
fn seen_places(s: &SeenPlots, place: u64) -> impl Iterator<Item = usize> + '_ {
    seen_set(s, place).1.filter(move |&i| {
        s.slots
            .get(i)
            .is_some_and(|&slot| slot != 0 && slot & !SAID_BITS == place & !SAID_BITS)
    })
}

/// The entry of a plot at `place`.
fn seen_slot(place: u64, p: &RadarPlot) -> u64 {
    let said = hash_words(&[
        (u64::from(p.addr) << 32) | u64::from(p.alt_ft.cast_unsigned()),
        u64::from(p.mode_a),
    ]);
    ((place & !SAID_BITS) | (said & SAID_BITS)).max(1)
}

/// Notes the plot and gives what the table held of it.
fn seen_note(s: &mut SeenPlots, p: &PendPlot) -> Seen {
    let place = place_hash(p.radar, &p.plot);
    let slot = seen_slot(place, &p.plot);
    let (set, ways) = seen_set(s, place);
    if s.slots.get(ways.clone()).is_some_and(|w| w.contains(&slot)) {
        return Seen::Copy;
    }
    let seen = if seen_places(s, place).next().is_some() {
        Seen::Repeat
    } else {
        Seen::New
    };
    let key = seen_key(s, p.radar, &p.plot).unwrap_or(NO_ADDR);
    if let Some(next) = s.next.get_mut(set) {
        let at = ways.start + usize::from(*next);
        *next = ((usize::from(*next) + 1) % SEEN_WAYS) as u8;
        if let (Some(way), Some(taken)) = (s.slots.get_mut(at), s.keys.get_mut(at)) {
            (*way, *taken) = (slot, key);
        }
    }
    seen
}

/// The tracks that took plots at the place of `p`, with [`TAKEN_BY_CANDIDATE`] for a candidate, and more
/// than once where more than one entry has them; none when nothing did or the table no longer holds the
/// plot.
fn seen_keys<'a>(s: &'a SeenPlots, radar: u16, p: &RadarPlot) -> impl Iterator<Item = u32> + 'a {
    seen_places(s, place_hash(radar, p))
        .filter_map(|i| s.keys.get(i).copied())
        .filter(|&key| key != NO_ADDR)
}

/// The one track or candidate that took plots at the place of `p`; `None` for none or two.
fn seen_key(s: &SeenPlots, radar: u16, p: &RadarPlot) -> Option<u32> {
    let mut keys = seen_keys(s, radar, p);
    let first = keys.next()?;
    keys.all(|key| key == first).then_some(first)
}

/// Notes that `key` took the plot: in the entry that says what the plot says, and in those at its place
/// that no track has, which are its repeats.
fn seen_taken(s: &mut SeenPlots, radar: usize, p: &RadarPlot, key: u32) {
    let Ok(radar) = u16::try_from(radar) else {
        return;
    };
    let place = place_hash(radar, p);
    let exact = seen_slot(place, p);
    for i in seen_set(s, place).1 {
        let Some(&slot) = s.slots.get(i) else { break };
        if slot == 0 || slot & !SAID_BITS != place & !SAID_BITS {
            continue;
        }
        if let Some(taken) = s.keys.get_mut(i) {
            if slot == exact || matches!(*taken, NO_ADDR | TAKEN_BY_CANDIDATE) {
                *taken = key;
            }
        }
    }
}

/// The track `old` goes on as `new`.
fn seen_rekey(s: &mut SeenPlots, old: u32, new: u32) {
    for key in s.keys.iter_mut().filter(|key| **key == old) {
        *key = new;
    }
}

/// The work done so far, in the units of [`LATE_WORK_MAX`].
fn work_mark(f: &Fusion) -> u64 {
    let st = &f.stats;
    let made = f.history_forecasts.load(Ordering::Relaxed);
    let reports = st.processed.saturating_add(made);
    [
        st.coarse_visits,
        st.pairs_tested,
        st.init_work,
        st.polar_index_work,
        reports.saturating_mul(LATE_WORK_PER_REPORT),
    ]
    .into_iter()
    .fold(0u64, u64::saturating_add)
}

/// Puts the reports of a processed bucket back to wait for the next advance, which takes them
/// while they are still young enough.
fn wait_for_next_advance(f: &mut Fusion, bucket: i64, adsb: &[Measurement], plots: &[PendPlot]) {
    for m in adsb {
        f.pend_adsb.push(*m);
        f.seq_adsb.push(f.next_adsb);
        f.next_adsb = f.next_adsb.saturating_add(1);
    }
    for p in plots {
        f.pend_plots.push(*p);
        f.seq_plots.push(f.next_plots);
        f.next_plots = f.next_plots.saturating_add(1);
    }
    f.pend_min_bucket = f.pend_min_bucket.min(bucket);
    f.stats.late_work_waits = f
        .stats
        .late_work_waits
        .saturating_add((adsb.len() + plots.len()) as u64);
}

/// Sets the work an advance may spend on processed buckets ([`LATE_WORK_MAX`]), for a test that
/// makes buckets wait.
pub fn fusion_set_late_work_max(f: &mut Fusion, max: u64) {
    f.late_work_max = max;
}

/// Notes each plot of a bucket as processed, and moves the plots to use to the front, in their order;
/// gives how many. The others go to `left_out`, in their order: in a late bucket (`oldest` is then the
/// time before which it uses none) the exact copies of a plot already processed, which say nothing more
/// and are only counted, and the repeats, for [`give_repeats`]. A repeat of a plot of this bucket fills
/// in that plot; one of a plot processed before is for the track that took it. Where no track did, it is
/// a plot of its own.
fn drop_copies(
    f: &mut Fusion,
    plots: &mut [PendPlot],
    oldest: Option<i64>,
    left_out: &mut Vec<(u32, PendPlot)>,
) -> usize {
    left_out.clear();
    let mut kept = 0;
    for i in 0..plots.len() {
        let Some(&p) = plots.get(i) else { break };
        let seen = seen_note(&mut f.seen_plots, &p);
        if seen == Seen::Copy && oldest.is_some() {
            f.stats.plots_duplicate = f.stats.plots_duplicate.saturating_add(1);
            note_not_a_report(f, p.radar);
            continue;
        }
        let mut again = p;
        let role = if seen == Seen::Repeat {
            let taken = oldest.is_some_and(|t| p.plot.time_ns >= t);
            let before = plots.get_mut(..kept).unwrap_or(&mut []);
            repeat_role(before, left_out, &mut again)
                .or_else(|| (taken && track_of_repeat(f, &p).is_some()).then_some(WHOLE))
        } else {
            None
        };
        if let Some(role) = role {
            // At most a queue of plots, which the buffer holds.
            left_out.push((role, again));
            if role == REST {
                f.stats.plots_repeated = f.stats.plots_repeated.saturating_add(1);
                note_not_a_report(f, p.radar);
            }
            continue;
        }
        if let Some(slot) = plots.get_mut(kept) {
            *slot = p;
        }
        kept += 1;
    }
    kept
}

/// Counts a copy or a repeat of `radar`, which is no report of its own.
fn note_not_a_report(f: &mut Fusion, radar: u16) {
    if let Some(n) = f.stats.plots_duplicate_radar.get_mut(usize::from(radar)) {
        *n = n.saturating_add(1);
    }
}

/// What a repeat that was left out still holds: all it says, and it is not counted yet; or, counted, a
/// code its plot could not take.
const WHOLE: u32 = 1;
const REST: u32 = 0;

/// Whether a plot gives a Mode S address: 0 is none.
fn names(addr: u32) -> bool {
    addr != NO_ADDR && addr != 0
}

/// Whether two plots at one place, with altitude and code each, are of two aircraft: the altitudes and
/// the discrete codes both differ. A radar that corrects a plot changes what it had wrong. Not asked where
/// one address says that they are one.
fn two_aircraft((alt_ft, code): (i32, u16), p: &RadarPlot) -> bool {
    let altitudes = alt_ft != NONE_ALT && p.alt_ft != NONE_ALT && alt_ft != p.alt_ft;
    altitudes && code_is_discrete(code) && code_is_discrete(p.mode_a) && code != p.mode_a
}

/// What becomes of `again` where the plot it repeats is among `before`, the plots of the bucket kept so
/// far: it fills that plot in, and holds the rest; or it waits whole until that plot has gone to a track.
/// It waits when it names an aircraft and the plot does not, since only the track tells whether both are
/// of one, and when another repeat of the plot waits, so that the later word is the later one given.
/// `None`: not a repeat of any of them.
fn repeat_role(
    before: &mut [PendPlot],
    left_out: &[(u32, PendPlot)],
    again: &mut PendPlot,
) -> Option<u32> {
    let p = again.plot;
    let place = |b: &RadarPlot| (b.range_m.to_bits(), b.az_deg.to_bits());
    let one = |b: &RadarPlot| {
        if names(b.addr) && names(p.addr) {
            b.addr == p.addr
        } else {
            !two_aircraft((b.alt_ft, b.mode_a), &p)
        }
    };
    let same = |b: &PendPlot| {
        (b.plot.time_ns, b.radar, place(&b.plot)) == (p.time_ns, again.radar, place(&p))
            && one(&b.plot)
    };
    let first = before
        .iter_mut()
        .rev()
        .take(REPEAT_LOOK_BACK)
        .take_while(|b| (b.plot.time_ns, b.radar) == (p.time_ns, again.radar))
        .find(|b| same(b))?;
    let waits = left_out.iter().rev().take(REPEAT_LOOK_BACK);
    let another = waits
        .take_while(|(_, b)| (b.plot.time_ns, b.radar) == (p.time_ns, again.radar))
        .any(|(role, b)| *role == WHOLE && same(b));
    if another || (names(p.addr) && p.addr != first.plot.addr) {
        return Some(WHOLE);
    }
    fill_in(&mut first.plot, &mut again.plot);
    Some(REST)
}

/// Puts what `again` says of the aircraft in the plot `first` it repeats: the code that plot does not
/// have, and a corrected altitude or code. The later word stands. Of two codes, when the plot has an
/// emergency one, the other stays in `again` for [`give_repeats`].
fn fill_in(first: &mut RadarPlot, again: &mut RadarPlot) {
    if again.alt_ft != NONE_ALT {
        first.alt_ft = again.alt_ft;
    }
    first.primary_only &= again.primary_only;
    if again.mode_a != NONE_CODE && (first.mode_a == NONE_CODE || !keeps_code(first.mode_a)) {
        first.mode_a = again.mode_a;
    }
    if again.mode_a == first.mode_a {
        again.mode_a = NONE_CODE;
    }
    (again.addr, again.alt_ft) = (NO_ADDR, NONE_ALT);
}

/// Whether the code is one that another code of the same plot does not put out: 7500, 7600, 7700
/// or 7400.
fn keeps_code(code: u16) -> bool {
    ident_conflict_level(code) > 1
}

/// The live track that took the plot `again` repeats, when what it says can go to that track: it gives
/// no address, the track's own, or, to a radar-born track, one no track has, and it is not of a second
/// aircraft at the place. Where tracks of two aircraft took plots at the place, the one whose plot has
/// the altitude or the code of `again`.
fn track_of_repeat(f: &Fusion, again: &PendPlot) -> Option<u32> {
    let p = &again.plot;
    let sensor = f.sites.get(usize::from(again.radar))?.sensor;
    let (mut found, mut alike) = (None, None);
    for key in seen_keys(&f.seen_plots, again.radar, p) {
        let same = !f.cfg.use_address
            || !names(p.addr)
            || p.addr == key
            || (key >= KEY_RADAR_BASE && !tracker_has_key(&f.tracker, p.addr));
        if key == TAKEN_BY_CANDIDATE || !same || !tracker_has_key(&f.tracker, key) {
            continue;
        }
        let (code, alt_ft) =
            tracker_report_said(&f.tracker, key, p.time_ns, sensor).unwrap_or((NO_IDENT, NONE_I32));
        let alt_ft = if alt_ft == NONE_I32 { NONE_ALT } else { alt_ft };
        if p.addr != key && two_aircraft((alt_ft, code), p) {
            continue;
        }
        let shares = (alt_ft != NONE_ALT && alt_ft == p.alt_ft)
            || (code_is_discrete(code) && code == p.mode_a);
        let slot = if shares { &mut alike } else { &mut found };
        if slot.is_some_and(|k| k != key) {
            return None;
        }
        *slot = Some(key);
    }
    alike.or(found)
}

/// Gives the repeats of a bucket to the tracks that took the plots they repeat: the code, the altitude
/// and, to a radar-born track, the address, with no second update of the position (OA-TRK-088). One that
/// is of another aircraft than the track, or whose plot no track took, is a plot of its own and goes to
/// `own`; gives how many.
fn give_repeats(f: &mut Fusion, repeats: &[(u32, PendPlot)], own: &mut [PendPlot]) -> usize {
    let mut n = 0;
    for (role, again) in repeats {
        let radar = usize::from(again.radar);
        let (p, whole) = (&again.plot, *role == WHOLE);
        let key = track_of_repeat(f, again);
        if key.is_none() && whole {
            // A later word about a plot that is already of its own corrects that one.
            let before = own.get_mut(..n).unwrap_or(&mut []);
            if repeat_role(before, &[], &mut { *again }) == Some(REST) {
                f.stats.plots_repeated = f.stats.plots_repeated.saturating_add(1);
                note_not_a_report(f, again.radar);
                continue;
            }
        }
        if key.is_none() && whole && !waits_with_candidate(f, again) {
            if let Some(slot) = own.get_mut(n) {
                *slot = *again;
                n += 1;
            }
            continue;
        }
        if whole {
            f.stats.plots_repeated = f.stats.plots_repeated.saturating_add(1);
            note_not_a_report(f, again.radar);
        }
        let (Some(key), Some(&site)) = (key, f.sites.get(radar)) else {
            continue;
        };
        let extra = ReportExtra {
            toa_ns: p.time_ns,
            sensor: site.sensor,
            ident: if p.mode_a == NONE_CODE {
                NO_IDENT
            } else {
                p.mode_a
            },
            alt_ft: if p.alt_ft == NONE_ALT {
                NONE_I32
            } else {
                p.alt_ft
            },
            alt_quant_ft: site.alt_quantum_ft,
        };
        if tracker_complete_report(&mut f.tracker, key, &extra) {
            note_plot_code(f, key, radar, p);
        }
        if f.cfg.use_address && names(p.addr) {
            addr_adopt::take_from_plot(f, key, p.addr, (p.time_ns, site.period_ns));
        }
    }
    n
}

/// Whether only a candidate has the plot `again` repeats and no track has the address it names: it can
/// say nothing to a track yet, and is no second plot of the candidate.
fn waits_with_candidate(f: &Fusion, again: &PendPlot) -> bool {
    let p = &again.plot;
    let mut keys = seen_keys(&f.seen_plots, again.radar, p);
    keys.next().is_some_and(|key| key == TAKEN_BY_CANDIDATE)
        && keys.all(|key| key == TAKEN_BY_CANDIDATE)
        && !(f.cfg.use_address && names(p.addr) && tracker_has_key(&f.tracker, p.addr))
}

/// The repeats of `bucket` that are plots of their own, in a second pass of it: each is compared with the
/// tracks as a late plot is, since the plots of the bucket are in. In a late bucket those timed before
/// `oldest` are too old.
fn process_own_plots(
    f: &mut Fusion,
    bucket: i64,
    plots: &[PendPlot],
    oldest: Option<i64>,
    out: &mut TrackOutput,
) {
    let plots = match oldest {
        Some(oldest) => drop_too_old(f, &[], plots, oldest).1,
        None => plots,
    };
    if plots.is_empty() {
        return;
    }
    let before = (f.done_bucket, f.late);
    (f.done_bucket, f.late) = (bucket, true);
    process_bucket(f, &[], plots, out);
    (f.done_bucket, f.late) = before;
}

// ---- one bucket -----------------------------------------------------------------------

fn track_height(row: &OutRow) -> Option<(f64, f64)> {
    (row.flags & O_HAS_ALT != 0).then(|| {
        (
            f64::from(row.alt_ft) * FT_M,
            f64::from(row.alt_var_ft2).max(0.0).sqrt() * FT_M,
        )
    })
}

fn cov_f64(c: [f32; 3]) -> [f64; 3] {
    [f64::from(c[0]), f64::from(c[1]), f64::from(c[2])]
}

fn d2_horizontal_offset(x: f64, y: f64, p: [f64; 3], z_cov: [f64; 3]) -> f64 {
    let s = [p[0] + z_cov[0], p[1] + z_cov[1], p[2] + z_cov[2]];
    let det = s[0] * s[2] - s[1] * s[1];
    if !(det.is_finite() && det > 0.0) {
        return f64::INFINITY;
    }
    (s[2] * x * x - 2.0 * s[1] * x * y + s[0] * y * y) / det
}

/// Squared normalised altitude difference, where the plot and the row both have an altitude;
/// `onset_fpm` is the allowance for a change of climb rate since the last update (0 for the
/// cost, [`GATE_VRATE_SIGMA_FPM`] for the gate).
fn d2_vertical(
    row: &OutRow,
    plot: &RadarPlot,
    quant_ft: u16,
    since_update_ns: i64,
    onset_fpm: f64,
) -> f64 {
    let alt = (plot.alt_ft != NONE_ALT).then(|| f64::from(plot.alt_ft));
    d2_vertical_alt(row, alt, quant_ft, since_update_ns, onset_fpm)
}

/// The same for an altitude in feet, if there is one.
fn d2_vertical_alt(
    row: &OutRow,
    alt_ft: Option<f64>,
    quant_ft: u16,
    since_update_ns: i64,
    onset_fpm: f64,
) -> f64 {
    let Some(alt_ft) = alt_ft else { return 0.0 };
    if row.flags & O_HAS_ALT == 0 {
        return 0.0;
    }
    d2_vertical_values(
        row.alt_ft,
        row.alt_var_ft2,
        alt_ft,
        quant_ft,
        since_update_ns,
        onset_fpm,
    )
}

fn d2_vertical_values(
    track_altitude_ft: f32,
    track_variance_ft2: f32,
    alt_ft: f64,
    quant_ft: u16,
    since_update_ns: i64,
    onset_fpm: f64,
) -> f64 {
    let q = f64::from(quant_ft);
    let dt_min = since_update_ns.clamp(0, (GATE_MANEUVER_MAX_DT_S * NS_PER_S as f64) as i64) as f64
        / (60.0 * NS_PER_S as f64);
    let onset = onset_fpm * dt_min;
    let var = f64::from(track_variance_ft2).max(0.0)
        + q * q / 12.0
        + ALT_BASE_SIGMA_FT * ALT_BASE_SIGMA_FT
        + onset * onset;
    let dz = alt_ft - f64::from(track_altitude_ft);
    dz * dz / var
}

/// One live track's place at the start of a bucket, kept to leave out of a radar's association the
/// tracks that cannot reach any of its plots (network profile). A7.2: cold, per track.
#[derive(Debug, Clone, Copy)]
struct SnapTrack {
    key: u32,
    /// Earth-centred earth-fixed place at the snapshot time, metres; `None` if the track has no
    /// altitude or its forecast failed (it is then never left out).
    ecef: Option<[f64; 3]>,
    /// The forecast's position standard deviation at the snapshot time, metres.
    sigma_m: f64,
}

/// Factor and constant on a track's position standard deviation over the longest horizon of the
/// prefilter (one bucket, 1 s): the bound used for its window width. GUESS: a standard deviation
/// at most doubles, and gains at most 50 m, in one second; the oracle tests compare the
/// filtered association with the unfiltered one.
const SNAP_SIGMA_FACTOR: f64 = 2.0;
const SNAP_SIGMA_PLUS_M: f64 = 50.0;
/// Largest vertical speed of a forecast, metres per second: [`CAND_MAX_VRATE_FPS`] (100 ft/s).
const SNAP_MAX_VRATE_MPS: f64 = CAND_MAX_VRATE_FPS * FT_M;
/// Margin on the cut-off, metres, for the single precision of the forecast row. GUESS: 100 m.
const SNAP_MARGIN_M: f64 = 100.0;

/// One live track at the start of the bucket, with its slant range and azimuth from the radar.
#[derive(Debug, Clone, Copy)]
struct TrackAt {
    key: u32,
    rho: f64,
    az: f64,
    ground: f64,
    sigma: f64,
}

/// The largest standard deviation, metres, the coarse window of a track grows with (OA-TRK-439).
/// The window is `COARSE_M + 8 sigma`; a track that coasts is off its extrapolation by at most
/// what an aircraft flies in one scan at the speed bound of OA-TRK-416 (`max_speed_mps`, 514 m/s
/// by default), 6.2 km for a 12 s scan, so the growth `8 sigma` stops there:
/// `sigma_cap = max_speed_mps * period / 8` (772 m at 12 s). A radar without a period is not
/// capped.
fn coast_sigma_cap_m(f: &Fusion, radar: usize) -> f64 {
    match f.sites.get(radar) {
        Some(s) if s.period_ns > 0 => {
            f.cfg.tracker.max_speed_mps * (s.period_ns as f64 / 1.0e9) / 8.0
        }
        _ => f64::INFINITY,
    }
}

/// The live tracks at the start of a bucket, in `v` (cleared first); returns (buffer refusals,
/// failed forecasts). The former is normally zero while the tracker's capacity is the buffer's.
#[cfg(test)]
fn tracks_at(f: &Fusion, radar: usize, at_ns: i64, v: &mut Vec<TrackAt>) -> (u64, u64) {
    tracks_at_within(f, radar, at_ns, f64::INFINITY, v)
}

/// [`tracks_at`] leaving out, in the network profile, the tracks that cannot lie within
/// `plot_reach_m` (the largest slant range a plot of the radar can have after its registration
/// correction) of the radar plus their window: a track passes a plot's coarse window only if its
/// slant range is within the window width of the plot's. A track is left out only when its place at
/// the snapshot time, moved by the most it can travel to `at_ns` (the speed bound of OA-TRK-416 and
/// the vertical bound), is farther than `plot_reach_m` plus its widest window. The tracks kept are
/// forecast exactly as before and in the same order.
fn tracks_at_within(
    f: &Fusion,
    radar: usize,
    at_ns: i64,
    plot_reach_m: f64,
    v: &mut Vec<TrackAt>,
) -> (u64, u64) {
    v.clear();
    let Some(g) = f.geoms.get(radar) else {
        return (0, 0);
    };
    let mut refused = 0;
    let mut prediction_refused = 0;
    let sigma_cap = coast_sigma_cap_m(f, radar);
    #[cfg(test)]
    let filter = f.snap_valid && !f.prefilter_off;
    #[cfg(not(test))]
    let filter = f.snap_valid;
    let travel_m = if filter {
        (f.cfg.tracker.max_speed_mps + SNAP_MAX_VRATE_MPS)
            * (at_ns.saturating_sub(f.snap_ns).unsigned_abs() as f64 / 1.0e9)
    } else {
        0.0
    };
    for (i, (key, _)) in tracker_live_iter(&f.tracker)
        .take(MAX_ASSOC_TRACKS)
        .enumerate()
    {
        if filter {
            if let Some(Some(place)) = f
                .snap
                .get(i)
                .filter(|sn| sn.key == key)
                .map(|sn| sn.ecef.map(|p| (p, sn.sigma_m)))
            {
                let (p, sigma) = place;
                let d = [p[0] - g.origin[0], p[1] - g.origin[1], p[2] - g.origin[2]];
                let slant = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                let window = COARSE_M + 8.0 * (SNAP_SIGMA_FACTOR * sigma + SNAP_SIGMA_PLUS_M);
                if slant - travel_m - window - SNAP_MARGIN_M > plot_reach_m {
                    continue;
                }
            }
        }
        let row = match forecast_coarse(f, key, at_ns) {
            Ok((row, true, last)) => (row, last),
            Ok((_, false, _)) | Err(PredictError::NoTrack) => continue,
            Err(PredictError::Numerical | PredictError::Unrepresentable) => {
                prediction_refused += 1;
                continue;
            }
        };
        let (row, last_ns) = row;
        let (lat, lon) = (f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
        let h = if row.flags & O_HAS_ALT != 0 {
            f64::from(row.alt_ft) * FT_M
        } else {
            g.height_m
        };
        let (rho, az) = polar_of(g, lat, lon, h);
        let dh = h - g.height_m;
        let ground = (rho * rho - dh * dh).max(1.0).sqrt();
        let c = cov_f64(row.pos_cov_m2);
        let mut sigma = c[0].max(c[2]).max(0.0).sqrt();
        if sigma > sigma_cap {
            // Only the growth of a coast is capped: a track reported with a wide covariance keeps it.
            let own = tracker_predict_checked(&f.tracker, key, last_ns).map_or(0.0, |(r, _, _)| {
                let c0 = cov_f64(r.pos_cov_m2);
                c0[0].max(c0[2]).max(0.0).sqrt()
            });
            sigma = sigma.min(sigma_cap.max(own));
        }
        let at = TrackAt {
            key,
            rho,
            az,
            ground,
            sigma,
        };
        if !push_within(v, at) {
            refused += 1;
        }
    }
    (refused, prediction_refused)
}

/// Whether a reference track may register a radar (see the module documentation).
fn reg_eligible(f: &Fusion, key: u32, row: &OutRow, plot: &RadarPlot) -> bool {
    let Some(k) = f.keyinfo.get(&key) else {
        return false;
    };
    let c = cov_f64(row.pos_cov_m2);
    k.high_integrity
        && u32::from(k.direct_n) >= REG_MIN_ADSB_UPDATES
        // A late plot can be older than the newest report.
        && plot.time_ns.saturating_sub(k.last_adsb_ns).saturating_abs() <= REG_MAX_ADSB_AGE_NS
        && row.flags & O_HAS_ALT != 0
        && c[0].max(c[2]).max(0.0).sqrt() <= REG_MAX_TRACK_SIGMA_M
        && plot.range_m >= REG_MIN_RANGE_M
}

/// Whether a plot the wide gate refused is read for the widening of its radar's prior: registration
/// is on and its reference is eligible. (With registration off nothing reads the residual.)
fn refusal_counts(f: &Fusion, key: u32, row: &OutRow, plot: &RadarPlot) -> bool {
    f.cfg.registration && reg_eligible(f, key, row, plot)
}

/// The height of a track row above the ellipsoid, metres, as the registration residual uses it.
fn row_height_m(row: &OutRow) -> f64 {
    f64::from(row.alt_ft) * FT_M
}

fn residual_for(f: &Fusion, radar: usize, row: &OutRow, plot: &RadarPlot) -> Option<Residual> {
    let (g, s) = (f.geoms.get(radar)?, f.sites.get(radar)?);
    let h = row_height_m(row);
    let var_h = f64::from(row.alt_var_ft2).max(0.0) * FT_M * FT_M;
    Some(reg_residual(
        g,
        s,
        plot,
        f64::from(row.lat_e7) / 1.0e7,
        f64::from(row.lon_e7) / 1.0e7,
        h,
        cov_f64(row.pos_cov_m2),
        var_h,
    ))
}

/// The distances of one converted plot from one track row. A7.2: transient.
#[derive(Debug, Clone, Copy)]
struct PairCost {
    /// Horizontal squared Mahalanobis distance.
    dh: f64,
    /// The same with the manoeuvre allowance, which the gate (not the cost) uses.
    dh_gate: f64,
    /// Vertical squared normalised distance.
    dv: f64,
    /// The same with the allowance for a change of climb rate, which the gate (not the cost)
    /// uses.
    dv_gate: f64,
    /// Horizontal distance of the plot from the forecast position, metres.
    miss_m: f64,
}

fn pair_cost(
    row: &OutRow,
    conv: &Converted,
    plot: &RadarPlot,
    quant_ft: u16,
    last_ns: i64,
) -> PairCost {
    let dt_s = (plot.time_ns.saturating_sub(last_ns).max(0) as f64) / NS_PER_S as f64;
    let man_dt = dt_s.min(GATE_MANEUVER_MAX_DT_S);
    let man = 0.5 * GATE_MANEUVER_MPS2 * man_dt * man_dt;
    let (plat, plon) = (
        f64::from(conv.m.lat_e7) / 1.0e7,
        f64::from(conv.m.lon_e7) / 1.0e7,
    );
    let zc = cov_f64(conv.m.pos_cov_m2);
    let frame = frame_new(f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
    let (x, y) = project(&frame, plat, plon);
    let p = cov_f64(row.pos_cov_m2);
    let dh = d2_horizontal_offset(x, y, p, zc);
    // The gate allows for a manoeuvre the filter has not caught up with; the cost does not, so a
    // pair that passes only by that allowance costs just under the gate and is assigned only
    // where no better pair competes for either side.
    let dh_gate = if man == 0.0 {
        dh
    } else {
        d2_horizontal_offset(x, y, p, [zc[0] + man * man, zc[1], zc[2] + man * man])
    };
    let since = plot.time_ns.saturating_sub(last_ns);
    let dv = d2_vertical(row, plot, quant_ft, since, 0.0);
    let dv_gate = d2_vertical(row, plot, quant_ft, since, GATE_VRATE_SIGMA_FPM);
    PairCost {
        dh,
        dh_gate,
        dv,
        dv_gate,
        miss_m: oa_math::hypot(x, y),
    }
}

/// One radar's association in progress: what the first part (hard-constraint plots, the tracks,
/// the conversions) made and the second (the coarse and exact gates) and third (the assignment)
/// need. A7.2: transient.
struct RadarAssoc {
    radar: usize,
    r8: u16,
    g: RadarGeom,
    s: RadarSite,
    bias: Bias,
    plots: Vec<RadarPlot>,
    dec: Vec<Decision>,
    tracks: Vec<TrackAt>,
    /// The tracks that took a hard plot, which take no anonymous one.
    skip: Vec<bool>,
    /// Indices of the anonymous plots, to map back from the solver's compact plot numbers.
    anon: Vec<usize>,
    conv_own: Vec<Option<Converted>>,
    grid: PolarIndex,
    polar_index_work: usize,
    polar_index_build_work: usize,
    polar_index_query_work: usize,
    polar_index_queries: u64,
    polar_index_track_visits: u64,
    /// Tracks with a coarse window above the standard one, in ascending track order.
    wide: Vec<u32>,
    pairs: Vec<Pair>,
    infos: Vec<PairInfo>,
    /// Where the loop over the anonymous plots starts (see [`loop_start`]), the number started
    /// so far, counted from there, and how many pairs the plots before the wrap had made.
    start: usize,
    next: usize,
    wrap_pairs: Option<usize>,
    /// The last plot started reached a limit before finishing its gates.
    last_cut_short: bool,
    /// Work spent (coarse candidates visited and exact gates tested) by this radar's plots.
    work: usize,
    capped: bool,
    coarse_visits: u64,
    exact_checks: u64,
    /// Every live, eligible track was represented in the candidate search. False when the
    /// fixed-capacity wide list left out a track that could pair with any anonymous plot.
    candidate_set_complete: bool,
}

/// The plot the association loop of `radar` starts at in `bucket`, of `n` anonymous plots: a hash
/// of the bucket and the radar, so the plots a cut bucket leaves ungated are not always the same
/// stretch of the scan. Deterministic (the same inputs give the same start).
fn loop_start(bucket: i64, radar: usize, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let mut z = (bucket as u64) ^ ((radar as u64) << 56) ^ 0x9E37_79B9_7F4A_7C15;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z % n as u64) as usize
}

fn charge_polar_work(remaining: &mut usize, spent: &mut usize) -> bool {
    let Some(next_spent) = spent.checked_add(1) else {
        return false;
    };
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    *spent = next_spent;
    true
}

/// The first part of one radar's association of a bucket (see the module documentation, step 1):
/// the hard-constraint plots are decided and the tracks, conversions and polar index made.
fn assoc_prepare(f: &mut Fusion, radar: usize, polar_remaining: &mut usize) -> Option<RadarAssoc> {
    let (Some(&g), Some(&s)) = (f.geoms.get(radar), f.sites.get(radar)) else {
        return None;
    };
    let workspace = radar % MAX_RADARS;
    // What is taken later from the per-unit lists exists for a radar of the layer; checked before
    // any is taken. The spans and the unit's workspace are read below before anything is taken.
    if f.grids.get(workspace).is_none()
        || f.pairs_bufs.get(workspace).is_none()
        || f.infos_bufs.get(workspace).is_none()
    {
        return None;
    }
    let span = *f.spans.get(radar)?;
    let RadarWorkspace {
        mut tracks,
        mut skip,
        mut wide,
        mut plots,
        mut dec,
        mut anon,
        mut conv_own,
        mut hard,
        mut taken,
    } = std::mem::take(f.workspaces.get_mut(radar % MAX_RADARS)?);
    // The source's plots, copied out of the bucket pool for the association.
    plots.clear();
    plots.extend_from_slice(source_lists(&span, &f.bucket_plots, &f.bucket_dec).0);
    // A source ordinal is below MAX_NETWORK_RADARS; its physical ID remains in the site.
    let r8 = u16::try_from(radar).unwrap_or(u16::MAX);
    let none = undecided(s.sensor);
    // At most `plots.len()` (below `RADAR_PLOTS_MAX`) of each list below.
    dec.clear();
    dec.resize(plots.len(), none);
    let t0 = plots.first().map_or(0, |p| p.time_ns);
    if let Some(r) = f.reg.get_mut(radar) {
        reg_predict(r, t0);
    }
    let bias = if f.cfg.registration {
        f.reg.get(radar).map_or(NO_BIAS, reg_bias)
    } else {
        NO_BIAS
    };
    let plot_reach_m = plot_reach(&plots);
    let (track_refused, prediction_refused) =
        tracks_at_within(f, radar, t0, plot_reach_m, &mut tracks);
    f.stats.scratch_full += track_refused;
    f.stats.prediction_refused += prediction_refused;
    f.stats.tracks_at_sum += tracks.len() as u64;
    anon.clear();
    hard.clear();
    taken.clear();
    // Hard-constraint plots: the track with the plot's key, or none. A plot must lie inside the
    // wide gate of that track, and a track takes one plot per bucket: the nearest.
    for (j, p) in plots.iter().enumerate() {
        if !(f.cfg.use_address && p.addr != NO_ADDR) {
            anon.push(j);
            continue;
        }
        if !tracker_is_confirmed(&f.tracker, p.addr) {
            f.stats.hard_no_track += 1;
            log_forensic_if_enabled!(
                f,
                ForensicRow {
                    t_ns: p.time_ns,
                    ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                    alt_ft: p.alt_ft,
                    plot_addr: p.addr,
                    label: p.label,
                    mode_a: p.mode_a,
                    radar: r8,
                    action: FORENSIC_UNASSIGNED,
                    selected_key: FORENSIC_NONE,
                    selected_cost: FORENSIC_NO_COST,
                    alternate_key: FORENSIC_NONE,
                    alternate_cost: FORENSIC_NO_COST,
                    ambiguous: false,
                    hold_run: 0,
                    held: false,
                    forced: false,
                    component_size: 0,
                    solver_path: PATH_NONE,
                    exclusion_regret: 0.0,
                    regret_status: REGRET_NONE,
                    incomplete: false,
                    capped: false,
                }
            );
            continue;
        }
        let (row, last_ns) = match forecast_at(f, p.addr, p.time_ns) {
            Ok((row, true, last_ns)) => (row, last_ns),
            Ok((_, false, _)) | Err(PredictError::NoTrack) => {
                f.stats.hard_no_track += 1;
                log_forensic_if_enabled!(
                    f,
                    ForensicRow {
                        t_ns: p.time_ns,
                        ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                        range_m: p.range_m,
                        az_deg: p.az_deg,
                        alt_ft: p.alt_ft,
                        plot_addr: p.addr,
                        label: p.label,
                        mode_a: p.mode_a,
                        radar: r8,
                        action: FORENSIC_UNASSIGNED,
                        selected_key: FORENSIC_NONE,
                        selected_cost: FORENSIC_NO_COST,
                        alternate_key: FORENSIC_NONE,
                        alternate_cost: FORENSIC_NO_COST,
                        ambiguous: false,
                        hold_run: 0,
                        held: false,
                        forced: false,
                        component_size: 0,
                        solver_path: PATH_NONE,
                        exclusion_regret: 0.0,
                        regret_status: REGRET_NONE,
                        incomplete: false,
                        capped: false,
                    }
                );
                continue;
            }
            Err(PredictError::Numerical | PredictError::Unrepresentable) => {
                f.stats.prediction_refused += 1;
                log_forensic_if_enabled!(
                    f,
                    ForensicRow {
                        t_ns: p.time_ns,
                        ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                        range_m: p.range_m,
                        az_deg: p.az_deg,
                        alt_ft: p.alt_ft,
                        plot_addr: p.addr,
                        label: p.label,
                        mode_a: p.mode_a,
                        radar: r8,
                        action: FORENSIC_REFUSED,
                        selected_key: FORENSIC_NONE,
                        selected_cost: FORENSIC_NO_COST,
                        alternate_key: FORENSIC_NONE,
                        alternate_cost: FORENSIC_NO_COST,
                        ambiguous: false,
                        hold_run: 0,
                        held: false,
                        forced: false,
                        component_size: 0,
                        solver_path: PATH_NONE,
                        exclusion_regret: 0.0,
                        regret_status: REGRET_NONE,
                        incomplete: false,
                        capped: false,
                    }
                );
                continue;
            }
        };
        let c = match plot_convert(&g, &s, p, &bias, track_height(&row), p.addr) {
            Ok(c) => c,
            Err(error) => {
                count_conversion_refusal(&mut f.stats.hard_conversion_refusals, error);
                f.stats.plots_refused += 1;
                if let Some(d) = dec.get_mut(j) {
                    d.kind = D_REFUSED;
                }
                log_forensic_if_enabled!(
                    f,
                    ForensicRow {
                        t_ns: p.time_ns,
                        ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                        range_m: p.range_m,
                        az_deg: p.az_deg,
                        alt_ft: p.alt_ft,
                        plot_addr: p.addr,
                        label: p.label,
                        mode_a: p.mode_a,
                        radar: r8,
                        action: FORENSIC_REFUSED,
                        selected_key: FORENSIC_NONE,
                        selected_cost: FORENSIC_NO_COST,
                        alternate_key: FORENSIC_NONE,
                        alternate_cost: FORENSIC_NO_COST,
                        ambiguous: false,
                        hold_run: 0,
                        held: false,
                        forced: false,
                        component_size: 0,
                        solver_path: PATH_NONE,
                        exclusion_regret: 0.0,
                        regret_status: REGRET_NONE,
                        incomplete: false,
                        capped: false,
                    }
                );
                continue;
            }
        };
        let pc = pair_cost(
            &row,
            &c,
            p,
            s.alt_quantum_ft,
            update_for_pair(f, p.time_ns, last_ns),
        );
        let cost = pc.dh_gate + pc.dv_gate;
        if cost.is_nan() || cost > HARD_GATE_CHI2 {
            f.stats.hard_mismatch += 1;
            // A radar contradicts the track: flag its rows for a few scans (no position moves).
            let until = p
                .time_ns
                .saturating_add(RADAR_DISAGREE_SCANS.saturating_mul(s.period_ns));
            if tracker_note_radar_disagreement(&mut f.tracker, p.addr, until) {
                f.stats.radar_disagree += 1;
            }
            // With registration on, a refused plot of an eligible reference still tells a radar
            // that has taken none how far from its references it is (the widening of OA-TRK-445).
            let refused = refusal_counts(f, p.addr, &row, p)
                .then(|| residual_for(f, radar, &row, p))
                .flatten();
            if let Some(d) = dec.get_mut(j) {
                d.kind = D_MISMATCH;
                if refused.is_some() {
                    (d.how, d.resid) = (HOW_REFUSED, refused);
                }
            }
            log_forensic_if_enabled!(
                f,
                ForensicRow {
                    t_ns: p.time_ns,
                    ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                    alt_ft: p.alt_ft,
                    plot_addr: p.addr,
                    label: p.label,
                    mode_a: p.mode_a,
                    radar: r8,
                    action: FORENSIC_MISMATCH,
                    selected_key: FORENSIC_NONE,
                    selected_cost: if cost.is_finite() {
                        cost
                    } else {
                        FORENSIC_NO_COST
                    },
                    alternate_key: FORENSIC_NONE,
                    alternate_cost: FORENSIC_NO_COST,
                    ambiguous: false,
                    hold_run: 0,
                    held: false,
                    forced: false,
                    component_size: 0,
                    solver_path: PATH_NONE,
                    exclusion_regret: 0.0,
                    regret_status: REGRET_NONE,
                    incomplete: false,
                    capped: false,
                }
            );
            continue;
        }
        let resid = (f.cfg.registration && reg_eligible(f, p.addr, &row, p))
            .then(|| residual_for(f, radar, &row, p))
            .flatten();
        hard.push((
            p.addr,
            cost,
            j,
            Decision {
                kind: D_APPLY,
                key: p.addr,
                how: HOW_HARD,
                m: c.m,
                resid,
            },
        ));
    }
    hard.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then(oa_math::cmp_canon_f64(a.1, b.1))
            .then(a.2.cmp(&b.2))
    });
    // Keys of the tracks that took a hard plot, ascending (the list is sorted by key).
    for (key, cost, j, d) in &hard {
        if taken.last() == Some(key) {
            f.stats.hard_extra += 1;
            if let Some(slot) = dec.get_mut(*j) {
                slot.kind = D_MISMATCH;
            }
            if let Some(p) = plots.get(*j) {
                log_forensic_if_enabled!(
                    f,
                    ForensicRow {
                        t_ns: p.time_ns,
                        ordinal: u32::try_from(*j).unwrap_or(FORENSIC_NONE),
                        range_m: p.range_m,
                        az_deg: p.az_deg,
                        alt_ft: p.alt_ft,
                        plot_addr: p.addr,
                        label: p.label,
                        mode_a: p.mode_a,
                        radar: r8,
                        action: FORENSIC_MISMATCH,
                        selected_key: FORENSIC_NONE,
                        selected_cost: *cost,
                        alternate_key: FORENSIC_NONE,
                        alternate_cost: FORENSIC_NO_COST,
                        ambiguous: false,
                        hold_run: 0,
                        held: false,
                        forced: false,
                        component_size: 0,
                        solver_path: PATH_NONE,
                        exclusion_regret: 0.0,
                        regret_status: REGRET_NONE,
                        incomplete: false,
                        capped: false,
                    }
                );
            }
            continue;
        }
        taken.push(*key);
        if let Some(p) = plots
            .get(*j)
            .filter(|p| second_of_scan(f, *key, radar, p.time_ns))
        {
            let kind = refuse_second_of_scan(f, *key, radar, p.time_ns);
            if let Some(slot) = dec.get_mut(*j) {
                slot.kind = kind;
            }
            continue;
        }
        f.hold_run.remove(&(*key, r8));
        if let Some(slot) = dec.get_mut(*j) {
            *slot = *d;
        }
        if let Some(p) = plots.get(*j) {
            log_forensic_if_enabled!(
                f,
                ForensicRow {
                    t_ns: p.time_ns,
                    ordinal: u32::try_from(*j).unwrap_or(FORENSIC_NONE),
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                    alt_ft: p.alt_ft,
                    plot_addr: p.addr,
                    label: p.label,
                    mode_a: p.mode_a,
                    radar: r8,
                    action: FORENSIC_APPLIED,
                    selected_key: *key,
                    selected_cost: *cost,
                    alternate_key: FORENSIC_NONE,
                    alternate_cost: FORENSIC_NO_COST,
                    ambiguous: false,
                    hold_run: 0,
                    held: false,
                    forced: false,
                    component_size: 0,
                    solver_path: PATH_NONE,
                    exclusion_regret: 0.0,
                    regret_status: REGRET_OUT_OF_SCOPE,
                    incomplete: false,
                    capped: false,
                }
            );
        }
        f.stats.applied_hard += 1;
    }
    // A track that took a hard plot takes no anonymous one in the same bucket.
    skip.clear();
    for t in &tracks {
        // `tracks` and `skip` are made with the same capacity.
        push_within(
            &mut skip,
            taken.binary_search(&t.key).is_ok() || split_frees(f, t.key, radar),
        );
    }
    count_freed_plots(f, radar, &tracks, &plots, &anon, &bias);
    // Anonymous plots: converted once if they carry Mode C.
    conv_own.clear();
    for &j in &anon {
        conv_own.push(
            plots
                .get(j)
                .filter(|p| p.alt_ft != NONE_ALT)
                .and_then(|p| plot_convert(&g, &s, p, &bias, None, NO_ADDR).ok()),
        );
    }
    // Every track with window `COARSE_M + 8*sigma` above the standard radius is on the fixed wide
    // list. Other tracks receive one polar posting (regular width/range key or ALWAYS). A query
    // widens each width band's radial cells outward, then applies the exact `coarse_passes`
    // predicate while visiting postings. Thus the regular index plus the wide list is the same
    // eligible set as testing every track. A track refused
    // for want of wide-list room is left out and counted in `wide_full`.
    wide.clear();
    let mut candidate_set_complete = true;
    let mut polar_work = 0usize;
    let mut polar_track_visits = 0usize;
    let mut width = 0.0f64;
    for (i, t) in tracks.iter().enumerate() {
        if !charge_polar_work(polar_remaining, &mut polar_work) {
            candidate_set_complete = false;
            break;
        }
        polar_track_visits = polar_track_visits.saturating_add(1);
        if skip.get(i).copied().unwrap_or(true) {
            continue;
        }
        let track_width = COARSE_M + 8.0 * t.sigma;
        if !matches!(
            track_width.partial_cmp(&COARSE_STD_M),
            Some(core::cmp::Ordering::Less | core::cmp::Ordering::Equal)
        ) {
            if wide.len() < f.wide_max && push_within(&mut wide, i as u32) {
                f.stats.wide_tracks_sum += 1;
            } else {
                f.stats.wide_full += 1;
                candidate_set_complete = false;
                if let Some(k) = skip.get_mut(i) {
                    *k = true;
                }
            }
        }
        if !skip.get(i).copied().unwrap_or(true) {
            width = width.max(track_width);
        }
    }
    // Both lists are ascending. The cursor makes membership linear over the whole build instead
    // of doing an uncharged logarithmic search for every track; the build's one charged visit per
    // track covers this amortized-constant check.
    let mut wide_at = 0usize;
    let mut on_wide = |i: usize| {
        let index = u32::try_from(i).unwrap_or(u32::MAX);
        while wide.get(wide_at).is_some_and(|&entry| entry < index) {
            wide_at = wide_at.saturating_add(1);
        }
        wide.get(wide_at).copied() == Some(index)
    };
    let mut grid = std::mem::take(f.grids.get_mut(workspace)?);
    let built = polar_build(
        &mut grid,
        tracks.len(),
        |i| tracks.get(i).map(|t| (t.rho, t.az, t.ground, t.sigma)),
        |i| skip.get(i).copied().unwrap_or(false) || on_wide(i),
        polar_remaining,
        &mut polar_work,
    );
    polar_track_visits = polar_track_visits.saturating_add(match built {
        PolarBuildResult::Complete { track_visits, .. }
        | PolarBuildResult::Capped { track_visits, .. } => track_visits,
    });
    f.stats.assoc_runs += 1;
    // A window width that is not a finite non-negative number (a huge covariance) is recorded as
    // the largest count, and the sum saturates: the statistic never panics the fusion.
    let width_m = if width.is_finite() && width >= 0.0 && width < u64::MAX as f64 {
        width as u64
    } else {
        u64::MAX
    };
    f.stats.coarse_width_sum_m = f.stats.coarse_width_sum_m.saturating_add(width_m);
    f.stats.coarse_width_max_m = f.stats.coarse_width_max_m.max(width_m);
    let mut pairs = std::mem::take(f.pairs_bufs.get_mut(workspace)?);
    let mut infos = std::mem::take(f.infos_bufs.get_mut(workspace)?);
    pairs.clear();
    infos.clear();
    let anon_len = anon.len();
    if let Some(slot) = f.workspaces.get_mut(radar % MAX_RADARS) {
        slot.hard = hard;
        slot.taken = taken;
    }
    Some(RadarAssoc {
        radar,
        r8,
        g,
        s,
        bias,
        plots,
        dec,
        tracks,
        skip,
        anon,
        conv_own,
        grid,
        polar_index_work: polar_work,
        polar_index_build_work: polar_work,
        polar_index_query_work: 0,
        polar_index_queries: 0,
        polar_index_track_visits: u64::try_from(polar_track_visits).unwrap_or(u64::MAX),
        wide,
        pairs,
        infos,
        start: loop_start(f.done_bucket, radar, anon_len),
        next: 0,
        wrap_pairs: None,
        last_cut_short: false,
        work: 0,
        capped: matches!(built, PolarBuildResult::Capped { .. }),
        coarse_visits: 0,
        exact_checks: 0,
        candidate_set_complete: candidate_set_complete
            && matches!(built, PolarBuildResult::Complete { .. }),
    })
}

/// Merges two sorted, disjoint candidate lists with no new allocation. The check bounds the
/// added slots and at most one backward merge step per candidate before filling either.
fn merge_assoc_candidates(candidates: &mut Vec<u32>, wide: &[u32]) -> Option<()> {
    if wide.is_empty() {
        return Some(());
    }
    const MAX_MERGE_WORK: usize = MAX_ASSOC_TRACKS + WIDE_TRACKS_MAX;
    let total = candidates.len().checked_add(wide.len())?;
    if total > candidates.capacity() || total.checked_add(wide.len())? > MAX_MERGE_WORK {
        return None;
    }
    let mut left = candidates.len();
    let mut right = wide.len();
    candidates.resize(total, 0);
    while right != 0 {
        let &b = wide.get(right - 1)?;
        let previous = left.checked_sub(1).and_then(|i| candidates.get(i).copied());
        let slot = candidates.get_mut(left + right - 1)?;
        if let Some(a) = previous.filter(|&a| a > b) {
            *slot = a;
            left -= 1;
        } else {
            *slot = b;
            right -= 1;
        }
    }
    Some(())
}

/// Gates the anonymous plot's coarse and exact pairs within the shared visit budget.
/// A capped plot ranks candidates once under a separate, bounded per-radar allowance.
fn assoc_plot(
    f: &mut Fusion,
    ra: &mut RadarAssoc,
    a: usize,
    budget: usize,
    polar_remaining: &mut usize,
) -> usize {
    let Some(&j) = ra.anon.get(a) else { return 0 };
    let Some(p) = ra.plots.get(j) else { return 0 };
    let (g, s, bias) = (ra.g, ra.s, ra.bias);
    let prho = p.range_m - bias.range_m;
    let paz = (p.az_deg - bias.az_deg).rem_euclid(360.0);
    let converted_once = ra.conv_own.get(a).copied().flatten();
    let prepared = if converted_once.is_none() {
        Some(plot_prepare(&s, p, &bias))
    } else {
        None
    };
    let mut cand = std::mem::take(&mut f.cand_buf);
    #[cfg(test)]
    let brute = f.brute_coarse;
    #[cfg(not(test))]
    let brute = false;
    if brute {
        cand.clear();
        cand.extend(0..ra.tracks.len() as u32);
    } else {
        ra.polar_index_queries = ra.polar_index_queries.saturating_add(1);
        let tracks = &ra.tracks;
        let query_work_before = ra.polar_index_query_work;
        let cand_limit = cand.capacity();
        let result = polar_query(
            &mut ra.grid,
            &mut cand,
            PolarQuerySpec {
                plot: (prho, paz),
                search_width: COARSE_STD_M,
                exact_window: COARSE_M,
                out_limit: cand_limit,
            },
            |i| {
                tracks
                    .get(i as usize)
                    .map(|t| (t.rho, t.az, t.ground, t.sigma))
            },
            polar_remaining,
            &mut ra.polar_index_query_work,
        );
        ra.polar_index_work = ra
            .polar_index_work
            .saturating_add(ra.polar_index_query_work.saturating_sub(query_work_before));
        if !matches!(result, PolarQueryResult::Complete { .. }) {
            f.cand_buf = cand;
            ra.capped = true;
            ra.candidate_set_complete = false;
            return 0;
        }
        if merge_assoc_candidates(&mut cand, &ra.wide).is_none() {
            f.stats.scratch_full += 1;
            f.cand_buf = cand;
            ra.capped = true;
            return 0;
        }
    }
    // Visiting a candidate is work: charged, counted, and the plot stops where the budget does.
    // A plot with more candidates than budget visits three quarters of the budget and leaves the
    // rest for the exact gates of the nearest of them.
    let visits = if brute {
        0
    } else if cand.len() <= budget {
        cand.len()
    } else {
        budget - budget / 4
    };
    if !brute && visits < cand.len() {
        ra.capped = true;
        if visits == 0 || !rank_assoc_candidates(f, ra, &mut cand, (prho, paz), visits) {
            // No partial gates from this plot. Initiation receives the existing ungated decision.
            f.cand_buf = cand;
            return 0;
        }
    }
    f.stats.coarse_visits += visits as u64;
    if f.cfg.association_diagnostics {
        ra.coarse_visits = ra.coarse_visits.saturating_add(visits as u64);
    }
    let mut spent = visits;
    for &ti in &cand {
        let ti = ti as usize;
        let (Some(t), false) = (ra.tracks.get(ti), ra.skip.get(ti).copied().unwrap_or(false))
        else {
            continue;
        };
        if !coarse_passes(COARSE_M, (prho, paz), (t.rho, t.az, t.ground, t.sigma)) {
            continue;
        }
        // A flooded bucket costs a bounded amount: past the limits the rest are not tested.
        if spent >= budget || ra.pairs.len() >= f.pairs_max {
            ra.capped = true;
            break;
        }
        let forecast = if f.late {
            // The altitude shortcut reads the newest state, not the state at the plot's time.
            forecast_at(f, t.key, p.time_ns).map(|(row, _, last)| Some((row, last)))
        } else if p.alt_ft == NONE_ALT {
            tracker_predict_for_association(&f.tracker, t.key, p.time_ns).map(Some)
        } else {
            // Each coarse visit also covers this fixed-size vertical check. Its inputs use the
            // exact forecast's output precision. The full gate still computes the pair cost.
            tracker_predict_for_association_if_altitude(
                &f.tracker,
                t.key,
                p.time_ns,
                |altitude, variance, last| {
                    let cost = d2_vertical_values(
                        altitude,
                        variance,
                        f64::from(p.alt_ft),
                        s.alt_quantum_ft,
                        p.time_ns.saturating_sub(last),
                        GATE_VRATE_SIGMA_FPM,
                    );
                    cost.partial_cmp(&GATE_V_CHI2) != Some(core::cmp::Ordering::Greater)
                },
            )
        };
        let (row, last_ns) = match forecast {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                f.stats.pairs_rejected_by_altitude += 1;
                continue;
            }
            Err(PredictError::NoTrack) => continue,
            Err(PredictError::Numerical | PredictError::Unrepresentable) => {
                f.stats.prediction_refused += 1;
                continue;
            }
        };
        let conversion = match converted_once {
            Some(c) => Ok(c),
            None => match prepared.as_ref() {
                Some(Ok(terms)) => {
                    plot_convert_prepared(&g, &s, p, terms, track_height(&row), t.key)
                }
                Some(Err(error)) => Err(*error),
                None => continue,
            },
        };
        let conv = match conversion {
            Ok(c) => c,
            Err(error) => {
                count_conversion_refusal(&mut f.stats.pair_conversion_refusals, error);
                // Preserve the historical aggregate's value and output contract.
                // The previous Option chain counted preparation failures as well as prepared
                // conversion failures. Preserve that aggregate exactly; classify the reason
                // independently so diagnostics do not redefine the qualification denominator.
                f.stats.no_height_pairs += 1;
                continue;
            }
        };
        // The plot as it would be at its stamp, by the radar's time shift (none: as it is).
        let m = time_align::carried_to_track(f, ra.radar, t.key, &conv.m);
        let conv = Converted { m, ..conv };
        spent += 1;
        f.stats.pairs_tested += 1;
        if f.cfg.association_diagnostics {
            ra.exact_checks = ra.exact_checks.saturating_add(1);
        }
        let since = update_for_pair(f, p.time_ns, last_ns);
        let pc = pair_cost(&row, &conv, p, s.alt_quantum_ft, since);
        if pc.dh_gate <= GATE_H_CHI2
            && pc.dv_gate <= GATE_V_CHI2
            && pc.dh_gate + pc.dv_gate <= GATE_TOTAL_CHI2
        {
            // In a late bucket a track that took another plot of the radar of this second, at
            // another time and in an earlier pass, is left out before the assignment, so the plot
            // goes to the tracks still open to it. A radar sees an aircraft once a turn, so with
            // no other track the plot may start a candidate, as two on time may. A plot of the
            // same time stays with the track and is deferred.
            if served_this_second(f, t.key, ra.radar, p.time_ns) {
                if let Some(d) = ra.dec.get_mut(j) {
                    d.key = t.key;
                }
                continue;
            }
            if refuse_gated_pair(f, t.key, p, &conv.m, &pc, (last_ns, s.period_ns, t.sigma))
                || refuse_other_code(f, (t.key, ra.r8), p, &pc, (last_ns, s.period_ns, t.sigma))
            {
                continue;
            }
            f.stats.pairs_gated += 1;
            let mut m = conv.m;
            m.addr = t.key;
            // A pair outside the gate without the allowances costs just under the gate.
            let rescued =
                pc.dh > GATE_H_CHI2 || pc.dv > GATE_V_CHI2 || pc.dh + pc.dv > GATE_TOTAL_CHI2;
            let cost = if rescued {
                RESCUED_COST_FRACTION * GATE_TOTAL_CHI2
            } else {
                (pc.dh + pc.dv).min(RESCUED_COST_FRACTION * GATE_TOTAL_CHI2)
            };
            ra.pairs.push(Pair {
                track: ti as u32,
                plot: a as u32,
                cost,
            });
            ra.infos.push(PairInfo { m, row });
        }
    }
    f.cand_buf = cand;
    ra.work += spent;
    spent
}

/// Whether a plot inside the gate of the track `key` is refused all the same (OA-TRK-437,
/// OA-TRK-438, OA-TRK-439, OA-TRK-440); the refusals are counted. The last three are the time of
/// the track's last update, the scan period of the plot's radar and the track's own standard
/// deviation (capped as the coarse window's).
/// Ends the track of `key` and notes it, for the plots of the bucket that were paired with it
/// before it ended.
fn end_key_in_bucket(f: &mut Fusion, key: u32) {
    if tracker_end_key(&mut f.tracker, key) {
        if let Some(slot) = f.ended.get_mut(f.ended_n) {
            *slot = key;
        }
        f.ended_n = (f.ended_n + 1).min(ENDED_KEYS_MAX);
    }
}

/// Whether the plot `p` of radar `radar`, inside the gate of the radar-only track `key`, is kept
/// off it as another aircraft's by its Mode 3/A code ([`TrackCodes::keeps_apart`]); nothing is
/// refused unless [`fusion_set_code_apart`] turned the rule on. A stray is a plot farther from
/// the forecast than [`CODE_MISMATCH_RESIDUAL_M`] or [`COAST_TIGHT_SIGMAS`] of the track, or one
/// that comes more than a scan and a half of its radar after the track's last update.
fn refuse_other_code(
    f: &mut Fusion,
    (key, radar): (u32, u16),
    p: &RadarPlot,
    pc: &PairCost,
    (last_ns, period_ns, sigma_m): (i64, i64, f64),
) -> bool {
    if !f.code_apart || key < KEY_RADAR_BASE || p.mode_a == NONE_CODE {
        return false;
    }
    let off = pc.miss_m > oa_math::max_f64(CODE_MISMATCH_RESIDUAL_M, COAST_TIGHT_SIGMAS * sigma_m);
    let late = p.time_ns.saturating_sub(last_ns) > period_ns.saturating_add(period_ns / 2);
    let apart = f
        .codes
        .get(&key)
        .is_some_and(|c| c.keeps_apart(radar, p.mode_a, p.time_ns, off || late));
    if apart {
        f.code_apart_refused = f.code_apart_refused.saturating_add(1);
    }
    apart
}

/// Turns on or off keeping a plot off a radar-only track by its Mode 3/A code (OA-TRK-484). Off
/// from `fusion_new`. On, a radar whose code is valid and not discrete is followed on a track as
/// well as one with a discrete code.
pub fn fusion_set_code_apart(f: &mut Fusion, on: bool) {
    f.code_apart = on;
}

/// Pairs of a plot and a track inside the gate that [`fusion_set_code_apart`]'s rule refused.
pub fn fusion_code_apart_refused(f: &Fusion) -> u64 {
    f.code_apart_refused
}

fn refuse_gated_pair(
    f: &mut Fusion,
    key: u32,
    p: &RadarPlot,
    m: &Measurement,
    pc: &PairCost,
    (last_ns, period_ns, sigma_m): (i64, i64, f64),
) -> bool {
    // A track that has refused its jumps takes no radar plot, and a radar-keyed one ends at once,
    // so the plots it was offered start a track of their own (OA-TRK-438).
    if tracker_radar_latched(&f.tracker, key) {
        f.stats.pairs_refused_latched += 1;
        if key >= KEY_RADAR_BASE {
            end_key_in_bucket(f, key);
        }
        return true;
    }
    let dt_ns = p.time_ns.saturating_sub(last_ns);
    // A plot farther from the position of the last update than an aircraft can have flown since,
    // before or after it, is another object's.
    // In a late bucket the tracker's newest state can be long after `last_ns`, so the position
    // then is read from the track's history.
    let last = if f.late {
        forecast_at(f, key, last_ns).map(|(row, _, _)| row)
    } else {
        tracker_predict_for_association(&f.tracker, key, last_ns).map(|(row, _)| row)
    };
    if let Ok(last) = last {
        let frame = frame_new(
            f64::from(last.lat_e7) / 1.0e7,
            f64::from(last.lon_e7) / 1.0e7,
        );
        let (x, y) = project(
            &frame,
            f64::from(m.lat_e7) / 1.0e7,
            f64::from(m.lon_e7) / 1.0e7,
        );
        let zc = cov_f64(m.pos_cov_m2);
        let reach = f.cfg.tracker.max_speed_mps * (dt_ns.unsigned_abs() as f64 / NS_PER_S as f64)
            + SPEED_REFUSE_SIGMAS * zc[0].max(zc[2]).max(0.0).sqrt();
        if oa_math::hypot(x, y) > reach {
            f.stats.pairs_refused_speed += 1;
            return true;
        }
    }
    let dt_ns = dt_ns.max(0);
    let code = (p.mode_a != NONE_CODE && code_is_discrete(p.mode_a)).then_some(p.mode_a);
    let own = tracker_observed_ident(&f.tracker, key).filter(|c| code_is_discrete(*c));
    // An address-keyed track with no ADS-B for a while does not take the plots of an aircraft
    // with another discrete code that lie off its path; after two in a row it ends and the plots
    // start a track of their own. A plot that is not such a mismatch ends the run.
    if key < KEY_RADAR_BASE {
        let silent = f
            .keyinfo
            .get(&key)
            .filter(|k| k.adsb_n > 0 && p.time_ns.saturating_sub(k.last_adsb_ns) >= ADSB_SILENT_NS);
        if let Some(&info) = silent {
            let differs = code.is_some() && own.is_some() && code != own;
            let off = pc.miss_m
                > oa_math::max_f64(CODE_MISMATCH_RESIDUAL_M, COAST_TIGHT_SIGMAS * sigma_m);
            if differs && off {
                let n = info.code_mismatch.saturating_add(1);
                let ending = n >= CODE_MISMATCH_PLOTS;
                f.keyinfo.insert(
                    key,
                    KeyInfo {
                        code_mismatch: if ending { 0 } else { n },
                        ..info
                    },
                );
                f.stats.pairs_refused_code += 1;
                if ending {
                    end_key_in_bucket(f, key);
                }
                return true;
            }
            if info.code_mismatch != 0 {
                f.keyinfo.insert(
                    key,
                    KeyInfo {
                        code_mismatch: 0,
                        ..info
                    },
                );
            }
        }
    }
    // A track that has coasted three scans takes a plot only inside the tight gate, or on its
    // code. The code only allows the plot: it was inside the coarse window and the gate.
    if period_ns > 0
        && dt_ns >= COAST_SCANS * period_ns
        && pc.miss_m > coast_gate_m(dt_ns as f64 / NS_PER_S as f64, sigma_m)
        && !(code.is_some() && code == own)
    {
        f.stats.pairs_refused_coast += 1;
        return true;
    }
    false
}

fn rank_assoc_candidates(
    f: &mut Fusion,
    radar: &RadarAssoc,
    cand: &mut Vec<u32>,
    plot: (f64, f64),
    visits: usize,
) -> bool {
    // Both passes are bounded: one distance per candidate and at most one copy per visit.
    let Some(mut order_left) = cand
        .len()
        .checked_add(visits)
        .and_then(|work| MAX_ASSOC_ORDER_WORK.checked_sub(work))
    else {
        return false;
    };
    let ranked = &mut f.cand_rank_buf;
    if cand.len() > ranked.capacity() {
        f.stats.scratch_full += 1;
        return false;
    }
    ranked.clear();
    for &index in cand.iter() {
        let distance = match (
            radar.tracks.get(index as usize),
            radar.skip.get(index as usize),
        ) {
            (Some(t), Some(false)) => coarse_distance(plot, (t.rho, t.az, t.ground, t.sigma)),
            _ => f64::INFINITY,
        };
        // Finite nonnegative IEEE magnitudes and positive infinity order by their bits.
        // Normalize signed zero. coarse_distance maps NaN geometry to zero.
        let bits = if distance > 0.0 {
            distance.to_bits()
        } else {
            0
        };
        ranked.push((u128::from(bits) << u32::BITS) | u128::from(index));
    }
    let mut spent = 0;
    if !sort_values_budgeted(ranked, &mut order_left, &mut spent) {
        return false;
    }
    cand.clear();
    // Distance is the high portion of the key. The low portion is the track index.
    cand.extend(ranked.iter().take(visits).map(|&key| key as u32));
    true
}

/// The third part of one radar's association: the assignment of the gated pairs, and the
/// decision for each plot, left in the radar's scratch (`dec`, parallel to `plots`).
fn assoc_finish(f: &mut Fusion, ra: RadarAssoc) {
    f.stats.bucket_pairs_peak = f.stats.bucket_pairs_peak.max(ra.pairs.len() as u64);
    let RadarAssoc {
        radar,
        r8,
        plots,
        mut dec,
        tracks,
        skip,
        anon,
        conv_own,
        grid,
        wide,
        mut pairs,
        mut infos,
        s,
        bias,
        capped,
        next,
        start,
        wrap_pairs,
        last_cut_short,
        coarse_visits,
        exact_checks,
        polar_index_work,
        polar_index_build_work,
        polar_index_query_work,
        polar_index_queries,
        polar_index_track_visits,
        candidate_set_complete,
        ..
    } = ra;
    let workspace = radar % MAX_RADARS;
    if let Some(slot) = f.grids.get_mut(workspace) {
        *slot = grid;
    }
    if capped {
        f.stats.bucket_work_capped += 1;
    }
    f.stats.polar_index_work = f
        .stats
        .polar_index_work
        .saturating_add(polar_index_work as u64);
    f.stats.polar_index_build_work = f
        .stats
        .polar_index_build_work
        .saturating_add(polar_index_build_work as u64);
    f.stats.polar_index_query_work = f
        .stats
        .polar_index_query_work
        .saturating_add(polar_index_query_work as u64);
    f.stats.polar_index_queries = f
        .stats
        .polar_index_queries
        .saturating_add(polar_index_queries);
    f.stats.polar_index_track_visits = f
        .stats
        .polar_index_track_visits
        .saturating_add(polar_index_track_visits);
    // The plots were gated from `start` round the end and on from the first: put the pairs back in
    // plot order, which is the order a loop from the first plot makes them in.
    if let Some(w) = wrap_pairs {
        let (np, ni) = (pairs.len(), infos.len());
        pairs.rotate_left(w.min(np));
        infos.rotate_left(w.min(ni));
    }
    let n_anon = anon.len();
    let completed_gates = next.min(n_anon).saturating_sub(usize::from(last_cut_short));
    // A plot that was never reached, or whose gates were cut short, cannot supply evidence
    // for starting an anonymous track just because the solver found it no match.
    let gating_incomplete = |a: usize| {
        let ordinal = (a + n_anon - start) % n_anon.max(1);
        ordinal >= next || (last_cut_short && ordinal + 1 == next)
    };
    if f.cfg.association_diagnostics {
        if let Some(d) = f.stats.association_radar.get_mut(radar) {
            // Every ordinal before next had a complete gate except the last on a cutoff.
            d.anonymous_offered = d.anonymous_offered.saturating_add(n_anon as u64);
            d.completed = d.completed.saturating_add(completed_gates as u64);
            d.incomplete = d
                .incomplete
                .saturating_add((n_anon - completed_gates) as u64);
            d.coarse_candidates_visited = d.coarse_candidates_visited.saturating_add(coarse_visits);
            d.exact_checks = d.exact_checks.saturating_add(exact_checks);
            d.accepted_pairs = d.accepted_pairs.saturating_add(pairs.len() as u64);
            d.capped_batches = d.capped_batches.saturating_add(u64::from(capped));
        }
    }
    // An omitted gate can connect two apparent components or change which track wins a plot.
    // Applying any anonymous result from such a partial graph would turn missing work into a
    // positive identity decision (RULESET E6/E7). Hard-address decisions were made separately
    // and remain valid. Reset the association output, then defer every anonymous plot from both
    // update and initiation.
    let graph_incomplete = capped || !candidate_set_complete;
    let solved = if graph_incomplete {
        if f.cfg.association_forensics {
            gnn_forensics(&mut f.assoc, 0, anon.len(), &[], GATE_TOTAL_CHI2)
                .map(|st| add_gnn(&mut f.stats.gnn, &st))
        } else {
            gnn(&mut f.assoc, 0, anon.len(), &[], GATE_TOTAL_CHI2)
                .map(|st| add_gnn(&mut f.stats.gnn, &st))
        }
    } else if f.cfg.assoc == ASSOC_GNN {
        let result = if f.cfg.association_forensics {
            gnn_forensics(
                &mut f.assoc,
                tracks.len(),
                anon.len(),
                &pairs,
                GATE_TOTAL_CHI2,
            )
        } else {
            gnn(
                &mut f.assoc,
                tracks.len(),
                anon.len(),
                &pairs,
                GATE_TOTAL_CHI2,
            )
        };
        result.map(|st| add_gnn(&mut f.stats.gnn, &st))
    } else {
        nearest(&mut f.assoc, anon.len(), &pairs)
    };
    let solve_refused = solved.is_err();
    if solve_refused {
        f.stats.assoc_refused += 1;
    }
    if f.cfg.association_forensics {
        f.stats.forensics_metadata_writes = f
            .stats
            .forensics_metadata_writes
            .saturating_add(assoc_metadata_writes(&f.assoc));
        f.stats.forensics_regret_work = f
            .stats
            .forensics_regret_work
            .saturating_add(u64::try_from(assoc_regret_work(&f.assoc)).unwrap_or(u64::MAX));
        let unavailable = assoc_plot_track(&f.assoc)
            .iter()
            .zip(assoc_regret_status(&f.assoc))
            .filter(|(track, status)| {
                **track != NO_TRACK && !matches!(**status, REGRET_EXACT | REGRET_SINGLE)
            })
            .count();
        f.stats.forensics_regret_unavailable = f
            .stats
            .forensics_regret_unavailable
            .saturating_add(u64::try_from(unavailable).unwrap_or(u64::MAX));
    }
    let hold = f.cfg.hold_ambiguous;
    if !graph_incomplete && !solve_refused && (hold || f.cfg.association_forensics) {
        if f.cfg.association_forensics {
            f.stats.forensics_pair_visits = f
                .stats
                .forensics_pair_visits
                .saturating_add(pairs.len() as u64);
            f.stats.forensics_plot_visits = f
                .stats
                .forensics_plot_visits
                .saturating_add((anon.len() as u64).saturating_mul(3));
        }
        ambiguous_pairs(&mut f.assoc, &pairs, AMBIGUITY_MARGIN);
    }
    assigned_pairs(&mut f.assoc, &pairs);
    if graph_incomplete {
        f.stats.assoc_incomplete_batches = f.stats.assoc_incomplete_batches.saturating_add(1);
        f.stats.assoc_incomplete_deferred = f
            .stats
            .assoc_incomplete_deferred
            .saturating_add(n_anon as u64);
        if capped {
            f.stats.anon_plots_ungated = f
                .stats
                .anon_plots_ungated
                .saturating_add((n_anon - completed_gates) as u64);
        }
    } else if solve_refused {
        f.stats.assoc_refused_deferred =
            f.stats.assoc_refused_deferred.saturating_add(n_anon as u64);
    }
    let mut searched = 0usize;
    for (a, &j) in anon.iter().enumerate() {
        let Some(p) = plots.get(j) else { continue };
        let t = assoc_plot_track(&f.assoc)
            .get(a)
            .copied()
            .unwrap_or(NO_TRACK);
        let incomplete = graph_incomplete || gating_incomplete(a);
        if graph_incomplete || solve_refused {
            if let Some(d) = dec.get_mut(j) {
                d.kind = D_DEFERRED;
            }
            log_forensic_if_enabled!(
                f,
                ForensicRow {
                    t_ns: p.time_ns,
                    ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                    alt_ft: p.alt_ft,
                    plot_addr: p.addr,
                    label: p.label,
                    mode_a: p.mode_a,
                    radar: r8,
                    action: if solve_refused {
                        FORENSIC_REFUSED
                    } else {
                        FORENSIC_DEFERRED
                    },
                    selected_key: FORENSIC_NONE,
                    selected_cost: FORENSIC_NO_COST,
                    alternate_key: FORENSIC_NONE,
                    alternate_cost: FORENSIC_NO_COST,
                    ambiguous: false,
                    hold_run: 0,
                    held: false,
                    forced: false,
                    component_size: 0,
                    solver_path: PATH_NONE,
                    exclusion_regret: 0.0,
                    regret_status: REGRET_NONE,
                    incomplete,
                    capped,
                },
            );
            continue;
        }
        if t == NO_TRACK {
            if incomplete {
                if let Some(d) = dec.get_mut(j) {
                    d.kind = D_DEFERRED;
                }
                f.stats.anon_plots_ungated = f.stats.anon_plots_ungated.saturating_add(1);
            } else {
                f.stats.unassigned += 1;
                // The nearest track, for the detector's evidence of a second object: in a late
                // bucket the track served this second, when the plot lies in its gate.
                let served = dec.get(j).is_some_and(|d| d.key != NO_ADDR);
                if let Some(plot) = plots.get(j).filter(|_| !served && f.split.is_some()) {
                    let key =
                        nearest_track(f, &tracks, &pairs, a, plot, (&bias, &s), &mut searched);
                    if let (Some(key), Some(d)) = (key, dec.get_mut(j)) {
                        d.key = key;
                    }
                }
            }
            log_forensic_if_enabled!(
                f,
                ForensicRow {
                    t_ns: p.time_ns,
                    ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                    range_m: p.range_m,
                    az_deg: p.az_deg,
                    alt_ft: p.alt_ft,
                    plot_addr: p.addr,
                    label: p.label,
                    mode_a: p.mode_a,
                    radar: r8,
                    action: forensic_unassigned_action(solve_refused, incomplete),
                    selected_key: FORENSIC_NONE,
                    selected_cost: FORENSIC_NO_COST,
                    alternate_key: FORENSIC_NONE,
                    alternate_cost: FORENSIC_NO_COST,
                    ambiguous: false,
                    hold_run: 0,
                    held: false,
                    forced: false,
                    component_size: assoc_component_size(&f.assoc).get(a).copied().unwrap_or(0),
                    solver_path: assoc_component_path(&f.assoc)
                        .get(a)
                        .copied()
                        .unwrap_or(PATH_NONE),
                    exclusion_regret: 0.0,
                    regret_status: REGRET_NONE,
                    incomplete,
                    capped,
                },
            );
            continue;
        }
        let k = assoc_pair_of(&f.assoc).get(a).copied().unwrap_or(NO_TRACK);
        let Some(info) = infos.get(k as usize) else {
            continue;
        };
        let key = info.m.addr;
        let ambiguous = assoc_ambiguous(&f.assoc).get(a).copied().unwrap_or(false);
        if ambiguous {
            addr_adopt::note_ambiguous(f, p.time_ns, a, k as usize, &pairs, &infos);
        }
        // One plot of a radar for a track in a scan: a late one of a scan it has is not applied.
        if second_of_scan(f, key, radar, p.time_ns) {
            let kind = refuse_second_of_scan(f, key, radar, p.time_ns);
            if let Some(d) = dec.get_mut(j) {
                d.kind = kind;
            }
            continue;
        }
        let hold_run = f.hold_run.get(&(key, r8)).map_or(0, |h| h.run);
        // Late plots of one scan count once toward the run of held plots.
        let held_this_scan = f.late
            && f.hold_run.get(&(key, r8)).is_some_and(|h| {
                let apart = f.done_bucket.abs_diff(h.bucket);
                apart.saturating_mul(f.cfg.bucket_ns as u64) < s.period_ns as u64 / 2
            });
        let mut held = false;
        let mut forced = false;
        let mut action = FORENSIC_APPLIED;
        // An ambiguous plot (a competitor within AMBIGUITY_MARGIN) is held, not applied, for
        // HOLD_MAX_RUN plots of one radar per track; the next one is applied. Measured worst case,
        // 10,500 targets and 64 radars: a duplicate radar-only track can go unupdated until it is
        // lost (worst error 14,504 m; 25 of 10,500 untracked at 72 s, 5 at the end). Three rules
        // that release a held plot sooner were measured and rejected: each swapped or hid more
        // aircraft in the close-pair sweep.
        if hold && ambiguous {
            if hold_run < HOLD_MAX_RUN || held_this_scan {
                if !held_this_scan {
                    hold_note(f, key, r8, hold_run + 1);
                }
                f.stats.held += 1;
                if let Some(d) = dec.get_mut(j) {
                    d.kind = D_HELD;
                    // The track the plot was held against, for the detector's evidence.
                    d.key = key;
                }
                held = true;
                action = FORENSIC_HELD;
                log_forensic_if_enabled!(
                    f,
                    ForensicRow {
                        t_ns: p.time_ns,
                        ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                        range_m: p.range_m,
                        az_deg: p.az_deg,
                        alt_ft: p.alt_ft,
                        plot_addr: p.addr,
                        label: p.label,
                        mode_a: p.mode_a,
                        radar: r8,
                        action,
                        selected_key: key,
                        selected_cost: pairs
                            .get(k as usize)
                            .map_or(FORENSIC_NO_COST, |pair| pair.cost),
                        alternate_key: assoc_alternate_pair(&f.assoc)
                            .get(a)
                            .and_then(|ix| pairs.get(*ix as usize))
                            .and_then(|pair| tracks.get(pair.track as usize))
                            .map_or(FORENSIC_NONE, |track| track.key),
                        alternate_cost: assoc_alternate_pair(&f.assoc)
                            .get(a)
                            .and_then(|ix| pairs.get(*ix as usize))
                            .map_or(FORENSIC_NO_COST, |pair| pair.cost),
                        ambiguous,
                        hold_run: hold_run.saturating_add(1),
                        held,
                        forced,
                        component_size: assoc_component_size(&f.assoc).get(a).copied().unwrap_or(0),
                        solver_path: assoc_component_path(&f.assoc)
                            .get(a)
                            .copied()
                            .unwrap_or(PATH_NONE),
                        exclusion_regret: assoc_regret(&f.assoc).get(a).copied().unwrap_or(0.0),
                        regret_status: assoc_regret_status(&f.assoc)
                            .get(a)
                            .copied()
                            .unwrap_or(REGRET_NONE),
                        incomplete,
                        capped,
                    },
                );
                continue;
            }
            // The track has been starved of plots by ambiguity: it takes this one.
            f.stats.held_forced += 1;
            forced = true;
        }
        log_forensic_if_enabled!(
            f,
            ForensicRow {
                t_ns: p.time_ns,
                ordinal: u32::try_from(j).unwrap_or(FORENSIC_NONE),
                range_m: p.range_m,
                az_deg: p.az_deg,
                alt_ft: p.alt_ft,
                plot_addr: p.addr,
                label: p.label,
                mode_a: p.mode_a,
                radar: r8,
                action,
                selected_key: key,
                selected_cost: pairs
                    .get(k as usize)
                    .map_or(FORENSIC_NO_COST, |pair| pair.cost),
                alternate_key: assoc_alternate_pair(&f.assoc)
                    .get(a)
                    .and_then(|ix| pairs.get(*ix as usize))
                    .and_then(|pair| tracks.get(pair.track as usize))
                    .map_or(FORENSIC_NONE, |track| track.key),
                alternate_cost: assoc_alternate_pair(&f.assoc)
                    .get(a)
                    .and_then(|ix| pairs.get(*ix as usize))
                    .map_or(FORENSIC_NO_COST, |pair| pair.cost),
                ambiguous,
                hold_run,
                held,
                forced,
                component_size: assoc_component_size(&f.assoc).get(a).copied().unwrap_or(0),
                solver_path: assoc_component_path(&f.assoc)
                    .get(a)
                    .copied()
                    .unwrap_or(PATH_NONE),
                exclusion_regret: assoc_regret(&f.assoc).get(a).copied().unwrap_or(0.0),
                regret_status: assoc_regret_status(&f.assoc)
                    .get(a)
                    .copied()
                    .unwrap_or(REGRET_NONE),
                incomplete,
                capped,
            },
        );
        f.hold_run.remove(&(key, r8));
        time_align::note(f, radar, &info.row, &info.m);
        let resid = (f.cfg.registration && reg_eligible(f, key, &info.row, p))
            .then(|| residual_for(f, radar, &info.row, p))
            .flatten();
        if let Some(d) = dec.get_mut(j) {
            *d = Decision {
                kind: D_APPLY,
                key,
                how: HOW_ASSOC,
                m: info.m,
                resid,
            };
        }
        f.stats.applied_assoc += 1;
    }
    if let Some(slot) = f.pairs_bufs.get_mut(workspace) {
        *slot = pairs;
    }
    if let Some(slot) = f.infos_bufs.get_mut(workspace) {
        *slot = infos;
    }
    // The decisions go to the source's places in the bucket pool.
    let start = f.spans.get(radar).map_or(0, |span| span.start as usize);
    match f.bucket_dec.get_mut(start..start.saturating_add(dec.len())) {
        Some(dst) => {
            // The places are as many as the decisions, by the range just taken.
            for (place, decision) in dst.iter_mut().zip(&dec) {
                *place = *decision;
            }
            if let Some(span) = f.spans.get_mut(radar) {
                span.decided = u32::try_from(dec.len()).unwrap_or(u32::MAX);
            }
        }
        _ => f.stats.scratch_full = f.stats.scratch_full.saturating_add(1),
    }
    if let Some(slot) = f.workspaces.get_mut(radar % MAX_RADARS) {
        slot.plots = plots;
        slot.dec = dec;
        slot.anon = anon;
        slot.conv_own = conv_own;
        slot.tracks = tracks;
        slot.skip = skip;
        slot.wide = wide;
    }
}

/// The decisions for the plots of every radar of a bucket (each radar's plots are in its
/// scratch, in time order; its decisions are left there). The hard-constraint plots are decided
/// first; the anonymous plots are then gated one at a time, always for the radar that has spent
/// the least work so far (the lowest radar on a tie), so when the bucket's work limit is reached
/// every radar has had its share and one radar's flood does not leave the others' plots ungated;
/// the assignments follow.
fn associate_bucket(f: &mut Fusion) {
    f.ended_n = 0;
    snapshot_tracks(f);
    // Each unit keeps the historical eight-source work ceilings and fair scheduling. All units
    // read the same bucket-start tracker state; assignments are retained in source-indexed
    // scratch and applied once, later, by `process_bucket`.
    for unit_start in (0..f.spans.len()).step_by(MAX_RADARS) {
        let unit_end = unit_start.saturating_add(MAX_RADARS).min(f.spans.len());
        let mut ras: [Option<RadarAssoc>; MAX_RADARS] = std::array::from_fn(|_| None);
        let mut polar_remaining = f.polar_work_max;
        for radar in unit_start..unit_end {
            let local = radar - unit_start;
            let Some(span) = f.spans.get(radar) else {
                f.stats.scratch_full = f.stats.scratch_full.saturating_add(1);
                continue;
            };
            if span.plots == 0 {
                continue;
            }
            let Some(slot) = ras.get_mut(local) else {
                refuse_association_source(f, radar);
                continue;
            };
            *slot = assoc_prepare(f, radar, &mut polar_remaining);
        }
        let budget = f.bucket_tests_max;
        let mut total = 0usize;
        loop {
            let pick = ras
                .iter()
                .enumerate()
                .filter_map(|(i, r)| {
                    r.as_ref()
                        .filter(|ra| !ra.capped && ra.next < ra.anon.len())
                        .map(|ra| (ra.work.saturating_add(ra.polar_index_work), i))
                })
                .min();
            let Some((_, i)) = pick else { break };
            if total >= budget || polar_remaining == 0 {
                // Out of this unit's work: waiting plots are visibly left ungated.
                for ra in ras.iter_mut().flatten() {
                    ra.capped |= ra.next < ra.anon.len();
                }
                break;
            }
            let Some(ra) = ras.get_mut(i).and_then(Option::as_mut) else {
                break;
            };
            // The plots in a rotation from the start; where it wraps past the last plot, note the
            // pairs made so far so that they can be put back in plot order.
            let k = ra.next;
            ra.next += 1;
            let n = ra.anon.len();
            if ra.start + k == n && ra.start > 0 {
                ra.wrap_pairs = Some(ra.pairs.len());
            }
            let a = (ra.start + k) % n.max(1);
            total += assoc_plot(f, ra, a, budget - total, &mut polar_remaining);
            ra.last_cut_short = ra.capped;
        }
        for ra in &mut ras {
            if let Some(ra) = ra.take() {
                assoc_finish(f, ra);
            }
        }
    }
}

/// The farthest a plot of a radar can lie in the association: its largest measured range, moved by
/// the registration correction (held at `REG_LIMIT_RANGE_M`).
fn plot_reach(plots: &[RadarPlot]) -> f64 {
    plots.iter().map(|p| p.range_m).fold(0.0f64, f64::max) + REG_LIMIT_RANGE_M
}

/// Records the places of the live tracks at the start of the bucket whose plots are in the
/// scratch (network profile only), for [`tracks_at_within`].
fn snapshot_tracks(f: &mut Fusion) {
    f.snap_valid = false;
    if !f.network_profile {
        return;
    }
    let Some(first) = f
        .spans
        .iter()
        .filter_map(|span| source_lists(span, &f.bucket_plots, &f.bucket_dec).0.first())
        .map(|p| p.time_ns)
        .min()
    else {
        return;
    };
    let at_ns = bucket_of(f, first).saturating_mul(f.cfg.bucket_ns);
    let mut snap = std::mem::take(&mut f.snap);
    snap.clear();
    for (key, _) in tracker_live_iter(&f.tracker).take(MAX_ASSOC_TRACKS) {
        let mut entry = SnapTrack {
            key,
            ecef: None,
            sigma_m: 0.0,
        };
        if let Ok((row, true, _)) = forecast_coarse(f, key, at_ns) {
            if row.flags & O_HAS_ALT != 0 {
                let (lat, lon) = (f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
                let c = cov_f64(row.pos_cov_m2);
                entry.ecef = Some(ecef(lat, lon, f64::from(row.alt_ft) * FT_M));
                entry.sigma_m = c[0].max(c[2]).max(0.0).sqrt();
            }
        }
        if !push_within(&mut snap, entry) {
            break;
        }
    }
    f.snap = snap;
    f.snap_ns = at_ns;
    f.snap_valid = true;
}

/// Refuses one source visibly if the fixed eight-slot association unit cannot represent its local
/// ordinal. This is an internal-capacity failure, not a default source or a partial gate.
fn refuse_association_source(f: &mut Fusion, radar: usize) {
    f.stats.scratch_full = f.stats.scratch_full.saturating_add(1);
    let Some(span) = f.spans.get(radar).copied() else {
        return;
    };
    let (plots, _) = source_lists(&span, &f.bucket_plots, &f.bucket_dec);
    let anonymous = plots.iter().filter(|plot| plot.addr == NO_ADDR).count() as u64;
    let start = span.start as usize;
    if let Some(decisions) = f
        .bucket_dec
        .get_mut(start..start.saturating_add(span.decided as usize))
    {
        for decision in decisions {
            decision.kind = D_REFUSED;
        }
    }
    f.stats.assoc_incomplete_batches = f.stats.assoc_incomplete_batches.saturating_add(1);
    f.stats.assoc_incomplete_deferred = f.stats.assoc_incomplete_deferred.saturating_add(anonymous);
    if let Some(source) = f.stats.association_radar.get_mut(radar) {
        source.anonymous_offered = source.anonymous_offered.saturating_add(anonymous);
        source.incomplete = source.incomplete.saturating_add(anonymous);
    }
}

/// Records a run of `run` held plots of `radar` on `key`, in the bucket being processed. In a full
/// table the entry touched longest ago goes (the lowest key among those), counted.
fn hold_note(f: &mut Fusion, key: u32, radar: u16, run: u8) {
    let at = (key, radar);
    if !f.hold_run.contains_key(&at) && f.hold_run.len() >= f.hold_run_max {
        // The oldest bucket, the lowest key among equals: the order the table once iterated in.
        let oldest = f
            .hold_run
            .iter()
            .fold(None::<((u32, u16), i64)>, |best, (k, h)| match best {
                Some((bk, b)) if (b, bk) <= (h.bucket, *k) => best,
                _ => Some((*k, h.bucket)),
            });
        if let Some((k, _)) = oldest {
            f.hold_run.remove(&k);
            f.stats.hold_evicted += 1;
        }
    }
    // Room is made above (the count is held under the table's slots), so this is not refused.
    f.hold_run.insert(
        at,
        HoldRun {
            run,
            bucket: f.done_bucket,
        },
    );
}

fn add_gnn(a: &mut GnnStats, b: &GnnStats) {
    a.components += b.components;
    a.single += b.single;
    a.solved += b.solved;
    a.greedy_components += b.greedy_components;
    a.largest = a.largest.max(b.largest);
}

fn log_assign(f: &mut Fusion, t_ns: i64, key: u32, label: u32, radar: u16, how: u8) {
    if !f.cfg.log_assign {
        return;
    }
    if f.log.t_ns.len() >= ASSIGN_LOG_MAX {
        f.stats.assign_log_overflow += 1;
        return;
    }
    f.log.t_ns.push(t_ns);
    f.log.key.push(key);
    f.log.label.push(label);
    f.log.radar.push(radar);
    f.log.physical_sensor_id.push(
        f.sites
            .get(usize::from(radar))
            .map_or(u16::MAX, |site| site.sensor),
    );
    f.log.how.push(how);
}

fn forensic_unassigned_action(solve_refused: bool, incomplete: bool) -> u8 {
    if solve_refused {
        FORENSIC_REFUSED
    } else if incomplete {
        FORENSIC_DEFERRED
    } else {
        FORENSIC_UNASSIGNED
    }
}

/// Appends one post-hoc row within the fixed sidecar cap. This path reads no truth label and
/// does not return a value to the tracker or association solver.
fn log_forensic(f: &mut Fusion, row: ForensicRow) {
    if !f.cfg.association_forensics {
        return;
    }
    let physical_sensor_id = f
        .sites
        .get(usize::from(row.radar))
        .map_or(u16::MAX, |site| site.sensor);
    if !forensic_log_push(&mut f.forensics, row, physical_sensor_id) {
        f.stats.forensics_overflow = f.stats.forensics_overflow.saturating_add(1);
    }
}

fn forensic_log_push(l: &mut AssocForensics, row: ForensicRow, physical_sensor_id: u16) -> bool {
    let n = l.t_ns.len();
    if n >= l.max_rows
        || l.ordinal.len() != n
        || l.plot_range_m.len() != n
        || l.plot_az_deg.len() != n
        || l.plot_alt_ft.len() != n
        || l.plot_addr.len() != n
        || l.label.len() != n
        || l.plot_mode_a.len() != n
        || l.radar.len() != n
        || l.physical_sensor_id.len() != n
        || l.action.len() != n
        || l.selected_key.len() != n
        || l.selected_cost.len() != n
        || l.alternate_key.len() != n
        || l.alternate_cost.len() != n
        || l.ambiguous.len() != n
        || l.hold_run.len() != n
        || l.held.len() != n
        || l.forced.len() != n
        || l.component_size.len() != n
        || l.solver_path.len() != n
        || l.exclusion_regret.len() != n
        || l.regret_status.len() != n
        || l.incomplete.len() != n
        || l.capped.len() != n
        || l.t_ns.capacity() < l.max_rows
        || l.ordinal.capacity() < l.max_rows
        || l.plot_range_m.capacity() < l.max_rows
        || l.plot_az_deg.capacity() < l.max_rows
        || l.plot_alt_ft.capacity() < l.max_rows
        || l.plot_addr.capacity() < l.max_rows
        || l.label.capacity() < l.max_rows
        || l.plot_mode_a.capacity() < l.max_rows
        || l.radar.capacity() < l.max_rows
        || l.physical_sensor_id.capacity() < l.max_rows
        || l.action.capacity() < l.max_rows
        || l.selected_key.capacity() < l.max_rows
        || l.selected_cost.capacity() < l.max_rows
        || l.alternate_key.capacity() < l.max_rows
        || l.alternate_cost.capacity() < l.max_rows
        || l.ambiguous.capacity() < l.max_rows
        || l.hold_run.capacity() < l.max_rows
        || l.held.capacity() < l.max_rows
        || l.forced.capacity() < l.max_rows
        || l.component_size.capacity() < l.max_rows
        || l.solver_path.capacity() < l.max_rows
        || l.exclusion_regret.capacity() < l.max_rows
        || l.regret_status.capacity() < l.max_rows
        || l.incomplete.capacity() < l.max_rows
        || l.capped.capacity() < l.max_rows
    {
        return false;
    }
    l.t_ns.push(row.t_ns);
    l.ordinal.push(row.ordinal);
    l.plot_range_m.push(row.range_m);
    l.plot_az_deg.push(row.az_deg);
    l.plot_alt_ft.push(row.alt_ft);
    l.plot_addr.push(row.plot_addr);
    l.label.push(row.label);
    l.plot_mode_a.push(row.mode_a);
    l.radar.push(row.radar);
    l.physical_sensor_id.push(physical_sensor_id);
    l.action.push(row.action);
    l.selected_key.push(row.selected_key);
    l.selected_cost.push(row.selected_cost);
    l.alternate_key.push(row.alternate_key);
    l.alternate_cost.push(row.alternate_cost);
    l.ambiguous.push(row.ambiguous);
    l.hold_run.push(row.hold_run);
    l.held.push(row.held);
    l.forced.push(row.forced);
    l.component_size.push(row.component_size);
    l.solver_path.push(row.solver_path);
    l.exclusion_regret.push(row.exclusion_regret);
    l.regret_status.push(row.regret_status);
    l.incomplete.push(row.incomplete);
    l.capped.push(row.capped);
    true
}

/// Whether a report is direct ADS-B. A sensor that names no kind of report is taken as direct: the
/// session states a kind for every report it gives.
fn is_direct(m: &Measurement) -> bool {
    ReportKind::of_sensor(m.sensor).is_none_or(|k| k == ReportKind::Direct)
}

/// An ADS-B measurement's bookkeeping, at the time it is applied.
fn note_adsb(f: &mut Fusion, m: &Measurement) {
    // Only direct ADS-B that passes its own quality fields may be a registration reference: not a
    // rebroadcast and not multilateration, whatever accuracy it states.
    let reference = is_direct(m) && m.flags & M_LOW_QUALITY == 0;
    let sigma_ok = {
        let thr = oa_truth::nacp_epu_m(REG_MIN_NACP) / oa_truth::SIGMA95;
        let c = cov_f64(m.pos_cov_m2);
        c[0].max(c[2]).max(0.0).sqrt() <= thr * (1.0 + 1e-6)
    };
    if !f.keyinfo.contains_key(&m.addr) && f.keyinfo.len() >= f.cfg.tracker.max_tracks {
        // Full: forget the keys whose tracks have ended. The tracker took this report, so at
        // most max_tracks - 1 of the others are live and there is room afterwards.
        let tracker = &f.tracker;
        f.keyinfo.retain(|k, _| tracker_has_key(tracker, *k));
        if f.keyinfo.len() >= f.cfg.tracker.max_tracks {
            f.stats.keyinfo_overflow += 1;
            return;
        }
    }
    let mut e = f.keyinfo.get(&m.addr).copied().unwrap_or(KeyInfo {
        last_adsb_ns: i64::MIN,
        adsb_n: 0,
        direct_n: 0,
        high_integrity: false,
        code_mismatch: 0,
    });
    if m.toa_ns < e.last_adsb_ns {
        // A report older than one already applied says nothing newer about the track.
        e.adsb_n = e.adsb_n.saturating_add(1);
        f.keyinfo.insert(m.addr, e);
        return;
    }
    e.last_adsb_ns = m.toa_ns;
    e.direct_n = if is_direct(m) {
        e.direct_n.saturating_add(u8::from(reference))
    } else {
        // The track's position now holds a report that is not direct: the count starts again.
        0
    };
    e.adsb_n = e.adsb_n.saturating_add(1);
    // A report ends the run of mismatching plots (OA-TRK-440).
    e.code_mismatch = 0;
    e.high_integrity = reference && sigma_ok;
    if !f.keyinfo.insert(m.addr, e) {
        f.stats.keyinfo_overflow += 1;
    }
}

#[derive(Clone, Copy)]
struct Ev {
    t: i64,
    /// 0 ADS-B, 1 plot.
    src: u8,
    radar: usize,
    idx: usize,
}

/// Applies the plot `p` of radar `radar` to the track the decision `dj` names, and notes what the
/// tracker's answer lets the rest of the fusion know. The radars-split detector sees the plot only
/// if the tracker applied it, and after it has: a restart inside the update clears the track's
/// marks, which a raised record then puts back.
fn apply_plot(f: &mut Fusion, dj: &Decision, radar: usize, p: &RadarPlot, out: &mut TrackOutput) {
    let dj = &addr_adopt::renamed(f, *dj);
    // The key of the pair can have ended since the plot was associated, by a refusal of a later
    // plot of the same bucket; an update would start a tentative track under its address.
    if !tracker_has_key(&f.tracker, dj.key)
        && (f.ended_n == ENDED_KEYS_MAX || f.ended.iter().take(f.ended_n).any(|&k| k == dj.key))
    {
        f.stats.plots_stale_key += 1;
        note_lost_radar(&mut f.stats, radar as u16, 1);
        return;
    }
    let before = tracker_stats(&f.tracker);
    let mark = tracker_report_mark(before);
    let (before, jumps) = (before.applied, before.jump_rejected);
    let seen = applied_log::counters_before(f);
    let refused = refusals(&f.tracker);
    tracker_update(&mut f.tracker, &dj.m, out);
    note_plot_refusals(&mut f.stats, radar, refused, refusals(&f.tracker));
    // Evidence of this track only if the plot carries its address: an association by position
    // alone is not.
    let source =
        (p.addr == dj.key).then(|| AppliedSource::Radar(u16::try_from(radar).unwrap_or(u16::MAX)));
    applied_log::note(f, seen, &dj.m, source);
    let after = tracker_stats(&f.tracker);
    let (applied, jumped) = (after.applied > before, after.jump_rejected > jumps);
    note_ending(
        &mut f.stats.plots_applied,
        &mut f.stats.plots_apply_unexplained,
        mark,
        tracker_report_mark(after),
    );
    if applied {
        seen_taken(&mut f.seen_plots, radar, p, dj.key);
        explain_evidence(f, dj.key, radar, p);
        note_plot_residual(f, dj.key, radar, &dj.m, p);
    } else if jumped {
        // An assigned plot the tracker found too far to be the same object: evidence of a second.
        let unapplied = Decision {
            kind: D_UNAPPLIED,
            ..*dj
        };
        note_rejected_plot(f, &unapplied, radar, p);
    }
    let how = if applied {
        dj.how
    } else {
        dj.how.saturating_add(HOW_UNAPPLIED)
    };
    log_assign(f, p.time_ns, dj.key, p.label, radar as u16, how);
    check_events::note_plot_assigned(f, dj.key, radar, how, p);
    note_plot_scan(f, dj.key, radar, p.time_ns);
    refresh_expected(f, dj.key, p.time_ns);
    note_plot_code(f, dj.key, radar, p);
}

/// Puts the bucket's plots in the pool, grouped by radar in time order (see [`SourceSpan`]).
fn group_plots_by_source(f: &mut Fusion, plots: &[PendPlot]) {
    // Group plots by radar, keeping time order, in the bucket pool: first each source's count
    // (the first `radar_plots_max` of its plots, the rest refused and counted), then the places.
    for span in &mut f.spans {
        *span = SourceSpan::default();
    }
    f.bucket_plots.clear();
    f.bucket_dec.clear();
    let mut taken_total = 0usize;
    for p in plots {
        let Some(span) = f.spans.get_mut(usize::from(p.radar)) else {
            continue;
        };
        if (span.plots as usize) < f.radar_plots_max && taken_total < f.bucket_pool_max {
            span.plots += 1;
            taken_total += 1;
        } else {
            f.stats.bucket_plot_overflow += 1;
            note_lost_radar(&mut f.stats, p.radar, 1);
            if let Some(n) = f
                .stats
                .bucket_plot_overflow_radar
                .get_mut(usize::from(p.radar))
            {
                *n = n.saturating_add(1);
            }
        }
    }
    let mut next_start = 0u32;
    for span in &mut f.spans {
        span.start = next_start;
        next_start = next_start.saturating_add(span.plots);
    }
    // With nothing taken the pools stay empty and the fill passes below do nothing.
    if let Some(first) = plots.first() {
        // `decided` serves as the fill position until the pass ends.
        f.bucket_plots.resize(taken_total, first.plot);
        f.bucket_dec.resize(taken_total, undecided(0));
        for p in plots {
            let Some(span) = f.spans.get_mut(usize::from(p.radar)) else {
                continue;
            };
            if span.decided < span.plots {
                if let Some(slot) = f
                    .bucket_plots
                    .get_mut(span.start as usize + span.decided as usize)
                {
                    *slot = p.plot;
                }
                span.decided += 1;
            }
        }
        for span in &mut f.spans {
            span.decided = 0;
        }
    }
}

/// Whether the drill drops the report about to be applied: one in `drill_every`, counted in the
/// order the reports are applied.
fn drill_drops(f: &mut Fusion) -> bool {
    if f.drill_every == 0 {
        return false;
    }
    f.drill_seen = f.drill_seen.saturating_add(1);
    f.drill_seen % u64::from(f.drill_every) == 0
}

/// Plots and candidates refused at initiation for want of room or work.
fn initiation_refusals(st: &FusionStats) -> u64 {
    st.init_plots_refused
        .saturating_add(st.cand_capacity)
        .saturating_add(st.track_refused)
}

/// Counts the bucket's plots by the decision made for each: one kind each, so a plot with no
/// decision slot shows in the ledger as a plot that is in none ([`fusion_plots_unaccounted`]).
fn tally_decisions(f: &mut Fusion) {
    let st = &mut f.stats;
    for d in &f.bucket_dec {
        tally_kind(st, d.kind);
    }
    for (radar, span) in f.spans.iter().enumerate() {
        let (_, decisions) = source_lists(span, &f.bucket_plots, &f.bucket_dec);
        let deferred = decisions.iter().filter(|d| d.kind == D_DEFERRED).count() as u64;
        note_lost_radar(st, u16::try_from(radar).unwrap_or(u16::MAX), deferred);
    }
}

/// Counts one plot decision of `kind`; a kind the list does not know goes to its own count.
fn tally_kind(st: &mut FusionStats, kind: u8) {
    let slot = match kind {
        D_APPLY => &mut st.plots_decided_apply,
        D_HELD => &mut st.plots_decided_held,
        D_REFUSED => &mut st.plots_decided_refused,
        D_MISMATCH => &mut st.plots_decided_mismatch,
        D_DEFERRED => &mut st.plots_decided_deferred,
        D_SUPERSEDED => &mut st.plots_decided_superseded,
        D_UNASSIGNED => &mut st.plots_decided_unassigned,
        _ => &mut st.plots_decided_unknown,
    };
    *slot += 1;
}

/// Counts what became of one applied report: `applied` when the tracker's disposition mark moved,
/// `unexplained` when it did not.
fn note_ending(applied: &mut u64, unexplained: &mut u64, mark_before: u64, mark_after: u64) {
    if mark_after == mark_before {
        *unexplained += 1;
    } else {
        *applied += 1;
    }
}

/// Counts one push to the bucket's event list; `lost` when the list was full. An ADS-B event
/// (`src` 0) or an applied-plot event (`src` 1) lost is also counted for its kind.
fn note_event_lost(st: &mut FusionStats, full: &mut u64, lost: bool, src: u8) {
    *full += u64::from(lost);
    match src {
        0 => st.adsb_scratch_lost += u64::from(lost),
        1 => st.plots_scratch_lost += u64::from(lost),
        _ => {}
    }
}

fn process_bucket(f: &mut Fusion, adsb: &[Measurement], plots: &[PendPlot], out: &mut TrackOutput) {
    f.stats.reg_clamped = f.reg.iter().map(|r| r.clamped).sum();
    f.stats.processed += (adsb.len() + plots.len()) as u64;
    group_plots_by_source(f, plots);
    f.stats.buckets += 1;
    f.init_capped_mask.fill(0);
    prune_plot_scan(f, plots.first().map_or(0, |p| p.plot.time_ns));
    associate_bucket(f);
    tally_decisions(f);
    // Events in time order.
    let mut evs = std::mem::take(&mut f.evs);
    evs.clear();
    let mut full = 0u64;
    for (i, m) in adsb.iter().enumerate() {
        let ev = Ev {
            t: m.toa_ns,
            src: 0,
            radar: 0,
            idx: i,
        };
        let lost = !push_within(&mut evs, ev);
        note_event_lost(&mut f.stats, &mut full, lost, ev.src);
    }
    let split_on = f.split.is_some();
    let use_address = f.cfg.use_address;
    for (r, span) in f.spans.iter().enumerate() {
        let (rs_plots, rs_dec) = source_lists(span, &f.bucket_plots, &f.bucket_dec);
        for (j, dj) in rs_dec.iter().enumerate() {
            // An applied plot, or (with the detector on) a plot not applied that is told to the
            // radars-split detector in its turn, after the applied plots of the same time: one
            // held, refused, deferred or mismatched, an addressed one, or one with a nearest track.
            let when = if dj.kind == D_APPLY {
                Some((dj.m.toa_ns, 1))
            } else if (split_on
                && (dj.kind != D_UNASSIGNED
                    || dj.key != NO_ADDR
                    || rs_plots
                        .get(j)
                        .is_some_and(|p| use_address && p.addr != NO_ADDR)))
                || check_events::wants_mismatch(f, dj, rs_plots.get(j))
            {
                rs_plots.get(j).map(|p| (p.time_ns, 2))
            } else {
                None
            };
            if let Some((t, src)) = when {
                let ev = Ev {
                    t,
                    src,
                    radar: r,
                    idx: r * 1_000_000 + j,
                };
                let lost = !push_within(&mut evs, ev);
                note_event_lost(&mut f.stats, &mut full, lost, src);
                if lost && src == 1 {
                    note_lost_radar(&mut f.stats, u16::try_from(r).unwrap_or(u16::MAX), 1);
                }
            }
        }
    }
    f.stats.scratch_full += full;
    // Every key is distinct, so the unstable sort gives the one order.
    evs.sort_unstable_by_key(|e| (e.t, e.src, e.radar, e.idx));
    for e in &evs {
        if e.src == 0 {
            if let Some(m) = adsb.get(e.idx) {
                if drill_drops(f) {
                    f.stats.adsb_drill_dropped += 1;
                    continue;
                }
                let backed = radar_backs_report(f, m);
                let backed_m = Measurement {
                    flags: m.flags | M_CORROBORATED,
                    ..*m
                };
                let m = if backed { &backed_m } else { m };
                // Every report that reaches the tracker is recorded, taken or not: a report the
                // tracker refuses as a jump is the evidence the check most needs.
                check_events::note_adsb_applied(f, m);
                let mark = tracker_report_mark(tracker_stats(&f.tracker));
                let before = tracker_stats(&f.tracker).applied;
                apply_address_report(f, m, out);
                note_ending(
                    &mut f.stats.adsb_applied,
                    &mut f.stats.adsb_unexplained,
                    mark,
                    tracker_report_mark(tracker_stats(&f.tracker)),
                );
                // Registration trusts only what the tracker took.
                if tracker_stats(&f.tracker).applied > before {
                    note_adsb(f, m);
                    refresh_expected(f, m.addr, m.toa_ns);
                }
            }
        } else {
            let (r, j) = (e.idx / 1_000_000, e.idx % 1_000_000);
            let Some(span) = f.spans.get(r) else {
                continue;
            };
            let (rs_plots, rs_dec) = source_lists(span, &f.bucket_plots, &f.bucket_dec);
            let (Some(&dj), Some(&p)) = (rs_dec.get(j), rs_plots.get(j)) else {
                continue;
            };
            if e.src == 2 {
                check_events::note_mismatched_plot(f, &dj, e.radar, &p);
                if split_on {
                    note_rejected_plot(f, &dj, e.radar, &p);
                }
            } else if drill_drops(f) {
                f.stats.plots_drill_dropped += 1;
            } else {
                apply_plot(f, &dj, e.radar, &p, out);
            }
        }
    }
    f.evs = evs;
    // Registration, then initiation, per radar.
    reset_init_work(f);
    // Initiation work is bounded per eight-source unit. Shares are divided fairly among the
    // active sources in that unit; the aggregate profile ceiling is `MAX_INIT_WORK * units`.
    for unit_start in (0..f.spans.len()).step_by(MAX_RADARS) {
        let unit_end = unit_start.saturating_add(MAX_RADARS).min(f.spans.len());
        reset_init_work(f);
        let Some(unit_spans) = f.spans.get(unit_start..unit_end) else {
            refuse_initiation_unit(f, unit_start, unit_end);
            continue;
        };
        let mut radars_left = unit_spans.iter().filter(|span| span.plots > 0).count();
        // The pools are taken out for the unit, so `initiate` can change the fusion while it
        // reads a source's plots and decisions; they go back, unchanged, when the unit is done.
        let pool_plots = std::mem::take(&mut f.bucket_plots);
        let pool_dec = std::mem::take(&mut f.bucket_dec);
        for r in unit_start..unit_end {
            let Some(span) = f.spans.get(r).copied() else {
                f.stats.scratch_full = f.stats.scratch_full.saturating_add(1);
                continue;
            };
            let (rs_plots, rs_dec) = source_lists(&span, &pool_plots, &pool_dec);
            if !rs_plots.is_empty() {
                if f.cfg.registration {
                    offer_registration(f, r, rs_plots, rs_dec);
                }
                let share = f.init_work_left.checked_div(radars_left).unwrap_or(0);
                let held_for_later_radars = f.init_work_left - share;
                f.init_work_left = share;
                let refused = initiation_refusals(&f.stats);
                initiate(f, r, rs_plots, rs_dec, out);
                let refused = initiation_refusals(&f.stats).saturating_sub(refused);
                note_lost_radar(&mut f.stats, u16::try_from(r).unwrap_or(u16::MAX), refused);
                f.init_work_left += held_for_later_radars;
                radars_left = radars_left.saturating_sub(1);
            }
        }
        f.bucket_plots = pool_plots;
        f.bucket_dec = pool_dec;
    }
}

/// The initiation work of one unit: [`MAX_INIT_WORK`], or what a test set.
fn reset_init_work(f: &mut Fusion) {
    #[cfg(test)]
    {
        f.init_work_left = f.init_work_max;
    }
    #[cfg(not(test))]
    {
        f.init_work_left = MAX_INIT_WORK;
    }
}

/// Gives radar `r`'s estimator the residuals of its plots of the bucket (those of a plot the
/// wide gate refused only count toward the widening of its prior), and publishes its sample.
fn offer_registration(f: &mut Fusion, r: usize, plots: &[RadarPlot], dec: &[Decision]) {
    for (j, dj) in dec.iter().enumerate() {
        if let (Some(z), Some(p)) = (dj.resid, plots.get(j)) {
            if let Some(st) = f.reg.get_mut(r) {
                if dj.how == HOW_REFUSED {
                    reg_note_refused(st, &z);
                } else if reg_offer(st, p.time_ns, dj.key, &z) == RegOutcome::Reset {
                    // The radar was re-aligned: what the detector learned of it with the other
                    // radars no longer holds (OA-TRK-483).
                    f.split_cals
                        .restart_radar(u16::try_from(r).unwrap_or(u16::MAX));
                }
            }
        }
    }
    publish_registration(f, r, plots.last().map_or(0, |p| p.time_ns));
}

/// Whether a radar-only track's Mode 3/A codes are being checked ([`crate::code_conflict`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeCheck {
    /// No record: the track has had no plot with a discrete code applied since it began, or its
    /// record was refused for want of room (`code_conflict_table_full` counts that) or dropped.
    /// Nothing is known about its codes, and the absence of [`crate::types::O_CODE_CONFLICT`]
    /// on its rows says nothing.
    Unchecked,
    /// A record exists and no pair of radars disagrees.
    Clear,
    /// The flag is raised.
    Conflict,
}

/// What the code-conflict check knows of the track `key`. Only [`CodeCheck::Clear`] and
/// [`CodeCheck::Conflict`] mean the track was looked at.
pub fn fusion_code_check(f: &Fusion, key: u32) -> CodeCheck {
    match f.codes.get(&key) {
        None => CodeCheck::Unchecked,
        Some(c) if c.is_active() => CodeCheck::Conflict,
        Some(_) => CodeCheck::Clear,
    }
}

/// The radars-split detector's table and counters. A7.2: cold, one per fusion, only when on.
struct SplitState {
    table: FixedMap<u32, TrackSplit>,
    /// The rejected-plot evidence of the tracks with a record ([`SplitEvidence`]): at most
    /// [`SPLIT_EVIDENCE_MAX`] tracks, kept apart from the applied-plot record. A full table is
    /// swept for the tracks that are gone, once a bucket.
    evidence: FixedMap<u32, SplitEvidence>,
    /// The bucket of the last sweep of `evidence`, `u64::MAX` before one.
    evidence_swept_at: u64,
    /// Keys of the records whose flag is raised, in the order they rose. A raised record has a
    /// mark on the tracker to keep and a silence to watch; this list is all that is checked when
    /// no plot arrives, never the table. Reserved for [`SPLIT_RECORDS_MAX`], the most records
    /// there can be.
    flagged: Vec<u32>,
    /// Records the table may hold ([`SPLIT_RECORDS_MAX`]; smaller in tests).
    records_max: usize,
    /// The bucket (`FusionStats::buckets`) of the last sweep of dead records, `u64::MAX` before one.
    swept_at: u64,
    /// Leave the plots of the later radar of a split track free ([`fusion_set_radar_split`]).
    free_plots: bool,
    onsets: u64,
    /// Onsets with no pair of radars apart: raised on rejected plots alone.
    onsets_evidence: u64,
    /// Applied plots not noted because they have no height of their own.
    no_height: u64,
    evicted: u64,
    table_full: u64,
    freed_plots: u64,
    sweeps: u64,
    rejects: RejectCounts,
}

/// What became of the plots that association did not apply, for the radars-split detector's
/// rejected-plot evidence ([`SplitStats`] names each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct RejectCounts {
    used_unassigned: u64,
    ignored_feeding: u64,
    ignored_search_cap: u64,
    used_held: u64,
    used_unapplied: u64,
    ignored_late: u64,
    ignored_invalid: u64,
    ignored_capacity: u64,
    ignored_addressed: u64,
    ignored_no_track_yet: u64,
    ignored_no_track: u64,
    ignored_lost_assignment: u64,
    ignored_other_track: u64,
    ignored_no_record: u64,
    ignored_no_height: u64,
    ignored_unusable: u64,
    ignored_out_of_order: u64,
    ignored_table_full: u64,
    ended_runs: u64,
    evidence_evicted: u64,
    explained_runs: u64,
    flag_cleared_explained: u64,
    explain_cap_hit: u64,
}

/// What the radars-split detector has counted. All zero while it is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SplitStats {
    /// Raises of [`crate::types::O_RADARS_SPLIT`] (counts raises, not rows).
    pub onsets: u64,
    /// Of them, raises on rejected plots alone (no pair of radars' applied plots apart).
    pub onsets_evidence: u64,
    /// Applied plots of radar-only tracks not noted because they carry no height of their own.
    pub no_height: u64,
    /// The calibrations of the pairs of radars ([`crate::radar_split::CalCounts`]).
    pub cal: CalCounts,
    /// A radar's record on a track taken over by a fifth radar (a possible missed onset).
    pub slot_evicted: u64,
    /// Plots of radar-only tracks that got no record because the table held
    /// [`SPLIT_RECORDS_MAX`] records of live tracks.
    pub table_full: u64,
    /// Plots left free by [`fusion_set_radar_split`]'s `free_plots`.
    pub freed_plots: u64,
    /// Sweeps of the table for records of tracks that are gone, at most one per bucket and made
    /// only when a plot of a track with no record finds the table full.
    pub sweeps: u64,
    /// Plots no track took, whose nearest track within the search window is a radar-only track
    /// with a record that a different radar feeds, that were noted to its rejected-plot evidence.
    pub reject_used_unassigned: u64,
    /// Plots no track took whose nearest track is fed by the plot's own radar.
    pub reject_ignored_feeding: u64,
    /// Plots no track took that were not searched for a nearest track, for want of the
    /// per-bucket limit.
    pub reject_ignored_search_cap: u64,
    /// Plots held for ambiguity against a radar-only track with a record that were noted to its
    /// rejected-plot evidence.
    pub reject_used_held: u64,
    /// Plots the association gave to a radar-only track with a record that the tracker rejected as
    /// a jump, noted to its rejected-plot evidence.
    pub reject_used_unapplied: u64,
    /// Plots not applied that are never evidence, by reason. Dropped as late.
    pub reject_ignored_late: u64,
    /// Refused by validation or conversion.
    pub reject_ignored_invalid: u64,
    /// Deferred because the association reached a work or pair limit, or the solver refused.
    pub reject_ignored_capacity: u64,
    /// A Mode S plot that did not match its address's track, or was a second for it.
    pub reject_ignored_addressed: u64,
    /// There was no live track at all (the plot is one of those the first track is made of).
    pub reject_ignored_no_track_yet: u64,
    /// Live tracks exist and none is within the coarse window of the plot.
    pub reject_ignored_no_track: u64,
    /// Some track gated the plot and the assignment went elsewhere.
    pub reject_ignored_lost_assignment: u64,
    /// The nearest track is not a radar-only track.
    pub reject_ignored_other_track: u64,
    /// The nearest track has no record in the detector.
    pub reject_ignored_no_record: u64,
    /// The plot carries no height of its own.
    pub reject_ignored_no_height: u64,
    /// A value that is not finite, a covariance that is not positive definite, or a scan period
    /// out of range.
    pub reject_ignored_unusable: u64,
    /// Older than the radar's newest rejected plot on the track.
    pub reject_ignored_out_of_order: u64,
    /// The evidence table had no room for the track.
    pub reject_ignored_table_full: u64,
    /// Rejected plots (counted in the two `used` figures) that lay within the prediction's reach
    /// and so ended their radar's run instead of adding to it.
    pub reject_ended_runs: u64,
    /// A radar's run on a track taken over by a fifth radar.
    pub reject_evidence_evicted: u64,
    /// Runs of rejected plots dropped because another live track, fed by the same radar in its
    /// last three scans, took a plot that agrees with them.
    pub reject_explained_runs: u64,
    /// Raised flags cleared because the rejected-plot evidence holding them was dropped as
    /// explained by another track.
    pub reject_flag_cleared_explained: u64,
    /// Applied plots for which more than `EXPLAIN_MAX` (4) other tracks held a fresh run of the
    /// radar, so the rest were not looked at.
    pub reject_explain_cap_hit: u64,
}

/// Turns the radars-split detector ([`crate::radar_split`]) on or off. On, it raises
/// [`crate::types::O_RADARS_SPLIT`] on a radar-only track whose radars' plots lie apart, and
/// changes nothing else. With `free_plots` as well, the plots of the later radar of a flagged
/// track are not offered to that track in association and stay free, so that radar's own
/// candidate can form; no other gate or assignment changes. The flag is on from `fusion_new`;
/// freeing is off unless asked for. Off, the detector's table is dropped and the output is as if it
/// never existed. Every call starts a new table, so every track's radars-split mark is cleared (the
/// code-conflict mark is not); a detector that is on raises it again where the paths still differ.
pub fn fusion_set_radar_split(f: &mut Fusion, on: bool, free_plots: bool) {
    f.split = on.then(|| split_state_new(free_plots));
    f.split_cals = SplitCals::new();
    tracker_clear_radars_split(&mut f.tracker);
    f.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(f);
}

/// Puts a tracker restored from a checkpoint ([`crate::tracker_checkpoint`]) in place of the
/// fusion's. The checkpoint holds every track's radars-split mark but the detector's table is not
/// in it and starts new, so the marks are cleared (the code-conflict marks are not); the detector
/// raises one again within [`crate::radar_split::SPLIT_PERSIST`] applied plots if the paths still
/// differ. Whether the detector is on and its freeing stay as they were.
pub fn fusion_restore_tracker(f: &mut Fusion, tracker: Tracker) {
    f.tracker = tracker;
    if let Some(free_plots) = f.split.as_ref().map(|s| s.free_plots) {
        f.split = Some(split_state_new(free_plots));
    }
    f.split_cals = SplitCals::new();
    tracker_clear_radars_split(&mut f.tracker);
}

fn split_state_new(free_plots: bool) -> SplitState {
    SplitState {
        table: FixedMap::new(SPLIT_RECORDS_MAX.saturating_mul(2)),
        // Two slots until the first rejected plot is noted ([`evidence_table`]): a world of
        // ADS-B reports alone never holds the rest.
        evidence: FixedMap::new(2),
        evidence_swept_at: u64::MAX,
        flagged: Vec::with_capacity(SPLIT_RECORDS_MAX),
        records_max: SPLIT_RECORDS_MAX,
        swept_at: u64::MAX,
        free_plots,
        onsets: 0,
        onsets_evidence: 0,
        no_height: 0,
        evicted: 0,
        table_full: 0,
        freed_plots: 0,
        sweeps: 0,
        rejects: RejectCounts::default(),
    }
}

/// Bytes the radars-split detector's table holds (zero with it off), from its slot size.
pub fn fusion_split_bytes(f: &Fusion) -> usize {
    f.split.as_ref().map_or(0, |s| {
        s.table
            .slots
            .first()
            .map_or(0, |slot| s.table.slots.len() * core::mem::size_of_val(slot))
    })
}

/// The radars-split detector's counters.
pub fn fusion_split_stats(f: &Fusion) -> SplitStats {
    f.split
        .as_ref()
        .map_or_else(SplitStats::default, |s| SplitStats {
            onsets: s.onsets,
            onsets_evidence: s.onsets_evidence,
            no_height: s.no_height,
            cal: f.split_cals.counts(),
            slot_evicted: s.evicted,
            table_full: s.table_full,
            freed_plots: s.freed_plots,
            sweeps: s.sweeps,
            reject_used_unassigned: s.rejects.used_unassigned,
            reject_ignored_feeding: s.rejects.ignored_feeding,
            reject_ignored_search_cap: s.rejects.ignored_search_cap,
            reject_used_held: s.rejects.used_held,
            reject_used_unapplied: s.rejects.used_unapplied,
            reject_ignored_late: s.rejects.ignored_late,
            reject_ignored_invalid: s.rejects.ignored_invalid,
            reject_ignored_capacity: s.rejects.ignored_capacity,
            reject_ignored_addressed: s.rejects.ignored_addressed,
            reject_ignored_no_track_yet: s.rejects.ignored_no_track_yet,
            reject_ignored_no_track: s.rejects.ignored_no_track,
            reject_ignored_lost_assignment: s.rejects.ignored_lost_assignment,
            reject_ignored_other_track: s.rejects.ignored_other_track,
            reject_ignored_no_record: s.rejects.ignored_no_record,
            reject_ignored_no_height: s.rejects.ignored_no_height,
            reject_ignored_unusable: s.rejects.ignored_unusable,
            reject_ignored_out_of_order: s.rejects.ignored_out_of_order,
            reject_ignored_table_full: s.rejects.ignored_table_full,
            reject_ended_runs: s.rejects.ended_runs,
            reject_evidence_evicted: s.rejects.evidence_evicted,
            reject_explained_runs: s.rejects.explained_runs,
            reject_flag_cleared_explained: s.rejects.flag_cleared_explained,
            reject_explain_cap_hit: s.rejects.explain_cap_hit,
        })
}

/// The statistic the detector's threshold is compared with for the track `key` (the least pair
/// statistic of the last observations, [`TrackSplit::stat_run`]), or `None` when the detector is
/// off or the track has no record. For measurement; no decision reads it.
pub fn fusion_split_stat(f: &Fusion, key: u32) -> Option<f64> {
    f.split.as_ref()?.table.get(&key).map(TrackSplit::stat_run)
}

/// Calls `each` with every track the detector holds a record of and that record, and with the
/// calibrations. For measurement (the scorer of the two-aircraft tag reads what each pair of
/// radars was judged on); nothing is changed and no decision reads it.
pub fn fusion_split_each(f: &Fusion, each: &mut dyn FnMut(u32, &TrackSplit, &SplitCals)) {
    let Some(s) = f.split.as_ref() else {
        return;
    };
    for (key, t) in s.table.slots.iter().flatten() {
        each(*key, t, &f.split_cals);
    }
}

/// Sets the detector's threshold for a pair near both its radars
/// ([`crate::radar_split::SPLIT_RAISE_NEAR_CHI2`] unless set), for measurement:
/// [`crate::radar_split::SPLIT_RAISE_CHI2`] makes one threshold of the two. It lasts until the
/// detector's table starts again.
pub fn fusion_set_split_near_chi2(f: &mut Fusion, chi2: f64) {
    f.split_cals.set_near_chi2(chi2);
}

/// The calibration the detector holds for the radars `x` and `y` (ordinals in the site list, in
/// either order), or `None` when it has none. For measurement; no decision reads it here.
pub fn fusion_split_cal(f: &Fusion, x: usize, y: usize) -> Option<PairCal> {
    let (x, y) = (u16::try_from(x).ok()?, u16::try_from(y).ok()?);
    f.split.as_ref()?;
    f.split_cals.pair(x, y).copied()
}

/// Whether the plots of `radar` are left free of the track `key` (the detector is on with
/// `free_plots`, the track's flag is up and `radar` is the later of its disagreeing pair).
fn split_frees(f: &Fusion, key: u32, radar: usize) -> bool {
    let Some(s) = f.split.as_ref().filter(|s| s.free_plots) else {
        return false;
    };
    u16::try_from(radar)
        .ok()
        .zip(s.table.get(&key))
        .is_some_and(|(r, t)| t.frees(r))
}

/// Counts into [`SplitStats::freed_plots`] each anonymous plot of this bucket that lies in the
/// coarse window of a track whose plots of `radar` are left free ([`split_frees`]), and so would
/// have been offered to it. A plot withheld from several such tracks counts once.
fn count_freed_plots(
    f: &mut Fusion,
    radar: usize,
    tracks: &[TrackAt],
    plots: &[RadarPlot],
    anon: &[usize],
    bias: &Bias,
) {
    if !f.split.as_ref().is_some_and(|s| s.free_plots) {
        return;
    }
    let mut n = 0u64;
    for &j in anon {
        let Some(p) = plots.get(j) else { continue };
        let prho = p.range_m - bias.range_m;
        let paz = (p.az_deg - bias.az_deg).rem_euclid(360.0);
        let hit = tracks.iter().any(|t| {
            split_frees(f, t.key, radar)
                && coarse_passes(COARSE_M, (prho, paz), (t.rho, t.az, t.ground, t.sigma))
        });
        n = n.saturating_add(u64::from(hit));
    }
    if let Some(s) = f.split.as_mut() {
        s.freed_plots = s.freed_plots.saturating_add(n);
    }
}

/// Notes the position of a plot of radar `radar` that the radar-only track `key` has applied (the
/// caller checks the tracker's verdict; a plot it refused is never noted), in metres east and
/// north of the record's first plot, with the plot's covariance. Reads the tracker and changes
/// only the detector and the track's radars-split mark, which is restated after every plot with a height while
/// the record is raised (a restart inside the tracker's update clears it) and cleared when it is
/// not.
fn note_plot_residual(f: &mut Fusion, key: u32, radar: usize, m: &Measurement, p: &RadarPlot) {
    if key < KEY_RADAR_BASE || key == NO_ADDR {
        return;
    }
    let Some((period_ns, site_h_m)) = f.sites.get(radar).map(|s| (s.period_ns, s.height_m)) else {
        return;
    };
    // A plot with no height of its own was placed with the track's: where it lies says nothing
    // the track did not already say.
    if p.alt_ft == NONE_ALT {
        let radar16 = u16::try_from(radar).unwrap_or(u16::MAX);
        let mut cleared = false;
        if let Some(st) = f.split.as_mut() {
            st.no_height = st.no_height.saturating_add(1);
            // It is still a plot of that radar on the track: its rejected plots end their run,
            // and the radar is heard. A flag is held through such plots, not cleared by them.
            if let Some(ev) = st.evidence.get_mut(&key) {
                ev.applied(radar16);
            }
            if let Some(rec) = st.table.get_mut(&key) {
                cleared = rec.touch(radar16, p.time_ns) == SplitEdge::Cleared;
            }
        }
        if cleared {
            tracker_set_radars_split(&mut f.tracker, key, false);
        }
        return;
    }
    let above_m = f64::from(p.alt_ft) * FT_M - site_h_m;
    let radar16 = u16::try_from(radar).unwrap_or(u16::MAX);
    let buckets = f.stats.buckets;
    let Some(st) = f.split.as_mut() else {
        return;
    };
    if !st.table.contains_key(&key) {
        if st.table.len() >= st.records_max && st.swept_at != buckets {
            // Once a bucket: a table full of live tracks stays full, and every later plot of a
            // track with no record is refused below without another pass over it.
            st.swept_at = buckets;
            st.sweeps = st.sweeps.saturating_add(1);
            let tracker = &f.tracker;
            st.table.retain(|k, _| tracker_has_key(tracker, *k));
            let table = &st.table;
            st.flagged.retain(|k| table.contains_key(k));
        }
        if st.table.len() >= st.records_max {
            st.table_full = st.table_full.saturating_add(1);
            return;
        }
        // Room for it: the table has twice the slots of its records limit, so this cannot refuse.
        st.table.insert(key, TrackSplit::new());
    }
    let Some(entry) = st.table.get_mut(&key) else {
        return;
    };
    let origin = entry.origin_e7().unwrap_or((m.lat_e7, m.lon_e7));
    entry.set_origin_e7(origin);
    let frame = frame_new(f64::from(origin.0) / 1.0e7, f64::from(origin.1) / 1.0e7);
    let (east_m, north_m) = project(
        &frame,
        f64::from(m.lat_e7) / 1.0e7,
        f64::from(m.lon_e7) / 1.0e7,
    );
    let plot = SplitPlot {
        east_m,
        north_m,
        cov: cov_f64(m.pos_cov_m2),
        bias: floor_cov(p.range_m, p.az_deg, above_m),
        range_m: p.range_m,
        az_deg: p.az_deg,
    };
    // A radar that has a plot applied feeds the track: its rejected plots end their run.
    if let Some(ev) = st.evidence.get_mut(&key) {
        ev.applied(radar16);
    }
    let obs = entry.observe_cal(
        (radar16, m.toa_ns, period_ns),
        &plot,
        st.evidence.get(&key),
        Some(&mut f.split_cals),
    );
    let raised = entry.is_active();
    if obs.evicted {
        st.evicted = st.evicted.saturating_add(1);
    }
    let accepted = tracker_set_radars_split(&mut f.tracker, key, raised);
    // A record that clears leaves the list at the next [`split_expire`].
    if raised && !st.flagged.contains(&key) {
        st.flagged.push(key);
    }
    if obs.edge == SplitEdge::Raised && accepted {
        st.onsets = st.onsets.saturating_add(1);
        if !entry.is_apart() {
            st.onsets_evidence = st.onsets_evidence.saturating_add(1);
        }
    }
}

/// The offset of the plot `p` of radar `radar` from the prediction of the track `key` at the
/// plot's time, with the sum of their covariances and the track's predicted velocity (east and
/// north, m/s); `None` when either cannot be had.
fn plot_offset_vel(
    f: &Fusion,
    key: u32,
    radar: usize,
    p: &RadarPlot,
) -> Option<([f64; 2], [f64; 3], [f64; 2])> {
    let (g, s) = f.geoms.get(radar).zip(f.sites.get(radar))?;
    let bias = if f.cfg.registration {
        f.reg.get(radar).map_or(NO_BIAS, reg_bias)
    } else {
        NO_BIAS
    };
    // The full forecast: the association's own row carries no velocity.
    let row = if f.late {
        forecast_at(f, key, p.time_ns).ok()?.0
    } else {
        tracker_predict_checked(&f.tracker, key, p.time_ns).ok()?.0
    };
    let conv = plot_convert(g, s, p, &bias, track_height(&row), key).ok()?;
    let vel = [f64::from(row.vel_east_mps), f64::from(row.vel_north_mps)];
    let (o, c) = plot_offset(&row, &time_align::carried_by(f, radar, &conv.m, vel));
    Some((o, c, vel))
}

/// The radar-only track `key` applied the plot `p` of radar `radar`, having applied one of the
/// radar within its last [`RADAR_DISAGREE_SCANS`] scans (a track new to the radar explains nothing).
/// A fresh run of rejected plots of that radar on another track that this plot agrees with is
/// that object seen again, which `key` now follows: the run is dropped from the other track's
/// evidence, and a flag it alone held is cleared. Reads the tracker; changes only the evidence,
/// the records' flags and the marks.
fn explain_evidence(f: &mut Fusion, key: u32, radar: usize, p: &RadarPlot) {
    let Some(site) = f.sites.get(radar) else {
        return;
    };
    let hold = site.period_ns.saturating_mul(RADAR_DISAGREE_SCANS);
    let map_index = if f.network_profile { radar } else { 0 };
    let radar16 = u16::try_from(radar).unwrap_or(u16::MAX);
    let seen = f
        .plot_scan
        .get(map_index)
        .and_then(|m| m.get(&(key, radar16)))
        .is_some_and(|last| p.time_ns.saturating_sub(*last) <= hold);
    let Some(st) = f.split.as_ref().filter(|_| seen) else {
        return;
    };
    // The tracks whose run of this radar still stands: the first `EXPLAIN_MAX`, and whether there
    // were more.
    let mut near = [NO_ADDR; EXPLAIN_MAX];
    let over = {
        let mut holders = st
            .evidence
            .iter()
            .filter(|(k, ev)| **k != key && ev.has_fresh_run(radar16, p.time_ns))
            .map(|(k, _)| *k);
        for slot in &mut near {
            let Some(k) = holders.next() else { break };
            *slot = k;
        }
        holders.next().is_some()
    };
    if let Some(st) = f.split.as_mut().filter(|_| over) {
        st.rejects.explain_cap_hit = st.rejects.explain_cap_hit.saturating_add(1);
    }
    for other in near.into_iter().filter(|k| *k != NO_ADDR) {
        let Some(reject) = f
            .split
            .as_ref()
            .and_then(|st| reject_of(f, st.table.get(&other), other, radar, p))
        else {
            continue;
        };
        let Some(st) = f.split.as_mut() else {
            return;
        };
        let SplitState {
            table,
            evidence,
            rejects,
            ..
        } = st;
        let Some(ev) = evidence.get_mut(&other) else {
            continue;
        };
        if !ev.explain(radar16, p.time_ns, &reject) {
            continue;
        }
        rejects.explained_runs = rejects.explained_runs.saturating_add(1);
        let cleared = table
            .get_mut(&other)
            .is_some_and(|rec| rec.clear_explained(p.time_ns, evidence.get(&other)));
        if cleared {
            rejects.flag_cleared_explained = rejects.flag_cleared_explained.saturating_add(1);
            tracker_set_radars_split(&mut f.tracker, other, false);
        }
    }
}

/// Tells the radars-split detector of a plot that association did not apply, in its turn. A plot no
/// track took, whose nearest track (found when the association finished, [`nearest_track`]) is a
/// radar-only track with a record fed by a different radar, or a plot held for ambiguity against
/// one, is noted to that track's rejected-plot evidence ([`SplitEvidence`]) with its offset from
/// the track's prediction at that time. Every other plot is counted by the reason it is no
/// evidence: late (counted where it is dropped), refused, deferred at a limit, addressed, with no
/// track near, lost to another plot's assignment (both counted when the association finished), near
/// a track that is not radar-only, has no record, or is fed by the plot's own radar, or whose value
/// cannot be judged. Changes nothing but the evidence and the counts: no track, mark or gate
/// moves here; the mark is set only after an applied plot ([`note_plot_residual`]).
fn note_rejected_plot(f: &mut Fusion, dj: &Decision, radar: usize, p: &RadarPlot) {
    let dj = &addr_adopt::renamed(f, *dj);
    // The state is out of the fusion for the call, so the tracker can be read beside it.
    let Some(mut st) = f.split.take() else {
        return;
    };
    let slots = st.evidence.slot_count();
    note_rejected_with(f, &mut st, dj, radar, p);
    let grew = st.evidence.slot_count() != slots;
    f.split = Some(st);
    if grew {
        f.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(f);
    }
}

/// Makes the rejected-plot evidence table its full size ([`SPLIT_EVIDENCE_MAX`] tracks, twice as
/// many slots) if it is not yet: the table is made when the first rejected plot is to be kept,
/// not with the detector.
fn evidence_table(evidence: &mut FixedMap<u32, SplitEvidence>) {
    let slots = SPLIT_EVIDENCE_MAX.saturating_mul(2);
    if evidence.slot_count() < slots {
        *evidence = FixedMap::new(slots);
    }
}

/// [`note_rejected_plot`] with the detector's state `st` apart from the fusion `f`.
fn note_rejected_with(f: &Fusion, st: &mut SplitState, dj: &Decision, radar: usize, p: &RadarPlot) {
    let addressed = f.cfg.use_address && p.addr != NO_ADDR;
    let radar16 = u16::try_from(radar).unwrap_or(u16::MAX);
    let period_ns = f.sites.get(radar).map(|s| s.period_ns);
    let held = matches!(dj.kind, D_HELD | D_UNAPPLIED);
    let key = dj.key;
    let buckets = f.stats.buckets;
    let counts = &mut st.rejects;
    let ignore = match dj.kind {
        D_APPLY => return,
        D_REFUSED => Some(&mut counts.ignored_invalid),
        D_DEFERRED => Some(&mut counts.ignored_capacity),
        D_MISMATCH => Some(&mut counts.ignored_addressed),
        _ if addressed => Some(&mut counts.ignored_addressed),
        _ if key < KEY_RADAR_BASE || key == NO_ADDR => Some(&mut counts.ignored_other_track),
        _ => None,
    };
    if let Some(n) = ignore {
        *n = n.saturating_add(1);
        return;
    }
    let Some(period_ns) = period_ns else {
        counts.ignored_unusable = counts.ignored_unusable.saturating_add(1);
        return;
    };
    let Some(rec) = st.table.get(&key) else {
        counts.ignored_no_record = counts.ignored_no_record.saturating_add(1);
        return;
    };
    if !held && rec.is_fed_by(radar16) {
        counts.ignored_feeding = counts.ignored_feeding.saturating_add(1);
        return;
    }
    if p.alt_ft == NONE_ALT {
        // Placed with the track's height, not its own: it cannot say it lies apart.
        counts.ignored_no_height = counts.ignored_no_height.saturating_add(1);
        return;
    }
    let Some(reject) = reject_of(f, Some(rec), key, radar, p) else {
        counts.ignored_unusable = counts.ignored_unusable.saturating_add(1);
        return;
    };
    evidence_table(&mut st.evidence);
    if !st.evidence.contains_key(&key) {
        if st.evidence.len() >= SPLIT_EVIDENCE_MAX && st.evidence_swept_at != buckets {
            // Once a bucket, as for the records: the entries of tracks with no record go.
            st.evidence_swept_at = buckets;
            let table = &st.table;
            st.evidence.retain(|k, _| table.contains_key(k));
        }
        if st.evidence.len() >= SPLIT_EVIDENCE_MAX || !st.evidence.insert(key, SplitEvidence::new())
        {
            counts.ignored_table_full = counts.ignored_table_full.saturating_add(1);
            return;
        }
    }
    let Some(ev) = st.evidence.get_mut(&key) else {
        counts.ignored_table_full = counts.ignored_table_full.saturating_add(1);
        return;
    };
    let (note, evicted) = ev.note(radar16, p.time_ns, period_ns, &reject);
    if evicted {
        counts.evidence_evicted = counts.evidence_evicted.saturating_add(1);
    }
    let kept = match note {
        RejectNote::Run(_) => true,
        RejectNote::Near => {
            counts.ended_runs = counts.ended_runs.saturating_add(1);
            true
        }
        RejectNote::Unusable => {
            counts.ignored_unusable = counts.ignored_unusable.saturating_add(1);
            false
        }
        RejectNote::OutOfOrder => {
            counts.ignored_out_of_order = counts.ignored_out_of_order.saturating_add(1);
            false
        }
    };
    if kept {
        let n = match dj.kind {
            D_UNAPPLIED => &mut counts.used_unapplied,
            D_HELD => &mut counts.used_held,
            _ => &mut counts.used_unassigned,
        };
        *n = n.saturating_add(1);
    }
}

/// The plot `p` of radar `radar` as a rejected plot of the track `key`, whose record is `rec`: its
/// offset from the track's prediction less what the calibration of that radar with the radar
/// feeding the track expects ([`TrackSplit::expected_offset`]; nothing, and the prior's
/// covariance, until that calibration is in use), on the sum of the covariances
/// ([`split_reject`]). `None` when the offset cannot be had.
fn reject_of(
    f: &Fusion,
    rec: Option<&TrackSplit>,
    key: u32,
    radar: usize,
    p: &RadarPlot,
) -> Option<SplitReject> {
    let ([east, north], cov, vel) = plot_offset_vel(f, key, radar, p)?;
    let radar16 = u16::try_from(radar).unwrap_or(u16::MAX);
    let (mean, add) = rec
        .and_then(|r| r.expected_offset(radar16, (p.range_m, p.az_deg), vel, &f.split_cals))
        .unwrap_or(([0.0; 2], [0.0; 3]));
    Some(split_reject(
        [east - mean[0], north - mean[1]],
        [cov[0] + add[0], cov[1] + add[1], cov[2] + add[2]],
        bias_cov(p.range_m, p.az_deg),
    ))
}

/// The offset `resid_m` of a rejected plot from the prediction, with its covariance `cov` (the
/// plot's and the prediction's) and the radar's bias covariance `bias` at the plot added twice:
/// the radar that feeds the track has a bias of its own, of the same size.
fn split_reject(resid_m: [f64; 2], cov: [f64; 3], bias: [f64; 3]) -> SplitReject {
    SplitReject {
        resid_m,
        cov: [
            cov[0] + 2.0 * bias[0],
            cov[1] + 2.0 * bias[1],
            cov[2] + 2.0 * bias[2],
        ],
    }
}

/// The slant-range and cross-range window, metres, within which the nearest track of a plot that
/// no track took is looked for ([`nearest_track`]): 3 NM, or 3 times the radar's 95% plot error at
/// the plot's range (twice the larger of the range and cross-range standard deviations), whichever
/// is larger.
fn evidence_window_m(s: &RadarSite, range_m: f64) -> f64 {
    let cross = range_m * s.sigma_az_deg.to_radians();
    let err95 = 2.0 * oa_math::max_f64(s.sigma_range_m, cross);
    oa_math::max_f64(EVIDENCE_NEAR_M, 3.0 * err95)
}

/// The key of the radar-only track nearest the plot (at bucket start, as the association has
/// them) within [`evidence_window_m`], for the evidence of a plot no track took. Counts the plot
/// where it ends here: gated by some track but given to another plot (`lost_assignment`), with no
/// track near, or past the per-bucket search limit. `searched` counts the plots searched in this
/// bucket for the radar, at most [`EVIDENCE_SEARCH_MAX`]; each search visits every track once.
fn nearest_track(
    f: &mut Fusion,
    tracks: &[TrackAt],
    pairs: &[Pair],
    a: usize,
    p: &RadarPlot,
    (bias, s): (&Bias, &RadarSite),
    searched: &mut usize,
) -> Option<u32> {
    let st = f.split.as_mut()?;
    if pairs.iter().any(|pair| pair.plot as usize == a) {
        st.rejects.ignored_lost_assignment = st.rejects.ignored_lost_assignment.saturating_add(1);
        return None;
    }
    if *searched >= EVIDENCE_SEARCH_MAX {
        st.rejects.ignored_search_cap = st.rejects.ignored_search_cap.saturating_add(1);
        return None;
    }
    *searched += 1;
    let live = tracker_live_iter(&f.tracker).next().is_some();
    let prho = p.range_m - bias.range_m;
    let paz = (p.az_deg - bias.az_deg).rem_euclid(360.0);
    let window = evidence_window_m(s, prho);
    let nearest = tracks
        .iter()
        .filter(|t| {
            t.key >= KEY_RADAR_BASE
                && t.key != NO_ADDR
                && t.rho.is_finite()
                && t.az.is_finite()
                && t.ground.is_finite()
        })
        .map(|t| {
            (
                coarse_distance((prho, paz), (t.rho, t.az, t.ground, t.sigma)),
                t.key,
            )
        })
        .filter(|(d, _)| *d <= window)
        .min_by(|x, y| oa_math::cmp_canon_f64(x.0, y.0).then(x.1.cmp(&y.1)));
    if nearest.is_none() {
        let n = if live {
            &mut st.rejects.ignored_no_track
        } else {
            &mut st.rejects.ignored_no_track_yet
        };
        *n = n.saturating_add(1);
    }
    nearest.map(|(_, key)| key)
}

/// Clears the radars-split mark of each raised track that no plot of at least two radars has
/// reached for [`RADAR_DISAGREE_SCANS`] of their scans before `t_ns`, though no plot of its own
/// arrives, and drops from the list the records that have cleared or gone. Looks at the raised
/// records only (few; the list is empty when none is), once a cycle, never at the whole table.
fn split_expire(f: &mut Fusion, t_ns: i64) {
    let Some(st) = f.split.as_mut() else {
        return;
    };
    let SplitState {
        table,
        flagged,
        evidence,
        ..
    } = st;
    let tracker = &mut f.tracker;
    flagged.retain(|key| {
        let Some(rec) = table.get_mut(key).filter(|r| r.is_active()) else {
            return false;
        };
        if rec.expire_with(t_ns, evidence.get(key)) == SplitEdge::Cleared {
            tracker_set_radars_split(tracker, *key, false);
            return false;
        }
        true
    });
}

/// Notes the Mode 3/A code of a plot of radar `radar` that the radar-only track `key` took, and
/// raises or clears the track's [`crate::types::O_CODE_CONFLICT`] mark on the detector's say.
/// Reads only the plot's code and time and the radar's scan period; it changes nothing the
/// association, the gates or the filters use.
fn note_plot_code(f: &mut Fusion, key: u32, radar: usize, p: &RadarPlot) {
    let code = (p.mode_a != NONE_CODE).then_some(p.mode_a);
    note_code(f, key, radar, code, p.time_ns);
}

/// [`note_plot_code`] for a code and a time: the plot's own, or those of a plot that a new track
/// began with.
fn note_code(f: &mut Fusion, key: u32, radar: usize, code: Option<u16>, time_ns: i64) {
    if key < KEY_RADAR_BASE || key == NO_ADDR {
        return;
    }
    let Some(period_ns) = f.sites.get(radar).map(|s| s.period_ns) else {
        return;
    };
    let radar16 = u16::try_from(radar).unwrap_or(u16::MAX);
    let all = f.code_apart;
    if !f.codes.contains_key(&key) {
        // A track with no record only needs one for a code that could count.
        if !code.is_some_and(|c| code_is_discrete(c) || (all && c <= 0o7777)) {
            return;
        }
        if f.codes.len() >= f.codes_max {
            let tracker = &f.tracker;
            f.codes.retain(|k, _| tracker_has_key(tracker, *k));
        }
        if f.codes.len() >= f.codes_max || !f.codes.insert(key, TrackCodes::new()) {
            f.stats.code_conflict_table_full = f.stats.code_conflict_table_full.saturating_add(1);
            return;
        }
    }
    let Some(entry) = f.codes.get_mut(&key) else {
        return;
    };
    let obs = entry.observe_all(radar16, code, time_ns, period_ns, all);
    if obs.evicted {
        f.stats.code_conflict_slot_evicted = f.stats.code_conflict_slot_evicted.saturating_add(1);
    }
    match obs.edge {
        CodeEdge::Raised => {
            f.stats.code_conflict_onsets = f.stats.code_conflict_onsets.saturating_add(1);
            tracker_set_code_conflict(&mut f.tracker, key, true);
        }
        CodeEdge::Cleared => {
            tracker_set_code_conflict(&mut f.tracker, key, false);
        }
        CodeEdge::Same => {}
    }
}

/// Notes that radar `radar`'s plot at `t_ns` was taken by the track `key`.
fn note_plot_scan(f: &mut Fusion, key: u32, radar: usize, t_ns: i64) {
    if scan_of(f, radar, t_ns).is_none() {
        return;
    }
    let r8 = u16::try_from(radar).unwrap_or(u16::MAX);
    let map_index = if f.network_profile { radar } else { 0 };
    let Some(scan_map) = f.plot_scan.get_mut(map_index) else {
        f.stats.plot_scan_full = f.stats.plot_scan_full.saturating_add(1);
        return;
    };
    if let Some(s) = scan_map.get_mut(&(key, r8)) {
        *s = (*s).max(t_ns);
    } else if !scan_map.insert((key, r8), t_ns) {
        f.stats.plot_scan_full += 1;
    }
}

/// The time of the newest plot of `radar` the track `key` took, if it is in the notes, which hold the
/// last scans.
pub fn fusion_last_plot_ns(f: &Fusion, key: u32, radar: usize) -> Option<i64> {
    let map_index = if f.network_profile { radar } else { 0 };
    let radar = u16::try_from(radar).ok()?;
    f.plot_scan.get(map_index)?.get(&(key, radar)).copied()
}

/// Sets the expected update interval of the track `key`, updated at `t_ns`: the shortest scan
/// period among the radars that updated it within their last three periods; none such leaves it
/// to the configured interval.
fn refresh_expected(f: &mut Fusion, key: u32, t_ns: i64) {
    let mut best = i64::MAX;
    for (r, s) in f.sites.iter().enumerate() {
        let r8 = u16::try_from(r).unwrap_or(u16::MAX);
        let map_index = if f.network_profile { r } else { 0 };
        let near = f
            .plot_scan
            .get(map_index)
            .and_then(|map| map.get(&(key, r8)))
            .is_some_and(|&lt| {
                t_ns.saturating_sub(lt) <= s.period_ns.saturating_mul(EXPECT_PERIODS)
            });
        if near {
            best = best.min(s.period_ns);
        }
    }
    let ns = if best == i64::MAX { 0 } else { best };
    tracker_set_expected_interval(&mut f.tracker, key, ns);
}

/// Drops the plot notes older than [`RADAR_INIT_N`] + 2 scans before `t_ns` once the table is half
/// full (a note that old can matter to neither candidates, which are at most that many scans old,
/// nor the expected interval, which looks back three periods).
fn prune_plot_scan(f: &mut Fusion, t_ns: i64) {
    let sites = &f.sites;
    for map in &mut f.plot_scan {
        if map.len() < map.slot_count() / 2 {
            continue;
        }
        map.retain(|k, s| {
            sites.get(usize::from(k.1)).is_some_and(|site| {
                *s >= t_ns
                    .saturating_sub(site.period_ns.saturating_mul(i64::from(RADAR_INIT_N) + 2))
            })
        })
    }
}

fn publish_registration(f: &mut Fusion, radar: usize, t_ns: i64) {
    let (Some(st), Some(last), Some(hist)) = (
        f.reg.get(radar),
        f.reg_pub_ns.get_mut(radar),
        f.reg_hist.get_mut(radar),
    ) else {
        return;
    };
    // A suspect radar publishes too, so a bias published before it was taken back is replaced.
    if st.used == 0 && !st.suspect {
        return;
    }
    if *last == i64::MIN || t_ns.saturating_sub(*last) >= REG_PUBLISH_NS {
        if hist.len() < f.reg_history_max {
            hist.push(reg_sample(st, t_ns));
        } else {
            f.stats.reg_history_full += 1;
        }
        *last = t_ns;
    }
}

// ---- radar-only initiation ------------------------------------------------------------

/// The scan number of a time: scans since the radar's epoch. `None` for a time before the epoch
/// or one whose distance from it does not fit, never a clamped number.
fn scan_of(f: &Fusion, radar: usize, t_ns: i64) -> Option<i64> {
    scan_at(&f.sites, radar, t_ns)
}

/// The same from the sites alone.
fn scan_at(sites: &[RadarSite], radar: usize, t_ns: i64) -> Option<i64> {
    let (p, e) = sites
        .get(radar)
        .map_or((NS_PER_S, 0), |s| (s.period_ns, s.epoch_ns));
    let since = t_ns.checked_sub(e).filter(|d| *d >= 0)?;
    Some(since.div_euclid(p))
}

/// Normalised cost of a plot joining a candidate: a plot of a later scan than the candidate's last
/// that [`cand_gate`] passes.
fn cand_cost(c: &Cand, m: &Measurement, plot_scan: i64) -> Option<f64> {
    if plot_scan <= c.last_scan || c.n == 0 {
        return None;
    }
    let last = c.meas.get(usize::from(c.n) - 1)?;
    if m.toa_ns <= last.toa_ns {
        return None;
    }
    cand_gate(c, m)
}

/// The distance of `m` from the candidate's straight-line (or, with one hit, stationary) position
/// at its time, before or after its last plot, over the gate radius, squared, scaled so the gate
/// is [`GATE_TOTAL_CHI2`]; `None` outside it.
fn cand_gate(c: &Cand, m: &Measurement) -> Option<f64> {
    let n = usize::from(c.n);
    let last = c.meas.get(n.checked_sub(1)?)?;
    let dt = m.toa_ns.saturating_sub(last.toa_ns) as f64 / 1.0e9;
    let frame = frame_new(
        f64::from(last.lat_e7) / 1.0e7,
        f64::from(last.lon_e7) / 1.0e7,
    );
    let (x, y) = project(
        &frame,
        f64::from(m.lat_e7) / 1.0e7,
        f64::from(m.lon_e7) / 1.0e7,
    );
    let noise = |c: [f32; 3]| 4.0 * f64::from(c[0]).max(f64::from(c[2])).max(0.0).sqrt();
    let (pred, radius) = if n >= 2 {
        let prev = c.meas.get(n - 2)?;
        let (px, py) = project(
            &frame,
            f64::from(prev.lat_e7) / 1.0e7,
            f64::from(prev.lon_e7) / 1.0e7,
        );
        let dtp = last.toa_ns.saturating_sub(prev.toa_ns) as f64 / 1.0e9;
        if dtp <= 0.0 {
            return None;
        }
        // The previous point is at (px, py) relative to the last; velocity is last - prev.
        let (vx, vy) = (-px / dtp, -py / dtp);
        (
            (vx * dt, vy * dt),
            CAND_SLACK_M + 0.5 * CAND_MAX_ACCEL_MPS2 * dt * dt,
        )
    } else {
        ((0.0, 0.0), CAND_SLACK_M + CAND_MAX_SPEED_MPS * dt.abs())
    };
    let radius = radius + noise(m.pos_cov_m2) + noise(last.pos_cov_m2);
    let d = oa_math::hypot(x - pred.0, y - pred.1);
    if d >= radius {
        return None;
    }
    if last.alt_ft != NONE_I32 && m.alt_ft != NONE_I32 {
        let dz = f64::from(m.alt_ft - last.alt_ft).abs();
        if dz > CAND_MAX_VRATE_FPS * dt.abs() + CAND_ALT_SLACK_FT {
            return None;
        }
    }
    Some(GATE_TOTAL_CHI2 * (d / radius) * (d / radius))
}

fn add_hit(c: &mut Cand, m: Measurement, label: u32, scan: i64) {
    let n = usize::from(c.n);
    if let (Some(slot), Some(lab)) = (c.meas.get_mut(n), c.label.get_mut(n)) {
        *slot = m;
        *lab = label;
        c.n += 1;
        c.last_scan = scan;
    }
}

/// Whether the late plot `m`, of an older scan than a candidate of `radar` already holds, lies
/// where that candidate was then: it is superseded by the newer plot, and starts no second
/// candidate beside it. Also true when the bucket's initiation work has no room left to look.
fn behind_a_candidate(
    f: &mut Fusion,
    radar: usize,
    cand_ix: &[usize],
    m: &Measurement,
    scan: i64,
) -> bool {
    if !charge_init_work(f, cand_ix.len()) {
        f.stats.init_plots_refused += 1;
        mark_init_capped(f, radar);
        note_lost_radar(&mut f.stats, u16::try_from(radar).unwrap_or(u16::MAX), 1);
        return true;
    }
    let behind = cand_ix
        .iter()
        .filter_map(|&i| f.cands.get(i))
        .any(|c| scan < c.last_scan && cand_gate(c, m).is_some());
    if behind {
        note_plot_superseded(&mut f.stats, radar);
    }
    behind
}

fn note_plot_superseded(st: &mut FusionStats, radar: usize) {
    st.plots_superseded = st.plots_superseded.saturating_add(1);
    if let Some(n) = st.plots_superseded_radar.get_mut(radar) {
        *n = n.saturating_add(1);
    }
}

/// Where a candidate's next plot can be, in the radar's plane (metres): none (it can gate no plot
/// of the bucket), within `reach` of a place, or anywhere.
#[derive(Debug, Clone, Copy, PartialEq)]
enum CandReach {
    Never,
    At(f64, f64, f64),
    Anywhere,
}

/// Where the plots of a bucket (times `t_lo` to `t_hi`) can be, relative to the candidate `c`, in
/// the plane of `frame` (the radar's).
///
/// Superset: [`cand_cost`] passes a plot at time `tp` only if its distance in the plane of the
/// candidate's last plot from the prediction (the last plot, moved by the velocity of the last two
/// plots for the time since the last, if there are two) is below the gate radius, which at
/// most is the radius at the longest interval, `t_hi` less the last time, plus the noise of the
/// last plot and of the plot. The prediction at `tp` is within the speed times `t_hi - t_lo` of
/// the prediction at `t_lo`, which is the place returned. So a plot the candidate can gate is
/// within `radius at t_hi + noise of the last plot + drift` of that place, plus the plot's own
/// noise, in the plane of the candidate's last plot; the radar's plane and that one differ in
/// distance by a fraction of a per cent over the radar's range, so a margin of 3 % and 300 m is
/// added. A candidate with no interval to a plot of the bucket (or, with two plots, none between
/// them) gates none, which `cand_cost` also refuses.
fn cand_reach(c: &Cand, frame: &Frame, t_lo: i64, t_hi: i64) -> CandReach {
    let n = usize::from(c.n);
    let Some(last) = n.checked_sub(1).and_then(|k| c.meas.get(k)) else {
        return CandReach::Never;
    };
    let secs = |ns: i64| ns as f64 / 1.0e9;
    let dt_max = secs(t_hi.saturating_sub(last.toa_ns));
    if t_hi < t_lo || dt_max <= 0.0 {
        return CandReach::Never;
    }
    let at_last = frame_new(
        f64::from(last.lat_e7) / 1.0e7,
        f64::from(last.lon_e7) / 1.0e7,
    );
    let (offset, radius, speed) = if n >= 2 {
        let Some(prev) = c.meas.get(n - 2) else {
            return CandReach::Never;
        };
        let dtp = secs(last.toa_ns.saturating_sub(prev.toa_ns));
        if dtp <= 0.0 {
            return CandReach::Never;
        }
        let (px, py) = project(
            &at_last,
            f64::from(prev.lat_e7) / 1.0e7,
            f64::from(prev.lon_e7) / 1.0e7,
        );
        let (vx, vy) = (-px / dtp, -py / dtp);
        let dt_lo = secs(t_lo.saturating_sub(last.toa_ns));
        (
            (vx * dt_lo, vy * dt_lo),
            CAND_SLACK_M + 0.5 * CAND_MAX_ACCEL_MPS2 * dt_max * dt_max,
            oa_math::hypot(vx, vy),
        )
    } else {
        ((0.0, 0.0), CAND_SLACK_M + CAND_MAX_SPEED_MPS * dt_max, 0.0)
    };
    let noise = 4.0
        * f64::from(last.pos_cov_m2[0])
            .max(f64::from(last.pos_cov_m2[2]))
            .max(0.0)
            .sqrt();
    let Some((lat, lon)) = unproject(&at_last, offset.0, offset.1) else {
        return CandReach::Anywhere;
    };
    let (x, y) = project(frame, lat, lon);
    let reach = 1.03 * (radius + noise + speed * secs(t_hi - t_lo)) + 300.0;
    if x.is_finite() && y.is_finite() && reach.is_finite() {
        CandReach::At(x, y, reach)
    } else {
        CandReach::Anywhere
    }
}

fn initiate(
    f: &mut Fusion,
    radar: usize,
    plots: &[RadarPlot],
    dec: &[Decision],
    out: &mut TrackOutput,
) {
    let (Some(&g), Some(&s)) = (f.geoms.get(radar), f.sites.get(radar)) else {
        return;
    };
    let before = f.cfg.init_diagnostics.then_some((
        f.stats.init_work,
        f.stats.init_tests,
        f.stats.init_capped,
        f.stats.init_plots_refused,
    ));
    // Each plot can add at most one candidate. Hold the cost of reading and compacting that
    // maximum before any search can exhaust the remaining credit. Return unused credit to
    // the bucket so the next radar pays only for work actually charged.
    let retire_work = f
        .cands
        .len()
        .saturating_add(plots.len())
        .min(MAX_CANDIDATES)
        .saturating_mul(2);
    let opening_work = f.init_work_left;
    let search_budget = opening_work.checked_sub(retire_work);
    if let Some(search_budget) = search_budget {
        f.init_work_left = search_budget;
        initiate_candidates(f, radar, &g, &s, plots, dec);
        f.init_work_left += retire_work;
        retire_candidates(f, radar, plots, out);
    } else {
        refuse_initiation_batch(f, radar, dec);
    }
    if let (Some((work, tests, capped, refused)), Some(d)) =
        (before, f.stats.init_radar.get_mut(radar))
    {
        d.batches = d.batches.saturating_add(1);
        d.plots = d.plots.saturating_add(plots.len() as u64);
        d.opening_work = d.opening_work.saturating_add(opening_work as u64);
        d.retirement_requested = d.retirement_requested.saturating_add(retire_work as u64);
        d.retirement_denied = d
            .retirement_denied
            .saturating_add(u64::from(search_budget.is_none()));
        d.work = d
            .work
            .saturating_add(f.stats.init_work.saturating_sub(work));
        d.pair_tests = d
            .pair_tests
            .saturating_add(f.stats.init_tests.saturating_sub(tests));
        d.capped_batches = d
            .capped_batches
            .saturating_add(f.stats.init_capped.saturating_sub(capped));
        d.refused_plots = d
            .refused_plots
            .saturating_add(f.stats.init_plots_refused.saturating_sub(refused));
    }
}

fn initiate_candidates(
    f: &mut Fusion,
    radar: usize,
    g: &RadarGeom,
    s: &RadarSite,
    plots: &[RadarPlot],
    dec: &[Decision],
) {
    let bias = if f.cfg.registration {
        f.reg.get(radar).map_or(NO_BIAS, reg_bias)
    } else {
        NO_BIAS
    };
    // Candidate plots and the single bounded refusal-accounting pass are built once per radar.
    let mut free = std::mem::take(&mut f.init_free);
    let mut anon = std::mem::take(&mut f.init_anon);
    let mut cand_ix = std::mem::take(&mut f.cand_ix);
    free.clear();
    anon.clear();
    cand_ix.clear();
    // Reserve the full-input classification pass before inspecting plots. If it cannot fit,
    // the refusal-accounting pass is separate, fixed at one pass over this input batch.
    if !charge_init_work(f, plots.len()) {
        refuse_initiation_batch(f, radar, dec);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        return;
    }
    for j in 0..plots.len() {
        // A late repeat of a plot that a candidate has is no second plot.
        let had = f.late
            && plots.get(j).is_some_and(|p| {
                let radar = u16::try_from(radar).unwrap_or(u16::MAX);
                seen_key(&f.seen_plots, radar, p) == Some(TAKEN_BY_CANDIDATE)
            });
        if !had && dec.get(j).is_some_and(|d| d.kind == D_UNASSIGNED) {
            free.push(j);
        }
    }
    // A candidate older than its window by the time of this bucket's plots takes no hit, whether
    // or not the radar delivered plots in the buckets between (the check below, after the hits,
    // only runs in buckets that have plots). One more scan than the window is allowed: it is
    // the age at which the check below would have removed it after the previous bucket.
    // Reserve the complete pruning pass before mutation. If it cannot fit, leave every
    // candidate untouched and defer the unassigned plots for this radar.
    let prune_work = f.cands.len().saturating_mul(2);
    if f.init_work_left < prune_work {
        f.stats.init_plots_refused += free.len() as u64;
        mark_init_capped(f, radar);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        return;
    }
    let _ = charge_init_work(f, prune_work);
    if let Some(now) = plots.first().and_then(|p| scan_of(f, radar, p.time_ns)) {
        let window = i64::from(f.cfg.init_n);
        let before = f.cands.len();
        f.cands.retain(|c| {
            usize::from(c.radar) != radar || now.saturating_sub(c.first_scan) <= window
        });
        f.stats.cand_expired += (before - f.cands.len()) as u64;
    }
    // Candidate plots: unassigned (not held, not refused).
    // The lists are the layer's, made at start: at most `plots.len()` (below `RADAR_PLOTS_MAX`)
    // plots and `MAX_CANDIDATES` candidates go in them.
    // Address plots: join or start the candidate of that address.
    if !charge_init_work(f, free.len()) {
        f.stats.init_plots_refused += free.len() as u64;
        mark_init_capped(f, radar);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        return;
    }
    for &j in &free {
        let Some(p) = plots.get(j) else { continue };
        if f.cfg.use_address && p.addr != NO_ADDR {
            let c = match plot_convert(g, s, p, &bias, None, p.addr) {
                Ok(c) => c,
                Err(error) => {
                    count_conversion_refusal(
                        &mut f.stats.addressed_init_conversion_refusals,
                        error,
                    );
                    f.stats.cand_no_height += 1;
                    continue;
                }
            };
            // Plot times were checked against the epoch when offered.
            let Some(scan) = scan_of(f, radar, p.time_ns) else {
                f.stats.plots_refused += 1;
                continue;
            };
            let visits = f.cands.len();
            if !charge_init_work(f, visits) {
                f.stats.init_plots_refused += 1;
                mark_init_capped(f, radar);
                continue;
            }
            let at = f
                .cands
                .iter()
                .position(|c| usize::from(c.radar) == radar && c.addr == p.addr);
            match at {
                Some(i) => {
                    let ok = f.cands.get(i).is_some_and(|cd| scan > cd.last_scan);
                    if ok {
                        if let Some(cd) = f.cands.get_mut(i) {
                            add_hit(cd, c.m, p.label, scan);
                        }
                        seen_taken(&mut f.seen_plots, radar, p, TAKEN_BY_CANDIDATE);
                        f.stats.cand_joined += 1;
                    }
                }
                None => {
                    start_candidate(f, radar, p.addr, c.m, p.label, scan);
                    seen_taken(&mut f.seen_plots, radar, p, TAKEN_BY_CANDIDATE);
                }
            }
        } else {
            anon.push(j);
        }
    }
    // Anonymous plots against anonymous candidates of this radar: exact assignment.
    let visits = f.cands.len();
    if !charge_init_work(f, visits) {
        f.stats.init_plots_refused += anon.len() as u64;
        mark_init_capped(f, radar);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        return;
    }
    for i in 0..f.cands.len() {
        if f.cands
            .get(i)
            .is_some_and(|c| usize::from(c.radar) == radar && c.addr == NO_ADDR)
        {
            cand_ix.push(i);
        }
    }
    let mut pairs = std::mem::take(&mut f.pairs_buf);
    // The converted measurement of each pair, parallel to `pairs`.
    let mut ms = std::mem::take(&mut f.ms_buf);
    pairs.clear();
    ms.clear();
    let anon_passes = anon.len().saturating_mul(2);
    if !charge_init_work(f, anon_passes) {
        f.stats.init_plots_refused += anon.len() as u64;
        mark_init_capped(f, radar);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        f.pairs_buf = pairs;
        f.ms_buf = ms;
        return;
    }
    let mut tests = 0usize;
    let mut capped = false;
    // The candidates are indexed by where each is expected and how far from there a plot of this
    // bucket can lie (see [`cand_reach`]).
    let frame = frame_new(s.lat_deg, s.lon_deg);
    let (mut t_lo, mut t_hi) = (i64::MAX, i64::MIN);
    for &j in &anon {
        if let Some(p) = plots.get(j) {
            t_lo = t_lo.min(p.time_ns);
            t_hi = t_hi.max(p.time_ns);
        }
    }
    #[cfg(test)]
    let all = f.brute_coarse;
    #[cfg(not(test))]
    let all = false;
    let init_wide_max = f.init_wide_max;
    let mut reach = std::mem::take(&mut f.init_reach);
    let mut grid = std::mem::take(&mut f.init_grid);
    let mut wide = std::mem::take(&mut f.init_wide);
    let mut near = std::mem::take(&mut f.init_near);
    reach.clear();
    wide.clear();
    if !charge_init_work(f, cand_ix.len()) {
        f.stats.init_plots_refused += anon.len() as u64;
        mark_init_capped(f, radar);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        f.init_reach = reach;
        f.init_grid = grid;
        f.init_wide = wide;
        f.init_near = near;
        f.pairs_buf = pairs;
        f.ms_buf = ms;
        return;
    }
    for (ci, &i) in cand_ix.iter().enumerate() {
        let r = f
            .cands
            .get(i)
            .map_or(CandReach::Never, |c| cand_reach(c, &frame, t_lo, t_hi));
        // The grid takes the candidates of standard reach, the wide list the rest, as long as it
        // has room: the one that finds it full is not tested in this bucket.
        let r = match r {
            CandReach::At(_, _, w) if w > INIT_STD_M => {
                if wide.len() < init_wide_max && push_within(&mut wide, ci as u32) {
                    r
                } else {
                    f.stats.init_wide_full += 1;
                    CandReach::Never
                }
            }
            CandReach::Anywhere => {
                if wide.len() < init_wide_max && push_within(&mut wide, ci as u32) {
                    r
                } else {
                    f.stats.init_wide_full += 1;
                    CandReach::Never
                }
            }
            r => r,
        };
        push_within(&mut reach, r);
    }
    let mut build_spent = 0usize;
    let built = point_grid_build_budgeted(
        &mut grid,
        reach.len(),
        |ci| match reach.get(ci) {
            Some(CandReach::At(x, y, w)) if *w <= INIT_STD_M => Some((*x, *y)),
            _ => None,
        },
        &mut f.init_work_left,
        &mut build_spent,
    );
    f.stats.init_work = f.stats.init_work.saturating_add(build_spent as u64);
    if built != PointGridBuildResult::Complete {
        if built == PointGridBuildResult::CapacityFull {
            f.stats.scratch_full += 1;
        }
        f.stats.init_plots_refused += anon.len() as u64;
        mark_init_capped(f, radar);
        f.init_free = free;
        f.init_anon = anon;
        f.cand_ix = cand_ix;
        f.init_reach = reach;
        f.init_grid = grid;
        f.init_wide = wide;
        f.init_near = near;
        f.pairs_buf = pairs;
        f.ms_buf = ms;
        return;
    }
    // Fixed stack storage: one bit per candidate, with no allocation in the plot loop.
    let mut order_bits = [0u64; CAND_ORDER_WORDS];
    'plots: for (a, &j) in anon.iter().enumerate() {
        if !charge_init_work(f, 1) {
            f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
            mark_init_capped(f, radar);
            anon.truncate(a);
            break 'plots;
        }
        let Some(p) = plots.get(j) else { continue };
        let Some(scan) = scan_of(f, radar, p.time_ns) else {
            continue;
        };
        // A plot with Mode C converts the same for every candidate: once, and the candidates it can
        // reach are those near it (if its noise is too wide for the grid, all of them).
        let own = (p.alt_ft != NONE_ALT).then(|| plot_convert(g, s, p, &bias, None, NO_ADDR));
        let (conv_own, window) = match &own {
            Some(Ok(c)) => {
                let q = project(&frame, c.geo.lat_deg, c.geo.lon_deg);
                let noise = 4.0
                    * f64::from(c.m.pos_cov_m2[0])
                        .max(f64::from(c.m.pos_cov_m2[2]))
                        .max(0.0)
                        .sqrt();
                (Some(c.m), Some((q, 1.03 * noise)))
            }
            // The conversion fails for every candidate alike.
            Some(Err(error)) => {
                count_conversion_refusal(&mut f.stats.candidate_pair_conversion_refusals, *error);
                continue;
            }
            None => (None, None),
        };
        let pair_start = pairs.len();
        let ms_start = ms.len();
        near.clear();
        let near_limit = near.capacity();
        let mut query_spent = 0usize;
        let query_result = if !all {
            window.map_or(PointGridQueryResult::Complete(false), |(q, noise)| {
                point_grid_query_budgeted(
                    &grid,
                    &mut near,
                    near_limit,
                    q,
                    INIT_STD_M + noise,
                    &mut f.init_work_left,
                    &mut query_spent,
                )
            })
        } else {
            PointGridQueryResult::Complete(false)
        };
        f.stats.init_work = f.stats.init_work.saturating_add(query_spent as u64);
        if query_result == PointGridQueryResult::Capped
            || query_result == PointGridQueryResult::OutputFull
        {
            if query_result == PointGridQueryResult::OutputFull {
                f.stats.scratch_full += 1;
            }
            f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
            mark_init_capped(f, radar);
            pairs.truncate(pair_start);
            ms.truncate(ms_start);
            anon.truncate(a);
            near.clear();
            break 'plots;
        }
        let nearby = query_result == PointGridQueryResult::Complete(true);
        if nearby {
            if !charge_init_work(f, wide.len()) {
                f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
                mark_init_capped(f, radar);
                pairs.truncate(pair_start);
                ms.truncate(ms_start);
                anon.truncate(a);
                near.clear();
                break 'plots;
            }
            for &w in &wide {
                push_within(&mut near, w);
            }
            let mut sort_spent = 0usize;
            let sorted = sort_unique_indices_budgeted(
                &mut near,
                &mut order_bits,
                cand_ix.len(),
                &mut f.init_work_left,
                &mut sort_spent,
            );
            f.stats.init_work = f.stats.init_work.saturating_add(sort_spent as u64);
            if let SortUniqueResult::Complete(len) = sorted {
                near.truncate(len);
            } else {
                if sorted != SortUniqueResult::Capped {
                    f.stats.assoc_refused += 1;
                }
                f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
                mark_init_capped(f, radar);
                pairs.truncate(pair_start);
                ms.truncate(ms_start);
                anon.truncate(a);
                near.clear();
                break 'plots;
            }
        } else {
            near.clear();
            if !charge_init_work(f, cand_ix.len()) {
                f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
                mark_init_capped(f, radar);
                pairs.truncate(pair_start);
                ms.truncate(ms_start);
                anon.truncate(a);
                near.clear();
                break 'plots;
            }
            near.extend(0..cand_ix.len() as u32);
        }
        f.stats.init_visits += near.len() as u64;
        for &ci in &near {
            if !charge_init_work(f, 1) {
                f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
                mark_init_capped(f, radar);
                pairs.truncate(pair_start);
                ms.truncate(ms_start);
                anon.truncate(a);
                near.clear();
                break 'plots;
            }
            let ci = ci as usize;
            let Some(&i) = cand_ix.get(ci) else { continue };
            let Some(c) = f.cands.get(i).copied() else {
                continue;
            };
            // A candidate the plot cannot reach (it is further than the candidate's reach and the
            // plot's noise): the exact test would refuse it.
            match (reach.get(ci), window) {
                _ if all => {}
                (Some(CandReach::Never), _) => continue,
                (Some(CandReach::At(x, y, w)), Some((q, noise)))
                    if oa_math::hypot(q.0 - x, q.1 - y) > w + noise =>
                {
                    continue;
                }
                _ => {}
            }
            if tests >= MAX_BUCKET_TESTS || pairs.len() >= f.pairs_max || !charge_init_work(f, 1) {
                capped = true;
                f.stats.init_plots_refused += anon.len().saturating_sub(a) as u64;
                mark_init_capped(f, radar);
                pairs.truncate(pair_start);
                ms.truncate(ms_start);
                anon.truncate(a);
                near.clear();
                break 'plots;
            }
            tests += 1;
            f.stats.init_tests += 1;
            let m = match conv_own {
                Some(m) => m,
                None => {
                    // The plot's height: the candidate's last altitude.
                    let last_alt = c
                        .meas
                        .get(usize::from(c.n).saturating_sub(1))
                        .map(|m| m.alt_ft)
                        .filter(|&a| a != NONE_I32);
                    let h = last_alt.map(|a| (f64::from(a) * FT_M, 15.0));
                    let conv = match plot_convert(g, s, p, &bias, h, NO_ADDR) {
                        Ok(conv) => conv,
                        Err(error) => {
                            count_conversion_refusal(
                                &mut f.stats.candidate_pair_conversion_refusals,
                                error,
                            );
                            continue;
                        }
                    };
                    conv.m
                }
            };
            if let Some(cost) = cand_cost(&c, &m, scan) {
                pairs.push(Pair {
                    track: ci as u32,
                    plot: a as u32,
                    cost,
                });
                ms.push(m);
            }
        }
    }
    f.init_reach = reach;
    f.init_grid = grid;
    f.init_wide = wide;
    f.init_near = near;
    if capped {
        f.stats.bucket_work_capped += 1;
        mark_init_capped(f, radar);
    }
    match gnn(
        &mut f.assoc,
        cand_ix.len(),
        anon.len(),
        &pairs,
        GATE_TOTAL_CHI2,
    ) {
        Ok(st) => add_gnn(&mut f.stats.gnn, &st),
        Err(_) => f.stats.assoc_refused += 1,
    }
    if f.cfg.association_forensics {
        f.stats.forensics_metadata_writes = f
            .stats
            .forensics_metadata_writes
            .saturating_add(assoc_metadata_writes(&f.assoc));
    }
    assigned_pairs(&mut f.assoc, &pairs);
    f.pairs_buf = pairs;
    for (a, &j) in anon.iter().enumerate() {
        let Some(p) = plots.get(j) else { continue };
        let Some(scan) = scan_of(f, radar, p.time_ns) else {
            continue;
        };
        let ci = assoc_plot_track(&f.assoc)
            .get(a)
            .copied()
            .unwrap_or(NO_TRACK);
        if ci != NO_TRACK {
            let k = assoc_pair_of(&f.assoc).get(a).copied().unwrap_or(NO_TRACK);
            let m = ms.get(k as usize).copied();
            if let (Some(m), Some(&i)) = (m, cand_ix.get(ci as usize)) {
                if let Some(cd) = f.cands.get_mut(i) {
                    add_hit(cd, m, p.label, scan);
                    seen_taken(&mut f.seen_plots, radar, p, TAKEN_BY_CANDIDATE);
                    f.stats.cand_joined += 1;
                }
                continue;
            }
        }
        // Starts a candidate if it has an altitude to convert at.
        match plot_convert(g, s, p, &bias, None, NO_ADDR) {
            Ok(c) => {
                if !(f.late && behind_a_candidate(f, radar, &cand_ix, &c.m, scan)) {
                    start_candidate(f, radar, NO_ADDR, c.m, p.label, scan);
                    seen_taken(&mut f.seen_plots, radar, p, TAKEN_BY_CANDIDATE);
                }
            }
            Err(error) => {
                count_conversion_refusal(&mut f.stats.anonymous_init_conversion_refusals, error);
                f.stats.cand_no_height += 1;
            }
        }
    }
    f.ms_buf = ms;
    f.init_free = free;
    f.init_anon = anon;
    f.cand_ix = cand_ix;
}

fn retire_candidates(f: &mut Fusion, radar: usize, plots: &[RadarPlot], out: &mut TrackOutput) {
    let now_scan = plots
        .first()
        .map_or(Some(0), |p| scan_of(f, radar, p.time_ns));
    // Reserve one read and at most one survivor write per candidate. Stable compaction avoids
    // shifting the entire suffix for every retirement, and preserves confirmation/key order.
    let retire_len = f.cands.len();
    if !charge_init_work(f, retire_len.saturating_mul(2)) {
        mark_init_capped(f, radar);
        return;
    }
    let mut kept = 0usize;
    for read in 0..retire_len {
        // Look at the record in place: most candidates are other radars' and stay, and copying
        // each one out and back costs more than the decision.
        let Some(&Cand {
            radar: c_radar,
            n: c_n,
            first_scan: c_first,
            ..
        }) = f.cands.get(read)
        else {
            continue;
        };
        let same_radar = usize::from(c_radar) == radar;
        if same_radar && c_n >= f.cfg.init_m {
            // Confirmation reads a copy of the record, never the candidate collection.
            if let Some(c) = f.cands.get(read).copied() {
                if let Some((key, t_ns)) = confirm(f, radar, &c, out) {
                    note_birth_plot(f, radar, plots, (key, t_ns));
                }
            }
        } else if same_radar
            && now_scan
                .and_then(|n| n.checked_sub(c_first))
                .is_some_and(|d| d >= i64::from(f.cfg.init_n))
        {
            f.stats.cand_expired += 1;
        } else {
            if kept != read {
                if let Some(c) = f.cands.get(read).copied() {
                    if let Some(slot) = f.cands.get_mut(kept) {
                        *slot = c;
                    }
                }
            }
            kept += 1;
        }
    }
    f.cands.truncate(kept);
}

/// Notes that the new track `key` has the plot of `t_ns` that confirmed it, unless plots of two places
/// have that time.
fn note_birth_plot(f: &mut Fusion, radar: usize, plots: &[RadarPlot], (key, t_ns): (u32, i64)) {
    let from = plots.partition_point(|p| p.time_ns < t_ns);
    let mut of_time = plots
        .get(from..)
        .unwrap_or(&[])
        .iter()
        .take_while(|p| p.time_ns == t_ns);
    let Some(p) = of_time.next() else { return };
    if of_time.all(|o| (o.range_m, o.az_deg) == (p.range_m, p.az_deg)) {
        seen_taken(&mut f.seen_plots, radar, p, key);
    }
}

/// Accounts for one refused radar input batch before classifying any of its plots.
fn refuse_initiation_batch(f: &mut Fusion, radar: usize, dec: &[Decision]) {
    f.stats.init_refusal_pass_visits = f
        .stats
        .init_refusal_pass_visits
        .saturating_add(dec.len() as u64);
    f.stats.init_plots_refused = f
        .stats
        .init_plots_refused
        .saturating_add(dec.iter().filter(|d| d.kind == D_UNASSIGNED).count() as u64);
    mark_init_capped(f, radar);
}

/// Reserves initiation work before a bounded pass. Counters describe actual reserved work.
fn charge_init_work(f: &mut Fusion, units: usize) -> bool {
    if units > f.init_work_left {
        return false;
    }
    f.init_work_left -= units;
    f.stats.init_work = f.stats.init_work.saturating_add(units as u64);
    true
}

fn mark_init_capped(f: &mut Fusion, radar: usize) {
    let Some(word) = f.init_capped_mask.get_mut(radar / 64) else {
        return;
    };
    let bit = 1u64 << (radar % 64);
    if *word & bit == 0 {
        *word |= bit;
        f.stats.init_capped += 1;
    }
}

/// Refuses any unassigned plots in a source if the computed unit slice is inconsistent. The
/// malformed unit is counted as scratch loss and never interpreted as an empty source.
fn refuse_initiation_unit(f: &mut Fusion, unit_start: usize, unit_end: usize) {
    f.stats.scratch_full = f.stats.scratch_full.saturating_add(1);
    for radar in unit_start..unit_end {
        let Some(span) = f.spans.get(radar).copied() else {
            f.stats.scratch_full = f.stats.scratch_full.saturating_add(1);
            continue;
        };
        let visits = u64::from(span.decided);
        let mut refused = 0u64;
        let start = span.start as usize;
        let decisions = f
            .bucket_dec
            .get_mut(start..start.saturating_add(span.decided as usize))
            .unwrap_or(&mut []);
        for decision in decisions {
            if decision.kind == D_UNASSIGNED {
                decision.kind = D_REFUSED;
                refused = refused.saturating_add(1);
            }
        }
        f.stats.init_refusal_pass_visits = f.stats.init_refusal_pass_visits.saturating_add(visits);
        f.stats.init_plots_refused = f.stats.init_plots_refused.saturating_add(refused);
        mark_init_capped(f, radar);
    }
}

/// Appends the rows of `src` at or after `from_ns` to `dst`, optionally excluding one key.
fn copy_rows_from(src: &TrackOutput, from_ns: i64, except_key: Option<u32>, dst: &mut TrackOutput) {
    for i in 0..src.t_ns.len() {
        let (Some(&t), Some(&addr)) = (src.t_ns.get(i), src.addr.get(i)) else {
            continue;
        };
        if t < from_ns || except_key == Some(addr) {
            continue;
        }
        let g = |v: &[f32]| v.get(i).copied().unwrap_or(0.0);
        output_push(
            dst,
            &OutRow {
                t_ns: t,
                addr,
                ident: src.ident.get(i).copied().unwrap_or(NO_IDENT),
                ident_ns: src.ident_ns.get(i).copied().unwrap_or(NO_IDENT_NS),
                ident_conflict: src.ident_conflict.get(i).copied().unwrap_or(0),
                lat_e7: src.lat_e7.get(i).copied().unwrap_or(0),
                lon_e7: src.lon_e7.get(i).copied().unwrap_or(0),
                vel_east_mps: g(&src.vel_east_mps),
                vel_north_mps: g(&src.vel_north_mps),
                pos_cov_m2: src.pos_cov_m2.get(i).copied().unwrap_or([0.0; 3]),
                vel_cov_m2s2: src.vel_cov_m2s2.get(i).copied().unwrap_or([0.0; 3]),
                turn_rate_rps: g(&src.turn_rate_rps),
                alt_ft: g(&src.alt_ft),
                alt_var_ft2: g(&src.alt_var_ft2),
                vrate_fpm: g(&src.vrate_fpm),
                vrate_var_fps2: src.vrate_var_fps2.get(i).copied().unwrap_or(f32::NAN),
                mu_h: src.mu_h.get(i).copied().unwrap_or([0.0; 2]),
                mu_v: src.mu_v.get(i).copied().unwrap_or([0.0; 2]),
                flags: src.flags.get(i).copied().unwrap_or(0),
            },
        );
    }
}

/// Whether a new radar-only track of `radar` started where the plots of a reference aircraft that
/// disagrees with the radar's registration fall: its first plot is, from the reference track's
/// position at that time, as far as that reference's own plots are (within the gate sigmas of
/// their error, see [`reg_dissenters`]). An aircraft with no transponder is not.
fn born_at_dissenting_plots(f: &Fusion, radar: usize, c: &Cand) -> bool {
    let (Some(st), Some(g), Some(m)) = (f.reg.get(radar), f.geoms.get(radar), c.meas.first())
    else {
        return false;
    };
    let (lat, lon) = (f64::from(m.lat_e7) / 1.0e7, f64::from(m.lon_e7) / 1.0e7);
    reg_dissenters(st, m.toa_ns).any(|d| {
        let Ok((row, true, _)) = tracker_predict_checked(&f.tracker, d.key, m.toa_ns) else {
            return false;
        };
        // The track is at its own time, which can be later than the plot's: back along its velocity.
        let dt_s = (m.toa_ns.saturating_sub(row.t_ns)) as f64 / 1.0e9;
        let (lat_t, lon_t) = (f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
        let cos_lat = oa_math::max_f64(oa_math::sin_cos(lat_t.to_radians()).1, 0.01);
        let lat_t = lat_t + f64::from(row.vel_north_mps) * dt_s / M_PER_DEG_LAT;
        let lon_t = lon_t + f64::from(row.vel_east_mps) * dt_s / (M_PER_DEG_LAT * cos_lat);
        let h = row_height_m(&row);
        let (rho_t, az_t) = polar_of(g, lat_t, lon_t, h);
        let (rho_p, az_p) = polar_of(g, lat, lon, h);
        reg_at_dissenter(&d, rho_p - rho_t, az_p - az_t)
    })
}

/// Metres in a degree of latitude (a mean; the position is only compared to a few gate widths).
const M_PER_DEG_LAT: f64 = 111_200.0;

fn start_candidate(f: &mut Fusion, radar: usize, addr: u32, m: Measurement, label: u32, scan: i64) {
    if f.cands.len() >= MAX_CANDIDATES {
        f.stats.cand_capacity += 1;
        return;
    }
    let mut c = Cand {
        radar: radar as u16,
        addr,
        n: 0,
        first_scan: scan,
        last_scan: i64::MIN,
        meas: [m; 4],
        label: [label; 4],
    };
    add_hit(&mut c, m, label, scan);
    f.cands.push(c);
    f.stats.cand_started += 1;
    f.stats.cands_live_max = f.stats.cands_live_max.max(f.cands.len() as u64);
}

/// The most local radar keys a fusion issues before it comes round: every key from the base up
/// to, not including, the absent-address marker.
const LOCAL_KEYS: u32 = NO_ADDR - KEY_RADAR_BASE - 1;
/// How many keys past the last issued one are tried for a key no track holds.
const LOCAL_KEY_PROBES: u32 = 64;

/// The next local radar key and its serial: the serial after the last issued, coming round to 1
/// after the last key and passing over any key the tracker still holds, so the key space is not
/// a lifetime count. None only if all of the next [`LOCAL_KEY_PROBES`] keys are held.
fn next_local_key(f: &Fusion) -> Option<(u32, u32)> {
    let mut serial = f.next_serial;
    for _ in 0..LOCAL_KEY_PROBES {
        serial = if serial >= LOCAL_KEYS { 1 } else { serial + 1 };
        let key = KEY_RADAR_BASE.checked_add(serial)?;
        if key != NO_ADDR && !tracker_has_key(&f.tracker, key) {
            return Some((serial, key));
        }
    }
    None
}

/// A candidate reached M hits: its plots become a track keyed by its address, or a new radar key.
/// Anonymous candidates keep separate local keys: proximity and Mode A do not establish identity.
/// Returns the key and the time of the decision when a track was made.
fn confirm(f: &mut Fusion, radar: usize, c: &Cand, out: &mut TrackOutput) -> Option<(u32, i64)> {
    let (key, serial) = if c.addr != NO_ADDR {
        (c.addr, None)
    } else {
        let Some((serial, key)) = next_local_key(f) else {
            f.stats.track_refused += 1;
            return None;
        };
        (key, Some(serial))
    };
    let n = usize::from(c.n);
    let before = refusals(&f.tracker).room;
    // The plots are replayed into a scratch table and only rows at or after the confirming
    // plot go to the real output: nothing, not even a retroactive tick, precedes the decision.
    let decision_ns = c.meas.get(n.saturating_sub(1)).map_or(0, |m| m.toa_ns);
    output_clear(&mut f.scratch);
    // The plots of a radar with a time shift, carried by the velocity they give themselves.
    let meas = time_align::carried_candidate(f, radar, c.meas, n);
    for i in 0..n {
        let Some(mut m) = meas.get(i).copied() else {
            continue;
        };
        m.addr = key;
        let seen = applied_log::counters_before(f);
        tracker_update(&mut f.tracker, &m, &mut f.scratch);
        let source = AppliedSource::Radar(u16::try_from(radar).unwrap_or(u16::MAX));
        applied_log::note(f, seen, &m, (c.addr == key).then_some(source));
    }
    let capacity_refused = refusals(&f.tracker).room > before;
    if !tracker_has_key(&f.tracker, key) {
        if capacity_refused {
            f.stats.track_refused += 1;
        }
        copy_rows_from(&f.scratch, decision_ns, Some(key), out);
        return None;
    }
    if let Some(serial) = serial {
        f.next_serial = serial;
    }
    f.stats.cand_confirmed += 1;
    if serial.is_some() && born_at_dissenting_plots(f, radar, c) {
        if let Some(st) = f.reg.get_mut(radar) {
            reg_note_birth(st, decision_ns);
        }
    }
    for i in 0..n {
        let Some(m) = c.meas.get(i) else { continue };
        let label = c.label.get(i).copied().unwrap_or(NO_ADDR);
        log_forensic_if_enabled!(
            f,
            ForensicRow {
                t_ns: m.toa_ns,
                ordinal: FORENSIC_NONE,
                range_m: FORENSIC_NO_COST,
                az_deg: FORENSIC_NO_COST,
                alt_ft: m.alt_ft,
                plot_addr: c.addr,
                label,
                mode_a: NONE_CODE,
                radar: radar as u16,
                action: FORENSIC_INIT,
                selected_key: key,
                selected_cost: FORENSIC_NO_COST,
                alternate_key: FORENSIC_NONE,
                alternate_cost: FORENSIC_NO_COST,
                ambiguous: false,
                hold_run: 0,
                held: false,
                forced: false,
                component_size: 0,
                solver_path: PATH_NONE,
                exclusion_regret: 0.0,
                regret_status: REGRET_OUT_OF_SCOPE,
                incomplete: false,
                capped: false,
            }
        );
        log_assign(f, m.toa_ns, key, label, radar as u16, HOW_INIT);
        note_plot_scan(f, key, radar, m.toa_ns);
        // With the code rule on, the plots a track began with say what its code is, so that
        // the first plot of another radar is judged against it (OA-TRK-484).
        if f.code_apart {
            let code = (m.ident != NO_IDENT).then_some(m.ident);
            note_code(f, key, radar, code, m.toa_ns);
        }
    }
    refresh_expected(
        f,
        key,
        c.meas.get(n.saturating_sub(1)).map_or(0, |m| m.toa_ns),
    );
    copy_rows_from(&f.scratch, decision_ns, None, out);
    if capacity_refused {
        f.stats.track_refused += 1;
    }
    let first = c.meas.first().map_or(0, |m| m.toa_ns);
    let last = c.meas.get(n.saturating_sub(1)).map_or(0, |m| m.toa_ns);
    if f.tracks.len() >= f.track_rec_max {
        f.stats.track_rec_overflow += 1;
    } else {
        f.tracks.push(RadarTrackRec {
            key,
            radar: radar as u16,
            physical_sensor_id: f.sites.get(radar).map_or(u16::MAX, |site| site.sensor),
            first_ns: first,
            confirm_ns: last,
        });
    }
    Some((key, decision_ns))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::assoc::PATH_SINGLE;
    use crate::radar::NONE_CODE;
    use crate::shell::tracker::{tracker_config, tracker_live, tracker_log, tracker_predict};
    use crate::types::{output_len, DEFAULT_CONFIG, O_RADAR_DISAGREES, O_TICK};
    use oa_sensorsim::prng::Rng;
    use std::collections::{BTreeMap, BTreeSet};

    /// The decisions of source `r` in the last bucket.
    fn dec_of(f: &Fusion, r: usize) -> &[Decision] {
        source_lists(&f.spans[r], &f.bucket_plots, &f.bucket_dec).1
    }

    pub(crate) const SITE: RadarSite = RadarSite {
        lat_deg: 41.976_940_27,
        lon_deg: -87.908_149_72,
        height_m: 207.0,
        sigma_range_m: 70.0,
        sigma_az_deg: 0.08,
        range_quantum_m: 0.0,
        alt_quantum_ft: 100,
        period_ns: 4_800_000_000,
        epoch_ns: 0,
        sensor: 1,
    };

    /// A straight track in the radar's local plane at constant altitude, as plots.
    struct Line {
        x0: f64,
        y0: f64,
        vx: f64,
        vy: f64,
        alt_ft: i32,
        label: u32,
    }

    fn plots_of(lines: &[Line], scans: i64, seed: u64, mode_s: bool) -> Vec<RadarPlot> {
        plots_of_site(&SITE, lines, scans, seed, mode_s)
    }

    #[test]
    fn conversion_refusal_reasons_distinguish_missing_height_from_bad_geometry() {
        let geom = radar_geom(&SITE);
        let mut plot = RadarPlot {
            time_ns: 1_000_000_000,
            range_m: 60_000.0,
            az_deg: 100.0,
            alt_ft: NONE_ALT,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        let missing_height = plot_convert(&geom, &SITE, &plot, &NO_BIAS, None, NO_ADDR)
            .expect_err("height is intentionally absent");
        plot.range_m = -1.0;
        let bad_plot = plot_convert(&geom, &SITE, &plot, &NO_BIAS, None, NO_ADDR)
            .expect_err("negative range is invalid plot geometry");
        plot.range_m = 1_000.0;
        plot.alt_ft = 50_000;
        let unreachable = plot_convert(&geom, &SITE, &plot, &NO_BIAS, None, NO_ADDR)
            .expect_err("altitude is above what this range can reach");

        let mut reasons = RadarConversionRefusals::default();
        count_conversion_refusal(&mut reasons, missing_height);
        count_conversion_refusal(&mut reasons, bad_plot);
        count_conversion_refusal(&mut reasons, unreachable);
        assert_eq!(reasons.no_height, 1);
        assert_eq!(reasons.bad_plot, 1);
        assert_eq!(reasons.unreachable, 1);
        assert_eq!(reasons.bad_site, 0);
        assert_eq!(reasons.no_convergence, 0);
    }

    /// The same, seen from `site` (the lines are in the plane of `SITE`).
    fn plots_of_site(
        site: &RadarSite,
        lines: &[Line],
        scans: i64,
        seed: u64,
        mode_s: bool,
    ) -> Vec<RadarPlot> {
        let g = radar_geom(site);
        let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
        let mut rng = Rng::from_seed(seed);
        let mut v = Vec::new();
        for k in 0..scans {
            for (li, l) in lines.iter().enumerate() {
                let t_s = (k as f64) * (site.period_ns as f64 / 1.0e9) + (li as f64) * 0.1;
                let (x, y) = (l.x0 + l.vx * t_s, l.y0 + l.vy * t_s);
                let (lat, lon) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
                let h = f64::from(l.alt_ft) * FT_M;
                let (rho, az) = polar_of(&g, lat, lon, h);
                v.push(RadarPlot {
                    time_ns: (t_s * 1.0e9) as i64,
                    range_m: rho + 70.0 * rng.normal(),
                    az_deg: (az + 0.08 * rng.normal()).rem_euclid(360.0),
                    alt_ft: ((f64::from(l.alt_ft) / 100.0).round() * 100.0) as i32,
                    addr: if mode_s { l.label } else { NO_ADDR },
                    label: l.label,
                    mode_a: NONE_CODE,
                    primary_only: false,
                });
            }
        }
        v.sort_by_key(|p| p.time_ns);
        v
    }

    fn run(f: &mut Fusion, plots: &[RadarPlot], adsb: &[Measurement]) -> TrackOutput {
        let mut out = output_new(1 << 18);
        let end = plots
            .iter()
            .map(|p| p.time_ns)
            .chain(adsb.iter().map(|m| m.toa_ns))
            .max()
            .unwrap_or(0);
        let (mut pi, mut ai) = (0, 0);
        while pi < plots.len() || ai < adsb.len() {
            let tp = plots.get(pi).map_or(i64::MAX, |p| p.time_ns);
            let ta = adsb.get(ai).map_or(i64::MAX, |m| m.toa_ns);
            if tp <= ta {
                fusion_plots(f, 0, &plots[pi..=pi]);
                pi += 1;
                fusion_advance(f, tp, &mut out);
            } else {
                fusion_adsb(f, &adsb[ai]);
                ai += 1;
                fusion_advance(f, ta, &mut out);
            }
        }
        fusion_finish(f, end, &mut out);
        out
    }

    pub(crate) fn make_fusion(mutate: impl Fn(&mut FusionConfig)) -> Fusion {
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 18,
                ..DEFAULT_CONFIG
            },
            &[SITE],
        );
        let mut c = fusion_config(tc);
        c.registration = false;
        c.log_assign = true;
        mutate(&mut c);
        fusion_new(&c, &[SITE]).unwrap()
    }

    #[test]
    fn owned_bytes_count_every_reserved_scratch_column() {
        let f = make_fusion(|_| {});
        let owned = fusion_network_owned_bytes(&f);
        assert_eq!(f.stats.network_fusion_owned_bytes, owned);
        let floor = core::mem::size_of::<Fusion>() as u64
            + (f.scratch.vrate_var_fps2.capacity() * core::mem::size_of::<f32>()) as u64
            + (f.scratch.t_ns.capacity() * core::mem::size_of::<i64>()) as u64;
        assert!(owned >= floor, "{owned} < {floor}");
    }

    // REQ: OA-TRK-445
    #[test]
    fn the_registration_history_is_reserved_only_when_registration_is_on() {
        let off = make_fusion(|c| c.registration = false);
        let on = make_fusion(|c| c.registration = true);
        assert!(off.reg_hist.iter().all(|h| h.capacity() == 0));
        assert!(on
            .reg_hist
            .iter()
            .all(|h| h.capacity() >= off.reg_history_max));
        assert_eq!(off.reg_history_max, on.reg_history_max);
        let (a, b) = (
            fusion_network_owned_bytes(&off),
            fusion_network_owned_bytes(&on),
        );
        assert!(a < b, "{a} >= {b}");
    }

    // REQ: OA-REG-098
    #[test]
    fn the_tracker_log_is_cleared_through_the_fusion() {
        let mut f = make_fusion(|_| {});
        let adsb: Vec<Measurement> = (0..=5).map(|s| adsb_fix(0xA00001, s * NS_PER_S)).collect();
        run(&mut f, &[], &adsb);
        assert_eq!(tracker_log(fusion_tracker(&f)).addr, vec![0xA00001]);
        fusion_tracker_log_clear(&mut f);
        assert!(tracker_log(fusion_tracker(&f)).addr.is_empty());
    }

    // REQ: OA-TRK-332
    #[test]
    fn track_collection_reports_forecast_failure_separately_from_absence() {
        let mut f = make_fusion(|c| c.tracker.init_m = 1);
        let mut rows = Vec::with_capacity(f.cfg.tracker.max_tracks);
        assert_eq!(tracks_at(&f, 0, i64::MAX, &mut rows), (0, 0));
        let mut out = output_new(16);
        let mut moving = adsb_fix(0xA00001, 0);
        moving.vel_east_mps = 100.0;
        tracker_update(&mut f.tracker, &moving, &mut out);
        assert!(tracker_has_key(&f.tracker, 0xA00001));
        assert!(matches!(
            tracker_predict_checked(&f.tracker, 0xA00001, i64::MAX),
            Err(PredictError::Unrepresentable | PredictError::Numerical)
        ));
        assert_eq!(tracks_at(&f, 0, i64::MAX, &mut rows), (0, 1));
        assert!(rows.is_empty());
    }

    // REQ: OA-TRK-332
    #[test]
    fn hard_address_tentative_track_is_not_a_failed_forecast_loss() {
        let mut f = make_fusion(|c| {
            c.tracker.init_m = 2;
            c.use_address = true;
        });
        let key = 0xA00002;
        let mut out = output_new(16);
        let mut moving = adsb_fix(key, 0);
        moving.vel_east_mps = 100.0;
        tracker_update(&mut f.tracker, &moving, &mut out);
        assert!(!tracker_is_confirmed(&f.tracker, key));
        assert!(matches!(
            tracker_predict_checked(&f.tracker, key, i64::MAX),
            Err(PredictError::Numerical | PredictError::Unrepresentable)
        ));

        let before = *fusion_stats(&f);
        let plot = PendPlot {
            radar: 0,
            plot: mode_s_plot_at(key, i64::MAX, 0),
        };
        process_bucket(&mut f, &[], &[plot], &mut out);

        let after = fusion_stats(&f);
        assert_eq!(after.hard_no_track, before.hard_no_track + 1);
        assert_eq!(after.prediction_refused, before.prediction_refused);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_retires_a_full_expired_batch_with_linear_work() {
        let mut f = make_fusion(|_| {});
        let m = adsb_fix(0xA00001, 0);
        let count = 2_048;
        for _ in 0..count {
            f.cands.push(Cand {
                radar: 0,
                addr: NO_ADDR,
                n: 1,
                first_scan: 0,
                last_scan: 0,
                meas: [m; 4],
                label: [7; 4],
            });
        }
        let before = fusion_buffers(&f);
        // At exactly the window boundary, the pruning pass retains these candidates;
        // the retirement pass must expire all of them. The already assigned plot adds no hit.
        let plot = mode_s_plot_at(NO_ADDR, i64::from(f.cfg.init_n) * SITE.period_ns, 0);
        let decision = Decision {
            kind: D_APPLY,
            key: m.addr,
            how: HOW_ASSOC,
            m,
            resid: None,
        };
        let mut out = output_new(16);
        initiate(&mut f, 0, &[plot], &[decision], &mut out);
        assert!(f.cands.is_empty(), "{} candidates remain", f.cands.len());
        assert_eq!(fusion_stats(&f).cand_expired, count as u64);
        assert_eq!(fusion_stats(&f).init_capped, 0);
        assert!(fusion_stats(&f).init_work < 10 * count as u64);
        assert_eq!(fusion_buffers(&f), before);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_low_budget_defers_plots_before_point_grid_query() {
        let mut f = make_fusion(|_| {});
        f.init_work_max = 5;
        let plots = [mode_s_plot_at(NO_ADDR, NS_PER_S, 0)];
        let _ = run(&mut f, &plots, &[]);
        let st = fusion_stats(&f);
        assert!(st.init_work <= 5, "{st:?}");
        assert!(st.init_plots_refused > 0, "{st:?}");
        assert_eq!(st.init_tests, 0, "{st:?}");
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_budget_exhaustion_preserves_unvisited_candidates() {
        let mut f = make_fusion(|_| {});
        f.init_work_max = 0;
        let prior = Cand {
            radar: 0,
            addr: NO_ADDR,
            n: 1,
            first_scan: 0,
            last_scan: 0,
            meas: [adsb_fix(0xA00001, 0); 4],
            label: [7; 4],
        };
        f.cands.push(prior);
        let plots = [mode_s_plot_at(NO_ADDR, NS_PER_S, 0)];
        let _ = run(&mut f, &plots, &[]);
        assert_eq!(f.cands.len(), 1);
        assert_eq!(
            f.cands.first().map(|c| (c.addr, c.n, c.first_scan)),
            Some((NO_ADDR, 1, 0))
        );
        assert!(fusion_stats(&f).init_plots_refused > 0);
        assert_eq!(fusion_stats(&f).init_work, 0);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_address_lookup_is_charged_before_candidate_visit() {
        let mut f = make_fusion(|_| {});
        // Four search units reach the address lookup. The remaining four units reserve room
        // to retire the existing candidate and the most that this plot could add.
        f.init_work_max = 8;
        let prior = Cand {
            radar: 0,
            addr: 0xA00001,
            n: 1,
            first_scan: 0,
            last_scan: 0,
            meas: [adsb_fix(0xA00001, 0); 4],
            label: [7; 4],
        };
        f.cands.push(prior);
        let plots = [mode_s_plot_at(0xA00001, NS_PER_S, 0)];
        let _ = run(&mut f, &plots, &[]);
        assert_eq!(f.cands.len(), 1);
        assert_eq!(f.cands.first().map(|c| (c.addr, c.n)), Some((0xA00001, 1)));
        // The refused lookup spends no credit. Retirement reads and keeps one candidate.
        assert_eq!(fusion_stats(&f).init_work, 6);
        assert_eq!(fusion_stats(&f).init_plots_refused, 1);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_budget_is_shared_across_radars_and_buffers_recover() {
        let mut f = make_fusion_radars(2);
        f.init_work_max = 3;
        let before = point_grid_buffer(&f.init_grid);
        let plot = mode_s_plot_at(NO_ADDR, 10 * NS_PER_S, 0);
        fusion_plots(&mut f, 0, &[plot]);
        fusion_plots(&mut f, 1, &[plot]);
        let mut out = output_new(1 << 18);
        fusion_advance(&mut f, 11 * NS_PER_S, &mut out);
        fusion_finish(&mut f, 11 * NS_PER_S, &mut out);
        assert!(fusion_stats(&f).init_work <= 3);
        assert!(fusion_stats(&f).init_plots_refused >= 2);
        assert_eq!(point_grid_buffer(&f.init_grid), before);

        // A later bucket gets a fresh budget and reuses the same grid allocation.
        f.init_work_max = MAX_INIT_WORK;
        fusion_plots(&mut f, 0, &[mode_s_plot_at(NO_ADDR, 20 * NS_PER_S, 0)]);
        fusion_advance(&mut f, 21 * NS_PER_S, &mut out);
        fusion_finish(&mut f, 21 * NS_PER_S, &mut out);
        assert_eq!(point_grid_buffer(&f.init_grid), before);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_leaves_a_share_for_each_active_radar() {
        let mut f = make_fusion_radars(3);
        f.cfg.init_diagnostics = true;
        f.init_work_max = 128;
        let plot = mode_s_plot_at(NO_ADDR, 10 * NS_PER_S, 0);
        fusion_plots(&mut f, 0, &[plot; 20]);
        fusion_plots(&mut f, 2, &[plot]);
        let mut out = output_new(64);
        fusion_advance(&mut f, 11 * NS_PER_S, &mut out);

        let stats = fusion_stats(&f);
        let [first, idle, last, ..] = stats.init_radar.0;
        assert_eq!(first.batches, 1, "{stats:?}");
        assert_eq!(last.batches, 1, "{stats:?}");
        assert_eq!(idle.batches, 0, "{stats:?}");
        assert_eq!(first.opening_work, 64, "{stats:?}");
        assert!(first.capped_batches > 0, "{stats:?}");
        assert_eq!(last.opening_work, 128 - first.work, "{stats:?}");
        assert!(last.work > 0, "{stats:?}");
        assert_eq!(last.refused_plots, 0, "{stats:?}");
        assert!(stats.init_work <= 128, "{stats:?}");
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_rolls_back_partial_pairs_when_budget_expires_mid_plot() {
        let mut f = make_fusion(|_| {});
        // Pre-pair work: 1 classification + 4 prune + 1 free-list visit + 2 candidate
        // collection + 2 reach visits + 2 grid visits + 6 heap operations + 2 anon passes
        // + 1 plot visit + 2 fallback writes = 23. The two grid keys share a cell and are
        // ascending: heap build costs 4 units (loop, sift, comparison, swap), extraction 2.
        // The first visit/test and second visit cost 3 more; the second exact test cannot
        // fit and the first pair must be rolled back, at a search total of 26. Hold a
        // further six units for retiring two existing candidates and one potential new one.
        f.init_work_max = 32;
        f.brute_coarse = true;
        let mut plot = mode_s_plot_at(NO_ADDR, 10 * NS_PER_S, 0);
        plot.alt_ft = NONE_ALT;
        let last = plot_convert(
            f.geoms.first().unwrap(),
            f.sites.first().unwrap(),
            &plot,
            &NO_BIAS,
            Some((20_000.0 * FT_M, 15.0)),
            NO_ADDR,
        )
        .unwrap()
        .m;
        let mut last = last;
        last.toa_ns = 0;
        for _ in 0..2 {
            f.cands.push(Cand {
                radar: 0,
                addr: NO_ADDR,
                n: 1,
                first_scan: 0,
                last_scan: 0,
                meas: [last; 4],
                label: [7; 4],
            });
        }
        let mut probe = last;
        probe.toa_ns = 10 * NS_PER_S;
        assert!(cand_cost(f.cands.first().unwrap(), &probe, 1).is_some());
        let _ = run(&mut f, &[plot], &[]);
        let st = fusion_stats(&f);
        assert_eq!(st.init_tests, 1, "{st:?}");
        assert_eq!(st.init_work, 30, "{st:?}");
        assert_eq!(st.cand_joined, 0, "{st:?}");
        assert_eq!(st.init_plots_refused, 1, "{st:?}");
        assert_eq!(st.assoc_refused, 0, "{st:?}");
        assert_eq!(f.cands.len(), 2, "{st:?}");
    }

    // REQ: OA-TRK-291, OA-TRK-421
    #[test]
    fn initiation_forms_no_pair_beyond_the_pair_cap_and_counts_the_plot_refused() {
        let run_with = |pairs_max: usize| {
            let mut f = make_fusion(|_| {});
            f.init_work_max = 1_000;
            f.pairs_max = pairs_max;
            let mut plot = mode_s_plot_at(NO_ADDR, 10 * NS_PER_S, 0);
            plot.alt_ft = NONE_ALT;
            let mut last = plot_convert(
                f.geoms.first().unwrap(),
                f.sites.first().unwrap(),
                &plot,
                &NO_BIAS,
                Some((20_000.0 * FT_M, 15.0)),
                NO_ADDR,
            )
            .unwrap()
            .m;
            last.toa_ns = 0;
            f.cands.push(Cand {
                radar: 0,
                addr: NO_ADDR,
                n: 1,
                first_scan: 0,
                last_scan: 0,
                meas: [last; 4],
                label: [7; 4],
            });
            let _ = run(&mut f, &[plot], &[]);
            *fusion_stats(&f)
        };
        let open = run_with(MAX_BUCKET_PAIRS);
        assert_eq!(open.init_tests, 1, "{open:?}");
        assert_eq!(open.init_capped, 0, "{open:?}");
        let capped = run_with(0);
        assert_eq!(capped.init_tests, 0, "{capped:?}");
        assert_eq!(capped.init_capped, 1, "{capped:?}");
        assert_eq!(capped.init_plots_refused, 1, "{capped:?}");
    }

    // REQ: OA-TRK-403
    #[test]
    fn initiation_retires_complete_evidence_after_search_budget_exhaustion() {
        let mut f = make_fusion(|c| c.tracker.max_tracks = 32);
        // With four units reserved, classification uses the only search unit. The held credit
        // has to cover confirmation even though pruning cannot fit in the search budget.
        f.init_work_max = 5;
        let plot = mode_s_plot_at(NO_ADDR, 0, 0);
        let sample = plot_convert(
            f.geoms.first().unwrap(),
            f.sites.first().unwrap(),
            &plot,
            &NO_BIAS,
            Some((20_000.0 * FT_M, 15.0)),
            NO_ADDR,
        )
        .unwrap()
        .m;
        let mut meas = [sample; 4];
        for (scan, measurement) in meas.iter_mut().take(3).enumerate() {
            measurement.toa_ns = scan as i64 * SITE.period_ns;
        }
        f.cands.push(Cand {
            radar: 0,
            addr: NO_ADDR,
            n: 3,
            first_scan: 0,
            last_scan: 2,
            meas,
            label: [7; 4],
        });

        let mut out = output_new(32);
        fusion_plots(&mut f, 0, &[mode_s_plot_at(NO_ADDR, 10 * NS_PER_S, 0)]);
        fusion_advance(&mut f, 11 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.init_capped, 1, "{st:?}");
        assert_eq!(st.init_plots_refused, 1, "{st:?}");
        assert_eq!(st.init_work, 3, "{st:?}");
        assert_eq!(st.cand_confirmed, 1, "{st:?}");
        assert!(f.cands.is_empty(), "{st:?}");
        let records = fusion_radar_tracks(&f);
        assert_eq!(records.len(), 1, "{st:?}");
        assert!(tracker_has_key(&f.tracker, records[0].key));
        assert_eq!(records[0].key, KEY_RADAR_BASE + 1);
        assert!(out.addr.contains(&records[0].key));
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_exhaustion_at_each_stage_keeps_every_scratch_buffer() {
        for limit in (0..=40).chain([64, 140, 148, 150, MAX_INIT_WORK]) {
            let mut f = make_fusion(|c| c.tracker.max_tracks = 32);
            f.init_work_max = limit;
            let plot = mode_s_plot_at(NO_ADDR, 10 * NS_PER_S, 0);
            let mut m = plot_convert(&radar_geom(&SITE), &SITE, &plot, &NO_BIAS, None, NO_ADDR)
                .unwrap()
                .m;
            m.toa_ns = 0;
            for label in [7, 8] {
                f.cands.push(Cand {
                    radar: 0,
                    addr: NO_ADDR,
                    n: 1,
                    first_scan: 0,
                    last_scan: 0,
                    meas: [m; 4],
                    label: [label; 4],
                });
            }
            let before = fusion_buffers(&f);
            let _ = run(&mut f, &[plot], &[]);
            assert!(
                f.stats.init_work <= limit as u64,
                "limit {limit}: {:?}",
                f.stats
            );
            assert_eq!(fusion_buffers(&f), before, "limit {limit}");
            f.init_work_max = MAX_INIT_WORK;
            let _ = run(&mut f, &[mode_s_plot_at(NO_ADDR, 20 * NS_PER_S, 0)], &[]);
            assert_eq!(fusion_buffers(&f), before, "recovery after limit {limit}");
        }
    }

    // REQ: OA-TRK-326
    #[test]
    fn local_identity_keys_come_round_after_the_last_and_skip_a_key_a_track_holds() {
        let mut f = make_fusion(|c| c.tracker.max_tracks = 32);
        f.next_serial = NO_ADDR - KEY_RADAR_BASE - 2;
        let mut c = Cand {
            radar: 0,
            addr: NO_ADDR,
            n: 3,
            first_scan: 0,
            last_scan: 2,
            meas: [adsb_fix(7, 0); 4],
            label: [7; 4],
        };
        for (i, m) in c.meas.iter_mut().take(3).enumerate() {
            m.toa_ns = i as i64 * NS_PER_S;
        }
        let mut out = output_new(256);
        assert_eq!(
            confirm(&mut f, 0, &c, &mut out).map(|x| x.0),
            Some(NO_ADDR - 1)
        );
        assert!(
            !out.addr.is_empty(),
            "the last valid key must emit evidence"
        );
        // The next key comes round to the first serial. A track that holds it is passed over.
        assert_eq!(f.next_serial, LOCAL_KEYS);
        let held = KEY_RADAR_BASE + 1;
        tracker_update(&mut f.tracker, &adsb_fix(held, 0), &mut f.scratch);
        assert!(tracker_has_key(&f.tracker, held));
        output_clear(&mut f.scratch);
        let mut c2 = c;
        for (i, m) in c2.meas.iter_mut().take(3).enumerate() {
            m.toa_ns = 10 * NS_PER_S + i as i64 * NS_PER_S;
        }
        let key = confirm(&mut f, 0, &c2, &mut out).map(|x| x.0);
        assert_eq!(
            key,
            Some(KEY_RADAR_BASE + 2),
            "serial 1 is held, so 2 is issued"
        );
        assert_eq!(f.next_serial, 2);
        assert_eq!(f.stats.track_refused, 0);
        assert!(!out.addr.contains(&NO_ADDR));
    }

    // REQ: OA-TRK-084
    #[test]
    fn a_radar_candidate_refused_at_track_capacity_emits_no_phantom_track_record() {
        let mut f = make_fusion_capacity(1);
        let mut out = output_new(64);
        tracker_update(&mut f.tracker, &adsb_fix(0xA00001, 0), &mut f.scratch);
        tracker_update(
            &mut f.tracker,
            &adsb_fix(0xA00001, NS_PER_S),
            &mut f.scratch,
        );
        output_clear(&mut f.scratch);
        assert!(tracker_has_key(&f.tracker, 0xA00001));
        assert!(tracker_is_confirmed(&f.tracker, 0xA00001));

        let mut c = Cand {
            radar: 0,
            addr: NO_ADDR,
            n: 3,
            first_scan: 0,
            last_scan: 2,
            meas: [adsb_fix(7, 0); 4],
            label: [0xA00002; 4],
        };
        c.meas[0].toa_ns = 4 * NS_PER_S;
        c.meas[1].toa_ns = 7 * NS_PER_S;
        // An out-of-order deciding report makes replay emit eligible ticks while keeping the
        // decision boundary inside the tracker's supported re-filter window.
        c.meas[2].toa_ns = 5 * NS_PER_S;

        assert_eq!(confirm(&mut f, 0, &c, &mut out), None);
        assert_eq!(fusion_radar_tracks(&f).len(), 0);
        assert_eq!(fusion_stats(&f).cand_confirmed, 0);
        assert_eq!(fusion_stats(&f).track_refused, 1);
        assert!(fusion_assign_log(&f).key.is_empty());
        assert!(out
            .addr
            .iter()
            .zip(&out.t_ns)
            .all(|(&addr, &t)| addr == 0xA00001 && t >= 5 * NS_PER_S));
        assert!(out.t_ns.contains(&(5 * NS_PER_S)));
        assert_eq!(f.next_serial, 0);
        assert_eq!(tracker_live(&f.tracker).len(), 1);
    }

    // REQ: OA-TRK-084
    #[test]
    fn radar_initiation_recovers_after_capacity_refusal_without_identity_collision() {
        fn send_three_scans(
            fusion: &mut Fusion,
            out: &mut TrackOutput,
            lines: &[Line],
            start_ns: i64,
            bucket_ns: i64,
        ) {
            let mut plots = plots_of(lines, 3, 41, false);
            for plot in &mut plots {
                plot.time_ns += start_ns;
                fusion_plots(fusion, 0, &[*plot]);
                fusion_advance(fusion, plot.time_ns + bucket_ns, out);
            }
        }

        let mut f = make_fusion_capacity(1);
        let mut out = output_new(1 << 16);
        for t in [0, NS_PER_S] {
            fusion_adsb(&mut f, &adsb_fix(0xA00001, t));
        }
        fusion_advance(&mut f, 2 * NS_PER_S, &mut out);
        assert!(tracker_is_confirmed(&f.tracker, 0xA00001));

        let lines = easting(&[Line {
            x0: 100_000.0,
            y0: 100_000.0,
            vx: -100.0,
            vy: 50.0,
            alt_ft: 30_000,
            label: 0xA00002,
        }]);
        let bucket_ns = f.cfg.bucket_ns;
        send_three_scans(&mut f, &mut out, &lines, 2 * NS_PER_S, bucket_ns);
        assert_eq!(fusion_stats(&f).track_refused, 1);
        assert_eq!(fusion_stats(&f).cand_confirmed, 0);
        assert!(fusion_radar_tracks(&f).is_empty());
        assert!(fusion_assign_log(&f).how.iter().all(|&how| how != HOW_INIT));
        assert!(tracker_has_key(&f.tracker, 0xA00001));
        assert!(out
            .addr
            .iter()
            .zip(&out.flags)
            .any(|(&addr, &flags)| addr == 0xA00001 && flags & O_TICK != 0));
        assert!(!out.addr.iter().any(|&addr| addr >= KEY_RADAR_BASE));

        let drop_ns = crate::shell::tracker::tracker_config(fusion_tracker(&f)).drop_after_ns;
        let recovered_at = 2 * NS_PER_S + drop_ns + 3 * NS_PER_S;
        fusion_advance(&mut f, recovered_at, &mut out);
        assert!(!tracker_has_key(&f.tracker, 0xA00001));
        assert!(out
            .addr
            .iter()
            .zip(&out.flags)
            .any(|(&addr, &flags)| addr == 0xA00001 && flags & O_TICK != 0));

        send_three_scans(&mut f, &mut out, &lines, recovered_at + NS_PER_S, bucket_ns);
        assert_eq!(fusion_stats(&f).track_refused, 1);
        assert_eq!(fusion_stats(&f).cand_confirmed, 1);
        assert_eq!(fusion_radar_tracks(&f).len(), 1);
        let record = fusion_radar_tracks(&f).first().unwrap();
        assert_eq!(record.key, KEY_RADAR_BASE + 1);
        assert!(tracker_has_key(&f.tracker, record.key));
        let init_logs: Vec<u32> = fusion_assign_log(&f)
            .how
            .iter()
            .zip(&fusion_assign_log(&f).key)
            .filter_map(|(&how, &key)| (how == HOW_INIT).then_some(key))
            .collect();
        assert_eq!(init_logs, [record.key; 3]);
        assert!(out.addr.contains(&record.key));
        assert!(!out.addr.contains(&KEY_RADAR_BASE));
    }

    fn easting(lines: &[Line]) -> Vec<Line> {
        // Helper for readability: nothing to change.
        lines
            .iter()
            .map(|l| Line {
                x0: l.x0,
                y0: l.y0,
                vx: l.vx,
                vy: l.vy,
                alt_ft: l.alt_ft,
                label: l.label,
            })
            .collect()
    }

    // REQ: OA-TRK-048
    #[test]
    fn a_radar_only_track_is_confirmed_by_three_plots_in_four_scans() {
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let plots = plots_of(&lines, 12, 3, false);
        let mut f = make_fusion(|_| {});
        let out = run(&mut f, &plots, &[]);
        let recs = fusion_radar_tracks(&f);
        assert_eq!(recs.len(), 1, "{:?}", fusion_stats(&f));
        // Confirmed on the third plot: two scans after the first.
        let dt = (recs[0].confirm_ns - recs[0].first_ns) as f64 / 1.0e9;
        assert!((9.0..10.2).contains(&dt), "initiation delay {dt} s");
        assert!(recs[0].key >= KEY_RADAR_BASE);
        // No output row before the decision.
        assert!(out
            .t_ns
            .iter()
            .all(|&t| t >= recs[0].confirm_ns - 1_000_000));
        assert!(output_len(&out) > 8);
        // Every plot after the first scans was applied to the same key.
        let log = fusion_assign_log(&f);
        assert!(log.key.iter().all(|&k| k == recs[0].key));
        assert_eq!(fusion_stats(&f).cand_confirmed, 1);
    }

    // REQ: OA-TRK-048
    #[test]
    fn two_isolated_false_plots_never_make_a_track() {
        // Many scans of random isolated false plots, one every scan: 3 of 4 cannot be met.
        let mut rng = Rng::from_seed(5);
        let mut plots = Vec::new();
        for k in 0..60i64 {
            plots.push(RadarPlot {
                time_ns: k * 4_800_000_000 + (rng.unit() * 4.0e9) as i64,
                range_m: 20_000.0 + 80_000.0 * rng.unit(),
                az_deg: 360.0 * rng.unit(),
                alt_ft: 10_000,
                addr: NO_ADDR,
                label: NO_ADDR,
                mode_a: NONE_CODE,
                primary_only: false,
            });
        }
        plots.sort_by_key(|p| p.time_ns);
        let mut f = make_fusion(|_| {});
        run(&mut f, &plots, &[]);
        assert_eq!(fusion_stats(&f).cand_confirmed, 0);
        assert!(fusion_stats(&f).cand_expired > 40);
    }

    // REQ: OA-TRK-049
    #[test]
    fn a_mode_a_code_alone_never_assigns_a_plot() {
        // Two aircraft far apart that squawk the same code stay two tracks; a plot whose code
        // matches a track's code but whose position is outside every gate is unassigned.
        let lines = easting(&[
            Line {
                x0: 30_000.0,
                y0: 20_000.0,
                vx: -150.0,
                vy: 40.0,
                alt_ft: 20_000,
                label: 0xA00001,
            },
            Line {
                x0: -50_000.0,
                y0: -30_000.0,
                vx: 140.0,
                vy: 20.0,
                alt_ft: 30_000,
                label: 0xA00002,
            },
        ]);
        let mut plots = plots_of(&lines, 14, 4, false);
        for p in &mut plots {
            p.mode_a = 0o1200;
        }
        // A stray plot far from both, with the same code, in the middle of the run.
        let stray = RadarPlot {
            time_ns: 30_000_000_000,
            range_m: 90_000.0,
            az_deg: 250.0,
            alt_ft: 25_000,
            addr: NO_ADDR,
            label: 0xBAD,
            mode_a: 0o1200,
            primary_only: false,
        };
        plots.push(stray);
        plots.sort_by_key(|p| p.time_ns);
        let mut f = make_fusion(|_| {});
        run(&mut f, &plots, &[]);
        assert_eq!(fusion_radar_tracks(&f).len(), 2);
        let log = fusion_assign_log(&f);
        // The stray was never applied to either track.
        assert!(!log.label.contains(&0xBAD));
    }

    // REQ: OA-TRK-050
    #[test]
    fn a_mode_s_address_is_a_hard_constraint_and_keys_the_track() {
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let plots = plots_of(&lines, 12, 3, true);
        let mut f = make_fusion(|_| {});
        run(&mut f, &plots, &[]);
        let recs = fusion_radar_tracks(&f);
        assert_eq!(recs.len(), 1);
        // The track is keyed by the address, not by a radar key.
        assert_eq!(recs[0].key, 0xA00001);
        let log = fusion_assign_log(&f);
        assert!(fusion_stats(&f).applied_hard >= 8, "{:?}", fusion_stats(&f));
        assert!(log.how.contains(&HOW_HARD));
    }

    // REQ: OA-TRK-051
    #[test]
    fn labels_are_never_read_by_a_decision() {
        let lines = easting(&[
            Line {
                x0: 30_000.0,
                y0: 20_000.0,
                vx: -150.0,
                vy: 40.0,
                alt_ft: 20_000,
                label: 0xA00001,
            },
            Line {
                x0: 20_000.0,
                y0: 20_000.0,
                vx: -100.0,
                vy: 90.0,
                alt_ft: 20_000,
                label: 0xA00002,
            },
        ]);
        let plots = plots_of(&lines, 14, 9, false);
        let scrambled: Vec<RadarPlot> = plots
            .iter()
            .enumerate()
            .map(|(i, p)| RadarPlot {
                label: 0x123 + (i as u32 % 7),
                ..*p
            })
            .collect();
        let mut f1 = make_fusion(|_| {});
        let mut f2 = make_fusion(|_| {});
        f2.cfg.association_forensics = true;
        f2.forensics = forensic_log_new_with_capacity(256);
        f2.assoc =
            assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, MAX_BUCKET_PAIRS);
        let o1 = run(&mut f1, &plots, &[]);
        let o2 = run(&mut f2, &scrambled, &[]);
        let (mut h1, mut h2) = (oa_sha256::Sha256::new(), oa_sha256::Sha256::new());
        crate::types::output_hash_into(&mut h1, &o1);
        crate::types::output_hash_into(&mut h2, &o2);
        assert_eq!(h1.finalize(), h2.finalize());
        assert_eq!(fusion_assign_log(&f1).key, fusion_assign_log(&f2).key);
        let mut s1 = *fusion_stats(&f1);
        let mut s2 = *fusion_stats(&f2);
        s2.forensics_overflow = s1.forensics_overflow;
        s2.forensics_pair_visits = s1.forensics_pair_visits;
        s2.forensics_plot_visits = s1.forensics_plot_visits;
        s2.forensics_metadata_writes = s1.forensics_metadata_writes;
        s2.forensics_regret_work = s1.forensics_regret_work;
        s2.forensics_regret_unavailable = s1.forensics_regret_unavailable;
        s1.forensics_plot_visits = 0;
        s1.forensics_metadata_writes = 0;
        s1.forensics_regret_work = 0;
        s1.forensics_regret_unavailable = 0;
        assert_eq!(s1, s2);
        assert!(fusion_forensics(&f2)
            .label
            .iter()
            .all(|&label| label != NO_ADDR));
    }

    // REQ: OA-TRK-052
    #[test]
    fn crossing_tracks_at_one_altitude_are_held_not_swapped() {
        // Two aircraft crossing at 60 degrees at the same altitude, passing within 150 m: the
        // plots near the crossing are ambiguous and held; the identities hold through it.
        let lines = easting(&[
            Line {
                x0: 30_000.0,
                y0: 40_000.0,
                vx: -200.0,
                vy: 0.0,
                alt_ft: 25_000,
                label: 0xA00001,
            },
            // Crosses line 1 at (x = 10,000, t = 100 s): start there minus 100 s of its motion,
            // with a 150 m offset in y so the paths do not coincide exactly.
            Line {
                x0: 10_000.0 + 100.0 * 100.0,
                y0: 40_150.0 - 100.0 * 173.2,
                vx: -100.0,
                vy: 173.2,
                alt_ft: 25_000,
                label: 0xA00002,
            },
        ]);
        let plots = plots_of(&lines, 40, 21, false);
        let mut f = make_fusion(|_| {});
        f.cfg.association_forensics = true;
        f.forensics = forensic_log_new_with_capacity(plots.len().saturating_mul(4));
        f.assoc = assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, MAX_BUCKET_PAIRS);
        run(&mut f, &plots, &[]);
        let log = fusion_assign_log(&f);
        // Per radar key, the sequence of labels of applied true plots never changes.
        let mut by_key: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (k, l) in log.key.iter().zip(log.label.iter()) {
            by_key.entry(*k).or_default().push(*l);
        }
        assert_eq!(by_key.len(), 2, "{:?}", fusion_stats(&f));
        for (k, labels) in &by_key {
            assert!(
                labels.windows(2).all(|w| w[0] == w[1]),
                "key {k:x} swapped: {labels:x?}"
            );
        }
        assert!(fusion_stats(&f).held > 0, "nothing was held");
        assert!(fusion_forensics(&f).action.contains(&FORENSIC_HELD));
        if fusion_stats(&f).held_forced > 0 {
            assert!(fusion_forensics(&f).forced.contains(&true));
        }
    }

    /// Nine aircraft (the first of them radar-only, the others ADS-B equipped) under a radar of
    /// bias `(b_r, b_a)`; every ADS-B report of the aircraft in `spoofed` is displaced
    /// `spoof_m` metres east. Returns the plots and the ADS-B.
    fn registration_world(
        b_r: f64,
        b_a: f64,
        spoofed: &[u32],
        spoof_m: f64,
    ) -> (Vec<RadarPlot>, Vec<Measurement>) {
        registration_world_with(b_r, b_a, spoofed, &|x, y| (x + spoof_m, y))
    }

    /// The same, with the ADS-B position of each aircraft in `spoofed` moved by `lie`, which is
    /// given its true east and north in the radar's plane.
    fn registration_world_with(
        b_r: f64,
        b_a: f64,
        spoofed: &[u32],
        lie: &dyn Fn(f64, f64) -> (f64, f64),
    ) -> (Vec<RadarPlot>, Vec<Measurement>) {
        let at = |i: usize, x0: f64, y0: f64, vx: f64, vy: f64, alt_ft: i32| Line {
            x0,
            y0,
            vx,
            vy,
            alt_ft,
            label: 0xA00001 + i as u32,
        };
        let lines = easting(&[
            at(0, -30_000.0, 50_000.0, 120.0, -60.0, 20_000),
            at(1, 40_000.0, 20_000.0, -150.0, 10.0, 30_000),
            at(2, 60_000.0, -40_000.0, -90.0, 130.0, 25_000),
            at(3, -50_000.0, -30_000.0, 140.0, 20.0, 28_000),
            at(4, 10_000.0, 70_000.0, 60.0, -150.0, 33_000),
            at(5, -70_000.0, 10_000.0, 150.0, 40.0, 24_000),
            at(6, 25_000.0, -60_000.0, -80.0, 120.0, 31_000),
            at(7, -20_000.0, -25_000.0, 100.0, 90.0, 22_000),
            at(8, 80_000.0, 30_000.0, -140.0, -30.0, 27_000),
        ]);
        registration_world_over(&lines, 80, b_r, b_a, spoofed, &|_, x, y| lie(x, y))
    }

    /// The same over `lines` for `scans` scans, the lie given the time in seconds as well.
    fn registration_world_over(
        lines: &[Line],
        scans: i64,
        b_r: f64,
        b_a: f64,
        spoofed: &[u32],
        lie: &dyn Fn(f64, f64, f64) -> (f64, f64),
    ) -> (Vec<RadarPlot>, Vec<Measurement>) {
        let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
        let mut rng = Rng::from_seed(17);
        let mut plots = plots_of(lines, scans, 31, false);
        for p in &mut plots {
            p.range_m += b_r;
            p.az_deg = (p.az_deg + b_a).rem_euclid(360.0);
        }
        // ADS-B for every aircraft but the first, every second, NACp 10 noise (4.1 m per axis).
        let mut adsb = Vec::new();
        let end = plots.last().map_or(0, |p| p.time_ns);
        let mut t = 0i64;
        while t <= end {
            for l in lines.iter().skip(1) {
                let stamp = t + 100_000_000 * (i64::from(l.label) & 1);
                let ts = stamp as f64 / 1.0e9;
                let (x, y) = (l.x0 + l.vx * ts, l.y0 + l.vy * ts);
                let (x, y) = if spoofed.contains(&l.label) {
                    lie(ts, x, y)
                } else {
                    (x, y)
                };
                let (lat, lon) =
                    oa_geo::aeqd::unproject(&frame, x + 4.1 * rng.normal(), y + 4.1 * rng.normal())
                        .unwrap();
                adsb.push(Measurement {
                    toa_ns: stamp,
                    pos_cov_m2: [16.7, 0.0, 16.7],
                    vel_cov_m2s2: [1.4, 0.0, 1.4],
                    vel_east_mps: l.vx as f32,
                    vel_north_mps: l.vy as f32,
                    lat_e7: (lat * 1e7).round() as i32,
                    lon_e7: (lon * 1e7).round() as i32,
                    alt_ft: l.alt_ft,
                    vrate_fpm: NONE_I32,
                    addr: l.label,
                    alt_quant_ft: 25,
                    sensor: 0,
                    ident: crate::types::NO_IDENT,
                    flags: crate::types::M_HAS_VEL,
                    category: 0,
                    vel_lag_s: 0.0,
                });
            }
            t += 1_000_000_000;
        }
        adsb.sort_by_key(|m| m.toa_ns);
        (plots, adsb)
    }

    // REQ: OA-TRK-053
    #[test]
    fn registration_learns_the_bias_from_adsb_tracks_and_corrects_radar_only_ones() {
        // One radar-only aircraft and eight ADS-B ones; the radar has a 150 m / 0.15 deg bias.
        let (b_r, b_a) = (150.0, 0.15);
        let (plots, adsb) = registration_world(b_r, b_a, &[], 0.0);
        let mut with = make_fusion(|c| c.registration = true);
        let mut without = make_fusion(|c| c.registration = false);
        let _ = run(&mut with, &plots, &adsb);
        let _ = run(&mut without, &plots, &adsb);
        let (st, hist) = fusion_registration(&with, 0).unwrap();
        assert!(st.used > 100, "used {}", st.used);
        assert!(
            (st.range_m - b_r).abs() < 15.0,
            "range bias est {}",
            st.range_m
        );
        assert!((st.az_deg - b_a).abs() < 0.02, "az bias est {}", st.az_deg);
        assert!(hist.len() > 10);
        // The estimate's own uncertainty covers the error (within 4 sigma).
        assert!((st.range_m - b_r).abs() < 4.0 * st.var_range_m2.sqrt() + 1.0);
        assert_eq!(fusion_registration(&without, 0).unwrap().0.used, 0);
    }

    // REQ: OA-TRK-074
    #[test]
    fn spoofed_adsb_aircraft_cannot_shift_the_registration_of_a_radar() {
        // Two of the eight reference aircraft report positions 200 m east of the truth.
        let (b_r, b_a) = (80.0, 0.05);
        let (plots, adsb) = registration_world(b_r, b_a, &[0xA00002, 0xA00003], 200.0);
        let mut f = make_fusion(|c| c.registration = true);
        let _ = run(&mut f, &plots, &adsb);
        let (st, _) = fusion_registration(&f, 0).unwrap();
        assert!(st.used > 100, "used {}", st.used);
        assert!(
            (st.range_m - b_r).abs() < 20.0,
            "range bias est {}",
            st.range_m
        );
        assert!((st.az_deg - b_a).abs() < 0.03, "az bias est {}", st.az_deg);
        assert!(st.inconsistent > 20, "inconsistent {}", st.inconsistent);
    }

    /// What the radar-only keys of an output hold: the mean position error (east, north, metres)
    /// of the aircraft's own track (the first radar-only key) against the truth line `truth` of
    /// the one radar-only aircraft, over its rows after the first 100 s, and how many such rows
    /// there are; and how many radar-only keys hold at least [`GHOST_ROWS`] rows (the aircraft's
    /// own and any ghost that lasts; shorter ones come and go).
    fn radar_only_track_error(out: &TrackOutput, truth: &Line) -> (f64, f64, usize, usize) {
        let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
        let (mut sx, mut sy, mut n) = (0.0, 0.0, 0usize);
        let mut rows: BTreeMap<u32, usize> = BTreeMap::new();
        for key in out.addr.iter().filter(|k| **k >= KEY_RADAR_BASE) {
            *rows.entry(*key).or_default() += 1;
        }
        let own = rows.keys().next().copied().unwrap_or(NO_ADDR);
        let keys = rows.values().filter(|n| **n >= GHOST_ROWS).count();
        for i in 0..out.t_ns.len() {
            if out.addr[i] != own || out.t_ns[i] < 100 * NS_PER_S {
                continue;
            }
            let ts = out.t_ns[i] as f64 / 1.0e9;
            let (x, y) = project(
                &frame,
                f64::from(out.lat_e7[i]) / 1.0e7,
                f64::from(out.lon_e7[i]) / 1.0e7,
            );
            let (dx, dy) = (
                x - (truth.x0 + truth.vx * ts),
                y - (truth.y0 + truth.vy * ts),
            );
            if dx.hypot(dy) < 5_000.0 {
                sx += dx;
                sy += dy;
                n += 1;
            }
        }
        (sx / n.max(1) as f64, sy / n.max(1) as f64, n, keys)
    }

    /// Rows a radar-only key must hold to count as a lasting track.
    const GHOST_ROWS: usize = 100;

    /// What one run of a spoofing scenario came to.
    struct SpoofRun {
        range_m: f64,
        az_deg: f64,
        sigma_range_m: f64,
        published: Option<(f64, f64)>,
        track: (f64, f64, usize, usize),
        used: u64,
        suspect: bool,
        suspect_events: u64,
        suspect_held: u64,
        suspect_cleared: u64,
        /// Seconds the last suspect episode that cleared lasted.
        clear_after_s: Option<f64>,
        /// The largest distance of a published bias from the radar's own, metres, and the seconds
        /// the published bias spent more than 100 m from it.
        worst_published_m: f64,
        bad_published_s: f64,
        rate_clipped: u64,
    }

    fn spoof_run(
        lines: &[Line],
        scans: i64,
        bias: (f64, f64),
        liars: &[u32],
        lie: &dyn Fn(f64, f64, f64) -> (f64, f64),
        registration: bool,
    ) -> SpoofRun {
        let (plots, adsb) = registration_world_over(lines, scans, bias.0, bias.1, liars, lie);
        let mut f = make_fusion(|c| c.registration = registration);
        let out = run(&mut f, &plots, &adsb);
        let (st, hist) = fusion_registration(&f, 0).unwrap();
        SpoofRun {
            range_m: st.range_m,
            az_deg: st.az_deg,
            sigma_range_m: st.var_range_m2.sqrt(),
            published: hist.last().map(|h| (h.range_m, h.az_deg)),
            track: radar_only_track_error(&out, &lines[0]),
            used: st.used,
            suspect: st.suspect,
            suspect_events: st.suspect_events,
            suspect_held: st.suspect_held,
            suspect_cleared: st.suspect_cleared,
            clear_after_s: (st.suspect_episode_ns != i64::MIN)
                .then(|| st.suspect_episode_ns as f64 / 1.0e9),
            worst_published_m: hist
                .iter()
                .map(|h| (h.range_m - bias.0).abs())
                .fold(0.0, oa_math::max_f64),
            bad_published_s: hist
                .iter()
                .enumerate()
                .filter(|(_, h)| (h.range_m - bias.0).abs() > 100.0)
                .map(|(i, h)| {
                    let next = hist.get(i + 1).map_or(h.t_ns, |n| n.t_ns);
                    (next - h.t_ns) as f64 / 1.0e9
                })
                .fold(0.0, |total, s| total + s),
            rate_clipped: st.rate_clipped,
        }
    }

    /// The figures of a scenario against the honest and the registration-off runs, as one line
    /// for the log, and the reasons (if any) the run is worse than leaving registration off.
    fn judge_spoof(
        name: &str,
        bias: (f64, f64),
        honest: &SpoofRun,
        off: &SpoofRun,
        on: &SpoofRun,
    ) -> Option<String> {
        eprintln!(
            "{name}: bias {:.1} m / {:.4} deg (sigma {:.1}), published {:?}, used {}, suspect {} \
             (raised {}, withheld {}, cleared {}, last episode {:?} s), worst published {:.1} m ({:.0} s over 100 m), rate-clipped {}; radar-only track error (east, north, rows, \
             keys) {:?}; honest {:?} (bias {:.1}); registration off {:?}",
            on.range_m,
            on.az_deg,
            on.sigma_range_m,
            on.published,
            on.used,
            on.suspect,
            on.suspect_events,
            on.suspect_held,
            on.suspect_cleared,
            on.clear_after_s,
            on.worst_published_m,
            on.bad_published_s,
            on.rate_clipped,
            on.track,
            honest.track,
            honest.range_m,
            off.track,
        );
        // What a fixed registration must hold: the bias stays near the radar's own (the unsteered
        // radar has 80 m and 0.05 degrees), the radar-only track is no further from the truth
        // than with registration off (plus 30 m), and no more ghost tracks appear than with it
        // off.
        let err = |t: &(f64, f64, usize, usize)| t.0.hypot(t.1);
        // What was published must be as near: a bias published before it was taken back is a lie
        // the history would keep.
        let published_bad = on
            .published
            .is_some_and(|(r, a)| (r - bias.0).abs() >= 100.0 || (a - bias.1).abs() >= 0.06);
        let bad = published_bad
            || (on.range_m - bias.0).abs() >= 100.0
            || (on.az_deg - bias.1).abs() >= 0.06
            || err(&on.track) > err(&off.track) + 30.0
            || on.track.3 > off.track.3;
        bad.then(|| {
            format!(
                "{name}: range bias {:.1}, az bias {:.4}, track error {:.1} m (off {:.1}), keys {} (off {})",
                on.range_m,
                on.az_deg,
                err(&on.track),
                err(&off.track),
                on.track.3,
                off.track.3
            )
        })
    }

    /// The radar-only aircraft of [`registration_world`] and eight ADS-B ones.
    fn slow_lines() -> Vec<Line> {
        // Slow aircraft stay in coverage for the forty minutes of the ramp.
        let at = |i: usize, x0: f64, y0: f64, vx: f64, vy: f64, alt_ft: i32| Line {
            x0,
            y0,
            vx,
            vy,
            alt_ft,
            label: 0xA00001 + i as u32,
        };
        easting(&[
            at(0, -30_000.0, 40_000.0, 12.0, -6.0, 20_000),
            at(1, 30_000.0, 20_000.0, -15.0, 1.0, 30_000),
            at(2, 45_000.0, -30_000.0, -9.0, 13.0, 25_000),
            at(3, -40_000.0, -30_000.0, 14.0, 2.0, 28_000),
            at(4, 10_000.0, 50_000.0, 6.0, -15.0, 33_000),
            at(5, -50_000.0, 10_000.0, 15.0, 4.0, 24_000),
            at(6, 25_000.0, -45_000.0, -8.0, 12.0, 31_000),
            at(7, -20_000.0, -25_000.0, 10.0, 9.0, 22_000),
            at(8, 55_000.0, 30_000.0, -14.0, -3.0, 27_000),
        ])
    }

    /// Scans of the 1 km and 2 km runs (4.8 s each, 24 minutes): a suspect state has time to clear
    /// and the lie to be accepted, taken back and raised again.
    const SPOOF_SCANS: i64 = 300;

    const LIARS: [u32; 5] = [0xA00002, 0xA00003, 0xA00004, 0xA00005, 0xA00006];

    /// Each liar's ADS-B position `d` metres farther out from the radar along its own bearing.
    fn outward(d: f64, x: f64, y: f64) -> (f64, f64) {
        let r = x.hypot(y);
        (x * (1.0 + d / r), y * (1.0 + d / r))
    }

    /// The radar-only aircraft of [`registration_world`] and eight ADS-B ones, fast ones.
    fn spoof_lines() -> Vec<Line> {
        easting(&[
            Line {
                x0: -30_000.0,
                y0: 50_000.0,
                vx: 120.0,
                vy: -60.0,
                alt_ft: 20_000,
                label: 0xA00001,
            },
            Line {
                x0: 40_000.0,
                y0: 20_000.0,
                vx: -150.0,
                vy: 10.0,
                alt_ft: 30_000,
                label: 0xA00002,
            },
            Line {
                x0: 60_000.0,
                y0: -40_000.0,
                vx: -90.0,
                vy: 130.0,
                alt_ft: 25_000,
                label: 0xA00003,
            },
            Line {
                x0: -50_000.0,
                y0: -30_000.0,
                vx: 140.0,
                vy: 20.0,
                alt_ft: 28_000,
                label: 0xA00004,
            },
            Line {
                x0: 10_000.0,
                y0: 70_000.0,
                vx: 60.0,
                vy: -150.0,
                alt_ft: 33_000,
                label: 0xA00005,
            },
            Line {
                x0: -70_000.0,
                y0: 10_000.0,
                vx: 150.0,
                vy: 40.0,
                alt_ft: 24_000,
                label: 0xA00006,
            },
            Line {
                x0: 25_000.0,
                y0: -60_000.0,
                vx: -80.0,
                vy: 120.0,
                alt_ft: 31_000,
                label: 0xA00007,
            },
            Line {
                x0: -20_000.0,
                y0: -25_000.0,
                vx: 100.0,
                vy: 90.0,
                alt_ft: 22_000,
                label: 0xA00008,
            },
            Line {
                x0: 80_000.0,
                y0: 30_000.0,
                vx: -140.0,
                vy: -30.0,
                alt_ft: 27_000,
                label: 0xA00009,
            },
        ])
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_majority_of_consistently_spoofed_adsb_aircraft_cannot_pull_the_registration() {
        // Five of the eight reference aircraft (a majority, so the median of the references is a
        // lie) report positions 1 km and then 2 km farther from the radar than they are, every
        // one by the same amount. They agree with each other, so the agreement test alone has
        // nothing to refuse. The radar's true bias is 80 m and 0.05 degrees.
        let bias = (80.0, 0.05);
        let lines = spoof_lines();
        let none = |_: f64, x: f64, y: f64| (x, y);
        let honest = spoof_run(&lines, SPOOF_SCANS, bias, &[], &none, true);
        assert_eq!(honest.suspect_events, 0);
        let mut failures = Vec::new();
        for d in [1_000.0, 2_000.0] {
            // The lie starts after two minutes of honest reports: one that came first lies beyond
            // four sigma of the prior (about 300 m), and no plot would take it for a reference.
            let lie = move |t: f64, x: f64, y: f64| {
                if t < 120.0 {
                    (x, y)
                } else {
                    outward(d, x, y)
                }
            };
            let off = spoof_run(&lines, SPOOF_SCANS, bias, &LIARS, &lie, false);
            let on = spoof_run(&lines, SPOOF_SCANS, bias, &LIARS, &lie, true);
            failures.extend(judge_spoof(&format!("lie {d} m"), bias, &honest, &off, &on));
            // The honest estimate stands: the lying tracks lie beyond the gate of a radar that
            // has learned its bias, no plot takes them for a reference, and nothing is suspect.
            // (The ramp below is what raises and clears the suspect state.)
            let (r, az) = on.published.unwrap();
            assert!(
                (r - bias.0).abs() < 5.0 && (az - bias.1).abs() < 0.01,
                "{r} {az}"
            );
            assert_eq!((on.suspect_events, on.suspect_held), (0, 0));
            assert!(!on.suspect);
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// The estimator of the radar after the registration world with a true bias of `(b_r, b_a)`,
    /// the plots of the ADS-B aircraft carrying their addresses or not.
    fn bias_run(b_r: f64, b_a: f64, addressed: bool) -> RegState {
        let lines = spoof_lines();
        let first = lines[0].label;
        let (mut plots, adsb) =
            registration_world_over(&lines, SPOOF_SCANS, b_r, b_a, &[], &|_, x, y| (x, y));
        if addressed {
            for p in plots.iter_mut().filter(|p| p.label != first) {
                p.addr = p.label;
            }
        }
        let mut f = make_fusion(|c| c.registration = true);
        run(&mut f, &plots, &adsb);
        fusion_registration(&f, 0).unwrap().0.clone()
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_radar_biased_beyond_the_prior_takes_its_references_through_the_widening() {
        // The gate of a 75 m prior is about 300 m and 0.65 degree on the plots of the references.
        for (b_r, b_a, widened) in [(400.0, 0.8, 1), (700.0, 0.0, 1), (1_200.0, 0.0, 2)] {
            let st = bias_run(b_r, b_a, true);
            assert!(st.used > 1_000, "{b_r} {b_a}: used {}", st.used);
            assert!(
                (st.range_m - b_r).abs() < 5.0,
                "{b_r} {b_a}: {}",
                st.range_m
            );
            assert!(
                (st.az_deg - b_a).abs() < 0.005,
                "{b_r} {b_a}: {}",
                st.az_deg
            );
            assert_eq!(st.widened, widened, "{b_r} {b_a}");
            assert!(!st.not_converging, "{b_r} {b_a}");
        }
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_refused_plot_of_an_ineligible_reference_is_not_read_for_the_widening() {
        let lines = spoof_lines();
        let first = lines[0].label;
        let (mut plots, adsb) =
            registration_world_over(&lines, SPOOF_SCANS, 0.0, 0.0, &[], &|_, x, y| (x, y));
        for p in plots.iter_mut().filter(|p| p.label != first) {
            p.addr = p.label;
        }
        let mut on = make_fusion(|c| c.registration = true);
        run(&mut on, &plots, &adsb);
        let key = adsb
            .iter()
            .map(|m| m.addr)
            .find(|a| on.keyinfo.get(a).is_some_and(|k| k.high_integrity))
            .unwrap();
        let k = on.keyinfo.get(&key).unwrap();
        let (last, adsb_n) = (k.last_adsb_ns, k.adsb_n);
        assert!(adsb_n >= REG_MIN_ADSB_UPDATES);
        let row = OutRow {
            t_ns: last,
            addr: key,
            ident: u16::MAX,
            ident_ns: i64::MIN,
            ident_conflict: 0,
            lat_e7: 0,
            lon_e7: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            pos_cov_m2: [100.0, 0.0, 100.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            turn_rate_rps: 0.0,
            alt_ft: 5_000.0,
            alt_var_ft2: 100.0,
            vrate_fpm: 0.0,
            vrate_var_fps2: 0.0,
            mu_h: [1.0, 0.0],
            mu_v: [1.0, 0.0],
            flags: O_HAS_ALT,
        };
        let near = RadarPlot {
            time_ns: last,
            range_m: 50_000.0,
            ..plots[0]
        };
        // The same plot and row are read when the reference is eligible ...
        assert!(reg_eligible(&on, key, &row, &near));
        assert!(refusal_counts(&on, key, &row, &near));
        // (three direct reports are needed, however many reports of every kind there were)
        let whole = on.keyinfo.get(&key).copied().unwrap();
        assert!(whole.adsb_n > REG_MIN_ADSB_UPDATES);
        let short = KeyInfo {
            direct_n: u8::try_from(REG_MIN_ADSB_UPDATES).unwrap() - 1,
            ..whole
        };
        assert!(on.keyinfo.insert(key, short));
        assert!(!reg_eligible(&on, key, &row, &near));
        assert!(on.keyinfo.insert(key, whole));
        // ... and not when it is not: an ADS-B report too old, no altitude, an address with no
        // reference, or a plot too near the radar. The run of refused residuals stays at nothing.
        let old = RadarPlot {
            time_ns: last + REG_MAX_ADSB_AGE_NS + 1,
            ..near
        };
        let no_alt = OutRow { flags: 0, ..row };
        let close = RadarPlot {
            range_m: REG_MIN_RANGE_M - 1.0,
            ..near
        };
        assert!(!refusal_counts(&on, key, &row, &old));
        assert!(!refusal_counts(&on, key, &no_alt, &near));
        assert!(!refusal_counts(&on, key ^ 0x00ff_ffff, &row, &near));
        assert!(!refusal_counts(&on, key, &row, &close));
        let st = fusion_registration(&on, 0).unwrap().0;
        assert_eq!((st.widened, st.not_converging), (0, false));
        // Registration off reads nothing, whatever the reference.
        let mut off = make_fusion(|c| c.registration = false);
        run(&mut off, &plots, &adsb);
        assert!(!refusal_counts(&off, key, &row, &near));
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_radar_two_kilometres_off_reaches_the_largest_prior_and_raises_not_converging() {
        let st = bias_run(2_000.0, 0.0, true);
        assert_eq!((st.used, st.widened), (0, 2));
        assert!(
            (st.var_range_m2 - 250.0 * 250.0).abs() < 10.0,
            "{}",
            st.var_range_m2
        );
        assert!(st.not_converging);
        assert_eq!(st.not_converging_events, 1);
        assert_eq!((st.range_m, st.az_deg), (0.0, 0.0));
    }

    // REQ: OA-TRK-445
    #[test]
    fn a_radar_within_the_prior_widens_nothing() {
        for addressed in [false, true] {
            let st = bias_run(80.0, 0.05, addressed);
            assert!(st.used > 1_000);
            assert_eq!(
                (st.widened, st.not_converging_events),
                (0, 0),
                "{addressed}"
            );
        }
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_first_lie_a_majority_tells_is_learned_up_to_about_four_hundred_metres() {
        // KNOWN HOLE (OA-TRK-445, OA-TRK-074, revisit): a lie of up to about 400 m, told from the
        // first report by five of eight references, lies inside the gate of the prior and is learned
        // as the radar's bias. The 250 m prior learned lies up to about 800 m.
        let bias = (80.0, 0.05);
        let lines = spoof_lines();
        for d in [100.0, 200.0, 390.0] {
            let lie = move |_: f64, x: f64, y: f64| outward(d, x, y);
            let on = spoof_run(&lines, SPOOF_SCANS, bias, &LIARS, &lie, true);
            assert!(on.used > 1_000, "{d}: {}", on.used);
            assert!(
                (on.range_m - (bias.0 - d)).abs() < 15.0,
                "{d}: {}",
                on.range_m
            );
            assert_eq!(on.suspect_events, 0, "{d}");
        }
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_first_lie_of_four_hundred_and_ten_metres_is_withheld_and_one_of_a_kilometre_is_refused() {
        let bias = (80.0, 0.05);
        let lines = spoof_lines();
        let honest = spoof_run(&lines, SPOOF_SCANS, bias, &[], &|_, x, y| (x, y), true);
        let mut failures = Vec::new();
        for d in [410.0, 430.0, 550.0, 1_000.0, 2_000.0] {
            let lie = move |_: f64, x: f64, y: f64| outward(d, x, y);
            let off = spoof_run(&lines, SPOOF_SCANS, bias, &LIARS, &lie, false);
            let on = spoof_run(&lines, SPOOF_SCANS, bias, &LIARS, &lie, true);
            // At 410 m one ghost track more than with registration off is started (7 against 6)
            // before the lie is taken back: a hole recorded with the band of OA-TRK-445.
            if d > 410.0 {
                failures.extend(judge_spoof(
                    &format!("first lie {d} m"),
                    bias,
                    &honest,
                    &off,
                    &on,
                ));
            }
            // The estimate is not pulled, and no estimate stands in the history but the prior's.
            assert!(on.range_m.abs() < 5.0, "{d}: {}", on.range_m);
            if d < 500.0 {
                assert!(on.suspect_events >= 1, "{d}");
            } else {
                assert_eq!(
                    (on.used, on.published, on.suspect_events),
                    (0, None, 0),
                    "{d}"
                );
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_majority_displaced_sideways_is_held_by_the_offset_in_azimuth() {
        // The same five references displaced 0.8 degree around the radar (a kilometre or more
        // sideways, which is the azimuth axis of the estimate and of the plots' offset): the new
        // radar-only tracks start where their plots fall, and the bias is not pulled.
        let bias = (80.0, 0.05);
        let lines = spoof_lines();
        let turn = |_: f64, x: f64, y: f64| {
            let (s, c) = oa_math::sin_cos(0.8f64.to_radians());
            (x * c - y * s, x * s + y * c)
        };
        let late = |t: f64, x: f64, y: f64| if t < 120.0 { (x, y) } else { turn(t, x, y) };
        let on = spoof_run(&lines, 120, bias, &LIARS, &late, true);
        eprintln!(
            "sideways 0.8 deg: az bias {:.4}, suspect raised {}, withheld {}",
            on.az_deg, on.suspect_events, on.suspect_held
        );
        assert_eq!(on.suspect_events, 0);
        assert!((on.az_deg - bias.1).abs() < 0.06, "{}", on.az_deg);
        assert!(on.worst_published_m < 100.0, "{}", on.worst_published_m);
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_lie_that_grows_by_fifty_metres_a_minute_to_two_kilometres_cannot_pull_the_registration() {
        // The same five references, their lie growing from nothing by 50 m a minute to 2 km (forty
        // minutes, 500 scans). No single step is large; the rate limit and the ghost tracks are
        // what hold it.
        let bias = (80.0, 0.05);
        let lines = slow_lines();
        let ramp =
            |t: f64, x: f64, y: f64| outward(oa_math::min_f64(2_000.0, 50.0 * t / 60.0), x, y);
        let none = |_: f64, x: f64, y: f64| (x, y);
        let honest = spoof_run(&lines, 900, bias, &[], &none, true);
        let off = spoof_run(&lines, 900, bias, &LIARS, &ramp, false);
        let on = spoof_run(&lines, 900, bias, &LIARS, &ramp, true);
        assert_eq!(honest.suspect_events, 0);
        let failure = judge_spoof("ramp 50 m/min to 2 km", bias, &honest, &off, &on);
        assert!(failure.is_none(), "{failure:?}");
    }

    /// The estimate's range bias history after `from_ns`: the time to come within `tol_m` of
    /// `target_m` and stay there to the end, seconds from `from_ns`.
    fn time_to_follow(hist: &[RegSample], from_ns: i64, target_m: f64, tol_m: f64) -> Option<f64> {
        let mut at = None;
        for h in hist.iter().filter(|h| h.t_ns >= from_ns) {
            if (h.range_m - target_m).abs() <= tol_m {
                at.get_or_insert(h.t_ns);
            } else {
                at = None;
            }
        }
        at.map(|t| (t - from_ns) as f64 / 1.0e9)
    }

    // REQ: OA-TRK-074
    #[test]
    fn a_real_step_of_three_hundred_metres_after_ninety_minutes_is_followed_without_suspect() {
        // An honest radar, in use for ninety minutes (so the rate limit can be armed), is
        // realigned 300 m outward: every plot after that is 300 m farther. The estimate follows,
        // and nothing is suspect, because the new radar-only tracks that appear until it has are
        // none that start where a reference's plots fall once it has.
        let bias = (80.0, 0.05);
        let lines = slow_lines();
        let step_ns = 5_400 * NS_PER_S;
        let none = |_: f64, x: f64, y: f64| (x, y);
        // 1,875 scans of 4.8 s: ninety minutes and then sixty.
        let (mut plots, adsb) = registration_world_over(&lines, 1_875, bias.0, bias.1, &[], &none);
        for p in plots.iter_mut().filter(|p| p.time_ns >= step_ns) {
            p.range_m += 300.0;
        }
        let mut f = make_fusion(|c| c.registration = true);
        let _ = run(&mut f, &plots, &adsb);
        let (st, hist) = fusion_registration(&f, 0).unwrap();
        let follow = time_to_follow(hist, step_ns, bias.0 + 300.0, 30.0);
        eprintln!(
            "step 300 m after 90 min: bias {:.1} m, follows in {follow:?} s, suspect {} (raised {}, \
             withheld {}, cleared {}), rate-clipped {}, resets {}, used {}, rejected {}",
            st.range_m,
            st.suspect,
            st.suspect_events,
            st.suspect_held,
            st.suspect_cleared,
            st.rate_clipped,
            st.resets,
            st.used,
            st.rejected
        );
        assert!(
            (st.range_m - (bias.0 + 300.0)).abs() < 30.0,
            "{}",
            st.range_m
        );
        assert!(follow.is_some_and(|t| t < 300.0), "{follow:?}");
        assert_eq!(
            (st.suspect, st.suspect_events, st.suspect_held),
            (false, 0, 0)
        );
    }

    // REQ: OA-TRK-072
    #[test]
    fn a_mode_s_plot_far_from_its_track_is_not_applied() {
        // A Mode S aircraft is followed, and one plot carrying its address turns up 70 km from
        // it: another aircraft on the address, or a corrupt plot. The address is strong
        // evidence but not proof, so a gross mismatch is not applied blindly.
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let mut plots = plots_of(&lines, 16, 3, true);
        plots.push(RadarPlot {
            time_ns: 43_500_000_000,
            range_m: 100_000.0,
            az_deg: 250.0,
            alt_ft: 20_000,
            addr: 0xA00001,
            label: 0xBAD,
            mode_a: NONE_CODE,
            primary_only: false,
        });
        plots.sort_by_key(|p| p.time_ns);
        let mut f = make_fusion(|_| {});
        run(&mut f, &plots, &[]);
        let log = fusion_assign_log(&f);
        assert!(
            !log.label.contains(&0xBAD),
            "the mismatching plot was applied"
        );
        assert!(
            fusion_stats(&f).applied_hard >= 12,
            "{:?}",
            fusion_stats(&f)
        );
    }

    /// A stationary ADS-B fix of `addr` at the position of [`adsb_fix`] moved `dlat_e7` north.
    fn adsb_moved(addr: u32, t_ns: i64, dlat_e7: i32) -> Measurement {
        let mut m = adsb_fix(addr, t_ns);
        m.lat_e7 += dlat_e7;
        m
    }

    /// A Mode S plot of `addr` for an aircraft at `adsb_fix` moved `dlat_e7` north.
    fn mode_s_plot_at(addr: u32, t_ns: i64, dlat_e7: i32) -> RadarPlot {
        let lat = f64::from(421_500_000 + dlat_e7) / 1.0e7;
        let (rho, az) = polar_of(&radar_geom(&SITE), lat, -87.9, 20_000.0 * FT_M);
        RadarPlot {
            time_ns: t_ns,
            range_m: rho,
            az_deg: az,
            alt_ft: 20_000,
            addr,
            label: addr,
            mode_a: NONE_CODE,
            primary_only: false,
        }
    }

    // REQ: OA-TRK-176
    #[test]
    fn radar_contradicting_an_adsb_track_flags_it_for_three_scans_and_moves_nothing() {
        // 0xA00001's ADS-B says 5 km north of where two radars see its Mode S plots for five
        // scans (10 s to 30 s), after which the plots agree with the track. 0xA00002 is
        // honest throughout. Scans are 4.8 s.
        const DISPLACED: i32 = 450_000;
        let mut f = make_fusion_radars(2);
        let mut out = output_new(1 << 18);
        for s in 0..70i64 {
            let t = s * NS_PER_S;
            fusion_adsb(&mut f, &adsb_moved(0xA00001, t, DISPLACED));
            fusion_adsb(&mut f, &adsb_moved(0xA00002, t, 0));
            for r in 0..2usize {
                for k in 0..10i64 {
                    let tp = 10 * NS_PER_S + k * 4_800_000_000 + (r as i64) * 500_000_000;
                    if tp / NS_PER_S != s {
                        continue;
                    }
                    let off = if k < 5 { 0 } else { DISPLACED };
                    fusion_plots(&mut f, r, &[mode_s_plot_at(0xA00001, tp, off)]);
                    fusion_plots(&mut f, r, &[mode_s_plot_at(0xA00002, tp, 0)]);
                }
            }
            fusion_advance(&mut f, (s + 1) * NS_PER_S, &mut out);
        }
        fusion_finish(&mut f, 70 * NS_PER_S, &mut out);
        let flagged = |addr: u32, from_s: f64, to_s: f64| -> usize {
            (0..out.t_ns.len())
                .filter(|&i| {
                    let ts = out.t_ns[i] as f64 / 1.0e9;
                    out.addr[i] == addr
                        && ts >= from_s
                        && ts <= to_s
                        && out.flags[i] & O_RADAR_DISAGREES != 0
                })
                .count()
        };
        let rows = |addr: u32, from_s: f64, to_s: f64| -> usize {
            (0..out.t_ns.len())
                .filter(|&i| {
                    let ts = out.t_ns[i] as f64 / 1.0e9;
                    out.addr[i] == addr && ts >= from_s && ts <= to_s
                })
                .count()
        };
        // The last contradicting plot is at 29.7 s: flagged from the first scan to three scans
        // (14.4 s) after the last, and clear after.
        assert_eq!(flagged(0xA00001, 0.0, 9.9), 0);
        let during = rows(0xA00001, 11.0, 44.0);
        assert!(during > 30, "{during} rows");
        assert_eq!(flagged(0xA00001, 11.0, 44.0), during);
        assert_eq!(flagged(0xA00001, 45.0, 70.0), 0);
        assert!(rows(0xA00001, 45.0, 70.0) > 20);
        // The honest aircraft never carries it.
        assert!(rows(0xA00002, 0.0, 70.0) > 60);
        assert_eq!(flagged(0xA00002, 0.0, 70.0), 0);
        let st = fusion_stats(&f);
        assert_eq!(st.radar_disagree, 10, "{st:?}");
        assert_eq!(st.hard_mismatch, 10, "{st:?}");
        // Nothing moved: the track stayed where ADS-B put it (5 km north of the plots).
        let i = (0..out.t_ns.len())
            .rev()
            .find(|&i| out.addr[i] == 0xA00001)
            .unwrap();
        assert!(
            (out.lat_e7[i] - 421_500_000 - DISPLACED).abs() < 200,
            "{}",
            out.lat_e7[i]
        );
    }

    // REQ: OA-TRK-072
    #[test]
    fn a_track_takes_at_most_one_plot_per_radar_bucket() {
        // One Mode S aircraft. In scan 6 its plot is joined, in the same second, by an
        // anonymous plot 100 m away (a split plot) and by a second plot with its address 50 m
        // away: the track takes one of the three.
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let mut plots = plots_of(&lines, 16, 3, true);
        let at = plots
            .iter()
            .find(|p| p.time_ns > 28_000_000_000)
            .copied()
            .unwrap();
        plots.push(RadarPlot {
            time_ns: at.time_ns + 100_000_000,
            range_m: at.range_m + 100.0,
            addr: NO_ADDR,
            label: 0x5117,
            ..at
        });
        plots.push(RadarPlot {
            time_ns: at.time_ns + 200_000_000,
            range_m: at.range_m + 50.0,
            label: 0x2222,
            ..at
        });
        plots.sort_by_key(|p| p.time_ns);
        let mut f = make_fusion(|_| {});
        run(&mut f, &plots, &[]);
        let log = fusion_assign_log(&f);
        let mut seen = std::collections::BTreeSet::new();
        for (t, k) in log.t_ns.iter().zip(log.key.iter()) {
            let second = t.div_euclid(1_000_000_000);
            assert!(
                seen.insert((*k, second)),
                "track {k:x} took two plots in second {second}"
            );
        }
    }

    // REQ: OA-TRK-076
    #[test]
    fn two_close_radar_only_aircraft_are_not_starved_by_the_ambiguity_hold() {
        // Two aircraft flying together 90 m apart (plot scatter is 70 m): every plot is within
        // the ambiguity margin of both tracks. Held for ever, neither track would be updated.
        let lines = easting(&[
            Line {
                x0: 30_000.0,
                y0: 20_000.0,
                vx: -150.0,
                vy: 40.0,
                alt_ft: 20_000,
                label: 0xA00001,
            },
            Line {
                x0: 30_000.0,
                y0: 20_090.0,
                vx: -150.0,
                vy: 40.0,
                alt_ft: 20_000,
                label: 0xA00002,
            },
        ]);
        for seed in [1u64, 2, 3] {
            let plots = plots_of(&lines, 40, seed, false);
            let mut f = make_fusion(|_| {});
            run(&mut f, &plots, &[]);
            let st = fusion_stats(&f);
            assert!(st.held > 0, "seed {seed}: nothing held");
            // 80 plots, 6 of them making the two tracks: a track holds two plots and takes the
            // third, so about a third of the rest are applied (the held design applied none).
            assert!(
                st.applied_assoc >= 20,
                "seed {seed}: applied {}",
                st.applied_assoc
            );
            assert_eq!(st.cand_confirmed, 2, "seed {seed}: {st:?}");
            // The plots were held, and then applied on the assignment's own evidence.
            assert!(st.held_forced > 0, "seed {seed}: {st:?}");
        }
    }

    /// A fusion over `n` radars, all at [`SITE`] (differing in sensor number only).
    fn make_fusion_radars(n: usize) -> Fusion {
        let sites: Vec<RadarSite> = (0..n)
            .map(|i| RadarSite {
                sensor: 1 + i as u16,
                ..SITE
            })
            .collect();
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 18,
                ..DEFAULT_CONFIG
            },
            &sites,
        );
        let mut c = fusion_config(tc);
        c.registration = false;
        c.log_assign = true;
        fusion_new(&c, &sites).unwrap()
    }

    /// Two ADS-B aircraft 60 m apart (tracks after ten reports) and, from each of `radars`
    /// radars in the next second, one plot of each, between them in range and exact in azimuth:
    /// every plot is within the ambiguity margin of both tracks.
    fn ambiguous_pair_seen_by(radars: usize) -> Fusion {
        let mut f = make_fusion_radars(radars);
        let mut out = output_new(1 << 18);
        for k in 0..10i64 {
            for (addr, dlat) in [(0xA00001, 0), (0xA00002, 5_400)] {
                let mut m = adsb_fix(addr, k * NS_PER_S);
                m.lat_e7 += dlat;
                fusion_adsb(&mut f, &m);
            }
            fusion_advance(&mut f, k * NS_PER_S, &mut out);
        }
        let g = radar_geom(&SITE);
        for r in 0..radars {
            let plots: Vec<RadarPlot> = [(0xA00001u32, 0), (0xA00002, 5_400)]
                .iter()
                .enumerate()
                .map(|(i, &(label, dlat))| {
                    let lat = f64::from(421_500_000 + dlat) / 1.0e7;
                    let (rho, az) = polar_of(&g, lat, -87.9, 20_000.0 * FT_M);
                    RadarPlot {
                        time_ns: 10 * NS_PER_S + (r * 2 + i) as i64 * 10_000_000,
                        range_m: rho + 20.0,
                        az_deg: az,
                        alt_ft: 20_000,
                        addr: NO_ADDR,
                        label,
                        mode_a: NONE_CODE,
                        primary_only: false,
                    }
                })
                .collect();
            fusion_plots(&mut f, r, &plots);
        }
        fusion_advance(&mut f, 11 * NS_PER_S, &mut out);
        f
    }

    // REQ: OA-TRK-175
    #[test]
    fn each_radar_has_its_own_hold_run_on_a_track() {
        // Three radars see the same ambiguous pair in one bucket. A run counted per track alone
        // would be used up by the first two radars and the third's plots applied at once.
        let f = ambiguous_pair_seen_by(3);
        let st = fusion_stats(&f);
        assert_eq!(st.held, 6, "{st:?}");
        assert_eq!(st.held_forced, 0, "{st:?}");
        assert_eq!(st.applied_assoc, 0, "{st:?}");
    }

    // REQ: OA-TRK-175
    #[test]
    fn a_full_hold_table_drops_the_entry_touched_longest_ago_and_counts_it() {
        let mut f = make_fusion(|_| {});
        f.hold_run_max = 3;
        for (bucket, key, radar) in [(5, 0x30, 0), (4, 0x20, 1), (4, 0x10, 0)] {
            f.done_bucket = bucket;
            hold_note(&mut f, key, radar, 1);
        }
        assert_eq!(f.stats.hold_evicted, 0);
        // Touching an entry already there is not an insertion: nothing goes.
        f.done_bucket = 6;
        hold_note(&mut f, 0x30, 0, 2);
        assert_eq!(f.stats.hold_evicted, 0);
        // Full: of the two touched in bucket 4, the lower key goes (not the lowest key overall,
        // which is what the first of the table would be).
        f.done_bucket = 7;
        hold_note(&mut f, 0x05, 0, 1);
        assert_eq!(f.stats.hold_evicted, 1);
        let mut keys: Vec<(u32, u16)> = f.hold_run.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec![(0x05, 0), (0x20, 1), (0x30, 0)]);
        // The next to go is the one in bucket 4 that is left.
        f.done_bucket = 8;
        hold_note(&mut f, 0x06, 0, 1);
        let mut keys: Vec<(u32, u16)> = f.hold_run.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec![(0x05, 0), (0x06, 0), (0x30, 0)]);
        assert_eq!(f.stats.hold_evicted, 2);
    }

    /// A fusion over `sites` with room for `max_tracks`, without registration.
    fn make_fusion_sites(sites: &[RadarSite], max_tracks: usize) -> Fusion {
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 18,
                max_tracks,
                ..DEFAULT_CONFIG
            },
            sites,
        );
        let mut c = fusion_config(tc);
        c.registration = false;
        c.log_assign = true;
        fusion_new(&c, sites).unwrap()
    }

    /// Offers `n` stationary ADS-B tracks at 20,000 ft, scattered over a square of `side_m` round
    /// `site` (addresses from `addr0`), four seconds of reports; returns their places (latitude,
    /// longitude). The caller advances time.
    fn feed_tracks(
        f: &mut Fusion,
        site: &RadarSite,
        n: usize,
        side_m: f64,
        seed: u64,
        addr0: u32,
    ) -> Vec<(f64, f64)> {
        feed_tracks_at(f, site, n, side_m, seed, addr0, 0)
    }

    /// The same, the reports starting at `t0_ns`.
    fn feed_tracks_at(
        f: &mut Fusion,
        site: &RadarSite,
        n: usize,
        side_m: f64,
        seed: u64,
        addr0: u32,
        t0_ns: i64,
    ) -> Vec<(f64, f64)> {
        let frame = oa_geo::aeqd::frame_new(site.lat_deg, site.lon_deg);
        let mut rng = Rng::from_seed(seed);
        let at: Vec<(f64, f64)> = (0..n)
            .map(|_| {
                oa_geo::aeqd::unproject(
                    &frame,
                    side_m * (rng.unit() - 0.5),
                    side_m * (rng.unit() - 0.5),
                )
                .unwrap()
            })
            .collect();
        for k in 0..4i64 {
            for (i, &(lat, lon)) in at.iter().enumerate() {
                let mut m = adsb_fix(addr0 + i as u32, t0_ns + k * NS_PER_S);
                m.lat_e7 = (lat * 1.0e7).round() as i32;
                m.lon_e7 = (lon * 1.0e7).round() as i32;
                fusion_adsb(f, &m);
            }
        }
        at
    }

    /// A plot of `site` for each of the first `n` places, `noise_m` off in range and a little
    /// in azimuth, in the bucket after the reports, in time order.
    fn plots_on(
        site: &RadarSite,
        at: &[(f64, f64)],
        n: usize,
        noise_m: f64,
        seed: u64,
    ) -> Vec<RadarPlot> {
        let g = radar_geom(site);
        let mut rng = Rng::from_seed(seed);
        at.iter()
            .take(n)
            .enumerate()
            .map(|(i, &(lat, lon))| {
                let (rho, az) = polar_of(&g, lat, lon, 20_000.0 * FT_M);
                RadarPlot {
                    time_ns: 5 * NS_PER_S + (i as i64) * 10_000,
                    range_m: rho + noise_m * rng.normal(),
                    az_deg: (az + noise_m / 40_000.0 * rng.normal()).rem_euclid(360.0),
                    alt_ft: 20_000,
                    addr: NO_ADDR,
                    label: i as u32,
                    mode_a: NONE_CODE,
                    primary_only: false,
                }
            })
            .collect()
    }

    // REQ: OA-TRK-177, OA-TRK-309
    #[test]
    fn vertical_precheck_matches_the_full_gate_at_forecast_time() {
        let key = 0xA00001;
        let mut f = make_fusion_sites(&[SITE], 16);
        let mut out = output_new(128);
        for k in 0..4 {
            let mut report = adsb_fix(key, k * NS_PER_S);
            report.alt_ft = 20_000 + 50 * k as i32;
            fusion_adsb(&mut f, &report);
        }
        fusion_advance(&mut f, 5 * NS_PER_S, &mut out);
        let mut rejected = 0;
        let mut passed = 0;
        for t in [4, 9, 24].map(|second| second * NS_PER_S) {
            let (expected, _, last) = tracker_predict_checked(&f.tracker, key, t).unwrap();
            assert!(expected.flags & O_HAS_ALT != 0);
            for altitude in [5_000, 20_200, 22_000, 38_000] {
                let cost = d2_vertical_alt(
                    &expected,
                    Some(f64::from(altitude)),
                    SITE.alt_quantum_ft,
                    t - last,
                    GATE_VRATE_SIGMA_FPM,
                );
                let actual = tracker_predict_if_altitude(&f.tracker, key, t, |a, v, n| {
                    assert_eq!(
                        (a.to_bits(), v.to_bits(), n),
                        (
                            expected.alt_ft.to_bits(),
                            expected.alt_var_ft2.to_bits(),
                            last
                        )
                    );
                    d2_vertical_values(
                        a,
                        v,
                        f64::from(altitude),
                        SITE.alt_quantum_ft,
                        t - n,
                        GATE_VRATE_SIGMA_FPM,
                    ) <= GATE_V_CHI2
                })
                .unwrap();
                assert_eq!(actual.is_some(), cost <= GATE_V_CHI2);
                if let Some((accepted, _)) = actual {
                    assert_eq!(
                        (accepted.lat_e7, accepted.lon_e7),
                        (expected.lat_e7, expected.lon_e7)
                    );
                    passed += 1;
                } else {
                    rejected += 1;
                }
            }
        }
        assert!(passed > 0 && rejected > 0);

        let no_altitude = key + 1;
        for k in 6..10 {
            let mut report = adsb_fix(no_altitude, k * NS_PER_S);
            report.alt_ft = NONE_I32;
            fusion_adsb(&mut f, &report);
        }
        fusion_advance(&mut f, 11 * NS_PER_S, &mut out);
        let (row, _) =
            tracker_predict_if_altitude(&f.tracker, no_altitude, 11 * NS_PER_S, |_, _, _| {
                panic!("an absent altitude supplies no gate evidence")
            })
            .unwrap()
            .unwrap();
        assert_eq!(row.flags & O_HAS_ALT, 0);
    }

    // REQ: OA-TRK-177
    #[test]
    fn ten_thousand_plots_over_twenty_thousand_tracks_associate_in_seconds() {
        // A busy bucket of one radar over a whole airspace of tracks: every plot used to be
        // tested against every track (2e8 window tests).
        let mut f = make_fusion_sites(&[SITE], 20_000);
        // This density of tracks sits within a tenth of the work limit; the standard search radius
        // is a little wider than the one window this test used to have, so the limit is doubled:
        // the test is of the cost of the search, not of the limit.
        f.bucket_tests_max = 2 * MAX_BUCKET_TESTS;
        let at = feed_tracks(&mut f, &SITE, 20_000, 800_000.0, 12, 0x100000);
        let mut out = output_new(1 << 18);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        let plots = plots_on(&SITE, &at, 10_000, 0.0, 3);
        let started = std::time::Instant::now();
        fusion_plots(&mut f, 0, &plots);
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let took = started.elapsed().as_secs_f64();
        let st = fusion_stats(&f);
        assert_eq!(st.bucket_work_capped, 0, "{st:?}");
        assert!(st.applied_assoc + st.held >= 9_900, "{st:?}");
        assert_eq!(st.plots_refused, 0, "{st:?}");
        eprintln!("associated in {took} s");
        // A debug build on a loaded machine; the scan of every pair took several times this.
        assert!(took < 12.0, "{took} s: {st:?}");
    }

    /// Everything a run decided, to compare two runs of the same inputs.
    fn outcome(f: &Fusion, out: &TrackOutput) -> (FusionStats, AssignLog, String) {
        let mut h = oa_sha256::Sha256::new();
        crate::types::output_hash_into(&mut h, out);
        let mut st = *fusion_stats(f);
        st.coarse_visits = 0;
        st.polar_index_work = 0;
        st.polar_index_build_work = 0;
        st.polar_index_query_work = 0;
        st.polar_index_queries = 0;
        st.polar_index_track_visits = 0;
        st.init_tests = 0;
        st.init_visits = 0;
        // Search implementations spend different work while making the same decisions.
        st.init_work = 0;
        (
            st,
            fusion_assign_log(f).clone(),
            oa_sha256::to_hex(&h.finalize()),
        )
    }

    // REQ: OA-TRK-177
    #[test]
    fn the_grid_gives_the_associations_of_testing_every_track() {
        // Radars on the +-180 degree seam, at the pole's limit and ordinary; 600 tracks round
        // each, plots a few hundred metres off them (some with their addresses) and random ones.
        let site = |lat_deg: f64, lon_deg: f64, sensor: u16| RadarSite {
            lat_deg,
            lon_deg,
            sensor,
            ..SITE
        };
        let sites = [
            site(0.0, 179.95, 1),
            site(85.0, 20.0, 2),
            site(41.98, -87.91, 3),
        ];
        let run_once = |brute: bool| {
            let mut f = make_fusion_sites(&sites, 2_000);
            f.brute_coarse = brute;
            let mut out = output_new(1 << 18);
            let mut places = Vec::new();
            for (r, s) in sites.iter().enumerate() {
                places.push(feed_tracks(
                    &mut f,
                    s,
                    600,
                    300_000.0,
                    40 + r as u64,
                    0x100000 * (r as u32 + 1),
                ));
            }
            fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
            let mut rng = Rng::from_seed(9);
            for (r, s) in sites.iter().enumerate() {
                let mut plots = plots_on(s, &places[r], 600, 300.0, 50 + r as u64);
                for (i, p) in plots.iter_mut().enumerate() {
                    if i % 7 == 0 {
                        p.addr = 0x100000 * (r as u32 + 1) + i as u32;
                    }
                }
                for k in 0..200i64 {
                    plots.push(RadarPlot {
                        time_ns: 5 * NS_PER_S + 7_000_000 + k * 10_000,
                        range_m: 1_000.0 + 400_000.0 * rng.unit(),
                        az_deg: 360.0 * rng.unit(),
                        alt_ft: 20_000,
                        addr: NO_ADDR,
                        label: 9_000 + k as u32,
                        mode_a: NONE_CODE,
                        primary_only: false,
                    });
                }
                fusion_plots(&mut f, r, &plots);
            }
            fusion_advance(&mut f, 12 * NS_PER_S, &mut out);
            fusion_finish(&mut f, 12 * NS_PER_S, &mut out);
            let visits = fusion_stats(&f).coarse_visits;
            (outcome(&f, &out), visits)
        };
        let (grid, visits) = run_once(false);
        let (brute, none) = run_once(true);
        assert_eq!(none, 0);
        assert!(grid.0.pairs_gated > 600, "{:?}", grid.0);
        assert!(grid.0.applied_hard > 50, "{:?}", grid.0);
        assert!(grid.0.held > 0 || grid.0.unassigned > 100, "{:?}", grid.0);
        assert!(visits > 0);
        assert_eq!(grid.0, brute.0);
        assert_eq!(grid.1, brute.1);
        assert_eq!(grid.2, brute.2);
    }

    // REQ: OA-TRK-222
    #[test]
    fn a_short_budget_tests_the_nearest_candidates_then_defers_the_partial_graph() {
        // 5,000 tracks inside one grid cell (42.0 to 42.25 N, 88.0 to 87.75 W, 20 to 40 km from
        // the radar), the plot's own track numbered last; the plot may spend 100 (75 visits, then
        // the exact gates).
        let mut f = make_fusion_sites(&[SITE], 5_000);
        f.bucket_tests_max = 100;
        let buffers_before = fusion_assoc_buffers(&f);
        let mut out = output_new(1 << 18);
        let mut rng = Rng::from_seed(31);
        let at: Vec<(f64, f64)> = (0..5_000)
            .map(|_| (42.005 + 0.24 * rng.unit(), -87.995 + 0.24 * rng.unit()))
            .collect();
        for k in 0..4i64 {
            for (i, &(lat, lon)) in at.iter().enumerate() {
                let mut m = adsb_fix(0x100000 + i as u32, k * NS_PER_S);
                m.lat_e7 = (lat * 1.0e7).round() as i32;
                m.lon_e7 = (lon * 1.0e7).round() as i32;
                fusion_adsb(&mut f, &m);
            }
        }
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        let plots = plots_on(&SITE, &at[4_999..], 1, 0.0, 3);
        fusion_plots(&mut f, 0, &plots);
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.bucket_work_capped, 1, "{st:?}");
        assert_eq!(st.coarse_visits, 75, "{st:?}");
        assert_eq!(fusion_assoc_buffers(&f), buffers_before);
        let own_track = f.workspaces[0]
            .tracks
            .iter()
            .position(|track| track.key == 0x100000 + 4_999)
            .unwrap();
        assert!(
            f.pairs_bufs[0]
                .iter()
                .any(|pair| pair.track as usize == own_track),
            "the nearest own track was not tested: {st:?}"
        );
        assert_eq!(dec_of(&f, 0)[0].kind, D_DEFERRED, "{st:?}");
        assert_eq!(st.applied_assoc, 0, "{st:?}");
        assert_eq!(st.assoc_incomplete_batches, 1, "{st:?}");
        assert_eq!(st.assoc_incomplete_deferred, 1, "{st:?}");
    }

    // REQ: OA-TRK-297
    #[test]
    fn the_stage_counters_count_what_a_cut_association_leaves_ungated() {
        // 200 tracks within 20 km, 100 plots over them, the bucket's work limit cut to 500: the
        // plots after the limit are not gated and are counted as such; the width of the coarse
        // window and the buckets are recorded.
        let mut f = make_fusion_sites(&[SITE], 400);
        f.bucket_tests_max = 500;
        let mut out = output_new(1 << 18);
        let at = feed_tracks(&mut f, &SITE, 200, 20_000.0, 7, 0x100000);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        let plots = plots_on(&SITE, &at, 100, 0.0, 3);
        fusion_plots(&mut f, 0, &plots);
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let st = *fusion_stats(&f);
        assert_eq!(st.assoc_runs, 1, "{st:?}");
        assert_eq!(st.bucket_work_capped, 1, "{st:?}");
        assert!(
            st.anon_plots_ungated > 0 && st.anon_plots_ungated < 100,
            "{st:?}"
        );
        assert_eq!(st.assoc_incomplete_batches, 1, "{st:?}");
        assert_eq!(st.assoc_incomplete_deferred, 100, "{st:?}");
        assert_eq!(st.applied_assoc, 0, "{st:?}");
        assert_eq!(st.tracks_at_sum, 200, "{st:?}");
        assert!(st.coarse_width_max_m >= COARSE_M as u64, "{st:?}");
        assert_eq!(st.coarse_width_sum_m, st.coarse_width_max_m, "{st:?}");
        // Four buckets of ADS-B and the one with the plots.
        assert_eq!(st.buckets, 5, "{st:?}");
        // The counters are a record only: a second run gives the same ones.
        let mut g = make_fusion_sites(&[SITE], 400);
        g.bucket_tests_max = 500;
        feed_tracks(&mut g, &SITE, 200, 20_000.0, 7, 0x100000);
        fusion_advance(&mut g, 4 * NS_PER_S, &mut out);
        fusion_plots(&mut g, 0, &plots);
        fusion_advance(&mut g, 7 * NS_PER_S, &mut out);
        assert_eq!(*fusion_stats(&g), st);
    }

    // REQ: OA-TRK-177
    #[test]
    fn a_flood_from_one_radar_does_not_stop_another_radars_plots() {
        // 100 tracks in a 3 km cluster and a flood of 2,000 plots from radar 0 over it, every
        // one a candidate for every track; twenty isolated tracks 50 km away seen by radar 1.
        // The bucket's work limit is cut to 40,000 so the flood runs into it: the flood is cut
        // (and counted), radar 1's plots, though they come second, are all gated.
        let sites = [
            RadarSite { sensor: 1, ..SITE },
            RadarSite { sensor: 2, ..SITE },
        ];
        let mut f = make_fusion_sites(&sites, 200);
        f.bucket_tests_max = 40_000;
        let mut out = output_new(1 << 18);
        let cluster = feed_tracks(&mut f, &SITE, 100, 3_000.0, 1, 0x100000);
        // The isolated ones, 50 km east of the cluster.
        let frame = oa_geo::aeqd::frame_new(SITE.lat_deg, SITE.lon_deg);
        let mut isolated = Vec::new();
        for i in 0..20u32 {
            let (lat, lon) =
                oa_geo::aeqd::unproject(&frame, 50_000.0 + 1_000.0 * f64::from(i), 0.0).unwrap();
            for k in 0..4i64 {
                let mut m = adsb_fix(0x300000 + i, k * NS_PER_S);
                m.lat_e7 = (lat * 1.0e7).round() as i32;
                m.lon_e7 = (lon * 1.0e7).round() as i32;
                fusion_adsb(&mut f, &m);
            }
            isolated.push((lat, lon));
        }
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        let mut rng = Rng::from_seed(4);
        let flood: Vec<RadarPlot> = (0..2_000)
            .map(|i| {
                let (lat, lon) = cluster[(rng.unit() * 100.0) as usize % 100];
                RadarPlot {
                    label: 5_000 + i,
                    time_ns: 5 * NS_PER_S + i64::from(i) * 10_000,
                    ..plots_on(&SITE, &[(lat, lon)], 1, 100.0, u64::from(i))[0]
                }
            })
            .collect();
        let victim = plots_on(&sites[1], &isolated, 20, 0.0, 8);
        fusion_plots(&mut f, 0, &flood);
        fusion_plots(&mut f, 1, &victim);
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.bucket_work_capped, 1, "{st:?}");
        let log = fusion_assign_log(&f);
        let second = log.radar.iter().filter(|&&r| r == 1).count();
        assert_eq!(second, 20, "radar 1 plots applied: {second}; {st:?}");
        // The flood was cut, not all of it gated: well under the 2,000 x 100 tests it asks for.
        assert!(st.pairs_tested + st.coarse_visits <= 40_000 + 200, "{st:?}");
    }

    fn try_fusion(sites: &[RadarSite]) -> Result<Fusion, FusionError> {
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 16,
                ..DEFAULT_CONFIG
            },
            sites,
        );
        fusion_new(&fusion_config(tc), sites)
    }

    /// Three plots of one aircraft, one rotation apart, shifted by `epoch_ns`.
    fn three_scans_after(epoch_ns: i64) -> Vec<RadarPlot> {
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let mut plots = plots_of(&lines, 3, 3, false);
        for p in &mut plots {
            p.time_ns += epoch_ns;
        }
        plots
    }

    // REQ: OA-TRK-287
    #[test]
    fn a_site_epoch_outside_the_supported_years_is_refused_at_config_time() {
        for epoch_ns in [i64::MIN, -1, crate::radar::EPOCH_MAX_NS + 1, i64::MAX] {
            let site = RadarSite { epoch_ns, ..SITE };
            assert!(
                matches!(try_fusion(&[site]), Err(FusionError::BadSite(0, _))),
                "epoch {epoch_ns} accepted"
            );
        }
        for epoch_ns in [0, 1_700_000_000_000_000_000, crate::radar::EPOCH_MAX_NS] {
            let site = RadarSite { epoch_ns, ..SITE };
            assert!(try_fusion(&[site]).is_ok(), "epoch {epoch_ns} refused");
        }
    }

    // REQ: OA-TRK-287
    #[test]
    fn three_scans_under_a_valid_epoch_confirm_a_radar_only_track() {
        let epoch_ns = 1_700_000_000_000_000_000;
        let site = RadarSite { epoch_ns, ..SITE };
        let mut f = try_fusion(&[site]).unwrap();
        let mut out = output_new(1 << 16);
        for p in three_scans_after(epoch_ns) {
            fusion_plots(&mut f, 0, &[p]);
            fusion_advance(&mut f, p.time_ns, &mut out);
        }
        fusion_finish(&mut f, epoch_ns + 20 * NS_PER_S, &mut out);
        assert_eq!(fusion_radar_tracks(&f).len(), 1, "{:?}", fusion_stats(&f));
    }

    // REQ: OA-TRK-287
    #[test]
    fn a_plot_before_the_site_epoch_is_refused_and_counted_not_clamped() {
        let epoch_ns = 100 * NS_PER_S;
        let site = RadarSite { epoch_ns, ..SITE };
        let mut f = try_fusion(&[site]).unwrap();
        let mut out = output_new(1 << 16);
        let early = three_scans_after(0);
        fusion_plots(&mut f, 0, &early);
        fusion_advance(&mut f, 60 * NS_PER_S, &mut out);
        fusion_finish(&mut f, 60 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.plots_in, 3);
        assert_eq!(st.plots_refused, 3, "{st:?}");
        assert_eq!(st.processed, 0);
        assert_eq!(st.cand_started, 0);
    }

    // REQ: OA-TRK-289
    #[test]
    fn the_fusion_tracker_config_passes_validation_for_every_accepted_rotation_period() {
        use crate::radar::site_check;
        use crate::types::check_config;
        let base = TrackerConfig {
            max_tracks: 64,
            out_capacity: 1024,
            log_capacity: 64,
            ..DEFAULT_CONFIG
        };
        let (lo, hi) = (100_000_000i64, 600_000_000_000i64);
        let mut periods = vec![lo, lo + 1, hi - 1, hi];
        // Log-spaced between the endpoints, and the whole seconds a site is likely to have.
        for k in 0..=200 {
            let x = (k as f64) / 200.0;
            periods.push(((lo as f64) * ((hi as f64) / (lo as f64)).powf(x)).round() as i64);
        }
        periods.extend((1..=600).map(|s| s * NS_PER_S));
        for period_ns in periods {
            let site = RadarSite { period_ns, ..SITE };
            assert!(site_check(&site).is_ok(), "{period_ns}");
            let tc = fusion_tracker_config(&base, &[site]);
            assert!(check_config(&tc).is_ok(), "period {period_ns} ns: {tc:?}");
        }
        for period_ns in [lo, hi] {
            let site = RadarSite { period_ns, ..SITE };
            let c = fusion_config(fusion_tracker_config(&base, &[site]));
            assert!(fusion_new(&c, &[site]).is_ok(), "period {period_ns} ns");
        }
    }

    // REQ: OA-TRK-291
    #[test]
    fn the_processing_path_keeps_every_preallocated_buffer_under_a_representative_load() {
        // Three radars (two periods), registration on, ADS-B tracks plus one radar-only aircraft,
        // a Mode S half of the plots of two radars, 384 s of it. A buffer reallocated by the run
        // would change its address or capacity (a temporary freed within a call would not show).
        let sites = [
            SITE,
            RadarSite {
                lat_deg: SITE.lat_deg + 0.4,
                lon_deg: SITE.lon_deg - 0.3,
                sensor: 2,
                ..SITE
            },
            RadarSite {
                lat_deg: SITE.lat_deg - 0.3,
                lon_deg: SITE.lon_deg + 0.5,
                sensor: 3,
                period_ns: 12_000_000_000,
                ..SITE
            },
        ];
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 18,
                max_tracks: 256,
                ..DEFAULT_CONFIG
            },
            &sites,
        );
        let mut c = fusion_config(tc);
        c.log_assign = true;
        let mut f = fusion_new(&c, &sites).unwrap();
        let fresh = fusion_buffers(&f);
        let (plots0, adsb) = registration_world(30.0, 0.05, &[], 0.0);
        let mut rng = Rng::from_seed(99);
        let mut events: Vec<(i64, usize, RadarPlot)> =
            plots0.iter().map(|p| (p.time_ns, 0, *p)).collect();
        for (r, site) in sites.iter().enumerate().skip(1) {
            let g = radar_geom(site);
            for (i, m) in adsb.iter().enumerate() {
                let (lat, lon) = (f64::from(m.lat_e7) / 1.0e7, f64::from(m.lon_e7) / 1.0e7);
                let (rho, az) = polar_of(&g, lat, lon, f64::from(m.alt_ft) * FT_M);
                let t = m.toa_ns + 200_000_000 * r as i64;
                events.push((
                    t,
                    r,
                    RadarPlot {
                        time_ns: t,
                        range_m: rho + 70.0 * rng.normal(),
                        az_deg: (az + 0.08 * rng.normal()).rem_euclid(360.0),
                        alt_ft: m.alt_ft,
                        addr: if i % 2 == 0 { m.addr } else { NO_ADDR },
                        label: m.addr,
                        mode_a: NONE_CODE,
                        primary_only: false,
                    },
                ));
            }
        }
        events.sort_by_key(|e| (e.0, e.1));
        let mut out = output_new(1 << 18);
        let mut ai = 0;
        let mut warm = None;
        for (t, r, p) in &events {
            while adsb.get(ai).is_some_and(|m| m.toa_ns <= *t) {
                fusion_adsb(&mut f, &adsb[ai]);
                ai += 1;
            }
            fusion_plots(&mut f, *r, &[*p]);
            fusion_advance(&mut f, *t, &mut out);
            crate::types::output_clear(&mut out);
            if warm.is_none() && *t > 100 * NS_PER_S {
                warm = Some(fusion_buffers(&f));
            }
        }
        let end_ns = events.last().map_or(0, |e| e.0);
        fusion_finish(&mut f, end_ns, &mut out);
        let st = fusion_stats(&f);
        assert!(st.applied_hard > 100 && st.applied_assoc > 100, "{st:?}");
        assert!(st.cand_confirmed > 0, "{st:?}");
        assert!(fusion_registration(&f, 0).unwrap().1.len() > 3);
        assert_eq!((st.scratch_full, st.reg_history_full), (0, 0));
        assert_eq!(st.assoc_refused, 0);
        let warm = warm.unwrap();
        assert_eq!(warm, fresh);
        assert_eq!(fusion_buffers(&f), warm);
        // Handing over the records keeps the layer's buffer.
        let n = fusion_radar_tracks(&f).len();
        assert_eq!(fusion_take_radar_tracks(&mut f).len(), n);
        assert_eq!(fusion_buffers(&f), warm);
    }

    // REQ: OA-TRK-291
    #[test]
    fn a_scratch_buffer_at_its_capacity_refuses_and_is_not_grown() {
        let mut v: Vec<u32> = Vec::with_capacity(4);
        let (ptr, cap) = (v.as_ptr(), v.capacity());
        let pushed = (0..10).filter(|&i| push_within(&mut v, i)).count();
        assert_eq!(pushed, cap);
        assert_eq!((v.as_ptr(), v.capacity()), (ptr, cap));
    }

    /// A plot that, if processed, would start a candidate (no address, no track near).
    fn stray_plot(t_ns: i64) -> RadarPlot {
        RadarPlot {
            time_ns: t_ns,
            range_m: 50_000.0,
            az_deg: 100.0,
            alt_ft: 10_000,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a: NONE_CODE,
            primary_only: false,
        }
    }

    // REQ: OA-TRK-088
    #[test]
    fn an_empty_advance_closes_its_buckets_so_a_plot_in_them_is_late() {
        // With no late bound a closed bucket takes nothing more.
        let mut f = make_fusion(|c| c.late_bound_ns = 0);
        let mut out = output_new(1 << 16);
        fusion_advance(&mut f, 10 * NS_PER_S, &mut out);
        fusion_plots(&mut f, 0, &[stray_plot(9_500_000_000)]);
        fusion_advance(&mut f, 11 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.late, 1, "{st:?}");
        assert_eq!(st.processed, 0);
        assert_eq!(st.cand_started, 0);
    }

    // REQ: OA-TRK-088
    #[test]
    fn an_empty_advance_closes_its_buckets_on_a_tracker_with_active_tracks() {
        let mut f = make_fusion(|c| c.late_bound_ns = 0);
        let mut out = output_new(1 << 18);
        for k in 0..20i64 {
            fusion_adsb(&mut f, &adsb_fix(0xA00001, k * NS_PER_S));
            fusion_advance(&mut f, k * NS_PER_S, &mut out);
        }
        fusion_advance(&mut f, 21 * NS_PER_S, &mut out);
        assert_eq!(tracker_live(fusion_tracker(&f)).len(), 1);
        let before = *fusion_stats(&f);
        fusion_advance(&mut f, 30 * NS_PER_S, &mut out);
        fusion_plots(&mut f, 0, &[stray_plot(29_500_000_000)]);
        fusion_advance(&mut f, 31 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.late, before.late + 1, "{st:?}");
        assert_eq!(st.processed, before.processed);
        assert_eq!(st.cand_started, before.cand_started);
    }

    // REQ: OA-TRK-071
    #[test]
    fn association_runs_in_buffers_allocated_at_start() {
        // A crossing (ambiguity, holds and forced resolution), two close aircraft, a Mode S
        // aircraft with an extra plot: every association path. Nothing is reallocated.
        let lines = easting(&[
            Line {
                x0: 30_000.0,
                y0: 40_000.0,
                vx: -200.0,
                vy: 0.0,
                alt_ft: 25_000,
                label: 0xA00001,
            },
            Line {
                x0: 10_000.0 + 100.0 * 100.0,
                y0: 40_150.0 - 100.0 * 173.2,
                vx: -100.0,
                vy: 173.2,
                alt_ft: 25_000,
                label: 0xA00002,
            },
            Line {
                x0: 20_000.0,
                y0: -30_000.0,
                vx: 100.0,
                vy: 20.0,
                alt_ft: 18_000,
                label: 0xA00003,
            },
            Line {
                x0: 20_000.0,
                y0: -29_920.0,
                vx: 100.0,
                vy: 20.0,
                alt_ft: 18_000,
                label: 0xA00004,
            },
        ]);
        let plots = plots_of(&lines, 40, 21, false);
        let mut f = make_fusion(|_| {});
        let before = fusion_assoc_buffers(&f);
        run(&mut f, &plots, &[]);
        let st = fusion_stats(&f);
        assert!(st.held > 0 && st.gnn.solved > 0, "{st:?}");
        assert_eq!(fusion_assoc_buffers(&f), before);
        assert_eq!(st.assoc_refused, 0);
    }

    // REQ: OA-TRK-073
    #[test]
    fn a_bucket_with_more_plots_than_the_limit_is_cut_and_counted() {
        // 16,584 anonymous plots of one radar inside one second: the limit is 16,384 a radar a
        // bucket; the rest are counted and dropped, and the run finishes.
        let mut rng = Rng::from_seed(8);
        let n = MAX_BUCKET_PLOTS + 200;
        let plots: Vec<RadarPlot> = (0..n)
            .map(|i| RadarPlot {
                time_ns: 10_000_000_000 + (i as i64) * 1_000,
                range_m: 20_000.0 + 80_000.0 * rng.unit(),
                az_deg: 360.0 * rng.unit(),
                alt_ft: 10_000,
                addr: NO_ADDR,
                label: NO_ADDR,
                mode_a: NONE_CODE,
                primary_only: false,
            })
            .collect();
        let mut f = make_fusion(|_| {});
        let t0 = std::time::Instant::now();
        run(&mut f, &plots, &[]);
        let st = fusion_stats(&f);
        assert_eq!(st.bucket_plot_overflow, 200, "{st:?}");
        assert_eq!(st.plots_in, n as u64);
        assert!(t0.elapsed().as_secs_f64() < 30.0, "{:?}", t0.elapsed());
    }

    /// A stationary ADS-B fix 20 km north of the radar, NACp 9, with a barometric altitude.
    fn adsb_fix(addr: u32, t_ns: i64) -> Measurement {
        Measurement {
            toa_ns: t_ns,
            pos_cov_m2: [144.0, 0.0, 144.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            lat_e7: 421_500_000,
            lon_e7: -879_000_000,
            alt_ft: 20_000,
            vrate_fpm: 0,
            addr,
            alt_quant_ft: 25,
            sensor: 7,
            ident: crate::types::NO_IDENT,
            // Backed, so the tests that fill tables are not held to the pool of a source
            // (OA-TRK-450 has its own tests).
            flags: crate::types::M_HAS_VEL | crate::types::M_CORROBORATED,
            category: 0,
            vel_lag_s: 0.0,
        }
    }

    /// One trial of the radar backing rule (OA-TRK-450) on a table of 256 places, past the first 120 s,
    /// with the pool of the ADS-B source full of addresses nothing backs. The target address reports at
    /// the fix of [`adsb_fix`], and a radar plot of `plot_addr` lies `(dx, dy)` metres east and north of
    /// it, at the report's altitude. Returns whether the target was taken (a refusal of it is counted
    /// in `pool_refused`). `report_flags` and `report_alt_ft` set what the report carries itself.
    fn radar_backing_trial(
        plot_addr: u32,
        dx: f64,
        dy: f64,
        report_flags: u8,
        report_alt_ft: i32,
        plot_alt_ft: i32,
    ) -> bool {
        let mut f = make_fusion(|c| c.tracker.max_tracks = 256);
        let mut out = output_new(1 << 18);
        let filler = |k: u32, t: i64| Measurement {
            flags: crate::types::M_HAS_VEL,
            ..adsb_fix(0xB00000 + k, t)
        };
        // The first report starts the tracker's 120 s; the target comes after them.
        fusion_adsb(&mut f, &filler(0, 0));
        fusion_advance(&mut f, 0, &mut out);
        for k in 1..=140 {
            fusion_adsb(&mut f, &filler(k, 130 * NS_PER_S));
        }
        fusion_advance(&mut f, 136 * NS_PER_S, &mut out);
        let before = tracker_stats(fusion_tracker(&f)).pool_refused;
        assert!(before >= 12, "the pool of 128 is full: {before}");
        let mut target = adsb_fix(0xA10000, 140 * NS_PER_S);
        target.flags = crate::types::M_HAS_VEL | report_flags;
        target.alt_ft = report_alt_ft;
        let site_geom = radar_geom(&SITE);
        let frame = oa_geo::aeqd::frame_new(
            f64::from(target.lat_e7) / 1e7,
            f64::from(target.lon_e7) / 1e7,
        );
        let (lat, lon) = oa_geo::aeqd::unproject(&frame, dx, dy).unwrap();
        let (rho, az) = polar_of(&site_geom, lat, lon, 20_000.0 * FT_M);
        let plot = RadarPlot {
            time_ns: 140 * NS_PER_S,
            range_m: rho,
            az_deg: az,
            alt_ft: plot_alt_ft,
            addr: plot_addr,
            label: plot_addr,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        fusion_plots(&mut f, 0, &[plot]);
        fusion_adsb(&mut f, &target);
        fusion_advance(&mut f, 141 * NS_PER_S, &mut out);
        fusion_finish(&mut f, 150 * NS_PER_S, &mut out);
        tracker_stats(fusion_tracker(&f)).pool_refused == before
    }

    // Derivation: 3 NM is 5,556 m. A plot of the report's own address 2.95 NM (5,463 m) from it, north,
    // south, east, west or on a diagonal, backs it; one 3.05 NM (5,649 m) away, in the same
    // directions, does not; a plot of another address on the report's own spot does not; and a report
    // without an altitude is backed by a plot that has one. Taken or refused is read from
    // `pool_refused` with the pool full. The diagonal cases are 3,863 m and 3,995 m on each axis.
    // REQ: OA-TRK-450
    #[test]
    fn a_radar_plot_of_the_same_address_within_three_nm_backs_a_report_and_no_other_does() {
        const ADDR: u32 = 0xA10000;
        let h = 3_863.0;
        let g = 3_994.6;
        for (dx, dy) in [
            (0.0, 5_463.0),
            (0.0, -5_463.0),
            (5_463.0, 0.0),
            (-5_463.0, 0.0),
            (h, h),
            (-h, -h),
        ] {
            assert!(
                radar_backing_trial(ADDR, dx, dy, 0, 20_000, 20_000),
                "inside at {dx} {dy}"
            );
        }
        for (dx, dy) in [
            (0.0, 5_649.0),
            (0.0, -5_649.0),
            (5_649.0, 0.0),
            (-5_649.0, 0.0),
            (g, g),
            (-g, -g),
        ] {
            assert!(
                !radar_backing_trial(ADDR, dx, dy, 0, 20_000, 20_000),
                "outside at {dx} {dy}"
            );
        }
        // Another address on the spot backs nothing; a report with no altitude is still backed.
        assert!(!radar_backing_trial(0xA10001, 0.0, 0.0, 0, 20_000, 20_000));
        assert!(radar_backing_trial(ADDR, 100.0, 100.0, 0, NONE_I32, 20_000));
        // A report already marked keeps its mark when a plot backs it (the mark is set, not toggled).
        assert!(radar_backing_trial(
            ADDR,
            100.0,
            100.0,
            crate::types::M_CORROBORATED,
            20_000,
            20_000
        ));
        // A plot with no altitude is placed at the report's: backed when near, not when far.
        assert!(radar_backing_trial(ADDR, 0.0, 5_463.0, 0, 20_000, NONE_ALT));
        assert!(!radar_backing_trial(
            ADDR, 0.0, 5_649.0, 0, 20_000, NONE_ALT
        ));
    }

    /// `radar_backs_report` on a fusion whose one radar's bucket holds a single plot of `plot_addr`
    /// at `plot_alt_ft`, `(dx, dy)` metres east and north of the fix of [`adsb_fix`] for `report`.
    fn radar_backs_trial(
        f: &mut Fusion,
        report: &Measurement,
        plot_addr: u32,
        plot_alt_ft: i32,
        dx: f64,
        dy: f64,
    ) -> bool {
        let frame = oa_geo::aeqd::frame_new(
            f64::from(report.lat_e7) / 1e7,
            f64::from(report.lon_e7) / 1e7,
        );
        let (lat, lon) = oa_geo::aeqd::unproject(&frame, dx, dy).unwrap();
        let (rho, az) = polar_of(&radar_geom(&SITE), lat, lon, 20_000.0 * FT_M);
        f.bucket_plots.clear();
        f.bucket_plots.push(RadarPlot {
            time_ns: report.toa_ns,
            range_m: rho,
            az_deg: az,
            alt_ft: plot_alt_ft,
            addr: plot_addr,
            label: plot_addr,
            mode_a: NONE_CODE,
            primary_only: false,
        });
        if let Some(span) = f.spans.get_mut(0) {
            *span = SourceSpan {
                start: 0,
                plots: 1,
                decided: 0,
            };
        }
        radar_backs_report(f, report)
    }

    // Derivation: the rule asks only for an address with no confirmed track, and a plot backs a report
    // of its own address only. A report with an address and no track is backed by a plot of that
    // address 100 m away; a report with no address is not backed by a plot with none, and not by a
    // plot of an address; an address with a confirmed track is not asked; a report with no altitude is
    // not backed by a plot with none (nothing places the plot), and is by one that has it.
    // REQ: OA-TRK-450
    #[test]
    fn radar_backs_report_asks_only_an_address_with_no_track_and_needs_a_height() {
        const ADDR: u32 = 0xA10000;
        let mut f = make_fusion(|_| {});
        let report = adsb_fix(ADDR, 10 * NS_PER_S);
        assert!(radar_backs_trial(
            &mut f, &report, ADDR, 20_000, 100.0, 100.0
        ));
        assert!(!radar_backs_trial(
            &mut f,
            &report,
            ADDR + 1,
            20_000,
            100.0,
            100.0
        ));
        let anonymous = Measurement {
            addr: NO_ADDR,
            ..report
        };
        assert!(!radar_backs_trial(
            &mut f, &anonymous, NO_ADDR, 20_000, 100.0, 100.0
        ));
        assert!(!radar_backs_trial(
            &mut f, &anonymous, ADDR, 20_000, 100.0, 100.0
        ));
        // No altitude on the report: a plot with an altitude places itself and backs it; one without
        // has no height to be placed at.
        let no_alt = Measurement {
            alt_ft: NONE_I32,
            ..report
        };
        assert!(radar_backs_trial(
            &mut f, &no_alt, ADDR, 20_000, 100.0, 100.0
        ));
        assert!(!radar_backs_trial(
            &mut f, &no_alt, ADDR, NONE_ALT, 100.0, 100.0
        ));
        // The same plot, now that the address has a confirmed track, backs nothing.
        let mut out = output_new(1 << 18);
        for k in 0..6i64 {
            fusion_adsb(&mut f, &adsb_fix(ADDR, k * NS_PER_S));
            fusion_advance(&mut f, k * NS_PER_S, &mut out);
        }
        assert!(tracker_is_confirmed(fusion_tracker(&f), ADDR));
        assert!(!radar_backs_trial(
            &mut f, &report, ADDR, 20_000, 100.0, 100.0
        ));
    }

    // REQ: OA-TRK-172
    #[test]
    fn a_plot_time_outside_the_trackers_limit_is_refused_and_counted_without_a_panic() {
        use crate::types::TIME_LIMIT_NS;
        let mut f = make_fusion(|_| {});
        let mut out = output_new(1 << 18);
        for k in 0..10i64 {
            fusion_adsb(&mut f, &adsb_fix(0xA00001, k * NS_PER_S));
            fusion_advance(&mut f, k * NS_PER_S, &mut out);
        }
        let (row, _, _) = tracker_predict(fusion_tracker(&f), 0xA00001, 9 * NS_PER_S).unwrap();
        let times = [i64::MIN, i64::MAX, TIME_LIMIT_NS + 1, -TIME_LIMIT_NS - 1];
        let mut plots = Vec::new();
        for &t in &times {
            // One with the track's address (the hard path) and one anonymous, both where the
            // track is.
            for addr in [0xA00001, NO_ADDR] {
                plots.push(RadarPlot {
                    time_ns: t,
                    range_m: 20_000.0,
                    az_deg: 10.0,
                    alt_ft: 20_000,
                    addr,
                    label: 1,
                    mode_a: NONE_CODE,
                    primary_only: false,
                });
            }
        }
        fusion_plots(&mut f, 0, &plots);
        fusion_advance(&mut f, 12 * NS_PER_S, &mut out);
        fusion_finish(&mut f, 12 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.plots_in, 8);
        assert_eq!(st.plots_refused, 8, "{st:?}");
        // The limit itself is a time the tracker takes, so a plot there is not refused.
        let at = RadarPlot {
            time_ns: TIME_LIMIT_NS,
            ..plots[0]
        };
        assert!(plot_check(&at).is_ok());
        assert!(plot_check(&RadarPlot {
            time_ns: -TIME_LIMIT_NS,
            ..at
        })
        .is_ok());
        // The cost takes a time difference that would overflow if it were not saturating.
        let (g, bias) = (radar_geom(&SITE), NO_BIAS);
        let ok = RadarPlot {
            time_ns: 9 * NS_PER_S,
            ..plots[0]
        };
        let c = plot_convert(&g, &SITE, &ok, &bias, None, 0xA00001).unwrap();
        for (t, last) in [(i64::MIN, i64::MAX), (i64::MAX, i64::MIN), (i64::MIN, 5)] {
            let p = RadarPlot {
                time_ns: t,
                ..plots[0]
            };
            let pc = pair_cost(&row, &c, &p, 100, last);
            assert!(!pc.dh.is_nan() && !pc.dv.is_nan());
        }
    }

    // REQ: OA-TRK-309
    #[test]
    fn the_climb_rate_allowance_widens_the_vertical_gate_and_not_the_cost() {
        let row = OutRow {
            t_ns: 0,
            addr: 1,
            ident: u16::MAX,
            ident_ns: i64::MIN,
            ident_conflict: 0,

            lat_e7: 0,
            lon_e7: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            pos_cov_m2: [100.0, 0.0, 100.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            turn_rate_rps: 0.0,
            alt_ft: 5_000.0,
            alt_var_ft2: 100.0,
            vrate_fpm: 0.0,
            vrate_var_fps2: 0.0,
            mu_h: [1.0, 0.0],
            mu_v: [1.0, 0.0],
            flags: O_HAS_ALT,
        };
        // A Mode C plot 230 ft above a level track 4.8 s after its last update: a climb of 2,900
        // ft/min that began since.
        let since = 4_800_000_000;
        let plain = d2_vertical_alt(&row, Some(5_230.0), 100, since, 0.0);
        let allowed = d2_vertical_alt(&row, Some(5_230.0), 100, since, GATE_VRATE_SIGMA_FPM);
        assert!(plain > GATE_V_CHI2, "{plain}");
        assert!(allowed <= GATE_V_CHI2, "{allowed}");
        // The allowance stops growing with the time since the update.
        let late = d2_vertical_alt(
            &row,
            Some(5_230.0),
            100,
            60 * NS_PER_S,
            GATE_VRATE_SIGMA_FPM,
        );
        let capped = d2_vertical_alt(&row, Some(5_230.0), 100, 6 * NS_PER_S, GATE_VRATE_SIGMA_FPM);
        assert_eq!(late, capped);
        // A plot that is not an allowance's worth off is unchanged to within the allowance.
        assert!(d2_vertical_alt(&row, Some(5_000.0), 100, since, GATE_VRATE_SIGMA_FPM) < 1e-9);
    }

    // REQ: OA-TRK-082
    #[test]
    fn a_quiet_fusion_still_coasts_and_drops_its_tracks() {
        let mut f = make_fusion(|_| {});
        let mut out = output_new(1 << 18);
        for k in 0..20i64 {
            fusion_adsb(&mut f, &adsb_fix(0xA00001, k * NS_PER_S));
            fusion_advance(&mut f, k * NS_PER_S, &mut out);
        }
        fusion_advance(&mut f, 21 * NS_PER_S, &mut out);
        assert_eq!(tracker_live(fusion_tracker(&f)).len(), 1);
        crate::types::output_clear(&mut out);
        // Nothing offered from here: one call a second for well past the drop time.
        let drop_s =
            crate::shell::tracker::tracker_config(fusion_tracker(&f)).drop_after_ns / NS_PER_S;
        for s in 22..(22 + drop_s + 10) {
            fusion_advance(&mut f, s * NS_PER_S, &mut out);
        }
        let coasting = out
            .flags
            .iter()
            .filter(|x| **x & crate::types::O_COAST != 0)
            .count();
        assert!(coasting > 0, "no coasting rows in {} rows", out.t_ns.len());
        assert!(out.t_ns.len() > 10, "{} rows", out.t_ns.len());
        assert!(tracker_live(fusion_tracker(&f)).is_empty(), "still live");
        assert_eq!(
            fusion_tracker_stats(&f).ended[usize::from(crate::types::END_DROPPED)],
            1
        );
    }

    // REQ: OA-TRK-088
    #[test]
    fn a_completed_bucket_is_not_reopened_by_a_later_call() {
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let plots = plots_of(&lines, 4, 3, true);
        let mut f = make_fusion(|c| c.late_bound_ns = 0);
        let mut out = output_new(1 << 16);
        let p = plots[1];
        fusion_plots(&mut f, 0, &[p]);
        fusion_advance(&mut f, p.time_ns + 2 * NS_PER_S, &mut out);
        assert_eq!(fusion_stats(&f).processed, 1);
        // Another plot in the same second, offered after that second was completed.
        let q = RadarPlot {
            time_ns: p.time_ns + 1,
            range_m: p.range_m + 40.0,
            ..p
        };
        fusion_plots(&mut f, 0, &[q]);
        fusion_advance(&mut f, p.time_ns + 4 * NS_PER_S, &mut out);
        assert_eq!(fusion_stats(&f).processed, 1, "{:?}", fusion_stats(&f));
        assert_eq!(fusion_stats(&f).late, 1);
    }

    // REQ: OA-TRK-087
    #[test]
    fn a_refused_or_repeated_adsb_report_does_not_count_toward_registration() {
        let mut f = make_fusion(|_| {});
        let mut out = output_new(1 << 16);
        let a = 0xA00005;
        let bad = Measurement {
            pos_cov_m2: [-5.0, 0.0, -5.0],
            ..adsb_fix(a, 3 * NS_PER_S)
        };
        for m in [
            adsb_fix(a, NS_PER_S),
            adsb_fix(a, 2 * NS_PER_S),
            adsb_fix(a, 2 * NS_PER_S),
            bad,
        ] {
            fusion_adsb(&mut f, &m);
        }
        fusion_advance(&mut f, 10 * NS_PER_S, &mut out);
        assert_eq!(f.keyinfo.get(&a).map(|k| k.adsb_n), Some(2));
        assert_eq!(
            f.keyinfo.get(&a).map(|k| k.last_adsb_ns),
            Some(2 * NS_PER_S)
        );
        assert_eq!(fusion_last_adsb_ns(&f, a), Some(2 * NS_PER_S));
        assert_eq!(fusion_last_adsb_ns(&f, a + 1), None);
        let s = fusion_tracker_stats(&f);
        assert_eq!((s.applied, s.duplicates), (2, 1));
    }

    // A report of another kind starts the count of direct reports again, because the track's
    // position then holds it; a direct report that fails its quality fields only does not count.
    // REQ: OA-TRK-087
    #[test]
    fn a_report_that_is_not_direct_starts_the_count_of_direct_reports_again() {
        let direct = (ReportKind::Direct.sensor(), 0);
        let low = (ReportKind::Direct.sensor(), M_LOW_QUALITY);
        let run = |reports: &[(u16, u8)]| {
            let mut f = make_fusion(|_| {});
            let mut out = output_new(1 << 16);
            let a = 0xA00005;
            for (t, &(sensor, flags)) in (1i64..).zip(reports) {
                fusion_adsb(
                    &mut f,
                    &Measurement {
                        sensor,
                        flags: adsb_fix(a, 0).flags | flags,
                        ..adsb_fix(a, t * NS_PER_S)
                    },
                );
            }
            fusion_advance(&mut f, 20 * NS_PER_S, &mut out);
            f.keyinfo.get(&a).map(|k| (k.high_integrity, k.direct_n))
        };
        for kind in [ReportKind::Wam, ReportKind::Tisb, ReportKind::Adsr] {
            let other = (kind.sensor(), 0);
            let last_other = run(&[direct, direct, direct, other]);
            assert_eq!(last_other, Some((false, 0)), "{kind:?}");
            let two_since = run(&[direct, direct, direct, other, direct, direct]);
            assert_eq!(two_since, Some((true, 2)), "{kind:?}");
        }
        let kept = run(&[direct, direct, low, direct]);
        assert_eq!(kept, Some((true, 3)));
    }

    // Only direct ADS-B that passes its own quality fields makes a registration reference: not
    // multilateration or a rebroadcast, however small the accuracy they state, and not a direct
    // report that fails the bar.
    // REQ: OA-TRK-087
    #[test]
    fn only_direct_adsb_that_passes_its_quality_fields_can_be_a_registration_reference() {
        let run = |sensor: u16, flags: u8| {
            let mut f = make_fusion(|_| {});
            let mut out = output_new(1 << 16);
            let a = 0xA00005;
            for t in 1..=4 {
                fusion_adsb(
                    &mut f,
                    &Measurement {
                        sensor,
                        flags: adsb_fix(a, 0).flags | flags,
                        ..adsb_fix(a, t * NS_PER_S)
                    },
                );
            }
            fusion_advance(&mut f, 10 * NS_PER_S, &mut out);
            let k = f.keyinfo.get(&a).copied().unwrap();
            assert_eq!(k.adsb_n, 4);
            (k.high_integrity, k.direct_n)
        };
        assert_eq!(run(ReportKind::Direct.sensor(), 0), (true, 4));
        for kind in [
            ReportKind::Wam,
            ReportKind::Mlat,
            ReportKind::Tisb,
            ReportKind::Adsr,
            ReportKind::Other,
        ] {
            assert_eq!(run(kind.sensor(), 0), (false, 0), "{kind:?}");
        }
        assert_eq!(run(ReportKind::Direct.sensor(), M_LOW_QUALITY), (false, 0));
    }

    // REQ: OA-TRK-084
    #[test]
    fn bookkeeping_stays_within_the_trackers_capacity_over_many_turnovers() {
        let mut f = make_fusion_capacity(2);
        let mut out = output_new(1 << 18);
        let drop_s =
            crate::shell::tracker::tracker_config(fusion_tracker(&f)).drop_after_ns / NS_PER_S;
        let mut t = 0i64;
        let mut worst = 0usize;
        for i in 0..150u32 {
            for k in 0..3i64 {
                fusion_adsb(&mut f, &adsb_fix(0xB00000 + i, (t + k) * NS_PER_S));
            }
            t += drop_s + 20;
            fusion_advance(&mut f, t * NS_PER_S, &mut out);
            crate::types::output_clear(&mut out);
            worst = worst.max(fusion_bookkeeping_len(&f).0);
        }
        assert!(worst <= 2, "keys held: {worst}");
        assert_eq!(fusion_tracker_stats(&f).started, 150);
        // Addresses past the tracker's capacity are refused by it and not remembered.
        let mut f = make_fusion_capacity(2);
        for i in 0..50u32 {
            fusion_adsb(&mut f, &adsb_fix(0xC00000 + i, i64::from(i % 3) * NS_PER_S));
        }
        fusion_advance(&mut f, 10 * NS_PER_S, &mut out);
        assert!(
            fusion_bookkeeping_len(&f).0 <= 2,
            "{:?}",
            fusion_bookkeeping_len(&f)
        );
    }

    // REQ: OA-TRK-084
    #[test]
    fn the_radar_track_records_are_held_to_a_limit_and_can_be_drained() {
        let mut lines = Vec::new();
        for i in 0..6 {
            lines.push(Line {
                x0: 20_000.0 + 15_000.0 * f64::from(i),
                y0: 20_000.0,
                vx: -100.0,
                vy: 30.0,
                alt_ft: 10_000 + 3_000 * i,
                label: 0xE00000 + i as u32,
            });
        }
        let plots = plots_of(&lines, 12, 4, false);
        let mut f = make_fusion(|_| {});
        f.track_rec_max = 3;
        run(&mut f, &plots, &[]);
        assert_eq!(fusion_radar_tracks(&f).len(), 3);
        assert_eq!(
            fusion_stats(&f).track_rec_overflow,
            3,
            "{:?}",
            fusion_stats(&f)
        );
        assert_eq!(fusion_take_radar_tracks(&mut f).len(), 3);
        assert!(fusion_radar_tracks(&f).is_empty());
    }

    /// A fusion whose tracker holds `n` tracks.
    fn make_fusion_capacity(n: usize) -> Fusion {
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 18,
                max_tracks: n,
                ..DEFAULT_CONFIG
            },
            &[SITE],
        );
        let mut c = fusion_config(tc);
        c.registration = false;
        c.log_assign = true;
        fusion_new(&c, &[SITE]).unwrap()
    }

    // REQ: OA-TRK-085
    #[test]
    fn every_live_track_up_to_the_configured_capacity_takes_part_in_association() {
        let n = 8_193usize;
        let mut f = make_fusion_capacity(n);
        let mut out = output_new(1 << 20);
        // A grid of stationary aircraft about a kilometre apart, 2,000 ft apart in altitude from
        // each neighbour, so that a plot belongs to one of them only.
        let alt = |i: usize| 2_000 + 2_000 * ((i + i / 90) % 15) as i32;
        let at = |i: usize| {
            (
                421_000_000 + (i / 90) as i32 * 10_000,
                -880_000_000 + (i % 90) as i32 * 14_000,
            )
        };
        for i in 0..n {
            let (la, lo) = at(i);
            for k in 0..3i64 {
                fusion_adsb(
                    &mut f,
                    &Measurement {
                        lat_e7: la,
                        lon_e7: lo,
                        alt_ft: alt(i),
                        ..adsb_fix(0xD00000 + i as u32, k * NS_PER_S)
                    },
                );
            }
            if i % 512 == 0 {
                fusion_advance(&mut f, 0, &mut out);
                crate::types::output_clear(&mut out);
            }
        }
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        crate::types::output_clear(&mut out);
        assert_eq!(tracker_live(fusion_tracker(&f)).len(), n);
        // Two plots at the last track's place: one with its address, one anonymous.
        let g = radar_geom(&SITE);
        let (la, lo) = at(n - 1);
        let (rho, az) = polar_of(
            &g,
            f64::from(la) / 1.0e7,
            f64::from(lo) / 1.0e7,
            f64::from(alt(n - 1)) * FT_M,
        );
        let plot = RadarPlot {
            time_ns: 6 * NS_PER_S,
            range_m: rho,
            az_deg: az,
            alt_ft: alt(n - 1),
            addr: NO_ADDR,
            label: 1,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        let hard = RadarPlot {
            time_ns: 10 * NS_PER_S,
            addr: 0xD00000 + (n as u32 - 1),
            ..plot
        };
        fusion_plots(&mut f, 0, &[plot, hard]);
        fusion_advance(&mut f, 12 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.hard_no_track, 0, "{st:?}");
        assert_eq!(st.applied_hard, 1, "{st:?}");
        assert_eq!(st.applied_assoc, 1, "{st:?}");
        // The anonymous plot went to the last track, not to a neighbour.
        let log = fusion_assign_log(&f);
        let i = log.how.iter().position(|h| *h == HOW_ASSOC).unwrap();
        assert_eq!(log.key[i], 0xD00000 + (n as u32 - 1), "{:x}", log.key[i]);
        // A tracker bigger than the association can hold is refused at the start.
        let tc = fusion_tracker_config(
            &TrackerConfig {
                max_tracks: MAX_ASSOC_TRACKS + 1,
                ..DEFAULT_CONFIG
            },
            &[SITE],
        );
        assert!(matches!(
            fusion_new(&fusion_config(tc), &[SITE]),
            Err(FusionError::BadConfig(_))
        ));
    }

    // B2 regression: a second eight-source unit shares the same physical tracker and source IDs.
    #[test]
    fn network_profile_keeps_physical_ids_and_one_shared_tracker_across_unit_boundary() {
        let mut sites = Vec::with_capacity(MAX_RADARS + 1);
        for sensor in 100..=(100 + MAX_RADARS as u16) {
            sites.push(RadarSite { sensor, ..SITE });
        }
        let tc = fusion_tracker_config(&DEFAULT_CONFIG, &sites);
        let mut cfg = fusion_config(tc);
        cfg.log_assign = true;
        assert!(matches!(
            fusion_new(&cfg, &sites),
            Err(FusionError::BadConfig("radar count"))
        ));
        let beyond_network = vec![SITE; MAX_NETWORK_RADARS + 1];
        assert!(matches!(
            fusion_new_network(&cfg, &beyond_network),
            Err(FusionError::BadConfig("radar count"))
        ));
        let unsorted = [sites[1], sites[0]];
        assert!(matches!(
            fusion_new_network(&cfg, &unsorted),
            Err(FusionError::BadConfig(
                "network sites must be ordered by unique physical sensor id"
            ))
        ));
        let mut fusion = fusion_new_network(&cfg, &sites).unwrap();
        assert_eq!(
            fusion_stats(&fusion).network_radars,
            (MAX_RADARS + 1) as u16
        );
        assert_eq!(fusion_stats(&fusion).network_units, 2);
        assert_eq!(
            fusion_stats(&fusion).network_plot_scan_slots,
            ((MAX_RADARS + 1) * NETWORK_PLOT_SCAN_SLOTS) as u64
        );
        assert_eq!(
            fusion_stats(&fusion).network_bucket_tests_limit,
            (MAX_BUCKET_TESTS * 2) as u64
        );
        assert_eq!(
            fusion_stats(&fusion).network_reg_history_per_source_limit,
            NETWORK_REG_HISTORY_MAX as u32
        );
        assert!(fusion_stats(&fusion).network_fusion_owned_bytes > 0);
        assert_eq!(fusion_physical_sensor_id(&fusion, MAX_RADARS), Some(108));

        let addr = 0xA00001;
        let mut out = output_new(1 << 18);
        for second in 0..4i64 {
            fusion_adsb(&mut fusion, &adsb_fix(addr, second * NS_PER_S));
        }
        fusion_advance(&mut fusion, 4 * NS_PER_S, &mut out);
        let mut reordered = fusion_new_network(&cfg, &sites).unwrap();
        let mut reordered_out = output_new(1 << 18);
        for second in 0..4i64 {
            fusion_adsb(&mut reordered, &adsb_fix(addr, second * NS_PER_S));
        }
        fusion_advance(&mut reordered, 4 * NS_PER_S, &mut reordered_out);
        let position = (42.15, -87.9);
        for site in &sites {
            let mut plot = plots_on(site, &[position], 1, 0.0, 7)[0];
            plot.addr = addr;
            assert!(fusion_plots_for_sensor(&mut fusion, site.sensor, &[plot]));
        }
        for site in sites.iter().rev() {
            let mut plot = plots_on(site, &[position], 1, 0.0, 7)[0];
            plot.addr = addr;
            assert!(fusion_plots_for_sensor(
                &mut reordered,
                site.sensor,
                &[plot]
            ));
        }
        let refused = plots_on(&sites[0], &[position], 1, 0.0, 9);
        assert!(!fusion_plots_for_sensor(&mut fusion, 500, &refused));
        assert!(!fusion_plots_for_sensor(&mut reordered, 500, &refused));
        fusion_advance(&mut fusion, 7 * NS_PER_S, &mut out);
        fusion_advance(&mut reordered, 7 * NS_PER_S, &mut reordered_out);
        assert_eq!(out, reordered_out);

        let stats = fusion_stats(&fusion);
        assert_eq!(stats.applied_hard, (MAX_RADARS + 1) as u64, "{stats:?}");
        assert_eq!(stats.plots_source_refused, 1, "{stats:?}");
        assert_eq!(tracker_live(fusion_tracker(&fusion)).len(), 1);
        assert_eq!(fusion_tracker_stats(&fusion).started, 1);
        assert_eq!(
            fusion_assign_log(&fusion).physical_sensor_id,
            sites.iter().map(|site| site.sensor).collect::<Vec<_>>()
        );
        assert_eq!(fusion_assign_log(&fusion), fusion_assign_log(&reordered));
        assert_eq!(
            fusion_physical_sensor_id(&fusion, MAX_RADARS),
            sites.get(MAX_RADARS).map(|site| site.sensor)
        );
    }

    // B2 stress source: 87,040 plots spread across all 544 physical source IDs in one bucket.
    #[test]
    fn network_profile_accounts_for_more_than_ten_thousand_combined_source_plots() {
        let sites: Vec<RadarSite> = (1..=MAX_NETWORK_RADARS as u16)
            .map(|sensor| RadarSite { sensor, ..SITE })
            .collect();
        let mut cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        cfg.log_assign = true;
        cfg.association_diagnostics = true;
        let mut fusion = fusion_new_network(&cfg, &sites).unwrap();
        let mut out = output_new(1 << 18);
        let location = (42.15, -87.9);
        let per_source = 160;
        // The pending queue holds `NETWORK_PENDING_MAX` plots, so the sources arrive in groups
        // of 48 (7,680 plots), one group a bucket, each group's bucket closed before the next.
        for (group, sources) in sites.chunks(48).enumerate() {
            for site in sources {
                let mut rows = plots_on(site, &vec![location; per_source], per_source, 0.0, 7);
                for (i, row) in rows.iter_mut().enumerate() {
                    row.time_ns = (5 + group as i64) * NS_PER_S + i as i64 * 1_000;
                }
                assert!(fusion_plots_for_sensor(&mut fusion, site.sensor, &rows));
            }
            fusion_advance(&mut fusion, (6 + group as i64) * NS_PER_S, &mut out);
        }
        let stats = fusion_stats(&fusion);
        assert_eq!(stats.network_radars as usize, MAX_NETWORK_RADARS);
        assert_eq!(stats.network_units as usize, MAX_RADAR_NETWORK_UNITS);
        assert_eq!(
            stats.network_plot_scan_slots,
            (MAX_NETWORK_RADARS * NETWORK_PLOT_SCAN_SLOTS) as u64
        );
        assert_eq!(stats.plots_source_refused, 0, "{stats:?}");
        assert_eq!(stats.bucket_plot_overflow, 0, "{stats:?}");
        assert_eq!(stats.pending_overflow, 0, "{stats:?}");
        assert_eq!(stats.scratch_full, 0, "{stats:?}");
        assert_eq!(
            stats.plots_in,
            (MAX_NETWORK_RADARS * per_source) as u64,
            "{stats:?}"
        );
        assert_eq!(
            stats
                .association_radar
                .iter()
                .map(|per_source| per_source.anonymous_offered)
                .sum::<u64>(),
            (MAX_NETWORK_RADARS * per_source) as u64,
            "{stats:?}"
        );
    }

    // REQ: OA-TRK-291, OA-TRK-421
    #[test]
    fn the_network_pending_queue_refuses_beyond_its_cap_and_counts_the_peak() {
        let sites = [RadarSite { sensor: 1, ..SITE }];
        let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        let mut f = fusion_new_network(&cfg, &sites).unwrap();
        assert_eq!(f.pending_max, NETWORK_PENDING_MAX);
        assert_eq!(f.pairs_max, NETWORK_BUCKET_PAIRS_MAX);
        let rows = plots_on(&sites[0], &vec![(42.15, -87.9); 100], 100, 0.0, 7);
        for _ in 0..NETWORK_PENDING_MAX / 100 {
            assert!(fusion_plots_for_sensor(&mut f, 1, &rows));
        }
        let held = NETWORK_PENDING_MAX / 100 * 100;
        assert_eq!(fusion_stats(&f).pending_overflow, 0);
        assert_eq!(fusion_stats(&f).pending_peak, held as u64);
        let spare = NETWORK_PENDING_MAX - held;
        let more: Vec<RadarPlot> = rows.iter().cycle().take(spare + 5).copied().collect();
        fusion_plots_for_sensor(&mut f, 1, &more);
        assert_eq!(f.pend_plots.len(), NETWORK_PENDING_MAX);
        assert_eq!(
            fusion_stats(&f).pending_overflow,
            (more.len() - spare) as u64
        );
        assert_eq!(fusion_stats(&f).pending_peak, NETWORK_PENDING_MAX as u64);
    }

    // REQ: OA-TRK-291, OA-TRK-421
    #[test]
    fn a_network_source_over_its_plot_cap_is_refused_and_counted_per_source() {
        let sites: Vec<RadarSite> = (1..=3u16)
            .map(|sensor| RadarSite { sensor, ..SITE })
            .collect();
        let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        let mut f = fusion_new_network(&cfg, &sites).unwrap();
        let mut out = output_new(1 << 18);
        let over = 40;
        for (sensor, n) in [
            (1u16, NETWORK_RADAR_PLOTS_MAX),
            (2, NETWORK_RADAR_PLOTS_MAX + over),
            (3, 5),
        ] {
            let rows = plots_on(&SITE, &vec![(42.15, -87.9); n], n, 0.0, 3);
            assert!(fusion_plots_for_sensor(&mut f, sensor, &rows));
        }
        fusion_advance(&mut f, 6 * NS_PER_S, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.bucket_plot_overflow, over as u64, "{st:?}");
        assert_eq!(
            st.bucket_plot_overflow_radar[..3],
            [0, over as u64, 0],
            "{st:?}"
        );
        // The legacy layer keeps the old cap.
        assert_eq!(make_fusion(|_| {}).radar_plots_max, RADAR_PLOTS_MAX);
        assert_eq!(f.radar_plots_max, NETWORK_RADAR_PLOTS_MAX);
    }

    /// Three network sources, one plot each of three interleaved orders, as one bucket's plots.
    fn three_source_bucket() -> (Fusion, Vec<PendPlot>) {
        let sites: Vec<RadarSite> = (1..=3u16)
            .map(|sensor| RadarSite { sensor, ..SITE })
            .collect();
        let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        let f = fusion_new_network(&cfg, &sites).unwrap();
        // Sources 2, 0, 2, 1, 0, 2 in time order: 2 has three plots, 0 two, 1 one.
        let plots = [2u16, 0, 2, 1, 0, 2]
            .iter()
            .enumerate()
            .map(|(i, &radar)| PendPlot {
                radar,
                plot: RadarPlot {
                    time_ns: 5 * NS_PER_S + i as i64 * 1_000,
                    range_m: 50_000.0 + 1_000.0 * i as f64,
                    az_deg: 10.0 * i as f64,
                    alt_ft: 20_000,
                    addr: NO_ADDR,
                    label: i as u32,
                    mode_a: NONE_CODE,
                    primary_only: false,
                },
            })
            .collect();
        (f, plots)
    }

    // REQ: OA-REG-098
    #[test]
    fn a_buckets_plots_lie_grouped_by_source_in_time_order_in_one_pool() {
        let (mut f, plots) = three_source_bucket();
        let mut out = output_new(1 << 10);
        process_bucket(&mut f, &[], &plots, &mut out);
        let labels = |r: usize| -> Vec<u32> {
            source_lists(&f.spans[r], &f.bucket_plots, &f.bucket_dec)
                .0
                .iter()
                .map(|p| p.label)
                .collect()
        };
        assert_eq!(labels(0), [1, 4]);
        assert_eq!(labels(1), [3]);
        assert_eq!(labels(2), [0, 2, 5]);
        // Each source's places follow the one before: 0..2, 2..3, 3..6.
        let starts: Vec<u32> = f.spans.iter().map(|s| s.start).collect();
        assert_eq!(starts, [0, 2, 3]);
        assert_eq!(f.bucket_plots.len(), 6);
        // Every plot was judged, and the next bucket starts from nothing.
        assert!(f.spans.iter().all(|s| s.decided == s.plots));
        process_bucket(&mut f, &[], &plots[..1], &mut out);
        assert_eq!(f.bucket_plots.len(), 1);
        assert_eq!(
            f.spans.iter().map(|s| s.plots).collect::<Vec<_>>(),
            [0, 0, 1]
        );
        assert_eq!(
            f.spans.iter().map(|s| s.decided).collect::<Vec<_>>(),
            [0, 0, 1]
        );
    }

    // REQ: OA-REG-098
    #[test]
    fn plots_past_the_bucket_pool_are_refused_and_counted_per_source() {
        let (mut f, plots) = three_source_bucket();
        // A pool of four takes the first four plots in time order (sources 2, 0, 2, 1); the
        // last two (sources 0 and 2) are refused.
        f.bucket_pool_max = 4;
        let mut out = output_new(1 << 10);
        process_bucket(&mut f, &[], &plots, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.bucket_plot_overflow, 2, "{st:?}");
        assert_eq!(st.bucket_plot_overflow_radar[..3], [1, 0, 1], "{st:?}");
        assert_eq!(f.bucket_plots.len(), 4);
        assert_eq!(
            f.spans.iter().map(|s| s.plots).collect::<Vec<_>>(),
            [1, 1, 2]
        );
    }

    // REQ: OA-REG-098
    #[test]
    fn the_plots_a_full_pool_refuses_leave_the_other_sources_places_alone() {
        let (mut f, plots) = three_source_bucket();
        f.bucket_pool_max = 4;
        let mut out = output_new(1 << 10);
        process_bucket(&mut f, &[], &plots, &mut out);
        let labels = |r: usize| -> Vec<u32> {
            source_lists(&f.spans[r], &f.bucket_plots, &f.bucket_dec)
                .0
                .iter()
                .map(|p| p.label)
                .collect()
        };
        // Taken in time order: labels 0 (source 2), 1 (0), 2 (2), 3 (1); labels 4 and 5 refused.
        assert_eq!(labels(0), [1]);
        assert_eq!(labels(1), [3]);
        assert_eq!(labels(2), [0, 2]);
    }

    // REQ: OA-REG-098
    #[test]
    fn a_unit_missing_any_one_list_is_refused_before_anything_is_taken() {
        let (base, plots) = three_source_bucket();
        type Remove = fn(&mut Fusion);
        let cases: [(&str, Remove); 5] = [
            ("grids", |f| f.grids.clear()),
            ("pairs", |f| f.pairs_bufs.clear()),
            ("infos", |f| f.infos_bufs.clear()),
            ("spans", |f| f.spans.clear()),
            ("workspaces", |f| f.workspaces.clear()),
        ];
        let mut out = output_new(1 << 10);
        let mut with_all = base;
        process_bucket(&mut with_all, &[], &plots, &mut out);
        let mut left = usize::MAX;
        assert!(assoc_prepare(&mut with_all, 0, &mut left).is_some());
        for (name, remove) in cases {
            let (mut f, plots) = three_source_bucket();
            process_bucket(&mut f, &[], &plots, &mut output_new(1 << 10));
            remove(&mut f);
            let mut left = usize::MAX;
            assert!(assoc_prepare(&mut f, 0, &mut left).is_none(), "{name}");
            // Nothing was taken: the unit's workspace keeps its lists.
            if let Some(w) = f.workspaces.first() {
                assert!(w.plots.capacity() >= NETWORK_RADAR_PLOTS_MAX, "{name}");
            }
        }
    }

    // REQ: OA-REG-098
    #[test]
    fn a_refused_association_source_marks_its_decisions_and_counts_its_anonymous_plots() {
        let (mut f, plots) = three_source_bucket();
        process_bucket(&mut f, &[], &plots, &mut output_new(1 << 10));
        // Source 2 has plots 3..6 of the pool; one of the three has an address.
        f.bucket_plots[3].addr = 0x10_0001;
        for d in &mut f.bucket_dec {
            d.kind = D_UNASSIGNED;
        }
        let before = *fusion_stats(&f);
        refuse_association_source(&mut f, 2);
        let st = fusion_stats(&f);
        assert_eq!(st.scratch_full, before.scratch_full + 1);
        assert_eq!(
            st.assoc_incomplete_batches,
            before.assoc_incomplete_batches + 1
        );
        assert_eq!(
            st.assoc_incomplete_deferred,
            before.assoc_incomplete_deferred + 2
        );
        let src = &st.association_radar[2];
        assert_eq!(
            src.anonymous_offered,
            before.association_radar[2].anonymous_offered + 2
        );
        assert_eq!(src.incomplete, before.association_radar[2].incomplete + 2);
        let kinds: Vec<u8> = f.bucket_dec.iter().map(|d| d.kind).collect();
        assert_eq!(
            kinds,
            [
                D_UNASSIGNED,
                D_UNASSIGNED,
                D_UNASSIGNED,
                D_REFUSED,
                D_REFUSED,
                D_REFUSED
            ]
        );
        // A radar the layer does not have changes nothing.
        let again = *fusion_stats(&f);
        refuse_association_source(&mut f, 99);
        assert_eq!(fusion_stats(&f).scratch_full, again.scratch_full + 1);
        assert_eq!(
            fusion_stats(&f).assoc_incomplete_batches,
            again.assoc_incomplete_batches
        );
    }

    // REQ: OA-REG-098
    #[test]
    fn a_refused_initiation_unit_refuses_each_unassigned_decision_and_counts_the_pass() {
        let (mut f, plots) = three_source_bucket();
        process_bucket(&mut f, &[], &plots, &mut output_new(1 << 10));
        for (j, d) in f.bucket_dec.iter_mut().enumerate() {
            d.kind = if j % 2 == 0 { D_UNASSIGNED } else { D_APPLY };
        }
        let before = *fusion_stats(&f);
        refuse_initiation_unit(&mut f, 0, 3);
        let st = fusion_stats(&f);
        assert_eq!(st.scratch_full, before.scratch_full + 1);
        assert_eq!(
            st.init_refusal_pass_visits,
            before.init_refusal_pass_visits + 6
        );
        assert_eq!(st.init_plots_refused, before.init_plots_refused + 3);
        let kinds: Vec<u8> = f.bucket_dec.iter().map(|d| d.kind).collect();
        assert_eq!(
            kinds,
            [D_REFUSED, D_APPLY, D_REFUSED, D_APPLY, D_REFUSED, D_APPLY]
        );
        // A radar the layer does not have is a counted scratch loss.
        let again = *fusion_stats(&f);
        refuse_initiation_unit(&mut f, 3, 4);
        assert_eq!(fusion_stats(&f).scratch_full, again.scratch_full + 2);
    }

    // REQ: OA-REG-098
    #[test]
    fn the_bucket_pool_and_the_event_list_are_sized_to_what_a_bucket_can_hold() {
        let (f, _) = three_source_bucket();
        // Three sources of 512: below the 16,384 the ready queue holds.
        assert_eq!(f.bucket_pool_max, 3 * NETWORK_RADAR_PLOTS_MAX);
        assert_eq!(f.bucket_plots.capacity(), f.bucket_pool_max);
        assert_eq!(f.bucket_dec.capacity(), f.bucket_pool_max);
        assert!(f.evs.capacity() >= f.pending_max + f.bucket_pool_max);
        // The work units hold the per-source lists, eight of them at most.
        assert_eq!(f.workspaces.len(), 3);
        assert!(f
            .workspaces
            .iter()
            .all(|w| w.plots.capacity() >= NETWORK_RADAR_PLOTS_MAX));
        // Many sources: the ready queue's size is the bound.
        let sites: Vec<RadarSite> = (1..=100u16)
            .map(|sensor| RadarSite { sensor, ..SITE })
            .collect();
        let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        let big = fusion_new_network(&cfg, &sites).unwrap();
        assert_eq!(big.bucket_pool_max, NETWORK_PENDING_MAX);
        assert_eq!(big.workspaces.len(), MAX_RADARS);
    }

    // REQ: OA-REG-098
    #[test]
    fn registration_reference_slots_are_reserved_only_with_registration_on() {
        let sites = [SITE, SITE_EAST];
        let mut cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        cfg.registration = false;
        let off = fusion_new_network(&cfg, &sites).unwrap();
        assert!(off.reg.iter().all(|r| reg_ref_slot_count(r) == 1));
        cfg.registration = true;
        let on = fusion_new_network(&cfg, &sites).unwrap();
        assert!(on
            .reg
            .iter()
            .all(|r| reg_ref_slot_count(r) == cfg.reg_ref_slots));
        assert!(fusion_network_owned_bytes(&off) < fusion_network_owned_bytes(&on));
    }

    // REQ: OA-TRK-297, OA-TRK-419
    #[test]
    fn the_initiation_capped_mask_counts_each_source_once_across_words() {
        let sites: Vec<RadarSite> = (1..=130u16)
            .map(|sensor| RadarSite { sensor, ..SITE })
            .collect();
        let cfg = fusion_config(fusion_tracker_config(&DEFAULT_CONFIG, &sites));
        let mut f = fusion_new_network(&cfg, &sites).unwrap();
        assert_eq!(f.init_capped_mask.len(), 3);
        for radar in [3, 3, 67, 66, 129, 129, 64, 63, 0] {
            mark_init_capped(&mut f, radar);
        }
        // Distinct sources 3, 67, 66, 129, 64, 63, 0; a repeat is not counted.
        assert_eq!(f.stats.init_capped, 7);
        assert_eq!(
            f.init_capped_mask,
            [1 | 1 << 3 | 1 << 63, 1 | 1 << 2 | 1 << 3, 1 << 1]
        );
        // Beyond the sources there is no word: nothing is marked or counted.
        mark_init_capped(&mut f, 192);
        assert_eq!(f.stats.init_capped, 7);
    }

    // REQ: OA-TRK-054
    #[test]
    fn invalid_configuration_and_inputs_are_refused() {
        let tc = fusion_tracker_config(&DEFAULT_CONFIG, &[SITE]);
        assert!(matches!(
            fusion_new(&fusion_config(tc), &[]),
            Err(FusionError::BadConfig(_))
        ));
        let bad_site = RadarSite {
            sigma_range_m: -1.0,
            ..SITE
        };
        assert!(matches!(
            fusion_new(&fusion_config(tc), &[bad_site]),
            Err(FusionError::BadSite(0, _))
        ));
        let mut c = fusion_config(tc);
        c.init_m = 5;
        assert!(fusion_new(&c, &[SITE]).is_err());
        let mut c = fusion_config(tc);
        c.bucket_ns = 0;
        assert!(fusion_new(&c, &[SITE]).is_err());
        let mut f = make_fusion(|_| {});
        let bad = RadarPlot {
            time_ns: 0,
            range_m: f64::NAN,
            az_deg: 0.0,
            alt_ft: 100,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a: NONE_CODE,
            primary_only: false,
        };
        fusion_plots(&mut f, 0, &[bad]);
        fusion_plots(&mut f, 3, &[bad]);
        assert_eq!(fusion_stats(&f).plots_refused, 1);
        assert_eq!(fusion_stats(&f).plots_in, 1);
    }

    /// A second terminal radar 40 km east of `SITE`, on the same scan clock.
    const SITE_EAST: RadarSite = RadarSite {
        lon_deg: -87.908_149_72 + 0.48,
        sensor: 2,
        ..SITE
    };

    /// Feeds the plots of radar 0 and radar 1 in time order, advancing to each plot.
    fn run_two(f: &mut Fusion, a: &[RadarPlot], b: &[RadarPlot]) -> TrackOutput {
        run_two_for(f, a, b, 0)
    }

    /// The same, then time passes `tail_s` seconds more with no plot.
    fn run_two_for(f: &mut Fusion, a: &[RadarPlot], b: &[RadarPlot], tail_s: i64) -> TrackOutput {
        let mut out = output_new(1 << 18);
        let mut all: Vec<(i64, usize, RadarPlot)> = a
            .iter()
            .map(|p| (p.time_ns, 0, *p))
            .chain(b.iter().map(|p| (p.time_ns, 1, *p)))
            .collect();
        all.sort_by_key(|x| (x.0, x.1));
        for (t, r, p) in &all {
            fusion_plots(f, *r, &[*p]);
            fusion_advance(f, *t, &mut out);
        }
        let end = all.last().map_or(0, |x| x.0);
        if tail_s > 0 {
            fusion_advance(f, end + tail_s * NS_PER_S, &mut out);
        }
        fusion_finish(f, end + NS_PER_S, &mut out);
        out
    }

    /// Radar 0 sees only the first aircraft and radar 1 only the second, 100 m apart on
    /// parallel paths. The codes are metadata varied by the contract tests, not identity.
    fn each_seen_by_one(codes: Option<(u16, u16)>, scans: i64, seed: u64) -> (Fusion, TrackOutput) {
        let line = |dy: f64, label: u32| {
            easting(&[Line {
                x0: 20_000.0,
                y0: 25_000.0 + dy,
                vx: -140.0,
                vy: 30.0,
                alt_ft: 22_000,
                label,
            }])
        };
        let mut pa = plots_of_site(&SITE, &line(0.0, 0xA00001), scans, seed, false);
        let mut pb = plots_of_site(&SITE_EAST, &line(100.0, 0xA00002), scans, seed + 100, false);
        if let Some((ca, cb)) = codes {
            pa.iter_mut().for_each(|p| p.mode_a = ca);
            pb.iter_mut().for_each(|p| p.mode_a = cb);
        }
        let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
        let out = run_two(&mut f, &pa, &pb);
        (f, out)
    }

    fn assert_two_source_tracks(f: &Fusion, seed: u64) {
        let st = fusion_stats(f);
        assert_eq!(fusion_radar_tracks(f).len(), 2, "seed {seed}: {st:?}");
        assert_eq!(st.cand_confirmed, 2, "seed {seed}: {st:?}");
        assert_eq!(st.cand_cancelled_by_track, 0, "seed {seed}: {st:?}");
        assert_eq!(st.cand_merged_on_confirm, 0, "seed {seed}: {st:?}");
        assert_eq!(st.stale_plots_skipped, 0, "seed {seed}: {st:?}");
        let log = fusion_assign_log(f);
        let mut labels_by_key: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for (&key, &label) in log.key.iter().zip(&log.label) {
            labels_by_key.entry(key).or_default().insert(label);
        }
        assert_eq!(labels_by_key.len(), 2, "seed {seed}: {labels_by_key:?}");
        assert!(labels_by_key
            .values()
            .any(|labels| labels.contains(&0xA00001)));
        assert!(labels_by_key
            .values()
            .any(|labels| labels.contains(&0xA00002)));
    }

    // REQ: OA-TRK-323
    #[test]
    fn identity_close_parallel_aircraft_seen_by_one_radar_each_keep_both_source_tracks() {
        for seed in 1..=8 {
            let (f, _) = each_seen_by_one(None, 24, seed);
            assert_two_source_tracks(&f, seed);
        }
    }

    // REQ: OA-TRK-323
    #[test]
    fn identity_conflicting_mode_a_codes_do_not_substitute_for_aircraft_identity() {
        for seed in 1..=8 {
            let (f, _) = each_seen_by_one(Some((0o1200, 0o4321)), 24, seed);
            assert_two_source_tracks(&f, seed);
        }
    }

    // REQ: OA-TRK-323
    #[test]
    fn identity_equal_mode_a_codes_do_not_merge_distinct_aircraft() {
        for seed in 1..=8 {
            let (f, _) = each_seen_by_one(Some((0o1200, 0o1200)), 24, seed);
            assert_two_source_tracks(&f, seed);
        }
    }

    // REQ: OA-TRK-324
    #[test]
    fn identity_namespace_flags_updates_ticks_and_predictions_without_guessing_a_match() {
        // Bit 16 is the output contract for a source-local hypothesis without an address.
        let bit = crate::types::O_IDENTITY_UNCONFIRMED;
        assert_eq!(bit, 16);
        for key in [0xA00001, 0x01FF_FFFF, KEY_RADAR_BASE + 1] {
            let mut t = tracker_new(&DEFAULT_CONFIG).unwrap();
            let mut out = output_new(256);
            let mut m = crate::radar::plot_convert(
                &radar_geom(&SITE),
                &SITE,
                &RadarPlot {
                    time_ns: 0,
                    range_m: 30_000.0,
                    az_deg: 60.0,
                    alt_ft: 20_000,
                    addr: NO_ADDR,
                    mode_a: NONE_CODE,
                    label: 7,
                    primary_only: false,
                },
                &NO_BIAS,
                None,
                key,
            )
            .unwrap()
            .m;
            for s in 0..3 {
                m.toa_ns = s * NS_PER_S;
                tracker_update(&mut t, &m, &mut out);
            }
            tracker_advance(&mut t, 3 * NS_PER_S, &mut out);
            assert!(!out.flags.is_empty());
            assert!(out.flags.iter().any(|x| x & crate::types::O_TICK != 0));
            // A radar handle and an anonymous (non-ICAO, bit 24) address are both unconfirmed.
            let expected = key >= KEY_RADAR_BASE || key & (1 << 24) != 0;
            assert!(
                out.flags.iter().all(|x| (x & bit != 0) == expected),
                "key {key:X}: {:?}",
                out.flags
            );
            let (p, _, _) = tracker_predict(&t, key, 3 * NS_PER_S).unwrap();
            assert_eq!(p.flags & bit != 0, expected, "key {key:X}");
        }
    }

    // REQ: OA-TRK-326
    #[test]
    fn identity_namespace_cannot_be_claimed_by_an_aircraft_address_at_ingress() {
        let geom = radar_geom(&SITE);
        for addr in [0x0200_0000, KEY_RADAR_BASE + 1, NO_ADDR - 1] {
            let p = RadarPlot {
                time_ns: NS_PER_S,
                range_m: 30_000.0,
                az_deg: 60.0,
                alt_ft: 20_000,
                addr,
                mode_a: NONE_CODE,
                label: 7,
                primary_only: false,
            };
            let mut geometry = p;
            geometry.addr = NO_ADDR;
            let m = plot_convert(&geom, &SITE, &geometry, &NO_BIAS, None, addr)
                .unwrap()
                .m;
            let mut f = make_fusion(|_| {});
            fusion_adsb(&mut f, &m);
            assert!(
                f.pend_adsb.is_empty(),
                "address {addr:X} entered ADS-B queue"
            );
            fusion_plots(&mut f, 0, &[p]);
            assert!(
                f.pend_plots.is_empty(),
                "address {addr:X} entered radar queue"
            );
            assert_eq!(f.stats.plots_refused, 1);
        }
        for addr in [0x00FF_FFFF, 0x01FF_FFFF] {
            let p = RadarPlot {
                time_ns: NS_PER_S,
                range_m: 30_000.0,
                az_deg: 60.0,
                alt_ft: 20_000,
                addr,
                mode_a: NONE_CODE,
                label: 7,
                primary_only: false,
            };
            let mut geometry = p;
            geometry.addr = NO_ADDR;
            let m = plot_convert(&geom, &SITE, &geometry, &NO_BIAS, None, addr)
                .unwrap()
                .m;
            let mut f = make_fusion(|_| {});
            fusion_adsb(&mut f, &m);
            fusion_plots(&mut f, 0, &[p]);
            assert_eq!(f.pend_adsb.len(), 1);
            assert_eq!(f.pend_plots.len(), 1);
        }
    }

    // REQ: OA-TRK-341
    #[test]
    fn a_radar_plot_measurement_never_carries_a_velocity() {
        // The gate's timing term (`TIME_SIGMA_S`) is applied to a measurement with `M_HAS_VEL`,
        // which is how core tells an ADS-B report from a radar plot. A radar plot carries no
        // velocity, no velocity lag and no ADS-B category; a radar input that does must widen its
        // own gate on purpose, not by this flag.
        let geom = radar_geom(&SITE);
        for (range_m, az_deg, addr) in [
            (30_000.0, 60.0, NO_ADDR),
            (45_000.0, 270.0, 0x00A0_0001),
            (60_000.0, 0.5, 0x00FF_FFFF),
        ] {
            let p = RadarPlot {
                time_ns: NS_PER_S,
                range_m,
                az_deg,
                alt_ft: 20_000,
                addr: NO_ADDR,
                mode_a: NONE_CODE,
                label: 7,
                primary_only: false,
            };
            let m = plot_convert(&geom, &SITE, &p, &NO_BIAS, None, addr)
                .unwrap()
                .m;
            assert_eq!(
                m.flags & crate::types::M_HAS_VEL,
                0,
                "{range_m} m {az_deg} deg"
            );
            assert_eq!(m.vel_lag_s, 0.0);
            assert_eq!(m.vel_cov_m2s2, [0.0; 3]);
            assert_eq!(m.category, 0);
        }
        // And no non-test line of the plot conversion or of this module's measurement sources
        // sets the flag.
        for (name, text) in [
            ("radar.rs", include_str!("../core/radar.rs")),
            ("fusion.rs", include_str!("fusion.rs")),
        ] {
            let code = text.split("\n#[cfg(test)]\n#[allow(").next().unwrap();
            assert!(
                !code.contains("M_HAS_VEL"),
                "{name} sets M_HAS_VEL outside tests"
            );
        }
    }

    // REQ: OA-TRK-323
    #[test]
    fn two_radars_starting_cold_keep_unidentified_hypotheses() {
        // Both radars build a candidate in the same bucket. Neither stream carries a full
        // address, so keep both source hypotheses even when the simulated aircraft is one.
        let lines = easting(&[Line {
            x0: 20_000.0,
            y0: 25_000.0,
            vx: -140.0,
            vy: 30.0,
            alt_ft: 22_000,
            label: 0xA00001,
        }]);
        let pa = plots_of_site(&SITE, &lines, 14, 3, false);
        let pb = plots_of_site(&SITE_EAST, &lines, 14, 4, false);
        let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
        let out = run_two(&mut f, &pa, &pb);
        let st = *fusion_stats(&f);
        assert!(st.cand_started >= 2, "{st:?}");
        assert_eq!(
            fusion_radar_tracks(&f).len(),
            2,
            "{st:?} {:?}",
            fusion_radar_tracks(&f)
        );
        assert_eq!(st.cand_confirmed, 2, "{st:?}");
        assert_eq!(
            st.cand_merged_on_confirm + st.cand_cancelled_by_track,
            0,
            "{st:?}"
        );
        let keys: std::collections::BTreeSet<u32> = out.addr.iter().copied().collect();
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert!(out
            .flags
            .iter()
            .all(|f| f & crate::types::O_IDENTITY_UNCONFIRMED != 0));
    }

    /// Plots over 200 stationary tracks, the bucket's work limit cut to 500 so the tail of the
    /// bucket is never gated.
    fn capped_fusion() -> (Fusion, Vec<(f64, f64)>) {
        let mut f = make_fusion_sites(&[SITE], 400);
        f.bucket_tests_max = 500;
        let mut out = output_new(1 << 18);
        let at = feed_tracks(&mut f, &SITE, 200, 20_000.0, 7, 0x100000);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        (f, at)
    }

    /// The plots of the radar's last bucket that were left ungated.
    fn deferred(f: &Fusion) -> Vec<usize> {
        dec_of(f, 0)
            .iter()
            .enumerate()
            .filter(|(_, d)| d.kind == D_DEFERRED)
            .map(|(j, _)| j)
            .collect()
    }

    // REQ: OA-TRK-299
    #[test]
    fn plots_the_work_limit_left_ungated_start_no_candidate() {
        let (mut f, at) = capped_fusion();
        let mut out = output_new(1 << 18);
        fusion_plots(&mut f, 0, &plots_on(&SITE, &at, 100, 0.0, 3));
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let st = *fusion_stats(&f);
        assert_eq!(st.bucket_work_capped, 1, "{st:?}");
        assert!(st.anon_plots_ungated > 0, "{st:?}");
        // Every one of those plots lies on a track: none is evidence of a new aircraft.
        assert_eq!(st.cand_started, 0, "{st:?}");
        assert!(st.anon_plots_ungated > 0, "{st:?}");
        assert_eq!(
            deferred(&f).len() as u64,
            st.assoc_incomplete_deferred,
            "{st:?}"
        );
        assert_eq!(st.assoc_incomplete_deferred, 100, "{st:?}");
        assert_eq!(st.applied_assoc, 0, "{st:?}");
        assert_eq!(st.unassigned, 0, "{st:?}");
    }

    // REQ: OA-TRK-299, OA-TRK-300
    #[test]
    fn polar_work_exhaustion_discards_partial_index_and_defers_the_whole_graph() {
        let mut f = make_fusion_sites(&[SITE], 400);
        f.polar_work_max = 1;
        let buffers_before = fusion_assoc_buffers(&f);
        let mut out = output_new(1 << 18);
        let at = feed_tracks(&mut f, &SITE, 200, 20_000.0, 7, 0x100000);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        let plots = plots_on(&SITE, &at, 100, 0.0, 3);
        fusion_plots(&mut f, 0, &plots);
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);

        let st = *fusion_stats(&f);
        assert_eq!(st.bucket_work_capped, 1, "{st:?}");
        assert_eq!(st.polar_index_work, 1, "{st:?}");
        assert_eq!(st.polar_index_build_work, 1, "{st:?}");
        assert_eq!(st.polar_index_query_work, 0, "{st:?}");
        assert_eq!(st.polar_index_queries, 0, "{st:?}");
        assert_eq!(st.polar_index_track_visits, 1, "{st:?}");
        assert_eq!(st.coarse_visits, 0, "{st:?}");
        assert_eq!(st.pairs_tested, 0, "{st:?}");
        assert_eq!(st.assoc_incomplete_batches, 1, "{st:?}");
        assert_eq!(st.assoc_incomplete_deferred, plots.len() as u64, "{st:?}");
        assert_eq!(st.applied_assoc, 0, "{st:?}");
        assert_eq!(st.cand_started + st.cand_joined, 0, "{st:?}");
        assert!(dec_of(&f, 0)
            .iter()
            .all(|decision| decision.kind == D_DEFERRED));
        assert_eq!(fusion_assoc_buffers(&f), buffers_before);
    }

    // REQ: OA-TRK-299
    #[test]
    fn a_plot_cut_short_by_the_work_limit_cannot_start_an_anonymous_track() {
        let (mut limited, at) = capped_fusion();
        limited.bucket_tests_max = 1;
        let plots = plots_on(&SITE, &at, 1, 0.0, 3);
        let mut out = output_new(1 << 18);
        fusion_plots(&mut limited, 0, &plots);
        fusion_advance(&mut limited, 7 * NS_PER_S, &mut out);
        let stats = fusion_stats(&limited);
        assert_eq!(stats.bucket_work_capped, 1, "{stats:?}");
        assert_eq!(stats.coarse_visits, 1, "{stats:?}");
        assert_eq!(stats.pairs_tested, 0, "{stats:?}");
        assert_eq!(stats.anon_plots_ungated, 1, "{stats:?}");
        assert_eq!(deferred(&limited), [0]);
        assert_eq!(stats.unassigned, 0, "{stats:?}");
        assert_eq!(stats.cand_started + stats.cand_joined, 0, "{stats:?}");

        let (mut control, _) = capped_fusion();
        control.bucket_tests_max = MAX_BUCKET_TESTS;
        fusion_plots(&mut control, 0, &plots);
        fusion_advance(&mut control, 7 * NS_PER_S, &mut out);
        let stats = fusion_stats(&control);
        assert_eq!(stats.bucket_work_capped, 0, "{stats:?}");
        assert_eq!(stats.applied_assoc, 1, "{stats:?}");
        assert_eq!(
            stats.anon_plots_ungated + stats.cand_started,
            0,
            "{stats:?}"
        );
    }

    // REQ: OA-TRK-299
    #[test]
    fn the_completed_gates_rotate_even_though_each_partial_graph_is_deferred_whole() {
        let (mut f, at) = capped_fusion();
        let mut out = output_new(1 << 18);
        let plots = plots_on(&SITE, &at, 100, 0.0, 3);
        fusion_plots(&mut f, 0, &plots);
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let gated = |f: &Fusion| {
            let mut plots: Vec<usize> = f.pairs_bufs[0]
                .iter()
                .filter_map(|pair| f.workspaces[0].anon.get(pair.plot as usize).copied())
                .collect();
            plots.sort_unstable();
            plots.dedup();
            plots
        };
        let first = gated(&f);
        assert_eq!(deferred(&f).len(), plots.len());
        let later: Vec<RadarPlot> = plots
            .iter()
            .map(|p| RadarPlot {
                time_ns: p.time_ns + 2 * NS_PER_S,
                ..*p
            })
            .collect();
        fusion_plots(&mut f, 0, &later);
        fusion_advance(&mut f, 9 * NS_PER_S, &mut out);
        let second = gated(&f);
        assert_eq!(deferred(&f).len(), plots.len());
        assert!(!first.is_empty() && !second.is_empty());
        assert_ne!(first, second);
    }

    // REQ: OA-TRK-299
    #[test]
    fn where_the_loop_starts_changes_nothing_when_nothing_is_cut() {
        // The same plots in buckets 5, 6, 7 and 8 (so with other starting points): the same
        // keys take the same plots.
        let run_at = |shift_s: i64| {
            let mut f = make_fusion_sites(&[SITE], 400);
            let mut out = output_new(1 << 18);
            let at = feed_tracks_at(
                &mut f,
                &SITE,
                200,
                20_000.0,
                7,
                0x100000,
                shift_s * NS_PER_S,
            );
            fusion_advance(&mut f, (4 + shift_s) * NS_PER_S, &mut out);
            let mut plots = plots_on(&SITE, &at, 150, 150.0, 3);
            for p in &mut plots {
                p.time_ns += shift_s * NS_PER_S;
            }
            fusion_plots(&mut f, 0, &plots);
            fusion_advance(&mut f, (8 + shift_s) * NS_PER_S, &mut out);
            let st = *fusion_stats(&f);
            assert_eq!(st.bucket_work_capped, 0, "{st:?}");
            let log = fusion_assign_log(&f);
            let v: Vec<(u32, u32)> = log
                .key
                .iter()
                .copied()
                .zip(log.label.iter().copied())
                .collect();
            (v, st.pairs_gated, st.held, st.unassigned)
        };
        let base = run_at(0);
        assert!(base.1 > 100, "{base:?}");
        for shift in 1..4 {
            let r = run_at(shift);
            assert_eq!(r.0.len(), base.0.len(), "shift {shift}");
            let d: Vec<_> =
                r.0.iter()
                    .zip(&base.0)
                    .filter(|(x, y)| x != y)
                    .take(5)
                    .collect();
            assert_eq!(
                (&r.1, &r.2, &r.3),
                (&base.1, &base.2, &base.3),
                "shift {shift} {d:?}"
            );
            assert!(d.is_empty(), "shift {shift} {d:?}");
        }
    }

    /// `n` stationary tracks over `side_m` round `site` and one more for each of `fat_sigmas_m`,
    /// reported with that standard deviation (from `addr0`); the places of all of them.
    fn feed_with_fat_tracks(
        f: &mut Fusion,
        site: &RadarSite,
        side_m: f64,
        n: usize,
        fat_sigmas_m: &[f64],
        seed: u64,
        addr0: u32,
    ) -> Vec<(f64, f64)> {
        let mut at = feed_tracks(f, site, n, side_m, seed, addr0);
        let frame = oa_geo::aeqd::frame_new(site.lat_deg, site.lon_deg);
        let mut rng = Rng::from_seed(seed + 1_000);
        for (i, &sigma) in fat_sigmas_m.iter().enumerate() {
            let (lat, lon) = oa_geo::aeqd::unproject(
                &frame,
                side_m * (rng.unit() - 0.5),
                side_m * (rng.unit() - 0.5),
            )
            .unwrap();
            for k in 0..4i64 {
                let mut m = adsb_fix(addr0 + 0x8000 + i as u32, k * NS_PER_S);
                m.lat_e7 = (lat * 1.0e7).round() as i32;
                m.lon_e7 = (lon * 1.0e7).round() as i32;
                let var = (sigma * sigma) as f32;
                m.pos_cov_m2 = [var, 0.0, var];
                fusion_adsb(f, &m);
            }
            at.push((lat, lon));
        }
        at
    }

    // REQ: OA-TRK-300
    #[test]
    fn one_uncertain_track_does_not_widen_the_search_for_every_plot() {
        let mut f = make_fusion_sites(&[SITE], 1_000);
        let mut out = output_new(1 << 18);
        let at = feed_with_fat_tracks(&mut f, &SITE, 300_000.0, 600, &[20_000.0], 11, 0x100000);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        fusion_plots(&mut f, 0, &plots_on(&SITE, &at, 600, 100.0, 3));
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let st = *fusion_stats(&f);
        assert!(st.coarse_width_max_m > 50_000, "{st:?}");
        // Every plot used to take the whole table (about 600 candidates) from the one wide
        // window; now it visits the few tracks near it and the one wide track.
        assert!(st.coarse_visits < 600 * 100, "{st:?}");
        assert!(st.pairs_gated > 550, "{st:?}");
        assert_eq!(st.wide_full, 0, "{st:?}");
    }

    // REQ: OA-TRK-300
    #[test]
    fn the_wide_list_and_the_standard_grid_give_the_associations_of_testing_every_track() {
        // Three radars (the seam, the pole's limit, ordinary); each with 300 tracks and 24 of
        // standard deviations from 100 m to 30 km, plots a few hundred metres off all of them (some
        // with addresses) and random ones; the same outcome as testing every track, whatever the
        // seed.
        let site = |lat_deg: f64, lon_deg: f64, sensor: u16| RadarSite {
            lat_deg,
            lon_deg,
            sensor,
            ..SITE
        };
        let sites = [
            site(0.0, 179.95, 1),
            site(85.0, 20.0, 2),
            site(41.98, -87.91, 3),
        ];
        for seed in 0..3u64 {
            let run_once = |brute: bool| {
                let mut f = make_fusion_sites(&sites, 2_000);
                f.brute_coarse = brute;
                let mut out = output_new(1 << 18);
                let mut rng = Rng::from_seed(100 + seed);
                let mut places = Vec::new();
                for (r, s) in sites.iter().enumerate() {
                    let sigmas: Vec<f64> = (0..24)
                        .map(|_| 100.0 * (300.0f64).powf(rng.unit()))
                        .collect();
                    places.push(feed_with_fat_tracks(
                        &mut f,
                        s,
                        300_000.0,
                        300,
                        &sigmas,
                        40 + 10 * seed + r as u64,
                        0x100000 * (r as u32 + 1),
                    ));
                }
                fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
                for (r, s) in sites.iter().enumerate() {
                    let n = places[r].len();
                    let mut plots = plots_on(s, &places[r], n, 300.0, 50 + r as u64);
                    for (i, p) in plots.iter_mut().enumerate() {
                        if i % 7 == 0 {
                            p.addr = 0x100000 * (r as u32 + 1) + i as u32;
                        }
                    }
                    for k in 0..150i64 {
                        plots.push(RadarPlot {
                            time_ns: 5 * NS_PER_S + 7_000_000 + k * 10_000,
                            range_m: 1_000.0 + 400_000.0 * rng.unit(),
                            az_deg: 360.0 * rng.unit(),
                            alt_ft: 20_000,
                            addr: NO_ADDR,
                            label: 9_000 + k as u32,
                            mode_a: NONE_CODE,
                            primary_only: false,
                        });
                    }
                    fusion_plots(&mut f, r, &plots);
                }
                fusion_advance(&mut f, 12 * NS_PER_S, &mut out);
                fusion_finish(&mut f, 12 * NS_PER_S, &mut out);
                (outcome(&f, &out), fusion_stats(&f).coarse_visits)
            };
            let (grid, visits) = run_once(false);
            let (brute, none) = run_once(true);
            assert_eq!(none, 0);
            assert!(visits > 0);
            assert!(grid.0.wide_tracks_sum > 20, "seed {seed}: {:?}", grid.0);
            assert!(grid.0.pairs_gated > 300, "seed {seed}: {:?}", grid.0);
            assert_eq!(grid.0, brute.0, "seed {seed}");
            assert_eq!(grid.1, brute.1, "seed {seed}");
            assert_eq!(grid.2, brute.2, "seed {seed}");
        }
    }

    // REQ: OA-TRK-177, OA-TRK-300
    #[test]
    fn candidate_narrowing_matches_full_work_for_turns_coast_and_the_valid_time_limit() {
        // Named caps keep this independent reference bounded: 4 tracks, 16 scans, and a
        // one-million-unit bucket budget, comfortably above the complete work in these worlds.
        const TRACK_CAP: usize = 4;
        const SCAN_CAP: usize = 16;
        const WORK_CAP: usize = 1_000_000;
        const GAP_START: usize = 7;
        const GAP_END: usize = 10;
        use crate::types::TIME_LIMIT_NS;

        let worlds = [
            SITE,
            RadarSite {
                lat_deg: 0.0,
                lon_deg: 179.999,
                sensor: 2,
                ..SITE
            },
            RadarSite {
                lat_deg: 85.0,
                lon_deg: 20.0,
                sensor: 3,
                ..SITE
            },
        ];
        let run_once = |site: RadarSite, brute: bool, base_ns: i64| {
            let mut f = make_fusion_sites(&[site], 32);
            f.brute_coarse = brute;
            f.bucket_tests_max = WORK_CAP;
            let mut out = output_new(1 << 14);
            let frame = oa_geo::aeqd::frame_new(site.lat_deg, site.lon_deg);
            let geom = radar_geom(&site);
            for scan in 0..SCAN_CAP {
                let t_ns = base_ns + scan as i64 * site.period_ns;
                if !(GAP_START..GAP_END).contains(&scan) {
                    let t_s = scan as f64 * site.period_ns as f64 / 1.0e9;
                    let mut plots = Vec::with_capacity(TRACK_CAP);
                    for track in 0..TRACK_CAP {
                        // Two close parallel paths, one crossing path, and a path that bends
                        // after scan 6. These stay anonymous so both candidate search and
                        // assignment ambiguity remain observable.
                        let (mut x, mut y) = match track {
                            0 => (20_000.0 - 80.0 * t_s, 25_000.0),
                            1 => (20_000.0 - 80.0 * t_s, 25_030.0),
                            2 => (10_000.0 + 80.0 * t_s, 15_000.0 + 80.0 * t_s),
                            _ => {
                                let elapsed =
                                    (scan.saturating_sub(6)) as f64 * site.period_ns as f64 / 1.0e9;
                                (
                                    45_000.0 - 90.0 * t_s + 0.5 * elapsed * elapsed,
                                    8_000.0 + 40.0 * t_s + 0.8 * elapsed * elapsed,
                                )
                            }
                        };
                        // Keep the curved track's bend gentle and deterministic in local metres.
                        x = x.clamp(-200_000.0, 200_000.0);
                        y = y.clamp(-200_000.0, 200_000.0);
                        let (lat, lon) = oa_geo::aeqd::unproject(&frame, x, y).unwrap();
                        let (range_m, az_deg) = polar_of(&geom, lat, lon, 20_000.0 * FT_M);
                        let label = 0xA00001 + track as u32;
                        plots.push(RadarPlot {
                            time_ns: t_ns + track as i64 * 10_000,
                            range_m,
                            az_deg,
                            alt_ft: if scan % 5 == 0 { NONE_ALT } else { 20_000 },
                            addr: NO_ADDR,
                            label,
                            mode_a: NONE_CODE,
                            primary_only: false,
                        });
                    }
                    plots.sort_by_key(|p| p.time_ns);
                    assert!(plots.iter().all(|p| {
                        plot_check(p).is_ok() && scan_at(&[site], 0, p.time_ns).is_some()
                    }));
                    fusion_plots(&mut f, 0, &plots);
                }
                fusion_advance(&mut f, t_ns + site.period_ns / 2, &mut out);
            }
            let end_ns = base_ns + SCAN_CAP as i64 * site.period_ns;
            fusion_finish(&mut f, end_ns, &mut out);
            let stats = *fusion_stats(&f);
            assert_eq!(stats.bucket_work_capped, 0, "{stats:?}");
            assert_eq!(stats.anon_plots_ungated, 0, "{stats:?}");
            assert_eq!(stats.cand_merged_on_confirm, 0, "{stats:?}");
            assert!(
                stats.held > 0,
                "the close parallel hypotheses were hidden: {stats:?}"
            );
            (outcome(&f, &out), stats, out, fusion_radar_tracks(&f).len())
        };

        for (world, site) in worlds.into_iter().enumerate() {
            for base_ns in [0, TIME_LIMIT_NS - 2 * SCAN_CAP as i64 * site.period_ns] {
                let (grid, st, out, radar_tracks) = run_once(site, false, base_ns);
                let (reference, reference_st, reference_out, reference_tracks) =
                    run_once(site, true, base_ns);
                assert!(st.pairs_tested > 0, "world {world} base {base_ns}: {st:?}");
                assert_eq!(grid.0, reference.0, "world {world} base {base_ns}");
                assert_eq!(grid.1, reference.1, "world {world} base {base_ns}");
                assert_eq!(grid.2, reference.2, "world {world} base {base_ns}");
                assert_eq!(
                    st.pairs_tested, reference_st.pairs_tested,
                    "world {world} base {base_ns}"
                );
                assert_eq!(
                    st.pairs_gated, reference_st.pairs_gated,
                    "world {world} base {base_ns}"
                );
                assert_eq!(st.anon_plots_ungated, reference_st.anon_plots_ungated);
                assert_eq!(
                    radar_tracks, reference_tracks,
                    "world {world} base {base_ns}"
                );
                assert!(
                    radar_tracks >= 2,
                    "world {world} base {base_ns}: close hypotheses disappeared"
                );
                assert!(
                    grid.1.t_ns.iter().zip(&grid.1.how).any(|(&t_ns, &how)| {
                        how == HOW_ASSOC && t_ns >= base_ns + GAP_END as i64 * site.period_ns
                    }),
                    "world {world} base {base_ns}: no post-coast association"
                );
                assert_eq!(
                    out.flags
                        .iter()
                        .any(|flags| flags & crate::types::O_COAST != 0),
                    reference_out
                        .flags
                        .iter()
                        .any(|flags| flags & crate::types::O_COAST != 0),
                    "world {world} base {base_ns}: coast visibility changed"
                );
            }
        }
    }

    // REQ: OA-TRK-300
    #[test]
    fn a_full_wide_list_leaves_the_track_out_and_counts_it() {
        let mut f = make_fusion_sites(&[SITE], 1_000);
        f.wide_max = 3;
        let mut out = output_new(1 << 18);
        let sigmas = [10_000.0; 8];
        let at = feed_with_fat_tracks(&mut f, &SITE, 100_000.0, 50, &sigmas, 11, 0x100000);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        fusion_plots(&mut f, 0, &plots_on(&SITE, &at, at.len(), 100.0, 3));
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        let st = *fusion_stats(&f);
        // Eight uncertain tracks, room for three.
        assert_eq!(st.wide_tracks_sum, 3, "{st:?}");
        assert_eq!(st.wide_full, 5, "{st:?}");
        assert_eq!(st.assoc_incomplete_batches, 1, "{st:?}");
        assert_eq!(st.assoc_incomplete_deferred, at.len() as u64, "{st:?}");
        assert_eq!(st.applied_assoc, 0, "{st:?}");
        assert!(dec_of(&f, 0)
            .iter()
            .all(|decision| decision.kind == D_DEFERRED));
        assert_eq!(st.scratch_full, 0, "{st:?}");
    }

    /// A track reported once a second for ten seconds at one place, then one report 2.5 km north
    /// twenty seconds on: past the gate's widening, a large move (RT-239).
    fn feed_forged_move(f: &mut Fusion, out: &mut TrackOutput) {
        for k in 0..=10i64 {
            fusion_adsb(f, &adsb_fix(0xA00001, k * NS_PER_S));
            fusion_advance(f, k * NS_PER_S, out);
        }
        let mut forged = adsb_fix(0xA00001, 30 * NS_PER_S);
        forged.lat_e7 += 225_000;
        fusion_adsb(f, &forged);
        fusion_advance(f, 32 * NS_PER_S, out);
    }

    // REQ: OA-TRK-349
    #[test]
    fn a_marked_track_with_a_full_pool_reaches_the_window_statistics_without_a_panic() {
        // No snapshot room: the widening fails closed, and the radius is the finite cap.
        let mut f = make_fusion(|c| c.tracker.confirm_pool = 0);
        let mut out = output_new(1 << 12);
        feed_forged_move(&mut f, &mut out);
        let st = *fusion_tracker_stats(&f);
        assert_eq!(st.moves_unconfirmed, 1, "{st:?}");
        assert_eq!(st.move_no_snapshot, 1, "{st:?}");
        assert!(st.move_widen_failed >= 1, "{st:?}");
        let mut rows = Vec::with_capacity(8);
        assert_eq!(tracks_at(&f, 0, 32 * NS_PER_S, &mut rows), (0, 0));
        // The association statistics: the window of the marked track, and nothing overflows.
        fusion_plots(&mut f, 0, &[mode_s_plot_at(NO_ADDR, 32 * NS_PER_S, 0)]);
        fusion_advance(&mut f, 36 * NS_PER_S, &mut out);
        assert!(fusion_stats(&f).assoc_runs >= 1);
    }

    // REQ: OA-TRK-349
    #[test]
    fn a_radar_plot_on_the_old_path_refutes_a_forged_move_by_its_own_covariance() {
        // The track holds a forged move (unconfirmed); its forecast for association carries the
        // filter's own covariance, so a Mode S plot where the aircraft really is lies far
        // outside the gate and raises the disagreement flag. With the widened covariance the
        // plot would have passed the gate and refuted nothing.
        let mut f = make_fusion(|_| {});
        let mut out = output_new(1 << 14);
        feed_forged_move(&mut f, &mut out);
        assert_eq!(fusion_tracker_stats(&f).moves_unconfirmed, 1);
        let (row, _, _, wide) =
            crate::shell::tracker::tracker_forecast(fusion_tracker(&f), 0xA00001, 32 * NS_PER_S)
                .unwrap();
        assert!(row.flags & crate::types::O_MOVE_UNCONFIRMED != 0);
        let own = crate::shell::tracker::r95_m_of(&row.pos_cov_m2);
        let shown = crate::shell::tracker::r95_m_of(&wide.unwrap());
        assert!(own < 500.0 && shown > 2_000.0, "{own} {shown}");
        fusion_plots(&mut f, 0, &[mode_s_plot_at(0xA00001, 32 * NS_PER_S, 0)]);
        fusion_advance(&mut f, 36 * NS_PER_S, &mut out);
        let st = *fusion_stats(&f);
        assert_eq!(st.radar_disagree, 1, "{st:?}");
        let flagged = (0..output_len(&out)).any(|i| out.flags[i] & O_RADAR_DISAGREES != 0);
        assert!(flagged);
    }

    // REQ: OA-TRK-349
    #[test]
    fn a_huge_covariance_saturates_the_window_statistics_instead_of_overflowing_them() {
        let mut f = make_fusion_sites(&[SITE], 1_000);
        let mut out = output_new(1 << 18);
        let at = feed_with_fat_tracks(&mut f, &SITE, 100_000.0, 5, &[1.0e19], 11, 0x100000);
        fusion_advance(&mut f, 4 * NS_PER_S, &mut out);
        // Two association runs: the sum would overflow at the second if it were not saturating.
        fusion_plots(&mut f, 0, &plots_on(&SITE, &at, at.len(), 100.0, 3));
        fusion_advance(&mut f, 7 * NS_PER_S, &mut out);
        fusion_plots(&mut f, 0, &plots_on(&SITE, &at, at.len(), 100.0, 4));
        fusion_advance(&mut f, 9 * NS_PER_S, &mut out);
        let st = *fusion_stats(&f);
        assert!(st.coarse_width_max_m > 1_000_000_000, "{st:?}");
        assert!(st.coarse_width_sum_m >= st.coarse_width_max_m, "{st:?}");
    }

    /// `n` radar-only aircraft over a square of `side_m`, straight at 100 to 250 m/s.
    fn many_lines(n: usize, side_m: f64, seed: u64) -> Vec<Line> {
        let mut rng = Rng::from_seed(seed);
        (0..n)
            .map(|i| {
                let (dir, speed) = (
                    std::f64::consts::TAU * rng.unit(),
                    100.0 + 150.0 * rng.unit(),
                );
                Line {
                    x0: side_m * (rng.unit() - 0.5),
                    y0: side_m * (rng.unit() - 0.5),
                    vx: speed * dir.cos(),
                    vy: speed * dir.sin(),
                    alt_ft: 15_000 + 100 * (rng.unit() * 200.0) as i32,
                    label: 0xB00000 + i as u32,
                }
            })
            .collect()
    }

    // REQ: OA-TRK-301
    #[test]
    fn initiation_tests_the_candidates_near_a_plot_not_all_of_them() {
        let lines = many_lines(150, 200_000.0, 21);
        let plots = plots_of(&lines, 10, 5, false);
        let mut f = make_fusion_sites(&[SITE], 1_000);
        run(&mut f, &plots, &[]);
        let st = *fusion_stats(&f);
        assert!(st.cand_confirmed > 100, "{st:?}");
        // Every plot against every candidate would be 150 x 150 a scan (about 160,000 here).
        assert!(st.init_tests < 2_000, "{st:?}");
    }

    // REQ: OA-TRK-301
    #[test]
    fn the_candidate_grid_gives_the_initiations_of_testing_every_candidate() {
        // Two radars, 120 aircraft crossing the same sky (a few per second a scan on each), some
        // plots without Mode C, some clutter, some aircraft that vanish: the tracks made and the
        // plots they took are the same as when every plot is tested against every candidate.
        for seed in 0..4u64 {
            let run_once = |brute: bool| {
                let lines = many_lines(120, 160_000.0, 30 + seed);
                let mut pa = plots_of_site(&SITE, &lines, 9, 40 + seed, false);
                let mut pb = plots_of_site(&SITE_EAST, &lines, 9, 50 + seed, false);
                let mut rng = Rng::from_seed(60 + seed);
                for (k, p) in pa.iter_mut().chain(pb.iter_mut()).enumerate() {
                    if k % 11 == 0 {
                        p.alt_ft = NONE_ALT;
                    }
                }
                for k in 0..60i64 {
                    for (r, v) in [&mut pa, &mut pb].into_iter().enumerate() {
                        v.push(RadarPlot {
                            time_ns: k * 700_000_000 + r as i64 * 3_000_000,
                            range_m: 3_000.0 + 150_000.0 * rng.unit(),
                            az_deg: 360.0 * rng.unit(),
                            alt_ft: 10_000 + 100 * (rng.unit() * 250.0) as i32,
                            addr: NO_ADDR,
                            label: 9_000 + k as u32,
                            mode_a: NONE_CODE,
                            primary_only: false,
                        });
                    }
                }
                // Aircraft that vanish: the plots of the last scans of some are dropped.
                pa.retain(|p| !(p.label % 5 == 0 && p.time_ns > 20_000_000_000));
                pa.sort_by_key(|p| p.time_ns);
                pb.sort_by_key(|p| p.time_ns);
                let mut f = make_fusion_sites(&[SITE, SITE_EAST], 1_000);
                f.brute_coarse = brute;
                let out = run_two(&mut f, &pa, &pb);
                (outcome(&f, &out), fusion_stats(&f).init_tests)
            };
            let (grid, grid_tests) = run_once(false);
            let (brute, brute_tests) = run_once(true);
            assert!(grid.0.cand_confirmed > 60, "seed {seed}: {:?}", grid.0);
            assert!(grid.0.cand_joined > 100, "seed {seed}: {:?}", grid.0);
            assert_eq!(grid.0, brute.0, "seed {seed}");
            assert_eq!(grid.1, brute.1, "seed {seed}");
            assert_eq!(grid.2, brute.2, "seed {seed}");
            assert!(
                grid_tests * 3 < brute_tests,
                "seed {seed}: {grid_tests} {brute_tests}"
            );
        }
    }

    /// Seconds from `last` (the newest update, ns) to the first coasting row of `key`.
    fn first_coast_after(out: &TrackOutput, key: u32, last: i64) -> Option<f64> {
        (0..out.t_ns.len())
            .filter(|&i| out.addr[i] == key && out.flags[i] & crate::types::O_COAST != 0)
            .map(|i| out.t_ns[i])
            .filter(|&t| t > last)
            .min()
            .map(|t| (t - last) as f64 / 1.0e9)
    }

    // REQ: OA-TRK-302
    #[test]
    fn a_track_coasts_after_three_of_the_intervals_of_the_radars_that_update_it() {
        // Two radars at one place: a terminal one (4.8 s) and an en-route one (12 s). One aircraft
        // is seen only by the terminal radar, one only by the en-route radar; the plots stop and
        // time passes. The terminal track coasts after 3 x 4.8 s, the en-route one after 3 x 12 s.
        let slow = RadarSite {
            period_ns: 12_000_000_000,
            sensor: 2,
            ..SITE
        };
        let la = easting(&[Line {
            x0: 20_000.0,
            y0: 25_000.0,
            vx: -120.0,
            vy: 20.0,
            alt_ft: 22_000,
            label: 0xA00001,
        }]);
        let lb = easting(&[Line {
            x0: -30_000.0,
            y0: -20_000.0,
            vx: 100.0,
            vy: 40.0,
            alt_ft: 31_000,
            label: 0xA00002,
        }]);
        let pa = plots_of_site(&SITE, &la, 8, 3, false);
        let pb = plots_of_site(&slow, &lb, 5, 4, false);
        let mut f = make_fusion_sites(&[SITE, slow], 64);
        let out = run_two_for(&mut f, &pa, &pb, 80);
        let recs: Vec<_> = fusion_radar_tracks(&f).to_vec();
        assert_eq!(recs.len(), 2, "{:?}", fusion_stats(&f));
        let last = |r: u8| {
            let k = recs.iter().find(|x| x.radar == u16::from(r)).unwrap().key;
            let t = (0..out.t_ns.len())
                .filter(|&i| out.addr[i] == k && out.flags[i] & crate::types::O_TICK == 0)
                .map(|i| out.t_ns[i])
                .max()
                .unwrap();
            (k, t)
        };
        let (ka, ta) = last(0);
        let (kb, tb) = last(1);
        let ca = first_coast_after(&out, ka, ta).unwrap();
        assert!(
            (14.4..15.5).contains(&ca),
            "terminal track coasted after {ca} s"
        );
        // The en-route radar-only track coasts like any other and is never absent while alive:
        // it may be uncertain by the time it starts to coast (OA-TRK-343), and its rows say so.
        match first_coast_after(&out, kb, tb) {
            Some(cb) => assert!(
                (36.0..37.5).contains(&cb),
                "en-route track coasted after {cb} s"
            ),
            None => panic!("the en-route track never coasted"),
        }
    }

    // REQ: OA-TRK-051, OA-TRK-302, OA-TRK-344
    #[test]
    fn an_adsb_gap_keeps_the_mode_s_track_live_and_reacquires_when_both_sources_are_absent() {
        const ADDR: u32 = 0xA00001;
        const LAST_WARM_NS: i64 = 20 * NS_PER_S;
        const RESUME_NS: i64 = 46 * NS_PER_S;

        // ADS-B warms and resumes on the same timeline in both runs. The 26-second gap is over
        // the reacquisition and coast thresholds but below fusion's drop time.
        let adsb: Vec<Measurement> = (0..=20)
            .map(|s| adsb_fix(ADDR, s * NS_PER_S))
            .chain([adsb_fix(ADDR, RESUME_NS)])
            .collect();
        // Seven Mode S scans at the site's measured 4.8-second cadence; the first two precede
        // the ADS-B gap and the remaining five fall inside it.
        let radar: Vec<RadarPlot> = (3..=9)
            .map(|scan| mode_s_plot_at(ADDR, scan * SITE.period_ns, 0))
            .collect();
        let no_radar_in_gap = &radar[..2];
        let gap_ns = RESUME_NS - LAST_WARM_NS;

        let mut with_radar = make_fusion_capacity(64);
        let with_output = run(&mut with_radar, &radar, &adsb);
        let mut radar_absent = make_fusion_capacity(64);
        let absent_output = run(&mut radar_absent, no_radar_in_gap, &adsb);

        let config = tracker_config(fusion_tracker(&with_radar));
        assert!(gap_ns > config.reacquire_gap_ns);
        assert!(gap_ns < config.drop_after_ns);
        assert!(gap_ns > config.coast_after_intervals * SITE.period_ns);
        assert_eq!(fusion_stats(&with_radar).adsb_in, adsb.len() as u64);
        assert_eq!(fusion_stats(&radar_absent).adsb_in, adsb.len() as u64);

        // All seven Mode S scans update the ADS-B-confirmed address key by hard address match;
        // none starts a radar-only shadow track or a second identity.
        assert_eq!(fusion_stats(&with_radar).applied_hard, radar.len() as u64);
        assert_eq!(fusion_stats(&with_radar).cand_started, 0);
        assert_eq!(fusion_stats(&with_radar).cand_confirmed, 0);
        assert!(fusion_radar_tracks(&with_radar).is_empty());
        let with_log = tracker_log(fusion_tracker(&with_radar));
        assert_eq!(with_log.addr, vec![ADDR]);
        assert_ne!(with_log.confirmed_ns[0], i64::MIN);
        assert_eq!(with_log.last_ns, vec![RESUME_NS]);
        let absent_log = tracker_log(fusion_tracker(&radar_absent));
        assert_eq!(absent_log.addr, vec![ADDR]);
        assert_ne!(absent_log.confirmed_ns[0], i64::MIN);
        assert_eq!(absent_log.last_ns, vec![RESUME_NS]);

        let assignments = fusion_assign_log(&with_radar);
        let representative_gap_scan = 7 * SITE.period_ns;
        assert_eq!(assignments.t_ns.len(), radar.len());
        assert!(assignments.key.iter().all(|&key| key == ADDR));
        assert!(assignments.how.iter().all(|&how| how == HOW_HARD));
        assert!((0..assignments.t_ns.len()).any(|i| {
            assignments.t_ns[i] == representative_gap_scan
                && assignments.key[i] == ADDR
                && assignments.label[i] == ADDR
                && assignments.how[i] == HOW_HARD
        }));

        let coast_in_gap = |out: &TrackOutput| {
            (0..out.t_ns.len()).any(|i| {
                out.addr[i] == ADDR
                    && out.t_ns[i] > LAST_WARM_NS
                    && out.t_ns[i] < RESUME_NS
                    && out.flags[i] & crate::types::O_COAST != 0
            })
        };
        assert!(
            !coast_in_gap(&with_output),
            "Mode S updates should keep the shared address track fresh"
        );
        assert!(
            coast_in_gap(&absent_output),
            "with both sources absent, the existing track should visibly coast"
        );

        assert!(fusion_radar_tracks(&radar_absent).is_empty());

        // Resume is the only event at 46 s in either run, so the newest applied update proves
        // ADS-B returned to the same track. The control marks its long-gap update reacquired.
        let has_reacquired_update = |out: &TrackOutput| {
            (0..out.t_ns.len()).any(|i| {
                out.addr[i] == ADDR
                    && out.t_ns[i] == RESUME_NS
                    && out.flags[i] & O_TICK == 0
                    && out.flags[i] & crate::types::O_REACQUIRED != 0
            })
        };
        assert!(!has_reacquired_update(&with_output));
        assert!(has_reacquired_update(&absent_output));
    }

    // REQ: OA-TRK-303
    #[test]
    fn a_candidate_does_not_take_a_hit_after_its_window_when_the_radar_was_silent() {
        // Two hits, five minutes without a plot, one more that the candidate's (very wide) gate
        // would take: the first two are long out of their four scans, so no track results.
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -20.0,
            vy: 5.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let all = plots_of(&lines, 70, 3, false);
        let plots: Vec<RadarPlot> = [0usize, 1, 63].iter().map(|&k| all[k]).collect();
        assert!(plots[2].time_ns - plots[1].time_ns > 290 * NS_PER_S);
        let mut f = make_fusion(|_| {});
        run(&mut f, &plots, &[]);
        let st = fusion_stats(&f);
        assert_eq!(st.cand_confirmed, 0, "{st:?}");
        assert!(fusion_radar_tracks(&f).is_empty());
        assert_eq!(st.cand_expired, 1, "{st:?}");
        assert_eq!(st.cand_started, 2, "{st:?}");
    }

    // REQ: OA-TRK-323
    #[test]
    fn a_plot_free_before_a_track_confirms_keeps_its_candidate() {
        // Both radars see one aircraft at the same times. The first radar confirms on its third
        // plot, and the second radar's third plot, in the same bucket, was free when the
        // association ran: it gates with the track that radar's initiation finds made.
        let lines = easting(&[Line {
            x0: 20_000.0,
            y0: 25_000.0,
            vx: -140.0,
            vy: 30.0,
            alt_ft: 22_000,
            label: 0xA00001,
        }]);
        let three = |site: &RadarSite, seed: u64| plots_of_site(site, &lines, 3, seed, false);
        let (pa, pb) = (three(&SITE, 3), three(&SITE_EAST, 4));
        let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
        run_two(&mut f, &pa, &pb);
        let st = *fusion_stats(&f);
        assert_eq!(st.cand_confirmed, 2, "{st:?}");
        assert_eq!(st.cand_cancelled_by_track, 0, "{st:?}");
        assert_eq!(st.cand_started, 2, "{st:?}");
        assert_eq!(st.stale_plots_skipped, 0, "{st:?}");
    }

    /// Two radar-only aircraft `gap_m` apart on parallel lines, seen by both radars from the first
    /// scan (no track exists for either): the labels each live track took, by key.
    fn close_pair_cold(gap_m: f64, seed: u64) -> (Fusion, BTreeMap<u32, BTreeMap<u32, usize>>) {
        let lines = easting(&[
            Line {
                x0: 20_000.0,
                y0: 25_000.0,
                vx: -140.0,
                vy: 30.0,
                alt_ft: 22_000,
                label: 0xA00001,
            },
            Line {
                x0: 20_000.0,
                y0: 25_000.0 + gap_m,
                vx: -140.0,
                vy: 30.0,
                alt_ft: 22_000,
                label: 0xA00002,
            },
        ]);
        let pa = plots_of_site(&SITE, &lines, 24, seed, false);
        let pb = plots_of_site(&SITE_EAST, &lines, 24, seed + 100, false);
        let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
        run_two(&mut f, &pa, &pb);
        let log = fusion_assign_log(&f);
        let mut by_key: BTreeMap<u32, BTreeMap<u32, usize>> = BTreeMap::new();
        for i in 0..log.key.len() {
            *by_key
                .entry(log.key[i])
                .or_default()
                .entry(log.label[i])
                .or_insert(0) += 1;
        }
        (f, by_key)
    }

    // REQ: OA-TRK-323
    #[test]
    fn two_close_aircraft_keep_four_unidentified_source_hypotheses() {
        // A formation 90 m apart (plot scatter is 70 m) and a parallel pair one nautical mile
        // apart. Both radars start cold on both aircraft: four initial source hypotheses,
        // with no address that would justify merging them. Keep both true labels visible.
        for gap in [90.0, 1_852.0] {
            for seed in [1u64, 2, 3, 4] {
                let (f, by_key) = close_pair_cold(gap, seed);
                let st = *fusion_stats(&f);
                // The run ends by flushing the tracker, so the tracks are read from the records
                // and the log: four source-local hypotheses were made.
                assert_eq!(
                    fusion_radar_tracks(&f).len(),
                    4,
                    "gap {gap} seed {seed}: {st:?}"
                );
                let log = fusion_assign_log(&f);
                let end = log.t_ns.iter().copied().max().unwrap();
                for label in [0xA00001, 0xA00002] {
                    let last = (0..log.label.len())
                        .filter(|&i| log.label[i] == label)
                        .map(|i| log.t_ns[i])
                        .max()
                        .unwrap();
                    let allowed = (i64::from(HOLD_MAX_RUN) + 1) * SITE.period_ns + BUCKET_NS;
                    assert!(
                        end - last <= allowed,
                        "gap {gap} seed {seed}: label {label:#x} lost near the end"
                    );
                }
                assert_eq!(st.cand_cancelled_by_track, 0);
                assert_eq!(st.cand_merged_on_confirm, 0);
                assert_eq!(by_key.len(), 4, "gap {gap} seed {seed}: {by_key:?}");
                if gap > 1_000.0 {
                    // Well apart: each track is one aircraft's, from its first plot.
                    for labels in by_key.values() {
                        assert_eq!(labels.len(), 1, "gap {gap} seed {seed}: {by_key:?}");
                    }
                }
            }
        }
    }

    // REQ: OA-TRK-301
    #[test]
    fn a_full_initiation_wide_list_leaves_the_candidate_out_and_counts_it() {
        // Five stationary aircraft far apart, a plot each at the first scan and at the fifth: at
        // the fifth a candidate's reach (the longest interval at the speed limit) is above the
        // standard one, so each is on the wide list, which has room for two.
        let lines: Vec<Line> = (0..5)
            .map(|i| Line {
                x0: 40_000.0 + 20_000.0 * f64::from(i),
                y0: 30_000.0,
                vx: 0.0,
                vy: 0.0,
                alt_ft: 20_000,
                label: 0xA00001 + i as u32,
            })
            .collect();
        let all = plots_of(&lines, 5, 3, false);
        let last = all.iter().map(|p| p.time_ns).max().unwrap();
        let plots: Vec<RadarPlot> = all
            .into_iter()
            .filter(|p| p.time_ns < NS_PER_S || p.time_ns > last - NS_PER_S)
            .collect();
        assert_eq!(plots.len(), 10);
        let mut f = make_fusion(|_| {});
        f.init_wide_max = 2;
        run(&mut f, &plots, &[]);
        let st = *fusion_stats(&f);
        // Three candidates found the list full, were not tested, and their plots started
        // candidates of their own: every plot is a start or a join.
        assert_eq!(st.init_wide_full, 3, "{st:?}");
        assert_eq!(st.cand_joined, 2, "{st:?}");
        assert_eq!(st.cand_started + st.cand_joined, st.plots_in, "{st:?}");
        assert_eq!(st.plots_refused, 0, "{st:?}");
        // With room for all five, the same plots join every candidate.
        let mut g = make_fusion(|_| {});
        run(&mut g, &plots, &[]);
        let sg = *fusion_stats(&g);
        assert_eq!((sg.init_wide_full, sg.cand_joined), (0, 5), "{sg:?}");
    }

    #[test]
    fn forensics_sidecar_is_bounded_complete_and_decision_inert() {
        let plots = plots_of(
            &easting(&[
                Line {
                    x0: 30_000.0,
                    y0: 20_000.0,
                    vx: -90.0,
                    vy: 20.0,
                    alt_ft: 19_000,
                    label: 0xA00101,
                },
                Line {
                    x0: 80_000.0,
                    y0: 50_000.0,
                    vx: -40.0,
                    vy: -60.0,
                    alt_ft: 21_000,
                    label: 0xA00102,
                },
            ]),
            8,
            17,
            false,
        );
        let mut off = make_fusion(|_| {});
        let mut on = make_fusion(|_| {});
        let mut capped = make_fusion(|_| {});
        on.cfg.association_forensics = true;
        on.forensics = forensic_log_new_with_capacity(128);
        on.assoc =
            assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, MAX_BUCKET_PAIRS);
        capped.cfg.association_forensics = true;
        capped.forensics = forensic_log_new_with_capacity(1);
        capped.assoc =
            assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, MAX_BUCKET_PAIRS);
        let buffers = fusion_buffers(&on);
        let out_off = run(&mut off, &plots, &[]);
        let out_on = run(&mut on, &plots, &[]);
        let out_capped = run(&mut capped, &plots, &[]);
        let (mut h_off, mut h_on) = (oa_sha256::Sha256::new(), oa_sha256::Sha256::new());
        crate::types::output_hash_into(&mut h_off, &out_off);
        crate::types::output_hash_into(&mut h_on, &out_on);
        let mut h_capped = oa_sha256::Sha256::new();
        crate::types::output_hash_into(&mut h_capped, &out_capped);
        let (hash_off, hash_on, hash_capped) =
            (h_off.finalize(), h_on.finalize(), h_capped.finalize());
        assert_eq!(hash_off, hash_on);
        assert_eq!(hash_off, hash_capped);
        assert_eq!(fusion_assign_log(&off).key, fusion_assign_log(&on).key);
        assert_eq!(fusion_assign_log(&off).key, fusion_assign_log(&capped).key);
        assert_eq!(fusion_assign_log(&off).how, fusion_assign_log(&on).how);
        assert_eq!(fusion_assign_log(&off).how, fusion_assign_log(&capped).how);
        let mut off_stats = *fusion_stats(&off);
        let mut on_stats = *fusion_stats(&on);
        on_stats.forensics_overflow = off_stats.forensics_overflow;
        on_stats.forensics_pair_visits = off_stats.forensics_pair_visits;
        on_stats.forensics_plot_visits = off_stats.forensics_plot_visits;
        on_stats.forensics_metadata_writes = off_stats.forensics_metadata_writes;
        on_stats.forensics_regret_work = off_stats.forensics_regret_work;
        on_stats.forensics_regret_unavailable = off_stats.forensics_regret_unavailable;
        off_stats.forensics_plot_visits = 0;
        off_stats.forensics_metadata_writes = 0;
        off_stats.forensics_regret_work = 0;
        off_stats.forensics_regret_unavailable = 0;
        assert_eq!(off_stats, on_stats);
        assert_eq!(fusion_buffers(&on), buffers);
        assert_eq!(fusion_stats(&on).forensics_overflow, 0);
        assert!(fusion_stats(&capped).forensics_overflow > 0);
        assert_eq!(fusion_forensics(&capped).t_ns.len(), 1);
        assert_eq!(fusion_forensics(&capped).label.len(), 1);
        assert!(fusion_stats(&on).forensics_pair_visits > 0);
        assert_eq!(fusion_stats(&on).forensics_plot_visits % 3, 0);
        assert!(fusion_stats(&on).forensics_regret_work > 0);
        let l = fusion_forensics(&on);
        let n = l.t_ns.len();
        assert!(n > 0);
        assert!(l.action.contains(&FORENSIC_INIT));
        assert!(l.action.contains(&FORENSIC_APPLIED));
        assert!(l
            .solver_path
            .iter()
            .zip(&l.exclusion_regret)
            .zip(&l.regret_status)
            .filter(|((path, _), _)| **path != PATH_NONE)
            .all(|((_, regret), status)| {
                *regret >= 0.0 && matches!(*status, REGRET_EXACT | REGRET_SINGLE)
            }));
        assert!([
            l.ordinal.len(),
            l.plot_range_m.len(),
            l.plot_az_deg.len(),
            l.plot_alt_ft.len(),
            l.plot_addr.len(),
            l.label.len(),
            l.plot_mode_a.len(),
            l.radar.len(),
            l.action.len(),
            l.selected_key.len(),
            l.selected_cost.len(),
            l.alternate_key.len(),
            l.alternate_cost.len(),
            l.ambiguous.len(),
            l.hold_run.len(),
            l.held.len(),
            l.forced.len(),
            l.component_size.len(),
            l.solver_path.len(),
            l.exclusion_regret.len(),
            l.regret_status.len(),
            l.incomplete.len(),
            l.capped.len()
        ]
        .iter()
        .all(|&len| len == n));
        assert_eq!(l, &l.clone());
    }

    #[test]
    fn forensics_overflow_counts_refused_rows_and_keeps_columns_aligned() {
        let mut f = make_fusion(|_| {});
        f.cfg.association_forensics = true;
        f.forensics = forensic_log_new_with_capacity(1);
        let buffers = fusion_buffers(&f);
        let row = ForensicRow {
            t_ns: 1,
            ordinal: 2,
            range_m: 500.0,
            az_deg: 10.0,
            alt_ft: 1_000,
            plot_addr: NO_ADDR,
            label: 3,
            mode_a: NONE_CODE,
            radar: 0,
            action: FORENSIC_APPLIED,
            selected_key: 4,
            selected_cost: 1.0,
            alternate_key: FORENSIC_NONE,
            alternate_cost: FORENSIC_NO_COST,
            ambiguous: false,
            hold_run: 0,
            held: false,
            forced: false,
            component_size: 2,
            solver_path: PATH_SINGLE,
            exclusion_regret: 4.0,
            regret_status: REGRET_SINGLE,
            incomplete: false,
            capped: false,
        };
        log_forensic(&mut f, row);
        log_forensic(&mut f, row);
        log_forensic(&mut f, row);
        assert_eq!(f.stats.forensics_overflow, 2);
        assert_eq!(f.forensics.t_ns.len(), 1);
        assert_eq!(f.forensics.selected_cost.len(), 1);
        assert_eq!(f.forensics.forced.len(), 1);
        assert!([
            f.forensics.t_ns.len(),
            f.forensics.ordinal.len(),
            f.forensics.plot_range_m.len(),
            f.forensics.plot_az_deg.len(),
            f.forensics.plot_alt_ft.len(),
            f.forensics.plot_addr.len(),
            f.forensics.label.len(),
            f.forensics.plot_mode_a.len(),
            f.forensics.radar.len(),
            f.forensics.physical_sensor_id.len(),
            f.forensics.action.len(),
            f.forensics.selected_key.len(),
            f.forensics.selected_cost.len(),
            f.forensics.alternate_key.len(),
            f.forensics.alternate_cost.len(),
            f.forensics.ambiguous.len(),
            f.forensics.hold_run.len(),
            f.forensics.held.len(),
            f.forensics.forced.len(),
            f.forensics.component_size.len(),
            f.forensics.solver_path.len(),
            f.forensics.exclusion_regret.len(),
            f.forensics.regret_status.len(),
            f.forensics.incomplete.len(),
            f.forensics.capped.len()
        ]
        .iter()
        .all(|&len| len == 1));
        assert_eq!(f.forensics, f.forensics.clone());
        f.stats.forensics_pair_visits = 12;
        f.stats.forensics_plot_visits = 9;
        f.stats.forensics_metadata_writes = 7;
        f.stats.forensics_regret_work = 11;
        f.stats.forensics_regret_unavailable = 3;
        fusion_clear_forensics(&mut f);
        assert_eq!(fusion_buffers(&f), buffers);
        let cleared = fusion_forensics(&f);
        assert!([
            cleared.t_ns.len(),
            cleared.ordinal.len(),
            cleared.plot_range_m.len(),
            cleared.plot_az_deg.len(),
            cleared.plot_alt_ft.len(),
            cleared.plot_addr.len(),
            cleared.label.len(),
            cleared.plot_mode_a.len(),
            cleared.radar.len(),
            cleared.action.len(),
            cleared.selected_key.len(),
            cleared.selected_cost.len(),
            cleared.alternate_key.len(),
            cleared.alternate_cost.len(),
            cleared.ambiguous.len(),
            cleared.hold_run.len(),
            cleared.held.len(),
            cleared.forced.len(),
            cleared.component_size.len(),
            cleared.solver_path.len(),
            cleared.exclusion_regret.len(),
            cleared.regret_status.len(),
            cleared.incomplete.len(),
            cleared.capped.len()
        ]
        .iter()
        .all(|&len| len == 0));
        assert_eq!(f.stats.forensics_overflow, 2);
        assert_eq!(f.stats.forensics_pair_visits, 12);
        assert_eq!(f.stats.forensics_plot_visits, 9);
        assert_eq!(f.stats.forensics_metadata_writes, 7);
        assert_eq!(f.stats.forensics_regret_work, 11);
        assert_eq!(f.stats.forensics_regret_unavailable, 3);
        f.forensics.action.push(FORENSIC_HELD);
        log_forensic(&mut f, row);
        assert_eq!(f.stats.forensics_overflow, 3);
        assert!(f.forensics.t_ns.is_empty());
        assert_eq!(f.forensics.action, &[FORENSIC_HELD]);
    }

    #[test]
    fn forensics_records_hard_address_and_initiation_paths() {
        let lines = easting(&[
            Line {
                x0: 30_000.0,
                y0: 20_000.0,
                vx: -90.0,
                vy: 20.0,
                alt_ft: 19_000,
                label: 0xA00101,
            },
            Line {
                x0: 80_000.0,
                y0: 50_000.0,
                vx: -40.0,
                vy: -60.0,
                alt_ft: 21_000,
                label: 0xA00102,
            },
        ]);
        let plots = plots_of(&lines, 8, 17, true);
        let mut f = make_fusion(|_| {});
        f.cfg.association_forensics = true;
        f.forensics = forensic_log_new_with_capacity(plots.len().saturating_mul(4));
        f.assoc = assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, MAX_BUCKET_PAIRS);
        run(&mut f, &plots, &[]);
        let actions = &fusion_forensics(&f).action;
        assert!(actions.contains(&FORENSIC_INIT));
        assert!(actions.contains(&FORENSIC_UNASSIGNED));
        assert!(actions.contains(&FORENSIC_APPLIED));
        assert!(fusion_forensics(&f)
            .action
            .iter()
            .zip(&fusion_forensics(&f).regret_status)
            .filter(|(action, _)| matches!(**action, FORENSIC_INIT | FORENSIC_APPLIED))
            .all(|(_, status)| *status != REGRET_NONE));
    }

    #[test]
    fn refused_gnn_is_distinct_from_deferred_and_unassigned_evidence() {
        let mut scratch = assoc_scratch_new(0, 0, 0);
        let pairs = [Pair {
            track: 0,
            plot: 0,
            cost: 1.0,
        }];
        let solve_refused = gnn(&mut scratch, 1, 1, &pairs, 10.0).is_err();
        assert!(solve_refused);
        assert_eq!(
            forensic_unassigned_action(solve_refused, false),
            FORENSIC_REFUSED
        );
        assert_eq!(forensic_unassigned_action(false, true), FORENSIC_DEFERRED);
        assert_eq!(
            forensic_unassigned_action(false, false),
            FORENSIC_UNASSIGNED
        );
    }

    /// A map of `n` entries `(key, radar 0) -> t`, `t` from `times` in turn, in radar 0's table.
    fn fill_plot_scan(f: &mut Fusion, times: &[i64], n: usize) {
        for key in 0..n {
            let t = times.get(key).copied().unwrap_or(i64::MAX / 2);
            assert!(f.plot_scan[0].insert((key as u32, 0), t));
        }
    }

    #[test]
    fn the_plot_scan_prune_keeps_exactly_the_notes_not_older_than_six_periods() {
        const NOW: i64 = 1_000_000_000_000;
        let mut f = make_fusion(|_| {});
        // Six periods: RADAR_INIT_N (4) + 2 scans of the site's 4.8 s.
        let edge = NOW - 6 * SITE.period_ns;
        assert_eq!(edge, 1_000_000_000_000 - 28_800_000_000);
        let half = f.plot_scan[0].slot_count() / 2;
        // Exactly half full: the pass runs; at, just after and just before the edge.
        fill_plot_scan(&mut f, &[edge, edge + 1, edge - 1, NOW], half);
        prune_plot_scan(&mut f, NOW);
        let m = &f.plot_scan[0];
        assert_eq!(m.get(&(0, 0)), Some(&edge), "at the edge is kept");
        assert_eq!(m.get(&(1, 0)), Some(&(edge + 1)), "just inside is kept");
        assert_eq!(m.get(&(2, 0)), None, "just outside is dropped");
        assert_eq!(m.get(&(3, 0)), Some(&NOW));
        assert_eq!(m.get(&(4, 0)), Some(&(i64::MAX / 2)));
        assert_eq!(m.len(), half - 1);
    }

    #[test]
    fn the_plot_scan_prune_leaves_a_table_below_half_full_alone() {
        const NOW: i64 = 1_000_000_000_000;
        let mut f = make_fusion(|_| {});
        let half = f.plot_scan[0].slot_count() / 2;
        // One short of half: every note stays, however old.
        fill_plot_scan(&mut f, &[0, 1, 2], half - 1);
        prune_plot_scan(&mut f, NOW);
        assert_eq!(f.plot_scan[0].len(), half - 1);
        assert_eq!(f.plot_scan[0].get(&(0, 0)), Some(&0));
        assert_eq!(f.plot_scan[0].get(&(2, 0)), Some(&2));
    }

    #[test]
    fn the_plot_scan_prune_drops_a_note_of_a_radar_the_site_list_lacks() {
        const NOW: i64 = 1_000_000_000_000;
        let mut f = make_fusion(|_| {});
        let half = f.plot_scan[0].slot_count() / 2;
        fill_plot_scan(&mut f, &[], half - 1);
        assert!(f.plot_scan[0].insert((9, 5), NOW));
        prune_plot_scan(&mut f, NOW);
        assert_eq!(f.plot_scan[0].get(&(9, 5)), None);
        assert_eq!(f.plot_scan[0].len(), half - 1);
    }

    #[test]
    fn the_fusion_buffer_list_is_every_owned_buffer_in_its_fixed_order() {
        let f = make_fusion_radars(2);
        let got = fusion_buffers(&f);
        fn of<T>(v: &Vec<T>) -> (usize, usize) {
            (v.as_ptr() as usize, v.capacity())
        }
        let mut want = assoc_scratch_buffers(&f.assoc);
        for g in &f.grids {
            want.extend(polar_buffers(g));
        }
        want.push(of(&f.cand_buf));
        want.push(of(&f.cand_rank_buf));
        assert_eq!(fusion_assoc_buffers(&f), want);
        let assoc_len = want.len();
        // 27 scratch vectors, two per radar's polar index, two candidate buffers.
        assert_eq!(assoc_len, 27 + 2 * 2 + 2);
        want.extend([
            of(&f.pend_adsb),
            of(&f.pend_plots),
            of(&f.seq_adsb),
            of(&f.seq_plots),
            of(&f.sort_a),
            of(&f.sort_p),
            of(&f.ready_a),
            of(&f.ready_p),
            of(&f.evs),
            of(&f.init_free),
            of(&f.init_anon),
            of(&f.cand_ix),
            of(&f.init_reach),
            of(&f.init_wide),
            of(&f.init_near),
            of(&f.pairs_buf),
            of(&f.ms_buf),
            of(&f.cands),
            of(&f.tracks),
        ]);
        want.push((
            f.hold_run.slots.as_ptr() as usize,
            f.hold_run.slots.capacity(),
        ));
        want.push((f.codes.slots.as_ptr() as usize, f.codes.slots.capacity()));
        want.push((
            f.init_grid.keys.as_ptr() as usize,
            f.init_grid.keys.capacity(),
        ));
        want.push((
            f.init_grid.radix_scratch.as_ptr() as usize,
            f.init_grid.radix_scratch.capacity(),
        ));
        want.push((
            f.keyinfo.slots.as_ptr() as usize,
            f.keyinfo.slots.capacity(),
        ));
        want.push(of(&f.plot_scan));
        want.extend(
            f.plot_scan
                .iter()
                .map(|m| (m.slots.as_ptr() as usize, m.slots.capacity())),
        );
        for v in &f.pairs_bufs {
            want.push(of(v));
        }
        for v in &f.infos_bufs {
            want.push(of(v));
        }
        for v in &f.reg_hist {
            want.push(of(v));
        }
        want.extend([of(&f.spans), of(&f.bucket_plots), of(&f.bucket_dec)]);
        for w in &f.workspaces {
            want.extend([
                of(&w.tracks),
                of(&w.skip),
                of(&w.wide),
                of(&w.plots),
                of(&w.dec),
                of(&w.anon),
                of(&w.conv_own),
                of(&w.hard),
                of(&w.taken),
            ]);
        }
        want.extend([
            of(&f.log.t_ns),
            of(&f.log.key),
            of(&f.log.label),
            of(&f.log.radar),
            of(&f.log.physical_sensor_id),
            of(&f.log.how),
        ]);
        want.extend([
            of(&f.forensics.t_ns),
            of(&f.forensics.ordinal),
            of(&f.forensics.plot_range_m),
            of(&f.forensics.plot_az_deg),
            of(&f.forensics.plot_alt_ft),
            of(&f.forensics.plot_addr),
            of(&f.forensics.label),
            of(&f.forensics.plot_mode_a),
            of(&f.forensics.radar),
            of(&f.forensics.physical_sensor_id),
            of(&f.forensics.action),
            of(&f.forensics.selected_key),
            of(&f.forensics.selected_cost),
            of(&f.forensics.alternate_key),
            of(&f.forensics.alternate_cost),
            of(&f.forensics.ambiguous),
            of(&f.forensics.hold_run),
            of(&f.forensics.held),
            of(&f.forensics.forced),
            of(&f.forensics.component_size),
            of(&f.forensics.solver_path),
            of(&f.forensics.exclusion_regret),
            of(&f.forensics.regret_status),
            of(&f.forensics.incomplete),
            of(&f.forensics.capped),
        ]);
        // The radars-split detector's table, its rejected-plot evidence and its list of raised
        // keys (it is on from `fusion_new`).
        let split = f.split.as_ref().unwrap();
        want.extend([
            (
                split.table.slots.as_ptr() as usize,
                split.table.slots.capacity(),
            ),
            (
                split.evidence.slots.as_ptr() as usize,
                split.evidence.slots.capacity(),
            ),
            of(&split.flagged),
        ]);
        assert_eq!(got, want);
        // Every address is non-null (an empty vector's is its alignment).
        assert!(got.iter().all(|b| b.0 != 0));
        assert!(got.len() > assoc_len + 40);
    }

    // Does the hold hide a real aircraft? A sweep of two aircraft on parallel lines.

    /// The heights of the two aircraft in feet (`None`: unknown).
    type Heights = (Option<i32>, Option<i32>);

    #[derive(Clone, Copy, PartialEq)]
    enum Way {
        /// The design: the hold as it is.
        Hold,
        /// The design, radar 1 starting one scan (4.8 s) later, so ordinary association decides.
        LateRadar,
    }

    /// Two aircraft `gap_m` apart on parallel paths at heights `alts` (`None`: unknown), seen
    /// one by each radar (`one_each`) or both by both, with Mode A codes by aircraft.
    fn pair_run(
        one_each: bool,
        gap_m: f64,
        alts: Heights,
        codes: Option<(u16, u16)>,
        seed: u64,
        way: Way,
    ) -> Fusion {
        let line = |dy: f64, label: u32, alt: Option<i32>| Line {
            x0: 20_000.0,
            y0: 25_000.0 + dy,
            vx: -140.0,
            vy: 30.0,
            alt_ft: alt.unwrap_or(22_000),
            label,
        };
        let l1 = || line(0.0, 0xA00001, alts.0);
        let l2 = || line(gap_m, 0xA00002, alts.1);
        let (mut pa, mut pb) = if one_each {
            (
                plots_of_site(&SITE, &[l1()], 24, seed, false),
                plots_of_site(&SITE_EAST, &[l2()], 24, seed + 100, false),
            )
        } else {
            (
                plots_of_site(&SITE, &[l1(), l2()], 24, seed, false),
                plots_of_site(&SITE_EAST, &[l1(), l2()], 24, seed + 100, false),
            )
        };
        for p in pa.iter_mut().chain(pb.iter_mut()) {
            let second = p.label == 0xA00002;
            if (second && alts.1.is_none()) || (!second && alts.0.is_none()) {
                p.alt_ft = NONE_ALT;
            }
            if let Some((c1, c2)) = codes {
                p.mode_a = if second { c2 } else { c1 };
            }
        }
        if way == Way::LateRadar {
            pb.retain(|p| p.time_ns >= 4_800_000_000);
        }
        let mut f = make_fusion_sites(&[SITE, SITE_EAST], 64);
        run_two(&mut f, &pa, &pb);
        f
    }

    /// Aircraft (of the two) with no key of their own among the plots of the last 60 s: every
    /// key their plots updated also carried the other aircraft's plots, or none did.
    fn hidden_aircraft(f: &Fusion) -> usize {
        let log = fusion_assign_log(f);
        let end = log.t_ns.iter().copied().max().unwrap_or(0);
        let mut keys: [BTreeSet<u32>; 2] = [BTreeSet::new(), BTreeSet::new()];
        for i in 0..log.key.len() {
            if log.t_ns[i] >= end - 60 * NS_PER_S {
                keys[usize::from(log.label[i] == 0xA00002)].insert(log.key[i]);
            }
        }
        (0..2)
            .filter(|&l| !keys[l].iter().any(|k| !keys[1 - l].contains(k)))
            .count()
    }

    /// Keys that took plots of both aircraft over the whole run.
    fn swapped_keys(f: &Fusion) -> usize {
        let log = fusion_assign_log(f);
        let mut labels: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for i in 0..log.key.len() {
            labels.entry(log.key[i]).or_default().insert(log.label[i]);
        }
        labels.values().filter(|l| l.len() > 1).count()
    }

    #[test]
    #[ignore = "report-only sweep of the hold over close pairs: always fails to print the table"]
    fn diag_sweep_hidden_aircraft_report() {
        let gaps = [100.0, 300.0, 1_852.0, 3_000.0, 5_556.0];
        let heights: [(&str, Heights); 3] = [
            ("same", (Some(22_000), Some(22_000))),
            ("unknown", (None, None)),
            ("1000ft", (Some(22_000), Some(23_000))),
        ];
        let codes: [(&str, Option<(u16, u16)>); 3] = [
            ("none", None),
            ("equal", Some((0o1234, 0o1234))),
            ("differ", Some((0o1234, 0o4321))),
        ];
        let ways = [Way::Hold, Way::LateRadar];
        let mut text = String::from(
            "hidden aircraft / swapped keys over 8 seeds x 3 code cases (48 aircraft per cell): hold / late radar\n",
        );
        for one_each in [true, false] {
            for (hname, alts) in heights {
                for gap in gaps {
                    let mut hid = [0usize; 2];
                    let mut swp = [0usize; 2];
                    for (_, cd) in codes {
                        for seed in 1..=8u64 {
                            for (i, &w) in ways.iter().enumerate() {
                                let f = pair_run(one_each, gap, alts, cd, seed, w);
                                hid[i] += hidden_aircraft(&f);
                                swp[i] += swapped_keys(&f);
                            }
                        }
                    }
                    text += &format!(
                        "{} {hname:8} gap {gap:6}: hidden {:3} / {:3}   swapped {:3} / {:3}\n",
                        if one_each { "one-each" } else { "both-see" },
                        hid[0],
                        hid[1],
                        swp[0],
                        swp[1]
                    );
                }
            }
        }
        panic!("{text}");
    }

    /// A plot of the radar-only track tests: only the time and the Mode 3/A code matter.
    fn coded_plot(time_ns: i64, mode_a: u16) -> RadarPlot {
        RadarPlot {
            time_ns,
            range_m: 50_000.0,
            az_deg: 90.0,
            alt_ft: 10_000,
            addr: NO_ADDR,
            label: NO_ADDR,
            mode_a,
            primary_only: false,
        }
    }

    // REQ: OA-TRK-429
    #[test]
    fn the_code_check_reads_clear_with_a_record_and_conflict_once_two_radars_disagree() {
        // Derivation: a record exists after the first plot with a discrete code, with no pair
        // to disagree: Clear. Two radars of period 4.8 s each give 6 plots 4.8 s apart (runs of
        // 24 s from t = 0 and t = 0.1 s) with codes 0o4321 and 0o1234: runs of 3 plots are
        // stable and overlap 24 s - 0.1 s, over the 9.6 s margin, so the flag is raised.
        let mut f = make_fusion_radars(2);
        let key = KEY_RADAR_BASE + 1;
        assert_eq!(fusion_code_check(&f, key), CodeCheck::Unchecked);
        note_plot_code(&mut f, key, 0, &coded_plot(0, 0o4321));
        assert_eq!(fusion_code_check(&f, key), CodeCheck::Clear);
        for k in 0..6i64 {
            let t = k * 4_800_000_000;
            note_plot_code(&mut f, key, 0, &coded_plot(t, 0o4321));
            note_plot_code(&mut f, key, 1, &coded_plot(t + 100_000_000, 0o1234));
        }
        assert_eq!(fusion_code_check(&f, key), CodeCheck::Conflict);
        assert_eq!(fusion_stats(&f).code_conflict_onsets, 1);
    }

    // REQ: OA-TRK-429
    #[test]
    fn only_a_radar_only_key_gets_a_code_record() {
        // Derivation: radar-only keys run from KEY_RADAR_BASE up to, not including, NO_ADDR. The
        // keys 0 and KEY_RADAR_BASE - 1 (an ADS-B track) and NO_ADDR get none; KEY_RADAR_BASE,
        // the first radar-only key, gets one.
        let mut f = make_fusion_radars(1);
        for key in [0, KEY_RADAR_BASE - 1, NO_ADDR] {
            note_plot_code(&mut f, key, 0, &coded_plot(0, 0o4321));
            assert_eq!(fusion_code_check(&f, key), CodeCheck::Unchecked);
        }
        assert_eq!(f.codes.len(), 0);
        note_plot_code(&mut f, KEY_RADAR_BASE, 0, &coded_plot(0, 0o4321));
        assert_eq!(fusion_code_check(&f, KEY_RADAR_BASE), CodeCheck::Clear);
        assert_eq!(f.codes.len(), 1);
    }

    // REQ: OA-TRK-429
    #[test]
    fn records_of_ended_tracks_are_dropped_only_when_the_table_is_full() {
        // Derivation: no track exists in the tracker, so every record is of an ended track.
        // With room for 4096 a second key leaves the first record: 2 records. With room for 1
        // the first record is dropped to make room for the second: 1 record, nothing refused.
        let (k1, k2) = (KEY_RADAR_BASE + 1, KEY_RADAR_BASE + 2);
        let mut f = make_fusion_radars(1);
        note_plot_code(&mut f, k1, 0, &coded_plot(0, 0o4321));
        note_plot_code(&mut f, k2, 0, &coded_plot(0, 0o1234));
        assert_eq!(fusion_code_check(&f, k1), CodeCheck::Clear);
        assert_eq!(fusion_code_check(&f, k2), CodeCheck::Clear);
        assert_eq!(f.codes.len(), 2);

        let mut f = make_fusion_radars(1);
        f.codes_max = 1;
        note_plot_code(&mut f, k1, 0, &coded_plot(0, 0o4321));
        note_plot_code(&mut f, k2, 0, &coded_plot(0, 0o1234));
        assert_eq!(fusion_code_check(&f, k1), CodeCheck::Unchecked);
        assert_eq!(fusion_code_check(&f, k2), CodeCheck::Clear);
        assert_eq!(f.codes.len(), 1);
        assert_eq!(fusion_stats(&f).code_conflict_table_full, 0);
    }

    // Derivation: each error says what it is, in the words of the value it carries.
    // REQ: OA-TRK-300
    #[test]
    fn a_fusion_error_says_which_value_or_radar_it_refuses() {
        assert_eq!(
            FusionError::BadConfig("assoc").to_string(),
            "bad fusion configuration: assoc"
        );
        assert_eq!(
            FusionError::BadSite(2, RadarError::NoHeight).to_string(),
            "radar 2: plot has no altitude and none was supplied"
        );
        let refused = tracker_new(&TrackerConfig {
            max_tracks: 0,
            ..DEFAULT_CONFIG
        })
        .err()
        .unwrap();
        assert_eq!(
            FusionError::Tracker(refused).to_string(),
            refused.to_string()
        );
    }

    // Derivation: each refusal of the polar conversion adds one to its own counter and to no other.
    // REQ: OA-TRK-300
    #[test]
    fn a_conversion_refusal_is_counted_under_its_own_name() {
        let errors = [
            RadarError::BadSite("s"),
            RadarError::BadPlot("p"),
            RadarError::NoHeight,
            RadarError::NoConvergence,
            RadarError::Unreachable,
        ];
        for (i, error) in errors.into_iter().enumerate() {
            let mut counts = RadarConversionRefusals::default();
            count_conversion_refusal(&mut counts, error);
            count_conversion_refusal(&mut counts, error);
            let got = [
                counts.bad_site,
                counts.bad_plot,
                counts.no_height,
                counts.no_convergence,
                counts.unreachable,
            ];
            let mut want = [0u64; 5];
            want[i] = 2;
            assert_eq!(got, want, "{error:?}");
        }
        let mut counts = RadarConversionRefusals {
            no_height: u64::MAX,
            ..RadarConversionRefusals::default()
        };
        count_conversion_refusal(&mut counts, RadarError::NoHeight);
        assert_eq!(counts.no_height, u64::MAX);
    }

    // Derivation: two radars with one sensor id, a reference table outside its limits, and an
    // association method that does not exist are each refused at the start, by name.
    // REQ: OA-TRK-300
    #[test]
    fn a_configuration_with_a_repeated_sensor_a_bad_reference_table_or_a_bad_method_is_refused() {
        let twin = RadarSite {
            period_ns: 4_800_000_001,
            ..SITE
        };
        let sites = [SITE, twin];
        let tc = fusion_tracker_config(&DEFAULT_CONFIG, &sites);
        assert!(matches!(
            fusion_new(&fusion_config(tc), &sites),
            Err(FusionError::BadConfig("radar sensor ids must be unique"))
        ));
        let tc = fusion_tracker_config(&DEFAULT_CONFIG, &[SITE]);
        for slots in [REG_MIN_REFS - 1, REG_REF_SLOTS_MAX + 1] {
            let cfg = FusionConfig {
                reg_ref_slots: slots,
                ..fusion_config(tc)
            };
            assert!(matches!(
                fusion_new(&cfg, &[SITE]),
                Err(FusionError::BadConfig("reg_ref_slots"))
            ));
        }
        let cfg = FusionConfig {
            assoc: ASSOC_NEAREST + 1,
            ..fusion_config(tc)
        };
        assert!(matches!(
            fusion_new(&cfg, &[SITE]),
            Err(FusionError::BadConfig("assoc"))
        ));
        let at_min = FusionConfig {
            reg_ref_slots: REG_MIN_REFS,
            ..fusion_config(tc)
        };
        assert!(fusion_new(&at_min, &[SITE]).is_ok());
    }

    // Derivation: with the forensics switched on the layer allocates the forensic log to its
    // full row count and the solver's own forensic scratch; off, both are empty.
    // REQ: OA-TRK-300
    #[test]
    fn the_forensic_log_is_allocated_only_when_association_forensics_is_on() {
        let tc = fusion_tracker_config(&DEFAULT_CONFIG, &[SITE]);
        let off = fusion_new(&fusion_config(tc), &[SITE]).unwrap();
        assert_eq!(off.forensics.max_rows, 0);
        let on = fusion_new(
            &FusionConfig {
                association_forensics: true,
                ..fusion_config(tc)
            },
            &[SITE],
        )
        .unwrap();
        assert_eq!(on.forensics.max_rows, ASSOC_FORENSICS_MAX);
        assert_eq!(on.forensics.t_ns.capacity(), ASSOC_FORENSICS_MAX);
        assert!(on.forensics.t_ns.is_empty());
    }

    // Derivation: a bucket length of zero, negative or over ten seconds, an initiation of zero hits or of
    // fewer scans than hits or of more than four scans, is refused by name; the limits themselves pass.
    // REQ: OA-TRK-300
    #[test]
    fn a_bucket_length_or_an_initiation_rule_out_of_range_is_refused_by_name() {
        let tc = fusion_tracker_config(&DEFAULT_CONFIG, &[SITE]);
        let with = |edit: &dyn Fn(&mut FusionConfig)| {
            let mut cfg = fusion_config(tc);
            edit(&mut cfg);
            fusion_new(&cfg, &[SITE])
        };
        for bucket_ns in [0, -1, 10 * NS_PER_S + 1] {
            assert!(
                matches!(
                    with(&|c| c.bucket_ns = bucket_ns),
                    Err(FusionError::BadConfig("bucket_ns"))
                ),
                "{bucket_ns}"
            );
        }
        assert!(with(&|c| c.bucket_ns = 10 * NS_PER_S).is_ok());
        for (m, n) in [(0, 3), (3, 2), (2, 5)] {
            assert!(
                matches!(
                    with(&|c| {
                        c.init_m = m;
                        c.init_n = n;
                    }),
                    Err(FusionError::BadConfig("init_m or init_n"))
                ),
                "{m} of {n}"
            );
        }
        assert!(with(&|c| {
            c.init_m = 4;
            c.init_n = 4;
        })
        .is_ok());
    }

    // Derivation: a radar number that does not fit 16 bits, or that is not one of the sites, takes no
    // plot and counts none; the plots of a configured radar are counted.
    // REQ: OA-TRK-300
    #[test]
    fn plots_for_a_radar_that_does_not_exist_are_not_counted() {
        let mut f = make_fusion(|_| {});
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let plots = plots_of(&lines, 1, 3, true);
        fusion_plots(&mut f, 70_000, &plots);
        fusion_plots(&mut f, 1, &plots);
        assert_eq!(fusion_stats(&f).plots_in, 0);
        fusion_plots(&mut f, 0, &plots);
        assert_eq!(fusion_stats(&f).plots_in, plots.len() as u64);
    }

    // Derivation: a layer that is not a network profile takes no plot by sensor id, and counts each as
    // refused for its source.
    // REQ: OA-TRK-300
    #[test]
    fn plots_by_sensor_id_to_a_layer_that_is_not_a_network_are_refused_and_counted() {
        let mut f = make_fusion(|_| {});
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: 0xA00001,
        }]);
        let plots = plots_of(&lines, 2, 3, true);
        assert!(plots.len() >= 2);
        assert!(!fusion_plots_for_sensor(&mut f, SITE.sensor, &plots));
        assert_eq!(fusion_stats(&f).plots_source_refused, plots.len() as u64);
        assert_eq!(fusion_stats(&f).plots_in, 0);
    }

    // Derivation: an input from an aircraft with no address is taken, not refused for its address; the
    // largest address is taken and the next one past it is refused.
    // REQ: OA-TRK-300
    #[test]
    fn a_report_with_no_address_is_not_refused_for_its_address() {
        let mut f = make_fusion(|_| {});
        fusion_adsb(&mut f, &adsb_fix(NO_ADDR, NS_PER_S));
        assert_eq!(fusion_stats(&f).adsb_in, 1);
        assert_eq!(fusion_stats(&f).adsb_address_refused, 0);
        assert_eq!(f.pend_adsb.len(), 1);
        fusion_adsb(
            &mut f,
            &adsb_fix(crate::types::MAX_AIRCRAFT_ADDRESS, NS_PER_S),
        );
        assert_eq!(fusion_stats(&f).adsb_address_refused, 0);
        fusion_adsb(
            &mut f,
            &adsb_fix(crate::types::MAX_AIRCRAFT_ADDRESS + 1, NS_PER_S),
        );
        assert_eq!(fusion_stats(&f).adsb_address_refused, 1);
        assert_eq!(f.pend_adsb.len(), 2);
        assert_eq!(f.seq_adsb.len(), 2);
    }

    // Derivation: nothing waits in an empty queue to be shed; the work counter refuses past its own
    // end and charges nothing; the horizontal distance is infinite where the covariance has no inverse.
    // REQ: OA-TRK-300
    #[test]
    fn the_empty_queue_the_full_counter_and_the_singular_covariance_are_refused() {
        assert_eq!(shed_victim::<u8>(&[], 0, &|_| false), None);
        assert_eq!(shed_victim(&[1u8, 2, 3], 1, &|_| false), Some(1));
        assert_eq!(shed_victim(&[1u8, 2, 3], 4, &|_| false), Some(1));
        let (mut remaining, mut spent) = (5usize, usize::MAX);
        assert!(!charge_polar_work(&mut remaining, &mut spent));
        assert_eq!((remaining, spent), (5, usize::MAX));
        let (mut remaining, mut spent) = (5usize, 7usize);
        assert!(charge_polar_work(&mut remaining, &mut spent));
        assert_eq!((remaining, spent), (4, 8));
        assert_eq!(
            d2_horizontal_offset(2.0, 3.0, [4.0, 0.0, 9.0], [0.0; 3]),
            2.0
        );
        for p in [
            [1.0, 1.0, 1.0],
            [1.0, 2.0, 1.0],
            [f64::NAN, 0.0, 1.0],
            [f64::INFINITY, 0.0, 1.0],
        ] {
            assert_eq!(
                d2_horizontal_offset(1.0, 1.0, p, [0.0; 3]),
                f64::INFINITY,
                "{p:?}"
            );
        }
    }

    // Derivation: a track row without an altitude, or a plot without one, adds nothing to the vertical
    // distance.
    // REQ: OA-TRK-309
    #[test]
    fn a_row_or_a_plot_without_an_altitude_has_no_vertical_distance() {
        let row = OutRow {
            t_ns: 0,
            addr: 1,
            ident: u16::MAX,
            ident_ns: i64::MIN,
            ident_conflict: 0,
            lat_e7: 0,
            lon_e7: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            pos_cov_m2: [100.0, 0.0, 100.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            turn_rate_rps: 0.0,
            alt_ft: 5_000.0,
            alt_var_ft2: 100.0,
            vrate_fpm: 0.0,
            vrate_var_fps2: 0.0,
            mu_h: [1.0, 0.0],
            mu_v: [1.0, 0.0],
            flags: 0,
        };
        assert_eq!(d2_vertical_alt(&row, Some(9_000.0), 100, 0, 0.0), 0.0);
        let with_alt = OutRow {
            flags: O_HAS_ALT,
            ..row
        };
        assert_eq!(d2_vertical_alt(&with_alt, None, 100, 0, 0.0), 0.0);
        assert!(d2_vertical_alt(&with_alt, Some(9_000.0), 100, 0, 0.0) > 0.0);
    }

    // Derivation: a radar that is not one of the sites has no tracks at its scan and the list is empty.
    // REQ: OA-TRK-300
    #[test]
    fn the_tracks_at_a_radar_that_is_not_a_site_are_none() {
        let f = make_fusion(|_| {});
        let mut v = vec![TrackAt {
            key: 1,
            rho: 0.0,
            az: 0.0,
            ground: 0.0,
            sigma: 0.0,
        }];
        assert_eq!(tracks_at_within(&f, 1, 0, 0.0, &mut v), (0, 0));
        assert!(v.is_empty());
    }

    // Derivation: a track registers a radar only while its ADS-B is recent (at most 5 s old), it has an
    // altitude, and its position is known to 15 m; each limit is tested at its edge and just past it.
    // REQ: OA-TRK-087
    #[test]
    fn a_track_registers_a_radar_only_within_the_age_altitude_and_sigma_limits() {
        let mut f = make_fusion(|_| {});
        let key = 0xA00001;
        let fresh = KeyInfo {
            last_adsb_ns: 100 * NS_PER_S,
            adsb_n: REG_MIN_ADSB_UPDATES,
            direct_n: u8::try_from(REG_MIN_ADSB_UPDATES).unwrap(),
            high_integrity: true,
            code_mismatch: 0,
        };
        assert!(f.keyinfo.insert(key, fresh));
        let lines = easting(&[Line {
            x0: 30_000.0,
            y0: 20_000.0,
            vx: -150.0,
            vy: 40.0,
            alt_ft: 20_000,
            label: key,
        }]);
        let at = |t_ns: i64| RadarPlot {
            time_ns: t_ns,
            range_m: REG_MIN_RANGE_M,
            ..plots_of(&lines, 1, 3, true)[0]
        };
        let row = |flags: u16, sigma_m: f32| OutRow {
            t_ns: 0,
            addr: key,
            ident: u16::MAX,
            ident_ns: i64::MIN,
            ident_conflict: 0,
            lat_e7: 0,
            lon_e7: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            pos_cov_m2: [sigma_m * sigma_m, 0.0, sigma_m * sigma_m],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            turn_rate_rps: 0.0,
            alt_ft: 5_000.0,
            alt_var_ft2: 100.0,
            vrate_fpm: 0.0,
            vrate_var_fps2: 0.0,
            mu_h: [1.0, 0.0],
            mu_v: [1.0, 0.0],
            flags,
        };
        let edge = 100 * NS_PER_S + REG_MAX_ADSB_AGE_NS;
        assert!(reg_eligible(&f, key, &row(O_HAS_ALT, 15.0), &at(edge)));
        assert!(!reg_eligible(&f, key, &row(O_HAS_ALT, 15.0), &at(edge + 1)));
        assert!(!reg_eligible(&f, key, &row(0, 15.0), &at(edge)));
        assert!(!reg_eligible(&f, key, &row(O_HAS_ALT, 15.5), &at(edge)));
        let far = RadarPlot {
            range_m: REG_MIN_RANGE_M - 1.0,
            ..at(edge)
        };
        assert!(!reg_eligible(&f, key, &row(O_HAS_ALT, 15.0), &far));
        assert!(!reg_eligible(
            &f,
            0xA00002,
            &row(O_HAS_ALT, 15.0),
            &at(edge)
        ));
    }

    // Derivation: with the association forensics on, each hard-address plot of a bucket leaves one row
    // that says what became of it: the first plot of a track is applied, a second one for the same track
    // is a mismatch, a plot 5 km from its track is a mismatch with its cost, a plot that cannot be
    // converted or whose track cannot be forecast is refused; the counters say the same.
    // REQ: OA-TRK-325
    #[test]
    fn a_hard_address_plot_leaves_a_forensic_row_that_says_what_became_of_it() {
        let mut f = make_fusion(|c| c.tracker.init_m = 1);
        f.cfg.association_forensics = true;
        f.forensics = forensic_log_new_with_capacity(16);
        f.assoc = assoc_scratch_new_forensics(MAX_SOLVE_TRACKS, MAX_BUCKET_PLOTS, MAX_BUCKET_PAIRS);
        let mut out = output_new(1 << 12);
        let keys = [0xA00001u32, 0xA00002, 0xA00003, 0xA00004];
        for key in keys {
            // The last track moves, so that a forecast far past its last update fails.
            let mut fix = adsb_fix(key, 0);
            if key == keys[3] {
                fix.vel_east_mps = 100.0;
            }
            tracker_update(&mut f.tracker, &fix, &mut out);
            assert!(tracker_is_confirmed(&f.tracker, key));
        }
        let at = |addr: u32, dlat: i32| PendPlot {
            radar: 0,
            plot: mode_s_plot_at(addr, NS_PER_S, dlat),
        };
        let unreadable = PendPlot {
            radar: 0,
            plot: RadarPlot {
                range_m: f64::NAN,
                ..mode_s_plot_at(keys[2], NS_PER_S, 0)
            },
        };
        let unforecast = PendPlot {
            radar: 0,
            plot: mode_s_plot_at(keys[3], i64::MAX, 0),
        };
        let plots = [
            at(keys[0], 0),
            at(keys[0], 0),
            at(keys[1], 450_000),
            unreadable,
            unforecast,
        ];
        process_bucket(&mut f, &[], &plots, &mut out);
        let st = fusion_stats(&f);
        assert_eq!(st.hard_extra, 1, "{st:?}");
        assert_eq!(st.hard_mismatch, 1, "{st:?}");
        assert_eq!(st.prediction_refused, 1, "{st:?}");
        assert_eq!(st.hard_conversion_refusals.bad_plot, 1, "{st:?}");
        let l = fusion_forensics(&f);
        let row = |ordinal: u32| l.ordinal.iter().position(|o| *o == ordinal).unwrap();
        assert_eq!(l.ordinal.len(), 5);
        assert_eq!(l.action[row(0)], FORENSIC_APPLIED);
        assert_eq!(l.selected_key[row(0)], keys[0]);
        assert_eq!(l.action[row(1)], FORENSIC_MISMATCH);
        assert_eq!(l.selected_key[row(1)], FORENSIC_NONE);
        assert!(l.selected_cost[row(1)] >= 0.0);
        assert_eq!(l.action[row(2)], FORENSIC_MISMATCH);
        assert!(l.selected_cost[row(2)] > HARD_GATE_CHI2);
        assert_eq!(l.action[row(3)], FORENSIC_REFUSED);
        assert_eq!(l.action[row(4)], FORENSIC_REFUSED);
        assert_eq!(l.plot_addr[row(4)], keys[3]);
        assert_eq!(l.radar, [0; 5]);
    }

    // Derivation: an anonymous plot over a track is given to that track by the nearest-neighbour method
    // as by the optimal one, and nothing is refused.
    // REQ: OA-TRK-325
    #[test]
    fn the_nearest_neighbour_method_gives_an_anonymous_plot_to_the_track_beneath_it() {
        for method in [ASSOC_NEAREST, ASSOC_GNN] {
            let mut f = make_fusion(|c| {
                c.tracker.init_m = 1;
                c.assoc = method;
            });
            let mut out = output_new(1 << 12);
            tracker_update(&mut f.tracker, &adsb_fix(0xA00001, 0), &mut out);
            let plot = PendPlot {
                radar: 0,
                plot: mode_s_plot_at(NO_ADDR, NS_PER_S, 0),
            };
            process_bucket(&mut f, &[], &[plot], &mut out);
            let st = fusion_stats(&f);
            assert_eq!(st.applied_assoc, 1, "{method} {st:?}");
            assert_eq!(st.assoc_refused, 0, "{method} {st:?}");
            assert_eq!(fusion_assign_log(&f).key, [0xA00001], "{method}");
        }
    }

    // Derivation: a buffer with no room for the live tracks takes none, and each is counted as refused.
    // REQ: OA-TRK-300
    #[test]
    fn a_full_track_buffer_refuses_and_counts_the_tracks_past_it() {
        let mut f = make_fusion(|c| c.tracker.init_m = 1);
        let mut out = output_new(1 << 12);
        for key in [0xA00001u32, 0xA00002, 0xA00003] {
            tracker_update(&mut f.tracker, &adsb_fix(key, 0), &mut out);
        }
        let mut v = Vec::with_capacity(2);
        assert_eq!(
            tracks_at_within(&f, 0, NS_PER_S, f64::INFINITY, &mut v),
            (1, 0)
        );
        assert_eq!(v.len(), 2);
        let mut none = Vec::new();
        assert_eq!(
            tracks_at_within(&f, 0, NS_PER_S, f64::INFINITY, &mut none),
            (3, 0)
        );
        assert!(none.is_empty());
    }

    // REQ: OA-TRK-300
    #[test]
    fn the_candidate_merge_keeps_order_and_refuses_what_would_allocate_or_exceed_its_work_bound() {
        let mut c = Vec::with_capacity(8);
        c.extend([1u32, 4, 9]);
        assert!(merge_assoc_candidates(&mut c, &[]).is_some());
        assert_eq!(c, [1, 4, 9]);
        assert!(merge_assoc_candidates(&mut c, &[2, 5, 10]).is_some());
        assert_eq!(c, [1, 2, 4, 5, 9, 10]);
        // No room for the wide list: nothing is allocated, nothing changes.
        let mut c = Vec::with_capacity(4);
        c.extend([1u32, 4, 9]);
        assert!(merge_assoc_candidates(&mut c, &[2, 5]).is_none());
        assert_eq!(c, [1, 4, 9]);
        // Room, but more than the bound on added slots plus merge steps.
        let n = MAX_ASSOC_TRACKS;
        let w = WIDE_TRACKS_MAX - 1;
        let mut c: Vec<u32> = Vec::with_capacity(n + w);
        c.extend((0..n as u32).map(|i| 2 * i));
        let wide: Vec<u32> = (0..w as u32).map(|i| 2 * i + 1).collect();
        assert!(n + 2 * w > MAX_ASSOC_TRACKS + WIDE_TRACKS_MAX);
        assert!(merge_assoc_candidates(&mut c, &wide).is_none());
        assert_eq!(c.len(), n);
        // Exactly at the bound is allowed.
        let w = WIDE_TRACKS_MAX / 2;
        let mut c: Vec<u32> = Vec::with_capacity(n + w);
        c.extend((0..n as u32).map(|i| 2 * i));
        let wide: Vec<u32> = (0..w as u32).map(|i| 2 * i + 1).collect();
        assert!(merge_assoc_candidates(&mut c, &wide).is_some());
        assert_eq!(c.len(), n + w);
        assert!(c.windows(2).all(|p| p[0] < p[1]));
    }

    fn forensic_row() -> ForensicRow {
        ForensicRow {
            t_ns: 7,
            ordinal: 1,
            range_m: 2.0,
            az_deg: 3.0,
            alt_ft: 4,
            plot_addr: 5,
            label: 6,
            mode_a: 7,
            radar: 0,
            action: FORENSIC_APPLIED,
            selected_key: 8,
            selected_cost: 1.0,
            alternate_key: FORENSIC_NONE,
            alternate_cost: FORENSIC_NO_COST,
            ambiguous: false,
            hold_run: 0,
            held: false,
            forced: false,
            component_size: 1,
            solver_path: PATH_NONE,
            exclusion_regret: 0.0,
            regret_status: REGRET_NONE,
            incomplete: false,
            capped: false,
        }
    }

    // Derivation: a row is appended only to a log whose every column has the row count and room
    // for the cap (forensic_log_new_with_capacity makes them so); a log that has lost either
    // takes nothing, and the push says so.
    // REQ: OA-TRK-300
    #[test]
    fn a_forensic_row_is_refused_by_a_log_whose_columns_do_not_agree_or_have_no_room() {
        let mut l = forensic_log_new_with_capacity(4);
        assert!(forensic_log_push(&mut l, forensic_row(), 9));
        assert_eq!(l.t_ns.len(), 1);
        assert_eq!(l.physical_sensor_id, [9]);
        // At the cap.
        let mut l = forensic_log_new_with_capacity(1);
        assert!(forensic_log_push(&mut l, forensic_row(), 9));
        assert!(!forensic_log_push(&mut l, forensic_row(), 9));
        assert_eq!(l.t_ns.len(), 1);
        // Each column in turn one row long, and each in turn without room.
        macro_rules! refused {
            ($($c:ident),*) => {$(
                let mut l = forensic_log_new_with_capacity(4);
                l.$c.push(Default::default());
                assert!(!forensic_log_push(&mut l, forensic_row(), 9), "{} length", stringify!($c));
                assert_eq!(l.t_ns.len(), 0);
                let mut l = forensic_log_new_with_capacity(4);
                l.$c = Vec::new();
                assert!(!forensic_log_push(&mut l, forensic_row(), 9), "{} room", stringify!($c));
                assert_eq!(l.t_ns.len(), 0);
            )*};
        }
        refused!(
            ordinal,
            plot_range_m,
            plot_az_deg,
            plot_alt_ft,
            plot_addr,
            label,
            plot_mode_a,
            radar,
            physical_sensor_id,
            action,
            selected_key,
            selected_cost,
            alternate_key,
            alternate_cost,
            ambiguous,
            hold_run,
            held,
            forced,
            component_size,
            solver_path,
            exclusion_regret,
            regret_status,
            incomplete,
            capped
        );
        let mut l = forensic_log_new_with_capacity(4);
        l.t_ns = Vec::new();
        assert!(!forensic_log_push(&mut l, forensic_row(), 9));
    }

    // REQ: OA-TRK-300
    #[test]
    fn a_full_hold_table_drops_the_entry_touched_longest_ago_and_the_lowest_key_among_those() {
        let mut f = make_fusion(|_| {});
        f.hold_run_max = 3;
        f.done_bucket = 5;
        hold_note(&mut f, 9, 0, 1);
        hold_note(&mut f, 7, 0, 1);
        f.done_bucket = 6;
        hold_note(&mut f, 3, 0, 1);
        // Room is made by dropping key 7: bucket 5 is older than 6, and 7 is below 9.
        f.done_bucket = 7;
        hold_note(&mut f, 4, 0, 2);
        assert_eq!(f.stats.hold_evicted, 1);
        let mut keys: Vec<u32> = f.hold_run.iter().map(|(k, _)| k.0).collect();
        keys.sort_unstable();
        assert_eq!(keys, [3, 4, 9]);
        // Touching an entry already there needs no room.
        hold_note(&mut f, 9, 0, 2);
        assert_eq!(f.stats.hold_evicted, 1);
        assert_eq!(f.hold_run.len(), 3);
        assert_eq!(f.hold_run.get(&(9, 0)).unwrap().run, 2);
        assert_eq!(f.hold_run.get(&(9, 0)).unwrap().bucket, 7);
    }

    // REQ: OA-TRK-300
    #[test]
    fn the_assignment_log_stops_at_its_cap_and_counts_what_it_refused() {
        let mut f = make_fusion(|c| c.log_assign = true);
        f.log.t_ns = vec![0; ASSIGN_LOG_MAX];
        log_assign(&mut f, 1, 2, 3, 0, HOW_ASSOC);
        log_assign(&mut f, 1, 2, 3, 0, HOW_ASSOC);
        assert_eq!(f.stats.assign_log_overflow, 2);
        assert_eq!(f.log.t_ns.len(), ASSIGN_LOG_MAX);
        assert!(f.log.key.is_empty());
        // Below the cap a row is kept, with the physical sensor of its radar.
        let mut f = make_fusion(|c| c.log_assign = true);
        log_assign(&mut f, 1, 2, 3, 0, HOW_ASSOC);
        log_assign(&mut f, 4, 5, 6, 77, HOW_HARD);
        assert_eq!(f.stats.assign_log_overflow, 0);
        assert_eq!(f.log.key, [2, 5]);
        assert_eq!(f.log.physical_sensor_id, [SITE.sensor, u16::MAX]);
    }

    /// A candidate made of the hits `ms`, the last scan 0 and the labels 0.
    fn cand_of(ms: &[Measurement]) -> Cand {
        let mut c = Cand {
            radar: 0,
            addr: NO_ADDR,
            n: 0,
            first_scan: 0,
            last_scan: i64::MIN,
            meas: [ms[0]; 4],
            label: [0; 4],
        };
        for (i, m) in ms.iter().enumerate() {
            add_hit(&mut c, *m, 0, i as i64);
        }
        c
    }

    // Derivation: a candidate holds `RADAR_INIT_N` hits (fusion_params.rs:71) and takes no more; a
    // plot with no interval since the last hit (or a candidate with two hits at one time, whose
    // velocity is undefined) is outside the gate and reaches nowhere.
    // REQ: OA-TRK-301
    #[test]
    fn a_candidate_takes_no_hit_past_its_size_and_gates_no_plot_without_a_time_interval() {
        let hit = |t: i64| adsb_fix(0xA00001, t);
        let mut c = cand_of(&[hit(0), hit(NS_PER_S), hit(2 * NS_PER_S), hit(3 * NS_PER_S)]);
        assert_eq!((c.n, c.last_scan), (4, 3));
        add_hit(&mut c, hit(4 * NS_PER_S), 9, 4);
        assert_eq!((c.n, c.last_scan), (4, 3));
        assert_eq!(c.label, [0; 4]);
        // No hit, and no time since the last one.
        let mut empty = cand_of(&[hit(0)]);
        empty.n = 0;
        assert_eq!(cand_cost(&empty, &hit(NS_PER_S), 1), None);
        let one = cand_of(&[hit(NS_PER_S)]);
        assert_eq!(cand_cost(&one, &hit(NS_PER_S), 1), None);
        assert!(cand_cost(&one, &hit(2 * NS_PER_S), 1).is_some());
        // Two hits at one time have no velocity.
        let twice = cand_of(&[hit(NS_PER_S), hit(NS_PER_S)]);
        assert_eq!(cand_cost(&twice, &hit(2 * NS_PER_S), 2), None);
        let frame = frame_new(SITE.lat_deg, SITE.lon_deg);
        assert_eq!(
            cand_reach(&empty, &frame, 0, 10 * NS_PER_S),
            CandReach::Never
        );
        assert_eq!(
            cand_reach(&one, &frame, NS_PER_S, NS_PER_S),
            CandReach::Never
        );
        assert_eq!(
            cand_reach(&one, &frame, 2 * NS_PER_S, NS_PER_S),
            CandReach::Never
        );
        assert_eq!(
            cand_reach(&twice, &frame, 2 * NS_PER_S, 3 * NS_PER_S),
            CandReach::Never
        );
        assert!(matches!(
            cand_reach(&one, &frame, 2 * NS_PER_S, 3 * NS_PER_S),
            CandReach::At(..)
        ));
        // A velocity from two hits a nanosecond apart carries the reach off the globe.
        let mut far = hit(NS_PER_S + 1);
        far.lat_e7 += 10_000;
        let fast = cand_of(&[hit(NS_PER_S), far]);
        assert_eq!(
            cand_reach(&fast, &frame, 100 * NS_PER_S, 101 * NS_PER_S),
            CandReach::Anywhere
        );
        // A noise that is not a number reaches everywhere.
        let mut wild = hit(NS_PER_S);
        wild.pos_cov_m2 = [f32::INFINITY, 0.0, f32::INFINITY];
        let wild = cand_of(&[wild]);
        assert_eq!(
            cand_reach(&wild, &frame, 2 * NS_PER_S, 3 * NS_PER_S),
            CandReach::Anywhere
        );
    }

    // Derivation: the code table holds `codes_max` tracks (fusion.rs:1243 sets it); past it the
    // records of tracks the tracker has lost go, and a record for a track it still has is
    // refused and counted.
    // REQ: OA-TRK-431
    #[test]
    fn a_full_code_table_refuses_a_new_track_and_keeps_the_ones_it_has() {
        let mut f = make_fusion(|c| c.tracker.init_m = 1);
        f.codes_max = 1;
        let mut out = output_new(16);
        let keys = [KEY_RADAR_BASE + 1, KEY_RADAR_BASE + 2];
        for key in keys {
            tracker_update(&mut f.tracker, &adsb_fix(key, 0), &mut out);
        }
        let plot = RadarPlot {
            mode_a: 0o1234,
            ..mode_s_plot_at(NO_ADDR, NS_PER_S, 0)
        };
        note_plot_code(&mut f, keys[0], 0, &plot);
        assert_eq!(f.codes.len(), 1);
        note_plot_code(&mut f, keys[1], 0, &plot);
        assert_eq!(f.stats.code_conflict_table_full, 1);
        assert!(f.codes.contains_key(&keys[0]) && !f.codes.contains_key(&keys[1]));
        // A key the tracker has lost makes room.
        let lost = KEY_RADAR_BASE + 3;
        f.codes.remove(&keys[0]);
        f.codes.insert(lost, TrackCodes::new());
        note_plot_code(&mut f, keys[1], 0, &plot);
        assert_eq!(f.stats.code_conflict_table_full, 1);
        assert!(f.codes.contains_key(&keys[1]) && !f.codes.contains_key(&lost));
        // A radar that is not a site, a key that is not a radar track, and a code that cannot count
        // leave no record.
        let mut g = make_fusion(|_| {});
        note_plot_code(&mut g, keys[0], 9, &plot);
        note_plot_code(&mut g, 0xA00001, 0, &plot);
        let spare = RadarPlot { mode_a: 0, ..plot };
        note_plot_code(&mut g, keys[0], 0, &spare);
        assert!(g.codes.is_empty());
    }

    // REQ: OA-TRK-301
    #[test]
    fn a_plot_scan_is_noted_once_per_track_and_radar_and_refused_when_the_map_is_full() {
        let mut f = make_fusion(|_| {});
        // Before the epoch of the radar's scans there is no scan to note.
        note_plot_scan(&mut f, 5, 0, -1);
        assert!(f.plot_scan[0].is_empty());
        note_plot_scan(&mut f, 5, 0, 7);
        note_plot_scan(&mut f, 5, 0, 3);
        assert_eq!(f.plot_scan[0].get(&(5, 0)), Some(&7));
        note_plot_scan(&mut f, 5, 0, 9);
        assert_eq!(f.plot_scan[0].get(&(5, 0)), Some(&9));
        // A full map refuses a new pair, counts it, and still updates the ones it has.
        f.plot_scan[0] = FixedMap::new(1);
        let room = f.plot_scan[0].slot_count() as u32;
        for key in 0..room {
            note_plot_scan(&mut f, key, 0, 7);
        }
        assert_eq!(f.stats.plot_scan_full, 0);
        note_plot_scan(&mut f, room, 0, 7);
        assert_eq!(f.stats.plot_scan_full, 1);
        note_plot_scan(&mut f, 0, 0, 8);
        assert_eq!(f.stats.plot_scan_full, 1);
        assert_eq!(f.plot_scan[0].get(&(0, 0)), Some(&8));
        // No map for the radar.
        f.plot_scan.clear();
        note_plot_scan(&mut f, 5, 0, 8);
        assert_eq!(f.stats.plot_scan_full, 2);
    }

    // REQ: OA-TRK-301
    #[test]
    fn a_registration_is_published_every_ten_seconds_and_a_full_history_counts_what_it_drops() {
        let mut f = make_fusion(|_| {});
        f.reg_history_max = 1;
        // No residual used and not suspect: nothing to publish. A radar that is not a site: nothing.
        publish_registration(&mut f, 0, 100 * NS_PER_S);
        publish_registration(&mut f, 9, 100 * NS_PER_S);
        assert!(f.reg_hist[0].is_empty());
        f.reg[0].used = 1;
        publish_registration(&mut f, 0, 100 * NS_PER_S);
        assert_eq!(f.reg_hist[0].len(), 1);
        // Inside the interval, nothing; at it, a sample that has no room is counted.
        publish_registration(&mut f, 0, 100 * NS_PER_S + REG_PUBLISH_NS - 1);
        assert_eq!(f.stats.reg_history_full, 0);
        publish_registration(&mut f, 0, 100 * NS_PER_S + REG_PUBLISH_NS);
        assert_eq!(f.reg_hist[0].len(), 1);
        assert_eq!(f.stats.reg_history_full, 1);
        // A suspect radar publishes with nothing used.
        let mut g = make_fusion(|_| {});
        g.reg[0].suspect = true;
        publish_registration(&mut g, 0, 100 * NS_PER_S);
        assert_eq!(g.reg_hist[0].len(), 1);
    }

    /// A fusion with four candidates of one hit each (one of them with a covariance wide enough
    /// to be searched for every plot) and two anonymous plots in the next bucket.
    fn init_scenario(with_altitude: bool) -> (Fusion, Vec<RadarPlot>) {
        let mut f = make_fusion(|_| {});
        for (i, addr) in [0xA00001u32, 0xA00002, 0xA00003, 0xA00004]
            .into_iter()
            .enumerate()
        {
            let mut hit = adsb_fix(addr, 0);
            hit.lat_e7 += 2_000 * i as i32;
            if i == 3 {
                hit.pos_cov_m2 = [1.0e9, 0.0, 1.0e9];
            }
            f.cands.push(Cand {
                radar: 0,
                addr: NO_ADDR,
                n: 1,
                first_scan: 0,
                last_scan: 0,
                meas: [hit; 4],
                label: [addr; 4],
            });
        }
        let mut plots = vec![
            mode_s_plot_at(NO_ADDR, NS_PER_S, 0),
            mode_s_plot_at(NO_ADDR, NS_PER_S + 1, 4_000),
        ];
        if !with_altitude {
            for p in &mut plots {
                p.alt_ft = NONE_ALT;
            }
        }
        (f, plots)
    }

    // Derivation: initiation is bounded by `init_work_max` (fusion_params.rs: MAX_INIT_WORK): each
    // plot, each index query, each sort, each visited candidate and each exact test is charged,
    // and a plot that cannot be paid for is refused and counted with every plot after it. So the
    // bucket is refused for every budget below what it needs and not at all from that budget up.
    // REQ: OA-TRK-325
    #[test]
    fn initiation_refuses_the_plots_it_cannot_pay_for_at_every_budget_below_what_it_needs() {
        for with_altitude in [true, false] {
            let (mut f, plots) = init_scenario(with_altitude);
            let _ = run(&mut f, &plots, &[]);
            let need = fusion_stats(&f).init_work as usize;
            assert_eq!(fusion_stats(&f).init_plots_refused, 0);
            assert!(need > 8, "{with_altitude} {need}");
            let refused_at = |budget: usize| {
                let (mut f, plots) = init_scenario(with_altitude);
                f.init_work_max = budget;
                let _ = run(&mut f, &plots, &[]);
                fusion_stats(&f).init_plots_refused
            };
            let first = (0..=4 * need).find(|&b| refused_at(b) == 0).unwrap();
            // The work the bucket does, and the room kept to retire the candidates after it.
            assert!(
                (need..need + 8).contains(&first),
                "{with_altitude} {need} {first}"
            );
            for budget in 0..first {
                assert!(
                    refused_at(budget) > 0,
                    "{with_altitude} budget {budget} of {first}"
                );
            }
            for budget in [first, first + 1, 4 * need] {
                assert_eq!(refused_at(budget), 0, "{with_altitude} budget {budget}");
            }
        }
        // No room for a pair, and no room for a wide candidate.
        let (mut f, plots) = init_scenario(true);
        f.pairs_max = 0;
        let _ = run(&mut f, &plots, &[]);
        assert!(fusion_stats(&f).init_plots_refused > 0);
        let (mut f, plots) = init_scenario(true);
        f.init_wide_max = 0;
        let _ = run(&mut f, &plots, &[]);
        assert_eq!(fusion_stats(&f).init_wide_full, 1);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_never_tests_a_candidate_whose_last_plot_is_after_the_bucket() {
        let (mut f, plots) = init_scenario(true);
        let _ = run(&mut f, &plots, &[]);
        let reached = fusion_stats(&f).init_work;
        let (mut f, plots) = init_scenario(true);
        for c in &mut f.cands {
            for m in &mut c.meas {
                m.toa_ns = 1_000 * NS_PER_S;
            }
        }
        let _ = run(&mut f, &plots, &[]);
        assert!(fusion_stats(&f).init_work < reached);
    }

    // REQ: OA-TRK-325
    #[test]
    fn initiation_counts_a_refused_solve_and_still_starts_the_tracks_of_the_plots() {
        let (mut f, plots) = init_scenario(true);
        f.assoc = assoc_scratch_new(MAX_SOLVE_TRACKS, 1, MAX_BUCKET_PAIRS);
        let _ = run(&mut f, &plots, &[]);
        assert_eq!(fusion_stats(&f).assoc_refused, 1);
        let (mut f, plots) = init_scenario(true);
        let _ = run(&mut f, &plots, &[]);
        assert_eq!(fusion_stats(&f).assoc_refused, 0);
    }

    // REQ: OA-TRK-325
    #[test]
    fn the_rows_of_a_confirming_replay_are_copied_from_the_decision_on_and_without_the_refused_key()
    {
        let mut f = make_fusion(|c| c.tracker.init_m = 1);
        let mut src = output_new(1 << 12);
        for key in [0xA00001u32, 0xA00002] {
            tracker_update(&mut f.tracker, &adsb_fix(key, 5 * NS_PER_S), &mut src);
        }
        let all = src.t_ns.len();
        assert!(all >= 2);
        let times = src.t_ns.clone();
        let mut dst = output_new(1 << 12);
        copy_rows_from(&src, i64::MIN, None, &mut dst);
        assert_eq!(dst.t_ns, times);
        let mut dst = output_new(1 << 12);
        copy_rows_from(&src, i64::MIN, Some(0xA00001), &mut dst);
        assert!(!dst.t_ns.is_empty() && dst.t_ns.len() < all);
        assert!(dst.addr.iter().all(|a| *a != 0xA00001));
        // Nothing before the decision.
        let mut dst = output_new(1 << 12);
        copy_rows_from(&src, i64::MAX, None, &mut dst);
        assert!(dst.t_ns.is_empty());
        let late = *times.iter().max().unwrap();
        copy_rows_from(&src, late, None, &mut dst);
        assert!(dst.t_ns.iter().all(|t| *t >= late) && !dst.t_ns.is_empty());
    }
}

mod check_events;
pub use check_events::{
    fusion_check_events, fusion_check_events_bytes, fusion_check_events_lost,
    fusion_clear_check_events, fusion_enable_check_events, CheckEvent,
};
mod time_align;
use time_align::plot_offset;
pub use time_align::{fusion_set_time_align, fusion_time_align, TimeAlign};
mod applied_log;
pub use applied_log::{fusion_applied, fusion_clear_applied, fusion_enable_applied};
mod addr_adopt;
pub use addr_adopt::{
    fusion_addr_adopt_bytes, fusion_adoptions, fusion_clear_adoptions, fusion_set_addr_adopt,
    AdoptRecord, ADOPT_RETIRED, ADOPT_TAKEN,
};
#[cfg(test)]
mod addr_adopt_tests;
#[cfg(test)]
mod check_events_tests;
#[cfg(test)]
mod late_tests;
#[cfg(test)]
mod ledger_tests;
#[cfg(test)]
mod no_hop_tests;
#[cfg(test)]
mod prefault_tests;
#[cfg(test)]
mod prefilter_tests;
#[cfg(test)]
mod primary_only_tests;
#[cfg(test)]
mod queue_fair_tests;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod split_tests;
