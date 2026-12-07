//! Session-admitted NAM point-out bridge into the point-out book (NAS-IC-21009205 Rev G Part II
//! 3.7, POI, PLA, POA and POJ), beside [`crate::nam_handoff`].
//!
//! Callers supply the exact flight subject and the endpoint-unit mapping; nothing here infers
//! identity from Field 07's SSR code or the callsign. A POI opens a point-out from the origin's
//! unit to the destination's, a POA approves it and a POJ refuses it, through the same book
//! transitions as the controller's entries (OA-FLT-068 to OA-FLT-071). The ICD gives a point-out no
//! cancel and no timeout of its own: neither is mapped or synthesized here, and the book's own
//! 60 s expiry (OpenATCA's value) ends an unanswered one. Every refusal leaves the book as it was.

use crate::nam_handoff::{
    accepted_answers_poi, accepted_delivery_seq, accepted_message, destination,
    SessionAcceptedMessage,
};
use oa_flight::{
    po_approve, po_refuse, po_request_during, PoRefusal, PoSubject, PoTransition, PointOutBook,
};
use oa_nam::{session, Kind, MsgId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamPointOutError {
    SessionNotAdmitted,
    UnexpectedKind,
    MissingDestination,
    IdentityMismatch,
    ReferenceMismatch,
    WrongPeer,
    InvalidTransition,
    ClosedPointOut,
    InvalidTime,
    InvalidSequence,
    /// The point-out book refused, with its own reason.
    Book(PoRefusal),
}

/// A caller-provided association for a newly received POI: the exact flight and the two units.
/// `handoff` is the flight's handoff state now (0 is none), so the point-out ends if it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoiTarget {
    pub subject: PoSubject,
    pub handoff: u8,
    pub expected_destination_sector: Option<[u8; 2]>,
    pub origin_unit: [u8; 8],
    pub destination_unit: [u8; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointOutPhase {
    Open,
    Acknowledged,
    Closed,
}

/// An accepted POI and where its point-out stands, kept by the caller beside the book.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointOutState {
    target: PoiTarget,
    poi_id: MsgId,
    origin: [u8; 4],
    destination: [u8; 4],
    phase: PointOutPhase,
}

impl PointOutState {
    /// Exact message identifier of the POI this state was created from.
    pub const fn poi_id(&self) -> MsgId {
        self.poi_id
    }
}

/// The capture time and sequence an event needs: whole milliseconds, receipt not before source,
/// a nonzero sequence. Returns the receipt time in milliseconds for the book.
fn check_time(source_ns: i64, receipt_ns: i64, sequence: u64) -> Result<i64, NamPointOutError> {
    if source_ns < 0
        || receipt_ns < source_ns
        || source_ns % 1_000_000 != 0
        || receipt_ns % 1_000_000 != 0
    {
        return Err(NamPointOutError::InvalidTime);
    }
    if sequence == 0 {
        return Err(NamPointOutError::InvalidSequence);
    }
    Ok(receipt_ns / 1_000_000)
}

/// A POI, POA or POJ must be an application delivery in order or with a visible gap, and a PLA the
/// session's correlated answer to the POI it sent.
fn admitted(accepted: &SessionAcceptedMessage) -> Result<(), NamPointOutError> {
    if accepted_message(accepted).header.kind == Kind::Pla {
        return if accepted_answers_poi(accepted) {
            Ok(())
        } else {
            Err(NamPointOutError::SessionNotAdmitted)
        };
    }
    match accepted_delivery_seq(accepted) {
        Some(session::Seq::First | session::Seq::InOrder | session::Seq::Gap(_)) => Ok(()),
        _ => Err(NamPointOutError::SessionNotAdmitted),
    }
}

/// Opens the point-out a session-admitted POI asks for. The header facility and Field 31 must
/// agree, and Field 31's sector must be the one the caller expects for the destination unit.
pub fn receive_poi(
    accepted: &SessionAcceptedMessage,
    target: PoiTarget,
    book: &mut PointOutBook,
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
) -> Result<(PointOutState, PoTransition), NamPointOutError> {
    admitted(accepted)?;
    let message = accepted_message(accepted);
    if message.header.kind != Kind::Poi {
        return Err(NamPointOutError::UnexpectedKind);
    }
    let now_ms = check_time(source_ns, receipt_ns, sequence)?;
    let f31 = destination(message).map_err(|_| NamPointOutError::MissingDestination)?;
    if message.header.id.receiver.0 != f31.facility.0
        || message.header.id.sender.0 == f31.facility.0
        || f31.sector != target.expected_destination_sector
    {
        return Err(NamPointOutError::IdentityMismatch);
    }
    let mut next = book.clone();
    let done = po_request_during(
        &mut next,
        target.subject,
        target.origin_unit,
        target.destination_unit,
        target.handoff,
        now_ms,
    )
    .map_err(NamPointOutError::Book)?;
    *book = next;
    Ok((
        PointOutState {
            target,
            poi_id: message.header.id,
            origin: message.header.id.sender.0,
            destination: f31.facility.0,
            phase: PointOutPhase::Open,
        },
        done,
    ))
}

/// Applies the destination's answer to the open POI. A PLA acknowledges it and changes nothing in
/// the book; its sector must be the one the POI named, because the book cannot re-aim an open
/// point-out. A POA approves and a POJ refuses, each closing the state. Anything from another
/// peer, for another POI, out of order or after the close is refused with the state and the book
/// as they were.
pub fn receive_answer(
    accepted: &SessionAcceptedMessage,
    state: &mut PointOutState,
    book: &mut PointOutBook,
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
) -> Result<Option<PoTransition>, NamPointOutError> {
    admitted(accepted)?;
    if state.phase == PointOutPhase::Closed {
        return Err(NamPointOutError::ClosedPointOut);
    }
    let message = accepted_message(accepted);
    if message.header.reference != Some(state.poi_id) {
        return Err(NamPointOutError::ReferenceMismatch);
    }
    if !matches!(message.header.kind, Kind::Pla | Kind::Poa | Kind::Poj) {
        return Err(NamPointOutError::UnexpectedKind);
    }
    let id = message.header.id;
    if id.sender.0 != state.destination || id.receiver.0 != state.origin {
        return Err(NamPointOutError::WrongPeer);
    }
    let now_ms = check_time(source_ns, receipt_ns, sequence)?;
    let f31 = destination(message).map_err(|_| NamPointOutError::MissingDestination)?;
    // A POI that named no sector leaves the answer's sector unchecked.
    let sector_differs = state
        .target
        .expected_destination_sector
        .is_some_and(|expected| f31.sector != Some(expected));
    if f31.facility.0 != state.destination || sector_differs {
        return Err(NamPointOutError::IdentityMismatch);
    }
    if message.header.kind == Kind::Pla {
        if state.phase != PointOutPhase::Open {
            return Err(NamPointOutError::InvalidTransition);
        }
        state.phase = PointOutPhase::Acknowledged;
        return Ok(None);
    }
    let mut next = book.clone();
    let done = if message.header.kind == Kind::Poa {
        po_approve(
            &mut next,
            &state.target.subject,
            &state.target.destination_unit,
            now_ms,
        )
    } else {
        po_refuse(
            &mut next,
            &state.target.subject,
            &state.target.destination_unit,
            now_ms,
        )
    }
    .map_err(NamPointOutError::Book)?;
    *book = next;
    state.phase = PointOutPhase::Closed;
    Ok(Some(done))
}
