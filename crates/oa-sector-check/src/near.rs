//! Near misses: a vertex close to another ring's edge but not on it.

use alloc::vec::Vec;

use crate::geom::{edge, ix, within};
use crate::ring::on_ring;
use crate::sink::Sink;
use crate::{EdgeRef, Finding, Layer, Work};

/// Reports, for each active ring and each vertex of it, every edge of another active ring that
/// the vertex is within `distance` of, unless the vertex lies on that other ring. Distance is the
/// straight distance in the plane, in the units of the coordinates, compared exactly.
pub(crate) fn near_misses(active: &[&Work<'_>], layer: Layer, distance: u32, sink: &mut Sink<'_>) {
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
