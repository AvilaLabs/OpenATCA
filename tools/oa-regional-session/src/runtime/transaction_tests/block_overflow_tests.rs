use super::*;

fn overflow_profile(track_capacity: usize) -> RegionalRunProfile {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = track_capacity;
    profile.surveillance.max_candidate_pairs = track_capacity * (track_capacity - 1) / 2;
    // Derived from the MSAW bound, not inherited: the conflict-alert open table holds one row per
    // track, and the scenes use at least 129 tracks, so it is never smaller than the 128-entry MSAW
    // open table whose refusal the scenes exercise and is not the binding limit.
    profile.surveillance.max_open_alerts = track_capacity;
    profile.max_flights = track_capacity;
    profile
}

fn overflow_runtime(profile: RegionalRunProfile) -> RegionalRuntime {
    let model = synthetic_model().expect("public synthetic adaptation");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    regional_new_with_profile(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        profile,
    )
    .expect("bounded overflow fixture runtime")
}

fn overflow_count(rows: &[surveillance::SurveillanceTextRow], text: &str) -> usize {
    rows.iter().filter(|row| row.text == text).count()
}

// Mutation killed: admit a rendered profile with a reachable safety row clipped at its edge.
// REQ: OA-REG-019, OA-DSP-078
#[test]
fn empty_first_scan_safety_text_fits_the_whole_profile_floor() {
    const FROZEN: &str = "PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN";
    const WHOLE_PROFILE_WIDTH: u32 = 1200;
    const MAX_SAFETY_ROW: &str = "CONFLICT ALERT DEGRADED: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN, AREA 999999+, COUNT 999999+, AGE 999999+S, INH 64";
    let max_safety_bounds = oa_display::core::status_strip::regional_status_plan()
        .unwrap()
        .row(oa_display::core::status_strip::StatusStripRow::Safety(0))
        .unwrap()
        .bounds_for(MAX_SAFETY_ROW)
        .unwrap();
    // INH is bounded by the real 64-entry inhibition table; this is the longest reachable row.
    assert_eq!(MAX_SAFETY_ROW.chars().count(), 119);
    assert_eq!(6 + 119 * 10 + 4, WHOLE_PROFILE_WIDTH);
    assert_eq!(max_safety_bounds.x1, WHOLE_PROFILE_WIDTH as i32);
    let mut profile = overflow_profile(2).surveillance;
    profile.frame_width = WHOLE_PROFILE_WIDTH;
    profile.frame_height = 360;
    profile.max_presentation_updates = 1;
    let required = oa_display::core::status_strip::regional_strip_minimum_width(
        oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: profile.max_tracks,
            msaw_marker_budget: None,
            final_monitor_marker_budget: None,
        },
    )
    .unwrap();
    assert_eq!(required, WHOLE_PROFILE_WIDTH);

    let model = synthetic_model().expect("public synthetic model");
    let mut too_narrow = profile;
    too_narrow.frame_width = WHOLE_PROFILE_WIDTH - 1;
    let error = surveillance::surveillance_new_with_profile(
        model.clone(),
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        too_narrow,
    )
    .err()
    .expect("one pixel below the complete strip width is refused");
    assert_eq!(
        error,
        "rendered regional strip requires width 1200 px; profile width is 1199"
    );

    let mut session = surveillance::surveillance_new_with_profile(
        model,
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        profile,
    )
    .expect("the first whole-profile width is admitted");
    surveillance::surveillance_begin(&mut session, surveillance::SECOND_NS).unwrap();
    let frame = surveillance::surveillance_finish(&mut session, None).unwrap();
    assert!(frame.raster_rendered);
    let rows = surveillance::surveillance_text_rows(&session).unwrap();
    let row = rows.iter().find(|row| row.text == FROZEN).unwrap();
    assert!(row.bounds.x1 <= WHOLE_PROFILE_WIDTH as i32);
    super::overflow_pixels::assert_safety_text_pixels(&session, FROZEN);

    let before_pixels = surveillance::surveillance_pixels(&session)
        .unwrap()
        .to_vec();
    let before_rows = surveillance::surveillance_text_rows(&session).unwrap();
    let before_primitives = surveillance::surveillance_overlay_primitive_counts(&session);
    assert!(surveillance::surveillance_present_controls_with_mode(
        &mut session,
        &oa_display::interaction::interaction_new(),
        "M",
        &"C".repeat(MAX_OPERATOR_CONSOLE_BYTES + 1),
    )
    .is_err());
    assert_eq!(
        surveillance::surveillance_pixels(&session).unwrap(),
        before_pixels
    );
    assert_eq!(
        surveillance::surveillance_text_rows(&session).unwrap(),
        before_rows
    );
    assert_eq!(
        surveillance::surveillance_overlay_primitive_counts(&session),
        before_primitives
    );
    surveillance::surveillance_present_controls_with_mode(
        &mut session,
        &oa_display::interaction::interaction_new(),
        "M",
        "",
    )
    .expect("rejected controls do not consume the available redraw budget");
}

// Mutation killed: omit a configured safety row from full-runtime profile admission.
// REQ: OA-REG-019, OA-DSP-078
#[test]
fn regional_runtime_first_fit_renders_real_ca_budget_degradation() {
    const WHOLE_PROFILE_WIDTH: u32 = 1200;
    const DEGRADED: &str =
        "CONFLICT ALERT DEGRADED: BUDGET EXCEEDED - REPORT TO TECHNICIAN, WHOLE, COUNT 1, AGE 0S";
    let mut profile = overflow_profile(2);
    profile.surveillance.max_ca_work_per_frame = 1;
    profile.surveillance.frame_width = WHOLE_PROFILE_WIDTH;
    profile.surveillance.frame_height = 360;
    let required = oa_display::core::status_strip::regional_strip_minimum_width(
        oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: profile.surveillance.max_tracks,
            msaw_marker_budget: None,
            final_monitor_marker_budget: None,
        },
    )
    .unwrap();
    assert_eq!(required, WHOLE_PROFILE_WIDTH);
    let mut too_narrow = profile;
    too_narrow.surveillance.frame_width = WHOLE_PROFILE_WIDTH - 1;
    let model = synthetic_model().expect("public synthetic model");
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let snapshot_sha = oa_sha256::sha256(&snapshot);
    let error = regional_new_with_profile(
        model.clone(),
        snapshot_sha,
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        too_narrow,
    )
    .err()
    .expect("one pixel below the complete strip width is refused");
    assert_eq!(
        error,
        "rendered regional strip requires width 1200 px; profile width is 1199"
    );

    let mut runtime = regional_new_with_profile(
        model,
        snapshot_sha,
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        profile,
    )
    .expect("the first complete regional width is admitted");
    // MSAW runs. Without it MSAW is unavailable (never reported), which is a real condition and
    // outranks the degraded conflict alert this test measures in the two-row header.
    regional_attach_msaw(
        &mut runtime,
        crate::msaw_bridge::regional_msaw_synthetic_for_profile(2, profile.surveillance.max_frames)
            .expect("synthetic MSAW service"),
    )
    .expect("MSAW fits the first complete regional width");
    let mut latest = None;
    for scan in 1_i64..=4 {
        latest = Some(
            regional_step(
                &mut runtime,
                &low_altitude_population_batch_with_address_range(
                    scan * surveillance::SECOND_NS,
                    0x00ab_c100,
                    1,
                ),
            )
            .expect("normalized reports traverse tracker, CA and regional renderer"),
        );
    }
    let frame = latest.unwrap();
    assert!(frame.surveillance.raster_rendered);
    assert!(frame.surveillance.ca_work_short > 0);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    let row = rows.iter().find(|row| row.text == DEGRADED).unwrap();
    assert!(row.bounds.x1 <= WHOLE_PROFILE_WIDTH as i32);
    super::overflow_pixels::assert_safety_text_pixels(&runtime.surveillance, DEGRADED);

    let console = format!(
        "{}{}",
        "A".repeat(MAX_OPERATOR_CONSOLE_BYTES / 2),
        "B".repeat(MAX_OPERATOR_CONSOLE_BYTES / 2)
    );
    regional_console_overlay(&mut runtime, &console).unwrap();
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    let first = &console[..MAX_OPERATOR_CONSOLE_BYTES / 2];
    let second = &console[MAX_OPERATOR_CONSOLE_BYTES / 2..];
    assert_eq!(overflow_count(&rows, first), 1);
    assert_eq!(overflow_count(&rows, second), 1);
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        first,
        oa_display::status_strip::StatusStripRow::Console(0),
    );
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        second,
        oa_display::status_strip::StatusStripRow::Console(1),
    );
}

// Mutation killed: sizing the synthetic service's open table to the track capacity refuses the
// service on a drawn scope above the 128-row marker allowance; it must attach with a table of
// exactly the allowance, refuse and count the alert past it, and hold every alert at it.
// REQ: OA-REG-011, OA-DSP-078
#[test]
fn synthetic_service_attaches_on_a_drawn_scope_with_the_allowance_sized_table() {
    for (tracks, refused) in [(127_usize, 0_u64), (128, 0), (129, 1)] {
        let profile = overflow_profile(tracks);
        let mut runtime = overflow_runtime(profile);
        regional_enable_synthetic_msaw(&mut runtime)
            .expect("the allowance-sized table attaches at any track capacity");
        let mut latest = None;
        for scan in 1_i64..=7 {
            latest = Some(
                regional_step(
                    &mut runtime,
                    &low_altitude_population_batch_with_address_range(
                        scan * surveillance::SECOND_NS,
                        0x00ab_c100,
                        tracks,
                    ),
                )
                .expect("the population completes the normal MSAW frame"),
            );
        }
        let frame = latest.expect("seven scans produce a frame");
        let msaw = frame.surveillance.msaw.as_ref().expect("service attached");
        assert!(msaw.synthetic);
        assert!(msaw.evaluation_attempted);
        assert_eq!(msaw.open.len(), tracks.min(128), "{tracks} tracks");
        assert_eq!(msaw.open_table_refused, refused, "{tracks} tracks");
        assert_eq!(
            msaw.stats.expect("cycle counts").alerts_dropped,
            0,
            "a refused alert is logged, never lost"
        );
        let running = oa_safety::net::NetReport::Running;
        assert_eq!(msaw.report == running, refused == 0, "{tracks} tracks");
    }
}

// Mutation killed: derive MSAW omission only from retained rows, losing the new warning refused
// by the valid 128-entry open table. This exercises the ordinary provider and runtime presenter.
// REQ: OA-REG-011, OA-DSP-078
#[test]
fn valid_open_table_limit_discloses_one_refused_warning_and_keeps_notice_next_frame() {
    const TRACKS: usize = 129;
    const OPEN_LIMIT: usize = 128;

    let profile = overflow_profile(TRACKS);
    let mut runtime = overflow_runtime(profile);
    let service = crate::msaw_bridge::regional_msaw_synthetic_with_reported_open_limit_for_test(
        TRACKS,
        TRACKS,
        OPEN_LIMIT,
        OPEN_LIMIT,
        profile.surveillance.max_frames,
    )
    .expect("synthetic regional service uses a 128-entry core and reported open table");
    assert_eq!(
        crate::msaw_bridge::regional_msaw_row_limit(&service),
        TRACKS
    );
    assert_eq!(
        crate::msaw_bridge::regional_msaw_alert_limit(&service),
        OPEN_LIMIT
    );
    regional_attach_msaw(&mut runtime, service).expect("valid open-table limit is admitted");

    // The ordinary synthetic service runs the real MSAW plan/cycle over its declared 500-ft
    // terrain and explicitly covered empty obstacle index; it does not inject a warning packet.
    for scan in 1_i64..=4 {
        regional_step(
            &mut runtime,
            &low_altitude_population_batch_with_address_range(
                scan * surveillance::SECOND_NS,
                0x00ab_c101,
                OPEN_LIMIT,
            ),
        )
        .expect("128 synthetic positions complete the normal MSAW frame");
    }
    let mut latest = None;
    for scan in 5_i64..=7 {
        latest = Some(
            regional_step(
                &mut runtime,
                &low_altitude_population_batch_with_address_range(
                    scan * surveillance::SECOND_NS,
                    0x00ab_c100,
                    TRACKS,
                ),
            )
            .expect("129 synthetic positions complete the normal MSAW frame"),
        );
    }

    let overflow = latest.expect("overflow scans produce a completed frame");
    let msaw = overflow
        .surveillance
        .msaw
        .as_ref()
        .expect("ordinary MSAW provider remains attached");
    assert!(
        msaw.synthetic,
        "the fixture provenance is explicitly synthetic"
    );
    assert!(msaw.failure.is_empty());
    assert!(msaw.evaluation_attempted);
    assert!(msaw.planned_points > 0);
    assert_eq!(msaw.completed_floor_samples, msaw.planned_points);
    assert_eq!(msaw.open.len(), OPEN_LIMIT);
    assert_eq!(msaw.open_table_refused, 1);
    assert_eq!(msaw.open_table_refused_caution, 0);
    assert_eq!(msaw.open_table_refused_warning, 1);
    let core_stats = msaw
        .stats
        .expect("completed MSAW cycle reports core counts");
    assert_eq!(core_stats.open_full, 1);
    assert_eq!(core_stats.open_full_caution, 0);
    assert_eq!(core_stats.open_full_warning, 1);
    assert_eq!(core_stats.alerts_dropped, 0);
    assert_eq!(msaw.closed.len(), 1, "the refused warning is logged once");
    assert_eq!(
        msaw.report,
        oa_safety::net::NetReport::Degraded {
            reason: oa_safety::net::Reason::BudgetExceeded,
            area: oa_safety::net::Area::Whole,
            count: 1,
        }
    );
    let marker_stats = overflow
        .surveillance
        .msaw_markers
        .expect("runtime consumer publishes marker accounting");
    assert_eq!(marker_stats.examined, OPEN_LIMIT as u64);
    assert_eq!(marker_stats.drawn, OPEN_LIMIT as u64);
    assert_eq!(marker_stats.omitted, 1);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("actual runtime display-list text rows");
    assert_eq!(overflow_count(&rows, "MSAW +1 NOT SHOWN (1 WARNING)"), 1);
    assert!(overflow
        .surveillance
        .warnings
        .iter()
        .any(|warning| warning == "MSAW PARTIAL"));
    assert!(overflow.surveillance.raster_rendered);
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        "MSAW +1 NOT SHOWN (1 WARNING)",
        oa_display::core::status_strip::StatusStripRow::MsawOverflow,
    );

    let next = regional_step(
        &mut runtime,
        &low_altitude_population_batch_with_address_range(
            8 * surveillance::SECOND_NS,
            0x00ab_c100,
            TRACKS,
        ),
    )
    .expect("valid open-table overflow does not prevent the next frame");
    assert_eq!(next.surveillance.msaw_markers.unwrap().omitted, 1);
    let next_rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("next actual display-list text rows");
    assert_eq!(
        overflow_count(&next_rows, "MSAW +1 NOT SHOWN (1 WARNING)"),
        1
    );
    assert!(next.surveillance.raster_rendered);
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        "MSAW +1 NOT SHOWN (1 WARNING)",
        oa_display::core::status_strip::StatusStripRow::MsawOverflow,
    );
}

// Mutation killed: flattening severity at the bridge makes a refused warning indistinguishable
// from a caution and omits the required warning-qualified consumer notice.
// REQ: OA-REG-011, OA-DSP-078
#[test]
fn mixed_grade_open_table_refusal_is_disclosed_by_runtime_notice() {
    const TRACKS: usize = 129;
    const OPEN_LIMIT: usize = 128;
    let profile = overflow_profile(TRACKS);
    let mut runtime = overflow_runtime(profile);
    let service = crate::msaw_bridge::regional_msaw_synthetic_with_reported_open_limit_for_test(
        TRACKS,
        TRACKS,
        OPEN_LIMIT,
        OPEN_LIMIT,
        profile.surveillance.max_frames,
    )
    .expect("synthetic provider uses the configured retained-alert limit");
    regional_attach_msaw(&mut runtime, service).expect("valid MSAW capacity is admitted");

    let mixed_batch = |receipt_ns: i64, include_warning: bool| {
        let count = if include_warning { TRACKS } else { OPEN_LIMIT };
        let mut batch =
            low_altitude_population_batch_with_address_range(receipt_ns, 0x00ab_c101, count);
        for (index, event) in batch.events.iter_mut().enumerate() {
            if let crate::EventKind::Position {
                altitude_ft,
                vertical_rate_fpm,
                ..
            } = &mut event.kind
            {
                *altitude_ft = Some(if index < OPEN_LIMIT { 1500 } else { 1000 });
                *vertical_rate_fpm = Some(-600);
            }
        }
        batch
    };

    for scan in 1_i64..=4 {
        regional_step(
            &mut runtime,
            &mixed_batch(scan * surveillance::SECOND_NS, false),
        )
        .expect("128 caution tracks open normally");
    }
    let mut latest = None;
    for scan in 5_i64..=7 {
        latest = Some(
            regional_step(
                &mut runtime,
                &mixed_batch(scan * surveillance::SECOND_NS, true),
            )
            .expect("new warning is evaluated behind retained cautions"),
        );
    }
    let frame = latest.expect("the configured scans produce a runtime frame");
    let msaw = frame.surveillance.msaw.as_ref().expect("MSAW frame exists");
    assert_eq!(msaw.open.len(), OPEN_LIMIT);
    assert_eq!(msaw.open_table_refused_caution, 0);
    assert_eq!(msaw.open_table_refused_warning, 1);
    assert_eq!(msaw.open_table_refused, 1);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("actual runtime status text is available");
    assert_eq!(overflow_count(&rows, "MSAW +1 NOT SHOWN (1 WARNING)"), 1);
    assert!(frame.surveillance.raster_rendered);

    let next = regional_step(
        &mut runtime,
        &mixed_batch(8 * surveillance::SECOND_NS, true),
    )
    .expect("the next evaluated frame retains the current-cycle refusal evidence");
    assert_eq!(next.surveillance.msaw_markers.unwrap().omitted, 1);
    let next_rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("next-frame runtime status text is available");
    assert_eq!(
        overflow_count(&next_rows, "MSAW +1 NOT SHOWN (1 WARNING)"),
        1
    );
}

// The smallest rendered canvas: the 280 px strip (the 244 px of the earlier alert rows plus the
// 36 px of the final-monitor heading and overflow rows) plus the 76 px selection reserve.
const COMPACT_WIDTH: u32 = 1200;
const COMPACT_HEIGHT: u32 = 360;
// The shortened block's lowest row would meet the bottom caption at the minimum height, so the
// declutter scene uses a canvas 36 px taller, as it did above the previous minimum.
const DECLUTTER_HEIGHT: u32 = 392;

fn dimensioned_runtime(
    mut profile: RegionalRunProfile,
    centre: [u8; 4],
    frame_width: u32,
    frame_height: u32,
) -> RegionalRuntime {
    profile.surveillance.frame_width = frame_width;
    profile.surveillance.frame_height = frame_height;
    let model = synthetic_model().expect("public synthetic adaptation");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    regional_new_with_profile(
        model,
        oa_sha256::sha256(&snapshot),
        centre,
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 90.0,
        },
        profile,
    )
    .expect("bounded dimensioned runtime")
}

/// Four scans of one confirmed track `N123AB` at the view centre with its flight plan. A tagged
/// track has the unknown position accuracy, which the data block shows as the `LQ` tag.
fn seed_single_track(
    runtime: &mut RegionalRuntime,
    tagged: bool,
    squawk_code: Option<u16>,
) -> RegionalFrame {
    let mut latest = None;
    for scan in 0_i64..4 {
        let time_ns = (scan + 1) * surveillance::SECOND_NS;
        let mut batch = single_track_batch(time_ns, time_ns, 410_000_000, 0, scan == 0);
        for event in &mut batch.events {
            event.centre = runtime.centre;
            if let crate::EventKind::Position {
                accuracy, squawk, ..
            } = &mut event.kind
            {
                if tagged {
                    *accuracy = crate::input::PositionAccuracy::UNKNOWN;
                }
                *squawk = squawk_code;
            }
        }
        latest = Some(regional_step(runtime, &batch).expect("single track frame"));
    }
    latest.expect("four scans produce a frame")
}

fn warning_marker(
    address: u32,
    lat_e7: i32,
    lon_e7: i32,
) -> oa_display::core::alert_markers::AlertMarker {
    oa_display::core::alert_markers::AlertMarker {
        address,
        lat_e7,
        lon_e7,
        state: oa_display::core::alert_markers::MarkerState::Warning,
        position_known: 1,
        reserved: [0; 2],
    }
}

fn compact_projection(width: u32, height: u32) -> oa_display::core::project::Projection {
    oa_display::core::project::projection_new(
        410_000_000,
        -870_000_000,
        90.0,
        width,
        height,
        oa_display::status_strip::regional_status_plan()
            .unwrap()
            .top_inset_px(),
    )
    .expect("known compact runtime input view is valid")
}

fn block_rows_at(
    rows: &[surveillance::SurveillanceTextRow],
    callsign: &surveillance::SurveillanceTextRow,
) -> Vec<surveillance::SurveillanceTextRow> {
    rows.iter()
        .filter(|row| {
            row.bounds.x0 == callsign.bounds.x0
                && row.bounds.y0 >= callsign.bounds.y0
                && row.bounds.y0 <= callsign.bounds.y0 + 4 * 14
        })
        .cloned()
        .collect()
}

/// Everything one covered-block scene measures before the obstacles go in.
struct BlockScene {
    runtime: RegionalRuntime,
    projection: oa_display::core::project::Projection,
    target: (i32, i32),
    centre: (i32, i32),
    block_width: i32,
    block_height: i32,
    callsign_width: i32,
    callsign_height: i32,
    lower_block_texts: Vec<String>,
    lines_before: usize,
}

fn block_scene(tagged: bool, squawk: Option<u16>, frame_height: u32) -> BlockScene {
    let mut runtime =
        dimensioned_runtime(overflow_profile(8), *b"ZAU\0", COMPACT_WIDTH, frame_height);
    let frame = seed_single_track(&mut runtime, tagged, squawk);
    let track = frame
        .surveillance
        .tracks
        .iter()
        .find(|track| track.address == 0x000abc)
        .expect("the confirmed track is published");
    let target = (track.lat_e7, track.lon_e7);
    let initial_rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    let callsign = initial_rows
        .iter()
        .find(|row| row.text == "N123AB")
        .expect("the actual tracker output has its full callsign block");
    let block_rows = block_rows_at(&initial_rows, callsign);
    let block_right = block_rows.iter().map(|row| row.bounds.x1).max().unwrap();
    let block_bottom = block_rows.iter().map(|row| row.bounds.y1).max().unwrap();
    let block_width = block_right - callsign.bounds.x0;
    let block_height = block_bottom - callsign.bounds.y0;
    let lower_block_texts: Vec<_> = block_rows
        .iter()
        .filter(|row| row.bounds.y0 > callsign.bounds.y0)
        .map(|row| row.text.clone())
        .collect();
    assert!(!lower_block_texts.is_empty());
    assert!(block_height > callsign.bounds.y1 - callsign.bounds.y0);
    if tagged {
        assert!(
            lower_block_texts.iter().any(|text| text == "UNC LQ"),
            "the unknown-accuracy track's block carries its `UNC LQ` tag: {lower_block_texts:?}"
        );
    }
    let projection = compact_projection(COMPACT_WIDTH, frame_height);
    let centre = oa_display::core::project::project(&projection, target.0, target.1)
        .expect("the target projects into the compact frame");
    let lines_before =
        surveillance::surveillance_overlay_primitive_counts(&runtime.surveillance).lines;
    BlockScene {
        runtime,
        projection,
        target,
        centre: (centre.0 / 16, centre.1 / 16),
        block_width,
        block_height,
        callsign_width: callsign.bounds.x1 - callsign.bounds.x0,
        callsign_height: callsign.bounds.y1 - callsign.bounds.y0,
        lower_block_texts,
        lines_before,
    }
}

impl BlockScene {
    /// Ten MSAW warning markers in the band just above the callsign row, at the five bounded
    /// horizontal distances on both sides: layout obstacles, not detector evidence. Together they
    /// cover every candidate the placer tries for the whole block.
    fn upper_band_markers(&self) -> Vec<oa_display::core::alert_markers::AlertMarker> {
        let callsign_candidate_top = self.centre.1 - self.callsign_height / 2;
        let full_candidate_top = self.centre.1 - self.block_height / 2;
        let warning_y = callsign_candidate_top - 10;
        assert!(warning_y + 9 <= callsign_candidate_top);
        assert!(warning_y + 9 > full_candidate_top);
        let mut markers = Vec::new();
        for distance in [30_i32, 46, 60, 160, 320] {
            for direction in [-1_i32, 1] {
                let candidate_x0 = if direction > 0 {
                    self.centre.0 + distance
                } else {
                    self.centre.0 - distance - self.block_width
                };
                let warning_x = candidate_x0 + self.block_width / 2;
                let (lat, lon) = oa_display::core::project::unproject(
                    &self.projection,
                    warning_x * 16,
                    warning_y * 16,
                )
                .expect("bounded upper-band point converts to geographic coordinates");
                markers.push(warning_marker(
                    0x00ad_0200 + u32::try_from(markers.len()).unwrap(),
                    lat,
                    lon,
                ));
            }
        }
        markers
    }

    /// The target's own warning marker, then ten obstacles that each cover the callsign-row
    /// candidate at one of the three bounded distances on either side. The glyph uses a 10 px
    /// font and a five-pixel label offset, so aligning the point 7 px below the candidate's top
    /// puts its padded bounds in the callsign's vertical band.
    fn callsign_band_markers(&self) -> Vec<oa_display::core::alert_markers::AlertMarker> {
        let mut markers = vec![warning_marker(0x000abc, self.target.0, self.target.1)];
        let candidate_top_y = self.centre.1 - self.callsign_height / 2;
        for (distance_index, distance) in [30_i32, 46, 60, 160, 320].into_iter().enumerate() {
            for direction in [-1_i32, 1] {
                let candidate_center_x = if direction > 0 {
                    self.centre.0 + distance + self.callsign_width / 2
                } else {
                    self.centre.0 - distance - self.callsign_width / 2
                };
                let (lat, lon) = oa_display::core::project::unproject(
                    &self.projection,
                    candidate_center_x * 16,
                    (candidate_top_y + 7) * 16,
                )
                .expect("bounded compact warning candidate maps to geographic coordinates");
                markers.push(warning_marker(
                    0x00ad_0100
                        + u32::try_from(distance_index * 2 + usize::from(direction > 0))
                            .expect("ten bounded warning addresses"),
                    lat,
                    lon,
                ));
            }
        }
        markers.sort_unstable_by_key(|marker| marker.address);
        markers
    }

    /// Three obstacles over the places above the symbol that a one-row block fits in (north, north
    /// east and north west at 14 px): the other places above lie outside the view of this canvas.
    /// The second target's block of the shared-plan scene has one row, 16 px high, where the first
    /// has three, so the markers of `callsign_band_markers` leave those free.
    fn one_row_block_markers(&self) -> Vec<oa_display::core::alert_markers::AlertMarker> {
        let y = self.centre.1 - 14 - 16 + 7;
        [-31_i32, 0, 31]
            .into_iter()
            .enumerate()
            .map(|(n, dx)| {
                let (lat, lon) = oa_display::core::project::unproject(
                    &self.projection,
                    (self.centre.0 + dx) * 16,
                    y * 16,
                )
                .expect("bounded upper point converts to geographic coordinates");
                warning_marker(0x00ad_0400 + u32::try_from(n).unwrap(), lat, lon)
            })
            .collect()
    }

    /// Ten obstacles in the part of each candidate that only the whole block covers (its
    /// `MODE A` row is wider than the callsign, tag and altitude rows kept by the shortened form).
    fn beyond_short_block_markers(&self) -> Vec<oa_display::core::alert_markers::AlertMarker> {
        let mut markers = Vec::new();
        let reach = (self.block_width + self.callsign_width) / 2;
        for distance in [30_i32, 46, 60, 160, 480] {
            for direction in [-1_i32, 1] {
                let x = if direction > 0 {
                    self.centre.0 + distance + reach
                } else {
                    self.centre.0 - distance - reach
                };
                let (lat, lon) = oa_display::core::project::unproject(
                    &self.projection,
                    x * 16,
                    (self.centre.1 + 5) * 16,
                )
                .expect("bounded point converts to geographic coordinates");
                markers.push(warning_marker(
                    0x00ad_0300 + u32::try_from(markers.len()).unwrap(),
                    lat,
                    lon,
                ));
            }
        }
        markers
    }

    /// Put the markers into the completed frame and redraw the controls, which re-places blocks.
    fn obstruct(&mut self, markers: &[oa_display::core::alert_markers::AlertMarker]) {
        surveillance::inject_msaw_markers_for_test(&mut self.runtime.surveillance, markers)
            .expect("markers fit the reserved MSAW rows");
        regional_console_overlay(&mut self.runtime, "")
            .expect("actual presenter lays out the obstacles and the fallback");
    }

    fn dashes_added(&self) -> usize {
        surveillance::surveillance_overlay_primitive_counts(&self.runtime.surveillance)
            .lines
            .checked_sub(self.lines_before)
            .expect("redraw never removes the base lines")
    }
}

// Mutation killed: draw part of a block that cannot be placed, leave it out of the NOT PLACED
// count, mark the symbol of a block that held no tag, or let a row move onto a warning.
// The fixture's block is `N123AB` and `100 00` (no tag: the track has accuracy, no ground report
// and no doubt): the shortened form (no speed) is as wide and as high as the whole block, so the
// same ten warnings obstruct both and the block is not placed. No row of it is drawn, it is
// counted once, and, having held no tag, it leaves no dashes on the symbol.
// REQ: OA-REG-019, OA-DSP-078, OA-DSP-085
#[test]
fn a_block_that_cannot_be_placed_is_counted_and_drawn_nowhere() {
    let mut scene = block_scene(false, None, COMPACT_HEIGHT);
    let markers = scene.upper_band_markers();
    scene.obstruct(&markers);
    let runtime = &scene.runtime;

    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    assert_eq!(rows.iter().filter(|row| row.text == "W").count(), 10);
    assert!(
        !rows.iter().any(|row| row.text == "N123AB"),
        "the callsign row of a block that is not placed is not drawn"
    );
    assert!(rows
        .iter()
        .all(|row| !scene.lower_block_texts.contains(&row.text)));
    assert_eq!(overflow_count(&rows, "DATA BLOCK +1 NOT PLACED"), 1);
    assert!(rows.iter().all(|row| !row.text.contains("DECLUTTERED")));
    let warnings = surveillance::surveillance_current_warnings(&runtime.surveillance).unwrap();
    assert!(warnings.iter().any(|w| w == "DATA BLOCK +1 NOT PLACED"));
    assert_eq!(
        scene.dashes_added(),
        0,
        "a block with no tag leaves no mark"
    );
    super::overflow_pixels::assert_all_text_disjoint(runtime);
    super::overflow_pixels::assert_notice_isolated(
        runtime,
        "DATA BLOCK +1 NOT PLACED",
        oa_display::core::status_strip::StatusStripRow::DataBlockOmitted,
    );
    assert!(!regional_pixels(runtime).unwrap().is_empty());
}

// Mutation killed: forget the dashed outline of an unplaced block that held a tag, or draw it
// outside the symbol footprint.
// The same scene with the unknown-accuracy track, whose block shows the tag `UNC LQ`: the block is
// unplaced the same way and the symbol gets UNPLACED_MARK_LINES dashes (3 on each of 4 sides).
// REQ: OA-REG-019, OA-DSP-085
#[test]
fn an_unplaced_block_that_held_a_tag_leaves_the_dashed_outline_on_its_symbol() {
    let mut scene = block_scene(true, None, COMPACT_HEIGHT);
    let markers = scene.upper_band_markers();
    scene.obstruct(&markers);
    let runtime = &scene.runtime;

    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    assert!(!rows.iter().any(|row| row.text == "N123AB"));
    assert!(rows.iter().all(|row| row.text != "UNC LQ"));
    assert_eq!(overflow_count(&rows, "DATA BLOCK +1 NOT PLACED"), 1);
    assert!(rows.iter().all(|row| !row.text.contains("DECLUTTERED")));
    assert_eq!(
        scene.dashes_added(),
        oa_display::core::traffic::UNPLACED_MARK_LINES
    );
    super::overflow_pixels::assert_all_text_disjoint(runtime);
}

// Mutation killed: count a block that fits only shortened as unplaced, or draw the dropped row.
// The block has five rows (`N123AB`, `100`, `UNC LQ`, `Z.. 000`, `MODE A 1200 AGE 0s`); its `MODE A` row
// is 184 px wide against the 64 px of the others. Ten warnings sit in the part of each candidate
// that only the whole block covers, so the whole block is refused and the shortened block (the
// callsign, the altitude without its speed and the tag) is placed: counted DECLUTTERED, never
// NOT PLACED, with no dashes on the symbol and the dropped rows drawn nowhere.
// REQ: OA-REG-019, OA-DSP-078, OA-DSP-085
#[test]
fn a_block_that_fits_only_shortened_is_counted_decluttered_and_drops_the_extra_rows() {
    let mut scene = block_scene(true, Some(0o1200), DECLUTTER_HEIGHT);
    assert!(scene.block_width > scene.callsign_width);
    let markers = scene.beyond_short_block_markers();
    scene.obstruct(&markers);
    let runtime = &scene.runtime;

    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    // The two 480 px candidates lie outside the 1200 px frame, so their markers are off the map and
    // counted as such; the other four are drawn.
    assert_eq!(rows.iter().filter(|row| row.text == "W").count(), 8);
    assert!(rows.iter().any(|row| row.text.contains(" OFF 2 ")));
    assert_eq!(overflow_count(&rows, "DATA BLOCK +1 DECLUTTERED"), 1);
    assert!(rows.iter().all(|row| !row.text.contains("NOT PLACED")));
    assert!(rows.iter().any(|row| row.text == "N123AB"));
    assert!(rows.iter().any(|row| row.text == "UNC LQ"));
    assert!(rows.iter().all(|row| !row.text.starts_with("MODE A 1200")));
    assert!(rows
        .iter()
        .all(|row| row.text.len() != 7 || !row.text.ends_with(" 000")));
    let warnings = surveillance::surveillance_current_warnings(&runtime.surveillance).unwrap();
    assert!(warnings.iter().any(|w| w == "DATA BLOCK +1 DECLUTTERED"));
    assert_eq!(scene.dashes_added(), 0, "a placed block leaves no mark");
    super::overflow_pixels::assert_all_text_disjoint(runtime);
    super::overflow_pixels::assert_notice_isolated(
        runtime,
        "DATA BLOCK +1 DECLUTTERED",
        oa_display::core::status_strip::StatusStripRow::TrackLoss,
    );
}

// Both cases use the same actual compact compositor, with independently pinned notice literals.
fn assert_exhausted_compact_scene(include_second_target: bool, expected_notice: &str) {
    let mut scene = block_scene(false, None, COMPACT_HEIGHT);
    if include_second_target {
        // A second actual tracker address at the same view point, from normalized reports; the
        // later layout must account for both independently omitted blocks.
        for scan in 5_i64..=8 {
            regional_step(
                &mut scene.runtime,
                &low_altitude_population_batch_with_address_range(
                    scan * surveillance::SECOND_NS,
                    0x00ab_c200,
                    1,
                ),
            )
            .expect("second normalized tracker target is admitted");
        }
    }
    let mut markers = scene.callsign_band_markers();
    if include_second_target {
        markers.extend(scene.one_row_block_markers());
        markers.sort_unstable_by_key(|marker| marker.address);
    }
    scene.obstruct(&markers);
    let runtime = &scene.runtime;

    let spec = regional_frame_spec(runtime).expect("compact frame geometry is available");
    assert_eq!((spec.width, spec.height), (COMPACT_WIDTH, COMPACT_HEIGHT));
    super::overflow_pixels::assert_all_text_disjoint(runtime);

    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("compact runtime exposes actual rendered text rows");
    let notice = rows
        .iter()
        .find(|row| row.text == expected_notice)
        .expect("exhausted candidate layout reports omitted full blocks");
    assert_eq!(
        rows.iter().filter(|row| row.text == "W").count(),
        11 + 3 * usize::from(include_second_target)
    );
    assert!(!rows.iter().any(|row| row.text == "N123AB"));
    assert!(
        rows.iter()
            .all(|row| !scene.lower_block_texts.contains(&row.text)),
        "no row of an unplaced block is drawn"
    );
    assert_eq!(
        rows.iter().filter(|row| row.text == notice.text).count(),
        1,
        "only one shared-plan omission line is rendered"
    );
    assert!(rows.iter().all(|row| !row.text.contains("DECLUTTERED")));
    let warnings = surveillance::surveillance_current_warnings(&runtime.surveillance)
        .expect("current runtime warnings include rendered omissions");
    assert!(
        warnings.iter().any(|warning| warning == &notice.text),
        "the exact omission count reaches the existing warning channel"
    );
    super::overflow_pixels::assert_notice_isolated(
        runtime,
        &notice.text,
        oa_display::core::status_strip::StatusStripRow::DataBlockOmitted,
    );
}

// Mutation killed: silently omit an exhausted block, or always format a count of two.
// REQ: OA-REG-019, OA-DSP-078, OA-DSP-085
#[test]
fn exhausted_compact_scene_keeps_warnings_clear_and_reports_unplaced_blocks() {
    assert_exhausted_compact_scene(false, "DATA BLOCK +1 NOT PLACED");
}

// Mutation killed: always format one omission instead of the actual two normalized tracks.
// REQ: OA-REG-019, OA-DSP-078, OA-DSP-085
#[test]
fn exhausted_compact_scene_reports_two_real_unplaced_blocks() {
    assert_exhausted_compact_scene(true, "DATA BLOCK +2 NOT PLACED");
}

fn spatial_low_altitude_batch(receipt_ns: i64, first_address: u32, count: usize) -> ReceiptBatch {
    const LOW_ADDRESS_ORIGIN: u32 = 0x00ab_c200;
    let mut events = Vec::with_capacity(count);
    for index in 0..count {
        let address = first_address + u32::try_from(index).expect("bounded address count");
        let ordinal = usize::try_from(address - LOW_ADDRESS_ORIGIN).expect("fixture address base");
        let latitude_e7 = 410_000_000
            + i32::try_from(ordinal / 8).expect("bounded fixture latitude") * 700_000
            - 5_600_000;
        let longitude_e7 =
            -869_000_000 + i32::try_from(ordinal % 8).expect("bounded fixture longitude") * 900_000;
        let callsign = format!("N{ordinal:05}");
        let line = format!(
            "v1\t{receipt_ns}\t{receipt_ns}\t{}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU1\tPOS\t{latitude_e7}\t{longitude_e7}\t100\t0\t0\t0\tCALLSIGN\t{callsign}",
            index + 1
        );
        events.push(parse_event_line(&line).expect("valid spatial synthetic position"));
    }
    ReceiptBatch {
        route_text: Default::default(),
        receipt_ns,
        source_clock_regressions: 0,
        events,
    }
}

/// The band the alert lists take under the status strip on a frame this tall (172 px at size 10),
/// and the 4 px the strip grew by when its safety rows went from 8 to 10 px (OA-DIF-030): the frames
/// below are that much taller than the radar rectangles they were tuned for.
const ALERT_BAND_AT_10_PX: u32 = 172 + 4;

fn composed_overflow_runtime(frame_height: u32) -> RegionalRuntime {
    const TRACKS: usize = 130;
    const OPEN_LIMIT: usize = 128;
    const FIRST_LOW_ADDRESS: u32 = 0x00ab_c200;

    // The attached provider still uses its real 128-entry open table and receives 129 live
    // violating reports; the profile reserves 130 rows, one more than the table holds.
    let profile = overflow_profile(TRACKS);
    let mut runtime = dimensioned_runtime(profile, *b"ZAU1", 2_400, frame_height);
    let service = crate::msaw_bridge::regional_msaw_synthetic_with_reported_open_limit_for_test(
        TRACKS,
        TRACKS,
        OPEN_LIMIT,
        OPEN_LIMIT,
        profile.surveillance.max_frames,
    )
    .expect("synthetic service has a real 128-entry open table");
    assert_eq!(
        crate::msaw_bridge::regional_msaw_row_limit(&service),
        TRACKS
    );
    assert_eq!(
        crate::msaw_bridge::regional_msaw_alert_limit(&service),
        OPEN_LIMIT
    );
    regional_attach_msaw(&mut runtime, service).expect("valid open-table limit is admitted");

    // One flight-plan track at 1 s: the only FLIGHT operation of the run.
    seed_single_track(&mut runtime, false, None);
    for scan in 5_i64..=8 {
        let batch =
            spatial_low_altitude_batch(scan * surveillance::SECOND_NS, FIRST_LOW_ADDRESS + 1, 128);
        regional_step(&mut runtime, &batch)
            .expect("128 synthetic positions complete the normal provider cycle");
    }
    let mut overflow = None;
    for scan in 9_i64..=11 {
        let batch = spatial_low_altitude_batch(
            scan * surveillance::SECOND_NS,
            FIRST_LOW_ADDRESS,
            TRACKS - 1,
        );
        overflow = Some(
            regional_step(&mut runtime, &batch)
                .expect("129 synthetic positions complete the normal provider cycle"),
        );
    }
    let overflow = overflow.expect("overflow scans produce a complete runtime frame");
    let msaw = overflow
        .surveillance
        .msaw
        .as_ref()
        .expect("actual attached MSAW provider output");
    assert!(msaw.synthetic);
    assert!(msaw.evaluation_attempted);
    assert_eq!(msaw.open.len(), OPEN_LIMIT);
    assert_eq!(msaw.open_table_refused, 1);
    assert_eq!(msaw.open_table_refused_caution, 0);
    assert_eq!(msaw.open_table_refused_warning, 1);
    let safety = overflow
        .surveillance
        .safety_stats
        .expect("actual safety presenter accounting");
    // Banner states: MSAW degraded and conflict alert degraded for development settings (this
    // runtime has no issued preset) = 2 nets, plus 4 feeds = 6 lines. Area proximity and approach
    // path, never reported, take no row and are named on the `NOT PROVIDED` line. The box fits 2
    // lines, so 1 state line is kept and 6 - 1 = 5 are hidden.
    assert_eq!(safety.nets_shown, 2);
    assert_eq!(safety.not_provided, 2);
    assert_eq!(safety.feeds_shown, 4);
    assert_eq!(safety.banner_lines, 2);
    assert_eq!(safety.banner_hidden, 5);
    let console = "C".repeat(MAX_OPERATOR_CONSOLE_BYTES);
    regional_console_overlay(&mut runtime, &console)
        .expect("the overflow notice and the full console compose into a valid frame");
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("whole composed display list text evidence");
    let console_line = "C".repeat(MAX_OPERATOR_CONSOLE_BYTES / 2);
    assert_eq!(overflow_count(&rows, &console_line), 2);
    assert_eq!(overflow_count(&rows, "MSAW +1 NOT SHOWN (1 WARNING)"), 1);
    assert!(rows.iter().any(|row| row.text == "MSAW PARTIAL"));
    assert_eq!(
        overflow_count(&rows, "FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE 10.0S"),
        1
    );
    // The lost feed outranks the net states and keeps the banner row; the 5 hidden states are
    // the other 5 of the 6 lines (see the net and feed counts above).
    assert_eq!(
        overflow_count(&rows, "+5 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN"),
        1
    );
    assert_eq!(overflow.surveillance.displayed, 130);
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        "MSAW +1 NOT SHOWN (1 WARNING)",
        oa_display::core::status_strip::StatusStripRow::MsawOverflow,
    );
    runtime
}

/// The drawn blocks of the composed scene, by the altitude and by the whole tag row: each of its 129
/// spatial tracks has the block `001` / `UNC LQ` (altitude in hundreds of feet, and the tags of an
/// unknown accuracy) under its alert tag, which 128 of them have.
fn composed_blocks_drawn(runtime: &RegionalRuntime) -> (usize, usize) {
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("composed display list text rows");
    (
        overflow_count(&rows, "001"),
        overflow_count(&rows, "UNC LQ"),
    )
}

// Mutation killed: drop an overflow row or allow it to collide with other status/map text.
// The 129 symbols are close together, so not every block has room on the review canvas: 121 of the
// 129 are drawn whole and the notice counts the other 8 as not placed. None is shortened, since a
// block without a callsign has no shorter form (OA-DSP-085).
// REQ: OA-REG-020, OA-DSP-078, OA-DSP-085
#[test]
fn simultaneous_alert_overflows_have_disjoint_text_at_review_canvas() {
    let runtime = composed_overflow_runtime(1_600 + ALERT_BAND_AT_10_PX);
    super::overflow_pixels::assert_all_text_disjoint(&runtime);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    assert_eq!(overflow_count(&rows, "DATA BLOCK +8 NOT PLACED"), 1);
    assert!(rows.iter().all(|row| !row.text.contains("DECLUTTERED")));
    assert_eq!(composed_blocks_drawn(&runtime), (121, 121));
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        "DATA BLOCK +8 NOT PLACED",
        oa_display::core::status_strip::StatusStripRow::DataBlockOmitted,
    );
    // 128 retained MSAW alerts are drawn; the 129th was refused by the open table.
    assert_eq!(overflow_count(&rows, "W"), 128);
}

// The compact canvas has room for fewer blocks, 100, and the notice counts the other 29. Each block
// not placed held the `UNC LQ` tag, so each leaves UNPLACED_MARK_LINES dashes on its symbol; the review
// canvas, where 8 are not placed, has 21 blocks' dashes fewer on the symbol layer.
// REQ: OA-REG-020, OA-DSP-078, OA-DSP-085
#[test]
fn simultaneous_alert_overflows_keep_notice_pixels_at_compact_canvas() {
    let review = composed_overflow_runtime(1_600 + ALERT_BAND_AT_10_PX);
    let runtime = composed_overflow_runtime(1_000 + ALERT_BAND_AT_10_PX);
    super::overflow_pixels::assert_all_text_disjoint(&runtime);
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    assert_eq!(overflow_count(&rows, "DATA BLOCK +29 NOT PLACED"), 1);
    assert!(rows.iter().all(|row| !row.text.contains("DECLUTTERED")));
    assert_eq!(composed_blocks_drawn(&runtime), (100, 100));
    let warnings = surveillance::surveillance_current_warnings(&runtime.surveillance).unwrap();
    assert!(warnings.iter().any(|w| w == "DATA BLOCK +29 NOT PLACED"));
    assert_eq!(
        surveillance::surveillance_symbol_layer_target_lines(&runtime.surveillance)
            - surveillance::surveillance_symbol_layer_target_lines(&review.surveillance),
        21 * oa_display::core::traffic::UNPLACED_MARK_LINES
    );
    super::overflow_pixels::assert_notice_isolated(
        &runtime,
        "DATA BLOCK +29 NOT PLACED",
        oa_display::core::status_strip::StatusStripRow::DataBlockOmitted,
    );
}
