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

// REQ: OA-ASP-082
#[test]
fn sectors() {
    assert_eq!(MAX_SECTORS, 128);
    assert_eq!(refusal(&grid(&[1; 128]), 0, 8), None);
    assert_eq!(
        refusal(&grid(&[1; 129]), 0, 8),
        Some(Refusal::TooManySectors)
    );
}

// REQ: OA-ASP-082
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

// REQ: OA-ASP-082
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

// REQ: OA-ASP-082
#[test]
fn vertices_in_all() {
    assert_eq!(MAX_VERTICES, 8192);
    let at = |last: usize| {
        let mut sizes = vec![512usize; 15];
        sizes.push(last);
        let sectors = sizes
            .iter()
            .enumerate()
            .map(|(k, n)| {
                let y0 = i32::try_from(20 * k).unwrap();
                one(u32::try_from(k + 1).unwrap(), long_ring(*n, 0, y0))
            })
            .collect();
        case(rect(0, 0, 1000, 400), sectors)
    };
    // 4 of the boundary and 508 + 15 * 512 is exactly 8192
    let (r, _) = at(508).run(0, 8);
    assert!(r.tiling_checked);
    assert_eq!(refusal(&at(509), 0, 8), Some(Refusal::TooManyVertices));
}

// REQ: OA-ASP-082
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

// REQ: OA-ASP-082
#[test]
fn list_length() {
    assert_eq!(MAX_LIST, 1024);
    let c = grid(&[1]);
    assert_eq!(refusal(&c, 0, MAX_LIST), None);
    assert_eq!(refusal(&c, 0, MAX_LIST + 1), Some(Refusal::ListTooLong));
}

// REQ: OA-ASP-082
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

/// The pieces of the one layer these cases have, counted apart from the crate: an edge is one
/// piece and one more for every distinct vertex strictly inside it.
fn count_pieces(c: &Case) -> usize {
    let mut rings: Vec<&Vec<Point>> = vec![&c.boundary.0];
    for (_, vols) in &c.sectors {
        rings.extend(vols.iter().map(|v| &v.0));
    }
    let mut pts: Vec<(i64, i64)> = rings
        .iter()
        .flat_map(|r| r.iter().map(|p| (i64::from(p.lon), i64::from(p.lat))))
        .collect();
    pts.sort_unstable();
    pts.dedup();
    let mut total = 0;
    for r in &rings {
        for i in 0..r.len() {
            let (a, b) = (r[i], r[(i + 1) % r.len()]);
            let (ax, ay) = (i64::from(a.lon), i64::from(a.lat));
            let (dx, dy) = (i64::from(b.lon) - ax, i64::from(b.lat) - ay);
            let inside = pts
                .iter()
                .filter(|p| {
                    let (px, py) = (p.0 - ax, p.1 - ay);
                    let along = dx * px + dy * py;
                    dx * py - dy * px == 0 && along > 0 && along < dx * dx + dy * dy
                })
                .count();
            total += 1 + inside;
        }
    }
    total
}

/// Eight combs put 4000 vertices on the line y = 0 and seventeen edges lie along that line, each
/// split at all of them. `n_var` sizes the last comb; `a` triangles and `b` rectangles far from
/// everything add 3 and 4 pieces each.
fn pieces_case(n_var: usize, a: usize, b: usize) -> Case {
    let mut sectors = Vec::new();
    for k in 0..7usize {
        sectors.push(one(
            u32::try_from(k + 1).unwrap(),
            long_ring(512, 600 * k, 0),
        ));
    }
    sectors.push(one(8, long_ring(n_var, 4200, 0)));
    for j in 0..16i32 {
        sectors.push(one(
            u32::try_from(11 + j).unwrap(),
            rect(0, 0, 5000, 10 + j),
        ));
    }
    let mut filler = Vec::new();
    for k in 0..a {
        let x = i32::try_from(100 + 10 * k).unwrap();
        filler.push((vec![pt(x, 300), pt(x + 5, 300), pt(x, 305)], 0, 1000));
    }
    for k in 0..b {
        let x = i32::try_from(100 + 10 * k).unwrap();
        filler.push((rect(x, 200, x + 5, 205), 0, 1000));
    }
    sectors.push((100, filler));
    case(rect(0, 0, 5200, 400), sectors)
}

/// A case whose layer has exactly `target` pieces.
fn pieces_exact(target: usize) -> Case {
    let t4 = count_pieces(&pieces_case(4, 0, 0));
    let slope = count_pieces(&pieces_case(5, 0, 0)) - t4;
    assert!(t4 <= target);
    let mut n = 4 + (target - t4) / slope;
    assert!(n <= 512);
    loop {
        let r = target - (t4 + slope * (n - 4));
        // r = 3a + 4b, which is every number but 1, 2 and 5
        if !matches!(r, 1 | 2 | 5) {
            let b = r % 3;
            let a = (r - 4 * b) / 3;
            let c = pieces_case(n, a, b);
            assert_eq!(count_pieces(&c), target);
            return c;
        }
        n -= 1;
    }
}

// REQ: OA-ASP-082
#[test]
fn pieces_in_a_layer_exactly_at_the_limit_and_one_past() {
    assert_eq!(MAX_PIECES, 65_536);
    let at = pieces_exact(MAX_PIECES);
    let (r, _) = at.run(0, 8);
    assert!(r.tiling_checked, "{:?}", r.verdict);
    let over = pieces_exact(MAX_PIECES + 1);
    assert_eq!(refusal(&over, 0, 8), Some(Refusal::TooManyPieces));
}

// REQ: OA-ASP-082
#[test]
fn near_miss_distance_is_compared_squared_and_exactly() {
    // The vertex (13, 5) of the triangle is exactly 3 units from the edge x = 10 of the square.
    let c = case(
        rect(-50, -50, 150, 150),
        vec![
            one(1, rect(0, 0, 10, 10)),
            one(2, vec![pt(13, 5), pt(23, 0), pt(23, 10)]),
        ],
    );
    let (hit, _) = c.run(3, 64);
    let (miss, _) = c.run(2, 64);
    assert_eq!(miss.near_misses, 0);
    assert_eq!(hit.near_misses, 1);
}
