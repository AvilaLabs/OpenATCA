//! The range prefilters change nothing but the time: over seeded inputs, the filtered and the
//! unfiltered paths give the same report and the same findings in the same order.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_sector_check::{Finding, Point};

struct Rng(u64);

impl Rng {
    fn step(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.step() >> 33).unwrap() % n
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + i32::try_from(self.below(usize::try_from(hi - lo + 1).unwrap())).unwrap()
    }
}

/// A random rectangle or triangle on a small grid; some are degenerate on purpose.
fn shape(rng: &mut Rng) -> Vec<Point> {
    if rng.below(3) == 0 {
        (0..3)
            .map(|_| pt(rng.range(0, 12), rng.range(0, 12)))
            .collect()
    } else {
        let (x0, y0) = (rng.range(0, 10), rng.range(0, 10));
        rect(x0, y0, x0 + rng.range(1, 6), y0 + rng.range(1, 6))
    }
}

/// Either a messy pile of shapes in a few layers, or a tiling of two columns cut at different
/// heights (T-junctions) with a vertex moved a unit in one case out of three.
fn random_case(rng: &mut Rng) -> Case {
    if rng.below(2) == 0 {
        let sectors = (0..1 + rng.below(6))
            .map(|k| {
                let vols = (0..1 + rng.below(2))
                    .map(|_| {
                        let floor = [0, 100][rng.below(2)];
                        let ceiling = [100, 200][rng.below(2)];
                        (shape(rng), floor, ceiling)
                    })
                    .collect();
                (u32::try_from(k).unwrap(), vols)
            })
            .collect();
        return Case {
            boundary: (rect(0, 0, rng.range(6, 12), rng.range(6, 12)), 0, 200),
            sectors,
        };
    }
    let (w, h) = (rng.range(6, 12), rng.range(6, 12));
    let c = rng.range(2, w - 2);
    let (cl, cr) = (rng.range(2, h - 2), rng.range(2, h - 2));
    let mut rings = vec![
        rect(0, 0, c, cl),
        rect(0, cl, c, h),
        rect(c, 0, w, cr),
        rect(c, cr, w, h),
    ];
    if rng.below(3) == 0 {
        let k = rng.below(4);
        let v = rng.below(4);
        let (dx, dy) = [(1, 0), (-1, 0), (0, 1), (0, -1)][rng.below(4)];
        rings[k][v].lon += dx;
        rings[k][v].lat += dy;
    }
    let sectors = rings
        .into_iter()
        .enumerate()
        .map(|(k, r)| (u32::try_from(k).unwrap(), vec![(r, 0, 200)]))
        .collect();
    Case {
        boundary: (rect(0, 0, w, h), 0, 200),
        sectors,
    }
}

// REQ: OA-ASP-083
#[test]
fn filtered_and_unfiltered_paths_agree_on_seeded_inputs() {
    let (mut crossings, mut unmatched, mut near, mut passes, mut overflowed) = (0, 0, 0, 0, 0);
    for n in 0..6000u64 {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03u64.wrapping_mul(n + 1) | 1);
        for _ in 0..3 {
            rng.step();
        }
        let c = random_case(&mut rng);
        for (dist, room) in [(0, 64), (2, 64), (3, 5)] {
            let fast = c.run_mode(dist, room, false);
            let slow = c.run_mode(dist, room, true);
            assert_eq!(fast, slow, "case {n}, distance {dist}, room {room}");
            if (dist, room) == (2, 64) {
                crossings += fast
                    .1
                    .iter()
                    .filter(|f| matches!(f, Finding::Crossing { .. }))
                    .count();
                unmatched += fast
                    .1
                    .iter()
                    .filter(|f| matches!(f, Finding::UnmatchedEdge { .. }))
                    .count();
                near += fast.0.near_misses;
                passes += usize::from(fast.0.blocking == 0 && fast.0.tiling_checked);
            }
            overflowed += fast.0.overflow;
        }
    }
    // the inputs exercise every kind of finding, the passes and the overflow
    assert!(crossings > 500, "{crossings}");
    assert!(unmatched > 5000, "{unmatched}");
    assert!(near > 500, "{near}");
    assert!(passes > 300, "{passes}");
    assert!(overflowed > 100, "{overflowed}");
}
