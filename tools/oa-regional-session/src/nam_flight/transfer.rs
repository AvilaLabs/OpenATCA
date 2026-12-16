//! The handoffs and transfers of control a neighbour starts, applied to the flight table by the
//! regional runtime (OA-A7-009, OA-A7-010 reaches the same ingress for point-outs later). An RTI
//! opens a radar handoff and its RLA, RTA, RTU and LRM follow it; a TOC opens a procedural
//! transfer and its AOC takes it (NAS-IC-21009205 Rev G, Part II 3.6 and 3.8). The runtime holds
//! the open ones in a bounded table, so the running session, not only a test, gives the adapter
//! of [`crate::nam_handoff`] the state it needs between messages.

use super::*;
use crate::input::{EventKind, HandoffOperation};
use crate::nam_handoff::{
    flight_naming, receive_aoc, receive_response, receive_rti, receive_toc, HandoffState,
    NamHandoffError, ProcedureState, RlaRoute, RtiTarget, TocTarget,
};

/// The most handoffs and transfers of control held open at once. Every one is a flight a
/// neighbour is handing over, and a sector's traffic is a small part of the 8,192 plans; when
/// the table is full a new RTI or TOC is refused with an LRM, so the neighbour coordinates the
/// flight by voice (ours: the ICD gives no such bound).
pub const MAX_NAM_TRANSFERS: usize = 64;

/// What the caller maps for one handoff message: the units and sector of the exact flight it is
/// about, never read from the callsign or the facility. The same mapping is given with every
/// message of the handoff, and a response whose flight is not the one the handoff was opened for
/// is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamHandoffMap {
    /// The sector Field 31 of an RTI must name; `None` expects none.
    pub expected_destination_sector: Option<[u8; 2]>,
    pub origin_unit: [u8; 8],
    pub destination_unit: [u8; 8],
    /// The unit an RLA routes to, given only with an RLA.
    pub rla_route: Option<RlaRoute>,
}

/// One handoff message with its capture context (the flight, plan and times) and its mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamHandoffRequest {
    pub context: NamFlightContext,
    pub map: NamHandoffMap,
}

/// What the runtime did with one handoff message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamHandoffResult {
    /// The correlated reply the interface calls for, as a value and not a wire send: an LAM for
    /// an accepted RTA, TOC or AOC and an LRM for a refused RTI, RTA, TOC or AOC. An RTI is
    /// answered by the receiving controller's RLA, and an RLA, an LRM and an RTU are never
    /// answered (Table B-1), so those have none.
    pub reply: Option<Message>,
    /// Whether the message was accepted and its state kept.
    pub applied: bool,
    /// Whether the message moved the flight table (an RTU, and a TOC's acceptance of the plan,
    /// move nothing it does not already hold).
    pub flight_operation: bool,
    pub refusal: Option<NamHandoffError>,
}

/// An open handoff or transfer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TransferRow {
    plan_id: [u8; 12],
    state: TransferState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TransferState {
    Radar(HandoffState),
    Procedure(ProcedureState),
}

impl TransferState {
    fn key(&self) -> FlightKey {
        match self {
            Self::Radar(state) => state.key(),
            Self::Procedure(state) => state.key(),
        }
    }
}

impl NamFlightRuntime {
    fn transfer_index_for_flight(&self, key: FlightKey) -> Option<usize> {
        self.transfers.iter().position(|row| row.state.key() == key)
    }

    fn set_transfer_begun(&mut self, key: FlightKey, plan_id: [u8; 12], begun: bool) {
        if let Some(index) = self.plan_index(key, plan_id) {
            if let Some(plan) = self.plans.get_mut(index) {
                plan.transfer = begun;
            }
        }
    }
}

/// How many handoffs and transfers are open.
pub fn nam_flight_transfer_count(runtime: &NamFlightRuntime) -> usize {
    runtime.transfers.len()
}

/// Whether the plan's flight has had a transfer of control begun through NAM and not ended
/// without being taken or accepted (OA-NAM-040: an ABI is refused after it).
pub fn nam_flight_transfer_begun(
    runtime: &NamFlightRuntime,
    key: FlightKey,
    plan_id: [u8; 12],
) -> bool {
    runtime
        .plan_index(key, plan_id)
        .and_then(|index| runtime.plans.get(index))
        .is_some_and(|plan| plan.transfer)
}

/// How many ABI messages have been refused because their flight's transfer of control had begun
/// (OA-NAM-040).
pub fn nam_flight_abi_refused_after_transfer(runtime: &NamFlightRuntime) -> u64 {
    runtime.abi_refused_after_transfer
}

fn refused(message: &Message, response_number: u16, error: NamHandoffError) -> NamHandoffResult {
    // A response is never answered by an LRM: only a message that expects a reply gets one.
    let wants_reply = matches!(
        message.header.kind,
        Kind::Rti | Kind::Rta | Kind::Toc | Kind::Aoc
    );
    let reply = wants_reply
        .then(|| catalogue_lrm_reply(message, response_number, MANUAL_COORDINATION_CODE, 0).ok())
        .flatten();
    NamHandoffResult {
        reply,
        applied: false,
        flight_operation: false,
        refusal: Some(error),
    }
}

fn handled(message: &Message, response_number: u16, flight_operation: bool) -> NamHandoffResult {
    let reply = matches!(message.header.kind, Kind::Rta | Kind::Toc | Kind::Aoc).then(|| {
        model::bare(model::Header {
            kind: Kind::Lam,
            id: MsgId {
                sender: message.header.id.receiver,
                receiver: message.header.id.sender,
                number: response_number,
            },
            reference: Some(message.header.id),
        })
    });
    NamHandoffResult {
        reply,
        applied: true,
        flight_operation,
        refusal: None,
    }
}

/// Applies a handoff event to the flight table, all or nothing.
fn apply_event(flights: &mut FlightDriver, event: &NormalizedEvent) -> Result<(), NamHandoffError> {
    if crate::flight::flight_validate_event(flights, event).is_err() {
        return Err(NamHandoffError::FlightRefused);
    }
    match flight_apply_event(flights, event) {
        Ok(result)
            if matches!(
                result.operation,
                Some(Outcome::Applied | Outcome::Unchanged)
            ) =>
        {
            Ok(())
        }
        _ => Err(NamHandoffError::FlightRefused),
    }
}

/// Records a delivered message's number as the last one applied, so that the flight-plan
/// messages that follow a handoff message are in order, and says whether the delivery may be
/// applied. A duplicate is refused; a gap is applied, as the adapter does, but does not move the
/// number, so the flight-plan messages after a gap are refused as they were.
fn note_delivery(
    runtime: &mut NamFlightRuntime,
    accepted: &SessionAcceptedMessage,
) -> Result<(), NamHandoffError> {
    let number = accepted_message(accepted).header.id.number;
    match accepted_delivery_seq(accepted) {
        Some(oa_nam::session::Seq::First | oa_nam::session::Seq::InOrder) => {
            runtime.last_applied_number = Some(number);
            Ok(())
        }
        Some(oa_nam::session::Seq::Gap(_)) => Ok(()),
        _ => Err(NamHandoffError::SessionNotAdmitted),
    }
}

/// Apply one admitted handoff message (an RTI, RLA, RTA, RTU, LRM, TOC or AOC) to the open
/// handoffs and the flight table. Anything the adapter or the table refuses leaves both as they
/// were and is returned as the refusal, with the LRM the interface calls for.
pub fn nam_handoff_apply(
    runtime: &mut NamFlightRuntime,
    flights: &mut FlightDriver,
    accepted: &SessionAcceptedMessage,
    request: NamHandoffRequest,
) -> NamHandoffResult {
    let mut result = apply_handoff(runtime, flights, accepted, request);
    // A message this centre sent is answered by the peer, never by us.
    if crate::nam_handoff::accepted_is_sent(accepted) {
        result.reply = None;
    }
    result
}

fn apply_handoff(
    runtime: &mut NamFlightRuntime,
    flights: &mut FlightDriver,
    accepted: &SessionAcceptedMessage,
    request: NamHandoffRequest,
) -> NamHandoffResult {
    let message = accepted_message(accepted);
    let number = request.context.response_number;
    let fail = |error| refused(message, number, error);
    // The same exact key and plan the flight-plan messages are given are required, so a handoff
    // is never bound by callsign.
    if !valid_context(request.context) {
        return fail(NamHandoffError::InvalidContext);
    }
    if !matches!(
        message.header.kind,
        Kind::Rti | Kind::Rla | Kind::Rta | Kind::Rtu | Kind::Lrm | Kind::Toc | Kind::Aoc
    ) {
        return fail(NamHandoffError::UnexpectedKind);
    }
    // Correlated responses (an RLA, an LRM) are admitted by correlation and carry no delivery
    // number; every other kind is a delivery and moves the shared cursor.
    if accepted_delivery_seq(accepted).is_some() {
        if let Err(error) = note_delivery(runtime, accepted) {
            return fail(error);
        }
    }
    let result = match message.header.kind {
        Kind::Rti => open_radar(runtime, flights, accepted, request),
        Kind::Toc => open_procedure(runtime, flights, accepted, request),
        Kind::Aoc => take_procedure(runtime, flights, accepted, request),
        _ => answer_radar(runtime, flights, accepted, request),
    };
    match result {
        Ok(flight_operation) => handled(message, number, flight_operation),
        Err(error) => fail(error),
    }
}

fn open_radar(
    runtime: &mut NamFlightRuntime,
    flights: &mut FlightDriver,
    accepted: &SessionAcceptedMessage,
    request: NamHandoffRequest,
) -> Result<bool, NamHandoffError> {
    let NamHandoffRequest { context, map } = request;
    if runtime.transfers.len() >= MAX_NAM_TRANSFERS {
        return Err(NamHandoffError::TableFull);
    }
    if runtime.transfer_index_for_flight(context.key).is_some() {
        return Err(NamHandoffError::InvalidTransition);
    }
    let (state, event) = receive_rti(
        accepted,
        RtiTarget {
            key: context.key,
            expected_destination_sector: map.expected_destination_sector,
            origin_unit: map.origin_unit,
            destination_unit: map.destination_unit,
        },
        context.source_ns,
        context.receipt_ns,
        u64::from(accepted_message(accepted).header.id.number),
    )?;
    apply_event(flights, &event)?;
    runtime.transfers.push(TransferRow {
        plan_id: context.plan_id,
        state: TransferState::Radar(state),
    });
    runtime.set_transfer_begun(context.key, context.plan_id, true);
    Ok(true)
}

fn answer_radar(
    runtime: &mut NamFlightRuntime,
    flights: &mut FlightDriver,
    accepted: &SessionAcceptedMessage,
    request: NamHandoffRequest,
) -> Result<bool, NamHandoffError> {
    let NamHandoffRequest { context, map } = request;
    let message = accepted_message(accepted);
    let reference = message.header.reference;
    let index = runtime
        .transfers
        .iter()
        .position(|row| {
            matches!(&row.state, TransferState::Radar(state) if Some(state.rti_id()) == reference)
        })
        .ok_or(NamHandoffError::UnknownHandoff)?;
    let Some(row) = runtime.transfers.get(index) else {
        return Err(NamHandoffError::UnknownHandoff);
    };
    let TransferState::Radar(held) = &row.state else {
        return Err(NamHandoffError::UnknownHandoff);
    };
    if held.key() != context.key || row.plan_id != context.plan_id {
        return Err(NamHandoffError::IdentityMismatch);
    }
    let plan_id = row.plan_id;
    let mut next = held.clone();
    let event = receive_response(
        accepted,
        &mut next,
        map.rla_route,
        context.source_ns,
        context.receipt_ns,
        u64::from(message.header.id.number),
    )?;
    let operation = event.as_ref().map(|event| {
        apply_event(flights, event)?;
        Ok::<_, NamHandoffError>(handoff_operation(event))
    });
    let operation = operation.transpose()?.flatten();
    if next.is_closed() {
        runtime.transfers.remove(index);
        // A handoff that ended without the target's acceptance leaves the flight as it was
        // before the transfer began: an RTA from the origin retracts and an LRM fails it.
        if matches!(
            operation,
            Some(HandoffOperation::Retract | HandoffOperation::Fail)
        ) {
            runtime.set_transfer_begun(context.key, plan_id, false);
        }
    } else if let Some(row) = runtime.transfers.get_mut(index) {
        row.state = TransferState::Radar(next);
    }
    Ok(event.is_some())
}

fn handoff_operation(event: &NormalizedEvent) -> Option<HandoffOperation> {
    match event.kind {
        EventKind::Flight(FlightOperation::HandoffByKey { operation, .. }) => Some(operation),
        _ => None,
    }
}

fn open_procedure(
    runtime: &mut NamFlightRuntime,
    flights: &mut FlightDriver,
    accepted: &SessionAcceptedMessage,
    request: NamHandoffRequest,
) -> Result<bool, NamHandoffError> {
    let NamHandoffRequest { context, map } = request;
    if runtime.transfers.len() >= MAX_NAM_TRANSFERS {
        return Err(NamHandoffError::TableFull);
    }
    if runtime.transfer_index_for_flight(context.key).is_some() {
        return Err(NamHandoffError::InvalidTransition);
    }
    let message = accepted_message(accepted);
    // The TOC names the flight by Fields 07, 13 and 16, which are the held plan's own.
    let Some(plan) = runtime
        .plan_index(context.key, context.plan_id)
        .and_then(|index| runtime.plans.get(index))
        .filter(|plan| !plan.cancelled)
    else {
        return Err(NamHandoffError::UnknownPlan);
    };
    let naming = flight_naming(message)?;
    let callsign_matches = plan.callsign == [0; aircraft::CALLSIGN_BYTES]
        || aircraft::message_callsign(message) == Some(plan.callsign);
    if !callsign_matches
        || naming.departure != plan.departure_airport
        || naming.destination != plan.destination_airport
    {
        return Err(NamHandoffError::IdentityMismatch);
    }
    let (state, event) = receive_toc(
        accepted,
        TocTarget {
            key: context.key,
            origin_unit: map.origin_unit,
            destination_unit: map.destination_unit,
        },
        context.source_ns,
        context.receipt_ns,
        u64::from(message.header.id.number),
    )?;
    apply_event(flights, &event)?;
    runtime.transfers.push(TransferRow {
        plan_id: context.plan_id,
        state: TransferState::Procedure(state),
    });
    runtime.set_transfer_begun(context.key, context.plan_id, true);
    Ok(true)
}

fn take_procedure(
    runtime: &mut NamFlightRuntime,
    flights: &mut FlightDriver,
    accepted: &SessionAcceptedMessage,
    request: NamHandoffRequest,
) -> Result<bool, NamHandoffError> {
    let NamHandoffRequest { context, .. } = request;
    let message = accepted_message(accepted);
    let reference = message.header.reference;
    let index = runtime
        .transfers
        .iter()
        .position(|row| {
            matches!(&row.state, TransferState::Procedure(state) if Some(state.first_message()) == reference)
        })
        .ok_or(NamHandoffError::UnknownHandoff)?;
    let Some(row) = runtime.transfers.get(index) else {
        return Err(NamHandoffError::UnknownHandoff);
    };
    let TransferState::Procedure(held) = &row.state else {
        return Err(NamHandoffError::UnknownHandoff);
    };
    if held.key() != context.key || row.plan_id != context.plan_id {
        return Err(NamHandoffError::IdentityMismatch);
    }
    let mut next = held.clone();
    let event = receive_aoc(
        accepted,
        &mut next,
        context.source_ns,
        context.receipt_ns,
        u64::from(message.header.id.number),
    )?;
    apply_event(flights, &event)?;
    // The transfer is done: its row is freed, and the plan keeps that its flight was handed over.
    runtime.transfers.remove(index);
    Ok(true)
}
