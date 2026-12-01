use super::*;

/// A runtime whose tracker holds 2 tracks, on the default 800 by 600 scope.
fn two_track_runtime() -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = 2;
    profile.surveillance.max_candidate_pairs = 1;
    profile.surveillance.max_open_alerts = 2;
    profile.max_flights = 2;
    let model = synthetic_model().expect("public synthetic adaptation");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    regional_new_with_profile(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 90.0,
        },
        profile,
    )
    .expect("two-track runtime")
}

/// A stationary report of aircraft `k` at 20,000 ft, each 0.5 degree east of the one before.
fn report(runtime: &RegionalRuntime, time_ns: i64, k: u32, sequence: u64) -> NormalizedEvent {
    NormalizedEvent {
        receipt_ns: time_ns,
        input_receipt_ns: time_ns,
        source_ns: time_ns,
        sequence,
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0x00ac_0000 + k,
        },
        centre: runtime.centre,
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000 + 5_000_000 * i32::try_from(k).unwrap(),
            altitude_ft: Some(20_000),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: crate::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

// Derivation: the tracker holds 2 tracks, so aircraft 0 and 1 are tracked and aircraft 2 is
// refused (1 capacity-refused event, 1 distinct aircraft) in each of frames 1 and 2. The composed
// scope draws exactly one "TRACKS NOT SHOWN 1" row, in the alert colour, on the status strip's
// notice row (its planned x and y), and no rendered text row overlaps another (the strict helper).
// The next frame without aircraft 2 draws no such row.
// REQ: OA-REG-037, OA-DSP-097
#[test]
fn the_composed_scope_draws_one_tracks_not_shown_row_on_the_notice_row_and_it_leaves() {
    let mut runtime = two_track_runtime();
    let mut sequence = 0;
    let mut frame = None;
    for scan in 1_i64..=2 {
        let time_ns = scan * 1_000_000_000;
        let mut events = Vec::new();
        for k in [0, 1, 2] {
            sequence += 1;
            events.push(report(&runtime, time_ns, k, sequence));
        }
        let batch = ReceiptBatch {
            receipt_ns: time_ns,
            source_clock_regressions: 0,
            events,
        };
        frame = Some(regional_step(&mut runtime, &batch).expect("frame with a refused aircraft"));
    }
    let frame = frame.expect("two frames ran");
    assert_eq!(frame.surveillance.track_loss.tracks_not_shown, 1);
    let notice = "TRACKS NOT SHOWN 1";
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("actual runtime text rows");
    assert_eq!(rows.iter().filter(|row| row.text == notice).count(), 1);
    let planned = oa_display::status_strip::regional_status_plan()
        .unwrap()
        .row(oa_display::status_strip::StatusStripRow::DataBlockOmitted)
        .unwrap();
    let drawn = rows.iter().find(|row| row.text == notice).unwrap();
    assert_eq!(
        (drawn.bounds.x0, drawn.bounds.y0),
        (
            planned.bounds_for(notice).unwrap().x0,
            planned.bounds_for(notice).unwrap().y0
        )
    );
    let colour = surveillance::surveillance_text_colour(&runtime.surveillance, notice);
    assert_eq!(colour, Some(oa_display::palette::ALERT));
    super::overflow_pixels::assert_all_text_disjoint(&runtime);

    let time_ns = 3_000_000_000;
    let events = vec![
        report(&runtime, time_ns, 0, 100),
        report(&runtime, time_ns, 1, 101),
    ];
    let batch = ReceiptBatch {
        receipt_ns: time_ns,
        source_clock_regressions: 0,
        events,
    };
    let clean = regional_step(&mut runtime, &batch).expect("clean frame");
    assert_eq!(clean.surveillance.track_loss.tracks_not_shown, 0);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    assert!(!rows
        .iter()
        .any(|row| row.text.starts_with("TRACKS NOT SHOWN")));
    super::overflow_pixels::assert_all_text_disjoint(&runtime);
}
