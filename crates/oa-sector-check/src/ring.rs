//! Checks of one ring: vertex count, repeated vertices, area, self-intersection, altitudes.

use crate::geom::{area2, at, edge, folds_back, ix, segments_touch, succ};
use crate::sink::Sink;
use crate::{Finding, Point, Refusal, Work, MAX_LAT, MAX_LON, MAX_VERTICES};

/// Refuses a coordinate outside the range of latitude and longitude, then an edge that spans
/// more than half a turn of longitude, which is how a volume across the antimeridian is stored.
/// Rings are taken in the documented order and the first fault is the one named.
pub(crate) fn range_and_meridian(rings: &[Work<'_>]) -> Result<(), Refusal> {
    for w in rings {
        for (i, p) in w.pts.iter().enumerate() {
            if !(-MAX_LAT..=MAX_LAT).contains(&p.lat) || !(-MAX_LON..=MAX_LON).contains(&p.lon) {
                return Err(Refusal::CoordinateOutOfRange {
                    owner: w.owner,
                    vertex: ix(i),
                });
            }
        }
    }
    for w in rings {
        for i in 0..w.pts.len() {
            let (a, b) = edge(w.pts, i);
            if (i64::from(a.lon) - i64::from(b.lon)).abs() > i64::from(MAX_LON) {
                return Err(Refusal::Antimeridian {
                    owner: w.owner,
                    vertex: ix(i),
                });
            }
        }
    }
    Ok(())
}

/// Reports the faults of one ring and sets its orientation. Returns whether it has any fault.
pub(crate) fn check_ring(w: &mut Work<'_>, sink: &mut Sink<'_>) -> bool {
    let owner = w.owner;
    let mut faulted = false;
    if w.floor_ft >= w.ceiling_ft {
        sink.push(Finding::FloorNotBelowCeiling { owner });
        faulted = true;
    }
    let n = w.pts.len();
    if n < 3 {
        sink.push(Finding::TooFewVertices { owner });
        return true;
    }
    let mut repeated = false;
    for i in 0..n {
        let (a, b) = edge(w.pts, i);
        if a == b {
            sink.push(Finding::RepeatedVertex {
                owner,
                vertex: ix(i),
            });
            repeated = true;
        }
    }
    if repeated {
        return true;
    }
    let twice_area = area2(w.pts);
    if twice_area == 0 {
        sink.push(Finding::ZeroArea { owner });
        return true;
    }
    w.ccw = twice_area.is_positive();
    self_intersections(w, sink) || faulted
}

/// Reports every pair of edges of the ring that share a point other than the vertex the two
/// share when they are neighbours. Neighbours fault only when the second runs back over the
/// first. The ring has 3 or more different consecutive vertices and a nonzero area.
fn self_intersections(w: &Work<'_>, sink: &mut Sink<'_>) -> bool {
    let n = w.pts.len();
    let mut found = false;
    for i in 0..n {
        let (a, b) = edge(w.pts, i);
        let next = succ(i, n);
        let c = at(w.pts, succ(next, n));
        if folds_back(a, b, c) {
            sink.push(Finding::SelfIntersection {
                owner: w.owner,
                vertex: ix(i),
                other_vertex: ix(next),
            });
            found = true;
        }
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let (c, d) = edge(w.pts, j);
            if segments_touch(a, b, c, d) {
                sink.push(Finding::SelfIntersection {
                    owner: w.owner,
                    vertex: ix(i),
                    other_vertex: ix(j),
                });
                found = true;
            }
        }
    }
    found
}

/// Whether the point lies on some edge of the ring.
pub(crate) fn on_ring(pts: &[Point], p: Point) -> bool {
    (0..pts.len()).any(|i| {
        let (a, b) = edge(pts, i);
        crate::geom::on_segment(a, b, p)
    })
}

/// The total vertex count against [`MAX_VERTICES`].
pub(crate) fn total_vertices(rings: &[Work<'_>]) -> Result<(), Refusal> {
    let total: usize = rings.iter().map(|w| w.pts.len()).sum();
    if total > MAX_VERTICES {
        return Err(Refusal::TooManyVertices);
    }
    Ok(())
}
