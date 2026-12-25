//! Conflict-probe cycle over the active flight table (shell, A8; OA-REG-073).
//!
//! The session runs this on a fixed cycle: every `PROBE_CYCLE_FRAMES` frames, which at the
//! session's one-second frame cadence is one cycle per 4.8-second sensor scan period, rounded up
//! to whole frames. The cycle is keyed to the frame sequence, never to a clock, so a replay
//! repeats it exactly. Each cycle probes every active flight against each special-use volume and
//! against the other active flights, and publishes one aircraft-list row per active flight.
//!
//! Work is bounded by the named constants below. Pairs are first screened by a conservative box
//! test (horizontal box plus altitude band over the whole horizon); a pair whose boxes cannot
//! come within the probe's reach is counted as prefiltered and not probed. A flight that cannot
//! be probed is counted with its reason and listed, never dropped. A volume whose schedule is
//! unknown is never read as inactive: a flight whose path enters it carries an entry marked
//! schedule unknown, and every other airspace refusal on a flight's path is listed with its
//! reason (RULESET S1).
//!
//! The separation values are the probe's development values (5 NM, 1,000 ft), the vertical one
//! raised to that of conflict alert's volumes. They are not an operational claim.

use crate::conflict_probe::{
    probe_sampled_pair_counting_skips, probe_sua_bands, sample_active_trajectory_into,
    ConflictProbeScratch, RouteLegs, SampledFlight, SuaRefusal, SuaStatus, EMPTY_PROBE_TRAJECTORY,
    EMPTY_ROUTE_LEGS,
};
use crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS;
use crate::probe_grid::ProbeGrid;
use crate::probe_segments::{
    aside_of, provably_clear, segments_of, widen_for_minima, FlightSegments, EMPTY_SEGMENTS,
};
use crate::route;
use crate::runtime::FlightEvidence;
use crate::surveillance::ObservedTrack;
use oa_airspace::core::conflict_probe::SUA_HORIZON_MS;
use oa_airspace::core::geom::{boundary_area, Area};
use oa_airspace::core::model::{self, Model};
use oa_ca::probe::{
    ProbeStatus, ProbeTrajectory, PROBE_HORIZONTAL_M, PROBE_MAX_SAMPLES, PROBE_VERTICAL_FT,
};
use oa_ca::probe_minima::ProbeMinima;
use oa_flight::trajectory as t;
use std::{cmp::Ordering, collections::BTreeMap, collections::BTreeSet, collections::BinaryHeap};
pub(crate) mod state;

/// A probe cycle runs on every frame whose sequence is a multiple of this. Frames come at the
/// one-second cadence and the track feed reports about every 4.8 s, so five frames is one cycle
/// per sensor scan: a faster cycle would re-probe unchanged tracks.
pub const PROBE_CYCLE_FRAMES: u64 = 5;
/// Most active flights the probe takes: the session's own flight-table ceiling. The session
/// refuses a flight beyond its own capacity before the probe sees it, so a flight is over
/// capacity for the probe only when it is over capacity for the session.
pub const MAX_PROBE_FLIGHTS: usize = MAX_OFFLINE_DRIVER_FLIGHTS;
/// Most samples one pair's common timeline holds: the probe's own limit (the 30-second grid plus
/// 256 route vertices from each flight).
const WORST_PAIR_SAMPLES: u64 = PROBE_MAX_SAMPLES as u64;
/// Worst measured cost of one full pair evaluation (`probe_sampled_pair`), microseconds, in the
/// optimized profile on the development laptop: two flights that each file 255 route vertices
/// inside the 20-minute horizon, so the pair's timeline holds 551 samples. Measured at 3.5 ms by
/// `measure_pair_cost` (the flights' predictor work is done once per flight, not per pair; what
/// remains is the probe's three geodesic solves per timeline segment); 3,600 us is taken. The
/// probe skips a segment the two flights cannot be close in (`oa_ca::probe_bound`), but these two
/// fly 220 m apart for the whole horizon, so no segment can be skipped: skipping lowers the typical
/// pair's cost, never this worst case, and the worst case is what the budget below is derived from.
const WORST_PAIR_COST_US: u64 = 3_600;
/// Cost of one segment solve (and the sample around it), microseconds: the worst pair's cost over
/// its segments, rounded up. The pair's timeline holds at most 553 samples, so 3,600 us over 553 is
/// 6.5 us, taken as 7.
const SOLVE_COST_US: u64 = WORST_PAIR_COST_US.div_ceil(WORST_PAIR_SAMPLES);
/// The cost estimate is doubled for margin: other machines and the shared 4-core budget.
const SOLVE_COST_MARGIN: u64 = 2;
/// Core time one probe cycle may spend on full pair evaluations: one core-second.
const PAIR_WORK_BUDGET_US: u64 = 1_000_000;
/// Samples every sampled flight holds (the 30-second grid), so the least a pair's timeline holds.
const MIN_PAIR_SAMPLES: usize = t::PROFILE_UNIFORM_SAMPLES;
/// Work units one solved segment costs: the whole of the worst pair's per-segment cost.
const SOLVE_UNITS: u64 = 4;
/// Work units one skipped segment costs: a quarter of a solve. Measured at 0.3 us for the skip and
/// about 0.8 us for the segment's share of merging the two timelines, so 1.1 us against the
/// quarter's 1.75 us (7 us / 4): the charge is above the cost.
const SKIPPED_UNITS: u64 = 1;
/// Most segment solves one probe cycle may charge.
/// Derivation: 1,000,000 us of core time divided by (7 us per solved segment x 2 margin) = 71,428
/// solves, where 7 us is the worst measured pair's 3,600 us over its 553-sample limit, rounded up.
/// The worst pair (553 segments, two flights 220 m apart for the whole horizon, none skippable)
/// charges 553 solves, so 129 of them fit in a cycle, as before; skipping does not lower this
/// worst case, so the total worst-case work is unchanged. A pair is admitted only when its worst
/// case (every segment of its timeline solved) still fits what the cycle has already charged, so a
/// cycle cannot overrun. A pair that skipped segments is charged what it did (a skipped segment
/// costs a quarter of a solve), and the difference goes to the pairs after it. Pairs are
/// evaluated closest first; the first one that does not fit and all after it are counted and
/// listed on their flights (`pairs_deferred`). The once-per-flight sampling and the bucket scan
/// are outside this budget and are bounded by the flight table (see the measured cycle times).
pub const MAX_PROBE_SOLVES_PER_CYCLE: usize =
    (PAIR_WORK_BUDGET_US / (SOLVE_COST_US * SOLVE_COST_MARGIN)) as usize;
/// Most special-use volumes the session holds. A centre's own set is some tens; one flight is
/// tested against each volume whose box its path box meets.
pub const MAX_PROBE_SUA_VOLUMES: usize = 1_024;
/// Development separation values, the probe's own; not facility minima.
pub const PROBE_DEVELOPMENT_HORIZONTAL_M: f64 = PROBE_HORIZONTAL_M;
pub const PROBE_DEVELOPMENT_VERTICAL_FT: f64 = PROBE_VERTICAL_FT;
/// Floor used for a special-use floor given as the ground: below every land surface on Earth
/// (the Dead Sea shore is about -1,410 ft), so no flight below the volume is excluded.
pub const SUA_SURFACE_FLOOR_MSL_FT: i32 = -2_000;
/// Ceiling used for an unlimited special-use ceiling: above any flight.
pub const SUA_UNLIMITED_CEILING_MSL_FT: i32 = 100_000;

/// Reach of the pair prefilter: the probe's horizontal and vertical values with a tenth added
/// (the probe measures in a local projection) and a fixed margin for the bulge of a geodesic
/// between two samples and the rounding of the integer reach. A larger vertical minimum is in the
/// flights' boxes ([`widen_for_minima`]).
pub(crate) const PREFILTER_REACH_M: i64 = (PROBE_HORIZONTAL_M * 1.1) as i64 + 1_000 + 1;
pub(crate) const PREFILTER_REACH_FT: i64 = (PROBE_VERTICAL_FT * 1.1) as i64 + 100 + 1;
/// A box this close to a pole or to the antimeridian is never prefiltered.
const PREFILTER_MAX_LAT_E7: i64 = 800_000_000;
const PREFILTER_MAX_LON_E7: i64 = 1_790_000_000;
/// Margin, degrees, added to a flight's box before it is tested against a volume's box.
const SUA_BOX_MARGIN_DEG: f64 = oa_airspace::core::conflict_probe::SUA_BOX_MARGIN_DEG;

/// When a special-use volume is active. The schedule itself comes from outside the session; an
/// unknown schedule is never read as inactive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuaSchedule {
    Unknown,
    Inactive,
    /// Active for the whole probe horizon.
    Continuous,
    /// Active between two absolute Unix milliseconds.
    Window {
        start_ms: i64,
        end_ms: i64,
    },
}

/// Who gave a volume's schedule: the source's time code, or a controller's status for its area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuaBasis {
    Source,
    Controller,
}

/// One special-use volume with its altitude band (MSL feet) and schedule. A7.2: cold shell value.
#[derive(Clone, Debug)]
pub struct SuaVolume {
    pub designation: String,
    pub area: Area,
    pub floor_msl_ft: i32,
    pub ceiling_msl_ft: i32,
    /// The limits the source gives above the ground; `floor_msl_ft` or `ceiling_msl_ft` is then
    /// unknown, and the interval of MSL feet is taken from the terrain under the volume.
    pub agl: AglLimits,
    /// The schedule the source gives (the time code, or the caller's data); the controller's
    /// status, when there is one, is applied over it at each cycle (`schedule_at`) and never
    /// replaces it.
    pub schedule: SuaSchedule,
    /// The area name the controllers' status is set under, when the designation can be one.
    pub sua_id: Option<crate::sua::SuaId>,
    /// The status the controller holds for the volume's area, when one was set (by the area file
    /// or by a command). Without one the source's schedule stands.
    pub controller: Option<crate::sua::SuaStatus>,
}

/// The limits of a volume the source gives in feet above the ground, and the terrain they are set
/// on. A7.2: cold value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AglLimits {
    pub floor_ft: Option<i32>,
    pub ceiling_ft: Option<i32>,
    /// The lowest and highest terrain, feet MSL, under the volume's box widened by the margin;
    /// `None` while no terrain is loaded and where a cell of the box has none.
    pub terrain_ft: Option<(i32, i32)>,
}

impl AglLimits {
    /// The interval of MSL feet of a limit of `feet` above the ground, or the unknown altitude
    /// where the terrain under the volume is not known.
    fn interval(&self, feet: i32) -> (i32, i32) {
        match self.terrain_ft {
            Some((low, high)) => (feet.saturating_add(low), feet.saturating_add(high)),
            None => (model::ALT_UNKNOWN, model::ALT_UNKNOWN),
        }
    }
}

impl SuaVolume {
    /// The floor and the ceiling as intervals of MSL feet (low end, high end): a limit in MSL is an
    /// interval of no width, and one above the ground is the terrain under the volume added to it,
    /// from its lowest to its highest. Unknown where the source gives none, or the terrain is not
    /// known.
    pub fn bands(&self) -> ((i32, i32), (i32, i32)) {
        let floor = match self.agl.floor_ft {
            Some(feet) => self.agl.interval(feet),
            None => (self.floor_msl_ft, self.floor_msl_ft),
        };
        let ceiling = match self.agl.ceiling_ft {
            Some(feet) => self.agl.interval(feet),
            None => (self.ceiling_msl_ft, self.ceiling_msl_ft),
        };
        (floor, ceiling)
    }

    /// Why an altitude of the volume is not one number, for a report: a limit above the ground
    /// with the terrain under the volume (its span in feet) or without any loaded. `None` for a
    /// volume whose limits are in MSL.
    pub fn altitude_note(&self) -> Option<String> {
        if self.agl.floor_ft.is_none() && self.agl.ceiling_ft.is_none() {
            return None;
        }
        Some(match self.agl.terrain_ft {
            Some((low, high)) => {
                format!("AGL limit, terrain under the volume spans {low} to {high} ft")
            }
            None => "AGL limit, no terrain loaded under the volume".to_string(),
        })
    }

    /// Sets or clears the controller's status for the volume.
    pub fn set_controller(&mut self, status: Option<crate::sua::SuaStatus>) {
        self.controller = status;
    }

    /// Who gave the schedule the probe uses: the controller's status or the source.
    pub fn basis(&self) -> SuaBasis {
        if self.controller.is_some() {
            SuaBasis::Controller
        } else {
            SuaBasis::Source
        }
    }

    /// The controller says inactive for a volume the source says is continuous.
    pub fn overrides_source(&self) -> bool {
        self.controller == Some(crate::sua::SuaStatus::Inactive)
            && self.schedule == SuaSchedule::Continuous
    }

    /// The schedule the probe uses at `now_ms`. With no controller status it is the source's.
    /// Active is active from now to the end of the source's window (to the horizon when the
    /// source has no window or it has ended); inactive is not probed, except that a source window
    /// that has not started yet still applies from its start, so a scheduled activation inside
    /// the look-ahead is probed; unknown is probed and marked schedule unknown.
    pub fn schedule_at(&self, now_ms: i64) -> SuaSchedule {
        use crate::sua::SuaStatus;
        match (self.controller, self.schedule) {
            (None, source) => source,
            (Some(SuaStatus::Unknown), _) => SuaSchedule::Unknown,
            (Some(SuaStatus::Active), SuaSchedule::Window { end_ms, .. }) if end_ms > now_ms => {
                SuaSchedule::Window {
                    start_ms: now_ms,
                    end_ms,
                }
            }
            (Some(SuaStatus::Active), _) => SuaSchedule::Continuous,
            (Some(SuaStatus::Inactive), SuaSchedule::Window { start_ms, end_ms })
                if now_ms < start_ms =>
            {
                SuaSchedule::Window { start_ms, end_ms }
            }
            (Some(SuaStatus::Inactive), _) => SuaSchedule::Inactive,
        }
    }
}

/// How a volume is listed in the cycle: probed as active, or skipped as inactive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuaListState {
    Active,
    Inactive,
}

/// One volume the cycle probed as active or skipped as inactive, and why. The volume is named by
/// its place in the session's volume table, so a cycle copies no text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuaListed {
    pub volume: u32,
    pub state: SuaListState,
    pub basis: SuaBasis,
    /// The controller's inactive overrides a source that says continuous.
    pub overrides_source: bool,
}

/// Model boundaries that did not become volumes, counted so the gap is never silent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SuaNotLoaded {
    /// Special-use boundaries beyond `MAX_PROBE_SUA_VOLUMES`.
    pub over_capacity: u32,
    /// Special-use boundaries with no usable outline (an incomplete volume or a bad coordinate).
    pub no_outline: u32,
}

/// The special-use volumes of the session's own airspace model.
#[derive(Clone, Debug)]
pub struct SuaLoad {
    pub volumes: Vec<SuaVolume>,
    pub not_loaded: SuaNotLoaded,
}

/// Why an active flight was not probed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotProbed {
    /// No route could be resolved for the flight's plan.
    RouteNotResolved,
    /// The route resolved but the predictor produced no trajectory (for example no active leg).
    NoTrajectory,
    /// More than the capacity passed to the cycle.
    OverCapacity,
    /// The track has no position radius (r95), so no horizontal separation can be set for it.
    NoUncertainty,
}

/// What an alert is against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeTarget {
    Aircraft(t::FlightKey),
    /// This flight's pairs the cycle did not evaluate, for lack of pair budget: how many.
    DeferredPairs {
        count: u32,
    },
    Airspace {
        index: u16,
        designation: String,
    },
}

/// How far an alert is established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertStatus {
    /// Predicted from the probe's own data.
    Predicted,
    /// The path enters the volume, but the volume's schedule is unknown: it may be active.
    ScheduleUnknown,
    /// The airspace query could not decide this flight against this volume; the reason is why.
    Unresolved(SuaRefusal),
    /// Pairs of this flight were not evaluated this cycle; none of them is reported clear.
    NotEvaluated,
}

/// One predicted loss of separation or airspace entry within the 20-minute horizon, or an
/// airspace result that could not be decided.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeAlert {
    pub target: ProbeTarget,
    pub status: AlertStatus,
    /// Milliseconds from the track state to the first loss of separation or the airspace entry;
    /// `None` when the query was unresolved before an entry time was found.
    pub time_to_loss_ms: Option<i64>,
    /// Horizontal and vertical separation at the closest approach. Airspace has no such
    /// measure (the volume query returns the entry time only), so these are `None` there.
    pub min_horizontal_m: Option<f64>,
    pub min_vertical_ft: Option<f64>,
}

/// One aircraft-list row.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeAircraft {
    pub key: t::FlightKey,
    pub not_probed: Option<NotProbed>,
    /// Soonest first; equal times keep pair order, then volume order; unresolved ones last.
    pub alerts: Vec<ProbeAlert>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotProbedCounts {
    pub route_not_resolved: u32,
    pub no_trajectory: u32,
    pub over_capacity: u32,
    pub no_uncertainty: u32,
}

/// Flight-to-volume queries the airspace query refused, by its refusal. A volume of unknown
/// schedule counts under `unknown_schedule` once for each flight whose path enters it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SuaRefusalCounts {
    pub unknown_schedule: u32,
    pub invalid_window: u32,
    pub unknown_altitude: u32,
    pub geometry_too_large: u32,
    pub invalid_position: u32,
    pub unsampled_possible_entry: u32,
    pub agl_band_ambiguous: u32,
}

/// Whether the cycle did all its work. Degraded carries every shortfall: the pairs not evaluated
/// for lack of budget and the pairs the probe refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeState {
    Complete,
    Degraded { shortfall: u32 },
}

/// The published result of one probe cycle. A7.2: cold shell evidence, bounded by the constants.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeCycle {
    pub frame_sequence: u64,
    /// Track state time of the cycle, Unix milliseconds.
    pub state_ms: i64,
    pub development_horizontal_m: f64,
    /// The least a pair is judged at; a volume of conflict alert's can give more.
    pub development_vertical_ft: f64,
    pub active_flights: u32,
    pub probed_flights: u32,
    pub not_probed: NotProbedCounts,
    pub pairs_probed: u32,
    /// Pairs the probe refused (for example a time-axis or position it cannot compare).
    pub pairs_refused: u32,
    /// Pairs that passed the prefilter and were not evaluated for lack of pair budget. They are
    /// never read as clear: each of their flights carries `AlertStatus::NotEvaluated`.
    pub pairs_deferred: u32,
    /// Work the cycle charged against its budget, in `SOLVE_UNITS` per solved segment and
    /// `SKIPPED_UNITS` per skipped one: never over the budget in solves times `SOLVE_UNITS`.
    pub work_charged: u64,
    pub state: ProbeState,
    /// Pairs whose boxes cannot come within the probe's reach, so no probe was run.
    pub pairs_prefiltered: u32,
    /// Of `pairs_prefiltered`, the pairs whose paths overlap in the plane but are provably clear
    /// at every shared instant (segment boxes, `probe_segments`). Never deferred.
    pub pairs_prefiltered_by_segments: u32,
    /// Flights with a matched view left out of the cycle because their aircraft's own report puts
    /// them on the ground (OA-CA-079); they are not in `active_flights`.
    pub on_ground: u32,
    /// Flights not bucketed for the box scan (a position the box test always admits, or a path box
    /// wider than the bucket limit). Their pairs are tested exhaustively, so nothing is dropped;
    /// the scan is only slower.
    pub flights_off_grid: u32,
    pub sua_volumes: u32,
    /// Volumes skipped this cycle because their schedule says inactive.
    pub sua_inactive: u32,
    /// Flight-to-volume queries skipped because the flight's box misses the volume's box.
    pub sua_prefiltered: u32,
    pub sua_refused: SuaRefusalCounts,
    pub sua_not_loaded: SuaNotLoaded,
    /// Volumes probed as active this cycle; each is listed with its basis (`ProbeWorkspace::sua_listed`).
    pub sua_active: u32,
    /// Volumes skipped as inactive by the controller's status that the source says is continuous.
    pub sua_overrides: u32,
    pub aircraft: Vec<ProbeAircraft>,
}

/// One active flight: its key and either the predictor input or none (route not resolved).
pub(crate) struct CycleFlight<'a> {
    pub key: t::FlightKey,
    pub input: Option<t::TrajectoryIssueInput<'a>>,
    /// The tracker's 95 percent position radius of the track at the cutoff, millimetres; zero when
    /// the track has none, and the flight is then not probed (`NotProbed::NoUncertainty`).
    pub r95_mm: u32,
}

/// The extent of one flight's sampled path over the horizon: fixed-point degrees and feet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FlightBox {
    pub(crate) lat_min: i64,
    pub(crate) lat_max: i64,
    pub(crate) lon_min: i64,
    pub(crate) lon_max: i64,
    /// An unknown sample altitude makes the band unbounded, so the pair is always probed.
    pub(crate) alt_min: i64,
    pub(crate) alt_max: i64,
}

impl FlightBox {
    pub(crate) fn of(trajectory: &ProbeTrajectory) -> Self {
        let count = usize::from(trajectory.sample_count);
        let mut out = Self {
            lat_min: i64::MAX,
            lat_max: i64::MIN,
            lon_min: i64::MAX,
            lon_max: i64::MIN,
            alt_min: i64::MAX,
            alt_max: i64::MIN,
        };
        let samples = trajectory
            .lat_e7
            .iter()
            .zip(&trajectory.lon_e7)
            .zip(&trajectory.altitude_ft)
            .take(count);
        for ((&lat, &lon), &alt) in samples {
            out.lat_min = out.lat_min.min(i64::from(lat));
            out.lat_max = out.lat_max.max(i64::from(lat));
            out.lon_min = out.lon_min.min(i64::from(lon));
            out.lon_max = out.lon_max.max(i64::from(lon));
            if alt == t::NO_ALTITUDE_FT {
                out.alt_min = i64::MIN;
                out.alt_max = i64::MAX;
            } else {
                out.alt_min = out.alt_min.min(i64::from(alt));
                out.alt_max = out.alt_max.max(i64::from(alt));
            }
        }
        // The pair's loss test is the fixed reach plus both flights' radii, so each box is widened
        // by its own radius and the fixed reach decides between boxes.
        let radius_m = r95_whole_m(trajectory.r95_mm);
        if radius_m > 0 && count > 0 {
            let lat_span = span_lat_e7(radius_m);
            let lon_span = span_lon_e7(
                radius_m,
                out.lat_min
                    .abs()
                    .max(out.lat_max.abs())
                    .saturating_add(lat_span),
            );
            out.lat_min = out.lat_min.saturating_sub(lat_span);
            out.lat_max = out.lat_max.saturating_add(lat_span);
            out.lon_min = out.lon_min.saturating_sub(lon_span);
            out.lon_max = out.lon_max.saturating_add(lon_span);
        }
        out
    }

    /// The largest absolute latitude of the box, fixed-point degrees.
    pub(crate) fn abs_lat_e7(&self) -> i64 {
        self.lat_min.abs().max(self.lat_max.abs())
    }

    /// True when `boxes_may_conflict` admits this box against any other, whatever the other is:
    /// a box this close to a pole or to the antimeridian is never prefiltered.
    pub(crate) fn always_admitted(&self) -> bool {
        self.abs_lat_e7().saturating_add(reach_lat_e7()) > PREFILTER_MAX_LAT_E7
            || self.lon_min.abs().max(self.lon_max.abs()) > PREFILTER_MAX_LON_E7
    }

    /// Rows and columns of one-degree cells the box covers.
    pub(crate) fn cell_span(&self) -> (i64, i64) {
        let (low_row, high_row, low_column, high_column) = self.cell_range(0, 0);
        (high_row - low_row + 1, high_column - low_column + 1)
    }

    /// The one-degree cells (row range, column range) the box covers once widened by the given
    /// reaches, clamped to the world's cells.
    pub(crate) fn cell_range(&self, lat_reach_e7: i64, lon_reach_e7: i64) -> (i64, i64, i64, i64) {
        let row = |lat: i64| (lat + 900_000_000).div_euclid(10_000_000).clamp(0, 180);
        let column = |lon: i64| (lon + 1_800_000_000).div_euclid(10_000_000).clamp(0, 360);
        (
            row(self.lat_min.saturating_sub(lat_reach_e7)),
            row(self.lat_max.saturating_add(lat_reach_e7)),
            column(self.lon_min.saturating_sub(lon_reach_e7)),
            column(self.lon_max.saturating_add(lon_reach_e7)),
        )
    }
}

/// True when two closed spans come within `reach` of each other.
pub(crate) fn spans_meet(a_min: i64, a_max: i64, b_min: i64, b_max: i64, reach: i64) -> bool {
    a_min.saturating_sub(reach) <= b_max && b_min.saturating_sub(reach) <= a_max
}

/// A lower bound on the cosine of the latitude, in hundredths, valid for any latitude up to
/// `lat_e7` (a lower bound only widens the longitude reach).
fn cos_floor_hundredths(lat_e7: i64) -> i64 {
    const STEPS: [(i64, i64); 4] = [
        (300_000_000, 86),
        (450_000_000, 70),
        (600_000_000, 50),
        (700_000_000, 34),
    ];
    STEPS
        .iter()
        .find(|(limit, _)| lat_e7 <= *limit)
        .map_or(17, |&(_, cosine)| cosine)
}

/// `metres` in fixed-point degrees of latitude, rounded up.
pub(crate) fn span_lat_e7(metres: i64) -> i64 {
    (metres * 1_000 + 10) / 11
}

/// `metres` in fixed-point degrees of longitude at latitudes up to `lat_e7`, rounded up.
pub(crate) fn span_lon_e7(metres: i64, lat_e7: i64) -> i64 {
    let denominator = 11 * cos_floor_hundredths(lat_e7);
    (metres * 100_000 + denominator - 1) / denominator
}

/// The whole metres of a position radius in millimetres, rounded up.
pub(crate) fn r95_whole_m(r95_mm: u32) -> i64 {
    (i64::from(r95_mm) + 999) / 1_000
}

/// Reach of the prefilter in fixed-point degrees of latitude, rounded up.
pub(crate) fn reach_lat_e7() -> i64 {
    span_lat_e7(PREFILTER_REACH_M)
}

/// Reach in fixed-point degrees of longitude at latitudes up to `lat_e7`, rounded up.
pub(crate) fn reach_lon_e7(lat_e7: i64) -> i64 {
    span_lon_e7(PREFILTER_REACH_M, lat_e7)
}

/// Conservative test: false only when no point of `a`'s path and point of `b`'s path can be
/// within the probe's horizontal and vertical reach at any time. True means "run the probe".
pub(crate) fn boxes_may_conflict(a: &FlightBox, b: &FlightBox) -> bool {
    if !spans_meet(
        a.alt_min,
        a.alt_max,
        b.alt_min,
        b.alt_max,
        PREFILTER_REACH_FT,
    ) {
        return false;
    }
    let lat_top = [a.lat_min, a.lat_max, b.lat_min, b.lat_max]
        .into_iter()
        .map(i64::abs)
        .max()
        .unwrap_or(0)
        .saturating_add(reach_lat_e7());
    let lon_top = [a.lon_min, a.lon_max, b.lon_min, b.lon_max]
        .into_iter()
        .map(i64::abs)
        .max()
        .unwrap_or(0);
    if lat_top > PREFILTER_MAX_LAT_E7 || lon_top > PREFILTER_MAX_LON_E7 {
        return true;
    }
    spans_meet(a.lat_min, a.lat_max, b.lat_min, b.lat_max, reach_lat_e7())
        && spans_meet(
            a.lon_min,
            a.lon_max,
            b.lon_min,
            b.lon_max,
            reach_lon_e7(lat_top),
        )
}

/// A volume's box in fixed-point degrees, widened outward by the margin and by the rounding of
/// the conversion, so a path point inside the volume is always inside it. `None` for a volume
/// with no box (very wide).
fn volume_edges_e7(area: &Area) -> Option<[i64; 4]> {
    let bbox = area.bbox?;
    let margin = SUA_BOX_MARGIN_DEG * 1e7;
    let low = |degrees: f64| (degrees * 1e7 - margin).floor() as i64;
    let high = |degrees: f64| (degrees * 1e7 + margin).ceil() as i64;
    Some([
        low(bbox.min_lat),
        high(bbox.max_lat),
        low(bbox.min_lon),
        high(bbox.max_lon),
    ])
}

/// True when the flight's path box cannot meet the volume's box (with a margin for the bulge of
/// the path between samples). A volume with no box (very wide) is never excluded.
fn box_misses_volume(flight: &FlightBox, area: &Area) -> bool {
    let Some([lat_low, lat_high, lon_low, lon_high]) = volume_edges_e7(area) else {
        return false;
    };
    if flight.lon_min.abs().max(flight.lon_max.abs()) > PREFILTER_MAX_LON_E7 {
        return false;
    }
    flight.lat_max < lat_low
        || flight.lat_min > lat_high
        || flight.lon_max < lon_low
        || flight.lon_min > lon_high
}

fn bump(count: &mut u32) {
    *count = count.saturating_add(1);
}

fn count_of(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

fn note_refusal(counts: &mut SuaRefusalCounts, refusal: SuaRefusal) {
    match refusal {
        SuaRefusal::None => {}
        SuaRefusal::UnknownSchedule => bump(&mut counts.unknown_schedule),
        SuaRefusal::InvalidWindow => bump(&mut counts.invalid_window),
        SuaRefusal::UnknownAltitude => bump(&mut counts.unknown_altitude),
        SuaRefusal::GeometryTooLarge => bump(&mut counts.geometry_too_large),
        SuaRefusal::InvalidPosition => bump(&mut counts.invalid_position),
        SuaRefusal::UnsampledPossibleEntry => bump(&mut counts.unsampled_possible_entry),
        SuaRefusal::AglBandAmbiguous => bump(&mut counts.agl_band_ambiguous),
    }
}

fn push_alert(rows: &mut [ProbeAircraft], index: usize, alert: ProbeAlert) {
    if let Some(row) = rows.get_mut(index) {
        row.alerts.push(alert);
    }
}

/// Test one sampled flight against every special-use volume, adding its alerts to `row`.
fn probe_volumes(
    cycle: &mut ProbeCycle,
    row: &mut ProbeAircraft,
    trajectory: &ProbeTrajectory,
    flight: &FlightBox,
    volumes: &[SuaVolume],
) {
    for (volume_index, volume) in volumes.iter().enumerate() {
        let state_ms = trajectory.state_ms;
        let (unknown, start_ms, end_ms) = match volume.schedule_at(state_ms) {
            SuaSchedule::Inactive => continue,
            // The geometry is tested as if active; the result is marked schedule unknown.
            SuaSchedule::Unknown => (true, state_ms, state_ms.saturating_add(SUA_HORIZON_MS)),
            SuaSchedule::Continuous => (false, state_ms, state_ms.saturating_add(SUA_HORIZON_MS)),
            SuaSchedule::Window { start_ms, end_ms } => (false, start_ms, end_ms),
        };
        if box_misses_volume(flight, &volume.area) {
            bump(&mut cycle.sua_prefiltered);
            continue;
        }
        let (floor, ceiling) = volume.bands();
        let result = probe_sua_bands(
            trajectory,
            &volume.area,
            (true, start_ms, end_ms),
            floor,
            ceiling,
        );
        let target = || ProbeTarget::Airspace {
            index: u16::try_from(volume_index).unwrap_or(u16::MAX),
            designation: volume.designation.clone(),
        };
        match result.status {
            SuaStatus::Clear => {}
            SuaStatus::Unavailable => {
                note_refusal(&mut cycle.sua_refused, result.refusal);
                row.alerts.push(ProbeAlert {
                    target: target(),
                    status: AlertStatus::Unresolved(result.refusal),
                    time_to_loss_ms: None,
                    min_horizontal_m: None,
                    min_vertical_ft: None,
                });
            }
            SuaStatus::Entry => {
                if unknown {
                    bump(&mut cycle.sua_refused.unknown_schedule);
                }
                row.alerts.push(ProbeAlert {
                    target: target(),
                    status: if unknown {
                        AlertStatus::ScheduleUnknown
                    } else {
                        AlertStatus::Predicted
                    },
                    time_to_loss_ms: Some(result.entry_ms.saturating_sub(state_ms)),
                    min_horizontal_m: None,
                    min_vertical_ft: None,
                });
            }
        }
    }
}

/// What the pair scan reads of a sampled flight, kept compact: the scan visits pairs in table
/// order, and reading these from the 11 KB sampled trajectories costs a cache and TLB miss each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FlightNow {
    lat_e7: i32,
    lon_e7: i32,
    address: u32,
    samples: u16,
    state_ms: i64,
    /// The flight has a box for every segment (`probe_segments`).
    segments_ok: bool,
}

impl FlightNow {
    fn of(trajectory: &ProbeTrajectory) -> Self {
        Self {
            lat_e7: trajectory.lat_e7.first().copied().unwrap_or(0),
            lon_e7: trajectory.lon_e7.first().copied().unwrap_or(0),
            address: trajectory.aircraft_address,
            samples: trajectory.sample_count,
            state_ms: trajectory.state_ms,
            segments_ok: false,
        }
    }
}

/// A pair that passed the prefilter. Ordered best first: smallest current separation, then the
/// lower flight address, then the higher, then table order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    key: u64,
    low: u32,
    high: u32,
    first: u32,
    second: u32,
    /// Samples the pair's timeline holds at most; not part of the order (the rest are unique).
    cost: u32,
}

/// Fixed startup-owned storage for the probe: one sampled trajectory per flight the session can
/// hold, the flights' boxes and deferred-pair counts, and the bounded pair selection. Nothing here
/// is allocated or grown after `new`; the published cycle and the cycle's inputs are the shell's
/// per-cycle evidence and allocate as before.
pub struct ProbeWorkspace {
    /// The leg each flight was given last cycle from its track (`active_leg`): its route digest
    /// and the next-fix index. Rebuilt every cycle from the active flights, so it never holds
    /// more than the flights of one cycle.
    leg_hold: BTreeMap<u32, ([u8; 32], usize)>,
    /// Distinct flights seen at each gate, kept only when a measurement turns it on.
    tally: Option<Box<ProbeTally>>,
    /// The expected update interval of the surveillance source, declared by the run
    /// (`route::max_track_age_ms` turns it into the oldest track the probe predicts from).
    pub(crate) source_interval_ms: i64,
    capacity: usize,
    pair_capacity: usize,
    /// Segment solves a cycle may charge, at most what the storage was sized for.
    solve_budget: usize,
    solve_budget_limit: usize,
    grid: ProbeGrid,
    // The three tables reserve `capacity` entries at start and write one the first time a
    // flight's slot is used, so the pages touched follow the flights probed (OA-REG-064). A slot
    // is the flight's place among the probeable ones, so the tables fill in order.
    trajectories: Vec<ProbeTrajectory>,
    segments: Vec<FlightSegments>,
    legs: Vec<RouteLegs>,
    probeable: Vec<u32>,
    boxes: Vec<FlightBox>,
    now: Vec<FlightNow>,
    deferred: Vec<u32>,
    heap: BinaryHeap<Candidate>,
    order: Vec<Candidate>,
    scratch: Box<ConflictProbeScratch>,
    /// The last cycle's volumes probed as active or skipped as inactive.
    sua_listed: Vec<SuaListed>,
}

/// The owner states a tally counts, in the order of its `owner_cycle` codes.
pub const OWNER_STATES: [&str; 5] = [
    "known unit",
    "unit zero",
    "marked in doubt",
    "unit not a padded identifier",
    "unit source time after its availability",
];

/// The code in `owner_cycle` of a flight view's owner.
fn owner_state_code(view: &crate::flight::SharedFlightView) -> u8 {
    let unit = view.owner_unit;
    // The identifier the predictor is given: the unit's letters and then the sector's, zero padded
    // once (`route::owner_identifier`), not the two zero-padded halves as stored.
    let identifier = route::owner_identifier(unit);
    let padded_identifier = {
        let mut padding = false;
        let mut present = false;
        let mut ok = true;
        for byte in identifier {
            if byte == 0 {
                padding = true;
            } else if padding || !byte.is_ascii_graphic() {
                ok = false;
            } else {
                present = true;
            }
        }
        ok && present
    };
    if view.in_doubt(oa_flight::DOUBT_OWNER) {
        2
    } else if unit == [0; 8] {
        1
    } else if !padded_identifier {
        3
    } else if view.owner_stamp.ts_ms > view.owner_stamp.avail_ms {
        4
    } else {
        0
    }
}

/// The upper edges, in milliseconds, of the track-age buckets a tally counts. The probe's own
/// limit (5,000 ms) is an edge, so the count over it is the last buckets.
pub const TRACK_AGE_EDGES_MS: [i64; 8] =
    [1_000, 2_000, 3_000, 4_000, 5_000, 10_000, 30_000, 60_000];

/// The distinct flights, by Mode S address, the probe saw at each gate over a run. A measurement
/// turns it on ([`ProbeWorkspace::enable_tally`]); it is off, and holds nothing, otherwise.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeTally {
    /// The join of plans to tracks by address and by beacon code, over the run (OA-FLT-083).
    pub join: crate::plan_join::JoinTally,
    /// Tracks whose address has exactly one plan claimant.
    pub claimed: BTreeSet<u32>,
    /// Of them, tracks whose flight matched on callsign and centre, freshness aside.
    pub matched: BTreeSet<u32>,
    /// Of them, tracks whose flight message was also fresh (within the drop time).
    pub fresh: BTreeSet<u32>,
    /// Tracks corroborated with an active or departed plan: the flights the probe is given.
    pub corroborated: BTreeSet<u32>,
    /// Active flights (a track with a corroborated flight view) at any cycle.
    pub active: BTreeSet<u32>,
    /// Of them, flights that held a route revision usable at the cycle.
    pub with_route: BTreeSet<u32>,
    /// Flights given a cursor by their source.
    pub source_cursor: BTreeSet<u32>,
    /// Flights given a cursor derived from the track.
    pub derived_cursor: BTreeSet<u32>,
    /// Flights probed.
    pub probed: BTreeSet<u32>,
    /// What each flight with a cursor derived from its track was answered at the first horizon
    /// (address and refusal name, `none` when it was not refused), at any cycle.
    pub derived_answers: BTreeSet<(u32, String)>,
    /// What each active flight came to at each probe cycle, once per flight per cycle: probed, or
    /// the first reason it was not (no route and why, no trajectory and the first refusal).
    pub outcomes: BTreeMap<u32, BTreeMap<String, u32>>,
    /// The refusal kinds over each flight's horizons and ETA, each counted once per flight per
    /// cycle, across every flight that held a route.
    pub horizon_refusals: BTreeMap<String, u64>,
    /// The cycles the probe left a flight out, by the cycle's own `NotProbedCounts`, summed over
    /// the run (flight-cycles): no route resolved, no trajectory, over capacity.
    pub not_probed: [u64; 4],
    /// The age of each routed flight's track at each cycle's cutoff (cutoff minus the newest
    /// source time), in flight-cycles, by `TRACK_AGE_EDGES_MS`; the last bucket is older than all.
    pub track_age: [u64; TRACK_AGE_EDGES_MS.len() + 1],
    /// The same ages for every track the frame held at each cycle, matched to a flight or not, and
    /// for the flights given a cursor derived from the track.
    pub track_age_all: [u64; TRACK_AGE_EDGES_MS.len() + 1],
    pub track_age_leg: [u64; TRACK_AGE_EDGES_MS.len() + 1],
    /// Of the tracks counted in `track_age_all`, those slower than 20 m/s (on the ground or
    /// nearly so, which the probe does not take).
    pub tracks_slow: u64,
    /// The owner of each active flight as the last cycle saw it, by `OWNER_STATES`: 0 a known unit
    /// with sound evidence, 1 no unit (the unit is zero), 2 marked in doubt, 3 a unit that is not
    /// a padded identifier, 4 a unit whose source time is after its availability.
    pub owner_cycle: BTreeMap<u32, u8>,
    /// Per active flight, the cycles it was seen at with each of those owner states.
    pub owner_history: BTreeMap<u32, [u32; OWNER_STATES.len()]>,
    /// Active flights whose view held an owner unit at any cycle, in doubt or not.
    pub owner_ever_unit: BTreeSet<u32>,
    /// Per routed flight: the cycles its track was older than the probe's limit, and the cycles
    /// it was seen at.
    pub stale_cycles: BTreeMap<u32, (u32, u32)>,
    /// The oldest track the run's probe predicts from, milliseconds, as the last routed flight
    /// carried it (the run declares one for its source).
    pub max_track_age_ms: i64,
    /// The GUFI of each track whose flight matched on callsign and centre, by address.
    pub matched_gufi: BTreeMap<u32, u128>,
    /// The liveness operations the session consumed (OA-REG-002).
    pub live: LiveTally,
}

/// What became of each liveness operation the session consumed, and when the applied ones
/// came, over a run. A measurement turns it on with the rest of the tally.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveTally {
    /// Operations that reached the session.
    pub emitted: u64,
    /// Applied by the table.
    pub applied: u64,
    /// Restated what the table held (less than 10 s later, equal, or older).
    pub unchanged: u64,
    /// Refused by the table, by its reason code `R_*`.
    pub refused: BTreeMap<u8, u64>,
    /// Refused by the adapter of the session.
    pub adapter_refused: u64,
    /// Refused before the table (quarantined for a reason bit set, by bit value).
    pub quarantined: BTreeMap<u16, u64>,
    /// Receipt minus source time of every operation that reached the table, in ms.
    pub age_ms_all: Vec<i64>,
    /// The same, of the applied ones.
    pub age_ms_applied: Vec<i64>,
    /// Applied ones whose source was within the liveness age limit of their receipt (they renew the
    /// lease).
    pub renewing: u64,
    /// Applied ones whose source was older than the limit at their receipt: counted, never renewing.
    pub too_old: u64,
    /// By GUFI: applied count, last applied receipt, longest gap between applied receipts; renewals
    /// count, last renewal receipt, longest gap between renewal receipts (all ms).
    pub flights: BTreeMap<u128, LiveFlight>,
}

/// One flight's applied liveness operations (see [`LiveTally::flights`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveFlight {
    pub applied: u32,
    pub last_applied_ms: i64,
    pub max_applied_gap_ms: i64,
    pub renewals: u32,
    pub last_renewal_ms: i64,
    pub max_renewal_gap_ms: i64,
}

/// How a consumed liveness operation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveEnd {
    Applied { renews: bool },
    Unchanged,
    Refused(u8),
    AdapterRefused,
    Quarantined(u16),
}

impl LiveTally {
    /// Counts one liveness operation of `gufi` that ended as `end`; `source_ms` and `receipt_ms` are
    /// its source time and the receipt of its frame.
    pub fn record(&mut self, gufi: u128, source_ms: i64, receipt_ms: i64, end: LiveEnd) {
        self.emitted += 1;
        let reached_table = !matches!(end, LiveEnd::Quarantined(_) | LiveEnd::AdapterRefused);
        if reached_table {
            self.age_ms_all.push(receipt_ms.saturating_sub(source_ms));
        }
        match end {
            LiveEnd::Applied { renews } => {
                self.applied += 1;
                self.age_ms_applied
                    .push(receipt_ms.saturating_sub(source_ms));
                let f = self.flights.entry(gufi).or_default();
                if f.applied > 0 {
                    f.max_applied_gap_ms = f
                        .max_applied_gap_ms
                        .max(receipt_ms.saturating_sub(f.last_applied_ms));
                }
                f.applied += 1;
                f.last_applied_ms = receipt_ms;
                if !renews {
                    self.too_old += 1;
                }
                if renews {
                    self.renewing += 1;
                    if f.renewals > 0 {
                        f.max_renewal_gap_ms = f
                            .max_renewal_gap_ms
                            .max(receipt_ms.saturating_sub(f.last_renewal_ms));
                    }
                    f.renewals += 1;
                    f.last_renewal_ms = receipt_ms;
                }
            }
            LiveEnd::Unchanged => self.unchanged += 1,
            LiveEnd::Refused(reason) => *self.refused.entry(reason).or_default() += 1,
            LiveEnd::AdapterRefused => self.adapter_refused += 1,
            LiveEnd::Quarantined(reasons) => *self.quarantined.entry(reasons).or_default() += 1,
        }
    }
}

/// The value at fraction `num/den` of `sorted` (nearest rank), 0 when empty.
pub fn rank(sorted: &[i64], num: usize, den: usize) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let at = (sorted.len() * num).div_ceil(den).max(1) - 1;
    sorted.get(at).copied().unwrap_or(0)
}

impl ProbeWorkspace {
    /// Declares how often the surveillance source reports (OA-REG-073); never read off the data.
    pub fn set_source_interval_ms(&mut self, interval_ms: i64) {
        self.source_interval_ms = interval_ms;
    }

    /// Starts counting the distinct flights at each gate.
    pub fn enable_tally(&mut self) {
        self.tally.get_or_insert_with(Box::default);
    }

    /// The tally for the runtime to add a frame's association gates to, `None` when it is off.
    pub(crate) fn tally_mut(&mut self) -> Option<&mut ProbeTally> {
        self.tally.as_deref_mut()
    }

    /// The distinct flights counted so far, `None` when the tally is off.
    pub fn tally(&self) -> Option<&ProbeTally> {
        self.tally.as_deref()
    }

    /// The last cycle's volumes probed as active or skipped as inactive, with their basis.
    pub fn sua_listed(&self) -> &[SuaListed] {
        &self.sua_listed
    }

    /// Storage for `capacity` flights and `solve_budget` segment solves per cycle: no more pairs
    /// can be evaluated than the budget holds pairs that skip every segment they can.
    pub fn new(capacity: usize, solve_budget: usize) -> Self {
        // The least a pair can be charged is every segment skipped.
        let pair_capacity =
            solve_budget * (SOLVE_UNITS as usize) / (MIN_PAIR_SAMPLES * (SKIPPED_UNITS as usize));
        Self {
            leg_hold: BTreeMap::new(),
            tally: None,
            source_interval_ms: route::LIVE_ADSB_INTERVAL_MS,
            capacity,
            pair_capacity,
            solve_budget,
            solve_budget_limit: solve_budget,
            grid: ProbeGrid::new(capacity),
            trajectories: Vec::with_capacity(capacity),
            segments: Vec::with_capacity(capacity),
            legs: Vec::with_capacity(capacity),
            probeable: Vec::with_capacity(capacity),
            boxes: Vec::with_capacity(capacity),
            now: Vec::with_capacity(capacity),
            deferred: Vec::with_capacity(capacity),
            heap: BinaryHeap::with_capacity(pair_capacity),
            order: Vec::with_capacity(pair_capacity),
            scratch: Box::new(ConflictProbeScratch::new()),
            sua_listed: Vec::new(),
        }
    }

    /// Entries written in the three per-flight tables.
    #[cfg(test)]
    pub(crate) fn table_lengths(&self) -> (usize, usize, usize) {
        (
            self.trajectories.len(),
            self.segments.len(),
            self.legs.len(),
        )
    }

    /// Bytes the three per-flight tables reserve.
    #[cfg(test)]
    pub(crate) fn three_tables_bytes(&self) -> usize {
        self.trajectories.capacity() * size_of::<ProbeTrajectory>()
            + self.segments.capacity() * size_of::<FlightSegments>()
            + self.legs.capacity() * size_of::<RouteLegs>()
    }

    /// `(flights probed in the last cycle, capacity)` for the fill monitor.
    pub(crate) fn fill(&self) -> (usize, usize) {
        (self.probeable.len(), self.capacity)
    }

    /// Most flights probed in one cycle.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Lower the cycle's sample budget (never above what the storage was sized for).
    pub fn set_solve_budget(&mut self, budget: usize) {
        self.solve_budget = budget.min(self.solve_budget_limit);
    }

    /// Segment solves one cycle may charge.
    pub fn solve_budget(&self) -> usize {
        self.solve_budget
    }
}

/// The workspace's tables sized by capacity, for the operated console's start-time prefault
/// (OA-REG-063). Not part of the runtime's own list, so the scale report and its clone totals do
/// not move. The tables of flights are empty until used; the prefault writes their spare
/// capacity, never their length.
impl crate::memory_guard::ReservedTables for ProbeWorkspace {
    fn visit_tables(
        &mut self,
        visit: &mut dyn FnMut(&'static str, &mut dyn crate::memory_guard::Prefault),
    ) {
        visit("probe.trajectories", &mut self.trajectories);
        visit("probe.segments", &mut self.segments);
        visit("probe.legs", &mut self.legs);
        visit("probe.probeable", &mut self.probeable);
        visit("probe.boxes", &mut self.boxes);
        visit("probe.now", &mut self.now);
        visit("probe.deferred", &mut self.deferred);
        visit("probe.order", &mut self.order);
    }
}

/// Ordering key for the pair budget: the squared separation of the two flights' current
/// positions, in units of e7 degrees squared, with the east-west part scaled by the cosine step
/// of their mean latitude. It orders pairs; it is not a distance measure.
fn separation_key(a: &FlightNow, b: &FlightNow) -> u64 {
    let (a_lat, a_lon) = (i64::from(a.lat_e7), i64::from(a.lon_e7));
    let (b_lat, b_lon) = (i64::from(b.lat_e7), i64::from(b.lon_e7));
    let d_lat = (a_lat - b_lat).unsigned_abs();
    let raw_lon = (a_lon - b_lon).unsigned_abs();
    let d_lon = raw_lon.min(3_600_000_000 - raw_lon);
    let cosine = cos_floor_hundredths(i64::midpoint(a_lat.abs(), b_lat.abs())).unsigned_abs();
    let east = d_lon * cosine / 100;
    // At most 1.8e9 squared plus 1.55e9 squared: inside u64.
    d_lat * d_lat + east * east
}

fn defer(deferred: &mut [u32], candidate: &Candidate) {
    defer_pair(
        deferred,
        candidate.first as usize,
        candidate.second as usize,
    );
}

fn defer_pair(deferred: &mut [u32], first: usize, second: usize) {
    for slot in [first, second] {
        if let Some(count) = deferred.get_mut(slot) {
            bump(count);
        }
    }
}

/// Write the tables' entries up to and including `slot`, never more than the reserved capacity,
/// so nothing is allocated. A slot is at most the number of entries already written.
fn fill_to(
    trajectories: &mut Vec<ProbeTrajectory>,
    segments: &mut Vec<FlightSegments>,
    legs: &mut Vec<RouteLegs>,
    slot: usize,
    capacity: usize,
) {
    let end = slot.saturating_add(1).min(capacity);
    while trajectories.len() < end {
        trajectories.push(EMPTY_PROBE_TRAJECTORY);
    }
    while segments.len() < end {
        segments.push(EMPTY_SEGMENTS);
    }
    while legs.len() < end {
        legs.push(EMPTY_ROUTE_LEGS);
    }
}

/// Sample each flight once into the workspace table and test it against the volumes; list every
/// flight on its aircraft row, with its reason when it cannot be probed.
fn sample_flights(
    cycle: &mut ProbeCycle,
    flights: &[CycleFlight<'_>],
    volumes: &[SuaVolume],
    minima: &ProbeMinima<'_>,
    workspace: &mut ProbeWorkspace,
) {
    let ProbeWorkspace {
        capacity,
        trajectories,
        segments,
        legs,
        probeable,
        boxes,
        now,
        scratch,
        ..
    } = workspace;
    probeable.clear();
    boxes.clear();
    now.clear();
    for (index, flight) in flights.iter().enumerate() {
        let mut row = ProbeAircraft {
            key: flight.key,
            not_probed: None,
            alerts: Vec::new(),
        };
        let slot = probeable.len();
        if index >= *capacity {
            row.not_probed = Some(NotProbed::OverCapacity);
            bump(&mut cycle.not_probed.over_capacity);
        } else if flight.input.is_some() && flight.r95_mm == 0 {
            row.not_probed = Some(NotProbed::NoUncertainty);
            bump(&mut cycle.not_probed.no_uncertainty);
        } else if let Some(input) = flight.input.as_ref() {
            fill_to(trajectories, segments, legs, slot, *capacity);
            let sampled = match (trajectories.get_mut(slot), legs.get_mut(slot)) {
                (Some(out), Some(leg_lengths)) => {
                    let sampled = sample_active_trajectory_into(input, scratch, out, leg_lengths);
                    out.r95_mm = flight.r95_mm;
                    sampled
                }
                _ => false,
            };
            match trajectories.get(slot) {
                Some(trajectory) if sampled => {
                    let extent = FlightBox::of(trajectory);
                    probe_volumes(cycle, &mut row, trajectory, &extent, volumes);
                    probeable.push(u32::try_from(index).unwrap_or(u32::MAX));
                    let mut here = FlightNow::of(trajectory);
                    here.segments_ok = segments
                        .get_mut(slot)
                        .is_some_and(|out| segments_of(trajectory, out));
                    boxes.push(extent);
                    now.push(here);
                }
                _ => {
                    row.not_probed = Some(NotProbed::NoTrajectory);
                    bump(&mut cycle.not_probed.no_trajectory);
                }
            }
        } else {
            row.not_probed = Some(NotProbed::RouteNotResolved);
            bump(&mut cycle.not_probed.route_not_resolved);
        }
        cycle.aircraft.push(row);
    }
    cycle.probed_flights = count_of(probeable.len());
    if minima.widest_ft() <= PROBE_VERTICAL_FT {
        return;
    }
    let widest_radius_m = flights.iter().map(|f| r95_whole_m(f.r95_mm)).max();
    let aside = aside_of(widest_radius_m.unwrap_or(0), boxes, segments);
    for (extent, of_flight) in boxes.iter_mut().zip(segments) {
        widen_for_minima(minima, &aside, extent, of_flight);
    }
}

/// Screen the pairs by their boxes through the bucket index and keep the closest of those that
/// pass, as many as the budget could hold if every one skipped all it could; count the rest as
/// deferred, on the cycle and on each of their two flights. `evaluate_pairs` admits them against the
/// budget as it charges them.
fn select_pairs(cycle: &mut ProbeCycle, workspace: &mut ProbeWorkspace) {
    let ProbeWorkspace {
        pair_capacity,
        grid,
        segments,
        probeable,
        boxes,
        now,
        deferred,
        heap,
        order,
        ..
    } = workspace;
    deferred.clear();
    deferred.resize(probeable.len(), 0);
    heap.clear();
    grid.build(boxes);
    cycle.flights_off_grid = count_of(grid.off_grid_flights());
    let capacity = *pair_capacity;
    let mut cleared = 0u64;
    let admitted = grid.for_each_admitted(boxes, |first, second| {
        let (Some(a), Some(b)) = (now.get(first), now.get(second)) else {
            return;
        };
        if let (true, Some(a_segments), Some(b_segments), Some(a_box), Some(b_box)) = (
            a.segments_ok && b.segments_ok && a.state_ms == b.state_ms,
            segments.get(first),
            segments.get(second),
            boxes.get(first),
            boxes.get(second),
        ) {
            if provably_clear(a_segments, a_box, b_segments, b_box) {
                cleared += 1;
                return;
            }
        }
        let timeline = (usize::from(a.samples) + usize::from(b.samples))
            .saturating_sub(MIN_PAIR_SAMPLES)
            .max(MIN_PAIR_SAMPLES);
        let candidate = Candidate {
            key: separation_key(a, b),
            low: a.address.min(b.address),
            high: a.address.max(b.address),
            first: u32::try_from(first).unwrap_or(u32::MAX),
            second: u32::try_from(second).unwrap_or(u32::MAX),
            cost: u32::try_from(timeline).unwrap_or(u32::MAX),
        };
        if heap.len() < capacity {
            heap.push(candidate);
            return;
        }
        bump(&mut cycle.pairs_deferred);
        match heap.peek_mut() {
            Some(mut worst) if candidate.cmp(&worst) == Ordering::Less => {
                let evicted = *worst;
                *worst = candidate;
                defer(deferred, &evicted);
            }
            _ => defer(deferred, &candidate),
        }
    });
    let total = (probeable.len() as u64) * (probeable.len().saturating_sub(1) as u64) / 2;
    cycle.pairs_prefiltered =
        u32::try_from(total.saturating_sub(admitted) + cleared).unwrap_or(u32::MAX);
    cycle.pairs_prefiltered_by_segments = u32::try_from(cleared).unwrap_or(u32::MAX);
    order.clear();
    order.extend(heap.drain());
    order.sort_unstable();
}

/// Evaluate the selected pairs, closest first, and add each loss to both flights' rows. A pair is
/// admitted only when its worst case (every segment of its timeline solved) fits the budget left
/// after what the pairs before it were charged; the first that does not fit and every pair after it
/// are deferred. A pair is charged what it did: a skipped segment costs `SKIPPED_UNITS`, any other
/// `SOLVE_UNITS`, and a refused pair its worst case.
fn evaluate_pairs(
    cycle: &mut ProbeCycle,
    flights: &[CycleFlight<'_>],
    solve_budget: usize,
    minima: &ProbeMinima<'_>,
    workspace: &mut ProbeWorkspace,
) {
    let ProbeWorkspace {
        trajectories,
        legs,
        probeable,
        order,
        scratch,
        deferred,
        ..
    } = workspace;
    let budget_units = (solve_budget as u64).saturating_mul(SOLVE_UNITS);
    let mut charged = 0u64;
    let mut admitted = order.len();
    for (position, candidate) in order.iter().enumerate() {
        let worst = u64::from(candidate.cost).saturating_mul(SOLVE_UNITS);
        if charged.saturating_add(worst) > budget_units {
            admitted = position;
            break;
        }
        let (Some(&row_a), Some(&row_b)) = (
            probeable.get(candidate.first as usize),
            probeable.get(candidate.second as usize),
        ) else {
            continue;
        };
        let (Some(a), Some(b)) = (
            flights.get(row_a as usize).and_then(|f| f.input.as_ref()),
            flights.get(row_b as usize).and_then(|f| f.input.as_ref()),
        ) else {
            continue;
        };
        let (Some(a_trajectory), Some(b_trajectory), Some(a_legs), Some(b_legs)) = (
            trajectories.get(candidate.first as usize),
            trajectories.get(candidate.second as usize),
            legs.get(candidate.first as usize),
            legs.get(candidate.second as usize),
        ) else {
            continue;
        };
        let (result, skipped) = probe_sampled_pair_counting_skips(
            SampledFlight {
                input: a,
                trajectory: a_trajectory,
                legs: a_legs,
            },
            SampledFlight {
                input: b,
                trajectory: b_trajectory,
                legs: b_legs,
            },
            minima,
            scratch,
        );
        let saved = if result.status == ProbeStatus::Unavailable {
            0
        } else {
            (skipped as u64).saturating_mul(SOLVE_UNITS - SKIPPED_UNITS)
        };
        charged = charged.saturating_add(worst.saturating_sub(saved));
        match result.status {
            ProbeStatus::Unavailable => bump(&mut cycle.pairs_refused),
            ProbeStatus::Clear => bump(&mut cycle.pairs_probed),
            ProbeStatus::Loss => {
                bump(&mut cycle.pairs_probed);
                let time_to_loss_ms = result.first_loss_ms.saturating_sub(a.track.state_ms);
                for (row, other) in [(row_a, b.key), (row_b, a.key)] {
                    push_alert(
                        &mut cycle.aircraft,
                        row as usize,
                        ProbeAlert {
                            target: ProbeTarget::Aircraft(other),
                            status: AlertStatus::Predicted,
                            time_to_loss_ms: Some(time_to_loss_ms),
                            min_horizontal_m: Some(result.cpa_horizontal_m),
                            min_vertical_ft: Some(result.cpa_vertical_ft),
                        },
                    );
                }
            }
        }
    }
    for candidate in order.iter().skip(admitted) {
        defer(deferred, candidate);
        bump(&mut cycle.pairs_deferred);
    }
    cycle.work_charged = charged;
}

/// Probe each flight against every volume and every other flight. The first `workspace.capacity()`
/// flights are probed; the rest are listed as over capacity. Pairs are evaluated in full up to
/// `solve_budget` sample comparisons; over budget the pairs of smallest current separation are
/// evaluated, and the rest are counted and listed on their flights as not evaluated.
pub(crate) fn probe_cycle(
    frame_sequence: u64,
    state_ms: i64,
    flights: &[CycleFlight<'_>],
    solve_budget: usize,
    (volumes, sua_not_loaded, minima): (&[SuaVolume], SuaNotLoaded, &ProbeMinima<'_>),
    workspace: &mut ProbeWorkspace,
) -> ProbeCycle {
    // The volumes probed as active and those skipped as inactive, each with its basis, in the
    // workspace's buffer (nothing is built when no volume is held; the buffer is reserved once).
    workspace.sua_listed.clear();
    if !volumes.is_empty() {
        workspace.sua_listed.reserve(volumes.len());
    }
    let (mut sua_active, mut sua_inactive, mut sua_overrides) = (0usize, 0usize, 0usize);
    for (index, volume) in volumes.iter().enumerate() {
        let state = match volume.schedule_at(state_ms) {
            SuaSchedule::Continuous | SuaSchedule::Window { .. } => SuaListState::Active,
            SuaSchedule::Inactive => SuaListState::Inactive,
            SuaSchedule::Unknown => continue,
        };
        let overrides_source = volume.overrides_source() && state == SuaListState::Inactive;
        match state {
            SuaListState::Active => sua_active += 1,
            SuaListState::Inactive => sua_inactive += 1,
        }
        sua_overrides += usize::from(overrides_source);
        workspace.sua_listed.push(SuaListed {
            volume: u32::try_from(index).unwrap_or(u32::MAX),
            state,
            basis: volume.basis(),
            overrides_source,
        });
    }
    let mut cycle = ProbeCycle {
        frame_sequence,
        state_ms,
        development_horizontal_m: PROBE_DEVELOPMENT_HORIZONTAL_M,
        development_vertical_ft: PROBE_DEVELOPMENT_VERTICAL_FT,
        active_flights: count_of(flights.len()),
        probed_flights: 0,
        not_probed: NotProbedCounts::default(),
        pairs_probed: 0,
        pairs_refused: 0,
        pairs_deferred: 0,
        work_charged: 0,
        state: ProbeState::Complete,
        pairs_prefiltered: 0,
        pairs_prefiltered_by_segments: 0,
        on_ground: 0,
        flights_off_grid: 0,
        sua_volumes: count_of(volumes.len()),
        sua_inactive: count_of(sua_inactive),
        sua_prefiltered: 0,
        sua_refused: SuaRefusalCounts::default(),
        sua_not_loaded,
        sua_active: count_of(sua_active),
        sua_overrides: count_of(sua_overrides),
        aircraft: Vec::with_capacity(flights.len()),
    };
    sample_flights(&mut cycle, flights, volumes, minima, workspace);
    select_pairs(&mut cycle, workspace);
    evaluate_pairs(&mut cycle, flights, solve_budget, minima, workspace);
    for (slot, &count) in workspace.deferred.iter().enumerate() {
        if let (true, Some(&row)) = (count > 0, workspace.probeable.get(slot)) {
            push_alert(
                &mut cycle.aircraft,
                row as usize,
                ProbeAlert {
                    target: ProbeTarget::DeferredPairs { count },
                    status: AlertStatus::NotEvaluated,
                    time_to_loss_ms: None,
                    min_horizontal_m: None,
                    min_vertical_ft: None,
                },
            );
        }
    }
    let shortfall = cycle.pairs_deferred.saturating_add(cycle.pairs_refused);
    if shortfall > 0 {
        cycle.state = ProbeState::Degraded { shortfall };
    }
    for row in &mut cycle.aircraft {
        row.alerts
            .sort_by_key(|alert| alert.time_to_loss_ms.unwrap_or(i64::MAX));
    }
    cycle
}

/// The `TRACK_AGE_EDGES_MS` bucket of a track whose newest source time is `newest_ns`, at the
/// cutoff `state_ms`.
fn age_bucket(state_ms: i64, newest_ns: i64) -> usize {
    let age = state_ms.saturating_sub(newest_ns / 1_000_000);
    TRACK_AGE_EDGES_MS
        .iter()
        .position(|edge| age <= *edge)
        .unwrap_or(TRACK_AGE_EDGES_MS.len())
}

/// Adds one cycle's reasons to the tally, once per flight: the flight's outcome (probed, or the
/// first refusal of the trajectory the probe could not sample), the distinct refusal kinds over
/// its horizons and ETA, the not-probed sums, and the age of its track at the cutoff.
fn tally_reasons(
    tally: &mut ProbeTally,
    flights: &[CycleFlight<'_>],
    cycle: &ProbeCycle,
    (addresses, newest_ns, probeable): (&[u32], &[i64], &[u32]),
    state_ms: i64,
) {
    let counts = cycle.not_probed;
    for (slot, add) in tally.not_probed.iter_mut().zip([
        counts.route_not_resolved,
        counts.no_trajectory,
        counts.over_capacity,
        counts.no_uncertainty,
    ]) {
        *slot = slot.saturating_add(u64::from(add));
    }
    let probed: BTreeSet<u32> = probeable.iter().copied().collect();
    for (index, (flight, address)) in flights.iter().zip(addresses).enumerate() {
        let Some(input) = flight.input.as_ref() else {
            continue;
        };
        let out = t::issue_trajectory(input);
        let mut kinds: BTreeSet<String> = BTreeSet::new();
        let mut first: Option<String> = None;
        let eta = format!("eta {:?}", out.eta.refusal);
        if out.eta.refusal != t::Refusal::None {
            kinds.insert(eta.clone());
            first = Some(eta);
        }
        for horizon in &out.horizons {
            if horizon.refusal != t::Refusal::None {
                let kind = format!("{:?}", horizon.refusal);
                kinds.insert(kind.clone());
                first.get_or_insert(format!("horizon {kind}"));
            }
        }
        for kind in kinds {
            *tally.horizon_refusals.entry(kind).or_default() += 1;
        }
        let outcome = if probed.contains(&u32::try_from(index).unwrap_or(u32::MAX)) {
            "probed".to_owned()
        } else {
            // The step of the sampling that refuses it; the first-horizon answer when the mirror
            // passes, which would be a difference between the two.
            let mut reason = (flight.r95_mm == 0)
                .then(|| "the track has no position radius (r95)".to_owned())
                .or_else(|| crate::conflict_probe::sample_failure(input))
                .or(first)
                .unwrap_or_else(|| "the sampling steps all pass".to_owned());
            if reason.contains("owner unknown") {
                let state = tally
                    .owner_cycle
                    .get(address)
                    .and_then(|code| OWNER_STATES.get(usize::from(*code)))
                    .copied();
                reason.push_str(&format!(" ({})", state.unwrap_or("owner state not seen")));
            }
            format!("no trajectory: {reason}")
        };
        *tally
            .outcomes
            .entry(*address)
            .or_default()
            .entry(outcome)
            .or_default() += 1;
        let newest = newest_ns.get(index).copied().unwrap_or(i64::MIN);
        let age = state_ms.saturating_sub(newest / 1_000_000);
        let bucket = age_bucket(state_ms, newest);
        if let Some(count) = tally.track_age.get_mut(bucket) {
            *count = count.saturating_add(1);
        }
        let seen = tally.stale_cycles.entry(*address).or_default();
        seen.1 = seen.1.saturating_add(1);
        if age > input.max_track_age_ms {
            seen.0 = seen.0.saturating_add(1);
        }
        tally.max_track_age_ms = input.max_track_age_ms;
    }
}

/// Run the cycle for one published frame, or return `None` off-cycle. `sua` is the held volumes
/// and the count of those not loaded. `flights` and `observed` are the frame's rows, aligned by
/// index. `leg_limit_m` is the route conformance's lateral limit (`None` when it is off), with
/// which a flight whose source sends no cursor is given one from its track (`active_leg`). `ca` is
/// conflict alert's configuration, whose volumes give the vertical minima. An active flight is a
/// track with a matched flight view; the runtime matches one only for an active or departed plan.
pub(crate) fn run_frame_cycle(
    store: &route::RouteStore,
    flights: &[FlightEvidence],
    (observed, ground): (&[ObservedTrack], &[u8]),
    cutoff_ns: i64,
    frame_sequence: u64,
    (volumes, sua_not_loaded, leg_limit_m, ca): (
        &[SuaVolume],
        SuaNotLoaded,
        Option<f64>,
        &oa_ca::CaConfig,
    ),
    workspace: &mut ProbeWorkspace,
) -> Result<Option<ProbeCycle>, String> {
    if frame_sequence % PROBE_CYCLE_FRAMES != 0 {
        return Ok(None);
    }
    let state_ms = route::receipt_cutoff_ms(cutoff_ns)?;
    let mut prepared: Vec<(t::FlightKey, Option<route::PreparedRouteIssue>)> = Vec::new();
    let mut addresses: Vec<u32> = Vec::new();
    let mut newest_ns: Vec<i64> = Vec::new();
    let mut r95_mm: Vec<u32> = Vec::new();
    let mut leg_hold: BTreeMap<u32, ([u8; 32], usize)> = BTreeMap::new();
    let max_age_ms = route::max_track_age_ms(workspace.source_interval_ms);
    let mut on_ground = 0u32;
    for (at, (row, track)) in flights.iter().zip(observed).enumerate() {
        if let Some(tally) = workspace.tally.as_deref_mut() {
            let bucket = age_bucket(state_ms, track.newest_source_ns);
            if let Some(count) = tally.track_age_all.get_mut(bucket) {
                *count = count.saturating_add(1);
            }
            let (east, north) = (i64::from(track.east_mmps), i64::from(track.north_mmps));
            tally.tracks_slow = tally
                .tracks_slow
                .saturating_add(u64::from(east * east + north * north < 20_000 * 20_000));
        }
        let Some(view) = row.view.as_ref() else {
            continue;
        };
        // A flight whose aircraft reports on the ground has no trajectory to probe: the track is
        // held where it stands (OA-CA-079).
        if crate::surveillance::on_ground_at(ground, at) {
            on_ground = on_ground.saturating_add(1);
            continue;
        }
        if let Some(tally) = workspace.tally.as_deref_mut() {
            let kind = owner_state_code(view);
            tally.owner_cycle.insert(track.address, kind);
            if let Some(count) = tally
                .owner_history
                .entry(track.address)
                .or_default()
                .get_mut(usize::from(kind))
            {
                *count = count.saturating_add(1);
            }
            if view.owner_unit != [0; 8] {
                tally.owner_ever_unit.insert(track.address);
            }
        }
        let derive = leg_limit_m.map(|limit_m| route::LegDerive {
            limit_m,
            held: workspace.leg_hold.get(&track.address).copied(),
        });
        let issue = route::prepare_route_issue_with_leg(
            store,
            view,
            track,
            cutoff_ns,
            frame_sequence,
            derive,
        )
        .map(|issue| issue.with_max_track_age_ms(max_age_ms));
        if let Some(tally) = workspace.tally.as_deref_mut() {
            let outcome = match &issue {
                Ok(_) => None,
                Err(refusal) => Some(format!("no route: {}", refusal.class())),
            };
            if let Some(outcome) = outcome {
                *tally
                    .outcomes
                    .entry(track.address)
                    .or_default()
                    .entry(outcome)
                    .or_default() += 1;
            }
        }
        let issue = issue.ok();
        if let Some(leg) = issue
            .as_ref()
            .and_then(route::PreparedRouteIssue::derived_leg)
        {
            leg_hold.insert(track.address, leg);
        }
        if let Some(tally) = workspace.tally.as_deref_mut() {
            tally.active.insert(track.address);
            if let Some(issue) = issue.as_ref() {
                tally.with_route.insert(track.address);
                if issue.derived_leg().is_some() {
                    tally.derived_cursor.insert(track.address);
                    let bucket = age_bucket(state_ms, track.newest_source_ns);
                    if let Some(count) = tally.track_age_leg.get_mut(bucket) {
                        *count = count.saturating_add(1);
                    }
                } else if issue.has_cursor() {
                    tally.source_cursor.insert(track.address);
                }
            }
        }
        addresses.push(track.address);
        newest_ns.push(track.newest_source_ns);
        r95_mm.push(track.r95_mm);
        // The issue's own key (the track's address when the plan states none) is the cycle's.
        let key = issue
            .as_ref()
            .map_or_else(|| route::flight_key(view), |i| i.key());
        prepared.push((key, issue));
    }
    workspace.leg_hold = leg_hold;
    if let Some(tally) = workspace.tally.as_deref_mut() {
        for ((_, issue), address) in prepared.iter().zip(&addresses) {
            if let Some(issue) = issue.as_ref().filter(|i| i.derived_leg().is_some()) {
                let out = t::issue_trajectory(&route::prepared_input(issue));
                let answer = out.horizons.first().map_or_else(
                    || "no horizon".to_owned(),
                    |h| format!("{:?}/{:?}", h.available, h.refusal),
                ) + &format!(" eta {:?}", out.eta.refusal);
                tally.derived_answers.insert((*address, answer));
            }
        }
    }
    let cycle_flights: Vec<CycleFlight<'_>> = prepared
        .iter()
        .zip(&r95_mm)
        .map(|((key, issue), r95_mm)| CycleFlight {
            key: *key,
            input: issue.as_ref().map(route::prepared_input),
            r95_mm: *r95_mm,
        })
        .collect();
    let mut cycle = probe_cycle(
        frame_sequence,
        state_ms,
        &cycle_flights,
        workspace.solve_budget,
        (volumes, sua_not_loaded, &ProbeMinima::of(ca)),
        workspace,
    );
    cycle.on_ground = on_ground;
    if let Some(tally) = workspace.tally.as_deref_mut() {
        for row in &workspace.probeable {
            if let Some(address) = addresses.get(*row as usize) {
                tally.probed.insert(*address);
            }
        }
        tally_reasons(
            tally,
            &cycle_flights,
            &cycle,
            (&addresses, &newest_ns, &workspace.probeable),
            state_ms,
        );
    }
    Ok(Some(cycle))
}

/// The special-use volumes of `model`, each with the schedule its time code gives: continuous
/// where the source says continuous, otherwise unknown (part-time boundaries carry no schedule).
/// A floor given as the ground and an unlimited ceiling take the bounds named above; a limit in
/// feet above the ground is kept in `agl` for [`set_terrain_under_volumes`] (until terrain is
/// loaded it is unknown and the query says so); any other altitude the source does not give in MSL
/// feet stays unknown.
pub fn sua_volumes_from_model(model: &Model) -> SuaLoad {
    let b = &model.boundaries;
    let mut load = SuaLoad {
        volumes: Vec::new(),
        not_loaded: SuaNotLoaded::default(),
    };
    for row in 0..b.stratum.len() {
        let stratum = b.stratum.get(row).copied().unwrap_or(0);
        if !(model::stratum::SUA_RESTRICTED..=model::stratum::SUA_OTHER).contains(&stratum) {
            continue;
        }
        if load.volumes.len() >= MAX_PROBE_SUA_VOLUMES {
            bump(&mut load.not_loaded.over_capacity);
            continue;
        }
        let Ok(area) = boundary_area(model, row) else {
            bump(&mut load.not_loaded.no_outline);
            continue;
        };
        let altitude = |ft: Option<i32>, agl: bool, ground_or_unlimited: (i32, i32)| match ft {
            None => model::ALT_UNKNOWN,
            Some(model::ALT_NONE) => model::ALT_UNKNOWN,
            Some(value) if value == model::ALT_GROUND => ground_or_unlimited.0,
            Some(value) if value == model::ALT_UNLIMITED => ground_or_unlimited.1,
            Some(_) if agl => model::ALT_UNKNOWN,
            Some(value) => value,
        };
        let floor = altitude(
            b.floor_ft.get(row).copied(),
            model::bit_get(&b.floor_agl, row),
            (SUA_SURFACE_FLOOR_MSL_FT, model::ALT_UNKNOWN),
        );
        let ceiling = altitude(
            b.ceiling_ft.get(row).copied(),
            model::bit_get(&b.ceiling_agl, row),
            (model::ALT_UNKNOWN, SUA_UNLIMITED_CEILING_MSL_FT),
        );
        // A limit in feet above the ground: its feet, kept for the terrain to come.
        let above_ground = |ft: Option<i32>, agl: bool| match ft {
            Some(value)
                if agl
                    && ![model::ALT_NONE, model::ALT_GROUND, model::ALT_UNLIMITED]
                        .contains(&value) =>
            {
                Some(value)
            }
            _ => None,
        };
        let agl = AglLimits {
            floor_ft: above_ground(
                b.floor_ft.get(row).copied(),
                model::bit_get(&b.floor_agl, row),
            ),
            ceiling_ft: above_ground(
                b.ceiling_ft.get(row).copied(),
                model::bit_get(&b.ceiling_agl, row),
            ),
            terrain_ft: None,
        };
        let facility = b
            .facility
            .get(row)
            .map_or("", |ix| model::str_or_empty(&model.strings, *ix));
        let multiple = b.multiple.get(row).copied().unwrap_or(0);
        let mut designation = facility.to_string();
        if multiple.is_ascii_alphanumeric() {
            designation.push(char::from(multiple));
        }
        let schedule = if b.time_code.get(row) == Some(&model::time_code::CONTINUOUS) {
            SuaSchedule::Continuous
        } else {
            SuaSchedule::Unknown
        };
        load.volumes.push(SuaVolume {
            designation,
            area,
            floor_msl_ft: floor,
            ceiling_msl_ft: ceiling,
            agl,
            schedule,
            sua_id: crate::sua::model_id(model, row),
            controller: None,
        });
    }
    load
}

/// Sets the terrain under each volume that has a limit above the ground: the lowest and highest
/// of `span` over the volume's box widened by the margin (south, north, west, east, degrees).
/// A volume with no box (very wide) or no terrain under its box has none, and its limit stays
/// unknown. Returns the volumes given terrain.
pub fn set_terrain_under_volumes(
    volumes: &mut [SuaVolume],
    span: impl Fn(f64, f64, f64, f64) -> Option<(i32, i32)>,
) -> usize {
    let mut set = 0;
    for volume in volumes {
        if volume.agl.floor_ft.is_none() && volume.agl.ceiling_ft.is_none() {
            continue;
        }
        volume.agl.terrain_ft = volume.area.bbox.and_then(|bbox| {
            span(
                bbox.min_lat - SUA_BOX_MARGIN_DEG,
                bbox.max_lat + SUA_BOX_MARGIN_DEG,
                bbox.min_lon - SUA_BOX_MARGIN_DEG,
                bbox.max_lon + SUA_BOX_MARGIN_DEG,
            )
        });
        if volume.agl.terrain_ft.is_some() {
            set += 1;
        }
    }
    set
}

/// Helpers of the resident-memory tests here and in `runtime`.
#[cfg(test)]
pub(crate) mod test_support {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Held for writing while a test starts a child process, and for reading by every audit
    /// append in a test run (`entry_audit::append_receipt`).
    pub(crate) static SPAWN_GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

    /// Starts `command` with piped output while holding the spawn gate, which is let go once the
    /// child has exec'd (`spawn` returns then), not when it ends.
    pub(crate) fn spawn_gated(command: &mut std::process::Command) -> std::process::Child {
        let _gate = SPAWN_GATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Resident bytes of the three per-flight tables, page granular.
    pub(crate) fn tables_resident(workspace: &ProbeWorkspace) -> u64 {
        let pages = crate::scale_resident::Pagemap::default();
        let of = |start: usize, capacity: usize, size: usize| {
            pages.resident_bytes(start, capacity * size)
        };
        of(
            workspace.trajectories.as_ptr() as usize,
            workspace.trajectories.capacity(),
            size_of::<ProbeTrajectory>(),
        ) + of(
            workspace.segments.as_ptr() as usize,
            workspace.segments.capacity(),
            size_of::<FlightSegments>(),
        ) + of(
            workspace.legs.as_ptr() as usize,
            workspace.legs.capacity(),
            size_of::<RouteLegs>(),
        )
    }

    /// A transparent huge page can make one written entry resident as 2 MiB; the bounds below
    /// allow one such page per table and nothing near the 115 MB the tables used to write.
    pub(crate) const HUGE_PAGE_SLACK: u64 = 3 * 2 * 1024 * 1024;

    /// Runs `test` alone in a fresh process and reports whether this is that process. Pages a
    /// finished test freed stay resident and the allocator hands them to a later table, so the
    /// resident counts below are only meaningful in a process of their own: the first call (in
    /// the shared test process) runs the named test in a child and asserts it passed, and the
    /// child's call returns true.
    pub(crate) fn in_own_process(test: &str) -> bool {
        const CHILD: &str = "OA_PROBE_MEMORY_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let child = spawn_gated(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--test-threads=1", "--nocapture"])
                .env(CHILD, "1"),
        );
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        false
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::test_support::{in_own_process, tables_resident, HUGE_PAGE_SLACK};
    use super::{rank, LiveEnd, LiveTally};

    // Derivation: five operations of one flight, in ms. The table applies the 1st (receipt 100,000,
    // source 99,500), the 3rd (receipt 130,000, source 109,000) and the 5th (receipt 400,000, source
    // 250,000) and restates the 2nd and 4th. The 5th is 150 s older than its receipt, over the drop
    // time, so it does not renew. Applied receipts are 100,000, 130,000 and 400,000: gaps 30,000 and
    // 270,000; renewing receipts 100,000 and 130,000: gap 30,000. The age of each is its receipt
    // minus its source. Two refusals by the table, one by the adapter and one quarantine are counted
    // under their own keys; the last two never reach the table, so have no age.
    // REQ: OA-REG-002
    #[test]
    fn the_liveness_tally_counts_each_end_and_the_gaps_between_applied_receipts() {
        let mut t = LiveTally::default();
        let g = 7u128;
        t.record(g, 99_500, 100_000, LiveEnd::Applied { renews: true });
        t.record(g, 99_500, 110_000, LiveEnd::Unchanged);
        t.record(g, 109_000, 130_000, LiveEnd::Applied { renews: true });
        t.record(g, 109_000, 140_000, LiveEnd::Unchanged);
        t.record(g, 250_000, 400_000, LiveEnd::Applied { renews: false });
        t.record(g, 1, 2, LiveEnd::Refused(8));
        t.record(g, 1, 2, LiveEnd::Refused(8));
        t.record(g, 1, 2, LiveEnd::AdapterRefused);
        t.record(g, 1, 2, LiveEnd::Quarantined(0x10));
        assert_eq!(
            (
                t.emitted,
                t.applied,
                t.renewing,
                t.unchanged,
                t.adapter_refused
            ),
            (9, 3, 2, 2, 1)
        );
        assert_eq!(t.refused.get(&8), Some(&2));
        assert_eq!(t.quarantined.get(&0x10), Some(&1));
        assert_eq!(t.age_ms_all, [500, 10_500, 21_000, 31_000, 150_000, 1, 1]);
        assert_eq!(t.age_ms_applied, [500, 21_000, 150_000]);
        let f = t.flights.get(&g).copied().unwrap();
        assert_eq!(
            (
                f.applied,
                f.renewals,
                f.max_applied_gap_ms,
                f.max_renewal_gap_ms
            ),
            (3, 2, 270_000, 30_000)
        );
        assert_eq!(f.last_applied_ms, 400_000);
        assert_eq!(f.last_renewal_ms, 130_000);
    }

    // Derivation: nearest rank of n values at num/den is the value at ceil(n*num/den) (1-based): of
    // ten values the median is the 5th, the 95th percentile the 10th; none gives 0.
    // REQ: OA-REG-002
    #[test]
    fn the_nearest_rank_of_a_sorted_list() {
        let v: Vec<i64> = (1..=10).collect();
        assert_eq!(
            (rank(&v, 1, 2), rank(&v, 95, 100), rank(&v, 1, 1)),
            (5, 10, 10)
        );
        assert_eq!(rank(&[], 1, 2), 0);
        assert_eq!(rank(&[7], 95, 100), 7);
    }
    use super::*;
    use crate::conflict_probe::{probe_active_pair, probe_sampled_pair, sample_active_trajectory};
    use crate::scale_resident::PAGE_BYTES;
    use oa_airspace::core::geom::build_area_e7;
    use oa_ca::probe::ProbeResult;
    use oa_flight::trajectory::*;

    mod upper_volume;

    const NO_VOLUMES: &[SuaVolume] = &[];
    const UNIFORM: &ProbeMinima<'_> = &ProbeMinima::UNIFORM;

    fn fix() -> FixIdentity {
        FixIdentity {
            ident: RouteIdentifier {
                len: 3,
                bytes: *b"FIX\0\0\0\0\0\0\0\0\0",
            },
            region: *b"US\0\0",
            scope: RouteIdentifier {
                len: 3,
                bytes: *b"ZAU\0\0\0\0\0\0\0\0\0",
            },
            class: 1,
        }
    }

    fn point_at(lat_e7: i32, lon_e7: i32) -> RoutePoint {
        RoutePoint {
            lat_e7,
            lon_e7,
            min_altitude_ft: NO_ALTITUDE_FT,
            max_altitude_ft: NO_ALTITUDE_FT,
            min_speed_mmps: NO_SPEED_MMPS,
            max_speed_mmps: NO_SPEED_MMPS,
            fix: fix(),
            altitude_constraint_kind: AltitudeConstraintKind::None,
            speed_constraint_kind: SpeedConstraintKind::None,
            geometry: PathGeometry::GreatCircleLeg,
            speed_reference: SpeedReference::GroundSpeed,
            reserved: [0; 1],
        }
    }

    fn point(lon_e7: i32) -> RoutePoint {
        point_at(0, lon_e7)
    }

    /// One synthetic track: where it is, how fast and high, and its track state time.
    #[derive(Clone, Copy)]
    struct Spec {
        number: u32,
        lat_e7: i32,
        lon_e7: i32,
        speed_mmps: u32,
        altitude_ft: i32,
        vertical_rate_fpm: i32,
        state_ms: i64,
    }

    fn spec(number: u32, lon_e7: i32, state_ms: i64) -> Spec {
        Spec {
            number,
            lat_e7: 0,
            lon_e7,
            speed_mmps: 100_000,
            altitude_ft: 10_000,
            vertical_rate_fpm: 0,
            state_ms,
        }
    }

    fn flight_of<'a>(spec: &Spec, points: &'a [RoutePoint]) -> TrajectoryIssueInput<'a> {
        let mut gufi = [0u8; 16];
        gufi[..4].copy_from_slice(&spec.number.to_be_bytes());
        gufi[15] = 1;
        let mut plan = [0u8; 12];
        plan.copy_from_slice(format!("{:012}", spec.number).as_bytes());
        let key = FlightKey {
            gufi,
            aircraft_address: spec.number,
            centre: *b"KZNY",
            plan_id: plan,
        };
        let fix = fix();
        TrajectoryIssueInput {
            key,
            route: RouteProvenance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 1,
                payload_sha256: [7; 32],
                key,
                reserved: [0; 4],
            },
            cutoff_ms: 1_000_000,
            max_track_age_ms: 5_000,
            owner: OwnerProvenance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 4,
                owner_unit: *b"ZAU1\0\0\0\0",
                owner_state: OwnerState::Known,
                reserved: [0; 7],
            },
            route_cursor: Some(ActiveRouteCursor {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 2,
                route_payload_sha256: [7; 32],
                key,
                next_fix: fix,
                reserved: [0; 5],
            }),
            track: CurrentTrack {
                state_ms: spec.state_ms,
                newest_source_ms: 999_000,
                available_ms: 1_000_000,
                message_id: 3,
                aircraft_address: spec.number,
                lat_e7: spec.lat_e7,
                lon_e7: spec.lon_e7,
                altitude_ft: spec.altitude_ft,
                vertical_rate_fpm: spec.vertical_rate_fpm,
                groundspeed_mmps: spec.speed_mmps,
            },
            clearance: Clearance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 5,
                min_altitude_ft: 0,
                max_altitude_ft: 40_000,
                altitude_at_fix_ft: NO_ALTITUDE_FT,
                form: ClearanceForm::Window,
                reserved: [0; 3],
            },
            eta_target: EtaTarget {
                present: false,
                fix,
            },
            points,
        }
    }

    /// A flight at latitude 0 on `lon_e7`, due east at 100 m/s.
    fn flight<'a>(
        number: u32,
        lon_e7: i32,
        state_ms: i64,
        points: &'a [RoutePoint],
    ) -> TrajectoryIssueInput<'a> {
        flight_of(&spec(number, lon_e7, state_ms), points)
    }

    /// The radius test flights carry: a millimetre, so a pair's separation is the fixed value to
    /// within two millimetres and no existing boundary case moves.
    const TEST_R95_MM: u32 = 1;

    fn entry<'a>(input: &TrajectoryIssueInput<'a>) -> CycleFlight<'a> {
        CycleFlight {
            key: input.key,
            input: Some(TrajectoryIssueInput {
                points: input.points,
                ..*input
            }),
            r95_mm: TEST_R95_MM,
        }
    }

    /// The cycle with room for `capacity` flights and `budget` pair evaluations.
    /// A cycle whose sample budget holds `pairs` of the tests' 41-sample pairs.
    fn cycle_with(
        flights: &[CycleFlight<'_>],
        capacity: usize,
        pairs: usize,
        volumes: &[SuaVolume],
    ) -> ProbeCycle {
        let budget = pairs * MIN_PAIR_SAMPLES;
        probe_cycle(
            5,
            1_000_000,
            flights,
            budget,
            (volumes, SuaNotLoaded::default(), UNIFORM),
            &mut ProbeWorkspace::new(capacity, budget),
        )
    }

    fn cycle_of(flights: &[CycleFlight<'_>], capacity: usize, volumes: &[SuaVolume]) -> ProbeCycle {
        cycle_with(flights, capacity, 64, volumes)
    }

    // Derivation: a flight with an input is counted once for the cycle, under "probed" when the
    // cycle took it; its track age is bucketed by the cutoff minus the newest source time, and a
    // flight without an input is left to the caller's own no-route count.
    // REQ: OA-REG-073
    #[test]
    fn a_cycle_tallies_each_routed_flight_once_with_its_outcome_and_track_age() {
        let points = [point(200_000_000)];
        let inputs = [
            flight(1, 0, 1_000_000, &points),
            flight(2, 2_000_000, 1_000_000, &points),
        ];
        let mut flights: Vec<_> = inputs.iter().map(entry).collect();
        flights.push(CycleFlight {
            key: inputs[0].key,
            input: None,
            r95_mm: TEST_R95_MM,
        });
        let cycle = cycle_of(&flights, 8, NO_VOLUMES);
        assert_eq!(cycle.probed_flights, 2);
        let probeable = [0u32, 1];
        let newest = [999_000_000_000, 992_000_000_000, 0];
        let mut tally = ProbeTally::default();
        tally_reasons(
            &mut tally,
            &flights,
            &cycle,
            (&[11, 12, 13], &newest, &probeable),
            1_000_000,
        );
        let probed = |address: u32| tally.outcomes.get(&address).and_then(|m| m.get("probed"));
        assert_eq!((probed(11), probed(12)), (Some(&1), Some(&1)));
        assert!(!tally.outcomes.contains_key(&13));
        // 1,000 ms old is in the first bucket, 8,000 ms old in the 10,000 ms one.
        assert_eq!(tally.track_age[0], 1);
        assert_eq!(tally.track_age[5], 1);
        assert_eq!(tally.track_age.iter().sum::<u64>(), 2);
        assert_eq!(tally.stale_cycles.get(&11), Some(&(0, 1)));
        assert_eq!(tally.stale_cycles.get(&12), Some(&(1, 1)));
        assert_eq!(tally.not_probed, [1, 0, 0, 0]);
    }

    // Derivation: the mirror of the sampling agrees with it: a flight the cycle takes passes every
    // step, and one it refuses names the step that refuses it.
    // REQ: OA-REG-073
    #[test]
    fn the_sampling_mirror_passes_a_probed_flight_and_names_the_step_for_a_refused_one() {
        let points = [point(200_000_000)];
        let good = flight(1, 0, 1_000_000, &points);
        assert_eq!(crate::conflict_probe::sample_failure(&good), None);
        let cycle = cycle_of(&[entry(&good)], 8, NO_VOLUMES);
        assert_eq!(cycle.probed_flights, 1);
        let mut still = flight(2, 0, 1_000_000, &points);
        still.track.groundspeed_mmps = 0;
        let reason = crate::conflict_probe::sample_failure(&still).unwrap();
        assert!(reason.starts_with("profile eta "), "{reason}");
        assert_eq!(cycle_of(&[entry(&still)], 8, NO_VOLUMES).probed_flights, 0);
        let mut old = flight(3, 0, 1_000_000, &points);
        old.max_track_age_ms = 500;
        let reason = crate::conflict_probe::sample_failure(&old).unwrap();
        assert!(reason.contains("StaleTrack"), "{reason}");
    }

    // Derivation: a flight left out for an unknown owner is told apart by the owner state the
    // cycle recorded for it: zero unit, or marked in doubt.
    // REQ: OA-REG-073
    #[test]
    fn a_flight_with_an_unknown_owner_is_tallied_by_why_the_owner_is_unknown() {
        let points = [point(200_000_000)];
        let mut input = flight(1, 0, 1_000_000, &points);
        input.owner.owner_state = OwnerState::Unknown;
        let flights = [entry(&input)];
        let cycle = cycle_of(&flights, 8, NO_VOLUMES);
        assert_eq!(cycle.probed_flights, 0);
        for (kind, text) in [
            (1u8, "(unit zero)"),
            (2, "(marked in doubt)"),
            (3, "(unit not a padded identifier)"),
        ] {
            let mut tally = ProbeTally::default();
            tally.owner_cycle.insert(11, kind);
            tally_reasons(
                &mut tally,
                &flights,
                &cycle,
                (&[11], &[999_000_000_000], &[]),
                1_000_000,
            );
            let outcomes = tally.outcomes.get(&11).unwrap();
            let name = outcomes.keys().next().unwrap();
            assert!(name.ends_with(text), "{name}");
            assert!(name.contains("owner unknown"), "{name}");
        }
    }

    // Derivation: a track's age is the cutoff minus its newest source time, and a bucket holds the
    // ages up to and including its edge, so the 5,000 ms limit's own age is in the 5,000 bucket.
    // REQ: OA-REG-073
    #[test]
    fn a_track_age_falls_in_the_bucket_up_to_and_including_its_edge() {
        let at = |age_ms: i64| age_bucket(1_000_000, (1_000_000 - age_ms) * 1_000_000);
        assert_eq!((at(0), at(1_000), at(1_001)), (0, 0, 1));
        assert_eq!((at(5_000), at(5_001)), (4, 5));
        assert_eq!((at(60_000), at(60_001)), (7, 8));
    }

    // Derivation: a flight the cycle did not take is counted under the first refusal of its
    // trajectory, not under probed.
    // REQ: OA-REG-073
    #[test]
    fn a_flight_the_cycle_did_not_take_is_tallied_under_its_first_refusal() {
        let points = [point(200_000_000)];
        let mut input = flight(1, 0, 1_000_000, &points);
        input.track.groundspeed_mmps = 0;
        let flights = [entry(&input)];
        let cycle = cycle_of(&flights, 8, NO_VOLUMES);
        let mut tally = ProbeTally::default();
        tally_reasons(
            &mut tally,
            &flights,
            &cycle,
            (&[11], &[999_000_000_000], &[]),
            1_000_000,
        );
        let outcomes = tally.outcomes.get(&11).unwrap();
        assert_eq!(outcomes.len(), 1);
        let (name, count) = outcomes.iter().next().unwrap();
        assert!(name.starts_with("no trajectory: "), "{name}");
        assert_ne!(name, "probed");
        assert_eq!(*count, 1);
        assert!(!tally.horizon_refusals.is_empty());
    }

    // REQ: OA-REG-073
    #[test]
    fn every_sua_refusal_has_its_own_count() {
        let mut counts = SuaRefusalCounts::default();
        for refusal in [
            SuaRefusal::None,
            SuaRefusal::UnknownSchedule,
            SuaRefusal::InvalidWindow,
            SuaRefusal::InvalidWindow,
            SuaRefusal::UnknownAltitude,
            SuaRefusal::GeometryTooLarge,
            SuaRefusal::InvalidPosition,
            SuaRefusal::UnsampledPossibleEntry,
            SuaRefusal::AglBandAmbiguous,
        ] {
            note_refusal(&mut counts, refusal);
        }
        assert_eq!(
            counts,
            SuaRefusalCounts {
                unknown_schedule: 1,
                invalid_window: 2,
                unknown_altitude: 1,
                geometry_too_large: 1,
                invalid_position: 1,
                unsampled_possible_entry: 1,
                agl_band_ambiguous: 1,
            }
        );
    }

    // Tracks from different state epochs are not compared as if they were simultaneous: the
    // pair is counted refused, and each flight is still probed on its own.
    // REQ: OA-ENC-023, OA-REG-073
    #[test]
    fn a_pair_from_different_track_epochs_is_refused_and_counted() {
        let points = [point(200_000_000)];
        let a = flight(1, 0, 999_000, &points);
        let b = flight(2, 2_000_000, 1_000_000, &points);
        let cycle = cycle_of(&[entry(&a), entry(&b)], 10, NO_VOLUMES);
        assert_eq!((cycle.probed_flights, cycle.active_flights), (2, 2));
        assert_eq!(
            (
                cycle.pairs_probed,
                cycle.pairs_refused,
                cycle.pairs_prefiltered
            ),
            (0, 1, 0)
        );
        assert!(cycle.aircraft.iter().all(|row| row.alerts.is_empty()));
        // A pair the probe refused is a shortfall, not a clean cycle.
        assert_eq!(cycle.state, ProbeState::Degraded { shortfall: 1 });
    }

    // Both of a closing pair's rows carry the other flight, and a third flight that never
    // closes on either is not named.
    // REQ: OA-ENC-023, OA-REG-073
    #[test]
    fn a_closing_pair_names_each_other_and_a_third_is_not_named() {
        let (east, west, away) = (
            [point(200_000_000)],
            [point(-200_000_000)],
            [point(202_000_000)],
        );
        let a = flight(1, 0, 1_000_000, &east);
        let b = flight(2, 2_000_000, 1_000_000, &west);
        // Flight c starts where b does but flies east at a's speed, so it never closes on a.
        let c = flight(3, 2_000_000, 1_000_000, &away);
        let cycle = cycle_of(&[entry(&a), entry(&b), entry(&c)], 10, NO_VOLUMES);
        assert_eq!(
            cycle.pairs_probed + cycle.pairs_refused + cycle.pairs_prefiltered,
            3
        );
        let named = |index: usize| -> Vec<u32> {
            cycle.aircraft[index]
                .alerts
                .iter()
                .map(|alert| match &alert.target {
                    ProbeTarget::Aircraft(key) => key.aircraft_address,
                    ProbeTarget::Airspace { .. } | ProbeTarget::DeferredPairs { .. } => 0,
                })
                .collect()
        };
        assert!(named(0).contains(&2) && !named(0).contains(&3));
        assert!(named(1).contains(&1));
    }

    /// The position radius, millimetres, of a track 25 m (1 sigma) at its last report that has
    /// coasted `age_s` seconds on the tracker's own model: a velocity of 2 m/s (1 sigma) and its
    /// white acceleration density `H_Q_CV` grow the position variance of each axis by
    /// `age^2 * 4 + q * age^3 / 3`.
    fn coasted_r95_mm(age_s: f64) -> u32 {
        let variance = 25.0 * 25.0
            + age_s * age_s * 4.0
            + oa_track_core::params::H_Q_CV * age_s * age_s * age_s / 3.0;
        let c = [variance as f32, 0.0, variance as f32];
        (oa_track_core::r95_m_of(&c) * 1_000.0).round() as u32
    }

    fn entry_with_radius<'a>(input: &TrajectoryIssueInput<'a>, r95_mm: u32) -> CycleFlight<'a> {
        CycleFlight {
            r95_mm,
            ..entry(input)
        }
    }

    // Derivation: two flights 9,500 m apart on parallel tracks are 240 m outside the fixed 9,260 m.
    // Fresh tracks (a radius of 61 m each at their last report) widen the test to 9,382 m: clear.
    // One track last reported 30 s ago has coasted to a radius of 281 m on the tracker's model,
    // which widens it to 9,602 m: loss. The pair is probed both times (the prefilter reach is
    // wider), and the vertical value is not widened (the same pair 1,100 ft apart is clear).
    // Kills mutation: the radius left out of the limit, one flight's radius counted for both, or
    // the vertical value widened with it.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_9500_m_apart_is_clear_with_fresh_tracks_and_in_loss_when_one_has_coasted_30_s() {
        let points = [point(200_000_000)];
        let degrees_e7_per_m = 1e7 / 111_195.0;
        let mut high = spec(2, 0, 1_000_000);
        high.lat_e7 = (9_500.0 * degrees_e7_per_m) as i32;
        let b_points = [point_at(high.lat_e7, 200_000_000)];
        let a = flight(1, 0, 1_000_000, &points);
        let b = flight_of(&high, &b_points);
        let (fresh, old) = (coasted_r95_mm(0.0), coasted_r95_mm(30.0));
        assert!((60_000..62_000).contains(&fresh) && (280_000..282_000).contains(&old));
        let predicted = |cycle: &ProbeCycle| {
            cycle.aircraft.iter().any(|row| {
                row.alerts.iter().any(|alert| {
                    matches!(alert.target, ProbeTarget::Aircraft(_))
                        && alert.status == AlertStatus::Predicted
                })
            })
        };
        let both_fresh = cycle_of(
            &[entry_with_radius(&a, fresh), entry_with_radius(&b, fresh)],
            10,
            NO_VOLUMES,
        );
        assert_eq!(
            (both_fresh.pairs_probed, predicted(&both_fresh)),
            (1, false)
        );
        let one_old = cycle_of(
            &[entry_with_radius(&a, fresh), entry_with_radius(&b, old)],
            10,
            NO_VOLUMES,
        );
        assert_eq!((one_old.pairs_probed, predicted(&one_old)), (1, true));
        // Vertical separation of 1,100 ft keeps the pair clear whatever the radii are.
        let mut level = high;
        level.altitude_ft += 1_100;
        let level = flight_of(&level, &b_points);
        let apart = cycle_of(
            &[entry_with_radius(&a, old), entry_with_radius(&level, old)],
            10,
            NO_VOLUMES,
        );
        assert!(!predicted(&apart));
    }

    // Derivation: a flight with no position radius is not probed, and is counted under its own
    // name, whatever its route; one with a radius beside it is.
    // REQ: OA-REG-073
    #[test]
    fn a_flight_with_no_position_radius_is_refused_by_name_and_not_probed_as_if_exact() {
        let points = [point(200_000_000)];
        let a = flight(1, 0, 1_000_000, &points);
        let b = flight(2, 2_000_000, 1_000_000, &points);
        let cycle = cycle_of(
            &[entry_with_radius(&a, 0), entry_with_radius(&b, 50_000)],
            10,
            NO_VOLUMES,
        );
        assert_eq!(cycle.not_probed.no_uncertainty, 1);
        assert_eq!(cycle.probed_flights, 1);
        assert_eq!(cycle.aircraft[0].not_probed, Some(NotProbed::NoUncertainty));
        assert_eq!(cycle.aircraft[1].not_probed, None);
    }

    // Derivation: widening a pair's loss test by both radii never lets the prefilter or the
    // segment boxes leave out a pair the full probe finds in loss: every pair, at spacings from
    // inside the fixed value to well beyond it and radii up to 15 km, gives the same loss with
    // the boxes as the unskipped pair test of the sampled flights.
    // Kills mutation: a box not widened by its radius, or widened by too little.
    // REQ: OA-REG-073
    #[test]
    fn the_prefilters_never_leave_out_a_pair_the_widened_probe_finds_in_loss() {
        let points = [point(200_000_000)];
        let degrees_e7_per_m = 1e7 / 111_195.0;
        let mut scratch = ConflictProbeScratch::new();
        for offset_m in [8_000.0, 9_500.0, 12_000.0, 20_000.0, 31_000.0, 45_000.0] {
            for (ra_mm, rb_mm) in [
                (1, 1),
                (60_000, 281_000),
                (5_000_000, 9_000_000),
                (15_000_000, 15_000_000),
            ] {
                let mut high = spec(2, 0, 1_000_000);
                high.lat_e7 = (offset_m * degrees_e7_per_m) as i32;
                let b_points = [point_at(high.lat_e7, 200_000_000)];
                let a = flight(1, 0, 1_000_000, &points);
                let b = flight_of(&high, &b_points);
                let mut want = ProbeStatus::Clear;
                {
                    let mut sampled = |input: &TrajectoryIssueInput<'_>, r95_mm: u32| {
                        let mut out = EMPTY_PROBE_TRAJECTORY;
                        let mut legs = EMPTY_ROUTE_LEGS;
                        assert!(crate::conflict_probe::sample_active_trajectory_into(
                            input,
                            &mut scratch,
                            &mut out,
                            &mut legs
                        ));
                        out.r95_mm = r95_mm;
                        out
                    };
                    let (ta, tb) = (sampled(&a, ra_mm), sampled(&b, rb_mm));
                    // The same pair on the common axis, solved in every segment.
                    let merged = oa_ca::probe::probe_pair_unskipped(&ta, &tb, UNIFORM);
                    if merged.status == ProbeStatus::Loss {
                        want = ProbeStatus::Loss;
                    }
                }
                let cycle = cycle_of(
                    &[entry_with_radius(&a, ra_mm), entry_with_radius(&b, rb_mm)],
                    10,
                    NO_VOLUMES,
                );
                let found = cycle.aircraft.iter().any(|row| {
                    row.alerts.iter().any(|alert| {
                        matches!(alert.target, ProbeTarget::Aircraft(_))
                            && alert.status == AlertStatus::Predicted
                    })
                });
                assert_eq!(
                    found,
                    want == ProbeStatus::Loss,
                    "{offset_m} m {ra_mm} {rb_mm}"
                );
            }
        }
    }

    // REQ: OA-REG-073
    #[test]
    fn flights_past_the_capacity_are_listed_as_over_capacity_in_table_order() {
        let points = [point(200_000_000)];
        let (a, b, c) = (
            flight(1, 0, 1_000_000, &points),
            flight(2, 0, 1_000_000, &points),
            flight(3, 0, 1_000_000, &points),
        );
        let cycle = cycle_of(&[entry(&a), entry(&b), entry(&c)], 1, NO_VOLUMES);
        assert_eq!(cycle.active_flights, 3);
        assert_eq!(cycle.probed_flights, 1);
        assert_eq!(cycle.not_probed.over_capacity, 2);
        assert_eq!(cycle.aircraft.len(), 3);
        assert_eq!(cycle.aircraft[0].not_probed, None);
        assert_eq!(cycle.aircraft[1].key, b.key);
        assert_eq!(cycle.aircraft[2].key, c.key);
        assert!(cycle.aircraft[1..]
            .iter()
            .all(|row| row.not_probed == Some(NotProbed::OverCapacity)));
        // One more flight than the capacity is the boundary: all fit at exactly the capacity.
        let exact = cycle_of(&[entry(&a), entry(&b)], 2, NO_VOLUMES);
        assert_eq!(
            (exact.probed_flights, exact.not_probed.over_capacity),
            (2, 0)
        );
    }

    fn spread_flights(count: usize) -> Vec<[RoutePoint; 1]> {
        (0..count)
            .map(|n| [point_at(n as i32 * 10_000_000, 200_000_000)])
            .collect()
    }

    // The default profile's workspace reserves its tables and writes none of their pages before a
    // flight is probed (memory is written as it is used).
    // REQ: OA-REG-064
    #[test]
    fn a_default_profile_workspace_writes_no_pages_of_its_flight_tables_at_start() {
        if !in_own_process(
            "probe_cycle::tests::a_default_profile_workspace_writes_no_pages_of_its_flight_tables_at_start",
        ) {
            return;
        }
        let capacity = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE.max_flights;
        let workspace = ProbeWorkspace::new(capacity, MAX_PROBE_SOLVES_PER_CYCLE);
        assert_eq!(workspace.trajectories.capacity(), capacity);
        assert_eq!(workspace.segments.capacity(), capacity);
        assert_eq!(workspace.legs.capacity(), capacity);
        assert_eq!(workspace.trajectories.len(), 0);
        let reserved = capacity
            * (size_of::<ProbeTrajectory>() + size_of::<FlightSegments>() + size_of::<RouteLegs>());
        assert!(reserved > 100_000_000);
        let resident = tables_resident(&workspace);
        assert!(
            resident <= HUGE_PAGE_SLACK,
            "{resident} resident of {reserved} reserved"
        );
    }

    // After N flights are probed the tables' resident memory follows N, not the capacity, and the
    // tables neither move nor grow (no allocation in a step).
    // REQ: OA-REG-064
    #[test]
    fn probed_flights_write_the_tables_in_proportion_and_the_first_probe_allocates_nothing() {
        if !in_own_process(
            "probe_cycle::tests::probed_flights_write_the_tables_in_proportion_and_the_first_probe_allocates_nothing",
        ) {
            return;
        }
        let capacity = 8_192;
        let mut workspace = ProbeWorkspace::new(capacity, 64 * MIN_PAIR_SAMPLES);
        let before = (
            workspace.trajectories.as_ptr(),
            workspace.segments.as_ptr(),
            workspace.legs.as_ptr(),
            workspace.trajectories.capacity(),
            workspace.segments.capacity(),
            workspace.legs.capacity(),
        );
        let count = 40;
        let points = spread_flights(count);
        let inputs: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(n, p)| {
                flight_of(
                    &Spec {
                        lat_e7: n as i32 * 10_000_000,
                        ..spec(n as u32 + 1, 0, 1_000_000)
                    },
                    p,
                )
            })
            .collect();
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let cycle = probe_cycle(
            5,
            1_000_000,
            &flights,
            64 * MIN_PAIR_SAMPLES,
            (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        );
        assert_eq!(cycle.probed_flights, count as u32);
        assert_eq!(workspace.trajectories.len(), count);
        assert_eq!(workspace.segments.len(), count);
        assert_eq!(workspace.legs.len(), count);
        assert_eq!(
            before,
            (
                workspace.trajectories.as_ptr(),
                workspace.segments.as_ptr(),
                workspace.legs.as_ptr(),
                workspace.trajectories.capacity(),
                workspace.segments.capacity(),
                workspace.legs.capacity(),
            )
        );
        let used = count
            * (size_of::<ProbeTrajectory>() + size_of::<FlightSegments>() + size_of::<RouteLegs>());
        let resident = tables_resident(&workspace);
        assert!(resident >= used as u64 / 2, "{resident} for {used} written");
        assert!(
            resident <= used as u64 + 3 * PAGE_BYTES as u64 + HUGE_PAGE_SLACK,
            "{resident} resident for {used} written"
        );
        // A second cycle with fewer flights keeps what was written and writes nothing new.
        let again = probe_cycle(
            6,
            1_000_000,
            &flights[..10],
            64 * MIN_PAIR_SAMPLES,
            (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        );
        assert_eq!(again.probed_flights, 10);
        assert_eq!(workspace.trajectories.len(), count);
    }

    // After the console's prefault the tables' pages are resident, no table has an entry, and the
    // first probe of flights writes entries in place: no table moves or grows, and the cycle is the
    // one an unwritten workspace gives.
    // REQ: OA-REG-063
    #[test]
    fn the_first_probe_after_the_prefault_grows_no_table_and_changes_no_result() {
        if !in_own_process(
            "probe_cycle::tests::the_first_probe_after_the_prefault_grows_no_table_and_changes_no_result",
        ) {
            return;
        }
        let capacity = 8_192;
        let budget = 64 * MIN_PAIR_SAMPLES;
        let mut written = ProbeWorkspace::new(capacity, budget);
        let report = crate::memory_guard::prefault_all(&mut written);
        assert!(report.prefaulted_bytes > 115_000_000);
        assert_eq!(written.table_lengths(), (0, 0, 0));
        let three = capacity
            * (size_of::<ProbeTrajectory>() + size_of::<FlightSegments>() + size_of::<RouteLegs>());
        // Page granular, so each table's partial end pages count whole.
        let resident = tables_resident(&written);
        assert!(resident >= three as u64 && resident <= three as u64 + 3 * PAGE_BYTES as u64);
        let before = (
            written.trajectories.as_ptr(),
            written.segments.as_ptr(),
            written.legs.as_ptr(),
            written.trajectories.capacity(),
        );
        let points = spread_flights(12);
        let inputs: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(n, p)| {
                flight_of(
                    &Spec {
                        lat_e7: n as i32 * 10_000_000,
                        ..spec(n as u32 + 1, 0, 1_000_000)
                    },
                    p,
                )
            })
            .collect();
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let run = |workspace: &mut ProbeWorkspace| {
            probe_cycle(
                5,
                1_000_000,
                &flights,
                budget,
                (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
                workspace,
            )
        };
        let cycle = run(&mut written);
        assert_eq!(cycle, run(&mut ProbeWorkspace::new(capacity, budget)));
        assert_eq!(cycle.probed_flights, 12);
        assert_eq!(written.table_lengths(), (12, 12, 12));
        assert_eq!(
            before,
            (
                written.trajectories.as_ptr(),
                written.segments.as_ptr(),
                written.legs.as_ptr(),
                written.trajectories.capacity(),
            )
        );
    }

    // Every slot up to the capacity works and one flight more is refused, as with tables written
    // whole; the tables never grow past the capacity.
    // REQ: OA-REG-064
    #[test]
    fn the_full_capacity_is_probed_and_one_more_is_refused() {
        let capacity = 24;
        let points = spread_flights(capacity + 1);
        let inputs: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(n, p)| {
                flight_of(
                    &Spec {
                        lat_e7: n as i32 * 10_000_000,
                        ..spec(n as u32 + 1, 0, 1_000_000)
                    },
                    p,
                )
            })
            .collect();
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let budget = 64 * MIN_PAIR_SAMPLES;
        let mut workspace = ProbeWorkspace::new(capacity, budget);
        let full = probe_cycle(
            5,
            1_000_000,
            &flights[..capacity],
            budget,
            (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        );
        assert_eq!(
            (full.probed_flights, full.not_probed.over_capacity),
            (capacity as u32, 0)
        );
        assert_eq!(workspace.trajectories.len(), capacity);
        let over = probe_cycle(
            6,
            1_000_000,
            &flights,
            budget,
            (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        );
        assert_eq!(
            (over.probed_flights, over.not_probed.over_capacity),
            (capacity as u32, 1)
        );
        assert_eq!(
            over.aircraft[capacity].not_probed,
            Some(NotProbed::OverCapacity)
        );
        assert_eq!(workspace.trajectories.capacity(), capacity);
        assert_eq!(workspace.segments.len(), capacity);
        assert_eq!(workspace.legs.len(), capacity);
    }

    // The probe's capacity is the session's own flight-table ceiling.
    // REQ: OA-REG-073
    #[test]
    fn the_probe_capacity_is_the_session_flight_table_ceiling() {
        assert_eq!(MAX_PROBE_FLIGHTS, 8_192);
        assert!(
            MAX_PROBE_FLIGHTS >= crate::runtime::RegionalRunProfile::recorded_peak().max_flights
        );
        assert!(
            MAX_PROBE_FLIGHTS
                >= crate::runtime::RegionalRunProfile::recorded_peak()
                    .surveillance
                    .max_tracks
        );
    }

    // REQ: OA-REG-073
    #[test]
    fn spans_meet_agrees_with_a_brute_force_check_over_every_small_case() {
        for a_min in -4..=4i64 {
            for a_max in a_min..=4 {
                for b_min in -4..=4i64 {
                    for b_max in b_min..=4 {
                        for reach in 0..=3i64 {
                            let near = (a_min..=a_max)
                                .any(|p| (b_min..=b_max).any(|q| (p - q).abs() <= reach));
                            assert_eq!(
                                spans_meet(a_min, a_max, b_min, b_max, reach),
                                near,
                                "{a_min}..{a_max} {b_min}..{b_max} reach {reach}"
                            );
                        }
                    }
                }
            }
        }
    }

    // The cosine bound only ever widens the longitude reach.
    // REQ: OA-REG-073
    #[test]
    fn the_cosine_bound_never_exceeds_the_true_cosine() {
        for tenth_degree in 0..=800i64 {
            let lat_e7 = tenth_degree * 1_000_000;
            let degrees = tenth_degree as f64 / 10.0;
            let bound = cos_floor_hundredths(lat_e7) as f64 / 100.0;
            assert!(bound <= degrees.to_radians().cos(), "{degrees} degrees");
        }
        // The reach in degrees is at least the reach in metres at the poleward edge.
        for lat_e7 in [
            0i64,
            300_000_000,
            450_000_000,
            600_000_000,
            700_000_000,
            800_000_000,
        ] {
            let metres_per_e7_degree = 111_320.0 * (lat_e7 as f64 / 1e7).to_radians().cos() / 1e7;
            assert!(reach_lon_e7(lat_e7) as f64 * metres_per_e7_degree >= PREFILTER_REACH_M as f64);
        }
        assert!(reach_lat_e7() as f64 * 110_000.0 / 1e7 >= PREFILTER_REACH_M as f64);
    }

    // The cosine steps, pinned at each edge: a step at or below the edge, one unit above it.
    // REQ: OA-REG-073
    #[test]
    fn the_cosine_steps_hold_at_each_edge() {
        let steps = [
            (0, 86),
            (300_000_000, 86),
            (300_000_001, 70),
            (450_000_000, 70),
            (450_000_001, 50),
            (600_000_000, 50),
            (600_000_001, 34),
            (700_000_000, 34),
            (700_000_001, 17),
            (800_000_000, 17),
        ];
        for (lat_e7, cosine) in steps {
            assert_eq!(cos_floor_hundredths(lat_e7), cosine, "{lat_e7}");
        }
        // The longitude reach is the metre reach over the cosine, rounded up: at 86 hundredths
        // 11,187 m is 1,187,... e7 degrees of longitude.
        assert_eq!(reach_lat_e7(), 1_017_000);
        // Rounded up: the 0.50 step divides the metre reach exactly, the others leave a remainder.
        for (lat_e7, reach) in [
            (0, 1_182_559),
            (400_000_000, 1_452_858),
            (500_000_000, 2_034_000),
            (650_000_000, 2_991_177),
            (800_000_000, 5_982_353),
        ] {
            assert_eq!(reach_lon_e7(lat_e7), reach, "{lat_e7}");
        }
        assert_eq!(
            reach_lon_e7(0),
            (11_187 * 100_000 + 11 * 86 - 1) / (11 * 86)
        );
        assert_eq!(
            reach_lon_e7(800_000_000),
            (11_187 * 100_000 + 11 * 17 - 1) / (11 * 17)
        );
    }

    // The polar and antimeridian guards switch on one unit past their limits, not at them.
    // REQ: OA-REG-073
    #[test]
    fn the_polar_and_antimeridian_guards_switch_on_just_past_their_limits() {
        let edge_lat = PREFILTER_MAX_LAT_E7 - reach_lat_e7();
        let origin = box_at(0, 0, 0);
        // A box far in longitude is skipped while its widened latitude is within the limit.
        assert!(!boxes_may_conflict(
            &box_at(edge_lat, 500_000_000, 0),
            &box_at(edge_lat, 0, 0)
        ));
        assert!(boxes_may_conflict(
            &box_at(edge_lat + 1, 500_000_000, 0),
            &box_at(edge_lat + 1, 0, 0)
        ));
        assert!(!boxes_may_conflict(
            &box_at(0, PREFILTER_MAX_LON_E7, 0),
            &origin
        ));
        assert!(boxes_may_conflict(
            &box_at(0, PREFILTER_MAX_LON_E7 + 1, 0),
            &origin
        ));
    }

    fn box_at(lat: i64, lon: i64, alt: i64) -> FlightBox {
        FlightBox {
            lat_min: lat,
            lat_max: lat,
            lon_min: lon,
            lon_max: lon,
            alt_min: alt,
            alt_max: alt,
        }
    }

    // Boxes that just touch the reach are probed; boxes that just miss it are not, on each axis.
    // REQ: OA-REG-073
    #[test]
    fn boxes_exactly_at_the_reach_are_probed_and_one_unit_beyond_are_not() {
        // The reach is the development values widened: 1.1 of each, plus a margin.
        assert_eq!((PREFILTER_REACH_M, PREFILTER_REACH_FT), (11_187, 1_201));
        let base = box_at(0, 0, 10_000);
        let (dlat, dlon) = (reach_lat_e7(), reach_lon_e7(dlat_top(0)));
        assert!(boxes_may_conflict(&base, &box_at(dlat, 0, 10_000)));
        assert!(!boxes_may_conflict(&base, &box_at(dlat + 1, 0, 10_000)));
        assert!(boxes_may_conflict(&base, &box_at(-dlat, 0, 10_000)));
        assert!(!boxes_may_conflict(&base, &box_at(-dlat - 1, 0, 10_000)));
        let lon_top = dlat_top(0);
        assert_eq!(reach_lon_e7(lon_top), dlon);
        assert!(boxes_may_conflict(&base, &box_at(0, dlon, 10_000)));
        assert!(!boxes_may_conflict(&base, &box_at(0, dlon + 1, 10_000)));
        assert!(boxes_may_conflict(&base, &box_at(0, -dlon, 10_000)));
        assert!(!boxes_may_conflict(&base, &box_at(0, -dlon - 1, 10_000)));
        assert!(boxes_may_conflict(
            &base,
            &box_at(0, 0, 10_000 + PREFILTER_REACH_FT)
        ));
        assert!(!boxes_may_conflict(
            &base,
            &box_at(0, 0, 10_000 + PREFILTER_REACH_FT + 1)
        ));
        assert!(boxes_may_conflict(
            &base,
            &box_at(0, 0, 10_000 - PREFILTER_REACH_FT)
        ));
        assert!(!boxes_may_conflict(
            &base,
            &box_at(0, 0, 10_000 - PREFILTER_REACH_FT - 1)
        ));
    }

    /// The latitude bound `boxes_may_conflict` uses for boxes at latitude 0.
    fn dlat_top(lat: i64) -> i64 {
        lat.abs() + reach_lat_e7()
    }

    // An unknown altitude, a polar box and a box near the antimeridian are always probed.
    // REQ: OA-REG-073
    #[test]
    fn unbounded_altitude_poles_and_the_antimeridian_are_never_prefiltered() {
        let far_alt = box_at(0, 0, 10_000_000);
        let unknown = FlightBox {
            alt_min: i64::MIN,
            alt_max: i64::MAX,
            ..box_at(0, 0, 0)
        };
        assert!(!boxes_may_conflict(&box_at(0, 0, 0), &far_alt));
        assert!(boxes_may_conflict(&unknown, &far_alt));
        let far_lat = box_at(500_000_000, 0, 0);
        assert!(!boxes_may_conflict(&box_at(0, 0, 0), &far_lat));
        assert!(boxes_may_conflict(
            &box_at(800_000_000, 0, 0),
            &box_at(-800_000_000, 1_000_000_000, 0)
        ));
        assert!(boxes_may_conflict(
            &box_at(0, 1_795_000_000, 0),
            &box_at(0, -1_795_000_000, 0)
        ));
        assert!(!boxes_may_conflict(
            &box_at(0, 1_700_000_000, 0),
            &box_at(0, -1_700_000_000, 0)
        ));
    }

    // A box is the extent of the sampled path, so pairs far apart in height are prefiltered and
    // pairs at one height are not.
    // REQ: OA-REG-073
    #[test]
    fn a_flights_box_is_its_paths_extent_and_height_separates_pairs() {
        let points = [point(200_000_000)];
        let mut scratch = ConflictProbeScratch::new();
        let low = flight(1, 0, 1_000_000, &points);
        let extent = FlightBox::of(sample_active_trajectory(&low, &mut scratch).unwrap());
        assert_eq!((extent.alt_min, extent.alt_max), (10_000, 10_000));
        assert_eq!((extent.lat_min, extent.lat_max), (0, 0));
        assert_eq!(extent.lon_min, 0);
        assert!(extent.lon_max > 1_000_000, "{}", extent.lon_max);
        let mut high = spec(2, 0, 1_000_000);
        high.altitude_ft = 30_000;
        let apart = cycle_of(
            &[entry(&low), entry(&flight_of(&high, &points))],
            10,
            NO_VOLUMES,
        );
        assert_eq!((apart.pairs_prefiltered, apart.pairs_probed), (1, 0));
        let level = cycle_of(
            &[entry(&low), entry(&flight(2, 0, 1_000_000, &points))],
            10,
            NO_VOLUMES,
        );
        assert_eq!((level.pairs_prefiltered, level.pairs_probed), (0, 1));
    }

    /// Deterministic pseudo-random sequence.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn between(&mut self, low: i64, high: i64) -> i64 {
            low + i64::try_from(self.next() % u64::try_from(high - low + 1).unwrap()).unwrap()
        }
    }

    fn random_spec(rng: &mut Lcg, number: u32, near: Option<&Spec>) -> (Spec, [RoutePoint; 1]) {
        let (lat_e7, lon_e7) = match near {
            Some(base) => (
                i32::try_from(i64::from(base.lat_e7) + rng.between(-1_500_000, 1_500_000)).unwrap(),
                i32::try_from(i64::from(base.lon_e7) + rng.between(-1_500_000, 1_500_000)).unwrap(),
            ),
            None => (
                i32::try_from(rng.between(-600_000_000, 600_000_000)).unwrap(),
                i32::try_from(rng.between(-1_700_000_000, 1_700_000_000)).unwrap(),
            ),
        };
        let heading = rng.between(0, 359) as f64;
        let (d_lat, d_lon) = (heading.to_radians().cos(), heading.to_radians().sin());
        let dest = point_at(
            i32::try_from(i64::from(lat_e7) + (d_lat * 20_000_000.0) as i64).unwrap(),
            i32::try_from(i64::from(lon_e7) + (d_lon * 20_000_000.0) as i64).unwrap(),
        );
        let altitude_ft = match near {
            Some(base) => base.altitude_ft + i32::try_from(rng.between(-900, 900)).unwrap(),
            None => i32::try_from(rng.between(15_000, 35_000)).unwrap(),
        };
        (
            Spec {
                number,
                lat_e7,
                lon_e7,
                speed_mmps: u32::try_from(rng.between(80_000, 250_000)).unwrap(),
                altitude_ft,
                vertical_rate_fpm: i32::try_from(rng.between(-2, 2) * 1_000).unwrap(),
                state_ms: 1_000_000,
            },
            [dest],
        )
    }

    // The prefilter never skips a pair the full probe alerts on. Random synthetic pairs near each
    // other (so many alert) and far apart (so many are skipped) are run through both.
    // REQ: OA-ENC-023, OA-REG-073
    #[test]
    fn the_prefilter_never_skips_a_pair_the_full_probe_alerts_on() {
        let mut rng = Lcg(0x5eed_0001);
        let mut scratch = ConflictProbeScratch::new();
        let (mut losses, mut skipped, mut clear_probed) = (0, 0, 0);
        for round in 0..2_400u32 {
            let (spec_a, points_a) = random_spec(&mut rng, 1, None);
            let near = (round % 3 != 2).then_some(spec_a);
            let (spec_b, points_b) = random_spec(&mut rng, 2, near.as_ref());
            let (a, b) = (flight_of(&spec_a, &points_a), flight_of(&spec_b, &points_b));
            let (Some(ta), Some(tb)) = (
                sample_active_trajectory(&a, &mut scratch).map(FlightBox::of),
                sample_active_trajectory(&b, &mut scratch).map(FlightBox::of),
            ) else {
                continue;
            };
            let (box_a, box_b) = (ta, tb);
            let probed = boxes_may_conflict(&box_a, &box_b);
            assert_eq!(probed, boxes_may_conflict(&box_b, &box_a), "symmetric");
            let result = probe_active_pair(&a, &b, &mut scratch);
            if result.status == ProbeStatus::Loss {
                losses += 1;
                assert!(probed, "round {round}: a pair that alerts was prefiltered");
            }
            if probed {
                clear_probed += usize::from(result.status == ProbeStatus::Clear);
            } else {
                skipped += 1;
            }
        }
        // Not vacuous: many pairs alert, many are skipped, and many probed pairs are clear.
        assert!(losses >= 100, "{losses} losses");
        assert!(skipped >= 200, "{skipped} skipped");
        assert!(clear_probed >= 100, "{clear_probed} clear but probed");
    }

    // A pair whose closest approach is just inside the horizontal value alerts and is probed;
    // just outside it is clear; the reach leaves room on both sides.
    // REQ: OA-ENC-023, OA-REG-073
    #[test]
    fn a_pair_just_inside_and_just_outside_the_horizontal_value_is_probed() {
        let points = [point(200_000_000)];
        let mut scratch = ConflictProbeScratch::new();
        // Two eastbound flights at one speed, 0.1 degree of latitude is about 11.1 km: use
        // offsets in e7 degrees that give a track separation just under and over 9,260 m.
        let degrees_e7_per_m = 1e7 / 111_195.0;
        for (offset_m, expect_loss) in [(9_100.0, true), (9_500.0, false)] {
            let mut high = spec(2, 0, 1_000_000);
            high.lat_e7 = (offset_m * degrees_e7_per_m) as i32;
            let a = flight(1, 0, 1_000_000, &points);
            let b_points = [point_at(high.lat_e7, 200_000_000)];
            let b = flight_of(&high, &b_points);
            let result = probe_active_pair(&a, &b, &mut scratch);
            assert_eq!(
                result.status == ProbeStatus::Loss,
                expect_loss,
                "{offset_m} m"
            );
            let box_a = FlightBox::of(sample_active_trajectory(&a, &mut scratch).unwrap());
            let box_b = FlightBox::of(sample_active_trajectory(&b, &mut scratch).unwrap());
            assert!(boxes_may_conflict(&box_a, &box_b), "{offset_m} m is probed");
        }
        // Well beyond the reach the pair is skipped, and the probe agrees it is clear.
        let mut far = spec(2, 0, 1_000_000);
        far.lat_e7 = (30_000.0 * degrees_e7_per_m) as i32;
        let far_points = [point_at(far.lat_e7, 200_000_000)];
        let b = flight_of(&far, &far_points);
        let a = flight(1, 0, 1_000_000, &points);
        let box_a = FlightBox::of(sample_active_trajectory(&a, &mut scratch).unwrap());
        let box_b = FlightBox::of(sample_active_trajectory(&b, &mut scratch).unwrap());
        assert!(!boxes_may_conflict(&box_a, &box_b));
        assert_eq!(
            probe_active_pair(&a, &b, &mut scratch).status,
            ProbeStatus::Clear
        );
        let cycle = cycle_of(&[entry(&a), entry(&b)], 10, NO_VOLUMES);
        assert_eq!(
            (
                cycle.pairs_prefiltered,
                cycle.pairs_probed,
                cycle.pairs_refused
            ),
            (1, 0, 0)
        );
    }

    fn deferred_counts(cycle: &ProbeCycle) -> Vec<u32> {
        cycle
            .aircraft
            .iter()
            .map(|row| {
                row.alerts
                    .iter()
                    .map(|alert| match alert.target {
                        ProbeTarget::DeferredPairs { count } => count,
                        _ => 0,
                    })
                    .sum()
            })
            .collect()
    }

    /// Four flights at lat 0 on `lons` (e7), all eastbound at one speed.
    fn row_of_flights<'a>(lons: &[i32], points: &'a [RoutePoint]) -> Vec<TrajectoryIssueInput<'a>> {
        lons.iter()
            .enumerate()
            .map(|(index, lon)| flight(u32::try_from(index).unwrap() + 1, *lon, 1_000_000, points))
            .collect()
    }

    // Exactly at the budget every pair is evaluated and the cycle is complete; one over, one pair
    // is deferred, the cycle is degraded with that count, and both its flights say so.
    // REQ: OA-REG-073
    #[test]
    fn a_cycle_exactly_at_the_pair_budget_is_complete_and_one_over_is_degraded() {
        let points = [point(200_000_000)];
        let inputs = row_of_flights(&[0, 40_000, 80_000, 80_500], &points);
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let full = cycle_with(&flights, 4, 6, NO_VOLUMES);
        assert_eq!((full.pairs_probed, full.pairs_deferred), (6, 0));
        assert_eq!(full.state, ProbeState::Complete);
        assert!(deferred_counts(&full).iter().all(|count| *count == 0));
        let over = cycle_with(&flights, 4, 5, NO_VOLUMES);
        assert_eq!((over.pairs_probed, over.pairs_deferred), (5, 1));
        assert_eq!(over.state, ProbeState::Degraded { shortfall: 1 });
        // The pair left out is the farthest apart, flights 1 and 4.
        assert_eq!(deferred_counts(&over), vec![1, 0, 0, 1]);
        for row in [&over.aircraft[0], &over.aircraft[3]] {
            // Flight 4 also has the dated alert of its close pair with flight 3, listed first.
            let last = row.alerts.last().unwrap();
            assert_eq!(last.status, AlertStatus::NotEvaluated);
            assert_eq!(last.target, ProbeTarget::DeferredPairs { count: 1 });
            assert_eq!(last.time_to_loss_ms, None);
        }
    }

    // Over budget the pairs of smallest separation are evaluated first, wherever they are in the
    // table.
    // REQ: OA-REG-073
    #[test]
    fn over_budget_the_closest_pairs_are_evaluated_first_whatever_their_table_order() {
        let points = [point(200_000_000)];
        let inputs = row_of_flights(&[0, 40_000, 80_000, 80_500], &points);
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let one = cycle_with(&flights, 4, 1, NO_VOLUMES);
        assert_eq!((one.pairs_probed, one.pairs_deferred), (1, 5));
        // Flights 3 and 4 are the closest pair: they were evaluated, the others deferred.
        assert_eq!(deferred_counts(&one), vec![3, 3, 2, 2]);
        let three = cycle_with(&flights, 4, 3, NO_VOLUMES);
        // The next closest are 1-2, 2-3 (4 million apart) and then 3-4 is first; flights 1-3 and
        // 2-4 follow at about 8 and 4 million: the three nearest are 3-4, 2-3 and 2-4 or 1-2.
        assert_eq!(three.pairs_probed, 3);
        assert_eq!(three.pairs_deferred, 3);
        assert_eq!(deferred_counts(&three).iter().sum::<u32>(), 6);
    }

    // Equal separations are broken by the lower flight address, then the higher.
    // REQ: OA-REG-073
    #[test]
    fn equal_separations_are_broken_by_the_lower_address_then_the_higher() {
        let points = [point(200_000_000)];
        // Flight 1 in the middle; 2 and 3 equally far either side; 2 and 3 are twice as far apart.
        let inputs = row_of_flights(&[0, 100_000, -100_000], &points);
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let cycle = cycle_with(&flights, 3, 1, NO_VOLUMES);
        // Flights 1-2 (addresses 1, 2) beat 1-3 (1, 3), and both beat 2-3.
        assert_eq!(deferred_counts(&cycle), vec![1, 1, 2]);
        // Table order does not decide it: the same flights listed in another order.
        let reordered = [flights[2].key, flights[0].key, flights[1].key];
        let shuffled: Vec<_> = [&inputs[2], &inputs[0], &inputs[1]]
            .into_iter()
            .map(|input| entry(input))
            .collect();
        let cycle = cycle_with(&shuffled, 3, 1, NO_VOLUMES);
        let by_key = |key| {
            cycle
                .aircraft
                .iter()
                .position(|row| row.key == key)
                .unwrap()
        };
        assert_eq!(deferred_counts(&cycle)[by_key(reordered[0])], 2);
        assert_eq!(deferred_counts(&cycle)[by_key(reordered[1])], 1);
        assert_eq!(deferred_counts(&cycle)[by_key(reordered[2])], 1);
    }

    // A deferred pair is never reported clear: with no budget a converging pair has no alert and
    // no clear count, and each of its flights says its pairs were not evaluated.
    // REQ: OA-REG-073
    #[test]
    fn a_deferred_converging_pair_is_never_reported_clear() {
        let (east, west) = ([point(200_000_000)], [point(-200_000_000)]);
        let a = flight(1, 0, 1_000_000, &east);
        let b = flight(2, 2_000_000, 1_000_000, &west);
        let flights = [entry(&a), entry(&b)];
        let none = cycle_with(&flights, 2, 0, NO_VOLUMES);
        assert_eq!((none.pairs_probed, none.pairs_refused), (0, 0));
        assert_eq!(none.pairs_deferred, 1);
        assert_eq!(none.state, ProbeState::Degraded { shortfall: 1 });
        for row in &none.aircraft {
            assert!(row
                .alerts
                .iter()
                .all(|alert| alert.status == AlertStatus::NotEvaluated));
            assert_eq!(row.alerts.len(), 1);
            assert_eq!(
                row.alerts[0].target,
                ProbeTarget::DeferredPairs { count: 1 }
            );
        }
        // With the budget the same pair alerts, and nothing is deferred.
        let done = cycle_with(&flights, 2, 1, NO_VOLUMES);
        assert_eq!(done.pairs_deferred, 0);
        assert!(done
            .aircraft
            .iter()
            .all(|row| row.alerts.len() == 1 && row.alerts[0].status == AlertStatus::Predicted));
    }

    // A flight's not-evaluated entry sorts after its dated alerts and its unresolved ones.
    // REQ: OA-REG-073
    #[test]
    fn a_not_evaluated_entry_is_listed_after_dated_and_unresolved_alerts() {
        let (east, west) = ([point(200_000_000)], [point(-200_000_000)]);
        let a = flight(1, 0, 1_000_000, &east);
        let b = flight(2, 2_000_000, 1_000_000, &west);
        let c = flight(3, 6_000_000, 1_000_000, &west);
        let mut unresolved = volume_of(crossing_area(), SuaSchedule::Continuous);
        unresolved.floor_msl_ft = model::ALT_UNKNOWN;
        let dated = volume_of(crossing_area(), SuaSchedule::Unknown);
        let flights = [entry(&a), entry(&b), entry(&c)];
        let cycle = cycle_with(&flights, 3, 1, &[unresolved, dated]);
        let alerts = &cycle.aircraft[0].alerts;
        let statuses: Vec<_> = alerts.iter().map(|alert| alert.status).collect();
        assert_eq!(
            statuses,
            vec![
                AlertStatus::Predicted,
                AlertStatus::ScheduleUnknown,
                AlertStatus::Unresolved(SuaRefusal::UnknownAltitude),
                AlertStatus::NotEvaluated,
            ]
        );
    }

    // Flights far apart are prefiltered, not deferred, and do not use the budget.
    // REQ: OA-REG-073
    #[test]
    fn prefiltered_pairs_do_not_use_the_pair_budget() {
        let points = [point(200_000_000)];
        let inputs = row_of_flights(&[0, 0], &points);
        let mut far_spec = spec(3, 500_000_000, 1_000_000);
        far_spec.lat_e7 = 400_000_000;
        let far = flight_of(&far_spec, &points);
        let flights = [entry(&inputs[0]), entry(&inputs[1]), entry(&far)];
        let cycle = cycle_with(&flights, 3, 1, NO_VOLUMES);
        assert_eq!(cycle.pairs_prefiltered, 2);
        assert_eq!((cycle.pairs_probed, cycle.pairs_deferred), (1, 0));
        assert_eq!(cycle.state, ProbeState::Complete);
    }

    // The ordering key: the separation of the current positions, east-west scaled by the cosine
    // step of the mean latitude, across the antimeridian the short way.
    // REQ: OA-REG-073
    #[test]
    fn the_separation_key_orders_by_north_south_and_scaled_east_west_distance() {
        let at = |lat: i32, lon: i32| FlightNow {
            lat_e7: lat,
            lon_e7: lon,
            ..FlightNow::default()
        };
        assert_eq!(separation_key(&at(0, 0), &at(0, 0)), 0);
        assert_eq!(separation_key(&at(0, 0), &at(3_000, 0)), 9_000_000);
        // At the equator the east-west part is scaled by the 0.86 floor of the cosine.
        assert_eq!(separation_key(&at(0, 0), &at(0, 3_000)), 2_580 * 2_580);
        // Symmetric.
        assert_eq!(
            separation_key(&at(100, -200), &at(-300, 400)),
            separation_key(&at(-300, 400), &at(100, -200))
        );
        // Across the antimeridian the short way: 0.0001 degree apart, not 359.9999.
        assert_eq!(
            separation_key(&at(0, 1_799_999_000), &at(0, -1_799_999_000)),
            separation_key(&at(0, 0), &at(0, 2_000)),
        );
        // At 60 degrees north the same longitude difference counts for less than at the equator.
        assert!(
            separation_key(&at(600_000_000, 0), &at(600_000_000, 3_000))
                < separation_key(&at(0, 0), &at(0, 3_000))
        );
    }

    fn area_of(ring: &[(i32, i32)]) -> Area {
        let rings: [&[(i32, i32)]; 1] = [ring];
        build_area_e7(&rings, 0.0).expect("test polygon")
    }

    /// A small box across the flight's path at longitude 0.39 to 0.42 degrees.
    fn crossing_area() -> Area {
        area_of(&[
            (-100_000, 3_900_000),
            (-100_000, 4_200_000),
            (100_000, 4_200_000),
            (100_000, 3_900_000),
        ])
    }

    fn volume_of(area: Area, schedule: SuaSchedule) -> SuaVolume {
        SuaVolume {
            designation: "R-1".into(),
            area,
            floor_msl_ft: 9_000,
            ceiling_msl_ft: 11_000,
            agl: AglLimits::default(),
            schedule,
            sua_id: None,
            controller: None,
        }
    }

    fn crossing_cycle(volume: SuaVolume) -> ProbeCycle {
        let points = [point(200_000_000)];
        let a = flight(1, 0, 1_000_000, &points);
        cycle_of(&[entry(&a)], 10, &[volume])
    }

    // REQ: OA-REG-073
    #[test]
    fn a_continuous_volume_gives_a_predicted_entry_and_an_inactive_one_none() {
        let cycle = crossing_cycle(volume_of(crossing_area(), SuaSchedule::Continuous));
        let alert = &cycle.aircraft[0].alerts[0];
        assert_eq!(alert.status, AlertStatus::Predicted);
        let time = alert.time_to_loss_ms.unwrap();
        assert!((300_000..600_000).contains(&time), "{time}");
        assert_eq!(cycle.sua_refused, SuaRefusalCounts::default());
        let cycle = crossing_cycle(volume_of(crossing_area(), SuaSchedule::Inactive));
        assert!(cycle.aircraft[0].alerts.is_empty());
        assert_eq!(cycle.sua_inactive, 1);
    }

    // RULESET S1: a volume of unknown schedule is never read as no conflict.
    // REQ: OA-REG-073
    #[test]
    fn a_path_entering_a_volume_of_unknown_schedule_carries_an_entry_marked_unknown() {
        let cycle = crossing_cycle(volume_of(crossing_area(), SuaSchedule::Unknown));
        let alerts = &cycle.aircraft[0].alerts;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].status, AlertStatus::ScheduleUnknown);
        assert_eq!(
            alerts[0].target,
            ProbeTarget::Airspace {
                index: 0,
                designation: "R-1".into()
            }
        );
        let time = alerts[0].time_to_loss_ms.unwrap();
        assert!((300_000..600_000).contains(&time), "{time}");
        assert_eq!(cycle.sua_refused.unknown_schedule, 1);
        // A volume the path does not enter gives no entry, whatever its schedule.
        let aside = area_of(&[
            (3_000_000, 3_900_000),
            (3_000_000, 4_200_000),
            (3_200_000, 4_200_000),
            (3_200_000, 3_900_000),
        ]);
        let cycle = crossing_cycle(volume_of(aside, SuaSchedule::Unknown));
        assert!(cycle.aircraft[0].alerts.is_empty());
        assert_eq!(cycle.sua_refused, SuaRefusalCounts::default());
    }

    fn only_alert(cycle: &ProbeCycle) -> &ProbeAlert {
        assert_eq!(cycle.aircraft[0].alerts.len(), 1);
        &cycle.aircraft[0].alerts[0]
    }

    /// A volume over `crossing_area` whose floor and ceiling are `floor_ft` and `ceiling_ft` above
    /// the ground (`None`: 9,000 or 11,000 ft MSL), on terrain spanning `terrain_ft`.
    fn agl_volume(
        floor_ft: Option<i32>,
        ceiling_ft: Option<i32>,
        terrain_ft: Option<(i32, i32)>,
    ) -> SuaVolume {
        let mut volume = volume_of(crossing_area(), SuaSchedule::Continuous);
        if floor_ft.is_some() {
            volume.floor_msl_ft = model::ALT_UNKNOWN;
        }
        if ceiling_ft.is_some() {
            volume.ceiling_msl_ft = model::ALT_UNKNOWN;
        }
        volume.agl = AglLimits {
            floor_ft,
            ceiling_ft,
            terrain_ft,
        };
        volume
    }

    // Derivation: the flight crosses at 10,000 ft. On flat terrain of 2,000 ft a volume from 7,000
    // to 9,000 ft above the ground is the volume from 9,000 to 11,000 ft MSL and gives the same
    // entry (same time), and the volume from 8,000 above the ground is one from 10,000 MSL: the
    // flight is at its floor and enters, and from 8,001 it is below it and is clear (as the MSL
    // volumes are). On terrain of 1,000 to 3,000 ft a floor of 8,000 above the ground is from 9,000
    // to 11,000 MSL and the flight's 10,000 ft is between the two ends: ambiguous, and so for a
    // ceiling of 8,000 above the ground (9,000 to 11,000) over a floor in MSL; a floor of 10,000
    // above the ground (11,000 to 13,000) has the flight below it, a ceiling of 6,500 (7,500 to
    // 9,500) has it above, both clear; a floor of 5,000 (6,000 to 8,000) with a ceiling of 9,000
    // (10,000 to 12,000) has it surely inside, an entry. With no terrain the limit is unknown.
    //
    // Kills mutation: the terrain added to the wrong end or the ends of the interval swapped, the
    // floor read against the ceiling's terrain, an ambiguous altitude taken for an entry or for
    // clear, the equal case at either end of the interval, a missing terrain taken for sea level
    // (0 ft would put the floor of 7,000 at 7,000 MSL and the flight inside).
    // REQ: OA-REG-073
    #[test]
    fn a_limit_above_the_ground_is_read_against_the_terrain_under_the_volume() {
        let flat = Some((2_000, 2_000));
        let same = |floor, ceiling, msl_floor: i32, msl_ceiling: i32| {
            let agl = crossing_cycle(agl_volume(floor, ceiling, flat));
            let mut volume = volume_of(crossing_area(), SuaSchedule::Continuous);
            volume.floor_msl_ft = msl_floor;
            volume.ceiling_msl_ft = msl_ceiling;
            let msl = crossing_cycle(volume);
            assert_eq!(agl.aircraft[0].alerts, msl.aircraft[0].alerts);
            assert_eq!(agl.sua_refused, msl.sua_refused);
            agl
        };
        let both = same(Some(7_000), Some(9_000), 9_000, 11_000);
        assert_eq!(only_alert(&both).status, AlertStatus::Predicted);
        let at_floor = same(Some(8_000), None, 10_000, 11_000);
        assert_eq!(only_alert(&at_floor).status, AlertStatus::Predicted);
        let below = same(Some(8_001), None, 10_001, 11_000);
        assert!(below.aircraft[0].alerts.is_empty());
        let at_ceiling = same(None, Some(8_000), 9_000, 10_000);
        assert_eq!(only_alert(&at_ceiling).status, AlertStatus::Predicted);
        let above = same(None, Some(7_999), 9_000, 9_999);
        assert!(above.aircraft[0].alerts.is_empty());

        let sloped = Some((1_000, 3_000));
        let ambiguous = AlertStatus::Unresolved(SuaRefusal::AglBandAmbiguous);
        let cycle = crossing_cycle(agl_volume(Some(8_000), None, sloped));
        assert_eq!(only_alert(&cycle).status, ambiguous);
        assert_eq!(only_alert(&cycle).time_to_loss_ms, None);
        assert_eq!(cycle.sua_refused.agl_band_ambiguous, 1);
        assert_eq!(cycle.sua_refused.unknown_altitude, 0);
        let cycle = crossing_cycle(agl_volume(None, Some(8_000), sloped));
        assert_eq!(only_alert(&cycle).status, ambiguous);
        let cycle = crossing_cycle(agl_volume(Some(10_000), None, sloped));
        assert!(cycle.aircraft[0].alerts.is_empty());
        assert_eq!(cycle.sua_refused, SuaRefusalCounts::default());
        let cycle = crossing_cycle(agl_volume(None, Some(6_500), sloped));
        assert!(cycle.aircraft[0].alerts.is_empty());
        let cycle = crossing_cycle(agl_volume(Some(5_000), Some(9_000), sloped));
        assert_eq!(only_alert(&cycle).status, AlertStatus::Predicted);

        // No terrain under the volume: the limit is unknown, as before.
        let cycle = crossing_cycle(agl_volume(Some(7_000), None, None));
        assert_eq!(
            only_alert(&cycle).status,
            AlertStatus::Unresolved(SuaRefusal::UnknownAltitude)
        );
        assert_eq!(cycle.sua_refused.unknown_altitude, 1);
        assert_eq!(cycle.sua_refused.agl_band_ambiguous, 0);
    }

    // Derivation: the note of a volume with a limit above the ground names the terrain span or says
    // no terrain is loaded; a volume in MSL has none. `bands` is an interval of no width for MSL
    // limits and the terrain added to the feet for a limit above the ground.
    //
    // Kills mutation: the terrain's ends swapped in the interval or in the note, a note for an MSL
    // volume.
    // REQ: OA-REG-073
    #[test]
    fn a_volume_says_why_its_altitude_is_an_interval_or_unknown() {
        let sloped = agl_volume(Some(8_000), None, Some((1_000, 3_000)));
        assert_eq!(sloped.bands(), ((9_000, 11_000), (11_000, 11_000)));
        assert_eq!(
            sloped.altitude_note().as_deref(),
            Some("AGL limit, terrain under the volume spans 1000 to 3000 ft")
        );
        let bare = agl_volume(None, Some(8_000), None);
        assert_eq!(
            bare.bands(),
            ((9_000, 9_000), (model::ALT_UNKNOWN, model::ALT_UNKNOWN))
        );
        assert_eq!(
            bare.altitude_note().as_deref(),
            Some("AGL limit, no terrain loaded under the volume")
        );
        let msl = volume_of(crossing_area(), SuaSchedule::Continuous);
        assert_eq!(msl.bands(), ((9_000, 9_000), (11_000, 11_000)));
        assert_eq!(msl.altitude_note(), None);
    }

    // Derivation: the terrain is asked for the volume's box widened by the margin on each side
    // (0.05 degree), only for a volume with a limit above the ground; a box with no terrain leaves
    // the limit unknown; the count is the volumes given terrain.
    //
    // Kills mutation: the margin left off or taken away from one side, an MSL volume given terrain.
    // REQ: OA-REG-073
    #[test]
    fn the_terrain_is_read_over_the_volumes_box_widened_by_the_margin() {
        let mut volumes = vec![
            agl_volume(Some(1_000), None, None),
            volume_of(crossing_area(), SuaSchedule::Continuous),
            agl_volume(None, Some(1_000), None),
        ];
        let bbox = volumes[0].area.bbox.unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let set = set_terrain_under_volumes(&mut volumes, |south, north, west, east| {
            asked.borrow_mut().push((south, north, west, east));
            (asked.borrow().len() == 1).then_some((10, 20))
        });
        assert_eq!(set, 1);
        let margin = SUA_BOX_MARGIN_DEG;
        let want = (
            bbox.min_lat - margin,
            bbox.max_lat + margin,
            bbox.min_lon - margin,
            bbox.max_lon + margin,
        );
        assert_eq!(*asked.borrow(), vec![want, want]);
        assert_eq!(volumes[0].agl.terrain_ft, Some((10, 20)));
        assert_eq!(volumes[1].agl.terrain_ft, None);
        assert_eq!(volumes[2].agl.terrain_ft, None);
    }

    // Each other airspace refusal on the flight's path is listed on its row with its reason.
    // REQ: OA-REG-073
    #[test]
    fn every_airspace_refusal_on_a_flights_path_is_listed_with_its_reason() {
        // An altitude the volume does not give.
        let mut unknown_altitude = volume_of(crossing_area(), SuaSchedule::Continuous);
        unknown_altitude.floor_msl_ft = model::ALT_UNKNOWN;
        let cycle = crossing_cycle(unknown_altitude);
        let alert = only_alert(&cycle);
        assert_eq!(
            alert.status,
            AlertStatus::Unresolved(SuaRefusal::UnknownAltitude)
        );
        assert_eq!(alert.time_to_loss_ms, None);
        assert_eq!(cycle.sua_refused.unknown_altitude, 1);

        // A volume narrower than the sample grid may be crossed between two samples.
        let narrow = area_of(&[
            (-100_000, 3_999_950),
            (-100_000, 4_000_050),
            (100_000, 4_000_050),
            (100_000, 3_999_950),
        ]);
        let cycle = crossing_cycle(volume_of(narrow, SuaSchedule::Continuous));
        assert_eq!(
            only_alert(&cycle).status,
            AlertStatus::Unresolved(SuaRefusal::UnsampledPossibleEntry)
        );
        assert_eq!(cycle.sua_refused.unsampled_possible_entry, 1);
        // The same refusal under an unknown schedule is listed with its reason, not as unknown.
        let narrow = area_of(&[
            (-100_000, 3_999_950),
            (-100_000, 4_000_050),
            (100_000, 4_000_050),
            (100_000, 3_999_950),
        ]);
        let cycle = crossing_cycle(volume_of(narrow, SuaSchedule::Unknown));
        assert_eq!(
            only_alert(&cycle).status,
            AlertStatus::Unresolved(SuaRefusal::UnsampledPossibleEntry)
        );
        assert_eq!(cycle.sua_refused.unknown_schedule, 0);

        // A window that ends before it starts.
        let backwards = volume_of(
            crossing_area(),
            SuaSchedule::Window {
                start_ms: 2_000_000,
                end_ms: 1_500_000,
            },
        );
        let cycle = crossing_cycle(backwards);
        assert_eq!(
            only_alert(&cycle).status,
            AlertStatus::Unresolved(SuaRefusal::InvalidWindow)
        );
        assert_eq!(cycle.sua_refused.invalid_window, 1);

        // An outline with more edges than the query's budget.
        let count = 4_097usize;
        let ring: Vec<oa_geo::LatLon> = (0..count)
            .map(|i| {
                let angle = i as f64 * core::f64::consts::TAU / count as f64;
                oa_geo::LatLon::new(angle.sin() * 0.03, 0.4 + angle.cos() * 0.03).unwrap()
            })
            .collect();
        let big = oa_airspace::core::geom::build_area(vec![ring], 0.0).unwrap();
        let cycle = crossing_cycle(volume_of(big, SuaSchedule::Continuous));
        assert_eq!(
            only_alert(&cycle).status,
            AlertStatus::Unresolved(SuaRefusal::GeometryTooLarge)
        );
        assert_eq!(cycle.sua_refused.geometry_too_large, 1);
    }

    // A flight whose path box misses a volume's box is not queried; the skip is counted.
    // REQ: OA-REG-073
    #[test]
    fn a_volume_far_from_the_path_is_prefiltered_and_counted() {
        let far = area_of(&[
            (500_000_000, 3_900_000),
            (500_000_000, 4_200_000),
            (500_100_000, 4_200_000),
            (500_100_000, 3_900_000),
        ]);
        for schedule in [SuaSchedule::Continuous, SuaSchedule::Unknown] {
            let cycle = crossing_cycle(volume_of(far.clone(), schedule));
            assert!(cycle.aircraft[0].alerts.is_empty());
            assert_eq!(cycle.sua_prefiltered, 1);
        }
        let cycle = crossing_cycle(volume_of(crossing_area(), SuaSchedule::Continuous));
        assert_eq!(cycle.sua_prefiltered, 0);
    }

    // A path near the antimeridian is never excluded by a volume's box; one just inside the limit
    // is, and the margin around the volume's box is honoured on each side.
    // REQ: OA-REG-073
    #[test]
    fn box_misses_volume_has_a_margin_and_an_antimeridian_guard() {
        let area = crossing_area();
        let bbox = area.bbox.unwrap();
        let at =
            |lat_deg: f64, lon_deg: f64| box_at((lat_deg * 1e7) as i64, (lon_deg * 1e7) as i64, 0);
        let far_lon = |lon_e7: i64| FlightBox {
            lon_min: lon_e7,
            lon_max: lon_e7,
            ..box_at(0, 0, 0)
        };
        assert!(box_misses_volume(&far_lon(PREFILTER_MAX_LON_E7), &area));
        assert!(!box_misses_volume(
            &far_lon(PREFILTER_MAX_LON_E7 + 1),
            &area
        ));
        assert!(!box_misses_volume(
            &far_lon(-PREFILTER_MAX_LON_E7 - 1),
            &area
        ));
        let out = SUA_BOX_MARGIN_DEG + 0.001;
        let within = SUA_BOX_MARGIN_DEG - 0.001;
        for (lat, lon) in [
            (bbox.max_lat + out, 0.4),
            (bbox.min_lat - out, 0.4),
            (0.0, bbox.max_lon + out),
            (0.0, bbox.min_lon - out),
        ] {
            assert!(box_misses_volume(&at(lat, lon), &area), "{lat} {lon}");
        }
        for (lat, lon) in [
            (bbox.max_lat + within, 0.4),
            (bbox.min_lat - within, 0.4),
            (0.0, bbox.max_lon + within),
            (0.0, bbox.min_lon - within),
        ] {
            assert!(!box_misses_volume(&at(lat, lon), &area), "{lat} {lon}");
        }
        assert!(!box_misses_volume(&at(0.0, 0.4), &area));
    }

    // The volume's box edges are exact integers: a path point on the edge is not excluded, one
    // unit outside is, on each of the four sides.
    // REQ: OA-REG-073
    #[test]
    fn box_misses_volume_is_exact_at_each_edge() {
        let area = crossing_area();
        let [lat_low, lat_high, lon_low, lon_high] = volume_edges_e7(&area).unwrap();
        let at = |lat: i64, lon: i64| box_at(lat, lon, 0);
        let mid_lat = (lat_low + lat_high) / 2;
        let mid_lon = (lon_low + lon_high) / 2;
        assert!(!box_misses_volume(&at(lat_low, mid_lon), &area));
        assert!(box_misses_volume(&at(lat_low - 1, mid_lon), &area));
        assert!(!box_misses_volume(&at(lat_high, mid_lon), &area));
        assert!(box_misses_volume(&at(lat_high + 1, mid_lon), &area));
        assert!(!box_misses_volume(&at(mid_lat, lon_low), &area));
        assert!(box_misses_volume(&at(mid_lat, lon_low - 1), &area));
        assert!(!box_misses_volume(&at(mid_lat, lon_high), &area));
        assert!(box_misses_volume(&at(mid_lat, lon_high + 1), &area));
        // The edges are the area's box widened by the margin, outward.
        let bbox = area.bbox.unwrap();
        assert!((lat_high as f64 / 1e7 - (bbox.max_lat + SUA_BOX_MARGIN_DEG)).abs() < 1e-6);
        assert!((lon_low as f64 / 1e7 - (bbox.min_lon - SUA_BOX_MARGIN_DEG)).abs() < 1e-6);
    }

    // Alerts sort soonest first with the unresolved ones last.
    // REQ: OA-REG-073
    #[test]
    fn unresolved_airspace_results_are_listed_after_dated_ones() {
        let points = [point(200_000_000)];
        let a = flight(1, 0, 1_000_000, &points);
        let mut unresolved = volume_of(crossing_area(), SuaSchedule::Continuous);
        unresolved.floor_msl_ft = model::ALT_UNKNOWN;
        let dated = volume_of(crossing_area(), SuaSchedule::Unknown);
        let cycle = cycle_of(&[entry(&a)], 10, &[unresolved, dated]);
        let alerts = &cycle.aircraft[0].alerts;
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[0].status, AlertStatus::ScheduleUnknown);
        assert_eq!(
            alerts[1].status,
            AlertStatus::Unresolved(SuaRefusal::UnknownAltitude)
        );
    }

    // Model fixtures: one CIFP special-use boundary of four geodesic corners.
    fn push_sua(
        m: &mut Model,
        name: &str,
        multiple: u8,
        floor: (i32, bool),
        ceiling: (i32, bool),
        time_code: u8,
        incomplete: bool,
    ) {
        let intern = |m: &mut Model, text: &str| {
            let raw = m.strings.offsets.len() - 1;
            m.strings.text.push_str(text);
            m.strings.offsets.push(m.strings.text.len() as u32);
            model::StrIx::new(raw as u32)
        };
        let facility = intern(m, name);
        let corners = [
            (409_000_000, -866_000_000),
            (409_000_000, -865_000_000),
            (411_000_000, -865_000_000),
            (411_000_000, -866_000_000),
        ];
        let first = m.segments.via.len() as u32;
        for (lat, lon) in corners {
            m.segments.via.push(model::via::GEODESIC);
            m.segments.lat.push(lat);
            m.segments.lon.push(lon);
            m.segments.arc_lat.push(model::POS_NONE);
            m.segments.arc_lon.push(model::POS_NONE);
            m.segments.radius_m.push(0);
            m.segments.bearing_cdeg.push(model::NONE_U16);
        }
        let b = &mut m.boundaries;
        b.source.push(model::boundary_source::CIFP_UR);
        b.stratum.push(model::stratum::SUA_RESTRICTED);
        b.edge_interp.push(0);
        b.multiple.push(multiple);
        b.facility.push(facility);
        b.name.push(model::StrIx::NONE);
        b.floor_ft.push(floor.0);
        b.ceiling_ft.push(ceiling.0);
        b.vertices.push(model::Span {
            start: model::VertexIx::new(0),
            len: 0,
        });
        b.segs.push(model::Span {
            start: model::SegIx::new(first),
            len: 4,
        });
        model::bit_push(&mut b.floor_agl, floor.1);
        model::bit_push(&mut b.ceiling_agl, ceiling.1);
        b.time_code.push(time_code);
        b.level.push(model::level::LOW);
        model::bit_push(&mut b.incomplete, incomplete);
    }

    fn base_model() -> Model {
        crate::cli::synthetic_model().unwrap()
    }

    // REQ: OA-REG-073
    #[test]
    fn volumes_come_from_the_models_special_use_boundaries_with_the_schedule_the_source_gives() {
        let mut m = base_model();
        // Ground to unlimited, continuous.
        push_sua(
            &mut m,
            "R5002",
            b'A',
            (model::ALT_GROUND, false),
            (model::ALT_UNLIMITED, false),
            model::time_code::CONTINUOUS,
            false,
        );
        // Part-time: no schedule in the source, so unknown.
        push_sua(
            &mut m,
            "R5003",
            0,
            (3_000, false),
            (9_000, false),
            model::time_code::PART_TIME,
            false,
        );
        // Heights above ground cannot be read as MSL; an absent altitude is not guessed.
        push_sua(
            &mut m,
            "R5004",
            b'B',
            (500, true),
            (model::ALT_NONE, false),
            model::time_code::UNKNOWN,
            false,
        );
        // An unlimited floor and a ground ceiling are not bounds.
        push_sua(
            &mut m,
            "R5005",
            0,
            (model::ALT_UNLIMITED, false),
            (model::ALT_GROUND, false),
            model::time_code::UNKNOWN,
            false,
        );
        // A ceiling above ground.
        push_sua(
            &mut m,
            "R5006",
            0,
            (1_000, false),
            (2_000, true),
            model::time_code::UNKNOWN,
            false,
        );
        // An incomplete volume has no usable outline.
        push_sua(
            &mut m,
            "R5007",
            0,
            (1_000, false),
            (2_000, false),
            model::time_code::UNKNOWN,
            true,
        );
        let load = sua_volumes_from_model(&m);
        assert_eq!(
            load.not_loaded,
            SuaNotLoaded {
                over_capacity: 0,
                no_outline: 1
            }
        );
        let v = &load.volumes;
        assert_eq!(v.len(), 5);
        assert_eq!(v[0].designation, "R5002A");
        assert_eq!(
            (v[0].floor_msl_ft, v[0].ceiling_msl_ft, v[0].schedule),
            (-2_000, 100_000, SuaSchedule::Continuous)
        );
        assert_eq!(v[1].designation, "R5003");
        assert_eq!(
            (v[1].floor_msl_ft, v[1].ceiling_msl_ft, v[1].schedule),
            (3_000, 9_000, SuaSchedule::Unknown)
        );
        assert_eq!(
            (v[2].floor_msl_ft, v[2].ceiling_msl_ft),
            (model::ALT_UNKNOWN, model::ALT_UNKNOWN)
        );
        assert_eq!(
            (v[3].floor_msl_ft, v[3].ceiling_msl_ft),
            (model::ALT_UNKNOWN, model::ALT_UNKNOWN)
        );
        assert_eq!(
            (v[4].floor_msl_ft, v[4].ceiling_msl_ft),
            (1_000, model::ALT_UNKNOWN)
        );
        // A limit above the ground is kept in feet for the terrain; ground, unlimited, an absent
        // limit and one in MSL are not.
        let agl = |volume: &SuaVolume| (volume.agl.floor_ft, volume.agl.ceiling_ft);
        assert_eq!(agl(&v[0]), (None, None));
        assert_eq!(agl(&v[1]), (None, None));
        assert_eq!(agl(&v[2]), (Some(500), None));
        assert_eq!(agl(&v[3]), (None, None));
        assert_eq!(agl(&v[4]), (None, Some(2_000)));
        assert!(v.iter().all(|volume| volume.agl.terrain_ft.is_none()));
        // Boundaries of other strata are not special-use volumes.
        let mut other = base_model();
        push_sua(
            &mut other,
            "ZAU",
            0,
            (0, false),
            (10_000, false),
            model::time_code::UNKNOWN,
            false,
        );
        other.boundaries.stratum[0] = model::stratum::CLASS_B;
        assert!(sua_volumes_from_model(&other).volumes.is_empty());
        assert_eq!(sua_volumes_from_model(&base_model()).volumes.len(), 0);
    }

    // REQ: OA-REG-073
    #[test]
    fn volumes_beyond_the_capacity_are_counted_not_dropped() {
        let mut m = base_model();
        for index in 0..MAX_PROBE_SUA_VOLUMES + 3 {
            push_sua(
                &mut m,
                &format!("R{index}"),
                0,
                (0, false),
                (10_000, false),
                model::time_code::UNKNOWN,
                false,
            );
        }
        let load = sua_volumes_from_model(&m);
        assert_eq!(load.volumes.len(), MAX_PROBE_SUA_VOLUMES);
        assert_eq!(load.not_loaded.over_capacity, 3);
        assert_eq!(load.not_loaded.no_outline, 0);
    }

    /// A route of `vertices` filed vertices about 470 m apart (inside the 20-minute horizon at
    /// 100 m/s), shifted east by `shift_e7`, then an end far beyond it.
    fn vertex_route(vertices: usize, shift_e7: i32) -> Vec<RoutePoint> {
        let mut points: Vec<RoutePoint> = (1..=vertices)
            .map(|index| {
                let mut vertex = point(42_000 * i32::try_from(index).unwrap() + shift_e7);
                vertex.fix.ident.bytes[0] = b'A' + u8::try_from(index % 26).unwrap();
                vertex.fix.ident.bytes[1] = b'a' + u8::try_from(index / 26).unwrap();
                vertex
            })
            .collect();
        let mut end = point(200_000_000);
        end.fix.ident.bytes[0] = b'Z';
        points.push(end);
        points
    }

    // One core-second over the seven microseconds a solve costs at twice the margin.
    // REQ: OA-REG-073
    #[test]
    fn the_cycle_ceiling_is_one_core_second_over_the_doubled_solve_cost() {
        assert_eq!(MAX_PROBE_SOLVES_PER_CYCLE, 71_428);
    }

    // Per-pair and per-flight cost; run with `--ignored --nocapture`. Not a requirement test: the
    // numbers derive MAX_PROBE_SOLVES_PER_CYCLE.
    #[test]
    #[ignore]
    fn measure_pair_cost() {
        use std::time::Instant;
        // Flights 220 m apart for the whole horizon (nothing can be skipped: the worst pair) and
        // flights 55 km apart (most segments skipped).
        for (label, vertices, apart_e7) in [
            ("no vertices", 0usize, 20_000),
            ("64 vertices each", 64, 20_000),
            ("255 vertices each", 255, 20_000),
            ("no vertices far", 0, 5_000_000),
            ("255 vertices far", 255, 5_000_000),
        ] {
            let a_route = vertex_route(vertices, 0);
            let b_route = vertex_route(vertices, 21_000);
            let mut a_spec = spec(1, 0, 1_000_000);
            let mut b_spec = spec(2, 0, 1_000_000);
            a_spec.lat_e7 = 0;
            b_spec.lat_e7 = apart_e7;
            let mut a = flight_of(&a_spec, &a_route);
            let mut b = flight_of(&b_spec, &b_route);
            a.route_cursor.as_mut().unwrap().next_fix = a_route[0].fix;
            b.route_cursor.as_mut().unwrap().next_fix = b_route[0].fix;
            let mut scratch = ConflictProbeScratch::new();
            let mut table = [EMPTY_PROBE_TRAJECTORY; 2];
            let mut legs = [EMPTY_ROUTE_LEGS; 2];
            let reps = 200u32;
            let started = Instant::now();
            for _ in 0..reps {
                assert!(crate::conflict_probe::sample_active_trajectory_into(
                    &a,
                    &mut scratch,
                    &mut table[0],
                    &mut legs[0]
                ));
            }
            let sample = started.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
            assert!(crate::conflict_probe::sample_active_trajectory_into(
                &b,
                &mut scratch,
                &mut table[1],
                &mut legs[1]
            ));
            let started = Instant::now();
            let mut last = None;
            for _ in 0..reps {
                last = Some(probe_sampled_pair(
                    SampledFlight {
                        input: &a,
                        trajectory: &table[0],
                        legs: &legs[0],
                    },
                    SampledFlight {
                        input: &b,
                        trajectory: &table[1],
                        legs: &legs[1],
                    },
                    &mut scratch,
                ));
            }
            let pair = started.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
            let started = Instant::now();
            for _ in 0..reps {
                last = Some(probe_active_pair(&a, &b, &mut scratch));
            }
            let together = started.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
            // The probe alone on the merged trajectories, solving every segment and skipping.
            let (merged_a, merged_b) = crate::conflict_probe::merged_pair(&scratch);
            let started = Instant::now();
            for _ in 0..reps {
                last = Some(oa_ca::probe::probe_pair_unskipped(
                    merged_a, merged_b, UNIFORM,
                ));
            }
            let unskipped = started.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
            let started = Instant::now();
            for _ in 0..reps {
                last = Some(oa_ca::probe::probe_pair(merged_a, merged_b));
            }
            let skipping = started.elapsed().as_secs_f64() * 1e3 / f64::from(reps);
            let (_, skips) = oa_ca::probe::probe_pair_counting_skips(merged_a, merged_b, UNIFORM);
            // The cost of a skipped segment: what skipping took beyond the solved segments' share.
            let segments = usize::from(merged_a.sample_count).saturating_sub(1);
            let solved = segments - skips;
            let per_solve_us = unskipped * 1e3 / segments as f64;
            let per_skip_us = if skips > 0 {
                (skipping * 1e3 - per_solve_us * solved as f64) / skips as f64
            } else {
                0.0
            };
            eprintln!(
                "{label:18}: {segments} segments, {skips} skipped, {per_solve_us:.2} us a solved segment, {per_skip_us:.2} us a skipped one"
            );
            eprintln!(
                "{label:18}: sample one flight {sample:7.3} ms, pair on sampled flights {pair:7.3} ms, pair sampling both {together:7.3} ms, probe alone unskipped {unskipped:7.3} ms and skipping {skipping:7.3} ms ({skips} skipped), merged samples {}, status {:?}",
                table[0].sample_count,
                last.unwrap().status,
            );
        }
    }

    // Worst-case and realistic cycle times; run with `--ignored --nocapture`. Not a requirement
    // test: the numbers are for the A8 capacity report.
    #[test]
    #[ignore]
    fn measure_cycle_time_at_capacity() {
        use std::time::Instant;
        let mut rng = Lcg(0x71ae);
        // (label, flights, region side in degrees; 0 is one sector)
        for &(label, count, side) in &[
            ("dense", 512usize, 0i64),
            ("dense", 4_096, 0),
            ("dense", 8_192, 0),
            ("spread 12 deg", 512, 12),
            ("spread 12 deg", 4_096, 12),
            ("spread 12 deg", 8_192, 12),
            ("spread 40 deg", 512, 40),
            ("spread 40 deg", 4_096, 40),
            ("spread 40 deg", 8_192, 40),
        ] {
            let specs: Vec<(Spec, [RoutePoint; 1])> = (0..count)
                .map(|i| {
                    let number = u32::try_from(i + 1).unwrap();
                    if side > 0 {
                        let (mut s, p) = random_spec(&mut rng, number, None);
                        // A region holding the whole centre's traffic.
                        let half = side * 5_000_000;
                        s.lat_e7 =
                            i32::try_from(rng.between(410_000_000 - half, 410_000_000 + half))
                                .unwrap();
                        s.lon_e7 =
                            i32::try_from(rng.between(-940_000_000 - half, -940_000_000 + half))
                                .unwrap();
                        // Ten degrees away on a random heading: the route ends beyond the horizon.
                        let heading = (rng.between(0, 359) as f64).to_radians();
                        let dest = point_at(
                            s.lat_e7 + (heading.cos() * 100_000_000.0) as i32,
                            s.lon_e7 + (heading.sin() * 100_000_000.0) as i32,
                        );
                        let _ = p;
                        (s, [dest])
                    } else {
                        // One sector: all within 4 km, one level, same heading, so no box is
                        // disjoint and every pair is a candidate.
                        let s = Spec {
                            number,
                            lat_e7: i32::try_from(rng.between(0, 300_000)).unwrap(),
                            lon_e7: i32::try_from(rng.between(0, 300_000)).unwrap(),
                            speed_mmps: u32::try_from(rng.between(90_000, 110_000)).unwrap(),
                            altitude_ft: 10_000,
                            vertical_rate_fpm: 0,
                            state_ms: 1_000_000,
                        };
                        (s, [point_at(0, 200_000_000)])
                    }
                })
                .collect();
            let flights: Vec<CycleFlight<'_>> = specs
                .iter()
                .map(|(s, p)| {
                    let input = flight_of(s, p);
                    CycleFlight {
                        key: input.key,
                        input: Some(input),
                        r95_mm: TEST_R95_MM,
                    }
                })
                .collect();
            // The cycle with no evaluation budget is the sampling and the pair scan alone.
            let mut scan_only = f64::MAX;
            for _ in 0..2 {
                let started = Instant::now();
                let _ = cycle_with(&flights, count, 0, NO_VOLUMES);
                scan_only = scan_only.min(started.elapsed().as_secs_f64() * 1e3);
            }
            let mut full = f64::MAX;
            let mut cycle = None;
            for _ in 0..2 {
                let started = Instant::now();
                let run = cycle_with(
                    &flights,
                    count,
                    MAX_PROBE_SOLVES_PER_CYCLE / MIN_PAIR_SAMPLES,
                    NO_VOLUMES,
                );
                full = full.min(started.elapsed().as_secs_f64() * 1e3);
                cycle = Some(run);
            }
            let cycle = cycle.unwrap();
            eprintln!(
                "{label:13} flights {count:5}: cycle {full:8.1} ms (scan only {scan_only:8.1} ms); evaluated {} pairs ({} refused), deferred {}, prefiltered {} (by segments {}), off grid {}, {:?}",
                cycle.pairs_probed,
                cycle.pairs_refused,
                cycle.pairs_deferred,
                cycle.pairs_prefiltered,
                cycle.pairs_prefiltered_by_segments,
                cycle.flights_off_grid,
                cycle.state,
            );
        }
    }

    /// One flight of the property test: a start, a speed, an altitude and a destination far past
    /// the horizon on the given heading (so the route holds for the whole horizon).
    fn heading_flight(
        number: u32,
        lat_e7: i64,
        lon_e7: i64,
        heading_deg: f64,
        speed_mps: i64,
        altitude_ft: i64,
        vertical_rate_fpm: i64,
    ) -> (Spec, [RoutePoint; 1]) {
        let (north, east) = (
            heading_deg.to_radians().cos(),
            heading_deg.to_radians().sin(),
        );
        // Twenty degrees of latitude, or the same of longitude kept inside the valid range.
        let dest_lat = (lat_e7 + (north * 200_000_000.0) as i64).clamp(-850_000_000, 850_000_000);
        let dest_lon =
            (lon_e7 + (east * 200_000_000.0) as i64).clamp(-1_790_000_000, 1_790_000_000);
        (
            Spec {
                number,
                lat_e7: i32::try_from(lat_e7).unwrap(),
                lon_e7: i32::try_from(lon_e7).unwrap(),
                speed_mmps: u32::try_from(speed_mps * 1_000).unwrap(),
                altitude_ft: i32::try_from(altitude_ft).unwrap(),
                vertical_rate_fpm: i32::try_from(vertical_rate_fpm).unwrap(),
                state_ms: 1_000_000,
            },
            [point_at(
                i32::try_from(dest_lat).unwrap(),
                i32::try_from(dest_lon).unwrap(),
            )],
        )
    }

    /// Fixed-point degrees of latitude for a distance in metres.
    fn lat_e7_of(metres: f64) -> i64 {
        (metres / 111_190.0 * 1e7) as i64
    }

    /// A pair for the property test, by mode: near-tangent offsets just outside and just inside the
    /// reach, parallel, head-on, crossing at one instant, vertical near the band, random near, and
    /// both hemispheres and the antimeridian.
    fn property_pair(rng: &mut Lcg, round: u32) -> [(Spec, [RoutePoint; 1]); 2] {
        // Offsets around the probe's separation (9,260 m) and the prefilter's reach (11,187 m).
        const OFFSETS_M: [f64; 12] = [
            8_000.0, 9_200.0, 9_300.0, 10_500.0, 11_000.0, 11_150.0, 11_190.0, 11_250.0, 11_400.0,
            12_000.0, 14_000.0, 25_000.0,
        ];
        let offset =
            OFFSETS_M[usize::try_from(rng.between(0, 11)).unwrap()] + rng.between(-40, 40) as f64;
        let south = rng.between(0, 1) == 0;
        let lat = rng.between(5_000_000, 600_000_000) * if south { -1 } else { 1 };
        let lon = rng.between(-1_000_000_000, 1_000_000_000);
        let alt = rng.between(10_000, 35_000);
        let speed = rng.between(100, 250);
        let rate = rng.between(-2, 2) * 1_000;
        let cos_lat = (lat as f64 / 1e7).to_radians().cos();
        match round % 7 {
            // Parallel, the second offset to the north, equal speed: a constant separation.
            0 => [
                heading_flight(1, lat, lon, 90.0, speed, alt, rate),
                heading_flight(2, lat + lat_e7_of(offset), lon, 90.0, speed, alt, rate),
            ],
            // Head-on with the offset as the miss distance.
            1 => [
                heading_flight(1, lat, lon, 90.0, speed, alt, rate),
                heading_flight(
                    2,
                    lat + lat_e7_of(offset),
                    lon + (rng.between(50_000, 150_000) as f64 / (111_190.0 * cos_lat) * 1e7)
                        as i64,
                    270.0,
                    rng.between(100, 250),
                    alt,
                    rate,
                ),
            ],
            // Crossing: both reach one point at one instant, the second displaced by the offset.
            2 => {
                let seconds = rng.between(200, 900);
                let (speed_b, rate_b) = (rng.between(100, 250), rng.between(-2, 2) * 1_000);
                let lon_back = |metres: f64| (metres / (111_190.0 * cos_lat) * 1e7) as i64;
                [
                    heading_flight(
                        1,
                        lat,
                        lon - lon_back((speed * seconds) as f64),
                        90.0,
                        speed,
                        alt,
                        rate,
                    ),
                    heading_flight(
                        2,
                        lat - lat_e7_of((speed_b * seconds) as f64),
                        lon + lon_back(offset),
                        0.0,
                        speed_b,
                        alt,
                        rate_b,
                    ),
                ]
            }
            // Same place and time, the altitudes apart by about the vertical band.
            3 => {
                let apart = [900, 990, 1_000, 1_010, 1_100, 1_190, 1_210, 1_300, 2_000]
                    [usize::try_from(rng.between(0, 8)).unwrap()];
                [
                    heading_flight(1, lat, lon, 90.0, speed, alt, 0),
                    heading_flight(
                        2,
                        lat + lat_e7_of(rng.between(0, 4_000) as f64),
                        lon,
                        90.0,
                        speed,
                        alt + apart,
                        0,
                    ),
                ]
            }
            // Random pairs near each other, as the other tests draw them.
            4 => {
                let (a, pa) = random_spec(rng, 1, None);
                let (b, pb) = random_spec(rng, 2, Some(&a));
                [(a, pa), (b, pb)]
            }
            // Antimeridian and polar edges: east and west of 180 degrees and near the poles.
            5 => {
                let edge_lon = if rng.between(0, 1) == 0 {
                    rng.between(1_700_000_000, 1_795_000_000)
                } else {
                    -rng.between(1_700_000_000, 1_795_000_000)
                };
                let edge_lat = if rng.between(0, 3) == 0 {
                    rng.between(780_000_000, 840_000_000) * if south { -1 } else { 1 }
                } else {
                    lat
                };
                [
                    heading_flight(1, edge_lat, edge_lon, 0.0, speed, alt, rate),
                    heading_flight(
                        2,
                        edge_lat + lat_e7_of(rng.between(0, 30_000) as f64),
                        edge_lon,
                        180.0,
                        speed,
                        alt,
                        rate,
                    ),
                ]
            }
            // Crossing paths flown minutes apart: overlapping boxes, never together.
            _ => {
                let behind = rng.between(60, 700);
                [
                    heading_flight(1, lat, lon, 90.0, speed, alt, 0),
                    heading_flight(
                        2,
                        lat,
                        lon - lat_e7_of((speed * behind) as f64) / 2,
                        90.0,
                        speed,
                        alt,
                        0,
                    ),
                ]
            }
        }
    }

    // The segment boxes never clear a pair the probe finds in loss or cannot compare: whenever the
    // prefilter says clear, the full probe says clear too. Near-tangent pairs just outside and just
    // inside the reach, both hemispheres, and the antimeridian are drawn. Reports the looseness:
    // pairs the prefilter passed that the probe then found clear.
    // REQ: OA-REG-074
    #[test]
    fn the_segment_prefilter_never_clears_a_pair_the_probe_does_not_find_clear() {
        let rounds: u32 = 100_000;
        let mut rng = Lcg(0x5e6_0001);
        let mut scratch = ConflictProbeScratch::new();
        let mut table = [EMPTY_PROBE_TRAJECTORY; 2];
        let mut legs = [EMPTY_ROUTE_LEGS; 2];
        let mut segments = [EMPTY_SEGMENTS; 2];
        let (mut compared, mut cleared, mut passed_clear, mut passed_loss) =
            (0u32, 0u32, 0u32, 0u32);
        let (mut always_admitted, mut tight_clears, mut not_clear_but_cleared) = (0u32, 0u32, 0u32);
        for round in 0..rounds {
            let pair = property_pair(&mut rng, round);
            let inputs = [
                flight_of(&pair[0].0, &pair[0].1),
                flight_of(&pair[1].0, &pair[1].1),
            ];
            let mut ok = true;
            for side in 0..2 {
                ok &= crate::conflict_probe::sample_active_trajectory_into(
                    &inputs[side],
                    &mut scratch,
                    &mut table[side],
                    &mut legs[side],
                );
            }
            if !ok {
                continue;
            }
            let boxes = [FlightBox::of(&table[0]), FlightBox::of(&table[1])];
            let both = segments_of(&table[0], &mut segments[0])
                && segments_of(&table[1], &mut segments[1]);
            assert!(
                both,
                "round {round}: every sampled flight has all its segments"
            );
            // The cycle probes only pairs the whole-horizon box test admits.
            if !boxes_may_conflict(&boxes[0], &boxes[1]) {
                continue;
            }
            compared += 1;
            always_admitted += u32::from(boxes[0].always_admitted() || boxes[1].always_admitted());
            let clear = provably_clear(&segments[0], &boxes[0], &segments[1], &boxes[1]);
            let result =
                crate::conflict_probe::probe_active_pair(&inputs[0], &inputs[1], &mut scratch);
            if clear {
                cleared += 1;
                if result.status != ProbeStatus::Clear {
                    not_clear_but_cleared += 1;
                }
                assert_eq!(
                    result.status,
                    ProbeStatus::Clear,
                    "round {round} mode {}: cleared a pair the probe finds {:?} (cpa {} m, loss at {})",
                    round % 7,
                    result.status,
                    result.cpa_horizontal_m,
                    result.first_loss_ms
                );
                // A clear pair whose closest approach in the probe is within 15% of the reach.
                tight_clears += u32::from(result.cpa_horizontal_m < 12_900.0);
            } else if boxes[0].always_admitted() || boxes[1].always_admitted() {
                // Never cleared at the edges, whatever the probe says.
            } else if result.status == ProbeStatus::Clear {
                passed_clear += 1;
            } else if result.status == ProbeStatus::Loss {
                passed_loss += 1;
            }
        }
        eprintln!(
            "segment prefilter property: {compared} pairs compared, {cleared} cleared (exceptions {not_clear_but_cleared}), {passed_clear} passed and then found clear by the probe, {passed_loss} passed and found in loss, {always_admitted} at an edge never cleared, {tight_clears} cleared pairs within 15% of the reach"
        );
        assert!(compared >= 50_000, "{compared}");
        assert!(cleared >= 15_000, "{cleared}");
        assert!(passed_loss >= 5_000, "{passed_loss}");
        assert!(always_admitted >= 1_000, "{always_admitted}");
        assert!(tight_clears >= 1_000, "{tight_clears}");
    }

    /// A pair for the skipping test: two flights on random headings and speeds, the second a few
    /// to a couple of hundred kilometres away, so some pairs converge in the middle of the
    /// horizon, some only come near at one end and some never meet.
    fn wide_pair(rng: &mut Lcg) -> [(Spec, [RoutePoint; 1]); 2] {
        let lat = rng.between(-600_000_000, 600_000_000);
        let lon = rng.between(-1_000_000_000, 1_000_000_000);
        let alt = rng.between(10_000, 35_000);
        let cos_lat = (lat as f64 / 1e7).to_radians().cos();
        let apart_m = rng.between(2_000, 200_000) as f64;
        let bearing = (rng.between(0, 359) as f64).to_radians();
        let (north, east) = (apart_m * bearing.cos(), apart_m * bearing.sin());
        let other_lat = lat + lat_e7_of(north);
        let other_lon = lon + (east / (111_190.0 * cos_lat) * 1e7) as i64;
        let rate = |rng: &mut Lcg| rng.between(-2, 2) * 1_000;
        let (rate_a, rate_b) = (rate(rng), rate(rng));
        // Point the second flight back across the first's track half the time, so the pair
        // converges, and otherwise at random.
        let heading_a = rng.between(0, 359) as f64;
        let heading_b = if rng.between(0, 1) == 0 {
            (bearing.to_degrees() + 180.0 + rng.between(-25, 25) as f64).rem_euclid(360.0)
        } else {
            rng.between(0, 359) as f64
        };
        let heading_a = if rng.between(0, 1) == 0 {
            bearing.to_degrees() + rng.between(-25, 25) as f64
        } else {
            heading_a
        };
        [
            heading_flight(1, lat, lon, heading_a, rng.between(100, 250), alt, rate_a),
            heading_flight(
                2,
                other_lat,
                other_lon,
                heading_b,
                rng.between(100, 250),
                alt + rng.between(-1_500, 1_500),
                rate_b,
            ),
        ]
    }

    // Skipping a segment never changes what the probe returns: every field of the result, the
    // floats to the bit, equals the result of solving every segment, on the property test's
    // 100,000 pairs and 40,000 pairs that start further apart. Reports how often a segment is
    // skipped, so the test is known to exercise skipping.
    // REQ: OA-REG-074
    #[test]
    fn skipping_segments_never_changes_the_probes_result() {
        fn same(a: &ProbeResult, b: &ProbeResult) -> bool {
            a.status == b.status
                && a.refusal == b.refusal
                && a.examined_segments == b.examined_segments
                && a.first_gufi == b.first_gufi
                && a.first_aircraft_address == b.first_aircraft_address
                && a.second_gufi == b.second_gufi
                && a.second_aircraft_address == b.second_aircraft_address
                && a.first_loss_ms == b.first_loss_ms
                && a.cpa_ms == b.cpa_ms
                && a.cpa_horizontal_m.to_bits() == b.cpa_horizontal_m.to_bits()
                && a.cpa_vertical_ft.to_bits() == b.cpa_vertical_ft.to_bits()
                && a.reserved_header == b.reserved_header
                && a.reserved_tail == b.reserved_tail
        }
        let mut scratch = ConflictProbeScratch::new();
        let (mut pairs, mut with_skips, mut skipped, mut examined) = (0u32, 0u32, 0u64, 0u64);
        let (mut loss, mut clear, mut unavailable) = (0u32, 0u32, 0u32);
        for (seed, rounds) in [(0x5e6_0001u64, 100_000u32), (0x5e6_0002, 40_000)] {
            let mut rng = Lcg(seed);
            for round in 0..rounds {
                let pair = if seed == 0x5e6_0001 {
                    property_pair(&mut rng, round)
                } else {
                    wide_pair(&mut rng)
                };
                let inputs = [
                    flight_of(&pair[0].0, &pair[0].1),
                    flight_of(&pair[1].0, &pair[1].1),
                ];
                let (got, want, skips) = crate::conflict_probe::probe_active_pair_against_unskipped(
                    &inputs[0],
                    &inputs[1],
                    &mut scratch,
                );
                assert!(
                    same(&got, &want),
                    "seed {seed:x} round {round} (mode {}): {got:?} against {want:?}",
                    round % 7
                );
                pairs += 1;
                with_skips += u32::from(skips > 0);
                skipped += skips as u64;
                examined += u64::from(want.examined_segments);
                match want.status {
                    ProbeStatus::Loss => loss += 1,
                    ProbeStatus::Clear => clear += 1,
                    ProbeStatus::Unavailable => unavailable += 1,
                }
            }
        }
        eprintln!(
            "skipping property: {pairs} pairs identical ({loss} loss, {clear} clear, {unavailable} refused); {with_skips} pairs skipped at least one segment, {skipped} of {examined} segments skipped"
        );
        assert!(loss >= 20_000 && clear >= 20_000, "{loss} {clear}");
        assert!(with_skips >= 20_000, "{with_skips}");
        assert!(skipped * 20 >= examined, "{skipped} of {examined}");
    }

    // Paths that overlap in the plane but are never together are counted as prefiltered by segment
    // boxes, not probed and not deferred, and the cycle stays complete.
    // REQ: OA-REG-074
    #[test]
    fn pairs_clear_at_every_shared_instant_are_prefiltered_not_deferred() {
        let points = [point(200_000_000)];
        // Three flights on one track 0.4 degrees apart at one speed: whole-horizon boxes overlap,
        // but they are 44 km apart at every instant.
        let inputs = row_of_flights(&[0, 4_000_000, 8_000_000], &points);
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let cycle = cycle_with(&flights, 3, 0, NO_VOLUMES);
        assert_eq!(cycle.pairs_prefiltered, 3);
        assert_eq!(cycle.pairs_prefiltered_by_segments, 3);
        assert_eq!((cycle.pairs_probed, cycle.pairs_deferred), (0, 0));
        assert_eq!(cycle.state, ProbeState::Complete);
        assert!(cycle.aircraft.iter().all(|row| row.alerts.is_empty()));
        // The same flights 440 m apart are together all the time: all three pairs are probed.
        let close = row_of_flights(&[0, 40_000, 80_000], &points);
        let flights: Vec<_> = close.iter().map(entry).collect();
        let cycle = cycle_with(&flights, 3, 3, NO_VOLUMES);
        assert_eq!(cycle.pairs_prefiltered_by_segments, 0);
        assert_eq!(cycle.pairs_probed, 3);
        // Differently timed tracks are never cleared here: the probe refuses them.
        let early = flight(1, 0, 999_000, &points);
        let late = flight(2, 40_000, 1_000_000, &points);
        let flights = [entry(&early), entry(&late)];
        let cycle = cycle_with(&flights, 2, 4, NO_VOLUMES);
        assert_eq!(cycle.pairs_prefiltered_by_segments, 0);
        assert_eq!(cycle.pairs_refused, 1);
    }

    // A pair costs the samples of its timeline, so one with route vertices uses more of the budget
    // than the 41-sample pair, and a pair that does not fit is deferred whole, never half-run.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_costs_the_samples_of_its_timeline() {
        let a_route = vertex_route(20, 0);
        let b_route = vertex_route(20, 21_000);
        let (mut a_spec, mut b_spec) = (spec(1, 0, 1_000_000), spec(2, 0, 1_000_000));
        b_spec.lat_e7 = 20_000;
        a_spec.lat_e7 = 0;
        let mut a = flight_of(&a_spec, &a_route);
        let mut b = flight_of(&b_spec, &b_route);
        a.route_cursor.as_mut().unwrap().next_fix = a_route[0].fix;
        b.route_cursor.as_mut().unwrap().next_fix = b_route[0].fix;
        let flights = [entry(&a), entry(&b)];
        // 41 grid samples plus 20 vertices each: the pair's timeline holds 81.
        for (budget, probed, deferred) in
            [(80, 0, 1), (81, 1, 0), (82, 1, 0), (40, 0, 1), (0, 0, 1)]
        {
            let cycle = probe_cycle(
                5,
                1_000_000,
                &flights,
                budget,
                (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
                &mut ProbeWorkspace::new(2, 81),
            );
            assert_eq!(
                (cycle.pairs_probed, cycle.pairs_deferred),
                (probed, deferred),
                "budget {budget}"
            );
        }
    }

    /// Five flights that start within a few kilometres of each other and fly apart on different
    /// headings: every pair is near at the start and far soon after, so the probe skips almost every
    /// segment of every pair.
    fn flying_apart() -> Vec<(Spec, [RoutePoint; 1])> {
        [
            (0.0, 0),
            (72.0, 1_000),
            (144.0, 2_000),
            (216.0, 3_000),
            (288.0, 4_000),
        ]
        .iter()
        .enumerate()
        .map(|(index, (heading, offset_m))| {
            heading_flight(
                u32::try_from(index).unwrap() + 1,
                400_000_000 + lat_e7_of(f64::from(*offset_m)),
                -900_000_000,
                *heading,
                200,
                20_000,
                0,
            )
        })
        .collect()
    }

    fn cycle_with_solve_budget(flights: &[CycleFlight<'_>], budget: usize) -> ProbeCycle {
        probe_cycle(
            5,
            1_000_000,
            flights,
            budget,
            (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
            &mut ProbeWorkspace::new(5, 10 * MIN_PAIR_SAMPLES),
        )
    }

    // A pair that skipped segments is charged what it did, so the pairs after it get the rest of
    // the budget: more pairs are evaluated than their worst cases would allow, the first pair that
    // does not fit is exactly one that needs one more solve, and a cycle never charges more than its
    // budget.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_that_skipped_segments_leaves_its_unspent_budget_to_the_next_pairs() {
        let specs = flying_apart();
        let inputs: Vec<_> = specs.iter().map(|(s, p)| flight_of(s, p)).collect();
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let worst = 41 * SOLVE_UNITS;
        // The first pair at exactly its worst case: admitted, and charged less than that.
        let first = cycle_with_solve_budget(&flights, 41);
        assert_eq!((first.pairs_probed, first.pairs_deferred), (1, 9));
        assert!(first.work_charged < worst, "{}", first.work_charged);
        // One solve short of the first pair's worst case defers every pair and charges nothing.
        let short = cycle_with_solve_budget(&flights, 40);
        assert_eq!((short.pairs_probed, short.pairs_deferred), (0, 10));
        assert_eq!(short.work_charged, 0);
        // The least budget that admits a second pair is the first pair's charge plus a worst case,
        // in whole solves rounded up; one solve less defers it.
        let needed = (first.work_charged + worst).div_ceil(SOLVE_UNITS) as usize;
        let at = cycle_with_solve_budget(&flights, needed);
        let under = cycle_with_solve_budget(&flights, needed - 1);
        assert_eq!(under.pairs_probed, 1);
        assert!(at.pairs_probed >= 2, "{}", at.pairs_probed);
        // The budget of two worst cases evaluates more than two pairs.
        let credited = cycle_with_solve_budget(&flights, 2 * 41);
        assert!(credited.pairs_probed > 2, "{}", credited.pairs_probed);
        // A budget that covers every pair's worst case evaluates all ten and charges far less.
        let all = cycle_with_solve_budget(&flights, 10 * 41);
        assert_eq!((all.pairs_probed, all.pairs_deferred), (10, 0));
        assert!(all.work_charged < 10 * worst / 2, "{}", all.work_charged);
        // Whatever the budget, the cycle charges no more than it, and every pair is evaluated or
        // deferred, never lost.
        for budget in 0..=420 {
            let cycle = cycle_with_solve_budget(&flights, budget);
            assert!(
                cycle.work_charged <= budget as u64 * SOLVE_UNITS,
                "budget {budget}: charged {}",
                cycle.work_charged
            );
            assert_eq!(
                cycle.pairs_probed + cycle.pairs_refused + cycle.pairs_deferred,
                10
            );
        }
    }

    // Pairs that skip nothing are charged their whole worst case: a cycle of near-parallel pairs
    // charges exactly the solves of their timelines, and the budget sizes the number evaluated.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_that_skips_nothing_is_charged_all_its_solves() {
        let points = [point(200_000_000)];
        let inputs = row_of_flights(&[0, 40_000, 80_000, 80_500], &points);
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let cycle = cycle_with(&flights, 4, 6, NO_VOLUMES);
        assert_eq!(cycle.work_charged, 6 * 41 * SOLVE_UNITS);
    }

    // A flight no bucket can hold is paired with every other flight, counted on the cycle, and its
    // pairs are still tested and still evaluated.
    // REQ: OA-REG-074
    #[test]
    fn an_off_grid_flight_is_counted_and_still_paired() {
        let points = [point(200_000_000)];
        let mut polar = spec(3, 0, 1_000_000);
        polar.lat_e7 = 850_000_000;
        let polar_input = flight_of(&polar, &points);
        let (near_a, near_b) = (
            flight(1, 0, 1_000_000, &points),
            flight(2, 100_000, 1_000_000, &points),
        );
        let flights = [entry(&near_a), entry(&near_b), entry(&polar_input)];
        let cycle = cycle_with(&flights, 3, 8, NO_VOLUMES);
        assert_eq!(cycle.flights_off_grid, 1);
        // The two near flights meet; the polar flight is always admitted, so it is evaluated against
        // both (a pair the box test admits is never dropped for being off the grid).
        assert_eq!(cycle.pairs_probed + cycle.pairs_refused, 3);
        assert_eq!(cycle.pairs_prefiltered, 0);
        let none = cycle_with(&flights[..2], 3, 8, NO_VOLUMES);
        assert_eq!(none.flights_off_grid, 0);
    }

    // The workspace reports the capacity it was sized with.
    // REQ: OA-REG-073
    #[test]
    fn the_workspace_reports_its_capacity() {
        assert_eq!(ProbeWorkspace::new(7, 3).capacity(), 7);
        assert_eq!(ProbeWorkspace::new(2, 3).capacity(), 2);
    }

    // A later pair that ties the kept pair on separation and has the lower address replaces it, and
    // a closer later pair replaces a farther kept one; the selection never exceeds the budget.
    // REQ: OA-REG-073
    #[test]
    fn a_later_closer_or_tied_lower_pair_replaces_the_kept_pair_within_the_budget() {
        let points = [point(200_000_000)];
        let inputs = row_of_flights(&[0, 100_000, -100_000], &points);
        let flights: Vec<_> = [&inputs[2], &inputs[0], &inputs[1]]
            .into_iter()
            .map(|input| entry(input))
            .collect();
        let cycle = cycle_with(&flights, 3, 1, NO_VOLUMES);
        assert_eq!(cycle.pairs_probed + cycle.pairs_refused, 1);
        assert_eq!(cycle.pairs_deferred, 2);
        // Table order is flights 3, 1, 2: pair (1, 2) is kept, so flight 3 has both deferred pairs.
        assert_eq!(deferred_counts(&cycle), vec![2, 1, 1]);
        // A farther pair listed first is replaced by a closer one listed after it.
        let far = row_of_flights(&[0, 300_000, 100_000], &points);
        let flights: Vec<_> = far.iter().map(entry).collect();
        let cycle = cycle_with(&flights, 3, 1, NO_VOLUMES);
        assert_eq!(cycle.pairs_probed + cycle.pairs_refused, 1);
        assert_eq!(cycle.pairs_deferred, 2);
        assert_eq!(deferred_counts(&cycle), vec![1, 2, 1]);
    }

    // The guards test the box's extremes against the limits: a box exactly at a limit is not
    // always admitted and one unit past it is, whichever of its four sides reaches it.
    // REQ: OA-REG-074
    #[test]
    fn a_box_is_always_admitted_only_one_unit_past_the_polar_and_antimeridian_limits() {
        let lat_edge = PREFILTER_MAX_LAT_E7 - reach_lat_e7();
        let lon_edge = PREFILTER_MAX_LON_E7;
        for (lat, lon) in [
            ((0, lat_edge), (0, 0)),
            ((-lat_edge, 0), (0, 0)),
            ((0, 0), (0, lon_edge)),
            ((0, 0), (-lon_edge, 0)),
        ] {
            let at = FlightBox::from_extent(lat, lon, (0, 0));
            assert!(!at.always_admitted(), "{lat:?} {lon:?}");
        }
        for (lat, lon) in [
            ((0, lat_edge + 1), (0, 0)),
            ((-lat_edge - 1, 0), (0, 0)),
            ((0, 0), (0, lon_edge + 1)),
            ((0, 0), (-lon_edge - 1, 0)),
        ] {
            let past = FlightBox::from_extent(lat, lon, (0, 0));
            assert!(past.always_admitted(), "{lat:?} {lon:?}");
        }
    }

    // A box's span is its rows and columns of one-degree cells, inclusive of both ends.
    // REQ: OA-REG-074
    #[test]
    fn a_boxes_cell_span_is_its_rows_and_columns_of_one_degree_cells() {
        let degree = 10_000_000;
        // 0 to 2.5 degrees north is rows 90 to 92 and 0 to 4.5 degrees east is columns 180 to 184.
        let three_by_five =
            FlightBox::from_extent((0, 25 * degree / 10), (0, 45 * degree / 10), (0, 0));
        assert_eq!(three_by_five.cell_range(0, 0), (90, 92, 180, 184));
        assert_eq!(three_by_five.cell_span(), (3, 5));
        let one_cell = FlightBox::from_extent((0, 0), (0, 0), (0, 0));
        assert_eq!(one_cell.cell_span(), (1, 1));
    }

    // The solve budget is what the workspace was built with, lowered on request and never raised
    // past that.
    // REQ: OA-REG-073
    #[test]
    fn the_solve_budget_is_set_lowered_and_capped_at_what_the_workspace_was_built_with() {
        let mut workspace = ProbeWorkspace::new(2, 7);
        assert_eq!(workspace.solve_budget(), 7);
        workspace.set_solve_budget(3);
        assert_eq!(workspace.solve_budget(), 3);
        workspace.set_solve_budget(100);
        assert_eq!(workspace.solve_budget(), 7);
    }

    /// Four flights in a row on the equator whose pairs the prefilter all admits, probed with room
    /// for every selected pair, and `pair_capacity` pairs selected.
    fn cycle_selecting(lons: &[i32], pair_capacity: usize) -> ProbeCycle {
        let points = [point(200_000_000)];
        let inputs = row_of_flights(lons, &points);
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let mut workspace = ProbeWorkspace::new(lons.len(), 100 * MIN_PAIR_SAMPLES);
        workspace.pair_capacity = pair_capacity;
        probe_cycle(
            5,
            1_000_000,
            &flights,
            100 * MIN_PAIR_SAMPLES,
            (NO_VOLUMES, SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        )
    }

    // One pair more than the selection holds: the selection holds exactly its capacity and the
    // one over is deferred, listed on both its flights.
    // REQ: OA-REG-073
    #[test]
    fn one_pair_over_the_selection_capacity_defers_exactly_one_pair() {
        let lons = [0, 40_000, 80_000, 80_500];
        let full = cycle_selecting(&lons, 6);
        assert_eq!((full.pairs_probed, full.pairs_deferred), (6, 0));
        let over = cycle_selecting(&lons, 5);
        assert_eq!((over.pairs_probed, over.pairs_deferred), (5, 1));
        assert_eq!(deferred_counts(&over).iter().sum::<u32>(), 2);
    }

    // A full selection offered a pair worse than its worst keeps its set and defers the pair
    // offered; one offered a better pair drops its worst for it.
    // REQ: OA-REG-073
    #[test]
    fn a_full_selection_defers_a_worse_pair_and_evicts_its_worst_for_a_better_one() {
        // Flights 0 to 2 are close and flight 3 is far, so the pairs with flight 3 are the three
        // worst. They are offered after the third pair (0, 2), which is the worst of the close ones
        // and sits in the selection of three when (0, 3) arrives and is then evicted by (1, 2).
        let cycle = cycle_selecting(&[0, 10_000, 20_000, 400_000], 3);
        assert_eq!((cycle.pairs_probed, cycle.pairs_deferred), (3, 3));
        assert_eq!(deferred_counts(&cycle), vec![1, 1, 1, 3]);
    }

    // A pair is charged its worst case less three units for each segment it skipped.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_is_charged_three_units_less_for_each_segment_it_skipped() {
        let specs = flying_apart();
        let inputs: Vec<_> = specs.iter().map(|(s, p)| flight_of(s, p)).collect();
        let flights: Vec<_> = inputs.iter().map(entry).collect();
        let first = cycle_with_solve_budget(&flights, 41);
        assert_eq!(first.pairs_probed, 1);
        let worst = 41 * SOLVE_UNITS;
        let saved = worst - first.work_charged;
        // The pair's 41 samples hold 37 skipped segments: 4 solved at 4 units and 37 at 1.
        assert_eq!(saved, 37 * (SOLVE_UNITS - SKIPPED_UNITS));
        assert_eq!(first.work_charged, 4 * SOLVE_UNITS + 37 * SKIPPED_UNITS);
    }

    const NOW: i64 = 1_000;

    fn volume_with(
        source: SuaSchedule,
        controller: Option<crate::sua::SuaStatus>,
        name: &str,
    ) -> SuaVolume {
        SuaVolume {
            designation: name.into(),
            controller,
            ..volume_of(crossing_area(), source)
        }
    }

    // Derivation: without a controller status the source's schedule stands; unknown is unknown
    // over any source; active runs from now to the end of a window that has not ended and to the
    // horizon otherwise; inactive is skipped, except that a window that has not started stays
    // (a scheduled activation inside the look-ahead is still probed). Every edge is exact: the
    // window's end at now is ended, its start at now has started.
    // REQ: OA-DSP-136
    #[test]
    fn the_controllers_status_over_each_source_schedule_is_exact() {
        use crate::sua::SuaStatus::{Active, Inactive, Unknown};
        let window = |start_ms, end_ms| SuaSchedule::Window { start_ms, end_ms };
        let at = |source, controller| volume_with(source, controller, "R-1").schedule_at(NOW);
        for source in [
            SuaSchedule::Unknown,
            SuaSchedule::Inactive,
            SuaSchedule::Continuous,
            window(500, 5_000),
        ] {
            assert_eq!(at(source, None), source);
            assert_eq!(at(source, Some(Unknown)), SuaSchedule::Unknown);
        }
        // Active.
        assert_eq!(at(window(500, 5_000), Some(Active)), window(NOW, 5_000));
        assert_eq!(at(window(2_000, 5_000), Some(Active)), window(NOW, 5_000));
        assert_eq!(at(window(0, NOW + 1), Some(Active)), window(NOW, NOW + 1));
        assert_eq!(at(window(0, NOW), Some(Active)), SuaSchedule::Continuous);
        assert_eq!(at(window(0, 900), Some(Active)), SuaSchedule::Continuous);
        for source in [
            SuaSchedule::Unknown,
            SuaSchedule::Inactive,
            SuaSchedule::Continuous,
        ] {
            assert_eq!(at(source, Some(Active)), SuaSchedule::Continuous);
        }
        // Inactive.
        assert_eq!(
            at(window(NOW + 1, 5_000), Some(Inactive)),
            window(NOW + 1, 5_000)
        );
        assert_eq!(
            at(window(2_000, 5_000), Some(Inactive)),
            window(2_000, 5_000)
        );
        assert_eq!(
            at(window(NOW, 5_000), Some(Inactive)),
            SuaSchedule::Inactive
        );
        assert_eq!(at(window(0, 5_000), Some(Inactive)), SuaSchedule::Inactive);
        for source in [
            SuaSchedule::Unknown,
            SuaSchedule::Inactive,
            SuaSchedule::Continuous,
        ] {
            assert_eq!(at(source, Some(Inactive)), SuaSchedule::Inactive);
        }
    }

    // Derivation: the flight enters the crossing volume 300 to 600 s after the cycle's time
    // (1,000,000 ms). A window of the source that opens at 1,100,000 ms covers that, so with the
    // controller inactive the entry is still predicted; a window that opened at 900,000 ms is
    // skipped when inactive and probed when active; one that ended at 900,000 ms is probed when
    // active (to the horizon) and skipped when inactive.
    // REQ: OA-DSP-136
    #[test]
    fn a_window_volume_follows_the_controllers_status_as_defined() {
        use crate::sua::SuaStatus::{Active, Inactive};
        let window = |start_ms, end_ms| SuaSchedule::Window { start_ms, end_ms };
        let entries = |source, controller| {
            let cycle = crossing_cycle(volume_with(source, controller, "R-1"));
            cycle.aircraft[0].alerts.len()
        };
        let upcoming = window(1_100_000, 2_000_000);
        assert_eq!(entries(upcoming, None), 1);
        assert_eq!(entries(upcoming, Some(Inactive)), 1, "still scheduled");
        assert_eq!(entries(upcoming, Some(Active)), 1);
        let open = window(900_000, 2_000_000);
        assert_eq!(entries(open, None), 1);
        assert_eq!(entries(open, Some(Inactive)), 0, "skipped while it is open");
        assert_eq!(entries(open, Some(Active)), 1);
        let ended = window(0, 900_000);
        assert_eq!(
            entries(ended, None),
            0,
            "an ended window has no entry in the horizon"
        );
        assert_eq!(entries(ended, Some(Inactive)), 0);
        assert_eq!(entries(ended, Some(Active)), 1, "active to the horizon");
        // Active to the end of an open window: the entry after the window's end is not predicted.
        let short = window(900_000, 1_200_000);
        assert_eq!(entries(short, None), 0);
        assert_eq!(entries(short, Some(Active)), 0);
    }

    // Derivation: the cycle lists, in table order, each volume probed as active and each skipped
    // as inactive with its basis, copying no text; one the source says is continuous and the
    // controller holds inactive is marked as overriding it, and only that one. An unknown volume
    // is listed in neither. The counts are the list's.
    // REQ: OA-DSP-136
    #[test]
    fn the_cycle_lists_what_it_probed_as_active_and_skipped_as_inactive_with_why() {
        use crate::sua::SuaStatus::{Active, Inactive, Unknown};
        let volumes = [
            volume_with(SuaSchedule::Continuous, None, "R-A"),
            volume_with(SuaSchedule::Continuous, Some(Inactive), "R-B"),
            volume_with(SuaSchedule::Unknown, None, "R-C"),
            volume_with(SuaSchedule::Unknown, Some(Active), "R-D"),
            volume_with(SuaSchedule::Unknown, Some(Inactive), "R-E"),
            volume_with(SuaSchedule::Continuous, Some(Unknown), "R-F"),
            volume_with(
                SuaSchedule::Window {
                    start_ms: 0,
                    end_ms: 2_000_000,
                },
                None,
                "R-G",
            ),
            volume_with(SuaSchedule::Inactive, None, "R-H"),
        ];
        let mut workspace = ProbeWorkspace::new(4, 64 * MIN_PAIR_SAMPLES);
        let cycle = probe_cycle(
            5,
            1_000_000,
            &[],
            64 * MIN_PAIR_SAMPLES,
            (&volumes, SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        );
        let listed: Vec<(u32, SuaListState, SuaBasis, bool)> = workspace
            .sua_listed()
            .iter()
            .map(|l| (l.volume, l.state, l.basis, l.overrides_source))
            .collect();
        use SuaBasis::{Controller, Source};
        use SuaListState::{Active as On, Inactive as Off};
        assert_eq!(
            listed,
            [
                (0, On, Source, false),
                (1, Off, Controller, true),
                (3, On, Controller, false),
                (4, Off, Controller, false),
                (6, On, Source, false),
                (7, Off, Source, false),
            ]
        );
        assert_eq!(
            (cycle.sua_active, cycle.sua_inactive, cycle.sua_overrides),
            (3, 3, 1)
        );
        // A later cycle with no volumes lists nothing and keeps the buffer.
        let cycle = probe_cycle(
            10,
            1_000_000,
            &[],
            64 * MIN_PAIR_SAMPLES,
            (&[], SuaNotLoaded::default(), UNIFORM),
            &mut workspace,
        );
        assert!(workspace.sua_listed().is_empty());
        assert_eq!((cycle.sua_active, cycle.sua_inactive), (0, 0));
    }
}
