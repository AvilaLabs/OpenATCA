//! The link to one neighbouring facility: its state, the exchanges waiting for an answer, their
//! time-outs and retries, and the counters of what happened (OA-IFC-008 to OA-IFC-020).
//!
//! The link is a pure state machine. The caller gives it the time in milliseconds and the bytes
//! that arrived, and takes what it must send and what happened from an [`Outbox`]. It reads no
//! clock, opens no socket and allocates nothing: every table is fixed.
//!
//! Time-outs and retries, and where each comes from:
//!
//! * A handoff message waits [`TRANSFER_REPLY_MS`] for its logical answer. NAS-IC-21009205 Rev G
//!   Part III 6.1: "For messages involving transfer of control and surveillance data (e.g. RTI,
//!   RTA, and RTU) ... Communication across the interface shall be less than six seconds maximum."
//! * A plan waits [`PLAN_REPLY_MS`]. Part III 6.1: for flight planning messages the response time
//!   "shall be under 60 seconds at least 99% of the time" and transfer of control by procedure
//!   "operate[s] under the same response requirements as flight planning messages".
//! * A point-out message waits [`POINT_OUT_REPLY_MS`], ours: the ICD gives the point out no time.
//! * A message with no answer is sent again, with the same number, [`RETRIES`] times: B.1.7.2
//!   "a unit may optionally choose to resend the original message--using the same message number
//!   -- a VSP number of times before declaring failure". The ICD gives no number; the figure is ours.
//! * The link is probed after [`ALIVE_IDLE_MS`] of silence, or of no sign that the neighbour
//!   hears us, and lost after [`ALIVE_MISSES`] probes with no answer within [`ALIVE_REPLY_MS`]
//!   each: B.1.6 gives an ASM "after a mutually agreed
//!   time" and "a specified time" to answer; the figures are ours and their sum is well inside the
//!   60 s of NAS-IC-82422100 3.2.2.2 ("designed to detect and recover from failures within 60 seconds").

use crate::message::{
    generation, message_valid, session_of, AckState, Body, FlightId, Generation, HandoffId, Header,
    Held, Kind, Message, RejectReason, Target, Unit, NO_SECTOR, NUMBER_MODULUS,
};
use crate::wire::{decode, encode, peek_header, WireError, WIRE_MAX};

/// How long a handoff message waits for its logical answer (Part III 6.1: under six seconds).
pub const TRANSFER_REPLY_MS: i64 = 6_000;
/// How long a plan waits for its logical answer (Part III 6.1: under 60 seconds).
pub const PLAN_REPLY_MS: i64 = 60_000;
/// How long a point-out message waits for its logical answer (ours).
pub const POINT_OUT_REPLY_MS: i64 = 6_000;
/// How many times a message with no answer is sent again (ours).
pub const RETRIES: u8 = 2;
/// Silence after which the link is probed (ours).
pub const ALIVE_IDLE_MS: i64 = 5_000;
/// How long a probe waits for its answer (ours).
pub const ALIVE_REPLY_MS: i64 = 5_000;
/// Probes with no answer after which the link is lost (ours).
pub const ALIVE_MISSES: u8 = 2;
/// How long a request to open the link waits for its answer (ours).
pub const OPEN_RETRY_MS: i64 = 5_000;
/// Requests to open the link, the first included, before it is lost (ours).
pub const OPEN_TRIES: u8 = 3;
/// How often a lost link asks to open again (ours).
pub const REOPEN_MS: i64 = 10_000;
/// The longest the link may take to declare a silent neighbour lost (NAS-IC-82422100 3.2.2.2).
pub const DETECT_BOUND_MS: i64 = 60_000;

/// Exchanges waiting for an answer (ours: every one is a flight handed over or pointed out, and a
/// neighbour's share of a sector's traffic is a small part of the 64 transfers of OA-NAM).
pub const PENDING_CAP: usize = 32;
/// Requests received and kept so that a repeat is told from a new one (ours).
pub const INBOUND_CAP: usize = 32;
/// Earlier starts of the neighbour remembered, so a late frame of one is not taken for a new
/// start (ours).
const OLD_STARTS: usize = 4;
/// Messages one call can send.
pub const OUT_MESSAGES: usize = 8;
/// Events one call can report: every pending exchange failing at once, and the loss itself.
pub const OUT_EVENTS: usize = PENDING_CAP + 4;

/// Where the link stands. Only [`LinkState::Up`] carries traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// Not asked to open (or closed by the caller).
    Inactive,
    /// A request to open is out and not yet answered; the link has never been up since it was
    /// opened.
    Opening,
    Up,
    /// Was up, or failed to open: the link is not carrying traffic and is asking to open again.
    Lost,
}

/// Why a link was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossCause {
    /// The probes of a silent neighbour went unanswered.
    Silent,
    /// The requests to open went unanswered.
    OpenFailed,
    /// The neighbour asked to open again: it had lost the link.
    PeerLost,
    /// The neighbour has started again: it asked to open with a new start number, or with the
    /// number of an open link.
    Restarted,
}

/// Why an exchange failed with no answer from the neighbour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailCause {
    /// Sent and sent again, and never answered.
    NoAnswer,
    /// The link was lost while it waited.
    LinkLost,
    /// The caller closed the link while it waited.
    Closed,
}

/// What the neighbour answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Ack {
        state: AckState,
        routed: Option<Target>,
        /// The state or the route differs from what was sent (OA-IFC-014).
        differs: bool,
    },
    Reject(RejectReason),
}

/// Something that happened, for the caller to act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    LinkUp,
    LinkLost(LossCause),
    /// A request arrived and is waiting for [`Link::answer`].
    Request(Message),
    /// The neighbour stated what it holds of a flight.
    Stated(Message),
    /// A request arrived with no room to keep it, and was refused.
    NoRoom {
        kind: Kind,
        flight: FlightId,
    },
    /// The neighbour answered an exchange of ours.
    Answered {
        number: u16,
        kind: Kind,
        flight: FlightId,
        reply: Reply,
    },
    /// An exchange of ours ended with no answer.
    Failed {
        number: u16,
        kind: Kind,
        flight: FlightId,
        cause: FailCause,
    },
}

const NO_EVENT: Event = Event::LinkUp;

/// What one call to the link sends and reports. The caller reads it and calls [`Outbox::clear`].
#[derive(Clone, Debug)]
pub struct Outbox {
    messages: [Option<Message>; OUT_MESSAGES],
    events: [Event; OUT_EVENTS],
    n_messages: usize,
    n_events: usize,
    /// Messages and events that did not fit and were lost: nonzero is a defect to report.
    pub dropped: u64,
}

impl Default for Outbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Outbox {
    pub const fn new() -> Self {
        Self {
            messages: [None; OUT_MESSAGES],
            events: [NO_EVENT; OUT_EVENTS],
            n_messages: 0,
            n_events: 0,
            dropped: 0,
        }
    }

    pub fn clear(&mut self) {
        self.n_messages = 0;
        self.n_events = 0;
    }

    /// The messages to send, in order.
    pub fn messages(&self) -> impl Iterator<Item = &Message> {
        self.messages.iter().take(self.n_messages).flatten()
    }

    /// The events, in order.
    pub fn events(&self) -> &[Event] {
        self.events.get(..self.n_events).unwrap_or(&[])
    }

    fn has_room(&self) -> bool {
        self.n_messages < OUT_MESSAGES
    }

    fn send(&mut self, m: Message) {
        match self.messages.get_mut(self.n_messages) {
            Some(slot) => {
                *slot = Some(m);
                self.n_messages += 1;
            }
            None => self.dropped += 1,
        }
    }

    fn event(&mut self, e: Event) {
        match self.events.get_mut(self.n_events) {
            Some(slot) => {
                *slot = e;
                self.n_events += 1;
            }
            None => self.dropped += 1,
        }
    }
}

/// What the link has done. Every count only grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkCounters {
    pub opened: u64,
    pub lost: u64,
    /// Exchanges sent for the first time.
    pub exchanges_sent: u64,
    pub retransmissions: u64,
    pub exchanges_acknowledged: u64,
    pub exchanges_rejected: u64,
    pub exchanges_failed_no_answer: u64,
    pub exchanges_failed_link_lost: u64,
    /// Exchanges whose acknowledged state differs from the state we sent, one count per exchange
    /// (the counter of row w5-06, hazard HZ-COORDINATION-001).
    pub coordination_peer_state_differs: u64,
    pub requests_received: u64,
    pub requests_answered: u64,
    /// A request received again, answered again from the kept answer or ignored while waiting.
    pub duplicates: u64,
    pub bad_frames: u64,
    pub misaddressed: u64,
    /// A message ignored because the link was not up.
    pub ignored_not_up: u64,
    /// An answer to no exchange of ours that is waiting.
    pub unmatched_replies: u64,
    pub rejects_sent: u64,
    /// A send refused because the exchange table was full.
    pub pending_full: u64,
    pub inbound_full: u64,
    /// The neighbour was seen to have started again.
    pub peer_restarts: u64,
    /// A message of an earlier connection, not taken.
    pub earlier_connection: u64,
    /// Statements of what a side holds of a flight (OA-IFC-032).
    pub statements_sent: u64,
    pub statements_received: u64,
}

/// The configuration of a link: who is at each end and every time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkConfig {
    pub local: Unit,
    pub peer: Unit,
    /// The number of this start, not zero: each start of a facility's program gives another.
    pub session: u32,
    pub transfer_reply_ms: i64,
    pub plan_reply_ms: i64,
    pub point_out_reply_ms: i64,
    pub retries: u8,
    pub alive_idle_ms: i64,
    pub alive_reply_ms: i64,
    pub alive_misses: u8,
    pub open_retry_ms: i64,
    pub open_tries: u8,
    pub reopen_ms: i64,
}

impl LinkConfig {
    /// The times of the constants above.
    pub const fn standard(local: Unit, peer: Unit) -> Self {
        Self {
            local,
            peer,
            session: 1,
            transfer_reply_ms: TRANSFER_REPLY_MS,
            plan_reply_ms: PLAN_REPLY_MS,
            point_out_reply_ms: POINT_OUT_REPLY_MS,
            retries: RETRIES,
            alive_idle_ms: ALIVE_IDLE_MS,
            alive_reply_ms: ALIVE_REPLY_MS,
            alive_misses: ALIVE_MISSES,
            open_retry_ms: OPEN_RETRY_MS,
            open_tries: OPEN_TRIES,
            reopen_ms: REOPEN_MS,
        }
    }

    /// The same link for the start numbered `session` (zero is read as one).
    pub const fn with_session(mut self, session: u32) -> Self {
        self.session = if session == 0 { 1 } else { session };
        self
    }

    /// How long a message of this kind waits for its answer.
    pub const fn reply_ms(&self, kind: Kind) -> i64 {
        match kind {
            Kind::Plan => self.plan_reply_ms,
            Kind::HandoffInitiate
            | Kind::HandoffAccept
            | Kind::HandoffRetract
            | Kind::HandoffConfirm
            | Kind::HandoffFail => self.transfer_reply_ms,
            _ => self.point_out_reply_ms,
        }
    }
}

/// Why a send was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    NotUp,
    /// The body is not one of the eight exchanges.
    NotAnExchange,
    /// A field rule is broken.
    Invalid,
    /// The same kind for the same flight is already waiting for its answer.
    AlreadyOpen,
    TableFull,
}

/// Why an answer was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerError {
    NotUp,
    /// No request with that number is waiting for an answer.
    NoSuchRequest,
}

/// What the caller answers a request with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Ack {
        state: AckState,
        routed: Option<Target>,
    },
    Reject(RejectReason),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pending {
    pub(crate) message: Message,
    pub(crate) deadline_ms: i64,
    pub(crate) tries: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Inbound {
    /// The request itself: a repeat is the same message, not only the same number.
    pub(crate) request: Message,
    /// What was answered, once it was.
    pub(crate) answer: Option<Message>,
    /// Order of arrival, the oldest answered one is the one to forget.
    pub(crate) seq: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Probe {
    /// The number of the first probe of this run: an answer to it or to anything sent since shows
    /// that the neighbour hears us.
    pub(crate) first: u16,
    pub(crate) sent_ms: i64,
    pub(crate) misses: u8,
}

/// What a generation heard from the neighbour says of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    First,
    Same,
    LostThere,
    Restarted,
    Earlier,
}

/// The link to one neighbour.
#[derive(Clone, Debug)]
pub struct Link {
    pub(crate) cfg: LinkConfig,
    pub(crate) state: LinkState,
    pub(crate) next_number: u16,
    pub(crate) last_heard_ms: i64,
    /// When the neighbour last showed that it heard us.
    pub(crate) last_proof_ms: i64,
    /// The number of the last message heard from the neighbour, sent back in our probes.
    pub(crate) heard: Option<u16>,
    /// How often this side's link has been lost or closed.
    pub(crate) losses: u32,
    /// The neighbour's generation, as last heard.
    pub(crate) peer_generation: Option<Generation>,
    /// The neighbour's generation when it last sent what only an open link sends.
    pub(crate) peer_up: Option<Generation>,
    pub(crate) old_starts: [u32; OLD_STARTS],
    pub(crate) open_sent_ms: i64,
    pub(crate) open_tries: u8,
    pub(crate) open_number: u16,
    pub(crate) probe: Option<Probe>,
    pub(crate) pending: [Option<Pending>; PENDING_CAP],
    pub(crate) inbound: [Option<Inbound>; INBOUND_CAP],
    pub(crate) arrivals: u64,
    pub counters: LinkCounters,
}

impl Link {
    pub const fn new(cfg: LinkConfig) -> Self {
        Self {
            cfg,
            state: LinkState::Inactive,
            next_number: 0,
            last_heard_ms: 0,
            last_proof_ms: 0,
            heard: None,
            losses: 0,
            peer_generation: None,
            peer_up: None,
            old_starts: [0; OLD_STARTS],
            open_sent_ms: 0,
            open_tries: 0,
            open_number: 0,
            probe: None,
            pending: [None; PENDING_CAP],
            inbound: [None; INBOUND_CAP],
            arrivals: 0,
            counters: LinkCounters {
                opened: 0,
                lost: 0,
                exchanges_sent: 0,
                retransmissions: 0,
                exchanges_acknowledged: 0,
                exchanges_rejected: 0,
                exchanges_failed_no_answer: 0,
                exchanges_failed_link_lost: 0,
                coordination_peer_state_differs: 0,
                requests_received: 0,
                requests_answered: 0,
                duplicates: 0,
                bad_frames: 0,
                misaddressed: 0,
                ignored_not_up: 0,
                unmatched_replies: 0,
                rejects_sent: 0,
                pending_full: 0,
                inbound_full: 0,
                peer_restarts: 0,
                earlier_connection: 0,
                statements_sent: 0,
                statements_received: 0,
            },
        }
    }

    pub const fn state(&self) -> LinkState {
        self.state
    }

    pub const fn config(&self) -> &LinkConfig {
        &self.cfg
    }

    /// This side's generation: its start and how often it has lost the link.
    pub const fn generation(&self) -> Generation {
        generation(self.cfg.session, self.losses)
    }

    /// The number of the neighbour's start, once it has been heard.
    pub fn peer_session(&self) -> Option<u32> {
        self.peer_generation.map(session_of)
    }

    /// The exchanges waiting for their answer.
    pub fn pending_count(&self) -> usize {
        self.pending.iter().flatten().count()
    }

    fn take_number(&mut self) -> u16 {
        let n = self.next_number;
        self.next_number = (self.next_number + 1) % NUMBER_MODULUS;
        n
    }

    fn header(&mut self, reference: Option<u16>) -> Header {
        let number = self.take_number();
        self.stamp(number, reference)
    }

    fn stamp(&self, number: u16, reference: Option<u16>) -> Header {
        Header {
            from: self.cfg.local,
            to: self.cfg.peer,
            number,
            reference,
            from_generation: self.generation(),
            to_generation: self.peer_generation,
        }
    }

    /// Ask the neighbour to open the link. Does nothing when it is opening or up, or lost: a
    /// lost link stays lost until the neighbour is heard, and asks again by itself.
    pub fn open(&mut self, now_ms: i64, out: &mut Outbox) {
        if matches!(
            self.state,
            LinkState::Opening | LinkState::Up | LinkState::Lost
        ) {
            return;
        }
        self.state = LinkState::Opening;
        self.open_tries = 0;
        self.send_open(now_ms, out);
    }

    fn send_open(&mut self, now_ms: i64, out: &mut Outbox) {
        // What cannot be sent is not a try: it goes at a later tick.
        if !out.has_room() {
            return;
        }
        if self.open_tries == 0 {
            let h = self.header(None);
            self.open_number = h.number;
        }
        // A request to open is for whichever start of the neighbour hears it.
        let header = Header {
            to_generation: None,
            ..self.stamp(self.open_number, None)
        };
        out.send(Message {
            header,
            body: Body::LinkRequest,
        });
        self.open_tries = self.open_tries.saturating_add(1);
        self.open_sent_ms = now_ms;
    }

    /// Close the link: every waiting exchange ends as closed.
    pub fn close(&mut self, out: &mut Outbox) {
        if self.state == LinkState::Inactive {
            return;
        }
        self.state = LinkState::Inactive;
        self.probe = None;
        self.losses = self.losses.saturating_add(1);
        self.peer_up = None;
        self.inbound = [None; INBOUND_CAP];
        self.fail_all(FailCause::Closed, out);
    }

    /// Send an exchange. The message gets the next number and waits for its answer. `reference`
    /// is the number of the message it follows: required for an accept, a retract, an approval, a
    /// refusal and a cancel, optional for a handoff or point-out request (the plan sent before
    /// it), none for a plan.
    pub fn send(
        &mut self,
        now_ms: i64,
        reference: Option<u16>,
        body: Body,
        out: &mut Outbox,
    ) -> Result<u16, SendError> {
        if self.state != LinkState::Up {
            return Err(SendError::NotUp);
        }
        let kind = body.kind();
        let Some(flight) = body.flight().filter(|_| kind.is_exchange()) else {
            return Err(SendError::NotAnExchange);
        };
        let header = self.stamp(self.next_number, reference);
        let message = Message { header, body };
        if !message_valid(&message) {
            return Err(SendError::Invalid);
        }
        let open = self
            .pending
            .iter()
            .flatten()
            .any(|p| p.message.body.kind() == kind && p.message.body.flight() == Some(flight));
        if open {
            return Err(SendError::AlreadyOpen);
        }
        let Some(slot) = self.pending.iter_mut().find(|s| s.is_none()) else {
            self.counters.pending_full += 1;
            return Err(SendError::TableFull);
        };
        *slot = Some(Pending {
            message,
            deadline_ms: now_ms.saturating_add(self.cfg.reply_ms(kind)),
            tries: 0,
        });
        self.next_number = (self.next_number + 1) % NUMBER_MODULUS;
        self.counters.exchanges_sent += 1;
        out.send(message);
        Ok(header.number)
    }

    /// State what we hold of a flight. A statement is outside the numbered exchanges: it is not
    /// answered by an acknowledgement or sent again, and its number is its own count's. `answers` is
    /// the number of the statement it answers, none for one of our own. Gives the statement's number.
    pub fn state_held(
        &mut self,
        answers: Option<u16>,
        flight: (u128, FlightId),
        count: u32,
        held: Held,
        out: &mut Outbox,
    ) -> Result<u16, SendError> {
        if self.state != LinkState::Up {
            return Err(SendError::NotUp);
        }
        let number = u16::try_from(count % u32::from(NUMBER_MODULUS)).unwrap_or(0);
        let message = Message {
            header: self.stamp(number, answers),
            body: Body::Holding {
                gufi: flight.0,
                flight: flight.1,
                count,
                held,
            },
        };
        if !message_valid(&message) {
            return Err(SendError::Invalid);
        }
        self.counters.statements_sent += 1;
        out.send(message);
        Ok(number)
    }

    /// Answer a request that [`Event::Request`] reported.
    pub fn answer(
        &mut self,
        number: u16,
        answer: Answer,
        out: &mut Outbox,
    ) -> Result<(), AnswerError> {
        if self.state != LinkState::Up {
            return Err(AnswerError::NotUp);
        }
        let Some((entry, id)) = self.inbound.iter().enumerate().find_map(|(i, e)| {
            e.filter(|e| e.request.header.number == number && e.answer.is_none())
                .map(|e| (i, e.request.body.handoff()))
        }) else {
            return Err(AnswerError::NoSuchRequest);
        };
        let body = match answer {
            Answer::Ack { state, routed } => Body::Ack { state, routed, id },
            Answer::Reject(reason) => {
                self.counters.rejects_sent += 1;
                Body::Reject { reason, id }
            }
        };
        let header = self.header(Some(number));
        let message = Message { header, body };
        if let Some(Some(e)) = self.inbound.get_mut(entry) {
            e.answer = Some(message);
        }
        self.counters.requests_answered += 1;
        out.send(message);
        Ok(())
    }
}

// ---- receiving ----

impl Link {
    fn fail_all(&mut self, cause: FailCause, out: &mut Outbox) {
        for slot in &mut self.pending {
            if let Some(p) = slot.take() {
                self.counters.exchanges_failed_link_lost +=
                    u64::from(matches!(cause, FailCause::LinkLost));
                if let Some(flight) = p.message.body.flight() {
                    out.event(Event::Failed {
                        number: p.message.header.number,
                        kind: p.message.body.kind(),
                        flight,
                        cause,
                    });
                }
            }
        }
    }

    fn go_up(&mut self, now_ms: i64, out: &mut Outbox) {
        self.state = LinkState::Up;
        self.last_heard_ms = now_ms;
        self.last_proof_ms = now_ms;
        self.probe = None;
        self.counters.opened += 1;
        out.event(Event::LinkUp);
    }

    fn lose(&mut self, cause: LossCause, now_ms: i64, out: &mut Outbox) {
        self.state = LinkState::Lost;
        self.probe = None;
        self.inbound = [None; INBOUND_CAP];
        self.losses = self.losses.saturating_add(1);
        self.peer_up = None;
        self.counters.lost += 1;
        out.event(Event::LinkLost(cause));
        self.fail_all(FailCause::LinkLost, out);
        // It asks again at once and then every `reopen_ms`.
        self.open_tries = 0;
        self.send_open(now_ms, out);
    }

    /// Take the bytes of one message from the neighbour.
    pub fn receive(&mut self, now_ms: i64, bytes: &[u8], out: &mut Outbox) {
        if self.state == LinkState::Inactive {
            self.counters.ignored_not_up += 1;
            return;
        }
        let message = match decode(bytes) {
            Ok(m) => m,
            Err(error) => {
                self.bad_frame(bytes, error, out);
                return;
            }
        };
        let h = message.header;
        if h.from != self.cfg.peer || h.to != self.cfg.local {
            self.counters.misaddressed += 1;
            return;
        }
        match message.body {
            Body::LinkRequest => self.asked_to_open(now_ms, h, out),
            Body::LinkAnswer if self.state != LinkState::Up => {
                self.answered_to_open(now_ms, h, out)
            }
            _ if self.state != LinkState::Up => self.counters.ignored_not_up += 1,
            _ if !self.of_this_connection(&h) => self.counters.earlier_connection += 1,
            body => {
                if !matches!(body, Body::LinkAnswer) {
                    self.peer_up = Some(h.from_generation);
                }
                self.receive_up(now_ms, message, out);
            }
        }
    }

    fn of_this_connection(&self, h: &Header) -> bool {
        Some(h.from_generation) == self.peer_generation
            && h.to_generation == Some(self.generation())
    }

    /// Takes note of the neighbour's generation.
    fn hear(&mut self, from: Generation) -> Heard {
        let Some(held) = self.peer_generation else {
            self.peer_generation = Some(from);
            return Heard::First;
        };
        if session_of(from) == session_of(held) {
            if from < held {
                return Heard::Earlier;
            }
            self.peer_generation = Some(from);
            return if from == held {
                Heard::Same
            } else {
                Heard::LostThere
            };
        }
        // While the link is not up nothing says which of two starts is the later, so the one that asks
        // is taken: were two restarts heard in the wrong order, the later would else be refused for
        // good.
        if self.state == LinkState::Up && self.old_starts.contains(&session_of(from)) {
            return Heard::Earlier;
        }
        self.old_starts.rotate_right(1);
        if let Some(slot) = self.old_starts.first_mut() {
            *slot = session_of(held);
        }
        self.peer_generation = Some(from);
        self.counters.peer_restarts += 1;
        Heard::Restarted
    }

    /// The neighbour asks to open: answer it. When it asks with a later generation than the one
    /// we are up with, it has lost the link or started again, so we lose it too: what was open on
    /// either side is failed on both.
    fn asked_to_open(&mut self, now_ms: i64, h: Header, out: &mut Outbox) {
        let heard = self.hear(h.from_generation);
        match heard {
            Heard::Earlier => {
                self.counters.earlier_connection += 1;
                return;
            }
            Heard::LostThere if self.state == LinkState::Up => {
                self.lose(LossCause::PeerLost, now_ms, out);
            }
            Heard::Restarted if self.state == LinkState::Up => {
                self.lose(LossCause::Restarted, now_ms, out);
            }
            // A link once open is asked for again only after a loss, which its number shows. The
            // same number again is a neighbour that started again and was given its old start
            // number (or a copy of its first request, late: the loss is then for nothing).
            Heard::Same
                if self.state == LinkState::Up && self.peer_up == Some(h.from_generation) =>
            {
                self.counters.peer_restarts += 1;
                self.lose(LossCause::Restarted, now_ms, out);
            }
            Heard::Restarted => self.inbound = [None; INBOUND_CAP],
            _ => {}
        }
        let header = self.header(Some(h.number));
        out.send(Message {
            header,
            body: Body::LinkAnswer,
        });
    }

    /// An answer to our request to open, while we are not up.
    fn answered_to_open(&mut self, now_ms: i64, h: Header, out: &mut Outbox) {
        let ours =
            h.reference == Some(self.open_number) && h.to_generation == Some(self.generation());
        if !matches!(self.state, LinkState::Opening | LinkState::Lost) || !ours {
            self.counters.unmatched_replies += 1;
        } else if self.hear(h.from_generation) == Heard::Earlier {
            self.counters.earlier_connection += 1;
        } else {
            self.go_up(now_ms, out);
        }
    }

    fn bad_frame(&mut self, bytes: &[u8], error: WireError, out: &mut Outbox) {
        self.counters.bad_frames += 1;
        // A frame with a sound header and a body we cannot read is answered, so the neighbour does
        // not wait out its time-out for it (B.1.7.2: an LRM when a message fails a check).
        let _ = error;
        if self.state != LinkState::Up {
            return;
        }
        if let Some(h) = peek_header(bytes) {
            if h.from == self.cfg.peer && h.to == self.cfg.local && self.of_this_connection(&h) {
                let header = self.header(Some(h.number));
                self.counters.rejects_sent += 1;
                out.send(Message {
                    header,
                    body: Body::Reject {
                        reason: RejectReason::Format,
                        id: None,
                    },
                });
            }
        }
    }

    fn receive_up(&mut self, now_ms: i64, message: Message, out: &mut Outbox) {
        self.last_heard_ms = now_ms;
        if matches!(message.body, Body::Holding { .. }) {
            self.counters.statements_received += 1;
            out.event(Event::Stated(message));
            return;
        }
        let h = message.header;
        self.heard = Some(h.number);
        let shown = match message.body {
            Body::Alive { heard } => heard,
            Body::Ack { .. } | Body::Reject { .. } => h.reference,
            _ => None,
        };
        if shown.is_some_and(|n| self.proves_heard(n)) {
            self.last_proof_ms = now_ms;
            self.probe = None;
        }
        match message.body {
            Body::LinkAnswer => {}
            Body::Alive { .. } => {
                let header = self.header(Some(h.number));
                out.send(Message {
                    header,
                    body: Body::Ack {
                        state: AckState::Alive,
                        routed: None,
                        id: None,
                    },
                });
            }
            Body::Ack { state, routed, id } => {
                let reply = Reply::Ack {
                    state,
                    routed,
                    differs: false,
                };
                self.reply(h, reply, id, out);
            }
            Body::Reject { reason, id } => self.reply(h, Reply::Reject(reason), id, out),
            _ => self.request(message, out),
        }
    }

    /// Whether the neighbour having heard our message `number` shows that it hears us now: an
    /// exchange still waiting, or anything sent since the first probe of the run.
    fn proves_heard(&self, number: u16) -> bool {
        let since = |first: u16, n: u16| (n + NUMBER_MODULUS - first) % NUMBER_MODULUS;
        self.pending
            .iter()
            .flatten()
            .any(|p| p.message.header.number == number)
            || self
                .probe
                .is_some_and(|p| since(p.first, number) < since(p.first, self.next_number))
    }

    /// An answer to an exchange of ours.
    fn reply(&mut self, h: Header, reply: Reply, id: Option<HandoffId>, out: &mut Outbox) {
        let refused = matches!(reply, Reply::Reject(_));
        // An answer that names another handoff than the message of that number is not its answer.
        let at = h.reference.and_then(|r| {
            self.pending.iter().position(|p| {
                p.is_some_and(|p| {
                    p.message.header.number == r
                        && (p.message.body.handoff() == id || (refused && id.is_none()))
                })
            })
        });
        let Some(p) = at.and_then(|at| self.pending.get_mut(at).and_then(Option::take)) else {
            self.counters.unmatched_replies += 1;
            return;
        };
        let Some(flight) = p.message.body.flight() else {
            return;
        };
        let reply = match reply {
            Reply::Ack { state, routed, .. } => {
                let differs = ack_differs(&p.message.body, state, routed);
                self.counters.exchanges_acknowledged += 1;
                self.counters.coordination_peer_state_differs += u64::from(differs);
                Reply::Ack {
                    state,
                    routed,
                    differs,
                }
            }
            Reply::Reject(reason) => {
                self.counters.exchanges_rejected += 1;
                Reply::Reject(reason)
            }
        };
        out.event(Event::Answered {
            number: p.message.header.number,
            kind: p.message.body.kind(),
            flight,
            reply,
        });
    }

    /// A request from the neighbour: new, a repeat of one answered, or a repeat of one waiting.
    /// A number used again for another message (the numbers come round) is a new request.
    fn request(&mut self, message: Message, out: &mut Outbox) {
        let number = message.header.number;
        let known = self
            .inbound
            .iter()
            .position(|e| e.is_some_and(|e| e.request.header.number == number));
        if let Some(Some(known)) = known.and_then(|i| self.inbound.get(i)) {
            if known.request == message {
                self.counters.duplicates += 1;
                if let Some(answer) = known.answer {
                    out.send(answer);
                }
                return;
            }
        }
        let slot = known
            .or_else(|| self.inbound.iter().position(Option::is_none))
            .or_else(|| self.oldest_answered());
        let Some(slot) = slot else {
            self.counters.inbound_full += 1;
            self.counters.rejects_sent += 1;
            let header = self.header(Some(number));
            out.send(Message {
                header,
                body: Body::Reject {
                    reason: RejectReason::TableFull,
                    id: message.body.handoff(),
                },
            });
            if let Some(flight) = message.body.flight() {
                out.event(Event::NoRoom {
                    kind: message.body.kind(),
                    flight,
                });
            }
            return;
        };
        self.arrivals += 1;
        if let Some(e) = self.inbound.get_mut(slot) {
            *e = Some(Inbound {
                request: message,
                answer: None,
                seq: self.arrivals,
            });
        }
        self.counters.requests_received += 1;
        out.event(Event::Request(message));
    }

    fn oldest_answered(&self) -> Option<usize> {
        self.inbound
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.filter(|e| e.answer.is_some()).map(|e| (e.seq, i)))
            .min()
            .map(|(_, i)| i)
    }
}

/// Whether an acknowledgement states something other than what the exchange sent: another
/// state than the kind's, or a handoff or point-out routed to no sector, to another facility
/// than the one asked, or to another sector than the one named (a named sector is a sector
/// other than 00; 00 leaves the choice to the receiver, Field 31(b)).
fn ack_differs(sent: &Body, state: AckState, routed: Option<Target>) -> bool {
    if sent.kind().expected_ack() != Some(state) {
        return true;
    }
    let Some(asked) = sent
        .target()
        .filter(|_| matches!(sent.kind(), Kind::HandoffInitiate | Kind::PointOutRequest))
    else {
        return false;
    };
    match routed {
        None => true,
        Some(r) => r.unit != asked.unit || (asked.sector != NO_SECTOR && r.sector != asked.sector),
    }
}

// ---- time ----

impl Link {
    /// Move the link to `now_ms`: send again what has waited out its time, fail what has no
    /// retries left, probe a silent neighbour, lose a link that does not answer.
    pub fn tick(&mut self, now_ms: i64, out: &mut Outbox) {
        match self.state {
            LinkState::Inactive => {}
            LinkState::Opening => self.tick_opening(now_ms, out),
            LinkState::Lost => {
                if now_ms.saturating_sub(self.open_sent_ms) >= self.cfg.reopen_ms {
                    self.send_open(now_ms, out);
                    // Each new request after the first of a run keeps the number of the run.
                }
            }
            LinkState::Up => {
                self.tick_pending(now_ms, out);
                self.tick_probe(now_ms, out);
            }
        }
    }

    fn tick_opening(&mut self, now_ms: i64, out: &mut Outbox) {
        if now_ms.saturating_sub(self.open_sent_ms) < self.cfg.open_retry_ms {
            return;
        }
        if self.open_tries < self.cfg.open_tries {
            self.send_open(now_ms, out);
        } else {
            self.lose(LossCause::OpenFailed, now_ms, out);
        }
    }

    fn tick_pending(&mut self, now_ms: i64, out: &mut Outbox) {
        for slot in &mut self.pending {
            let Some(p) = slot else { continue };
            // A message with no room in this call keeps its try for the next.
            if now_ms < p.deadline_ms || (p.tries < self.cfg.retries && !out.has_room()) {
                continue;
            }
            if p.tries < self.cfg.retries {
                p.tries += 1;
                p.deadline_ms = now_ms.saturating_add(self.cfg.reply_ms(p.message.body.kind()));
                self.counters.retransmissions += 1;
                out.send(p.message);
            } else if let Some(p) = slot.take() {
                self.counters.exchanges_failed_no_answer += 1;
                if let Some(flight) = p.message.body.flight() {
                    out.event(Event::Failed {
                        number: p.message.header.number,
                        kind: p.message.body.kind(),
                        flight,
                        cause: FailCause::NoAnswer,
                    });
                }
            }
        }
    }

    fn tick_probe(&mut self, now_ms: i64, out: &mut Outbox) {
        // A probe that cannot be sent is not a miss.
        if !out.has_room() {
            return;
        }
        match self.probe {
            None => {
                let idle = self.cfg.alive_idle_ms;
                if now_ms.saturating_sub(self.last_heard_ms) >= idle
                    || now_ms.saturating_sub(self.last_proof_ms) >= idle
                {
                    self.send_probe(now_ms, self.next_number, 0, out);
                }
            }
            Some(p) => {
                if now_ms.saturating_sub(p.sent_ms) >= self.cfg.alive_reply_ms {
                    let misses = p.misses + 1;
                    if misses >= self.cfg.alive_misses {
                        self.lose(LossCause::Silent, now_ms, out);
                    } else {
                        self.send_probe(now_ms, p.first, misses, out);
                    }
                }
            }
        }
    }

    fn send_probe(&mut self, now_ms: i64, first: u16, misses: u8, out: &mut Outbox) {
        let header = self.header(None);
        out.send(Message {
            header,
            body: Body::Alive { heard: self.heard },
        });
        self.probe = Some(Probe {
            first,
            sent_ms: now_ms,
            misses,
        });
    }
}

/// The bytes of a message, or `None` when it breaks a rule (it never does for one the link made).
pub fn frame(m: &Message) -> Option<([u8; WIRE_MAX], usize)> {
    let mut buf = [0; WIRE_MAX];
    let len = encode(m, &mut buf).ok()?;
    Some((buf, len))
}
