//! The outlines of the special use airspace that is active (**core**, B1; OA-DSP-136): one
//! closed polyline for each area, in [`SUA_COLOUR`] on [`SUA_LAYER`], from plain positions. This
//! module draws nothing else for an area: no name, no fill, nothing is clickable.
//!
//! The colour is the display's own (see [`palette::SUA`]): FAA-HF-STD-010A 4.1.3 names special use
//! airspace as a thing colour may segment, and reserves no colour for it. The layer is under the
//! map symbols and text and under every live target, so an outline never hides an aircraft.
//!
//! An area with a vertex the projection cannot place is not drawn and is counted; an area wholly
//! outside the picture is not drawn and is counted. No allocation: the rows are reserved by
//! [`sua_caps`] when the run gives an area file, and a run without one reserves nothing.

use crate::core::list::{begin_polyline_w, push_vertex, DisplayError, DisplayList, ListCaps};
use crate::core::palette;
use crate::core::project::{project, Projection};
use crate::core::scene::LAYER_ARTCC_HIGH;

/// The palette entry of an outline.
pub const SUA_COLOUR: u8 = palette::SUA;
/// The layer of an outline: with the map's own boundaries, under symbols, text and traffic.
pub const SUA_LAYER: u8 = LAYER_ARTCC_HIGH;
/// The width of an outline, pixels.
pub const SUA_WIDTH: u8 = 1;

/// What a call drew and did not.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SuaStats {
    pub drawn: u32,
    /// Areas with a vertex the projection could not place.
    pub unplaced: u32,
    /// Areas wholly outside the picture.
    pub off_picture: u32,
}

/// The rows `areas` outlines of `vertices` positions in all can need, each closed by repeating its
/// first vertex.
pub fn sua_caps(areas: usize, vertices: usize) -> ListCaps {
    ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: areas,
        poly_vertices: vertices.saturating_add(areas),
        texts: 0,
        text_bytes: 0,
    }
}

/// Draws one closed outline for `ring` (latitude and longitude, 1e-7 degree), counting what it
/// does not draw. The caller calls it once for each ring and adds the counts.
pub fn append_sua_outline(
    l: &mut DisplayList,
    proj: &Projection,
    ring: &[(i32, i32)],
) -> Result<SuaStats, DisplayError> {
    let mut stats = SuaStats::default();
    let (w, h) = (i64::from(proj.width) * 16, i64::from(proj.height) * 16);
    let top = i64::from(proj.top_inset) * 16;
    {
        // One pass to place every vertex and bound the area, a second to draw it, so a frame
        // allocates nothing.
        let (mut x0, mut x1, mut y0, mut y1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        let mut placed = 0usize;
        for &(lat, lon) in ring {
            let Some((x, y)) = project(proj, lat, lon) else {
                break;
            };
            x0 = x0.min(i64::from(x));
            x1 = x1.max(i64::from(x));
            y0 = y0.min(i64::from(y));
            y1 = y1.max(i64::from(y));
            placed += 1;
        }
        if placed != ring.len() || placed < 3 {
            stats.unplaced = 1;
            return Ok(stats);
        }
        if x1 < 0 || x0 > w || y1 < top || y0 > h {
            stats.off_picture = 1;
            return Ok(stats);
        }
        begin_polyline_w(l, SUA_COLOUR, SUA_LAYER, SUA_WIDTH)?;
        for &(lat, lon) in ring.iter().chain(ring.first()) {
            if let Some((x, y)) = project(proj, lat, lon) {
                push_vertex(l, x, y)?;
            }
        }
        stats.drawn = 1;
    }
    Ok(stats)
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
    use crate::core::list::list_new;
    use crate::core::project::projection_new;

    // Under the traffic layers, so an outline never hides an aircraft.
    const _: () = assert!(SUA_LAYER < crate::core::traffic::LAYER_TRAIL);

    fn proj() -> Projection {
        projection_new(419_786_000, -879_048_000, 20.0, 800, 600, 30).unwrap()
    }

    /// A square 0.1 degree each way about the point, counter-clockwise.
    fn square(lat: i32, lon: i32) -> Vec<(i32, i32)> {
        let d = 1_000_000;
        vec![
            (lat - d, lon - d),
            (lat - d, lon + d),
            (lat + d, lon + d),
            (lat + d, lon - d),
        ]
    }

    // REQ: OA-DSP-136
    #[test]
    fn an_outline_is_one_closed_polyline_in_the_area_colour() {
        let p = proj();
        let ring = square(419_786_000, -879_048_000);
        let mut l = list_new(sua_caps(1, ring.len())).unwrap();
        let stats = append_sua_outline(&mut l, &p, &ring).unwrap();
        assert_eq!(
            stats,
            SuaStats {
                drawn: 1,
                unplaced: 0,
                off_picture: 0
            }
        );
        assert_eq!(l.polylines.len, [5]);
        assert_eq!(l.polylines.colour, [palette::SUA]);
        assert_eq!(l.polylines.layer, [LAYER_ARTCC_HIGH]);
        // Closed: the last vertex is the first.
        assert_eq!((l.poly_x[0], l.poly_y[0]), (l.poly_x[4], l.poly_y[4]));
    }

    // REQ: OA-DSP-136
    #[test]
    fn an_area_outside_the_picture_is_counted_and_not_drawn() {
        let p = proj();
        // Ten degrees north of the centre of a 20 NM picture.
        let ring = square(519_786_000, -879_048_000);
        let mut l = list_new(sua_caps(1, ring.len())).unwrap();
        let stats = append_sua_outline(&mut l, &p, &ring).unwrap();
        assert_eq!(stats.off_picture, 1);
        assert_eq!(stats.drawn, 0);
        assert!(l.polylines.len.is_empty());
    }

    // REQ: OA-DSP-136
    #[test]
    fn an_area_with_a_position_off_the_globe_is_counted_unplaced() {
        let p = proj();
        let ring = vec![(0, 0), (950_000_000, 0), (0, 10_000_000)];
        let mut l = list_new(sua_caps(1, ring.len())).unwrap();
        let stats = append_sua_outline(&mut l, &p, &ring).unwrap();
        assert_eq!(stats.unplaced, 1);
        assert!(l.polylines.len.is_empty());
    }

    // REQ: OA-DSP-136
    #[test]
    fn a_ring_of_fewer_than_three_positions_is_not_an_area() {
        let p = proj();
        let ring = vec![(419_786_000, -879_048_000), (419_786_000, -879_000_000)];
        let mut l = list_new(sua_caps(1, 2)).unwrap();
        let stats = append_sua_outline(&mut l, &p, &ring).unwrap();
        assert_eq!(stats.unplaced, 1);
    }

    // REQ: OA-DSP-136
    #[test]
    fn the_reserved_rows_are_exactly_what_the_outlines_use() {
        let p = proj();
        let a = square(419_786_000, -879_048_000);
        let b = square(419_786_000, -878_000_000);
        let caps = sua_caps(2, a.len() + b.len());
        let mut l = list_new(caps).unwrap();
        append_sua_outline(&mut l, &p, &a).unwrap();
        append_sua_outline(&mut l, &p, &b).unwrap();
        assert_eq!(l.polylines.len.len(), caps.polylines);
        assert_eq!(l.poly_x.len(), caps.poly_vertices);
    }
}
