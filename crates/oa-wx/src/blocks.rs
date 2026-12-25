//! The grid in blocks of [`BASE_FACTOR`] by [`BASE_FACTOR`] source points, counted from its
//! north-west corner: what the layer is made from (OA-WX-009, OA-WX-018). Pure.
//!
//! They are made once, with the decode, so the reading of every point of the file is the work of
//! whoever decodes it, and a new view of the file reads one byte a block.

use crate::levels::{en_route_of, terminal_level, Mode, NO_COVERAGE_LEVEL};
use crate::mrms::Sample;
use core::mem::size_of;

/// The first block size: source points on a side. Ours.
pub const BASE_FACTOR: u32 = 4;

/// The mark of a block that holds a place without data, beside its level.
pub(crate) const HOLE: u8 = 0x80;

/// One block, of the first or a later size: the level of its highest point, and whether it holds a
/// block of the first size more than half of whose points have no value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Blk(pub(crate) u8);

impl Blk {
    /// A block outside the grid: none of its points has a value.
    pub(crate) const NO_DATA: Blk = Blk(HOLE);

    /// A block with an echo is its highest level. One without is no coverage when it holds a place
    /// without data, however small a part of it that is; else it is clear.
    pub(crate) fn level(self) -> u8 {
        match self.0 & !HOLE {
            0 if self.0 == HOLE => NO_COVERAGE_LEVEL,
            level => level,
        }
    }

    /// The two in one: the higher level, and a place without data if either holds one.
    pub(crate) fn with(self, other: Blk) -> Blk {
        let level = (self.0 & !HOLE).max(other.0 & !HOLE);
        Blk(level | (self.0 | other.0) & HOLE)
    }

    /// The block, made with terminal levels, as the scope of `mode` has it.
    pub(crate) fn on(self, mode: Mode) -> Blk {
        match mode {
            Mode::Terminal => self,
            Mode::EnRoute => Blk(en_route_of(self.0 & !HOLE) | self.0 & HOLE),
        }
    }
}

/// Every block of a grid, row by row from the north, west to east.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub(crate) struct Blocks {
    pub(crate) wide: usize,
    pub(crate) rows: Vec<Blk>,
}

impl Blocks {
    /// The blocks of the row `row` (one past the grid has none).
    pub(crate) fn row(&self, row: usize) -> &[Blk] {
        self.rows
            .chunks_exact(self.wide.max(1))
            .nth(row)
            .unwrap_or(&[])
    }

    pub(crate) fn owned_bytes(&self) -> usize {
        self.rows.capacity().saturating_mul(size_of::<Blk>())
    }
}

/// The points of one block so far.
#[derive(Clone, Copy, Default)]
struct Tally {
    level: u8,
    missing: u8,
    points: u8,
}

/// Makes the [`Blocks`] of a grid of `ni` columns from its points, given row after row.
pub(crate) struct Pool {
    ni: usize,
    /// Points taken of the block row being filled.
    taken: usize,
    line: Vec<Tally>,
    out: Vec<Blk>,
}

impl Pool {
    pub(crate) fn new(ni: u32, nj: u32) -> Pool {
        let (wide, tall) = (ni.div_ceil(BASE_FACTOR), nj.div_ceil(BASE_FACTOR));
        Pool {
            ni: ni as usize,
            taken: 0,
            line: vec![Tally::default(); wide as usize],
            out: Vec::with_capacity(wide as usize * tall as usize),
        }
    }

    pub(crate) fn push(&mut self, sample: Sample) {
        let col = self.taken % self.ni;
        if let Some(t) = self.line.get_mut(col / BASE_FACTOR as usize) {
            t.points += 1;
            match sample {
                Sample::Dbz(tenths) => t.level = t.level.max(terminal_level(tenths)),
                Sample::NoEcho => {}
                Sample::NoCoverage => t.missing += 1,
            }
        }
        self.taken += 1;
        if self.taken == self.ni * BASE_FACTOR as usize {
            self.end_row();
        }
    }

    /// Closes the block row: a block at the grid's edge is judged by the points it has.
    fn end_row(&mut self) {
        self.taken = 0;
        self.out.extend(self.line.iter().map(|t| {
            let hole = if 2 * t.missing > t.points { HOLE } else { 0 };
            Blk(t.level | hole)
        }));
        self.line.fill(Tally::default());
    }

    pub(crate) fn finish(mut self) -> Blocks {
        if self.taken > 0 {
            self.end_row();
        }
        Blocks {
            wide: self.line.len(),
            rows: self.out,
        }
    }
}
