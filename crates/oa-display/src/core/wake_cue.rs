//! The wake spacing cue on final (**core**, B1; OA-DSP-157): a line along the final, from a
//! trailing aircraft to the point at the wake distance required behind the aircraft ahead of it,
//! a short tick across its far end, and the gap now against the required distance in nautical
//! miles (`3.2/4.0`). Drawn from plain positions: no data block, leader, selection or alert mark
//! of its own, and nothing here is clickable.
//!
//! Three states, told apart by form as well as colour (FAA-HF-STD-010A 5.2): normal is a solid
//! one-pixel line in [`NORMAL_COLOUR`]; caution is a dashed one-pixel line in the alert colour with
//! `C` before the figures; alert is a solid two-pixel line in the alert colour with `W` before the
//! figures, as the alert markers write caution and warning. An alert that comes only from the gap
//! predicted at the leader's threshold crossing (OA-DSP-171) has the same form with `P` in place of
//! `W`, and its figures are the predicted gap against the required distance. No colour is added to
//! the palette.
//!
//! The cue is drawn on [`CUE_LAYER`], above every map layer and below the leaders, symbols and
//! data blocks, so a cue under an aircraft never hides it. A cue whose near end is not on the
//! picture, or whose far end has no place on the projection, is not drawn and is counted. At most
//! [`MAX_CUES`] are read. No allocation: text is written to a fixed buffer.
//!
//! The figures are placed clear of the ink already in the list: every text row (data blocks, map
//! labels, other cues' figures) and every line, polyline, rectangle and circle on a layer from
//! [`CUE_LAYER`] up (leaders, symbols, other cues), and of the cue's own line and tick. Candidate
//! places are tried in a fixed order around the far end, then along the line; the first whose
//! bounds touch none of that ink and lie on the picture is used. When none is clear the line and
//! tick are kept, the figures are dropped and the cue is counted in
//! [`CueStats::figures_not_placed`]; the figures never overlap anything.

use crate::core::font::{text_block_bounds_px, TextBounds};
use crate::core::list::{
    begin_polyline_dashed, begin_polyline_w, push_line, push_text, push_vertex, DisplayError,
    DisplayList, ListCaps, ALIGN_CENTRE, ALIGN_LEFT, ALIGN_RIGHT,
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
/// The figures' distance from the far end, 1/16 pixel (8 pixels): the tick reaches 4, the line one more,
/// and the bounds of the figures keep 2 clear of their own ink.
pub const TEXT_OFFSET16: i32 = 8 * 16;
/// The figures' distance left of the far end, 1/16 pixel (12 pixels): right-aligned figures end
/// their bounds 4 pixels past the anchor, so they need that much more than those at the right.
pub const TEXT_OFFSET_LEFT16: i32 = 12 * 16;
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
    /// The alert is from the predicted gap alone: drawn `P` in place of `W`. Only read for an alert.
    pub predicted: bool,
    /// The gap the state is on: the gap now, or for a predicted alert the predicted gap.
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
    /// Cues drawn without their figures because no place for them was clear of other ink.
    pub figures_not_placed: u32,
}

/// The figures and the state letter: `3.2/4.0`, `C 3.2/4.0`, `W 3.2/4.0`, and `P 3.2/4.0` for an
/// alert from the predicted gap alone. A figure past [`MAX_TENTHS`] is shown as 99.9.
pub fn cue_text(
    state: CueState,
    predicted: bool,
    gap_tenths_nm: u16,
    required_tenths_nm: u16,
) -> TextBuf {
    let mut buf = text_new();
    match (state, predicted) {
        (CueState::Normal, _) => {}
        (CueState::Caution, _) => text_push_str(&mut buf, "C "),
        (CueState::Alert, false) => text_push_str(&mut buf, "W "),
        (CueState::Alert, true) => text_push_str(&mut buf, "P "),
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

/// How many rows of each table the list held before a cue's own were added.
#[derive(Clone, Copy)]
struct Counts {
    lines: usize,
    rects: usize,
    circles: usize,
    polylines: usize,
    texts: usize,
}

fn counts(l: &DisplayList) -> Counts {
    Counts {
        lines: l.lines.x0.len(),
        rects: l.rects.x0.len(),
        circles: l.circles.x.len(),
        polylines: l.polylines.start.len(),
        texts: l.texts.x.len(),
    }
}

/// Whether two boxes share any area.
fn boxes_overlap(a: &TextBounds, b: &TextBounds) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// A box in 1/16 pixel from one in whole pixels, as `[x0, y0, x1, y1]`.
fn box16(b: &TextBounds) -> [i64; 4] {
    [
        i64::from(b.x0) * 16,
        i64::from(b.y0) * 16,
        i64::from(b.x1) * 16,
        i64::from(b.y1) * 16,
    ]
}

/// Whether the segment `p` to `q` (1/16 pixel) touches the box `r`, widened by `pad`.
fn segment_hits(p: (i32, i32), q: (i32, i32), r: [i64; 4], pad: i64) -> bool {
    let (px, py, qx, qy) = (
        i64::from(p.0),
        i64::from(p.1),
        i64::from(q.0),
        i64::from(q.1),
    );
    let (x0, y0, x1, y1) = (r[0] - pad, r[1] - pad, r[2] + pad, r[3] + pad);
    if px.max(qx) < x0 || px.min(qx) > x1 || py.max(qy) < y0 || py.min(qy) > y1 {
        return false;
    }
    let side = |x: i64, y: i64| (qx - px) * (y - py) - (qy - py) * (x - px);
    let corners = [side(x0, y0), side(x1, y0), side(x1, y1), side(x0, y1)];
    !(corners.iter().all(|v| *v > 0) || corners.iter().all(|v| *v < 0))
}

/// One pixel in 1/16, the reach of a line two pixels wide to either side of its centre.
const INK_PAD16: i64 = 16;

/// Whether `candidate` (whole pixels) touches ink the list held before the cue, or the cue's own
/// line `from` to `to` and tick.
fn touches_ink(
    l: &DisplayList,
    before: Counts,
    candidate: &TextBounds,
    own: [((i32, i32), (i32, i32)); 2],
) -> bool {
    let r = box16(candidate);
    if own.iter().any(|(p, q)| segment_hits(*p, *q, r, INK_PAD16)) {
        return true;
    }
    let texts = &l.texts;
    let text_hit = texts
        .x
        .iter()
        .zip(&texts.y)
        .zip(&texts.size)
        .zip(&texts.align)
        .zip(&texts.len)
        .take(before.texts)
        .any(|((((x, y), size), align), len)| {
            let bounds = text_block_bounds_px((*x, *y), *size, *align, *len as usize, 1, 0);
            boxes_overlap(&bounds, candidate)
        });
    if text_hit {
        return true;
    }
    let lines = &l.lines;
    let line_hit = lines
        .x0
        .iter()
        .zip(&lines.y0)
        .zip(&lines.x1)
        .zip(&lines.y1)
        .zip(&lines.layer)
        .take(before.lines)
        .any(|((((x0, y0), x1), y1), layer)| {
            *layer >= CUE_LAYER && segment_hits((*x0, *y0), (*x1, *y1), r, INK_PAD16)
        });
    if line_hit {
        return true;
    }
    let rects = &l.rects;
    let rect_hit = rects
        .x0
        .iter()
        .zip(&rects.y0)
        .zip(&rects.x1)
        .zip(&rects.y1)
        .zip(&rects.layer)
        .take(before.rects)
        .any(|((((x0, y0), x1), y1), layer)| {
            let (xa, xb) = (i64::from(*x0.min(x1)), i64::from(*x0.max(x1)));
            let (ya, yb) = (i64::from(*y0.min(y1)), i64::from(*y0.max(y1)));
            *layer >= CUE_LAYER && xa < r[2] && r[0] < xb && ya < r[3] && r[1] < yb
        });
    if rect_hit {
        return true;
    }
    let circles = &l.circles;
    let circle_hit = circles
        .x
        .iter()
        .zip(&circles.y)
        .zip(&circles.r)
        .zip(&circles.layer)
        .take(before.circles)
        .any(|(((x, y), rad), layer)| {
            let (x, y, rad) = (i64::from(*x), i64::from(*y), i64::from(*rad) + INK_PAD16);
            *layer >= CUE_LAYER
                && x - rad < r[2]
                && r[0] < x + rad
                && y - rad < r[3]
                && r[1] < y + rad
        });
    if circle_hit {
        return true;
    }
    let polylines = &l.polylines;
    polylines
        .start
        .iter()
        .zip(&polylines.len)
        .zip(&polylines.layer)
        .take(before.polylines)
        .any(|((start, len), layer)| {
            let (start, len) = (*start as usize, *len as usize);
            let xs = l
                .poly_x
                .get(start..start.saturating_add(len))
                .unwrap_or(&[]);
            let ys = l
                .poly_y
                .get(start..start.saturating_add(len))
                .unwrap_or(&[]);
            *layer >= CUE_LAYER
                && xs.windows(2).zip(ys.windows(2)).any(|(x, y)| match (x, y) {
                    ([x0, x1], [y0, y1]) => segment_hits((*x0, *y0), (*x1, *y1), r, INK_PAD16),
                    _ => false,
                })
        })
}

/// The most places [`candidate_places`] gives.
const PLACES: usize = 16;

/// The places tried for the figures, in order: right of the far end then left of it at its own
/// height, then the same one row above, one below, two above and two below; then centred above and below the far end,
/// one and two rows out; then centred above and below the middle of the line. Each is an anchor in
/// 1/16 pixel and an alignment; the vertical anchor is the top of the capitals.
fn candidate_places(from: (i32, i32), to: (i32, i32)) -> [((i32, i32), u8); PLACES] {
    let row = TEXT_OFFSET16 + i32::from(BLOCK_SIZE) * 16;
    let (tx, ty) = to;
    let (mx, my) = (
        i32::try_from((i64::from(from.0) + i64::from(to.0)) / 2).unwrap_or(tx),
        i32::try_from((i64::from(from.1) + i64::from(to.1)) / 2).unwrap_or(ty),
    );
    let up = |y: i32, rows: i32| y.saturating_add(rows.saturating_mul(row));
    let mut places = [((0, 0), ALIGN_LEFT); PLACES];
    let mut next = 0;
    for rows in [0, -1, 1, -2, 2] {
        for (x, align) in [
            (tx.saturating_add(TEXT_OFFSET16), ALIGN_LEFT),
            (tx.saturating_sub(TEXT_OFFSET_LEFT16), ALIGN_RIGHT),
        ] {
            if let Some(slot) = places.get_mut(next) {
                *slot = ((x, up(ty, rows)), align);
            }
            next += 1;
        }
    }
    for (x, y, rows) in [
        (tx, ty, -1_i32),
        (tx, ty, 1),
        (tx, ty, -2),
        (tx, ty, 2),
        (mx, my, -1),
        (mx, my, 1),
    ] {
        if let Some(slot) = places.get_mut(next) {
            // Centred above: a row (the figures and a gap) up per step; below: the first starts a
            // gap under the point.
            let y = if rows.is_negative() {
                up(y, rows)
            } else {
                up(y, rows).saturating_sub(i32::from(BLOCK_SIZE) * 16)
            };
            *slot = ((x, y), ALIGN_CENTRE);
        }
        next += 1;
    }
    places
}

/// Whether a box in whole pixels lies on the picture: within the width and below the top inset.
fn box_on_picture(proj: &Projection, b: &TextBounds) -> bool {
    b.x0 >= 0
        && b.x1 <= i32::try_from(proj.width).unwrap_or(i32::MAX)
        && b.y0 >= i32::try_from(proj.top_inset).unwrap_or(i32::MAX)
        && b.y1 <= i32::try_from(proj.height).unwrap_or(i32::MAX)
}

/// Draws the cues, in the order given: for each, the line, the tick across its far end and the
/// figures at the first place clear of other ink (see the module note). Nothing else is drawn for
/// a cue.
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
        let before = counts(l);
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
        let text = cue_text(
            cue.state,
            cue.predicted,
            cue.gap_tenths_nm,
            cue.required_tenths_nm,
        );
        let tick = tick_ends(from, to).unwrap_or((to, to));
        let own = [(from, to), tick];
        let place = candidate_places(from, to)
            .into_iter()
            .find(|(anchor, align)| {
                let bounds =
                    text_block_bounds_px(*anchor, BLOCK_SIZE, *align, text_str(&text).len(), 1, 0);
                box_on_picture(proj, &bounds) && !touches_ink(l, before, &bounds, own)
            });
        match place {
            Some((anchor, align)) => push_text(
                l,
                anchor,
                BLOCK_SIZE,
                align,
                colour,
                CUE_LAYER,
                text_str(&text),
            )?,
            None => {
                stats.figures_not_placed = stats.figures_not_placed.saturating_add(1);
            }
        }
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
            predicted: false,
            gap_tenths_nm: 32,
            required_tenths_nm: 40,
        }
    }

    // REQ: OA-DSP-157
    #[test]
    fn the_figures_are_tenths_with_the_state_letter_and_never_past_99_9() {
        let t = |s, g, r| text_str(&cue_text(s, false, g, r)).to_owned();
        assert_eq!(t(CueState::Normal, 32, 40), "3.2/4.0");
        assert_eq!(t(CueState::Caution, 32, 40), "C 3.2/4.0");
        assert_eq!(t(CueState::Alert, 32, 40), "W 3.2/4.0");
        assert_eq!(t(CueState::Normal, 0, 25), "0.0/2.5");
        assert_eq!(t(CueState::Normal, 9, 100), "0.9/10.0");
        assert_eq!(t(CueState::Normal, 999, 999), "99.9/99.9");
        assert_eq!(t(CueState::Alert, 1000, u16::MAX), "W 99.9/99.9");
        // An alert from the predicted gap alone is a `P`, and only an alert is.
        let p = |s, g, r| text_str(&cue_text(s, true, g, r)).to_owned();
        assert_eq!(p(CueState::Alert, 32, 40), "P 3.2/4.0");
        assert_eq!(p(CueState::Alert, 1000, u16::MAX), "P 99.9/99.9");
        assert_eq!(p(CueState::Caution, 32, 40), "C 3.2/4.0");
        assert_eq!(p(CueState::Normal, 32, 40), "3.2/4.0");
        assert_eq!(p(CueState::Alert, 999, 999).len(), TEXT_MAX_BYTES);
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
                over_capacity: 0,
                figures_not_placed: 0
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
        assert_eq!(l.texts.x, [to.0 + TEXT_OFFSET16]);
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
                over_capacity: 0,
                figures_not_placed: stats.figures_not_placed
            }
        );
        assert_eq!(l.polylines.len.len(), MAX_CUES);
        assert_eq!(l.lines.x0.len(), MAX_CUES);
        // Identical cues lie on one another, so later figures find no clear place: each cue has
        // its figures or is counted without them.
        assert_eq!(
            l.texts.x.len() + stats.figures_not_placed as usize,
            MAX_CUES
        );
        assert!(l.texts.x.len() < MAX_CUES);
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
        // Nor with room for the line and the tick and none for the figures.
        let mut no_text = list_new(ListCaps {
            texts: 0,
            ..CUE_CAPS
        })
        .unwrap();
        assert!(append_wake_cues(&mut no_text, &p, &[on]).is_err());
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

    use crate::core::list::{push_circle, push_rect};

    /// The figures of the cue the list ends with, as whole-pixel bounds.
    fn figures_bounds(l: &DisplayList, row: usize) -> TextBounds {
        text_block_bounds_px(
            (l.texts.x[row], l.texts.y[row]),
            l.texts.size[row],
            l.texts.align[row],
            l.texts.len[row] as usize,
            1,
            0,
        )
    }

    /// The far end of `cue(..)` on [`proj`], 1/16 pixel.
    fn far_end() -> (i32, i32) {
        let c = cue(CueState::Alert);
        project(&proj(), c.to_lat_e7, c.to_lon_e7).unwrap()
    }

    /// A block's row of text on the data block layer, `chars` wide, at pixel `(x, y)` and left aligned.
    fn block_row(l: &mut DisplayList, (x, y): (i32, i32), chars: usize) {
        let text = "X".repeat(chars);
        push_text(
            l,
            (x * 16, y * 16),
            BLOCK_SIZE,
            ALIGN_LEFT,
            palette::DIM_TEXT,
            crate::core::traffic::LAYER_BLOCK,
            &text,
        )
        .unwrap();
    }

    fn big_list() -> DisplayList {
        let mut caps = CUE_CAPS;
        caps.texts += 64;
        caps.text_bytes += 4096;
        caps.lines += 64;
        caps.rects += 8;
        caps.circles += 8;
        caps.polylines += 8;
        caps.poly_vertices += 64;
        list_new(caps).unwrap()
    }

    // The figures go to the first place whose bounds touch no ink and lie on the picture: right of
    // the far end when it is clear, and the next place when a data block's text is there.
    // REQ: OA-DSP-157
    #[test]
    fn the_figures_take_the_first_clear_place_and_never_overlap_a_block() {
        let p = proj();
        let to = far_end();
        // Clear: the first place, at the right.
        let mut l = big_list();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!(l.texts.x, [to.0 + TEXT_OFFSET16]);
        assert_eq!(l.texts.align, [ALIGN_LEFT]);
        // A block row where the right-hand figures would be: they go to the left, right aligned.
        let mut l = big_list();
        block_row(&mut l, (to.0 / 16 + 8, to.1 / 16), 12);
        let stats = append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!(stats.figures_not_placed, 0);
        assert_eq!(
            (l.texts.x[1], l.texts.align[1]),
            (to.0 - TEXT_OFFSET_LEFT16, ALIGN_RIGHT)
        );
        assert!(!boxes_overlap(
            &figures_bounds(&l, 0),
            &figures_bounds(&l, 1)
        ));
        // Blocks at both sides of the far end's row: the figures move to the next row up.
        let mut l = big_list();
        block_row(&mut l, (to.0 / 16 + 8, to.1 / 16), 12);
        block_row(&mut l, (to.0 / 16 - 8 - 130, to.1 / 16), 12);
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!(
            (l.texts.x[2], l.texts.align[2], l.texts.y[2]),
            (to.0 + TEXT_OFFSET16, ALIGN_LEFT, to.1 - 18 * 16)
        );
        for row in 0..2 {
            assert!(!boxes_overlap(
                &figures_bounds(&l, row),
                &figures_bounds(&l, 2)
            ));
        }
    }

    // A leader line, a symbol circle and a rectangle on the leader and block layers are ink to
    // keep clear of, as is another cue's figures; a line on a map layer below the cue is not.
    // REQ: OA-DSP-157
    #[test]
    fn leaders_symbols_and_other_cues_are_ink_and_map_lines_are_not() {
        let p = proj();
        let to = far_end();
        let right = (to.0 + TEXT_OFFSET16, to.1);
        let first = |l: &DisplayList| l.texts.x.last().copied().unwrap();
        // A leader across the right-hand place.
        let mut l = big_list();
        push_line(
            &mut l,
            (right.0 + 16, right.1 - 16 * 6),
            (right.0 + 16, right.1 + 16 * 20),
            palette::DIM_TEXT,
            crate::core::traffic::LAYER_LEADER,
        )
        .unwrap();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_ne!(first(&l), right.0);
        // A symbol circle there.
        let mut l = big_list();
        push_circle(
            &mut l,
            (right.0 + 16 * 10, right.1 + 16 * 4),
            16 * 6,
            palette::DIM_TEXT,
            crate::core::traffic::LAYER_SYMBOL,
        )
        .unwrap();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_ne!(first(&l), right.0);
        // A filled rectangle there.
        let mut l = big_list();
        push_rect(
            &mut l,
            (right.0 + 16 * 10, right.1),
            (right.0 + 16 * 20, right.1 + 16 * 8),
            palette::DIM_TEXT,
            crate::core::traffic::LAYER_BLOCK,
        )
        .unwrap();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_ne!(first(&l), right.0);
        // A polyline there.
        let mut l = big_list();
        begin_polyline_w(
            &mut l,
            palette::DIM_TEXT,
            crate::core::traffic::LAYER_LEADER,
            1,
        )
        .unwrap();
        push_vertex(&mut l, right.0 + 16 * 10, right.1 - 16 * 20).unwrap();
        push_vertex(&mut l, right.0 + 16 * 10, right.1 + 16 * 20).unwrap();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_ne!(first(&l), right.0);
        // A map line on a layer below the cue's does not count.
        let mut l = big_list();
        push_line(
            &mut l,
            (right.0 + 16, right.1 - 16 * 30),
            (right.0 + 16, right.1 + 16 * 30),
            palette::DIM_TEXT,
            crate::core::scene::LAYER_TEXT,
        )
        .unwrap();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!(first(&l), right.0);
        // Nor does a map polyline there.
        let mut l = big_list();
        let map = crate::core::scene::LAYER_TEXT;
        begin_polyline_w(&mut l, palette::DIM_TEXT, map, 1).unwrap();
        push_vertex(&mut l, right.0 + 16 * 10, right.1 - 16 * 20).unwrap();
        push_vertex(&mut l, right.0 + 16 * 10, right.1 + 16 * 20).unwrap();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!(first(&l), right.0);
        // The same cue twice: the second's figures are elsewhere and clear of the first's.
        let mut l = big_list();
        append_wake_cues(&mut l, &p, &[cue(CueState::Alert), cue(CueState::Alert)]).unwrap();
        assert_eq!(l.texts.x.len(), 2);
        assert!(!boxes_overlap(
            &figures_bounds(&l, 0),
            &figures_bounds(&l, 1)
        ));
    }

    // With no clear place the line and tick stay, the figures are dropped and the cue is counted;
    // a cue whose far end is at the right edge puts its figures at the left.
    // REQ: OA-DSP-157
    #[test]
    fn with_no_clear_place_the_figures_are_dropped_and_counted_and_the_edge_is_respected() {
        let p = proj();
        let mut l = big_list();
        push_rect(
            &mut l,
            (0, 0),
            (800 * 16, 600 * 16),
            palette::DIM_TEXT,
            crate::core::traffic::LAYER_BLOCK,
        )
        .unwrap();
        let stats = append_wake_cues(&mut l, &p, &[cue(CueState::Alert)]).unwrap();
        assert_eq!((stats.drawn, stats.figures_not_placed), (1, 1));
        assert_eq!(l.texts.x.len(), 0);
        assert_eq!(l.polylines.len.len(), 1);
        assert_eq!(l.lines.x0.len(), 1);
        // The far end 4 pixels from the right edge: the right-hand places do not fit.
        let mut c = cue(CueState::Normal);
        let x_of = |c: &CueMark| i64::from(project(&p, c.to_lat_e7, c.to_lon_e7).unwrap().0);
        let slope = {
            let mut probe = c;
            probe.to_lon_e7 += 10_000;
            x_of(&probe) - x_of(&c)
        };
        for _ in 0..4 {
            let shift = i32::try_from((796 * 16 - x_of(&c)) * 10_000 / slope).unwrap();
            c.to_lon_e7 += shift;
            c.from_lon_e7 += shift;
        }
        let at = project(&p, c.to_lat_e7, c.to_lon_e7).unwrap();
        assert!((at.0 / 16 - 796).abs() <= 1, "{at:?}");
        let mut l = big_list();
        let stats = append_wake_cues(&mut l, &p, &[c]).unwrap();
        assert_eq!((stats.drawn, stats.figures_not_placed), (1, 0));
        assert_eq!(l.texts.align[0], ALIGN_RIGHT);
        let b = figures_bounds(&l, 0);
        assert!(b.x1 <= 800 && b.x0 >= 0, "{b:?}");
    }

    // Segments and boxes: a crossing, a miss to the side, a point inside, a corner cut by a
    // diagonal that stays outside, and touching boxes that share no area.
    // REQ: OA-DSP-157
    #[test]
    fn segments_and_boxes_touch_only_where_they_share_ink() {
        let r = [0, 0, 160, 160];
        assert!(segment_hits((-16, 80), (176, 80), r, 0));
        assert!(segment_hits((80, 80), (400, 400), r, 0));
        assert!(!segment_hits((-16, -16), (-16, 400), r, 0));
        assert!(!segment_hits((-100, 60), (60, -100), r, 0));
        assert!(segment_hits((-100, 60), (60, -100), r, 80));
        assert!(!segment_hits((200, 0), (200, 160), r, 0));
        assert!(segment_hits((176, 0), (176, 160), r, 16));
        assert!(!segment_hits((177, 0), (177, 160), r, 16));
        let a = TextBounds {
            x0: 0,
            y0: 0,
            x1: 10,
            y1: 10,
        };
        let b = TextBounds {
            x0: 10,
            y0: 0,
            x1: 20,
            y1: 10,
        };
        let c = TextBounds {
            x0: 9,
            y0: 9,
            x1: 20,
            y1: 20,
        };
        assert!(!boxes_overlap(&a, &b));
        assert!(boxes_overlap(&a, &c));
        assert!(!boxes_overlap(
            &b,
            &TextBounds {
                x0: 0,
                y0: 10,
                x1: 20,
                y1: 20
            }
        ));
    }

    // The edges of a segment test: a segment that only touches the box's side shares ink, one that
    // stops short does not even when its line would cross the box, and a box wholly to one side
    // of a segment inside its extent does not.
    // REQ: OA-DSP-157
    #[test]
    fn a_segment_touches_a_box_at_its_edge_and_not_short_of_it() {
        let r = [0, 0, 160, 160];
        assert!(segment_hits((-100, 80), (0, 80), r, 0));
        assert!(segment_hits((160, 80), (260, 80), r, 0));
        assert!(segment_hits((80, -100), (80, 0), r, 0));
        assert!(segment_hits((80, 160), (80, 260), r, 0));
        assert!(!segment_hits((-100, 80), (-1, 80), r, 0));
        assert!(!segment_hits((161, 80), (260, 80), r, 0));
        assert!(!segment_hits((80, -100), (80, -1), r, 0));
        assert!(!segment_hits((80, 161), (80, 260), r, 0));
        // Short of the box, along a slope that would cross it.
        assert!(!segment_hits((-200, 70), (-100, 90), r, 0));
        assert!(!segment_hits((300, 70), (400, 90), r, 0));
        assert!(!segment_hits((70, -200), (90, -100), r, 0));
        assert!(!segment_hits((70, 300), (90, 400), r, 0));
        // A box on either side of a long diagonal, inside its extent.
        assert!(!segment_hits((0, 0), (400, 400), [200, 0, 260, 60], 0));
        assert!(!segment_hits((0, 0), (400, 400), [0, 200, 60, 260], 0));
        assert!(segment_hits((0, 0), (400, 400), [190, 190, 260, 260], 0));
        // A box whose only contact is one corner on the line, on either side of it.
        assert!(segment_hits((0, 0), (400, 400), [200, 100, 300, 200], 0));
        assert!(segment_hits((0, 0), (400, 400), [100, 200, 200, 300], 0));
        // The pad reaches the same distance on every side.
        assert!(segment_hits((-16, 0), (-16, 160), r, 16));
        assert!(segment_hits((176, 0), (176, 160), r, 16));
        assert!(segment_hits((0, -16), (160, -16), r, 16));
        assert!(segment_hits((0, 176), (160, 176), r, 16));
        assert!(!segment_hits((-17, 0), (-17, 160), r, 16));
        assert!(!segment_hits((0, -17), (160, -17), r, 16));
        assert!(!segment_hits((0, 177), (160, 177), r, 16));
    }

    // Whole-pixel boxes become sixteenths, each side by its own factor; boxes sharing only an
    // edge, on any side, do not overlap.
    // REQ: OA-DSP-157
    #[test]
    fn boxes_convert_to_sixteenths_and_adjacent_boxes_do_not_overlap() {
        let b = TextBounds {
            x0: 1,
            y0: 2,
            x1: 3,
            y1: 4,
        };
        assert_eq!(box16(&b), [16, 32, 48, 64]);
        let at = |x0, y0| TextBounds {
            x0,
            y0,
            x1: x0 + 10,
            y1: y0 + 10,
        };
        let m = at(50, 50);
        for (x, y) in [(40, 50), (60, 50), (50, 40), (50, 60), (40, 40), (60, 60)] {
            assert!(!boxes_overlap(&m, &at(x, y)), "{x} {y}");
        }
        for (x, y) in [(41, 50), (59, 50), (50, 41), (50, 59), (59, 59), (41, 41)] {
            assert!(boxes_overlap(&m, &at(x, y)), "{x} {y}");
            assert!(boxes_overlap(&at(x, y), &m), "{x} {y}");
        }
    }

    // A rectangle and a circle are ink to the sixteenth of a pixel, on every side, and only on the
    // cue's layer and above.
    // REQ: OA-DSP-157
    #[test]
    fn a_rectangle_and_a_circle_are_ink_to_the_sixteenth_of_a_pixel_on_every_side() {
        // The candidate is 100,100 to 120,110 pixels: 1600,1600 to 1920,1760 in sixteenths. Each
        // shape is a square 128 wide (a circle of radius 48 with its pixel of reach).
        let candidate = TextBounds {
            x0: 100,
            y0: 100,
            x1: 120,
            y1: 110,
        };
        let far = [((-9999, -9999), (-9999, -9999)); 2];
        let hits = |circle: bool, layer: u8, x0: i32, y0: i32| {
            let mut l = big_list();
            if circle {
                push_circle(&mut l, (x0 + 64, y0 + 64), 48, palette::DIM_TEXT, layer).unwrap();
            } else {
                push_rect(
                    &mut l,
                    (x0, y0),
                    (x0 + 128, y0 + 128),
                    palette::DIM_TEXT,
                    layer,
                )
                .unwrap();
            }
            touches_ink(&l, counts(&l), &candidate, far)
        };
        let block = crate::core::traffic::LAYER_BLOCK;
        for circle in [false, true] {
            // Touching on each side is not ink; a sixteenth in is.
            for (x, y) in [
                (1600 - 128, 1600),
                (1920, 1600),
                (1600, 1600 - 128),
                (1600, 1760),
            ] {
                assert!(!hits(circle, block, x, y), "{circle} {x} {y}");
            }
            for (x, y) in [
                (1600 - 127, 1600),
                (1919, 1600),
                (1600, 1600 - 127),
                (1600, 1759),
            ] {
                assert!(hits(circle, block, x, y), "{circle} {x} {y}");
            }
            // Clear of it on every side and corner.
            for (x, y) in [
                (0, 1600),
                (4000, 1600),
                (1600, 0),
                (1600, 4000),
                (0, 0),
                (4000, 0),
                (0, 4000),
                (4000, 4000),
            ] {
                assert!(!hits(circle, block, x, y), "{circle} {x} {y}");
            }
            // On a map layer it is not ink.
            assert!(!hits(circle, crate::core::scene::LAYER_TEXT, 1600, 1600));
        }
    }

    // The sixteen places, in order, for a line whose ends do not make round numbers.
    // REQ: OA-DSP-157
    #[test]
    fn the_sixteen_places_are_in_order() {
        let row = TEXT_OFFSET16 + 160;
        let (from, to) = ((1001, 2001), (3000, 3400));
        let (mx, my) = (2000, 2700);
        let mut want = Vec::new();
        for rows in [0, -1, 1, -2, 2] {
            want.push(((to.0 + TEXT_OFFSET16, to.1 + rows * row), ALIGN_LEFT));
            want.push(((to.0 - TEXT_OFFSET_LEFT16, to.1 + rows * row), ALIGN_RIGHT));
        }
        want.push(((to.0, to.1 - row), ALIGN_CENTRE));
        want.push(((to.0, to.1 + row - 160), ALIGN_CENTRE));
        want.push(((to.0, to.1 - 2 * row), ALIGN_CENTRE));
        want.push(((to.0, to.1 + 2 * row - 160), ALIGN_CENTRE));
        want.push(((mx, my - row), ALIGN_CENTRE));
        want.push(((mx, my + row - 160), ALIGN_CENTRE));
        assert_eq!(candidate_places(from, to).to_vec(), want);
    }

    // The figures' box may touch each edge of the map area and not pass it: 800 by 600 with 30 px on top.
    // Break: leave out one edge.
    // REQ: OA-DSP-157
    #[test]
    fn the_figures_fit_the_map_area_to_the_pixel_on_every_side() {
        for (x0, y0, x1, y1, fits) in [
            (0, 30, 800, 600, true),
            (-1, 30, 800, 600, false),
            (0, 29, 800, 600, false),
            (0, 30, 801, 600, false),
            (0, 30, 800, 601, false),
        ] {
            let b = TextBounds { x0, y0, x1, y1 };
            assert_eq!(box_on_picture(&proj(), &b), fits, "{b:?}");
        }
    }

    // A cue whose ends fall on one place has no direction for a tick: its figures alone say the state.
    // Break: draw a tick of no length.
    // REQ: OA-DSP-157
    #[test]
    fn a_cue_of_no_length_has_its_figures_and_no_tick() {
        let mut c = cue(CueState::Alert);
        (c.to_lat_e7, c.to_lon_e7) = (c.from_lat_e7, c.from_lon_e7);
        let mut l = list();
        let stats = append_wake_cues(&mut l, &proj(), &[c]).unwrap();
        assert_eq!((stats.drawn, stats.figures_not_placed), (1, 0));
        assert!(l.lines.x0.is_empty());
        assert_eq!(text_of(&l, 0), "W 3.2/4.0");
    }
}
