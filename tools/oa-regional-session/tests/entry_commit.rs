//! The record of a controller entry written after the step that meets the entry (OA-REG-116): the
//! entry waits for a ticket, shows as recording, and takes effect when its record is written. The
//! writer is the caller here, so a record is written when the test says; with the entry committed
//! at once the chain is the one an entry recorded in its step leaves.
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

use oa_regional_session::runtime::{
    regional_apply_entry, regional_defer_entries, regional_flush_chain, regional_pending_entries,
    regional_refuse_entry,
};

const OPEN_AT: i64 = 3;

fn pointouts(engine: &RegionalRuntime) -> usize {
    oa_flight::po_open(regional_pointouts(engine)).count()
}

fn chain_len(engine: &RegionalRuntime, dir: &std::path::Path) -> usize {
    if !dir.join("entry-audit.log").exists() {
        return 0;
    }
    chain(engine, dir).len()
}

fn texts(engine: &RegionalRuntime, dir: &std::path::Path) -> Vec<String> {
    chain(engine, dir).iter().map(details).collect()
}

/// An entry that is admitted, flushed and applied as the live session does it.
fn recorded_and_applied(
    engine: &mut RegionalRuntime,
    ticket: u64,
) -> oa_regional_session::commands::Dispatch {
    let rows = regional_pending_entries(engine).unwrap().outbox_len();
    regional_flush_chain(engine, rows, 0).expect("flush");
    regional_apply_entry(engine, ticket).expect("apply")
}

// A deferred entry is admitted and waits: nothing of the flight changes and nothing is on the
// chain, the result says it is recording, and its record is in the outbox.
// REQ: OA-REG-116
#[test]
fn a_deferred_entry_waits_for_its_record_and_changes_nothing() {
    let (mut engine, frame, dir) = audited("wait");
    regional_defer_entries(&mut engine).expect("defer");
    let before = view_of(&frame);
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    let dispatch = frame.controller_dispatches.last().unwrap();
    assert_eq!(dispatch.result, "RECORDING, NOT YET ACCEPTED");
    assert_eq!(dispatch.pending_ticket, Some(1));
    assert_eq!(dispatch.audit_sequence, None);
    assert_eq!(pointouts(&engine), 0);
    assert_eq!(
        chain_len(&engine, &dir),
        0,
        "the step made no call on the chain"
    );
    assert_eq!(view_of(&frame), before);
    let pending = regional_pending_entries(&engine).unwrap();
    assert_eq!((pending.len(), pending.outbox_len()), (1, 1));
    let _ = std::fs::remove_dir_all(dir);
}

// An entry that waited leaves what an entry recorded in its own step leaves: the chain byte for
// byte, the flight and the result.
// REQ: OA-REG-116
#[test]
fn an_applied_entry_leaves_what_an_entry_recorded_in_its_step_leaves() {
    let (mut inline, frame_a, dir_a) = audited("inline");
    let frame_a = enter(&mut inline, &frame_a, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame_a), "ACCEPTED");

    let (mut deferred, frame_b, dir_b) = audited("deferred");
    regional_defer_entries(&mut deferred).expect("defer");
    let frame_b = enter(&mut deferred, &frame_b, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    let ticket = frame_b
        .controller_dispatches
        .last()
        .unwrap()
        .pending_ticket
        .unwrap();
    let done = recorded_and_applied(&mut deferred, ticket);
    assert_eq!(done.result, "ACCEPTED");
    assert_eq!(done.preview, "N123AB PO -> SECTOR2");
    assert!(done.audit_sequence.is_some());

    assert_eq!(pointouts(&deferred), 1);
    assert_eq!(pointouts(&inline), 1);
    assert!(regional_pending_entries(&deferred).unwrap().is_empty());
    assert_eq!(texts(&inline, &dir_a), texts(&deferred, &dir_b));
    let bytes = |dir: &std::path::Path| {
        use std::io::Read;
        let mut bytes = Vec::new();
        oa_sealed::open_regular(&dir.join("entry-audit.log"))
            .unwrap()
            .0
            .read_to_end(&mut bytes)
            .unwrap();
        bytes
    };
    assert_eq!(bytes(&dir_a), bytes(&dir_b), "the chain, byte for byte");
    let _ = std::fs::remove_dir_all(dir_a);
    let _ = std::fs::remove_dir_all(dir_b);
}

/// The frame of `second`, with what the feed then says of the flight.
fn feed(engine: &mut RegionalRuntime, second: i64, body: &str) -> RegionalFrame {
    let at = second * SECOND;
    let seq = u64::try_from(second).unwrap() + 100;
    step(engine, row(at, at, seq, body))
}

fn assigned(frame: &RegionalFrame) -> i32 {
    view_of(frame).assigned.a_ft
}

// Derivation: an altitude is admitted at second 3 and its record is on the disk only after second 6,
// as on a disk that is slower than a cutoff; the aircraft reports each second. It is accepted, 15,000 ft
// is in the next frame, its controller can undo it, and what the feed says later is taken.
// REQ: OA-REG-116
#[test]
fn an_entry_recorded_after_later_reports_takes_effect() {
    let (mut engine, frame, dir) = audited("late");
    regional_defer_entries(&mut engine).expect("defer");
    enter(&mut engine, &frame, OPEN_AT, 1, "ASSIGNED", Some("15000"));
    // Other data of the flight changes meanwhile, which is not what the entry changes.
    let frame = feed(&mut engine, OPEN_AT + 1, "FLIGHT\tINTERIM\t13000");
    assert_eq!(assigned(&frame), 12_000);
    tick(&mut engine, OPEN_AT + 2, OPEN_AT + 4);
    assert_eq!(recorded_and_applied(&mut engine, 1).result, "ACCEPTED");
    let frame = tick(&mut engine, OPEN_AT + 4, OPEN_AT + 5);
    assert_eq!(assigned(&frame), 15_000);

    enter(&mut engine, &frame, OPEN_AT + 5, 1, "UNDO", None);
    tick(&mut engine, OPEN_AT + 6, OPEN_AT + 8);
    assert_eq!(recorded_and_applied(&mut engine, 2).result, "UNDONE");
    let frame = tick(&mut engine, OPEN_AT + 8, OPEN_AT + 9);
    assert_eq!(assigned(&frame), 12_000);
    let frame = feed(&mut engine, OPEN_AT + 9, "FLIGHT\tASSIGNED\t16000");
    assert_eq!(assigned(&frame), 16_000);
    let texts = texts(&engine, &dir);
    assert_eq!(texts.len(), 2, "{texts:?}");
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: while the entry waits the feed gives the flight another altitude, or another owner. The entry
// was checked against neither, so it is refused with why, what the feed said stands, and the refusal is
// behind the record.
// REQ: OA-REG-116
#[test]
fn an_entry_whose_flight_changed_while_it_was_recorded_is_refused_and_says_so() {
    let changed = "REFUSED: THE FLIGHT CHANGED WHILE THE ENTRY WAS RECORDING";
    let owner = "REFUSED: OPERATOR UNIT HAS NO AUTHORITY FOR THIS REQUEST";
    for (name, body, feet, refusal) in [
        ("altitude", "FLIGHT\tASSIGNED\t14000", 14_000, changed),
        ("owner", "FLIGHT\tOWNER_FEED\tZOB\t12", 12_000, owner),
    ] {
        let (mut engine, frame, dir) = audited(name);
        regional_defer_entries(&mut engine).expect("defer");
        enter(&mut engine, &frame, OPEN_AT, 1, "ASSIGNED", Some("15000"));
        feed(&mut engine, OPEN_AT + 1, body);
        assert_eq!(recorded_and_applied(&mut engine, 1).result, refusal);
        let frame = tick(&mut engine, OPEN_AT + 2, OPEN_AT + 3);
        assert_eq!(assigned(&frame), feet);
        regional_flush_chain(&mut engine, 1, 0).expect("flush");
        let texts = texts(&engine, &dir);
        assert!(texts[1].contains("REFUSED"), "{texts:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

// A second entry on a flight that has one waiting is refused at once, in words that say why, and
// the first goes on; this holds while the first is recorded and has not yet taken effect.
// REQ: OA-REG-116
#[test]
fn a_second_entry_on_a_flight_that_is_recording_is_refused() {
    let (mut engine, frame, dir) = audited("second");
    regional_defer_entries(&mut engine).expect("defer");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(
        frame.controller_dispatches.last().unwrap().pending_ticket,
        Some(1)
    );
    let frame = enter(&mut engine, &frame, OPEN_AT + 1, 1, "PO_REQUEST", Some("2"));
    let refusal = "REFUSED: AN EARLIER ENTRY ON THIS FLIGHT IS STILL RECORDING";
    assert_eq!(result_of(&frame), refusal);
    regional_flush_chain(&mut engine, 2, 0).expect("flush");
    let frame = enter(&mut engine, &frame, OPEN_AT + 2, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), refusal, "recorded is not yet applied");
    assert_eq!(
        regional_apply_entry(&mut engine, 1).expect("apply").result,
        "ACCEPTED"
    );
    let _ = std::fs::remove_dir_all(dir);
}

// An entry takes effect only after its record is flushed, and in the order admitted.
// REQ: OA-REG-116
#[test]
fn an_entry_takes_effect_only_when_recorded_and_oldest() {
    let (mut engine, _frame, dir) = audited("order");
    regional_defer_entries(&mut engine).expect("defer");
    assert!(
        regional_apply_entry(&mut engine, 1).is_err(),
        "nothing waits"
    );
    assert!(regional_refuse_entry(&mut engine, 1, "x").is_err());
    assert!(
        regional_flush_chain(&mut engine, 1, 0).is_err(),
        "the outbox is empty"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unrecorded_entry_cannot_be_applied() {
    let (mut engine, frame, dir) = audited("unrecorded");
    regional_defer_entries(&mut engine).expect("defer");
    enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert!(
        regional_apply_entry(&mut engine, 1).is_err(),
        "its record is not on the chain"
    );
    assert_eq!(pointouts(&engine), 0);
    let _ = std::fs::remove_dir_all(dir);
}

// An entry refused before its record is written changes nothing; its record, if the writer lands
// it, stays on the chain as requested, with the refusal after it.
// REQ: OA-REG-116
#[test]
fn a_refused_entry_changes_nothing_and_leaves_requested_then_refused_on_the_chain() {
    let (mut engine, frame, dir) = audited("refused");
    regional_defer_entries(&mut engine).expect("defer");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    let before = view_of(&frame);
    let ticket = frame
        .controller_dispatches
        .last()
        .unwrap()
        .pending_ticket
        .unwrap();
    let done = regional_refuse_entry(
        &mut engine,
        ticket,
        "the entry was not recorded in time; REPORT TO TECHNICIAN",
    )
    .expect("refuse");
    assert_eq!(
        done.result,
        "REFUSED: THE ENTRY WAS NOT RECORDED IN TIME; REPORT TO TECHNICIAN"
    );
    assert_eq!(pointouts(&engine), 0);
    assert_eq!(regional_pending_entries(&engine).unwrap().outbox_len(), 2);
    regional_flush_chain(&mut engine, 2, 0).expect("flush");
    let frame = tick(&mut engine, OPEN_AT + 1, OPEN_AT + 2);
    assert_eq!(view_of(&frame), before);
    let texts = texts(&engine, &dir);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(
        texts[0].contains("result\tACCEPTED\n"),
        "requested: {}",
        texts[0]
    );
    assert!(texts[1].contains("REFUSED"), "{}", texts[1]);
    // The flight takes entries again, and a refused ticket cannot be applied.
    let frame = enter(&mut engine, &frame, OPEN_AT + 2, 1, "PO_REQUEST", Some("2"));
    assert_eq!(
        frame.controller_dispatches.last().unwrap().pending_ticket,
        Some(2)
    );
    assert!(regional_apply_entry(&mut engine, 1).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

// A record the writer did not write refuses its entry when the flush says so, and the chain marks
// the gap before the next record it takes.
// REQ: OA-REG-116
#[test]
fn a_record_that_was_not_written_refuses_its_entry_and_marks_the_gap() {
    let (mut engine, frame, dir) = audited("lost");
    regional_defer_entries(&mut engine).expect("defer");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(
        frame.controller_dispatches.last().unwrap().pending_ticket,
        Some(1)
    );
    let refused = regional_flush_chain(&mut engine, 1, 1).expect("flush");
    assert_eq!(refused.len(), 1);
    assert_eq!(
        refused[0].result,
        "REFUSED: THE ENTRY COULD NOT BE RECORDED; REPORT TO TECHNICIAN"
    );
    assert_eq!(pointouts(&engine), 0);
    // Its refusal is queued; written, it is preceded by the marker of the record that was lost.
    regional_flush_chain(&mut engine, 1, 0).expect("flush");
    let texts = texts(&engine, &dir);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].contains("CHAIN-GAP-V1"), "{}", texts[0]);
    assert!(texts[0].contains("lost\t1\n"), "{}", texts[0]);
    assert!(texts[1].contains("REFUSED"), "{}", texts[1]);
    let _ = std::fs::remove_dir_all(dir);
}

// Without the deferral an entry is recorded and applied in its step, as it always was; and a run
// with no entry chain cannot defer.
// REQ: OA-REG-116
#[test]
fn without_the_deferral_nothing_waits() {
    let (mut engine, frame, dir) = audited("off");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    let dispatch = frame.controller_dispatches.last().unwrap();
    assert_eq!(dispatch.result, "ACCEPTED");
    assert_eq!(dispatch.pending_ticket, None);
    assert!(regional_pending_entries(&engine).is_none());
    assert_eq!(chain_len(&engine, &dir), 1);
    let (mut bare, _) = ready(true);
    assert!(regional_defer_entries(&mut bare).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

// The one path: with the chain deferred an append made inline is refused, so nothing bypasses the
// outbox.
// REQ: OA-REG-116
#[test]
fn an_inline_append_to_a_deferred_chain_is_refused() {
    let (mut engine, _frame, dir) = audited("inline-refused");
    regional_defer_entries(&mut engine).expect("defer");
    let (target, target_len) = oa_audit_core::target(b"ENTRY inline").unwrap();
    let (details, details_len) = oa_audit_core::details(b"inline").unwrap();
    let event = oa_audit_core::Event {
        principal: 1,
        role: oa_audit_core::Role::Operate,
        action: oa_audit_core::Action::ControllerEntry,
        target,
        target_len,
        time_ns: 1,
        details,
        details_len,
    };
    let error = oa_regional_session::entry_audit::append_inline_for_test(
        &dir.join("entry-audit.log"),
        oa_audit_core::genesis(),
        event,
    )
    .expect_err("refused");
    assert!(
        error.contains("inline append on a deferred entry chain"),
        "{error}"
    );
    assert_eq!(chain_len(&engine, &dir), 0);
    let _ = std::fs::remove_dir_all(dir);
}

// An end of a point-out is queued once and the point-out stays open until the end is on the chain;
// it ends at the next sweep, and a retry does not queue a second record.
// REQ: OA-REG-116, OA-FLT-069
#[test]
fn a_point_out_stays_open_until_its_end_is_on_the_chain() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let (mut engine, frame, dir) = audited("end");
    let frame = enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    assert_eq!(result_of(&frame), "ACCEPTED");
    // The request was recorded before the deferral, so the chain deferral starts after it.
    regional_defer_entries(&mut engine).expect("defer");
    tick(&mut engine, OPEN_AT + 1, OPEN_AT + limit + 1);
    assert_eq!(pointouts(&engine), 1, "its end is not on the chain");
    assert_eq!(regional_pending_entries(&engine).unwrap().outbox_len(), 1);
    // Sweeps that follow do not queue the end again.
    tick(&mut engine, OPEN_AT + limit + 1, OPEN_AT + limit + 4);
    assert_eq!(regional_pending_entries(&engine).unwrap().outbox_len(), 1);
    regional_flush_chain(&mut engine, 1, 0).expect("flush");
    assert_eq!(pointouts(&engine), 1, "ends at the next sweep");
    tick(&mut engine, OPEN_AT + limit + 4, OPEN_AT + limit + 5);
    assert_eq!(pointouts(&engine), 0);
    let texts = texts(&engine, &dir);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[1].contains("result\tEXPIRED\n"), "{}", texts[1]);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the end of a point-out whose record is lost at the flush is tried again and has its
// own line on the strip, so it is not one of the records counted as never on the chain.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn a_point_out_end_lost_at_the_flush_is_tried_again_and_not_counted_as_an_entry_record() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let (mut engine, frame, dir) = audited("end-lost");
    enter(&mut engine, &frame, OPEN_AT, 1, "PO_REQUEST", Some("2"));
    regional_defer_entries(&mut engine).expect("defer");
    tick(&mut engine, OPEN_AT + 1, OPEN_AT + limit + 1);
    assert_eq!(regional_pending_entries(&engine).unwrap().outbox_len(), 1);
    regional_flush_chain(&mut engine, 1, 1).expect("the end is lost");
    assert_eq!(
        oa_regional_session::runtime::regional_entries_unrecorded(&engine),
        0
    );
    tick(&mut engine, OPEN_AT + limit + 1, OPEN_AT + limit + 2);
    assert_eq!(pointouts(&engine), 1, "still open");
    assert_eq!(
        regional_pending_entries(&engine).unwrap().outbox_len(),
        1,
        "queued again"
    );
    let _ = std::fs::remove_dir_all(dir);
}
