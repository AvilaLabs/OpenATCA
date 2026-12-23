//! The `ISR` word of the aircraft held at 5 NM, written once every block has its place
//! (OA-DSP-181): after the block's tags, or on a row of its own, only where it covers no text, no
//! position symbol and no swatch of the weather legend. It keeps the 2 px clearance of every other
//! text, and shares it only with the rows of its own block, as those rows share it with each other.
//! It is no part of a block, so it moves, shortens and leaves out nothing; where it has no room it
//! is not written and is counted for the status strip. Without an aircraft so marked nothing here
//! reads or writes the frame. Display only. Class: shell.

use crate::declutter::{block_bounds_in_view, rect_row_bounds, symbol_bounds, text_row_bounds};
use oa_display::core::font::{text_block_bounds_px, TextBounds};
use oa_display::core::list::{push_text, DisplayList, ALIGN_LEFT};
use oa_display::core::project::{project, Projection};
use oa_display::core::traffic::{
    block_pitch, block_span, targets_columns, BlockSpans, IsrMark, TargetColumns, ISR_TAG,
    LAYER_BLOCK,
};
use oa_scope_core::frame::Replay;
use std::ops::Range;

/// Text rows of the list left to what is drawn after: the strip's notices.
const ROWS_LEFT: usize = 64;
/// Their text, bytes.
const BYTES_LEFT: usize = 4_096;
/// Most boxes a frame's words are tested against in all. Crowded traffic would otherwise cost the
/// frame the marked aircraft times the rows beside them; a mark whose turn comes after the last
/// test is not tried and is counted as not shown (OA-DSP-181).
pub const BOX_TESTS_MAX: usize = 100_000;

/// Writes the `ISR` of every marked target that has room for it and records how many have none.
/// Called after the last thing drawn on the scope, so that nothing is drawn over the word. `swatches`
/// are the rectangle rows of the weather legend, which the word keeps clear of as the blocks do.
pub fn append_isr(scope: &mut Replay, swatches: Range<usize>) -> Result<(), String> {
    let targets = targets_columns(&scope.set);
    append_isr_to(
        &mut scope.list,
        &mut scope.spans,
        &targets,
        &scope.view.proj,
        swatches,
    )
}

/// [`append_isr`] over the parts of a scope.
pub fn append_isr_to(
    list: &mut DisplayList,
    spans: &mut BlockSpans,
    targets: &TargetColumns<'_>,
    projection: &Projection,
    swatches: Range<usize>,
) -> Result<(), String> {
    append_isr_within(list, spans, targets, projection, swatches, BOX_TESTS_MAX)
}

/// [`append_isr_to`] with `tests` box tests to spend.
pub fn append_isr_within(
    list: &mut DisplayList,
    spans: &mut BlockSpans,
    targets: &TargetColumns<'_>,
    projection: &Projection,
    swatches: Range<usize>,
    mut tests: usize,
) -> Result<(), String> {
    if spans.isr_marks().is_empty() {
        spans.set_isr_not_shown(0);
        return Ok(());
    }
    let mut taken = Taken::of(list, targets, projection, swatches)?;
    let mut not_shown = 0;
    for &mark in spans.isr_marks() {
        if tests == 0 {
            not_shown += 1;
            continue;
        }
        let room = list.texts.x.len() + ROWS_LEFT < list.caps.texts
            && list.text.len() + BYTES_LEFT < list.caps.text_bytes;
        let own = block_span(spans, mark.target as usize);
        let free = places(list, own, mark)?
            .into_iter()
            .flatten()
            .map(|(at, align)| {
                let bounds = word_bounds(at, mark.size, align, ISR_TAG.len());
                (at, align, bounds)
            })
            .find(|&(_, _, bounds)| {
                block_bounds_in_view(projection, bounds) && taken.clear(bounds, own, &mut tests)
            });
        let Some((at, align, bounds)) = free.filter(|_| room) else {
            not_shown += 1;
            continue;
        };
        push_text(list, at, mark.size, align, mark.ink, LAYER_BLOCK, ISR_TAG)
            .map_err(|e| format!("ISR row: {e:?}"))?;
        taken.push(bounds, None);
    }
    spans.set_isr_not_shown(not_shown);
    Ok(())
}

/// Where the word may start, 1/16 pixel, and its alignment.
type Place = ((i32, i32), u8);

/// The box of `chars` characters on one row, as [`text_row_bounds`] measures a row.
fn word_bounds(at: (i32, i32), size: u8, align: u8, chars: usize) -> TextBounds {
    text_block_bounds_px(at, size, align, chars, 1, u32::from(size).saturating_add(2))
}

/// Where the word of `mark` may stand, best first: after its block's tags, then under the last row
/// the block shows; for a target with no block, where its first row would be. None for a block the
/// declutter left out.
fn places(
    list: &DisplayList,
    span: Option<(usize, usize)>,
    mark: IsrMark,
) -> Result<[Option<Place>; 2], String> {
    let Some((first, rows)) = span else {
        return Ok([Some((mark.anchor, mark.align)), None]);
    };
    let shown = |row: usize| list.texts.len.get(row).is_some_and(|&len| len > 0);
    let at = |row: usize| Some((*list.texts.x.get(row)?, *list.texts.y.get(row)?));
    let beside = match mark.tag_row.map(|row| first + usize::from(row)) {
        // The tags were shortened away: the word goes with them.
        Some(row) if !shown(row) => return Ok([None, None]),
        Some(row) => {
            let tags = text_row_bounds(list, row)?;
            let width = |chars| {
                let b = word_bounds((0, 0), mark.size, ALIGN_LEFT, chars);
                b.x1 - b.x0
            };
            // One character's gap after the last tag; a box holds 2 px of clearance.
            let x = tags.x1 - 2 + (width(2) - width(1));
            at(row).map(|(_, y)| ((x.saturating_mul(16), y), ALIGN_LEFT))
        }
        None => None,
    };
    let under = (first..first + rows)
        .rev()
        .find(|&row| shown(row))
        .and_then(|row| {
            let (x, y) = at(row)?;
            let y = y.saturating_add(block_pitch(mark.size) * 16);
            Some(((x, y), *list.texts.align.get(row)?))
        });
    Ok([beside, under])
}

/// Whether two boxes share a pixel.
fn meet(a: TextBounds, b: TextBounds) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// Whether two rows of one block may stand as `row` and `word` do: their boxes may meet in the
/// 2 px of clearance above and below, not to the side and not in their ink.
fn meet_in_block(row: TextBounds, word: TextBounds) -> bool {
    let ink = TextBounds {
        y0: row.y0 + 2,
        y1: row.y1 - 2,
        ..row
    };
    let word_ink = TextBounds {
        y0: word.y0 + 2,
        y1: word.y1 - 2,
        ..word
    };
    meet(ink, word_ink)
}

/// Side of a cell of [`Taken`], pixels: a word lies in at most 3 by 2.
const CELL_PX: i32 = 32;
/// The end of a cell's chain.
const NIL: u32 = u32::MAX;

/// The box of every text row the frame shows, with its row, of every position symbol, of every swatch
/// of the weather legend, and of every word written, by the cells of the screen each covers.
struct Taken {
    boxes: Vec<(TextBounds, Option<usize>)>,
    /// Cells across and down.
    size: (i32, i32),
    /// For each cell the newest entry of its chain through `entries`: the entry before it and a box.
    heads: Vec<u32>,
    entries: Vec<(u32, u32)>,
}

impl Taken {
    /// No box, on a screen of `width` by `height` pixels.
    fn new(width: u32, height: u32) -> Self {
        let cells = |pixels: u32| i32::try_from(pixels).unwrap_or(i32::MAX) / CELL_PX + 1;
        let size = (cells(width), cells(height));
        let count = usize::try_from(i64::from(size.0) * i64::from(size.1)).unwrap_or(0);
        Self {
            boxes: Vec::new(),
            size,
            heads: vec![NIL; count],
            entries: Vec::new(),
        }
    }

    fn of(
        list: &DisplayList,
        targets: &TargetColumns<'_>,
        projection: &Projection,
        swatches: Range<usize>,
    ) -> Result<Self, String> {
        let mut taken = Self::new(projection.width, projection.height);
        taken.boxes.reserve(list.texts.x.len() + targets.addr.len());
        for (row, &len) in list.texts.len.iter().enumerate() {
            if len > 0 {
                taken.push(text_row_bounds(list, row)?, Some(row));
            }
        }
        for (&lat, &lon) in targets.lat_e7.iter().zip(targets.lon_e7) {
            if let Some(center) = project(projection, lat, lon) {
                taken.push(symbol_bounds(center), None);
            }
        }
        for bounds in swatches.filter_map(|row| rect_row_bounds(list, row)) {
            taken.push(bounds, None);
        }
        Ok(taken)
    }

    /// The cells of the screen `b` has a pixel in: columns, then rows.
    fn cells(&self, b: TextBounds) -> [std::ops::RangeInclusive<i32>; 2] {
        let span = |from: i32, to: i32, cells: i32| {
            from.div_euclid(CELL_PX).max(0)..=(to - 1).div_euclid(CELL_PX).min(cells - 1)
        };
        [span(b.x0, b.x1, self.size.0), span(b.y0, b.y1, self.size.1)]
    }

    fn cell(&self, column: i32, row: i32) -> usize {
        usize::try_from(i64::from(row) * i64::from(self.size.0) + i64::from(column))
            .unwrap_or(usize::MAX)
    }

    /// Adds a box, the one of text row `row` when it is one. A box off the screen is met by no word.
    fn push(&mut self, bounds: TextBounds, row: Option<usize>) {
        let number = u32::try_from(self.boxes.len()).unwrap_or(NIL);
        self.boxes.push((bounds, row));
        let [columns, rows] = self.cells(bounds);
        for down in rows {
            for across in columns.clone() {
                let cell = self.cell(across, down);
                let entry = u32::try_from(self.entries.len()).unwrap_or(NIL);
                if let Some(head) = self.heads.get_mut(cell) {
                    self.entries.push((*head, number));
                    *head = entry;
                }
            }
        }
    }

    /// Whether the word of the block whose first row and row count are `own` may stand at `word`,
    /// a box in view. Each box looked at takes one of `tests`; false when they run out.
    fn clear(&self, word: TextBounds, own: Option<(usize, usize)>, tests: &mut usize) -> bool {
        let [columns, rows] = self.cells(word);
        for down in rows {
            for across in columns.clone() {
                let mut next = self.heads.get(self.cell(across, down)).copied();
                while let Some(&(before, number)) =
                    next.and_then(|entry| self.entries.get(entry as usize))
                {
                    if *tests == 0 {
                        return false;
                    }
                    *tests -= 1;
                    if self
                        .boxes
                        .get(number as usize)
                        .is_some_and(|&(b, row)| in_the_way(b, row, word, own))
                    {
                        return false;
                    }
                    next = Some(before);
                }
            }
        }
        true
    }
}

/// Whether the box `b`, of text row `row` when it is one, keeps the word of the block `own` from
/// standing at `word`.
fn in_the_way(
    b: TextBounds,
    row: Option<usize>,
    word: TextBounds,
    own: Option<(usize, usize)>,
) -> bool {
    match (row, own) {
        (Some(row), Some((first, rows))) if (first..first + rows).contains(&row) => {
            meet_in_block(b, word)
        }
        _ => meet(b, word),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // Derivation: the cells only leave out boxes that cannot meet the word, so the answer is that
    // of every box looked at. Boxes on, across and off a screen of 400 by 300, some of them rows of
    // the word's own block, and words in view.
    // REQ: OA-DSP-181
    #[test]
    fn the_cells_give_the_answer_of_every_box() {
        let mut seed = 0x5eed_u64;
        let mut next = move |lo: i32, hi: i32| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            lo + i32::try_from((seed >> 33) % u64::try_from(hi - lo).unwrap()).unwrap()
        };
        let (mut free, mut met) = (0, 0);
        for _ in 0..400 {
            let mut taken = Taken::new(400, 300);
            for row in 0..usize::try_from(next(1, 60)).unwrap() {
                let (x, y) = (next(-120, 460), next(-60, 340));
                let b = TextBounds {
                    x0: x,
                    y0: y,
                    x1: x + next(1, 200),
                    y1: y + next(1, 40),
                };
                taken.push(b, (next(0, 4) != 0).then_some(row));
            }
            for _ in 0..50 {
                let (x, y) = (next(2, 364), next(2, 282));
                let word = TextBounds {
                    x0: x,
                    y0: y,
                    x1: x + 34,
                    y1: y + 16,
                };
                let own = (next(0, 2) == 0).then(|| (usize::try_from(next(0, 50)).unwrap(), 4));
                let want = !taken
                    .boxes
                    .iter()
                    .any(|&(b, row)| in_the_way(b, row, word, own));
                let mut tests = usize::MAX;
                assert_eq!(taken.clear(word, own, &mut tests), want, "{word:?} {own:?}");
                // One test too few for the whole look is a no.
                let mut fewer = (usize::MAX - tests).saturating_sub(1);
                assert!(tests == usize::MAX || !taken.clear(word, own, &mut fewer));
                if want {
                    free += 1;
                } else {
                    met += 1;
                }
            }
        }
        assert!(free > 1_000 && met > 1_000, "{free} {met}");
    }
}
