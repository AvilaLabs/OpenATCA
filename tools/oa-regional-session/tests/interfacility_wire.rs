//! The wire between two engines of one host (OA-IFC-037): what goes over it, who may take it, and a
//! handoff between two sessions over it.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "common/facility.rs"]
mod facility;
use facility::facility;

use oa_ifc::{LinkState, Place, WIRE_MAX};
use oa_regional_session::entry_audit::{local_unit_registry_text, Stamp};
use oa_regional_session::input_log::{LogInput, LoggedSession, Outcome};
use oa_regional_session::interfacility::{
    unit8, Edge, LocalWire, NeighbourCommand, NeighbourInput, NeighbourOp, MAX_WAITING,
};
use oa_regional_session::runtime::regional_neighbours;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};
use oa_regional_session::{EventKind, FlightOperation, Identity, NormalizedEvent, SourceKind};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const A: [u8; 4] = *b"KZMP";
const B: [u8; 4] = *b"KZDC";
const SECOND_NS: i64 = 1_000_000_000;
const GUFI: u128 = 0x0102_0304_0506_0708;

/// A new directory.
fn directory(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-wire-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("a directory");
    dir
}

/// The next `count` frames that arrive.
fn next(wire: &LocalWire, count: usize) -> Vec<Vec<u8>> {
    let start = Instant::now();
    let mut frames = Vec::new();
    while frames.len() < count {
        assert!(start.elapsed() < Duration::from_secs(20), "{frames:?}");
        frames.extend(wire.arrived());
        std::thread::sleep(Duration::from_millis(1));
    }
    frames
}

// A frame the system has no room for goes at a later turn, in its place; one too long is none.
// REQ: OA-IFC-037
#[test]
fn frames_arrive_whole_and_in_order_though_the_system_has_room_for_few() {
    let dir = directory("order");
    let mut a = LocalWire::open(&dir, A, B).expect("ours");
    a.send([vec![0u8; 3]].into_iter());
    let b = LocalWire::open(&dir, B, A).expect("theirs");
    let sent: Vec<Vec<u8>> = (0..200u8).map(|n| vec![n; WIRE_MAX]).collect();
    let stray = UnixDatagram::unbound().expect("a socket");
    stray
        .send_to(&[9; WIRE_MAX + 1], dir.join("neighbours/KZDC.sock"))
        .expect("sent");
    a.send(sent.iter().cloned());
    let mut got = Vec::new();
    let start = Instant::now();
    while got.len() < sent.len() {
        assert!(start.elapsed() < Duration::from_secs(20), "{}", got.len());
        got.extend(b.arrived());
        a.send(std::iter::empty());
    }
    // The first frame was sent with nobody there, and the long datagram is no frame.
    assert_eq!(got, sent);
    std::fs::remove_dir_all(&dir).expect("removed");
}

// REQ: OA-IFC-037
#[test]
fn a_neighbour_that_does_not_read_costs_a_stated_number_of_frames() {
    let dir = directory("full");
    let mut a = LocalWire::open(&dir, A, B).expect("ours");
    let full = UnixDatagram::bind(dir.join("neighbours/KZDC.sock")).expect("a socket nobody reads");
    for n in 0..50u8 {
        a.send((0..100).map(|_| vec![n; 8]));
    }
    // The newest wait, and go when there is room.
    full.set_nonblocking(true).expect("set");
    let mut buffer = [0u8; WIRE_MAX];
    let mut last = Vec::new();
    loop {
        let mut read = 0;
        while let Ok(len) = full.recv(&mut buffer) {
            last.push(buffer[..len].to_vec());
            read += 1;
        }
        if read == 0 {
            break;
        }
        a.send(std::iter::empty());
    }
    assert!(last.len() < 5_000, "some were lost");
    assert!(last.len() >= MAX_WAITING, "{}", last.len());
    assert_eq!(last.last(), Some(&vec![49; 8]));
    std::fs::remove_dir_all(&dir).expect("removed");
}

// REQ: OA-IFC-037
#[test]
fn a_socket_is_taken_from_a_dead_engine_and_never_from_one_that_lives() {
    let dir = directory("taken");
    let mut b = LocalWire::open(&dir, B, A).expect("theirs");
    // A dead engine leaves its socket, which nothing reads.
    let ours = dir.join("neighbours/KZMP.sock");
    drop(UnixDatagram::bind(ours).expect("the socket of a dead engine"));
    let a = LocalWire::open(&dir, A, B).expect("taken over");
    let refused = LocalWire::open(&dir, A, B).err().expect("ours lives");
    assert!(refused.to_string().contains("lives"), "{refused}");
    b.send([vec![5u8; 5]].into_iter());
    assert_eq!(next(&a, 1), [vec![5u8; 5]], "ours still reads");
    std::fs::remove_dir_all(&dir).expect("removed");
    assert!(LocalWire::open(&dir, A, B).is_err(), "no such directory");
}

/// The flight that B has, as either engine's feed gives it.
fn flight() -> impl Iterator<Item = NormalizedEvent> {
    let padded = |name: &[u8; 4]| {
        let mut wide = [0; 12];
        wide[..4].copy_from_slice(name);
        wide
    };
    let operations = [
        FlightOperation::SetPlan {
            plan_id: *b"PLAN00000001",
            status: 2,
        },
        FlightOperation::SetAddress,
        FlightOperation::SetIdentity {
            callsign: *b"DLH499\0\0",
            departure: padded(b"KMSP"),
            arrival: padded(b"KBWI"),
        },
        FlightOperation::SetBeacon { code: 0o2543 },
        FlightOperation::SetOwner {
            unit: unit8(B, *b"11"),
        },
    ];
    (1u64 << 20..)
        .zip(operations)
        .map(|(sequence, operation)| NormalizedEvent {
            source_message_id: None,
            receipt_ns: SECOND_NS,
            input_receipt_ns: SECOND_NS,
            source_ns: SECOND_NS,
            sequence,
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: GUFI,
                aircraft_address: 0x00a0_0000,
            },
            centre: A,
            kind: EventKind::Flight(operation),
        })
}

/// One engine: its session, its edge and its end of the wire.
struct Engine {
    session: LoggedSession<Vec<u8>>,
    load: ScaleLoad,
    edge: Edge,
    wire: LocalWire,
    peer: [u8; 4],
    second: u32,
    told: Vec<String>,
}

impl Engine {
    fn new(dir: &std::path::Path, own: [u8; 4], peer: [u8; 4]) -> Self {
        let runtime = new_runtime(centre_for(LoadVariant::Dense), profile_for(false), false)
            .expect("runtime");
        let spec = LoadSpec {
            seed: 20_261_224,
            aircraft: 20,
            variant: LoadVariant::Dense,
        };
        let mut engine = Self {
            session: LoggedSession::new(runtime, Vec::new(), 100_000, 1 << 30).expect("a log"),
            load: ScaleLoad::new(spec),
            edge: Edge::new(1),
            wire: LocalWire::open(dir, own, peer).expect("its socket"),
            peer,
            second: 0,
            told: Vec::new(),
        };
        let chain = dir.join(String::from_utf8_lossy(&own).as_ref());
        engine.session.side_mut().entry_audit_path = Some(chain);
        engine.input(&LogInput::SetAudit {
            registry: local_unit_registry_text().to_vec(),
        });
        engine.neighbour(NeighbourInput::Start {
            session: 7,
            own: facility(own),
            neighbours: vec![facility(peer)],
        });
        engine.neighbour(NeighbourInput::Open {
            neighbour: 0,
            now_ns: 0,
        });
        engine
    }

    fn input(&mut self, input: &LogInput) -> Outcome {
        self.session.apply(input).expect("logged").outcome
    }

    fn neighbour(&mut self, input: NeighbourInput) {
        self.input(&LogInput::Neighbour(input));
        let records = self.session.log().records();
        let held = regional_neighbours(&mut self.session.runtime).expect("there");
        let notices = std::mem::take(&mut held.notices);
        self.told.extend(notices.into_iter().map(|n| n.text));
        self.edge.hold(records - 1, std::mem::take(&mut held.sent));
    }

    /// The step of a cutoff, and what is due goes out; how many frames.
    fn step(&mut self) -> usize {
        self.second += 1;
        let mut batch = self.load.batch(self.second).expect("a batch");
        if self.second == 1 {
            batch.events.extend(flight());
        }
        let stamp = Stamp {
            wall_ms: i64::from(self.second) * 1_000,
            monotonic_ns: u64::from(self.second) * 1_000_000_000,
        };
        self.input(&LogInput::Step { batch, stamp });
        let due = self.edge.release(self.session.log().records());
        let count = due.len();
        self.wire.send(due.into_iter().map(|(_, frame)| frame));
        count
    }

    /// The rest of the cutoff: the `count` frames that are on the way to this engine, and the time.
    fn exchange(&mut self, count: usize) {
        for frame in next(&self.wire, count) {
            assert!(self.edge.arrived(0, frame));
        }
        for input in self.edge.inputs(i64::from(self.second) * SECOND_NS) {
            self.neighbour(input);
        }
    }

    fn enter(&mut self, op: NeighbourOp) -> Result<u64, String> {
        let command = NeighbourCommand {
            principal: 1,
            time_ns: i64::from(self.second) * SECOND_NS,
            peer: self.peer,
            op,
            gufi: GUFI,
            callsign: *b"DLH499\0\0",
            at: op.has_place().then_some(Place {
                lat_udeg: 45_000_000,
                lon_udeg: -93_000_000,
                level_100ft: 350,
            }),
        };
        match self.input(&LogInput::Neighbour(NeighbourInput::Entry(command))) {
            Outcome::Neighbour(result) => result,
            _ => panic!("not the outcome of an entry"),
        }
    }

    fn link(&mut self) -> (Option<LinkState>, u64) {
        let held = regional_neighbours(&mut self.session.runtime).expect("there");
        let counters = held.bridge().link_counters(0).expect("the link");
        (held.bridge().link_state(0), counters.exchanges_acknowledged)
    }
}

fn seconds(a: &mut Engine, b: &mut Engine, count: u32) {
    for _ in 0..count {
        let (to_b, to_a) = (a.step(), b.step());
        a.exchange(to_a);
        b.exchange(to_b);
    }
}

// Two whole engines and the wire between them: one offers its flight, the other accepts, and each
// has the other's word for it.
// REQ: OA-IFC-037
#[test]
fn a_flight_is_handed_from_one_engine_to_another_over_the_wire() {
    let dir = directory("engines");
    let mut a = Engine::new(&dir, A, B);
    let mut b = Engine::new(&dir, B, A);
    seconds(&mut a, &mut b, 6);
    assert_eq!(a.link().0, Some(LinkState::Up));
    assert_eq!(b.link().0, Some(LinkState::Up));
    let early = a.enter(NeighbourOp::Accept).expect_err("too early");
    assert!(early.contains("no handoff of the flight open"), "{early}");
    b.enter(NeighbourOp::Handoff(*b"07")).expect("offered");
    seconds(&mut a, &mut b, 4);
    assert_eq!(b.link().1, 1, "the offer is acknowledged");
    a.enter(NeighbourOp::Accept).expect("accepted");
    seconds(&mut a, &mut b, 5);
    // The accept, and the word that it was applied here too.
    assert_eq!(a.link().1, 2, "both are acknowledged");
    let late = b.enter(NeighbourOp::Retract).expect_err("too late");
    assert!(late.contains("has accepted the handoff"), "{late}");
    assert!(
        a.told.is_empty() && b.told.is_empty(),
        "{:?} {:?}",
        a.told,
        b.told
    );
    std::fs::remove_dir_all(&dir).expect("removed");
}
