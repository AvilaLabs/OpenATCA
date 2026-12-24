//! The exchange with a neighbour as inputs of a running session (OA-IFC-034): the simulated
//! neighbour behind the session's edge, and the same session made again from its log.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;

use oa_ifc::sim::{Decision, Sim, SimConfig};
use oa_ifc::{FlightId, LinkState, Place, Target, WIRE_MAX};
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{
    apply_with, input_from_kind_and_body, record_kind_and_body, Evidence, InputSide, LogInput,
    LoggedSession, StreamReader,
};
use oa_regional_session::input_log_file::FileLog;
use oa_regional_session::input_log_recover::resume;
use oa_regional_session::interfacility::{
    unit8, Edge, NeighbourInput, MAX_FRAMES_A_STEP, MAX_NEIGHBOURS, MAX_WAITING,
};
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_flight_report, RegionalRuntime,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::standby::{follow, LOG_FILE};
use oa_regional_session::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};

const US: [u8; 4] = *b"KZMP";
const THEM: [u8; 4] = *b"KZDC";
const SECOND_NS: i64 = 1_000_000_000;
/// The flights of the measurement, and how many of them come in a second.
const FLIGHTS: u32 = 8_192;
const A_STEP: u32 = 512;

fn padded(name: &[u8; 4]) -> [u8; 12] {
    let mut wide = [0; 12];
    wide[..4].copy_from_slice(name);
    wide
}

/// A flight of the neighbour as the feed gives it to the session in `second`.
fn flight(number: u32, callsign: [u8; 8], second: u32) -> Vec<NormalizedEvent> {
    let operations = [
        FlightOperation::SetPlan {
            plan_id: *b"PLAN00000001",
            status: 2,
        },
        FlightOperation::SetAddress,
        FlightOperation::SetIdentity {
            callsign,
            departure: padded(b"KMSP"),
            arrival: padded(b"KBWI"),
        },
        FlightOperation::SetBeacon { code: 0o2543 },
        FlightOperation::SetOwner {
            unit: unit8(THEM, *b"11"),
        },
    ];
    let time_ns = i64::from(second) * SECOND_NS;
    let first = (u64::from(second) << 20) + 1 + 8 * u64::from(number);
    let event = |(sequence, operation): (u64, FlightOperation)| NormalizedEvent {
        source_message_id: None,
        receipt_ns: time_ns,
        input_receipt_ns: time_ns,
        source_ns: time_ns,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: 0x0102_0304_0506_0708 + u128::from(number),
            aircraft_address: 0x00a0_0000 + number,
        },
        centre: US,
        kind: EventKind::Flight(operation),
    };
    (first..).zip(operations).map(event).collect()
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false).expect("runtime")
}

type Sent = Vec<(usize, Vec<u8>)>;

struct World {
    session: LoggedSession<Vec<u8>>,
    load: ScaleLoad,
    edge: Edge,
    sim: Sim,
    second: u32,
    evidence: Vec<Evidence>,
    sent: Sent,
    told: Vec<String>,
}

impl World {
    fn new() -> Self {
        let mut cfg = SimConfig::normal();
        cfg.decision = Decision::Never;
        let spec = LoadSpec {
            seed: 20_261_224,
            aircraft: 20,
            variant: LoadVariant::Dense,
        };
        let mut world = Self {
            session: LoggedSession::new(runtime(), Vec::new(), 100_000, 1 << 30).expect("a log"),
            load: ScaleLoad::new(spec),
            edge: Edge::new(1),
            sim: Sim::new(cfg, THEM, US),
            second: 0,
            evidence: Vec::new(),
            sent: Vec::new(),
            told: Vec::new(),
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
        world
    }

    fn input(&mut self, input: &LogInput) {
        let applied = self.session.apply(input).expect("logged");
        assert!(
            !matches!(applied.evidence, Evidence::Refused(_)),
            "{:?}",
            applied.evidence
        );
        self.evidence.push(applied.evidence);
    }

    /// One input of the exchange; what it wants sent is on the wire once its record is held.
    fn neighbour(&mut self, input: NeighbourInput) {
        self.input(&LogInput::Neighbour(input));
        let records = self.session.log().records();
        let held = self.session.side_mut().neighbours.as_mut().expect("there");
        self.told
            .extend(held.notices.iter().map(|n| n.text.clone()));
        self.sent.extend(held.sent.iter().cloned());
        self.edge.hold(records - 1, std::mem::take(&mut held.sent));
        for (_, frame) in self.edge.release(records) {
            self.sim.deliver(i64::from(self.second) * 1_000, &frame);
        }
    }

    /// One cutoff: the step, then what the neighbour sent in the second, then the tick.
    fn second(&mut self) {
        self.second += 1;
        let mut batch = self.load.batch(self.second).expect("a batch");
        if self.second == 1 {
            batch.events.extend(flight(0, *b"DLH499\0\0", 1));
        }
        let now_ns = batch.receipt_ns;
        let stamp = Stamp {
            wall_ms: i64::from(self.second) * 1_000,
            monotonic_ns: u64::from(self.second) * 1_000_000_000,
        };
        self.input(&LogInput::Step { batch, stamp });
        let mut buf = [0u8; WIRE_MAX];
        for ms in (i64::from(self.second) - 1) * 1_000..i64::from(self.second) * 1_000 {
            self.sim.step(ms);
            while let Some(n) = self.sim.take_for_us(ms, &mut buf) {
                assert!(self.edge.arrived(0, buf[..n].to_vec()));
            }
        }
        for input in self.edge.inputs(now_ns) {
            self.neighbour(input);
        }
    }

    fn seconds(&mut self, count: u32) {
        for _ in 0..count {
            self.second();
        }
    }

    fn link(&mut self) -> Option<LinkState> {
        let held = self.session.side_mut().neighbours.as_ref().expect("there");
        held.bridge().link_state(0)
    }

    fn link_is_shown_lost(&mut self) -> bool {
        let held = self.session.side_mut().neighbours.as_ref().expect("there");
        held.bridge().peer_links()[0].lost
    }

    fn offered_to_us(&mut self) {
        let flight = FlightId {
            acid: *b"DLH499\0",
            code: 0o2543,
            departure: *b"KMSP",
            destination: *b"KBWI",
        };
        let at = Place {
            lat_udeg: 45_000_000,
            lon_udeg: -93_000_000,
            level_100ft: 350,
        };
        let to = Target {
            unit: US,
            sector: *b"07",
        };
        let now_ms = i64::from(self.second) * 1_000;
        assert!(self.sim.offer_handoff(now_ms, flight, at, to));
    }
}

/// The session made again from its log: the evidence, and the frames it would have sent.
fn again(log: &[u8]) -> (Vec<Evidence>, Sent) {
    let mut runtime = runtime();
    let mut side = InputSide::none();
    let mut reader =
        StreamReader::new(log, &regional_adaptation_sha256(&runtime)).expect("our log");
    let (mut evidence, mut sent) = (Vec::new(), Vec::new());
    while let Some((_, input)) = reader.next_record().expect("a whole log") {
        evidence.push(apply_with(&mut runtime, &mut side, &input).evidence);
        if let (LogInput::Neighbour(_), Some(held)) = (&input, side.neighbours.as_ref()) {
            sent.extend(held.sent.iter().cloned());
        }
    }
    (evidence, sent)
}

// The neighbour offers a flight nobody bound: it is found in the session's own table and taken as
// offered. The link is cut, and another engine takes over. The log alone makes the same evidence and
// the same frames.
// REQ: OA-IFC-034
#[test]
fn a_session_made_again_from_its_log_has_the_same_exchange_byte_for_byte() {
    let mut world = World::new();
    world.seconds(4);
    assert_eq!(world.link(), Some(LinkState::Up));
    world.offered_to_us();
    world.seconds(4);
    assert_eq!(world.sim.link.counters.exchanges_acknowledged, 1);
    world.sim.set_cut(true);
    world.seconds(20);
    assert_eq!(world.link(), Some(LinkState::Lost));
    world.sim.set_cut(false);
    world.seconds(15);
    world.offered_to_us();
    world.seconds(3);
    assert_eq!(world.sim.link.counters.exchanges_acknowledged, 2);
    let now_ns = i64::from(world.second) * SECOND_NS;
    world.neighbour(NeighbourInput::OwnRun { session: 8, now_ns });
    assert_eq!(world.link(), Some(LinkState::Inactive));
    assert!(world.link_is_shown_lost());
    assert!(
        world.told.last().is_some_and(|t| t.contains("LINK LOST")),
        "{:?}",
        world.told
    );
    world.neighbour(NeighbourInput::Open {
        neighbour: 0,
        now_ns,
    });
    world.seconds(5);
    assert_eq!(world.link(), Some(LinkState::Up));
    assert!(!world.link_is_shown_lost());
    let log = world.session.into_log().into_inner();
    let (evidence, sent) = again(&log);
    assert_eq!(evidence, world.evidence);
    assert_eq!(sent, world.sent);
    assert!(sent.len() > 10, "{}", sent.len());
}

/// Goes on with the session of the log `from` in the new log `to`, and ends it there.
fn go_on(from: &std::path::Path, to: &std::path::Path) {
    let mut runtime = runtime();
    let fresh = FileLog::create(to, regional_adaptation_sha256(&runtime)).expect("a log");
    let (log, _) = resume(from, None, fresh, &mut runtime).expect("goes on");
    assert_eq!(log.finish().stop, None);
}

/// The numbers under which the exchange of a log was started.
fn start_numbers(log: &[u8]) -> Vec<u32> {
    let adaptation = regional_adaptation_sha256(&runtime());
    let mut reader = StreamReader::new(log, &adaptation).expect("our log");
    let mut numbers = Vec::new();
    while let Some((_, input)) = reader.next_record().expect("a whole log") {
        if let LogInput::Neighbour(
            NeighbourInput::Start { session, .. } | NeighbourInput::OwnRun { session, .. },
        ) = input
        {
            numbers.push(session);
        }
    }
    numbers
}

// The engine is gone with a handoff open. A standby copied its log, and the session goes on from the
// copy: the bridge is there, the old link is not, and that is told and shown.
// REQ: OA-IFC-034
#[test]
fn an_exchange_taken_over_by_a_standby_has_no_link_of_the_engine_before() {
    let mut world = World::new();
    world.seconds(4);
    world.offered_to_us();
    world.seconds(4);
    assert_eq!(world.link(), Some(LinkState::Up));
    let dir = std::env::temp_dir().join(format!("oa-ifc-taken-over-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("a directory");
    let old = dir.join("old.oalog");
    std::fs::write(&old, world.session.into_log().into_inner()).expect("written");
    // An engine that is gone leaves the file of its lock, and nobody holds it.
    std::fs::write(dir.join("old.oalog.lock"), "").expect("written");
    let own = dir.join("standby");
    let followed = follow(runtime(), &old, &own).expect("followed");
    assert!(followed.engine_gone && followed.in_step(), "{followed:?}");

    let mut runtime = runtime();
    let new = dir.join("new.oalog");
    let fresh = FileLog::create(&new, regional_adaptation_sha256(&runtime)).expect("a log");
    let (mut log, _) = resume(&own.join(LOG_FILE), None, fresh, &mut runtime).expect("goes on");
    let held = log.side_mut().neighbours.as_ref().expect("the bridge");
    assert_eq!(held.bridge().link_state(0), Some(LinkState::Inactive));
    assert!(held.bridge().peer_links()[0].lost);
    assert!(held.sent.is_empty(), "nothing goes out on the old link");
    assert!(
        held.notices.iter().any(|n| n.text.contains("LINK LOST")),
        "{:?}",
        held.notices
    );
    let open = LogInput::Neighbour(NeighbourInput::Open {
        neighbour: 0,
        now_ns: 8 * SECOND_NS,
    });
    log.apply(&mut runtime, &open);
    let held = log.side_mut().neighbours.as_ref().expect("the bridge");
    assert!(held.bridge().peer_links()[0].lost, "not up yet");
    let asked = held.sent.clone();
    assert!(!asked.is_empty());
    assert_eq!(log.finish().stop, None);
    let (_, sent) = again(&std::fs::read(&new).expect("read"));
    assert!(sent.ends_with(&asked), "the new log makes the same again");
    // It is taken over once more, within the same second: each start has a number past the last.
    let third = dir.join("third.oalog");
    go_on(&new, &third);
    let starts = start_numbers(&std::fs::read(&third).expect("read"));
    assert!(
        starts.len() == 3 && starts[0] < starts[1] && starts[1] < starts[2],
        "{starts:?}"
    );
    std::fs::remove_dir_all(&dir).expect("removed");
}

// REQ: OA-IFC-034
#[test]
fn an_input_of_the_exchange_is_refused_in_a_session_with_no_neighbour() {
    let mut runtime = runtime();
    let mut side = InputSide::none();
    let tick = LogInput::Neighbour(NeighbourInput::Tick { now_ns: 1 });
    let evidence = apply_with(&mut runtime, &mut side, &tick).evidence;
    assert!(matches!(evidence, Evidence::Refused(_)), "{evidence:?}");
    assert!(side.neighbours.is_none());
}

// A neighbour that floods has its turn and no more: the other's frames are all taken in the same
// cutoff, and what does not fit its queue is dropped and counted.
// REQ: OA-IFC-034
#[test]
fn a_neighbour_that_floods_the_exchange_takes_no_turn_of_another_and_a_cutoff_takes_a_stated_number(
) {
    let mut edge = Edge::new(3);
    for n in 0..MAX_WAITING + 44 {
        assert_eq!(edge.arrived(0, vec![0]), n < MAX_WAITING);
    }
    for _ in 0..3 {
        assert!(edge.arrived(2, vec![2]));
    }
    assert!(!edge.arrived(3, vec![3]));
    assert_eq!(edge.dropped, [44, 0, 0]);
    let inputs = edge.inputs(5);
    assert_eq!(inputs.len(), MAX_FRAMES_A_STEP + 1);
    assert_eq!(inputs.last(), Some(&NeighbourInput::Tick { now_ns: 5 }));
    let of = |n: u8| {
        let is = |i: &&NeighbourInput| matches!(i, NeighbourInput::Frame { neighbour, .. } if *neighbour == n);
        inputs.iter().filter(is).count()
    };
    assert_eq!([of(0), of(1), of(2)], [MAX_FRAMES_A_STEP - 3, 0, 3]);
    let left = MAX_WAITING - (MAX_FRAMES_A_STEP - 3);
    assert_eq!(edge.inputs(6).len(), MAX_FRAMES_A_STEP + 1);
    assert_eq!(edge.inputs(7).len(), left - MAX_FRAMES_A_STEP + 1);
}

// REQ: OA-IFC-034
#[test]
fn a_frame_of_the_exchange_goes_out_only_when_its_record_is_on_disk() {
    let mut edge = Edge::new(1);
    edge.hold(4, vec![(0, vec![1]), (0, vec![2])]);
    edge.hold(6, vec![(0, vec![3])]);
    assert!(edge.release(4).is_empty());
    assert_eq!(edge.release(5), [(0, vec![1]), (0, vec![2])]);
    assert!(edge.release(6).is_empty());
    assert_eq!(edge.release(7), [(0, vec![3])]);
}

// REQ: OA-IFC-034
#[test]
fn each_input_of_the_exchange_is_read_back_as_it_was_logged() {
    let inputs = [
        NeighbourInput::Start {
            session: 7,
            own: facility(US),
            neighbours: vec![facility(THEM), facility(*b"CZWG")],
        },
        NeighbourInput::Open {
            neighbour: 1,
            now_ns: 2,
        },
        NeighbourInput::Close {
            neighbour: 1,
            now_ns: 3,
        },
        NeighbourInput::Frame {
            neighbour: 1,
            now_ns: 4,
            bytes: vec![9; WIRE_MAX],
        },
        NeighbourInput::Tick { now_ns: 5 },
        NeighbourInput::OwnRun {
            session: 8,
            now_ns: 6,
        },
    ];
    for input in inputs.map(LogInput::Neighbour) {
        let (kind, body) = record_kind_and_body(&input).expect("encoded");
        assert_eq!(kind, 61);
        assert_eq!(input_from_kind_and_body(kind, &body), Some(input));
    }
    let frame = |bytes| {
        LogInput::Neighbour(NeighbourInput::Frame {
            neighbour: 0,
            now_ns: 0,
            bytes,
        })
    };
    assert!(record_kind_and_body(&frame(vec![0; WIRE_MAX + 1])).is_err());
    let (_, mut long) = record_kind_and_body(&frame(vec![0; WIRE_MAX])).expect("encoded");
    long.push(0);
    assert_eq!(input_from_kind_and_body(61, &long), None);
    assert_eq!(input_from_kind_and_body(61, &[7]), None);
}

// The table full, each of the most neighbours up, and each asking about as many flights we do not
// hold as a link takes: every one is looked for in the whole table. No requirement's evidence: it
// runs only by name.
#[test]
#[ignore = "a measurement; run in release"]
fn a_cutoff_with_the_exchange_flooded_and_the_table_full_is_in_its_time() {
    let mut runtime = runtime();
    let mut side = InputSide::none();
    let mut apply = |input: LogInput| {
        let evidence = apply_with(&mut runtime, &mut side, &input).evidence;
        assert!(!matches!(evidence, Evidence::Refused(_)), "{evidence:?}");
        side.neighbours
            .as_deref_mut()
            .map_or_else(Vec::new, |held| std::mem::take(&mut held.sent))
    };
    let names: Vec<[u8; 4]> = (0..MAX_NEIGHBOURS as u8)
        .map(|n| [b'C', b'Z', b'Q', b'A' + n])
        .collect();
    apply(LogInput::Neighbour(NeighbourInput::Start {
        session: 7,
        own: facility(US),
        neighbours: names.iter().map(|name| facility(*name)).collect(),
    }));
    let load = ScaleLoad::new(LoadSpec {
        seed: 20_261_224,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let mut step = 0;
    let mut next = |apply: &mut dyn FnMut(LogInput) -> Sent| {
        step += 1;
        let mut batch = load.batch(step).expect("a batch");
        for number in (step - 1) * A_STEP..step * A_STEP {
            if number < FLIGHTS {
                let mut callsign = *b"T00000\0\0";
                callsign[..6].copy_from_slice(format!("T{number:05}").as_bytes());
                batch.events.extend(flight(number, callsign, step));
            }
        }
        let stamp = Stamp {
            wall_ms: i64::from(step) * 1_000,
            monotonic_ns: u64::from(step) * 1_000_000_000,
        };
        apply(LogInput::Step { batch, stamp });
        i64::from(step)
    };
    let mut cfg = SimConfig::normal();
    cfg.decision = Decision::Never;
    let mut sims: Vec<Sim> = names.iter().map(|name| Sim::new(cfg, *name, US)).collect();
    let mut edge = Edge::new(sims.len());
    let mut longest = std::time::Duration::ZERO;
    let mut most = 0;
    for _ in 0..FLIGHTS / A_STEP + 40 {
        let second = next(&mut apply);
        let (now_ms, now_ns) = (second * 1_000, second * SECOND_NS);
        let mut buf = [0u8; WIRE_MAX];
        let full = second > i64::from(FLIGHTS / A_STEP);
        for (n, sim) in sims.iter_mut().enumerate() {
            if second == 1 {
                sim.start(now_ms);
            }
            for asked in 0..if full { 32 } else { 0 } {
                let flight = FlightId {
                    acid: *b"X00000\0",
                    code: asked,
                    departure: *b"KMSP",
                    destination: *b"KBWI",
                };
                let at = Place {
                    lat_udeg: 45_000_000,
                    lon_udeg: -93_000_000,
                    level_100ft: 350,
                };
                let to = Target {
                    unit: US,
                    sector: *b"07",
                };
                sim.offer_handoff(now_ms, flight, at, to);
            }
            for ms in now_ms..now_ms + 1_000 {
                sim.step(ms);
                while let Some(len) = sim.take_for_us(ms, &mut buf) {
                    edge.arrived(n, buf[..len].to_vec());
                }
            }
        }
        let mut inputs = edge.inputs(now_ns);
        if second == 1 {
            inputs.extend(
                (0..names.len() as u8).map(|neighbour| NeighbourInput::Open { neighbour, now_ns }),
            );
        }
        let taken = inputs.len();
        let started = std::time::Instant::now();
        let sent: Vec<Sent> = inputs
            .into_iter()
            .map(|input| apply(LogInput::Neighbour(input)))
            .collect();
        let took = started.elapsed();
        if full && taken == MAX_FRAMES_A_STEP + 1 {
            most += 1;
            longest = longest.max(took);
        }
        for (to, frame) in sent.into_iter().flatten() {
            sims[to].deliver(now_ms + 999, &frame);
        }
    }
    // Written past the test harness, which keeps what a passing test prints.
    let said = format!("the longest of {most} full cutoffs: {longest:?}\n");
    std::io::Write::write_all(&mut std::io::stderr(), said.as_bytes()).expect("written");
    assert!(most >= 10, "{most}");
    assert_eq!(regional_flight_report(&runtime).flights, FLIGHTS as usize);
    assert!(
        longest < std::time::Duration::from_millis(250),
        "{longest:?}"
    );
}
