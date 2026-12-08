//! The exact geometry of picking and marking in the browser demo (OA-DSP-160): how far from a symbol a click still takes it,
//! the order of two aircraft under one pixel, the pixels the marks are drawn on, and where the symbols are.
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
/// DAL530 and UAL1305, the conflict scenario's pair, both owned by LOW SE.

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

const SIDE: i32 = 960;
const RADIUS: i32 = 12;

fn centre(b: [i32; 4]) -> (i32, i32) {
    ((b[0] + b[2]) / 2, (b[1] + b[3]) / 2)
}

/// The pixels of a frame that differ between two renders, as the box that holds them: `[x0, y0, x1, y1]` inclusive.
fn changed_box(a: &[u8], b: &[u8]) -> Option<[i32; 4]> {
    assert_eq!(a.len(), (SIDE * SIDE * 4) as usize);
    assert_eq!(b.len(), a.len());
    let mut found: Option<[i32; 4]> = None;
    for (n, (p, q)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
        if p != q {
            let (x, y) = ((n as i32) % SIDE, (n as i32) / SIDE);
            found = Some(match found {
                None => [x, y, x, y],
                Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
            });
        }
    }
    found
}

// A click takes an aircraft whose symbol is within the pick radius, round and not square: twelve pixels along an axis,
// not thirteen, and not at the corner of the square.
// REQ: OA-DSP-160
#[test]
fn the_pick_radius_is_twelve_pixels_and_round() {
    with_room(|| {
        let owned = Owned::new();
        let demo = scenario(&owned, 4, 600);
        let marks = demo.aircraft_marks();
        let mut tried = 0;
        for &(address, (sx, sy), block) in &marks {
            let spots = [
                (sx + RADIUS, sy, true),
                (sx - RADIUS, sy, true),
                (sx, sy + RADIUS, true),
                (sx, sy - RADIUS, true),
                (sx + 8, sy + 8, true),
                (sx - 8, sy - 8, true),
                (sx + RADIUS + 1, sy, false),
                (sx - RADIUS - 1, sy, false),
                (sx, sy + RADIUS + 1, false),
                (sx, sy - RADIUS - 1, false),
                (sx + 9, sy + 9, false),
                (sx - 9, sy - 9, false),
                (sx + RADIUS, sy + RADIUS, false),
                (sx - RADIUS, sy + RADIUS, false),
            ];
            // Alone: on the frame, no other aircraft under any of the spots, and none under its own block.
            let in_block = |x: i32, y: i32| {
                block.is_some_and(|b| {
                    (b[0] - 1..b[2] + 1).contains(&x) && (b[1] - 1..b[3] + 1).contains(&y)
                })
            };
            let alone = spots.iter().all(|&(x, y, _)| {
                (0..SIDE).contains(&x)
                    && (0..SIDE).contains(&y)
                    && !in_block(x, y)
                    && demo.aircraft_under(x, y).iter().all(|&a| a == address)
            });
            if !alone {
                continue;
            }
            for (x, y, inside) in spots {
                assert_eq!(
                    demo.aircraft_under(x, y).contains(&address),
                    inside,
                    "{address:06X} at ({x}, {y}) from ({sx}, {sy})"
                );
            }
            // The symbol itself names its aircraft first.
            assert_eq!(demo.aircraft_under(sx, sy).first(), Some(&address));
            tried += 1;
        }
        assert!(tried >= 8, "{tried}");
    });
}

// Wherever two or more aircraft are under a pixel, they come nearest first: the distance to the middle of the symbol,
// or of the block, whichever was hit and is nearer.
// REQ: OA-DSP-160
#[test]
fn aircraft_under_a_pixel_come_nearest_first_by_the_middle_of_what_was_hit() {
    with_room(|| {
        let owned = Owned::new();
        let mut shared = 0;
        for (code, seconds) in [(4_u32, 600_usize), (8, 900), (12, 1_500)] {
            let demo = scenario(&owned, code, seconds);
            let marks = demo.aircraft_marks();
            for y in (100..SIDE).step_by(3) {
                for x in (0..SIDE).step_by(3) {
                    let d2 = |p: (i32, i32)| i64::from(p.0 - x).pow(2) + i64::from(p.1 - y).pow(2);
                    let mut want: Vec<(i64, u32)> = Vec::new();
                    for &(address, s, b) in &marks {
                        let mut best = None;
                        if (s.0 - x).abs() <= RADIUS
                            && (s.1 - y).abs() <= RADIUS
                            && d2(s) <= i64::from(RADIUS * RADIUS)
                        {
                            best = Some(d2(s));
                        }
                        if let Some(b) =
                            b.filter(|b| (b[0]..b[2]).contains(&x) && (b[1]..b[3]).contains(&y))
                        {
                            let d = d2(centre(b));
                            best = Some(best.map_or(d, |o: i64| o.min(d)));
                        }
                        if let Some(d) = best {
                            want.push((d, address));
                        }
                    }
                    want.sort_unstable();
                    let got = demo.aircraft_under(x, y);
                    assert_eq!(
                        got,
                        want.iter().map(|w| w.1).collect::<Vec<_>>(),
                        "({x}, {y})"
                    );
                    if got.len() >= 2 {
                        shared += 1;
                    }
                }
            }
        }
        assert!(shared > 100, "{shared}");
    });
}

// A second click within two pixels of the first is the same spot and takes the next aircraft; three pixels away is
// another spot, and takes the nearest again.
// REQ: OA-DSP-160
#[test]
fn a_click_two_pixels_away_is_the_same_spot_and_three_pixels_away_is_not() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let mut done = false;
        'scan: for y in (110..SIDE - 4).step_by(2) {
            for x in (4..SIDE - 8).step_by(2) {
                let here = demo.aircraft_under(x, y);
                // The same pair, in the same order, at 2 px along x, at 2 px along y and at 3 px along x.
                if here.len() == 2
                    && demo.aircraft_under(x + 2, y) == here
                    && demo.aircraft_under(x, y + 2) == here
                    && demo.aircraft_under(x + 3, y) == here
                    && demo.aircraft_under(x, y + 3) == here
                    && demo.aircraft_under(x + 2, y + 2) == here
                    && demo.aircraft_under(x + 2, y + 3) == here
                    && demo.aircraft_under(x + 3, y + 2) == here
                {
                    let (a, b) = (here[0], here[1]);
                    // Away from where the last click was.
                    demo.click(0, 0).unwrap();
                    demo.click(x, y).unwrap();
                    assert_eq!(demo.selected(), Some(a));
                    demo.click(x + 2, y).unwrap();
                    assert_eq!(demo.selected(), Some(b), "2 px along x");
                    demo.click(0, 0).unwrap();
                    demo.click(x, y).unwrap();
                    assert_eq!(demo.selected(), Some(a));
                    demo.click(x, y + 2).unwrap();
                    assert_eq!(demo.selected(), Some(b), "2 px along y");
                    demo.click(0, 0).unwrap();
                    demo.click(x, y).unwrap();
                    demo.click(x + 2, y + 2).unwrap();
                    assert_eq!(demo.selected(), Some(b), "2 px along both");
                    for (dx, dy) in [(2, 3), (3, 2)] {
                        demo.click(0, 0).unwrap();
                        demo.click(x, y).unwrap();
                        demo.click(x + dx, y + dy).unwrap();
                        assert_eq!(demo.selected(), Some(a), "({dx}, {dy}) away");
                    }
                    demo.click(0, 0).unwrap();
                    demo.click(x, y).unwrap();
                    demo.click(x + 3, y).unwrap();
                    assert_eq!(demo.selected(), Some(a), "3 px along x");
                    demo.click(0, 0).unwrap();
                    demo.click(x, y).unwrap();
                    demo.click(x, y + 3).unwrap();
                    assert_eq!(demo.selected(), Some(a), "3 px along y");
                    done = true;
                    break 'scan;
                }
            }
        }
        assert!(
            done,
            "a pair of aircraft that stay together over a few pixels"
        );
    });
}

// The symbols are where the frame draws the aircraft: inside the frame, and with drawing about them.
// REQ: OA-DSP-160
#[test]
fn the_symbols_of_the_marks_are_on_the_frame_where_the_aircraft_are_drawn() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 300);
        let marks = demo.aircraft_marks();
        let frame = demo.render().unwrap().to_vec();
        let mut checked = 0;
        for &(_, (sx, sy), _) in &marks {
            assert!(
                (0..SIDE).contains(&sx) && (0..SIDE).contains(&sy),
                "({sx}, {sy})"
            );
            // Something is drawn within the symbol's own box, and the box is inside the frame.
            let lit = |x: i32, y: i32| {
                let at = ((y * SIDE + x) * 4) as usize;
                frame[at..at + 3].iter().any(|&c| c > 40)
            };
            if (6..SIDE - 6).contains(&sx) && (6..SIDE - 6).contains(&sy) {
                assert!(
                    (-6..=6).any(|d| lit(sx + d, sy) || lit(sx, sy + d)),
                    "({sx}, {sy})"
                );
                checked += 1;
            }
        }
        assert!(checked > 20, "{checked}");
    });
}

// The mark about a hovered aircraft is a box of 11 px about its symbol and the block's box widened by two across and one
// down, and nothing else on the frame changes; the selected aircraft's is drawn on the same pixels, brighter.
// REQ: OA-DSP-160
#[test]
fn the_hover_box_is_drawn_exactly_about_the_symbol_and_the_block() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let marks = demo.aircraft_marks();
        let plain = demo.render().unwrap().to_vec();
        let mut checked = 0;
        for &(address, (sx, sy), block) in marks.iter().filter(|m| m.2.is_some()).take(12) {
            let Some(b) = block else { continue };
            // Hovering where only this aircraft is, so that no other mark is drawn.
            demo.hover(sx, sy);
            if demo.aircraft_under(sx, sy).first() != Some(&address) {
                continue;
            }
            let over = demo.render().unwrap().to_vec();
            let got = changed_box(&plain, &over).expect("the hover mark is drawn");
            let want = [
                (sx - 11).min(b[0] - 2),
                (sy - 11).min(b[1] - 1),
                (sx + 11).max(b[2] + 2),
                (sy + 11).max(b[3] + 1),
            ];
            assert_eq!(got, want, "{address:06X}");
            // The box about the symbol alone is 23 pixels across and the lines are on its edges.
            // A pixel of the frame the hover changed. An edge is lit when any pixel of it is: another line may
            // already have drawn the colour at one place.
            let lit = |x: i32, y: i32| {
                let at = ((y * SIDE + x) * 4) as usize;
                over[at..at + 3] != plain[at..at + 3]
            };
            let down = |x: i32, y0: i32, y1: i32| (y0..=y1).any(|y| lit(x, y));
            let across = |y: i32, x0: i32, x1: i32| (x0..=x1).any(|x| lit(x, y));
            assert!(
                down(sx - 11, sy - 8, sy + 8) && down(sx + 11, sy - 8, sy + 8),
                "{address:06X} sides"
            );
            assert!(
                across(sy - 11, sx - 8, sx + 8) && across(sy + 11, sx - 8, sx + 8),
                "{address:06X} top and bottom"
            );
            assert!(!down(sx - 12, sy - 8, sy + 8) || (b[0] - 2..=b[2] + 2).contains(&(sx - 12)));
            // The block's box is on its edges, two out across and one out down.
            let (my0, my1) = (b[1], b[3]);
            let (mx0, mx1) = (b[0], b[2]);
            assert!(
                down(mx0 - 2, my0, my1) && down(mx1 + 2, my0, my1),
                "{address:06X} block sides"
            );
            assert!(
                across(my0 - 1, mx0, mx1) && across(my1 + 1, mx0, mx1),
                "{address:06X} block ends"
            );
            demo.hover(-1, -1);
            checked += 1;
        }
        assert!(checked >= 4, "{checked}");
    });
}

// With one aircraft selected and the pointer over another, both are marked and the hovered one dimmer; over the selected
// one there is one mark.
// REQ: OA-DSP-160
#[test]
fn the_hover_is_marked_dimmer_than_the_selection_and_not_twice_on_the_selected() {
    with_room(|| {
        let owned = Owned::new();
        let mut demo = scenario(&owned, 4, 600);
        let marks = demo.aircraft_marks();
        let (a, b) = {
            let pick: Vec<_> = marks.iter().filter(|m| m.2.is_some()).take(2).collect();
            (*pick[0], *pick[1])
        };
        demo.click(a.1 .0, a.1 .1).unwrap();
        assert_eq!(demo.selected(), Some(a.0));
        let selected_only = demo.render().unwrap().to_vec();
        demo.hover(a.1 .0, a.1 .1);
        assert_eq!(
            demo.render().unwrap().to_vec(),
            selected_only,
            "hover over the selected adds nothing"
        );
        demo.hover(b.1 .0, b.1 .1);
        let both = demo.render().unwrap().to_vec();
        assert_ne!(both, selected_only);
        // The box about b's symbol is on the frame, dimmer than the selection's about a's.
        let at = |frame: &[u8], p: (i32, i32)| {
            let i = ((p.1 * SIDE + p.0) * 4) as usize;
            [frame[i], frame[i + 1], frame[i + 2]]
        };
        let lum = |c: [u8; 3]| u32::from(c[0]) + u32::from(c[1]) + u32::from(c[2]);
        let a_edge = (a.1 .0 + 11, a.1 .1);
        let b_edge = (b.1 .0 + 11, b.1 .1);
        assert!(
            lum(at(&both, a_edge)) > lum(at(&both, b_edge)),
            "{:?} {:?}",
            at(&both, a_edge),
            at(&both, b_edge)
        );
        assert_ne!(at(&both, b_edge), at(&selected_only, b_edge));
    });
}
