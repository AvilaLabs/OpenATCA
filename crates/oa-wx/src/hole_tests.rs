//! A place without data never looks like clear air (OA-WX-018): asked of every hole wider than the
//! stated size, wherever it lies among the blocks and whatever block size the view forces.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::layer::{Config, Layer, Window};
use crate::levels::{Mode, NO_COVERAGE_LEVEL};
use crate::mrms::{Mosaic, Sample};
use crate::testenc::{message, Spec, SMALL_VALID_S};
use crate::{build, decode, decode_gz, WeatherFeed, MAX_CELLS_LIMIT, MAX_FACTOR};
use std::collections::BTreeSet;

/// The least square hole, source points on a side, that is seen wherever it lies. A strip of 4
/// points (2.4 NM from north to south) or a round gap of [`ROUND`] may be hidden.
const HOLE: usize = 5;

/// The points of the largest round gap that may be hidden: 6 by 6 without the corners.
const ROUND: usize = 32;

/// How many points of any rectangle of a grid are marked, from sums over it.
struct Sums {
    wide: usize,
    sums: Vec<u32>,
}

impl Sums {
    fn new(ni: usize, nj: usize, marked: impl Fn(usize, usize) -> bool) -> Sums {
        let wide = ni + 1;
        let mut sums = vec![0u32; wide * (nj + 1)];
        for row in 0..nj {
            let mut line = 0;
            for col in 0..ni {
                line += u32::from(marked(col, row));
                let at = (row + 1) * wide + col + 1;
                sums[at] = sums[at - wide] + line;
            }
        }
        Sums { wide, sums }
    }

    /// The marked points of the square of `side` points from `col`, `row`.
    fn square(&self, col: usize, row: usize, side: usize) -> u32 {
        let at = |c: usize, r: usize| self.sums[r * self.wide + c];
        at(col + side, row + side) + at(col, row) - at(col, row + side) - at(col + side, row)
    }
}

fn missing(m: &Mosaic) -> Sums {
    Sums::new(m.grid.ni as usize, m.grid.nj as usize, |c, r| {
        m.sample(c as u32, r as u32) == Some(Sample::NoCoverage)
    })
}

/// The half-open ranges of the columns and of the rows whose points lie in an area of the earth.
fn span(m: &Mosaic, w: &Window) -> ((usize, usize), (usize, usize)) {
    let g = &m.grid;
    let (ni, nj) = (g.ni as usize, g.nj as usize);
    let (di, dj) = (i64::from(g.di_e7), i64::from(g.dj_e7));
    let clip = |v: i64, most: usize| usize::try_from(v.max(0)).unwrap().min(most);
    let cols = |west: i32, east: i32| {
        let from = |lon: i32| i64::from(lon) - i64::from(g.lo1_e7);
        let first = (from(west) + di - 1).div_euclid(di);
        (clip(first, ni), clip(from(east).div_euclid(di) + 1, ni))
    };
    let rows = |south: i32, north: i32| {
        let from = |lat: i32| i64::from(g.la1_e7) - i64::from(lat);
        let first = (from(north) + dj - 1).div_euclid(dj);
        (clip(first, nj), clip(from(south).div_euclid(dj) + 1, nj))
    };
    (cols(w.west_e7, w.east_e7), rows(w.south_e7, w.north_e7))
}

/// The points under a rectangle of `l`.
fn under(m: &Mosaic, l: &Layer) -> Sums {
    let (ni, nj) = (m.grid.ni as usize, m.grid.nj as usize);
    let mut under = vec![false; ni * nj];
    for c in &l.cells {
        let (x, y) = span(
            m,
            &Window {
                south_e7: c.south_e7,
                west_e7: c.west_e7,
                north_e7: c.north_e7,
                east_e7: c.east_e7,
            },
        );
        for row in y.0..y.1 {
            under[row * ni + x.0..row * ni + x.1.max(x.0)].fill(true);
        }
    }
    Sums::new(ni, nj, |c, r| under[r * ni + c])
}

/// The squares of [`HOLE`] points with no value, wholly in the window, of which no point is under a
/// rectangle of `l`: how many, and the first.
fn unseen(m: &Mosaic, holes: &Sums, w: &Window, l: &Layer) -> (usize, Option<(usize, usize)>) {
    let under = under(m, l);
    let (x, y) = span(m, w);
    let (mut count, mut first) = (0, None);
    for row in y.0..(y.1 + 1).saturating_sub(HOLE) {
        for col in x.0..(x.1 + 1).saturating_sub(HOLE) {
            let hole = holes.square(col, row, HOLE) as usize == HOLE * HOLE;
            if hole && under.square(col, row, HOLE) == 0 {
                count += 1;
                first = first.or(Some((col, row)));
            }
        }
    }
    (count, first)
}

/// The window of the points from `c0`, `r0` to `c1`, `r1`, the last ones included.
fn points(m: &Mosaic, (c0, r0): (u32, u32), (c1, r1): (u32, u32)) -> Window {
    let lon = |c| i32::try_from(m.grid.lon_e7(c)).unwrap();
    let lat = |r| i32::try_from(m.grid.lat_e7(r)).unwrap();
    Window {
        south_e7: lat(r1),
        west_e7: lon(c0),
        north_e7: lat(r0),
        east_e7: lon(c1),
    }
}

/// The layer over `w` with a budget of `cells`; `None` when no picture speaks for the view, which
/// is then marked all over.
fn layer(m: &Mosaic, mode: Mode, w: Window, cells: usize) -> Option<Layer> {
    let mut cfg = Config::new(mode, w);
    cfg.max_cells = cells;
    build(Some(m), &cfg, m.valid_s).ok()
}

// REQ: OA-WX-018
#[test]
fn a_hole_past_the_stated_size_is_seen_at_every_place_and_every_block_size() {
    // Derivation: 4,096 holes of 5 by 5 points, 33 points apart each way: 33 is prime to 64, so
    // their corners fall on every one of the 64 by 64 places a 64-point block has. The budgets, and
    // a corner of echoes in squares of 4 and of 8 points, force every block size from 4 to 64. Every
    // hole has a rectangle over some point of it.
    // Break: judge a larger block by the count of its points with no value.
    const SIDE: u32 = 33 * 64 + 7;
    let mut sizes = BTreeSet::new();
    let mut wrong = Vec::new();
    for echoes in [false, true] {
        let m = decode(&message(&Spec::small(SIDE, SIDE), &|c, r| {
            if echoes && c < 512 && r < 256 {
                let square = if c < 256 { 4 } else { 8 };
                let odd = (c / square + r / square) % 2 == 1;
                Some(if odd { 450 } else { 300 })
            } else if c % 33 < 5 && r % 33 < 5 {
                None
            } else {
                Some(-990)
            }
        }))
        .unwrap();
        let holes = missing(&m);
        let w = points(&m, (0, 0), (SIDE - 1, SIDE - 1));
        for cells in [MAX_CELLS_LIMIT, 5_000, 4_500, 4_400, 2_048, 1_000] {
            let Some(l) = layer(&m, Mode::Terminal, w, cells) else {
                continue;
            };
            sizes.insert(l.factor);
            let (count, first) = unseen(&m, &holes, &w, &l);
            if count > 0 {
                let factor = l.factor;
                wrong.push(format!(
                    "echoes {echoes}, room {cells}, block {factor}: {count} holes unseen, first \
                     {first:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    for size in [4, 8, 16, 32, 64] {
        assert!(sizes.contains(&size), "{size}: {sizes:?}");
    }
}

// REQ: OA-WX-018
#[test]
fn the_largest_round_gap_that_can_be_blank_is_32_points() {
    // Derivation: a gap is blank when no 4-point block has more than 8 of its 16 points in it. From
    // each of 33 by 33 centres over half a block each way, a sixteenth of a point apart (the rest is
    // its mirror image), a circle on the ground grows until a block has 9: the points nearer are the
    // largest round gap about that centre that is blank. A degree of longitude is shorter by the
    // cosine of the latitude, so the circle takes more columns than rows. From 20 to 55 degrees,
    // the rows of the product, the largest has 32 points; its circle, of 0.6 NM a point, is 3.99 NM
    // across at 20 degrees and 3.02 at 55. On a grid of squares it is 6 by 6 without the corners.
    // Break: none in the code; the figures are those the requirement states.
    let round = |squash: f64| -> (usize, f64) {
        let (mut most, mut widest) = (0, 0.0_f64);
        for at in 0..33 * 33 {
            let centre = (
                f64::from(at % 33) / 16.0 - 0.5,
                f64::from(at / 33) / 16.0 - 0.5,
            );
            let mut near: Vec<(f64, (i32, i32))> = (0..40 * 24)
                .map(|n: i32| (n % 40 - 18, n / 40 - 10))
                .map(|(c, r)| {
                    let x = (f64::from(c) - centre.0) * squash;
                    let y = f64::from(r) - centre.1;
                    (x * x + y * y, (c.div_euclid(4), r.div_euclid(4)))
                })
                .collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut held = std::collections::BTreeMap::new();
            let full = near.iter().find(|(_, block)| {
                let n = held.entry(*block).or_insert(0);
                *n += 1;
                *n > 8
            });
            let reach = full.unwrap().0;
            most = most.max(near.iter().filter(|p| p.0 < reach - 1e-9).count());
            widest = widest.max(reach);
        }
        (most, 2.0 * 0.6 * widest.sqrt())
    };
    for lat in (20..=55).step_by(5) {
        let (most, across) = round(oa_math::cos(f64::from(lat).to_radians()));
        assert_eq!(most, ROUND, "{lat}");
        assert!((3.0..4.0).contains(&across), "{lat}: {across}");
        if lat == 20 {
            assert!(across > 3.99, "{across}");
        }
    }
    let (most, across) = round(1.0);
    assert!(most == ROUND && (across - 4.243).abs() < 0.001, "{across}");
}

// REQ: OA-WX-018
#[test]
fn a_round_gap_of_32_points_is_blank_at_the_one_place_in_16_and_marked_with_a_point_more() {
    // Derivation: gaps of 6 by 6 points without the corners, 33 points apart each way, so 256 at each
    // of the 16 places a block has. One place has three rows and three columns on either side of a
    // corner of four blocks, 8 points in each: blank. At every other a block has at least 11, and is
    // marked. The gaps at that place alone are blank at every block size, forced by a corner of
    // echoes; with one corner filled each is marked.
    // Break: `>=` where a block row is closed, or judge a block by any missing point.
    const SIDE: u32 = 33 * 64 + 7;
    let gap = |c: u32, r: u32| c < 6 && r < 6 && !([0, 5].contains(&c) && [0, 5].contains(&r));
    let m = decode(&message(&Spec::small(SIDE, SIDE), &|c, r| {
        (!gap(c % 33, r % 33)).then_some(-990)
    }))
    .unwrap();
    let w = points(&m, (0, 0), (SIDE - 1, SIDE - 1));
    let l = layer(&m, Mode::Terminal, w, MAX_CELLS_LIMIT).unwrap();
    assert_eq!(l.factor, 4);
    let marked = under(&m, &l);
    for n in 0..64 * 64_usize {
        let (col, row) = (n % 64 * 33, n / 64 * 33);
        let blank = col % 4 == 1 && row % 4 == 1;
        let marks = marked.square(col, row, 6);
        assert_eq!(marks == 0, blank, "the gap at {col}, {row}");
    }

    for corner in [false, true] {
        let mut sizes = BTreeSet::new();
        let m = decode(&message(&Spec::small(1_024, 1_024), &|c, r| {
            if c < 256 && r < 256 {
                let square = if c < 128 { 4 } else { 8 };
                return Some(if (c / square + r / square) % 2 == 1 {
                    450
                } else {
                    300
                });
            }
            let at = (c.wrapping_sub(1) % 68, r.wrapping_sub(1) % 68);
            (!(gap(at.0, at.1) || corner && at == (0, 0))).then_some(-990)
        }))
        .unwrap();
        let w = points(&m, (0, 0), (1_023, 1_023));
        for cells in [5_000, 2_500, 1_000, 500, 400, 260, 230, 200, 100, 30] {
            let Some(l) = layer(&m, Mode::Terminal, w, cells) else {
                continue;
            };
            sizes.insert(l.factor);
            let none = l.cells.iter().any(|c| c.level == NO_COVERAGE_LEVEL);
            assert_eq!(
                none, corner,
                "corner {corner}, room {cells}, block {}",
                l.factor
            );
        }
        assert!(sizes.contains(&4) && sizes.len() >= 3, "{sizes:?}");
    }
}

// REQ: OA-WX-018
#[test]
fn a_hole_centred_on_a_line_or_a_corner_between_blocks_is_seen() {
    // Derivation: a grid of no echo with one hole of 62 points (37 NM) about the line between two
    // 64-point blocks from top to bottom, one about a line from side to side, and one about a corner
    // of four. Each block has less than half its points in the hole. A corner of 128
    // echoes in squares of 8 points needs more than the 19 rectangles there is room for until the
    // blocks are 64 points.
    // Break: judge a larger block by the count of its points with no value.
    let middle = |v: u32| (225..287).contains(&v);
    let shapes: [&dyn Fn(u32, u32) -> bool; 3] = [&|c, _| middle(c), &|_, r| middle(r), &|c, r| {
        middle(c) && middle(r)
    }];
    for (n, hole) in shapes.iter().enumerate() {
        let m = decode(&message(&Spec::small(512, 512), &|c, r| {
            if c >= 384 && r >= 384 {
                Some(if (c / 8 + r / 8) % 2 == 1 { 300 } else { -990 })
            } else {
                (!hole(c, r)).then_some(-990)
            }
        }))
        .unwrap();
        let w = points(&m, (0, 0), (511, 511));
        let l = layer(&m, Mode::Terminal, w, 19).unwrap();
        assert!(l.factor >= 64, "{}", l.factor);
        let (count, first) = unseen(&m, &missing(&m), &w, &l);
        assert_eq!(count, 0, "shape {n}: first {first:?}");
    }
}

// REQ: OA-WX-018, OA-WX-011
#[test]
fn no_hole_past_the_stated_size_is_unseen_in_pictures_drawn_at_random() {
    // Derivation: 120 grids of 320 by 320 points from a fixed seed: holes of 1 to 70 points a side,
    // half of them about a multiple of 32, over no echo with echoes strewn on it, seen through a
    // window from any point to any other with room for many rectangles or few.
    // Break: leave a no-coverage rectangle out for want of room.
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = |most: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        u32::try_from((seed >> 16) % u64::from(most)).unwrap()
    };
    let mut wrong = Vec::new();
    let mut shown = 0;
    for case in 0..120 {
        let holes: Vec<(u32, u32, u32, u32)> = (0..=next(6))
            .map(|_| {
                let side = (1 + next(70), 1 + next(70));
                let mut place = |side: u32| {
                    let about = if next(2) == 0 {
                        32 * next(11)
                    } else {
                        next(320)
                    };
                    about.saturating_sub(side / 2)
                };
                (place(side.0), place(side.1), side.0, side.1)
            })
            .collect();
        let (echo_every, echo) = (3 + next(4_000), [200, 300, 480, 600][next(4) as usize]);
        let m = decode(&message(&Spec::small(320, 320), &|c, r| {
            let inside = |&(x, y, w, h): &(u32, u32, u32, u32)| {
                (x..x + w).contains(&c) && (y..y + h).contains(&r)
            };
            if holes.iter().any(inside) {
                None
            } else if (r * 320 + c).wrapping_mul(2_654_435_761) % echo_every == 0 {
                Some(echo)
            } else {
                Some(-990)
            }
        }))
        .unwrap();
        let from = (next(200), next(200));
        let to = (from.0 + 6 + next(100), from.1 + 6 + next(100));
        let w = points(&m, from, to);
        let mode = [Mode::Terminal, Mode::EnRoute][next(2) as usize];
        let cells = [MAX_CELLS_LIMIT, 200, 40, 9, 3, 1][next(6) as usize];
        let Some(l) = layer(&m, mode, w, cells) else {
            continue;
        };
        shown += 1;
        let (count, first) = unseen(&m, &missing(&m), &w, &l);
        if count > 0 {
            wrong.push(format!(
                "case {case}, {mode:?}, room {cells}, block {}: {count} unseen, first {first:?}",
                l.factor
            ));
        }
    }
    assert!(wrong.is_empty(), "{} cases: {wrong:#?}", wrong.len());
    assert!(shown > 100, "{shown}");
}

// REQ: OA-WX-018
#[test]
fn no_hole_of_the_real_file_past_the_stated_size_is_unseen() {
    // Derivation: NOAA's file over its whole grid and over two scopes' windows, at both modes, each
    // from four places a point apart.
    // Break: judge a larger block by the count of its points with no value.
    const SAMPLE: &[u8] = include_bytes!(
        "../../../testdata/noaa-mrms/MRMS_MergedReflectivityQCComposite_00.50_20261220-235842.grib2.gz"
    );
    let m = decode_gz(SAMPLE).unwrap();
    assert_eq!(m.valid_s, SMALL_VALID_S);
    let holes = missing(&m);
    let mut wrong = Vec::new();
    for (from, to) in [
        ((0, 0), (6_990, 3_490)),
        ((300, 400), (1_900, 1_900)),
        ((3_000, 2_000), (4_500, 3_100)),
    ] {
        for mode in [Mode::EnRoute, Mode::Terminal] {
            for shift in 0..4 {
                let w = points(
                    &m,
                    (from.0 + shift, from.1 + shift),
                    (to.0 + shift, to.1 + shift),
                );
                let l = layer(&m, mode, w, Config::new(mode, w).max_cells).unwrap();
                let (count, first) = unseen(&m, &holes, &w, &l);
                if count > 0 {
                    wrong.push(format!(
                        "{from:?} by {shift}, {mode:?}, block {}: {count} unseen, first {first:?}",
                        l.factor
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A grid of 48 by 48 squares of 64 points, by turns one echo and one hole of 5 by 5 points: up to
/// blocks of 64 points it is 2,304 rectangles, none of which can be joined with its neighbour.
fn scattered() -> Mosaic {
    decode(&message(&Spec::small(3_072, 3_072), &|c, r| {
        let echo = (c / 64 + r / 64) % 2 == 0;
        match (c % 64, r % 64) {
            (30, 30) if echo => Some(300),
            (30..=34, 30..=34) if !echo => None,
            _ => Some(-990),
        }
    }))
    .unwrap()
}

// REQ: OA-WX-011, OA-WX-018
#[test]
fn a_scattered_sheet_past_the_room_at_64_points_goes_on_doubling_with_every_hole_in_it() {
    // Derivation: 2,304 rectangles at every block size to 64 points, 1,152 of them of no coverage, and
    // room for the terminal scope's 2,048. At 128 points every block holds an echo: 24 by 24 of them,
    // and each hole is under one. With room for 2,304 the blocks stay at 4 points.
    // Break: stop at 64 points and leave out what does not fit.
    let m = scattered();
    let w = points(&m, (0, 0), (3_071, 3_071));
    let holes = missing(&m);
    let l = layer(&m, Mode::Terminal, w, 2_048).unwrap();
    assert_eq!((l.factor, l.cells.len()), (128, 576));
    assert_eq!(unseen(&m, &holes, &w, &l), (0, None));
    let l = layer(&m, Mode::Terminal, w, 2_304).unwrap();
    assert_eq!((l.factor, l.cells.len()), (4, 2_304));
    let none = l.cells.iter().filter(|c| c.level == NO_COVERAGE_LEVEL);
    assert_eq!(none.count(), 1_152);
    assert_eq!(unseen(&m, &holes, &w, &l), (0, None));
}

// REQ: OA-WX-011, OA-WX-018
#[test]
fn when_no_block_size_fits_no_picture_speaks_for_any_part_of_the_view() {
    // Derivation: the same sheet is 12 by 12 blocks of an echo at the largest block size, 144
    // rectangles, and room for 143: the layer has no rectangle and no area it speaks for, which a
    // display marks all over, and the words say so with the age. The file is held: with room in a
    // smaller view it is drawn.
    // Break: send the 143 and leave one out.
    let m = scattered();
    let w = points(&m, (0, 0), (3_071, 3_071));
    let mut cfg = Config::new(Mode::Terminal, w);
    cfg.max_cells = 144;
    assert_eq!(build(Some(&m), &cfg, m.valid_s).unwrap().factor, MAX_FACTOR);
    cfg.max_cells = 143;
    let mut feed = WeatherFeed::new(cfg);
    let small = points(&m, (0, 0), (63, 63));
    let valid_s = m.valid_s;
    feed.offer_mosaic(m);
    let l = feed.layer(valid_s + 60);
    assert!(l.cells.is_empty() && l.extent.is_none());
    assert_eq!(l.text, "WX NOT SHOWN AT THIS VIEW, 1 MIN OLD");
    assert_eq!((feed.accepted(), feed.refused()), (1, 0));
    feed.set_view(small, None);
    assert_eq!(feed.layer(valid_s + 61).cells.len(), 1);
}
