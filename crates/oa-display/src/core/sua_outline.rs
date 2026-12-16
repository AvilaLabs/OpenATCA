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
    append_ring(l, proj, ring, (SUA_COLOUR, SUA_LAYER, SUA_WIDTH))
}

/// The palette entry of the outline of an interference area (OA-REG-107): the dim ink of the
/// map's secondary text, so it is seen and is not an alert's red.
pub const INTERFERENCE_COLOUR: u8 = palette::DIM_TEXT;
/// The width of an interference outline, pixels: twice an airspace outline's, so the two differ
/// where they cross.
pub const INTERFERENCE_WIDTH: u8 = 2;

/// Draws one closed outline of an interference area, on the layer and with the counting of
/// [`append_sua_outline`], in [`INTERFERENCE_COLOUR`] at [`INTERFERENCE_WIDTH`]. Nothing else is
/// drawn for the area: no name, no fill, nothing is clickable.
pub fn append_interference_outline(
    l: &mut DisplayList,
    proj: &Projection,
    ring: &[(i32, i32)],
) -> Result<SuaStats, DisplayError> {
    append_ring(
        l,
        proj,
        ring,
        (INTERFERENCE_COLOUR, SUA_LAYER, INTERFERENCE_WIDTH),
    )
}

fn append_ring(
    l: &mut DisplayList,
    proj: &Projection,
    ring: &[(i32, i32)],
    (colour, layer, width): (u8, u8, u8),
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
        begin_polyline_w(l, colour, layer, width)?;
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

    /// A longitude, at the centre latitude, whose projected x is exactly `x16`.
    fn lon_for_x(p: &Projection, x16: i32) -> i32 {
        let (mut lo, mut hi) = (p.centre_lon_e7 - 50_000_000, p.centre_lon_e7 + 50_000_000);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if project(p, p.centre_lat_e7, mid).unwrap().0 >= x16 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        assert_eq!(project(p, p.centre_lat_e7, lo).unwrap().0, x16);
        lo
    }

    /// A latitude, at the centre longitude, whose projected y is exactly `y16`.
    fn lat_for_y(p: &Projection, y16: i32) -> i32 {
        let (mut lo, mut hi) = (p.centre_lat_e7 - 50_000_000, p.centre_lat_e7 + 50_000_000);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if project(p, mid, p.centre_lon_e7).unwrap().1 <= y16 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        assert_eq!(project(p, lo, p.centre_lon_e7).unwrap().1, y16);
        lo
    }

    fn stats_of(p: &Projection, ring: &[(i32, i32)]) -> SuaStats {
        let mut l = list_new(sua_caps(1, ring.len())).unwrap();
        append_sua_outline(&mut l, p, ring).unwrap()
    }

    const DRAWN: SuaStats = SuaStats {
        drawn: 1,
        unplaced: 0,
        off_picture: 0,
    };
    const OFF: SuaStats = SuaStats {
        drawn: 0,
        unplaced: 0,
        off_picture: 1,
    };

    // The picture is 800 x 600 with 30 rows kept out at the top, in sixteenths of a pixel: x from 0
    // to 12,800 and y from 480 to 9,600. An area is off the picture only when it is wholly past
    // one edge: its nearest vertex is one step outside. A ring of three positions is the least
    // that is an area, and three equal positions bound the area exactly at one point.
    // REQ: OA-DSP-136
    #[test]
    fn an_area_is_off_the_picture_only_when_wholly_past_an_edge() {
        let p = proj();
        let (lat, lon) = (p.centre_lat_e7, p.centre_lon_e7);
        let at_x = |x16: i32| {
            let point = (lat, lon_for_x(&p, x16));
            stats_of(&p, &[point, point, point])
        };
        assert_eq!(at_x(0), DRAWN);
        assert_eq!(at_x(-1), OFF);
        assert_eq!(at_x(12_800), DRAWN);
        assert_eq!(at_x(12_801), OFF);
        assert_eq!(at_x(6_400), DRAWN);
        let at_y = |y16: i32| {
            let point = (lat_for_y(&p, y16), lon);
            stats_of(&p, &[point, point, point])
        };
        assert_eq!(at_y(480), DRAWN);
        assert_eq!(at_y(479), OFF);
        assert_eq!(at_y(9_600), DRAWN);
        assert_eq!(at_y(9_601), OFF);
        assert_eq!(at_y(5_000), DRAWN);
        // One edge is enough: past the left edge by a step while level with the middle of the
        // picture, and past the bottom while in the middle across.
        assert_eq!(
            stats_of(&p, &[(lat, lon_for_x(&p, -1)); 3]),
            OFF,
            "left of the picture, level with its middle"
        );
        // A ring that spans the picture from past one edge to past the other is drawn.
        let across = [
            (lat, lon_for_x(&p, -500)),
            (lat, lon_for_x(&p, 13_500)),
            (lat, lon),
        ];
        assert_eq!(stats_of(&p, &across), DRAWN);
        let down = [
            (lat_for_y(&p, 100), lon),
            (lat_for_y(&p, 10_000), lon),
            (lat, lon),
        ];
        assert_eq!(stats_of(&p, &down), DRAWN);
        // The sizes come from the projection's own width, height and inset.
        let small = projection_new(419_786_000, -879_048_000, 20.0, 100, 50, 10).unwrap();
        let edge = |x16: i32| {
            let point = (lat, lon_for_x(&small, x16));
            stats_of(&small, &[point, point, point])
        };
        assert_eq!((edge(1_600), edge(1_601)), (DRAWN, OFF));
        let bottom = |y16: i32| {
            let point = (lat_for_y(&small, y16), lon);
            stats_of(&small, &[point, point, point])
        };
        assert_eq!((bottom(160), bottom(159)), (DRAWN, OFF));
        assert_eq!((bottom(800), bottom(801)), (DRAWN, OFF));
    }

    // REQ: OA-DSP-136
    #[test]
    fn three_positions_are_an_area_and_two_are_not() {
        let p = proj();
        let point = (p.centre_lat_e7, p.centre_lon_e7);
        assert_eq!(stats_of(&p, &[point, point, point]), DRAWN);
        assert_eq!(
            stats_of(&p, &[point, point]),
            SuaStats {
                drawn: 0,
                unplaced: 1,
                off_picture: 0
            }
        );
    }

    // An interference outline is one closed polyline in its own colour and width, on the same
    // layer, with the same counts; the airspace outline is unchanged.
    // REQ: OA-REG-107
    #[test]
    fn an_interference_outline_is_a_closed_polyline_in_its_own_colour_and_width() {
        let p = proj();
        let ring = square(419_786_000, -879_048_000);
        let mut l = list_new(sua_caps(2, 2 * (ring.len() + 1))).unwrap();
        let sua = append_sua_outline(&mut l, &p, &ring).unwrap();
        let area = append_interference_outline(&mut l, &p, &ring).unwrap();
        assert_eq!((sua.drawn, area.drawn), (1, 1));
        assert_eq!(l.polylines.colour, [SUA_COLOUR, INTERFERENCE_COLOUR]);
        assert_eq!(l.polylines.width, [SUA_WIDTH, INTERFERENCE_WIDTH]);
        assert_eq!(l.polylines.layer, [SUA_LAYER, SUA_LAYER]);
        assert_eq!(l.polylines.len, [ring.len() as u32 + 1; 2]);
        assert_ne!(INTERFERENCE_COLOUR, SUA_COLOUR);
    }
}
