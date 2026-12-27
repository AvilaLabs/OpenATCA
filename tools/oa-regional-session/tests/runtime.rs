#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use oa_flight::trajectory::{FlightKey, PerformanceEnvelope, PerformanceSource, PerformanceStatus};
use oa_regional_input::test_texts::parse as parse_event_line;
use oa_regional_session::cli::synthetic_model;
use oa_regional_session::flight::FieldAsOf;
use oa_regional_session::runtime::{
    regional_new, regional_select_automation_mode, regional_step, regional_step_with_performance,
    AutomationDegradation, AutomationModeError, EffectiveAutomationMode, RegionalAutomationMode,
    MAX_PERFORMANCE_ENVELOPES,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{ReceiptBatch, MAX_EVENTS_PER_RECEIPT};

const SECOND: i64 = 1_000_000_000;
const ROUTE: &str = "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-";
const ROUTE_HASH: &str = "2f6fb15ca1faf3d7d3f4f082096b670efc91dbe6f4d44c0ac4a57c713e181840";

// REQ: OA-REG-002, OA-REG-003, OA-UI-006
#[test]
fn raw_surveillance_needs_no_invented_flight_identity() {
    let mut engine = runtime();
    let mut latest = None;
    for second in [1, 2] {
        latest = Some(
            regional_step(
                &mut engine,
                &ReceiptBatch {
                    receipt_ns: second * SECOND,
                    source_clock_regressions: 0,
                    events: vec![row(
                        second * SECOND,
                        second as u64,
                        "SURVEILLANCE",
                        0,
                        0xabc101,
                        "POS\t410000000\t-870000000\t10000\t0\t0\t0",
                    )],
                    route_text: oa_regional_input::test_texts::all(),
                },
            )
            .unwrap(),
        );
    }
    let frame = latest.unwrap();
    assert_eq!(frame.surveillance.tracks.len(), 1);
    assert_eq!(frame.surveillance.displayed, 1);
    assert_eq!(frame.controller_views[0].identity_present, 0);
    assert_eq!(frame.controller_views[0].identity_claims, 0);
    assert!(frame.flights[0].trajectory.is_none());
    assert!(frame.flights[0].refusal_text().contains("UnknownFlight"));
    assert_eq!(frame.flight_report.flights, 0);
}

#[test]
fn outage_mode_preserves_flight_data_and_recovers_on_a_fresh_surveillance_measurement() {
    let mut engine = runtime();
    let first = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(
                    SECOND,
                    1,
                    "SURVEILLANCE",
                    0,
                    0xabc101,
                    "POS\t410000000\t-870000000\t10000\t0\t0\t0",
                ),
                row(
                    SECOND,
                    1,
                    "FLIGHT",
                    1,
                    0xabc101,
                    "FLIGHT\tPLAN\tPLAN00000001\t2",
                ),
                row(SECOND, 2, "FLIGHT", 1, 0xabc101, "FLIGHT\tOWNER\tSECTOR1"),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        first.automation.effective,
        EffectiveAutomationMode::Surveillance
    );
    assert!(first.automation.fusion_off);
    assert_eq!(first.flight_report.flights, 1);

    let current = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 2 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                2 * SECOND,
                2,
                "SURVEILLANCE",
                0,
                0xabc101,
                "POS\t410000000\t-870000000\t10000\t0\t0\t0",
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        current.automation.effective,
        EffectiveAutomationMode::Surveillance
    );
    assert!(!current.surveillance.tracks.is_empty());

    let outage = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(3 * SECOND, 3, "SURVEILLANCE", 0, 0, "FEED\tDOWN\t0"),
                row(
                    3 * SECOND,
                    3,
                    "FLIGHT",
                    1,
                    0xabc101,
                    "FLIGHT\tHO_OFFER\tSECTOR2",
                ),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        outage.automation.effective,
        EffectiveAutomationMode::FlightDataOnly
    );
    assert_eq!(
        outage.automation.degradation,
        AutomationDegradation::SurveillanceUnavailable
    );
    assert!(outage.surveillance.surveillance_withheld);
    assert!(outage.surveillance.tracks.is_empty());
    assert!(outage.surveillance.withheld_tracks > 0);
    assert_eq!(outage.flight_report.flights, 1);
    assert!(outage.flight_operations[1].operation.is_some());
    assert_eq!(outage.flight_data.len(), 1);
    assert_eq!(outage.flight_data_as_of.len(), outage.flight_data.len());
    assert_eq!(outage.flight_data_unavailable, 0);
    assert_eq!(outage.flight_data[0].handoff_to, *b"SECTOR2\0");
    assert_eq!(
        outage.flight_data_as_of[0].plan,
        FieldAsOf::AsOf {
            source_age_ms: 2_000,
            availability_age_ms: 2_000,
        },
        "a live FLIGHT feed heartbeat cannot make the retained plan look newly updated"
    );

    let recovered = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 4 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                4 * SECOND,
                4,
                "SURVEILLANCE",
                0,
                0xabc101,
                "POS\t410000000\t-870000000\t10000\t0\t0\t0",
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        recovered.automation.effective,
        EffectiveAutomationMode::Surveillance
    );
    assert_eq!(
        recovered.automation.degradation,
        AutomationDegradation::None
    );
    assert!(!recovered.surveillance.surveillance_withheld);
    assert_eq!(recovered.flight_report.flights, 1);
}

#[test]
fn ca_alert_history_is_retained_with_an_explicit_unavailable_product_status() {
    let mut engine = runtime();
    let active = confirmed(&mut engine);
    assert_eq!(
        active.surveillance.ca_product,
        oa_regional_session::surveillance::ProductAvailability::Available
    );
    let start_ns = active.surveillance.ca_open[0].start_ns;

    let outage = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(3 * SECOND, 5, "SURVEILLANCE", 0, 0, "FEED\tDOWN\t0")],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        outage.surveillance.ca_product,
        oa_regional_session::surveillance::ProductAvailability::Withheld(
            oa_regional_session::surveillance::ProductUnavailableReason::SurveillanceFeedUnavailable
        )
    );
    assert!(outage.surveillance.withheld_ca_records > 0);
    assert!(outage
        .surveillance
        .ca_open
        .iter()
        .chain(&outage.surveillance.ca_closed)
        .any(|alert| alert.start_ns == start_ns));

    let recovered = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 4 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(
                    4 * SECOND,
                    6,
                    "SURVEILLANCE",
                    1,
                    0xabc101,
                    "POS\t410000000\t-869964000\t10000\t100000\t0\t0",
                ),
                row(
                    4 * SECOND,
                    7,
                    "SURVEILLANCE",
                    2,
                    0xabc102,
                    "POS\t410000000\t-869936000\t10000\t-100000\t0\t0",
                ),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        recovered.surveillance.ca_product,
        oa_regional_session::surveillance::ProductAvailability::Available
    );
}

#[test]
fn unsupported_fusion_selection_is_refused_and_reported_off() {
    let mut engine = runtime();
    assert_eq!(
        regional_select_automation_mode(&mut engine, RegionalAutomationMode::Fusion),
        Err(AutomationModeError::FusionUnavailable)
    );
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: SECOND,
            source_clock_regressions: 0,
            events: Vec::new(),
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        frame.automation.selected,
        RegionalAutomationMode::Surveillance
    );
    assert!(frame.automation.fusion_off);
}

#[test]
fn non_surveillance_feed_state_does_not_claim_aggregate_track_health() {
    let mut engine = runtime();
    let live = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                SECOND,
                1,
                "SURVEILLANCE",
                0,
                0xabc101,
                "POS\t410000000\t-870000000\t10000\t0\t0\t0",
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        live.automation.effective,
        EffectiveAutomationMode::Surveillance
    );

    let unrelated_feed_loss = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 2 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(2 * SECOND, 2, "FLIGHT", 0, 0, "FEED\tDOWN\t0")],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        unrelated_feed_loss.automation.effective,
        EffectiveAutomationMode::Surveillance
    );
}

#[test]
fn explicit_flight_data_only_selection_remains_selected_without_sensor_health() {
    let mut engine = runtime();
    regional_select_automation_mode(&mut engine, RegionalAutomationMode::FlightDataOnly).unwrap();
    let first = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                SECOND,
                1,
                "SURVEILLANCE",
                0,
                0xabc101,
                "POS\t410000000\t-870000000\t10000\t0\t0\t0",
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        first.automation.selected,
        RegionalAutomationMode::FlightDataOnly
    );
    assert_eq!(
        first.automation.effective,
        EffectiveAutomationMode::FlightDataOnly
    );
    assert_eq!(
        first.automation.degradation,
        AutomationDegradation::OperatorSelectedFlightDataOnly
    );
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 2 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                2 * SECOND,
                2,
                "SURVEILLANCE",
                0,
                0xabc101,
                "POS\t410000000\t-870000000\t10000\t0\t0\t0",
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert!(frame.surveillance.surveillance_withheld);
    assert!(frame.surveillance.tracks.is_empty());
    assert!(frame.surveillance.withheld_tracks > 0);
    regional_select_automation_mode(&mut engine, RegionalAutomationMode::Surveillance).unwrap();
    let surveillance_unavailable = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 8 * SECOND,
            source_clock_regressions: 0,
            events: Vec::new(),
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(
        surveillance_unavailable.automation.selected,
        RegionalAutomationMode::Surveillance
    );
    assert_eq!(
        surveillance_unavailable.automation.effective,
        EffectiveAutomationMode::FlightDataOnly
    );
    assert_eq!(
        surveillance_unavailable.automation.degradation,
        AutomationDegradation::SurveillanceUnavailable
    );
}

fn row(
    t: i64,
    seq: u64,
    source: &str,
    flight: u128,
    address: u32,
    body: &str,
) -> oa_regional_session::NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{t}\t{t}\t{seq}\t{source}\t{flight:032X}\t{address:06X}\tZAU1\t{body}"
    ))
    .expect("valid synthetic row")
}
fn start() -> ReceiptBatch {
    // Positive joins carry an observed callsign and one co-timed, consumed flight identity message.
    let mut events = vec![
        row(
            SECOND,
            1,
            "SURVEILLANCE",
            1,
            0xabc101,
            "POS\t410000000\t-870000000\t10000\t100000\t0\t0\tCALLSIGN\tABC101",
        ),
        row(
            SECOND,
            2,
            "SURVEILLANCE",
            2,
            0xabc102,
            "POS\t410000000\t-869900000\t10000\t-100000\t0\t0\tCALLSIGN\tABC102",
        ),
    ];
    let mut sequence = 1;
    for (flight, address, plan, callsign) in [
        (1, 0xabc101, "PLAN00000001", "ABC101"),
        (2, 0xabc102, "PLAN00000002", "ABC102"),
    ] {
        for body in [format!("FLIGHT\tPLAN\t{plan}\t2"), "FLIGHT\tADDRESS".into()] {
            events.push(row(SECOND, sequence, "FLIGHT", flight, address, &body));
            sequence += 1;
        }
        events.push(row(
            SECOND,
            sequence,
            "FLIGHT",
            flight,
            address,
            &format!("FLIGHT\tIDENTITY_PARTIAL\t{callsign}\t-\t-"),
        ));
        sequence += 1;
        for body in ["FLIGHT\tASSIGNED\t12000", "FLIGHT\tOWNER\tSECTOR1"] {
            events.push(row(SECOND, sequence, "FLIGHT", flight, address, body));
            sequence += 1;
        }
    }
    sequence = 1;
    for (flight, address, plan) in [(1, 0xabc101, "PLAN00000001"), (2, 0xabc102, "PLAN00000002")] {
        events.push(row(
            SECOND,
            sequence,
            "ROUTE",
            flight,
            address,
            &format!("FILED_ROUTE\t{plan}\tFIXB\t{ROUTE}"),
        ));
        sequence += 1;
        events.push(row(
            SECOND,
            sequence,
            "ROUTE",
            flight,
            address,
            &format!("CURSOR\t{plan}\t{ROUTE_HASH}\tFIX:FIXB:K1:1:-"),
        ));
        sequence += 1;
    }
    ReceiptBatch {
        receipt_ns: SECOND,
        source_clock_regressions: 0,
        events,
        route_text: oa_regional_input::test_texts::all(),
    }
}
fn initial_flight_source_rows() -> u64 {
    u64::try_from(
        start()
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event.source,
                    oa_regional_session::SourceKind::Flight
                        | oa_regional_session::SourceKind::Route
                )
            })
            .count(),
    )
    .expect("bounded synthetic flight and route rows")
}

/// The historic default profile (32 tracks, 32 flights, 256 events per receipt), for the tests
/// that assert the 256-event receipt edge.
fn small_edge_runtime() -> oa_regional_session::runtime::RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    oa_regional_session::regional_new_with_profile(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410000000,
            centre_lon_e7: -870000000,
            range_nm: 180.0,
        },
        oa_regional_session::RegionalRunProfile {
            surveillance: oa_regional_session::surveillance::DEFAULT_SURVEILLANCE_PROFILE,
            max_flights: oa_regional_session::flight::MAX_DRIVER_FLIGHTS,
            max_route_revisions: oa_regional_session::route::MAX_ROUTE_REVISIONS,
            reclaim_current_route_by_key: false,
            max_flight_log_entries: oa_regional_session::flight::MAX_DRIVER_LOG_ENTRIES,
            max_total_events: oa_regional_session::session::MAX_SESSION_EVENTS,
            max_events_per_receipt: MAX_EVENTS_PER_RECEIPT,
            prefault_at_start: false,
        },
    )
    .unwrap()
}

fn runtime() -> oa_regional_session::runtime::RegionalRuntime {
    runtime_with_model(synthetic_model().unwrap())
}

fn runtime_with_model(
    model: oa_airspace::core::model::Model,
) -> oa_regional_session::runtime::RegionalRuntime {
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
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
    .unwrap()
}

fn intern(
    model: &mut oa_airspace::core::model::Model,
    text: &str,
) -> oa_airspace::core::model::StrIx {
    let raw = model.strings.offsets.len().checked_sub(1).unwrap();
    let index = oa_airspace::core::model::StrIx::new(u32::try_from(raw).unwrap());
    model.strings.text.push_str(text);
    model
        .strings
        .offsets
        .push(u32::try_from(model.strings.text.len()).unwrap());
    index
}

fn insert_bit(bits: &mut oa_airspace::core::model::BitSet, index: usize, value: bool) {
    let old_len = usize::try_from(bits.len).unwrap();
    let old_values: Vec<_> = (0..old_len)
        .map(|row| {
            bits.words
                .get(row / 64)
                .is_some_and(|word| (word >> (row % 64)) & 1 != 0)
        })
        .collect();
    let mut rebuilt = oa_airspace::core::model::BitSet::default();
    for row in 0..=old_len {
        oa_airspace::core::model::bit_push(
            &mut rebuilt,
            if row == index {
                value
            } else {
                old_values[if row < index { row } else { row - 1 }]
            },
        );
    }
    *bits = rebuilt;
}

fn repeated_name_model() -> oa_airspace::core::model::Model {
    let mut model = synthetic_model().unwrap();
    let ident = intern(&mut model, "FIXA");
    let region = intern(&mut model, "K2");
    let points = &mut model.points;
    points
        .kind
        .insert(1, oa_airspace::core::model::point_kind::FIX);
    points.lat.insert(1, 420_000_000);
    points.lon.insert(1, -860_000_000);
    points
        .elev_ft
        .insert(1, oa_airspace::core::model::ELEV_NONE);
    points.ident.insert(1, ident);
    points
        .alt_ident
        .insert(1, oa_airspace::core::model::StrIx::NONE);
    points.region.insert(1, region);
    points
        .scope
        .insert(1, oa_airspace::core::model::StrIx::NONE);
    points.name.insert(1, oa_airspace::core::model::StrIx::NONE);
    for (column, value) in [
        (&mut points.src_nasr, false),
        (&mut points.src_cifp, false),
        (&mut points.in_area, true),
        (&mut points.cls_b, false),
        (&mut points.cls_c, false),
        (&mut points.cls_d, false),
        (&mut points.cls_e, false),
    ] {
        insert_bit(column, 1, value);
    }
    model
}

fn ambiguous_airway_model() -> oa_airspace::core::model::Model {
    use oa_airspace::core::model as m;

    let mut model = synthetic_model().unwrap();
    let fix_c = intern(&mut model, "FIXC");
    let fix_d = intern(&mut model, "FIXD");
    let region = intern(&mut model, "K1");
    let airway = intern(&mut model, "V1");
    for (lat, lon, ident) in [
        (415_000_000, -865_000_000, fix_c),
        (405_000_000, -855_000_000, fix_d),
    ] {
        let points = &mut model.points;
        points.kind.push(m::point_kind::FIX);
        points.lat.push(lat);
        points.lon.push(lon);
        points.elev_ft.push(m::ELEV_NONE);
        points.ident.push(ident);
        points.alt_ident.push(m::StrIx::NONE);
        points.region.push(region);
        points.scope.push(m::StrIx::NONE);
        points.name.push(m::StrIx::NONE);
        for (column, value) in [
            (&mut points.src_nasr, false),
            (&mut points.src_cifp, false),
            (&mut points.in_area, true),
            (&mut points.cls_b, false),
            (&mut points.cls_c, false),
            (&mut points.cls_d, false),
            (&mut points.cls_e, false),
        ] {
            m::bit_push(column, value);
        }
    }
    model.airways.designator.push(airway);
    model.airways.location.push(b'C');
    model.airways.legs.push(m::Span {
        start: m::AirwayLegIx::new(0),
        len: 4,
    });
    for (from, to) in [(0, 2), (2, 1), (0, 3), (3, 1)] {
        let legs = &mut model.airway_legs;
        legs.from.push(m::PointIx::new(from));
        legs.to.push(m::PointIx::new(to));
        legs.mea_ft.push(m::ALT_NONE);
        legs.mea_opp_ft.push(m::ALT_NONE);
        legs.gps_mea_ft.push(m::ALT_NONE);
        legs.mea_dir.push(m::compass::NONE);
        legs.gps_mea_dir.push(m::compass::NONE);
        m::bit_push(&mut legs.gap, false);
        m::bit_push(&mut legs.signal_gap, false);
        m::bit_push(&mut legs.dogleg, false);
    }
    model
}

fn confirmed(
    engine: &mut oa_regional_session::runtime::RegionalRuntime,
) -> oa_regional_session::runtime::RegionalFrame {
    let tentative = regional_step(engine, &start()).unwrap();
    assert!(
        tentative.surveillance.tracks.is_empty(),
        "one report is intentionally tentative"
    );
    regional_step(engine, &confirmation_batch()).unwrap()
}

fn confirmation_batch() -> ReceiptBatch {
    ReceiptBatch {
        receipt_ns: 2 * SECOND,
        source_clock_regressions: 0,
        events: vec![
            row(
                2 * SECOND,
                3,
                "SURVEILLANCE",
                1,
                0xabc101,
                "POS\t410000000\t-869988000\t10000\t100000\t0\t0\tCALLSIGN\tABC101",
            ),
            row(
                2 * SECOND,
                4,
                "SURVEILLANCE",
                2,
                0xabc102,
                "POS\t410000000\t-869912000\t10000\t-100000\t0\t0\tCALLSIGN\tABC102",
            ),
        ],
        route_text: oa_regional_input::test_texts::all(),
    }
}

fn set_position_altitude(batch: &mut ReceiptBatch, altitude_ft: i32) {
    for event in &mut batch.events {
        if let oa_regional_session::EventKind::Position {
            altitude_ft: field, ..
        } = &mut event.kind
        {
            *field = Some(altitude_ft);
        }
    }
}

// REQ: OA-REG-015
#[test]
fn selection_and_console_replace_only_controls_and_keep_the_observation_epoch() {
    use oa_regional_session::runtime::{
        regional_console_overlay, regional_pixels, regional_select,
    };
    let mut engine = runtime();
    let frame = confirmed(&mut engine);
    let view = frame
        .controller_views
        .iter()
        .find(|view| view.address == 0xabc101)
        .unwrap();
    let selected = regional_select(
        &mut engine,
        view.address,
        view.generation,
        Some(view.identity),
    )
    .unwrap();
    for _ in 0..100 {
        let edited = regional_console_overlay(&mut engine, "INPUT ASSIGNED 12000").unwrap();
        assert_ne!(edited, selected);
        assert_eq!(regional_console_overlay(&mut engine, "").unwrap(), selected);
    }
    let before = regional_pixels(&engine).unwrap().to_vec();
    assert!(regional_console_overlay(&mut engine, "bad\ninput").is_err());
    assert_eq!(regional_pixels(&engine).unwrap(), before);
    let next = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: Vec::new(),
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(next.controller_selected_address, Some(view.address));
    assert_eq!(next.controller_selection, Some(view.identity));
    assert_eq!(next.surveillance.time_ns, 3 * SECOND);
    assert_eq!(next.surveillance.ca_stats.tracks, 2);
    assert!(regional_select(
        &mut engine,
        view.address,
        view.generation + 1,
        Some(view.identity)
    )
    .is_err());
    assert!(
        regional_pixels(&engine).is_ok(),
        "ordinary selection refusal remains visible"
    );
    let next = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 4 * SECOND,
            source_clock_regressions: 0,
            events: Vec::new(),
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .unwrap();
    assert_eq!(next.controller_selected_address, None);
    assert_eq!(next.controller_selection, None);
}

// REQ: OA-REG-004
#[test]
fn actual_tracker_flight_route_ca_and_scope_share_one_cutoff() {
    let frame = confirmed(&mut runtime());
    assert_eq!(frame.surveillance.tracks.len(), 2);
    assert_eq!(frame.surveillance.displayed, 2);
    assert_eq!(frame.surveillance.time_ns, 2 * SECOND);
    assert_eq!(frame.flights.len(), 2);
    for flight in &frame.flights {
        assert!(flight.refusal.is_none(), "{}", flight.refusal_text());
        let view = flight.view.as_deref().copied().unwrap();
        assert_eq!(view.address, flight.address);
        let forecast = *flight.trajectory.as_deref().unwrap();
        assert_eq!(forecast.key.aircraft_address, flight.address);
        assert_eq!(forecast.cutoff_ms, 2000);
        assert_eq!(
            forecast.horizons[0].altitude_ft, 10000,
            "a level observation must not teleport to its clearance"
        );
        assert_ne!(forecast.horizons[0].lat_e7, i32::MIN);
    }
    assert!(
        !frame.surveillance.ca_open.is_empty(),
        "two closing aircraft are already inside development minima"
    );
}

// REQ: OA-REG-018
#[test]
fn la2014_extreme_altitude_survives_malformed_route_quarantine() {
    let mut engine = runtime();
    let mut initial = start();
    set_position_altitude(&mut initial, 100_000);
    let tentative = regional_step(&mut engine, &initial).unwrap();
    assert!(tentative.surveillance.tracks.is_empty());

    let mut confirmation = confirmation_batch();
    set_position_altitude(&mut confirmation, 100_000);
    let retained = regional_step(&mut engine, &confirmation).unwrap();
    assert!(retained.surveillance.displayed > 0);
    let high_track = retained
        .surveillance
        .tracks
        .iter()
        .find(|track| track.address == 0xabc101)
        .unwrap();
    assert_eq!(high_track.altitude_ft, 100_000);

    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(
                    3 * SECOND,
                    5,
                    "ROUTE",
                    1,
                    0xabc101,
                    "FILED_ROUTE\tPLAN00000001\tFIXB\tTHIS IS NOT A ROUTE",
                ),
                row(
                    3 * SECOND,
                    5,
                    "SURVEILLANCE",
                    1,
                    0xabc101,
                    "POS\t410000000\t-869988000\t100000\t100000\t0\t0",
                ),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .expect("a known malformed route item must not discard its healthy neighbor");

    assert_eq!(frame.quarantine.records.len(), 1);
    let refused = &frame.quarantine.records[0];
    assert_eq!(
        refused.identity.source,
        oa_quarantine::InputSource::FlightData
    );
    assert_eq!(refused.identity.source_instance, 1);
    // The item id is the cutoff number times the default receipt limit, 8,192, written out here and not read from the profile.
    assert_eq!(refused.identity.item_id, 3 * 8192);
    assert_eq!(
        refused.reasons.0,
        oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID
    );
    assert_eq!(frame.input.input_events, 2);
    assert_eq!(frame.input.source_events[0], 1);
    assert_eq!(frame.quarantine.source_stats[0].queued, 1);
    assert_eq!(frame.quarantine.source_stats[1].accepted, 5);
    assert_eq!(frame.quarantine.source_stats[1].queued, 0);
    let later = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 4 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                4 * SECOND,
                6,
                "ROUTE",
                1,
                0xabc101,
                &format!("FILED_ROUTE\tPLAN00000001\tFIXB\t{ROUTE}"),
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .expect("later valid route revision should restore availability for its cutoff");
    assert_eq!(later.quarantine.records.len(), 0);
    assert_eq!(later.quarantine.source_stats[0].queued, 1);
    assert_eq!(
        later.quarantine.source_stats[0].accepted,
        initial_flight_source_rows() + 1
    );
}

// REQ: OA-REG-018
#[test]
fn nats2023_repeated_local_name_resolves_with_full_region_identity_at_runtime() {
    let mut engine = runtime_with_model(repeated_name_model());
    confirmed(&mut engine);
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(
                    3 * SECOND,
                    5,
                    "SURVEILLANCE",
                    1,
                    0xabc101,
                    "POS\t410000000\t-869988000\t65000\t100000\t0\t0",
                ),
                row(
                    3 * SECOND,
                    5,
                    "ROUTE",
                    1,
                    0xabc101,
                    "FILED_ROUTE\tPLAN00000001\tFIXB\tFIX:FIXA:K2:1:- FIX:FIXB:K1:1:-",
                ),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .expect("full route identity and high but supported altitude remain admissible");

    assert_eq!(frame.quarantine.records.len(), 0);
    assert_eq!(frame.input.source_events, [1, 0, 1, 0, 0]);
    assert_eq!(
        frame.quarantine.source_stats[0].accepted,
        initial_flight_source_rows() + 1
    );
    assert_eq!(frame.quarantine.source_stats[0].queued, 0);
    assert_eq!(frame.quarantine.source_stats[1].accepted, 5);
    assert_eq!(frame.quarantine.source_stats[1].queued, 0);
}

// REQ: OA-REG-018
#[test]
fn ambiguous_route_is_quarantined_and_following_healthy_item_commits() {
    let mut engine = runtime_with_model(ambiguous_airway_model());
    confirmed(&mut engine);
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(
                    3 * SECOND,
                    5,
                    "ROUTE",
                    1,
                    0xabc101,
                    "FILED_ROUTE\tPLAN00000001\tFIXB\tAWY:V1:C:FIXA:K1:1:-:FIXB:K1:1:-:12000",
                ),
                row(
                    3 * SECOND,
                    5,
                    "SURVEILLANCE",
                    1,
                    0xabc101,
                    "POS\t410000000\t-869988000\t10000\t100000\t0\t0",
                ),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .expect("ambiguous route is isolated and the next normalized item is handled");

    assert_eq!(frame.quarantine.records.len(), 1);
    assert_eq!(
        frame.quarantine.records[0].reasons.0,
        oa_quarantine::REASON_WAYPOINT_NAME_AMBIGUOUS
    );
    assert_eq!(frame.quarantine.records[0].identity.item_id, 3 * 8192);
    assert_eq!(frame.quarantine.source_stats[0].queued, 1);
    assert_eq!(frame.quarantine.source_stats[1].accepted, 5);
    assert_eq!(frame.quarantine.source_stats[1].queued, 0);

    let later = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 4 * SECOND,
            source_clock_regressions: 0,
            events: vec![row(
                4 * SECOND,
                6,
                "ROUTE",
                1,
                0xabc101,
                &format!("FILED_ROUTE\tPLAN00000001\tFIXB\t{ROUTE}"),
            )],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .expect("a later valid amendment remains acceptable after the fenced refusal");
    assert_eq!(later.quarantine.records.len(), 0);
    assert_eq!(later.quarantine.source_stats[0].queued, 1);
    assert_eq!(
        later.quarantine.source_stats[0].accepted,
        initial_flight_source_rows() + 1
    );
}

// Derivation: the refusal here is of an owner row of the plain form (`OWNER`), the path of an entry:
// it keeps the take rule. The controlling unit of the recorded SFDPS feed is another operation
// (`OWNER_FEED`) and is applied (row w5-03, `a_feed_owner_change_is_applied_and_counted_...`).
// REQ: OA-REG-018
#[test]
fn staged_flight_adapter_refusal_does_not_advance_or_block_following_operation() {
    let mut engine = runtime();
    confirmed(&mut engine);
    let frame = regional_step(
        &mut engine,
        &ReceiptBatch {
            receipt_ns: 3 * SECOND,
            source_clock_regressions: 0,
            events: vec![
                row(
                    3 * SECOND,
                    9,
                    "FLIGHT",
                    1,
                    0xabc101,
                    "FLIGHT\tOWNER\tSECTOR2",
                ),
                row(
                    3 * SECOND,
                    10,
                    "FLIGHT",
                    1,
                    0xabc101,
                    "FLIGHT\tASSIGNED\t13000",
                ),
            ],
            route_text: oa_regional_input::test_texts::all(),
        },
    )
    .expect("a staged adapter refusal must permit a following valid operation");

    assert_eq!(frame.quarantine.records.len(), 1);
    assert_eq!(frame.quarantine.records[0].identity.item_id, 3 * 8192);
    assert_eq!(
        frame.quarantine.records[0].reasons.0,
        oa_quarantine::REASON_INPUT_INVALID
    );
    assert_eq!(frame.quarantine.source_stats[0].queued, 1);
    assert_eq!(
        frame.quarantine.source_stats[0].accepted,
        initial_flight_source_rows() + 1
    );
    assert_eq!(frame.flight_report.adapter.owner_change_requires_take, 1);
    let flight = frame
        .flights
        .iter()
        .find(|flight| flight.address == 0xabc101)
        .unwrap();
    let view = flight.view.as_deref().copied().unwrap();
    assert_eq!(view.owner_unit, *b"SECTOR1\0");
    assert_eq!(view.assigned.form, oa_flight::ALT_SIMPLE);
    assert_eq!(view.assigned.a_ft, 13_000);
}

// REQ: OA-REG-005
#[test]
fn replayed_prefix_is_identical_and_future_amendments_do_not_change_it() {
    let mut first = runtime();
    let before = confirmed(&mut first);
    let amendment = ReceiptBatch {
        receipt_ns: 3 * SECOND,
        source_clock_regressions: 0,
        events: vec![row(
            3 * SECOND,
            9,
            "FLIGHT",
            1,
            0xabc101,
            "FLIGHT\tUNASSIGNED",
        )],
        route_text: oa_regional_input::test_texts::all(),
    };
    let later = regional_step(&mut first, &amendment).unwrap();
    assert_eq!(
        later.flights[0]
            .view
            .as_deref()
            .copied()
            .unwrap()
            .assigned
            .form,
        oa_flight::ALT_NIL
    );
    let independently_reconstructed = confirmed(&mut runtime());
    assert_eq!(before, independently_reconstructed);
}

// Mutation killed: poisoning the runtime after a rejected frame, or partially committing it,
// makes the next valid frame differ from an independently reconstructed continuation.
// REQ: OA-REG-006
#[test]
fn route_plan_mismatch_refuses_old_route_and_failed_frame_rolls_back_for_continuation() {
    let mut engine = runtime();
    confirmed(&mut engine);
    let changed = ReceiptBatch {
        receipt_ns: 3 * SECOND,
        source_clock_regressions: 0,
        events: vec![row(
            3 * SECOND,
            9,
            "FLIGHT",
            1,
            0xabc101,
            "FLIGHT\tPLAN\tPLAN00000003\t2",
        )],
        route_text: oa_regional_input::test_texts::all(),
    };
    let frame = regional_step(&mut engine, &changed).unwrap();
    assert!(frame.flights[0].trajectory.is_none());
    assert!(
        frame.flights[0]
            .refusal_text()
            .contains("NoAvailableEvidence"),
        "route plan change must refuse without matching full-key route evidence: {}",
        frame.flights[0].refusal_text()
    );
    let mut independent = runtime();
    confirmed(&mut independent);
    assert_eq!(regional_step(&mut independent, &changed).unwrap(), frame);
    let invalid = ReceiptBatch {
        receipt_ns: 3 * SECOND,
        source_clock_regressions: 0,
        events: Vec::new(),
        route_text: oa_regional_input::test_texts::all(),
    };
    assert!(regional_step(&mut engine, &invalid).is_err());
    let next = ReceiptBatch {
        receipt_ns: 4 * SECOND,
        source_clock_regressions: 0,
        events: vec![row(
            4 * SECOND,
            9,
            "SURVEILLANCE",
            1,
            0xabc101,
            "FEED\tDOWN\t1",
        )],
        route_text: oa_regional_input::test_texts::all(),
    };
    let recovered = regional_step(&mut engine, &next).expect("valid continuation after refusal");
    let expected = regional_step(&mut independent, &next).expect("independent valid continuation");
    assert_eq!(recovered, expected);
    assert!(recovered.surveillance.surveillance_withheld);
}

// Mutation killed: enforcing the default critical receipt limit only during parser admission,
// or allowing an over-limit runtime cutoff to commit before refusing it.
// REQ: OA-REG-019, OA-TRK-451
#[test]
fn default_runtime_trims_an_overfull_critical_cutoff_and_keeps_the_valid_continuation() {
    let mut engine = small_edge_runtime();
    confirmed(&mut engine);
    let mut independent = small_edge_runtime();
    confirmed(&mut independent);
    let overfull = ReceiptBatch {
        receipt_ns: 3 * SECOND,
        source_clock_regressions: 0,
        events: (1..=MAX_EVENTS_PER_RECEIPT + 1)
            .map(|sequence| {
                row(
                    3 * SECOND,
                    sequence as u64,
                    "SURVEILLANCE",
                    1,
                    0xabc101,
                    "FEED\tUP\t1",
                )
            })
            .collect(),
        route_text: oa_regional_input::test_texts::all(),
    };
    // One feed row past the limit is that source's own excess (OA-TRK-451): the cutoff is taken with
    // the first 256 rows, the same in both runtimes.
    let taken = regional_step(&mut engine, &overfull).expect("the trimmed cutoff is taken");
    assert_eq!(
        usize::from(taken.input.input_events),
        MAX_EVENTS_PER_RECEIPT
    );
    let independent_taken =
        regional_step(&mut independent, &overfull).expect("the same cutoff is taken alike");
    assert_eq!(taken, independent_taken);
    let continuation = ReceiptBatch {
        receipt_ns: 4 * SECOND,
        source_clock_regressions: 0,
        events: vec![row(
            4 * SECOND,
            u64::try_from(MAX_EVENTS_PER_RECEIPT + 2).expect("sequence fits u64"),
            "SURVEILLANCE",
            1,
            0xabc101,
            "FEED\tDOWN\t1",
        )],
        route_text: oa_regional_input::test_texts::all(),
    };
    let after_refusal = regional_step(&mut engine, &continuation)
        .expect("runtime continues after the trimmed cutoff");
    let independent_frame = regional_step(&mut independent, &continuation)
        .expect("independent runtime accepts the same valid continuation");
    assert_eq!(after_refusal, independent_frame);
    assert!(after_refusal.surveillance.surveillance_withheld);
}

// REQ: OA-REG-007
#[test]
fn feed_loss_is_visible_without_erasing_or_reidentifying_traffic() {
    let mut engine = runtime();
    confirmed(&mut engine);
    let loss = ReceiptBatch {
        receipt_ns: 6 * SECOND,
        source_clock_regressions: 0,
        events: vec![row(
            6 * SECOND,
            5,
            "SURVEILLANCE",
            1,
            0xabc101,
            "FEED\tDOWN\t1",
        )],
        route_text: oa_regional_input::test_texts::all(),
    };
    let frame = regional_step(&mut engine, &loss).unwrap();
    assert!(frame.surveillance.surveillance_withheld);
    assert!(frame.surveillance.tracks.is_empty());
    assert!(frame.surveillance.withheld_tracks >= 2);
    assert_eq!(frame.flight_data.len(), 2, "flight data survives feed loss");
    assert!(
        frame
            .surveillance
            .warnings
            .iter()
            .any(|text| text.contains("TRACK") && text.contains("LOST")),
        "{:?}",
        frame.surveillance.warnings
    );
}

fn first_flight_key() -> FlightKey {
    FlightKey {
        gufi: 1u128.to_be_bytes(),
        aircraft_address: 0xabc101,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000001",
    }
}

fn performance_for(key: FlightKey) -> PerformanceEnvelope {
    PerformanceEnvelope {
        key,
        reserved_key_align: [0; 4],
        source_ms: 1_000,
        available_ms: 2_000,
        message_id: 9001,
        max_age_ms: 5_000,
        max_climb_fpm: 600,
        max_descent_fpm: 600,
        max_groundspeed_mmps: 1_000_000,
        reserved_speed_cap: 0,
        source: PerformanceSource::Measured,
        status: PerformanceStatus::Valid,
        reserved: [0; 6],
    }
}

fn confirmed_with_performance(
    performance: &[PerformanceEnvelope],
) -> oa_regional_session::runtime::RegionalFrame {
    let mut engine = runtime();
    regional_step(&mut engine, &start()).unwrap();
    regional_step_with_performance(&mut engine, &confirmation_batch(), performance).unwrap()
}

// REQ: OA-REG-014
#[test]
fn opt_in_uses_full_key_performance_and_preserves_horizontal_only_results() {
    let baseline = confirmed(&mut runtime());
    for flight in &baseline.flights {
        assert!(baseline.vertical_profile(flight).is_none());
        assert_eq!(
            flight.vertical_refusal_text(),
            "vertical profile not requested"
        );
    }

    let envelope = performance_for(first_flight_key());
    let opt_in = confirmed_with_performance(&[envelope]);
    let baseline_first = baseline
        .flights
        .iter()
        .find(|f| f.address == 0xabc101)
        .unwrap();
    let opt_in_first = opt_in
        .flights
        .iter()
        .find(|f| f.address == 0xabc101)
        .unwrap();
    assert_eq!(baseline_first.trajectory, opt_in_first.trajectory);
    let profile = opt_in.vertical_profile(opt_in_first).unwrap();
    assert_eq!(profile.performance, envelope);
    assert_eq!(profile.key, envelope.key);
    assert_eq!(
        profile.availability,
        oa_flight::trajectory::Availability::Available
    );
    assert_eq!(
        profile.points[0].availability,
        oa_flight::trajectory::Availability::Available
    );
    assert_eq!(profile.points[0].reachable_min_ft, 10_000);
    assert!(profile.points[0].reachable_max_ft >= 10_000);
    assert!(opt_in_first.vertical_refusal_text().is_empty());

    let other_flight = opt_in
        .flights
        .iter()
        .find(|f| f.address == 0xabc102)
        .unwrap();
    assert!(opt_in.vertical_profile(other_flight).is_none());
    assert!(other_flight
        .vertical_refusal_text()
        .contains("full flight key"));

    let disabled = confirmed_with_performance(&[]);
    for expected in &baseline.flights {
        let actual = disabled
            .flights
            .iter()
            .find(|f| f.address == expected.address)
            .unwrap();
        assert_eq!(expected.trajectory, actual.trajectory);
        assert!(disabled.vertical_profile(actual).is_none());
    }
}

// REQ: OA-REG-014
#[test]
fn only_one_eligible_exact_full_key_envelope_is_selected() {
    let mut mismatched_key = first_flight_key();
    mismatched_key.plan_id[0] ^= 1;
    let mismatch_frame = confirmed_with_performance(&[performance_for(mismatched_key)]);
    let mismatch = mismatch_frame
        .flights
        .iter()
        .find(|f| f.address == 0xabc101)
        .unwrap();
    assert!(mismatch.trajectory.is_some());
    assert!(mismatch_frame.vertical_profile(mismatch).is_none());
    assert!(mismatch.vertical_refusal_text().contains("full flight key"));

    let envelope = performance_for(first_flight_key());
    let duplicate_frame = confirmed_with_performance(&[envelope, envelope]);
    let duplicate = duplicate_frame
        .flights
        .iter()
        .find(|f| f.address == 0xabc101)
        .unwrap();
    assert!(duplicate.trajectory.is_some());
    assert!(duplicate_frame.vertical_profile(duplicate).is_none());
    assert!(duplicate
        .vertical_refusal_text()
        .contains("duplicate eligible"));
}

// REQ: OA-REG-014
#[test]
fn future_performance_payload_does_not_change_the_eligible_profile_or_baseline() {
    let eligible = performance_for(first_flight_key());
    let expected = confirmed_with_performance(&[eligible]);

    let mut future = eligible;
    future.source_ms = 2_001;
    future.available_ms = 2_002;
    future.key.plan_id = [b'X'; 12];
    future.max_climb_fpm = u32::MAX;
    future.max_descent_fpm = u32::MAX;
    future.max_groundspeed_mmps = u32::MAX;
    future.reserved_key_align = [1; 4];
    future.reserved = [1; 6];
    future.status = PerformanceStatus::Contradictory;
    let actual = confirmed_with_performance(&[eligible, future]);
    assert_eq!(actual, expected);
}

// REQ: OA-REG-014
#[test]
fn over_capacity_performance_slice_refuses_before_runtime_mutation() {
    let mut engine = runtime();
    let envelope = performance_for(first_flight_key());
    let rows = vec![envelope; MAX_PERFORMANCE_ENVELOPES + 1];
    let error = regional_step_with_performance(&mut engine, &start(), &rows).unwrap_err();
    assert!(error.contains("performance envelope slice exceeds"));

    let frame = regional_step(&mut engine, &start()).unwrap();
    assert_eq!(frame.sequence, 1);
    assert!(frame.flights.is_empty());
}

fn pos(t: i64, seq: u64, address: u32) -> oa_regional_session::NormalizedEvent {
    row(
        t,
        seq,
        "SURVEILLANCE",
        0,
        address,
        "POS\t410000000\t-870000000\t10000\t0\t0\t0",
    )
}

fn feed(t: i64, seq: u64, source: &str, state: &str) -> oa_regional_session::NormalizedEvent {
    row(t, seq, source, 0, 0, &format!("FEED\t{state}\t2"))
}

fn step_at(
    engine: &mut oa_regional_session::runtime::RegionalRuntime,
    t: i64,
    events: Vec<oa_regional_session::NormalizedEvent>,
) -> Result<oa_regional_session::runtime::RegionalFrame, String> {
    regional_step(
        engine,
        &ReceiptBatch {
            receipt_ns: t,
            source_clock_regressions: 0,
            events,
            route_text: oa_regional_input::test_texts::all(),
        },
    )
}

/// A track confirmed by 1 s and 2 s reports, then `FEED DOWN` on the surveillance feed at 3 s.
fn engine_down_at_three_seconds() -> (
    oa_regional_session::runtime::RegionalRuntime,
    oa_regional_session::runtime::RegionalFrame,
) {
    let mut engine = runtime();
    step_at(&mut engine, SECOND, vec![pos(SECOND, 1, 0xabc101)]).unwrap();
    let live = step_at(&mut engine, 2 * SECOND, vec![pos(2 * SECOND, 2, 0xabc101)]).unwrap();
    assert_eq!(live.surveillance.tracks.len(), 1);
    let down = step_at(
        &mut engine,
        3 * SECOND,
        vec![feed(3 * SECOND, 3, "SURVEILLANCE", "DOWN")],
    )
    .unwrap();
    (engine, down)
}

// Derivation: a track is confirmed at 2 s and the surveillance feed is declared DOWN at 3 s (the
// only feed that supplied data). The runtime frames are made per receipt group, not on a clock,
// so the frame at the gap start (3 s) is the state shown for the whole gap: the surveillance feed
// is Lost, the track and CA products are Withheld (Unavailable), no track is drawn. The next group
// is 61 s or 10 min later with `FEED UP` and a new aircraft: the gap is accepted, the feed shows
// its data age and the products stay withheld until a second report is accepted a second later
// (then Live, CA Available), and the
// track the tracker dropped over the gap is counted once in `tracks_dropped_in_outage`.
// REQ: OA-REG-035
#[test]
fn a_declared_outage_replays_through_with_the_feed_down_and_the_nets_unavailable() {
    use oa_display::core::safety::FeedState;
    use oa_regional_session::surveillance::{ProductAvailability, ProductUnavailableReason};
    for gap_s in [61i64, 600] {
        let (mut engine, down) = engine_down_at_three_seconds();
        assert!(matches!(
            down.surveillance.feeds[0].state,
            FeedState::Lost { .. }
        ));
        let unavailable =
            ProductAvailability::Withheld(ProductUnavailableReason::SurveillanceFeedUnavailable);
        assert_eq!(down.surveillance.ca_product, unavailable);
        assert_eq!(down.surveillance.track_product, unavailable);
        assert!(down.surveillance.surveillance_withheld);
        assert!(down.surveillance.tracks.is_empty());
        assert_eq!(down.surveillance.tracks_dropped_in_outage, 0);

        let resume = (3 + gap_s) * SECOND;
        let up = step_at(
            &mut engine,
            resume,
            vec![
                feed(resume, 4, "SURVEILLANCE", "UP"),
                pos(resume, 5, 0xabc102),
            ],
        )
        .expect("a declared outage gap is accepted");
        // The new aircraft's first report is not yet an accepted track measurement, so the track
        // feed still shows its data age (Lost, over the gap) and is not called healthy.
        assert!(
            matches!(up.surveillance.feeds[0].state, FeedState::Lost { age_ms } if age_ms >= 60_000),
            "{gap_s}"
        );
        // Products stay withheld on the UP frame: it is not a healthy look yet.
        assert!(up.surveillance.surveillance_withheld);
        assert_eq!(up.surveillance.tracks_dropped_in_outage, 1, "gap {gap_s} s");
        // The second report a second later is accepted: the feed is Live and CA runs again.
        let next = resume + SECOND;
        let live = step_at(&mut engine, next, vec![pos(next, 6, 0xabc102)]).unwrap();
        assert_eq!(live.surveillance.feeds[0].state, FeedState::Live, "{gap_s}");
        assert_eq!(live.surveillance.ca_product, ProductAvailability::Available);
        assert!(!live.surveillance.surveillance_withheld);
        assert_eq!(live.surveillance.tracks_dropped_in_outage, 1);
    }
}

// Derivation: two aircraft in an open conflict alert at 2 s, then no input and no DOWN, and the same
// two reported again from 2 s + gap. The tracker holds the first reports, a step of its clock nothing
// confirms yet, and has dropped both tracks past 60 s: that frame says the surveillance feed is lost,
// with the gap as its age, and has no alert. The next two reports start and confirm new tracks, and
// an alert starts then, not at 2 s.
// REQ: OA-REG-035
#[test]
fn a_session_goes_on_after_an_undeclared_gap_of_any_length_and_says_it() {
    use oa_display::core::safety::FeedState;
    use oa_display_interface::STATUS_FEED;
    for gap_s in [61i64, 3_600, 60 * 86_400] {
        let mut engine = runtime();
        assert!(!confirmed(&mut engine).surveillance.ca_open.is_empty());
        let at = (2 + gap_s) * SECOND;
        let again = |batch: ReceiptBatch, t: i64, sequence: u64| {
            let mut pair = batch.events;
            pair.retain(|e| e.source == oa_regional_session::SourceKind::Surveillance);
            for event in &mut pair {
                (event.receipt_ns, event.input_receipt_ns, event.source_ns) = (t, t, t);
                event.sequence += sequence;
            }
            pair
        };
        let first = step_at(&mut engine, at, again(start(), at, 4)).unwrap();
        let lost = u32::try_from(gap_s * 1_000).map_or(FeedState::LostAgeOverflow, |age_ms| {
            FeedState::Lost { age_ms }
        });
        assert_eq!(first.surveillance.feeds[0].state, lost);
        assert_eq!(first.surveillance.tracks_dropped_in_outage, 2);
        assert!(first.surveillance.surveillance_withheld);
        let shown = engine.presentation_frame().unwrap();
        assert!(shown.alerts.is_empty(), "{gap_s}");
        let said = |s: &oa_display_interface::StatusRecord| {
            s.kind == STATUS_FEED && s.text.as_str().starts_with("FEED TRACK LOST")
        };
        assert!(shown.statuses.iter().any(said), "{gap_s}");
        let second = again(start(), at + SECOND, 6);
        let second = step_at(&mut engine, at + SECOND, second).unwrap();
        assert_eq!(second.surveillance.feeds[0].state, FeedState::Live);
        let next = again(confirmation_batch(), at + 2 * SECOND, 6);
        let next = step_at(&mut engine, at + 2 * SECOND, next).unwrap();
        assert_eq!(next.surveillance.tracks.len(), 2);
        assert_eq!(
            next.surveillance.ca_open.len(),
            1,
            "{:?}",
            next.surveillance
        );
        assert!(next.surveillance.ca_open.iter().all(|a| a.start_ns >= at));
    }
}

// Derivation: the surveillance feed is DOWN from 3 s while the flight feed keeps supplying data
// every 50 s (3 s, 53 s, 103 s): no gap between frames exceeds 60 s, so no declaration is needed
// and every frame is accepted; the surveillance feed shows Lost in each and its products stay
// Withheld, exactly as a one-sided DOWN did before.
// REQ: OA-REG-035
#[test]
fn a_one_sided_outage_needs_no_declared_gap_and_shows_down() {
    use oa_display::core::safety::FeedState;
    use oa_regional_session::surveillance::{ProductAvailability, ProductUnavailableReason};
    let mut engine = runtime();
    step_at(&mut engine, SECOND, vec![pos(SECOND, 1, 0xabc101)]).unwrap();
    step_at(
        &mut engine,
        3 * SECOND,
        vec![
            feed(3 * SECOND, 2, "SURVEILLANCE", "DOWN"),
            feed(3 * SECOND, 2, "FLIGHT", "UP"),
        ],
    )
    .unwrap();
    for (index, second) in [53i64, 103].into_iter().enumerate() {
        let frame = step_at(
            &mut engine,
            second * SECOND,
            vec![feed(second * SECOND, 3 + index as u64, "FLIGHT", "UP")],
        )
        .unwrap();
        assert!(matches!(
            frame.surveillance.feeds[0].state,
            FeedState::Lost { .. }
        ));
        assert_eq!(
            frame.surveillance.ca_product,
            ProductAvailability::Withheld(ProductUnavailableReason::SurveillanceFeedUnavailable)
        );
        assert_eq!(frame.surveillance.tracks_dropped_in_outage, 0);
    }
}

fn frame_pin(frame: &oa_regional_session::runtime::RegionalFrame) -> (String, String) {
    // The conflict-alert grid work counter is the one output the scan changed (it no longer pays
    // for cells with no aircraft), so the text is hashed with its value left out.
    let mut text = format!("{frame:#?}");
    while let Some(i) = text.find("grid_work: ") {
        let from = i + "grid_work: ".len();
        let to = from + text[from..].find(|c: char| !c.is_ascii_digit()).unwrap();
        text.replace_range(i..to, "gw: X");
    }
    // The first-report counters are new frame fields, not a change of any recorded output: the text
    // is hashed without them, so the recorded values stand.
    if let Some(i) = text.find("first_reports: FirstReportStats") {
        let to = i + text[i..].find("ground_transitions_applied: ").unwrap();
        text.replace_range(i..to, "");
    }
    // The list of terrain inhibits in force is a new frame field (OA-CA-062); none is in force
    // here, so the text is hashed without its line and the recorded values stand.
    if let Some(i) = text.find("terrain_inhibits: [],\n") {
        let indent = text[..i].len() - text[..i].trim_end_matches(' ').len();
        text.replace_range(i..i + "terrain_inhibits: [],\n".len() + indent, "");
    }
    // The count of pairs left out as untracked (OA-CA-078) is a new frame field, not a change of any
    // recorded output: the text is hashed without its line, so the recorded values stand.
    while let Some(i) = text.find("untracked_pairs: ") {
        let from = text[..i].rfind('\n').map_or(0, |n| n + 1);
        let to = i + text[i..].find('\n').map_or(text.len() - i, |n| n + 1);
        text.replace_range(from..to, "");
    }
    (
        oa_sha256::to_hex(&oa_sha256::sha256(text.as_bytes())),
        oa_sha256::to_hex(&frame.surveillance.frame_sha256),
    )
}

// Byte-identity pin for the FlightEvidence memory cut. The expected values were recorded on
// origin/main at c929299 (95ee508, this pin on top of it with no source change) (before the profile table and refusal codes existed): the SHA-256 of each
// frame's full `{:#?}` evidence text (the text the CLI and operator write and hash into receipts)
// and the rendered-frame SHA-256. Evidence rows, refusal texts and profiles must print unchanged.
// Re-pinned for the speed rule, the altitude restart and the ICAO window: the frame text prints
// the tracker counters, which gained `speed_implausible`, `moves_alt_restarted` and
// `init_window_extended`; the rendered-frame hashes did not change.
// Re-pinned for the scope's colour key and data block layout (OA-DSP-040, OA-DSP-085): the rendered
// frames differ (the frame text prints their hash), the evidence rows do not.
// Re-pinned for the altitude deviation count: the frame text prints `altitude_deviation_tracks: 0`
// in the traffic stats; with that line left out every text hash above is reproduced, and the
// rendered-frame hashes did not change.
// Re-pinned for the tags and altitude forms on the live blocks (OA-DSP-101, OA-DSP-103): the text
// hashes and rendered-frame hashes of the four fixtures with a flight view and an open conflict
// move; the others (plan_changed's rendered frame, unknown_flight) do not. With the marks left out
// every earlier value is reproduced.
// Re-pinned for the duplicate-code track count (`duplicate_code_tracks`, in the traffic statistics) and
// the beacon bank's refusal count (`beacon_codes_refused`, in the flight driver statistics): both print 0
// here; with those two lines cut from the text the previous hashes come back, and the rendered-frame
// hashes did not change.
// Combined pin of the tag, count and first-report causes above: with the new text fields cut, the symbols
// off and the session marks off, every hash here is the base value (checked).
// Re-pinned for the conflict probe: the safety stats in the frame text gained the probe_lines count;
// with that field hidden every text hash above is reproduced, and the rendered-frame hashes and the
// evidence rows did not change.
// Re-pinned (7 Dec 2026, OA-REG-102) for the 962 px default frame and the banner texts that carry the
// next step: the text hashes move with the warning texts and the drawn-target counts of the wider scope
// (checked by dumping the six frame texts on the base and on this change, nothing else differs), and
// the rendered-frame hashes move with the frame width.
// Re-pinned (7 Dec 2026, OA-FLT-072) for the aircraft type operation: the flight statistics in the frame text
// gained 13 slots in `refused_by_operation_reason`. Checked by dumping the six frame texts on the base and on
// this change and comparing the tokens: the only difference is 13 added `0` values per frame in that one array;
// the rendered-frame hashes are unchanged.
// Re-pinned (8 Dec 2026, OA-DSP-149) for block placement: dumping the six frame texts on the base and on this
// change, the only difference is the `frame_sha256` of each frame, so the text hashes move with it and so do the
// rendered-frame hashes; no evidence row, counter or text changes.
// Re-pinned (9 Dec 2026, row w2-62) for the new frame fields `ca_rate_unknown_causes` and `ca_rate_outcomes`: dumping the
// frame text on the base and on this change, the only difference is those two arrays; the text hashes move with them and
// the rendered-frame hashes are unchanged.
// Re-pinned (12 Dec 2026, OA-REG-002) for the flight liveness operation: the flight statistics in the frame
// text gained 13 slots in `refused_by_operation_reason` (the operation count 20 to 21). Checked by hashing
// the new frame text of each of the six frames with the last 13 values of that one array removed: every
// hash equals the one recorded before this change; the rendered-frame hashes are unchanged.
// Re-pinned (15 Dec 2026, OA-FLT-083) for the beacon operation: the flight statistics in the frame text gained 13
// slots in `refused_by_operation_reason` (the operation count 21 to 22). Checked by hashing the new frame text of each
// of the six frames with the last 13 values of that one array removed: every hash equals the one recorded before this
// change; the rendered-frame hashes are unchanged.
// REQ: OA-REG-014
#[test]
fn flight_evidence_cut_leaves_frame_text_and_hashes_byte_identical() {
    let mut frames = Vec::new();
    frames.push(("baseline", confirmed(&mut runtime())));
    frames.push((
        "opt_in",
        confirmed_with_performance(&[performance_for(first_flight_key())]),
    ));
    let mut mismatched_key = first_flight_key();
    mismatched_key.plan_id[0] ^= 1;
    frames.push((
        "mismatched_key",
        confirmed_with_performance(&[performance_for(mismatched_key)]),
    ));
    let envelope = performance_for(first_flight_key());
    frames.push((
        "duplicate",
        confirmed_with_performance(&[envelope, envelope]),
    ));
    let mut engine = runtime();
    confirmed(&mut engine);
    let changed = ReceiptBatch {
        receipt_ns: 3 * SECOND,
        source_clock_regressions: 0,
        events: vec![row(
            3 * SECOND,
            9,
            "FLIGHT",
            1,
            0xabc101,
            "FLIGHT\tPLAN\tPLAN00000003\t2",
        )],
        route_text: oa_regional_input::test_texts::all(),
    };
    frames.push((
        "plan_changed",
        regional_step(&mut engine, &changed).unwrap(),
    ));
    let mut bare = runtime();
    for second in [1, 2] {
        let frame = regional_step(
            &mut bare,
            &ReceiptBatch {
                receipt_ns: second * SECOND,
                source_clock_regressions: 0,
                events: vec![row(
                    second * SECOND,
                    second as u64,
                    "SURVEILLANCE",
                    0,
                    0xabc101,
                    "POS\t410000000\t-870000000\t10000\t0\t0\t0",
                )],
                route_text: oa_regional_input::test_texts::all(),
            },
        )
        .unwrap();
        if second == 2 {
            frames.push(("unknown_flight", frame));
        }
    }
    let actual: Vec<String> = frames
        .iter()
        .map(|(name, frame)| {
            let (text, rendered) = frame_pin(frame);
            format!("{name} {text} {rendered}")
        })
        .collect();
    // Re-recorded (10 Dec 2026, OA-CA-076): the frame text now prints `open_evicted: 0`, the counter of held
    // alerts evicted from a full open table (the eviction fix). Cut that one line from the text and the six
    // first values return to the ones recorded on main (baseline f8496c27...b329, opt_in 5f453a5a...d8,
    // mismatched_key 8f7b0b6c...ad88, duplicate 8460a953...a2e, plan_changed 72a8dbb2...4f23,
    // unknown_flight 51eaab1f...9d02); the second values never moved.
    // Re-recorded (10 Dec 2026, row w3-03) for the font's `!`: these frames draw a graded `CA!` tag, which was the crossed
    // box. The first five values move (both columns); unknown_flight draws none and is unchanged. Cut proof: with the `!`
    // glyph removed from `font.rs` the values before this change come back exactly (checked).
    // Re-recorded (17 Dec 2026, OA-DIF-030): status-strip safety row 8 -> 10 px, frame 1200 x 604. Both columns move: the
    // frame text prints the picture's hash and the display counts of the wider scope.
    // Re-recorded again (17 Dec 2026, OA-DSP-175) for the sound marks on the strip's data-block row and the aural events the
    // frame text prints: the first five rows move in both columns; unknown_flight sounds nothing and is unchanged.
    // Re-recorded (23 Dec 2026, OA-DSP-085, rows w4-21 and w2-54): a block in an alert keeps its rows, size and place in the
    // off half of the flash. Only plan_changed moves (both columns; was 7a9c4b31...29a2 and eac6be9d...b507). Cut
    // proof: with the off half's blank tag row and alert mark removed the old values come back exactly (checked).
    // Re-recorded (OA-DSP-116): every center now gives its own flights a full block, and this one, ZAU1, did not.
    // The first five rows move; unknown_flight has no plan. With the old block rule the old values return (checked).
    let expected: [&str; 6] = [
        "baseline 09ab9881bb70772c85f89d3cb54c7bebd2289f8934e3a3e6729096bba80b9516 207b546107b869f9b3eaeef57d64c2c272ef65790df76e8dc7f5c1aa849c739d",
        "opt_in b6ab38906516b0379a32a125dcc4af9426627b96f414101934f0d4ab23f5357a 207b546107b869f9b3eaeef57d64c2c272ef65790df76e8dc7f5c1aa849c739d",
        "mismatched_key 78b30c9442ae5370881092fd764c2f0f92cca9dbb23501992d79e2255982f056 207b546107b869f9b3eaeef57d64c2c272ef65790df76e8dc7f5c1aa849c739d",
        "duplicate 1fda9822bcd2a72035b80575bb73e979ff10c5821a013690ab29967a82c8f61a 207b546107b869f9b3eaeef57d64c2c272ef65790df76e8dc7f5c1aa849c739d",
        "plan_changed c1a42b32d0efe818592d9a2ca16a9444018016708272c84ef127a876bbb8271d 872c20c8b04edbf8738d34d86bae2d001b72701c54db99e1663d038bc1b7746c",
        "unknown_flight 1f4990d1d0bdedfd0c038ba9005bbd0ddf78da82cc4e501d1947ca242b897006 72b728a6f441674afecab786f7b00d5ab9b7e9885ae360d7dec301b104c4620b",
    ];
    assert_eq!(actual, expected, "{actual:#?}");
}

// REQ: OA-REG-014
#[test]
fn vertical_profile_table_stores_to_capacity_then_counts_every_overflow() {
    use oa_regional_session::runtime::{VerticalProfileTable, NO_VERTICAL_PROFILE};
    let frame = confirmed_with_performance(&[performance_for(first_flight_key())]);
    let row = frame
        .flights
        .iter()
        .find(|f| f.address == 0xabc101)
        .unwrap();
    let profile = *frame.vertical_profile(row).unwrap();

    let mut table = VerticalProfileTable::with_capacity(2);
    assert_eq!((table.len(), table.capacity(), table.overflow()), (0, 2, 0));
    assert!(table.is_empty());
    assert_eq!(table.store(profile), 0);
    assert_eq!(table.store(profile), 1);
    assert_eq!((table.len(), table.overflow()), (2, 0));
    assert!(!table.is_empty());
    // One past the capacity: refused, counted, nothing stored.
    assert_eq!(table.store(profile), NO_VERTICAL_PROFILE);
    assert_eq!((table.len(), table.overflow()), (2, 1));
    assert_eq!(table.store(profile), NO_VERTICAL_PROFILE);
    assert_eq!(table.overflow(), 2);
    assert_eq!(table.get(0), Some(&profile));
    assert_eq!(table.get(1), Some(&profile));
    assert_eq!(table.get(2), None);
    assert_eq!(table.get(NO_VERTICAL_PROFILE), None);

    let mut none = VerticalProfileTable::with_capacity(0);
    assert_eq!(none.store(profile), NO_VERTICAL_PROFILE);
    assert_eq!((none.len(), none.overflow()), (0, 1));
}

// REQ: OA-REG-014
#[test]
fn frame_profile_table_is_sized_to_the_offered_rows_and_holds_only_matched_flights() {
    let envelope = performance_for(first_flight_key());
    let mut other_key = first_flight_key();
    other_key.plan_id[0] ^= 1;
    let mut other = performance_for(other_key);
    other.message_id += 1;

    let none = confirmed(&mut runtime());
    assert_eq!(none.vertical_profiles.capacity(), 0);
    assert!(none.vertical_profiles.is_empty());
    assert_eq!(none.vertical_profiles.overflow(), 0);

    let empty = confirmed_with_performance(&[]);
    assert_eq!(empty.vertical_profiles.capacity(), 0);

    let one = confirmed_with_performance(&[envelope]);
    assert_eq!(one.vertical_profiles.capacity(), 1);
    assert_eq!(one.vertical_profiles.len(), 1);
    assert_eq!(one.vertical_profiles.overflow(), 0);
    let with_profile: Vec<_> = one
        .flights
        .iter()
        .filter(|f| one.vertical_profile(f).is_some())
        .map(|f| f.address)
        .collect();
    assert_eq!(with_profile, [0xabc101]);

    // A second row that matches no flight widens the table but stores nothing more.
    let two = confirmed_with_performance(&[envelope, other]);
    assert_eq!(two.vertical_profiles.capacity(), 2);
    assert_eq!(two.vertical_profiles.len(), 1);
}

// REQ: OA-REG-014
#[test]
fn a_full_profile_table_is_visible_in_the_frame_text_and_absent_when_not_full() {
    let mut frame = confirmed_with_performance(&[performance_for(first_flight_key())]);
    let clean = format!("{frame:#?}");
    assert!(!clean.contains("vertical_profile_overflow"));
    let profile = *frame
        .vertical_profile(
            frame
                .flights
                .iter()
                .find(|f| f.address == 0xabc101)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        frame.vertical_profiles.store(profile),
        oa_regional_session::runtime::NO_VERTICAL_PROFILE
    );
    let full = format!("{frame:#?}");
    assert!(
        full.contains("    vertical_profile_overflow: 1,\n"),
        "{full}"
    );
    // The overflow line sits directly after the rows, before the flight-data fields.
    let rows_end = full.find("    vertical_profile_overflow").unwrap();
    assert!(full[..rows_end].contains("    flights: ["));
    assert!(full[rows_end..].contains("    flight_data: ["));
    assert_eq!(
        full.replace("    vertical_profile_overflow: 1,\n", ""),
        clean
    );
}

// REQ: OA-REG-014
#[test]
fn profile_table_equality_is_content_and_overflow_never_the_reserve() {
    use oa_regional_session::runtime::VerticalProfileTable;
    let frame = confirmed_with_performance(&[performance_for(first_flight_key())]);
    let profile = *frame
        .vertical_profile(
            frame
                .flights
                .iter()
                .find(|f| f.address == 0xabc101)
                .unwrap(),
        )
        .unwrap();
    let mut small = VerticalProfileTable::with_capacity(1);
    let mut large = VerticalProfileTable::with_capacity(4);
    assert_eq!(small, large);
    small.store(profile);
    assert_ne!(small, large, "different rows");
    large.store(profile);
    assert_eq!(small, large);
    small.store(profile);
    assert_ne!(small, large, "different overflow counts");
}

// ---- One bad input never stops the facility (tracker row w2-55) ----
//
// Fixtures are synthetic. The facts taken from the public record are only these. ERAM, Los Angeles
// Center, 2014: one U-2 flight plan at high altitude drove the software through an extreme number
// of sectors and used up its memory (FAA statements and press). NATS, August 2023: one valid but
// rare plan carried a waypoint name that stood for two different points, and flight plan
// processing stopped on the primary and then the backup (NATS independent review; CAA Independent
// Review, 2024). Every fix name, region and coordinate below is invented for the test.

/// A model whose airway V1 runs from FIXA to FIXB through `inner` synthetic intermediate fixes.
fn long_airway_model(inner: usize) -> oa_airspace::core::model::Model {
    use oa_airspace::core::model as m;

    let mut model = synthetic_model().unwrap();
    let region = intern(&mut model, "K1");
    let airway = intern(&mut model, "V1");
    for n in 0..inner {
        let ident = intern(&mut model, &format!("S{n:04}"));
        let points = &mut model.points;
        points.kind.push(m::point_kind::FIX);
        points
            .lat
            .push(410_000_000 + i32::try_from(n).unwrap() * 1_000);
        points
            .lon
            .push(-870_000_000 + i32::try_from(n).unwrap() * 1_000);
        points.elev_ft.push(m::ELEV_NONE);
        points.ident.push(ident);
        points.alt_ident.push(m::StrIx::NONE);
        points.region.push(region);
        points.scope.push(m::StrIx::NONE);
        points.name.push(m::StrIx::NONE);
        for (column, value) in [
            (&mut points.src_nasr, false),
            (&mut points.src_cifp, false),
            (&mut points.in_area, true),
            (&mut points.cls_b, false),
            (&mut points.cls_c, false),
            (&mut points.cls_d, false),
            (&mut points.cls_e, false),
        ] {
            m::bit_push(column, value);
        }
    }
    // Points 0 and 1 are FIXA and FIXB; the synthetic fixes follow from index 2.
    let chain: Vec<u32> = std::iter::once(0)
        .chain((0..inner).map(|n| u32::try_from(n + 2).unwrap()))
        .chain(std::iter::once(1))
        .collect();
    model.airways.designator.push(airway);
    model.airways.location.push(b'C');
    model.airways.legs.push(m::Span {
        start: m::AirwayLegIx::new(0),
        len: u32::try_from(chain.len() - 1).unwrap(),
    });
    for pair in chain.windows(2) {
        let legs = &mut model.airway_legs;
        legs.from.push(m::PointIx::new(pair[0]));
        legs.to.push(m::PointIx::new(pair[1]));
        legs.mea_ft.push(m::ALT_NONE);
        legs.mea_opp_ft.push(m::ALT_NONE);
        legs.gps_mea_ft.push(m::ALT_NONE);
        legs.mea_dir.push(m::compass::NONE);
        legs.gps_mea_dir.push(m::compass::NONE);
        m::bit_push(&mut legs.gap, false);
        m::bit_push(&mut legs.signal_gap, false);
        m::bit_push(&mut legs.dogleg, false);
    }
    model
}

/// The U-2-style plan: the filed airway leg runs through more fixes than the route bound (256),
/// at 60,000 ft, the altitude the public accounts give for the 2014 flight.
const U2_STYLE_ROUTE: &str = "AWY:V1:C:FIXA:K1:1:-:FIXB:K1:1:-:60000";
/// The NATS-style plan: one airway filed between an entry and an exit name that two different
/// synthetic points both satisfy (`ambiguous_airway_model`: FIXC and FIXD each lie between FIXA and
/// FIXB), so a lookup by name alone cannot say which is meant. The adaptation model refuses two
/// points with an identical full key, so the repeat is expressed this way; the names are invented.
const NATS_STYLE_ROUTE: &str = "AWY:V1:C:FIXA:K1:1:-:FIXB:K1:1:-:12000";

fn bad_plan_row(
    second: i64,
    gufi: u128,
    address: u32,
    route: &str,
) -> oa_regional_session::NormalizedEvent {
    row(
        second * SECOND,
        5,
        "ROUTE",
        gufi,
        address,
        &format!("FILED_ROUTE\tPLAN00000003\tFIXB\t{route}"),
    )
}

fn traffic_step(second: i64, extra: Vec<oa_regional_session::NormalizedEvent>) -> ReceiptBatch {
    let t = second * SECOND;
    let mut events = vec![
        row(
            t,
            5,
            "SURVEILLANCE",
            1,
            0xabc101,
            &format!(
                "POS\t410000000\t{}\t10000\t100000\t0\t0",
                -869_988_000 + second * 1000
            ),
        ),
        row(
            t,
            6,
            "SURVEILLANCE",
            2,
            0xabc102,
            &format!(
                "POS\t410000000\t{}\t10000\t-100000\t0\t0",
                -869_912_000 - second * 1000
            ),
        ),
    ];
    events.extend(extra);
    ReceiptBatch {
        receipt_ns: t,
        source_clock_regressions: 0,
        events,
        route_text: oa_regional_input::test_texts::all(),
    }
}

/// Digest of everything the two healthy flights produce: their tracks and flight rows.
fn healthy_flights_digest(frame: &oa_regional_session::runtime::RegionalFrame) -> String {
    let text = format!(
        "{:#?}\n{:#?}\n{:#?}",
        frame.surveillance.tracks, frame.flight_data, frame.flight_operations
    );
    oa_sha256::to_hex(&oa_sha256::sha256(text.as_bytes()))
}

fn run_with_and_without(
    model: oa_airspace::core::model::Model,
    bad: oa_regional_session::NormalizedEvent,
    expected_reason: u16,
) {
    let mut clean = runtime_with_model(model.clone());
    let mut dirty = runtime_with_model(model);
    confirmed(&mut clean);
    confirmed(&mut dirty);
    for second in 3..=6_i64 {
        let bad_now = (second == 3).then_some(bad);
        let healthy = regional_step(&mut clean, &traffic_step(second, Vec::new())).unwrap();
        let frame = regional_step(
            &mut dirty,
            &traffic_step(second, bad_now.into_iter().collect()),
        )
        .expect("a bad plan never stops the session from stepping");
        assert_eq!(
            healthy_flights_digest(&healthy),
            healthy_flights_digest(&frame)
        );
        assert_eq!(healthy.flights.len(), frame.flights.len());
        assert_eq!(healthy.quarantine.source_stats[0].queued, 0);
        if second == 3 {
            // Quarantined, with its reason, counted by reason, and shown on the strip.
            assert_eq!(frame.quarantine.records.len(), 1);
            assert_eq!(frame.quarantine.records[0].reasons.0, expected_reason);
            let stats = frame.quarantine.source_stats[0];
            assert_eq!(stats.queued, 1);
            assert_eq!(stats.reason_counts.iter().sum::<u64>(), 1);
            assert_ne!(
                healthy.surveillance.frame_sha256, frame.surveillance.frame_sha256,
                "the refused plan is drawn on the status strip"
            );
        } else {
            assert!(frame.quarantine.records.is_empty());
            assert_eq!(frame.quarantine.source_stats[0].queued, 1);
            assert_eq!(
                healthy.surveillance.frame_sha256, frame.surveillance.frame_sha256,
                "the strip line lasts one frame and the picture returns to the clean run's"
            );
        }
    }
}

// REQ: OA-REG-071
#[test]
fn u2_style_plan_through_too_many_fixes_is_quarantined_and_others_run_unchanged() {
    run_with_and_without(
        long_airway_model(300),
        bad_plan_row(3, 3, 0xabc103, U2_STYLE_ROUTE),
        oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID,
    );
}

// REQ: OA-REG-071
#[test]
fn nats_style_duplicate_name_plan_is_quarantined_and_others_run_unchanged() {
    run_with_and_without(
        ambiguous_airway_model(),
        bad_plan_row(3, 3, 0xabc103, NATS_STYLE_ROUTE),
        oa_quarantine::REASON_WAYPOINT_NAME_AMBIGUOUS,
    );
}

// REQ: OA-REG-071
#[test]
fn unresolvable_fix_and_unusable_key_are_set_aside_without_losing_the_batch() {
    run_with_and_without(
        synthetic_model().unwrap(),
        bad_plan_row(3, 3, 0xabc103, "FIX:NOSUCH:K1:1:- DCT:FIXB:K1:1:-"),
        oa_quarantine::REASON_ALTITUDE_ROUTE_INVALID,
    );
    // A route with no usable full key (the row parser refuses a zero identifier, so a caller that
    // builds the event itself): set aside alone, with no fence, and the batch is not refused.
    let mut keyless = bad_plan_row(3, 3, 0xabc103, ROUTE);
    keyless.identity.flight_gufi = 0;
    run_with_and_without(
        synthetic_model().unwrap(),
        keyless,
        oa_quarantine::REASON_INPUT_INVALID,
    );
}

// REQ: OA-REG-071
#[test]
fn quarantine_table_is_bounded_and_overflow_is_counted_not_fatal() {
    let mut engine = runtime();
    confirmed(&mut engine);
    let mut refused = 0_u64;
    for second in 3..(3 + 140_i64) {
        let frame = regional_step(
            &mut engine,
            &traffic_step(
                second,
                vec![row(
                    second * SECOND,
                    5,
                    "ROUTE",
                    1,
                    0xabc101,
                    "FILED_ROUTE\tPLAN00000001\tFIXB\tNOT A ROUTE",
                )],
            ),
        );
        let Ok(frame) = frame else { break };
        refused += u64::try_from(frame.quarantine.records.len()).unwrap();
    }
    let frame = regional_step(&mut engine, &traffic_step(200, Vec::new()))
        .expect("the session is still stepping after the quarantine filled");
    let stats = frame.quarantine.source_stats[0];
    assert!(refused > 0);
    assert_eq!(stats.queued, 128.min(refused));
}

// REQ: OA-REG-072
#[test]
fn unparsed_rows_are_counted_bounded_and_never_stop_the_session() {
    use oa_regional_session::runtime::{
        regional_refuse_row, regional_refuse_unlisted_rows, regional_rejected_rows,
        MAX_REJECTED_ROWS,
    };
    let mut clean = runtime();
    let mut dirty = runtime();
    confirmed(&mut clean);
    confirmed(&mut dirty);
    for line in 2..202_u64 {
        regional_refuse_row(
            &mut dirty,
            line,
            oa_regional_session::InputError::InvalidLabel,
        )
        .unwrap();
    }
    regional_refuse_unlisted_rows(&mut dirty, 5).unwrap();
    let healthy = regional_step(&mut clean, &traffic_step(3, Vec::new())).unwrap();
    let frame = regional_step(&mut dirty, &traffic_step(3, Vec::new())).unwrap();
    assert_eq!(
        healthy_flights_digest(&healthy),
        healthy_flights_digest(&frame)
    );
    let stats = frame.quarantine.source_stats[0];
    assert_eq!(stats.queued, 128);
    assert_eq!(stats.queue_full_manual_events, 200 + 5 - 128);
    assert_eq!(stats.reason_counts[0], 205);
    let (rows, unlisted) = regional_rejected_rows(&dirty);
    assert_eq!(rows.len(), MAX_REJECTED_ROWS);
    assert_eq!(unlisted, 72 + 5);
    assert_eq!(rows[0].line, 2);
    assert_ne!(
        healthy.surveillance.frame_sha256,
        frame.surveillance.frame_sha256
    );
    assert!(
        frame
            .surveillance
            .warnings
            .iter()
            .any(|w| w == "REFUSED LINE 2 INPUT INVALID +204"),
        "{:?}",
        frame.surveillance.warnings
    );
    // The line lasts one frame.
    let next = regional_step(&mut dirty, &traffic_step(4, Vec::new())).unwrap();
    let healthy_next = regional_step(&mut clean, &traffic_step(4, Vec::new())).unwrap();
    assert_eq!(
        healthy_next.surveillance.frame_sha256,
        next.surveillance.frame_sha256
    );
}

// REQ: OA-DSP-117
#[test]
fn controller_tools_are_refused_before_the_first_frame() {
    use oa_display::core::ctl_tools::CtlCommand;
    use oa_regional_session::runtime::regional_ctl_apply;
    let mut engine = runtime();
    assert_eq!(
        regional_ctl_apply(&mut engine, CtlCommand::Trail(5)),
        Err("controller tools require a completed regional frame".to_owned())
    );
}
