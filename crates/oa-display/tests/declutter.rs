//! The leader geometry and the declutter, pinned by value and against a model written here.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::traffic::*;

const ALL: [LeaderDir; 9] = [
    LeaderDir::N,
    LeaderDir::NE,
    LeaderDir::E,
    LeaderDir::SE,
    LeaderDir::S,
    LeaderDir::SW,
    LeaderDir::W,
    LeaderDir::NW,
    LeaderDir::Centred,
];

// The box a block is allowed, `[x0, y0, x1, y1]` in pixels about the symbol, for every direction
// and length 0 to 3: a block 60 by 60 hanging 6 + 8 * length pixels out along the leader (the
// diagonals 181/256 of that), the east one at length 1 where the block always was (14, -30).
// REQ: OA-DSP-040, OA-DSP-105
#[test]
fn the_box_of_a_block_for_every_direction_and_length() {
    #[rustfmt::skip]
    let table: [(LeaderDir, [[i32; 4]; 4]); 9] = [
        (LeaderDir::N,  [[-30, -66, 30, -6], [-30, -74, 30, -14], [-30, -82, 30, -22], [-30, -90, 30, -30]]),
        (LeaderDir::NE, [[4, -64, 64, -4], [9, -69, 69, -9], [15, -75, 75, -15], [21, -81, 81, -21]]),
        (LeaderDir::E,  [[6, -30, 66, 30], [14, -30, 74, 30], [22, -30, 82, 30], [30, -30, 90, 30]]),
        (LeaderDir::SE, [[4, 4, 64, 64], [9, 9, 69, 69], [15, 15, 75, 75], [21, 21, 81, 81]]),
        (LeaderDir::S,  [[-30, 6, 30, 66], [-30, 14, 30, 74], [-30, 22, 30, 82], [-30, 30, 30, 90]]),
        (LeaderDir::SW, [[-64, 4, -4, 64], [-69, 9, -9, 69], [-75, 15, -15, 75], [-81, 21, -21, 81]]),
        (LeaderDir::W,  [[-66, -30, -6, 30], [-74, -30, -14, 30], [-82, -30, -22, 30], [-90, -30, -30, 30]]),
        (LeaderDir::NW, [[-64, -64, -4, -4], [-69, -69, -9, -9], [-75, -75, -15, -15], [-81, -81, -21, -21]]),
        (LeaderDir::Centred, [[-30, -66, 30, -6]; 4]),
    ];
    for (dir, boxes) in table {
        for (len, want) in boxes.iter().enumerate() {
            assert_eq!(block_box(dir, len as u8), *want, "{dir:?} {len}");
        }
    }
    assert_eq!(ALL.len(), table.len());
}

// REQ: OA-DSP-040
#[test]
fn boxes_that_only_touch_do_not_overlap_and_one_pixel_of_overlap_does() {
    let a = [0, 0, 10, 10];
    assert!(boxes_overlap(&a, &a));
    assert!(boxes_overlap(&a, &[9, 0, 20, 10]));
    assert!(boxes_overlap(&a, &[-10, 0, 1, 10]));
    assert!(boxes_overlap(&a, &[0, 9, 10, 20]));
    assert!(boxes_overlap(&a, &[0, -10, 10, 1]));
    assert!(boxes_overlap(&[9, 0, 20, 10], &a));
    // Touching on each side.
    assert!(!boxes_overlap(&a, &[10, 0, 20, 10]));
    assert!(!boxes_overlap(&a, &[-10, 0, 0, 10]));
    assert!(!boxes_overlap(&a, &[0, 10, 10, 20]));
    assert!(!boxes_overlap(&a, &[0, -10, 10, 0]));
    // Overlapping in x but not y, and in y but not x.
    assert!(!boxes_overlap(&a, &[2, 20, 8, 30]));
    assert!(!boxes_overlap(&a, &[20, 2, 30, 8]));
    // Inside, and a cross that overlaps with no corner of either in the other.
    assert!(boxes_overlap(&a, &[3, 3, 5, 5]));
    assert!(boxes_overlap(&[0, 4, 10, 6], &[4, 0, 6, 10]));
}

/// The declutter written out again, plainly: targets in order, a direction for each, the first
/// that covers nothing, else the one that covers least (the first of equals).
fn model(centres: &[(i32, i32, u32)], boxes: &dyn Fn(LeaderDir) -> [i32; 4]) -> Vec<LeaderDir> {
    const PREFERENCE: [LeaderDir; 8] = [
        LeaderDir::E,
        LeaderDir::NE,
        LeaderDir::SE,
        LeaderDir::N,
        LeaderDir::S,
        LeaderDir::W,
        LeaderDir::NW,
        LeaderDir::SW,
    ];
    let overlap =
        |a: [i32; 4], b: [i32; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    let at = |b: [i32; 4], (x, y): (i32, i32)| [b[0] + x, b[1] + y, b[2] + x, b[3] + y];
    let mut placed: Vec<[i32; 4]> = Vec::new();
    let mut chosen = Vec::new();
    for (k, &(cx, cy, _)) in centres.iter().enumerate() {
        let mut best: Option<(usize, LeaderDir)> = None;
        for dir in PREFERENCE {
            let b = at(boxes(dir), (cx, cy));
            let mut n = placed.iter().filter(|&&p| overlap(b, p)).count();
            for (j, &(sx, sy, _)) in centres.iter().enumerate() {
                if j != k && overlap(b, [sx - 10, sy - 10, sx + 10, sy + 10]) {
                    n += 1;
                }
            }
            if best.is_none_or(|(least, _)| n < least) {
                best = Some((n, dir));
            }
            if n == 0 {
                break;
            }
        }
        let dir = best.unwrap().1;
        placed.push(at(boxes(dir), (cx, cy)));
        chosen.push(dir);
    }
    chosen
}

fn run(centres: &[(i32, i32, u32)], style: &TrafficStyle) -> Vec<BlockLeader> {
    let mut scratch = declutter_scratch_new(centres.len());
    let mut out = Vec::new();
    declutter_centres(centres, style, &[], &[], &mut scratch, &mut out);
    out
}

// Two targets at every offset from -90 to 90 pixels in each axis: the declutter picks what the
// plain model picks, so every edge of every box, the symbol clearances and the tie between
// directions that cover equally are right, at each length.
// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn two_targets_get_what_a_plain_model_gives_at_every_offset() {
    for len in 0..=3u8 {
        let style = TrafficStyle {
            leader_len: len,
            ..DEFAULT_STYLE
        };
        let boxes = |dir| block_box(dir, len);
        for dy in -90..=90 {
            for dx in -90..=90 {
                // Addresses in the order of the set, so the output order is the placing order.
                let centres = [(300, 300, 1), (300 + dx, 300 + dy, 2)];
                let got = run(&centres, &style);
                let want = model(&centres, &boxes);
                assert_eq!(got.len(), 2);
                assert_eq!(
                    (got[0].dir, got[1].dir),
                    (want[0], want[1]),
                    "len {len} offset ({dx}, {dy})"
                );
                assert!(got.iter().all(|l| l.len == len));
            }
        }
    }
}

// Three targets in a row, then a cluster: the same model (a third block sees both placed boxes).
// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn a_crowd_gets_what_a_plain_model_gives() {
    let style = DEFAULT_STYLE;
    let boxes = |dir| block_box(dir, style.leader_len);
    let mut seed = 12_345u32;
    let mut next = |m: i32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((seed >> 8) % m as u32) as i32
    };
    for n in 3..=7usize {
        for _ in 0..200 {
            let centres: Vec<(i32, i32, u32)> = (0..n)
                .map(|k| (300 + next(120), 300 + next(120), k as u32 + 1))
                .collect();
            let got: Vec<LeaderDir> = run(&centres, &style).iter().map(|l| l.dir).collect();
            assert_eq!(got, model(&centres, &boxes), "{centres:?}");
        }
    }
}

// A target with no neighbours keeps the first direction, the east, at the style's length.
// REQ: OA-DSP-040, OA-DSP-106
#[test]
fn a_lone_target_takes_the_east() {
    let got = run(&[(10, 10, 7)], &DEFAULT_STYLE);
    assert_eq!(
        got,
        [BlockLeader {
            address: 7,
            dir: LeaderDir::E,
            len: DEFAULT_STYLE.leader_len
        }]
    );
}

// At the 17 px block of a 250 um, 600 mm position the box is 102 by 102, and the declutter picks
// what the plain model picks with those boxes at every offset; with the 10 px boxes the answer
// differs somewhere, so the style's size is what it used.
#[test]
fn at_17_px_the_declutter_uses_the_larger_boxes() {
    let mut differs = false;
    for len in 0..=3u8 {
        let style = TrafficStyle {
            leader_len: len,
            block_px: 17,
            ..DEFAULT_STYLE
        };
        let big = |dir| block_box_px(dir, len, 17);
        let old = |dir| block_box(dir, len);
        for dy in -150..=150 {
            for dx in -150..=150 {
                let centres = [(400, 400, 1), (400 + dx, 400 + dy, 2)];
                let got = run(&centres, &style);
                let want = model(&centres, &big);
                assert_eq!(
                    (got[0].dir, got[1].dir),
                    (want[0], want[1]),
                    "len {len} offset ({dx}, {dy})"
                );
                differs |= want != model(&centres, &old);
            }
        }
    }
    assert!(differs);
}
