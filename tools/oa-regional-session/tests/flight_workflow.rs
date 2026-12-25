#![allow(clippy::expect_used)]

use oa_flight::{ALT_NIL, HO_ACCEPTED, HO_NONE, R_NO_HANDOFF, R_STALE, ST_ACTIVE};
use oa_regional_session::flight::{
    flight_apply_batch, flight_apply_batch_with_limit, flight_apply_event, flight_driver_capacity,
    flight_driver_new, flight_driver_new_bounded, flight_driver_report,
    flight_stage_adapter_refusal, flight_view_as_of, flight_view_for_gufi,
    flight_views_for_address, AdapterRefusal, FieldAsOf, FlightDriverConfig, FlightDriverError,
    FlightViewStatus, SharedFlightView, MAX_DRIVER_FLIGHTS, MAX_OFFLINE_DRIVER_FLIGHTS,
};
use oa_regional_session::{
    EventKind, FlightOperation, HandoffOperation, Identity, NormalizedEvent, SourceKind,
};

const CENTRE: [u8; 4] = *b"ZAU1";
const ADDRESS: u32 = 0x00ab_cdef;

fn driver(
    capacity: usize,
    refusal_log_capacity: usize,
    conflict_log_capacity: usize,
) -> oa_regional_session::flight::FlightDriver {
    flight_driver_new(FlightDriverConfig {
        flight_capacity: capacity,
        refusal_log_capacity,
        conflict_log_capacity,
    })
    .expect("bounded driver config is valid")
}

fn flight_event(
    gufi: u128,
    address: u32,
    time_ms: i64,
    sequence: u64,
    operation: FlightOperation,
) -> NormalizedEvent {
    NormalizedEvent {
        source_message_id: None,
        receipt_ns: time_ms * 1_000_000,
        input_receipt_ns: time_ms * 1_000_000,
        source_ns: time_ms * 1_000_000,
        sequence,
        source: SourceKind::Flight,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: address,
        },
        centre: CENTRE,
        kind: EventKind::Flight(operation),
    }
}

fn apply(
    driver: &mut oa_regional_session::flight::FlightDriver,
    event: NormalizedEvent,
) -> oa_regional_session::flight::FlightApplyOutcome {
    flight_apply_event(driver, &event).expect("source and receipt stamps are whole milliseconds")
}

fn active_plan(gufi: u128, address: u32, time_ms: i64, sequence: u64) -> [NormalizedEvent; 2] {
    [
        flight_event(
            gufi,
            address,
            time_ms,
            sequence,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        ),
        flight_event(
            gufi,
            address,
            time_ms + 1,
            sequence + 1,
            FlightOperation::SetAddress,
        ),
    ]
}

// REQ: OA-FLT-073
#[test]
fn a_retraction_that_names_no_unit_is_not_refused_and_ends_the_offer() {
    let gufi = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
    let mut table = driver(4, 16, 16);
    for event in active_plan(gufi, ADDRESS, 100, 1) {
        apply(&mut table, event);
    }
    let handoff = |operation, unit, time_ms, sequence| {
        flight_event(
            gufi,
            ADDRESS,
            time_ms,
            sequence,
            FlightOperation::Handoff { operation, unit },
        )
    };
    let owner = FlightOperation::SetOwner {
        unit: *b"ZAU12\0\0\0",
    };
    apply(&mut table, flight_event(gufi, ADDRESS, 102, 3, owner));
    let offer = handoff(HandoffOperation::Offer, *b"ZMP34\0\0\0", 103, 4);
    assert!(apply(&mut table, offer).adapter_refusal.is_none());

    let retraction = handoff(HandoffOperation::Retract, [0; 8], 104, 5);
    assert_eq!(flight_stage_adapter_refusal(&table, &retraction), None);
    assert!(apply(&mut table, retraction).adapter_refusal.is_none());
    let view = flight_view_for_gufi(&mut table, gufi, CENTRE, 104).expect("view is available");
    assert_eq!(view.handoff_state, HO_NONE);
}

const OWNER_UNIT: [u8; 8] = *b"ZAU12\0\0\0";
const OFFERED: [u8; 8] = *b"ZMP34\0\0\0";
const OTHER: [u8; 8] = *b"ZKC56\0\0\0";

/// A driver holding one active flight owned by `OWNER_UNIT`, and the maker of its events.
fn flight_of_owner_unit() -> (
    oa_regional_session::flight::FlightDriver,
    impl Fn(FlightOperation, i64) -> NormalizedEvent,
) {
    let gufi = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f11;
    let mut table = driver(4, 16, 16);
    for event in active_plan(gufi, ADDRESS, 100, 1) {
        apply(&mut table, event);
    }
    let event = move |operation, time_ms: i64| {
        flight_event(gufi, ADDRESS, time_ms, time_ms.unsigned_abs(), operation)
    };
    let owner = FlightOperation::SetOwner { unit: OWNER_UNIT };
    apply(&mut table, event(owner, 102));
    (table, event)
}

fn entered(operation: HandoffOperation, unit: [u8; 8]) -> FlightOperation {
    FlightOperation::Handoff { operation, unit }
}

fn fed(operation: HandoffOperation, to: [u8; 8]) -> FlightOperation {
    FlightOperation::HandoffFromFeed {
        operation,
        from: [0; 8],
        to,
    }
}

// Derivation: a log written before the feed had an operation of its own holds the entries'
// operation, which keeps the entry rules: a second offer is refused.
// REQ: OA-FLT-010, OA-FLT-088
#[test]
fn the_old_handoff_operation_of_an_earlier_log_keeps_the_entry_rules() {
    let (mut table, event) = flight_of_owner_unit();
    apply(
        &mut table,
        event(entered(HandoffOperation::Offer, OFFERED), 103),
    );
    let second = apply(
        &mut table,
        event(entered(HandoffOperation::Offer, OTHER), 104),
    );
    assert_eq!(
        second.operation,
        Some(oa_flight::Outcome::Refused(oa_flight::R_HANDOFF_PENDING))
    );
}

// REQ: OA-FLT-088
#[test]
fn a_feed_event_does_to_an_entrys_handoff_only_what_an_entry_of_its_step_does() {
    let (mut table, event) = flight_of_owner_unit();
    apply(
        &mut table,
        event(entered(HandoffOperation::Offer, OFFERED), 103),
    );
    let accept = event(fed(HandoffOperation::Accept, OTHER), 104);
    let refusal = Some(AdapterRefusal::AcceptingUnitIsNotOfferedTarget);
    assert_eq!(flight_stage_adapter_refusal(&table, &accept), refusal);
    assert_eq!(apply(&mut table, accept).adapter_refusal, refusal);
    let failure = event(fed(HandoffOperation::Fail, [0; 8]), 105);
    assert_eq!(
        apply(&mut table, failure).adapter_refusal,
        Some(AdapterRefusal::FailingUnitIsNotOfferingOwner)
    );
    let second = apply(&mut table, event(fed(HandoffOperation::Offer, OTHER), 106));
    assert_eq!(
        second.operation,
        Some(oa_flight::Outcome::Refused(oa_flight::R_HANDOFF_PENDING))
    );
    apply(
        &mut table,
        event(fed(HandoffOperation::Accept, OFFERED), 107),
    );
    let view = flight_view_for_gufi(
        &mut table,
        0x0102_0304_0506_0708_090a_0b0c_0d0e_0f11,
        CENTRE,
        107,
    )
    .expect("view is available");
    assert_eq!(
        (view.handoff_state, view.handoff_accepted_by),
        (HO_ACCEPTED, OFFERED)
    );
    assert_eq!(flight_driver_report(&table).feed_handoff_breaks, [0; 7]);
}

// REQ: OA-FLT-088
#[test]
fn feed_events_the_entry_rules_would_refuse_are_applied_and_counted_by_kind() {
    let (mut table, event) = flight_of_owner_unit();
    let steps = [
        (HandoffOperation::Update, OFFERED),
        (HandoffOperation::Offer, OTHER),
        (HandoffOperation::Accept, OFFERED),
        (HandoffOperation::Update, OTHER),
        (HandoffOperation::Retract, [0; 8]),
        (HandoffOperation::Accept, OFFERED),
        (HandoffOperation::Take, OTHER),
        (HandoffOperation::Take, OFFERED),
    ];
    for (i, (step, to)) in (103..).zip(steps) {
        let outcome = apply(&mut table, event(fed(step, to), i));
        assert_eq!(outcome.operation, Some(oa_flight::Outcome::Applied), "{i}");
    }
    assert_eq!(
        flight_driver_report(&table).feed_handoff_breaks,
        [1, 1, 1, 1, 1, 1, 1]
    );
}

// REQ: OA-REG-001
#[test]
fn actual_flight_operations_amend_clear_and_transfer_only_on_take() {
    let gufi = 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef;
    let mut table = driver(4, 16, 16);
    let events = [
        flight_event(
            gufi,
            ADDRESS,
            100,
            1,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        ),
        flight_event(gufi, ADDRESS, 101, 2, FlightOperation::SetAddress),
        flight_event(
            gufi,
            ADDRESS,
            102,
            3,
            FlightOperation::AssignAltitude {
                altitude_ft: 36_000,
            },
        ),
        flight_event(
            gufi,
            ADDRESS,
            103,
            4,
            FlightOperation::SetInterimAltitude {
                altitude_ft: Some(24_000),
            },
        ),
        flight_event(
            gufi,
            ADDRESS,
            104,
            5,
            FlightOperation::SetOwner {
                unit: *b"ZAU12\0\0\0",
            },
        ),
        flight_event(
            gufi,
            ADDRESS,
            105,
            6,
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: *b"ZMP34\0\0\0",
            },
        ),
        flight_event(
            gufi,
            ADDRESS,
            106,
            7,
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: *b"ZMP34\0\0\0",
            },
        ),
    ];
    for event in events {
        assert!(apply(&mut table, event).adapter_refusal.is_none());
    }

    let before_take =
        flight_view_for_gufi(&mut table, gufi, CENTRE, 106).expect("view is available");
    assert_eq!(before_take.gufi, gufi);
    assert_eq!(before_take.plan_state, ST_ACTIVE);
    assert_eq!(before_take.plan_id, *b"PLAN00000001");
    assert_eq!(before_take.address, ADDRESS);
    assert_eq!(before_take.assigned.a_ft, 36_000);
    assert_eq!(before_take.interim.a_ft, 24_000);
    assert_eq!(before_take.effective_clearance.altitude_ft, 24_000);
    assert!(before_take.effective_clearance.supported_as_single_level);
    assert_eq!(before_take.reserved_after_plan_state, [0; 3]);
    assert_eq!(before_take.reserved_after_assigned, [0; 4]);
    assert_eq!(before_take.reserved_after_interim, [0; 4]);
    assert_eq!(before_take.reserved_before_identity_stamp, [0; 4]);
    assert_eq!(before_take.reserved_before_handoff_stamp, [0; 7]);
    assert_eq!(before_take.reserved_tail, [0; 7]);
    assert_eq!(before_take.doubt, 0);
    assert_eq!(
        before_take.effective_clearance.reserved_before_altitude,
        [0; 3]
    );
    assert_eq!(
        before_take.effective_clearance.reserved_after_supported,
        [0; 3]
    );
    assert_eq!(before_take.owner_unit, *b"ZAU12\0\0\0");
    assert_eq!(before_take.handoff_state, HO_ACCEPTED);
    assert_eq!(before_take.handoff_accepted_by, *b"ZMP34\0\0\0");

    let duplicate_accept = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            107,
            8,
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: *b"ZMP34\0\0\0",
            },
        ),
    );
    assert_eq!(
        duplicate_accept.operation,
        Some(oa_flight::Outcome::Unchanged)
    );
    let wrong_accept = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            108,
            9,
            FlightOperation::Handoff {
                operation: HandoffOperation::Accept,
                unit: *b"ZAU12\0\0\0",
            },
        ),
    );
    assert_eq!(
        wrong_accept.adapter_refusal,
        Some(AdapterRefusal::AcceptingUnitIsNotOfferedTarget)
    );

    let amendment = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            109,
            10,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000002",
                status: 2,
            },
        ),
    );
    assert_eq!(amendment.operation, Some(oa_flight::Outcome::Applied));
    assert_eq!(
        apply(
            &mut table,
            flight_event(
                gufi,
                ADDRESS,
                110,
                11,
                FlightOperation::SetInterimAltitude { altitude_ft: None }
            )
        )
        .operation,
        Some(oa_flight::Outcome::Applied)
    );
    assert_eq!(
        apply(
            &mut table,
            flight_event(
                gufi,
                ADDRESS,
                111,
                12,
                FlightOperation::ClearAssignedAltitude
            )
        )
        .operation,
        Some(oa_flight::Outcome::Applied)
    );
    let after_clear =
        flight_view_for_gufi(&mut table, gufi, CENTRE, 111).expect("current view exists");
    assert_eq!(after_clear.interim.form, ALT_NIL);
    assert_eq!(after_clear.assigned.form, ALT_NIL);
    assert!(!after_clear.effective_clearance.supported_as_single_level);

    let stale = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            112,
            13,
            FlightOperation::AssignAltitude {
                altitude_ft: 35_000,
            },
        ),
    );
    assert_eq!(stale.operation, Some(oa_flight::Outcome::Applied));
    let old_altitude = NormalizedEvent {
        source_ns: 110_000_000,
        receipt_ns: 113_000_000,
        ..flight_event(
            gufi,
            ADDRESS,
            113,
            14,
            FlightOperation::AssignAltitude {
                altitude_ft: 34_000,
            },
        )
    };
    assert_eq!(
        apply(&mut table, old_altitude).operation,
        Some(oa_flight::Outcome::Refused(R_STALE))
    );

    let take = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            114,
            15,
            FlightOperation::Handoff {
                operation: HandoffOperation::Take,
                unit: *b"ZMP34\0\0\0",
            },
        ),
    );
    assert_eq!(take.operation, Some(oa_flight::Outcome::Applied));
    let repeated_take = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            115,
            16,
            FlightOperation::Handoff {
                operation: HandoffOperation::Take,
                unit: *b"ZMP34\0\0\0",
            },
        ),
    );
    assert_eq!(
        repeated_take.operation,
        Some(oa_flight::Outcome::Refused(R_NO_HANDOFF))
    );
    let after_take =
        flight_view_for_gufi(&mut table, gufi, CENTRE, 115).expect("taken view exists");
    assert_eq!(after_take.owner_unit, *b"ZMP34\0\0\0");
    assert_eq!(after_take.handoff_state, HO_NONE);
    let old_offer = NormalizedEvent {
        source_ns: 110_000_000,
        receipt_ns: 116_000_000,
        ..flight_event(
            gufi,
            ADDRESS,
            116,
            17,
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: *b"ZAU12\0\0\0",
            },
        )
    };
    assert_eq!(
        apply(&mut table, old_offer).operation,
        Some(oa_flight::Outcome::Refused(R_STALE))
    );
}

#[test]
fn malformed_later_batch_event_refuses_before_any_table_mutation() {
    let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0007;
    let mut table = driver(4, 8, 8);
    let first = flight_event(
        gufi,
        ADDRESS,
        100,
        1,
        FlightOperation::SetPlan {
            plan_id: *b"PLAN00000001",
            status: 2,
        },
    );
    let mut later = flight_event(gufi, ADDRESS, 100, 2, FlightOperation::SetAddress);
    later.source_ns -= 1;
    assert_eq!(
        flight_apply_batch(&mut table, &[first, later]),
        Err(FlightDriverError::NonMillisecondAdapterTimestamp)
    );
    let report = flight_driver_report(&table);
    assert_eq!(report.flights, 0);
    assert_eq!(report.operations, 0);
    assert_eq!(report.adapter.timestamp_precision_refusals, 1);

    assert_eq!(
        apply(&mut table, first).operation,
        Some(oa_flight::Outcome::Applied)
    );
}

// Kills capping the recorded-hour consumer at 257 instead of its declared 8,192 events.
#[test]
fn recorded_hour_flight_batch_limit_is_explicit_and_legacy_stays_at_256() {
    let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0007;
    // Independent fixture ceiling: changing the exported consumer constant must fail this test.
    const RECORDED_HOUR_FIXTURE_LIMIT: usize = 8_192;
    let recorded_hour_limit = oa_regional_session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
    let events = (1..=RECORDED_HOUR_FIXTURE_LIMIT + 1)
        .map(|sequence| {
            flight_event(
                gufi,
                ADDRESS,
                100,
                sequence as u64,
                FlightOperation::SetPlan {
                    plan_id: *b"PLAN00000001",
                    status: 2,
                },
            )
        })
        .collect::<Vec<_>>();

    let declared_limit_events = events
        .iter()
        .take(RECORDED_HOUR_FIXTURE_LIMIT)
        .copied()
        .collect::<Vec<_>>();
    let mut ordinary = driver(4, 8, 8);
    assert_eq!(
        flight_apply_batch(&mut ordinary, &declared_limit_events),
        Err(FlightDriverError::ReceiptBatchTooLarge)
    );
    assert_eq!(flight_driver_report(&ordinary).flights, 0);

    let beyond_legacy_len = oa_regional_session::MAX_EVENTS_PER_RECEIPT + 2;
    let beyond_legacy = events
        .iter()
        .take(beyond_legacy_len)
        .copied()
        .collect::<Vec<_>>();
    let mut recorded_hour_258 = driver(4, 8, 8);
    let applied_258 =
        flight_apply_batch_with_limit(&mut recorded_hour_258, &beyond_legacy, recorded_hour_limit)
            .expect("recorded-hour consumer accepts events beyond the ordinary cap");
    assert_eq!(applied_258.len(), beyond_legacy_len);

    let mut recorded_hour = driver(4, 8, 8);
    let applied = flight_apply_batch_with_limit(
        &mut recorded_hour,
        &declared_limit_events,
        recorded_hour_limit,
    )
    .expect("recorded-hour consumer accepts its declared full receipt limit");
    assert_eq!(applied.len(), declared_limit_events.len());
    assert_eq!(flight_driver_report(&recorded_hour).flights, 1);

    let mut over_cap = driver(4, 8, 8);
    assert_eq!(
        flight_apply_batch_with_limit(&mut over_cap, &events, RECORDED_HOUR_FIXTURE_LIMIT,),
        Err(FlightDriverError::ReceiptBatchTooLarge)
    );
    assert_eq!(flight_driver_report(&over_cap).flights, 0);
}

// REQ: OA-REG-001
#[test]
fn timeout_and_late_acceptance_are_visible_in_actual_core_outcomes() {
    let gufi = 0x8000_0000_0000_0000_0000_0000_0000_0002;
    let mut table = driver(4, 8, 8);
    for event in active_plan(gufi, ADDRESS, 1, 1) {
        apply(&mut table, event);
    }
    apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            3,
            3,
            FlightOperation::SetOwner {
                unit: *b"ZAU12\0\0\0",
            },
        ),
    );
    apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            4,
            4,
            FlightOperation::Handoff {
                operation: HandoffOperation::Offer,
                unit: *b"ZMP34\0\0\0",
            },
        ),
    );
    let failed = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            5,
            5,
            FlightOperation::Handoff {
                operation: HandoffOperation::Fail,
                unit: *b"ZAU12\0\0\0",
            },
        ),
    );
    assert_eq!(failed.operation, Some(oa_flight::Outcome::Applied));
    assert_eq!(
        apply(
            &mut table,
            flight_event(
                gufi,
                ADDRESS,
                6,
                6,
                FlightOperation::Handoff {
                    operation: HandoffOperation::Accept,
                    unit: *b"ZMP34\0\0\0"
                }
            )
        )
        .operation,
        Some(oa_flight::Outcome::Refused(R_NO_HANDOFF))
    );
    let view =
        flight_view_for_gufi(&mut table, gufi, CENTRE, 6).expect("view exists after timeout");
    assert_eq!(view.owner_unit, *b"ZAU12\0\0\0");
    assert_eq!(view.handoff_state, HO_NONE);
}

// REQ: OA-REG-002
#[test]
fn address_join_keeps_ambiguity_full_gufi_and_cutoff_refusal_visible() {
    let first = 0xffff_0000_0000_0000_0000_0000_0000_0001;
    let second = 0x0000_ffff_0000_0000_0000_0000_0000_0002;
    let mut table = driver(4, 8, 8);
    for event in active_plan(first, ADDRESS, 10, 1) {
        apply(&mut table, event);
    }
    for event in active_plan(second, ADDRESS, 20, 3) {
        apply(&mut table, event);
    }

    let mut views: Vec<SharedFlightView> = Vec::with_capacity(MAX_DRIVER_FLIGHTS);
    let too_early = flight_views_for_address(&mut table, ADDRESS, CENTRE, 20, &mut views);
    assert_eq!(too_early.status, FlightViewStatus::FutureSnapshot);
    assert!(views.is_empty());
    let ambiguous = flight_views_for_address(&mut table, ADDRESS, CENTRE, 21, &mut views);
    assert_eq!(ambiguous.status, FlightViewStatus::AmbiguousAddress);
    assert_eq!(ambiguous.claimants, 2);
    assert_eq!(views.len(), 2);
    assert!(views.iter().any(|view| view.gufi == first));
    assert!(views.iter().any(|view| view.gufi == second));
    assert_eq!(
        flight_view_for_gufi(&mut table, first, *b"ZMP1", 21),
        Err(FlightViewStatus::UnknownCentre)
    );
}

// Kills attaching a flight to an anonymous (bit 24) address: it carries the same low 24 bits as
// ADDRESS yet never matches the flight that claims ADDRESS, and the query is counted.
// REQ: OA-REG-024
#[test]
fn an_anonymous_address_never_attaches_to_a_flight_by_address() {
    let gufi = 0xffff_0000_0000_0000_0000_0000_0000_0001;
    let mut table = driver(4, 8, 8);
    for event in active_plan(gufi, ADDRESS, 10, 1) {
        apply(&mut table, event);
    }
    let mut views: Vec<SharedFlightView> = Vec::with_capacity(MAX_DRIVER_FLIGHTS);
    let icao = flight_views_for_address(&mut table, ADDRESS, CENTRE, 21, &mut views);
    assert_eq!(icao.status, FlightViewStatus::Found);
    assert_eq!(views.len(), 1);
    // Bit 24 set over the same low 24 bits is a different, anonymous address.
    let anonymous =
        flight_views_for_address(&mut table, 0x0100_0000 | ADDRESS, CENTRE, 21, &mut views);
    assert_eq!(anonymous.status, FlightViewStatus::UnknownFlight);
    assert!(views.is_empty());
    assert_eq!(
        oa_regional_session::flight::flight_driver_stats(&table).anonymous_address_queries,
        1
    );
}

// REQ: OA-REG-002
#[test]
fn per_flight_as_of_ages_do_not_follow_an_unrelated_live_flight_update() {
    let target = 0x1000_0000_0000_0000_0000_0000_0000_0001;
    let unrelated = 0x2000_0000_0000_0000_0000_0000_0000_0002;
    let mut table = driver(4, 8, 8);
    for event in active_plan(target, ADDRESS, 100, 1) {
        apply(&mut table, event);
    }
    for event in active_plan(unrelated, ADDRESS + 1, 9_000, 10) {
        apply(&mut table, event);
    }

    let view = flight_view_for_gufi(&mut table, target, CENTRE, 10_000)
        .expect("target plan remains available at the later consumer cutoff");
    let as_of = flight_view_as_of(&view, 10_000).expect("all stamps are at or before cutoff");
    assert_eq!(
        as_of.plan,
        FieldAsOf::AsOf {
            source_age_ms: 9_900,
            availability_age_ms: 9_900,
        }
    );
    assert_eq!(
        as_of.assigned,
        FieldAsOf::Unknown,
        "a field with no accepted update has no inferred freshness"
    );
    assert_eq!(
        as_of.address,
        FieldAsOf::AsOf {
            source_age_ms: 9_899,
            availability_age_ms: 9_899,
        }
    );
}

// REQ: OA-REG-004
#[test]
fn driver_and_core_capacity_and_log_overflow_counters_are_explicit() {
    assert!(flight_driver_new(FlightDriverConfig {
        flight_capacity: MAX_DRIVER_FLIGHTS + 1,
        refusal_log_capacity: 1,
        conflict_log_capacity: 1
    })
    .is_err());
    let mut table = driver(3, 1, 1);
    for (gufi, time, seq) in [(1, 1, 1), (2, 3, 3), (3, 5, 5)] {
        for event in active_plan(gufi, ADDRESS, time, seq) {
            apply(&mut table, event);
        }
    }
    for event in active_plan(4, ADDRESS, 7, 7) {
        apply(&mut table, event);
    }
    let report = flight_driver_report(&table);
    assert_eq!(report.flights, 3);
    assert!(report.refusals_logged <= 1);
    assert!(report.refusals_unlisted > 0);
    assert!(report.conflicts_logged <= 1);
    assert!(report.conflicts_unlisted > 0);
}

// REQ: OA-REG-004
#[test]
fn explicit_offline_profile_can_raise_table_cap_without_changing_default() {
    let config = FlightDriverConfig {
        flight_capacity: 64,
        refusal_log_capacity: 1,
        conflict_log_capacity: 1,
    };
    assert!(flight_driver_new(config).is_err());
    let bounded = flight_driver_new_bounded(config, 64).expect("explicit cap is admitted");
    assert_eq!(flight_driver_capacity(&bounded), 64);
    assert!(flight_driver_new_bounded(
        FlightDriverConfig {
            flight_capacity: MAX_OFFLINE_DRIVER_FLIGHTS + 1,
            ..config
        },
        MAX_OFFLINE_DRIVER_FLIGHTS + 1,
    )
    .is_err());
}

// REQ: OA-REG-003
#[test]
fn identity_binding_requires_an_explicit_flight_operation_and_source_precision_is_not_truncated() {
    let gufi = 0x1000_0000_0000_0000_0000_0000_0000_0001;
    let mut table = driver(2, 4, 4);
    apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            1,
            1,
            FlightOperation::SetPlan {
                plan_id: *b"PLAN00000001",
                status: 2,
            },
        ),
    );
    let position = NormalizedEvent {
        receipt_ns: 2_000_000,
        input_receipt_ns: 2_000_000,
        source_ns: 1_000_000,
        sequence: 1,
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: ADDRESS,
        },
        centre: CENTRE,
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000,
            altitude_ft: Some(35_000),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: None,
            track_callsign: None,
            accuracy: oa_regional_session::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    };
    assert!(
        flight_apply_event(&mut table, &position)
            .expect("position event is ignored")
            .ignored_non_flight_event
    );
    assert_eq!(
        flight_view_for_gufi(&mut table, gufi, CENTRE, 1)
            .expect("plan view exists")
            .address,
        0
    );

    let fractional = NormalizedEvent {
        source_ns: 2_500_000,
        receipt_ns: 3_000_000,
        ..flight_event(gufi, ADDRESS, 3, 2, FlightOperation::SetAddress)
    };
    assert_eq!(
        flight_apply_event(&mut table, &fractional),
        Err(oa_regional_session::flight::FlightDriverError::NonMillisecondAdapterTimestamp)
    );
    assert_eq!(
        flight_view_for_gufi(&mut table, gufi, CENTRE, 1)
            .expect("view remains unchanged")
            .address,
        0
    );
}

// REQ: OA-FLT-045
#[test]
fn doubt_event_reaches_the_shared_view_bits_and_a_valid_value_clears_them() {
    // The plan and owner are stated at 100..103 ms. A doubt event at 104 ms for owner (16) and
    // interim altitude (4) sets bits 20 in the view and keeps the stored owner; the view helper
    // reports exactly those bits. An owner restated at 105 ms clears bit 16 only, leaving 4.
    let gufi = 0x44u128;
    let mut table = driver(4, 4, 4);
    for event in active_plan(gufi, ADDRESS, 100, 1) {
        assert!(apply(&mut table, event).adapter_refusal.is_none());
    }
    let owner = FlightOperation::SetOwner {
        unit: *b"ZAU12\0\0\0",
    };
    apply(&mut table, flight_event(gufi, ADDRESS, 103, 4, owner));
    let outcome = apply(
        &mut table,
        flight_event(
            gufi,
            ADDRESS,
            104,
            5,
            FlightOperation::SetDoubt {
                mask: oa_flight::DOUBT_OWNER | oa_flight::DOUBT_INTERIM,
            },
        ),
    );
    assert_eq!(outcome.operation, Some(oa_flight::Outcome::Applied));
    let view = flight_view_for_gufi(&mut table, gufi, CENTRE, 104).expect("view is available");
    assert_eq!(view.doubt, 20);
    assert!(view.in_doubt(oa_flight::DOUBT_OWNER));
    assert!(!view.in_doubt(oa_flight::DOUBT_HANDOFF));
    assert_eq!(view.owner_unit, *b"ZAU12\0\0\0");

    apply(&mut table, flight_event(gufi, ADDRESS, 105, 6, owner));
    let view = flight_view_for_gufi(&mut table, gufi, CENTRE, 105).expect("view is available");
    assert_eq!(view.doubt, oa_flight::DOUBT_INTERIM);
}

const OWN_GUFI: u128 = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;

fn own_key() -> oa_flight::FlightKey {
    oa_flight::key_gufi(OWN_GUFI)
}

fn own(
    table: &mut oa_regional_session::flight::FlightDriver,
    time_ms: i64,
    sequence: u64,
    operation: FlightOperation,
) {
    let outcome = apply(
        table,
        flight_event(OWN_GUFI, ADDRESS, time_ms, sequence, operation),
    );
    assert_eq!(outcome.adapter_refusal, None, "{operation:?}");
}

/// A held flight with a callsign and, when `owner` is set, that owner (sequence 1..=4).
fn owned_flight(owner: Option<&[u8; 8]>) -> oa_regional_session::flight::FlightDriver {
    let mut table = driver(4, 16, 16);
    let [plan, address] = active_plan(OWN_GUFI, ADDRESS, 100, 1);
    apply(&mut table, plan);
    apply(&mut table, address);
    own(
        &mut table,
        110,
        3,
        FlightOperation::SetIdentity {
            callsign: *b"ABC101\0\0",
            departure: [0; 12],
            arrival: [0; 12],
        },
    );
    if let Some(unit) = owner {
        own(
            &mut table,
            120,
            4,
            FlightOperation::SetOwner { unit: *unit },
        );
    }
    table
}

fn status(
    table: &oa_regional_session::flight::FlightDriver,
) -> Option<oa_regional_session::flight::FlightOwnership> {
    oa_regional_session::flight::flight_ownership(table, own_key())
}

fn line(
    callsign: [u8; 8],
    owner: oa_display::core::ownership::OwnerField,
    handoff: oa_display::core::ownership::HandoffField,
) -> oa_display::core::ownership::OwnershipLine {
    oa_display::core::ownership::OwnershipLine::Flight {
        callsign,
        owner,
        handoff,
    }
}

// REQ: OA-UI-022, OA-DSP-112
#[test]
fn ownership_line_is_the_records_owner_and_handoff_phase() {
    use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipPhase};
    let one = *b"SECTOR1\0";
    let two = *b"SECTOR2\0";
    let mut table = owned_flight(Some(&one));
    let expected = |owner, phase| {
        Some(line(
            *b"ABC101\0\0",
            OwnerField::Stated(owner),
            HandoffField::Phase(phase),
        ))
    };
    let shown = |table: &_| status(table).map(|record| record.line);
    assert_eq!(shown(&table), expected(one, OwnershipPhase::Current));
    assert_eq!(
        status(&table).map(|record| record.ident),
        Some(*b"ABC101\0\0")
    );
    own(
        &mut table,
        130,
        5,
        FlightOperation::Handoff {
            operation: HandoffOperation::Offer,
            unit: two,
        },
    );
    assert_eq!(
        shown(&table),
        expected(one, OwnershipPhase::Offered { to: two })
    );
    own(
        &mut table,
        140,
        6,
        FlightOperation::Handoff {
            operation: HandoffOperation::Accept,
            unit: two,
        },
    );
    assert_eq!(
        shown(&table),
        expected(one, OwnershipPhase::Accepted { by: two })
    );
    own(
        &mut table,
        150,
        7,
        FlightOperation::Handoff {
            operation: HandoffOperation::Take,
            unit: two,
        },
    );
    assert_eq!(shown(&table), expected(two, OwnershipPhase::Current));
}

// REQ: OA-UI-022
#[test]
fn doubt_and_absence_are_marked_on_the_line_never_dropped() {
    use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipPhase};
    let one = *b"SECTOR1\0";
    let current = HandoffField::Phase(OwnershipPhase::Current);
    let ident = *b"ABC101\0\0";
    // Not held: no record, so nothing to say here (the runtime says NOT IN VIEW).
    assert_eq!(status(&driver(4, 16, 16)), None);
    // No owner stated.
    assert_eq!(
        status(&owned_flight(None)).map(|r| r.line),
        Some(line(ident, OwnerField::Unstated, current))
    );
    // Owner in doubt keeps the value it still holds, marked; handoff in doubt is marked.
    let doubt = |mask| {
        let mut table = owned_flight(Some(&one));
        own(&mut table, 125, 5, FlightOperation::SetDoubt { mask });
        status(&table).map(|r| r.line)
    };
    assert_eq!(
        doubt(oa_flight::DOUBT_OWNER),
        Some(line(ident, OwnerField::Doubtful(Some(one)), current))
    );
    assert_eq!(
        doubt(oa_flight::DOUBT_HANDOFF),
        Some(line(ident, OwnerField::Stated(one), HandoffField::Doubtful))
    );
    assert_eq!(
        doubt(oa_flight::DOUBT_OWNER | oa_flight::DOUBT_HANDOFF),
        Some(line(
            ident,
            OwnerField::Doubtful(Some(one)),
            HandoffField::Doubtful
        ))
    );
    // An unrelated doubt changes nothing; an owner in doubt with none held reads `?`.
    assert_eq!(
        doubt(oa_flight::DOUBT_INTERIM),
        Some(line(ident, OwnerField::Stated(one), current))
    );
    let mut none_held = owned_flight(None);
    own(
        &mut none_held,
        125,
        5,
        FlightOperation::SetDoubt {
            mask: oa_flight::DOUBT_OWNER,
        },
    );
    assert_eq!(
        status(&none_held).map(|r| r.line),
        Some(line(ident, OwnerField::Doubtful(None), current))
    );
}

// REQ: OA-UI-022
#[test]
fn a_flight_without_a_callsign_is_named_by_its_hex_address_like_the_data_block() {
    use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipPhase};
    let mut table = driver(4, 16, 16);
    let [plan, address] = active_plan(OWN_GUFI, ADDRESS, 100, 1);
    apply(&mut table, plan);
    apply(&mut table, address);
    own(
        &mut table,
        120,
        3,
        FlightOperation::SetOwner {
            unit: *b"SECTOR1\0",
        },
    );
    assert_eq!(
        status(&table),
        Some(oa_regional_session::flight::FlightOwnership {
            line: line(
                *b"ABCDEF\0\0",
                OwnerField::Stated(*b"SECTOR1\0"),
                HandoffField::Phase(OwnershipPhase::Current)
            ),
            ident: *b"ABCDEF\0\0",
        })
    );
    // A callsign the line cannot draw is named the same way.
    own(
        &mut table,
        130,
        4,
        FlightOperation::SetIdentity {
            callsign: *b"abc-1\0\0\0",
            departure: [0; 12],
            arrival: [0; 12],
        },
    );
    assert_eq!(status(&table).map(|r| r.ident), Some(*b"ABCDEF\0\0"));
}

// REQ: OA-UI-022
#[test]
fn a_unit_the_line_cannot_draw_reads_as_in_doubt_not_as_no_line() {
    use oa_display::core::ownership::{HandoffField, OwnerField, OwnershipPhase};
    let ident = *b"ABC101\0\0";
    let current = HandoffField::Phase(OwnershipPhase::Current);
    // Lowercase, a dash, a gap before the end: none can be drawn.
    for owner in [b"sector1\0", b"SEC-TOR1", b"SEC\0TOR1", b"SECTOR12"] {
        let table = owned_flight(Some(owner));
        let expected = if owner == b"SECTOR12" {
            OwnerField::Stated(*owner)
        } else {
            OwnerField::Doubtful(None)
        };
        assert_eq!(
            status(&table).map(|r| r.line),
            Some(line(ident, expected, current)),
            "{:?}",
            String::from_utf8_lossy(owner)
        );
    }
    // An offer to a unit it cannot draw marks the handoff, not the owner.
    let mut table = owned_flight(Some(b"SECTOR1\0"));
    own(
        &mut table,
        130,
        5,
        FlightOperation::Handoff {
            operation: HandoffOperation::Offer,
            unit: *b"sector2\0",
        },
    );
    let doubtful = Some(line(
        ident,
        OwnerField::Stated(*b"SECTOR1\0"),
        HandoffField::Doubtful,
    ));
    assert_eq!(status(&table).map(|r| r.line), doubtful);
    // And so does its acceptance by that unit.
    own(
        &mut table,
        140,
        6,
        FlightOperation::Handoff {
            operation: HandoffOperation::Accept,
            unit: *b"sector2\0",
        },
    );
    assert_eq!(status(&table).map(|r| r.line), doubtful);
}
