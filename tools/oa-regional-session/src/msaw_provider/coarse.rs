//! The terrain a lookup reads: a grid of 0.002-degree cells, each the highest elevation of every
//! source sample whose area touches the cell (a sample's area reaches one sample step beyond its
//! position, the reach of `oa-tiff`'s conservative query). Built once from a tile when it is first
//! used and kept instead of the tile, so a lookup reads a few hundred cells and not the samples
//! under the circle. Shell (B3).
//!
//! A cell is only given a value by a grid that holds every sample that could touch it; a cell no
//! grid holds whole is missing, and a cell that touches a nodata sample is nodata. A lookup is the
//! highest value over the cells the circle's bounding box touches, widened by one cell, so it is
//! never below the fine query over the same circle (`oa-tiff`'s conservative maximum, the oracle
//! of the tests); it is also never given where the fine query is not.

use crate::checkpoint::CellMap;

use oa_tiff::Grid;

use crate::msaw_provider::floors::ceil_ft;

/// Cells per degree (0.002 degree each).
pub const CELLS_PER_DEG: f64 = 500.0;
/// Cells along one side of a one-degree block.
const BLOCK_CELLS: i32 = 500;
/// A cell no grid holds whole.
pub const MISSING: i16 = i16::MIN;
/// A cell that touches a nodata sample (also the largest value, so that the highest wins).
pub const NODATA: i16 = i16::MAX;
/// The values a cell may hold, feet; the ends are the two markers above.
const FT_LOW: i32 = -32_000;
const FT_HIGH: i32 = 32_000;
/// Metres per degree of latitude, the smallest anywhere (at the equator).
const M_PER_DEG_LAT_MIN: f64 = 110_500.0;
/// The most cells one lookup reads; a larger circle is refused.
const MAX_LOOKUP_CELLS: i64 = 250_000;
/// Slack on a sample step and on a position, degrees (the lattice is not exact to the last bit).
const STEP_SLACK: f64 = 1.0e-6;
const POS_SLACK_DEG: f64 = 1.0e-9;

/// What a lookup found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coarse {
    /// The highest terrain under the circle, feet, rounded up.
    Peak(i32),
    /// A cell of the circle is held by no grid.
    Missing,
    /// A cell of the circle touches a nodata sample (and none is missing).
    Nodata,
    /// The circle is too large for a lookup.
    TooLarge,
}

/// The cell grids by one-degree block (the block's south-west corner, whole degrees).
// A7.2: cold struct, size guard waived
#[derive(Debug, Default)]
pub struct CoarseTerrain {
    blocks: CellMap<(i32, i32), Vec<i16>>,
    /// The cells (south, north, west, east, inclusive) of the box around every block held, `None`
    /// while there is none. A lookup whose cells are not all inside it reaches a cell no block
    /// holds, which is missing, so it is answered without a look at any block.
    extent: Option<(i32, i32, i32, i32)>,
}

fn cell_of(deg: f64) -> i32 {
    (deg * CELLS_PER_DEG).floor() as i32
}

/// The cells (south, north, west, east, inclusive) of one block.
fn block_extent((bi, bj): (i32, i32)) -> (i32, i32, i32, i32) {
    (
        bi * BLOCK_CELLS,
        (bi + 1) * BLOCK_CELLS - 1,
        bj * BLOCK_CELLS,
        (bj + 1) * BLOCK_CELLS - 1,
    )
}

fn to_cell_ft(metres_max: f32, any_nodata: bool) -> i16 {
    if any_nodata {
        return NODATA;
    }
    ceil_ft(f64::from(metres_max)).clamp(FT_LOW, FT_HIGH) as i16
}

impl CoarseTerrain {
    pub fn blocks(&self) -> usize {
        self.blocks.len()
    }

    /// True if every cell of the box (`i0, i1, j0, j1`) lies inside the extent of the blocks held.
    pub fn extent_holds(&self, (i0, i1, j0, j1): (i32, i32, i32, i32)) -> bool {
        self.extent
            .is_some_and(|e| i0 >= e.0 && i1 <= e.1 && j0 >= e.2 && j1 <= e.3)
    }

    /// Bytes held by the cell grids.
    pub fn bytes(&self) -> usize {
        self.blocks.len() * (BLOCK_CELLS as usize).pow(2) * 2
    }

    /// The size of the coarse terrain's buffers, for the scale tool's memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        rows.map_vecs(
            crate::scale_memory::RUNTIME,
            "MSAW coarse terrain blocks",
            &self.blocks,
        );
    }

    /// Folds `g` in: every cell that `g` holds whole takes the highest sample touching it (and the
    /// highest of what it had). A cell reached past the grid's edge is left as it was.
    pub fn add_grid(&mut self, g: &Grid) {
        if g.width == 0 || g.height == 0 || !(g.dlat > 0.0 && g.dlon > 0.0) {
            return;
        }
        let (w, h) = (g.width as usize, g.height as usize);
        if g.elev.len() != w * h {
            return;
        }
        let pad_lat = g.dlat * (1.0 + STEP_SLACK) + POS_SLACK_DEG;
        let pad_lon = g.dlon * (1.0 + STEP_SLACK) + POS_SLACK_DEG;
        let lat_s = g.lat0 - (h as f64 - 1.0) * g.dlat;
        let lon_e = g.lon0 + (w as f64 - 1.0) * g.dlon;
        let step = 1.0 / CELLS_PER_DEG;
        for gi in cell_of(lat_s)..=cell_of(g.lat0) {
            let (lo, hi) = (
                f64::from(gi) * step - pad_lat,
                f64::from(gi + 1) * step + pad_lat,
            );
            if lo < lat_s || hi > g.lat0 {
                continue;
            }
            let r0 = (((g.lat0 - hi) / g.dlat).ceil().max(0.0)) as usize;
            let r1 = (((g.lat0 - lo) / g.dlat).floor().min(h as f64 - 1.0)) as usize;
            for gj in cell_of(g.lon0)..=cell_of(lon_e) {
                let (wl, wh) = (
                    f64::from(gj) * step - pad_lon,
                    f64::from(gj + 1) * step + pad_lon,
                );
                if wl < g.lon0 || wh > lon_e {
                    continue;
                }
                let c0 = (((wl - g.lon0) / g.dlon).ceil().max(0.0)) as usize;
                let c1 = (((wh - g.lon0) / g.dlon).floor().min(w as f64 - 1.0)) as usize;
                let mut best = f32::NEG_INFINITY;
                let mut nodata = false;
                for r in r0..=r1 {
                    for &v in g.elev.get(r * w + c0..=r * w + c1).unwrap_or(&[]) {
                        if v.is_nan() {
                            nodata = true;
                        } else if v > best {
                            best = v;
                        }
                    }
                }
                if best == f32::NEG_INFINITY && !nodata {
                    continue;
                }
                let v = to_cell_ft(best, nodata);
                let key = (gi.div_euclid(BLOCK_CELLS), gj.div_euclid(BLOCK_CELLS));
                self.extent = Some(match self.extent {
                    None => block_extent(key),
                    Some(e) => {
                        let b = block_extent(key);
                        (e.0.min(b.0), e.1.max(b.1), e.2.min(b.2), e.3.max(b.3))
                    }
                });
                let block = self
                    .blocks
                    .entry(key)
                    .or_insert_with(|| vec![MISSING; (BLOCK_CELLS * BLOCK_CELLS) as usize]);
                let at = (gi.rem_euclid(BLOCK_CELLS) * BLOCK_CELLS + gj.rem_euclid(BLOCK_CELLS))
                    as usize;
                if let Some(cell) = block.get_mut(at) {
                    if *cell == MISSING || v > *cell {
                        *cell = v;
                    }
                }
            }
        }
    }

    /// The cells (south-west to north-east, inclusive) a circle of `radius_m` at (`lat`, `lon`)
    /// touches by its bounding box (taken with the smallest metres per degree, which only widens
    /// it), widened by one cell.
    pub fn cell_box(lat: f64, lon: f64, radius_m: f64) -> (i32, i32, i32, i32) {
        let cos = lat.to_radians().cos().max(0.01);
        let dlat = radius_m / M_PER_DEG_LAT_MIN;
        let dlon = radius_m / (M_PER_DEG_LAT_MIN * cos);
        (
            cell_of(lat - dlat) - 1,
            cell_of(lat + dlat) + 1,
            cell_of(lon - dlon) - 1,
            cell_of(lon + dlon) + 1,
        )
    }

    /// The highest terrain over the cells the circle touches (see [`Self::cell_box`]).
    pub fn lookup(&self, lat: f64, lon: f64, radius_m: f64) -> Coarse {
        if !(lat.is_finite() && lon.is_finite() && radius_m.is_finite() && radius_m >= 0.0) {
            return Coarse::TooLarge;
        }
        let (i0, i1, j0, j1) = Self::cell_box(lat, lon, radius_m);
        if i64::from(i1 - i0 + 1) * i64::from(j1 - j0 + 1) > MAX_LOOKUP_CELLS {
            return Coarse::TooLarge;
        }
        // A cell outside every block is missing, and a missing cell decides the answer.
        if !self.extent_holds((i0, i1, j0, j1)) {
            return Coarse::Missing;
        }
        let (mut best, mut nodata) = (i16::MIN + 1, false);
        // The block of the cells of one row is looked up once for each run of cells in it.
        for i in i0..=i1 {
            let (bi, ri) = (i.div_euclid(BLOCK_CELLS), i.rem_euclid(BLOCK_CELLS));
            let mut j = j0;
            while j <= j1 {
                let bj = j.div_euclid(BLOCK_CELLS);
                let end = j1.min((bj + 1) * BLOCK_CELLS - 1);
                match self.blocks.get(&(bi, bj)) {
                    None => return Coarse::Missing,
                    Some(b) => {
                        let at = (ri * BLOCK_CELLS + j.rem_euclid(BLOCK_CELLS)) as usize;
                        let run = b.get(at..at + (end - j + 1) as usize).unwrap_or(&[]);
                        if run.len() != (end - j + 1) as usize {
                            return Coarse::Missing;
                        }
                        for &v in run {
                            match v {
                                MISSING => return Coarse::Missing,
                                NODATA => nodata = true,
                                v => best = best.max(v),
                            }
                        }
                    }
                }
                j = end + 1;
            }
        }
        if nodata {
            Coarse::Nodata
        } else {
            Coarse::Peak(i32::from(best))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )]
    use super::*;

    /// A grid of 1,011 by 1,011 samples at 0.001 degree: 29.995 to 31.005 N, 89.005 to 87.995 W,
    /// 100 m everywhere but a nodata sample at 30.5 N, 88.5 W.
    fn grid() -> Grid {
        let mut elev = vec![100.0f32; 1011 * 1011];
        let (row, col) = (505, 505);
        elev[row * 1011 + col] = f32::NAN;
        Grid {
            width: 1011,
            height: 1011,
            lon0: -89.005,
            lat0: 31.005,
            dlon: 0.001,
            dlat: 0.001,
            elev,
            nodata_count: 1,
            point_registered: false,
            crs: 4269,
            vertical_cs: None,
        }
    }

    /// The lookup as it was before the extent: every cell of the box is visited and the three
    /// outcomes are weighed at the end, missing first.
    fn lookup_scan(t: &CoarseTerrain, lat: f64, lon: f64, radius_m: f64) -> Coarse {
        let (i0, i1, j0, j1) = CoarseTerrain::cell_box(lat, lon, radius_m);
        if i64::from(i1 - i0 + 1) * i64::from(j1 - j0 + 1) > MAX_LOOKUP_CELLS {
            return Coarse::TooLarge;
        }
        let (mut best, mut missing, mut nodata) = (i16::MIN + 1, false, false);
        for i in i0..=i1 {
            for j in j0..=j1 {
                let key = (i.div_euclid(BLOCK_CELLS), j.div_euclid(BLOCK_CELLS));
                let at =
                    (i.rem_euclid(BLOCK_CELLS) * BLOCK_CELLS + j.rem_euclid(BLOCK_CELLS)) as usize;
                match t.blocks.get(&key).and_then(|b| b.get(at)).copied() {
                    None | Some(MISSING) => missing = true,
                    Some(NODATA) => nodata = true,
                    Some(v) => best = best.max(v),
                }
            }
        }
        if missing {
            Coarse::Missing
        } else if nodata {
            Coarse::Nodata
        } else {
            Coarse::Peak(i32::from(best))
        }
    }

    // REQ: OA-REG-099
    #[test]
    fn the_extent_is_the_box_of_the_blocks_held_and_a_box_is_inside_it_cell_by_cell() {
        let mut t = CoarseTerrain::default();
        assert_eq!(t.extent, None);
        assert!(!t.extent_holds((0, 0, 0, 0)));
        t.add_grid(&grid());
        let e = t.extent.unwrap();
        // Blocks are 500 cells: the extent is whole blocks.
        assert_eq!((e.1 + 1 - e.0) % BLOCK_CELLS, 0);
        assert_eq!((e.3 + 1 - e.2) % BLOCK_CELLS, 0);
        assert_eq!(
            t.blocks(),
            (((e.1 + 1 - e.0) / BLOCK_CELLS) * ((e.3 + 1 - e.2) / BLOCK_CELLS)) as usize
        );
        assert!(t.extent_holds(e));
        assert!(t.extent_holds((e.0, e.0, e.2, e.2)));
        assert!(!t.extent_holds((e.0 - 1, e.1, e.2, e.3)));
        assert!(!t.extent_holds((e.0, e.1 + 1, e.2, e.3)));
        assert!(!t.extent_holds((e.0, e.1, e.2 - 1, e.3)));
        assert!(!t.extent_holds((e.0, e.1, e.2, e.3 + 1)));
        // A second grid widens it, never narrows it.
        let mut other = grid();
        other.lat0 += 2.0;
        t.add_grid(&other);
        let wider = t.extent.unwrap();
        assert_eq!((wider.0, wider.2, wider.3), (e.0, e.2, e.3));
        assert_eq!(wider.1, e.1 + 2 * BLOCK_CELLS);
    }

    // REQ: OA-REG-099
    #[test]
    fn a_lookup_over_one_grid_is_what_the_scan_of_every_cell_gives() {
        let mut t = CoarseTerrain::default();
        t.add_grid(&grid());
        let e = t.extent.unwrap();
        // 30.5 N, 88.5 W is the nodata sample; 30.2 N, 88.2 W is plain; the edges of the grid are
        // missing; far away is outside the extent.
        let mut seen = std::collections::HashSet::new();
        for (lat, lon, r) in [
            (30.5, -88.5, 10.0),
            (30.5, -88.5, 500.0),
            (30.2, -88.2, 10.0),
            (30.2, -88.2, 3_000.0),
            (29.996, -88.5, 10.0),
            (30.999, -88.5, 10.0),
            (31.004, -88.5, 100.0),
            (30.5, -88.996, 10.0),
            (30.5, -88.0, 10.0),
            (40.0, -100.0, 10.0),
            (30.5, -88.5, 1.0e9),
            (f64::NAN, -88.5, 10.0),
        ] {
            let got = t.lookup(lat, lon, r);
            if lat.is_finite() {
                assert_eq!(got, lookup_scan(&t, lat, lon, r), "{lat} {lon} {r}");
            }
            seen.insert(std::mem::discriminant(&got));
        }
        assert_eq!(t.lookup(30.2, -88.2, 10.0), Coarse::Peak(329));
        assert_eq!(t.lookup(30.5, -88.5, 10.0), Coarse::Nodata);
        assert_eq!(t.lookup(40.0, -100.0, 10.0), Coarse::Missing);
        assert_eq!(t.lookup(30.5, -88.5, 1.0e9), Coarse::TooLarge);
        assert_eq!(t.lookup(f64::NAN, -88.5, 10.0), Coarse::TooLarge);
        assert_eq!(seen.len(), 4);
        // The cells just outside the extent are missing on each side, though the cell just inside
        // may be held: a circle that reaches across the edge is missing.
        let per = 1.0 / CELLS_PER_DEG;
        let south = f64::from(e.0) * per;
        let north = f64::from(e.1 + 1) * per;
        let west = f64::from(e.2) * per;
        let east = f64::from(e.3 + 1) * per;
        for (lat, lon) in [(south, -88.5), (north, -88.5), (30.5, west), (30.5, east)] {
            assert_eq!(t.lookup(lat, lon, 1.0), Coarse::Missing, "{lat} {lon}");
            assert_eq!(t.lookup(lat, lon, 1.0), lookup_scan(&t, lat, lon, 1.0));
        }
    }

    // REQ: OA-REG-099
    #[test]
    fn a_lookup_over_two_grids_with_a_gap_between_is_missing_in_the_gap() {
        let mut t = CoarseTerrain::default();
        t.add_grid(&grid());
        let mut north = grid();
        north.lat0 += 3.0;
        t.add_grid(&north);
        // Inside the extent, in blocks no grid made: missing, by the scan and by the lookup.
        for (lat, lon, r) in [
            (32.0, -88.5, 100.0),
            (32.5, -88.5, 100.0),
            (31.7, -88.2, 3_000.0),
        ] {
            assert_eq!(t.lookup(lat, lon, r), Coarse::Missing);
            assert_eq!(t.lookup(lat, lon, r), lookup_scan(&t, lat, lon, r));
        }
        assert_eq!(t.lookup(33.5, -88.2, 10.0), Coarse::Peak(329));
        assert_eq!(t.lookup(30.2, -88.2, 10.0), Coarse::Peak(329));
    }
}
