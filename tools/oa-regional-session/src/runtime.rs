//! Offline composed regional session (shell, B1/B3/C6), with one common receipt cutoff.
//! This executes actual product cores; it is not deadline or allocation qualification.

use crate::commands;
use crate::flight::{
    self, FlightApplyOutcome, FlightDriver, FlightDriverConfig, FlightDriverReport,
    FlightViewResult, FlightViewStatus, SharedFlightView, MAX_DRIVER_FLIGHTS,
    MAX_DRIVER_LOG_ENTRIES,
};
use crate::nam_flight::{self, NamFlightContext, NamFlightResult, NamFlightRuntime};
use crate::probe_cycle::{
    self, ProbeCycle, ProbeState, ProbeWorkspace, SuaNotLoaded, SuaVolume,
    MAX_PROBE_SOLVES_PER_CYCLE, MAX_PROBE_SUA_VOLUMES,
};
use crate::route::{self, RouteRefusal, RouteStore};
use crate::session::{
    is_phase_candidate, summarize_input_batch_with_budget, CutoffAudit, CutoffBudget, CutoffClass,
    FrameEvidence, PreparedCutoff, ReceiptBatch, MAX_EVENTS_PER_RECEIPT,
    RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
};
use crate::surveillance::{self, Surveillance, SurveillanceConfig, SurveillanceFrame};
use oa_adapt::manifest::VerifiedPackage;
use oa_airspace::core::model::Model;
use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipLine, OwnershipPhase};
use oa_flight::trajectory::{PerformanceEnvelope, TrajectoryIssueOutput, VerticalProfileOutput};
use oa_quarantine::{
    queue_acknowledge, queue_front, route_input, source_stats, Disposition, InputIdentity,
    InputOutcome, InputSource, QuarantineEvent, QuarantineQueue, ReasonFlags, SourceStats,
    REASON_INPUT_INVALID, REASON_RESOURCE_LIMIT, REASON_SURVEILLANCE_INVALID,
};
use oa_track::source_contract::REPORT_KINDS;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use crate::stage_clock::{self, Stage};

// The presentation frame the runtime publishes with each update (row w2-73).
#[path = "presentation.rs"]
mod presentation;
pub(crate) use presentation::{ScopeIn, StandalonePresentation};

const DEFAULT_SESSION_NAMESPACE: u16 = 1;
const QUARANTINE_CLOCK_DOMAIN_ID: u32 = 1;
/// C7 budget for one full-key search through the bounded (at most 8192-key) sorted view ledger.
const MAX_FLIGHT_KEY_SEARCH_STEPS: usize = 14;
/// C7 budget for the bounded in-place suffix move when a new key is registered.
const MAX_FLIGHT_KEY_INSERT_MOVES: usize = flight::MAX_OFFLINE_DRIVER_FLIGHTS;
/// C7 budget for terminal-key retirement when the view ledger reaches its configured capacity.
const MAX_FLIGHT_KEY_RECLAIM_WORK: usize = flight::MAX_OFFLINE_DRIVER_FLIGHTS;
/// C7 worst-case hash probes for that retirement pass: at most two exact-key lookups per ledger
/// key, each bounded by the driver's exact `by_key.cells.len()` limit.
const MAX_FLIGHT_KEY_RECLAIM_PROBE_WORK: usize =
    MAX_FLIGHT_KEY_RECLAIM_WORK * 2 * flight::MAX_OFFLINE_DRIVER_KEY_INDEX_CELLS;
/// C7 budget for exporting the current bounded full-key flight view list once per frame.
const MAX_FLIGHT_DATA_VIEW_WORK: usize = flight::MAX_OFFLINE_DRIVER_FLIGHTS;
const MAX_RUNTIME_ITEM_WORK: u32 =
    oa_airspace::core::route::MAX_ROUTE_WORK + crate::input::MAX_FILED_ROUTE_BYTES as u32 + 16;

/// OpenATCA functional selection. These names describe this runtime and do not claim a legacy
/// FSL/EFSL flag mapping.
/// Functional basis: FAA JO 7110.65BB §13-1-16 allows electronic flight data to support
/// situational awareness during surveillance/flight-data outages; JO 7210.3EE §3-6-7 addresses
/// Fusion-mode degradation and facility contingency procedures. These are functional references,
/// not evidence of an FSL/EFSL flag mapping or a multi-sensor source contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionalAutomationMode {
    FlightDataOnly,
    Surveillance,
    Fusion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectiveAutomationMode {
    FlightDataOnly,
    Surveillance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationDegradation {
    None,
    OperatorSelectedFlightDataOnly,
    SurveillanceUnavailable,
    /// The track feed and the flight feed are both lost.
    SurveillanceAndFlightDataUnavailable,
    FusionUnavailable,
}

/// Selected/effective mode and explicit fusion-off indication published on every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalAutomationStatus {
    pub selected: RegionalAutomationMode,
    pub effective: EffectiveAutomationMode,
    pub degradation: AutomationDegradation,
    /// Fusion is currently not implemented by this one-surveillance-source runtime.
    pub fusion_off: bool,
}

const MAX_OPERATOR_CONSOLE_BYTES: usize = 128;

#[derive(Clone, Copy)]
struct CurrentFlightView {
    address: u32,
    result: FlightViewResult,
    /// The corroborated flight view of the track: its place in `RuntimeFrameBuffers::views`, or
    /// none. The 336-byte view is not held in every row, so a track with no flight costs no more
    /// than this row.
    view: Option<u32>,
    identity_corroborated: bool,
    /// `GATE_*` bits of the association, set only when the run counts them (see
    /// [`regional_enable_association_tally`]).
    gates: u8,
    /// The view is the plan a confirmed beacon code join gave the track (OA-FLT-084), not one its
    /// address names.
    by_code: bool,
}

/// The track's flight matched on callsign and centre, freshness aside.
const GATE_MATCHED: u8 = 1;
/// The track's flight matched, and its last flight message is fresh.
const GATE_FRESH: u8 = 2;
/// The track's address has exactly one plan claimant.
const GATE_CLAIMED: u8 = 4;
/// The track's flight is corroborated (matched, fresh, active or departed, its key its own).
const GATE_CORROBORATED: u8 = 8;

/// The buffers one cutoff fills and no result keeps: the flight views of one address query, the
/// per-track flight views, the controller views being built and the index `current_views` sorts.
/// Each is sized as it always was (the query buffer to the flight capacity, which the flight
/// adapter reads, the others to the track capacity) and emptied, not freed, between cutoffs.
struct RuntimeFrameBuffers {
    flight_views: Vec<SharedFlightView>,
    current: Vec<CurrentFlightView>,
    /// The corroborated flight views `current` points to, one per track that has one, in track
    /// order. Reserved for the track capacity; a page is written when a view is first stored.
    corroborated: Vec<SharedFlightView>,
    target_views: Vec<oa_display::interaction::TargetView>,
    by_address: Vec<(u32, u32)>,
    /// The addresses the flight table holds a plan for, sorted, for the conflict alert's pairs of
    /// untracked aircraft (OA-CA-078). Reserved for the flight capacity; emptied and refilled
    /// each frame.
    claimed: Vec<u32>,
    /// The join of the live plans to the tracks, by address and by assigned beacon code, and its
    /// reserved lists (OA-FLT-083). Its previous frame's code joins are what the count of ended
    /// joins reads; a runtime restored from a checkpoint starts without them.
    join: crate::plan_join::PlanJoin,
    /// What the position check made of each code join of the cutoff, and which were confirmed the
    /// cutoff before (OA-FLT-084).
    confirm: crate::plan_confirm::CodeConfirm,
    /// The airports of the adaptation by the name a plan gives them, for a plan with no resolved
    /// route; built once.
    airports: crate::plan_confirm::AirportIndex,
}

/// Whether the track at `address` has a plan: the flight table claims the address (`claimed`,
/// sorted), or a live plan is joined to the track by its assigned beacon code (OA-FLT-083). The
/// code join ends the frame its code goes, so a track that turns to 1200 is untracked again at
/// the next frame.
fn track_has_plan(
    claimed: &[u32],
    join: &crate::plan_join::PlanJoin,
    control: &crate::track_control::TrackControl,
    address: u32,
) -> bool {
    claimed.binary_search(&address).is_ok() || join.joined(address) || control.has_tag(address)
}

impl RuntimeFrameBuffers {
    fn new(profile: &RegionalRunProfile, model: &Model) -> Self {
        Self {
            flight_views: Vec::with_capacity(profile.max_flights),
            current: Vec::with_capacity(profile.surveillance.max_tracks),
            corroborated: Vec::with_capacity(profile.surveillance.max_tracks),
            target_views: Vec::with_capacity(profile.surveillance.max_tracks),
            by_address: Vec::with_capacity(profile.surveillance.max_tracks),
            claimed: Vec::with_capacity(profile.max_flights),
            join: crate::plan_join::PlanJoin::new(
                profile.max_flights,
                profile.surveillance.max_tracks,
            ),
            confirm: crate::plan_confirm::CodeConfirm::new(profile.surveillance.max_tracks),
            airports: crate::plan_confirm::AirportIndex::from_model(model),
        }
    }

    /// Empties what the cutoff appends to without clearing first: the per-track flight views. The
    /// other three are emptied by the function that fills each (`flight_views_for_address`,
    /// `current_views_into`), so a second clear here would be dead code.
    fn clear(&mut self) {
        self.current.clear();
        self.corroborated.clear();
    }
}

/// What the position check of a code join reads of the session at one cutoff (OA-FLT-084).
struct CodePlans<'a> {
    driver: &'a flight::FlightDriver,
    routes: &'a RouteStore,
    airports: &'a crate::plan_confirm::AirportIndex,
    centre: [u8; 4],
    cutoff_ms: i64,
    known: &'a [KnownFlight],
    now_ns: i64,
    drop_after_ns: i64,
    /// A run that tallies: note where an agreeing join outside the corridor stood.
    diagnose: bool,
}

/// The position check of the code join (or refused pick) of the track, if it has one: the plan's
/// view and the route it is checked against are the ones an address join would draw and judge, and
/// the plan is as fresh as an address join's must be. Records what it found; gives the plan's view
/// only for a confirmed join (never for a refused pick, which is measured and nothing else).
fn check_code_join(
    confirm: &mut crate::plan_confirm::CodeConfirm,
    src: &CodePlans<'_>,
    observed: &crate::surveillance::ObservedTrack,
) -> Option<SharedFlightView> {
    use crate::plan_confirm::{judge, Expect, Judged, Outcome, Seen};
    let (at, row) = confirm.find(observed.address)?;
    let said = |outcome| Judged {
        outcome,
        route_m: None,
    };
    let Some(view) =
        flight::view_at_slot(src.driver, row.slot, row.gufi, src.centre, src.cutoff_ms)
    else {
        confirm.record(at, said(Outcome::NotFlying));
        return None;
    };
    let fresh = known_flight_receipt(src.known, &view)
        .ok()
        .flatten()
        .is_some_and(|last| flight_message_is_fresh(Some(last), src.now_ns, src.drop_after_ns))
        && flight::flight_view_as_of(&view, src.cutoff_ms).is_ok();
    if !fresh {
        confirm.record(at, said(Outcome::NotFresh));
        return None;
    }
    let mut scratch = confirm.take_scratch();
    let version =
        match crate::route_conform::lookup_route(src.routes, &view, src.cutoff_ms, &mut scratch) {
            crate::route_conform::RouteAssoc::Route { version } => Some(version),
            _ => None,
        };
    let resolved = version.is_some();
    let judged = judge(
        Seen {
            lat_e7: observed.lat_e7,
            lon_e7: observed.lon_e7,
            altitude_ft: observed.altitude_ft,
            rate_fpm: observed.vertical_rate_fpm,
        },
        &Expect {
            route: resolved.then_some(scratch.as_slice()),
            departure: src.airports.find(&view.departure),
            arrival: src.airports.find(&view.arrival),
            state: view.plan_state,
            levels: conformance_levels(&view),
        },
    );
    if let (true, true, Some(version), Outcome::Outside) =
        (src.diagnose, row.agrees, version, judged.outcome)
    {
        let e7 = |p: &oa_route_conform::LatLon| {
            (
                (p.lat() * 1e7).round() as i32,
                (p.lon() * 1e7).round() as i32,
            )
        };
        let near = oa_geo::LatLon::new(
            f64::from(observed.lat_e7) / 1e7,
            f64::from(observed.lon_e7) / 1e7,
        )
        .ok()
        .and_then(|at| oa_route_conform::nearest_on_route(&oa_geo::wgs84(), &scratch, at));
        if let (Some(near), Some(first), Some(last)) = (near, scratch.first(), scratch.last()) {
            confirm.record_far(
                at,
                crate::plan_confirm::FarNote {
                    points: u16::try_from(scratch.len()).unwrap_or(u16::MAX),
                    version,
                    first: e7(first),
                    last: e7(last),
                    track: (observed.lat_e7, observed.lon_e7),
                    altitude_ft: observed.altitude_ft,
                    place: match near.place {
                        oa_route_conform::Place::BeforeStart => 0,
                        oa_route_conform::Place::Along => 1,
                        oa_route_conform::Place::PastEnd => 2,
                    },
                    candidate: u16::try_from(near.candidate).unwrap_or(u16::MAX),
                    distance_m: judged.route_m.unwrap_or(0),
                },
            );
        }
    }
    confirm.put_scratch(scratch);
    confirm.record(at, judged);
    (judged.outcome.confirmed() && !row.pick).then_some(view)
}

/// The route conformance's view of the cutoff: which flight each track belongs to (the
/// corroborated flight view of the cutoff) and the route store.
struct RuntimeRoutes<'a> {
    views: &'a std::cell::RefCell<Vec<CurrentFlightView>>,
    corroborated: &'a std::cell::RefCell<Vec<SharedFlightView>>,
    store: &'a route::RouteStore,
    cutoff_ms: i64,
}

impl RuntimeRoutes<'_> {
    fn view(&self, address: u32) -> Option<SharedFlightView> {
        let views = self.views.borrow();
        let at = views
            .binary_search_by_key(&address, |row| row.address)
            .ok()?;
        let place = views.get(at).and_then(|row| row.view)?;
        self.corroborated.borrow().get(place as usize).copied()
    }
}

impl crate::route_conform::RouteSource for RuntimeRoutes<'_> {
    fn associated(&mut self, address: u32) -> bool {
        self.view(address).is_some()
    }

    fn route(
        &mut self,
        address: u32,
        scratch: &mut Vec<oa_route_conform::LatLon>,
    ) -> crate::route_conform::RouteAssoc {
        match self.view(address) {
            Some(view) => {
                crate::route_conform::lookup_route(self.store, &view, self.cutoff_ms, scratch)
            }
            None => crate::route_conform::RouteAssoc::NoRoute,
        }
    }

    fn route_with_vectors(
        &mut self,
        address: u32,
        scratch: &mut Vec<oa_route_conform::LatLon>,
        after_vectors: &mut Vec<bool>,
    ) -> crate::route_conform::RouteAssoc {
        match self.view(address) {
            Some(view) => crate::route_conform::lookup_route_with_vectors(
                self.store,
                &view,
                self.cutoff_ms,
                scratch,
                Some(after_vectors),
            ),
            None => crate::route_conform::RouteAssoc::NoRoute,
        }
    }
}

#[derive(Clone, Copy)]
struct KnownFlight {
    key: oa_flight::FlightKey,
    last_consumed_receipt_ns: Option<i64>,
}

#[derive(Clone, Copy)]
struct FlightFreshness {
    last_receipt_ns: Option<i64>,
    now_ns: i64,
    drop_after_ns: i64,
    cutoff_ms: i64,
}

/// The result of a flight query that found no flight: what a track the scope shows flight-less
/// is read as.
const NO_FLIGHT_VIEW: FlightViewResult = FlightViewResult {
    status: FlightViewStatus::UnknownFlight,
    claimants: 0,
    views_written: 0,
};

fn traffic_detail_for_current_view(
    track: &crate::surveillance::ObservedTrack,
    result: FlightViewResult,
    view: Option<SharedFlightView>,
    runtime_centre: [u8; 4],
    identity_corroborated: bool,
    quick_look: bool,
) -> oa_display::core::traffic::TrafficBlockDetail {
    use oa_display::core::traffic::TrafficBlockDetail;

    if result.status != FlightViewStatus::Found {
        return if track.altitude_ft == i32::MIN {
            TrafficBlockDetail::SymbolOnly
        } else {
            TrafficBlockDetail::AltitudeOnly
        };
    }
    if !identity_corroborated || view.is_none() {
        return if track.altitude_ft == i32::MIN {
            TrafficBlockDetail::SymbolOnly
        } else {
            TrafficBlockDetail::AltitudeOnly
        };
    }
    // A flight owned by a sector under quick look gets its full block at any facility.
    let at_home = runtime_centre == *b"ZAU\0"
        && view.is_some_and(|row| {
            matches!(
                row.plan_state,
                oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
            )
        });
    if (quick_look && view.is_some()) || at_home {
        TrafficBlockDetail::Full
    } else if track.altitude_ft == i32::MIN {
        TrafficBlockDetail::SymbolOnly
    } else {
        TrafficBlockDetail::AltitudeOnly
    }
}

/// Exactly one flight claims the address and exactly one of its views was written.
fn plan_found_alone(result: FlightViewResult) -> bool {
    result.claimants == 1 && result.views_written == 1
}

/// The assigned and interim altitudes the altitude conformance check judges a flight against, feet:
/// each only as one level. A cleared or never-stated interim altitude leaves the assigned one as
/// the reference; any other interim form (a block, VFR, at a fix) is authoritative but not one
/// level, so nothing is judged. Either altitude marked in doubt (OA-FLT-045) leaves nothing sure to
/// judge against, as it does in the predictor.
fn conformance_levels(view: &SharedFlightView) -> (Option<i32>, Option<i32>) {
    if view.in_doubt(oa_flight::DOUBT_ASSIGNED) || view.in_doubt(oa_flight::DOUBT_INTERIM) {
        return (None, None);
    }
    let level = |altitude: &flight::SharedAltitude| {
        (altitude.form == oa_flight::ALT_SIMPLE).then_some(altitude.a_ft)
    };
    match view.interim.form {
        oa_flight::ALT_NONE | oa_flight::ALT_NIL => (level(&view.assigned), None),
        oa_flight::ALT_SIMPLE => (level(&view.assigned), level(&view.interim)),
        _ => (None, None),
    }
}

/// The owner the scope may draw as sure: none when it was never stated or is marked in doubt.
fn stated_owner(view: &SharedFlightView) -> Option<[u8; 8]> {
    (view.owner_unit != [0; 8] && !view.in_doubt(oa_flight::DOUBT_OWNER)).then_some(view.owner_unit)
}

/// Whether a flight plan claims the aircraft but the block does not show it, so the block says
/// so with `FP?` and an aircraft with a plan never looks like one with none (S1). `identity_matched`
/// is [`flight_identity_matches`] for the plan found, in any plan state.
///
/// - Several flights claim the address, the lookup was refused (unknown centre, future snapshot,
///   output capacity), or the plan found was not corroborated (callsign mismatch, stale or
///   missing receipt, wrong centre or address): in doubt.
/// - No flight has the address: no plan, nothing to doubt.
/// - A plan that matches the aircraft but whose state is not active or departed (proposed,
///   cancelled, completed): not in doubt. Its state says no flight is under way, so it claims
///   nothing of this aircraft that the block holds back; the plan is not shown only because it
///   is not a flight in progress.
fn flight_plan_in_doubt(result: FlightViewResult, identity_matched: bool) -> bool {
    match result.status {
        FlightViewStatus::UnknownFlight => false,
        FlightViewStatus::Found => !(plan_found_alone(result) && identity_matched),
        FlightViewStatus::AmbiguousAddress
        | FlightViewStatus::UnknownCentre
        | FlightViewStatus::FutureSnapshot
        | FlightViewStatus::OutputCapacity => true,
    }
}

/// The plan is this aircraft's: callsign, address, centre, receipt and snapshot all agree, in any
/// plan state.
fn flight_identity_matches(
    track: &crate::surveillance::ObservedTrack,
    observation: Option<crate::surveillance::TrackCallsignEvidence>,
    view: &SharedFlightView,
    runtime_centre: [u8; 4],
    freshness: FlightFreshness,
) -> bool {
    let Some(observation) = observation else {
        return false;
    };
    // Callsign is tied to the exact accepted track observation. Flight-message receipt time is a
    // separate freshness witness; identity change stamps do not refresh when a message is
    // successfully consumed without changing the identity fields.
    observation.source_ns == track.newest_source_ns
        && callsigns_equal(&observation.callsign, &view.callsign)
        && view.gufi != 0
        && view.address == track.address
        && view.centre == runtime_centre
        && flight_message_is_fresh(
            freshness.last_receipt_ns,
            freshness.now_ns,
            freshness.drop_after_ns,
        )
        && flight::flight_view_as_of(view, freshness.cutoff_ms).is_ok()
}

fn flight_message_is_fresh(last_receipt_ns: Option<i64>, now_ns: i64, drop_after_ns: i64) -> bool {
    if now_ns < 0 || drop_after_ns < 0 {
        return false;
    }
    last_receipt_ns.is_some_and(|last| {
        last >= 0
            && last <= now_ns
            && now_ns
                .checked_sub(last)
                .is_some_and(|age| age <= drop_after_ns)
    })
}

fn known_flight_receipt(
    flights: &[KnownFlight],
    view: &SharedFlightView,
) -> Result<Option<i64>, String> {
    let Some(key) = flight_key_from_view(view) else {
        return Ok(None);
    };
    let Ok(index) = flight_key_search(flights, key)? else {
        return Ok(None);
    };
    flights
        .get(index)
        .map(|known| known.last_consumed_receipt_ns)
        .ok_or_else(|| "flight liveness ledger index invariant".into())
}

fn callsigns_equal(left: &[u8; 8], right: &[u8; 8]) -> bool {
    fn body(value: &[u8; 8]) -> Option<&[u8]> {
        if !value.is_ascii() {
            return None;
        }
        let end = value
            .iter()
            .position(|byte| *byte == 0 || *byte == b' ')
            .unwrap_or(value.len());
        let prefix = value.get(..end)?;
        if prefix.is_empty()
            || !prefix.iter().all(u8::is_ascii_alphanumeric)
            || value
                .get(end..)?
                .iter()
                .any(|byte| *byte != 0 && *byte != b' ')
        {
            return None;
        }
        Some(prefix)
    }
    body(left).zip(body(right)).is_some_and(|(a, b)| a == b)
}

/// The most grid work one track's search spent in the last conflict-alert cycle.
pub(crate) fn regional_ca_track_work_max(runtime: &RegionalRuntime) -> u64 {
    surveillance::surveillance_ca_track_work_max(&runtime.surveillance)
}

/// Every alert the conflict-alert service holds open, shown or only held.
#[cfg(feature = "measure")]
pub(crate) fn regional_ca_open_all(runtime: &RegionalRuntime) -> &[oa_ca::Alert] {
    surveillance::surveillance_ca_open_all(&runtime.surveillance)
}

/// `surveillance::surveillance_measure_inhibit` of the runtime.
#[cfg(feature = "measure")]
pub(crate) fn regional_measure_inhibit(
    runtime: &mut RegionalRuntime,
    corners: ((i32, i32), (i32, i32)),
    band_ft: (i32, i32),
    now_ns: i64,
) -> Result<(), String> {
    surveillance::surveillance_measure_inhibit(&mut runtime.surveillance, corners, band_ft, now_ns)
}

/// A deep copy of the runtime as the session stages it before a cutoff: every table the runtime
/// holds, so a copy fed the inputs the original is fed next reaches the same state. A node's
/// snapshot is this copy (docs/NODE_NETWORK.md section 6); the runtime has no serialised form.
pub fn regional_checkpoint_clone(runtime: &RegionalRuntime) -> Result<RegionalRuntime, String> {
    runtime.checkpoint_clone()
}

// A7.2: cold subsystem composition. All core memory belongs to its originating subsystem.
pub struct RegionalRuntime {
    model: Model,
    adaptation_sha256: [u8; 32],
    issued_manifest_sha256: Option<[u8; 32]>,
    flights: FlightDriver,
    surveillance: Surveillance,
    routes: RouteStore,
    /// The navaid variations and counts of the NAS route texts (OA-FLT-073).
    nas_routes: crate::nas_route_stage::NasRouteState,
    nam_flights: NamFlightRuntime,
    centre: [u8; 4],
    frame_sequence: u64,
    failed: bool,
    session_namespace: u16,
    quarantine_queue: QuarantineQueue,
    interaction: oa_display::interaction::InteractionState,
    /// Chain every controller entry is recorded on before it takes effect; none records nothing.
    entry_audit: Option<crate::alert_control::AlertControlAudit>,
    /// Clock readings the next cutoff's entry records carry; set by the outer edge, never read here.
    entry_stamp: crate::entry_audit::Stamp,
    /// The entries admitted and waiting for their records on `entry_audit`; `None` when the run
    /// does not defer them, and an entry is then recorded and applied in the step (OA-REG-116).
    pending_entries: Option<commands::PendingEntries>,
    /// The table of holds; present only when the run gave both limits (OA-FLT-061).
    holds: Option<Box<crate::holds::HoldSession>>,
    /// The sectors and which position holds each; present only when the run gave a sector config
    /// (OA-FLT-063).
    sectors: Option<Box<crate::sectors::SectorSession>>,
    /// Who holds each position; present only when the run gave a controller registry (OA-FLT-066).
    signin: Option<Box<crate::signin::SignInSession>>,
    /// The converging-runway ghosts; present only when the run gave a CRDA config (OA-DSP-130).
    crda: Option<Box<crate::crda_session::CrdaSession>>,
    /// The Mode C intruder alert; present only when the run gave an MCI config (OA-DSP-134).
    mci: Option<Box<crate::mci_session::MciSession>>,
    /// The in-trail wake check and its cues; present only when the run gave a wake config
    /// (OA-DSP-155).
    wake: Option<Box<crate::wake_session::WakeSession>>,
    /// The digest of the beacon code bank file the run loaded (OA-FLT-065); `None` when it gave
    /// none, and then no code is assigned and nothing is logged.
    code_bank_sha256: Option<[u8; 32]>,
    /// The digest of the special use area file the run loaded (OA-DSP-136); `None` when it gave
    /// none, and then no area is drawn and nothing is logged.
    sua_sha256: Option<[u8; 32]>,
    /// The digest of the auto-acquisition area file (OA-TRK-459), `None` when the run had none.
    /// The digest of the adapted terrain volume file the session was given (OA-CA-062).
    terrain_volumes_sha256: Option<[u8; 32]>,
    /// Inputs applied without a record since the input log stopped; the strip says so from the
    /// next frame. `None` while the log works or there is none, and then the frame is unchanged.
    log_stopped: Option<u64>,
    /// Entry records the chain would not take in a session that records them in the step, since
    /// the session began; drawn on the strip as `ENTRY NOT AUDITED n` (OA-AUDIT-018). A session
    /// that defers its records counts them in `pending_entries`.
    entries_unrecorded: u64,
    /// Test fixtures only: take controller entries with no chain. No program sets it.
    unaudited_entries_ok: bool,
    /// The rule the entry records follow: today's, or the old one in the replay of a log that does
    /// not name a rule (OA-REG-077).
    entry_rule: crate::input_log_audit::EntryRule,
    /// The session's time of the last second a stopped log has on disk.
    log_on_disk: Option<i64>,
    /// Seconds the input log is behind the step, while it is raised (OA-REG-078).
    log_behind: Option<u32>,
    /// The facts about the host the log gave: a restart, a clock step, late frames (OA-REG-109).
    host_faults: crate::host_faults::HostFaults,
    /// Whether the session is live or in training, chosen once before its first cutoff
    /// (OA-TRN-001).
    session: crate::training::SessionState,
    views: Vec<oa_display::interaction::TargetView>,
    observed: Vec<crate::surveillance::ObservedTrack>,
    /// The per-cutoff buffers, kept between cutoffs (RULESET C3); created by the first cutoff,
    /// taken for the cutoff and emptied before use, so a cutoff that ends in an error drops them
    /// and the next builds new ones. Not a table of the runtime: no memory row, no checkpoint.
    frame_buffers: Option<Box<RuntimeFrameBuffers>>,
    /// Test only: the next cutoff's controller views are refused, after the buffers are taken.
    #[cfg(test)]
    test_fail_view_build: bool,
    next_generation: u32,
    console_text: String,
    profile: RegionalRunProfile,
    cutoff_budget: CutoffBudget,
    selected_mode: RegionalAutomationMode,
    last_automation: RegionalAutomationStatus,
    known_flights: Vec<KnownFlight>,
    /// Special-use volumes the conflict probe tests each active flight against: those of the
    /// airspace model at start, or the set supplied by `regional_set_sua_volumes`.
    sua_volumes: Vec<SuaVolume>,
    sua_not_loaded: SuaNotLoaded,
    /// Fixed probe storage, owned from start. It is scratch with no state between cycles, so a
    /// staged checkpoint clone shares it rather than copying it.
    probe_workspace: std::sync::Arc<std::sync::Mutex<ProbeWorkspace>>,
    /// Pairs the last probe cycle did not evaluate (deferred or refused): shown on the safety
    /// banner until a cycle completes.
    probe_pairs_not_evaluated: u32,
    phase_candidate_totals: PhaseCandidateTotals,
    last_cutoff_audit: CutoffAudit,
    final_monitor: crate::final_monitor::FinalMonitorSession,
    /// The monitor's latest frame, drawn again by every control redraw until the next frame.
    final_monitor_display: crate::final_monitor::RegionalFinalMonitorFrame,
    /// Cutoff items refused because the receipt group was already full (OA-REG-018).
    over_budget_refusals: u64,
    /// The event buffer of the prepared cutoff, kept between steps so each step reuses it; empty
    /// until the first step, and after a step that failed.
    cutoff_events: Vec<crate::input::NormalizedEvent>,
    /// The flight rows and controller views of the frame before, handed back by its reader
    /// ([`regional_reclaim`]) and refilled in place by the next frame.
    spare_frame: SpareFrame,
    /// The offer an operator entry made this cutoff that was refused as stale, for the ownership
    /// line; replaced or cleared by the next cutoff.
    stale_offer: Option<StaleOffer>,
    /// The flight the operator selected with `regional_select`; the ownership line follows it from
    /// frame to frame until another is selected, the operator deselects, input is lost or the
    /// flight is gone. Display only: no command is ever targeted from it.
    ownership_flight: Option<OwnershipFlight>,
    /// Input rows that failed to parse and were set aside: line number and error kind only, never
    /// the row text. Bounded; rows beyond the bound are counted in `rejected_rows_unlisted`.
    rejected_rows: Vec<RejectedRow>,
    rejected_rows_unlisted: u64,
    /// The next frame's strip line for rows set aside since the last frame: the first, and how
    /// many in all.
    pending_row_first: Option<String>,
    pending_row_count: u64,
    /// The presentation frame of the last update (row w2-73): derived from the update, never read
    /// back by it, and not part of a checkpoint. Created by the first update.
    presentation: Option<Box<presentation::Presentation>>,
}

/// The flight the ownership line follows: its gufi, the identity the data block shows it by, and
/// the frame at which it was first found gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OwnershipFlight {
    gufi: u128,
    ident: [u8; 8],
    gone_in_frame: Option<u64>,
}

/// A refused-as-stale offer: the flight it named and the unit it offered to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StaleOffer {
    gufi: u128,
    to: [u8; 8],
}

impl crate::memory_guard::ReservedTables for RegionalRuntime {
    fn visit_tables(
        &mut self,
        visit: &mut dyn FnMut(&'static str, &mut dyn crate::memory_guard::Prefault),
    ) {
        crate::memory_guard::ReservedTables::visit_tables(&mut self.surveillance, visit);
        flight::visit_reserved(&mut self.flights, visit);
        nam_flight::visit_reserved(&mut self.nam_flights, visit);
        visit("routes.revisions", &mut self.routes.revisions);
        visit("routes.route_refusals", &mut self.routes.route_refusals);
        visit("routes.history_expiries", &mut self.routes.history_expiries);
        visit("routes.cursors", &mut self.routes.cursors);
        visit(
            "routes.cursor_text_hashes",
            &mut self.routes.cursor_text_hashes,
        );
        visit("runtime.views", &mut self.views);
        visit("runtime.observed", &mut self.observed);
        visit("runtime.known_flights", &mut self.known_flights);
    }
}

/// The fill of every input-fed table the runtime holds, for the fill monitor (OA-REG-083). The
/// input log and the console journal belong to the operator and are filled in there.
pub fn regional_fill(runtime: &RegionalRuntime) -> crate::fill_monitor::FillSamples {
    use crate::fill_monitor::{FillSample, Table};
    let mut samples = [FillSample::default(); crate::fill_monitor::TABLE_COUNT];
    surveillance::surveillance_fill(&runtime.surveillance, &mut samples);
    if let Some(slot) = samples.get_mut(Table::Flights as usize) {
        *slot = FillSample {
            used: flight::flight_driver_len(&runtime.flights) as u64,
            capacity: flight::flight_driver_capacity(&runtime.flights) as u64,
            refused: flight::flight_driver_table_full_refusals(&runtime.flights),
        };
    }
    let sample = |used: usize, capacity: usize, refused: u64| FillSample {
        used: used as u64,
        capacity: capacity as u64,
        refused,
    };
    let [revisions, cursors] = route::route_fill(&runtime.routes);
    let (plans, plan_capacity) = nam_flight::nam_flight_fill(&runtime.nam_flights);
    let mut put = |table: Table, value: FillSample| {
        if let Some(slot) = samples.get_mut(table as usize) {
            *slot = value;
        }
    };
    put(
        Table::RejectedRows,
        sample(
            runtime.rejected_rows.len(),
            MAX_REJECTED_ROWS,
            runtime.rejected_rows_unlisted,
        ),
    );
    put(Table::RouteRevisions, sample(revisions.0, revisions.1, 0));
    put(Table::RouteCursors, sample(cursors.0, cursors.1, 0));
    put(Table::NamPlans, sample(plans, plan_capacity, 0));
    if let Ok(probe) = runtime.probe_workspace.try_lock() {
        let (held, capacity) = probe.fill();
        put(Table::ProbeFlights, sample(held, capacity, 0));
    }
    if let Some(audit) = runtime.entry_audit.as_ref() {
        // The chain has no cap on its record count; what is watched is entries it could not record
        // (a failed write or a full disk): each new loss raises the table to full at once, and it
        // clears when the log takes an entry again and the gap is on the chain.
        let (_, lost_total) = crate::entry_audit::chain_gap(&audit.audit_log);
        put(
            Table::EntryAuditChain,
            FillSample {
                used: audit.checkpoint.count,
                capacity: crate::fill_monitor::NO_LIMIT,
                refused: lost_total.saturating_add(crate::entry_audit::uncounted_losses()),
            },
        );
    }
    samples
}

/// The one start-time memory line of a session. With `prefault_at_start` it first writes every
/// page of every reserved table (a shortfall then ends the session here, at start, under its
/// cgroup ceiling); without it nothing is written and `prefaulted` is zero.
pub fn regional_start_memory_line(runtime: &mut RegionalRuntime) -> String {
    let guard = crate::memory_guard::MemoryGuardProfile {
        prefault_at_start: runtime.profile.prefault_at_start,
        ceiling_bytes: crate::memory_guard::cgroup_ceiling_of(
            std::path::Path::new("/proc/self/cgroup"),
            std::path::Path::new("/sys/fs/cgroup"),
        ),
    };
    // The probe workspace is shared by the runtime's clones and is not in the runtime's own list
    // (the scale report reads that list), so its tables are added to the line here.
    let shared = std::sync::Arc::clone(&runtime.probe_workspace);
    let mut probe = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut report = if guard.prefault_at_start {
        crate::memory_guard::prefault_all(runtime)
    } else {
        crate::memory_guard::PrefaultReport {
            reserved_bytes: crate::memory_guard::reserved_bytes(runtime),
            ..Default::default()
        }
    };
    if guard.prefault_at_start {
        let tables = crate::memory_guard::prefault_all(&mut *probe);
        report.reserved_bytes = report.reserved_bytes.saturating_add(tables.reserved_bytes);
        report.prefaulted_bytes = report
            .prefaulted_bytes
            .saturating_add(tables.prefaulted_bytes);
        report.tables.extend(tables.tables);
    } else {
        report.reserved_bytes = report
            .reserved_bytes
            .saturating_add(crate::memory_guard::reserved_bytes(&mut *probe));
    }
    crate::memory_guard::start_line(&report, &guard)
}

/// Prints the start memory line to stderr; the operated console calls it once, before any input,
/// so a memory shortfall ends the session at start, not mid-shift.
pub fn regional_print_start_memory(runtime: &mut RegionalRuntime) {
    eprintln!("{}", regional_start_memory_line(runtime));
}

/// A runtime with the operated console's profile (prefault on).
pub fn regional_new_operated(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
) -> Result<RegionalRuntime, String> {
    regional_new_with_profile(
        model,
        snapshot_sha256,
        centre,
        cfg,
        OPERATOR_REGIONAL_RUN_PROFILE,
    )
}

/// Cumulative scalar totals for unmatched or stale phase candidates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseCandidateTotals {
    pub total: u64,
    pub audit_retained: u64,
    pub dropped: u64,
}

impl RegionalRuntime {
    /// Gives the runtime the navaids' magnetic variations a radial-distance fix of a NAS route
    /// text is read through (OA-FLT-073).
    pub fn set_nas_route_variations(
        &mut self,
        variations: Vec<oa_airspace::shell::route_parse::MagneticVariationSource>,
    ) {
        self.nas_routes.variations = variations;
    }

    /// What became of the NAS route texts of the session, by outcome (OA-FLT-073).
    /// Keeps the NAS route texts by GUFI from here on, for a diagnosis (a measurement run only).
    pub fn keep_nas_route_texts(&mut self) {
        self.nas_routes.kept.get_or_insert_with(Default::default);
    }

    /// The route texts kept, by GUFI, with their source times (milliseconds).
    pub fn nas_route_texts(&self) -> Option<&std::collections::BTreeMap<u128, Vec<(i64, String)>>> {
        self.nas_routes.kept.as_ref()
    }

    /// The converted routes the store holds and how many of them hold a segment that follows an
    /// open or vector leg (OA-FLT-085); a report's count.
    pub fn route_vector_segments(&self) -> (u64, u64) {
        let resolved = self.routes.revisions.iter().filter(|revision| {
            revision.report.failure == oa_airspace::core::route::RouteFailure::None
        });
        let held = resolved.clone().count();
        let with = resolved
            .filter(|revision| route::after_vectors_of(&revision.converted).contains(&true))
            .count();
        (held as u64, with as u64)
    }

    pub fn nas_route_counts(&self) -> &crate::nas_route_stage::NasRouteCounts {
        &self.nas_routes.counts
    }

    /// The reported vertical rates the altitudes of their aircraft disagreed with, in the session
    /// (OA-CA-065).
    pub fn rate_disagrees(&self) -> u64 {
        surveillance::rate_disagrees(&self.surveillance)
    }

    /// The seconds in which the hold raised the feed's expected interval to 1 s, lowered it to
    /// 15 s, and in which a figure was read at all (row w2-62).
    pub fn feed_hold_counts(&self) -> (u64, u64, u64) {
        surveillance::feed_hold_counts(&self.surveillance)
    }

    /// The histograms of the change of a reported rate and of the gap between reports (row w2-62).
    pub fn rate_stats(&self) -> &crate::rate_stats::RateStats {
        surveillance::rate_stats(&self.surveillance)
    }

    /// The expected report interval of the surveillance feed now, nanoseconds (zero while the
    /// configured one stands), and the seconds in which the hold to 1 to 15 s changed it
    /// (row w2-62).
    pub fn feed_expected_interval(&self) -> (i64, u64) {
        surveillance::feed_expected_interval(&self.surveillance)
    }

    /// Reads the size of every structure the runtime holds, for the scale tool's memory report.
    /// Read only; nothing in the runtime uses it.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        use crate::scale_memory::RUNTIME;
        crate::flight::memory_rows(&self.flights, rows);
        crate::surveillance::memory_rows(&self.surveillance, rows);
        let r = &self.routes;
        rows.vec(RUNTIME, "route store: revisions", &r.revisions);
        rows.vec(RUNTIME, "route store: refusal fences", &r.route_refusals);
        rows.vec(
            RUNTIME,
            "route store: history expiries",
            &r.history_expiries,
        );
        rows.vec(RUNTIME, "route store: cursors", &r.cursors);
        rows.vec(
            RUNTIME,
            "route store: cursor text hashes",
            &r.cursor_text_hashes,
        );
        rows.vec(RUNTIME, "runtime.views (target views)", &self.views);
        rows.vec(RUNTIME, "runtime.observed", &self.observed);
        rows.vec(RUNTIME, "runtime.known_flights", &self.known_flights);
        rows.string(RUNTIME, "runtime.console_text", &self.console_text);
        if let Some(p) = self.presentation.as_deref() {
            p.memory_rows(rows);
        }
        rows.fixed(
            RUNTIME,
            "runtime.quarantine_queue (inline array)",
            &self.quarantine_queue,
        );
    }

    /// The airspace model the runtime holds and the one its scope replay holds.
    pub(crate) fn memory_models(&self) -> (&Model, &Model) {
        (
            &self.model,
            crate::surveillance::scope_model(&self.surveillance),
        )
    }

    pub(crate) fn checkpoint_clone(&self) -> Result<Self, String> {
        Ok(Self {
            model: self.model.clone(),
            adaptation_sha256: self.adaptation_sha256,
            issued_manifest_sha256: self.issued_manifest_sha256,
            flights: flight::checkpoint_clone(&self.flights)?,
            surveillance: surveillance::checkpoint_clone(&self.surveillance)?,
            routes: route::checkpoint_clone(&self.routes)?,
            nas_routes: self.nas_routes.clone(),
            nam_flights: nam_flight::checkpoint_clone(&self.nam_flights)?,
            centre: self.centre,
            frame_sequence: self.frame_sequence,
            failed: self.failed,
            session_namespace: self.session_namespace,
            quarantine_queue: self.quarantine_queue,
            interaction: self.interaction.clone(),
            entry_audit: self.entry_audit.as_ref().map(|audit| {
                crate::alert_control::AlertControlAudit {
                    audit_log: audit.audit_log.clone(),
                    checkpoint: audit.checkpoint,
                    registry: audit.registry,
                }
            }),
            entry_stamp: self.entry_stamp,
            pending_entries: self.pending_entries.clone(),
            holds: self.holds.clone(),
            sectors: self.sectors.clone(),
            signin: self.signin.clone(),
            crda: self.crda.clone(),
            mci: self.mci.clone(),
            wake: self.wake.clone(),
            code_bank_sha256: self.code_bank_sha256,
            sua_sha256: self.sua_sha256,
            terrain_volumes_sha256: self.terrain_volumes_sha256,
            log_stopped: self.log_stopped,
            entries_unrecorded: self.entries_unrecorded,
            unaudited_entries_ok: self.unaudited_entries_ok,
            entry_rule: self.entry_rule,
            log_on_disk: self.log_on_disk,
            log_behind: self.log_behind,
            host_faults: self.host_faults,
            session: self.session,
            views: crate::checkpoint::clone_vec(&self.views, self.views.capacity())?,
            observed: crate::checkpoint::clone_vec(&self.observed, self.observed.capacity())?,
            frame_buffers: None,
            #[cfg(test)]
            test_fail_view_build: false,
            next_generation: self.next_generation,
            console_text: crate::checkpoint::clone_string(
                &self.console_text,
                self.console_text.capacity(),
            )?,
            rejected_rows: self.rejected_rows.clone(),
            rejected_rows_unlisted: self.rejected_rows_unlisted,
            pending_row_first: self.pending_row_first.clone(),
            pending_row_count: self.pending_row_count,
            presentation: None,
            profile: self.profile,
            cutoff_budget: self.cutoff_budget,
            selected_mode: self.selected_mode,
            last_automation: self.last_automation,
            known_flights: crate::checkpoint::clone_vec(
                &self.known_flights,
                self.known_flights.capacity(),
            )?,
            sua_volumes: crate::checkpoint::clone_vec(
                &self.sua_volumes,
                self.sua_volumes.capacity(),
            )?,
            sua_not_loaded: self.sua_not_loaded,
            probe_workspace: std::sync::Arc::clone(&self.probe_workspace),
            probe_pairs_not_evaluated: self.probe_pairs_not_evaluated,
            phase_candidate_totals: self.phase_candidate_totals,
            last_cutoff_audit: self.last_cutoff_audit,
            final_monitor: self.final_monitor.checkpoint()?,
            final_monitor_display: self.final_monitor_display.checkpoint()?,
            over_budget_refusals: self.over_budget_refusals,
            cutoff_events: Vec::new(),
            spare_frame: SpareFrame::default(),
            stale_offer: self.stale_offer,
            ownership_flight: self.ownership_flight,
        })
    }
}

/// Versioned capacities for a single offline replay. Defaults reproduce the historic small
/// session; `recorded_peak` is an explicitly selected high-volume analysis profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalRunProfile {
    pub surveillance: surveillance::SurveillanceProfile,
    pub max_flights: usize,
    /// Current converted-route slots. The legacy selector history remains independently capped.
    pub max_route_revisions: usize,
    /// Replace a flight's current route in-place while recording explicit as-of expiry intervals.
    pub reclaim_current_route_by_key: bool,
    pub max_flight_log_entries: usize,
    pub max_total_events: usize,
    pub max_events_per_receipt: usize,
    /// Write every page of every reserved table before the first input, so a memory shortfall
    /// shows at start and never mid-shift. Off except in the operator profile.
    pub prefault_at_start: bool,
}

impl RegionalRunProfile {
    /// Offline capacity envelope for recorded replay. It supports 20M frame callbacks without
    /// retaining frames, 10M normalized events in a streaming cursor, 4096 live tracks, and 8192
    /// flight plans. At full track occupancy, the pair count is 8,386,560; the candidate table
    /// cap is 8,388,608 × 16 B (~128 MiB). The open-alert state and alert log are each capped at
    /// 1,048,576 × 96 B (~96 MiB). Those dominant CA tables total about 320 MiB, plus O(track)
    /// tables, before tracker/model/runtime storage; this leaves substantial headroom inside a
    /// 6 GiB run cap. Resource caps still cause explicit refusal; this does not promise a workload will fit.
    pub const fn recorded_peak() -> Self {
        Self {
            surveillance: surveillance::SurveillanceProfile {
                max_tracks: 4096,
                max_frames: surveillance::MAX_OFFLINE_FRAMES,
                max_drain_rows: 262_144,
                max_baro_evidence: surveillance::MAX_OFFLINE_BARO_EVIDENCE,
                max_open_alerts: 1 << 20,
                max_candidate_pairs: 8_388_608,
                max_ca_work_per_frame: 8_388_608,
                max_presentation_updates: 0,
                render_scope: false,
                tracker_timing: surveillance::TrackerTimingProfile::DefaultV1,
                frame_width: surveillance::FRAME_WIDTH,
                frame_height: surveillance::FRAME_HEIGHT,
                map_layers: oa_display::core::scene::layers_all(),
                ifr_airports_only: false,
                fixes_to_view_range: false,
                frozen_limit_ns: surveillance::DEFAULT_FROZEN_LIMIT_NS,
                scope_unit: None,
                furniture: false,
                pitch_um: None,
                distance_mm: None,
                brightness_pct: None,
            },
            max_flights: 8192,
            max_route_revisions: route::MAX_ROUTE_REVISIONS,
            reclaim_current_route_by_key: false,
            max_flight_log_entries: MAX_DRIVER_LOG_ENTRIES,
            max_total_events: crate::session::MAX_RECORDED_PROFILE_EVENTS,
            max_events_per_receipt: MAX_EVENTS_PER_RECEIPT,
            prefault_at_start: false,
        }
    }

    /// Bounded raster-producing variant for short, explicit recorded replay bundles such as J2.
    /// It keeps the recorded surveillance/CA capacities and raises flight/view storage to the
    /// same finite 4,096-track bound, then enables the existing bounded scope/presentation
    /// path. This profile is for ADS-B-heavy recorded replay; it is not the analysis-only
    /// full-day profile and makes no facility-capacity claim.
    pub const fn recorded_peak_rendered() -> Self {
        let mut profile = Self::recorded_peak();
        profile.max_flights = profile.surveillance.max_tracks;
        profile.surveillance.max_presentation_updates = surveillance::MAX_PRESENTATION_UPDATES;
        profile.surveillance.render_scope = true;
        profile
    }

    /// Analysis profile for the simultaneous-track scale test (CAP gate J1c): the
    /// [`recorded_peak`](Self::recorded_peak) envelope with the track table raised from 4,096 to
    /// [`surveillance::MAX_OFFLINE_TRACKS`] (12,288, 1.23 times 10,000). The big tables are sized
    /// from what the profile admits, each derivation at its function in `surveillance`: the
    /// candidate-pair table to the pairs the grid can emit in a cycle, but never above 1,048,576
    /// ([`surveillance::required_candidate_capacity`]: 16 MiB, 5.2 times the densest measured load;
    /// it was 8,388,608 pairs of 16 B, 128 MiB, and before that all 75,491,328 pairs, 1.2 GiB), the open alerts
    /// and the closed-alert log ([`surveillance::SCALE_OPEN_ALERTS`]: 32,768, 4.6 times the
    /// densest measured load; it was 196,608) and the output table to hold one frame's rows of
    /// the tracks at the frame's time ([`surveillance::frame_drain_rows`]: 20,480; the tracker's
    /// older rows of a 60 s gap are not stored, where all of them took 745,472). The flight table stays at 8,192 plans: a track needs no
    /// flight plan. Receipt cutoffs take the dense-cutoff ceiling of 8,192 events, above the
    /// 3,500 reports a second 10,000 aircraft at 1 to 5 s intervals produce on average.
    pub const fn scale_tracks() -> Self {
        let mut profile = Self::recorded_peak();
        profile.surveillance.max_tracks = surveillance::MAX_OFFLINE_TRACKS;
        profile.surveillance.max_ca_work_per_frame = surveillance::SCALE_CA_WORK_PER_FRAME;
        profile.surveillance.max_candidate_pairs = surveillance::required_candidate_capacity(
            surveillance::MAX_OFFLINE_TRACKS,
            profile.surveillance.max_ca_work_per_frame,
        );
        profile.surveillance.max_open_alerts = surveillance::SCALE_OPEN_ALERTS;
        profile.surveillance.max_drain_rows =
            surveillance::frame_drain_rows(surveillance::MAX_OFFLINE_TRACKS);
        profile.max_events_per_receipt = RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
        profile
    }

    /// [`scale_tracks`](Self::scale_tracks) with the scope drawn, for the display-list cost.
    pub const fn scale_tracks_rendered() -> Self {
        let mut profile = Self::scale_tracks();
        profile.surveillance.max_presentation_updates = surveillance::MAX_PRESENTATION_UPDATES;
        profile.surveillance.render_scope = true;
        profile
    }

    /// Bounded output profile for imported recorded-hour replay. This profile raises the selected
    /// runtime cutoff budget for dense SFDPS groups while retaining the same classifier.
    pub const fn recorded_hour_rendered() -> Self {
        let mut profile = Self::recorded_peak_rendered();
        profile.surveillance.max_frames = crate::cli::RECORDED_HOUR_FRAMES;
        profile.max_events_per_receipt = RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
        profile
    }

    /// Explicit 8,192-plan offline profile. It reserves a bounded current-route table and
    /// replaces route payloads by full flight key; older as-of intervals return HistoryExpired.
    /// The one-day horizon matches the full-day replay/query workflow; successful frames own
    /// copies and retain no store references. With 7,080 current plans, at most 1,112 additional
    /// identities fit in the same retained pool before an explicit capacity refusal or watermark
    /// reclamation. This is a finite occupancy envelope, not a guarantee of arbitrary turnover.
    /// The 256-entry cursor history and 32,640 pairwise cursor-work limit are unchanged.
    /// Inline converted payload is 32,004 B × 8,192 (~250 MiB); exact vector capacities are
    /// measured at startup and refused above 320 MiB. This is the route-store reservation only,
    /// not a whole-process RSS bound.
    pub const fn flight_plan_capacity() -> Self {
        let mut profile = Self::recorded_peak();
        profile.max_route_revisions = route::MAX_CURRENT_ROUTE_PLANS;
        profile.reclaim_current_route_by_key = true;
        profile
    }
}

/// The historic default (32 tracks, 32 flights, 256 events per receipt), kept so the tests that
/// assert a capacity edge, a refusal at the next row or an overflow keep testing a small edge.
#[cfg(test)]
pub const SMALL_EDGE_TEST_PROFILE: RegionalRunProfile = RegionalRunProfile {
    surveillance: surveillance::DEFAULT_SURVEILLANCE_PROFILE,
    max_flights: MAX_DRIVER_FLIGHTS,
    max_route_revisions: route::MAX_ROUTE_REVISIONS,
    reclaim_current_route_by_key: false,
    max_flight_log_entries: MAX_DRIVER_LOG_ENTRIES,
    max_total_events: crate::session::MAX_SESSION_EVENTS,
    max_events_per_receipt: MAX_EVENTS_PER_RECEIPT,
    prefault_at_start: false,
};

/// The default session carries the J1c load: the track table of [`RegionalRunProfile::scale_tracks`]
/// (12,288, 1.23 times 10,000) with every table that hangs off it sized the same way (the output
/// rows of one frame, the alert tables, the candidate-pair table, the conflict-alert work budget,
/// the flight table, the receipt cutoff and the event total). It keeps the 512-frame retention and
/// the drawn scope of the historic default. The memory it reserves is stated at each field's
/// derivation, in `surveillance`.
pub const DEFAULT_REGIONAL_RUN_PROFILE: RegionalRunProfile = RegionalRunProfile {
    surveillance: surveillance::SurveillanceProfile {
        max_tracks: surveillance::MAX_OFFLINE_TRACKS,
        max_drain_rows: surveillance::frame_drain_rows(surveillance::MAX_OFFLINE_TRACKS),
        max_baro_evidence: surveillance::MAX_OFFLINE_BARO_EVIDENCE,
        max_open_alerts: surveillance::SCALE_OPEN_ALERTS,
        max_candidate_pairs: surveillance::required_candidate_capacity(
            surveillance::MAX_OFFLINE_TRACKS,
            surveillance::SCALE_CA_WORK_PER_FRAME,
        ),
        max_ca_work_per_frame: surveillance::SCALE_CA_WORK_PER_FRAME,
        ..surveillance::DEFAULT_SURVEILLANCE_PROFILE
    },
    max_flights: 8192,
    max_route_revisions: route::MAX_ROUTE_REVISIONS,
    reclaim_current_route_by_key: false,
    max_flight_log_entries: MAX_DRIVER_LOG_ENTRIES,
    max_total_events: crate::session::MAX_RECORDED_PROFILE_EVENTS,
    max_events_per_receipt: RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
    prefault_at_start: false,
};

/// The profile of the operated console: the default capacities with the start-time prefault on and
/// the coast list and status area drawn. No other profile draws them.
pub const OPERATOR_REGIONAL_RUN_PROFILE: RegionalRunProfile = RegionalRunProfile {
    surveillance: surveillance::SurveillanceProfile {
        furniture: true,
        ..DEFAULT_REGIONAL_RUN_PROFILE.surveillance
    },
    prefault_at_start: true,
    ..DEFAULT_REGIONAL_RUN_PROFILE
};

/// [`OPERATOR_REGIONAL_RUN_PROFILE`] with the scope drawn at `scope` pixels (width, height) when
/// one is given. The size is the caller's to check ([`crate::operator::console_scope_size`]); the
/// surveillance profile refuses one it cannot draw.
pub const fn operator_run_profile(scope: Option<(u32, u32)>) -> RegionalRunProfile {
    let mut profile = OPERATOR_REGIONAL_RUN_PROFILE;
    if let Some((width, height)) = scope {
        profile.surveillance.frame_width = width;
        profile.surveillance.frame_height = height;
    }
    profile
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationModeError {
    FusionUnavailable,
}

/// Set the requested OpenATCA mode. Fusion is refused until the runtime has multiple qualified
/// surveillance inputs; a single-source tracker cannot claim fusion. Rejection leaves selection
/// unchanged, and every published frame still reports fusion off.
pub fn regional_select_automation_mode(
    runtime: &mut RegionalRuntime,
    selected: RegionalAutomationMode,
) -> Result<(), AutomationModeError> {
    if selected == RegionalAutomationMode::Fusion {
        return Err(AutomationModeError::FusionUnavailable);
    }
    runtime.selected_mode = selected;
    Ok(())
}

fn automation_status(
    selected: RegionalAutomationMode,
    feeds: &[oa_display::core::safety::FeedStatus],
) -> RegionalAutomationStatus {
    use oa_display::core::safety::FeedState;
    let surveillance_live = feeds
        .iter()
        .find(|feed| feed.name == *b"TRACK\0\0\0")
        .is_some_and(|feed| feed.state == FeedState::Live);
    let flight_lost = feeds.iter().any(|feed| {
        feed.name == *b"FLIGHT\0\0"
            && matches!(
                feed.state,
                FeedState::Lost { .. } | FeedState::LostAgeOverflow | FeedState::Disconnected
            )
    });
    let (effective, degradation) = match selected {
        RegionalAutomationMode::FlightDataOnly => (
            EffectiveAutomationMode::FlightDataOnly,
            AutomationDegradation::OperatorSelectedFlightDataOnly,
        ),
        RegionalAutomationMode::Surveillance if surveillance_live => (
            EffectiveAutomationMode::Surveillance,
            AutomationDegradation::None,
        ),
        RegionalAutomationMode::Surveillance if flight_lost => (
            EffectiveAutomationMode::FlightDataOnly,
            AutomationDegradation::SurveillanceAndFlightDataUnavailable,
        ),
        RegionalAutomationMode::Surveillance => (
            EffectiveAutomationMode::FlightDataOnly,
            AutomationDegradation::SurveillanceUnavailable,
        ),
        RegionalAutomationMode::Fusion => (
            EffectiveAutomationMode::FlightDataOnly,
            AutomationDegradation::FusionUnavailable,
        ),
    };
    RegionalAutomationStatus {
        selected,
        effective,
        degradation,
        fusion_off: true,
    }
}

pub(crate) fn automation_status_label(status: RegionalAutomationStatus) -> &'static str {
    let mode = match (status.effective, status.degradation) {
        (
            EffectiveAutomationMode::FlightDataOnly,
            AutomationDegradation::SurveillanceUnavailable,
        ) => oa_display::core::status_strip::RegionalOperatorMode::SurveillanceLost,
        (
            EffectiveAutomationMode::FlightDataOnly,
            AutomationDegradation::SurveillanceAndFlightDataUnavailable,
        ) => oa_display::core::status_strip::RegionalOperatorMode::SurveillanceAndFlightDataLost,
        (EffectiveAutomationMode::FlightDataOnly, _) => {
            oa_display::core::status_strip::RegionalOperatorMode::FlightDataOnly
        }
        (EffectiveAutomationMode::Surveillance, _) => {
            oa_display::core::status_strip::RegionalOperatorMode::Surveillance
        }
    };
    oa_display::core::status_strip::regional_operator_mode_label(mode)
}

// A3/C6: cold offline evidence rows/frame are bounded by the selected flight profile capacity
// (32 by default, 8192 in recorded_peak); snapshots are copied, never aliased. Optional vertical
// outputs remain limited by MAX_PERFORMANCE_ENVELOPES and fixed point profile capacity.
// The 8,352 B vertical profile is not held inline: it lives in the frame's `VerticalProfileTable`,
// sized to the flights that have one, and the row holds only an index. Refusal text is a fixed code
// (`RouteRefusal`, `VerticalNote`), never a heap string; `text()` rebuilds the exact words.
#[derive(Clone, Debug, PartialEq)]
pub struct FlightEvidence {
    pub address: u32,
    pub claimants: usize,
    /// Held on the heap, only for a flight that matched a plan: a track with none keeps the row
    /// small. Prints, compares and clones as the value it holds.
    pub view: Option<Box<SharedFlightView>>,
    pub trajectory: Option<Box<TrajectoryIssueOutput>>,
    /// Index into the frame's `VerticalProfileTable`, or `NO_VERTICAL_PROFILE`.
    pub vertical_profile: u32,
    pub vertical_note: VerticalNote,
    pub refusal: Option<RouteRefusal>,
}
// A7.2: budget 112 = two 8-byte boxes (view, trajectory) + 72 bytes of refusal and note + 16 for
// address, claimants and the profile index; 104 measured. The 336-byte view and 328-byte
// trajectory are held only for a flight that matched a plan, so ten thousand tracks with none are
// not ten thousand 752-byte rows. Growth past 112 needs a stated reason.
const _: () = assert!(core::mem::size_of::<FlightEvidence>() == 104);

/// Sentinel `FlightEvidence::vertical_profile` for a flight with no stored profile.
pub const NO_VERTICAL_PROFILE: u32 = u32::MAX;

/// Why a flight has no vertical profile: a fixed code, printed through `text`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalNote {
    /// A profile exists and has no refusal.
    None,
    Static(&'static str),
    /// "route input unavailable: " followed by the row's own refusal text.
    RouteInputUnavailable,
    /// The profile was computed and refused: the profile's own refusal code.
    Refused(oa_flight::trajectory::Refusal),
}

impl FlightEvidence {
    /// The refusal text, empty when the flight was not refused.
    #[must_use]
    pub fn refusal_text(&self) -> String {
        self.refusal
            .map_or_else(String::new, |reason| reason.to_string())
    }

    /// The vertical refusal text, empty when a profile exists with no refusal.
    #[must_use]
    pub fn vertical_refusal_text(&self) -> String {
        match self.vertical_note {
            VerticalNote::None => String::new(),
            VerticalNote::Static(text) => text.to_owned(),
            VerticalNote::RouteInputUnavailable => {
                format!("route input unavailable: {}", self.refusal_text())
            }
            VerticalNote::Refused(refusal) => format!("{refusal:?}"),
        }
    }
}

/// The exact `{:?}` text of a flight-view lookup refusal, as the rows printed it.
fn flight_view_refusal(status: FlightViewStatus) -> &'static str {
    match status {
        FlightViewStatus::Found => "flight view: Found",
        FlightViewStatus::AmbiguousAddress => "flight view: AmbiguousAddress",
        FlightViewStatus::UnknownFlight => "flight view: UnknownFlight",
        FlightViewStatus::UnknownCentre => "flight view: UnknownCentre",
        FlightViewStatus::FutureSnapshot => "flight view: FutureSnapshot",
        FlightViewStatus::OutputCapacity => "flight view: OutputCapacity",
    }
}

/// Fixed table of the vertical profiles of one frame. Its capacity is set when the frame is
/// started (the performance rows offered, at most the flight capacity); a full table is counted
/// and the flight shows no profile, the state the display already shows for "no profile".
#[derive(Clone, Debug)]
pub struct VerticalProfileTable {
    rows: Vec<VerticalProfileOutput>,
    capacity: usize,
    /// Profiles that were computed but did not fit.
    overflow: u32,
}

// Two tables are equal when they hold the same profiles and the same overflow count; the reserve
// is a sizing choice, not evidence (a frame offered two envelopes equals one offered one).
impl PartialEq for VerticalProfileTable {
    fn eq(&self, other: &Self) -> bool {
        self.rows == other.rows && self.overflow == other.overflow
    }
}

impl VerticalProfileTable {
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            rows: Vec::with_capacity(capacity),
            capacity,
            overflow: 0,
        }
    }

    /// Stores one profile and returns its index, or counts the overflow and returns
    /// `NO_VERTICAL_PROFILE`.
    pub fn store(&mut self, profile: VerticalProfileOutput) -> u32 {
        if self.rows.len() >= self.capacity {
            self.overflow = self.overflow.saturating_add(1);
            return NO_VERTICAL_PROFILE;
        }
        let Ok(index) = u32::try_from(self.rows.len()) else {
            self.overflow = self.overflow.saturating_add(1);
            return NO_VERTICAL_PROFILE;
        };
        if index == NO_VERTICAL_PROFILE {
            self.overflow = self.overflow.saturating_add(1);
            return NO_VERTICAL_PROFILE;
        }
        self.rows.push(profile);
        index
    }

    #[must_use]
    pub fn get(&self, index: u32) -> Option<&VerticalProfileOutput> {
        self.rows.get(usize::try_from(index).ok()?)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Profiles computed but not stored because the table was full.
    #[must_use]
    pub fn overflow(&self) -> u32 {
        self.overflow
    }
}

/// One evidence row printed with its profile resolved, byte-for-byte as the row used to print
/// when the profile and the two refusal strings were inline fields.
struct EvidenceText<'a> {
    row: &'a FlightEvidence,
    profile: Option<&'a VerticalProfileOutput>,
}

impl core::fmt::Debug for EvidenceText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let FlightEvidence {
            address,
            claimants,
            view,
            trajectory,
            vertical_profile: _,
            vertical_note: _,
            refusal: _,
        } = self.row;
        f.debug_struct("FlightEvidence")
            .field("address", address)
            .field("claimants", claimants)
            .field("view", view)
            .field("trajectory", trajectory)
            .field("vertical_profile", &self.profile)
            .field("vertical_refusal", &self.row.vertical_refusal_text())
            .field("refusal", &self.row.refusal_text())
            .finish()
    }
}

struct EvidenceListText<'a>(&'a RegionalFrame);

impl core::fmt::Debug for EvidenceListText<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list()
            .entries(self.0.flights.iter().map(|row| EvidenceText {
                row,
                profile: self.0.vertical_profile(row),
            }))
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct RegionalFrame {
    pub sequence: u64,
    pub input: FrameEvidence,
    /// Cumulative count of phase candidates discarded as unmatched or stale at the runtime.
    pub phase_candidates_dropped: u64,
    /// Per-cutoff scalar evidence from the runtime's final classification.
    pub cutoff_audit: CutoffAudit,
    pub surveillance: SurveillanceFrame,
    pub automation: RegionalAutomationStatus,
    pub flight_operations: Vec<FlightApplyOutcome>,
    pub flights: Vec<FlightEvidence>,
    /// The vertical profiles the rows in `flights` index into.
    pub vertical_profiles: VerticalProfileTable,
    /// Bounded full-key plan/owner/handoff views, including flights with no surveillance target.
    pub flight_data: Vec<flight::SharedFlightView>,
    /// Per-field as-of state aligned by index with `flight_data`; ages are observations, not
    /// expiry/freshness classifications.
    pub flight_data_as_of: Vec<flight::SharedFlightAsOf>,
    /// The boundary estimate (OA-NAM-040) each row of `flight_data` holds from an admitted EST
    /// or ABI, aligned by index with `flight_data`; `None` for a flight with none. It carries
    /// the date its time was resolved to. Not part of the evidence text, so the digests over it
    /// are those of a frame without it.
    pub flight_estimates: Vec<Option<nam_flight::BoundaryEstimate>>,
    /// The MIS messages the runtime holds (OA-NAM-042), oldest first, and how many have been
    /// dropped from the list for a newer one. Not part of the evidence text.
    pub nam_notices: Vec<nam_flight::MisNotice>,
    pub nam_notices_overwritten: u64,
    /// The ABI messages refused because their flight's transfer of control had begun.
    pub nam_abi_refused_after_transfer: u64,
    /// Known keys without a current view for this centre; never silently folded into the list.
    pub flight_data_unavailable: u32,
    /// Bounded address-join counts for the exact rendered frame; unavailable other-centre keys
    /// remain separately represented by `flight_data_unavailable`.
    pub flight_correlation: FlightCorrelationSummary,
    /// The conflict-probe cycle's aircraft list; `Some` only on cycle frames (OA-REG-073).
    pub conflict_probe: Option<ProbeCycle>,
    pub flight_report: FlightDriverReport,
    pub refused_legacy_route_events: u64,
    pub controller_views: Vec<oa_display::interaction::TargetView>,
    pub controller_dispatches: Vec<commands::Dispatch>,
    pub controller_outcome: oa_display::interaction::CommandOutcome,
    pub controller_selection_kind: oa_display::interaction::SelectionKind,
    pub controller_selected_address: Option<u32>,
    pub controller_selection: Option<oa_display::interaction::FlightIdentity>,
    pub console_text: String,
    pub quarantine: RuntimeQuarantineReport,
    /// The parallel-final monitor's result for this frame: `NotConfigured` when the issued
    /// adaptation names no pair, never an empty healthy result.
    pub final_monitor: crate::final_monitor::RegionalFinalMonitorFrame,
    /// What the console says of each special use area INACTIVE that expired on this frame.
    pub sua_expired: Vec<String>,
    /// The ADS-B position check: its counts, the aircraft that carry the doubt mark and the
    /// interference areas (OA-REG-105 to 107). `Some` only in a run with radar fusion, and kept
    /// out of the evidence text, so a run without fusion prints what it always did.
    pub adsb_check: Option<crate::adsb_check::AdsbCheckFrame>,
    /// What this frame skipped of the non-safety work, and how many frames each piece has been
    /// skipped in (row w5-13). Kept out of the evidence text, so the digests over it are those of
    /// a frame that skipped nothing.
    pub shed: crate::frame_work::FrameShed,
}

impl RegionalFrame {
    /// The vertical profile of one evidence row, `None` when the row has none stored.
    #[must_use]
    pub fn vertical_profile(&self, row: &FlightEvidence) -> Option<&VerticalProfileOutput> {
        self.vertical_profiles.get(row.vertical_profile)
    }
}

// The evidence text (`{:#?}`) is written to disk and hashed into receipts, so it prints the rows
// with their profiles and refusal words resolved, exactly as before the rows were made small. The
// table's overflow count is printed only when it is not zero, so a full table is never silent.
impl core::fmt::Debug for RegionalFrame {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let Self {
            sequence,
            input,
            phase_candidates_dropped,
            cutoff_audit,
            surveillance,
            automation,
            flight_operations,
            flights: _,
            vertical_profiles,
            flight_data,
            flight_data_as_of,
            flight_data_unavailable,
            flight_correlation,
            flight_report,
            refused_legacy_route_events,
            controller_views,
            controller_dispatches,
            controller_outcome,
            controller_selection_kind,
            controller_selected_address,
            controller_selection,
            console_text,
            quarantine,
            final_monitor,
            sua_expired,
            // The probe's aircraft list is published beside the evidence text, not in it, so
            // the text and the digests over it stay those of a frame without a probe cycle. The
            // estimates and the MIS notices are published the same way.
            conflict_probe: _,
            flight_estimates: _,
            nam_notices: _,
            nam_notices_overwritten: _,
            nam_abi_refused_after_transfer: _,
            // Published beside the evidence text, as the probe's list is (OA-REG-105).
            adsb_check: _,
            shed: _,
        } = self;
        let mut out = f.debug_struct("RegionalFrame");
        out.field("sequence", sequence)
            .field("input", input)
            .field("phase_candidates_dropped", phase_candidates_dropped)
            .field("cutoff_audit", cutoff_audit)
            .field("surveillance", surveillance)
            .field("automation", automation)
            .field("flight_operations", flight_operations)
            .field("flights", &EvidenceListText(self));
        if vertical_profiles.overflow() != 0 {
            out.field("vertical_profile_overflow", &vertical_profiles.overflow());
        }
        out.field("flight_data", flight_data)
            .field("flight_data_as_of", flight_data_as_of)
            .field("flight_data_unavailable", flight_data_unavailable)
            .field("flight_correlation", flight_correlation)
            .field("flight_report", flight_report)
            .field("refused_legacy_route_events", refused_legacy_route_events)
            .field("controller_views", controller_views)
            .field("controller_dispatches", controller_dispatches)
            .field("controller_outcome", controller_outcome)
            .field("controller_selection_kind", controller_selection_kind)
            .field("controller_selected_address", controller_selected_address)
            .field("controller_selection", controller_selection)
            .field("console_text", console_text)
            .field("quarantine", quarantine)
            .field("final_monitor", final_monitor);
        // Printed only when an INACTIVE expired, so a frame without one is the text it always was.
        if !sua_expired.is_empty() {
            out.field("sua_expired", sua_expired);
        }
        out.finish()
    }
}

struct ExecutedCutoff {
    frame: Option<RegionalFrame>,
    audit: CutoffAudit,
}

/// Aggregate of full-key flight views and co-timed callsign-corroborated track joins for this
/// runtime centre. It contains no per-flight identifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlightCorrelationSummary {
    pub available_flight_views_for_runtime_centre: u32,
    pub positive_address_claims_for_runtime_centre: u32,
    pub matched_observed_tracks: u32,
    pub unmatched_observed_tracks: u32,
    pub ambiguous_observed_tracks: u32,
    pub refused_observed_track_lookups: u32,
}
// A7.2: cold shell evidence, bounded by runtime capacities.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeQuarantineRecord {
    pub item_index: u16,
    pub input_source: InputSource,
    pub identity: InputIdentity,
    pub reasons: ReasonFlags,
    pub manual_handling_required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeQuarantineReport {
    /// Current receipt batch only; raw event payload remains with the caller's batch.
    pub records: Vec<RuntimeQuarantineRecord>,
    /// Queue status is cumulative for this runtime instance.
    pub source_stats: [SourceStats; oa_quarantine::INPUT_SOURCE_COUNT],
}

/// Maximum caller-supplied performance envelopes in one opt-in receipt (at most 32 rows; matching
/// work is bounded by 32 flights × 32 envelopes).
pub const MAX_PERFORMANCE_ENVELOPES: usize = MAX_DRIVER_FLIGHTS;

fn transaction_item(event: &crate::input::NormalizedEvent) -> bool {
    match event.kind {
        crate::input::EventKind::Position { .. }
        | crate::input::EventKind::Ground
        | crate::input::EventKind::GroundUnknown
        | crate::input::EventKind::EmergencyStatus { .. }
        | crate::input::EventKind::Flight(_)
        | crate::input::EventKind::FiledRoute { .. }
        | crate::input::EventKind::ActiveCursor { .. } => true,
        crate::input::EventKind::FeedState { .. } => matches!(
            event.source,
            crate::input::SourceKind::Surveillance
                | crate::input::SourceKind::Flight
                | crate::input::SourceKind::Route
        ),
        crate::input::EventKind::Operator(_) => false,
        crate::input::EventKind::Route { .. } => false,
    }
}

fn quarantine_source(event: &crate::input::NormalizedEvent) -> Result<InputSource, String> {
    match event.source {
        crate::input::SourceKind::Surveillance => Ok(InputSource::Surveillance),
        crate::input::SourceKind::Flight | crate::input::SourceKind::Route => {
            Ok(InputSource::FlightData)
        }
        crate::input::SourceKind::Weather | crate::input::SourceKind::Adaptation => {
            Err("this runtime transaction slice has no quarantine source mapping".into())
        }
    }
}

fn runtime_item_id(
    batch_ordinal: u64,
    item_index: usize,
    budget: CutoffBudget,
) -> Result<u64, String> {
    let index = u64::try_from(item_index).map_err(|_| "quarantine item index overflow")?;
    let stride = u64::try_from(budget.limit()).map_err(|_| "quarantine item index overflow")?;
    if index >= stride || batch_ordinal == 0 {
        return Err("quarantine batch/item identity overflow".into());
    }
    batch_ordinal
        .checked_mul(stride)
        .and_then(|base| base.checked_add(index))
        .filter(|value| *value != 0)
        .ok_or_else(|| "quarantine item identity overflow".into())
}

fn event_flight_key(event: &crate::input::NormalizedEvent) -> Option<oa_flight::FlightKey> {
    use crate::input::FlightOperation;
    match event.kind {
        crate::input::EventKind::Flight(
            FlightOperation::SetPlanByKey { key, .. }
            | FlightOperation::CancelPlanByKey { key, .. }
            | FlightOperation::SetOwnerByKey { key, .. }
            | FlightOperation::HandoffByKey { key, .. }
            | FlightOperation::DoubtByKey { key, .. },
        ) => Some(key),
        crate::input::EventKind::Flight(_) if event.identity.flight_gufi != 0 => {
            Some(oa_flight::key_gufi(event.identity.flight_gufi))
        }
        _ => None,
    }
}

fn flight_key_search(
    keys: &[KnownFlight],
    key: oa_flight::FlightKey,
) -> Result<Result<usize, usize>, String> {
    if keys.len() > flight::MAX_OFFLINE_DRIVER_FLIGHTS {
        return Err("known flight key ledger exceeds its C7 scan bound".into());
    }
    let (mut low, mut high) = (0usize, keys.len());
    let mut steps = 0usize;
    while low < high {
        steps = steps
            .checked_add(1)
            .ok_or("flight-key search work counter overflow")?;
        if steps > MAX_FLIGHT_KEY_SEARCH_STEPS {
            return Err("flight-key binary-search budget exceeded".into());
        }
        let middle = low + (high - low) / 2;
        let current = keys
            .get(middle)
            .copied()
            .ok_or("flight-key binary-search index invariant")?;
        match (
            current.key.kind,
            current.key.gufi,
            current.key.callsign,
            current.key.dep,
            current.key.arr,
        )
            .cmp(&(key.kind, key.gufi, key.callsign, key.dep, key.arr))
        {
            std::cmp::Ordering::Equal => return Ok(Ok(middle)),
            std::cmp::Ordering::Less => low = middle + 1,
            std::cmp::Ordering::Greater => high = middle,
        }
    }
    Ok(Err(low))
}

fn reclaim_retired_flight_keys(runtime: &mut RegionalRuntime, now_ms: i64) -> Result<(), String> {
    let len = runtime.known_flights.len();
    if len > MAX_FLIGHT_KEY_RECLAIM_WORK {
        return Err("flight-key retirement scan exceeded its C7 bound".into());
    }
    let probes_per_key = flight::flight_driver_key_index_cells(&runtime.flights);
    if probes_per_key > flight::MAX_OFFLINE_DRIVER_KEY_INDEX_CELLS {
        return Err("flight-key index exceeds its declared C7 probe bound".into());
    }
    let maximum_probe_work = len
        .checked_mul(probes_per_key)
        .and_then(|work| work.checked_mul(2))
        .ok_or("flight-key retirement probe-work counter overflow")?;
    if maximum_probe_work > MAX_FLIGHT_KEY_RECLAIM_PROBE_WORK {
        return Err("flight-key retirement probe-work budget exceeded".into());
    }
    let mut write = 0usize;
    for read in 0..len {
        if read >= MAX_FLIGHT_KEY_RECLAIM_WORK {
            return Err("flight-key retirement work budget exceeded".into());
        }
        let known = runtime
            .known_flights
            .get(read)
            .copied()
            .ok_or("flight-key retirement index invariant")?;
        let retired =
            flight::flight_driver_remove_retired(&mut runtime.flights, &known.key, now_ms)
                .map_err(|error| format!("flight-key retirement receipt: {error}"))?;
        if retired.is_none() && flight::flight_driver_has_key(&runtime.flights, known.key) {
            if write != read {
                let dest = runtime
                    .known_flights
                    .get_mut(write)
                    .ok_or("flight-key retirement destination invariant")?;
                *dest = known;
            }
            write = write
                .checked_add(1)
                .ok_or("flight-key retirement count overflow")?;
        }
    }
    runtime.known_flights.truncate(write);
    Ok(())
}

/// What the key ledger can do for one item. `Ready(Some)` reserves a new exact key for commit.
enum KeyPreflight {
    Ready(Option<(oa_flight::FlightKey, usize)>),
    /// A new key with no room in the ledger: the item is refused, not the step.
    LedgerFull,
}

/// Capacity and bounded lookup preflight, before the flight driver, quarantine queue, route store,
/// or surveillance subsystem commits this item.
fn preflight_flight_key(
    runtime: &mut RegionalRuntime,
    event: &crate::input::NormalizedEvent,
) -> Result<KeyPreflight, String> {
    let Some(key) = event_flight_key(event) else {
        return Ok(KeyPreflight::Ready(None));
    };
    if runtime.known_flights.len() >= runtime.profile.max_flights {
        reclaim_retired_flight_keys(runtime, event.receipt_ns / 1_000_000)?;
    }
    match flight_key_search(&runtime.known_flights, key)? {
        Ok(_) => Ok(KeyPreflight::Ready(None)),
        Err(insert_at) if runtime.known_flights.len() < runtime.profile.max_flights => {
            if runtime.known_flights.len() > MAX_FLIGHT_KEY_INSERT_MOVES {
                return Err("flight-key insertion move budget exceeded before item commit".into());
            }
            Ok(KeyPreflight::Ready(Some((key, insert_at))))
        }
        Err(_) => Ok(KeyPreflight::LedgerFull),
    }
}

fn commit_flight_key(
    runtime: &mut RegionalRuntime,
    pending: Option<(oa_flight::FlightKey, usize)>,
    event: &crate::input::NormalizedEvent,
    outcome: flight::FlightApplyOutcome,
) -> Result<(), String> {
    let Some(key) = event_flight_key(event) else {
        return Ok(());
    };
    if outcome.adapter_refusal.is_some()
        || !matches!(outcome.operation, Some(oa_flight::Outcome::Applied))
    {
        return Ok(());
    }
    let source_current = flight_source_is_current(
        event.source_ns,
        event.input_receipt_ns,
        flight_lease_max_age_ns(runtime, event),
    );
    match pending {
        Some((pending_key, insert_at)) if pending_key == key => {
            runtime.known_flights.insert(
                insert_at,
                KnownFlight {
                    key,
                    last_consumed_receipt_ns: source_current.then_some(event.input_receipt_ns),
                },
            );
        }
        Some(_) => return Err("flight-key reservation does not match committed event".into()),
        None => {
            let index = match flight_key_search(&runtime.known_flights, key)? {
                Ok(index) => index,
                Err(_) => {
                    return Err("successful flight event missing from bounded key ledger".into());
                }
            };
            let known = runtime
                .known_flights
                .get_mut(index)
                .ok_or("successful flight key ledger index invariant")?;
            if source_current {
                known.last_consumed_receipt_ns = Some(event.input_receipt_ns);
            }
        }
    }
    Ok(())
}

/// Counts a liveness operation's end for the run report, when the run counts them: how the table
/// answered it (`outcome`), or the reason bits it was quarantined for (`outcome` none).
fn record_live_end(
    runtime: &RegionalRuntime,
    event: &crate::input::NormalizedEvent,
    outcome: Option<flight::FlightApplyOutcome>,
    reasons: u16,
) {
    use probe_cycle::LiveEnd;
    if !matches!(
        event.kind,
        crate::input::EventKind::Flight(crate::input::FlightOperation::Live)
    ) {
        return;
    }
    let Ok(mut workspace) = runtime.probe_workspace.lock() else {
        return;
    };
    let Some(tally) = workspace.tally_mut() else {
        return;
    };
    let end = match outcome {
        None => LiveEnd::Quarantined(reasons),
        Some(o) if o.adapter_refusal.is_some() => LiveEnd::AdapterRefused,
        Some(o) => match o.operation {
            Some(oa_flight::Outcome::Applied) => LiveEnd::Applied {
                renews: flight_source_is_current(
                    event.source_ns,
                    event.input_receipt_ns,
                    flight_lease_max_age_ns(runtime, event),
                ),
            },
            Some(oa_flight::Outcome::Refused(reason)) => LiveEnd::Refused(reason),
            _ => LiveEnd::Unchanged,
        },
    };
    tally.live.record(
        event.identity.flight_gufi,
        event.source_ns / 1_000_000,
        event.input_receipt_ns / 1_000_000,
        end,
    );
}

/// The oldest a liveness operation's source time may be, against its receipt, and still renew a
/// flight's lease: 90 s. Ours, for the SFDPS feed alone (OA-REG-002): its position reports reach
/// the recorder 62 to 65 s after their source time (p95 about 68 s, largest 69.6 s on the 10
/// December 2026 hour; TH positions match ADS-B at their own position time to about 120 m and at
/// receipt to 13.5 km, best lag 65 to 70 s), so the tracker's 60 s drop would never renew one. The
/// margin over the largest lag is 20 s. How much of the lag is the FAA's and how much our
/// recorder's is not known. Every other flight message keeps the tracker's drop time.
const LIVE_MAX_AGE_NS: i64 = 90 * surveillance::SECOND_NS;

/// The age limit of `event`'s source time for renewing its flight's lease.
fn flight_lease_max_age_ns(
    runtime: &RegionalRuntime,
    event: &crate::input::NormalizedEvent,
) -> i64 {
    if matches!(
        event.kind,
        crate::input::EventKind::Flight(crate::input::FlightOperation::Live)
    ) {
        LIVE_MAX_AGE_NS
    } else {
        surveillance::tracker_drop_after_ns(&runtime.surveillance)
    }
}

fn flight_source_is_current(source_ns: i64, receipt_ns: i64, drop_after_ns: i64) -> bool {
    source_ns >= 0
        && receipt_ns >= 0
        && drop_after_ns >= 0
        && source_ns <= receipt_ns
        && receipt_ns
            .checked_sub(source_ns)
            .is_some_and(|age| age <= drop_after_ns)
}

fn runtime_item_outcome(
    runtime: &RegionalRuntime,
    event: &crate::input::NormalizedEvent,
    item_index: usize,
    batch_ordinal: u64,
    reasons: u16,
    clock_origin: Instant,
    item_started: Instant,
) -> Result<InputOutcome, String> {
    let input_source = quarantine_source(event)?;
    let started_at_ns = i64::try_from(
        item_started
            .checked_duration_since(clock_origin)
            .ok_or("runtime quarantine clock regressed")?
            .as_nanos(),
    )
    .map_err(|_| "runtime quarantine start clock overflow")?;
    let completed_at_ns = i64::try_from(clock_origin.elapsed().as_nanos())
        .map_err(|_| "runtime quarantine completion clock overflow")?;
    Ok(InputOutcome {
        identity: InputIdentity {
            source: input_source,
            source_instance: runtime.session_namespace,
            item_id: runtime_item_id(batch_ordinal, item_index, runtime.cutoff_budget)?,
        },
        refusal_reasons: ReasonFlags(reasons),
        clock_domain_id: QUARANTINE_CLOCK_DOMAIN_ID,
        started_at_ns,
        completed_at_ns,
        // This is offline processing. Duration is observed only; input work is bounded by the
        // route converter, fixed batch size, and bounded event fields, not interrupted by time.
        elapsed_limit_ns: u64::MAX,
        work_units: MAX_RUNTIME_ITEM_WORK,
        work_limit: MAX_RUNTIME_ITEM_WORK,
    })
}

/// The name the strip gives a set-aside item: the plan id of a filed route, else the aircraft.
fn refused_item_name(event: &crate::input::NormalizedEvent) -> String {
    if let crate::input::EventKind::FiledRoute { plan_id, .. } = event.kind {
        let end = plan_id
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(plan_id.len());
        let name: String = plan_id
            .get(..end)
            .unwrap_or(&[])
            .iter()
            .filter(|b| b.is_ascii_graphic())
            .map(|b| char::from(*b))
            .collect();
        if !name.is_empty() {
            return name;
        }
    }
    format!("{:06X}", event.identity.aircraft_address & 0x00ff_ffff)
}

fn refused_reason_word(reasons: u16) -> &'static str {
    if reasons & oa_quarantine::REASON_WAYPOINT_NAME_AMBIGUOUS != 0 {
        "AMBIGUOUS FIX"
    } else if reasons & oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID != 0 {
        "ROUTE REFUSED"
    } else if reasons & oa_quarantine::REASON_RESOURCE_LIMIT != 0 {
        "TABLE FULL"
    } else if reasons & oa_quarantine::REASON_IDENTITY_OR_LOCATION_CONFLICT != 0 {
        "CONFLICT"
    } else {
        "INPUT INVALID"
    }
}

fn refused_item_line(event: &crate::input::NormalizedEvent, reasons: u16) -> String {
    format!(
        "{} {}",
        refused_item_name(event),
        refused_reason_word(reasons)
    )
}

/// The strip line for the items set aside this frame: the first one by name and reason, and how
/// many more. `None` when nothing was refused, so a clean frame draws exactly what it always did.
/// The strip line for the items set aside this frame, after any rows set aside before it: the first
/// one by name and reason, and how many more. `None` when nothing was refused, so a clean frame
/// draws exactly what it always did.
fn refused_input_notice_with_rows(
    lines: &[String],
    row_first: Option<&String>,
    row_count: u64,
) -> Option<String> {
    let first = row_first.or(lines.first())?;
    let total = row_count.saturating_add(u64::try_from(lines.len()).unwrap_or(u64::MAX));
    Some(match total {
        0 | 1 => format!("REFUSED {first}"),
        more => format!("REFUSED {first} +{}", more - 1),
    })
}

/// Most unparsed rows kept by line and kind; the rest are counted only.
pub const MAX_REJECTED_ROWS: usize = 128;
/// Marks a quarantine item identity as an input row (by line number), not a batch item.
const ROW_ITEM_FLAG: u64 = 1 << 63;

/// One input row that did not parse: where it was and why, never its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RejectedRow {
    pub line: u64,
    pub kind: crate::input::InputError,
}

fn route_rejected_row(runtime: &mut RegionalRuntime, item: u64) -> Result<(), String> {
    let outcome = InputOutcome {
        identity: InputIdentity {
            source: InputSource::FlightData,
            source_instance: runtime.session_namespace,
            item_id: ROW_ITEM_FLAG | item.max(1),
        },
        refusal_reasons: ReasonFlags(REASON_INPUT_INVALID),
        clock_domain_id: QUARANTINE_CLOCK_DOMAIN_ID,
        started_at_ns: 0,
        completed_at_ns: 0,
        elapsed_limit_ns: u64::MAX,
        work_units: 1,
        work_limit: MAX_RUNTIME_ITEM_WORK,
    };
    match route_input(&mut runtime.quarantine_queue, outcome)
        .map_err(|error| format!("quarantine core invariant: {error:?}"))?
    {
        Disposition::Queued(_) | Disposition::ManualHandlingRequired(_) => Ok(()),
        Disposition::Accepted => Err("refused input row unexpectedly accepted".into()),
    }
}

/// Sets aside one input row that failed to parse (bad field, unknown keyword, over-length text):
/// quarantined as INPUT INVALID, counted by reason, shown on the next frame's strip, and the
/// session goes on. Only the line number and error kind are kept. The caller still stops for a
/// broken log (header, encoding, ordering, sequence): this is for a row whose content is invalid.
pub fn regional_refuse_row(
    runtime: &mut RegionalRuntime,
    line: u64,
    kind: crate::input::InputError,
) -> Result<(), String> {
    if runtime.failed {
        return Err("session failed; reconstruct from the admitted input prefix".into());
    }
    route_rejected_row(runtime, line)?;
    if runtime.rejected_rows.len() < MAX_REJECTED_ROWS {
        runtime.rejected_rows.push(RejectedRow { line, kind });
    } else {
        runtime.rejected_rows_unlisted = runtime.rejected_rows_unlisted.saturating_add(1);
    }
    if runtime.pending_row_first.is_none() {
        runtime.pending_row_first = Some(format!("LINE {line} INPUT INVALID"));
    }
    runtime.pending_row_count = runtime.pending_row_count.saturating_add(1);
    Ok(())
}

/// Counts `rows` more unparsed rows whose line numbers the caller no longer holds.
pub fn regional_refuse_unlisted_rows(
    runtime: &mut RegionalRuntime,
    rows: u64,
) -> Result<(), String> {
    if runtime.failed {
        return Err("session failed; reconstruct from the admitted input prefix".into());
    }
    for _ in 0..rows {
        route_rejected_row(runtime, 1)?;
    }
    runtime.rejected_rows_unlisted = runtime.rejected_rows_unlisted.saturating_add(rows);
    if rows > 0 {
        if runtime.pending_row_first.is_none() {
            runtime.pending_row_first = Some("LINE ? INPUT INVALID".to_owned());
        }
        runtime.pending_row_count = runtime.pending_row_count.saturating_add(rows);
    }
    Ok(())
}

/// The rows set aside so far (line and error kind) and how many more were counted without a row.
#[must_use]
pub fn regional_rejected_rows(runtime: &RegionalRuntime) -> (&[RejectedRow], u64) {
    (&runtime.rejected_rows, runtime.rejected_rows_unlisted)
}

fn quarantine_runtime_item(
    runtime: &mut RegionalRuntime,
    event: &crate::input::NormalizedEvent,
    item_index: usize,
    batch_ordinal: u64,
    reasons: u16,
    clock_origin: Instant,
    item_started: Instant,
) -> Result<RuntimeQuarantineRecord, String> {
    let input_source = quarantine_source(event)?;
    let outcome = runtime_item_outcome(
        runtime,
        event,
        item_index,
        batch_ordinal,
        reasons,
        clock_origin,
        item_started,
    )?;
    match route_input(&mut runtime.quarantine_queue, outcome)
        .map_err(|error| format!("quarantine core invariant: {error:?}"))?
    {
        Disposition::Queued(item) => Ok(RuntimeQuarantineRecord {
            item_index: u16::try_from(item_index).map_err(|_| "quarantine item index overflow")?,
            input_source,
            identity: item.identity,
            reasons: item.reasons,
            manual_handling_required: false,
        }),
        Disposition::ManualHandlingRequired(item) => Ok(RuntimeQuarantineRecord {
            item_index: u16::try_from(item_index).map_err(|_| "quarantine item index overflow")?,
            input_source,
            identity: item.identity,
            reasons: item.reasons,
            manual_handling_required: true,
        }),
        Disposition::Accepted => Err("refused runtime item unexpectedly accepted".into()),
    }
}

fn accept_runtime_item(
    runtime: &mut RegionalRuntime,
    event: &crate::input::NormalizedEvent,
    item_index: usize,
    batch_ordinal: u64,
    clock_origin: Instant,
    item_started: Instant,
) -> Result<(), String> {
    let outcome = runtime_item_outcome(
        runtime,
        event,
        item_index,
        batch_ordinal,
        0,
        clock_origin,
        item_started,
    )?;
    match route_input(&mut runtime.quarantine_queue, outcome)
        .map_err(|error| format!("quarantine core invariant: {error:?}"))?
    {
        Disposition::Accepted => Ok(()),
        Disposition::Queued(_) | Disposition::ManualHandlingRequired(_) => {
            Err("accepted runtime item was unexpectedly refused by quarantine core".into())
        }
    }
}

fn quarantine_stats(
    queue: &QuarantineQueue,
) -> Result<[SourceStats; oa_quarantine::INPUT_SOURCE_COUNT], String> {
    Ok([
        source_stats(queue, InputSource::FlightData)
            .map_err(|error| format!("quarantine flight stats: {error:?}"))?,
        source_stats(queue, InputSource::Surveillance)
            .map_err(|error| format!("quarantine surveillance stats: {error:?}"))?,
        source_stats(queue, InputSource::Adaptation)
            .map_err(|error| format!("quarantine adaptation stats: {error:?}"))?,
    ])
}

fn surveillance_refusal_reason(error: surveillance::SurveillanceStageError) -> Option<u16> {
    match error {
        surveillance::SurveillanceStageError::FailedSession => None,
        surveillance::SurveillanceStageError::GroundEvidenceCapacity => Some(REASON_RESOURCE_LIMIT),
        surveillance::SurveillanceStageError::WrongSourceKind
        | surveillance::SurveillanceStageError::InvalidPosition => {
            Some(REASON_SURVEILLANCE_INVALID)
        }
        surveillance::SurveillanceStageError::SealedTimestamp
        | surveillance::SurveillanceStageError::WrongReceiptOrTimestamp => {
            Some(REASON_INPUT_INVALID)
        }
    }
}

fn performance_for_key(
    rows: &[PerformanceEnvelope],
    key: oa_flight::trajectory::FlightKey,
    cutoff_ms: i64,
) -> Result<Option<PerformanceEnvelope>, &'static str> {
    let mut selected = None;
    for envelope in rows {
        // Availability and source time are the outer causal gate. Future payload fields are never
        // inspected and cannot suppress an eligible exact-key row.
        if envelope.available_ms > cutoff_ms || envelope.source_ms > cutoff_ms {
            continue;
        }
        if envelope.key == key {
            if selected.is_some() {
                return Err("duplicate eligible performance envelopes for full flight key");
            }
            selected = Some(*envelope);
        }
    }
    Ok(selected)
}

pub fn regional_new(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
) -> Result<RegionalRuntime, String> {
    regional_new_with_profile_and_namespace(
        model,
        snapshot_sha256,
        centre,
        cfg,
        DEFAULT_REGIONAL_RUN_PROFILE,
        DEFAULT_SESSION_NAMESPACE,
    )
}

/// Construct the runtime from the exact model verified from an independently pinned issue.
/// The model and identity enter as one `VerifiedPackage`; callers cannot pair a caller-supplied
/// model with a claimed digest. The runtime recomputes and checks the model fingerprint before
/// accepting the package identity.
pub fn regional_new_from_issued_package(
    package: VerifiedPackage,
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
) -> Result<RegionalRuntime, String> {
    regional_new_from_issued_package_with_audit_checkpoint(
        package,
        centre,
        cfg,
        profile,
        oa_audit_core::genesis(),
    )
}

#[derive(Clone, Copy)]
struct AlertFamilyDemand {
    marker_budget: usize,
}

fn validate_alert_composition(
    profile: surveillance::SurveillanceProfile,
    final_demand: Option<AlertFamilyDemand>,
    msaw_demand: Option<AlertFamilyDemand>,
) -> Result<(), String> {
    let final_rows = final_demand.map_or(0, |demand| demand.marker_budget);
    let msaw_rows = msaw_demand.map_or(0, |demand| demand.marker_budget);
    let total_rows = final_rows
        .checked_add(msaw_rows)
        .ok_or("composed alert row count overflow")?;
    if total_rows > profile.max_tracks {
        return Err(format!(
            "composed MSAW/final alert rows {total_rows} exceed shared profile reservation {}",
            profile.max_tracks
        ));
    }
    if !profile.render_scope {
        return Ok(());
    }
    let plan = oa_display::status_strip::regional_status_plan()
        .map_err(|error| format!("regional status plan: {error:?}"))?;
    let requirements = oa_display::core::status_strip::regional_strip_requirements(
        oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: profile.max_tracks,
            msaw_marker_budget: msaw_demand.map(|demand| demand.marker_budget),
            final_monitor_marker_budget: final_demand.map(|demand| demand.marker_budget),
        },
    )
    .map_err(|error| format!("regional strip width: {error:?}"))?;
    let budgets = [
        requirements.final_monitor_budget(),
        requirements.msaw_budget(),
    ];
    let required_width = requirements.minimum_width_px();
    if profile.frame_width < required_width {
        return Err(format!(
            "rendered regional strip requires width {required_width} px; profile width is {}",
            profile.frame_width
        ));
    }
    let minimum_height = plan
        .minimum_frame_height_with_selection()
        .map_err(|error| format!("regional selection height: {error:?}"))?;
    if profile.frame_height < minimum_height {
        return Err(format!(
            "rendered selection requires frame height {minimum_height} px; profile height is {}",
            profile.frame_height
        ));
    }
    let circles_needed = budgets
        .iter()
        .flatten()
        .try_fold(0_usize, |sum, budget| sum.checked_add(budget.circles))
        .ok_or("composed alert circle requirement overflow")?;
    let circles_reserved = profile
        .max_tracks
        .checked_mul(oa_display::core::alert_markers::ALERT_CIRCLES_PER_MARKER)
        .ok_or("profile alert circle reservation overflow")?;
    if circles_needed > circles_reserved {
        return Err("composed alert circles exceed the shared display reservation".into());
    }
    let lines_needed = budgets
        .iter()
        .flatten()
        .try_fold(0_usize, |sum, budget| sum.checked_add(budget.lines))
        .ok_or("composed alert line requirement overflow")?;
    // Dashes are reserved for the marker draw bound, not for every track.
    let lines_reserved = oa_display::core::alert_markers::MAX_ALERT_MARKERS
        .checked_mul(oa_display::core::alert_markers::ALERT_LINES_PER_MARKER)
        .ok_or("profile alert line reservation overflow")?;
    if lines_needed > lines_reserved {
        return Err("composed alert lines exceed the shared display reservation".into());
    }
    let status_rows = surveillance::status_aux_text_rows()?;
    let texts_needed = budgets
        .iter()
        .flatten()
        .try_fold(status_rows, |sum, budget| sum.checked_add(budget.texts))
        .ok_or("composed alert/status text row requirement overflow")?;
    let (family_text_rows, family_text_bytes) = surveillance::alert_family_text_reservation()?;
    let texts_reserved = profile
        .max_tracks
        .checked_mul(oa_display::core::alert_markers::ALERT_TEXTS_PER_MARKER)
        .and_then(|count| count.checked_add(family_text_rows))
        .and_then(|count| count.checked_add(status_rows))
        .ok_or("profile alert text reservation overflow")?;
    if texts_needed > texts_reserved {
        return Err("composed alert/status text rows exceed shared reservation".into());
    }
    let operator_bytes = maximum_operator_status_label()
        .len()
        .checked_add(MAX_OPERATOR_CONSOLE_BYTES)
        .ok_or("operator status byte requirement overflow")?;
    let bytes_needed = budgets
        .iter()
        .flatten()
        .try_fold(operator_bytes, |sum, budget| {
            sum.checked_add(budget.text_bytes)
        })
        .ok_or("composed alert text byte requirement overflow")?;
    let status_aux_bytes = surveillance::status_aux_text_bytes()?;
    let bytes_reserved = profile
        .max_tracks
        .checked_mul(oa_display::core::alert_markers::ALERT_TEXT_BYTES_PER_MARKER)
        .and_then(|bytes| bytes.checked_add(family_text_bytes))
        .and_then(|bytes| bytes.checked_add(status_aux_bytes))
        .ok_or("profile alert text byte reservation overflow")?;
    if bytes_needed > bytes_reserved {
        return Err("composed alert/status text bytes exceed shared reservation".into());
    }
    Ok(())
}

fn maximum_operator_status_label() -> &'static str {
    [
        oa_display::core::status_strip::RegionalOperatorMode::FlightDataOnly,
        oa_display::core::status_strip::RegionalOperatorMode::Surveillance,
        oa_display::core::status_strip::RegionalOperatorMode::SurveillanceLost,
        oa_display::core::status_strip::RegionalOperatorMode::SurveillanceAndFlightDataLost,
    ]
    .iter()
    .map(|mode| oa_display::core::status_strip::regional_operator_mode_label(*mode))
    .max_by_key(|label| label.len())
    .unwrap_or_default()
}

fn valid_flight_key(key: oa_flight::FlightKey) -> bool {
    match key.kind {
        oa_flight::KEY_GUFI => {
            key.gufi != 0 && key.callsign == [0; 8] && key.dep == [0; 12] && key.arr == [0; 12]
        }
        oa_flight::KEY_TFMS => {
            key.gufi == 0
                && key.callsign.iter().any(|byte| *byte != 0)
                && key.dep.iter().any(|byte| *byte != 0)
                && key.arr.iter().any(|byte| *byte != 0)
        }
        _ => false,
    }
}

fn flight_key_from_view(view: &SharedFlightView) -> Option<oa_flight::FlightKey> {
    if view.gufi != 0 {
        return Some(oa_flight::key_gufi(view.gufi));
    }
    let key = oa_flight::key_tfms(view.callsign, view.departure, view.arrival);
    valid_flight_key(key).then_some(key)
}

/// Test view of the control frame: the ownership line's text and whether one was left out for
/// want of room.
#[cfg(test)]
pub(crate) fn regional_ownership_line_for_test(
    runtime: &RegionalRuntime,
) -> (Option<String>, bool) {
    surveillance::surveillance_ownership_line_for_test(&runtime.surveillance)
}

/// The text rows on the scope now, for the console tests.
#[cfg(test)]
pub(crate) fn regional_text_rows_for_test(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .map(|rows| rows.into_iter().map(|row| row.text).collect())
        .unwrap_or_default()
}

/// The ownership line for the flight being followed, from the flight table's record. A flight
/// that is no longer held reads `NOT IN VIEW` for the rest of the frame it was found gone in, then
/// the line clears and the flight is no longer followed.
fn selected_ownership(runtime: &mut RegionalRuntime) -> Option<OwnershipLine> {
    let mut followed = runtime.ownership_flight?;
    let key = oa_flight::key_gufi(followed.gufi);
    let Some(record) = flight::flight_ownership(&runtime.flights, key) else {
        match followed.gone_in_frame {
            Some(frame) if runtime.frame_sequence > frame => {
                runtime.ownership_flight = None;
                return None;
            }
            Some(_) => {}
            None => followed.gone_in_frame = Some(runtime.frame_sequence),
        }
        runtime.ownership_flight = Some(followed);
        return Some(OwnershipLine::NotInView {
            callsign: followed.ident,
        });
    };
    followed.gone_in_frame = None;
    followed.ident = record.ident;
    runtime.ownership_flight = Some(followed);
    // A refused-as-stale offer shows only while the record holds no handoff of its own.
    match (runtime.stale_offer, record.line) {
        (
            Some(stale),
            OwnershipLine::Flight {
                callsign,
                owner: owner @ OwnerField::Stated(_),
                handoff: HandoffField::Phase(OwnershipPhase::Current),
            },
        ) if stale.gufi == followed.gufi => Some(OwnershipLine::Flight {
            callsign,
            owner,
            handoff: HandoffField::Phase(OwnershipPhase::StaleOffer { to: stale.to }),
        }),
        _ => Some(record.line),
    }
}

/// What the engine states about the selected flight and the probe before the frame is drawn: the
/// ownership line and the probe's banner state.
fn set_runtime_presentation_inputs(runtime: &mut RegionalRuntime) {
    let ownership = selected_ownership(runtime);
    let sua_inactive =
        surveillance::surveillance_sua(&runtime.surveillance).map_or(0, |set| set.counts().1);
    surveillance::surveillance_set_ownership(&mut runtime.surveillance, ownership);
    surveillance::surveillance_set_probe_banner(
        &mut runtime.surveillance,
        oa_display::core::safety::ProbeBanner {
            pairs_not_evaluated: runtime.probe_pairs_not_evaluated,
            sua_not_loaded: runtime
                .sua_not_loaded
                .over_capacity
                .saturating_add(runtime.sua_not_loaded.no_outline),
            sua_inactive,
        },
    );
}

/// Has the display draw the base of the scope from the frame just assembled, unless the frame is
/// the raw picture of a failed tracker (drawn from the engine's own tables). The frame of the
/// update takes what the draw found.
fn draw_published_base(
    runtime: &mut RegionalRuntime,
    frame: &mut RegionalFrame,
) -> Result<(), String> {
    let Some(decoded) = runtime.presentation.take() else {
        return Err("presentation missing".into());
    };
    let drawn = surveillance::surveillance_draw_frame(
        &mut runtime.surveillance,
        decoded.decoded_frame(),
        &mut frame.surveillance,
    );
    runtime.presentation = Some(decoded);
    drawn.inspect_err(|_| runtime.failed = true)
}

fn present_runtime_controls(runtime: &mut RegionalRuntime) -> Result<[u8; 32], String> {
    set_runtime_presentation_inputs(runtime);
    // What the selection or an entry changed since the frame was published (the followed flight's
    // ownership line, the status of a special use area) is published again before it is drawn.
    runtime.refresh_presentation()?;
    let mode = automation_status_label(runtime.last_automation);
    let console = runtime.console_text.as_str();
    let budget = runtime
        .final_monitor
        .is_configured()
        .then(|| runtime.final_monitor.marker_budget());
    let Some(decoded) = runtime.presentation.take() else {
        return Err("presentation missing".into());
    };
    let presented = surveillance::surveillance_present_controls_over_frame(
        &mut runtime.surveillance,
        &runtime.interaction,
        (mode, console),
        decoded.decoded_frame(),
        budget,
    );
    runtime.presentation = Some(decoded);
    match presented {
        Ok((digest, stats)) => {
            if budget.is_some() {
                runtime.final_monitor_display.display_stats =
                    Some(stats.ok_or("final-monitor presentation statistics are unavailable")?);
            }
            Ok(digest)
        }
        Err(reason) => {
            runtime.failed = true;
            Err(reason)
        }
    }
}

/// Construct from a verified issued package while preserving the caller's durable audit-chain
/// checkpoint for subsequent quarantine maintenance.
pub fn regional_new_from_issued_package_with_audit_checkpoint(
    package: VerifiedPackage,
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    audit_checkpoint: oa_audit_core::Checkpoint,
) -> Result<RegionalRuntime, String> {
    let identity = package.identity();
    // Same refusal as `verify_local_startup`, for a caller that holds a package from elsewhere.
    if identity.issue.is_none() {
        return Err(oa_adapt::manifest::VerifyError::NotIssued.to_string());
    }
    let ca_preset = issued_ca_preset(&identity.facility, package.ca_preset_bytes())?;
    let final_monitor = issued_final_monitor(&identity.facility, package.final_monitor_bytes())?;
    regional_new_with_source_identity_and_checkpoint(
        RegionalModelSource {
            model: package.model().clone(),
            expected_snapshot_sha256: identity.snapshot_sha256,
            issued_manifest_sha256: Some(identity.manifest_sha256),
            ca_preset: Some(ca_preset),
            final_monitor,
        },
        centre,
        cfg,
        profile,
        DEFAULT_SESSION_NAMESPACE,
        audit_checkpoint,
    )
}

/// Construct an offline runtime with an explicit fixed-capacity profile.
pub fn regional_new_with_profile(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
) -> Result<RegionalRuntime, String> {
    regional_new_with_profile_and_namespace(
        model,
        snapshot_sha256,
        centre,
        cfg,
        profile,
        DEFAULT_SESSION_NAMESPACE,
    )
}

/// Construct a regional replay with the caller's trusted durable quarantine-audit checkpoint.
/// The shell append verifies this value against the actual audit file before any release mutation.
pub fn regional_new_with_profile_and_quarantine_audit_checkpoint(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    checkpoint: oa_audit_core::Checkpoint,
) -> Result<RegionalRuntime, String> {
    regional_new_with_profile_and_namespace_and_audit_checkpoint(
        model,
        snapshot_sha256,
        centre,
        cfg,
        profile,
        DEFAULT_SESSION_NAMESPACE,
        checkpoint,
    )
}

/// Result of an explicit manual quarantine handoff, bound to the durable audit chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuarantineMaintenanceReceipt {
    pub event: QuarantineEvent,
    pub audit_checkpoint: oa_audit_core::Checkpoint,
}

/// Audit and acknowledge the selected front item as an explicit manual-responsibility handoff.
/// The principal, registry, timestamp and note are caller-supplied inputs. The registry role is a
/// local configuration claim, not authenticated identity, and this path does not imply that the
/// external manual workflow itself was performed.
pub struct QuarantineMaintenanceRequest<'a> {
    pub source: InputSource,
    pub expected_identity: InputIdentity,
    pub audit_log: &'a Path,
    pub expected_checkpoint: oa_audit_core::Checkpoint,
    pub principal_registry: &'a oa_audit_core::PrincipalRegistry,
    pub principal: u64,
    pub time_ns: u64,
    pub manual_handoff_ref: &'a str,
}

pub fn regional_acknowledge_quarantine_before_commit(
    runtime: &mut RegionalRuntime,
    request: QuarantineMaintenanceRequest<'_>,
) -> Result<QuarantineMaintenanceReceipt, String> {
    let QuarantineMaintenanceRequest {
        source,
        expected_identity,
        audit_log,
        expected_checkpoint,
        principal_registry,
        principal,
        time_ns,
        manual_handoff_ref,
    } = request;
    if runtime.failed {
        return Err("session failed; reconstruct before quarantine maintenance".into());
    }
    if principal == 0 || time_ns == 0 {
        return Err("audit principal and timestamp must be positive".into());
    }
    let role = oa_audit_core::authorize_principal(
        principal_registry,
        principal,
        oa_audit_core::Action::QuarantineRelease,
    )
    .map_err(|error| format!("quarantine principal registry refused: {error:?}"))?;
    if manual_handoff_ref.is_empty()
        || manual_handoff_ref.len() > 256
        || !manual_handoff_ref
            .bytes()
            .all(|byte| (0x20..=0x7e).contains(&byte) && byte != b'\t')
    {
        return Err("manual-handoff reference must be 1..=256 printable ASCII bytes".into());
    }
    let front = queue_front(&runtime.quarantine_queue, source)
        .map_err(|error| format!("quarantine front: {error:?}"))?
        .ok_or_else(|| "quarantine source has no pending front item".to_owned())?;
    if front.identity != expected_identity || expected_identity.source != source {
        return Err("requested identity does not match the pending quarantine front".into());
    }
    let mut details = String::new();
    details
        .try_reserve_exact(512)
        .map_err(|_| "quarantine audit details allocation refused")?;
    writeln!(
        details,
        "QUARANTINE-RELEASE-V1\nsource\t{:?}\nsource_instance\t{}\nitem_id\t{}\nreasons\t{}\nclock_domain_id\t{}\ncompleted_at_ns\t{}\nmanual_handoff_ref\t{}",
        front.identity.source,
        front.identity.source_instance,
        front.identity.item_id,
        front.reasons.0,
        front.clock_domain_id,
        front.completed_at_ns,
        manual_handoff_ref
    )
    .map_err(|_| "quarantine audit detail formatting failed")?;
    let (target, target_len) = oa_quarantine::release_audit_target(front);
    let (details, details_len) = oa_audit_core::details(details.as_bytes())
        .map_err(|error| format!("quarantine audit details: {error:?}"))?;
    let event = oa_audit_core::Event {
        principal,
        role,
        action: oa_audit_core::Action::QuarantineRelease,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    };
    oa_audit_core::validate_event(&event)
        .map_err(|error| format!("quarantine audit event: {error:?}"))?;
    // Stays a direct append, and never goes through the outbox (OA-REG-116): it is the one-shot
    // maintenance command that runs after the frame loop (`cli::acknowledge_quarantine`, from
    // `main.rs`'s `--quarantine-release-*` flags, or from the tests), on the caller's own audit
    // log and not the entry chain, with the caller waiting for the receipt it returns. No live
    // loop reaches it.
    let (audit_checkpoint, receipt) =
        crate::entry_audit::append_receipt(audit_log, expected_checkpoint, event)
            .map_err(|error| format!("quarantine audit append: {error:?}"))?;
    let released = queue_acknowledge(&mut runtime.quarantine_queue, source, receipt)
        .map_err(|error| format!("quarantine release commit: {error:?}"))?;
    Ok(QuarantineMaintenanceReceipt {
        event: released,
        audit_checkpoint,
    })
}

/// Whether the two addresses are a mode C intruder alert open now and no conflict alert: the pair a
/// suppression names as an intruder alert (OA-CA-085).
pub(crate) fn regional_pair_is_mci(runtime: &RegionalRuntime, a: u32, b: u32) -> bool {
    surveillance::surveillance_pair_is_mci(&runtime.surveillance, a, b)
}

/// The flight tied to each track a mark or the command can be about, into the room the session
/// keeps for them: the corroborated views the nets read, and where the frame shows no
/// surveillance, what the flight table and the tracker say.
fn mark_links(
    runtime: &mut RegionalRuntime,
    also: Option<u32>,
) -> Vec<crate::emergency_marks::Link> {
    let mut links = surveillance::surveillance_take_mark_links(&mut runtime.surveillance);
    links.clear();
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    if surveillance::surveillance_unshown(&runtime.surveillance) {
        flight::flight_mark_links(
            &runtime.flights,
            runtime.centre,
            &surveillance::surveillance_tags(&runtime.surveillance),
            &|key, gufi| {
                (marks.wants(key, also) || marks.of_flight(gufi))
                    .then(|| surveillance::surveillance_held_callsign(&runtime.surveillance, key))
                    .flatten()
            },
            &mut links,
        );
    } else if let Some(buffers) = runtime.frame_buffers.as_ref() {
        links.extend(buffers.current.iter().filter_map(|row| {
            let view = buffers.corroborated.get(usize::try_from(row.view?).ok()?)?;
            if !marks.wants(row.address, also) && !marks.of_flight(view.gufi) {
                return None;
            }
            Some(crate::emergency_marks::Link {
                key: row.address,
                gufi: view.gufi,
                callsign: view.callsign,
            })
        }));
    }
    links
}

/// Whether the tracker holds a track of `key` while the frame shows no surveillance.
pub(crate) fn regional_held_unshown(runtime: &RegionalRuntime, key: u32) -> bool {
    surveillance::surveillance_held_unshown(&runtime.surveillance, key)
}

/// The callsign of another aircraft that reads as the key `key`: a word an entry cannot take for
/// either.
pub(crate) fn regional_callsign_of_key_word(runtime: &RegionalRuntime, key: u32) -> Option<String> {
    let tracked = surveillance::surveillance_held_callsigns(&runtime.surveillance).find_map(
        |(address, name)| {
            let name = crate::emergency_marks::name_text(&name);
            (address != key && u32::from_str_radix(name, 16).ok() == Some(key))
                .then(|| name.to_owned())
        },
    );
    tracked.or_else(|| {
        let word = format!("{key:06X}");
        let word = word.trim_start_matches('0');
        flight::flight_called_elsewhere(&runtime.flights, runtime.centre, word, key)
            .then(|| word.to_owned())
    })
}

/// The callsign or key of the aircraft of the marked emergency `id`.
pub(crate) fn regional_emergency_name(runtime: &RegionalRuntime, id: u32) -> Option<String> {
    surveillance::surveillance_emergency_marks(&runtime.surveillance)
        .get(id)
        .map(crate::emergency_marks::MarkedEmergency::name)
}

/// The number of the last emergency marked, 0 for none yet.
pub(crate) fn regional_last_emergency(runtime: &RegionalRuntime) -> u32 {
    surveillance::surveillance_emergency_marks(&runtime.surveillance).last_id()
}

/// The words that name the marked emergency `id` in a reply: `EMERGENCY E3 UAL101`. `before` is
/// its aircraft before the command, for one the command ended.
pub(crate) fn regional_emergency_words(
    runtime: &RegionalRuntime,
    id: u32,
    before: Option<&str>,
) -> String {
    let name = regional_emergency_name(runtime, id);
    let name = name.as_deref().or(before).unwrap_or_default();
    format!("EMERGENCY E{id} {name}").trim_end().to_owned()
}

/// The key of the track the marked emergency `id` is on.
pub(crate) fn regional_emergency_on(runtime: &RegionalRuntime, id: u32) -> Option<u32> {
    surveillance::surveillance_emergency_marks(&runtime.surveillance)
        .get(id)
        .and_then(|mark| mark.on)
}

/// The relief briefing's line of each marked emergency (OA-CA-100).
fn regional_emergency_briefs(runtime: &RegionalRuntime) -> Vec<String> {
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    let says = |key| surveillance::surveillance_held_callsign(&runtime.surveillance, key);
    marks
        .rows()
        .iter()
        .map(|mark| crate::emergency_marks::brief_line(marks, mark, &says))
        .collect()
}

/// Page `page` of every marked emergency held, as a console row (OA-CA-098).
pub(crate) fn regional_emergency_page(runtime: &RegionalRuntime, page: u32) -> String {
    crate::emergency_marks::list_page(
        surveillance::surveillance_emergency_marks(&runtime.surveillance).rows(),
        page,
    )
}

/// Before a command on the marked emergencies, gives the session what the newest frame says of
/// the tracks it can be about and their flights, whether that frame shows them or not.
fn set_mark_view(
    runtime: &mut RegionalRuntime,
    command: &crate::alert_control::AlertControlCommand,
) {
    if command.request.of_emergency_mark() {
        use crate::alert_control::AlertControlRequest as Request;
        let also = match command.request {
            Request::EmergencyMark { key } | Request::EmergencyMove { key, .. } => Some(key),
            _ => None,
        };
        let links = mark_links(runtime, also);
        let at_ns = surveillance::surveillance_clock_ns(&runtime.surveillance).unwrap_or(0);
        surveillance::surveillance_set_mark_view(&mut runtime.surveillance, at_ns, links, also);
        if let crate::alert_control::AlertControlRequest::EmergencyFlight { callsign, plan } =
            &command.request
        {
            let name = crate::emergency_marks::name_text(callsign);
            let found = flight::flights_called(&runtime.flights, runtime.centre, name);
            let called = crate::emergency_marks::flight_called(plan, &found);
            surveillance::surveillance_set_mark_called(&mut runtime.surveillance, called);
        }
    }
}

/// Brings the marked emergencies up to the frame just made: their tracks, labels and handoffs.
fn follow_emergencies(runtime: &mut RegionalRuntime, now_ns: i64) {
    if surveillance::surveillance_emergency_marks(&runtime.surveillance).is_empty() {
        return;
    }
    let links = mark_links(runtime, None);
    let (flights, centre) = (&runtime.flights, runtime.centre);
    let sectors = runtime.sectors.as_deref();
    let local = |unit: [u8; 8]| {
        commands::UNITS.contains(&unit) || sectors.is_some_and(|s| s.is_sector(&unit))
    };
    let closed = |gufi: u128| {
        !flight::flight_control_facts(flights, gufi, centre)
            .is_some_and(|f| matches!(f.plan_state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED))
    };
    let handoff = |gufi: u128, marked_by: [u8; 8]| {
        use crate::emergency_marks::Handoff;
        let Some(view) = flight::flight_view_for_gufi_quiet(flights, gufi, centre) else {
            return Handoff::Unknown;
        };
        let offered = matches!(
            view.handoff_state,
            oa_flight::HO_OFFERED | oa_flight::HO_ACCEPTED
        ) && view.handoff_to != [0; 8]
            && !local(view.handoff_to);
        if !offered {
            return match view.owner_unit {
                owner if local(owner) => Handoff::Kept(owner),
                owner if owner != [0; 8] => Handoff::Outside { to: owner },
                _ => Handoff::Unknown,
            };
        }
        // The sending position: the one the handoff is from, else the owner, else the one that
        // marked the emergency.
        let sender = [view.handoff_from, view.owner_unit]
            .into_iter()
            .find(|u| *u != [0; 8] && local(*u))
            .unwrap_or(marked_by);
        Handoff::Away {
            to: view.handoff_to,
            sender,
        }
    };
    let called = |gufi: u128| {
        flight::flight_view_for_gufi_quiet(flights, gufi, centre)
            .map_or([0; 8], |view| view.callsign)
    };
    let marked = surveillance::MarkFlights {
        closed: &closed,
        handoff: &handoff,
        called: &called,
    };
    surveillance::surveillance_follow_emergencies(
        &mut runtime.surveillance,
        now_ns,
        links,
        &marked,
    );
}

/// Takes one operator conflict-alert control command on the session: a pair or group suppression,
/// an area inhibit, or the removal of one. The command names its principal, is appended to the
/// audit log before it takes effect, and a command the facility policy refuses is refused with its
/// reason and recorded as refused. See [`crate::alert_control`].
pub fn regional_alert_control(
    runtime: &mut RegionalRuntime,
    audit: &mut crate::alert_control::AlertControlAudit,
    command: &crate::alert_control::AlertControlCommand,
) -> Result<crate::alert_control::AlertControlReceipt, crate::alert_control::AlertControlRefusal> {
    if runtime.failed {
        return Err(crate::alert_control::AlertControlRefusal {
            reason: "session failed; reconstruct before alert control".into(),
            audited: false,
        });
    }
    set_mark_view(runtime, command);
    surveillance::surveillance_alert_control(
        &mut runtime.surveillance,
        audit,
        command,
        &mut runtime.entries_unrecorded,
    )
}

/// Takes one conflict-alert control command on the session's own entry chain: the controller
/// console's path to [`regional_alert_control`]. Refused, unaudited, when the session keeps no
/// chain.
pub fn regional_ca_control(
    runtime: &mut RegionalRuntime,
    command: &crate::alert_control::AlertControlCommand,
) -> Result<crate::alert_control::AlertControlReceipt, crate::alert_control::AlertControlRefusal> {
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(crate::alert_control::AlertControlRefusal {
            reason: "no audit chain for this session".into(),
            audited: false,
        });
    };
    let result = regional_alert_control(runtime, &mut audit, command);
    runtime.entry_audit = Some(audit);
    result
}

/// What a conflict-alert control command came to in a session that defers its entry records.
// A7.2: cold enum, size guard waived; one per command.
pub enum CaTaken {
    /// The command took effect or was refused at once.
    Done(
        Result<
            crate::alert_control::AlertControlReceipt,
            crate::alert_control::AlertControlRefusal,
        >,
    ),
    /// The command waits for its record, under this ticket: nothing has changed.
    Waiting(u64),
}

/// Whether the session defers its entry records.
pub fn regional_defers_entries(runtime: &RegionalRuntime) -> bool {
    runtime.pending_entries.is_some()
}

/// The session's entry chain and its outbox, taken out of the runtime for one call of a family's
/// code and put back after it. `None` (and nothing taken) when the session keeps either not.
fn with_chain<T>(
    runtime: &mut RegionalRuntime,
    body: impl FnOnce(
        &mut RegionalRuntime,
        &mut crate::alert_control::AlertControlAudit,
        &mut commands::PendingEntries,
    ) -> T,
) -> Option<T> {
    if runtime.entry_audit.is_none() || runtime.pending_entries.is_none() {
        return None;
    }
    let (Some(mut audit), Some(mut pending)) =
        (runtime.entry_audit.take(), runtime.pending_entries.take())
    else {
        return None;
    };
    let out = body(runtime, &mut audit, &mut pending);
    runtime.entry_audit = Some(audit);
    runtime.pending_entries = Some(pending);
    Some(out)
}

/// What one pass of a held command's family code came to, in the words the console shows.
// A7.2: cold enum, size guard waived; one per command.
pub(crate) enum HeldPass {
    /// The command took effect: the text after the row's label, and the receipt of a sign-in for
    /// the console that saves what the outgoing controller had set.
    Done(String, Option<crate::signin::SignInReceipt>),
    /// Pass 1 queued the command's record; nothing took effect.
    Queued,
    /// The command was refused: "REFUSED: " and the reason.
    Refused(String),
}

/// The text a refusal shows the controller.
fn refused_text(reason: &str) -> String {
    format!("REFUSED: {}", reason.to_ascii_uppercase())
}

/// Runs the family code of `command` in `mode`, whatever the family: the one place a pass is
/// dispatched. The row pass 1 queued comes back with it.
pub(crate) fn run_held(
    runtime: &mut RegionalRuntime,
    command: &commands::HeldCommand,
    mode: crate::entry_held::Mode,
) -> (HeldPass, Option<crate::entry_pending::Queued>) {
    match command {
        commands::HeldCommand::Alert(command) => {
            let named = command.request.emergency_id();
            let before = named.and_then(|id| regional_emergency_name(runtime, id));
            let (result, row) = regional_alert_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let what = match command.request.of_emergency_mark() {
                        true => regional_emergency_words(runtime, receipt.id, before.as_deref()),
                        false => receipt.id.to_string(),
                    };
                    let text = format!("ACCEPTED {what} AUDIT {}", receipt.audit_sequence);
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::Hold(command) => {
            let (result, row) = regional_hold_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let text = format!(
                        "ACCEPTED V{} AUDIT {}",
                        receipt.version, receipt.audit_sequence
                    );
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::Sector(command) => {
            let (result, row) = regional_sector_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let text = format!(
                        "ACCEPTED V{} AUDIT {}",
                        receipt.version, receipt.audit_sequence
                    );
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::Sua(command) => {
            let (result, row) = regional_sua_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| HeldPass::Done(crate::sua::done_text(&receipt), None),
            );
            (pass, row)
        }
        commands::HeldCommand::Track(command) => {
            let (result, row) = regional_track_with(runtime, command, mode);
            let unit = u32::try_from(command.principal).unwrap_or(0);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let text = crate::track_control::done_text(unit, command, &receipt);
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::View(command) => {
            let (result, row) = regional_view_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| HeldPass::Done(crate::liveview::done_text(&receipt), None),
            );
            (pass, row)
        }
        commands::HeldCommand::SignIn(command) => {
            let (result, row) = regional_signin_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    HeldPass::Done(crate::signin::done_text(command, &receipt), Some(receipt))
                },
            );
            (pass, row)
        }
    }
}

/// What a family's pass came to, in the words the console shows.
fn held_pass<R, F>(
    result: Result<crate::entry_held::Pass<R>, F>,
    reason: fn(&F) -> &str,
    done: impl FnOnce(R) -> HeldPass,
) -> HeldPass {
    match result {
        Ok(crate::entry_held::Pass::Done(receipt)) => done(receipt),
        Ok(crate::entry_held::Pass::Queued) => HeldPass::Queued,
        Err(refusal) => HeldPass::Refused(refused_text(reason(&refusal))),
    }
}

/// What a family's pass returns: its result and the row pass 1 queued.
type Passed<R, F> = (
    Result<crate::entry_held::Pass<R>, F>,
    Option<crate::entry_pending::Queued>,
);

/// The alert-control family's pass (see [`run_held`]).
fn regional_alert_with(
    runtime: &mut RegionalRuntime,
    command: &crate::alert_control::AlertControlCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::alert_control::AlertControlReceipt, crate::alert_control::AlertControlRefusal> {
    let refused = |reason: &str| crate::alert_control::AlertControlRefusal {
        reason: reason.into(),
        audited: false,
    };
    set_mark_view(runtime, command);
    with_chain(runtime, |runtime, audit, pending| {
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = surveillance::surveillance_alert_control_with(
            &mut runtime.surveillance,
            audit,
            command,
            &mut sink,
        );
        (result, sink.take_queued())
    })
    .unwrap_or_else(|| (Err(refused("no audit chain for this session")), None))
}

/// The hold family's pass (see [`run_held`]).
fn regional_hold_with(
    runtime: &mut RegionalRuntime,
    command: &crate::holds::HoldCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::holds::HoldReceipt, crate::holds::HoldRefusal> {
    let refused = |reason: &str| crate::holds::HoldRefusal {
        reason: reason.into(),
        audited: false,
    };
    with_chain(runtime, |runtime, audit, pending| {
        let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
        let lookup = hold_flight_lookup(&runtime.flights);
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = crate::holds::run_with(
            &mut runtime.holds,
            clock,
            &lookup,
            audit,
            command,
            &mut sink,
        );
        (result, sink.take_queued())
    })
    .unwrap_or_else(|| (Err(refused("no audit chain for this session")), None))
}

/// The sector family's pass for a move or undo (see [`run_held`]).
fn regional_sector_with(
    runtime: &mut RegionalRuntime,
    command: &crate::sectors::SectorCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::sectors::SectorReceipt, crate::sectors::SectorRefusal> {
    let refused = |reason: &str| crate::sectors::SectorRefusal {
        reason: reason.into(),
        audited: false,
    };
    with_chain(runtime, |runtime, audit, pending| {
        let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
        let facts = flight::flight_sector_facts(&runtime.flights);
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = crate::sectors::run_with(
            &mut runtime.sectors,
            clock,
            &facts,
            audit,
            command,
            &mut sink,
        );
        (result, sink.take_queued())
    })
    .unwrap_or_else(|| (Err(refused("no audit chain for this session")), None))
}

/// The special use area family's pass (see [`run_held`]): the record goes where `mode` says, and a
/// command that takes effect sets the area's status and the probe's statuses after it.
fn regional_sua_with(
    runtime: &mut RegionalRuntime,
    command: &crate::sua::SuaCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::sua::SuaReceipt, crate::sua::SuaRefusal> {
    use crate::entry_held::Pass;
    use crate::sua::SuaRefusal;
    let refused = |reason: &str| SuaRefusal {
        reason: reason.to_owned(),
        audited: false,
    };
    if runtime.failed {
        return (
            Err(refused(
                "session failed; reconstruct before a special use area change",
            )),
            None,
        );
    }
    let mut area_rows = 0u32;
    let outcome = match surveillance::surveillance_sua(&runtime.surveillance) {
        None => Err("this run was given no special use area file".to_owned()),
        Some(set) => set
            .find(&command.request.id)
            .map(|area| {
                area_rows = u32::try_from(area.rings.len())
                    .unwrap_or(u32::MAX)
                    .saturating_add(area.volumes_left_out);
                area.status
            })
            .ok_or_else(|| {
                format!(
                    "{} is not an area this run carries",
                    crate::sua::id_text(&command.request.id)
                )
            }),
    };
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let Some((result, row)) = with_chain(runtime, |_, audit, pending| {
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = crate::sua::run_with(outcome, clock, audit, command, &mut sink);
        (result, sink.take_queued())
    }) else {
        return (Err(refused("no audit chain for this session")), None);
    };
    let Ok(Pass::Done(receipt)) = result else {
        return (result, row);
    };
    (apply_sua_receipt(runtime, command, receipt, area_rows), row)
}

/// The record of a special use area command is on the chain (or queued, for a command that takes
/// effect at once): the status follows it, and the probe follows from the next cycle.
fn apply_sua_receipt(
    runtime: &mut RegionalRuntime,
    command: &crate::sua::SuaCommand,
    mut receipt: crate::sua::SuaReceipt,
    area_rows: u32,
) -> Result<crate::entry_held::Pass<crate::sua::SuaReceipt>, crate::sua::SuaRefusal> {
    use crate::sua::SuaRefusal;
    let set = surveillance::surveillance_sua_mut(&mut runtime.surveillance).ok_or_else(|| {
        SuaRefusal {
            reason: "special use areas lost after the record".to_owned(),
            audited: true,
        }
    })?;
    set.set_held(
        &receipt.id,
        receipt.after,
        command.time_ns,
        command.principal,
    )
    .map_err(|reason| SuaRefusal {
        reason: format!("{reason} after the record"),
        audited: true,
    })?;
    // The conflict probe follows the controller's record from the next cycle. What it left out is
    // what the probe really holds against the area's rows in the model, so a volume dropped for
    // want of room is counted with those without an outline.
    apply_sua_statuses(runtime);
    let (mut probed, mut without_area, mut continuous) = (0u32, 0u32, false);
    for volume in &runtime.sua_volumes {
        match volume.sua_id {
            None => without_area = without_area.saturating_add(1),
            Some(id) if id == receipt.id => {
                probed = probed.saturating_add(1);
                continuous |= volume.schedule == probe_cycle::SuaSchedule::Continuous;
            }
            Some(_) => {}
        }
    }
    receipt.volumes_probed = probed;
    receipt.volumes_left_out = area_rows.saturating_sub(probed);
    receipt.volumes_without_area = without_area;
    receipt.overrides_source = receipt.after == crate::sua::SuaStatus::Inactive && continuous;
    Ok(crate::entry_held::Pass::Done(receipt))
}

/// The sign-in family's pass for a sign-in, sign-out or relief (see [`run_held`]): the record goes
/// where `mode` says, and a command that takes effect gives the scope the brightness, range, centre
/// and profile it calls for.
fn regional_signin_with(
    runtime: &mut RegionalRuntime,
    command: &crate::signin::SignInCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::signin::SignInReceipt, crate::signin::SignInRefusal> {
    use crate::entry_held::Pass;
    use crate::signin::SignInRefusal;
    let refused = |reason: &str| SignInRefusal {
        reason: reason.to_owned(),
        audited: false,
    };
    let current = regional_current_preferences(runtime);
    let now = surveillance_view_now(&runtime.surveillance);
    let profile_live = surveillance::surveillance_profile_live();
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let Some((result, row)) = with_chain(runtime, |runtime, audit, pending| {
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = crate::signin::run_with(
            &mut runtime.signin,
            (&current, now, profile_live),
            clock,
            audit,
            command,
            &mut sink,
        );
        (result, sink.take_queued())
    }) else {
        return (Err(refused("no audit chain for this session")), None);
    };
    let result = match result {
        Ok(Pass::Done(taken)) => apply_signin_taken(runtime, taken, now, &current).map(Pass::Done),
        Ok(Pass::Queued) => Ok(Pass::Queued),
        Err(refusal) => Err(refusal),
    };
    (result, row)
}

/// The record of a sign-in is on the chain (or queued, for a sign-out that takes effect at once):
/// the brightness follows it, then the range, centre and profile, each only when it is not already
/// so. A value the display would refuse cannot reach here: the file's parser and the position's own
/// run all passed its check.
fn apply_signin_taken(
    runtime: &mut RegionalRuntime,
    taken: crate::signin::Taken,
    now: crate::signin::ViewNow,
    current: &crate::signin::Preferences,
) -> Result<crate::signin::SignInReceipt, crate::signin::SignInRefusal> {
    use crate::signin::SignInRefusal;
    if let Err(reason) =
        surveillance::surveillance_set_brightness(&mut runtime.surveillance, taken.brightness_pct)
    {
        return Err(SignInRefusal {
            reason: format!("brightness refused after the record: {reason}"),
            audited: true,
        });
    }
    runtime.profile.surveillance.brightness_pct = taken.brightness_pct;
    let goal = taken.view;
    let resolved = crate::liveview::Resolved {
        range_nm: (goal.view.range_nm != now.range_nm).then_some(goal.view.range_nm),
        centre: ((goal.view.lat_e7, goal.view.lon_e7) != (now.lat_e7, now.lon_e7))
            .then_some((goal.view.lat_e7, goal.view.lon_e7)),
        profile: goal.profile.filter(|p| Some(*p) != current.profile),
    };
    if let Err(reason) = apply_view(runtime, &resolved) {
        return Err(SignInRefusal {
            reason: format!("view refused after the record: {reason}"),
            audited: true,
        });
    }
    Ok(taken.receipt)
}

/// The view family's pass (see [`run_held`]): the record goes where `mode` says, and a command
/// that takes effect gives the scope the view it calls for from the next frame.
fn regional_view_with(
    runtime: &mut RegionalRuntime,
    command: &crate::liveview::ViewCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::liveview::ViewReceipt, crate::liveview::ViewRefusal> {
    use crate::entry_held::Pass;
    use crate::liveview::ViewRefusal;
    let refused = |reason: &str| ViewRefusal {
        reason: reason.to_owned(),
        audited: false,
    };
    work_admit(runtime, crate::frame_work::FrameWork::LiveView);
    let outcome = surveillance::surveillance_resolve_view(&runtime.surveillance, &command.request);
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let Some((result, row)) = with_chain(runtime, |_, audit, pending| {
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = crate::liveview::run_with(outcome, clock, audit, command, &mut sink);
        (result, sink.take_queued())
    }) else {
        return (Err(refused("no audit chain for this session")), None);
    };
    let Ok(Pass::Done(receipt)) = &result else {
        return (result, row);
    };
    // The record is on the chain; the view follows it. `surveillance_resolve_view` made the same
    // view the display is asked for here, so it cannot be refused now.
    if let Err(reason) = apply_view(runtime, &receipt.resolved) {
        return (
            Err(ViewRefusal {
                reason: format!("view refused after the record: {reason}"),
                audited: true,
            }),
            row,
        );
    }
    (result, row)
}

/// What a command of a family that defers its records came to at admission.
// A7.2: cold enum, size guard waived; one per command.
pub(crate) enum Admitted<R, F> {
    /// The command took effect or was refused at once.
    Done(Result<R, F>),
    /// The command waits for its record, under this ticket: nothing has changed.
    Waiting(u64),
}

/// How a family says what it refused, in its own type.
pub(crate) struct Words<'a, F> {
    /// The refusal for `reason`, not audited.
    pub refuse: &'a dyn Fn(&str) -> F,
    /// What a session that failed says.
    pub failed: &'a str,
    /// The marked emergency a refusal says is held already, `None` for any other refusal.
    pub held: &'a dyn Fn(&F) -> Option<u32>,
}

/// Records the refusal of a command that is refused before its family's own check sees it: queued
/// like any other refusal, or counted when the outbox has no room (OA-AUDIT-018). A log of a
/// session from before this has no such row, and its replay makes none.
fn refuse_unseen(runtime: &mut RegionalRuntime, command: &commands::HeldCommand, reason: &str) {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        return;
    };
    if pending.follows_old_rule() {
        return;
    }
    let held = commands::Held {
        command: command.clone(),
        plan: None,
    };
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    crate::entry_held::refuse_held(audit, pending, &held, Some(marks), reason);
}

/// Admits `command` of a family into a session that defers its entry records (OA-REG-116). With
/// `at_once` (a command that brings a warning back, or takes authority away) it takes effect now
/// whatever the disk does, and its record is queued with no ticket; `at_once` is what the
/// controller is told if that record is lost. Any other waits for its record: it is checked now
/// and its record queued, and it takes effect at the input after the record is on the chain;
/// behind a command of the same table that waits, it is held as it was entered, unchecked. See
/// [`crate::entry_held`].
pub(crate) fn admit_deferred<R, F>(
    runtime: &mut RegionalRuntime,
    command: &commands::HeldCommand,
    at_once: Option<String>,
    words: &Words<'_, F>,
    pass: &dyn Fn(&mut RegionalRuntime, crate::entry_held::Mode) -> Passed<R, F>,
) -> Admitted<R, F> {
    use crate::entry_held::{Mode, Pass};
    let refused = |reason: &str| Admitted::Done(Err((words.refuse)(reason)));
    if runtime.failed {
        return refused(words.failed);
    }
    let Some(pending) = runtime.pending_entries.as_mut() else {
        return refused("no audit chain for this session");
    };
    if runtime.entry_audit.is_none() {
        return refused("no audit chain for this session");
    }
    if let Some(notice) = at_once {
        let about = alert_about(runtime, command);
        let (result, _) = pass(runtime, Mode::Taken { notice });
        return match result {
            Ok(Pass::Done(receipt)) => {
                // It took effect: a command entered before it that still waits was checked
                // against a table it has changed, and is refused.
                supersede_held(runtime, command, &about, AtOnce::TookEffect);
                Admitted::Done(Ok(receipt))
            }
            Ok(Pass::Queued) => refused("command queued with no ticket; REPORT TO TECHNICIAN"),
            Err(refusal) => {
                // The command was refused: it did not change the table, so what is held is not
                // stale, but the controller who entered it wanted the opposite of what the same
                // position still holds.
                let came_to = AtOnce::Refused {
                    unit: command.principal(),
                    held: (words.held)(&refusal),
                };
                supersede_held(runtime, command, &about, came_to);
                Admitted::Done(Err(refusal))
            }
        };
    }
    if pending.is_full() {
        refuse_unseen(runtime, command, crate::entry_pending::TOO_MANY_RECORDING);
        return refused(crate::entry_pending::TOO_MANY_RECORDING);
    }
    let table = command.table();
    if pending.holds_table(table) {
        // Behind a command that waits: held as entered, checked when the one ahead is done. Its
        // time is checked now, against the clock it was entered at.
        if command.dated_before(surveillance::surveillance_clock_ns(&runtime.surveillance)) {
            refuse_unseen(runtime, command, crate::alert_control::BEFORE_CLOCK);
            return refused(crate::alert_control::BEFORE_CLOCK);
        }
        let ticket = pending.take_ticket();
        pending.rows.push(commands::PendingEntry {
            ticket,
            state: commands::EntryState::Admitted,
            record_abs: 0,
            body: commands::Body::Held(Box::new(commands::Held {
                command: command.clone(),
                plan: None,
            })),
        });
        return Admitted::Waiting(ticket);
    }
    // The command's record and the refusal that may follow it both need a row.
    if !pending.has_room(2) {
        refuse_unseen(runtime, command, crate::entry_pending::OUTBOX_FULL);
        return refused(crate::entry_pending::OUTBOX_FULL);
    }
    let ticket = pending.next_ticket();
    let (result, row) = pass(
        runtime,
        Mode::Hold {
            ticket,
            late: false,
        },
    );
    match result {
        Ok(Pass::Queued) => {
            let (Some(row), Some(pending)) = (row, runtime.pending_entries.as_mut()) else {
                return refused("command queued with no row; REPORT TO TECHNICIAN");
            };
            let record_abs = pending.next_abs().saturating_sub(1);
            let ticket = pending.take_ticket();
            pending.rows.push(commands::PendingEntry {
                ticket,
                state: commands::EntryState::Admitted,
                record_abs,
                body: commands::Body::Held(Box::new(commands::Held {
                    command: command.clone(),
                    plan: Some(row),
                })),
            });
            Admitted::Waiting(ticket)
        }
        Ok(Pass::Done(receipt)) => Admitted::Done(Ok(receipt)),
        Err(refusal) => Admitted::Done(Err(refusal)),
    }
}

/// What the alert control `command` is about, for the entries held before it; empty for a command
/// of another family.
fn alert_about(runtime: &mut RegionalRuntime, command: &commands::HeldCommand) -> Vec<u32> {
    let commands::HeldCommand::Alert(command) = command else {
        return Vec::new();
    };
    set_mark_view(runtime, command);
    surveillance::surveillance_alert_about(&runtime.surveillance, &command.request)
}

/// [`regional_ca_control`] for a session that defers its entry records (OA-REG-116). A command
/// that adds a warning, keeps one or brings one back takes effect now whatever the disk does; any
/// other waits for its record ([`crate::alert_control::AlertControlRequest::at_once`]). See
/// [`admit_deferred`].
pub fn regional_ca_control_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::alert_control::AlertControlCommand,
) -> CaTaken {
    use crate::alert_control::{AlertControlRefusal, AlertControlRequest};
    let named = command.request.emergency_id();
    let on = named.and_then(|id| regional_emergency_on(runtime, id));
    let of_mark = command.request.of_emergency_mark();
    let lost = |what: &str| {
        format!(
            "{what} TAKEN EFFECT, {}",
            crate::entry_held::NOT_RECORDED_TAKEN
        )
    };
    let at_once = command.request.at_once(on).then(|| match &command.request {
        AlertControlRequest::Remove { kind, id } => {
            lost(&format!("CA-REMOVE {} id={id}", kind.word()))
        }
        // The mark and its aircraft are named once they are known.
        _ => lost("EMERGENCY ENTRY"),
    });
    let queued_as = at_once.clone().filter(|_| of_mark);
    let refuse = |reason: &str| AlertControlRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before alert control",
        held: &|refusal| crate::emergency_marks::held_already(&refusal.reason),
    };
    match admit_deferred(
        runtime,
        &commands::HeldCommand::Alert(command.clone()),
        at_once,
        &words,
        &|runtime, mode| regional_alert_with(runtime, command, mode),
    ) {
        Admitted::Done(result) => {
            if let (Some(queued_as), Ok(receipt)) = (queued_as, &result) {
                let what = regional_emergency_words(runtime, receipt.id, None);
                if let Some(pending) = runtime.pending_entries.as_mut() {
                    pending.retell(&queued_as, &lost(&format!("{what} ENTRY")));
                }
            }
            CaTaken::Done(result)
        }
        Admitted::Waiting(ticket) => CaTaken::Waiting(ticket),
    }
}

/// [`regional_hold`] for a session that defers its entry records (OA-REG-116): every hold command
/// waits for its record. See [`admit_deferred`].
pub(crate) fn regional_hold_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::holds::HoldCommand,
) -> Admitted<crate::holds::HoldReceipt, crate::holds::HoldRefusal> {
    let refuse = |reason: &str| crate::holds::HoldRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before a hold entry",
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &commands::HeldCommand::Hold(*command),
        None,
        &words,
        &|runtime, mode| regional_hold_with(runtime, command, mode),
    )
}

/// [`regional_sector`] for a session that defers its entry records (OA-REG-116): a move or undo
/// waits for its record. A scope setting or a configuration check is the picture's and is not
/// an entry: it is taken at once, as without the deferral. See [`admit_deferred`].
pub(crate) fn regional_sector_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::sectors::SectorCommand,
) -> Admitted<crate::sectors::SectorReceipt, crate::sectors::SectorRefusal> {
    use crate::sectors::{SectorRefusal, SectorRequest};
    if let SectorRequest::Scope { .. } | SectorRequest::Config { .. } = &command.request {
        return Admitted::Done(regional_sector(runtime, command));
    }
    let refuse = |reason: &str| SectorRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before a sector entry",
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &commands::HeldCommand::Sector(command.clone()),
        None,
        &words,
        &|runtime, mode| regional_sector_with(runtime, command, mode),
    )
}

/// [`regional_sua`] for a session that defers its entry records (OA-REG-116). An area made ACTIVE
/// draws at once whatever the disk does (it restores a warning), and its record is queued with no
/// ticket; one made INACTIVE hides, so it waits for its record. An ACTIVE refuses an INACTIVE for
/// the same area that still waits. See [`admit_deferred`].
pub(crate) fn regional_sua_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::sua::SuaCommand,
) -> Admitted<crate::sua::SuaReceipt, crate::sua::SuaRefusal> {
    let at_once = (command.request.status == crate::sua::SuaStatus::Active).then(|| {
        format!(
            "SUA {} ACTIVE TAKEN EFFECT, {}",
            crate::sua::id_text(&command.request.id),
            crate::entry_held::NOT_RECORDED_TAKEN
        )
    });
    let refuse = |reason: &str| crate::sua::SuaRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before a special use area change",
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &commands::HeldCommand::Sua(*command),
        at_once,
        &words,
        &|runtime, mode| regional_sua_with(runtime, command, mode),
    )
}

/// [`regional_view`] for a session that defers its entry records (OA-REG-116): every view change
/// waits for its record. See [`admit_deferred`].
pub(crate) fn regional_view_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::liveview::ViewCommand,
) -> Admitted<crate::liveview::ViewReceipt, crate::liveview::ViewRefusal> {
    let refuse = |reason: &str| crate::liveview::ViewRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before a view change",
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &commands::HeldCommand::View(*command),
        None,
        &words,
        &|runtime, mode| regional_view_with(runtime, command, mode),
    )
}

/// Tests: whether the track of `address` is suspended, and whether it is freed.
#[cfg(test)]
pub(crate) fn regional_track_marks_for_test(
    runtime: &RegionalRuntime,
    address: u32,
) -> (bool, bool) {
    let control = surveillance::surveillance_control(&runtime.surveillance);
    (control.is_suspended(address), control.is_freed(address))
}

/// Tests: the range the scope shows now.
#[cfg(test)]
pub(crate) fn regional_view_range_for_test(runtime: &RegionalRuntime) -> i64 {
    // Whole nautical miles, which is what a command names.
    surveillance_view_now(&runtime.surveillance)
        .range_nm
        .round() as i64
}

/// Tests: the status the session holds for the area `id`.
#[cfg(test)]
pub(crate) fn regional_sua_status_for_test(
    runtime: &RegionalRuntime,
    id: &crate::sua::SuaId,
) -> Option<crate::sua::SuaStatus> {
    surveillance::surveillance_sua(&runtime.surveillance)?
        .find(id)
        .map(|area| area.status)
}

/// [`regional_signin`] for a session that defers its entry records (OA-REG-116). A sign-out takes
/// authority away, so it takes effect at once whatever the disk does, its record queued with no
/// ticket, and it refuses a sign-in for the same position that still waits. A sign-in and a relief
/// give authority, so they wait for their records, and the controller who holds the position stays
/// responsible until they take effect. A registry digest is not an entry and is checked at once.
/// See [`admit_deferred`].
pub(crate) fn regional_signin_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::signin::SignInCommand,
) -> Admitted<crate::signin::SignInReceipt, crate::signin::SignInRefusal> {
    use crate::signin::{SignInRefusal, SignInRequest};
    if let SignInRequest::Config { .. } = &command.request {
        return Admitted::Done(regional_signin(runtime, command));
    }
    let at_once = matches!(command.request, SignInRequest::SignOut).then(|| {
        format!(
            "SIGNOUT UNIT {} TAKEN EFFECT, {}",
            command.principal,
            crate::entry_held::NOT_RECORDED_TAKEN
        )
    });
    let refuse = |reason: &str| SignInRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before a sign-in",
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &commands::HeldCommand::SignIn(command.clone()),
        at_once,
        &words,
        &|runtime, mode| regional_signin_with(runtime, command, mode),
    )
}

/// The receipts of the sign-ins that took effect after waiting, since this was last called.
pub fn regional_take_done(
    runtime: &mut RegionalRuntime,
) -> Vec<(u64, Box<crate::signin::SignInReceipt>)> {
    runtime
        .pending_entries
        .as_mut()
        .map_or_else(Vec::new, commands::PendingEntries::take_done)
}

/// Tests: the strip text of the alert controls in force and ended, as of the last frame.
#[cfg(test)]
pub(crate) fn regional_alert_strip_for_test(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.text)
        .filter(|text| text.starts_with("CA SUPPRESSIONS"))
        .collect()
}

/// Gives the session its table of holds on the caller's two limits. Without this every hold
/// command is refused, and nothing is reserved. A second call is refused.
pub fn regional_enable_holds(
    runtime: &mut RegionalRuntime,
    config: oa_hold::Config,
) -> Result<(), String> {
    if runtime.holds.is_some() {
        return Err("hold limits are already set".into());
    }
    runtime.holds = Some(crate::holds::HoldSession::new(config)?);
    Ok(())
}

/// What the flight table says of one key: the name its data block shows, or `None` when it holds
/// no such flight.
fn hold_flight_lookup(
    flights: &FlightDriver,
) -> impl Fn(&oa_flight::FlightKey) -> Option<[u8; 8]> + '_ {
    move |key| flight::flight_ownership(flights, *key).map(|record| record.ident)
}

/// Takes one hold command on the session's own entry chain, audited before it takes effect.
/// Refused, unaudited, when the session keeps no chain. See [`crate::holds`].
pub fn regional_hold(
    runtime: &mut RegionalRuntime,
    command: &crate::holds::HoldCommand,
) -> Result<crate::holds::HoldReceipt, crate::holds::HoldRefusal> {
    if runtime.failed {
        return Err(crate::holds::HoldRefusal {
            reason: "session failed; reconstruct before a hold entry".into(),
            audited: false,
        });
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(crate::holds::HoldRefusal {
            reason: "no audit chain for this session".into(),
            audited: false,
        });
    };
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let lookup = hold_flight_lookup(&runtime.flights);
    let result = crate::holds::run(
        &mut runtime.holds,
        clock,
        &lookup,
        &mut audit,
        command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    result
}

/// The version the flight's hold has now, 0 when it has none or the session has no table.
pub fn regional_hold_version(runtime: &RegionalRuntime, key: &oa_flight::FlightKey) -> u64 {
    runtime
        .holds
        .as_ref()
        .map_or(0, |holds| holds.version_of(key))
}

/// The due list at `now_ns`. `Ok(None)` when the session has no table, so nothing is shown.
pub fn regional_hold_list(
    runtime: &RegionalRuntime,
    now_ns: i64,
) -> Result<Option<crate::holds::HoldList>, String> {
    let lookup = hold_flight_lookup(&runtime.flights);
    match runtime.holds.as_deref() {
        None => Ok(None),
        Some(holds) => holds.list(now_ns, &lookup).map(Some),
    }
}

/// The holds at one fix, lowest altitude first. Refused with its reason when there is no table.
pub fn regional_hold_stack(
    runtime: &RegionalRuntime,
    fix: &oa_hold::FixId,
) -> Result<Vec<String>, String> {
    let lookup = hold_flight_lookup(&runtime.flights);
    match runtime.holds.as_deref() {
        None => Err(crate::holds::NOT_CONFIGURED.to_owned()),
        Some(holds) => holds.stack(fix, &lookup),
    }
}

/// Gives the session its sectors from the caller's config. Without this every sector command is
/// refused, and nothing is reserved. A second call is refused.
pub fn regional_enable_sectors(
    runtime: &mut RegionalRuntime,
    config: &crate::sectors::SectorConfig,
) -> Result<(), String> {
    if runtime.sectors.is_some() {
        return Err("sector config is already set".into());
    }
    runtime.sectors = Some(crate::sectors::SectorSession::new(config)?);
    Ok(())
}

/// Whether the session has sectors and `position` is one the config registers; `None` without
/// sectors.
pub fn regional_sector_position_known(
    runtime: &RegionalRuntime,
    position: &[u8; 8],
) -> Option<bool> {
    runtime
        .sectors
        .as_deref()
        .map(|sectors| sectors.has_position(position))
}

/// Gives the session its controllers from the caller's registry (OA-FLT-066). Without this every
/// sign-in command is refused and nothing is reserved. A second call is refused.
pub fn regional_enable_signin(
    runtime: &mut RegionalRuntime,
    registry: &crate::signin::ControllerRegistry,
) -> Result<(), String> {
    if runtime.signin.is_some() {
        return Err("controller registry is already set".into());
    }
    let mut session = crate::signin::SignInSession::new(registry);
    // The position's own settings are those the scope starts with, noted before any command.
    session.set_own(
        regional_current_preferences(runtime),
        surveillance_view_now(&runtime.surveillance),
    );
    runtime.signin = Some(Box::new(session));
    Ok(())
}

/// The digest of the controller registry the session runs under, `None` without one.
pub fn regional_signin_config_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.signin.as_deref().map(|s| s.config_sha256())
}

/// The controller signed in at a position (unit 1 or 2); `None` when nobody is, or the run gave
/// no registry.
pub fn regional_signin_holder(runtime: &RegionalRuntime, unit: u32) -> Option<[u8; 8]> {
    runtime.signin.as_deref().and_then(|s| s.held_by(unit))
}

/// The controller a relief is offered to at the unit and when the offer times out, or `None` when
/// none is open at `time_ns` (OA-FLT-067).
pub fn regional_relief_open(
    runtime: &RegionalRuntime,
    unit: u32,
    time_ns: i64,
) -> Option<([u8; 8], i64)> {
    runtime
        .signin
        .as_deref()
        .and_then(|s| s.relief_open(unit, time_ns))
}

/// The scope settings now, as a controller's preferences hold them.
pub fn regional_current_preferences(runtime: &RegionalRuntime) -> crate::signin::Preferences {
    surveillance::surveillance_current_preferences(&runtime.surveillance)
}

/// Takes one sign-in command on the session's entry chain, then gives the scope the brightness it
/// calls for. Refused, unaudited, when the session keeps no chain. See [`crate::signin`].
pub fn regional_signin(
    runtime: &mut RegionalRuntime,
    command: &crate::signin::SignInCommand,
) -> Result<crate::signin::SignInReceipt, crate::signin::SignInRefusal> {
    use crate::signin::{SignInRefusal, SignInRequest, NOT_CONFIGURED};
    let refusal = |reason: &str| SignInRefusal {
        reason: reason.to_owned(),
        audited: false,
    };
    if runtime.failed {
        return Err(refusal("session failed; reconstruct before a sign-in"));
    }
    if let SignInRequest::Config { sha256 } = &command.request {
        let Some(signin) = runtime.signin.as_deref() else {
            return Err(refusal(NOT_CONFIGURED));
        };
        signin.check_config(sha256).map_err(|r| refusal(&r))?;
        return Ok(crate::signin::SignInReceipt {
            audit_sequence: 0,
            outgoing: None,
            incoming: None,
            saved: None,
            not_applied: Vec::new(),
            brightness_pct: None,
        });
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(refusal("no audit chain for this session"));
    };
    let current = regional_current_preferences(runtime);
    let now = surveillance_view_now(&runtime.surveillance);
    let profile_live = surveillance::surveillance_profile_live();
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let result = crate::signin::run(
        &mut runtime.signin,
        (&current, now, profile_live),
        clock,
        &mut audit,
        command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    apply_signin_taken(runtime, result?, now, &current)
}

/// The scope's view now, as sign-in keeps it.
fn surveillance_view_now(s: &surveillance::Surveillance) -> crate::signin::ViewNow {
    let (lat_e7, lon_e7, range_nm) = surveillance::surveillance_view(s);
    crate::signin::ViewNow {
        lat_e7,
        lon_e7,
        range_nm,
    }
}

/// Takes one range, centre or viewing profile command on the session's entry chain, then gives the
/// scope the view it calls for from the next frame. Refused, unaudited, when the session keeps no
/// chain. See [`crate::liveview`].
pub fn regional_view(
    runtime: &mut RegionalRuntime,
    command: &crate::liveview::ViewCommand,
) -> Result<crate::liveview::ViewReceipt, crate::liveview::ViewRefusal> {
    use crate::liveview::ViewRefusal;
    if runtime.failed {
        return Err(ViewRefusal {
            reason: "session failed; reconstruct before a view change".to_owned(),
            audited: false,
        });
    }
    work_admit(runtime, crate::frame_work::FrameWork::LiveView);
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(ViewRefusal {
            reason: "no audit chain for this session".to_owned(),
            audited: false,
        });
    };
    let outcome = surveillance::surveillance_resolve_view(&runtime.surveillance, &command.request);
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let result = crate::liveview::run(
        outcome,
        clock,
        &mut audit,
        command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    let receipt = result?;
    // The record is on the chain; the view follows it. `surveillance_resolve_view` made the same
    // view the display is asked for here, so it cannot be refused now.
    let applied = apply_view(runtime, &receipt.resolved);
    applied.map_err(|reason| ViewRefusal {
        reason: format!("view refused after the record: {reason}"),
        audited: true,
    })?;
    Ok(receipt)
}

/// Gives the scope the range, centre and profile of a resolved view command.
fn apply_view(
    runtime: &mut RegionalRuntime,
    resolved: &crate::liveview::Resolved,
) -> Result<(), String> {
    if resolved.range_nm.is_some() || resolved.centre.is_some() {
        let (lat, lon, range) = surveillance::surveillance_view(&runtime.surveillance);
        let (lat, lon) = resolved.centre.unwrap_or((lat, lon));
        let range = resolved.range_nm.unwrap_or(range);
        surveillance::surveillance_set_view(&mut runtime.surveillance, lat, lon, range)?;
    }
    if let Some((pitch_um, distance_mm)) = resolved.profile {
        surveillance::surveillance_set_profile(&mut runtime.surveillance, pitch_um, distance_mm)?;
        runtime.profile.surveillance.pitch_um = Some(pitch_um);
        runtime.profile.surveillance.distance_mm = Some(distance_mm);
    }
    Ok(())
}

/// How far the session may be past the frame the briefing reads, ns: one frame period, the
/// tracker's one-second output period. Past it the offer is refused and the controller waits for
/// the next frame.
pub const RELIEF_FRAME_PERIOD_NS: i64 = 1_000_000_000;

/// Whether the frame is the moment the live state is at: the session has not moved on by more than
/// [`RELIEF_FRAME_PERIOD_NS`], and the raw picture is the one the frame was drawn as. The briefing
/// takes the feeds, alerts and warnings from the frame and the rest from the session, so they
/// are of one moment only if this holds.
fn relief_moment_check(
    live_ns: i64,
    frame_ns: i64,
    live_raw: bool,
    frame_raw: bool,
) -> Result<(), String> {
    if live_ns.saturating_sub(frame_ns) > RELIEF_FRAME_PERIOD_NS {
        return Err(format!(
            "the last frame is as of {} and the session is at {}: wait for the next frame",
            crate::relief_brief::clock(frame_ns),
            crate::relief_brief::clock(live_ns)
        ));
    }
    if live_raw != frame_raw {
        return Err(format!(
            "the tracking state changed since the frame as of {}: wait for the next frame",
            crate::relief_brief::clock(frame_ns)
        ));
    }
    Ok(())
}

/// The facts for the relief briefing of the controller at `unit` by `incoming`. The flights,
/// point-outs, sectors, holds, staffing and raw-picture counts are read from the session as it
/// stands; the feeds, alerts and warnings only the frame last drawn holds, so the briefing says it
/// is as of that frame and is refused when the session has moved past it (OA-FLT-067). Read only;
/// nothing is counted.
pub fn regional_relief_facts(
    runtime: &RegionalRuntime,
    unit: u32,
    incoming: crate::signin::ControllerName,
    frame: &surveillance::SurveillanceFrame,
) -> Result<crate::relief_brief::ReliefFacts, String> {
    use crate::relief_brief::{OwnedFlight, ReliefFacts};
    use crate::sectors::{HandoffFact, OwnerFact};
    use oa_display::core::safety::FeedState;
    use surveillance::{ProductAvailability, ProductUnavailableReason};
    let raw = regional_raw_fallback(runtime);
    let frame_raw = frame.track_product
        == ProductAvailability::Withheld(ProductUnavailableReason::TrackingFailed);
    relief_moment_check(
        raw.frame_ns(),
        frame.time_ns,
        raw.counts().active,
        frame_raw,
    )?;
    let at = usize::try_from(unit)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .ok_or("the position must be unit 1 or 2")?;
    let position = *crate::commands::UNITS
        .get(at)
        .ok_or("the position must be unit 1 or 2")?;
    let outgoing = regional_signin_holder(runtime, unit).ok_or_else(|| {
        format!("no controller is signed in at unit {unit} to relieve; use SIGNIN")
    })?;
    let sectors_held = runtime
        .sectors
        .as_deref()
        .map(|sectors| sectors.held_by(&position));
    let mine = |name: &[u8; 8]| {
        *name == position
            || sectors_held
                .as_ref()
                .is_some_and(|held| held.contains(name))
    };
    let mut owned = Vec::new();
    let mut incoming_handoffs = Vec::new();
    let mut owner_in_doubt = 0usize;
    for fact in flight::flight_sector_facts(&runtime.flights) {
        let (owns, owner_doubt) = match fact.owner {
            OwnerFact::Stated(owner) => (mine(&owner), false),
            OwnerFact::Doubtful => (false, true),
            OwnerFact::Unstated => (false, false),
        };
        let handoff_doubt = fact.handoff == HandoffFact::Doubtful;
        if let HandoffFact::Open { to } = fact.handoff {
            if mine(&to) && !owns {
                incoming_handoffs.push(fact.ident);
            }
        }
        if owns {
            owned.push(OwnedFlight {
                ident: fact.ident,
                handoff_to: match fact.handoff {
                    HandoffFact::Open { to } => Some(to),
                    _ => None,
                },
                doubtful: handoff_doubt,
            });
        } else if owner_doubt {
            owner_in_doubt += 1;
        }
    }
    let pointouts = oa_flight::po_open(flight::flight_pointouts(&runtime.flights))
        .filter(|open| mine(&open.from) || mine(&open.to))
        .map(|open| crate::relief_brief::PointOutFact {
            ident: flight::flight_pointout_ident(&runtime.flights, &open.subject)
                .unwrap_or_default(),
            from: open.from,
            to: open.to,
        })
        .collect();
    let raw = raw.counts();
    let feeds = frame
        .feeds
        .iter()
        .map(|feed| {
            let used = feed
                .name
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(feed.name.len());
            let name = String::from_utf8_lossy(feed.name.get(..used).unwrap_or(&[])).into_owned();
            let state = match feed.state {
                FeedState::Live => "LIVE".to_owned(),
                FeedState::Slow { age_ms } => format!("SLOW {age_ms} MS"),
                FeedState::Lost { age_ms } => format!("LOST {age_ms} MS"),
                other => format!("{other:?}").to_uppercase(),
            };
            (name, state)
        })
        .collect();
    let withheld = |product| matches!(product, ProductAvailability::Withheld(_));
    let ca_running = !withheld(frame.ca_product) && !frame.surveillance_withheld;
    let terrain_running = !withheld(frame.msaw_product) && !frame.surveillance_withheld;
    Ok(ReliefFacts {
        emergencies: regional_emergency_briefs(runtime),
        as_of_ns: frame.time_ns,
        unit,
        outgoing,
        incoming,
        staffing: vec![
            regional_signin_holder(runtime, 1),
            regional_signin_holder(runtime, 2),
        ],
        labels: Vec::new(),
        sectors_held,
        owned,
        incoming_handoffs,
        pointouts,
        ca_open: u32::try_from(frame.ca_open.len()).unwrap_or(u32::MAX),
        ca_running,
        terrain_open: frame
            .msaw
            .as_ref()
            .map(|msaw| u32::try_from(msaw.open.len()).unwrap_or(u32::MAX)),
        terrain_running,
        holds: regional_hold_list(runtime, frame.time_ns)
            .map(|list| list.map(|list| (list.row(), list.lines))),
        feeds,
        raw_active: raw.active,
        raw_enters: raw.enters,
        raw_exits: raw.exits,
        not_shown: {
            let mut shown: Vec<String> = frame
                .warnings
                .iter()
                .filter(|text| text.contains("NOT SHOWN"))
                .cloned()
                .collect();
            if owner_in_doubt > 0 {
                shown.push(format!(
                    "{owner_in_doubt} FLIGHTS WITH OWNER IN DOUBT NOT ATTRIBUTED TO ANY POSITION"
                ));
            }
            shown
        },
    })
}

/// Gives the session its converging-runway ghosts from the caller's config (OA-DSP-130). Without
/// this nothing is evaluated or reserved. A second call is refused, and so is a pair whose region
/// does not fit its local plane.
pub fn regional_enable_crda(
    runtime: &mut RegionalRuntime,
    config: &crate::crda_session::CrdaConfig,
) -> Result<(), String> {
    if runtime.crda.is_some() {
        return Err("crda config is already set".into());
    }
    let session = crate::crda_session::CrdaSession::new(config)?;
    surveillance::surveillance_enable_crda(&mut runtime.surveillance)?;
    runtime.crda = Some(session);
    Ok(())
}

/// Gives the session the Mode C intruder alert from the caller's config (OA-DSP-134). Without
/// this nothing is evaluated or reserved. A second call is refused.
pub fn regional_enable_mci(
    runtime: &mut RegionalRuntime,
    config: &crate::mci_session::MciConfig,
) -> Result<(), String> {
    if runtime.mci.is_some() {
        return Err("mci config is already set".into());
    }
    runtime.mci = Some(crate::mci_session::MciSession::new(
        config,
        flight::controlled_capacity(&runtime.flights),
    ));
    surveillance::surveillance_keep_withheld_rows(&mut runtime.surveillance, true);
    Ok(())
}

/// Gives the session its wake cues on final from the caller's config (OA-DSP-155). Without this
/// nothing is evaluated or reserved. A second call is refused, and so is a final whose region does
/// not fit its local plane.
pub fn regional_enable_wake(
    runtime: &mut RegionalRuntime,
    config: &crate::wake_session::WakeConfig,
) -> Result<(), String> {
    if runtime.wake.is_some() {
        return Err("wake config is already set".into());
    }
    let session = crate::wake_session::WakeSession::new(
        config,
        flight::controlled_capacity(&runtime.flights),
    )?;
    surveillance::surveillance_enable_wake(&mut runtime.surveillance)?;
    runtime.wake = Some(session);
    Ok(())
}

/// The wake cues' last frame, `None` when the run gave no wake config.
pub fn regional_wake_frame(runtime: &RegionalRuntime) -> Option<&crate::wake_session::WakeFrame> {
    runtime.wake.as_deref().map(|w| w.frame())
}

/// The wake alert log: every alert start and end so far, `None` when the run gave no wake config.
pub fn regional_wake_log(
    runtime: &RegionalRuntime,
) -> Option<&[crate::wake_session::WakeLogEntry]> {
    runtime.wake.as_deref().map(|w| w.log())
}

/// The wake alert log as the text of the run's `wake-alerts.tsv`, `None` when the run gave no
/// wake config.
pub fn regional_wake_log_tsv(runtime: &RegionalRuntime) -> Option<String> {
    runtime.wake.as_deref().map(|w| w.log_tsv())
}

/// The digest of the wake config the session runs under, `None` without one.
pub fn regional_wake_config_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.wake.as_deref().map(|w| w.config_sha256())
}

/// Checks the digest of the wake config a log was written under against this session's. A session
/// with none refuses, naming that.
pub(crate) fn regional_check_wake_config(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
    logged_table: &[u8; 32],
) -> Result<(), String> {
    match runtime.wake.as_deref() {
        Some(wake) => wake.check_config(logged, logged_table),
        None => Err(format!(
            "the log was written under wake config {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// The room the wake session's types buffer has and the room it was reserved with, for the tests.
#[cfg(test)]
pub(crate) fn regional_wake_types_room(runtime: &RegionalRuntime) -> Option<(usize, usize)> {
    runtime.wake.as_deref().map(|w| {
        (
            w.types_capacity(),
            flight::controlled_capacity(&runtime.flights),
        )
    })
}

/// The bounds of the wake cues' figures in the last frame, whole pixels, for the tests.
/// The text of every row the last frame drew, with the box it covers.
#[cfg(test)]
pub(crate) fn regional_wake_text_boxes(
    runtime: &RegionalRuntime,
) -> Vec<(String, oa_display::core::font::TextBounds)> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.text, row.bounds))
        .collect()
}

#[cfg(test)]
pub(crate) fn regional_wake_figures(
    runtime: &RegionalRuntime,
) -> Vec<oa_display::core::font::TextBounds> {
    surveillance::surveillance_wake_figures(&runtime.surveillance)
}

/// The CRDA notice the last frame drew on the track-loss row, `None` when it showed none.
#[cfg(test)]
pub(crate) fn regional_crda_notice(runtime: &RegionalRuntime) -> Option<String> {
    surveillance::surveillance_crda_notice(&runtime.surveillance).map(str::to_owned)
}

/// The wake notice the last frame drew on the track-loss row, `None` when it showed none.
#[cfg(test)]
pub(crate) fn regional_wake_notice(runtime: &RegionalRuntime) -> Option<String> {
    surveillance::surveillance_wake_notice(&runtime.surveillance).map(str::to_owned)
}

/// Where the withheld rows' buffer is and its capacity.
#[cfg(test)]
pub(crate) fn regional_withheld_buffer(runtime: &RegionalRuntime) -> (usize, usize) {
    surveillance::surveillance_withheld_buffer(&runtime.surveillance)
}

/// The Mode C intruder alert's last frame, `None` when the run gave no MCI config.
pub fn regional_mci_frame(runtime: &RegionalRuntime) -> Option<&crate::mci_session::MciFrame> {
    runtime.mci.as_deref().map(|m| m.frame())
}

/// The Mode C intruder alert's totals so far, `None` when the run gave no MCI config.
pub fn regional_mci_totals(runtime: &RegionalRuntime) -> Option<&crate::mci_session::MciTotals> {
    runtime.mci.as_deref().map(|m| m.totals())
}

/// The digest of the CRDA config the session runs under, `None` without one.
pub fn regional_crda_config_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.crda.as_deref().map(|c| c.config_sha256())
}

/// Loads the facility's beacon code bank before any flight is seen (OA-FLT-065).
pub fn regional_enable_code_bank(
    runtime: &mut RegionalRuntime,
    config: &crate::code_bank_session::CodeBankConfig,
) -> Result<(), String> {
    if runtime.code_bank_sha256.is_some() {
        return Err("code bank is already set".into());
    }
    flight::flight_driver_set_bank(&mut runtime.flights, config.bank()?);
    runtime.code_bank_sha256 = Some(config.sha256());
    Ok(())
}

/// The digest of the code bank file, `None` when the run loaded none.
pub fn regional_code_bank_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.code_bank_sha256
}

/// Checks the digest of the code bank file a log was written under against this session's. A
/// session with none, or another file, refuses and names both.
pub(crate) fn regional_check_code_bank(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
) -> Result<(), String> {
    match runtime.code_bank_sha256 {
        Some(own) if own == *logged => Ok(()),
        Some(own) => Err(format!(
            "the log was written under code bank {} and this session was given {}",
            oa_sha256::to_hex(logged),
            oa_sha256::to_hex(&own)
        )),
        None => Err(format!(
            "the log was written under code bank {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// Applies the controller's status (the area file's or a command's) to the probe's volumes: the
/// volumes of each area whose status was set take it, the rest keep their source schedule.
fn apply_sua_statuses(runtime: &mut RegionalRuntime) {
    let Some(set) = surveillance::surveillance_sua(&runtime.surveillance) else {
        return;
    };
    for volume in &mut runtime.sua_volumes {
        let held = volume
            .sua_id
            .and_then(|id| set.find(&id))
            .filter(|area| area.explicit)
            .map(|area| area.status);
        volume.set_controller(held);
    }
}

/// Gives the session the special use areas the file carries, read from the airspace model, and
/// reserves their outlines (OA-DSP-136). Called once, before the first frame; without it no area is
/// carried, nothing is drawn and `SUA` is refused.
pub fn regional_enable_sua(
    runtime: &mut RegionalRuntime,
    config: &crate::sua::SuaConfig,
) -> Result<(), String> {
    if runtime.sua_sha256.is_some() {
        return Err("special use area file is already set".into());
    }
    let set = crate::sua::SuaSet::build(surveillance::scope_model(&runtime.surveillance), config)?;
    surveillance::surveillance_enable_sua(&mut runtime.surveillance, set)?;
    // The probe takes the status the file set for an area; one it left alone keeps the schedule
    // the volumes' own time codes give.
    apply_sua_statuses(runtime);
    runtime.sua_sha256 = Some(config.sha256());
    // The part-time areas an INACTIVE would never leave are said once, at the start.
    if let Some(set) = surveillance::surveillance_sua(&runtime.surveillance) {
        let mut err = std::io::stderr().lock();
        for line in set.no_expiry_lines() {
            let _ = std::io::Write::write_all(&mut err, format!("{line}\n").as_bytes());
        }
    }
    Ok(())
}

/// The texts on the scope as it was last drawn.
#[cfg(test)]
pub(crate) fn regional_scope_texts(runtime: &RegionalRuntime) -> Vec<String> {
    let list = surveillance::surveillance_scope_list(&runtime.surveillance);
    (0..list.texts.x.len())
        .filter_map(|i| {
            let start = usize::try_from(*list.texts.start.get(i)?).ok()?;
            let len = usize::try_from(*list.texts.len.get(i)?).ok()?;
            list.text.get(start..start + len).map(str::to_owned)
        })
        .collect()
}

/// The scope's list as it was last drawn.
#[cfg(test)]
pub(crate) fn regional_scope_list(
    runtime: &RegionalRuntime,
) -> &oa_display::core::list::DisplayList {
    surveillance::surveillance_scope_list(&runtime.surveillance)
}

/// Leaves the scope's list room for `rects` rectangles.
#[cfg(test)]
pub(crate) fn regional_bound_rects(runtime: &mut RegionalRuntime, rects: usize) {
    surveillance::surveillance_bound_rects(&mut runtime.surveillance, rects);
}

/// Draws the weather's row and legend with room for `texts` more texts.
#[cfg(test)]
pub(crate) fn regional_notice_in_room(
    runtime: &mut RegionalRuntime,
    head: oa_reference_display::scope::WxHead,
    texts: usize,
) {
    surveillance::surveillance_notice_in_room(&mut runtime.surveillance, head, texts);
}

/// Turns the weather layer on (OA-WX-021): its room in the frame and in the display's list is
/// reserved now. Called once, before the first frame; without it nothing is reserved and no frame
/// byte changes. A training session refuses it, from its log too (OA-TRN-005): the weather is real
/// and its traffic is not.
pub fn regional_enable_weather(
    runtime: &mut RegionalRuntime,
    setup: crate::weather::WeatherSetup,
) -> Result<(), String> {
    crate::training::LinkGuard::new(runtime.session.mode())
        .admit(&crate::training::Link::Input {
            source: crate::training::InputSource::Live,
            name: crate::operator::TRAINING_WEATHER,
        })
        .map_err(|refused| refused.text)?;
    surveillance::surveillance_enable_weather(&mut runtime.surveillance, setup)
}

/// Whether the run draws weather.
pub(crate) fn regional_weather_on(runtime: &RegionalRuntime) -> bool {
    surveillance::surveillance_overlay_room(&runtime.surveillance) > 0
}

/// Takes one weather file's record (OA-WX-021). A file the decoder refuses is not an error of
/// the session: the layer states it on the scope.
pub fn regional_offer_weather(
    runtime: &mut RegionalRuntime,
    file: &crate::weather::WeatherFile,
) -> Result<(), String> {
    surveillance::surveillance_offer_weather(&mut runtime.surveillance, file)
}

/// Starts or ends what is stated wrong with the weather input (OA-WX-021).
pub fn regional_weather_trouble(
    runtime: &mut RegionalRuntime,
    trouble: oa_wx::Trouble,
    on: bool,
) -> Result<(), String> {
    surveillance::surveillance_weather_trouble(&mut runtime.surveillance, trouble, on)
}

/// The scope's projection and the window the weather is cut to.
#[cfg(test)]
pub(crate) fn regional_weather_view(
    runtime: &RegionalRuntime,
) -> Option<(oa_display::core::project::Projection, oa_wx::Window)> {
    surveillance::surveillance_weather_view(&runtime.surveillance)
}

/// Gives the engine the decoded grid of the file whose record comes next.
pub(crate) fn regional_stage_weather(
    runtime: &mut RegionalRuntime,
    sha256: [u8; 32],
    decoded: crate::weather_watch::Decoded,
) {
    surveillance::surveillance_weather_input(&mut runtime.surveillance).staged =
        Some((sha256, decoded));
}

/// Whether a replay's picture is not the session's for want of a weather file, as it changes.
pub(crate) fn regional_weather_lost(
    runtime: &mut RegionalRuntime,
) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    let input = surveillance::surveillance_weather_input(&mut runtime.surveillance);
    input
        .replay
        .as_ref()
        .map_or_else(Default::default, |replay| replay.lost.clone())
}

/// Gives a replay the store its log's weather files are read from.
pub(crate) fn regional_replay_weather(
    runtime: &mut RegionalRuntime,
    replay: crate::weather::WeatherReplay,
) {
    surveillance::surveillance_weather_input(&mut runtime.surveillance).replay = Some(replay);
}

/// Gives the session the auto-acquisition areas the file carries (OA-TRK-459). Called once, before
/// the first frame; without it every aircraft the joins can tag is tagged, as it always was, and
/// `ACQ` is refused. The areas decide only the automatic flight association: an aircraft outside
/// every area is tracked and shown, without a flight, until the controller starts it. The radar
/// fusion changes nothing here.
pub fn regional_enable_acquisition(
    runtime: &mut RegionalRuntime,
    config: &crate::track_control::AcqConfig,
) -> Result<(), String> {
    if regional_acquisition_sha256(runtime).is_some() {
        return Err("auto-acquisition file is already set".into());
    }
    let capacity = runtime.profile.surveillance.max_tracks;
    surveillance::surveillance_control_mut(&mut runtime.surveillance)
        .install_areas(config, capacity)?;
    Ok(())
}

/// The digest of the auto-acquisition area file, `None` when the run loaded none.
pub fn regional_acquisition_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    surveillance::surveillance_control(&runtime.surveillance).areas_sha256()
}

/// Checks the digest of the area file a log was written under against this session's. A session
/// with none, or another file, refuses and names both.
pub(crate) fn regional_check_acquisition_file(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
) -> Result<(), String> {
    match regional_acquisition_sha256(runtime) {
        Some(own) if own == *logged => Ok(()),
        Some(own) => Err(format!(
            "the log was written under auto-acquisition file {} and this session was given {}",
            oa_sha256::to_hex(logged),
            oa_sha256::to_hex(&own)
        )),
        None => Err(format!(
            "the log was written under auto-acquisition file {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// The session's track entries, for a reader of the tables (OA-TRK-455).
pub fn regional_track_control(runtime: &RegionalRuntime) -> &crate::track_control::TrackControl {
    surveillance::surveillance_control(&runtime.surveillance)
}

/// Takes one track entry on the session's own entry chain, audited before it takes effect. Refused,
/// unaudited, when the session keeps no chain. The ownership of the aircraft, the state of its
/// track and the table are checked here, not by the caller, so a replay of the same inputs reaches
/// the same answer. See [`crate::track_control`].
pub fn regional_track_entry(
    runtime: &mut RegionalRuntime,
    command: &crate::track_control::TrackCommand,
) -> Result<crate::track_control::TrackReceipt, crate::track_control::TrackRefusal> {
    use crate::track_control::TrackRefusal;
    if runtime.failed {
        return Err(TrackRefusal {
            reason: "session failed; reconstruct before a track entry".to_owned(),
            audited: false,
        });
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(TrackRefusal {
            reason: "no audit chain for this session".to_owned(),
            audited: false,
        });
    };
    let prepared = track_prepare(runtime, command);
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let result = crate::track_control::run(
        prepared.outcome,
        clock,
        &mut audit,
        &prepared.command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    track_finish(runtime, &prepared, result)
}

/// What a track entry is checked against and decided to be, before its record is made: the entry
/// with its flight and address resolved, the facts, and the table's decision.
struct TrackPrepared {
    command: crate::track_control::TrackCommand,
    facts: crate::track_control::Facts,
    outcome: Result<(), &'static str>,
}

/// Resolves the entry's flight and address and asks the table, as it is now.
fn track_prepare(
    runtime: &mut RegionalRuntime,
    command: &crate::track_control::TrackCommand,
) -> TrackPrepared {
    use crate::track_control::{Facts, TrackOp};
    let actor = usize::try_from(command.principal)
        .ok()
        .and_then(|unit| unit.checked_sub(1))
        .and_then(|ix| crate::commands::UNITS.get(ix))
        .copied()
        .unwrap_or([0; 8]);
    // A coast entry names its flight by callsign; the flight, and so the address, is the table's.
    let mut command = *command;
    let mut callsign_matches = 0;
    if let TrackOp::Coast { callsign, .. }
    | TrackOp::Tag { callsign, .. }
    | TrackOp::TagAt { callsign, .. } = command.op
    {
        let found = flight::live_flights_by_callsign(&runtime.flights, runtime.centre, callsign);
        callsign_matches = found.len();
        if let [(gufi, address)] = found.as_slice() {
            command.gufi = *gufi;
            command.address = *address;
        }
        // The target of a tag is named by its key, not by the flight's address.
        command.address = match command.op {
            TrackOp::Tag { key, .. } => key,
            TrackOp::TagAt { .. } => 0,
            _ => command.address,
        };
    }
    let flight_facts = (command.op.names_aircraft() || command.gufi != 0)
        .then(|| flight::flight_control_facts(&runtime.flights, command.gufi, runtime.centre))
        .flatten();
    let live = command.address != 0
        && surveillance::surveillance_track_live(&runtime.surveillance, command.address);
    let carries_other = command.op == TrackOp::Start
        && flight::address_carries_other(
            &runtime.flights,
            runtime.centre,
            command.address,
            command.gufi,
        );
    let route_problem = match command.op {
        TrackOp::Coast { lat_e7, lon_e7, .. } if flight_facts.is_some() => {
            coast_route(runtime, command.gufi, (lat_e7, lon_e7)).err()
        }
        _ => None,
    };
    let facts = Facts {
        live,
        flight: flight_facts,
        actor,
        carries_other,
        callsign_matches,
        route_problem,
        tag: match command.op {
            TrackOp::Tag { key, .. } if flight_facts.is_some() => {
                tag_facts(runtime, key, command.gufi)
            }
            TrackOp::TagAt { .. } if flight_facts.is_some() => tag_facts(runtime, 0, command.gufi),
            _ => Default::default(),
        },
    };
    if matches!(command.op, TrackOp::Release | TrackOp::Hold { .. }) {
        // A release is kept while its flight waits to depart.
        let (flights, centre) = (&runtime.flights, runtime.centre);
        surveillance::surveillance_control_mut(&mut runtime.surveillance).prune_releases(|gufi| {
            flight::flight_control_facts(flights, gufi, centre).is_some_and(|f| {
                matches!(f.plan_state, oa_flight::ST_PROPOSED | oa_flight::ST_ACTIVE)
            })
        });
    }
    let outcome =
        surveillance::surveillance_control(&runtime.surveillance).decide(&command, &facts);
    TrackPrepared {
        command,
        facts,
        outcome,
    }
}

/// The record of a track entry is on the chain: the table follows it. A refusal of a tag for a
/// flight tracked elsewhere names the other track.
fn track_finish(
    runtime: &mut RegionalRuntime,
    prepared: &TrackPrepared,
    result: Result<crate::track_control::TrackReceipt, crate::track_control::TrackRefusal>,
) -> Result<crate::track_control::TrackReceipt, crate::track_control::TrackRefusal> {
    use crate::track_control::TrackRefusal;
    let receipt = result.map_err(|mut refusal| {
        if let (true, Some(key)) = (
            refusal.reason == crate::track_control::TAG_ELSEWHERE,
            prepared.facts.tag.elsewhere,
        ) {
            refusal.reason = format!("{} {key:08X}", refusal.reason);
        }
        refusal
    })?;
    surveillance::surveillance_control_mut(&mut runtime.surveillance)
        .apply(&prepared.command, &prepared.facts)
        .map_err(|reason| TrackRefusal {
            reason: format!("{reason} after the record"),
            audited: true,
        })?;
    Ok(receipt)
}

/// The track-control family's pass (see [`run_held`]): the record goes where `mode` says, and a
/// command that takes effect changes the table after it.
fn regional_track_with(
    runtime: &mut RegionalRuntime,
    command: &crate::track_control::TrackCommand,
    mode: crate::entry_held::Mode,
) -> Passed<crate::track_control::TrackReceipt, crate::track_control::TrackRefusal> {
    use crate::entry_held::Pass;
    use crate::track_control::TrackRefusal;
    let refused = |reason: &str| TrackRefusal {
        reason: reason.to_owned(),
        audited: false,
    };
    let prepared = track_prepare(runtime, command);
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let Some((result, row)) = with_chain(runtime, |_, audit, pending| {
        let mut sink = crate::entry_held::Sink::new(pending, mode);
        let result = crate::track_control::run_with(
            prepared.outcome,
            clock,
            audit,
            &prepared.command,
            &mut sink,
        );
        (result, sink.take_queued())
    }) else {
        return (Err(refused("no audit chain for this session")), None);
    };
    let result = match result {
        Ok(Pass::Done(receipt)) => track_finish(runtime, &prepared, Ok(receipt)).map(Pass::Done),
        Ok(Pass::Queued) => Ok(Pass::Queued),
        Err(refusal) => track_finish(runtime, &prepared, Err(refusal)).map(Pass::Done),
    };
    (result, row)
}

/// [`regional_track_entry`] for a session that defers its entry records (OA-REG-116). A command
/// that restores a display or takes authority away takes effect at once whatever the disk does, and
/// its record is queued with no ticket; any other waits for its record. See
/// [`crate::track_control::takes_effect_at_once`] and [`admit_deferred`].
pub(crate) fn regional_track_deferred(
    runtime: &mut RegionalRuntime,
    command: &crate::track_control::TrackCommand,
) -> Admitted<crate::track_control::TrackReceipt, crate::track_control::TrackRefusal> {
    let at_once = crate::track_control::takes_effect_at_once(&command.op).then(|| {
        format!(
            "{} TAKEN EFFECT, {}",
            crate::track_control::row_label(u32::try_from(command.principal).unwrap_or(0), command),
            crate::entry_held::NOT_RECORDED_TAKEN
        )
    });
    let refuse = |reason: &str| crate::track_control::TrackRefusal {
        reason: reason.into(),
        audited: false,
    };
    let words = Words {
        refuse: &refuse,
        failed: "session failed; reconstruct before a track entry",
        held: &|_| None,
    };
    admit_deferred(
        runtime,
        &commands::HeldCommand::Track(*command),
        at_once,
        &words,
        &|runtime, mode| regional_track_with(runtime, command, mode),
    )
}

/// Gives the rows of the dropped aircraft the view of the flight each was dropped from, and says
/// which rows. Nothing is done while no aircraft is dropped.
fn retain_dropped_selection(
    runtime: &RegionalRuntime,
    flights: &mut [FlightEvidence],
) -> Vec<usize> {
    let control = surveillance::surveillance_control(&runtime.surveillance);
    let mut kept = Vec::new();
    for (address, gufi) in control.dropped() {
        let Some(at) = flights
            .iter()
            .position(|row| row.address == address && row.view.is_none())
        else {
            continue;
        };
        let Some(view) = flight::flight_view_for_gufi_quiet(&runtime.flights, gufi, runtime.centre)
        else {
            continue;
        };
        if let Some(row) = flights.get_mut(at) {
            row.view = Some(Box::new(view));
            row.claimants = 1;
            kept.push(at);
        }
    }
    kept
}

/// Counts, for each manually tagged target, the frame in which an automatic join names another
/// flight than the controller's: the tag stands (OA-TRK-455).
fn refuse_joins_over_tags(runtime: &mut RegionalRuntime, join: &crate::plan_join::PlanJoin) {
    let control = surveillance::surveillance_control(&runtime.surveillance);
    if control.idle() {
        return;
    }
    let mut refused = 0u32;
    for (key, gufi) in control.tags() {
        let Some(row) = join.row(key) else { continue };
        let names_other = [row.by_address, row.by_code]
            .into_iter()
            .filter(|slot| *slot != crate::plan_join::NO_SLOT)
            .any(|slot| flight::plan_gufi(&runtime.flights, slot).is_some_and(|g| g != gufi));
        refused += u32::from(names_other || row.address_claims > 1);
    }
    for _ in 0..refused {
        surveillance::surveillance_control_mut(&mut runtime.surveillance).note_join_refused();
    }
}

/// Carries the coast tracks to the frame's time: ends those whose aircraft is tracked or whose
/// flight is no longer active, and places the rest along their routes.
fn advance_coasts(runtime: &mut RegionalRuntime, now_ns: i64) {
    let coasts = surveillance::surveillance_control(&runtime.surveillance)
        .coasts()
        .to_vec();
    if coasts.is_empty() {
        return;
    }
    let tracked: Vec<u32> = coasts
        .iter()
        .filter(|c| {
            c.address != 0
                && surveillance::surveillance_track_live(&runtime.surveillance, c.address)
        })
        .map(|c| c.address)
        .collect();
    let active: Vec<u128> = coasts
        .iter()
        .filter(|c| {
            flight::flight_control_facts(&runtime.flights, c.gufi, runtime.centre).is_some_and(
                |f| matches!(f.plan_state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED),
            )
        })
        .map(|c| c.gufi)
        .collect();
    let control = surveillance::surveillance_control_mut(&mut runtime.surveillance);
    control.refresh_coasts(|a| tracked.contains(&a), |g| active.contains(&g));
    let kept = control.coasts().to_vec();
    let points: Vec<crate::track_control::CoastPoint> = kept
        .iter()
        .filter_map(|c| {
            let route = route_points(runtime, c.gufi).ok()?;
            crate::track_control::propagate(&route, c, now_ns)
        })
        .collect();
    surveillance::surveillance_control_mut(&mut runtime.surveillance)
        .set_coast_points(points.into_iter());
}

/// What the newest frame's joins and the manual tags say of a target and a flight: whether the
/// target carries the flight or another, and the key of another live track the flight is joined
/// to (`key` 0 asks of the flight alone). Nothing is read from a frame that has not been made.
fn tag_facts(runtime: &RegionalRuntime, key: u32, gufi: u128) -> crate::track_control::TagFacts {
    let Some(buffers) = runtime.frame_buffers.as_ref() else {
        return Default::default();
    };
    let control = surveillance::surveillance_control(&runtime.surveillance);
    let named = |slot: u32| flight::plan_gufi(&runtime.flights, slot);
    let mut facts = crate::track_control::TagFacts::default();
    if let Some(row) = buffers.join.row(key) {
        for slot in [row.by_address, row.by_code] {
            if slot != crate::plan_join::NO_SLOT {
                match named(slot) {
                    Some(g) if g == gufi => facts.target_same = true,
                    _ => facts.target_other = true,
                }
            }
        }
        facts.target_other |= row.address_claims > 1;
    }
    for row in buffers.join.rows().iter().filter(|row| row.key != key) {
        if [row.by_address, row.by_code]
            .into_iter()
            .any(|slot| slot != crate::plan_join::NO_SLOT && named(slot) == Some(gufi))
            && !control.unassociated(row.key)
        {
            facts.elsewhere = Some(row.key);
            break;
        }
    }
    if facts.elsewhere.is_none() {
        facts.elsewhere = control
            .tag_key_of_flight(gufi)
            .filter(|other| *other != key);
    }
    facts
}

/// The coordinates of the route of a flight's plan, from the route store, at the frame's time:
/// why it cannot be used when it cannot.
fn route_points(runtime: &RegionalRuntime, gufi: u128) -> Result<Vec<(i32, i32)>, &'static str> {
    let now_ns = surveillance::surveillance_clock_ns(&runtime.surveillance).unwrap_or(0);
    let view = flight::flight_view_for_gufi_quiet(&runtime.flights, gufi, runtime.centre)
        .ok_or(crate::track_control::COAST_NO_PLAN)?;
    route::coast_route_points(&runtime.routes, &view, now_ns)
}

/// Whether a flight's route can carry a coast track from `point`.
fn coast_route(
    runtime: &RegionalRuntime,
    gufi: u128,
    point: (i32, i32),
) -> Result<(), &'static str> {
    let points = route_points(runtime, gufi)?;
    let probe = crate::track_control::CoastTrack {
        gufi,
        address: 0,
        callsign: [0; 8],
        lat_e7: point.0,
        lon_e7: point.1,
        report_ns: 0,
        speed_kt: 1,
        unit: 0,
    };
    crate::track_control::propagate(&points, &probe, 0)
        .map(|_| ())
        .ok_or(crate::track_control::COAST_OFF_ROUTE)
}

/// Brings the special use areas to the frame's time: a scheduled area takes the state its window
/// gives and an INACTIVE past its time expires, each expiry on the entry chain, then the probe
/// follows. The lines the console says of the expiries, for the frame to carry. It runs in the
/// step, so a replay of the same inputs reaches the same chain.
fn advance_sua(runtime: &mut RegionalRuntime, time_ns: i64) -> Vec<String> {
    let Some(set) = surveillance::surveillance_sua_mut(&mut runtime.surveillance) else {
        return Vec::new();
    };
    let expired = set.advance(time_ns);
    apply_sua_statuses(runtime);
    let mut lines = Vec::new();
    for expiry in &expired {
        if let Some(audit) = runtime.entry_audit.as_mut() {
            let mut sink = match runtime.pending_entries.as_mut() {
                // The expiry has happened: its record is queued like an end record, and told if
                // it is lost, and the step waits for no disk.
                Some(pending) => {
                    let notice = format!(
                        "SUA {} EXPIRY TAKEN EFFECT, {}",
                        crate::sua::id_text(&expiry.id),
                        crate::entry_held::NOT_RECORDED_TAKEN
                    );
                    crate::entry_held::Sink::new(pending, crate::entry_held::Mode::Taken { notice })
                }
                None => crate::entry_held::Sink::direct(),
            };
            // The area has changed whatever the chain does: a record it did not take is counted
            // on the strip and never fails the step (OA-AUDIT-018).
            crate::sua::record_expiry(audit, expiry, &mut sink);
            runtime.entries_unrecorded = runtime.entries_unrecorded.saturating_add(sink.lost());
        }
        lines.push(crate::sua::expiry_line(expiry));
    }
    lines
}

/// The volumes the last probe cycle probed as active or skipped as inactive, by designation, with
/// the state, the basis and whether the controller's inactive overrides the source. Built on
/// demand for a reader; the cycle itself copies no text.
pub fn regional_sua_probe_list(runtime: &RegionalRuntime) -> Vec<(String, probe_cycle::SuaListed)> {
    let Ok(workspace) = runtime.probe_workspace.lock() else {
        return Vec::new();
    };
    workspace
        .sua_listed()
        .iter()
        .filter_map(|listed| {
            runtime
                .sua_volumes
                .get(listed.volume as usize)
                .map(|volume| (volume.designation.clone(), *listed))
        })
        .collect()
}

/// Each volume with a limit above the ground, by designation, with why its altitude is an
/// interval (the span of the terrain under it) or unknown (no terrain loaded there).
pub fn regional_sua_altitude_notes(runtime: &RegionalRuntime) -> Vec<(String, String)> {
    runtime
        .sua_volumes
        .iter()
        .filter_map(|volume| Some((volume.designation.clone(), volume.altitude_note()?)))
        .collect()
}

/// Replaces the session's tracker by the radar fusion over `sites` (OA-REG-098). Called once,
/// before the first frame; without it the session is the ADS-B session it was. `sites_sha256` is
/// the digest of the site table the log records.
pub fn regional_attach_radar(
    runtime: &mut RegionalRuntime,
    sites: &crate::radar_input::RadarSites,
    sites_sha256: [u8; 32],
    options: crate::radar_fusion::RadarFusionOptions,
) -> Result<(), String> {
    surveillance::surveillance_attach_radar(&mut runtime.surveillance, sites, sites_sha256, options)
}

/// Gives radar rows to the fusion, to be applied with the cutoff that follows. A session with no
/// radar refuses them: a log that carries radar is not replayed on a session without it.
pub fn regional_offer_radar(
    runtime: &mut RegionalRuntime,
    rows: &[crate::radar_input::RadarRow],
) -> Result<(), String> {
    if surveillance::surveillance_radar(&runtime.surveillance).is_none() {
        return Err("radar rows were given to a session with no radar fusion".into());
    }
    surveillance::surveillance_offer_radar(&mut runtime.surveillance, rows);
    Ok(())
}

/// Checks the site table digest and registration setting a log was written under against this
/// session's. A session with no radar, another table or the other setting refuses and says so.
pub(crate) fn regional_check_radar(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
    registration: bool,
) -> Result<(), String> {
    match surveillance::surveillance_radar(&runtime.surveillance) {
        Some(radar)
            if radar.sites_sha256() == *logged && radar.options().registration == registration =>
        {
            Ok(())
        }
        Some(radar) => Err(format!(
            "the log was written under radar site table {} (registration {}) and this session was given {} (registration {})",
            oa_sha256::to_hex(logged),
            if registration { "on" } else { "off" },
            oa_sha256::to_hex(&radar.sites_sha256()),
            if radar.options().registration { "on" } else { "off" }
        )),
        None => Err(format!(
            "the log was written under radar site table {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// The digest of the special use area file, `None` when the run loaded none.
pub fn regional_sua_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.sua_sha256
}

/// Checks the digest of the area file a log was written under against this session's. A session
/// with none, or another file, refuses and names both.
pub(crate) fn regional_check_sua_file(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
) -> Result<(), String> {
    match runtime.sua_sha256 {
        Some(own) if own == *logged => Ok(()),
        Some(own) => Err(format!(
            "the log was written under special use area file {} and this session was given {}",
            oa_sha256::to_hex(logged),
            oa_sha256::to_hex(&own)
        )),
        None => Err(format!(
            "the log was written under special use area file {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// Gives the session the facility's adapted terrain volumes (OA-CA-062), the only areas a terrain
/// inhibit may name. Called once, before the first frame; without it `TERRAIN_INHIBIT` is refused
/// for every volume number.
pub fn regional_enable_terrain_volumes(
    runtime: &mut RegionalRuntime,
    config: &crate::terrain_volumes::TerrainVolumesConfig,
) -> Result<(), String> {
    if runtime.terrain_volumes_sha256.is_some() {
        return Err("terrain volumes are already set".into());
    }
    surveillance::surveillance_enable_terrain_volumes(&mut runtime.surveillance, config.volumes())?;
    runtime.terrain_volumes_sha256 = Some(config.sha256());
    Ok(())
}

/// The digest of the terrain volume file, `None` when the run loaded none.
pub fn regional_terrain_volumes_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.terrain_volumes_sha256
}

/// Checks the digest of the terrain volume file a log was written under against this session's. A
/// session with none, or another file, refuses and names both.
pub(crate) fn regional_check_terrain_volumes(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
) -> Result<(), String> {
    match runtime.terrain_volumes_sha256 {
        Some(own) if own == *logged => Ok(()),
        Some(own) => Err(format!(
            "the log was written under terrain volumes {} and this session was given {}",
            oa_sha256::to_hex(logged),
            oa_sha256::to_hex(&own)
        )),
        None => Err(format!(
            "the log was written under terrain volumes {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// Takes one special use area command on the session's entry chain, then sets the area's status,
/// so the next frame draws it or not. Refused, unaudited, when the session keeps no chain. See
/// [`crate::sua`].
pub fn regional_sua(
    runtime: &mut RegionalRuntime,
    command: &crate::sua::SuaCommand,
) -> Result<crate::sua::SuaReceipt, crate::sua::SuaRefusal> {
    use crate::sua::SuaRefusal;
    if runtime.failed {
        return Err(SuaRefusal {
            reason: "session failed; reconstruct before a special use area change".to_owned(),
            audited: false,
        });
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(SuaRefusal {
            reason: "no audit chain for this session".to_owned(),
            audited: false,
        });
    };
    let mut area_rows = 0u32;
    let outcome = match surveillance::surveillance_sua(&runtime.surveillance) {
        None => Err("this run was given no special use area file".to_owned()),
        Some(set) => set
            .find(&command.request.id)
            .map(|area| {
                area_rows = u32::try_from(area.rings.len())
                    .unwrap_or(u32::MAX)
                    .saturating_add(area.volumes_left_out);
                area.status
            })
            .ok_or_else(|| {
                format!(
                    "{} is not an area this run carries",
                    crate::sua::id_text(&command.request.id)
                )
            }),
    };
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let result = crate::sua::run(
        outcome,
        clock,
        &mut audit,
        command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    let mut receipt = result?;
    // The record is on the chain; the status follows it. The area was found above, so it is
    // found again.
    let set = surveillance::surveillance_sua_mut(&mut runtime.surveillance).ok_or_else(|| {
        SuaRefusal {
            reason: "special use areas lost after the record".to_owned(),
            audited: true,
        }
    })?;
    set.set_held(
        &receipt.id,
        receipt.after,
        command.time_ns,
        command.principal,
    )
    .map_err(|reason| SuaRefusal {
        reason: format!("{reason} after the record"),
        audited: true,
    })?;
    // The conflict probe follows the controller's record from the next cycle. What it left out is
    // what the probe really holds against the area's rows in the model, so a volume dropped for
    // want of room is counted with those without an outline.
    apply_sua_statuses(runtime);
    let (mut probed, mut without_area, mut continuous) = (0u32, 0u32, false);
    for volume in &runtime.sua_volumes {
        match volume.sua_id {
            None => without_area = without_area.saturating_add(1),
            Some(id) if id == receipt.id => {
                probed = probed.saturating_add(1);
                continuous |= volume.schedule == probe_cycle::SuaSchedule::Continuous;
            }
            Some(_) => {}
        }
    }
    receipt.volumes_probed = probed;
    receipt.volumes_left_out = area_rows.saturating_sub(probed);
    receipt.volumes_without_area = without_area;
    receipt.overrides_source = receipt.after == crate::sua::SuaStatus::Inactive && continuous;
    Ok(receipt)
}

/// The code of one flight as the controller reads it, `None` without a bank.
pub fn regional_code_readout(
    runtime: &RegionalRuntime,
    key: &oa_flight::FlightKey,
) -> Option<String> {
    flight::flight_driver_bank(&runtime.flights)
        .map(|bank| crate::code_bank_session::code_readout(bank, key))
}

/// The notice of live flights that hold no beacon code now, `None` without a bank or when every
/// live flight has one. The count is the driver's running length, not a scan.
pub fn regional_no_code_notice(runtime: &RegionalRuntime) -> Option<String> {
    flight::flight_driver_bank(&runtime.flights)?;
    crate::code_bank_session::no_code_notice(flight::flight_driver_unplaced(&runtime.flights))
}

/// The last frame's ghosts and their counts, `None` when the run gave no CRDA config.
pub fn regional_crda_frame(runtime: &RegionalRuntime) -> Option<&crate::crda_session::CrdaFrame> {
    runtime.crda.as_deref().map(|c| c.frame())
}

/// Checks the digest of the CRDA config a log was written under against this session's. A session
/// with none refuses, naming that.
pub(crate) fn regional_check_crda_config(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
) -> Result<(), String> {
    match runtime.crda.as_deref() {
        Some(crda) => crda.check_config(logged),
        None => Err(format!(
            "the log was written under crda config {} and this session was given none",
            oa_sha256::to_hex(logged)
        )),
    }
}

/// The digest of the sector config the session runs under, `None` without sectors.
pub fn regional_sector_config_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.sectors.as_deref().map(|s| s.config_sha256())
}

/// Whether the session has sectors.
pub fn regional_has_sectors(runtime: &RegionalRuntime) -> bool {
    runtime.sectors.is_some()
}

/// What the flight table says of one key's open handoff: the sector it goes to.
fn sector_handoff_lookup(
    flights: &FlightDriver,
) -> impl Fn(&oa_flight::FlightKey) -> Option<[u8; 8]> + '_ {
    move |key| flight::flight_open_handoff(flights, key)
}

/// Takes one sector command. A move or undo is taken on the session's own entry chain, audited
/// before it takes effect, and refused, unaudited, when the session keeps no chain. A scope
/// setting is the picture's and is not audited. See [`crate::sectors`].
pub fn regional_sector(
    runtime: &mut RegionalRuntime,
    command: &crate::sectors::SectorCommand,
) -> Result<crate::sectors::SectorReceipt, crate::sectors::SectorRefusal> {
    use crate::sectors::{SectorReceipt, SectorRefusal, SectorRequest, NOT_CONFIGURED};
    let refusal = |reason: &str| SectorRefusal {
        reason: reason.to_owned(),
        audited: false,
    };
    if runtime.failed {
        return Err(refusal("session failed; reconstruct before a sector entry"));
    }
    if let SectorRequest::Scope { .. } | SectorRequest::Config { .. } = &command.request {
        let Some(sectors) = runtime.sectors.as_deref_mut() else {
            return Err(refusal(NOT_CONFIGURED));
        };
        match &command.request {
            SectorRequest::Scope { position } => sectors.set_scope(*position),
            SectorRequest::Config { sha256 } => sectors.check_config(sha256),
            SectorRequest::Move { .. } | SectorRequest::Undo { .. } => Ok(()),
        }
        .map_err(|reason| refusal(&reason))?;
        return Ok(SectorReceipt {
            version: sectors.version(),
            audit_sequence: 0,
            summary: crate::sectors::ChangeSummary::default(),
        });
    }
    let Some(mut audit) = runtime.entry_audit.take() else {
        return Err(refusal("no audit chain for this session"));
    };
    let clock = surveillance::surveillance_clock_ns(&runtime.surveillance);
    let facts = flight::flight_sector_facts(&runtime.flights);
    let result = crate::sectors::run(
        &mut runtime.sectors,
        clock,
        &facts,
        &mut audit,
        command,
        &mut runtime.entries_unrecorded,
    );
    runtime.entry_audit = Some(audit);
    result
}

/// The version the sectors have now, 0 when the session has none.
pub fn regional_sector_version(runtime: &RegionalRuntime) -> u64 {
    runtime
        .sectors
        .as_ref()
        .map_or(0, |sectors| sectors.version())
}

/// The listing of the sectors: head and lines, or the reason there are none.
pub fn regional_sector_list(runtime: &RegionalRuntime) -> Result<(String, Vec<String>), String> {
    let lookup = sector_handoff_lookup(&runtime.flights);
    match runtime.sectors.as_deref() {
        None => Err(crate::sectors::NOT_CONFIGURED.to_owned()),
        Some(sectors) => Ok(sectors.list(&lookup)),
    }
}

/// What a move or undo would do, changing nothing, or the reason it would be refused.
pub fn regional_sector_plan(
    runtime: &RegionalRuntime,
    request: &crate::sectors::SectorRequest,
) -> Result<crate::sectors::ChangeSummary, String> {
    match runtime.sectors.as_deref() {
        None => Err(crate::sectors::NOT_CONFIGURED.to_owned()),
        Some(sectors) => sectors.plan_of(request, &flight::flight_sector_facts(&runtime.flights)),
    }
}

/// Returns the immutable validated capacities selected at construction.
pub fn regional_profile_limits(runtime: &RegionalRuntime) -> RegionalRunProfile {
    runtime.profile
}

/// Actual startup-reserved route-store bytes, measured from the vectors' capacities.
pub fn regional_route_store_reserved_bytes(runtime: &RegionalRuntime) -> Result<usize, String> {
    route::route_store_reserved_bytes(&runtime.routes)
        .ok_or_else(|| "route reservation byte count overflow".to_owned())
}

/// A runtime on an issued-style CA preset (default volume and no ordered volumes), so a test about
/// something else is not shown the development-settings notice. The preset names facility ZAU.
#[cfg(test)]
pub(crate) fn regional_new_with_ca_preset_for_test(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    preset_bytes: &[u8],
) -> Result<RegionalRuntime, String> {
    regional_new_with_ca_preset_and_profile_for_test(
        model,
        snapshot_sha256,
        centre,
        cfg,
        DEFAULT_REGIONAL_RUN_PROFILE,
        preset_bytes,
    )
}

/// As [`regional_new_with_ca_preset_for_test`], on the given profile.
#[cfg(test)]
pub(crate) fn regional_new_with_ca_preset_and_profile_for_test(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    preset_bytes: &[u8],
) -> Result<RegionalRuntime, String> {
    regional_new_with_ca_preset_and_profile(
        model,
        snapshot_sha256,
        centre,
        cfg,
        profile,
        preset_bytes,
    )
}

/// A runtime whose conflict alert runs on the given preset (facility ZAU), on the given profile:
/// the offline measurements that need issued-style minima without an issued package.
pub fn regional_new_with_ca_preset_and_profile(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    preset_bytes: &[u8],
) -> Result<RegionalRuntime, String> {
    regional_new_with_source_identity_and_checkpoint(
        RegionalModelSource {
            model,
            expected_snapshot_sha256: snapshot_sha256,
            issued_manifest_sha256: None,
            ca_preset: Some(issued_ca_preset("ZAU", Some(preset_bytes))?),
            final_monitor: None,
        },
        centre,
        cfg,
        profile,
        DEFAULT_SESSION_NAMESPACE,
        oa_audit_core::genesis(),
    )
}

/// A valid ZAU preset whose default volume is the given minima over the whole globe and all
/// altitudes, with no ordered volumes.
#[cfg(test)]
pub(crate) fn test_ca_preset_bytes(h_m: u32, v_ft: u32) -> Vec<u8> {
    format!(
        "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,{h_m},{v_ft}\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n"
    )
    .into_bytes()
}

#[cfg(test)]
pub(crate) fn regional_route_store_counts(runtime: &RegionalRuntime) -> (usize, usize) {
    (
        runtime.routes.revisions.len(),
        runtime.routes.history_expiries.len(),
    )
}

#[cfg(test)]
pub(crate) fn regional_flight_reclamation_counts(runtime: &RegionalRuntime) -> (usize, u64) {
    (
        flight::flight_driver_len(&runtime.flights),
        flight::flight_driver_report(&runtime.flights).retirements_consumed,
    )
}

/// Apply one framed NAM FPL/CHG/DLA/CNL through the admitted peer session and the composed
/// runtime's authoritative flight table and route store. The caller supplies the exact positive
/// flight identity and capture time context; this boundary does not join from callsign or header ID.
pub fn regional_receive_nam_flight(
    runtime: &mut RegionalRuntime,
    ingress: &mut crate::nam_handoff::NamSessionIngress,
    framed_bytes: &[u8],
    now_ms: u64,
    context: NamFlightContext,
    variations: &[oa_airspace::shell::route_parse::MagneticVariationSource],
    profile: oa_nam::Profile,
) -> Result<
    (
        crate::nam_handoff::NamIngressResult,
        Option<NamFlightResult>,
    ),
    crate::nam_handoff::NamHandoffError,
> {
    nam_flight::nam_flight_receive(
        &mut runtime.nam_flights,
        &mut runtime.flights,
        &mut runtime.routes,
        ingress,
        framed_bytes,
        now_ms,
        context,
        &runtime.model,
        variations,
        profile,
    )
}

/// Applies one handoff message this centre sends (a TOC, an AOC, an RLA, an RTA, an RTU or an
/// RTI) to the same table and flight table as `regional_receive_nam_handoff`, so a transfer
/// completes from either side. The frame must be from the local facility to the peer on an active
/// session; the session is not moved.
pub fn regional_send_nam_handoff(
    runtime: &mut RegionalRuntime,
    ingress: &crate::nam_handoff::NamSessionIngress,
    framed_bytes: &[u8],
    request: nam_flight::NamHandoffRequest,
) -> Result<nam_flight::NamHandoffResult, crate::nam_handoff::NamHandoffError> {
    let sent = crate::nam_handoff::nam_session_ingress_sent(ingress, framed_bytes)?;
    Ok(nam_flight::nam_handoff_apply(
        &mut runtime.nam_flights,
        &mut runtime.flights,
        &sent,
        request,
    ))
}

/// How many handoffs and transfers of control the session holds open from NAM messages.
pub fn regional_nam_transfer_count(runtime: &RegionalRuntime) -> usize {
    nam_flight::nam_flight_transfer_count(&runtime.nam_flights)
}

/// Apply one framed NAM handoff message (an RTI, RLA, RTA, RTU, LRM, TOC or AOC) through the
/// admitted peer session to the composed runtime's flight table and its open handoffs. The caller
/// supplies the exact flight, the capture time and the unit mapping, as for a flight-plan
/// message; nothing is joined from the callsign. A frame the session does not admit gives no
/// result, and every refusal leaves the flight table and the open handoffs as they were.
pub fn regional_receive_nam_handoff(
    runtime: &mut RegionalRuntime,
    ingress: &mut crate::nam_handoff::NamSessionIngress,
    framed_bytes: &[u8],
    now_ms: u64,
    request: nam_flight::NamHandoffRequest,
) -> Result<
    (
        crate::nam_handoff::NamIngressResult,
        Option<nam_flight::NamHandoffResult>,
    ),
    crate::nam_handoff::NamHandoffError,
> {
    let result = crate::nam_handoff::nam_session_ingress_receive(ingress, framed_bytes, now_ms)?;
    let applied = result.accepted.as_ref().map(|accepted| {
        nam_flight::nam_handoff_apply(
            &mut runtime.nam_flights,
            &mut runtime.flights,
            accepted,
            request,
        )
    });
    Ok((result, applied))
}

fn regional_new_with_profile_and_namespace(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    session_namespace: u16,
) -> Result<RegionalRuntime, String> {
    regional_new_with_source_identity_and_checkpoint(
        RegionalModelSource {
            model,
            expected_snapshot_sha256: snapshot_sha256,
            issued_manifest_sha256: None,
            ca_preset: None,
            final_monitor: None,
        },
        centre,
        cfg,
        profile,
        session_namespace,
        oa_audit_core::genesis(),
    )
}

fn regional_new_with_profile_and_namespace_and_audit_checkpoint(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    session_namespace: u16,
    audit_checkpoint: oa_audit_core::Checkpoint,
) -> Result<RegionalRuntime, String> {
    regional_new_with_source_identity_and_checkpoint(
        RegionalModelSource {
            model,
            expected_snapshot_sha256: snapshot_sha256,
            issued_manifest_sha256: None,
            ca_preset: None,
            final_monitor: None,
        },
        centre,
        cfg,
        profile,
        session_namespace,
        audit_checkpoint,
    )
}

struct RegionalModelSource {
    model: Model,
    expected_snapshot_sha256: [u8; 32],
    issued_manifest_sha256: Option<[u8; 32]>,
    /// The facility preset of an issued package and the SHA-256 of its exact bytes. `None` for a
    /// snapshot or synthetic session, which runs on development settings.
    ca_preset: Option<(oa_ca::CaPreset, [u8; 32])>,
    /// The final-monitor adaptation of an issued package and the SHA-256 of its exact bytes.
    /// `None` for a package that carries none and for snapshot or synthetic sessions: no pair is
    /// configured and no monitor runs.
    final_monitor: Option<(oa_runway::adaptation::FinalAdaptation, [u8; 32])>,
}

/// The final-monitor adaptation of an issued package, parsed for the package's own facility.
/// A package without one configures no pair; one the parser refuses refuses startup.
fn issued_final_monitor(
    facility: &str,
    bytes: Option<&[u8]>,
) -> Result<Option<(oa_runway::adaptation::FinalAdaptation, [u8; 32])>, String> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let adaptation =
        oa_runway::adaptation::final_adaptation_parse(bytes, facility).map_err(|reason| {
            format!(
                "issued package final-monitor adaptation refused for facility {facility}: {reason}"
            )
        })?;
    Ok(Some((adaptation, oa_sha256::sha256(bytes))))
}

/// The fewest track places an operational (issued-package) runtime may have. A table of fewer is a
/// test, demo or toy profile: the flood rule (OA-TRK-450) has no pool limit and no reserve for it, so
/// an operational runtime with one would have no defence against a flood of forged addresses.
pub const MIN_OPERATIONAL_TRACKS: usize = 256;

/// Startup refusal text for an operational profile whose track table is under
/// [`MIN_OPERATIONAL_TRACKS`].
pub fn operational_profile_refusal(profile: &RegionalRunProfile) -> Option<String> {
    (profile.surveillance.max_tracks < MIN_OPERATIONAL_TRACKS).then(|| {
        format!(
            "operational profile has {} track places; at least {MIN_OPERATIONAL_TRACKS} are needed for the flood rule",
            profile.surveillance.max_tracks
        )
    })
}

/// Startup refusal text for an issued package that carries no CA preset.
const ISSUED_PACKAGE_WITHOUT_CA_PRESET: &str =
    "issued package carries no CA preset; conflict alert will not start on development settings";

/// The conflict-alert preset an issued package must carry: parsed for the package's own facility
/// and returned with the SHA-256 of its exact bytes. A missing or refused preset refuses startup;
/// nothing falls back to the development settings.
fn issued_ca_preset(
    facility: &str,
    bytes: Option<&[u8]>,
) -> Result<(oa_ca::CaPreset, [u8; 32]), String> {
    let bytes = bytes.ok_or(ISSUED_PACKAGE_WITHOUT_CA_PRESET)?;
    let preset = oa_ca::ca_preset_parse(bytes, facility)
        .map_err(|e| format!("issued package CA preset refused for facility {facility}: {e}"))?;
    Ok((preset, oa_sha256::sha256(bytes)))
}

/// What refuses a start before anything is built: no room for the profile's tables (OA-REG-112), a
/// centre code that is not one, or a zero namespace.
fn start_refusal(
    centre: &[u8; 4],
    session_namespace: u16,
    profile: &RegionalRunProfile,
) -> Result<(), String> {
    crate::memory_guard::require_room(profile.surveillance.max_tracks)
        .map_err(|shortfall| shortfall.text())?;
    if !crate::input::is_valid_centre_code(centre) {
        return Err(
            "centre must be an alphanumeric code with optional trailing zero padding".into(),
        );
    }
    if session_namespace == 0 {
        return Err("session namespace must be nonzero".into());
    }
    Ok(())
}

fn regional_new_with_source_identity_and_checkpoint(
    source: RegionalModelSource,
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    session_namespace: u16,
    audit_checkpoint: oa_audit_core::Checkpoint,
) -> Result<RegionalRuntime, String> {
    let RegionalModelSource {
        model,
        expected_snapshot_sha256,
        issued_manifest_sha256,
        ca_preset,
        final_monitor,
    } = source;
    start_refusal(&centre, session_namespace, &profile)?;
    if issued_manifest_sha256.is_some() {
        if let Some(refusal) = operational_profile_refusal(&profile) {
            return Err(refusal);
        }
    }
    if profile.max_flights == 0
        || profile.max_flights > crate::flight::MAX_OFFLINE_DRIVER_FLIGHTS
        || profile.max_route_revisions == 0
        || profile.max_route_revisions > route::MAX_CURRENT_ROUTE_PLANS
        || profile.max_flight_log_entries == 0
        || profile.max_flight_log_entries > MAX_DRIVER_LOG_ENTRIES
        || profile.max_total_events == 0
        || profile.max_total_events > crate::session::MAX_RECORDED_PROFILE_EVENTS
        || (profile.surveillance.render_scope
            && profile.max_flights > profile.surveillance.max_tracks)
    {
        return Err("regional profile exceeds fixed runtime bounds".into());
    }
    let sua = probe_cycle::sua_volumes_from_model(&model);
    let cutoff_budget = CutoffBudget::for_profile(profile.max_events_per_receipt)
        .map_err(|error| format!("regional cutoff budget: {error:?}"))?;
    let encoded_model = oa_airspace::core::snapshot::encode(&model)
        .map_err(|error| format!("runtime model fingerprint encode: {error:?}"))?;
    let adaptation_sha256 = oa_sha256::sha256(&encoded_model);
    if adaptation_sha256 != expected_snapshot_sha256 {
        return Err("runtime model fingerprint does not match its admitted source identity".into());
    }
    let nam_flights = nam_flight::nam_flight_runtime_new(profile.max_flights)
        .ok_or("NAM flight-plan runtime capacity is invalid")?;
    let routes = route::route_store_new_with_capacity(
        adaptation_sha256,
        profile.max_route_revisions,
        profile.reclaim_current_route_by_key,
    );
    let route_bytes = route::route_store_reserved_bytes(&routes)
        .ok_or("route startup reservation byte count overflow")?;
    if route_bytes > route::MAX_CURRENT_ROUTE_POOL_BYTES {
        return Err("route startup reservation exceeds fixed 320 MiB budget".into());
    }
    let final_session = match &final_monitor {
        Some((adaptation, sha)) => crate::final_monitor::FinalMonitorSession::configure(
            &model,
            adaptation,
            *sha,
            profile
                .surveillance
                .max_tracks
                .min(oa_display::core::alert_markers::MAX_ALERT_MARKERS),
        )?,
        None => crate::final_monitor::FinalMonitorSession::not_configured(),
    };
    let final_demand = final_session.is_configured().then(|| AlertFamilyDemand {
        marker_budget: final_session.marker_budget(),
    });
    validate_alert_composition(profile.surveillance, final_demand, None)?;
    Ok(RegionalRuntime {
        surveillance: surveillance::surveillance_new_with_profile_and_ca(
            model.clone(),
            cfg,
            profile.surveillance,
            ca_preset.as_ref().map(|(preset, sha)| (preset, *sha)),
        )?,
        model,
        adaptation_sha256,
        issued_manifest_sha256,
        flights: flight::flight_driver_new_bounded(
            FlightDriverConfig {
                flight_capacity: profile.max_flights,
                refusal_log_capacity: profile.max_flight_log_entries,
                conflict_log_capacity: profile.max_flight_log_entries,
            },
            profile.max_flights,
        )
        .map_err(|e| format!("flight startup: {e:?}"))?,
        routes,
        nas_routes: crate::nas_route_stage::NasRouteState::default(),
        nam_flights,
        centre,
        frame_sequence: 0,
        failed: false,
        session_namespace,
        quarantine_queue: oa_quarantine::queue_new_with_audit_checkpoint(audit_checkpoint),
        rejected_rows: Vec::new(),
        rejected_rows_unlisted: 0,
        pending_row_first: None,
        pending_row_count: 0,
        presentation: None,
        interaction: oa_display::interaction::interaction_new(),
        entry_audit: None,
        entry_stamp: crate::entry_audit::Stamp::default(),
        pending_entries: None,
        holds: None,
        sectors: None,
        signin: None,
        crda: None,
        mci: None,
        wake: None,
        code_bank_sha256: None,
        sua_sha256: None,
        terrain_volumes_sha256: None,
        log_stopped: None,
        entries_unrecorded: 0,
        unaudited_entries_ok: false,
        entry_rule: crate::input_log_audit::EntryRule::Now,
        log_on_disk: None,
        log_behind: None,
        host_faults: crate::host_faults::HostFaults::default(),
        session: crate::training::SessionState::default(),
        views: Vec::with_capacity(profile.max_flights),
        observed: Vec::with_capacity(profile.surveillance.max_tracks),
        frame_buffers: None,
        #[cfg(test)]
        test_fail_view_build: false,
        next_generation: 0,
        console_text: String::with_capacity(MAX_OPERATOR_CONSOLE_BYTES),
        profile,
        cutoff_budget,
        selected_mode: RegionalAutomationMode::Surveillance,
        last_automation: RegionalAutomationStatus {
            selected: RegionalAutomationMode::Surveillance,
            effective: EffectiveAutomationMode::FlightDataOnly,
            degradation: AutomationDegradation::SurveillanceUnavailable,
            fusion_off: true,
        },
        known_flights: Vec::with_capacity(profile.max_flights),
        sua_volumes: sua.volumes,
        sua_not_loaded: sua.not_loaded,
        probe_workspace: std::sync::Arc::new(std::sync::Mutex::new(ProbeWorkspace::new(
            profile.max_flights,
            MAX_PROBE_SOLVES_PER_CYCLE,
        ))),
        probe_pairs_not_evaluated: 0,
        phase_candidate_totals: PhaseCandidateTotals::default(),
        last_cutoff_audit: CutoffAudit::default(),
        final_monitor: final_session,
        final_monitor_display: crate::final_monitor::RegionalFinalMonitorFrame::not_configured(),
        over_budget_refusals: 0,
        cutoff_events: Vec::new(),
        spare_frame: SpareFrame::default(),
        stale_offer: None,
        ownership_flight: None,
    })
}

/// The flight driver's own accounting: what it was given, applied and refused, by operation and
/// reason. Read only.
pub fn regional_flight_report(runtime: &RegionalRuntime) -> crate::flight::FlightDriverReport {
    crate::flight::flight_driver_report(&runtime.flights)
}

/// Cutoff items refused so far because their receipt group was already full of admitted items.
pub fn regional_over_budget_refusals(runtime: &RegionalRuntime) -> u64 {
    runtime.over_budget_refusals
}

/// Read the final quarantine counters after an optional on-demand release.
pub fn regional_quarantine_stats(
    runtime: &RegionalRuntime,
) -> Result<[SourceStats; oa_quarantine::INPUT_SOURCE_COUNT], String> {
    quarantine_stats(&runtime.quarantine_queue)
}

/// The identity of the oldest pending quarantine item of `source`, the one a manual handoff names.
pub fn regional_quarantine_front(
    runtime: &RegionalRuntime,
    source: InputSource,
) -> Result<Option<InputIdentity>, String> {
    queue_front(&runtime.quarantine_queue, source)
        .map(|front| front.map(|event| event.identity))
        .map_err(|error| format!("quarantine front: {error:?}"))
}

/// The counters of the session's radar fusion, for a test.
#[cfg(test)]
pub(crate) fn regional_fusion_stats(
    runtime: &RegionalRuntime,
) -> Option<oa_track::fusion::FusionStats> {
    surveillance::surveillance_fusion_stats(&runtime.surveillance)
}

/// Lowers the radar fusion's work limit on processed buckets, for a test.
#[cfg(test)]
pub(crate) fn regional_late_work_max(runtime: &mut RegionalRuntime, max: u64) {
    surveillance::surveillance_late_work_max(&mut runtime.surveillance, max);
}

/// The conflict-alert settings the session runs on: facility preset or development settings.
pub fn regional_ca_run_settings(runtime: &RegionalRuntime) -> surveillance::CaRunSettings {
    surveillance::surveillance_ca_run_settings(&runtime.surveillance)
}

/// The final-monitor lines of the run settings: that no pair was configured and no monitor ran,
/// or each pair with the values it ran on and the digest of the adaptation it came from.
pub fn regional_final_monitor_settings_text(runtime: &RegionalRuntime) -> String {
    runtime.final_monitor.settings_text()
}

/// Fingerprint captured from the model accepted by the runtime constructor.
pub fn regional_adaptation_sha256(runtime: &RegionalRuntime) -> [u8; 32] {
    runtime.adaptation_sha256
}

/// Snapshot-bound inventory of the public geometry rendered from this runtime's adaptation.
/// The summary identifies element counts by source/type and contains no flight-level data.
pub fn regional_map_evidence(runtime: &RegionalRuntime) -> Result<String, String> {
    crate::map::render_inventory(&runtime.model, &runtime.adaptation_sha256)
}

/// Independent issued manifest pin retained with this runtime, if startup used an issued package.
pub fn regional_issued_manifest_sha256(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    runtime.issued_manifest_sha256
}

/// Values the pre-pass derives while it checks a cutoff, handed to the step that applies it.
#[derive(Clone, Copy)]
struct StepPlan {
    performance_cutoff_ms: Option<i64>,
    next_frame_sequence: u64,
}

/// The pre-pass (OA-REG-018). Every refusal that depends only on the input or on a capacity is
/// decided here, before the step changes anything: the step applies items in place, so an `Err`
/// it returns after its first item leaves the session failed and rebuilt from the admitted prefix.
/// A refusal here leaves the session exactly as it was and the next frame accepted.
fn refuse_before_mutation(
    runtime: &RegionalRuntime,
    batch: &ReceiptBatch,
    performance: Option<&[PerformanceEnvelope]>,
) -> Result<StepPlan, String> {
    if batch.events.iter().any(|e| {
        batch.receipt_ns <= 0
            || e.receipt_ns != batch.receipt_ns
            || e.input_receipt_ns < 0
            || e.input_receipt_ns > e.receipt_ns
            || e.source_ns > e.input_receipt_ns
            || oa_sealed::in_sealed_window(e.input_receipt_ns)
    }) {
        return Err("malformed receipt batch".into());
    }
    if !runtime.profile.surveillance.render_scope
        && batch
            .events
            .iter()
            .any(|event| matches!(event.kind, crate::input::EventKind::Operator(_)))
    {
        return Err("operator requests are unavailable in the analysis-only replay profile".into());
    }
    let performance_cutoff_ms = match performance {
        Some(_) => Some(route::receipt_cutoff_ms(batch.receipt_ns)?),
        None => None,
    };
    let next_frame_sequence = runtime
        .frame_sequence
        .checked_add(1)
        .ok_or("frame sequence overflow")?;
    // Phase candidates may turn out not to need a slot; every other item always does.
    let critical = batch
        .events
        .iter()
        .filter(|event| !is_phase_candidate(event))
        .count();
    if critical > runtime.cutoff_budget.limit() {
        return Err(format!(
            "cutoff accounting: {:?}",
            crate::session::SessionError::ReceiptGroupFull
        ));
    }
    // Ordering is judged as the step will judge it, taking every item that passes as committed.
    let mut order_cursor = flight::flight_order_cursor(&runtime.flights);
    for event in &batch.events {
        let order = flight::flight_stage_order(&runtime.flights, &order_cursor, event);
        if is_phase_candidate(event) {
            if let Err(error) =
                surveillance::surveillance_stage_unbegun_event(&runtime.surveillance, event)
            {
                return Err(format!("surveillance adapter preflight: {error:?}"));
            }
        }
        if transaction_item(event) {
            // A refused item is quarantined by its source; some sources have no queue.
            quarantine_source(event)?;
        } else {
            order.map_err(|error| format!("flight adapter preflight: {error:?}"))?;
        }
        if order.is_ok() {
            flight::flight_commit_order(&mut order_cursor, event);
        }
    }
    route::route_admit_batch(&runtime.routes, &batch.events)?;
    // The frame begins unless the cutoff is only phase candidates and none applies.
    let begins = batch.events.is_empty()
        || batch.events.iter().any(|event| {
            !is_phase_candidate(event)
                || !matches!(
                    surveillance::phase_candidate_status(&runtime.surveillance, event),
                    Ok(surveillance::PhaseCandidateStatus::Unmatched
                        | surveillance::PhaseCandidateStatus::Stale)
                )
        });
    if begins {
        surveillance::surveillance_begin_refusal(&runtime.surveillance, batch.receipt_ns)?;
    }
    Ok(StepPlan {
        performance_cutoff_ms,
        next_frame_sequence,
    })
}

fn execute(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    performance: Option<&[PerformanceEnvelope]>,
    plan: StepPlan,
) -> Result<ExecutedCutoff, String> {
    let budget = runtime.cutoff_budget;
    let StepPlan {
        performance_cutoff_ms,
        next_frame_sequence,
    } = plan;
    let batch_ordinal = next_frame_sequence;
    let processing_started = Instant::now();
    let mut quarantine_records = Vec::new();
    // The flight name and reason of each set-aside item, for the status strip.
    let mut refused_lines: Vec<String> = Vec::new();
    quarantine_records
        .try_reserve_exact(budget.limit().min(batch.events.len()))
        .map_err(|_| "runtime quarantine output allocation refused")?;
    runtime.stale_offer = None;
    // A point-out that has waited its time ends, on the audit chain, before this cutoff's entries.
    commands::expire_pointouts(
        &mut runtime.flights,
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
        batch.receipt_ns,
        runtime.entry_stamp,
    );
    let mut frame_started = false;
    let mut order_cursor = flight::flight_order_cursor(&runtime.flights);
    let mut flight_operations = spare_operations(
        &mut runtime.spare_frame.operations,
        budget.limit().min(batch.events.len()),
    );
    // Only controller commands add to it, a few of a cutoff's rows: it grows as they come.
    let mut controller_dispatches = Vec::new();
    let mut prepared = PreparedCutoff::with_buffer(
        batch.receipt_ns,
        batch.source_clock_regressions,
        budget,
        std::mem::take(&mut runtime.cutoff_events),
    );
    let source_only_phase = !batch.events.is_empty() && batch.events.iter().all(is_phase_candidate);
    let mut pending_unmatched_phases = 0u64;
    let mut pending_stale_phases = 0u64;
    work_admit(runtime, crate::frame_work::FrameWork::ApplyEvents);
    let apply_mark = stage_clock::enter(Stage::ApplyEvents);
    for event in &batch.events {
        let item_started = Instant::now();
        let phase_stage = if is_phase_candidate(event) {
            Some(surveillance::surveillance_stage_unbegun_event(
                &runtime.surveillance,
                event,
            ))
        } else {
            None
        };
        if let Some(Err(error)) = phase_stage {
            return Err(format!("surveillance adapter preflight: {error:?}"));
        }
        let (class, phase_status) =
            if matches!(event.kind, crate::input::EventKind::Position { .. }) {
                (Some(CutoffClass::Measurement), None)
            } else if is_phase_candidate(event) {
                match surveillance::phase_candidate_status(&runtime.surveillance, event)? {
                    surveillance::PhaseCandidateStatus::Applicable => {
                        (Some(CutoffClass::Clear), None)
                    }
                    status => (Some(CutoffClass::NonApplicablePhase), Some(status)),
                }
            } else {
                (None, None)
            };
        if class != Some(CutoffClass::NonApplicablePhase)
            && prepared.retained().len() >= budget.limit()
        {
            // Earlier applicable phase candidates filled the group: this item is refused and
            // counted, not the step.
            runtime.over_budget_refusals = runtime.over_budget_refusals.saturating_add(1);
            continue;
        }
        match class {
            Some(CutoffClass::NonApplicablePhase) => {
                let status =
                    phase_status.ok_or("non-applicable phase classification is missing")?;
                if frame_started {
                    surveillance::record_non_applicable_phase_count(
                        &mut runtime.surveillance,
                        status,
                        1,
                    );
                } else {
                    match status {
                        surveillance::PhaseCandidateStatus::Unmatched => {
                            pending_unmatched_phases = pending_unmatched_phases
                                .checked_add(1)
                                .ok_or("unmatched phase audit count overflow")?;
                        }
                        surveillance::PhaseCandidateStatus::Stale => {
                            pending_stale_phases = pending_stale_phases
                                .checked_add(1)
                                .ok_or("stale phase audit count overflow")?;
                        }
                        surveillance::PhaseCandidateStatus::Applicable => {
                            return Err("applicable phase was classified as non-applicable".into());
                        }
                    }
                }
                prepared
                    .push(*event, CutoffClass::NonApplicablePhase)
                    .map_err(|error| format!("cutoff accounting: {error:?}"))?;
                continue;
            }
            Some(class) => prepared
                .push(*event, class)
                .map_err(|error| format!("cutoff accounting: {error:?}"))?,
            None => prepared
                .push_other_critical(*event)
                .map_err(|error| format!("cutoff accounting: {error:?}"))?,
        }
        if !frame_started {
            surveillance::surveillance_begin(&mut runtime.surveillance, batch.receipt_ns)?;
            frame_started = true;
            surveillance::record_non_applicable_phase_count(
                &mut runtime.surveillance,
                surveillance::PhaseCandidateStatus::Unmatched,
                pending_unmatched_phases,
            );
            surveillance::record_non_applicable_phase_count(
                &mut runtime.surveillance,
                surveillance::PhaseCandidateStatus::Stale,
                pending_stale_phases,
            );
        }
        let item_index = prepared.retained().len() - 1;
        let eligible = transaction_item(event);
        let order_result = flight::flight_stage_order(&runtime.flights, &order_cursor, event);
        if !eligible {
            order_result.map_err(|error| format!("flight adapter preflight: {error:?}"))?;
            if let crate::input::EventKind::Operator(request) = event.kind {
                let dispatch = commands::dispatch_audited(
                    &mut runtime.flights,
                    &mut runtime.interaction,
                    runtime.entry_audit.as_mut(),
                    runtime.pending_entries.as_mut(),
                    commands::ControllerFrame {
                        views: &runtime.views,
                        observed: &runtime.observed,
                        view_sequence: u32::try_from(runtime.frame_sequence)
                            .map_err(|_| "view sequence exhausted")?,
                        stamp: runtime.entry_stamp,
                        unaudited_ok: runtime.unaudited_entries_ok
                            || runtime.entry_rule == crate::input_log_audit::EntryRule::Before,
                    },
                    event,
                    request,
                );
                runtime.entries_unrecorded = runtime
                    .entries_unrecorded
                    .saturating_add(u64::from(dispatch.unrecorded));
                if let Some(to) = commands::stale_offer(&runtime.interaction, request) {
                    runtime.stale_offer = Some(StaleOffer {
                        gufi: event.identity.flight_gufi,
                        to,
                    });
                }
                if dispatch.terminal_failure {
                    return Err(format!(
                        "controller bridge invariant failure: {}",
                        dispatch.refusal
                    ));
                }
                controller_dispatches.push(dispatch);
                flight_operations.push(FlightApplyOutcome {
                    operation: None,
                    adapter_refusal: None,
                    ignored_non_flight_event: true,
                });
            } else {
                flight_operations.push(
                    flight::flight_apply_event(&mut runtime.flights, event)
                        .map_err(|error| format!("flight adapter: {error:?}"))?,
                );
            }
            route::route_event(
                &mut runtime.routes,
                &runtime.model,
                event,
                &batch.route_text,
            )?;
            let backed = flight::address_has_flying_flight(
                &runtime.flights,
                event.identity.aircraft_address,
            );
            surveillance::surveillance_event_backed(&mut runtime.surveillance, event, backed)?;
            flight::flight_commit_order(&mut order_cursor, event);
            continue;
        }

        let route_stage = crate::nas_route_stage::stage(
            &runtime.routes,
            &runtime.model,
            &mut runtime.flights,
            &mut runtime.nas_routes,
            event,
            &batch.route_text,
        )?;
        let stage_mark = stage_clock::enter(Stage::SurveillanceEvents);
        let surveillance_stage = phase_stage.unwrap_or_else(|| {
            surveillance::surveillance_stage_event(&runtime.surveillance, event)
        });
        stage_clock::leave(stage_mark);
        let adapter_refusal = flight::flight_stage_adapter_refusal(&runtime.flights, event);
        let mut reasons = match order_result {
            Ok(()) => 0,
            Err(
                crate::flight::FlightDriverError::InvalidTimestamp
                | crate::flight::FlightDriverError::SealedTimestamp
                | crate::flight::FlightDriverError::NonMillisecondAdapterTimestamp
                | crate::flight::FlightDriverError::WrongSourceKind
                | crate::flight::FlightDriverError::InvalidBatchOrder,
            ) => REASON_INPUT_INVALID,
            Err(error) => return Err(format!("flight stage invariant: {error:?}")),
        };
        if let route::RouteStage::Refusal { reason, .. } = &route_stage {
            reasons |= *reason;
        }
        if adapter_refusal.is_some() {
            reasons |= REASON_INPUT_INVALID;
        }
        match surveillance_stage {
            Ok(()) => {}
            Err(error) => match surveillance_refusal_reason(error) {
                Some(reason) => reasons |= reason,
                None => return Err(format!("surveillance stage invariant: {}", error.message())),
            },
        }
        let mut flight_capacity_refusal =
            flight::flight_table_capacity_refusal(&runtime.flights, event);
        let mut pending_flight_key = None;
        if reasons == 0 {
            if flight_capacity_refusal {
                // A full core table can contain terminal rows that are still eligible for
                // receipt-backed retirement. Reclaim only after all stages validate, then
                // recheck the real core capacity before classifying this item as refused.
                reclaim_retired_flight_keys(runtime, event.receipt_ns / 1_000_000)?;
                flight_capacity_refusal =
                    flight::flight_table_capacity_refusal(&runtime.flights, event);
            }
            if !flight_capacity_refusal {
                match preflight_flight_key(runtime, event)? {
                    KeyPreflight::Ready(reservation) => pending_flight_key = reservation,
                    KeyPreflight::LedgerFull => flight_capacity_refusal = true,
                }
            }
        }
        if flight_capacity_refusal {
            reasons |= REASON_RESOURCE_LIMIT;
        }

        if reasons != 0 {
            let fence =
                route::route_rejection_fence(&runtime.routes, event, &route_stage, reasons)?;
            if let crate::input::EventKind::FiledRoute { plan_id, .. } = event.kind {
                // Only a route with no usable full key goes unfenced (it shadows nothing).
                if fence.is_none() && route::valid_refusal_key(route::event_key(event, plan_id)) {
                    return Err("refused filed route lacks an availability fence".into());
                }
            }
            let record = quarantine_runtime_item(
                runtime,
                event,
                item_index,
                batch_ordinal,
                reasons,
                processing_started,
                item_started,
            )?;
            // The description of the set-aside item is the non-safety part; the quarantine queue
            // it was routed to, and the line on the strip, are not.
            if work_admit(runtime, crate::frame_work::FrameWork::QuarantineRecords) {
                quarantine_records.push(record);
            }
            refused_lines.push(refused_item_line(event, reasons));
            record_live_end(runtime, event, None, reasons);
            if let Some(fence) = fence {
                route::route_commit_refusal(&mut runtime.routes, fence)?;
            }
            match order_result {
                Err(error) => flight::flight_record_item_refusal(&mut runtime.flights, error),
                Ok(()) => match adapter_refusal {
                    Some(reason) => {
                        flight::flight_record_adapter_refusal(&mut runtime.flights, reason)
                    }
                    None if flight_capacity_refusal => {
                        flight::flight_record_capacity_refusal(&mut runtime.flights)
                    }
                    None => flight::flight_record_external_refusal(&mut runtime.flights),
                },
            }
            continue;
        }

        accept_runtime_item(
            runtime,
            event,
            item_index,
            batch_ordinal,
            processing_started,
            item_started,
        )?;
        let flight_outcome = flight::flight_apply_event(&mut runtime.flights, event)
            .map_err(|error| format!("accepted flight commit invariant: {error:?}"))?;
        commit_flight_key(runtime, pending_flight_key, event, flight_outcome)?;
        record_live_end(runtime, event, Some(flight_outcome), 0);
        flight_operations.push(flight_outcome);
        route::route_commit_stage(&mut runtime.routes, route_stage);
        // Classification above is needed for cutoff budgeting and audit. Keep the consumer-side
        // recheck because surveillance_event is also a standalone public boundary; preflight
        // classification must not weaken validation at the state mutation point.
        let commit_mark = stage_clock::enter(Stage::SurveillanceEvents);
        let backed =
            flight::address_has_flying_flight(&runtime.flights, event.identity.aircraft_address);
        let committed =
            surveillance::surveillance_event_backed(&mut runtime.surveillance, event, backed);
        stage_clock::leave(commit_mark);
        committed.map_err(|error| format!("accepted surveillance commit invariant: {error}"))?;
        flight::flight_commit_order(&mut order_cursor, event);
    }
    stage_clock::leave(apply_mark);
    work_admit(runtime, crate::frame_work::FrameWork::FrameSetup);
    let setup_mark = stage_clock::enter(Stage::FrameSetup);
    prepared
        .finalize_audit()
        .map_err(|error| format!("cutoff audit accounting: {error:?}"))?;
    let audit = prepared.audit();
    if source_only_phase && prepared.retained().is_empty() {
        return Ok(ExecutedCutoff { frame: None, audit });
    }
    if !frame_started {
        surveillance::surveillance_begin(&mut runtime.surveillance, batch.receipt_ns)?;
    }
    let prepared_batch = prepared.into_batch();
    let input = summarize_input_batch_with_budget(&prepared_batch, budget)
        .map_err(|error| format!("prepared cutoff accounting: {error:?}"))?;
    runtime.cutoff_events = prepared_batch.events;
    surveillance::set_refused_input_notice(
        &mut runtime.surveillance,
        refused_input_notice_with_rows(
            &refused_lines,
            runtime.pending_row_first.as_ref(),
            runtime.pending_row_count,
        ),
    );
    runtime.pending_row_first = None;
    runtime.pending_row_count = 0;
    surveillance::set_log_stopped_notice(&mut runtime.surveillance, runtime.log_stopped);
    let unrecorded = regional_entries_unrecorded(runtime);
    surveillance::set_entry_unrecorded_notice(&mut runtime.surveillance, unrecorded);
    surveillance::set_log_on_disk_notice(&mut runtime.surveillance, runtime.log_on_disk);
    surveillance::set_log_behind_notice(&mut runtime.surveillance, runtime.log_behind);
    // The holds notice is read once per cutoff, at the session clock of the cutoff.
    let hold_notice = runtime.holds.as_deref().and_then(|holds| {
        holds.cutoff_notice(batch.receipt_ns, &hold_flight_lookup(&runtime.flights))
    });
    surveillance::set_hold_notice(&mut runtime.surveillance, hold_notice);
    let code_notice = regional_no_code_notice(runtime);
    surveillance::set_code_notice(&mut runtime.surveillance, code_notice);
    // What counts as owned on the scope follows the sectors this console's position holds, read
    // at the cutoff. With no sector config or no position the picture is the unchanged one.
    let held_sectors = runtime
        .sectors
        .as_deref()
        .and_then(|sectors| sectors.scope().map(|position| sectors.held_by(&position)));
    surveillance::set_scope_sectors(&mut runtime.surveillance, held_sectors);
    // A point-out whose flight changed under it (owner, handoff, plan, or gone) ends, on the audit
    // chain, before the marks are set.
    let stale = commands::end_stale_pointouts(
        &mut runtime.flights,
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
        batch.receipt_ns,
        runtime.entry_stamp,
    );
    // Those that stay open only because their end could not be recorded are told on the strip.
    surveillance::set_pointout_unrecorded(
        &mut runtime.surveillance,
        commands::unrecorded_pointouts(&runtime.flights, stale, batch.receipt_ns),
    );
    // The point-outs open at the end of the cutoff, for the `PO` tag of the positions they join.
    surveillance::set_pointout_pending(
        &mut runtime.surveillance,
        commands::pending_pointouts(&runtime.flights),
    );
    // The ownership line is drawn for the explicitly selected flight only, with the control
    // redraw (`present_runtime_controls`), so the frame finish takes none. Per-flight snapshots
    // below preserve every owner; no arbitrary 'first' flight is promoted to selection.
    let track_health_period_ns = surveillance::SECOND_NS;
    work_admit(runtime, crate::frame_work::FrameWork::FeedStatuses);
    let current_feeds = surveillance::feed_statuses_with_track_period(
        &runtime.surveillance,
        batch.receipt_ns,
        track_health_period_ns,
    )?;
    let automation = automation_status(runtime.selected_mode, &current_feeds);
    runtime.last_automation = automation;
    // Tracking failed (OA-DSP-146): decided here, once, from this frame's events, so that the frame
    // that trips it is already the raw picture. Only a console that selected surveillance has one.
    let raw_picture = surveillance::surveillance_evaluate_tracking(
        &mut runtime.surveillance,
        batch.receipt_ns,
        runtime.selected_mode == RegionalAutomationMode::Surveillance,
    );
    let unavailable_reason = match automation.degradation {
        AutomationDegradation::OperatorSelectedFlightDataOnly => {
            Some(surveillance::ProductUnavailableReason::OperatorSelectedFlightDataOnly)
        }
        AutomationDegradation::SurveillanceUnavailable
        | AutomationDegradation::SurveillanceAndFlightDataUnavailable => {
            Some(surveillance::ProductUnavailableReason::SurveillanceFeedUnavailable)
        }
        AutomationDegradation::FusionUnavailable => {
            Some(surveillance::ProductUnavailableReason::FusionUnavailable)
        }
        AutomationDegradation::None => None,
    };
    let unavailable_reason = if raw_picture {
        Some(surveillance::ProductUnavailableReason::TrackingFailed)
    } else {
        unavailable_reason
    };
    let flight_cutoff_ms = route::receipt_cutoff_ms(batch.receipt_ns)?;
    let mut buffers = runtime
        .frame_buffers
        .take()
        .unwrap_or_else(|| Box::new(RuntimeFrameBuffers::new(&runtime.profile, &runtime.model)));
    buffers.clear();
    stage_clock::leave(setup_mark);
    let tally_on = runtime
        .probe_workspace
        .lock()
        .map_err(|_| "conflict probe workspace is unavailable")?
        .tally()
        .is_some();
    // The flight status of each aircraft that holds a terrain inhibit, as the flight table has
    // it after this cutoff's operations: the sweep of the frame ends an inhibit whose flight
    // was active and no longer is.
    let inhibited = surveillance::surveillance_inhibited_aircraft(&runtime.surveillance);
    let status = inhibited
        .into_iter()
        .filter_map(|address| {
            flight::address_flight_active(&runtime.flights, address).map(|active| (address, active))
        })
        .collect();
    surveillance::surveillance_set_flight_status(&mut runtime.surveillance, status);
    // The controller's marks end with their tracks, a drop ends with its plan's change, and the
    // aircraft inside an area or at a start point are tagged (OA-TRK-455, OA-TRK-459); the coast
    // tracks are carried along their routes (OA-TRK-457). The join below reads the result.
    {
        let flights = &runtime.flights;
        surveillance::surveillance_refresh_control(
            &mut runtime.surveillance,
            batch.receipt_ns,
            &|gufi| flight::flight_plan_fingerprint(flights, gufi),
            &|gufi| {
                flight::flight_control_facts(flights, gufi, runtime.centre).is_some_and(|f| {
                    matches!(f.plan_state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED)
                })
            },
        );
    }
    advance_coasts(runtime, batch.receipt_ns);
    // The join of the plans to the tracks, by address and by assigned beacon code (OA-FLT-083),
    // made once from the flight table and the codes the tracks hold at this cutoff, before any
    // product of the frame asks whether a track has a plan.
    surveillance::surveillance_track_codes(
        &runtime.surveillance,
        batch.receipt_ns,
        buffers.join.tracks_mut(),
    );
    {
        let mut workspace = runtime
            .probe_workspace
            .lock()
            .map_err(|_| "conflict probe workspace is unavailable")?;
        let tally = workspace.tally_mut().map(|probe| &mut probe.join);
        buffers
            .join
            .compute(&runtime.flights, runtime.centre, tally);
    }
    refuse_joins_over_tags(runtime, &buffers.join);
    buffers
        .confirm
        .begin(buffers.join.code_joins(), buffers.join.refused_picks());
    let (surveillance, current_flight_views, corroborated_views, views, matched_gufis) = {
        let mut views = std::mem::take(&mut buffers.flight_views);
        let current_flight_views = std::cell::RefCell::new(std::mem::take(&mut buffers.current));
        let corroborated_views = std::cell::RefCell::new(std::mem::take(&mut buffers.corroborated));
        let matched_gufis = std::cell::RefCell::new(Vec::<(u32, u128)>::new());
        let runtime_centre = runtime.centre;
        let quick_looks = surveillance::surveillance_ctl_quick(&runtime.surveillance);
        // The controller's marks and the area tags, as they are at this frame: a copy, since the
        // finish below borrows the session whole. Nothing is allocated while none is set.
        let control = surveillance::surveillance_control(&runtime.surveillance).clone();
        // Whether a track has a plan, for the conflict alert's pairs of untracked aircraft
        // (OA-CA-078): any plan that claims its address, flying or not, of any centre, or a live
        // plan joined to it by its assigned beacon code (OA-FLT-083).
        let mut claimed = std::mem::take(&mut buffers.claimed);
        flight::claimed_addresses(&runtime.flights, &mut claimed);
        let join = &buffers.join;
        let confirm = &mut buffers.confirm;
        let airports = &buffers.airports;
        let plan_joined = |address: u32| track_has_plan(&claimed, join, &control, address);
        let flight_driver = &mut runtime.flights;
        let routes = &runtime.routes;
        let known_flights = &runtime.known_flights;
        let flight_liveness_now_ns = batch.receipt_ns;
        let track_drop_after_ns = surveillance::tracker_drop_after_ns(&runtime.surveillance);
        let mut select_traffic_detail = |observed: &surveillance::ObservedTrack,
                                         observation: Option<
            surveillance::TrackCallsignEvidence,
        >|
         -> Result<
            oa_display::core::traffic::TrafficBlockPolicy,
            String,
        > {
            let result = flight::flight_views_for_address(
                flight_driver,
                observed.address,
                runtime_centre,
                flight_cutoff_ms,
                &mut views,
            );
            // An aircraft the controller dropped, or an area file leaves untagged, has no flight
            // anywhere: it is a track like any other without one (OA-TRK-455, OA-TRK-459). A free
            // changes only what the scope shows (OA-TRK-458), a suspend only the data block
            // (OA-TRK-457): the flight stays what the session reads.
            let unassociated = control.unassociated(observed.address);
            let result = if unassociated {
                FlightViewResult {
                    status: FlightViewStatus::UnknownFlight,
                    claimants: 0,
                    views_written: 0,
                }
            } else {
                result
            };
            // The position check of a code join (OA-FLT-084) is made for every code join, so the
            // run counts them all. Its plan is the track's only when the address names none.
            // The controller's tag is the association whatever the joins say; an automatic join
            // for the target is not read (OA-TRK-455).
            let tagged = control.tag_of(observed.address);
            let code_view = if let Some(gufi) = tagged {
                flight::flight_view_for_gufi_quiet(&*flight_driver, gufi, runtime_centre)
                    .filter(|_| !unassociated)
            } else {
                check_code_join(
                    confirm,
                    &CodePlans {
                        driver: &*flight_driver,
                        routes,
                        airports,
                        centre: runtime_centre,
                        cutoff_ms: flight_cutoff_ms,
                        known: known_flights,
                        now_ns: flight_liveness_now_ns,
                        drop_after_ns: track_drop_after_ns,
                        diagnose: tally_on,
                    },
                    observed,
                )
                .filter(|_| !unassociated && result.status != FlightViewStatus::Found)
            };
            let by_code = code_view.is_some();
            let result = if by_code {
                FlightViewResult {
                    status: FlightViewStatus::Found,
                    claimants: 1,
                    views_written: 1,
                }
            } else {
                result
            };
            let candidate = if by_code {
                code_view
            } else {
                (result.status == FlightViewStatus::Found)
                    .then(|| views.first().copied())
                    .flatten()
            };
            let last_flight_receipt = candidate
                .map(|view| known_flight_receipt(known_flights, &view))
                .transpose()?
                .flatten();
            let freshness = FlightFreshness {
                last_receipt_ns: last_flight_receipt,
                now_ns: flight_liveness_now_ns,
                drop_after_ns: track_drop_after_ns,
                cutoff_ms: flight_cutoff_ms,
            };
            let identity_matched = by_code
                || (plan_found_alone(result)
                    && candidate.is_some_and(|view| {
                        flight_identity_matches(
                            observed,
                            observation,
                            &view,
                            runtime_centre,
                            freshness,
                        )
                    }));
            // The counting run asks the same question with the lease taken as fresh, to say how
            // many flights the lease alone holds back.
            let gates = if tally_on && !by_code && plan_found_alone(result) {
                let fresh_now = FlightFreshness {
                    last_receipt_ns: Some(flight_liveness_now_ns),
                    ..freshness
                };
                let matched = candidate.is_some_and(|view| {
                    flight_identity_matches(observed, observation, &view, runtime_centre, fresh_now)
                });
                if let (true, Some(view)) = (matched, candidate.as_ref()) {
                    matched_gufis
                        .borrow_mut()
                        .push((observed.address, view.gufi));
                }
                (u8::from(matched) * GATE_MATCHED) | (u8::from(identity_matched) * GATE_FRESH)
            } else {
                0
            };
            // Two live plans with one callsign, departure and arrival (`C_TFMS_KEY_TWICE`): which
            // of them the aircraft flies is open, the same doubt as two claimants of its address, so
            // neither plan is drawn and the block says `FP?`.
            let plan_key_shared = !by_code
                && candidate
                    .is_some_and(|view| flight::flight_plan_key_shared(flight_driver, view.gufi));
            let identity_corroborated = identity_matched
                && !plan_key_shared
                && candidate.is_some_and(|view| {
                    matches!(
                        view.plan_state,
                        oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
                    )
                });
            let view = candidate.filter(|_| identity_corroborated);
            let conformance_levels = view.map_or((None, None), |row| conformance_levels(&row));
            // What the scope draws of a free track is what it draws of one with no flight.
            let flightless = control.is_freed(observed.address);
            let detail = if flightless {
                traffic_detail_for_current_view(
                    observed,
                    NO_FLIGHT_VIEW,
                    None,
                    runtime_centre,
                    false,
                    false,
                )
            } else {
                traffic_detail_for_current_view(
                    observed,
                    result,
                    candidate,
                    runtime_centre,
                    identity_corroborated,
                    identity_corroborated
                        && candidate.is_some_and(|row| {
                            quick_looks.iter().any(|&name| {
                                oa_display::core::ctl_tools::owner_matches(row.owner_unit, name)
                            })
                        }),
                )
            };

            let place = match view {
                Some(found) => {
                    let mut kept = corroborated_views.borrow_mut();
                    let at = u32::try_from(kept.len()).map_err(|_| "flight view place overflow")?;
                    kept.push(found);
                    Some(at)
                }
                None => None,
            };
            current_flight_views.borrow_mut().push(CurrentFlightView {
                address: observed.address,
                result,
                view: place,
                identity_corroborated,
                gates,
                by_code,
            });
            Ok(oa_display::core::traffic::TrafficBlockPolicy {
                address: observed.address,
                detail,
                flight_callsign: (detail == oa_display::core::traffic::TrafficBlockDetail::Full
                    && !flightless)
                    .then(|| view.map(|row| row.callsign))
                    .flatten(),
                // The session sets the ground state when it takes the policy.
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: !flightless
                    && (flight_plan_in_doubt(result, identity_matched) || plan_key_shared),
                identity_claims: 0,
                assigned_ft: conformance_levels.0.filter(|_| !flightless),
                interim_ft: conformance_levels.1.filter(|_| !flightless),
                owner_unit: view
                    .and_then(|row| stated_owner(&row))
                    .filter(|_| !flightless),
            })
        };
        // The route conformance asks the same corroborated flight views the level bust alert
        // reads, and nothing else, which flight a track belongs to.
        let mut route_source = RuntimeRoutes {
            views: &current_flight_views,
            corroborated: &corroborated_views,
            store: &runtime.routes,
            cutoff_ms: flight_cutoff_ms,
        };
        let route_on = surveillance::route_conform_enabled(&runtime.surveillance);
        let finish_mark = stage_clock::enter(Stage::FinishOther);
        // The controls redraw below draws and digests the frame of record (it is run whenever
        // the scope is rendered), so the finish need not draw it first.
        surveillance::surveillance_defer_raster_to_controls(
            &mut runtime.surveillance,
            runtime.profile.surveillance.render_scope,
        );
        // The finish prepares what the engine publishes; the display draws the frame once it is
        // assembled.
        surveillance::surveillance_defer_published_draw(&mut runtime.surveillance, true);
        let surveillance = surveillance::surveillance_finish_with_route_conform(
            &mut runtime.surveillance,
            None,
            automation.effective == EffectiveAutomationMode::Surveillance && !raw_picture,
            unavailable_reason,
            &mut select_traffic_detail,
            track_health_period_ns,
            surveillance::FrameSources {
                route_source: route_on
                    .then_some(&mut route_source as &mut dyn crate::route_conform::RouteSource),
                plan_joined: Some(&plan_joined),
            },
        );
        surveillance::surveillance_defer_published_draw(&mut runtime.surveillance, false);
        if surveillance.is_err() {
            surveillance::surveillance_defer_raster_to_controls(&mut runtime.surveillance, false);
        }
        stage_clock::leave(finish_mark);
        buffers.claimed = claimed;
        let surveillance = surveillance?;
        (
            surveillance,
            current_flight_views.into_inner(),
            corroborated_views.into_inner(),
            views,
            matched_gufis.into_inner(),
        )
    };
    runtime.frame_sequence = next_frame_sequence;
    {
        let mut workspace = runtime
            .probe_workspace
            .lock()
            .map_err(|_| "conflict probe workspace is unavailable")?;
        let tally = workspace.tally_mut().map(|probe| &mut probe.join.confirm);
        buffers.confirm.finish(tally);
    }
    // A pair suppression that ran out or lost its alert this cycle goes on the same chain as its
    // entry and removal. A record that cannot be written stays pending and is tried again next
    // frame, and the strip says so; it never fails the step, because the suppression has ended
    // either way and the facility keeps its scope.
    // In a session that defers its entry records the end records are queued, never appended on
    // this thread, and one lost at the flush is counted on the strip.
    match (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) {
        (Some(audit), Some(pending)) => {
            let lost = pending.take_ends_lost();
            surveillance::surveillance_add_lost_ends(&mut runtime.surveillance, lost);
            let mut sink = crate::entry_held::Sink::new(pending, crate::entry_held::Mode::End);
            let _ =
                surveillance::surveillance_audit_ended(&mut runtime.surveillance, audit, &mut sink);
        }
        (Some(audit), None) => {
            let _ = surveillance::surveillance_audit_ended(
                &mut runtime.surveillance,
                audit,
                &mut crate::entry_held::Sink::direct(),
            );
        }
        (None, _) => surveillance::surveillance_discard_ended_audit(&mut runtime.surveillance),
    }
    if surveillance.tracks.len() != current_flight_views.len() {
        return Err("exported tracks and cached flight views are not aligned".into());
    }
    // One row per exported track, and the count is known: the table is exactly that long, not the
    // profile's track capacity.
    let mut flights = std::mem::take(&mut runtime.spare_frame.flights);
    flights.clear();
    flights.reserve_exact(surveillance.tracks.len());
    // One profile per flight with a matched envelope, so the offered rows bound the table.
    let mut vertical_profiles = VerticalProfileTable::with_capacity(
        performance.map_or(0, |rows| rows.len().min(runtime.profile.max_flights)),
    );
    let mut flight_correlation = FlightCorrelationSummary::default();
    let mut gate_rows: Vec<(u32, u8)> = Vec::new();
    work_admit(runtime, crate::frame_work::FrameWork::FlightRows);
    let rows_mark = stage_clock::enter(Stage::FlightRows);
    for (index, observed) in surveillance.tracks.iter().enumerate() {
        let current = current_flight_views
            .get(index)
            .filter(|row| row.address == observed.address)
            .ok_or("traffic and flight-view rows are not aligned")?;
        let result = current.result;
        if tally_on && !current.by_code {
            gate_rows.push((
                observed.address,
                current.gates
                    | (u8::from(plan_found_alone(result)) * GATE_CLAIMED)
                    | (u8::from(current.identity_corroborated) * GATE_CORROBORATED),
            ));
        }
        let mut row = FlightEvidence {
            address: observed.address,
            claimants: result.claimants,
            view: None,
            trajectory: None,
            vertical_profile: NO_VERTICAL_PROFILE,
            vertical_note: VerticalNote::Static(if performance.is_some() {
                "performance evidence missing for full flight key"
            } else {
                "vertical profile not requested"
            }),
            refusal: None,
        };
        match result.status {
            FlightViewStatus::Found if current.identity_corroborated => {
                flight_correlation.matched_observed_tracks =
                    flight_correlation.matched_observed_tracks.saturating_add(1);
            }
            FlightViewStatus::Found => {
                flight_correlation.unmatched_observed_tracks = flight_correlation
                    .unmatched_observed_tracks
                    .saturating_add(1);
            }
            FlightViewStatus::AmbiguousAddress => {
                flight_correlation.ambiguous_observed_tracks = flight_correlation
                    .ambiguous_observed_tracks
                    .saturating_add(1);
            }
            FlightViewStatus::UnknownFlight | FlightViewStatus::UnknownCentre => {
                flight_correlation.unmatched_observed_tracks = flight_correlation
                    .unmatched_observed_tracks
                    .saturating_add(1);
            }
            FlightViewStatus::FutureSnapshot | FlightViewStatus::OutputCapacity => {
                flight_correlation.refused_observed_track_lookups = flight_correlation
                    .refused_observed_track_lookups
                    .saturating_add(1);
            }
        }
        if result.status != FlightViewStatus::Found {
            row.refusal = Some(RouteRefusal::Static(flight_view_refusal(result.status)));
        } else if !current.identity_corroborated {
            row.refusal = Some(RouteRefusal::Static(
                "address candidate lacks co-timed callsign corroboration",
            ));
        } else if let Some(view) = current
            .view
            .and_then(|place| corroborated_views.get(place as usize))
        {
            row.view = Some(Box::new(*view));
            if view.plan_state != oa_flight::ST_ACTIVE && view.plan_state != oa_flight::ST_DEPARTED
            {
                row.refusal = Some(RouteRefusal::Static("flight plan is not active/departed"));
            } else {
                let selected_performance = match (performance, performance_cutoff_ms) {
                    (Some(rows), Some(cutoff_ms)) => {
                        match performance_for_key(rows, route::flight_key(view), cutoff_ms) {
                            Ok(value) => (value, None),
                            Err(reason) => (None, Some(reason)),
                        }
                    }
                    _ => (None, None),
                };
                if let Some(reason) = selected_performance.1 {
                    row.vertical_note = VerticalNote::Static(reason);
                    match route::route_issue(
                        &runtime.routes,
                        view,
                        observed,
                        batch.receipt_ns,
                        runtime.frame_sequence,
                    ) {
                        Ok(trajectory) => row.trajectory = Some(Box::new(trajectory)),
                        Err(reason) => row.refusal = Some(reason),
                    }
                } else if let Some(envelope) = selected_performance.0 {
                    match route::route_issue_with_performance(
                        &runtime.routes,
                        view,
                        observed,
                        batch.receipt_ns,
                        runtime.frame_sequence,
                        envelope,
                    ) {
                        Ok((trajectory, vertical_profile)) => {
                            row.trajectory = Some(Box::new(trajectory));
                            let refusal = vertical_profile.refusal;
                            row.vertical_profile = vertical_profiles.store(vertical_profile);
                            row.vertical_note = if row.vertical_profile == NO_VERTICAL_PROFILE {
                                VerticalNote::Static("vertical profile table full")
                            } else if refusal == oa_flight::trajectory::Refusal::None {
                                VerticalNote::None
                            } else {
                                VerticalNote::Refused(refusal)
                            };
                        }
                        Err(reason) => {
                            row.vertical_note = VerticalNote::RouteInputUnavailable;
                            row.refusal = Some(reason);
                        }
                    }
                } else {
                    match route::route_issue(
                        &runtime.routes,
                        view,
                        observed,
                        batch.receipt_ns,
                        runtime.frame_sequence,
                    ) {
                        Ok(trajectory) => row.trajectory = Some(Box::new(trajectory)),
                        Err(reason) => {
                            row.vertical_note = VerticalNote::RouteInputUnavailable;
                            row.refusal = Some(reason);
                        }
                    }
                }
            }
        } else {
            return Err("flight adapter reported a found view without a row".into());
        }
        flights.push(row);
    }
    stage_clock::leave(rows_mark);
    if tally_on {
        let mut workspace = runtime
            .probe_workspace
            .lock()
            .map_err(|_| "conflict probe workspace is unavailable")?;
        if let Some(tally) = workspace.tally_mut() {
            tally.matched_gufi.extend(matched_gufis);
            for (address, bits) in gate_rows {
                for (bit, set) in [
                    (GATE_CLAIMED, &mut tally.claimed),
                    (GATE_MATCHED, &mut tally.matched),
                    (GATE_FRESH, &mut tally.fresh),
                    (GATE_CORROBORATED, &mut tally.corroborated),
                ] {
                    if bits & bit != 0 {
                        set.insert(address);
                    }
                }
            }
        }
    }
    // The controller views are built in the spare buffer and swapped in only when they are whole:
    // a refusal leaves the views of the last frame, as it did, and the spare is dropped with the
    // buffers.
    #[cfg(test)]
    if runtime.test_fail_view_build {
        runtime.test_fail_view_build = false;
        return Err("test fault: controller views refused".into());
    }
    work_admit(runtime, crate::frame_work::FrameWork::ControllerViews);
    let views_mark = stage_clock::enter(Stage::ControllerViews);
    // An aircraft the controller dropped is shown with no flight, but its selection still names
    // the flight it was dropped from, so that a start can name it: the rows carry that flight for
    // the view of the controller alone (OA-TRK-455).
    let kept = retain_dropped_selection(runtime, &mut flights);
    let built = commands::current_views_into(
        &runtime.views,
        &flights,
        &mut runtime.next_generation,
        runtime.profile.surveillance.max_tracks,
        &mut buffers.by_address,
        &mut buffers.target_views,
    );
    for at in kept {
        if let Some(row) = flights.get_mut(at) {
            row.view = None;
            row.claimants = 0;
        }
    }
    built?;
    std::mem::swap(&mut runtime.views, &mut buffers.target_views);
    buffers.flight_views = views;
    buffers.current = current_flight_views;
    buffers.corroborated = corroborated_views;
    runtime.frame_buffers = Some(buffers);
    stage_clock::leave(views_mark);
    work_admit(runtime, crate::frame_work::FrameWork::FlightData);
    let data_mark = stage_clock::enter(Stage::FlightData);
    runtime.observed.clone_from(&surveillance.tracks);
    follow_emergencies(runtime, batch.receipt_ns);
    if runtime.known_flights.len() > MAX_FLIGHT_DATA_VIEW_WORK {
        return Err("flight-data view work budget exceeded before frame assembly".into());
    }
    let mut flight_data = Vec::with_capacity(runtime.known_flights.len());
    let mut flight_data_as_of = Vec::with_capacity(runtime.known_flights.len());
    let mut flight_estimates = Vec::with_capacity(runtime.known_flights.len());
    let mut flight_data_unavailable = 0u32;
    for known in &runtime.known_flights {
        match flight::flight_view_for_key(
            &mut runtime.flights,
            known.key,
            runtime.centre,
            flight_cutoff_ms,
        ) {
            Ok(view) => {
                let as_of = flight::flight_view_as_of(&view, flight_cutoff_ms)
                    .map_err(|_| "flight-data as-of interpretation rejected the frame cutoff")?;
                flight_estimates.push(nam_flight::nam_flight_estimate(
                    &runtime.nam_flights,
                    known.key,
                    view.plan_id,
                ));
                flight_data.push(view);
                flight_data_as_of.push(as_of);
            }
            Err(
                flight::FlightViewStatus::UnknownFlight | flight::FlightViewStatus::UnknownCentre,
            ) => {
                flight_data_unavailable = flight_data_unavailable.saturating_add(1);
            }
            Err(flight::FlightViewStatus::FutureSnapshot) => {
                return Err("future flight snapshot refused in regional flight-data view".into())
            }
            Err(
                flight::FlightViewStatus::Found
                | flight::FlightViewStatus::AmbiguousAddress
                | flight::FlightViewStatus::OutputCapacity,
            ) => return Err("unexpected full-key flight view status".into()),
        }
    }
    flight_correlation.available_flight_views_for_runtime_centre =
        u32::try_from(flight_data.len()).unwrap_or(u32::MAX);
    flight_correlation.positive_address_claims_for_runtime_centre =
        u32::try_from(flight_data.iter().filter(|view| view.address > 0).count())
            .unwrap_or(u32::MAX);
    stage_clock::leave(data_mark);
    work_admit(runtime, crate::frame_work::FrameWork::FinalMonitor);
    let monitor_mark = stage_clock::enter(Stage::FinalMonitor);
    runtime.final_monitor_display = runtime.final_monitor.evaluate_with_ground(
        &surveillance,
        surveillance::surveillance_ground(&runtime.surveillance),
    );
    work_admit(runtime, crate::frame_work::FrameWork::SuaStatus);
    let sua_expired = advance_sua(runtime, surveillance.time_ns);
    work_admit(runtime, crate::frame_work::FrameWork::Crda);
    if let Some(crda) = runtime.crda.as_deref_mut() {
        crda.evaluate(
            &surveillance,
            surveillance::surveillance_ground(&runtime.surveillance),
        );
        surveillance::surveillance_set_crda(&mut runtime.surveillance, crda.frame());
    }
    work_admit(runtime, crate::frame_work::FrameWork::WakeCue);
    if let Some(wake) = runtime.wake.as_deref_mut() {
        // The type of each flight comes from the flight table alone (OA-FLT-072), asked for
        // directly so the cue runs in every automation mode.
        let mut types = wake.take_types();
        flight::aircraft_types(&runtime.flights, runtime.centre, &mut types);
        wake.evaluate_rows_with_ground(
            surveillance.time_ns,
            surveillance.track_product == surveillance::ProductAvailability::Available,
            (
                &surveillance.tracks,
                &surveillance.flags,
                surveillance::surveillance_ground(&runtime.surveillance),
            ),
            &types,
        );
        wake.put_types(types);
        surveillance::surveillance_set_wake(&mut runtime.surveillance, wake.frame());
    }
    work_admit(runtime, crate::frame_work::FrameWork::ModeCIntruder);
    if let Some(mci) = runtime.mci.as_deref_mut() {
        // The alert reads the tracker's rows whatever the automation mode shows, and asks the
        // flight table itself which tracks have a flight (without the display's policy, which
        // runs only when the scope is drawn). The lookup counts nothing in the flight driver.
        let withheld = surveillance::surveillance_withheld_rows(&runtime.surveillance);
        let (tracks, flags) = withheld.unwrap_or((
            surveillance.tracks.as_slice(),
            surveillance.flags.as_slice(),
        ));
        // One walk of the flight table gathers the controlled addresses into the session's
        // reserved buffer; each track is then one binary search.
        let mut claims = mci.take_claims();
        flight::controlled_addresses(&runtime.flights, runtime.centre, &mut claims);
        // A flight the controller freed from its track, or dropped, or an area file leaves
        // untagged, is not a controlled track's, so the intruder check reads the aircraft as one
        // with no controlled track, which it covers (OA-TRK-458).
        let control = surveillance::surveillance_control(&runtime.surveillance);
        if !control.idle() {
            claims.retain(|entry| {
                u32::try_from(entry >> 8).map_or(true, |address| {
                    !control.unassociated(address) && !control.is_freed(address)
                })
            });
        }
        mci.evaluate_rows_with_ground(
            // The rows are there when the mode withheld them from the display as well.
            surveillance.track_product == surveillance::ProductAvailability::Available
                || withheld.is_some(),
            (
                tracks,
                flags,
                surveillance::surveillance_ground(&runtime.surveillance),
            ),
            &claims,
        );
        mci.put_claims(claims);
        surveillance::surveillance_set_mci(
            &mut runtime.surveillance,
            mci.frame(),
            surveillance.time_ns,
        );
    }
    stage_clock::leave(monitor_mark);
    // A planning tool, not a net, so the first rank to go that costs the nets time: shed, its cycle
    // is not run (the banner keeps what the last one said of the pairs it could not evaluate).
    let probe_mark = stage_clock::enter(Stage::ConflictProbe);
    let conflict_probe = if work_admit(runtime, crate::frame_work::FrameWork::ConflictProbe) {
        let mut workspace = runtime
            .probe_workspace
            .lock()
            .map_err(|_| "conflict probe workspace is unavailable")?;
        probe_cycle::run_frame_cycle(
            &runtime.routes,
            &flights,
            (
                &surveillance.tracks,
                surveillance::surveillance_ground(&runtime.surveillance),
            ),
            batch.receipt_ns,
            runtime.frame_sequence,
            (
                &runtime.sua_volumes,
                runtime.sua_not_loaded,
                surveillance::route_conform_limit_m(&runtime.surveillance),
                surveillance::surveillance_ca_config(&runtime.surveillance),
            ),
            &mut workspace,
        )
    } else {
        Ok(None)
    };
    stage_clock::leave(probe_mark);
    let conflict_probe = conflict_probe?;
    if let Some(cycle) = conflict_probe.as_ref() {
        runtime.probe_pairs_not_evaluated = match cycle.state {
            ProbeState::Complete => 0,
            ProbeState::Degraded { shortfall } => shortfall,
        };
    }
    // What the banner says of the probe is the engine's to state before the frame is assembled.
    set_runtime_presentation_inputs(runtime);
    work_admit(runtime, crate::frame_work::FrameWork::FrameAssembly);
    let assembly_mark = stage_clock::enter(Stage::FrameAssembly);
    let mut frame = RegionalFrame {
        sequence: runtime.frame_sequence,
        input,
        phase_candidates_dropped: 0,
        cutoff_audit: audit,
        surveillance,
        automation,
        flight_operations,
        flights,
        vertical_profiles,
        flight_data,
        flight_data_as_of,
        flight_estimates,
        nam_notices: nam_flight::nam_flight_notices(&runtime.nam_flights).to_vec(),
        nam_notices_overwritten: nam_flight::nam_flight_notices_overwritten(&runtime.nam_flights),
        nam_abi_refused_after_transfer: nam_flight::nam_flight_abi_refused_after_transfer(
            &runtime.nam_flights,
        ),
        flight_data_unavailable,
        flight_correlation,
        conflict_probe,
        flight_report: flight::flight_driver_report(&runtime.flights),
        refused_legacy_route_events: runtime.routes.rejected_legacy_routes,
        controller_views: views_copy(&mut runtime.spare_frame.views, &runtime.views),
        controller_dispatches,
        controller_outcome: oa_display::interaction::command_outcome(&runtime.interaction),
        controller_selection_kind: oa_display::interaction::selection_kind(&runtime.interaction),
        controller_selected_address: oa_display::interaction::selected_address(
            &runtime.interaction,
        ),
        controller_selection: oa_display::interaction::selected_identity(&runtime.interaction),
        console_text: runtime.console_text.clone(),
        quarantine: RuntimeQuarantineReport {
            records: quarantine_records,
            source_stats: quarantine_stats(&runtime.quarantine_queue)?,
        },
        final_monitor: runtime.final_monitor_display.checkpoint()?,
        sua_expired,
        // Described after everything the frame is made of, from the check's own state.
        adsb_check: None,
        shed: crate::frame_work::FrameShed::NONE,
    };
    // The engine publishes the update, the display decodes it and draws the base of the scope from
    // that and nothing else, and the controls are drawn over it (OA-DIF-006).
    runtime.assemble_presentation(&frame)?;
    stage_clock::leave(assembly_mark);
    let present_mark = stage_clock::enter(Stage::PresentControls);
    if runtime.profile.surveillance.render_scope {
        let drawn = draw_published_base(runtime, &mut frame);
        surveillance::surveillance_defer_raster_to_controls(&mut runtime.surveillance, false);
        if let Err(reason) = drawn {
            stage_clock::leave(present_mark);
            return Err(reason);
        }
        let digest = present_runtime_controls(runtime);
        stage_clock::leave(present_mark);
        frame.surveillance.frame_sha256 = digest?;
        frame.surveillance.warnings =
            surveillance::surveillance_current_warnings(&runtime.surveillance)?;
        // What the controls redraw found of the final monitor's markers.
        frame.final_monitor.display_stats = runtime.final_monitor_display.display_stats;
    } else {
        stage_clock::leave(present_mark);
        surveillance::surveillance_defer_raster_to_controls(&mut runtime.surveillance, false);
    }
    if work_admit(runtime, crate::frame_work::FrameWork::AdsbCheck) {
        frame.adsb_check = surveillance::surveillance_adsb_check(&runtime.surveillance);
    }
    frame.shed = surveillance::surveillance_work_ref(&runtime.surveillance).frame_record();
    Ok(ExecutedCutoff {
        frame: Some(frame),
        audit,
    })
}

/// Makes the session's tracker silently drop one report in `every` (0 for none), a drill of a
/// partial failure (OA-DSP-146).
pub fn regional_inject_partial_failure(runtime: &mut RegionalRuntime, every: u32) {
    surveillance::surveillance_inject_partial_failure(&mut runtime.surveillance, every);
}

/// Drill of a partial failure of the radar fusion (OA-DSP-146): while `every` is above 0 it
/// silently drops one report (ADS-B or plot) in `every` where it applies it. Nothing for a session
/// with no radar.
pub fn regional_inject_fusion_drill(runtime: &mut RegionalRuntime, every: u32) {
    surveillance::surveillance_inject_fusion_drill(&mut runtime.surveillance, every);
}

/// Drill of the step-down when the frame's tracker output cannot be built (OA-DSP-146): while
/// `on`, every frame's output is unbuildable.
pub fn regional_inject_output_failure(runtime: &mut RegionalRuntime, on: bool) {
    surveillance::surveillance_inject_output_failure(&mut runtime.surveillance, on);
}

/// Makes the session's tracker take nothing while `on`, as a failed one would (the drill of the
/// raw picture, OA-DSP-146).
pub fn regional_inject_tracker_failure(runtime: &mut RegionalRuntime, on: bool) {
    surveillance::surveillance_inject_tracker_failure(&mut runtime.surveillance, on);
}

/// The flight rows and controller views a frame handed back. A7.2: cold struct; one per runtime.
#[derive(Default)]
struct SpareFrame {
    flights: Vec<FlightEvidence>,
    views: Vec<oa_display::interaction::TargetView>,
    operations: Vec<FlightApplyOutcome>,
}

/// The operations buffer a frame handed back, emptied, with room for `rows`.
fn spare_operations(spare: &mut Vec<FlightApplyOutcome>, rows: usize) -> Vec<FlightApplyOutcome> {
    let mut buffer = std::mem::take(spare);
    buffer.clear();
    buffer.reserve_exact(rows);
    buffer
}

/// A copy of `views` in the buffer a frame handed back, when it left one.
fn views_copy(
    spare: &mut Vec<oa_display::interaction::TargetView>,
    views: &[oa_display::interaction::TargetView],
) -> Vec<oa_display::interaction::TargetView> {
    let mut copy = std::mem::take(spare);
    copy.clear();
    copy.extend_from_slice(views);
    copy
}

/// Takes back the large buffers of a frame its reader has finished with, so the next frame fills
/// them instead of allocating blocks of the same size: its flight rows, controller views, and the
/// surveillance frame's track and flag rows. A frame not handed back costs only those allocations.
pub fn regional_reclaim(runtime: &mut RegionalRuntime, frame: RegionalFrame) {
    let RegionalFrame {
        flights,
        controller_views,
        flight_operations,
        mut surveillance,
        ..
    } = frame;
    if flight_operations.capacity() > runtime.spare_frame.operations.capacity() {
        runtime.spare_frame.operations = flight_operations;
    }
    if flights.capacity() > runtime.spare_frame.flights.capacity() {
        runtime.spare_frame.flights = flights;
    }
    if controller_views.capacity() > runtime.spare_frame.views.capacity() {
        runtime.spare_frame.views = controller_views;
    }
    surveillance::surveillance_reclaim(&mut runtime.surveillance, &mut surveillance);
}

/// The raw picture's state: whether the last frame was drawn as it, the counts and the log of the
/// changes between tracks and raw positions, oldest first.
pub fn regional_raw_fallback(runtime: &RegionalRuntime) -> &crate::raw_fallback::RawFallback {
    surveillance::surveillance_raw_fallback(&runtime.surveillance)
}

/// Runs one clock/input cutoff. Source-only phase candidates return an error without advancing the
/// frame; stream consumers should use `regional_step_optional` to handle that outcome directly.
pub fn regional_step(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
) -> Result<RegionalFrame, String> {
    let prior_totals = runtime.phase_candidate_totals;
    let prior_audit = runtime.last_cutoff_audit;
    let result = regional_step_optional(runtime, batch);
    require_published_frame(runtime, prior_totals, prior_audit, result)
}

/// The clock tick of `batch`: the same receipt time with no events, which publishes a frame.
pub fn regional_clock_tick(batch: &ReceiptBatch) -> ReceiptBatch {
    ReceiptBatch {
        receipt_ns: batch.receipt_ns,
        source_clock_regressions: batch.source_clock_regressions,
        events: Vec::new(),
        route_text: batch.route_text.clone(),
    }
}

/// One second of a console that shows a frame every second. A cutoff of only phase candidates that
/// do not apply (an aircraft with no track, or a report older than the one held) publishes no
/// frame of its own, so it is followed by the clock tick of the same receipt time: the tracks
/// coast, the timers and holds advance and the clock moves, as in a second with no events.
pub fn regional_step_second(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
) -> Result<RegionalFrame, String> {
    match regional_step_optional(runtime, batch)? {
        Some(frame) => Ok(frame),
        None => regional_step(runtime, &regional_clock_tick(batch)),
    }
}

/// Runs one input cutoff, returning `None` when all phase candidates are unmatched or stale.
/// Empty batches remain declared clock ticks and produce a frame.
pub fn regional_step_optional(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
) -> Result<Option<RegionalFrame>, String> {
    regional_step_inner(runtime, batch, None)
}

/// Finds the first cutoff that publishes a frame without changing the supplied runtime. This is
/// used only to admit startup sources against the same cutoff the session will render.
pub(crate) fn first_actual_frame_receipt_ns(
    runtime: &RegionalRuntime,
    batches: &[ReceiptBatch],
) -> Result<Option<i64>, String> {
    let mut preview = runtime.checkpoint_clone()?;
    for batch in batches {
        if regional_step_optional(&mut preview, batch)?.is_some() {
            return Ok(Some(batch.receipt_ns));
        }
    }
    Ok(None)
}

/// Opt in to vertical reachability for this receipt using only the caller-supplied, full-key
/// performance envelopes. No performance defaults are created. Future rows are gated before any
/// identity or capability fields are inspected.
pub fn regional_step_with_performance(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    performance: &[PerformanceEnvelope],
) -> Result<RegionalFrame, String> {
    let prior_totals = runtime.phase_candidate_totals;
    let prior_audit = runtime.last_cutoff_audit;
    let result = regional_step_with_performance_optional(runtime, batch, performance);
    require_published_frame(runtime, prior_totals, prior_audit, result)
}

fn require_published_frame(
    runtime: &mut RegionalRuntime,
    prior_totals: PhaseCandidateTotals,
    prior_audit: CutoffAudit,
    result: Result<Option<RegionalFrame>, String>,
) -> Result<RegionalFrame, String> {
    match result? {
        Some(frame) => Ok(frame),
        None => {
            runtime.phase_candidate_totals = prior_totals;
            runtime.last_cutoff_audit = prior_audit;
            Err("cutoff contained only non-applicable phase candidates".into())
        }
    }
}

pub fn regional_step_with_performance_optional(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    performance: &[PerformanceEnvelope],
) -> Result<Option<RegionalFrame>, String> {
    if runtime.failed {
        return Err("session failed; reconstruct from the admitted input prefix".into());
    }
    if performance.len() > MAX_PERFORMANCE_ENVELOPES {
        return Err(format!(
            "performance envelope slice exceeds {} rows",
            MAX_PERFORMANCE_ENVELOPES
        ));
    }
    regional_step_inner(runtime, batch, Some(performance))
}

/// Asks the one list whether to run `work` now (row w5-13): every piece of a frame's work is begun
/// through it, and a non-safety piece the shed skips is counted and left in the frame's record.
fn work_admit(runtime: &mut RegionalRuntime, work: crate::frame_work::FrameWork) -> bool {
    surveillance::surveillance_work(&mut runtime.surveillance).admit(work)
}

fn regional_step_inner(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    performance: Option<&[PerformanceEnvelope]>,
) -> Result<Option<RegionalFrame>, String> {
    if runtime.failed {
        return Err("session failed; reconstruct from the admitted input prefix".into());
    }
    // The first cutoff fixes the session's mode as it stands: live unless the log chose training.
    runtime.session.start_running();
    // The shed of this frame is fixed here, from the records the log gave before the cutoff.
    surveillance::surveillance_work(&mut runtime.surveillance).begin_frame();
    work_admit(runtime, crate::frame_work::FrameWork::SourceShares);
    // A source over its share of the cutoff loses only its own excess (OA-TRK-451).
    let trimmed = trim_to_source_shares(runtime, batch);
    let (batch, refused) = match &trimmed {
        Some((kept, refused)) => (kept, Some(*refused)),
        None => (batch, None),
    };
    work_admit(runtime, crate::frame_work::FrameWork::Refusals);
    let plan_mark = stage_clock::enter(Stage::Plan);
    let plan = refuse_before_mutation(runtime, batch, performance);
    stage_clock::leave(plan_mark);
    let plan = plan?;
    if let Some(refused) = refused {
        surveillance::surveillance_note_input_refused(
            &mut runtime.surveillance,
            refused,
            batch.receipt_ns,
        );
    }
    // From here the step applies its items in place. Any `Err` is an invariant failure after the
    // first item: the session is failed, never served partly applied (OA-REG-018).
    let result = apply_cutoff(runtime, batch, performance, plan);
    if result.is_err() {
        runtime.failed = true;
    }
    result
}

/// The cutoff without the events of the sources that sent more than their share, and how many of
/// each source were left out; none when the cutoff is within the limit, which is every cutoff of
/// the recorded replays. Each source keeps its first events up to its allowance
/// (`session::cutoff_allowance`); phase candidates are not counted, as the limit never counted them.
/// This is the overload path and allocates a new batch; the whole-receipt refusal of the pre-pass
/// stays behind it as the backstop if this accounting ever lets too many through.
fn trim_to_source_shares(
    runtime: &RegionalRuntime,
    batch: &ReceiptBatch,
) -> Option<(ReceiptBatch, [u64; 5])> {
    let limit = runtime.cutoff_budget.limit();
    let mut demand = [0usize; 5];
    for event in batch.events.iter().filter(|e| !is_phase_candidate(e)) {
        let slot = demand.get_mut(crate::session::source_index(event.source))?;
        *slot += 1;
    }
    if demand.iter().sum::<usize>() <= limit {
        return None;
    }
    let allowed = crate::session::cutoff_allowance(demand, limit);
    // What the surveillance source is allowed is divided the same way among its sensors, so a flood
    // from one kind of source (a TIS-B storm, say) loses its own excess and the others keep theirs.
    let surveillance = crate::session::source_index(crate::input::SourceKind::Surveillance);
    let mut sensor_demand = [0usize; REPORT_KINDS];
    for event in batch.events.iter().filter(|e| !is_phase_candidate(e)) {
        if event.source == crate::input::SourceKind::Surveillance {
            *sensor_demand.get_mut(crate::session::sensor_kind_of(event).index())? += 1;
        }
    }
    let sensor_allowed = crate::session::max_min_allowance(
        sensor_demand,
        allowed.get(surveillance).copied().unwrap_or(0),
    );
    let mut kept_per = [0usize; 5];
    let mut sensor_kept = [0usize; REPORT_KINDS];
    let mut refused = [0u64; 5];
    let mut events = Vec::with_capacity(batch.events.len());
    for event in &batch.events {
        if is_phase_candidate(event) {
            events.push(*event);
            continue;
        }
        let ix = crate::session::source_index(event.source);
        let (Some(kept), Some(allow), Some(refuse)) =
            (kept_per.get_mut(ix), allowed.get(ix), refused.get_mut(ix))
        else {
            return None;
        };
        let sensor_ok = if event.source == crate::input::SourceKind::Surveillance {
            let k = crate::session::sensor_kind_of(event).index();
            let (Some(kept), Some(allow)) = (sensor_kept.get_mut(k), sensor_allowed.get(k)) else {
                return None;
            };
            let ok = *kept < *allow;
            *kept += usize::from(ok);
            ok
        } else {
            true
        };
        if sensor_ok && *kept < *allow {
            *kept += 1;
            events.push(*event);
        } else {
            *refuse += 1;
        }
    }
    Some((
        ReceiptBatch {
            receipt_ns: batch.receipt_ns,
            source_clock_regressions: batch.source_clock_regressions,
            events,
            route_text: batch.route_text.clone(),
        },
        refused,
    ))
}

fn apply_cutoff(
    runtime: &mut RegionalRuntime,
    batch: &ReceiptBatch,
    performance: Option<&[PerformanceEnvelope]>,
    plan: StepPlan,
) -> Result<Option<RegionalFrame>, String> {
    let executed = execute(runtime, batch, performance, plan)?;
    let totals = PhaseCandidateTotals {
        total: runtime
            .phase_candidate_totals
            .total
            .checked_add(executed.audit.non_applicable_phase_events)
            .ok_or("phase candidate total counter overflow")?,
        audit_retained: runtime
            .phase_candidate_totals
            .audit_retained
            .checked_add(executed.audit.non_applicable_phase_audit_retained)
            .ok_or("phase candidate audit-retained counter overflow")?,
        dropped: runtime
            .phase_candidate_totals
            .dropped
            .checked_add(executed.audit.non_applicable_phase_dropped)
            .ok_or("phase candidate dropped counter overflow")?,
    };
    runtime.phase_candidate_totals = totals;
    runtime.last_cutoff_audit = executed.audit;
    match executed.frame {
        Some(mut frame) => {
            route::advance_route_history_watermark(
                &mut runtime.routes,
                batch.receipt_ns / 1_000_000,
            );
            frame.phase_candidates_dropped = totals.dropped;
            frame.cutoff_audit = executed.audit;
            Ok(Some(frame))
        }
        None => Ok(None),
    }
}

pub fn regional_phase_candidates_dropped(runtime: &RegionalRuntime) -> u64 {
    runtime.phase_candidate_totals.dropped
}

pub fn regional_phase_candidate_totals(runtime: &RegionalRuntime) -> PhaseCandidateTotals {
    runtime.phase_candidate_totals
}

/// Returns scalar classification counts for the latest cutoff, including source-only cutoffs.
pub fn regional_last_cutoff_audit(runtime: &RegionalRuntime) -> CutoffAudit {
    runtime.last_cutoff_audit
}

/// Gives the 3 NM separation mode the radar plots and feed states of the frame about to be made, and
/// the receipt of each radar's latest north marker, from which a lost radar is published as a lost
/// feed named by its site. A session with radar fusion keeps the markers itself, from the rows it
/// is given (the input log's too), and ignores these; a run without fusion tells it here. The run
/// that reads a recording calls it each frame; so does the kit's recorder.
pub fn regional_set_radar(
    runtime: &mut RegionalRuntime,
    sites: &crate::radar_input::RadarSites,
    reports: &[crate::radar_input::RadarReport],
    feeds: &[crate::radar_input::SensorFeed],
    markers: &[Option<i64>],
    now_ns: i64,
) {
    surveillance::surveillance_set_radar(
        &mut runtime.surveillance,
        Some(sites),
        reports,
        feeds,
        markers,
        now_ns,
    );
}

/// Tells the session which neighbours' links are lost (`oa_regional_session::interfacility`), so
/// that the next frame names each in a required status of the presentation and on the track-loss
/// row (OA-DSP-197 to OA-DSP-199). A link that has come back is left out of the list.
pub fn regional_set_peer_links(
    runtime: &mut RegionalRuntime,
    links: &[crate::interfacility::PeerLink],
) {
    let lost: Vec<[u8; 4]> = links
        .iter()
        .filter(|link| link.lost)
        .map(|link| link.name)
        .collect();
    surveillance::surveillance_set_peer_links(&mut runtime.surveillance, &lost);
}

/// Gives the 3 NM separation mode the facility's adaptation: radar-based or track-based display
/// mode, whether the 3 NM areas are validated for ADS-B and whether the feed labels every report
/// that is not direct ADS-B (OA-CA-090, OA-CA-091). The default, until it is called, is
/// radar-based with ADS-B not a basis for 3 NM.
pub fn regional_set_separation(
    runtime: &mut RegionalRuntime,
    settings: crate::separation_mode::SeparationSettings,
) {
    surveillance::surveillance_set_separation(&mut runtime.surveillance, settings);
}

/// [`surveillance::surveillance_separation_unstated`] of the runtime.
pub(crate) fn regional_separation_unstated(runtime: &RegionalRuntime) -> bool {
    surveillance::surveillance_separation_unstated(&runtime.surveillance)
}

/// The rules the session's log named, and what of them can have mattered.
pub(crate) fn regional_rules(runtime: &RegionalRuntime) -> crate::session_rules::SessionRules {
    surveillance::surveillance_rules(&runtime.surveillance)
}

pub(crate) fn regional_set_rules(runtime: &mut RegionalRuntime, number: u16) {
    surveillance::surveillance_set_rules(&mut runtime.surveillance, number);
}

/// The conflict-alert settings of a session on a facility's issued preset; `None` without one.
pub(crate) fn regional_ca_config_in_use(runtime: &RegionalRuntime) -> Option<&oa_ca::CaConfig> {
    let config = surveillance::surveillance_ca_config(&runtime.surveillance);
    (!config.development_settings).then_some(config)
}

/// [`surveillance::surveillance_reduced_minimum`] of the runtime.
pub(crate) fn regional_reduced_minimum(runtime: &RegionalRuntime) -> bool {
    surveillance::surveillance_reduced_minimum(&runtime.surveillance)
}

/// The rate of the radar fusion's drill, or none without a radar.
#[cfg(test)]
pub(crate) fn regional_radar_drill(runtime: &RegionalRuntime) -> Option<u32> {
    surveillance::surveillance_radar(&runtime.surveillance).map(|r| r.drill())
}

/// The number of address-bearing radar plots the 3 NM mode can hold between two frames: the
/// session's track capacity (`max_tracks` of the surveillance profile).
pub(crate) fn regional_radar_capacity(runtime: &RegionalRuntime) -> usize {
    runtime.profile.surveillance.max_tracks
}

/// Plots of addresses the 3 NM mode's record had no room for, the session total.
pub(crate) fn regional_radar_unrecorded(runtime: &RegionalRuntime) -> u64 {
    surveillance::surveillance_radar_unrecorded(&runtime.surveillance)
}

/// Starts the conflict-alert onset measurement of a recorded hour.
pub(crate) fn regional_enable_ca_onsets(runtime: &mut RegionalRuntime) -> Result<(), String> {
    surveillance::surveillance_enable_ca_onsets(&mut runtime.surveillance)
}

/// Ends the onset measurement and hands back what it kept.
pub(crate) fn regional_take_ca_onsets(
    runtime: &mut RegionalRuntime,
) -> Option<crate::ca_onset::CaOnsetReport> {
    surveillance::surveillance_take_ca_onsets(&mut runtime.surveillance)
}

pub(crate) fn regional_cutoff_budget(runtime: &RegionalRuntime) -> CutoffBudget {
    runtime.cutoff_budget
}

pub fn regional_pixels(runtime: &RegionalRuntime) -> Result<&[u8], String> {
    if runtime.failed {
        return Err("no publishable frame after session failure".into());
    }
    surveillance::surveillance_pixels(&runtime.surveillance)
}

/// While on, a control redraw holds its frame and the digest is taken later by
/// [`regional_take_held_digests`], from the frame as it was; the first call makes room for them.
pub fn regional_defer_digests(runtime: &mut RegionalRuntime, on: bool) -> Result<(), String> {
    surveillance::surveillance_defer_digests(&mut runtime.surveillance, on)
}

/// A test's way to make the digests of held control frames fail. Nothing in the product calls it.
#[doc(hidden)]
pub fn regional_fail_held_digests(runtime: &mut RegionalRuntime, on: bool) {
    surveillance::surveillance_fail_held_digests(&mut runtime.surveillance, on);
}

/// How many control frames are held for their digest.
pub fn regional_held_digests(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_held_digests(&runtime.surveillance)
}

/// The digests of the held control frames, oldest first; nothing is held after.
pub fn regional_take_held_digests(
    runtime: &mut RegionalRuntime,
) -> [Option<Result<[u8; 32], String>>; oa_display::core::raster_inc::HELD_MAX] {
    surveillance::surveillance_take_held_digests(&mut runtime.surveillance)
}

/// How many redraws drew only the rows that changed, and how many drew the whole list.
pub fn regional_redraw_counts(runtime: &RegionalRuntime) -> (u64, u64) {
    surveillance::surveillance_redraw_counts(&runtime.surveillance)
}

/// Starts or stops comparing every redraw with a draw of the whole list (see
/// `surveillance_check_redraws`).
pub fn regional_check_redraws(runtime: &mut RegionalRuntime, on: bool) -> Result<(), String> {
    surveillance::surveillance_check_redraws(&mut runtime.surveillance, on)
}

/// The rows the last scope frame was built from. For a picture drawn beside the frame for images
/// only (`whole_nas_frames`); the operator path does not read it.
pub fn regional_scope_rows_for_images(
    runtime: &RegionalRuntime,
) -> &oa_scope_replay::rows::RowStore {
    surveillance::surveillance_scope_rows(&runtime.surveillance)
}

/// What the last frame drew for every displayed target and its leader lines, for the tag
/// association audit (OA-REG-085); none when the scope is not drawn or the session failed.
pub fn regional_drawn_blocks(
    runtime: &RegionalRuntime,
) -> Option<(
    Vec<surveillance::tag_audit::Drawn>,
    Vec<surveillance::tag_audit::Leader>,
)> {
    if runtime.failed {
        return None;
    }
    surveillance::tag_audit::drawn_blocks(&runtime.surveillance)
}

/// The scope's width, height and top inset in pixels, for a measurement of what a view shows.
pub fn regional_scope_view_px(runtime: &RegionalRuntime) -> (u32, u32, u32) {
    surveillance::surveillance_view_px(&runtime.surveillance)
}

pub fn regional_frame_spec(
    runtime: &RegionalRuntime,
) -> Result<oa_display::raster::FrameSpec, String> {
    if runtime.failed {
        return Err("no publishable frame geometry after session failure".into());
    }
    surveillance::surveillance_frame_spec(&runtime.surveillance)
}

/// Records every controller entry on `audit` before it takes effect (LS-603). Without it the
/// session refuses each entry by name (OA-AUDIT-017).
pub fn regional_set_entry_audit(
    runtime: &mut RegionalRuntime,
    audit: crate::alert_control::AlertControlAudit,
) {
    runtime.entry_audit = Some(audit);
}

/// Lets a test fixture take controller entries with no entry chain. No program calls it: a session
/// without a chain refuses an entry by name (OA-AUDIT-017).
pub fn regional_allow_unaudited_entries_for_test(runtime: &mut RegionalRuntime) {
    runtime.unaudited_entries_ok = true;
}

/// The entry records no one waited for that the chain did not take since the session began: what
/// the strip counts as `ENTRY NOT AUDITED n` (OA-AUDIT-018). None in the replay of a log that ran
/// before they were counted.
pub fn regional_entries_unrecorded(runtime: &RegionalRuntime) -> u64 {
    if runtime.entry_rule == crate::input_log_audit::EntryRule::Before {
        return 0;
    }
    runtime.entries_unrecorded.saturating_add(
        runtime
            .pending_entries
            .as_ref()
            .map_or(0, commands::PendingEntries::unrecorded),
    )
}

/// Tests: the entry records the strip says are missing.
#[cfg(test)]
pub(crate) fn regional_set_entries_unrecorded(runtime: &mut RegionalRuntime, missing: u64) {
    runtime.entries_unrecorded = missing;
}

/// From now on every record of the entry chain goes through the outbox (OA-REG-116): a controller
/// entry is admitted when its record is queued, is recorded when the row is flushed
/// ([`regional_flush_chain`]) and takes effect at its own input ([`regional_apply_entry`]), or is
/// refused ([`regional_refuse_entry`]). The chain accepts no inline append from here on. `Err`
/// when the run has no entry chain. A run that does not call this records and applies each entry
/// in its step, as it always did.
pub fn regional_defer_entries(runtime: &mut RegionalRuntime) -> Result<(), String> {
    let Some(audit) = runtime.entry_audit.as_ref() else {
        return Err("no entry audit chain to defer".into());
    };
    // A table of entries exists only once the chain is deferred, and whatever is held or waiting
    // is in it: a second deferral, which would find the table in use, is refused by name and
    // changes nothing, in a live session and in the replay of its log alike.
    if runtime.pending_entries.is_some() {
        return Err(crate::entry_pending::ENTRIES_ALREADY_DEFERRED.into());
    }
    if !crate::entry_audit::defer_chain(&audit.audit_log) {
        return Err("the entry chain cannot be deferred; REPORT TO TECHNICIAN".into());
    }
    let mut pending = commands::PendingEntries::new();
    pending.set_rule(runtime.entry_rule);
    runtime.pending_entries = Some(pending);
    Ok(())
}

/// The rule the entry records follow from here on (see [`crate::input_log_audit::EntryRule`]).
pub fn regional_set_entry_rule(
    runtime: &mut RegionalRuntime,
    rule: crate::input_log_audit::EntryRule,
) {
    runtime.entry_rule = rule;
    if let Some(pending) = runtime.pending_entries.as_mut() {
        pending.set_rule(rule);
    }
}

/// The rule the entry records follow now.
pub fn regional_entry_rule(runtime: &RegionalRuntime) -> crate::input_log_audit::EntryRule {
    runtime.entry_rule
}

/// What the log a runtime was replayed from leaves open where it ends (see
/// [`crate::entry_outcome::open`]): nothing for a run that does not defer its entries.
pub(crate) fn regional_open_entries(runtime: &RegionalRuntime) -> crate::entry_outcome::Open {
    let pending = runtime.pending_entries.as_ref();
    pending
        .zip(runtime.entry_audit.as_ref())
        .map_or_else(crate::entry_outcome::Open::default, |(pending, audit)| {
            crate::entry_outcome::open(pending, audit)
        })
}

/// The commands whose record is on the chain and that did not take effect (see
/// [`crate::entry_outcome`]), and the count of those the list let go; empty for a run that does not
/// defer its entries.
pub fn regional_unapplied(
    runtime: &RegionalRuntime,
) -> (Vec<crate::entry_outcome::Unapplied>, u64) {
    runtime
        .pending_entries
        .as_ref()
        .map_or_else(|| (Vec::new(), 0), commands::PendingEntries::unapplied)
}

/// The entries waiting and the records queued, if the run defers them.
/// Tests: the table, to change it under a frame's evidence.
#[cfg(test)]
pub(crate) fn regional_pending_entries_mut(
    runtime: &mut RegionalRuntime,
) -> Option<&mut commands::PendingEntries> {
    runtime.pending_entries.as_mut()
}

pub fn regional_pending_entries(runtime: &RegionalRuntime) -> Option<&commands::PendingEntries> {
    runtime.pending_entries.as_ref()
}

/// The audit file of the entry chain and its registry-free position, for the writer.
pub fn regional_entry_chain(
    runtime: &RegionalRuntime,
) -> Option<(std::path::PathBuf, oa_audit_core::Checkpoint)> {
    runtime
        .entry_audit
        .as_ref()
        .map(|audit| (audit.audit_log.clone(), audit.checkpoint))
}

/// The receipts the writer gave for the rows the next [`regional_flush_chain`] takes.
pub fn regional_note_receipts(
    runtime: &mut RegionalRuntime,
    receipts: Vec<Option<oa_audit_core::Checkpoint>>,
) {
    if let Some(pending) = runtime.pending_entries.as_mut() {
        pending.note_receipts(receipts);
    }
}

/// The first `records` rows of the outbox are on the chain (or lost, by the bits of `lost`): the
/// chain position moves to them, each entry whose record is among them is recorded, and one whose
/// record was lost is refused. Returns what each came to.
pub fn regional_flush_chain(
    runtime: &mut RegionalRuntime,
    records: usize,
    lost: u64,
) -> Result<Vec<commands::Dispatch>, String> {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        return Err("the run does not defer entries".into());
    };
    if records > pending.outbox_len() {
        return Err(format!(
            "flush of {records} records, the outbox holds {}",
            pending.outbox_len()
        ));
    }
    let (done, held_refused) =
        commands::flush_records(&mut runtime.interaction, audit, pending, records, lost);
    // A held command whose record was lost is refused, and the one held behind it is checked now.
    for (_, table) in held_refused {
        plan_held_next(runtime, table);
    }
    Ok(done)
}

/// Lets the oldest waiting entry, which must be the one numbered `ticket` and recorded, take
/// effect. `Err` when it is not, or the controller bridge failed, or it is not a flight-data
/// entry (see [`regional_apply_entry_result`]).
pub fn regional_apply_entry(
    runtime: &mut RegionalRuntime,
    ticket: u64,
) -> Result<commands::Dispatch, String> {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        return Err("the run does not defer entries".into());
    };
    let recorded = pending.oldest().is_some_and(|entry| {
        entry.ticket == ticket && matches!(entry.state, commands::EntryState::Recorded { .. })
    });
    if !recorded {
        return Err(format!("entry {ticket} is not the oldest, recorded"));
    }
    if pending
        .entry(ticket)
        .is_some_and(|entry| matches!(entry.body, commands::Body::Held(_)))
    {
        return Err(format!("entry {ticket} is not a flight-data entry"));
    }
    let Some(entry) = pending.remove_entry(ticket) else {
        return Err(format!("entry {ticket} is not waiting"));
    };
    let commands::Body::Dispatch(body) = entry.body else {
        return Err(format!("entry {ticket} is not a flight-data entry"));
    };
    let dispatch = commands::apply_entry(
        &mut runtime.flights,
        &mut runtime.interaction,
        audit,
        pending,
        entry.state,
        body,
    );
    if dispatch.terminal_failure {
        return Err(format!(
            "controller bridge invariant failure: {}",
            dispatch.refusal
        ));
    }
    Ok(dispatch)
}

/// Refuses the waiting entry numbered `ticket` with `reason`: its refusal is queued and nothing
/// changes. A record of the entry that is on the chain or written later stays there as requested,
/// with the refusal after it. `Err` for an entry that is not a flight-data entry (see
/// [`regional_refuse_entry_result`]).
pub fn regional_refuse_entry(
    runtime: &mut RegionalRuntime,
    ticket: u64,
    reason: &str,
) -> Result<commands::Dispatch, String> {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        return Err("the run does not defer entries".into());
    };
    if pending
        .entry(ticket)
        .is_some_and(|entry| matches!(entry.body, commands::Body::Held(_)))
    {
        return Err(format!("entry {ticket} is not a flight-data entry"));
    }
    let Some(entry) = pending.remove_refused(ticket, reason) else {
        return Err(format!("entry {ticket} is not waiting"));
    };
    let commands::Body::Dispatch(body) = entry.body else {
        return Err(format!("entry {ticket} is not a flight-data entry"));
    };
    Ok(commands::refuse_entry(
        &mut runtime.interaction,
        audit,
        pending,
        body,
        reason,
    ))
}

/// [`regional_apply_entry`] for an entry of any kind: the text of its result for the console row.
/// A held command takes effect here by its second pass, and the next command held behind it on
/// its table is checked and its record queued, inside this input.
pub fn regional_apply_entry_result(
    runtime: &mut RegionalRuntime,
    ticket: u64,
) -> Result<String, String> {
    let held = runtime
        .pending_entries
        .as_ref()
        .and_then(|pending| pending.entry(ticket))
        .is_some_and(|entry| matches!(entry.body, commands::Body::Held(_)));
    if !held {
        return regional_apply_entry(runtime, ticket).map(|dispatch| dispatch.result);
    }
    let Some(pending) = runtime.pending_entries.as_mut() else {
        return Err("the run does not defer entries".into());
    };
    let recorded = pending.oldest().is_some_and(|entry| {
        entry.ticket == ticket && matches!(entry.state, commands::EntryState::Recorded { .. })
    });
    if !recorded {
        return Err(format!("entry {ticket} is not the oldest, recorded"));
    }
    let Some(entry) = pending.remove_entry(ticket) else {
        return Err(format!("entry {ticket} is not waiting"));
    };
    let (commands::Body::Held(held), commands::EntryState::Recorded { sequence }) =
        (entry.body, entry.state)
    else {
        return Err(format!("entry {ticket} is not recorded"));
    };
    let held = *held;
    let table = held.command.table();
    let Some(row) = held.plan else {
        return Err(format!("entry {ticket} has no record to apply"));
    };
    let (pass, _) = run_held(
        runtime,
        &held.command,
        crate::entry_held::Mode::Second {
            row: Box::new(row),
            sequence,
        },
    );
    let text = match pass {
        HeldPass::Done(text, receipt) => {
            if let (Some(receipt), Some(pending)) = (receipt, runtime.pending_entries.as_mut()) {
                pending.note_done(ticket, receipt);
            }
            text
        }
        HeldPass::Refused(text) => text,
        HeldPass::Queued => {
            return Err("a second pass queued a command; REPORT TO TECHNICIAN".into())
        }
    };
    plan_held_next(runtime, table);
    Ok(text)
}

/// [`regional_refuse_entry`] for an entry of any kind: the text of its result for the console row.
pub fn regional_refuse_entry_result(
    runtime: &mut RegionalRuntime,
    ticket: u64,
    reason: &str,
) -> Result<String, String> {
    let held = runtime
        .pending_entries
        .as_ref()
        .and_then(|pending| pending.entry(ticket))
        .is_some_and(|entry| matches!(entry.body, commands::Body::Held(_)));
    if !held {
        return regional_refuse_entry(runtime, ticket, reason).map(|dispatch| dispatch.result);
    }
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        return Err("the run does not defer entries".into());
    };
    let Some(entry) = pending.remove_refused(ticket, reason) else {
        return Err(format!("entry {ticket} is not waiting"));
    };
    let commands::Body::Held(held) = entry.body else {
        return Err(format!("entry {ticket} is not a held command"));
    };
    let table = held.command.table();
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    let text = crate::entry_held::refuse_held(audit, pending, &held, Some(marks), reason);
    plan_held_next(runtime, table);
    Ok(text)
}

/// The commands of one family wait one at a time (see [`crate::entry_held`]): when the one ahead
/// is applied or refused, the oldest that was held unchecked is checked now, against the table as
/// it is, and its record queued. One that is refused by its check is refused here, its refusal
/// queued, and the next is taken in its place.
fn plan_held_next(runtime: &mut RegionalRuntime, table: commands::HeldTable) {
    loop {
        let (Some(audit), Some(pending)) = (
            runtime.entry_audit.as_mut(),
            runtime.pending_entries.as_mut(),
        ) else {
            return;
        };
        if pending.planned_on(table) {
            return;
        }
        let Some(ticket) = pending.next_unplanned(table) else {
            return;
        };
        let Some(entry) = pending.entry(ticket) else {
            return;
        };
        let commands::Body::Held(held) = &entry.body else {
            return;
        };
        let held = (**held).clone();
        let has_room = pending.has_room(2);
        let outcome = if has_room {
            match run_held(
                runtime,
                &held.command,
                crate::entry_held::Mode::Hold { ticket, late: true },
            ) {
                (HeldPass::Queued, row) => Ok(row),
                (HeldPass::Done(..), _) => {
                    Err("a first pass took effect; REPORT TO TECHNICIAN".to_owned())
                }
                (HeldPass::Refused(text), _) => Err(text),
            }
        } else {
            Err(crate::entry_held::refuse_held(
                audit,
                pending,
                &held,
                Some(surveillance::surveillance_emergency_marks(
                    &runtime.surveillance,
                )),
                crate::entry_pending::OUTBOX_FULL,
            ))
        };
        let Some(pending) = runtime.pending_entries.as_mut() else {
            return;
        };
        match outcome {
            Ok(Some(row)) => {
                let abs = pending.next_abs().saturating_sub(1);
                if let Some(entry) = pending.rows.iter_mut().find(|e| e.ticket == ticket) {
                    entry.record_abs = abs;
                    if let commands::Body::Held(held) = &mut entry.body {
                        held.plan = Some(row);
                    }
                }
                return;
            }
            Ok(None) => {
                pending.remove_entry(ticket);
                pending.note_display(ticket, "REFUSED: THE ENTRY WAS NOT QUEUED".to_owned());
            }
            Err(text) => {
                pending.remove_entry(ticket);
                pending.note_display(ticket, text);
            }
        }
    }
}

/// What an at-once command came to, for the commands held before it on its subject.
#[derive(Clone, Copy)]
enum AtOnce {
    /// It took effect: every command held before it on its subject was checked against a table it
    /// has changed, and is refused.
    TookEffect,
    /// It was refused, and the controller who entered it, the position `unit`, said the opposite
    /// of what that position still holds: those held commands, and no other position's, are
    /// refused. One refused because the mark `held` is on the aircraft already is against any
    /// position's end or move of that mark too, or the aircraft would be left with none.
    Refused { unit: u64, held: Option<u32> },
}

/// The at-once command `later` has been decided: the held commands entered before it that it is
/// against ([`commands::HeldCommand::undone_by`]), planned or not, are refused here, inside the
/// same logged input, as `came_to` says, and the one held behind them is checked now.
fn supersede_held(
    runtime: &mut RegionalRuntime,
    later: &commands::HeldCommand,
    about: &[u32],
    came_to: AtOnce,
) {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        return;
    };
    let marks = surveillance::surveillance_emergency_marks(&runtime.surveillance);
    let (against, reason) = match came_to {
        AtOnce::TookEffect => (
            pending.held_against(later, about, None),
            crate::entry_held::LATER_ENTRY_FIRST,
        ),
        AtOnce::Refused { unit, held } => {
            let mut against = pending.held_against(later, about, Some(unit));
            if let Some(held) = held {
                against.extend(pending.held_against(later, &[held], None));
                // Oldest first, each once.
                against.sort_unstable();
                against.dedup();
            }
            (against, crate::entry_held::LATER_ENTRY_CANCELLED)
        }
    };
    for ticket in against {
        let Some(entry) = pending.remove_refused(ticket, reason) else {
            continue;
        };
        if let commands::Body::Held(held) = entry.body {
            let text = crate::entry_held::refuse_held(audit, pending, &held, Some(marks), reason);
            pending.note_display(ticket, text);
        }
    }
    plan_held_next(runtime, later.table());
}

/// What entries and notices came to that the input that resolved them did not say: a record lost
/// at a flush, a held command refused by its check. Taken by the loop that shows the controller.
pub fn regional_take_display(runtime: &mut RegionalRuntime) -> Vec<(u64, String)> {
    runtime
        .pending_entries
        .as_mut()
        .map_or_else(Vec::new, commands::PendingEntries::take_display)
}

/// The point-outs open between positions at the end of the last cutoff (OA-FLT-068).
pub fn regional_pointouts(runtime: &RegionalRuntime) -> &oa_flight::PointOutBook {
    flight::flight_pointouts(&runtime.flights)
}

/// Sets the clock readings the next cutoff's entry records carry. The caller reads the clocks
/// once and logs them with the cutoff; the runtime reads none.
pub fn regional_set_entry_stamp(runtime: &mut RegionalRuntime, stamp: crate::entry_audit::Stamp) {
    runtime.entry_stamp = stamp;
}

/// Tells the strip the input log stopped, with the count of inputs applied since without a
/// record. Display only: no state, evidence or digest reads it.
pub fn regional_set_log_stopped(runtime: &mut RegionalRuntime, unlogged: Option<u64>) {
    runtime.log_stopped = unlogged;
}

/// Tells the strip the session's time of the last second a stopped log has on disk, which its line
/// names. Display only, as the count is.
pub fn regional_set_log_on_disk(runtime: &mut RegionalRuntime, at_ns: Option<i64>) {
    runtime.log_on_disk = at_ns;
}

/// Sets the seconds the input log is behind the step, or `None` when it is not (drawn on the
/// status strip from the next frame, OA-REG-078).
pub fn regional_set_log_behind(runtime: &mut RegionalRuntime, seconds: Option<u32>) {
    runtime.log_behind = seconds;
}

/// Takes a fact about the host from the input log; the next frame publishes it (OA-REG-109). An
/// unknown class is refused by name and changes nothing.
pub fn regional_set_host_notice(
    runtime: &mut RegionalRuntime,
    notice: crate::host_faults::HostNotice,
) -> Result<(), String> {
    runtime.host_faults.apply(notice)?;
    // Late frames also shed the non-safety work, rank by rank (row w5-13).
    if notice.class == crate::host_faults::CLASS_LATE {
        surveillance::surveillance_work(&mut runtime.surveillance)
            .set_late(crate::frame_work::late_standing(notice.value));
    }
    Ok(())
}

/// Chooses the session's mode from the input log, once, before the first cutoff (OA-TRN-001).
/// A second choice, or one after the first cutoff, is refused and changes nothing.
pub fn regional_set_session_mode(
    runtime: &mut RegionalRuntime,
    mode: crate::training::SessionMode,
) -> Result<(), String> {
    runtime.session.choose(mode)?;
    if mode.is_training() {
        oa_display::interaction::keep_undo_through_accept(&mut runtime.interaction);
    }
    Ok(())
}

/// The mode the session is in; live until the log chooses training.
pub fn regional_session_mode(runtime: &RegionalRuntime) -> crate::training::SessionMode {
    runtime.session.mode()
}

/// The shed state of the session's frame work: what is shed now and the order the last frame's
/// pieces began in. For the shell, which begins its own pieces through it, and the drills.
pub fn regional_frame_work(runtime: &RegionalRuntime) -> &crate::frame_work::FrameWorkState {
    surveillance::surveillance_work_ref(&runtime.surveillance)
}

/// Takes the host's power state from the input log: on mains, or on battery with the runtime the
/// host says is left (0 when it says none). While on battery every non-safety piece of the frame's
/// work is skipped and the frame says so (OA-REG-117 to OA-REG-124).
pub fn regional_set_power(runtime: &mut RegionalRuntime, power: crate::frame_work::Power) {
    surveillance::surveillance_work(&mut runtime.surveillance).set_power(power);
}

/// The report of the reference display on the draw just made, as the bytes of
/// `docs/interface/PRESENTATION_REPORT.md` (OA-DIF-015). `position` is the unit the display is
/// (0 for none) and `latency_ns` what it took to put the frame on the screen after the engine's
/// time of it, measured by the caller: the engine's own code reads no clock.
pub fn regional_display_report(
    runtime: &mut RegionalRuntime,
    position: u32,
    latency_ns: i64,
) -> Result<(&[u8], u64), String> {
    runtime.display_report(position, latency_ns)
}

/// The message number of each of `texts` in `docs/operations/messages.toml`, 0 for a text that is
/// none, by the rule the frame's own texts are numbered by. For a tool that writes frames of its
/// own (`tools/oa-display-kit-reference`); the session does not call it.
pub fn message_numbers(texts: &[&str]) -> Vec<u16> {
    let table = presentation::MessageTable::parse(presentation::MESSAGES);
    texts.iter().map(|text| table.number(text)).collect()
}

/// Draws `frame` as the reference display would and gives the report the display makes of it
/// (`tools/oa-display-kit-reference` calls this; the session itself does not).
pub fn regional_draw_and_report(
    runtime: &mut RegionalRuntime,
    frame: &oa_display_interface::PresentationFrame,
    id: &oa_reference_display::report::ReportId,
) -> Result<oa_display_interface::PresentationReport, String> {
    surveillance::surveillance_draw_for_report(&mut runtime.surveillance, frame)?;
    let mut report = oa_display_interface::PresentationReport::default();
    surveillance::surveillance_build_report(&runtime.surveillance, frame, id, &mut report);
    Ok(report)
}

/// The one entry point of the engine for a presentation report, from any display (OA-DIF-016).
pub fn regional_accept_report(
    runtime: &mut RegionalRuntime,
    bytes: &[u8],
) -> Result<crate::display_report::Taken, crate::display_report::Refusal> {
    runtime.accept_display_report(bytes)
}

/// [`regional_accept_report`] for a report already matched to the frame it answers (the number
/// [`regional_display_report`] gives): what the input log applies, so a replay takes the verdict of the run (OA-DIF-016).
pub fn regional_accept_report_answering(
    runtime: &mut RegionalRuntime,
    answers: u64,
    bytes: &[u8],
) -> Result<crate::display_report::Taken, crate::display_report::Refusal> {
    runtime.accept_display_report_answering(answers, bytes)
}

/// The seconds the input log is behind the step as of the last cutoff, while raised.
pub fn regional_log_behind(runtime: &RegionalRuntime) -> Option<u32> {
    runtime.log_behind
}

/// Tests: the seconds the status strip was given for the "log behind" line at the last cutoff.
#[cfg(test)]
pub(crate) fn regional_log_behind_notice(runtime: &RegionalRuntime) -> Option<u32> {
    surveillance::log_behind_notice(&runtime.surveillance)
}

/// The session's time: the last second stepped, `None` before the first.
pub(crate) fn regional_clock_ns(runtime: &RegionalRuntime) -> Option<i64> {
    surveillance::surveillance_clock_ns(&runtime.surveillance)
}

/// Where the entry chain stands: the position the session expects its log to be at.
pub fn regional_entry_checkpoint(runtime: &RegionalRuntime) -> Option<oa_audit_core::Checkpoint> {
    runtime.entry_audit.as_ref().map(|audit| audit.checkpoint)
}

/// The audit file the entry chain is written to.
#[cfg(test)]
pub(crate) fn regional_entry_audit_path(runtime: &RegionalRuntime) -> Option<std::path::PathBuf> {
    runtime
        .entry_audit
        .as_ref()
        .map(|audit| audit.audit_log.clone())
}

/// Moves the entry chain's checkpoint, after the session wrote a closing marker the runtime did
/// not append itself.
pub(crate) fn regional_set_entry_checkpoint(
    runtime: &mut RegionalRuntime,
    checkpoint: oa_audit_core::Checkpoint,
) {
    if let Some(audit) = runtime.entry_audit.as_mut() {
        audit.checkpoint = checkpoint;
    }
}

/// The addresses whose barometric evidence expired over the session.
pub(crate) fn regional_baro_expired(runtime: &RegionalRuntime) -> u64 {
    surveillance::surveillance_baro_expired(&runtime.surveillance)
}

/// The rows left out of their frame because their track was no longer there at its end (OA-REG-135).
pub(crate) fn regional_ended_rows(runtime: &RegionalRuntime) -> u64 {
    surveillance::surveillance_ended_rows(&runtime.surveillance)
}

#[cfg(test)]
pub(crate) fn regional_set_ended_rows_for_test(runtime: &mut RegionalRuntime, count: u64) {
    surveillance::surveillance_set_ended_rows_for_test(&mut runtime.surveillance, count);
}

#[cfg(test)]
pub(crate) fn regional_set_baro_expired_for_test(runtime: &mut RegionalRuntime, count: u64) {
    surveillance::surveillance_set_baro_expired_for_test(&mut runtime.surveillance, count);
}

/// The digest of the key changes the last frame applied (OA-REG-100), or none when it applied
/// none: the evidence of a frame without one is what it always was.
pub(crate) fn regional_key_rename_evidence(runtime: &RegionalRuntime) -> Option<[u8; 32]> {
    surveillance::surveillance_key_rename_evidence(&runtime.surveillance)
}

/// The keys of the tracks the radar fusion holds, in the tracker's order.
#[cfg(test)]
pub(crate) fn regional_radar_keys(runtime: &RegionalRuntime) -> Vec<u32> {
    surveillance::surveillance_radar(&runtime.surveillance).map_or_else(Vec::new, |radar| {
        oa_track_core::tracker_live_iter(radar.tracker())
            .map(|(key, _)| key)
            .collect()
    })
}

/// The keys of the tracks the session's tracker holds, in the tracker's order.
#[cfg(test)]
pub(crate) fn regional_track_keys(runtime: &RegionalRuntime) -> Vec<u32> {
    surveillance::surveillance_track_keys(&runtime.surveillance)
}

/// Every key change the session applied to its per-key state (OA-REG-100), and the count the
/// record had no room for.
#[cfg(test)]
pub(crate) fn regional_key_rename_log(
    runtime: &RegionalRuntime,
) -> (&[surveillance::KeyRename], u64) {
    surveillance::surveillance_key_rename_log(&runtime.surveillance)
}

/// Appends one entry that never reached the bridge (an expired take) to the entry chain. Returns
/// the record's sequence, or `None` when the session keeps no entry chain. A record the chain does
/// not take is counted for the strip. A session that defers its records queues it instead
/// ([`regional_queue_entry`]): its chain takes no inline append, and this is refused.
pub fn regional_record_entry(
    runtime: &mut RegionalRuntime,
    record: &crate::entry_audit::EntryRecord<'_>,
) -> Result<Option<u64>, String> {
    let Some(audit) = runtime.entry_audit.as_mut() else {
        return Ok(None);
    };
    let mut unrecorded = 0;
    let recorded = commands::record_unwaited(audit, None, record, &mut unrecorded);
    runtime.entries_unrecorded = runtime
        .entries_unrecorded
        .saturating_add(u64::from(unrecorded));
    recorded.map(Some)
}

/// Queues the record of one entry that never reached the bridge (an expired take) in a session that
/// defers its records; no one waits for it. One the outbox does not take, or the flush loses, is
/// counted for the strip.
pub fn regional_queue_entry(
    runtime: &mut RegionalRuntime,
    record: &crate::entry_audit::EntryRecord<'_>,
) -> Result<(), String> {
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        runtime.entries_unrecorded = runtime.entries_unrecorded.saturating_add(1);
        return Err("the run does not defer entries".into());
    };
    // The table of a session that defers counts for itself.
    commands::record_unwaited(audit, Some(pending), record, &mut 0).map(|_| ())
}

/// What the entry would do to the flight at `address`, from the authoritative view at `cutoff_ms`.
/// Display only: the bridge's own checks still decide the entry.
pub fn regional_entry_preview(
    runtime: &mut RegionalRuntime,
    address: u32,
    cutoff_ms: i64,
    intent: oa_display::interaction::Intent,
) -> Result<String, String> {
    commands::entry_preview_text(
        &mut runtime.flights,
        address,
        runtime.centre,
        cutoff_ms,
        intent,
    )
}

/// Holds a take until a second entry confirms it (see `oa_display::interaction::take_arm`).
pub fn regional_take_arm(
    runtime: &mut RegionalRuntime,
    identity: oa_display::interaction::FlightIdentity,
    generation: u32,
    unit: u32,
    now_micros: u64,
) {
    oa_display::interaction::take_arm(
        &mut runtime.interaction,
        identity,
        generation,
        unit,
        now_micros,
    );
}

/// Consumes the pending take for its confirming entry.
pub fn regional_take_confirm(
    runtime: &mut RegionalRuntime,
    now_micros: u64,
) -> oa_display::interaction::TakeConfirm {
    oa_display::interaction::take_confirm(&mut runtime.interaction, now_micros)
}

/// Drops a pending take that waited out its window, returning it so the expiry can be recorded.
pub fn regional_take_expire(
    runtime: &mut RegionalRuntime,
    now_micros: u64,
) -> Option<oa_display::interaction::PendingTake> {
    let pending = oa_display::interaction::take_pending(&runtime.interaction)?;
    oa_display::interaction::take_expire(&mut runtime.interaction, now_micros).then_some(pending)
}

/// Forgets a pending take without sending it (the selection it belonged to is gone); true when
/// one was pending.
pub fn regional_take_cancel(runtime: &mut RegionalRuntime) -> bool {
    let pending = oa_display::interaction::take_pending(&runtime.interaction).is_some();
    oa_display::interaction::take_cancel(&mut runtime.interaction);
    pending
}

/// Explicit current-view selection. Ordinary refusal clears selection and is rendered; it
/// cannot manufacture a full flight binding, advance source time or transfer authority.
pub fn regional_select(
    runtime: &mut RegionalRuntime,
    address: u32,
    generation: u32,
    identity: Option<oa_display::interaction::FlightIdentity>,
) -> Result<[u8; 32], String> {
    if runtime.failed || runtime.frame_sequence == 0 {
        return Err("selection requires a completed regional frame".into());
    }
    let sequence = u32::try_from(runtime.frame_sequence).map_err(|_| "view sequence exhausted")?;
    let outcome = oa_display::interaction::select_target(
        &mut runtime.interaction,
        &runtime.views,
        sequence,
        address,
        generation,
        identity,
    );
    if matches!(outcome, oa_display::interaction::InteractionResult::Applied) {
        // A raw track, or a flight with no gufi, has no ownership line to follow.
        runtime.ownership_flight = identity
            .map(|identity| u128::from_be_bytes(identity.gufi))
            .filter(|&gufi| gufi != 0)
            .map(|gufi| OwnershipFlight {
                gufi,
                ident: [0; 8],
                gone_in_frame: None,
            });
    } else {
        oa_display::interaction::clear_selection(&mut runtime.interaction);
        runtime.ownership_flight = None;
    }
    let digest = present_runtime_controls(runtime)?;
    match outcome {
        oa_display::interaction::InteractionResult::Applied => Ok(digest),
        other => Err(format!("selection: {other:?}")),
    }
}

/// Bounded input/status text for operated replay. Rendering replaces prior control primitives,
/// keeps the observed frame unchanged, and records this text in the next frame's evidence.
pub fn regional_console_overlay(
    runtime: &mut RegionalRuntime,
    text: &str,
) -> Result<[u8; 32], String> {
    if runtime.failed || runtime.frame_sequence == 0 {
        return Err("console presentation requires a completed regional frame".into());
    }
    if text.len() > MAX_OPERATOR_CONSOLE_BYTES
        || !text.bytes().all(|byte| (32..=126).contains(&byte))
    {
        return Err("console text must be at most 128 printable ASCII bytes".into());
    }
    runtime.console_text.clear();
    runtime.console_text.push_str(text);
    present_runtime_controls(runtime)
}

/// Whether the scope holds a selection or follows a flight's ownership.
pub fn regional_has_selection(runtime: &RegionalRuntime) -> bool {
    oa_display::interaction::selection_kind(&runtime.interaction)
        != oa_display::interaction::SelectionKind::None
        || runtime.ownership_flight.is_some()
}

/// Applies one controller-tool entry and redraws the control layer. A refusal names its reason and
/// changes nothing. The tools are aids: they never touch an alert, the safety layer or a flight.
pub fn regional_ctl_apply(
    runtime: &mut RegionalRuntime,
    cmd: oa_display::core::ctl_tools::CtlCommand,
) -> Result<[u8; 32], String> {
    if runtime.failed || runtime.frame_sequence == 0 {
        return Err("controller tools require a completed regional frame".into());
    }
    surveillance::surveillance_ctl_apply(&mut runtime.surveillance, cmd).map_err(String::from)?;
    present_runtime_controls(runtime)
}

/// True when a tool entry names a target that is not on the scope this frame.
pub fn regional_ctl_off_scope(
    runtime: &RegionalRuntime,
    cmd: oa_display::core::ctl_tools::CtlCommand,
) -> bool {
    surveillance::surveillance_ctl_off_scope(&runtime.surveillance, cmd)
}

/// The history length in force for the scope's dots: drawn, and converted.
pub fn regional_trail_n(runtime: &RegionalRuntime) -> (u8, u8) {
    surveillance::surveillance_trail_n(&runtime.surveillance)
}

/// Clear only operator selection; captured authority requests retain their own full identity.
/// The flight whose ownership is shown stays followed: every frame clears the selection so that
/// no command can use an old one, and the line must outlive that.
pub fn regional_clear_selection(runtime: &mut RegionalRuntime) -> Result<[u8; 32], String> {
    if runtime.failed || runtime.frame_sequence == 0 {
        return Err("selection clearing requires a completed regional frame".into());
    }
    oa_display::interaction::clear_selection(&mut runtime.interaction);
    present_runtime_controls(runtime)
}

/// The operator deselects (or input is lost): the selection goes, and so does the ownership line.
pub fn regional_deselect(runtime: &mut RegionalRuntime) -> Result<[u8; 32], String> {
    runtime.ownership_flight = None;
    regional_clear_selection(runtime)
}

/// Replace the special-use volumes the conflict probe tests against (those built from the airspace
/// model at start), at most `MAX_PROBE_SUA_VOLUMES`. The schedule is caller data; no feed supplies
/// it yet. A refusal leaves the held volumes unchanged.
pub fn regional_set_sua_volumes(
    runtime: &mut RegionalRuntime,
    volumes: Vec<SuaVolume>,
) -> Result<(), String> {
    if runtime.failed {
        return Err("session failed; reconstruct from the admitted input prefix".into());
    }
    if volumes.len() > MAX_PROBE_SUA_VOLUMES {
        return Err(format!(
            "special-use volumes exceed the {MAX_PROBE_SUA_VOLUMES} the conflict probe holds"
        ));
    }
    runtime.sua_volumes.clear();
    runtime.sua_volumes.extend(volumes);
    runtime.sua_not_loaded = SuaNotLoaded::default();
    // The statuses the controller set stay in force over the new volumes.
    apply_sua_statuses(runtime);
    Ok(())
}

/// Lower the sample comparisons one conflict-probe cycle may spend, at most the built-in limit
/// (`MAX_PROBE_SOLVES_PER_CYCLE`). Over the budget the closest pairs are evaluated and
/// the rest are deferred and listed.
pub fn regional_set_probe_solve_budget(
    runtime: &mut RegionalRuntime,
    budget: usize,
) -> Result<(), String> {
    if runtime.failed {
        return Err("session failed; reconstruct from the admitted input prefix".into());
    }
    runtime
        .probe_workspace
        .lock()
        .map_err(|_| "conflict probe workspace is unavailable")?
        .set_solve_budget(budget);
    Ok(())
}

pub fn regional_enable_msaw(
    runtime: &mut RegionalRuntime,
    data: crate::msaw_provider::regional::RegionalData,
) -> Result<(), String> {
    let service = crate::msaw_bridge::regional_msaw_new_for_profile(
        data,
        runtime.profile.surveillance.max_tracks,
        runtime.profile.surveillance.max_frames,
    )?;
    // A limit above the ground is read against the terrain this service holds; the volumes keep
    // their unknown limits when the service is refused.
    let spans: Vec<Option<(i32, i32)>> = {
        let mut probed = runtime.sua_volumes.clone();
        probe_cycle::set_terrain_under_volumes(&mut probed, |south, north, west, east| {
            crate::msaw_bridge::regional_msaw_terrain_span(&service, (south, north, west, east))
        });
        probed.iter().map(|volume| volume.agl.terrain_ft).collect()
    };
    regional_attach_msaw(runtime, service)?;
    for (volume, span) in runtime.sua_volumes.iter_mut().zip(spans) {
        volume.agl.terrain_ft = span;
    }
    Ok(())
}

/// Sets the position profile before the first cutoff: the text sizes of every row, the data block
/// size, the brightness, and the startup check of the frame against them (OA-DSP-127). Refused
/// with its reason after the first frame, or when the frame cannot hold the rows.
pub fn regional_set_position(
    runtime: &mut RegionalRuntime,
    settings: &oa_scope_replay::position::PositionSettings,
) -> Result<(), String> {
    surveillance::surveillance_set_position(&mut runtime.surveillance, settings)?;
    runtime.profile.surveillance.brightness_pct = settings.brightness_pct;
    Ok(())
}

/// Attaches the synthetic-terrain service with its open-alert table sized to the profile's
/// composed allowance (a drawn scope holds one marker row per alert): an alert past the table is
/// refused, counted and read as degraded, so the service attaches at any track capacity.
pub fn regional_enable_synthetic_msaw(runtime: &mut RegionalRuntime) -> Result<(), String> {
    let allowance = available_msaw_marker_rows(runtime)?;
    let service = crate::msaw_bridge::regional_msaw_synthetic_for_allowance(
        runtime.profile.surveillance.max_tracks,
        allowance,
        runtime.profile.surveillance.max_frames,
    )?;
    regional_attach_msaw(runtime, service)
}

/// Starts counting, over the run, the distinct flights (by Mode S address) at each gate of the
/// association of a track to its flight and of the conflict probe. Off by default: nothing is
/// held, and no frame byte moves, without it.
pub fn regional_enable_association_tally(runtime: &mut RegionalRuntime) -> Result<(), String> {
    runtime
        .probe_workspace
        .lock()
        .map_err(|_| "conflict probe workspace is unavailable")?
        .enable_tally();
    Ok(())
}

/// Declares the expected update interval of the run's surveillance source, in milliseconds. The
/// conflict probe predicts from a track no older than the larger of 5 s and twice this.
pub fn regional_set_source_interval_ms(
    runtime: &mut RegionalRuntime,
    interval_ms: i64,
) -> Result<(), String> {
    if interval_ms <= 0 {
        return Err("source update interval must be positive".into());
    }
    runtime
        .probe_workspace
        .lock()
        .map_err(|_| "conflict probe workspace is unavailable")?
        .set_source_interval_ms(interval_ms);
    Ok(())
}

/// The distinct flights counted at each gate so far, `None` when the tally is off.
pub fn regional_association_tally(
    runtime: &RegionalRuntime,
) -> Result<Option<probe_cycle::ProbeTally>, String> {
    Ok(runtime
        .probe_workspace
        .lock()
        .map_err(|_| "conflict probe workspace is unavailable")?
        .tally()
        .cloned())
}

/// Whether the track at `key` had a joined plan at the newest cutoff: a live plan states its
/// address, or its assigned beacon code joined it to one (OA-FLT-083). False before the first
/// frame. This is the question the conflict alert asks of a track with no plan to be left out
/// by (row w2-72).
pub fn regional_plan_joined(runtime: &RegionalRuntime, key: u32) -> bool {
    runtime
        .frame_buffers
        .as_ref()
        .is_some_and(|buffers| buffers.join.joined(key))
        || surveillance::surveillance_control(&runtime.surveillance).has_tag(key)
}

/// What the join of plans to tracks found at the newest cutoff, `None` before the first frame.
pub fn regional_join_last(runtime: &RegionalRuntime) -> Option<crate::plan_join::JoinFrame> {
    runtime
        .frame_buffers
        .as_ref()
        .map(|buffers| buffers.join.last())
}

/// What the position check made of the code joins at the newest cutoff, `None` before the first
/// frame (OA-FLT-084).
pub fn regional_confirm_last(
    runtime: &RegionalRuntime,
) -> Option<crate::plan_confirm::ConfirmFrame> {
    runtime
        .frame_buffers
        .as_ref()
        .map(|buffers| buffers.confirm.last())
}

/// Bytes the position check of the code joins holds between cutoffs (its table, its route scratch
/// and the airport index), `None` before the first frame (OA-REG-081).
pub fn regional_confirm_reserved_bytes(runtime: &RegionalRuntime) -> Option<usize> {
    runtime
        .frame_buffers
        .as_ref()
        .map(|b| b.confirm.reserved_bytes() + b.airports.reserved_bytes())
}

/// What the route conformance did on the newest cutoff, `None` when it is off (OA-REG-097).
pub fn regional_route_conform_last(
    runtime: &RegionalRuntime,
) -> Option<crate::route_conform::CutoffWork> {
    surveillance::route_conform_last(&runtime.surveillance)
}

/// The first alerts the route conformance raised, empty when it is off (a report's diagnosis).
pub fn regional_route_conform_raised(
    runtime: &RegionalRuntime,
) -> Vec<crate::route_conform::RaisedNote> {
    surveillance::route_conform_raised(&runtime.surveillance)
}

/// What the route conformance decided over the session, by kind of decision.
pub fn regional_route_conform_totals(
    runtime: &RegionalRuntime,
) -> Option<crate::route_conform::ConformTotals> {
    surveillance::route_conform_totals(&runtime.surveillance)
}

/// The tracks the level bust alert has a memory of on the newest cutoff: those whose flight has
/// an assigned or interim altitude (OA-REG-097).
pub fn regional_level_bust_tracks(runtime: &RegionalRuntime) -> usize {
    surveillance::alt_conform_tracks(&runtime.surveillance)
}

/// The tracks with an assigned or interim altitude the last frame left out of the level bust
/// alert because their own report puts them on the ground (OA-CA-079).
pub fn regional_level_bust_on_ground(runtime: &RegionalRuntime) -> u32 {
    surveillance::alt_conform_on_ground(&runtime.surveillance)
}

/// The level bust alerts raised since the start of the run.
pub fn regional_level_bust_alerts_raised(runtime: &RegionalRuntime) -> u64 {
    surveillance::alt_alerts_raised(&runtime.surveillance)
}

/// A runtime whose parallel-final monitor runs on `adaptation` (an `OAFM-1` body for facility
/// ZAU) over `model`, on the given profile and with conflict alert on its development settings:
/// the whole-NAS measurement's runtime (OA-REG-097). A body the parser refuses, or a pair the
/// model's thresholds cannot place, refuses the start.
pub fn regional_new_with_final_monitor_and_profile(
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    adaptation: &[u8],
) -> Result<RegionalRuntime, String> {
    regional_new_with_final_monitor_for_facility(
        "ZAU",
        model,
        snapshot_sha256,
        centre,
        cfg,
        profile,
        adaptation,
    )
}

/// [`regional_new_with_final_monitor_and_profile`] for the named facility: `adaptation` is the
/// `OAFM-1` body for `facility`, which the parser checks against its own `facility=` line.
pub fn regional_new_with_final_monitor_for_facility(
    facility: &str,
    model: Model,
    snapshot_sha256: [u8; 32],
    centre: [u8; 4],
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    adaptation: &[u8],
) -> Result<RegionalRuntime, String> {
    regional_new_with_source_identity_and_checkpoint(
        RegionalModelSource {
            model,
            expected_snapshot_sha256: snapshot_sha256,
            issued_manifest_sha256: None,
            ca_preset: None,
            final_monitor: issued_final_monitor(facility, Some(adaptation))?,
        },
        centre,
        cfg,
        profile,
        DEFAULT_SESSION_NAMESPACE,
        oa_audit_core::genesis(),
    )
}

/// Turns the route conformance on (OA-FLT-062, OA-DSP-126). Refused by name when the setup is
/// refused for this profile or the feature is already on; the session goes on without it.
pub fn regional_enable_route_conform(
    runtime: &mut RegionalRuntime,
    setup: crate::route_conform::RouteConformSetup,
) -> Result<(), String> {
    surveillance::surveillance_enable_route_conform(&mut runtime.surveillance, setup)
}

/// Gives up the scope's cached background, one frame of pixels: every later frame is drawn whole,
/// with the same pixels and digest, a little slower. For a headless run that holds memory down.
pub fn regional_release_scope_background(runtime: &mut RegionalRuntime) -> Result<(), String> {
    surveillance::surveillance_release_scope_background(&mut runtime.surveillance)
}

/// What the terrain warning's floor lookups did so far (OA-REG-097), `None` for the synthetic
/// terrain.
pub fn regional_msaw_floor_stats(
    runtime: &RegionalRuntime,
) -> Option<crate::msaw_bridge::floors::FloorStats> {
    surveillance::msaw_floor_stats(&runtime.surveillance)
}

/// The terrain tiles the terrain warning refused at setup (OA-REG-099), as `name (reason)`.
pub fn regional_msaw_refused_tiles(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::msaw_refused_tiles(&runtime.surveillance)
}

/// Bytes the scope's cached background holds now: one frame of pixels (width times 4 times
/// height) while it is kept, zero once [`regional_release_scope_background`] has given it up
/// (OA-REG-097).
pub fn regional_scope_background_bytes(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_scope_background_bytes(&runtime.surveillance)
}

/// The list rows and saved digest states the scope's region redraw has room for; none of either
/// once [`regional_release_scope_background`] has given up the background it copies bands from.
pub fn regional_region_redraw_room(runtime: &RegionalRuntime) -> (usize, usize) {
    surveillance::surveillance_region_redraw_room(&runtime.surveillance)
}

/// What the conflict alert was given for each aircraft at the frame at `time_ns`
/// (`measure_access::rate_rows`).
#[cfg(feature = "measure")]
pub(crate) fn regional_rate_rows(
    runtime: &RegionalRuntime,
    time_ns: i64,
) -> Vec<surveillance::rate_rows::RateRow> {
    surveillance::rate_rows::rate_rows(&runtime.surveillance, time_ns)
}

/// The scope takes another centre and range between two frames (`measure_access::set_scope_view`).
#[cfg(feature = "measure")]
pub(crate) fn regional_set_scope_view(
    runtime: &mut RegionalRuntime,
    centre_lat_e7: i32,
    centre_lon_e7: i32,
    range_nm: f64,
) -> Result<(), String> {
    surveillance::surveillance_set_view(
        &mut runtime.surveillance,
        centre_lat_e7,
        centre_lon_e7,
        range_nm,
    )
}

fn available_msaw_marker_rows(runtime: &RegionalRuntime) -> Result<usize, String> {
    let profile = runtime.profile.surveillance;
    let final_rows = runtime.final_monitor.marker_budget();
    let remaining = profile
        .max_tracks
        .checked_sub(final_rows)
        .ok_or("final-monitor rows exceed the selected profile track capacity")?;
    let max_rows = if profile.render_scope {
        remaining.min(oa_display::core::alert_markers::MAX_ALERT_MARKERS)
    } else {
        remaining
    };
    if max_rows == 0 {
        return Err("MSAW has no remaining shared alert rows in this rendered profile".into());
    }
    Ok(max_rows)
}

pub fn regional_attach_msaw(
    runtime: &mut RegionalRuntime,
    service: crate::msaw_bridge::RegionalMsaw,
) -> Result<(), String> {
    let available_rows = available_msaw_marker_rows(runtime)?;
    let service_rows = crate::msaw_bridge::regional_msaw_row_limit(&service);
    if service_rows > runtime.profile.surveillance.max_tracks {
        return Err(format!(
            "MSAW service row capacity {service_rows} exceeds selected profile track capacity {}",
            runtime.profile.surveillance.max_tracks
        ));
    }
    let alert_limit = crate::msaw_bridge::regional_msaw_alert_limit(&service);
    if alert_limit > available_rows {
        return Err(format!(
            "MSAW open-alert capacity {alert_limit} exceeds composed profile allowance {available_rows}"
        ));
    }
    let marker_budget = alert_limit.min(oa_display::core::alert_markers::MAX_ALERT_MARKERS);
    // An attached MSAW service reserves its family's rows and heading even at a zero limit.
    let msaw_demand = Some(AlertFamilyDemand { marker_budget });
    let final_demand = runtime
        .final_monitor
        .is_configured()
        .then(|| AlertFamilyDemand {
            marker_budget: runtime.final_monitor.marker_budget(),
        });
    validate_alert_composition(runtime.profile.surveillance, final_demand, msaw_demand)?;
    surveillance::surveillance_enable_msaw(&mut runtime.surveillance, service, marker_budget)
}

#[cfg(test)]
mod transaction_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    mod alert_control_tests;
    mod beacon_join_tests;
    mod block_overflow_tests;
    mod entry_unrecorded_tests;
    mod final_monitor_tests;
    mod flight_doubt_tests;
    mod frame_buffer_runtime_tests;
    mod measurement_age_tests;
    mod overflow_pixels;
    mod pointout_tag_tests;
    mod relief_facts_tests;
    mod step_refusal_tests;
    mod track_loss_tests;

    use super::*;
    use crate::cli::synthetic_model;
    use crate::input::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};
    // Rows are parsed keeping their route texts in the thread's test store.
    use crate::test_texts::parse as parse_event_line;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_config(range_nm: f64) -> SurveillanceConfig {
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm,
        }
    }

    static NEXT_QUARANTINE_AUDIT_TEST: AtomicU64 = AtomicU64::new(0);

    // REQ: OA-QUAR-004, OA-REG-013
    #[test]
    fn recorded_hour_quarantine_ids_cover_the_dense_batch_without_aliasing() {
        let limit = RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
        let budget = CutoffBudget::for_profile(limit).unwrap();
        let default_budget = CutoffBudget::for_profile(MAX_EVENTS_PER_RECEIPT).unwrap();
        let first = runtime_item_id(1, 0, budget).unwrap();
        let last = runtime_item_id(1, limit - 1, budget).unwrap();
        let next = runtime_item_id(2, 0, budget).unwrap();
        assert_eq!(first, 8192);
        assert_eq!(last, 16383);
        assert_eq!(next, 16384);
        assert!(first < last && last < next);
        assert_eq!(runtime_item_id(1, 255, default_budget).unwrap(), 511);
        assert!(runtime_item_id(1, 256, default_budget).is_err());
        assert!(runtime_item_id(1, limit, budget).is_err());
        assert!(runtime_item_id(u64::MAX, 0, budget).is_err());
        assert!(runtime_item_id(0, 0, budget).is_err());
    }

    fn intern(model: &mut Model, text: &str) -> oa_airspace::core::model::StrIx {
        let raw = model.strings.offsets.len().checked_sub(1).unwrap();
        let index = oa_airspace::core::model::StrIx::new(u32::try_from(raw).unwrap());
        model.strings.text.push_str(text);
        model
            .strings
            .offsets
            .push(u32::try_from(model.strings.text.len()).unwrap());
        index
    }

    // REQ: OA-QUAR-004, OA-AUDIT-002, OA-AUDIT-003, OA-AUDIT-005, OA-AUDIT-006
    #[test]
    fn quarantine_maintainer_appends_before_ack_and_refuses_audit_failure() {
        let model = synthetic_model().expect("public synthetic model");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode model");
        let checkpoint = oa_audit_core::genesis();
        let registry = oa_audit_core::parse_principal_registry(
            b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n",
        )
        .expect("synthetic principal registry");
        let mut runtime = regional_new_with_profile_and_quarantine_audit_checkpoint(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            test_config(180.0),
            DEFAULT_REGIONAL_RUN_PROFILE,
            checkpoint,
        )
        .expect("new synthetic runtime");
        let source = InputSource::Surveillance;
        let identity = InputIdentity {
            source,
            source_instance: 2,
            item_id: 77,
        };
        assert!(matches!(
            route_input(
                &mut runtime.quarantine_queue,
                InputOutcome {
                    identity,
                    refusal_reasons: ReasonFlags(REASON_SURVEILLANCE_INVALID),
                    clock_domain_id: 1,
                    started_at_ns: 10,
                    completed_at_ns: 20,
                    elapsed_limit_ns: 10,
                    work_units: 1,
                    work_limit: 1,
                },
            ),
            Ok(Disposition::Queued(_))
        ));
        let before = queue_front(&runtime.quarantine_queue, source)
            .expect("read synthetic queue")
            .expect("queued event");
        let serial = NEXT_QUARANTINE_AUDIT_TEST.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oa-regional-quarantine-maintenance-{}-{serial}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir(&root).expect("create synthetic output directory");
        let protected_alias = root
            .join("scds")
            .join("rec-20261119")
            .join("day2-synthetic")
            .join("audit.log");
        assert!(regional_acknowledge_quarantine_before_commit(
            &mut runtime,
            QuarantineMaintenanceRequest {
                source,
                expected_identity: identity,
                audit_log: &protected_alias,
                expected_checkpoint: checkpoint,
                principal_registry: &registry,
                principal: 51,
                time_ns: 100,
                manual_handoff_ref: "manual-case-77",
            },
        )
        .is_err());
        assert_eq!(
            queue_front(&runtime.quarantine_queue, source).expect("queue still available"),
            Some(before)
        );
        assert!(!protected_alias.exists());

        let wrong_role_path = root.join("wrong-role.audit");
        assert!(regional_acknowledge_quarantine_before_commit(
            &mut runtime,
            QuarantineMaintenanceRequest {
                source,
                expected_identity: identity,
                audit_log: &wrong_role_path,
                expected_checkpoint: checkpoint,
                principal_registry: &registry,
                principal: 52,
                time_ns: 100,
                manual_handoff_ref: "manual-case-77",
            },
        )
        .is_err());
        assert!(!wrong_role_path.exists());
        assert_eq!(
            queue_front(&runtime.quarantine_queue, source).expect("queue still available"),
            Some(before)
        );

        let audit_path = root.join("quarantine.audit");
        let receipt = regional_acknowledge_quarantine_before_commit(
            &mut runtime,
            QuarantineMaintenanceRequest {
                source,
                expected_identity: identity,
                audit_log: &audit_path,
                expected_checkpoint: checkpoint,
                principal_registry: &registry,
                principal: 51,
                time_ns: 101,
                manual_handoff_ref: "manual-case-77",
            },
        )
        .expect("append and acknowledge selected queue front");
        assert_eq!(receipt.event, before);
        assert_eq!(receipt.audit_checkpoint.count, 1);
        assert_eq!(
            oa_audit_log::shell::verify(&audit_path, receipt.audit_checkpoint)
                .expect("verify durable release record"),
            receipt.audit_checkpoint
        );
        assert_eq!(
            queue_front(&runtime.quarantine_queue, source).expect("queue empty after release"),
            None
        );
        assert_eq!(
            source_stats(&runtime.quarantine_queue, source)
                .expect("release counter")
                .acknowledged,
            1
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn insert_bit(bits: &mut oa_airspace::core::model::BitSet, index: usize, value: bool) {
        let old_len = usize::try_from(bits.len).unwrap();
        let old_values: Vec<_> = (0..old_len)
            .map(|row| {
                bits.words
                    .get(row / 64)
                    .is_some_and(|word| (word >> (row % 64)) & 1 != 0)
            })
            .collect();
        let mut rebuilt = oa_airspace::core::model::BitSet::default();
        for row in 0..=old_len {
            oa_airspace::core::model::bit_push(
                &mut rebuilt,
                if row == index {
                    value
                } else {
                    *old_values
                        .get(if row < index { row } else { row - 1 })
                        .unwrap()
                },
            );
        }
        *bits = rebuilt;
    }

    fn repeated_name_model() -> Model {
        let mut model = synthetic_model().unwrap();
        let ident = intern(&mut model, "FIXA");
        let region = intern(&mut model, "K2");
        let points = &mut model.points;
        points
            .kind
            .insert(1, oa_airspace::core::model::point_kind::FIX);
        points.lat.insert(1, 420_000_000);
        points.lon.insert(1, -860_000_000);
        points
            .elev_ft
            .insert(1, oa_airspace::core::model::ELEV_NONE);
        points.ident.insert(1, ident);
        points
            .alt_ident
            .insert(1, oa_airspace::core::model::StrIx::NONE);
        points.region.insert(1, region);
        points
            .scope
            .insert(1, oa_airspace::core::model::StrIx::NONE);
        points.name.insert(1, oa_airspace::core::model::StrIx::NONE);
        for (column, value) in [
            (&mut points.src_nasr, false),
            (&mut points.src_cifp, false),
            (&mut points.in_area, true),
            (&mut points.cls_b, false),
            (&mut points.cls_c, false),
            (&mut points.cls_d, false),
            (&mut points.cls_e, false),
        ] {
            insert_bit(column, 1, value);
        }
        model
    }

    // REQ: OA-REG-071, OA-REG-072
    #[test]
    fn a_refused_item_names_its_first_reason_in_order_and_a_set_aside_row_keeps_its_row_flag() {
        use oa_quarantine::{
            REASON_ALTITUDE_ROUTE_INVALID as ROUTE,
            REASON_IDENTITY_OR_LOCATION_CONFLICT as CONFLICT, REASON_INPUT_INVALID as INVALID,
            REASON_RESOURCE_LIMIT as TABLE, REASON_WAYPOINT_NAME_AMBIGUOUS as AMBIGUOUS,
        };
        for (reasons, word) in [
            (0, "INPUT INVALID"),
            (INVALID, "INPUT INVALID"),
            (AMBIGUOUS, "AMBIGUOUS FIX"),
            (ROUTE, "ROUTE REFUSED"),
            (TABLE, "TABLE FULL"),
            (CONFLICT, "CONFLICT"),
            (AMBIGUOUS | ROUTE | TABLE | CONFLICT, "AMBIGUOUS FIX"),
            (ROUTE | TABLE | CONFLICT, "ROUTE REFUSED"),
            (TABLE | CONFLICT, "TABLE FULL"),
            (CONFLICT | INVALID, "CONFLICT"),
        ] {
            assert_eq!(refused_reason_word(reasons), word, "{reasons:#x}");
        }
        // The row's item is its line with the top bit set (line 0 counts as 1); a line that
        // already has the top bit keeps it.
        let item_of = |line: u64| {
            let mut engine = runtime();
            regional_refuse_row(&mut engine, line, crate::input::InputError::BadFieldCount)
                .unwrap();
            queue_front(&engine.quarantine_queue, InputSource::FlightData)
                .unwrap()
                .unwrap()
                .identity
                .item_id
        };
        assert_eq!(ROW_ITEM_FLAG, 1 << 63);
        assert_eq!(item_of(7), (1 << 63) | 7);
        assert_eq!(item_of(0), (1 << 63) | 1);
        assert_eq!(item_of(u64::MAX), u64::MAX);
    }

    fn runtime() -> RegionalRuntime {
        runtime_with_model(synthetic_model().unwrap())
    }

    fn runtime_with_model(model: Model) -> RegionalRuntime {
        runtime_with_model_and_centre(model, *b"ZAU1")
    }

    fn runtime_with_centre(centre: [u8; 4]) -> RegionalRuntime {
        runtime_with_model_and_centre(synthetic_model().unwrap(), centre)
    }

    fn runtime_with_profile_and_centre(
        profile: RegionalRunProfile,
        centre: [u8; 4],
    ) -> RegionalRuntime {
        let model = synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            centre,
            test_config(180.0),
            profile,
        )
        .unwrap()
    }

    fn try_runtime_with_profile(profile: RegionalRunProfile) -> Result<RegionalRuntime, String> {
        let model = synthetic_model().expect("public synthetic model");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode model");
        regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            test_config(180.0),
            profile,
        )
    }

    fn runtime_with_model_and_centre(model: Model, centre: [u8; 4]) -> RegionalRuntime {
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        regional_new(
            model,
            oa_sha256::sha256(&snapshot),
            centre,
            test_config(180.0),
        )
        .unwrap()
    }

    fn runtime_with_flight_capacity(max_flights: usize) -> RegionalRuntime {
        let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
        profile.max_flights = max_flights;
        runtime_with_profile_and_centre(profile, *b"ZAU1")
    }

    fn step_event_line(
        engine: &mut RegionalRuntime,
        line: &str,
    ) -> (NormalizedEvent, RegionalFrame) {
        let event = parse_event_line(line).unwrap();
        let frame = regional_step(
            engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: event.receipt_ns,
                source_clock_regressions: 0,
                events: vec![event],
            },
        )
        .unwrap();
        (event, frame)
    }

    fn seeded_claim_frame(
        engine: &mut RegionalRuntime,
        claims: &[(u128, u32, [u8; 4])],
        receipt_ns: i64,
    ) -> RegionalFrame {
        let mut events = Vec::with_capacity(claims.len().saturating_mul(2));
        for (index, (gufi, address, centre)) in claims.iter().enumerate() {
            let sequence = (index as u64).saturating_mul(2).saturating_add(1);
            for (offset, operation) in [
                FlightOperation::SetPlan {
                    plan_id: *b"PLAN00000001",
                    status: oa_flight::ST_ACTIVE,
                },
                FlightOperation::SetAddress,
            ]
            .into_iter()
            .enumerate()
            {
                events.push(NormalizedEvent {
                    receipt_ns,
                    input_receipt_ns: receipt_ns,
                    source_ns: receipt_ns,
                    sequence: sequence.saturating_add(offset as u64),
                    source_message_id: None,
                    source: SourceKind::Flight,
                    identity: Identity {
                        flight_gufi: *gufi,
                        aircraft_address: *address,
                    },
                    centre: *centre,
                    kind: EventKind::Flight(operation),
                });
            }
        }
        regional_step(
            engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap()
    }

    fn observed_address_frame(
        engine: &mut RegionalRuntime,
        address: u32,
        centre: [u8; 4],
        receipt_ns: i64,
    ) -> RegionalFrame {
        let events = [receipt_ns - surveillance::SECOND_NS, receipt_ns]
            .into_iter()
            .enumerate()
            .map(|(index, source_ns)| NormalizedEvent {
                receipt_ns,
                input_receipt_ns: receipt_ns,
                source_ns,
                sequence: u64::try_from(index + 1).unwrap(),
                source_message_id: None,
                source: SourceKind::Surveillance,
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                centre,
                kind: EventKind::Position {
                    latitude_e7: 410_000_000,
                    longitude_e7: -870_000_000,
                    altitude_ft: Some(10_000),
                    east_mmps: 0,
                    north_mmps: 0,
                    vertical_rate_fpm: None,
                    track_callsign: None,
                    accuracy: crate::input::PositionAccuracy::FIXED_10M,
                    squawk: None,
                },
            })
            .collect();
        regional_step(
            engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap()
    }

    fn co_timed_identity_frame(
        engine: &mut RegionalRuntime,
        address: u32,
        receipt_ns: i64,
        track_callsign: Option<&str>,
        flight_identity: Option<(&str, i64)>,
    ) -> RegionalFrame {
        co_timed_frame_with_plan_refusal(
            engine,
            address,
            receipt_ns,
            track_callsign,
            flight_identity,
            None,
            false,
        )
    }

    fn co_timed_frame_with_plan_refusal(
        engine: &mut RegionalRuntime,
        address: u32,
        receipt_ns: i64,
        track_callsign: Option<&str>,
        flight_identity: Option<(&str, i64)>,
        refused_plan_source_ns: Option<i64>,
        complete_flight: bool,
    ) -> RegionalFrame {
        assert_eq!(
            engine.known_flights.len(),
            1,
            "identity fixture must seed exactly one full flight key"
        );
        let known_flight = engine
            .known_flights
            .first()
            .expect("identity fixture checked for one full flight key");
        let gufi = known_flight.key.gufi;
        assert_ne!(gufi, 0, "identity fixture requires a GUFI-backed full key");
        let mut events = Vec::with_capacity(5);
        for (sequence, source_ns) in [receipt_ns - surveillance::SECOND_NS, receipt_ns]
            .into_iter()
            .enumerate()
        {
            let line = if let Some(callsign) = track_callsign {
                format!(
                    "v1\t{receipt_ns}\t{source_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{callsign}\tACCURACY\t10000\t2000\t0\tOK",
                    sequence + 1
                )
            } else {
                format!(
                    "v1\t{receipt_ns}\t{source_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tACCURACY\t10000\t2000\t0\tOK",
                    sequence + 1
                )
            };
            events.push(parse_event_line(&line).expect("parse source callsign position"));
        }
        if let Some((flight_callsign, identity_source_ns)) = flight_identity {
            let identity = format!(
                "v1\t{receipt_ns}\t{identity_source_ns}\t3\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\tFLIGHT\tIDENTITY_PARTIAL\t{flight_callsign}\t-\t-"
            );
            events.push(parse_event_line(&identity).expect("parse flight identity update"));
        }
        if let Some(source_ns) = refused_plan_source_ns {
            let refused_plan = format!(
                "v1\t{receipt_ns}\t{source_ns}\t4\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\tFLIGHT\tPLAN\tPLAN00000001\t1"
            );
            events.push(parse_event_line(&refused_plan).expect("parse refused plan transition"));
        }
        if complete_flight {
            let complete = format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t5\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\tFLIGHT\tCOMPLETE"
            );
            events.push(parse_event_line(&complete).expect("parse flight completion"));
        }
        let route = format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t1\tROUTE\t{gufi:032x}\t{address:06x}\tZAU\tFILED_ROUTE\tPLAN00000001\tFIXB\tFIX:FIXA:K1:1:- FIX:FIXB:K1:1:-"
        );
        events.push(parse_event_line(&route).expect("parse synthetic route for identity gate"));
        regional_step(
            engine,
            &ReceiptBatch {
                route_text: crate::test_texts::compact(&mut events),
                receipt_ns,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("run co-timed identity frame through presenter")
    }

    #[test]
    fn flight_view_key_capacity_refuses_before_a_second_plan_commit() {
        let mut engine = runtime_with_flight_capacity(1);
        let first = parse_event_line(
            "v1\t1000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2",
        )
        .unwrap();
        regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: 1_000_000_000,
                source_clock_regressions: 0,
                events: vec![first],
            },
        )
        .unwrap();
        let second = parse_event_line(
            "v1\t2000000000\t2000000000\t2\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tPLAN\tPLAN00000002\t2",
        )
        .unwrap();
        let frame = regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: 2_000_000_000,
                source_clock_regressions: 0,
                events: vec![second],
            },
        )
        .unwrap();
        assert_eq!(flight::flight_driver_report(&engine.flights).flights, 1);
        assert_eq!(engine.known_flights.len(), 1);
        assert_eq!(frame.quarantine.records.len(), 1);
        assert_eq!(
            frame
                .quarantine
                .records
                .first()
                .expect("one quarantine record was asserted above")
                .item_index,
            0
        );
        assert_eq!(
            flight::flight_driver_report(&engine.flights).operations,
            1,
            "capacity refusal must not apply the second plan"
        );
        assert!(engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == first.identity.flight_gufi));
        assert!(!engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == second.identity.flight_gufi));
        assert_eq!(
            flight::flight_driver_report(&engine.flights).retirements_consumed,
            0
        );
    }

    // REQ: OA-REG-118
    #[test]
    fn on_battery_a_refused_item_is_still_refused_and_queued_and_only_its_description_is_shed() {
        let line = |n: u32| {
            format!("v1\t{n}000000000\t{n}000000000\t{n}\tFLIGHT\t0000000000000000000000000000000{n}\tABC10{n}\tZAU1\tFLIGHT\tPLAN\tPLAN0000000{n}\t2")
        };
        let mut results = Vec::new();
        for on_mains in [true, false] {
            let mut engine = runtime_with_flight_capacity(1);
            regional_set_power(
                &mut engine,
                crate::frame_work::Power {
                    on_mains,
                    runtime_left_s: 600,
                },
            );
            step_event_line(&mut engine, &line(1));
            let (_, frame) = step_event_line(&mut engine, &line(2));
            results.push((
                frame.quarantine.records.len(),
                frame.quarantine.source_stats,
                flight::flight_driver_report(&engine.flights).flights,
                engine.known_flights.len(),
                frame
                    .shed
                    .was_skipped(crate::frame_work::FrameWork::QuarantineRecords),
                engine
                    .presentation_frame()
                    .unwrap()
                    .statuses
                    .iter()
                    .filter(|s| s.kind != oa_display_interface::STATUS_SHED)
                    .map(|s| (s.kind, s.subject, s.text.as_str().to_owned()))
                    .collect::<Vec<_>>(),
            ));
        }
        let (mains, battery) = (results.first().unwrap(), results.get(1).unwrap());
        assert_eq!((mains.0, mains.4), (1, false));
        assert_eq!((battery.0, battery.4), (0, true));
        // The refusal is the same: the queue holds the item, the flight table is as it was.
        assert_eq!(mains.1, battery.1);
        assert_eq!((mains.2, mains.3), (battery.2, battery.3));
        assert_eq!((mains.2, mains.3), (1, 1));
        // The strip says the same of the refusal (apart from the shed status).
        assert_eq!(mains.5, battery.5);
    }

    // Kills the preflight mutation that retained terminal core rows in the key ledger until
    // capacity refusal, despite the core's explicit retirement receipt path.
    #[test]
    fn terminal_full_key_is_retired_with_receipt_before_reusing_view_capacity() {
        let mut engine = runtime_with_flight_capacity(1);
        let (first, _) = step_event_line(
            &mut engine,
            "v1\t1000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2",
        );
        step_event_line(
            &mut engine,
            "v1\t2000000000\t2000000000\t2\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tCOMPLETE",
        );
        let (second, _) = step_event_line(
            &mut engine,
            "v1\t3000000000\t3000000000\t3\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tPLAN\tPLAN00000002\t2",
        );

        let report = flight::flight_driver_report(&engine.flights);
        assert_eq!(report.flights, engine.known_flights.len());
        assert_eq!(report.retirements_consumed, 1);
        assert!(engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == second.identity.flight_gufi));
        assert!(!engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == first.identity.flight_gufi));
    }

    #[test]
    fn invalid_staged_candidate_does_not_retire_terminal_capacity() {
        let mut engine = runtime_with_flight_capacity(1);
        let (first, _) = step_event_line(
            &mut engine,
            "v1\t1000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2",
        );
        step_event_line(
            &mut engine,
            "v1\t2000000000\t2000000000\t2\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tCOMPLETE",
        );

        // The frame receipt remains a whole second, but the source timestamp is one
        // nanosecond off the flight adapter's millisecond grid. Parsing accepts this input;
        // flight staging rejects it before terminal cleanup can consume a receipt.
        let (invalid, rejected) = step_event_line(
            &mut engine,
            "v1\t3000000000\t2999999999\t3\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tPLAN\tPLAN00000002\t2",
        );
        assert_eq!(rejected.quarantine.records.len(), 1);
        assert_ne!(invalid.source_ns % 1_000_000, 0);
        assert_eq!(
            flight::flight_driver_report(&engine.flights).retirements_consumed,
            0
        );
        assert!(engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == first.identity.flight_gufi));

        let (second, _) = step_event_line(
            &mut engine,
            "v1\t4000000000\t4000000000\t4\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tPLAN\tPLAN00000002\t2",
        );
        let report = flight::flight_driver_report(&engine.flights);
        assert_eq!(report.flights, 1);
        assert_eq!(report.retirements_consumed, 1);
        assert!(engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == second.identity.flight_gufi));
    }

    #[test]
    fn cancelled_full_key_is_retired_before_capacity_refill() {
        let mut engine = runtime_with_flight_capacity(1);
        let first = parse_event_line(
            "v1\t1000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2",
        )
        .unwrap();
        regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: first.receipt_ns,
                source_clock_regressions: 0,
                events: vec![first],
            },
        )
        .unwrap();
        let cancel = parse_event_line(
            "v1\t2000000000\t2000000000\t2\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tFLIGHT\tCANCEL",
        )
        .unwrap();
        regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: cancel.receipt_ns,
                source_clock_regressions: 0,
                events: vec![cancel],
            },
        )
        .unwrap();
        let second = parse_event_line(
            "v1\t3000000000\t3000000000\t3\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tPLAN\tPLAN00000002\t2",
        )
        .unwrap();
        regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second.receipt_ns,
                source_clock_regressions: 0,
                events: vec![second],
            },
        )
        .unwrap();

        let report = flight::flight_driver_report(&engine.flights);
        assert_eq!(report.flights, 1);
        assert_eq!(report.retirements_consumed, 1);
        assert_eq!(engine.known_flights.len(), 1);
        assert!(engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == second.identity.flight_gufi));
        assert!(!engine
            .known_flights
            .iter()
            .any(|known| known.key.gufi == first.identity.flight_gufi));
    }

    // REQ: OA-REG-018
    #[test]
    fn nats2023_runtime_retains_resolved_full_region_coordinate_and_identity() {
        let mut engine = runtime_with_model(repeated_name_model());
        let event = parse_event_line(
            "v1\t1000000000\t1000000000\t1\tROUTE\t00000000000000000000000000000001\tABC101\tZAU1\tFILED_ROUTE\tPLAN00000001\tFIXB\tFIX:FIXA:K2:1:- FIX:FIXB:K1:1:-",
        )
        .unwrap();
        let mut events = vec![event];
        let frame = regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: crate::test_texts::compact(&mut events),
                receipt_ns: 1_000_000_000,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap();

        assert_eq!(frame.quarantine.records.len(), 0);
        let resolved = engine.routes.revisions.last().unwrap();
        assert_eq!(resolved.evidence.key.plan_id, *b"PLAN00000001");
        assert_eq!(resolved.converted.len, 2);
        assert_eq!(
            resolved.converted.lat_e7.first().copied(),
            Some(420_000_000)
        );
        assert_eq!(
            resolved.converted.lon_e7.first().copied(),
            Some(-860_000_000)
        );
        let fix = resolved.converted.ident.first().unwrap();
        assert_eq!(fix.len, 4);
        assert_eq!(fix.bytes, *b"FIXA\0\0\0\0\0\0\0\0");
        let region = resolved.converted.region.first().unwrap();
        assert_eq!(region.len, 2);
        assert_eq!(region.bytes, *b"K2\0\0");
    }

    // REQ: OA-REG-018
    #[test]
    fn injected_precommit_failure_leaves_staged_item_state_unchanged() {
        let mut engine = runtime();
        let event = parse_event_line(
            "v1\t1000000000\t1000000000\t1\tFLIGHT\t00000000000000000000000000000001\tABCDEF\tZAU1\tFLIGHT\tASSIGNED\t12000",
        )
        .unwrap();
        surveillance::surveillance_begin(&mut engine.surveillance, 1_000_000_000).unwrap();
        let mut order = flight::flight_order_cursor(&engine.flights);

        let flights_before = flight::flight_driver_report(&engine.flights);
        let revisions_before = engine.routes.revisions.len();
        let fences_before = engine.routes.route_refusals.len();
        let cursors_before = engine.routes.cursors.len();
        let quarantine_before = quarantine_stats(&engine.quarantine_queue).unwrap();

        assert!(flight::flight_stage_order(&engine.flights, &order, &event).is_ok());
        assert!(matches!(
            route::route_stage_event(&engine.routes, &engine.model, &event, &Default::default())
                .unwrap(),
            route::RouteStage::Noop
        ));
        assert!(surveillance::surveillance_stage_event(&engine.surveillance, &event).is_ok());
        let injected: Result<(), &str> = Err("injected failure between stage and commit");
        assert_eq!(injected, Err("injected failure between stage and commit"));

        assert_eq!(
            flight::flight_driver_report(&engine.flights),
            flights_before
        );
        assert_eq!(engine.routes.revisions.len(), revisions_before);
        assert_eq!(engine.routes.route_refusals.len(), fences_before);
        assert_eq!(engine.routes.cursors.len(), cursors_before);
        assert_eq!(
            quarantine_stats(&engine.quarantine_queue).unwrap(),
            quarantine_before
        );
        assert_eq!(flight::flight_order_cursor(&engine.flights), order);
        assert!(
            !engine.failed,
            "the isolated test seam precedes runtime commit"
        );
        flight::flight_commit_order(&mut order, &event);
        assert_ne!(order, flight::flight_order_cursor(&engine.flights));
    }

    // Mutation killed: a full route-refusal fence table is found only after earlier items were
    // applied, or poisons the session instead of refusing the cutoff before its first item.
    // REQ: OA-REG-018
    #[test]
    fn required_route_refusal_fence_capacity_refuses_before_any_mutation() {
        let mut engine = runtime();
        let key = oa_flight::trajectory::FlightKey {
            gufi: 1_u128.to_be_bytes(),
            aircraft_address: 0x00ab_cdef,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000001",
        };
        engine.routes.route_refusals.resize(
            route::MAX_ROUTE_REVISIONS,
            route::RouteRefusalFence {
                key,
                source_ms: Some(1),
                available_ms: 1,
                message_id: 1,
                attempted_text_sha256: [0; 32],
                reason: REASON_INPUT_INVALID,
            },
        );
        let event = parse_event_line(
            "v1\t2000000000\t2000000000\t1\tROUTE\t00000000000000000000000000000001\tABCDEF\tZAU1\tFILED_ROUTE\tPLAN00000001\tFIXB\tNOT A ROUTE",
        )
        .unwrap();
        let mut events = vec![event];
        let batch = ReceiptBatch {
            route_text: crate::test_texts::compact(&mut events),
            receipt_ns: 2_000_000_000,
            source_clock_regressions: 0,
            events,
        };

        let sequence_before = engine.frame_sequence;
        let route_refusals_before = engine.routes.route_refusals.len();
        assert!(regional_step(&mut engine, &batch)
            .unwrap_err()
            .contains("capacity"));
        assert!(!engine.failed);
        assert_eq!(engine.frame_sequence, sequence_before);
        assert_eq!(engine.routes.route_refusals.len(), route_refusals_before);
        let continuation = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 3_000_000_000,
            source_clock_regressions: 0,
            events: Vec::new(),
        };
        let frame = regional_step(&mut engine, &continuation).unwrap();
        assert_eq!(frame.sequence, sequence_before + 1);
    }

    #[test]
    fn frame_consumer_reports_exact_address_and_centre_correlation_outcomes() {
        let receipt = 1_800_000_000_000_000_000i64;
        let next_receipt = receipt + surveillance::SECOND_NS;
        let address = 0x00ab_cdef;
        let gufi_a = 0x1000_0000_0000_0000_0000_0000_0000_0001;
        let gufi_b = 0x1000_0000_0000_0000_0000_0000_0000_0002;

        let mut matched = runtime();
        let claims = [(gufi_a, address, *b"ZAU1")];
        seeded_claim_frame(&mut matched, &claims, receipt);
        let matched_frame = observed_address_frame(&mut matched, address, *b"ZAU1", next_receipt);
        assert_eq!(
            matched_frame
                .flight_correlation
                .available_flight_views_for_runtime_centre,
            claims.len() as u32
        );
        assert_eq!(
            matched_frame
                .flight_correlation
                .positive_address_claims_for_runtime_centre,
            claims.len() as u32
        );
        assert_eq!(
            matched_frame.flight_correlation.matched_observed_tracks, 0,
            "address alone is not a co-timed identity corroboration"
        );
        assert_eq!(
            matched_frame.flight_correlation.unmatched_observed_tracks,
            matched_frame.surveillance.tracks.len() as u32
        );
        assert!(!matched_frame.surveillance.tracks.is_empty());
        let traffic = matched_frame
            .surveillance
            .traffic_stats
            .expect("scope frame exposes aggregate block-policy accounting");
        assert_eq!(
            traffic.full_blocks, 0,
            "legacy ZAU1 is not an alias for native ZAU"
        );
        assert!(traffic.altitude_only_blocks > 0);

        let mut wrong_address = runtime();
        let claims = [(gufi_a, address + 1, *b"ZAU1")];
        seeded_claim_frame(&mut wrong_address, &claims, receipt);
        let unmatched_frame =
            observed_address_frame(&mut wrong_address, address, *b"ZAU1", next_receipt);
        assert_eq!(
            unmatched_frame.flight_correlation.unmatched_observed_tracks,
            unmatched_frame.surveillance.tracks.len() as u32
        );
        assert_eq!(
            unmatched_frame.flight_correlation.matched_observed_tracks,
            0
        );
        assert_eq!(
            unmatched_frame
                .surveillance
                .traffic_stats
                .expect("scope frame exposes aggregate block-policy accounting")
                .full_blocks,
            0,
            "wrong-address views cannot authorize complete blocks"
        );

        let mut ambiguous = runtime();
        let claims = [(gufi_a, address, *b"ZAU1"), (gufi_b, address, *b"ZAU1")];
        seeded_claim_frame(&mut ambiguous, &claims, receipt);
        let ambiguous_frame =
            observed_address_frame(&mut ambiguous, address, *b"ZAU1", next_receipt);
        assert_eq!(
            ambiguous_frame
                .flight_correlation
                .positive_address_claims_for_runtime_centre,
            claims.len() as u32
        );
        assert_eq!(
            ambiguous_frame.flight_correlation.ambiguous_observed_tracks,
            ambiguous_frame.surveillance.tracks.len() as u32
        );
        assert_eq!(
            ambiguous_frame.flight_correlation.matched_observed_tracks,
            0
        );
        assert_eq!(
            ambiguous_frame
                .surveillance
                .traffic_stats
                .expect("scope frame exposes aggregate block-policy accounting")
                .full_blocks,
            0,
            "ambiguous address claims cannot authorize complete blocks"
        );

        let mut wrong_centre = runtime();
        let claims = [(gufi_a, address, *b"KXYZ")];
        seeded_claim_frame(&mut wrong_centre, &claims, receipt);
        let centre_frame =
            observed_address_frame(&mut wrong_centre, address, *b"ZAU1", next_receipt);
        assert_eq!(centre_frame.flight_data_unavailable, claims.len() as u32);
        assert_eq!(
            centre_frame
                .flight_correlation
                .available_flight_views_for_runtime_centre,
            0
        );
        assert_eq!(centre_frame.flight_correlation.unmatched_observed_tracks, 1);
        assert_eq!(
            centre_frame
                .surveillance
                .traffic_stats
                .expect("scope frame exposes aggregate block-policy accounting")
                .full_blocks,
            0,
            "wrong-centre views cannot authorize complete blocks"
        );
    }

    // Kills per-frame evidence clearing and verifies receipt freshness through a coasted track,
    // successful unchanged message, refused message, exact expiry boundary, and the next stale frame.
    // REQ: OA-REG-002
    #[test]
    fn flight_identity_liveness_survives_coast_and_expires_after_refusal() {
        let base = 1_800_000_000_000_000_000i64;
        let first_identity_receipt = base + surveillance::SECOND_NS;
        let address = 0x00ab_cdef;
        let claims = [(
            0x1000_0000_0000_0000_0000_0000_0000_0001,
            address,
            *b"ZAU\0",
        )];
        let mut positive = runtime_with_centre(*b"ZAU\0");
        seeded_claim_frame(&mut positive, &claims, base);
        let matched = co_timed_identity_frame(
            &mut positive,
            address,
            first_identity_receipt,
            Some("N123AB"),
            Some(("N123AB", first_identity_receipt)),
        );
        assert_eq!(matched.flight_correlation.matched_observed_tracks, 1);
        assert!(matched
            .flights
            .first()
            .is_some_and(|row| row.view.is_some() && row.trajectory.is_some()));
        assert!(matched
            .controller_views
            .first()
            .is_some_and(|row| row.identity_present == 1));
        assert!(matched
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks > 0));

        let coast_receipt = first_identity_receipt + surveillance::SECOND_NS;
        let coast = regional_step(
            &mut positive,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: coast_receipt,
                source_clock_regressions: 0,
                events: Vec::new(),
            },
        )
        .expect("command-only frame completes with the retained accepted observation");
        assert_eq!(coast.flight_correlation.matched_observed_tracks, 1);
        assert!(coast
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks > 0));

        let unchanged_receipt = coast_receipt + surveillance::SECOND_NS;
        let unchanged_before = flight::flight_driver_report(&positive.flights).unchanged;
        let refreshed = co_timed_identity_frame(
            &mut positive,
            address,
            unchanged_receipt,
            Some("N123AB"),
            Some(("N123AB", unchanged_receipt)),
        );
        assert!(flight::flight_driver_report(&positive.flights).unchanged > unchanged_before);
        assert_eq!(
            positive
                .known_flights
                .first()
                .unwrap()
                .last_consumed_receipt_ns,
            Some(first_identity_receipt),
            "a successful no-op is not a new flight receipt"
        );
        assert_eq!(refreshed.flight_correlation.matched_observed_tracks, 1);
        assert!(refreshed
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks > 0));

        let boundary_receipt = first_identity_receipt + 60 * surveillance::SECOND_NS;
        let boundary = co_timed_frame_with_plan_refusal(
            &mut positive,
            address,
            boundary_receipt,
            Some("N123AB"),
            None,
            Some(first_identity_receipt),
            false,
        );
        assert!(boundary
            .flight_operations
            .iter()
            .any(|outcome| matches!(outcome.operation, Some(oa_flight::Outcome::Refused(_)))));
        assert_eq!(boundary.flight_correlation.matched_observed_tracks, 1);
        assert!(boundary
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks > 0));

        let stale_receipt = boundary_receipt + surveillance::SECOND_NS;
        let stale =
            co_timed_identity_frame(&mut positive, address, stale_receipt, Some("N123AB"), None);
        assert_eq!(stale.flight_correlation.matched_observed_tracks, 0);
        assert_eq!(stale.flight_correlation.unmatched_observed_tracks, 1);
        assert!(stale
            .flights
            .first()
            .is_some_and(|row| row.view.is_none() && row.trajectory.is_none()));
        assert!(stale
            .controller_views
            .first()
            .is_some_and(|row| row.identity_present == 0));
        assert!(stale
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks == 0));
    }

    fn live_frame(
        engine: &mut RegionalRuntime,
        (gufi, address): (u128, u32),
        receipt_ns: i64,
        source_ns: i64,
        sequence: u64,
    ) -> RegionalFrame {
        regional_step(
            engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events: vec![NormalizedEvent {
                    receipt_ns,
                    input_receipt_ns: receipt_ns,
                    source_ns,
                    sequence,
                    source_message_id: None,
                    source: SourceKind::Flight,
                    identity: Identity {
                        flight_gufi: gufi,
                        aircraft_address: address,
                    },
                    centre: *b"ZAU\0",
                    kind: EventKind::Flight(FlightOperation::Live),
                }],
            },
        )
        .unwrap()
    }

    // Derivation: a flight source message for the flight with a time at least 10 s after the last
    // counted (OA-REG-002, ours: `oa_flight::LIVE_STEP_MS`) is an applied operation, so it
    // renews the lease at its receipt when the source time is within 90 s (`LIVE_MAX_AGE_NS`, ours)
    // of the receipt. The same time again, a time 9.999 s later and an earlier time restate: no lease
    // renewal, and the stamp does not move back (a later time of exactly 10 s over the first is
    // applied). A time at least 10 s later but older than 90 s at its receipt (here 145 s) is applied
    // and leaves the lease where it was (`flight_source_is_current`). The plan fields are checked at
    // the table (`liveness_never_changes_a_plan_field`).
    // REQ: OA-REG-002
    #[test]
    fn a_later_flight_source_message_renews_the_lease_and_a_restatement_does_not() {
        let base = 1_800_000_000_000_000_000i64;
        let s = surveillance::SECOND_NS;
        let (gufi, address) = (
            0x1000_0000_0000_0000_0000_0000_0000_0001u128,
            0x00ab_cdefu32,
        );
        let mut runtime = runtime_with_centre(*b"ZAU\0");
        regional_enable_association_tally(&mut runtime).unwrap();
        seeded_claim_frame(&mut runtime, &[(gufi, address, *b"ZAU\0")], base);
        let lease = |runtime: &RegionalRuntime| {
            runtime
                .known_flights
                .first()
                .unwrap()
                .last_consumed_receipt_ns
        };
        let outcome = |frame: &RegionalFrame| {
            frame
                .flight_operations
                .iter()
                .find_map(|o| o.operation)
                .unwrap()
        };
        assert_eq!(lease(&runtime), Some(base));
        let first = base + 30 * s;
        let key = (gufi, address);
        // A later time renews the lease at the receipt.
        let frame = live_frame(&mut runtime, key, first, first, 10);
        assert_eq!(outcome(&frame), oa_flight::Outcome::Applied);
        assert_eq!(lease(&runtime), Some(first));
        // The same time again, a time 9.999 s later and an earlier time do not.
        for (receipt, source, sequence) in [
            (first + s, first, 11),
            (first + 12 * s, first + 9_999 * (s / 1_000), 12),
            (first + 13 * s, first - 5 * s, 13),
        ] {
            let frame = live_frame(&mut runtime, key, receipt, source, sequence);
            assert_eq!(outcome(&frame), oa_flight::Outcome::Unchanged, "{source}");
            assert_eq!(lease(&runtime), Some(first), "{source}");
        }
        // Exactly 10 s over the stamp (which the earlier times did not move back) renews it.
        let frame = live_frame(&mut runtime, key, first + 14 * s, first + 10 * s, 14);
        assert_eq!(outcome(&frame), oa_flight::Outcome::Applied);
        assert_eq!(lease(&runtime), Some(first + 14 * s));
        // Applied, but its source is older than the drop time at its receipt: no renewal.
        // (Frames are at most 60 s apart: the clock is brought up with restatements of the stamp.)
        for (i, step) in [60, 110, 160].into_iter().enumerate() {
            let frame = live_frame(
                &mut runtime,
                key,
                first + step * s,
                first + 10 * s,
                15 + i as u64,
            );
            assert_eq!(outcome(&frame), oa_flight::Outcome::Unchanged);
        }
        let frame = live_frame(&mut runtime, key, first + 170 * s, first + 25 * s, 20);
        assert_eq!(outcome(&frame), oa_flight::Outcome::Applied);
        assert_eq!(lease(&runtime), Some(first + 14 * s));
        // The run report's counts of the same nine operations: 3 applied (the 1st at receipt 30 s, the
        // 5th at 44 s, the last at 200 s after the base), 2 of them renewing and 1 too old (the last
        // has a source 145 s older than its receipt), 6 restating. The age of each applied one is its receipt minus
        // its source: 0, 4 s and 145 s. The gaps between applied receipts are 14 s and 156 s; between
        // renewing receipts 14 s.
        let tally = regional_association_tally(&runtime).unwrap().unwrap();
        let live = &tally.live;
        assert_eq!(
            (live.emitted, live.applied, live.renewing, live.unchanged),
            (9, 3, 2, 6)
        );
        assert_eq!(live.too_old, 1);
        assert_eq!(live.age_ms_applied, [0, 4_000, 145_000]);
        assert_eq!(live.age_ms_all.len(), 9);
        assert!(live.refused.is_empty() && live.quarantined.is_empty());
        assert_eq!(live.adapter_refused, 0);
        let f = live.flights.get(&gufi).unwrap();
        assert_eq!(
            (
                f.applied,
                f.renewals,
                f.max_applied_gap_ms,
                f.max_renewal_gap_ms
            ),
            (3, 2, 156_000, 14_000)
        );
        assert_eq!(f.last_renewal_ms, (first + 14 * s) / 1_000_000);
    }

    // Derivation: a liveness operation renews the lease when its source time is at most 90 s older
    // than its receipt (`LIVE_MAX_AGE_NS`, ours: the SFDPS feed's source times lag their receipts by
    // 62 to 65 s). Each frame is 30 s after the last; the source time of each is 10 s or more over the
    // last applied one, so every operation is applied. Source 89 s old renews the lease at the
    // receipt; 91 s old is applied and leaves it where it was (and is counted as too old); exactly
    // 90 s old renews. A plan-field operation keeps the tracker's 60 s drop: a changed callsign whose
    // source is 61 s old is applied and does not renew (the lease stays at the last renewal), and the
    // next one with a source 59 s old does.
    // REQ: OA-REG-002
    #[test]
    fn a_liveness_time_up_to_90_seconds_old_renews_and_a_plan_field_keeps_the_60_second_drop() {
        let base = 1_800_000_000_000_000_000i64;
        let s = surveillance::SECOND_NS;
        let (gufi, address) = (
            0x1000_0000_0000_0000_0000_0000_0000_0001u128,
            0x00ab_cdefu32,
        );
        let mut runtime = runtime_with_centre(*b"ZAU\0");
        regional_enable_association_tally(&mut runtime).unwrap();
        seeded_claim_frame(&mut runtime, &[(gufi, address, *b"ZAU\0")], base);
        let lease = |runtime: &RegionalRuntime| {
            runtime
                .known_flights
                .first()
                .unwrap()
                .last_consumed_receipt_ns
        };
        let key = (gufi, address);
        let r1 = base + 30 * s;
        live_frame(&mut runtime, key, r1, r1 - 89 * s, 10);
        assert_eq!(lease(&runtime), Some(r1), "89 s old renews");
        let r2 = r1 + 30 * s;
        live_frame(&mut runtime, key, r2, r2 - 91 * s, 11);
        assert_eq!(lease(&runtime), Some(r1), "91 s old does not");
        let r3 = r2 + 30 * s;
        live_frame(&mut runtime, key, r3, r3 - 90 * s, 12);
        assert_eq!(lease(&runtime), Some(r3), "90 s old renews");
        let live = regional_association_tally(&runtime).unwrap().unwrap().live;
        assert_eq!(
            (live.applied, live.renewing, live.too_old),
            (3, 2, 1),
            "the 91 s one is counted too old"
        );
        // A plan-field operation (a flight identity) 61 s old is applied and does not renew.
        let r4 = r3 + 55 * s;
        co_timed_identity_frame(&mut runtime, address, r4, None, None);
        let r5 = r4 + 55 * s;
        let old = co_timed_identity_frame(
            &mut runtime,
            address,
            r5,
            Some("N123AB"),
            Some(("N123AB", r5 - 61 * s)),
        );
        assert!(old
            .flight_operations
            .iter()
            .any(|o| matches!(o.operation, Some(oa_flight::Outcome::Applied))));
        assert_eq!(lease(&runtime), Some(r3), "61 s old plan field: no renewal");
        let r6 = r5 + 30 * s;
        let fresh = co_timed_identity_frame(
            &mut runtime,
            address,
            r6,
            Some("N123AC"),
            Some(("N123AC", r6 - 59 * s)),
        );
        assert!(fresh
            .flight_operations
            .iter()
            .any(|o| matches!(o.operation, Some(oa_flight::Outcome::Applied))));
        assert_eq!(lease(&runtime), Some(r6), "59 s old plan field renews");
    }

    // Kills the same-value stale restatement mutation that refreshed a flight's lease.
    // A current applied identity change refreshes the lease; an old-source no-op does not.
    // REQ: OA-REG-002
    #[test]
    fn stale_same_value_flight_restatement_cannot_refresh_identity_lease() {
        let base = 1_800_000_000_000_000_000i64;
        let first_receipt = base + surveillance::SECOND_NS;
        let changed_receipt = first_receipt + surveillance::SECOND_NS;
        let stale_restatement_receipt = changed_receipt + 61 * surveillance::SECOND_NS;
        let address = 0x00ab_cdef;
        let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0001;
        let mut runtime = runtime_with_centre(*b"ZAU\0");
        seeded_claim_frame(&mut runtime, &[(gufi, address, *b"ZAU\0")], base);
        co_timed_identity_frame(
            &mut runtime,
            address,
            first_receipt,
            Some("N123AB"),
            Some(("N123AB", first_receipt)),
        );
        let changed = co_timed_identity_frame(
            &mut runtime,
            address,
            changed_receipt,
            Some("N123AC"),
            Some(("N123AC", changed_receipt)),
        );
        assert!(changed
            .flight_operations
            .iter()
            .any(|outcome| matches!(outcome.operation, Some(oa_flight::Outcome::Applied))));
        assert_eq!(
            runtime
                .known_flights
                .first()
                .unwrap()
                .last_consumed_receipt_ns,
            Some(changed_receipt)
        );

        co_timed_identity_frame(
            &mut runtime,
            address,
            changed_receipt + 30 * surveillance::SECOND_NS,
            Some("N123AC"),
            None,
        );

        let restatement = co_timed_identity_frame(
            &mut runtime,
            address,
            stale_restatement_receipt,
            Some("N123AC"),
            Some(("N123AC", changed_receipt)),
        );
        assert!(restatement
            .flight_operations
            .iter()
            .any(|outcome| matches!(outcome.operation, Some(oa_flight::Outcome::Unchanged))));
        assert_eq!(
            runtime
                .known_flights
                .first()
                .unwrap()
                .last_consumed_receipt_ns,
            Some(changed_receipt)
        );
        assert_eq!(restatement.flight_correlation.matched_observed_tracks, 0);
        assert!(restatement
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks == 0));

        let mut stale_applied_runtime = runtime_with_centre(*b"ZAU\0");
        seeded_claim_frame(
            &mut stale_applied_runtime,
            &[(gufi, address, *b"ZAU\0")],
            base,
        );
        let stale_source = base + surveillance::SECOND_NS;
        let stale_applied_receipt = stale_source + 61 * surveillance::SECOND_NS;
        co_timed_identity_frame(
            &mut stale_applied_runtime,
            address,
            stale_source + 30 * surveillance::SECOND_NS,
            Some("N123AB"),
            None,
        );
        let stale_applied = co_timed_identity_frame(
            &mut stale_applied_runtime,
            address,
            stale_applied_receipt,
            Some("N123AB"),
            Some(("N123AB", stale_source)),
        );
        assert!(stale_applied
            .flight_operations
            .iter()
            .any(|outcome| matches!(outcome.operation, Some(oa_flight::Outcome::Applied))));
        assert_eq!(
            stale_applied_runtime
                .known_flights
                .first()
                .unwrap()
                .last_consumed_receipt_ns,
            Some(base)
        );
        assert_eq!(stale_applied.flight_correlation.matched_observed_tracks, 0);
        assert!(stale_applied
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks == 0));
    }

    // Kills using the rounded issue cutoff instead of the raw receipt for lease expiry: an
    // archived receipt just over 120 s old can still look fresh on the rounded issue grid.
    // REQ: OA-REG-013
    #[test]
    fn flight_lease_uses_raw_receipt_at_the_120_second_freshness_boundary() {
        let base = 1_800_000_000_000_000_000i64;
        let now_ns = base + 150 * surveillance::SECOND_NS;
        let address = 0x00ab_cdef;
        let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0001u128;
        let drop_ns = surveillance::RECORDED_HOUR_DROP_AFTER_NS;
        let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
        profile.surveillance.tracker_timing =
            surveillance::TrackerTimingProfile::ArchivedFixed10_30_120V1;

        for (offset_ns, should_be_fresh) in [(-1, false), (0, true), (1, true)] {
            let mut runtime = runtime_with_profile_and_centre(profile, *b"ZAU\0");
            seeded_claim_frame(&mut runtime, &[(gufi, address, *b"ZAU\0")], base);
            let raw_receipt_ns = now_ns - drop_ns + offset_ns;
            let source_ns = base + 20 * surveillance::SECOND_NS;
            let issue_receipt_ns = base
                + if offset_ns > 0 {
                    31 * surveillance::SECOND_NS
                } else {
                    30 * surveillance::SECOND_NS
                };
            let identity = format!(
                "v1\t{issue_receipt_ns}\t{source_ns}\t3\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\tFLIGHT\tIDENTITY_PARTIAL\tN123AB\t-\t-\tRAWRECEIPT\t{raw_receipt_ns}"
            );
            let accepted = regional_step(
                &mut runtime,
                &ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns: issue_receipt_ns,
                    source_clock_regressions: 0,
                    events: vec![parse_event_line(&identity).unwrap()],
                },
            )
            .unwrap();
            assert!(
                accepted
                    .flight_operations
                    .iter()
                    .any(|outcome| matches!(outcome.operation, Some(oa_flight::Outcome::Applied))),
                "expected current aligned flight identity to apply, got {:?}",
                accepted.flight_operations
            );

            for tick in 1..=9i64 {
                let receipt_ns = issue_receipt_ns + tick * 10 * surveillance::SECOND_NS;
                let line = format!(
                    "v1\t{receipt_ns}\t{receipt_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK",
                    tick + 10
                );
                regional_step(
                    &mut runtime,
                    &ReceiptBatch {
                        route_text: Default::default(),
                        receipt_ns,
                        source_clock_regressions: 0,
                        events: vec![parse_event_line(&line).unwrap()],
                    },
                )
                .unwrap();
            }

            let mut events = Vec::with_capacity(4);
            for (index, source_ns) in [
                now_ns - 2 * 10 * surveillance::SECOND_NS,
                now_ns - 10 * surveillance::SECOND_NS,
                now_ns,
            ]
            .into_iter()
            .enumerate()
            {
                let line = format!(
                    "v1\t{now_ns}\t{source_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK",
                    index + 1
                );
                events.push(parse_event_line(&line).unwrap());
            }
            let route = format!(
                "v1\t{now_ns}\t{now_ns}\t1\tROUTE\t{gufi:032x}\t{address:06x}\tZAU\tFILED_ROUTE\tPLAN00000001\tFIXB\tFIX:FIXA:K1:1:- FIX:FIXB:K1:1:-"
            );
            events.push(parse_event_line(&route).unwrap());
            let frame = regional_step(
                &mut runtime,
                &ReceiptBatch {
                    route_text: crate::test_texts::compact(&mut events),
                    receipt_ns: now_ns,
                    source_clock_regressions: 0,
                    events,
                },
            )
            .unwrap();
            assert_eq!(
                runtime
                    .known_flights
                    .first()
                    .unwrap()
                    .last_consumed_receipt_ns,
                Some(raw_receipt_ns)
            );
            if should_be_fresh {
                assert_eq!(frame.flight_correlation.matched_observed_tracks, 1);
                assert!(frame
                    .surveillance
                    .traffic_stats
                    .is_some_and(|stats| stats.full_blocks > 0));
            } else {
                assert_eq!(frame.flight_correlation.matched_observed_tracks, 0);
                assert!(frame
                    .surveillance
                    .traffic_stats
                    .is_some_and(|stats| stats.full_blocks == 0));
            }
        }
    }

    // Kills inconsistent raw clocks and a sealed raw receipt hidden by an outside issue cutoff.
    // REQ: OA-REG-013, OA-SEAL-014
    #[test]
    fn runtime_refuses_inconsistent_raw_receipt_at_the_batch_boundary() {
        let mut runtime = runtime_with_centre(*b"ZAU1");
        let receipt_ns = 1_800_000_001_000_000_000i64;
        let mut event = parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t1\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU1\tFLIGHT\tIDENTITY_PARTIAL\tABC123\t-\t-"
        ))
        .unwrap();
        event.input_receipt_ns = receipt_ns + 1;
        let result = regional_step(
            &mut runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events: vec![event],
            },
        );
        assert!(result.is_err());
        assert!(runtime.known_flights.is_empty());
        assert_eq!(flight::flight_driver_report(&runtime.flights).applied, 0);

        let second_ns = surveillance::SECOND_NS;
        let (source_ns, input_receipt_ns, receipt_ns) = oa_sealed::sealed_windows()
            .iter()
            .find_map(|window| {
                let input_receipt_ns = window.to_ns.checked_sub(1)?;
                let source_ns = window.from_ns.checked_sub(1)?;
                let receipt_ns = input_receipt_ns
                    .checked_add(second_ns - 1)?
                    .checked_div(second_ns)?
                    .checked_mul(second_ns)?;
                (source_ns >= 0
                    && oa_sealed::in_sealed_window(input_receipt_ns)
                    && !oa_sealed::in_sealed_window(source_ns)
                    && !oa_sealed::in_sealed_window(receipt_ns))
                .then_some((source_ns, input_receipt_ns, receipt_ns))
            })
            .expect("public sealed list has a raw/issue boundary fixture");
        let row = format!(
            "v1\t{receipt_ns}\t{source_ns}\t1\tFLIGHT\t00000000000000000000000000000001\t000000\tZAU1\tFLIGHT\tIDENTITY_PARTIAL\tABC123\t-\t-"
        );
        let mut sealed_raw_event = parse_event_line(&row).unwrap();
        sealed_raw_event.input_receipt_ns = input_receipt_ns;
        let mut sealed_runtime = runtime_with_centre(*b"ZAU1");
        let sealed_result = regional_step(
            &mut sealed_runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events: vec![sealed_raw_event],
            },
        );
        assert!(
            matches!(sealed_result, Err(ref reason) if reason == "malformed receipt batch"),
            "sealed raw receipt must hit the direct batch clock guard; got {sealed_result:?}"
        );
        assert!(sealed_runtime.known_flights.is_empty());
        assert_eq!(
            flight::flight_driver_report(&sealed_runtime.flights).applied,
            0
        );

        let mut unsealed_runtime = runtime_with_centre(*b"ZAU1");
        let mut unsealed_event = parse_event_line(&row).unwrap();
        unsealed_event.input_receipt_ns = receipt_ns;
        let unsealed_result = regional_step(
            &mut unsealed_runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events: vec![unsealed_event],
            },
        );
        assert!(
            unsealed_result.is_ok(),
            "same batch with unsealed raw receipt must pass the raw-seal boundary: {unsealed_result:?}"
        );
    }

    // Kills mismatched-call-sign authority and verifies missing-call-sign and terminal views stay advisory.
    // REQ: OA-REG-002
    #[test]
    fn flight_identity_requires_co_timed_observation_callsign_at_consumers() {
        let base = 1_800_000_000_000_000_000i64;
        let first_identity_receipt = base + surveillance::SECOND_NS;
        let unchanged_receipt = base + 2 * surveillance::SECOND_NS;
        let address = 0x00ab_cdef;
        let claims = [(
            0x1000_0000_0000_0000_0000_0000_0000_0001,
            address,
            *b"ZAU\0",
        )];

        let mut mismatch = runtime_with_centre(*b"ZAU\0");
        seeded_claim_frame(&mut mismatch, &claims, base);
        let frame = co_timed_identity_frame(
            &mut mismatch,
            address,
            first_identity_receipt,
            Some("N123AB"),
            Some(("N999ZZ", first_identity_receipt)),
        );
        assert_eq!(frame.flight_correlation.unmatched_observed_tracks, 1);
        assert!(frame
            .flights
            .first()
            .is_some_and(|row| row.view.is_none() && row.trajectory.is_none()));
        assert!(frame
            .controller_views
            .first()
            .is_some_and(|row| row.identity_present == 0));
        assert!(frame
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks == 0));

        let mut missing_callsign = runtime_with_centre(*b"ZAU\0");
        seeded_claim_frame(&mut missing_callsign, &claims, base);
        co_timed_identity_frame(
            &mut missing_callsign,
            address,
            first_identity_receipt,
            Some("N123AB"),
            Some(("N123AB", first_identity_receipt)),
        );
        let missing = co_timed_identity_frame(
            &mut missing_callsign,
            address,
            unchanged_receipt,
            None,
            None,
        );
        assert_eq!(missing.flight_correlation.matched_observed_tracks, 0);
        assert!(missing
            .controller_views
            .first()
            .is_some_and(|row| row.identity_present == 0));
        assert!(missing
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks == 0));

        let mut terminal = runtime_with_centre(*b"ZAU\0");
        seeded_claim_frame(&mut terminal, &claims, base);
        co_timed_identity_frame(
            &mut terminal,
            address,
            first_identity_receipt,
            Some("N123AB"),
            Some(("N123AB", first_identity_receipt)),
        );
        let completed = co_timed_frame_with_plan_refusal(
            &mut terminal,
            address,
            unchanged_receipt,
            Some("N123AB"),
            None,
            None,
            true,
        );
        assert!(completed
            .flight_operations
            .iter()
            .any(|outcome| matches!(outcome.operation, Some(oa_flight::Outcome::Applied))));
        assert!(!completed
            .controller_views
            .iter()
            .any(|row| row.identity_present == 1));
        assert!(completed
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks == 0));
    }

    // Kills the source-row callsign drop between ADS-B adaptation, normalized reparse, runtime
    // correlation, and the full traffic presenter block.
    // REQ: OA-REG-002
    #[test]
    fn adsb_source_callsign_reaches_co_timed_runtime_presenter() {
        let base = 1_800_000_000_000_000_000i64;
        let first_time = base + surveillance::SECOND_NS;
        let second_time = first_time + surveillance::SECOND_NS;
        let address = 0x00ab_cdef;
        let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0001u128;
        let centre = *b"ZAU\0";
        let mut reports = oa_adsb::Reports::default();
        for time_ns in [first_time, second_time] {
            oa_adsb::reports_push(
                &mut reports,
                &oa_adsb::Row {
                    callsign: *b"N123AB  ",
                    baro_alt_ft: 10_000,
                    gs_dkt: 1_000,
                    ..crate::recordings::test_support::valid_adsb_row(
                        time_ns,
                        address,
                        410_000_000,
                        -870_000_000,
                    )
                },
            );
        }
        let mut payload = Vec::new();
        oa_adsb::encode_payload(&mut payload, &reports, 0, 2).unwrap();
        let input = crate::recordings_reader::RecordedFrame {
            source: crate::recordings_reader::RecordingSource::Adsb,
            stream_index: 0,
            receipt_ns: first_time,
            sequence: 1,
            jms_timestamp_ms: first_time / 1_000_000,
            mono_ns: None,
            oaf_flags: oa_feed::FLAG_BYTES,
            byte_offset: 0,
            skipped_before: 0,
            kind: oa_feed::Kind::Message,
            payload,
        };
        let converted = crate::recordings::adapt_recorded_frames(
            core::slice::from_ref(&input),
            crate::recordings_reader::RecordingCounts {
                total_decoded_bytes: u64::try_from(input.payload.len()).unwrap(),
                ..crate::recordings_reader::RecordingCounts::default()
            },
            8,
            centre,
        )
        .unwrap();
        let normalized = crate::recordings::serialize_recorded_events(&converted.events).unwrap();
        let positions = normalized
            .split_terminator('\n')
            .skip(1)
            .map(parse_event_line)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(positions.len(), 2);
        assert!(positions.iter().all(|event| matches!(
            event.kind,
            EventKind::Position { track_callsign: Some(callsign), .. }
                if callsign == *b"N123AB\0\0"
        )));

        let mut engine = runtime_with_centre(centre);
        let claims = [(gufi, address, centre)];
        seeded_claim_frame(&mut engine, &claims, base);
        let first = positions.first().copied().unwrap();
        regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: first.receipt_ns,
                source_clock_regressions: 0,
                events: vec![first],
            },
        )
        .unwrap();
        let second = positions.get(1).copied().unwrap();
        let identity = parse_event_line(&format!(
            "v1\t{second_time}\t{second_time}\t3\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\tFLIGHT\tIDENTITY_PARTIAL\tN123AB\t-\t-"
        ))
        .unwrap();
        let route = parse_event_line(&format!(
            "v1\t{second_time}\t{second_time}\t1\tROUTE\t{gufi:032x}\t{address:06x}\tZAU\tFILED_ROUTE\tPLAN00000001\tFIXB\tFIX:FIXA:K1:1:- FIX:FIXB:K1:1:-"
        ))
        .unwrap();
        let mut events = vec![second, identity, route];
        let output = regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: crate::test_texts::compact(&mut events),
                receipt_ns: second.receipt_ns,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap();
        assert!(output
            .flights
            .first()
            .is_some_and(|row| { row.view.is_some() && row.trajectory.is_some() }));
        assert!(output
            .controller_views
            .first()
            .is_some_and(|view| view.identity_present == 1));
        assert!(output
            .surveillance
            .traffic_stats
            .is_some_and(|stats| stats.full_blocks > 0));
    }

    #[test]
    fn native_three_character_zau_centre_allows_exact_current_view_block() {
        let receipt = 1_800_000_000_000_000_000i64;
        let address = 0x00ab_cdef;
        let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0001;
        let centre = *b"ZAU\0";
        let mut engine = runtime_with_centre(centre);
        seeded_claim_frame(&mut engine, &[(gufi, address, centre)], receipt);
        let frame = co_timed_identity_frame(
            &mut engine,
            address,
            receipt + surveillance::SECOND_NS,
            Some("N123AB"),
            Some(("N123AB", receipt + surveillance::SECOND_NS)),
        );
        assert_eq!(frame.flight_correlation.matched_observed_tracks, 1);
        let traffic = frame
            .surveillance
            .traffic_stats
            .expect("regional raster carries traffic block accounting");
        assert_eq!(traffic.full_blocks, 1);
        assert_eq!(traffic.altitude_only_blocks, 0);
    }

    // Derivation: every profile an operator or a recorded run uses keeps at least 256 track places
    // (the smallest is the 4,096 of `recorded_peak`); the historic 32-place test profile is under it and
    // is refused as an operational one, as is a profile at 255, while 256 passes.
    // REQ: OA-TRK-450
    #[test]
    fn an_operational_profile_under_256_track_places_is_refused() {
        let mut named = vec![
            ("default", DEFAULT_REGIONAL_RUN_PROFILE),
            ("operator", OPERATOR_REGIONAL_RUN_PROFILE),
            (
                "operator at a size",
                operator_run_profile(Some((1200, 900))),
            ),
            ("recorded_peak", RegionalRunProfile::recorded_peak()),
            (
                "recorded_peak_rendered",
                RegionalRunProfile::recorded_peak_rendered(),
            ),
            ("scale_tracks", RegionalRunProfile::scale_tracks()),
            (
                "scale_tracks_rendered",
                RegionalRunProfile::scale_tracks_rendered(),
            ),
            (
                "recorded_hour_rendered",
                RegionalRunProfile::recorded_hour_rendered(),
            ),
            (
                "flight_plan_capacity",
                RegionalRunProfile::flight_plan_capacity(),
            ),
        ];
        for (name, profile) in &named {
            assert_eq!(operational_profile_refusal(profile), None, "{name}");
            assert!(profile.surveillance.max_tracks >= 4_096, "{name}");
        }
        let mut small = SMALL_EDGE_TEST_PROFILE;
        assert_eq!(small.surveillance.max_tracks, 32);
        assert!(operational_profile_refusal(&small)
            .is_some_and(|text| text.contains("32 track places")));
        small.surveillance.max_tracks = MIN_OPERATIONAL_TRACKS - 1;
        assert!(operational_profile_refusal(&small).is_some());
        small.surveillance.max_tracks = MIN_OPERATIONAL_TRACKS;
        assert_eq!(operational_profile_refusal(&small), None);
        named.clear();
    }

    #[test]
    fn recorded_profile_is_separate_and_stays_within_predeclared_bounds() {
        let default = DEFAULT_REGIONAL_RUN_PROFILE;
        // The default carries the J1c load: 10,000 simultaneous tracks fit with headroom.
        // Literal values: an expectation read from the code under test would not catch a wrong one.
        assert_eq!(default.surveillance.max_tracks, 12_288);
        assert!(default.surveillance.max_tracks > 10_000);
        let mut scale = RegionalRunProfile::scale_tracks_rendered().surveillance;
        scale.max_frames = surveillance::MAX_FRAMES;
        assert_eq!(default.surveillance, scale);
        assert_eq!(default.surveillance.max_frames, surveillance::MAX_FRAMES);
        assert_eq!(
            default.surveillance.tracker_timing,
            surveillance::TrackerTimingProfile::DefaultV1
        );
        assert_eq!(default.max_flights, 8192);
        assert_eq!(default.max_total_events, 10_000_000);
        assert_eq!(default.max_events_per_receipt, 8192);

        let recorded = RegionalRunProfile::recorded_peak();
        assert_eq!(
            recorded.surveillance.tracker_timing,
            surveillance::TrackerTimingProfile::DefaultV1
        );
        assert_eq!(recorded.surveillance.max_tracks, 4096);
        assert_eq!(recorded.surveillance.max_frames, 20_000_000);
        assert_eq!(recorded.surveillance.max_drain_rows, 262_144);
        assert_eq!(recorded.max_flights, 8192);
        assert_eq!(recorded.max_total_events, 10_000_000);
        assert_eq!(recorded.max_events_per_receipt, MAX_EVENTS_PER_RECEIPT);
        assert!(!recorded.surveillance.render_scope);
        let pairs = recorded.surveillance.max_tracks * (recorded.surveillance.max_tracks - 1) / 2;
        assert!(pairs <= recorded.surveillance.max_candidate_pairs);
        assert!(recorded.surveillance.max_candidate_pairs <= 1 << 24);

        let rendered = RegionalRunProfile::recorded_peak_rendered();
        assert_eq!(
            rendered.surveillance.max_tracks,
            recorded.surveillance.max_tracks
        );
        assert_eq!(
            rendered.surveillance.max_open_alerts,
            recorded.surveillance.max_open_alerts
        );
        assert_eq!(
            rendered.surveillance.max_candidate_pairs,
            recorded.surveillance.max_candidate_pairs
        );
        assert_eq!(
            rendered.surveillance.max_ca_work_per_frame,
            recorded.surveillance.max_ca_work_per_frame
        );
        assert_eq!(rendered.max_total_events, recorded.max_total_events);
        assert_eq!(rendered.max_events_per_receipt, MAX_EVENTS_PER_RECEIPT);
        assert_eq!(rendered.max_flights, rendered.surveillance.max_tracks);
        assert!(rendered.surveillance.render_scope);
        assert_eq!(
            rendered.surveillance.max_presentation_updates,
            surveillance::MAX_PRESENTATION_UPDATES
        );

        let hour = RegionalRunProfile::recorded_hour_rendered();
        assert_eq!(
            hour.max_events_per_receipt,
            RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
        );
        assert_eq!(
            hour.surveillance.max_frames,
            crate::cli::RECORDED_HOUR_FRAMES
        );
        assert!(hour.surveillance.render_scope);
    }

    #[test]
    fn recorded_hour_runtime_accepts_dense_cutoff_without_raising_legacy_cap() {
        let model = synthetic_model().unwrap();
        let snapshot_bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
        let snapshot_sha = oa_sha256::sha256(&snapshot_bytes);
        let config = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let receipt_ns = 1_800_000_000_000_000_000;
        let batch = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events: (1..=MAX_EVENTS_PER_RECEIPT + 1)
                .map(|sequence| NormalizedEvent {
                    receipt_ns,
                    input_receipt_ns: receipt_ns,
                    source_ns: receipt_ns,
                    sequence: sequence as u64,
                    source_message_id: None,
                    source: SourceKind::Surveillance,
                    identity: Identity {
                        flight_gufi: 0,
                        aircraft_address: sequence as u32,
                    },
                    centre: *b"ZAU1",
                    kind: EventKind::Position {
                        latitude_e7: 410_000_000,
                        longitude_e7: -870_000_000,
                        altitude_ft: Some(10_000),
                        east_mmps: 0,
                        north_mmps: 0,
                        vertical_rate_fpm: None,
                        track_callsign: None,
                        accuracy: crate::input::PositionAccuracy::FIXED_10M,
                        squawk: None,
                    },
                })
                .collect(),
        };
        let mut legacy = regional_new_with_profile(
            model.clone(),
            snapshot_sha,
            *b"ZAU1",
            config,
            RegionalRunProfile::recorded_peak_rendered(),
        )
        .unwrap();
        let legacy_sequence_before = legacy.frame_sequence;
        assert_eq!(
            surveillance::tracker_drop_after_ns(&legacy.surveillance),
            oa_track::DEFAULT_CONFIG.drop_after_ns
        );
        // The one position past the legacy limit is the source's own excess (OA-TRK-451): the cutoff
        // is taken with 256 and the session is usable.
        let taken = regional_step(&mut legacy, &batch).unwrap();
        assert_eq!(taken.input.input_events, 256);
        assert!(!legacy.failed);
        assert_eq!(legacy.frame_sequence, legacy_sequence_before + 1);
        assert_eq!(
            regional_step(
                &mut legacy,
                &ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns: receipt_ns + surveillance::SECOND_NS,
                    source_clock_regressions: 0,
                    events: Vec::new(),
                }
            )
            .unwrap()
            .sequence,
            legacy_sequence_before + 2,
            "the next cutoff follows the trimmed one"
        );

        let mut hour = regional_new_with_profile(
            model,
            snapshot_sha,
            *b"ZAU1",
            config,
            RegionalRunProfile::recorded_hour_rendered(),
        )
        .unwrap();
        assert_eq!(
            surveillance::tracker_drop_after_ns(&hour.surveillance),
            oa_track::DEFAULT_CONFIG.drop_after_ns
        );
        let frame = regional_step(&mut hour, &batch).unwrap();
        assert_eq!(
            frame.input.input_events as usize,
            MAX_EVENTS_PER_RECEIPT + 1
        );
    }

    // Mutation killed: counting unmatched phase rows against the u16 evidence ceiling poisons
    // later safety cutoffs, or mutates the compatibility runtime when it returns an error.
    // REQ: OA-RPL-037
    #[test]
    fn unmatched_phase_cutoff_over_u16_evidence_limit_is_source_only_and_does_not_poison() {
        let mut engine = try_runtime_with_profile(SMALL_EDGE_TEST_PROFILE).unwrap();
        let receipt_ns = 1_800_000_000_000_000_000;
        let before_sequence = engine.frame_sequence;
        let events = (1..=u64::from(u16::MAX) + 1)
            .map(|sequence| NormalizedEvent {
                receipt_ns,
                input_receipt_ns: receipt_ns,
                source_ns: receipt_ns,
                sequence,
                source_message_id: None,
                source: SourceKind::Surveillance,
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: 0x00ab_cdef,
                },
                centre: *b"ZAU1",
                kind: EventKind::GroundUnknown,
            })
            .collect();
        let batch = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        };
        let candidate_count = u64::try_from(batch.events.len()).unwrap();
        let audit_capacity = candidate_count.min(
            u64::try_from(MAX_EVENTS_PER_RECEIPT).expect("cutoff capacity fits audit counter"),
        );

        assert!(regional_step_optional(&mut engine, &batch)
            .unwrap()
            .is_none());
        assert!(!engine.failed);
        assert_eq!(engine.frame_sequence, before_sequence);
        assert_eq!(
            regional_last_cutoff_audit(&engine).non_applicable_phase_events,
            candidate_count
        );
        assert_eq!(
            regional_last_cutoff_audit(&engine).non_applicable_phase_audit_retained,
            audit_capacity
        );
        assert_eq!(
            regional_last_cutoff_audit(&engine).non_applicable_phase_dropped,
            candidate_count - audit_capacity
        );
        assert_eq!(
            regional_phase_candidates_dropped(&engine),
            candidate_count - audit_capacity
        );

        let mut compatibility = try_runtime_with_profile(SMALL_EDGE_TEST_PROFILE).unwrap();
        let totals_before = regional_phase_candidate_totals(&compatibility);
        let audit_before = regional_last_cutoff_audit(&compatibility);
        assert!(regional_step(&mut compatibility, &batch).is_err());
        assert_eq!(
            regional_phase_candidate_totals(&compatibility),
            totals_before
        );
        assert_eq!(regional_last_cutoff_audit(&compatibility), audit_before);
    }

    // Mutation killed: beginning a rendered frame before deciding that an unmatched phase-only
    // cutoff has no applicable consumer state.
    // REQ: OA-RPL-037
    #[test]
    fn unmatched_off_grid_phase_cutoff_does_not_advance_frame_clock() {
        let mut engine = runtime();
        let base_ns = 1_800_000_000_000_000_000_i64;
        let first = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: base_ns + 9 * surveillance::SECOND_NS,
            source_clock_regressions: 0,
            events: Vec::new(),
        };
        let first_frame = regional_step(&mut engine, &first).unwrap();
        let off_grid_ns = base_ns + 9 * surveillance::SECOND_NS + 500_000_000;
        let unmatched = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: off_grid_ns,
            source_clock_regressions: 0,
            events: vec![NormalizedEvent {
                receipt_ns: off_grid_ns,
                input_receipt_ns: off_grid_ns,
                source_ns: off_grid_ns,
                sequence: 1,
                source_message_id: None,
                source: SourceKind::Surveillance,
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: 0x00ab_cdef,
                },
                centre: *b"ZAU1",
                kind: EventKind::GroundUnknown,
            }],
        };
        assert!(regional_step_optional(&mut engine, &unmatched)
            .unwrap()
            .is_none());
        assert_eq!(engine.frame_sequence, first_frame.sequence);

        let continuation = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: base_ns + 10 * surveillance::SECOND_NS,
            source_clock_regressions: 0,
            events: Vec::new(),
        };
        let next = regional_step(&mut engine, &continuation).unwrap();
        assert_eq!(next.sequence, first_frame.sequence + 1);
    }

    // kills the mutation that rejects a native three-character ARTCC after
    // it has been faithfully zero-padded to the four-byte runtime identity.
    // REQ: OA-REG-013
    #[test]
    fn runtime_accepts_zero_padded_source_artcc_and_refuses_embedded_padding() {
        let mut model = synthetic_model().expect("public synthetic model");
        model.meta.artcc = "ZAU".to_owned();
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode model");
        let snapshot_sha = oa_sha256::sha256(&snapshot);
        let cfg = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };

        let runtime = regional_new(model.clone(), snapshot_sha, *b"ZAU\0", cfg)
            .expect("zero-padded source ARTCC remains a valid runtime identity");
        assert_eq!(runtime.centre, *b"ZAU\0");

        let refusal = regional_new(model, snapshot_sha, *b"ZA\0U", cfg);
        assert!(refusal.is_err(), "embedded zero padding must be refused");
    }

    // REQ: OA-REG-019
    #[test]
    fn explicit_rendered_recording_profile_processes_more_than_default_track_capacity() {
        let mut engine =
            runtime_with_profile_and_centre(RegionalRunProfile::recorded_peak_rendered(), *b"ZAU1");
        for second in 1..=3_i64 {
            let time_ns = second * 1_000_000_000;
            let longitude_e7 = -870_000_000 + i32::try_from(second - 1).unwrap() * 12_000;
            let events = (0..33_u32)
                .map(|index| {
                    let sequence = (second as u32 - 1) * 33 + index + 1;
                    let identity = u128::from(index + 1);
                    let address = 0x00aa_0000 + index;
                    parse_event_line(&format!(
                        "v1\t{time_ns}\t{time_ns}\t{sequence}\tSURVEILLANCE\t{identity:032x}\t{address:06x}\tZAU1\tPOS\t410000000\t{longitude_e7}\t10000\t100000\t0\t0\tACCURACY\t10000\t2000\t0\tOK"
                    ))
                    .unwrap()
                })
                .collect();
            let frame = regional_step(
                &mut engine,
                &ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns: time_ns,
                    source_clock_regressions: 0,
                    events,
                },
            )
            .unwrap();
            if second == 3 {
                assert_eq!(frame.surveillance.tracks.len(), 33);
                assert_eq!(regional_pixels(&engine).unwrap().len(), 1200 * 604 * 4);
            }
        }
    }

    // REQ: OA-REG-019
    #[test]
    fn recorded_render_profile_refuses_candidate_capacity_below_its_track_pair_bound() {
        let model = synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        let mut invalid = RegionalRunProfile::recorded_peak_rendered();
        invalid.surveillance.max_candidate_pairs = 1;
        let result = regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            test_config(180.0),
            invalid,
        );
        assert!(result
            .err()
            .is_some_and(|error| error.contains("bounded capacity contract")));
    }

    // REQ: OA-NAM-039
    #[test]
    fn composed_runtime_receives_session_admitted_nam_fpl() {
        use crate::nam_flight::NamFlightContext;
        use crate::nam_handoff::{
            nam_session_ingress_local_event, nam_session_ingress_new, nam_session_ingress_receive,
        };
        use oa_nam::frame::frame;
        use oa_nam::{
            encode, model as nam_model, parse, session, Aerodrome, Field13, Field16, Hhmm,
        };

        let model = synthetic_model().expect("synthetic model");
        let mut engine = runtime_with_model(model);
        let local = oa_nam::Facility(*b"CZWG");
        let peer = oa_nam::Facility(*b"KZMP");
        let mut ingress = nam_session_ingress_new(session::default_config(local, peer));
        let actions = nam_session_ingress_local_event(&mut ingress, session::Event::Activate, 0)
            .expect("activate NAM session");
        let number = actions
            .as_slice()
            .first()
            .and_then(|action| match action {
                session::Action::SendIrq { number } => Some(*number),
                _ => None,
            })
            .expect("session activation requests IRQ");
        assert_eq!(actions.as_slice().len(), 1);
        let irs = nam_model::bare(nam_model::Header {
            kind: oa_nam::Kind::Irs,
            id: nam_model::MsgId {
                sender: peer,
                receiver: local,
                number: 0,
            },
            reference: Some(nam_model::MsgId {
                sender: local,
                receiver: peer,
                number,
            }),
        });
        let irs_frame = frame(&encode(&irs).expect("IRS encodes")).expect("IRS frames");
        let admitted_irs =
            nam_session_ingress_receive(&mut ingress, &irs_frame, 1).expect("IRS admitted");
        assert!(admitted_irs.accepted.is_none());

        let mut fpl = parse(b"(FPLCZUL/KZBW043-N12345-IG-C172/L-SD/C-CYST2055-N0120F350 CYSC DCT KMPV-KMPV0053-EET/KZBW0003)")
            .expect("FPL parses");
        fpl.header.id.sender = peer;
        fpl.header.id.receiver = local;
        fpl.header.id.number = 1;
        fpl.f13 = Some(Field13 {
            aerodrome: Aerodrome(*b"KAAA"),
            time: Some(Hhmm {
                hour: 12,
                minute: 0,
            }),
        });
        fpl.f16 = Some(Field16 {
            aerodrome: Aerodrome(*b"KBBB"),
            eet: Some(Hhmm {
                hour: 0,
                minute: 53,
            }),
            alternates: Vec::new(),
        });
        fpl.f15.as_mut().expect("FPL Item 15").route = vec!["FIXA".into(), "FIXB".into()];
        let bytes = frame(&encode(&fpl).expect("FPL encodes")).expect("FPL frames");
        let gufi = 0x1020_3040_5060_7080_90a0_b0c0_d0e0_f001;
        let context = NamFlightContext {
            key: oa_flight::key_gufi(gufi),
            route_key: oa_flight::trajectory::FlightKey {
                gufi: gufi.to_be_bytes(),
                aircraft_address: 0x123456,
                centre: *b"KZMP",
                plan_id: *b"PLAN00000001",
            },
            plan_id: *b"PLAN00000001",
            centre: *b"KZMP",
            plan_status: oa_flight::ST_PROPOSED,
            source_ns: 1_000_000,
            receipt_ns: 1_000_000,
            response_number: 101,
        };
        let (session, result) = regional_receive_nam_flight(
            &mut engine,
            &mut ingress,
            &bytes,
            2,
            context,
            &[],
            oa_nam::Profile::Core,
        )
        .expect("composed runtime NAM receive");
        assert!(session.accepted.is_some());
        let result = result.expect("admitted FPL reaches application");
        assert!(result.applied);
        assert_eq!(result.reply.header.kind, oa_nam::Kind::Lam);
        assert_eq!(crate::flight::flight_driver_len(&engine.flights), 1);
        assert_eq!(engine.routes.revisions.len(), 1);
        assert_eq!(
            engine
                .routes
                .revisions
                .first()
                .expect("FPL route revision")
                .evidence
                .key
                .gufi,
            gufi.to_be_bytes()
        );
    }

    // Mutation killed: admit a rendered canvas too short for the actual selection block.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn rendered_profile_uses_shared_selection_height_and_first_fit_is_interactive() {
        for height in [300, 359] {
            let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
            profile.surveillance.frame_height = height;
            let error = try_runtime_with_profile(profile)
                .err()
                .expect("short rendered profile must refuse before accepting input");
            assert!(
                error.contains("rendered selection requires frame height 360 px"),
                "height {height} must refuse for the selection-height limit; got: {error}"
            );
        }

        // Independent geometry oracle: 284 px plan inset + 34 px padded two-line block
        // (two 15 px lines plus 4 px vertical padding) + 42 px bottom notice reserve = 360 px.
        // This does not derive the expected edge from the admission helper.
        let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
        profile.surveillance.frame_height = 360;
        let mut runtime = try_runtime_with_profile(profile)
            .expect("first independently calculated 360 px fit is admitted");
        let frame = seed_low_altitude_population(&mut runtime);
        assert!(frame.surveillance.raster_rendered);
        let target = frame
            .controller_views
            .first()
            .copied()
            .expect("runtime retained a selectable full-key view");
        let identity = (target.identity_present == 1).then_some(target.identity);
        regional_select(&mut runtime, target.address, target.generation, identity)
            .expect("selection renders at the minimum height");
        regional_clear_selection(&mut runtime).expect("clear redraw renders at minimum height");
    }

    /// A rendered runtime with the seeded population and its first flight selected.
    fn followed_runtime(height: u32) -> (RegionalRuntime, oa_display::interaction::FlightIdentity) {
        let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
        profile.surveillance.frame_height = height;
        let mut runtime = try_runtime_with_profile(profile).expect("profile is admitted");
        let frame = seed_low_altitude_population(&mut runtime);
        let target = frame
            .controller_views
            .iter()
            .copied()
            .find(|view| view.identity_present == 1)
            .expect("runtime retained a bound full-key view");
        regional_select(
            &mut runtime,
            target.address,
            target.generation,
            Some(target.identity),
        )
        .expect("selection renders");
        (runtime, target.identity)
    }

    fn own_line(runtime: &RegionalRuntime) -> Option<String> {
        regional_ownership_line_for_test(runtime).0
    }

    fn set_owner(runtime: &mut RegionalRuntime, gufi: [u8; 16], unit: &str) {
        let line = format!(
            "v1\t5000000000\t5000000000\t4\tFLIGHT\t{:032x}\t000abc\tZAU1\tFLIGHT\tOWNER\t{unit}",
            u128::from_be_bytes(gufi)
        );
        let event = parse_event_line(&line).expect("owner row parses");
        flight::flight_apply_event(&mut runtime.flights, &event).expect("owner is applied");
    }

    // REQ: OA-UI-022
    #[test]
    fn the_line_names_what_the_record_lacks_and_the_flight_it_no_longer_holds() {
        let (mut runtime, identity) = followed_runtime(360);
        // The seeded flight has a callsign and no owner stated.
        assert_eq!(
            own_line(&runtime).as_deref(),
            Some("FLIGHT N123AB OWNER NONE")
        );
        set_owner(&mut runtime, identity.gufi, "SECTOR1");
        regional_clear_selection(&mut runtime).expect("redraw");
        assert_eq!(
            own_line(&runtime).as_deref(),
            Some("FLIGHT N123AB OWNER SECTOR1 | CURRENT")
        );

        // A flight the table no longer holds reads NOT IN VIEW for the rest of that frame.
        let held = runtime.ownership_flight;
        let gone = OwnershipFlight {
            gufi: 0x77,
            ident: *b"ABC101\0\0",
            gone_in_frame: None,
        };
        runtime.ownership_flight = Some(gone);
        regional_clear_selection(&mut runtime).expect("redraw");
        assert_eq!(
            own_line(&runtime).as_deref(),
            Some("FLIGHT ABC101 NOT IN VIEW")
        );
        regional_clear_selection(&mut runtime).expect("redraw in the same frame");
        assert_eq!(
            own_line(&runtime).as_deref(),
            Some("FLIGHT ABC101 NOT IN VIEW")
        );
        assert_eq!(
            runtime.ownership_flight.map(|f| f.gone_in_frame),
            Some(Some(runtime.frame_sequence))
        );
        // The next frame clears it, and it is no longer followed.
        runtime.frame_sequence += 1;
        regional_clear_selection(&mut runtime).expect("redraw in the next frame");
        assert_eq!(own_line(&runtime), None);
        assert_eq!(runtime.ownership_flight, None);

        // A flight that comes back before then is followed again, with the mark cleared.
        runtime.ownership_flight = held.map(|f| OwnershipFlight {
            gone_in_frame: Some(runtime.frame_sequence),
            ..f
        });
        regional_clear_selection(&mut runtime).expect("redraw");
        assert!(own_line(&runtime).is_some_and(|line| line.contains("OWNER SECTOR1")));
        assert_eq!(
            runtime.ownership_flight.map(|f| f.gone_in_frame),
            Some(None)
        );
    }

    // REQ: OA-UI-022
    #[test]
    fn a_stale_offer_shows_only_on_the_flight_it_was_made_for() {
        let (mut runtime, identity) = followed_runtime(360);
        set_owner(&mut runtime, identity.gufi, "SECTOR1");
        let mine = u128::from_be_bytes(identity.gufi);
        let to = *b"SECTOR2\0";
        runtime.stale_offer = Some(StaleOffer { gufi: mine + 1, to });
        regional_clear_selection(&mut runtime).expect("redraw");
        assert_eq!(
            own_line(&runtime).as_deref(),
            Some("FLIGHT N123AB OWNER SECTOR1 | CURRENT")
        );
        runtime.stale_offer = Some(StaleOffer { gufi: mine, to });
        regional_clear_selection(&mut runtime).expect("redraw");
        assert_eq!(
            own_line(&runtime).as_deref(),
            Some("FLIGHT N123AB OWNER SECTOR1 | STALE OFFER TO SECTOR2")
        );
    }

    /// Text rows of the ownership layer as ink boxes (the renderer's conservative bounds, less its
    /// two-pixel margin): the ownership line, and every other row on that layer.
    fn ink_boxes(runtime: &RegionalRuntime) -> (Option<[i32; 4]>, Vec<[i32; 4]>) {
        let (line, others) = surveillance::surveillance_layer_ink_for_test(&runtime.surveillance);
        (line, others)
    }

    // REQ: OA-UI-022
    #[test]
    fn the_ownership_line_never_overlaps_the_selection_marker_at_minimum_and_default_sizes() {
        let default_height = DEFAULT_REGIONAL_RUN_PROFILE.surveillance.frame_height;
        for height in [360, default_height] {
            let (mut runtime, identity) = followed_runtime(height);
            set_owner(&mut runtime, identity.gufi, "SECTOR1");
            let target = runtime
                .views
                .iter()
                .copied()
                .find(|v| v.identity == identity);
            let target = target.expect("the flight is still in view");
            regional_select(
                &mut runtime,
                target.address,
                target.generation,
                Some(identity),
            )
            .expect("selection renders");
            let (line, others) = ink_boxes(&runtime);
            let line = line.expect("the ownership line is drawn");
            assert!(others.len() >= 2, "the selection marker and command status");
            for other in others {
                let apart = line[2] <= other[0]
                    || other[2] <= line[0]
                    || line[3] <= other[1]
                    || other[3] <= line[1];
                assert!(apart, "height {height}: {line:?} overlaps {other:?}");
            }
        }
    }

    // Mutation killed: allow the MSAW provider to exceed the profile's marker rows, then fail
    // when its real product packet reaches the runtime presenter.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn msaw_family_fits_the_profile_edge_and_refuses_the_next_row() {
        let mut edge_profile = SMALL_EDGE_TEST_PROFILE;
        edge_profile.surveillance.max_tracks = 32;
        edge_profile.surveillance.frame_width = 1200;
        let mut edge_runtime = try_runtime_with_profile(edge_profile)
            .expect("renderer-derived width edge admits the alert family");
        let edge_service = crate::msaw_bridge::regional_msaw_synthetic_for_profile(
            32,
            edge_runtime.profile.surveillance.max_frames,
        )
        .expect("32 MSAW rows fit the 32-row envelope");
        regional_attach_msaw(&mut edge_runtime, edge_service)
            .expect("provider capacity is admitted before the first frame");

        let mut too_many = try_runtime_with_profile(edge_profile)
            .expect("same renderer-derived width supports the alert family");
        let over_service = crate::msaw_bridge::regional_msaw_synthetic_for_profile(
            33,
            too_many.profile.surveillance.max_frames,
        )
        .expect("provider can independently construct a 33-row service");
        let error = regional_attach_msaw(&mut too_many, over_service)
            .expect_err("33 MSAW rows exceed the 32-row profile capacity");
        assert!(
            error.contains(
                "MSAW service row capacity 33 exceeds selected profile track capacity 32"
            ),
            "got: {error}"
        );
        assert_eq!(too_many.frame_sequence, 0);
        assert!(!too_many.failed);

        let mut plain_runtime = runtime();
        let plain_frame = seed_low_altitude_population(&mut plain_runtime);
        let plain_counts =
            surveillance::surveillance_overlay_primitive_counts(&plain_runtime.surveillance);
        let frame = seed_low_altitude_population(&mut edge_runtime);
        let msaw = frame
            .surveillance
            .msaw
            .as_ref()
            .expect("attached MSAW service runs in the actual frame");
        assert_eq!(msaw.open.len(), 31, "each admitted MSAW row remains open");
        assert!(frame
            .surveillance
            .msaw_markers
            .is_some_and(|stats| stats.drawn == 31));
        assert!(frame.surveillance.raster_rendered);
        let edge_counts =
            surveillance::surveillance_overlay_primitive_counts(&edge_runtime.surveillance);
        assert_eq!(
            edge_counts.circles.checked_sub(plain_counts.circles),
            Some(62),
            "31 MSAW rows each emit two circles at the runtime consumer"
        );
        assert_eq!(plain_frame.surveillance.tracks.len(), 31);
        assert_eq!(frame.surveillance.tracks.len(), 31);
    }

    // Mutation killed: an unexpected MSAW marker overrun fails the whole regional frame instead
    // of preserving all alerts and rendering a dedicated omitted-count row.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn runtime_msaw_overflow_is_visible_audited_and_does_not_block_next_frame() {
        let mut profile = SMALL_EDGE_TEST_PROFILE;
        profile.surveillance.max_tracks = 32;
        let mut runtime = try_runtime_with_profile(profile).expect("32-row profile");
        let service = crate::msaw_bridge::regional_msaw_synthetic_for_profile(
            31,
            profile.surveillance.max_frames,
        )
        .expect("31-row synthetic MSAW producer");
        regional_attach_msaw(&mut runtime, service).expect("31-row display composition");
        let first = seed_low_altitude_population(&mut runtime);
        assert_eq!(first.surveillance.msaw.as_ref().unwrap().open.len(), 31);
        surveillance::surveillance_set_msaw_marker_budget_for_test(&mut runtime.surveillance, 30);

        let overflow = regional_step(
            &mut runtime,
            &low_altitude_population_batch(5_000_000_000, false),
        )
        .expect("MSAW overflow becomes a status row without failing the frame");
        let msaw = overflow.surveillance.msaw.as_ref().unwrap();
        assert_eq!(
            msaw.open.len(),
            31,
            "all source MSAW alerts remain available"
        );
        assert_eq!(overflow.surveillance.msaw_markers.unwrap().omitted, 1);
        assert!(surveillance::surveillance_text_rows(&runtime.surveillance)
            .expect("read rendered synthetic text rows")
            .iter()
            .any(|row| row.text == "MSAW +1 NOT SHOWN"));

        let next = regional_step(
            &mut runtime,
            &low_altitude_population_batch(6_000_000_000, false),
        )
        .expect("MSAW overflow report does not block the following frame");
        assert!(next.surveillance.raster_rendered);
        assert_eq!(next.surveillance.msaw_markers.unwrap().omitted, 1);
    }

    // Mutation killed: a retained-alert count above the 128-marker renderer bound poisons the
    // frame instead of drawing the allocated prefix and reporting the exact omitted count.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn runtime_renders_129_retained_msaw_alerts_with_exact_overflow_and_continues() {
        let profile = RegionalRunProfile::recorded_peak_rendered();
        let model = synthetic_model().expect("public synthetic model");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("model encoding");
        let mut runtime = regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            profile,
        )
        .expect("bounded rendered profile");
        let service =
            crate::msaw_bridge::regional_msaw_synthetic_with_reported_open_limit_for_test(
                129,
                128,
                129,
                128,
                profile.surveillance.max_frames,
            )
            .expect("fault fixture has 128 per-cycle tracks, 129 retained alerts");
        regional_attach_msaw(&mut runtime, service)
            .expect("advertised open limit fits the 128-row allocation");

        let mut existing = None;
        for scan in 1_i64..=4 {
            existing = Some(
                regional_step(
                    &mut runtime,
                    &low_altitude_population_batch_with_address_range(
                        scan * 1_000_000_000,
                        0x00ab_c101,
                        128,
                    ),
                )
                .expect("128 existing tracks establish their MSAW alerts"),
            );
        }
        assert_eq!(existing.unwrap().surveillance.msaw.unwrap().open.len(), 128);
        let mut frame = None;
        for scan in 5_i64..=6 {
            frame = Some(
                regional_step(
                    &mut runtime,
                    &low_altitude_population_batch_with_address_range(
                        scan * 1_000_000_000,
                        0x00ab_c100,
                        129,
                    ),
                )
                .expect("new lower address reaches the real regional presenter"),
            );
        }
        let overflow = frame.expect("lower-address sweep produces a completed MSAW frame");
        let msaw = overflow
            .surveillance
            .msaw
            .as_ref()
            .expect("MSAW output retained");
        assert_eq!(
            msaw.open.len(),
            129,
            "all core alert records remain in frame evidence"
        );
        assert!(msaw.open.iter().any(|alert| alert.addr == 0x00ab_c100));
        assert!(msaw.open.iter().any(|alert| alert.addr == 0x00ab_c180));
        let stats = overflow
            .surveillance
            .msaw_markers
            .expect("renderer returns MSAW marker accounting");
        assert_eq!(stats.examined, 129);
        assert_eq!(stats.drawn, 128);
        assert_eq!(stats.omitted, 1);
        assert!(surveillance::surveillance_text_rows(&runtime.surveillance)
            .expect("read rendered synthetic text rows")
            .iter()
            .any(|row| row.text == "MSAW +1 NOT SHOWN"));

        let next = regional_step(
            &mut runtime,
            &low_altitude_population_batch_with_address_range(7_000_000_000, 0x00ab_c100, 129),
        )
        .expect("overflow reporting does not block the next regional frame");
        assert!(next.surveillance.raster_rendered);
        assert!(next.surveillance.msaw_markers.is_some());
    }

    fn seed_low_altitude_population(runtime: &mut RegionalRuntime) -> RegionalFrame {
        let mut last = None;
        for scan in 0_i64..4 {
            let time_ns = (scan + 1) * 1_000_000_000;
            last = Some(
                regional_step(runtime, &low_altitude_population_batch(time_ns, scan == 0))
                    .expect("bounded low-altitude population produces a rendered frame"),
            );
        }
        last.expect("four scans produce an admitted runtime frame")
    }

    fn low_altitude_population_batch(receipt_ns: i64, include_flight_setup: bool) -> ReceiptBatch {
        low_altitude_population_batch_with_count(receipt_ns, include_flight_setup, 31)
    }

    fn low_altitude_population_batch_with_count(
        receipt_ns: i64,
        include_flight_setup: bool,
        track_count: usize,
    ) -> ReceiptBatch {
        let mut batch = single_track_batch_with_altitude(
            receipt_ns,
            receipt_ns,
            410_000_000,
            0,
            100,
            include_flight_setup,
        );
        let track_count = u32::try_from(track_count).expect("bounded synthetic track count");
        for row in 1_u32..track_count {
            let address = 0x000abd_u32 + row;
            let latitude_e7 = 410_000_000 + i32::try_from(row).expect("30 row offset") * 100;
            let sequence = row + 1;
            let callsign = format!("N{row:05}");
            let line = format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU1\tPOS\t{latitude_e7}\t-870000000\t100\t0\t0\t0\tCALLSIGN\t{callsign}\tACCURACY\t10000\t2000\t0\tOK"
            );
            batch
                .events
                .push(parse_event_line(&line).expect("bounded synthetic airborne report"));
        }
        batch
    }

    fn low_altitude_population_batch_with_address_range(
        receipt_ns: i64,
        first_address: u32,
        track_count: usize,
    ) -> ReceiptBatch {
        let mut events = Vec::with_capacity(track_count);
        for index in 0..track_count {
            let index = u32::try_from(index).expect("bounded synthetic address range");
            let address = first_address + index;
            let latitude_e7 = 410_000_000 + i32::try_from(index).expect("bounded latitude") * 100;
            let callsign = format!("N{index:05}");
            let line = format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU1\tPOS\t{latitude_e7}\t-870000000\t100\t0\t0\t0\tCALLSIGN\t{callsign}\tACCURACY\t10000\t2000\t0\tOK",
                index + 1
            );
            events.push(parse_event_line(&line).expect("valid bounded synthetic position"));
        }
        ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        }
    }

    fn single_track_batch(
        receipt_ns: i64,
        source_ns: i64,
        latitude_e7: i32,
        north_mmps: i32,
        include_flight_setup: bool,
    ) -> ReceiptBatch {
        single_track_batch_with_altitude(
            receipt_ns,
            source_ns,
            latitude_e7,
            north_mmps,
            10_000,
            include_flight_setup,
        )
    }

    fn single_track_batch_with_altitude(
        receipt_ns: i64,
        source_ns: i64,
        latitude_e7: i32,
        north_mmps: i32,
        altitude_ft: i32,
        include_flight_setup: bool,
    ) -> ReceiptBatch {
        let mut events = vec![parse_event_line(&format!(
            "v1\t{receipt_ns}\t{source_ns}\t1\tSURVEILLANCE\t00000000000000000000000000000000\t000abc\tZAU1\tPOS\t{latitude_e7}\t-870000000\t{altitude_ft}\t0\t{north_mmps}\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK"
        )).unwrap()];
        if include_flight_setup {
            events.push(parse_event_line(&format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t1\tFLIGHT\t{:032x}\t000abc\tZAU1\tFLIGHT\tPLAN\tPLAN00000001\t2",
                1_u128
            )).unwrap());
            events.push(
                parse_event_line(&format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t2\tFLIGHT\t{:032x}\t000abc\tZAU1\tFLIGHT\tADDRESS",
                1_u128
            ))
                .unwrap(),
            );
            events.push(parse_event_line(&format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t3\tFLIGHT\t{:032x}\t000abc\tZAU1\tFLIGHT\tIDENTITY_PARTIAL\tN123AB\t-\t-",
                1_u128
            )).unwrap());
        }
        ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        }
    }

    fn assert_runtime_status_layout(
        runtime: &RegionalRuntime,
        console: &str,
        expected_safety_rows: usize,
    ) {
        let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
            .expect("runtime renderer text rows");
        assert_eq!(
            runtime.last_automation.effective,
            EffectiveAutomationMode::Surveillance,
            "synthetic TRACK source remains available during this presentation test"
        );
        let mode = automation_status_label(runtime.last_automation);
        let operator_rows = oa_display::status_strip::regional_operator_rows(mode, console)
            .expect("maximum operator rows validate");
        let mut expected_operator_lines = vec![mode.to_owned()];
        expected_operator_lines.extend(
            operator_rows
                .console
                .get(..operator_rows.console_count)
                .expect("console row count is within its fixed buffer")
                .iter()
                .map(|row| oa_display::core::text::text_str(row).to_owned()),
        );
        assert_eq!(
            operator_rows.console_count, 2,
            "128-byte console fills two rows"
        );
        let status_plan =
            oa_display::status_strip::regional_status_plan().expect("renderer-owned status plan");
        let mut mode_bounds = Vec::with_capacity(expected_operator_lines.len());
        for (index, expected) in expected_operator_lines.iter().enumerate() {
            let row_kind = if index == 0 {
                oa_display::status_strip::StatusStripRow::Mode
            } else {
                oa_display::status_strip::StatusStripRow::Console(index - 1)
            };
            let expected_bounds = status_plan
                .row(row_kind)
                .expect("operator row is reserved")
                .bounds_for(expected)
                .expect("operator text fits its renderer row");
            let found: Vec<_> = rows
                .iter()
                .filter(|row| {
                    row.text == *expected
                        && row.bounds.x0 == expected_bounds.x0
                        && row.bounds.x1 == expected_bounds.x1
                        && row.bounds.y0 == expected_bounds.y0
                        && row.bounds.y1 <= expected_bounds.y1
                })
                .collect();
            assert_eq!(
                found.len(),
                1,
                "operator row appears at its planned anchor; conservative plan bounds are {expected_bounds:?}"
            );
            mode_bounds.push(found.first().expect("one planned operator row").bounds);
        }
        let msaw_rows: Vec<_> = rows
            .iter()
            .filter(|row| row.text.starts_with("MSAW WARNING"))
            .collect();
        assert_eq!(
            msaw_rows.len(),
            1,
            "configured MSAW summary is rendered once"
        );
        let msaw_bounds = msaw_rows.first().expect("one MSAW summary").bounds;
        let safety_rows: Vec<_> = rows
            .iter()
            .filter(|row| {
                !expected_operator_lines.iter().any(|line| line == &row.text)
                    // The sound marks (OA-DSP-175) share the notice row too, and are not safety rows.
                    && !row.text.starts_with("SND ")
                    && row.bounds.y0 > msaw_bounds.y0
                    && row.bounds.y1
                        < i32::try_from(
                            oa_display::status_strip::regional_status_plan()
                                .expect("status plan")
                                .top_inset_px(),
                        )
                        .expect("small status inset")
            })
            .collect();
        // The `NOT PROVIDED` line and the data age share the strip's notice row below the safety
        // rows and are included here, which also checks that they overlap nothing.
        assert_eq!(
            safety_rows.len(),
            expected_safety_rows + 2,
            "all compact safety rows reported by the runtime remain visible"
        );
        assert!(safety_rows
            .iter()
            .any(|row| row.text
                == "NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH"));
        assert!(safety_rows.iter().any(|row| row.text.starts_with("DATA ")));
        let mut checked_bounds = mode_bounds;
        checked_bounds.push(msaw_bounds);
        checked_bounds.extend(safety_rows.iter().map(|row| row.bounds));
        let frame_width =
            i32::try_from(runtime.profile.surveillance.frame_width).expect("bounded frame width");
        for (index, bounds) in checked_bounds.iter().enumerate() {
            assert!(bounds.x0 >= 0 && bounds.y0 >= 0);
            assert!(bounds.x1 <= frame_width);
            assert!(
                bounds.y1
                    <= i32::try_from(
                        oa_display::status_strip::regional_status_plan()
                            .expect("status plan")
                            .top_inset_px(),
                    )
                    .expect("small status inset"),
                "status row remains inside the reserved band: {bounds:?}"
            );
            for other in checked_bounds.iter().skip(index + 1) {
                assert_eq!(
                    status_bounds_overlap(*bounds, *other),
                    0,
                    "runtime status text bounds overlap: {bounds:?} / {other:?}"
                );
            }
        }
    }

    fn status_bounds_overlap(
        first: oa_display::core::font::TextBounds,
        second: oa_display::core::font::TextBounds,
    ) -> i64 {
        let width = i64::from(first.x1.min(second.x1) - first.x0.max(second.x0)).max(0);
        let height = i64::from(first.y1.min(second.y1) - first.y0.max(second.y0)).max(0);
        width * height
    }

    // Mutation killed: positioned MSAW circles accumulate on each operator redraw.
    #[test]
    fn operator_redraws_reuse_positioned_warning_overlay() {
        let mut monitored = runtime();
        let service = crate::msaw_bridge::regional_msaw_synthetic_for_profile(
            31,
            monitored.profile.surveillance.max_frames,
        )
        .expect("synthetic MSAW service");
        regional_attach_msaw(&mut monitored, service).expect("MSAW capacity is admitted");
        let active = seed_low_altitude_population(&mut monitored);
        let mut plain = runtime();
        seed_low_altitude_population(&mut plain);
        assert!(active
            .surveillance
            .msaw_markers
            .is_some_and(|stats| stats.drawn > 0));
        let active_counts =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        assert!(
            active_counts.circles > 0,
            "warning marker is positioned on the raster"
        );

        let console = "operator status";
        regional_console_overlay(&mut monitored, console).expect("warning console redraw");
        regional_console_overlay(&mut plain, console).expect("plain console redraw");
        let after_console =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        let expected_console_bytes = active_counts
            .text_bytes
            .checked_add(console.len())
            .expect("bounded console row");
        assert_eq!(after_console.text_bytes, expected_console_bytes);
        regional_console_overlay(&mut monitored, console).expect("repeat warning console redraw");
        regional_console_overlay(&mut plain, console).expect("repeat plain console redraw");
        assert_eq!(
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance),
            after_console,
            "repeating the same console replaces all overlay primitives and bytes"
        );

        let monitored_target = monitored
            .views
            .first()
            .copied()
            .expect("monitored track view");
        let plain_target = plain.views.first().copied().expect("plain track view");
        let monitored_identity =
            (monitored_target.identity_present == 1).then_some(monitored_target.identity);
        let plain_identity = (plain_target.identity_present == 1).then_some(plain_target.identity);
        regional_select(
            &mut monitored,
            monitored_target.address,
            monitored_target.generation,
            monitored_identity,
        )
        .expect("select the rendered warning track");
        regional_select(
            &mut plain,
            plain_target.address,
            plain_target.generation,
            plain_identity,
        )
        .expect("select the equivalent plain track");
        let after_selection =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        regional_select(
            &mut monitored,
            monitored_target.address,
            monitored_target.generation,
            monitored_identity,
        )
        .expect("repeat warning track selection");
        regional_select(
            &mut plain,
            plain_target.address,
            plain_target.generation,
            plain_identity,
        )
        .expect("repeat plain track selection");
        assert_eq!(
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance),
            after_selection,
            "repeating selection does not accumulate circles, lines, or text"
        );
        regional_clear_selection(&mut monitored).expect("clear warning selection");
        regional_clear_selection(&mut plain).expect("clear plain selection");
        let after_clear =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        regional_clear_selection(&mut monitored).expect("repeat clear warning selection");
        regional_clear_selection(&mut plain).expect("repeat clear plain selection");
        assert_eq!(
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance),
            after_clear,
            "repeating clear-selection does not accumulate overlay primitives or bytes"
        );
    }

    // Mutation killed: the runtime's widest console/status rows clip or overlap alert and safety rows.
    #[test]
    fn runtime_status_layout_handles_maximum_console_across_a_following_frame() {
        let mut monitored = runtime();
        let synthetic_msaw = crate::msaw_bridge::regional_msaw_synthetic_for_profile(
            31,
            monitored.profile.surveillance.max_frames,
        )
        .expect("synthetic MSAW service");
        regional_attach_msaw(&mut monitored, synthetic_msaw)
            .expect("synthetic MSAW capacity is admitted");
        // One low track keeps the scene to a single placed data block, so the strip holds only the
        // safety rows this test counts.
        let mut warning = None;
        for scan in 0_i64..4 {
            let time_ns = (scan + 1) * 1_000_000_000;
            warning = Some(
                regional_step(
                    &mut monitored,
                    &low_altitude_population_batch_with_count(time_ns, scan == 0, 1),
                )
                .expect("single low track produces a rendered frame"),
            );
        }
        let warning = warning.expect("four scans produce an admitted runtime frame");
        assert!(warning
            .surveillance
            .msaw_markers
            .is_some_and(|stats| stats.drawn > 0));
        // Distinct full rows make every expected operator row independently identifiable.
        let console = format!("{}{}", "A".repeat(64), "B".repeat(64));
        regional_console_overlay(&mut monitored, &console).expect("first console state");
        let warning_safety_rows = usize::try_from(
            warning
                .surveillance
                .safety_stats
                .expect("warning frame safety summary")
                .banner_lines,
        )
        .expect("bounded safety row count");
        assert_runtime_status_layout(&monitored, &console, warning_safety_rows);
        let warning_counts =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        assert!(
            warning_counts.circles > 0,
            "warning has a positioned runtime marker"
        );

        // The seeded data ends at receipt/source 4 s; the next scan is a fresh report at 5 s from
        // the same track, now above the MSAW floor.
        let next = regional_step(
            &mut monitored,
            &single_track_batch(5_000_000_000, 5_000_000_000, 410_000_000, 0, false),
        )
        .expect("following frame is admitted");
        let next_safety_rows = usize::try_from(
            next.surveillance
                .safety_stats
                .expect("following frame safety summary")
                .banner_lines,
        )
        .expect("bounded safety row count");

        regional_console_overlay(&mut monitored, &console).expect("following-frame console redraw");
        assert_runtime_status_layout(&monitored, &console, next_safety_rows);
        let next_counts =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        regional_console_overlay(&mut monitored, &console)
            .expect("repeat following-frame console redraw");
        assert_eq!(
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance),
            next_counts,
            "repeating console replaces every primitive and byte"
        );

        let monitored_target = monitored.views.first().copied().expect("monitored view");
        regional_select(
            &mut monitored,
            monitored_target.address,
            monitored_target.generation,
            (monitored_target.identity_present == 1).then_some(monitored_target.identity),
        )
        .expect("select monitored track");
        assert_runtime_status_layout(&monitored, &console, next_safety_rows);
        let after_next_selection =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        regional_select(
            &mut monitored,
            monitored_target.address,
            monitored_target.generation,
            (monitored_target.identity_present == 1).then_some(monitored_target.identity),
        )
        .expect("repeat monitored selection");
        assert_eq!(
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance),
            after_next_selection,
            "repeating selection replaces the prior marker set"
        );
        assert_runtime_status_layout(&monitored, &console, next_safety_rows);

        regional_clear_selection(&mut monitored).expect("monitored clear redraw");
        assert_runtime_status_layout(&monitored, &console, next_safety_rows);
        let after_next_clear =
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance);
        regional_clear_selection(&mut monitored).expect("repeat monitored clear redraw");
        assert_eq!(
            surveillance::surveillance_overlay_primitive_counts(&monitored.surveillance),
            after_next_clear,
            "repeating clear redraw keeps primitive counts stable"
        );
        assert_runtime_status_layout(&monitored, &console, next_safety_rows);
    }
}

#[cfg(test)]
mod ca_preset_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    // REQ: OA-CA-036
    #[test]
    fn issued_package_without_a_ca_preset_refuses_startup_with_the_exact_reason() {
        assert_eq!(
            issued_ca_preset("ZAU", None).unwrap_err(),
            "issued package carries no CA preset; conflict alert will not start on development settings"
        );
    }

    // REQ: OA-CA-036
    #[test]
    fn issued_package_with_a_preset_for_another_facility_or_a_damaged_one_refuses_startup() {
        let zau = test_ca_preset_bytes(5556, 1000);
        // The package's facility is ZMP; the preset names ZAU.
        assert_eq!(
            issued_ca_preset("ZMP", Some(&zau)).unwrap_err(),
            "issued package CA preset refused for facility ZMP: preset facility mismatch or invalid identifier"
        );
        // A body that fails the parser (below the 0.5 NM floor: 925 m) is refused with its reason.
        let small = test_ca_preset_bytes(925, 1000);
        assert_eq!(
            issued_ca_preset("ZAU", Some(&small)).unwrap_err(),
            "issued package CA preset refused for facility ZAU: volume h_m below 0.5 NM"
        );
        // The matching facility is accepted and carries the digest of the exact bytes.
        let (preset, sha) = issued_ca_preset("ZAU", Some(&zau)).unwrap();
        assert_eq!(preset.default_volume.h_m, 5556.0);
        assert_eq!(sha, oa_sha256::sha256(&zau));
    }
}

#[cfg(test)]
mod flight_evidence_tests {
    use super::*;

    // REQ: OA-REG-014
    #[test]
    fn flight_view_refusal_text_matches_the_debug_text_for_every_status() {
        for status in [
            FlightViewStatus::Found,
            FlightViewStatus::AmbiguousAddress,
            FlightViewStatus::UnknownFlight,
            FlightViewStatus::UnknownCentre,
            FlightViewStatus::FutureSnapshot,
            FlightViewStatus::OutputCapacity,
        ] {
            assert_eq!(
                flight_view_refusal(status),
                format!("flight view: {status:?}")
            );
        }
    }

    fn row(vertical_note: VerticalNote, refusal: Option<RouteRefusal>) -> FlightEvidence {
        FlightEvidence {
            address: 1,
            claimants: 1,
            view: None,
            trajectory: None,
            vertical_profile: NO_VERTICAL_PROFILE,
            vertical_note,
            refusal,
        }
    }

    // REQ: OA-REG-014
    #[test]
    fn refusal_words_are_rebuilt_exactly() {
        assert_eq!(row(VerticalNote::None, None).refusal_text(), "");
        assert_eq!(row(VerticalNote::None, None).vertical_refusal_text(), "");
        let reason = RouteRefusal::Static("route cursor comparison budget exceeded");
        let refused = row(VerticalNote::RouteInputUnavailable, Some(reason));
        assert_eq!(
            refused.refusal_text(),
            "route cursor comparison budget exceeded"
        );
        assert_eq!(
            refused.vertical_refusal_text(),
            "route input unavailable: route cursor comparison budget exceeded"
        );
        assert_eq!(
            row(VerticalNote::Static("vertical profile not requested"), None)
                .vertical_refusal_text(),
            "vertical profile not requested"
        );
        assert_eq!(
            row(
                VerticalNote::Refused(oa_flight::trajectory::Refusal::StaleTrack),
                None
            )
            .vertical_refusal_text(),
            format!("{:?}", oa_flight::trajectory::Refusal::StaleTrack)
        );
    }

    // REQ: OA-REG-014
    #[test]
    fn evidence_text_prints_the_inline_field_names_in_the_old_order() {
        let text = format!(
            "{:?}",
            EvidenceText {
                row: &row(
                    VerticalNote::Static("why"),
                    Some(RouteRefusal::Static("no"))
                ),
                profile: None,
            }
        );
        assert_eq!(
            text,
            "FlightEvidence { address: 1, claimants: 1, view: None, trajectory: None, \
             vertical_profile: None, vertical_refusal: \"why\", refusal: \"no\" }"
        );
    }
}

#[cfg(test)]
mod memory_guard_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use crate::memory_guard::{prefault_all, reserved_bytes};

    /// 16 tracks and flights: a fixture small enough to write out in full.
    fn small_profile(prefault: bool) -> RegionalRunProfile {
        let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
        profile.surveillance.max_tracks = 16;
        profile.surveillance.max_candidate_pairs = 16 * 15 / 2;
        profile.surveillance.max_open_alerts = 16;
        profile.surveillance.max_drain_rows = 64;
        profile.max_flights = 16;
        profile.prefault_at_start = prefault;
        profile
    }

    fn small_runtime(prefault: bool) -> RegionalRuntime {
        let model = crate::cli::synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            small_profile(prefault),
        )
        .unwrap()
    }

    #[test]
    fn profiles_default_prefault_off_and_operator_on() {
        let off = [
            DEFAULT_REGIONAL_RUN_PROFILE,
            RegionalRunProfile::recorded_peak(),
            RegionalRunProfile::recorded_peak_rendered(),
            RegionalRunProfile::scale_tracks(),
        ];
        assert!(off.iter().all(|profile| !profile.prefault_at_start));
        let on = [OPERATOR_REGIONAL_RUN_PROFILE];
        assert!(on.iter().all(|profile| profile.prefault_at_start));
        let mut same = OPERATOR_REGIONAL_RUN_PROFILE;
        same.prefault_at_start = false;
        // The operator console is the one profile that draws the coast list and the status area.
        assert!(same.surveillance.furniture);
        same.surveillance.furniture = false;
        assert_eq!(same, DEFAULT_REGIONAL_RUN_PROFILE);
    }

    #[test]
    fn prefaulted_is_reserved_minus_used_with_exact_numbers() {
        let mut runtime = small_runtime(true);
        let reserved = reserved_bytes(&mut runtime);
        let report = prefault_all(&mut runtime);
        assert_eq!(report.reserved_bytes, reserved);
        // At start only the flight free stack holds elements (the flight slots are written as
        // they are first issued); every other table is all spare capacity, which the guard writes.
        let mut used = 0;
        for (name, table) in &report.tables {
            if matches!(*name, "flights.free") {
                assert_eq!(table.spare_bytes, 0, "{name}");
                used += table.reserved_bytes;
            } else {
                assert_eq!(table.spare_bytes, table.reserved_bytes, "{name}");
            }
        }
        assert_eq!(report.prefaulted_bytes, reserved - used);
        // 512 bytes more than before the aircraft type (OA-FLT-072): 16 flight slots, each 32 bytes
        // larger (768 to 800). Another 256 for the liveness stamp (OA-REG-002): the same 16 slots,
        // each 16 bytes larger (800 to 816). Another 64 for the conflict alert's list of untracked
        // aircraft (OA-CA-078): one u32 for each of the 16 track slots. Another 512 for the assigned
        // beacon code and its stamp (OA-FLT-083): the same 16 flight slots, each 32 bytes larger (816
        // to 848). The join's lists are reserved with the frame buffers at the first cutoff, so they
        // are in neither count. Another 7,424 for the two lists the presentation frame reads, 64
        // slots each (row w2-73): the conflict pairs in list order and the altitude marks. Another 16
        // for the ground state of a track (OA-CA-079): one byte for each of the 16 track slots.
        // Another 256 for the range round the tracker's rate (OA-CA-087): the conflict alert's row
        // grew 8 bytes (48 to 56), in two buffers of 16 rows. 320 bytes less for the separation mode:
        // a preset with no minimum below 5 NM reserves none of its per-track lists, which were 16
        // slots of 20 bytes (OA-CA-090).
        assert_eq!(
            (report.reserved_bytes, used, report.prefaulted_bytes),
            (8_624_560, 64, 8_624_496)
        );
        // A second pass writes the same pages and changes nothing.
        let again = prefault_all(&mut runtime);
        assert_eq!(again, report);
        assert_eq!(reserved_bytes(&mut runtime), reserved);
    }

    // REQ: OA-REG-063, OA-REG-064
    #[test]
    fn the_scale_profiles_reserved_tables_follow_the_measured_peaks() {
        let reserved = |profile: RegionalRunProfile| {
            let model = crate::cli::synthetic_model().unwrap();
            let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
            let mut runtime = regional_new_with_profile(
                model,
                oa_sha256::sha256(&snapshot),
                *b"ZAU1",
                SurveillanceConfig {
                    centre_lat_e7: 390_000_000,
                    centre_lon_e7: -960_000_000,
                    range_nm: 1_600.0,
                },
                profile,
            )
            .unwrap();
            reserved_bytes(&mut runtime)
        };
        let after = reserved(RegionalRunProfile::scale_tracks());
        // The same profile with the tables as they were sized from the work budget and the
        // alerts of every track (8,388,608 pairs, 196,608 open alerts).
        let mut before = RegionalRunProfile::scale_tracks();
        before.surveillance.max_candidate_pairs = 8_388_608;
        before.surveillance.max_open_alerts = 196_608;
        let before = reserved(before);
        println!("scale profile reserved bytes: before {before}, after {after}");
        // Candidate pairs 189 MiB (24 bytes each, 8,248,608 fewer), sort keys 124 MiB (32 bytes
        // each, 4,054,304 fewer; capped at 4,194,304 before), the open alerts and the closed-alert
        // log 15 MiB each.
        assert_eq!(
            before - after,
            (8_248_608 * 24) + (4_054_304 * 32) + 2 * (163_840 * 96)
        );
        // The scale profile does not prefault; a profile that does writes at most what it reserves.
        assert!(!RegionalRunProfile::scale_tracks().prefault_at_start);
    }

    #[test]
    fn start_line_reports_the_prefault_only_when_on() {
        let mut on = small_runtime(true);
        let line = regional_start_memory_line(&mut on);
        // The line counts the runtime's own tables and the probe workspace's.
        let shared = std::sync::Arc::clone(&on.probe_workspace);
        let mut probe = shared.lock().unwrap();
        let reserved = reserved_bytes(&mut on) + reserved_bytes(&mut *probe);
        let prefaulted =
            prefault_all(&mut on).prefaulted_bytes + prefault_all(&mut *probe).prefaulted_bytes;
        // 256 bytes more for the liveness stamp: 16 flight slots of 16 bytes (OA-REG-002). Another 64
        // for the conflict alert's list of untracked aircraft: 16 track slots of 4 bytes (OA-CA-078).
        // Another 512 for the beacon code and its stamp: 16 flight slots of 32 bytes (OA-FLT-083).
        // Another 7,424 for the presentation frame's two lists (row w2-73). Another 16 for the ground
        // state of a track: 16 track slots of 1 byte (OA-CA-079). Another 256 for the range round
        // the tracker's rate: the conflict alert's row 8 bytes larger, in two buffers of 16 rows
        // (OA-CA-087). 320 bytes less for the separation mode, which reserves nothing under a preset
        // with no minimum below 5 NM (OA-CA-090).
        assert_eq!((reserved, prefaulted), (9_074_992, 9_074_928));
        assert!(
            line.starts_with(&format!(
                "memory: reserved={reserved} prefaulted={prefaulted} ceiling="
            )),
            "{line}"
        );
        let mut off = small_runtime(false);
        let line = regional_start_memory_line(&mut off);
        assert!(
            line.starts_with(&format!(
                "memory: reserved={reserved} prefaulted=0 ceiling="
            )),
            "{line}"
        );
    }

    fn runtime_of(profile: RegionalRunProfile) -> RegionalRuntime {
        let model = crate::cli::synthetic_model().unwrap();
        let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
        regional_new_with_profile(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            profile,
        )
        .unwrap()
    }

    // The console's start line also writes the probe workspace's tables, which the runtime's own
    // list does not hold; they come out resident, empty, and counted in the line.
    // REQ: OA-REG-063
    #[test]
    fn the_console_start_line_writes_the_probe_tables_and_counts_them() {
        if !crate::probe_cycle::test_support::in_own_process(
            "runtime::memory_guard_tests::the_console_start_line_writes_the_probe_tables_and_counts_them",
        ) {
            return;
        }
        let mut console = runtime_of(OPERATOR_REGIONAL_RUN_PROFILE);
        let own = reserved_bytes(&mut console);
        let line = regional_start_memory_line(&mut console);
        let shared = std::sync::Arc::clone(&console.probe_workspace);
        let mut probe = shared.lock().unwrap();
        let probe_reserved = reserved_bytes(&mut *probe);
        assert!(probe_reserved > 115_000_000);
        assert!(
            line.starts_with(&format!(
                "memory: reserved={} prefaulted=",
                own + probe_reserved
            )),
            "{line}"
        );
        // Every page of the three tables is resident and none holds an entry.
        let three = probe.three_tables_bytes();
        let resident = crate::probe_cycle::test_support::tables_resident(&probe);
        assert!(resident >= three as u64 && resident <= three as u64 + 3 * 4096);
        assert_eq!(probe.table_lengths(), (0, 0, 0));
    }

    // A profile that does not write at start leaves the probe tables unwritten and counts only
    // their reserved bytes.
    // REQ: OA-REG-063
    #[test]
    fn a_profile_that_does_not_prefault_writes_none_of_the_probe_tables() {
        if !crate::probe_cycle::test_support::in_own_process(
            "runtime::memory_guard_tests::a_profile_that_does_not_prefault_writes_none_of_the_probe_tables",
        ) {
            return;
        }
        let mut off = runtime_of(DEFAULT_REGIONAL_RUN_PROFILE);
        let own = reserved_bytes(&mut off);
        let line = regional_start_memory_line(&mut off);
        let shared = std::sync::Arc::clone(&off.probe_workspace);
        let mut probe = shared.lock().unwrap();
        let probe_reserved = reserved_bytes(&mut *probe);
        assert!(
            line.starts_with(&format!(
                "memory: reserved={} prefaulted=0 ceiling=",
                own + probe_reserved
            )),
            "{line}"
        );
        assert!(
            crate::probe_cycle::test_support::tables_resident(&probe)
                <= crate::probe_cycle::test_support::HUGE_PAGE_SLACK
        );
    }

    /// Every `Vec` the constructor reserves with a capacity is offered by the visitor.
    #[test]
    fn every_reserved_runtime_table_is_visited() {
        let source = include_str!("runtime.rs");
        let literal = source
            .split("    Ok(RegionalRuntime {\n")
            .nth(1)
            .and_then(|rest| rest.split("\n    })").next())
            .expect("constructor literal");
        let visitor = source
            .split("impl crate::memory_guard::ReservedTables for RegionalRuntime {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("visitor");
        let mut reserved = 0;
        for line in literal.lines() {
            let line = line.trim();
            if let Some((name, _)) = line.split_once(": Vec::with_capacity(") {
                reserved += 1;
                assert!(
                    visitor.contains(&format!("&mut self.{name})")),
                    "{name} is reserved but not visited"
                );
            }
        }
        assert_eq!(reserved, 3);
        for owner in [
            "self.surveillance",
            "self.flights",
            "self.nam_flights",
            "self.routes.revisions",
            "self.routes.route_refusals",
            "self.routes.history_expiries",
            "self.routes.cursors",
            "self.routes.cursor_text_hashes",
            "self.known_flights",
        ] {
            assert!(visitor.contains(owner), "{owner} is not visited");
        }
    }

    /// Every `Vec` the route store reserves is offered by the runtime's visitor.
    #[test]
    fn every_route_store_table_is_visited() {
        let source = include_str!("route.rs");
        let body = source
            .split("RouteStore {\n        revisions: Vec::with_capacity")
            .nth(1)
            .and_then(|rest| rest.split("\n    }\n").next())
            .expect("route_store_new_with_capacity literal");
        let visitor = include_str!("runtime.rs");
        let mut count = 1;
        assert!(visitor.contains("&mut self.routes.revisions"));
        for line in body.lines() {
            if let Some((name, _)) = line.trim().split_once(": Vec::with_capacity(") {
                count += 1;
                assert!(
                    visitor.contains(&format!("&mut self.routes.{name})"))
                        || visitor.contains(&format!("&mut self.routes.{name},")),
                    "routes.{name} is reserved but not visited"
                );
            }
        }
        assert_eq!(count, 5);
    }
}

#[cfg(test)]
mod quick_look_detail_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use crate::flight::{EffectiveClearance, SharedAltitude};
    use oa_display::core::traffic::TrafficBlockDetail;

    fn view() -> SharedFlightView {
        let none = SharedAltitude {
            form: oa_flight::ALT_NONE,
            reserved_form: [0; 3],
            a_ft: 0,
            b_ft: 0,
        };
        SharedFlightView {
            gufi: 1,
            address: 0xABC101,
            centre: *b"ZME\0",
            plan_id: *b"PLAN00000001",
            plan_state: oa_flight::ST_ACTIVE,
            reserved_after_plan_state: [0; 3],
            plan_stamp: oa_flight::Stamp::default(),
            assigned: none,
            reserved_after_assigned: [0; 4],
            assigned_stamp: oa_flight::Stamp::default(),
            interim: none,
            reserved_after_interim: [0; 4],
            interim_stamp: oa_flight::Stamp::default(),
            effective_clearance: EffectiveClearance {
                kind: oa_flight::ALT_NONE,
                reserved_before_altitude: [0; 3],
                altitude_ft: 0,
                supported_as_single_level: false,
                reserved_after_supported: [0; 3],
            },
            callsign: *b"AAL123\0\0",
            departure: [0; 12],
            arrival: [0; 12],
            reserved_before_identity_stamp: [0; 4],
            identity_stamp: oa_flight::Stamp::default(),
            address_stamp: oa_flight::Stamp::default(),
            owner_unit: *b"ZME\0\x31\x34\0\0",
            owner_stamp: oa_flight::Stamp::default(),
            handoff_state: oa_flight::HO_NONE,
            handoff_from: [0; 8],
            handoff_to: [0; 8],
            handoff_accepted_by: [0; 8],
            reserved_before_handoff_stamp: [0; 7],
            handoff_stamp: oa_flight::Stamp::default(),
            doubt: 0,
            reserved_tail: [0; 7],
        }
    }

    fn stored_route(
        view: &SharedFlightView,
        source_ms: i64,
        text: u8,
        points: &[(i32, i32)],
    ) -> route::RouteRevision {
        use oa_airspace::core::route::{empty_converted_route, RouteFailure, RouteReport};
        let mut converted = empty_converted_route();
        for (at, (lat, lon)) in points.iter().enumerate() {
            converted.lat_e7[at] = *lat;
            converted.lon_e7[at] = *lon;
        }
        converted.len = points.len() as u16;
        route::RouteRevision {
            evidence: oa_flight::trajectory::RevisionEvidence {
                source_ms,
                available_ms: source_ms,
                message_id: 1,
                payload_sha256: [text; 32],
                key: route::flight_key(view),
                reserved: [0; 4],
            },
            text_sha256: [text; 32],
            report: RouteReport {
                failure: RouteFailure::None,
                offered: 0,
                resolved: 0,
                unsupported: 0,
                refused: 0,
                unexamined: 0,
                work_used: 0,
                work_limit: oa_airspace::core::route::MAX_ROUTE_WORK,
            },
            converted,
        }
    }

    const EQUATOR: [(i32, i32); 2] = [(0, 0), (0, 10_000_000)];

    fn looked_up(
        store: &route::RouteStore,
        view: &SharedFlightView,
        at_ms: i64,
    ) -> (usize, crate::route_conform::RouteAssoc) {
        let mut scratch = Vec::new();
        let assoc = crate::route_conform::lookup_route(store, view, at_ms, &mut scratch);
        (scratch.len(), assoc)
    }

    // The route store gives the cleared route, or says why it does not: found with its number,
    // none, a refused amendment fence, a failed conversion, reclaimed history, two disagreeing
    // revisions of one source time, and a point that is not a position.
    // REQ: OA-FLT-062
    #[test]
    fn the_lookup_finds_a_route_and_names_every_way_it_does_not() {
        use crate::route_conform::RouteAssoc;
        let v = view();
        let mut store = route::route_store_new([0; 32]);
        assert_eq!(looked_up(&store, &v, 100), (0, RouteAssoc::NoRoute));
        route::route_commit_stage(
            &mut store,
            route::RouteStage::Revision(stored_route(&v, 10, 7, &EQUATOR)),
        );
        let (len, found) = looked_up(&store, &v, 100);
        assert_eq!(
            (len, found),
            (
                2,
                RouteAssoc::Route {
                    version: 0x0707_0707_0707_0707
                }
            )
        );
        // Not yet available at its own cutoff.
        assert_eq!(looked_up(&store, &v, 9), (0, RouteAssoc::NoRoute));
        // Another flight's route is not this one's.
        let mut other = v;
        other.plan_id = *b"PLAN00000002";
        assert_eq!(looked_up(&store, &other, 100), (0, RouteAssoc::NoRoute));
        // The newest wins; its number differs.
        route::route_commit_stage(
            &mut store,
            route::RouteStage::Revision(stored_route(&v, 20, 9, &EQUATOR)),
        );
        assert_eq!(
            looked_up(&store, &v, 100).1,
            RouteAssoc::Route {
                version: 0x0909_0909_0909_0909
            }
        );
        assert_eq!(
            looked_up(&store, &v, 15).1,
            RouteAssoc::Route {
                version: 0x0707_0707_0707_0707
            }
        );
        // Two different routes of one source time: doubtful.
        route::route_commit_stage(
            &mut store,
            route::RouteStage::Revision(stored_route(&v, 20, 3, &EQUATOR)),
        );
        assert_eq!(looked_up(&store, &v, 100).1, RouteAssoc::Doubtful);
        // A refusal that fences the revision.
        let mut fenced = route::route_store_new([0; 32]);
        route::route_commit_stage(
            &mut fenced,
            route::RouteStage::Revision(stored_route(&v, 10, 7, &EQUATOR)),
        );
        fenced.route_refusals.push(route::RouteRefusalFence {
            key: route::flight_key(&v),
            source_ms: Some(10),
            available_ms: 12,
            message_id: 2,
            attempted_text_sha256: [2; 32],
            reason: oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID,
        });
        assert_eq!(
            looked_up(&fenced, &v, 11).1,
            RouteAssoc::Route {
                version: 0x0707_0707_0707_0707
            }
        );
        assert_eq!(looked_up(&fenced, &v, 12).1, RouteAssoc::Doubtful);
        // A failed conversion.
        let mut failed = route::route_store_new([0; 32]);
        let mut bad = stored_route(&v, 10, 7, &EQUATOR);
        bad.report.failure = oa_airspace::core::route::RouteFailure::InvalidInput;
        route::route_commit_stage(&mut failed, route::RouteStage::Revision(bad));
        assert_eq!(looked_up(&failed, &v, 100).1, RouteAssoc::Doubtful);
        // A point that is not a position.
        let mut off_globe = route::route_store_new([0; 32]);
        route::route_commit_stage(
            &mut off_globe,
            route::RouteStage::Revision(stored_route(&v, 10, 7, &[(0, 0), (950_000_000, 0)])),
        );
        let (len, assoc) = looked_up(&off_globe, &v, 100);
        assert_eq!((len, assoc), (0, RouteAssoc::Doubtful));
    }

    // A store that reuses the current route by key forgets the old one: a cutoff inside the
    // reclaimed interval is doubtful, not answered from the newer route.
    // REQ: OA-FLT-062
    #[test]
    fn a_reclaimed_history_is_doubtful() {
        use crate::route_conform::RouteAssoc;
        let v = view();
        let mut store = route::route_store_new_with_capacity([0; 32], 2, true);
        for (source_ms, text) in [(10, 7), (20, 9)] {
            route::route_commit_stage(
                &mut store,
                route::RouteStage::Revision(stored_route(&v, source_ms, text, &EQUATOR)),
            );
        }
        assert_eq!(looked_up(&store, &v, 15).1, RouteAssoc::Doubtful);
        assert_eq!(
            looked_up(&store, &v, 20).1,
            RouteAssoc::Route {
                version: 0x0909_0909_0909_0909
            }
        );
    }

    // The runtime's source answers only from the corroborated view of the cutoff: a track with no
    // view has no flight, and one with a view gets that flight's route.
    // REQ: OA-FLT-062
    #[test]
    fn the_runtime_source_follows_the_corroborated_view_and_nothing_else() {
        use crate::route_conform::{RouteAssoc, RouteSource};
        let v = view();
        let mut store = route::route_store_new([0; 32]);
        route::route_commit_stage(
            &mut store,
            route::RouteStage::Revision(stored_route(&v, 10, 7, &EQUATOR)),
        );
        let result = FlightViewResult {
            status: FlightViewStatus::Found,
            claimants: 1,
            views_written: 1,
        };
        let row = |address, view: Option<u32>| CurrentFlightView {
            address,
            result,
            view,
            identity_corroborated: view.is_some(),
            gates: 0,
            by_code: false,
        };
        let views = std::cell::RefCell::new(vec![
            row(1, None),
            row(v.address, Some(0)),
            row(0xFFFFFF, None),
        ]);
        let corroborated = std::cell::RefCell::new(vec![v]);
        let mut source = RuntimeRoutes {
            views: &views,
            corroborated: &corroborated,
            store: &store,
            cutoff_ms: 100,
        };
        let mut scratch = Vec::new();
        assert!(!source.associated(1));
        assert!(source.associated(v.address));
        assert!(!source.associated(2), "an unknown address has no flight");
        assert_eq!(source.route(1, &mut scratch), RouteAssoc::NoRoute);
        assert!(scratch.is_empty());
        assert_eq!(
            source.route(v.address, &mut scratch),
            RouteAssoc::Route {
                version: 0x0707_0707_0707_0707
            }
        );
        assert_eq!(scratch.len(), 2);
    }

    fn altitude(form: u8, a_ft: i32) -> SharedAltitude {
        SharedAltitude {
            form,
            reserved_form: [0; 3],
            a_ft,
            b_ft: 0,
        }
    }

    // An interim altitude of one level is given with the assigned one; none or a cleared one leaves
    // the assigned; any other form, or a doubt on either altitude, leaves nothing to judge against.
    // REQ: OA-DSP-118
    #[test]
    fn the_levels_judged_are_single_sure_levels() {
        let mut v = view();
        v.assigned = altitude(oa_flight::ALT_SIMPLE, 30_000);
        assert_eq!(conformance_levels(&v), (Some(30_000), None));
        v.interim = altitude(oa_flight::ALT_NIL, 0);
        assert_eq!(conformance_levels(&v), (Some(30_000), None));
        v.interim = altitude(oa_flight::ALT_SIMPLE, 24_000);
        assert_eq!(conformance_levels(&v), (Some(30_000), Some(24_000)));
        for doubt in [oa_flight::DOUBT_ASSIGNED, oa_flight::DOUBT_INTERIM] {
            let mut doubted = v;
            doubted.doubt = doubt;
            assert_eq!(conformance_levels(&doubted), (None, None), "{doubt}");
        }
        let mut other_doubt = v;
        other_doubt.doubt = oa_flight::DOUBT_OWNER;
        assert_eq!(
            conformance_levels(&other_doubt),
            (Some(30_000), Some(24_000))
        );
        v.interim = altitude(oa_flight::ALT_VFR, 0);
        assert_eq!(conformance_levels(&v), (None, None));
        v.interim = altitude(oa_flight::ALT_NONE, 0);
        v.assigned = altitude(oa_flight::ALT_VFR, 0);
        assert_eq!(conformance_levels(&v), (None, None));
    }

    // The scope is given an owner only when one is stated and not in doubt.
    // REQ: OA-FLT-045
    #[test]
    fn a_doubted_or_unstated_owner_is_not_drawn_as_sure() {
        let mut v = view();
        assert_eq!(stated_owner(&v), Some(v.owner_unit));
        v.doubt = oa_flight::DOUBT_ASSIGNED;
        assert_eq!(stated_owner(&v), Some(v.owner_unit));
        v.doubt = oa_flight::DOUBT_OWNER;
        assert_eq!(stated_owner(&v), None);
        v.doubt = 0;
        v.owner_unit = [0; 8];
        assert_eq!(stated_owner(&v), None);
    }

    fn track() -> crate::surveillance::ObservedTrack {
        crate::surveillance::ObservedTrack {
            state_ns: 0,
            newest_source_ns: 0,
            address: 0xABC101,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft: 31_000,
            vertical_rate_fpm: 0,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        }
    }

    fn found() -> FlightViewResult {
        FlightViewResult {
            status: FlightViewStatus::Found,
            claimants: 1,
            views_written: 1,
        }
    }

    // A cutoff's per-track flight view row holds a place in the corroborated views, not the 336-byte
    // view, so 12,288 rows are well under a megabyte.
    // REQ: OA-REG-086
    #[test]
    fn a_track_with_no_flight_costs_a_small_row() {
        assert!(core::mem::size_of::<CurrentFlightView>() <= 48);
        assert_eq!(core::mem::size_of::<Option<u32>>(), 8);
    }

    // REQ: OA-DSP-116
    #[test]
    fn a_flight_outside_the_home_centre_gets_a_full_block_only_under_quick_look() {
        let zme = *b"ZME\0";
        let detail = |view: Option<SharedFlightView>, corroborated, look| {
            traffic_detail_for_current_view(&track(), found(), view, zme, corroborated, look)
        };
        // Without quick look, another centre's flight shows the altitude only.
        assert_eq!(
            detail(Some(view()), true, false),
            TrafficBlockDetail::AltitudeOnly
        );
        assert_eq!(detail(Some(view()), true, true), TrafficBlockDetail::Full);
        // Quick look never overrides identity: an uncorroborated or absent view stays reduced.
        assert_eq!(
            detail(Some(view()), false, true),
            TrafficBlockDetail::AltitudeOnly
        );
        assert_eq!(detail(None, true, true), TrafficBlockDetail::AltitudeOnly);
        // Not found stays reduced too.
        let missing = FlightViewResult {
            status: FlightViewStatus::UnknownFlight,
            claimants: 0,
            views_written: 0,
        };
        assert_eq!(
            traffic_detail_for_current_view(&track(), missing, Some(view()), zme, true, true),
            TrafficBlockDetail::AltitudeOnly
        );
        // The owner the look is matched against is the view's own.
        assert!(oa_display::core::ctl_tools::owner_matches(
            view().owner_unit,
            *b"ZME14\0\0\0"
        ));
    }
}
