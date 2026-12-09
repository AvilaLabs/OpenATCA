//! Entry by pointing in the browser demo (OA-UI-029 to OA-UI-038, OA-DEMO-032): the flyout a click on a block's altitude
//! field or fourth line opens, its choices as typed entries, its place clear of every alert, a click that accepts a handoff,
//! the dwell highlight and lock on the frame, the keys of the message composition area, and the flight plan readout.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::Assets;
use oa_demo_engine::{Kind, WebDemo};
use oa_display::core::eram::{palette_of, Look};
use oa_display::core::palette;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
/// The conflict scenario's pair, both owned by LOW SE, and the handoff scenario's aircraft.
const DAL530: u32 = 0xA4_3B91;
const UAL1305: u32 = 0xA5_DCDE;
const UAL499: u32 = 0xA1_272F;
/// The conflict scenario at LOW SE, the handoff scenario at HIGH NW, and free play at LOW NW.
const CONFLICT: u32 = 1 + 2 * 4;
const HANDOFF: u32 = 2 + 3 * 4;
const FREE: u32 = 4;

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

fn scenario(owned: &Owned, choice: u32, seconds: usize) -> WebDemo {
    let mut demo = WebDemo::new(&owned.assets(), choice).unwrap();
    step(&mut demo, seconds);
    demo.render().unwrap();
    demo
}

/// The key of a character of an entry, as the page sends it.
fn key_of(ch: u8) -> (u32, u32) {
    match ch {
        b'A'..=b'Z' => (0x04 + u32::from(ch - b'A'), 0),
        b'a'..=b'z' => (0x04 + u32::from(ch - b'a'), 0),
        b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
        b'0' => (0x27, 0),
        b' ' => (0x2c, 0),
        b'_' => (0x2d, 1),
        _ => panic!("no key for {ch}"),
    }
}

fn type_text(demo: &mut WebDemo, text: &str) {
    for ch in text.bytes() {
        let (usage, modifiers) = key_of(ch);
        demo.key(usage, modifiers).unwrap();
    }
}

fn enter(demo: &mut WebDemo, line: &str) {
    type_text(demo, line);
    demo.submit().unwrap();
}

const ESCAPE: u32 = 0x29;
const INSERT: u32 = 0x49;
const END: u32 = 0x4d;
const UP: u32 = 0x52;
const DOWN: u32 = 0x51;
const CTRL: u32 = 2;
const KEY_R: u32 = 0x15;
const KEY_LEFT: u32 = 0x50;
const KEY_RIGHT: u32 = 0x4f;

fn centre(b: [i32; 4]) -> (i32, i32) {
    ((b[0] + b[2]) / 2, (b[1] + b[3]) / 2)
}

/// A point inside a box, a third of the way across it, so that it is off the middle where a leader may run.
fn inside(b: [i32; 4]) -> (i32, i32) {
    (b[0] + (b[2] - b[0]) / 3, (b[1] + b[3]) / 2)
}

/// The aircraft of the frame that have a block with an altitude field and a fourth line, and that nothing else is on at
/// the point of either, as (address, block, altitude field, fourth line).
#[allow(clippy::type_complexity)]
fn pointable(demo: &WebDemo) -> Vec<(u32, [i32; 4], [i32; 4], [i32; 4])> {
    let mut out = Vec::new();
    for (address, _, block) in demo.aircraft_marks() {
        let Some(block) = block else { continue };
        let (Some(alt), Some(fourth)) = demo.field_boxes(address) else {
            continue;
        };
        let (a, f) = (inside(alt), inside(fourth));
        if demo.aircraft_under(a.0, a.1) == [address] && demo.aircraft_under(f.0, f.1) == [address]
        {
            out.push((address, block, alt, fourth));
        }
    }
    out
}

fn labels(demo: &WebDemo) -> Vec<String> {
    demo.flyout()
        .unwrap()
        .rows
        .into_iter()
        .map(|(_, words)| words)
        .collect()
}

fn row_of(demo: &WebDemo, words: &str) -> (i32, i32) {
    let view = demo.flyout().unwrap();
    let (r, _) = view.rows.iter().find(|(_, w)| w == words).unwrap();
    centre(*r)
}

// A click on the altitude field of a block opens the altitude flyout of that aircraft and selects it; the choices are the
// thousands of the position's stratum and one step beyond, the aircraft's own level in the middle.
// REQ: OA-UI-031
#[test]
fn a_click_on_the_altitude_field_opens_the_altitude_flyout_and_selects_the_aircraft() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, FREE, 600);
        let mut opened = 0;
        for (address, _, alt, _) in pointable(&demo).into_iter().take(40) {
            demo.click(0, 0).unwrap();
            assert!(demo.flyout().is_none());
            let (x, y) = inside(alt);
            demo.click(x, y).unwrap();
            assert_eq!(demo.selected(), Some(address));
            demo.render().unwrap();
            let Some(view) = demo.flyout() else {
                // No place beside the block clear of the alerts and the other aircraft: it says so and opens none.
                assert!(demo.response().starts_with("NO ROOM FOR A FLYOUT"));
                continue;
            };
            assert_eq!((view.kind, view.address), (Kind::Altitude, address));
            let words = labels(&demo);
            assert_eq!(
                (
                    words.first().unwrap().as_str(),
                    words.last().unwrap().as_str()
                ),
                ("UP", "DOWN")
            );
            let hundreds: Vec<i32> = words[1..words.len() - 1]
                .iter()
                .map(|w| w.parse().unwrap())
                .collect();
            // LOW NW is 9,000 to 23,999 ft: from 8,000 ft to 24,000 ft, one thousand apart, highest first.
            assert!(
                hundreds.iter().all(|h| (80..=240).contains(h)),
                "{hundreds:?}"
            );
            assert!(
                hundreds.windows(2).all(|w| w[0] - w[1] == 10),
                "{hundreds:?}"
            );
            assert!(hundreds.len() <= 7);
            // The middle choice is the aircraft's own level, to the nearest thousand and inside the offered range.
            let level = demo.altitude_of(address);
            let near = ((level + 500).div_euclid(1_000) * 1_000).clamp(8_000, 24_000);
            if hundreds.len() == 7 {
                assert_eq!(hundreds[3] * 100, near, "{address:06X} at {level} ft");
            }
            opened += 1;
            // A click on the identification row, and on the symbol, select and open none.
            demo.click(0, 0).unwrap();
            let (_, symbol, block) = demo
                .aircraft_marks()
                .into_iter()
                .find(|m| m.0 == address)
                .unwrap();
            let block = block.unwrap();
            let ident = [block[0], block[1], block[2], alt[1]];
            let spot = (ident[0] + 3, (ident[1] + ident[3]) / 2);
            if demo.aircraft_under(spot.0, spot.1) == [address] && ident[3] > ident[1] {
                demo.click(spot.0, spot.1).unwrap();
                assert!(demo.flyout().is_none(), "the identification row opens none");
                assert_eq!(demo.selected(), Some(address));
            }
            demo.click(0, 0).unwrap();
            demo.click(symbol.0, symbol.1).unwrap();
            assert!(demo.flyout().is_none(), "the symbol opens none");
        }
        assert!(opened >= 10, "{opened} flyouts opened");
    });
}

// A click on the fourth line opens a flyout with sections for heading, speed and free text; Escape, or a click off the
// flyout, shuts it.
// REQ: OA-DEMO-032
// REQ: OA-UI-031
#[test]
fn a_click_on_the_fourth_line_opens_heading_speed_and_text_and_escape_or_a_click_off_shuts_it() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, FREE, 600);
        let (address, _, _, fourth) = pointable(&demo)
            .into_iter()
            .find(|&(address, _, _, fourth)| {
                let (x, y) = inside(fourth);
                let mut probe = demo.aircraft_under(x, y);
                probe.dedup();
                probe == [address]
            })
            .unwrap();
        let (x, y) = inside(fourth);
        demo.click(x, y).unwrap();
        demo.render().unwrap();
        let view = demo.flyout().expect("a flyout on the fourth line");
        assert_eq!((view.kind, view.address), (Kind::Fourth, address));
        let words = labels(&demo);
        assert_eq!(&words[..3], ["HDG", "SPD", "TXT"]);
        // Headings in tens, a circle: seven of them, the highest first.
        let headings: Vec<i32> = words
            .iter()
            .filter(|w| w.len() == 3 && w.bytes().all(|b| b.is_ascii_digit()))
            .map(|w| w.parse().unwrap())
            .collect();
        assert_eq!(headings.len(), 7);
        assert!(headings
            .iter()
            .all(|h| h % 10 == 0 && (10..=360).contains(h)));
        // The speed section: knots from 100 to 500 in tens.
        let (sx, sy) = row_of(&demo, "SPD");
        demo.click(sx, sy).unwrap();
        demo.render().unwrap();
        let speeds: Vec<i32> = labels(&demo)
            .iter()
            .filter(|w| w.len() == 3 && w.bytes().all(|b| b.is_ascii_digit()))
            .map(|w| w.parse().unwrap())
            .collect();
        assert!(
            !speeds.is_empty()
                && speeds
                    .iter()
                    .all(|k| (100..=500).contains(k) && k % 10 == 0)
        );
        // The text section: the words to type, and the one that takes the text off.
        let (tx, ty) = row_of(&demo, "TXT");
        demo.click(tx, ty).unwrap();
        demo.render().unwrap();
        let words = labels(&demo);
        assert!(words.contains(&"ENTER TEXT".to_owned()) && words.contains(&"CLEAR".to_owned()));
        // Escape shuts it and leaves the line alone.
        demo.key(ESCAPE, 0).unwrap();
        assert!(demo.flyout().is_none());
        // A click off the flyout shuts it, and is a click like any other: on nothing, it selects nothing new.
        let (x, y) = inside(fourth);
        demo.click(x, y).unwrap();
        demo.render().unwrap();
        assert!(demo.flyout().is_some());
        let selected = demo.selected();
        demo.click(0, 500).unwrap();
        assert!(demo.flyout().is_none());
        assert_eq!(demo.selected(), selected);
    });
}

// A choice writes the exact typed form on the entry line and sends nothing; Enter, or a second click on the same choice,
// sends it, and what is logged, answered and drawn is byte for byte what typing the line gives.
// REQ: OA-UI-032
#[test]
fn a_choice_is_a_preview_and_is_sent_exactly_as_the_typed_entry_is() {
    with_room(|| {
        let owned = Owned::new();
        let line = "ASSIGNED 11000 DAL530";
        // The flyout path: a click on the altitude field, a click on 110, a second click on 110.
        let mut by_flyout = scenario(&owned, CONFLICT, 190);
        let (_, _, alt, _) = pointable(&by_flyout)
            .into_iter()
            .find(|p| p.0 == DAL530)
            .expect("DAL530 can be pointed at");
        let (x, y) = inside(alt);
        by_flyout.click(x, y).unwrap();
        by_flyout.render().unwrap();
        assert_eq!(by_flyout.flyout().unwrap().address, DAL530);
        let logged = by_flyout.log().entries.len();
        let (cx, cy) = row_of(&by_flyout, "110");
        by_flyout.click(cx, cy).unwrap();
        // Previewed on the entry line, with the aircraft named; nothing sent, nothing logged, nothing answered.
        assert_eq!(by_flyout.entry_text(), line);
        assert_eq!(by_flyout.log().entries.len(), logged);
        assert_ne!(by_flyout.response(), "ACCEPTED");
        by_flyout.render().unwrap();
        by_flyout.click(cx, cy).unwrap();
        assert_eq!(by_flyout.response(), "ACCEPTED");
        assert_eq!(by_flyout.entry_text(), "");
        assert!(by_flyout.flyout().is_none());
        assert_eq!(by_flyout.log().entries.len(), logged + 1);
        // The typed path: select the same aircraft by a click on its identification row, type the line, press Enter.
        let mut by_keys = scenario(&owned, CONFLICT, 190);
        let &(_, symbol, _) = by_keys
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        by_keys.click(symbol.0, symbol.1).unwrap();
        enter(&mut by_keys, line);
        assert_eq!(by_keys.response(), "ACCEPTED");
        let (a, b) = (by_flyout.log(), by_keys.log());
        assert_eq!(a.entries, b.entries);
        assert_eq!(a.encode().unwrap(), b.encode().unwrap());
        assert_eq!(a.entries.last().unwrap().1, line);
        step(&mut by_flyout, 5);
        step(&mut by_keys, 5);
        assert_eq!(by_flyout.response(), by_keys.response());
        assert_eq!(by_flyout.earlier_response(), by_keys.earlier_response());
        assert!(by_flyout.render().unwrap() == by_keys.render().unwrap());
        // Enter sends a previewed choice too.
        let mut by_enter = scenario(&owned, CONFLICT, 190);
        let (x, y) = inside(alt);
        by_enter.click(x, y).unwrap();
        by_enter.render().unwrap();
        let (cx, cy) = row_of(&by_enter, "110");
        by_enter.click(cx, cy).unwrap();
        by_enter.submit().unwrap();
        assert!(by_enter.flyout().is_none());
        assert_eq!(by_enter.log().entries.last().unwrap().1, line);
        assert_eq!(by_enter.response(), "ACCEPTED");
    });
}

// The heading and speed choices are the demo's own entries, the aircraft named last.
// REQ: OA-UI-032
#[test]
fn heading_and_speed_choices_write_the_pilot_words_with_the_aircraft_named() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, CONFLICT, 190);
        let (_, _, _, fourth) = pointable(&demo)
            .into_iter()
            .find(|p| p.0 == DAL530)
            .unwrap();
        let (x, y) = inside(fourth);
        demo.click(x, y).unwrap();
        demo.render().unwrap();
        let first = labels(&demo)[4].clone();
        let (hx, hy) = row_of(&demo, &first);
        demo.click(hx, hy).unwrap();
        assert_eq!(demo.entry_text(), format!("HEADING {first} DAL530"));
        let (sx, sy) = row_of(&demo, "SPD");
        demo.click(sx, sy).unwrap();
        demo.render().unwrap();
        let speed = labels(&demo)[4].clone();
        let (kx, ky) = row_of(&demo, &speed);
        demo.click(kx, ky).unwrap();
        assert_eq!(demo.entry_text(), format!("SPEED {speed} DAL530"));
        demo.render().unwrap();
        demo.click(kx, ky).unwrap();
        assert_eq!(
            demo.log().entries.last().unwrap().1,
            format!("SPEED {speed} DAL530")
        );
        assert_eq!(demo.response(), "ACCEPTED");
    });
}

// The arrow keys scroll an open flyout by one thousand feet, and so do its end arrows; with none open the arrow keys move the
// view as before.
// REQ: OA-UI-031
#[test]
fn the_arrow_keys_and_the_end_arrows_scroll_the_altitudes_a_thousand_feet() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, FREE, 600);
        let (_, _, alt, _) = pointable(&demo)
            .into_iter()
            .find(|&(_, _, alt, _)| {
                let (x, y) = inside(alt);
                let mut probe = demo.aircraft_under(x, y);
                probe.dedup();
                probe.len() == 1
            })
            .unwrap();
        let (x, y) = inside(alt);
        demo.click(x, y).unwrap();
        demo.render().unwrap();
        let hundreds = |demo: &WebDemo| -> Vec<i32> {
            let words = labels(demo);
            words[1..words.len() - 1]
                .iter()
                .map(|w| w.parse().unwrap())
                .collect()
        };
        let before = hundreds(&demo);
        assert!(before.len() >= 5);
        // Up: every choice is one thousand higher, the top one going off the list at the end of it.
        demo.key(UP, 0).unwrap();
        demo.render().unwrap();
        let up = hundreds(&demo);
        assert_eq!(up[0], before[0] + 10, "{before:?} then {up:?}");
        demo.key(DOWN, 0).unwrap();
        demo.key(DOWN, 0).unwrap();
        demo.render().unwrap();
        let down = hundreds(&demo);
        assert_eq!(down[0], before[0] - 10, "{before:?} then {down:?}");
        // The end arrows do the same.
        let (ux, uy) = row_of(&demo, "UP");
        demo.click(ux, uy).unwrap();
        demo.render().unwrap();
        assert_eq!(hundreds(&demo)[0], before[0]);
        let (dx, dy) = row_of(&demo, "DOWN");
        demo.click(dx, dy).unwrap();
        demo.render().unwrap();
        assert_eq!(hundreds(&demo)[0], before[0] - 10);
        // Nothing was sent by scrolling.
        assert!(demo.entry_text().is_empty());
        // With the flyout shut the arrows pan the view: the frame changes.
        demo.key(ESCAPE, 0).unwrap();
        demo.render().unwrap();
        let shut = demo.render().unwrap().to_vec();
        demo.key(DOWN, 0).unwrap();
        assert!(demo.render().unwrap() != shut.as_slice());
    });
}

/// The RGBA of a palette entry as the page's frame has it.
fn rgba_of(entry: u8) -> [u8; 4] {
    let c = palette_of(Look::Eram)[usize::from(entry)];
    [(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]
}

// With the conflict alert open, a flyout opened on each of its two aircraft, altitude and fourth line, leaves every pixel of
// every alert as it was: the banner, the tags on the blocks and every other alert text.
// REQ: OA-UI-033
#[test]
fn no_flyout_hides_an_alert_in_the_frame() {
    with_room(|| {
        let owned = Owned::new();
        let alert = rgba_of(palette::ALERT);
        let mut demo = WebDemo::new(&owned.assets(), CONFLICT).unwrap();
        let mut seconds = 0;
        // The alert of the scenario's own pair, and not the one-scan alert of another that comes before it.
        let holds = |demo: &WebDemo| {
            let regions = demo.alert_regions();
            demo.scope_texts().iter().any(|t| t == "CONFLICT ALERT")
                && demo.aircraft_marks().iter().any(|m| {
                    m.0 == DAL530
                        && regions.iter().any(|r| {
                            (r[0]..r[2]).contains(&m.1 .0) && (r[1]..r[3]).contains(&m.1 .1)
                        })
                })
        };
        while !holds(&demo) {
            step(&mut demo, 1);
            demo.render().unwrap();
            seconds += 1;
            assert!(seconds < 600, "the conflict alert never opened");
        }
        step(&mut demo, 3);
        demo.render().unwrap();
        // What the flyouts keep clear of: the banner, the alert's own tags, and the blocks of the two aircraft.
        let regions = demo.alert_regions();
        let heading = demo
            .scope_texts()
            .iter()
            .position(|t| t == "CONFLICT ALERT")
            .unwrap();
        let (hx, hy) = demo.scope_text_places()[heading];
        assert!(
            regions
                .iter()
                .any(|r| (r[0]..r[2]).contains(&(hx + 4)) && (r[1]..r[3]).contains(&(hy + 4))),
            "the banner at ({hx}, {hy}) is among {regions:?}"
        );
        for address in [DAL530, UAL1305] {
            let (_, symbol, block) = demo
                .aircraft_marks()
                .into_iter()
                .find(|m| m.0 == address)
                .unwrap();
            assert!(regions
                .iter()
                .any(|r| (r[0]..r[2]).contains(&symbol.0) && (r[1]..r[3]).contains(&symbol.1)));
            let c = centre(block.unwrap());
            assert!(regions
                .iter()
                .any(|r| (r[0]..r[2]).contains(&c.0) && (r[1]..r[3]).contains(&c.1)));
        }
        let mut opened = 0;
        for address in [DAL530, UAL1305] {
            for kind in [Kind::Altitude, Kind::Fourth] {
                demo.key(ESCAPE, 0).unwrap();
                // The aircraft selected, no flyout: the frame to hold the alerts of.
                let (_, symbol, _) = demo
                    .aircraft_marks()
                    .into_iter()
                    .find(|m| m.0 == address)
                    .expect("the alerting aircraft is on the scope");
                demo.click(0, 0).unwrap();
                demo.click(symbol.0, symbol.1).unwrap();
                assert_eq!(demo.selected(), Some(address));
                let base = demo.render().unwrap().to_vec();
                let alert_pixels: Vec<usize> = base
                    .chunks_exact(4)
                    .enumerate()
                    .filter(|(_, p)| **p == alert)
                    .map(|(n, _)| n)
                    .collect();
                assert!(
                    alert_pixels.len() > 100,
                    "{} alert pixels",
                    alert_pixels.len()
                );
                let (alt, fourth) = demo.field_boxes(address);
                let field = match kind {
                    Kind::Altitude => alt,
                    Kind::Fourth => fourth,
                }
                .expect("the block has the field");
                let (x, y) = inside(field);
                demo.click(x, y).unwrap();
                let frame = demo.render().unwrap().to_vec();
                let view = demo
                    .flyout()
                    .unwrap_or_else(|| panic!("no flyout on {address:06X}: {}", demo.response()));
                assert_eq!((view.kind, view.address), (kind, address));
                assert!(frame != base, "the flyout is drawn");
                for &n in &alert_pixels {
                    assert_eq!(
                        frame[n * 4..n * 4 + 4],
                        alert,
                        "an alert pixel at ({}, {}) is covered by the {kind:?} flyout of {address:06X}",
                        n % 960,
                        n / 960
                    );
                }
                // And it is beside the block, not on it.
                let r = view.rect.unwrap();
                let block = demo
                    .aircraft_marks()
                    .into_iter()
                    .find(|m| m.0 == address)
                    .and_then(|m| m.2)
                    .unwrap();
                assert!(
                    r[2] <= block[0] || r[0] >= block[2] || r[3] <= block[1] || r[1] >= block[3]
                );
                opened += 1;
            }
        }
        assert_eq!(opened, 4);
        // And on every other aircraft of the frame that can be pointed at, wherever its block stands, among them those
        // beside the banner, the list and the tags: a flyout never covers an alert pixel.
        demo.key(ESCAPE, 0).unwrap();
        let (mut tried, mut refused) = (0, 0);
        // The view is panned about so that blocks stand in every place about the alerts, and the text size is stepped.
        let pans = [
            0x4f, 0x4f, 0x51, 0x51, 0x50, 0x50, 0x50, 0x50, 0x52, 0x52, 0x52, 0x52, 0x4f, 0x4f,
            0x51, 0x51,
        ];
        let mut near_alerts = 0;
        for (n, pan) in pans.into_iter().enumerate() {
            demo.key(pan, 0).unwrap();
            if n >= pans.len() - 4 {
                demo.set_text_percent([125, 150, 175, 200][n - (pans.len() - 4)])
                    .unwrap();
            }
            step(&mut demo, 3);
            demo.render().unwrap();
            let regions = demo.alert_regions();
            for (address, block, alt, fourth) in pointable(&demo) {
                // Blocks that stand within a flyout's width of an alert are the ones the placement has to be careful of.
                near_alerts += usize::from(regions.iter().any(|r| {
                    r[0] < block[2] + 200
                        && block[0] < r[2] + 200
                        && r[1] < block[3] + 200
                        && block[1] < r[3] + 200
                        && !(r[0] <= block[0]
                            && block[2] <= r[2]
                            && r[1] <= block[1]
                            && block[3] <= r[3])
                }));
                for (kind, field) in [(Kind::Altitude, alt), (Kind::Fourth, fourth)] {
                    demo.key(ESCAPE, 0).unwrap();
                    let (_, symbol, _) = demo
                        .aircraft_marks()
                        .into_iter()
                        .find(|m| m.0 == address)
                        .unwrap();
                    demo.click(0, 0).unwrap();
                    demo.click(symbol.0, symbol.1).unwrap();
                    let base = demo.render().unwrap().to_vec();
                    let (x, y) = inside(field);
                    demo.click(x, y).unwrap();
                    let frame = demo.render().unwrap().to_vec();
                    tried += 1;
                    if demo.flyout().is_none() {
                        refused += 1;
                        continue;
                    }
                    for (n, (b, f)) in base.chunks_exact(4).zip(frame.chunks_exact(4)).enumerate() {
                        assert!(
                        *b != alert || *f == alert,
                        "an alert pixel at ({}, {}) is covered by the {kind:?} flyout of {address:06X}",
                        n % 960,
                        n / 960
                    );
                    }
                }
            }
        }
        assert!(
            tried >= 100 && refused * 2 < tried,
            "{tried} tried, {refused} with no room"
        );
        assert!(near_alerts >= 10, "{near_alerts} blocks near an alert");
    });
}

// A click on the block of an aircraft a neighbour has offered to this position accepts it, as entering its callsign does:
// the same entries are logged and the same answer is said.
// REQ: OA-UI-034
#[test]
fn a_click_on_an_offered_aircrafts_block_accepts_it_as_typing_its_callsign_does() {
    with_room(|| {
        let owned = Owned::new();
        let mut by_click = scenario(&owned, HANDOFF, 185);
        assert_eq!(by_click.offered_by(UAL499), Some("WEST"));
        let &(_, symbol, block) = by_click
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == UAL499)
            .unwrap();
        let block = block.unwrap();
        // The symbol selects and accepts nothing.
        by_click.click(symbol.0, symbol.1).unwrap();
        assert_eq!(by_click.offered_by(UAL499), Some("WEST"));
        by_click.render().unwrap();
        by_click.click(0, 0).unwrap();
        let (x, y) = inside(block);
        assert_eq!(by_click.aircraft_under(x, y), [UAL499]);
        let before = by_click.log().entries.len();
        by_click.click(x, y).unwrap();
        assert_eq!(by_click.offered_by(UAL499), None);
        assert_eq!(by_click.response(), "ACCEPTED");
        assert_eq!(by_click.selected(), Some(UAL499));
        let entries = by_click.log().entries;
        assert_eq!(entries[before + 1].1, "UAL499");
        // Typed: select by the symbol, then the callsign.
        let mut by_keys = scenario(&owned, HANDOFF, 185);
        by_keys.click(symbol.0, symbol.1).unwrap();
        enter(&mut by_keys, "UAL499");
        assert_eq!(by_keys.offered_by(UAL499), None);
        assert_eq!(by_keys.response(), by_click.response());
        assert_eq!(
            by_keys.log().entries.last().unwrap(),
            entries.last().unwrap()
        );
        assert_eq!(by_keys.job_counts(), by_click.job_counts());
    });
}

/// The pixels that differ between two frames above the console band, as the box that holds them, or none.
fn difference(a: &[u8], b: &[u8]) -> Option<[i32; 4]> {
    let mut found: Option<[i32; 4]> = None;
    for (n, (p, q)) in a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate() {
        if p != q && n / 960 < 842 {
            let (x, y) = ((n % 960) as i32, (n / 960) as i32);
            found = Some(match found {
                None => [x, y, x + 1, y + 1],
                Some(f) => [f[0].min(x), f[1].min(y), f[2].max(x + 1), f[3].max(y + 1)],
            });
        }
    }
    found
}

// Hovering over a block marks it in the frame, and the mark is kept while the pointer stays within a few pixels of the block
// on nothing else (the dwell lock) and is let go beyond them.
// REQ: OA-UI-035
#[test]
fn the_dwell_mark_is_in_the_frame_and_held_within_the_margin() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, FREE, 600);
        let mut tried = 0;
        for (address, _, block) in demo.aircraft_marks() {
            let Some(b) = block else { continue };
            let mid = centre(b);
            let beside = |dx: i32| (b[2] + dx, mid.1);
            let clear =
                |p: (i32, i32)| demo.aircraft_under(p.0, p.1).is_empty() && (0..960).contains(&p.0);
            if demo.aircraft_under(mid.0, mid.1) != [address]
                || !clear(beside(2))
                || !clear(beside(5))
                || !clear(beside(14))
                || !clear((b[2] + 4, b[1] - 8))
            {
                continue;
            }
            demo.hover(-1, -1);
            let base = demo.render().unwrap().to_vec();
            demo.hover(mid.0, mid.1);
            let held = demo.render().unwrap().to_vec();
            // The highlight is drawn, and only about the block and its symbol.
            let changed = difference(&base, &held).expect("hovering marks the block");
            let (_, symbol, _) = demo
                .aircraft_marks()
                .into_iter()
                .find(|m| m.0 == address)
                .unwrap();
            let hull = [
                b[0].min(symbol.0 - 14) - 3,
                b[1].min(symbol.1 - 14) - 3,
                b[2].max(symbol.0 + 14) + 3,
                b[3].max(symbol.1 + 14) + 3,
            ];
            assert!(
                changed[0] >= hull[0]
                    && changed[1] >= hull[1]
                    && changed[2] <= hull[2]
                    && changed[3] <= hull[3],
                "{changed:?} of {b:?} and {symbol:?}"
            );
            // Just off the block's edge, within the margin, the mark stays: the frame is the same.
            for dx in [2, 5] {
                let (x, y) = beside(dx);
                demo.hover(x, y);
                assert!(
                    demo.render().unwrap() == held.as_slice(),
                    "{dx} px off the block"
                );
            }
            // Beyond the margin the mark is let go.
            let (x, y) = beside(14);
            demo.hover(x, y);
            assert!(
                demo.render().unwrap() == base.as_slice(),
                "14 px off the block"
            );
            // Off the scope it goes at once, whatever the margin.
            demo.hover(mid.0, mid.1);
            demo.hover(-1, -1);
            assert!(demo.render().unwrap() == base.as_slice());
            tried += 1;
            if tried == 5 {
                break;
            }
        }
        assert_eq!(tried, 5, "five blocks with room round them");
    });
}

fn press(demo: &mut WebDemo, usage: u32, modifiers: u32) {
    demo.key(usage, modifiers).unwrap();
}

// Overstrike is the default: a typed character replaces the one under the cursor. Insert pushes the rest right. Insert toggles
// the two, End takes the cursor to the end of the line, and Ctrl with the arrows moves it.
// REQ: OA-DEMO-032
// REQ: OA-UI-029
#[test]
fn overstrike_is_the_default_insert_toggles_it_and_the_cursor_moves_by_ctrl_arrows() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, FREE, 60);
        type_text(&mut demo, "heading 270");
        assert_eq!(demo.entry_cursor(), (11, true));
        for _ in 0..3 {
            press(&mut demo, KEY_LEFT, CTRL);
        }
        assert_eq!(demo.entry_cursor(), (8, true));
        // Overstrike: the 2 is replaced by a 1.
        type_text(&mut demo, "1");
        assert!(demo.entry_text().eq_ignore_ascii_case("heading 170"));
        assert_eq!(demo.entry_cursor(), (9, true));
        // Insert: a 5 goes in at the cursor and the 7 and the 0 move right.
        press(&mut demo, INSERT, 0);
        assert_eq!(demo.entry_cursor(), (9, false));
        type_text(&mut demo, "5");
        assert!(demo.entry_text().eq_ignore_ascii_case("heading 1570"));
        assert_eq!(demo.entry_cursor(), (10, false));
        // Insert again is overstrike again.
        press(&mut demo, INSERT, 0);
        type_text(&mut demo, "9");
        assert!(demo.entry_text().eq_ignore_ascii_case("heading 1590"));
        press(&mut demo, KEY_RIGHT, CTRL);
        assert_eq!(demo.entry_cursor(), (12, true));
        press(&mut demo, KEY_LEFT, CTRL);
        press(&mut demo, END, 0);
        assert_eq!(demo.entry_cursor(), (12, true));
        // Backspace takes off the character before the cursor, wherever it is.
        press(&mut demo, KEY_LEFT, CTRL);
        press(&mut demo, 0x2a, 0);
        assert!(demo.entry_text().eq_ignore_ascii_case("heading 150"));
        // Escape with no flyout empties the line.
        press(&mut demo, ESCAPE, 0);
        assert_eq!(demo.entry_text(), "");
        assert_eq!(demo.entry_cursor(), (0, true));
    });
}

// Ctrl+R puts the last line entered back on the entry line, ready to send again or to edit; a click's own selecting entry is
// not the one it recalls.
// REQ: OA-UI-030
#[test]
fn ctrl_r_recalls_the_last_line_entered_and_a_click_does_not_replace_it() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, CONFLICT, 190);
        press(&mut demo, KEY_R, CTRL);
        assert_eq!(demo.entry_text(), "", "nothing to recall yet");
        let &(_, symbol, _) = demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        press(&mut demo, KEY_R, CTRL);
        assert_eq!(
            demo.entry_text(),
            "",
            "the click's own entry is not recalled"
        );
        enter(&mut demo, "assigned 11000");
        assert_eq!(demo.response(), "ACCEPTED");
        assert_eq!(demo.recall_text(), "ASSIGNED 11000");
        demo.render().unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        press(&mut demo, KEY_R, CTRL);
        assert_eq!(demo.entry_text(), "ASSIGNED 11000");
        assert_eq!(demo.entry_cursor().0, 14);
        // Edited and sent: the new line is the one to recall.
        press(&mut demo, 0x2a, 0);
        press(&mut demo, 0x2a, 0);
        press(&mut demo, 0x2a, 0);
        type_text(&mut demo, "000");
        demo.submit().unwrap();
        assert_eq!(demo.log().entries.last().unwrap().1, "ASSIGNED 11000");
        press(&mut demo, KEY_R, CTRL);
        assert_eq!(demo.entry_text(), "ASSIGNED 11000");
    });
}

// The response area shows the selected aircraft's flight plan readout from the session's flight data: its callsign, the
// departure and destination, the type and the route.
// REQ: OA-UI-038
#[test]
fn the_response_area_reads_out_the_flight_plan_of_the_selected_aircraft() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, CONFLICT, 190);
        assert_eq!(demo.flight_lines(), "");
        let &(_, symbol, _) = demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        let lines = demo.flight_lines();
        let rows: Vec<&str> = lines.lines().collect();
        assert_eq!(rows.len(), 4, "{lines}");
        assert!(rows[0].starts_with("DAL530  FROM "), "{lines}");
        assert!(rows[0].contains(" TO ") && rows[0].contains("  TYPE "));
        assert!(rows[1].starts_with("ROUTE "));
        assert!(rows[2].starts_with("SYNTHETIC PLAN, NOT FILED: "));
        // Another aircraft, another readout; nothing selected, none.
        let &(_, other, _) = demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == UAL1305)
            .unwrap();
        demo.render().unwrap();
        demo.click(other.0, other.1).unwrap();
        assert!(demo.flight_lines().starts_with("UAL1305  FROM "));
        demo.click(0, 500).unwrap();
        assert!(
            demo.flight_lines().starts_with("UAL1305"),
            "a click on nothing keeps the selection"
        );
    });
}

// The fourth line takes free text of one to sixteen letters or digits, in one word. Longer or other text is refused in words;
// CLEAR takes it off; it shows under the block; and a handoff is not offered with text on the line (JO 7110.65 5-4-10).
// REQ: OA-UI-036
#[test]
fn fourth_line_text_has_its_limits_shows_under_the_block_and_goes_before_a_handoff() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, CONFLICT, 190);
        let &(_, symbol, block) = demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        let base = demo.render().unwrap().to_vec();
        let said = |demo: &WebDemo| demo.response().to_owned();
        for (line, why) in [
            (
                "qs abcdefghijklmnopq",
                "FOURTH LINE TEXT TAKES 1 TO 16 CHARACTERS",
            ),
            ("qs a_b", "FOURTH LINE TEXT TAKES LETTERS AND DIGITS ONLY"),
            ("qs", "FOURTH LINE TEXT TAKES 1 TO 16 CHARACTERS"),
        ] {
            enter(&mut demo, line);
            assert_eq!(said(&demo), format!("REFUSED: {why}"), "{line}");
            assert_eq!(demo.notes_of(DAL530), (None, None));
        }
        enter(&mut demo, "qs abcdefghijklmnop");
        assert_eq!(said(&demo), "ACCEPTED");
        assert_eq!(demo.notes_of(DAL530).0.as_deref(), Some("ABCDEFGHIJKLMNOP"));
        enter(&mut demo, "qs wx2 dal530");
        assert_eq!(demo.notes_of(DAL530).0.as_deref(), Some("WX2"));
        // The text is under the block in the frame.
        let with_text = demo.render().unwrap().to_vec();
        let changed = difference(&base, &with_text).unwrap();
        let block = block.unwrap();
        assert!(
            changed[1] >= block[3] - 1 && changed[0] >= block[0] - 1,
            "{changed:?} under {block:?}"
        );
        // A handoff is refused while it stands, and goes through once it is taken off.
        enter(&mut demo, "east dal530");
        assert_eq!(
            said(&demo),
            "REFUSED: REMOVE THE FOURTH LINE TEXT BEFORE THE HANDOFF: QS CLEAR"
        );
        enter(&mut demo, "qs clear dal530");
        assert_eq!(said(&demo), "ACCEPTED");
        assert_eq!(demo.notes_of(DAL530).0, None);
        assert_eq!(
            difference(&base, demo.render().unwrap()),
            None,
            "the scope is as it was"
        );
        // An aircraft this position does not own takes none.
        let &(_, theirs, _) = demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == UAL499)
            .unwrap_or(&(0, (0, 0), None));
        if theirs != (0, 0) {
            demo.click(theirs.0, theirs.1).unwrap();
            enter(&mut demo, "qs hello");
            assert!(said(&demo).starts_with("REFUSED: "), "{}", said(&demo));
        }
        // The flyout's own text section writes the first words and shuts.
        demo.click(symbol.0, symbol.1).unwrap();
        demo.render().unwrap();
        let (_, _, _, fourth) = pointable(&demo)
            .into_iter()
            .find(|p| p.0 == DAL530)
            .unwrap();
        let (x, y) = inside(fourth);
        demo.click(x, y).unwrap();
        demo.render().unwrap();
        let (tx, ty) = row_of(&demo, "TXT");
        demo.click(tx, ty).unwrap();
        demo.render().unwrap();
        let (ex, ey) = row_of(&demo, "ENTER TEXT");
        demo.click(ex, ey).unwrap();
        assert_eq!(demo.entry_text(), "QS ");
        assert!(demo.flyout().is_none());
    });
}

// A reported altitude is taken only for an aircraft with no Mode C altitude; one with it is refused in words, and so is a
// value outside 10 to 450 (hundreds of feet).
// REQ: OA-UI-037
#[test]
fn a_reported_altitude_is_refused_for_an_aircraft_that_has_mode_c_and_outside_its_range() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, CONFLICT, 190);
        let &(_, symbol, _) = demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        enter(&mut demo, "reported 110");
        assert_eq!(
            demo.response(),
            "REFUSED: DAL530 HAS A MODE C ALTITUDE. A REPORTED ALTITUDE IS ENTERED ONLY FOR AN AIRCRAFT WITH NONE"
        );
        enter(&mut demo, "reported 9");
        assert_eq!(
            demo.response(),
            "REFUSED: REPORTED TAKES 10 TO 450, HUNDREDS OF FEET"
        );
        enter(&mut demo, "reported 451 dal530");
        assert_eq!(
            demo.response(),
            "REFUSED: REPORTED TAKES 10 TO 450, HUNDREDS OF FEET"
        );
        assert_eq!(demo.notes_of(DAL530), (None, None));
    });
}
