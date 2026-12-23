//! A simulated neighbour that answers on a link (OA-IFC-015 and OA-IFC-016). It is a second
//! [`Link`] with the application behind it a script: it answers each request as its mode says,
//! after a delay, and a neighbour controller accepts a handoff or approves or refuses a
//! point-out some time later. It keeps no flights: to our statement of one it states the same back,
//! or, when it is to state another picture, another holder. It can be cut off from us, which drops everything on the wire in
//! both directions at once. It is test and drill equipment: no product path uses it, and it
//! shows only that this layer meets itself and the rules above, not that it meets an ERAM or a
//! STARS.

use crate::link::{Answer, Event, Link, LinkConfig, LinkState, Outbox, Reply};
use crate::message::{
    AckState, Body, FlightId, HandoffId, Holder, Kind, Message, Place, RejectReason, Sector,
    Target, Unit,
};
use crate::wire::{decode, encode, WIRE_MAX};

/// Frames a pipe holds.
pub const PIPE_CAP: usize = 32;
const DUE_CAP: usize = 16;

/// One direction of the wire: frames with the time they arrive.
#[derive(Clone, Debug)]
pub struct Pipe {
    frames: [[u8; WIRE_MAX]; PIPE_CAP],
    lens: [usize; PIPE_CAP],
    due_ms: [i64; PIPE_CAP],
    seq: [u64; PIPE_CAP],
    used: [bool; PIPE_CAP],
    next_seq: u64,
    /// Frames that found the pipe full.
    pub overflowed: u64,
}

impl Default for Pipe {
    fn default() -> Self {
        Self::new()
    }
}

impl Pipe {
    pub const fn new() -> Self {
        Self {
            frames: [[0; WIRE_MAX]; PIPE_CAP],
            lens: [0; PIPE_CAP],
            due_ms: [0; PIPE_CAP],
            seq: [0; PIPE_CAP],
            used: [false; PIPE_CAP],
            next_seq: 0,
            overflowed: 0,
        }
    }

    pub fn clear(&mut self) {
        self.used = [false; PIPE_CAP];
    }

    pub fn len(&self) -> usize {
        self.used.iter().filter(|u| **u).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Put a frame in, to arrive at `due_ms`.
    pub fn push(&mut self, due_ms: i64, bytes: &[u8]) {
        let Some(at) = self.used.iter().position(|u| !*u) else {
            self.overflowed += 1;
            return;
        };
        self.next_seq += 1;
        if let (Some(f), Some(l), Some(d), Some(s), Some(u)) = (
            self.frames.get_mut(at),
            self.lens.get_mut(at),
            self.due_ms.get_mut(at),
            self.seq.get_mut(at),
            self.used.get_mut(at),
        ) {
            for (slot, &b) in f.iter_mut().zip(bytes) {
                *slot = b;
            }
            *l = bytes.len().min(WIRE_MAX);
            *d = due_ms;
            *s = self.next_seq;
            *u = true;
        }
    }

    /// Take the frame that arrived earliest at or before `now_ms` (the first put in among equals).
    pub fn pop_due(&mut self, now_ms: i64, out: &mut [u8; WIRE_MAX]) -> Option<usize> {
        let at = (0..PIPE_CAP)
            .filter(|&i| {
                self.used.get(i) == Some(&true) && self.due_ms.get(i).is_some_and(|d| *d <= now_ms)
            })
            .min_by_key(|&i| (self.due_ms.get(i).copied(), self.seq.get(i).copied()))?;
        *self.used.get_mut(at)? = false;
        *out = *self.frames.get(at)?;
        self.lens.get(at).copied()
    }
}

/// How the neighbour answers a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// As the layer says: the state of the kind, and a handoff or point-out routed to the sector
    /// asked for (or to `route_sector` when none was).
    Normal,
    /// Reads every request and answers none, though it still answers a probe.
    Silent,
    /// Answers with a state other than the kind's.
    Mismatch,
    /// Answers with the state of the kind and a sector other than the one asked for.
    Misroute,
    /// Refuses every request with the reason.
    Reject(RejectReason),
}

/// What the neighbour's controller does with a handoff or a point-out, and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Accepts the handoff, approves the point-out.
    Accept,
    /// Refuses the point-out (a handoff is not refused by message: the offer is left).
    Refuse,
    /// Does nothing.
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimConfig {
    pub mode: Mode,
    /// How long a frame takes to cross the wire, either way.
    pub latency_ms: i64,
    /// How long after a request the neighbour answers it.
    pub answer_delay_ms: i64,
    /// How long after answering a handoff or point-out its controller decides.
    pub decide_delay_ms: i64,
    pub decision: Decision,
    /// The sector a handoff or point-out with no sector is routed to.
    pub route_sector: Sector,
}

impl SimConfig {
    pub const fn normal() -> Self {
        Self {
            mode: Mode::Normal,
            latency_ms: 20,
            answer_delay_ms: 100,
            decide_delay_ms: 2_000,
            decision: Decision::Accept,
            route_sector: *b"A1",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Due {
    Answer {
        number: u16,
        answer: Answer,
    },
    Decide {
        reference: u16,
        flight: FlightId,
        kind: Kind,
        id: Option<HandoffId>,
    },
}

#[derive(Clone, Copy, Debug)]
struct Scheduled {
    at_ms: i64,
    what: Due,
}

/// The neighbour.
#[derive(Clone, Debug)]
pub struct Sim {
    /// The neighbour's end of the link, its counters open to the test.
    pub link: Link,
    pub cfg: SimConfig,
    cut: bool,
    to_us: Pipe,
    from_us: Pipe,
    due: [Option<Scheduled>; DUE_CAP],
    /// Requests it received, by arrival.
    pub requests_seen: u64,
    /// The newest request it received.
    pub last_request: Option<Message>,
    /// Handoffs it has offered us.
    offered: u32,
    /// The number of each accept it sent and the handoff accepted.
    accepted: [Option<(u16, HandoffId)>; DUE_CAP],
    accepts: usize,
    /// Statements made.
    stated: u32,
}

impl Sim {
    pub const fn new(cfg: SimConfig, local: Unit, peer: Unit) -> Self {
        Self {
            link: Link::new(LinkConfig::standard(local, peer)),
            cfg,
            cut: false,
            to_us: Pipe::new(),
            from_us: Pipe::new(),
            due: [None; DUE_CAP],
            requests_seen: 0,
            last_request: None,
            offered: 0,
            accepted: [None; DUE_CAP],
            accepts: 0,
            stated: 0,
        }
    }

    /// Whether the neighbour's own end of the link is up.
    pub fn is_up(&self) -> bool {
        self.link.state() == LinkState::Up
    }

    /// The neighbour asks us to open the link.
    pub fn start(&mut self, now_ms: i64) {
        let mut out = Outbox::new();
        self.link.open(now_ms, &mut out);
        self.flush(now_ms, &out);
    }

    /// Cut or restore the wire. A cut drops what is on it, both ways, and everything sent after.
    pub fn set_cut(&mut self, cut: bool) {
        self.cut = cut;
        if cut {
            self.to_us.clear();
            self.from_us.clear();
        }
    }

    pub const fn is_cut(&self) -> bool {
        self.cut
    }

    /// A frame from us, as it leaves our end.
    pub fn deliver(&mut self, now_ms: i64, bytes: &[u8]) {
        if !self.cut {
            self.from_us
                .push(now_ms.saturating_add(self.cfg.latency_ms), bytes);
        }
    }

    /// The next frame for us that has arrived by `now_ms`.
    pub fn take_for_us(&mut self, now_ms: i64, out: &mut [u8; WIRE_MAX]) -> Option<usize> {
        if self.cut {
            return None;
        }
        self.to_us.pop_due(now_ms, out)
    }

    /// The neighbour offers us a handoff (its controller initiates it).
    pub fn offer_handoff(&mut self, now_ms: i64, flight: FlightId, at: Place, to: Target) -> bool {
        let mut out = Outbox::new();
        self.offered = self.offered.saturating_add(1);
        let id = HandoffId {
            unit: self.link.config().local,
            session: self.link.config().session,
            counter: self.offered,
        };
        let body = Body::HandoffInitiate { flight, id, at, to };
        let sent = self.link.send(now_ms, None, body, &mut out).is_ok();
        self.flush(now_ms, &out);
        sent
    }

    /// Run the neighbour up to `now_ms`: what has arrived, what is due, and its own time.
    pub fn step(&mut self, now_ms: i64) {
        let mut buf = [0u8; WIRE_MAX];
        while let Some(len) = self.from_us.pop_due(now_ms, &mut buf) {
            let mut out = Outbox::new();
            self.link
                .receive(now_ms, buf.get(..len).unwrap_or(&[]), &mut out);
            self.handle(now_ms, &out);
        }
        self.run_due(now_ms);
        let mut out = Outbox::new();
        self.link.tick(now_ms, &mut out);
        self.handle(now_ms, &out);
    }

    fn handle(&mut self, now_ms: i64, out: &Outbox) {
        for event in out.events() {
            if let Event::Request(message) = event {
                self.requests_seen += 1;
                self.last_request = Some(*message);
                self.plan_answer(now_ms, message);
            }
        }
        self.flush(now_ms, out);
        for event in out.events() {
            if let Event::Stated(message) = event {
                self.state_back(now_ms, message);
            }
            if let Event::Answered {
                kind: Kind::HandoffAccept,
                flight,
                reply: Reply::Ack { .. },
                number,
            } = *event
            {
                self.confirm(now_ms, number, flight);
            }
        }
    }

    /// Answers a statement of ours with its own.
    fn state_back(&mut self, now_ms: i64, message: &Message) {
        let Body::Holding {
            gufi,
            flight,
            mut held,
            ..
        } = message.body
        else {
            return;
        };
        match self.cfg.mode {
            Mode::Silent => return,
            Mode::Mismatch | Mode::Misroute => held.holder = Holder::Unit(self.link.config().local),
            Mode::Normal | Mode::Reject(_) => {}
        }
        self.stated = self.stated.saturating_add(1);
        let mut out = Outbox::new();
        let number = Some(message.header.number);
        let _ = self
            .link
            .state_held(number, (gufi, flight), self.stated, held, &mut out);
        self.flush(now_ms, &out);
    }

    /// Tells us that its controller's accept, which we said was applied, is applied there too.
    fn confirm(&mut self, now_ms: i64, number: u16, flight: FlightId) {
        let Some((_, id)) = self
            .accepted
            .iter()
            .flatten()
            .copied()
            .find(|a| a.0 == number)
        else {
            return;
        };
        let mut out = Outbox::new();
        let body = Body::HandoffConfirm { flight, id };
        let _ = self.link.send(now_ms, None, body, &mut out);
        self.flush(now_ms, &out);
    }

    fn flush(&mut self, now_ms: i64, out: &Outbox) {
        if self.cut {
            return;
        }
        for message in out.messages() {
            let mut buf = [0u8; WIRE_MAX];
            if let Ok(len) = encode(message, &mut buf) {
                self.to_us.push(
                    now_ms.saturating_add(self.cfg.latency_ms),
                    buf.get(..len).unwrap_or(&[]),
                );
            }
        }
    }

    fn schedule(&mut self, at_ms: i64, what: Due) {
        if let Some(slot) = self.due.iter_mut().find(|s| s.is_none()) {
            *slot = Some(Scheduled { at_ms, what });
        }
    }

    /// A retraction or a cancel ends what the neighbour's controller was about to decide.
    fn forget_decision(&mut self, flight: FlightId) {
        for slot in &mut self.due {
            if slot.is_some_and(|s| matches!(s.what, Due::Decide { flight: f, .. } if f == flight))
            {
                *slot = None;
            }
        }
    }

    fn plan_answer(&mut self, now_ms: i64, request: &Message) {
        let kind = request.body.kind();
        let number = request.header.number;
        if let (Kind::HandoffRetract | Kind::HandoffFail | Kind::PointOutCancel, Some(flight)) =
            (kind, request.body.flight())
        {
            self.forget_decision(flight);
        }
        let answer = match self.cfg.mode {
            Mode::Silent => return,
            Mode::Reject(reason) => Answer::Reject(reason),
            mode => Answer::Ack {
                state: self.ack_state(kind, mode == Mode::Mismatch),
                routed: self.route(&request.body, mode == Mode::Misroute),
            },
        };
        let at_ms = now_ms.saturating_add(self.cfg.answer_delay_ms);
        self.schedule(at_ms, Due::Answer { number, answer });
        let decides = matches!(answer, Answer::Ack { .. })
            && matches!(kind, Kind::HandoffInitiate | Kind::PointOutRequest)
            && self.cfg.decision != Decision::Never;
        if let (true, Some(flight)) = (decides, request.body.flight()) {
            let when = at_ms.saturating_add(self.cfg.decide_delay_ms);
            self.schedule(
                when,
                Due::Decide {
                    reference: number,
                    flight,
                    kind,
                    id: request.body.handoff(),
                },
            );
        }
    }

    fn ack_state(&self, kind: Kind, wrong: bool) -> AckState {
        let right = kind.expected_ack().unwrap_or(AckState::PlanHeld);
        match (wrong, right) {
            (false, _) => right,
            (true, AckState::PlanHeld) => AckState::Alive,
            (true, _) => AckState::PlanHeld,
        }
    }

    fn route(&self, body: &Body, wrong: bool) -> Option<Target> {
        let asked = match body {
            Body::HandoffInitiate { to, .. } | Body::PointOutRequest { to, .. } => *to,
            _ => return None,
        };
        let sector = if wrong {
            *b"ZZ"
        } else if asked.sector == crate::message::NO_SECTOR {
            self.cfg.route_sector
        } else {
            asked.sector
        };
        Some(Target {
            unit: asked.unit,
            sector,
        })
    }

    fn run_due(&mut self, now_ms: i64) {
        for i in 0..DUE_CAP {
            let Some(Some(s)) = self
                .due
                .get(i)
                .copied()
                .map(|s| s.filter(|s| s.at_ms <= now_ms))
            else {
                continue;
            };
            if let Some(slot) = self.due.get_mut(i) {
                *slot = None;
            }
            let mut out = Outbox::new();
            match s.what {
                Due::Answer { number, answer } => {
                    let _ = self.link.answer(number, answer, &mut out);
                }
                Due::Decide {
                    reference,
                    flight,
                    kind,
                    id,
                } => {
                    self.decide(now_ms, reference, flight, kind, id, &mut out);
                }
            }
            self.flush(now_ms, &out);
        }
    }

    fn decide(
        &mut self,
        now_ms: i64,
        reference: u16,
        flight: FlightId,
        kind: Kind,
        id: Option<HandoffId>,
        out: &mut Outbox,
    ) {
        let me = self.link.config().local;
        let target = Target {
            unit: me,
            sector: self.cfg.route_sector,
        };
        let body = match (kind, self.cfg.decision) {
            (Kind::HandoffInitiate, Decision::Accept) => {
                let Some(id) = id else { return };
                Body::HandoffAccept {
                    flight,
                    id,
                    by: target,
                }
            }
            (Kind::PointOutRequest, Decision::Accept) => {
                Body::PointOutApprove { flight, by: target }
            }
            (Kind::PointOutRequest, Decision::Refuse) => {
                Body::PointOutRefuse { flight, by: target }
            }
            _ => return,
        };
        let sent = self.link.send(now_ms, Some(reference), body, out);
        if let (Ok(number), Body::HandoffAccept { id, .. }) = (sent, body) {
            let at = self.accepts % DUE_CAP;
            if let Some(slot) = self.accepted.get_mut(at) {
                *slot = Some((number, id));
            }
            self.accepts += 1;
        }
    }
}

/// The message in a frame, for a test that reads the wire.
pub fn read(bytes: &[u8]) -> Option<Message> {
    decode(bytes).ok()
}
