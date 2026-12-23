//! Weather in the session (OA-WX-021).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;
use crate::input_log::{decode_input, encode_input, LogInput};
use crate::runtime::{
    regional_bound_rects, regional_clock_tick, regional_enable_weather, regional_notice_in_room,
    regional_offer_weather, regional_scope_list, regional_set_session_mode, regional_stage_weather,
    regional_step, regional_weather_trouble, regional_weather_view, RegionalRuntime,
};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{new_runtime, profile_for};
use crate::surveillance::SurveillanceConfig;
use oa_display_interface as dif;

// seal-allow: the committed public NOAA sample, compiled in; no data root is read
const SAMPLE: &[u8] = include_bytes!(
    "../../../testdata/noaa-mrms/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz"
);
/// The sample's valid time, 2026-12-20 23:58:42Z.
const VALID_S: i64 = 1_797_811_122;

/// A runtime that draws, centred where the sample has echoes (44 N, 119 W).
fn runtime() -> RegionalRuntime {
    runtime_at(440_000_000, -1_190_000_000, 150.0)
}

fn runtime_at(centre_lat_e7: i32, centre_lon_e7: i32, range_nm: f64) -> RegionalRuntime {
    let view = SurveillanceConfig {
        centre_lat_e7,
        centre_lon_e7,
        range_nm,
    };
    new_runtime(view, profile_for(true), false).expect("runtime")
}

/// The pixels of the scope that a no-coverage mark under the map covers, row by row.
fn marks(rt: &RegionalRuntime, width: usize, height: usize) -> Vec<bool> {
    use oa_display::core::palette::WX_NOCOV;
    painted(rt, (width, height), |colour| colour == WX_NOCOV)
}

/// The pixels of the scope that the weather's rectangles of the colours `of` cover, row by row.
fn painted(
    rt: &RegionalRuntime,
    (width, height): (usize, usize),
    of: impl Fn(u8) -> bool,
) -> Vec<bool> {
    use oa_display::core::weather::WX_LAYER;
    let r = &regional_scope_list(rt).rects;
    let mut pixels = vec![false; width * height];
    let clip = |v: i32, most: usize| usize::try_from(v >> 4).unwrap_or(0).min(most);
    for i in 0..r.x0.len() {
        if !of(r.colour[i]) || r.layer[i] != WX_LAYER {
            continue;
        }
        for y in clip(r.y0[i], height)..clip(r.y1[i] + 15, height) {
            pixels[y * width + clip(r.x0[i], width)..y * width + clip(r.x1[i] + 15, width)]
                .fill(true);
        }
    }
    pixels
}

/// The rectangles of the scope in a weather level's colour.
fn level_rects(rt: &RegionalRuntime) -> usize {
    use oa_display::core::palette::{WX_1, WX_6};
    let colours = &regional_scope_list(rt).rects.colour;
    colours.iter().filter(|c| (WX_1..=WX_6).contains(c)).count()
}

/// A cutoff with no events at `after_s` seconds past the sample's valid time; the frame as
/// published.
fn step(runtime: &mut RegionalRuntime, after_s: i64) -> dif::PresentationFrame {
    let load = ScaleLoad::new(LoadSpec {
        seed: 1,
        aircraft: 1,
        variant: LoadVariant::Dense,
    });
    let mut tick = regional_clock_tick(&load.batch(1).expect("batch"));
    tick.receipt_ns = (VALID_S + after_s) * 1_000_000_000;
    regional_step(runtime, &tick).expect("step");
    dif::decode(runtime.presentation_bytes())
        .expect("decodes")
        .0
}

fn header(frame: &dif::PresentationFrame) -> Option<&dif::Overlay> {
    frame
        .overlays
        .iter()
        .find(|o| o.kind == dif::OVERLAY_WX_LAYER)
}

fn cells(frame: &dif::PresentationFrame) -> usize {
    frame
        .overlays
        .iter()
        .filter(|o| o.kind == dif::OVERLAY_WX_CELL)
        .count()
}

fn file(bytes: &[u8]) -> WeatherFile {
    WeatherFile {
        size: bytes.len() as u64,
        sha256: oa_sha256::sha256(bytes),
        stored: true,
    }
}

/// A file as the watch gives it to the engine: the grid staged, then the record.
fn offer(runtime: &mut RegionalRuntime, bytes: &[u8]) -> Result<(), String> {
    let decoded = crate::weather_watch::decode(bytes);
    regional_stage_weather(runtime, oa_sha256::sha256(bytes), decoded);
    regional_offer_weather(runtime, &file(bytes))
}

// REQ: OA-WX-021
#[test]
fn the_session_shows_the_sample_ages_it_keeps_it_past_a_refusal_and_drops_it_when_stale() {
    // Derivation: the sample offered, a cutoff 120 s after its valid time: a header that says
    // current, 2 minutes, rectangles, the legend and the age row on the scope. A file that is none
    // at 180 s: the same rectangles, the refusal and the age of the good file. Current at 360 s,
    // and at 361 s the same
    // file is stale: no rectangle.
    // Break: do not make the layer anew at each frame, or drop the held file on a refusal.
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    offer(&mut rt, SAMPLE).unwrap();
    let frame = step(&mut rt, 120);
    let head = header(&frame).expect("a header");
    assert_eq!(head.state, (dif::WX_MODE_EN_ROUTE << 4) | dif::WX_CURRENT);
    assert_eq!(head.a, 120);
    // The map is some 1,100 NM wide on this screen, and the sample fits the budget at 16 points.
    assert_eq!(head.text.as_str(), "WX ENROUTE MRMS 2 MIN OLD BLOCK 8");
    let drawn = cells(&frame);
    assert!(drawn > 0);
    let texts = crate::runtime::regional_scope_texts(&rt);
    for want in ["WX ENROUTE MRMS 2 MIN OLD BLOCK 8", "NO COV", "2", "4", "6"] {
        assert!(texts.iter().any(|t| t == want), "{want}: {texts:?}");
    }
    offer(&mut rt, b"no weather").unwrap();
    let frame = step(&mut rt, 180);
    let head = header(&frame).unwrap();
    assert!(head.state & dif::WX_REFUSED != 0);
    assert_eq!(
        head.text.as_str(),
        "WX FILE REFUSED: gzip layer: not a gzip file; LAST GOOD 3 MIN OLD; REPORT TO TECHNICIAN \
         BLOCK 8"
    );
    assert_eq!(cells(&frame), drawn);
    let too_long = WeatherFile {
        size: MAX_FILE_BYTES as u64 + 1,
        sha256: [0; 32],
        stored: true,
    };
    regional_offer_weather(&mut rt, &too_long).unwrap();
    // The session takes no gap over 60 s between frames: the limit is reached second by second.
    for after_s in [240, 300, 360] {
        let frame = step(&mut rt, after_s);
        assert_eq!(
            header(&frame).unwrap().state & 3,
            dif::WX_CURRENT,
            "{after_s}"
        );
    }
    let frame = step(&mut rt, 361);
    let head = header(&frame).unwrap();
    assert_eq!(head.state & 3, dif::WX_STALE);
    assert_eq!(cells(&frame), 0);
    assert!(head.text.as_str().starts_with("WX STALE 6 MIN OLD"));
}

/// How many points of the sample have a value in any rectangle of it, from sums over the grid.
struct Held {
    grid: oa_wx::Grid,
    /// For each row and column, the points with a value above and left of it.
    sums: Vec<u32>,
}

impl Held {
    fn new(m: &oa_wx::Mosaic) -> Held {
        let wide = m.grid.ni as usize + 1;
        let mut sums = vec![0u32; wide * (m.grid.nj as usize + 1)];
        for row in 0..m.grid.nj {
            let mut line = 0;
            for col in 0..m.grid.ni {
                let sample = m.sample(col, row);
                line += u32::from(sample.is_some_and(|s| s != oa_wx::Sample::NoCoverage));
                let at = (row as usize + 1) * wide + col as usize + 1;
                sums[at] = sums[at - wide] + line;
            }
        }
        Held { grid: m.grid, sums }
    }

    /// The points of the area from `south, west` to `north, east`, and those of them with a value.
    fn count(&self, (south, west): (i64, i64), (north, east): (i64, i64)) -> (i64, i64) {
        let g = &self.grid;
        let col = |lon: i64| (lon - i64::from(g.lo1_e7)).div_euclid(i64::from(g.di_e7));
        let row = |lat: i64| (i64::from(g.la1_e7) - lat).div_euclid(i64::from(g.dj_e7));
        let (c0, c1) = (col(west), col(east) + 2);
        let (r0, r1) = (row(north), row(south) + 2);
        let clip = |v: i64, most: u32| v.clamp(0, i64::from(most)) as usize;
        let (x0, x1) = (clip(c0, g.ni), clip(c1, g.ni));
        let (y0, y1) = (clip(r0, g.nj), clip(r1, g.nj));
        let sum = |x: usize, y: usize| i64::from(self.sums[y * (g.ni as usize + 1) + x]);
        let held = sum(x1, y1) + sum(x0, y0) - sum(x0, y1) - sum(x1, y0);
        ((c1 - c0) * (r1 - r0), held)
    }
}

// REQ: OA-WX-018, OA-DSP-187
#[test]
fn what_has_no_data_is_marked_at_every_range_and_what_has_data_is_not() {
    // Derivation: the session's own scope over the sample, from closer than one rectangle to wider
    // than the grid and beyond it, at both modes. For a point every 24 pixels of the map, every
    // point of the sample in the area under the square of 49 pixels each way about it is counted
    // (the bounds of 81 positions in it and a step more, so never less than the square): where none
    // has a value a mark of no coverage must lie in the square, and where all have one none may.
    // For the second the square is a block wider each way, as a mark covers the whole of a block that
    // holds a place without data. The row states the count of any cell that was left out: there is none.
    // Break: draw a no-coverage cell as its edges alone, leave what lies past the area the cells
    // speak for blank, or leave the map blank when the window is wholly outside the grid.
    const NEAR: i32 = 49;
    let sample = std::sync::Arc::new(oa_wx::decode_gz(SAMPLE).unwrap());
    let held = Held::new(&sample);
    let (en_route, terminal) = (Mode::EnRoute, Mode::Terminal);
    let views = [
        // Echoes and the coast, a scope's usual range.
        (440_000_000, -1_190_000_000, 150.0, en_route),
        // Inside the coverage.
        (410_000_000, -950_000_000, 60.0, terminal),
        // The ocean inside the grid, closer than a rectangle is wide.
        (300_000_000, -1_280_000_000, 8.0, en_route),
        // The grid's own west edge.
        (400_000_000, -1_300_000_000, 60.0, terminal),
        // Wider than the grid, and the most a run is given.
        (400_000_000, -950_000_000, 1_600.0, en_route),
        (400_000_000, -950_000_000, 1_600.0, terminal),
        // None of the grid.
        (400_000_000, -300_000_000, 150.0, en_route),
    ];
    let (mut all_bare, mut all_held) = (0, 0);
    let mut wrong = Vec::new();
    for (lat, lon, range, mode) in views {
        let view = format!("{lat} {lon} at {range} NM, {mode:?}");
        let mut rt = runtime_at(lat, lon, range);
        regional_enable_weather(&mut rt, WeatherSetup::new(mode)).unwrap();
        regional_stage_weather(&mut rt, oa_sha256::sha256(SAMPLE), Ok(sample.clone()));
        regional_offer_weather(&mut rt, &file(SAMPLE)).unwrap();
        let factor = header(&step(&mut rt, 60)).unwrap().d;
        let texts = crate::runtime::regional_scope_texts(&rt);
        assert!(
            !texts.iter().any(|t| t.contains("CELLS NOT DRAWN")),
            "{view}: {texts:?}"
        );
        let (p, _) = regional_weather_view(&rt).unwrap();
        let (width, height) = (p.width as usize, p.height as usize);
        let drawn = marks(&rt, width, height);
        let (right, top, bottom) = (p.width as i32 - 1, p.top_inset as i32, p.height as i32 - 1);
        // The pixels of a block of `factor` points of 0.6 NM, and a pixel for its edge.
        let half_map = f64::from(p.height - p.top_inset) / 2.0;
        let block = (f64::from(factor) * 0.6 * half_map / range).ceil() as i32 + 1;
        let (mut bare_here, mut held_here) = (0, 0);
        for y in (top..=bottom).step_by(24) {
            for x in (0..=right).step_by(24) {
                let square = |near: i32| {
                    let xs = ((x - near).max(0), (x + near).min(right));
                    (xs, ((y - near).max(top), (y + near).min(bottom)))
                };
                // The points under a square and those with a value, `None` where some of it is off
                // the globe.
                let count = |(xs, ys): ((i32, i32), (i32, i32))| {
                    let part = |(a, b): (i32, i32), k: i32| a + (b - a) * k / 8;
                    let under = (0..81).filter_map(|k| {
                        let (px, py) = (part(xs, k % 9), part(ys, k / 9));
                        unproject(&p, px * 16 + 8, py * 16 + 8)
                    });
                    let places: Vec<(i32, i32)> = under.collect();
                    let bounds = |of: fn(&(i32, i32)) -> i32| {
                        let (least, most) =
                            (places.iter().map(of).min(), places.iter().map(of).max());
                        let least = i64::from(least.unwrap_or(0));
                        let most = i64::from(most.unwrap_or(0));
                        let step = (most - least) / 8;
                        (least - step, most + step)
                    };
                    let ((south, north), (west, east)) = (bounds(|at| at.0), bounds(|at| at.1));
                    let (points, valued) = match places.is_empty() {
                        true => (0, 0),
                        false => held.count((south, west), (north, east)),
                    };
                    (points, valued, places.len() == 81)
                };
                let (xs, ys) = square(NEAR);
                let (_, valued, _) = count((xs, ys));
                let (points, wide_valued, on_globe) = count(square(NEAR + block));
                let marked = (ys.0..=ys.1).any(|row| {
                    let row = row as usize * width;
                    drawn[row + xs.0 as usize..=row + xs.1 as usize]
                        .iter()
                        .any(|m| *m)
                });
                if valued == 0 {
                    bare_here += 1;
                    if !marked {
                        wrong.push(format!("{view}: no data and no mark at {x}, {y}"));
                    }
                } else if wide_valued == points && on_globe {
                    held_here += 1;
                    if marked {
                        wrong.push(format!("{view}: data and a mark at {x}, {y}"));
                    }
                }
            }
        }
        eprintln!("weather marks: {view}: {bare_here} squares without data, {held_here} all data");
        all_bare += bare_here;
        all_held += held_here;
    }
    assert!(wrong.is_empty(), "{} squares: {wrong:#?}", wrong.len());
    assert!(all_bare > 500 && all_held > 100, "{all_bare} {all_held}");
}

// REQ: OA-WX-018, OA-DSP-187
#[test]
fn every_hole_wider_than_the_stated_size_has_a_mark_on_the_scope() {
    // Derivation: a grid of 4,000 by 3,500 points of no echo with a hole of 5 by 5 points (3 NM, one
    // point more than may be hidden) every 149 points: 149 is prime to 64, so the holes lie on the
    // lines and the corners between blocks as well as inside them. Bands of echoes in squares of 32
    // points make the block large in a wide view. At every range and mode, each hole on the map has
    // a pixel of a mark or a level in its own place widened by one block.
    // Break: judge a larger block by the count of its points with no value.
    use oa_display::core::palette::{WX_1, WX_6, WX_NOCOV};
    let mut spec = oa_wx::testenc::Spec::small(4_000, 3_500);
    (spec.la1, spec.lo1) = (54_995_000, 245_000_000);
    let hole = |c: u32, r: u32| r % 875 >= 264 && c % 149 < 5 && r % 149 < 5;
    let bytes = oa_wx::testenc::message(&spec, &|c, r| {
        if r % 875 < 200 {
            let odd = (c / 32 + r / 32) % 2 == 1;
            Some(if odd { 450 } else { 300 })
        } else {
            (!hole(c, r)).then_some(-990)
        }
    });
    let grid = std::sync::Arc::new(oa_wx::decode(&bytes).unwrap());
    let g = grid.grid;
    let (mut seen, mut sizes, mut wrong) = (0, Vec::new(), Vec::new());
    for range in [60.0, 150.0, 300.0, 1_000.0] {
        for mode in [Mode::EnRoute, Mode::Terminal] {
            let mut rt = runtime_at(380_000_000, -950_000_000, range);
            regional_enable_weather(&mut rt, WeatherSetup::new(mode)).unwrap();
            regional_stage_weather(&mut rt, oa_sha256::sha256(SAMPLE), Ok(grid.clone()));
            regional_offer_weather(&mut rt, &file(SAMPLE)).unwrap();
            let block = header(&step(&mut rt, 60)).unwrap().d;
            sizes.push(block);
            let (p, _) = regional_weather_view(&rt).unwrap();
            let (width, height) = (p.width as usize, p.height as usize);
            let drawn = painted(&rt, (width, height), |c| {
                c == WX_NOCOV || (WX_1..=WX_6).contains(&c)
            });
            let (mut here, mut unseen) = (0, 0);
            for (c, r) in (0..27)
                .flat_map(|i| (0..23).map(move |j| (i * 149, j * 149)))
                .filter(|&(c, r)| c + 5 <= g.ni && r + 5 <= g.nj && hole(c, r) && hole(c, r + 4))
            {
                let half = g.di_e7 / 2;
                let (west, north) = (g.lon_e7(c) as i32 - half, g.lat_e7(r) as i32 + half);
                let (east, south) = (west + 5 * g.di_e7, north - 5 * g.dj_e7);
                let at = |lat, lon| project(&p, lat, lon).unwrap();
                let corners = [
                    at(north, west),
                    at(north, east),
                    at(south, west),
                    at(south, east),
                ];
                let span = |of: fn(&(i32, i32)) -> i32| {
                    let least = corners.iter().map(of).min().unwrap();
                    let most = corners.iter().map(of).max().unwrap();
                    let wide = (most - least) * block / 5 + 32;
                    (
                        (least - wide) >> 4,
                        ((most + wide) >> 4) + 1,
                        (least + most) >> 5,
                    )
                };
                let (x, y) = (span(|p| p.0), span(|p| p.1));
                let on = |v: i32, from: u32, to: u32| (from as i32..to as i32).contains(&v);
                if !on(x.2, 0, p.width) || !on(y.2, p.top_inset, p.height) {
                    continue;
                }
                here += 1;
                let clip = |v: i32, most: usize| usize::try_from(v.max(0)).unwrap().min(most);
                let marked = (clip(y.0, height)..clip(y.1, height)).any(|row| {
                    let row = row * width;
                    drawn[row + clip(x.0, width)..row + clip(x.1, width)]
                        .iter()
                        .any(|m| *m)
                });
                unseen += usize::from(!marked);
            }
            seen += here;
            if unseen > 0 {
                wrong.push(format!(
                    "{range} NM, {mode:?}, block {block}: {unseen} of {here} holes have no mark"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(seen > 500, "{seen}");
    assert!(
        sizes.contains(&4) && sizes.iter().any(|b| *b >= 32),
        "{sizes:?}"
    );
}

// REQ: OA-WX-018
#[test]
fn a_place_deep_in_no_data_is_under_a_mark_at_every_range() {
    // Derivation: the sample on the session's scope off the west coast and inland, at the ranges a
    // controller works with and the widest there is. A place every 8 pixels whose 9 by 9 points
    // about it have no value is in a 4-point block that has none, so a no-coverage rectangle, a
    // level or the area outside the rectangles' own must hold it. The share of the map marked is
    // written to the test's error stream.
    // Break: judge a larger block by the count of its points with no value.
    let sample = std::sync::Arc::new(oa_wx::decode_gz(SAMPLE).unwrap());
    let held = Held::new(&sample);
    let mut wrong = Vec::new();
    for (lat, lon) in [(440_000_000, -1_190_000_000), (410_000_000, -950_000_000)] {
        for (range, mode) in [60.0, 150.0, 300.0, 1_000.0]
            .into_iter()
            .flat_map(|r| [(r, Mode::EnRoute), (r, Mode::Terminal)])
        {
            let mut rt = runtime_at(lat, lon, range);
            regional_enable_weather(&mut rt, WeatherSetup::new(mode)).unwrap();
            regional_stage_weather(&mut rt, oa_sha256::sha256(SAMPLE), Ok(sample.clone()));
            regional_offer_weather(&mut rt, &file(SAMPLE)).unwrap();
            let frame = step(&mut rt, 60);
            let holds = |o: &dif::Overlay, (lat, lon): (i32, i32)| {
                (o.a..=o.c).contains(&lat) && (o.b..=o.d).contains(&lon)
            };
            let of = |kind: u8| frame.overlays.iter().filter(move |o| o.kind == kind);
            let (p, _) = regional_weather_view(&rt).unwrap();
            let (mut places, mut bare, mut marked, mut unmarked) = (0, 0, 0, 0);
            for y in (p.top_inset as i32 + 4..p.height as i32).step_by(8) {
                for x in (4..p.width as i32).step_by(8) {
                    let under = unproject(&p, x * 16, y * 16).unwrap();
                    let known = of(dif::OVERLAY_WX_EXTENT).any(|o| holds(o, under));
                    let mut over = of(dif::OVERLAY_WX_CELL).filter(|o| holds(o, under));
                    let level = over.clone().any(|o| o.state != dif::WX_LEVEL_NO_COVERAGE);
                    let mark = !known || over.any(|o| o.state == dif::WX_LEVEL_NO_COVERAGE);
                    // `count` takes a point more on each far side: 9 by 9 about the place.
                    let near = |by: i64| {
                        let step = i64::from(sample.grid.di_e7);
                        (
                            i64::from(under.0) + by * step,
                            i64::from(under.1) + by * step,
                        )
                    };
                    let deep = held.count(near(-4), near(4)).1 == 0;
                    places += 1;
                    bare += i32::from(deep);
                    marked += i32::from(mark);
                    unmarked += i32::from(deep && !mark && !level);
                }
            }
            let share = |n: i32| f64::from(n) * 100.0 / f64::from(places);
            let head = header(&frame).unwrap();
            eprintln!(
                "weather share: {lat} {lon} {range} NM {mode:?} block {}: {:.2} % no data, {:.2} % \
                 marked, {} rectangles",
                head.d,
                share(bare),
                share(marked),
                cells(&frame)
            );
            if unmarked > 0 {
                wrong.push(format!(
                    "{lat} {lon} {range} NM {mode:?} block {}: {unmarked} of {bare} places without \
                     data have no mark",
                    head.d
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// REQ: OA-DSP-187, OA-WX-012
#[test]
fn the_map_is_marked_while_no_weather_is_shown_and_not_when_it_is() {
    // Derivation: before any file, and when the file is stale, the whole map has the pattern:
    // lines 48 pixels apart. With a file shown over a view inside the coverage the pattern is gone.
    // Break: leave the map of a layer with no weather blank, or lay the pattern once.
    let mut rt = runtime_at(410_000_000, -950_000_000, 60.0);
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    let count = |rt: &RegionalRuntime| {
        let (p, _) = regional_weather_view(rt).unwrap();
        let (w, h) = (p.width as usize, p.height as usize);
        marks(rt, w, h).iter().filter(|m| **m).count()
    };
    step(&mut rt, 0);
    let none = count(&rt);
    assert!(none > 10_000, "{none}");
    offer(&mut rt, SAMPLE).unwrap();
    for after_s in [60, 120, 180, 240, 300, 360] {
        step(&mut rt, after_s);
        assert_eq!(count(&rt), 0, "{after_s}");
    }
    step(&mut rt, 361);
    assert_eq!(count(&rt), none);
}

// REQ: OA-WX-011, OA-WX-018
#[test]
fn a_view_that_fits_at_no_block_size_is_marked_all_over_with_the_words() {
    // Derivation: the sample over its whole grid with room for one rectangle: no block size fits, so
    // the map has the pattern it has before any file, no level and no rectangle, and the row says
    // that the weather is not shown at this view. Closer in over a place with no echo it fits and
    // the pattern is gone.
    // Break: send the rectangles there is room for.
    let setup = WeatherSetup {
        max_cells: 1,
        ..WeatherSetup::new(Mode::EnRoute)
    };
    let at = |range| {
        let mut rt = runtime_at(410_000_000, -950_000_000, range);
        regional_enable_weather(&mut rt, setup).unwrap();
        let (p, _) = regional_weather_view(&rt).unwrap();
        let size = (p.width as usize, p.height as usize);
        step(&mut rt, 0);
        let before = marks(&rt, size.0, size.1);
        offer(&mut rt, SAMPLE).unwrap();
        let frame = step(&mut rt, 60);
        (before, marks(&rt, size.0, size.1), cells(&frame), rt)
    };
    let (before, now, sent, rt) = at(1_000.0);
    assert!(before == now && now.contains(&true));
    assert_eq!((sent, level_rects(&rt)), (0, 0));
    let texts = crate::runtime::regional_scope_texts(&rt);
    let words = "WX NOT SHOWN AT THIS VIEW, 1 MIN OLD";
    assert!(texts.iter().any(|t| t == words), "{texts:?}");
    let (_, now, _, _) = at(60.0);
    assert!(!now.contains(&true));
}

// REQ: OA-DSP-191
#[test]
fn weather_that_cannot_be_drawn_says_so_and_the_rest_of_the_picture_is_drawn() {
    // Derivation: the same two cutoffs in a session without weather and in one with it. Before the
    // second, the scope's list of the one with weather is left the room the other's picture used,
    // so the weather's own rows are not there and its drawing fails. The cutoff goes on: the row
    // says the drawing failed, nothing of the weather is on the map, and every text and rectangle
    // of the other picture is.
    // Break: leave the failed push's mark on the list, or drop the row.
    let mut plain = runtime();
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    offer(&mut rt, SAMPLE).unwrap();
    step(&mut plain, 60);
    step(&mut rt, 60);
    assert!(level_rects(&rt) > 0);
    step(&mut plain, 61);
    let room = regional_scope_list(&plain).rects.x0.len();
    regional_bound_rects(&mut rt, room);
    step(&mut rt, 61);
    let list = regional_scope_list(&rt);
    assert!(!list.faulted);
    assert_eq!(list.rects, regional_scope_list(&plain).rects);
    let failed = "WX DRAWING FAILED; REPORT TO TECHNICIAN";
    let mut texts = crate::runtime::regional_scope_texts(&rt);
    assert_eq!(texts.iter().filter(|t| *t == failed).count(), 1);
    texts.retain(|t| t != failed);
    assert_eq!(texts, crate::runtime::regional_scope_texts(&plain));
}

// REQ: OA-DSP-191
#[test]
fn a_legend_that_fails_half_way_is_taken_back_and_the_short_row_drawn() {
    // Derivation: the en route legend is five texts (the row, 6, 4, 2 and NO COV) and its swatches.
    // With room for two more the row, the 6 and its swatch go in and the 4 does not. The list then
    // is as it was with the one row of the failure in the alert colour, and may be drawn.
    // Break: leave what went in and the failed push's mark on the list, or draw no row.
    use oa_display::core::weather::{WxMode, WxState};
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    offer(&mut rt, SAMPLE).unwrap();
    step(&mut rt, 60);
    let before = regional_scope_list(&rt).clone();
    let head = oa_reference_display::scope::WxHead {
        mode: WxMode::EnRoute,
        state: WxState::Current,
        refused: false,
        outside: false,
        not_sent: 0,
        text: "WX ENROUTE MRMS 2 MIN OLD".into(),
        not_drawn: 0,
        failed: false,
    };
    regional_notice_in_room(&mut rt, head, 2);
    let list = regional_scope_list(&rt);
    assert!(!list.faulted);
    assert_eq!(list.rects, before.rects);
    let texts = before.texts.x.len();
    assert_eq!(list.texts.x.len(), texts + 1);
    assert_eq!(list.texts.colour[texts], oa_display::core::palette::ALERT);
    let row = &list.text[before.text.len()..];
    assert_eq!(row, "WX DRAWING FAILED; REPORT TO TECHNICIAN");
}

// REQ: OA-WX-021
#[test]
fn the_memory_weather_takes_is_named_and_a_session_without_it_takes_none() {
    // Derivation: the memory report of the same session after one cutoff, without weather and with
    // the sample. The first has no row of weather. In the second the file held is a byte for each of the
    // 1,531,250 blocks of 4 by 4 points and its rectangles, and all the other rows together grow by less than
    // 3 MiB (2.6 MB measured: the frame's records and their encoding are most of it). The figures are printed for the record.
    // Break: leave the file out of the report, or reserve the weather's room without weather.
    let rows = |rt: &RegionalRuntime| {
        let mut rows = crate::scale_memory::Rows::default();
        rt.memory_rows(&mut rows);
        let named = rows
            .rows()
            .iter()
            .map(|r| (r.name.clone(), r.reserved_bytes));
        named.collect::<std::collections::BTreeMap<String, u64>>()
    };
    let mut plain = runtime();
    step(&mut plain, 60);
    let off = rows(&plain);
    assert!(!off.keys().any(|name| name.contains("weather")), "{off:?}");
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    offer(&mut rt, SAMPLE).unwrap();
    step(&mut rt, 60);
    let on = rows(&rt);
    let (mut file, mut rest) = (0, 0);
    for (name, bytes) in &on {
        let before = off.get(name).copied().unwrap_or(0);
        if name.starts_with("weather file held") {
            file = *bytes;
        } else {
            rest += bytes.saturating_sub(before);
        }
        if *bytes != before {
            eprintln!("weather memory: {name}: {before} bytes without, {bytes} with");
        }
    }
    eprintln!("weather memory: file held {file} bytes, all else {rest} bytes");
    assert!((1_531_250..1_700_000).contains(&file), "{file}");
    assert!(rest > 0 && rest < 3 << 20, "{rest}");
}

// REQ: OA-TRN-005, OA-WX-021
#[test]
fn a_training_session_takes_no_weather_from_its_log_either() {
    // Derivation: the mode chosen, then the weather's setup record as a log would give it: refused
    // with why, and no weather is on.
    // Break: check the options alone.
    let mut rt = runtime();
    regional_set_session_mode(&mut rt, crate::training::SessionMode::Training).unwrap();
    let refused = regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap_err();
    assert_eq!(
        refused,
        "TRAINING REFUSES LIVE INPUT: --weather (REAL WEATHER ON SIMULATED TRAFFIC READS AS REAL)"
    );
    assert!(header(&step(&mut rt, 60)).is_none());
}

// REQ: OA-WX-021, OA-DSP-192
#[test]
fn without_weather_a_session_publishes_no_weather_record_and_takes_no_file() {
    // Break: turn the layer on by default.
    let mut rt = runtime();
    let frame = step(&mut rt, 120);
    assert!(header(&frame).is_none());
    assert_eq!(cells(&frame), 0);
    assert!(regional_offer_weather(&mut rt, &file(SAMPLE)).is_err());
    assert!(regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).is_err());
}

// REQ: OA-WX-021
#[test]
fn the_weather_records_come_back_from_the_log_as_they_went_and_hold_no_bytes() {
    // Derivation: the settings, a file of 9 MB and every trouble come back equal; a file's record
    // is its size (8 bytes), its digest (32) and whether it was stored (1), whatever its length.
    // Break: write the mode or the size in another order than they are read, or the bytes.
    let big = vec![7_u8; 1 << 20];
    let mut records = vec![
        LogInput::WeatherSetup(WeatherSetup {
            mode: Mode::Terminal,
            stale_s: 120,
            max_cells: 77,
        }),
        LogInput::WeatherSetup(WeatherSetup::new(Mode::EnRoute)),
        LogInput::WeatherFile(file(&big)),
        LogInput::WeatherFile(WeatherFile {
            size: 9_000_000,
            sha256: [3; 32],
            stored: false,
        }),
    ];
    for trouble in oa_wx::Trouble::ALL {
        for on in [false, true] {
            records.push(LogInput::WeatherTrouble { trouble, on });
        }
    }
    for record in records {
        let (kind, body) = encode_input(&record).unwrap();
        assert_eq!(decode_input(kind, &body).unwrap(), record);
        if kind == 52 {
            assert_eq!(body.len(), 41);
        }
    }
}

// REQ: OA-WX-021
#[test]
fn a_trouble_of_the_input_is_on_the_scope_at_once_and_goes_when_it_ends() {
    // Derivation: the sample held, then the directory not read: the next frame's header says so
    // with the file's age and keeps the rectangles. A file not stored says so while it is shown.
    // Break: state a trouble only when the layer goes stale.
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    offer(&mut rt, SAMPLE).unwrap();
    regional_weather_trouble(&mut rt, oa_wx::Trouble::Directory, true).unwrap();
    let frame = step(&mut rt, 60);
    assert_eq!(
        header(&frame).unwrap().text.as_str(),
        "WX DIRECTORY NOT READ; LAST GOOD 1 MIN OLD; REPORT TO TECHNICIAN BLOCK 8"
    );
    assert!(cells(&frame) > 0);
    regional_weather_trouble(&mut rt, oa_wx::Trouble::Directory, false).unwrap();
    let unstored = WeatherFile {
        stored: false,
        ..file(SAMPLE)
    };
    regional_offer_weather(&mut rt, &unstored).unwrap();
    let frame = step(&mut rt, 61);
    assert_eq!(
        header(&frame).unwrap().text.as_str(),
        "WX FILE NOT RECORDED; LAST GOOD 1 MIN OLD; REPORT TO TECHNICIAN BLOCK 8"
    );
}

// REQ: OA-WX-021
#[test]
fn the_sessions_window_holds_the_corners_and_edge_midpoints_of_its_map() {
    // Derivation: the session's own projection, over screens wider and taller than they are high,
    // and with a top strip larger than the session's: the position under every corner, edge middle
    // and centre of the map area lies in the window.
    // Break: take the window from the whole picture's shorter side, not the map's.
    let mut views = Vec::new();
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    let (proj, window) = regional_weather_view(&rt).unwrap();
    // 150 NM to the nearer edge of the map, which on this 1200 by 604 screen is what is under its
    // top 284 rows: some 27 degrees by 6, and not the globe.
    let size = (
        window.east_e7 - window.west_e7,
        window.north_e7 - window.south_e7,
    );
    assert!(
        (260_000_000..290_000_000).contains(&size.0) && size.1 < 80_000_000,
        "{size:?} {window:?} {proj:?}"
    );
    views.push((proj, window));
    for (w, h, inset) in [(1920, 1080, 76), (600, 1200, 76), (1600, 900, 400)] {
        let p = oa_display::core::project::projection_new(
            440_000_000,
            -1_190_000_000,
            150.0,
            w,
            h,
            inset,
        )
        .unwrap();
        views.push((p, window_of(&p)));
    }
    for (p, window) in views {
        let (w, h, top) = (
            p.width as i32 * 16,
            p.height as i32 * 16,
            p.top_inset as i32 * 16,
        );
        for x in [0, w / 2, w] {
            for y in [top, (top + h) / 2, h] {
                let (lat, lon) = oa_display::core::project::unproject(&p, x, y).unwrap();
                assert!(
                    (window.south_e7..=window.north_e7).contains(&lat)
                        && (window.west_e7..=window.east_e7).contains(&lon),
                    "{lat} {lon} at {x} {y} of {w}x{h} under {top}: {window:?}"
                );
            }
        }
    }
}

// REQ: OA-WX-021
#[test]
fn a_view_over_the_antimeridian_or_a_pole_takes_every_longitude() {
    // Derivation: a view centred at 180 degrees east spans both signs of longitude, and one over
    // the pole spans them all and reaches latitude 90.
    // Break: take the least and greatest longitude of the edge as they are.
    let at = |lat, lon, range| {
        let p = oa_display::core::project::projection_new(lat, lon, range, 800, 600, 20).unwrap();
        window_of(&p)
    };
    let view = |lat, lon| at(lat, lon, 200.0);
    // A wide view's edge is walked in steps of some degrees, more than the margin makes up.
    let w = at(0, 1_795_000_000, 3000.0);
    assert_eq!((w.west_e7, w.east_e7), (-1_800_000_000, 1_800_000_000));
    assert!(w.north_e7 < 900_000_000, "{w:?}");
    let w = view(520_000_000, 1_800_000_000);
    assert_eq!((w.west_e7, w.east_e7), (-1_800_000_000, 1_800_000_000));
    let w = view(899_000_000, 0);
    assert_eq!((w.west_e7, w.east_e7), (-1_800_000_000, 1_800_000_000));
    assert_eq!(w.north_e7, 900_000_000);
}

// REQ: OA-REG-117, OA-WX-021
#[test]
fn the_weather_work_is_on_the_list_and_runs_after_tracking_and_the_alerts() {
    // Derivation: a cutoff with weather on: the layer and then the draw begin, both after
    // tracking, the conflict alert and MSAW; without weather neither begins.
    // Break: make the layer before the frame's nets, or ask for it in a run with none.
    use crate::frame_work::FrameWork;
    let order = |rt: &RegionalRuntime| crate::runtime::regional_frame_work(rt).frame_order();
    let mut rt = runtime();
    step(&mut rt, 120);
    assert!(!order(&rt).contains(&FrameWork::WeatherLayer));
    assert!(!order(&rt).contains(&FrameWork::WeatherDraw));
    let mut rt = runtime();
    regional_enable_weather(&mut rt, WeatherSetup::new(Mode::EnRoute)).unwrap();
    step(&mut rt, 120);
    let order = order(&rt);
    let at = |work: FrameWork| order.iter().position(|w| *w == work);
    let layer = at(FrameWork::WeatherLayer).expect("the layer is made");
    let draw = at(FrameWork::WeatherDraw).expect("and drawn");
    assert!(layer < draw, "{order:?}");
    for before in [
        FrameWork::Tracking,
        FrameWork::ConflictAlert,
        FrameWork::Msaw,
    ] {
        assert!(
            at(before).is_none_or(|i| i < layer),
            "{before:?}: {order:?}"
        );
    }
    assert!(at(FrameWork::Tracking).is_some(), "{order:?}");
}

// REQ: OA-WX-021
#[test]
fn a_mode_without_a_directory_is_refused() {
    assert_eq!(chosen(None, None), Ok(None));
    assert!(chosen(None, Some(Mode::Terminal)).is_err());
    let (_, setup) = chosen(Some(PathBuf::from("w")), None).unwrap().unwrap();
    assert_eq!(setup, WeatherSetup::new(Mode::EnRoute));
    assert_eq!(setup.max_cells, 4096);
    assert_eq!(parse_mode("terminal"), Some(Mode::Terminal));
    assert_eq!(parse_mode("tower"), None);
}
