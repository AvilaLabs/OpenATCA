//! Local controller request bridge (shell, B1/B3/C6). UI preflight is followed by a fresh
//! authoritative flight/address/plan/actor check; transport or UI acceptance is not ownership.

use crate::alert_control::AlertControlAudit;
use crate::entry_audit::{append_entry, EntryRecord, EntryResult, Stamp};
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
use oa_flight::{PoSubject, PoTransition, PointOutBook};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Development local actor registry, stable across replay. This is explicit local actor input,
/// not network authentication; no UI request can bootstrap an authoritative owner.
pub const UNITS: [[u8; 8]; 2] = [*b"SECTOR1\0", *b"SECTOR2\0"];

// A7.2: cold offline outcome; at most 256 requests per receipt batch.
#[derive(Clone, PartialEq, Eq)]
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
    /// The ticket of an entry that was admitted and waits for its record: it has neither taken
    /// effect nor been refused, and its result is given by the commit or the refusal that follows
    /// (OA-REG-116).
    pub pending_ticket: Option<u64>,
    /// The records this entry needed and the chain did not take, where none is waited for: a
    /// refusal, or the late refusal of an entry recorded as accepted. The runtime counts them for
    /// the strip (`ENTRY NOT AUDITED n`, OA-AUDIT-018). Not in the text below: the count is on the
    /// frame. A session that defers its records counts them in its table instead.
    pub unrecorded: u32,
}

/// The text of a frame is digested by tests and tools: a dispatch reads as it always did, and
/// shows its ticket only when it has one.
impl std::fmt::Debug for Dispatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = f.debug_struct("Dispatch");
        out.field("input_sequence", &self.input_sequence)
            .field("request", &self.request)
            .field("outcome", &self.outcome)
            .field("refusal", &self.refusal)
            .field("preview", &self.preview)
            .field("result", &self.result)
            .field("audit_sequence", &self.audit_sequence)
            .field("terminal_failure", &self.terminal_failure);
        if let Some(ticket) = self.pending_ticket {
            out.field("pending_ticket", &ticket);
        }
        out.finish()
    }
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
///
/// Each flight row is matched to the first row of `prior` with its address. That row is found by
/// a binary search of the prior rows ordered by (address, position), whose first entry for an
/// address is the first such row of `prior`, so the match is the one a scan of `prior` in order
/// finds, and the result and the generations handed out are those of the scan
/// ([`current_views_scan`], the oracle of the tests).
pub fn current_views(
    prior: &[TargetView],
    flights: &[FlightEvidence],
    next_generation: &mut u32,
    capacity: usize,
) -> Result<Vec<TargetView>, String> {
    let mut by_address = Vec::with_capacity(prior.len());
    let mut out = Vec::with_capacity(capacity);
    current_views_into(
        prior,
        flights,
        next_generation,
        capacity,
        &mut by_address,
        &mut out,
    )?;
    Ok(out)
}

/// [`current_views`] into caller-owned buffers: `out` is emptied and filled with the rows, and
/// `by_address` is the sorted index (emptied first). On a refusal `out` is left empty, so no row of
/// a refused cutoff can be read.
pub fn current_views_into(
    prior: &[TargetView],
    flights: &[FlightEvidence],
    next_generation: &mut u32,
    capacity: usize,
    by_address: &mut Vec<(u32, u32)>,
    out: &mut Vec<TargetView>,
) -> Result<(), String> {
    out.clear();
    by_address.clear();
    let built = build_current_views(prior, flights, next_generation, capacity, by_address, out);
    if built.is_err() {
        out.clear();
    }
    built
}

fn build_current_views(
    prior: &[TargetView],
    flights: &[FlightEvidence],
    next_generation: &mut u32,
    capacity: usize,
    by_address: &mut Vec<(u32, u32)>,
    out: &mut Vec<TargetView>,
) -> Result<(), String> {
    if capacity == 0
        || capacity > ui::MAX_TARGET_VIEWS
        || prior.len() > capacity
        || flights.len() > capacity
    {
        return Err("controller view capacity exceeded; REPORT TO TECHNICIAN".into());
    }
    // (address, position in `prior`), at most `capacity` pairs of 8 bytes, dropped on return.
    for (position, row) in prior.iter().enumerate() {
        by_address.push((
            row.address,
            u32::try_from(position).map_err(|_| "controller view position overflow")?,
        ));
    }
    by_address.sort_unstable();
    let first_with_address = |address: u32| -> Option<&TargetView> {
        let at = by_address.partition_point(|&(a, _)| a < address);
        let &(found, position) = by_address.get(at)?;
        if found == address {
            prior.get(usize::try_from(position).ok()?)
        } else {
            None
        }
    };
    let empty = FlightIdentity {
        gufi: [0; 16],
        aircraft_address: 0,
        centre: [0; 4],
        plan_id: [0; 12],
    };
    for flight in flights {
        let bound = flight.view.as_deref().map(identity);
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
        let previous = first_with_address(flight.address);
        if let Some(previous) = previous.filter(|p| {
            p.identity_claims == claims
                && p.identity_present == row.identity_present
                && p.identity == row.identity
        }) {
            row.generation = previous.generation;
        } else {
            // A generation names a view for as long as a selection holds it, which is minutes; a
            // counter that comes round after 4.29 billion new ones can meet no selection it was
            // handed to, so it goes on from 1 (0 is a row not yet given one).
            *next_generation = next_generation.checked_add(1).unwrap_or(1);
            row.generation = *next_generation;
        }
        out.push(row);
    }
    Ok(())
}

/// [`current_views`] as it was, a scan of the prior rows for each flight: the oracle. Test only.
#[cfg(test)]
pub(crate) fn current_views_scan(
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
        return Err("controller view capacity exceeded; REPORT TO TECHNICIAN".into());
    }
    let empty = FlightIdentity {
        gufi: [0; 16],
        aircraft_address: 0,
        centre: [0; 4],
        plan_id: [0; 12],
    };
    let mut out = Vec::with_capacity(capacity);
    for flight in flights {
        let bound = flight.view.as_deref().map(identity);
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
            // A generation names a view for as long as a selection holds it, which is minutes; a
            // counter that comes round after 4.29 billion new ones can meet no selection it was
            // handed to, so it goes on from 1 (0 is a row not yet given one).
            *next_generation = next_generation.checked_add(1).unwrap_or(1);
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
            "operator queue head missing after enqueue; REPORT TO TECHNICIAN",
        ));
    };
    if head.input_sequence != seq {
        return Err(terminal_failure(
            "operator queue head changed after enqueue; REPORT TO TECHNICIAN",
        ));
    }
    if ui::complete_oldest(interaction, seq, outcome) != InteractionResult::Applied {
        return Err(terminal_failure(
            "operator queue completion invariant failed; REPORT TO TECHNICIAN",
        ));
    }
    if ui::next_intent(interaction).is_some() {
        return Err(terminal_failure(
            "operator queue retained an unexpected command after completion; REPORT TO TECHNICIAN",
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
    /// The clock readings the entry's audit record carries, read by the caller.
    pub stamp: Stamp,
    /// Test fixtures only: take an entry with no chain. Otherwise a session with no chain refuses
    /// the entry (OA-AUDIT-017).
    pub unaudited_ok: bool,
}

/// What one dispatch learned, kept for the entry's result and its audit record.
#[derive(Default)]
struct Trace {
    preview: String,
    prior: Option<Prior>,
    new_value: Option<Prior>,
    audit_sequence: Option<u64>,
    stamp: Stamp,
    pending_ticket: Option<u64>,
    unrecorded: u32,
}

/// Whole milliseconds in a nanosecond receipt time: the cutoff the flight views are read at.
pub(crate) fn millis_of(ns: i64) -> i64 {
    ns.div_euclid(1_000_000)
}

/// Reads both clocks, once, for the outer edge to log and hand to the next cutoff. Dispatch reads
/// no clock; the stamp is an input.
pub fn read_stamp() -> Stamp {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let monotonic_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    Stamp {
        wall_ms,
        monotonic_ns,
    }
}

/// The unit an operator offer named, when the entry has just been refused as stale (the frame, the
/// request or the track it was typed against had moved on). The offer changed nothing: the flight's
/// record still says who owns it.
pub(crate) fn stale_offer(
    interaction: &ui::InteractionState,
    request: OperatorCommand,
) -> Option<[u8; 8]> {
    match request.intent {
        Intent::OfferHandoff(to)
            if ui::command_outcome(interaction) == ui::CommandOutcome::Stale =>
        {
            unit(to).ok()
        }
        _ => None,
    }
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
        // A point-out answer replaces the request of the owner, who made it.
        Intent::ApprovePointOut(_) | Intent::RefusePointOut(_) => {
            Prior::Unit(unit_number(view.owner_unit))
        }
        Intent::CancelPointOut(unit) => Prior::Unit(unit),
        Intent::OfferHandoff(_) | Intent::RequestPointOut(_) | Intent::UndoLast => Prior::None,
    }
}

/// The value `intent` leaves behind.
fn new_value_for(intent: Intent) -> Prior {
    match intent {
        Intent::SetAssignedAltitude(feet) | Intent::SetInterimAltitude(feet) => {
            Prior::Altitude(feet)
        }
        Intent::OfferHandoff(unit)
        | Intent::AcceptHandoff(unit)
        | Intent::TakeHandoff(unit)
        | Intent::RequestPointOut(unit) => Prior::Unit(unit),
        Intent::ClearAssignedAltitude
        | Intent::ClearInterimAltitude
        | Intent::CancelHandoff(_)
        | Intent::ApprovePointOut(_)
        | Intent::RefusePointOut(_)
        | Intent::CancelPointOut(_)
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
        // A point-out is not a field of the flight, so it has no stamp to fingerprint.
        Intent::RequestPointOut(_)
        | Intent::ApprovePointOut(_)
        | Intent::RefusePointOut(_)
        | Intent::CancelPointOut(_)
        | Intent::UndoLast => return 0,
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
        Intent::OfferHandoff(to) | Intent::RequestPointOut(to) | Intent::CancelPointOut(to) => {
            name_text(&unit(to)?)
        }
        Intent::AcceptHandoff(_)
        | Intent::TakeHandoff(_)
        | Intent::ApprovePointOut(_)
        | Intent::RefusePointOut(_) => name_text(&view.owner_unit),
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
        (status, _) => {
            Err(format!("NO FRESH FLIGHT VIEW ({status:?}); REPORT TO TECHNICIAN").to_uppercase())
        }
    }
}

fn reverse_intent(
    record: &UndoRecord,
    view: &SharedFlightView,
    book: &PointOutBook,
) -> Result<Intent, &'static str> {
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
    if is_pointout(record.intent) {
        return reverse_pointout(record, view, book);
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

/// The reverse of a point-out entry. A request is undone by cancelling it, while it is still open;
/// a cancel is undone by asking again, as a cancelled handoff is offered again, and the request
/// then waits its time afresh. An answer is not undone: the book cannot reopen a point-out, and
/// the answering controller is not the one who asked. A request that has been answered, has ended
/// or has expired since, or a cancel followed by another request, has changed since the entry.
fn reverse_pointout(
    record: &UndoRecord,
    view: &SharedFlightView,
    book: &PointOutBook,
) -> Result<Intent, &'static str> {
    let messages = &ENTRY_MESSAGES;
    let subject = PoSubject {
        gufi: view.gufi,
        address: view.address,
        centre: view.centre,
        plan_id: view.plan_id,
    };
    let (Ok(from), Some(to)) = (
        unit(record.actor_unit),
        match record.intent {
            Intent::RequestPointOut(to) | Intent::CancelPointOut(to) => unit(to).ok(),
            _ => None,
        },
    ) else {
        return Err(messages.undo_cannot_restore);
    };
    let open = oa_flight::po_open(book)
        .any(|open| open.subject == subject && open.from == from && open.to == to);
    match (record.intent, open) {
        (Intent::RequestPointOut(to), true) => Ok(Intent::CancelPointOut(to)),
        (Intent::CancelPointOut(to), false) => Ok(Intent::RequestPointOut(to)),
        (Intent::RequestPointOut(_) | Intent::CancelPointOut(_), _) => Err(messages.undo_changed),
        _ => Err(messages.undo_cannot_restore),
    }
}

/// The reverse typed intent for the actor's last accepted entry, or the named reason it cannot be
/// undone. The reverse then goes through the same authority check as any entry.
fn undo_intent(
    interaction: &ui::InteractionState,
    view: &SharedFlightView,
    book: &PointOutBook,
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
    reverse_intent(&record, view, book)
}

const NO_AUTHORITY: &str = "operator unit has no authority for this request";

fn is_pointout(intent: Intent) -> bool {
    matches!(
        intent,
        Intent::RequestPointOut(_)
            | Intent::ApprovePointOut(_)
            | Intent::RefusePointOut(_)
            | Intent::CancelPointOut(_)
    )
}

/// A point-out entry that the book took, held until its audit record is on the chain: the book it
/// leaves. The book in the driver is unchanged until then, so no record means no entry.
struct PointOutPlan {
    book: PointOutBook,
}

/// What an entry that passed the checks will do.
enum Planned {
    Flight(FlightOperation),
    PointOut(Box<PointOutPlan>),
}

/// The point-out entry `intent` of `actor` on the flight of `view`, tried on a copy of `book`.
/// The owner asks, the position asked answers, the owner cancels; the core refuses the rest in
/// its own words.
fn plan_pointout(
    book: &PointOutBook,
    intent: Intent,
    actor_unit: u32,
    actor: [u8; 8],
    view: &SharedFlightView,
    now_ms: i64,
) -> Result<PointOutPlan, String> {
    let subject = PoSubject {
        gufi: view.gufi,
        address: view.address,
        centre: view.centre,
        plan_id: view.plan_id,
    };
    let mut next = book.clone();
    let done: Result<PoTransition, oa_flight::PoRefusal> = match intent {
        Intent::RequestPointOut(to) => {
            // The owner is what authorises a request; a last-known owner is no answer.
            if view.in_doubt(oa_flight::DOUBT_OWNER) {
                return Err("owner in doubt; REPORT TO TECHNICIAN".into());
            }
            if actor != view.owner_unit {
                return Err(NO_AUTHORITY.into());
            }
            let to = unit(to)?;
            oa_flight::po_request_during(&mut next, subject, actor, to, view.handoff_state, now_ms)
        }
        Intent::ApprovePointOut(by) if by == actor_unit => {
            answer_guard(book, &subject, &actor, view)?;
            oa_flight::po_approve(&mut next, &subject, &actor, now_ms)
        }
        Intent::RefusePointOut(by) if by == actor_unit => {
            answer_guard(book, &subject, &actor, view)?;
            oa_flight::po_refuse(&mut next, &subject, &actor, now_ms)
        }
        Intent::CancelPointOut(to) => {
            let to = unit(to)?;
            oa_flight::po_cancel(&mut next, &subject, &actor, &to, now_ms)
        }
        _ => return Err(NO_AUTHORITY.into()),
    };
    done.map_err(|why| why.message().to_owned())?;
    Ok(PointOutPlan { book: next })
}

/// An answer is taken only on what the flight is now: the owner is known, and is the position that
/// asked, and the handoff state is the one it was asked in. A point-out for which that is not so
/// has ended for the sweep that follows, and is answered as one that is not open.
fn answer_guard(
    book: &PointOutBook,
    subject: &PoSubject,
    actor: &[u8; 8],
    view: &SharedFlightView,
) -> Result<(), String> {
    let Some(open) = oa_flight::po_open(book).find(|o| o.subject == *subject && o.to == *actor)
    else {
        return Ok(()); // the core says there is none
    };
    if view.in_doubt(oa_flight::DOUBT_OWNER) {
        return Err("owner in doubt; REPORT TO TECHNICIAN".into());
    }
    if open.from != view.owner_unit || open.handoff != view.handoff_state {
        return Err(oa_flight::PoRefusal::NoneOpen.message().to_owned());
    }
    Ok(())
}

/// The audit record of a point-out that ran out its time: the requesting unit's request, ended.
fn expiry_record(done: &PoTransition, now_ns: i64, stamp: Stamp) -> EntryRecord<'static> {
    let to = unit_number(done.to);
    EntryRecord {
        actor_unit: unit_number(done.from),
        identity: FlightIdentity {
            gufi: done.subject.gufi.to_be_bytes(),
            aircraft_address: done.subject.address,
            centre: done.subject.centre,
            plan_id: done.subject.plan_id,
        },
        intent: Intent::RequestPointOut(to),
        prior: Some(Prior::Unit(to)),
        new_value: Some(Prior::None),
        result: EntryResult::Expired,
        time_ns: u64::try_from(now_ns).unwrap_or(0),
        wall_ms: stamp.wall_ms,
        monotonic_ns: stamp.monotonic_ns,
    }
}

/// The two positions of a point-out that stays open because its end could not be recorded.
pub(crate) type Unrecorded = Vec<([u8; 8], [u8; 8])>;

/// Ends every open point-out that has waited its time at `now_ns`, each one on the audit chain
/// before it leaves the book. A record that cannot be appended leaves that point-out open, the
/// others are still tried, and the next cutoff tries again.
pub(crate) fn expire_pointouts(
    driver: &mut FlightDriver,
    mut audit: Option<&mut AlertControlAudit>,
    mut pending: Option<&mut PendingEntries>,
    now_ns: i64,
    stamp: Stamp,
) {
    let now_ms = millis_of(now_ns);
    let mut kept: Vec<oa_flight::PointOut> = Vec::new();
    loop {
        let book = flight::flight_pointouts(driver);
        let mut next = book.clone();
        let Some(done) = oa_flight::po_next_expired_except(&mut next, now_ms, &kept) else {
            break;
        };
        if let Some(audit) = audit.as_deref_mut() {
            if !end_recorded(
                audit,
                pending.as_deref_mut(),
                &done,
                &expiry_record(&done, now_ns, stamp),
            ) {
                kept.extend(left_open(book, &next));
                continue;
            }
        }
        flight::flight_pointouts_set(driver, next);
    }
}

/// The key of the end of the point-out `done` closes.
fn end_key(done: &PoTransition) -> EndKey {
    (done.subject.gufi, done.subject.address, done.from, done.to)
}

/// Whether the end of a point-out is on the chain, so that it may leave the book now. With the
/// chain deferred an end is queued once and the point-out stays open until the row is flushed,
/// then ends at the next sweep; one record is outstanding per point-out, so retries cannot fill
/// the outbox. Without it the record is appended here. An end whose record cannot be had leaves the
/// point-out open and the next cutoff tries again.
fn end_recorded(
    audit: &mut AlertControlAudit,
    pending: Option<&mut PendingEntries>,
    done: &PoTransition,
    record: &EntryRecord<'_>,
) -> bool {
    let Some(pending) = pending else {
        return append_entry(audit, record).is_ok();
    };
    let key = end_key(done);
    match pending.end_state(key) {
        EndState::Recorded => pending.take_recorded_end(key),
        EndState::Queued => false,
        EndState::None => {
            let _ = record_entry(audit, Some(pending), record, None, Some(key), false);
            false
        }
    }
}

/// The entries of `book` that `next` no longer holds: the one a step just took out.
fn left_open(book: &PointOutBook, next: &PointOutBook) -> Vec<oa_flight::PointOut> {
    oa_flight::po_open(book)
        .filter(|open| !oa_flight::po_open(next).any(|kept| kept == *open))
        .copied()
        .collect()
}

/// Ends every open point-out whose flight is no longer what it was asked about (its owner is not the
/// requester, its handoff state moved, its plan or address is not the same, it holds no view for the
/// centre, or it is gone), each on the audit chain before it leaves the book. A record that cannot
/// be appended leaves that one open, the others are still tried, and the next cutoff tries again;
/// the positions of those left open are returned.
pub(crate) fn end_stale_pointouts(
    driver: &mut FlightDriver,
    mut audit: Option<&mut AlertControlAudit>,
    mut pending: Option<&mut PendingEntries>,
    now_ns: i64,
    stamp: Stamp,
) -> Unrecorded {
    let now_ms = millis_of(now_ns);
    let mut kept: Vec<oa_flight::PointOut> = Vec::new();
    while oa_flight::po_len(flight::flight_pointouts(driver)) > 0 {
        let book = flight::flight_pointouts(driver);
        let mut next = book.clone();
        let grounds: Vec<oa_flight::PoGround> = oa_flight::po_open(&next)
            .filter_map(|open| {
                let ground = |basis, no_view| oa_flight::PoGround {
                    gufi: open.subject.gufi,
                    centre: open.subject.centre,
                    basis,
                    no_view,
                };
                match flight::flight_pointout_ground(driver, &open.subject) {
                    Some((basis, _)) => Some(ground(basis, false)),
                    None => flight::flight_pointout_listed(driver, &open.subject)
                        .then(|| ground(oa_flight::PoBasis::default(), true)),
                }
            })
            .collect();
        let Some((done, why)) = oa_flight::po_next_stale_except(&mut next, now_ms, &grounds, &kept)
        else {
            break;
        };
        if let Some(audit) = audit.as_deref_mut() {
            let mut record = expiry_record(&done, now_ns, stamp);
            record.result = EntryResult::Ended(why.text());
            if !end_recorded(audit, pending.as_deref_mut(), &done, &record) {
                kept.extend(left_open(book, &next));
                continue;
            }
        }
        flight::flight_pointouts_set(driver, next);
    }
    kept.iter().map(|open| (open.from, open.to)).collect()
}

/// The positions of the point-outs that are open only because their end could not be recorded:
/// those the sweep just left (`stale`) and those that have waited their time and are still here.
pub(crate) fn unrecorded_pointouts(
    driver: &FlightDriver,
    mut stale: Unrecorded,
    now_ns: i64,
) -> Unrecorded {
    let now_ms = millis_of(now_ns);
    stale.extend(
        oa_flight::po_open(flight::flight_pointouts(driver))
            .filter(|open| oa_flight::po_due(open, now_ms))
            .map(|open| (open.from, open.to)),
    );
    stale.sort_unstable();
    stale.dedup();
    stale
}

pub(crate) use oa_reference_display::block_marks::PendingPointOut;

/// The open point-outs, for the scope's marks.
///
/// The mark is tied to the flight, not to the address alone: a point-out is drawn only while
/// exactly one claimant of the address it was made on decides it ([`flight::flight_pointout_ground`];
/// a second one would put the mark on a block that may be the other flight) and the flight still has the plan, address, owner and handoff
/// state it was asked in. The sweep that precedes this ends those that no longer fit; the filter here keeps
/// the mark off a point-out whose end could not be appended and so is still open.
pub(crate) fn pending_pointouts(driver: &FlightDriver) -> Vec<PendingPointOut> {
    oa_flight::po_open(flight::flight_pointouts(driver))
        .filter(|open| {
            flight::flight_pointout_ground(driver, &open.subject).is_some_and(
                |(basis, claimants)| {
                    claimants == 1
                        && basis.plan_id == open.subject.plan_id
                        && basis.address == open.subject.address
                        && basis.owner == open.from
                        && basis.handoff == open.handoff
                },
            )
        })
        .map(|open| PendingPointOut {
            address: open.subject.address,
            from: open.from,
            to: open.to,
        })
        .collect()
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
        _ => return Err(NO_AUTHORITY.into()),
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
    EntryRecord {
        actor_unit: request.actor_unit,
        identity: request_key(event, request),
        intent: request.intent,
        prior: trace.prior,
        new_value: trace.new_value,
        result,
        time_ns: u64::try_from(event.receipt_ns).unwrap_or(0),
        wall_ms: trace.stamp.wall_ms,
        monotonic_ns: trace.stamp.monotonic_ns,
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
    cutoff_ms: i64,
) {
    let mut current = Vec::with_capacity(flight::flight_driver_capacity(driver));
    let result = flight::flight_views_for_address(
        driver,
        event.identity.aircraft_address,
        event.centre,
        cutoff_ms,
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

/// The entry chain an entry is audited on: the audit, and the table of entries that wait for their
/// record when the session defers them.
struct EntryChain<'a> {
    audit: Option<&'a mut AlertControlAudit>,
    pending: Option<&'a mut PendingEntries>,
}

/// Why a session with no entry chain refuses a controller entry: nothing can be recorded, so
/// nothing is applied. The other command families refuse in the same words.
pub const NO_ENTRY_CHAIN: &str = "no audit chain for this session";

/// Records what no one waits for: the refusal of an entry, the late refusal of one recorded as
/// accepted, an expired take. A record that cannot be made or queued is counted for the strip, in
/// the table of a session that defers its records and in `unrecorded` otherwise. It is not tried
/// again: put on the chain later it would stand after records that came after it.
pub(crate) fn record_unwaited(
    audit: &mut AlertControlAudit,
    pending: Option<&mut PendingEntries>,
    record: &EntryRecord<'_>,
    unrecorded: &mut u32,
) -> Result<u64, String> {
    match pending {
        Some(pending) => record_entry(audit, Some(&mut *pending), record, None, None, false)
            .inspect_err(|_| pending.note_unrecorded()),
        None => append_entry(audit, record).inspect_err(|_| {
            *unrecorded = unrecorded.saturating_add(1);
        }),
    }
}

fn apply(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    chain: EntryChain<'_>,
    frame: ControllerFrame<'_>,
    event: &NormalizedEvent,
    request: OperatorCommand,
    trace: &mut Trace,
) -> Result<FlightApplyOutcome, DispatchError> {
    let EntryChain {
        mut audit,
        mut pending,
    } = chain;
    let ControllerFrame {
        views,
        observed,
        view_sequence,
        unaudited_ok,
        ..
    } = frame;
    if ui::next_intent(interaction).is_some() {
        return Err(terminal_failure(
            "operator queue was nonempty before dispatch; REPORT TO TECHNICIAN",
        ));
    }
    if !matches!(event.kind, EventKind::Operator(command) if command == request)
        || event.source != crate::input::SourceKind::Flight
    {
        return Err(refusal(
            "operator bridge requires a Flight sourced typed command; REPORT TO TECHNICIAN",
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
            "operator timestamp is invalid, sealed, or loses millisecond precision; REPORT TO TECHNICIAN",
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
            "operator queue head changed immediately after enqueue; REPORT TO TECHNICIAN",
        ));
    }
    if request.view_sequence != view_sequence || view_sequence == 0 {
        return queued_refusal(
            interaction,
            "operator request names a stale or unavailable frame; SELECT again".into(),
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
            "operator track is no longer visible; SELECT another".into(),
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
    let cutoff_ms = millis_of(event.receipt_ns);
    if is_pointout(request.intent) {
        // A point-out that has run out its time is ended, and recorded, before this entry reads
        // the book: at the limit itself it is gone.
        expire_pointouts(
            driver,
            audit.as_deref_mut(),
            pending.as_deref_mut(),
            event.receipt_ns,
            trace.stamp,
        );
    }
    let mut current = Vec::with_capacity(flight::flight_driver_capacity(driver));
    let result = flight::flight_views_for_address(
        driver,
        key.aircraft_address,
        event.centre,
        cutoff_ms,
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
            "operator authoritative view missing after Found; REPORT TO TECHNICIAN",
        ));
    };
    if identity(view) != key {
        return queued_refusal(
            interaction,
            "operator full identity changed after displayed frame; SELECT again".into(),
            true,
        );
    }
    if view.plan_state != oa_flight::ST_ACTIVE && view.plan_state != oa_flight::ST_DEPARTED {
        return queued_refusal(
            interaction,
            "operator flight is not active/departed; REPORT TO TECHNICIAN".into(),
            false,
        );
    }
    trace.preview = entry_preview_for_view(view, request.intent).unwrap_or_default();
    // An undo is the reverse typed intent, held to the same authority as any other entry.
    let effective = if request.intent == Intent::UndoLast {
        let book = flight::flight_pointouts(driver);
        match undo_intent(interaction, view, book, &key, request.actor_unit, time) {
            Ok(reverse) => reverse,
            Err(message) => return queued_refusal(interaction, message.into(), false),
        }
    } else {
        request.intent
    };
    let planned = if is_pointout(effective) {
        match plan_pointout(
            flight::flight_pointouts(driver),
            effective,
            request.actor_unit,
            actor,
            view,
            cutoff_ms,
        ) {
            Ok(plan) => Planned::PointOut(Box::new(plan)),
            Err(reason) => return queued_refusal(interaction, reason, false),
        }
    } else {
        match operation_for(effective, request.actor_unit, actor, view) {
            Ok(operation) => Planned::Flight(operation),
            Err(reason) => return queued_refusal(interaction, reason, false),
        }
    };
    // Recheck both queue identity and command payload before applying authoritative state.
    if ui::next_intent(interaction).is_none_or(|head| {
        head.input_sequence != seq || head.identity != key || head.intent != request.intent
    }) {
        return Err(terminal_failure(
            "operator queued command does not match validated request; REPORT TO TECHNICIAN",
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
            "operator queued prior value was not stored; REPORT TO TECHNICIAN",
        ));
    }
    // With the entry's record deferred, the entry waits for it: it is admitted here, and it takes
    // effect when its record is written (`commit_entry`).
    if let (Some(pending), Some(audit)) = (pending, audit.as_deref_mut()) {
        return admit(
            pending,
            interaction,
            audit,
            Admission {
                event: *event,
                request,
                key,
                effective,
                cutoff_ms,
            },
            trace,
        );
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
    } else if !unaudited_ok {
        return queued_refusal(interaction, NO_ENTRY_CHAIN.into(), false);
    }
    let result = match planned {
        Planned::Flight(operation) => {
            let mut authoritative = *event;
            authoritative.kind = EventKind::Flight(operation);
            flight::flight_apply_event(driver, &authoritative).map_err(|e| {
                terminal_failure(format!("operator flight operation after preflight: {e:?}"))
            })
        }
        Planned::PointOut(plan) => {
            // The flight table is not touched: a point-out changes no owner, handoff or stamp.
            flight::flight_pointouts_set(driver, plan.book);
            Ok(FlightApplyOutcome {
                operation: Some(oa_flight::Outcome::Applied),
                adapter_refusal: None,
                ignored_non_flight_event: false,
            })
        }
    };
    let accepted = result.as_ref().is_ok_and(outcome_accepted);
    if !accepted {
        if let Some(audit) = audit {
            // The flight data refused after the record said accepted: say so on the chain too.
            let late = EntryResult::Refused("FLIGHT DATA REFUSED AFTER RECORD");
            let record = entry_record(event, request, trace, late);
            // Counted for the strip if it is lost; the entry is refused either way.
            let _ = record_unwaited(audit, None, &record, &mut trace.unrecorded);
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
    // An accepted undo spends the record; every other accepted entry leaves its context.
    match (accepted, request.intent) {
        (true, Intent::UndoLast) | (false, _) => {}
        (true, _) => note_entry(driver, interaction, event, request, seq, cutoff_ms),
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
    frame: ControllerFrame<'_>,
    event: &NormalizedEvent,
    request: OperatorCommand,
) -> Dispatch {
    dispatch_audited(driver, interaction, None, None, frame, event, request)
}

/// One controller entry through the bridge. With an audit chain, every entry is recorded on it:
/// an accepted entry before it takes effect, a refused one as soon as it is refused. A record that
/// cannot be appended refuses the entry and leaves the flight as it was.
pub fn dispatch_audited(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    mut audit: Option<&mut AlertControlAudit>,
    mut pending: Option<&mut PendingEntries>,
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
        pending_ticket: None,
        unrecorded: 0,
    };
    // The view and observed rows are per track, not per flight plan: bounded by the display's
    // own view limit, which the largest track capacity of any profile must not exceed.
    if frame.views.len() > ui::MAX_TARGET_VIEWS || frame.observed.len() > ui::MAX_TARGET_VIEWS {
        record.refusal = "operator input budget exceeded".into();
        record.result = refusal_result(&record.refusal);
        return record;
    }
    let mut trace = Trace {
        stamp: frame.stamp,
        ..Trace::default()
    };
    match apply(
        driver,
        interaction,
        EntryChain {
            audit: audit.as_deref_mut(),
            pending: pending.as_deref_mut(),
        },
        frame,
        event,
        request,
        &mut trace,
    ) {
        Ok(_) if trace.pending_ticket.is_some() => {
            record.pending_ticket = trace.pending_ticket;
            record.result = RECORDING_RESULT.to_owned();
        }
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
            // A refusal not yet on the chain is recorded; a terminal failure or an entry already
            // recorded is not.
            if let (false, None, Some(audit)) =
                (record.terminal_failure, trace.audit_sequence, audit)
            {
                let result = EntryResult::Refused(&record.refusal);
                let refused = entry_record(event, request, &trace, result);
                if let Err(reason) =
                    record_unwaited(audit, pending, &refused, &mut trace.unrecorded)
                {
                    record.refusal = format!(
                        "{}; the refusal could not be audited: {reason}",
                        record.refusal
                    );
                }
            }
        }
    }
    record.preview = trace.preview;
    record.audit_sequence = trace.audit_sequence;
    record.unrecorded = trace.unrecorded;
    record
}

/// What the console row says of an entry that was admitted and waits for its record.
pub const RECORDING_RESULT: &str = crate::input_log_file::RECORDING_MARK;

pub use crate::entry_pending::{
    Body, DispatchBody, EndKey, EndState, EntryState, Flushed, Held, HeldCommand, HeldTable,
    PendingEntries, PendingEntry, Subject, ENTRY_RECORD_LIMIT_NS, MAX_OUTBOX, MAX_PENDING_ENTRIES,
};
use crate::entry_pending::{
    Queued, EARLIER_RECORDING, NOT_RECORDED, OUTBOX_FULL, TOO_MANY_RECORDING,
};

/// Puts `record` on the chain now, or queues it when the chain is deferred: `pending` is `Some`.
/// A controller's record that finds the outbox full is refused; one the engine makes by itself is
/// counted as lost and marked as a gap. Returns the record's sequence, which for a queued one is
/// the sequence it takes if every row before it is written.
fn record_entry(
    audit: &mut AlertControlAudit,
    pending: Option<&mut PendingEntries>,
    record: &EntryRecord<'_>,
    ticket: Option<u64>,
    end: Option<EndKey>,
    controller: bool,
) -> Result<u64, String> {
    let Some(pending) = pending else {
        return append_entry(audit, record);
    };
    let event = crate::entry_audit::queued_event(audit, record)?;
    let row = Queued::from_event(&event, ticket, end)?;
    let abs = if controller {
        pending.queue_entry(row)?
    } else {
        pending
            .queue_engine(row)
            .ok_or_else(|| format!("{OUTBOX_FULL}; counted as lost"))?
    };
    Ok(audit
        .checkpoint
        .count
        .saturating_add(abs.saturating_sub(pending.flushed()))
        .saturating_add(1))
}

/// What `apply` knows of the entry as it reaches the point where its record would be written.
struct Admission {
    event: NormalizedEvent,
    request: OperatorCommand,
    key: FlightIdentity,
    effective: Intent,
    cutoff_ms: i64,
}

/// Admits an entry that has passed every check: its record is queued, it leaves the command queue
/// without an outcome, takes a ticket and waits for its record. An entry on a flight that has one
/// waiting is refused, and so is one that finds the table or the outbox full.
fn admit(
    pending: &mut PendingEntries,
    interaction: &mut ui::InteractionState,
    audit: &mut AlertControlAudit,
    admission: Admission,
    trace: &mut Trace,
) -> Result<FlightApplyOutcome, DispatchError> {
    let Admission {
        event,
        request,
        key,
        effective,
        cutoff_ms,
    } = admission;
    let seq = u32::try_from(event.sequence)
        .map_err(|_| refusal("operator input sequence exceeds UI bound"))?;
    if pending.holds(key.aircraft_address) {
        return refuse_queued(interaction, seq, EARLIER_RECORDING, false);
    }
    if pending.is_full() {
        return refuse_queued(interaction, seq, TOO_MANY_RECORDING, false);
    }
    // The entry's record and the refusal that may follow it both need a row.
    if !pending.has_room(2) {
        return refuse_queued(interaction, seq, OUTBOX_FULL, false);
    }
    let Some(head) = ui::next_intent(interaction).filter(|head| head.input_sequence == seq) else {
        return Err(terminal_failure(
            "operator queue head changed before the entry was admitted; REPORT TO TECHNICIAN",
        ));
    };
    let entry_result = if request.intent == Intent::UndoLast {
        EntryResult::Undone
    } else {
        EntryResult::Accepted
    };
    let ticket = pending.next_ticket();
    let record = entry_record(&event, request, trace, entry_result);
    if let Err(reason) = record_entry(
        audit,
        Some(&mut *pending),
        &record,
        Some(ticket),
        None,
        true,
    ) {
        return refuse_queued(interaction, seq, reason, false);
    }
    if ui::detach_oldest(interaction, seq) != InteractionResult::Applied {
        return Err(terminal_failure(
            "operator queue could not release the entry that waits for its record; REPORT TO TECHNICIAN",
        ));
    }
    let record_abs = pending.next_abs().saturating_sub(1);
    let ticket = pending.take_ticket();
    pending.rows.push(PendingEntry {
        ticket,
        state: EntryState::Admitted,
        record_abs,
        body: Body::Dispatch(DispatchBody {
            event,
            request,
            head,
            stamp: trace.stamp,
            preview: trace.preview.clone(),
            new_value: trace.new_value,
            effective,
            cutoff_ms,
        }),
    });
    trace.pending_ticket = Some(ticket);
    Ok(FlightApplyOutcome {
        operation: None,
        adapter_refusal: None,
        ignored_non_flight_event: false,
    })
}

/// The first `records` rows of the outbox are now on the chain (or lost, by the bits of `lost`).
/// Each entry whose record is among them is recorded and waits to take effect; one whose record
/// was not written is refused here, and its refusal is queued. Returns what each came to.
pub(crate) fn flush_records(
    interaction: &mut ui::InteractionState,
    audit: &mut AlertControlAudit,
    pending: &mut PendingEntries,
    records: usize,
    lost: u64,
) -> (Vec<Dispatch>, Vec<(u64, HeldTable)>) {
    let flushed = pending.flush(audit, records, lost);
    let mut done = Vec::new();
    let mut held_refused = Vec::new();
    for row in flushed {
        let Some(ticket) = row.ticket else {
            // No one waits for the row. The end of a point-out is tried again and has its own
            // line; any other that was lost is counted for the strip.
            if row.sequence.is_none() && !row.end {
                pending.note_unrecorded();
            }
            continue;
        };
        pending.unapplied_flushed(ticket, row.sequence);
        // A record of a command that took effect at once: the controller is told only if it was
        // lost.
        if let Some(notice) = pending.take_notice(ticket) {
            if row.sequence.is_none() {
                if notice.end {
                    pending.note_end_lost();
                } else {
                    // The command stands and its record is not on the chain: the controller is told,
                    // and it is counted like any other.
                    pending.note_unrecorded();
                    pending.note_display(ticket, notice.text);
                }
            }
            continue;
        }
        let Some(entry) = pending.entry(ticket) else {
            continue;
        };
        if entry.state != EntryState::Admitted {
            continue;
        }
        match row.sequence {
            Some(sequence) => {
                if let Some(entry) = pending.rows.iter_mut().find(|e| e.ticket == ticket) {
                    entry.state = EntryState::Recorded { sequence };
                }
            }
            None => {
                if let Some(entry) = pending.remove_entry(ticket) {
                    match entry.body {
                        Body::Dispatch(body) => {
                            let dispatch =
                                refuse_entry(interaction, audit, pending, body, NOT_RECORDED);
                            pending.note_display(ticket, dispatch.result.clone());
                            done.push(dispatch);
                        }
                        Body::Held(held) => {
                            held_refused.push((ticket, held.command.table()));
                            // It had a record, which names its aircraft.
                            let text = crate::entry_held::refuse_held(
                                audit,
                                pending,
                                &held,
                                None,
                                NOT_RECORDED,
                            );
                            pending.note_display(ticket, text);
                        }
                    }
                }
            }
        }
    }
    (done, held_refused)
}

/// The entry is refused instead of taking effect: its refusal is queued and nothing changes. An
/// entry refused while its own record is queued or written leaves that record on the chain as
/// "requested": the chain does not say it was applied.
pub(crate) fn refuse_entry(
    interaction: &mut ui::InteractionState,
    audit: &mut AlertControlAudit,
    pending: &mut PendingEntries,
    body: DispatchBody,
    reason: &str,
) -> Dispatch {
    // The refusal is recorded whether or not the entry's own record is on the chain.
    let entry = DispatchEntry {
        state: EntryState::Admitted,
        body,
    };
    let trace = Trace {
        preview: entry.preview.clone(),
        prior: Some(entry.head.prior),
        new_value: entry.new_value,
        audit_sequence: None,
        stamp: entry.stamp,
        pending_ticket: None,
        unrecorded: 0,
    };
    let _ = ui::complete_detached(interaction, entry.head, ui::CommandOutcome::Refused);
    finish_dispatch(
        Some(audit),
        Some(pending),
        &entry,
        trace,
        Err(refusal(reason)),
    )
}

/// The record of an entry's refusal, whose position, action, target and time are those of the
/// entry's own record.
pub(crate) fn refusal_event(
    audit: &AlertControlAudit,
    body: &DispatchBody,
    reason: &str,
) -> Option<oa_audit_core::Event> {
    let trace = Trace {
        stamp: body.stamp,
        ..Trace::default()
    };
    let result = EntryResult::Refused(reason);
    let record = entry_record(&body.event, body.request, &trace, result);
    crate::entry_audit::queued_event(audit, &record).ok()
}

/// A flight-data entry with the state it is in: what `apply_entry` and the refusal work on.
struct DispatchEntry {
    state: EntryState,
    body: DispatchBody,
}

impl std::ops::Deref for DispatchEntry {
    type Target = DispatchBody;
    fn deref(&self) -> &DispatchBody {
        &self.body
    }
}

/// The entry's record is on the chain: it takes effect. The flight is read again, because the
/// frame it was checked against is gone: an entry whose flight changed in the meantime is refused
/// after its record, as one refused by the flight data is.
pub(crate) fn apply_entry(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    audit: &mut AlertControlAudit,
    pending: &mut PendingEntries,
    state: EntryState,
    body: DispatchBody,
) -> Dispatch {
    let entry = DispatchEntry { state, body };
    let sequence = match entry.state {
        EntryState::Recorded { sequence } => Some(sequence),
        EntryState::Admitted => None,
    };
    let mut trace = Trace {
        preview: entry.preview.clone(),
        prior: Some(entry.head.prior),
        new_value: entry.new_value,
        audit_sequence: sequence,
        stamp: entry.stamp,
        pending_ticket: None,
        unrecorded: 0,
    };
    let outcome = apply_tail(driver, interaction, audit, pending, &entry, &mut trace);
    finish_dispatch(Some(audit), Some(pending), &entry, trace, outcome)
}

fn apply_tail(
    driver: &mut FlightDriver,
    interaction: &mut ui::InteractionState,
    audit: &mut AlertControlAudit,
    pending: &mut PendingEntries,
    entry: &DispatchEntry,
    trace: &mut Trace,
) -> Result<FlightApplyOutcome, DispatchError> {
    let (event, request) = (&entry.event, entry.request);
    let key = request_key(event, request);
    let mut current = Vec::with_capacity(flight::flight_driver_capacity(driver));
    let found = flight::flight_views_for_address(
        driver,
        key.aircraft_address,
        event.centre,
        entry.cutoff_ms,
        &mut current,
    );
    let planned = match (found.status, current.first()) {
        (FlightViewStatus::Found, Some(view))
            if current.len() == 1
                && identity(view) == key
                && prior_for(view, entry.effective) == entry.head.prior =>
        {
            let actor = unit(request.actor_unit).map_err(refusal);
            actor.and_then(|actor| {
                if is_pointout(entry.effective) {
                    plan_pointout(
                        flight::flight_pointouts(driver),
                        entry.effective,
                        request.actor_unit,
                        actor,
                        view,
                        entry.cutoff_ms,
                    )
                    .map(|plan| Planned::PointOut(Box::new(plan)))
                    .map_err(refusal)
                } else {
                    operation_for(entry.effective, request.actor_unit, actor, view)
                        .map(Planned::Flight)
                        .map_err(refusal)
                }
            })
        }
        _ => Err(refusal("the flight changed while the entry was recording")),
    };
    let late = |trace: &mut Trace, audit: &mut AlertControlAudit, pending: &mut PendingEntries| {
        let late = EntryResult::Refused("FLIGHT DATA REFUSED AFTER RECORD");
        let record = entry_record(event, request, trace, late);
        // Counted for the strip if it cannot be queued; the entry is refused either way.
        let _ = record_unwaited(audit, Some(pending), &record, &mut trace.unrecorded);
    };
    let result = match planned {
        Ok(Planned::Flight(operation)) => {
            let mut authoritative = *event;
            authoritative.kind = EventKind::Flight(operation);
            authoritative.receipt_ns = entry.cutoff_ms.saturating_mul(1_000_000);
            // As old as it was at its own cutoff: nothing changes for one that did not wait.
            authoritative.source_ns += authoritative.receipt_ns - event.receipt_ns;
            flight::flight_apply_event(driver, &authoritative).map_err(|e| {
                terminal_failure(format!("operator flight operation after record: {e:?}"))
            })
        }
        Ok(Planned::PointOut(plan)) => {
            flight::flight_pointouts_set(driver, plan.book);
            Ok(FlightApplyOutcome {
                operation: Some(oa_flight::Outcome::Applied),
                adapter_refusal: None,
                ignored_non_flight_event: false,
            })
        }
        Err(error) => {
            late(trace, audit, pending);
            let _ = ui::complete_detached(interaction, entry.head, ui::CommandOutcome::Refused);
            return Err(error);
        }
    };
    let accepted = result.as_ref().is_ok_and(outcome_accepted);
    let came = if accepted {
        ui::CommandOutcome::Accepted
    } else {
        late(trace, audit, pending);
        ui::CommandOutcome::Refused
    };
    let _ = ui::complete_detached(interaction, entry.head, came);
    if accepted && request.intent != Intent::UndoLast {
        let seq = u32::try_from(event.sequence).unwrap_or(0);
        note_entry(driver, interaction, event, request, seq, entry.cutoff_ms);
    }
    result
}

/// The `Dispatch` of an entry that took effect or was refused after waiting for its record, built
/// as `dispatch_audited` builds one. A refusal not yet on the chain is queued.
fn finish_dispatch(
    audit: Option<&mut AlertControlAudit>,
    pending: Option<&mut PendingEntries>,
    entry: &DispatchEntry,
    mut trace: Trace,
    outcome: Result<FlightApplyOutcome, DispatchError>,
) -> Dispatch {
    let (event, request) = (&entry.event, entry.request);
    let mut record = Dispatch {
        input_sequence: event.sequence,
        request,
        outcome: None,
        refusal: String::new(),
        preview: String::new(),
        result: String::new(),
        audit_sequence: None,
        terminal_failure: false,
        pending_ticket: None,
        unrecorded: 0,
    };
    match outcome {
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
            let recorded = matches!(entry.state, EntryState::Recorded { .. });
            if let (false, false, Some(audit)) = (record.terminal_failure, recorded, audit) {
                let result = EntryResult::Refused(&record.refusal);
                let refused = entry_record(event, request, &trace, result);
                if let Err(reason) =
                    record_unwaited(audit, pending, &refused, &mut trace.unrecorded)
                {
                    record.refusal = format!(
                        "{}; the refusal could not be audited: {reason}",
                        record.refusal
                    );
                }
            }
        }
    }
    record.preview = trace.preview;
    record.audit_sequence = trace.audit_sequence;
    record.unrecorded = trace.unrecorded;
    record
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;
    use crate::flight::{EffectiveClearance, SharedAltitude};

    const ADDRESS: u32 = 0x00AB_C101;

    struct Lcg(u64);
    impl Lcg {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    fn evidence_row(g: &mut Lcg, address: u32) -> FlightEvidence {
        let mut bound = view();
        bound.gufi = u128::from(g.below(3));
        bound.plan_id[0] = g.below(2) as u8;
        FlightEvidence {
            address,
            claimants: [0usize, 1, 1, 2][g.below(4) as usize],
            view: (g.below(3) != 0).then(|| Box::new(bound)),
            trajectory: None,
            vertical_profile: crate::runtime::NO_VERTICAL_PROFILE,
            vertical_note: crate::runtime::VerticalNote::None,
            refusal: None,
        }
    }

    // REQ: OA-REG-064
    #[test]
    fn a_row_holding_its_view_on_the_heap_prints_and_compares_as_one_holding_it_inline() {
        let mut g = Lcg(7);
        for address in 0..64 {
            let row = evidence_row(&mut g, address);
            // The row as it was before the view was boxed: the value inline.
            let inline = row.view.as_deref().copied();
            assert_eq!(format!("{:?}", row.view), format!("{inline:?}"));
            assert_eq!(row.view.is_some(), inline.is_some());
            let copy = row.clone();
            assert_eq!(copy, row);
            assert_eq!(copy.view.as_deref().copied(), inline);
        }
        assert!(core::mem::size_of::<FlightEvidence>() < 128);
    }

    // REQ: OA-REG-061
    #[test]
    fn current_views_equal_the_scan_of_the_prior_rows_over_generated_frames() {
        let mut g = Lcg(41);
        let (mut reused, mut fresh, mut duplicated) = (0u64, 0u64, 0u64);
        for case in 0..12_000u64 {
            let capacity = 1 + g.below(40) as usize;
            // Addresses from a small pool so rows repeat, and prior rows may repeat an address.
            let pool = 1 + g.below(30) as u32;
            let flights_n = g.below(capacity as u64 + 1) as usize;
            let flights: Vec<FlightEvidence> = (0..flights_n)
                .map(|_| {
                    let a = 0x10_0000 + g.below(u64::from(pool)) as u32;
                    evidence_row(&mut g, a)
                })
                .collect();
            let prior_n = g.below(capacity as u64 + 1) as usize;
            let mut seed_generation = g.below(1_000) as u32;
            let prior_flights: Vec<FlightEvidence> = (0..prior_n)
                .map(|_| {
                    let a = 0x10_0000 + g.below(u64::from(pool)) as u32;
                    evidence_row(&mut g, a)
                })
                .collect();
            let prior =
                current_views_scan(&[], &prior_flights, &mut seed_generation, capacity).unwrap();
            let base_generation = seed_generation;
            if case % 97 == 0 {
                seed_generation = u32::MAX - g.below(4) as u32;
            }
            let (mut a, mut b) = (seed_generation, seed_generation);
            let new = current_views(&prior, &flights, &mut a, capacity);
            let old = current_views_scan(&prior, &flights, &mut b, capacity);
            assert_eq!(new, old, "case {case}");
            assert_eq!(a, b, "generation {case}");
            if let Ok(rows) = &new {
                for row in rows {
                    if row.generation <= base_generation {
                        reused += 1;
                    } else {
                        fresh += 1;
                    }
                }
                let mut seen = std::collections::HashSet::new();
                duplicated += prior.iter().filter(|p| !seen.insert(p.address)).count() as u64;
            }
        }
        assert!(
            reused > 2_000 && fresh > 5_000 && duplicated > 1_000,
            "{reused} {fresh} {duplicated}"
        );
    }

    /// Timing: one `current_views` over 7,000 and 12,000 tracks, scan against search, release.
    /// `cargo test --release -p oa-regional-session --lib timing_of_current_views -- --ignored --nocapture`
    #[test]
    #[ignore = "timing harness, run in release"]
    fn timing_of_current_views_scan_against_search() {
        for n in [1_000usize, 7_000, 12_000] {
            let mut g = Lcg(9);
            let flights: Vec<FlightEvidence> = (0..n)
                .map(|k| evidence_row(&mut g, 0x10_0000 + k as u32))
                .collect();
            let mut next = 0;
            let prior = current_views_scan(&[], &flights, &mut next, n).unwrap();
            let time = |f: &dyn Fn(&mut u32) -> Vec<TargetView>| {
                let mut best = f64::MAX;
                for _ in 0..5 {
                    let mut gen = next;
                    let t = Instant::now();
                    let out = f(&mut gen);
                    best = best.min(t.elapsed().as_secs_f64());
                    assert_eq!(out.len(), n);
                }
                best * 1e3
            };
            let old = time(&|gen| current_views_scan(&prior, &flights, gen, n).unwrap());
            let new = time(&|gen| current_views(&prior, &flights, gen, n).unwrap());
            std::eprintln!("TIMING current_views n={n}: scan {old:.3} ms  search {new:.3} ms");
        }
    }

    // REQ: OA-REG-061
    #[test]
    fn a_flight_takes_the_first_prior_row_of_its_address() {
        let mut g = Lcg(5);
        let mut flight = evidence_row(&mut g, 0x10_0007);
        flight.claimants = 1;
        flight.view = None;
        let row = |generation: u32, claims: u16| TargetView {
            address: 0x10_0007,
            generation,
            identity_claims: claims,
            identity_present: 0,
            reserved: 0,
            identity: FlightIdentity {
                gufi: [0; 16],
                aircraft_address: 0,
                centre: [0; 4],
                plan_id: [0; 12],
            },
        };
        // The first row matches the flight: its generation is kept, the second row is not looked at.
        let mut next = 50;
        let out = current_views(&[row(7, 1), row(9, 1)], &[flight.clone()], &mut next, 4).unwrap();
        assert_eq!((out[0].generation, next), (7, 50));
        // The first row does not match (claims differ): a new generation, whatever the second says.
        let mut next = 50;
        let out = current_views(&[row(7, 2), row(9, 1)], &[flight], &mut next, 4).unwrap();
        assert_eq!((out[0].generation, next), (51, 51));
    }

    fn stamp(ts_ms: i64, avail_ms: i64, msg: u64) -> oa_flight::Stamp {
        oa_flight::Stamp {
            ts_ms,
            avail_ms,
            msg,
        }
    }

    /// An active flight owned by `SECTOR1` and offered to `SECTOR2`, assigned 240, no interim.
    fn view() -> SharedFlightView {
        SharedFlightView {
            gufi: 1,
            address: ADDRESS,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000001",
            plan_state: oa_flight::ST_ACTIVE,
            reserved_after_plan_state: [0; 3],
            plan_stamp: oa_flight::Stamp::default(),
            assigned: SharedAltitude {
                form: oa_flight::ALT_SIMPLE,
                reserved_form: [0; 3],
                a_ft: 24_000,
                b_ft: 0,
            },
            reserved_after_assigned: [0; 4],
            assigned_stamp: stamp(1, 2, 3),
            interim: SharedAltitude {
                form: oa_flight::ALT_NONE,
                reserved_form: [0; 3],
                a_ft: 0,
                b_ft: 0,
            },
            reserved_after_interim: [0; 4],
            interim_stamp: stamp(4, 5, 6),
            effective_clearance: EffectiveClearance {
                kind: oa_flight::ALT_SIMPLE,
                reserved_before_altitude: [0; 3],
                altitude_ft: 24_000,
                supported_as_single_level: true,
                reserved_after_supported: [0; 3],
            },
            callsign: *b"AAL123\0\0",
            departure: [0; 12],
            arrival: [0; 12],
            reserved_before_identity_stamp: [0; 4],
            identity_stamp: oa_flight::Stamp::default(),
            address_stamp: oa_flight::Stamp::default(),
            owner_unit: UNITS[0],
            owner_stamp: oa_flight::Stamp::default(),
            handoff_state: oa_flight::HO_NONE,
            handoff_from: UNITS[0],
            handoff_to: UNITS[1],
            handoff_accepted_by: [0; 8],
            reserved_before_handoff_stamp: [0; 7],
            handoff_stamp: stamp(7, 8, 9),
            doubt: 0,
            reserved_tail: [0; 7],
        }
    }

    fn key() -> FlightIdentity {
        FlightIdentity {
            gufi: [1; 16],
            aircraft_address: ADDRESS,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000001",
        }
    }

    fn record(view: &SharedFlightView, intent: Intent, prior: Prior) -> UndoRecord {
        UndoRecord {
            identity: key(),
            intent,
            prior,
            actor_unit: 1,
            input_sequence: 1,
            time_micros: 0,
            evidence: evidence_for(view, intent),
        }
    }

    // REQ: OA-UI-026
    #[test]
    fn the_cutoff_is_whole_milliseconds() {
        assert_eq!(millis_of(0), 0);
        assert_eq!(millis_of(999_999), 0);
        assert_eq!(millis_of(1_000_000), 1);
        assert_eq!(millis_of(2_500_000_000), 2_500);
    }

    // REQ: OA-UI-026
    #[test]
    fn the_stamp_is_wall_time_and_a_rising_monotonic_count() {
        let first = read_stamp();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let second = read_stamp();
        assert!(first.wall_ms > 1_600_000_000_000, "{}", first.wall_ms);
        assert!(second.wall_ms >= first.wall_ms);
        assert!(
            second.monotonic_ns >= first.monotonic_ns + 1_000_000,
            "{} {}",
            first.monotonic_ns,
            second.monotonic_ns
        );
    }

    // REQ: OA-UI-026
    #[test]
    fn units_are_numbered_from_one_and_unknown_names_are_zero() {
        assert_eq!(unit_number(UNITS[0]), 1);
        assert_eq!(unit_number(UNITS[1]), 2);
        assert_eq!(unit_number(*b"SECTOR3\0"), 0);
        assert_eq!(unit_number([0; 8]), 0);
    }

    // REQ: OA-UI-021
    #[test]
    fn a_name_ends_at_the_first_zero_or_space_and_keeps_only_graphic_bytes() {
        assert_eq!(name_text(b"SECTOR1\0"), "SECTOR1");
        assert_eq!(name_text(b"AB CD\0\0\0"), "AB");
        assert_eq!(name_text(b"AB\0CD EF"), "AB");
        assert_eq!(name_text(b"AB\x01CD\0\0\0"), "ABCD");
        assert_eq!(name_text(&[0; 8]), "");
        assert_eq!(name_text(b" ABC\0\0\0\0"), "");
    }

    // REQ: OA-UI-021
    #[test]
    fn a_flight_with_no_callsign_is_named_by_its_address() {
        let mut named = view();
        assert_eq!(
            entry_preview_for_view(&named, Intent::ClearAssignedAltitude).unwrap(),
            "AAL123 ALT 240 -> NONE"
        );
        named.callsign = [0; 8];
        assert_eq!(
            entry_preview_for_view(&named, Intent::ClearAssignedAltitude).unwrap(),
            "ABC101 ALT 240 -> NONE"
        );
    }

    // REQ: OA-UI-024
    #[test]
    fn the_evidence_is_a_fingerprint_of_the_changed_fields_stamp() {
        let flight = view();
        let altitude = 0xd0aa_6218_672c_f5ab;
        let interim = 0xb6b1_5a18_5877_e1ec;
        let handoff = 0xbf6b_ca18_5d6e_4119;
        assert_eq!(
            evidence_for(&flight, Intent::SetAssignedAltitude(1)),
            altitude
        );
        assert_eq!(
            evidence_for(&flight, Intent::ClearAssignedAltitude),
            altitude
        );
        assert_eq!(
            evidence_for(&flight, Intent::SetInterimAltitude(1)),
            interim
        );
        assert_eq!(evidence_for(&flight, Intent::ClearInterimAltitude), interim);
        for intent in [
            Intent::OfferHandoff(2),
            Intent::AcceptHandoff(2),
            Intent::TakeHandoff(2),
            Intent::CancelHandoff(1),
        ] {
            assert_eq!(evidence_for(&flight, intent), handoff, "{intent:?}");
        }
        assert_eq!(evidence_for(&flight, Intent::UndoLast), 0);
    }

    // REQ: OA-UI-023
    #[test]
    fn the_reverse_of_an_entry_restores_the_prior_value() {
        let flight = view();
        let book = oa_flight::po_new();
        let undo = |intent, prior| reverse_intent(&record(&flight, intent, prior), &flight, &book);
        let set = Intent::SetAssignedAltitude(31_000);
        assert_eq!(
            undo(set, Prior::Altitude(24_000)),
            Ok(Intent::SetAssignedAltitude(24_000))
        );
        assert_eq!(undo(set, Prior::None), Ok(Intent::ClearAssignedAltitude));
        assert_eq!(
            undo(Intent::ClearAssignedAltitude, Prior::Altitude(24_000)),
            Ok(Intent::SetAssignedAltitude(24_000))
        );
        let interim = Intent::SetInterimAltitude(11_000);
        assert_eq!(
            undo(interim, Prior::Altitude(9_000)),
            Ok(Intent::SetInterimAltitude(9_000))
        );
        assert_eq!(undo(interim, Prior::None), Ok(Intent::ClearInterimAltitude));
        assert_eq!(
            undo(Intent::OfferHandoff(2), Prior::None),
            Ok(Intent::CancelHandoff(1))
        );
        // A value in a form this entry cannot restore is never guessed at.
        let cannot = Err(ENTRY_MESSAGES.undo_cannot_restore);
        assert_eq!(undo(set, Prior::Other), cannot);
        assert_eq!(undo(interim, Prior::Other), cannot);
        assert_eq!(undo(Intent::OfferHandoff(2), Prior::Other), cannot);
        assert_eq!(undo(Intent::CancelHandoff(1), Prior::Other), cannot);
        // A cancelled offer is offered again to the unit it named, never to no unit.
        assert_eq!(
            undo(Intent::CancelHandoff(1), Prior::Unit(2)),
            Ok(Intent::OfferHandoff(2))
        );
        assert_eq!(undo(Intent::CancelHandoff(1), Prior::Unit(0)), cannot);
        assert_eq!(undo(Intent::CancelHandoff(1), Prior::None), cannot);
        assert_eq!(undo(Intent::CancelHandoff(1), Prior::Altitude(1)), cannot);
    }

    // REQ: OA-UI-024
    #[test]
    fn a_take_an_accept_an_undo_and_a_changed_field_are_not_reversed() {
        let flight = view();
        for intent in [Intent::AcceptHandoff(2), Intent::TakeHandoff(2)] {
            assert_eq!(
                reverse_intent(
                    &record(&flight, intent, Prior::Unit(1)),
                    &flight,
                    &oa_flight::po_new()
                ),
                Err(ENTRY_MESSAGES.undo_handoff_back)
            );
        }
        assert_eq!(
            reverse_intent(
                &record(&flight, Intent::UndoLast, Prior::None),
                &flight,
                &oa_flight::po_new()
            ),
            Err(ENTRY_MESSAGES.undo_nothing)
        );
        let mut stale = record(
            &flight,
            Intent::SetAssignedAltitude(31_000),
            Prior::Altitude(24_000),
        );
        stale.evidence ^= 1;
        assert_eq!(
            reverse_intent(&stale, &flight, &oa_flight::po_new()),
            Err(ENTRY_MESSAGES.undo_changed)
        );
    }

    // A request is undone by cancelling it while it is open, a cancel by asking again; an answer is
    // not undone, and a point-out that is no longer as the entry left it has changed since.
    // REQ: OA-FLT-068, OA-UI-024
    #[test]
    fn a_point_out_request_and_a_cancel_are_reversed_and_an_answer_is_not() {
        let asked = po_view(ONE, oa_flight::HO_NONE);
        let open = po_book(&asked);
        let empty = oa_flight::po_new();
        let none_prior = Prior::None;
        let request = record(&asked, Intent::RequestPointOut(2), none_prior);
        // Open: the request is cancelled; gone: it has changed since.
        assert_eq!(
            reverse_intent(&request, &asked, &open),
            Ok(Intent::CancelPointOut(2))
        );
        assert_eq!(
            reverse_intent(&request, &asked, &empty),
            Err(ENTRY_MESSAGES.undo_changed)
        );
        // Open to another position than the entry asked, from another position, or for another
        // plan or address, it is not the one the entry made.
        let other_position = record(&asked, Intent::RequestPointOut(1), none_prior);
        assert_eq!(
            reverse_intent(&other_position, &asked, &open),
            Err(ENTRY_MESSAGES.undo_changed)
        );
        let mut from_two = request;
        from_two.actor_unit = 2;
        assert_eq!(
            reverse_intent(&from_two, &asked, &open),
            Err(ENTRY_MESSAGES.undo_changed)
        );
        let mut other_plan = asked;
        other_plan.plan_id = *b"PLAN00000002";
        assert_eq!(
            reverse_intent(&request, &other_plan, &open),
            Err(ENTRY_MESSAGES.undo_changed)
        );
        let mut other_address = asked;
        other_address.address = ADDRESS + 1;
        assert_eq!(
            reverse_intent(&request, &other_address, &open),
            Err(ENTRY_MESSAGES.undo_changed)
        );
        // A cancel is undone by asking again, unless one is open again by then.
        let cancel = record(&asked, Intent::CancelPointOut(2), Prior::Unit(2));
        assert_eq!(
            reverse_intent(&cancel, &asked, &empty),
            Ok(Intent::RequestPointOut(2))
        );
        assert_eq!(
            reverse_intent(&cancel, &asked, &open),
            Err(ENTRY_MESSAGES.undo_changed)
        );
        // An answer is not reversed, open or not; a unit that is none is not guessed at.
        for answer in [Intent::ApprovePointOut(2), Intent::RefusePointOut(2)] {
            let answered = record(&asked, answer, Prior::Unit(1));
            for book in [&open, &empty] {
                assert_eq!(
                    reverse_intent(&answered, &asked, book),
                    Err(ENTRY_MESSAGES.undo_cannot_restore)
                );
            }
        }
        let mut nobody = request;
        nobody.actor_unit = 0;
        assert_eq!(
            reverse_intent(&nobody, &asked, &open),
            Err(ENTRY_MESSAGES.undo_cannot_restore)
        );
        let to_nobody = record(&asked, Intent::RequestPointOut(0), none_prior);
        assert_eq!(
            reverse_intent(&to_nobody, &asked, &open),
            Err(ENTRY_MESSAGES.undo_cannot_restore)
        );
    }

    fn operation(intent: Intent, actor_unit: u32) -> Result<FlightOperation, String> {
        operation_for(intent, actor_unit, unit(actor_unit).unwrap(), &view())
    }

    fn denied() -> Result<FlightOperation, String> {
        Err("operator unit has no authority for this request".into())
    }

    // REQ: OA-UI-023
    #[test]
    fn the_owner_alone_changes_altitudes_and_offers_or_cancels_a_handoff() {
        assert_eq!(
            operation(Intent::SetAssignedAltitude(31_000), 1),
            Ok(FlightOperation::AssignAltitude {
                altitude_ft: 31_000
            })
        );
        assert_eq!(
            operation(Intent::ClearAssignedAltitude, 1),
            Ok(FlightOperation::ClearAssignedAltitude)
        );
        assert_eq!(
            operation(Intent::SetInterimAltitude(11_000), 1),
            Ok(FlightOperation::SetInterimAltitude {
                altitude_ft: Some(11_000)
            })
        );
        assert_eq!(
            operation(Intent::ClearInterimAltitude, 1),
            Ok(FlightOperation::SetInterimAltitude { altitude_ft: None })
        );
        assert_eq!(
            operation(Intent::OfferHandoff(2), 1),
            Ok(FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: UNITS[1],
            })
        );
        assert_eq!(
            operation(Intent::CancelHandoff(1), 1),
            Ok(FlightOperation::Handoff {
                operation: HandoffOperation::Fail,
                unit: UNITS[0],
            })
        );
        // Not the owner: refused for every one of them.
        for intent in [
            Intent::SetAssignedAltitude(31_000),
            Intent::ClearAssignedAltitude,
            Intent::SetInterimAltitude(11_000),
            Intent::ClearInterimAltitude,
            Intent::OfferHandoff(1),
            Intent::CancelHandoff(2),
        ] {
            assert_eq!(operation(intent, 2), denied(), "{intent:?}");
        }
        // The owner offering to itself, or cancelling for another unit, is refused.
        assert_eq!(operation(Intent::OfferHandoff(1), 1), denied());
        assert_eq!(operation(Intent::CancelHandoff(2), 1), denied());
        assert_eq!(
            operation(Intent::OfferHandoff(9), 1),
            Err("unknown local controller unit".to_owned())
        );
    }

    // REQ: OA-UI-022
    #[test]
    fn only_the_offered_unit_accepts_or_takes_and_only_as_itself() {
        let handoff = |operation| {
            Ok(FlightOperation::Handoff {
                operation,
                unit: UNITS[1],
            })
        };
        assert_eq!(
            operation(Intent::AcceptHandoff(2), 2),
            handoff(HandoffOperation::Accept)
        );
        assert_eq!(
            operation(Intent::TakeHandoff(2), 2),
            handoff(HandoffOperation::Take)
        );
        for intent in [Intent::AcceptHandoff, Intent::TakeHandoff] {
            // Naming itself, but not the offered unit.
            assert_eq!(operation(intent(1), 1), denied());
            // The offered unit, naming another unit.
            assert_eq!(operation(intent(1), 2), denied());
            // Another unit, naming the offered one.
            assert_eq!(operation(intent(2), 1), denied());
        }
        assert_eq!(operation(Intent::UndoLast, 1), denied());
    }

    // REQ: OA-UI-026
    #[test]
    fn an_outcome_is_accepted_when_the_flight_data_applied_or_restated_it() {
        let outcome = |operation, adapter_refusal| FlightApplyOutcome {
            operation,
            adapter_refusal,
            ignored_non_flight_event: false,
        };
        let refusal = Some(crate::flight::AdapterRefusal::OfferRequiresCurrentOwner);
        assert!(outcome_accepted(&outcome(
            Some(oa_flight::Outcome::Applied),
            None
        )));
        assert!(outcome_accepted(&outcome(
            Some(oa_flight::Outcome::Unchanged),
            None
        )));
        assert!(!outcome_accepted(&outcome(
            Some(oa_flight::Outcome::Refused(1)),
            None
        )));
        assert!(!outcome_accepted(&outcome(None, None)));
        assert!(!outcome_accepted(&outcome(
            Some(oa_flight::Outcome::Applied),
            refusal
        )));
        assert!(!outcome_accepted(&outcome(None, refusal)));
    }

    const ONE: [u8; 8] = *b"SECTOR1\0";
    const TWO: [u8; 8] = *b"SECTOR2\0";

    fn po_view(owner: [u8; 8], handoff: u8) -> SharedFlightView {
        let mut v = view();
        v.owner_unit = owner;
        v.handoff_state = handoff;
        v
    }

    fn po_book(view: &SharedFlightView) -> PointOutBook {
        let mut book = oa_flight::po_new();
        let subject = PoSubject {
            gufi: view.gufi,
            address: view.address,
            centre: view.centre,
            plan_id: view.plan_id,
        };
        oa_flight::po_request_during(&mut book, subject, ONE, TWO, view.handoff_state, 1_000)
            .unwrap();
        book
    }

    // An answer is taken only on what the flight is now. Each case changes one thing of the flight
    // from what the point-out was asked about, and the answer, an approval or a refusal, is
    // refused in the words of a point-out that is not open; the control is taken.
    // REQ: OA-FLT-071
    #[test]
    fn an_answer_is_refused_when_the_owner_handoff_plan_or_address_is_not_what_it_was_asked() {
        let asked = po_view(ONE, oa_flight::HO_NONE);
        let book = po_book(&asked);
        let none_open = oa_flight::PoRefusal::NoneOpen.message();
        let mut other_plan = asked;
        other_plan.plan_id = *b"PLAN00000002";
        let mut other_address = asked;
        other_address.address = ADDRESS + 1;
        let changed = [
            ("owner", po_view(TWO, oa_flight::HO_NONE)),
            ("handoff", po_view(ONE, oa_flight::HO_OFFERED)),
            ("plan", other_plan),
            ("address", other_address),
        ];
        for intent in [Intent::ApprovePointOut(2), Intent::RefusePointOut(2)] {
            let taken = plan_pointout(&book, intent, 2, TWO, &asked, 2_000);
            assert!(taken.is_ok(), "{intent:?} on the flight as asked");
            for (what, now) in &changed {
                let refused = plan_pointout(&book, intent, 2, TWO, now, 2_000).err();
                assert_eq!(refused.as_deref(), Some(none_open), "{intent:?} {what}");
            }
            let mut doubt = asked;
            doubt.doubt = oa_flight::DOUBT_OWNER;
            let refused = plan_pointout(&book, intent, 2, TWO, &doubt, 2_000).err();
            assert_eq!(
                refused.as_deref(),
                Some("owner in doubt; REPORT TO TECHNICIAN"),
                "{intent:?}"
            );
        }
    }
}

#[cfg(test)]
#[path = "commands_pending_tests.rs"]
mod pending_tests;
