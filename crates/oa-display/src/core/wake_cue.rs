//! The wake spacing cue on final (**core**, B1; OA-DSP-157): a line along the final, from a
//! trailing aircraft to the point at the wake distance required behind the aircraft ahead of it,
//! a short tick across its far end, and the gap now against the required distance in nautical
//! miles (`3.2/4.0`). Drawn from plain positions: no data block, leader, selection or alert mark
//! of its own, and nothing here is clickable.
//!
//! Three states, told apart by form as well as colour (FAA-HF-STD-010A 5.2): normal is a solid
//! one-pixel line in [`NORMAL_COLOUR`]; caution is a dashed one-pixel line in the alert colour with
//! `C` before the figures; alert is a solid two-pixel line in the alert colour with `W` before the
//! figures, as the alert markers write caution and warning. No colour is added to the palette.
//!
//! The cue is drawn on [`CUE_LAYER`], above every map layer and below the leaders, symbols and
//! data blocks, so a cue under an aircraft never hides it. A cue whose near end is not on the
//! picture, or whose far end has no place on the projection, is not drawn and is counted. At most
//! [`MAX_CUES`] are read. No allocation: text is written to a fixed buffer.

use crate::core::list::{
    begin_polyline_dashed, begin_polyline_w, push_line, push_text, push_vertex, DisplayError,
    DisplayList, ListCaps, ALIGN_LEFT,
};
use crate::core::palette;
use crate::core::project::{project, Projection};
use crate::core::text::{
    text_new, text_push_char, text_push_dec, text_push_str, text_str, TextBuf,
};
use crate::core::traffic::{BLOCK_SIZE, LAYER_TRAIL};

/// The most cues drawn on one frame (the session keeps at most this many).
pub const MAX_CUES: usize = 128;
/// The palette entry of a cue that is neither a caution nor an alert.
pub const NORMAL_COLOUR: u8 = palette::DIM_TEXT;
/// The palette entry of a caution and of an alert: the alert colour.
pub const ALERT_COLOUR: u8 = palette::ALERT;
/// The layer of the line, the tick and the figures.
pub const CUE_LAYER: u8 = LAYER_TRAIL;
/// Half the tick's length, 1/16 pixel (4 pixels), before it is scaled to the cue's direction.
pub const TICK_HALF16: i32 = 4 * 16;
/// The figures' distance right of the far end, 1/16 pixel (6 pixels).
pub const TEXT_OFFSET16: i32 = 6 * 16;
/// The largest figure shown, tenths of a nautical mile: 99.9.
pub const MAX_TENTHS: u16 = 999;
/// The longest text, bytes: `W 99.9/99.9`.
const TEXT_MAX_BYTES: usize = 11;
/// The rows one frame's cues can need, reserved only when a config is given.
pub const CUE_CAPS: ListCaps = ListCaps {
    lines: MAX_CUES,
    rects: 0,
    circles: 0,
    polylines: MAX_CUES,
    poly_vertices: MAX_CUES * 2,
    texts: MAX_CUES,
    text_bytes: MAX_CUES * TEXT_MAX_BYTES,
};

/// Where a pair stands against its required wake distance.
// A7.2: cold enum, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueState {
    /// The gap is the required distance plus the margin, or more.
    Normal,
    /// The gap is at least the required distance and under it plus the margin.
    Caution,
    /// The gap is under the required distance.
    Alert,
}

/// One cue to draw. The figures are in tenths of a nautical mile, the gap rounded down.
// A7.2: cold struct, size guard waived; at most MAX_CUES per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CueMark {
    /// The trailing aircraft.
    pub from_lat_e7: i32,
    pub from_lon_e7: i32,
    /// The point ahead of it at the required distance, along the final.
    pub to_lat_e7: i32,
    pub to_lon_e7: i32,
    pub state: CueState,
    pub gap_tenths_nm: u16,
    pub required_tenths_nm: u16,
}

/// What a call drew and did not.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CueStats {
    pub drawn: u32,
    /// Cues whose near end is outside the picture or whose far end has no place.
    pub off_picture: u32,
    /// Cues past [`MAX_CUES`], not read.
    pub over_capacity: u32,
}

/// The figures and the state letter: `3.2/4.0`, `C 3.2/4.0`, `W 3.2/4.0`. A figure past
/// [`MAX_TENTHS`] is shown as 99.9.
pub fn cue_text(state: CueState, gap_tenths_nm: u16, required_tenths_nm: u16) -> TextBuf {
    let mut buf = text_new();
    match state {
        CueState::Normal => {}
        CueState::Caution => text_push_str(&mut buf, "C "),
        CueState::Alert => text_push_str(&mut buf, "W "),
    }
    for (index, tenths) in [gap_tenths_nm, required_tenths_nm].into_iter().enumerate() {
        if index == 1 {
            text_push_char(&mut buf, b'/');
        }
        let tenths = u64::from(tenths.min(MAX_TENTHS));
        text_push_dec(&mut buf, tenths / 10, 1);
        text_push_char(&mut buf, b'.');
        text_push_dec(&mut buf, tenths % 10, 1);
    }
    buf
}

/// The colour, the line width and whether the line is dashed, by state.
pub fn style_of(state: CueState) -> (u8, u8, bool) {
    match state {
        CueState::Normal => (NORMAL_COLOUR, 1, false),
        CueState::Caution => (ALERT_COLOUR, 1, true),
        CueState::Alert => (ALERT_COLOUR, 2, false),
    }
}

/// Whether a position in 1/16 pixel is on the picture: within the width and below the top inset.
fn on_picture(proj: &Projection, (x, y): (i32, i32)) -> bool {
    let (w, h) = (i64::from(proj.width) * 16, i64::from(proj.height) * 16);
    let top = i64::from(proj.top_inset) * 16;
    (0..=w).contains(&i64::from(x)) && (top..=h).contains(&i64::from(y))
}

/// The ends of the tick across the far end of a line from `from` to `to`: perpendicular to it,
/// [`TICK_HALF16`] to each side scaled by the line's own longer axis and half its shorter, so the
/// length is within 12 percent of the nominal. `None` for a line of no length.
fn tick_ends(from: (i32, i32), to: (i32, i32)) -> Option<((i32, i32), (i32, i32))> {
    let dx = i64::from(to.0) - i64::from(from.0);
    let dy = i64::from(to.1) - i64::from(from.1);
    let long = dx.abs().max(dy.abs());
    let norm = long + dx.abs().min(dy.abs()) / 2;
    if norm == 0 {
        return None;
    }
    let half = i64::from(TICK_HALF16);
    let (px, py) = (-dy * half / norm, dx * half / norm);
    let at = |sign: i64| {
        (
            i32::try_from(i64::from(to.0) + sign * px).unwrap_or(to.0),
            i32::try_from(i64::from(to.1) + sign * py).unwrap_or(to.1),
        )
    };
    Some((at(-1), at(1)))
}

/// Draws the cues, in the order given: for each, the line, the tick across its far end and the
/// figures at its right. Nothing else is drawn for a cue.
pub fn append_wake_cues(
    l: &mut DisplayList,
    proj: &Projection,
    cues: &[CueMark],
) -> Result<CueStats, DisplayError> {
    let mut stats = CueStats::default();
    for (index, cue) in cues.iter().enumerate() {
        if index >= MAX_CUES {
            stats.over_capacity = stats
                .over_capacity
                .saturating_add(u32::try_from(cues.len() - MAX_CUES).unwrap_or(u32::MAX));
            break;
        }
        let near = project(proj, cue.from_lat_e7, cue.from_lon_e7)
            .filter(|point| on_picture(proj, *point));
        let (Some(from), Some(to)) = (near, project(proj, cue.to_lat_e7, cue.to_lon_e7)) else {
            stats.off_picture = stats.off_picture.saturating_add(1);
            continue;
        };
        let (colour, width, dashed) = style_of(cue.state);
        if dashed {
            begin_polyline_dashed(l, colour, CUE_LAYER, width)?;
        } else {
            begin_polyline_w(l, colour, CUE_LAYER, width)?;
        }
        push_vertex(l, from.0, from.1)?;
        push_vertex(l, to.0, to.1)?;
        if let Some((a, b)) = tick_ends(from, to) {
            push_line(l, a, b, colour, CUE_LAYER)?;
        }
        let text = cue_text(cue.state, cue.gap_tenths_nm, cue.required_tenths_nm);
        push_text(
            l,
            (to.0.saturating_add(TEXT_OFFSET16), to.1),
            BLOCK_SIZE,
            ALIGN_LEFT,
            colour,
            CUE_LAYER,
            text_str(&text),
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
    use crate::core::list::{list_new, WIDTH_DASHED};
    use crate::core::project::projection_new;

    // Above the map layers, below the leader, symbol and block layers.
    const _: () = assert!(CUE_LAYER > crate::core::scene::LAYER_TEXT);
    const _: () = assert!(CUE_LAYER < crate::core::traffic::LAYER_LEADER);

    fn proj() -> Projection {
        projection_new(419_786_000, -879_048_000, 20.0, 800, 600, 30).unwrap()
    }

    fn list() -> DisplayList {
        list_new(CUE_CAPS).unwrap()
    }

    fn text_of(l: &DisplayList, i: usize) -> &str {
        let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
        &l.text[s..s + n]
    }

    fn cue(state: CueState) -> CueMark {
        CueMark {
            from_lat_e7: 419_786_000,
            from_lon_e7: -879_048_000,
            to_lat_e7: 420_000_000,
            to_lon_e7: -879_048_000,
            state,
            gap_tenths_nm: 32,
            required_tenths_nm: 40,
        }
    }

    // REQ: OA-DSP-157
    #[test]
    fn the_figures_are_tenths_with_the_state_letter_and_never_past_99_9() {
        let t = |s, g, r| text_str(&cue_text(s, g, r)).to_owned();
        assert_eq!(t(CueState::Normal, 32, 40), "3.2/4.0");
        assert_eq!(t(CueState::Caution, 32, 40), "C 3.2/4.0");
        assert_eq!(t(CueState::Alert, 32, 40), "W 3.2/4.0");
        assert_eq!(t(CueState::Normal, 0, 25), "0.0/2.5");
        assert_eq!(t(CueState::Normal, 9, 100), "0.9/10.0");
        assert_eq!(t(CueState::Normal, 999, 999), "99.9/99.9");
        assert_eq!(t(CueState::Alert, 1000, u16::MAX), "W 99.9/99.9");
        // The widest text is exactly what the reservation allows.
        assert_eq!(t(CueState::Alert, 999, 999).len(), TEXT_MAX_BYTES);
        assert_eq!(CUE_CAPS.text_bytes, MAX_CUES * TEXT_MAX_BYTES);
    }

    // REQ: OA-DSP-157
    #[test]
    fn each_state_has_its_own_form_and_no_colour_is_added() {
        assert_eq!(style_of(CueState::Normal), (palette::DIM_TEXT, 1, false));
        assert_eq!(style_of(CueState::Caution), (palette::ALERT, 1, true));
        assert_eq!(style_of(CueState::Alert), (palette::ALERT, 2, false));
        assert_eq!(NORMAL_COLOUR, palette::DIM_TEXT);
        assert_eq!(ALERT_COLOUR, palette::ALERT);
        assert_ne!(NORMAL_COLOUR, ALERT_COLOUR);
    }

    // REQ: OA-DSP-157
    #[test]
    fn a_normal_cue_is_a_solid_line_a_tick_and_the_figures() {
        let p = proj();
        let mut l = list();
        let c = cue(CueState::Normal);
        let stats = append_wake_cues(&mut l, &p, &[c]).unwrap();
        assert_eq!(
            stats,
            CueStats {
                drawn: 1,
                off_picture: 0,
                over_capacity: 0
            }
        );
        let from = project(&p, c.from_lat_e7, c.from_lon_e7).unwrap();
        let to = project(&p, c.to_lat_e7, c.to_lon_e7).unwrap();
        // Derivation: the near end is the middle of the projection; the far end is 0.0214 degrees
        // of latitude north of it, straight up the screen.
        assert_eq!(from, (400 * 16, (30 + 570 / 2) * 16));
        assert_eq!(from.0, to.0);
        assert!(to.1 < from.1);
        assert_eq!(l.polylines.len, [2]);
        assert_eq!(l.polylines.colour, [palette::DIM_TEXT]);
        assert_eq!(l.polylines.layer, [7]);
        assert_eq!(l.polylines.width, [1]);
        assert_eq!(l.poly_x, [from.0, to.0]);
        assert_eq!(l.poly_y, [from.1, to.1]);
        // The tick is across the line at the far end: a line straight up gives a level tick of
        // 4 pixels either side.
        assert_eq!(l.lines.x0, [to.0 - 64]);
        assert_eq!(l.lines.x1, [to.0 + 64]);
        assert_eq!((l.lines.y0[0], l.lines.y1[0]), (to.1, to.1));
        assert_eq!(l.lines.colour, [palette::DIM_TEXT]);
        assert_eq!(l.lines.layer, [7]);
        assert_eq!(l.texts.x, [to.0 + 96]);
        assert_eq!(l.texts.y, [to.1]);
        assert_eq!(l.texts.size, [10]);
        assert_eq!(l.texts.align, [0]);
        assert_eq!(l.texts.colour, [palette::DIM_TEXT]);
        assert_eq!(l.texts.layer, [7]);
        assert_eq!(text_of(&l, 0), "3.2/4.0");
        assert!(l.rects.x0.is_empty() && l.circles.x.is_empty());
    }

    // REQ: OA-DSP-157
    #[test]
    fn a_caution_is_dashed_and_an_alert_is_two_pixels_wide_both_in_the_alert_colour() {
        let p = proj();
        let mut l = list();
        append_wake_cues(&mut l, &p, &[cue(CueState::Caution)]).unwrap();
        assert_eq!(l.polylines.width, [1 | WIDTH_DASHED]);
        assert_eq!(l.polylines.colour, [palette::ALERT]);
        assert_eq!(l.lines.colour, [palette::ALERT]);
        assert_eq!(l.texts.colour, [palette::ALERT]);
        assert_eq!(text_of(&l, 0), "C 3.2/4.0");
        let mut l = list();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!(l.polylines.width, [2]);
        assert_eq!(l.polylines.colour, [palette::ALERT]);
        assert_eq!(l.lines.colour, [palette::ALERT]);
        assert_eq!(l.texts.colour, [palette::ALERT]);
        assert_eq!(text_of(&l, 0), "W 3.2/4.0");
    }

    // REQ: OA-DSP-157
    #[test]
    fn the_tick_is_across_the_line_whatever_its_direction() {
        // Straight right, straight up and down, and 45 degrees (scaled by the longer axis and half
        // the shorter: 160 + 80 = 240, 160 * 64 / 240 = 42).
        assert_eq!(tick_ends((0, 0), (160, 0)), Some(((160, -64), (160, 64))));
        assert_eq!(
            tick_ends((0, 0), (0, -160)),
            Some(((-64, -160), (64, -160)))
        );
        assert_eq!(tick_ends((0, 0), (0, 160)), Some(((64, 160), (-64, 160))));
        assert_eq!(
            tick_ends((0, 0), (160, 160)),
            Some(((202, 118), (118, 202)))
        );
        assert_eq!(tick_ends((10, 10), (10, 10)), None);
        // Reversed, the same tick with its ends swapped.
        assert_eq!(tick_ends((160, 0), (0, 0)), Some(((0, 64), (0, -64))));
    }

    // REQ: OA-DSP-157
    #[test]
    fn a_cue_off_the_picture_is_counted_and_the_cap_is_exact() {
        let p = proj();
        let on = cue(CueState::Normal);
        let far = CueMark {
            from_lat_e7: 419_786_000,
            from_lon_e7: -870_000_000,
            ..on
        };
        let no_place = CueMark {
            to_lat_e7: 900_000_001,
            ..on
        };
        let mut l = list();
        let stats = append_wake_cues(&mut l, &p, &[far, on, no_place]).unwrap();
        assert_eq!((stats.drawn, stats.off_picture), (1, 2));
        assert_eq!(l.polylines.len.len(), 1);
        // A far end off the picture, with the near end on it, is drawn.
        let to_far = CueMark {
            to_lon_e7: -870_000_000,
            ..on
        };
        let mut l = list();
        let stats = append_wake_cues(&mut l, &p, &[to_far]).unwrap();
        assert_eq!((stats.drawn, stats.off_picture), (1, 0));
        let mut l = list();
        let stats = append_wake_cues(&mut l, &p, &[on; MAX_CUES]).unwrap();
        assert_eq!(
            stats,
            CueStats {
                drawn: MAX_CUES as u32,
                off_picture: 0,
                over_capacity: 0
            }
        );
        assert_eq!(l.polylines.len.len(), MAX_CUES);
        assert_eq!(l.lines.x0.len(), MAX_CUES);
        assert_eq!(l.texts.x.len(), MAX_CUES);
        let mut l = list();
        let stats = append_wake_cues(&mut l, &p, &[on; MAX_CUES + 1]).unwrap();
        assert_eq!((stats.drawn, stats.over_capacity), (MAX_CUES as u32, 1));
        // The cues past the limit are all counted, not the number of times it fits.
        let mut l = list();
        let stats = append_wake_cues(&mut l, &p, &vec![on; MAX_CUES + 70]).unwrap();
        assert_eq!((stats.drawn, stats.over_capacity), (MAX_CUES as u32, 70));
        // A list with no room for them refuses, it is not drawn short.
        let mut small = list_new(ListCaps {
            polylines: 1,
            poly_vertices: 2,
            texts: 1,
            lines: 1,
            text_bytes: 11,
            ..CUE_CAPS
        })
        .unwrap();
        assert!(append_wake_cues(&mut small, &p, &[on, on]).is_err());
    }

    // The top inset is outside the map: a cue on it is off the picture, one on its edge is on.
    // REQ: OA-DSP-157
    #[test]
    fn the_picture_edges_are_inclusive() {
        let p = proj();
        let at = |x: i32, y: i32| on_picture(&p, (x, y));
        assert!(at(0, 30 * 16) && at(800 * 16, 600 * 16));
        assert!(!at(-1, 30 * 16) && !at(800 * 16 + 1, 600 * 16));
        assert!(!at(0, 30 * 16 - 1) && !at(0, 600 * 16 + 1));
    }
}
