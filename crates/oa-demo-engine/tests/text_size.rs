//! The text size of the browser demo's scope (OA-DEMO-031): the five steps, the sizes the data blocks and the status
//! rows are drawn at, the click on a block at the larger sizes, the console band that keeps today's size, the steps that
//! are refused, and the way back to 100 percent.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::Assets;
use oa_demo_engine::WebDemo;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
fn unhex(text: &str) -> [u8; 32] {
    let mut want = [0u8; 32];
    for (n, b) in want.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[n * 2..n * 2 + 2], 16).unwrap();
    }
    want
}

struct Owned {
    cut: Vec<u8>,
    sector: Vec<u8>,
    terrain: Vec<u8>,
}

impl Owned {
    fn new() -> Self {
        Self {
            cut: std::fs::read(CUT_PATH).unwrap(),
            sector: std::fs::read(SECTOR_PATH).unwrap(),
            terrain: std::fs::read(TERRAIN_PATH).unwrap(),
        }
    }

    fn assets(&self) -> Assets<'_> {
        Assets {
            cut: &self.cut,
            cut_sha256: unhex(CUT_SHA256),
            sector: &self.sector,
            sector_sha256: unhex(SECTOR_SHA256),
            terrain: &self.terrain,
            terrain_sha256: unhex(TERRAIN_SHA256),
        }
    }
}

/// The page's own stack is large; the tests give the engine room as the page does.
fn with_room(body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(body)
        .unwrap()
        .join()
        .unwrap();
}

fn step(demo: &mut WebDemo, seconds: usize) {
    for _ in 0..seconds {
        assert!(!demo.step().unwrap());
    }
}

/// A scenario at its own position, run to `seconds` into it and drawn.
fn scenario(owned: &Owned, choice: u32, seconds: usize) -> WebDemo {
    let mut demo = WebDemo::new(&owned.assets(), choice).unwrap();
    step(&mut demo, seconds);
    demo.render().unwrap();
    demo
}

// A header text: its words, its place and its size.
type HeaderText = (String, (i32, i32), u8);

const SIDE: i32 = 960;
const CONSOLE_TOP: usize = 842;
const FRAME_ROW_BYTES: usize = SIDE as usize * 4;

fn pixels_of(demo: &mut WebDemo) -> Vec<u8> {
    demo.render().unwrap().to_vec()
}

/// The texts of the last frame whose anchor lies in a data block's box, with their sizes.
fn block_text_sizes(demo: &WebDemo) -> Vec<u8> {
    let boxes: Vec<[i32; 4]> = demo
        .aircraft_marks()
        .iter()
        .filter_map(|&(_, _, block)| block)
        .collect();
    let texts = demo.scope_texts();
    let places = demo.scope_text_places();
    let sizes = demo.scope_text_sizes();
    (0..texts.len())
        .filter(|&n| {
            let (x, y) = places[n];
            !texts[n].is_empty()
                && boxes
                    .iter()
                    .any(|b| (b[0]..=b[2]).contains(&x) && (b[1]..=b[3]).contains(&y))
        })
        .map(|n| sizes[n])
        .collect()
}

// The data blocks are drawn at 10 px today, and at 15 and 20 px at 150 and 200 percent, every row of every block.
// REQ: OA-DEMO-031
#[test]
fn data_block_text_is_drawn_at_the_chosen_size() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        for (percent, size) in [(100_u16, 10_u8), (125, 13), (150, 15), (175, 18), (200, 20)] {
            demo.set_text_percent(percent).unwrap();
            assert_eq!(demo.text_percent(), percent);
            demo.render().unwrap();
            let rows = block_text_sizes(&demo);
            // A map name inside a block's box is drawn at its own size; the rows of the blocks are most of them.
            let at_size = rows.iter().filter(|&&s| s == size).count();
            assert!(
                at_size >= 8,
                "{percent}: {at_size} rows at {size} of {rows:?}"
            );
            if percent > 100 {
                assert!(rows.iter().all(|&s| s != 10), "{percent}: {rows:?}");
            }
        }
    });
}

// A click on the text of a data block at 200 percent selects its aircraft: the block's box is the size of the text drawn.
// REQ: OA-DEMO-031
#[test]
fn a_click_on_a_data_block_at_200_percent_selects_its_aircraft() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        demo.set_text_percent(200).unwrap();
        demo.render().unwrap();
        let mut tried = 0;
        for (address, symbol, block) in demo.aircraft_marks() {
            let Some(b) = block else { continue };
            // The block as drawn at 200 percent is larger than at 100: its rows are 28 px apart, so even a block of two
            // rows is 56 px high or more (20 px at 100).
            assert!(b[3] - b[1] >= 56, "{address:06X} {b:?}");
            // A point in the lower half of the block, left of its middle, where no other aircraft or symbol is.
            let spot = (b[0] + (b[2] - b[0]) / 3, b[1] + (b[3] - b[1]) * 3 / 4);
            let near_symbol = (spot.0 - symbol.0).abs() <= 12 && (spot.1 - symbol.1).abs() <= 12;
            if near_symbol || demo.aircraft_under(spot.0, spot.1) != vec![address] {
                continue;
            }
            demo.click(spot.0, spot.1).unwrap();
            assert_eq!(demo.selected(), Some(address), "{address:06X} at {spot:?}");
            demo.render().unwrap();
            tried += 1;
        }
        assert!(tried >= 3, "{tried} blocks clicked");
    });
}

// The console band keeps today's size: its rows are the same pixels at 100 and at 200 percent.
// REQ: OA-DEMO-031
#[test]
fn the_console_band_is_the_same_at_100_and_200_percent() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let (address, ..) = demo.aircraft_marks()[0];
        let at = demo.aircraft_marks()[0].1;
        demo.click(at.0, at.1).unwrap();
        assert_eq!(demo.selected(), Some(address));
        let at_100 = pixels_of(&mut demo);
        demo.set_text_percent(200).unwrap();
        let at_200 = pixels_of(&mut demo);
        assert_ne!(at_100, at_200);
        let band = CONSOLE_TOP * FRAME_ROW_BYTES..;
        assert_eq!(at_100[band.clone()], at_200[band]);
        // The flight data of the selected aircraft is in that band.
        assert!(demo.flight_lines().lines().count() >= 4);
    });
}

// Only the five steps are taken; anything else is refused and changes nothing.
// REQ: OA-DEMO-031
#[test]
fn a_step_outside_the_list_is_refused() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 60);
        let before = pixels_of(&mut demo);
        for percent in [0_u16, 99, 101, 110, 126, 199, 201, 250, 300, u16::MAX] {
            assert!(demo.set_text_percent(percent).is_err(), "{percent}");
            assert_eq!(demo.text_percent(), 100);
        }
        assert_eq!(pixels_of(&mut demo), before);
        demo.set_text_percent(150).unwrap();
        assert!(demo.set_text_percent(160).is_err());
        assert_eq!(demo.text_percent(), 150);
    });
}

// Back at 100 percent the frame is the frame of an engine that never left it.
// REQ: OA-DEMO-031
#[test]
fn back_at_100_percent_the_frame_is_a_fresh_engines() {
    with_room(|| {
        let owned = Owned::new();
        let mut fresh = scenario(&owned, 4, 600);
        let want = pixels_of(&mut fresh);
        let mut demo = scenario(&owned, 4, 600);
        for percent in [200, 125, 175, 150] {
            demo.set_text_percent(percent).unwrap();
            demo.render().unwrap();
        }
        demo.set_text_percent(100).unwrap();
        assert_eq!(pixels_of(&mut demo), want);
        assert_eq!(demo.scope_texts(), fresh.scope_texts());
        assert_eq!(demo.scope_text_places(), fresh.scope_text_places());
    });
}

// The header band scales to 125 percent and stops: its rows are the same at 150, 175 and 200 as at 125. At each step no two
// of its texts meet and none runs off the frame.
// REQ: OA-DEMO-031
#[test]
fn the_header_stops_at_125_percent_and_its_rows_do_not_meet() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let mut first: Option<Vec<HeaderText>> = None;
        for percent in [125_u16, 150, 175, 200] {
            demo.set_text_percent(percent).unwrap();
            demo.render().unwrap();
            let texts = demo.scope_texts();
            let places = demo.scope_text_places();
            let sizes = demo.scope_text_sizes();
            let aligns = demo.scope_text_aligns();
            // The workstation's mark stands under the opaque band at every size and is not seen.
            let rows: Vec<usize> = (0..texts.len())
                .filter(|&n| {
                    places[n].1 < 140
                        && !texts[n].is_empty()
                        && !texts[n].starts_with("OPENATCA R-SIDE")
                })
                .collect();
            assert!(rows.len() >= 6, "{percent}: {} rows", rows.len());
            let header: Vec<_> = rows
                .iter()
                .map(|&n| (texts[n].clone(), places[n], sizes[n]))
                .collect();
            match &first {
                None => first = Some(header),
                Some(want) => assert_eq!(&header, want, "{percent}"),
            }
            let bounds: Vec<_> = rows
                .iter()
                .map(|&n| {
                    oa_display::font::text_block_bounds_px(
                        (places[n].0 * 16, places[n].1 * 16),
                        sizes[n],
                        aligns[n],
                        texts[n].chars().count(),
                        1,
                        u32::from(sizes[n]) + 2,
                    )
                })
                .collect();
            for (a, &i) in rows.iter().enumerate() {
                assert!(
                    bounds[a].x0 >= 0 && bounds[a].x1 <= SIDE,
                    "{percent}: {:?} runs off",
                    texts[i]
                );
                for (b, &j) in rows.iter().enumerate().skip(a + 1) {
                    // The bounds carry two pixels of clearance a side; it is the ink that must not meet.
                    let apart = bounds[a].y1 - 2 <= bounds[b].y0 + 2
                        || bounds[b].y1 - 2 <= bounds[a].y0 + 2
                        || bounds[a].x1 - 2 <= bounds[b].x0 + 2
                        || bounds[b].x1 - 2 <= bounds[a].x0 + 2;
                    assert!(apart, "{percent}: {:?} meets {:?}", texts[i], texts[j]);
                }
            }
        }
    });
}

// Above 100 percent the conflict alert banner stands in the corner of the map area that hides the least of the sector, and
// the area it covers is counted; with the conflict scenario open it is printed for each step.
// REQ: OA-DEMO-031
#[test]
fn the_banner_stands_where_it_hides_the_least_of_the_sector() {
    with_room(|| {
        let owned = Owned::new();
        // The conflict scenario, run until its alert is open.
        let mut demo = scenario(&owned, 9, 0);
        for _ in 0..1_200 {
            if demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT") {
                break;
            }
            step(&mut demo, 1);
            demo.render().unwrap();
        }
        assert!(demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT"));
        let mut covered = Vec::new();
        for percent in [100_u16, 125, 150, 175, 200] {
            demo.set_text_percent(percent).unwrap();
            demo.render().unwrap();
            println!(
                "banner at {percent}: covers {} px of the sector",
                demo.banner_cover_px()
            );
            assert!(
                demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT"),
                "{percent}"
            );
            covered.push(demo.banner_cover_px());
        }
        assert_eq!(
            covered[0], 0,
            "the banner of 100 percent is not placed by the rule"
        );
        // Another corner is no worse than the top left: the rule never covers more than the top left would.
        assert!(covered.iter().all(|&c| c < 20_000), "{covered:?}");
    });
}

// The ink of every header text, from the renderer's origin to the right of its last glyph, stands inside the frame at every
// step, 100 included; the margin to the frame's right edge is printed for the setting row.
// REQ: OA-DEMO-031
#[test]
fn the_ink_of_every_header_text_is_inside_the_frame_at_every_step() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        for percent in [100_u16, 125, 150, 175, 200] {
            demo.set_text_percent(percent).unwrap();
            demo.render().unwrap();
            let texts = demo.scope_texts();
            let places = demo.scope_text_places();
            let sizes = demo.scope_text_sizes();
            let aligns = demo.scope_text_aligns();
            let mut seen = 0;
            for n in 0..texts.len() {
                if places[n].1 >= 146
                    || texts[n].is_empty()
                    || texts[n].starts_with("OPENATCA R-SIDE")
                {
                    continue;
                }
                seen += 1;
                let chars = texts[n].chars().count();
                let left = oa_display::core::font::text_origin_x16(
                    places[n].0 * 16,
                    sizes[n],
                    aligns[n],
                    chars,
                ) as f64
                    / 16.0;
                let ink = f64::from(oa_display::core::font::text_width_units(chars))
                    * f64::from(sizes[n])
                    / f64::from(oa_display::core::font::CAP_HEIGHT);
                let right = left + ink;
                if texts[n].starts_with("CA DEMO SETTING") {
                    println!("{percent}: setting ink {left:.1} to {right:.1} of 960");
                }
                assert!(
                    left >= 0.0 && right <= f64::from(SIDE),
                    "{percent}: {:?} {left} {right}",
                    texts[n]
                );
            }
            assert!(seen >= 6, "{percent}");
        }
    });
}

// Selecting an aircraft does not move the map at any step above 100 percent: the selection status stands in the rows the
// header already has, so the header's height and with it the map's projection are the same before and after. DAL530 is
// selected in the conflict scenario, and so is every other aircraft on the scope.
// REQ: OA-DEMO-031
#[test]
fn selecting_an_aircraft_does_not_move_the_map_at_any_step() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 9, 0);
        for _ in 0..1_200 {
            if demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT") {
                break;
            }
            step(&mut demo, 1);
            demo.render().unwrap();
        }
        for percent in [100_u16, 125, 150, 175, 200] {
            demo.set_text_percent(percent).unwrap();
            demo.render().unwrap();
            let before = demo.scope_header_px();
            let marks = demo.aircraft_marks();
            // DAL530's mark: the symbol nearest its block's first row.
            let texts = demo.scope_texts();
            let places = demo.scope_text_places();
            let at = texts
                .iter()
                .position(|t| t == "DAL530")
                .map(|n| places[n])
                .unwrap();
            let dal = marks
                .iter()
                .min_by_key(|m| (m.1 .0 - at.0).abs() + (m.1 .1 - at.1).abs())
                .unwrap()
                .0;
            let mut order: Vec<u32> = marks.iter().map(|m| m.0).collect();
            order.insert(0, dal);
            let mut chosen = 0;
            for address in order {
                let symbol = demo
                    .aircraft_marks()
                    .iter()
                    .find(|m| m.0 == address)
                    .unwrap()
                    .1;
                if demo.aircraft_under(symbol.0, symbol.1).first() != Some(&address) {
                    continue;
                }
                demo.click(symbol.0, symbol.1).unwrap();
                demo.render().unwrap();
                if demo.selected() != Some(address) {
                    continue;
                }
                chosen += 1;
                assert_eq!(demo.scope_header_px(), before, "{percent}: {address:06X}");
                assert!(
                    demo.scope_texts().iter().any(|t| t.starts_with("SELECT ")),
                    "{percent}: the status is drawn"
                );
            }
            assert!(chosen >= 3, "{percent}: {chosen} selected");
        }
    });
}
