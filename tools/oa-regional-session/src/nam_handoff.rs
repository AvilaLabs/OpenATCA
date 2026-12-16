//! Session-admitted NAM handoff bridge into the regional flight-table adapter (NAS-IC-21009205
//! Rev G Part II §§3.6.1–3.6.4 and B.1.8.1–.3).
//!
//! The ingress owns framing and feeds parsed headers to `oa_nam`'s session state machine; only
//! session-admitted application messages become opaque mapper tokens. Callers supply the explicit
//! flight key and endpoint-unit mapping. It does not infer flight identity from callsign, facility,
//! or route.
//! NAM carries no absolute event timestamp; supplied source/receipt times are external capture
//! metadata and must be equal when no independent source clock exists. No RTI/RTA decision timeout
//! is synthesized (Part III §6.1 gives transport/flight-plan response limits, not one).

use crate::input::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind,
};
use oa_flight::FlightKey;
use oa_nam::{frame::unframe, parse, session, Field31, Kind, Message, MsgId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamHandoffError {
    InvalidFrame,
    InvalidMessage,
    UnexpectedKind,
    MissingDestination,
    IdentityMismatch,
    ReferenceMismatch,
    WrongPeer,
    MissingRoutingMap,
    RoutingMismatch,
    InvalidTransition,
    ClosedHandoff,
    InvalidTime,
    InvalidSequence,
    SessionNotAdmitted,
    SequenceGapCountOverflow,
    /// A response, TOC or AOC for a handoff or transfer the runtime does not hold.
    UnknownHandoff,
    /// The runtime holds as many open handoffs and transfers as it can.
    TableFull,
    /// A TOC or AOC without the aircraft identification, departure or destination that names the
    /// flight (Fields 07, 13 and 16).
    MissingIdentification,
    /// A TOC for a flight with no held plan, or with a cancelled one.
    UnknownPlan,
    /// A handoff message whose capture context is not a valid one.
    InvalidContext,
    /// The flight table refused the operation the message maps to.
    FlightRefused,
}

/// The only frame-to-message ingress. The NAM session owns the framed bytes' header admission,
/// peer check, response correlation, and sequence classification before a handoff mapper sees
/// a message.
#[derive(Clone, Debug)]
// A7.2: cold shell adapter state, containing one bounded oa-nam session.
pub struct NamSessionIngress {
    config: session::Config,
    state: session::Session,
    sequence_gap_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamAdmission {
    Deliver(session::Seq),
    CorrelatedRtiResponse,
    /// A PLA the session correlated to the outstanding POI it answers.
    CorrelatedPoiResponse,
    /// A message this centre sent to the peer over the active session, given to the runtime so
    /// that a handoff or transfer completes from either side. It carries no delivery number.
    Sent,
}

/// Opaque token proving a complete frame was parsed and admitted by `oa-nam::session::step`.
/// Its fields are private so callers cannot construct a raw-message bypass.
#[derive(Clone, Debug)]
pub struct SessionAcceptedMessage {
    message: Message,
    admission: NamAdmission,
}

/// Read the parsed message carried by an opaque token; callers still cannot construct tokens.
/// Whether the token is a PLA the session correlated to an outstanding POI.
pub const fn accepted_answers_poi(accepted: &SessionAcceptedMessage) -> bool {
    matches!(accepted.admission, NamAdmission::CorrelatedPoiResponse)
}

/// Whether the token is a message this centre sent (see [`nam_session_ingress_sent`]).
pub const fn accepted_is_sent(accepted: &SessionAcceptedMessage) -> bool {
    matches!(accepted.admission, NamAdmission::Sent)
}

pub const fn accepted_message(accepted: &SessionAcceptedMessage) -> &Message {
    &accepted.message
}

/// Return a delivery classification for application messages; correlated protocol responses
/// intentionally return `None` because they are admitted by response correlation instead.
pub const fn accepted_delivery_seq(accepted: &SessionAcceptedMessage) -> Option<session::Seq> {
    match accepted.admission {
        NamAdmission::Deliver(seq) => Some(seq),
        NamAdmission::CorrelatedRtiResponse
        | NamAdmission::CorrelatedPoiResponse
        | NamAdmission::Sent => None,
    }
}

/// The token for a message this centre sends to the peer: one framed message from the local
/// facility to the peer, sent while the session is active. It is the counterpart of
/// [`nam_session_ingress_receive`] for the other direction, so a TOC, an AOC, an RLA, an RTA or
/// an RTI that this centre sends reaches the same handoff table as the peer's. It does not move
/// the session, and the runtime moves no inbound cursor for it.
pub fn nam_session_ingress_sent(
    ingress: &NamSessionIngress,
    bytes: &[u8],
) -> Result<SessionAcceptedMessage, NamHandoffError> {
    let message = parse_one_frame(bytes)?;
    let id = message.header.id;
    if id.sender != ingress.config.local || id.receiver != ingress.config.peer {
        return Err(NamHandoffError::WrongPeer);
    }
    if ingress.state.state != session::State::Active {
        return Err(NamHandoffError::SessionNotAdmitted);
    }
    Ok(SessionAcceptedMessage {
        message,
        admission: NamAdmission::Sent,
    })
}

#[derive(Clone, Debug)]
pub struct NamIngressResult {
    pub accepted: Option<SessionAcceptedMessage>,
    pub actions: session::Actions,
    /// Cumulative count of application deliveries classified by NAM as sequence gaps.
    pub sequence_gap_count: u64,
}

pub const fn nam_session_ingress_new(config: session::Config) -> NamSessionIngress {
    NamSessionIngress {
        config,
        state: session::new_session(),
        sequence_gap_count: 0,
    }
}

pub const fn nam_session_ingress_state(ingress: &NamSessionIngress) -> session::Session {
    ingress.state
}

pub const fn nam_session_ingress_sequence_gap_count(ingress: &NamSessionIngress) -> u64 {
    ingress.sequence_gap_count
}

/// Drive local events through the NAM state machine. `Received` is forbidden here; inbound
/// frames must use `nam_session_ingress_receive` so callers cannot bypass parsing or peer checks.
pub fn nam_session_ingress_local_event(
    ingress: &mut NamSessionIngress,
    event: session::Event,
    now_ms: u64,
) -> Result<session::Actions, NamHandoffError> {
    if matches!(event, session::Event::Received(_)) {
        return Err(NamHandoffError::SessionNotAdmitted);
    }
    let (next, actions) = session::step(&ingress.config, ingress.state, event, now_ms);
    ingress.state = next;
    if actions.dropped != 0 {
        return Err(NamHandoffError::SessionNotAdmitted);
    }
    Ok(actions)
}

/// Parse one exact framed message, run the public NAM session state machine, and only create a
/// mapper token for `Deliver` or a response correlated to an outstanding local RTI.
pub fn nam_session_ingress_receive(
    ingress: &mut NamSessionIngress,
    bytes: &[u8],
    now_ms: u64,
) -> Result<NamIngressResult, NamHandoffError> {
    let message = parse_one_frame(bytes)?;
    let (next, actions) = session::step(
        &ingress.config,
        ingress.state,
        session::Event::Received(message.header),
        now_ms,
    );
    ingress.state = next;
    if actions.dropped != 0 {
        return Err(NamHandoffError::SessionNotAdmitted);
    }
    let delivered_seq = actions.as_slice().iter().find_map(|action| match action {
        session::Action::Deliver { seq, .. } => Some(*seq),
        _ => None,
    });
    if matches!(delivered_seq, Some(session::Seq::Gap(_))) {
        ingress.sequence_gap_count = ingress
            .sequence_gap_count
            .checked_add(1)
            .ok_or(NamHandoffError::SequenceGapCountOverflow)?;
    }
    let admission = match actions.as_slice() {
        [session::Action::Deliver { header, seq }] if *header == message.header => {
            Some(NamAdmission::Deliver(*seq))
        }
        [session::Action::Response {
            header,
            answers: Kind::Rti,
        }] if *header == message.header && matches!(message.header.kind, Kind::Rla | Kind::Lrm) => {
            Some(NamAdmission::CorrelatedRtiResponse)
        }
        [session::Action::Response {
            header,
            answers: Kind::Poi,
        }] if *header == message.header && message.header.kind == Kind::Pla => {
            Some(NamAdmission::CorrelatedPoiResponse)
        }
        _ => None,
    };
    let accepted = admission.map(|admission| SessionAcceptedMessage { message, admission });
    Ok(NamIngressResult {
        accepted,
        actions,
        sequence_gap_count: ingress.sequence_gap_count,
    })
}

/// A concrete caller-provided association. `key` must be the full existing `oa-flight` key;
/// units are configured endpoint identities, never padded from a facility code by this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtiBinding {
    key: FlightKey,
    rti_id: MsgId,
    origin: [u8; 4],
    destination: [u8; 4],
    origin_unit: [u8; 8],
    destination_unit: [u8; 8],
}

/// Accepted RTI plus the flight-side handoff phase. NAM sequence state remains owned by the
/// associated `NamSessionIngress` rather than a second adapter cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffState {
    binding: RtiBinding,
    phase: HandoffPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffPhase {
    AwaitingResponse,
    Routed,
    Closed,
}

impl HandoffState {
    /// Exact message identifier of the RTI this state was created from.
    pub const fn rti_id(&self) -> MsgId {
        self.binding.rti_id
    }

    /// The full flight key the handoff was bound to.
    pub const fn key(&self) -> FlightKey {
        self.binding.key
    }

    /// Whether the handoff has ended (an RTA, accepted or retracted, or an LRM): nothing more is
    /// taken for it.
    pub fn is_closed(&self) -> bool {
        self.phase == HandoffPhase::Closed
    }
}

/// Caller-supplied exact target and unit mapping for a newly received RTI. The caller must
/// obtain `key` from its existing flight identity binding, not a callsign-only search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtiTarget {
    pub key: FlightKey,
    pub expected_destination_sector: Option<[u8; 2]>,
    pub origin_unit: [u8; 8],
    pub destination_unit: [u8; 8],
}

/// Exact endpoint configuration for the sector named by an RLA's Field 31.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RlaRoute {
    pub facility: [u8; 4],
    pub sector: Option<[u8; 2]>,
    pub unit: [u8; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NamEventTime {
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
}

/// The capture time and sequence an event needs: whole milliseconds, receipt not before source,
/// a nonzero sequence and a named sender.
fn check_time(message: &Message, time: NamEventTime) -> Result<(), NamHandoffError> {
    if time.source_ns < 0
        || time.receipt_ns < time.source_ns
        || time.source_ns % 1_000_000 != 0
        || time.receipt_ns % 1_000_000 != 0
    {
        return Err(NamHandoffError::InvalidTime);
    }
    if time.sequence == 0 || message.header.id.sender.0 == [0; 4] {
        return Err(NamHandoffError::InvalidSequence);
    }
    Ok(())
}

fn event(
    message: &Message,
    key: FlightKey,
    operation: HandoffOperation,
    from_unit: [u8; 8],
    to_unit: [u8; 8],
    time: NamEventTime,
) -> Result<NormalizedEvent, NamHandoffError> {
    check_time(message, time)?;
    Ok(NormalizedEvent {
        receipt_ns: time.receipt_ns,
        input_receipt_ns: time.receipt_ns,
        source_ns: time.source_ns,
        sequence: time.sequence,
        source_message_id: None,
        source: SourceKind::Flight,
        // NAM does not carry GUFI. The exact key is carried by HandoffByKey instead.
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0,
        },
        centre: message.header.id.sender.0,
        kind: EventKind::Flight(FlightOperation::HandoffByKey {
            key,
            operation,
            from_unit,
            to_unit,
        }),
    })
}

fn parse_one_frame(bytes: &[u8]) -> Result<Message, NamHandoffError> {
    let (message, consumed) = unframe(bytes)
        .map_err(|_| NamHandoffError::InvalidFrame)?
        .ok_or(NamHandoffError::InvalidFrame)?;
    if consumed != bytes.len() {
        return Err(NamHandoffError::InvalidFrame);
    }
    parse(message).map_err(|_| NamHandoffError::InvalidMessage)
}

pub(crate) fn destination(message: &Message) -> Result<Field31, NamHandoffError> {
    message
        .f31
        .clone()
        .ok_or(NamHandoffError::MissingDestination)
}

/// Translate an encoded+framed RTI using an explicit full-key binding. The returned binding is
/// required for later RLA/RTA/LRM matching. Header facility and Field 31 must agree exactly.
pub fn receive_rti(
    accepted: &SessionAcceptedMessage,
    target: RtiTarget,
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
) -> Result<(HandoffState, NormalizedEvent), NamHandoffError> {
    let message = &accepted.message;
    match accepted.admission {
        NamAdmission::Deliver(
            session::Seq::First | session::Seq::InOrder | session::Seq::Gap(_),
        ) => {}
        NamAdmission::Deliver(session::Seq::Duplicate) => {
            return Err(NamHandoffError::SessionNotAdmitted)
        }
        NamAdmission::Sent => {}
        NamAdmission::CorrelatedRtiResponse | NamAdmission::CorrelatedPoiResponse => {
            return Err(NamHandoffError::SessionNotAdmitted)
        }
    }
    if message.header.kind != Kind::Rti {
        return Err(NamHandoffError::UnexpectedKind);
    }
    let f31 = destination(message)?;
    if message.header.id.receiver.0 != f31.facility.0
        || message.header.id.sender.0 == f31.facility.0
        || f31.sector != target.expected_destination_sector
    {
        return Err(NamHandoffError::IdentityMismatch);
    }
    let binding = RtiBinding {
        key: target.key,
        rti_id: message.header.id,
        origin: message.header.id.sender.0,
        destination: f31.facility.0,
        origin_unit: target.origin_unit,
        destination_unit: target.destination_unit,
    };
    let output = event(
        message,
        binding.key,
        HandoffOperation::Offer,
        binding.origin_unit,
        binding.destination_unit,
        NamEventTime {
            source_ns,
            receipt_ns,
            sequence,
        },
    )?;
    Ok((
        HandoffState {
            binding,
            phase: HandoffPhase::AwaitingResponse,
        },
        output,
    ))
}

/// Translate a response to one exact pending RTI. RLA is only OP_HO_UPDATE; target-origin RTA
/// is acceptance; initiator-origin RTA is retraction; a target LRM is failure. RTU has no
/// ownership operation and returns `None`. Timeout is intentionally not synthesized here.
pub fn receive_response(
    accepted: &SessionAcceptedMessage,
    state: &mut HandoffState,
    rla_route: Option<RlaRoute>,
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
) -> Result<Option<NormalizedEvent>, NamHandoffError> {
    let binding = state.binding;
    if state.phase == HandoffPhase::Closed {
        return Err(NamHandoffError::ClosedHandoff);
    }
    let message = &accepted.message;
    match (message.header.kind, accepted.admission) {
        (Kind::Rla | Kind::Lrm, NamAdmission::CorrelatedRtiResponse) => {}
        (Kind::Rla | Kind::Lrm | Kind::Rta | Kind::Rtu, NamAdmission::Sent) => {}
        (
            Kind::Rta | Kind::Rtu,
            NamAdmission::Deliver(
                session::Seq::First | session::Seq::InOrder | session::Seq::Gap(_),
            ),
        ) => {}
        (_, NamAdmission::Deliver(session::Seq::Duplicate)) => {
            return Err(NamHandoffError::SessionNotAdmitted)
        }
        _ => return Err(NamHandoffError::SessionNotAdmitted),
    }
    if message.header.reference != Some(binding.rti_id) {
        return Err(NamHandoffError::ReferenceMismatch);
    }
    let id = message.header.id;
    let (operation, expected_sender, expected_receiver) = match message.header.kind {
        Kind::Rla => (
            Some(HandoffOperation::Update),
            binding.destination,
            binding.origin,
        ),
        Kind::Rta if id.sender.0 == binding.destination => (
            Some(HandoffOperation::Accept),
            binding.destination,
            binding.origin,
        ),
        Kind::Rta if id.sender.0 == binding.origin => (
            Some(HandoffOperation::Retract),
            binding.origin,
            binding.destination,
        ),
        Kind::Lrm => (
            Some(HandoffOperation::Fail),
            binding.destination,
            binding.origin,
        ),
        Kind::Rtu => (None, binding.origin, binding.destination),
        _ => return Err(NamHandoffError::UnexpectedKind),
    };
    if id.sender.0 != expected_sender || id.receiver.0 != expected_receiver {
        return Err(NamHandoffError::WrongPeer);
    }
    match message.header.kind {
        Kind::Rta if id.sender.0 == binding.destination && state.phase != HandoffPhase::Routed => {
            return Err(NamHandoffError::InvalidTransition);
        }
        Kind::Rtu if state.phase != HandoffPhase::Routed => {
            return Err(NamHandoffError::InvalidTransition);
        }
        _ => {}
    }
    let routed_unit = if message.header.kind == Kind::Rla {
        let mapped = rla_route.ok_or(NamHandoffError::MissingRoutingMap)?;
        let f31 = destination(message)?;
        if mapped.facility != f31.facility.0 || mapped.sector != f31.sector {
            return Err(NamHandoffError::RoutingMismatch);
        }
        Some(mapped.unit)
    } else {
        if rla_route.is_some() {
            return Err(NamHandoffError::RoutingMismatch);
        }
        None
    };
    let translated = operation
        .map(|operation| {
            event(
                message,
                binding.key,
                operation,
                binding.origin_unit,
                routed_unit.unwrap_or(binding.destination_unit),
                NamEventTime {
                    source_ns,
                    receipt_ns,
                    sequence,
                },
            )
        })
        .transpose()?;
    if operation.is_none() && (source_ns < 0 || receipt_ns < source_ns || sequence == 0) {
        return Err(NamHandoffError::InvalidTime);
    }
    if let Some(unit) = routed_unit {
        state.binding.destination_unit = unit;
        state.phase = HandoffPhase::Routed;
    }
    if matches!(message.header.kind, Kind::Rta | Kind::Lrm) {
        state.phase = HandoffPhase::Closed;
    }
    Ok(translated)
}

/// The flight a TOC or AOC names by its Fields 07, 13 and 16 (the aircraft identification, the
/// departure aerodrome and the destination aerodrome), which every message of a flight repeats
/// (NAS-IC-21009205 Rev G, Part II 3.8.1 Table 26 and 3.8.2 Table 27, Appendix B B.1.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlightNaming {
    pub acid: String,
    pub departure: [u8; 4],
    pub destination: [u8; 4],
}

/// The flight a TOC or AOC names, or why it names none.
pub fn flight_naming(message: &Message) -> Result<FlightNaming, NamHandoffError> {
    let acid = match message.f07.as_ref().map(|field| &field.ident) {
        Some(oa_nam::model::Ident::Acid(text)) => text.clone(),
        _ => return Err(NamHandoffError::MissingIdentification),
    };
    let departure = message
        .f13
        .map(|field| field.aerodrome.0)
        .ok_or(NamHandoffError::MissingIdentification)?;
    let destination = message
        .f16
        .as_ref()
        .map(|field| field.aerodrome.0)
        .ok_or(NamHandoffError::MissingIdentification)?;
    Ok(FlightNaming {
        acid,
        departure,
        destination,
    })
}

/// The procedural transfer of control (a TOC and the AOC that answers it), which the ICD gives as
/// an alternative to the radar handoff for procedural operations, not a step after one
/// (NAS-IC-21009205 Rev G, Part II 3.8 and Appendix B B.1.3 and the note to Table B-1). A TOC
/// from the origin proposes the transfer; an AOC from the receiving unit, in response to it,
/// indicates acceptance of control. Both carry in Field 03(c) the number of the first message
/// sent for the flight, and name the flight by Fields 07, 13 and 16.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcedureState {
    binding: ProcedureBinding,
    phase: ProcedurePhase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProcedureBinding {
    key: FlightKey,
    /// The first message sent for the flight, the reference both messages carry.
    first: MsgId,
    origin: [u8; 4],
    destination: [u8; 4],
    origin_unit: [u8; 8],
    destination_unit: [u8; 8],
    naming: FlightNaming,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcedurePhase {
    AwaitingAoc,
    Done,
}

impl ProcedureState {
    /// The first message sent for the flight, which the TOC and the AOC both reference.
    pub const fn first_message(&self) -> MsgId {
        self.binding.first
    }

    /// The full flight key the transfer was bound to.
    pub const fn key(&self) -> FlightKey {
        self.binding.key
    }

    /// The flight the TOC named.
    pub const fn naming(&self) -> &FlightNaming {
        &self.binding.naming
    }

    /// Whether the AOC has been taken: nothing more is taken for it.
    pub fn is_done(&self) -> bool {
        self.phase == ProcedurePhase::Done
    }
}

/// Caller-supplied exact flight and unit mapping for a TOC, as for an RTI: the caller obtains
/// `key` from its existing flight identity binding, never from the callsign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TocTarget {
    pub key: FlightKey,
    pub origin_unit: [u8; 8],
    pub destination_unit: [u8; 8],
}

fn deliverable(accepted: &SessionAcceptedMessage) -> Result<(), NamHandoffError> {
    match accepted.admission {
        NamAdmission::Deliver(
            session::Seq::First | session::Seq::InOrder | session::Seq::Gap(_),
        )
        | NamAdmission::Sent => Ok(()),
        _ => Err(NamHandoffError::SessionNotAdmitted),
    }
}

/// Translate a session-admitted TOC: the origin proposes the transfer of control to the target.
/// It maps to the offer of the flight table, from the origin's unit to the target's, the same
/// state a radar handoff offer leaves; the flight is then the origin's until the target's AOC.
pub fn receive_toc(
    accepted: &SessionAcceptedMessage,
    target: TocTarget,
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
) -> Result<(ProcedureState, NormalizedEvent), NamHandoffError> {
    deliverable(accepted)?;
    let message = &accepted.message;
    if message.header.kind != Kind::Toc {
        return Err(NamHandoffError::UnexpectedKind);
    }
    let first = message
        .header
        .reference
        .ok_or(NamHandoffError::ReferenceMismatch)?;
    let id = message.header.id;
    if id.sender.0 == id.receiver.0 {
        return Err(NamHandoffError::IdentityMismatch);
    }
    let naming = flight_naming(message)?;
    let output = event(
        message,
        target.key,
        HandoffOperation::Offer,
        target.origin_unit,
        target.destination_unit,
        NamEventTime {
            source_ns,
            receipt_ns,
            sequence,
        },
    )?;
    Ok((
        ProcedureState {
            binding: ProcedureBinding {
                key: target.key,
                first,
                origin: id.sender.0,
                destination: id.receiver.0,
                origin_unit: target.origin_unit,
                destination_unit: target.destination_unit,
                naming,
            },
            phase: ProcedurePhase::AwaitingAoc,
        },
        output,
    ))
}

/// Translate a session-admitted AOC, in response to the TOC the state was made from: the target
/// accepts control, which is the take of the flight table, the target's unit becoming the owner.
/// It must come from the target to the origin, carry the TOC's reference and name the flight the
/// TOC named. Anything else is refused with the state as it was.
pub fn receive_aoc(
    accepted: &SessionAcceptedMessage,
    state: &mut ProcedureState,
    source_ns: i64,
    receipt_ns: i64,
    sequence: u64,
) -> Result<NormalizedEvent, NamHandoffError> {
    deliverable(accepted)?;
    if state.phase == ProcedurePhase::Done {
        return Err(NamHandoffError::ClosedHandoff);
    }
    let binding = &state.binding;
    let message = &accepted.message;
    if message.header.kind != Kind::Aoc {
        return Err(NamHandoffError::UnexpectedKind);
    }
    if message.header.reference != Some(binding.first) {
        return Err(NamHandoffError::ReferenceMismatch);
    }
    let id = message.header.id;
    if id.sender.0 != binding.destination || id.receiver.0 != binding.origin {
        return Err(NamHandoffError::WrongPeer);
    }
    if flight_naming(message)? != binding.naming {
        return Err(NamHandoffError::IdentityMismatch);
    }
    let output = event(
        message,
        binding.key,
        HandoffOperation::Take,
        binding.origin_unit,
        binding.destination_unit,
        NamEventTime {
            source_ns,
            receipt_ns,
            sequence,
        },
    )?;
    state.phase = ProcedurePhase::Done;
    Ok(output)
}
