//! The entry records no one waits for (the refusal of an entry, the late refusal of one recorded as
//! accepted, an expired take): one the chain does not take is counted on the strip, and the session
//! goes on (OA-AUDIT-018).

#![allow(clippy::indexing_slicing, clippy::panic)]

use super::pointout_tag_tests::{
    flight_rows, runtime_with_flight, scan, with_flights, TRACK_ADDRESS,
};
use super::*;
use oa_display::interaction::Intent;

/// A new directory for the chain of the test `name`.
pub(super) fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-unrecorded-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("create synthetic output directory");
    dir
}

/// The runtime of the point-out tests (flight 1 of SECTOR1, two scans), with its chain in `dir`.
pub(super) fn audited(dir: &std::path::Path) -> RegionalRuntime {
    let mut runtime = runtime_with_flight(None);
    regional_set_entry_audit(
        &mut runtime,
        crate::alert_control::AlertControlAudit {
            audit_log: dir.join("entry-audit.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: crate::entry_audit::local_unit_registry().expect("registry"),
        },
    );
    runtime
}

/// The scan at `second` with an entry of unit 1 on the flight, issued `age_ns` before it.
pub(super) fn entry_at(
    runtime: &RegionalRuntime,
    second: i64,
    age_ns: i64,
    intent: Intent,
) -> ReceiptBatch {
    let mut batch = scan(second);
    let mut event = flight_rows(second, 1, TRACK_ADDRESS, "SECTOR1")[0];
    event.source_ns = event.receipt_ns - age_ns;
    event.sequence = 1_000 * u64::try_from(second).unwrap();
    event.kind = crate::input::EventKind::Operator(crate::input::OperatorCommand {
        plan_id: *b"PLAN00000001",
        target_generation: runtime.views[0].generation,
        view_sequence: u32::try_from(runtime.frame_sequence).unwrap(),
        actor_unit: 1,
        intent,
    });
    batch.events.push(event);
    batch
}

/// The flight data gives flight 1 an altitude stamped 3.0 s, so an entry on it stamped earlier is
/// refused by the flight data and not before.
fn later_altitude(runtime: &mut RegionalRuntime) {
    let mut assigned = flight_rows(3, 1, TRACK_ADDRESS, "SECTOR1")[0];
    assigned.sequence = 3_000;
    assigned.kind =
        crate::input::EventKind::Flight(crate::input::FlightOperation::AssignAltitude {
            altitude_ft: 11_000,
        });
    regional_step(runtime, &with_flights(3, vec![assigned])).expect("the altitude's frame");
}

/// What the strip says of entry records that are not on the chain.
fn strip(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("text rows")
        .into_iter()
        .map(|row| row.text)
        .filter(|text| text.contains("ENTRY NOT AUDITED"))
        .collect()
}

/// The same count as the last frame gives it to a display.
fn published(runtime: &RegionalRuntime) -> Vec<String> {
    let frame = runtime.presentation_frame().expect("a frame");
    frame
        .statuses
        .iter()
        .filter(|status| status.kind == oa_display_interface::STATUS_ENTRY_NOT_AUDITED)
        .map(|status| status.text.as_str().to_owned())
        .collect()
}

/// The details of every record on the chain.
fn chain(runtime: &RegionalRuntime) -> Vec<String> {
    let audit = runtime.entry_audit.as_ref().expect("audit");
    let mut texts = Vec::new();
    oa_audit_log::shell::read_records(&audit.audit_log, audit.checkpoint, &mut |record| {
        let details = &record.event.details[..usize::from(record.event.details_len)];
        texts.push(String::from_utf8_lossy(details).into_owned());
    })
    .expect("the chain verifies");
    texts
}

fn expired_take() -> crate::entry_audit::EntryRecord<'static> {
    crate::entry_audit::EntryRecord {
        acted: None,
        actor_unit: 1,
        identity: oa_display::interaction::FlightIdentity {
            gufi: [0; 16],
            aircraft_address: TRACK_ADDRESS,
            centre: *b"ZAU\0",
            plan_id: *b"PLAN00000001",
        },
        intent: Intent::TakeHandoff(1),
        prior: None,
        new_value: None,
        result: crate::entry_audit::EntryResult::Expired,
        time_ns: 2_000_000_000,
        wall_ms: 1,
        monotonic_ns: 2,
    }
}

// Derivation: an entry stamped 2.9 s is admitted and its record lands; the flight data has the
// altitude of 3.0 s, so the entry is refused after its record, and that second record is lost at
// its flush. The strip says one from the next frame, and goes on saying it. The refusal of an
// answer that is not unit 1's to give adds nothing when it lands and makes two when it is lost. No
// step fails.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn a_late_refusal_lost_at_the_flush_is_counted_on_the_strip_and_the_session_goes_on() {
    let dir = scratch("late");
    let mut runtime = audited(&dir);
    regional_defer_entries(&mut runtime).expect("defer");
    later_altitude(&mut runtime);
    let batch = entry_at(
        &runtime,
        4,
        1_100_000_000,
        Intent::SetAssignedAltitude(15_000),
    );
    let frame = regional_step(&mut runtime, &batch).expect("the entry's frame");
    let ticket = frame.controller_dispatches[0].pending_ticket;
    regional_flush_chain(&mut runtime, 1, 0).expect("the entry's record lands");
    assert!(published(&runtime).is_empty(), "nothing is lost yet");
    let late = regional_apply_entry(&mut runtime, ticket.expect("a ticket")).expect("apply");
    assert!(late.result.starts_with("REFUSED: "), "{}", late.result);
    assert!(strip(&runtime).is_empty(), "nothing is lost yet");
    regional_flush_chain(&mut runtime, 1, 1).expect("the late refusal is lost");
    regional_step(&mut runtime, &scan(5)).expect("scan");
    assert_eq!(
        strip(&runtime),
        ["ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN"]
    );
    assert_eq!(published(&runtime), strip(&runtime));
    assert_eq!(chain(&runtime).len(), 1, "only the entry's own record");

    for (second, lost, expect) in [
        (6, 0, "ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN"),
        (8, 1, "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN"),
    ] {
        let batch = entry_at(&runtime, second, 0, Intent::ApprovePointOut(2));
        let frame = regional_step(&mut runtime, &batch).expect("a refused entry's frame");
        assert_eq!(
            frame.controller_dispatches[0].result,
            "REFUSED: OPERATOR UNIT HAS NO AUTHORITY FOR THIS REQUEST"
        );
        regional_flush_chain(&mut runtime, 1, lost).expect("the refusal's row");
        regional_step(&mut runtime, &scan(second + 1)).expect("scan");
        assert_eq!(strip(&runtime), [expect]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: without the deferral the entry's record and its late refusal are two appends of one
// step. The flight data has an altitude stamped 3.0 s and the entry is stamped 2.9 s, so the flight
// refuses it after its record; the directory goes as the first append lets go of the file, so the
// second append fails. The step goes on and the strip says one from that frame.
// REQ: OA-AUDIT-018, OA-UI-026
#[test]
fn a_late_refusal_the_step_cannot_append_is_counted_on_the_strip_and_the_session_goes_on() {
    let dir = scratch("late-inline");
    let mut runtime = audited(&dir);
    later_altitude(&mut runtime);
    let path = dir.join("entry-audit.log");
    let gone = dir.clone();
    crate::entry_audit::set_row_hook(
        &path,
        Some(std::sync::Arc::new(move |point: &str| {
            if point == "releasing" {
                let _ = std::fs::remove_dir_all(&gone);
            }
        })),
    );
    let batch = entry_at(
        &runtime,
        4,
        1_100_000_000,
        Intent::SetAssignedAltitude(15_000),
    );
    let frame = regional_step(&mut runtime, &batch).expect("the entry's frame");
    crate::entry_audit::set_row_hook(&path, None);
    let dispatch = &frame.controller_dispatches[0];
    assert!(dispatch.audit_sequence.is_some(), "recorded as accepted");
    assert_eq!(dispatch.result, "REFUSED: FLIGHT DATA REFUSED");
    assert_eq!(
        strip(&runtime),
        ["ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN"]
    );
    regional_step(&mut runtime, &scan(5)).expect("the session goes on");
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a session that defers its records takes no append on the step, so an expired take goes
// through the outbox like every other record: queued, on the chain at the flush, and counted on the
// strip when its row is lost.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn an_expired_take_of_a_deferred_session_reaches_the_chain_or_is_counted_on_the_strip() {
    let dir = scratch("take");
    let mut runtime = audited(&dir);
    regional_defer_entries(&mut runtime).expect("defer");
    regional_queue_entry(&mut runtime, &expired_take()).expect("queued");
    regional_flush_chain(&mut runtime, 1, 0).expect("the record lands");
    let records = chain(&runtime);
    assert_eq!(records.len(), 1);
    assert!(records[0].contains("result\tEXPIRED"), "{}", records[0]);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert!(strip(&runtime).is_empty(), "nothing is lost");
    regional_queue_entry(&mut runtime, &expired_take()).expect("queued");
    regional_flush_chain(&mut runtime, 1, 1).expect("the record is lost");
    regional_step(&mut runtime, &scan(4)).expect("scan");
    assert_eq!(
        strip(&runtime),
        ["ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the chain's directory does not exist, so an expired take cannot be recorded in a
// session that does not defer. The caller is told, the strip counts each, no step fails.
// REQ: OA-AUDIT-018
#[test]
fn an_expired_take_that_cannot_be_appended_is_counted_on_the_strip() {
    let dir = scratch("take-inline");
    let mut runtime = audited(&dir.join("missing"));
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert!(strip(&runtime).is_empty(), "nothing failed, no line");
    for (second, expect) in [
        (4, "ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN"),
        (5, "ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN"),
    ] {
        assert!(regional_record_entry(&mut runtime, &expired_take()).is_err());
        regional_step(&mut runtime, &scan(second)).expect("scan");
        assert_eq!(strip(&runtime), [expect]);
    }
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the chain cannot be written. The expired take is one lost write and one on the strip.
// The entry after it is two lost writes, its own record and its refusal's, and one more on the strip:
// the controller is told of the first, and no one waits for the second. So the chain's gap stands at
// three and the strip at two, and neither is wrong.
// REQ: OA-AUDIT-004, OA-AUDIT-018
#[test]
fn the_strip_and_the_chains_gap_count_different_things() {
    let dir = scratch("counts");
    let mut runtime = audited(&dir.join("missing"));
    let path = dir.join("missing").join("entry-audit.log");
    assert!(regional_record_entry(&mut runtime, &expired_take()).is_err());
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(crate::entry_audit::chain_gap(&path).1, 1);
    let batch = entry_at(&runtime, 4, 0, Intent::SetAssignedAltitude(15_000));
    let frame = regional_step(&mut runtime, &batch).expect("the entry's frame");
    let result = &frame.controller_dispatches[0].result;
    assert!(result.starts_with("REFUSED: "), "{result}");
    assert_eq!(
        strip(&runtime),
        ["ENTRY NOT AUDITED 2 - REPORT TO TECHNICIAN"]
    );
    assert_eq!(crate::entry_audit::chain_gap(&path).1, 3);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: the outbox holds MAX_OUTBOX rows and nothing flushes them here. The take after them
// cannot be queued and its caller is told; the refusal of a command that waited cannot either, and
// no one is there to tell. Each is counted, so the count is two.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn a_record_a_full_outbox_cannot_hold_is_counted() {
    let dir = scratch("full");
    let mut runtime = audited(&dir);
    regional_defer_entries(&mut runtime).expect("defer");
    for _ in 0..crate::entry_pending::MAX_OUTBOX {
        assert!(regional_queue_entry(&mut runtime, &expired_take()).is_ok());
    }
    assert_eq!(regional_entries_unrecorded(&runtime), 0);
    assert!(regional_queue_entry(&mut runtime, &expired_take()).is_err());
    assert_eq!(regional_entries_unrecorded(&runtime), 1);
    let (Some(audit), Some(pending)) = (
        runtime.entry_audit.as_mut(),
        runtime.pending_entries.as_mut(),
    ) else {
        panic!("a session that defers its records");
    };
    let event = crate::entry_audit::event_of(&audit.registry, &expired_take()).expect("event");
    let text = crate::entry_held::queue_refusal_event(audit, pending, Some(event), "too late");
    assert_eq!(text, "REFUSED: TOO LATE");
    assert_eq!(regional_entries_unrecorded(&runtime), 2);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: a command held behind another is checked for its time before its family sees it, and
// one that meets a full outbox is refused there too. Each is a refusal a controller was given, so it
// is on the chain like any other, or counted when the outbox cannot hold it.
// REQ: OA-AUDIT-018, OA-REG-116
#[test]
fn a_command_a_deferred_session_refuses_before_its_family_sees_it_leaves_a_refusal_record() {
    let dir = scratch("unseen");
    let mut runtime = audited(&dir);
    regional_defer_entries(&mut runtime).expect("defer");
    let view = |time_ns: i64| crate::liveview::ViewCommand {
        principal: 1,
        time_ns,
        request: crate::liveview::ViewRequest::Range { nm: 60 },
    };
    let waiting = regional_view_deferred(&mut runtime, &view(3_000_000_000));
    assert!(matches!(waiting, Admitted::Waiting(1)));
    // Behind one that waits, dated before the session clock (2 s): refused, and on the chain.
    let early = regional_view_deferred(&mut runtime, &view(1));
    assert!(matches!(early, Admitted::Done(Err(_))));
    let pending = runtime.pending_entries.as_ref().expect("table");
    assert_eq!((pending.outbox_len(), pending.unrecorded()), (2, 0));
    regional_flush_chain(&mut runtime, 2, 0).expect("both land");
    let records = chain(&runtime);
    assert!(records[1].contains("refused"), "{}", records[1]);
    regional_apply_entry_result(&mut runtime, 1).expect("the range takes effect");
    // The outbox full: the refusal cannot be queued either, and is counted.
    while regional_queue_entry(&mut runtime, &expired_take()).is_ok() {}
    assert_eq!(regional_entries_unrecorded(&runtime), 1, "the filler's own");
    let refused = regional_view_deferred(&mut runtime, &view(4_000_000_000));
    assert!(matches!(refused, Admitted::Done(Err(_))));
    assert_eq!(regional_entries_unrecorded(&runtime), 2);
    let _ = std::fs::remove_dir_all(dir);
}

// Derivation: under the rule of a log that names none, the same losses are neither counted nor
// drawn, no refusal row is made for a command refused before its family saw it, and a session with
// no chain takes an entry. The mark in the log brings the rule of today from there on.
// REQ: OA-REG-077, OA-AUDIT-017, OA-AUDIT-018
#[test]
fn the_old_rule_counts_nothing_and_the_mark_of_a_log_ends_it() {
    use crate::input_log_audit::{AuditInput, EntryRule};
    let dir = scratch("old-rule");
    let mut runtime = audited(&dir);
    assert_eq!(
        regional_entry_rule(&runtime),
        EntryRule::Now,
        "a live session"
    );
    regional_set_entry_rule(&mut runtime, EntryRule::Before);
    regional_defer_entries(&mut runtime).expect("defer");
    let before = pending_digest(&runtime);
    regional_queue_entry(&mut runtime, &expired_take()).expect("queued");
    regional_flush_chain(&mut runtime, 1, 1).expect("lost");
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert!(strip(&runtime).is_empty() && published(&runtime).is_empty());
    assert_eq!(regional_entries_unrecorded(&runtime), 0);
    let text = |runtime: &RegionalRuntime| {
        let mut bytes = Vec::new();
        let pending = runtime.pending_entries.as_ref().expect("table");
        pending.write_state(&mut |part| bytes.extend_from_slice(part));
        String::from_utf8_lossy(&bytes).into_owned()
    };
    assert!(!text(&runtime).contains("unrecorded"), "not in the state");
    assert_ne!(pending_digest(&runtime), before, "the rest of the state is");
    let copy = regional_checkpoint_clone(&runtime).expect("copy");
    assert_eq!(regional_entry_rule(&copy), EntryRule::Before);
    let mark = crate::input_log::LogInput::Audit(AuditInput::EntryRule);
    crate::input_log::apply_input(&mut runtime, &mark);
    assert!(text(&runtime).contains("unrecorded"));
    regional_step(&mut runtime, &scan(4)).expect("scan");
    assert_eq!(
        strip(&runtime),
        ["ENTRY NOT AUDITED 1 - REPORT TO TECHNICIAN"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn pending_digest(runtime: &RegionalRuntime) -> [u8; 32] {
    crate::input_log_state::pending_state_digest(runtime.pending_entries.as_ref().expect("table"))
}
