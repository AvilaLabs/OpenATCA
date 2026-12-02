//! Every limit at its value (accepted) and one past it (refused, nothing stored).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_sector_check::{
    Owner, Point, Refusal, Verdict, MAX_ALTITUDES, MAX_LIST, MAX_NEAR_MISS, MAX_PIECES,
    MAX_RING_VERTICES, MAX_SECTORS, MAX_VERTICES, MAX_VOLUMES,
};

fn refusal(c: &Case, near: u32, room: usize) -> Option<Refusal> {
    let (r, f) = c.run(near, room);
    match r.verdict {
        Verdict::Unchecked(why) => {
            // a refusal leaves nothing behind and checked nothing
            assert_eq!(
                (r.stored, r.blocking, r.near_misses, r.overflow),
                (0, 0, 0, 0)
            );
            assert!(!r.tiling_checked);
            assert_eq!(f, vec![]);
            Some(why)
        }
        _ => None,
    }
}

/// A small triangle, number `k` on a grid of 32 columns.
fn tri(k: usize) -> Vec<Point> {
    let x = i32::try_from(10 * (k % 32)).unwrap();
    let y = i32::try_from(10 * (k / 32)).unwrap();
    vec![pt(x, y), pt(x + 4, y), pt(x, y + 4)]
}

/// Sectors numbered from 1 with `counts[i]` triangles each.
fn grid(counts: &[usize]) -> Case {
    let mut k = 0;
    let mut sectors = Vec::new();
    for (i, n) in counts.iter().enumerate() {
        let mut vols = Vec::new();
        for _ in 0..*n {
            vols.push((tri(k), 0, 1000));
            k += 1;
        }
        sectors.push((u32::try_from(i + 1).unwrap(), vols));
    }
    case(rect(0, 0, 400, 400), sectors)
}

/// A rectangle `0..=n-3` wide and 10 high at height `y0` with `n` vertices: the extra ones lie on
/// its bottom edge.
fn long_ring(n: usize, x0: usize, y0: i32) -> Vec<Point> {
    let x = |i: usize| i32::try_from(x0 + i).unwrap();
    let mut ring: Vec<Point> = (0..n - 2).map(|i| pt(x(i), y0)).collect();
    ring.push(pt(x(n - 3), y0 + 10));
    ring.push(pt(x(0), y0 + 10));
    ring
}

#[test]
fn sectors() {
    assert_eq!(MAX_SECTORS, 128);
    assert_eq!(refusal(&grid(&[1; 128]), 0, 8), None);
    assert_eq!(
        refusal(&grid(&[1; 129]), 0, 8),
        Some(Refusal::TooManySectors)
    );
}

#[test]
fn volumes() {
    assert_eq!(MAX_VOLUMES, 512);
    assert_eq!(refusal(&grid(&[64; 8]), 0, 8), None);
    let mut counts = [64usize; 8];
    counts[7] = 65;
    assert_eq!(refusal(&grid(&counts), 0, 8), Some(Refusal::TooManyVolumes));
    // a sector with no volume adds none
    let mut counts = vec![64usize; 8];
    counts.push(0);
    assert_eq!(refusal(&grid(&counts), 0, 8), None);
}

#[test]
fn ring_vertices() {
    assert_eq!(MAX_RING_VERTICES, 512);
    let at = |n: usize| case(rect(0, 0, 1000, 100), vec![one(1, long_ring(n, 0, 20))]);
    let (r, _) = at(512).run(0, 8);
    assert!(r.tiling_checked);
    assert_eq!(
        refusal(&at(513), 0, 8),
        Some(Refusal::RingTooLong {
            owner: Owner::Volume {
                sector: 1,
                volume: 0
            }
        })
    );
    // the boundary has the same limit
    let b = case(long_ring(513, 0, 0), vec![]);
    assert_eq!(
        refusal(&b, 0, 8),
        Some(Refusal::RingTooLong {
            owner: Owner::Boundary
        })
    );
}

#[test]
fn vertices_in_all() {
    assert_eq!(MAX_VERTICES, 2048);
    let at = |last: usize| {
        let sizes = [512, 512, 512, last];
        let sectors = sizes
            .iter()
            .enumerate()
            .map(|(k, n)| {
                let y0 = i32::try_from(20 * k).unwrap();
                one(u32::try_from(k + 1).unwrap(), long_ring(*n, 0, y0))
            })
            .collect();
        case(rect(0, 0, 1000, 100), sectors)
    };
    // 4 of the boundary and 508 + 3 * 512 is exactly 2048
    let (r, _) = at(508).run(0, 8);
    assert!(r.tiling_checked);
    assert_eq!(refusal(&at(509), 0, 8), Some(Refusal::TooManyVertices));
}

#[test]
fn altitudes() {
    assert_eq!(MAX_ALTITUDES, 32);
    let at = |k: usize| {
        let sectors = (0..k)
            .map(|i| {
                let ceiling = i32::try_from(100 * (i + 1)).unwrap();
                (u32::try_from(i + 1).unwrap(), vec![(tri(i), 0, ceiling)])
            })
            .collect();
        Case {
            boundary: (rect(0, 0, 400, 400), 0, 10_000),
            sectors,
        }
    };
    // 0, 10000 and 30 ceilings are 32 altitudes
    let (r, _) = at(30).run(0, 8);
    assert!(r.tiling_checked);
    assert_eq!(refusal(&at(31), 0, 8), Some(Refusal::TooManyAltitudes));
}

#[test]
fn list_length() {
    assert_eq!(MAX_LIST, 1024);
    let c = grid(&[1]);
    assert_eq!(refusal(&c, 0, MAX_LIST), None);
    assert_eq!(refusal(&c, 0, MAX_LIST + 1), Some(Refusal::ListTooLong));
}

#[test]
fn near_miss_distance() {
    assert_eq!(MAX_NEAR_MISS, 10_000_000);
    let c = grid(&[2]);
    assert_eq!(refusal(&c, MAX_NEAR_MISS, 8), None);
    assert_eq!(
        refusal(&c, MAX_NEAR_MISS + 1, 8),
        Some(Refusal::NearMissTooLarge)
    );
    assert_eq!(refusal(&c, u32::MAX, 8), Some(Refusal::NearMissTooLarge));
}

#[test]
fn pieces_in_a_layer() {
    assert_eq!(MAX_PIECES, 16_384);
    // four combs put about 2000 vertices on the line y = 0, and nine edges along that line each
    // split at all of them
    let mut sectors = Vec::new();
    for k in 0..4usize {
        sectors.push(one(
            u32::try_from(k + 1).unwrap(),
            long_ring(500, 600 * k, 0),
        ));
    }
    for j in 0..8i32 {
        sectors.push(one(
            u32::try_from(11 + j).unwrap(),
            rect(0, 0, 3000, 10 + j),
        ));
    }
    let c = case(rect(0, 0, 3100, 100), sectors);
    assert_eq!(refusal(&c, 0, 8), Some(Refusal::TooManyPieces));
}
