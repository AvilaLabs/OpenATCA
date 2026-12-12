//! The step applies a cutoff in place and has no copy to fall back on (OA-REG-018). Every refusal
//! that depends only on the input or on a capacity is decided before the first item is applied or
//! quarantined in-band; a failure after the first item fails the session.
use super::*;

const SECOND: i64 = surveillance::SECOND_NS;

fn tick(second: i64) -> ReceiptBatch {
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: second * SECOND,
        source_clock_regressions: 0,
        events: Vec::new(),
    }
}

fn batch(second: i64, mut events: Vec<NormalizedEvent>) -> ReceiptBatch {
    ReceiptBatch {
        route_text: crate::test_texts::compact(&mut events),
        receipt_ns: second * SECOND,
        source_clock_regressions: 0,
        events,
    }
}

fn position(second: i64, sequence: u64, address: u32) -> NormalizedEvent {
    let receipt_ns = second * SECOND;
    crate::test_texts::parse(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tSURVEILLANCE\t{:032x}\t{address:06x}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0",
        0
    ))
    .unwrap()
}

fn ground_unknown(second: i64, sequence: u64, address: u32) -> NormalizedEvent {
    let receipt_ns = second * SECOND;
    crate::test_texts::parse(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tSURVEILLANCE\t{:032x}\t{address:06x}\tZAU1\tGROUND_UNKNOWN",
        0
    ))
    .unwrap()
}

fn filed_route(second: i64, sequence: u64, gufi: u128) -> NormalizedEvent {
    let receipt_ns = second * SECOND;
    crate::test_texts::parse(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tROUTE\t{gufi:032x}\tABCDEF\tZAU1\tFILED_ROUTE\tPLAN00000001\tFIXB\tNOT A:ROUTE"
    ))
    .unwrap()
}

fn flight_line(second: i64, sequence: u64, gufi: u128, operation: &str) -> NormalizedEvent {
    let receipt_ns = second * SECOND;
    crate::test_texts::parse(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tFLIGHT\t{gufi:032x}\tABC10{}\tZAU1\tFLIGHT\t{operation}",
        gufi % 10
    ))
    .unwrap()
}

fn operator(second: i64, sequence: u64, source: SourceKind) -> NormalizedEvent {
    let mut event = position(second, sequence, 0xabc);
    event.kind = EventKind::Operator(crate::input::OperatorCommand {
        plan_id: *b"PLAN00000001",
        target_generation: 0,
        view_sequence: 0,
        actor_unit: 0,
        intent: oa_display::interaction::Intent::ClearInterimAltitude,
    });
    event.source = source;
    event
}

/// These tests assert the 256-event receipt group edge, so they run on the small edge profile.
fn runtime() -> RegionalRuntime {
    runtime_with_profile_and_centre(SMALL_EDGE_TEST_PROFILE, *b"ZAU1")
}

fn analysis_only() -> RegionalRuntime {
    let mut profile = SMALL_EDGE_TEST_PROFILE;
    profile.surveillance.render_scope = false;
    runtime_with_profile_and_centre(profile, *b"ZAU1")
}

/// Steps `refused` on one runtime and then `next` on it and on a control that never saw `refused`.
/// A refusal that changed nothing leaves the two frames equal, receipts and counters included.
fn refused_then_continued(
    build: impl Fn() -> RegionalRuntime,
    setup: &[ReceiptBatch],
    refused: &ReceiptBatch,
    next: &ReceiptBatch,
) -> String {
    let mut engine = build();
    let mut control = build();
    for batch in setup {
        regional_step(&mut engine, batch).unwrap();
        regional_step(&mut control, batch).unwrap();
    }
    let error = regional_step(&mut engine, refused).unwrap_err();
    assert!(!engine.failed, "{error}");
    let actual = regional_step(&mut engine, next).unwrap();
    let expected = regional_step(&mut control, next).unwrap();
    assert_eq!(actual, expected, "{error}");
    error
}

// REQ: OA-REG-018
#[test]
fn no_class_i_or_ii_condition_poisons_the_session() {
    let next = batch(3, vec![position(3, 1, 0xabc)]);
    let first = || vec![tick(1)];

    // A clock that disagrees with its batch, after an item that would have been applied.
    let mut skewed = position(2, 2, 0xabd);
    skewed.receipt_ns += 1;
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(2, vec![position(2, 1, 0xabc), skewed]),
        &next,
    );
    assert_eq!(error, "malformed receipt batch");

    // An operator request in the analysis-only profile.
    let error = refused_then_continued(
        analysis_only,
        &first(),
        &batch(
            2,
            vec![position(2, 1, 0xabc), operator(2, 2, SourceKind::Flight)],
        ),
        &next,
    );
    assert_eq!(
        error,
        "operator requests are unavailable in the analysis-only replay profile"
    );

    // An operator request from the wrong source, which the flight adapter refuses.
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(
            2,
            vec![
                position(2, 1, 0xabc),
                operator(2, 2, SourceKind::Surveillance),
            ],
        ),
        &next,
    );
    assert_eq!(error, "flight adapter preflight: WrongSourceKind");

    // An item from a source that has no quarantine (one past the limit is no longer a refusal: the
    // source loses its own excess, OA-TRK-451).
    let mut weather = position(2, 1, 0xabd);
    weather.source = SourceKind::Weather;
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(2, vec![position(2, 1, 0xabc), weather]),
        &next,
    );
    assert_eq!(
        error,
        "this runtime transaction slice has no quarantine source mapping"
    );

    // A phase candidate the surveillance stage refuses, behind an item that would have been applied.
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(
            2,
            vec![position(2, 1, 0xabc), {
                let mut event = ground_unknown(2, 2, 0xabd);
                event.identity.aircraft_address = 0;
                event
            }],
        ),
        &next,
    );
    assert_eq!(error, "surveillance adapter preflight: InvalidPosition");

    // A refused item whose source has no quarantine queue.
    let mut weather = position(2, 2, 0xabd);
    weather.source = SourceKind::Weather;
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(2, vec![position(2, 1, 0xabc), weather]),
        &next,
    );
    assert_eq!(
        error,
        "this runtime transaction slice has no quarantine source mapping"
    );

    // A filed route without a full flight key is no longer a step refusal: it is set aside alone
    // (see `a_filed_route_without_a_full_key_is_quarantined_and_its_batch_commits`).

    // A frame time off the second grid and one more than a minute after the last frame.
    let error = refused_then_continued(
        runtime,
        &first(),
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 2 * SECOND + 500_000_000,
            source_clock_regressions: 0,
            events: vec![{
                let mut event = position(2, 1, 0xabc);
                event.receipt_ns = 2 * SECOND + 500_000_000;
                event.input_receipt_ns = event.receipt_ns;
                event.source_ns = event.receipt_ns;
                event
            }],
        },
        &next,
    );
    assert_eq!(
        error,
        "frame receipt does not match the selected time resolution"
    );
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(62, vec![position(62, 1, 0xabc)]),
        // Exactly a minute after the last frame is still admitted.
        &batch(61, vec![position(61, 1, 0xabc)]),
    );
    assert_eq!(error, "frame gap must be positive and at most 60 seconds");
    // A second frame at the same time is not after the last one.
    let error = refused_then_continued(
        runtime,
        &first(),
        &batch(1, vec![position(1, 1, 0xabc)]),
        &next,
    );
    assert_eq!(error, "frame gap must be positive and at most 60 seconds");
}

// REQ: OA-REG-018
#[test]
fn a_full_route_fence_table_refuses_the_cutoff_before_its_first_item() {
    let build = || {
        let mut engine = runtime();
        let key = oa_flight::trajectory::FlightKey {
            gufi: 1_u128.to_be_bytes(),
            aircraft_address: 0x00ab_cdef,
            centre: *b"ZAU1",
            plan_id: *b"PLAN00000001",
        };
        engine.routes.route_refusals.resize(
            route::MAX_ROUTE_REVISIONS,
            route::RouteRefusalFence {
                key,
                source_ms: Some(1),
                available_ms: 1,
                message_id: 1,
                attempted_text_sha256: [0; 32],
                reason: REASON_INPUT_INVALID,
            },
        );
        engine
    };
    let error = refused_then_continued(
        build,
        &[tick(1)],
        &batch(2, vec![position(2, 1, 0xabc), filed_route(2, 1, 1)]),
        &batch(3, vec![position(3, 1, 0xabc)]),
    );
    assert_eq!(error, "route revision/fence capacity exhausted");
}

// REQ: OA-REG-018
#[test]
fn the_last_free_route_fence_row_still_admits_the_cutoff() {
    let mut engine = runtime();
    let key = oa_flight::trajectory::FlightKey {
        gufi: 1_u128.to_be_bytes(),
        aircraft_address: 0x00ab_cdef,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000001",
    };
    engine.routes.route_refusals.resize(
        route::MAX_ROUTE_REVISIONS - 1,
        route::RouteRefusalFence {
            key,
            source_ms: Some(1),
            available_ms: 1,
            message_id: 1,
            attempted_text_sha256: [0; 32],
            reason: REASON_INPUT_INVALID,
        },
    );
    let frame = regional_step(&mut engine, &batch(1, vec![filed_route(1, 1, 1)])).unwrap();
    assert_eq!(frame.quarantine.records.len(), 1);
    assert_eq!(
        engine.routes.route_refusals.len(),
        route::MAX_ROUTE_REVISIONS
    );
    assert!(!engine.failed);
}

// REQ: OA-REG-018
#[test]
fn a_frame_ring_length_is_not_a_stop_on_the_frames_a_session_takes() {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_frames = 2;
    let mut engine = runtime_with_profile_and_centre(profile, *b"ZAU1");
    for second in 1..=6 {
        regional_step(&mut engine, &tick(second)).unwrap();
        assert!(!engine.failed);
    }
    assert_eq!(engine.frame_sequence, 6);
}

// REQ: OA-REG-018
#[test]
fn a_new_flight_key_with_no_room_in_the_ledger_is_quarantined_not_refused_as_a_step() {
    let mut engine = runtime_with_flight_capacity(1);
    let plan = flight_line(1, 1, 1, "PLAN\tPLAN00000001\t2");
    regional_step(&mut engine, &batch(1, vec![plan])).unwrap();
    assert_eq!(engine.known_flights.len(), 1);
    let refused_before = flight::flight_driver_report(&engine.flights)
        .adapter
        .output_capacity_refusals;

    // Not a plan, so the flight table does not refuse it; the ledger has no row for a new key.
    let frame = regional_step(
        &mut engine,
        &batch(
            2,
            vec![position(2, 1, 0xabc), flight_line(2, 1, 2, "DEPART")],
        ),
    )
    .unwrap();
    assert!(!engine.failed);
    assert_eq!(frame.quarantine.records.len(), 1);
    let record = frame.quarantine.records.first().unwrap();
    assert_eq!(record.item_index, 1);
    assert_eq!(record.reasons.0, REASON_RESOURCE_LIMIT);
    assert_eq!(engine.known_flights.len(), 1);
    assert_eq!(
        flight::flight_driver_report(&engine.flights)
            .adapter
            .output_capacity_refusals,
        refused_before + 1
    );
    assert_eq!(frame.input.input_events, 2);
}

fn seeded_for_clear() -> RegionalRuntime {
    let mut engine = runtime();
    for second in 1..=2 {
        regional_step(
            &mut engine,
            &batch(second, vec![position(second, 1, 0xabc)]),
        )
        .unwrap();
    }
    engine
}

fn positions_then_clear(second: i64, positions: usize) -> ReceiptBatch {
    let mut events: Vec<NormalizedEvent> = (0..positions)
        .map(|index| position(second, 1 + index as u64, 0x1000 + index as u32))
        .collect();
    events.push(ground_unknown(second, 1 + positions as u64, 0xabc));
    batch(second, events)
}

// REQ: OA-REG-018
#[test]
fn an_applicable_clear_past_a_full_group_is_refused_and_counted_not_the_step() {
    let limit = MAX_EVENTS_PER_RECEIPT;
    let mut engine = seeded_for_clear();
    let frame = regional_step(&mut engine, &positions_then_clear(3, limit)).unwrap();
    assert!(!engine.failed);
    assert_eq!(regional_over_budget_refusals(&engine), 1);
    assert_eq!(frame.input.input_events as usize, limit);
    assert_eq!(frame.cutoff_audit.measurement_events, limit as u64);
    assert_eq!(frame.cutoff_audit.clear_events, 0);
    assert_eq!(frame.surveillance.ground_transitions_applied, 0);

    // One slot fewer fills the group exactly: the clear is admitted and nothing is refused.
    let mut engine = seeded_for_clear();
    let frame = regional_step(&mut engine, &positions_then_clear(3, limit - 1)).unwrap();
    assert_eq!(regional_over_budget_refusals(&engine), 0);
    assert_eq!(frame.input.input_events as usize, limit);
    assert_eq!(frame.cutoff_audit.measurement_events, limit as u64 - 1);
    assert_eq!(frame.cutoff_audit.clear_events, 1);
}

// REQ: OA-REG-018
#[test]
fn a_failure_after_the_first_item_fails_the_session_and_serves_nothing() {
    let mut engine = runtime();
    regional_step(&mut engine, &tick(1)).unwrap();
    // An inconsistent key ledger is an invariant failure, not input: it is found at the flight
    // item, after the position before it has been applied.
    engine.known_flights = vec![
        KnownFlight {
            key: oa_flight::key_gufi(9),
            last_consumed_receipt_ns: None,
        };
        flight::MAX_OFFLINE_DRIVER_FLIGHTS + 1
    ];
    let error = regional_step(
        &mut engine,
        &batch(
            2,
            vec![
                position(2, 1, 0xabc),
                flight_line(2, 1, 1, "PLAN\tPLAN00000001\t2"),
            ],
        ),
    )
    .unwrap_err();
    assert_eq!(error, "flight-key retirement scan exceeded its C7 bound");
    assert!(engine.failed);
    assert_eq!(
        regional_step(&mut engine, &tick(3)).unwrap_err(),
        "session failed; reconstruct from the admitted input prefix"
    );
    assert_eq!(
        regional_pixels(&engine).unwrap_err(),
        "no publishable frame after session failure"
    );
}

// Derivation: a second whose only event is a ground report of an aircraft with no track does not
// apply to anything, so the cutoff publishes no frame of its own. A console still shows every
// second, so `regional_step_second` takes the clock tick of the same receipt time, and the result
// must be what a second with no events at all gives: the clock at that second and the tracks as
// they coast. The control runs the same seconds with an empty cutoff at the third.
// REQ: OA-REG-018
#[test]
fn a_cutoff_of_only_non_applicable_candidates_is_stepped_as_its_clock_tick() {
    let mut candidates = runtime();
    let mut control = runtime();
    for engine in [&mut candidates, &mut control] {
        regional_step(engine, &batch(1, vec![position(1, 1, 0xabc)])).unwrap();
        regional_step(engine, &batch(2, vec![position(2, 2, 0xabc)])).unwrap();
    }
    let only_ground = batch(3, vec![ground_unknown(3, 3, 0xdef)]);
    assert!(
        regional_step_optional(&mut candidates.checkpoint_clone().unwrap(), &only_ground)
            .unwrap()
            .is_none()
    );
    let frame = regional_step_second(&mut candidates, &only_ground).unwrap();
    let expected = regional_step(&mut control, &tick(3)).unwrap();
    assert_eq!(frame.surveillance.time_ns, 3 * SECOND);
    assert_eq!(frame.surveillance.time_ns, expected.surveillance.time_ns);
    assert_eq!(
        format!("{:?}", frame.surveillance.tracks),
        format!("{:?}", expected.surveillance.tracks)
    );
    assert!(!frame.surveillance.tracks.is_empty());
    assert_eq!(
        frame.surveillance.frame_sha256,
        expected.surveillance.frame_sha256
    );
    // The next second runs on from it, as it does from the control.
    let next =
        regional_step_second(&mut candidates, &batch(4, vec![position(4, 4, 0xabc)])).unwrap();
    let next_control = regional_step(&mut control, &batch(4, vec![position(4, 4, 0xabc)])).unwrap();
    assert_eq!(
        next.surveillance.frame_sha256,
        next_control.surveillance.frame_sha256
    );
    // A cutoff with an applicable event is the plain step.
    assert!(!candidates.failed);
}

// REQ: OA-REG-018
#[test]
fn a_source_only_phase_cutoff_off_the_second_grid_is_not_refused_and_a_frame_is() {
    let off_grid = 5 * SECOND + 500_000_000;
    let mut unmatched = ground_unknown(5, 1, 0xabc);
    unmatched.receipt_ns = off_grid;
    unmatched.input_receipt_ns = off_grid;
    unmatched.source_ns = off_grid;
    let phase_only = ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: off_grid,
        source_clock_regressions: 0,
        events: vec![unmatched],
    };
    let mut engine = runtime();
    regional_step(&mut engine, &tick(1)).unwrap();
    assert!(regional_step_optional(&mut engine, &phase_only)
        .unwrap()
        .is_none());

    // The same instant with no items at all would publish a frame, so it is refused up front.
    let empty = ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: off_grid,
        source_clock_regressions: 0,
        events: Vec::new(),
    };
    assert_eq!(
        regional_step(&mut engine, &empty).unwrap_err(),
        "frame receipt does not match the selected time resolution"
    );
    assert!(!engine.failed);

    // A non-phase item publishes a frame too.
    let mut moved = position(5, 1, 0xabc);
    moved.receipt_ns = off_grid;
    moved.input_receipt_ns = off_grid;
    moved.source_ns = off_grid;
    assert_eq!(
        regional_step(
            &mut engine,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: off_grid,
                source_clock_regressions: 0,
                events: vec![moved],
            }
        )
        .unwrap_err(),
        "frame receipt does not match the selected time resolution"
    );
}

// REQ: OA-REG-018
#[test]
fn an_applicable_or_a_stale_phase_candidate_decides_whether_the_frame_begins() {
    let off_grid = 5 * SECOND + 500_000_000;
    let at_off_grid = |mut event: NormalizedEvent| {
        event.receipt_ns = off_grid;
        event.input_receipt_ns = off_grid;
        event.source_ns = off_grid;
        ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: off_grid,
            source_clock_regressions: 0,
            events: vec![event],
        }
    };
    let mut engine = seeded_for_clear();
    // Live track, newer evidence than this clear's source time: stale, no frame.
    let mut stale = ground_unknown(5, 1, 0xabc);
    stale.receipt_ns = off_grid;
    stale.input_receipt_ns = off_grid;
    stale.source_ns = 1;
    stale.sequence = 1;
    let stale_batch = ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: off_grid,
        source_clock_regressions: 0,
        events: vec![stale],
    };
    assert!(regional_step_optional(&mut engine, &stale_batch)
        .unwrap()
        .is_none());
    assert_eq!(
        regional_last_cutoff_audit(&engine).non_applicable_phase_events,
        1
    );
    // Live track, newer clear: applicable, so the frame must begin and the off-grid time refuses.
    assert_eq!(
        regional_step_optional(&mut engine, &at_off_grid(ground_unknown(5, 1, 0xabc))).unwrap_err(),
        "frame receipt does not match the selected time resolution"
    );
    assert!(!engine.failed);
}

// REQ: OA-REG-018, OA-TRK-451
#[test]
fn the_receipt_group_boundary_admits_exactly_its_limit_of_critical_items() {
    let limit = MAX_EVENTS_PER_RECEIPT as u64;
    // Phase candidates never count towards the refusal: a limit of positions and 300 unmatched
    // clears is admitted, one more position is not.
    let mut events: Vec<NormalizedEvent> = (1..=limit)
        .map(|sequence| position(1, sequence, 0xabc))
        .collect();
    events.extend((1..=300u64).map(|offset| ground_unknown(1, limit + offset, 0xfff)));
    let mut engine = runtime();
    let frame = regional_step(&mut engine, &batch(1, events)).unwrap();
    assert_eq!(frame.input.input_events as u64, limit);
    assert_eq!(frame.cutoff_audit.non_applicable_phase_events, 300);

    // One position over the limit is that source's own excess: 256 are taken, one is refused, and the
    // feed says so (OA-TRK-451).
    let mut engine = runtime();
    let events = (1..=limit + 1)
        .map(|sequence| position(1, sequence, 0xabc))
        .collect();
    let frame = regional_step(&mut engine, &batch(1, events)).unwrap();
    assert_eq!(frame.input.input_events as u64, limit);
    assert_eq!(
        track_feed(&frame),
        oa_display::core::safety::FeedState::RejectedInput { count: 1 }
    );
}

fn track_feed(frame: &RegionalFrame) -> oa_display::core::safety::FeedState {
    frame
        .surveillance
        .feeds
        .iter()
        .find(|feed| feed.name == *b"TRACK\0\0\0")
        .unwrap()
        .state
}

// Derivation: 5,000 positions and one route item in one cutoff of limit 256. The route item asks for 1
// and the positions get what is left, 255; the route item is not refused for the flood and its feed is
// not marked. The positions' feed is, with the 4,745 refused. A second cutoff within the limit takes
// everything, and the feed returns to live after 10 s.
// REQ: OA-TRK-451
#[test]
fn a_flooding_source_loses_only_its_own_excess_and_the_others_are_taken() {
    let mut engine = runtime();
    let mut events: Vec<NormalizedEvent> = (1..=5_000u64)
        .map(|sequence| position(1, sequence, 0xabc))
        .collect();
    events.push(filed_route(1, 1, 7));
    let frame = regional_step(&mut engine, &batch(1, events)).unwrap();
    assert_eq!(frame.input.source_events, [255, 0, 1, 0, 0]);
    assert_eq!(
        track_feed(&frame),
        oa_display::core::safety::FeedState::RejectedInput { count: 4_745 }
    );
    let route_feed = frame
        .surveillance
        .feeds
        .iter()
        .find(|feed| feed.name == *b"ROUTE\0\0\0")
        .unwrap();
    assert!(!matches!(
        route_feed.state,
        oa_display::core::safety::FeedState::RejectedInput { .. }
    ));
    // Within the limit nothing is refused; the notice stays for ten seconds and then goes.
    let again = regional_step(&mut engine, &batch(2, vec![position(2, 5_001, 0xabc)])).unwrap();
    assert_eq!(again.input.input_events, 1);
    assert_eq!(
        track_feed(&again),
        oa_display::core::safety::FeedState::RejectedInput { count: 4_745 }
    );
    for second in 3..=12 {
        regional_step(
            &mut engine,
            &batch(second, vec![position(second, 5_000 + second as u64, 0xabc)]),
        )
        .unwrap();
    }
    let later = regional_step(&mut engine, &batch(13, vec![position(13, 6_000, 0xabc)])).unwrap();
    assert_eq!(
        track_feed(&later),
        oa_display::core::safety::FeedState::Live
    );
}

fn refused_input_notice_with_rows_for_test(lines: &[String]) -> Option<String> {
    refused_input_notice_with_rows(lines, None, 0)
}

// REQ: OA-REG-071
#[test]
fn the_strip_line_names_the_flight_and_the_reason_and_is_absent_when_nothing_was_refused() {
    assert_eq!(refused_input_notice_with_rows_for_test(&[]), None);
    let route = filed_route(1, 1, 7);
    assert_eq!(
        refused_item_line(&route, oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID),
        "PLAN00000001 ROUTE REFUSED"
    );
    assert_eq!(
        refused_item_line(&route, oa_quarantine::REASON_WAYPOINT_NAME_AMBIGUOUS),
        "PLAN00000001 AMBIGUOUS FIX"
    );
    let line = refused_item_line(&route, oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID);
    assert_eq!(
        refused_input_notice_with_rows_for_test(std::slice::from_ref(&line)).as_deref(),
        Some("REFUSED PLAN00000001 ROUTE REFUSED")
    );
    assert_eq!(
        refused_input_notice_with_rows_for_test(&[line.clone(), line.clone(), line]).as_deref(),
        Some("REFUSED PLAN00000001 ROUTE REFUSED +2")
    );
    // A flight operation is named by its aircraft.
    let operation = flight_line(1, 1, 7, "ADDRESS");
    assert_eq!(
        refused_item_name(&operation),
        format!("{:06X}", operation.identity.aircraft_address)
    );
}

// REQ: OA-REG-071
#[test]
fn a_filed_route_without_a_full_key_is_quarantined_and_its_batch_commits() {
    let mut engine = runtime();
    regional_step(&mut engine, &tick(1)).unwrap();
    let mut keyless = filed_route(2, 1, 1);
    keyless.identity.flight_gufi = 0;
    let frame =
        regional_step(&mut engine, &batch(2, vec![position(2, 1, 0xabc), keyless])).unwrap();
    assert!(!engine.failed);
    assert_eq!(frame.quarantine.records.len(), 1);
    assert_eq!(
        frame.quarantine.records.first().unwrap().reasons.0,
        oa_quarantine::REASON_INPUT_INVALID
    );
    // The healthy neighbour was applied in the same frame.
    assert_eq!(frame.quarantine.source_stats[1].accepted, 1);
}

/// A forged address's position, the first of its pair half a second before the cutoff.
fn forged_position(second: i64, sequence: u64, address: u32, early: bool) -> NormalizedEvent {
    let receipt_ns = second * SECOND;
    let source_ns = if early {
        receipt_ns - SECOND / 2
    } else {
        receipt_ns
    };
    crate::test_texts::parse(&format!(
        "v1\t{receipt_ns}\t{source_ns}\t{sequence}\tSURVEILLANCE\t{:032x}\t{address:06x}\tZAU1\tPOS\t410000000\t-870000000\t10000\t0\t0\t0",
        0
    ))
    .unwrap()
}

/// `seconds` cutoffs of `pairs` forged addresses with two reports each, all on one spot, through the
/// regional step on the 12,288-place scale profile, which takes at most 8,192 of them a cutoff.
/// Returns the slowest frame, in milliseconds, and the frames drawn as the raw picture.
fn full_profile_flood_through_the_step(seconds: i64, pairs: u32) -> (u128, u64, u32) {
    crate::stage_clock::set_enabled(true);
    let ca_stage = crate::stage_clock::stage_index(crate::stage_clock::Stage::ConflictAlert);
    let mut slowest_ca_ms = 0u64;
    let mut engine = runtime_with_profile_and_centre(RegionalRunProfile::scale_tracks(), *b"ZAU1");
    let (mut slowest, mut raw, mut sequence) = (0u128, 0u32, 0u64);
    for second in 1..=seconds {
        let mut events = Vec::with_capacity(2 * pairs as usize);
        for k in 0..pairs {
            let address = 0x100000 + u32::try_from(second - 1).unwrap() * pairs + k;
            for early in [true, false] {
                sequence += 1;
                events.push(forged_position(second, sequence, address, early));
            }
        }
        crate::stage_clock::begin_step();
        let started = std::time::Instant::now();
        let frame = regional_step(&mut engine, &batch(second, events)).unwrap();
        slowest = slowest.max(started.elapsed().as_millis());
        let ca_ns = crate::stage_clock::take()
            .get(ca_stage)
            .copied()
            .unwrap_or(0);
        slowest_ca_ms = slowest_ca_ms.max(ca_ns / 1_000_000);
        assert_eq!(
            usize::from(frame.input.input_events),
            8_192.min(2 * pairs as usize)
        );
        if surveillance::surveillance_raw_fallback(&engine.surveillance).is_active() {
            raw += 1;
        }
    }
    (slowest, slowest_ca_ms, raw)
}

// Three cutoffs of 4,000 pairs: the receipt trim keeps 8,192 of the 8,000, so none is lost here;
// the frame does not step down.
// REQ: OA-TRK-451, OA-DSP-146, OA-CA-073
#[test]
#[ignore = "full profile: run by the flood-measure workflow in a release build"]
fn a_pairs_flood_through_the_step_on_the_full_profile_is_quick_and_never_steps_down() {
    let (slowest_ms, ca_ms, raw) = full_profile_flood_through_the_step(3, 5_000);
    eprintln!(
        "slowest frame {slowest_ms} ms, slowest conflict alert stage {ca_ms} ms, raw frames {raw}"
    );
    assert_eq!(raw, 0);
}

// The 300 s of the requirement: 10,000 pairs a second, 20,000 events a cutoff cut to 8,192 by the
// receipt trim. Prints the slowest frame in milliseconds.
// REQ: OA-TRK-451, OA-DSP-146, OA-TRK-450, OA-CA-073
#[test]
#[ignore = "300 s on the full profile: run by the flood-measure workflow in a release build"]
fn a_300_second_pairs_flood_through_the_step_never_steps_the_scope_down() {
    let (slowest_ms, ca_ms, raw) = full_profile_flood_through_the_step(300, 10_000);
    eprintln!(
        "slowest frame {slowest_ms} ms, slowest conflict alert stage {ca_ms} ms, raw frames {raw}"
    );
    assert_eq!(raw, 0);
}

/// The reserved and used bytes of every structure of the runtime, summed.
fn runtime_rows(engine: &RegionalRuntime) -> Vec<(String, u64, u64)> {
    let mut rows = crate::scale_memory::Rows::default();
    engine.memory_rows(&mut rows);
    rows.rows()
        .iter()
        .map(|row| {
            (
                format!("{} / {}", row.holder, row.name),
                row.reserved_bytes,
                row.used_bytes,
            )
        })
        .collect()
}

fn runtime_bytes(engine: &RegionalRuntime) -> (u64, u64) {
    let mut rows = crate::scale_memory::Rows::default();
    engine.memory_rows(&mut rows);
    rows.rows().iter().fold((0, 0), |(reserved, used), row| {
        (reserved + row.reserved_bytes, used + row.used_bytes)
    })
}

// REQ: OA-REG-097
#[test]
fn three_hours_of_one_second_frames_run_on_the_console_profile_with_no_stop_and_flat_memory() {
    let mut engine = runtime_with_profile_and_centre(OPERATOR_REGIONAL_RUN_PROFILE, *b"ZAU1");
    crate::runtime::regional_enable_synthetic_msaw(&mut engine).unwrap();
    // Past the 512 frames the profile used to stop at, to three hours and a minute.
    let last = 3 * 3_600 + 60;
    let mut at_warm_up = None;
    let mut rows_then = Vec::new();
    for second in 1..=last {
        let address = 0x00ab_c000 + (second % 3) as u32;
        let events = vec![position(second, second as u64, address)];
        regional_step(&mut engine, &batch(second, events)).unwrap();
        if second == 1_000 {
            at_warm_up = Some(runtime_bytes(&engine));
            rows_then = runtime_rows(&engine);
        }
    }
    assert!(!engine.failed);
    assert_eq!(engine.frame_sequence, last as u64);
    let grew: Vec<_> = runtime_rows(&engine)
        .into_iter()
        .zip(rows_then)
        .filter(|(now, then)| now.1 != then.1)
        .collect();
    assert!(grew.is_empty(), "{grew:?}");
    // What a structure holds at an instant moves with the cycle (a log cleared each frame); the
    // room it reserves does not.
    let (reserved, _) = runtime_bytes(&engine);
    assert_eq!(
        reserved,
        at_warm_up.unwrap().0,
        "the runtime's reserved bytes after 1,000 frames and after three hours"
    );
}
