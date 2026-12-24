//! Controller interaction state (**core**, B1/B2): operator selection and a bounded queue of
//! typed intents. This module does not change a flight or call the flight subsystem. The caller
//! supplies the current target view on every operation, so stale or ambiguous evidence is refused.

use crate::core::font::{text_block_bounds_px, text_width_units, TextBounds, CAP_HEIGHT};
use crate::core::list::{push_text, DisplayError, DisplayList, ALIGN_LEFT};
use crate::core::palette;
use crate::core::profile::follow_size;
use crate::core::project::Projection;
use crate::core::text::{text_new, text_push_dec, text_push_hex, text_push_str, text_str};

mod state;
pub use state::{interaction_decode, interaction_encode};

/// Maximum current target rows inspected by one interaction operation (C7). Sizing: one row per
/// track, so it must reach the largest offline track capacity (12,288, 1.23 times the 10,000
/// simultaneous tracks of CAP gate J1c). One operation scans the rows once (`locate`): at the
/// limit that is 12,288 comparisons over 48-byte rows (590 KB); the scale test runs the whole
/// controller-view build over this many tracks every frame.
pub const MAX_TARGET_VIEWS: usize = 12_288;
/// Number of intents the display can hold before the caller drains them (C2).
pub const COMMAND_CAPACITY: usize = 32;
/// Layer above the legend and traffic, below the safety banner.
pub const LAYER_INTERACTION: u8 = 13;
const TEXT_SIZE: u8 = 12;
const TEXT_MARGIN_PX: i64 = 8;
const TEXT_TOP_PAD_PX: i64 = 8;
const TEXT_PITCH_PX: i64 = 14;
const BOTTOM_NOTICE_RESERVE_PX: i64 = 42;
const MAX_OCCLUDER_RECTANGLES: usize = 4096;

/// Full flight identity supplied by the regional runner (E7). `gufi` is in network byte order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct FlightIdentity {
    pub gufi: [u8; 16],
    pub aircraft_address: u32,
    pub centre: [u8; 4],
    pub plan_id: [u8; 12],
}
const _: () = assert!(core::mem::size_of::<FlightIdentity>() == 36);

/// One row in the current regional-runner view. `identity_claims` is the count of flight records
/// claiming this full address in the current frame; values above one are an explicit ambiguity.
// A3 exception: this small plain row is a caller-owned read-only boundary view, capped at 4,096
// rows per operation. InteractionState retains no view rows; its owned hot queue is SoA below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct TargetView {
    pub address: u32,
    pub generation: u32,
    pub identity_claims: u16,
    /// 0 means the runner has no bound flight identity; 1 means `identity` is supplied.
    pub identity_present: u8,
    /// Must be zero, reserved for a future version.
    pub reserved: u8,
    pub identity: FlightIdentity,
}
const _: () = assert!(core::mem::size_of::<TargetView>() == 48);

/// Selection is either a display-only track or one positively bound full flight identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SelectionKind {
    None = 0,
    RawTrack = 1,
    BoundFlight = 2,
}

/// Typed operator request; it is preserved verbatim in the queue for the approved flight bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, u8)]
pub enum Intent {
    SetAssignedAltitude(i32),
    ClearAssignedAltitude,
    SetInterimAltitude(i32),
    ClearInterimAltitude,
    OfferHandoff(u32),
    AcceptHandoff(u32),
    TakeHandoff(u32),
    CancelHandoff(u32),
    /// Ask the named unit to point-out acceptance of the flight (the owner's request).
    RequestPointOut(u32),
    /// The named unit, the actor's own, approves the open point-out to it.
    ApprovePointOut(u32),
    /// The named unit, the actor's own, refuses the open point-out to it.
    RefusePointOut(u32),
    /// The owner cancels its open point-out to the named unit.
    CancelPointOut(u32),
    /// Reverse the actor's last accepted entry (LS-603); the bridge builds the reverse request.
    UndoLast,
}
const _: () = assert!(core::mem::size_of::<Intent>() == 8);

/// The value an entry replaced, captured by the bridge from the flight view just before the entry
/// is applied. `None` means the field held nothing; `Other` is a form no typed intent can restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, u8)]
pub enum Prior {
    None,
    Altitude(i32),
    Unit(u32),
    Other,
}
const _: () = assert!(core::mem::size_of::<Prior>() == 8);

/// Window in which a pending take (forced handoff) can be confirmed by a second entry.
pub const TAKE_CONFIRM_MICROS: u64 = 5_000_000;
/// Window in which the actor's last accepted entry can be undone.
pub const UNDO_WINDOW_MICROS: u64 = 10_000_000;

// moves to core/messages.rs with the status message build
/// Result and refusal strings an entry can show on the console row (STATUS_MESSAGES_SPEC point 4).
pub struct EntryMessages {
    pub accepted: &'static str,
    pub refused_prefix: &'static str,
    pub take_pending: &'static str,
    pub take_expired: &'static str,
    pub undo_nothing: &'static str,
    pub undo_not_yours: &'static str,
    pub undo_too_late: &'static str,
    pub undo_handoff_back: &'static str,
    pub undo_changed: &'static str,
    pub undo_cannot_restore: &'static str,
    pub undone: &'static str,
    pub not_sendable_prefix: &'static str,
    pub principal_unauthenticated: &'static str,
}

// moves to core/messages.rs with the status message build
pub const ENTRY_MESSAGES: EntryMessages = EntryMessages {
    accepted: "ACCEPTED",
    refused_prefix: "REFUSED: ",
    take_pending: "TAKE PENDING: ENTER TO CONFIRM",
    take_expired: "TAKE EXPIRED: ENTER THE TAKE AGAIN",
    undo_nothing: "UNDO REFUSED: NOTHING TO UNDO",
    undo_not_yours: "UNDO REFUSED: NOT YOUR ENTRY - ENTER A NEW ONE",
    undo_too_late: "UNDO REFUSED: TOO LATE - ENTER A NEW ONE",
    undo_handoff_back: "UNDO REFUSED: HANDOFF BACK INSTEAD",
    undo_changed: "UNDO REFUSED: CHANGED SINCE - ENTER A NEW ONE",
    undo_cannot_restore: "UNDO REFUSED: CANNOT RESTORE - ENTER A NEW ONE",
    undone: "UNDONE",
    not_sendable_prefix: "NOT SENDABLE: ",
    principal_unauthenticated: "PRINCIPAL UNAUTHENTICATED",
};

/// Named operator and evidence failures. Rejections are returned synchronously and retained in
/// the status shown for the selected target (E5/E6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Refusal {
    NoSelection = 1,
    RawTrackOnly = 2,
    ViewTooLarge = 3,
    StaleView = 4,
    TrackMissing = 5,
    DuplicateAddress = 6,
    IdentityAmbiguous = 7,
    IdentityMismatch = 8,
    StaleGeneration = 9,
    BackwardsSequence = 10,
    QueueFull = 11,
    CommandSequenceMismatch = 12,
    MalformedView = 13,
    NoPendingCommand = 14,
    InvalidAddress = 15,
    BackwardsSourceTime = 16,
}

/// Result of selection or enqueue; refusals are data, not hidden errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionResult {
    Applied,
    Refused(Refusal),
}

/// Outcome recorded after a dequeued intent is handled by the flight bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CommandOutcome {
    None = 0,
    Pending = 1,
    Accepted = 2,
    Refused = 3,
    Stale = 4,
}

/// Queue row returned to the flight bridge. Plain data; identity and source evidence are captured
/// at enqueue, so later address reuse can never retarget it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct QueuedIntent {
    pub identity: FlightIdentity,
    pub source_view_sequence: u32,
    pub input_sequence: u32,
    pub target_generation: u32,
    /// Issue-time monotonic timestamp supplied by the regional runner (microseconds).
    pub source_time_micros: u64,
    pub intent: Intent,
    /// The value this entry replaces; `Prior::None` until the bridge captures it.
    pub prior: Prior,
}
const _: () = assert!(core::mem::size_of::<QueuedIntent>() == 72);

/// The actor's last accepted entry, kept so `UndoLast` can reverse it (LS-603). `evidence` is the
/// bridge's fingerprint of the changed field after the entry; a later change to the field alters it.
// A3 exception: one plain row, owned by InteractionState, never in a per-track array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct UndoRecord {
    pub identity: FlightIdentity,
    pub intent: Intent,
    pub prior: Prior,
    pub actor_unit: u32,
    pub input_sequence: u32,
    /// Issue-time monotonic timestamp of the entry (microseconds).
    pub time_micros: u64,
    pub evidence: u64,
}
const _: () = assert!(core::mem::size_of::<UndoRecord>() == 80);

/// A take waiting for its confirming second entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PendingTake {
    pub identity: FlightIdentity,
    pub generation: u32,
    pub unit: u32,
    pub since_micros: u64,
}
const _: () = assert!(core::mem::size_of::<PendingTake>() == 56);

/// What the confirming entry of a take found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeConfirm {
    Confirmed(PendingTake),
    /// The take waited out its window; it was dropped and is returned for the record.
    Expired(PendingTake),
    NoPending,
}

/// Fixed controller interaction state. The queue is 32 rows (small enough that fixed-array SoA
/// columns are clear and bounded); each column's exact per-row size is asserted at definition.
#[derive(Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct InteractionState {
    selected_address: u32,
    selected_generation: u32,
    selected_view_sequence: u32,
    selected_identity: Option<FlightIdentity>,
    selection_kind: SelectionKind,
    /// An accepted handoff acceptance leaves the undo record as it stood (a training session). It
    /// sits in the padding before the next column.
    accept_keeps_undo: bool,
    last_view_sequence: u32,
    has_view_sequence: bool,
    last_input_sequence: u32,
    has_input_sequence: bool,
    last_source_time_micros: u64,
    last_outcome: CommandOutcome,
    last_refusal: u8,
    last_completed_sequence: u32,
    queue_identity: [FlightIdentity; COMMAND_CAPACITY],
    queue_view_sequence: [u32; COMMAND_CAPACITY],
    queue_input_sequence: [u32; COMMAND_CAPACITY],
    queue_generation: [u32; COMMAND_CAPACITY],
    queue_time_micros: [u64; COMMAND_CAPACITY],
    queue_intent: [Intent; COMMAND_CAPACITY],
    queue_prior: [Prior; COMMAND_CAPACITY],
    queue_len: u8,
    undo: Option<UndoRecord>,
    take: Option<PendingTake>,
}
// A7.1: 2,544 bytes: the accepted-command clock anchor for monotonic timestamp evidence (2,144),
// the 32-row prior-value column (256), the last accepted entry for undo (80) and a pending take (64).
const _: () = assert!(core::mem::size_of::<InteractionState>() == 2544);
const _: () =
    assert!(core::mem::size_of::<[FlightIdentity; COMMAND_CAPACITY]>() == 36 * COMMAND_CAPACITY);
const _: () = assert!(core::mem::size_of::<[Intent; COMMAND_CAPACITY]>() == 8 * COMMAND_CAPACITY);
const _: () = assert!(core::mem::size_of::<[Prior; COMMAND_CAPACITY]>() == 8 * COMMAND_CAPACITY);

/// Empty operator state. Construction is fixed-size and performs no allocation.
pub const fn interaction_new() -> InteractionState {
    InteractionState {
        selected_address: 0,
        selected_generation: 0,
        selected_view_sequence: 0,
        selected_identity: None,
        selection_kind: SelectionKind::None,
        last_view_sequence: 0,
        has_view_sequence: false,
        last_input_sequence: 0,
        has_input_sequence: false,
        last_source_time_micros: 0,
        last_outcome: CommandOutcome::None,
        last_refusal: 0,
        last_completed_sequence: 0,
        queue_identity: [FlightIdentity {
            gufi: [0; 16],
            aircraft_address: 0,
            centre: [0; 4],
            plan_id: [0; 12],
        }; COMMAND_CAPACITY],
        queue_view_sequence: [0; COMMAND_CAPACITY],
        queue_input_sequence: [0; COMMAND_CAPACITY],
        queue_generation: [0; COMMAND_CAPACITY],
        queue_time_micros: [0; COMMAND_CAPACITY],
        queue_intent: [Intent::ClearAssignedAltitude; COMMAND_CAPACITY],
        queue_prior: [Prior::None; COMMAND_CAPACITY],
        queue_len: 0,
        undo: None,
        accept_keeps_undo: false,
        take: None,
    }
}

/// Selection kind; `None` means no target is selected.
pub fn selection_kind(state: &InteractionState) -> SelectionKind {
    state.selection_kind
}

/// Selected address, when any.
pub fn selected_address(state: &InteractionState) -> Option<u32> {
    if state.selection_kind == SelectionKind::None {
        None
    } else {
        Some(state.selected_address)
    }
}

/// Selected full identity, only for a bound flight.
pub fn selected_identity(state: &InteractionState) -> Option<FlightIdentity> {
    state.selected_identity
}

/// Number of pending commands.
pub fn pending_count(state: &InteractionState) -> usize {
    usize::from(state.queue_len)
}

/// Current pending/refusal status for the presentation overlay.
pub fn command_outcome(state: &InteractionState) -> CommandOutcome {
    state.last_outcome
}

/// Input sequence of the most recently completed command, or zero before any completion.
pub fn last_completed_sequence(state: &InteractionState) -> u32 {
    state.last_completed_sequence
}

/// Last refusal reason, if an operation was refused.
pub fn last_refusal(state: &InteractionState) -> Option<Refusal> {
    match state.last_refusal {
        1 => Some(Refusal::NoSelection),
        2 => Some(Refusal::RawTrackOnly),
        3 => Some(Refusal::ViewTooLarge),
        4 => Some(Refusal::StaleView),
        5 => Some(Refusal::TrackMissing),
        6 => Some(Refusal::DuplicateAddress),
        7 => Some(Refusal::IdentityAmbiguous),
        8 => Some(Refusal::IdentityMismatch),
        9 => Some(Refusal::StaleGeneration),
        10 => Some(Refusal::BackwardsSequence),
        11 => Some(Refusal::QueueFull),
        12 => Some(Refusal::CommandSequenceMismatch),
        13 => Some(Refusal::MalformedView),
        14 => Some(Refusal::NoPendingCommand),
        15 => Some(Refusal::InvalidAddress),
        16 => Some(Refusal::BackwardsSourceTime),
        _ => None,
    }
}

fn refuse(state: &mut InteractionState, reason: Refusal) -> InteractionResult {
    state.last_refusal = reason as u8;
    state.last_outcome = CommandOutcome::Refused;
    InteractionResult::Refused(reason)
}

fn locate(views: &[TargetView], address: u32) -> Result<(usize, TargetView), Refusal> {
    if views.len() > MAX_TARGET_VIEWS {
        return Err(Refusal::ViewTooLarge);
    }
    let mut found = None;
    for (i, view) in views.iter().enumerate() {
        if view.reserved != 0 || view.identity_present > 1 {
            return Err(Refusal::MalformedView);
        }
        if view.address == 0 {
            return Err(Refusal::InvalidAddress);
        }
        if view.address == address {
            if found.is_some() {
                return Err(Refusal::DuplicateAddress);
            }
            found = Some((i, *view));
        }
    }
    found.ok_or(Refusal::TrackMissing)
}

fn check_view_sequence(state: &InteractionState, view_sequence: u32) -> Result<(), Refusal> {
    if view_sequence == 0 || (state.has_view_sequence && view_sequence < state.last_view_sequence) {
        Err(Refusal::StaleView)
    } else {
        Ok(())
    }
}

/// Select one currently visible address. With `identity=None`, the result is raw-track-only.
/// Binding requires one unambiguous matching full identity and generation.
pub fn select_target(
    state: &mut InteractionState,
    views: &[TargetView],
    view_sequence: u32,
    address: u32,
    expected_generation: u32,
    identity: Option<FlightIdentity>,
) -> InteractionResult {
    if address == 0 {
        return refuse(state, Refusal::InvalidAddress);
    }
    if let Err(reason) = check_view_sequence(state, view_sequence) {
        return refuse(state, reason);
    }
    let (_, view) = match locate(views, address) {
        Ok(found) => found,
        Err(reason) => return refuse(state, reason),
    };
    if view.generation != expected_generation {
        return refuse(state, Refusal::StaleGeneration);
    }
    if let Some(key) = identity {
        if key.aircraft_address != address || view.identity_present != 1 || view.identity != key {
            return refuse(state, Refusal::IdentityMismatch);
        }
        if view.identity_claims != 1 {
            return refuse(state, Refusal::IdentityAmbiguous);
        }
        state.selected_identity = Some(key);
        state.selection_kind = SelectionKind::BoundFlight;
    } else {
        state.selected_identity = None;
        state.selection_kind = SelectionKind::RawTrack;
    }
    state.selected_address = address;
    state.selected_generation = expected_generation;
    state.selected_view_sequence = view_sequence;
    state.last_view_sequence = view_sequence;
    state.has_view_sequence = true;
    state.last_refusal = 0;
    state.last_outcome = CommandOutcome::None;
    InteractionResult::Applied
}

/// Clear operator selection. Pending commands retain their captured key and are unaffected.
pub fn clear_selection(state: &mut InteractionState) {
    state.selection_kind = SelectionKind::None;
    state.selected_identity = None;
}

/// Queue one command for the selected, still-present bound flight. Input sequences strictly
/// increase across accepted commands; a refusal does not consume the sequence, so a caller may
/// retry that request after correcting stale evidence or draining the queue. Accepted issue times
/// are nondecreasing; timestamps are caller-supplied audit evidence, not authority. Every view
/// inspection is capped by MAX_TARGET_VIEWS before its loop (C7).
pub fn enqueue_intent(
    state: &mut InteractionState,
    views: &[TargetView],
    view_sequence: u32,
    input_sequence: u32,
    source_time_micros: u64,
    intent: Intent,
) -> InteractionResult {
    if state.selection_kind == SelectionKind::None {
        return refuse(state, Refusal::NoSelection);
    }
    if state.selection_kind != SelectionKind::BoundFlight {
        return refuse(state, Refusal::RawTrackOnly);
    }
    if state.has_input_sequence && input_sequence <= state.last_input_sequence {
        return refuse(state, Refusal::BackwardsSequence);
    }
    if state.has_input_sequence && source_time_micros < state.last_source_time_micros {
        return refuse(state, Refusal::BackwardsSourceTime);
    }
    if let Err(reason) = check_view_sequence(state, view_sequence) {
        return refuse(state, reason);
    }
    if view_sequence < state.selected_view_sequence {
        return refuse(state, Refusal::StaleView);
    }
    let identity = match state.selected_identity {
        Some(key) => key,
        None => return refuse(state, Refusal::RawTrackOnly),
    };
    let (_, view) = match locate(views, state.selected_address) {
        Ok(found) => found,
        Err(reason) => return refuse(state, reason),
    };
    if view.generation != state.selected_generation {
        return refuse(state, Refusal::StaleGeneration);
    }
    if view.identity_claims != 1 {
        return refuse(state, Refusal::IdentityAmbiguous);
    }
    if view.identity_present != 1 || view.identity != identity {
        return refuse(state, Refusal::IdentityMismatch);
    }
    if usize::from(state.queue_len) >= COMMAND_CAPACITY {
        return refuse(state, Refusal::QueueFull);
    }
    let slot = usize::from(state.queue_len);
    let Some(identity_slot) = state.queue_identity.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    let Some(view_slot) = state.queue_view_sequence.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    let Some(input_slot) = state.queue_input_sequence.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    let Some(generation_slot) = state.queue_generation.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    let Some(time_slot) = state.queue_time_micros.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    let Some(intent_slot) = state.queue_intent.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    let Some(prior_slot) = state.queue_prior.get_mut(slot) else {
        return InteractionResult::Refused(Refusal::QueueFull);
    };
    *identity_slot = identity;
    *view_slot = view_sequence;
    *input_slot = input_sequence;
    *generation_slot = view.generation;
    *time_slot = source_time_micros;
    *intent_slot = intent;
    *prior_slot = Prior::None;
    state.queue_len += 1;
    state.last_input_sequence = input_sequence;
    state.has_input_sequence = true;
    state.last_source_time_micros = source_time_micros;
    state.last_view_sequence = view_sequence;
    state.has_view_sequence = true;
    state.last_refusal = 0;
    state.last_outcome = CommandOutcome::Pending;
    InteractionResult::Applied
}

/// Copy the oldest pending command to the bridge without removing it.
pub fn next_intent(state: &InteractionState) -> Option<QueuedIntent> {
    Some(QueuedIntent {
        identity: *state.queue_identity.first()?,
        source_view_sequence: *state.queue_view_sequence.first()?,
        input_sequence: *state.queue_input_sequence.first()?,
        target_generation: *state.queue_generation.first()?,
        source_time_micros: *state.queue_time_micros.first()?,
        intent: *state.queue_intent.first()?,
        prior: *state.queue_prior.first()?,
    })
    .filter(|_| state.queue_len > 0)
}

/// Complete the oldest command after the flight bridge has accepted, refused, or found it stale.
/// Removing the head shifts at most 31 rows, a fixed C7 bound.
pub fn complete_oldest(
    state: &mut InteractionState,
    input_sequence: u32,
    outcome: CommandOutcome,
) -> InteractionResult {
    if state.queue_len == 0 || outcome == CommandOutcome::None || outcome == CommandOutcome::Pending
    {
        return refuse(state, Refusal::NoPendingCommand);
    }
    if state.queue_input_sequence.first().copied() != Some(input_sequence) {
        return refuse(state, Refusal::CommandSequenceMismatch);
    }
    let n = usize::from(state.queue_len);
    let completed = state.queue_input_sequence.first().copied().unwrap_or(0);
    if outcome == CommandOutcome::Accepted {
        if let Some(head) = next_intent(state).filter(|head| spends_undo(state, head.intent)) {
            // An accepted undo spends the record: an entry is undone once.
            state.undo = (head.intent != Intent::UndoLast).then_some(UndoRecord {
                identity: head.identity,
                intent: head.intent,
                prior: head.prior,
                actor_unit: 0,
                input_sequence: head.input_sequence,
                time_micros: head.source_time_micros,
                evidence: 0,
            });
        }
    }
    state.queue_identity.copy_within(1..n, 0);
    state.queue_view_sequence.copy_within(1..n, 0);
    state.queue_input_sequence.copy_within(1..n, 0);
    state.queue_generation.copy_within(1..n, 0);
    state.queue_time_micros.copy_within(1..n, 0);
    state.queue_intent.copy_within(1..n, 0);
    state.queue_prior.copy_within(1..n, 0);
    state.queue_len -= 1;
    state.last_completed_sequence = completed;
    state.last_outcome = outcome;
    state.last_refusal = 0;
    InteractionResult::Applied
}

/// Whether an accepted `intent` replaces the undo record.
fn spends_undo(state: &InteractionState, intent: Intent) -> bool {
    !(state.accept_keeps_undo && matches!(intent, Intent::AcceptHandoff(_)))
}

/// From now an accepted handoff acceptance leaves the record of the last entry as it stands. A
/// training session sets this: its acceptances are a simulated neighbour's, not the controller's
/// (OA-TRN-014), and the controller's `UNDO` still reverses the controller's own entry.
pub fn keep_undo_through_accept(state: &mut InteractionState) {
    state.accept_keeps_undo = true;
}

/// Takes the oldest queued command out of the queue without an outcome: the entry it stood for
/// waits for its audit record, and its outcome is given by [`complete_detached`] when the record
/// is written. Nothing else changes; a wrong sequence changes nothing.
pub fn detach_oldest(state: &mut InteractionState, input_sequence: u32) -> InteractionResult {
    if state.queue_len == 0 {
        return refuse(state, Refusal::NoPendingCommand);
    }
    if state.queue_input_sequence.first().copied() != Some(input_sequence) {
        return refuse(state, Refusal::CommandSequenceMismatch);
    }
    let n = usize::from(state.queue_len);
    state.queue_identity.copy_within(1..n, 0);
    state.queue_view_sequence.copy_within(1..n, 0);
    state.queue_input_sequence.copy_within(1..n, 0);
    state.queue_generation.copy_within(1..n, 0);
    state.queue_time_micros.copy_within(1..n, 0);
    state.queue_intent.copy_within(1..n, 0);
    state.queue_prior.copy_within(1..n, 0);
    state.queue_len -= 1;
    InteractionResult::Applied
}

/// Gives the outcome of a command that was taken out of the queue by [`detach_oldest`]: what
/// [`complete_oldest`] does for the oldest, for a command that is no longer queued. An accepted
/// entry that is not an undo leaves the record that undoes it, from the command as it was.
pub fn complete_detached(
    state: &mut InteractionState,
    command: QueuedIntent,
    outcome: CommandOutcome,
) -> InteractionResult {
    if outcome == CommandOutcome::None || outcome == CommandOutcome::Pending {
        return refuse(state, Refusal::NoPendingCommand);
    }
    if outcome == CommandOutcome::Accepted && spends_undo(state, command.intent) {
        state.undo = (command.intent != Intent::UndoLast).then_some(UndoRecord {
            identity: command.identity,
            intent: command.intent,
            prior: command.prior,
            actor_unit: 0,
            input_sequence: command.input_sequence,
            time_micros: command.source_time_micros,
            evidence: 0,
        });
    }
    state.last_completed_sequence = command.input_sequence;
    state.last_outcome = outcome;
    state.last_refusal = 0;
    InteractionResult::Applied
}

/// Record the value the oldest pending entry replaces. The bridge captures it from the flight
/// view just before applying the entry; a wrong sequence changes nothing.
pub fn set_oldest_prior(
    state: &mut InteractionState,
    input_sequence: u32,
    prior: Prior,
) -> InteractionResult {
    if state.queue_len == 0 {
        return refuse(state, Refusal::NoPendingCommand);
    }
    if state.queue_input_sequence.first().copied() != Some(input_sequence) {
        return refuse(state, Refusal::CommandSequenceMismatch);
    }
    if let Some(slot) = state.queue_prior.first_mut() {
        *slot = prior;
    }
    InteractionResult::Applied
}

/// The actor's last accepted entry, if it can still be undone.
pub fn undo_record(state: &InteractionState) -> Option<UndoRecord> {
    state.undo
}

/// Attach the actor and the changed field's fingerprint to the record the last accepted entry left.
pub fn note_undo_context(
    state: &mut InteractionState,
    input_sequence: u32,
    actor_unit: u32,
    evidence: u64,
) {
    if let Some(record) = state
        .undo
        .as_mut()
        .filter(|r| r.input_sequence == input_sequence)
    {
        record.actor_unit = actor_unit;
        record.evidence = evidence;
    }
}

/// Spend the undo record without an accepted undo (for example a flight left the view).
pub fn clear_undo(state: &mut InteractionState) {
    state.undo = None;
}

/// Hold a take until a second entry confirms it. A new take replaces any older one.
pub fn take_arm(
    state: &mut InteractionState,
    identity: FlightIdentity,
    generation: u32,
    unit: u32,
    now_micros: u64,
) {
    state.take = Some(PendingTake {
        identity,
        generation,
        unit,
        since_micros: now_micros,
    });
}

/// The take waiting for confirmation, if any.
pub fn take_pending(state: &InteractionState) -> Option<PendingTake> {
    state.take
}

fn take_live(take: &PendingTake, now_micros: u64) -> bool {
    now_micros
        .checked_sub(take.since_micros)
        .is_some_and(|age| age < TAKE_CONFIRM_MICROS)
}

/// Drop a pending take that has waited the full window; true when one expired.
pub fn take_expire(state: &mut InteractionState, now_micros: u64) -> bool {
    match state.take {
        Some(take) if !take_live(&take, now_micros) => {
            state.take = None;
            true
        }
        _ => false,
    }
}

/// Take the confirming entry: the pending take is consumed whatever the answer.
pub fn take_confirm(state: &mut InteractionState, now_micros: u64) -> TakeConfirm {
    match state.take.take() {
        None => TakeConfirm::NoPending,
        Some(take) if take_live(&take, now_micros) => TakeConfirm::Confirmed(take),
        Some(take) => TakeConfirm::Expired(take),
    }
}

/// Forget a pending take without sending it.
pub fn take_cancel(state: &mut InteractionState) {
    state.take = None;
}

/// What the flight view shows for the entry preview (LS-603). The caller builds it from the
/// current authoritative view; `unit_name` is the unit the entry names or takes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewInput<'a> {
    pub callsign: &'a str,
    pub prior: Prior,
    pub unit_name: &'a str,
}

fn push_altitude(line: &mut crate::core::text::TextBuf, prior: Prior) {
    match prior {
        Prior::Altitude(feet) => {
            if feet < 0 {
                text_push_str(line, "-");
            }
            let magnitude = u64::from(feet.unsigned_abs());
            if magnitude % 100 == 0 {
                text_push_dec(line, magnitude / 100, 1);
            } else {
                text_push_dec(line, magnitude, 1);
                text_push_str(line, "FT");
            }
        }
        Prior::None => text_push_str(line, "NONE"),
        Prior::Unit(_) | Prior::Other => text_push_str(line, "?"),
    }
}

fn push_altitude_change(
    line: &mut crate::core::text::TextBuf,
    label: &str,
    prior: Prior,
    next: Prior,
) {
    text_push_str(line, label);
    text_push_str(line, " ");
    push_altitude(line, prior);
    text_push_str(line, " -> ");
    push_altitude(line, next);
}

/// Display-only description of what an entry will do, for the console row before it is sent.
/// The existing preflight and the bridge still decide the entry.
pub fn entry_preview(input: &PreviewInput<'_>, intent: Intent) -> crate::core::text::TextBuf {
    let mut line = text_new();
    text_push_str(&mut line, input.callsign);
    text_push_str(&mut line, " ");
    match intent {
        Intent::SetAssignedAltitude(feet) => {
            push_altitude_change(&mut line, "ALT", input.prior, Prior::Altitude(feet));
        }
        Intent::ClearAssignedAltitude => {
            push_altitude_change(&mut line, "ALT", input.prior, Prior::None);
        }
        Intent::SetInterimAltitude(feet) => {
            push_altitude_change(&mut line, "INT", input.prior, Prior::Altitude(feet));
        }
        Intent::ClearInterimAltitude => {
            push_altitude_change(&mut line, "INT", input.prior, Prior::None);
        }
        Intent::OfferHandoff(_) => {
            text_push_str(&mut line, "HO -> ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::AcceptHandoff(_) => {
            text_push_str(&mut line, "ACCEPT FROM ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::TakeHandoff(_) => {
            text_push_str(&mut line, "TAKE FROM ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::CancelHandoff(_) => text_push_str(&mut line, "HO CANCEL"),
        Intent::RequestPointOut(_) => {
            text_push_str(&mut line, "PO -> ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::ApprovePointOut(_) => {
            text_push_str(&mut line, "PO APPROVE FROM ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::RefusePointOut(_) => {
            text_push_str(&mut line, "PO REFUSE FROM ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::CancelPointOut(_) => {
            text_push_str(&mut line, "PO CANCEL -> ");
            text_push_str(&mut line, input.unit_name);
        }
        Intent::UndoLast => text_push_str(&mut line, "UNDO LAST ENTRY"),
    }
    line
}

/// Verify the queued head still names the same visible full identity before bridge dispatch.
/// This is an explicit preflight; the bridge must still validate against authoritative flight data.
pub fn preflight_oldest(
    state: &mut InteractionState,
    views: &[TargetView],
    view_sequence: u32,
) -> InteractionResult {
    let command = match next_intent(state) {
        Some(command) => command,
        None => return refuse(state, Refusal::NoSelection),
    };
    if view_sequence == 0
        || view_sequence < command.source_view_sequence
        || (state.has_view_sequence && view_sequence < state.last_view_sequence)
    {
        return refuse(state, Refusal::StaleView);
    }
    let (_, view) = match locate(views, command.identity.aircraft_address) {
        Ok(found) => found,
        Err(reason) => return refuse(state, reason),
    };
    if view.generation != command.target_generation {
        return refuse(state, Refusal::StaleGeneration);
    }
    if view.identity_claims != 1 {
        return refuse(state, Refusal::IdentityAmbiguous);
    }
    if view.identity_present != 1 || view.identity != command.identity {
        return refuse(state, Refusal::IdentityMismatch);
    }
    state.last_view_sequence = view_sequence;
    state.has_view_sequence = true;
    InteractionResult::Applied
}

fn text_width16(content: &str, size: u8) -> i64 {
    i64::from(text_width_units(content.chars().count())) * i64::from(size) * 16
        / i64::from(CAP_HEIGHT)
}

/// The line pitch of the status text at `size`: [`TEXT_PITCH_PX`] at [`TEXT_SIZE`], growing by
/// [`follow_size`] above it.
fn text_pitch(size: u8) -> i64 {
    follow_size(TEXT_PITCH_PX as u32, TEXT_SIZE, size).map_or(TEXT_PITCH_PX, i64::from)
}

/// Minimum canvas height that fits the padded two-line selection block below a reserved strip
/// and above the bottom notice reserve. The bottom candidate determines the earliest fit.
pub fn minimum_frame_height_with_selection(top_inset_px: u32) -> Result<u32, DisplayError> {
    let bounds = interaction_text_bounds(0, 0, 22, 2, TEXT_SIZE)?;
    let block_height = bounds
        .y1
        .checked_sub(bounds.y0)
        .ok_or(DisplayError::BadView("interaction text bounds are invalid"))?;
    top_inset_px
        .checked_add(
            u32::try_from(block_height)
                .map_err(|_| DisplayError::BadView("interaction text height is unrepresentable"))?,
        )
        .and_then(|height| height.checked_add(BOTTOM_NOTICE_RESERVE_PX as u32))
        .ok_or(DisplayError::BadView(
            "interaction minimum height overflows",
        ))
}

fn interaction_text_bounds(
    x_px: i64,
    y_px: i64,
    chars: usize,
    lines: u32,
    size: u8,
) -> Result<TextBounds, DisplayError> {
    let x16 = i32::try_from(
        x_px.checked_mul(16)
            .ok_or(DisplayError::BadView("interaction position overflows"))?,
    )
    .map_err(|_| DisplayError::BadView("interaction position is unrepresentable"))?;
    let y16 = i32::try_from(
        y_px.checked_mul(16)
            .ok_or(DisplayError::BadView("interaction position overflows"))?,
    )
    .map_err(|_| DisplayError::BadView("interaction position is unrepresentable"))?;
    Ok(text_block_bounds_px(
        (x16, y16),
        size,
        ALIGN_LEFT,
        chars,
        lines,
        text_pitch(size) as u32,
    ))
}

fn selection_width_chars(selection: &Option<crate::core::text::TextBuf>, status: &str) -> usize {
    selection
        .as_ref()
        .map_or(0, |line| text_str(line).chars().count())
        .max(status.chars().count())
}

/// Whether an interaction text block overlaps a higher-priority filled rectangle.
/// The scan is bounded and uses only the rectangle table's logical rows.
fn interaction_occluded(
    list: &DisplayList,
    x16: i64,
    y16: i64,
    width16: i64,
    height16: i64,
) -> Result<bool, DisplayError> {
    let rows = list.rects.x0.len();
    if [
        list.rects.y0.len(),
        list.rects.x1.len(),
        list.rects.y1.len(),
        list.rects.colour.len(),
        list.rects.layer.len(),
    ]
    .iter()
    .any(|&len| len != rows)
    {
        return Err(DisplayError::BadView(
            "interaction display list rectangle storage is inconsistent",
        ));
    }
    if rows > list.caps.rects || rows > MAX_OCCLUDER_RECTANGLES {
        return Err(DisplayError::BadView(
            "interaction display list exceeds the bounded rectangle scan",
        ));
    }

    let right16 = x16 + width16;
    let bottom16 = y16 + height16;
    for index in 0..rows {
        let layer = list
            .rects
            .layer
            .get(index)
            .copied()
            .ok_or(DisplayError::BadView(
                "interaction rectangle layer is missing",
            ))?;
        if layer < 14 {
            continue;
        }
        let x0 = list
            .rects
            .x0
            .get(index)
            .copied()
            .ok_or(DisplayError::BadView("interaction rectangle x0 is missing"))?;
        let x1 = list
            .rects
            .x1
            .get(index)
            .copied()
            .ok_or(DisplayError::BadView("interaction rectangle x1 is missing"))?;
        let y0 = list
            .rects
            .y0
            .get(index)
            .copied()
            .ok_or(DisplayError::BadView("interaction rectangle y0 is missing"))?;
        let y1 = list
            .rects
            .y1
            .get(index)
            .copied()
            .ok_or(DisplayError::BadView("interaction rectangle y1 is missing"))?;
        let left = i64::from(x0.min(x1));
        let top = i64::from(y0.min(y1));
        let right = i64::from(x0.max(x1));
        let bottom = i64::from(y0.max(y1));
        if x16 < right && right16 > left && y16 < bottom && bottom16 > top {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Check the text table and backing storage before appending either interaction line.
pub(crate) fn preflight_text_room(
    list: &DisplayList,
    rows: usize,
    bytes: usize,
) -> Result<(), DisplayError> {
    if list.faulted {
        return Err(DisplayError::BadView("interaction display list is faulted"));
    }
    let used = list.texts.x.len();
    let columns_aligned = [
        list.texts.y.len(),
        list.texts.size.len(),
        list.texts.align.len(),
        list.texts.start.len(),
        list.texts.len.len(),
        list.texts.colour.len(),
        list.texts.layer.len(),
    ]
    .iter()
    .all(|&column_len| column_len == used);
    if !columns_aligned || used > list.caps.texts || list.text.len() > list.caps.text_bytes {
        return Err(DisplayError::BadView(
            "interaction display list text storage is inconsistent",
        ));
    }
    let rows_needed = used.checked_add(rows).ok_or(DisplayError::TooLarge {
        what: "interaction text rows",
        requested: u128::MAX,
        limit: list.caps.texts as u128,
    })?;
    if rows_needed > list.caps.texts {
        return Err(DisplayError::Full {
            table: "texts",
            capacity: list.caps.texts,
        });
    }
    // B8: core decisions use the declared logical capacities, never allocator-chosen spare
    // capacity. list_new owns/preallocates storage; C5 exercises this API with that owned list.
    let bytes_needed = list
        .text
        .len()
        .checked_add(bytes)
        .ok_or(DisplayError::TooLarge {
            what: "interaction text bytes",
            requested: u128::MAX,
            limit: list.caps.text_bytes as u128,
        })?;
    if bytes_needed > list.caps.text_bytes {
        return Err(DisplayError::Full {
            table: "text bytes",
            capacity: list.caps.text_bytes,
        });
    }
    Ok(())
}

/// What [`present_interaction`] would draw for `state`: its rows (the selection row, when there is one, and the status
/// row) and the characters of the widest. `None` when it draws nothing.
pub fn interaction_extent(state: &InteractionState) -> Option<(usize, usize)> {
    if state.selection_kind == SelectionKind::None
        && state.queue_len == 0
        && state.last_refusal == 0
    {
        return None;
    }
    let status = last_refusal(state).map_or_else(
        || match state.last_outcome {
            CommandOutcome::None => "CMD NONE",
            CommandOutcome::Pending => "CMD PENDING",
            CommandOutcome::Accepted => "CMD ACCEPTED",
            CommandOutcome::Refused => "CMD REFUSED - SEE CONSOLE",
            CommandOutcome::Stale => "CMD STALE - SELECT AGAIN",
        },
        refusal_text,
    );
    let selected = state.selection_kind != SelectionKind::None;
    // "SELECT FLT " or "SELECT RAW " and six hex digits.
    let widest = status.chars().count().max(if selected { 17 } else { 0 });
    Some((1 + usize::from(selected), widest))
}

/// Append selected-target and command status text to the display list (core presentation only).
/// The caller supplies the active projection so the text is placed below its reserved legend
/// strip and clear of higher-priority filled rectangles, or refused before list mutation.
pub fn present_interaction(
    state: &InteractionState,
    list: &mut DisplayList,
    projection: &Projection,
) -> Result<(), DisplayError> {
    present_interaction_sized(state, list, projection, TEXT_SIZE)
}

/// [`present_interaction`] with the text at `size` pixels and its line pitch following it. A size
/// above [`TEXT_SIZE`] is cut down, never below [`TEXT_SIZE`], to the largest at which the widest
/// row fits the frame, where today's size is refused when its rows do not fit.
pub fn present_interaction_sized(
    state: &InteractionState,
    list: &mut DisplayList,
    projection: &Projection,
    size: u8,
) -> Result<(), DisplayError> {
    if state.selection_kind == SelectionKind::None
        && state.queue_len == 0
        && state.last_refusal == 0
    {
        return Ok(());
    }
    if projection.width == 0
        || projection.height == 0
        || projection.width > 1 << 16
        || projection.height > 1 << 16
        || projection.top_inset >= projection.height
    {
        return Err(DisplayError::BadView(
            "interaction projection has invalid screen dimensions",
        ));
    }

    let selection = if state.selection_kind != SelectionKind::None {
        let mut line = text_new();
        text_push_str(
            &mut line,
            if state.selection_kind == SelectionKind::RawTrack {
                "SELECT RAW "
            } else {
                "SELECT FLT "
            },
        );
        text_push_hex(&mut line, state.selected_address, 6);
        Some(line)
    } else {
        None
    };
    let status = match state.last_outcome {
        CommandOutcome::None => "CMD NONE",
        CommandOutcome::Pending => "CMD PENDING",
        CommandOutcome::Accepted => "CMD ACCEPTED",
        CommandOutcome::Refused => "CMD REFUSED - SEE CONSOLE",
        CommandOutcome::Stale => "CMD STALE - SELECT AGAIN",
    };
    let status = if let Some(reason) = last_refusal(state) {
        refusal_text(reason)
    } else {
        status
    };
    let status_colour = if state.last_outcome == CommandOutcome::Refused || state.last_refusal != 0
    {
        palette::ALERT
    } else {
        palette::TEXT
    };
    let rows = usize::from(selection.is_some()) + 1;
    let widest_chars = selection_width_chars(&selection, status);
    let size = if size > TEXT_SIZE {
        // Width of n characters at size s is (6n - 2) * s / 6 pixels, inside the margins each side.
        let room = i64::from(projection.width) - TEXT_MARGIN_PX * 2;
        let units = i64::from(text_width_units(widest_chars)).max(1);
        let fit = room * i64::from(CAP_HEIGHT) / units;
        size.min(u8::try_from(fit.clamp(0, 255)).unwrap_or(255))
            .max(TEXT_SIZE)
    } else {
        size
    };
    let selection_width16 = selection
        .as_ref()
        .map_or(0, |line| text_width16(text_str(line), size));
    let text_width16 = selection_width16.max(text_width16(status, size));
    let frame_width16 = i64::from(projection.width) * 16;
    if text_width16 + TEXT_MARGIN_PX * 2 * 16 > frame_width16 {
        return Err(DisplayError::BadView(
            "frame is too narrow for interaction status",
        ));
    }

    let line_count = if selection.is_some() { 2 } else { 1 };
    let row_chars = selection_width_chars(&selection, status);
    let relative = interaction_text_bounds(0, 0, row_chars, line_count, size)?;
    let left_px = TEXT_MARGIN_PX;
    let right_px = i64::from(projection.width) - TEXT_MARGIN_PX - i64::from(relative.x1);
    let bottom_px =
        i64::from(projection.height) - BOTTOM_NOTICE_RESERVE_PX - i64::from(relative.y1);
    let top_px = i64::from(projection.top_inset)
        .checked_sub(i64::from(relative.y0))
        .and_then(|value| value.checked_add(TEXT_TOP_PAD_PX))
        .ok_or(DisplayError::BadView("interaction position overflows"))?;
    let candidates = [
        (right_px, top_px),
        (right_px, bottom_px),
        (left_px, bottom_px),
        (left_px, top_px),
    ];
    let mut placed = None;
    for &(x_px, y_px) in &candidates {
        let bounds = interaction_text_bounds(x_px, y_px, row_chars, line_count, size)?;
        if bounds.x0 < 0
            || bounds.y0 < projection.top_inset as i32
            || bounds.y1 > projection.height as i32 - BOTTOM_NOTICE_RESERVE_PX as i32
        {
            continue;
        }
        let candidate_x16 = i64::from(bounds.x0) * 16;
        let candidate_y16 = i64::from(bounds.y0) * 16;
        if !interaction_occluded(
            list,
            candidate_x16,
            candidate_y16,
            i64::from(bounds.x1 - bounds.x0) * 16,
            i64::from(bounds.y1 - bounds.y0) * 16,
        )? {
            placed = Some((x_px * 16, y_px * 16));
            break;
        }
    }
    let Some((x16, y16)) = placed else {
        return Err(DisplayError::BadView(
            "no unobscured viewport position fits interaction status",
        ));
    };
    let y16 = i32::try_from(y16)
        .map_err(|_| DisplayError::BadView("interaction position is not representable"))?;
    let second_y16 = i32::try_from(i64::from(y16) + text_pitch(size) * 16)
        .map_err(|_| DisplayError::BadView("interaction position is not representable"))?;
    let x16 = i32::try_from(x16)
        .map_err(|_| DisplayError::BadView("interaction position is not representable"))?;
    let rows_bytes = selection
        .as_ref()
        .map_or(0, |line| text_str(line).len())
        .checked_add(status.len())
        .ok_or(DisplayError::TooLarge {
            what: "interaction text bytes",
            requested: u128::MAX,
            limit: list.caps.text_bytes as u128,
        })?;
    preflight_text_room(list, rows, rows_bytes)?;

    if let Some(line) = selection.as_ref() {
        push_text(
            list,
            (x16, y16),
            size,
            ALIGN_LEFT,
            palette::TEXT,
            LAYER_INTERACTION,
            text_str(line),
        )?;
    }
    push_text(
        list,
        (x16, if selection.is_some() { second_y16 } else { y16 }),
        size,
        ALIGN_LEFT,
        status_colour,
        LAYER_INTERACTION,
        status,
    )
}

fn refusal_text(reason: Refusal) -> &'static str {
    match reason {
        Refusal::NoSelection => "REFUSED: NO SELECT - SELECT A FLIGHT",
        Refusal::RawTrackOnly => "REFUSED: RAW TRACK - SELECT A FLIGHT",
        Refusal::ViewTooLarge => "REFUSED: VIEW LIMIT - REPORT TO TECHNICIAN",
        Refusal::StaleView => "REFUSED: STALE VIEW - SELECT AGAIN",
        Refusal::TrackMissing => "REFUSED: TRACK GONE - SELECT ANOTHER",
        Refusal::DuplicateAddress => "REFUSED: DUP ADDRESS - REPORT TO TECHNICIAN",
        Refusal::IdentityAmbiguous => "REFUSED: AMBIGUOUS - REPORT TO TECHNICIAN",
        Refusal::IdentityMismatch => "REFUSED: ID MISMATCH - SELECT AGAIN",
        Refusal::StaleGeneration => "REFUSED: NEW TRACK - SELECT AGAIN",
        Refusal::BackwardsSequence => "REFUSED: OLD INPUT - REPORT TO TECHNICIAN",
        Refusal::QueueFull => "REFUSED: QUEUE FULL - WAIT, ENTER AGAIN",
        Refusal::CommandSequenceMismatch => "REFUSED: COMMAND MISMATCH - REPORT TO TECHNICIAN",
        Refusal::MalformedView => "REFUSED: BAD VIEW - REPORT TO TECHNICIAN",
        Refusal::NoPendingCommand => "REFUSED: NO PENDING CMD - REPORT TO TECHNICIAN",
        Refusal::InvalidAddress => "REFUSED: BAD ADDRESS - CHECK THE ID",
        Refusal::BackwardsSourceTime => "REFUSED: OLD TIME - REPORT TO TECHNICIAN",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::core::list::{list_new, ListCaps};
    use crate::core::project::projection_new;

    const ALL: [Refusal; 16] = [
        Refusal::NoSelection,
        Refusal::RawTrackOnly,
        Refusal::ViewTooLarge,
        Refusal::StaleView,
        Refusal::TrackMissing,
        Refusal::DuplicateAddress,
        Refusal::IdentityAmbiguous,
        Refusal::IdentityMismatch,
        Refusal::StaleGeneration,
        Refusal::BackwardsSequence,
        Refusal::QueueFull,
        Refusal::CommandSequenceMismatch,
        Refusal::MalformedView,
        Refusal::NoPendingCommand,
        Refusal::InvalidAddress,
        Refusal::BackwardsSourceTime,
    ];

    // REQ: OA-REG-102
    #[test]
    fn every_refusal_names_what_to_do_next_and_is_drawn_on_the_smallest_scope() {
        for (index, reason) in ALL.into_iter().enumerate() {
            assert_eq!(reason as usize, index + 1);
            let text = refusal_text(reason);
            let next = text.strip_prefix("REFUSED: ").unwrap().split(" - ").nth(1);
            assert!(next.is_some_and(|action| action.len() >= 6), "{text}");
            let mut state = interaction_new();
            state.last_refusal = reason as u8;
            state.last_outcome = CommandOutcome::Refused;
            let caps = ListCaps {
                lines: 0,
                rects: 4,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 2,
                text_bytes: 128,
            };
            let mut list = list_new(caps).unwrap();
            let projection =
                projection_new(420_000_000, -880_000_000, 100.0, 800, 600, 104).unwrap();
            present_interaction(&state, &mut list, &projection).unwrap();
            assert_eq!(list.texts.x.len(), 1, "{text}");
        }
    }
}
