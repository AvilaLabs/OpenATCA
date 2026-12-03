//! The layer check: split edges, cancellation, crossings.

use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::geom::{dot, edge, ix, proper_cross, strictly_inside};
use crate::near::near_misses;
use crate::sink::Sink;
use crate::{EdgeRef, Finding, Layer, Owner, Point, Refusal, Work, MAX_ALTITUDES, MAX_PIECES};

/// A directed edge of a ring in one layer: counter-clockwise for a volume, clockwise for the
/// boundary.
#[derive(Clone, Copy)]
// A7.2: cold struct, size guard waived
struct Edge {
    from: Point,
    to: Point,
    owner: Owner,
    edge: u32,
}

/// A directed edge after splitting, stored as its ends in order and whether it runs from the
/// lower end to the higher. Sorting groups the two directions of one segment.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
// A7.2: cold struct, size guard waived
struct Piece {
    lo: Point,
    hi: Point,
    up: bool,
    owner: Owner,
}

impl Piece {
    fn new(from: Point, to: Point, owner: Owner) -> Piece {
        if from <= to {
            Piece {
                lo: from,
                hi: to,
                up: true,
                owner,
            }
        } else {
            Piece {
                lo: to,
                hi: from,
                up: false,
                owner,
            }
        }
    }

    fn origin(&self) -> Point {
        if self.up {
            self.lo
        } else {
            self.hi
        }
    }

    fn target(&self) -> Point {
        if self.up {
            self.hi
        } else {
            self.lo
        }
    }
}

/// Runs the check in every layer, in order of altitude.
pub(crate) fn check_layers(
    rings: &[Work<'_>],
    near_miss: u32,
    filtered: bool,
    sink: &mut Sink<'_>,
) -> Result<(), Refusal> {
    let mut alts: Vec<i32> = Vec::new();
    for w in rings {
        alts.push(w.floor_ft);
        alts.push(w.ceiling_ft);
    }
    alts.sort_unstable();
    alts.dedup();
    if alts.len() > MAX_ALTITUDES {
        return Err(Refusal::TooManyAltitudes);
    }
    for pair in alts.windows(2) {
        if let [lo, hi] = pair {
            let layer = Layer {
                floor_ft: *lo,
                ceiling_ft: *hi,
            };
            check_layer(rings, layer, near_miss, filtered, sink)?;
        }
    }
    Ok(())
}

fn check_layer(
    rings: &[Work<'_>],
    layer: Layer,
    near_miss: u32,
    filtered: bool,
    sink: &mut Sink<'_>,
) -> Result<(), Refusal> {
    let active: Vec<&Work<'_>> = rings
        .iter()
        .filter(|w| w.floor_ft <= layer.floor_ft && layer.ceiling_ft <= w.ceiling_ft)
        .collect();
    let edges = directed_edges(&active);
    crossings(&edges, layer, filtered, sink);
    let mut pieces = split(&edges, &active, filtered, sink)?;
    cancel(&mut pieces, layer, sink);
    if near_miss != 0 {
        near_misses(&active, layer, near_miss, filtered, sink);
    }
    Ok(())
}

/// Every edge of the active rings, directed counter-clockwise, the boundary's reversed.
fn directed_edges(active: &[&Work<'_>]) -> Vec<Edge> {
    let mut edges = Vec::new();
    for w in active {
        let boundary = w.owner == Owner::Boundary;
        for i in 0..w.pts.len() {
            let (a, b) = edge(w.pts, i);
            let (from, to) = if w.ccw != boundary { (a, b) } else { (b, a) };
            edges.push(Edge {
                from,
                to,
                owner: w.owner,
                edge: ix(i),
            });
        }
    }
    edges
}

/// Reports each pair of edges of different rings that cross at a point inside both. `first` is
/// the edge that comes first in the layer's edge list. With `filtered`, only pairs whose
/// longitude and latitude ranges overlap are tested: two segments that cross share a point, so
/// their ranges overlap, and the test on the pairs left is the same. The findings are the same
/// either way; the sink orders them.
fn crossings(edges: &[Edge], layer: Layer, filtered: bool, sink: &mut Sink<'_>) {
    if !filtered {
        for (i, e1) in edges.iter().enumerate() {
            for e2 in edges.iter().skip(i + 1) {
                report_crossing(e1, e2, layer, sink);
            }
        }
        return;
    }
    let mut sorted: Vec<(usize, Edge)> = edges.iter().copied().enumerate().collect();
    sorted.sort_unstable_by_key(|(_, e)| i32::min(e.from.lon, e.to.lon));
    for (a, (i, e1)) in sorted.iter().enumerate() {
        let hi = i32::max(e1.from.lon, e1.to.lon);
        let lat = i32::min(e1.from.lat, e1.to.lat)..=i32::max(e1.from.lat, e1.to.lat);
        for (j, e2) in sorted.iter().skip(a + 1) {
            if i32::min(e2.from.lon, e2.to.lon) > hi {
                break;
            }
            let lat2 = i32::min(e2.from.lat, e2.to.lat)..=i32::max(e2.from.lat, e2.to.lat);
            if lat.start() > lat2.end() || lat2.start() > lat.end() {
                continue;
            }
            match i.cmp(j) {
                Ordering::Less => report_crossing(e1, e2, layer, sink),
                _ => report_crossing(e2, e1, layer, sink),
            }
        }
    }
}

fn report_crossing(e1: &Edge, e2: &Edge, layer: Layer, sink: &mut Sink<'_>) {
    sink.tested.crossings += 1;
    if e1.owner != e2.owner && proper_cross(e1.from, e1.to, e2.from, e2.to) {
        sink.push(Finding::Crossing {
            layer,
            first: EdgeRef {
                owner: e1.owner,
                edge: e1.edge,
            },
            second: EdgeRef {
                owner: e2.owner,
                edge: e2.edge,
            },
        });
    }
}

/// Splits every edge at every vertex of an active ring that lies strictly inside it.
fn split(
    edges: &[Edge],
    active: &[&Work<'_>],
    filtered: bool,
    sink: &mut Sink<'_>,
) -> Result<Vec<Piece>, Refusal> {
    let mut pts: Vec<Point> = Vec::new();
    for w in active {
        pts.extend(w.pts.iter().copied());
    }
    pts.sort_unstable();
    pts.dedup();
    // with `filtered`, an edge is tested only against the vertices in its longitude range and,
    // of those, its latitude range: a vertex on the edge is in both
    let mut by_lon = if filtered { pts.clone() } else { Vec::new() };
    by_lon.sort_unstable_by_key(|p| (p.lon, p.lat));
    let mut pieces: Vec<Piece> = Vec::new();
    let mut on: Vec<(i128, Point)> = Vec::new();
    for e in edges {
        on.clear();
        let lon_lo = i32::min(e.from.lon, e.to.lon);
        let lon_hi = i32::max(e.from.lon, e.to.lon);
        let lat_box = i32::min(e.from.lat, e.to.lat)..=i32::max(e.from.lat, e.to.lat);
        let scan: &[Point] = if filtered {
            let s = by_lon.partition_point(|p| p.lon < lon_lo);
            let t = by_lon.partition_point(|p| p.lon <= lon_hi);
            by_lon.get(s..t).unwrap_or(&[])
        } else {
            &pts
        };
        for p in scan {
            if filtered && !lat_box.contains(&p.lat) {
                continue;
            }
            sink.tested.splits += 1;
            if strictly_inside(e.from, e.to, *p) {
                on.push((dot(e.from, e.to, *p), *p));
            }
        }
        on.sort_unstable();
        let mut prev = e.from;
        for (_, p) in &on {
            pieces.push(Piece::new(prev, *p, e.owner));
            prev = *p;
        }
        pieces.push(Piece::new(prev, e.to, e.owner));
        if pieces.len() > MAX_PIECES {
            return Err(Refusal::TooManyPieces);
        }
    }
    Ok(pieces)
}

/// Matches each piece with one running the other way over the same segment. The pieces of one
/// segment and one direction are taken in order of owner: those that find no partner, the later
/// ones, are unmatched, and each pair of neighbours among them is a repeated edge.
fn cancel(pieces: &mut [Piece], layer: Layer, sink: &mut Sink<'_>) {
    pieces.sort_unstable();
    // `chunk_by` always advances, so no group boundary can make this loop stand still
    for group in pieces.chunk_by(|a, b| a.lo == b.lo && a.hi == b.hi) {
        let mid = group.partition_point(|p| !p.up);
        let (down, up) = group.split_at(mid);
        repeated(down, layer, sink);
        repeated(up, layer, sink);
        let matched = down.len().min(up.len());
        unmatched(down.get(matched..).unwrap_or(&[]), layer, sink);
        unmatched(up.get(matched..).unwrap_or(&[]), layer, sink);
    }
}

/// A repeated edge for each neighbouring pair of the same segment and direction.
fn repeated(side: &[Piece], layer: Layer, sink: &mut Sink<'_>) {
    for pair in side.windows(2) {
        if let [a, b] = pair {
            sink.push(Finding::RepeatedEdge {
                layer,
                from: a.origin(),
                to: a.target(),
                first: a.owner,
                second: b.owner,
            });
        }
    }
}

fn unmatched(side: &[Piece], layer: Layer, sink: &mut Sink<'_>) {
    for p in side {
        sink.push(Finding::UnmatchedEdge {
            layer,
            from: p.origin(),
            to: p.target(),
            owner: p.owner,
        });
    }
}
