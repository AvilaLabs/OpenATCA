//! The `PO` tag on the live scope: set from the point-outs open at the end of each cutoff, drawn
//! for the two positions in it and no other, and gone when the point-out ends or its flight does.

#![allow(clippy::indexing_slicing)]

use super::*;

pub(super) const TRACK_ADDRESS: u32 = 0x000abc;
const ONE: [u8; 8] = *b"SECTOR1\0";
const TWO: [u8; 8] = *b"SECTOR2\0";
const THREE: [u8; 8] = *b"SECTOR3\0";

pub(super) fn scan(second: i64) -> ReceiptBatch {
    let receipt_ns = second * surveillance::SECOND_NS;
    ReceiptBatch { route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events: vec![parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{second}\tSURVEILLANCE\t00000000000000000000000000000000\t{TRACK_ADDRESS:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\tN123AB\tACCURACY\t10000\t2000\t0\tOK"
        ))
        .expect("valid synthetic report")],
    }
}

/// The rows of flight `gufi` at `second`: its plan, a claim on `address`, its owner and callsign.
pub(super) fn flight_rows(
    second: i64,
    gufi: u128,
    address: u32,
    owner: &str,
) -> Vec<NormalizedEvent> {
    let receipt_ns = second * surveillance::SECOND_NS;
    [
        format!("FLIGHT\tPLAN\tPLAN{gufi:08}\t2"),
        "FLIGHT\tADDRESS".to_owned(),
        format!("FLIGHT\tOWNER\t{owner}"),
        "FLIGHT\tIDENTITY_PARTIAL\tN123AB\t-\t-".to_owned(),
    ]
    .iter()
    .zip(100 * u64::try_from(gufi).unwrap()..)
    .map(|(body, sequence)| {
        parse_event_line(&format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{gufi:032x}\t{address:06x}\tZAU\t{body}"
        ))
        .expect("valid synthetic flight row")
    })
    .collect()
}

pub(super) fn with_flights(second: i64, rows: Vec<NormalizedEvent>) -> ReceiptBatch {
    let mut batch = scan(second);
    batch.events.extend(rows);
    batch
}

fn runtime_for(unit: Option<[u8; 8]>, max_flights: usize) -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.scope_unit = unit;
    profile.max_flights = max_flights;
    runtime_with_profile_and_centre(profile, *b"ZAU\0")
}

/// A runtime with flight 1 (owner SECTOR1, plan `PLAN00000001`) on the track, after two scans.
pub(super) fn runtime_with_flight(unit: Option<[u8; 8]>) -> RegionalRuntime {
    let mut runtime = runtime_for(unit, 8192);
    regional_step(
        &mut runtime,
        &with_flights(1, flight_rows(1, 1, TRACK_ADDRESS, "SECTOR1")),
    )
    .expect("scan");
    regional_step(&mut runtime, &scan(2)).expect("scan");
    runtime
}

fn subject() -> oa_flight::PoSubject {
    oa_flight::PoSubject {
        gufi: 1,
        address: TRACK_ADDRESS,
        centre: *b"ZAU\0",
        plan_id: *b"PLAN00000001",
    }
}

fn open_one(runtime: &mut RegionalRuntime, now_ms: i64) {
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_request(&mut book, subject(), ONE, TWO, now_ms).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
}

fn tags(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("text rows")
        .into_iter()
        .filter(|row| row.text == "PO")
        .count()
}

fn open(runtime: &RegionalRuntime) -> usize {
    oa_flight::po_len(flight::flight_pointouts(&runtime.flights))
}

/// The tag rows drawn after three scans, with the point-out opened before the third.
fn tags_after(unit: Option<[u8; 8]>) -> usize {
    let mut runtime = runtime_with_flight(unit);
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(open(&runtime), 1);
    tags(&runtime)
}

// REQ: OA-DSP-141
#[test]
fn the_tag_is_drawn_on_the_two_positions_of_a_point_out_and_on_no_other() {
    assert_eq!(tags_after(Some(ONE)), 1, "the sending position");
    assert_eq!(tags_after(Some(TWO)), 1, "the receiving position");
    assert_eq!(tags_after(Some(THREE)), 0, "a third position");
    assert_eq!(tags_after(None), 0, "a scope with no position");
}

// REQ: OA-DSP-141
#[test]
fn the_tag_is_gone_the_cutoff_after_the_point_out_ends() {
    let mut runtime = runtime_with_flight(Some(TWO));
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(tags(&runtime), 1);
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_approve(&mut book, &subject(), &TWO, 3_500).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
    regional_step(&mut runtime, &scan(4)).expect("scan");
    assert_eq!(tags(&runtime), 0);
}

// REQ: OA-FLT-069
#[test]
fn a_cutoff_at_the_limit_expires_the_point_out_before_the_frame_is_drawn() {
    let limit = oa_flight::PO_TIMEOUT_MS / 1_000;
    let mut runtime = runtime_with_flight(Some(ONE));
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &scan(2 + limit - 1)).expect("scan");
    assert_eq!(open(&runtime), 1);
    regional_step(&mut runtime, &scan(2 + limit)).expect("scan");
    assert_eq!(open(&runtime), 0);
    assert_eq!(tags(&runtime), 0);
}

// A second flight that claims the address of the point-out puts a mark on a block that may be its
// own: the tag is not drawn while two claim it, and returns when one is left.
// REQ: OA-DSP-141
#[test]
fn the_tag_is_not_drawn_while_a_second_flight_claims_the_address() {
    let mut runtime = runtime_with_flight(Some(ONE));
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(tags(&runtime), 1);
    regional_step(
        &mut runtime,
        &with_flights(4, flight_rows(4, 2, TRACK_ADDRESS, "SECTOR1")),
    )
    .expect("a second claimant");
    assert_eq!(open(&runtime), 1, "the point-out is still open");
    assert_eq!(tags(&runtime), 0, "and marks no block");
}

/// The blocks that carry the word `PO`, beside `FP?` when the flight's plan is not shown.
fn marked(runtime: &RegionalRuntime) -> usize {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("text rows")
        .into_iter()
        .filter(|row| row.text.split(' ').any(|word| word == "PO"))
        .count()
}

/// The line that drops the plan of flight `gufi` at `second`.
fn drop_row(second: i64, gufi: u128) -> NormalizedEvent {
    let receipt_ns = second * surveillance::SECOND_NS;
    parse_event_line(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{}\tFLIGHT\t{gufi:032x}\t{TRACK_ADDRESS:06x}\tZAU\tFLIGHT\tDROP",
        100 * u64::try_from(gufi).unwrap() + 10
    ))
    .expect("valid synthetic drop")
}

// A dropped plan of the same address is no second claimant: the point-out on the flying flight
// keeps its mark. A point-out on a flight that is itself dropped keeps it while the flight is
// alone, and loses it while another claims the address.
// REQ: OA-DSP-141
// REQ: OA-REG-002
#[test]
fn a_dropped_plan_takes_no_mark_off_a_flying_flight_and_a_dropped_flight_shares_none() {
    let mut runtime = runtime_with_flight(Some(ONE));
    open_one(&mut runtime, 2_000);
    let rows = flight_rows(3, 2, TRACK_ADDRESS, "SECTOR1");
    regional_step(&mut runtime, &with_flights(3, rows)).expect("a second plan");
    assert_eq!((open(&runtime), marked(&runtime)), (1, 0), "two flying");
    regional_step(&mut runtime, &with_flights(4, vec![drop_row(4, 2)])).expect("dropped");
    assert_eq!((open(&runtime), marked(&runtime)), (1, 1), "one dropped");

    let mut runtime = runtime_with_flight(Some(ONE));
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &with_flights(3, vec![drop_row(3, 1)])).expect("dropped");
    assert_eq!((open(&runtime), marked(&runtime)), (1, 1), "alone");
    let rows = flight_rows(4, 2, TRACK_ADDRESS, "SECTOR1");
    regional_step(&mut runtime, &with_flights(4, rows)).expect("a flying claimant");
    assert_eq!((open(&runtime), marked(&runtime)), (1, 0), "beside one");
}

// The flight leaves the table (retired for a new one at capacity): its point-out ends.
// REQ: OA-FLT-071
#[test]
fn a_flight_retired_from_the_table_ends_its_point_out() {
    let mut runtime = runtime_for(Some(ONE), 1);
    regional_step(
        &mut runtime,
        &with_flights(1, flight_rows(1, 1, TRACK_ADDRESS, "SECTOR1")),
    )
    .expect("scan");
    regional_step(&mut runtime, &scan(2)).expect("scan");
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(open(&runtime), 1);
    let complete = parse_event_line(&format!(
        "v1\t4000000000\t4000000000\t900\tFLIGHT\t{:032x}\t{TRACK_ADDRESS:06x}\tZAU\tFLIGHT\tCOMPLETE",
        1
    ))
    .unwrap();
    let mut batch = scan(4);
    batch.events.push(complete);
    regional_step(&mut runtime, &batch).expect("complete");
    assert_eq!(
        open(&runtime),
        1,
        "a completed flight is still in the table"
    );
    regional_step(
        &mut runtime,
        &with_flights(5, flight_rows(5, 2, TRACK_ADDRESS + 1, "SECTOR1")),
    )
    .expect("a new flight retires the old one");
    assert_eq!(open(&runtime), 0);
    assert_eq!(tags(&runtime), 0);
}

/// The runtime's entry audit pointed at a directory that does not exist, so no record can be
/// appended and a point-out that should end stays open.
fn with_broken_audit(runtime: &mut RegionalRuntime) {
    runtime.entry_audit = Some(crate::alert_control::AlertControlAudit {
        audit_log: std::env::temp_dir()
            .join(format!("oa-po-no-such-dir-{}", std::process::id()))
            .join("entry-audit.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: crate::entry_audit::local_unit_registry().expect("registry"),
    });
}

// A point-out whose end cannot be recorded is still open, but its flight is no longer what it was
// asked about, so the scope does not draw its mark: the owner has moved, or the handoff state is
// not the one it was asked in.
// REQ: OA-FLT-071, OA-DSP-141
#[test]
fn a_point_out_that_should_have_ended_but_could_not_be_recorded_draws_no_tag() {
    // Control: the same point-out on an unchanged flight is drawn with the audit broken.
    let mut runtime = runtime_with_flight(Some(ONE));
    with_broken_audit(&mut runtime);
    open_one(&mut runtime, 2_000);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!((open(&runtime), tags(&runtime)), (1, 1), "unchanged");

    // A point-out whose sender is not the owner now (SECTOR2 asked, SECTOR1 owns): the owner has
    // changed since it was asked, and the scope of the position that receives it draws nothing.
    let mut runtime = runtime_with_flight(Some(ONE));
    with_broken_audit(&mut runtime);
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_request(&mut book, subject(), TWO, ONE, 2_000).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(open(&runtime), 1, "an end that is not recorded");
    assert_eq!(tags(&runtime), 0, "and it is not drawn");
    assert!(commands::pending_pointouts(&runtime.flights).is_empty());

    // A point-out asked in another handoff state than the flight holds now.
    let mut runtime = runtime_with_flight(Some(ONE));
    with_broken_audit(&mut runtime);
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_request_during(&mut book, subject(), ONE, TWO, oa_flight::HO_OFFERED, 2_000)
        .unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(open(&runtime), 1, "an end that is not recorded");
    assert_eq!(tags(&runtime), 0, "and it is not drawn");
}

// A flight that is in the table but holds no view for the centre of the point-out is told apart
// from one that is gone: the table lists it, and it has no ground to read. The sweep reads that
// pair to end the point-out as having no view (`NO VIEW AT THIS CENTRE`).
// REQ: OA-FLT-071
#[test]
fn a_flight_with_no_view_at_the_centre_is_listed_and_has_no_ground() {
    let runtime = runtime_with_flight(Some(ONE));
    let here = subject();
    assert!(flight::flight_pointout_listed(&runtime.flights, &here));
    assert!(flight::flight_pointout_ground(&runtime.flights, &here).is_some());
    let mut elsewhere = here;
    elsewhere.centre = *b"ZBW\0";
    assert!(flight::flight_pointout_listed(&runtime.flights, &elsewhere));
    assert!(flight::flight_pointout_ground(&runtime.flights, &elsewhere).is_none());
    let mut gone = here;
    gone.gufi = 99;
    assert!(!flight::flight_pointout_listed(&runtime.flights, &gone));
}

// The flight is in the table and holds a view for another centre only, so the point-out made
// at this centre ends through the session sweep with its own reason on the audit chain, and the
// scope draws no mark for it.
// REQ: OA-FLT-071, OA-DSP-141
#[test]
fn the_sweep_ends_a_point_out_on_a_flight_with_no_view_here_and_draws_no_tag() {
    let mut runtime = runtime_for(Some(ONE), 8192);
    let rows: Vec<NormalizedEvent> = flight_rows(1, 1, TRACK_ADDRESS, "SECTOR1")
        .into_iter()
        .map(|mut row| {
            row.centre = *b"ZBW\0";
            row
        })
        .collect();
    regional_step(&mut runtime, &with_flights(1, rows)).expect("scan");
    regional_step(&mut runtime, &scan(2)).expect("scan");
    let subject = subject();
    assert!(flight::flight_pointout_listed(&runtime.flights, &subject));
    assert!(flight::flight_pointout_ground(&runtime.flights, &subject).is_none());
    let dir = std::env::temp_dir().join(format!("oa-po-no-view-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).expect("create synthetic output directory");
    runtime.entry_audit = Some(crate::alert_control::AlertControlAudit {
        audit_log: dir.join("entry-audit.log"),
        checkpoint: oa_audit_core::genesis(),
        registry: crate::entry_audit::local_unit_registry().expect("registry"),
    });
    open_one(&mut runtime, 2_000);
    assert_eq!(open(&runtime), 1);
    regional_step(&mut runtime, &scan(3)).expect("scan");
    assert_eq!(open(&runtime), 0, "ended");
    assert_eq!(tags(&runtime), 0, "and not drawn");
    let audit = runtime.entry_audit.as_ref().expect("audit");
    let mut texts = Vec::new();
    oa_audit_log::shell::read_records(&audit.audit_log, audit.checkpoint, &mut |record| {
        texts.push(
            String::from_utf8_lossy(&record.event.details[..usize::from(record.event.details_len)])
                .into_owned(),
        );
    })
    .expect("the chain verifies");
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(
        texts[0].contains("result\tENDED: NO VIEW AT THIS CENTRE\n"),
        "{}",
        texts[0]
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A point-out of the flight as asked, but with one thing of `subject` or the book entry changed.
fn open_with(runtime: &mut RegionalRuntime, subject: oa_flight::PoSubject, handoff: u8) {
    let mut book = flight::flight_pointouts(&runtime.flights).clone();
    oa_flight::po_request_during(&mut book, subject, ONE, TWO, handoff, 2_000).unwrap();
    flight::flight_pointouts_set(&mut runtime.flights, book);
}

// A point-out whose end cannot be recorded is drawn only while every thing it was asked about is
// as it was: the plan, the address, the owner, the handoff state and exactly one claimant. Each
// case changes one, with the audit broken so the point-out stays open, and draws nothing; the
// control with nothing changed is drawn.
// REQ: OA-FLT-071, OA-DSP-141
#[test]
fn each_thing_a_point_out_was_asked_about_keeps_its_mark_off_when_it_changed() {
    let marks = |subject: oa_flight::PoSubject, handoff: u8, second_claimant: bool| {
        let mut runtime = runtime_with_flight(Some(ONE));
        if second_claimant {
            regional_step(
                &mut runtime,
                &with_flights(3, flight_rows(3, 2, TRACK_ADDRESS, "SECTOR1")),
            )
            .expect("a second flight claims the address");
        }
        with_broken_audit(&mut runtime);
        open_with(&mut runtime, subject, handoff);
        regional_step(&mut runtime, &scan(4)).expect("scan");
        assert_eq!(open(&runtime), 1, "the end is not recorded");
        commands::pending_pointouts(&runtime.flights).len()
    };
    let asked = subject();
    let mut plan = asked;
    plan.plan_id = *b"PLAN00000009";
    let mut address = asked;
    address.address = TRACK_ADDRESS + 1;
    assert_eq!(marks(asked, oa_flight::HO_NONE, false), 1, "control");
    assert_eq!(marks(plan, oa_flight::HO_NONE, false), 0, "plan");
    assert_eq!(marks(address, oa_flight::HO_NONE, false), 0, "address");
    assert_eq!(marks(asked, oa_flight::HO_OFFERED, false), 0, "handoff");
    assert_eq!(
        marks(asked, oa_flight::HO_NONE, true),
        0,
        "a second claimant"
    );
}

/// The strip rows of the frame that read `PO END NOT RECORDED`.
fn not_recorded_rows(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("text rows")
        .into_iter()
        .filter(|row| row.text.contains("PO END NOT RECORDED"))
        .map(|row| row.text)
        .collect()
}

// Two point-outs of one flight are stale, the first from a position the chain does not know (its
// record is refused) and the second from SECTOR2 (its record is written). The sweep goes on past
// the first: the second is ended on the chain, the first stays open, and the positions that are
// party to the first read the count on the strip while the other does not.
// REQ: OA-FLT-071, OA-DSP-141
#[test]
fn the_sweep_goes_on_past_a_failed_record_and_the_party_reads_the_count_on_the_strip() {
    let rows = |unit: Option<[u8; 8]>| {
        let mut runtime = runtime_with_flight(unit);
        let dir = std::env::temp_dir().join(format!(
            "oa-po-two-stale-{}-{}",
            std::process::id(),
            unit.map_or(0, |u| u[6])
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).expect("create synthetic output directory");
        runtime.entry_audit = Some(crate::alert_control::AlertControlAudit {
            audit_log: dir.join("entry-audit.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: crate::entry_audit::local_unit_registry().expect("registry"),
        });
        // Neither sender owns the flight (SECTOR1 does): both have gone stale.
        let mut book = flight::flight_pointouts(&runtime.flights).clone();
        oa_flight::po_request(&mut book, subject(), THREE, ONE, 2_000).unwrap();
        oa_flight::po_request(&mut book, subject(), TWO, THREE, 2_000).unwrap();
        flight::flight_pointouts_set(&mut runtime.flights, book);
        regional_step(&mut runtime, &scan(3)).expect("scan");
        let left: Vec<([u8; 8], [u8; 8])> =
            oa_flight::po_open(flight::flight_pointouts(&runtime.flights))
                .map(|open| (open.from, open.to))
                .collect();
        assert_eq!(left, [(THREE, ONE)], "the first stays, the second is ended");
        let audit = runtime.entry_audit.as_ref().expect("audit");
        let mut texts = Vec::new();
        oa_audit_log::shell::read_records(&audit.audit_log, audit.checkpoint, &mut |record| {
            texts.push(
                String::from_utf8_lossy(
                    &record.event.details[..usize::from(record.event.details_len)],
                )
                .into_owned(),
            );
        })
        .expect("the chain verifies");
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(
            texts[0].contains("result\tENDED: OWNER CHANGED\n") && texts[0].contains("unit\t2\n"),
            "{}",
            texts[0]
        );
        let _ = std::fs::remove_dir_all(dir);
        not_recorded_rows(&runtime)
    };
    assert_eq!(
        rows(Some(ONE)),
        ["PO END NOT RECORDED 1"],
        "the receiver of the first"
    );
    assert_eq!(
        rows(Some(THREE)),
        ["PO END NOT RECORDED 1"],
        "the sender of the first"
    );
    assert!(
        rows(Some(TWO)).is_empty(),
        "a position the first is not about"
    );
    assert!(rows(None).is_empty(), "a scope with no position");
}

// A proposed plan at the address of a point-out on a flight under way is not counted: the tag stays.
// REQ: OA-DSP-141, OA-FLT-090
#[test]
fn a_proposed_plan_takes_no_mark_off_a_flight_under_way() {
    let mut runtime = runtime_with_flight(Some(ONE));
    open_one(&mut runtime, 2_000);
    let receipt_ns = 3 * surveillance::SECOND_NS;
    let rows = ["PLAN\tPLAN00000002\t1", "ADDRESS"]
        .iter()
        .zip(201..)
        .map(|(operation, n)| {
            parse_event_line(&format!(
                "v1\t{receipt_ns}\t{receipt_ns}\t{n}\tFLIGHT\t{:032x}\t{TRACK_ADDRESS:06x}\tZAU\tFLIGHT\t{operation}",
                2
            ))
            .expect("flight line")
        })
        .collect();
    regional_step(&mut runtime, &with_flights(3, rows)).expect("a proposed plan");
    assert_eq!((open(&runtime), tags(&runtime)), (1, 1));
}
