//! Near misses: a vertex close to another ring's edge but not on it.

use alloc::vec::Vec;

use crate::geom::{edge, ix, within};
use crate::ring::on_ring;
use crate::sink::Sink;
use crate::{EdgeRef, Finding, Layer, Point, Work};

/// Reports, for each active ring and each vertex of it, every edge of another active ring that
/// the vertex is within `distance` of, unless the vertex lies on that other ring. Distance is the
/// straight distance in the plane, in the units of the coordinates, compared exactly.
pub(crate) fn near_misses(
    active: &[&Work<'_>],
    layer: Layer,
    distance: u32,
    filtered: bool,
    sink: &mut Sink<'_>,
) {
    let limit = u128::from(distance);
    let limit2 = limit * limit;
    let mut hits: Vec<EdgeRef> = Vec::new();
    for a in active {
        for b in active {
            if a.owner == b.owner {
                continue;
            }
            for (vi, p) in a.pts.iter().enumerate() {
                if on_ring(b.pts, *p) {
                    continue;
                }
                hits.clear();
                for ei in 0..b.pts.len() {
                    let (s, t) = edge(b.pts, ei);
                    // a point within the distance of a segment is inside its box grown by it
                    if filtered && !in_grown_box(s, t, *p, i64::from(distance)) {
                        continue;
                    }
                    sink.tested.near += 1;
                    if within(s, t, *p, limit2) {
                        hits.push(EdgeRef {
                            owner: b.owner,
                            edge: ix(ei),
                        });
                    }
                }
                for other in &hits {
                    sink.push(Finding::NearMiss {
                        layer,
                        owner: a.owner,
                        vertex: ix(vi),
                        other: *other,
                    });
                }
            }
        }
    }
}

/// Whether `p` is inside the box of the segment `s` to `t` grown by `d` on every side.
fn in_grown_box(s: Point, t: Point, p: Point, d: i64) -> bool {
    let lon = i64::from(p.lon);
    let lat = i64::from(p.lat);
    lon >= i64::from(i32::min(s.lon, t.lon)) - d
        && lon <= i64::from(i32::max(s.lon, t.lon)) + d
        && lat >= i64::from(i32::min(s.lat, t.lat)) - d
        && lat <= i64::from(i32::max(s.lat, t.lat)) + d
}
