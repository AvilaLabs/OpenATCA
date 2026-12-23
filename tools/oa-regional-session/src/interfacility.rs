//! The exchange with neighbouring facilities, applied to the flight table and the point-out book
//! (row w4-17, OA-IFC-022). The message layer and the link are `oa-ifc`; this module is the shell
//! around them: it binds a flight of the table to the flight a message names, sends what a
//! controller entered, applies what the neighbour answers or asks, and keeps what the controller
//! must be told when an exchange does not complete.
//!
//! As the NAM bridges do (`crate::nam_handoff`), nothing here finds a flight by its callsign:
//! the caller binds the exact table key and point-out subject once, and a message about a flight
//! that is not bound is answered with a refusal. The flight the message names is built from the
//! table's own record (callsign, beacon code, departure and arrival, four letters each).
//!
//! The exchange is one design (OA-IFC-026 to OA-IFC-031):
//!
//! * **The owner decides.** The facility that offers a handoff decides what became of it. An
//!   accept is a request until the owner answers that it applied it; a retraction stands from
//!   the moment the owner enters it, and an accept that crosses it is answered `RETRACTED`.
//! * **A handoff has its own identity** (offering facility, start number, count), so an accept,
//!   retraction, confirmation or failure acts on that handoff and no other.
//! * **An exchange that breaks ends on both sides.** The owner keeps an applied accept until the
//!   receiver confirms it has applied it too (`HOK`). A side that gives up on a handoff clears its
//!   offer and tells the other (`HOF`); both of those are sent until they are taken. A lost link
//!   ends what was open on both sides, each telling its own controller.
//! * **Whether the two sides agree is not left to the exchange.** Each states what it holds of
//!   every flight and compares ([`check`], OA-IFC-032): a difference that stands is told on both
//!   sides, whatever caused it. What the exchange tells by itself is only sooner.
//!
//! An exchange keeps to the flight's table key, not to the text of its identity, which an
//! amendment may change while it is open. At every tick and before every message and entry, an
//! exchange whose handoff the flight table no longer shows is ended, told, and the neighbour told.
//! Only a handoff between us and a neighbour is touched.
//!
//! A doubt stays until a statement of the neighbour's agrees or the controller says so
//! ([`Interfacility::settle_handoff`]); a restated or refused operation does not end it, and a
//! difference that outlives the controller's word is told again.
//!
//! A flight plan cannot be put in the table from here, so a neighbour that sends one is told it is
//! not taken.
//!
//! The table's answer is the answer: an operation it refuses, by its adapter or by the table
//! itself, is counted, told to our controller and never acknowledged to the neighbour as done.
//!
//! Interfacility messages are not in the input log: a replay does not reproduce a link. No
//! transport is connected and the session does not drive the bridge yet. Both are in
//! `docs/requirements/interfacility.md` as what is missing.

mod check;

use self::check::Check;
use crate::flight::{
    flight_apply_event, flight_last_receipt_ns, flight_pointouts, flight_pointouts_set,
    flight_record, FlightDriver,
};
use crate::{EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind};
use oa_flight::{
    flight_is_live, po_approve, po_cancel, po_due, po_open, po_refuse, po_request_during,
    FlightKey, Outcome as TableOutcome, PoSubject, HO_ACCEPTED, HO_NONE, HO_OFFERED,
};
use oa_ifc::notice::{
    exchange_notice, notice_of, Outcome, CHANGED_HERE, FAILED_BY_NEIGHBOUR, FLIGHT_ENDED,
    NOTICES_LOST, NOT_COMPLETED_LINK_LOST, NOT_COMPLETED_NO_ANSWER, NOT_ENTERED, NOT_KNOWN,
    NO_ROOM, PICTURE_DIFFERS, PLAN_NOT_TAKEN, RETRACTED_BY_NEIGHBOUR, TIMED_OUT,
};
use oa_ifc::{
    AckState, Answer, Body, Event, FailCause, FlightId, HandoffId, Kind, Link, LinkConfig,
    LinkCounters, LinkState, Message, Outbox, Place, RejectReason, Reply, SendError, Target, Unit,
    STATE_EVERY_MS, WIRE_MAX,
};

/// The most neighbours (our own limit; an ARTCC has a dozen neighbours at most, and each costs a
/// feed line, of which the banner has room for three).
pub const MAX_NEIGHBOURS: usize = 8;
/// The most flights bound at once (our own limit: a sector's coordinated flights, a small part of
/// the flight table).
pub const MAX_BOUND: usize = 64;
/// The most open handoffs and point-outs kept per neighbour (our own limit, the exchange table of
/// the link).
pub const MAX_OPEN: usize = oa_ifc::PENDING_CAP;
/// The most notices kept for the controller, shared equally between the neighbours, so one
/// cannot push out another's; a neighbour's oldest is dropped and counted.
pub const MAX_NOTICES: usize = 32;

/// What the controller is told, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerNotice {
    pub at_ns: i64,
    pub peer: Unit,
    pub text: String,
}

/// Why a call of the bridge did nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfcError {
    /// No such neighbour.
    NoNeighbour,
    /// The table of neighbours or of bound flights is full.
    TableFull,
    /// The flight is not in the table, or what it holds does not make a flight a message can name.
    BadFlight,
    /// The flight is not bound.
    NotBound,
    /// The flight has no such open exchange with this neighbour, or no doubt to settle.
    NothingOpen,
    /// The link refused the send.
    Send(SendError),
    /// The flight table or the point-out book refused it.
    Refused,
    /// The flight already has a handoff open, or a point-out to this neighbour.
    AlreadyOpen,
    /// The handoff has been accepted: it can no longer be taken back.
    Accepted,
}

/// A flight the caller maps to the table and to the point-out book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bound {
    key: FlightKey,
    subject: PoSubject,
    id: FlightId,
    /// How many of the neighbours the table has been looked at for, for this flight.
    looked: usize,
}

/// What the table shows of a flight's handoff: state, from and to.
type Picture = (u8, [u8; 8], [u8; 8]);

fn picture(flights: &FlightDriver, key: &FlightKey) -> Option<Picture> {
    flight_record(flights, key).map(|f| (f.ho_state, f.ho_from, f.ho_to))
}

/// Where a handoff or point-out in progress stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Open: offered or asked, by us or by the neighbour.
    Offered,
    /// Ours, taken back (a handoff) or cancelled (a point-out), the answer not yet here.
    Retracting,
    /// The neighbour's handoff our controller accepted, the owner's answer not yet here.
    Accepting,
    /// Ours, accepted and applied here, not yet confirmed applied by the neighbour.
    Applied,
}

/// A handoff or point-out in progress with one neighbour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Open {
    key: FlightKey,
    /// The identity it was opened with, which its messages carry whatever the record says now.
    id: FlightId,
    /// The handoff's identity, none for a point-out.
    hid: Option<HandoffId>,
    /// We started it (else the neighbour did).
    ours: bool,
    /// The number of the message that opened it, the reference of what ends it.
    number: u16,
    /// The number of our accept, retraction, decision or cancel that waits for its answer.
    asked: Option<u16>,
    /// The sector it was asked of, `00` when the receiver chooses.
    sector: [u8; 2],
    phase: Phase,
}

impl Open {
    fn kind(&self) -> Kind {
        match (self.hid.is_some(), self.ours) {
            (true, true) => Kind::HandoffInitiate,
            (true, false) => Kind::HandoffAccept,
            (false, _) => Kind::PointOutRequest,
        }
    }

    /// A handoff not yet accepted by its owner.
    fn pending(&self) -> bool {
        self.hid.is_some() && self.phase != Phase::Applied
    }
}

/// A confirmation or a failure still owed to a neighbour: sent until it is taken.
#[derive(Clone, Copy, Debug)]
struct Owed {
    failed: bool,
    flight: FlightId,
    hid: HandoffId,
    /// The number it is now sent under, none while it waits to be sent.
    number: Option<u16>,
    /// Not sent before this: a neighbour that refused it is not asked again at once.
    after_ms: i64,
}

/// The newest handoff of a flight heard from a neighbour on this connection, so a late offer of it
/// or of an earlier one opens nothing.
#[derive(Clone, Copy, Debug)]
struct Seen {
    flight: FlightKey,
    hid: HandoffId,
}

struct Neighbour {
    name: Unit,
    link: Link,
    open: Vec<Open>,
    owed: Vec<Owed>,
    seen: Vec<Seen>,
    /// The standing check of each flight with it.
    checks: Vec<Check>,
    /// When its link last came up.
    up_ms: i64,
    /// The numbers of point-out requests it cancelled before they reached us, newest last.
    withdrawn: Vec<u16>,
}

/// What the bridge counted besides the links' own counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IfcCounters {
    pub notices_dropped: u64,
    /// A request about a flight that was not bound, refused to the neighbour.
    pub unbound: u64,
    /// A change of the table or the book that was refused, whatever asked for it.
    pub refused_by_table: u64,
    pub applied: u64,
    /// A flight plan a neighbour sent, refused.
    pub plans_refused: u64,
    /// A message about a flight another neighbour holds, refused.
    pub not_holder: u64,
}

/// A neighbour's link as the banner shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerLink {
    pub name: Unit,
    pub lost: bool,
}

/// The exchange of one facility with its neighbours.
pub struct Interfacility {
    local: Unit,
    neighbours: Vec<Neighbour>,
    bound: Vec<Bound>,
    notices: Vec<ControllerNotice>,
    /// How many of the dropped notices the controller has been told of.
    lost_told: u64,
    /// What the links want sent: the neighbour, and the frame.
    outbound: Vec<(usize, Vec<u8>)>,
    first_sequence: u64,
    sequence: u64,
    session: u32,
    /// The handoffs offered by this start.
    offered: u32,
    /// The statements made by this start.
    stated: u32,
    /// The caller's time as last given, and the time the bridge keeps, which never goes back.
    now_ns: i64,
    given_ms: i64,
    held_back_ms: i64,
    pub counters: IfcCounters,
}

/// Eight bytes of a unit and sector as the flight table holds them: the facility, the sector and
/// `00`, as `CZWG1A00` of the NAM bridges.
pub fn unit8(unit: Unit, sector: [u8; 2]) -> [u8; 8] {
    let mut out = *b"00000000";
    for (slot, byte) in out.iter_mut().zip(unit.iter().chain(sector.iter())) {
        *slot = *byte;
    }
    out
}

fn ms(ns: i64) -> i64 {
    ns.div_euclid(1_000_000)
}

impl Interfacility {
    /// A facility named `local` (four characters). `first_sequence` is the sequence the first
    /// event it writes to the table takes; the next ones follow it. `session` is the number of
    /// this start, not zero and not one an earlier start used (the time of the start in seconds,
    /// say): it is how a neighbour knows that we have started again.
    pub const fn new(local: Unit, first_sequence: u64, session: u32) -> Self {
        Self {
            local,
            neighbours: Vec::new(),
            bound: Vec::new(),
            notices: Vec::new(),
            lost_told: 0,
            outbound: Vec::new(),
            first_sequence,
            sequence: first_sequence,
            session: if session == 0 { 1 } else { session },
            offered: 0,
            stated: 0,
            now_ns: 0,
            given_ms: 0,
            held_back_ms: 0,
            counters: IfcCounters {
                notices_dropped: 0,
                unbound: 0,
                refused_by_table: 0,
                applied: 0,
                plans_refused: 0,
                not_holder: 0,
            },
        }
    }

    /// Adds a neighbour and returns its place. The link is asked to open with [`Self::open`].
    pub fn add_neighbour(&mut self, name: Unit) -> Result<usize, IfcError> {
        if self.neighbours.len() >= MAX_NEIGHBOURS {
            return Err(IfcError::TableFull);
        }
        self.neighbours.push(Neighbour {
            name,
            link: Link::new(LinkConfig::standard(self.local, name).with_session(self.session)),
            open: Vec::new(),
            owed: Vec::new(),
            seen: Vec::new(),
            checks: Vec::new(),
            up_ms: 0,
            withdrawn: Vec::new(),
        });
        for at in 0..self.bound.len() {
            if let Some(bound) = self.bound.get(at).copied() {
                self.watch(bound.key, bound.id);
            }
        }
        Ok(self.neighbours.len() - 1)
    }

    pub fn neighbour_count(&self) -> usize {
        self.neighbours.len()
    }

    /// The counters of one link, among them `coordination_peer_state_differs` (row w5-06).
    pub fn link_counters(&self, neighbour: usize) -> Option<&LinkCounters> {
        self.neighbours.get(neighbour).map(|n| &n.link.counters)
    }

    pub fn link_state(&self, neighbour: usize) -> Option<LinkState> {
        self.neighbours.get(neighbour).map(|n| n.link.state())
    }

    /// The count of the exchanges that stated another picture than ours, over all links.
    pub fn coordination_peer_state_differs(&self) -> u64 {
        self.neighbours
            .iter()
            .map(|n| n.link.counters.coordination_peer_state_differs)
            .sum()
    }

    /// Every neighbour's link, as the banner shows it: lost or not. A link that has not come up
    /// yet and is still asking is not lost; one that is no longer answering is.
    pub fn peer_links(&self) -> Vec<PeerLink> {
        self.neighbours
            .iter()
            .map(|n| PeerLink {
                name: n.name,
                lost: n.link.state() == LinkState::Lost,
            })
            .collect()
    }

    /// Binds a flight of the table and the point-out subject the caller maps it to. The flight a
    /// message names is read from the table's record now.
    pub fn bind(
        &mut self,
        flights: &FlightDriver,
        key: FlightKey,
        subject: PoSubject,
    ) -> Result<(), IfcError> {
        let record = flight_record(flights, &key).ok_or(IfcError::BadFlight)?;
        let id = flight_id_of(&record).ok_or(IfcError::BadFlight)?;
        if let Some(slot) = self.bound.iter_mut().find(|b| b.key == key) {
            slot.subject = subject;
            slot.id = id;
            self.watch(key, id);
            return Ok(());
        }
        if self.bound.len() >= MAX_BOUND {
            if let Some(peer) = self.neighbours.first().map(|n| n.name) {
                self.tell(peer, (Kind::Plan, false), &id, NO_ROOM);
            }
            return Err(IfcError::TableFull);
        }
        self.bound.push(Bound {
            key,
            subject,
            id,
            looked: 0,
        });
        self.watch(key, id);
        Ok(())
    }

    fn bound_key(&self, key: FlightKey) -> Result<Bound, IfcError> {
        self.bound
            .iter()
            .find(|b| b.key == key)
            .copied()
            .ok_or(IfcError::NotBound)
    }

    fn bound_id(&self, id: &FlightId) -> Option<Bound> {
        self.bound.iter().find(|b| b.id == *id).copied()
    }

    /// What the links want sent, and to whom. Taking it empties it.
    pub fn take_outbound(&mut self) -> Vec<(usize, Vec<u8>)> {
        std::mem::take(&mut self.outbound)
    }

    /// What the controller is to be told. Taking it empties it. When notices have been dropped
    /// since the last taking, the first says how many.
    pub fn take_notices(&mut self) -> Vec<ControllerNotice> {
        let mut taken = std::mem::take(&mut self.notices);
        let lost = self.counters.notices_dropped.saturating_sub(self.lost_told);
        if lost > 0 {
            self.lost_told = self.counters.notices_dropped;
            let text = format!("{lost}{NOTICES_LOST}");
            let notice = ControllerNotice {
                at_ns: self.now_ns,
                peer: self.local,
                text,
            };
            taken.insert(0, notice);
        }
        taken
    }

    pub fn pending_notices(&self) -> &[ControllerNotice] {
        &self.notices
    }

    fn push_notice(&mut self, peer: Unit, text: &str) {
        let share = MAX_NOTICES / self.neighbours.len().max(1);
        let of_peer = self.notices.iter().filter(|n| n.peer == peer).count();
        if of_peer >= share || self.notices.len() >= MAX_NOTICES {
            let oldest = self.notices.iter().position(|n| n.peer == peer);
            self.notices.remove(oldest.unwrap_or(0));
            self.counters.notices_dropped = self.counters.notices_dropped.saturating_add(1);
        }
        self.notices.push(ControllerNotice {
            at_ns: self.now_ns,
            peer,
            text: text.to_owned(),
        });
    }

    /// `what` is the kind of the exchange and whether the neighbour started it.
    fn tell(&mut self, peer: Unit, what: (Kind, bool), flight: &FlightId, ending: &str) {
        let notice = notice_of(what.0, flight, &peer, what.1, ending);
        self.push_notice(peer, notice.as_str());
    }

    fn tell_open(&mut self, peer: Unit, open: &Open, ending: &str) {
        self.tell(peer, (open.kind(), !open.ours), &open.id, ending);
    }

    fn peer(&self, neighbour: usize) -> Unit {
        self.neighbours
            .get(neighbour)
            .map_or(self.local, |n| n.name)
    }

    /// Takes the caller's time. A clock that steps back is held: the bridge's own time goes on
    /// from where it was, so no time-out is stretched. What was held is given back as the clock
    /// runs on, half of each advance, until the two times are one again.
    fn clock(&mut self, now_ns: i64) {
        let given = ms(now_ns);
        let advance = given.saturating_sub(self.given_ms);
        if advance < 0 {
            self.held_back_ms = self.held_back_ms.saturating_sub(advance);
        } else {
            let back = (advance / 2).min(self.held_back_ms);
            self.held_back_ms = self.held_back_ms.saturating_sub(back);
        }
        self.given_ms = given;
        self.now_ns = now_ns;
    }

    fn now_ms(&self) -> i64 {
        self.given_ms.saturating_add(self.held_back_ms)
    }

    fn event(&mut self, flights: &FlightDriver, operation: FlightOperation) -> NormalizedEvent {
        // Never before what the table already holds, and never ahead of it by the time the
        // bridge has held back, which would have the table refuse the facility's own sources.
        let written = flight_last_receipt_ns(flights).map_or(0, ms);
        let whole = self.given_ms.max(written).saturating_mul(1_000_000);
        self.sequence = self.sequence.saturating_add(1);
        NormalizedEvent {
            input_receipt_ns: whole,
            receipt_ns: whole,
            source_ns: whole,
            sequence: self.sequence,
            // The bridge's writes are one message to the table, so that two of them in one
            // millisecond are not refused as two different values at one time.
            source_message_id: Some(self.first_sequence),
            source: SourceKind::Flight,
            // Every operation names its flight by the key it carries.
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: 0,
            },
            centre: self.local,
            kind: EventKind::Flight(operation),
        }
    }

    /// Writes one operation to the table; whether the table took it.
    fn apply(&mut self, flights: &mut FlightDriver, op: FlightOperation) -> bool {
        let event = self.event(flights, op);
        let done = matches!(
            flight_apply_event(flights, &event),
            Ok(outcome) if outcome.adapter_refusal.is_none()
                && !matches!(outcome.operation, Some(TableOutcome::Refused(_)))
        );
        if done {
            self.counters.applied = self.counters.applied.saturating_add(1);
        } else {
            self.counters.refused_by_table = self.counters.refused_by_table.saturating_add(1);
        }
        done
    }

    fn handoff_op(
        &mut self,
        flights: &mut FlightDriver,
        key: FlightKey,
        operation: HandoffOperation,
        from_unit: [u8; 8],
        to_unit: [u8; 8],
    ) -> bool {
        self.apply(
            flights,
            FlightOperation::HandoffByKey {
                key,
                operation,
                from_unit,
                to_unit,
            },
        )
    }

    /// Ends the pending handoff of the flight, as failed or retracted by the unit that offered it.
    fn end_handoff(
        &mut self,
        flights: &mut FlightDriver,
        key: FlightKey,
        operation: HandoffOperation,
    ) -> bool {
        let from = flight_record(flights, &key).map_or([0; 8], |f| f.ho_from);
        self.handoff_op(flights, key, operation, from, [0; 8])
    }

    /// Whether a handoff of the table is between us and `peer`, one of us at each end: `true`
    /// when we offered it, `false` when `peer` did. Any other handoff is none of ours.
    fn between(&self, peer: Unit, picture: Picture) -> Option<bool> {
        let (state, from, to) = picture;
        let is = |end: [u8; 8], unit: Unit| end.get(..4) == Some(&unit[..]);
        if state == HO_NONE {
            None
        } else if is(from, self.local) && is(to, peer) {
            Some(true)
        } else if is(from, peer) && is(to, self.local) {
            Some(false)
        } else {
            None
        }
    }

    /// The neighbour a handoff of the table is with, and whether we offered it.
    fn with_neighbour(&self, picture: Picture) -> Option<(usize, bool)> {
        (0..self.neighbours.len()).find_map(|n| Some((n, self.between(self.peer(n), picture)?)))
    }

    /// Whether the table shows the flight offered from `peer` to us, or from us to `peer`.
    fn offered_with(
        &self,
        flights: &FlightDriver,
        key: &FlightKey,
        peer: Unit,
        from_peer: bool,
    ) -> bool {
        picture(flights, key)
            .is_some_and(|p| p.0 == HO_OFFERED && self.between(peer, p) == Some(!from_peer))
    }

    /// Clears the pending offer of the flight with `peer`, if the table still shows it.
    fn clear_offer(
        &mut self,
        flights: &mut FlightDriver,
        key: FlightKey,
        peer: Unit,
        from_peer: bool,
    ) -> bool {
        !self.offered_with(flights, &key, peer, from_peer)
            || self.end_handoff(flights, key, HandoffOperation::Fail)
    }

    // ---- the open exchanges of one neighbour ----

    fn entries(&self, neighbour: usize) -> &[Open] {
        self.neighbours
            .get(neighbour)
            .map_or(&[], |n| n.open.as_slice())
    }

    fn position(&self, neighbour: usize, matches: impl Fn(&Open) -> bool) -> Option<usize> {
        self.entries(neighbour).iter().position(matches)
    }

    fn entry(&self, neighbour: usize, at: usize) -> Option<Open> {
        self.entries(neighbour).get(at).copied()
    }

    fn set_entry(&mut self, neighbour: usize, at: usize, phase: Phase, asked: Option<u16>) {
        if let Some(open) = self
            .neighbours
            .get_mut(neighbour)
            .and_then(|n| n.open.get_mut(at))
        {
            open.phase = phase;
            open.asked = asked;
        }
    }

    fn remove(&mut self, neighbour: usize, at: usize) {
        if let Some(n) = self.neighbours.get_mut(neighbour) {
            if at < n.open.len() {
                n.open.remove(at);
            }
        }
    }

    /// Whether another exchange with this neighbour can be kept; the controller is told if not.
    fn room(&mut self, neighbour: usize, what: (Kind, bool), flight: &FlightId) -> bool {
        let room = self.entries(neighbour).len() < MAX_OPEN;
        if !room {
            let peer = self.peer(neighbour);
            self.tell(peer, what, flight, NO_ROOM);
        }
        room
    }

    fn keep(&mut self, neighbour: usize, open: Open) {
        if let Some(n) = self.neighbours.get_mut(neighbour) {
            n.open.push(open);
        }
    }

    fn owe(&mut self, neighbour: usize, failed: bool, flight: FlightId, hid: HandoffId) {
        let peer = self.peer(neighbour);
        let Some(n) = self.neighbours.get_mut(neighbour) else {
            return;
        };
        if n.owed.iter().any(|o| o.hid == hid && o.failed == failed) {
            return;
        }
        let dropped = (n.owed.len() >= MAX_BOUND).then(|| n.owed.remove(0));
        n.owed.push(Owed {
            failed,
            flight,
            hid,
            number: None,
            after_ms: 0,
        });
        if let Some(dropped) = dropped {
            let from = dropped.hid.unit == peer;
            self.tell(peer, (Kind::HandoffFail, from), &dropped.flight, NO_ROOM);
        }
    }

    /// Sends what is owed to the neighbour and not on its way.
    fn send_owed(&mut self, neighbour: usize) {
        let now = self.now_ms();
        let count = self.neighbours.get(neighbour).map_or(0, |n| n.owed.len());
        for at in 0..count {
            let mut out = Outbox::new();
            if let Some(n) = self.neighbours.get_mut(neighbour) {
                let waiting = n
                    .owed
                    .get(at)
                    .copied()
                    .filter(|o| o.number.is_none() && now >= o.after_ms);
                let Some(owed) = waiting else { continue };
                let (flight, id) = (owed.flight, owed.hid);
                let body = if owed.failed {
                    Body::HandoffFail { flight, id }
                } else {
                    Body::HandoffConfirm { flight, id }
                };
                let sent = n.link.send(now, None, body, &mut out).ok();
                if let Some(owed) = n.owed.get_mut(at) {
                    owed.number = sent;
                }
            }
            self.flush(neighbour, &out, None);
        }
    }

    fn seen(&self, neighbour: usize, flight: FlightKey) -> Option<Seen> {
        self.neighbours
            .get(neighbour)?
            .seen
            .iter()
            .find(|s| s.flight == flight)
            .copied()
    }

    /// Records `hid` as the newest handoff of the flight heard from the neighbour, unless it is
    /// older than the one held.
    fn note_seen(&mut self, neighbour: usize, flight: FlightKey, hid: HandoffId) {
        let Some(n) = self.neighbours.get_mut(neighbour) else {
            return;
        };
        match n.seen.iter_mut().find(|s| s.flight == flight) {
            Some(s) => {
                if hid.is_after(s.hid) {
                    s.hid = hid;
                }
            }
            None => {
                if n.seen.len() >= MAX_BOUND {
                    n.seen.remove(0);
                }
                n.seen.push(Seen { flight, hid });
            }
        }
    }

    /// A handoff that cannot be completed: its offer is cleared, whoever made it, unless we had
    /// applied its accept, which stands; it is put in doubt and our controller told. When `owe`,
    /// the neighbour is told too.
    fn fail_handoff(
        &mut self,
        flights: &mut FlightDriver,
        neighbour: usize,
        at: usize,
        ending: &str,
        owe: bool,
    ) {
        let Some(open) = self.entry(neighbour, at) else {
            return;
        };
        self.remove(neighbour, at);
        let Some(hid) = open.hid else {
            return;
        };
        let peer = self.peer(neighbour);
        if open.pending() {
            self.clear_offer(flights, open.key, peer, !open.ours);
        }
        self.doubt_handoff(flights, neighbour, open.key);
        if !open.ours {
            self.note_seen(neighbour, open.key, hid);
        }
        self.tell_open(peer, &open, ending);
        if owe {
            self.owe(neighbour, true, open.id, hid);
        }
    }

    // ---- the link ----

    /// Asks the link to a neighbour to open.
    pub fn open(&mut self, neighbour: usize, now_ns: i64) -> Result<(), IfcError> {
        self.clock(now_ns);
        let now = self.now_ms();
        let mut out = Outbox::new();
        let n = self
            .neighbours
            .get_mut(neighbour)
            .ok_or(IfcError::NoNeighbour)?;
        n.link.open(now, &mut out);
        self.flush(neighbour, &out, None);
        Ok(())
    }

    /// Closes the link to a neighbour. What was open with it is not completed, and each is told
    /// as for a lost link.
    pub fn close(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        let mut out = Outbox::new();
        let n = self
            .neighbours
            .get_mut(neighbour)
            .ok_or(IfcError::NoNeighbour)?;
        n.link.close(&mut out);
        self.flush(neighbour, &out, Some(&mut *flights));
        self.link_lost(neighbour, flights);
        Ok(())
    }

    /// What arrived from a neighbour.
    pub fn receive(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        bytes: &[u8],
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        let now = self.now_ms();
        let mut out = Outbox::new();
        let n = self
            .neighbours
            .get_mut(neighbour)
            .ok_or(IfcError::NoNeighbour)?;
        n.link.receive(now, bytes, &mut out);
        self.flush(neighbour, &out, Some(&mut *flights));
        self.send_owed(neighbour);
        self.hold_doubts(flights);
        Ok(())
    }

    /// The time has come to `now_ns`: probes, sends again, time-outs, link loss, flights that
    /// have ended, point-outs the book has given up, and the standing check of every flight.
    pub fn tick(&mut self, now_ns: i64, flights: &mut FlightDriver) {
        self.clock(now_ns);
        self.look(flights);
        for neighbour in 0..self.neighbours.len() {
            let now = self.now_ms();
            let mut out = Outbox::new();
            if let Some(n) = self.neighbours.get_mut(neighbour) {
                n.link.tick(now, &mut out);
            }
            self.flush(neighbour, &out, Some(&mut *flights));
            self.expired_point_outs(neighbour, flights);
            self.send_owed(neighbour);
        }
        self.release_ended(flights);
        for neighbour in 0..self.neighbours.len() {
            self.run_checks(neighbour, flights);
        }
        self.hold_doubts(flights);
    }

    /// Once for each bound flight and neighbour, before the first message, tick or entry after it
    /// is bound: an offer the table already shows with the neighbour is one no exchange can
    /// complete (we have started again), so it is cleared, put in doubt and told. Then the open
    /// exchanges are compared with the table, so that nothing is written over a change not seen.
    fn look(&mut self, flights: &mut FlightDriver) {
        let count = self.neighbours.len();
        for at in 0..self.bound.len() {
            let Some(bound) = self.bound.get(at).copied() else {
                break;
            };
            if let Some(slot) = self.bound.get_mut(at) {
                slot.looked = count;
            }
            for neighbour in bound.looked..count {
                let peer = self.peer(neighbour);
                self.unknown_point_outs(flights, neighbour, bound);
                let offered = picture(flights, &bound.key)
                    .filter(|p| p.0 == HO_OFFERED)
                    .and_then(|p| self.between(peer, p));
                if let Some(ours) = offered {
                    self.clear_offer(flights, bound.key, peer, !ours);
                    self.doubt_handoff(flights, neighbour, bound.key);
                    self.tell(peer, (Kind::HandoffInitiate, !ours), &bound.id, NOT_KNOWN);
                }
            }
        }
        self.compare(flights);
        self.hold_doubts(flights);
    }

    /// A point-out the book shows open between us and the neighbour that no exchange of ours
    /// made (we have started again) is ended there and told.
    fn unknown_point_outs(&mut self, flights: &mut FlightDriver, neighbour: usize, bound: Bound) {
        let peer = self.peer(neighbour);
        let is = |end: [u8; 8], unit: Unit| end.get(..4) == Some(&unit[..]);
        let open: Vec<([u8; 8], [u8; 8])> = po_open(flight_pointouts(flights))
            .filter(|p| {
                p.subject == bound.subject
                    && (is(p.from, self.local) && is(p.to, peer)
                        || is(p.from, peer) && is(p.to, self.local))
            })
            .map(|p| (p.from, p.to))
            .collect();
        for (from, to) in open {
            if self
                .position(neighbour, |o| o.hid.is_none() && o.key == bound.key)
                .is_none()
            {
                self.point_out_end(flights, bound, from, to, End::Cancel);
                let what = (Kind::PointOutRequest, is(from, peer));
                self.tell(peer, what, &bound.id, NOT_KNOWN);
            }
        }
    }

    /// Whether the table still shows the handoff an exchange has open: offered, or once its accept
    /// is applied, accepted or taken.
    fn shows(&self, flights: &FlightDriver, neighbour: usize, open: &Open) -> bool {
        let peer = self.peer(neighbour);
        flight_record(flights, &open.key).is_some_and(|f| {
            let between = self.between(peer, (f.ho_state, f.ho_from, f.ho_to)) == Some(open.ours);
            if open.pending() {
                f.ho_state == HO_OFFERED && between
            } else {
                f.ho_state == HO_ACCEPTED && between || f.owner.get(..4) == Some(&peer[..])
            }
        })
    }

    /// Ends each open exchange whose handoff the flight table no longer shows. A flight that has
    /// ended is left to [`Self::release_ended`]. What the table shows with no exchange is the
    /// standing check's.
    fn compare(&mut self, flights: &mut FlightDriver) {
        for neighbour in 0..self.neighbours.len() {
            let mut at = 0;
            while let Some(open) = self.entry(neighbour, at) {
                let live = flight_record(flights, &open.key).is_some_and(|f| flight_is_live(&f));
                if open.hid.is_none() || !live || self.shows(flights, neighbour, &open) {
                    at += 1;
                } else {
                    self.fail_handoff(flights, neighbour, at, CHANGED_HERE, true);
                }
            }
        }
    }

    /// The controller says the flight's handoff is settled (agreed by voice, say): its doubt ends.
    /// If the neighbour's statements still differ after that it is told and marked again
    /// (OA-IFC-032). A flight with no doubt to end is refused, as is one the table will not clear.
    pub fn settle_handoff(
        &mut self,
        now_ns: i64,
        key: FlightKey,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        live(flights, key)?;
        self.settle(flights, key)
    }

    /// Releases the bindings of flights that have ended, telling what was open for them.
    fn release_ended(&mut self, flights: &mut FlightDriver) {
        let ended: Vec<Bound> = self
            .bound
            .iter()
            .filter(|b| flight_record(flights, &b.key).is_none_or(|f| !flight_is_live(&f)))
            .copied()
            .collect();
        for bound in ended {
            for neighbour in 0..self.neighbours.len() {
                while let Some(at) = self.position(neighbour, |o| o.key == bound.key) {
                    let Some(open) = self.entry(neighbour, at) else {
                        break;
                    };
                    let peer = self.peer(neighbour);
                    self.remove(neighbour, at);
                    self.tell_open(peer, &open, FLIGHT_ENDED);
                    if let Some(hid) = open.hid {
                        if !open.ours {
                            self.note_seen(neighbour, open.key, hid);
                        }
                        self.owe(neighbour, true, open.id, hid);
                    }
                }
            }
            self.bound.retain(|b| b.key != bound.key);
            self.unwatch(bound.key);
        }
    }

    /// Ends the point-outs the book no longer holds open, or holds past their time.
    fn expired_point_outs(&mut self, neighbour: usize, flights: &FlightDriver) {
        let peer = self.peer(neighbour);
        let now = self.now_ms();
        let mut at = 0;
        while let Some(open) = self.entry(neighbour, at) {
            let gone = open.hid.is_none()
                && open.phase != Phase::Retracting
                && self.bound_key(open.key).is_ok_and(|bound| {
                    let to = unit8(if open.ours { peer } else { self.local }, open.sector);
                    !po_open(flight_pointouts(flights))
                        .any(|p| p.subject == bound.subject && p.to == to && !po_due(p, now))
                });
            if gone {
                self.remove(neighbour, at);
                self.tell_open(peer, &open, TIMED_OUT);
            } else {
                at += 1;
            }
        }
    }

    /// Queues what the link wants sent and handles what it reports.
    fn flush(&mut self, neighbour: usize, out: &Outbox, mut flights: Option<&mut FlightDriver>) {
        for message in out.messages() {
            if let Some((frame, len)) = oa_ifc::frame(message) {
                self.outbound
                    .push((neighbour, frame.get(..len).unwrap_or(&[]).to_vec()));
            }
        }
        for event in out.events() {
            if let Some(flights) = flights.as_deref_mut() {
                self.handle(neighbour, event, flights);
            }
        }
    }

    fn answer(
        &mut self,
        neighbour: usize,
        number: u16,
        answer: Answer,
        flights: &mut FlightDriver,
    ) {
        let mut out = Outbox::new();
        if let Some(n) = self.neighbours.get_mut(neighbour) {
            let _ = n.link.answer(number, answer, &mut out);
        }
        self.flush(neighbour, &out, Some(&mut *flights));
    }

    // ---- what the link reports ----

    fn handle(&mut self, neighbour: usize, event: &Event, flights: &mut FlightDriver) {
        let peer = self.peer(neighbour);
        match *event {
            Event::LinkUp => {
                let now = self.now_ms();
                if let Some(n) = self.neighbours.get_mut(neighbour) {
                    n.up_ms = now;
                }
            }
            Event::LinkLost(_) => self.link_lost(neighbour, flights),
            Event::Stated(message) => self.stated(neighbour, &message, flights),
            Event::Request(message) => self.request(neighbour, &message, flights),
            Event::NoRoom { kind, flight } => {
                let theirs = matches!(kind, Kind::HandoffInitiate | Kind::PointOutRequest);
                self.tell(peer, (kind, theirs), &flight, NO_ROOM);
            }
            Event::Answered {
                kind,
                flight,
                reply,
                number,
            } => self.answered(neighbour, kind, &flight, number, reply, flights),
            Event::Failed {
                kind,
                flight,
                cause,
                number,
            } => self.failed(neighbour, kind, &flight, number, cause, flights),
        }
    }

    /// The link is lost: nothing still open with the neighbour can be completed. It ends on both
    /// sides, each finding the loss for itself: an offer is cleared, whoever made it, an accept
    /// already applied stands, and every handoff is in doubt and told (JO 7110.65BB 13-1-15,
    /// OA-IFC-023). Nothing is owed the neighbour of it, and nothing it sent before can arrive
    /// after. What the two then hold is compared when the link is back.
    fn link_lost(&mut self, neighbour: usize, flights: &mut FlightDriver) {
        let peer = self.peer(neighbour);
        while let Some(open) = self.entry(neighbour, 0) {
            if open.hid.is_some() {
                self.fail_handoff(flights, neighbour, 0, NOT_COMPLETED_LINK_LOST, false);
                continue;
            }
            self.remove(neighbour, 0);
            // Neither side knows what the other holds, so it ends on both: ours unless already
            // cancelled, theirs always.
            if !open.ours || open.phase == Phase::Offered {
                if let Some((bound, owner)) = self
                    .bound_key(open.key)
                    .ok()
                    .and_then(|b| flight_record(flights, &b.key).map(|f| (b, f.owner)))
                {
                    let (from, to) = if open.ours {
                        (owner, unit8(peer, open.sector))
                    } else {
                        (unit8(peer, NO_SECTOR), unit8(self.local, open.sector))
                    };
                    self.point_out_end(flights, bound, from, to, End::Cancel);
                }
            }
            self.tell_open(peer, &open, NOT_COMPLETED_LINK_LOST);
        }
        if let Some(n) = self.neighbours.get_mut(neighbour) {
            n.owed.clear();
            n.seen.clear();
            n.withdrawn.clear();
        }
        self.forget_statements(neighbour);
    }

    /// The neighbour answered one of our exchanges.
    fn answered(
        &mut self,
        neighbour: usize,
        kind: Kind,
        flight: &FlightId,
        number: u16,
        reply: Reply,
        flights: &mut FlightDriver,
    ) {
        let peer = self.peer(neighbour);
        match kind {
            Kind::HandoffConfirm | Kind::HandoffFail => {
                // Refused, it is owed still (its flight may not be bound there yet), unless the
                // flight has ended here too: then neither side has anything of it.
                let refused = matches!(reply, Reply::Reject(_)) && self.bound_id(flight).is_some();
                let after = self.now_ms().saturating_add(STATE_EVERY_MS);
                if let Some(n) = self.neighbours.get_mut(neighbour) {
                    if refused {
                        for owed in n.owed.iter_mut().filter(|o| o.number == Some(number)) {
                            owed.number = None;
                            owed.after_ms = after;
                        }
                    } else {
                        n.owed.retain(|o| o.number != Some(number));
                    }
                }
            }
            Kind::HandoffInitiate | Kind::HandoffAccept | Kind::HandoffRetract => {
                // An answer to nothing still open changes nothing: what closed it was told.
                let at = self.position(neighbour, |o| {
                    o.hid.is_some()
                        && o.id == *flight
                        && if kind == Kind::HandoffInitiate {
                            o.ours && o.number == number
                        } else {
                            o.asked == Some(number)
                        }
                });
                if let Some(at) = at {
                    self.handoff_answered(neighbour, at, kind, reply, flights);
                }
            }
            Kind::Plan => {
                if let Some(n) = exchange_notice(kind, flight, &peer, Outcome::Answered(reply)) {
                    self.push_notice(peer, n.as_str());
                }
            }
            _ => self.point_out_answered(neighbour, kind, flight, number, reply, flights),
        }
    }

    fn handoff_answered(
        &mut self,
        neighbour: usize,
        at: usize,
        kind: Kind,
        reply: Reply,
        flights: &mut FlightDriver,
    ) {
        let Some(open) = self.entry(neighbour, at) else {
            return;
        };
        let (Ok(bound), Some(hid)) = (self.bound_key(open.key), open.hid) else {
            return;
        };
        let peer = self.peer(neighbour);
        match (kind, reply) {
            (Kind::HandoffInitiate, _) if open.phase == Phase::Applied => {}
            (Kind::HandoffInitiate, Reply::Reject(reason)) => {
                self.remove(neighbour, at);
                self.clear_offer(flights, bound.key, peer, false);
                // Refused because our own retraction got there first: nothing to tell.
                if !(open.phase == Phase::Retracting && reason == RejectReason::Retracted) {
                    self.tell_refused(peer, kind, &open.id, reason);
                }
            }
            (Kind::HandoffInitiate, Reply::Ack { differs: true, .. }) => {
                self.fail_handoff(flights, neighbour, at, PICTURE_DIFFERS, true);
            }
            (Kind::HandoffInitiate, Reply::Ack { routed, .. }) => {
                // A handoff asked of no sector is routed by the receiver, as an RLA does.
                let entered = routed
                    .filter(|_| open.sector == NO_SECTOR)
                    .is_none_or(|to| self.route_to(flights, bound.key, peer, to.sector));
                if !entered {
                    self.fail_handoff(flights, neighbour, at, NOT_ENTERED, true);
                }
            }
            (Kind::HandoffRetract, Reply::Ack { differs: false, .. }) => {
                if self.end_handoff(flights, bound.key, HandoffOperation::Retract) {
                    self.remove(neighbour, at);
                } else {
                    self.fail_handoff(flights, neighbour, at, NOT_ENTERED, true);
                }
            }
            // The retraction stands whatever the neighbour made of it.
            (Kind::HandoffRetract, Reply::Ack { .. }) => {
                self.fail_handoff(flights, neighbour, at, PICTURE_DIFFERS, true);
            }
            (Kind::HandoffRetract, Reply::Reject(reason)) => {
                self.tell_refused(peer, kind, &open.id, reason);
                self.fail_handoff(flights, neighbour, at, NOT_COMPLETED_NO_ANSWER, true);
            }
            (Kind::HandoffAccept, Reply::Ack { differs: false, .. }) => {
                // The owner applied our controller's accept: now it is applied here.
                let to = unit8(self.local, open.sector);
                if self.handoff_op(flights, bound.key, HandoffOperation::Accept, [0; 8], to) {
                    self.remove(neighbour, at);
                    self.note_seen(neighbour, open.key, hid);
                    self.owe(neighbour, false, open.id, hid);
                } else {
                    self.fail_handoff(flights, neighbour, at, NOT_ENTERED, true);
                }
            }
            (Kind::HandoffAccept, Reply::Ack { .. }) => {
                self.fail_handoff(flights, neighbour, at, PICTURE_DIFFERS, true);
            }
            (Kind::HandoffAccept, Reply::Reject(RejectReason::Retracted)) => {
                self.remove(neighbour, at);
                self.clear_offer(flights, bound.key, peer, true);
                self.note_seen(neighbour, open.key, hid);
                self.tell_refused(peer, kind, &open.id, RejectReason::Retracted);
            }
            (Kind::HandoffAccept, Reply::Reject(reason)) => {
                // The owner could not take it (a sector it does not hold, say): still offered.
                self.set_entry(neighbour, at, Phase::Offered, None);
                self.tell_refused(peer, kind, &open.id, reason);
            }
            _ => {}
        }
    }

    fn tell_refused(&mut self, peer: Unit, kind: Kind, flight: &FlightId, reason: RejectReason) {
        let outcome = Outcome::Answered(Reply::Reject(reason));
        if let Some(n) = exchange_notice(kind, flight, &peer, outcome) {
            self.push_notice(peer, n.as_str());
        }
    }

    /// Moves our offer to the sector the neighbour routed it to.
    fn route_to(
        &mut self,
        flights: &mut FlightDriver,
        key: FlightKey,
        peer: Unit,
        sector: [u8; 2],
    ) -> bool {
        let from = flight_record(flights, &key).map_or([0; 8], |f| f.owner);
        self.handoff_op(
            flights,
            key,
            HandoffOperation::Update,
            from,
            unit8(peer, sector),
        )
    }

    fn point_out_answered(
        &mut self,
        neighbour: usize,
        kind: Kind,
        flight: &FlightId,
        number: u16,
        reply: Reply,
        flights: &mut FlightDriver,
    ) {
        let peer = self.peer(neighbour);
        let request = kind == Kind::PointOutRequest;
        let at = self.position(neighbour, |o| {
            o.hid.is_none()
                && o.id == *flight
                && if request {
                    o.ours && o.number == number
                } else {
                    o.asked == Some(number)
                }
        });
        let Some((at, open, bound)) = at.and_then(|at| {
            let open = self.entry(neighbour, at)?;
            Some((at, open, self.bound_key(open.key).ok()?))
        }) else {
            return;
        };
        if let Some(n) = exchange_notice(kind, flight, &peer, Outcome::Answered(reply)) {
            self.push_notice(peer, n.as_str());
        }
        match (kind, reply) {
            (Kind::PointOutRequest, Reply::Reject(_)) => {
                let from = flight_record(flights, &bound.key).map_or([0; 8], |f| f.owner);
                self.point_out_end(flights, bound, from, unit8(peer, open.sector), End::Cancel);
                self.remove(neighbour, at);
            }
            (Kind::PointOutApprove | Kind::PointOutRefuse, Reply::Ack { differs: false, .. }) => {
                // Our controller's decision on the neighbour's point-out stands once acknowledged.
                let end = if kind == Kind::PointOutApprove {
                    End::Approve
                } else {
                    End::Refuse
                };
                let by = unit8(self.local, open.sector);
                self.point_out_end(flights, bound, unit8(peer, NO_SECTOR), by, end);
                self.remove(neighbour, at);
            }
            (Kind::PointOutCancel, _) => self.remove(neighbour, at),
            // Refused: our controller may decide again.
            (Kind::PointOutApprove | Kind::PointOutRefuse, Reply::Reject(_)) => {
                self.set_entry(neighbour, at, Phase::Offered, None);
            }
            _ => {}
        }
    }

    /// One of our exchanges ended with no answer. What a lost link or a close ends is told by
    /// [`Self::link_lost`].
    fn failed(
        &mut self,
        neighbour: usize,
        kind: Kind,
        flight: &FlightId,
        number: u16,
        cause: FailCause,
        flights: &mut FlightDriver,
    ) {
        if matches!(kind, Kind::HandoffConfirm | Kind::HandoffFail) {
            // Owed still: it goes again.
            if let Some(n) = self.neighbours.get_mut(neighbour) {
                for owed in n.owed.iter_mut().filter(|o| o.number == Some(number)) {
                    owed.number = None;
                }
            }
            return;
        }
        if cause != FailCause::NoAnswer {
            return;
        }
        let peer = self.peer(neighbour);
        let handoff = matches!(
            kind,
            Kind::HandoffInitiate | Kind::HandoffAccept | Kind::HandoffRetract
        );
        let opening = matches!(kind, Kind::HandoffInitiate | Kind::PointOutRequest);
        let at = self.position(neighbour, |o| {
            o.hid.is_some() == handoff
                && o.id == *flight
                && if opening {
                    o.ours && o.number == number
                } else {
                    o.asked == Some(number)
                }
        });
        if kind == Kind::Plan {
            if let Some(n) = exchange_notice(kind, flight, &peer, Outcome::Failed(cause)) {
                self.push_notice(peer, n.as_str());
            }
            return;
        }
        let Some((at, open)) = at.and_then(|at| Some((at, self.entry(neighbour, at)?))) else {
            return;
        };
        if handoff {
            // What the neighbour did with it is not known. An accept already applied stands.
            if open.phase != Phase::Applied {
                self.fail_handoff(flights, neighbour, at, NOT_COMPLETED_NO_ANSWER, true);
            }
            return;
        }
        if let Some(n) = exchange_notice(kind, flight, &peer, Outcome::Failed(cause)) {
            self.push_notice(peer, n.as_str());
        }
        if kind == Kind::PointOutRequest {
            if let Some((bound, from)) = self
                .bound_key(open.key)
                .ok()
                .and_then(|b| flight_record(flights, &b.key).map(|f| (b, f.owner)))
            {
                self.point_out_end(flights, bound, from, unit8(peer, open.sector), End::Cancel);
            }
        }
        if matches!(kind, Kind::PointOutRequest | Kind::PointOutCancel) {
            self.remove(neighbour, at);
        } else {
            self.set_entry(neighbour, at, Phase::Offered, None);
        }
    }

    // ---- what a neighbour asks of us ----

    fn request(&mut self, neighbour: usize, message: &Message, flights: &mut FlightDriver) {
        let number = message.header.number;
        let asked = self.flight_asked(neighbour, message);
        let answer = match asked {
            _ if message.body.kind() == Kind::Plan => self.plan_sent(neighbour, message),
            // A confirmation or a failure acts on the handoff it names and on nothing else.
            Some(bound)
                if !matches!(
                    message.body.kind(),
                    Kind::HandoffConfirm | Kind::HandoffFail
                ) && self.held_by_other(neighbour, bound, flights) =>
            {
                self.counters.not_holder = self.counters.not_holder.saturating_add(1);
                Answer::Reject(RejectReason::WrongState)
            }
            Some(bound) => self.request_bound(neighbour, message, bound, flights),
            None => {
                self.counters.unbound = self.counters.unbound.saturating_add(1);
                Answer::Reject(RejectReason::UnknownFlight)
            }
        };
        self.answer(neighbour, number, answer, flights);
    }

    /// A flight plan from a neighbour: nothing here puts it in the flight table, so it is not
    /// acknowledged as held. It is refused, and our controller told.
    fn plan_sent(&mut self, neighbour: usize, message: &Message) -> Answer {
        self.counters.plans_refused = self.counters.plans_refused.saturating_add(1);
        if let Some(flight) = message.body.flight() {
            let peer = self.peer(neighbour);
            self.tell(peer, (Kind::Plan, true), &flight, PLAN_NOT_TAKEN);
        }
        Answer::Reject(RejectReason::NotAccepting)
    }

    /// Whether another neighbour holds the flight, so that this one has no say in it: it controls
    /// it, or a handoff or point-out of it is under way with it, and none is with this one.
    fn held_by_other(&self, neighbour: usize, bound: Bound, flights: &FlightDriver) -> bool {
        let Some(f) = flight_record(flights, &bound.key) else {
            return false;
        };
        let shown = (f.ho_state, f.ho_from, f.ho_to);
        if self.position(neighbour, |o| o.key == bound.key).is_some()
            || self.between(self.peer(neighbour), shown).is_some()
        {
            return false;
        }
        (0..self.neighbours.len())
            .filter(|&other| other != neighbour)
            .any(|other| {
                let peer = self.peer(other);
                f.owner.get(..4) == Some(&peer[..])
                    || self.between(peer, shown).is_some()
                    || self.position(other, |o| o.key == bound.key).is_some()
            })
    }

    /// The bound flight a neighbour's message is about. A message of something already open is
    /// found by what is open, whatever identity it names; else by the identity.
    fn flight_asked(&self, neighbour: usize, message: &Message) -> Option<Bound> {
        let held = match message.body {
            Body::HandoffAccept { id, .. }
            | Body::HandoffRetract { id, .. }
            | Body::HandoffConfirm { id, .. }
            | Body::HandoffFail { id, .. } => self
                .entries(neighbour)
                .iter()
                .find(|o| o.hid == Some(id))
                .map(|o| o.key)
                .or_else(|| {
                    let n = self.neighbours.get(neighbour)?;
                    n.seen.iter().find(|s| s.hid == id).map(|s| s.flight)
                }),
            Body::PointOutApprove { .. }
            | Body::PointOutRefuse { .. }
            | Body::PointOutCancel { .. } => {
                let ours = !matches!(message.body, Body::PointOutCancel { .. });
                self.entries(neighbour)
                    .iter()
                    .find(|o| {
                        o.hid.is_none()
                            && o.ours == ours
                            && message.header.reference == Some(o.number)
                    })
                    .map(|o| o.key)
            }
            _ => None,
        };
        match held {
            Some(key) => self.bound_key(key).ok(),
            None => message.body.flight().and_then(|f| self.bound_id(&f)),
        }
    }

    fn request_bound(
        &mut self,
        neighbour: usize,
        message: &Message,
        bound: Bound,
        flights: &mut FlightDriver,
    ) -> Answer {
        match message.body {
            Body::HandoffInitiate { id, to, .. } => {
                let number = message.header.number;
                self.offered_to_us(neighbour, bound, id, to.sector, number, flights)
            }
            Body::HandoffAccept { id, by, .. } => {
                self.accept_asked(neighbour, bound, id, by, flights)
            }
            Body::HandoffRetract { id, .. } => self.retracted(neighbour, bound, id, flights),
            Body::HandoffConfirm { id, .. } => self.confirmed(neighbour, id),
            Body::HandoffFail { id, .. } => self.failed_there(neighbour, bound, id, flights),
            Body::PointOutRequest { to, .. } => {
                if self.withdrawn(neighbour, message.header.number) {
                    return Answer::Reject(RejectReason::WrongState);
                }
                let open = Open {
                    key: bound.key,
                    id: bound.id,
                    hid: None,
                    ours: false,
                    number: message.header.number,
                    asked: None,
                    sector: to.sector,
                    phase: Phase::Offered,
                };
                self.point_out_asked(neighbour, bound, open, flights)
            }
            Body::PointOutApprove { .. } | Body::PointOutRefuse { .. } => {
                let approve = matches!(message.body, Body::PointOutApprove { .. });
                self.point_out_decided(neighbour, bound, message, approve, flights)
            }
            Body::PointOutCancel { .. } => {
                self.point_out_cancelled(neighbour, bound, message.header.reference, flights)
            }
            _ => Answer::Reject(RejectReason::WrongState),
        }
    }

    /// Whether `hid` is a handoff of the neighbour's present start.
    fn of_neighbour(&self, neighbour: usize, hid: HandoffId) -> bool {
        self.neighbours
            .get(neighbour)
            .is_some_and(|n| hid.unit == n.name && Some(hid.session) == n.link.peer_session())
    }

    fn theirs(&self, neighbour: usize, flight: FlightKey) -> Option<usize> {
        self.position(neighbour, |o| o.hid.is_some() && !o.ours && o.key == flight)
    }

    /// The neighbour offers us a handoff.
    fn offered_to_us(
        &mut self,
        neighbour: usize,
        bound: Bound,
        hid: HandoffId,
        sector: [u8; 2],
        number: u16,
        flights: &mut FlightDriver,
    ) -> Answer {
        if !self.of_neighbour(neighbour, hid) {
            return Answer::Reject(RejectReason::WrongState);
        }
        // Heard again after its kept answer was forgotten: it is open here still.
        if let Some(open) = self
            .theirs(neighbour, bound.key)
            .and_then(|at| self.entry(neighbour, at))
            .filter(|open| open.hid == Some(hid))
        {
            return self.routed(AckState::HandoffOffered, open.sector);
        }
        if self
            .seen(neighbour, bound.key)
            .is_some_and(|s| !hid.is_after(s.hid))
        {
            return Answer::Reject(RejectReason::Retracted);
        }
        let peer = self.peer(neighbour);
        // The owner has moved on from any earlier offer of this flight.
        if let Some(at) = self.theirs(neighbour, bound.key) {
            if let Some(old) = self.entry(neighbour, at) {
                if old.phase == Phase::Accepting {
                    self.tell_open(peer, &old, RETRACTED_BY_NEIGHBOUR);
                }
            }
            self.remove(neighbour, at);
        }
        self.clear_offer(flights, bound.key, peer, true);
        let owner = flight_record(flights, &bound.key).map_or([0; 8], |f| f.owner);
        let what = (Kind::HandoffInitiate, true);
        if !self.room(neighbour, what, &bound.id) {
            self.doubt_handoff(flights, neighbour, bound.key);
            return Answer::Reject(RejectReason::TableFull);
        }
        // Only a flight held by the neighbour can be offered by it: the offer comes from the
        // position that holds it, whichever sector that is.
        let ok = owner.get(..4) == Some(&peer[..])
            && self.handoff_op(
                flights,
                bound.key,
                HandoffOperation::Offer,
                owner,
                unit8(self.local, sector),
            );
        self.note_seen(neighbour, bound.key, hid);
        if !ok {
            self.doubt_handoff(flights, neighbour, bound.key);
            self.tell(peer, what, &bound.id, NOT_ENTERED);
            return Answer::Reject(RejectReason::WrongState);
        }
        self.keep(
            neighbour,
            Open {
                key: bound.key,
                id: bound.id,
                hid: Some(hid),
                ours: false,
                number,
                asked: None,
                sector,
                phase: Phase::Offered,
            },
        );
        self.routed(AckState::HandoffOffered, sector)
    }

    /// The acknowledgement of a request, naming the sector of ours it is with.
    fn routed(&self, state: AckState, sector: [u8; 2]) -> Answer {
        let unit = self.local;
        ack(state, Some(Target { unit, sector }))
    }

    /// The neighbour's controller accepts our handoff: the owner decides.
    fn accept_asked(
        &mut self,
        neighbour: usize,
        bound: Bound,
        hid: HandoffId,
        by: Target,
        flights: &mut FlightDriver,
    ) -> Answer {
        let peer = self.peer(neighbour);
        let at = self.position(neighbour, |o| o.ours && o.hid == Some(hid));
        let Some((at, open)) = at.and_then(|at| Some((at, self.entry(neighbour, at)?))) else {
            // Taken back, failed or never ours.
            return Answer::Reject(RejectReason::Retracted);
        };
        match open.phase {
            Phase::Applied => return ack(AckState::HandoffAccepted, None),
            Phase::Offered => {}
            _ => return Answer::Reject(RejectReason::Retracted),
        }
        if by.unit != peer {
            return Answer::Reject(RejectReason::WrongState);
        }
        let record = flight_record(flights, &bound.key);
        // The accept of a handoff asked of no sector can overtake the answer that routed it.
        let unrouted = record.is_some_and(|f| f.ho_to == unit8(peer, NO_SECTOR));
        if open.sector == NO_SECTOR && unrouted && by.sector != NO_SECTOR {
            self.route_to(flights, bound.key, peer, by.sector);
        }
        let to = unit8(peer, by.sector);
        if self.handoff_op(flights, bound.key, HandoffOperation::Accept, [0; 8], to) {
            self.set_entry(neighbour, at, Phase::Applied, None);
            return ack(AckState::HandoffAccepted, None);
        }
        if self.offered_with(flights, &bound.key, peer, false) {
            // Refused, and the offer stands.
            self.tell_open(peer, &open, NOT_ENTERED);
            return Answer::Reject(RejectReason::WrongState);
        }
        self.fail_handoff(flights, neighbour, at, NOT_ENTERED, true);
        Answer::Reject(RejectReason::WrongState)
    }

    /// The neighbour takes back a handoff it offered us: the owner has decided.
    fn retracted(
        &mut self,
        neighbour: usize,
        bound: Bound,
        hid: HandoffId,
        flights: &mut FlightDriver,
    ) -> Answer {
        if !self.of_neighbour(neighbour, hid) {
            return Answer::Reject(RejectReason::WrongState);
        }
        let peer = self.peer(neighbour);
        let at = self.position(neighbour, |o| !o.ours && o.hid == Some(hid));
        if let Some((at, open)) = at.and_then(|at| Some((at, self.entry(neighbour, at)?))) {
            if !self.clear_offer(flights, bound.key, peer, true) {
                self.fail_handoff(flights, neighbour, at, NOT_ENTERED, false);
                return Answer::Reject(RejectReason::WrongState);
            }
            self.remove(neighbour, at);
            if open.phase == Phase::Accepting {
                self.tell_open(peer, &open, RETRACTED_BY_NEIGHBOUR);
            }
        }
        // It may have overtaken the offer, which is then late.
        self.note_seen(neighbour, bound.key, hid);
        ack(AckState::HandoffRetracted, None)
    }

    /// The neighbour has applied the accept we told it was applied.
    fn confirmed(&mut self, neighbour: usize, hid: HandoffId) -> Answer {
        if hid.unit != self.local || hid.session != self.session {
            return Answer::Reject(RejectReason::WrongState);
        }
        let at = self.position(neighbour, |o| {
            o.ours && o.hid == Some(hid) && o.phase == Phase::Applied
        });
        if let Some(at) = at {
            self.remove(neighbour, at);
        }
        ack(AckState::HandoffAccepted, None)
    }

    /// The neighbour has given up a handoff, ours or its own. One not open here needs nothing: what
    /// the table shows of it is the standing check's.
    fn failed_there(
        &mut self,
        neighbour: usize,
        bound: Bound,
        hid: HandoffId,
        flights: &mut FlightDriver,
    ) -> Answer {
        let peer = self.peer(neighbour);
        if hid.unit != self.local && hid.unit != peer {
            return Answer::Reject(RejectReason::WrongState);
        }
        if let Some(at) = self.position(neighbour, |o| o.hid == Some(hid)) {
            self.fail_handoff(flights, neighbour, at, FAILED_BY_NEIGHBOUR, false);
        }
        if hid.unit == peer {
            self.note_seen(neighbour, bound.key, hid);
        }
        ack(AckState::HandoffRetracted, None)
    }

    fn point_out_decided(
        &mut self,
        neighbour: usize,
        bound: Bound,
        message: &Message,
        approve: bool,
        flights: &mut FlightDriver,
    ) -> Answer {
        let peer = self.peer(neighbour);
        let at = self.position(neighbour, |o| {
            o.hid.is_none() && o.ours && o.key == bound.key && o.phase == Phase::Offered
        });
        let Some((at, open)) = at
            .and_then(|at| Some((at, self.entry(neighbour, at)?)))
            .filter(|(_, o)| message.header.reference == Some(o.number))
        else {
            return Answer::Reject(RejectReason::WrongState);
        };
        let from = flight_record(flights, &bound.key).map_or([0; 8], |f| f.owner);
        let end = if approve { End::Approve } else { End::Refuse };
        let ok = self.point_out_end(flights, bound, from, unit8(peer, open.sector), end);
        self.remove(neighbour, at);
        match (ok, approve) {
            (false, _) => {
                self.tell_open(peer, &open, NOT_ENTERED);
                Answer::Reject(RejectReason::WrongState)
            }
            (true, true) => ack(AckState::PointOutApproved, None),
            (true, false) => ack(AckState::PointOutRefused, None),
        }
    }

    fn point_out_cancelled(
        &mut self,
        neighbour: usize,
        bound: Bound,
        request: Option<u16>,
        flights: &mut FlightDriver,
    ) -> Answer {
        let peer = self.peer(neighbour);
        let at = self.position(neighbour, |o| {
            o.hid.is_none() && !o.ours && o.key == bound.key
        });
        let Some((at, open)) = at.and_then(|at| Some((at, self.entry(neighbour, at)?))) else {
            self.withdraw(neighbour, request);
            return Answer::Reject(RejectReason::WrongState);
        };
        let ok = self.point_out_end(
            flights,
            bound,
            unit8(peer, NO_SECTOR),
            unit8(self.local, open.sector),
            End::Cancel,
        );
        self.remove(neighbour, at);
        if ok {
            ack(AckState::PointOutCancelled, None)
        } else {
            self.tell_open(peer, &open, NOT_ENTERED);
            Answer::Reject(RejectReason::WrongState)
        }
    }

    /// Keeps the number of a request cancelled before it arrived, so it is not opened when it
    /// does.
    fn withdraw(&mut self, neighbour: usize, request: Option<u16>) {
        let (Some(n), Some(request)) = (self.neighbours.get_mut(neighbour), request) else {
            return;
        };
        if n.withdrawn.len() >= MAX_OPEN {
            n.withdrawn.remove(0);
        }
        n.withdrawn.push(request);
    }

    fn withdrawn(&self, neighbour: usize, request: u16) -> bool {
        self.neighbours
            .get(neighbour)
            .is_some_and(|n| n.withdrawn.contains(&request))
    }

    /// A neighbour asks for a point-out of a bound flight: it is opened in the book, from the
    /// neighbour to the sector asked of, and the answer says where it was routed.
    fn point_out_asked(
        &mut self,
        neighbour: usize,
        bound: Bound,
        open: Open,
        flights: &mut FlightDriver,
    ) -> Answer {
        let peer = self.peer(neighbour);
        let from = unit8(peer, NO_SECTOR);
        let at = self.position(neighbour, |o| {
            o.hid.is_none() && !o.ours && o.key == bound.key
        });
        if let Some((at, old)) = at.and_then(|at| Some((at, self.entry(neighbour, at)?))) {
            // Heard again after its kept answer was forgotten.
            if old.number == open.number {
                return self.routed(AckState::PointOutOpen, old.sector);
            }
            // The neighbour has one open at a time: it has ended the earlier one.
            let to = unit8(self.local, old.sector);
            self.point_out_end(flights, bound, from, to, End::Cancel);
            self.remove(neighbour, at);
        }
        if !self.room(neighbour, (Kind::PointOutRequest, true), &bound.id) {
            return Answer::Reject(RejectReason::TableFull);
        }
        let handoff = flight_record(flights, &bound.key).map_or(0, |f| f.ho_state);
        let mut book = flight_pointouts(flights).clone();
        let done = po_request_during(
            &mut book,
            bound.subject,
            from,
            unit8(self.local, open.sector),
            handoff,
            self.now_ms(),
        );
        match done {
            Ok(_) => {
                flight_pointouts_set(flights, book);
                self.keep(neighbour, open);
                self.routed(AckState::PointOutOpen, open.sector)
            }
            Err(oa_flight::PoRefusal::AlreadyOpen) => Answer::Reject(RejectReason::Duplicate),
            Err(oa_flight::PoRefusal::BookFull) => Answer::Reject(RejectReason::TableFull),
            Err(_) => Answer::Reject(RejectReason::WrongState),
        }
    }

    /// Ends the point-out of a bound flight in the book. `from` is the requesting position and
    /// `to` the receiving one.
    fn point_out_end(
        &mut self,
        flights: &mut FlightDriver,
        bound: Bound,
        from: [u8; 8],
        to: [u8; 8],
        end: End,
    ) -> bool {
        let mut book = flight_pointouts(flights).clone();
        let now = self.now_ms();
        let done = match end {
            End::Approve => po_approve(&mut book, &bound.subject, &to, now),
            End::Refuse => po_refuse(&mut book, &bound.subject, &to, now),
            End::Cancel => po_cancel(&mut book, &bound.subject, &from, &to, now),
        };
        if done.is_ok() {
            flight_pointouts_set(flights, book);
            true
        } else {
            self.counters.refused_by_table = self.counters.refused_by_table.saturating_add(1);
            false
        }
    }

    // ---- what the controller does ----

    fn flight_to_send(
        &self,
        flights: &FlightDriver,
        key: FlightKey,
    ) -> Result<(Bound, [u8; 8]), IfcError> {
        let bound = self.bound_key(key)?;
        let record = flight_record(flights, &key).ok_or(IfcError::BadFlight)?;
        Ok((bound, record.owner))
    }

    fn send(
        &mut self,
        neighbour: usize,
        reference: Option<u16>,
        body: Body,
        flights: &mut FlightDriver,
    ) -> Result<u16, IfcError> {
        let now = self.now_ms();
        let peer = self.peer(neighbour);
        let mut out = Outbox::new();
        let n = self
            .neighbours
            .get_mut(neighbour)
            .ok_or(IfcError::NoNeighbour)?;
        let sent = n.link.send(now, reference, body, &mut out);
        self.flush(neighbour, &out, Some(&mut *flights));
        if sent == Err(SendError::TableFull) {
            if let Some(flight) = body.flight() {
                let theirs = matches!(
                    body.kind(),
                    Kind::HandoffAccept | Kind::PointOutApprove | Kind::PointOutRefuse
                );
                self.tell(peer, (body.kind(), theirs), &flight, NO_ROOM);
            }
        }
        sent.map_err(IfcError::Send)
    }

    fn up(&self, neighbour: usize) -> Result<Unit, IfcError> {
        let n = self
            .neighbours
            .get(neighbour)
            .ok_or(IfcError::NoNeighbour)?;
        if n.link.state() != LinkState::Up {
            return Err(IfcError::Send(SendError::NotUp));
        }
        Ok(n.name)
    }

    /// Whether the flight has a handoff open with any neighbour. An accept applied and only
    /// waiting to be confirmed is over, once the table no longer shows it.
    fn handoff_open(&self, flight: FlightKey, pending: bool) -> bool {
        self.neighbours
            .iter()
            .flat_map(|n| &n.open)
            .any(|o| o.hid.is_some() && o.key == flight && (pending || o.phase != Phase::Applied))
    }

    /// The controller hands the flight off to a neighbour. It is shown as offered at once; the
    /// neighbour's answer, or its absence, decides what follows. A flight with a handoff open is
    /// refused here, and nothing is sent or changed.
    pub fn offer_handoff(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        at: Place,
        sector: [u8; 2],
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        let (bound, owner) = self.flight_to_send(flights, key)?;
        let peer = self.up(neighbour)?;
        // We hand off only what we hold.
        if owner.get(..4) != Some(&self.local[..]) {
            self.tell(peer, (Kind::HandoffInitiate, false), &bound.id, NOT_ENTERED);
            return Err(IfcError::Refused);
        }
        let pending = flight_record(flights, &key).is_some_and(|f| f.ho_state != HO_NONE);
        if self.handoff_open(key, pending) {
            return Err(IfcError::AlreadyOpen);
        }
        if !self.room(neighbour, (Kind::HandoffInitiate, false), &bound.id) {
            return Err(IfcError::TableFull);
        }
        if !self.handoff_op(
            flights,
            key,
            HandoffOperation::Offer,
            owner,
            unit8(peer, sector),
        ) {
            self.tell(peer, (Kind::HandoffInitiate, false), &bound.id, NOT_ENTERED);
            return Err(IfcError::Refused);
        }
        self.offered = self.offered.saturating_add(1);
        let hid = HandoffId {
            unit: self.local,
            session: self.session,
            counter: self.offered,
        };
        let body = Body::HandoffInitiate {
            flight: bound.id,
            id: hid,
            at,
            to: Target { unit: peer, sector },
        };
        match self.send(neighbour, None, body, flights) {
            Ok(number) => {
                self.keep(
                    neighbour,
                    Open {
                        key,
                        id: bound.id,
                        hid: Some(hid),
                        ours: true,
                        number,
                        asked: None,
                        sector,
                        phase: Phase::Offered,
                    },
                );
                Ok(())
            }
            Err(e) => {
                self.end_handoff(flights, key, HandoffOperation::Fail);
                Err(e)
            }
        }
    }

    /// The controller takes back a handoff it offered. From here on the handoff is taken back:
    /// an accept that arrives is answered so. The table clears it when the neighbour
    /// acknowledges. One already accepted is refused here.
    pub fn retract_handoff(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        self.bound_key(key)?;
        live(flights, key)?;
        let peer = self.peer(neighbour);
        if flight_record(flights, &key).is_some_and(|f| f.ho_state == HO_ACCEPTED) {
            return Err(IfcError::Accepted);
        }
        let (at, open, hid) = self
            .position(neighbour, |o| {
                o.ours && o.key == key && o.hid.is_some() && o.phase == Phase::Offered
            })
            .and_then(|at| {
                let open = self.entry(neighbour, at)?;
                Some((at, open, open.hid?))
            })
            .ok_or(IfcError::NothingOpen)?;
        let body = Body::HandoffRetract {
            flight: open.id,
            id: hid,
            from: Target {
                unit: peer,
                sector: open.sector,
            },
        };
        let number = self.send(neighbour, Some(open.number), body, flights)?;
        self.set_entry(neighbour, at, Phase::Retracting, Some(number));
        Ok(())
    }

    /// The controller accepts a handoff the neighbour offered. It is shown as still offered,
    /// pending, until the owner answers that it applied the accept.
    pub fn accept_handoff(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        let bound = self.bound_key(key)?;
        live(flights, key)?;
        let (at, open, hid) = self
            .theirs(neighbour, bound.key)
            .and_then(|at| {
                let open = self.entry(neighbour, at)?;
                Some((at, open, open.hid?))
            })
            .filter(|(_, o, _)| o.phase == Phase::Offered)
            .ok_or(IfcError::NothingOpen)?;
        let body = Body::HandoffAccept {
            flight: open.id,
            id: hid,
            by: Target {
                unit: self.local,
                sector: open.sector,
            },
        };
        let number = self.send(neighbour, Some(open.number), body, flights)?;
        self.set_entry(neighbour, at, Phase::Accepting, Some(number));
        Ok(())
    }

    /// Whether our controller's accept of the flight's handoff waits for the owner's answer.
    pub fn accept_pending(&self, key: FlightKey) -> bool {
        self.bound_key(key).is_ok_and(|bound| {
            self.neighbours
                .iter()
                .flat_map(|n| &n.open)
                .any(|o| o.key == bound.key && o.phase == Phase::Accepting)
        })
    }

    /// The controller asks a neighbour for a point-out of the flight.
    pub fn request_point_out(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        at: Place,
        sector: [u8; 2],
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        let (bound, owner) = self.flight_to_send(flights, key)?;
        let peer = self.up(neighbour)?;
        // One point-out of a flight to a neighbour at a time, a cancelled one till it is answered.
        if self
            .position(neighbour, |o| o.hid.is_none() && o.ours && o.key == key)
            .is_some()
        {
            return Err(IfcError::AlreadyOpen);
        }
        if !self.room(neighbour, (Kind::PointOutRequest, false), &bound.id) {
            return Err(IfcError::TableFull);
        }
        let mut book = flight_pointouts(flights).clone();
        let handoff = flight_record(flights, &key).map_or(0, |f| f.ho_state);
        po_request_during(
            &mut book,
            bound.subject,
            owner,
            unit8(peer, sector),
            handoff,
            self.now_ms(),
        )
        .map_err(|_| IfcError::Refused)?;
        let body = Body::PointOutRequest {
            flight: bound.id,
            at,
            to: Target { unit: peer, sector },
        };
        let number = self.send(neighbour, None, body, flights)?;
        flight_pointouts_set(flights, book);
        self.keep(
            neighbour,
            Open {
                key,
                id: bound.id,
                hid: None,
                ours: true,
                number,
                asked: None,
                sector,
                phase: Phase::Offered,
            },
        );
        Ok(())
    }

    /// The controller approves or refuses a point-out the neighbour asked for. The book ends it
    /// when the neighbour acknowledges.
    pub fn decide_point_out(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        approve: bool,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        self.bound_key(key)?;
        let (at, open) = self
            .position(neighbour, |o| o.hid.is_none() && !o.ours && o.key == key)
            .and_then(|at| Some((at, self.entry(neighbour, at)?)))
            .ok_or(IfcError::NothingOpen)?;
        // One decision at a time: a second would leave the first one's answer unmatched.
        if open.asked.is_some() {
            return Err(IfcError::AlreadyOpen);
        }
        let by = Target {
            unit: self.local,
            sector: open.sector,
        };
        let flight = open.id;
        let body = if approve {
            Body::PointOutApprove { flight, by }
        } else {
            Body::PointOutRefuse { flight, by }
        };
        let number = self.send(neighbour, Some(open.number), body, flights)?;
        self.set_entry(neighbour, at, Phase::Offered, Some(number));
        Ok(())
    }

    /// The controller cancels a point-out it asked for. The book clears it at once; the
    /// neighbour is told (OA-IFC-022).
    pub fn cancel_point_out(
        &mut self,
        neighbour: usize,
        now_ns: i64,
        key: FlightKey,
        flights: &mut FlightDriver,
    ) -> Result<(), IfcError> {
        self.clock(now_ns);
        self.look(flights);
        let bound = self.bound_key(key)?;
        let (at, open) = self
            .position(neighbour, |o| o.hid.is_none() && o.ours && o.key == key)
            .and_then(|at| Some((at, self.entry(neighbour, at)?)))
            .ok_or(IfcError::NothingOpen)?;
        let (_, owner) = self.flight_to_send(flights, key)?;
        let peer = self.peer(neighbour);
        if !self.point_out_end(flights, bound, owner, unit8(peer, open.sector), End::Cancel) {
            return Err(IfcError::Refused);
        }
        let body = Body::PointOutCancel { flight: open.id };
        let number = self.send(neighbour, Some(open.number), body, flights)?;
        self.set_entry(neighbour, at, Phase::Retracting, Some(number));
        Ok(())
    }
}

/// Refuses a controller's entry on a flight that has ended: its record takes no handoff step.
fn live(flights: &FlightDriver, key: FlightKey) -> Result<(), IfcError> {
    flight_record(flights, &key)
        .filter(flight_is_live)
        .map(|_| ())
        .ok_or(IfcError::BadFlight)
}

fn ack(state: AckState, routed: Option<Target>) -> Answer {
    Answer::Ack { state, routed }
}

#[derive(Clone, Copy)]
enum End {
    Approve,
    Refuse,
    Cancel,
}

/// The sector that leaves the choice to the receiver.
const NO_SECTOR: [u8; 2] = oa_ifc::NO_SECTOR;

/// The flight a message names, read from the table's record: the callsign (a letter first, two to
/// seven characters), the beacon code, and the four letters of the departure and the arrival.
fn flight_id_of(record: &oa_flight::Flight) -> Option<FlightId> {
    let used = record
        .callsign
        .iter()
        .position(|&c| c == 0 || c == b' ')
        .unwrap_or(record.callsign.len());
    let mut acid = [0u8; 7];
    for (slot, byte) in acid.iter_mut().zip(record.callsign.get(..used.min(7))?) {
        *slot = *byte;
    }
    let first4 = |text: &[u8; 12]| -> Option<Unit> { text.get(..4)?.try_into().ok() };
    let id = FlightId {
        acid,
        code: record.beacon,
        departure: first4(&record.dep)?,
        destination: first4(&record.arr)?,
    };
    oa_ifc::message::flight_valid(&id).then_some(id)
}

/// The size of a frame the bridge hands out, at most (so a transport can size its buffer).
pub const FRAME_MAX: usize = WIRE_MAX;
