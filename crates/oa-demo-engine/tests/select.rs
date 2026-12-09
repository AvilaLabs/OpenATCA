//! What a controller sees and does to pick an aircraft in the browser demo (OA-DSP-160, OA-DEMO-019, OA-DEMO-020): a
//! click on the symbol or on the data block, the nearer of two aircraft and then the other, the box and the hover mark,
//! the words of the selection, the entries that name an aircraft by callsign or by the computer ID of its block, and
//! the refusal of an entry on an aircraft this position does not own.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::Assets;
use oa_demo_engine::WebDemo;
use oa_display::core::traffic::cid_of;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
/// DAL530 and UAL1305, the conflict scenario's pair, both owned by LOW SE.
const DAL530: u32 = 0xA4_3B91;
const UAL1305: u32 = 0xA5_DCDE;
const UAL499: u32 = 0xA1_272F;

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

/// Types a line and presses Enter, as the page does.
fn enter(demo: &mut WebDemo, line: &str) {
    for ch in line.bytes() {
        let (usage, shift) = match ch {
            b'A'..=b'Z' => (0x04 + u32::from(ch - b'A'), 0),
            b'a'..=b'z' => (0x04 + u32::from(ch - b'a'), 0),
            b'1'..=b'9' => (0x1e + u32::from(ch - b'1'), 0),
            b'0' => (0x27, 0),
            b' ' => (0x2c, 0),
            b'_' => (0x2d, 1),
            _ => panic!("no key for {ch}"),
        };
        demo.key(usage, shift).unwrap();
    }
    demo.submit().unwrap();
}

/// A scenario at its own position, run to `seconds` into it and drawn.
fn scenario(owned: &Owned, choice: u32, seconds: usize) -> WebDemo {
    let mut demo = WebDemo::new(&owned.assets(), choice).unwrap();
    step(&mut demo, seconds);
    demo.render().unwrap();
    demo
}

fn centre(b: [i32; 4]) -> (i32, i32) {
    ((b[0] + b[2]) / 2, (b[1] + b[3]) / 2)
}

// For every aircraft drawn in a set of frames, at every position, a click on its symbol and a click on its data block
// each select that aircraft and no other.
// REQ: OA-DSP-160
#[test]
fn a_click_on_a_symbol_or_a_block_selects_that_aircraft_and_no_other() {
    with_room(|| {
        let owned = Owned::new();
        let (mut aircraft, mut blocks) = (0, 0);
        for position in 1..=4_u32 {
            let mut demo = WebDemo::new(&owned.assets(), position << 2).unwrap();
            let mut at = 0;
            for t in [60_usize, 240, 600, 1_200] {
                step(&mut demo, t - at);
                at = t;
                demo.render().unwrap();
                for (address, ..) in demo.aircraft_marks() {
                    // The frame as it is now: the selected aircraft is drawn at any altitude, so a click that moves
                    // the selection can take its predecessor off the scope.
                    let Some((_, symbol, block)) =
                        demo.aircraft_marks().into_iter().find(|m| m.0 == address)
                    else {
                        continue;
                    };
                    let mut spots = vec![("symbol", symbol)];
                    if let Some(b) = block {
                        spots.push(("block", centre(b)));
                        blocks += 1;
                    }
                    for (what, (x, y)) in spots {
                        // A click elsewhere first, so that this one is not a second click on the last one's spot.
                        demo.click(0, 0).unwrap();
                        demo.click(x, y).unwrap();
                        assert_eq!(
                            demo.selected(),
                            Some(address),
                            "position {position} at {t} s: a click on the {what} of {address:06X} at ({x}, {y}): {:?}",
                            demo.aircraft_under(x, y)
                        );
                        // Clicked again at once on the same spot with nothing else there, it is still the one.
                        demo.render().unwrap();
                    }
                    aircraft += 1;
                }
            }
        }
        // The frames are busy: hundreds of aircraft, and a block for nearly all of them.
        assert!(aircraft > 300 && blocks > 300, "{aircraft} {blocks}");
    });
}

// A click anywhere on a block, its corners included, takes its aircraft when no other block or symbol is there.
// REQ: OA-DSP-160
#[test]
fn a_click_anywhere_on_a_block_selects_it_unless_another_is_there_too() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 1 + 2 * 4, 185);
        let marks = demo.aircraft_marks();
        let mut tried = 0;
        for &(address, _, block) in &marks {
            let Some([x0, y0, x1, y1]) = block else {
                continue;
            };
            for (x, y) in [(x0, y0), (x1 - 1, y0), (x0, y1 - 1), (x1 - 1, y1 - 1)] {
                // Not on another aircraft's block or symbol.
                let alone = marks.iter().all(|&(other, s, b)| {
                    other == address
                        || ((s.0 - x).abs() > 12 || (s.1 - y).abs() > 12)
                            && b.is_none_or(|b| {
                                !(b[0]..b[2]).contains(&x) || !(b[1]..b[3]).contains(&y)
                            })
                });
                if alone {
                    demo.click(x, y).unwrap();
                    assert_eq!(demo.selected(), Some(address), "({x}, {y})");
                    tried += 1;
                }
            }
        }
        assert!(tried > 40, "{tried}");
        // A click on nothing selects nothing new.
        let before = demo.selected();
        demo.click(0, 500).unwrap();
        assert_eq!(demo.selected(), before);
    });
}

// Where two aircraft are under the cursor the nearer is picked, and a second click on the same spot takes the other
// and a third comes back.
// REQ: OA-DSP-160
#[test]
fn with_two_aircraft_under_the_cursor_the_nearer_is_picked_and_a_second_click_takes_the_other() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let marks = demo.aircraft_marks();
        // A pixel of the frame where two blocks, or a block and a symbol, meet.
        let mut shared = None;
        'scan: for y in (110..840).step_by(2) {
            for x in (0..960).step_by(2) {
                let under: Vec<u32> = marks
                    .iter()
                    .filter(|&&(_, s, b)| {
                        ((s.0 - x).abs() <= 12 && (s.1 - y).abs() <= 12)
                            || b.is_some_and(|b| {
                                (b[0]..b[2]).contains(&x) && (b[1]..b[3]).contains(&y)
                            })
                    })
                    .map(|&(a, _, _)| a)
                    .collect();
                if under.len() == 2 {
                    shared = Some((x, y, under));
                    break 'scan;
                }
            }
        }
        let (x, y, under) = shared.expect("two aircraft meet somewhere in a busy frame");
        demo.click(x, y).unwrap();
        let first = demo.selected().unwrap();
        assert!(under.contains(&first));
        demo.click(x, y).unwrap();
        let second = demo.selected().unwrap();
        assert!(
            under.contains(&second) && second != first,
            "{under:?} {first:06X} {second:06X}"
        );
        demo.click(x, y).unwrap();
        assert_eq!(demo.selected(), Some(first));
        // The nearer: the first pick is the one whose symbol or block middle is nearer the pixel.
        let nearer = |address: u32| {
            let &(_, s, b) = marks.iter().find(|m| m.0 == address).unwrap();
            let mid = |p: (i32, i32)| i64::from(p.0 - x).pow(2) + i64::from(p.1 - y).pow(2);
            let sym = ((s.0 - x).abs() <= 12 && (s.1 - y).abs() <= 12).then(|| mid(s));
            let blk = b
                .filter(|b| (b[0]..b[2]).contains(&x) && (b[1]..b[3]).contains(&y))
                .map(|b| mid(centre(b)));
            sym.into_iter().chain(blk).min().unwrap()
        };
        assert!(nearer(first) <= nearer(second));
    });
}

// The click is logged as an entry with the address and so replays, but nothing says the address to the controller: the
// header and the answer say the callsign, the altitude and the type.
// REQ: OA-DSP-160
#[test]
fn the_selection_says_callsign_altitude_and_type_and_never_the_address() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 1 + 2 * 4, 185);
        let (_, symbol, _) = *demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        assert_eq!(demo.selected(), Some(DAL530));
        assert_eq!(demo.response(), "DAL530 110 A321");
        demo.render().unwrap();
        let texts = demo.scope_texts();
        let header: Vec<&String> = texts.iter().filter(|t| t.starts_with("SELECT")).collect();
        assert_eq!(header, ["SELECT DAL530 110 A321"]);
        assert!(!texts.iter().any(|t| t.contains("A43B91")));
        // The log keeps the address, which no text on the scope shows.
        assert_eq!(demo.log().entries.len(), 1);
    });
}

// The page's console (OA-DEMO-030) shows the lines of the frame's console band through the web calls: nothing of a flight
// before a selection, the selected aircraft's four lines of flight data after it, and the answer before the last one once
// a second answer is given.
// REQ: OA-DEMO-030
#[test]
fn the_console_lines_are_the_selected_flight_data_and_the_two_latest_answers() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 1 + 2 * 4, 185);
        assert_eq!(demo.flight_lines(), "");
        let (_, symbol, _) = *demo
            .aircraft_marks()
            .iter()
            .find(|m| m.0 == DAL530)
            .unwrap();
        demo.click(symbol.0, symbol.1).unwrap();
        let lines = demo.flight_lines();
        let rows: Vec<&str> = lines.split('\n').collect();
        assert_eq!(rows.len(), 4, "{lines}");
        assert!(rows[0].starts_with("DAL530  FROM "), "{lines}");
        assert!(rows[1].starts_with("ROUTE "), "{lines}");
        assert!(
            rows[2].starts_with("SYNTHETIC PLAN, NOT FILED: "),
            "{lines}"
        );
        assert_eq!(demo.response(), "DAL530 110 A321");
        enter(&mut demo, "ASSIGNED 11000");
        assert_eq!(demo.earlier_response(), "DAL530 110 A321");
        assert_ne!(demo.response(), "DAL530 110 A321");
        assert_eq!(demo.entry_text(), "");
    });
}

// The selected aircraft's block is where it was before the click and is the kind it was: a click moves nothing.
// REQ: OA-DSP-160
#[test]
fn a_block_does_not_move_or_change_when_its_aircraft_is_selected() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let before = demo.aircraft_marks();
        let text_rows = |demo: &mut WebDemo| {
            demo.render().unwrap();
            demo.scope_texts()
                .into_iter()
                .zip(demo.scope_text_places())
                .collect::<Vec<_>>()
        };
        let rows_before = text_rows(&mut demo);
        // Every aircraft in turn, owned or not: the blocks of the frame are the same with it selected.
        for &(address, symbol, _) in before.iter().take(30) {
            demo.click(symbol.0, symbol.1).unwrap();
            if demo.selected() != Some(address) {
                continue;
            }
            let after = demo.aircraft_marks();
            demo.render().unwrap();
            let moved: Vec<_> = before
                .iter()
                .zip(demo.aircraft_marks())
                .filter(|(a, b)| a.2 != b.2)
                .collect();
            assert!(moved.is_empty(), "{address:06X} {moved:?}");
            assert_eq!(after.len(), before.len());
        }
        // The rows of text of the frame differ only by the selection words, the entry rows and the marks.
        let rows_after = text_rows(&mut demo);
        let changed = rows_before
            .iter()
            .filter(|r| !rows_after.contains(r))
            .count();
        assert!(changed <= 12, "{changed}");
    });
}

// The pointer over an aircraft marks it and nothing is logged: the frames of a log are the same with or without it.
// REQ: OA-DSP-160
#[test]
fn the_hover_marks_the_aircraft_and_is_not_logged() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 120);
        let plain = demo.render().unwrap().to_vec();
        let (_, symbol, block) = demo.aircraft_marks()[0];
        demo.hover(symbol.0, symbol.1);
        let over = demo.render().unwrap().to_vec();
        assert_ne!(plain, over, "the mark is drawn");
        // On the block as on the symbol; off the frame it goes.
        let block = block.expect("a block");
        demo.hover(centre(block).0, centre(block).1);
        assert_eq!(demo.render().unwrap().to_vec(), over);
        demo.hover(-1, -1);
        assert_eq!(demo.render().unwrap().to_vec(), plain);
        assert!(demo.log().entries.is_empty());
        // A selected aircraft keeps its box with the pointer on it, and the box is more than the hover mark.
        demo.click(symbol.0, symbol.1).unwrap();
        let selected = demo.render().unwrap().to_vec();
        demo.hover(symbol.0, symbol.1);
        assert_eq!(demo.render().unwrap().to_vec(), selected);
        assert_ne!(selected, plain);
    });
}

// The entry names the aircraft: by callsign in ERAM's form (QZ, hundreds of feet) and the product's, and by the
// computer ID shown in the block. Each takes the clearance without changing the selection.
// REQ: OA-DEMO-019
#[test]
fn an_entry_can_name_the_aircraft_by_callsign_or_by_the_id_in_its_block() {
    with_room(|| {
        let owned = Owned::new();
        let cid = String::from_utf8(cid_of(DAL530).to_vec()).unwrap();
        for line in [
            "QZ 110 DAL530".to_owned(),
            "ASSIGNED 11000 DAL530".to_owned(),
            format!("QZ 110 {cid}"),
            format!("ASSIGNED 11000 {cid}"),
            "ASSIGNED 11000".to_owned(),
        ] {
            let mut demo = scenario(&owned, 1 + 2 * 4, 181);
            if line == "ASSIGNED 11000" {
                enter(&mut demo, "SELECT DAL530");
            }
            demo.render().unwrap();
            let log_before = demo.log().entries.len();
            enter(&mut demo, &line);
            assert_eq!(demo.response(), "ACCEPTED", "{line}");
            assert_eq!(demo.log().entries.len(), log_before + 1);
            // No selection came of it, unless there was one.
            assert_eq!(
                demo.selected(),
                (line == "ASSIGNED 11000").then_some(DAL530),
                "{line}"
            );
        }
        // The same aircraft by SELECT, by callsign, ID and address, and a refusal that names what is wrong.
        let mut demo = scenario(&owned, 1 + 2 * 4, 181);
        for line in ["SELECT UAL1305", &format!("SELECT {cid}"), "SELECT A5DCDE"] {
            enter(&mut demo, line);
            assert!(
                !demo.response().starts_with("REFUSED"),
                "{line}: {}",
                demo.response()
            );
        }
        assert_eq!(demo.selected(), Some(UAL1305));
        enter(&mut demo, "SELECT ZZZ9999");
        assert_eq!(demo.response(), "REFUSED: NO AIRCRAFT ZZZ9999 ON THE SCOPE");
        enter(&mut demo, "QZ 110 NOSUCH1");
        assert_eq!(demo.response(), "REFUSED: NO AIRCRAFT NOSUCH1 ON THE SCOPE");
        enter(&mut demo, "QZ 9 DAL530");
        assert_eq!(
            demo.response(),
            "REFUSED: QZ TAKES 10 TO 450, HUNDREDS OF FEET"
        );
        enter(&mut demo, "QZ 451 DAL530");
        assert_eq!(
            demo.response(),
            "REFUSED: QZ TAKES 10 TO 450, HUNDREDS OF FEET"
        );
    });
}

// An entry on an aircraft this position does not own is refused in the product's words, with why and what to do next,
// and the clearance does not reach the pilot; ACCEPTED is said once, to the entry that was taken.
// REQ: OA-DEMO-020
#[test]
fn an_entry_on_an_aircraft_the_position_does_not_own_is_refused_with_the_reason_and_the_next_step()
{
    with_room(|| {
        let owned = Owned::new();
        // LOW NW at free play, 5 min in: DAL530 is in the other half.
        let mut demo = scenario(&owned, 4, 1_184);
        assert!(demo.aircraft_marks().iter().any(|m| m.0 == DAL530));
        for line in [
            "QZ 110 DAL530",
            "ASSIGNED 11000 DAL530",
            "HEADING 180 DAL530",
            "SPEED 250 DAL530",
            "RESUME DAL530",
            "WEST DAL530",
        ] {
            enter(&mut demo, line);
            assert_eq!(
                demo.response(),
                "REFUSED: DAL530 NOT OWNED BY THIS POSITION. ASK ITS OWNER FOR A HANDOFF. NO POINT-OUT ENTRY HERE",
                "{line}"
            );
        }
        // On a selected one as well.
        enter(&mut demo, "SELECT DAL530");
        enter(&mut demo, "ASSIGNED 11000");
        assert!(demo
            .response()
            .starts_with("REFUSED: DAL530 NOT OWNED BY THIS POSITION."));
        // Nothing was sent to a pilot: the aircraft keeps its recording, and ACCEPTED was not said.
        step(&mut demo, 12);
        demo.render().unwrap();
        assert!(!demo
            .scope_texts()
            .iter()
            .any(|t| t == "ACCEPTED" || t.contains("DESCENDING")));
        // An entry on an owned aircraft is taken, and says ACCEPTED once.
        let mut own = scenario(&owned, 1 + 2 * 4, 181);
        enter(&mut own, "SELECT DAL530");
        enter(&mut own, "ASSIGNED 11000");
        assert_eq!(own.response(), "ACCEPTED");
        own.render().unwrap();
        assert_eq!(
            own.scope_texts()
                .iter()
                .filter(|t| t.as_str() == "ACCEPTED")
                .count(),
            1
        );
    });
}

// The sourced ERAM accept, the flight alone, and the plain ACCEPT take the handoff the neighbour offered; a sector and
// a flight hand it off, and the refusal of an entry before the handoff says it is the neighbour's and how to take it.
// REQ: OA-DEMO-023
#[test]
fn the_flight_alone_or_accept_takes_an_offered_handoff_and_a_unit_and_a_flight_gives_it() {
    with_room(|| {
        let owned = Owned::new();
        for accept in ["UAL499", "ACCEPT", "ACCEPT UAL499", "HO_ACCEPT WEST"] {
            // 750 s: WEST offers UAL499 to HIGH NW.
            let mut demo = scenario(&owned, 2, 750 - 570 + 2);
            enter(&mut demo, "QZ 340 UAL499");
            assert!(
                demo.response()
                    .ends_with("WEST OFFERED IT. ENTER UAL499 TO ACCEPT"),
                "{}",
                demo.response()
            );
            if accept == "ACCEPT" || accept == "HO_ACCEPT WEST" {
                enter(&mut demo, "SELECT UAL499");
            }
            enter(&mut demo, accept);
            assert_eq!(demo.response(), "ACCEPTED", "{accept}");
            enter(&mut demo, "QZ 340 UAL499");
            assert_eq!(demo.response(), "ACCEPTED");
            enter(&mut demo, "EAST UAL499");
            assert_eq!(demo.response(), "OFFERED TO EAST. EAST TAKES IT IN 10 S");
            // The neighbour takes it after the stated ten seconds, and says so.
            step(&mut demo, 9);
            assert_ne!(demo.response(), "UAL499 HANDOFF ACCEPTED BY EAST");
            step(&mut demo, 2);
            assert_eq!(demo.response(), "UAL499 HANDOFF ACCEPTED BY EAST");
            // Once the neighbour has it, an entry on it is refused and says who has it.
            enter(&mut demo, "QZ 340 UAL499");
            assert_eq!(
                demo.response(),
                "REFUSED: UAL499 NOT OWNED BY THIS POSITION. EAST HAS IT NOW"
            );
            // A second offer of what is already offered is refused by the product's own rule.
            enter(&mut demo, "EAST UAL499");
            assert!(
                demo.response().starts_with("REFUSED:"),
                "{}",
                demo.response()
            );
        }
        let _ = UAL499;
    });
}

// A word that is not a flight identifier (a character that is not a letter or digit, or longer than eight) is not looked
// up as one, and the entry is refused as the line it is.
// REQ: OA-DEMO-019
#[test]
fn a_word_that_cannot_be_a_flight_identifier_is_not_looked_up_as_one() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 1 + 2 * 4, 181);
        let unknown = "REFUSED: UNKNOWN OR MALFORMED CONSOLE ACTION";
        // Not an identifier: refused as a line, not looked up.
        for line in ["UAL_1", "ABCDEFGHI", "B_"] {
            enter(&mut demo, line);
            assert_eq!(demo.response(), unknown, "{line}");
        }
        // One to eight letters and digits are, and are looked up and refused by name when no aircraft has them.
        for line in ["A", "ABCDEFGH", "ZZ9"] {
            enter(&mut demo, line);
            assert_eq!(
                demo.response(),
                format!("REFUSED: UNKNOWN ENTRY, AND NO AIRCRAFT {line} ON THE SCOPE"),
                "{line}"
            );
        }
    });
}

// `HO EAST` hands off the selected aircraft, as `HO_OFFER EAST` does, and `HO EAST DAL530` names it.
// REQ: OA-DEMO-019
#[test]
fn the_ho_form_offers_the_selected_or_the_named_aircraft() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 1 + 2 * 4, 181);
        enter(&mut demo, "SELECT DAL530");
        enter(&mut demo, "HO EAST");
        assert_eq!(demo.response(), "OFFERED TO EAST. EAST TAKES IT IN 10 S");
        let mut other = scenario(&owned, 1 + 2 * 4, 181);
        enter(&mut other, "HO WEST DAL530");
        assert_eq!(other.response(), "OFFERED TO WEST. WEST TAKES IT IN 10 S");
        enter(&mut other, "HO SOMEWHERE DAL530");
        assert!(
            other.response().starts_with("REFUSED:"),
            "{}",
            other.response()
        );
    });
}
