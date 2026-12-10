//! The toolbar of the browser demo (OA-UI-039 to OA-UI-044): the band that the map starts under, each control reached by
//! pointing and by typing, the same entry and the same log either way, the filters and brightness of the map groups, the
//! lists and views shown or hidden, and the time a control takes to answer.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::{replay_digests, Assets};
use oa_demo_engine::WebDemo;
use oa_display::core::eram::{palette_of, Look};
use oa_display::core::palette;
use oa_display::core::profile::dim_colour;
use oa_display::core::toolbar::{Control, Group, Item, Mode, View, MAPS};
use std::time::Instant;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
/// The conflict scenario at LOW SE, and free play at LOW NW.
const CONFLICT: u32 = 1 + 2 * 4;
const FREE: u32 = 4;
/// The header band above the toolbar, pixels, and the frame's side.
const HEADER_PX: i32 = 120;
const FRAME_PX: usize = 960;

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

/// A choice run for `seconds`, the toolbar opened as the page opens it.
fn demo(owned: &Owned, choice: u32, seconds: usize) -> WebDemo {
    let mut demo = WebDemo::new(&owned.assets(), choice).unwrap();
    demo.set_toolbar_mode(Mode::Open);
    step(&mut demo, seconds);
    demo.render().unwrap();
    demo
}

/// The conflict scenario to the second its banner is up.
fn conflict(owned: &Owned) -> WebDemo {
    let mut demo = demo(owned, CONFLICT, 0);
    let mut seconds = 0;
    while !demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT") {
        step(&mut demo, 1);
        demo.render().unwrap();
        seconds += 1;
        assert!(seconds < 600, "the conflict alert never opened");
    }
    step(&mut demo, 3);
    demo.render().unwrap();
    demo
}

fn key_of(ch: u8) -> (u32, u32) {
    match ch {
        b'A'..=b'Z' => (0x04 + u32::from(ch - b'A'), 0),
        b'a'..=b'z' => (0x04 + u32::from(ch - b'a'), 0),
        b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
        b'0' => (0x27, 0),
        b' ' => (0x2c, 0),
        _ => panic!("no key for {ch}"),
    }
}

fn type_text(demo: &mut WebDemo, text: &str) {
    for ch in text.bytes() {
        let (usage, modifiers) = key_of(ch);
        demo.key(usage, modifiers).unwrap();
    }
}

/// A line typed and entered, and the frame drawn after it.
fn enter(demo: &mut WebDemo, line: &str) {
    type_text(demo, line);
    demo.submit().unwrap();
    demo.render().unwrap();
}

fn find(demo: &WebDemo, control: Control) -> Item {
    demo.toolbar_items()
        .into_iter()
        .find(|i| i.control == Some(control))
        .unwrap_or_else(|| panic!("{control:?} is not on the toolbar"))
}

/// A click on the middle of a control, and the frame drawn after it.
fn point(demo: &mut WebDemo, control: Control) {
    let r = find(demo, control).rect;
    demo.click((r[0] + r[2]) / 2, (r[1] + r[3]) / 2).unwrap();
    demo.render().unwrap();
}

/// What a control would type now.
fn line_of(demo: &WebDemo, control: Control) -> String {
    control.line(&demo.toolbar_state(), demo.range_nm())
}

fn rgba_of(entry: u8) -> [u8; 4] {
    let c = palette_of(Look::Eram)[usize::from(entry)];
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

fn rgba_dim(entry: u8, percent: u8) -> [u8; 4] {
    let c = dim_colour(palette_of(Look::Eram)[usize::from(entry)], percent);
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

/// The scope's part of a frame: the rows above the console band, which holds the last answer and the entry line.
fn scope_part(pixels: &[u8]) -> &[u8] {
    &pixels[..842 * FRAME_PX * 4]
}

/// How many pixels of the frame, from the row `from_y` down, are this colour.
fn count(pixels: &[u8], colour: [u8; 4], from_y: usize) -> usize {
    pixels[from_y * FRAME_PX * 4..]
        .chunks_exact(4)
        .filter(|p| **p == colour)
        .count()
}

fn overlaps(a: &[i32; 4], b: &[i32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// What the band must never cover in the frame: every aircraft's symbol and block, and every alert region.
fn assert_band_covers_nothing(demo: &WebDemo, what: &str) {
    let band = demo.toolbar_band();
    for (address, symbol, block) in demo.aircraft_marks() {
        assert!(
            !(band[0]..band[2]).contains(&symbol.0) || !(band[1]..band[3]).contains(&symbol.1),
            "{what}: the symbol of {address:06X} at {symbol:?} is in the band {band:?}"
        );
        if let Some(block) = block {
            assert!(
                !overlaps(&band, &block),
                "{what}: the block of {address:06X} {block:?} is under the band {band:?}"
            );
        }
    }
    for region in demo.alert_regions() {
        assert!(
            !overlaps(&band, &region),
            "{what}: the alert at {region:?} is under the band {band:?}"
        );
    }
}

// REQ: OA-UI-039
#[test]
fn the_map_starts_under_the_band_and_the_band_covers_no_block_symbol_or_alert() {
    with_room(|| {
        let owned = Owned::new();
        let alert = rgba_of(palette::ALERT);
        // The scope with the toolbar off is the scope as it was: the header is 120 px and nothing is reserved.
        let mut off = conflict(&owned);
        off.set_toolbar_mode(Mode::Off);
        off.render().unwrap();
        assert_eq!(off.scope_header_px(), 120);
        let band = off.toolbar_band();
        assert_eq!(band[1], band[3]);
        let mut heights = Vec::new();
        for mode in [Mode::Folded, Mode::Open] {
            for percent in [100, 125, 150, 175, 200] {
                let mut demo = conflict(&owned);
                demo.set_toolbar_mode(mode);
                // A step the layout does not fit is refused, and nothing changes.
                if demo.set_text_percent(percent).is_err() {
                    continue;
                }
                let pixels = demo.render().unwrap().to_vec();
                let band = demo.toolbar_band();
                assert_eq!(band[0], 0);
                assert_eq!(band[2], FRAME_PX as i32);
                assert!(band[3] > band[1], "{mode:?} at {percent}");
                // The map, the blocks and the alert list start where the band ends.
                assert_eq!(
                    demo.scope_header_px() as i32,
                    band[3],
                    "{mode:?} at {percent}"
                );
                assert_band_covers_nothing(&demo, &format!("{mode:?} at {percent}"));
                // The conflict banner is up and under the band, and no alert pixel is in it.
                assert!(demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT"));
                let in_band =
                    &pixels[band[1] as usize * FRAME_PX * 4..band[3] as usize * FRAME_PX * 4];
                assert_eq!(
                    in_band.chunks_exact(4).filter(|p| **p == alert).count(),
                    0,
                    "{mode:?} at {percent}"
                );
                if percent == 100 {
                    assert_eq!(band[1], HEADER_PX);
                    heights.push(band[3] - band[1]);
                }
            }
        }
        // The folded band is one row and the open band is more.
        assert!(heights[0] > 0 && heights[0] < heights[1], "{heights:?}");
    });
}

// REQ: OA-UI-039
#[test]
fn the_band_covers_nothing_with_the_view_panned_and_every_aircraft_in_free_play() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 400);
        // Arrow keys pan the view, the Home key brings it back: blocks stand all about the band.
        for key in [0x52u32, 0x52, 0x4f, 0x51, 0x51, 0x51, 0x50, 0x50, 0x4a] {
            demo.key(key, 0).unwrap();
            demo.render().unwrap();
            assert_band_covers_nothing(&demo, &format!("key {key:#x}"));
        }
        assert!(demo.aircraft_drawn() > 5);
    });
}

// REQ: OA-UI-039, OA-UI-042
#[test]
fn the_toolbar_names_the_map_and_the_range_open_or_folded() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 5);
        let text = |demo: &WebDemo| -> Vec<String> {
            demo.toolbar_items().into_iter().map(|i| i.text).collect()
        };
        assert!(
            text(&demo).contains(&String::from("1 ALL")),
            "{:?}",
            text(&demo)
        );
        enter(&mut demo, "MAP 3");
        assert!(text(&demo).contains(&String::from("3 ENROUTE")));
        enter(&mut demo, "TOOLBAR FOLD");
        assert_eq!(demo.toolbar_state().mode, Mode::Folded);
        let folded = text(&demo);
        assert!(
            folded.contains(&String::from("MAP 3 ENROUTE")),
            "{folded:?}"
        );
        assert!(
            folded.contains(&format!("RNG {}", demo.range_nm())),
            "{folded:?}"
        );
        // Only the master toggle is a control while it is folded, and pointing at it opens the rest.
        assert_eq!(
            demo.toolbar_items()
                .iter()
                .filter(|i| i.control.is_some())
                .count(),
            1
        );
        point(&mut demo, Control::Master);
        assert_eq!(demo.toolbar_state().mode, Mode::Open);
        assert!(demo.toolbar_items().len() > 20);
        assert_eq!(demo.log().entries.last().unwrap().1, "TOOLBAR OPEN");
    });
}

// A pointed control and the entry typed for it leave the same log, the same answer, the same state and the same frame.
// REQ: OA-UI-041
#[test]
fn a_pointed_control_is_the_typed_entry_with_the_same_log_state_answer_and_frame() {
    with_room(|| {
        let owned = Owned::new();
        let mut pointed = demo(&owned, FREE, 30);
        let mut typed = demo(&owned, FREE, 30);
        let controls = [
            Control::RangeUp,
            Control::RangeUp,
            Control::RangeDown,
            Control::Map,
            Control::Map,
            Control::Filter(Group::Airways),
            Control::Filter(Group::Airways),
            Control::Filter(Group::Fixes),
            Control::View(View::CaList),
            Control::View(View::Response),
            Control::View(View::FlightData),
            Control::BrightDown(Group::Sector),
            Control::BrightDown(Group::Data),
            Control::BrightDown(Group::Data),
            Control::BrightUp(Group::Data),
            Control::VectorUp,
            Control::VectorUp,
            Control::VectorDown,
            Control::Master,
            Control::Master,
        ];
        for control in controls {
            let line = line_of(&pointed, control);
            point(&mut pointed, control);
            enter(&mut typed, &line);
            assert_eq!(
                pointed.log().entries,
                typed.log().entries,
                "{control:?} as {line}"
            );
            assert_eq!(pointed.response(), typed.response(), "{line}");
            assert_eq!(pointed.toolbar_state(), typed.toolbar_state(), "{line}");
            assert_eq!(pointed.range_nm(), typed.range_nm(), "{line}");
            let (a, b) = (
                pointed.render().unwrap().to_vec(),
                typed.render().unwrap().to_vec(),
            );
            assert!(a == b, "the frame after {line} differs");
        }
        let log = pointed.log();
        assert_eq!(log.entries.len(), controls.len());
        // Every entry is a line a keyboard types.
        for (_, line) in &log.entries {
            assert!(
                line.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' '),
                "{line}"
            );
        }
        // The controls did something: the state is not the one it started in.
        let state = pointed.toolbar_state();
        assert_eq!(state.vector_min, 1);
        assert_eq!(state.brightness[Group::Data.index()], 95);
        assert!(!state.view_shown(View::CaList));
        assert_eq!(state.mode, Mode::Open);
    });
}

// A log with toolbar entries replays to the same frames every time, and the entries are in the frames it replays.
// REQ: OA-UI-041
#[test]
fn a_log_with_toolbar_entries_replays_to_the_same_frames_and_they_are_in_them() {
    with_room(|| {
        let owned = Owned::new();
        let mut live = demo(&owned, FREE, 20);
        for control in [
            Control::RangeUp,
            Control::Filter(Group::Sector),
            Control::BrightDown(Group::Airways),
            Control::VectorUp,
        ] {
            point(&mut live, control);
            step(&mut live, 5);
        }
        enter(&mut live, "HIDE FIXES");
        let log = live.log();
        let again = replay_digests(&owned.assets(), FREE, &log, 5_000).unwrap();
        let twice = replay_digests(&owned.assets(), FREE, &log, 5_000).unwrap();
        assert_eq!(again, twice);
        // The same log without its toolbar entries draws other frames.
        let mut plain = log.clone();
        plain.entries.clear();
        let without = replay_digests(&owned.assets(), FREE, &plain, 5_000).unwrap();
        assert_ne!(again.last(), without.last());
    });
}

// REQ: OA-UI-041
#[test]
fn a_press_in_the_band_on_no_control_does_nothing_and_text_typed_is_kept_when_a_control_is_pointed()
{
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 30);
        type_text(&mut demo, "ASSIGNED 11");
        let band = demo.toolbar_band();
        // The far corner of the band is the band and no control.
        demo.click(band[2] - 2, band[1] + 1).unwrap();
        assert!(demo.log().entries.is_empty());
        assert_eq!(demo.entry_text().to_uppercase(), "ASSIGNED 11");
        // A control pointed at is entered and the half-typed line stays as it was.
        point(&mut demo, Control::RangeUp);
        assert_eq!(demo.log().entries.len(), 1);
        assert_eq!(demo.entry_text().to_uppercase(), "ASSIGNED 11");
        // The recall key still has the last line the controller entered, not the pointed one.
        assert_eq!(demo.recall_text(), "");
    });
}

// REQ: OA-UI-040
#[test]
fn every_control_has_a_typed_entry_a_keyboard_takes_and_a_refused_one_changes_nothing() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 10);
        let controls: Vec<Control> = demo
            .toolbar_items()
            .into_iter()
            .filter_map(|i| i.control)
            .collect();
        assert_eq!(controls.len(), 23);
        for control in controls {
            let line = line_of(&demo, control);
            enter(&mut demo, &line);
            assert!(
                !demo.response().starts_with("REFUSED"),
                "{line}: {}",
                demo.response()
            );
            // The toolbar may have been folded by the master toggle: open it again for the next control.
            if demo.toolbar_state().mode != Mode::Open {
                enter(&mut demo, "TOOLBAR OPEN");
            }
        }
        // A refused entry says why and sets nothing.
        let before = (demo.toolbar_state(), demo.range_nm());
        for (line, why) in [
            ("RANGE 999", "RANGE TAKES ONE NUMBER, 5 TO 250 NM"),
            ("MAP 9", "MAP TAKES 1 TO 4"),
            ("BRIGHT DATA 40", "BRIGHT TAKES"),
            ("VECTOR 3", "VECTOR TAKES 0, 1, 2, 4 OR 8 MINUTES"),
            ("HIDE DATA", "DATA CANNOT BE HIDDEN"),
            ("SHOW NOTHING", "SHOW TAKES ONE OF"),
        ] {
            enter(&mut demo, line);
            let said = demo.response().to_string();
            assert!(
                said.starts_with("REFUSED: ") && said.contains(why),
                "{line}: {said}"
            );
            assert_eq!((demo.toolbar_state(), demo.range_nm()), before, "{line}");
        }
        // The range entry takes any whole number, and the keys still step through the list.
        enter(&mut demo, "RANGE 75");
        assert_eq!(demo.range_nm(), 75);
        demo.key(0x2d, 0).unwrap();
        assert_eq!(demo.range_nm(), 90);
        demo.key(0x2e, 0).unwrap();
        assert_eq!(demo.range_nm(), 60);
        demo.key(0x4a, 0).unwrap();
        assert!(demo.range_nm() >= 5);
    });
}

// REQ: OA-UI-042
#[test]
fn a_map_group_hidden_leaves_the_frame_and_shown_again_restores_it_byte_for_byte() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 30);
        let base = demo.render().unwrap().to_vec();
        let top = demo.toolbar_band()[3] as usize;
        let ring = rgba_of(palette::ARTCC_HIGH);
        let fixes = rgba_of(palette::FIX);
        let airports = rgba_of(palette::AIRPORT);
        let before = (
            count(&base, ring, top),
            count(&base, fixes, top),
            count(&base, airports, top),
        );
        assert!(before.0 > 0 && before.1 > 0, "{before:?}");
        for (group, n) in [(Group::Sector, 0), (Group::Fixes, 1), (Group::Airports, 2)] {
            enter(&mut demo, &format!("HIDE {}", group.name()));
            let hidden = demo.render().unwrap().to_vec();
            let now = (
                count(&hidden, ring, top),
                count(&hidden, fixes, top),
                count(&hidden, airports, top),
            );
            let was = [before.0, before.1, before.2];
            let is = [now.0, now.1, now.2];
            assert!(
                is[n] < was[n] || was[n] == 0,
                "{group:?}: {is:?} from {was:?}"
            );
            if n == 0 {
                assert_eq!(is[0], 0);
            }
            assert!(scope_part(&hidden) != scope_part(&base), "{group:?}");
            enter(&mut demo, &format!("SHOW {}", group.name()));
            let shown = demo.render().unwrap().to_vec();
            assert!(
                scope_part(&shown) == scope_part(&base),
                "{group:?} shown again"
            );
        }
        // A map is a set of the groups, a filter after it is marked on the toolbar and the next map sets them again.
        enter(&mut demo, "MAP 2");
        assert_eq!(demo.toolbar_state().shown, MAPS[1].shown);
        enter(&mut demo, "SHOW FIXES");
        assert!(find(&demo, Control::Map).text.ends_with('*'));
        enter(&mut demo, "MAP 1");
        let all = demo.render().unwrap().to_vec();
        assert!(scope_part(&all) == scope_part(&base));
    });
}

// REQ: OA-UI-043
#[test]
fn a_group_dimmed_is_drawn_in_its_dimmer_colour_alone_and_the_alert_colour_is_never_dimmed() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = conflict(&owned);
        let base = demo.render().unwrap().to_vec();
        let top = demo.toolbar_band()[3] as usize;
        let (ring, ring_dim) = (
            rgba_of(palette::ARTCC_HIGH),
            rgba_dim(palette::ARTCC_HIGH, 70),
        );
        let alert = rgba_of(palette::ALERT);
        let (text, text_dim) = (rgba_of(palette::TEXT), rgba_dim(palette::TEXT, 70));
        let (ring_n, alert_n, text_n) = (
            count(&base, ring, top),
            count(&base, alert, top),
            count(&base, text, top),
        );
        assert!(ring_n > 0 && alert_n > 0 && text_n > 0);
        // The alert colour dimmed is a colour no frame holds.
        let alert_dim = rgba_dim(palette::ALERT, 70);
        assert_eq!(count(&base, alert_dim, top), 0);
        // The sector alone at 70 percent: its ring is the dimmer colour and the alerts are as bright as they were. The
        // names of the map are not placed in the frame's own list now, so a block may take another place.
        enter(&mut demo, "BRIGHT SECTOR 70");
        let dim = demo.render().unwrap().to_vec();
        assert_eq!(count(&dim, ring, top), 0);
        assert!(count(&dim, ring_dim, top) > 0);
        assert!(count(&dim, alert, top) > 0);
        assert_eq!(count(&dim, alert_dim, top), 0);
        assert!(count(&dim, text, top) > 0);
        // The data at 70 percent: the block text is its dimmer colour, and no alert pixel changed.
        enter(&mut demo, "BRIGHT SECTOR 100");
        let full = demo.render().unwrap().to_vec();
        assert!(
            scope_part(&full) == scope_part(&base),
            "full brightness is the frame as it was"
        );
        enter(&mut demo, "BRIGHT DATA 70");
        let dim = demo.render().unwrap().to_vec();
        assert_eq!(count(&dim, text, top), 0);
        assert!(count(&dim, text_dim, top) > 0);
        assert_eq!(count(&dim, alert, top), alert_n);
        assert_eq!(count(&dim, ring, top), ring_n);
        enter(&mut demo, "BRIGHT DATA 100");
        let full = demo.render().unwrap().to_vec();
        assert!(scope_part(&full) == scope_part(&base));
        // Every group at the floor together, and the banner and its tags are as bright as they were.
        for group in Group::ALL {
            enter(&mut demo, &format!("BRIGHT {} 70", group.name()));
        }
        let all = demo.render().unwrap().to_vec();
        assert!(count(&all, alert, top) > 0);
        assert_eq!(count(&all, alert_dim, top), 0);
        assert!(demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT"));
        assert_band_covers_nothing(&demo, "every group dimmed");
    });
}

// REQ: OA-UI-044
#[test]
fn the_vector_length_draws_the_velocity_leaders_and_zero_takes_them_off() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 400);
        let base = demo.render().unwrap().to_vec();
        enter(&mut demo, "VECTOR 4");
        let long = demo.render().unwrap().to_vec();
        assert!(long != base);
        enter(&mut demo, "VECTOR 1");
        let short = demo.render().unwrap().to_vec();
        assert!(short != long && short != base);
        enter(&mut demo, "VECTOR 0");
        let off = demo.render().unwrap().to_vec();
        assert!(scope_part(&off) == scope_part(&base));
    });
}

// REQ: OA-UI-044
#[test]
fn a_list_or_view_hidden_says_so_and_the_conflict_alert_is_never_taken_off_the_scope() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = conflict(&owned);
        let rows_of = |demo: &WebDemo| -> Vec<String> { demo.scope_texts() };
        // The row after the banner's title: the first pair, or the count when the list is hidden.
        let after_title = |demo: &WebDemo| -> String {
            let texts = rows_of(demo);
            let at = texts.iter().position(|t| t == "CONFLICT ALERT").unwrap();
            texts[at + 1].clone()
        };
        assert!(!after_title(&demo).ends_with(" MORE"));
        let (listed, regions) = (rows_of(&demo), demo.alert_regions());
        assert!(
            listed
                .iter()
                .any(|t| matches!(t.as_str(), "CA" | "CA!" | "CA!!")),
            "the tags, one of the three grades (OA-DSP-174), are on the blocks"
        );
        assert!(!regions.is_empty());
        enter(&mut demo, "HIDE CALIST");
        // No pair is named, the title and the count stay, and every tag on the blocks stays.
        assert!(
            after_title(&demo).ends_with(" MORE"),
            "{}",
            after_title(&demo)
        );
        let hidden = rows_of(&demo);
        assert!(hidden
            .iter()
            .any(|t| matches!(t.as_str(), "CA" | "CA!" | "CA!!")));
        let named = |texts: &[String]| texts.iter().filter(|t| *t == "UAL708").count();
        assert!(
            named(&hidden) < named(&listed),
            "the pair is named on the list only"
        );
        // Every tag on the blocks stays; only the grade marks drawn between the names on the hidden rows go.
        let tags = |texts: &[String]| {
            texts
                .iter()
                .filter(|t| matches!(t.as_str(), "CA" | "CA!" | "CA!!"))
                .count()
        };
        let marks = |texts: &[String]| {
            texts
                .iter()
                .filter(|t| matches!(t.as_str(), "!" | "!!"))
                .count()
        };
        assert_eq!(tags(&hidden), tags(&listed));
        assert_eq!(
            demo.alert_regions().len(),
            regions.len() - (marks(&listed) - marks(&hidden))
        );
        assert_band_covers_nothing(&demo, "calist hidden");
        enter(&mut demo, "SHOW CALIST");
        assert!(!after_title(&demo).ends_with(" MORE"));
        // The response area says it is off and gives no answer; the answer returns with it.
        enter(&mut demo, "RANGE 90");
        assert!(rows_of(&demo).iter().any(|t| t == "RANGE 90 NM"));
        enter(&mut demo, "HIDE RESPONSE");
        let off = rows_of(&demo);
        assert!(off.iter().any(|t| t == "RESPONSE AREA OFF"), "{off:?}");
        assert!(!off.iter().any(|t| t == "RANGE 90 NM"));
        enter(&mut demo, "SHOW RESPONSE");
        // The flight data of the selected aircraft says it is off.
        let (address, symbol, _) = demo.aircraft_marks().into_iter().next().unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        demo.render().unwrap();
        assert_eq!(demo.selected(), Some(address));
        assert!(!demo.flight_lines().is_empty());
        enter(&mut demo, "HIDE FLTDATA");
        assert!(rows_of(&demo).iter().any(|t| t == "FLIGHT DATA OFF"));
        enter(&mut demo, "SHOW FLTDATA");
        assert!(!rows_of(&demo).iter().any(|t| t == "FLIGHT DATA OFF"));
    });
}

// A control answers inside the limit of OA-REG-088: a click and the frame it draws, the 95th percentile of the controls
// of the whole toolbar over a hundred and twenty presses, under 250 ms (row w2-50).
// REQ: OA-UI-044
#[test]
fn a_control_answers_in_under_250_ms_at_the_95th_percentile() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = demo(&owned, FREE, 300);
        let order = [
            Control::RangeUp,
            Control::RangeDown,
            Control::Map,
            Control::Filter(Group::Airways),
            Control::Filter(Group::Airways),
            Control::BrightDown(Group::Sector),
            Control::BrightUp(Group::Sector),
            Control::BrightDown(Group::Data),
            Control::BrightUp(Group::Data),
            Control::VectorUp,
            Control::VectorDown,
            Control::View(View::CaList),
            Control::View(View::CaList),
            Control::View(View::Response),
            Control::View(View::Response),
            Control::Master,
            Control::Master,
        ];
        let mut times: Vec<f64> = Vec::new();
        for round in 0..8 {
            for control in order {
                let started = Instant::now();
                point(&mut demo, control);
                times.push(started.elapsed().as_secs_f64() * 1_000.0);
            }
            // The aircraft move between presses, as they do in use.
            step(&mut demo, round + 1);
        }
        times.sort_by(f64::total_cmp);
        let p95 = times[(times.len() * 95).div_ceil(100) - 1];
        assert!(times.len() >= 120);
        assert!(
            p95 < 250.0,
            "95th percentile {p95:.1} ms, worst {:.1} ms",
            times[times.len() - 1]
        );
        println!(
            "TOOLBAR RESPONSE p95 {p95:.1} ms of {} presses, worst {:.1} ms",
            times.len(),
            times[times.len() - 1]
        );
    });
}
