#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_display::interaction::CommandOutcome;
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
    // These tests are about the entries' effects, not their records; `audited` adds a chain.
    oa_regional_session::runtime::regional_allow_unaudited_entries_for_test(&mut engine);
    seeded(engine, with_owner)
}

/// The fixture flight on `engine`, which has no chain and takes no unaudited entries unless the
/// caller allowed them.
fn seeded(mut engine: RegionalRuntime, with_owner: bool) -> (RegionalRuntime, RegionalFrame) {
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

// REQ: OA-REG-009
#[test]
fn handoff_offer_accept_then_take_preserves_owner_until_take() {
    let (mut engine, mut frame) = ready(true);
    assert_eq!(owner(&frame), *b"SECTOR1\0");
    frame = step(
        &mut engine,
        command(&frame, 3 * SECOND, 10, 1, "HO_OFFER", Some("2")),
    );
    assert_eq!(owner(&frame), *b"SECTOR1\0");
    assert_eq!(frame.controller_outcome, CommandOutcome::Accepted);
    frame = step(
        &mut engine,
        command(&frame, 4 * SECOND, 11, 2, "HO_ACCEPT", Some("2")),
    );
    assert_eq!(owner(&frame), *b"SECTOR1\0");
    assert_eq!(frame.controller_outcome, CommandOutcome::Accepted);
    frame = step(
        &mut engine,
        command(&frame, 5 * SECOND, 12, 2, "HO_TAKE", Some("2")),
    );
    assert_eq!(owner(&frame), *b"SECTOR2\0");
    assert_eq!(frame.controller_outcome, CommandOutcome::Accepted);
}

// REQ: OA-REG-009
#[test]
fn flight_command_flight_interleaving_validates_against_prior_state() {
    let (mut engine, frame) = ready(true);
    let command = command_at(
        &frame,
        3 * SECOND,
        2 * SECOND + 800_000_000,
        10,
        1,
        "ASSIGNED",
        Some("15000"),
    );
    let earlier_flight_update = row(
        3 * SECOND,
        2 * SECOND + 700_000_000,
        9,
        "FLIGHT\tASSIGNED\t11000",
    );
    let final_flight_update = row(
        3 * SECOND,
        2 * SECOND + 900_000_000,
        11,
        "FLIGHT\tASSIGNED\t13000",
    );
    let next = regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![earlier_flight_update, command, final_flight_update],
        },
    )
    .expect("ordered mixed frame");
    assert_eq!(
        next.controller_outcome,
        CommandOutcome::Accepted,
        "seq10 executes before the seq11 update; a reordered command would be stale"
    );
    assert!(next
        .controller_dispatches
        .first()
        .is_some_and(|d| d.refusal.is_empty() && !d.terminal_failure));
    assert_eq!(
        next.flights
            .first()
            .and_then(|f| f.view.as_deref().copied())
            .expect("view")
            .assigned
            .a_ft,
        13000
    );
}

// REQ: OA-REG-009
#[test]
fn wrong_actor_old_view_old_command_and_reused_address_are_refused_visibly() {
    let (mut engine, frame) = ready(true);
    let wrong_actor = step(
        &mut engine,
        command(&frame, 3 * SECOND, 10, 2, "ASSIGNED", Some("15000")),
    );
    assert_eq!(wrong_actor.controller_outcome, CommandOutcome::Refused);
    assert!(wrong_actor.controller_dispatches[0]
        .refusal
        .contains("authority"));
    assert_eq!(
        wrong_actor.flights[0]
            .view
            .as_deref()
            .copied()
            .unwrap()
            .assigned
            .a_ft,
        12000
    );

    let old_frame = command(&frame, 4 * SECOND, 11, 1, "ASSIGNED", Some("15000"));
    let old_view_batch = ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: 4 * SECOND,
        source_clock_regressions: 0,
        events: vec![old_frame],
    };
    // The selection check refuses stale frame sequences before queueing; its typed refusal remains visible.
    let old_view = regional_step(&mut engine, &old_view_batch).expect("old view refusal");
    assert_eq!(old_view.controller_outcome, CommandOutcome::Stale);

    let fresh = old_view;
    // Restore a live surveillance view before testing the old command payload so the expected
    // refusal is the stale frame sequence, not the runtime's feed-loss fallback.
    regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 9 * SECOND,
            source_clock_regressions: 0,
            events: vec![position(9 * SECOND, 11)],
        },
    )
    .expect("current report before stale-command check");
    let old_command = command_at(
        &fresh,
        10 * SECOND,
        4 * SECOND,
        12,
        1,
        "ASSIGNED",
        Some("15000"),
    );
    let stale = regional_step(
        &mut engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 10 * SECOND,
            source_clock_regressions: 0,
            events: vec![old_command],
        },
    )
    .expect("stale command refusal");
    assert_eq!(stale.controller_outcome, CommandOutcome::Stale);
    assert!(
        !stale.flights.is_empty(),
        "current surveillance should supply a flight row: automation={:?}, tracks={}, feeds={:?}, tracker={:?}, quarantine={:?}",
        stale.automation,
        stale.surveillance.tracks.len(),
        stale.surveillance.feeds,
        stale.surveillance.tracker_stats,
        stale.quarantine.records
    );
    assert_eq!(
        stale.flights[0]
            .view
            .as_deref()
            .copied()
            .unwrap()
            .assigned
            .a_ft,
        12000
    );

    let (mut reused_engine, old) = ready(true);
    let changed = parse_event_line(&format!(
        "v1\t{}\t{}\t9\tFLIGHT\t{FLIGHT:032X}\tABC102\tZAU1\tFLIGHT\tADDRESS",
        3 * SECOND,
        3 * SECOND
    ))
    .expect("address replacement event");
    let aimed_at_old = command(&old, 3 * SECOND, 10, 1, "ASSIGNED", Some("15000"));
    let reused = regional_step(
        &mut reused_engine,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![changed, aimed_at_old],
        },
    )
    .expect("address change refusal");
    assert_eq!(reused.controller_outcome, CommandOutcome::Refused);
    assert!(reused.controller_dispatches[0]
        .refusal
        .contains("authoritative identity"));
}

// REQ: OA-REG-009, OA-UI-020
#[test]
fn unowned_flight_cannot_be_bootstrapped_by_an_interactive_command() {
    let (mut engine, frame) = ready(false);
    assert_eq!(owner(&frame), [0; 8]);
    let refused = step(
        &mut engine,
        command(&frame, 3 * SECOND, 10, 1, "ASSIGNED", Some("15000")),
    );
    assert_eq!(refused.controller_outcome, CommandOutcome::Refused);
    assert_eq!(owner(&refused), [0; 8]);
    assert_eq!(
        refused.flights[0]
            .view
            .as_deref()
            .copied()
            .unwrap()
            .assigned
            .a_ft,
        12000
    );
}

// ---- Entry preview, undo and the durable entry record (LS-603) ----

use oa_display::interaction::{Intent, ENTRY_MESSAGES};
use oa_regional_session::alert_control::AlertControlAudit;
use oa_regional_session::entry_audit::{EntryRecord, EntryResult};
use oa_regional_session::runtime::{
    regional_entry_checkpoint, regional_entry_preview, regional_record_entry,
    regional_set_entry_audit,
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

// REQ: OA-UI-021
#[test]
fn the_preview_names_the_change_from_the_current_flight_view() {
    let (mut engine, frame) = ready(true);
    let cutoff_ms = frame.surveillance.time_ns / 1_000_000;
    let text = |engine: &mut RegionalRuntime, intent| {
        regional_entry_preview(engine, ADDRESS, cutoff_ms, intent)
    };
    assert_eq!(
        text(&mut engine, Intent::SetAssignedAltitude(31_000)).unwrap(),
        "N123AB ALT 120 -> 310"
    );
    assert_eq!(
        text(&mut engine, Intent::OfferHandoff(2)).unwrap(),
        "N123AB HO -> SECTOR2"
    );
    assert_eq!(
        text(&mut engine, Intent::TakeHandoff(2)).unwrap(),
        "N123AB TAKE FROM SECTOR1"
    );
    // No flight at that address, and a view not yet available at the cutoff, are not sendable.
    let missing = regional_entry_preview(&mut engine, 0xabc999, cutoff_ms, Intent::UndoLast);
    assert!(missing.unwrap_err().starts_with("NO FRESH FLIGHT VIEW"));
    let early = regional_entry_preview(&mut engine, ADDRESS, 0, Intent::SetAssignedAltitude(1));
    assert!(early.is_err(), "a view from after the cutoff is not fresh");
}

// REQ: OA-UI-023
#[test]
fn undo_restores_the_prior_altitude_clears_an_empty_one_and_cancels_an_offer() {
    let (mut engine, mut frame) = ready(true);
    frame = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));
    assert_eq!(view_of(&frame).assigned.a_ft, 31_000);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.accepted);
    frame = enter(&mut engine, &frame, 4, 1, "UNDO", None);
    assert_eq!(
        view_of(&frame).assigned.a_ft,
        12_000,
        "the prior value returns"
    );
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undone);

    // The interim altitude held nothing before: undo clears it again.
    frame = enter(&mut engine, &frame, 5, 1, "INTERIM", Some("11000"));
    assert_eq!(view_of(&frame).interim.form, oa_flight::ALT_SIMPLE);
    frame = enter(&mut engine, &frame, 6, 1, "UNDO", None);
    assert_eq!(view_of(&frame).interim.form, oa_flight::ALT_NIL);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undone);

    // An offer is cancelled by undo.
    let before = view_of(&frame).handoff_state;
    frame = enter(&mut engine, &frame, 7, 1, "HO_OFFER", Some("2"));
    assert_ne!(view_of(&frame).handoff_state, before);
    assert_eq!(view_of(&frame).handoff_to, *b"SECTOR2\0");
    frame = enter(&mut engine, &frame, 8, 1, "UNDO", None);
    assert_eq!(view_of(&frame).handoff_state, before);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undone);
}

// REQ: OA-UI-024
#[test]
fn undo_is_refused_late_twice_by_another_actor_and_after_an_intervening_change() {
    let (mut engine, mut frame) = ready(true);
    frame = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));

    // Another actor cannot undo it.
    frame = enter(&mut engine, &frame, 4, 2, "UNDO", None);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undo_not_yours);
    assert_eq!(view_of(&frame).assigned.a_ft, 31_000);

    // Ten seconds after the entry is still inside the window; the next millisecond is not.
    let undo_after = |offset_ns: i64| {
        let (mut other, other_frame) = ready(true);
        enter(&mut other, &other_frame, 3, 1, "ASSIGNED", Some("31000"));
        let latest = tick(&mut other, 4, 13);
        // The entry stood at 3 s; this undo is dated 13 s plus the offset.
        step(
            &mut other,
            command_at(
                &latest,
                14 * SECOND,
                13 * SECOND + offset_ns,
                200,
                1,
                "UNDO",
                None,
            ),
        )
    };
    assert_eq!(result_of(&undo_after(0)), ENTRY_MESSAGES.undone);
    assert_eq!(
        result_of(&undo_after(1_000_000)),
        ENTRY_MESSAGES.undo_too_late
    );
    frame = tick(&mut engine, 5, 13);
    frame = enter(&mut engine, &frame, 13, 1, "UNDO", None);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undone);
    assert_eq!(view_of(&frame).assigned.a_ft, 12_000);

    // Only once.
    frame = enter(&mut engine, &frame, 14, 1, "UNDO", None);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undo_nothing);
    assert_eq!(view_of(&frame).assigned.a_ft, 12_000);

    // A flight-data update to the field since the entry refuses the undo.
    enter(&mut engine, &frame, 15, 1, "ASSIGNED", Some("33000"));
    let update = row(16 * SECOND, 16 * SECOND, 150, "FLIGHT\tASSIGNED\t25000");
    frame = step(&mut engine, update);
    assert_eq!(view_of(&frame).assigned.a_ft, 25_000);
    frame = enter(&mut engine, &frame, 17, 1, "UNDO", None);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undo_changed);
    assert_eq!(
        view_of(&frame).assigned.a_ft,
        25_000,
        "nothing was reversed"
    );
}

// REQ: OA-UI-024
#[test]
fn a_take_or_an_accept_cannot_be_undone() {
    let (mut engine, mut frame) = ready(true);
    frame = enter(&mut engine, &frame, 3, 1, "HO_OFFER", Some("2"));
    frame = enter(&mut engine, &frame, 4, 2, "HO_ACCEPT", Some("2"));
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.accepted);
    frame = enter(&mut engine, &frame, 5, 2, "UNDO", None);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undo_handoff_back);
    frame = enter(&mut engine, &frame, 6, 2, "HO_TAKE", Some("2"));
    assert_eq!(view_of(&frame).owner_unit, *b"SECTOR2\0");
    frame = enter(&mut engine, &frame, 7, 2, "UNDO", None);
    assert_eq!(result_of(&frame), ENTRY_MESSAGES.undo_handoff_back);
    assert_eq!(
        view_of(&frame).owner_unit,
        *b"SECTOR2\0",
        "ownership is not reversed"
    );
}

// REQ: OA-UI-026
#[test]
fn every_entry_outcome_is_on_the_chain_and_an_append_failure_refuses_the_entry() {
    let (mut engine, mut frame, dir) = audited("outcomes");
    frame = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));
    assert_eq!(
        frame.controller_dispatches.last().unwrap().audit_sequence,
        Some(1),
        "the record exists before the entry took effect"
    );
    frame = enter(&mut engine, &frame, 4, 2, "ASSIGNED", Some("15000"));
    assert_eq!(view_of(&frame).assigned.a_ft, 31_000);
    frame = enter(&mut engine, &frame, 5, 1, "UNDO", None);
    assert_eq!(view_of(&frame).assigned.a_ft, 12_000);
    let record = EntryRecord {
        actor_unit: 2,
        identity: oa_display::interaction::FlightIdentity {
            gufi: FLIGHT.to_be_bytes(),
            aircraft_address: ADDRESS,
            centre: *b"ZAU1",
            plan_id: *PLAN.as_bytes().first_chunk::<12>().unwrap(),
        },
        intent: Intent::TakeHandoff(2),
        acted: None,
        prior: None,
        new_value: None,
        result: EntryResult::Expired,
        time_ns: u64::try_from(6 * SECOND).unwrap(),
        wall_ms: 1,
        monotonic_ns: 2,
    };
    assert_eq!(regional_record_entry(&mut engine, &record), Ok(Some(4)));

    let records = chain(&engine, &dir);
    assert_eq!(records.len(), 4);
    let texts: Vec<String> = records.iter().map(details).collect();
    assert!(texts[0].contains("result\tACCEPTED\n"), "{}", texts[0]);
    assert!(texts[0].contains("prior\t12000 FT\nnew\t31000 FT\n"));
    assert!(texts[0].contains("unit\t1\nauth\tPRINCIPAL UNAUTHENTICATED\n"));
    assert!(texts[0].contains(&format!("address\t{ADDRESS:06X}\n")));
    assert!(texts[0].contains("wall_ms\t") && texts[0].contains("monotonic_ns\t"));
    assert!(texts[1].contains("result\tREFUSED: "), "{}", texts[1]);
    assert!(texts[1].contains("prior\tNOT READ\n"));
    assert!(texts[2].contains("result\tUNDONE\n"));
    assert!(texts[2].contains("prior\t31000 FT\nnew\t12000 FT\n"));
    assert!(texts[3].contains("result\tEXPIRED\n"));
    for record in &records {
        assert_eq!(record.event.action, oa_audit_core::Action::ControllerEntry);
    }
    let _ = std::fs::remove_dir_all(dir);
}

// REQ: OA-UI-026
#[test]
fn a_chain_that_cannot_be_appended_to_leaves_the_flight_unchanged() {
    let (mut engine, frame) = ready(true);
    let (mut audit, dir) = audit_for("broken");
    audit.audit_log = dir.join("missing-directory").join("entry-audit.log");
    regional_set_entry_audit(&mut engine, audit);
    let frame = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));
    assert_eq!(view_of(&frame).assigned.a_ft, 12_000, "no record, no entry");
    assert_eq!(frame.controller_outcome, CommandOutcome::Refused);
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

// REQ: OA-UI-023, OA-UI-027
#[test]
fn replaying_a_script_with_undo_gives_identical_state() {
    let run = |name: &str| {
        let (mut engine, mut frame, dir) = audited(name);
        let mut results = Vec::new();
        for (second, operation, value) in [
            (3, "ASSIGNED", Some("31000")),
            (4, "UNDO", None),
            (5, "HO_OFFER", Some("2")),
            (6, "UNDO", None),
            (7, "UNDO", None),
        ] {
            frame = enter(&mut engine, &frame, second, 1, operation, value);
            results.push((
                result_of(&frame),
                frame.controller_dispatches.last().unwrap().preview.clone(),
            ));
        }
        let _ = std::fs::remove_dir_all(dir);
        (view_of(&frame), frame.controller_outcome, results)
    };
    let first = run("replay-a");
    assert_eq!(first, run("replay-b"));
    assert_eq!(
        first.2.last().unwrap().0,
        ENTRY_MESSAGES.undo_nothing,
        "the second undo has nothing left"
    );
    assert_eq!(first.2[0].1, "N123AB ALT 120 -> 310");
}

// REQ: OA-UI-022
#[test]
fn a_pending_take_is_returned_when_it_expires_and_cancel_says_whether_one_was_waiting() {
    use oa_regional_session::runtime::{
        regional_take_arm, regional_take_cancel, regional_take_expire,
    };
    let (mut engine, _) = ready(true);
    let identity = oa_display::interaction::FlightIdentity {
        gufi: FLIGHT.to_be_bytes(),
        aircraft_address: ADDRESS,
        centre: *b"ZAU1",
        plan_id: *PLAN.as_bytes().first_chunk::<12>().unwrap(),
    };
    let window = oa_display::interaction::TAKE_CONFIRM_MICROS;
    assert_eq!(regional_take_expire(&mut engine, 5 * window), None);
    assert!(!regional_take_cancel(&mut engine));

    regional_take_arm(&mut engine, identity, 4, 2, 1_000);
    assert_eq!(regional_take_expire(&mut engine, 1_000 + window - 1), None);
    let expired = regional_take_expire(&mut engine, 1_000 + window).expect("expired take");
    assert_eq!(
        (
            expired.identity,
            expired.generation,
            expired.unit,
            expired.since_micros
        ),
        (identity, 4, 2, 1_000)
    );
    assert_eq!(regional_take_expire(&mut engine, 1_000 + window), None);
    assert!(!regional_take_cancel(&mut engine));

    regional_take_arm(&mut engine, identity, 4, 2, 1_000);
    assert!(regional_take_cancel(&mut engine));
    assert!(!regional_take_cancel(&mut engine));
    assert_eq!(regional_take_expire(&mut engine, 1_000 + window), None);
}

// Derivation: a runtime that keeps no entry chain has nowhere to record an entry, so it refuses
// the entry by name before the flight changes (assigned altitude stays 12000), not after.
// REQ: OA-AUDIT-017, OA-UI-026
#[test]
fn a_runtime_with_no_entry_chain_refuses_a_flight_data_entry_by_name() {
    let (mut engine, frame) = ready(true);
    // `ready` lets fixtures take unaudited entries; a product runtime does not.
    let (mut product, confirmed) = seeded(runtime(), true);
    let refused = enter(&mut product, &confirmed, 3, 1, "ASSIGNED", Some("31000"));
    assert_eq!(
        view_of(&refused).assigned.a_ft,
        12_000,
        "no chain, no entry"
    );
    assert_eq!(refused.controller_outcome, CommandOutcome::Refused);
    let dispatch = refused.controller_dispatches.last().unwrap();
    assert_eq!(
        dispatch.refusal,
        oa_regional_session::commands::NO_ENTRY_CHAIN
    );
    assert_eq!(dispatch.result, "REFUSED: NO AUDIT CHAIN FOR THIS SESSION");
    assert_eq!(dispatch.audit_sequence, None);
    // The fixture runtime, which allows unaudited entries, still takes it.
    let taken = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));
    assert_eq!(view_of(&taken).assigned.a_ft, 31_000);
}

// Derivation: a log that names no rule for its entry records was written by a program that took an
// entry with no chain, so its replay takes it. The rule in a log ends that: the same entry in the
// same runtime is refused from the record on.
// REQ: OA-REG-077, OA-AUDIT-017
#[test]
fn an_entry_with_no_chain_is_taken_only_under_the_rule_of_a_log_that_names_none() {
    use oa_regional_session::input_log::{apply_input, LogInput};
    use oa_regional_session::input_log_audit::{AuditInput, EntryRule};
    use oa_regional_session::runtime::regional_set_entry_rule;
    for named in [false, true] {
        let (mut old, confirmed) = seeded(runtime(), true);
        regional_set_entry_rule(&mut old, EntryRule::Before);
        if named {
            apply_input(&mut old, &LogInput::Audit(AuditInput::EntryRule));
        }
        let frame = enter(&mut old, &confirmed, 3, 1, "ASSIGNED", Some("31000"));
        let feet = if named { 12_000 } else { 31_000 };
        assert_eq!(view_of(&frame).assigned.a_ft, feet, "named {named}");
    }
}

// Derivation: the chain cannot be appended to, so the entry is refused with no record (as before)
// and its refusal cannot be recorded either: one record lost, counted once, and the
// session takes the next frame.
// REQ: OA-AUDIT-018, OA-UI-026
#[test]
fn an_entry_record_that_cannot_be_written_is_counted_and_the_session_goes_on() {
    let (mut engine, frame) = ready(true);
    let (mut audit, dir) = audit_for("counted");
    audit.audit_log = dir.join("missing-directory").join("entry-audit.log");
    regional_set_entry_audit(&mut engine, audit);
    let frame = enter(&mut engine, &frame, 3, 1, "ASSIGNED", Some("31000"));
    let dispatch = frame.controller_dispatches.last().unwrap();
    assert_eq!(
        oa_regional_session::runtime::regional_entries_unrecorded(&engine),
        1
    );
    assert!(dispatch.refusal.contains("could not be audited"));
    let next = tick(&mut engine, 4, 5);
    assert_eq!(next.surveillance.tracks.len(), 1, "the picture goes on");
    let _ = std::fs::remove_dir_all(dir);
}
