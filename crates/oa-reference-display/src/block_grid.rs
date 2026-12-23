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

use crate::declutter::{overlap_area, BlockGroup};
use oa_display::core::font::TextBounds;
use std::sync::atomic::{AtomicU64, Ordering};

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
pub const BLOCK_GRID_CELL_PX: i32 = 32;
const CELL_PX_U32: u32 = 32;
const _: () = assert!(BLOCK_GRID_CELL_PX as u32 == CELL_PX_U32);

/// Most cells one target's block and symbol can be listed in, from the widest block there can be:
/// the longest row of a block is the 50 byte tag line (traffic.rs), 50 * 10 + 4 = 504 px, which
/// at 32 px cells covers at most 17 columns (504 / 32 rounded up, plus one for the offset), by 3
/// rows for a block of four rows (58 px), plus 4 for the symbol (2 columns by 2 rows).
const ENTRIES_PER_TARGET: usize = 17 * 3 + 4 + LEADER_ENTRIES;
/// Cells the box of one leader line is listed in: the longest line a block that is not alerted may
/// have is 160 px (and an alerted block's can be longer, but a longer box is listed in as many
/// cells as it covers, which the budget of the widest block above allows for), so at most 7 by 7.
const LEADER_ENTRIES: usize = 49;
/// Entries for the warning text and the map labels, whose count the targets do not bound. A scope
/// carries at most [`MAX_TEXT_ROWS`] text rows; a row lists in one to a few cells, so this holds
/// that many at 2.6 cells each. A scope that needs more fails its frame with the capacity error.
pub const BLOCK_GRID_TEXT_ENTRIES: usize = 262_144;
const MAX_TEXT_ROWS: usize = 100_000;
const _: () = assert!(BLOCK_GRID_TEXT_ENTRIES > MAX_TEXT_ROWS);

/// The five lists of obstacles a pass keeps.
pub const BLOCK_KIND_PRIORITY: usize = 0;
pub const BLOCK_KIND_PLACED: usize = 1;
pub const BLOCK_KIND_SYMBOL: usize = 2;
pub const BLOCK_KIND_LABEL: usize = 3;
/// The leader lines of the blocks placed so far, listed by the box of each line.
pub const BLOCK_KIND_LEADER: usize = 4;
const KINDS: usize = 5;

const NIL: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Entry {
    next: u32,
    id: u32,
}

/// The index. `heads` holds, for each kind and cell, the newest entry of a chain through
/// `entries`; both are allocated at construction and never grow.
/// The places of one block that the view or a symbol takes: one bit for each candidate place, and
/// the size of the block the bits were made for (a block of another size has other places).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceMask {
    pub taken: u64,
    pub width: i32,
    pub height: i32,
}

impl PlaceMask {
    /// The record of a block's places (`None`: not known this pass, which no block matches).
    pub fn of(taken: Option<u64>, (width, height): (i32, i32)) -> Self {
        Self {
            taken: taken.unwrap_or(0),
            width: if taken.is_some() { width } else { -1 },
            height,
        }
    }
}

pub struct BlockGrid {
    heads: Vec<u32>,
    /// The summed-area table of the symbol boxes (see [`BlockGrid::add_symbol`]); empty when the
    /// grid was made for no targets.
    sat: Vec<i32>,
    /// One row of the first running sum while the table is finished, made with the table so a
    /// frame allocates nothing for it; as wide as a table row, empty when the table is.
    count_row: Vec<i32>,
    /// Width and height of the table in this pass, in entries; zero when the table is off.
    sat_w: usize,
    sat_h: usize,
    /// What the finished table was built for: the frame's width and height, the top of the view
    /// (which the caller's per-block flags depend on), how many boxes it was
    /// offered (listed ones included) and a 64-bit check over every one of their four edges
    /// ([`boxes_check`]); `None` while it is empty, being built, or stale.
    sat_key: Option<(u32, u32, u32, usize, u64)>,
    /// The frame size of the pass in progress.
    frame: (u32, u32),
    /// Per grid cell, how many of the pass's symbol boxes have their middle pixel in the cell
    /// ([`BlockGrid::symbol_in_whole_cell`]); built and kept with the symbol table, and empty
    /// when the grid was made for no targets.
    middles: Vec<u16>,
    entries: Vec<Entry>,
    /// Whether any obstacle of the kind is listed in this pass; a kind with none is not visited.
    listed: [bool; KINDS],
    /// The listings of symbols walked in this pass, which is the work the table saves
    /// ([`BlockGrid::tabulate_symbols`]). A count and not a time, so a replay counts the same. An
    /// atomic only so that a scope can be shared between threads: a pass has the index to itself.
    walked: AtomicU64,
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
    #[cfg(any(test, feature = "test-support"))]
    pub exhaustive: bool,
    /// Tests: build the table with the pass, whatever the symbols' density.
    #[cfg(any(test, feature = "test-support"))]
    pub always_table: bool,
    /// Tests: a pass with no table to keep starts on the lists and goes over to the table before
    /// the block of this number, whatever was walked; past the last block it never does.
    #[cfg(any(test, feature = "test-support"))]
    pub switch_at: Option<usize>,
    /// Tests: how many passes went from the lists to the table.
    #[cfg(any(test, feature = "test-support"))]
    pub switches: usize,
    /// The blocks the last finished pass placed, in order, and the list that pass's successor
    /// fills; grown on first use, never beyond the pass's group count.
    pub prev_placed: Vec<TextBounds>,
    /// The place each block had in the last frame's last pass (the aircraft's address and the
    /// place, as [`crate::declutter`] numbers them), by address, and the list the pass fills;
    /// a block keeps its place while that is clear.
    pub prev_places: Vec<(u32, u8)>,
    pub spare_places: Vec<(u32, u8)>,
    /// The leader lines of the blocks the pass has placed, 1/16 pixel, by the id they are listed
    /// under, and the list of the pass before.
    pub leaders: Vec<((i32, i32), (i32, i32))>,
    pub spare_placed: Vec<TextBounds>,
    /// The places of each block (in the pass's block order) taken by the view or a symbol, as the
    /// last finished pass knew them, and the list that pass's successor fills; kept for a pass
    /// with the same symbols and view (the table was kept).
    pub prev_masks: Vec<PlaceMask>,
    pub spare_masks: Vec<PlaceMask>,
    /// The block groups of the last pass, and the cache it replaced, kept so the next pass fills
    /// the same two buffers.
    pub spare_groups: Vec<BlockGroup>,
    pub spare_updated: Vec<BlockGroup>,
    /// The symbols of the unplaced blocks that held a tag, as the pass left them; the next pass
    /// refills the same buffer.
    pub spare_marks: Vec<(i32, i32)>,
    /// The symbol boxes of the last pass, kept so the next pass fills the same buffer.
    pub spare_symbols: Vec<TextBounds>,
    /// The leader line rows of the last pass, kept so the next pass fills the same buffer.
    pub spare_leaders: Vec<(u32, u32)>,
    /// The leader lines the passes of this frame drew for blocks that had none (the first text row
    /// of the block, the line row), for the pass that follows.
    pub pushed_leaders: Vec<(u32, u32)>,
    /// The map text rows the last pass read, kept so the next pass fills the same buffer.
    pub spare_map_rows: Vec<(usize, TextBounds)>,
    /// Tests: place every block as if no block were known to have a symbol on all its candidate
    /// places.
    #[cfg(any(test, feature = "test-support"))]
    pub no_dead_skip: bool,
    /// Tests: how many blocks had that flag taken from an earlier pass.
    #[cfg(any(test, feature = "test-support"))]
    pub dead_skipped: usize,
}

/// A 64-bit check over the four edges of every box, in order: each edge is mixed in with a
/// multiply by the golden-ratio constant and a fold of the high half into the low, so a moved box
/// or a swapped pair changes it.
pub fn boxes_check(boxes: &[TextBounds]) -> u64 {
    let mut h = 0x9E37_79B9_7F4A_7C15u64;
    for b in boxes {
        for edge in [b.x0, b.y0, b.x1, b.y1] {
            h ^= u64::from(u32::from_ne_bytes(edge.to_ne_bytes()));
            h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^= h >> 32;
        }
    }
    h
}

fn cells_across(pixels: u32) -> Result<usize, String> {
    usize::try_from(pixels.div_ceil(CELL_PX_U32).max(1))
        .map_err(|_| "data block index width is unrepresentable".to_owned())
}

/// Pixels of margin the symbol table keeps on every side of the frame, so a symbol centred on the
/// frame (its box reaches 9 px up and left of the centre, 10 down and right) lies wholly inside.
const SAT_PAD_PX: i32 = 16;
/// The 19 px square of a symbol: the most one symbol adds to the table.
const SYMBOL_AREA: usize = 19 * 19;
// A cell of the table sums at most every symbol's whole area: 12,288 * 361 = 4,435,968, far inside
// `i32` (2,147,483,647), so the additions of a pass cannot overflow with a bounded target count.
/// Largest simultaneous-track capacity of any offline profile (CAP gate J1c asks for 10,000; this is
/// 1.23 times that, so a full 10,000 leaves room for tentative tracks and a late drop).
///
/// The display's tables are sized for it.
pub const MAX_OFFLINE_TRACKS: usize = 12_288;
const _: () = assert!(MAX_OFFLINE_TRACKS * SYMBOL_AREA <= 2_147_483_647);

/// The table is built with the pass when the symbols' summed area times this is at least the
/// table's cells: the symbols cover a quarter of the frame or more.
const SAT_DENSITY_DIV: i64 = 4;

/// A pass on the lists goes over to the table once it has walked one listing of a symbol for this
/// many cells of the table. A listing walked takes about as long as three or four cells swept, so
/// the lists have then cost about a quarter of the table, which the two or three passes of a frame
/// share. Placing the blocks of 1,000 aircraft at 1,920 by 1,080 took 8.7 ms with a listing for 4
/// cells, 7.3 ms with one for 16 and 15.0 ms with one for each (`tests/place_speed.rs`, spread and
/// moving); 200 spread aircraft took the same with each.
const SAT_WALK_DIV: usize = 16;

/// Whether the table is built with the pass: it costs a sweep of every pixel of the frame and a
/// lookup in the lists costs the symbols near the query, so with symbols over a good share of the
/// frame it is sure to be wanted. With fewer it depends on how they crowd, which the pass finds
/// out as it goes ([`BlockGrid::tabulate_symbols`]).
fn table_is_worth_building(boxes: &[TextBounds], cells: usize) -> bool {
    let area: i64 = boxes
        .iter()
        .map(|b| i64::from((b.x1 - b.x0).max(0)) * i64::from((b.y1 - b.y0).max(0)))
        .sum();
    cells > 0 && area.saturating_mul(SAT_DENSITY_DIV) >= i64::try_from(cells).unwrap_or(i64::MAX)
}

/// Entries of a table for a `width` by `height` frame, and its width: one more than the frame and
/// its margins, so the end of a box has a cell.
fn sat_dims(width: u32, height: u32) -> Result<(usize, usize), String> {
    let side = |pixels: u32| {
        usize::try_from(pixels)
            .ok()
            .and_then(|p| p.checked_add(2 * 16 + 1))
            .ok_or("data block index table size overflow")
    };
    let (w, h) = (side(width)?, side(height)?);
    let len = w
        .checked_mul(h)
        .ok_or("data block index table size overflow")?;
    Ok((len, w))
}

/// The cell holding pixel `v`, clamped to the grid (`cells` is at least one).
fn cell_index(v: i32, cells: usize) -> usize {
    let last = cells.saturating_sub(1);
    usize::try_from(v.max(0) / BLOCK_GRID_CELL_PX).map_or(last, |cell| cell.min(last))
}

/// One row of the sweep of [`BlockGrid::finish_symbols`]: `row` holds the difference array on the
/// way in and the summed-area table on the way out; `count` is the first sum's row above, left as
/// this row's; `previous` is the finished row above (empty for the first row). Returns every
/// second-sum cell ORed together, so a sum that passed `i32::MAX` shows as a set sign bit.
fn sweep_row(row: &mut [i32], count: &mut [i32], previous: &[i32]) -> i32 {
    let (mut run_count, mut run_sum, mut reached) = (0i32, 0i32, 0i32);
    if previous.is_empty() {
        for (cell, up) in row.iter_mut().zip(count.iter_mut()) {
            run_count = run_count.wrapping_add(*cell);
            *up = up.wrapping_add(run_count);
            run_sum = run_sum.wrapping_add(*up);
            *cell = run_sum;
            reached |= run_sum;
        }
    } else {
        for ((cell, up), above) in row.iter_mut().zip(count.iter_mut()).zip(previous) {
            run_count = run_count.wrapping_add(*cell);
            *up = up.wrapping_add(run_count);
            run_sum = run_sum.wrapping_add(*up);
            *cell = run_sum.wrapping_add(*above);
            reached |= *cell;
        }
    }
    reached
}

impl BlockGrid {
    /// The buffer the cache the pass before replaced, emptied, with room for `rows`.
    pub fn take_updated_groups(&mut self, rows: usize) -> Vec<BlockGroup> {
        let mut groups = std::mem::take(&mut self.spare_updated);
        groups.clear();
        groups.reserve(rows);
        groups
    }

    /// Keeps the pass's two group buffers for the next pass to fill.
    pub fn keep_groups(&mut self, groups: Vec<BlockGroup>, replaced: Vec<BlockGroup>) {
        self.spare_groups = groups;
        self.spare_updated = replaced;
    }

    /// An index for a scope `width` by `height` pixels and up to `max_tracks` targets, with room
    /// for `text_entries` listings of warning text and map labels.
    pub fn new(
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
        let sat_len = if max_tracks == 0 {
            0
        } else {
            sat_dims(width, height)?.0
        };
        Ok(Self {
            heads: vec![NIL; heads],
            sat: vec![0; sat_len],
            count_row: vec![
                0;
                if sat_len == 0 {
                    0
                } else {
                    sat_dims(width, height)?.1
                }
            ],
            sat_w: 0,
            sat_h: 0,
            sat_key: None,
            frame: (0, 0),
            middles: vec![0; if max_tracks == 0 { 0 } else { cell_capacity }],
            entries: Vec::with_capacity(entry_capacity),
            listed: [false; KINDS],
            walked: AtomicU64::new(0),
            entry_capacity,
            cell_capacity,
            max_tracks,
            width,
            height,
            text_entries,
            cols: 1,
            rows: 1,
            prev_placed: Vec::new(),
            prev_places: Vec::new(),
            spare_places: Vec::new(),
            leaders: Vec::new(),
            spare_placed: Vec::new(),
            prev_masks: Vec::new(),
            spare_masks: Vec::new(),
            spare_groups: Vec::new(),
            spare_updated: Vec::new(),
            spare_marks: Vec::new(),
            spare_symbols: Vec::new(),
            spare_leaders: Vec::new(),
            pushed_leaders: Vec::new(),
            spare_map_rows: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            exhaustive: false,
            #[cfg(any(test, feature = "test-support"))]
            always_table: false,
            #[cfg(any(test, feature = "test-support"))]
            switch_at: None,
            #[cfg(any(test, feature = "test-support"))]
            switches: 0,
            #[cfg(any(test, feature = "test-support"))]
            no_dead_skip: false,
            #[cfg(any(test, feature = "test-support"))]
            dead_skipped: 0,
        })
    }

    /// A copy of the index as it stands between two frames, for a checkpoint: sized as this one,
    /// with the place each block had in the last frame ([`Self::prev_places`]), because a block
    /// keeps its place while that is clear and the next frame is drawn from it. Everything else
    /// the index holds is of a pass, or kept only to save work in the next one, and starts empty.
    pub fn checkpoint_copy(&self) -> Result<Self, String> {
        let mut copy = Self::new(self.max_tracks, self.width, self.height, self.text_entries)?;
        copy.prev_places
            .try_reserve_exact(self.prev_places.capacity())
            .map_err(|_| "data block places allocation refused")?;
        copy.prev_places.extend_from_slice(&self.prev_places);
        Ok(copy)
    }

    /// Starts a pass over a scope `width` by `height` pixels: nothing is listed, and the symbol
    /// table is emptied.
    #[cfg(any(test, feature = "test-support"))]
    pub fn begin(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.begin_pass(width, height)?;
        self.clear_table()
    }

    /// Starts a pass as [`BlockGrid::begin`] does but leaves the symbol table as the last pass
    /// finished it, for [`BlockGrid::list_symbols`] to reuse when the boxes are the same.
    pub fn begin_keeping_symbols(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.begin_pass(width, height)
    }

    fn begin_pass(&mut self, width: u32, height: u32) -> Result<(), String> {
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
        self.listed = [false; KINDS];
        *self.walked.get_mut() = 0;
        let (len, w) = sat_dims(width, height)?;
        // A table too small for the pass (a grid made for no targets) stays off: every symbol then
        // goes through the grid, which gives the same sums.
        let (old_w, old_h) = (self.sat_w, self.sat_h);
        self.sat_w = 0;
        self.sat_h = 0;
        if len <= self.sat.len() {
            self.sat_w = w;
            self.sat_h = len / w;
        }
        // A table of another size is not this frame's.
        if (old_w, old_h) != (self.sat_w, self.sat_h) {
            self.sat_key = None;
        }
        self.frame = (width, height);
        Ok(())
    }

    /// Empties the table for the pass being built.
    fn clear_table(&mut self) -> Result<(), String> {
        self.sat_key = None;
        self.middles.fill(0);
        let len = self.sat_w * self.sat_h;
        if len > 0 {
            self.sat
                .get_mut(..len)
                .ok_or("data block index table is shorter than its frame")?
                .fill(0);
        }
        Ok(())
    }

    /// Puts the symbol `boxes` in the pass. With symbols over a good share of the frame those that
    /// fit go in the table and the rest are listed in the grid under their index; with fewer every
    /// one is listed, and [`BlockGrid::tabulate_symbols`] builds the table if the lists turn out
    /// long. When the boxes and the frame size are those the finished
    /// table was built for (the table's stored check, [`boxes_check`], matches) the table is kept
    /// and only the boxes it cannot hold are listed; any other input rebuilds it. The check is
    /// 64 bits over the boxes, so a rebuild is skipped wrongly only on a collision of two
    /// different box sets of the same count and frame size, about 2^-64 for sets that are not
    /// chosen against the check. Says whether the table was kept.
    pub fn list_symbols(&mut self, boxes: &[TextBounds], view_top: u32) -> Result<bool, String> {
        if self.sat_w != 0 && self.sat_key == Some(self.key_of(boxes, view_top)) {
            for (id, &bounds) in boxes.iter().enumerate() {
                if self.symbol_span(bounds).is_none() {
                    self.insert(BLOCK_KIND_SYMBOL, id, bounds)?;
                }
            }
            return Ok(true);
        }
        let with_table = table_is_worth_building(boxes, self.sat_w * self.sat_h);
        #[cfg(any(test, feature = "test-support"))]
        let with_table = self.always_table || (with_table && self.switch_at.is_none());
        if !with_table {
            // Few symbols for the frame's pixels: every one goes through the grid, which sums the
            // same overlaps without a sweep of the whole frame.
            self.sat_w = 0;
            self.sat_h = 0;
            self.sat_key = None;
            // The counts are this pass's: those of the passes before are not.
            self.middles.fill(0);
            for (id, &bounds) in boxes.iter().enumerate() {
                self.count_middle(bounds);
                self.insert(BLOCK_KIND_SYMBOL, id, bounds)?;
            }
            return Ok(false);
        }
        self.build_table(boxes, view_top)?;
        Ok(false)
    }

    /// Between two blocks: builds the table for a pass that is on the lists, once the listings of
    /// symbols it has walked come to a share of the table's cells ([`SAT_WALK_DIV`]), and the rest
    /// of the pass and the passes after it with the same symbols read the table. The lists and
    /// the table give the same sums, so where a pass goes over changes no block's place. `block` is
    /// the number of the block about to be placed, which only the tests' [`Self::switch_at`] reads.
    pub fn tabulate_symbols(
        &mut self,
        block: usize,
        boxes: &[TextBounds],
        view_top: u32,
    ) -> Result<(), String> {
        if self.sat_w != 0 {
            return Ok(());
        }
        let (len, w) = sat_dims(self.frame.0, self.frame.1)?;
        let due =
            usize::try_from(*self.walked.get_mut()).unwrap_or(usize::MAX) >= len / SAT_WALK_DIV;
        #[cfg(any(test, feature = "test-support"))]
        let due = self.switch_at.map_or(due, |at| at == block);
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = block;
        // A grid made for no targets, or for a smaller frame, has no room for the table.
        if !due || len > self.sat.len() {
            return Ok(());
        }
        // The lists hold every symbol. They are emptied, and only the symbols the table cannot
        // hold are listed again, or a symbol would be counted in both.
        let cells = self.cols * self.rows;
        self.heads
            .get_mut(BLOCK_KIND_SYMBOL * cells..(BLOCK_KIND_SYMBOL + 1) * cells)
            .ok_or("data block index heads are shorter than their grid")?
            .fill(NIL);
        if let Some(listed) = self.listed.get_mut(BLOCK_KIND_SYMBOL) {
            *listed = false;
        }
        self.sat_w = w;
        self.sat_h = len / w;
        self.build_table(boxes, view_top)?;
        #[cfg(any(test, feature = "test-support"))]
        {
            self.switches += 1;
        }
        Ok(())
    }

    /// Fills the table with the symbol `boxes` and lists those it cannot hold.
    fn build_table(&mut self, boxes: &[TextBounds], view_top: u32) -> Result<(), String> {
        self.clear_table()?;
        for (id, &bounds) in boxes.iter().enumerate() {
            // The symbols the table cannot hold (a box reaching past the frame's margins) are
            // listed.
            self.count_middle(bounds);
            if !self.add_symbol(bounds)? {
                self.insert(BLOCK_KIND_SYMBOL, id, bounds)?;
            }
        }
        self.finish_symbols()?;
        if self.sat_w != 0 {
            self.sat_key = Some(self.key_of(boxes, view_top));
        }
        Ok(())
    }

    /// What the table for `boxes` in this frame is known by ([`BlockGrid::sat_key`]).
    fn key_of(&self, boxes: &[TextBounds], view_top: u32) -> (u32, u32, u32, usize, u64) {
        let (width, height) = self.frame;
        (width, height, view_top, boxes.len(), boxes_check(boxes))
    }

    /// Counts the middle pixel of a symbol box in its cell; a box with no area, or whose middle
    /// is outside the frame or the counts' room, is not counted (and so shortcuts nothing).
    fn count_middle(&mut self, bounds: TextBounds) {
        if bounds.x1 <= bounds.x0 || bounds.y1 <= bounds.y0 {
            return;
        }
        let (mx, my) = (
            bounds.x0 + (bounds.x1 - bounds.x0) / 2,
            bounds.y0 + (bounds.y1 - bounds.y0) / 2,
        );
        let (Ok(col), Ok(row)) = (
            usize::try_from(mx / BLOCK_GRID_CELL_PX),
            usize::try_from(my / BLOCK_GRID_CELL_PX),
        ) else {
            return;
        };
        if mx < 0 || my < 0 || col >= self.cols || row >= self.rows {
            return;
        }
        if let Some(count) = self.middles.get_mut(row * self.cols + col) {
            *count = count.saturating_add(1);
        }
    }

    /// True when some grid cell lying wholly inside `query` holds the middle of a symbol box of
    /// the pass: that pixel is in the box and in `query`, so they overlap. Only a yes is
    /// meaningful; no says nothing (the table and the listed symbols decide). It reads a few
    /// counts of a small array, where the table's four reads miss the cache.
    pub fn symbol_in_whole_cell(&self, query: TextBounds) -> bool {
        if self.middles.is_empty() || query.x1 <= query.x0 || query.y1 <= query.y0 {
            return false;
        }
        // First and one past the last cell index wholly inside, clipped to the cells that exist.
        let first = |lo: i32| {
            usize::try_from(lo.max(0).saturating_add(BLOCK_GRID_CELL_PX - 1) / BLOCK_GRID_CELL_PX)
                .unwrap_or(0)
        };
        let past = |hi: i32, cells: usize| {
            usize::try_from(hi.max(0) / BLOCK_GRID_CELL_PX).map_or(0, |c| c.min(cells))
        };
        let (c0, c1) = (first(query.x0), past(query.x1, self.cols));
        let (r0, r1) = (first(query.y0), past(query.y1, self.rows));
        (r0..r1).any(|row| {
            (c0..c1).any(|col| {
                self.middles
                    .get(row * self.cols + col)
                    .is_some_and(|&count| count > 0)
            })
        })
    }

    /// The table's corners for `bounds` (columns and rows of the difference array), or none when
    /// the box is not wholly inside the frame and its margins, or the table is off.
    fn symbol_span(&self, bounds: TextBounds) -> Option<(usize, usize, usize, usize)> {
        if self.sat_w == 0 {
            return None;
        }
        let (width, height) = (self.sat_w.saturating_sub(1), self.sat_h.saturating_sub(1));
        let inside = |lo: i32, hi: i32, limit: usize| {
            let lo = lo
                .checked_add(SAT_PAD_PX)
                .and_then(|v| usize::try_from(v).ok());
            let hi = hi
                .checked_add(SAT_PAD_PX)
                .and_then(|v| usize::try_from(v).ok());
            lo.zip(hi).filter(|&(_, hi)| hi <= limit)
        };
        let ((x0, x1), (y0, y1)) =
            inside(bounds.x0, bounds.x1, width).zip(inside(bounds.y0, bounds.y1, height))?;
        Some((x0, x1, y0, y1))
    }

    /// Adds a symbol box to the pass's table. A box wholly inside the frame and its margins goes in
    /// (true); any other is left for the caller to list in the grid (false), so every symbol is
    /// counted exactly once and none is clipped. The table holds a difference array until
    /// [`BlockGrid::finish_symbols`].
    pub fn add_symbol(&mut self, bounds: TextBounds) -> Result<bool, String> {
        self.sat_key = None;
        let Some((x0, x1, y0, y1)) = self.symbol_span(bounds) else {
            return Ok(false);
        };
        if x1 <= x0 || y1 <= y0 {
            return Ok(true);
        }
        for (x, y, delta) in [(x0, y0, 1), (x1, y0, -1), (x0, y1, -1), (x1, y1, 1)] {
            let cell = self
                .sat
                .get_mut(y * self.sat_w + x)
                .ok_or("data block index table cell is outside its frame")?;
            *cell += delta;
        }
        Ok(true)
    }

    /// Turns the difference array into the summed-area table: a 2D running sum gives the number of
    /// symbols covering each pixel, a second gives the sum of those counts over every rectangle
    /// from the corner, which [`BlockGrid::symbol_sum`] reads four cells of.
    pub fn finish_symbols(&mut self) -> Result<(), String> {
        let (w, h) = (self.sat_w, self.sat_h);
        if w == 0 {
            return Ok(());
        }
        let table = self
            .sat
            .get_mut(..w * h)
            .ok_or("data block index table is shorter than its frame")?;
        // Both sums in one sweep of the rows, so the table is read and written once: `count` is
        // the row of the first sum (the symbols covering each pixel) as the row above left it, and
        // each row of the second sum is the running sum along the row of the first, plus the
        // second sum's row above.
        let count = self
            .count_row
            .get_mut(..w)
            .ok_or("data block index count row is narrower than the table")?;
        count.fill(0);
        let mut reached = 0i32;
        for r in 0..h {
            let (above, rest) = table.split_at_mut(r * w);
            let row = rest
                .get_mut(..w)
                .ok_or("data block index table row is missing")?;
            let previous = match r.checked_sub(1) {
                Some(p) => above
                    .get(p * w..)
                    .ok_or("data block index table row is missing")?,
                None => &[],
            };
            reached |= sweep_row(row, count, previous);
        }
        // The counts are never negative, so every sum only grows with the rows and the columns
        // and no row adds as much as 2^27 to a cell: a sum past `i32::MAX` is a set sign bit in
        // the cell it reaches, and the sweep adds without checking. The error is the one a
        // checked add gave.
        if reached < 0 {
            return Err("data block index table sum overflow".into());
        }
        Ok(())
    }

    /// The sum of the overlap areas of `query` with the symbols in the table: the sum over the
    /// pixels of `query` of the number of symbols covering each, from four cells. Pixels outside
    /// the table are covered by no table symbol.
    pub fn symbol_sum(&self, query: TextBounds) -> i64 {
        if self.sat_w == 0 {
            return 0;
        }
        let clip = |lo: i32, hi: i32, limit: usize| {
            let limit = i64::try_from(limit).unwrap_or(i64::MAX);
            let lo = (i64::from(lo) + i64::from(SAT_PAD_PX)).clamp(0, limit);
            let hi = (i64::from(hi) + i64::from(SAT_PAD_PX)).clamp(0, limit);
            (lo, hi)
        };
        let (x0, x1) = clip(query.x0, query.x1, self.sat_w.saturating_sub(1));
        let (y0, y1) = clip(query.y0, query.y1, self.sat_h.saturating_sub(1));
        if x1 <= x0 || y1 <= y0 {
            return 0;
        }
        // The running sum through pixel (x, y); nothing before the first pixel (a negative index
        // does not convert, and reads as zero).
        let through = |x: i64, y: i64| -> i64 {
            let at = usize::try_from(y)
                .ok()
                .zip(usize::try_from(x).ok())
                .and_then(|(y, x)| self.sat.get(y * self.sat_w + x));
            at.map_or(0, |&v| i64::from(v))
        };
        through(x1 - 1, y1 - 1) - through(x0 - 1, y1 - 1) - through(x1 - 1, y0 - 1)
            + through(x0 - 1, y0 - 1)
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
    pub fn insert(&mut self, kind: usize, id: usize, bounds: TextBounds) -> Result<(), String> {
        let Some((first_col, last_col, first_row, last_row)) = self.span(bounds) else {
            return Ok(());
        };
        let id = u32::try_from(id).map_err(|_| "data block index id exceeds u32")?;
        let cells = self.cols * self.rows;
        if let Some(listed) = self.listed.get_mut(kind) {
            *listed = true;
        }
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
        if !self.listed.get(kind).copied().unwrap_or(false) {
            return false;
        }
        let Some((first_col, last_col, first_row, last_row)) = self.span(query) else {
            return false;
        };
        let cells = self.cols * self.rows;
        let mut walked = 0u64;
        let mut stopped = false;
        'cells: for row in first_row..=last_row {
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
                    walked = walked.wrapping_add(1);
                    if usize::try_from(entry.id).is_ok_and(|id| visit(id, col, row)) {
                        stopped = true;
                        break 'cells;
                    }
                    at = entry.next;
                }
            }
        }
        if kind == BLOCK_KIND_SYMBOL {
            let so_far = self.walked.load(Ordering::Relaxed);
            self.walked
                .store(so_far.saturating_add(walked), Ordering::Relaxed);
        }
        stopped
    }

    /// The sum of the overlap areas of `query` with the obstacles of `kind` (`items`, each
    /// measured by `bounds`). An obstacle listed in several cells is counted once: in the cell
    /// holding the top left corner of its overlap with `query`.
    pub fn overlap_sum<T>(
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

    /// Whether `hit` says yes of the id of any obstacle of `kind` listed in a cell `query` covers
    /// (the caller makes the exact test); stops at the first yes.
    pub fn any_listed(
        &self,
        kind: usize,
        query: TextBounds,
        mut hit: impl FnMut(usize) -> bool,
    ) -> bool {
        self.visit(kind, query, |id, _, _| hit(id))
    }

    /// Whether any obstacle of `kind` overlaps `query`.
    pub fn any_overlap<T>(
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
        grid.prev_places = vec![(0x00a1_b2c3, 4), (0x00a1_b2c4, 17)];
        let copy = grid.checkpoint_copy().unwrap();
        assert_eq!(copy.prev_places, grid.prev_places);
        assert_eq!(copy.entry_capacity, 10 * ENTRIES_PER_TARGET + 100);
        assert_eq!(copy.cell_capacity, 25 * 19);
        assert_eq!(copy.heads.len(), 25 * 19 * KINDS);
    }

    // Mutation killed: change the arithmetic of the entries one target needs.
    // Derivation: the widest block is a 50 byte tag line, 50 * 10 + 4 = 504 px; at 32 px cells it
    // starts in one of 504 / 32 = 15.75, rounded up to 16, columns and may cross into a 17th; its
    // four rows are 58 px, 2 cells high plus one for where it starts, 3; the symbol (19 px) is in
    // at most 2 columns by 2 rows, 4. So 17 * 3 + 4 = 55 listings. The leader line of a block that is
    // not alerted is at most 160 px long: its box is at most 160 / 32 = 5 cells and one more across
    // each way, 7 * 7 = 49 listings, for 104 in all.
    // REQ: OA-REG-019
    #[test]
    fn one_target_is_budgeted_the_listings_of_its_widest_block_and_its_symbol() {
        assert_eq!(ENTRIES_PER_TARGET, 55 + 49);
        assert_eq!(LEADER_ENTRIES, 7 * 7);
        assert_eq!(BLOCK_GRID_CELL_PX, 32);
        assert_eq!(CELL_PX_U32, 32);
        let widest = (504 + BLOCK_GRID_CELL_PX - 1) / BLOCK_GRID_CELL_PX + 1;
        assert_eq!(widest, 17);
    }

    // Mutation killed: clip a box to the frame instead of its margins, drop a corner of the
    // four-cell read, or count a listed symbol in the table as well.
    // Derivation: the table sum of a query over symbols wholly inside the frame and its 16 px
    // margins, plus the grid's sum over the rest, equals the sum over every symbol of its
    // overlap, for queries and 19 px boxes that straddle each edge and corner, lie in the margins
    // and lie wholly outside; blocking is the same as "any overlap".
    // REQ: OA-REG-019
    #[test]
    fn the_symbol_table_and_the_grid_together_sum_every_symbol_exactly() {
        let mut state = 99u64;
        for round in 0..30 {
            let mut grid = BlockGrid::new(500, 800, 600, 100_000).unwrap();
            grid.begin(800, 600).unwrap();
            let boxes: Vec<TextBounds> = (0..400)
                .map(|_| {
                    let (x, y) = (range(&mut state, -60, 860), range(&mut state, -60, 660));
                    TextBounds {
                        x0: x - 9,
                        y0: y - 9,
                        x1: x + 10,
                        y1: y + 10,
                    }
                })
                .collect();
            let mut tabled = 0;
            for (id, b) in boxes.iter().enumerate() {
                if grid.add_symbol(*b).unwrap() {
                    tabled += 1;
                } else {
                    grid.insert(BLOCK_KIND_SYMBOL, id, *b).unwrap();
                }
            }
            grid.finish_symbols().unwrap();
            assert!(
                tabled > 150 && tabled < 400,
                "some in the table, some listed"
            );
            for _ in 0..300 {
                let query = rect(&mut state);
                let want = boxes
                    .iter()
                    .fold(0i64, |sum, &b| sum + overlap_area(query, b));
                let got = grid.symbol_sum(query)
                    + grid.overlap_sum(BLOCK_KIND_SYMBOL, query, &boxes, |b| *b);
                assert_eq!(got, want, "round {round}, query {query:?}");
                let blocked = grid.symbol_sum(query) > 0
                    || grid.any_overlap(BLOCK_KIND_SYMBOL, query, &boxes, |b| *b);
                assert_eq!(blocked, want > 0);
            }
        }
    }

    // Mutation killed: let the table hold a box past its margins, or count an empty box.
    // Derivation: a box ending at x = 816 (800 + the 16 px margin) is the last that fits; one more
    // pixel is refused (the caller lists it); a box with no area is accepted and adds nothing; a
    // grid made for no targets has no table and refuses every box.
    // REQ: OA-REG-019
    #[test]
    fn the_symbol_table_takes_what_fits_its_margins_and_nothing_else() {
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.begin(800, 600).unwrap();
        let at = |x0, y0, x1, y1| TextBounds { x0, y0, x1, y1 };
        assert_eq!(grid.add_symbol(at(797, 100, 816, 119)), Ok(true));
        assert_eq!(grid.add_symbol(at(798, 100, 817, 119)), Ok(false));
        assert_eq!(grid.add_symbol(at(-16, 100, 3, 119)), Ok(true));
        assert_eq!(grid.add_symbol(at(-17, 100, 2, 119)), Ok(false));
        assert_eq!(grid.add_symbol(at(100, 584, 119, 616)), Ok(true));
        assert_eq!(grid.add_symbol(at(100, 584, 119, 617)), Ok(false));
        assert_eq!(grid.add_symbol(at(100, -16, 119, 3)), Ok(true));
        assert_eq!(grid.add_symbol(at(100, -17, 119, 2)), Ok(false));
        assert_eq!(grid.add_symbol(at(50, 50, 50, 70)), Ok(true));
        grid.finish_symbols().unwrap();
        assert_eq!(
            grid.symbol_sum(at(-100, -100, 1000, 1000)),
            3 * 361 + 19 * 32
        );
        let mut none = BlockGrid::new(0, 800, 600, 100).unwrap();
        none.begin(800, 600).unwrap();
        assert_eq!(none.add_symbol(at(10, 10, 29, 29)), Ok(false));
        assert_eq!(none.symbol_sum(at(0, 0, 800, 600)), 0);
    }

    // Mutation killed: any sign or term of the four-cell read, the table's edge cells, the clip of
    // a query to the table, or a box of reversed corners.
    // Derivation: symbols S1 = x 100..119, y 100..119 and S2 = x 110..129, y 110..129 (19 px
    // squares) overlap in 9 x 9 = 81 pixels. Query (105,105)-(125,125) meets S1 in 14 x 14 = 196
    // and S2 in 15 x 15 = 225 (421); (110,110)-(119,119) is 9 x 9 in both (162); the whole frame
    // is 361 + 361 = 722; (90,90)-(110,110) meets S1 in 10 x 10 = 100. A symbol at the corner of
    // the table (-16..3) and one at the far corner (797..816, 597..616) are read at their first
    // and last pixel, and from queries reaching past the table.
    // REQ: OA-REG-019
    #[test]
    fn the_symbol_table_reads_hand_computed_overlaps_at_every_edge() {
        let at = |x0, y0, x1, y1| TextBounds { x0, y0, x1, y1 };
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.begin(800, 600).unwrap();
        for b in [
            at(100, 100, 119, 119),
            at(110, 110, 129, 129),
            at(-16, -16, 3, 3),
            at(797, 597, 816, 616),
        ] {
            assert_eq!(grid.add_symbol(b), Ok(true));
        }
        grid.finish_symbols().unwrap();
        let sum = |x0, y0, x1, y1| grid.symbol_sum(at(x0, y0, x1, y1));
        assert_eq!(sum(105, 105, 125, 125), 421);
        assert_eq!(sum(110, 110, 119, 119), 162);
        assert_eq!(sum(90, 90, 110, 110), 100);
        assert_eq!(sum(100, 100, 110, 110), 100);
        assert_eq!(sum(0, 0, 800, 600), 722 + 9 + 9);
        assert_eq!(sum(129, 129, 140, 140), 0);
        assert_eq!(sum(129 - 1, 129 - 1, 140, 140), 1);
        // One pixel: the first and last of S1, and the pixels just outside it.
        assert_eq!(sum(100, 100, 101, 101), 1);
        assert_eq!(sum(118, 118, 119, 119), 2);
        assert_eq!(sum(99, 99, 100, 100), 0);
        assert_eq!(sum(119, 100, 120, 101), 0);
        assert_eq!(sum(100, 119, 101, 120), 0);
        assert_eq!(sum(119, 110, 120, 111), 1);
        assert_eq!(sum(110, 119, 111, 120), 1);
        assert_eq!(sum(99, 100, 100, 101), 0);
        assert_eq!(sum(100, 99, 101, 100), 0);
        // Exactly one symbol's own box.
        assert_eq!(sum(100, 100, 119, 119), 361 + 81);
        assert_eq!(sum(-16, -16, 3, 3), 361);
        // The first and last pixel of the table.
        assert_eq!(sum(-16, -16, -15, -15), 1);
        assert_eq!(sum(-17, -17, -15, -15), 1);
        assert_eq!(sum(-100, -100, -15, -15), 1);
        assert_eq!(sum(-16, 0, -15, 1), 1);
        assert_eq!(sum(0, -16, 1, -15), 1);
        assert_eq!(sum(-100, -100, -16, -16), 0);
        assert_eq!(sum(815, 615, 816, 616), 1);
        assert_eq!(sum(815, 615, 900, 900), 1);
        assert_eq!(sum(816, 616, 900, 900), 0);
        assert_eq!(sum(816, 600, 900, 700), 0);
        assert_eq!(sum(800, 616, 900, 700), 0);
        // A query of reversed corners overlaps nothing.
        assert_eq!(sum(125, 105, 105, 125), 0);
        assert_eq!(sum(105, 125, 125, 105), 0);
    }

    // Mutation killed: take a box of reversed corners as a symbol.
    // Derivation: a box with its right edge left of its left (x 50 to 40), or its bottom above its
    // top, covers no pixel: it is taken (true) and adds nothing to the table.
    // REQ: OA-REG-019
    #[test]
    fn a_symbol_box_of_reversed_corners_adds_nothing_to_the_table() {
        let at = |x0, y0, x1, y1| TextBounds { x0, y0, x1, y1 };
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.begin(800, 600).unwrap();
        assert_eq!(grid.add_symbol(at(50, 10, 40, 30)), Ok(true));
        assert_eq!(grid.add_symbol(at(10, 50, 30, 40)), Ok(true));
        assert_eq!(grid.add_symbol(at(10, 10, 10, 30)), Ok(true));
        grid.finish_symbols().unwrap();
        assert_eq!(grid.symbol_sum(at(-16, -16, 816, 616)), 0);
        assert_eq!(grid.symbol_sum(at(0, 0, 100, 100)), 0);
    }

    // Mutation killed: change the area one symbol is budgeted.
    // Derivation: a symbol is a 19 px square (`symbol_bounds`: 9 up and left, 10 down and right).
    // REQ: OA-REG-019
    #[test]
    fn a_symbol_is_budgeted_361_pixels() {
        assert_eq!(SYMBOL_AREA, 361);
        assert_eq!(SAT_PAD_PX, 16);
    }

    fn sym(x: i32, y: i32) -> TextBounds {
        TextBounds {
            x0: x - 9,
            y0: y - 9,
            x1: x + 10,
            y1: y + 10,
        }
    }

    /// Every symbol's overlap with `query`, as the pass reads it: the table plus the listed ones.
    fn symbols_seen(grid: &BlockGrid, boxes: &[TextBounds], query: TextBounds) -> i64 {
        grid.symbol_sum(query) + grid.overlap_sum(BLOCK_KIND_SYMBOL, query, boxes, |b| *b)
    }

    // Mutation killed: a reuse that skips the boxes listed in the grid, or lists a boxed symbol
    // the table holds, or lets a reused table differ from a rebuilt one.
    // Derivation: three symbols, centres (100,100), (110,110) and (400,300) on an 800 by 600
    // frame, and one at (-8,300) that the table's margins cannot hold (it is listed). The whole
    // frame sees 4 * 361 = 1,444 pixels whichever way the pass was started; a query on the
    // overlap of the first two (101..110 square, 9 x 9 = 81 each) sees 162; a query on the listed
    // symbol (x -17..2, y 291..310, past the table's 16 px margin) from x -20 to 1 is 18 x 19 = 342.
    // REQ: OA-REG-019
    #[test]
    fn a_reused_symbol_table_reads_the_same_as_a_rebuilt_one() {
        let boxes = [sym(100, 100), sym(110, 110), sym(400, 300), sym(-8, 300)];
        let all = TextBounds {
            x0: -100,
            y0: -100,
            x1: 900,
            y1: 700,
        };
        let overlap = TextBounds {
            x0: 101,
            y0: 101,
            x1: 110,
            y1: 110,
        };
        let edge = TextBounds {
            x0: -20,
            y0: 291,
            x1: 1,
            y1: 310,
        };
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.always_table = true;
        grid.begin_keeping_symbols(800, 600).unwrap();
        grid.list_symbols(&boxes, 0).unwrap();
        assert_eq!(symbols_seen(&grid, &boxes, all), 1_444);
        assert_eq!(symbols_seen(&grid, &boxes, overlap), 162);
        assert_eq!(symbols_seen(&grid, &boxes, edge), 342);
        grid.begin_keeping_symbols(800, 600).unwrap();
        grid.list_symbols(&boxes, 0).unwrap();
        assert_eq!(symbols_seen(&grid, &boxes, all), 1_444);
        assert_eq!(symbols_seen(&grid, &boxes, overlap), 162);
        assert_eq!(symbols_seen(&grid, &boxes, edge), 342);
        // The listed symbol is in the grid, not the table: reuse listed it once.
        assert_eq!(grid.symbol_sum(edge), 0);
        assert_eq!(
            grid.overlap_sum(BLOCK_KIND_SYMBOL, edge, &boxes, |b| *b),
            342
        );
    }

    // Mutation killed: keeping the table when the boxes, their number, the frame size or a
    // `begin` changed; never reusing it when nothing changed; a check that ignores an edge.
    // Derivation: a table built for one symbol at (100,100) is 361 pixels over the frame. A
    // different symbol at (300,300), with the same count, reads the new one (361 at (300,300), 0 at
    // (100,100)): the stored check differs, so it is rebuilt. The same boxes again keep the table
    // (a second pass is told by its stored check, and a box listed in the grid is still listed).
    // A second box reads 722; a plain `begin` empties it; another frame size rebuilds. Shifting
    // one edge by one pixel (a 18 pixel wide symbol, 342 over the frame) is also a rebuild.
    // REQ: OA-REG-019
    #[test]
    fn a_symbol_table_is_rebuilt_whenever_its_input_changed() {
        let old_at = TextBounds {
            x0: 91,
            y0: 91,
            x1: 110,
            y1: 110,
        };
        let new_at = TextBounds {
            x0: 291,
            y0: 291,
            x1: 310,
            y1: 310,
        };
        let all = TextBounds {
            x0: 0,
            y0: 0,
            x1: 800,
            y1: 600,
        };
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.always_table = true;
        let start = |grid: &mut BlockGrid, boxes: &[TextBounds], keep: bool| {
            if keep {
                grid.begin_keeping_symbols(800, 600).unwrap();
            } else {
                grid.begin(800, 600).unwrap();
            }
            grid.list_symbols(boxes, 0).unwrap();
        };
        let one = [sym(100, 100)];
        start(&mut grid, &one, true);
        assert_eq!(grid.symbol_sum(old_at), 361);
        assert!(grid.sat_key.is_some());
        // Moved box, same count: rebuilt for the new box (the old claim-based hole).
        let moved = [sym(300, 300)];
        start(&mut grid, &moved, true);
        assert_eq!(grid.symbol_sum(old_at), 0);
        assert_eq!(grid.symbol_sum(new_at), 361);
        // The same boxes again: the table is kept, not rebuilt. Overwrite one cell of the kept
        // table to see it: a rebuild would zero it.
        grid.sat[0] = 7;
        start(&mut grid, &moved, true);
        assert_eq!(grid.sat[0], 7);
        grid.sat[0] = 0;
        // Back to the first box: rebuilt again.
        start(&mut grid, &one, true);
        assert_eq!(grid.symbol_sum(new_at), 0);
        assert_eq!(grid.symbol_sum(old_at), 361);
        // One more box: rebuilt.
        let two = [sym(300, 300), sym(100, 100)];
        start(&mut grid, &two, true);
        assert_eq!(grid.symbol_sum(all), 722);
        // One edge moved by one pixel: rebuilt.
        let narrow = [TextBounds {
            x0: 91,
            y0: 91,
            x1: 109,
            y1: 110,
        }];
        start(&mut grid, &narrow, true);
        assert_eq!(grid.symbol_sum(all), 18 * 19);
        // A plain `begin` empties the table, so nothing is kept after it.
        start(&mut grid, &two, false);
        grid.sat[0] = 7;
        start(&mut grid, &two, false);
        assert_eq!(grid.sat[0], 0);
        // A frame of another size never keeps it.
        start(&mut grid, &moved, true);
        grid.sat[0] = 7;
        grid.begin_keeping_symbols(640, 480).unwrap();
        grid.list_symbols(&moved, 0).unwrap();
        assert_eq!(grid.sat[0], 0);
        assert_eq!(grid.symbol_sum(all), 361);
    }

    // Mutation killed: a check that leaves out an edge, the order of the boxes, or the seed.
    // Derivation: the values are computed outside this code, by a separate script, from the rule in `boxes_check` (seed
    // 0x9E3779B97F4A7C15; per edge xor, multiply by the seed, fold the high half down).
    // REQ: OA-REG-019
    #[test]
    fn the_box_check_pins_exact_values_and_sees_every_edge_and_the_order() {
        let a = TextBounds {
            x0: 91,
            y0: 91,
            x1: 110,
            y1: 110,
        };
        let b = TextBounds {
            x0: 291,
            y0: 291,
            x1: 310,
            y1: 310,
        };
        assert_eq!(boxes_check(&[]), 0x9E37_79B9_7F4A_7C15);
        assert_eq!(boxes_check(&[a]), 0x3968_3b42_f1de_989a);
        assert_eq!(boxes_check(&[a, b]), 0x971b_aee9_5de7_2165);
        assert_ne!(boxes_check(&[a, b]), boxes_check(&[b, a]));
        for edge in 0..4 {
            let mut c = a;
            *[&mut c.x0, &mut c.y0, &mut c.x1, &mut c.y1][edge] += 1;
            assert_ne!(boxes_check(&[c]), 0x3968_3b42_f1de_989a, "edge {edge}");
        }
        let neg = TextBounds {
            x0: -1,
            y0: 0,
            x1: 0,
            y1: 0,
        };
        assert_ne!(
            boxes_check(&[neg]),
            boxes_check(&[TextBounds { x0: 0, ..neg }])
        );
    }

    // Mutation killed: a cell not wholly inside the query counted, a cell off by one at either
    // end, a middle pixel put in the wrong cell, a count kept after the boxes changed, a no that
    // is taken for "clear", or a yes where the box does not overlap.
    // Derivation: a symbol at (100,100) is the box x 91..110, y 91..110 with its middle pixel
    // (100,100), in cell column 3 and row 3 (pixels 96..127). A query x 96..128, y 96..128 holds
    // that cell wholly (yes); x 97..128 or y 96..127 or x 96..127 or y 97..128 each cut it
    // (no, though each still overlaps the box). A query wide enough to hold the cell is a yes
    // from x 96 to 128 at any height holding rows 96 to 127. Changing to a symbol at (300,300)
    // (middle in column 9, row 9) moves the yes there. Boxes with no area, or a middle off the
    // frame, count nothing.
    // REQ: OA-REG-019
    #[test]
    fn a_symbol_whose_middle_cell_is_wholly_in_a_query_is_found_and_only_then() {
        let q = |x0, y0, x1, y1| TextBounds { x0, y0, x1, y1 };
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.always_table = true;
        grid.begin_keeping_symbols(800, 600).unwrap();
        grid.list_symbols(&[sym(100, 100)], 0).unwrap();
        assert!(grid.symbol_in_whole_cell(q(96, 96, 128, 128)));
        assert!(grid.symbol_in_whole_cell(q(-50, -50, 800, 600)));
        assert!(!grid.symbol_in_whole_cell(q(97, 96, 128, 128)));
        assert!(!grid.symbol_in_whole_cell(q(96, 97, 128, 128)));
        assert!(!grid.symbol_in_whole_cell(q(96, 96, 127, 128)));
        assert!(!grid.symbol_in_whole_cell(q(96, 96, 128, 127)));
        assert!(!grid.symbol_in_whole_cell(q(0, 0, 96, 96)));
        assert!(!grid.symbol_in_whole_cell(q(128, 128, 400, 400)));
        // A query with no area finds nothing.
        assert!(!grid.symbol_in_whole_cell(q(96, 96, 96, 128)));
        // Another symbol: the table and the cells are rebuilt for it.
        grid.begin_keeping_symbols(800, 600).unwrap();
        grid.list_symbols(&[sym(300, 300)], 0).unwrap();
        assert!(!grid.symbol_in_whole_cell(q(96, 96, 128, 128)));
        assert!(grid.symbol_in_whole_cell(q(288, 288, 320, 320)));
        // The same box again keeps them.
        grid.begin_keeping_symbols(800, 600).unwrap();
        grid.list_symbols(&[sym(300, 300)], 0).unwrap();
        assert!(grid.symbol_in_whole_cell(q(288, 288, 320, 320)));
        // No area, or a middle off the frame: nothing counted.
        grid.begin_keeping_symbols(800, 600).unwrap();
        grid.list_symbols(&[q(50, 50, 50, 70), sym(-40, 100), sym(900, 100)], 0)
            .unwrap();
        assert!(!grid.symbol_in_whole_cell(q(-100, -100, 1000, 1000)));
        // A grid made for no targets answers no.
        let mut none = BlockGrid::new(0, 800, 600, 100).unwrap();
        none.begin_keeping_symbols(800, 600).unwrap();
        none.list_symbols(&[sym(100, 100)], 0).unwrap();
        assert!(!none.symbol_in_whole_cell(q(0, 0, 800, 600)));
    }

    // Mutation killed: any yes of the cell test that the exact sums do not support.
    // Derivation: for random 19 px boxes and random queries, a yes means the exact overlap sum is
    // positive, and over the rounds the test says yes for a good share of the blocked queries.
    // REQ: OA-REG-019
    #[test]
    fn the_cell_test_never_says_yes_where_the_exact_sum_is_zero() {
        let mut state = 7u64;
        let (mut yes, mut blocked) = (0, 0);
        for _ in 0..20 {
            let mut grid = BlockGrid::new(500, 800, 600, 100_000).unwrap();
            grid.always_table = true;
            grid.begin_keeping_symbols(800, 600).unwrap();
            let boxes: Vec<TextBounds> = (0..300)
                .map(|_| sym(range(&mut state, -60, 860), range(&mut state, -60, 660)))
                .collect();
            grid.list_symbols(&boxes, 0).unwrap();
            for _ in 0..300 {
                let query = rect(&mut state);
                let exact = boxes
                    .iter()
                    .fold(0i64, |sum, &b| sum + overlap_area(query, b));
                let says = grid.symbol_in_whole_cell(query);
                assert!(!says || exact > 0, "{query:?}");
                blocked += i32::from(exact > 0);
                yes += i32::from(says);
            }
        }
        assert!(yes > 100 && yes <= blocked, "{yes} of {blocked}");
    }

    /// The count of symbol middles each cell holds for `boxes`, by the definition.
    fn middles_by_definition(grid: &BlockGrid, boxes: &[TextBounds]) -> Vec<u16> {
        let mut counts = vec![0u16; grid.cols * grid.rows];
        for b in boxes {
            if b.x1 <= b.x0 || b.y1 <= b.y0 {
                continue;
            }
            let (mx, my) = (b.x0 + (b.x1 - b.x0) / 2, b.y0 + (b.y1 - b.y0) / 2);
            if mx < 0 || my < 0 {
                continue;
            }
            let (col, row) = (
                usize::try_from(mx / BLOCK_GRID_CELL_PX).unwrap(),
                usize::try_from(my / BLOCK_GRID_CELL_PX).unwrap(),
            );
            if col < grid.cols && row < grid.rows {
                counts[row * grid.cols + col] += 1;
            }
        }
        counts
    }

    // Mutation killed: counting a pass's symbol middles on top of those of the passes before when the
    // symbols are few (listed in the grid and not summed in the table), so that a cell with no
    // symbol in this pass says it has one.
    // Derivation: a pass with one symbol whose middle is in the cell at columns and rows 3 (pixels
    // 96 to 127), then a pass with none there. After each pass every cell holds exactly the count of
    // the middles of that pass's boxes, and a query wholly over the cell finds a symbol in the first
    // pass and none in the second. The same holds when a pass of many symbols (the table built)
    // comes between the two few-symbol passes, and for a dense pass after a sparse one.
    // REQ: OA-REG-089
    #[test]
    fn the_middle_counts_are_those_of_this_pass_alone_whatever_the_passes_before() {
        let cell = TextBounds {
            x0: 96,
            y0: 96,
            x1: 128,
            y1: 128,
        };
        let dense: Vec<TextBounds> = (0..420)
            .map(|i| sym(500 + (i % 20) * 19, 300 + (i / 20) * 14))
            .collect();
        let passes: [(&str, Vec<TextBounds>, bool); 4] = [
            (
                "sparse with a symbol in the cell",
                vec![sym(112, 112)],
                true,
            ),
            (
                "sparse with none in it",
                vec![sym(600, 400), sym(30, 500)],
                false,
            ),
            ("dense", dense, false),
            ("sparse again", vec![sym(700, 100)], false),
        ];
        let mut grid = BlockGrid::new(2_000, 800, 600, 100_000).unwrap();
        for (name, boxes, in_cell) in &passes {
            grid.begin_keeping_symbols(800, 600).unwrap();
            grid.list_symbols(boxes, 0).unwrap();
            let counts = middles_by_definition(&grid, boxes);
            assert_eq!(
                &grid.middles[..grid.cols * grid.rows],
                &counts[..],
                "{name}: the counts are this pass's"
            );
            assert_eq!(grid.symbol_in_whole_cell(cell), *in_cell, "{name}");
        }
    }

    // Mutation killed: keeping the table, and telling the caller so, when the view's top changed or
    // when it did not; returning the wrong answer from a rebuild.
    // Derivation: the first listing is a rebuild (false); the same boxes and top again is kept
    // (true); another top rebuilds (false) and is then kept at that top (true); another box set
    // rebuilds (false).
    // REQ: OA-REG-019
    #[test]
    fn listing_symbols_says_whether_the_table_was_kept_and_keys_on_the_view_top() {
        let mut grid = BlockGrid::new(10, 800, 600, 100).unwrap();
        grid.always_table = true;
        let list = |grid: &mut BlockGrid, boxes: &[TextBounds], top| {
            grid.begin_keeping_symbols(800, 600).unwrap();
            grid.list_symbols(boxes, top).unwrap()
        };
        let boxes = [sym(100, 100), sym(300, 300)];
        assert!(!list(&mut grid, &boxes, 40));
        assert!(list(&mut grid, &boxes, 40));
        assert!(!list(&mut grid, &boxes, 41));
        assert!(list(&mut grid, &boxes, 41));
        assert!(!list(&mut grid, &[sym(100, 100), sym(301, 300)], 41));
    }

    // The table is built only when the symbols' area times four reaches the table's cells; a
    // table of a thousand cells takes symbols of 250 square pixels and not 249, and none for a
    // table of no cells.
    // REQ: OA-REG-089
    #[test]
    fn the_table_is_built_only_for_symbols_that_cover_a_quarter_of_the_frame() {
        let boxes = |area: i32| {
            vec![TextBounds {
                x0: 0,
                y0: 0,
                x1: area,
                y1: 1,
            }]
        };
        assert!(table_is_worth_building(&boxes(250), 1_000));
        assert!(!table_is_worth_building(&boxes(249), 1_000));
        assert!(!table_is_worth_building(&boxes(250), 0));
        assert!(!table_is_worth_building(&[], 1_000));
        // A box with no extent has no area.
        let flat = [TextBounds {
            x0: 5,
            y0: 5,
            x1: 5,
            y1: 900,
        }];
        assert!(!table_is_worth_building(&flat, 1_000));
    }

    // Listing the symbols gives the same overlap sums whether the table is built (many symbols)
    // or the grid takes them all (few): the sum of the table and the grid is the brute-force sum.
    // REQ: OA-REG-089
    #[test]
    fn listed_symbols_sum_exactly_with_the_table_built_or_left_out() {
        let mut state = 7u64;
        for (count, built) in [(20usize, false), (60, false), (900, true), (1500, true)] {
            let mut grid = BlockGrid::new(2_000, 800, 600, 100_000).unwrap();
            grid.begin(800, 600).unwrap();
            let boxes: Vec<TextBounds> = (0..count)
                .map(|_| {
                    let (x, y) = (range(&mut state, -30, 830), range(&mut state, -30, 630));
                    TextBounds {
                        x0: x - 9,
                        y0: y - 9,
                        x1: x + 10,
                        y1: y + 10,
                    }
                })
                .collect();
            grid.list_symbols(&boxes, 0).unwrap();
            assert_eq!(grid.sat_w != 0, built, "{count} symbols");
            for _ in 0..400 {
                let query = rect(&mut state);
                let want = boxes
                    .iter()
                    .fold(0i64, |sum, &b| sum + overlap_area(query, b));
                let got = grid.symbol_sum(query)
                    + grid.overlap_sum(BLOCK_KIND_SYMBOL, query, &boxes, |b| *b);
                assert_eq!(got, want, "{count} symbols, query {query:?}");
            }
        }
    }

    /// `count` symbols about an 800 by 600 frame, some past the margins the table holds.
    fn crowd(state: &mut u64, count: usize) -> Vec<TextBounds> {
        (0..count)
            .map(|_| sym(range(state, -60, 860), range(state, -60, 660)))
            .collect()
    }

    // Mutation killed: leaving the lists full when the table is built (a symbol counted in both),
    // not listing again the symbols the table cannot hold, or a table of the wrong frame.
    // Derivation: 200 symbols on an 800 by 600 frame cover too little of it for the table to be
    // built with the pass, and some lie past the table's 16 px margins. The sum over every symbol
    // of its overlap with a query is the same on the lists, after the pass went over to the table,
    // and in the next pass, which keeps that table; a kind that is not the symbols' keeps its
    // listings through the change.
    // REQ: OA-REG-019, OA-REG-089
    #[test]
    fn every_symbol_is_counted_once_before_and_after_a_pass_goes_over_to_the_table() {
        let mut state = 41u64;
        for round in 0..20 {
            let mut grid = BlockGrid::new(500, 800, 600, 100_000).unwrap();
            let boxes = crowd(&mut state, 200);
            let placed: Vec<TextBounds> = (0..40).map(|_| rect(&mut state)).collect();
            let queries: Vec<TextBounds> = (0..200).map(|_| rect(&mut state)).collect();
            let check = |grid: &BlockGrid, when: &str| {
                for &query in &queries {
                    let sum = |items: &[TextBounds]| {
                        items
                            .iter()
                            .fold(0i64, |sum, &b| sum + overlap_area(query, b))
                    };
                    assert_eq!(
                        symbols_seen(grid, &boxes, query),
                        sum(&boxes),
                        "{when}, round {round}, query {query:?}"
                    );
                    assert_eq!(
                        grid.overlap_sum(BLOCK_KIND_PLACED, query, &placed, |b| *b),
                        sum(&placed),
                        "{when}, round {round}, query {query:?}"
                    );
                }
            };
            grid.switch_at = Some(3);
            grid.begin_keeping_symbols(800, 600).unwrap();
            assert!(!grid.list_symbols(&boxes, 7).unwrap());
            for (id, &b) in placed.iter().enumerate() {
                grid.insert(BLOCK_KIND_PLACED, id, b).unwrap();
            }
            grid.tabulate_symbols(2, &boxes, 7).unwrap();
            assert_eq!((grid.sat_w, grid.switches), (0, 0), "on the lists");
            check(&grid, "on the lists");
            grid.tabulate_symbols(3, &boxes, 7).unwrap();
            assert_eq!((grid.sat_w, grid.switches), (833, 1), "on the table");
            check(&grid, "on the table");
            grid.begin_keeping_symbols(800, 600).unwrap();
            assert!(grid.list_symbols(&boxes, 7).unwrap(), "the table is kept");
            for (id, &b) in placed.iter().enumerate() {
                grid.insert(BLOCK_KIND_PLACED, id, b).unwrap();
            }
            check(&grid, "on the kept table");
        }
    }

    // Mutation killed: counting the listings of another kind, not counting those of the symbols,
    // carrying the count into the next pass, or another share of the table's cells.
    // Derivation: the table of an 800 by 600 frame has 833 by 633 = 527,289 cells, so a pass goes
    // over once it has walked 527,289 / 16 = 32,955 listings of symbols. 100 symbols on one point
    // in the middle of a cell are 100 listings, so each question put to that cell walks 100: 329
    // questions are 32,900, not yet enough, and one more is 33,000. Questions about the placed
    // blocks of the same cell count nothing, and a new pass starts from none.
    // REQ: OA-REG-019, OA-REG-089
    #[test]
    fn a_pass_goes_over_to_the_table_once_its_walks_come_to_a_sixteenth_of_the_tables_cells() {
        let boxes = vec![sym(112, 112); 100];
        let cell = TextBounds {
            x0: 96,
            y0: 96,
            x1: 128,
            y1: 128,
        };
        let ask = |grid: &BlockGrid, kind: usize, times: usize| {
            for _ in 0..times {
                assert_eq!(grid.overlap_sum(kind, cell, &boxes, |b| *b), 100 * 361);
            }
        };
        let mut grid = BlockGrid::new(500, 800, 600, 100_000).unwrap();
        for pass in 0..2 {
            // A symbol more in the second pass, so the first one's table is not kept.
            let listed = [&boxes[..], &vec![sym(500, 500); pass]].concat();
            grid.begin_keeping_symbols(800, 600).unwrap();
            assert!(!grid.list_symbols(&listed, 0).unwrap());
            for (id, &b) in boxes.iter().enumerate() {
                grid.insert(BLOCK_KIND_PLACED, id, b).unwrap();
            }
            ask(&grid, BLOCK_KIND_PLACED, 2_000);
            ask(&grid, BLOCK_KIND_SYMBOL, 329);
            grid.tabulate_symbols(0, &listed, 0).unwrap();
            assert_eq!(grid.switches, pass, "32,900 walked");
            ask(&grid, BLOCK_KIND_SYMBOL, 1);
            grid.tabulate_symbols(1, &listed, 0).unwrap();
            assert_eq!(grid.switches, pass + 1, "33,000 walked");
            assert_eq!(symbols_seen(&grid, &listed, cell), 100 * 361);
        }
        // A grid made for no targets has no table to go over to.
        let mut none = BlockGrid::new(0, 800, 600, 100_000).unwrap();
        none.begin_keeping_symbols(800, 600).unwrap();
        none.list_symbols(&boxes, 0).unwrap();
        ask(&none, BLOCK_KIND_SYMBOL, 1_400);
        none.tabulate_symbols(0, &boxes, 0).unwrap();
        assert_eq!((none.switches, none.sat_w), (0, 0));
        assert_eq!(symbols_seen(&none, &boxes, cell), 100 * 361);
    }

    /// The sweep as it was written with a checked add at every step.
    fn checked_sweep(table: &mut [i32], w: usize, h: usize) -> Result<(), String> {
        let mut count = vec![0i32; w];
        for r in 0..h {
            let (above, rest) = table.split_at_mut(r * w);
            let row = &mut rest[..w];
            let previous = r.checked_sub(1).and_then(|p| above.get(p * w..));
            let (mut run_count, mut run_sum) = (0i32, 0i32);
            for (x, cell) in row.iter_mut().enumerate() {
                run_count = run_count.checked_add(*cell).ok_or("overflow")?;
                let up = &mut count[x];
                *up = up.checked_add(run_count).ok_or("overflow")?;
                run_sum = run_sum.checked_add(*up).ok_or("overflow")?;
                *cell = match previous.and_then(|p| p.get(x)) {
                    Some(&a) => run_sum.checked_add(a).ok_or("overflow")?,
                    None => run_sum,
                };
            }
        }
        Ok(())
    }

    // The unchecked sweep gives the table the checked one gave, cell for cell, and refuses a sum
    // past `i32::MAX` as the checked one did.
    // REQ: OA-REG-019
    #[test]
    fn the_unchecked_sweep_equals_the_checked_one_and_still_refuses_an_overflow() {
        let mut s = 0x2545_F491_4F6C_DD1D_u64;
        for (w, h, symbols) in [(200u32, 150u32, 40usize), (800, 600, 400), (97, 61, 900)] {
            let mut grid = BlockGrid::new(2000, w, h, 100).unwrap();
            grid.begin(w, h).unwrap();
            grid.clear_table().unwrap();
            for _ in 0..symbols {
                let b = rect(&mut s);
                grid.add_symbol(b).unwrap();
            }
            let (tw, th) = (grid.sat_w, grid.sat_h);
            let mut reference = grid.sat.clone();
            checked_sweep(&mut reference[..tw * th], tw, th).unwrap();
            grid.finish_symbols().unwrap();
            assert_eq!(grid.sat, reference, "{w}x{h}");
        }
        // 3,000 symbols over the whole frame sum to 1.44e9, under the limit; 6,000 to 2.88e9.
        for (symbols, fits) in [(3000usize, true), (6000, false)] {
            let mut grid = BlockGrid::new(7000, 800, 600, 100).unwrap();
            grid.begin(800, 600).unwrap();
            grid.clear_table().unwrap();
            let all = TextBounds {
                x0: 0,
                y0: 0,
                x1: 800,
                y1: 600,
            };
            for _ in 0..symbols {
                grid.add_symbol(all).unwrap();
            }
            let (tw, th) = (grid.sat_w, grid.sat_h);
            let mut reference = grid.sat.clone();
            let checked = checked_sweep(&mut reference[..tw * th], tw, th);
            assert_eq!(checked.is_ok(), fits);
            assert_eq!(grid.finish_symbols().is_ok(), fits);
            if fits {
                assert_eq!(grid.sat, reference);
            }
        }
    }
}
