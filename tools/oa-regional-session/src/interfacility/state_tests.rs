//! The bridge's bytes at their bounds (OA-REG-155). The tables are filled by hand: what a session
//! does with them is in the session's own state test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use oa_ifc::{Body, Link, LinkConfig, Outbox, Place, Target};
use std::io::Write as _;

const US: [u8; 4] = *b"KZMP";

fn facility(name: [u8; 4]) -> Facility {
    let code = String::from_utf8_lossy(&name[1..]).into_owned();
    Facility::new(name, &[&code]).unwrap()
}

fn peer(at: usize) -> [u8; 4] {
    [b'K', b'Z', b'A', b'A' + u8::try_from(at).unwrap()]
}

fn key(at: usize) -> FlightKey {
    oa_flight::key_gufi(at as u128 + 1)
}

fn flight(at: usize) -> FlightId {
    let mut acid = *b"AAL0000";
    let digits = format!("{:04}", at % 10_000);
    acid[3..].copy_from_slice(digits.as_bytes());
    FlightId {
        acid,
        code: 0o1234,
        departure: *b"KMSP",
        destination: *b"KBWI",
    }
}

fn hid(at: usize) -> HandoffId {
    HandoffId {
        unit: US,
        session: 7,
        counter: u32::try_from(at).unwrap() + 1,
    }
}

/// A link that is up, with every exchange slot and every request slot taken.
fn full_link(name: [u8; 4]) -> Link {
    let mut us = Link::new(LinkConfig::standard(US, name).with_session(7));
    let mut them = Link::new(LinkConfig::standard(name, US));
    let (mut mine, mut theirs) = (Outbox::new(), Outbox::new());
    us.open(0, &mut mine);
    them.open(0, &mut theirs);
    for _ in 0..3 {
        let mut back = Outbox::new();
        let mut out = Outbox::new();
        let wire = |m| oa_ifc::frame(m).map(|(bytes, len)| bytes[..len].to_vec());
        theirs
            .messages()
            .filter_map(wire)
            .for_each(|bytes| us.receive(0, &bytes, &mut out));
        mine.messages()
            .chain(out.messages())
            .filter_map(wire)
            .for_each(|bytes| them.receive(0, &bytes, &mut back));
        (mine, theirs) = (Outbox::new(), back);
    }
    let at_place = Place {
        lat_udeg: 45_000_000,
        lon_udeg: -93_000_000,
        level_100ft: 350,
    };
    for at in 0..oa_ifc::PENDING_CAP {
        let to = |unit| Target {
            unit,
            sector: *b"07",
        };
        let body = |unit| Body::PointOutRequest {
            flight: flight(at),
            at: at_place,
            to: to(unit),
        };
        us.send(1, None, body(name), &mut Outbox::new()).unwrap();
        let mut out = Outbox::new();
        them.send(1, None, body(US), &mut out).unwrap();
        for m in out.messages() {
            let (bytes, len) = oa_ifc::frame(m).unwrap();
            us.receive(1, &bytes[..len], &mut Outbox::new());
        }
    }
    assert_eq!(us.pending_count(), oa_ifc::PENDING_CAP);
    us
}

fn check(at: usize, bound: bool) -> Check {
    let mut enc = Enc::new();
    enc.bool(true);
    flight_key_encode(&key(at), &mut enc);
    enc.bool(bound);
    enc.bool(false);
    enc.u128(at as u128 + 1);
    flight_id_put(&mut enc, &flight(at));
    // Agreed, differs, their statement of an offer, heard, ours, number, due, told, doubt, had.
    enc.bool(true);
    enc.i64(1);
    enc.bool(true);
    enc.bool(true);
    enc.u32(1);
    let held = |enc: &mut Enc| {
        enc.u8(5);
        enc.raw(&US);
        enc.bool(true);
        enc.raw(&US);
        enc.bool(true);
        handoff_put(enc, hid(at));
    };
    held(&mut enc);
    enc.i64(2);
    enc.bool(true);
    held(&mut enc);
    enc.bool(true);
    enc.u16(3);
    enc.i64(4);
    enc.bool(true);
    enc.i64(5);
    enc.bool(true);
    enc.bool(true);
    Check::state_decode(&mut Dec::new(&enc.bytes)).unwrap()
}

fn open(at: usize) -> Open {
    Open {
        key: key(at),
        id: flight(at),
        hid: Some(hid(at)),
        ours: true,
        number: 1,
        asked: Some(2),
        sector: *b"07",
        phase: Phase::Offered,
    }
}

fn notice(peer: [u8; 4]) -> ControllerNotice {
    ControllerNotice {
        at_ns: 1,
        peer,
        text: "X".repeat(MAX_TEXT),
        telling: Some(Telling {
            key: Some(key(1)),
            named: (1, flight(1)),
            told_ms: 2,
        }),
    }
}

/// A bridge with every table at its bound.
fn full() -> Interfacility {
    let mut bridge = Interfacility::new(facility(US), 1, 7);
    for at in 0..MAX_NEIGHBOURS {
        bridge.add_neighbour(facility(peer(at))).unwrap();
    }
    for n in &mut bridge.neighbours {
        n.link = full_link(n.name);
        n.open = (0..MAX_OPEN).map(open).collect();
        n.owed = (0..MAX_BOUND)
            .map(|at| Owed {
                failed: true,
                flight: flight(at),
                hid: hid(at),
                number: Some(1),
                after_ms: 2,
            })
            .collect();
        n.seen = (0..MAX_BOUND)
            .map(|at| Seen {
                flight: key(at),
                hid: hid(at),
            })
            .collect();
        n.checks = (0..MAX_CHECKS)
            .map(|at| check(at, at < MAX_BOUND))
            .collect();
        n.withdrawn = (0..MAX_OPEN).map(|at| (1, at as i64)).collect();
    }
    bridge.bound = (0..MAX_BOUND)
        .map(|at| Bound {
            key: key(at),
            subject: PoSubject {
                gufi: at as u128,
                address: 1,
                centre: US,
                plan_id: [b'P'; 12],
            },
            id: flight(at),
            looked: 8,
        })
        .collect();
    bridge.notices = (0..MAX_NOTICES).map(|at| notice(peer(at % 8))).collect();
    bridge.outbound = vec![(7, vec![b'('; WIRE_MAX]); MAX_OUTBOUND];
    bridge.marked = (0..MAX_MARKED).map(key).collect();
    bridge
}

fn written(bridge: &Interfacility) -> Result<Vec<u8>, &'static str> {
    let mut enc = Enc::new();
    bridge_encode(bridge, &mut enc).map(|()| enc.bytes)
}

fn read(bytes: &[u8]) -> Result<Interfacility, CodecError> {
    let mut dec = Dec::new(bytes);
    let bridge = bridge_decode(&mut dec)?;
    dec.finish().map(|()| bridge)
}

// Derivation: every table at its bound is written, read and written again to the same bytes; one
// more row in any of them is refused by the table's name.
// REQ: OA-REG-155
#[test]
// The size is said in a passing run too, which `eprintln!` would not.
#[allow(clippy::explicit_write)]
fn the_largest_bridge_is_written_and_one_over_any_bound_is_refused() {
    let mut counted = full();
    counted.neighbours[0]
        .link
        .counters
        .coordination_peer_state_differs = 3;
    let kept = read(&written(&counted).unwrap()).unwrap();
    // A state read back counts on from where it was written (OA-IFC-038).
    assert_eq!(kept.link_counters(0), counted.link_counters(0));
    let row = kept.link_count_rows().next().unwrap();
    assert!(row.contains("\tKZ"), "{row}");
    assert!(
        row.contains("\tcoordination_peer_state_differs=3\t"),
        "{row}"
    );
    let bytes = written(&full()).unwrap();
    assert!(written(&read(&bytes).unwrap()).unwrap() == bytes);
    writeln!(std::io::stderr(), "largest bridge: {} bytes", bytes.len()).unwrap();

    type Over = fn(&mut Interfacility);
    let over: [(&str, Over); 12] = [
        ("neighbours", |b| {
            let mut other = Interfacility::new(facility(US), 1, 7);
            other.add_neighbour(facility(peer(8))).unwrap();
            b.neighbours.append(&mut other.neighbours);
        }),
        ("neighbours.bound", |b| b.bound.push(b.bound[0])),
        ("neighbours.notices", |b| b.notices.push(notice(US))),
        ("neighbours.text", |b| b.notices[0].text.push('X')),
        ("neighbours.outbound", |b| b.outbound.push((0, Vec::new()))),
        ("neighbours.marked", |b| b.marked.push(key(0))),
        ("neighbours.open", |b| b.neighbours[0].open.push(open(0))),
        ("neighbours.owed", |b| {
            let owed = b.neighbours[0].owed[0];
            b.neighbours[0].owed.push(owed);
        }),
        ("neighbours.seen", |b| {
            let seen = b.neighbours[0].seen[0];
            b.neighbours[0].seen.push(seen);
        }),
        ("neighbours.checks", |b| {
            b.neighbours[0].checks.push(check(0, false));
        }),
        ("neighbours.withdrawn", |b| {
            b.neighbours[0].withdrawn.push((1, 1));
        }),
        ("neighbours.feed_codes", |b| {
            let codes: Vec<String> = (0..17).map(|n| format!("C{n}")).collect();
            let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
            b.neighbours[0].facility = Facility::new(peer(0), &codes).unwrap();
        }),
    ];
    for (name, change) in over {
        let mut bridge = full();
        change(&mut bridge);
        assert_eq!(written(&bridge), Err(name));
    }
}

// REQ: OA-REG-155
#[test]
fn a_bridge_that_does_not_fit_is_refused_by_name() {
    type Wrong = fn(&mut Interfacility);
    let wrong: [(&str, Wrong); 10] = [
        ("neighbours.name", |b| {
            b.neighbours[1].facility = b.neighbours[0].facility.clone();
        }),
        ("neighbours.name", |b| {
            b.neighbours[1].facility = b.own.clone();
        }),
        ("link.ends", |b| {
            b.neighbours[0].link = Link::new(LinkConfig::standard(US, peer(1)));
        }),
        ("neighbours.outbound", |b| b.outbound[0].0 = MAX_NEIGHBOURS),
        ("neighbours.bound", |b| b.bound[1].key = b.bound[0].key),
        ("neighbours.marked", |b| b.marked[1] = b.marked[0]),
        ("neighbours.seen", |b| {
            b.neighbours[0].seen[1].flight = b.neighbours[0].seen[0].flight;
        }),
        ("neighbours.owed", |b| {
            b.neighbours[0].owed[1] = b.neighbours[0].owed[0];
        }),
        ("neighbours.checks", |b| {
            b.neighbours[0].checks[1] = b.neighbours[0].checks[0];
        }),
        ("neighbours.text", |b| {
            b.notices[0].text = "X".repeat(MAX_TEXT)
        }),
    ];
    for (name, change) in wrong {
        let mut bridge = full();
        change(&mut bridge);
        let mut bytes = written(&bridge).unwrap();
        if name == "neighbours.text" {
            // The writer refuses a longer one: the length is made one more where it stands.
            let text = bytes.windows(MAX_TEXT).position(|w| w == [b'X'; MAX_TEXT]);
            bytes[text.unwrap() - 8] = 1;
            bytes[text.unwrap() - 7] = 1;
        }
        assert_eq!(read(&bytes).err(), Some(CodecError::BadValue(name)));
    }
    // A count over its bound: the neighbours' stands after our facility, the sequence and the
    // start.
    let mut bytes = written(&full()).unwrap();
    let count_at = 4 + 1 + 4 + 8 + 4;
    assert_eq!(bytes[count_at], 8);
    bytes[count_at] = 9;
    assert_eq!(read(&bytes).err(), Some(CodecError::BadValue("neighbours")));
}
