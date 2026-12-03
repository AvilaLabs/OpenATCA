//! A seeded sweep: random tilings that must pass, each with one change that must fail, both
//! checked against a separate brute-force coverage count on a small integer grid.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_sector_check::{Finding, Owner, Point, Verdict};

const CASES: u64 = 20_000;

struct Rng(u64);

impl Rng {
    /// xorshift64*
    fn step(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// 0 up to but not including `n`.
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.step() >> 33).unwrap() % n
    }

    /// `lo` to `hi`, both included.
    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + i32::try_from(self.below(usize::try_from(hi - lo + 1).unwrap())).unwrap()
    }
}

type R = (i32, i32, i32, i32);

/// Splits a rectangle by repeated random cuts on integer lines, each part at least 2 wide.
fn split(rng: &mut Rng, r: R, depth: u32, out: &mut Vec<R>) {
    let (x0, y0, x1, y1) = r;
    let can_x = x1 - x0 >= 4;
    let can_y = y1 - y0 >= 4;
    if depth == 0 || (!can_x && !can_y) || rng.below(5) == 0 {
        out.push(r);
        return;
    }
    let vertical = if can_x && can_y {
        rng.below(2) == 0
    } else {
        can_x
    };
    if vertical {
        let c = rng.range(x0 + 2, x1 - 2);
        split(rng, (x0, y0, c, y1), depth - 1, out);
        split(rng, (c, y0, x1, y1), depth - 1, out);
    } else {
        let c = rng.range(y0 + 2, y1 - 2);
        split(rng, (x0, y0, x1, c), depth - 1, out);
        split(rng, (x0, c, x1, y1), depth - 1, out);
    }
}

fn bbox(ring: &[Point]) -> R {
    let xs = ring.iter().map(|p| p.lon);
    let ys = ring.iter().map(|p| p.lat);
    (
        xs.clone().min().unwrap(),
        ys.clone().min().unwrap(),
        xs.max().unwrap(),
        ys.max().unwrap(),
    )
}

fn touch(a: R, b: R) -> bool {
    a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3
}

/// A sector: its id and its rings, all counter-clockwise.
type Sec3 = (u32, Vec<Vec<Point>>);

/// A random tiling of the boundary `b`: rectangles, some cut by a diagonal into two triangles,
/// grouped into sectors, several rings to a sector at times.
fn tiling(rng: &mut Rng, b: R) -> Vec<Sec3> {
    let mut rects = Vec::new();
    split(rng, b, 3, &mut rects);
    let mut sectors: Vec<Sec3> = Vec::new();
    let mut id = 100u32;
    for (x0, y0, x1, y1) in rects {
        let mut rings = vec![rect(x0, y0, x1, y1)];
        if rng.below(4) == 0 {
            rings = vec![
                vec![pt(x0, y0), pt(x1, y0), pt(x1, y1)],
                vec![pt(x0, y0), pt(x1, y1), pt(x0, y1)],
            ];
        }
        for ring in rings {
            if rng.below(3) == 0 && !sectors.is_empty() {
                sectors.last_mut().unwrap().1.push(ring);
            } else {
                id += 1 + u32::try_from(rng.below(3)).unwrap();
                sectors.push((id, vec![ring]));
            }
        }
    }
    sectors
}

/// The ring in a random orientation and from a random first vertex.
fn present(rng: &mut Rng, ring: &[Point]) -> Vec<Point> {
    let mut v = ring.to_vec();
    if rng.below(2) == 0 {
        v.reverse();
    }
    let k = rng.below(v.len());
    v.rotate_left(k);
    v
}

fn build(rng: &mut Rng, b: R, sectors: &[Sec3]) -> Case {
    let mut secs: Vec<Sec> = sectors
        .iter()
        .map(|(id, rings)| {
            let vols = rings.iter().map(|r| (present(rng, r), 0, 1000)).collect();
            (*id, vols)
        })
        .collect();
    for i in (1..secs.len()).rev() {
        let j = rng.below(i + 1);
        secs.swap(i, j);
    }
    case(present(rng, &rect(b.0, b.1, b.2, b.3)), secs)
}

/// Whether `p` lies on the segment `a`-`b`; scaled integer coordinates.
fn on_edge(a: (i64, i64), b: (i64, i64), p: (i64, i64)) -> bool {
    let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    cross == 0
        && (a.0.min(b.0)..=a.0.max(b.0)).contains(&p.0)
        && (a.1.min(b.1)..=a.1.max(b.1)).contains(&p.1)
}

/// Parity of the crossings of a ray to the right of `p`; `p` is on no edge.
fn contains(poly: &[(i64, i64)], p: (i64, i64)) -> bool {
    let mut inside = false;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        if (a.1 > p.1) != (b.1 > p.1) {
            let t = (b.0 - a.0) * (p.1 - a.1) - (p.0 - a.0) * (b.1 - a.1);
            if (b.1 > a.1) == (t > 0) {
                inside = !inside;
            }
        }
    }
    inside
}

/// Brute force: at 16 sample points in every unit cell around everything (a grid of 12 steps to
/// the unit, points on no edge), the volumes together cover each point of the boundary exactly
/// once and each point outside it not at all.
fn oracle_tiles(b: R, volumes: &[&Vec<Point>]) -> bool {
    let scale = |ring: &[Point]| -> Vec<(i64, i64)> {
        ring.iter()
            .map(|p| (12 * i64::from(p.lon), 12 * i64::from(p.lat)))
            .collect()
    };
    let polys: Vec<Vec<(i64, i64)>> = volumes.iter().map(|r| scale(r.as_slice())).collect();
    let mut all = bbox(&rect(b.0, b.1, b.2, b.3));
    for v in volumes {
        let c = bbox(v.as_slice());
        all = (
            all.0.min(c.0),
            all.1.min(c.1),
            all.2.max(c.2),
            all.3.max(c.3),
        );
    }
    for cy in (all.1 - 1)..=(all.3 + 1) {
        for cx in (all.0 - 1)..=(all.2 + 1) {
            for sy in [1i64, 4, 7, 10] {
                for sx in [1i64, 4, 7, 10] {
                    let p = (12 * i64::from(cx) + sx, 12 * i64::from(cy) + sy);
                    let near_edge = polys.iter().any(|poly| {
                        (0..poly.len()).any(|i| on_edge(poly[i], poly[(i + 1) % poly.len()], p))
                    });
                    if near_edge {
                        continue;
                    }
                    let count = polys.iter().filter(|poly| contains(poly, p)).count();
                    let in_b = p.0 > 12 * i64::from(b.0)
                        && p.0 < 12 * i64::from(b.2)
                        && p.1 > 12 * i64::from(b.1)
                        && p.1 < 12 * i64::from(b.3);
                    if count != usize::from(in_b) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn rings_of(sectors: &[Sec3]) -> Vec<&Vec<Point>> {
    sectors.iter().flat_map(|(_, rings)| rings.iter()).collect()
}

/// Every owner a finding names.
fn owners(f: &Finding) -> Vec<Owner> {
    match f {
        Finding::TooFewVertices { owner }
        | Finding::ZeroArea { owner }
        | Finding::FloorNotBelowCeiling { owner }
        | Finding::RepeatedVertex { owner, .. }
        | Finding::SelfIntersection { owner, .. }
        | Finding::UnmatchedEdge { owner, .. } => vec![*owner],
        Finding::DuplicateSectorId { sector } => vec![Owner::Volume {
            sector: *sector,
            volume: 0,
        }],
        Finding::Crossing { first, second, .. } => vec![first.owner, second.owner],
        Finding::RepeatedEdge { first, second, .. } => vec![*first, *second],
        Finding::NearMiss { owner, other, .. } => vec![*owner, other.owner],
    }
}

fn named_sectors(findings: &[Finding]) -> Vec<u32> {
    let mut ids = Vec::new();
    for f in findings {
        for o in owners(f) {
            if let Owner::Volume { sector, .. } = o {
                ids.push(sector);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

// REQ: OA-ASP-079
#[test]
fn seeded_sweep_of_random_tilings_and_one_change_each() {
    let mut moved = 0;
    let mut removed = 0;
    let mut duplicated = 0;
    for n in 0..CASES {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15u64.wrapping_mul(n + 1) | 1);
        for _ in 0..4 {
            rng.step();
        }
        let x0 = rng.range(-3, 3);
        let y0 = rng.range(-3, 3);
        let b = (x0, y0, x0 + rng.range(4, 6), y0 + rng.range(4, 6));
        let sectors = tiling(&mut rng, b);
        let ctx = format!("case {n}, boundary {b:?}, sectors {sectors:?}");

        // the tiling passes, and the brute force agrees
        let good = build(&mut rng, b, &sectors);
        let (r, f) = good.run(0, 64);
        assert_eq!((r.verdict, f.as_slice()), (Verdict::Pass, &[][..]), "{ctx}");
        assert!(oracle_tiles(b, &rings_of(&sectors)), "{ctx}");

        // one change
        let mut changed = sectors.clone();
        let target = rng.below(changed.len());
        let target_id = changed[target].0;
        let target_box = changed[target]
            .1
            .iter()
            .map(|r| bbox(r.as_slice()))
            .fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |a, c| {
                (a.0.min(c.0), a.1.min(c.1), a.2.max(c.2), a.3.max(c.3))
            });
        let mut allowed = vec![target_id];
        let kind = if changed.len() == 1 { 0 } else { rng.below(3) };
        match kind {
            0 => {
                moved += 1;
                let ring = rng.below(changed[target].1.len());
                let v = rng.below(changed[target].1[ring].len());
                let (dx, dy) = [(1, 0), (-1, 0), (0, 1), (0, -1)][rng.below(4)];
                let p = &mut changed[target].1[ring][v];
                p.lon += dx;
                p.lat += dy;
            }
            1 => {
                removed += 1;
                changed.remove(target);
            }
            _ => {
                duplicated += 1;
                let new_id = changed.iter().map(|s| s.0).max().unwrap() + 1;
                let copy = changed[target].1.clone();
                changed.push((new_id, copy));
                allowed.push(new_id);
            }
        }
        // the neighbours: every other sector with a ring whose box touches the changed one
        for (id, rings) in &sectors {
            if *id != target_id && rings.iter().any(|r| touch(bbox(r.as_slice()), target_box)) {
                allowed.push(*id);
            }
        }
        let bad = build(&mut rng, b, &changed);
        let (r, f) = bad.run(0, 64);
        let ctx = format!("{ctx}, kind {kind}, target {target_id}, changed {changed:?}");
        assert_eq!(r.verdict, Verdict::Fail, "{ctx}");
        assert!(r.blocking > 0, "{ctx}");
        assert!(!oracle_tiles(b, &rings_of(&changed)), "{ctx}");
        let named = named_sectors(&f);
        assert!(
            named.iter().any(|id| allowed.contains(id)),
            "{ctx}: findings {f:?} name {named:?}, wanted one of {allowed:?}"
        );
    }
    // every kind of change ran many times
    assert!(moved > 2_000 && removed > 2_000 && duplicated > 2_000);
}
