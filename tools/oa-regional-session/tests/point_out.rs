//! Point-out between positions through the controller bridge: the commands, every refusal in
//! its words, the time limit to the second, the audit chain and the replay.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::runtime::{regional_new, regional_step, RegionalFrame, RegionalRuntime};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{parse_event_line, ReceiptBatch};

const SECOND: i64 = 1_000_000_000;
const FLIGHT: u128 = 0x1234;
const ADDRESS: u32 = 0xabc101;
const PLAN: &str = "PLAN00000001";
const CALLSIGN: &str = "N123AB";

fn row(
    receipt: i64,
    source: i64,
    sequence: u64,
    body: &str,
) -> oa_regional_session::NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{receipt}\t{source}\t{sequence}\tFLIGHT\t{FLIGHT:032X}\t{ADDRESS:06X}\tZAU1\t{body}"
    ))
    .expect("valid test event")
}

fn position(receipt: i64, sequence: u64) -> oa_regional_session::NormalizedEvent {
    parse_event_line(&format!("v1\t{receipt}\t{receipt}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{ADDRESS:06X}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{CALLSIGN}"))
        .expect("valid position")
}

fn runtime() -> RegionalRuntime {
    let model = synthetic_model().expect("synthetic model");
    let bytes = oa_airspace::core::snapshot::encode(&model).expect("snapshot bytes");
    regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -870000000,
            range_nm: 180.0,
        },
    )
    .expect("runtime")
}

fn ready(with_owner: bool) -> (RegionalRuntime, RegionalFrame) {
    let mut engine = runtime();
    // Most tests here are about a point-out's effects, not its records; `audited` adds a chain.
    oa_regional_session::runtime::regional_allow_unaudited_entries_for_test(&mut engine);
    let mut events = vec![position(SECOND, 1)];
    let mut seq = 1;
    for body in [
        format!("FLIGHT\tPLAN\t{PLAN}\t2"),
        "FLIGHT\tADDRESS".into(),
        "FLIGHT\tASSIGNED\t12000".into(),
    ] {
        events.push(row(SECOND, SECOND, seq, &body));
        seq += 1;
    }
    if with_owner {
        events.push(row(SECOND, SECOND, seq, "FLIGHT\tOWNER\tSECTOR1"));
    }
    regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: SECOND,
            source_clock_regressions: 0,
            events,
        },
    )
    .expect("seed frame");
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 2 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                position(2 * SECOND, 4),
                row(
                    2 * SECOND,
                    2 * SECOND,
                    4,
                    &format!("FLIGHT\tIDENTITY_PARTIAL\t{CALLSIGN}\t-\t-"),
                ),
            ],
        },
    )
    .expect("confirmed frame");
    assert_eq!(frame.surveillance.tracks.len(), 1);
    assert!(
        frame
            .flights
            .first()
            .is_some_and(|flight| flight.view.is_some()),
        "command fixture lacks a current full-key flight view: report={:?}, flights={:?}",
        frame.flight_report,
        frame.flights
    );
    (engine, frame)
}

fn command(
    frame: &RegionalFrame,
    receipt: i64,
    seq: u64,
    actor: u32,
    operation: &str,
    value: Option<&str>,
) -> oa_regional_session::NormalizedEvent {
    command_at(frame, receipt, receipt, seq, actor, operation, value)
}

fn command_at(
    frame: &RegionalFrame,
    receipt: i64,
    source: i64,
    seq: u64,
    actor: u32,
    operation: &str,
    value: Option<&str>,
) -> oa_regional_session::NormalizedEvent {
    let target = frame.controller_views.first().expect("target view");
    let mut body = format!(
        "COMMAND\t{}\t{}\t{}\t{}\t{operation}",
        PLAN, target.generation, frame.sequence, actor
    );
    if let Some(value) = value {
        body.push('\t');
        body.push_str(value);
    }
    row(receipt, source, seq, &body)
}

fn step(
    engine: &mut RegionalRuntime,
    event: oa_regional_session::NormalizedEvent,
) -> RegionalFrame {
    let receipt_ns = event.receipt_ns;
    let position_sequence = u64::try_from(receipt_ns / SECOND)
        .expect("positive fixture receipt")
        .checked_add(2)
        .expect("bounded fixture sequence");
    regional_step(
        engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events: vec![position(receipt_ns, position_sequence), event],
        },
    )
    .expect("command frame")
}

fn owner(frame: &RegionalFrame) -> [u8; 8] {
    frame
        .flights
        .first()
        .and_then(|row| row.view.as_deref().copied())
        .expect("flight view")
        .owner_unit
}

// ---- Point-out between positions (OA-FLT-068) ----

use oa_regional_session::alert_control::AlertControlAudit;
use oa_regional_session::runtime::{
    regional_entry_checkpoint, regional_pointouts, regional_set_entry_audit,
};

fn audit_for(dir_name: &str) -> (AlertControlAudit, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "oa-regional-entry-audit-{dir_name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("create synthetic output directory");
    let audit = AlertControlAudit {
        audit_log: dir.join("entry-audit.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: oa_regional_session::entry_audit::local_unit_registry().expect("registry"),
    };
    (audit, dir)
}

fn audited(name: &str) -> (RegionalRuntime, RegionalFrame, std::path::PathBuf) {
    let (mut engine, frame) = ready(true);
    let (audit, dir) = audit_for(name);
    regional_set_entry_audit(&mut engine, audit);
    (engine, frame, dir)
}

fn chain(engine: &RegionalRuntime, dir: &std::path::Path) -> Vec<oa_audit_core::Record> {
    let mut out = Vec::new();
    oa_audit_log::shell::read_records(
        &dir.join("entry-audit.log"),
        regional_entry_checkpoint(engine).expect("entry chain"),
        &mut |record| out.push(record),
    )
    .expect("the entry chain verifies up to the session checkpoint");
    out
}

fn details(record: &oa_audit_core::Record) -> String {
    String::from_utf8_lossy(&record.event.details[..usize::from(record.event.details_len)])
        .into_owned()
}

fn view_of(frame: &RegionalFrame) -> oa_regional_session::flight::SharedFlightView {
    frame
        .flights
        .first()
        .and_then(|row| row.view.as_deref().copied())
        .expect("flight view")
}

fn result_of(frame: &RegionalFrame) -> String {
    frame
        .controller_dispatches
        .last()
        .expect("a dispatch")
        .result
        .clone()
}

/// Position-only frames for the seconds `from..to`, so the track stays fresh between entries.
fn tick(engine: &mut RegionalRuntime, from: i64, to: i64) -> RegionalFrame {
    let mut last = None;
    for second in from..to {
        let receipt_ns = second * SECOND;
        let sequence = u64::try_from(second).unwrap() + 2;
        last = Some(
            regional_step(
                engine,
                &ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns,
                    source_clock_regressions: 0,
                    events: vec![position(receipt_ns, sequence)],
                },
            )
            .expect("tick frame"),
        );
    }
    last.expect("at least one tick")
}

/// An entry at `second`, with its sequence the second plus 100 so sequences always increase.
fn enter(
    engine: &mut RegionalRuntime,
    frame: &RegionalFrame,
    second: i64,
    actor: u32,
    operation: &str,
    value: Option<&str>,
) -> RegionalFrame {
    let seq = u64::try_from(second).unwrap() + 100;
    step(
        engine,
        command(frame, second * SECOND, seq, actor, operation, value),
    )
}

const OPEN_AT: i64 = 3;

fn pointouts(engine: &RegionalRuntime) -> Vec<oa_flight::PointOut> {
    oa_flight::po_open(regional_pointouts(engine))
        .copied()
        .collect()
}

// REQ: OA-UI-028, OA-FLT-068
#[test]
fn a_request_opens_a_point_out_and_changes_nothing_of_the_flight() {
    let (mut engine, frame) = ready(true);
    let before = view_of(&frame);
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    let dispatch = frame.controller_dispatches.last().unwrap();
    assert_eq!(dispatch.preview, "N123AB PO -> SECTOR2");
    let open = pointouts(&engine);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].from, *b"SECTOR1\0");
    assert_eq!(open[0].to, *b"SECTOR2\0");
    assert_eq!(open[0].requested_ms, OPEN_AT * 1_000);
    assert_eq!(open[0].subject.address, ADDRESS);
    assert_eq!(open[0].subject.gufi, FLIGHT);
    // The owner, the handoff and every stamp are what they were.
    assert_eq!(view_of(&frame), before);
    assert_eq!(owner(&frame), *b"SECTOR1\0");
    assert_eq!(view_of(&frame).handoff_state, oa_flight::HO_NONE);
}

// REQ: OA-UI-028, OA-FLT-068
#[test]
fn approve_refuse_and_cancel_each_end_the_point_out_with_their_own_preview() {
    for (actor, op, value, preview) in [
        (2, "PO_APPROVE", "2", "N123AB PO APPROVE FROM SECTOR1"),
        (2, "PO_REFUSE", "2", "N123AB PO REFUSE FROM SECTOR1"),
        (1, "PO_CANCEL", "2", "N123AB PO CANCEL -> SECTOR2"),
    ] {
        let (mut engine, frame) = ready(true);
        let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
        let frame = enter(&mut engine, &frame, 4, actor, op, Some(value));
        assert_eq!(result_of(&frame), "ACCEPTED", "{op}");
        assert_eq!(frame.controller_dispatches.last().unwrap().preview, preview);
        assert!(pointouts(&engine).is_empty(), "{op}");
        assert_eq!(owner(&frame), *b"SECTOR1\0");
        // The pair is free again.
        let frame = enter(&mut engine, &frame, 5, 1, "PO_REQUEST", Some("2"));
        assert_eq!(result_of(&frame), "ACCEPTED", "{op} again");
        assert_eq!(pointouts(&engine).len(), 1);
    }
}

// REQ: OA-UI-028, OA-FLT-068
#[test]
fn every_refusal_says_why_in_exact_words_and_leaves_the_book_alone() {
    let (mut engine, mut frame) = ready(true);
    let run = |engine: &mut RegionalRuntime,
               frame: &mut RegionalFrame,
               second: i64,
               actor: u32,
               op: &str,
               value: &str| {
        *frame = enter(engine, frame, second, actor, op, Some(value));
        result_of(frame)
    };
    // Nothing is open: no answer, no cancel.
    let none = "REFUSED: NO POINT-OUT FOR THIS FLIGHT AND POSITION";
    assert_eq!(run(&mut engine, &mut frame, 3, 2, "PO_APPROVE", "2"), none);
    assert_eq!(run(&mut engine, &mut frame, 4, 2, "PO_REFUSE", "2"), none);
    assert_eq!(run(&mut engine, &mut frame, 5, 1, "PO_CANCEL", "2"), none);
    // Only the owner asks, and not itself, and only of a position there is.
    let authority = "REFUSED: OPERATOR UNIT HAS NO AUTHORITY FOR THIS REQUEST";
    assert_eq!(
        run(&mut engine, &mut frame, 6, 2, "PO_REQUEST", "1"),
        authority
    );
    assert_eq!(
        run(&mut engine, &mut frame, 7, 1, "PO_REQUEST", "1"),
        "REFUSED: INVALID POINT-OUT POSITION"
    );
    assert_eq!(
        run(&mut engine, &mut frame, 8, 1, "PO_REQUEST", "3"),
        "REFUSED: UNKNOWN LOCAL CONTROLLER UNIT"
    );
    assert!(pointouts(&engine).is_empty());
    // An open one: not asked twice, not answered by the one that asked or by a unit naming
    // another, not cancelled by the position asked.
    assert_eq!(
        run(&mut engine, &mut frame, 9, 1, "PO_REQUEST", "2"),
        "ACCEPTED"
    );
    assert_eq!(
        run(&mut engine, &mut frame, 10, 1, "PO_REQUEST", "2"),
        "REFUSED: POINT-OUT ALREADY OPEN TO THAT POSITION"
    );
    assert_eq!(run(&mut engine, &mut frame, 11, 1, "PO_APPROVE", "1"), none);
    assert_eq!(
        run(&mut engine, &mut frame, 12, 2, "PO_APPROVE", "1"),
        authority
    );
    assert_eq!(
        run(&mut engine, &mut frame, 13, 2, "PO_REFUSE", "1"),
        authority
    );
    assert_eq!(run(&mut engine, &mut frame, 14, 2, "PO_CANCEL", "2"), none);
    assert_eq!(run(&mut engine, &mut frame, 15, 1, "PO_CANCEL", "1"), none);
    assert_eq!(pointouts(&engine).len(), 1, "every refusal left it open");
    assert_eq!(pointouts(&engine)[0].requested_ms, 9_000);
}

// REQ: OA-FLT-069
#[test]
fn the_point_out_ends_at_exactly_its_time_limit() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let run = |answer_at: i64| {
        let (mut engine, frame) = ready(true);
        let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
        assert_eq!(result_of(&frame), "ACCEPTED");
        let frame = tick(&mut engine, OPEN_AT + 1, answer_at);
        let frame = enter(&mut engine, &frame, answer_at, 2, "PO_APPROVE", Some("2"));
        (result_of(&frame), pointouts(&engine).len())
    };
    // One second before the limit it can be approved; at the limit it is gone.
    assert_eq!(run(OPEN_AT + limit - 1), ("ACCEPTED".to_string(), 0));
    assert_eq!(
        run(OPEN_AT + limit),
        (
            "REFUSED: NO POINT-OUT FOR THIS FLIGHT AND POSITION".to_string(),
            0
        )
    );
}

// REQ: OA-FLT-069, OA-UI-026
#[test]
fn an_unanswered_point_out_expires_on_the_chain_at_the_limit_and_not_before() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let (mut engine, frame, dir) = audited("expiry");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    tick(&mut engine, OPEN_AT + 1, OPEN_AT + limit);
    assert_eq!(pointouts(&engine).len(), 1, "one second before the limit");
    assert_eq!(chain(&engine, &dir).len(), 1);
    tick(&mut engine, OPEN_AT + limit, OPEN_AT + limit + 1);
    assert!(pointouts(&engine).is_empty(), "at the limit");
    let records = chain(&engine, &dir);
    assert_eq!(records.len(), 2);
    let texts: Vec<String> = records.iter().map(details).collect();
    assert!(
        texts[0].contains("intent\tRequestPointOut(2)\n"),
        "{}",
        texts[0]
    );
    assert!(texts[0].contains("result\tACCEPTED\n"));
    assert!(
        texts[1].contains("intent\tRequestPointOut(2)\n"),
        "{}",
        texts[1]
    );
    assert!(texts[1].contains("result\tEXPIRED\n"), "{}", texts[1]);
    assert!(texts[1].contains("unit\t1\n"));
    assert!(texts[1].contains(&format!("address\t{ADDRESS:06X}\n")));
    assert_eq!(
        records[1].event.time_ns,
        u64::try_from((OPEN_AT + limit) * SECOND).unwrap()
    );
    // It is not expired twice.
    tick(&mut engine, OPEN_AT + limit + 1, OPEN_AT + limit + 5);
    assert_eq!(chain(&engine, &dir).len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-UI-026, OA-FLT-068
#[test]
fn every_transition_and_refusal_is_on_the_chain_before_it_takes_effect() {
    let (mut engine, mut frame, dir) = audited("transitions");
    let script = [
        (3, 1, "PO_REQUEST", "2", "RequestPointOut(2)", "ACCEPTED"),
        (
            4,
            1,
            "PO_REQUEST",
            "2",
            "RequestPointOut(2)",
            "REFUSED: POINT-OUT ALREADY OPEN TO THAT POSITION",
        ),
        (5, 2, "PO_REFUSE", "2", "RefusePointOut(2)", "ACCEPTED"),
        (6, 1, "PO_REQUEST", "2", "RequestPointOut(2)", "ACCEPTED"),
        (7, 2, "PO_APPROVE", "2", "ApprovePointOut(2)", "ACCEPTED"),
        (8, 1, "PO_REQUEST", "2", "RequestPointOut(2)", "ACCEPTED"),
        (9, 1, "PO_CANCEL", "2", "CancelPointOut(2)", "ACCEPTED"),
    ];
    for (second, actor, op, value, intent, result) in script {
        frame = enter(&mut engine, &frame, second, actor, op, Some(value));
        let dispatch = frame.controller_dispatches.last().unwrap();
        // An accepted entry names its record; a refusal is recorded after it is refused.
        assert_eq!(
            dispatch.audit_sequence.is_some(),
            result == "ACCEPTED",
            "{op} at {second}"
        );
        let _ = intent;
    }
    let texts: Vec<String> = chain(&engine, &dir).iter().map(details).collect();
    assert_eq!(texts.len(), script.len());
    for (text, (_, actor, _, _, intent, result)) in texts.iter().zip(script) {
        assert!(text.contains(&format!("intent\t{intent}\n")), "{text}");
        assert!(text.contains(&format!("unit\t{actor}\n")), "{text}");
        assert!(text.contains(&format!("result\t{result}\n")), "{text}");
    }
    // The request records what it makes, the answer what it replaces.
    assert!(
        texts[0].contains("prior\tNONE\nnew\tUNIT 2\n"),
        "{}",
        texts[0]
    );
    assert!(
        texts[4].contains("prior\tUNIT 1\nnew\tNONE\n"),
        "{}",
        texts[4]
    );
    assert!(
        texts[6].contains("prior\tUNIT 2\nnew\tNONE\n"),
        "{}",
        texts[6]
    );
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-UI-026
#[test]
fn a_chain_that_cannot_be_appended_to_opens_no_point_out() {
    let (mut engine, frame) = ready(true);
    let (mut audit, dir) = audit_for("po-broken");
    audit.audit_log = dir.join("missing-directory").join("entry-audit.log");
    regional_set_entry_audit(&mut engine, audit);
    let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
    assert!(pointouts(&engine).is_empty(), "no record, no entry");
    let dispatch = frame.controller_dispatches.last().unwrap();
    assert!(
        dispatch.refusal.contains("entry audit append"),
        "{}",
        dispatch.refusal
    );
    assert!(dispatch.result.starts_with("REFUSED: "));
    assert_eq!(dispatch.audit_sequence, None);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-UI-028, OA-FLT-068
#[test]
fn undo_cancels_the_open_request_and_spends_the_entry_once() {
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
    assert_eq!(pointouts(&engine).len(), 1);
    let frame = enter(&mut engine, &frame, 5, 1, "UNDO", None);
    assert_eq!(result_of(&frame), "UNDONE");
    assert!(pointouts(&engine).is_empty(), "the request is cancelled");
    // The flight is what it was and the pair is free again.
    assert_eq!(owner(&frame), *b"SECTOR1\0");
    assert_eq!(view_of(&frame).handoff_state, oa_flight::HO_NONE);
    // An entry is undone once.
    let frame = enter(&mut engine, &frame, 6, 1, "UNDO", None);
    assert_eq!(result_of(&frame), "UNDO REFUSED: NOTHING TO UNDO");
    let frame = enter(&mut engine, &frame, 7, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    assert_eq!(pointouts(&engine).len(), 1);
}

// REQ: OA-UI-028, OA-UI-024
#[test]
fn undo_of_a_request_is_held_to_the_window_the_actor_and_the_entry_before_it_is_not_reached() {
    // The undo window is 10 s: at 10 s it is allowed and past it is too late; the point-out stays.
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    let _ = enter(&mut engine, &frame, 4, 1, "PO_REQUEST", Some("2"));
    let frame = tick(&mut engine, 5, 15);
    let late = enter(&mut engine, &frame, 15, 1, "UNDO", None);
    assert_eq!(result_of(&late), "UNDO REFUSED: TOO LATE - ENTER A NEW ONE");
    assert_eq!(pointouts(&engine).len(), 1);
    // The entry before the request is not undone by that refusal and not lost either: it is
    // still the altitude the flight holds.
    assert_eq!(view_of(&late).assigned.a_ft, 31_000);
    let (mut engine, frame) = ready(true);
    let _ = enter(&mut engine, &frame, 4, 1, "PO_REQUEST", Some("2"));
    let frame = tick(&mut engine, 5, 14);
    let frame = enter(&mut engine, &frame, 14, 1, "UNDO", None);
    assert_eq!(
        result_of(&frame),
        "UNDONE",
        "10 s after the entry is in time"
    );
    assert!(pointouts(&engine).is_empty());
    // Another position's undo is refused and the request stays.
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, 4, 1, "PO_REQUEST", Some("2"));
    let frame = enter(&mut engine, &frame, 5, 2, "UNDO", None);
    assert_eq!(
        result_of(&frame),
        "UNDO REFUSED: NOT YOUR ENTRY - ENTER A NEW ONE"
    );
    assert_eq!(pointouts(&engine).len(), 1);
}

// REQ: OA-UI-028, OA-FLT-068
#[test]
fn undo_of_a_cancel_asks_again_and_the_request_waits_its_time_afresh() {
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
    let frame = enter(&mut engine, &frame, 5, 1, "PO_CANCEL", Some("2"));
    assert!(pointouts(&engine).is_empty());
    let frame = enter(&mut engine, &frame, 7, 1, "UNDO", None);
    assert_eq!(result_of(&frame), "UNDONE");
    let open = pointouts(&engine);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].from, *b"SECTOR1\0");
    assert_eq!(open[0].to, *b"SECTOR2\0");
    assert_eq!(
        open[0].requested_ms, 7_000,
        "asked again, not as first asked"
    );
}

// REQ: OA-UI-028, OA-UI-024
#[test]
fn an_answer_is_not_undone() {
    for (op, value) in [("PO_APPROVE", "2"), ("PO_REFUSE", "2")] {
        let (mut engine, frame) = ready(true);
        let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
        let frame = enter(&mut engine, &frame, 4, 2, op, Some(value));
        assert!(pointouts(&engine).is_empty());
        let frame = enter(&mut engine, &frame, 5, 2, "UNDO", None);
        assert_eq!(
            result_of(&frame),
            "UNDO REFUSED: CANNOT RESTORE - ENTER A NEW ONE",
            "{op}"
        );
        assert!(pointouts(&engine).is_empty(), "{op} stays answered");
    }
}

// REQ: OA-UI-028, OA-UI-026
#[test]
fn an_undone_point_out_is_an_undone_record_on_the_chain_before_the_book_takes_it() {
    let (mut engine, frame, dir) = audited("po-undo");
    let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
    let frame = enter(&mut engine, &frame, 5, 1, "UNDO", None);
    assert_eq!(result_of(&frame), "UNDONE");
    let records = chain(&engine, &dir);
    let texts: Vec<String> = records.iter().map(details).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].contains("result\tACCEPTED"), "{}", texts[0]);
    assert!(texts[1].contains("result\tUNDONE"), "{}", texts[1]);
    // The undo's prior is the position the request asked and its new value is none.
    assert!(
        texts[1].contains("prior\tUNIT 2\nnew\tNONE\n"),
        "{}",
        texts[1]
    );
    // A chain that cannot take the record leaves the request open.
    let (mut engine, frame, dir) = audited("po-undo-broken");
    let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
    let mut broken = AlertControlAudit {
        audit_log: dir.join("missing-directory").join("entry-audit.log"),
        checkpoint: regional_entry_checkpoint(&engine).expect("chain"),
        registry: oa_regional_session::entry_audit::local_unit_registry().expect("registry"),
    };
    broken.checkpoint = regional_entry_checkpoint(&engine).expect("chain");
    regional_set_entry_audit(&mut engine, broken);
    let frame = enter(&mut engine, &frame, 5, 1, "UNDO", None);
    assert!(
        result_of(&frame).starts_with("REFUSED: "),
        "{}",
        result_of(&frame)
    );
    assert_eq!(pointouts(&engine).len(), 1, "no record, no undo");
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-UI-028
#[test]
fn a_request_on_an_owner_in_doubt_is_refused() {
    let (mut engine, _frame) = ready(true);
    let doubt = row(
        3 * SECOND,
        3 * SECOND,
        90,
        &format!("FLIGHT\tDOUBT\t{}", oa_flight::DOUBT_OWNER),
    );
    let mut frame = step(&mut engine, doubt);
    frame = enter(&mut engine, &frame, 4, 1, "PO_REQUEST", Some("2"));
    assert_eq!(
        result_of(&frame),
        "REFUSED: OWNER IN DOUBT; REPORT TO TECHNICIAN"
    );
    assert!(pointouts(&engine).is_empty());
}

// REQ: OA-REG-096
#[test]
fn the_same_entries_give_the_same_book_results_and_frame_digests() {
    let run = |name: &str| {
        let (mut engine, mut frame, dir) = audited(name);
        let mut seen = Vec::new();
        for (second, actor, op, value) in [
            (3, 1, "PO_REQUEST", Some("2")),
            (4, 1, "PO_REQUEST", Some("2")),
            (5, 2, "PO_APPROVE", Some("2")),
            (6, 1, "PO_REQUEST", Some("2")),
            (7, 1, "UNDO", None),
            (8, 1, "PO_CANCEL", Some("2")),
        ] {
            frame = enter(&mut engine, &frame, second, actor, op, value);
            seen.push((
                result_of(&frame),
                frame.controller_dispatches.last().unwrap().preview.clone(),
                frame.surveillance.frame_sha256,
                pointouts(&engine),
            ));
        }
        let _ = std::fs::remove_dir_all(dir);
        (seen, view_of(&frame))
    };
    assert_eq!(run("po-replay-a"), run("po-replay-b"));
}

// REQ: OA-REG-096
#[test]
fn an_open_point_out_changes_no_frame_digest_of_a_scope_that_is_not_a_party() {
    // The scope of these runs holds no position, so an open point-out marks nothing. Both runs
    // make the same accepted entry at 4 s; one cancels it at 5 s and the other leaves it open.
    // Their frames agree from the frame after the cancel, while only one still has it open.
    let digests = |cancel: bool| {
        let (mut engine, mut frame) = ready(true);
        let mut out = Vec::new();
        for second in 3..9 {
            frame = match second {
                4 => enter(&mut engine, &frame, second, 1, "PO_REQUEST", Some("2")),
                5 if cancel => enter(&mut engine, &frame, second, 1, "PO_CANCEL", Some("2")),
                _ => step(&mut engine, position_only(second)),
            };
            out.push(frame.surveillance.frame_sha256);
        }
        (out, pointouts(&engine).len())
    };
    let (closed, closed_open) = digests(true);
    let (open, open_open) = digests(false);
    assert_eq!((closed_open, open_open), (0, 1));
    assert_eq!(closed[..2], open[..2], "up to the entry");
    assert_ne!(closed[2], open[2], "the frame of the cancel");
    assert_eq!(closed[3..], open[3..], "with the point-out open");
}

fn position_only(second: i64) -> oa_regional_session::NormalizedEvent {
    row(
        second * SECOND,
        second * SECOND,
        500 + u64::try_from(second).unwrap(),
        "FLIGHT\tASSIGNED\t12000",
    )
}

// ---- A point-out ends when its flight changes (OA-FLT-071) ----

/// The ended record on the chain after the request: the intent it names and its result text.
fn ended_reason(engine: &RegionalRuntime, dir: &std::path::Path) -> String {
    let texts: Vec<String> = chain(engine, dir).iter().map(details).collect();
    assert_eq!(texts.len(), 2, "the request and its end: {texts:?}");
    assert!(texts[0].contains("result\tACCEPTED\n"), "{}", texts[0]);
    assert!(
        texts[1].contains("intent\tRequestPointOut(2)\n"),
        "{}",
        texts[1]
    );
    assert!(texts[1].contains("unit\t1\n"), "{}", texts[1]);
    assert!(
        texts[1].contains(&format!("address\t{ADDRESS:06X}\n")),
        "{}",
        texts[1]
    );
    texts[1]
        .lines()
        .find_map(|line| line.strip_prefix("result\t"))
        .expect("a result line")
        .to_owned()
}

/// A point-out of SECTOR1 to SECTOR2 at 3 s, then the flight row `body` at 4 s: the point-out has
/// ended on the chain with `reason` the same cutoff, and the book is empty.
fn ends_on(body: &str, reason: &str, name: &str) {
    let (mut engine, frame, dir) = audited(name);
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    assert_eq!(pointouts(&engine).len(), 1);
    step(&mut engine, row(4 * SECOND, 4 * SECOND, 90, body));
    assert!(pointouts(&engine).is_empty(), "{reason}");
    assert_eq!(ended_reason(&engine, &dir), format!("ENDED: {reason}"));
    // It is not ended twice, and the pair is free to ask again.
    tick(&mut engine, 5, 8);
    assert_eq!(chain(&engine, &dir).len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-FLT-071, OA-UI-026
#[test]
fn a_new_owner_ends_the_point_out_on_the_chain() {
    // Asked while a handoff to SECTOR2 is accepted, so the point-out holds that state; the take at
    // 6 s moves the owner as well, and the owner is the reason it ends.
    let (mut engine, frame, dir) = audited("end-owner");
    let frame = enter(&mut engine, &frame, 3, 1, "HO_OFFER", Some("2"));
    let frame = enter(&mut engine, &frame, 4, 2, "HO_ACCEPT", Some("2"));
    let frame = enter(&mut engine, &frame, 5, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    assert_eq!(pointouts(&engine).len(), 1);
    let frame = enter(&mut engine, &frame, 6, 2, "HO_TAKE", Some("2"));
    assert_eq!(owner(&frame), *b"SECTOR2\0");
    assert!(pointouts(&engine).is_empty());
    let texts: Vec<String> = chain(&engine, &dir).iter().map(details).collect();
    assert_eq!(texts.len(), 5, "{texts:?}");
    assert!(
        texts[3].contains("intent\tTakeHandoff(2)\n"),
        "{}",
        texts[3]
    );
    assert!(
        texts[4].contains("intent\tRequestPointOut(2)\n")
            && texts[4].contains("unit\t1\n")
            && texts[4].contains("result\tENDED: OWNER CHANGED\n"),
        "{}",
        texts[4]
    );
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-FLT-071, OA-UI-026
#[test]
fn a_replaced_plan_on_the_same_address_ends_the_point_out_on_the_chain() {
    ends_on("FLIGHT\tPLAN\tPLAN00000002\t2", "PLAN REPLACED", "end-plan");
}

// REQ: OA-FLT-071, OA-UI-026
#[test]
fn a_handoff_ends_the_point_out_and_a_point_out_during_one_ends_when_it_moves() {
    // Offered after the point-out: it ends as handed off, at the cutoff that took the offer.
    let (mut engine, frame, dir) = audited("end-handoff");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    let frame = enter(&mut engine, &frame, 4, 1, "HO_OFFER", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    assert!(pointouts(&engine).is_empty());
    let texts: Vec<String> = chain(&engine, &dir).iter().map(details).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[1].contains("intent\tOfferHandoff(2)\n"),
        "{}",
        texts[1]
    );
    assert!(
        texts[2].contains("intent\tRequestPointOut(2)\n")
            && texts[2].contains("result\tENDED: HANDED OFF\n"),
        "{}",
        texts[2]
    );
    // Asked while the handoff is offered, it stays open until that state moves.
    let frame = enter(&mut engine, &frame, 5, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    assert_eq!(pointouts(&engine).len(), 1);
    assert_eq!(pointouts(&engine)[0].handoff, view_of(&frame).handoff_state);
    assert_ne!(pointouts(&engine)[0].handoff, oa_flight::HO_NONE);
    let frame = tick(&mut engine, 6, 9);
    assert_eq!(pointouts(&engine).len(), 1, "nothing moved");
    let frame = enter(&mut engine, &frame, 9, 1, "HO_CANCEL", Some("1"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    assert!(pointouts(&engine).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-FLT-071
#[test]
fn an_answer_in_the_cutoff_of_an_owner_change_is_refused_as_no_point_out() {
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, 3, 1, "HO_OFFER", Some("2"));
    let frame = enter(&mut engine, &frame, 4, 2, "HO_ACCEPT", Some("2"));
    let frame = enter(&mut engine, &frame, 5, 1, "PO_REQUEST", Some("2"));
    // One cutoff holds the take and then the approval of the point-out that SECTOR1 made.
    let take = command(&frame, 6 * SECOND, 120, 2, "HO_TAKE", Some("2"));
    let approve = command(&frame, 6 * SECOND, 121, 2, "PO_APPROVE", Some("2"));
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 6 * SECOND,
            source_clock_regressions: 0,
            events: vec![position(6 * SECOND, 8), take, approve],
        },
    )
    .expect("frame");
    assert_eq!(owner(&frame), *b"SECTOR2\0");
    assert_eq!(
        frame
            .controller_dispatches
            .iter()
            .map(|d| d.result.clone())
            .collect::<Vec<_>>(),
        [
            "ACCEPTED",
            "REFUSED: NO POINT-OUT FOR THIS FLIGHT AND POSITION"
        ]
    );
    assert!(pointouts(&engine).is_empty(), "and it ended with the owner");
}

// REQ: OA-FLT-071
#[test]
fn an_answer_in_the_cutoff_of_a_handoff_offer_is_refused_as_no_point_out() {
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, 3, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    // One cutoff holds the offer, which moves the handoff state, and then the approval of the
    // point-out that was asked before it.
    let offer = command(&frame, 4 * SECOND, 120, 1, "HO_OFFER", Some("2"));
    let approve = command(&frame, 4 * SECOND, 121, 2, "PO_APPROVE", Some("2"));
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 4 * SECOND,
            source_clock_regressions: 0,
            events: vec![position(4 * SECOND, 8), offer, approve],
        },
    )
    .expect("frame");
    assert_eq!(
        frame
            .controller_dispatches
            .iter()
            .map(|d| d.result.clone())
            .collect::<Vec<_>>(),
        [
            "ACCEPTED",
            "REFUSED: NO POINT-OUT FOR THIS FLIGHT AND POSITION"
        ]
    );
    assert!(
        pointouts(&engine).is_empty(),
        "and it ended with the handoff"
    );
}

// REQ: OA-FLT-071, OA-UI-028
#[test]
fn an_answer_is_refused_while_the_owner_is_in_doubt_and_the_point_out_stays_open() {
    let (mut engine, frame) = ready(true);
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    let frame = {
        let doubt = row(
            4 * SECOND,
            4 * SECOND,
            91,
            &format!("FLIGHT\tDOUBT\t{}", oa_flight::DOUBT_OWNER),
        );
        let _ = frame;
        step(&mut engine, doubt)
    };
    assert_eq!(pointouts(&engine).len(), 1, "doubt alone does not end it");
    let mut frame = frame;
    for (second, op) in [(5, "PO_APPROVE"), (6, "PO_REFUSE")] {
        frame = enter(&mut engine, &frame, second, 2, op, Some("2"));
        assert_eq!(
            result_of(&frame),
            "REFUSED: OWNER IN DOUBT; REPORT TO TECHNICIAN",
            "{op}"
        );
        assert_eq!(pointouts(&engine).len(), 1, "{op}");
    }
}

// A record that cannot be appended leaves the point-out open: neither its expiry nor its end for a
// change of flight leaves the book without the record on the chain.
// REQ: OA-FLT-069, OA-FLT-071, OA-UI-026
#[test]
fn an_end_or_an_expiry_whose_record_cannot_be_appended_leaves_the_point_out_open() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let (mut engine, frame, dir) = audited("end-broken");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    let (mut broken, broken_dir) = audit_for("end-broken-log");
    broken.audit_log = broken_dir.join("missing-directory").join("entry-audit.log");
    regional_set_entry_audit(&mut engine, broken);
    // The plan is replaced: the point-out should end, and cannot be recorded.
    step(
        &mut engine,
        row(4 * SECOND, 4 * SECOND, 90, "FLIGHT\tPLAN\tPLAN00000002\t2"),
    );
    assert_eq!(pointouts(&engine).len(), 1, "an end that is not recorded");
    // Still open, it answers nothing: the plan it was asked about is gone, so an approval and a
    // refusal are both refused and neither leaves the book.
    let mut frame = tick(&mut engine, 5, 6);
    for (second, op) in [(6, "PO_APPROVE"), (7, "PO_REFUSE")] {
        frame = enter(&mut engine, &frame, second, 2, op, Some("2"));
        assert!(result_of(&frame).starts_with("REFUSED"), "{op}");
        assert_eq!(pointouts(&engine).len(), 1, "{op}");
    }
    // And so for the time limit.
    tick(&mut engine, 8, OPEN_AT + limit + 3);
    assert_eq!(
        pointouts(&engine).len(),
        1,
        "an expiry that is not recorded"
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(broken_dir);
}
