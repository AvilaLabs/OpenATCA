//! Local controller request bridge (shell, B1/B3/C6). UI preflight is followed by a fresh
//! authoritative flight/address/plan/actor check; transport or UI acceptance is not ownership.

use crate::alert_control::AlertControlAudit;
use crate::entry_audit::{append_entry, EntryRecord, EntryResult};
use crate::flight::{self, FlightApplyOutcome, FlightDriver, FlightViewStatus, SharedFlightView};
use crate::input::{
    EventKind, FlightOperation, HandoffOperation, NormalizedEvent, OperatorCommand,
};
use crate::runtime::FlightEvidence;
use crate::surveillance::ObservedTrack;
use oa_display::interaction::{
    self as ui, FlightIdentity, Intent, InteractionResult, Prior, TargetView, UndoRecord,
    ENTRY_MESSAGES,
};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Development local actor registry, stable across replay. This is explicit local actor input,
/// not network authentication; no UI request can bootstrap an authoritative owner.
pub const UNITS: [[u8; 8]; 2] = [*b"SECTOR1\0", *b"SECTOR2\0"];

// A7.2: cold offline outcome; at most 256 requests per receipt batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dispatch {
    pub input_sequence: u64,
    pub request: OperatorCommand,
    pub outcome: Option<FlightApplyOutcome>,
    pub refusal: String,
    /// What the entry was to do, from the flight view it was checked against (LS-603); empty when
    /// the entry was refused before the view was read.
    pub preview: String,
    /// The entry's own result for the console row: `ACCEPTED`, `UNDONE` or `REFUSED: <reason>`.
    pub result: String,
    /// Sequence of the audit record appended before the entry took effect, when one was.
    pub audit_sequence: Option<u64>,
    /// A queue invariant failure means the runtime cannot safely publish or continue this frame.
    pub terminal_failure: bool,
}

#[derive(Debug)]
struct DispatchError {
    reason: String,
    terminal_failure: bool,
}

fn refusal(reason: impl Into<String>) -> DispatchError {
    DispatchError {
        reason: reason.into(),
        terminal_failure: false,
    }
}
fn terminal_failure(reason: impl Into<String>) -> DispatchError {
    DispatchError {
        reason: reason.into(),
        terminal_failure: true,
    }
}

fn unit(id: u32) -> Result<[u8; 8], String> {
    let ix = id.checked_sub(1).ok_or("unknown local controller unit")?;
    UNITS
        .get(usize::try_from(ix).map_err(|_| "unit index width")?)
        .copied()
        .ok_or_else(|| "unknown local controller unit".into())
}

fn identity(view: &crate::flight::SharedFlightView) -> FlightIdentity {
    FlightIdentity {
        gufi: view.gufi.to_be_bytes(),
        aircraft_address: view.address,
        centre: view.centre,
        plan_id: view.plan_id,
    }
}

/// Generation values are monotonic across all appearances/binding changes in this session;
/// deleting an address from the current view never frees its generation for later reuse.
pub fn current_views(
    prior: &[TargetView],
    flights: &[FlightEvidence],
    next_generation: &mut u32,
    capacity: usize,
) -> Result<Vec<TargetView>, String> {
    if capacity == 0
        || capacity > ui::MAX_TARGET_VIEWS
        || prior.len() > capacity
        || flights.len() > capacity
    {
        return Err("controller view capacity exceeded".into());
    }
    let empty = FlightIdentity {
        gufi: [0; 16],
        aircraft_address: 0,
        centre: [0; 4],
        plan_id: [0; 12],
    };
    let mut out = Vec::with_capacity(capacity);
    for flight in flights {
        let bound = flight.view.map(|view| identity(&view));
        let claims = u16::try_from(flight.claimants)
            .map_err(|_| "controller identity claimant count overflow")?;
        let mut row = TargetView {
            address: flight.address,
            generation: 0,
            identity_claims: claims,
            identity_present: u8::from(bound.is_some()),
            reserved: 0,
            identity: bound.unwrap_or(empty),
        };
        let previous = prior.iter().find(|row| row.address == flight.address);
        if let Some(previous) = previous.filter(|p| {
            p.identity_claims == claims
                && p.identity_present == row.identity_present
                && p.identity == row.identity
        }) {
            row.generation = previous.generation;
        } else {
            *next_generation = next_generation
                .checked_add(1)
                .ok_or("controller generation exhausted")?;
            row.generation = *next_generation;
        }
        out.push(row);
    }
    Ok(out)
}

// Private dispatch flow returns a named refusal; no refusal silently changes a flight.
fn finish_queued(
    interaction: &mut ui::InteractionState,
    seq: u32,
    outcome: ui::CommandOutcome,
) -> Result<(), DispatchError> {
    let Some(head) = ui::next_intent(interaction) else {
        return Err(terminal_failure(
            "operator queue head missing after enqueue",
        ));
    };
    if head.input_sequence != seq {
        return Err(terminal_failure(
            "operator queue head changed after enqueue",
        ));
    }
    if ui::complete_oldest(interaction, seq, outcome) != InteractionResult::Applied {
        return Err(terminal_failure(
            "operator queue completion invariant failed",
        ));
    }
    if ui::next_intent(interaction).is_some() {
        return Err(terminal_failure(
            "operator queue retained an unexpected command after completion",
        ));
    }
    Ok(())
}

fn refuse_queued(
    interaction: &mut ui::InteractionState,
    seq: u32,
    reason: impl Into<String>,
    stale: bool,
) -> Result<FlightApplyOutcome, DispatchError> {
    finish_queued(
        interaction,
        seq,
        if stale {
            ui::CommandOutcome::Stale
        } else {
            ui::CommandOutcome::Refused
        },
    )?;
    Err(refusal(reason))
}

/// What the controller was looking at when the entry was typed: the display's target rows, the
/// observed tracks and the sequence of the frame they belong to.
// A7.2: cold borrowed view, size guard waived; one per dispatch.
#[derive(Clone, Copy)]
pub struct ControllerFrame<'a> {
    pub views: &'a [TargetView],
    pub observed: &'a [ObservedTrack],
    pub view_sequence: u32,
}

/// What one dispatch learned, kept for the entry's result and its audit record.
#[derive(Default)]
struct Trace {
    preview: String,
    prior: Option<Prior>,
    new_value: Option<Prior>,
    audit_sequence: Option<u64>,
}

fn clocks() -> (i64, u64) {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let monotonic_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    (wall_ms, monotonic_ns)
}

fn unit_number(name: [u8; 8]) -> u32 {
    UNITS
        .iter()
        .position(|unit| *unit == name)
        .and_then(|ix| u32::try_from(ix + 1).ok())
        .unwrap_or(0)
}

fn name_text(name: &[u8; 8]) -> String {
    name.iter()
        .take_while(|b| **b != 0 && **b != b' ')
        .map(|b| char::from(*b))
        .filter(char::is_ascii_graphic)
        .collect()
}

fn altitude_prior(altitude: &flight::SharedAltitude) -> Prior {
    match altitude.form {
        oa_flight::ALT_SIMPLE => Prior::Altitude(altitude.a_ft),
        oa_flight::ALT_NONE | oa_flight::ALT_NIL => Prior::None,
        _ => Prior::Other,
    }
}

/// The value `intent` would replace, read from the flight view.
fn prior_for(view: &SharedFlightView, intent: Intent) -> Prior {
    match intent {
        Intent::SetAssignedAltitude(_) | Intent::ClearAssignedAltitude => {
            altitude_prior(&view.assigned)
        }
        Intent::SetInterimAltitude(_) | Intent::ClearInterimAltitude => {
            altitude_prior(&view.interim)
        }
        Intent::AcceptHandoff(_) | Intent::TakeHandoff(_) => {
            Prior::Unit(unit_number(view.owner_unit))
        }
        Intent::CancelHandoff(_) => Prior::Unit(unit_number(view.handoff_to)),
        Intent::OfferHandoff(_) | Intent::UndoLast => Prior::None,
    }
}

/// The value `intent` leaves behind.
fn new_value_for(intent: Intent) -> Prior {
    match intent {
        Intent::SetAssignedAltitude(feet) | Intent::SetInterimAltitude(feet) => {
            Prior::Altitude(feet)
        }
        Intent::OfferHandoff(unit) | Intent::AcceptHandoff(unit) | Intent::TakeHandoff(unit) => {
            Prior::Unit(unit)
        }
        Intent::ClearAssignedAltitude
        | Intent::ClearInterimAltitude
        | Intent::CancelHandoff(_)
        | Intent::UndoLast => Prior::None,
    }
}

/// A fingerprint of the stamp of the field `intent` changes: any later change to that field
/// (another entry, a flight-data update) alters it.
fn evidence_for(view: &SharedFlightView, intent: Intent) -> u64 {
    let stamp = match intent {
        Intent::SetAssignedAltitude(_) | Intent::ClearAssignedAltitude => view.assigned_stamp,
        Intent::SetInterimAltitude(_) | Intent::ClearInterimAltitude => view.interim_stamp,
        Intent::OfferHandoff(_)
        | Intent::AcceptHandoff(_)
        | Intent::TakeHandoff(_)
        | Intent::CancelHandoff(_) => view.handoff_stamp,
        Intent::UndoLast => return 0,
    };
    [
        stamp.ts_ms.cast_unsigned(),
        stamp.avail_ms.cast_unsigned(),
        stamp.msg,
    ]
    .into_iter()
    .fold(0xcbf2_9ce4_8422_2325_u64, |hash, word| {
        (hash ^ word).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// What `intent` will do to the flight, from the current view: `AAL123 ALT 240 -> 310`.
pub fn entry_preview_for_view(view: &SharedFlightView, intent: Intent) -> Result<String, String> {
    let callsign = match name_text(&view.callsign) {
        text if text.is_empty() => format!("{:06X}", view.address),
        text => text,
    };
    let unit_name = match intent {
        Intent::OfferHandoff(to) => name_text(&unit(to)?),
        Intent::AcceptHandoff(_) | Intent::TakeHandoff(_) => name_text(&view.owner_unit),
        _ => String::new(),
    };
    let line = ui::entry_preview(
        &ui::PreviewInput {
            callsign: &callsign,
            prior: prior_for(view, intent),
            unit_name: &unit_name,
        },
        intent,
    );
    Ok(oa_display::core::text::text_str(&line).to_owned())
}

/// The preview for the flight at `address`, read from the authoritative table at `cutoff_ms`. An
/// entry whose preview cannot be built (no flight, stale or ambiguous view) is not sendable.
pub fn entry_preview_text(
    driver: &mut FlightDriver,
    address: u32,
    centre: [u8; 4],
    cutoff_ms: i64,
    intent: Intent,
) -> Result<String, String> {
    let mut current = Vec::with_capacity(flight::flight_driver_capacity(driver));
    let result = flight::flight_views_for_address(driver, address, centre, cutoff_ms, &mut current);
    match (result.status, current.as_slice()) {
        (FlightViewStatus::Found, [view]) => entry_preview_for_view(view, intent),
        (status, _) => Err(format!("NO FRESH FLIGHT VIEW ({status:?})").to_uppercase()),
    }
}

fn reverse_intent(record: &UndoRecord, view: &SharedFlightView) -> Result<Intent, &'static str> {
    let messages = &ENTRY_MESSAGES;
    if matches!(
        record.intent,
        Intent::AcceptHandoff(_) | Intent::TakeHandoff(_)
    ) {
        return Err(messages.undo_handoff_back);
    }
    if record.intent == Intent::UndoLast {
        return Err(messages.undo_nothing);
    }
    if evidence_for(view, record.intent) != record.evidence {
        return Err(messages.undo_changed);
    }
    let restored = match record.prior {
        Prior::Altitude(feet) => Some(feet),
        Prior::None => None,
        Prior::Unit(_) | Prior::Other => None,
    };
    match (record.intent, record.prior) {
        (_, Prior::Other) => Err(messages.undo_cannot_restore),
        (Intent::SetAssignedAltitude(_) | Intent::ClearAssignedAltitude, _) => {
            Ok(restored.map_or(Intent::ClearAssignedAltitude, Intent::SetAssignedAltitude))
        }
        (Intent::SetInterimAltitude(_) | Intent::ClearInterimAltitude, _) => {
            Ok(restored.map_or(Intent::ClearInterimAltitude, Intent::SetInterimAltitude))
        }
        (Intent::OfferHandoff(_), _) => Ok(Intent::CancelHandoff(record.actor_unit)),
        (Intent::CancelHandoff(_), Prior::Unit(to)) if to != 0 => Ok(Intent::OfferHandoff(to)),
        _ => Err(messages.undo_cannot_restore),
    }
}

/// The reverse typed intent for the actor's last accepted entry, or the named reason it cannot be
/// undone. The reverse then goes through the same authority check as any entry.
fn undo_intent(
    interaction: &ui::InteractionState,
    view: &SharedFlightView,
    key: &FlightIdentity,
    actor_unit: u32,
    now_micros: u64,
) -> Result<Intent, &'static str> {
    let messages = &ENTRY_MESSAGES;
    let Some(record) = ui::undo_record(interaction) else {
        return Err(messages.undo_nothing);
    };
    if record.identity != *key {
        return Err(messages.undo_nothing);
    }
    if record.actor_unit != actor_unit {
        return Err(messages.undo_not_yours);
    }
    if now_micros
        .checked_sub(record.time_micros)
        .is_none_or(|age| age > ui::UNDO_WINDOW_MICROS)
    {
        return Err(messages.undo_too_late);
    }
    reverse_intent(&record, view)
}

/// The flight operation for `intent` if `actor` holds the authority it needs.
fn operation_for(
    intent: Intent,
    actor_unit: u32,
    actor: [u8; 8],
    view: &SharedFlightView,
) -> Result<FlightOperation, String> {
    Ok(match intent {
        Intent::SetAssignedAltitude(altitude_ft) if actor == view.owner_unit => {
            FlightOperation::AssignAltitude { altitude_ft }
        }
        Intent::ClearAssignedAltitude if actor == view.owner_unit => {
            FlightOperation::ClearAssignedAltitude
        }
        Intent::SetInterimAltitude(altitude_ft) if actor == view.owner_unit => {
            FlightOperation::SetInterimAltitude {
                altitude_ft: Some(altitude_ft),
            }
        }
        Intent::ClearInterimAltitude if actor == view.owner_unit => {
            FlightOperation::SetInterimAltitude { altitude_ft: None }
        }
        Intent::OfferHandoff(to) if actor == view.owner_unit && to != actor_unit => {
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: unit(to)?,
            }
        }
        Intent::AcceptHandoff(by) if by == actor_unit && actor == view.handoff_to => {
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: actor,
            }
        }
        Intent::TakeHandoff(by) if by == actor_unit && actor == view.handoff_to => {
            FlightOperation::Handoff {
                operation: HandoffOperation::Take,
                unit: actor,
            }
        }
        Intent::CancelHandoff(by) if by == actor_unit && actor == view.owner_unit => {
            FlightOperation::Handoff {
                operation: HandoffOperation::Fail,
                unit: actor,
            }
        }
        _ => return Err("operator unit has no authority for this request".into()),
    })
}

fn request_key(event: &NormalizedEvent, request: OperatorCommand) -> FlightIdentity {
    FlightIdentity {
        gufi: event.identity.flight_gufi.to_be_bytes(),
        aircraft_address: event.identity.aircraft_address,
        centre: event.centre,
        plan_id: request.plan_id,
    }
}

fn entry_record<'a>(
    event: &NormalizedEvent,
    request: OperatorCommand,
    trace: &Trace,
    result: EntryResult<'a>,
) -> EntryRecord<'a> {
    let (wall_ms, monotonic_ns) = clocks();
    EntryRecord {
        actor_unit: request.actor_unit,
        identity: request_key(event, request),
        intent: request.intent,
        prior: trace.prior,
        new_value: trace.new_value,
        result,
        time_ns: u64::try_from(event.receipt_ns).unwrap_or(0),
        wall_ms,
        monotonic_ns,
    }
}

/// After an accepted entry, keep what undo needs: the actor and the changed field's fingerprint
/// from the flight as the entry left it. Without them the entry cannot be undone.
fn note_entry(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    event: &NormalizedEvent,
    request: OperatorCommand,
    seq: u32,
) {
    let mut current = Vec::with_capacity(flight::flight_driver_capacity(driver));
    let result = flight::flight_views_for_address(
        driver,
        event.identity.aircraft_address,
        event.centre,
        event.receipt_ns / 1_000_000,
        &mut current,
    );
    match (result.status, current.as_slice()) {
        (FlightViewStatus::Found, [view]) => ui::note_undo_context(
            interaction,
            seq,
            request.actor_unit,
            evidence_for(view, request.intent),
        ),
        _ => ui::clear_undo(interaction),
    }
}

fn apply(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    mut audit: Option<&mut AlertControlAudit>,
    frame: ControllerFrame<'_>,
    event: &NormalizedEvent,
    request: OperatorCommand,
    trace: &mut Trace,
) -> Result<FlightApplyOutcome, DispatchError> {
    let ControllerFrame {
        views,
        observed,
        view_sequence,
    } = frame;
    if ui::next_intent(interaction).is_some() {
        return Err(terminal_failure(
            "operator queue was nonempty before dispatch",
        ));
    }
    if !matches!(event.kind, EventKind::Operator(command) if command == request)
        || event.source != crate::input::SourceKind::Flight
    {
        return Err(refusal(
            "operator bridge requires a Flight sourced typed command",
        ));
    }
    if event.source_ns < 0
        || event.receipt_ns < 0
        || event.source_ns > event.receipt_ns
        || event.source_ns % 1_000_000 != 0
        || event.receipt_ns % 1_000_000 != 0
        || oa_sealed::in_sealed_window(event.source_ns)
        || oa_sealed::in_sealed_window(event.receipt_ns)
    {
        return Err(refusal(
            "operator timestamp is invalid, sealed, or loses millisecond precision",
        ));
    }
    let seq = u32::try_from(event.sequence)
        .map_err(|_| refusal("operator input sequence exceeds UI bound"))?;
    let key = request_key(event, request);
    match ui::select_target(
        interaction,
        views,
        view_sequence,
        key.aircraft_address,
        request.target_generation,
        Some(key),
    ) {
        InteractionResult::Applied => {}
        other => return Err(refusal(format!("operator selection: {other:?}"))),
    }
    let time = u64::try_from(event.source_ns / 1000)
        .map_err(|_| refusal("operator issue timestamp overflow"))?;
    match ui::enqueue_intent(interaction, views, view_sequence, seq, time, request.intent) {
        InteractionResult::Applied => {}
        other => return Err(refusal(format!("operator enqueue: {other:?}"))),
    }
    let queued_refusal = |interaction: &mut ui::InteractionState, reason: String, stale: bool| {
        refuse_queued(interaction, seq, reason, stale)
    };
    if ui::next_intent(interaction).is_none_or(|head| head.input_sequence != seq) {
        return Err(terminal_failure(
            "operator queue head changed immediately after enqueue",
        ));
    }
    if request.view_sequence != view_sequence || view_sequence == 0 {
        return queued_refusal(
            interaction,
            "operator request names a stale or unavailable frame".into(),
            true,
        );
    }
    let Some(age) = event.receipt_ns.checked_sub(event.source_ns) else {
        return queued_refusal(interaction, "operator source age overflow".into(), true);
    };
    if age > 5_000_000_000 {
        return queued_refusal(interaction, "operator request itself is stale".into(), true);
    }
    let Some(target) = observed
        .iter()
        .find(|t| t.address == event.identity.aircraft_address)
    else {
        return queued_refusal(
            interaction,
            "operator track is no longer visible".into(),
            true,
        );
    };
    let Some(track_age) = event.receipt_ns.checked_sub(target.newest_source_ns) else {
        return queued_refusal(interaction, "operator track age overflow".into(), true);
    };
    if !(0..=5_000_000_000).contains(&track_age) {
        return queued_refusal(interaction, "operator track evidence is stale".into(), true);
    }
    let actor = match unit(request.actor_unit) {
        Ok(actor) => actor,
        Err(e) => return queued_refusal(interaction, e, false),
    };
    let mut current = Vec::with_capacity(flight::flight_driver_capacity(driver));
    let result = flight::flight_views_for_address(
        driver,
        key.aircraft_address,
        event.centre,
        event.receipt_ns / 1_000_000,
        &mut current,
    );
    if result.status != FlightViewStatus::Found || current.len() != 1 {
        return queued_refusal(
            interaction,
            format!("operator authoritative identity: {:?}", result.status),
            false,
        );
    }
    let Some(view) = current.first() else {
        return Err(terminal_failure(
            "operator authoritative view missing after Found",
        ));
    };
    if identity(view) != key {
        return queued_refusal(
            interaction,
            "operator full identity changed after displayed frame".into(),
            true,
        );
    }
    if view.plan_state != oa_flight::ST_ACTIVE && view.plan_state != oa_flight::ST_DEPARTED {
        return queued_refusal(
            interaction,
            "operator flight is not active/departed".into(),
            false,
        );
    }
    trace.preview = entry_preview_for_view(view, request.intent).unwrap_or_default();
    // An undo is the reverse typed intent, held to the same authority as any other entry.
    let effective = if request.intent == Intent::UndoLast {
        match undo_intent(interaction, view, &key, request.actor_unit, time) {
            Ok(reverse) => reverse,
            Err(message) => return queued_refusal(interaction, message.into(), false),
        }
    } else {
        request.intent
    };
    let operation = match operation_for(effective, request.actor_unit, actor, view) {
        Ok(operation) => operation,
        Err(reason) => return queued_refusal(interaction, reason, false),
    };
    // Recheck both queue identity and command payload before applying authoritative state.
    if ui::next_intent(interaction).is_none_or(|head| {
        head.input_sequence != seq || head.identity != key || head.intent != request.intent
    }) {
        return Err(terminal_failure(
            "operator queued command does not match validated request",
        ));
    }
    if let other @ InteractionResult::Refused(_) =
        ui::preflight_oldest(interaction, views, view_sequence)
    {
        return queued_refusal(interaction, format!("operator dispatch: {other:?}"), true);
    }
    // The prior value is read here, from the same view the entry was checked against, just
    // before the flight changes; it is stored with the entry for undo and for the audit record.
    let prior = prior_for(view, effective);
    trace.prior = Some(prior);
    trace.new_value = Some(new_value_for(effective));
    if ui::set_oldest_prior(interaction, seq, prior) != InteractionResult::Applied {
        return Err(terminal_failure(
            "operator queued prior value was not stored",
        ));
    }
    let entry_result = if request.intent == Intent::UndoLast {
        EntryResult::Undone
    } else {
        EntryResult::Accepted
    };
    // The record goes on the chain before the entry takes effect; no record, no entry.
    if let Some(audit) = audit.as_deref_mut() {
        match append_entry(audit, &entry_record(event, request, trace, entry_result)) {
            Ok(sequence) => trace.audit_sequence = Some(sequence),
            Err(reason) => return queued_refusal(interaction, reason, false),
        }
    }
    let mut authoritative = *event;
    authoritative.kind = EventKind::Flight(operation);
    let result = flight::flight_apply_event(driver, &authoritative)
        .map_err(|e| terminal_failure(format!("operator flight operation after preflight: {e:?}")));
    let accepted = result.as_ref().is_ok_and(outcome_accepted);
    if !accepted {
        if let Some(audit) = audit {
            // The flight data refused after the record said accepted: say so on the chain too.
            let late = EntryResult::Refused("FLIGHT DATA REFUSED AFTER RECORD");
            let _ = append_entry(audit, &entry_record(event, request, trace, late));
        }
    }
    finish_queued(
        interaction,
        seq,
        if accepted {
            ui::CommandOutcome::Accepted
        } else {
            ui::CommandOutcome::Refused
        },
    )?;
    if accepted && request.intent != Intent::UndoLast {
        note_entry(driver, interaction, event, request, seq);
    }
    result
}

fn outcome_accepted(outcome: &FlightApplyOutcome) -> bool {
    outcome.adapter_refusal.is_none()
        && outcome.operation.is_some_and(|operation| {
            matches!(
                operation,
                oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged
            )
        })
}

/// Scope text for a refusal reason: the named undo refusals as they are, any other reason after
/// `REFUSED: ` in capitals.
fn refusal_result(reason: &str) -> String {
    if reason.starts_with("UNDO REFUSED") {
        reason.to_owned()
    } else {
        format!(
            "{}{}",
            ENTRY_MESSAGES.refused_prefix,
            reason.to_ascii_uppercase()
        )
    }
}

pub fn dispatch(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    views: &[TargetView],
    observed: &[ObservedTrack],
    view_sequence: u32,
    event: &NormalizedEvent,
    request: OperatorCommand,
) -> Dispatch {
    let frame = ControllerFrame {
        views,
        observed,
        view_sequence,
    };
    dispatch_audited(driver, interaction, None, frame, event, request)
}

/// One controller entry through the bridge. With an audit chain, every entry is recorded on it:
/// an accepted entry before it takes effect, a refused one as soon as it is refused. A record that
/// cannot be appended refuses the entry and leaves the flight as it was.
pub fn dispatch_audited(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    mut audit: Option<&mut AlertControlAudit>,
    frame: ControllerFrame<'_>,
    event: &NormalizedEvent,
    request: OperatorCommand,
) -> Dispatch {
    let mut record = Dispatch {
        input_sequence: event.sequence,
        request,
        outcome: None,
        refusal: String::new(),
        preview: String::new(),
        result: String::new(),
        audit_sequence: None,
        terminal_failure: false,
    };
    // The view and observed rows are per track, not per flight plan: bounded by the display's
    // own view limit, which the largest track capacity of any profile must not exceed.
    if frame.views.len() > ui::MAX_TARGET_VIEWS || frame.observed.len() > ui::MAX_TARGET_VIEWS {
        record.refusal = "operator input budget exceeded".into();
        record.result = refusal_result(&record.refusal);
        return record;
    }
    let mut trace = Trace::default();
    match apply(
        driver,
        interaction,
        audit.as_deref_mut(),
        frame,
        event,
        request,
        &mut trace,
    ) {
        Ok(outcome) => {
            record.result = if outcome_accepted(&outcome) {
                match request.intent {
                    Intent::UndoLast => ENTRY_MESSAGES.undone.to_owned(),
                    _ => ENTRY_MESSAGES.accepted.to_owned(),
                }
            } else {
                refusal_result("flight data refused")
            };
            record.outcome = Some(outcome);
        }
        Err(error) => {
            record.result = refusal_result(&error.reason);
            record.refusal = error.reason;
            record.terminal_failure = error.terminal_failure;
            if !record.terminal_failure && trace.audit_sequence.is_none() {
                if let Some(audit) = audit {
                    let result = EntryResult::Refused(&record.refusal);
                    if let Err(reason) =
                        append_entry(audit, &entry_record(event, request, &trace, result))
                    {
                        record.refusal = format!(
                            "{}; the refusal could not be audited: {reason}",
                            record.refusal
                        );
                    }
                }
            }
        }
    }
    record.preview = trace.preview;
    record.audit_sequence = trace.audit_sequence;
    record
}
