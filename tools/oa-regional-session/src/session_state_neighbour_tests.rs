//! A session with a neighbouring facility written and read into a fresh one (OA-REG-155), against
//! the simulated neighbour. Synthetic only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::entry_audit::{local_unit_registry_text, Stamp};
use crate::input_log::{apply_with, Outcome};
use crate::interfacility::state::test_holds;
use crate::interfacility::{unit8, Edge, Facility, NeighbourCommand, NeighbourInput, NeighbourOp};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};
use oa_ifc::sim::{Decision, Sim, SimConfig};
use oa_ifc::{FlightId, Place, Target, WIRE_MAX};
use std::path::PathBuf;

const US: [u8; 4] = *b"KZMP";
const THEM: [u8; 4] = *b"KZDC";
const GUFI: u128 = 0x0102_0304_0506_0708;
const PLACE: Place = Place {
    lat_udeg: 45_000_000,
    lon_udeg: -93_000_000,
    level_100ft: 350,
};
/// The neighbour's flight and three of ours, by number.
const CALLSIGNS: [&[u8; 8]; 4] = [
    b"DLH499\0\0",
    b"UAL21\0\0\0",
    b"UAL22\0\0\0",
    b"UAL23\0\0\0",
];

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime")
}

fn facility(name: [u8; 4]) -> Facility {
    let code = String::from_utf8_lossy(&name[1..]).into_owned();
    Facility::new(name, &[&code]).unwrap()
}

/// A session, what stands beside it and its side files, fed the inputs of a log.
struct Session {
    runtime: RegionalRuntime,
    beside: Beside,
    side: InputSide,
}

impl Session {
    fn new(chain: PathBuf) -> Self {
        let mut side = InputSide::none();
        side.entry_audit_path = Some(chain);
        Self {
            runtime: runtime(),
            beside: Beside::default(),
            side,
        }
    }

    fn apply(&mut self, input: &LogInput) -> (Evidence, Outcome) {
        let applied = apply_with(&mut self.runtime, &mut self.side, input);
        self.beside.setup.note(input, &applied.evidence);
        (applied.evidence, applied.outcome)
    }

    fn state(&self) -> Vec<u8> {
        encode(&self.runtime, &self.beside, Position::default()).expect("a state")
    }

    /// A session new for the run, read from `state`.
    fn read(state: &[u8], chain: PathBuf) -> Self {
        let mut session = Self::new(chain);
        session.beside = decode(state, &mut session.runtime, &mut session.side, &|_| true)
            .expect("read")
            .0;
        assert!(session.state() == state);
        session
    }
}

/// The live session, the simulated neighbour behind its edge, and every input it was given.
struct World {
    live: Session,
    dir: PathBuf,
    load: ScaleLoad,
    edge: Edge,
    sim: Sim,
    second: u32,
    log: Vec<(LogInput, Evidence)>,
    /// Nothing passes between the two.
    cut: bool,
    /// The neighbour's statements of what it holds do not arrive, so a doubt stays.
    unstated: bool,
}

impl World {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oa-state-ifc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let mut cfg = SimConfig::normal();
        cfg.decision = Decision::Never;
        let spec = LoadSpec {
            seed: 20_261_225,
            aircraft: 20,
            variant: LoadVariant::Dense,
        };
        let mut world = Self {
            live: Session::new(dir.join("live.audit")),
            dir,
            load: ScaleLoad::new(spec),
            edge: Edge::new(1),
            sim: Sim::new(cfg, THEM, US),
            second: 0,
            log: Vec::new(),
            cut: false,
            unstated: false,
        };
        world.neighbour(NeighbourInput::Start {
            session: 7,
            own: facility(US),
            neighbours: vec![facility(THEM)],
        });
        world.neighbour(NeighbourInput::Open {
            neighbour: 0,
            now_ns: 0,
        });
        world.sim.start(0);
        world.input(LogInput::SetAudit {
            registry: local_unit_registry_text().to_vec(),
        });
        world.input(LogInput::DeferEntries);
        world
    }

    fn input(&mut self, input: LogInput) -> Outcome {
        let (evidence, outcome) = self.live.apply(&input);
        assert!(!matches!(evidence, Evidence::Refused(_)), "{evidence:?}");
        self.log.push((input, evidence));
        outcome
    }

    /// One input of the exchange; what it wants sent is taken from the session, as live.
    fn neighbour(&mut self, input: NeighbourInput) {
        self.input(LogInput::Neighbour(input));
        let records = self.log.len() as u64;
        let held = self.live.runtime.neighbours.as_deref_mut().expect("there");
        held.notices.clear();
        self.edge.hold(records - 1, std::mem::take(&mut held.sent));
        for (_, frame) in self.edge.release(records) {
            if !self.cut {
                self.sim.deliver(i64::from(self.second) * 1_000, &frame);
            }
        }
    }

    /// One cutoff: the step, what the neighbour sent in the second, the tick.
    fn second(&mut self) {
        self.second += 1;
        let mut batch = self.load.batch(self.second).expect("a batch");
        if self.second == 1 {
            (0..4).for_each(|number| batch.events.extend(flight(number)));
        }
        let now_ns = batch.receipt_ns;
        let stamp = Stamp {
            wall_ms: i64::from(self.second) * 1_000,
            monotonic_ns: u64::from(self.second) * 1_000_000_000,
        };
        self.input(LogInput::Step { batch, stamp });
        let mut buf = [0u8; WIRE_MAX];
        for ms in (i64::from(self.second) - 1) * 1_000..i64::from(self.second) * 1_000 {
            self.sim.step(ms);
            while let Some(n) = self.sim.take_for_us(ms, &mut buf) {
                let held = |m: oa_ifc::Message| m.body.kind() == oa_ifc::Kind::Holding;
                let lost = self.cut || (self.unstated && oa_ifc::decode(&buf[..n]).is_ok_and(held));
                if !lost {
                    assert!(self.edge.arrived(0, buf[..n].to_vec()));
                }
            }
        }
        for input in self.edge.inputs(now_ns) {
            self.neighbour(input);
        }
    }

    fn seconds(&mut self, count: u32) {
        (0..count).for_each(|_| self.second());
    }

    /// An entry of position 1 about the flight `number`; it waits for its record.
    fn enter(&mut self, op: NeighbourOp, number: usize) -> u64 {
        let command = NeighbourCommand {
            principal: 1,
            time_ns: i64::from(self.second) * 1_000_000_000,
            peer: THEM,
            op,
            gufi: GUFI + number as u128,
            callsign: *CALLSIGNS[number],
            at: op.has_place().then_some(PLACE),
        };
        let input = LogInput::Neighbour(NeighbourInput::Entry(command));
        match self.input(input) {
            Outcome::EntryWaiting(ticket) => ticket,
            _ => panic!("{:?}", self.log.last().map(|(_, evidence)| evidence)),
        }
    }

    /// The entry's record is written and it is made.
    fn record(&mut self, ticket: u64) {
        self.input(LogInput::ChainFlush {
            records: 1,
            lost: 0,
        });
        self.input(LogInput::EntryApply { ticket });
    }

    /// A state with a handoff offered, one accepted and not confirmed, a point-out open, a doubt
    /// marked, a notice standing and an entry waiting for its record, whose ticket is given.
    fn busy(name: &str) -> (Self, u64) {
        let mut world = Self::new(name);
        world.seconds(3);
        let ticket = world.enter(NeighbourOp::Handoff(*b"00"), 1);
        world.record(ticket);
        world.cut = true;
        world.unstated = true;
        world.seconds(30);
        world.cut = false;
        world.seconds(15);
        let ticket = world.enter(NeighbourOp::Handoff(*b"00"), 2);
        world.record(ticket);
        let ticket = world.enter(NeighbourOp::PointOut(*b"00"), 3);
        world.record(ticket);
        let flight = FlightId {
            acid: *b"DLH499\0",
            code: 0o2543,
            departure: *b"KMSP",
            destination: *b"KBWI",
        };
        let to = Target {
            unit: US,
            sector: *b"07",
        };
        let now_ms = i64::from(world.second) * 1_000;
        assert!(world.sim.offer_handoff(now_ms, flight, PLACE, to));
        world.seconds(2);
        let ticket = world.enter(NeighbourOp::Accept, 0);
        world.record(ticket);
        let waiting = world.enter(NeighbourOp::Retract, 2);

        let held = world.live.runtime.neighbours.as_deref().expect("there");
        let [offered, accepting, points, marked, checks] = test_holds(held);
        assert!(
            offered > 0 && accepting > 0 && points > 0 && marked > 0 && checks > 0,
            "offered {offered}, accepting {accepting}, points {points}, marked {marked}, \
             checks {checks}"
        );
        let shown = &world.live.runtime.surveillance;
        let strip = crate::surveillance::surveillance_neighbours(shown);
        assert!(
            strip
                .standing(i64::from(world.second) * 1_000_000_000)
                .0
                .count()
                > 0
        );
        (world, waiting)
    }

    /// A copy of the entry chain as it stands, for a session read from here.
    fn chain(&self, name: &str) -> PathBuf {
        let copy = self.dir.join(name);
        // seal-allow: the test's own chain file, copied to the second session
        std::fs::copy(self.dir.join("live.audit"), &copy).unwrap();
        copy
    }
}

/// A flight as the feed gives it at 1 s: the first the neighbour's, the others ours.
fn flight(number: usize) -> Vec<NormalizedEvent> {
    let padded = |name: &[u8; 4]| {
        let mut wide = [0; 12];
        wide[..4].copy_from_slice(name);
        wide
    };
    let owner = if number == 0 {
        unit8(THEM, *b"11")
    } else {
        unit8(US, *b"07")
    };
    let operations = [
        FlightOperation::SetPlan {
            plan_id: *b"PLAN00000001",
            status: 2,
        },
        FlightOperation::SetAddress,
        FlightOperation::SetIdentity {
            callsign: *CALLSIGNS[number],
            departure: padded(b"KMSP"),
            arrival: padded(b"KBWI"),
        },
        FlightOperation::SetBeacon { code: 0o2543 },
        FlightOperation::SetOwner { unit: owner },
    ];
    let event = |(sequence, operation): (u64, FlightOperation)| NormalizedEvent {
        source_message_id: None,
        receipt_ns: 1_000_000_000,
        input_receipt_ns: 1_000_000_000,
        source_ns: 1_000_000_000,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: GUFI + number as u128,
            aircraft_address: 0x00a0_0000 + number as u32,
        },
        centre: US,
        kind: EventKind::Flight(operation),
    };
    let first = (1u64 << 20) + 1 + 8 * number as u64;
    (first..).zip(operations).map(event).collect()
}

/// Gives `session` the inputs of `log`, each with the evidence the live session made of it.
fn follow(session: &mut Session, log: &[(LogInput, Evidence)]) {
    for (at, (input, evidence)) in log.iter().enumerate() {
        assert_eq!(&session.apply(input).0, evidence, "input {at}");
    }
}

// Derivation: the session read is given the records of the live one's next 60 cutoffs, among them
// the waiting entry's, and makes the same evidence, frames to send included, and the same state. A
// session that followed the log from its start and took nothing from the bridge writes the bytes of
// the live one, which did.
// REQ: OA-REG-155
#[test]
fn a_session_with_a_neighbour_read_from_its_state_goes_on_as_the_written_one() {
    let (mut world, waiting) = World::busy("go-on");
    let state = world.live.state();

    let mut follower = Session::new(world.dir.join("follower.audit"));
    follow(&mut follower, &world.log);
    assert!(follower.state() == state, "the follower's state");

    let mut read = Session::read(&state, world.chain("read.audit"));
    let from = world.log.len();
    world.record(waiting);
    world.seconds(60);
    follow(&mut read, &world.log[from..]);
    assert!(read.state() == world.live.state());
    std::fs::remove_dir_all(&world.dir).unwrap();
}

// Derivation: another engine's start ends what was open on each link; both sessions tell the same.
// REQ: OA-REG-155
#[test]
fn a_session_with_a_neighbour_read_from_its_state_takes_over_as_the_written_one() {
    let (mut world, _) = World::busy("own-run");
    let state = world.live.state();
    let mut read = Session::read(&state, world.chain("read.audit"));
    let own_run = NeighbourInput::OwnRun {
        session: 1_000,
        now_ns: i64::from(world.second) * 1_000_000_000,
    };
    let from = world.log.len();
    world.input(LogInput::Neighbour(own_run));
    follow(&mut read, &world.log[from..]);
    let held = read.runtime.neighbours.as_deref().expect("there");
    assert!(!held.notices.is_empty(), "nothing was told");
    assert_eq!(test_holds(held)[..3], [0, 0, 0]);
    assert!(read.state() == world.live.state());
    std::fs::remove_dir_all(&world.dir).unwrap();
}
