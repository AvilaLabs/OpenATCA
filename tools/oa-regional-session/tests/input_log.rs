//! The system computed from its input log: a live session writes every input it consumes to the
//! hash-chained log before applying it, and a fresh runtime rebuilt from that log alone gives
//! identical frame, pixel, state and alert digests, refusals included.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::interaction::FlightIdentity;
use oa_regional_input::test_texts::parse as parse_event_line;
use oa_regional_session::cli::synthetic_model;
use oa_regional_session::entry_audit::Stamp;
use oa_regional_session::input_log::{
    replay_log, replay_log_with, Evidence, InputLogWriter, InputSide, LogFault, LogInput,
    LogReader, LogWriteError, LoggedSession,
};
use oa_regional_session::runtime::{
    regional_adaptation_sha256, regional_new_with_profile, RegionalRuntime,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{NormalizedEvent, ReceiptBatch, RegionalRunProfile};

#[allow(dead_code)]
mod common;

const SECOND: i64 = 1_000_000_000;
const ROUTE: &str = "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-";
const ROUTE_HASH: &str = "2f6fb15ca1faf3d7d3f4f082096b670efc91dbe6f4d44c0ac4a57c713e181840";

fn config() -> SurveillanceConfig {
    SurveillanceConfig {
        centre_lat_e7: 410000000,
        centre_lon_e7: -870000000,
        range_nm: 180.0,
    }
}

fn runtime() -> RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut runtime = regional_new_with_profile(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        config(),
        common::small_edge_profile(),
    )
    .unwrap();
    // Most tests here take entries without a chain; the audited ones start one through the log.
    oa_regional_session::runtime::regional_allow_unaudited_entries_for_test(&mut runtime);
    runtime
}

fn row(t: i64, seq: u64, source: &str, flight: u128, address: u32, body: &str) -> NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{t}\t{t}\t{seq}\t{source}\t{flight:032X}\t{address:06X}\tZAU1\t{body}"
    ))
    .expect("valid synthetic row")
}

fn pos(t: i64, seq: u64, address: u32, lon: i32) -> NormalizedEvent {
    row(
        t,
        seq,
        "SURVEILLANCE",
        u128::from(address & 3),
        address,
        &format!(
            "POS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC10{}",
            address & 3
        ),
    )
}

fn batch(receipt_ns: i64, mut events: Vec<NormalizedEvent>) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: oa_regional_input::test_texts::compact(&mut events),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        },
        stamp: Stamp {
            wall_ms: 1_700_000_000_000 + receipt_ns / 1_000_000,
            monotonic_ns: u64::try_from(receipt_ns).unwrap_or(0),
        },
    }
}

fn start() -> LogInput {
    let mut events = vec![
        pos(SECOND, 1, 0xabc101, -870000000),
        pos(SECOND, 2, 0xabc102, -869900000),
    ];
    let mut seq = 1;
    for (flight, address, plan, callsign) in [
        (1, 0xabc101, "PLAN00000001", "ABC101"),
        (2, 0xabc102, "PLAN00000002", "ABC102"),
    ] {
        for body in [
            format!("FLIGHT\tPLAN\t{plan}\t2"),
            "FLIGHT\tADDRESS".into(),
            format!("FLIGHT\tIDENTITY_PARTIAL\t{callsign}\t-\t-"),
            "FLIGHT\tASSIGNED\t12000".into(),
            "FLIGHT\tOWNER\tSECTOR1".into(),
        ] {
            events.push(row(SECOND, seq, "FLIGHT", flight, address, &body));
            seq += 1;
        }
    }
    let mut seq = 1;
    for (flight, address, plan) in [(1, 0xabc101, "PLAN00000001"), (2, 0xabc102, "PLAN00000002")] {
        for body in [
            format!("FILED_ROUTE\t{plan}\tFIXB\t{ROUTE}"),
            format!("CURSOR\t{plan}\t{ROUTE_HASH}\tFIX:FIXB:K1:1:-"),
        ] {
            events.push(row(SECOND, seq, "ROUTE", flight, address, &body));
            seq += 1;
        }
    }
    batch(SECOND, events)
}

fn confirm() -> LogInput {
    batch(
        2 * SECOND,
        vec![
            pos(2 * SECOND, 3, 0xabc101, -869988000),
            pos(2 * SECOND, 4, 0xabc102, -869912000),
        ],
    )
}

fn command(t: i64, seq: u64, generation: u32, frame_sequence: u64, actor: u32) -> NormalizedEvent {
    row(
        t,
        seq,
        "FLIGHT",
        1,
        0xabc101,
        &format!("COMMAND\tPLAN00000001\t{generation}\t{frame_sequence}\t{actor}\tASSIGNED\t15000"),
    )
}

/// Drives a live session through controller entries (one accepted, one refused), a quarantined
/// filed route, a refused over-full batch, a clock tick and console commands.
fn drive(session: &mut LoggedSession<Vec<u8>>) -> Vec<Evidence> {
    let mut out = Vec::new();
    let mut run = |session: &mut LoggedSession<Vec<u8>>, input: LogInput| {
        let applied = session.apply(&input).expect("log accepts the input");
        out.push(applied.evidence.clone());
        applied
    };
    run(session, start());
    let frame = run(session, confirm()).frame.expect("confirmed frame");
    let view = *frame
        .controller_views
        .iter()
        .find(|view| view.address == 0xabc101)
        .unwrap();
    let identity: FlightIdentity = view.identity;
    run(
        session,
        LogInput::Select {
            address: 0xabc101,
            generation: view.generation,
            identity: Some(identity),
        },
    );
    run(session, LogInput::Console("INPUT ASSIGNED 15000".into()));
    run(
        session,
        LogInput::TakeArm {
            identity,
            generation: view.generation,
            unit: 1,
            now_micros: 2_500_000,
        },
    );
    run(
        session,
        LogInput::TakeConfirm {
            now_micros: 2_600_000,
        },
    );
    run(session, LogInput::TakeCancel);
    // Accepted entry by the owner, then the same entry from another actor (refused).
    let accepted = run(
        session,
        batch(
            3 * SECOND,
            vec![
                pos(3 * SECOND, 5, 0xabc101, -869976000),
                command(3 * SECOND, 10, view.generation, frame.sequence, 1),
            ],
        ),
    );
    let accepted = accepted.frame.expect("entry frame");
    assert_eq!(
        accepted.controller_outcome,
        oa_display::interaction::CommandOutcome::Accepted
    );
    let refused = run(
        session,
        batch(
            4 * SECOND,
            vec![
                pos(4 * SECOND, 6, 0xabc101, -869964000),
                command(4 * SECOND, 11, view.generation, accepted.sequence, 2),
            ],
        ),
    );
    assert_eq!(
        refused
            .frame
            .expect("refused-entry frame")
            .controller_outcome,
        oa_display::interaction::CommandOutcome::Refused
    );
    // A quarantined plan: a malformed filed route beside a healthy position.
    let quarantined = run(
        session,
        batch(
            5 * SECOND,
            vec![
                row(
                    5 * SECOND,
                    20,
                    "ROUTE",
                    1,
                    0xabc101,
                    "FILED_ROUTE\tPLAN00000001\tFIXB\tTHIS IS NOT A ROUTE",
                ),
                pos(5 * SECOND, 7, 0xabc101, -869952000),
            ],
        ),
    );
    assert_eq!(
        quarantined
            .frame
            .expect("quarantine frame")
            .quarantine
            .records
            .len(),
        1
    );
    // A refused batch: an item stamped for another receipt, decided before any item changes state.
    // (A cutoff over the per-cutoff bound is no longer refused whole: a source loses only its own
    // excess, OA-TRK-451.)
    let refused = run(
        session,
        batch(
            6 * SECOND,
            vec![row(
                7 * SECOND,
                1,
                "SURVEILLANCE",
                1,
                0xabc101,
                "FEED\tUP\t1",
            )],
        ),
    );
    assert!(
        matches!(refused.evidence, Evidence::Refused(ref why) if why.contains("malformed receipt batch"))
    );
    // The session continues: a declared clock tick, then console commands.
    run(
        session,
        batch(7 * SECOND, vec![pos(7 * SECOND, 30, 0xabc101, -869940000)]),
    );
    run(session, batch(8 * SECOND, Vec::new()));
    run(
        session,
        LogInput::Select {
            address: 0xabc101,
            generation: view.generation + 9,
            identity: Some(identity),
        },
    );
    run(session, LogInput::ClearSelection);
    run(session, LogInput::Deselect);
    out
}

fn live_session() -> (Vec<Evidence>, Vec<u8>, [u8; 32]) {
    let mut session = LoggedSession::new(runtime(), Vec::new(), 10_000, 64 << 20).unwrap();
    let evidence = drive(&mut session);
    let log = session.into_log();
    let tail = log.tail();
    (evidence, log.into_inner(), tail)
}

// REQ: OA-REG-077
#[test]
fn a_session_rebuilt_from_its_log_is_identical_frame_for_frame() {
    let (live, bytes, tail) = live_session();
    assert!(live.iter().any(|e| matches!(e, Evidence::Frame { .. })));
    assert!(live.iter().any(|e| matches!(e, Evidence::Refused(_))));
    let mut fresh = runtime();
    let replayed = replay_log(&mut fresh, &bytes).expect("the log verifies");
    assert_eq!(replayed, live);
    let mut reader = LogReader::new(&bytes, &regional_adaptation_sha256(&fresh)).unwrap();
    while reader.next_record().unwrap().is_some() {}
    assert_eq!(reader.tail(), tail);
}

// REQ: OA-REG-076
#[test]
fn the_log_is_deterministic_and_bound_to_its_adaptation() {
    let (_, first, _) = live_session();
    let (_, second, _) = live_session();
    assert_eq!(first, second);
    let mut other = first.clone();
    other[9] ^= 1;
    let fault = replay_log(&mut runtime(), &other).unwrap_err();
    assert_eq!(fault.record, 0);
    assert!(fault.reason.contains("different adaptation"), "{fault:?}");
}

/// Start and end offset of each record in `bytes`.
fn spans(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 40;
    while pos < bytes.len() {
        let len = u32::from_le_bytes(bytes[pos + 9..pos + 13].try_into().unwrap()) as usize;
        let end = pos + 13 + len + 64;
        out.push((pos, end));
        pos = end;
    }
    out
}

fn refused(bytes: &[u8]) -> LogFault {
    replay_log(&mut runtime(), bytes).unwrap_err()
}

// REQ: OA-REG-076
#[test]
fn a_flipped_byte_is_refused_at_its_record() {
    let (_, bytes, _) = live_session();
    let spans = spans(&bytes);
    for (index, (start, end)) in spans.iter().enumerate() {
        // Body, previous-digest and own-digest bytes; the length field is checked below.
        for at in [start + 13, (start + end) / 2, end - 33, end - 1] {
            let mut tampered = bytes.clone();
            tampered[at] ^= 0x40;
            let fault = refused(&tampered);
            assert_eq!(fault.record, index as u64, "byte {at}: {fault:?}");
            assert!(fault.reason.contains("digest"), "{fault:?}");
        }
        let mut tampered = bytes.clone();
        tampered[start + 8] ^= 0x01; // the kind byte
        assert_eq!(refused(&tampered).record, index as u64);
        let mut tampered = bytes.clone();
        tampered[start + 12] ^= 0x7f; // the length field
        assert_eq!(refused(&tampered).record, index as u64);
    }
}

// REQ: OA-REG-076
#[test]
fn a_dropped_duplicated_or_reordered_record_is_refused_at_the_exact_record() {
    let (_, bytes, _) = live_session();
    let spans = spans(&bytes);
    for k in [0, 1, spans.len() / 2, spans.len() - 2] {
        let (s0, e0) = spans[k];
        let (_, e1) = spans[k + 1];
        let mut dropped = bytes[..s0].to_vec();
        dropped.extend_from_slice(&bytes[e0..]);
        let fault = refused(&dropped);
        assert_eq!(fault.record, k as u64, "{fault:?}");
        assert!(
            fault.reason.contains("dropped, duplicated or reordered"),
            "{fault:?}"
        );

        let mut swapped = bytes[..s0].to_vec();
        swapped.extend_from_slice(&bytes[e0..e1]);
        swapped.extend_from_slice(&bytes[s0..e0]);
        swapped.extend_from_slice(&bytes[e1..]);
        assert_eq!(refused(&swapped).record, k as u64);

        let mut doubled = bytes[..e0].to_vec();
        doubled.extend_from_slice(&bytes[s0..e0]);
        doubled.extend_from_slice(&bytes[e0..]);
        assert_eq!(refused(&doubled).record, k as u64 + 1);
    }
    // A cut inside the last record is a visible truncation, not a shorter session.
    let fault = refused(&bytes[..bytes.len() - 5]);
    assert_eq!(fault.record, spans.len() as u64 - 1);
    assert!(fault.reason.contains("truncated"), "{fault:?}");
}

struct FailsAfter(usize);

impl std::io::Write for FailsAfter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > self.0 {
            return Err(std::io::Error::other("disk full"));
        }
        self.0 -= buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// REQ: OA-REG-078
#[test]
fn a_full_or_failing_log_is_counted_and_applies_nothing() {
    let mut full = LoggedSession::new(runtime(), Vec::new(), 2, 1 << 20).unwrap();
    full.apply(&start()).unwrap();
    full.apply(&confirm()).unwrap();
    let next = batch(3 * SECOND, vec![pos(3 * SECOND, 5, 0xabc101, -869976000)]);
    assert_eq!(full.apply(&next).err(), Some(LogWriteError::Full));
    assert_eq!(full.log().failures(), 1);
    // The refused input was never applied, and the closed log takes no later one.
    assert_eq!(full.apply(&next).err(), Some(LogWriteError::Closed));
    assert_eq!(full.log().failures(), 2);
    assert_eq!(full.log().records(), 2);

    let mut failing = LoggedSession::new(runtime(), FailsAfter(40 + 400), 100, 1 << 20).unwrap();
    let error = failing.apply(&start()).err().expect("sink failure");
    assert!(matches!(error, LogWriteError::Sink(_)), "{error:?}");
    assert_eq!(failing.log().failures(), 1);
    assert_eq!(failing.apply(&confirm()).err(), Some(LogWriteError::Closed));
}

fn flight_operations() -> Vec<oa_regional_session::FlightOperation> {
    use oa_flight::FlightKey;
    use oa_regional_session::{FlightOperation, HandoffOperation};
    let key = FlightKey {
        gufi: 7,
        callsign: *b"ABC101\0\0",
        dep: [1; 12],
        arr: [2; 12],
        kind: 1,
    };
    let ops = [
        FlightOperation::SetPlan {
            plan_id: [3; 12],
            status: 2,
        },
        FlightOperation::Depart,
        FlightOperation::Complete,
        FlightOperation::Cancel,
        FlightOperation::Drop,
        FlightOperation::SetPlanByKey {
            key,
            plan_id: [4; 12],
            status: 1,
        },
        FlightOperation::CancelPlanByKey {
            key,
            plan_id: [5; 12],
        },
        FlightOperation::AssignAltitude { altitude_ft: -500 },
        FlightOperation::ClearAssignedAltitude,
        FlightOperation::SetInterimAltitude {
            altitude_ft: Some(9000),
        },
        FlightOperation::SetInterimAltitude { altitude_ft: None },
        FlightOperation::SetOwner {
            unit: *b"SECTOR1\0",
        },
        FlightOperation::SetOwnerParts {
            unit_code: *b"ZAU\0",
            sector_code: *b"12\0\0",
        },
        FlightOperation::SetOwnerByKey {
            key,
            unit: *b"SECTOR2\0",
        },
        FlightOperation::SetAddress,
        FlightOperation::SetDoubt { mask: 5 },
        FlightOperation::DoubtByKey {
            key,
            mask: 32,
            stands: false,
        },
        FlightOperation::SetIdentity {
            callsign: *b"N123AB\0\0",
            departure: [6; 12],
            arrival: [7; 12],
        },
        FlightOperation::Handoff {
            operation: HandoffOperation::Retract,
            unit: *b"SECTOR3\0",
        },
        FlightOperation::HandoffByKey {
            key,
            operation: HandoffOperation::Fail,
            from_unit: [8; 8],
            to_unit: [9; 8],
        },
    ];
    ops.to_vec()
}

fn other_kinds() -> Vec<oa_regional_session::EventKind> {
    use oa_regional_session::{EventKind, PositionAccuracy, RouteFixInput};
    let mut kinds: Vec<EventKind> = Vec::new();

    let mut fixes = [RouteFixInput {
        name: [0; 8],
        region: [0; 4],
        latitude_e7: 0,
        longitude_e7: 0,
    }; 16];
    for (i, fix) in fixes.iter_mut().enumerate() {
        *fix = RouteFixInput {
            name: [i as u8; 8],
            region: [1; 4],
            latitude_e7: -(i as i32),
            longitude_e7: 3 * i as i32,
        };
    }
    kinds.extend([
        EventKind::Position {
            latitude_e7: 410000000,
            longitude_e7: -870000000,
            altitude_ft: Some(10000),
            east_mmps: -5,
            north_mmps: 6,
            vertical_rate_fpm: None,
            track_callsign: Some(*b"ABC101\0\0"),
            accuracy: PositionAccuracy {
                pos_sigma_mm: 9000,
                vel_sigma_mmps: 1,
                vel_lag_ms: 2,
                has_velocity: true,
                low_quality: true,
                kind: oa_track::source_contract::ReportKind::Direct,
            },
            squawk: Some(0o7700),
        },
        EventKind::Ground,
        EventKind::GroundUnknown,
        EventKind::Operator(oa_regional_session::input::OperatorCommand {
            plan_id: [1; 12],
            target_generation: 4,
            view_sequence: 5,
            actor_unit: 6,
            intent: oa_display::interaction::Intent::OfferHandoff(3),
        }),
        EventKind::Route {
            plan_id: [1; 12],
            meter_fix: [2; 8],
            fix_count: 16,
            fixes,
        },
        EventKind::FiledRoute {
            plan_id: [1; 12],
            meter_fix: [2; 8],
            text: oa_regional_session::RouteTextRef { at: 0, len: 7 },
            requested_altitude_ft: 35_000,
        },
        EventKind::ActiveCursor {
            plan_id: [1; 12],
            route_payload_sha256: [9; 32],
            fix: oa_regional_session::RouteTextRef { at: 7, len: 3 },
        },
        EventKind::FeedState {
            available: false,
            reason: 3,
        },
    ]);
    kinds
}

// REQ: OA-REG-076
#[test]
fn every_event_form_round_trips_through_the_log() {
    use oa_regional_session::{EventKind, Identity, SourceKind};
    let mut kinds: Vec<EventKind> = flight_operations()
        .into_iter()
        .map(EventKind::Flight)
        .collect();
    kinds.extend(other_kinds());
    let events: Vec<NormalizedEvent> = kinds
        .into_iter()
        .enumerate()
        .map(|(i, kind)| NormalizedEvent {
            input_receipt_ns: SECOND,
            receipt_ns: 2 * SECOND,
            source_ns: SECOND - 1,
            sequence: i as u64,
            source_message_id: (i % 2 == 0).then_some(i as u64 + 100),
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: u128::MAX - i as u128,
                aircraft_address: 0xabc101,
            },
            centre: *b"ZAU1",
            kind,
        })
        .collect();
    // The filed route's text, then the cursor's fix, in the batch's one store.
    let mut route_text = oa_regional_session::RouteTexts::new();
    route_text.push(b"xxxxxxx").unwrap();
    route_text.push(b"yyy").unwrap();
    let input = LogInput::Step {
        batch: ReceiptBatch {
            route_text,
            receipt_ns: 2 * SECOND,
            source_clock_regressions: 3,
            events,
        },
        stamp: Stamp {
            wall_ms: -5,
            monotonic_ns: 77,
        },
    };
    let adaptation = [7u8; 32];
    let mut log = InputLogWriter::new(Vec::new(), adaptation, 10, 1 << 20).unwrap();
    log.append(&input).unwrap();
    let bytes = log.into_inner();
    let mut reader = LogReader::new(&bytes, &adaptation).unwrap();
    assert_eq!(reader.next_record().unwrap(), Some((0, input)));
    assert_eq!(reader.next_record().unwrap(), None);
}

// REQ: OA-REG-077
#[test]
fn the_committed_real_excerpt_rebuilds_identically_from_its_log() {
    use oa_regional_session::recordings_cli::convert_recorded_hour_window_scoped;
    use oa_regional_session::recordings_reader::{RecordingInput, RecordingSource};
    use std::collections::BTreeMap;
    const FROM_NS: i64 = 1_794_690_000 * SECOND;
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    let dir = std::env::temp_dir().join(format!("oa-input-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sfdps = dir.join("status.oaf");
    let mut status = vec![0; oa_feed::HEADER_LEN + oa_feed::TRAILER_LEN + 16];
    let len = oa_feed::encode_frame(
        &mut status,
        oa_feed::Kind::Status as u8,
        0,
        0,
        FROM_NS,
        FROM_NS / 1_000_000,
        b"synthetic status",
    )
    .unwrap();
    status.truncate(len);
    std::fs::write(&sfdps, status).unwrap();
    let converted = convert_recorded_hour_window_scoped(
        &[
            RecordingInput {
                source: RecordingSource::Adsb,
                path,
            },
            RecordingInput {
                source: RecordingSource::Sfdps,
                path: sfdps,
            },
        ],
        *b"ZAU1",
        (FROM_NS, FROM_NS + 300 * SECOND),
        None,
    )
    .expect("the committed excerpt converts");
    let _ = std::fs::remove_dir_all(&dir);
    let mut by_second: BTreeMap<i64, Vec<NormalizedEvent>> = BTreeMap::new();
    for line in converted.normalized_tsv.lines().skip(1) {
        let event = parse_event_line(line).unwrap();
        by_second.entry(event.receipt_ns).or_default().push(event);
    }
    let fresh = || {
        let model = synthetic_model().unwrap();
        let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
        regional_new_with_profile(
            model,
            oa_sha256::sha256(&bytes),
            *b"ZAU1",
            config(),
            RegionalRunProfile::recorded_peak_rendered(),
        )
        .unwrap()
    };
    let mut session = LoggedSession::new(fresh(), Vec::new(), 100_000, 1 << 30).unwrap();
    let mut live = Vec::new();
    for (receipt_ns, events) in by_second {
        let applied = session.apply(&batch(receipt_ns, events)).unwrap();
        live.push(applied.evidence);
    }
    let frames = live
        .iter()
        .filter(|e| matches!(e, Evidence::Frame { .. }))
        .count();
    assert!(frames >= 290, "{frames} frames");
    let bytes = session.into_log().into_inner();
    let replayed = replay_log(&mut fresh(), &bytes).expect("the excerpt log verifies");
    assert_eq!(replayed, live);
}

const ENTRY_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n";

fn audit_dir(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "oa-input-log-stamp-{tag}-{}-{serial}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A live session with an entry audit chain and dispatched controller entries: the evidence
/// (the chain start first) and the log bytes.
fn audited_live_session() -> (Vec<Evidence>, Vec<u8>) {
    let dir = audit_dir("live");
    let mut session = LoggedSession::new(runtime(), Vec::new(), 10_000, 64 << 20).unwrap();
    *session.side_mut() = InputSide::in_dir(&dir);
    let setup = session
        .apply(&LogInput::SetAudit {
            registry: ENTRY_REGISTRY.to_vec(),
        })
        .unwrap();
    let mut evidence = vec![setup.evidence];
    evidence.extend(drive(&mut session));
    let _ = std::fs::remove_dir_all(&dir);
    (evidence, session.into_log().into_inner())
}

fn replay_audited(bytes: &[u8], tag: &str) -> Result<Vec<Evidence>, LogFault> {
    let dir = audit_dir(tag);
    let mut side = InputSide::in_dir(&dir);
    let result = replay_log_with(&mut runtime(), &mut side, bytes);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn has_entry(input: &LogInput) -> bool {
    matches!(input, LogInput::Step { batch, .. }
        if batch.events.iter().any(|e| matches!(e.kind, oa_regional_session::EventKind::Operator(_))))
}

/// The log again with each cutoff that holds a controller entry restamped and the chain
/// recomputed, so only the evidence can tell.
fn restamped(bytes: &[u8]) -> Vec<u8> {
    let adaptation = regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(bytes, &adaptation).unwrap();
    let mut writer = InputLogWriter::new(Vec::new(), adaptation, 10_000, 64 << 20).unwrap();
    while let Some((_, mut input)) = reader.next_record().unwrap() {
        if let (true, LogInput::Step { stamp, .. }) = (has_entry(&input), &mut input) {
            stamp.wall_ms += 1;
        }
        writer.append(&input).unwrap();
    }
    writer.into_inner()
}

// REQ: OA-REG-077
#[test]
fn a_session_with_an_entry_audit_chain_and_dispatched_entries_replays_identically() {
    let (live, bytes) = audited_live_session();
    let entry_digests: Vec<[u8; 32]> = live
        .iter()
        .filter_map(|e| match e {
            Evidence::Frame { entry, .. } => Some(*entry),
            _ => None,
        })
        .collect();
    assert!(
        entry_digests.iter().any(|d| *d != [0; 32]),
        "the entries reached the chain"
    );
    assert_eq!(replay_audited(&bytes, "first").unwrap(), live);
    // Later, at another wall time: the replay reads no clock, so the evidence is the same bytes.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let again = replay_audited(&bytes, "second").unwrap();
    let lines = |rows: &[Evidence]| {
        rows.iter()
            .map(Evidence::line)
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(lines(&again), lines(&live));
}

// REQ: OA-REG-076
#[test]
fn a_changed_stamp_is_refused_at_its_record() {
    let (live, bytes) = audited_live_session();
    let adaptation = regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(&bytes, &adaptation).unwrap();
    let mut at = None;
    while let Some((sequence, input)) = reader.next_record().unwrap() {
        if at.is_none() && has_entry(&input) {
            at = Some(usize::try_from(sequence).unwrap());
        }
    }
    let at = at.expect("a logged cutoff holds an entry");
    // Edited in place, the chain refuses the record.
    let spans = spans(&bytes);
    let mut flipped = bytes.clone();
    let end = spans[at].1;
    flipped[end - 64 - 1] ^= 0x01; // the last body byte: the stamp's monotonic count
    let fault = refused(&flipped);
    assert_eq!(fault.record, at as u64, "{fault:?}");
    assert!(fault.reason.contains("digest"), "{fault:?}");
    // Rewritten with the chain recomputed, the entry digest in the evidence moves at that record.
    let rewritten = replay_audited(&restamped(&bytes), "restamped").unwrap();
    assert_eq!(rewritten.len(), live.len());
    let first = rewritten.iter().zip(&live).position(|(a, b)| a != b);
    assert_eq!(first, Some(at));
}

// REQ: OA-REG-076
#[test]
fn the_first_log_format_is_refused_by_name() {
    let (_, mut bytes, _) = live_session();
    bytes[7] = b'1';
    let fault = refused(&bytes);
    assert_eq!(fault.record, 0);
    assert!(fault.reason.contains("OAINLOG1"), "{fault:?}");
}

// The evidence takes the pixel digest from the scope's own frame digest. That is only the hash of
// the pixels if nothing draws on the scope after the frame digest is set: compared here after the
// whole cutoff, on frames that carry the flight list, with the log-stopped strip drawn.
// REQ: OA-REG-077
#[test]
fn the_scope_frame_digest_is_the_pixel_hash_after_the_whole_cutoff_with_flights_and_the_strip() {
    use oa_regional_session::runtime::{regional_pixels, regional_set_log_stopped, regional_step};
    let third = batch(
        3 * SECOND,
        vec![
            pos(3 * SECOND, 5, 0xabc101, -869976000),
            pos(3 * SECOND, 6, 0xabc102, -869924000),
        ],
    );
    let mut runtime = runtime();
    for (index, input) in [start(), confirm(), third].into_iter().enumerate() {
        let LogInput::Step { batch, .. } = input else {
            continue;
        };
        if index > 0 {
            regional_set_log_stopped(&mut runtime, Some(index as u64));
        }
        let frame = regional_step(&mut runtime, &batch).unwrap();
        assert!(
            !frame.flight_data.is_empty(),
            "frame {index} carries no flight list"
        );
        assert!(frame.surveillance.raster_rendered);
        assert_eq!(
            oa_sha256::sha256(regional_pixels(&runtime).unwrap()),
            frame.surveillance.frame_sha256,
            "frame {index}"
        );
    }
}

/// A live session that defers the record of each controller entry: the entry waits at its step
/// and is committed by the input after it. Returns the evidence and the log bytes, and leaves the
/// chain in `dir`.
fn deferred_live_session(dir: &std::path::Path) -> (Vec<Evidence>, Vec<u8>) {
    let mut session = LoggedSession::new(runtime(), Vec::new(), 10_000, 64 << 20).unwrap();
    *session.side_mut() = InputSide::in_dir(dir);
    let mut out = Vec::new();
    let mut run = |session: &mut LoggedSession<Vec<u8>>, input: LogInput| {
        let applied = session.apply(&input).expect("log accepts the input");
        out.push(applied.evidence.clone());
        applied
    };
    run(
        &mut session,
        LogInput::SetAudit {
            registry: ENTRY_REGISTRY.to_vec(),
        },
    );
    run(&mut session, LogInput::DeferEntries);
    run(&mut session, start());
    let frame = run(&mut session, confirm()).frame.expect("confirmed frame");
    let view = *frame
        .controller_views
        .iter()
        .find(|view| view.address == 0xabc101)
        .unwrap();
    run(
        &mut session,
        LogInput::Select {
            address: 0xabc101,
            generation: view.generation,
            identity: Some(view.identity),
        },
    );
    let waiting = run(
        &mut session,
        batch(
            3 * SECOND,
            vec![
                pos(3 * SECOND, 5, 0xabc101, -869976000),
                command(3 * SECOND, 10, view.generation, frame.sequence, 1),
            ],
        ),
    )
    .frame
    .expect("entry frame");
    let dispatch = waiting.controller_dispatches.last().expect("a dispatch");
    assert_eq!(dispatch.pending_ticket, Some(1));
    assert_eq!(dispatch.result, "RECORDING, NOT YET ACCEPTED");
    let flushed = run(
        &mut session,
        LogInput::ChainFlush {
            records: 1,
            lost: 0,
        },
    );
    assert!(
        matches!(&flushed.evidence, Evidence::Done(text) if text.contains("chain flushed 1")),
        "{:?}",
        flushed.evidence
    );
    let committed = run(&mut session, LogInput::EntryApply { ticket: 1 });
    assert!(
        matches!(&committed.evidence, Evidence::Done(text) if text.contains("ACCEPTED")),
        "{:?}",
        committed.evidence
    );
    // A second entry from another actor, refused by the flight data, waits and is refused in turn.
    let second = run(
        &mut session,
        batch(
            4 * SECOND,
            vec![
                pos(4 * SECOND, 6, 0xabc101, -869964000),
                command(4 * SECOND, 11, view.generation, waiting.sequence, 2),
            ],
        ),
    )
    .frame
    .expect("second entry frame");
    // Refused by the flight data, its refusal is a record of the engine's own: queued and flushed.
    assert_eq!(
        second.controller_dispatches.last().unwrap().pending_ticket,
        None
    );
    run(
        &mut session,
        LogInput::ChainFlush {
            records: 1,
            lost: 0,
        },
    );
    (out, session.into_log().into_inner())
}

// REQ: OA-REG-116
#[test]
fn a_deferred_entry_replays_from_its_log_to_the_same_evidence_and_chain() {
    let live_dir = audit_dir("deferred-live");
    let (live, bytes) = deferred_live_session(&live_dir);
    let replay_dir = audit_dir("deferred-replay");
    let mut side = InputSide::in_dir(&replay_dir);
    let replayed = replay_log_with(&mut runtime(), &mut side, &bytes).expect("replay");
    assert_eq!(replayed, live, "the evidence of every record");
    let chain = |dir: &std::path::Path| std::fs::read(dir.join("entry.audit")).unwrap();
    let live_chain = chain(&live_dir);
    assert!(!live_chain.is_empty());
    assert_eq!(chain(&replay_dir), live_chain, "the chain, byte for byte");
    let _ = std::fs::remove_dir_all(live_dir);
    let _ = std::fs::remove_dir_all(replay_dir);
}

// Derivation: the live session's entry chain is in a directory that does not exist, so the
// entry's record (and its refusal's record) cannot be written: the entry is refused, the step and
// the session go on. The replay writes its own chain in a directory that exists, so it records the
// entry and accepts it; it finishes without a fault and differs from the live evidence from that
// frame on (the entry's frame and the one after it), which is how a disk failure shows in a replay.
// REQ: OA-REG-077, OA-AUDIT-018
#[test]
fn a_replay_of_a_session_whose_chain_could_not_be_written_finishes_and_differs_at_the_entry() {
    let dir = audit_dir("broken-live");
    let mut session = LoggedSession::new(runtime(), Vec::new(), 10_000, 64 << 20).unwrap();
    let mut side = InputSide::in_dir(&dir);
    side.entry_audit_path = Some(dir.join("missing-directory").join("entry.audit"));
    *session.side_mut() = side;
    let mut live = vec![
        session
            .apply(&LogInput::SetAudit {
                registry: ENTRY_REGISTRY.to_vec(),
            })
            .unwrap()
            .evidence,
    ];
    live.push(session.apply(&start()).unwrap().evidence);
    let confirmed = session.apply(&confirm()).unwrap();
    live.push(confirmed.evidence.clone());
    let frame = confirmed.frame.expect("confirmed frame");
    let view = *frame
        .controller_views
        .iter()
        .find(|view| view.address == 0xabc101)
        .unwrap();
    let entry = session
        .apply(&batch(
            3 * SECOND,
            vec![
                pos(3 * SECOND, 5, 0xabc101, -869976000),
                command(3 * SECOND, 10, view.generation, frame.sequence, 1),
            ],
        ))
        .unwrap();
    assert_eq!(
        entry
            .frame
            .as_ref()
            .expect("entry frame")
            .controller_outcome,
        oa_display::interaction::CommandOutcome::Refused,
        "no record, no entry"
    );
    live.push(entry.evidence);
    let after = session
        .apply(&batch(
            4 * SECOND,
            vec![pos(4 * SECOND, 6, 0xabc101, -869964000)],
        ))
        .unwrap();
    assert!(after.frame.is_some(), "the session goes on");
    live.push(after.evidence);
    let bytes = session.into_log().into_inner();
    let _ = std::fs::remove_dir_all(&dir);

    let replayed = replay_audited(&bytes, "broken-replay").expect("the replay finishes");
    assert_eq!(replayed.len(), live.len());
    let differing: Vec<usize> = (0..live.len())
        .filter(|i| live[*i] != replayed[*i])
        .collect();
    assert_eq!(
        differing,
        [3, 4],
        "the frames before the entry match, the entry's and the next differ"
    );
}
