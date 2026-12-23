//! Adapter from normalized controller operations to the authoritative `oa-flight` table.
//! Shell (RULESET B1, B3, B7): timestamps and event identity are checked here; state transitions,
//! stamps, refusal counts and conflicts belong to `oa-flight`.

use oa_flight::{
    flight_get, flight_is_live, flights_apply, flights_claiming_address, flights_len, flights_new,
    flights_remove, flights_sharing_tfms, key_gufi, op_new, Alt, Flight, FlightConfig, FlightTable,
    Outcome, Stamp, ALT_NIL, ALT_NONE, ALT_SIMPLE, C_COUNT, DOUBT_ASSIGNED, DOUBT_HANDOFF,
    DOUBT_INTERIM, DOUBT_OWNER, HO_ACCEPTED, HO_NONE, HO_OFFERED, MAX_VIEWS, OP_ADDRESS, OP_ASSIGN,
    OP_BEACON, OP_CANCEL, OP_COMPLETE, OP_COUNT, OP_DEPART, OP_DOUBT, OP_DROP, OP_HO_ACCEPT,
    OP_HO_FAIL, OP_HO_INITIATE, OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE, OP_IDENTITY, OP_INTERIM,
    OP_LIVE, OP_OWNER, OP_SET_PLAN, OP_TYPE, REM_RETIRED, R_COUNT, ST_ACTIVE, ST_PROPOSED,
};

use crate::input::{EventKind, FlightOperation, HandoffOperation, NormalizedEvent, SourceKind};

/// The driver never admits more than this many flights. A regional demonstration is deliberately
/// small; larger deployment sizing belongs to a separate explicit configuration review.
pub const MAX_DRIVER_FLIGHTS: usize = 32;
/// Maximum opt-in offline table capacity; the default driver remains capped at 32.
pub const MAX_OFFLINE_DRIVER_FLIGHTS: usize = 8192;
/// `oa-flight` key-index cells at the maximum offline capacity: `next_power_of_two(2 * entries)`.
pub const MAX_OFFLINE_DRIVER_KEY_INDEX_CELLS: usize =
    (MAX_OFFLINE_DRIVER_FLIGHTS * 2).next_power_of_two();
/// Maximum entries in either externally visible flight log.
pub const MAX_DRIVER_LOG_ENTRIES: usize = 1024;

/// Cold configuration for the bounded adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightDriverConfig {
    pub flight_capacity: usize,
    pub refusal_log_capacity: usize,
    pub conflict_log_capacity: usize,
}

/// Construction or input refusal. A7.2: cold shell enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightDriverError {
    InvalidConfig,
    InvalidTimestamp,
    SealedTimestamp,
    NonMillisecondAdapterTimestamp,
    WrongSourceKind,
    InvalidBatchOrder,
    ReceiptBatchTooLarge,
}

/// A controller adapter refusal that could not be represented by an existing core transition.
/// It is counted separately, with a stable reason, rather than forging a core operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterRefusal {
    OwnerChangeRequiresTake,
    AcceptingUnitIsNotOfferedTarget,
    TakingUnitIsNotOfferedTarget,
    OfferRequiresCurrentOwner,
    FailingUnitIsNotOfferingOwner,
}

/// Result of a normalized event. An explicit address/identity event may also be refused by the
/// core; ordinary events have only `operation`. A7.2: cold shell value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightApplyOutcome {
    pub operation: Option<Outcome>,
    pub adapter_refusal: Option<AdapterRefusal>,
    pub ignored_non_flight_event: bool,
}

/// Counters owned by this adapter, including adapter-level refusals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlightDriverStats {
    pub events_seen: u64,
    pub flight_events: u64,
    pub adapter_refusals: u64,
    pub invalid_timestamps: u64,
    pub source_mismatch_refusals: u64,
    pub timestamp_precision_refusals: u64,
    pub event_order_refusals: u64,
    pub future_snapshot_refusals: u64,
    pub unknown_centre_queries: u64,
    pub unknown_flight_queries: u64,
    /// Address lookups refused because the address is anonymous (non-ICAO, bit 24): a flight
    /// plan is never attached to a pseudo-address by address.
    pub anonymous_address_queries: u64,
    pub output_capacity_refusals: u64,
    pub owner_change_requires_take: u64,
    /// Controlling units of the feed that changed a held owner (applied with no take).
    pub feed_owner_changes: u64,
    /// Altitudes of a form with no operation, read as no altitude and marked in doubt.
    pub altitude_forms_not_carried: u64,
    pub accepting_unit_mismatches: u64,
    pub taking_unit_mismatches: u64,
    pub offers_without_owner: u64,
    pub failing_unit_mismatches: u64,
    /// Core Removal rows synchronously consumed by the retention-watermark path.
    pub retirements_consumed: u64,
    /// Live flights the beacon code bank could not give a code (every issuable code held).
    pub beacon_codes_refused: u64,
}

/// Complete bounded-flight accounting snapshot, including core log overflow counters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlightDriverReport {
    pub adapter: FlightDriverStats,
    pub flights: usize,
    pub operations: u64,
    pub applied: u64,
    pub unchanged: u64,
    pub refused_by_operation_reason: [u64; OP_COUNT * R_COUNT],
    pub refusals_logged: usize,
    pub refusals_unlisted: u64,
    pub conflicts_by_kind: [u64; C_COUNT],
    pub conflicts_logged: usize,
    pub conflicts_unlisted: u64,
    pub retirements_consumed: u64,
}

/// Bounded bridge state. The core table and all of its indexes remain encapsulated by this
/// subsystem; only full GUFIs, addresses, centres and copied plain views cross the boundary.
pub struct FlightDriver {
    table: FlightTable,
    stats: FlightDriverStats,
    last_receipt_ns: Option<i64>,
    capacity: usize,
    /// The facility's beacon code bank, from the adaptation package; `None` when it ships none,
    /// and then no code is ever assigned.
    bank: Option<oa_flight::CodeBank>,
    /// Live flights the bank has refused and that hold no code now, kept so the count is a length
    /// and not a scan. Empty without a bank; reserved at the table's capacity when one is loaded.
    unplaced: Vec<oa_flight::FlightKey>,
    /// The open point-outs between positions. Not part of the flight table: a point-out never
    /// changes an owner, a handoff or a stamp, so no table digest reads it.
    pointouts: oa_flight::PointOutBook,
}

/// Offers every table of the flight table to the start-time memory check.
pub(crate) fn visit_reserved(
    driver: &mut FlightDriver,
    visit: &mut dyn FnMut(&'static str, &mut dyn crate::memory_guard::Prefault),
) {
    visit("flights.flights", &mut driver.table.flights);
    visit("flights.free", &mut driver.table.free);
    visit("flights.refusals", &mut driver.table.refusals);
    visit("flights.conflicts", &mut driver.table.conflicts);
    visit("flights.removals", &mut driver.table.removals);
}

/// The sizes of the flight table's buffers, for the scale tool's memory report.
pub(crate) fn memory_rows(driver: &FlightDriver, rows: &mut crate::scale_memory::Rows) {
    use crate::scale_memory::RUNTIME;
    let t = &driver.table;
    rows.vec(RUNTIME, "flight table: flights", &t.flights);
    rows.vec(RUNTIME, "flight table: free stack", &t.free);
    rows.vec(RUNTIME, "flight table: refusal log", &t.refusals);
    rows.vec(RUNTIME, "flight table: conflict log", &t.conflicts);
    rows.vec(RUNTIME, "flight table: removal log", &t.removals);
    for cells in oa_flight::flight_index_cells(t) {
        rows.vec(RUNTIME, "flight table: key indexes", cells);
    }
}

pub(crate) fn checkpoint_clone(driver: &FlightDriver) -> Result<FlightDriver, String> {
    let mut table = driver.table.clone();
    table.flights =
        crate::checkpoint::clone_vec(&driver.table.flights, driver.table.flights.capacity())?;
    table.free = crate::checkpoint::clone_vec(&driver.table.free, driver.table.free.capacity())?;
    table.refusals =
        crate::checkpoint::clone_vec(&driver.table.refusals, driver.table.refusals.capacity())?;
    table.conflicts =
        crate::checkpoint::clone_vec(&driver.table.conflicts, driver.table.conflicts.capacity())?;
    table.removals =
        crate::checkpoint::clone_vec(&driver.table.removals, driver.table.removals.capacity())?;
    Ok(FlightDriver {
        table,
        stats: driver.stats,
        last_receipt_ns: driver.last_receipt_ns,
        capacity: driver.capacity,
        bank: driver.bank.clone(),
        unplaced: driver.unplaced.clone(),
        pointouts: driver.pointouts.clone(),
    })
}

/// Read-only ordering state for a receipt batch. Rejected items do not advance this cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightOrderCursor {
    prior_receipt_ns: Option<i64>,
    batch_receipt_ns: Option<i64>,
    prior_source: Option<SourceKind>,
    prior_sequence: [Option<u64>; 5],
}

pub fn flight_order_cursor(driver: &FlightDriver) -> FlightOrderCursor {
    FlightOrderCursor {
        prior_receipt_ns: driver.last_receipt_ns,
        batch_receipt_ns: None,
        prior_source: None,
        prior_sequence: [None; 5],
    }
}

fn source_order_slot(source: SourceKind) -> usize {
    match source {
        SourceKind::Surveillance => 0,
        SourceKind::Flight => 1,
        SourceKind::Route => 2,
        SourceKind::Weather => 3,
        SourceKind::Adaptation => 4,
    }
}

/// Check timestamp, category, and source-order rules without updating driver or cursor state.
pub fn flight_stage_order(
    driver: &FlightDriver,
    cursor: &FlightOrderCursor,
    event: &NormalizedEvent,
) -> Result<(), FlightDriverError> {
    validate_flight_event(event, cursor.prior_receipt_ns.or(driver.last_receipt_ns))?;
    if cursor
        .batch_receipt_ns
        .is_some_and(|receipt| receipt != event.receipt_ns)
        || cursor
            .prior_source
            .is_some_and(|source| event.source < source)
    {
        return Err(FlightDriverError::InvalidBatchOrder);
    }
    let sequence = cursor
        .prior_sequence
        .get(source_order_slot(event.source))
        .copied()
        .flatten();
    if sequence.is_some_and(|prior| event.sequence <= prior) {
        return Err(FlightDriverError::InvalidBatchOrder);
    }
    Ok(())
}

/// Whether setting the owner of `flight` to `unit` is refused for want of a take: the flight has
/// an owner other than `unit`, and no handoff the change completes. An owner change that names the
/// unit a handoff of the flight was accepted by, or was offered to, is the end of that handoff
/// (the flight table completes it), not an unannounced change of owner.
fn owner_change_refused(flight: oa_flight::Flight, unit: [u8; 8]) -> bool {
    flight.owner != [0; 8]
        && flight.owner != unit
        && !((flight.ho_state == HO_ACCEPTED && flight.ho_accepted_by == unit)
            || (flight.ho_state == HO_OFFERED && flight.ho_to == unit))
}

/// The receipt time of the last event the table took, none before the first.
pub(crate) fn flight_last_receipt_ns(driver: &FlightDriver) -> Option<i64> {
    driver.last_receipt_ns
}

/// Predicts adapter-level state-dependent refusals without advancing receipt/order state.
pub fn flight_stage_adapter_refusal(
    driver: &FlightDriver,
    event: &NormalizedEvent,
) -> Option<AdapterRefusal> {
    let EventKind::Flight(operation) = event.kind else {
        return None;
    };
    let key = match operation {
        FlightOperation::SetPlanByKey { key, .. }
        | FlightOperation::CancelPlanByKey { key, .. }
        | FlightOperation::SetOwnerByKey { key, .. }
        | FlightOperation::HandoffByKey { key, .. }
        | FlightOperation::DoubtByKey { key, .. } => key,
        _ => key_gufi(event.identity.flight_gufi),
    };
    let existing = flight_get(&driver.table, &key);
    match operation {
        FlightOperation::SetOwner { unit }
            if existing.is_some_and(|flight| owner_change_refused(flight, unit)) =>
        {
            Some(AdapterRefusal::OwnerChangeRequiresTake)
        }
        FlightOperation::SetOwnerParts {
            unit_code,
            sector_code,
        } if existing.is_some_and(|flight| {
            owner_change_refused(flight, pack_owner_parts(unit_code, sector_code))
        }) =>
        {
            Some(AdapterRefusal::OwnerChangeRequiresTake)
        }
        FlightOperation::SetOwnerByKey { unit, .. }
            if existing.is_some_and(|flight| owner_change_refused(flight, unit)) =>
        {
            Some(AdapterRefusal::OwnerChangeRequiresTake)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Offer,
            ..
        } if existing.is_some_and(|flight| flight.owner == [0; 8]) => {
            Some(AdapterRefusal::OfferRequiresCurrentOwner)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Accept,
            unit,
        } if existing.is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_to != unit) => {
            Some(AdapterRefusal::AcceptingUnitIsNotOfferedTarget)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Take,
            unit,
        } if existing.is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_to != unit) => {
            Some(AdapterRefusal::TakingUnitIsNotOfferedTarget)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Fail,
            unit,
        } if existing
            .is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_from != unit) =>
        {
            Some(AdapterRefusal::FailingUnitIsNotOfferingOwner)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Retract,
            unit,
        } if existing
            .is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_from != unit) =>
        {
            Some(AdapterRefusal::FailingUnitIsNotOfferingOwner)
        }
        FlightOperation::HandoffByKey {
            operation: HandoffOperation::Offer,
            from_unit,
            ..
        } if existing.is_none_or(|flight| flight.owner != from_unit || from_unit == [0; 8]) => {
            Some(AdapterRefusal::OfferRequiresCurrentOwner)
        }
        FlightOperation::HandoffByKey {
            operation: HandoffOperation::Accept | HandoffOperation::Take,
            to_unit,
            ..
        } if existing
            .is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_to != to_unit) =>
        {
            Some(AdapterRefusal::AcceptingUnitIsNotOfferedTarget)
        }
        FlightOperation::HandoffByKey {
            operation: HandoffOperation::Retract | HandoffOperation::Fail,
            from_unit,
            ..
        } if existing
            .is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_from != from_unit) =>
        {
            Some(AdapterRefusal::FailingUnitIsNotOfferingOwner)
        }
        _ => None,
    }
}

fn pack_owner_parts(unit_code: [u8; 4], sector_code: [u8; 4]) -> [u8; 8] {
    let mut owner = [0u8; 8];
    if let Some(prefix) = owner.get_mut(..4) {
        prefix.copy_from_slice(&unit_code);
    }
    if let Some(suffix) = owner.get_mut(4..) {
        suffix.copy_from_slice(&sector_code);
    }
    owner
}

/// Records a staged adapter refusal without applying an operation or advancing the receipt clock.
pub fn flight_record_adapter_refusal(driver: &mut FlightDriver, reason: AdapterRefusal) {
    driver.stats.events_seen = driver.stats.events_seen.saturating_add(1);
    driver.stats.flight_events = driver.stats.flight_events.saturating_add(1);
    let _ = record_adapter_refusal(driver, reason);
}

/// Advance ordering state only after this item has been accepted and committed.
pub fn flight_commit_order(cursor: &mut FlightOrderCursor, event: &NormalizedEvent) {
    cursor.prior_receipt_ns = Some(event.receipt_ns);
    cursor.batch_receipt_ns = Some(event.receipt_ns);
    cursor.prior_source = Some(event.source);
    if let Some(sequence) = cursor
        .prior_sequence
        .get_mut(source_order_slot(event.source))
    {
        *sequence = Some(event.sequence);
    }
}

pub fn flight_record_item_refusal(driver: &mut FlightDriver, error: FlightDriverError) {
    driver.stats.events_seen = driver.stats.events_seen.saturating_add(1);
    record_input_refusal(&mut driver.stats, error);
}

pub fn flight_record_external_refusal(driver: &mut FlightDriver) {
    driver.stats.events_seen = driver.stats.events_seen.saturating_add(1);
}

pub fn flight_record_capacity_refusal(driver: &mut FlightDriver) {
    driver.stats.events_seen = driver.stats.events_seen.saturating_add(1);
    driver.stats.output_capacity_refusals = driver.stats.output_capacity_refusals.saturating_add(1);
}

/// Detect the known core table-capacity refusal before the event can advance accepted timestamps.
pub fn flight_table_capacity_refusal(driver: &FlightDriver, event: &NormalizedEvent) -> bool {
    let EventKind::Flight(operation) = event.kind else {
        return false;
    };
    let (is_plan, key) = match operation {
        FlightOperation::SetPlan { .. } => (true, key_gufi(event.identity.flight_gufi)),
        FlightOperation::SetPlanByKey { key, .. } => (true, key),
        _ => (false, key_gufi(event.identity.flight_gufi)),
    };
    if !is_plan {
        return false;
    }
    flight_get(&driver.table, &key).is_none() && flights_len(&driver.table) >= driver.capacity
}

/// Altitude interpretation kept explicit, including forms the shared trajectory adapter cannot
/// reduce to one numeric effective clearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct SharedAltitude {
    pub form: u8,
    pub reserved_form: [u8; 3],
    pub a_ft: i32,
    pub b_ft: i32,
}
const _: () = assert!(core::mem::size_of::<SharedAltitude>() == 12);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct EffectiveClearance {
    /// `ALT_SIMPLE` has one usable value; all other forms remain explicitly unsupported here.
    pub kind: u8,
    pub reserved_before_altitude: [u8; 3],
    pub altitude_ft: i32,
    pub supported_as_single_level: bool,
    pub reserved_after_supported: [u8; 3],
}
const _: () = assert!(core::mem::size_of::<EffectiveClearance>() == 12);

/// Frozen public view of one flight at one centre. No table slot, index-chain link, or private
/// implementation address is exposed. Stamps retain source time, availability time and message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct SharedFlightView {
    pub gufi: u128,
    pub address: u32,
    pub centre: [u8; 4],
    pub plan_id: [u8; 12],
    pub plan_state: u8,
    pub reserved_after_plan_state: [u8; 3],
    pub plan_stamp: Stamp,
    pub assigned: SharedAltitude,
    pub reserved_after_assigned: [u8; 4],
    pub assigned_stamp: Stamp,
    pub interim: SharedAltitude,
    pub reserved_after_interim: [u8; 4],
    pub interim_stamp: Stamp,
    pub effective_clearance: EffectiveClearance,
    pub callsign: [u8; 8],
    pub departure: [u8; 12],
    pub arrival: [u8; 12],
    pub reserved_before_identity_stamp: [u8; 4],
    pub identity_stamp: Stamp,
    pub address_stamp: Stamp,
    pub owner_unit: [u8; 8],
    pub owner_stamp: Stamp,
    pub handoff_state: u8,
    pub handoff_from: [u8; 8],
    pub handoff_to: [u8; 8],
    pub handoff_accepted_by: [u8; 8],
    pub reserved_before_handoff_stamp: [u8; 7],
    pub handoff_stamp: Stamp,
    /// `oa_flight::DOUBT_*` bits: a set bit means that field is known to be unknown (a source
    /// message left it unreadable), so its value above must not be acted on as current.
    pub doubt: u8,
    pub reserved_tail: [u8; 7],
}

impl SharedFlightView {
    /// True when any field in `mask` is marked in doubt.
    pub fn in_doubt(&self, mask: u8) -> bool {
        self.doubt & mask != 0
    }
}
// Budget: snapshots copied per admitted receipt frame are bounded by the selected driver's
// capacity (32 for ordinary sessions; larger only for explicit offline profiles).
const _: () = assert!(core::mem::size_of::<SharedFlightView>() == 336);

/// Consumer-side time interpretation for one retained field. `Unknown` means the field has no
/// accepted update stamp. `AsOf` reports elapsed time from the field's own source and availability
/// stamps; it deliberately makes no freshness or expiry claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldAsOf {
    Unknown,
    AsOf {
        source_age_ms: i64,
        availability_age_ms: i64,
    },
}

/// Per-field as-of interpretation of one immutable flight snapshot. Aggregate FLIGHT-feed
/// health does not refresh these values; each age comes from that field's retained stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedFlightAsOf {
    pub plan: FieldAsOf,
    pub assigned: FieldAsOf,
    pub interim: FieldAsOf,
    pub identity: FieldAsOf,
    pub address: FieldAsOf,
    pub owner: FieldAsOf,
    pub handoff: FieldAsOf,
}

/// Interprets a frozen view at a consumer cutoff. Fields with no accepted update remain Unknown;
/// known fields report their own source-time and availability-time age. A known field may be old
/// while remaining valid until its documented amend/clear/transfer event, so this function does
/// not label it fresh or stale and does not impose an expiry interval.
pub fn flight_view_as_of(
    view: &SharedFlightView,
    cutoff_ms: i64,
) -> Result<SharedFlightAsOf, FlightViewStatus> {
    if cutoff_ms < 0 || !stamps_within_cutoff(view, cutoff_ms) {
        return Err(FlightViewStatus::FutureSnapshot);
    }
    let field = |stamp: Stamp| {
        if stamp.avail_ms == 0 {
            FieldAsOf::Unknown
        } else {
            FieldAsOf::AsOf {
                source_age_ms: cutoff_ms.saturating_sub(stamp.ts_ms),
                availability_age_ms: cutoff_ms.saturating_sub(stamp.avail_ms),
            }
        }
    };
    Ok(SharedFlightAsOf {
        plan: field(view.plan_stamp),
        assigned: field(view.assigned_stamp),
        interim: field(view.interim_stamp),
        identity: field(view.identity_stamp),
        address: field(view.address_stamp),
        owner: field(view.owner_stamp),
        handoff: field(view.handoff_stamp),
    })
}

/// Why a view query did not produce a complete, unambiguous set of frozen rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightViewStatus {
    Found,
    AmbiguousAddress,
    UnknownFlight,
    UnknownCentre,
    FutureSnapshot,
    OutputCapacity,
}

/// Query result and counters. `claimants` counts flights, not plan-centre views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightViewResult {
    pub status: FlightViewStatus,
    pub claimants: usize,
    pub views_written: usize,
}

/// Constructs an actual flight table with lag floor explicitly set to zero for this normalized
/// research driver. This does not make an SFDPS freshness claim; source and receipt stamps remain
/// visible on every copied view.
pub fn flight_driver_new(config: FlightDriverConfig) -> Result<FlightDriver, FlightDriverError> {
    flight_driver_new_bounded(config, MAX_DRIVER_FLIGHTS)
}

/// Constructs a flight driver with a caller-selected validated cap for an offline profile.
pub fn flight_driver_new_bounded(
    config: FlightDriverConfig,
    maximum_flights: usize,
) -> Result<FlightDriver, FlightDriverError> {
    if config.flight_capacity == 0
        || maximum_flights == 0
        || maximum_flights > MAX_OFFLINE_DRIVER_FLIGHTS
        || config.flight_capacity > maximum_flights
        || config.refusal_log_capacity == 0
        || config.refusal_log_capacity > MAX_DRIVER_LOG_ENTRIES
        || config.conflict_log_capacity == 0
        || config.conflict_log_capacity > MAX_DRIVER_LOG_ENTRIES
    {
        return Err(FlightDriverError::InvalidConfig);
    }
    let table = flights_new(&FlightConfig {
        capacity: config.flight_capacity,
        lag_floor_ms: 0,
        max_future_ms: 0,
        refusal_log: config.refusal_log_capacity,
        conflict_log: config.conflict_log_capacity,
        removal_log: 1,
    })
    .map_err(|_| FlightDriverError::InvalidConfig)?;
    Ok(FlightDriver {
        table,
        stats: FlightDriverStats::default(),
        last_receipt_ns: None,
        capacity: config.flight_capacity,
        bank: None,
        unplaced: Vec::new(),
        pointouts: oa_flight::po_new(),
    })
}

/// The open point-outs between positions.
pub fn flight_pointouts(driver: &FlightDriver) -> &oa_flight::PointOutBook {
    &driver.pointouts
}

/// What the flight of a point-out is now, for ending the point-outs it no longer fits: its owner,
/// handoff state, plan, address, and how many flights claim that address. A read: no query is
/// counted. `None` when the flight is not in the table or holds no view for the centre.
pub(crate) fn flight_pointout_ground(
    driver: &FlightDriver,
    subject: &oa_flight::PoSubject,
) -> Option<(oa_flight::PoBasis, usize)> {
    let flight = flight_get(&driver.table, &key_gufi(subject.gufi))?;
    let view = view_for_flight(&flight, subject.centre)?;
    let mut claimed = Vec::new();
    let claimants =
        flights_claiming_address(&driver.table, view.address, &mut claimed, driver.capacity);
    Some((
        oa_flight::PoBasis {
            owner: view.owner_unit,
            handoff: view.handoff_state,
            plan_id: view.plan_id,
            address: view.address,
        },
        claimants.total,
    ))
}

/// Whether the flight of a point-out is in the table at all, with or without a view for its centre.
pub(crate) fn flight_pointout_listed(
    driver: &FlightDriver,
    subject: &oa_flight::PoSubject,
) -> bool {
    flight_get(&driver.table, &key_gufi(subject.gufi)).is_some()
}

/// The open point-outs, replaced as a whole by the controller bridge once the entry that changed
/// them is on the audit chain.
pub(crate) fn flight_pointouts_set(driver: &mut FlightDriver, book: oa_flight::PointOutBook) {
    driver.pointouts = book;
}

pub fn flight_driver_capacity(driver: &FlightDriver) -> usize {
    driver.capacity
}

/// Returns an immutable snapshot of adapter counters.
pub fn flight_driver_stats(driver: &FlightDriver) -> FlightDriverStats {
    driver.stats
}

/// Operations the flight table refused because it was full, since start.
pub fn flight_driver_table_full_refusals(driver: &FlightDriver) -> u64 {
    driver
        .table
        .stats
        .refused
        .chunks(oa_flight::R_COUNT)
        .filter_map(|per_op| per_op.get(usize::from(oa_flight::R_TABLE_FULL)))
        .fold(0u64, |sum, count| sum.saturating_add(*count))
}

/// Number of flights in the authoritative table.
pub fn flight_driver_len(driver: &FlightDriver) -> usize {
    flights_len(&driver.table)
}

/// Retire one nonlive flight only after consuming the core's bounded removal-log row.
/// The returned core row is the regional caller's synchronous acknowledgement that identity,
/// removal time and terminal state were recorded before the table slot was freed.
pub(crate) fn flight_driver_remove_retired(
    driver: &mut FlightDriver,
    key: &oa_flight::FlightKey,
    at_ms: i64,
) -> Result<Option<oa_flight::Removal>, &'static str> {
    if !driver.table.removals.is_empty() {
        return Err("pending core removal row was not consumed");
    }
    let Some(flight) = flight_get(&driver.table, key) else {
        return Ok(None);
    };
    if flight_is_live(&flight) {
        return Ok(None);
    }
    if !flights_remove(&mut driver.table, key, at_ms, REM_RETIRED) {
        return Err("core refused retirement or removal log capacity");
    }
    let Some(removal) = driver.table.removals.first().copied() else {
        return Err("core removed flight without a removal receipt");
    };
    if removal.key != *key || removal.at_ms != at_ms {
        return Err("core retirement receipt identity or time mismatch");
    }
    driver.table.removals.clear();
    driver.stats.retirements_consumed = driver.stats.retirements_consumed.saturating_add(1);
    if let Some(bank) = driver.bank.as_mut() {
        oa_flight::bank_sync(bank, &driver.table);
        let table = &driver.table;
        driver
            .unplaced
            .retain(|key| flight_get(table, key).is_some_and(|f| flight_is_live(&f)));
        give_waiting(driver);
    }
    Ok(Some(removal))
}

/// Copies all flight and adapter counters; log saturation remains visible in the returned values.
pub fn flight_driver_report(driver: &FlightDriver) -> FlightDriverReport {
    FlightDriverReport {
        adapter: driver.stats,
        flights: flights_len(&driver.table),
        operations: driver.table.stats.ops,
        applied: driver.table.stats.applied,
        unchanged: driver.table.stats.unchanged,
        refused_by_operation_reason: driver.table.stats.refused,
        refusals_logged: driver.table.refusals.len(),
        refusals_unlisted: driver.table.stats.refusals_unlisted,
        conflicts_by_kind: driver.table.stats.conflicts,
        conflicts_logged: driver.table.conflicts.len(),
        conflicts_unlisted: driver.table.stats.conflicts_unlisted,
        retirements_consumed: driver.stats.retirements_consumed,
    }
}

/// Applies one normalized controller operation to the authoritative flight table. `SetOwner` is
/// accepted as an authoritative external-record bootstrap/update only; interactive commands must
/// not be mapped to it because this normalized operation carries no authenticated actor identity.
/// Time fields must be whole milliseconds so an input stamp is never silently truncated; availability uses
/// the receipt time with the table's configured zero lag floor.
pub fn flight_apply_event(
    driver: &mut FlightDriver,
    event: &NormalizedEvent,
) -> Result<FlightApplyOutcome, FlightDriverError> {
    driver.stats.events_seen = driver.stats.events_seen.saturating_add(1);
    if let Err(error) = flight_validate_event(driver, event) {
        record_input_refusal(&mut driver.stats, error);
        return Err(error);
    }
    Ok(flight_apply_validated_event(driver, event))
}

/// Checks timestamp, seal, source and receipt ordering without mutating flight state or counters.
/// Retention callers use this before consuming a removal receipt and freeing a slot.
pub(crate) fn flight_validate_event(
    driver: &FlightDriver,
    event: &NormalizedEvent,
) -> Result<(), FlightDriverError> {
    validate_flight_event(event, driver.last_receipt_ns)
}

fn validate_flight_event(
    event: &NormalizedEvent,
    prior_receipt_ns: Option<i64>,
) -> Result<(), FlightDriverError> {
    if event
        .source_message_id
        .is_some_and(|message_id| event.source != SourceKind::Flight || message_id > event.sequence)
    {
        return Err(FlightDriverError::InvalidBatchOrder);
    }
    if event.source_ns < 0 || event.receipt_ns < 0 || event.source_ns > event.receipt_ns {
        return Err(FlightDriverError::InvalidTimestamp);
    }
    if oa_sealed::in_sealed_window(event.source_ns) || oa_sealed::in_sealed_window(event.receipt_ns)
    {
        return Err(FlightDriverError::SealedTimestamp);
    }
    if prior_receipt_ns.is_some_and(|prior| event.receipt_ns < prior) {
        return Err(FlightDriverError::InvalidTimestamp);
    }
    let expected_source = match event.kind {
        EventKind::Position { .. }
        | EventKind::Ground
        | EventKind::GroundUnknown
        | EventKind::EmergencyStatus { .. } => Some(SourceKind::Surveillance),
        EventKind::Flight(_) | EventKind::Operator(_) => Some(SourceKind::Flight),
        EventKind::Route { .. } | EventKind::FiledRoute { .. } | EventKind::ActiveCursor { .. } => {
            Some(SourceKind::Route)
        }
        EventKind::FeedState { .. } => None,
    };
    if expected_source.is_some_and(|expected| event.source != expected) {
        return Err(FlightDriverError::WrongSourceKind);
    }
    let stamped_event = matches!(
        event.kind,
        EventKind::Flight(_)
            | EventKind::Operator(_)
            | EventKind::Route { .. }
            | EventKind::FiledRoute { .. }
            | EventKind::ActiveCursor { .. }
    );
    if stamped_event && (event.source_ns % 1_000_000 != 0 || event.receipt_ns % 1_000_000 != 0) {
        return Err(FlightDriverError::NonMillisecondAdapterTimestamp);
    }
    Ok(())
}

fn record_input_refusal(stats: &mut FlightDriverStats, error: FlightDriverError) {
    match error {
        FlightDriverError::InvalidTimestamp | FlightDriverError::SealedTimestamp => {
            stats.invalid_timestamps = stats.invalid_timestamps.saturating_add(1);
        }
        FlightDriverError::WrongSourceKind => {
            stats.source_mismatch_refusals = stats.source_mismatch_refusals.saturating_add(1);
        }
        FlightDriverError::NonMillisecondAdapterTimestamp => {
            stats.timestamp_precision_refusals =
                stats.timestamp_precision_refusals.saturating_add(1);
        }
        FlightDriverError::InvalidBatchOrder => {
            stats.event_order_refusals = stats.event_order_refusals.saturating_add(1);
        }
        FlightDriverError::InvalidConfig | FlightDriverError::ReceiptBatchTooLarge => {}
    }
}

fn flight_apply_validated_event(
    driver: &mut FlightDriver,
    event: &NormalizedEvent,
) -> FlightApplyOutcome {
    driver.last_receipt_ns = Some(event.receipt_ns);
    let operation = match event.kind {
        EventKind::Flight(operation) => operation,
        _ => {
            return FlightApplyOutcome {
                operation: None,
                adapter_refusal: None,
                ignored_non_flight_event: true,
            };
        }
    };
    driver.stats.flight_events = driver.stats.flight_events.saturating_add(1);
    let source_ms = event.source_ns / 1_000_000;
    let receipt_ms = event.receipt_ns / 1_000_000;
    let key = match operation {
        FlightOperation::SetPlanByKey { key, .. }
        | FlightOperation::CancelPlanByKey { key, .. }
        | FlightOperation::SetOwnerByKey { key, .. }
        | FlightOperation::HandoffByKey { key, .. }
        | FlightOperation::DoubtByKey { key, .. } => key,
        _ => key_gufi(event.identity.flight_gufi),
    };
    let existing = flight_get(&driver.table, &key);
    let (kind, state, plan_id, alt, unit_a, unit_b, address, identity) = match operation {
        FlightOperation::SetPlan { plan_id, status }
        | FlightOperation::SetPlanByKey {
            plan_id, status, ..
        } => {
            let state = match status {
                1 => ST_PROPOSED,
                2 => ST_ACTIVE,
                other => other,
            };
            (
                OP_SET_PLAN,
                state,
                plan_id,
                None,
                [0; 8],
                [0; 8],
                None,
                None,
            )
        }
        FlightOperation::CancelPlanByKey { plan_id, .. } => {
            (OP_CANCEL, 0, plan_id, None, [0; 8], [0; 8], None, None)
        }
        FlightOperation::Depart => (OP_DEPART, 0, [0; 12], None, [0; 8], [0; 8], None, None),
        FlightOperation::Complete => (OP_COMPLETE, 0, [0; 12], None, [0; 8], [0; 8], None, None),
        FlightOperation::Cancel => (OP_CANCEL, 0, [0; 12], None, [0; 8], [0; 8], None, None),
        FlightOperation::Drop => (OP_DROP, 0, [0; 12], None, [0; 8], [0; 8], None, None),
        FlightOperation::AssignAltitude { altitude_ft } => (
            OP_ASSIGN,
            0,
            [0; 12],
            Some(Alt {
                form: ALT_SIMPLE,
                a_ft: altitude_ft,
                b_ft: 0,
            }),
            [0; 8],
            [0; 8],
            None,
            None,
        ),
        FlightOperation::ClearAssignedAltitude => (
            OP_ASSIGN,
            0,
            [0; 12],
            Some(Alt {
                form: ALT_NIL,
                a_ft: 0,
                b_ft: 0,
            }),
            [0; 8],
            [0; 8],
            None,
            None,
        ),
        FlightOperation::AssignAltitudeForm { form, a_ft, b_ft } => (
            OP_ASSIGN,
            0,
            [0; 12],
            Some(Alt { form, a_ft, b_ft }),
            [0; 8],
            [0; 8],
            None,
            None,
        ),
        // Read as no altitude (the cleared form); the doubt bit that says why follows below.
        FlightOperation::AltitudeFormNotCarried { interim } => (
            if interim { OP_INTERIM } else { OP_ASSIGN },
            0,
            [0; 12],
            Some(Alt {
                form: ALT_NIL,
                a_ft: 0,
                b_ft: 0,
            }),
            [0; 8],
            [0; 8],
            None,
            None,
        ),
        FlightOperation::SetInterimAltitude { altitude_ft } => (
            OP_INTERIM,
            0,
            [0; 12],
            Some(match altitude_ft {
                Some(a_ft) => Alt {
                    form: ALT_SIMPLE,
                    a_ft,
                    b_ft: 0,
                },
                None => Alt {
                    form: ALT_NIL,
                    a_ft: 0,
                    b_ft: 0,
                },
            }),
            [0; 8],
            [0; 8],
            None,
            None,
        ),
        FlightOperation::SetOwnerParts {
            unit_code,
            sector_code,
        } => {
            let unit = pack_owner_parts(unit_code, sector_code);
            if existing.is_some_and(|flight| owner_change_refused(flight, unit)) {
                return record_adapter_refusal(driver, AdapterRefusal::OwnerChangeRequiresTake);
            }
            (OP_OWNER, 0, [0; 12], None, unit, [0; 8], None, None)
        }
        // The feed's controlling unit stands for what the controllers did: it sets the owner with
        // no take, and a change of a held owner is counted (row w5-03).
        FlightOperation::SetOwnerFromFeed {
            unit_code,
            sector_code,
        } => {
            let unit = pack_owner_parts(unit_code, sector_code);
            if existing.is_some_and(|flight| flight.owner != [0; 8] && flight.owner != unit) {
                driver.stats.feed_owner_changes = driver.stats.feed_owner_changes.saturating_add(1);
            }
            (OP_OWNER, 0, [0; 12], None, unit, [0; 8], None, None)
        }
        FlightOperation::SetOwner { unit } | FlightOperation::SetOwnerByKey { unit, .. } => {
            if existing.is_some_and(|flight| owner_change_refused(flight, unit)) {
                return record_adapter_refusal(driver, AdapterRefusal::OwnerChangeRequiresTake);
            }
            (OP_OWNER, 0, [0; 12], None, unit, [0; 8], None, None)
        }
        FlightOperation::SetAddress => (
            OP_ADDRESS,
            0,
            [0; 12],
            None,
            [0; 8],
            [0; 8],
            Some(event.identity.aircraft_address),
            None,
        ),
        FlightOperation::Live => (OP_LIVE, 0, [0; 12], None, [0; 8], [0; 8], None, None),
        FlightOperation::SetAircraftType { .. } => {
            (OP_TYPE, 0, [0; 12], None, [0; 8], [0; 8], None, None)
        }
        FlightOperation::SetBeacon { .. } => {
            (OP_BEACON, 0, [0; 12], None, [0; 8], [0; 8], None, None)
        }
        FlightOperation::SetDoubt { mask } => {
            // The mask rides in `state`; `op.doubt` is set below once the op exists.
            (OP_DOUBT, mask, [0; 12], None, [0; 8], [0; 8], None, None)
        }
        FlightOperation::DoubtByKey { mask, .. } => {
            (OP_DOUBT, mask, [0; 12], None, [0; 8], [0; 8], None, None)
        }
        FlightOperation::SetIdentity {
            callsign,
            departure,
            arrival,
        } => (
            OP_IDENTITY,
            0,
            [0; 12],
            None,
            [0; 8],
            [0; 8],
            None,
            Some((callsign, departure, arrival)),
        ),
        FlightOperation::Handoff {
            operation: HandoffOperation::Update,
            unit,
        } => (OP_HO_UPDATE, 0, [0; 12], None, [0; 8], unit, None, None),
        FlightOperation::Handoff {
            operation: HandoffOperation::Offer,
            unit,
        } => {
            let from = match existing {
                Some(flight) if flight.owner != [0; 8] => flight.owner,
                Some(_) => {
                    return record_adapter_refusal(
                        driver,
                        AdapterRefusal::OfferRequiresCurrentOwner,
                    );
                }
                None => [0; 8],
            };
            (OP_HO_INITIATE, 0, [0; 12], None, from, unit, None, None)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Accept,
            unit,
        } => {
            if existing.is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_to != unit) {
                return record_adapter_refusal(
                    driver,
                    AdapterRefusal::AcceptingUnitIsNotOfferedTarget,
                );
            }
            (OP_HO_ACCEPT, 0, [0; 12], None, [0; 8], unit, None, None)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Take,
            unit,
        } => {
            if existing.is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_to != unit) {
                return record_adapter_refusal(
                    driver,
                    AdapterRefusal::TakingUnitIsNotOfferedTarget,
                );
            }
            (OP_HO_TAKE, 0, [0; 12], None, [0; 8], unit, None, None)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Fail,
            unit,
        } => {
            if existing.is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_from != unit) {
                return record_adapter_refusal(
                    driver,
                    AdapterRefusal::FailingUnitIsNotOfferingOwner,
                );
            }
            (OP_HO_FAIL, 0, [0; 12], None, [0; 8], [0; 8], None, None)
        }
        FlightOperation::Handoff {
            operation: HandoffOperation::Retract,
            ..
        } => (OP_HO_RETRACT, 0, [0; 12], None, [0; 8], [0; 8], None, None),
        FlightOperation::HandoffByKey {
            operation,
            from_unit,
            to_unit,
            ..
        } => match operation {
            HandoffOperation::Update => {
                (OP_HO_UPDATE, 0, [0; 12], None, [0; 8], to_unit, None, None)
            }
            HandoffOperation::Offer => {
                if existing.is_none_or(|flight| flight.owner != from_unit || from_unit == [0; 8]) {
                    return record_adapter_refusal(
                        driver,
                        AdapterRefusal::OfferRequiresCurrentOwner,
                    );
                }
                (
                    OP_HO_INITIATE,
                    0,
                    [0; 12],
                    None,
                    from_unit,
                    to_unit,
                    None,
                    None,
                )
            }
            HandoffOperation::Accept => {
                (OP_HO_ACCEPT, 0, [0; 12], None, [0; 8], to_unit, None, None)
            }
            HandoffOperation::Take => (OP_HO_TAKE, 0, [0; 12], None, [0; 8], to_unit, None, None),
            // As the staged path: only the unit that offered ends the handoff.
            HandoffOperation::Retract | HandoffOperation::Fail => {
                if existing
                    .is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_from != from_unit)
                {
                    return record_adapter_refusal(
                        driver,
                        AdapterRefusal::FailingUnitIsNotOfferingOwner,
                    );
                }
                let kind = if operation == HandoffOperation::Fail {
                    OP_HO_FAIL
                } else {
                    OP_HO_RETRACT
                };
                (kind, 0, [0; 12], None, from_unit, [0; 8], None, None)
            }
        },
    };
    let mut op = op_new(
        kind,
        key,
        event.centre,
        source_ms,
        receipt_ms,
        event.source_message_id.unwrap_or(event.sequence),
    );
    op.state = state;
    if kind == OP_DOUBT {
        op.state = match operation {
            FlightOperation::DoubtByKey { stands: false, .. } => oa_flight::DOUBT_ENDS,
            _ => 0,
        };
        op.doubt = state;
    }
    op.plan_id = plan_id;
    if let Some(altitude) = alt {
        op.alt = altitude;
    }
    op.unit_a = unit_a;
    op.unit_b = unit_b;
    if let Some(address) = address {
        op.address = address;
    }
    if let FlightOperation::SetAircraftType { code } = operation {
        op.aircraft_type = code;
    }
    if let FlightOperation::SetBeacon { code } = operation {
        op.beacon = code;
    }
    if let Some((callsign, dep, arr)) = identity {
        op.callsign = callsign;
        op.dep = dep;
        op.arr = arr;
    }
    let result = flights_apply(&mut driver.table, &op);
    if let FlightOperation::AltitudeFormNotCarried { interim } = operation {
        let mut doubt = op_new(
            OP_DOUBT,
            op.key,
            event.centre,
            source_ms,
            receipt_ms,
            event.source_message_id.unwrap_or(event.sequence),
        );
        doubt.doubt = if interim {
            DOUBT_INTERIM
        } else {
            DOUBT_ASSIGNED
        };
        flights_apply(&mut driver.table, &doubt);
        driver.stats.altitude_forms_not_carried =
            driver.stats.altitude_forms_not_carried.saturating_add(1);
    }
    assign_beacon_code(driver, &op.key);
    FlightApplyOutcome {
        operation: Some(result),
        adapter_refusal: None,
        ignored_non_flight_event: false,
    }
}

/// Gives the flight a beacon code when it is live and holds none; a flight that already holds one
/// keeps it. An operation that leaves the flight not live gives its code back in that operation
/// (only that key is looked up, and only for an ended flight); retirement and sweeps do the same
/// through `bank_sync`. Every code that comes back goes at once to the flights waiting for one, in
/// the order they were refused ([`give_waiting`]). A bank that cannot give a code counts the
/// request in [`FlightDriverStats::beacon_codes_refused`] and the flight waits in `unplaced` until
/// it holds a code or ends. With no bank loaded nothing happens.
fn assign_beacon_code(driver: &mut FlightDriver, key: &oa_flight::FlightKey) {
    let Some(bank) = driver.bank.as_mut() else {
        return;
    };
    if !flight_get(&driver.table, key).is_some_and(|f| flight_is_live(&f)) {
        let held = oa_flight::bank_release(bank, key);
        if !driver.unplaced.is_empty() {
            driver.unplaced.retain(|waiting| waiting != key);
        }
        if held {
            give_waiting(driver);
        }
        return;
    }
    match oa_flight::bank_assign(bank, &driver.table, key) {
        Ok(_) => {
            if !driver.unplaced.is_empty() {
                driver.unplaced.retain(|held| held != key);
            }
        }
        Err(oa_flight::BankRefusal::Exhausted) => {
            driver.stats.beacon_codes_refused = driver.stats.beacon_codes_refused.saturating_add(1);
            if !driver.unplaced.contains(key) {
                driver.unplaced.push(*key);
            }
        }
        Err(oa_flight::BankRefusal::NoLiveFlight) => {}
    }
}

/// Gives the codes that are free to the waiting flights in the order they were refused, until none
/// waits or none is free. A waiting flight that is no longer live is dropped from the list. Nothing
/// is counted as a refusal, and nothing happens when none waits.
fn give_waiting(driver: &mut FlightDriver) {
    let Some(bank) = driver.bank.as_mut() else {
        return;
    };
    let mut at = 0;
    while let Some(key) = driver.unplaced.get(at).copied() {
        if !flight_get(&driver.table, &key).is_some_and(|f| flight_is_live(&f)) {
            driver.unplaced.remove(at);
            continue;
        }
        if oa_flight::bank_held(bank) >= oa_flight::bank_size(bank) {
            return;
        }
        if oa_flight::bank_assign(bank, &driver.table, &key).is_ok() {
            driver.unplaced.remove(at);
        } else {
            at = at.saturating_add(1);
        }
    }
}

/// Loads the facility's beacon code bank (adaptation data). Flights already live are given codes
/// as they next change; none is given before.
pub fn flight_driver_set_bank(driver: &mut FlightDriver, bank: oa_flight::CodeBank) {
    driver.bank = Some(bank);
    driver.unplaced = Vec::with_capacity(driver.capacity);
}

/// Bytes the list of waiting flights reserves: the table's capacity in keys once a bank is loaded,
/// nothing before.
pub fn flight_driver_unplaced_reserved_bytes(driver: &FlightDriver) -> usize {
    driver
        .unplaced
        .capacity()
        .saturating_mul(core::mem::size_of::<oa_flight::FlightKey>())
}

/// Live flights that hold no beacon code now because the bank had none to give; zero without a
/// bank. A length, not a scan.
pub fn flight_driver_unplaced(driver: &FlightDriver) -> usize {
    driver.unplaced.len()
}

/// The beacon code bank, when one is loaded.
pub fn flight_driver_bank(driver: &FlightDriver) -> Option<&oa_flight::CodeBank> {
    driver.bank.as_ref()
}

fn record_adapter_refusal(driver: &mut FlightDriver, reason: AdapterRefusal) -> FlightApplyOutcome {
    driver.stats.adapter_refusals = driver.stats.adapter_refusals.saturating_add(1);
    match reason {
        AdapterRefusal::OwnerChangeRequiresTake => {
            driver.stats.owner_change_requires_take =
                driver.stats.owner_change_requires_take.saturating_add(1);
        }
        AdapterRefusal::AcceptingUnitIsNotOfferedTarget => {
            driver.stats.accepting_unit_mismatches =
                driver.stats.accepting_unit_mismatches.saturating_add(1);
        }
        AdapterRefusal::TakingUnitIsNotOfferedTarget => {
            driver.stats.taking_unit_mismatches =
                driver.stats.taking_unit_mismatches.saturating_add(1);
        }
        AdapterRefusal::OfferRequiresCurrentOwner => {
            driver.stats.offers_without_owner = driver.stats.offers_without_owner.saturating_add(1);
        }
        AdapterRefusal::FailingUnitIsNotOfferingOwner => {
            driver.stats.failing_unit_mismatches =
                driver.stats.failing_unit_mismatches.saturating_add(1);
        }
    }
    FlightApplyOutcome {
        operation: None,
        adapter_refusal: Some(reason),
        ignored_non_flight_event: false,
    }
}

/// Validates the whole closed receipt batch, including common receipt time, stable source order
/// and per-source sequence order, before applying any event. A malformed later event therefore
/// cannot leave a partially applied prefix in the authoritative table.
pub fn flight_preflight_batch(
    driver: &mut FlightDriver,
    events: &[NormalizedEvent],
) -> Result<(), FlightDriverError> {
    flight_preflight_batch_with_limit(driver, events, crate::session::MAX_EVENTS_PER_RECEIPT)
}

/// Validates a closed batch using a profile-selected receipt bound. Legacy callers keep the
/// ordinary 256-event limit; the recorded-hour profile may explicitly use 8,192.
pub fn flight_preflight_batch_with_limit(
    driver: &mut FlightDriver,
    events: &[NormalizedEvent],
    max_events_per_receipt: usize,
) -> Result<(), FlightDriverError> {
    if !matches!(
        max_events_per_receipt,
        crate::session::MAX_EVENTS_PER_RECEIPT
            | crate::session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
    ) || events.len() > max_events_per_receipt
    {
        return Err(FlightDriverError::ReceiptBatchTooLarge);
    }
    let mut prior_receipt_ns = driver.last_receipt_ns;
    let mut batch_receipt_ns = None;
    let mut prior_source = None;
    let mut prior_sequence = [None; 5];
    for event in events {
        if let Err(error) = validate_flight_event(event, prior_receipt_ns) {
            driver.stats.events_seen = driver
                .stats
                .events_seen
                .saturating_add(u64::try_from(events.len()).unwrap_or(u64::MAX));
            record_input_refusal(&mut driver.stats, error);
            return Err(error);
        }
        if batch_receipt_ns.is_some_and(|receipt| receipt != event.receipt_ns)
            || prior_source.is_some_and(|source| event.source < source)
        {
            driver.stats.events_seen = driver
                .stats
                .events_seen
                .saturating_add(u64::try_from(events.len()).unwrap_or(u64::MAX));
            record_input_refusal(&mut driver.stats, FlightDriverError::InvalidBatchOrder);
            return Err(FlightDriverError::InvalidBatchOrder);
        }
        let source_slot = match event.source {
            SourceKind::Surveillance => 0,
            SourceKind::Flight => 1,
            SourceKind::Route => 2,
            SourceKind::Weather => 3,
            SourceKind::Adaptation => 4,
        };
        let slot = prior_sequence
            .get_mut(source_slot)
            .ok_or(FlightDriverError::InvalidBatchOrder)?;
        if slot.is_some_and(|sequence| event.sequence <= sequence) {
            driver.stats.events_seen = driver
                .stats
                .events_seen
                .saturating_add(u64::try_from(events.len()).unwrap_or(u64::MAX));
            record_input_refusal(&mut driver.stats, FlightDriverError::InvalidBatchOrder);
            return Err(FlightDriverError::InvalidBatchOrder);
        }
        batch_receipt_ns = Some(event.receipt_ns);
        prior_source = Some(event.source);
        *slot = Some(event.sequence);
        prior_receipt_ns = Some(event.receipt_ns);
    }
    Ok(())
}

/// Applies a fully preflighted batch in input order. Runtime composition uses the same preflight
/// followed by individual updates interleaved with local command dispatch, preserving sequence.
pub fn flight_apply_batch(
    driver: &mut FlightDriver,
    events: &[NormalizedEvent],
) -> Result<Vec<FlightApplyOutcome>, FlightDriverError> {
    flight_apply_batch_with_limit(driver, events, crate::session::MAX_EVENTS_PER_RECEIPT)
}

/// Applies a fully preflighted batch with an explicit offline profile bound.
pub fn flight_apply_batch_with_limit(
    driver: &mut FlightDriver,
    events: &[NormalizedEvent],
    max_events_per_receipt: usize,
) -> Result<Vec<FlightApplyOutcome>, FlightDriverError> {
    flight_preflight_batch_with_limit(driver, events, max_events_per_receipt)?;
    driver.stats.events_seen = driver
        .stats
        .events_seen
        .saturating_add(u64::try_from(events.len()).unwrap_or(u64::MAX));
    let mut outcomes = Vec::with_capacity(events.len());
    for event in events {
        outcomes.push(flight_apply_validated_event(driver, event));
    }
    Ok(outcomes)
}

/// The largest ICAO (24-bit) address; above it the non-ICAO bit is set.
const ICAO_ADDRESS_MAX: u32 = 0x00ff_ffff;

/// Copies all live flights that positively claim `address` at exactly `centre` into `out`.
/// Address collisions remain visible: every claimant is returned, and the status is ambiguous.
/// If any selected state has an availability stamp after `cutoff_ms`, the output is cleared so a
/// caller cannot read a future snapshot as of an earlier time. `out` is caller-owned and is
/// bounded to 32 rows by this interface.
pub fn flight_views_for_address(
    driver: &mut FlightDriver,
    address: u32,
    centre: [u8; 4],
    cutoff_ms: i64,
    out: &mut Vec<SharedFlightView>,
) -> FlightViewResult {
    out.clear();
    if address > ICAO_ADDRESS_MAX {
        // An anonymous address names no aircraft: it never matches a flight's address claim,
        // even one that carries the same low 24 bits.
        driver.stats.anonymous_address_queries =
            driver.stats.anonymous_address_queries.saturating_add(1);
        return view_result(FlightViewStatus::UnknownFlight, 0, 0);
    }
    // Grown to the claimants found, up to the table's capacity: most addresses claim none or one,
    // and a reservation of the whole table (6 MiB at 8,192 flights) per query is never written.
    let mut claimed = Vec::new();
    let claimant_info =
        flights_claiming_address(&driver.table, address, &mut claimed, driver.capacity);
    if claimant_info.total == 0 {
        driver.stats.unknown_flight_queries = driver.stats.unknown_flight_queries.saturating_add(1);
        return view_result(FlightViewStatus::UnknownFlight, 0, 0);
    }
    if out.capacity() > MAX_OFFLINE_DRIVER_FLIGHTS || out.capacity() < claimed.len() {
        driver.stats.output_capacity_refusals =
            driver.stats.output_capacity_refusals.saturating_add(1);
        return view_result(FlightViewStatus::OutputCapacity, claimant_info.total, 0);
    }
    let mut matched = 0usize;
    let mut future = false;
    for flight in &claimed {
        if flight.key.kind != oa_flight::KEY_GUFI {
            continue;
        }
        if let Some(view) = view_for_flight(flight, centre) {
            matched += 1;
            if !stamps_within_cutoff(&view, cutoff_ms) {
                future = true;
            }
            out.push(view);
        }
    }
    if future {
        out.clear();
        driver.stats.future_snapshot_refusals =
            driver.stats.future_snapshot_refusals.saturating_add(1);
        return view_result(FlightViewStatus::FutureSnapshot, claimant_info.total, 0);
    }
    if matched == 0 {
        driver.stats.unknown_centre_queries = driver.stats.unknown_centre_queries.saturating_add(1);
        return view_result(FlightViewStatus::UnknownCentre, claimant_info.total, 0);
    }
    if claimant_info.total > 1 {
        view_result(
            FlightViewStatus::AmbiguousAddress,
            claimant_info.total,
            out.len(),
        )
    } else {
        view_result(FlightViewStatus::Found, claimant_info.total, out.len())
    }
}

/// Whether another live flight holds the same full TFMS key (callsign, departure and arrival) as
/// the flight with this GUFI. Two plans for one flight identity leave it open which one the
/// aircraft flies, as two claimants of its address do, so the block says `FP?` (OA-TRK-448, the
/// scope side of `C_TFMS_KEY_TWICE`). A GUFI the table does not hold is not shared.
#[must_use]
pub fn flight_plan_key_shared(driver: &FlightDriver, gufi: u128) -> bool {
    flight_get(&driver.table, &key_gufi(gufi))
        .is_some_and(|flight| flights_sharing_tfms(&driver.table, &flight) > 0)
}

/// Whether a flight plan is held for the address: a flight with it that is proposed, active or
/// departed (not ended). The session takes it as backing for a report of the address that begins a
/// track (OA-TRK-450). An address that is zero or anonymous is backed by nothing.
#[must_use]
pub fn address_has_flying_flight(driver: &FlightDriver, address: u32) -> bool {
    if address == 0 || address > ICAO_ADDRESS_MAX {
        return false;
    }
    let mut none = Vec::new();
    flights_claiming_address(&driver.table, address, &mut none, 0).flying > 0
}

/// Whether the flight of the address has an active status: `Some(true)` when a flight claiming it
/// holds a plan that is active or departed, `Some(false)` when flights claim it and none does
/// (cancelled, completed, dropped or only proposed), `None` when the table holds no flight for the
/// address at all, as for a VFR aircraft with no plan: it has no status to end (OA-CA-062).
#[must_use]
pub fn address_flight_active(driver: &FlightDriver, address: u32) -> Option<bool> {
    let mut flying = Vec::new();
    let claimants = flights_claiming_address(&driver.table, address, &mut flying, driver.capacity);
    (claimants.total > 0).then(|| {
        flying.iter().any(|flight| {
            flight
                .views
                .iter()
                .take(usize::from(flight.n_views))
                .any(|view| matches!(view.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED))
        })
    })
}

/// Collects into `out`, sorted and without repeats, the address of every flight the table holds
/// that has one that is not zero and not anonymous (above 24 bits): a plan in any state and of any
/// centre, a second claimant of an address included. The conflict alert takes a plan held at all
/// as a plan joined, so the most that can be said of an aircraft with none is what it can lose by
/// (OA-CA-078); an address that is zero or anonymous is claimed by nothing, as in
/// [`flight_views_for_address`]. One walk of the table; nothing is counted in the driver. `out` is
/// the caller's buffer.
pub fn claimed_addresses(driver: &FlightDriver, out: &mut Vec<u32>) {
    out.clear();
    out.extend(
        driver
            .table
            .flights
            .iter()
            .map(|flight| flight.address)
            .filter(|&address| address != 0 && address <= ICAO_ADDRESS_MAX),
    );
    out.sort_unstable();
    out.dedup();
}

/// Whether a plan view is one the facility holds live: proposed, active or departed. A dropped,
/// completed or cancelled plan holds nothing (OA-FLT-083).
fn plan_view_live(flight: &Flight, centre: &[u8; 4]) -> bool {
    oa_flight::view_of(flight, centre).is_some_and(|view| {
        matches!(
            view.state,
            oa_flight::ST_PROPOSED | oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
        )
    })
}

/// Fills `out`, emptied first, with the plans the facility (the plan views of `centre`) holds live,
/// in table order: each one's place, its ICAO address (0 when none or anonymous) and its assigned
/// beacon code (0 when none). One walk of the table; nothing is counted. `out` is the caller's
/// reserved buffer (OA-FLT-083).
pub(crate) fn live_plans_into(
    driver: &FlightDriver,
    centre: [u8; 4],
    out: &mut Vec<crate::plan_join::LivePlan>,
) {
    out.clear();
    for (slot, flight) in driver.table.flights.iter().enumerate() {
        if flight.key.kind == oa_flight::KEY_FREE || !plan_view_live(flight, &centre) {
            continue;
        }
        let Ok(slot) = u32::try_from(slot) else {
            break;
        };
        out.push(crate::plan_join::LivePlan {
            slot,
            address: if flight.address <= ICAO_ADDRESS_MAX {
                flight.address
            } else {
                0
            },
            code: flight.beacon,
        });
    }
}

/// The view at `centre` of the flight at a table place, when the place still holds the plan of
/// `gufi` and none of its stamps is after `cutoff_ms` (the plan of a code join, OA-FLT-084).
pub(crate) fn view_at_slot(
    driver: &FlightDriver,
    slot: u32,
    gufi: u128,
    centre: [u8; 4],
    cutoff_ms: i64,
) -> Option<SharedFlightView> {
    let flight = driver.table.flights.get(slot as usize)?;
    if flight.key.kind != oa_flight::KEY_GUFI || flight.key.gufi != gufi {
        return None;
    }
    view_for_flight(flight, centre).filter(|view| stamps_within_cutoff(view, cutoff_ms))
}

/// The GUFI of the flight at a table place; `None` for a free place or a flight with a full TFMS
/// key.
pub(crate) fn plan_gufi(driver: &FlightDriver, slot: u32) -> Option<u128> {
    let flight = driver.table.flights.get(slot as usize)?;
    (flight.key.kind == oa_flight::KEY_GUFI).then_some(flight.key.gufi)
}

/// Whether the place still holds the plan of `gufi` live at `centre`.
pub(crate) fn plan_alive(driver: &FlightDriver, slot: u32, gufi: u128, centre: [u8; 4]) -> bool {
    driver
        .table
        .flights
        .get(slot as usize)
        .is_some_and(|flight| {
            flight.key.kind == oa_flight::KEY_GUFI
                && flight.key.gufi == gufi
                && plan_view_live(flight, &centre)
        })
}

/// The most flights the table holds, which bounds [`controlled_addresses`].
pub fn controlled_capacity(driver: &FlightDriver) -> usize {
    driver.capacity
}

/// The low byte of a controlled-address entry when the plan is departed; it is zero when active.
pub const CLAIM_DEPARTED: u64 = 1;

/// Collects into `out`, sorted, an entry for every flight that is controlled at `centre`: keyed by
/// a GUFI, with an aircraft address that is not zero and not anonymous (above 24 bits), and with
/// this centre's own view in the active or departed state. The entry is the address shifted up
/// eight bits, with [`CLAIM_DEPARTED`] in the low byte for a departed plan. A proposed plan is not
/// controlled (the aircraft is on the ground with a plan filed), and a view of another centre,
/// whatever its state, counts for nothing: a flight handed off from this centre has its own view
/// completed. An address appears once for every such flight, so two entries of one address are an
/// ambiguous claim. One walk of the table and no view is built; nothing is counted in the driver.
/// `out` is the caller's buffer: it grows only past the table's size, which it should be reserved
/// for.
pub fn controlled_addresses(driver: &FlightDriver, centre: [u8; 4], out: &mut Vec<u64>) {
    out.clear();
    for flight in &driver.table.flights {
        if flight.key.kind != oa_flight::KEY_GUFI
            || flight.address == 0
            || flight.address > ICAO_ADDRESS_MAX
        {
            continue;
        }
        let Some(view) = flight
            .views
            .iter()
            .take(usize::from(flight.n_views).min(MAX_VIEWS))
            .find(|view| view.centre == centre)
        else {
            continue;
        };
        let entry = u64::from(flight.address) << 8;
        match view.state {
            oa_flight::ST_ACTIVE => out.push(entry),
            oa_flight::ST_DEPARTED => out.push(entry | CLAIM_DEPARTED),
            _ => {}
        }
    }
    out.sort_unstable();
}

/// The aircraft type designator of each flight live at `centre` with an address, as
/// `(address, type)` sorted by address (OA-DSP-156). A flight is live at the centre as in
/// [`controlled_addresses`]. A flight that states no type gives all zero bytes, which the wake table
/// reads as no type. Two flights claiming one address with different types give all zero bytes
/// too: the type of an aircraft is never picked between two. `out` is the caller's buffer.
pub fn aircraft_types(driver: &FlightDriver, centre: [u8; 4], out: &mut Vec<(u32, [u8; 4])>) {
    out.clear();
    for flight in &driver.table.flights {
        if flight.key.kind != oa_flight::KEY_GUFI
            || flight.address == 0
            || flight.address > ICAO_ADDRESS_MAX
        {
            continue;
        }
        let live = flight
            .views
            .iter()
            .take(usize::from(flight.n_views).min(MAX_VIEWS))
            .find(|view| view.centre == centre)
            .is_some_and(|view| {
                matches!(view.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED)
            });
        if live {
            out.push((flight.address, flight.aircraft_type));
        }
    }
    out.sort_unstable();
    out.dedup_by(|later, kept| {
        if later.0 != kept.0 {
            return false;
        }
        if later.1 != kept.1 {
            kept.1 = [0; 4];
        }
        true
    });
}

/// Looks up a GUFI by its full 128-bit value and freezes only the requested centre's current view.
pub fn flight_view_for_gufi(
    driver: &mut FlightDriver,
    gufi: u128,
    centre: [u8; 4],
    cutoff_ms: i64,
) -> Result<SharedFlightView, FlightViewStatus> {
    let Some(flight) = flight_get(&driver.table, &key_gufi(gufi)) else {
        driver.stats.unknown_flight_queries = driver.stats.unknown_flight_queries.saturating_add(1);
        return Err(FlightViewStatus::UnknownFlight);
    };
    let Some(view) = view_for_flight(&flight, centre) else {
        driver.stats.unknown_centre_queries = driver.stats.unknown_centre_queries.saturating_add(1);
        return Err(FlightViewStatus::UnknownCentre);
    };
    if !stamps_within_cutoff(&view, cutoff_ms) {
        driver.stats.future_snapshot_refusals =
            driver.stats.future_snapshot_refusals.saturating_add(1);
        return Err(FlightViewStatus::FutureSnapshot);
    }
    Ok(view)
}

/// Looks up one explicitly known full flight key without requiring an observed surveillance
/// address. This keeps flight-plan and handoff awareness available during sensor outages.
pub fn flight_view_for_key(
    driver: &mut FlightDriver,
    key: oa_flight::FlightKey,
    centre: [u8; 4],
    cutoff_ms: i64,
) -> Result<SharedFlightView, FlightViewStatus> {
    let Some(flight) = flight_get(&driver.table, &key) else {
        driver.stats.unknown_flight_queries = driver.stats.unknown_flight_queries.saturating_add(1);
        return Err(FlightViewStatus::UnknownFlight);
    };
    let Some(view) = view_for_flight(&flight, centre) else {
        driver.stats.unknown_centre_queries = driver.stats.unknown_centre_queries.saturating_add(1);
        return Err(FlightViewStatus::UnknownCentre);
    };
    if !stamps_within_cutoff(&view, cutoff_ms) {
        driver.stats.future_snapshot_refusals =
            driver.stats.future_snapshot_refusals.saturating_add(1);
        return Err(FlightViewStatus::FutureSnapshot);
    }
    Ok(view)
}

/// Whether the authoritative table still owns this exact full key, without affecting query
/// counters. Used to reclaim retired keys from the bounded offline view ledger.
pub fn flight_driver_has_key(driver: &FlightDriver, key: oa_flight::FlightKey) -> bool {
    flight_get(&driver.table, &key).is_some()
}

/// What the ownership line says for one held flight, and the identity it names the flight by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightOwnership {
    pub line: oa_display::core::ownership::OwnershipLine,
    /// The callsign, or the hex address when there is none: what the data block shows.
    pub ident: [u8; 8],
}

/// What a track entry checks of the flight `gufi`: its owner, whether the owner is in doubt, and
/// this centre's plan state (OA-TRK-456). `None` when the table holds no such flight. No counter
/// moves.
pub(crate) fn flight_control_facts(
    driver: &FlightDriver,
    gufi: u128,
    centre: [u8; 4],
) -> Option<crate::track_control::FlightFacts> {
    let flight = flight_get(&driver.table, &key_gufi(gufi))?;
    Some(crate::track_control::FlightFacts {
        owner: flight.owner,
        owner_in_doubt: flight.doubt & DOUBT_OWNER != 0,
        plan_state: oa_flight::view_of(&flight, &centre).map_or(oa_flight::ST_NONE, |v| v.state),
        address: if flight.address <= ICAO_ADDRESS_MAX {
            flight.address
        } else {
            0
        },
        code: flight.beacon,
    })
}

/// What the plan of a flight states now, its address and assigned code, `None` when the table
/// holds no such flight. A drop holds until these change (OA-TRK-455). No counter moves.
pub(crate) fn flight_plan_fingerprint(driver: &FlightDriver, gufi: u128) -> Option<(u32, u16)> {
    let flight = flight_get(&driver.table, &key_gufi(gufi))?;
    let address = if flight.address <= ICAO_ADDRESS_MAX {
        flight.address
    } else {
        0
    };
    Some((address, flight.beacon))
}

/// The live flights of the facility whose callsign is `callsign` (NUL or space padded), each with
/// the address its plan states. A flight with a full TFMS key and no GUFI is not listed.
pub(crate) fn live_flights_by_callsign(
    driver: &FlightDriver,
    centre: [u8; 4],
    callsign: [u8; 8],
) -> Vec<(u128, u32)> {
    let trim = |c: &[u8; 8]| {
        let end = c
            .iter()
            .rposition(|b| *b != 0 && *b != b' ')
            .map_or(0, |at| at + 1);
        c.get(..end).unwrap_or(&[]).to_vec()
    };
    let want = trim(&callsign);
    let mut out = Vec::new();
    for flight in &driver.table.flights {
        if flight.key.kind != oa_flight::KEY_GUFI || !plan_view_live(flight, &centre) {
            continue;
        }
        let Some(view) = view_for_flight(flight, centre) else {
            continue;
        };
        if trim(&view.callsign) == want {
            let address = if flight.address <= ICAO_ADDRESS_MAX {
                flight.address
            } else {
                0
            };
            out.push((flight.key.gufi, address));
        }
    }
    out
}

/// Whether a live plan other than the one of `gufi` states `address`: the aircraft carries another
/// flight by the address join (OA-TRK-455).
pub(crate) fn address_carries_other(
    driver: &FlightDriver,
    centre: [u8; 4],
    address: u32,
    gufi: u128,
) -> bool {
    address != 0
        && driver.table.flights.iter().any(|flight| {
            flight.key.kind == oa_flight::KEY_GUFI
                && flight.key.gufi != gufi
                && flight.address == address
                && plan_view_live(flight, &centre)
        })
}

/// The view of the flight of `gufi` at `centre`, counting no query: for the readers of the track
/// entries.
pub(crate) fn flight_view_for_gufi_quiet(
    driver: &FlightDriver,
    gufi: u128,
    centre: [u8; 4],
) -> Option<SharedFlightView> {
    let flight = flight_get(&driver.table, &key_gufi(gufi))?;
    view_for_flight(&flight, centre)
}

/// The flights of `centre` not yet over called `callsign`, each with its plan number.
pub(crate) fn flights_called(
    driver: &FlightDriver,
    centre: [u8; 4],
    callsign: &str,
) -> Vec<(u128, [u8; 12])> {
    let mut found = Vec::new();
    for flight in &driver.table.flights {
        if flight.key.kind != oa_flight::KEY_GUFI {
            continue;
        }
        let Some(view) = view_for_flight(flight, centre) else {
            continue;
        };
        let over = matches!(
            view.plan_state,
            oa_flight::ST_COMPLETED | oa_flight::ST_CANCELLED | oa_flight::ST_DROPPED
        );
        if !over && crate::emergency_marks::name_text(&view.callsign) == callsign {
            found.push((flight.key.gufi, view.plan_id));
        }
    }
    found
}

/// The tie of each live flight of `centre` to a held track, onto `links`, where the frame shows
/// no surveillance to tie them by: the track a controller tagged the flight to (`tags`), else the
/// track of its address where it is the only live flight claiming it. `held` gives the callsign
/// of a track that is held, wanted and not dropped from its flight; one that says another
/// callsign is not tied by address (OA-CA-097).
pub(crate) fn flight_mark_links(
    driver: &FlightDriver,
    centre: [u8; 4],
    tags: &[(u32, u128)],
    held: &dyn Fn(u32, u128) -> Option<[u8; 8]>,
    links: &mut Vec<crate::emergency_marks::Link>,
) {
    let live = |view: &SharedFlightView| {
        matches!(
            view.plan_state,
            oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED
        )
    };
    for &(key, gufi) in tags {
        let view = flight_view_for_gufi_quiet(driver, gufi, centre).filter(live);
        if let Some(view) = view.filter(|_| held(key, gufi).is_some()) {
            links.push(crate::emergency_marks::Link {
                key,
                gufi,
                callsign: view.callsign,
            });
        }
    }
    let by_tag = links.len();
    for flight in &driver.table.flights {
        let key = flight.address;
        if flight.key.kind != oa_flight::KEY_GUFI || key == 0 || key > ICAO_ADDRESS_MAX {
            continue;
        }
        let Some(view) = view_for_flight(flight, centre).filter(live) else {
            continue;
        };
        if tags.iter().any(|&(k, g)| k == key || g == view.gufi) {
            continue;
        }
        let Some(said) = held(key, view.gufi) else {
            continue;
        };
        let said = crate::emergency_marks::name_text(&said);
        if !said.is_empty() && said != crate::emergency_marks::name_text(&view.callsign) {
            continue;
        }
        links.push(crate::emergency_marks::Link {
            key,
            gufi: view.gufi,
            callsign: view.callsign,
        });
    }
    // Two flights that claim one address leave open which the aircraft flies.
    let mut claimed: Vec<u32> = links.iter().skip(by_tag).map(|l| l.key).collect();
    claimed.sort_unstable();
    let twice = |key: u32| {
        let from = claimed.partition_point(|&k| k < key);
        claimed.get(from + 1) == Some(&key)
    };
    links.retain(|l| !twice(l.key));
}

/// Whether a flight of `centre` called `callsign` is on another aircraft than `address`.
pub(crate) fn flight_called_elsewhere(
    driver: &FlightDriver,
    centre: [u8; 4],
    callsign: &str,
    address: u32,
) -> bool {
    driver.table.flights.iter().any(|flight| {
        flight.key.kind == oa_flight::KEY_GUFI
            && flight.address != address
            && view_for_flight(flight, centre)
                .is_some_and(|view| crate::emergency_marks::name_text(&view.callsign) == callsign)
    })
}

/// The aircraft type the flight table holds for a flight, `None` for none.
pub(crate) fn flight_aircraft_type(driver: &FlightDriver, gufi: u128) -> Option<[u8; 4]> {
    flight_get(&driver.table, &key_gufi(gufi))
        .map(|flight| flight.aircraft_type)
        .filter(|code| *code != [0; 4])
}

/// The ownership line the display draws for one flight, read from the authoritative table record
/// (never from a transport acknowledgment) without touching any query counter. `None` only when
/// the flight is not held. The owner shown is always the record's; a handoff pending in it is
/// offered or accepted. A field the source called unknown (OA-FLT-045) is marked, not dropped:
/// the owner reads `SECTOR1?` or `?`, the handoff reads `?`, and an owner never stated reads `NONE`.
pub fn flight_ownership(
    driver: &FlightDriver,
    key: oa_flight::FlightKey,
) -> Option<FlightOwnership> {
    use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipLine, OwnershipPhase};
    let flight = flight_get(&driver.table, &key)?;
    let ident = flight_ident(&flight);
    // An owner the display cannot draw reads as an owner in doubt with no value: `OWNER ?`.
    let owner_drawn = drawable_unit(&flight.owner);
    let owner = match (
        flight.owner == [0; 8],
        flight.doubt & DOUBT_OWNER != 0 || !owner_drawn,
    ) {
        (false, false) => OwnerField::Stated(flight.owner),
        (false, true) if owner_drawn => OwnerField::Doubtful(Some(flight.owner)),
        (_, true) => OwnerField::Doubtful(None),
        (true, false) => OwnerField::Unstated,
    };
    let pending_drawn = match flight.ho_state {
        HO_OFFERED => drawable_unit(&flight.ho_to),
        HO_ACCEPTED => drawable_unit(&flight.ho_accepted_by),
        _ => true,
    };
    let handoff = if flight.doubt & DOUBT_HANDOFF != 0 || !pending_drawn {
        HandoffField::Doubtful
    } else {
        HandoffField::Phase(match flight.ho_state {
            HO_OFFERED => OwnershipPhase::Offered { to: flight.ho_to },
            HO_ACCEPTED => OwnershipPhase::Accepted {
                by: flight.ho_accepted_by,
            },
            _ => OwnershipPhase::Current,
        })
    };
    Some(FlightOwnership {
        line: OwnershipLine::Flight {
            callsign: ident,
            owner,
            handoff,
        },
        ident,
    })
}

/// What the sectors need of every flight in the table, in slot order: the key, the name the data
/// block shows, the owner and the handoff, read as the ownership line reads them. A freed slot is
/// left out. One pass over the table; nothing is counted.
pub fn flight_sector_facts(driver: &FlightDriver) -> Vec<crate::sectors::FlightFact> {
    use crate::sectors::{FlightFact, HandoffFact, OwnerFact};
    let table = &driver.table;
    let mut free = vec![false; table.flights.len()];
    for slot in &table.free {
        if let Some(mark) = usize::try_from(*slot).ok().and_then(|at| free.get_mut(at)) {
            *mark = true;
        }
    }
    table
        .flights
        .iter()
        .zip(free)
        .filter(|(_, freed)| !freed)
        .map(|(flight, _)| {
            let owner_drawn = drawable_unit(&flight.owner);
            let owner = if flight.owner == [0; 8] && flight.doubt & DOUBT_OWNER == 0 {
                OwnerFact::Unstated
            } else if flight.doubt & DOUBT_OWNER != 0 || !owner_drawn {
                OwnerFact::Doubtful
            } else {
                OwnerFact::Stated(flight.owner)
            };
            let pending = match flight.ho_state {
                HO_OFFERED => Some(flight.ho_to),
                HO_ACCEPTED => Some(flight.ho_to),
                _ => None,
            };
            let handoff = match pending {
                _ if flight.doubt & DOUBT_HANDOFF != 0 => HandoffFact::Doubtful,
                Some(to) if !drawable_unit(&to) || to == [0; 8] => HandoffFact::Doubtful,
                Some(to) => HandoffFact::Open { to },
                None => HandoffFact::None,
            };
            FlightFact {
                key: flight.key,
                ident: flight_ident(flight),
                owner,
                handoff,
            }
        })
        .collect()
}

/// The identity a data block shows for the flight of a point-out, or `None` when the flight is
/// not in the table. A read: no query is counted.
pub(crate) fn flight_pointout_ident(
    driver: &FlightDriver,
    subject: &oa_flight::PoSubject,
) -> Option<[u8; 8]> {
    let flight = flight_get(&driver.table, &key_gufi(subject.gufi))?;
    Some(flight_ident(&flight))
}

/// Every live flight of the table, read without touching any query counter (for the interfacility
/// exchange, which looks for a flight a neighbour names that no key finds).
pub(crate) fn flight_live_records(
    driver: &FlightDriver,
) -> impl Iterator<Item = &oa_flight::Flight> {
    driver
        .table
        .flights
        .iter()
        .filter(|f| oa_flight::flight_is_live(f))
}

/// The record of a flight, read without touching any query counter (for the interfacility
/// exchange, which builds the flight a message names from it).
pub(crate) fn flight_record(
    driver: &FlightDriver,
    key: &oa_flight::FlightKey,
) -> Option<oa_flight::Flight> {
    flight_get(&driver.table, key)
}

/// The sector the flight's open handoff goes to, or `None` when it has none or the flight is not
/// held. Without touching any query counter.
pub fn flight_open_handoff(driver: &FlightDriver, key: &oa_flight::FlightKey) -> Option<[u8; 8]> {
    let flight = flight_get(&driver.table, key)?;
    matches!(flight.ho_state, HO_OFFERED | HO_ACCEPTED).then_some(flight.ho_to)
}

/// Whether the ownership line can draw this unit: uppercase letters and digits, zero padded on
/// the right. An all-zero unit is not stated, which is a different thing, and also passes.
fn drawable_unit(unit: &[u8; 8]) -> bool {
    let used = unit.iter().position(|&c| c == 0).unwrap_or(unit.len());
    let (head, tail) = unit.split_at(used);
    head.iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && tail.iter().all(|&c| c == 0)
}

/// The data block's identity for a flight: the callsign without its padding, else the six-digit
/// hex address (a callsign the line cannot draw is treated as none).
fn flight_ident(flight: &Flight) -> [u8; 8] {
    let used = flight
        .callsign
        .iter()
        .rposition(|&c| c != 0 && c != b' ')
        .map_or(0, |i| i + 1);
    let mut ident = [0u8; 8];
    let callsign = flight.callsign.get(..used).unwrap_or(&[]);
    if callsign
        .iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && used > 0
    {
        if let Some(head) = ident.get_mut(..used) {
            head.copy_from_slice(callsign);
        }
        return ident;
    }
    for (slot, shift) in ident.iter_mut().zip([20u32, 16, 12, 8, 4, 0]) {
        let digit = u8::try_from((flight.address >> shift) & 0xf).unwrap_or(0);
        *slot = b"0123456789ABCDEF"
            .get(usize::from(digit))
            .copied()
            .unwrap_or(b'0');
    }
    ident
}

/// Maximum index probes one exact-key lookup can perform in this driver's allocated key index.
/// `oa-flight::index_find` checks at most `cells.len()` cells before it returns.
pub fn flight_driver_key_index_cells(driver: &FlightDriver) -> usize {
    oa_flight::flight_key_index_cells(&driver.table)
}

fn view_for_flight(flight: &Flight, centre: [u8; 4]) -> Option<SharedFlightView> {
    let view = flight
        .views
        .iter()
        .take(usize::from(flight.n_views).min(MAX_VIEWS))
        .find(|view| view.centre == centre)?;
    // Explicit NIL/never-stated interim values expose the assigned clearance. Every other
    // interim form remains authoritative, even when this view cannot reduce it to one level.
    let effective_altitude = if flight.interim.form == ALT_NIL || flight.interim.form == ALT_NONE {
        flight.assigned
    } else {
        flight.interim
    };
    Some(SharedFlightView {
        gufi: flight.key.gufi,
        address: flight.address,
        centre,
        plan_id: view.plan_id,
        plan_state: view.state,
        reserved_after_plan_state: [0; 3],
        plan_stamp: view.stamp,
        assigned: shared_altitude(flight.assigned),
        reserved_after_assigned: [0; 4],
        assigned_stamp: *flight.stamps.get(oa_flight::F_ASSIGNED)?,
        interim: shared_altitude(flight.interim),
        reserved_after_interim: [0; 4],
        interim_stamp: *flight.stamps.get(oa_flight::F_INTERIM)?,
        effective_clearance: EffectiveClearance {
            kind: effective_altitude.form,
            reserved_before_altitude: [0; 3],
            altitude_ft: effective_altitude.a_ft,
            supported_as_single_level: effective_altitude.form == ALT_SIMPLE,
            reserved_after_supported: [0; 3],
        },
        callsign: flight.callsign,
        departure: flight.dep,
        arrival: flight.arr,
        reserved_before_identity_stamp: [0; 4],
        identity_stamp: *flight.stamps.get(oa_flight::F_IDENTITY)?,
        address_stamp: *flight.stamps.get(oa_flight::F_ADDRESS)?,
        owner_unit: flight.owner,
        owner_stamp: *flight.stamps.get(oa_flight::F_OWNER)?,
        handoff_state: flight.ho_state,
        handoff_from: flight.ho_from,
        handoff_to: flight.ho_to,
        handoff_accepted_by: flight.ho_accepted_by,
        reserved_before_handoff_stamp: [0; 7],
        handoff_stamp: *flight.stamps.get(oa_flight::F_HANDOFF)?,
        doubt: flight.doubt,
        reserved_tail: [0; 7],
    })
}

fn shared_altitude(altitude: Alt) -> SharedAltitude {
    SharedAltitude {
        form: altitude.form,
        reserved_form: [0; 3],
        a_ft: altitude.a_ft,
        b_ft: altitude.b_ft,
    }
}

fn stamps_within_cutoff(view: &SharedFlightView, cutoff_ms: i64) -> bool {
    cutoff_ms >= 0
        && view.plan_stamp.avail_ms <= cutoff_ms
        && view.assigned_stamp.avail_ms <= cutoff_ms
        && view.interim_stamp.avail_ms <= cutoff_ms
        && view.identity_stamp.avail_ms <= cutoff_ms
        && view.address_stamp.avail_ms <= cutoff_ms
        && view.owner_stamp.avail_ms <= cutoff_ms
        && view.handoff_stamp.avail_ms <= cutoff_ms
}

fn view_result(
    status: FlightViewStatus,
    claimants: usize,
    views_written: usize,
) -> FlightViewResult {
    FlightViewResult {
        status,
        claimants,
        views_written,
    }
}

#[cfg(test)]
mod bank_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::input::Identity;

    fn driver() -> FlightDriver {
        flight_driver_new(FlightDriverConfig {
            flight_capacity: 8,
            refusal_log_capacity: 8,
            conflict_log_capacity: 8,
        })
        .expect("bounded driver config is valid")
    }

    fn event(
        gufi: u128,
        time_ms: i64,
        sequence: u64,
        operation: FlightOperation,
    ) -> NormalizedEvent {
        NormalizedEvent {
            source_message_id: None,
            receipt_ns: time_ms * 1_000_000,
            input_receipt_ns: time_ms * 1_000_000,
            source_ns: time_ms * 1_000_000,
            sequence,
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: gufi,
                aircraft_address: 0x00ab_0000 + u32::try_from(gufi).unwrap_or(0),
            },
            centre: *b"ZAU1",
            kind: EventKind::Flight(operation),
        }
    }

    fn activate(driver: &mut FlightDriver, gufi: u128, time_ms: i64) {
        let plan = FlightOperation::SetPlan {
            plan_id: *b"PLAN00000001",
            status: 2,
        };
        flight_apply_event(
            driver,
            &event(gufi, time_ms, u64::try_from(time_ms).unwrap_or(0), plan),
        )
        .expect("whole-millisecond stamps");
    }

    fn code(driver: &FlightDriver, gufi: u128) -> Option<u16> {
        let bank = flight_driver_bank(driver)?;
        oa_flight::bank_code_of(bank, &key_gufi(gufi))
    }

    // Derivation: with no bank loaded (the default) a live flight is given nothing and nothing is
    // counted as refused.
    // REQ: OA-FLT-048
    #[test]
    fn no_bank_changes_nothing() {
        let mut d = driver();
        activate(&mut d, 1, 1_000);
        assert!(flight_driver_bank(&d).is_none());
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 0);
        assert_eq!(flight_driver_len(&d), 1);
    }

    // Derivation: a bank of two codes (4001, 4002). Flights 1 and 2 go live and each holds a
    // distinct code from it. A repeat operation on flight 1 leaves its code as it was.
    // REQ: OA-FLT-048
    #[test]
    fn a_live_flight_gets_a_code_and_keeps_it() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4002\n").expect("bank"),
        );
        activate(&mut d, 1, 1_000);
        activate(&mut d, 2, 2_000);
        let (first, second) = (code(&d, 1).expect("code"), code(&d, 2).expect("code"));
        assert_ne!(first, second);
        for c in [first, second] {
            assert!((0o4001..=0o4002).contains(&c), "{c:o}");
        }
        flight_apply_event(&mut d, &event(1, 3_000, 3_000, FlightOperation::SetAddress))
            .expect("whole-millisecond stamps");
        assert_eq!(code(&d, 1), Some(first));
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 0);
    }

    // Derivation: the two codes are held, so flight 3 going live is refused and counted once, and
    // holds none. Flight 1 completes: its code comes back at once and goes to flight 3, which was
    // waiting; retirement changes nothing and the bank is still consistent.
    // REQ: OA-FLT-048
    #[test]
    fn a_retired_flight_returns_its_code_and_an_exhausted_bank_counts_a_refusal() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4002\n").expect("bank"),
        );
        activate(&mut d, 1, 1_000);
        activate(&mut d, 2, 2_000);
        let freed = code(&d, 1).expect("code");
        activate(&mut d, 3, 3_000);
        assert_eq!(code(&d, 3), None);
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 1);

        flight_apply_event(&mut d, &event(1, 4_000, 4_000, FlightOperation::Complete))
            .expect("whole-millisecond stamps");
        assert_eq!(
            code(&d, 1),
            None,
            "an ended flight gives its code back at once"
        );
        assert_eq!(
            code(&d, 3),
            Some(freed),
            "and the flight waiting for one is given it"
        );
        assert_eq!(flight_driver_unplaced(&d), 0);
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 1);
        let bank = flight_driver_bank(&d).expect("bank");
        assert_eq!(oa_flight::bank_held(bank), 2);
        assert!(oa_flight::bank_check(bank));
        let removal = flight_driver_remove_retired(&mut d, &key_gufi(1), 5_000)
            .expect("retirement is accepted");
        assert!(removal.is_some());
        assert_eq!(code(&d, 1), None);
        let bank = flight_driver_bank(&d).expect("bank");
        assert_eq!(oa_flight::bank_held(bank), 2);
        assert!(oa_flight::bank_check(bank));
        flight_apply_event(&mut d, &event(3, 6_000, 6_000, FlightOperation::SetAddress))
            .expect("whole-millisecond stamps");
        assert_eq!(code(&d, 3), Some(freed));
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 1);
    }

    // Derivation: a live flight takes the type, a restatement changes nothing, and a value that
    // is not a designator is refused by the table, counted under its operation and reason, and
    // leaves the held type and its stamp alone.
    // REQ: OA-FLT-072
    #[test]
    fn an_aircraft_type_event_sets_the_type_and_a_bad_one_is_counted() {
        let mut d = driver();
        activate(&mut d, 1, 1_000);
        let set = |code: [u8; 4]| FlightOperation::SetAircraftType { code };
        let outcome = flight_apply_event(&mut d, &event(1, 2_000, 2_000, set(*b"B738")))
            .expect("whole-millisecond stamps");
        assert_eq!(outcome.operation, Some(Outcome::Applied));
        let held = flight_get(&d.table, &key_gufi(1)).expect("flight");
        assert_eq!(held.aircraft_type, *b"B738");
        assert_eq!(held.stamps[oa_flight::F_TYPE].ts_ms, 2_000);
        let again = flight_apply_event(&mut d, &event(1, 3_000, 3_000, set(*b"B738")))
            .expect("whole-millisecond stamps");
        assert_eq!(again.operation, Some(Outcome::Unchanged));
        for bad in [*b"b738", *b"1738", [0; 4], *b"B\0\0\0", *b"B7 8"] {
            let refused = flight_apply_event(&mut d, &event(1, 4_000, 4_000, set(bad)))
                .expect("whole-millisecond stamps");
            assert_eq!(
                refused.operation,
                Some(Outcome::Refused(oa_flight::R_BAD_VALUE))
            );
        }
        let held = flight_get(&d.table, &key_gufi(1)).expect("flight");
        assert_eq!(held.aircraft_type, *b"B738");
        assert_eq!(held.stamps[oa_flight::F_TYPE].ts_ms, 2_000);
        let slot = usize::from(OP_TYPE) * R_COUNT + usize::from(oa_flight::R_BAD_VALUE);
        assert_eq!(d.table.stats.refused[slot], 5);
    }

    fn end(d: &mut FlightDriver, gufi: u128, time_ms: i64, operation: FlightOperation) {
        flight_apply_event(
            d,
            &event(
                gufi,
                time_ms,
                u64::try_from(time_ms).unwrap_or(0),
                operation,
            ),
        )
        .expect("whole-millisecond stamps");
    }

    /// [`event`] for an aircraft with the given address.
    fn event_at(
        gufi: u128,
        address: u32,
        time_ms: i64,
        operation: FlightOperation,
    ) -> NormalizedEvent {
        let mut e = event(
            gufi,
            time_ms,
            u64::try_from(time_ms).unwrap_or(0),
            operation,
        );
        e.identity.aircraft_address = address;
        e
    }

    fn types(d: &FlightDriver, centre: [u8; 4]) -> Vec<(u32, [u8; 4])> {
        let mut out = vec![(9, *b"JUNK")];
        aircraft_types(d, centre, &mut out);
        out
    }

    // Derivation: flights 1 to 3 are live with addresses 0xAB0003, 0xAB0002 and 0xAB0001; 1 states
    // B738, 2 states nothing, 3 states A388. They come out sorted by address, the stale content of
    // the buffer gone, and flight 2 has all zero bytes (no type). Another centre sees none of
    // them. A completed flight is not live. Two flights claiming one address give its type only
    // when they state the same one: with B738 and B744 it is zero bytes, never the first or the
    // last.
    // REQ: OA-DSP-156
    #[test]
    fn aircraft_types_are_those_of_the_live_flights_by_address_and_a_contested_address_has_none() {
        let mut d = driver();
        let mut at = 0;
        let mut apply = |d: &mut FlightDriver, gufi: u128, address: u32, op: FlightOperation| {
            at += 1_000;
            flight_apply_event(d, &event_at(gufi, address, at, op))
                .expect("whole-millisecond stamps");
        };
        let plan = |n: u8| FlightOperation::SetPlan {
            plan_id: [
                b'P',
                b'L',
                b'A',
                b'N',
                b'0',
                b'0',
                b'0',
                b'0',
                b'0',
                b'0',
                b'0',
                b'0' + n,
            ],
            status: 2,
        };
        for gufi in 1..=3_u128 {
            let address = 0x00ab_0004 - u32::try_from(gufi).unwrap();
            apply(&mut d, gufi, address, plan(u8::try_from(gufi).unwrap()));
            apply(&mut d, gufi, address, FlightOperation::SetAddress);
        }
        apply(
            &mut d,
            1,
            0x00ab_0003,
            FlightOperation::SetAircraftType { code: *b"B738" },
        );
        apply(
            &mut d,
            3,
            0x00ab_0001,
            FlightOperation::SetAircraftType { code: *b"A388" },
        );
        let want = vec![
            (0x00ab_0001, *b"A388"),
            (0x00ab_0002, [0; 4]),
            (0x00ab_0003, *b"B738"),
        ];
        assert_eq!(types(&d, *b"ZAU1"), want);
        assert!(types(&d, *b"ZAU2").is_empty());
        apply(&mut d, 3, 0x00ab_0001, FlightOperation::Complete);
        assert_eq!(types(&d, *b"ZAU1"), want[1..].to_vec());
        // A second flight on the address of flight 1.
        apply(&mut d, 4, 0x00ab_0003, plan(4));
        apply(&mut d, 4, 0x00ab_0003, FlightOperation::SetAddress);
        apply(
            &mut d,
            4,
            0x00ab_0003,
            FlightOperation::SetAircraftType { code: *b"B744" },
        );
        assert_eq!(
            types(&d, *b"ZAU1"),
            vec![(0x00ab_0002, [0; 4]), (0x00ab_0003, [0; 4])]
        );
        // The same type on both is that type.
        apply(
            &mut d,
            4,
            0x00ab_0003,
            FlightOperation::SetAircraftType { code: *b"B738" },
        );
        assert_eq!(types(&d, *b"ZAU1")[1], (0x00ab_0003, *b"B738"));
    }

    // Derivation: the 24-bit address 0xFFFFFF is an aircraft's and is listed; 0 (none) and 0x1000000
    // (anonymous, above 24 bits) name no aircraft and are not, whatever type they state.
    // REQ: OA-DSP-156
    #[test]
    fn only_a_flight_with_an_icao_address_has_a_type_listed() {
        let mut d = driver();
        let mut at = 0;
        for (gufi, address) in [(1_u128, 0x00ff_ffff_u32), (2, 0x0100_0000), (3, 0)] {
            let mut plan_id = *b"PLAN00000000";
            plan_id[11] = b'0' + u8::try_from(gufi).unwrap();
            for op in [
                FlightOperation::SetPlan { plan_id, status: 2 },
                FlightOperation::SetAddress,
                FlightOperation::SetAircraftType { code: *b"B738" },
            ] {
                at += 1_000;
                flight_apply_event(&mut d, &event_at(gufi, address, at, op))
                    .expect("whole-millisecond stamps");
            }
        }
        assert_eq!(types(&d, *b"ZAU1"), vec![(0x00ff_ffff, *b"B738")]);
    }

    // Derivation: flights 1 to 3 have the addresses 0xAB0003, 0xAB0001 and 0xFFFFFF; 4 has 0xAB0001
    // too (a second claimant), 5 the anonymous 0x1000000 and 6 none. The list is sorted, holds each
    // address once, holds the ICAO address of any flight whether its plan is live or completed, and
    // none of the anonymous or the zero one; the stale content of the buffer is gone. It answers
    // as `flight_views_for_address` does: an address is in it when that finds a claimant.
    // REQ: OA-CA-078
    #[test]
    fn the_claimed_addresses_are_those_of_every_flight_held_once_and_sorted() {
        let mut d = driver();
        let mut at = 0;
        for (gufi, address) in [
            (1_u128, 0x00ab_0003_u32),
            (2, 0x00ab_0001),
            (3, 0x00ff_ffff),
            (4, 0x00ab_0001),
            (5, 0x0100_0000),
            (6, 0),
        ] {
            let mut plan_id = *b"PLAN00000000";
            plan_id[11] = b'0' + u8::try_from(gufi).unwrap();
            for op in [
                FlightOperation::SetPlan { plan_id, status: 2 },
                FlightOperation::SetAddress,
            ] {
                at += 1_000;
                flight_apply_event(&mut d, &event_at(gufi, address, at, op))
                    .expect("whole-millisecond stamps");
            }
        }
        let mut out = vec![9, 9];
        claimed_addresses(&d, &mut out);
        assert_eq!(out, vec![0x00ab_0001, 0x00ab_0003, 0x00ff_ffff]);
        // A completed flight's address stays claimed: a plan held at all counts.
        at += 1_000;
        flight_apply_event(
            &mut d,
            &event_at(1, 0x00ab_0003, at, FlightOperation::Complete),
        )
        .expect("whole-millisecond stamps");
        claimed_addresses(&d, &mut out);
        assert_eq!(out, vec![0x00ab_0001, 0x00ab_0003, 0x00ff_ffff]);
        // No flight, no address.
        claimed_addresses(&driver(), &mut out);
        assert!(out.is_empty());
        // The same answer as the view of an address finds a claimant for.
        let mut views = Vec::with_capacity(8);
        for address in [
            0x00ab_0001_u32,
            0x00ab_0002,
            0x00ab_0003,
            0x00ff_ffff,
            0x0100_0000,
            0,
        ] {
            claimed_addresses(&d, &mut out);
            let claimed = out.binary_search(&address).is_ok();
            let found = flight_views_for_address(&mut d, address, *b"ZAU1", i64::MAX, &mut views);
            assert_eq!(
                claimed,
                found.claimants > 0,
                "{address:#x} {:?}",
                found.status
            );
        }
    }

    fn activate_plan(d: &mut FlightDriver, gufi: u128, time_ms: i64, plan_id: [u8; 12]) {
        let plan = FlightOperation::SetPlan { plan_id, status: 2 };
        end(d, gufi, time_ms, plan);
    }

    // Derivation: a bank of 4001 to 4003. Flights 1 and 2 hold 4001 and 4002. Flight 1 completes
    // and flight 2 is cancelled: each code is back in the operation that ends the flight, with no
    // retirement, and the bank holds nothing. A cancelled flight is no longer counted as unplaced.
    // REQ: OA-FLT-048
    #[test]
    fn a_completed_or_cancelled_flight_gives_its_code_back_in_the_same_operation() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4003\n").expect("bank"),
        );
        activate(&mut d, 1, 1_000);
        activate(&mut d, 2, 2_000);
        assert_eq!((code(&d, 1), code(&d, 2)), (Some(0o4001), Some(0o4002)));
        end(&mut d, 1, 3_000, FlightOperation::Complete);
        assert_eq!((code(&d, 1), code(&d, 2)), (None, Some(0o4002)));
        end(&mut d, 2, 4_000, FlightOperation::Cancel);
        assert_eq!((code(&d, 1), code(&d, 2)), (None, None));
        let bank = flight_driver_bank(&d).expect("bank");
        assert_eq!(oa_flight::bank_held(bank), 0);
        assert_eq!(bank.stats.returned, 2);
        assert!(oa_flight::bank_check(bank));
        assert_eq!(flight_driver_unplaced(&d), 0);
    }

    // Derivation: of 4001 to 4003 flight 1 holds 4001 and ends. It comes back live under a new
    // plan: the bank's rule is the first free code after the last one issued, 4001, so it is given
    // 4002 and not its old code, which is the last to be reused.
    // REQ: OA-FLT-048
    #[test]
    fn a_flight_that_ends_and_comes_back_live_is_given_the_next_code_not_its_old_one() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4003\n").expect("bank"),
        );
        activate(&mut d, 1, 1_000);
        assert_eq!(code(&d, 1), Some(0o4001));
        end(&mut d, 1, 2_000, FlightOperation::Complete);
        assert_eq!(code(&d, 1), None);
        activate_plan(&mut d, 1, 3_000, *b"PLAN00000009");
        assert_eq!(code(&d, 1), Some(0o4002));
    }

    // Derivation: 4 codes, 40 flights, at most 3 live at once (each new flight goes live, then the
    // flight two before it completes and is retired). Ten times as many flights as codes pass
    // through; none is refused, none waits for a code, and the bank ends empty and consistent.
    // A refused flight is counted and waits as unplaced, and leaves the count when it ends.
    // REQ: OA-FLT-048
    #[test]
    fn ten_times_as_many_flights_as_codes_pass_through_with_none_refused() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4004\n").expect("bank"),
        );
        let mut t = 1_000;
        for gufi in 1..=40_u128 {
            t += 1_000;
            activate(&mut d, gufi, t);
            assert!(code(&d, gufi).is_some(), "flight {gufi} has a code");
            if gufi > 2 {
                let done = gufi - 2;
                t += 1_000;
                end(&mut d, done, t, FlightOperation::Complete);
                flight_driver_remove_retired(&mut d, &key_gufi(done), t)
                    .expect("retirement is accepted");
            }
            assert!(oa_flight::bank_held(flight_driver_bank(&d).expect("bank")) <= 3);
        }
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 0);
        assert_eq!(flight_driver_unplaced(&d), 0);
        assert!(oa_flight::bank_check(flight_driver_bank(&d).expect("bank")));
    }

    // Derivation: 4001 to 4002 held by flights 1 and 2; flights 3 and 4 are live and refused, so
    // two flights hold no code. Flight 3 is cancelled: one remains. Flight 1 completes: its code is
    // free and flight 4, waiting, is given it in that operation, so none remains.
    // REQ: OA-FLT-048
    #[test]
    fn the_flights_without_a_code_are_counted_and_leave_the_count_when_given_one_or_ended() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4002\n").expect("bank"),
        );
        assert_eq!(flight_driver_unplaced(&d), 0);
        for (gufi, t) in [(1, 1_000), (2, 2_000), (3, 3_000), (4, 4_000)] {
            activate(&mut d, gufi, t);
        }
        assert_eq!(flight_driver_unplaced(&d), 2);
        // A second request of the same flight is counted as a request, not as another flight.
        end(&mut d, 3, 5_000, FlightOperation::SetAddress);
        assert_eq!(
            (
                flight_driver_unplaced(&d),
                flight_driver_stats(&d).beacon_codes_refused
            ),
            (2, 3)
        );
        end(&mut d, 3, 6_000, FlightOperation::Cancel);
        assert_eq!(flight_driver_unplaced(&d), 1);
        end(&mut d, 1, 7_000, FlightOperation::Complete);
        // Flight 4 was waiting and is given the freed code when flight 1 ends, not at its next operation.
        assert_eq!(code(&d, 4), Some(0o4001));
        assert_eq!(flight_driver_unplaced(&d), 0);
    }

    // Derivation: of 4001 and 4002 held by flights 1 and 2, flights 3, 4 and 5 are refused in that
    // order. Flight 3 is cancelled while it waits, so it leaves the line. Flight 1 completes: one code
    // comes back and goes to flight 4, the first still waiting, not flight 5. Flight 2 completes: flight 5
    // is given its code. No refusal is counted beyond the three requests.
    // REQ: OA-FLT-048
    #[test]
    fn freed_codes_go_to_the_waiting_flights_in_the_order_they_were_refused() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4002\n").expect("bank"),
        );
        for (gufi, t) in [(1, 1_000), (2, 2_000), (3, 3_000), (4, 4_000), (5, 5_000)] {
            activate(&mut d, gufi, t);
        }
        assert_eq!(flight_driver_unplaced(&d), 3);
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 3);
        end(&mut d, 3, 6_000, FlightOperation::Cancel);
        assert_eq!(flight_driver_unplaced(&d), 2);
        end(&mut d, 1, 7_000, FlightOperation::Complete);
        assert_eq!((code(&d, 4), code(&d, 5)), (Some(0o4001), None));
        assert_eq!(flight_driver_unplaced(&d), 1);
        end(&mut d, 2, 8_000, FlightOperation::Complete);
        assert_eq!(code(&d, 5), Some(0o4002));
        assert_eq!(flight_driver_unplaced(&d), 0);
        assert_eq!(flight_driver_stats(&d).beacon_codes_refused, 3);
        assert!(oa_flight::bank_check(flight_driver_bank(&d).expect("bank")));
    }

    // Derivation: a retirement frees a code through bank_sync and the waiting flight is given it
    // there too. Flight 1 holds the only code and flight 2 waits. Flight 1 is completed in the table
    // directly, so the code check never sees it end; the retirement then gives the code to flight 2.
    // REQ: OA-FLT-048
    #[test]
    fn a_retirement_gives_the_codes_it_frees_to_the_waiting_flights() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4001\n").expect("bank"),
        );
        activate(&mut d, 1, 1_000);
        activate(&mut d, 2, 2_000);
        assert_eq!((code(&d, 1), code(&d, 2)), (Some(0o4001), None));
        let op = oa_flight::op_new(
            oa_flight::OP_COMPLETE,
            key_gufi(1),
            *b"ZAU1",
            3_000,
            3_000,
            9,
        );
        flights_apply(&mut d.table, &op);
        assert_eq!(
            code(&d, 1),
            Some(0o4001),
            "the table alone does not move the bank"
        );
        flight_driver_remove_retired(&mut d, &key_gufi(1), 4_000).expect("retired");
        assert_eq!((code(&d, 1), code(&d, 2)), (None, Some(0o4001)));
        assert_eq!(flight_driver_unplaced(&d), 0);
    }

    // Derivation: each operation that leaves a flight not live gives its code back: a completion
    // from dropped and from departed, a cancellation of an active and of a proposed plan, and a
    // cancellation by full key; after each the held count falls by one. SET_PLAN asking for an ended
    // state (4 or 5) is refused by the table as a bad value (apply.rs refuses any state but proposed
    // or active before a flight is touched), so it cannot end a flight: the code stays. A drop leaves
    // the flight live and its code too.
    // REQ: OA-FLT-048
    #[test]
    fn every_operation_that_ends_a_flight_gives_its_code_back_and_the_others_do_not() {
        let mut d = driver();
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4010\n").expect("bank"),
        );
        let held = |d: &FlightDriver| oa_flight::bank_held(flight_driver_bank(d).expect("bank"));
        for gufi in 1..=4_u128 {
            activate(&mut d, gufi, 1_000 + i64::try_from(gufi).unwrap_or(0));
        }
        activate_plan(&mut d, 5, 1_100, *b"PLAN00000005");
        assert_eq!(held(&d), 5);
        end(
            &mut d,
            1,
            2_000,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 4,
            },
        );
        end(
            &mut d,
            1,
            2_001,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 5,
            },
        );
        assert_eq!(
            flight_driver_report(&d)
                .refused_by_operation_reason
                .iter()
                .sum::<u64>(),
            2
        );
        end(&mut d, 1, 2_002, FlightOperation::Drop);
        assert!(code(&d, 1).is_some());
        assert_eq!(held(&d), 5);
        end(&mut d, 1, 3_000, FlightOperation::Complete);
        assert_eq!((code(&d, 1), held(&d)), (None, 4));
        end(&mut d, 2, 3_001, FlightOperation::Depart);
        end(&mut d, 2, 3_002, FlightOperation::Complete);
        assert_eq!((code(&d, 2), held(&d)), (None, 3));
        end(&mut d, 3, 3_003, FlightOperation::Cancel);
        assert_eq!((code(&d, 3), held(&d)), (None, 2));
        let by_key = FlightOperation::CancelPlanByKey {
            key: key_gufi(4),
            plan_id: *b"PLAN00000004",
        };
        end(&mut d, 4, 3_004, by_key);
        assert_eq!((code(&d, 4), held(&d)), (None, 1));
        end(
            &mut d,
            6,
            3_005,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000006",
                status: 1,
            },
        );
        assert!(code(&d, 6).is_some());
        end(&mut d, 6, 3_006, FlightOperation::Cancel);
        assert_eq!((code(&d, 6), held(&d)), (None, 1));
        assert!(oa_flight::bank_check(flight_driver_bank(&d).expect("bank")));
    }

    // Derivation: a flight key is 64 bytes and the list
    // holds one per flight the table can hold (8 here), nothing before a bank is loaded.
    // REQ: OA-FLT-048
    #[test]
    fn the_waiting_list_reserves_one_key_per_flight_of_the_table_and_only_with_a_bank() {
        let mut d = driver();
        assert_eq!(flight_driver_unplaced_reserved_bytes(&d), 0);
        flight_driver_set_bank(
            &mut d,
            oa_flight::bank_parse("RANGE 4001 4002\n").expect("bank"),
        );
        let key = core::mem::size_of::<oa_flight::FlightKey>();
        assert_eq!(key, 64);
        assert_eq!(flight_driver_unplaced_reserved_bytes(&d), 8 * key);
    }

    // Derivation: an address no flight claims has no status to end (None). A flight with a
    // proposed plan claims it and is not active; its plan active it is; departed it still is; once
    // cancelled it is not. Another address is untouched throughout.
    // REQ: OA-CA-062
    #[test]
    fn a_flight_is_active_from_its_active_plan_and_not_once_cancelled() {
        let mut d = driver();
        let address = 0x00ac_0001;
        let plan = *b"PLAN00000001";
        let mut at = 1_000;
        let mut apply = |d: &mut FlightDriver, op| {
            at += 1_000;
            flight_apply_event(d, &event_at(1, address, at, op)).expect("whole-millisecond stamps");
        };
        assert_eq!(address_flight_active(&d, address), None);
        apply(
            &mut d,
            FlightOperation::SetPlan {
                plan_id: plan,
                status: 1,
            },
        );
        apply(&mut d, FlightOperation::SetAddress);
        assert_eq!(address_flight_active(&d, address), Some(false), "proposed");
        apply(
            &mut d,
            FlightOperation::SetPlan {
                plan_id: plan,
                status: 2,
            },
        );
        assert_eq!(address_flight_active(&d, address), Some(true), "active");
        apply(&mut d, FlightOperation::Depart);
        assert_eq!(address_flight_active(&d, address), Some(true), "departed");
        assert_eq!(address_flight_active(&d, address + 1), None);
        apply(&mut d, FlightOperation::Complete);
        assert_eq!(address_flight_active(&d, address), Some(false), "completed");
    }
}

#[cfg(test)]
mod owner_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::input::Identity;

    const GUFI: u128 = 7;

    fn driver() -> FlightDriver {
        flight_driver_new(FlightDriverConfig {
            flight_capacity: 8,
            refusal_log_capacity: 8,
            conflict_log_capacity: 8,
        })
        .expect("bounded driver config is valid")
    }

    fn apply(d: &mut FlightDriver, at: &mut i64, operation: FlightOperation) {
        *at += 1_000;
        let event = NormalizedEvent {
            source_message_id: None,
            receipt_ns: *at * 1_000_000,
            input_receipt_ns: *at * 1_000_000,
            source_ns: *at * 1_000_000,
            sequence: u64::try_from(*at).unwrap_or(0),
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: GUFI,
                aircraft_address: 0x00ad_0001,
            },
            centre: *b"ZAU1",
            kind: EventKind::Flight(operation),
        };
        flight_apply_event(d, &event).expect("whole-millisecond stamps");
    }

    fn held(d: &FlightDriver) -> oa_flight::Flight {
        flight_get(&d.table, &key_gufi(GUFI)).expect("the flight is held")
    }

    // Derivation: the feed names the unit that holds a flight in `controllingUnit`; after a
    // handoff was accepted by a unit, that unit becoming the controlling unit is the end of the
    // handoff, which the flight table completes. An owner change with no handoff naming the unit
    // still needs a take. Row w5-03: before this, every such completion was refused and the
    // handoff stayed accepted for good.
    // REQ: OA-FLT-018
    #[test]
    fn an_owner_change_naming_the_unit_a_handoff_was_accepted_by_completes_it_and_any_other_is_refused(
    ) {
        let (a, b, c) = (
            *b"ZJX\0" as [u8; 4],
            *b"ZTL\0" as [u8; 4],
            *b"ZMA\0" as [u8; 4],
        );
        let unit = |code: [u8; 4], sector: [u8; 2]| {
            [code[0], code[1], code[2], 0, sector[0], sector[1], 0, 0]
        };
        let mut d = driver();
        let mut at = 1_000;
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwner {
                unit: unit(a, *b"12"),
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: unit(b, *b"34"),
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: unit(b, *b"34"),
            },
        );
        assert_eq!(held(&d).ho_state, HO_ACCEPTED);
        // A unit the handoff does not name: refused, the handoff stays.
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwner {
                unit: unit(c, *b"56"),
            },
        );
        assert_eq!(d.stats.owner_change_requires_take, 1);
        assert_eq!(held(&d).owner, unit(a, *b"12"));
        // The unit that accepted: applied, and the handoff is over.
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwner {
                unit: unit(b, *b"34"),
            },
        );
        assert_eq!(d.stats.owner_change_requires_take, 1);
        let flight = held(&d);
        assert_eq!(flight.owner, unit(b, *b"34"));
        assert_eq!(flight.ho_state, HO_NONE);
        // With no handoff pending, a change is refused as before.
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwner {
                unit: unit(c, *b"56"),
            },
        );
        assert_eq!(d.stats.owner_change_requires_take, 2);
        assert_eq!(held(&d).owner, unit(b, *b"34"));
    }

    // Derivation: an update of a handoff names a new receiving unit; that is what it is for. The
    // driver refused every update whose unit was not the one offered to, so no update could change
    // the target (the offer to a unit's sector 00 stayed there when the feed named a sector).
    // Row w5-03. An acceptance still has to name the unit offered to.
    // REQ: OA-FLT-018
    #[test]
    fn an_update_changes_the_unit_offered_to_and_an_acceptance_must_name_it() {
        let unit = |code: &[u8; 3], sector: &[u8; 2]| {
            [code[0], code[1], code[2], 0, sector[0], sector[1], 0, 0]
        };
        let mut d = driver();
        let mut at = 1_000;
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwner {
                unit: unit(b"ZJX", b"12"),
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: unit(b"SSS", b"00"),
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Update,
                unit: unit(b"SSS", b"1N"),
            },
        );
        assert_eq!(d.stats.accepting_unit_mismatches, 0);
        assert_eq!(held(&d).ho_to, unit(b"SSS", b"1N"));
        // An acceptance by the unit first offered to is no longer the one offered to.
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: unit(b"SSS", b"00"),
            },
        );
        assert_eq!(d.stats.accepting_unit_mismatches, 1);
        assert_eq!(held(&d).ho_state, HO_OFFERED);
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: unit(b"SSS", b"1N"),
            },
        );
        assert_eq!(held(&d).ho_state, HO_ACCEPTED);
    }

    // Derivation: the controlling unit of the recorded feed stands for what controllers did, so
    // it sets the owner with no take and the change of a held owner is counted; the same change
    // as a plain owner operation (the path of an entry) keeps the take rule. Row w5-03.
    // REQ: OA-FLT-018
    #[test]
    fn a_feed_owner_change_is_applied_and_counted_and_the_same_change_by_the_other_path_is_refused()
    {
        let mut d = driver();
        let mut at = 1_000;
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        );
        let feed = |sector: &[u8; 4]| FlightOperation::SetOwnerFromFeed {
            unit_code: *b"ZJX\0",
            sector_code: *sector,
        };
        // The first unit is no change of a held owner.
        apply(&mut d, &mut at, feed(b"12\0\0"));
        assert_eq!(d.stats.feed_owner_changes, 0);
        apply(&mut d, &mut at, feed(b"34\0\0"));
        assert_eq!(d.stats.feed_owner_changes, 1);
        assert_eq!(d.stats.owner_change_requires_take, 0);
        assert_eq!(held(&d).owner, [b'Z', b'J', b'X', 0, b'3', b'4', 0, 0]);
        // An owner operation of the other path to another unit is refused.
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwnerParts {
                unit_code: *b"ZJX\0",
                sector_code: *b"56\0\0",
            },
        );
        assert_eq!(d.stats.owner_change_requires_take, 1);
        assert_eq!(held(&d).owner, [b'Z', b'J', b'X', 0, b'3', b'4', 0, 0]);
    }

    // Derivation: a block or VFR altitude is held in the form of the flight table; an altitude
    // whose form has no operation is read as no altitude (the cleared form, never a value) and
    // the assigned field is marked in doubt. Row w5-03.
    // REQ: OA-FLT-073
    #[test]
    fn an_altitude_form_is_held_as_it_is_or_marked_not_carried_and_never_given_a_value() {
        let mut d = driver();
        let mut at = 1_000;
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::AssignAltitude {
                altitude_ft: 35_000,
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::AssignAltitudeForm {
                form: oa_flight::ALT_BLOCK,
                a_ft: 10_000,
                b_ft: 14_000,
            },
        );
        let flight = held(&d);
        assert_eq!(
            (
                flight.assigned.form,
                flight.assigned.a_ft,
                flight.assigned.b_ft
            ),
            (oa_flight::ALT_BLOCK, 10_000, 14_000)
        );
        assert_eq!(flight.doubt & DOUBT_ASSIGNED, 0);
        apply(
            &mut d,
            &mut at,
            FlightOperation::AltitudeFormNotCarried { interim: false },
        );
        let flight = held(&d);
        assert_eq!(flight.assigned.form, ALT_NIL);
        assert_eq!(flight.assigned.a_ft, 0);
        assert_ne!(flight.doubt & DOUBT_ASSIGNED, 0);
        assert_eq!(flight.doubt & DOUBT_INTERIM, 0);
        assert_eq!(d.stats.altitude_forms_not_carried, 1);
        // A later altitude of one value ends the doubt.
        apply(
            &mut d,
            &mut at,
            FlightOperation::AssignAltitude {
                altitude_ft: 24_000,
            },
        );
        assert_eq!(held(&d).doubt & DOUBT_ASSIGNED, 0);
    }

    // Derivation: a retraction ends the handoff pending whichever unit it was offered to.
    // REQ: OA-FLT-073
    #[test]
    fn a_retraction_with_no_unit_ends_the_handoff_pending() {
        let unit = |code: &[u8; 3], sector: &[u8; 2]| {
            [code[0], code[1], code[2], 0, sector[0], sector[1], 0, 0]
        };
        let mut d = driver();
        let mut at = 1_000;
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::SetOwner {
                unit: unit(b"ZJX", b"12"),
            },
        );
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: unit(b"ZTL", b"34"),
            },
        );
        assert_eq!(held(&d).ho_state, HO_OFFERED);
        apply(
            &mut d,
            &mut at,
            FlightOperation::Handoff {
                operation: HandoffOperation::Retract,
                unit: [0; 8],
            },
        );
        assert_eq!(held(&d).ho_state, HO_NONE);
        assert_eq!(d.stats.failing_unit_mismatches, 0);
    }
}
