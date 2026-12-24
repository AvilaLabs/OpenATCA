//! The weather layer (**core**, B1; OA-DSP-187 to OA-DSP-192): one filled rectangle for each
//! cell the frame carries, in the colour of its level, and the row that says how old the weather
//! is and what its levels are. From plain values: no cell type of the engine is known here.
//!
//! **Draw order.** Every rectangle is on [`WX_LAYER`], the lowest layer, and the rasterizer draws
//! a layer's rectangles before its circles, polylines, lines and text and the layers in
//! ascending order, so the weather is under every map line, every label, every target, data
//! block and alert, and a pixel any of them touches is theirs (OA-DSP-190). The rows of text and
//! the legend swatches are on [`WX_TEXT_LAYER`], under the targets and above the map's rings.
//!
//! **Colours.** Palette entries 16 to 21 ([`palette::WX_1`] to [`palette::WX_6`]) are one ramp
//! from blue-grey to teal, every step lighter than the one before; the legend says which is
//! which, and a level is a number in the legend as well as a step of the ramp.
//!
//! **No data is never blank.** Blank map is air the product saw and gave no level for. Whatever has
//! no weather data has the no-coverage pattern: lines [`PATTERN_PX`] pixels apart in the
//! no-coverage colour, inside a no-coverage cell whose edges may be out of sight, over what the
//! view shows past the area the cells speak for, and over the whole map while the layer has no
//! cells to show (OA-DSP-187). A cell of no coverage that cannot be drawn fails the drawing of all of
//! them, so the map is marked all over instead. What stays blank without data is what the engine
//! itself takes for data, the same at any range: a strip up to 4 points of the product wide (2.4
//! NM), or a round gap of up to 32 points, 6 across (3.6 NM). A gap that holds a square of 5 by 5
//! points is never blank (OA-WX-018).
//!
//! No allocation: the rows are reserved by [`weather_caps`] when the display is given room for
//! weather, and a cell of a level past that room is not drawn and is counted. A call that fails
//! takes back what it had put in the list, so the picture without it is still drawn (OA-DSP-191).

use crate::core::list::{push_rect, push_text, DisplayError, DisplayList, ListCaps, ALIGN_RIGHT};
use crate::core::palette::{self, ALERT, DIM_TEXT, TEXT};
use crate::core::project::{project, unproject, Projection};
use crate::core::scene::LAYER_RING;
use crate::core::text::{text_new, text_push_dec, text_push_str, text_str, TextBuf};
use crate::core::traffic::LAYER_TRAIL;

/// The layer of the rectangles: the lowest, under everything.
pub const WX_LAYER: u8 = LAYER_RING;
/// The layer of the legend and the age row: the trail layer, under the leaders, symbols and data blocks.
pub const WX_TEXT_LAYER: u8 = LAYER_TRAIL;
/// Text size of the legend digits and the age row, pixels.
pub const WX_TEXT_SIZE: u8 = 9;
/// The side of a legend swatch, pixels.
pub const WX_SWATCH_PX: i32 = 10;
/// Pixels from the right edge, and from the bottom edge to the age row.
pub const WX_MARGIN_PX: i32 = 8;
/// The most bytes the age row or notice may take.
pub const WX_TEXT_BYTES: usize = 192;

/// The mode of a layer as the frame states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WxMode {
    /// Levels 2, 4 and 6.
    EnRoute,
    /// Levels 1 to 6.
    Terminal,
}

/// Whether the layer holds weather, as the frame states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WxState {
    None,
    Current,
    Stale,
}

/// The level of a cell the product has no value for: not clear sky (OA-DSP-187).
pub const NO_COVERAGE: u8 = 7;
/// The rectangles the legend takes: six swatches and the four edges of the no-coverage swatch.
pub const LEGEND_RECTS: usize = 10;
/// What an outlined cell costs in rectangles: its four edges, each a rectangle a pixel thick.
pub const OUTLINE_RECTS: usize = 4;

/// The spacing of the lines of the no-coverage pattern, pixels. Ours: a scope of 1200 pixels has 25
/// of them across, so the smallest picture still shows it.
pub const PATTERN_PX: i32 = 48;
const PATTERN: i32 = PATTERN_PX * 16;
/// The thickness of an outline or a pattern line, sixteenths of a pixel.
const PX: i32 = 16;
/// The stretches of pattern one line of it may be in outside the cells' area: that area is one
/// piece of the globe, and cuts a line in two.
const STRETCHES: usize = 3;

/// The area the cells speak for: corners in 1e-7 degree.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WxExtent {
    pub south_e7: i32,
    pub west_e7: i32,
    pub north_e7: i32,
    pub east_e7: i32,
}

impl WxExtent {
    fn holds(&self, (lat, lon): (i32, i32)) -> bool {
        (self.south_e7..=self.north_e7).contains(&lat)
            && (self.west_e7..=self.east_e7).contains(&lon)
    }
}

/// One rectangle: corners in 1e-7 degree, its level 1 to 6 or [`NO_COVERAGE`].
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WxCell {
    pub south_e7: i32,
    pub west_e7: i32,
    pub north_e7: i32,
    pub east_e7: i32,
    pub level: u8,
}

/// The header of the layer as the frame states it. `text` is drawn as it is.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WxHeader<'a> {
    pub mode: WxMode,
    pub state: WxState,
    /// The last file the engine was offered was refused.
    pub refused: bool,
    /// The window lies wholly outside the product's grid.
    pub outside: bool,
    /// Cells the engine left out for want of room.
    pub not_sent: u32,
    pub text: &'a str,
}

/// What a call drew and did not.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WxStats {
    pub drawn: u32,
    /// Cells wholly outside the picture.
    pub off_picture: u32,
    /// Cells with a corner the projection cannot place, or a level that is not 1 to 7.
    pub unplaced: u32,
    /// Cells past the room the list was given.
    pub no_room: u32,
}

/// The stretches of pattern outside the cells' area that a picture of `width` by `height` pixels may
/// need: the room of the table [`lay_pattern`] fills.
pub fn pattern_room(width: u32, height: u32) -> usize {
    let across = |px: u32| px.div_ceil(PATTERN_PX.unsigned_abs()) as usize + 1;
    (across(width) + across(height)).saturating_mul(STRETCHES)
}

/// The rows the pattern can need: outside the cells' area its stretches, and inside no-coverage
/// cells at most four for each square of it, as only a cell wider and taller than a square has
/// lines inside and the cells do not overlap.
fn pattern_rects(width: u32, height: u32) -> usize {
    let square = u64::from(PATTERN_PX.unsigned_abs()).pow(2);
    let squares = (u64::from(width) * u64::from(height)).div_ceil(square);
    let lines = u32::try_from(squares * 4).unwrap_or(u32::MAX);
    (lines as usize).saturating_add(pattern_room(width, height))
}

/// The rows `cells` rectangles, the no-coverage pattern on a picture of `width` by `height` pixels
/// and the legend and the age row can need: a cell of a level is one rectangle, one of no coverage
/// four (its edges), so the room is that of the worst case.
pub fn weather_caps(cells: usize, width: u32, height: u32) -> ListCaps {
    ListCaps {
        lines: 0,
        rects: cells
            .saturating_mul(OUTLINE_RECTS)
            .saturating_add(pattern_rects(width, height))
            .saturating_add(LEGEND_RECTS),
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        // Six digits, the no-coverage label, the age row and the count of cells not drawn.
        texts: 9,
        text_bytes: 12 + 2 * WX_TEXT_BYTES,
    }
}

/// The palette entry of a level 1 to 6, or of no coverage.
pub const fn level_colour(level: u8) -> Option<u8> {
    if matches!(level, 1..=6) {
        Some(palette::WX_1 + level - 1)
    } else if level == NO_COVERAGE {
        Some(palette::WX_NOCOV)
    } else {
        None
    }
}

/// Where a cell lands on the picture.
enum Place {
    /// The pixel box in sixteenths: `x0, y0, x1, y1`.
    Box(i32, i32, i32, i32),
    /// Wholly outside the picture.
    Off,
    /// A corner the projection cannot place.
    Unplaced,
}

fn place(proj: &Projection, c: &WxCell) -> Place {
    let (w, h) = (i64::from(proj.width) * 16, i64::from(proj.height) * 16);
    let top = i64::from(proj.top_inset) * 16;
    // The four corners: the projection can turn a latitude and longitude rectangle a little, so
    // the rectangle is the bounds of all four.
    let (Some(a), Some(b), Some(nw), Some(se)) = (
        project(proj, c.south_e7, c.west_e7),
        project(proj, c.north_e7, c.east_e7),
        project(proj, c.north_e7, c.west_e7),
        project(proj, c.south_e7, c.east_e7),
    ) else {
        return Place::Unplaced;
    };
    let xs = [a.0, b.0, nw.0, se.0];
    let ys = [a.1, b.1, nw.1, se.1];
    let (x0, x1) = (
        xs.iter().copied().min().unwrap_or(0),
        xs.iter().copied().max().unwrap_or(0),
    );
    let (y0, y1) = (
        ys.iter().copied().min().unwrap_or(0),
        ys.iter().copied().max().unwrap_or(0),
    );
    if i64::from(x1) < 0 || i64::from(x0) > w || i64::from(y1) < top || i64::from(y0) > h {
        return Place::Off;
    }
    // Not into the legend strip at the top of the screen.
    let y0 = i32::try_from(i64::from(y0).max(top)).unwrap_or(y0);
    Place::Box(x0, y0, x1, y1)
}

/// The four edges of a box, each a pixel thick, as rectangles.
fn push_outline(
    l: &mut DisplayList,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    colour: u8,
    layer: u8,
) -> Result<(), DisplayError> {
    push_rect(l, (x0, y0), (x1, y0.saturating_add(PX)), colour, layer)?;
    push_rect(l, (x0, y1.saturating_sub(PX)), (x1, y1), colour, layer)?;
    push_rect(l, (x0, y0), (x0.saturating_add(PX), y1), colour, layer)?;
    push_rect(l, (x1.saturating_sub(PX), y0), (x1, y1), colour, layer)
}

/// A rectangle that has its place on the picture: the box in sixteenths of a pixel, and its level.
// A7.2: cold struct, size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WxBox {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    level: u8,
}

/// The edges of the map area, sixteenths: left, top, right, bottom.
fn map_edges(proj: &Projection) -> (i32, i32, i32, i32) {
    let px = |v: u32| i32::try_from(u64::from(v) * 16).unwrap_or(i32::MAX);
    (0, px(proj.top_inset), px(proj.width), px(proj.height))
}

/// The places of the pattern's lines strictly between `from` and `to`, counted from the map's edge
/// `origin` so that the pattern of one cell goes on in the next.
fn lines_between(origin: i32, from: i32, to: i32) -> impl Iterator<Item = i32> + Clone {
    let first = i32::div_euclid(from - origin, PATTERN) + 1;
    (first..)
        .map(move |k| origin.saturating_add(k.saturating_mul(PATTERN)))
        .take_while(move |&at| at < to)
}

/// The part on the map of a no-coverage cell's box, when it needs lines inside: when it is wider
/// and taller than the spacing. In one that is not, an edge of the cell is in sight and near
/// enough to every point of it.
fn needs_lines(
    proj: &Projection,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
) -> Option<(i32, i32, i32, i32)> {
    let (left, top, right, bottom) = map_edges(proj);
    let on = (x0.max(left), y0.max(top), x1.min(right), y1.min(bottom));
    (on.2 - on.0 > PATTERN && on.3 - on.1 > PATTERN).then_some(on)
}

/// The places of the lines down and across the part `on` of the map.
fn inside_lines(
    proj: &Projection,
    on: (i32, i32, i32, i32),
) -> (
    impl Iterator<Item = i32> + Clone,
    impl Iterator<Item = i32> + Clone,
) {
    let (left, top, _, _) = map_edges(proj);
    (
        lines_between(left, on.0, on.2),
        lines_between(top, on.1, on.3),
    )
}

/// Where a line of the pattern is tested along the map from `from` to `to`: each edge and every
/// multiple of the spacing, the last a line's thickness inside.
fn stations(from: i32, to: i32) -> impl Iterator<Item = i32> + Clone {
    let last = to.saturating_sub(PX);
    core::iter::once(from)
        .chain(lines_between(from, from, last))
        .chain(core::iter::once(last))
}

/// The pattern over what the map shows outside `extent` (all of it for `None`), into `lines` as
/// pixel boxes in sixteenths. The pattern's crossings are tested by the position under each, and a
/// line that leaves or enters the area is followed to within a pixel of its edge. `lines` takes at
/// most `room` stretches ([`pattern_room`]): those past it are counted in the return value.
pub fn lay_pattern(
    proj: &Projection,
    extent: Option<&WxExtent>,
    room: usize,
    lines: &mut Vec<(i32, i32, i32, i32)>,
) -> u32 {
    let (left, top, right, bottom) = map_edges(proj);
    let bare = |x: i32, y: i32| {
        extent.is_none_or(|e| unproject(proj, x, y).is_none_or(|under| !e.holds(under)))
    };
    lines.clear();
    let mut lost = 0u32;
    let mut add = |stretch: (i32, i32, i32, i32)| {
        if lines.len() < room {
            lines.push(stretch);
        } else {
            lost = lost.saturating_add(1);
        }
    };
    for y in stations(top, bottom) {
        along(
            stations(left, right),
            |x| bare(x, y),
            |a, b| add((a, y, b, y.saturating_add(PX))),
        );
    }
    for x in stations(left, right) {
        along(
            stations(top, bottom),
            |y| bare(x, y),
            |a, b| add((x, a, x.saturating_add(PX), b)),
        );
    }
    lost
}

/// The stretches of a line where `bare` holds, from its value at `stations`, each given to `add`.
fn along(
    stations: impl Iterator<Item = i32>,
    bare: impl Fn(i32) -> bool,
    mut add: impl FnMut(i32, i32),
) {
    // The last place on the way from `yes` to `no`, to a pixel, where the line is still bare.
    let edge = |mut yes: i32, mut no: i32| {
        while (yes - no).abs() > PX {
            let middle = yes + (no - yes) / 2;
            if bare(middle) {
                yes = middle;
            } else {
                no = middle;
            }
        }
        yes
    };
    let mut start: Option<i32> = None;
    let mut last: Option<i32> = None;
    for at in stations {
        match (start, last, bare(at)) {
            (None, Some(before), true) => start = Some(edge(at, before)),
            (None, None, true) => start = Some(at),
            (Some(from), Some(before), false) => {
                add(from, edge(before, at).saturating_add(PX));
                start = None;
            }
            _ => {}
        }
        last = Some(at);
    }
    if let (Some(from), Some(to)) = (start, last) {
        add(from, to.saturating_add(PX));
    }
}

/// Draws the lines [`lay_pattern`] made, as many as the rows left in the list hold beside the
/// legend's, and returns how many it left out. On an error nothing is drawn and the list is as it
/// was.
pub fn append_pattern(
    l: &mut DisplayList,
    lines: &[(i32, i32, i32, i32)],
) -> Result<u32, DisplayError> {
    whole_or_nothing(l, |l| {
        let rows = rows_left(l)?;
        for &(x0, y0, x1, y1) in lines.iter().take(rows) {
            push_rect(l, (x0, y0), (x1, y1), palette::WX_NOCOV, WX_LAYER)?;
        }
        Ok(u32::try_from(lines.len().saturating_sub(rows)).unwrap_or(u32::MAX))
    })
}

/// The rectangle rows left when the legend has its own. An error when even those are not there: the
/// list was not given the weather's room, and nothing of it is drawn.
fn rows_left(l: &DisplayList) -> Result<usize, DisplayError> {
    let left = l.caps.rects.saturating_sub(l.rects.x0.len());
    left.checked_sub(LEGEND_RECTS).ok_or(DisplayError::Full {
        table: "rects",
        capacity: l.caps.rects,
    })
}

/// Runs `draw`, which adds rectangles and texts alone. When it fails the list is put back as it
/// stood: a failed push marks the list so that no picture at all would be drawn of it.
fn whole_or_nothing<T>(
    l: &mut DisplayList,
    draw: impl FnOnce(&mut DisplayList) -> Result<T, DisplayError>,
) -> Result<T, DisplayError> {
    let (rects, texts, text) = (l.rects.x0.len(), l.texts.x.len(), l.text.len());
    let (layers_used, faulted) = (l.layers_used, l.faulted);
    let drawn = draw(l);
    if drawn.is_err() {
        let (r, t) = (&mut l.rects, &mut l.texts);
        for column in [&mut r.x0, &mut r.y0, &mut r.x1, &mut r.y1] {
            column.truncate(rects);
        }
        for column in [&mut r.colour, &mut r.layer] {
            column.truncate(rects);
        }
        for column in [&mut t.x, &mut t.y] {
            column.truncate(texts);
        }
        for column in [&mut t.start, &mut t.len] {
            column.truncate(texts);
        }
        for column in [&mut t.size, &mut t.align, &mut t.colour, &mut t.layer] {
            column.truncate(texts);
        }
        l.text.truncate(text);
        l.layers_used = layers_used;
        l.faulted = faulted;
    }
    drawn
}

/// Draws the rectangles of `cells`, at most `room` of them and no more than the rows left in the
/// list hold, counting what it does not draw. Each cell is projected once. `boxes` is the caller's
/// room for those that are placed; it is not grown past its capacity when `room` is within it.
///
/// **Which are drawn.** The highest levels take the room first and the cells of no coverage last,
/// each in the order the frame gave them; a cell wholly off the picture takes none, and those
/// past the room are counted in `no_room` and are not drawn (OA-DSP-191). A cell of no coverage
/// that has no room or no place is an error: a picture without it would show clear air there. The
/// rectangles are drawn in ascending order of level, so a rectangle of a higher level that overlaps
/// a lower is over it. On an error nothing is drawn and the list is as it was.
pub fn append_weather(
    l: &mut DisplayList,
    proj: &Projection,
    cells: &[WxCell],
    room: usize,
    boxes: &mut Vec<WxBox>,
) -> Result<WxStats, DisplayError> {
    whole_or_nothing(l, |l| {
        let (stats, unmarked) =
            place_cells(rows_left(l)?, proj, cells, room, boxes, |c| place(proj, c));
        if unmarked {
            return Err(DisplayError::Full {
                table: "no-coverage cells",
                capacity: room,
            });
        }
        draw_boxes(l, proj, boxes)?;
        Ok(stats)
    })
}

/// Places the cells that `rows` rectangle rows and `room` hold into `boxes` and counts all of them,
/// and says whether one of no coverage is among those left out. `at` projects one cell, and is asked
/// once for each.
fn place_cells(
    mut rows: usize,
    proj: &Projection,
    cells: &[WxCell],
    room: usize,
    boxes: &mut Vec<WxBox>,
    mut at: impl FnMut(&WxCell) -> Place,
) -> (WxStats, bool) {
    let mut stats = WxStats::default();
    boxes.clear();
    stats.unplaced = u32::try_from(
        cells
            .iter()
            .filter(|c| level_colour(c.level).is_none())
            .count(),
    )
    .unwrap_or(u32::MAX);
    let mut left_out = 0;
    for level in (1..=6u8).rev().chain([NO_COVERAGE]) {
        // The cells of no coverage are the last: what is left out from here on is one of them.
        left_out = stats.no_room + stats.unplaced;
        for c in cells.iter().filter(|c| c.level == level) {
            match at(c) {
                Place::Off => stats.off_picture += 1,
                Place::Unplaced => stats.unplaced += 1,
                Place::Box(x0, y0, x1, y1) => {
                    let inside = needs_lines(proj, (x0, y0, x1, y1)).map_or(0, |on| {
                        let (xs, ys) = inside_lines(proj, on);
                        xs.count() + ys.count()
                    });
                    let cost = if level == NO_COVERAGE {
                        OUTLINE_RECTS + inside
                    } else {
                        1
                    };
                    if boxes.len() >= room || cost > rows {
                        stats.no_room += 1;
                        continue;
                    }
                    rows -= cost;
                    stats.drawn += 1;
                    boxes.push(WxBox {
                        x0,
                        y0,
                        x1,
                        y1,
                        level,
                    });
                }
            }
        }
    }
    let unmarked = stats.no_room + stats.unplaced > left_out;
    (stats, unmarked)
}

/// Draws the placed cells: a level filled, no coverage as its edges and the pattern inside them.
fn draw_boxes(l: &mut DisplayList, proj: &Projection, boxes: &[WxBox]) -> Result<(), DisplayError> {
    for level in 1..=NO_COVERAGE {
        let Some(colour) = level_colour(level) else {
            continue;
        };
        for b in boxes.iter().filter(|b| b.level == level) {
            if level == NO_COVERAGE {
                let edges = (b.x0, b.y0, b.x1, b.y1);
                push_outline(l, edges, colour, WX_LAYER)?;
                let Some(on) = needs_lines(proj, edges) else {
                    continue;
                };
                let (xs, ys) = inside_lines(proj, on);
                for x in xs {
                    push_rect(l, (x, on.1), (x.saturating_add(PX), on.3), colour, WX_LAYER)?;
                }
                for y in ys {
                    push_rect(l, (on.0, y), (on.2, y.saturating_add(PX)), colour, WX_LAYER)?;
                }
            } else {
                push_rect(l, (b.x0, b.y0), (b.x1, b.y1), colour, WX_LAYER)?;
            }
        }
    }
    Ok(())
}

/// Draws the legend of the levels the mode shows (a swatch and its number, right to left, then the
/// swatch of no coverage with its label) above the row of the layer's own words, and below that,
/// when cells were left out, their count. `not_drawn` is the cells the display could not draw,
/// which the engine's `not_sent` adds to. The words are in the text colour while the layer is
/// current and was not refused, and in the alert colour when it is stale, none has been received,
/// the last file was refused or the window is outside the grid, which are conditions that need
/// attention. The legend is drawn only for a layer whose cells are drawn. On an error nothing is
/// drawn and the list is as it was.
pub fn append_weather_notice(
    l: &mut DisplayList,
    proj: &Projection,
    header: &WxHeader<'_>,
    not_drawn: u32,
) -> Result<(), DisplayError> {
    whole_or_nothing(l, |l| draw_notice(l, proj, header, not_drawn))
}

fn draw_notice(
    l: &mut DisplayList,
    proj: &Projection,
    header: &WxHeader<'_>,
    not_drawn: u32,
) -> Result<(), DisplayError> {
    let (w, h) = (
        i32::try_from(proj.width).unwrap_or(i32::MAX),
        i32::try_from(proj.height).unwrap_or(i32::MAX),
    );
    let right = w.saturating_sub(WX_MARGIN_PX);
    let age_y = h.saturating_sub(WX_MARGIN_PX + i32::from(WX_TEXT_SIZE));
    let legend_y = age_y.saturating_sub(WX_SWATCH_PX + 6);
    let shows_cells = header.state == WxState::Current && !header.outside;
    let colour = if shows_cells && !header.refused {
        TEXT
    } else {
        ALERT
    };
    push_text(
        l,
        (right * 16, age_y * 16),
        WX_TEXT_SIZE,
        ALIGN_RIGHT,
        colour,
        WX_TEXT_LAYER,
        header.text,
    )?;
    let levels: &[u8] = match header.mode {
        WxMode::EnRoute => &[2, 4, 6],
        WxMode::Terminal => &[1, 2, 3, 4, 5, 6],
    };
    if shows_cells {
        let mut x = right;
        for &lv in levels.iter().rev() {
            let Some(c) = level_colour(lv) else { continue };
            let digit = [b'0' + lv];
            let digit = core::str::from_utf8(&digit).unwrap_or("?");
            push_text(
                l,
                (x * 16, legend_y * 16),
                WX_TEXT_SIZE,
                ALIGN_RIGHT,
                DIM_TEXT,
                WX_TEXT_LAYER,
                digit,
            )?;
            let sx1 = x.saturating_sub(10);
            push_rect(
                l,
                ((sx1 - WX_SWATCH_PX) * 16, legend_y * 16),
                (sx1 * 16, (legend_y + WX_SWATCH_PX) * 16),
                c,
                WX_TEXT_LAYER,
            )?;
            x = sx1 - WX_SWATCH_PX - 8;
        }
        // No coverage: its outline in a swatch, and its words.
        push_text(
            l,
            (x * 16, legend_y * 16),
            WX_TEXT_SIZE,
            ALIGN_RIGHT,
            DIM_TEXT,
            WX_TEXT_LAYER,
            NO_COVERAGE_LABEL,
        )?;
        let sx1 = x.saturating_sub(NO_COVERAGE_LABEL_PX);
        push_outline(
            l,
            (
                (sx1 - WX_SWATCH_PX) * 16,
                legend_y * 16,
                sx1 * 16,
                (legend_y + WX_SWATCH_PX) * 16,
            ),
            palette::WX_NOCOV,
            WX_TEXT_LAYER,
        )?;
    }
    let lost = not_drawn.saturating_add(header.not_sent);
    if lost > 0 {
        let mut words = text_new();
        not_drawn_words(&mut words, lost);
        push_text(
            l,
            (right * 16, (age_y - 2 * (WX_SWATCH_PX + 6)) * 16),
            WX_TEXT_SIZE,
            ALIGN_RIGHT,
            ALERT,
            WX_TEXT_LAYER,
            text_str(&words),
        )?;
    }
    Ok(())
}

/// The label of the no-coverage swatch in the legend.
pub const NO_COVERAGE_LABEL: &str = "NO COV";
/// The width the label takes, pixels, to the swatch left of it.
const NO_COVERAGE_LABEL_PX: i32 = 6 * 7 + 4;

/// The words for `count` cells not drawn, `WX {count} CELLS NOT DRAWN`, into `b`.
pub fn not_drawn_words(b: &mut TextBuf, count: u32) {
    *b = counted_notice("WX ", count, " CELLS NOT DRAWN");
}

fn counted_notice(head: &str, count: u32, tail: &str) -> TextBuf {
    let mut text = text_new();
    text_push_str(&mut text, head);
    text_push_dec(&mut text, u64::from(count), 1);
    text_push_str(&mut text, tail);
    text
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
    use crate::core::list::{
        begin_polyline, list_new, push_circle, push_line, push_vertex, ALIGN_LEFT,
    };
    use crate::core::palette::{AIRWAY, BACKGROUND, TARGET};
    use crate::core::project::projection_new;
    use crate::core::raster::{frame_len, rasterize, FrameSpec};
    use crate::core::text::text_str;
    use crate::core::traffic::{caps_add, LAYER_BLOCK, LAYER_SYMBOL, LAYER_TRAIL};

    // Under the leaders, symbols and data blocks, so the legend and the age row never hide an aircraft.
    const _: () = assert!(WX_LAYER < LAYER_TRAIL && WX_TEXT_LAYER <= LAYER_TRAIL);
    const _: () = assert!(WX_TEXT_LAYER < crate::core::traffic::LAYER_LEADER);

    const CENTRE: (i32, i32) = (419_786_000, -879_048_000);

    /// `append_weather` with no bound on the cells but the list's own.
    fn draw(
        l: &mut DisplayList,
        proj: &Projection,
        cells: &[WxCell],
    ) -> Result<WxStats, DisplayError> {
        append_weather(l, proj, cells, usize::MAX, &mut Vec::new())
    }

    fn proj() -> Projection {
        projection_new(CENTRE.0, CENTRE.1, 20.0, 800, 600, 30).unwrap()
    }

    /// A cell 0.1 degree each way about the point.
    fn cell(lat: i32, lon: i32, level: u8) -> WxCell {
        let d = 1_000_000;
        WxCell {
            south_e7: lat - d,
            west_e7: lon - d,
            north_e7: lat + d,
            east_e7: lon + d,
            level,
        }
    }

    fn text_at(l: &DisplayList, i: usize) -> &str {
        let (s, n) = (l.texts.start[i] as usize, l.texts.len[i] as usize);
        &l.text[s..s + n]
    }

    fn header(mode: WxMode, state: WxState, not_sent: u32, text: &str) -> WxHeader<'_> {
        WxHeader {
            mode,
            state,
            refused: false,
            outside: false,
            not_sent,
            text,
        }
    }

    // REQ: OA-DSP-187
    #[test]
    fn a_cell_is_one_rectangle_of_its_level_on_the_lowest_layer() {
        // Derivation: six cells of levels 1 to 6, spread 0.12 degree apart about the centre, each a
        // rectangle of palette entry 15 + level on layer 0, spanning its own corners' projections.
        // Break: colour every cell `WX_1`, or push it on `WX_TEXT_LAYER`.
        let p = proj();
        let mut l = list_new(weather_caps(6, 800, 600)).unwrap();
        let cells: Vec<WxCell> = (1..=6u8)
            .map(|lv| cell(CENTRE.0, CENTRE.1 + (i32::from(lv) - 3) * 1_200_000, lv))
            .collect();
        let s = draw(&mut l, &p, &cells).unwrap();
        assert_eq!(
            s,
            WxStats {
                drawn: 6,
                off_picture: 0,
                unplaced: 0,
                no_room: 0
            }
        );
        assert_eq!(l.rects.x0.len(), 6);
        assert_eq!(l.rects.colour, [16, 17, 18, 19, 20, 21]);
        assert!(l.rects.layer.iter().all(|&y| y == WX_LAYER));
        for (i, c) in cells.iter().enumerate() {
            let sw = project(&p, c.south_e7, c.west_e7).unwrap();
            let ne = project(&p, c.north_e7, c.east_e7).unwrap();
            let (x0, x1) = (
                l.rects.x0[i].min(l.rects.x1[i]),
                l.rects.x0[i].max(l.rects.x1[i]),
            );
            assert!(x0 <= sw.0.min(ne.0) && x1 >= sw.0.max(ne.0), "cell {i}");
            let (y0, y1) = (
                l.rects.y0[i].min(l.rects.y1[i]),
                l.rects.y0[i].max(l.rects.y1[i]),
            );
            assert!(y0 <= sw.1.min(ne.1) && y1 >= sw.1.max(ne.1), "cell {i}");
            assert!(x1 > x0 && y1 > y0);
        }
        assert_eq!(level_colour(0), None);
        assert_eq!(level_colour(1), Some(palette::WX_1));
        assert_eq!(level_colour(6), Some(palette::WX_6));
        assert_eq!(level_colour(NO_COVERAGE), Some(palette::WX_NOCOV));
        assert_eq!(level_colour(8), None);
        assert_eq!(l.layers_used, 1);
    }

    // REQ: OA-DSP-187
    #[test]
    fn a_cell_that_cannot_be_placed_is_counted_and_one_outside_the_picture_is_not() {
        // Derivation: level 0 and level 8 are not levels; a corner past the pole is not a place; a cell
        // 10 degrees east of the centre is wholly off a 20 NM picture: drawn, unplaced and
        // off-picture are separate counts and only the first draws.
        // Break: count off-picture cells as unplaced.
        let p = proj();
        let mut l = list_new(weather_caps(8, 800, 600)).unwrap();
        let mut pole = cell(CENTRE.0, CENTRE.1, 3);
        pole.north_e7 = 900_000_001;
        let cells = [
            cell(CENTRE.0, CENTRE.1, 3),
            cell(CENTRE.0, CENTRE.1, 0),
            cell(CENTRE.0, CENTRE.1, 8),
            pole,
            cell(CENTRE.0, CENTRE.1 + 100_000_000, 4),
        ];
        let s = draw(&mut l, &p, &cells).unwrap();
        assert_eq!(
            s,
            WxStats {
                drawn: 1,
                off_picture: 1,
                unplaced: 3,
                no_room: 0
            }
        );
        assert_eq!(l.rects.x0.len(), 1);
    }

    // REQ: OA-DSP-187
    #[test]
    fn a_rectangle_keeps_clear_of_the_legend_strip() {
        // Derivation: the projection leaves the top 30 pixels for the legend strip; a cell that
        // reaches above it is cut at its edge (30 px = 480 in 1/16 pixel).
        // Break: drop the `.max(top)`.
        let p = proj();
        let mut l = list_new(weather_caps(1, 800, 600)).unwrap();
        // Tall: a degree each way is 60 NM, so it spans the whole picture.
        let tall = WxCell {
            south_e7: CENTRE.0 - 10_000_000,
            north_e7: CENTRE.0 + 10_000_000,
            west_e7: CENTRE.1 - 1_000_000,
            east_e7: CENTRE.1 + 1_000_000,
            level: 2,
        };
        draw(&mut l, &p, &[tall]).unwrap();
        let top = l.rects.y0[0].min(l.rects.y1[0]);
        assert_eq!(top, 480);
    }

    // REQ: OA-DSP-191
    #[test]
    fn cells_past_the_room_are_counted_and_stated() {
        // Derivation: a list with room for 3 rectangles takes 3 of 5 and counts 2; with the engine's 4 left
        // out the notice says 6; with none lost there is no notice.
        // Break: ignore `no_room` in the count.
        let p = proj();
        let mut caps = weather_caps(0, 800, 600);
        caps.rects = LEGEND_RECTS + 3;
        let mut l = list_new(caps).unwrap();
        let cells: Vec<WxCell> = (0..5)
            .map(|i| cell(CENTRE.0, CENTRE.1 + (i - 2) * 400_000, 3))
            .collect();
        let s = draw(&mut l, &p, &cells).unwrap();
        assert_eq!((s.drawn, s.no_room), (3, 2));
        assert_eq!(l.rects.x0.len(), 3);
        let h = header(
            WxMode::Terminal,
            WxState::Current,
            4,
            "WX TERMINAL MRMS 1 MIN OLD",
        );
        append_weather_notice(&mut l, &p, &h, s.no_room).unwrap();
        let rows: Vec<&str> = (0..l.texts.x.len()).map(|i| text_at(&l, i)).collect();
        assert!(rows.contains(&"WX 6 CELLS NOT DRAWN"), "{rows:?}");
        let at = rows
            .iter()
            .position(|r| *r == "WX 6 CELLS NOT DRAWN")
            .unwrap();
        assert_eq!(l.texts.colour[at], ALERT);
        // None lost: no such row.
        let mut l = list_new(weather_caps(3, 800, 600)).unwrap();
        let h = header(
            WxMode::Terminal,
            WxState::Current,
            0,
            "WX TERMINAL MRMS 1 MIN OLD",
        );
        append_weather_notice(&mut l, &p, &h, 0).unwrap();
        assert!((0..l.texts.x.len()).all(|i| !text_at(&l, i).contains("NOT DRAWN")));
    }

    // REQ: OA-DSP-191
    #[test]
    fn the_not_drawn_words_carry_the_count() {
        // Derivation: `WX {count} CELLS NOT DRAWN`, the count in decimal with no padding (message 757).
        // Break: pad the count to two digits.
        for (n, want) in [
            (1, "WX 1 CELLS NOT DRAWN"),
            (2048, "WX 2048 CELLS NOT DRAWN"),
            (u32::MAX, "WX 4294967295 CELLS NOT DRAWN"),
        ] {
            let mut b = text_new();
            not_drawn_words(&mut b, n);
            assert_eq!(text_str(&b), want);
        }
    }

    // REQ: OA-DSP-189
    #[test]
    fn a_current_layer_draws_the_legend_of_its_mode_and_its_age_row() {
        // Derivation: terminal shows swatches and digits 1 to 6, en route 2, 4 and 6 (the colours of
        // those levels); the age row is the header's own text in the text colour; the digits are in
        // the dim text colour, all on the text layer.
        // Break: draw the en route legend with the terminal levels.
        let p = proj();
        for (mode, levels, words) in [
            (
                WxMode::Terminal,
                vec![1u8, 2, 3, 4, 5, 6],
                "WX TERMINAL MRMS 2 MIN OLD",
            ),
            (WxMode::EnRoute, vec![2, 4, 6], "WX ENROUTE MRMS 2 MIN OLD"),
        ] {
            let mut l = list_new(weather_caps(0, 800, 600)).unwrap();
            let h = header(mode, WxState::Current, 0, words);
            append_weather_notice(&mut l, &p, &h, 0).unwrap();
            // Left of the levels, the no-coverage label and its outlined swatch.
            assert_eq!(l.texts.x.len(), 2 + levels.len());
            assert_eq!(text_at(&l, 1 + levels.len()), NO_COVERAGE_LABEL);
            assert_eq!(text_at(&l, 0), words);
            assert_eq!((l.texts.colour[0], l.texts.align[0]), (TEXT, ALIGN_RIGHT));
            assert!(l.texts.layer.iter().all(|&y| y == WX_TEXT_LAYER));
            // Right to left: the highest level first.
            let digits: Vec<&str> = (1..=levels.len()).map(|i| text_at(&l, i)).collect();
            let want: Vec<String> = levels.iter().rev().map(u8::to_string).collect();
            assert_eq!(digits, want);
            assert!((1..l.texts.x.len()).all(|i| l.texts.colour[i] == DIM_TEXT));
            let colours: Vec<u8> = l.rects.colour.clone();
            let mut want: Vec<u8> = levels.iter().rev().map(|lv| 15 + lv).collect();
            want.extend([palette::WX_NOCOV; OUTLINE_RECTS]);
            assert_eq!(colours, want);
            assert!(l.rects.layer.iter().all(|&y| y == WX_TEXT_LAYER));
            // Swatches are WX_SWATCH_PX square and apart.
            for i in 0..levels.len() {
                assert_eq!(l.rects.x1[i] - l.rects.x0[i], WX_SWATCH_PX * 16);
                assert_eq!(l.rects.y1[i] - l.rects.y0[i], WX_SWATCH_PX * 16);
                if i > 0 {
                    assert!(l.rects.x1[i] < l.rects.x0[i - 1]);
                }
            }
            // On screen: the row's right edge is the margin from the right, above the bottom margin.
            assert_eq!(l.texts.x[0], (800 - WX_MARGIN_PX) * 16);
            assert!(l.texts.y[0] < 600 * 16 && l.texts.y[0] > 0);
        }
    }

    // REQ: OA-DSP-189
    #[test]
    fn a_stale_or_absent_layer_draws_its_notice_in_the_alert_colour_and_no_legend() {
        // Derivation: the stale and the not-received notices are one row each in the alert colour; no
        // swatch and no digit is drawn.
        // Break: draw the legend whatever the state.
        let p = proj();
        for (state, words) in [
            (
                WxState::Stale,
                "WX STALE 7 MIN OLD, NOT DRAWN; REPORT TO TECHNICIAN",
            ),
            (
                WxState::None,
                "WX NOT RECEIVED, NOT DRAWN; REPORT TO TECHNICIAN",
            ),
        ] {
            let mut l = list_new(weather_caps(0, 800, 600)).unwrap();
            append_weather_notice(&mut l, &p, &header(WxMode::Terminal, state, 0, words), 0)
                .unwrap();
            assert_eq!(l.texts.x.len(), 1);
            assert_eq!(text_at(&l, 0), words);
            assert_eq!(l.texts.colour[0], ALERT);
            assert!(l.rects.x0.is_empty());
        }
    }

    /// Everything else of a picture: map lines on the low layers, a target mark, a data block's box
    /// and text, an alert, a ring.
    fn others(l: &mut DisplayList) {
        push_line(l, (1600, 4800), (11_200, 4800), AIRWAY, 1).unwrap();
        push_line(l, (6400, 800), (6400, 9000), palette::RING, 0).unwrap();
        begin_polyline(l, palette::ARTCC_HIGH, 4).unwrap();
        push_vertex(l, 2000, 2000).unwrap();
        push_vertex(l, 9000, 6000).unwrap();
        push_vertex(l, 3000, 8000).unwrap();
        push_rect(l, (6000, 4000), (6160, 4160), TARGET, LAYER_SYMBOL).unwrap();
        push_circle(l, (6080, 4080), 400, TARGET, LAYER_SYMBOL).unwrap();
        push_rect(
            l,
            (7000, 4000),
            (7600, 4300),
            palette::BACKGROUND,
            LAYER_BLOCK,
        )
        .unwrap();
        push_text(l, (7040, 4040), 9, ALIGN_LEFT, TEXT, LAYER_BLOCK, "N123AB").unwrap();
        push_text(l, (3000, 3000), 12, ALIGN_LEFT, ALERT, 15, "CA").unwrap();
    }

    fn all_caps(cells: usize) -> ListCaps {
        caps_add(
            &weather_caps(cells, 800, 600),
            &ListCaps {
                lines: 8,
                rects: 8,
                circles: 8,
                polylines: 4,
                poly_vertices: 16,
                texts: 8,
                text_bytes: 64,
            },
        )
        .unwrap()
    }

    fn paint(l: &DisplayList) -> Vec<u8> {
        let spec = FrameSpec {
            width: 800,
            height: 600,
            stride: 800 * 4,
        };
        let mut buf = vec![0u8; frame_len(&spec)];
        rasterize(l, &spec, &mut buf).unwrap();
        buf
    }

    fn pixel(buf: &[u8], x: usize, y: usize) -> [u8; 4] {
        let i = (y * 800 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    fn colour(i: u8) -> [u8; 4] {
        palette::bytes_of(i).unwrap()
    }

    // REQ: OA-DSP-190
    #[test]
    fn weather_is_under_every_other_primitive_of_the_picture() {
        // Derivation: a list of weather cells over the whole picture, then the same list with the
        // other primitives pushed first and the weather last: the pixels are the same (the order the
        // primitives were pushed in does not matter, the layer does), and every other primitive's
        // pixels are its own colour.
        // Break: push the weather on `LAYER_TRAIL`.
        let p = proj();
        let cells = [
            WxCell {
                south_e7: CENTRE.0 - 2_000_000,
                west_e7: CENTRE.1 - 3_000_000,
                north_e7: CENTRE.0 + 2_000_000,
                east_e7: CENTRE.1 + 3_000_000,
                level: 6,
            },
            cell(CENTRE.0, CENTRE.1, 4),
        ];
        let mut first = list_new(all_caps(2)).unwrap();
        draw(&mut first, &p, &cells).unwrap();
        others(&mut first);
        let mut last = list_new(all_caps(2)).unwrap();
        others(&mut last);
        draw(&mut last, &p, &cells).unwrap();
        let a = paint(&first);
        let b = paint(&last);
        assert_eq!(a, b);
        // The line's pixel, the target's rectangle, the box of the data block (background colour
        // over the weather) and a ring pixel are theirs, not the weather's.
        assert!([299, 300]
            .iter()
            .any(|&y| pixel(&a, 200, y) == colour(AIRWAY)));
        assert_eq!(pixel(&a, 380, 255), colour(TARGET));
        assert_eq!(pixel(&a, 470, 266), colour(BACKGROUND));
        assert!([399, 400]
            .iter()
            .any(|&x| pixel(&a, x, 60) == colour(palette::RING)));
        // A weather pixel away from them is the level's colour: level 6 far from the small cell,
        // and also inside the small cell of level 4, south west of the centre: the higher level is
        // over the lower.
        let (fx, fy) = project(&p, CENTRE.0 - 1_800_000, CENTRE.1 + 2_800_000).unwrap();
        assert_eq!(
            pixel(&a, (fx / 16) as usize, (fy / 16) as usize),
            colour(palette::WX_6)
        );
        let (x16, y16) = project(&p, CENTRE.0 - 500_000, CENTRE.1 - 500_000).unwrap();
        assert_eq!(
            pixel(&a, (x16 / 16) as usize, (y16 / 16) as usize),
            colour(palette::WX_6)
        );
    }

    // REQ: OA-DSP-190
    #[test]
    fn a_target_a_data_block_and_an_alert_keep_their_pixels_over_the_weather() {
        // Derivation: draw the picture without weather and with a cell over all of it: every pixel
        // that differs was the background, so the weather changed nothing that anything else drew.
        // Break: push the weather on layer 15.
        let p = proj();
        let cover = WxCell {
            south_e7: CENTRE.0 - 5_000_000,
            west_e7: CENTRE.1 - 8_000_000,
            north_e7: CENTRE.0 + 5_000_000,
            east_e7: CENTRE.1 + 8_000_000,
            level: 5,
        };
        let mut plain = list_new(all_caps(1)).unwrap();
        others(&mut plain);
        let mut wx = list_new(all_caps(1)).unwrap();
        draw(&mut wx, &p, &[cover]).unwrap();
        others(&mut wx);
        let (a, b) = (paint(&plain), paint(&wx));
        let mut changed = 0usize;
        for y in 0..600 {
            for x in 0..800 {
                if pixel(&a, x, y) != pixel(&b, x, y) {
                    changed += 1;
                    assert_eq!(pixel(&a, x, y), colour(BACKGROUND), "pixel {x},{y}");
                    assert_eq!(pixel(&b, x, y), colour(palette::WX_5), "pixel {x},{y}");
                }
            }
        }
        // The cell covers most of the picture below the strip.
        assert!(changed > 200_000, "{changed}");
        // And the weather did reach pixels the others also reach: the line's pixels are intact.
        assert!([299, 300]
            .iter()
            .any(|&y| pixel(&b, 200, y) == colour(AIRWAY)));
    }

    // REQ: OA-DSP-187, OA-WX-018
    #[test]
    fn a_cell_of_no_coverage_is_its_four_edges_and_is_not_filled() {
        // Derivation: one cell of level 7, 0.02 degree each way, some 34 pixels tall and so with no
        // line of the pattern inside, makes four rectangles, each one pixel (16) thick along one
        // side, in the no-coverage colour; none spans the cell both ways.
        // Break: fill it like a level.
        let p = proj();
        let mut l = list_new(weather_caps(4, 800, 600)).unwrap();
        let c = WxCell {
            south_e7: CENTRE.0 - 200_000,
            west_e7: CENTRE.1 - 200_000,
            north_e7: CENTRE.0 + 200_000,
            east_e7: CENTRE.1 + 200_000,
            level: NO_COVERAGE,
        };
        let stats = draw(&mut l, &p, &[c]).unwrap();
        assert_eq!(stats.drawn, 1);
        assert_eq!(l.rects.x0.len(), OUTLINE_RECTS);
        for i in 0..l.rects.x0.len() {
            let (w, h) = (l.rects.x1[i] - l.rects.x0[i], l.rects.y1[i] - l.rects.y0[i]);
            assert!(w == 16 || h == 16, "{w} by {h}");
            assert!(w > 16 || h > 16, "{w} by {h}");
            assert_eq!(l.rects.colour[i], palette::WX_NOCOV);
        }
    }

    // REQ: OA-DSP-187, OA-WX-018
    #[test]
    fn a_cell_of_no_coverage_wider_than_the_picture_still_marks_it() {
        // Derivation: a cell 10 degrees each way about a 20 NM picture of 800 by 570 pixels: its four
        // edges are out of sight, and the lines inside stand at each multiple of 48 pixels, 16 down
        // (48 to 768) and 11 across (30 + 48 to 30 + 528), each over the whole map. The reserved
        // rows hold them.
        // Break: draw the edges alone.
        let p = proj();
        let mut l = list_new(weather_caps(1, 800, 600)).unwrap();
        let wide = WxCell {
            south_e7: CENTRE.0 - 100_000_000,
            west_e7: CENTRE.1 - 100_000_000,
            north_e7: CENTRE.0 + 100_000_000,
            east_e7: CENTRE.1 + 100_000_000,
            level: NO_COVERAGE,
        };
        let stats = draw(&mut l, &p, &[wide]).unwrap();
        assert_eq!((stats.drawn, stats.no_room), (1, 0));
        assert_eq!(l.rects.x0.len(), OUTLINE_RECTS + 16 + 11);
        let row = |i: usize| {
            (
                l.rects.x0[i] / 16,
                l.rects.y0[i] / 16,
                l.rects.x1[i] / 16,
                l.rects.y1[i] / 16,
            )
        };
        assert_eq!(row(OUTLINE_RECTS), (48, 30, 49, 600));
        assert_eq!(row(OUTLINE_RECTS + 15), (768, 30, 769, 600));
        assert_eq!(row(OUTLINE_RECTS + 16), (0, 78, 800, 79));
        assert_eq!(row(OUTLINE_RECTS + 26), (0, 558, 800, 559));
        assert!(l.rects.colour.iter().all(|&c| c == palette::WX_NOCOV));
        // A list without the room for its lines, or a call without room for the cell, is an error
        // and draws nothing, the level beside it included; so is a cell that has no place.
        let mut caps = weather_caps(1, 800, 600);
        caps.rects = LEGEND_RECTS + OUTLINE_RECTS + 26;
        let mut l = list_new(caps).unwrap();
        let level = cell(CENTRE.0, CENTRE.1, 3);
        assert!(draw(&mut l, &p, &[level, wide]).is_err());
        assert!(l.rects.x0.is_empty());
        let mut l = list_new(weather_caps(2, 800, 600)).unwrap();
        assert!(append_weather(&mut l, &p, &[level, wide], 1, &mut Vec::new()).is_err());
        assert!(l.rects.x0.is_empty());
        let pole = WxCell {
            north_e7: 900_000_001,
            ..wide
        };
        assert!(draw(&mut l, &p, &[level, pole]).is_err());
        assert!(l.rects.x0.is_empty());
    }

    // REQ: OA-DSP-187, OA-WX-018
    #[test]
    fn the_pattern_covers_what_the_map_shows_outside_the_area_and_nothing_inside() {
        // Derivation: with no area the whole 800 by 570 map has lines at its edges and each multiple
        // of 48 pixels: 1 + 16 + 1 down and 1 + 11 + 1 across. With the globe there is none. With
        // an area west of the centre's meridian, each line across runs from that meridian (pixel
        // 400) to the right edge, and those down stand at 432 pixels and farther.
        // Break: take the area as covering everything, or stop a line at the last crossing.
        let p = proj();
        let room = pattern_room(800, 600);
        let mut lines = Vec::new();
        assert_eq!(lay_pattern(&p, None, room, &mut lines), 0);
        assert_eq!(lines.len(), 18 + 13);
        assert!(lines.contains(&(0, 480, 800 * 16, 496)));
        assert!(lines.contains(&(799 * 16, 480, 800 * 16, 600 * 16)));
        let globe = WxExtent {
            south_e7: -900_000_000,
            west_e7: -1_800_000_000,
            north_e7: 900_000_000,
            east_e7: 1_800_000_000,
        };
        assert_eq!(lay_pattern(&p, Some(&globe), room, &mut lines), 0);
        assert!(lines.is_empty());
        let west = WxExtent {
            east_e7: CENTRE.1,
            ..globe
        };
        assert_eq!(lay_pattern(&p, Some(&west), room, &mut lines), 0);
        type Stretch = (i32, i32, i32, i32);
        let (across, down): (Vec<Stretch>, Vec<Stretch>) =
            lines.iter().copied().partition(|l| l.3 - l.1 == 16);
        assert_eq!(across.len(), 13);
        for l in across {
            assert!((l.0 - 400 * 16).abs() <= 32 && l.2 == 800 * 16, "{l:?}");
        }
        assert_eq!(
            down.iter().map(|l| l.0 / 16).collect::<Vec<_>>(),
            [432, 480, 528, 576, 624, 672, 720, 768, 799]
        );
        // What the table has no room for is counted, not grown into.
        let mut small = Vec::new();
        assert_eq!(lay_pattern(&p, None, 4, &mut small), 27);
        assert_eq!(small.len(), 4);
        // And in a list the lines take the rows beside the legend's.
        let mut caps = weather_caps(0, 800, 600);
        caps.rects = LEGEND_RECTS + 5;
        let mut l = list_new(caps).unwrap();
        lay_pattern(&p, None, room, &mut lines);
        assert_eq!(append_pattern(&mut l, &lines), Ok(26));
        assert_eq!(l.rects.x0.len(), 5);
    }

    // REQ: OA-DSP-191
    #[test]
    fn a_weather_draw_that_fails_leaves_the_list_as_it_was() {
        // Derivation: a list with room for two rectangles, one of them there: the cells, the pattern
        // and the legend (after its age row went in) each fail, and each time the list is the one it
        // was, with nothing of the weather and not marked as one that must not be drawn.
        // Break: return the error alone.
        let p = proj();
        let mut caps = weather_caps(0, 800, 600);
        caps.rects = 2;
        let mut l = list_new(caps).unwrap();
        push_rect(&mut l, (0, 0), (16, 16), TARGET, LAYER_SYMBOL).unwrap();
        push_text(&mut l, (0, 0), 9, ALIGN_LEFT, TEXT, LAYER_BLOCK, "N1").unwrap();
        let before = l.clone();
        assert!(draw(&mut l, &p, &[cell(CENTRE.0, CENTRE.1, 3)]).is_err());
        assert_eq!(l, before);
        assert!(append_pattern(&mut l, &[(0, 0, 16, 16)]).is_err());
        assert_eq!(l, before);
        let h = header(WxMode::Terminal, WxState::Current, 0, "WX");
        assert!(append_weather_notice(&mut l, &p, &h, 0).is_err());
        assert_eq!(l, before);
        assert!(!l.faulted);
    }

    // REQ: OA-DSP-187
    #[test]
    fn each_cell_is_projected_once_however_it_ends() {
        // Derivation: nine cells: two of a level, one of no coverage, one past the room, one off the
        // picture, one with a corner past the pole, two of no level, and one no coverage. The seven
        // of a level are placed, each once; those of none are not projected.
        // Break: place a cell again where it is drawn, or once for each level looked for.
        let p = proj();
        let mut pole = cell(CENTRE.0, CENTRE.1, 3);
        pole.north_e7 = 900_000_001;
        let cells = [
            cell(CENTRE.0, CENTRE.1, 6),
            cell(CENTRE.0, CENTRE.1, 4),
            cell(CENTRE.0, CENTRE.1, NO_COVERAGE),
            cell(CENTRE.0, CENTRE.1, 1),
            cell(CENTRE.0, CENTRE.1 + 100_000_000, 5),
            pole,
            cell(CENTRE.0, CENTRE.1, 0),
            cell(CENTRE.0, CENTRE.1, 8),
            cell(CENTRE.0, CENTRE.1, NO_COVERAGE),
        ];
        let mut placed = 0;
        let (stats, unmarked) = place_cells(1_000, &p, &cells, 4, &mut Vec::new(), |c| {
            placed += 1;
            place(&p, c)
        });
        assert_eq!(placed, 7);
        assert!(unmarked, "one of no coverage is past the room");
        assert_eq!(
            stats,
            WxStats {
                drawn: 4,
                off_picture: 1,
                unplaced: 3,
                no_room: 1
            }
        );
    }

    // REQ: OA-DSP-187
    #[test]
    fn a_cell_past_any_edge_of_the_picture_is_off_it() {
        // Derivation: a cell 10 degrees north, south, east or west of the centre is wholly outside a
        // 20 NM picture: nothing is drawn and none is said to have no place.
        // Break: leave out one of the four edges.
        let p = proj();
        let mut l = list_new(weather_caps(4, 800, 600)).unwrap();
        let far = 100_000_000;
        let cells = [(far, 0), (-far, 0), (0, far), (0, -far)]
            .map(|(lat, lon)| cell(CENTRE.0 + lat, CENTRE.1 + lon, 3));
        let s = draw(&mut l, &p, &cells).unwrap();
        assert_eq!((s.drawn, s.off_picture, s.unplaced), (0, 4, 0));
        assert!(l.rects.x0.is_empty());
    }

    // REQ: OA-DSP-187, OA-WX-018
    #[test]
    fn a_line_of_the_pattern_stops_at_an_area_in_the_middle_and_goes_on_past_it() {
        // Derivation: an area 0.1 degree each way about the centre, on the map from pixel 336 to 464
        // across and 230 to 400 down. The line across at 318 and the line down at 384 pass through
        // it, so each has two stretches that end at its edges, to 2 pixels.
        // Break: let a line that has begun run to its end.
        let p = proj();
        let c = cell(CENTRE.0, CENTRE.1, 1);
        let area = WxExtent {
            south_e7: c.south_e7,
            west_e7: c.west_e7,
            north_e7: c.north_e7,
            east_e7: c.east_e7,
        };
        let mut lines = Vec::new();
        let room = pattern_room(800, 600);
        assert_eq!(lay_pattern(&p, Some(&area), room, &mut lines), 0);
        let (west, north) = project(&p, c.north_e7, c.west_e7).unwrap();
        let (east, south) = project(&p, c.south_e7, c.east_e7).unwrap();
        let near = |a: i32, b: i32| (a - b).abs() <= 32;
        let (x, y) = (384 * 16, 318 * 16);
        let across: Vec<_> = lines.iter().filter(|l| l.1 == y && l.3 == y + 16).collect();
        let down: Vec<_> = lines.iter().filter(|l| l.0 == x && l.2 == x + 16).collect();
        assert_eq!((across.len(), down.len()), (2, 2), "{across:?} {down:?}");
        assert!(across[0].0 == 0 && near(across[0].2, west), "{across:?}");
        assert!(near(across[1].0, east) && across[1].2 == 800 * 16);
        assert!(down[0].1 == 480 && near(down[0].3, north), "{down:?}");
        assert!(near(down[1].1, south) && down[1].3 == 600 * 16);
    }

    // REQ: OA-DSP-189
    #[test]
    fn a_refused_file_turns_the_age_row_to_the_alert_colour_and_the_cells_keep_their_legend() {
        // Derivation: the cells of the last good file are drawn while it is current, so their legend
        // is; the refusal is said in the alert colour.
        // Break: take the colour from the state alone.
        let p = proj();
        let h = WxHeader {
            refused: true,
            ..header(WxMode::Terminal, WxState::Current, 0, "WX FILE REFUSED")
        };
        let mut l = list_new(weather_caps(0, 800, 600)).unwrap();
        append_weather_notice(&mut l, &p, &h, 0).unwrap();
        assert_eq!((text_at(&l, 0), l.texts.colour[0]), (h.text, ALERT));
        assert_eq!(l.rects.x0.len(), LEGEND_RECTS);
    }

    // REQ: OA-DSP-191
    #[test]
    fn a_notice_with_one_row_too_few_is_refused_whole_wherever_the_room_ends() {
        // Derivation: the terminal notice with cells left out is nine texts and ten rectangles; with
        // any fewer of either it fails, and the list is as it was.
        // Break: drop the error of the no-coverage outline, the last rectangle, or of the last text.
        let p = proj();
        let h = header(WxMode::Terminal, WxState::Current, 1, "WX");
        let full = ListCaps {
            texts: 9,
            rects: LEGEND_RECTS,
            ..weather_caps(0, 800, 600)
        };
        let short = (0..full.texts)
            .map(|texts| ListCaps { texts, ..full })
            .chain((0..full.rects).map(|rects| ListCaps { rects, ..full }));
        for caps in short {
            let mut l = list_new(caps).unwrap();
            assert!(append_weather_notice(&mut l, &p, &h, 0).is_err());
            assert!(l.texts.x.is_empty() && l.rects.x0.is_empty() && !l.faulted);
        }
        let mut l = list_new(full).unwrap();
        append_weather_notice(&mut l, &p, &h, 0).unwrap();
        assert_eq!((l.texts.x.len(), l.rects.x0.len()), (9, LEGEND_RECTS));
    }
}
