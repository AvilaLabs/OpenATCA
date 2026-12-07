//! What a frame must hold at given text sizes: the needs of each row kind by number, the first
//! row a frame cannot hold, and that the rows the builders place at exactly those limits neither
//! overlap nor clip.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::fit::*;
use oa_display::font::{text_width_units, CAP_HEIGHT};
use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_display::status_strip::{regional_status_plan_with, RegionalStripProfile};

const STRIP: RegionalStripProfile = RegionalStripProfile {
    max_data_blocks: 4096,
    msaw_marker_budget: None,
    final_monitor_marker_budget: None,
};

fn at17() -> TextSizes {
    TextSizes {
        traffic_notice: 17,
        banner: 17,
        safety_label: 17,
        note: 17,
        strip_note: 17,
        surveillance_lost: 17,
        ca_status: 17,
        map_label: 17,
        legend: 17,
        hidden_legend: 17,
        ownership: 17,
        status_area: 17,
        strip_mode: 17,
        strip_alert: 17,
        strip_safety: 17,
        strip_notice: 17,
        alert_list: 17,
        pair_label: 17,
        coast_list: 17,
        ..TEXT_SIZES_TODAY
    }
}

/// Width of `chars` characters at `size`, whole pixels rounded up: the glyph grid, independent of
/// the code under test.
fn width(chars: i64, size: i64) -> u32 {
    let units = i64::from(text_width_units(usize::try_from(chars).unwrap()));
    u32::try_from((units * size * 16 / i64::from(CAP_HEIGHT) + 15) / 16).unwrap()
}

// REQ: OA-DSP-122
#[test]
fn the_needs_of_each_row_kind_are_these_numbers_at_todays_sizes_and_at_17_px() {
    for (sizes, s, grow) in [(TEXT_SIZES_TODAY, 10i64, 0u32), (at17(), 17, 1)] {
        let plan = regional_status_plan_with(&sizes).unwrap();
        let inset = plan.top_inset_px();
        let need = |k| row_need(k, &sizes, STRIP).unwrap();
        // Status area: 8 in, 36 characters (`SURV DEGRADED - REPORT TO TECHNICIAN`); six rows at the pitch 14 (22 at 17 px: 14 + 7 * 7 / 6).
        let pitch = if grow == 0 { 14 } else { 22 };
        let text_h = if grow == 0 { 14 } else { 22 };
        let top_stack = inset + 8 + 5 * pitch + text_h;
        assert_eq!(need(RowKind::StatusArea).width_px, 8 + width(36, s));
        assert_eq!(need(RowKind::StatusArea).height_px, top_stack);
        // Ownership: 8 in, 64 characters, 42 px (50 at 17 px) from the bottom.
        let own_from_bottom = if grow == 0 { 42 } else { 50 };
        assert_eq!(need(RowKind::OwnershipLine).width_px, 8 + width(64, s));
        assert_eq!(
            need(RowKind::OwnershipLine).height_px,
            top_stack + own_from_bottom
        );
        // Notes: 66 characters (`NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH`) at 12 (17) px; the not-provided row is 22 + 2 * 14 = 50 px
        // from the bottom (27 + 2 * 19 = 65 at 17 px).
        let note = if grow == 0 { 12 } else { 17 };
        assert_eq!(need(RowKind::SafetyNotes).width_px, 8 + width(66, note));
        assert_eq!(
            need(RowKind::SafetyNotes).height_px,
            top_stack + if grow == 0 { 50 } else { 65 }
        );
        // Notices: 91 characters (42 + 10 + 18 + 20 + 1); row 1 is 22 + 14 = 36 px from the bottom (27 + 19 = 46 at 17 px).
        assert_eq!(need(RowKind::TrafficNotices).width_px, 8 + width(91, note));
        assert_eq!(
            need(RowKind::TrafficNotices).height_px,
            top_stack + if grow == 0 { 36 } else { 46 }
        );
        // The strips: the legend strip is 104 px (129 at 17 px: 104 + 5 rows * 5 px).
        assert_eq!(
            need(RowKind::LegendStrip).height_px,
            if grow == 0 { 104 } else { 129 }
        );
        assert_eq!(
            need(RowKind::StatusStrip).height_px,
            plan.minimum_frame_height_with_selection().unwrap()
        );
        let legend: i64 = if grow == 0 { 12 } else { 17 };
        // The colour key is the widest legend row: 70 characters and four 2-character gaps,
        // 8 px in.
        assert_eq!(
            need(RowKind::LegendStrip).width_px,
            8 + {
                // Each text is rounded in sixteenths, as the legend places them.
                let w16 = |c: i64| {
                    i64::from(text_width_units(usize::try_from(c).unwrap())) * legend * 16 / 6
                };
                u32::try_from(
                    ([3, 17, 17, 14, 19].iter().map(|&c| w16(c)).sum::<i64>()
                        + 4 * w16(2)
                        + 2 * legend * 16 / 6
                        + 15)
                        / 16,
                )
                .unwrap()
            }
        );
    }
}

// REQ: OA-DSP-122
#[test]
fn each_row_kind_is_refused_one_pixel_under_its_width_or_height_and_accepted_exactly_at_them() {
    for sizes in [TEXT_SIZES_TODAY, at17()] {
        for kind in ROW_KINDS {
            let need = row_need(kind, &sizes, STRIP).unwrap();
            let check = |w, h| row_does_not_fit(kind, &sizes, STRIP, w, h).unwrap();
            assert_eq!(check(need.width_px, need.height_px), None, "{kind:?}");
            assert_eq!(check(need.width_px + 50, need.height_px + 50), None);
            let under_w = check(need.width_px - 1, need.height_px).unwrap();
            let under_h = check(need.width_px, need.height_px - 1).unwrap();
            for r in [under_w, under_h] {
                assert_eq!(r.row, row_name(kind));
                assert_eq!(
                    (r.needed_width_px, r.needed_height_px),
                    (need.width_px, need.height_px)
                );
            }
            assert_eq!(under_w.given_width_px, need.width_px - 1);
            assert_eq!(under_h.given_height_px, need.height_px - 1);
        }
    }
}

// REQ: OA-DSP-122
#[test]
fn the_check_names_the_first_row_in_order_that_the_frame_cannot_hold() {
    for sizes in [TEXT_SIZES_TODAY, at17()] {
        let most = frame_minimum(&sizes, STRIP).unwrap();
        assert_eq!(
            first_row_that_does_not_fit(&sizes, STRIP, most.width_px, most.height_px).unwrap(),
            None
        );
        // One pixel under the widest or tallest need is refused, by a row that really needs it.
        let w = first_row_that_does_not_fit(&sizes, STRIP, most.width_px - 1, most.height_px)
            .unwrap()
            .unwrap();
        assert_eq!(w.given_width_px, most.width_px - 1);
        assert!(w.needed_width_px > w.given_width_px);
        let h = first_row_that_does_not_fit(&sizes, STRIP, most.width_px, most.height_px - 1)
            .unwrap()
            .unwrap();
        assert!(h.needed_height_px > h.given_height_px);
        // A frame too small for everything is refused for the first kind in order.
        let first = first_row_that_does_not_fit(&sizes, STRIP, 1, 1)
            .unwrap()
            .unwrap();
        assert_eq!(first.row, "legend strip");
    }
}

// REQ: OA-DSP-122
#[test]
fn larger_text_needs_a_larger_frame_in_both_directions() {
    let (a, b) = (
        frame_minimum(&TEXT_SIZES_TODAY, STRIP).unwrap(),
        frame_minimum(&at17(), STRIP).unwrap(),
    );
    assert!(
        b.width_px > a.width_px && b.height_px > a.height_px,
        "{a:?} {b:?}"
    );
}

// ---- At 17 px and a frame exactly at the limits, the rows the builders place fit -----------------

mod placed {
    use super::*;
    use oa_airspace::model::{empty_model, Meta};
    use oa_display::font::text_block_bounds_px;
    use oa_display::list::{list_new, DisplayList, ListCaps};
    use oa_display::ownership::{
        build_ownership_line_with, ownership_caps, OwnershipLine, OwnershipPhase, OwnershipStatus,
    };
    use oa_display::project::projection_new;
    use oa_display::safety::{
        build_data_age_with, build_safety_in_reserved_header_with, safety_caps, FeedState,
        FeedStatus, SafetyScene,
    };
    use oa_display::scene::{
        build_scene_with, scene_caps, scene_index, scratch_for, view_new_with_top_inset,
    };
    use oa_display::status_area::{
        build_status_area_with, status_area_caps, StatusAreaInputs, SurveillanceState,
    };
    use oa_display::status_strip::{append_regional_operator_rows, data_block_notice_text};
    use oa_display::text::text_str;
    use oa_display::traffic::{
        block_spans_new, build_traffic_marked, targets_new, targets_push, traffic_caps, BlockMarks,
        Target, DEFAULT_STYLE, IDENT_UNKNOWN, NO_IDENT, NO_REACQ, NO_U16,
    };
    use oa_display::traffic::{MAX_TRAIL, NO_ALT};
    use oa_safety::inhibit::inhibits_new;
    use oa_safety::net::{state_report, state_table_new, NetId, NetReport};

    const S: i64 = 1_000_000_000;
    const NOW: i64 = 1_795_096_800 * S;

    fn model() -> oa_airspace::model::Model {
        empty_model(Meta {
            nasr_effective: 20_261_029,
            cifp_cycle: 2611,
            artcc: "ZAU".into(),
            buffer_m: 0,
            nasr_sha256: [1; 32],
            cifp_sha256: [2; 32],
        })
    }

    /// Every text of every list as the rectangle its ink takes (the renderer's two pixels of
    /// clearance each side are not ink, and the builders' pitches already let those overlap): (name, x0, y0, x1, y1), pixels.
    fn rects(name: &str, l: &DisplayList) -> Vec<(String, i64, i64, i64, i64)> {
        (0..l.texts.x.len())
            .map(|i| {
                let chars = l.texts.len[i] as usize;
                let b = text_block_bounds_px(
                    (l.texts.x[i], l.texts.y[i]),
                    l.texts.size[i],
                    l.texts.align[i],
                    chars,
                    1,
                    0,
                );
                let s = l.texts.start[i] as usize;
                (
                    format!("{name}: {}", &l.text[s..s + chars]),
                    i64::from(b.x0) + 2,
                    i64::from(b.y0) + 2,
                    i64::from(b.x1) - 2,
                    i64::from(b.y1) - 2,
                )
            })
            .collect()
    }

    fn all_rects(
        sizes: &TextSizes,
        w: u32,
        h: u32,
        inset: u32,
    ) -> Vec<(String, i64, i64, i64, i64)> {
        let mut out = Vec::new();
        let plan = regional_status_plan_with(sizes).unwrap();
        let proj = projection_new(419_786_000, -879_048_000, 20.0, w, h, inset).unwrap();
        // The scene with its legend, every legend row drawn.
        let m = model();
        let mut v = view_new_with_top_inset(419_786_000, -879_048_000, 20.0, w, h, inset).unwrap();
        v.diagnostics = true;
        let mut l = list_new(scene_caps(&m).unwrap()).unwrap();
        let mut sc = scratch_for(&m, &v).unwrap();
        build_scene_with(&mut l, &m, &scene_index(&m), &v, &mut sc, sizes).unwrap();
        out.extend(
            rects("legend", &l)
                .into_iter()
                .filter(|r| r.1 >= 0 && r.2 < 129 + 1),
        );
        // The strip: the mode row, the two longest console rows and the data-block notice.
        let caps = ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 16,
            text_bytes: 4096,
        };
        let mut l = list_new(caps).unwrap();
        let console = "X".repeat(128);
        append_regional_operator_rows(
            &mut l,
            &plan,
            "MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF",
            &console,
        )
        .unwrap();
        out.extend(rects("strip", &l));
        // The strip's notice row carries the data-block notice, then the safety rows and notes.
        let notice = plan
            .row(oa_display::status_strip::StatusStripRow::DataBlockOmitted)
            .unwrap();
        let text = data_block_notice_text(4096).unwrap();
        let b = notice.bounds_for(text_str(&text)).unwrap();
        out.push((
            "strip notice".into(),
            i64::from(b.x0) + 2,
            i64::from(b.y0) + 2,
            i64::from(b.x1) - 2,
            i64::from(b.y1) - 2,
        ));
        let mut st = state_table_new(10 * S, 5 * S).unwrap();
        for n in [NetId::ConflictAlert, NetId::Msaw] {
            state_report(&mut st, n, NetReport::Running, NOW, NOW).unwrap();
        }
        let inh = inhibits_new();
        let feeds = [FeedStatus {
            name: *b"ADSB\0\0\0\0",
            state: FeedState::Lost { age_ms: 60_000 },
        }];
        let targets = targets_new(1).unwrap();
        let scene = SafetyScene {
            states: &st,
            inhibits: &inh,
            now_ns: NOW,
            feeds: &feeds,
            newest_track_ns: Some(NOW - S),
            frozen_limit_ns: 5 * S,
            targets: &targets,
            // Every banner line at once: the probe's two lines stand with the nets' and the feed's.
            probe: oa_display::core::safety::ProbeBanner {
                pairs_not_evaluated: 12,
                sua_not_loaded: 12,
                sua_inactive: 12,
            },
        };
        let mut l = list_new(safety_caps()).unwrap();
        build_safety_in_reserved_header_with(&mut l, &proj, &scene, sizes).unwrap();
        out.extend(rects("safety", &l));
        // The data age is drawn on the same strip row, at the right.
        let mut l = list_new(safety_caps()).unwrap();
        build_data_age_with(&mut l, &proj, Some(NOW - 7 * S), NOW, 5 * S, true, sizes).unwrap();
        out.extend(rects("data age", &l));
        let mut l = list_new(status_area_caps()).unwrap();
        let inputs = StatusAreaInputs {
            utc_seconds_of_day: Some(86_399),
            range_nm: 9999,
            altimeter_hundredths: Some(2992),
            filter_low_hundreds: Some(50),
            filter_high_hundreds: Some(400),
            surveillance: SurveillanceState::Failed,
            unowned_tracks: 9999,
        };
        build_status_area_with(&mut l, &proj, &inputs, sizes).unwrap();
        out.extend(rects("status area", &l));
        let mut l = list_new(ownership_caps()).unwrap();
        let line = OwnershipLine::from(OwnershipStatus {
            callsign: *b"DAL56\0\0\0",
            current_owner: *b"ZAU12\0\0\0",
            phase: OwnershipPhase::Current,
        });
        build_ownership_line_with(&mut l, &proj, &line, sizes).unwrap();
        out.extend(rects("ownership", &l));
        let mut set = targets_new(1).unwrap();
        let t = Target {
            lat_e7: 419_786_000,
            lon_e7: -879_048_000,
            track_ddeg: NO_U16,
            gs_dkt: NO_U16,
            alt_ft: NO_ALT,
            addr: 0xA1B2C3,
            ident: NO_IDENT,
            ident_age_s: u32::MAX,
            ident_state: IDENT_UNKNOWN,
            callsign: [0; 8],
            flags: 0,
            vrate_fpm: 0,
            reacq_age_s: NO_REACQ,
            meas_age_s: 0,
            r95_m: f32::NAN,
            trail: [(0, 0); MAX_TRAIL],
            trail_len: 0,
        };
        targets_push(&mut set, &t).unwrap();
        assert!(targets_push(&mut set, &t).is_err());
        let mut l = list_new(traffic_caps(1, &DEFAULT_STYLE).unwrap()).unwrap();
        let marks = BlockMarks {
            notice_px: Some(sizes.traffic_notice),
            ..BlockMarks::default()
        };
        build_traffic_marked(
            &mut l,
            &proj,
            &oa_geo::wgs84(),
            &set,
            &DEFAULT_STYLE,
            &mut block_spans_new(1),
            &marks,
        )
        .unwrap();
        out.extend(
            rects("notice", &l)
                .into_iter()
                .filter(|r| r.0.contains("NOT DRAWN")),
        );
        out
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_todays_sizes_and_at_17_px_a_frame_exactly_at_the_limits_holds_every_placed_row_unclipped_and_apart(
    ) {
        for sizes in [TEXT_SIZES_TODAY, at17()] {
            let most = frame_minimum(&sizes, STRIP).unwrap();
            let inset = regional_status_plan_with(&sizes).unwrap().top_inset_px();
            let (w, h) = (i64::from(most.width_px), i64::from(most.height_px));
            let rects = all_rects(&sizes, most.width_px, most.height_px, inset);
            assert!(rects.len() >= 20, "{}", rects.len());
            for r in &rects {
                assert!(
                    r.1 >= 0 && r.2 >= 0 && r.3 <= w && r.4 <= h,
                    "clipped by the {w} x {h} frame: {r:?}"
                );
            }
            for (i, a) in rects.iter().enumerate() {
                for b in &rects[i + 1..] {
                    let apart = a.3 <= b.1 || b.3 <= a.1 || a.4 <= b.2 || b.4 <= a.2;
                    assert!(apart, "overlap: {a:?} and {b:?}");
                }
            }
        }
    }
}

// Derivation: both alert lists at their fullest need the width of two columns, each 8 px in from
// its edge and as wide as the 38-character heading, and the height down to the bottom of the
// conflict list's tenth line (heading, note, eight rows) under the strip, 8 px down, at the
// pitch 16 (24 at 17 px: 16 + 7 * 7 / 6) and a text row of 14 (22) px.
// REQ: OA-DSP-129
#[test]
fn the_alert_lists_need_two_full_columns_and_ten_lines_and_a_frame_one_pixel_under_either_is_refused(
) {
    for (sizes, s, pitch, text_h) in [
        (TEXT_SIZES_TODAY, 10i64, 16u32, 14u32),
        (at17(), 17, 24, 22),
    ] {
        let inset = regional_status_plan_with(&sizes).unwrap().top_inset_px();
        let need = row_need(RowKind::AlertLists, &sizes, STRIP).unwrap();
        assert_eq!(need.width_px, 2 * (8 + width(38, s)), "{s}");
        assert_eq!(need.height_px, inset + 8 + 9 * pitch + text_h, "{s}");
        let at =
            |w: u32, h: u32| row_does_not_fit(RowKind::AlertLists, &sizes, STRIP, w, h).unwrap();
        assert_eq!(at(need.width_px, need.height_px), None);
        let under_w = at(need.width_px - 1, need.height_px).unwrap();
        assert_eq!(
            (under_w.row, under_w.needed_width_px),
            ("alert lists", need.width_px)
        );
        assert_eq!(under_w.given_width_px, need.width_px - 1);
        let under_h = at(need.width_px, need.height_px - 1).unwrap();
        assert_eq!(
            (under_h.needed_height_px, under_h.given_height_px),
            (need.height_px, need.height_px - 1)
        );
    }
}

// The old 800 x 600 frame (the session's own is 962 x 600 now) holds the lists at today's sizes (they pass the check by
// themselves); the frame as a whole fails first on the legend strip, as it does today.
// REQ: OA-DSP-129
#[test]
fn the_alert_lists_fit_the_800_by_600_frame_at_todays_sizes() {
    assert_eq!(
        row_does_not_fit(RowKind::AlertLists, &TEXT_SIZES_TODAY, STRIP, 800, 600).unwrap(),
        None
    );
    assert_eq!(ROW_KINDS[6], RowKind::AlertLists);
    assert_eq!(
        row_does_not_fit(RowKind::CoastList, &TEXT_SIZES_TODAY, STRIP, 800, 600).unwrap(),
        None
    );
    assert_eq!(
        first_row_that_does_not_fit(&TEXT_SIZES_TODAY, STRIP, 800, 600)
            .unwrap()
            .map(|r| r.row),
        Some("legend strip")
    );
}

// Derivation: the coast list at its fullest (heading, eight entries, `+n MORE`: ten rows) needs
// 8 px and the width of its longest row of 14 characters, and down to the bottom of the tenth row,
// 8 px under the strip, at the pitch 14 (22 at 17 px: 14 + 7 * 7 / 6) and a text row of 14 (22) px.
// REQ: OA-DSP-129
#[test]
fn the_coast_list_needs_ten_rows_and_a_frame_one_pixel_under_either_limit_is_refused() {
    for (sizes, s, pitch, text_h) in [
        (TEXT_SIZES_TODAY, 10i64, 14u32, 14u32),
        (at17(), 17, 22, 22),
    ] {
        let inset = regional_status_plan_with(&sizes).unwrap().top_inset_px();
        let need = row_need(RowKind::CoastList, &sizes, STRIP).unwrap();
        assert_eq!(need.width_px, 8 + width(14, s), "{s}");
        assert_eq!(need.height_px, inset + 8 + 9 * pitch + text_h, "{s}");
        let at =
            |w: u32, h: u32| row_does_not_fit(RowKind::CoastList, &sizes, STRIP, w, h).unwrap();
        assert_eq!(at(need.width_px, need.height_px), None);
        let under_w = at(need.width_px - 1, need.height_px).unwrap();
        assert_eq!(
            (under_w.row, under_w.needed_width_px),
            ("coast list", need.width_px)
        );
        let under_h = at(need.width_px, need.height_px - 1).unwrap();
        assert_eq!(
            (under_h.needed_height_px, under_h.given_height_px),
            (need.height_px, need.height_px - 1)
        );
    }
    assert_eq!(ROW_KINDS.last(), Some(&RowKind::CoastList));
    assert_eq!(ROW_KINDS.len(), 8);
}
