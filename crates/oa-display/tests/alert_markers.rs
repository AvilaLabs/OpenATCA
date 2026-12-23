//! Current MSAW marker presentation and bounded refusal behavior.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::core::alert_markers::*;
use oa_display::core::status_strip::{regional_status_plan, StatusStripRow};
use oa_display::list::{list_new, DisplayError, DisplayList, ListCaps};
use oa_display::palette;
use oa_display::project::{project, projection_new, unproject, Projection};
use oa_display::raster::{frame_len, rasterize, FrameSpec};

const CENTRE: (i32, i32) = (419_786_000, -879_048_000);

// The product presents through `append_alert_markers_with_doubt` and
// `append_final_monitor_frame_with_budget`; these helpers present markers with no doubt.
fn append_alert_markers_with_budget(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
    marker_budget: usize,
) -> Result<MarkerStats, DisplayError> {
    append_alert_markers_with_budget_and_producer_refusals(
        list,
        projection,
        markers,
        marker_budget,
        ProducerRefusalCounts::default(),
    )
}

fn append_alert_markers_with_budget_and_producer_refusals(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
    marker_budget: usize,
    producer_refusals: ProducerRefusalCounts,
) -> Result<MarkerStats, DisplayError> {
    append_alert_markers_with_doubt(
        list,
        projection,
        markers,
        &vec![false; markers.len()],
        marker_budget,
        producer_refusals,
    )
}

fn append_final_monitor_frame(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[FinalMonitorMarker],
    degraded: bool,
) -> Result<MarkerStats, DisplayError> {
    append_final_monitor_frame_with_budget(list, projection, markers, degraded, MAX_ALERT_MARKERS)
}

fn projection(width: u32, top_inset: u32) -> Projection {
    projection_new(CENTRE.0, CENTRE.1, 20.0, width, 600, top_inset).unwrap()
}

fn regional_projection(width: u32) -> Projection {
    let inset = regional_status_plan().unwrap().top_inset_px();
    projection(width, inset)
}

fn marker(address: u32, state: MarkerState, lat_e7: i32, lon_e7: i32) -> AlertMarker {
    AlertMarker {
        address,
        lat_e7,
        lon_e7,
        state,
        position_known: 1,
        reserved: [0; 2],
    }
}

fn unknown_marker(address: u32, state: MarkerState) -> AlertMarker {
    AlertMarker {
        address,
        lat_e7: NO_POSITION_E7,
        lon_e7: NO_POSITION_E7,
        state,
        position_known: 0,
        reserved: [0; 2],
    }
}

fn final_marker(address: u32, severity: FinalMonitorSeverity) -> FinalMonitorMarker {
    FinalMonitorMarker {
        address,
        lat_e7: CENTRE.0,
        lon_e7: CENTRE.1,
        severity: severity as u8,
        position_known: 1,
        reserved: [0; 2],
    }
}

fn list_for(markers: usize) -> DisplayList {
    list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: markers * ALERT_CIRCLES_PER_MARKER,
        polylines: 0,
        poly_vertices: 0,
        texts: markers * ALERT_TEXTS_PER_MARKER + ALERT_HEADER_TEXTS,
        text_bytes: ALERT_HEADER_TEXT_BYTES + markers * ALERT_TEXT_BYTES_PER_MARKER,
    })
    .unwrap()
}

fn list_for_render_budget(budget: AlertRenderBudget) -> DisplayList {
    list_new(ListCaps {
        lines: budget.lines,
        rects: 0,
        circles: budget.circles,
        polylines: 0,
        poly_vertices: 0,
        texts: budget.texts,
        text_bytes: budget.text_bytes,
    })
    .unwrap()
}

fn texts(list: &DisplayList) -> Vec<String> {
    (0..list.texts.x.len())
        .map(|index| {
            let start = list.texts.start[index] as usize;
            let end = start + list.texts.len[index] as usize;
            list.text.get(start..end).unwrap().to_owned()
        })
        .collect()
}

// REQ: OA-DSP-077
#[test]
fn caution_warning_and_protection_lost_have_distinct_alert_primitives_and_header() {
    let p = regional_projection(800);
    let markers = [
        marker(1, MarkerState::Caution, CENTRE.0, CENTRE.1),
        marker(2, MarkerState::Warning, CENTRE.0, CENTRE.1),
        marker(3, MarkerState::ProtectionLost, CENTRE.0, CENTRE.1),
    ];
    let mut list = list_for(markers.len());
    let stats = append_alert_markers(&mut list, &p, &markers).unwrap();

    assert_eq!(stats.examined, 3);
    assert_eq!(stats.drawn, 3);
    assert_eq!(stats.caution, 1);
    assert_eq!(stats.warning, 1);
    assert_eq!(stats.protection_lost, 1);
    assert_eq!(stats.off_map, 0);
    assert_eq!(stats.unlocated, 0);
    assert_eq!(list.circles.r.as_slice(), &[192, 256, 192, 256, 192]);
    assert!(list
        .circles
        .colour
        .iter()
        .all(|colour| *colour == palette::ALERT));
    assert!(list.circles.layer.iter().all(|layer| *layer == 13));

    let labels = texts(&list);
    assert_eq!(labels.first().map(String::as_str), Some("C"));
    assert_eq!(labels.get(1).map(String::as_str), Some("W"));
    assert_eq!(labels.get(2).map(String::as_str), Some("L"));
    assert_eq!(
        labels.get(3).map(String::as_str),
        Some("MSAW WARNING 1 CAUTION 1 LOST 1 OFF 0 UNLOCATED 0")
    );
    let heading = regional_status_plan()
        .unwrap()
        .row(StatusStripRow::MsawHeading)
        .unwrap();
    assert_eq!(list.texts.x.get(3).copied(), Some(heading.x_px() * 16));
    assert_eq!(list.texts.y.get(3).copied(), Some(heading.y_px() * 16));
    assert_eq!(list.texts.size.get(3), Some(&heading.size()));
    assert_eq!(list.texts.layer.get(3), Some(&heading.layer()));
    let point = project(&p, CENTRE.0, CENTRE.1).unwrap();
    assert_eq!(list.texts.x.first().copied(), Some(point.0));
    assert_eq!(list.texts.y.first().copied(), Some(point.1 - 80));
}

// REQ: OA-DSP-077
#[test]
fn off_map_and_unlocated_alerts_are_counted_without_drawing_guessed_points() {
    let p = regional_projection(800);
    let markers = [
        marker(10, MarkerState::Caution, CENTRE.0, CENTRE.1),
        marker(20, MarkerState::Warning, 500_000_000, CENTRE.1),
        unknown_marker(30, MarkerState::ProtectionLost),
    ];
    let mut list = list_for(markers.len());
    let stats = append_alert_markers(&mut list, &p, &markers).unwrap();

    assert_eq!(stats.examined, 3);
    assert_eq!(stats.drawn, 1);
    assert_eq!(stats.off_map, 1);
    assert_eq!(stats.unlocated, 1);
    assert_eq!(stats.caution, 1);
    assert_eq!(stats.warning, 1);
    assert_eq!(stats.protection_lost, 1);
    assert_eq!(list.circles.x.len(), 1);
    let labels = texts(&list);
    assert_eq!(labels.len(), 2);
    assert_eq!(labels.first().map(String::as_str), Some("C"));
    assert_eq!(
        labels.get(1).map(String::as_str),
        Some("MSAW WARNING 1 CAUTION 1 LOST 1 OFF 1 UNLOCATED 1")
    );
}

// REQ: OA-DSP-077
#[test]
fn invalid_records_and_short_lists_refuse_without_mutating_the_list() {
    let p = regional_projection(800);
    let valid = marker(10, MarkerState::Caution, CENTRE.0, CENTRE.1);
    let mut list = list_for(2);

    let duplicate = [valid, valid];
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &p, &duplicate),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    let mut reserved = valid;
    reserved.reserved[1] = 1;
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &p, &[reserved]),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    let mut malformed_position = valid;
    malformed_position.lat_e7 = 900_000_001;
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &p, &[malformed_position]),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    let unknown_with_coordinates = AlertMarker {
        position_known: 0,
        ..valid
    };
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &p, &[unknown_with_coordinates]),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    let one_missing_coordinate = AlertMarker {
        position_known: 0,
        lat_e7: NO_POSITION_E7,
        lon_e7: CENTRE.1,
        ..valid
    };
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &p, &[one_missing_coordinate]),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    let mut short = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 1,
        polylines: 0,
        poly_vertices: 0,
        texts: 2,
        text_bytes: 65,
    })
    .unwrap();
    let before = short.clone();
    assert!(matches!(
        append_alert_markers(&mut short, &p, &[valid]),
        Err(DisplayError::Full {
            table: "circles",
            ..
        })
    ));
    assert_eq!(short, before);

    let mut short_texts = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 2,
        polylines: 0,
        poly_vertices: 0,
        texts: 1,
        text_bytes: 65,
    })
    .unwrap();
    let before = short_texts.clone();
    assert!(matches!(
        append_alert_markers(&mut short_texts, &p, &[valid]),
        Err(DisplayError::Full { table: "texts", .. })
    ));
    assert_eq!(short_texts, before);

    let mut short_bytes = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 2,
        polylines: 0,
        poly_vertices: 0,
        texts: 2,
        text_bytes: 64,
    })
    .unwrap();
    let before = short_bytes.clone();
    assert!(matches!(
        append_alert_markers(&mut short_bytes, &p, &[valid]),
        Err(DisplayError::Full {
            table: "text bytes",
            ..
        })
    ));
    assert_eq!(short_bytes, before);

    let too_many: Vec<_> = (1..=129)
        .map(|address| unknown_marker(address, MarkerState::Caution))
        .collect();
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &p, &too_many),
        Err(DisplayError::TooLarge { .. })
    ));
    assert_eq!(list, before);
}

// REQ: OA-DSP-077
#[test]
fn view_and_header_width_are_checked_before_writing() {
    let markers = [marker(1, MarkerState::Caution, CENTRE.0, CENTRE.1)];
    let mut list = list_for(markers.len());
    let before = list.clone();
    assert!(matches!(
        append_alert_markers(&mut list, &regional_projection(480), &markers),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    assert!(matches!(
        append_alert_markers(&mut list, &projection(800, 96), &markers),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    // The documented minimum width fits this header. Refusing it would turn the
    // stated minimum into a misleading contract.
    assert!(append_alert_markers(&mut list, &regional_projection(500), &markers).is_ok());

    let mut short_frame = list_for(markers.len());
    let mut invalid_height = regional_projection(800);
    invalid_height.height = invalid_height.top_inset;
    let before_height = short_frame.clone();
    assert!(matches!(
        append_alert_markers(&mut short_frame, &invalid_height, &markers),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(short_frame, before_height);
}

// Mutation killed: undercount the alert header width, or reject its first whole-pixel fit.
// REQ: OA-DSP-077
#[test]
fn maximum_count_header_fits_at_its_first_integer_pixel_width_only() {
    let markers: Vec<_> = (1..=MAX_ALERT_MARKERS as u32)
        .map(|address| unknown_marker(address, MarkerState::Warning))
        .collect();
    // For this exact ASCII heading, the renderer uses a 10 px advance at x=8 with
    // two pixels of right clearance: 53 characters produce a 540 px half-open bound.
    let width = 540;
    let mut exact = list_for(markers.len());
    append_alert_markers(&mut exact, &regional_projection(width), &markers).unwrap();
    assert_eq!(
        texts(&exact).last().map(String::as_str),
        Some("MSAW WARNING 128 CAUTION 0 LOST 0 OFF 0 UNLOCATED 128")
    );

    let mut one_pixel_narrower = list_for(markers.len());
    let before = one_pixel_narrower.clone();
    assert!(matches!(
        append_alert_markers(
            &mut one_pixel_narrower,
            &regional_projection(width - 1),
            &markers,
        ),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(one_pixel_narrower, before);
}

// Mutation killed: choose legacy heading placement at the exact reserved-band boundary.
// REQ: OA-DSP-077
#[test]
fn alert_heading_rows_use_the_shared_status_strip_placements() {
    let plan = regional_status_plan().unwrap();
    let msaw_row = plan.row(StatusStripRow::MsawHeading).unwrap();
    let final_row = plan.row(StatusStripRow::FinalHeading).unwrap();
    let mut msaw = list_for(0);
    append_alert_markers(&mut msaw, &regional_projection(800), &[]).unwrap();
    assert_eq!(msaw.texts.x.first().copied(), Some(msaw_row.x_px() * 16));
    assert_eq!(msaw.texts.y.first().copied(), Some(msaw_row.y_px() * 16));

    let mut final_monitor = list_for(0);
    append_final_monitor_frame(&mut final_monitor, &regional_projection(800), &[], true).unwrap();
    assert_eq!(
        final_monitor.texts.x.first().copied(),
        Some(final_row.x_px() * 16)
    );
    assert_eq!(
        final_monitor.texts.y.first().copied(),
        Some(final_row.y_px() * 16)
    );

    let mut short = list_for(0);
    let before = short.clone();
    assert!(matches!(
        append_alert_markers(&mut short, &projection(800, plan.top_inset_px() - 1), &[],),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(short, before);
}

// REQ: OA-DSP-077
#[test]
fn edge_warning_is_counted_and_rasterized_when_its_halo_is_clipped() {
    let p = regional_projection(800);
    let (lat_e7, lon_e7) = unproject(&p, 8 * 16, 300 * 16).unwrap();
    let point = project(&p, lat_e7, lon_e7).unwrap();
    assert!(point.0 >= 0 && point.0 < 16 * 16);
    assert!(point.1 >= 160 * 16 && point.1 < 600 * 16);

    let markers = [marker(1, MarkerState::Warning, lat_e7, lon_e7)];
    let mut with_warning = list_for(markers.len());
    let stats = append_alert_markers(&mut with_warning, &p, &markers).unwrap();
    assert_eq!(stats.warning, 1);
    assert_eq!(stats.drawn, 1);
    assert_eq!(stats.off_map, 0);
    assert!(texts(&with_warning)
        .last()
        .is_some_and(|header| header.contains("WARNING 1") && header.contains("OFF 0")));

    let mut without_warning = list_for(0);
    append_alert_markers(&mut without_warning, &p, &[]).unwrap();
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 800 * 4,
    };
    let mut warning_pixels = vec![0; frame_len(&spec)];
    let mut empty_pixels = vec![0; frame_len(&spec)];
    rasterize(&with_warning, &spec, &mut warning_pixels).unwrap();
    rasterize(&without_warning, &spec, &mut empty_pixels).unwrap();

    let mut changed_edge_pixels = 0usize;
    for y in (point.1 / 16 - 20).max(160)..=(point.1 / 16 + 20).min(599) {
        for x in 0..24 {
            let offset = (y as usize * spec.stride as usize) + (x as usize * 4);
            if warning_pixels.get(offset..offset + 4) != empty_pixels.get(offset..offset + 4) {
                changed_edge_pixels += 1;
            }
        }
    }
    assert!(changed_edge_pixels > 0);
}

// REQ: OA-DSP-077
#[test]
fn header_width_refusal_is_atomic_and_wider_view_preserves_the_complete_marker_layer() {
    let markers: Vec<_> = (1..=MAX_ALERT_MARKERS as u32)
        .map(|address| marker(address, MarkerState::Warning, CENTRE.0, CENTRE.1))
        .collect();
    let mut narrow_list = list_for(markers.len());
    let before = narrow_list.clone();
    assert!(matches!(
        append_alert_markers(&mut narrow_list, &regional_projection(500), &markers),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(narrow_list, before);

    let mut list = list_for(markers.len());
    let stats = append_alert_markers(&mut list, &regional_projection(800), &markers).unwrap();
    assert_eq!(stats.warning as usize, MAX_ALERT_MARKERS);
    assert_eq!(stats.drawn as usize, MAX_ALERT_MARKERS);
    assert_eq!(
        list.circles.x.len(),
        MAX_ALERT_MARKERS * ALERT_CIRCLES_PER_MARKER
    );
    assert_eq!(list.texts.x.len(), MAX_ALERT_MARKERS + ALERT_HEADER_TEXTS);
    assert!(texts(&list)
        .last()
        .is_some_and(|header| header.contains("WARNING 128") && header.ends_with("UNLOCATED 0")));
}

// Mutation killed: admit an initial final-monitor frame narrower than its real loss heading.
// REQ: OA-RWY-015
#[test]
fn renderer_budget_pins_empty_degraded_loss_heading_at_its_first_pixel_width() {
    let budget = alert_render_budget(AlertRenderKind::FinalMonitor { degraded: true }, 1).unwrap();
    assert_eq!(budget.minimum_width_px, 710);
    let mut exact = list_for_render_budget(budget);
    let exact_view = projection(budget.minimum_width_px, budget.minimum_top_inset_px);
    append_final_monitor_frame_with_budget(&mut exact, &exact_view, &[], true, 1).unwrap();
    assert!(texts(&exact)
        .last()
        .is_some_and(|heading| heading.contains("PROTECTION LOST 0")));

    let mut short = list_for_render_budget(budget);
    let before = short.clone();
    let short_view = projection(
        budget.minimum_width_px.saturating_sub(1),
        budget.minimum_top_inset_px,
    );
    assert!(matches!(
        append_final_monitor_frame_with_budget(&mut short, &short_view, &[], true, 1),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(short, before);
}

// Mutation killed: remove either edge of final-monitor view validation, or reject its exact bounds.
// REQ: OA-RWY-015
#[test]
fn final_monitor_legacy_view_accepts_exact_width_inset_and_first_map_row() {
    let plan = regional_status_plan().unwrap();
    let exact_width = projection(620, plan.top_inset_px());
    let mut exact = list_for(0);
    append_final_monitor_frame(&mut exact, &exact_width, &[], false).unwrap();
    assert!(texts(&exact)
        .last()
        .is_some_and(|heading| heading.starts_with("FINAL WARNING 0")));

    let mut narrow = list_for(0);
    let before_narrow = narrow.clone();
    let below_header_width = projection(619, plan.top_inset_px());
    assert!(matches!(
        append_final_monitor_frame(&mut narrow, &below_header_width, &[], false),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(narrow, before_narrow);

    let mut legacy_width = list_for(0);
    let before_legacy_width = legacy_width.clone();
    let below_old_minimum = projection(499, plan.top_inset_px());
    assert!(matches!(
        append_final_monitor_frame(&mut legacy_width, &below_old_minimum, &[], false),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(legacy_width, before_legacy_width);

    let mut shallow_inset = projection(800, plan.top_inset_px().saturating_sub(1));
    let mut refused_inset = list_for(0);
    let before_inset = refused_inset.clone();
    assert!(matches!(
        append_final_monitor_frame(&mut refused_inset, &shallow_inset, &[], false),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(refused_inset, before_inset);

    shallow_inset.top_inset = plan.top_inset_px();
    shallow_inset.height = plan.top_inset_px();
    let mut no_map_row = list_for(0);
    let before_no_map_row = no_map_row.clone();
    assert!(matches!(
        append_final_monitor_frame(&mut no_map_row, &shallow_inset, &[], false),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(no_map_row, before_no_map_row);

    shallow_inset.height = plan.top_inset_px() + 1;
    let mut first_map_row = list_for(0);
    append_final_monitor_frame(&mut first_map_row, &shallow_inset, &[], false).unwrap();
    assert!(texts(&first_map_row)
        .last()
        .is_some_and(|heading| heading.starts_with("FINAL WARNING 0")));
}

// Mutation killed: validate the partial heading but skip the longer overflow notice bound.
// REQ: OA-RWY-015
#[test]
fn overflow_notice_width_accepts_exact_edge_and_refuses_one_pixel_short() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 0).unwrap();
    let marker = [unknown_marker(1, MarkerState::Caution)];
    let exact_view = projection(180, budget.minimum_top_inset_px);
    let mut exact = list_for_render_budget(budget);
    let stats = append_alert_markers_with_budget(&mut exact, &exact_view, &marker, 0).unwrap();
    assert_eq!(stats.omitted, 1);
    assert!(texts(&exact).iter().any(|text| text == "MSAW PARTIAL"));
    assert!(texts(&exact).iter().any(|text| text == "MSAW +1 NOT SHOWN"));

    let mut short = list_for_render_budget(budget);
    let before = short.clone();
    let short_view = projection(179, budget.minimum_top_inset_px);
    assert!(matches!(
        append_alert_markers_with_budget(&mut short, &short_view, &marker, 0),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(short, before);
}

// Mutation killed: silently truncate over-budget alerts or omit their family-specific visible count.
// REQ: OA-RWY-015
#[test]
fn family_overflow_draws_allocated_rows_and_reports_omissions_in_reserved_strip() {
    let msaw_budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    let msaw_view = projection(
        msaw_budget.minimum_width_px,
        msaw_budget.minimum_top_inset_px,
    );
    let msaw_markers = [
        marker(1, MarkerState::Warning, CENTRE.0, CENTRE.1),
        unknown_marker(2, MarkerState::Caution),
    ];
    let mut msaw = list_for_render_budget(msaw_budget);
    let msaw_stats =
        append_alert_markers_with_budget(&mut msaw, &msaw_view, &msaw_markers, 1).unwrap();
    let msaw_text = texts(&msaw);
    assert_eq!(msaw_stats.examined, 2);
    assert_eq!(msaw_stats.drawn, 1);
    assert_eq!(msaw_stats.warning, 1);
    assert_eq!(msaw_stats.caution, 1);
    assert_eq!(msaw_stats.omitted, 1);
    assert!(msaw_text.iter().any(|text| text == "MSAW PARTIAL"));
    let overflow_index = msaw_text
        .iter()
        .position(|text| text == "MSAW +1 NOT SHOWN")
        .unwrap();
    let heading_index = msaw_text
        .iter()
        .position(|text| text == "MSAW PARTIAL")
        .unwrap();
    assert_ne!(
        msaw.texts.y.get(overflow_index),
        msaw.texts.y.get(heading_index)
    );

    let final_budget =
        alert_render_budget(AlertRenderKind::FinalMonitor { degraded: true }, 1).unwrap();
    let final_view = projection(
        final_budget.minimum_width_px,
        final_budget.minimum_top_inset_px,
    );
    let final_markers = [
        final_marker(1, FinalMonitorSeverity::Warning),
        final_marker(2, FinalMonitorSeverity::Caution),
    ];
    let mut final_list = list_for_render_budget(final_budget);
    let final_stats = append_final_monitor_frame_with_budget(
        &mut final_list,
        &final_view,
        &final_markers,
        true,
        1,
    )
    .unwrap();
    let final_text = texts(&final_list);
    assert_eq!(final_stats.drawn, 1);
    assert_eq!(final_stats.omitted, 1);
    assert_eq!(final_stats.protection_lost, 0);
    assert_eq!(final_stats.warning, 1);
    assert_eq!(final_stats.caution, 1);
    let final_heading_index = final_text
        .iter()
        .position(|text| text == "FINAL DEGRADED PROTECTION LOST PARTIAL")
        .unwrap();
    let final_overflow_index = final_text
        .iter()
        .position(|text| text == "FINAL +1 NOT SHOWN")
        .unwrap();
    assert_ne!(
        final_list.texts.y.get(final_heading_index),
        final_list.texts.y.get(final_overflow_index)
    );
}

// Mutation killed: allocate the budget by address order and leave the highest-address severity unseen.
// REQ: OA-RWY-015
#[test]
fn budget_prioritizes_warning_and_protection_lost_at_the_tail() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, MAX_ALERT_MARKERS).unwrap();
    let view = projection(budget.minimum_width_px, budget.minimum_top_inset_px);
    let visible_point = project(&view, CENTRE.0, CENTRE.1).unwrap();
    for (state, label) in [
        (MarkerState::Warning, "W"),
        (MarkerState::ProtectionLost, "L"),
    ] {
        let mut markers: Vec<_> = (1..=u32::try_from(MAX_ALERT_MARKERS + 1).unwrap())
            .map(|address| marker(address, MarkerState::Caution, CENTRE.0, CENTRE.1))
            .collect();
        *markers.last_mut().unwrap() = marker(
            u32::try_from(MAX_ALERT_MARKERS + 1).unwrap(),
            state,
            CENTRE.0,
            CENTRE.1,
        );
        let mut list = list_for_render_budget(budget);
        let stats = append_alert_markers_with_budget(&mut list, &view, &markers, MAX_ALERT_MARKERS)
            .unwrap();
        assert_eq!(
            stats.examined,
            u64::try_from(MAX_ALERT_MARKERS + 1).unwrap()
        );
        assert_eq!(stats.drawn, u64::try_from(MAX_ALERT_MARKERS).unwrap());
        assert_eq!(stats.caution, u64::try_from(MAX_ALERT_MARKERS).unwrap());
        assert_eq!(stats.omitted, 1);
        assert_eq!(stats.warning, u64::from(state == MarkerState::Warning));
        assert_eq!(
            stats.protection_lost,
            u64::from(state == MarkerState::ProtectionLost)
        );
        let rendered = texts(&list);
        let label_index = rendered.iter().position(|text| text == label).unwrap();
        assert_eq!(
            list.texts.x.get(label_index).copied(),
            Some(visible_point.0)
        );
        assert_eq!(
            list.texts.y.get(label_index).copied(),
            Some(visible_point.1 - 80)
        );
        assert!(rendered.iter().any(|text| text == "MSAW +1 NOT SHOWN"));
        assert_eq!(
            list.circles.x.len(),
            MAX_ALERT_MARKERS - 1 + ALERT_CIRCLES_PER_MARKER
        );
    }

    // Mutation killed: classify exact capacity as overflow and reorder the tail warning.
    let mut exact_markers: Vec<_> = (1..=u32::try_from(MAX_ALERT_MARKERS).unwrap())
        .map(|address| marker(address, MarkerState::Caution, CENTRE.0, CENTRE.1))
        .collect();
    *exact_markers.last_mut().unwrap() = marker(
        u32::try_from(MAX_ALERT_MARKERS).unwrap(),
        MarkerState::Warning,
        CENTRE.0,
        CENTRE.1,
    );
    let mut exact_list = list_for_render_budget(budget);
    let exact_stats =
        append_alert_markers_with_budget(&mut exact_list, &view, &exact_markers, MAX_ALERT_MARKERS)
            .unwrap();
    let exact_text = texts(&exact_list);
    let first_marker = exact_text
        .iter()
        .position(|text| text == "C" || text == "W")
        .unwrap();
    let last_marker = exact_text
        .iter()
        .rposition(|text| text == "C" || text == "W")
        .unwrap();
    assert_eq!(exact_stats.drawn, u64::try_from(MAX_ALERT_MARKERS).unwrap());
    assert_eq!(exact_stats.omitted, 0);
    assert_eq!(exact_text[first_marker], "C");
    assert_eq!(exact_text[last_marker], "W");
    assert_eq!(
        exact_list.texts.x.get(last_marker).copied(),
        Some(visible_point.0)
    );
    assert_eq!(
        exact_list.texts.y.get(last_marker).copied(),
        Some(visible_point.1 - 80)
    );

    let mut markers: Vec<_> = (1..=u32::try_from(MAX_ALERT_MARKERS + 2).unwrap())
        .map(|address| marker(address, MarkerState::Caution, CENTRE.0, CENTRE.1))
        .collect();
    let warning_address = u32::try_from(MAX_ALERT_MARKERS + 1).unwrap();
    let lost_address = warning_address + 1;
    let warning_index = usize::try_from(warning_address - 1).unwrap();
    let lost_index = usize::try_from(lost_address - 1).unwrap();
    *markers.get_mut(warning_index).unwrap() =
        marker(warning_address, MarkerState::Warning, CENTRE.0, CENTRE.1);
    *markers.get_mut(lost_index).unwrap() = marker(
        lost_address,
        MarkerState::ProtectionLost,
        CENTRE.0,
        CENTRE.1,
    );
    let mut list = list_for_render_budget(budget);
    let stats =
        append_alert_markers_with_budget(&mut list, &view, &markers, MAX_ALERT_MARKERS).unwrap();
    let rendered = texts(&list);
    let warning = rendered.iter().position(|text| text == "W").unwrap();
    let lost = rendered.iter().position(|text| text == "L").unwrap();
    assert!(warning < lost);
    assert_eq!(stats.drawn, u64::try_from(MAX_ALERT_MARKERS).unwrap());
    assert_eq!(stats.omitted, 2);
    assert_eq!(stats.caution, u64::try_from(MAX_ALERT_MARKERS).unwrap());
    assert_eq!(
        list.circles.x.len(),
        MAX_ALERT_MARKERS - 2 + 2 * ALERT_CIRCLES_PER_MARKER
    );
}

// Mutation killed: let an unlocated or off-map low address consume the sole drawable slot.
// REQ: OA-RWY-015
#[test]
fn budget_selects_drawable_warning_before_unlocated_or_off_map_warning() {
    for marker_budget in [1, 2] {
        let budget = alert_render_budget(AlertRenderKind::Msaw, marker_budget).unwrap();
        let view = projection(800, budget.minimum_top_inset_px);
        for low in [
            unknown_marker(1, MarkerState::Warning),
            marker(1, MarkerState::Warning, -899_000_000, CENTRE.1),
        ] {
            let markers = [low, marker(2, MarkerState::Warning, CENTRE.0, CENTRE.1)];
            let mut list = list_for_render_budget(budget);
            let stats = append_alert_markers_with_budget(&mut list, &view, &markers, marker_budget)
                .unwrap();
            assert_eq!(stats.examined, 2);
            assert_eq!(stats.drawn, 1);
            assert_eq!(stats.warning, 2);
            assert_eq!(stats.omitted, 1);
            assert_eq!(stats.unlocated, u64::from(low.position_known == 0));
            assert_eq!(stats.off_map, u64::from(low.position_known == 1));
            let label = texts(&list).iter().position(|text| text == "W").unwrap();
            assert_eq!(list.texts.x.get(label).copied(), Some(6_400));
            assert_eq!(list.texts.y.get(label).copied(), Some(6_992));
            assert_eq!(list.circles.x.len(), ALERT_CIRCLES_PER_MARKER);
            assert!(texts(&list).iter().any(|text| text == "MSAW +1 NOT SHOWN"));
        }
    }

    for marker_budget in [1, 2] {
        let final_budget = alert_render_budget(
            AlertRenderKind::FinalMonitor { degraded: false },
            marker_budget,
        )
        .unwrap();
        let final_view = projection(800, final_budget.minimum_top_inset_px);
        for (lat_e7, lon_e7, position_known, expected_unlocated, expected_off_map) in [
            (NO_POSITION_E7, NO_POSITION_E7, 0, 1, 0),
            (-899_000_000, CENTRE.1, 1, 0, 1),
        ] {
            let markers = [
                FinalMonitorMarker {
                    address: 1,
                    lat_e7,
                    lon_e7,
                    severity: FinalMonitorSeverity::Warning as u8,
                    position_known,
                    reserved: [0; 2],
                },
                final_marker(2, FinalMonitorSeverity::Warning),
            ];
            let mut list = list_for_render_budget(final_budget);
            let stats = append_final_monitor_frame_with_budget(
                &mut list,
                &final_view,
                &markers,
                false,
                marker_budget,
            )
            .unwrap();
            assert_eq!(stats.drawn, 1);
            assert_eq!(stats.warning, 2);
            assert_eq!(stats.omitted, 1);
            assert_eq!(stats.unlocated, expected_unlocated);
            assert_eq!(stats.off_map, expected_off_map);
            let label = texts(&list).iter().position(|text| text == "W").unwrap();
            assert_eq!(list.texts.x.get(label).copied(), Some(6_400));
            assert_eq!(list.texts.y.get(label).copied(), Some(6_992));
            assert_eq!(list.circles.x.len(), ALERT_CIRCLES_PER_MARKER);
            assert!(texts(&list).iter().any(|text| text == "FINAL +1 NOT SHOWN"));
        }
    }
}

// Mutation killed: infer protection loss only from degraded mode or only from drawn rows.
// REQ: OA-RWY-015
#[test]
fn overflow_heading_preserves_actual_loss_from_omitted_rows_without_false_loss() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    let view = projection(budget.minimum_width_px, budget.minimum_top_inset_px);
    let markers = [
        marker(1, MarkerState::Warning, CENTRE.0, CENTRE.1),
        unknown_marker(2, MarkerState::ProtectionLost),
    ];
    let mut msaw = list_for_render_budget(budget);
    let stats = append_alert_markers_with_budget(&mut msaw, &view, &markers, 1).unwrap();
    let rendered = texts(&msaw);
    assert_eq!(stats.examined, 2);
    assert_eq!(stats.warning, 1);
    assert_eq!(stats.protection_lost, 1);
    assert_eq!(stats.drawn, 1);
    assert_eq!(stats.omitted, 1);
    assert!(rendered
        .iter()
        .any(|text| text == "MSAW PROTECTION LOST PARTIAL"));
    assert!(rendered.iter().any(|text| text == "MSAW +1 NOT SHOWN"));

    let final_budget =
        alert_render_budget(AlertRenderKind::FinalMonitor { degraded: false }, 1).unwrap();
    let final_view = projection(
        final_budget.minimum_width_px,
        final_budget.minimum_top_inset_px,
    );
    let loss_tail = [
        final_marker(1, FinalMonitorSeverity::Warning),
        final_marker(2, FinalMonitorSeverity::ProtectionLost),
    ];
    let mut final_loss = list_for_render_budget(final_budget);
    let loss_stats =
        append_final_monitor_frame_with_budget(&mut final_loss, &final_view, &loss_tail, false, 1)
            .unwrap();
    let loss_text = texts(&final_loss);
    assert_eq!(loss_stats.protection_lost, 1);
    assert_eq!(loss_stats.omitted, 1);
    assert!(loss_text
        .iter()
        .any(|text| text == "FINAL PROTECTION LOST PARTIAL"));
    assert!(loss_text.iter().any(|text| text == "FINAL +1 NOT SHOWN"));

    let no_loss = [
        final_marker(1, FinalMonitorSeverity::Warning),
        final_marker(2, FinalMonitorSeverity::Caution),
    ];
    let mut final_clear = list_for_render_budget(final_budget);
    let clear_stats =
        append_final_monitor_frame_with_budget(&mut final_clear, &final_view, &no_loss, false, 1)
            .unwrap();
    let clear_text = texts(&final_clear);
    assert_eq!(clear_stats.protection_lost, 0);
    assert_eq!(clear_stats.omitted, 1);
    assert!(clear_text.iter().any(|text| text == "FINAL PARTIAL"));
    assert!(clear_text
        .iter()
        .all(|text| !text.contains("PROTECTION LOST")));
    assert!(clear_text.iter().any(|text| text == "FINAL +1 NOT SHOWN"));
}

// Mutation killed: keep the 128-row projection scratch limit as an input cap on budgeted APIs.
// REQ: OA-RWY-015
#[test]
fn budgeted_presenters_validate_and_count_the_129th_input_without_drawing_it() {
    let input_count = MAX_ALERT_MARKERS + 1;
    let msaw_budget = alert_render_budget(AlertRenderKind::Msaw, MAX_ALERT_MARKERS).unwrap();
    let msaw_view = projection(
        msaw_budget.minimum_width_px,
        msaw_budget.minimum_top_inset_px,
    );
    let msaw_markers: Vec<_> = (1..=u32::try_from(input_count).unwrap())
        .map(|address| marker(address, MarkerState::Warning, CENTRE.0, CENTRE.1))
        .collect();
    let msaw_original = msaw_markers.clone();
    let mut msaw = list_for_render_budget(msaw_budget);
    let msaw_stats =
        append_alert_markers_with_budget(&mut msaw, &msaw_view, &msaw_markers, MAX_ALERT_MARKERS)
            .unwrap();
    assert_eq!(msaw_stats.examined, u64::try_from(input_count).unwrap());
    assert_eq!(msaw_stats.warning, u64::try_from(input_count).unwrap());
    assert_eq!(msaw_stats.drawn, u64::try_from(MAX_ALERT_MARKERS).unwrap());
    assert_eq!(msaw_stats.omitted, 1);
    assert_eq!(
        msaw.circles.x.len(),
        MAX_ALERT_MARKERS * ALERT_CIRCLES_PER_MARKER
    );
    assert_eq!(msaw_markers, msaw_original);
    assert!(texts(&msaw).iter().any(|text| text == "MSAW +1 NOT SHOWN"));

    let final_budget = alert_render_budget(
        AlertRenderKind::FinalMonitor { degraded: true },
        MAX_ALERT_MARKERS,
    )
    .unwrap();
    let final_view = projection(
        final_budget.minimum_width_px,
        final_budget.minimum_top_inset_px,
    );
    let final_markers: Vec<_> = (1..=u32::try_from(input_count).unwrap())
        .map(|address| final_marker(address, FinalMonitorSeverity::ProtectionLost))
        .collect();
    let mut final_list = list_for_render_budget(final_budget);
    let final_stats = append_final_monitor_frame_with_budget(
        &mut final_list,
        &final_view,
        &final_markers,
        true,
        MAX_ALERT_MARKERS,
    )
    .unwrap();
    assert_eq!(final_stats.examined, u64::try_from(input_count).unwrap());
    assert_eq!(
        final_stats.protection_lost,
        u64::try_from(input_count).unwrap()
    );
    assert_eq!(final_stats.drawn, u64::try_from(MAX_ALERT_MARKERS).unwrap());
    assert_eq!(final_stats.omitted, 1);
    assert_eq!(
        final_list.circles.x.len(),
        MAX_ALERT_MARKERS * ALERT_CIRCLES_PER_MARKER
    );
    assert!(texts(&final_list)
        .iter()
        .any(|text| text == "FINAL +1 NOT SHOWN"));
    assert!(texts(&final_list)
        .iter()
        .any(|text| text.contains("PROTECTION LOST PARTIAL")));
}

// Mutation killed: stop validating producer rows as soon as the fixed drawing prefix is full.
// REQ: OA-RWY-015
#[test]
fn budgeted_presenters_refuse_invalid_tail_records_before_mutating_the_list() {
    let input_count = MAX_ALERT_MARKERS + 1;
    let budget = alert_render_budget(AlertRenderKind::Msaw, MAX_ALERT_MARKERS).unwrap();
    let view = projection(budget.minimum_width_px, budget.minimum_top_inset_px);
    let mut markers: Vec<_> = (1..=u32::try_from(input_count).unwrap())
        .map(|address| unknown_marker(address, MarkerState::Warning))
        .collect();
    let tail = markers.last_mut().unwrap();
    tail.address = 0;
    let mut list = list_for_render_budget(budget);
    let before = list.clone();
    assert!(matches!(
        append_alert_markers_with_budget(&mut list, &view, &markers, MAX_ALERT_MARKERS),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(list, before);

    let mut invalid_coordinate_tail: Vec<_> = (1..=u32::try_from(input_count).unwrap())
        .map(|address| marker(address, MarkerState::Warning, 0, 0))
        .collect();
    let tail = invalid_coordinate_tail.last_mut().unwrap();
    tail.lat_e7 = 900_000_001;
    let mut coordinate_list = list_for_render_budget(budget);
    let before_coordinate = coordinate_list.clone();
    assert!(matches!(
        append_alert_markers_with_budget(
            &mut coordinate_list,
            &view,
            &invalid_coordinate_tail,
            MAX_ALERT_MARKERS,
        ),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(coordinate_list, before_coordinate);

    let final_budget = alert_render_budget(
        AlertRenderKind::FinalMonitor { degraded: true },
        MAX_ALERT_MARKERS,
    )
    .unwrap();
    let final_view = projection(
        final_budget.minimum_width_px,
        final_budget.minimum_top_inset_px,
    );
    let mut final_markers: Vec<_> = (1..=u32::try_from(input_count).unwrap())
        .map(|address| final_marker(address, FinalMonitorSeverity::Warning))
        .collect();
    final_markers.last_mut().unwrap().severity = u8::MAX;
    let mut final_list = list_for_render_budget(final_budget);
    let before_final = final_list.clone();
    assert!(matches!(
        append_final_monitor_frame_with_budget(
            &mut final_list,
            &final_view,
            &final_markers,
            true,
            MAX_ALERT_MARKERS,
        ),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(final_list, before_final);
}

// REQ: OA-RWY-015
#[test]
fn final_monitor_protection_lost_is_typed_counted_and_rasterized_at_the_edge() {
    let p = regional_projection(800);
    let (lat_e7, lon_e7) = unproject(&p, 8 * 16, 300 * 16).unwrap();
    let point = project(&p, lat_e7, lon_e7).unwrap();
    let lost = [FinalMonitorMarker {
        address: 7,
        lat_e7,
        lon_e7,
        severity: FinalMonitorSeverity::ProtectionLost as u8,
        position_known: 1,
        reserved: [0; 2],
    }];
    let mut with_lost = list_for(lost.len());
    let stats = append_final_monitor_frame(&mut with_lost, &p, &lost, false).unwrap();
    assert_eq!(stats.protection_lost, 1);
    assert_eq!(stats.drawn, 1);
    assert_eq!(stats.off_map, 0);
    let rendered_text = texts(&with_lost);
    assert_eq!(rendered_text.first().map(String::as_str), Some("L"));
    assert!(rendered_text
        .last()
        .is_some_and(|header| header.contains("PROTECTION LOST 1")));

    let mut without_lost = list_for(0);
    append_final_monitor_frame(&mut without_lost, &p, &[], false).unwrap();
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 800 * 4,
    };
    let mut lost_pixels = vec![0; frame_len(&spec)];
    let mut clear_pixels = vec![0; frame_len(&spec)];
    rasterize(&with_lost, &spec, &mut lost_pixels).unwrap();
    rasterize(&without_lost, &spec, &mut clear_pixels).unwrap();
    let mut changed_edge_pixels = 0usize;
    for y in (point.1 / 16 - 20).max(160)..=(point.1 / 16 + 20).min(599) {
        for x in 0..24 {
            let offset = (y as usize * spec.stride as usize) + (x as usize * 4);
            if lost_pixels.get(offset..offset + 4) != clear_pixels.get(offset..offset + 4) {
                changed_edge_pixels += 1;
            }
        }
    }
    assert!(changed_edge_pixels > 0);
}

// REQ: OA-RWY-015
#[test]
fn final_monitor_invalid_packets_and_capacity_refuse_atomically() {
    let p = regional_projection(800);
    let valid = final_marker(1, FinalMonitorSeverity::Warning);
    let mut list = list_for(2);
    for invalid in [
        FinalMonitorMarker {
            severity: u8::MAX,
            ..valid
        },
        FinalMonitorMarker {
            reserved: [1, 0],
            ..valid
        },
        FinalMonitorMarker {
            lat_e7: 900_000_001,
            ..valid
        },
        FinalMonitorMarker {
            position_known: 0,
            ..valid
        },
        FinalMonitorMarker {
            position_known: 0,
            lat_e7: NO_POSITION_E7,
            lon_e7: CENTRE.1,
            ..valid
        },
    ] {
        let before = list.clone();
        assert!(matches!(
            append_final_monitor_frame(&mut list, &p, &[invalid], false),
            Err(DisplayError::BadView(_))
        ));
        assert_eq!(list, before);
    }

    let mut short = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 1,
        polylines: 0,
        poly_vertices: 0,
        texts: 2,
        text_bytes: 128,
    })
    .unwrap();
    let before = short.clone();
    assert!(matches!(
        append_final_monitor_frame(&mut short, &p, &[valid], false),
        Err(DisplayError::Full {
            table: "circles",
            ..
        })
    ));
    assert_eq!(short, before);
}

fn callsign(name: &str) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..name.len()].copy_from_slice(name.as_bytes());
    out
}

/// Pixels of a list on an 800x600 frame.
fn pixels(list: &DisplayList) -> Vec<u8> {
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 800 * 4,
    };
    let mut out = vec![0; frame_len(&spec)];
    rasterize(list, &spec, &mut out).unwrap();
    out
}

/// The bounding box (x0, y0, x1, y1, inclusive) of the pixels in the map area below the status
/// strip that differ from `blank`, and how many differ.
fn changed_box(inked: &[u8], blank: &[u8], inset: u32) -> ((u32, u32, u32, u32), usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    let mut count = 0;
    for y in inset..600 {
        for x in 0..800u32 {
            let at = (y as usize * 800 + x as usize) * 4;
            if inked[at..at + 4] != blank[at..at + 4] {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                count += 1;
            }
        }
    }
    ((x0, y0, x1, y1), count)
}

// Mutation killed: change the footprint of a doubted marker, draw doubt on the wrong ring, leave
// a doubted marker looking like a plain one, or let the doubt reach another marker.
// REQ: OA-DSP-090
#[test]
fn a_doubted_marker_has_a_dashed_outer_ring_and_the_same_pixel_bounds() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    // One marker per state at the view centre: caution (ring 12 px), warning and protection loss
    // (rings 16 and 12 px), plain and with doubt.
    let view = projection(800, budget.minimum_top_inset_px);
    let blank = {
        let mut list = list_for_render_budget(budget);
        append_alert_markers_with_doubt(
            &mut list,
            &view,
            &[],
            &[],
            1,
            ProducerRefusalCounts::default(),
        )
        .unwrap();
        pixels(&list)
    };
    for (state, outer_radius, circles_plain) in [
        (MarkerState::Caution, 12, 1),
        (MarkerState::Warning, 16, 2),
        (MarkerState::ProtectionLost, 16, 2),
    ] {
        let draw = |doubt: bool| {
            let mut list = list_for_render_budget(budget);
            let markers = [marker(0xAB12, state, CENTRE.0, CENTRE.1)];
            let stats = append_alert_markers_with_doubt(
                &mut list,
                &view,
                &markers,
                &[doubt],
                1,
                ProducerRefusalCounts::default(),
            )
            .unwrap();
            assert_eq!(stats.drawn, 1);
            list
        };
        let (plain, doubted) = (draw(false), draw(true));
        // Plain: circles only. Doubted: the outer ring is 12 dashes (lines) and only the outer
        // ring, so one circle fewer; the heading and the letter are the same text.
        assert_eq!(plain.circles.x.len(), circles_plain);
        assert!(plain.lines.x0.is_empty());
        assert_eq!(doubted.circles.x.len(), circles_plain - 1);
        assert_eq!(doubted.lines.x0.len(), 12);
        assert_eq!(texts(&plain), texts(&doubted));
        // Dash `i` runs from the point at angle 30 i degrees to the point 15 degrees on, measured
        // from the horizontal on the ring of the outer radius (in sixteenths of a pixel): each end
        // is the centre plus radius times (cos, sin) of its angle, to within 2 sixteenths (the
        // 1/1024 table and the integer division).
        let centre = project(&view, CENTRE.0, CENTRE.1).unwrap();
        let radius = f64::from(outer_radius * 16);
        for index in 0..12 {
            for (end, (x, y)) in [
                (doubted.lines.x0[index], doubted.lines.y0[index]),
                (doubted.lines.x1[index], doubted.lines.y1[index]),
            ]
            .into_iter()
            .enumerate()
            {
                let angle = (30.0 * index as f64 + 15.0 * end as f64).to_radians();
                let (want_x, want_y) = (
                    f64::from(centre.0) + radius * angle.cos(),
                    f64::from(centre.1) + radius * angle.sin(),
                );
                assert!(
                    (f64::from(x) - want_x).abs() <= 2.0 && (f64::from(y) - want_y).abs() <= 2.0,
                    "dash {index} end {end} is at {x},{y}, want {want_x},{want_y}"
                );
            }
        }
        // The pixels differ (a dash is not a solid ring) and have the same bounding box.
        let (plain_pixels, doubted_pixels) = (pixels(&plain), pixels(&doubted));
        let (plain_box, plain_count) =
            changed_box(&plain_pixels, &blank, budget.minimum_top_inset_px);
        let (doubted_box, doubted_count) =
            changed_box(&doubted_pixels, &blank, budget.minimum_top_inset_px);
        assert_eq!(plain_box, doubted_box, "{state:?} footprint");
        assert_ne!(plain_pixels, doubted_pixels, "{state:?} looks different");
        assert!(
            doubted_count < plain_count,
            "{state:?}: gaps leave fewer pixels"
        );
        // The box is the outer ring: centre +/- radius (the letter lies inside it).
        let (cx, cy) = (centre.0 / 16, centre.1 / 16);
        assert_eq!(plain_box.0 as i32, cx - outer_radius);
        assert_eq!(plain_box.2 as i32, cx + outer_radius);
        assert_eq!(plain_box.1 as i32, cy - outer_radius);
        assert_eq!(plain_box.3 as i32, cy + outer_radius);
    }
}

// Mutation killed: let the doubt of one marker move to another when severity selection reorders
// them, or draw a dashed ring for a marker without doubt.
// REQ: OA-DSP-090
#[test]
fn doubt_travels_with_its_marker_when_severity_selection_reorders() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 2).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    // Three markers, room for two. The warning (doubted) moves to the front, the first caution
    // (plain) moves back one place, and the second caution (doubted) is the one not shown. The
    // dashes belong to the warning alone: 12 lines and 1 circle for its inner ring, plus 1
    // circle for the caution.
    let markers = [
        marker(1, MarkerState::Caution, CENTRE.0, CENTRE.1),
        marker(2, MarkerState::Caution, CENTRE.0, CENTRE.1),
        marker(3, MarkerState::Warning, CENTRE.0, CENTRE.1),
    ];
    let mut list = list_for_render_budget(budget);
    let stats = append_alert_markers_with_doubt(
        &mut list,
        &view,
        &markers,
        &[false, true, true],
        2,
        ProducerRefusalCounts::default(),
    )
    .unwrap();
    assert_eq!((stats.drawn, stats.omitted), (2, 1));
    assert_eq!(list.lines.x0.len(), 12);
    assert_eq!(list.circles.x.len(), 2);
    // The inner ring of the warning (12 px) and the plain caution (12 px).
    assert!(list.circles.r.iter().all(|radius| *radius == 12 * 16));
    assert_eq!(
        texts(&list)
            .into_iter()
            .filter(|text| !text.starts_with("MSAW"))
            .collect::<Vec<_>>(),
        ["W", "C"]
    );
}

// Mutation killed: accept doubts that do not line up with the markers.
// REQ: OA-DSP-090
#[test]
fn doubts_that_do_not_parallel_the_markers_are_refused_without_drawing() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 2).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    let markers = [
        marker(1, MarkerState::Caution, CENTRE.0, CENTRE.1),
        marker(2, MarkerState::Caution, CENTRE.0, CENTRE.1),
    ];
    for count in [0, 1, 3] {
        let doubts = vec![true; count];
        let mut list = list_for_render_budget(budget);
        let before = list.clone();
        assert!(matches!(
            append_alert_markers_with_doubt(
                &mut list,
                &view,
                &markers,
                &doubts,
                2,
                ProducerRefusalCounts::default(),
            ),
            Err(DisplayError::BadView(_))
        ));
        assert_eq!(list, before);
    }
}

// Mutation killed: report an on-map position as off the map, or the reverse.
// REQ: OA-DSP-095
#[test]
fn marker_on_map_agrees_with_the_off_map_count() {
    let view = regional_projection(800);
    assert!(marker_on_map(&view, CENTRE.0, CENTRE.1));
    // Far south of the 20 NM view: projects, but off the map area.
    assert!(!marker_on_map(&view, -899_000_000, CENTRE.1));
    // A position beyond the coordinate range does not project.
    assert!(!marker_on_map(&view, i32::MAX, i32::MAX));
    let budget = alert_render_budget(AlertRenderKind::Msaw, 2).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    for (lat, lon) in [(CENTRE.0, CENTRE.1), (-899_000_000, CENTRE.1)] {
        let mut list = list_for_render_budget(budget);
        let stats = append_alert_markers_with_budget(
            &mut list,
            &view,
            &[marker(1, MarkerState::Warning, lat, lon)],
            2,
        )
        .unwrap();
        assert_eq!(stats.off_map == 0, marker_on_map(&view, lat, lon));
    }
}

// Mutation killed: take the callsign when it holds anything but letters and digits.
// REQ: OA-DSP-090
#[test]
fn a_callsign_that_is_not_plain_text_falls_back_to_the_address() {
    // Expected: letters and digits are kept, anything else is not shown as a name.
    let name = |bytes: [u8; 8], address| {
        let label = identity_label(&bytes, address);
        oa_display::text::text_str(&label).to_owned()
    };
    assert_eq!(name(callsign("N123AB"), 0x1234), "N123AB");
    assert_eq!(name(callsign("ABCDEFGH"), 0x1234), "ABCDEFGH");
    assert_eq!(name([0; 8], 0x1234), "001234");
    assert_eq!(name(callsign("AB CD"), 0x1234), "001234");
    assert_eq!(name([0, b'A', 0, 0, 0, 0, 0, 0], 0xFF_FFFF), "FFFFFF");
    assert_eq!(name(callsign("-"), 0), "000000");
    // Digits above 9 are letters (10 is A, and 9 stays a digit), and a seventh or eighth digit is
    // kept, but only when it is not a leading zero.
    assert_eq!(name([0; 8], 0x9A), "00009A");
    assert_eq!(name([0; 8], 0x01AB_CDEF), "1ABCDEF");
    assert_eq!(name([0; 8], 0x1000_0000), "10000000");
    assert_eq!(name([0; 8], 0x0100_0000), "1000000");
    assert_eq!(name([0; 8], 0x00FF_FFFF), "FFFFFF");
}

// Mutation killed: drop the producer's refused alerts when markers are drawn with doubts.
// REQ: OA-DSP-090
#[test]
fn producer_refusals_reach_the_heading_when_markers_carry_doubt() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    let mut list = list_for_render_budget(budget);
    let stats = append_alert_markers_with_doubt(
        &mut list,
        &view,
        &[marker(1, MarkerState::Caution, CENTRE.0, CENTRE.1)],
        &[true],
        1,
        ProducerRefusalCounts {
            caution: 2,
            warning: 1,
        },
    )
    .unwrap();
    // Three alerts the producer could not retain are omitted, one of them a warning.
    assert_eq!(stats.omitted, 3);
    assert!(texts(&list)
        .iter()
        .any(|text| text == "MSAW +3 NOT SHOWN (1 WARNING)"));
}

// Mutation killed: delete `graded: producer_refusals` from the doubt-aware producer input.
// REQ: OA-DSP-090
#[test]
fn graded_producer_refusals_alone_reach_stats_and_overflow_text_with_doubt() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    let mut list = list_for_render_budget(budget);
    let stats = append_alert_markers_with_doubt(
        &mut list,
        &view,
        &[],
        &[],
        1,
        ProducerRefusalCounts {
            caution: 2,
            warning: 3,
        },
    )
    .unwrap();
    assert_eq!(stats.examined, 0);
    assert_eq!(stats.drawn, 0);
    assert_eq!(stats.caution, 0);
    assert_eq!(stats.warning, 0);
    assert_eq!(stats.protection_lost, 0);
    assert_eq!(stats.omitted, 5);
    assert!(texts(&list)
        .iter()
        .any(|text| text == "MSAW +5 NOT SHOWN (3 WARNING)"));
}

// Mutation killed: delete `graded: producer_refusals` from the doubt-aware producer input.
// REQ: OA-DSP-090
#[test]
fn producer_refusals_add_to_the_omitted_total_beside_drawn_doubted_markers() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 2).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    let mut list = list_for_render_budget(budget);
    let markers = [
        marker(1, MarkerState::Warning, CENTRE.0, CENTRE.1),
        marker(2, MarkerState::Caution, CENTRE.0, CENTRE.1),
    ];
    let stats = append_alert_markers_with_doubt(
        &mut list,
        &view,
        &markers,
        &[true, false],
        2,
        ProducerRefusalCounts {
            caution: 4,
            warning: 2,
        },
    )
    .unwrap();
    assert_eq!(stats.examined, 2);
    assert_eq!(stats.drawn, 2);
    assert_eq!(stats.warning, 1);
    assert_eq!(stats.caution, 1);
    assert_eq!(stats.omitted, 6);
    assert!(texts(&list)
        .iter()
        .any(|text| text == "MSAW +6 NOT SHOWN (2 WARNING)"));
}

// Mutation killed: wrap producer refusal counts instead of refusing a sum past u64.
// REQ: OA-DSP-090
#[test]
fn producer_refusal_counts_that_overflow_u64_are_refused_with_doubt() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    let mut list = list_for_render_budget(budget);
    let error = append_alert_markers_with_doubt(
        &mut list,
        &view,
        &[],
        &[],
        1,
        ProducerRefusalCounts {
            caution: u64::MAX,
            warning: 1,
        },
    )
    .unwrap_err();
    assert!(matches!(
        error,
        DisplayError::TooLarge {
            what: "producer refusal count",
            limit,
            ..
        } if limit == u128::from(u64::MAX)
    ));
    assert!(texts(&list).is_empty());
}

// Mutation killed: treat an off-map alert as a partial heading that replaces the counts.
// REQ: OA-DSP-093
#[test]
fn an_off_map_alert_keeps_the_warning_and_caution_counts_in_the_heading() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 2).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    // One warning is far south of the view (off the map) and one caution is at the centre.
    // Counts: both rows are counted whether or not they are drawn: WARNING 1, CAUTION 1.
    let markers = [
        marker(1, MarkerState::Warning, -899_000_000, CENTRE.1),
        marker(2, MarkerState::Caution, CENTRE.0, CENTRE.1),
    ];
    let mut list = list_for_render_budget(budget);
    let stats = append_alert_markers_with_budget(&mut list, &view, &markers, 2).unwrap();
    assert_eq!((stats.warning, stats.caution, stats.off_map), (1, 1, 1));
    assert_eq!(stats.omitted, 1, "the off-map row is not drawn");
    let rows = texts(&list);
    assert!(rows
        .iter()
        .any(|text| text == "MSAW WARNING 1 CAUTION 1 LOST 0 OFF 1 UNLOCATED 0"));
    assert!(rows.iter().all(|text| !text.contains("PARTIAL")));
    // The off-map row is still said not to be shown.
    assert!(rows.iter().any(|text| text == "MSAW +1 NOT SHOWN"));
}

// Mutation killed: stop an unlocated or budget-omitted row from making the heading partial.
// REQ: OA-DSP-093
#[test]
fn a_row_lost_for_another_reason_still_makes_the_heading_partial() {
    let budget = alert_render_budget(AlertRenderKind::Msaw, 1).unwrap();
    let view = projection(800, budget.minimum_top_inset_px);
    let heading = |markers: &[AlertMarker]| {
        let mut list = list_for_render_budget(budget);
        let stats = append_alert_markers_with_budget(&mut list, &view, markers, 1).unwrap();
        let heading = texts(&list)
            .into_iter()
            .find(|text| text.starts_with("MSAW") && !text.contains("NOT SHOWN"))
            .unwrap();
        (heading, stats)
    };
    // No position at all: the row cannot be placed, so the heading is partial (no off-map row).
    let (unlocated, stats) = heading(&[
        unknown_marker(1, MarkerState::Warning),
        marker(2, MarkerState::Warning, CENTRE.0, CENTRE.1),
    ]);
    assert_eq!((stats.omitted, stats.off_map, stats.unlocated), (1, 0, 1));
    assert_eq!(unlocated, "MSAW PARTIAL");
    // One off-map row (1 omitted) plus one more warning the single slot cannot take: 2 omitted
    // exceeds the 1 off-map row, so the heading is partial.
    let (both, stats) = heading(&[
        marker(1, MarkerState::Warning, -899_000_000, CENTRE.1),
        marker(2, MarkerState::Warning, CENTRE.0, CENTRE.1),
        marker(3, MarkerState::Warning, CENTRE.0, CENTRE.1),
    ]);
    assert_eq!((stats.omitted, stats.off_map), (2, 1));
    assert_eq!(both, "MSAW PARTIAL");
}

// ---- The alert headings take the strip's sizes from TextSizes -------------------------------------

mod text_sizes {
    use super::*;
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    use oa_display::status_strip::regional_status_plan_with;

    const SEVENTEEN: TextSizes = TextSizes {
        strip_mode: 17,
        strip_alert: 17,
        strip_safety: 17,
        strip_notice: 17,
        ..TEXT_SIZES_TODAY
    };

    fn inset(sizes: &TextSizes) -> u32 {
        regional_status_plan_with(sizes).unwrap().top_inset_px()
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_todays_sizes_every_presenter_and_budget_equals_its_no_argument_form() {
        let markers = [marker(1, MarkerState::Warning, 419_786_000, -879_048_000)];
        let (mut a, mut b) = (list_for(1), list_for(1));
        let proj = regional_projection(800);
        append_alert_markers(&mut a, &proj, &markers).unwrap();
        append_alert_markers_with(&mut b, &proj, &markers, &TEXT_SIZES_TODAY).unwrap();
        assert_eq!(a, b);
        let (mut a, mut b) = (list_for(1), list_for(1));
        let finals = [final_marker(1, FinalMonitorSeverity::Caution)];
        append_final_monitor_frame(&mut a, &proj, &finals, true).unwrap();
        append_final_monitor_frame_with_budget_with(
            &mut b,
            &proj,
            &finals,
            true,
            MAX_ALERT_MARKERS,
            &TEXT_SIZES_TODAY,
        )
        .unwrap();
        assert_eq!(a, b);
        for kind in [
            AlertRenderKind::Msaw,
            AlertRenderKind::FinalMonitor { degraded: true },
        ] {
            assert_eq!(
                alert_render_budget(kind, 12).unwrap(),
                alert_render_budget_with(kind, 12, &TEXT_SIZES_TODAY).unwrap()
            );
        }
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_17_px_the_headings_sit_on_the_17_px_plan_and_the_width_limit_is_exact() {
        let plan = regional_status_plan_with(&SEVENTEEN).unwrap();
        let today = regional_status_plan().unwrap();
        assert!(plan.top_inset_px() > today.top_inset_px());
        let budget = alert_render_budget_with(AlertRenderKind::Msaw, 0, &SEVENTEEN).unwrap();
        assert!(
            budget.minimum_width_px
                > alert_render_budget(AlertRenderKind::Msaw, 0)
                    .unwrap()
                    .minimum_width_px
        );
        let width = budget.minimum_width_px;
        let build = |w: u32, inset_px: u32| {
            let mut l = list_for_render_budget(budget);
            let r = append_alert_markers_with_doubt_with(
                &mut l,
                &projection(w, inset_px),
                &[],
                &[],
                0,
                ProducerRefusalCounts::default(),
                &SEVENTEEN,
            );
            (r, l)
        };
        let (ok, l) = build(width, inset(&SEVENTEEN));
        ok.unwrap();
        let row = plan.row(StatusStripRow::MsawHeading).unwrap();
        assert_eq!(l.texts.size.first().copied(), Some(17));
        assert_eq!(l.texts.y.first().copied(), Some(row.y_px() * 16));
        // The exact limit of an empty heading at 17 px: the first width that is accepted, with the
        // one pixel under it refused, and wider than the same heading at today's sizes.
        let first = |sizes: &TextSizes| {
            (1..=width)
                .find(|&w| {
                    let mut l = list_for(0);
                    append_alert_markers_with_doubt_with(
                        &mut l,
                        &projection(w, inset(sizes)),
                        &[],
                        &[],
                        0,
                        ProducerRefusalCounts::default(),
                        sizes,
                    )
                    .is_ok()
                })
                .unwrap()
        };
        let (wide, narrow) = (first(&SEVENTEEN), first(&TEXT_SIZES_TODAY));
        assert!(wide > narrow, "{wide} {narrow}");
        assert!(build(wide - 1, inset(&SEVENTEEN)).0.is_err());
        assert!(build(wide, inset(&SEVENTEEN)).0.is_ok());
        // The band reserved for today's sizes is one that 17 px rows overrun: refused.
        assert!(build(width, today.top_inset_px()).0.is_err());
        let mut f = list_for(0);
        append_final_monitor_frame_with_budget_with(
            &mut f,
            &projection(1600, inset(&SEVENTEEN)),
            &[],
            true,
            0,
            &SEVENTEEN,
        )
        .unwrap();
        let frow = plan.row(StatusStripRow::FinalHeading).unwrap();
        assert_eq!(f.texts.y.first().copied(), Some(frow.y_px() * 16));
        assert_eq!(f.texts.size.first().copied(), Some(17));
    }
}

// Derivation: a degraded final monitor that left aircraft out says so on the row under its heading,
// by reason; with none left out the row is not drawn, and with markers over the budget the same row
// reads both the count not shown and the count not monitored.
// REQ: OA-DSP-077
#[test]
fn the_final_row_gives_the_aircraft_not_monitored_by_reason() {
    use oa_display::profile::TEXT_SIZES_TODAY;
    let p = regional_projection(800);
    let draw = |not_monitored: FinalNotMonitored, markers: &[FinalMonitorMarker], budget| {
        let mut list = list_for_render_budget(
            alert_render_budget(AlertRenderKind::FinalMonitor { degraded: true }, 8).unwrap(),
        );
        append_final_monitor_frame_counted_with(
            &mut list,
            &p,
            markers,
            true,
            not_monitored,
            budget,
            &TEXT_SIZES_TODAY,
        )
        .unwrap();
        texts(&list)
    };
    let none = draw(FinalNotMonitored::default(), &[], 8);
    assert!(!none.iter().any(|text| text.contains("NOT MONITORED")));
    let counts = FinalNotMonitored {
        stale: 2,
        uncertain: 1,
        capacity: 3,
    };
    let rows = draw(counts, &[], 8);
    assert!(rows
        .iter()
        .any(|text| text == "FINAL NOT MONITORED STALE 2 UNCERTAIN 1 CAPACITY 3"));
    let overflow_row = regional_status_plan()
        .unwrap()
        .row(StatusStripRow::FinalOverflow)
        .unwrap();
    let mut list = list_for_render_budget(
        alert_render_budget(AlertRenderKind::FinalMonitor { degraded: true }, 8).unwrap(),
    );
    append_final_monitor_frame_counted_with(&mut list, &p, &[], true, counts, 8, &TEXT_SIZES_TODAY)
        .unwrap();
    assert!(list.texts.y.contains(&(overflow_row.y_px() * 16)));
    // Two markers over a budget of one: the row reads what was not shown, then what was not monitored.
    let (lat_e7, lon_e7) = unproject(&p, 100 * 16, 300 * 16).unwrap();
    let make = |address| FinalMonitorMarker {
        address,
        lat_e7,
        lon_e7,
        severity: FinalMonitorSeverity::Warning as u8,
        position_known: 1,
        reserved: [0; 2],
    };
    let both = draw(counts, &[make(1), make(2)], 1);
    assert!(both
        .iter()
        .any(|text| text == "FINAL +1 NOT SHOWN; NOT MONITORED STALE 2 UNCERTAIN 1 CAPACITY 3"));
}

// Derivation: a draw budget one over the 128 markers a call may draw is refused by both entry
// points with the number asked for and the limit, and a list that an earlier push faulted takes no
// marker from either; a position past 90 degrees of latitude or 180 of longitude (one unit over
// the edge) and a position flag other than zero or one are refused with their own text.
// REQ: OA-DSP-077
#[test]
fn a_budget_a_faulted_list_and_a_bad_position_are_refused_with_their_own_text() {
    let p = regional_projection(800);
    let over = MAX_ALERT_MARKERS + 1;
    let too_large = |what: &'static str| DisplayError::TooLarge {
        what,
        requested: over as u128,
        limit: MAX_ALERT_MARKERS as u128,
    };
    assert_eq!(
        append_alert_markers_with_doubt(
            &mut list_for(1),
            &p,
            &[],
            &[],
            over,
            ProducerRefusalCounts::default()
        ),
        Err(too_large("alert marker draw budget"))
    );
    assert_eq!(
        append_final_monitor_frame_with_budget(&mut list_for(1), &p, &[], false, over),
        Err(too_large("final monitor draw budget"))
    );
    let mut faulted = list_for(1);
    faulted.faulted = true;
    assert_eq!(
        append_alert_markers_with_doubt(
            &mut faulted,
            &p,
            &[],
            &[],
            1,
            ProducerRefusalCounts::default()
        ),
        Err(DisplayError::BadView(
            "MSAW markers cannot append to a faulted list"
        ))
    );
    assert_eq!(
        append_final_monitor_frame(&mut faulted, &p, &[], false),
        Err(DisplayError::BadView(
            "alert markers cannot append to a faulted list"
        ))
    );
    let known = |lat: i32, lon: i32, flag: u8| AlertMarker {
        position_known: flag,
        ..marker(1, MarkerState::Caution, lat, lon)
    };
    for bad in [
        known(900_000_001, 0, 1),
        known(-900_000_001, 0, 1),
        known(0, 1_800_000_001, 1),
        known(0, -1_800_000_001, 1),
    ] {
        assert_eq!(
            append_alert_markers_with_budget(&mut list_for(1), &p, &[bad], 1),
            Err(DisplayError::BadView(
                "known MSAW position is outside coordinate bounds"
            ))
        );
    }
    assert_eq!(
        append_alert_markers_with_budget(&mut list_for(1), &p, &[known(0, 0, 2)], 1),
        Err(DisplayError::BadView(
            "MSAW position-known flag must be zero or one"
        ))
    );
}
