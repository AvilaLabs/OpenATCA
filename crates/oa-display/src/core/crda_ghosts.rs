//! The converging-runway ghost symbol (**core**, B1; OA-DSP-130): an open diamond with a `GHOST`
//! tag and the own aircraft's identity beside it, drawn from plain positions. A ghost is a place
//! on the other approach, not an aircraft: this module draws no data block, leader, history
//! trail, halo, selection, probe row or alert mark for it, and nothing here is clickable.
//!
//! The ghost is drawn in [`GHOST_COLOUR`], the map's fix colour: not the alert colour and not the
//! colour of an aircraft. It is drawn on [`GHOST_LAYER`], above every map layer and below the
//! leaders, symbols and data blocks, so a ghost under an aircraft never hides it. The caller
//! appends it after the map and before the traffic.
//!
//! At most [`MAX_GHOSTS`] marks are read; a mark whose centre is not on the picture is not drawn
//! and is counted. No allocation: text is written to a fixed buffer.

use crate::core::list::{
    begin_polyline, push_text, push_vertex, DisplayError, DisplayList, ListCaps, ALIGN_LEFT,
};
use crate::core::palette;
use crate::core::project::{project, Projection};
use crate::core::text::{text_new, text_push_char, text_push_str, text_str};
use crate::core::traffic::{BLOCK_SIZE, LAYER_TRAIL};

/// The most ghosts drawn on one frame (the session keeps at most this many).
pub const MAX_GHOSTS: usize = 32;
/// The fixed word of the tag.
pub const GHOST_TAG: &str = "GHOST";
/// The most characters of the aircraft's identity shown; a longer one is cut to
/// `MAX_LABEL_CHARS - 1` characters and [`CUT_MARK`].
pub const MAX_LABEL_CHARS: usize = 8;
/// The last character of a cut identity.
pub const CUT_MARK: u8 = b'*';
/// The palette entry of the symbol and its tag.
pub const GHOST_COLOUR: u8 = palette::FIX;
/// The layer of the symbol and its tag.
pub const GHOST_LAYER: u8 = LAYER_TRAIL;
/// Half the diamond's width and height, 1/16 pixel (6 pixels).
pub const DIAMOND_HALF16: i32 = 6 * 16;
/// The tag's distance right of the centre, 1/16 pixel (10 pixels), and its text size.
pub const TAG_OFFSET16: i32 = 10 * 16;
/// The rows one frame's ghosts can need, reserved only when a config is given.
pub const GHOST_CAPS: ListCaps = ListCaps {
    lines: 0,
    rects: 0,
    circles: 0,
    polylines: MAX_GHOSTS,
    poly_vertices: MAX_GHOSTS * 5,
    texts: MAX_GHOSTS,
    text_bytes: MAX_GHOSTS * (GHOST_TAG.len() + 1 + MAX_LABEL_CHARS),
};

/// One ghost to draw: its place and the identity of the aircraft it is of (the first line of that
/// aircraft's data block).
// A7.2: cold struct, size guard waived; at most MAX_GHOSTS per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GhostMark<'a> {
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub label: &'a str,
}

/// What a call drew and did not.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GhostStats {
    pub drawn: u32,
    /// Marks whose centre has no place on the projection or is outside the picture.
    pub off_picture: u32,
    /// Marks past [`MAX_GHOSTS`], not read.
    pub over_capacity: u32,
}

/// The tag text: the word, a space, and the identity cut to [`MAX_LABEL_CHARS`] with a mark.
/// Anything but printable ASCII is shown as `?`.
fn tag_text(label: &str) -> crate::core::text::TextBuf {
    let mut buf = text_new();
    text_push_str(&mut buf, GHOST_TAG);
    text_push_char(&mut buf, b' ');
    let cut = label.chars().count() > MAX_LABEL_CHARS;
    let keep = if cut {
        MAX_LABEL_CHARS - 1
    } else {
        MAX_LABEL_CHARS
    };
    for c in label.chars().take(keep) {
        text_push_char(&mut buf, if c.is_ascii_graphic() { c as u8 } else { b'?' });
    }
    if cut {
        text_push_char(&mut buf, CUT_MARK);
    }
    buf
}

/// Whether a position in 1/16 pixel is on the picture: within the width and below the top inset.
fn on_picture(proj: &Projection, (x, y): (i32, i32)) -> bool {
    let (w, h) = (i64::from(proj.width) * 16, i64::from(proj.height) * 16);
    let top = i64::from(proj.top_inset) * 16;
    (0..=w).contains(&i64::from(x)) && (top..=h).contains(&i64::from(y))
}

/// Draws the ghosts, in the order given: for each, an open diamond (a closed polyline of five
/// vertices) and the tag at its right. Nothing else is drawn for a ghost.
pub fn append_crda_ghosts(
    l: &mut DisplayList,
    proj: &Projection,
    ghosts: &[GhostMark<'_>],
) -> Result<GhostStats, DisplayError> {
    let mut stats = GhostStats::default();
    for (index, ghost) in ghosts.iter().enumerate() {
        if index >= MAX_GHOSTS {
            stats.over_capacity = stats
                .over_capacity
                .saturating_add(u32::try_from(ghosts.len() - MAX_GHOSTS).unwrap_or(u32::MAX));
            break;
        }
        let Some((x, y)) =
            project(proj, ghost.lat_e7, ghost.lon_e7).filter(|centre| on_picture(proj, *centre))
        else {
            stats.off_picture = stats.off_picture.saturating_add(1);
            continue;
        };
        let r = DIAMOND_HALF16;
        begin_polyline(l, GHOST_COLOUR, GHOST_LAYER)?;
        for (dx, dy) in [(0, -r), (r, 0), (0, r), (-r, 0), (0, -r)] {
            push_vertex(l, x.saturating_add(dx), y.saturating_add(dy))?;
        }
        let tag = tag_text(ghost.label);
        push_text(
            l,
            (x.saturating_add(TAG_OFFSET16), y),
            BLOCK_SIZE,
            ALIGN_LEFT,
            GHOST_COLOUR,
            GHOST_LAYER,
            text_str(&tag),
        )?;
        stats.drawn = stats.drawn.saturating_add(1);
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
    use crate::core::list::{list_new, DisplayList, ListCaps};
    use crate::core::project::projection_new;

    // Above the map layers, below the leader, symbol and block layers.
    const _: () = assert!(GHOST_LAYER > crate::core::scene::LAYER_TEXT);
    const _: () = assert!(GHOST_LAYER < crate::core::traffic::LAYER_LEADER);

    fn proj() -> Projection {
        projection_new(419_786_000, -879_048_000, 20.0, 800, 600, 30).unwrap()
    }

    fn list() -> DisplayList {
        list_new(GHOST_CAPS).unwrap()
    }

    fn text_of(l: &DisplayList, i: usize) -> &str {
        let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
        &l.text[s..s + n]
    }

    // REQ: OA-DSP-130
    #[test]
    fn one_ghost_is_a_closed_diamond_and_a_tag_and_nothing_else() {
        let p = proj();
        let mut l = list();
        let centre = (419_786_000, -879_048_000);
        let stats = append_crda_ghosts(
            &mut l,
            &p,
            &[GhostMark {
                lat_e7: centre.0,
                lon_e7: centre.1,
                label: "UAL123",
            }],
        )
        .unwrap();
        assert_eq!(
            stats,
            GhostStats {
                drawn: 1,
                off_picture: 0,
                over_capacity: 0
            }
        );
        let (x, y) = project(&p, centre.0, centre.1).unwrap();
        // Derivation: the centre is at the middle of the projection; the diamond is 96 sixteenths
        // (6 px) to each side, closed by repeating the first vertex.
        assert_eq!((x, y), (400 * 16, (30 + 570 / 2) * 16));
        assert_eq!(l.polylines.start, [0]);
        assert_eq!(l.polylines.len, [5]);
        assert_eq!(l.polylines.colour, [palette::FIX]);
        assert_eq!(l.polylines.layer, [7]);
        assert_eq!(l.polylines.width, [1]);
        assert_eq!(l.poly_x, [x, x + 96, x, x - 96, x]);
        assert_eq!(l.poly_y, [y - 96, y, y + 96, y, y - 96]);
        assert_eq!(l.texts.x, [x + 160]);
        assert_eq!(l.texts.y, [y]);
        assert_eq!(l.texts.size, [10]);
        assert_eq!(l.texts.align, [0]);
        assert_eq!(l.texts.colour, [palette::FIX]);
        assert_eq!(l.texts.layer, [7]);
        assert_eq!(text_of(&l, 0), "GHOST UAL123");
        // Nothing else: no line, rectangle or circle (no leader, halo or mark).
        assert!(l.lines.x0.is_empty() && l.rects.x0.is_empty() && l.circles.x.is_empty());
    }

    // REQ: OA-DSP-130
    #[test]
    fn the_identity_is_cut_with_a_mark_never_dropped() {
        for (label, want) in [
            ("", "GHOST "),
            ("A", "GHOST A"),
            ("12345678", "GHOST 12345678"),
            ("123456789", "GHOST 1234567*"),
            ("ABCDEFGHIJKLMNOP", "GHOST ABCDEFG*"),
            ("A\u{e9}B", "GHOST A?B"),
        ] {
            assert_eq!(text_str(&tag_text(label)), want, "{label:?}");
        }
        // The widest tag is exactly what the reservation allows.
        assert_eq!(GHOST_CAPS.text_bytes, MAX_GHOSTS * 14);
        assert_eq!(text_str(&tag_text("123456789")).len(), 14);
    }

    // REQ: OA-DSP-130
    #[test]
    fn the_colour_is_not_the_alert_colour_nor_an_aircraft_colour() {
        assert_ne!(GHOST_COLOUR, palette::ALERT);
        assert_ne!(GHOST_COLOUR, palette::TARGET);
        assert_eq!(
            palette::form_of(GHOST_COLOUR),
            Some(palette::Form::Symbol),
            "a ghost is a symbol: its colour is one the colour table counts as a symbol's"
        );
    }

    // REQ: OA-DSP-130
    #[test]
    fn a_ghost_off_the_picture_is_counted_and_32_are_drawn_and_the_33rd_counted() {
        let p = proj();
        let mut l = list();
        let on = GhostMark {
            lat_e7: 419_786_000,
            lon_e7: -879_048_000,
            label: "A",
        };
        let far = GhostMark {
            lat_e7: 419_786_000,
            lon_e7: -870_000_000,
            label: "B",
        };
        let none = GhostMark {
            lat_e7: 900_000_001,
            lon_e7: 0,
            label: "C",
        };
        let stats = append_crda_ghosts(&mut l, &p, &[far, on, none]).unwrap();
        assert_eq!((stats.drawn, stats.off_picture), (1, 2));
        assert_eq!(l.polylines.len.len(), 1);
        assert_eq!(text_of(&l, 0), "GHOST A");
        let mut l = list();
        let all = [on; 33];
        let stats = append_crda_ghosts(&mut l, &p, &all).unwrap();
        assert_eq!(
            stats,
            GhostStats {
                drawn: 32,
                off_picture: 0,
                over_capacity: 1
            }
        );
        assert_eq!(l.polylines.len.len(), 32);
        assert_eq!(l.texts.x.len(), 32);
        assert_eq!(l.poly_x.len(), 160);
        // 70 marks: the 38 past the limit are all counted, not the number of times it fits.
        let mut l = list();
        let stats = append_crda_ghosts(&mut l, &p, &[on; 70]).unwrap();
        assert_eq!((stats.drawn, stats.over_capacity), (32, 38));
        // A list with no room for them refuses, it is not drawn short.
        let mut small = list_new(ListCaps {
            polylines: 1,
            poly_vertices: 5,
            texts: 1,
            text_bytes: 14,
            ..GHOST_CAPS
        })
        .unwrap();
        assert!(append_crda_ghosts(&mut small, &p, &[on, on]).is_err());
    }

    // The top inset is outside the map: a ghost on it is off the picture, one on its edge is on.
    // REQ: OA-DSP-130
    #[test]
    fn the_picture_edges_are_inclusive() {
        let p = proj();
        let at = |x: i32, y: i32| on_picture(&p, (x, y));
        assert!(at(0, 30 * 16) && at(800 * 16, 600 * 16));
        assert!(!at(-1, 30 * 16) && !at(800 * 16 + 1, 600 * 16));
        assert!(!at(0, 30 * 16 - 1) && !at(0, 600 * 16 + 1));
    }

    // Derivation: a list that has room for the diamond but none for its tag refuses the tag with the
    // table that is full (the text bytes, which the tag needs first), and is left faulted.
    // REQ: OA-DSP-130
    #[test]
    fn a_list_with_no_room_for_the_tag_refuses_it_and_is_faulted() {
        let mut l = list_new(ListCaps {
            texts: 1,
            text_bytes: 0,
            ..GHOST_CAPS
        })
        .unwrap();
        let centre = (419_786_000, -879_048_000);
        let out = append_crda_ghosts(
            &mut l,
            &proj(),
            &[GhostMark {
                lat_e7: centre.0,
                lon_e7: centre.1,
                label: "UAL123",
            }],
        );
        assert_eq!(
            out,
            Err(DisplayError::Full {
                table: "text bytes",
                capacity: 0
            })
        );
        assert!(l.faulted);
    }
}
