//! Exact integer plane geometry on [`Point`]s. Every value is an `i128`.
//!
//! Bound: after the range check in `check`, a coordinate difference is at most 3_600_000_000 in
//! longitude and 1_800_000_000 in latitude, so a cross or dot product of two differences is at
//! most 2 * 3_600_000_000 * 1_800_000_000 < 2^64 in size. A ring has at most
//! `MAX_RING_VERTICES` vertices, each term of its doubled area is below 2^63, so the sum stays
//! below 2^72. `i128` holds all of it with no overflow possible, whatever the input.

use crate::Point;

/// The point used where an index is out of range; unreachable for indices the callers form.
pub(crate) const ORIGIN: Point = Point { lat: 0, lon: 0 };

/// The vertex at `i`, or [`ORIGIN`] past the end.
pub(crate) fn at(pts: &[Point], i: usize) -> Point {
    pts.get(i).copied().unwrap_or(ORIGIN)
}

/// The index after `i` in a ring of `n` vertices, wrapping to 0.
pub(crate) fn succ(i: usize, n: usize) -> usize {
    if i + 1 >= n {
        0
    } else {
        i + 1
    }
}

/// Edge `i` of a ring as stored: vertex `i` to vertex `i + 1`, the last joining the first.
pub(crate) fn edge(pts: &[Point], i: usize) -> (Point, Point) {
    (at(pts, i), at(pts, succ(i, pts.len())))
}

/// A `usize` index as the `u32` findings carry; indices are bounded far below `u32::MAX`.
pub(crate) fn ix(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// Twice the signed area of triangle `a`, `b`, `c`: positive when `c` is left of `a` to `b`.
/// The x axis is longitude and the y axis is latitude.
pub(crate) fn orient(a: Point, b: Point, c: Point) -> i128 {
    let abx = i128::from(b.lon) - i128::from(a.lon);
    let aby = i128::from(b.lat) - i128::from(a.lat);
    let acx = i128::from(c.lon) - i128::from(a.lon);
    let acy = i128::from(c.lat) - i128::from(a.lat);
    abx * acy - aby * acx
}

/// The dot product of `o` to `p` with `o` to `q`.
pub(crate) fn dot(o: Point, p: Point, q: Point) -> i128 {
    let px = i128::from(p.lon) - i128::from(o.lon);
    let py = i128::from(p.lat) - i128::from(o.lat);
    let qx = i128::from(q.lon) - i128::from(o.lon);
    let qy = i128::from(q.lat) - i128::from(o.lat);
    px * qx + py * qy
}

/// The squared distance between two points.
pub(crate) fn dist2(a: Point, b: Point) -> i128 {
    dot(a, b, b)
}

/// Twice the signed area of a ring: positive when the vertices run counter-clockwise.
pub(crate) fn area2(pts: &[Point]) -> i128 {
    let mut sum = 0i128;
    for i in 0..pts.len() {
        let (a, b) = edge(pts, i);
        let ax = i128::from(a.lon);
        let ay = i128::from(a.lat);
        let bx = i128::from(b.lon);
        let by = i128::from(b.lat);
        sum += ax * by - bx * ay;
    }
    sum
}

/// Whether `p` lies on the closed segment `a` to `b`, `a` and `b` different.
pub(crate) fn on_segment(a: Point, b: Point, p: Point) -> bool {
    orient(a, b, p) == 0 && dot(a, b, p) >= 0 && dot(b, a, p) >= 0
}

/// Whether `p` lies on the segment `a` to `b` and is neither end.
pub(crate) fn strictly_inside(a: Point, b: Point, p: Point) -> bool {
    orient(a, b, p) == 0 && dot(a, b, p) > 0 && dot(b, a, p) > 0
}

/// Whether the segments `a` to `b` and `c` to `d` cross at one point inside both of them.
pub(crate) fn proper_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let o1 = i128::signum(orient(a, b, c));
    let o2 = i128::signum(orient(a, b, d));
    let o3 = i128::signum(orient(c, d, a));
    let o4 = i128::signum(orient(c, d, b));
    o1 * o2 < 0 && o3 * o4 < 0
}

/// Whether the closed segments share any point. Without a proper crossing, two segments that
/// meet have an end of one lying on the other.
pub(crate) fn segments_touch(a: Point, b: Point, c: Point, d: Point) -> bool {
    proper_cross(a, b, c, d)
        || on_segment(a, b, c)
        || on_segment(a, b, d)
        || on_segment(c, d, a)
        || on_segment(c, d, b)
}

/// Whether the path `a`, `b`, `c` runs back over itself: `c` on the line through `a` and `b`,
/// on the same side of `b` as `a`.
pub(crate) fn folds_back(a: Point, b: Point, c: Point) -> bool {
    orient(a, b, c) == 0 && dot(b, a, c) > 0
}

/// Whether `p` is at a distance from segment `a` to `b` of at most `limit` (squared `limit2`).
/// `a` and `b` differ. The perpendicular case compares `cross^2 <= limit2 * len2` without a
/// division: `cross` is below 2^64 (see the module bound), so its square fits `u128`.
pub(crate) fn within(a: Point, b: Point, p: Point, limit2: u128) -> bool {
    let along = dot(a, b, p);
    let len2 = dist2(a, b);
    if along <= 0 {
        return u128::try_from(dist2(a, p)).is_ok_and(|d| d <= limit2);
    }
    if along >= len2 {
        return u128::try_from(dist2(b, p)).is_ok_and(|d| d <= limit2);
    }
    let cross = orient(a, b, p).unsigned_abs();
    let len2 = len2.unsigned_abs();
    cross * cross <= limit2 * len2
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn p(lon: i32, lat: i32) -> Point {
        Point { lat, lon }
    }

    // REQ: OA-ASP-082
    #[test]
    fn a_segment_end_on_the_other_segment_touches_from_each_of_the_four_ends() {
        let (a, b) = (p(0, 0), p(10, 0));
        // Each end of one segment lies on the interior of the other, and nothing else meets.
        assert!(segments_touch(a, b, p(5, 0), p(5, 5)));
        assert!(segments_touch(a, b, p(5, 5), p(5, 0)));
        assert!(segments_touch(p(5, 0), p(5, 5), a, b));
        assert!(segments_touch(p(5, 5), p(5, 0), a, b));
        assert!(!segments_touch(a, b, p(5, 1), p(5, 5)));
    }

    // REQ: OA-ASP-082
    #[test]
    fn a_path_folds_back_only_over_itself() {
        let (a, b) = (p(0, 0), p(10, 0));
        assert!(folds_back(a, b, p(4, 0)));
        assert!(!folds_back(a, b, p(20, 0)));
        assert!(!folds_back(a, b, b));
        assert!(!folds_back(a, a, p(3, 0)));
        assert!(!folds_back(a, b, p(4, 1)));
    }

    // REQ: OA-ASP-082
    #[test]
    fn within_compares_the_perpendicular_distance_exactly() {
        let (a, b) = (p(0, 0), p(10, 0));
        assert!(within(a, b, p(5, 3), 9));
        assert!(!within(a, b, p(5, 4), 9));
        assert!(!within(a, b, p(5, 3), 8));
    }
}
