//! Class: core (RULESET B1, B7). Where each part of the scope is in the last frame drawn, for the page's guide
//! layer (OA-DEMO-017). The page draws the guide itself, over the canvas; nothing here draws, so no frame and no
//! digest depends on it. Positions that move (the data blocks, their rows and leader lines, the history dots)
//! are read back from the frame's display list, where the label placement has put them; the fixed parts are read
//! from the map and the screen's own constants.
//!
//! The answer is lines of text, one mark each: `kind x y w h ax ay text`, all pixels of the 960 by 960 frame. The
//! box is `x y w h` and `ax ay` is the point a label points at; `text` is what is known of the mark, which is
//! the rest of the line.

extern crate alloc;
use super::{
    block_places, text_at, text_bounds, DemoEngine, LabelBounds, MapKind, DEMO_CONSOLE_TOP_PX,
};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::{
    alert_list,
    list::DisplayList,
    project::project,
    safety::LAYER_BANNER,
    traffic::{on_map, Ownership, LAYER_BLOCK},
};

/// The pixels between the rows of a data block.
const ROW_PITCH_PX: i32 = 14;
/// Rows of a data block, the most the guide follows.
const MAX_ROWS: usize = 5;
/// The status lines sit at this x, pixels, and from this row to this row.
const STATUS_X_PX: i32 = 8;
const STATUS_TOP_PX: i32 = 18;
const STATUS_BOTTOM_PX: i32 = 116;
/// The entry line, the answer and the line before it sit at this row and below.
const ENTRY_TOP_PX: i32 = 842;
/// Marks of one kind the guide offers, the farthest from the middle of the scope first, where the traffic is
/// thinnest: the page labels one or two.
const MAX_FIXES: usize = 6;
const MAX_AIRWAYS: usize = 4;
/// A fix or airway nearer than this to the edge of the map is not offered, pixels.
const EDGE_PX: i32 = 24;

/// A box in pixels.
fn bounds_of(rows: &[LabelBounds]) -> Option<LabelBounds> {
    let first = rows.first()?;
    Some(rows.iter().fold(*first, |a, b| LabelBounds {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }))
}

/// One mark: its kind, its box, the point it labels and its text.
fn mark(kind: &str, b: LabelBounds, at: (i32, i32), text: &str) -> String {
    format!(
        "{kind} {} {} {} {} {} {} {text}\n",
        b.x0,
        b.y0,
        b.x1 - b.x0,
        b.y1 - b.y0,
        at.0,
        at.1
    )
}

/// A point as a box of no size.
fn at_point(p: (i32, i32)) -> LabelBounds {
    LabelBounds {
        x0: p.0,
        y0: p.1,
        x1: p.0,
        y1: p.1,
    }
}

/// Whether the text `offset` rows under the first of a block, as (layer, x, y), is the next row of that block: of
/// the block's layer, at its left edge and one row pitch (in sixteenths of a pixel) under the one before, and
/// within the most rows the guide follows.
fn row_follows(
    offset: usize,
    text: (Option<u8>, Option<i32>, Option<i32>),
    first: (i32, i32),
) -> bool {
    offset < MAX_ROWS
        && text.0 == Some(LAYER_BLOCK)
        && text.1 == Some(first.0)
        && text.2
            == i32::try_from(offset)
                .ok()
                .map(|k| first.1 + k * ROW_PITCH_PX * 16)
}

/// Whether a point is in the part of the map the guide labels, away from the edges of the screen.
fn inside(p: (i32, i32), top: i32, bottom: i32, width: i32) -> bool {
    p.0 > EDGE_PX && p.0 < width - EDGE_PX && p.1 > top && p.1 < bottom
}

/// Whether both ends of a piece of a line are inside.
fn segment_inside(p: (i32, i32), q: (i32, i32), top: i32, bottom: i32, width: i32) -> bool {
    inside(p, top, bottom, width) && inside(q, top, bottom, width)
}

/// What a row of a data block says, by its place and its text. Row 1 is the callsign, row 2 the altitude; of the
/// rest, the line of the computer ID and the ground speed is three characters, a space and three more, the code
/// line is four digits, the destination of the ERAM look's block is four letters, and any other is the state tags.
fn row_kind(index: usize, text: &str) -> &'static str {
    let speed = text.len() == 7
        && text.as_bytes().get(3) == Some(&b' ')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-');
    match index {
        0 => "callsign",
        1 => "altitude",
        _ if speed => "speed",
        _ if text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()) => "code",
        _ if index >= 3 && text.len() == 4 && text.bytes().all(|b| b.is_ascii_uppercase()) => {
            "destination"
        }
        _ => "tags",
    }
}

impl DemoEngine {
    /// The marks of the last frame drawn, see the module's text. Empty before a frame is drawn.
    pub fn guide_marks(&self) -> String {
        let list = &self.display_list;
        let mut out = String::new();
        self.guide_screen(list, &mut out);
        self.guide_toolbar(&mut out);
        self.guide_blocks(list, &mut out);
        self.guide_map(&mut out);
        out
    }

    /// The text of the last frame drawn, one string a row, in the order they were drawn.
    pub fn frame_texts(&self) -> Vec<String> {
        let list = &self.display_list;
        (0..list.texts.x.len())
            .map(|n| String::from(text_at(list, n)))
            .collect()
    }

    /// The place of each text of the last frame drawn, in pixels, in the order they were drawn.
    pub fn frame_text_places(&self) -> Vec<(i32, i32)> {
        let list = &self.display_list;
        (0..list.texts.x.len())
            .map(|n| {
                (
                    list.texts.x.get(n).copied().unwrap_or(0) / 16,
                    list.texts.y.get(n).copied().unwrap_or(0) / 16,
                )
            })
            .collect()
    }

    /// The height of the header band of the last frame drawn, pixels: the map starts under it.
    pub fn frame_header_px(&self) -> u32 {
        self.header_px()
    }

    /// The alignment of each text of the last frame drawn (0 left, 1 centre, 2 right), in the order they were drawn.
    pub fn frame_text_aligns(&self) -> Vec<u8> {
        self.display_list.texts.align.clone()
    }

    /// The size of each text of the last frame drawn, pixels, in the order they were drawn.
    pub fn frame_text_sizes(&self) -> Vec<u8> {
        self.display_list.texts.size.clone()
    }

    /// The toolbar's band and each of its controls, with what a keyboard types for the control. Nothing when it is off.
    fn guide_toolbar(&self, out: &mut String) {
        let bar = &self.bar;
        if bar.height <= 0 {
            return;
        }
        let at = |r: [i32; 4]| LabelBounds {
            x0: r[0],
            y0: r[1],
            x1: r[2],
            y1: r[3],
        };
        let band = at(bar.band());
        let word = if self.toolbar.mode == oa_display::core::toolbar::Mode::Open {
            "open"
        } else {
            "folded"
        };
        out.push_str(&mark("toolbar", band, (band.x1, band.y1), word));
        for item in &bar.items {
            if let Some(control) = item.control {
                let b = at(item.rect);
                let line = control.line(&self.toolbar, self.position.range_nm);
                out.push_str(&mark("control", b, (b.x0, b.y1), &line));
            }
        }
    }

    /// The status block, the alert list and the entry line.
    fn guide_screen(&self, list: &DisplayList, out: &mut String) {
        let rows_where = |keep: &dyn Fn(i32, i32, i32) -> bool| -> Vec<LabelBounds> {
            (0..list.texts.x.len())
                .filter(|&n| {
                    list.texts.layer.get(n) == Some(&LAYER_BANNER)
                        && !text_at(list, n).is_empty()
                        && keep(
                            list.texts.x.get(n).copied().unwrap_or(0) / 16,
                            list.texts.y.get(n).copied().unwrap_or(0) / 16,
                            i32::from(list.texts.align.get(n).copied().unwrap_or(0)),
                        )
                })
                .map(|n| text_bounds(list, n, n + 1))
                .collect()
        };
        // The status rows stand in the header band, which grows with the text size.
        let status_bottom = STATUS_BOTTOM_PX.max(i32::try_from(self.header_px()).unwrap_or(0));
        let left =
            |x: i32, y: i32, _| x == STATUS_X_PX && (STATUS_TOP_PX..=status_bottom).contains(&y);
        if let Some(b) = bounds_of(&rows_where(&left)) {
            out.push_str(&mark("status", b, (b.x1, (b.y0 + b.y1) / 2), ""));
        }
        if self.look == oa_display::core::eram::Look::Eram {
            // The banner stands where the list stood: the box it was drawn in, or the place it comes to.
            let b = self.banner_box.map_or(
                (
                    super::BANNER_LEFT_PX,
                    self.header_px() as i32 + super::BANNER_GAP_PX,
                ),
                |b| (b[0], b[1]),
            );
            let live = self.banner_box.is_some();
            let (w, h) = self
                .banner_box
                .map_or((150, 2 * ROW_PITCH_PX), |b| (b[2] - b[0], b[3] - b[1]));
            let bounds = LabelBounds {
                x0: b.0,
                y0: b.1,
                x1: b.0 + w,
                y1: b.1 + h,
            };
            out.push_str(&mark(
                "alerts",
                bounds,
                (bounds.x1, (bounds.y0 + bounds.y1) / 2),
                if live { "live" } else { "idle" },
            ));
            let entry = |x: i32, y: i32, _| x == STATUS_X_PX && y >= ENTRY_TOP_PX;
            if let Some(b) = bounds_of(&rows_where(&entry)) {
                out.push_str(&mark("entry", b, (b.x1, (b.y0 + b.y1) / 2), ""));
            }
            return;
        }
        let right_x = i32::try_from(self.frame_spec.width).unwrap_or(0) - alert_list::MARGIN_PX;
        let right = |x: i32, y: i32, _| x == right_x && y >= super::CA_LIST_TOP_PX;
        match bounds_of(&rows_where(&right)) {
            Some(b) => out.push_str(&mark("alerts", b, (b.x0, (b.y0 + b.y1) / 2), "live")),
            None => {
                let b = LabelBounds {
                    x0: right_x - 150,
                    y0: super::CA_LIST_TOP_PX,
                    x1: right_x,
                    y1: super::CA_LIST_TOP_PX + 2 * ROW_PITCH_PX,
                };
                out.push_str(&mark("alerts", b, (b.x0, (b.y0 + b.y1) / 2), "idle"));
            }
        }
        let entry = |x: i32, y: i32, _| x == STATUS_X_PX && y >= ENTRY_TOP_PX;
        if let Some(b) = bounds_of(&rows_where(&entry)) {
            out.push_str(&mark("entry", b, (b.x1, (b.y0 + b.y1) / 2), ""));
        }
    }

    /// Each aircraft's data block, its rows, its leader line and a history dot.
    fn guide_blocks(&self, list: &DisplayList, out: &mut String) {
        let block_rows: Vec<usize> = (0..list.texts.x.len())
            .filter(|&n| list.texts.layer.get(n) == Some(&LAYER_BLOCK))
            .collect();
        for (view, &(lat, lon)) in self.target_views.iter().zip(&self.target_positions) {
            let Some((cx, cy)) =
                project(&self.projection, lat, lon).filter(|_| on_map(&self.projection, lat, lon))
            else {
                continue;
            };
            let history = self
                .histories
                .iter()
                .find(|h| h.present && h.address == view.address);
            let label = oa_display::core::alert_markers::identity_label(
                &history.map_or([0; 8], |h| h.callsign),
                view.address,
            );
            let label = oa_display::core::text::text_str(&label);
            let Some(&first) = block_rows.iter().find(|&&n| {
                let text = text_at(list, n);
                text == label || text.strip_prefix(label) == Some("*")
            }) else {
                continue;
            };
            let (x0, y0) = (
                list.texts.x.get(first).copied().unwrap_or(0),
                list.texts.y.get(first).copied().unwrap_or(0),
            );
            let rows = 1
                + (1..MAX_ROWS)
                    .take_while(|&n| {
                        row_follows(
                            n,
                            (
                                list.texts.layer.get(first + n).copied(),
                                list.texts.x.get(first + n).copied(),
                                list.texts.y.get(first + n).copied(),
                            ),
                            (x0, y0),
                        )
                    })
                    .count();
            let end = first + rows;
            let b = text_bounds(list, first, end);
            let limited = self
                .ownership
                .iter()
                .any(|o| o.address == view.address && o.owner == Ownership::NotOwned);
            let centre = (cx / 16, cy / 16);
            out.push_str(&mark(
                "block",
                b,
                centre,
                if limited { "limited" } else { "full" },
            ));
            for n in first..end {
                out.push_str(&mark(
                    "row",
                    text_bounds(list, n, n + 1),
                    centre,
                    row_kind(n - first, text_at(list, n)),
                ));
            }
            let line = block_places::leader_line((cx, cy), [b.x0, b.y0, b.x1, b.y1]);
            if line.0 != line.1 {
                let (p, q) = (
                    (line.0 .0 / 16, line.0 .1 / 16),
                    (line.1 .0 / 16, line.1 .1 / 16),
                );
                let rect = LabelBounds {
                    x0: p.0.min(q.0),
                    y0: p.1.min(q.1),
                    x1: p.0.max(q.0),
                    y1: p.1.max(q.1),
                };
                out.push_str(&mark(
                    "leader",
                    rect,
                    ((p.0 + q.0) / 2, (p.1 + q.1) / 2),
                    "",
                ));
            }
            // The report before the newest: the first dot of the history trail.
            let dot = history.and_then(|h| {
                let n = usize::from(h.len).checked_sub(2)?;
                project(&self.projection, *h.lat.get(n)?, *h.lon.get(n)?)
            });
            if let Some((dx, dy)) = dot {
                out.push_str(&mark(
                    "trail",
                    at_point((dx / 16, dy / 16)),
                    (dx / 16, dy / 16),
                    "",
                ));
            }
        }
    }

    /// The ring, the other half, the handoff points, the fixes and the airways.
    fn guide_map(&self, out: &mut String) {
        let MapKind::Custom(data) = &self.map else {
            return;
        };
        let px = |lat: i32, lon: i32| {
            on_map(&self.projection, lat, lon)
                .then(|| project(&self.projection, lat, lon))
                .flatten()
                .map(|(x, y)| (x / 16, y / 16))
        };
        let top = i32::try_from(self.projection.top_inset).unwrap_or(0) + EDGE_PX;
        let bottom = i32::try_from(DEMO_CONSOLE_TOP_PX).unwrap_or(0) - EDGE_PX;
        let width = i32::try_from(self.frame_spec.width).unwrap_or(0);
        let wholly = |p: (i32, i32), q: (i32, i32)| segment_inside(p, q, top, bottom, width);
        // The longest piece of a line that is wholly inside, as its middle.
        let longest = |lines: &[&[(i32, i32)]]| -> Vec<(i32, (i32, i32))> {
            let mut found = Vec::new();
            for line in lines {
                for pair in line.windows(2) {
                    if let [a, b] = *pair {
                        if let (Some(p), Some(q)) = (px(a.0, a.1), px(b.0, b.1)) {
                            if wholly(p, q) {
                                let len = (p.0 - q.0).abs() + (p.1 - q.1).abs();
                                found.push((len, ((p.0 + q.0) / 2, (p.1 + q.1) / 2)));
                            }
                        }
                    }
                }
            }
            found.sort_by_key(|row| core::cmp::Reverse(row.0));
            found
        };
        if let Some(&(_, at)) = longest(&[&self.sector_ring]).first() {
            out.push_str(&mark("ring", at_point(at), at, ""));
        }
        if let Some((lat, lon, name)) = &data.neighbour {
            if let Some(at) = px(*lat, *lon) {
                out.push_str(&mark("neighbour", at_point(at), at, name));
            }
        }
        for (lat, lon, name, ours) in &data.boundary {
            if let Some(at) = px(*lat, *lon) {
                let state = if *ours { "ours" } else { "other" };
                out.push_str(&mark(
                    "handoff",
                    at_point(at),
                    at,
                    &format!("{state} {name}"),
                ));
            }
        }
        let centre = (width / 2, (top + bottom) / 2);
        let mut fixes: Vec<(i32, (i32, i32), &str)> = data
            .fixes
            .iter()
            .filter_map(|(lat, lon, name)| {
                let at = px(*lat, *lon).filter(|&p| inside(p, top, bottom, width))?;
                Some((
                    (at.0 - centre.0).abs() + (at.1 - centre.1).abs(),
                    at,
                    name.as_str(),
                ))
            })
            .collect();
        fixes.sort_by_key(|row| (core::cmp::Reverse(row.0), row.2));
        for (_, at, name) in fixes.into_iter().take(MAX_FIXES) {
            out.push_str(&mark("fix", at_point(at), at, name));
        }
        let lines: Vec<&[(i32, i32)]> = data.airways.iter().map(Vec::as_slice).collect();
        for (_, at) in longest(&lines).into_iter().take(MAX_AIRWAYS) {
            out.push_str(&mark("airway", at_point(at), at, ""));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{inside, row_follows, row_kind, segment_inside, EDGE_PX, MAX_ROWS};
    use oa_display::core::traffic::LAYER_BLOCK;

    // REQ: OA-DEMO-017
    #[test]
    fn a_row_belongs_to_a_block_by_layer_edge_pitch_and_count() {
        let b = LAYER_BLOCK;
        // The second row is one pitch of 14 pixels (224 sixteenths) under the first, the third two.
        assert!(row_follows(
            1,
            (Some(b), Some(100), Some(1_000 + 224)),
            (100, 1_000)
        ));
        assert!(row_follows(
            2,
            (Some(b), Some(100), Some(1_000 + 448)),
            (100, 1_000)
        ));
        assert!(!row_follows(
            1,
            (Some(b + 1), Some(100), Some(1_224)),
            (100, 1_000)
        ));
        assert!(!row_follows(
            1,
            (None, Some(100), Some(1_224)),
            (100, 1_000)
        ));
        assert!(!row_follows(
            1,
            (Some(b), Some(101), Some(1_224)),
            (100, 1_000)
        ));
        assert!(!row_follows(
            1,
            (Some(b), Some(100), Some(1_225)),
            (100, 1_000)
        ));
        assert!(!row_follows(1, (Some(b), Some(100), None), (100, 1_000)));
        // The most rows followed.
        let at = |n: usize| {
            (
                Some(b),
                Some(100),
                Some(1_000 + 224 * i32::try_from(n).unwrap()),
            )
        };
        assert!(row_follows(MAX_ROWS - 1, at(MAX_ROWS - 1), (100, 1_000)));
        assert!(!row_follows(MAX_ROWS, at(MAX_ROWS), (100, 1_000)));
    }

    // REQ: OA-DEMO-017
    #[test]
    fn a_piece_of_a_line_is_labelled_only_when_both_its_ends_are_inside() {
        let (top, bottom, width) = (160, 640, 1_280);
        let (a, b, out) = ((300, 300), (900, 500), (5, 300));
        assert!(segment_inside(a, b, top, bottom, width));
        assert!(!segment_inside(a, out, top, bottom, width));
        assert!(!segment_inside(out, b, top, bottom, width));
        assert!(!segment_inside(out, out, top, bottom, width));
    }

    // REQ: OA-DEMO-017
    #[test]
    fn a_point_is_inside_only_clear_of_each_edge_of_the_labelled_part_of_the_map() {
        let (top, bottom, width) = (160, 640, 1_280);
        assert!(inside((640, 400), top, bottom, width));
        for p in [
            (EDGE_PX, 400),
            (width - EDGE_PX, 400),
            (640, top),
            (640, bottom),
            (0, 400),
            (width, 400),
            (640, 0),
            (640, 700),
        ] {
            assert!(!inside(p, top, bottom, width), "{p:?}");
        }
        for p in [
            (EDGE_PX + 1, 400),
            (width - EDGE_PX - 1, 400),
            (640, top + 1),
            (640, bottom - 1),
        ] {
            assert!(inside(p, top, bottom, width), "{p:?}");
        }
    }

    // REQ: OA-DEMO-017
    #[test]
    fn a_row_is_named_by_its_place_and_its_shape() {
        assert_eq!(row_kind(0, "UAL123"), "callsign");
        assert_eq!(row_kind(1, "350"), "altitude");
        assert_eq!(row_kind(2, "A1B 450"), "speed");
        assert_eq!(row_kind(2, "A-B 450"), "speed");
        assert_eq!(row_kind(2, "AB- 45-"), "speed");
        // Seven characters with no space in the fourth place, a space but not seven characters, and a character
        // that is neither a letter, a digit, a space nor a dash are not the speed line.
        assert_eq!(row_kind(2, "A1B4500"), "tags");
        assert_eq!(row_kind(2, "A1B 45"), "tags");
        assert_eq!(row_kind(2, "A1B 4500"), "tags");
        assert_eq!(row_kind(2, "A1! 450"), "tags");
        assert_eq!(row_kind(3, "1234"), "code");
        assert_eq!(row_kind(3, "12A4"), "tags");
        assert_eq!(row_kind(3, "CA"), "tags");
    }
}
