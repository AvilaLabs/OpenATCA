//! Where a data block may sit about its symbol, and the leader line that joins them (**core**, B1,
//! A3). Pure geometry shared by every placer (the regional session's declutter and the demo's), so
//! they search the same places in the same order and a leader line is the same line wherever it is
//! drawn. REQ: OA-DSP-149
//!
//! A place is a direction and a distance: the nearest point of the block's box is `distance` px
//! from the symbol's centre along each axis the direction has. The standard place is
//! [`DEFAULT_DIRECTION`] at [`STANDARD_LEADER_PX`], the place a block is first drawn at; a placer
//! takes it when it is free, otherwise the nearest free place, ring by ring ([`RINGS_PX`]). The
//! rings and the order of the directions are ours: no public ERAM or STARS document gives them
//! (UK-012).

use crate::core::traffic::{LeaderDir, BLOCK_SIZE};

/// The direction of the standard place: east, as [`crate::core::traffic::DEFAULT_STYLE`] draws it.
pub const DEFAULT_DIRECTION: LeaderDir = LeaderDir::E;

/// The distance of the standard place, px: leader length 3 of the data block, the longest (30 px, see
/// [`crate::core::traffic`]). The first length, 14 px, leaves a block against its symbol's history
/// dots and puts its leader line against the text, so that an altitude reads as a minus sign with
/// digits; 30 px leaves a gap of about the symbol's own size.
pub const STANDARD_LEADER_PX: i32 = 30;

/// The directions in the order a placer tries them within a ring: the standard one first, then the
/// rest of the right side so the block reads left to right, then the left.
pub const DIRECTIONS: [(i32, i32); 8] = [
    (1, 0),
    (1, -1),
    (1, 1),
    (0, -1),
    (0, 1),
    (-1, 0),
    (-1, -1),
    (-1, 1),
];

/// The rings a placer tries, nearest first, px: the standard leader (the longest style leader),
/// 46 px, then 60 px and 160 px (the leader cap of the regional session, sixteen times the text
/// height).
pub const RINGS_PX: [i32; 4] = [STANDARD_LEADER_PX, 46, 60, 16 * BLOCK_SIZE as i32];

/// The longest leader a block that is not held back by an alert may have, px, measured to the
/// nearest point of its box: the last ring straight out. Ours (UK-012).
pub const LEADER_CAP_PX: i32 = 160;

/// The outer ring tried only by a block that may be anywhere, px.
pub const OUTER_RING_PX: i32 = 320;

/// How far from the symbol's centre a leader line starts, px (the traffic build's leader start).
pub const LEADER_START_PX: i32 = 8;

/// Whether the place `direction` at `distance` is within [`LEADER_CAP_PX`] of the symbol, measured to
/// the nearest point of its box: that point is `distance` away on each axis the direction has.
pub fn place_in_reach((dx, dy): (i32, i32), distance: i32) -> bool {
    i64::from(distance).pow(2) * i64::from(dx * dx + dy * dy) <= i64::from(LEADER_CAP_PX).pow(2)
}

/// The order a placer tries the directions of ring `ring` in, as indices of [`DIRECTIONS`]: the
/// standard direction first in the first ring, and the one the block had last time (`previous`, as
/// `ring * 8 + direction`) next when it lies in this ring, so a block moves only when its place
/// is taken.
pub fn ring_order(ring: usize, previous: Option<usize>) -> [usize; 8] {
    let mut order = [0, 1, 2, 3, 4, 5, 6, 7];
    let Some(kept) = previous.filter(|p| p / 8 == ring).map(|p| p % 8) else {
        return order;
    };
    let at = usize::from(ring == 0);
    if kept >= at {
        // Moves `kept` to `at`, shifting the ones between up by one.
        if let Some(slice) = order.get_mut(at..=kept) {
            slice.rotate_right(1);
        }
    }
    order
}

/// The box `[x0, y0, x1, y1]` of a block `width` by `height` at the place `(dx, dy)` and `distance`
/// about the symbol centre `(x, y)` (all px): the nearest point of the box is `distance` away on
/// each axis the direction has, and the box is centred on the axis it has not.
pub fn place_box(
    centre: (i32, i32),
    (dx, dy): (i32, i32),
    distance: i32,
    (width, height): (i32, i32),
) -> [i32; 4] {
    let x0 = centre.0 + dx * distance
        - if dx < 0 {
            width
        } else if dx == 0 {
            width / 2
        } else {
            0
        };
    let y0 = centre.1 + dy * distance
        - if dy < 0 {
            height
        } else if dy == 0 {
            height / 2
        } else {
            0
        };
    [x0, y0, x0.saturating_add(width), y0.saturating_add(height)]
}

/// The leader line from the symbol at `centre` (1/16 px) to the block box `bounds` (px): it starts
/// [`LEADER_START_PX`] out of the centre on the way to the nearest point of the box and ends
/// there; a box within that distance gets a line of no length at its nearest point.
pub fn leader_line(centre: (i32, i32), bounds: [i32; 4]) -> ((i32, i32), (i32, i32)) {
    let near = (
        centre
            .0
            .clamp(bounds[0] * 16, bounds[2].max(bounds[0]) * 16),
        centre
            .1
            .clamp(bounds[1] * 16, bounds[3].max(bounds[1]) * 16),
    );
    let (dx, dy) = (
        f64::from(near.0.saturating_sub(centre.0)),
        f64::from(near.1.saturating_sub(centre.1)),
    );
    let length = oa_math::hypot(dx, dy);
    let start_16 = f64::from(LEADER_START_PX) * 16.0;
    if length <= start_16 {
        return (near, near);
    }
    let k = start_16 / length;
    (
        (
            centre.0.saturating_add(oa_ieee::round(dx * k) as i32),
            centre.1.saturating_add(oa_ieee::round(dy * k) as i32),
        ),
        near,
    )
}

/// Which side of the line `a` to `b` the point `p` is on: positive, negative or zero (1/16 px).
fn side(a: (i32, i32), b: (i32, i32), p: (i32, i32)) -> i64 {
    let cross = (i64::from(b.0) - i64::from(a.0)) * (i64::from(p.1) - i64::from(a.1))
        - (i64::from(b.1) - i64::from(a.1)) * (i64::from(p.0) - i64::from(a.0));
    i64::signum(cross)
}

/// Whether two segments (1/16 px) cross each other at a point inside both: touching at an end,
/// lying along one another, or a segment of no length do not count.
pub fn segments_cross(a: ((i32, i32), (i32, i32)), b: ((i32, i32), (i32, i32))) -> bool {
    let (s1, s2) = (side(a.0, a.1, b.0), side(a.0, a.1, b.1));
    let (s3, s4) = (side(b.0, b.1, a.0), side(b.0, b.1, a.1));
    s1 * s2 < 0 && s3 * s4 < 0
}

/// Whether the segment `line` (1/16 px) passes through the inside of the box `bounds` (px): an end
/// strictly inside it, or the line crossing one of its edges. A line that only touches the box, or
/// ends on its edge, does not.
pub fn segment_crosses_box(line: ((i32, i32), (i32, i32)), bounds: [i32; 4]) -> bool {
    if bounds[2] <= bounds[0] || bounds[3] <= bounds[1] {
        return false;
    }
    let (x0, y0, x1, y1) = (
        bounds[0].saturating_mul(16),
        bounds[1].saturating_mul(16),
        bounds[2].saturating_mul(16),
        bounds[3].saturating_mul(16),
    );
    let inside = |p: (i32, i32)| p.0 > x0 && p.0 < x1 && p.1 > y0 && p.1 < y1;
    if inside(line.0) || inside(line.1) {
        return true;
    }
    [
        ((x0, y0), (x1, y0)),
        ((x1, y0), (x1, y1)),
        ((x1, y1), (x0, y1)),
        ((x0, y1), (x0, y0)),
    ]
    .into_iter()
    .any(|edge| segments_cross(line, edge))
}

/// The smallest box `[x0, y0, x1, y1]` (px, outward) holding the segment `line` (1/16 px).
pub fn segment_bounds(line: ((i32, i32), (i32, i32))) -> [i32; 4] {
    [
        i32::div_euclid(line.0 .0.min(line.1 .0), 16),
        i32::div_euclid(line.0 .1.min(line.1 .1), 16),
        i32::div_euclid(line.0 .0.max(line.1 .0), 16) + 1,
        i32::div_euclid(line.0 .1.max(line.1 .1), 16) + 1,
    ]
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    // The standard place is east, at the longest leader length of the traffic build, 30 px out; the
    // style default draws a block at the first, 14 px. REQ: OA-DSP-149
    #[test]
    fn the_standard_place_is_where_a_block_is_first_drawn() {
        assert_eq!(
            DEFAULT_DIRECTION,
            crate::core::traffic::DEFAULT_STYLE.leader_dir
        );
        assert_eq!(
            [STANDARD_LEADER_PX, 8],
            [
                crate::core::traffic::block_box(DEFAULT_DIRECTION, 3)[0],
                LEADER_START_PX
            ]
        );
        assert_eq!(DIRECTIONS[0], (1, 0));
        assert_eq!(RINGS_PX, [30, 46, 60, 160]);
    }

    // A box a ring out has its nearest point that far on each axis the direction has, and is
    // centred on the other. REQ: OA-DSP-149
    #[test]
    fn a_place_box_lies_its_distance_from_the_symbol_on_the_axes_it_has() {
        assert_eq!(
            place_box((100, 100), (1, 0), 14, (60, 40)),
            [114, 80, 174, 120]
        );
        assert_eq!(
            place_box((100, 100), (-1, -1), 14, (60, 40)),
            [26, 46, 86, 86]
        );
        assert_eq!(
            place_box((100, 100), (0, 1), 30, (60, 40)),
            [70, 130, 130, 170]
        );
        assert_eq!(
            place_box((100, 100), (1, -1), 60, (60, 40)),
            [160, 0, 220, 40]
        );
    }

    // A block keeps the direction it had when its ring is the one tried; the standard one stays
    // first in the first ring. REQ: OA-DSP-149
    #[test]
    fn a_block_keeps_its_last_direction_within_its_ring() {
        assert_eq!(ring_order(0, None), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(ring_order(0, Some(0)), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(ring_order(0, Some(3)), [0, 3, 1, 2, 4, 5, 6, 7]);
        assert_eq!(ring_order(0, Some(8 + 3)), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(ring_order(1, Some(8 + 3)), [3, 0, 1, 2, 4, 5, 6, 7]);
        assert_eq!(ring_order(1, Some(8)), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(ring_order(2, Some(16 + 7)), [7, 0, 1, 2, 3, 4, 5, 6]);
    }

    // The 160 px places are in reach only straight out. REQ: OA-DSP-149
    #[test]
    fn a_place_is_in_reach_by_the_nearest_point_of_its_box() {
        assert!(place_in_reach((1, 0), 160));
        assert!(!place_in_reach((1, 0), 161));
        assert!(place_in_reach((1, 1), 113));
        assert!(!place_in_reach((1, 1), 114));
        assert!(RINGS_PX.iter().all(|&d| place_in_reach((0, -1), d)));
    }

    // The line starts 8 px out on the way to the nearest point and ends there; a box within 8 px
    // has a line of no length. REQ: OA-DSP-149
    #[test]
    fn a_leader_line_runs_from_eight_px_out_to_the_nearest_point_of_the_box() {
        let c = (100 * 16, 100 * 16);
        assert_eq!(
            leader_line(c, [114, 80, 174, 120]),
            ((108 * 16, 100 * 16), (114 * 16, 100 * 16))
        );
        let near = leader_line(c, [105, 90, 150, 130]);
        assert_eq!(near.0, near.1);
        assert_eq!(near.1, (105 * 16, 100 * 16));
        let (from, to) = leader_line(c, [160, 40, 220, 80]);
        assert_eq!(to, (160 * 16, 80 * 16));
        let len = oa_math::hypot(f64::from(from.0 - c.0), f64::from(from.1 - c.1));
        assert!((len - 128.0).abs() < 1.0);
    }

    // Only a line through the inside of a box crosses it. REQ: OA-DSP-149
    #[test]
    fn a_line_crosses_a_box_only_through_its_inside() {
        let b = [10, 10, 20, 20];
        let l = |a: (i32, i32), z: (i32, i32)| ((a.0 * 16, a.1 * 16), (z.0 * 16, z.1 * 16));
        assert!(segment_crosses_box(l((0, 15), (30, 15)), b));
        assert!(segment_crosses_box(l((0, 0), (15, 15)), b));
        assert!(segment_crosses_box(l((15, 15), (16, 16)), b));
        assert!(segment_crosses_box(l((5, 5), (25, 24)), b));
        // Ends on the edge, touches a corner, runs along an edge, stops short, misses.
        assert!(!segment_crosses_box(l((0, 15), (10, 15)), b));
        assert!(!segment_crosses_box(l((0, 20), (10, 10)), b));
        assert!(!segment_crosses_box(l((10, 0), (10, 30)), b));
        assert!(!segment_crosses_box(l((0, 15), (9, 15)), b));
        assert!(!segment_crosses_box(l((0, 0), (30, 5)), b));
        assert!(!segment_crosses_box(l((0, 15), (30, 15)), [10, 10, 10, 20]));
        assert!(!segment_crosses_box(l((15, 0), (15, 30)), [10, 10, 20, 10]));
    }

    // Two lines cross only at a point inside both. REQ: OA-DSP-149
    #[test]
    fn two_lines_cross_only_inside_both() {
        let l = |a: (i32, i32), z: (i32, i32)| ((a.0 * 16, a.1 * 16), (z.0 * 16, z.1 * 16));
        assert!(segments_cross(l((0, 0), (10, 10)), l((0, 10), (10, 0))));
        assert!(!segments_cross(l((0, 0), (10, 10)), l((10, 10), (20, 0))));
        assert!(!segments_cross(l((0, 0), (10, 0)), l((0, 0), (10, 0))));
        assert!(!segments_cross(l((0, 0), (4, 4)), l((0, 10), (10, 0))));
        assert!(!segments_cross(l((5, 5), (5, 5)), l((0, 10), (10, 0))));
    }

    // The box of a line holds both ends, on every side of zero. REQ: OA-DSP-149
    #[test]
    fn the_box_of_a_line_holds_both_ends() {
        assert_eq!(segment_bounds(((16, 32), (48, 16))), [1, 1, 4, 3]);
        assert_eq!(segment_bounds(((-17, -1), (0, 0))), [-2, -1, 1, 1]);
    }

    // The places of a ring, in order: the standard east first, then north east, south east, north,
    // south, west, north west and south west (screen y grows downward, so north is -1). Each is
    // asserted whole, as the sign of each axis decides which side of the symbol a block takes.
    // REQ: OA-DSP-149
    #[test]
    fn the_directions_are_the_eight_places_in_the_order_a_ring_is_tried() {
        assert_eq!(DIRECTIONS[0], (1, 0));
        assert_eq!(DIRECTIONS[1], (1, -1));
        assert_eq!(DIRECTIONS[2], (1, 1));
        assert_eq!(DIRECTIONS[3], (0, -1));
        assert_eq!(DIRECTIONS[4], (0, 1));
        assert_eq!(DIRECTIONS[5], (-1, 0));
        assert_eq!(DIRECTIONS[6], (-1, -1));
        assert_eq!(DIRECTIONS[7], (-1, 1));
        assert_eq!(DIRECTIONS.len(), 8);
        // The box of each about a symbol, 30 px out, 60 by 40: it lies on that side.
        let boxes: Vec<[i32; 4]> = DIRECTIONS
            .iter()
            .map(|&d| place_box((100, 100), d, 30, (60, 40)))
            .collect();
        assert_eq!(
            boxes,
            [
                [130, 80, 190, 120],
                [130, 30, 190, 70],
                [130, 130, 190, 170],
                [70, 30, 130, 70],
                [70, 130, 130, 170],
                [10, 80, 70, 120],
                [10, 30, 70, 70],
                [10, 130, 70, 170],
            ]
        );
    }

    // A leader line to a box below the symbol runs to the box's top edge: the nearest point takes
    // the box's own coordinate on the axis the symbol is outside it on, in 1/16 px.
    // REQ: OA-DSP-149
    #[test]
    fn a_leader_line_to_a_box_below_or_above_ends_on_its_near_edge() {
        let c = (100 * 16, 100 * 16);
        // Straight below: starts 8 px down, ends at the top edge (y 130).
        assert_eq!(
            leader_line(c, [80, 130, 120, 170]),
            ((100 * 16, 108 * 16), (100 * 16, 130 * 16))
        );
        // Straight above: ends on the bottom edge (y 70), starts 8 px up.
        assert_eq!(
            leader_line(c, [80, 30, 120, 70]),
            ((100 * 16, 92 * 16), (100 * 16, 70 * 16))
        );
        // To a box off to the right and below: the corner (130, 150), the line 8 px along the way.
        let (from, to) = leader_line(c, [130, 150, 190, 190]);
        assert_eq!(to, (130 * 16, 150 * 16));
        assert_eq!(from, (100 * 16 + 66, 100 * 16 + 110));
    }

    // A segment that ends exactly on an edge of a box, or only touches a corner of it, does not
    // cross it: crossing is through the inside. Each of the four edges and four corners is pinned.
    // REQ: OA-DSP-149
    #[test]
    fn a_line_that_ends_on_an_edge_or_grazes_a_corner_does_not_cross_the_box() {
        let b = [10, 10, 20, 20];
        let l = |a: (i32, i32), z: (i32, i32)| ((a.0 * 16, a.1 * 16), (z.0 * 16, z.1 * 16));
        // Ending on the left, top, right and bottom edge, from outside.
        assert!(!segment_crosses_box(l((0, 15), (10, 15)), b));
        assert!(!segment_crosses_box(l((15, 0), (15, 10)), b));
        assert!(!segment_crosses_box(l((30, 15), (20, 15)), b));
        assert!(!segment_crosses_box(l((15, 30), (15, 20)), b));
        // And one pixel more, inside, on each.
        assert!(segment_crosses_box(l((0, 15), (11, 15)), b));
        assert!(segment_crosses_box(l((15, 0), (15, 11)), b));
        assert!(segment_crosses_box(l((30, 15), (19, 15)), b));
        assert!(segment_crosses_box(l((15, 30), (15, 19)), b));
        // Touching a corner only, along a diagonal that passes it.
        assert!(!segment_crosses_box(l((5, 15), (15, 5)), b));
        assert!(!segment_crosses_box(l((15, 5), (25, 15)), b));
        assert!(!segment_crosses_box(l((25, 15), (15, 25)), b));
        assert!(!segment_crosses_box(l((5, 15), (15, 25)), b));
        // Ending on a corner.
        assert!(!segment_crosses_box(l((0, 0), (10, 10)), b));
        assert!(!segment_crosses_box(l((30, 30), (20, 20)), b));
        assert!(!segment_crosses_box(l((30, 0), (20, 10)), b));
        assert!(!segment_crosses_box(l((0, 30), (10, 20)), b));
        // An end on an edge with the other end across the box does cross it.
        assert!(segment_crosses_box(l((10, 15), (30, 15)), b));
        assert!(segment_crosses_box(l((20, 15), (0, 15)), b));
        assert!(segment_crosses_box(l((15, 10), (15, 30)), b));
        assert!(segment_crosses_box(l((15, 20), (15, 0)), b));
    }
}
