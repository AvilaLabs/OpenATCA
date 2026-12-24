//! The operator interaction state as bytes (OA-REG-152): the selection, the queued commands, the
//! undo record and the pending take. Every type is taken apart with no `..`, so a new field does
//! not compile until it is written here. Core (pure).

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{
    interaction_new, CommandOutcome, FlightIdentity, Intent, InteractionState, PendingTake, Prior,
    SelectionKind, UndoRecord, COMMAND_CAPACITY,
};

fn identity_encode(identity: FlightIdentity, enc: &mut Enc) {
    let FlightIdentity {
        gufi,
        aircraft_address,
        centre,
        plan_id,
    } = identity;
    enc.raw(&gufi);
    enc.u32(aircraft_address);
    enc.raw(&centre);
    enc.raw(&plan_id);
}

fn identity_decode(dec: &mut Dec<'_>) -> Result<FlightIdentity, CodecError> {
    Ok(FlightIdentity {
        gufi: dec.arr()?,
        aircraft_address: dec.u32()?,
        centre: dec.arr()?,
        plan_id: dec.arr()?,
    })
}

fn intent_encode(intent: Intent, enc: &mut Enc) {
    let (tag, value) = match intent {
        Intent::SetAssignedAltitude(feet) => (0, i32::to_le_bytes(feet)),
        Intent::ClearAssignedAltitude => (1, [0; 4]),
        Intent::SetInterimAltitude(feet) => (2, i32::to_le_bytes(feet)),
        Intent::ClearInterimAltitude => (3, [0; 4]),
        Intent::OfferHandoff(unit) => (4, u32::to_le_bytes(unit)),
        Intent::AcceptHandoff(unit) => (5, u32::to_le_bytes(unit)),
        Intent::TakeHandoff(unit) => (6, u32::to_le_bytes(unit)),
        Intent::CancelHandoff(unit) => (7, u32::to_le_bytes(unit)),
        Intent::RequestPointOut(unit) => (8, u32::to_le_bytes(unit)),
        Intent::ApprovePointOut(unit) => (9, u32::to_le_bytes(unit)),
        Intent::RefusePointOut(unit) => (10, u32::to_le_bytes(unit)),
        Intent::CancelPointOut(unit) => (11, u32::to_le_bytes(unit)),
        Intent::UndoLast => (12, [0; 4]),
    };
    enc.u8(tag);
    enc.raw(&value);
}

fn intent_decode(dec: &mut Dec<'_>) -> Result<Intent, CodecError> {
    let tag = dec.u8()?;
    let value: [u8; 4] = dec.arr()?;
    let feet = i32::from_le_bytes(value);
    let unit = u32::from_le_bytes(value);
    Ok(match tag {
        0 => Intent::SetAssignedAltitude(feet),
        1 => Intent::ClearAssignedAltitude,
        2 => Intent::SetInterimAltitude(feet),
        3 => Intent::ClearInterimAltitude,
        4 => Intent::OfferHandoff(unit),
        5 => Intent::AcceptHandoff(unit),
        6 => Intent::TakeHandoff(unit),
        7 => Intent::CancelHandoff(unit),
        8 => Intent::RequestPointOut(unit),
        9 => Intent::ApprovePointOut(unit),
        10 => Intent::RefusePointOut(unit),
        11 => Intent::CancelPointOut(unit),
        12 => Intent::UndoLast,
        _ => return Err(CodecError::UnknownTag("intent", tag)),
    })
}

fn prior_encode(prior: Prior, enc: &mut Enc) {
    let (tag, value) = match prior {
        Prior::None => (0, [0; 4]),
        Prior::Altitude(feet) => (1, i32::to_le_bytes(feet)),
        Prior::Unit(unit) => (2, u32::to_le_bytes(unit)),
        Prior::Other => (3, [0; 4]),
    };
    enc.u8(tag);
    enc.raw(&value);
}

fn prior_decode(dec: &mut Dec<'_>) -> Result<Prior, CodecError> {
    let tag = dec.u8()?;
    let value: [u8; 4] = dec.arr()?;
    Ok(match tag {
        0 => Prior::None,
        1 => Prior::Altitude(i32::from_le_bytes(value)),
        2 => Prior::Unit(u32::from_le_bytes(value)),
        3 => Prior::Other,
        _ => return Err(CodecError::UnknownTag("prior", tag)),
    })
}

fn undo_encode(undo: UndoRecord, enc: &mut Enc) {
    let UndoRecord {
        identity,
        intent,
        prior,
        actor_unit,
        input_sequence,
        time_micros,
        evidence,
    } = undo;
    identity_encode(identity, enc);
    intent_encode(intent, enc);
    prior_encode(prior, enc);
    enc.u32(actor_unit);
    enc.u32(input_sequence);
    enc.u64(time_micros);
    enc.u64(evidence);
}

fn undo_decode(dec: &mut Dec<'_>) -> Result<UndoRecord, CodecError> {
    Ok(UndoRecord {
        identity: identity_decode(dec)?,
        intent: intent_decode(dec)?,
        prior: prior_decode(dec)?,
        actor_unit: dec.u32()?,
        input_sequence: dec.u32()?,
        time_micros: dec.u64()?,
        evidence: dec.u64()?,
    })
}

fn take_encode(take: PendingTake, enc: &mut Enc) {
    let PendingTake {
        identity,
        generation,
        unit,
        since_micros,
    } = take;
    identity_encode(identity, enc);
    enc.u32(generation);
    enc.u32(unit);
    enc.u64(since_micros);
}

fn take_decode(dec: &mut Dec<'_>) -> Result<PendingTake, CodecError> {
    Ok(PendingTake {
        identity: identity_decode(dec)?,
        generation: dec.u32()?,
        unit: dec.u32()?,
        since_micros: dec.u64()?,
    })
}

/// Appends the interaction state.
pub fn interaction_encode(state: &InteractionState, enc: &mut Enc) {
    let InteractionState {
        selected_address,
        selected_generation,
        selected_view_sequence,
        selected_identity,
        selection_kind,
        accept_keeps_undo,
        last_view_sequence,
        has_view_sequence,
        last_input_sequence,
        has_input_sequence,
        last_source_time_micros,
        last_outcome,
        last_refusal,
        last_completed_sequence,
        queue_identity,
        queue_view_sequence,
        queue_input_sequence,
        queue_generation,
        queue_time_micros,
        queue_intent,
        queue_prior,
        queue_len,
        undo,
        take,
    } = state;
    enc.u32(*selected_address);
    enc.u32(*selected_generation);
    enc.u32(*selected_view_sequence);
    enc.bool(selected_identity.is_some());
    if let Some(identity) = selected_identity {
        identity_encode(*identity, enc);
    }
    enc.u8(*selection_kind as u8);
    enc.bool(*accept_keeps_undo);
    enc.u32(*last_view_sequence);
    enc.bool(*has_view_sequence);
    enc.u32(*last_input_sequence);
    enc.bool(*has_input_sequence);
    enc.u64(*last_source_time_micros);
    enc.u8(*last_outcome as u8);
    enc.u8(*last_refusal);
    enc.u32(*last_completed_sequence);
    // The rows past the queue's length are not read by anything, so they are not written.
    let len = usize::from(*queue_len).min(COMMAND_CAPACITY);
    enc.u8(*queue_len);
    for value in queue_identity.iter().take(len) {
        identity_encode(*value, enc);
    }
    for value in queue_view_sequence.iter().take(len) {
        enc.u32(*value);
    }
    for value in queue_input_sequence.iter().take(len) {
        enc.u32(*value);
    }
    for value in queue_generation.iter().take(len) {
        enc.u32(*value);
    }
    for value in queue_time_micros.iter().take(len) {
        enc.u64(*value);
    }
    for value in queue_intent.iter().take(len) {
        intent_encode(*value, enc);
    }
    for value in queue_prior.iter().take(len) {
        prior_encode(*value, enc);
    }
    enc.bool(undo.is_some());
    if let Some(undo) = undo {
        undo_encode(*undo, enc);
    }
    enc.bool(take.is_some());
    if let Some(take) = take {
        take_encode(*take, enc);
    }
}

/// Reads into `state` what [`interaction_encode`] wrote. After a refusal the state is not to be
/// used.
pub fn interaction_decode(
    state: &mut InteractionState,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    *state = interaction_new();
    state.selected_address = dec.u32()?;
    state.selected_generation = dec.u32()?;
    state.selected_view_sequence = dec.u32()?;
    if dec.bool()? {
        state.selected_identity = Some(identity_decode(dec)?);
    }
    state.selection_kind = match dec.u8()? {
        0 => SelectionKind::None,
        1 => SelectionKind::RawTrack,
        2 => SelectionKind::BoundFlight,
        tag => return Err(CodecError::UnknownTag("selection", tag)),
    };
    state.accept_keeps_undo = dec.bool()?;
    state.last_view_sequence = dec.u32()?;
    state.has_view_sequence = dec.bool()?;
    state.last_input_sequence = dec.u32()?;
    state.has_input_sequence = dec.bool()?;
    state.last_source_time_micros = dec.u64()?;
    state.last_outcome = match dec.u8()? {
        0 => CommandOutcome::None,
        1 => CommandOutcome::Pending,
        2 => CommandOutcome::Accepted,
        3 => CommandOutcome::Refused,
        4 => CommandOutcome::Stale,
        tag => return Err(CodecError::UnknownTag("command outcome", tag)),
    };
    state.last_refusal = dec.u8()?;
    state.last_completed_sequence = dec.u32()?;
    state.queue_len = dec.u8()?;
    let len = usize::from(state.queue_len);
    refuse_unless(len <= COMMAND_CAPACITY, "interaction.queue")?;
    for value in state.queue_identity.iter_mut().take(len) {
        *value = identity_decode(dec)?;
    }
    for value in state.queue_view_sequence.iter_mut().take(len) {
        *value = dec.u32()?;
    }
    for value in state.queue_input_sequence.iter_mut().take(len) {
        *value = dec.u32()?;
    }
    for value in state.queue_generation.iter_mut().take(len) {
        *value = dec.u32()?;
    }
    for value in state.queue_time_micros.iter_mut().take(len) {
        *value = dec.u64()?;
    }
    for value in state.queue_intent.iter_mut().take(len) {
        *value = intent_decode(dec)?;
    }
    for value in state.queue_prior.iter_mut().take(len) {
        *value = prior_decode(dec)?;
    }
    if dec.bool()? {
        state.undo = Some(undo_decode(dec)?);
    }
    if dec.bool()? {
        state.take = Some(take_decode(dec)?);
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
