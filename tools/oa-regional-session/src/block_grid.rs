//! Screen-space grid index for the data-block declutter pass (shell, B1/B3/B7).
//!
//! Placing a block tests each candidate position against every placed block, symbol, warning
//! text row and map label. Done against all of them that is quadratic in the target count. The
//! grid lets a candidate test only the obstacles in the cells it covers. It removes tests that
//! cannot hit and changes nothing else: a candidate's cost is a sum (or an any) of overlaps, so
//! the cells visited, and the order of the obstacles inside them, cannot change a result.
//!
//! An obstacle is listed in every cell its bounds cover. Bounds outside the screen are clamped
//! to the edge cells, never dropped, so an obstacle partly or wholly off screen is still found
//! by a candidate that reaches it. The storage is sized once, from the session's track capacity,
//! and cleared for each pass; a pass that needs more is an error, not a skipped test.

use crate::surveillance::overlap_area;
use oa_display::core::font::TextBounds;

/// Side of a grid cell, in canvas pixels.
///
/// Derivation: the largest block the renderer draws in the usual case is four rows (callsign,
/// altitude, tag line, Mode A line) in the 10 px block font at its 14 px row pitch, with its
/// text clearance: 3 * 14 + 16 = 58 px high, and as wide as its longest usual row, the 18 byte
/// Mode A line: 18 * 10 + 4 = 184 px. The obstacles that outnumber everything else are the
/// target symbols (`symbol_bounds`: 19 px square), so the cell is the next power of two above a
/// symbol, 32 px: a symbol lies in at most 2 by 2 cells and a usual block in at most 7 by 3
/// (184 / 32 and 58 / 32 rounded up, plus one for where it starts), so a candidate visits about
/// twenty cells. Cells much smaller list a block in more cells for no fewer tests, and cells as
/// wide as the block put its whole neighbourhood in one chain: at 4,000 aircraft on the
/// scale-test scope the frame took 1.74 s at 16 px, 1.56 s at 24 px, 1.61 s at 32 px, 1.79 s at
/// 64 px and 2.45 s at 128 px. Correctness does not depend on this size: a wider block (a long
/// tag line is 504 px) simply lists in more cells, which the capacity below allows for.
pub(crate) const BLOCK_GRID_CELL_PX: i32 = 32;
const CELL_PX_U32: u32 = 32;
const _: () = assert!(BLOCK_GRID_CELL_PX as u32 == CELL_PX_U32);

/// Most cells one target's block and symbol can be listed in, from the widest block there can be:
/// the longest row of a block is the 50 byte tag line (traffic.rs), 50 * 10 + 4 = 504 px, which
/// at 32 px cells covers at most 17 columns (504 / 32 rounded up, plus one for the offset), by 3
/// rows for a block of four rows (58 px), plus 4 for the symbol (2 columns by 2 rows).
const ENTRIES_PER_TARGET: usize = 17 * 3 + 4;
/// Entries for the warning text and the map labels, whose count the targets do not bound. A scope
/// carries at most [`MAX_TEXT_ROWS`] text rows; a row lists in one to a few cells, so this holds
/// that many at 2.6 cells each. A scope that needs more fails its frame with the capacity error.
pub(crate) const BLOCK_GRID_TEXT_ENTRIES: usize = 262_144;
const MAX_TEXT_ROWS: usize = 100_000;
const _: () = assert!(BLOCK_GRID_TEXT_ENTRIES > MAX_TEXT_ROWS);

/// The four lists of obstacles a pass keeps.
pub(crate) const BLOCK_KIND_PRIORITY: usize = 0;
pub(crate) const BLOCK_KIND_PLACED: usize = 1;
pub(crate) const BLOCK_KIND_SYMBOL: usize = 2;
pub(crate) const BLOCK_KIND_LABEL: usize = 3;
const KINDS: usize = 4;

const NIL: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Entry {
    next: u32,
    id: u32,
}

/// The index. `heads` holds, for each kind and cell, the newest entry of a chain through
/// `entries`; both are allocated at construction and never grow.
pub(crate) struct BlockGrid {
    heads: Vec<u32>,
    entries: Vec<Entry>,
    entry_capacity: usize,
    cell_capacity: usize,
    /// What the index was sized for, so a copy can be sized the same.
    max_tracks: usize,
    width: u32,
    height: u32,
    text_entries: usize,
    cols: usize,
    rows: usize,
    /// Tests: lay blocks out with the exhaustive placement instead of the index.
    #[cfg(test)]
    pub(crate) exhaustive: bool,
}

fn cells_across(pixels: u32) -> Result<usize, String> {
    usize::try_from(pixels.div_ceil(CELL_PX_U32).max(1))
        .map_err(|_| "data block index width is unrepresentable".to_owned())
}

/// The cell holding pixel `v`, clamped to the grid (`cells` is at least one).
fn cell_index(v: i32, cells: usize) -> usize {
    let last = cells.saturating_sub(1);
    usize::try_from(v.max(0) / BLOCK_GRID_CELL_PX).map_or(last, |cell| cell.min(last))
}

impl BlockGrid {
    /// An index for a scope `width` by `height` pixels and up to `max_tracks` targets, with room
    /// for `text_entries` listings of warning text and map labels.
    pub(crate) fn new(
        max_tracks: usize,
        width: u32,
        height: u32,
        text_entries: usize,
    ) -> Result<Self, String> {
        let cell_capacity = cells_across(width)?
            .checked_mul(cells_across(height)?)
            .ok_or("data block index cell count overflow")?;
        let entry_capacity = max_tracks
            .checked_mul(ENTRIES_PER_TARGET)
            .and_then(|entries| entries.checked_add(text_entries))
            .filter(|&entries| entries < usize::try_from(NIL).unwrap_or(usize::MAX))
            .ok_or("data block index entry capacity overflow")?;
        let heads = cell_capacity
            .checked_mul(KINDS)
            .ok_or("data block index head count overflow")?;
        Ok(Self {
            heads: vec![NIL; heads],
            entries: Vec::with_capacity(entry_capacity),
            entry_capacity,
            cell_capacity,
            max_tracks,
            width,
            height,
            text_entries,
            cols: 1,
            rows: 1,
            #[cfg(test)]
            exhaustive: false,
        })
    }

    /// A fresh index sized as this one (a checkpoint copy keeps no pass state).
    pub(crate) fn empty_like(&self) -> Result<Self, String> {
        Self::new(self.max_tracks, self.width, self.height, self.text_entries)
    }

    /// Starts a pass over a scope `width` by `height` pixels: nothing is listed.
    pub(crate) fn begin(&mut self, width: u32, height: u32) -> Result<(), String> {
        let cols = cells_across(width)?;
        let rows = cells_across(height)?;
        let cells = cols
            .checked_mul(rows)
            .filter(|&cells| cells <= self.cell_capacity)
            .ok_or("data block index grid exceeds its allocation")?;
        self.cols = cols;
        self.rows = rows;
        self.heads
            .get_mut(..cells * KINDS)
            .ok_or("data block index heads are shorter than their grid")?
            .fill(NIL);
        self.entries.clear();
        Ok(())
    }

    /// The cells `bounds` covers, as first and last column and row; none when it covers no pixel
    /// (and so overlaps nothing).
    fn span(&self, bounds: TextBounds) -> Option<(usize, usize, usize, usize)> {
        (bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0).then(|| {
            (
                cell_index(bounds.x0, self.cols),
                cell_index(bounds.x1 - 1, self.cols),
                cell_index(bounds.y0, self.rows),
                cell_index(bounds.y1 - 1, self.rows),
            )
        })
    }

    /// Lists obstacle `id` of `kind` in every cell `bounds` covers. Running out of entries is an
    /// error: a test that cannot be made is never left out.
    pub(crate) fn insert(
        &mut self,
        kind: usize,
        id: usize,
        bounds: TextBounds,
    ) -> Result<(), String> {
        let Some((first_col, last_col, first_row, last_row)) = self.span(bounds) else {
            return Ok(());
        };
        let id = u32::try_from(id).map_err(|_| "data block index id exceeds u32")?;
        let cells = self.cols * self.rows;
        for row in first_row..=last_row {
            for col in first_col..=last_col {
                if self.entries.len() >= self.entry_capacity {
                    return Err("data block index capacity exhausted".into());
                }
                let slot = u32::try_from(self.entries.len())
                    .map_err(|_| "data block index slot exceeds u32")?;
                let head = self
                    .heads
                    .get_mut(kind * cells + row * self.cols + col)
                    .ok_or("data block index cell is outside its grid")?;
                self.entries.push(Entry { next: *head, id });
                *head = slot;
            }
        }
        Ok(())
    }

    /// Calls `visit(id, col, row)` for every listing in the cells `query` covers; stops when it
    /// returns true, and says whether it did.
    fn visit(
        &self,
        kind: usize,
        query: TextBounds,
        mut visit: impl FnMut(usize, usize, usize) -> bool,
    ) -> bool {
        let Some((first_col, last_col, first_row, last_row)) = self.span(query) else {
            return false;
        };
        let cells = self.cols * self.rows;
        for row in first_row..=last_row {
            for col in first_col..=last_col {
                let mut at = self
                    .heads
                    .get(kind * cells + row * self.cols + col)
                    .copied()
                    .unwrap_or(NIL);
                // A chain holds each entry of this pass at most once, so it is no longer than the
                // entries are many; the bound only stops a chain left over from an earlier pass.
                for _ in 0..self.entries.len() {
                    if at == NIL {
                        break;
                    }
                    // A chain holds only slots this pass pushed, so the entry is always there.
                    let Some(entry) = usize::try_from(at)
                        .ok()
                        .and_then(|slot| self.entries.get(slot))
                    else {
                        break;
                    };
                    if usize::try_from(entry.id).is_ok_and(|id| visit(id, col, row)) {
                        return true;
                    }
                    at = entry.next;
                }
            }
        }
        false
    }

    /// The sum of the overlap areas of `query` with the obstacles of `kind` (`items`, each
    /// measured by `bounds`). An obstacle listed in several cells is counted once: in the cell
    /// holding the top left corner of its overlap with `query`.
    pub(crate) fn overlap_sum<T>(
        &self,
        kind: usize,
        query: TextBounds,
        items: &[T],
        bounds: impl Fn(&T) -> TextBounds,
    ) -> i64 {
        let mut sum = 0i64;
        self.visit(kind, query, |id, col, row| {
            if let Some(item) = items.get(id) {
                let other = bounds(item);
                // No overlap adds nothing, in whichever cell it is met.
                if cell_index(query.x0.max(other.x0), self.cols) == col
                    && cell_index(query.y0.max(other.y0), self.rows) == row
                {
                    sum = sum.saturating_add(overlap_area(query, other));
                }
            }
            false
        });
        sum
    }

    /// Whether any obstacle of `kind` overlaps `query`.
    pub(crate) fn any_overlap<T>(
        &self,
        kind: usize,
        query: TextBounds,
        items: &[T],
        bounds: impl Fn(&T) -> TextBounds,
    ) -> bool {
        self.visit(kind, query, |id, _, _| {
            items
                .get(id)
                .is_some_and(|item| overlap_area(query, bounds(item)) > 0)
        })
    }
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

    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    fn range(state: &mut u64, low: i32, high: i32) -> i32 {
        low + i32::try_from(lcg(state) % u64::try_from(high - low).unwrap()).unwrap()
    }

    fn rect(state: &mut u64) -> TextBounds {
        // Mostly block-sized, some very wide or tall, some empty, many off screen.
        let (x0, y0) = (range(state, -400, 1200), range(state, -400, 1000));
        let (w, h) = match lcg(state) % 8 {
            0 => (range(state, 0, 3), range(state, 0, 3)),
            1 => (range(state, 300, 1500), range(state, 10, 40)),
            2 => (range(state, 10, 40), range(state, 300, 1200)),
            _ => (range(state, 8, 200), range(state, 8, 70)),
        };
        TextBounds {
            x0,
            y0,
            x1: x0 + w,
            y1: y0 + h,
        }
    }

    // Mutation killed: skip a covered cell, count a multi-cell obstacle twice or not at all, lose
    // an off-screen obstacle, or answer "any" from a cell the query does not cover.
    // Derivation: the sum and the any of the grid equal a pass over every obstacle, for queries
    // and obstacles of every size, empty, wholly outside the 800 by 600 screen and across its
    // edges (the clamped cells).
    // REQ: OA-REG-019
    #[test]
    fn the_grid_sums_and_finds_what_a_pass_over_every_obstacle_does() {
        let mut state = 7u64;
        for round in 0..40 {
            let mut grid = BlockGrid::new(0, 800, 600, 200_000).unwrap();
            grid.begin(800, 600).unwrap();
            let items: Vec<TextBounds> = (0..150).map(|_| rect(&mut state)).collect();
            for (id, item) in items.iter().enumerate() {
                grid.insert(BLOCK_KIND_PLACED, id, *item).unwrap();
            }
            let other: Vec<TextBounds> = (0..30).map(|_| rect(&mut state)).collect();
            for (id, item) in other.iter().enumerate() {
                grid.insert(BLOCK_KIND_LABEL, id, *item).unwrap();
            }
            for _ in 0..200 {
                let query = rect(&mut state);
                let want = items
                    .iter()
                    .fold(0i64, |sum, &item| sum + overlap_area(query, item));
                let got = grid.overlap_sum(BLOCK_KIND_PLACED, query, &items, |b| *b);
                assert_eq!(got, want, "sum, round {round}, query {query:?}");
                let any = grid.any_overlap(BLOCK_KIND_PLACED, query, &items, |b| *b);
                assert_eq!(
                    any,
                    items.iter().any(|&item| overlap_area(query, item) > 0),
                    "any, round {round}, query {query:?}"
                );
                let want_other = other
                    .iter()
                    .fold(0i64, |sum, &item| sum + overlap_area(query, item));
                assert_eq!(
                    grid.overlap_sum(BLOCK_KIND_LABEL, query, &other, |b| *b),
                    want_other
                );
                assert_eq!(
                    grid.overlap_sum(BLOCK_KIND_SYMBOL, query, &other, |b| *b),
                    0,
                    "an empty kind sums to nothing"
                );
            }
        }
    }

    // Mutation killed: clamp an off-screen bound to the wrong edge, or drop it.
    // Derivation: a block 40 px wide wholly left of the screen (x -100 to -60) and one wholly
    // below it are listed in the edge cells, and a candidate over the same off-screen pixels (x
    // -90 to -70) finds the first; a candidate on screen, which cannot touch either, finds none.
    // REQ: OA-REG-019
    #[test]
    fn obstacles_off_the_screen_are_found_by_candidates_that_reach_them() {
        let mut grid = BlockGrid::new(0, 800, 600, 1_000).unwrap();
        grid.begin(800, 600).unwrap();
        let left = TextBounds {
            x0: -100,
            y0: 100,
            x1: -60,
            y1: 130,
        };
        let below = TextBounds {
            x0: 300,
            y0: 700,
            x1: 360,
            y1: 740,
        };
        let items = [left, below];
        grid.insert(BLOCK_KIND_PLACED, 0, left).unwrap();
        grid.insert(BLOCK_KIND_PLACED, 1, below).unwrap();
        let probe = |x0, y0, x1, y1| {
            grid.overlap_sum(
                BLOCK_KIND_PLACED,
                TextBounds { x0, y0, x1, y1 },
                &items,
                |b| *b,
            )
        };
        assert_eq!(probe(-90, 110, -70, 120), 20 * 10);
        assert_eq!(probe(310, 710, 330, 730), 20 * 20);
        assert_eq!(probe(0, 100, 60, 130), 0);
        assert_eq!(probe(300, 560, 360, 600), 0);
    }

    // Mutation killed: let the entries grow, skip a listing at capacity, or keep a listing
    // from the pass before.
    // Derivation: 64 px by 64 px at 32 px cells is 4 listings (2 by 2), so a 5-entry text
    // allowance holds one such obstacle and refuses the second with an error rather than leaving
    // it out. A new pass starts empty and the allocation stays as it was.
    // REQ: OA-REG-019
    #[test]
    fn running_out_of_entries_is_an_error_and_a_new_pass_starts_empty() {
        let mut grid = BlockGrid::new(0, 800, 600, 5).unwrap();
        let reserved = grid.entries.capacity();
        assert!(reserved >= 5);
        grid.begin(800, 600).unwrap();
        let block = TextBounds {
            x0: 32,
            y0: 32,
            x1: 96,
            y1: 96,
        };
        grid.insert(BLOCK_KIND_PLACED, 0, block).unwrap();
        assert_eq!(grid.entries.len(), 4);
        assert_eq!(
            grid.insert(BLOCK_KIND_PLACED, 1, block),
            Err("data block index capacity exhausted".to_owned())
        );
        assert_eq!(grid.entries.len(), 5, "the one left fits and is filled");
        grid.begin(800, 600).unwrap();
        assert!(grid.entries.is_empty());
        let cells = 25 * 19;
        assert_eq!(grid.heads.len(), cells * KINDS);
        assert!(
            grid.heads.iter().all(|&head| head == NIL),
            "every head is cleared"
        );
        assert_eq!(
            grid.overlap_sum(BLOCK_KIND_PLACED, block, &[block], |b| *b),
            0
        );
        grid.insert(BLOCK_KIND_PLACED, 0, block).unwrap();
        assert_eq!(grid.entries.capacity(), reserved);
    }

    // Mutation killed: take the size of the grid from a pass instead of the allocation, or list
    // an empty box.
    // Derivation: a grid made for 800 by 600 (25 by 19 cells) refuses a pass over 1,600 by 1,200
    // and accepts a smaller one; a box with no area lists nothing; a copy has the same capacity.
    // REQ: OA-REG-019
    #[test]
    fn a_pass_larger_than_the_allocation_is_refused_and_empty_boxes_are_not_listed() {
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        assert_eq!(
            grid.begin(1_600, 1_200),
            Err("data block index grid exceeds its allocation".to_owned())
        );
        grid.begin(640, 480).unwrap();
        let empty = TextBounds {
            x0: 50,
            y0: 50,
            x1: 50,
            y1: 90,
        };
        grid.insert(BLOCK_KIND_PLACED, 0, empty).unwrap();
        assert!(grid.entries.is_empty());
        let flat = TextBounds {
            x0: 50,
            y0: 50,
            x1: 90,
            y1: 50,
        };
        grid.insert(BLOCK_KIND_PLACED, 0, flat).unwrap();
        assert!(grid.entries.is_empty());
        let copy = grid.empty_like().unwrap();
        assert_eq!(copy.entry_capacity, 10 * ENTRIES_PER_TARGET + 100);
        assert_eq!(copy.cell_capacity, 25 * 19);
        assert_eq!(copy.heads.len(), 25 * 19 * KINDS);
    }

    // Mutation killed: change the arithmetic of the entries one target needs.
    // Derivation: the widest block is a 50 byte tag line, 50 * 10 + 4 = 504 px; at 32 px cells it
    // starts in one of 504 / 32 = 15.75, rounded up to 16, columns and may cross into a 17th; its
    // four rows are 58 px, 2 cells high plus one for where it starts, 3; the symbol (19 px) is in
    // at most 2 columns by 2 rows, 4. So 17 * 3 + 4 = 55 listings.
    // REQ: OA-REG-019
    #[test]
    fn one_target_is_budgeted_the_listings_of_its_widest_block_and_its_symbol() {
        assert_eq!(ENTRIES_PER_TARGET, 55);
        assert_eq!(BLOCK_GRID_CELL_PX, 32);
        assert_eq!(CELL_PX_U32, 32);
        let widest = (504 + BLOCK_GRID_CELL_PX - 1) / BLOCK_GRID_CELL_PX + 1;
        assert_eq!(widest, 17);
    }
}
