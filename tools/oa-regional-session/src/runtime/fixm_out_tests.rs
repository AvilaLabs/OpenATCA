#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use oa_display_stream::{read_message, write_message, Kind, DEFAULT_MAX_MESSAGE};
use oa_fixm::{has_field, new_events, Decoder, Events, Field, Limits};
use oa_track_core::types::NONE_I32;

use super::*;
use crate::input::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, PositionAccuracy,
    SourceKind,
};
use crate::input_log::{apply_input, LogInput};
use crate::runtime::regional_new;
use crate::session::ReceiptBatch;
use crate::surveillance::SurveillanceConfig;

const S: i64 = 1_000_000_000;
const START_S: i64 = 1_898_935_200;
const PLAN: [u8; 12] = *b"PLAN00000001";

fn event(second: i64, k: u32, source: SourceKind, kind: EventKind) -> NormalizedEvent {
    let time = (START_S + second) * S;
    NormalizedEvent {
        receipt_ns: time,
        input_receipt_ns: time,
        source_ns: time,
        sequence: u64::try_from(second).unwrap() * 100 + u64::from(k),
        source_message_id: matches!(source, SourceKind::Flight)
            .then(|| u64::try_from(second).unwrap() * 100 + u64::from(k)),
        source,
        identity: Identity {
            flight_gufi: match source {
                SourceKind::Flight => u128::from(k % 10 + 1),
                _ => 0,
            },
            aircraft_address: 0x00ac_0001 + k % 10,
        },
        centre: *b"ZAU1",
        kind,
    }
}

/// The hour's events of `second`: two aircraft, their plans, clearances and handoff.
fn events(second: i64) -> Vec<NormalizedEvent> {
    let at = i32::try_from(second).unwrap();
    let report = |k: u32| {
        let kind = EventKind::Position {
            latitude_e7: 410_000_000 + 500_000 * i32::try_from(k).unwrap(),
            longitude_e7: -870_000_000 + 1_000 * at,
            altitude_ft: Some(12_000),
            east_mmps: 8_400,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: (k == 0).then_some(*b"ABC101\0\0"),
            accuracy: PositionAccuracy::FIXED_10M,
            squawk: None,
        };
        event(second, k, SourceKind::Surveillance, kind)
    };
    let mut out = vec![report(0), report(1)];
    let flight = |k: u32, op| event(second, 10 + k, SourceKind::Flight, EventKind::Flight(op));
    let unit = |sector: u8| [b'Z', b'A', b'U', 0, b'0', sector, 0, 0];
    match second {
        2 => {
            for k in 0..2 {
                let plan = FlightOperation::SetPlan {
                    plan_id: PLAN,
                    status: oa_flight::ST_ACTIVE,
                };
                out.extend([flight(k, plan), flight(k, FlightOperation::SetAddress)]);
            }
        }
        3 => {
            let altitude_ft = 35_000;
            out.push(flight(0, FlightOperation::AssignAltitude { altitude_ft }));
            let identity = FlightOperation::SetIdentity {
                callsign: *b"ABC101\0\0",
                departure: *b"KAAA\0\0\0\0\0\0\0\0",
                arrival: *b"KBBB\0\0\0\0\0\0\0\0",
            };
            out.push(flight(0, identity));
            let code = *b"B738";
            out.push(flight(0, FlightOperation::SetAircraftType { code }));
        }
        4 => out.push(flight(0, FlightOperation::SetOwner { unit: unit(b'1') })),
        5 => out.push(flight(0, FlightOperation::SetBeacon { code: 0o4123 })),
        600 => out.push(flight(
            0,
            FlightOperation::HandoffFromFeed {
                operation: HandoffOperation::Offer,
                from: unit(b'1'),
                to: unit(b'2'),
            },
        )),
        900 => out.push(flight(
            1,
            FlightOperation::SetInterimAltitude {
                altitude_ft: Some(11_000),
            },
        )),
        1800 => out.push(flight(
            0,
            FlightOperation::AssignAltitudeForm {
                form: oa_flight::ALT_BLOCK,
                a_ft: 10_000,
                b_ft: 14_000,
            },
        )),
        2400 => out.push(flight(
            1,
            FlightOperation::SetInterimAltitude { altitude_ft: None },
        )),
        3000 => out.push(flight(1, FlightOperation::Cancel)),
        _ => {}
    }
    // A plan is joined to a track only while the flight source goes on reporting it.
    if second % 10 == 0 {
        out.extend([0, 1].map(|k| flight(k, FlightOperation::Live)));
    }
    for (n, event) in out.iter_mut().enumerate() {
        event.sequence = u64::try_from(second * 100).unwrap() + u64::try_from(n).unwrap();
        event.source_message_id = event.source_message_id.map(|_| event.sequence);
    }
    out
}

fn session() -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let sha = oa_sha256::sha256(&oa_airspace::core::snapshot::encode(&model).unwrap());
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    regional_new(model, sha, *b"ZAU1", cfg).unwrap()
}

fn step(runtime: &mut RegionalRuntime, second: i64) -> Box<RegionalFrame> {
    let batch = ReceiptBatch {
        receipt_ns: (START_S + second) * S,
        source_clock_regressions: 0,
        events: events(second),
        route_text: Default::default(),
    };
    let input = LogInput::Step {
        batch,
        stamp: crate::commands::read_stamp(),
    };
    apply_input(runtime, &input).frame.unwrap()
}

/// A subscriber's own copy of the flights, made from the documents alone.
struct Client {
    decoder: Decoder,
    events: Events,
    flights: BTreeMap<u128, State>,
}

impl Client {
    fn new() -> Client {
        let window = oa_sealed::sealed_drop_window();
        Client {
            decoder: Decoder::new(Limits::new(window)),
            events: new_events(PER_DOCUMENT, 1024),
            flights: BTreeMap::new(),
        }
    }

    /// Takes one document; gives its header and how many flights it held.
    fn take(&mut self, document: &[u8]) -> (String, usize) {
        let all = std::str::from_utf8(document).unwrap();
        let (header, xml) = all.split_once("\n\n").unwrap();
        let mut parser = oa_xml::Parser::new(oa_xml::Limits::default()).unwrap();
        let doc = parser.parse(xml.as_bytes()).unwrap();
        oa_fixm::clear_events(&mut self.events);
        let summary = self
            .decoder
            .decode(&doc, xml.as_bytes(), &mut self.events)
            .unwrap();
        assert_eq!((summary.rejected, summary.field_errors), (0, 0), "{xml}");
        assert_eq!(
            summary.unknown_elements + summary.unknown_attributes,
            0,
            "{xml}"
        );
        for row in 0..self.events.len {
            let state = read_back(&self.events, row);
            self.flights.insert(state.gufi, state);
        }
        (header.to_owned(), self.events.len)
    }
}

fn read_back(e: &Events, row: usize) -> State {
    let has = |field| has_field(e, row, field);
    let assigned = if has(Field::AssignedForm) {
        match e.assigned_form[row] {
            oa_fixm::ALT_FORM_BLOCK => (
                oa_flight::ALT_BLOCK,
                e.block_above_ft[row],
                e.block_below_ft[row],
            ),
            _ => (oa_flight::ALT_SIMPLE, e.assigned_ft[row], 0),
        }
    } else {
        (0, 0, 0)
    };
    let interim = match has(Field::InterimAlt) {
        false => (0, 0),
        true if e.flags[row] & oa_fixm::FLAG_INTERIM_NIL != 0 => (oa_flight::ALT_NIL, 0),
        true => (oa_flight::ALT_SIMPLE, e.interim_ft[row]),
    };
    let handoff = match has(Field::HandoffEvent) {
        false => Default::default(),
        true => (
            match e.handoff_event[row] {
                oa_fixm::HANDOFF_ACCEPTANCE => oa_flight::HO_ACCEPTED,
                _ => oa_flight::HO_OFFERED,
            },
            e.xfer[row],
            e.recv[row],
            e.acpt[row],
        ),
    };
    let position = has(Field::Position).then(|| Position {
        time_ms: e.pos_time_ms[row],
        lat_e7: e.lat_e7[row],
        lon_e7: e.lon_e7[row],
        altitude_ft: has(Field::ReportedAlt).then_some(e.reported_ft[row]),
        vx_dkt: i64::from(e.vx_dkt[row]),
        vy_dkt: i64::from(e.vy_dkt[row]),
        gs_dkt: u64::from(e.gs_dkt[row]),
    });
    State {
        gufi: e.gufi[row],
        centre: e.centre[row],
        callsign: e.callsign[row],
        departure: e.departure[row],
        arrival: e.arrival[row],
        plan_id: e.plan_id[row],
        status: e.status[row],
        assigned,
        fix: e.fixalt_point[row],
        interim,
        aircraft_type: e.aircraft_type[row],
        // The decoder reads the four octal digits as a decimal number.
        beacon: u16::from_str_radix(&e.beacon[row].to_string(), 8).unwrap(),
        address: e.address[row],
        owner: e.ctrl[row],
        handoff,
        position,
    }
}

// REQ: OA-FIXM-029
#[test]
fn what_a_client_reads_back_is_the_session_state_on_a_synthetic_hour() {
    let mut runtime = session();
    let (mut sent, mut client) = (Sent::default(), Client::new());
    let mut seen = (false, false, false, false);
    for second in 1..=3_600 {
        let frame = step(&mut runtime, second);
        let now = states(&runtime, &frame);
        let job = Job {
            time_ms: frame.surveillance.time_ns / 1_000_000,
            flights: Vec::new(),
            not_sent: 0,
        };
        for document in documents(&job, &sent.changed(&now, false), false) {
            client.take(&document);
        }
        for state in &now {
            assert_eq!(
                client.flights.get(&state.gufi),
                Some(state),
                "second {second}"
            );
            seen.0 |= state
                .position
                .is_some_and(|p| p.altitude_ft != Some(NONE_I32));
            seen.1 |= state.handoff.0 == oa_flight::HO_OFFERED;
            seen.2 |= state.assigned == (oa_flight::ALT_BLOCK, 10_000, 14_000);
            seen.3 |= state.interim.0 == oa_flight::ALT_NIL;
        }
    }
    assert_eq!(seen, (true, true, true, true));
    assert_eq!(client.flights.len(), 2);
    let first = client.flights.get(&1).unwrap();
    assert_eq!(
        (&first.callsign, &first.aircraft_type),
        (b"ABC101\0\0", b"B738")
    );
    assert_eq!(first.beacon, 0o4123);
}

// REQ: OA-FIXM-029
#[test]
fn a_flight_that_is_gone_is_told_as_dropped() {
    let mut sent = Sent::default();
    let one = State {
        gufi: 7,
        status: STATUS_ACTIVE,
        ..State::default()
    };
    assert_eq!(sent.changed(&[one], false), [one]);
    assert_eq!(sent.changed(&[one], false), []);
    assert_eq!(sent.changed(&[one], true), [one]);
    let gone = State {
        status: STATUS_DROPPED,
        ..one
    };
    assert_eq!(sent.changed(&[], false), [gone]);
    assert_eq!(iso((START_S) * 1_000 + 5), "2030-03-05T10:00:00.005Z");
    assert_eq!(decimal(-5, 1), "-0.5");
}

// REQ: OA-FIXM-030
#[test]
fn a_subscriber_on_the_socket_is_given_the_full_state() {
    let path = std::env::temp_dir().join(format!("oa-fixm-{}", std::process::id()));
    let mut out = FixmOut::bind(&path).unwrap();
    let one = State {
        gufi: 7,
        callsign: *b"ABC101\0\0",
        status: STATUS_ACTIVE,
        ..State::default()
    };
    out.offer(START_S * S, vec![one]);
    let mut stream = UnixStream::connect(&path).unwrap();
    let mut hello = oa_display_stream::HELLO_MAGIC.to_vec();
    hello.extend_from_slice(&2_u16.to_le_bytes());
    hello.extend_from_slice(&0_u32.to_le_bytes());
    write_message(&mut stream, Kind::Hello, &[&hello]).unwrap();
    let mut client = Client::new();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    let header = loop {
        assert!(Instant::now() < until, "no full state");
        out.offer(START_S * S, vec![one]);
        let (kind, payload) = read_message(&mut stream, DEFAULT_MAX_MESSAGE).unwrap();
        if kind != Kind::Frame {
            continue;
        }
        let (header, flights) = client.take(&payload[4..]);
        if flights > 0 {
            break header;
        }
    };
    assert!(header.contains("source: OpenATCA"), "{header}");
    assert!(header.contains("frames-not-sent: "), "{header}");
    assert_eq!(client.flights.get(&7), Some(&one));
    let _ = std::fs::remove_file(&path);
}
