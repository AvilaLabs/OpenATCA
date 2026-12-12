//! Recording-import tests that run the flight table, the tracker or the runtime. They sit here, not
//! in the input crate, because that crate cannot depend on those modules.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_adsb::NONE_I32;
use oa_flight::OP_DOUBT;
use oa_regional_input::input::{EventKind, NormalizedEvent};
use oa_regional_input::recordings::test_support::{
    self, adapt_no_baro_rows, sfdps_route_text_adaptation, sfdps_short_codes_adaptation,
};
use oa_regional_input::recordings::*;
use oa_regional_input::recordings_reader::{RecordedFrame, RecordingCounts};

fn adapt_phase_fixture(frames: &[RecordedFrame]) -> RecordedAdaptation {
    let decoded_bytes = frames
        .iter()
        .map(|frame| u64::try_from(frame.payload.len()).expect("fixture byte count fits"))
        .sum();
    adapt_recorded_frames(
        frames,
        RecordingCounts {
            total_frames: u64::try_from(frames.len()).expect("fixture frame count fits"),
            total_decoded_bytes: decoded_bytes,
            ..RecordingCounts::default()
        },
        DEVELOPMENT_RECORDING_BUDGET.max_rows,
        *b"ZAU1",
    )
    .expect("bounded raw archive rows adapt")
}

fn replay_adapted_events(
    events: &[NormalizedEvent],
) -> (
    Vec<crate::runtime::RegionalFrame>,
    Vec<i64>,
    Vec<(i64, String)>,
) {
    let normalized = serialize_recorded_events(events).expect("normalized events serialize");
    let model = crate::cli::synthetic_model().expect("synthetic replay model");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("snapshot encodes");
    let mut runtime = crate::runtime::regional_new_with_profile(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        crate::surveillance::SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        crate::runtime::SMALL_EDGE_TEST_PROFILE,
    )
    .expect("runtime accepts synthetic replay model");
    let mut cursor = crate::session::session_cursor_new();
    let mut frames = Vec::new();
    let mut source_only_receipts = Vec::new();
    let mut refused_receipts = Vec::new();
    for line in normalized.split_terminator('\n').skip(1) {
        let event = crate::input::parse_event_line(line).expect("normalized row reparses");
        if let Some(batch) = crate::session::push_event(&mut cursor, event)
            .expect("normalized prefix remains ordered")
        {
            match crate::runtime::regional_step_optional(&mut runtime, &batch) {
                Ok(Some(frame)) => frames.push(frame),
                Ok(None) => source_only_receipts.push(batch.receipt_ns),
                Err(error) => refused_receipts.push((batch.receipt_ns, error)),
            }
        }
    }
    if let Some(batch) =
        crate::session::flush_receipt_group(&mut cursor).expect("final normalized group closes")
    {
        match crate::runtime::regional_step_optional(&mut runtime, &batch) {
            Ok(Some(frame)) => frames.push(frame),
            Ok(None) => source_only_receipts.push(batch.receipt_ns),
            Err(error) => refused_receipts.push((batch.receipt_ns, error)),
        }
    }
    (frames, source_only_receipts, refused_receipts)
}

// REQ: OA-FLT-045
#[test]
fn sfdps_doubt_operation_is_emitted_serialized_applied_and_reaches_the_view() {
    // The first message states `unitIdentifier="???"`, an unreadable owner, so the importer
    // must emit one doubt operation carrying the owner bit with it. Expected: it is counted as
    // emitted, never as unsupported, no row is refused, it survives serialization, and once
    // applied the session view of that flight carries DOUBT_OWNER. The second message states
    // a valid owner, so applying it clears the bit.
    let (adapted, _) = sfdps_short_codes_adaptation();
    let doubt_index = usize::from(OP_DOUBT);
    assert!(adapted.counts.sfdps_emitted_operations[doubt_index] >= 1);
    assert_eq!(adapted.counts.unsupported_operations[doubt_index], 0);
    assert_eq!(adapted.counts.sfdps_rows_refused, 0);
    let doubts: Vec<_> = adapted
        .events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                EventKind::Flight(crate::input::FlightOperation::SetDoubt { .. })
            )
        })
        .collect();
    assert!(doubts.iter().any(|event| matches!(
        event.kind,
        EventKind::Flight(crate::input::FlightOperation::SetDoubt { mask })
            if mask & oa_flight::DOUBT_OWNER != 0
    )));
    let serialized = serialize_recorded_events(&adapted.events).unwrap();
    let reparsed: Vec<_> = serialized
        .split_terminator('\n')
        .skip(1)
        .map(|row| crate::input::parse_event_line(row).unwrap())
        .collect();
    assert_eq!(reparsed, adapted.events);

    let mut driver = crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .unwrap();
    let gufi = oa_fixm::parse_uuid(b"11111111-2222-3333-4444-555555555555").unwrap();
    let first_message = adapted.events[0].source_message_id;
    let cutoff_ms = adapted.events.last().unwrap().receipt_ns / 1_000_000;
    let mut checked_first = false;
    for event in &adapted.events {
        if !checked_first && event.source_message_id != first_message {
            let view = crate::flight::flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms)
                .unwrap();
            assert!(view.in_doubt(oa_flight::DOUBT_OWNER));
            checked_first = true;
        }
        let outcome = crate::flight::flight_apply_event(&mut driver, event).unwrap();
        assert!(matches!(
            outcome.operation,
            Some(oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged)
        ));
    }
    assert!(checked_first);
    let view =
        crate::flight::flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms).unwrap();
    assert!(!view.in_doubt(oa_flight::DOUBT_OWNER));
}

#[test]
fn sfdps_short_codes_lifecycle_and_unknown_owner_reach_the_flight_table() {
    let (adapted, _) = sfdps_short_codes_adaptation();
    assert_eq!(adapted.counts.sfdps_owner_unknown, 1);
    let serialized = serialize_recorded_events(&adapted.events).unwrap();
    let mut reparsed = Vec::new();
    for row in serialized.split_terminator('\n').skip(1) {
        reparsed.push(crate::input::parse_event_line(row).unwrap());
    }

    let mut driver = crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .unwrap();
    for event in &reparsed {
        let outcome = crate::flight::flight_apply_event(&mut driver, event).unwrap();
        assert!(
            matches!(
                outcome.operation,
                Some(oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged)
            ),
            "flight consumer refused {:?} as {:?}",
            event.kind,
            outcome.operation
        );
        assert_eq!(outcome.adapter_refusal, None);
    }
    let gufi = oa_fixm::parse_uuid(b"11111111-2222-3333-4444-555555555555").unwrap();
    let cutoff_ms = adapted.events[0].receipt_ns / 1_000_000;
    let view =
        crate::flight::flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms).unwrap();
    assert_eq!(view.plan_state, oa_flight::ST_DEPARTED);
    assert_eq!(view.address, u32::from_str_radix("ABCDEF", 16).unwrap());
    assert_eq!(view.callsign.get(..6), Some(&b"ABC123"[..]));
    assert_eq!(view.departure, [0; 12]);
    assert_eq!(view.arrival, [0; 12]);
    let mut joined_views = Vec::with_capacity(8);
    let joined = crate::flight::flight_views_for_address(
        &mut driver,
        view.address,
        *b"ZXX\0",
        cutoff_ms,
        &mut joined_views,
    );
    assert_eq!(joined.status, crate::flight::FlightViewStatus::Found);
    assert!(joined.claimants > 0);
    assert_eq!(joined_views.len(), joined.claimants);
    let unmatched = crate::flight::flight_views_for_address(
        &mut driver,
        view.address.saturating_add(1),
        *b"ZXX\0",
        cutoff_ms,
        &mut joined_views,
    );
    assert_eq!(
        unmatched.status,
        crate::flight::FlightViewStatus::UnknownFlight
    );
    assert!(joined_views.is_empty());
    assert_eq!(&view.plan_id[..3], b"FP7");
    assert_eq!(view.plan_id[3], 0);
    assert_eq!(view.owner_unit, [b'Z', b'X', b'X', 0, b'0', b'3', 0, 0]);
}

#[test]
fn source_message_identity_groups_operations_without_merging_messages() {
    // Kills substituting per-operation sequence IDs (plan→depart must share a core stamp)
    // and substituting receipt time (a distinct same-stamp message must still be refused).
    let first_message = 41u64;
    let second_message = first_message + 1;
    let common = "2000000000\t1000000000";
    let prefix = "FLIGHT\t00000000000000000000000000000001\t000000\tZXX\tFLIGHT";
    let first_depart_sequence = first_message + 1;
    let rows = [
        format!("v1\t{common}\t{first_message}\t{prefix}\tPLAN\tFP7\t2\tSRCMSG\t{first_message}"),
        format!("v1\t{common}\t{first_depart_sequence}\t{prefix}\tDEPART\tSRCMSG\t{first_message}"),
        format!("v1\t{common}\t{second_message}\t{prefix}\tCOMPLETE\tSRCMSG\t{second_message}"),
    ];
    let events = rows
        .iter()
        .map(|row| crate::input::parse_event_line(row).unwrap())
        .collect::<Vec<_>>();
    let encoded = serialize_recorded_events(&events).unwrap();
    let reparsed = encoded
        .split_terminator('\n')
        .skip(1)
        .map(crate::input::parse_event_line)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(reparsed, events);

    let mut invalid_identity = *events.first().unwrap();
    invalid_identity.sequence = first_message - 1;
    let mut validation_driver =
        crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
            flight_capacity: 2,
            refusal_log_capacity: 4,
            conflict_log_capacity: 4,
        })
        .unwrap();
    assert_eq!(
        crate::flight::flight_apply_event(&mut validation_driver, &invalid_identity),
        Err(crate::flight::FlightDriverError::InvalidBatchOrder)
    );

    let mut driver = crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
        flight_capacity: 2,
        refusal_log_capacity: 4,
        conflict_log_capacity: 4,
    })
    .unwrap();
    for event in reparsed.iter().take(2) {
        let outcome = crate::flight::flight_apply_event(&mut driver, event).unwrap();
        assert!(matches!(
            outcome.operation,
            Some(oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged)
        ));
    }
    let distinct_message = reparsed.get(2).unwrap();
    let outcome = crate::flight::flight_apply_event(&mut driver, distinct_message).unwrap();
    assert_eq!(
        outcome.operation,
        Some(oa_flight::Outcome::Refused(
            oa_flight::R_SAME_STAMP_DIFFERENT
        ))
    );
}

// Kills treating a non-ground row without barometric altitude as unknown-ground evidence: an
// airborne aircraft would then never reach the tracker, scope, conflict alert or MSAW.
// REQ: OA-RPL-037
#[test]
fn airborne_row_without_baro_becomes_a_position_and_a_confirmed_altitude_unknown_track() {
    let base_ns = 1_893_456_780_000_000_000i64;
    // Four rows one second apart, category A3, geometric altitude only. gs_dkt 4500 is
    // 450.0 kt at track 90.0 deg: 450 * 0.514444 = 231.5 m/s east, 0 north. In one second
    // that is 231.5 m = 231.5 / (111_320 * cos 41 deg = 84_016 m/deg) = 0.002755 deg
    // = about 27_500 e7-degrees of longitude, so the rows are mutually consistent.
    let rows: Vec<_> = (0..4i64)
        .map(|k| oa_adsb::Row {
            baro_alt_ft: NONE_I32,
            geom_alt_ft: 12_000,
            category: 0xa3,
            ..test_support::valid_adsb_row(
                base_ns + k * 1_000_000_000,
                0xABCDEF,
                410_000_000,
                -870_000_000 + 27_500 * i32::try_from(k).expect("small index"),
            )
        })
        .collect();
    let receipts: Vec<_> = rows.iter().map(|row| row.time_ns).collect();
    let adapted = adapt_no_baro_rows(&rows, &receipts);
    // Every row is a Position (4 events), none is ground evidence, none is counted refused.
    assert_eq!(adapted.events.len(), 4);
    assert_eq!(adapted.counts.adsb_unknown_ground_refused, 0);
    assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 0);
    assert!(adapted.quarantine.is_empty());
    for (event, row) in adapted.events.iter().zip(&rows) {
        let EventKind::Position {
            latitude_e7,
            longitude_e7,
            altitude_ft,
            east_mmps,
            north_mmps,
            vertical_rate_fpm,
            ..
        } = event.kind
        else {
            panic!(
                "a no-baro airborne row must be a position, got {:?}",
                event.kind
            );
        };
        assert_eq!((latitude_e7, longitude_e7), (row.lat_e7, row.lon_e7));
        // The geometric 12,000 ft is not published as the altitude; the rate has none.
        assert_eq!((altitude_ft, vertical_rate_fpm), (None, None));
        assert!((231_400..=231_600).contains(&east_mmps), "{east_mmps}");
        assert!(north_mmps.abs() <= 1, "{north_mmps}");
    }

    // Fed to the tracker, the events give one confirmed track with no altitude.
    let mut s = crate::surveillance::surveillance_new(
        crate::cli::synthetic_model().expect("synthetic model"),
        crate::surveillance::SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 100.0,
        },
    )
    .expect("surveillance setup");
    let mut frame = None;
    for event in &adapted.events {
        crate::surveillance::surveillance_begin(&mut s, event.receipt_ns).expect("frame begins");
        crate::surveillance::surveillance_event(&mut s, event).expect("position admitted");
        frame = Some(crate::surveillance::surveillance_finish(&mut s, None).expect("frame"));
    }
    let frame = frame.expect("four frames ran");
    assert_eq!(frame.tracks.len(), 1);
    assert_eq!(frame.tracks[0].address, 0xABCDEF);
    assert_eq!(frame.tracks[0].altitude_ft, NONE_I32);
    assert_eq!(frame.flags[0] & oa_track::O_HAS_ALT, 0);
    assert_eq!(frame.measurement_rejections, 0);

    // A barometric value outside -2,000..=100,000 ft is also unusable: tracked, no altitude,
    // and the vertical rate that pairs with it is dropped.
    for baro in [-2_500, 100_001] {
        let row = oa_adsb::Row {
            baro_alt_ft: baro,
            vrate_fpm: 600,
            ..test_support::valid_adsb_row(base_ns, 0xABCDEF, 410_000_000, -870_000_000)
        };
        let adapted = adapt_no_baro_rows(&[row], &[base_ns]);
        assert_eq!(adapted.events.len(), 1, "{baro}");
        assert!(
            matches!(
                adapted.events[0].kind,
                EventKind::Position {
                    altitude_ft: None,
                    vertical_rate_fpm: None,
                    ..
                }
            ),
            "{baro}: {:?}",
            adapted.events[0].kind
        );
    }
}

// Mutation killed: restore the importer-side phase mirror's fixed table and it refuses both
// newly observed aircraft after unrelated Ground rows fill that table.
// REQ: OA-RPL-037
#[test]
fn imported_positions_after_unmatched_ground_rows_reach_runtime_ca() {
    let scenario = test_support::raw_ground_scenario(0).expect("bounded shared phase fixture");
    let base = scenario.cutoffs[0];
    let pair = scenario.pair;
    let initial_frames = scenario
        .frames
        .get(..4)
        .expect("shared fixture has its four admission frames");
    let imported = adapt_phase_fixture(initial_frames);
    assert_eq!(
        imported
            .events
            .iter()
            .filter(|event| event.kind == EventKind::Ground)
            .count(),
        scenario.ground_rows
    );
    assert_eq!(
        imported
            .events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Position { .. }))
            .count(),
        6
    );

    let (replay, source_only_receipts, refused_receipts) = replay_adapted_events(&imported.events);
    assert!(refused_receipts.is_empty());
    assert!(source_only_receipts.contains(&base));
    assert!(!replay.iter().any(|frame| frame.input.receipt_ns == base));
    assert!(replay.last().is_some_and(|frame| {
        frame
            .surveillance
            .ca_open
            .iter()
            .any(|alert| (alert.addr_a, alert.addr_b) == (pair[0], pair[1]))
    }));
}

// Mutation killed: an over-capacity POS receipt is silently erased during import instead of
// being refused atomically by the runtime, suppressing the later GroundUnknown clear.
// REQ: OA-RPL-037
#[test]
fn imported_refused_position_cutoff_does_not_hide_later_ground_unknown_ca_clear() {
    let scenario = test_support::raw_ground_scenario(1).expect("bounded OAF2 phase fixture");
    let pair = scenario.pair;
    let pair_receipt = scenario.cutoffs[2];
    let blocked_receipt = scenario.blocked_receipt;
    let ground_time = scenario.ground_receipt;
    let clear_receipt = scenario.clear_receipt;
    let imported = adapt_phase_fixture(&scenario.frames);
    assert_eq!(
        imported
            .events
            .iter()
            .filter(|event| event.receipt_ns == blocked_receipt)
            .count(),
        crate::session::MAX_EVENTS_PER_RECEIPT + 1
    );
    assert!(imported.events.iter().any(|event| {
        event.receipt_ns == clear_receipt
            && event.identity.aircraft_address == pair[0]
            && event.kind == EventKind::GroundUnknown
    }));

    let (replay, _source_only_receipts, refused_receipts) = replay_adapted_events(&imported.events);
    assert!(replay.iter().any(|frame| {
        frame.input.receipt_ns == pair_receipt
            && frame
                .surveillance
                .ca_open
                .iter()
                .any(|alert| (alert.addr_a, alert.addr_b) == (pair[0], pair[1]))
    }));
    let after_ground = replay
        .iter()
        .find(|frame| frame.input.receipt_ns == ground_time)
        .expect("the admitted Ground cutoff reaches runtime");
    assert!(after_ground
        .surveillance
        .ca_open
        .iter()
        .all(|alert| { (alert.addr_a, alert.addr_b) != (pair[0], pair[1]) }));
    // The cutoff one past the limit is trimmed, not refused (OA-TRK-451).
    assert!(refused_receipts.is_empty());
    assert!(replay.iter().any(|frame| {
        frame.input.receipt_ns == clear_receipt
            && frame
                .surveillance
                .ca_open
                .iter()
                .any(|alert| (alert.addr_a, alert.addr_b) == (pair[0], pair[1]))
    }));
}

mod stream {
    use oa_regional_input::recordings_reader::RecordingSource;
    use oa_regional_input::recordings_stream::test_support::{temporary_path, write_payload_frame};
    use oa_regional_input::recordings_stream::{stream_normalized_events, StreamInput};
    use std::error::Error;
    use std::fs;
    #[test]
    fn same_cutoff_sfdps_messages_keep_srcmsg_groups_through_runtime() -> Result<(), Box<dyn Error>>
    {
        use crate::session::{flush_receipt_group, push_event, session_cursor_new};

        let path = temporary_path("sfdps_srcmsg_groups")?;
        let payload = br#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZAU" source="AH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><departure><runwayPositionAndTime><runwayTime><actual time="2030-01-02T03:00:00Z"/></runwayTime></runwayPositionAndTime></departure><controllingUnit unitIdentifier="???"/></flight></message><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZAU" source="TH" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><flightIdentification aircraftIdentification="ABC123"/><aircraftDescription aircraftAddress="ABCDEF"/><controllingUnit unitIdentifier="ZAU" sectorIdentifier="03"/></flight></message></ns5:MessageCollection>"#;
        let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:07.250Z")
            .ok_or_else(|| std::io::Error::other("parse fixture receipt"))?;
        let receipt_ns = receipt_ms
            .checked_mul(1_000_000)
            .ok_or_else(|| std::io::Error::other("fixture receipt overflow"))?;
        write_payload_frame(&path, oa_feed::Kind::Message, 1, receipt_ns, payload)?;
        let inputs = [StreamInput {
            source: RecordingSource::Sfdps,
            path: path.clone(),
        }];
        let mut events = Vec::new();
        let summary = stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
            events.push(event);
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = summary?;
        assert_eq!(summary.normalized_events, events.len() as u64);
        assert!(!events.is_empty());
        let first_receipt = events
            .first()
            .map(|event| event.receipt_ns)
            .ok_or_else(|| std::io::Error::other("SFDPS fixture emitted no events"))?;
        assert!(events.iter().all(|event| event.receipt_ns == first_receipt));

        let mut groups: Vec<(u64, u64, usize)> = Vec::new();
        for event in &events {
            let message_id = event
                .source_message_id
                .ok_or_else(|| std::io::Error::other("SFDPS operation lacks SRCMSG"))?;
            if let Some((current_id, _first_sequence, count)) = groups.last_mut() {
                if *current_id == message_id {
                    *count += 1;
                    continue;
                }
            }
            groups.push((message_id, event.sequence, 1));
        }
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().all(|(message_id, first_sequence, count)| {
            message_id == first_sequence && *count > 1
        }));
        let first_group = groups
            .first()
            .ok_or_else(|| std::io::Error::other("first SRCMSG group missing"))?;
        let second_group = groups
            .get(1)
            .ok_or_else(|| std::io::Error::other("second SRCMSG group missing"))?;
        assert_ne!(first_group.0, second_group.0);

        let serialized =
            crate::recordings::serialize_recorded_events(&events).map_err(|error| {
                std::io::Error::other(format!("serialize flight events: {error:?}"))
            })?;
        let reparsed: Vec<_> = serialized
            .lines()
            .skip(1)
            .map(crate::input::parse_event_line)
            .collect::<Result<_, _>>()
            .map_err(|error| std::io::Error::other(format!("parse flight event: {error:?}")))?;
        assert_eq!(reparsed, events);
        let mut cursor = session_cursor_new();
        let mut batches = Vec::new();
        for event in reparsed {
            if let Some(batch) = push_event(&mut cursor, event)
                .map_err(|error| std::io::Error::other(format!("session admission: {error:?}")))?
            {
                batches.push(batch);
            }
        }
        if let Some(batch) = flush_receipt_group(&mut cursor)
            .map_err(|error| std::io::Error::other(format!("session flush: {error:?}")))?
        {
            batches.push(batch);
        }
        assert_eq!(batches.len(), 1);
        let batch = batches
            .first()
            .ok_or_else(|| std::io::Error::other("normalized session batch missing"))?;
        assert_eq!(batch.events.len(), events.len());

        let model = crate::cli::synthetic_model()?;
        let snapshot = oa_airspace::core::snapshot::encode(&model)?;
        let mut runtime = crate::runtime::regional_new(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU\0",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
        )
        .map_err(std::io::Error::other)?;
        let frame =
            crate::runtime::regional_step(&mut runtime, batch).map_err(std::io::Error::other)?;
        assert_eq!(frame.flight_operations.len(), events.len());
        let first_event = events
            .first()
            .ok_or_else(|| std::io::Error::other("flight fixture emitted no events"))?;
        assert!(frame
            .flight_data
            .iter()
            .any(|view| view.gufi == first_event.identity.flight_gufi));
        Ok(())
    }
}

// REQ: OA-FLT-073
#[test]
fn an_sfdps_route_text_is_its_own_item_keyed_by_the_gufi_with_the_requested_altitude() {
    // Derivation: one message of one flight carries the text `KAAA..FIXA..FIXB..KBBB` and a
    // simple requested altitude of 35,000 ft. The row's flight operations come first, then one
    // filed route of the Route source: the row's GUFI, address 0 (the table holds the address),
    // the centre of the row, the text byte for byte and the altitude. It serializes to one
    // FILED_ROUTE row that parses back to the same event. With no requested altitude the event
    // says so. A message without a route text emits none, and a text over the 512 bytes an OA-RS
    // row holds is not carried and is counted.
    let text = "KAAA..FIXA..FIXB..KBBB";
    let (adapted, _) = sfdps_route_text_adaptation(text, Some(35_000), None);
    let filed: Vec<_> = adapted
        .events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::FiledRoute { .. }))
        .collect();
    assert_eq!(filed.len(), 1);
    let event = filed[0];
    assert_eq!(event.source, crate::input::SourceKind::Route);
    assert_eq!(event.identity.aircraft_address, 0);
    assert_eq!(
        event.identity.flight_gufi,
        oa_fixm::parse_uuid(b"11111111-2222-3333-4444-555555555555").unwrap()
    );
    assert_eq!(&event.centre, b"ZXX\0");
    let EventKind::FiledRoute {
        text: place,
        requested_altitude_ft,
        ..
    } = event.kind
    else {
        unreachable!();
    };
    assert_eq!(adapted.route_text.get(place), Some(text.as_bytes()));
    assert_eq!(requested_altitude_ft, 35_000);
    assert!(
        adapted
            .events
            .last()
            .is_some_and(|last| std::ptr::eq(last, event)),
        "after the flight operations"
    );
    let serialized = crate::recordings::serialize_recorded_events_with_text(
        std::slice::from_ref(event),
        &adapted.route_text,
    )
    .unwrap();
    assert!(serialized.contains("\tFILED_ROUTE\t-\t-\tKAAA..FIXA..FIXB..KBBB\t35000"));
    let mut reparsed_text = crate::input::RouteTexts::new();
    let reparsed: Vec<_> = serialized
        .split_terminator('\n')
        .skip(1)
        .map(|row| crate::input::parse_event_line_into(row, &mut reparsed_text).unwrap())
        .collect();
    assert_eq!(reparsed.len(), 1);
    // The row parses back to the same event, its text kept in the new store at the same place.
    assert_eq!(reparsed.last(), Some(event));
    assert_eq!(reparsed_text, adapted.route_text);
    let (none, _) = sfdps_route_text_adaptation(text, None, Some(24_000));
    assert!(none.events.iter().any(|event| matches!(
        event.kind,
        EventKind::FiledRoute { requested_altitude_ft, .. }
            if requested_altitude_ft == crate::input::NO_REQUESTED_ALTITUDE
    )));
    let (short, _) = sfdps_short_codes_adaptation();
    assert!(!short
        .events
        .iter()
        .any(|event| matches!(event.kind, EventKind::FiledRoute { .. })));
    assert_eq!(short.counts.sfdps_route_text_unusable, 0);
    let long = format!("KAAA..{}..KBBB", "FIXA.".repeat(110));
    assert!(long.len() > 512);
    let (over, _) = sfdps_route_text_adaptation(&long, None, None);
    assert!(!over
        .events
        .iter()
        .any(|event| matches!(event.kind, EventKind::FiledRoute { .. })));
    assert_eq!(over.counts.sfdps_route_text_unusable, 1);
}
