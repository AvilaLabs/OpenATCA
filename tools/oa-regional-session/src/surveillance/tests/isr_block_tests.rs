//! `ISR` changes no placing (OA-DSP-181): the same traffic is drawn and decluttered with and
//! without the mark, and the two frames differ only by the word, written where it covers nothing.
//! Synthetic only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_display::core::eram::Look;
use oa_display::core::font::TextBounds;
use oa_display::core::list::{list_new, push_rect, DisplayList};
use oa_display::core::palette::WX_1;
use oa_display::core::project::{project, projection_new};
use oa_display::core::traffic::{block_spans_new, BlockMarks};
use oa_display::core::traffic::{
    build_traffic_marked, targets_columns, targets_new, targets_push, traffic_caps, AlertState,
    BlockAlertMark, Flash, Target, TrafficBlockDetail, TrafficBlockPolicy, TrafficGround,
    DEFAULT_STYLE, IDENT_UNKNOWN, MARK_ISR, MORE_MARK, NO_ALT, NO_IDENT, NO_REACQ, NO_U16,
};
use oa_display::core::weather::WX_TEXT_LAYER;
use oa_display_interface::CLAIM_ADDRESS;
use oa_reference_display::block_grid::{BlockGrid, BLOCK_GRID_TEXT_ENTRIES};
use oa_reference_display::declutter::{
    append_unplaced_marks, blockless_targets, declutter_blocks, symbol_bounds, text_at,
    text_row_bounds, BlockCounts, BlockPass,
};
use oa_reference_display::isr::{append_isr_within, BOX_TESTS_MAX};
use std::time::{Duration, Instant};

/// One scene to draw and declutter.
#[derive(Clone, Copy, Debug)]
struct Scene {
    n: u32,
    detail: Option<TrafficBlockDetail>,
    look: Look,
    flash: Flash,
    view: (u32, u32),
    /// The box the aircraft are in, 1e-7 degrees of longitude and of latitude.
    side: u32,
    tall: u32,
    /// The identity claims of every aircraft, beside `ISR`.
    claims: u8,
    /// One aircraft in this many is marked.
    every: u32,
    /// The box tests writing the words may spend.
    tests: usize,
    /// The pixels of a swatch of the weather legend: left, top, right, bottom.
    swatch: Option<[i32; 4]>,
}

/// A frame: the list, the boxes of the position symbols, and the count of marked aircraft whose
/// word is not on it.
struct Frame {
    list: DisplayList,
    symbols: Vec<TextBounds>,
    not_shown: usize,
    /// The time building and decluttering the blocks took, and writing `ISR` after them.
    blocks: Duration,
    isr: Duration,
}

impl Scene {
    /// Whether aircraft `i` is marked, when the frame has marks.
    fn marked(&self, i: u32) -> bool {
        i % self.every == 0
    }
}

/// Draws the swatch of a scene, when it has one: its rectangle rows.
fn push_swatch(list: &mut DisplayList, swatch: Option<[i32; 4]>) -> std::ops::Range<usize> {
    let first = list.rects.x0.len();
    if let Some([x0, y0, x1, y1]) = swatch {
        let (from, to) = ((x0 * 16, y0 * 16), (x1 * 16, y1 * 16));
        push_rect(list, from, to, WX_1, WX_TEXT_LAYER).unwrap();
    }
    first..list.rects.x0.len()
}

fn frame(scene: Scene, with_isr: bool) -> Frame {
    let projection = projection_new(
        410_000_000,
        -870_000_000,
        180.0,
        scene.view.0,
        scene.view.1,
        0,
    )
    .unwrap();
    let n = scene.n as usize;
    let mut set = targets_new(n).unwrap();
    let (mut policy, mut alerts) = (Vec::new(), Vec::new());
    let mut random = scene.n ^ scene.view.0;
    let mut offset = |side: u32| {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        i32::try_from((random >> 8) % side).unwrap() - i32::try_from(side / 2).unwrap()
    };
    let levels = [
        TrafficBlockDetail::Full,
        TrafficBlockDetail::AltitudeOnly,
        TrafficBlockDetail::SymbolOnly,
    ];
    for i in 0..scene.n {
        let detail = scene.detail.unwrap_or(levels[i as usize % 3]);
        let target = Target {
            lat_e7: 410_000_000 + offset(scene.tall),
            lon_e7: -870_000_000 + offset(scene.side),
            alt_ft: if detail == TrafficBlockDetail::SymbolOnly {
                NO_ALT
            } else {
                27_000
            },
            addr: 0x0010_0000 + i,
            ident_age_s: u32::MAX,
            r95_m: 500.0,
            trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
            callsign: *b"UAL1234\0",
            track_ddeg: NO_U16,
            gs_dkt: NO_U16,
            reacq_age_s: NO_REACQ,
            meas_age_s: 0,
            ident: NO_IDENT,
            flags: 0,
            vrate_fpm: 0,
            trail_len: 0,
            ident_state: IDENT_UNKNOWN,
        };
        targets_push(&mut set, &target).unwrap();
        let isr = if with_isr && scene.marked(i) {
            MARK_ISR
        } else {
            0
        };
        policy.push(TrafficBlockPolicy {
            address: target.addr,
            detail,
            flight_callsign: (detail == TrafficBlockDetail::Full).then_some(target.callsign),
            ground: TrafficGround::Airborne,
            flight_plan_in_doubt: false,
            identity_claims: scene.claims | isr,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        });
        if i % 10 == (i / 10) % 2 {
            alerts.push(BlockAlertMark {
                address: target.addr,
                conflict: AlertState::Unacknowledged,
                terrain: AlertState::None,
                altitude: AlertState::None,
                route: AlertState::None,
                sua: AlertState::None,
                conflict_grade: 3,
            });
        }
    }
    let columns = targets_columns(&set);
    let symbol_only = blockless_targets(&columns, Some(&policy));
    let mut list = list_new(traffic_caps(n.max(200), &DEFAULT_STYLE).unwrap()).unwrap();
    let mut spans = block_spans_new(n);
    let started = Instant::now();
    build_traffic_marked(
        &mut list,
        &projection,
        &oa_geo::wgs84(),
        &set,
        &DEFAULT_STYLE,
        &mut spans,
        &BlockMarks {
            policy: Some(&policy),
            alerts: &alerts,
            flash: scene.flash,
            look: scene.look,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let swatches = push_swatch(&mut list, scene.swatch);
    let mut grid = BlockGrid::new(
        n,
        projection.width,
        projection.height,
        BLOCK_GRID_TEXT_ENTRIES,
    )
    .unwrap();
    let (mut groups, mut counts) = (Vec::new(), BlockCounts::default());
    declutter_blocks(
        &mut list,
        &BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &symbol_only,
            spans: &spans,
            obstacle_start: None,
            obstacle_rects: swatches.clone(),
            keep_out: (0, 0),
        },
        &mut groups,
        &mut counts,
        &mut grid,
    )
    .unwrap();
    append_unplaced_marks(&mut list, &counts).unwrap();
    let placed = Instant::now();
    append_isr_within(
        &mut list,
        &mut spans,
        &columns,
        &projection,
        swatches,
        scene.tests,
    )
    .unwrap();
    let isr = placed.elapsed();
    let symbols = columns
        .lat_e7
        .iter()
        .zip(columns.lon_e7)
        .filter_map(|(&lat, &lon)| project(&projection, lat, lon).map(symbol_bounds))
        .collect();
    Frame {
        symbols,
        not_shown: spans.isr_not_shown(),
        list,
        blocks: placed - started,
        isr,
    }
}

/// Every text row: where it is, how it is drawn and what it says.
fn rows(list: &DisplayList) -> Vec<(i32, i32, u8, u8, u8, u8, String)> {
    (0..list.texts.x.len())
        .map(|i| {
            (
                list.texts.x[i],
                list.texts.y[i],
                list.texts.size[i],
                list.texts.align[i],
                list.texts.colour[i],
                list.texts.layer[i],
                text_at(list, i).to_owned(),
            )
        })
        .collect()
}

fn lines(list: &DisplayList) -> Vec<(i32, i32, i32, i32, u8)> {
    let l = &list.lines;
    (0..l.x0.len())
        .map(|i| (l.x0[i], l.y0[i], l.x1[i], l.y1[i], l.colour[i]))
        .collect()
}

fn meet(a: TextBounds, b: TextBounds) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// A text box less the 2 px clearance it holds on each side.
fn ink(b: TextBounds) -> TextBounds {
    TextBounds {
        x0: b.x0 + 2,
        y0: b.y0 + 2,
        x1: b.x1 - 2,
        y1: b.y1 - 2,
    }
}

/// The frame with `ISR` against the frame without: how many words it has and how many marked
/// aircraft it counts as without one.
fn compare(scene: Scene) -> (usize, usize) {
    let (plain, isr) = (frame(scene, false), frame(scene, true));
    assert_eq!(plain.not_shown, 0, "{scene:?}");
    let (before, after) = (rows(&plain.list), rows(&isr.list));
    assert_eq!(after[..before.len()], before[..], "{scene:?}");
    assert_eq!(lines(&plain.list), lines(&isr.list), "{scene:?}");
    assert_eq!(plain.list.circles.x, isr.list.circles.x, "{scene:?}");
    assert_eq!(plain.list.rects.x0, isr.list.rects.x0, "{scene:?}");
    for at in before.len()..after.len() {
        assert_eq!(after[at].6, "ISR", "{scene:?}");
        let word = ink(text_row_bounds(&isr.list, at).unwrap());
        assert!(
            (0..after.len())
                .filter(|&row| row != at && isr.list.texts.len[row] > 0)
                .all(|row| !meet(word, ink(text_row_bounds(&isr.list, row).unwrap()))),
            "{scene:?} row {at}"
        );
        assert!(
            isr.symbols.iter().all(|&symbol| !meet(word, symbol)),
            "{scene:?} row {at}"
        );
    }
    let words = after.len() - before.len();
    assert_eq!(
        words + isr.not_shown,
        (0..scene.n).filter(|&i| scene.marked(i)).count(),
        "{scene:?}"
    );
    (words, isr.not_shown)
}

// Derivation: the word is written after the placing, so every row and line of the frame without
// the mark is in the frame with it, unmoved and unshortened; each word clears every other box; and
// each marked aircraft either has its word or is in the count. Packed and spread traffic with
// alerts, both looks, every detail level, both halves of the flash, four screens.
// REQ: OA-DSP-181
#[test]
fn isr_moves_shortens_and_leaves_out_nothing() {
    let (mut words, mut counted) = (0, 0);
    for view in [(240, 180), (400, 300), (800, 600), (1920, 1080)] {
        for flash in [Flash::Static, Flash::On, Flash::Off] {
            for look in [Look::Product, Look::Eram] {
                for (n, side, detail, claims) in [
                    (60, 2_000_000, Some(TrafficBlockDetail::Full), 0),
                    (60, 25_000_000, None, 0),
                    (30, 25_000_000, None, CLAIM_ADDRESS),
                    (200, 8_000_000, None, CLAIM_ADDRESS),
                ] {
                    let (w, c) = compare(Scene {
                        n,
                        detail,
                        look,
                        flash,
                        view,
                        side,
                        tall: side,
                        claims,
                        every: 2,
                        tests: BOX_TESTS_MAX,
                        swatch: None,
                    });
                    words += w;
                    counted += c;
                }
            }
        }
    }
    assert!(words > 200 && counted > 200, "{words} {counted}");
}

/// The altitudes the rows show with an alert's doubt or mark after them: every aircraft of a scene that
/// has one flies at 27,000 ft, and a shortened block's last row ends in the mark.
fn shortened_with_altitude(list: &DisplayList) -> usize {
    rows(list)
        .iter()
        .filter(|row| row.6.starts_with("270") && row.6.ends_with(MORE_MARK))
        .count()
}

// Derivation: `ISR` is no row of a block, so a block with an alert that is shortened for room keeps the
// altitude it has without the mark, in both halves of the flash and in both looks. The traffic is
// crowded enough that shortened blocks ending in their altitude are on the scope.
// REQ: OA-DSP-085, OA-DSP-181
#[test]
fn a_shortened_alerting_block_keeps_its_altitude_beside_isr() {
    for look in [Look::Product, Look::Eram] {
        let mut halves = Vec::new();
        for flash in [Flash::On, Flash::Off] {
            let mut kept = 0;
            for n in [60, 100, 200] {
                let scene = Scene {
                    n,
                    detail: Some(TrafficBlockDetail::Full),
                    look,
                    flash,
                    view: (800, 600),
                    side: 25_000_000,
                    tall: 25_000_000,
                    claims: 0,
                    every: 1,
                    tests: BOX_TESTS_MAX,
                    swatch: None,
                };
                compare(scene);
                let with = shortened_with_altitude(&frame(scene, true).list);
                assert_eq!(with, shortened_with_altitude(&frame(scene, false).list));
                kept += with;
            }
            assert!(kept > 0, "{look:?} {flash:?}");
            halves.push(kept);
        }
        assert_eq!(halves[0], halves[1], "{look:?}");
    }
}

// Derivation: one aircraft alone has room for the word. Its full block has no tag, so the word
// stands under the last row, a pitch of 14 px down; with the `ADR?` claim the block has a tag row
// and the word stands after it, at its height. A symbol-only block with nothing else has no row,
// so the word stands where its first row would.
// REQ: OA-DSP-181
#[test]
fn a_lone_aircraft_has_the_word_after_its_tags_or_under_its_block() {
    for (detail, claims, after_tags) in [
        (TrafficBlockDetail::Full, 0, false),
        (TrafficBlockDetail::Full, CLAIM_ADDRESS, true),
        (TrafficBlockDetail::SymbolOnly, 0, false),
    ] {
        let scene = Scene {
            n: 1,
            detail: Some(detail),
            look: Look::Product,
            flash: Flash::Static,
            view: (800, 600),
            side: 1,
            tall: 1,
            claims,
            every: 2,
            tests: BOX_TESTS_MAX,
            swatch: None,
        };
        // Aircraft 0 is marked, and alerts, so its first row is its alert tag.
        assert_eq!(compare(scene), (1, 0), "{detail:?}");
        let all = rows(&frame(scene, true).list);
        let word = all.last().unwrap();
        let above = &all[all.len() - 2];
        if after_tags {
            let tags = all.iter().find(|row| row.6 == "ADR?").unwrap();
            assert_eq!(word.1, tags.1);
            assert!(word.0 > tags.0, "{word:?} {tags:?}");
        } else {
            assert_eq!((word.0, word.1), (above.0, above.1 + 14 * 16), "{detail:?}");
        }
    }
}

// Derivation: the word covers nothing, and a swatch of the weather legend says which colour is which
// level. With no tag the word's one place is under the block. A swatch inside the word's ink there,
// 4 px from its box, meets no part of the block, so the block stands as it did and the word is
// counted as not shown.
// Break: leave the swatches out of what the word keeps clear of.
// REQ: OA-DSP-181
#[test]
fn a_swatch_of_the_weather_legend_is_not_covered() {
    let scene = Scene {
        n: 1,
        detail: Some(TrafficBlockDetail::Full),
        look: Look::Product,
        flash: Flash::Static,
        view: (800, 600),
        side: 1,
        tall: 1,
        claims: 0,
        every: 2,
        tests: BOX_TESTS_MAX,
        swatch: None,
    };
    let free = frame(scene, true).list;
    let at = free.texts.x.len() - 1;
    assert_eq!(text_at(&free, at), "ISR");
    let b = text_row_bounds(&free, at).unwrap();
    let covered = Scene {
        swatch: Some([b.x0 + 4, b.y0 + 4, b.x1 - 4, b.y1 - 4]),
        ..scene
    };
    assert_eq!(compare(covered), (0, 1));
    assert_eq!(rows(&frame(covered, true).list)[..], rows(&free)[..at]);
}

// Derivation: with fewer box tests than the traffic needs, the marks whose turn has come are
// written as they would be with enough, and every other one is in the count: words and count are
// all the marked aircraft, checked in `compare`. With none, no word is written.
// REQ: OA-DSP-181
#[test]
fn a_mark_the_work_bound_leaves_untried_is_counted_as_not_shown() {
    let scene = |tests| Scene {
        n: 200,
        detail: Some(TrafficBlockDetail::Full),
        look: Look::Product,
        flash: Flash::Static,
        view: (1920, 1080),
        side: 60_000_000,
        tall: 35_000_000,
        claims: 0,
        every: 2,
        tests,
        swatch: None,
    };
    let whole = rows(&frame(scene(usize::MAX), true).list);
    let (all, left) = compare(scene(usize::MAX));
    assert_eq!(compare(scene(BOX_TESTS_MAX)), (all, left));
    let (mut before, mut partly) = (0, 0);
    for tests in (0..=600).step_by(30) {
        let (words, counted) = compare(scene(tests));
        let some = rows(&frame(scene(tests), true).list);
        assert_eq!(some[..], whole[..some.len()], "{tests}");
        assert_eq!(words + counted, 100);
        assert!(words >= before, "{tests}: {words} after {before}");
        before = words;
        partly += u32::from(words > 0 && words < all);
    }
    assert_eq!(compare(scene(0)), (0, 100));
    assert!(partly > 2, "{partly} of {all}");
}

/// 5,000 marked aircraft as they are hardest on the word's placing: over the whole screen, and
/// crowded into a band of a few rows, one row and one spot; and with no block, when every one of
/// them is tried.
fn crowds() -> [(&'static str, Scene); 7] {
    let scene = |side, tall| Scene {
        n: 5_000,
        detail: Some(TrafficBlockDetail::Full),
        look: Look::Product,
        flash: Flash::Static,
        view: (1920, 1080),
        side,
        tall,
        claims: 0,
        every: 1,
        tests: BOX_TESTS_MAX,
        swatch: None,
    };
    let bare = |side, tall| Scene {
        detail: Some(TrafficBlockDetail::SymbolOnly),
        view: (3840, 2160),
        ..scene(side, tall)
    };
    [
        ("whole screen", scene(130_000_000, 58_000_000)),
        ("a band", scene(130_000_000, 2_000_000)),
        ("one row", scene(130_000_000, 1)),
        ("one spot", scene(500_000, 500_000)),
        ("whole screen, no blocks", bare(130_000_000, 58_000_000)),
        ("a band, no blocks", bare(130_000_000, 2_000_000)),
        ("one row, no blocks", bare(130_000_000, 1)),
    ]
}

// Timing, not a check: run on GitHub in release mode with the ignored tests of this name. The
// blocks' own time is the drawing and placing that a frame with no mark does too.
// REQ: OA-DSP-181
#[test]
#[ignore = "timing: prints, checks nothing"]
fn timing_of_isr_for_5000_marked_aircraft() {
    for (name, scene) in crowds() {
        let mut times: Vec<(Duration, Duration)> = Vec::new();
        let mut shown = 0;
        for _ in 0..15 {
            let f = frame(scene, true);
            shown = scene.n as usize - f.not_shown;
            times.push((f.isr, f.blocks));
        }
        times.sort_unstable();
        eprintln!(
            "TIMING isr {name}: median {:?} worst {:?} of 15; blocks {:?}; {shown} of {} shown",
            times[7].0, times[14].0, times[7].1, scene.n
        );
    }
}
