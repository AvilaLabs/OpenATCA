use super::*;

/// A runtime whose tracker holds 2 tracks, on a scope `width` by `height` pixels.
fn two_track_runtime(width: u32, height: u32) -> RegionalRuntime {
    two_track_runtime_with(width, height, false)
}

/// As [`two_track_runtime`], with the coast list and the status area drawn when `furniture`.
fn two_track_runtime_with(width: u32, height: u32, furniture: bool) -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.furniture = furniture;
    profile.surveillance.max_tracks = 2;
    profile.surveillance.max_candidate_pairs = 1;
    profile.surveillance.max_open_alerts = 2;
    profile.surveillance.frame_width = width;
    profile.surveillance.frame_height = height;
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

/// A stationary report of aircraft `k` at 20,000 ft. Aircraft 0 carries the callsign UAL123;
/// aircraft 0 and 1 are `together` (one position, a conflict) or 0.5 degree apart.
fn report(
    runtime: &RegionalRuntime,
    time_ns: i64,
    k: u32,
    sequence: u64,
    together: bool,
) -> NormalizedEvent {
    let east = if together && k < 2 { 0 } else { k };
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
            longitude_e7: -870_000_000 + 5_000_000 * i32::try_from(east).unwrap(),
            altitude_ft: Some(20_000),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: (k == 0).then_some(*b"UAL123\0\0"),
            accuracy: crate::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

fn step(runtime: &mut RegionalRuntime, time_ns: i64, ks: &[u32], together: bool) -> RegionalFrame {
    let events = ks
        .iter()
        .enumerate()
        .map(|(n, k)| {
            report(
                runtime,
                time_ns,
                *k,
                time_ns as u64 / 1_000_000 + n as u64,
                together,
            )
        })
        .collect();
    let batch = ReceiptBatch {
        route_text: Default::default(),
        receipt_ns: time_ns,
        source_clock_regressions: 0,
        events,
    };
    regional_step(runtime, &batch).expect("frame")
}

// Derivation: the tracker holds 2 tracks, so aircraft 0 and 1 are tracked and aircraft 2 is
// refused (1 capacity-refused event, 1 distinct aircraft) in each of frames 1 and 2. The composed
// scope draws exactly one "TRACKS NOT SHOWN 1" row, in the alert colour, on the status strip's
// track-loss row (its planned x and y), and no rendered text row overlaps another (the strict
// helper). The next frame without aircraft 2 draws no such row.
// REQ: OA-REG-037, OA-DSP-097
#[test]
fn the_composed_scope_draws_one_tracks_not_shown_row_on_the_track_loss_row_and_it_leaves() {
    let mut runtime = two_track_runtime(1200, 604);
    step(&mut runtime, 1_000_000_000, &[0, 1, 2], false);
    let frame = step(&mut runtime, 2_000_000_000, &[0, 1, 2], false);
    assert_eq!(frame.surveillance.track_loss.tracks_not_shown, 1);
    let notice = "TRACKS NOT SHOWN 1";
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("actual runtime text rows");
    assert_eq!(rows.iter().filter(|row| row.text == notice).count(), 1);
    let planned = oa_display::status_strip::regional_status_plan()
        .unwrap()
        .row(oa_display::status_strip::StatusStripRow::TrackLoss)
        .unwrap()
        .bounds_for(notice)
        .unwrap();
    let drawn = rows.iter().find(|row| row.text == notice).unwrap();
    assert_eq!((drawn.bounds.x0, drawn.bounds.y0), (planned.x0, planned.y0));
    let colour = surveillance::surveillance_text_colour(&runtime.surveillance, notice);
    assert_eq!(colour, Some(oa_display::palette::ALERT));
    super::overflow_pixels::assert_all_text_disjoint(&runtime);

    let clean = step(&mut runtime, 3_000_000_000, &[0, 1], false);
    assert_eq!(clean.surveillance.track_loss.tracks_not_shown, 0);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    assert!(!rows
        .iter()
        .any(|row| row.text.starts_with("TRACKS NOT SHOWN")));
    super::overflow_pixels::assert_all_text_disjoint(&runtime);
}

/// Runs the scenario in which every strip notice is drawn in one frame, on a `width` by `height`
/// scope, and returns the runtime.
///
/// Aircraft 0 and 1 sit together (a conflict alert, so the CA list is drawn) and aircraft 2 is
/// refused for capacity every frame (TRACKS NOT SHOWN). Aircraft 0 last reports at 2 s and is
/// dropped at 63 s (its age 61 s is over the 60 s limit): ALERT TRACK LOST UAL123. The data-block
/// notice is forced to its longest, 4096 blocks. The `NOT PROVIDED` line (area proximity and
/// approach path are not configured) and the data age are drawn by the session itself.
fn every_notice_runtime(width: u32, height: u32) -> RegionalRuntime {
    every_notice_runtime_with(width, height, false)
}

fn every_notice_runtime_with(width: u32, height: u32, furniture: bool) -> RegionalRuntime {
    let mut runtime = two_track_runtime_with(width, height, furniture);
    surveillance::surveillance_force_data_blocks_for_test(&mut runtime.surveillance, 4096);
    for scan in 1_i64..=62 {
        let ks: &[u32] = if scan <= 2 { &[0, 1, 2] } else { &[1, 2] };
        step(&mut runtime, scan * 1_000_000_000, ks, true);
    }
    let frame = step(&mut runtime, 63_000_000_000, &[1, 2], true);
    assert_eq!(frame.surveillance.track_loss.alerting_track_dropped, 1);
    runtime
}

fn assert_every_notice_is_drawn_and_disjoint(runtime: &RegionalRuntime) {
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("actual runtime text rows");
    let has = |text: &str| rows.iter().any(|row| row.text == text);
    let all: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
    assert!(has("DATA BLOCK +4096 NOT PLACED"), "{all:?}");
    assert!(has("TRACKS NOT SHOWN 1 | ALERT TRACK LOST UAL123"));
    assert!(has(
        "NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH"
    ));
    assert!(rows.iter().any(|row| row.text.starts_with("DATA 00:")));
    // Every part is drawn once, none cut: the strict helper must find no two rows overlapping.
    super::overflow_pixels::assert_all_text_disjoint(runtime);
}

// Derivation: the strip's data-block row carries three texts at once (the longest data-block
// notice from the left margin, the NOT PROVIDED line from the x just right of it, and the data age
// right-aligned), and the track-loss row below it carries the joined session notices: 14 pixels
// lower, so its padded top (240) is the data-block row's padded bottom and nothing on one row can
// touch the other. At the profile minimum width, 1200 pixels, the data age starts after the NOT
// PROVIDED line ends (T6b's own layout); the track-loss text is at most 58 characters, ending at
// 6 + 58 * 8 + 4 = 474. The strict helper then must find no overlap among all rows, every part
// being present.
// REQ: OA-DSP-097, OA-REG-037, OA-REG-039
#[test]
fn every_strip_notice_at_once_is_disjoint_at_the_minimum_width() {
    assert_every_notice_is_drawn_and_disjoint(&every_notice_runtime(1200, 604));
}

// Derivation: the same frame on the 1600 by 1200 review canvas: the rows keep their left anchors
// and the data age moves to the right edge, so the same disjointness holds with more room.
// REQ: OA-DSP-097, OA-REG-037, OA-REG-039
#[test]
fn every_strip_notice_at_once_is_disjoint_on_the_review_canvas() {
    assert_every_notice_is_drawn_and_disjoint(&every_notice_runtime(1600, 1200));
}

// Derivation: the strip notices of the scene above, a conflict alert (the CA list) and the data age
// are drawn with the coast list and the status area on at 1200, 1600 and 1920 px wide. The aircraft
// that lost its track is on the coast list, the status area's rows are drawn, and the strict
// helper finds no two rows overlapping outside the furniture's own pitch.
// REQ: OA-DSP-097, OA-REG-037, OA-DSP-108, OA-DSP-109
#[test]
fn every_strip_notice_at_once_is_disjoint_with_the_furniture_on_at_every_width() {
    for (width, height) in [(1200, 604), (1600, 1200), (1920, 1080)] {
        let runtime = every_notice_runtime_with(width, height, true);
        assert_every_notice_is_drawn_and_disjoint(&runtime);
        let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
        let has = |prefix: &str| rows.iter().any(|row| row.text.starts_with(prefix));
        assert!(has("COAST "), "{width}: the coast list is drawn");
        assert!(
            has("RNG ") && has("UNOWNED "),
            "{width}: the status area is drawn"
        );
        assert!(has("CA 1"), "{width}: the CA list is drawn");
    }
}
