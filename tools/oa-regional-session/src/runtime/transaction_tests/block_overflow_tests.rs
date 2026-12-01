use super::*;

// Open-alert table room above the MSAW limit, so the conflict-alert table is not the binding one.
const OPEN_ALERT_HEADROOM: usize = oa_display::core::alert_markers::MAX_ALERT_MARKERS;

fn overflow_profile(track_capacity: usize) -> RegionalRunProfile {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = track_capacity;
    profile.surveillance.max_candidate_pairs = track_capacity * (track_capacity - 1) / 2;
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
    const FROZEN: &str = "PICTURE FROZEN, NO TRACK UPDATE";
    const WHOLE_PROFILE_WIDTH: u32 = 778;
    const MAX_SAFETY_ROW: &str = "CONFLICT ALERT DEGRADED: SUPPRESSION LOG FULL, AREA 999999+, COUNT 999999+, AGE 999999+S, INH 64";
    let max_safety_bounds = oa_display::core::status_strip::regional_status_plan()
        .unwrap()
        .row(oa_display::core::status_strip::StatusStripRow::Safety(0))
        .unwrap()
        .bounds_for(MAX_SAFETY_ROW)
        .unwrap();
    // INH is bounded by the real 64-entry inhibition table; this is the longest reachable row.
    assert_eq!(MAX_SAFETY_ROW.chars().count(), 96);
    assert_eq!(max_safety_bounds.x1, WHOLE_PROFILE_WIDTH as i32);
    let mut profile = overflow_profile(2).surveillance;
    profile.frame_width = WHOLE_PROFILE_WIDTH;
    profile.frame_height = 356;
    profile.max_presentation_updates = 1;
    let required = oa_display::core::status_strip::regional_strip_minimum_width(
        oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: profile.max_tracks,
            msaw_marker_budget: None,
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
        "rendered regional strip requires width 778 px; profile width is 777"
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
    const WHOLE_PROFILE_WIDTH: u32 = 778;
    const DEGRADED: &str = "CONFLICT ALERT DEGRADED: BUDGET EXCEEDED, WHOLE, COUNT 1, AGE 0S";
    let mut profile = overflow_profile(2);
    profile.surveillance.max_ca_work_per_frame = 1;
    profile.surveillance.frame_width = WHOLE_PROFILE_WIDTH;
    profile.surveillance.frame_height = 356;
    let required = oa_display::core::status_strip::regional_strip_minimum_width(
        oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: profile.surveillance.max_tracks,
            msaw_marker_budget: None,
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
        "rendered regional strip requires width 778 px; profile width is 777"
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

// Mutation killed: derive MSAW omission only from retained rows, losing the new warning refused
// by the valid 128-entry open table. This exercises the ordinary provider and runtime presenter.
// REQ: OA-REG-011, OA-DSP-078
#[test]
fn valid_open_table_limit_discloses_one_refused_warning_and_keeps_notice_next_frame() {
    const TRACKS: usize = 129;
    const OPEN_LIMIT: usize = 128;

    let mut profile = overflow_profile(TRACKS);
    profile.surveillance.max_open_alerts = OPEN_LIMIT + OPEN_ALERT_HEADROOM;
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
    let mut profile = overflow_profile(TRACKS);
    profile.surveillance.max_open_alerts = OPEN_LIMIT + OPEN_ALERT_HEADROOM;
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
