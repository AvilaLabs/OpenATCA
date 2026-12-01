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
    };
    let mut exact = list_new(safety_caps()).unwrap();
    let stats = build_safety_in_reserved_header(
        &mut exact,
        &projection_new(ORD.0, ORD.1, 20.0, 800, 600, minimum_inset).unwrap(),
        &context,
    )
    .unwrap();
    assert_eq!(stats.banner_lines, 2);
    // Independent geometry: safety rows are anchored at 160px and 176px; the 8px font has
    // 12px pitch and 2px padding, so the reserved box spans y=158px through y=189px inclusive.
    // Display-list coordinates use sixteenths of a pixel.
    assert_eq!(exact.rects.y0.as_slice(), &[158 * 16]);
    assert_eq!(exact.rects.y1.as_slice(), &[189 * 16]);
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
    assert_eq!(longer_band.rects.y1.as_slice(), &[189 * 16]);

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

// The 778px shared value is a conservative formatter envelope, not an observed producer maximum.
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

    let expected = "CONFLICT ALERT DEGRADED: SUPPRESSION LOG FULL, AREA 999999+, COUNT 999999+, AGE 999999+S, INH 64";
    let plan = oa_display::status_strip::regional_status_plan().unwrap();
    let bounds = plan
        .row(oa_display::status_strip::StatusStripRow::Safety(0))
        .unwrap()
        .bounds_for(expected)
        .unwrap();
    // Independent fixed-cell geometry: x=8, 96 cells at 8px, and 2px right padding.
    assert_eq!((bounds.x0, bounds.x1), (6, 778));
    let feeds: [FeedStatus; 0] = [];
    let projection = projection_new(ORD.0, ORD.1, 20.0, 778, 600, plan.top_inset_px()).unwrap();
    let spec = FrameSpec {
        width: 778,
        height: 600,
        stride: 778 * 4,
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
        };
        let mut list = list_new(safety_caps()).unwrap();
        let stats = build_safety_in_reserved_header(&mut list, &projection, &context).unwrap();
        assert_eq!(stats.banner_lines, expected_lines);
        assert_eq!(stats.nets_shown, 1);
        assert_eq!(stats.inhibitions_drawn, u32::try_from(INHIBIT_CAP).unwrap());
        let rendered = texts(&list);
        let index = rendered.iter().position(|line| line == expected).unwrap();
        assert_eq!(rendered[index].chars().count(), 96);
        let row = plan
            .row(oa_display::status_strip::StatusStripRow::Safety(slot))
            .unwrap();
        assert_eq!(list.texts.x[index], 8 * 16);
        assert_eq!(
            list.texts.y[index],
            if slot == 0 { 160 * 16 } else { 176 * 16 }
        );
        assert_eq!(list.texts.size[index], 8);
        assert_eq!(row.bounds_for(&rendered[index]).unwrap().x1, 778);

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
            8,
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
        let glyph_start = 8 + (rendered[index].chars().count() - 1) * 8;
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
    assert_eq!(lines, ["FEED FLIGHT LOST 2.0S", "+2 MORE STATES NOT SHOWN"]);
    assert_eq!(list.texts.x, [8 * 16, 8 * 16]);
    assert_eq!(list.texts.y, [160 * 16, 176 * 16]);
    assert_eq!(list.rects.x0, [6 * 16]);
    assert_eq!(list.rects.y0, [158 * 16]);
    assert_eq!(list.rects.x1, [199 * 16]);
    // Second row176 + line pitch12 + padding2 - inclusive edge1 =189px.
    assert_eq!(list.rects.y1, [189 * 16]);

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
        reacq_age_s: NO_REACQ,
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
        [
            "CONFLICT ALERT DEGRADED: BUDGET EXCEEDED, AREA 7, COUNT 12, AGE 3S",
            "MSAW UNAVAILABLE: ALTIMETER REFUSED, AGE 3S",
            "AREA PROXIMITY UNAVAILABLE: STATE STALE, AGE 11S",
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
            "CONFLICT ALERT DEGRADED: UNCERTAINTY CAPPED, WHOLE, COUNT 2, AGE 0S",
            "MSAW UNAVAILABLE: INPUT MISSING, AGE 0S",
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
    assert_eq!(texts(&l), ["PICTURE FROZEN 5.0S"]);
    sc.newest_track_ns = Some(NOW - 73_456_000_000);
    assert_eq!(texts(&draw(&sc).0), ["PICTURE FROZEN 73.4S"]);
    // No update at all is frozen too.
    sc.newest_track_ns = None;
    assert_eq!(texts(&draw(&sc).0), ["PICTURE FROZEN, NO TRACK UPDATE"]);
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
    assert_eq!(texts(&l), ["FEED ADSB SLOW 3.2S", "FEED ASR9 LOST 31.0S"]);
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
    assert!(outage_lines.contains(&"PICTURE FROZEN 11.0S".to_string()));
    assert!(outage_lines.contains(&"MSAW UNAVAILABLE: STATE STALE, AGE 11S".to_string()));
    assert!(outage_lines.contains(&"FEED ADSB LOST 11.0S".to_string()));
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
        &"CONFLICT ALERT DEGRADED: ALTIMETER REFUSED, AREA 999999+, COUNT 999999+, AGE 0S, INH 16"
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
    assert_eq!(texts(&l), ["PICTURE TIME INCONSISTENT"]);
    sc.newest_track_ns = Some(i64::MAX);
    assert_eq!(texts(&draw(&sc).0), ["PICTURE TIME INCONSISTENT"]);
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
        t.contains(&"SAFETY RECORD INCOMPLETE: SUPP 2, REJ 1".to_string()),
        "{t:?}"
    );
    assert!(
        t.iter()
            .any(|s| s.starts_with("MSAW DEGRADED: SUPPRESSION LOG FULL, WHOLE, COUNT 2")),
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
        net: NetId::Msaw,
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
        texts(&l).contains(&"SAFETY RECORD INCOMPLETE: EXP 2".to_string()),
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
            "SAFETY DISPLAY ERROR 1",
            "MSAW UNAVAILABLE: INPUT MISSING, AGE 0S"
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
    assert_eq!(t[1], "+4 MORE STATES NOT SHOWN");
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
        texts(&l).contains(&"TARGETS UNDER BANNER: 2".to_string()),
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
        .any(|line| line.starts_with("TARGETS UNDER BANNER:")));
    assert_eq!(list.rects.y0, vec![108 * 16]);
    assert_eq!(list.rects.y1, vec![144 * 16]);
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
            .all(|line| !line.starts_with("INHIBITION AREAS NOT DRAWN:")));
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
        .any(|line| line == "INHIBITION AREAS NOT DRAWN: 1"));
}

// Mutation killed: move or resize the banner box, or omit its prospective counting row.
// REQ: OA-DSP-071
#[test]
fn banner_bounds_count_only_targets_inside_its_full_rendered_box() {
    for (screen, expected_under) in [
        ((8, 116), true),
        ((3, 116), false),
        ((452, 116), true),
        ((490, 116), false),
        ((20, 140), true),
        ((20, 145), false),
    ] {
        let (list, stats) = draw_msaw_fault_at_screen(screen);
        assert_eq!(stats.targets_under_banner > 0, expected_under, "{screen:?}");
        assert_eq!(
            texts(&list)
                .iter()
                .any(|line| line.starts_with("TARGETS UNDER BANNER:")),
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
            "MSAW DEGRADED: BUDGET EXCEEDED, WHOLE, COUNT 7, AGE 0S".to_string(),
            "MSAW ALSO: SUPPRESSION LOG FULL 5, OBSTACLES REJECTED 9".to_string(),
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
            "MSAW DEGRADED: OBSTACLES REJECTED, WHOLE, COUNT 12, AGE 0S".to_string(),
            "MSAW ALSO: OBSTACLE OUT OF DATE 1".to_string(),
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
    // "MSAW ALSO: " is 11 characters; "BUDGET EXCEEDED n" is 15 + 1 + digits, then each further
    // entry is 2 + text + 1 + digits: SURVEILLANCE LOST is 17 and ALTIMETER REFUSED 17. With
    // 999999 (6 digits), 999999 and 1 digit the line is 11 + 22 + 26 + 21 = 80: at the limit,
    // so all three are written. A 2-digit third count makes it 81: it is left out, and the
    // tail says one.
    let three = |c3: u32| {
        also_status(
            NetId::Msaw,
            &[
                (Reason::BudgetExceeded, 999_999),
                (Reason::AltimeterRefused, 999_999),
                (Reason::SurveillanceLost, c3),
            ],
        )
    };
    let (_, line) = also_text(&three(1));
    assert_eq!(
        line,
        "MSAW ALSO: BUDGET EXCEEDED 999999, ALTIMETER REFUSED 999999, SURVEILLANCE LOST 1"
    );
    assert_eq!(line.len(), 80);
    let (_, line) = also_text(&three(0));
    assert_eq!(
        line,
        "MSAW ALSO: BUDGET EXCEEDED 999999, ALTIMETER REFUSED 999999"
    );
    let (_, line) = also_text(&three(10));
    assert_eq!(
        line,
        "MSAW ALSO: BUDGET EXCEEDED 999999, ALTIMETER REFUSED 999999 +1 MORE"
    );
    // One under the limit (a count of 2 digits in the first entry instead of 6 is 4 less).
    let mut s = three(1);
    s.also = AlsoReasons::of(&[
        (Reason::BudgetExceeded, 99_999),
        (Reason::AltimeterRefused, 999_999),
        (Reason::SurveillanceLost, 1),
    ]);
    let (_, line) = also_text(&s);
    assert_eq!(line.len(), 79);
    assert!(line.ends_with("SURVEILLANCE LOST 1"), "{line}");
    // A count over the display cap is written as the cap and a plus.
    let (_, line) = also_text(&also_status(
        NetId::Msaw,
        &[(Reason::Maintenance, u32::MAX)],
    ));
    assert_eq!(line, "MSAW ALSO: MAINTENANCE 999999+");
    // Every reason at the largest count: two of the fifteen fit, the other thirteen are counted in the tail,
    // and the longest net name still gives a line within the 96 characters of a reserved row.
    let all: Vec<(Reason, u32)> = REASONS.iter().map(|&r| (r, u32::MAX)).collect();
    for net in NETS {
        let (any, line) = also_text(&also_status(net, &all));
        assert!(any);
        assert!(line.len() <= 96, "{line}");
        assert!(line.ends_with(" MORE"), "{line}");
    }
    let (_, line) = also_text(&also_status(NetId::AreaProximity, &all));
    assert_eq!(
        line,
        "AREA PROXIMITY ALSO: BUDGET EXCEEDED 999999+, ALTIMETER REFUSED 999999+ +13 MORE"
    );
}

// REQ: OA-SAF-024
#[test]
fn the_banner_has_room_for_a_second_line_for_every_net() {
    // Picture 1, record 1, the four nets 4 and their "also" lines 4, eight feeds 8, the unplaced
    // areas 1 and the "more states" line 1: 20.
    assert_eq!(MAX_BANNER_LINES, 20);
    assert_eq!(safety_caps().texts, INHIBIT_CAP + 20);
    // The work bound covers every one of those lines at 128 bytes each, with 64 inhibitions of 32
    // vertices (33 with the closing one): 64 * 33 + (64 + 20) * 128 = 2112 + 10752.
    assert_eq!(MAX_SAFETY_WORK, 12_864);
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
