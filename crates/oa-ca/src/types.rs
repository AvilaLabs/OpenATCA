//! Plain data of conflict alert. Core (pure).

use alloc::vec::Vec;
use oa_safety::geom::Polygon;

/// Most volumes a configuration may name (not counting the default volume). C2: a facility's
/// reduced-minima volumes (terminal areas, parallel approaches, helicopter routes) number in the
/// tens; 32 leaves room and keeps the per-pair volume lookup bounded.
pub const MAX_VOLUMES: usize = 32;

/// [`CaTrack::flags`]: the track is coasting (no report this cycle).
pub const F_COAST: u8 = 1;
/// [`CaTrack::flags`]: the track's position is uncertain.
pub const F_UNCERTAIN: u8 = 2;
/// [`CaTrack::flags`]: the track is held by radar only (no ADS-B).
pub const F_RADAR_ONLY: u8 = 4;
/// [`CaTrack::flags`]: the identity of the track is not confirmed.
pub const F_IDENTITY_UNCONFIRMED: u8 = 8;
/// [`CaTrack::flags`] of a row the cycle holds (`ca_clamped`), never one the shell gives: the
/// row's 95 % radius was not usable or was above the cap and was held to it (OA-CA-004). A bit the
/// shell sets on a row is cleared when the row is loaded.
pub const F_R95_CLAMPED: u8 = 16;
/// [`CaTrack::flags`]: the track is not eligible for a minimum below 5 NM (OA-CA-070). Set by the
/// shell from its own record of the track; it only ever raises a pair's horizontal minimum, and
/// only one below [`FIVE_NM_M`].
pub const F_SEP_INELIGIBLE: u8 = 32;
/// [`CaTrack::flags`]: nothing but the track's own reports supports it: no flying flight plan holds
/// its address and no radar plot of the address lies within 3 NM (OA-TRK-450). Set by the shell. A
/// pair of two such tracks ranks after every other pair when the candidate table overflows, and
/// is taken in a rotation across cycles, so none waits for ever (OA-CA-073).
pub const F_UNBACKED: u8 = 64;
/// [`CaTrack::flags`] of a row the cycle holds, never one the shell gives: the grid scan did not
/// reach the track this cycle (its work ran out, or the track met its own limit). A bit the shell
/// sets on a row is cleared when the row is loaded.
pub const F_UNSCANNED: u8 = 128;
/// 3 nautical miles, metres.
pub const THREE_NM_M: f64 = 5556.0;
/// 5 nautical miles, metres: the least minimum of a pair with a track not eligible.
pub const FIVE_NM_M: f64 = 9260.0;

/// [`CaTrack::ground`]: the tracker does not say.
pub const GROUND_UNKNOWN: u8 = 0;
/// [`CaTrack::ground`]: airborne.
pub const AIRBORNE: u8 = 1;
/// [`CaTrack::ground`]: on the ground.
pub const ON_GROUND: u8 = 2;

/// [`Alert::flags`]: an altitude was unknown on either track at some cycle of the alert (the
/// test was horizontal only, M5 rule 4).
pub const AF_ALT_UNKNOWN: u16 = 1;
/// [`Alert::flags`]: either track was coasting.
pub const AF_COAST: u16 = 2;
/// [`Alert::flags`]: either track was uncertain.
pub const AF_UNCERTAIN: u16 = 4;
/// [`Alert::flags`]: either track was radar only.
pub const AF_RADAR_ONLY: u16 = 8;
/// [`Alert::flags`]: either track's identity was unconfirmed.
pub const AF_IDENTITY_UNCONFIRMED: u16 = 16;
/// [`Alert::flags`]: either aircraft was on the ground.
pub const AF_ONE_GROUND: u16 = 32;
/// [`Alert::flags`]: a vertical rate was unknown on either track (the pair was tested horizontally only).
pub const AF_RATE_UNKNOWN: u16 = 64;
/// The current alert instance is intentionally hidden by an explicit suppression or inhibition.
/// Unlike diagnostic flags, this bit follows the current state and is cleared when suppression ends.
pub const AF_SUPPRESSED: u16 = 128;
/// Set only on a finished alert-log entry when either endpoint's explicit ground report ended it.
pub const AF_GROUND_CLOSED: u16 = 256;
/// Set only on a finished alert-log entry that a change of key ended: the alert lay between the
/// old and the new key of one aircraft, which a radar-only track and its address track turned out
/// to be (OA-CA-072).
pub const AF_SAME_AIRCRAFT: u16 = 512;

/// The vertical limit is widened by this for each aircraft of a pair whose track is coasting or
/// uncertain, feet: its altitude is then older or less sure than a reported one (M5 rule 4,
/// "a poor track widens the alert, never hides it"). A named constant of this crate, not an
/// adaptation value of any facility; the horizontal limit is widened by each track's own 95 %
/// radius instead.
pub const COAST_V_ALLOWANCE_FT: f64 = 100.0;

/// The bound on the vertical rate of an aircraft whose rate is unknown, feet per minute, for a
/// configuration that has no adaptation of its own (OA-CA-064): above the 99.99th percentile
/// (9,300) of the rate of altitude change between consecutive reports 4 to 20 s apart on the 17
/// November 2026 public hour, measured by `regional-nuisance` (run 47627488872). A default, not a
/// limit of the data ([`MAX_ABS_VRATE_FPM`]).
pub const DEFAULT_VRATE_BOUND_FPM: f64 = 10_000.0;

/// The least [`CaConfig::vrate_bound_fpm`] accepted: at the greatest age ([`ALT_AGE_UNKNOWN_DS`],
/// 6,553.5 s) it moves an altitude 2,000/60 x 6,553.5 = 218,450 ft, more than the 200,000 ft
/// between the two ends of [`MAX_ABS_ALT_FT`], so an unknown age tests no pair vertically.
pub const MIN_VRATE_BOUND_FPM: f64 = 2_000.0;

/// [`CaTrack::alt_age_ds`] of a track whose altitude time is not known: the greatest age, which
/// gives the widest span (an unknown-rate pair is then tested horizontally only, as without the
/// bound).
pub const ALT_AGE_UNKNOWN_DS: u16 = u16::MAX;

/// Largest altitude magnitude a row may carry, feet; a row beyond it is refused as bad. A
/// data-sanity bound, so that the vertical solver's stated bounds hold.
pub const MAX_ABS_ALT_FT: f64 = 1.0e5;
/// Largest vertical rate magnitude a row may carry, feet per minute (a data-sanity bound).
pub const MAX_ABS_VRATE_FPM: f64 = 6.0e4;

/// One track's state at a cycle, as given by the shell from the tracker's row.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct CaTrack {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub addr: u32,
    /// True east and north velocity, metres per second.
    pub vel_east_mps: f32,
    pub vel_north_mps: f32,
    /// 95 % horizontal position radius from the tracker's covariance, metres.
    pub r95_m: f32,
    /// Barometric altitude, feet; NaN when the track has none.
    pub alt_ft: f32,
    /// Vertical rate, feet per minute; NaN when the track has none.
    pub vrate_fpm: f32,
    /// [`F_COAST`], [`F_UNCERTAIN`], [`F_RADAR_ONLY`], [`F_IDENTITY_UNCONFIRMED`] (and, in the rows the
    /// cycle holds, [`F_R95_CLAMPED`]).
    pub flags: u8,
    /// [`GROUND_UNKNOWN`], [`AIRBORNE`] or [`ON_GROUND`].
    pub ground: u8,
    /// Age of the track's newest report at the cycle, tenths of a second, held at 65,535: how long
    /// the altitude may have gone without a report (OA-CA-064). Zero when the track is fresh.
    pub alt_age_ds: u16,
    /// The bound on this track's vertical rate while it is unknown, feet per minute (OA-CA-064);
    /// zero for the configuration's [`CaConfig::vrate_bound_fpm`]. The shell raises it for an
    /// aircraft whose own report gave a faster rate than the default. While the track has a
    /// reported rate ([`CaTrack::report_rate_q4`]) it is instead what the shell allows for the
    /// age of that report, added to the margin round the rate (OA-CA-065).
    pub bound_fpm: u16,
    /// The newest vertical rate the aircraft itself reported, at most 10 s before the cycle, in
    /// steps of 4 feet per minute; [`NO_REPORT_RATE`] when it has none that fresh (OA-CA-065). Read
    /// only while the track's own rate is unknown.
    pub report_rate_q4: i16,
    /// The tracker's own vertical rate while the shell does not call it known but its standard
    /// deviation is within what it trusts for a range, in steps of 4 feet per minute
    /// ([`TRACKER_RANGE_STEP_FPM`]); read only with [`CaTrack::tracker_half_q4`] not zero and the
    /// track's own rate unknown (OA-CA-087).
    pub tracker_rate_q4: i16,
    /// The half-width of the range round [`CaTrack::tracker_rate_q4`], in the same steps:
    /// [`NO_TRACKER_RANGE`] when the shell gives none.
    pub tracker_half_q4: u16,
    /// When the track, flown straight, will be out of the range in which it may have a horizontal minimum
    /// below 5 NM, tenths of a second from now (OA-CA-089); [`NO_RANGE_END`] when it will not be in the
    /// look-ahead, or has no such minimum now ([`F_SEP_INELIGIBLE`]).
    pub range_ends_ds: u16,
    /// The aircraft's center states an equipment suffix with no RVSM (OA-CA-008). False also when
    /// nothing is stated.
    pub no_rvsm: bool,
}

impl CaTrack {
    /// A track of which nothing is known but what the caller sets: at 0 N 0 E, still, with no altitude and
    /// no rate or range of one.
    pub const BARE: Self = Self {
        lat_deg: 0.0,
        lon_deg: 0.0,
        addr: 0,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 0.0,
        alt_ft: f32::NAN,
        vrate_fpm: f32::NAN,
        flags: 0,
        ground: GROUND_UNKNOWN,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: NO_TRACKER_RANGE,
        range_ends_ds: NO_RANGE_END,
        no_rvsm: false,
    };
}

/// [`CaTrack::report_rate_q4`] of a track with no fresh reported rate.
pub const NO_REPORT_RATE: i16 = i16::MIN;
/// [`CaTrack::tracker_half_q4`] of a track with no range round the tracker's rate.
pub const NO_TRACKER_RANGE: u16 = 0;
/// [`CaTrack::range_ends_ds`] of a track that stays in range.
pub const NO_RANGE_END: u16 = 0;
/// The step of [`CaTrack::tracker_rate_q4`] and [`CaTrack::tracker_half_q4`], feet per minute.
pub const TRACKER_RANGE_STEP_FPM: f64 = 4.0;
// Budget: one per live track per cycle, copied and sorted every cycle. 56 bytes since OA-CA-087
// added the tracker's range (4 bytes and 4 of padding; it was 48); `range_ends_ds` is 2 of the padding
// and `no_rvsm` 1.
const _: () = assert!(core::mem::size_of::<CaTrack>() == 56);

/// Where a volume is.
// A7.2: cold struct (adaptation), size guard waived. The polygon is held inline so that the
// configuration stays `Copy` and allocates nothing (C1); there are at most `MAX_VOLUMES` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum Area {
    /// A box in latitude and longitude, 1e-7 degree, edges included. It must not cross the
    /// antimeridian (a volume that does is two boxes).
    Box {
        lat_min_e7: i32,
        lat_max_e7: i32,
        lon_min_e7: i32,
        lon_max_e7: i32,
    },
    /// A polygon of `oa-safety` (a point on its edge is outside it).
    Polygon(Polygon),
}

/// An alerting volume: where it is, the altitude band it covers (feet, both ends included) and
/// the minima inside it. Adaptation data: nothing here has a default.
// A7.2: cold struct (adaptation), size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    pub area: Area,
    pub alt_lo_ft: i32,
    pub alt_hi_ft: i32,
    /// Horizontal minimum, metres.
    pub h_m: f64,
    /// Vertical minimum, feet.
    pub v_ft: f64,
}

/// The settings of conflict alert. Every value is the caller's (no defaults, M5: no safety value
/// is chosen by the core). A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaConfig {
    /// Tracks per cycle (capacity of every per-track table).
    pub max_tracks: usize,
    /// Open alerts at once.
    pub max_open: usize,
    /// Pairs kept between the grid scan and the evaluation in one cycle.
    pub max_candidates: usize,
    /// Look-ahead, nanoseconds.
    pub look_ahead_ns: i64,
    /// An alert whose pair has been out of conflict this long ends, nanoseconds.
    pub hysteresis_ns: i64,
    /// The most a track whose altitude is known and whose vertical rate is not may move toward
    /// the other aircraft, feet per minute, either way: the pair is tested vertically against
    /// this bound (OA-CA-064) instead of horizontally only. Adaptation data, below
    /// [`MAX_ABS_VRATE_FPM`], which only bounds what a report may carry, and at least
    /// [`MIN_VRATE_BOUND_FPM`].
    pub vrate_bound_fpm: f64,
    /// Grid work per cycle: band steps, searches for the first track of a run of cells, and tracks
    /// visited in a cell.
    pub work_budget: u64,
    /// Exact pair evaluations per cycle.
    pub eval_budget: usize,
    /// A row faster than this, metres per second, is refused as bad.
    pub max_speed_mps: f64,
    /// A track's 95 % radius is held to this, metres (a row without a usable radius takes it).
    pub r95_cap_m: f64,
    /// Height of a band of the candidate grid, metres.
    pub grid_band_m: f64,
    /// The volume of a pair outside every volume of the list.
    pub default_volume: Volume,
    /// The volumes, tried in order; `n_volumes` of them are used.
    pub volumes: [Volume; MAX_VOLUMES],
    pub n_volumes: usize,
    /// These are the built-in synthetic development settings, not an issued preset: the
    /// eligibility rule for a minimum below 5 NM does not apply to them (OA-CA-070). Only the
    /// host that builds those settings sets it, and applying a preset clears it; it is never
    /// read from a minimum, and every other configuration leaves it false.
    pub development_settings: bool,
}

/// One alert: one pair in conflict, from its first cycle to its last.
#[derive(Clone, Copy, PartialEq)]
#[repr(C)]
pub struct Alert {
    pub addr_a: u32,
    pub addr_b: u32,
    /// First cycle in conflict, Unix ns.
    pub start_ns: i64,
    /// Last cycle in conflict (or kept alive unevaluated), Unix ns.
    pub end_ns: i64,
    /// The cycle of the most urgent prediction (smallest time to loss, then smallest predicted
    /// horizontal miss; the first if equal), Unix ns.
    pub peak_ns: i64,
    /// Time to loss at the first cycle, and at the peak, seconds (zero: current).
    pub ttl_first_s: f32,
    pub ttl_peak_s: f32,
    /// Horizontal separation at the peak cycle, metres, and the predicted horizontal miss then.
    pub h_now_peak_m: f32,
    pub h_miss_peak_m: f32,
    /// Smallest predicted horizontal miss over every cycle of the alert, metres.
    pub min_h_miss_m: f32,
    /// Smallest predicted vertical miss over every cycle with a known altitude, feet; NaN if none.
    pub min_v_miss_ft: f32,
    /// The effective limits at the peak cycle: horizontal metres, vertical feet (NaN if the
    /// altitude was unknown).
    pub h_eff_m: f32,
    pub v_eff_ft: f32,
    /// Mean of the two altitudes at the peak cycle, feet; NaN if either was unknown.
    pub alt_ft: f32,
    /// Midpoint of the two positions at the peak cycle, 1e-7 degree.
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Cycles in conflict; of them, current ones; and cycles kept alive without being evaluated.
    pub ticks_conflict: u32,
    pub ticks_current: u32,
    pub ticks_unevaluated: u32,
    /// Diagnostic [`AF_`] bits seen during the alert plus current suppression or final-log close
    /// reason.
    pub flags: u16,
    /// 1 if either aircraft was on the ground at the peak cycle, else 0.
    pub ground_either: u8,
    /// How long by the last cycle in conflict the pair has been in conflict by the minima of a later place
    /// only (OA-CA-070), tenths of a second: 0 when it was by those of now, 255 when it never was.
    pub later_ds: u8,
    /// Whether an area inhibit hid the alert, and since when none does (OA-CA-035): 0 until one first
    /// hides it, 1 while one does, and from then on, while it is shown, the second (Unix, plus 2)
    /// of the last cycle no area held the pair.
    pub area_shown: u32,
}
// Budget: one per open alert, searched every evaluated pair. The last two fields are in what was padding.
const _: () = assert!(core::mem::size_of::<Alert>() == 96);

/// Every field by name, as a derive prints them, but `later_ds` only where it is not 0 and `area_shown` only once
/// an area inhibit has hidden the alert: the text of every other alert, and each digest recorded over it, is
/// what it was before the fields were.
impl core::fmt::Debug for Alert {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Self {
            addr_a,
            addr_b,
            start_ns,
            end_ns,
            peak_ns,
            ttl_first_s,
            ttl_peak_s,
            h_now_peak_m,
            h_miss_peak_m,
            min_h_miss_m,
            min_v_miss_ft,
            h_eff_m,
            v_eff_ft,
            alt_ft,
            lat_e7,
            lon_e7,
            ticks_conflict,
            ticks_current,
            ticks_unevaluated,
            flags,
            ground_either,
            later_ds,
            area_shown,
        } = self;
        let mut out = f.debug_struct("Alert");
        out.field("addr_a", addr_a)
            .field("addr_b", addr_b)
            .field("start_ns", start_ns)
            .field("end_ns", end_ns)
            .field("peak_ns", peak_ns)
            .field("ttl_first_s", ttl_first_s)
            .field("ttl_peak_s", ttl_peak_s)
            .field("h_now_peak_m", h_now_peak_m)
            .field("h_miss_peak_m", h_miss_peak_m)
            .field("min_h_miss_m", min_h_miss_m)
            .field("min_v_miss_ft", min_v_miss_ft)
            .field("h_eff_m", h_eff_m)
            .field("v_eff_ft", v_eff_ft)
            .field("alt_ft", alt_ft)
            .field("lat_e7", lat_e7)
            .field("lon_e7", lon_e7)
            .field("ticks_conflict", ticks_conflict)
            .field("ticks_current", ticks_current)
            .field("ticks_unevaluated", ticks_unevaluated)
            .field("flags", flags)
            .field("ground_either", ground_either);
        if *later_ds != 0 {
            out.field("later_ds", later_ds);
        }
        if *area_shown != 0 {
            out.field("area_shown", area_shown);
        }
        out.finish()
    }
}

/// A track that had a known altitude and has lost it (M5 rule 4), raised once per loss.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct AltLost {
    pub t_ns: i64,
    pub addr: u32,
    /// The last known altitude, feet.
    pub last_alt_ft: f32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub flags: u8,
    pub ground: u8,
}
// Budget: one per altitude loss; a log entry.
const _: () = assert!(core::mem::size_of::<AltLost>() == 32);

/// The finished alerts of a run of cycles, bounded: a push past the capacity is counted in
/// `overflow` and the alert is lost (RULESET C2). The consumer clears it after reading.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlertLog {
    pub capacity: usize,
    pub overflow: u64,
    pub items: Vec<Alert>,
}

/// The altitude-loss events of a run of cycles, bounded like [`AlertLog`].
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventLog {
    pub capacity: usize,
    pub overflow: u64,
    pub items: Vec<AltLost>,
}

/// What one cycle did, and (as the totals) what a run did. Every shortfall is a count here (M5
/// rule 5). A7.2: cold struct, size guard waived.
// A7.1: add six overlapping rejection-reason totals (48 bytes, 272 -> 320) so a bad row remains
// one rejected row while reports can identify every failed validation predicate without samples.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct CycleStats {
    pub cycles: u64,
    /// A cycle refused because its time was not after the previous cycle's.
    pub out_of_order: u64,
    pub tracks: u64,
    /// Rows with a position that is not a coordinate, a velocity, altitude or rate that is not
    /// finite (altitude and rate: NaN is unknown) or beyond the data-sanity bounds.
    pub rows_bad: u64,
    /// Overlapping subsets of `rows_bad`: rows failing each predicate, not additional row losses.
    pub rows_bad_lat: u64,
    pub rows_bad_lon: u64,
    pub rows_bad_velocity_component: u64,
    pub rows_bad_speed: u64,
    pub rows_bad_altitude: u64,
    pub rows_bad_vrate: u64,
    /// Rows sharing an address with another row of the cycle (all of them are left out).
    pub rows_duplicate: u64,
    /// Rows past the track capacity.
    pub rows_over_capacity: u64,
    /// Rows above 85 degrees of latitude. They are evaluated, but the cell search is not shown to
    /// find every pair there, so they degrade the net (see the crate documentation).
    pub rows_high_lat: u64,
    /// Rows whose 95 % radius was not finite, negative or above the cap, and was held to the cap.
    pub r95_clamped: u64,
    pub grid_work: u64,
    /// Tracks the grid scan did not reach before its budget ran out.
    pub tracks_unscanned: u64,
    /// Pairs the grid tested by the chord, not the flat test, because the flat test's validity
    /// (for the pair's own radius and latitudes) did not hold. Not a shortfall: the chord test
    /// has no latitude limit.
    pub pairs_chord: u64,
    /// Pairs the grid found inside the radius and the altitude test: every one, before the
    /// table-full test. `evaluated + not_evaluated == candidates`.
    pub candidates: u64,
    /// Pairs the grid skipped because both altitudes and rates were known and they cannot come
    /// within the vertical limit inside the look-ahead.
    pub pairs_skipped_vertical: u64,
    /// Of `not_evaluated`: candidates that did not fit the candidate table.
    pub candidates_dropped: u64,
    pub evaluated: u64,
    /// Candidates not evaluated: those beyond the evaluation budget (the largest current
    /// separations), those that did not fit the candidate table (the largest, see
    /// `max_candidates`) and those whose projection failed.
    pub not_evaluated: u64,
    /// Of `not_evaluated`: pairs whose projection or velocity conversion failed.
    pub eval_failed: u64,
    /// Evaluated pairs whose look-ahead was walked for a loss by the minima of a later place (OA-CA-070), the
    /// walks of them that ran out of parts and went on in steps, and the work of all, against `ahead::WORK_MAX`.
    pub ahead_pairs: u64,
    pub ahead_stepped: u64,
    pub ahead_work: u64,
    /// Evaluated pairs judged by the minima of where they are now only, because the work of the cycle for
    /// later places was done.
    pub not_looked_ahead: u64,
    /// Candidate pairs left out because either endpoint was explicitly on the ground.
    pub ground_excluded: u64,
    /// Evaluated pairs found farther apart than they can close in the look-ahead.
    pub beyond_reach: u64,
    /// Evaluated pairs tested horizontally only (an altitude unknown).
    pub alt_unknown_pairs: u64,
    /// Pair cycles in conflict.
    pub in_conflict: u64,
    /// Pair cycles hidden by an explicit pair/group control or area inhibition.
    pub suppressed: u64,
    /// Of `in_conflict`: pair cycles of two aircraft the shell named untracked ([`crate::ca_set_untracked`]:
    /// both on Mode A code 1200 with no flight plan), which raise no alert (OA-CA-078). Not a shortfall.
    pub untracked_pairs: u64,
    /// Suppression audit entries that did not fit; suppression still applied and the net degrades.
    pub suppressions_dropped: u64,
    /// Explicit-control lookups refused for an insufficient work budget.
    pub control_lookup_refused: u64,
    pub opened: u64,
    pub closed: u64,
    /// Of `closed`, alerts retired because at least one endpoint was explicitly on the ground.
    pub ground_closed: u64,
    /// Alerts not opened because the open table was full.
    pub open_dropped: u64,
    /// Alerts finished early to make room for a pair that entered conflict while the open table was full:
    /// held ones (out of conflict, inside the hold), which are not a shortfall, and ones there for a later
    /// place only, which are counted in `open_dropped` too. Counted in `closed`.
    pub open_evicted: u64,
    /// Altitude losses raised; and those the event log could not hold.
    pub alt_lost: u64,
    pub alt_lost_dropped: u64,
    /// Finished alerts the alert log could not hold.
    pub alerts_dropped: u64,
    /// Reports to the net state table that it refused.
    pub net_refused: u64,
    /// Evaluated pairs with both altitudes known and a rate unknown, tested horizontally only.
    pub rate_unknown_pairs: u64,
    /// Rows the caller says were lost before they reached this cycle (a table that overflowed, a
    /// row with a column missing): see [`crate::ca_note_lost_input`].
    pub rows_lost_upstream: u64,
    /// Of `alerts_dropped`: alerts ended by [`crate::ca_finish`], after the last report.
    pub finish_dropped: u64,
    /// At least one lifetime counter saturated while aggregating cycles or upstream loss.
    /// Counts remain at `u64::MAX`; consumers must treat the totals as incomplete.
    pub count_overflow: bool,
}

/// Prints the named fields as a derive does, and those of the look-ahead by later places only once a pair was
/// looked ahead for or could not be: the text of every other cycle, and each digest recorded over it, is what
/// it was before those were counted.
impl core::fmt::Debug for CycleStats {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Self {
            cycles,
            out_of_order,
            tracks,
            rows_bad,
            rows_bad_lat,
            rows_bad_lon,
            rows_bad_velocity_component,
            rows_bad_speed,
            rows_bad_altitude,
            rows_bad_vrate,
            rows_duplicate,
            rows_over_capacity,
            rows_high_lat,
            r95_clamped,
            grid_work,
            tracks_unscanned,
            pairs_chord,
            candidates,
            pairs_skipped_vertical,
            candidates_dropped,
            evaluated,
            not_evaluated,
            eval_failed,
            ahead_pairs,
            ahead_stepped,
            ahead_work,
            not_looked_ahead,
            ground_excluded,
            beyond_reach,
            alt_unknown_pairs,
            in_conflict,
            suppressed,
            untracked_pairs,
            suppressions_dropped,
            control_lookup_refused,
            opened,
            closed,
            ground_closed,
            open_dropped,
            open_evicted,
            alt_lost,
            alt_lost_dropped,
            alerts_dropped,
            net_refused,
            rate_unknown_pairs,
            rows_lost_upstream,
            finish_dropped,
            count_overflow,
        } = self;
        let counts = [
            ("cycles", cycles),
            ("out_of_order", out_of_order),
            ("tracks", tracks),
            ("rows_bad", rows_bad),
            ("rows_bad_lat", rows_bad_lat),
            ("rows_bad_lon", rows_bad_lon),
            ("rows_bad_velocity_component", rows_bad_velocity_component),
            ("rows_bad_speed", rows_bad_speed),
            ("rows_bad_altitude", rows_bad_altitude),
            ("rows_bad_vrate", rows_bad_vrate),
            ("rows_duplicate", rows_duplicate),
            ("rows_over_capacity", rows_over_capacity),
            ("rows_high_lat", rows_high_lat),
            ("r95_clamped", r95_clamped),
            ("grid_work", grid_work),
            ("tracks_unscanned", tracks_unscanned),
            ("pairs_chord", pairs_chord),
            ("candidates", candidates),
            ("pairs_skipped_vertical", pairs_skipped_vertical),
            ("candidates_dropped", candidates_dropped),
            ("evaluated", evaluated),
            ("not_evaluated", not_evaluated),
            ("eval_failed", eval_failed),
            ("ground_excluded", ground_excluded),
            ("beyond_reach", beyond_reach),
            ("alt_unknown_pairs", alt_unknown_pairs),
            ("in_conflict", in_conflict),
            ("suppressed", suppressed),
            ("untracked_pairs", untracked_pairs),
            ("suppressions_dropped", suppressions_dropped),
            ("control_lookup_refused", control_lookup_refused),
            ("opened", opened),
            ("closed", closed),
            ("ground_closed", ground_closed),
            ("open_dropped", open_dropped),
            ("open_evicted", open_evicted),
            ("alt_lost", alt_lost),
            ("alt_lost_dropped", alt_lost_dropped),
            ("alerts_dropped", alerts_dropped),
            ("net_refused", net_refused),
            ("rate_unknown_pairs", rate_unknown_pairs),
            ("rows_lost_upstream", rows_lost_upstream),
            ("finish_dropped", finish_dropped),
        ];
        let mut out = f.debug_struct("CycleStats");
        for (name, count) in counts {
            out.field(name, count);
        }
        out.field("count_overflow", count_overflow);
        if *ahead_work != 0 || *not_looked_ahead != 0 {
            out.field("ahead_pairs", ahead_pairs)
                .field("ahead_stepped", ahead_stepped)
                .field("ahead_work", ahead_work)
                .field("not_looked_ahead", not_looked_ahead);
        }
        out.finish()
    }
}

// A7.1: add one explicit aggregate-overflow flag (8 bytes including alignment, 320 -> 328) so
// lifetime counter saturation cannot be reported as a complete run. The per-cycle ground-close
// count adds another eight bytes to this bounded aggregate, the untracked-pair count eight more, and the
// four counts of the look-ahead by later places 32 more.
const _: () = assert!(core::mem::size_of::<CycleStats>() == 384);
