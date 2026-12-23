//! Weather on the reference display, end to end (OA-DSP-187 to OA-DSP-192, OA-WX-016, OA-WX-017): a real
//! NOAA file and a synthetic grid become a layer, the layer goes through the frame's wire format, and the
//! reference display draws it under the picture of a recorded frame. The reference display names no engine
//! crate (OA-DIF-007), so this test, which may, lives with the kit.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display::core::list::DisplayList;
use oa_display::core::palette;
use oa_display::core::project::{project, projection_new, Projection};
use oa_display::core::weather::{WX_LAYER, WX_TEXT_LAYER};
use oa_display_interface as dif;
use oa_display_kit::{load_dir, Step};
use oa_display_kit_reference::synthetic_adaptation;
use oa_reference_display::display::{Display, DisplaySetup};
use oa_wx::testenc::{message, Spec};
use oa_wx::{build, decode, decode_gz, Config, Mode, Window, STALE_LIMIT_S};
use std::io::Write as _;
use std::path::PathBuf;

const SAMPLE: &[u8] = include_bytes!(
    "../../../testdata/noaa-mrms/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz"
);

fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/kit")
}

/// The first frame of the first recorded scenario, decoded.
fn recorded_frame() -> dif::PresentationFrame {
    let all = load_dir(&committed()).unwrap();
    let bytes = all
        .iter()
        .flat_map(|s| s.steps.iter())
        .find_map(|step| match step {
            Step::Frame { bytes, .. } => Some(bytes.clone()),
            _ => None,
        })
        .unwrap();
    dif::decode(&bytes).unwrap().0
}

fn display(weather_cells: usize, centre: Option<(i32, i32)>) -> Display {
    let mut a = synthetic_adaptation().unwrap();
    a.profile.weather_cells = weather_cells;
    if let Some((lat, lon)) = centre {
        a.view.centre_lat_e7 = lat;
        a.view.centre_lon_e7 = lon;
    }
    Display::new(&DisplaySetup {
        snapshot: &a.snapshot,
        view: a.view,
        profile: a.profile,
        msaw_marker_budget: a.msaw_marker_budget,
    })
    .unwrap()
}

/// Through the frame's bytes and back.
fn on_the_wire(f: &dif::PresentationFrame) -> dif::PresentationFrame {
    let mut bytes = Vec::new();
    dif::encode(f, &mut bytes).unwrap();
    dif::decode(&bytes).unwrap().0
}

/// A 1 degree square of synthetic weather about `centre`: level 2 in the west half, level 4 in the
/// east half and one level 6 point, valid at the time of `Spec::small`.
fn synthetic(centre: (i32, i32)) -> oa_wx::Mosaic {
    let mut spec = Spec::small(100, 100);
    spec.la1 = i64::from(centre.0) / 10 + 500_000;
    spec.lo1 = i64::from(centre.1) / 10 - 500_000 + 360_000_000;
    decode(&message(&spec, &|c, r| {
        Some(if (c, r) == (80, 20) {
            580
        } else if c < 50 {
            300
        } else {
            480
        })
    }))
    .unwrap()
}

fn layer_frame(
    mut frame: dif::PresentationFrame,
    m: &oa_wx::Mosaic,
    mode: Mode,
    window: Window,
    age_s: i64,
) -> dif::PresentationFrame {
    let l = build(Some(m), &Config::new(mode, window), m.valid_s + age_s).unwrap();
    l.append_to(&mut frame);
    on_the_wire(&frame)
}

fn window_of(m: &oa_wx::Mosaic) -> Window {
    Window {
        south_e7: m.grid.lat_e7(m.grid.nj - 1) as i32,
        west_e7: m.grid.lon_e7(0) as i32,
        north_e7: m.grid.lat_e7(0) as i32,
        east_e7: m.grid.lon_e7(m.grid.ni - 1) as i32,
    }
}

type Rect = (i32, i32, i32, i32, u8, u8);

fn rects(l: &DisplayList) -> Vec<Rect> {
    (0..l.rects.x0.len())
        .map(|i| {
            (
                l.rects.x0[i],
                l.rects.y0[i],
                l.rects.x1[i],
                l.rects.y1[i],
                l.rects.colour[i],
                l.rects.layer[i],
            )
        })
        .collect()
}

fn texts(l: &DisplayList) -> Vec<(String, u8, u8)> {
    (0..l.texts.x.len())
        .map(|i| {
            let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
            (
                l.text[s..s + n].to_owned(),
                l.texts.colour[i],
                l.texts.layer[i],
            )
        })
        .collect()
}

fn is_weather_colour(c: u8) -> bool {
    is_level_colour(c) || c == palette::WX_NOCOV
}

fn is_level_colour(c: u8) -> bool {
    (palette::WX_1..=palette::WX_6).contains(&c)
}

/// The rectangles under the map in a level's colour, and the marks of no coverage there.
fn levels_and_marks(l: &DisplayList) -> (usize, usize) {
    let under: Vec<Rect> = rects(l).into_iter().filter(|r| r.5 == WX_LAYER).collect();
    (
        under.iter().filter(|r| is_level_colour(r.4)).count(),
        under.iter().filter(|r| r.4 == palette::WX_NOCOV).count(),
    )
}

// REQ: OA-DSP-192
#[test]
fn a_display_with_no_room_for_weather_draws_none_and_the_picture_is_unchanged() {
    // Derivation: the session's profile reserves no weather room (`weather_cells` 0): a frame that
    // carries a weather layer draws the list the same frame without it draws, and the kit's recorded
    // frames carry none, so their pictures are what they were.
    // Break: draw weather whatever the profile says.
    let plain = recorded_frame();
    let m = synthetic((419_786_000, -879_048_000));
    let with = layer_frame(plain.clone(), &m, Mode::Terminal, window_of(&m), 30);
    assert!(with
        .overlays
        .iter()
        .any(|o| o.kind == dif::OVERLAY_WX_LAYER));
    let mut a = display(0, None);
    let mut b = display(0, None);
    a.draw(&plain).unwrap();
    b.draw(&with).unwrap();
    assert_eq!(a.scope_list(), b.scope_list());
    assert!(!rects(b.scope_list()).iter().any(|r| is_weather_colour(r.4)));
}

// REQ: OA-DSP-187, OA-DSP-189
#[test]
fn a_display_with_room_draws_the_rectangles_the_legend_and_the_age_and_nothing_else_changes() {
    // Derivation: the synthetic grid has a level 2 west half and a level 4 east half and one level 6
    // point in 100 by 100 points (25 by 25 blocks): a handful of rectangles of levels 2, 4 and 6.
    // The picture of the same frame with no weather is a subset of the picture with it, and what
    // is added is rectangles of the weather colours, the legend's swatches and digits and the age row.
    // Break: push the weather rectangles on layer 6.
    let plain = recorded_frame();
    let centre = (419_786_000, -879_048_000);
    let m = synthetic(centre);
    let mut base = display(2048, None);
    base.draw(&plain).unwrap();
    let before = base.scope_list().clone();
    let mut shown = display(2048, None);
    let with = layer_frame(plain, &m, Mode::Terminal, window_of(&m), 90);
    shown.draw(&with).unwrap();
    let after = shown.scope_list();
    // Other primitives are the same, in the same order.
    assert_eq!(before.lines, after.lines);
    assert_eq!(before.circles, after.circles);
    assert_eq!(before.polylines, after.polylines);
    let (rb, ra) = (rects(&before), rects(after));
    let weather: Vec<&Rect> = ra.iter().filter(|r| is_weather_colour(r.4)).collect();
    let others: Vec<Rect> = ra
        .iter()
        .filter(|r| !is_weather_colour(r.4))
        .copied()
        .collect();
    assert_eq!(rb, others);
    let (cells, marks): (Vec<&&Rect>, Vec<&&Rect>) = weather
        .iter()
        .filter(|r| r.5 == WX_LAYER)
        .partition(|r| is_level_colour(r.4));
    // The map is wider than the window, and says so of what is past it.
    assert!(!marks.is_empty());
    let swatches: Vec<&&Rect> = weather.iter().filter(|r| r.5 == WX_TEXT_LAYER).collect();
    assert!(cells.len() >= 3, "{} rectangles", cells.len());
    assert_eq!(cells.len() + marks.len() + swatches.len(), weather.len());
    // Terminal legend: six swatches and the four edges of the no-coverage one; the cells are of the levels in the grid (2, 4 and 6 on the
    // terminal scale: 30.0 is 2, 48.0 is 4 and 58.0 is 6).
    assert_eq!(swatches.len(), 10);
    let mut levels: Vec<u8> = cells.iter().map(|r| r.4 - 15).collect();
    levels.sort_unstable();
    levels.dedup();
    assert_eq!(levels, [2, 4, 6]);
    // Text: everything the plain picture drew, and the age row, six digits and "NO COV".
    let (tb, ta) = (texts(&before), texts(after));
    let extra: Vec<&(String, u8, u8)> = ta.iter().filter(|t| !tb.contains(t)).collect();
    assert_eq!(extra.len(), 8, "{extra:?}");
    assert!(extra
        .iter()
        .any(|t| t.0 == "WX TERMINAL MRMS 1 MIN OLD" && t.1 == palette::TEXT));
    for d in 1..=6 {
        assert!(extra
            .iter()
            .any(|t| t.0 == d.to_string() && t.1 == palette::DIM_TEXT));
    }
    assert!(ta.len() == tb.len() + 8);
}

// REQ: OA-DSP-189
#[test]
fn a_stale_layer_draws_no_rectangle_and_its_notice_in_the_alert_colour() {
    // Derivation: at 361 s the layer has no cell and says 6 minutes; the display draws the notice row in
    // the alert colour, no rectangle of weather and no legend, and the no-coverage pattern over the
    // map, which then has no weather data. The same with none received.
    // Break: draw the cells of a stale layer, or leave the map of one blank.
    let plain = recorded_frame();
    let m = synthetic((419_786_000, -879_048_000));
    let stale = layer_frame(
        plain.clone(),
        &m,
        Mode::EnRoute,
        window_of(&m),
        i64::from(STALE_LIMIT_S) + 1,
    );
    let mut d = display(2048, None);
    d.draw(&stale).unwrap();
    assert!(!rects(d.scope_list())
        .iter()
        .any(|r| is_weather_colour(r.4) && r.5 != WX_LAYER));
    let (levels, marks) = levels_and_marks(d.scope_list());
    assert!(levels == 0 && marks > 0);
    let t = texts(d.scope_list());
    let row = t
        .iter()
        .find(|t| t.0 == "WX STALE 6 MIN OLD, NOT DRAWN; REPORT TO TECHNICIAN")
        .unwrap();
    assert_eq!((row.1, row.2), (palette::ALERT, WX_TEXT_LAYER));
    // And a layer with nothing received.
    let mut none = plain;
    build(None, &Config::new(Mode::EnRoute, window_of(&m)), 0)
        .unwrap()
        .append_to(&mut none);
    let mut d = display(2048, None);
    d.draw(&on_the_wire(&none)).unwrap();
    assert_eq!(levels_and_marks(d.scope_list()), (0, marks));
    assert!(texts(d.scope_list())
        .iter()
        .any(|t| t.0.starts_with("WX NOT RECEIVED") && t.1 == palette::ALERT));
}

// REQ: OA-DSP-191
#[test]
fn a_display_with_less_room_than_cells_counts_the_rest_and_says_so() {
    // Derivation: a display given room for 2 cells takes 2 and says how many it could not draw; the
    // synthetic grid makes more than 2 rectangles.
    // Break: drop the not-drawn row.
    let plain = recorded_frame();
    let m = synthetic((419_786_000, -879_048_000));
    let with = layer_frame(plain, &m, Mode::Terminal, window_of(&m), 10);
    let n_cells = with
        .overlays
        .iter()
        .filter(|o| o.kind == dif::OVERLAY_WX_CELL)
        .count();
    assert!(n_cells > 2);
    let mut d = display(2, None);
    d.draw(&with).unwrap();
    assert_eq!(levels_and_marks(d.scope_list()).0, 2);
    let want = format!("WX {} CELLS NOT DRAWN", n_cells - 2);
    assert!(
        texts(d.scope_list())
            .iter()
            .any(|t| t.0 == want && t.1 == palette::ALERT),
        "{want}"
    );
}

// REQ: OA-WX-017, OA-DSP-187
#[test]
fn the_real_file_is_drawn_by_the_reference_display_at_the_place_it_has_heavy_weather() {
    // Derivation: the sample has a 51.0 dBZ point (level 5) at 45.785 N, 122.995 W (column 700, row
    // 921); a scope centred there with a window of 1 degree each way draws a level 5 rectangle (terminal), and the
    // en route scope draws that point as level 6 (EXTREME); the age is 1 minute at 60 s.
    // Break: bin the 51.0 dBZ point as level 4.
    let m = decode_gz(SAMPLE).unwrap();
    let centre = (457_850_000, -1_229_950_000);
    let window = Window {
        south_e7: centre.0 - 10_000_000,
        west_e7: centre.1 - 10_000_000,
        north_e7: centre.0 + 10_000_000,
        east_e7: centre.1 + 10_000_000,
    };
    for (mode, level, words) in [
        (Mode::Terminal, 5u8, "WX TERMINAL MRMS 1 MIN OLD"),
        (Mode::EnRoute, 6, "WX ENROUTE MRMS 1 MIN OLD"),
    ] {
        let frame = layer_frame(recorded_frame(), &m, mode, window, 60);
        let mut d = display(2048, Some(centre));
        d.draw(&frame).unwrap();
        let drawn: Vec<u8> = rects(d.scope_list())
            .iter()
            .filter(|r| r.5 == WX_LAYER && is_weather_colour(r.4))
            .map(|r| r.4 - 15)
            .collect();
        assert!(drawn.contains(&level), "{mode:?}: {drawn:?}");
        assert!(texts(d.scope_list()).iter().any(|t| t.0 == words));
    }
}

// ---- the display does not trust the engine alone, and drops by level ---------------------------

/// A header of `state`, an area that is the globe and rectangles of `levels`, 0.02 degree each, in a
/// row east of `centre`, put into a frame without the wire's checks.
fn hand_made(state: u8, levels: &[u8], centre: (i32, i32)) -> dif::PresentationFrame {
    let mut f = recorded_frame();
    f.overlays.push(dif::Overlay {
        kind: dif::OVERLAY_WX_LAYER,
        state,
        a: 60,
        b: 360,
        ..dif::Overlay::default()
    });
    f.overlays.push(dif::Overlay {
        kind: dif::OVERLAY_WX_EXTENT,
        a: -900_000_000,
        b: -1_800_000_000,
        c: 900_000_000,
        d: 1_800_000_000,
        ..dif::Overlay::default()
    });
    for (i, &level) in levels.iter().enumerate() {
        let west = centre.1 + i32::try_from(i).unwrap() * 300_000;
        f.overlays.push(dif::Overlay {
            kind: dif::OVERLAY_WX_CELL,
            state: level,
            a: centre.0,
            b: west,
            c: centre.0 + 200_000,
            d: west + 200_000,
            ..dif::Overlay::default()
        });
    }
    f
}

/// The levels of the weather rectangles under the map (7 for the edges of a no-coverage one).
fn levels_drawn(d: &Display) -> Vec<u8> {
    let mut got: Vec<u8> = rects(d.scope_list())
        .iter()
        .filter(|r| r.5 == WX_LAYER && is_weather_colour(r.4))
        .map(|r| {
            if r.4 == palette::WX_NOCOV {
                dif::WX_LEVEL_NO_COVERAGE
            } else {
                r.4 - 15
            }
        })
        .collect();
    got.sort_unstable();
    got
}

const O_HARE: (i32, i32) = (419_786_000, -879_048_000);
const EN_ROUTE_CURRENT: u8 = (dif::WX_MODE_EN_ROUTE << 4) | dif::WX_CURRENT;

// REQ: OA-DSP-189
#[test]
fn a_display_draws_no_rectangle_a_header_does_not_allow() {
    // Derivation: rectangles after a stale header, after an empty one and after one saying the
    // window is outside the grid draw nothing, and the map has the no-coverage pattern; in an en
    // route frame the levels 1, 3 and 5 are not drawn and are counted. A current header with no area
    // for its rectangles leaves the map marked as well as drawn on.
    // Break: draw whatever cells the frame carries.
    let stale = (dif::WX_MODE_EN_ROUTE << 4) | dif::WX_STALE;
    let none = (dif::WX_MODE_EN_ROUTE << 4) | dif::WX_NONE;
    for state in [stale, none, EN_ROUTE_CURRENT | dif::WX_OUTSIDE] {
        let mut d = display(64, Some(O_HARE));
        d.draw(&hand_made(state, &[2, 4], O_HARE)).unwrap();
        let (levels, marks) = levels_and_marks(d.scope_list());
        assert!(levels == 0 && marks > 0, "{state}");
    }
    for age in [361, -1, i32::MIN] {
        let mut old = hand_made(EN_ROUTE_CURRENT, &[2, 4], O_HARE);
        let head = old
            .overlays
            .iter_mut()
            .find(|o| o.kind == dif::OVERLAY_WX_LAYER)
            .unwrap();
        head.a = age;
        let mut d = display(64, Some(O_HARE));
        d.draw(&old).unwrap();
        let (levels, marks) = levels_and_marks(d.scope_list());
        assert!(levels == 0 && marks > 0, "age {age}");
    }
    let mut d = display(64, Some(O_HARE));
    d.draw(&hand_made(EN_ROUTE_CURRENT, &[1, 2, 3, 4, 5, 6], O_HARE))
        .unwrap();
    assert_eq!(levels_drawn(&d), [2, 4, 6]);
    assert!(texts(d.scope_list())
        .iter()
        .any(|t| t.0 == "WX 3 CELLS NOT DRAWN"));
    let mut nowhere = hand_made(EN_ROUTE_CURRENT, &[2], O_HARE);
    nowhere
        .overlays
        .retain(|o| o.kind != dif::OVERLAY_WX_EXTENT);
    let mut d = display(64, Some(O_HARE));
    d.draw(&nowhere).unwrap();
    let (levels, marks) = levels_and_marks(d.scope_list());
    assert!(levels == 1 && marks > 0);
}

// REQ: OA-DSP-191
#[test]
fn room_runs_out_from_the_lowest_level_and_never_hides_a_place_without_data() {
    // Derivation: room for 3 rectangles. The frame has levels 1 to 6 and first of all a level 6 ten
    // degrees away. The one off the picture takes no room: 6, 5 and 4 are drawn. With one of no
    // coverage in the frame too it would be left out, so no rectangle is drawn, the map has the
    // pattern all over, as before any file, and the row says that the drawing failed. With room for
    // 8, everything on the picture is drawn, the no-coverage one as its four edges.
    // Break: cap in the frame's order, or before the cull; or count the no-coverage one and go on.
    let terminal = (dif::WX_MODE_TERMINAL << 4) | dif::WX_CURRENT;
    let mut f = hand_made(terminal, &[1, 2, 3, 4, 5, 6, 7], O_HARE);
    let mut away = *f.overlays.last().unwrap();
    away.state = 6;
    away.a += 100_000_000;
    away.c += 100_000_000;
    let first_cell = f
        .overlays
        .iter()
        .position(|o| o.kind == dif::OVERLAY_WX_CELL)
        .unwrap();
    f.overlays.insert(first_cell, away);
    let mut d = display(3, Some(O_HARE));
    let mut levels_only = f.clone();
    levels_only
        .overlays
        .retain(|o| o.kind != dif::OVERLAY_WX_CELL || o.state != dif::WX_LEVEL_NO_COVERAGE);
    d.draw(&levels_only).unwrap();
    assert_eq!(levels_drawn(&d), [4, 5, 6]);
    let mut none = display(3, Some(O_HARE));
    none.draw(&hand_made(
        dif::WX_NONE | (dif::WX_MODE_TERMINAL << 4),
        &[],
        O_HARE,
    ))
    .unwrap();
    d.draw(&f).unwrap();
    let marks = levels_drawn(&d);
    assert!(
        !marks.is_empty() && marks.iter().all(|&l| l == 7),
        "{marks:?}"
    );
    assert_eq!(marks, levels_drawn(&none));
    let rows = texts(d.scope_list());
    assert!(
        rows.iter()
            .any(|t| t.0 == "WX DRAWING FAILED; REPORT TO TECHNICIAN"),
        "{rows:?}"
    );
    let mut d = display(8, Some(O_HARE));
    d.draw(&f).unwrap();
    assert_eq!(levels_drawn(&d), [1, 2, 3, 4, 5, 6, 7, 7, 7, 7]);
}

// ---- the departure of a rectangle from its cell, with the display's own projection --------------

/// Sixteenths of a pixel in a nautical mile of `proj` at its centre.
fn units_per_nm(proj: &Projection, centre: (i32, i32)) -> f64 {
    let a = project(proj, centre.0, centre.1).unwrap();
    let b = project(proj, centre.0 + 1_000_000, centre.1).unwrap();
    f64::from(a.1 - b.1).abs() / 6.0
}

/// For one rectangle: how far a point of its true edges lies outside the box of its projected
/// corners, and how far the box stands off a true edge at most, both in sixteenths.
fn box_against_cell(proj: &Projection, c: &oa_wx::Cell) -> (i32, i32) {
    let at = |lat: i32, lon: i32| project(proj, lat, lon).unwrap();
    let corners = [
        at(c.south_e7, c.west_e7),
        at(c.south_e7, c.east_e7),
        at(c.north_e7, c.west_e7),
        at(c.north_e7, c.east_e7),
    ];
    let x0 = corners.iter().map(|p| p.0).min().unwrap();
    let x1 = corners.iter().map(|p| p.0).max().unwrap();
    let y0 = corners.iter().map(|p| p.1).min().unwrap();
    let y1 = corners.iter().map(|p| p.1).max().unwrap();
    let (mut outside, mut stands_off) = (0, 0);
    for k in 0..=32i64 {
        let along = |a: i32, b: i32| {
            i32::try_from(i64::from(a) + (i64::from(b) - i64::from(a)) * k / 32).unwrap()
        };
        let lat = along(c.south_e7, c.north_e7);
        let lon = along(c.west_e7, c.east_e7);
        let west = at(lat, c.west_e7);
        let east = at(lat, c.east_e7);
        let south = at(c.south_e7, lon);
        let north = at(c.north_e7, lon);
        for p in [west, east, south, north] {
            outside = outside
                .max(x0 - p.0)
                .max(p.0 - x1)
                .max(y0 - p.1)
                .max(p.1 - y1);
        }
        // The screen's y runs down: the south edge is at the box's larger y.
        stands_off = stands_off
            .max((west.0 - x0).abs())
            .max((x1 - east.0).abs())
            .max((y1 - south.1).abs())
            .max((north.1 - y0).abs());
    }
    (outside, stands_off)
}

/// The rectangles of a strip 600 NM wide and `nj` rows tall with its north edge at `top`, at block
/// size `factor`: squares of half the block, alternately of two levels, and a budget one short of
/// their number, so the blocks double until each holds both.
fn strip(centre: (i32, i32), top: i32, factor: u32) -> Vec<oa_wx::Cell> {
    let half = (factor / 2).max(1);
    let nj: u32 = if factor == 8 { 64 } else { 128 };
    let half_width = 300.0 / (60.0 * (f64::from(centre.0) / 1.0e7).to_radians().cos());
    let ni = (2.0 * half_width / 0.01) as u32 / 128 * 128;
    let mut spec = Spec::small(ni, nj);
    spec.la1 = i64::from(top) / 10;
    // Half a block off the middle, so a rectangle lies across the centre's meridian: there the
    // parallel's bow is not hidden by the lean.
    spec.lo1 =
        i64::from(centre.1) / 10 - i64::from(ni) * 5_000 + i64::from(factor) * 5_000 + 360_000_000;
    let m = decode(&message(&spec, &|c, r| {
        Some(if factor == 4 || (c / half + r / half) % 2 == 0 {
            300
        } else {
            450
        })
    }))
    .unwrap();
    let mut cfg = Config::new(Mode::Terminal, window_of(&m));
    cfg.centre = Some(centre);
    cfg.max_cells = if factor == 4 {
        oa_wx::MAX_CELLS_LIMIT
    } else {
        usize::try_from((ni / half) * (nj / half)).unwrap() - 1
    };
    let l = build(Some(&m), &cfg, m.valid_s).unwrap();
    assert_eq!(l.factor, factor);
    l.cells
}

// REQ: OA-WX-010
#[test]
fn the_box_of_each_rectangle_holds_its_cell_and_departs_within_the_stated_figures() {
    // Derivation: a window 600 NM across about a display at 30, 40 and 48 N, its north, middle and
    // south strips, at every block size. The box of a rectangle's projected corners holds the true
    // cell but for the bow of the south parallel, at most 0.03 NM (a run is at most 38 NM wide:
    // w*w*tan(lat)/(8 R)); it stands off an edge by at most 0.5 NM up to block 8, and past it by
    // at most the figures of OA-WX-010. Weather may be drawn too wide, never left out.
    // Break: give every run RUN_MAX, or draw the box of the south west and north east corners.
    let stated = [
        (300_000_000, [0.53, 1.07, 2.20]),
        (400_000_000, [0.75, 1.50, 3.05]),
        (480_000_000, [0.98, 1.96, 3.95]),
    ];
    for (lat, coarse) in stated {
        let centre = (lat, -950_000_000);
        let proj = projection_new(centre.0, centre.1, 400.0, 16_000, 16_000, 0).unwrap();
        let unit = units_per_nm(&proj, centre);
        for (factor, limit) in [
            (4u32, 0.5),
            (8, 0.5),
            (16, coarse[0]),
            (32, coarse[1]),
            (64, coarse[2]),
        ] {
            let (mut outside, mut stands_off) = (0, 0);
            for top in [lat + 50_000_000, lat + 6_400_000, lat - 37_200_000] {
                for cell in strip(centre, top, factor) {
                    let (o, s) = box_against_cell(&proj, &cell);
                    outside = outside.max(o);
                    stands_off = stands_off.max(s);
                }
            }
            let (outside, stands_off) = (f64::from(outside) / unit, f64::from(stands_off) / unit);
            let mut out = std::io::stderr();
            writeln!(
                out,
                "departure lat {} factor {factor}: box {stands_off:.3} NM, outside {outside:.4} NM",
                lat / 10_000_000
            )
            .unwrap();
            assert!(outside <= 0.03, "lat {lat} factor {factor}: {outside}");
            assert!(
                stands_off <= limit,
                "lat {lat} factor {factor}: {stands_off}"
            );
        }
    }
}

// ---- the cost of a full en route frame -----------------------------------------------------------

// REQ: OA-WX-011
#[test]
fn a_full_en_route_frame_fits_and_is_drawn_whole() {
    // Derivation: 256 by 256 points in squares of 4 of two levels are 4,096 blocks, none joined:
    // 4,096 rectangles, the en route budget. The display with that room draws every one on its
    // picture. The sizes and times are written to the test's error stream.
    // Break: leave the en route budget at 2,048 (the blocks double and merge).
    let mut spec = Spec::small(256, 256);
    spec.la1 = i64::from(O_HARE.0) / 10 + 1_280_000;
    spec.lo1 = i64::from(O_HARE.1) / 10 - 1_280_000 + 360_000_000;
    let m = decode(&message(&spec, &|c, r| {
        Some(if (c / 4 + r / 4) % 2 == 0 { 300 } else { 480 })
    }))
    .unwrap();
    let plain = on_the_wire(&recorded_frame());
    let with = layer_frame(recorded_frame(), &m, Mode::EnRoute, window_of(&m), 30);
    let cells = with
        .overlays
        .iter()
        .filter(|o| o.kind == dif::OVERLAY_WX_CELL)
        .count();
    assert_eq!(cells, 4096);
    let mut bytes = (Vec::new(), Vec::new());
    dif::encode(&plain, &mut bytes.0).unwrap();
    dif::encode(&with, &mut bytes.1).unwrap();
    let mut a = synthetic_adaptation().unwrap();
    a.profile.weather_cells = 4096;
    a.view.centre_lat_e7 = O_HARE.0;
    a.view.centre_lon_e7 = O_HARE.1;
    a.view.range_nm = 100.0;
    let mut d = Display::new(&DisplaySetup {
        snapshot: &a.snapshot,
        view: a.view,
        profile: a.profile,
        msaw_marker_budget: a.msaw_marker_budget,
    })
    .unwrap();
    let mut time = |f: &dif::PresentationFrame| {
        let start = std::time::Instant::now();
        for _ in 0..50 {
            d.draw(f).unwrap();
        }
        start.elapsed() / 50
    };
    let (without, full) = (time(&plain), time(&with));
    assert_eq!(levels_and_marks(d.scope_list()).0, 4096);
    let start = std::time::Instant::now();
    let real = decode_gz(SAMPLE).unwrap();
    let decoded = start.elapsed();
    let window = Window {
        south_e7: 340_000_000,
        west_e7: -1_260_000_000,
        north_e7: 500_000_000,
        east_e7: -1_120_000_000,
    };
    let start = std::time::Instant::now();
    build(
        Some(&real),
        &Config::new(Mode::EnRoute, window),
        real.valid_s,
    )
    .unwrap();
    let cut_time = start.elapsed();
    // What is left on the engine's thread: taking a decoded file and making the layer of it, and
    // making it again after the view moved.
    let mosaic = std::sync::Arc::new(real);
    let mut feed = oa_wx::WeatherFeed::new(Config::new(Mode::EnRoute, window));
    feed.tick(mosaic.valid_s);
    let start = std::time::Instant::now();
    feed.offer_mosaic(mosaic.clone());
    let held = feed.layer(mosaic.valid_s);
    let new_file = start.elapsed();
    let moved = Window {
        east_e7: window.east_e7 - 5_000_000,
        ..window
    };
    let start = std::time::Instant::now();
    feed.set_view(moved, None);
    feed.layer(mosaic.valid_s);
    let view_change = start.elapsed();
    let start = std::time::Instant::now();
    feed.layer(mosaic.valid_s);
    let unchanged = start.elapsed();
    let mut out = std::io::stderr();
    writeln!(
        out,
        "weather engine thread: new file {new_file:?}, view change {view_change:?}, next frame \
         {unchanged:?} ({} rectangles)",
        held.cells.len()
    )
    .unwrap();
    writeln!(
        out,
        "weather cost: frame {} bytes without, {} with 4096 rectangles; draw {without:?} without, \
         {full:?} with; real file decode {decoded:?}, cut {:?}",
        bytes.0.len(),
        bytes.1.len(),
        cut_time
    )
    .unwrap();
}

// REQ: OA-WX-011
#[test]
fn the_whole_grid_is_cut_at_every_block_size_and_its_time_is_written_down() {
    // Derivation: the engine's thread takes a decoded file and moves the view, over the whole grid as
    // a view of 1,000 NM asks for it: the real file, one that fits past 64 points in a terminal scope
    // and one that fits at none. The longest of 20 is written to the test's error stream; the block
    // sizes are checked.
    // Break: stop at 64 points.
    let mosaic = std::sync::Arc::new(decode_gz(SAMPLE).unwrap());
    let mut out = std::io::stderr();
    let whole = |m: &std::sync::Arc<oa_wx::Mosaic>, mode, room: usize| {
        let all = window_of(m);
        let mut longest = [std::time::Duration::ZERO; 2];
        let mut factor = 0;
        for n in 1..=20 {
            let mut config = Config::new(mode, all);
            config.max_cells = room;
            let mut feed = oa_wx::WeatherFeed::new(config);
            feed.tick(m.valid_s);
            let moved = Window {
                east_e7: all.east_e7 - n * 100_000,
                ..all
            };
            let start = std::time::Instant::now();
            feed.offer_mosaic(m.clone());
            feed.layer(m.valid_s);
            longest[0] = longest[0].max(start.elapsed());
            let start = std::time::Instant::now();
            feed.set_view(moved, None);
            factor = feed.layer(m.valid_s).factor;
            longest[1] = longest[1].max(start.elapsed());
        }
        (longest, factor)
    };
    let scattered = |echo_every: u32| {
        // 16,000,000 points: the 24,500,000 of the real grid are past the size of a file unpacked.
        let mut spec = Spec::small(4_000, 4_000);
        spec.la1 = 54_995_000;
        spec.lo1 = 230_005_000;
        let bytes = message(&spec, &|c, r| match (c % 64, r % 64) {
            (30..=34, 30..=34) if (c / 64 + r / 64) % echo_every != 0 => None,
            (30, 30) => Some(300),
            _ => Some(-990),
        });
        std::sync::Arc::new(decode(&bytes).unwrap())
    };
    let (some, most) = (scattered(2), scattered(9));
    for (name, m, mode, room, want) in [
        ("real", &mosaic, Mode::EnRoute, 4_096, 64),
        ("real", &mosaic, Mode::Terminal, 2_048, 64),
        ("scattered", &some, Mode::EnRoute, 4_096, 4),
        ("scattered", &some, Mode::Terminal, 2_048, 128),
        ("none fits", &most, Mode::Terminal, 100, 0),
    ] {
        let ([new_file, view_change], factor) = whole(m, mode, room);
        assert_eq!(factor, want, "{name} {mode:?}");
        writeln!(
            out,
            "weather engine thread, whole grid, {name} {mode:?} room {room}: new file \
             {new_file:?}, view change {view_change:?} (block {factor})"
        )
        .unwrap();
    }
}
