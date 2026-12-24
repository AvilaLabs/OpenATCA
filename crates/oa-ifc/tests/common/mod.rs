//! Shared equipment of the oa-ifc tests: sample messages and a rig that runs our end of a link
//! against the simulated neighbour, one millisecond at a time.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ifc::sim::{Sim, SimConfig};
use oa_ifc::{
    decode, encode, generation, Answer, Body, Event, FlightId, Generation, HandoffId, Link,
    LinkConfig, LinkState, Message, Outbox, Place, Target, WIRE_MAX,
};

pub const US: [u8; 4] = *b"KZMP";
pub const THEM: [u8; 4] = *b"KZDC";

pub fn flight(acid: &str, code: u16) -> FlightId {
    let mut a = [0u8; 7];
    a[..acid.len()].copy_from_slice(acid.as_bytes());
    FlightId {
        acid: a,
        code,
        departure: *b"KMSP",
        destination: *b"KBWI",
    }
}

pub fn dlh() -> FlightId {
    flight("DLH499", 0o2543)
}

pub fn place() -> Place {
    Place {
        lat_udeg: 45_123_456,
        lon_udeg: -93_123_456,
        level_100ft: 349,
    }
}

pub fn target(sector: &str) -> Target {
    Target {
        unit: THEM,
        sector: sector.as_bytes().try_into().unwrap(),
    }
}

/// The identity of our first handoff.
pub fn id() -> HandoffId {
    HandoffId {
        unit: US,
        session: 1,
        counter: 1,
    }
}

/// The generation of a first start whose link has been lost `losses` times.
pub fn gen(losses: u32) -> Generation {
    generation(1, losses)
}

pub fn handoff(flight: FlightId, sector: &str) -> Body {
    Body::HandoffInitiate {
        flight,
        id: id(),
        at: place(),
        to: target(sector),
    }
}

pub fn point_out(flight: FlightId, sector: &str) -> Body {
    Body::PointOutRequest {
        flight,
        at: place(),
        to: target(sector),
    }
}

pub fn bytes(m: &Message) -> Vec<u8> {
    let mut buf = [0u8; WIRE_MAX];
    let n = encode(m, &mut buf).unwrap();
    buf[..n].to_vec()
}

pub fn text(m: &Message) -> String {
    String::from_utf8(bytes(m)).unwrap()
}

pub fn parsed(text: &str) -> Message {
    decode(text.as_bytes()).unwrap()
}

/// Our end of a link, the simulated neighbour and the clock.
pub struct Rig {
    pub us: Link,
    pub sim: Sim,
    pub now: i64,
    /// Every event our end reported, with the time of the call that reported it.
    pub events: Vec<(i64, Event)>,
    /// Every frame our end sent, with its time.
    pub sent: Vec<(i64, Message)>,
    /// How our application answers a request of the neighbour, when it does.
    pub answer_requests: bool,
    /// When our end last took a frame from the neighbour.
    pub last_rx: i64,
}

impl Rig {
    pub fn new(cfg: SimConfig) -> Self {
        Self {
            us: Link::new(LinkConfig::standard(US, THEM)),
            sim: Sim::new(cfg, THEM, US),
            now: 0,
            events: Vec::new(),
            sent: Vec::new(),
            answer_requests: true,
            last_rx: 0,
        }
    }

    /// Open the link from both ends and run until it is up.
    pub fn up(cfg: SimConfig) -> Self {
        let mut rig = Self::new(cfg);
        let mut out = Outbox::new();
        rig.us.open(rig.now, &mut out);
        rig.sim.start(rig.now);
        rig.absorb(&out);
        rig.run(1_000);
        assert_eq!(rig.us.state(), LinkState::Up);
        assert!(rig.sim.is_up());
        rig.events.clear();
        rig.sent.clear();
        rig
    }

    fn absorb(&mut self, out: &Outbox) {
        for m in out.messages() {
            self.sent.push((self.now, *m));
            self.sim.deliver(self.now, &bytes(m));
        }
        for e in out.events() {
            self.events.push((self.now, *e));
            if let (Event::Request(m), true) = (e, self.answer_requests) {
                let mut o2 = Outbox::new();
                let state = m.body.kind().expected_ack().unwrap();
                let _ = self.us.answer(
                    m.header.number,
                    Answer::Ack {
                        state,
                        routed: None,
                    },
                    &mut o2,
                );
                for m2 in o2.messages() {
                    self.sent.push((self.now, *m2));
                    self.sim.deliver(self.now, &bytes(m2));
                }
            }
        }
    }

    /// Our application's call: send an exchange now.
    pub fn send(&mut self, reference: Option<u16>, body: Body) -> Result<u16, oa_ifc::SendError> {
        let mut out = Outbox::new();
        let r = self.us.send(self.now, reference, body, &mut out);
        self.absorb(&out);
        r
    }

    /// Run one millisecond: our time, the wire, the neighbour.
    pub fn tick(&mut self) {
        self.now += 1;
        let mut out = Outbox::new();
        self.us.tick(self.now, &mut out);
        self.absorb(&out);
        self.sim.step(self.now);
        let mut buf = [0u8; WIRE_MAX];
        while let Some(n) = self.sim.take_for_us(self.now, &mut buf) {
            let mut out = Outbox::new();
            self.last_rx = self.now;
            self.us.receive(self.now, &buf[..n], &mut out);
            self.absorb(&out);
        }
    }

    /// Run `ms` milliseconds.
    pub fn run(&mut self, ms: i64) {
        for _ in 0..ms {
            self.tick();
        }
    }

    pub fn run_until(&mut self, at: i64) {
        while self.now < at {
            self.tick();
        }
    }

    pub fn events_of(&self, f: impl Fn(&Event) -> bool) -> Vec<(i64, Event)> {
        self.events.iter().filter(|(_, e)| f(e)).copied().collect()
    }
}

/// A small deterministic generator (xorshift64*), so the property tests need no dependency.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn upper(&mut self) -> u8 {
        b'A' + u8::try_from(self.below(26)).unwrap()
    }

    fn alnum(&mut self) -> u8 {
        let v = u8::try_from(self.below(36)).unwrap();
        if v < 26 {
            b'A' + v
        } else {
            b'0' + v - 26
        }
    }

    fn padded<const N: usize>(&mut self, min: usize) -> [u8; N] {
        let len = min + usize::try_from(self.below(u64::try_from(N - min + 1).unwrap())).unwrap();
        let mut out = [0u8; N];
        for (i, slot) in out.iter_mut().take(len).enumerate() {
            *slot = if i == 0 { self.upper() } else { self.alnum() };
        }
        out
    }

    fn unit(&mut self) -> [u8; 4] {
        [self.upper(), self.alnum(), self.alnum(), self.alnum()]
    }

    fn flight(&mut self) -> FlightId {
        FlightId {
            acid: self.padded::<7>(2),
            code: u16::try_from(self.below(0o10000)).unwrap(),
            departure: self.unit(),
            destination: self.unit(),
        }
    }

    fn target(&mut self) -> Target {
        Target {
            unit: self.unit(),
            sector: [self.alnum(), self.alnum()],
        }
    }

    fn place(&mut self) -> Place {
        Place {
            lat_udeg: i32::try_from(self.below(180_000_001)).unwrap() - 90_000_000,
            lon_udeg: i32::try_from(self.below(360_000_001)).unwrap() - 180_000_000,
            level_100ft: u16::try_from(self.below(1000)).unwrap(),
        }
    }

    fn count(&mut self) -> u32 {
        u32::try_from(self.next() >> 32).unwrap()
    }

    fn generation(&mut self) -> Generation {
        let session = self.count().max(1);
        generation(session, self.count())
    }

    fn handoff_id(&mut self) -> HandoffId {
        HandoffId {
            unit: self.unit(),
            session: self.count().max(1),
            counter: self.count(),
        }
    }

    fn any_id(&mut self) -> Option<HandoffId> {
        (self.below(2) == 0).then(|| self.handoff_id())
    }

    /// A message of a random kind that obeys every field rule.
    pub fn message(&mut self) -> Message {
        use oa_ifc::{AckState, Header, Held, Holder, Kind, Offer, RejectReason, Route};
        let kind = Kind::ALL[usize::try_from(self.below(16)).unwrap()];
        let reference = |rng: &mut Self| u16::try_from(rng.below(1000)).unwrap();
        let reference = match kind.reference_rule() {
            oa_ifc::message::RefRule::Required => Some(reference(self)),
            oa_ifc::message::RefRule::Optional if self.below(2) == 0 => Some(reference(self)),
            _ => None,
        };
        let flight = self.flight();
        let (from, to) = (self.unit(), self.unit());
        let body = match kind {
            Kind::Plan => {
                let n = 1 + usize::try_from(self.below(64)).unwrap();
                let route: Vec<u8> = (0..n)
                    .map(|_| match self.below(8) {
                        0 => b'.',
                        1 => b'/',
                        _ => self.alnum(),
                    })
                    .collect();
                Body::Plan {
                    flight,
                    aircraft: self.padded::<4>(2),
                    boundary_fix: self.padded::<5>(2),
                    estimate_min: u16::try_from(self.below(1440)).unwrap(),
                    level_100ft: u16::try_from(self.below(1000)).unwrap(),
                    route: Route::new(&route).unwrap(),
                }
            }
            Kind::HandoffInitiate => Body::HandoffInitiate {
                flight,
                id: self.handoff_id(),
                at: self.place(),
                to: self.target(),
            },
            Kind::PointOutRequest => Body::PointOutRequest {
                flight,
                at: self.place(),
                to: self.target(),
            },
            Kind::HandoffAccept => Body::HandoffAccept {
                flight,
                id: self.handoff_id(),
                by: self.target(),
            },
            Kind::HandoffConfirm => Body::HandoffConfirm {
                flight,
                id: self.handoff_id(),
            },
            Kind::HandoffFail => Body::HandoffFail {
                flight,
                id: self.handoff_id(),
            },
            Kind::HandoffRetract => Body::HandoffRetract {
                flight,
                id: self.handoff_id(),
                from: self.target(),
            },
            Kind::PointOutApprove => Body::PointOutApprove {
                flight,
                by: self.target(),
            },
            Kind::PointOutRefuse => Body::PointOutRefuse {
                flight,
                by: self.target(),
            },
            Kind::PointOutCancel => Body::PointOutCancel { flight },
            Kind::Ack => Body::Ack {
                state: AckState::ALL[usize::try_from(self.below(9)).unwrap()],
                routed: if self.below(2) == 0 {
                    Some(self.target())
                } else {
                    None
                },
                id: self.any_id(),
            },
            Kind::Reject => Body::Reject {
                reason: RejectReason::ALL[usize::try_from(self.below(8)).unwrap()],
                id: self.any_id(),
            },
            Kind::LinkRequest => Body::LinkRequest,
            Kind::LinkAnswer => Body::LinkAnswer,
            Kind::Alive => Body::Alive {
                heard: (self.below(2) == 0).then(|| u16::try_from(self.below(1000)).unwrap()),
            },
            Kind::Holding => Body::Holding {
                gufi: if self.below(2) == 0 {
                    0
                } else {
                    u128::from(self.next()) << 40 | 1
                },
                flight,
                count: self.count(),
                held: match self.below(6) {
                    0 => Held {
                        holder: Holder::NotHeld,
                        offer: None,
                    },
                    1 => Held {
                        holder: Holder::Unlike,
                        offer: None,
                    },
                    n => Held {
                        holder: match n {
                            2 => Holder::Nobody,
                            3 => Holder::Another,
                            4 => Holder::LetGo,
                            _ => Holder::Unit(self.unit()),
                        },
                        offer: match self.below(3) {
                            0 => None,
                            1 => Some(Offer { by: to, id: None }),
                            _ => Some(Offer {
                                by: from,
                                id: Some(HandoffId {
                                    unit: from,
                                    ..self.handoff_id()
                                }),
                            }),
                        },
                    },
                },
            },
        };
        Message {
            header: Header {
                from,
                to,
                number: u16::try_from(self.below(1000)).unwrap(),
                reference,
                from_generation: self.generation(),
                to_generation: (self.below(4) != 0).then(|| self.generation()),
            },
            body,
        }
    }
}
