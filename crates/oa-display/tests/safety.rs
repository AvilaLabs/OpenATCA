//! The safety-net indications: nothing drawn when all is well (so every other frame is unchanged),
//! the banner with each state, inhibition areas, feed states and the frozen picture.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::list::*;
use oa_display::palette as pal;
use oa_display::project::{project, projection_new, unproject, Projection};
use oa_display::raster::{frame_digest, frame_len, rasterize, FrameSpec};
use oa_display::safety::*;
use oa_display::scene::LEGEND_STRIP_PX;
use oa_display::traffic::*;
use oa_safety::geom::Vertex;
use oa_safety::inhibit::*;
use oa_safety::net::*;

const S: i64 = 1_000_000_000;
const ORD: (i32, i32) = (419_786_000, -879_048_000);
/// 2026-11-19 14:00:00 UTC.
const NOW: i64 = 1_795_096_800 * S;

fn proj() -> Projection {
    projection_new(ORD.0, ORD.1, 20.0, 800, 600, LEGEND_STRIP_PX).unwrap()
}

/// A square of about 6 NM about the centre.
const SQUARE: [Vertex; 4] = [
    (418_786_000, -880_048_000),
    (420_786_000, -880_048_000),
    (420_786_000, -878_048_000),
    (418_786_000, -878_048_000),
];

/// An empty target set: the honest value for "no targets drawn".
fn no_targets() -> &'static TargetSet {
    static EMPTY: std::sync::OnceLock<TargetSet> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| targets_new(1).unwrap())
}

fn well() -> (StateTable, Box<InhibitTable>, Vec<FeedStatus>) {
    let mut st = state_table_new(10 * S, 5 * S).unwrap();
    for n in NETS {
        state_report(&mut st, n, NetReport::Running, NOW, NOW).unwrap();
    }
    let feeds = vec![
        FeedStatus {
            name: *b"ADSB\0\0\0\0",
            state: FeedState::Live,
        },
        FeedStatus {
            name: *b"ASR9\0\0\0\0",
            state: FeedState::Live,
        },
    ];
    (st, Box::new(inhibits_new()), feeds)
}

fn scene<'a>(
    st: &'a StateTable,
    inh: &'a InhibitTable,
    feeds: &'a [FeedStatus],
) -> SafetyScene<'a> {
    SafetyScene {
        states: st,
        inhibits: inh,
        now_ns: NOW,
        feeds,
        newest_track_ns: Some(NOW - S),
        frozen_limit_ns: 5 * S,
        targets: no_targets(),
        probe: oa_display::core::safety::ProbeBanner::default(),
    }
}

fn draw(sc: &SafetyScene<'_>) -> (DisplayList, SafetyStats) {
    let mut l = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut l, &proj(), sc).unwrap();
    (l, stats)
}

// REQ: OA-DSP-078
#[test]
fn safety_banner_respects_additional_reserved_operator_header() {
    let (states, inhibits, mut feeds) = well();
    feeds[0].state = FeedState::Lost { age_ms: 60_000 };
    let sc = scene(&states, &inhibits, &feeds);
    let projection = projection_new(ORD.0, ORD.1, 20.0, 800, 600, 160).unwrap();
    let mut list = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut list, &projection, &sc).unwrap();
    assert!(stats.banner_lines > 0);
    assert!(!list.rects.y0.is_empty());
    assert!(list.rects.y0.iter().all(|&y| y >= 160 * 16));
    assert!(list.texts.y.iter().all(|&y| y >= 168 * 16));
}

// Mutation killed: reverse the minimum-inset guard or move the reserved backdrop's lower edge.
// REQ: OA-DSP-078
#[test]
fn reserved_safety_band_accepts_its_exact_two_row_minimum_only() {
    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let minimum_inset = plan.top_inset_px();
    let (states, inhibits, _) = well();
    let feeds = [
        FeedStatus {
            name: *b"RADAR1\0\0",
            state: FeedState::Slow { age_ms: 1_000 },
        },
        FeedStatus {
            name: *b"FLIGHT\0\0",
            state: FeedState::Lost { age_ms: 2_000 },
        },
    ];
    let context = SafetyScene {
        states: &states,
        inhibits: &inhibits,
        now_ns: NOW,
        feeds: &feeds,
        newest_track_ns: Some(NOW - S),
        frozen_limit_ns: 5 * S,
        targets: no_targets(),
        probe: oa_display::core::safety::ProbeBanner::default(),
    };
    let mut exact = list_new(safety_caps()).unwrap();
    let stats = build_safety_in_reserved_header(
        &mut exact,
        &projection_new(ORD.0, ORD.1, 20.0, 800, 600, minimum_inset).unwrap(),
        &context,
    )
    .unwrap();
    assert_eq!(stats.banner_lines, 2);
    // Independent geometry: safety rows are anchored at 160px and 178px; the 10px font has
    // 14px pitch and 2px padding, so the reserved box spans y=158px through y=193px inclusive.
    // Display-list coordinates use sixteenths of a pixel.
    assert_eq!(exact.rects.y0.as_slice(), &[158 * 16]);
    assert_eq!(exact.rects.y1.as_slice(), &[193 * 16]);
    assert_eq!(
        exact.texts.y,
        [
            plan.row(oa_display::status_strip::StatusStripRow::Safety(0))
                .unwrap()
                .y_px()
                * 16,
            plan.row(oa_display::status_strip::StatusStripRow::Safety(1))
                .unwrap()
                .y_px()
                * 16,
        ]
    );

    let mut longer_band = list_new(safety_caps()).unwrap();
    let stats = build_safety_in_reserved_header(
        &mut longer_band,
        &projection_new(ORD.0, ORD.1, 20.0, 800, 600, minimum_inset + 1).unwrap(),
        &context,
    )
    .unwrap();
    assert_eq!(stats.banner_lines, 2);
    assert_eq!(longer_band.rects.y0.as_slice(), &[158 * 16]);
    assert_eq!(longer_band.rects.y1.as_slice(), &[193 * 16]);

    let mut short = list_new(safety_caps()).unwrap();
    let before = short.clone();
    assert!(matches!(
        build_safety_in_reserved_header(
            &mut short,
            &projection_new(ORD.0, ORD.1, 20.0, 800, 600, minimum_inset - 1).unwrap(),
            &context,
        ),
        Err(DisplayError::BadView(_))
    ));
    assert_eq!(short, before);
}

// The 1,200 px shared value is a conservative formatter envelope, not an observed producer maximum.
// This CA report uses the longest legal reason and maximum formatter fields through public APIs.
// REQ: OA-DSP-078
#[test]
fn longest_lawful_degraded_row_fits_both_reserved_safety_placements() {
    let mut states = state_table_new(i64::MAX, 0).unwrap();
    let old_report_ns = NOW - 1_000_000 * S;
    state_report(
        &mut states,
        NetId::ConflictAlert,
        NetReport::Degraded {
            reason: Reason::SuppressionLogFull,
            area: Area::Polygon(u32::MAX),
            count: u32::MAX,
        },
        old_report_ns,
        NOW,
    )
    .unwrap();
    for net in [NetId::Msaw, NetId::AreaProximity, NetId::ApproachPath] {
        state_report(&mut states, net, NetReport::Running, NOW, NOW).unwrap();
    }
    let mut inhibits = Box::new(inhibits_new());
    let mut config = inhibit_config_none();
    config.max_duration_ns[net_index(NetId::ConflictAlert)] = Some(3600 * S);
    config.max_start_ahead_ns = Some(3600 * S);
    config.max_extent_e7 = Some(100_000);
    let vertices = [
        (ORD.0 - 1_000, ORD.1 - 1_000),
        (ORD.0 + 1_000, ORD.1 - 1_000),
        (ORD.0 + 1_000, ORD.1 + 1_000),
        (ORD.0 - 1_000, ORD.1 + 1_000),
    ];
    let request = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &vertices,
        alt_low_ft: 0,
        alt_high_ft: 60_000,
        start_ns: NOW - S,
        end_ns: NOW + 100 * S,
        reason: "MAXIMUM RENDER CHECK",
        author: "SUPERVISOR",
    };
    for _ in 0..INHIBIT_CAP {
        inhibit_create(&mut inhibits, &config, &request, NOW).unwrap();
    }

    let expected = "CONFLICT ALERT DEGRADED: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN, AREA 999999+, COUNT 999999+, AGE 999999+S, INH 64";
    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let bounds = plan
        .row(oa_display::status_strip::StatusStripRow::Safety(0))
        .unwrap()
        .bounds_for(expected)
        .unwrap();
    // Independent fixed-cell geometry: x=8, 119 cells at 10px, and 2px right padding.
    assert_eq!((bounds.x0, bounds.x1), (6, 1200));
    let feeds: [FeedStatus; 0] = [];
    let projection = projection_new(ORD.0, ORD.1, 20.0, 1200, 600, plan.top_inset_px()).unwrap();
    let spec = FrameSpec {
        width: 1200,
        height: 600,
        stride: 1200 * 4,
    };
    for (newest_track_ns, slot, expected_lines) in
        [(Some(NOW - S), 0usize, 1u32), (None, 1usize, 2u32)]
    {
        let context = SafetyScene {
            states: &states,
            inhibits: &inhibits,
            now_ns: NOW,
            feeds: &feeds,
            newest_track_ns,
            frozen_limit_ns: 5 * S,
            targets: no_targets(),
            probe: oa_display::core::safety::ProbeBanner::default(),
        };
        let mut list = list_new(safety_caps()).unwrap();
        let stats = build_safety_in_reserved_header(&mut list, &projection, &context).unwrap();
        assert_eq!(stats.banner_lines, expected_lines);
        assert_eq!(stats.nets_shown, 1);
        assert_eq!(stats.inhibitions_drawn, u32::try_from(INHIBIT_CAP).unwrap());
        let rendered = texts(&list);
        let index = rendered.iter().position(|line| line == expected).unwrap();
        assert_eq!(rendered[index].chars().count(), 119);
        let row = plan
            .row(oa_display::status_strip::StatusStripRow::Safety(slot))
            .unwrap();
        assert_eq!(list.texts.x[index], 8 * 16);
        assert_eq!(
            list.texts.y[index],
            if slot == 0 { 160 * 16 } else { 178 * 16 }
        );
        assert_eq!(list.texts.size[index], 10);
        assert_eq!(row.bounds_for(&rendered[index]).unwrap().x1, 1200);

        let mut pixels = vec![0; frame_len(&spec)];
        rasterize(&list, &spec, &mut pixels).unwrap();
        let mut text_only = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 1,
            text_bytes: expected.len(),
        })
        .unwrap();
        push_text(
            &mut text_only,
            (8 * 16, row.y_px() * 16),
            10,
            ALIGN_LEFT,
            pal::ALERT,
            LAYER_BANNER,
            expected,
        )
        .unwrap();
        let mut expected_pixels = vec![0; frame_len(&spec)];
        rasterize(&text_only, &spec, &mut expected_pixels).unwrap();
        let row_top = usize::try_from(row.y_px()).unwrap();
        let row_bottom = row_top + usize::try_from(row.pitch_px()).unwrap();
        let box_bottom = usize::try_from(list.rects.y1[0] / 16).unwrap();
        assert!(
            row_bottom <= box_bottom,
            "pixel crop must exclude the lower outline"
        );
        // Compare the last glyph cell within the outline-free row pitch.
        let glyph_start = 8 + (rendered[index].chars().count() - 1) * 10;
        let border_x = usize::try_from(list.rects.x1[0] / 16).unwrap();
        assert!(
            glyph_start + 6 < border_x,
            "glyph crop must exclude the outline"
        );
        let mut matched_glyph_ink = false;
        for y in row_top..row_bottom {
            for x in glyph_start..glyph_start + 6 {
                let offset = (y * spec.width as usize + x) * 4;
                let actual = u32::from_le_bytes(pixels[offset..offset + 4].try_into().unwrap());
                let reference =
                    u32::from_le_bytes(expected_pixels[offset..offset + 4].try_into().unwrap());
                if reference == pal::PALETTE[usize::from(pal::ALERT)] {
                    matched_glyph_ink = true;
                }
                assert_eq!(
                    actual, reference,
                    "rightmost glyph cell differs at ({x}, {y})"
                );
            }
        }
        assert!(
            matched_glyph_ink,
            "row {slot} text-only reference has no rightmost glyph ink"
        );
    }
}

// Mutation killed: fail to promote the first actual feed loss ahead of overflowed state lines.
// REQ: OA-DSP-078
#[test]
fn reserved_banner_keeps_first_lost_feed_visible_before_its_overflow_summary() {
    let (states, inhibits, _) = well();
    let feeds = [
        FeedStatus {
            name: *b"RADAR1\0\0",
            state: FeedState::Slow { age_ms: 1_000 },
        },
        FeedStatus {
            name: *b"FLIGHT\0\0",
            state: FeedState::Lost { age_ms: 2_000 },
        },
        FeedStatus {
            name: *b"ROUTE\0\0\0",
            state: FeedState::Slow { age_ms: 3_000 },
        },
    ];
    let context = scene(&states, &inhibits, &feeds);
    let mut list = list_new(safety_caps()).unwrap();
    let stats = build_safety_in_reserved_header(
        &mut list,
        &projection_new(
            ORD.0,
            ORD.1,
            20.0,
            800,
            600,
            oa_display::status_strip::regional_status_plan()
                .unwrap()
                .top_inset_px(),
        )
        .unwrap(),
        &context,
    )
    .unwrap();
    assert_eq!(stats.feeds_shown, u32::try_from(feeds.len()).unwrap());
    assert_eq!(
        stats.banner_hidden,
        u32::try_from(feeds.len().saturating_sub(1)).unwrap()
    );
    let lines = texts(&list);
    assert_eq!(
        lines,
        [
            "FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE 2.0S",
            "+2 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN"
        ]
    );
    assert_eq!(list.texts.x, [8 * 16, 8 * 16]);
    assert_eq!(list.texts.y, [160 * 16, 178 * 16]);
    assert_eq!(list.rects.x0, [6 * 16]);
    assert_eq!(list.rects.y0, [158 * 16]);
    // The widest line, `FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE 2.0S`, is 49 characters:
    // 8 + 49 * 10 - 2 = 496 (the last glyph's advance has its own side gap).
    assert_eq!(list.rects.x1, [496 * 16]);
    // Second row178 + line pitch14 + padding2 - inclusive edge1 =193px.
    assert_eq!(list.rects.y1, [193 * 16]);

    // Raster output retains the independently pinned banner border and opaque interior.
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 3200,
    };
    let mut pixels = vec![0; frame_len(&spec)];
    rasterize(&list, &spec, &mut pixels).unwrap();
    let sample = |x: usize, y: usize| {
        let start = (y * 800 + x) * 4;
        u32::from_le_bytes(pixels[start..start + 4].try_into().unwrap())
    };
    assert_eq!(sample(6, 170), pal::PALETTE[usize::from(pal::ALERT)]);
    assert_eq!(sample(7, 170), pal::PALETTE[usize::from(pal::BACKGROUND)]);
}

fn texts(l: &DisplayList) -> Vec<String> {
    (0..l.texts.x.len())
        .map(|i| {
            let s = l.texts.start[i] as usize;
            l.text[s..s + l.texts.len[i] as usize].to_string()
        })
        .collect()
}

fn empty(l: &DisplayList) -> bool {
    l.lines.x0.is_empty()
        && l.rects.x0.is_empty()
        && l.circles.x.is_empty()
        && l.polylines.start.is_empty()
        && l.texts.x.is_empty()
        && l.layers_used == 0
}

fn target() -> Target {
    Target {
        lat_e7: ORD.0,
        lon_e7: ORD.1,
        track_ddeg: 900,
        gs_dkt: 2500,
        alt_ft: 3000,
        addr: 0xA1B2C3,
        ident: NO_IDENT,
        ident_age_s: u32::MAX,
        ident_state: IDENT_UNKNOWN,
        callsign: *b"UAL123\0\0",
        flags: 0,
        vrate_fpm: 0,
        reacq_age_s: NO_REACQ,
        meas_age_s: 0,
        r95_m: f32::NAN,
        trail: [(0, 0); MAX_TRAIL],
        trail_len: 0,
    }
}

fn draw_msaw_fault_at_screen(screen: (i32, i32)) -> (DisplayList, SafetyStats) {
    let (mut states, inhibits, feeds) = well();
    state_report(
        &mut states,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::Maintenance,
        },
        NOW,
        NOW,
    )
    .unwrap();
    let projection = proj();
    let (lat_e7, lon_e7) = unproject(&projection, screen.0 * 16, screen.1 * 16).unwrap();
    let mut targets = targets_new(1).unwrap();
    let mut positioned = target();
    positioned.lat_e7 = lat_e7;
    positioned.lon_e7 = lon_e7;
    targets_push(&mut targets, &positioned).unwrap();
    let mut context = scene(&states, &inhibits, &feeds);
    context.targets = &targets;
    let mut list = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut list, &projection, &context).unwrap();
    (list, stats)
}

// REQ: OA-DSP-060
#[test]
fn nothing_is_drawn_when_every_net_runs_every_feed_is_live_and_the_picture_is_fresh() {
    let (st, inh, feeds) = well();
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert!(empty(&l));
    assert_eq!(stats, SafetyStats::default());
    // On top of a traffic frame it changes no pixel: the same digest with and without.
    let p = proj();
    let mut set = targets_new(4).unwrap();
    targets_push(&mut set, &target()).unwrap();
    let caps = caps_add(&traffic_caps(4, &DEFAULT_STYLE).unwrap(), &safety_caps()).unwrap();
    let mut base = list_new(caps).unwrap();
    build_traffic(&mut base, &p, &oa_geo::wgs84(), &set, &DEFAULT_STYLE).unwrap();
    let mut with = base.clone();
    build_safety(&mut with, &p, &scene(&st, &inh, &feeds)).unwrap();
    assert_eq!(base, with);
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 3200,
    };
    let (mut a, mut b) = (vec![0u8; frame_len(&spec)], vec![0u8; frame_len(&spec)]);
    rasterize(&base, &spec, &mut a).unwrap();
    rasterize(&with, &spec, &mut b).unwrap();
    assert_eq!(
        frame_digest(&spec, &a).unwrap(),
        frame_digest(&spec, &b).unwrap()
    );
}

// REQ: OA-DSP-061
#[test]
fn every_net_state_that_is_not_running_is_a_banner_line_in_the_alert_colour() {
    let (_, inh, feeds) = well();
    // The area proximity net last reported 11 s ago: stale. The approach net is running.
    let mut st2 = state_table_new(10 * S, 5 * S).unwrap();
    for n in NETS {
        let rep = match n {
            NetId::ConflictAlert => NetReport::Degraded {
                reason: Reason::BudgetExceeded,
                area: Area::Polygon(7),
                count: 12,
            },
            NetId::Msaw => NetReport::Unavailable {
                reason: Reason::AltimeterRefused,
            },
            _ => NetReport::Running,
        };
        let at = if n == NetId::AreaProximity {
            NOW - 11 * S
        } else {
            NOW - 3 * S
        };
        state_report(&mut st2, n, rep, at, NOW).unwrap();
    }
    let (l, stats) = draw(&scene(&st2, &inh, &feeds));
    assert_eq!(stats.nets_shown, 3);
    assert_eq!(stats.banner_lines, 3);
    assert!(!stats.frozen);
    let t = texts(&l);
    assert_eq!(
        t,
        // Unavailable nets first (net order), then the degraded one.
        [
            "MSAW UNAVAILABLE: ALTIMETER REFUSED - REPORT TO TECHNICIAN, AGE 3S",
            "AREA PROXIMITY UNAVAILABLE: STATE STALE - REPORT TO TECHNICIAN, AGE 11S",
            "CONFLICT ALERT DEGRADED: BUDGET EXCEEDED - REPORT TO TECHNICIAN, AREA 7, COUNT 12, AGE 3S",
        ]
    );
    assert!(l.texts.colour.iter().all(|&c| c == pal::ALERT));
    assert!(l.texts.layer.iter().all(|&y| y == LAYER_BANNER));
    // The box sits under the legend strip.
    assert!(l
        .texts
        .y
        .iter()
        .all(|&y| y >= (LEGEND_STRIP_PX as i32) * 16));
    // Back to well: nothing at all.
    let (st3, inh3, feeds3) = well();
    assert!(empty(&draw(&scene(&st3, &inh3, &feeds3)).0));
}

// REQ: OA-DSP-061
#[test]
fn capped_uncertainty_is_a_distinct_degraded_banner_from_unavailable() {
    let (mut states, inh, feeds) = well();
    state_report(
        &mut states,
        NetId::ConflictAlert,
        NetReport::Degraded {
            reason: Reason::RadiusCapped,
            area: Area::Whole,
            count: 2,
        },
        NOW,
        NOW,
    )
    .unwrap();
    state_report(
        &mut states,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::InputMissing,
        },
        NOW,
        NOW,
    )
    .unwrap();

    let (list, stats) = draw(&scene(&states, &inh, &feeds));
    assert_eq!(stats.nets_shown, 2);
    assert_eq!(
        texts(&list),
        [
            "MSAW UNAVAILABLE: INPUT MISSING - REPORT TO TECHNICIAN, AGE 0S",
            "CONFLICT ALERT DEGRADED: UNCERTAINTY CAPPED - REPORT TO TECHNICIAN, WHOLE, COUNT 2, AGE 0S",
        ]
    );
}

// REQ: OA-DSP-062
#[test]
fn an_inhibition_is_drawn_as_a_labelled_outline_and_the_net_reads_inhibited() {
    let (st, mut inh, feeds) = well();
    let mut cfg = inhibit_config_none();
    cfg.max_duration_ns[net_index(NetId::Msaw)] = Some(3600 * S);
    cfg.max_start_ahead_ns = Some(3600 * S);
    cfg.max_extent_e7 = Some(100_000_000);
    let r = InhibitRequest {
        net: NetId::Msaw,
        vertices: &SQUARE,
        alt_low_ft: 0,
        alt_high_ft: 3000,
        start_ns: NOW - 60 * S,
        end_ns: NOW + 1800 * S,
        reason: "RANGE 3 TEST FIRING, SEE NOTAM",
        author: "SUP J SMITH",
    };
    inhibit_create(&mut inh, &cfg, &r, NOW - 60 * S).unwrap();
    // One not yet started is not drawn.
    let mut later = r;
    later.start_ns = NOW + 60 * S;
    inhibit_create(&mut inh, &cfg, &later, NOW).unwrap();
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert_eq!(
        (stats.inhibitions_drawn, stats.inhibitions_unplaced),
        (1, 0)
    );
    assert_eq!(l.polylines.start.len(), 1);
    assert_eq!(l.polylines.len[0], 5);
    assert_eq!(l.polylines.colour[0], pal::ALERT);
    assert_eq!(l.polylines.layer[0], LAYER_INHIBIT);
    // Closed: the first vertex is repeated at the end.
    assert_eq!((l.poly_x[0], l.poly_y[0]), (l.poly_x[4], l.poly_y[4]));
    let t = texts(&l);
    assert_eq!(
        t[0],
        "MSAW UNTIL 2026-11-19 14:30Z BY SUP J SMITH: RANGE 3 TEST FIR"
    );
    // The banner says the net is inhibited, with the count.
    assert_eq!(t[1], "MSAW INHIBITED: 1 IN FORCE, AGE 0S");
    assert_eq!(stats.nets_shown, 1);
    // An expired inhibition is no longer drawn.
    let mut late = scene(&st, &inh, &feeds);
    late.now_ns = NOW + 1800 * S;
    let (l, _) = draw(&late);
    assert!(l.polylines.start.is_empty());
    assert!(texts(&l).iter().all(|s| !s.contains("UNTIL")));
}

// REQ: OA-DSP-063
#[test]
fn the_picture_is_frozen_at_the_limit_and_not_one_nanosecond_before() {
    let (st, inh, feeds) = well();
    let mut sc = scene(&st, &inh, &feeds);
    sc.newest_track_ns = Some(NOW - 5 * S + 1);
    assert!(empty(&draw(&sc).0));
    sc.newest_track_ns = Some(NOW - 5 * S);
    let (l, stats) = draw(&sc);
    assert!(stats.frozen);
    assert_eq!(
        texts(&l),
        ["PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 5.0S"]
    );
    sc.newest_track_ns = Some(NOW - 73_456_000_000);
    assert_eq!(
        texts(&draw(&sc).0),
        ["PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 73.4S"]
    );
    // No update at all is frozen too.
    sc.newest_track_ns = None;
    assert_eq!(
        texts(&draw(&sc).0),
        ["PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN"]
    );
    // Not a usable limit.
    sc.frozen_limit_ns = 0;
    let mut l = list_new(safety_caps()).unwrap();
    assert!(build_safety(&mut l, &proj(), &sc).is_err());
}

// REQ: OA-DSP-064
#[test]
fn a_feed_that_is_slow_or_lost_is_a_banner_line_with_its_age() {
    let (st, inh, mut feeds) = well();
    feeds[0].state = FeedState::Slow { age_ms: 3200 };
    feeds[1].state = FeedState::Lost { age_ms: 31_050 };
    let sc = scene(&st, &inh, &feeds);
    let (l, stats) = draw(&sc);
    assert_eq!(stats.feeds_shown, 2);
    assert_eq!(
        texts(&l),
        [
            "FEED ADSB SLOW - REPORT TO TECHNICIAN, AGE 3.2S",
            "FEED ASR9 LOST - REPORT TO TECHNICIAN, AGE 31.0S"
        ]
    );
    assert!(l.texts.colour.iter().all(|&c| c == pal::ALERT));
    // More feeds than the display lists is refused, not cut.
    let many = vec![feeds[0]; MAX_FEEDS + 1];
    let sc = scene(&st, &inh, &many);
    let mut l = list_new(safety_caps()).unwrap();
    assert!(build_safety(&mut l, &proj(), &sc).is_err());
}

// REQ: OA-DSP-061, OA-DSP-063, OA-DSP-064
#[test]
fn a_stale_picture_feed_and_net_are_all_announced_then_clear_on_recovery() {
    let mut st = state_table_new(10 * S, 5 * S).unwrap();
    for net in NETS {
        let reported_at = if net == NetId::Msaw {
            NOW - 11 * S
        } else {
            NOW
        };
        state_report(&mut st, net, NetReport::Running, reported_at, NOW).unwrap();
    }
    let inh = Box::new(inhibits_new());
    let mut feeds = vec![FeedStatus {
        name: *b"ADSB\0\0\0\0",
        state: FeedState::Lost { age_ms: 11_000 },
    }];

    let mut outage = scene(&st, &inh, &feeds);
    outage.newest_track_ns = Some(NOW - 11 * S);
    let (l, stats) = draw(&outage);
    assert!(stats.frozen);
    assert_eq!(stats.nets_shown, 1);
    assert_eq!(stats.feeds_shown, 1);
    let outage_lines = texts(&l);
    assert!(outage_lines.contains(&"PICTURE FROZEN - REPORT TO TECHNICIAN, AGE 11.0S".to_string()));
    assert!(outage_lines
        .contains(&"MSAW UNAVAILABLE: STATE STALE - REPORT TO TECHNICIAN, AGE 11S".to_string()));
    assert!(outage_lines.contains(&"FEED ADSB LOST - REPORT TO TECHNICIAN, AGE 11.0S".to_string()));
    assert!(l.texts.colour.iter().all(|&colour| colour == pal::ALERT));

    // Synthetic recovery transition: all inputs are explicitly refreshed together.
    let recovered_at = NOW + S;
    state_report(
        &mut st,
        NetId::Msaw,
        NetReport::Running,
        recovered_at,
        recovered_at,
    )
    .unwrap();
    feeds[0].state = FeedState::Live;
    let mut recovery = scene(&st, &inh, &feeds);
    recovery.now_ns = recovered_at;
    recovery.newest_track_ns = Some(recovered_at);
    assert!(empty(&draw(&recovery).0));
}

// REQ: OA-DSP-065
#[test]
fn the_worst_state_fits_the_capacities_and_the_work_budget() {
    let mut st = state_table_new(10 * S, 5 * S).unwrap();
    for n in NETS {
        state_report(
            &mut st,
            n,
            NetReport::Degraded {
                reason: Reason::AltimeterRefused,
                area: Area::Polygon(u32::MAX),
                count: u32::MAX,
            },
            NOW,
            NOW,
        )
        .unwrap();
    }
    let mut inh = Box::new(inhibits_new());
    let mut cfg = inhibit_config_none();
    cfg.max_duration_ns = [Some(3600 * S); NET_COUNT];
    cfg.max_start_ahead_ns = Some(3600 * S);
    cfg.max_extent_e7 = Some(100_000_000);
    // A 32-vertex convex ring.
    let ring: Vec<Vertex> = (0..32)
        .map(|k| {
            let a = f64::from(k) * core::f64::consts::TAU / 32.0;
            (
                ORD.0 + (a.sin() * 1_000_000.0) as i32,
                ORD.1 + (a.cos() * 1_000_000.0) as i32,
            )
        })
        .collect();
    for k in 0..INHIBIT_CAP {
        let r = InhibitRequest {
            net: NETS[k % 4],
            vertices: &ring,
            alt_low_ft: 0,
            alt_high_ft: 99_999,
            start_ns: NOW - S,
            end_ns: NOW + 1000 * S,
            reason: "0123456789ABCDEF0123456789ABCDEF",
            author: "ABCDEFGHIJKLMNOPQRSTUVWX",
        };
        inhibit_create(&mut inh, &cfg, &r, NOW).unwrap();
    }
    let feeds = vec![
        FeedStatus {
            name: *b"ABCDEFGH",
            state: FeedState::Lost { age_ms: u32::MAX },
        };
        MAX_FEEDS
    ];
    let mut sc = scene(&st, &inh, &feeds);
    sc.newest_track_ns = None;
    assert!(safety_work_charge(&sc) <= MAX_SAFETY_WORK as u128);
    let (l, stats) = draw(&sc);
    assert_eq!(stats.inhibitions_drawn as usize, INHIBIT_CAP);
    assert_eq!(stats.banner_lines as usize, 1 + 4 + MAX_FEEDS);
    assert_eq!(stats.text_clipped, 0, "{:?}", texts(&l));
    // The huge numbers are capped, the line whole.
    assert!(texts(&l).contains(
        &"CONFLICT ALERT DEGRADED: ALTIMETER REFUSED - REPORT TO TECHNICIAN, AREA 999999+, COUNT 999999+, AGE 0S, INH 16"
            .to_string()
    ));
    assert!(!l.faulted);
    // The frame draws.
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 3200,
    };
    let mut buf = vec![0u8; frame_len(&spec)];
    rasterize(&l, &spec, &mut buf).unwrap();
}

// REQ: OA-DSP-066
#[test]
fn utc_time_is_civil_time_from_the_epoch() {
    assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0));
    assert_eq!(utc_parts(-1), (1969, 12, 31, 23, 59));
    assert_eq!(utc_parts(1_709_164_800 * S), (2024, 2, 29, 0, 0));
    assert_eq!(utc_parts(1_709_251_199 * S), (2024, 2, 29, 23, 59));
    assert_eq!(utc_parts(951_782_400 * S), (2000, 2, 29, 0, 0));
    assert_eq!(utc_parts(4_102_444_799 * S), (2099, 12, 31, 23, 59));
    assert_eq!(utc_parts(NOW + 1800 * S), (2026, 11, 19, 14, 30));
    let _ = utc_parts(i64::MIN);
    let _ = utc_parts(i64::MAX);
}

// REQ: OA-DSP-067
#[test]
fn a_track_update_dated_after_now_is_never_fresh() {
    let (st, inh, feeds) = well();
    let mut sc = scene(&st, &inh, &feeds);
    sc.newest_track_ns = Some(NOW + 1);
    let (l, stats) = draw(&sc);
    assert!(stats.time_inconsistent && !stats.frozen);
    assert_eq!(
        texts(&l),
        ["PICTURE TIME INCONSISTENT - REPORT TO TECHNICIAN"]
    );
    sc.newest_track_ns = Some(i64::MAX);
    assert_eq!(
        texts(&draw(&sc).0),
        ["PICTURE TIME INCONSISTENT - REPORT TO TECHNICIAN"]
    );
    // Exactly now is fresh.
    sc.newest_track_ns = Some(NOW);
    assert!(empty(&draw(&sc).0));
}

// REQ: OA-DSP-068
#[test]
fn a_loss_in_the_safety_record_is_a_banner_line_and_marks_the_net() {
    let (mut st, mut inh, feeds) = well();
    let mut cfg = inhibit_config_none();
    cfg.max_duration_ns = [Some(3600 * S); NET_COUNT];
    cfg.max_start_ahead_ns = Some(3600 * S);
    cfg.max_extent_e7 = Some(100_000_000);
    let r = InhibitRequest {
        net: NetId::Msaw,
        vertices: &SQUARE,
        alt_low_ft: 0,
        alt_high_ft: 3000,
        start_ns: NOW - S,
        end_ns: NOW + 100 * S,
        reason: "TEST",
        author: "SUP",
    };
    inhibit_create(&mut inh, &cfg, &r, NOW - S).unwrap();
    for k in 0..(SUPPRESSED_CAP + 2) {
        inhibit_suppress(
            &mut inh,
            NetId::Msaw,
            ORD.0,
            ORD.1,
            Some(100),
            NOW + k as i64,
        );
    }
    // A refused backdated report counts too.
    assert!(state_report(&mut st, NetId::Msaw, NetReport::Running, NOW - 5 * S, NOW).is_err());
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert!(stats.record_incomplete);
    let t = texts(&l);
    assert!(
        t.contains(&"SAFETY RECORD INCOMPLETE - REPORT TO TECHNICIAN: SUPP 2, REJ 1".to_string()),
        "{t:?}"
    );
    assert!(
        t.iter().any(|s| s.starts_with(
            "MSAW DEGRADED: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN, WHOLE, COUNT 2"
        )),
        "{t:?}"
    );
    // The record line comes before the net lines.
    let at = |p: &str| t.iter().position(|s| s.starts_with(p)).unwrap();
    assert!(at("SAFETY RECORD") < at("MSAW DEGRADED"));
    // Expired inhibitions waiting for a full event log are counted too.
    let (st, mut inh, feeds) = well();
    let mut ev = [Event {
        time_ns: 0,
        id: 0,
        kind: EventKind::Created,
        subject: Subject::Net(NetId::Msaw),
        by: [0; AUTHOR_BYTES],
    }; 1];
    let mut r2 = r;
    r2.end_ns = NOW + 1;
    while events_len(&inh) + 2 < EVENT_CAP {
        inhibit_create(&mut inh, &cfg, &r2, NOW - S).unwrap();
        let first = inhibits_slice(&inh)[0].id;
        inhibit_remove(&mut inh, first, "SUP", NOW - S).unwrap();
    }
    inhibit_create(&mut inh, &cfg, &r2, NOW - S).unwrap();
    inhibit_create(&mut inh, &cfg, &r2, NOW - S).unwrap();
    assert_eq!(events_len(&inh), EVENT_CAP);
    assert_eq!(inhibit_expire(&mut inh, NOW + 2), 0);
    let mut sc = scene(&st, &inh, &feeds);
    sc.now_ns = NOW + 2;
    sc.newest_track_ns = Some(NOW + 1);
    let (l, _) = draw(&sc);
    assert!(
        texts(&l).contains(&"SAFETY RECORD INCOMPLETE - REPORT TO TECHNICIAN: EXP 2".to_string()),
        "{:?}",
        texts(&l)
    );
    let _ = events_take(&mut inh, &mut ev);
}

// REQ: OA-DSP-069
#[test]
fn a_failed_build_still_draws_the_net_lines_and_an_error_line() {
    let (mut st, inh, feeds) = well();
    state_report(
        &mut st,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::InputMissing,
        },
        NOW,
        NOW,
    )
    .unwrap();
    let mut sc = scene(&st, &inh, &feeds);
    sc.frozen_limit_ns = 0;
    let mut l = list_new(safety_caps()).unwrap();
    assert!(build_safety(&mut l, &proj(), &sc).is_err());
    assert!(!l.faulted);
    assert_eq!(
        texts(&l),
        [
            "SAFETY DISPLAY ERROR - REPORT TO TECHNICIAN: 1",
            "MSAW UNAVAILABLE: INPUT MISSING - REPORT TO TECHNICIAN, AGE 0S"
        ]
    );
    // A list with no room faults: nothing more can be drawn, and the error is returned.
    let mut tiny = list_new(ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 0,
        text_bytes: 0,
    })
    .unwrap();
    let sc = scene(&st, &inh, &feeds);
    assert!(build_safety(&mut tiny, &proj(), &sc).is_err());
}

// REQ: OA-DSP-070
#[test]
fn a_banner_that_does_not_fit_the_frame_says_how_many_states_are_not_shown() {
    let (mut st, inh, mut feeds) = well();
    for n in NETS {
        state_report(
            &mut st,
            n,
            NetReport::Unavailable {
                reason: Reason::Maintenance,
            },
            NOW,
            NOW,
        )
        .unwrap();
    }
    feeds[0].state = FeedState::Lost { age_ms: 1000 };
    let small = projection_new(ORD.0, ORD.1, 20.0, 800, 200, LEGEND_STRIP_PX).unwrap();
    let mut l = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut l, &small, &scene(&st, &inh, &feeds)).unwrap();
    let t = texts(&l);
    // 200 - 104 - 8 - 48 = 40 pixels: two rows.
    assert_eq!(t.len(), 2, "{t:?}");
    assert!(t[0].starts_with("CONFLICT ALERT UNAVAILABLE"));
    assert_eq!(t[1], "+4 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN");
    assert_eq!(stats.banner_hidden, 4);
    // On a full frame all five lines are shown and no such line.
    let t = texts(&draw(&scene(&st, &inh, &feeds)).0);
    assert_eq!(t.len(), 5);
}

// REQ: OA-DSP-071
#[test]
fn targets_under_the_opaque_banner_are_counted_on_it() {
    let (mut st, inh, feeds) = well();
    state_report(
        &mut st,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::Maintenance,
        },
        NOW,
        NOW,
    )
    .unwrap();
    let p = proj();
    let mut set = targets_new(4).unwrap();
    // The banner is at the top left under the strip; put two targets there and one far away.
    let under =
        oa_display::project::unproject(&p, 16 * 20, 16 * (LEGEND_STRIP_PX as i32 + 12)).unwrap();
    for (la, lo) in [under, (under.0, under.1 + 1), ORD] {
        let mut t = target();
        t.lat_e7 = la;
        t.lon_e7 = lo;
        targets_push(&mut set, &t).unwrap();
    }
    let mut sc = scene(&st, &inh, &feeds);
    sc.targets = &set;
    let (l, stats) = draw(&sc);
    assert_eq!(stats.targets_under_banner, 2);
    assert!(
        texts(&l).contains(&"TARGETS UNDER BANNER - REPORT TO TECHNICIAN: 2".to_string()),
        "{:?}",
        texts(&l)
    );
    // None under it: no such line.
    let mut empty_set = targets_new(1).unwrap();
    targets_push(&mut empty_set, &target()).unwrap();
    sc.targets = &empty_set;
    assert_eq!(texts(&draw(&sc).0).len(), 1);
}

// Mutation killed: banner_draw's exact-fit guard changes from `b.n < fit` to `b.n <= fit`.
// REQ: OA-DSP-071
#[test]
fn exact_fit_banner_counts_hidden_targets_without_adding_an_overflow_row() {
    let (states, inhibits, mut feeds) = well();
    feeds[0].state = FeedState::Slow { age_ms: 1_000 };
    feeds[1].state = FeedState::Lost { age_ms: 2_000 };
    let projection = projection_new(ORD.0, ORD.1, 20.0, 800, 200, LEGEND_STRIP_PX).unwrap();
    let (lat_e7, lon_e7) = unproject(&projection, 20 * 16, 116 * 16).unwrap();
    let mut targets = targets_new(1).unwrap();
    let mut hidden = target();
    hidden.lat_e7 = lat_e7;
    hidden.lon_e7 = lon_e7;
    targets_push(&mut targets, &hidden).unwrap();
    let mut context = scene(&states, &inhibits, &feeds);
    context.targets = &targets;

    let mut list = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut list, &projection, &context).unwrap();
    let rendered = texts(&list);
    assert_eq!(stats.banner_lines, 2);
    assert_eq!(stats.targets_under_banner, 1);
    assert!(rendered.iter().any(|line| line.contains("ADSB SLOW")));
    assert!(rendered.iter().any(|line| line.contains("ASR9 LOST")));
    assert!(!rendered
        .iter()
        .any(|line| line.starts_with("TARGETS UNDER BANNER - REPORT TO TECHNICIAN:")));
    assert_eq!(list.rects.y0, vec![108 * 16]);
    assert_eq!(list.rects.y1, vec![144 * 16]);
}

// A full banner that adds no counting row is counted against the box it has, not the taller one
// the counting row would make: a target in the row below it is under the taller box only.
// Mutations killed: the count of the banner as it stands taken from the box of one more row, or
// from the count made for that taller box.
// REQ: OA-DSP-071
#[test]
fn a_full_banner_counts_the_targets_under_its_own_box_and_not_under_one_more_row() {
    let (states, inhibits, mut feeds) = well();
    feeds[0].state = FeedState::Slow { age_ms: 1_000 };
    feeds[1].state = FeedState::Lost { age_ms: 2_000 };
    let projection = projection_new(ORD.0, ORD.1, 20.0, 800, 200, LEGEND_STRIP_PX).unwrap();
    for (y_px, expected_under) in [(116, 1), (152, 0)] {
        let (lat_e7, lon_e7) = unproject(&projection, 20 * 16, y_px * 16).unwrap();
        let mut targets = targets_new(1).unwrap();
        let mut one = target();
        one.lat_e7 = lat_e7;
        one.lon_e7 = lon_e7;
        targets_push(&mut targets, &one).unwrap();
        let mut context = scene(&states, &inhibits, &feeds);
        context.targets = &targets;
        let mut list = list_new(safety_caps()).unwrap();
        let stats = build_safety(&mut list, &projection, &context).unwrap();
        assert_eq!(stats.banner_lines, 2, "{y_px}");
        assert_eq!(stats.targets_under_banner, expected_under, "{y_px}");
        assert_eq!(list.rects.y1, vec![144 * 16], "{y_px}");
    }
}

// Mutations killed: remove `inhibition_areas_line` output, or reverse the
// `inhibitions_unplaced > 0` consumer condition.
// REQ: OA-DSP-071
#[test]
fn unprojectable_inhibition_is_reported_in_the_rendered_safety_banner() {
    let (states, mut inhibits, feeds) = well();
    let projection = projection_new(0, 0, 20.0, 800, 600, LEGEND_STRIP_PX).unwrap();
    // The projection scales longitude by its ellipsoid factor; this is its actual antipode.
    let antipode = (0, -1_793_964_941);
    assert!(project(&projection, antipode.0, antipode.1).is_none());

    {
        let clear_context = scene(&states, &inhibits, &feeds);
        let mut clear_list = list_new(safety_caps()).unwrap();
        let clear_stats = build_safety(&mut clear_list, &projection, &clear_context).unwrap();
        assert_eq!(clear_stats.inhibitions_unplaced, 0);
        assert!(texts(&clear_list)
            .iter()
            .all(|line| !line.starts_with("INHIBITION AREAS NOT DRAWN - REPORT TO TECHNICIAN:")));
    }

    let vertices = [
        antipode,
        (antipode.0 + 1_000, antipode.1),
        (antipode.0 + 1_000, antipode.1 + 1_000),
        (antipode.0, antipode.1 + 1_000),
    ];
    let mut config = inhibit_config_none();
    config.max_duration_ns[net_index(NetId::Msaw)] = Some(3600 * S);
    config.max_start_ahead_ns = Some(3600 * S);
    config.max_extent_e7 = Some(100_000);
    let request = InhibitRequest {
        net: NetId::Msaw,
        vertices: &vertices,
        alt_low_ft: 0,
        alt_high_ft: 3000,
        start_ns: NOW - S,
        end_ns: NOW + 100 * S,
        reason: "TEST AREA",
        author: "SUP TEST",
    };
    inhibit_create(&mut inhibits, &config, &request, NOW).unwrap();
    let context = scene(&states, &inhibits, &feeds);

    let mut list = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut list, &projection, &context).unwrap();
    assert_eq!(stats.inhibitions_unplaced, 1);
    assert!(texts(&list)
        .iter()
        .any(|line| line == "INHIBITION AREAS NOT DRAWN - REPORT TO TECHNICIAN: 1"));
}

// Mutation killed: move or resize the banner box, or omit its prospective counting row.
// REQ: OA-DSP-071
#[test]
fn banner_bounds_count_only_targets_inside_its_full_rendered_box() {
    for (screen, expected_under) in [
        ((8, 116), true),
        ((3, 116), false),
        ((452, 116), true),
        ((728, 116), true),
        ((740, 116), false),
        ((20, 140), true),
        ((20, 145), false),
    ] {
        let (list, stats) = draw_msaw_fault_at_screen(screen);
        assert_eq!(stats.targets_under_banner > 0, expected_under, "{screen:?}");
        assert_eq!(
            texts(&list)
                .iter()
                .any(|line| line.starts_with("TARGETS UNDER BANNER - REPORT TO TECHNICIAN:")),
            expected_under,
            "{screen:?}"
        );
    }
}

fn also_status(net: NetId, items: &[(Reason, u32)]) -> NetStatus {
    NetStatus {
        net,
        state: NetState::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Whole,
            count: 1,
        },
        inhibitions: 0,
        age_ns: Some(0),
        also: AlsoReasons::of(items),
    }
}

fn also_text(s: &NetStatus) -> (bool, String) {
    let mut b = oa_display::text::text_new();
    let any = net_also_line(&mut b, s);
    (any, oa_display::text::text_str(&b).to_string())
}

// REQ: OA-SAF-024
#[test]
fn every_degraded_reason_of_a_net_is_on_the_banner_beside_its_own_line() {
    let (mut states, inhibits, feeds) = well();
    state_report(
        &mut states,
        NetId::Msaw,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Whole,
            count: 7,
        },
        NOW,
        NOW,
    )
    .unwrap();
    state_latch(&mut states, NetId::Msaw, Reason::SuppressionLogFull, 5);
    state_latch(&mut states, NetId::Msaw, Reason::ObstacleRejected, 9);
    let (l, stats) = draw(&scene(&states, &inhibits, &feeds));
    let shown = texts(&l);
    // The net's own line, then the line of the others in code order, then nothing else.
    assert_eq!(
        shown,
        vec![
            "MSAW DEGRADED: BUDGET EXCEEDED - REPORT TO TECHNICIAN, WHOLE, COUNT 7, AGE 0S".to_string(),
            "MSAW ALSO: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN 5, OBSTACLES REJECTED - REPORT TO TECHNICIAN 9".to_string(),
        ]
    );
    assert_eq!((stats.nets_shown, stats.banner_lines), (1, 2));
    // A running net with a standing reason only: its own line names the first, the also line
    // the second.
    let (mut states, inhibits, feeds) = well();
    state_latch(&mut states, NetId::Msaw, Reason::ObstacleOutOfDate, 1);
    state_latch(&mut states, NetId::Msaw, Reason::ObstacleRejected, 12);
    let (l, _) = draw(&scene(&states, &inhibits, &feeds));
    assert_eq!(
        texts(&l),
        vec![
            "MSAW DEGRADED: OBSTACLES REJECTED - REPORT TO TECHNICIAN, WHOLE, COUNT 12, AGE 0S"
                .to_string(),
            "MSAW ALSO: OBSTACLE OUT OF DATE - REPORT TO TECHNICIAN 1".to_string(),
        ]
    );
}

// REQ: OA-SAF-024
#[test]
fn the_also_line_is_held_to_its_width_and_says_how_many_it_left_out() {
    // No other reason: no line.
    assert_eq!(
        also_text(&also_status(NetId::Msaw, &[])),
        (false, String::new())
    );
    // A count of zero is not in force.
    assert_eq!(
        also_text(&also_status(NetId::Msaw, &[(Reason::Maintenance, 0)])),
        (false, String::new())
    );
    // "MSAW ALSO: " is 11 characters; "SUPPRESSION LOG FULL - REPORT TO TECHNICIAN n" is 43 + 1 +
    // digits, then each further entry is 2 + text + 1 + digits. With a 5-digit count and a 4-digit
    // one (DEVELOPMENT SETTINGS - REPORT TO TECHNICIAN is 43 too) the line is 11 + 49 + 50 = 110:
    // at the limit (119 less the 9-character tail), so both are written. A 5-digit second count
    // makes it 111: it is left out, and the tail says one.
    let two = |c1: u32, c2: u32| {
        also_status(
            NetId::Msaw,
            &[
                (Reason::SuppressionLogFull, c1),
                (Reason::DevelopmentParameters, c2),
            ],
        )
    };
    let (_, line) = also_text(&two(99_999, 9_999));
    assert_eq!(
        line,
        "MSAW ALSO: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN 99999, DEVELOPMENT SETTINGS - REPORT TO TECHNICIAN 9999"
    );
    assert_eq!(line.len(), 110);
    let (_, line) = also_text(&two(99_999, 0));
    assert_eq!(
        line,
        "MSAW ALSO: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN 99999"
    );
    let (_, line) = also_text(&two(99_999, 99_999));
    assert_eq!(
        line,
        "MSAW ALSO: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN 99999 +1 MORE"
    );
    // One under the limit (a 3-digit second count instead of 4).
    let (_, line) = also_text(&two(99_999, 999));
    assert_eq!(line.len(), 109);
    assert!(line.ends_with("TECHNICIAN 999"), "{line}");
    // A count over the display cap is written as the cap and a plus.
    let (_, line) = also_text(&also_status(
        NetId::Msaw,
        &[(Reason::Maintenance, u32::MAX)],
    ));
    assert_eq!(
        line,
        "MSAW ALSO: MAINTENANCE - REPORT TO TECHNICIAN 999999+"
    );
    // Every reason at the largest count: the other reasons are counted in the tail, and the
    // longest net name still gives a line within the 119 characters of a reserved row.
    let all: Vec<(Reason, u32)> = REASONS.iter().map(|&r| (r, u32::MAX)).collect();
    for net in NETS {
        let (any, line) = also_text(&also_status(net, &all));
        assert!(any);
        assert!(line.len() <= 119, "{line}");
        assert!(line.ends_with(" MORE"), "{line}");
    }
    let (_, line) = also_text(&also_status(NetId::AreaProximity, &all));
    assert_eq!(
        line,
        "AREA PROXIMITY ALSO: BUDGET EXCEEDED - REPORT TO TECHNICIAN 999999+ +15 MORE"
    );
    // "AREA PROXIMITY ALSO: " is 21 and the first reason 46, so the second (50) would make 117, over
    // the 110: one fits and fifteen are counted. "MSAW ALSO: " is 11, so 11 + 46 + 50 = 107 holds
    // two and counts fourteen, and the tail " +14 MORE" makes 116.
    let (_, line) = also_text(&also_status(NetId::Msaw, &all));
    assert_eq!(
        line,
        "MSAW ALSO: BUDGET EXCEEDED - REPORT TO TECHNICIAN 999999+, ALTIMETER REFUSED - REPORT TO TECHNICIAN 999999+ +14 MORE"
    );
    assert_eq!(line.len(), 107 + 9);
}

// Derivation: with the step on each reason the ALSO line holds 110 characters and the tail
// (" +15 MORE", 9) the rest of the 119. "MSAW ALSO: " is 11, "TERRAIN NOT LOADED - REPORT TO
// TECHNICIAN" 41 and " 35" 3, so the line is 55. On a full line "BUDGET EXCEEDED - REPORT TO
// TECHNICIAN 999999" is 38 + 7 = 45 and ", ALTIMETER REFUSED - REPORT TO TECHNICIAN 999999" is 2 + 40
// + 7 = 49, making 11 + 45 + 49 = 105; ", TERRAIN NOT LOADED - REPORT TO TECHNICIAN 1" is 2 + 41 +
// 2 = 45 more, 150: over the 110 and over the 128 bytes of the buffer, which then holds the
// separator and the count without the reason, so the entry is not kept, it is left out, and the
// tail says one (105 + 8 = 113).
// REQ: OA-REG-101
#[test]
fn the_terrain_tiles_notice_shows_with_its_count_and_is_counted_when_the_line_is_full() {
    let (any, line) = also_text(&also_status(NetId::Msaw, &[(Reason::TerrainNotLoaded, 35)]));
    assert!(any);
    assert_eq!(
        line,
        "MSAW ALSO: TERRAIN NOT LOADED - REPORT TO TECHNICIAN 35"
    );
    assert_eq!(line.len(), 55);
    // Zero is not in force.
    assert_eq!(
        also_text(&also_status(NetId::Msaw, &[(Reason::TerrainNotLoaded, 0)])),
        (false, String::new())
    );
    // On a full line it is not dropped silently: the tail counts it.
    let (_, line) = also_text(&also_status(
        NetId::Msaw,
        &[
            (Reason::BudgetExceeded, 999_999),
            (Reason::AltimeterRefused, 999_999),
            (Reason::TerrainNotLoaded, 1),
        ],
    ));
    assert_eq!(
        line,
        "MSAW ALSO: BUDGET EXCEEDED - REPORT TO TECHNICIAN 999999, ALTIMETER REFUSED - REPORT TO TECHNICIAN 999999 +1 MORE"
    );
    assert_eq!(line.len(), 105 + 8);
}

// REQ: OA-SAF-024
#[test]
fn the_banner_has_room_for_a_second_line_for_every_net() {
    // Picture 1, record 1, the four nets 4 and their "also" lines 4, the probe's two lines 2,
    // eight feeds 8, the unplaced areas 1, the "more states" line 1 and the two statuses of a
    // display that does not present what it was sent 2: 24.
    assert_eq!(MAX_BANNER_LINES, 24);
    // One more text than the labels and lines: the `NOT PROVIDED` status line (this is 88 plus 1).
    assert_eq!(safety_caps().texts, INHIBIT_CAP + 24 + 1);
    // The work bound covers every one of those lines at 128 bytes each, with 64 inhibitions of 32
    // vertices (33 with the closing one): 64 * 33 + (64 + 24) * 128 = 2112 + 11264.
    assert_eq!(MAX_SAFETY_WORK, 13_376);
    // Every net degraded with another reason beside it, every feed lost and a frozen picture:
    // the whole banner builds without error and counts each net once.
    let (mut states, inhibits, mut feeds) = well();
    for net in NETS {
        state_report(
            &mut states,
            net,
            NetReport::Degraded {
                reason: Reason::BudgetExceeded,
                area: Area::Whole,
                count: 1,
            },
            NOW,
            NOW,
        )
        .unwrap();
        state_latch(&mut states, net, Reason::SuppressionLogFull, 2);
    }
    feeds.clear();
    for i in 0..MAX_FEEDS {
        feeds.push(FeedStatus {
            name: [b'F', b'0' + i as u8, 0, 0, 0, 0, 0, 0],
            state: FeedState::Lost { age_ms: 60_000 },
        });
    }
    let sc = scene(&states, &inhibits, &feeds);
    assert!(safety_work_charge(&sc) <= MAX_SAFETY_WORK as u128);
    let mut l = list_new(safety_caps()).unwrap();
    let stats = build_safety(&mut l, &proj(), &sc).unwrap();
    assert_eq!(stats.nets_shown, 4);
    assert!(texts(&l).iter().filter(|t| t.contains(" ALSO: ")).count() >= 1);
}
/// CONFLICT ALERT and MSAW report running; area proximity and approach path never report.
fn two_provided() -> (StateTable, Box<InhibitTable>, Vec<FeedStatus>) {
    let (_, inh, feeds) = well();
    let mut st = state_table_new(10 * S, 5 * S).unwrap();
    for n in [NetId::ConflictAlert, NetId::Msaw] {
        state_report(&mut st, n, NetReport::Running, NOW, NOW).unwrap();
    }
    (st, inh, feeds)
}

fn report(st: &mut StateTable, net: NetId, rep: NetReport) {
    state_report(st, net, rep, NOW, NOW).unwrap();
}

fn degraded_msaw() -> NetReport {
    NetReport::Degraded {
        reason: Reason::AltitudeMissing,
        area: Area::Whole,
        count: 4,
    }
}

fn unavailable_ca() -> NetReport {
    NetReport::Unavailable {
        reason: Reason::InputMissing,
    }
}

const NOT_PROVIDED_BOTH: &str =
    "NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH";

fn rows_on_layer(l: &DisplayList, layer: u8) -> Vec<String> {
    texts(l)
        .into_iter()
        .enumerate()
        .filter(|&(i, _)| l.texts.layer[i] == layer)
        .map(|(_, text)| text)
        .collect()
}

// Mutation killed: let the two unimplemented functions take banner rows, or name them twice.
// REQ: OA-DSP-089
#[test]
fn functions_never_reported_by_this_build_take_no_row_and_are_named_once() {
    let (st, inh, feeds) = two_provided();
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    // Expected: no banner at all (CA and MSAW run, the picture is fresh) and one status line.
    assert_eq!((stats.banner_lines, stats.nets_shown), (0, 0));
    assert_eq!(stats.not_provided, 2);
    assert!(rows_on_layer(&l, LAYER_BANNER).is_empty());
    assert!(l.rects.x0.is_empty(), "no banner box");
    assert_eq!(texts(&l), [NOT_PROVIDED_BOTH]);
    // Bottom left, two notice rows above the first notice row: x = 8 px, y = 600 - (22 + 2 * 14)
    // = 550 px, in sixteenths; the normal text colour, not the alert colour (nothing is faulty).
    assert_eq!((l.texts.x[0], l.texts.y[0]), (8 * 16, 550 * 16));
    assert_eq!(l.texts.colour[0], pal::TEXT);
    assert_eq!(l.texts.layer[0], LAYER_STATUS_NOTE);
    assert_eq!(l.texts.align[0], ALIGN_LEFT);

    // One of the two reporting: only the other is named.
    let (mut st, inh, feeds) = two_provided();
    report(&mut st, NetId::AreaProximity, NetReport::Running);
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert_eq!(
        texts(&l),
        ["NOT PROVIDED - REPORT TO TECHNICIAN: APPROACH PATH"]
    );
    assert_eq!(stats.not_provided, 1);
    report(&mut st, NetId::ApproachPath, NetReport::Running);
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert!(empty(&l), "every function reports and runs: nothing drawn");
    assert_eq!(stats.not_provided, 0);
}

// Mutation killed: hide a real condition of an unimplemented function behind the status line.
// REQ: OA-DSP-089
#[test]
fn an_unimplemented_function_that_reports_or_is_inhibited_keeps_its_banner_row() {
    // Area proximity reports degraded: a real condition, so it takes a row and is not listed.
    let (mut st, inh, feeds) = two_provided();
    report(
        &mut st,
        NetId::AreaProximity,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            area: Area::Whole,
            count: 1,
        },
    );
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert_eq!(stats.nets_shown, 1);
    assert_eq!(stats.not_provided, 1);
    assert_eq!(
        rows_on_layer(&l, LAYER_BANNER),
        ["AREA PROXIMITY DEGRADED: INPUT MISSING - REPORT TO TECHNICIAN, WHOLE, COUNT 1, AGE 0S"]
    );
    assert_eq!(
        rows_on_layer(&l, LAYER_STATUS_NOTE),
        ["NOT PROVIDED - REPORT TO TECHNICIAN: APPROACH PATH"]
    );

    // Approach path never reported but has an inhibition in force: the inhibition is real.
    let (st, mut inh, feeds) = two_provided();
    let mut cfg = inhibit_config_none();
    cfg.max_duration_ns[net_index(NetId::ApproachPath)] = Some(3600 * S);
    cfg.max_start_ahead_ns = Some(3600 * S);
    cfg.max_extent_e7 = Some(100_000_000);
    let r = InhibitRequest {
        net: NetId::ApproachPath,
        vertices: &SQUARE,
        alt_low_ft: 0,
        alt_high_ft: 3000,
        start_ns: NOW - 60 * S,
        end_ns: NOW + 1800 * S,
        reason: "TEST",
        author: "SUP",
    };
    inhibit_create(&mut inh, &cfg, &r, NOW - 60 * S).unwrap();
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert_eq!(stats.nets_shown, 1);
    assert_eq!(stats.not_provided, 1);
    assert_eq!(
        rows_on_layer(&l, LAYER_BANNER),
        ["APPROACH PATH UNAVAILABLE: NEVER REPORTED - REPORT TO TECHNICIAN, AGE --, INH 1"]
    );
    assert_eq!(
        rows_on_layer(&l, LAYER_STATUS_NOTE),
        ["NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY"]
    );
}

// Mutation killed: a real condition hidden behind the two unimplemented functions, an order that
// puts a degraded net before an unavailable one, or a missing overflow line.
// REQ: OA-DSP-089
#[test]
fn one_two_and_three_real_conditions_show_most_severe_first_with_overflow_counted() {
    let regional_inset = oa_display::status_strip::regional_status_plan()
        .unwrap()
        .top_inset_px();
    let reserved = projection_new(ORD.0, ORD.1, 20.0, 800, 600, regional_inset).unwrap();
    let banner = |st: &StateTable, feeds: &[FeedStatus]| {
        let (_, inh, _) = well();
        let mut l = list_new(safety_caps()).unwrap();
        let stats =
            build_safety_in_reserved_header(&mut l, &reserved, &scene(st, &inh, feeds)).unwrap();
        (
            rows_on_layer(&l, LAYER_BANNER),
            rows_on_layer(&l, LAYER_STATUS_NOTE),
            stats,
        )
    };
    let msaw = "MSAW DEGRADED: ALTITUDE MISSING - REPORT TO TECHNICIAN, WHOLE, COUNT 4, AGE 0S";
    let ca = "CONFLICT ALERT UNAVAILABLE: INPUT MISSING - REPORT TO TECHNICIAN, AGE 0S";
    let slow = [FeedStatus {
        name: *b"RADAR1\0\0",
        state: FeedState::Slow { age_ms: 6_000 },
    }];

    // One real condition: one row, no overflow line, both functions named.
    let (mut st, _, feeds) = two_provided();
    report(&mut st, NetId::Msaw, degraded_msaw());
    let (rows, notes, stats) = banner(&st, &feeds);
    assert_eq!(rows, [msaw]);
    assert_eq!(notes, [NOT_PROVIDED_BOTH]);
    assert_eq!((stats.banner_lines, stats.banner_hidden), (1, 0));

    // Two: both fit the two-row header; the unavailable net is first although it comes first in
    // net order too, so the order is pinned by the next case; the degraded one is second.
    report(&mut st, NetId::ConflictAlert, unavailable_ca());
    let (rows, notes, stats) = banner(&st, &feeds);
    assert_eq!(rows, [ca, msaw]);
    assert_eq!(notes, [NOT_PROVIDED_BOTH]);
    assert_eq!((stats.banner_lines, stats.banner_hidden), (2, 0));

    // Severity beats net order: MSAW unavailable and conflict alert degraded reads MSAW first.
    let (mut swapped, _, _) = two_provided();
    report(
        &mut swapped,
        NetId::ConflictAlert,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Whole,
            count: 1,
        },
    );
    report(
        &mut swapped,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::InputMissing,
        },
    );
    let (rows, ..) = banner(&swapped, &feeds);
    assert_eq!(
        rows,
        [
            "MSAW UNAVAILABLE: INPUT MISSING - REPORT TO TECHNICIAN, AGE 0S",
            "CONFLICT ALERT DEGRADED: BUDGET EXCEEDED - REPORT TO TECHNICIAN, WHOLE, COUNT 1, AGE 0S",
        ]
    );

    // Three (the slow feed is the third): two rows would hide one, so the second row says how
    // many are not shown; the most severe is the first row.
    let (rows, notes, stats) = banner(&st, &slow);
    assert_eq!(
        rows,
        [ca, "+2 MORE STATES NOT SHOWN - REPORT TO TECHNICIAN"]
    );
    assert_eq!(notes, [NOT_PROVIDED_BOTH]);
    assert_eq!((stats.banner_lines, stats.banner_hidden), (2, 2));
    // The same three in the roomy legacy banner all show, unavailable, degraded, then the feed.
    let (_, inh, _) = well();
    let (l, stats) = draw(&scene(&st, &inh, &slow));
    assert_eq!(
        rows_on_layer(&l, LAYER_BANNER),
        [
            ca,
            msaw,
            "FEED RADAR1 SLOW - REPORT TO TECHNICIAN, AGE 6.0S"
        ]
    );
    assert_eq!(stats.banner_hidden, 0);
}

// Mutation killed: the data age keeps the last receipt time but never ages it, a limit that is
// hard coded, or a boundary one step off.
// REQ: OA-DSP-092
#[test]
fn data_time_and_age_turn_alert_at_the_frozen_limit_and_not_before() {
    let mut l = list_new(safety_caps()).unwrap();
    let limit = 5 * S;
    // NOW is 14:00:00 UTC. At the limit the data is 5.000000000 s old: whole seconds read 5 and the
    // age is in the alert colour; one nanosecond under it reads 4 and is the normal colour; one
    // over reads 5 and is alert.
    for (data, text, alert) in [
        (NOW - limit, "DATA 13:59:55 AGE 5 S", true),
        (NOW - limit + 1, "DATA 13:59:55 AGE 4 S", false),
        (NOW - limit - 1, "DATA 13:59:54 AGE 5 S", true),
        (NOW, "DATA 14:00:00 AGE 0 S", false),
    ] {
        let drawn = build_data_age(&mut l, &proj(), Some(data), NOW, limit, false).unwrap();
        let i = l.texts.x.len() - 1;
        assert_eq!(texts(&l)[i], text);
        assert_eq!(drawn, alert);
        assert_eq!(
            l.texts.colour[i],
            if alert { pal::ALERT } else { pal::TEXT }
        );
    }
    // 3 h 1 min 1 s old (10 861 s) is far over the limit: the clock and the whole seconds are exact.
    assert!(build_data_age(
        &mut l,
        &proj(),
        Some(NOW - (3 * 3600 + 61) * S),
        NOW,
        limit,
        false
    )
    .unwrap());
    assert_eq!(texts(&l)[l.texts.x.len() - 1], "DATA 10:58:59 AGE 10861 S");
    // Whole seconds round down: 4.999999999 s reads 4 (checked above) and 5.9 s reads 5.
    build_data_age(
        &mut l,
        &proj(),
        Some(NOW - 5_900_000_000),
        NOW,
        limit,
        false,
    )
    .unwrap();
    assert_eq!(texts(&l)[l.texts.x.len() - 1], "DATA 13:59:54 AGE 5 S");
    // Right aligned at the bottom right, one row above the stamp line: x = 800 - 8 = 792 px,
    // y = 600 - (22 + 14) = 564 px, in sixteenths.
    let i = l.texts.x.len() - 1;
    assert_eq!((l.texts.x[i], l.texts.y[i]), (792 * 16, 564 * 16));
    assert_eq!(l.texts.align[i], ALIGN_RIGHT);
    assert_eq!(l.texts.layer[i], LAYER_STATUS_NOTE);
}

// Mutation killed: read a future or missing update as fresh, or a limit that is not honoured.
// REQ: OA-DSP-092
#[test]
fn data_age_with_no_update_or_a_future_update_is_never_fresh_and_a_bad_limit_is_refused() {
    let mut l = list_new(safety_caps()).unwrap();
    // Dated one nanosecond after now: the age is not a number, shown as `--`, in the alert colour.
    assert!(build_data_age(&mut l, &proj(), Some(NOW + 1), NOW, 5 * S, false).unwrap());
    assert_eq!(texts(&l)[0], "DATA 14:00:00 AGE --");
    assert_eq!(l.texts.colour[0], pal::ALERT);
    // No update at all.
    assert!(build_data_age(&mut l, &proj(), None, NOW, 5 * S, false).unwrap());
    assert_eq!(texts(&l)[1], "DATA NONE");
    assert_eq!(l.texts.colour[1], pal::ALERT);
    // The limit comes from the caller: a longer one keeps 5 s old data normal.
    assert!(!build_data_age(&mut l, &proj(), Some(NOW - 5 * S), NOW, 30 * S, false).unwrap());
    assert_eq!(l.texts.colour[2], pal::TEXT);
    assert!(build_data_age(&mut l, &proj(), Some(NOW - 30 * S), NOW, 30 * S, false).unwrap());
    // A zero or negative limit is refused before anything is drawn.
    for bad in [0, -S] {
        let before = l.clone();
        assert!(matches!(
            build_data_age(&mut l, &proj(), Some(NOW), NOW, bad, false),
            Err(DisplayError::BadView(_))
        ));
        assert_eq!(l, before);
    }
}

// Mutation killed: the data age and the banner disagree about when the picture is frozen.
// REQ: OA-DSP-092
#[test]
fn the_data_age_colour_and_the_frozen_banner_change_at_the_same_instant() {
    let (st, inh, feeds) = two_provided();
    for (age, frozen) in [(5 * S - 1, false), (5 * S, true), (5 * S + 1, true)] {
        let mut sc = scene(&st, &inh, &feeds);
        sc.newest_track_ns = Some(NOW - age);
        let (_, stats) = draw(&sc);
        assert_eq!(stats.frozen, frozen);
        assert_eq!(data_age_alert(sc.newest_track_ns, NOW, 5 * S), frozen);
    }
    // Never updated and dated in the future both read as not fresh, as the banner does.
    assert!(data_age_alert(None, NOW, 5 * S));
    assert!(data_age_alert(Some(NOW + 1), NOW, 5 * S));
    assert!(!data_age_alert(Some(NOW), NOW, 5 * S));
}

// Mutation killed: draw the lost-surveillance state small, off centre or not at all.
// REQ: OA-DSP-094
#[test]
fn surveillance_lost_is_drawn_large_and_centred_in_the_scope_area() {
    let mut l = list_new(safety_caps()).unwrap();
    let p = proj();
    build_surveillance_lost(&mut l, &p).unwrap();
    assert_eq!(texts(&l), ["SURVEILLANCE LOST", "REPORT TO TECHNICIAN"]);
    // The step line stands directly under the word: the word's 24 px and a 7 px gap lower, at the
    // banner's 12 px, on the same centre and in the same colour.
    assert_eq!(l.texts.size[1], 12);
    assert_eq!(l.texts.colour[1], pal::ALERT);
    assert_eq!(l.texts.align[1], ALIGN_CENTRE);
    assert_eq!(l.texts.x[1], l.texts.x[0]);
    assert_eq!(l.texts.y[1], l.texts.y[0] + (24 + 7) * 16);
    // At least three times the 7 px mode-row text (and 8 px safety rows).
    assert!(l.texts.size[0] >= 3 * 8);
    assert_eq!(l.texts.size[0], SURVEILLANCE_LOST_SIZE);
    assert_eq!(l.texts.colour[0], pal::ALERT);
    assert_eq!(l.texts.align[0], ALIGN_CENTRE);
    // Centred across 800 px (x = 400) and in the scope area between the 104 px legend strip and
    // the 600 px bottom: the middle is 352 px; the baseline row sits half the 24 px text above.
    assert_eq!(l.texts.x[0], 400 * 16);
    assert_eq!(l.texts.y[0], (352 - 12) * 16);
    // It reaches the pixels in the alert colour inside the scope area, and none above it.
    let spec = FrameSpec {
        width: 800,
        height: 600,
        stride: 3200,
    };
    let mut pixels = vec![0u8; frame_len(&spec)];
    rasterize(&l, &spec, &mut pixels).unwrap();
    let alert = oa_display::palette::bytes_of(pal::ALERT).unwrap();
    let ink: Vec<(usize, usize)> = (0..600usize)
        .flat_map(|y| (0..800usize).map(move |x| (x, y)))
        .filter(|&(x, y)| pixels[y * 3200 + x * 4..y * 3200 + x * 4 + 4] == alert)
        .collect();
    assert!(ink.len() > 500, "large strokes, not a few pixels");
    assert!(ink.iter().all(|&(_, y)| (104..600).contains(&y)));
    let (left, right) = (
        ink.iter().map(|&(x, _)| x).min().unwrap(),
        ink.iter().map(|&(x, _)| x).max().unwrap(),
    );
    assert!(left > 100 && right < 700, "wide but inside the frame");
    assert!(
        (left + right).abs_diff(800) <= 16,
        "ink is centred on x = 400"
    );
}

// Derivation: the word and its step line are one unit 24 + 7 + 12 = 43 px high, so in a 600 px frame the last line it
// fits at is 557. One pixel lower, or with no line given, it's centred: the scope area runs from 104 to 600, its
// middle is 352, less half of 24 is 340. The step line is 31 px under the word's top.
// REQ: OA-DSP-124
#[test]
fn the_lost_notice_goes_where_it_is_asked_while_it_fits_and_is_centred_otherwise() {
    let sizes = oa_display::core::profile::TEXT_SIZES_TODAY;
    for (asked, top) in [
        (None, 340),
        (Some(500), 500),
        (Some(557), 557),
        (Some(558), 340),
        (Some(i32::MAX), 340),
    ] {
        let mut l = list_new(safety_caps()).unwrap();
        oa_display::core::safety::build_surveillance_lost_clear_of(&mut l, &proj(), &sizes, asked)
            .unwrap();
        assert_eq!(texts(&l), ["SURVEILLANCE LOST", "REPORT TO TECHNICIAN"]);
        assert_eq!(
            (l.texts.x[0], l.texts.y[0]),
            (400 * 16, top * 16),
            "{asked:?}"
        );
        assert_eq!(
            (l.texts.x[1], l.texts.y[1]),
            (400 * 16, (top + 31) * 16),
            "{asked:?}"
        );
    }
}

// Mutation killed: refuse a text that fits, or draw one wider than the frame.
// REQ: OA-DSP-094
#[test]
fn surveillance_lost_text_is_refused_when_it_does_not_fit_the_frame() {
    let units = oa_display::font::text_width_units(SURVEILLANCE_LOST_TEXT.len());
    // Width of the text in pixels at its size: grid units scaled by size / cap height (6).
    let needed = u32::try_from(units).unwrap() * u32::from(SURVEILLANCE_LOST_SIZE) / 6;
    for (width, fits) in [(needed, true), (needed - 1, false)] {
        let p = projection_new(ORD.0, ORD.1, 20.0, width, 600, LEGEND_STRIP_PX).unwrap();
        let mut l = list_new(safety_caps()).unwrap();
        let before = l.clone();
        let result = build_surveillance_lost(&mut l, &p);
        assert_eq!(result.is_ok(), fits, "width {width}");
        if !fits {
            assert_eq!(l, before);
        }
    }
}

// Mutation killed: put the status notes on the map where data blocks sit, or let the two notes
// run into each other at the narrowest rendered width.
// REQ: OA-DSP-089, OA-DSP-092
#[test]
fn reserved_header_notes_share_the_strip_notice_row_and_never_overlap() {
    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let row = plan
        .row(oa_display::status_strip::StatusStripRow::DataBlockOmitted)
        .unwrap();
    // The narrowest width the regional strip is admitted at.
    let width = 962u32;
    let p = projection_new(ORD.0, ORD.1, 20.0, width, 600, plan.top_inset_px()).unwrap();
    let (_, inh, feeds) = two_provided();
    let (st, ..) = two_provided();
    let mut l = list_new(safety_caps()).unwrap();
    let stats = build_safety_in_reserved_header(&mut l, &p, &scene(&st, &inh, &feeds)).unwrap();
    assert_eq!(stats.not_provided, 2);
    assert!(build_data_age(&mut l, &p, Some(NOW - 2 * S), NOW, 5 * S, true).is_ok());
    let notes = texts(&l);
    assert_eq!(notes, [NOT_PROVIDED_BOTH, "DATA 13:59:58 AGE 2 S"]);
    // Both sit on the notice row, at the size of the mode row. The longest data-block notice the
    // display can count, `DATA BLOCK +1048576 NOT PLACED` (30 characters), ends at
    // 6 + 30 * 8 + 4 = 250 px, so the line starts 6 px beyond it at 256 px; the data age is right
    // aligned 8 px from the right edge.
    assert_eq!(l.texts.size, [7, 7]);
    assert_eq!(l.texts.y, [row.y_px() * 16, row.y_px() * 16]);
    assert_eq!(
        l.texts.x,
        [256 * 16, i32::try_from(width - 8).unwrap() * 16]
    );
    assert_eq!(
        (l.texts.align[0], l.texts.align[1]),
        (ALIGN_LEFT, ALIGN_RIGHT)
    );
    // Disjoint boxes: 66 characters from 256 px, ending at 256 + 66 * 7 = 718 px, and 21
    // characters ending at 954 px.
    let first = oa_display::font::text_block_bounds_px((256 * 16, row.y_px() * 16), 7, 0, 66, 1, 0);
    let second = oa_display::font::text_block_bounds_px(
        (i32::try_from(width - 8).unwrap() * 16, row.y_px() * 16),
        7,
        ALIGN_RIGHT,
        21,
        1,
        0,
    );
    assert!(first.x1 < second.x0, "{first:?} then {second:?}");
    assert!(i64::from(second.x1) <= i64::from(width));
    // The data-age line is at its widest (26 characters: a six-digit age) and still clear.
    let widest = oa_display::font::text_block_bounds_px(
        (i32::try_from(width - 8).unwrap() * 16, row.y_px() * 16),
        7,
        ALIGN_RIGHT,
        26,
        1,
        0,
    );
    assert!(first.x1 < widest.x0);
}

// Mutation killed: rank a degraded net with the inhibited ones, so the net order decides instead
// of severity; or miscount the text capacity the safety build reserves.
// REQ: OA-DSP-089
#[test]
fn a_degraded_net_is_listed_before_an_inhibited_one_whatever_the_net_order() {
    let (mut st, mut inh, feeds) = two_provided();
    // Conflict alert (net 0) is inhibited; MSAW (net 1) is degraded. Severity class puts the
    // degraded row first although the conflict alert comes first in net order.
    report(&mut st, NetId::Msaw, degraded_msaw());
    let mut cfg = inhibit_config_none();
    cfg.max_duration_ns[net_index(NetId::ConflictAlert)] = Some(3600 * S);
    cfg.max_start_ahead_ns = Some(3600 * S);
    cfg.max_extent_e7 = Some(100_000_000);
    let r = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &SQUARE,
        alt_low_ft: 0,
        alt_high_ft: 3000,
        start_ns: NOW - 60 * S,
        end_ns: NOW + 1800 * S,
        reason: "TEST",
        author: "SUP",
    };
    inhibit_create(&mut inh, &cfg, &r, NOW - 60 * S).unwrap();
    let (l, stats) = draw(&scene(&st, &inh, &feeds));
    assert_eq!(stats.nets_shown, 2);
    let rows = rows_on_layer(&l, LAYER_BANNER);
    assert!(rows[0].starts_with("MSAW DEGRADED"), "{rows:?}");
    assert!(rows[1].starts_with("CONFLICT ALERT INHIBITED"), "{rows:?}");
}

// Mutation killed: change the reserved text rows (inhibition labels, banner lines and one status
// line).
// REQ: OA-DSP-089
#[test]
fn the_safety_text_reservation_is_every_inhibition_label_banner_line_and_the_status_line() {
    // 64 inhibition labels, 24 banner lines (the picture, the record, two lines for each of the
    // four nets, the probe's two lines, eight feeds, the unplaced areas and the "more states"
    // line, the two statuses of a display that does not present what it was sent)
    // and the NOT PROVIDED line. The unimplemented functions take no banner row.
    assert_eq!(
        MAX_BANNER_LINES,
        1 + 1 + 2 * NET_COUNT + 2 + MAX_FEEDS + 1 + 1 + 2
    );
    assert_eq!(MAX_BANNER_LINES, 24);
    assert_eq!(safety_caps().texts, 64 + 24 + 1);
}

fn probe_text(
    f: impl Fn(&mut oa_display::text::TextBuf, &ProbeBanner) -> bool,
    p: ProbeBanner,
) -> (bool, String) {
    let mut b = oa_display::text::text_new();
    let written = f(&mut b, &p);
    (written, oa_display::text::text_str(&b).to_string())
}

fn pairs(count: u32) -> ProbeBanner {
    ProbeBanner {
        pairs_not_evaluated: count,
        sua_not_loaded: 0,
        sua_inactive: 0,
    }
}

fn unloaded(count: u32) -> ProbeBanner {
    ProbeBanner {
        pairs_not_evaluated: 0,
        sua_not_loaded: count,
        sua_inactive: 0,
    }
}

fn inactive(count: u32) -> ProbeBanner {
    ProbeBanner {
        pairs_not_evaluated: 0,
        sua_not_loaded: 0,
        sua_inactive: count,
    }
}

// The area line says how many volumes were not loaded and how many areas the controller holds
// inactive, each only when it is not zero.
// REQ: OA-DSP-136
#[test]
fn the_sua_line_names_the_unloaded_volumes_and_the_inactive_areas() {
    let line = |probe| probe_text(oa_display::core::safety::probe_sua_line, probe);
    assert_eq!(
        line(inactive(2)),
        (true, "PROBE: SUA INACTIVE (2)".to_string())
    );
    assert_eq!(
        line(unloaded(3)),
        (
            true,
            "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (3)".to_string()
        )
    );
    let both = ProbeBanner {
        pairs_not_evaluated: 0,
        sua_not_loaded: 3,
        sua_inactive: 2,
    };
    assert_eq!(
        line(both),
        (
            true,
            "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (3) INACTIVE (2)".to_string()
        )
    );
    assert_eq!(line(inactive(0)), (false, String::new()));
    assert_eq!(line(inactive(u32::MAX)).1, "PROBE: SUA INACTIVE (999999+)");
}

// The probe's degraded line says how many pairs were left out, in the singular for one, and
// shows a count past 999,999 as the cap with a plus; no pairs left out is no line.
// REQ: OA-REG-073
#[test]
fn the_probe_degraded_line_counts_the_pairs_left_unevaluated() {
    assert_eq!(
        probe_text(probe_degraded_line, pairs(0)),
        (false, String::new())
    );
    for (count, text) in [
        (
            1,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 1 PAIR NOT EVALUATED",
        ),
        (
            2,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 2 PAIRS NOT EVALUATED",
        ),
        (
            37,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 37 PAIRS NOT EVALUATED",
        ),
        (
            999_999,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 999999 PAIRS NOT EVALUATED",
        ),
        (
            1_000_000,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 999999+ PAIRS NOT EVALUATED",
        ),
        (
            u32::MAX,
            "PROBE DEGRADED - REPORT TO TECHNICIAN: 999999+ PAIRS NOT EVALUATED",
        ),
    ] {
        assert_eq!(
            probe_text(probe_degraded_line, pairs(count)),
            (true, text.to_string())
        );
    }
    // Unloaded volumes alone make no degraded line.
    assert!(!probe_text(probe_degraded_line, unloaded(5)).0);
}

// The unloaded-volume line counts the volumes the session did not load, with the same cap.
// REQ: OA-REG-073
#[test]
fn the_probe_sua_line_counts_the_special_use_volumes_not_loaded() {
    assert_eq!(
        probe_text(probe_sua_line, unloaded(0)),
        (false, String::new())
    );
    for (count, text) in [
        (1, "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (1)"),
        (3, "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (3)"),
        (
            999_999,
            "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (999999)",
        ),
        (
            1_000_000,
            "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (999999+)",
        ),
        (
            u32::MAX,
            "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (999999+)",
        ),
    ] {
        assert_eq!(
            probe_text(probe_sua_line, unloaded(count)),
            (true, text.to_string())
        );
    }
    // Pairs left out alone make no volume line.
    assert!(!probe_text(probe_sua_line, pairs(5)).0);
}

// A probe that did all its work and loaded everything draws nothing; each state, and both, draw
// their own lines on the banner, counted in the stats.
// REQ: OA-REG-073
#[test]
fn the_banner_shows_each_probe_state_and_nothing_when_the_probe_is_whole() {
    let (states, inhibits, feeds) = well();
    let mut sc = scene(&states, &inhibits, &feeds);
    let (l, stats) = draw(&sc);
    assert!(empty(&l));
    assert_eq!((stats.probe_lines, stats.banner_lines), (0, 0));
    for (probe, lines) in [
        (
            pairs(37),
            vec!["PROBE DEGRADED - REPORT TO TECHNICIAN: 37 PAIRS NOT EVALUATED"],
        ),
        (
            unloaded(3),
            vec!["PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (3)"],
        ),
        (
            ProbeBanner {
                pairs_not_evaluated: 37,
                sua_not_loaded: 3,
                sua_inactive: 0,
            },
            vec![
                "PROBE DEGRADED - REPORT TO TECHNICIAN: 37 PAIRS NOT EVALUATED",
                "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (3)",
            ],
        ),
    ] {
        sc.probe = probe;
        let (l, stats) = draw(&sc);
        assert_eq!(texts(&l), lines);
        assert_eq!(stats.probe_lines as usize, lines.len());
        assert_eq!(stats.banner_lines as usize, lines.len());
        assert_eq!(stats.nets_shown, 0);
    }
}

// The probe lines follow the nets' lines and come before the feeds'.
// REQ: OA-REG-073
#[test]
fn the_probe_lines_sit_between_the_net_lines_and_the_feed_lines() {
    let (mut states, inhibits, mut feeds) = well();
    state_report(
        &mut states,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::AltimeterRefused,
        },
        NOW,
        NOW,
    )
    .unwrap();
    feeds[0].state = FeedState::Lost { age_ms: 60_000 };
    let mut sc = scene(&states, &inhibits, &feeds);
    sc.probe = ProbeBanner {
        pairs_not_evaluated: 2,
        sua_not_loaded: 1,
        sua_inactive: 0,
    };
    let (l, stats) = draw(&sc);
    let lines = texts(&l);
    assert_eq!(stats.banner_lines, 4);
    assert!(lines[0].starts_with("MSAW UNAVAILABLE"), "{lines:?}");
    assert_eq!(
        lines[1],
        "PROBE DEGRADED - REPORT TO TECHNICIAN: 2 PAIRS NOT EVALUATED"
    );
    assert_eq!(lines[2], "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (1)");
    assert!(lines[3].starts_with("FEED ADSB LOST"), "{lines:?}");
}

// The longest probe lines are inside the width the reserved header is sized for, and the banner has
// room for every line the build can write.
// REQ: OA-REG-073
#[test]
fn the_probe_lines_fit_the_reserved_header_and_the_banner_capacity() {
    assert_eq!(
        MAX_BANNER_LINES,
        1 + 1 + 2 * NET_COUNT + 2 + MAX_FEEDS + 1 + 1 + 2
    );
    assert_eq!(MAX_BANNER_LINES, 24);
    let widest = ProbeBanner {
        pairs_not_evaluated: u32::MAX,
        sua_not_loaded: u32::MAX,
        sua_inactive: u32::MAX,
    };
    assert_eq!(
        probe_text(probe_degraded_line, widest).1.len(),
        "PROBE DEGRADED - REPORT TO TECHNICIAN: 999999+ PAIRS NOT EVALUATED".len()
    );
    assert_eq!(
        probe_text(probe_sua_line, widest).1,
        "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (999999+) INACTIVE (999999+)"
    );
    let (states, inhibits, feeds) = well();
    let mut sc = scene(&states, &inhibits, &feeds);
    sc.probe = widest;
    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let mut l = list_new(safety_caps()).unwrap();
    let stats = build_safety_in_reserved_header(
        &mut l,
        &projection_new(ORD.0, ORD.1, 20.0, 800, 600, plan.top_inset_px()).unwrap(),
        &sc,
    )
    .unwrap();
    assert_eq!(
        (stats.probe_lines, stats.banner_lines, stats.text_clipped),
        (2, 2, 0)
    );
}

// REQ: OA-DSP-027
#[test]
fn the_conflict_alert_status_line_says_what_the_net_and_the_alert_count_say() {
    let (mut st, inh, _) = well();
    let draw = |st: &StateTable, alerts: u64| {
        let mut l = list_new(safety_caps()).unwrap();
        build_ca_status(&mut l, st, &inh, NOW, alerts, (160, 320), ALIGN_RIGHT).unwrap();
        l
    };
    // Running with no alert: plain text. With one: the alert colour. Placed as asked.
    let l = draw(&st, 0);
    assert_eq!(texts(&l), ["CA ACTIVE, 0 ALERTS"]);
    assert_eq!(l.texts.colour, [pal::TEXT]);
    assert_eq!((l.texts.x[0], l.texts.y[0]), (160, 320));
    assert_eq!(l.texts.align, [ALIGN_RIGHT]);
    assert_eq!(l.texts.size, [CA_STATUS_SIZE]);
    assert_eq!(l.texts.layer, [LAYER_BANNER]);
    assert_eq!(texts(&draw(&st, 1)), ["CA ACTIVE, 1 ALERT"]);
    let l = draw(&st, 3);
    assert_eq!(texts(&l), ["CA ACTIVE, 3 ALERTS"]);
    assert_eq!(l.texts.colour, [pal::ALERT]);
    // A net that is not running says so, in the alert colour, whatever the count.
    state_report(
        &mut st,
        NetId::ConflictAlert,
        NetReport::Degraded {
            reason: Reason::SuppressionLogFull,
            area: Area::Polygon(0),
            count: 1,
        },
        NOW,
        NOW,
    )
    .unwrap();
    let l = draw(&st, 0);
    assert_eq!(texts(&l), ["CA DEGRADED - REPORT TO TECHNICIAN, 0 ALERTS"]);
    assert_eq!(l.texts.colour, [pal::ALERT]);
    state_report(
        &mut st,
        NetId::ConflictAlert,
        NetReport::Unavailable {
            reason: Reason::SurveillanceLost,
        },
        NOW,
        NOW,
    )
    .unwrap();
    assert_eq!(
        texts(&draw(&st, 2)),
        ["CA UNAVAILABLE - REPORT TO TECHNICIAN, 2 ALERTS"]
    );
}

// ---- The safety text takes its sizes from TextSizes ---------------------------------------------

mod text_sizes {
    use super::*;
    use oa_display::profile::{TextSizes, TEXT_SIZES_TODAY};
    use oa_display::status_strip::{regional_status_plan, regional_status_plan_with};

    const SEVENTEEN: TextSizes = TextSizes {
        banner: 17,
        safety_label: 17,
        note: 17,
        strip_note: 17,
        surveillance_lost: 17,
        ca_status: 17,
        strip_safety: 17,
        ..TEXT_SIZES_TODAY
    };

    fn digest(spec: &FrameSpec, l: &DisplayList) -> String {
        let mut buf = vec![0u8; frame_len(spec)];
        rasterize(l, spec, &mut buf).unwrap();
        format!("{:?}", frame_digest(spec, &buf).unwrap())
    }

    fn busy() -> (StateTable, Box<InhibitTable>, Vec<FeedStatus>) {
        let (mut st, inh, mut feeds) = two_provided();
        feeds[0].state = FeedState::Lost { age_ms: 60_000 };
        report(&mut st, NetId::Msaw, degraded_msaw());
        (st, inh, feeds)
    }

    fn projection(top_inset: u32) -> Projection {
        projection_new(ORD.0, ORD.1, 20.0, 1400, 900, top_inset).unwrap()
    }

    fn spec() -> FrameSpec {
        FrameSpec {
            width: 1400,
            height: 900,
            stride: 1400 * 4,
        }
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_todays_sizes_the_safety_picture_is_the_no_argument_picture_in_both_placements() {
        let (st, inh, feeds) = busy();
        let sc = scene(&st, &inh, &feeds);
        let inset = regional_status_plan().unwrap().top_inset_px();
        let (mut a, mut b) = (
            list_new(safety_caps()).unwrap(),
            list_new(safety_caps()).unwrap(),
        );
        build_safety(&mut a, &projection(LEGEND_STRIP_PX), &sc).unwrap();
        build_safety_with(&mut b, &projection(LEGEND_STRIP_PX), &sc, &TEXT_SIZES_TODAY).unwrap();
        assert!(!a.texts.size.is_empty());
        assert_eq!(digest(&spec(), &a), digest(&spec(), &b));
        let (mut a, mut b) = (
            list_new(safety_caps()).unwrap(),
            list_new(safety_caps()).unwrap(),
        );
        build_safety_in_reserved_header(&mut a, &projection(inset), &sc).unwrap();
        build_safety_in_reserved_header_with(&mut b, &projection(inset), &sc, &TEXT_SIZES_TODAY)
            .unwrap();
        assert_eq!(digest(&spec(), &a), digest(&spec(), &b));
    }

    // REQ: OA-DSP-122
    #[test]
    fn at_17_px_every_safety_text_is_17_in_both_placements() {
        let (st, inh, feeds) = busy();
        let sc = scene(&st, &inh, &feeds);
        let mut l = list_new(safety_caps()).unwrap();
        build_safety_with(&mut l, &projection(LEGEND_STRIP_PX), &sc, &SEVENTEEN).unwrap();
        assert!(l.texts.size.len() >= 3, "{:?}", texts(&l));
        assert!(l.texts.size.iter().all(|&s| s == 17), "{:?}", l.texts.size);
        let inset = regional_status_plan_with(&SEVENTEEN)
            .unwrap()
            .top_inset_px();
        let mut l = list_new(safety_caps()).unwrap();
        build_safety_in_reserved_header_with(&mut l, &projection(inset), &sc, &SEVENTEEN).unwrap();
        assert!(l.texts.size.len() >= 3, "{:?}", texts(&l));
        assert!(l.texts.size.iter().all(|&s| s == 17), "{:?}", l.texts.size);
        // The band reserved for today's sizes is too short for 17 px rows: refused, nothing drawn.
        let today_inset = regional_status_plan().unwrap().top_inset_px();
        let mut l = list_new(safety_caps()).unwrap();
        assert!(build_safety_in_reserved_header_with(
            &mut l,
            &projection(today_inset),
            &sc,
            &SEVENTEEN
        )
        .is_err());
        assert!(l.texts.size.is_empty());
    }

    // REQ: OA-DSP-122
    #[test]
    fn the_inhibition_label_follows_the_label_size() {
        let (st, mut inh, feeds) = well();
        let mut cfg = inhibit_config_none();
        cfg.max_duration_ns[net_index(NetId::Msaw)] = Some(3600 * S);
        cfg.max_start_ahead_ns = Some(3600 * S);
        cfg.max_extent_e7 = Some(100_000_000);
        let r = InhibitRequest {
            net: NetId::Msaw,
            vertices: &SQUARE,
            alt_low_ft: 0,
            alt_high_ft: 3000,
            start_ns: NOW - 60 * S,
            end_ns: NOW + 1800 * S,
            reason: "RANGE 3",
            author: "SUP J SMITH",
        };
        inhibit_create(&mut inh, &cfg, &r, NOW - 60 * S).unwrap();
        let sc = scene(&st, &inh, &feeds);
        for (sizes, label) in [(TEXT_SIZES_TODAY, 10), (SEVENTEEN, 17)] {
            let mut l = list_new(safety_caps()).unwrap();
            build_safety_with(&mut l, &projection(LEGEND_STRIP_PX), &sc, &sizes).unwrap();
            assert_eq!(l.texts.size[0], label);
        }
    }

    // REQ: OA-DSP-122
    #[test]
    fn data_age_surveillance_lost_and_ca_status_follow_their_sizes() {
        let p = projection(LEGEND_STRIP_PX);
        for (sizes, note, strip_note, lost, banner, ca) in [
            (TEXT_SIZES_TODAY, 12, 7, 24, 12, 12),
            (SEVENTEEN, 17, 17, 17, 17, 17),
        ] {
            let mut l = list_new(safety_caps()).unwrap();
            build_data_age_with(&mut l, &p, Some(NOW), NOW, 5 * S, false, &sizes).unwrap();
            build_data_age_with(&mut l, &p, Some(NOW), NOW, 5 * S, true, &sizes).unwrap();
            build_surveillance_lost_with(&mut l, &p, &sizes).unwrap();
            let (st, inh, _) = well();
            let place = CaStatusPlace {
                at: (160, 320),
                align: ALIGN_RIGHT,
            };
            build_ca_status_with(&mut l, &st, &inh, NOW, 0, place, &sizes).unwrap();
            assert_eq!(l.texts.size, [note, strip_note, lost, banner, ca]);
        }
    }

    // REQ: OA-DSP-122
    #[test]
    fn the_banner_pitch_and_the_note_rows_follow_the_size_by_number() {
        let p = projection(LEGEND_STRIP_PX);
        let (st, inh, feeds) = busy();
        let sc = scene(&st, &inh, &feeds);
        for (sizes, pitch, not_provided_from_bottom, data_age_from_bottom) in
            [(TEXT_SIZES_TODAY, 16, 50, 36), (SEVENTEEN, 21, 65, 46)]
        {
            let mut l = list_new(safety_caps()).unwrap();
            build_safety_with(&mut l, &p, &sc, &sizes).unwrap();
            let banner = rows_on_layer(&l, LAYER_BANNER).len();
            assert!(banner >= 2, "{banner}");
            let ys: Vec<i32> = (0..l.texts.y.len())
                .filter(|&i| l.texts.layer[i] == LAYER_BANNER)
                .map(|i| l.texts.y[i])
                .collect();
            assert!(
                ys.windows(2).all(|w| w[1] - w[0] == pitch * 16),
                "{pitch} {ys:?}"
            );
            let note_ys: Vec<i32> = (0..l.texts.y.len())
                .filter(|&i| l.texts.layer[i] == LAYER_STATUS_NOTE)
                .map(|i| l.texts.y[i])
                .collect();
            assert_eq!(note_ys, [(900 - not_provided_from_bottom) * 16]);
            let mut l = list_new(safety_caps()).unwrap();
            build_data_age_with(&mut l, &p, Some(NOW), NOW, 5 * S, false, &sizes).unwrap();
            assert_eq!(l.texts.y, [(900 - data_age_from_bottom) * 16]);
        }
    }
}

// REQ: OA-MSAW-007
#[test]
fn an_open_ended_inhibition_is_labelled_with_no_end_not_a_date() {
    let mut t = Box::new(inhibits_new());
    let volume = AdaptedVolume::new(7, -1000, 5000, &SQUARE).unwrap();
    inhibits_set_volumes(&mut t, &[volume]).unwrap();
    let mut limits = inhibit_config_none();
    limits.max_duration_ns[net_index(NetId::Msaw)] = Some(NO_DURATION_LIMIT);
    volume_inhibit_create(&mut t, &limits, NetId::Msaw, 7, ("RANGE 3", "P51"), NOW).unwrap();
    let mut b = oa_display::text::text_new();
    inhibit_label(&mut b, &inhibits_slice(&t)[0]);
    assert_eq!(
        oa_display::text::text_str(&b),
        format!("{} NO END BY P51: RANGE 3", net_name(NetId::Msaw))
    );
}

// A published picture is drawn as the tables draw it: the same banner lines in the same ranking,
// the same inhibition outline and label, the same statistics, to the pixel.
mod published {
    use super::*;
    use oa_display::profile::TEXT_SIZES_TODAY;
    use oa_display::raster::FrameSpec;

    fn raster(l: &DisplayList) -> String {
        let spec = FrameSpec {
            width: 1400,
            height: 900,
            stride: 1400 * 4,
        };
        let mut buf = vec![0u8; frame_len(&spec)];
        rasterize(l, &spec, &mut buf).unwrap();
        format!("{:?}", frame_digest(&spec, &buf).unwrap())
    }

    /// The scene of a lost feed, a degraded terrain net, an unavailable conflict alert net with
    /// the other net never configured, and a terrain inhibition over a square.
    fn busy() -> (StateTable, Box<InhibitTable>, Vec<FeedStatus>) {
        let (_, mut inh, mut feeds) = well();
        let mut st = state_table_new(10 * S, 5 * S).unwrap();
        state_report(&mut st, NetId::ConflictAlert, unavailable_ca(), NOW, NOW).unwrap();
        state_report(&mut st, NetId::Msaw, degraded_msaw(), NOW, NOW).unwrap();
        feeds[0].state = FeedState::Lost { age_ms: 60_000 };
        let mut cfg = inhibit_config_none();
        cfg.max_duration_ns[net_index(NetId::Msaw)] = Some(3600 * S);
        cfg.max_start_ahead_ns = Some(3600 * S);
        cfg.max_extent_e7 = Some(100_000_000);
        let r = InhibitRequest {
            net: NetId::Msaw,
            vertices: &SQUARE,
            alt_low_ft: 0,
            alt_high_ft: 3000,
            start_ns: NOW - 60 * S,
            end_ns: NOW + 1800 * S,
            reason: "RANGE 3",
            author: "SUP J SMITH",
        };
        inhibit_create(&mut inh, &cfg, &r, NOW - 60 * S).unwrap();
        (st, inh, feeds)
    }

    fn picture_kind(kind: BannerKind) -> Option<PictureLineKind> {
        Some(match kind {
            BannerKind::Frozen => PictureLineKind::Frozen,
            BannerKind::TimeInconsistent => PictureLineKind::TimeInconsistent,
            BannerKind::Record => PictureLineKind::Record,
            BannerKind::Net(_) => PictureLineKind::Net,
            BannerKind::NetAlso(_) => PictureLineKind::NetAlso,
            BannerKind::ProbeDegraded => PictureLineKind::ProbeDegraded,
            BannerKind::ProbeSua => PictureLineKind::ProbeSua,
            BannerKind::Feed(_) => PictureLineKind::Feed,
            BannerKind::InhibitionAreas | BannerKind::Layout => return None,
        })
    }

    // REQ: OA-DIF-006
    #[test]
    fn a_published_picture_is_drawn_as_the_tables_draw_it() {
        let (st, inh, feeds) = busy();
        let sc = scene(&st, &inh, &feeds);
        let inset = oa_display::status_strip::regional_status_plan()
            .unwrap()
            .top_inset_px();
        let proj = projection_new(ORD.0, ORD.1, 20.0, 1400, 900, inset).unwrap();
        let mut tables = list_new(safety_caps()).unwrap();
        let stats =
            build_safety_in_reserved_header_with(&mut tables, &proj, &sc, &TEXT_SIZES_TODAY)
                .unwrap();
        assert!(
            stats.banner_lines >= 2 && stats.inhibitions_drawn == 1,
            "{stats:?}"
        );

        // What the engine would publish of the same scene.
        let status = status_lines(
            &BannerInputs {
                states: &st,
                inhibits: &inh,
                now_ns: NOW,
                feeds: &feeds,
                newest_track_ns: Some(NOW - S),
                frozen_limit_ns: 5 * S,
                probe: ProbeBanner::default(),
            },
            true,
            0,
            0,
        );
        let mut lines = Vec::new();
        for at in 0..status.len() {
            let (text, kind) = status.line(at).unwrap();
            if let Some(kind) = picture_kind(kind) {
                lines.push(PictureLine { text, kind });
            }
        }
        let mut label = oa_display::text::text_new();
        let mut vertices: Vec<Vec<(i32, i32)>> = Vec::new();
        let mut labels = Vec::new();
        for i in inhibits_slice(&inh) {
            if in_force(i.start_ns, i.end_ns, NOW) {
                vertices.push(
                    i.area.lat_e7[..usize::from(i.area.n)]
                        .iter()
                        .copied()
                        .zip(i.area.lon_e7[..usize::from(i.area.n)].iter().copied())
                        .collect(),
                );
                inhibit_label(&mut label, i);
                labels.push(oa_display::text::text_str(&label).to_owned());
            }
        }
        let areas: Vec<PictureInhibit<'_>> = vertices
            .iter()
            .zip(&labels)
            .map(|(v, l)| PictureInhibit {
                vertices: v,
                label: l,
            })
            .collect();
        let np_text = not_provided_text(status.not_provided);
        let np_count = status.not_provided.count_ones();
        let picture = PictureSafety {
            lines: &lines,
            not_provided: (np_count > 0).then(|| (oa_display::text::text_str(&np_text), np_count)),
            inhibits: &areas,
            targets: no_targets(),
        };
        let mut published = list_new(safety_caps()).unwrap();
        let stats_published = build_picture_safety_in_reserved_header_with(
            &mut published,
            &proj,
            &picture,
            &TEXT_SIZES_TODAY,
        )
        .unwrap();
        assert_eq!(stats_published, stats);
        assert_eq!(raster(&published), raster(&tables));
        assert_eq!(texts(&published), texts(&tables));
    }

    // REQ: OA-DIF-006
    #[test]
    fn an_area_the_picture_cannot_place_is_said_on_the_banner_and_not_drawn() {
        let inset = oa_display::status_strip::regional_status_plan()
            .unwrap()
            .top_inset_px();
        let proj = projection_new(ORD.0, ORD.1, 20.0, 1400, 900, inset).unwrap();
        let far = [(0, 0), (0, 10_000_000), (10_000_000, 0)];
        let areas = [
            PictureInhibit {
                vertices: &[],
                label: "NO VERTICES",
            },
            PictureInhibit {
                vertices: &far,
                label: "FAR",
            },
        ];
        let picture = PictureSafety {
            lines: &[],
            not_provided: None,
            inhibits: &areas,
            targets: no_targets(),
        };
        let mut l = list_new(safety_caps()).unwrap();
        let stats = build_picture_safety_in_reserved_header_with(
            &mut l,
            &proj,
            &picture,
            &TEXT_SIZES_TODAY,
        )
        .unwrap();
        assert_eq!(stats.inhibitions_unplaced, 2 - stats.inhibitions_drawn);
        assert!(stats.inhibitions_unplaced >= 1);
        assert!(
            texts(&l).iter().any(|t| t.starts_with("INHIBITION")),
            "{:?}",
            texts(&l)
        );
    }

    // REQ: OA-DIF-006
    #[test]
    fn a_picture_too_short_a_band_is_refused() {
        let proj = projection_new(ORD.0, ORD.1, 20.0, 1400, 900, LEGEND_STRIP_PX).unwrap();
        let picture = PictureSafety {
            lines: &[],
            not_provided: None,
            inhibits: &[],
            targets: no_targets(),
        };
        let mut l = list_new(safety_caps()).unwrap();
        assert!(build_picture_safety_in_reserved_header_with(
            &mut l,
            &proj,
            &picture,
            &TEXT_SIZES_TODAY
        )
        .is_err());
    }
}

fn inhibit_net(inh: &mut InhibitTable, net: NetId) {
    let mut cfg = inhibit_config_none();
    cfg.max_duration_ns[net_index(net)] = Some(3600 * S);
    cfg.max_start_ahead_ns = Some(3600 * S);
    cfg.max_extent_e7 = Some(100_000_000);
    let r = InhibitRequest {
        net,
        vertices: &SQUARE,
        alt_low_ft: 0,
        alt_high_ft: 3000,
        start_ns: NOW - 60 * S,
        end_ns: NOW + 1800 * S,
        reason: "TEST",
        author: "SUP J SMITH",
    };
    inhibit_create(inh, &cfg, &r, NOW - 60 * S).unwrap();
}

// Derivation: a net that runs reads its name and RUNNING, a live feed has no line at all, and a
// conflict alert net under inhibition reads CA INHIBITED with the alert count, in the alert colour.
// REQ: OA-DSP-027, OA-DSP-063
#[test]
fn a_running_net_a_live_feed_and_an_inhibited_conflict_alert_net_read_as_they_are() {
    let (st, mut inh, feeds) = well();
    let mut b = oa_display::text::text_new();
    net_line(&mut b, &net_status(&st, &inh, NetId::ConflictAlert, NOW));
    assert_eq!(
        oa_display::text::text_str(&b),
        "CONFLICT ALERT RUNNING, AGE 0S"
    );
    feed_line(&mut b, &feeds[0]);
    assert_eq!(oa_display::text::text_str(&b), "");

    inhibit_net(&mut inh, NetId::ConflictAlert);
    let mut l = list_new(safety_caps()).unwrap();
    build_ca_status(&mut l, &st, &inh, NOW, 2, (160, 320), ALIGN_RIGHT).unwrap();
    assert_eq!(texts(&l), ["CA INHIBITED, 2 ALERTS"]);
    assert_eq!(l.texts.colour, [pal::ALERT]);
}

// Derivation: a list with room for the banner's box and no text refuses the banner's first line,
// one with room for the outline and no text refuses an inhibition's label, and one with no text
// refuses the data age; each refusal is the list's own, naming the table.
// REQ: OA-DSP-063, OA-DSP-070
#[test]
fn a_list_with_no_room_for_text_is_refused_by_the_banner_a_label_and_the_data_age() {
    let no_text = ListCaps {
        texts: 0,
        text_bytes: 0,
        ..safety_caps()
    };
    let full = |e: DisplayError| matches!(e, DisplayError::Full { table: "texts", .. });
    let (mut st, mut inh, feeds) = well();
    state_report(
        &mut st,
        NetId::Msaw,
        NetReport::Unavailable {
            reason: Reason::InputMissing,
        },
        NOW,
        NOW,
    )
    .unwrap();
    let mut l = list_new(no_text).unwrap();
    assert!(full(
        build_safety(&mut l, &proj(), &scene(&st, &inh, &feeds)).unwrap_err()
    ));

    let (st, _, feeds) = well();
    inhibit_net(&mut inh, NetId::Msaw);
    let mut l = list_new(no_text).unwrap();
    assert!(full(
        build_safety(&mut l, &proj(), &scene(&st, &inh, &feeds)).unwrap_err()
    ));
    assert_eq!(l.polylines.start.len(), 1);

    let mut l = list_new(no_text).unwrap();
    assert!(full(
        build_data_age(&mut l, &proj(), Some(NOW - 7 * S), NOW, 5 * S, false).unwrap_err()
    ));
}

// Derivation: the surveillance-lost word is refused when the strip leaves no map area (a strip as
// tall as the frame), and a safety banner in the reserved header is refused when the header band
// is shorter than the two rows the plan reserves.
// REQ: OA-DSP-070
#[test]
fn a_frame_with_no_map_area_or_a_short_reserved_header_is_refused() {
    let mut p = proj();
    p.top_inset = p.height;
    let mut l = list_new(safety_caps()).unwrap();
    assert_eq!(
        build_surveillance_lost(&mut l, &p),
        Err(DisplayError::BadView(
            "surveillance lost text does not fit the scope"
        ))
    );
    let (st, inh, feeds) = well();
    let short = projection_new(ORD.0, ORD.1, 20.0, 800, 600, 1).unwrap();
    let mut l = list_new(safety_caps()).unwrap();
    assert_eq!(
        build_safety_in_reserved_header(&mut l, &short, &scene(&st, &inh, &feeds)).unwrap_err(),
        DisplayError::BadView("reserved status header band is too short")
    );
}
