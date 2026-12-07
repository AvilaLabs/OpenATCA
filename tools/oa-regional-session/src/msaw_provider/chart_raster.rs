//! The chart as a raster of 0.002-degree cells, each the highest minimum altitude of any FUS3,
//! FUS5 or TAV sector that touches the cell (so a cell on a sector's edge has the sector's
//! altitude: conservative), built once per one-degree block at setup, for every block a sector of
//! interest reaches. A block no sector paints is not held: every cell of it has no chart, so a
//! lookup in it gives none and takes no memory. A cell no sector touches has no chart. Holes of a sector are ignored (a superset). Shell (B3).

use std::sync::Arc;

use crate::checkpoint::CellMap;

use oa_mva::{ring_is_hole, ring_range, ring_vertices, sector_count, Model, SectorIx, SetKind};

use crate::msaw_provider::coarse::CELLS_PER_DEG;

const BLOCK_CELLS: usize = 500;
/// A cell no sector touches.
pub const NO_CHART: i16 = i16::MIN;
/// Slack on a position, in cells.
const EPS: f64 = 1.0e-6;

/// The raster blocks by the south-west corner of their degree, over the chart they came from.
// A7.2: cold struct, size guard waived
pub struct ChartRaster {
    model: Arc<Model>,
    /// Not written after setup, so a checkpoint shares it.
    blocks: Arc<CellMap<(i32, i32), Vec<i16>>>,
}

impl ChartRaster {
    /// The size of the chart raster's blocks, for the scale tool's memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        rows.map_vecs(
            crate::scale_memory::RUNTIME,
            "MSAW chart raster blocks",
            &self.blocks,
        );
    }

    pub(crate) fn checkpoint(&self) -> Option<Self> {
        Some(Self {
            model: Arc::clone(&self.model),
            blocks: Arc::clone(&self.blocks),
        })
    }
}

fn set_of_interest(s: SetKind) -> bool {
    matches!(s, SetKind::Fus3 | SetKind::Fus5 | SetKind::Tav)
}

/// Marks the cells of row `row` between `xa` and `xb` (cell units, inclusive of the cells they
/// fall in) with `alt`.
fn mark_row(block: &mut [i16], row: usize, xa: f64, xb: f64, alt: i16) {
    let top = (BLOCK_CELLS - 1) as f64;
    let (a, b) = ((xa - EPS).floor().max(0.0), (xb + EPS).floor().min(top));
    if a > b {
        return;
    }
    for c in a as usize..=b as usize {
        if let Some(v) = block.get_mut(row * BLOCK_CELLS + c) {
            if alt > *v {
                *v = alt;
            }
        }
    }
}

/// Paints one outer ring (vertices in cell units of the block) with `alt`: every cell the ring
/// crosses or contains.
fn paint_ring(block: &mut [i16], xs: &[f64], ys: &[f64], alt: i16) {
    let n = xs.len().min(ys.len());
    if n < 2 {
        return;
    }
    let top = (BLOCK_CELLS - 1) as f64;
    let (ymin, ymax) = ys
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &y| {
            (a.min(y), b.max(y))
        });
    let (r0, r1) = ((ymin - EPS).floor().max(0.0), (ymax + EPS).floor().min(top));
    if r0 > r1 {
        return;
    }
    let (r0, r1) = (r0 as usize, r1 as usize);
    // Crossings of each row's centre line, for the interior.
    let mut cross: Vec<Vec<f64>> = vec![Vec::new(); r1 - r0 + 1];
    for i in 0..n {
        let k = (i + 1) % n;
        let (Some((&x0, &y0)), Some((&x1, &y1))) =
            (xs.get(i).zip(ys.get(i)), xs.get(k).zip(ys.get(k)))
        else {
            continue;
        };
        let (ya, yb) = (y0.min(y1), y0.max(y1));
        let (e0, e1) = (
            (ya - EPS).floor().max(r0 as f64),
            (yb + EPS).floor().min(r1 as f64),
        );
        let mut row = e0;
        while row <= e1 {
            let r = row as usize;
            // The part of the edge inside the row band, for the cells it passes through.
            let (lo, hi) = (row - EPS, row + 1.0 + EPS);
            if yb > ya {
                let (ta, tb) = (((lo - y0) / (y1 - y0)), ((hi - y0) / (y1 - y0)));
                let (ta, tb) = (ta.min(tb).clamp(0.0, 1.0), ta.max(tb).clamp(0.0, 1.0));
                let (xa, xb) = (x0 + (x1 - x0) * ta, x0 + (x1 - x0) * tb);
                mark_row(block, r, xa.min(xb), xa.max(xb), alt);
                // The centre-line crossing, half-open so that a vertex counts once.
                let yc = row + 0.5;
                if (y0 <= yc) != (y1 <= yc) {
                    let x = x0 + (x1 - x0) * (yc - y0) / (y1 - y0);
                    if let Some(c) = cross.get_mut(r - r0) {
                        c.push(x);
                    }
                }
            } else {
                mark_row(block, r, x0.min(x1), x0.max(x1), alt);
            }
            row += 1.0;
        }
    }
    for (k, xs) in cross.iter_mut().enumerate() {
        xs.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
        for pair in xs.chunks_exact(2) {
            // Cells whose centre lies between the two crossings.
            if let [a, b] = *pair {
                mark_row(block, r0 + k, a - 0.5, b - 0.5, alt);
            }
        }
    }
}

impl ChartRaster {
    /// The raster of `model`: every block a sector of interest reaches is built here, so that no
    /// lookup builds one.
    pub fn new(model: Model) -> ChartRaster {
        let mut raster = ChartRaster {
            model: Arc::new(model),
            blocks: Arc::new(CellMap::default()),
        };
        let mut blocks = CellMap::default();
        for key in raster.candidate_blocks() {
            let block = raster.build(key.0, key.1);
            if block.iter().any(|&v| v != NO_CHART) {
                blocks.insert(key, block);
            }
        }
        raster.blocks = Arc::new(blocks);
        raster
    }

    /// The one-degree blocks the bounding box of a sector of interest touches, widened by one
    /// degree (a superset of the blocks `build` paints anything in), south-west corners, each
    /// once, in order.
    fn candidate_blocks(&self) -> Vec<(i32, i32)> {
        let m = &self.model;
        let deg = |e7: i32| i64::from(e7).div_euclid(10_000_000);
        let mut keys = std::collections::BTreeSet::new();
        for i in 0..sector_count(m) {
            if !m.set.get(i).copied().is_some_and(set_of_interest) {
                continue;
            }
            let (Some(&a0), Some(&a1), Some(&b0), Some(&b1)) = (
                m.bbox_lat_min.get(i),
                m.bbox_lat_max.get(i),
                m.bbox_lon_min.get(i),
                m.bbox_lon_max.get(i),
            ) else {
                continue;
            };
            for la in deg(a0) - 1..=deg(a1) + 1 {
                for lo in deg(b0) - 1..=deg(b1) + 1 {
                    if let (Ok(la), Ok(lo)) = (i32::try_from(la), i32::try_from(lo)) {
                        keys.insert((la, lo));
                    }
                }
            }
        }
        keys.into_iter().collect()
    }

    pub fn blocks(&self) -> usize {
        self.blocks.len()
    }

    fn build(&self, lat0: i32, lon0: i32) -> Vec<i16> {
        let mut block = vec![NO_CHART; BLOCK_CELLS * BLOCK_CELLS];
        let m = &self.model;
        let e7 = |d: i32| i64::from(d) * 10_000_000;
        for i in 0..sector_count(m) {
            if !m.set.get(i).copied().is_some_and(set_of_interest) {
                continue;
            }
            let (Some(&a0), Some(&a1), Some(&b0), Some(&b1)) = (
                m.bbox_lat_min.get(i),
                m.bbox_lat_max.get(i),
                m.bbox_lon_min.get(i),
                m.bbox_lon_max.get(i),
            ) else {
                continue;
            };
            if i64::from(a1) < e7(lat0)
                || i64::from(a0) > e7(lat0 + 1)
                || i64::from(b1) < e7(lon0)
                || i64::from(b0) > e7(lon0 + 1)
            {
                continue;
            }
            let alt = m
                .min_alt_ft
                .get(i)
                .copied()
                .unwrap_or(i32::MAX)
                .clamp(i32::from(NO_CHART) + 1, i32::from(i16::MAX)) as i16;
            for r in ring_range(m, SectorIx(i as u32)) {
                if ring_is_hole(m, r) {
                    continue;
                }
                let (lats, lons) = ring_vertices(m, r);
                let ys: Vec<f64> = lats
                    .iter()
                    .map(|&v| (f64::from(v) * 1e-7 - f64::from(lat0)) * CELLS_PER_DEG)
                    .collect();
                let xs: Vec<f64> = lons
                    .iter()
                    .map(|&v| (f64::from(v) * 1e-7 - f64::from(lon0)) * CELLS_PER_DEG)
                    .collect();
                paint_ring(&mut block, &xs, &ys, alt);
            }
        }
        block
    }

    /// The highest minimum altitude of the sectors touching the cell of the point, feet; `None` if
    /// no sector touches it.
    pub fn at(&self, lat: f64, lon: f64) -> Option<i32> {
        if !(lat.is_finite() && lon.is_finite()) {
            return None;
        }
        let key = (lat.floor() as i32, lon.floor() as i32);
        // A block that is not held has no chart in any cell.
        self.blocks.get(&key)?;
        let row =
            (((lat - f64::from(key.0)) * CELLS_PER_DEG).floor() as usize).min(BLOCK_CELLS - 1);
        let col =
            (((lon - f64::from(key.1)) * CELLS_PER_DEG).floor() as usize).min(BLOCK_CELLS - 1);
        let v = self
            .blocks
            .get(&key)?
            .get(row * BLOCK_CELLS + col)
            .copied()?;
        (v != NO_CHART).then_some(i32::from(v))
    }

    /// The model the raster was built from (the oracle of the tests asks it point by point).
    pub fn model(&self) -> &Model {
        &self.model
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
    use oa_mva::new_model;

    /// A model of squares, each (set, minimum altitude, south, north, west, east) in degrees.
    fn squares(list: &[(SetKind, i32, i32, i32, i32, i32)]) -> Model {
        let mut m = new_model();
        for &(set, alt, s, n, w, e) in list {
            let e7 = |d: i32| d * 10_000_000;
            m.set.push(set);
            m.min_alt_ft.push(alt);
            m.ring_first.push(m.ring_vert_first.len() as u32);
            m.ring_count.push(1);
            m.bbox_lat_min.push(e7(s));
            m.bbox_lat_max.push(e7(n));
            m.bbox_lon_min.push(e7(w));
            m.bbox_lon_max.push(e7(e));
            m.ring_vert_first.push(m.vert_lat_e7.len() as u32);
            m.ring_vert_count.push(5);
            for (la, lo) in [(s, w), (s, e), (n, e), (n, w), (s, w)] {
                m.vert_lat_e7.push(e7(la));
                m.vert_lon_e7.push(e7(lo));
            }
        }
        m.ring_hole = vec![0; 1];
        m
    }

    /// The lookup as it was: the block is built (all of it) the first time a point falls in it.
    fn lookup_built(r: &ChartRaster, lat: f64, lon: f64) -> Option<i32> {
        let key = (lat.floor() as i32, lon.floor() as i32);
        let block = r.build(key.0, key.1);
        let row =
            (((lat - f64::from(key.0)) * CELLS_PER_DEG).floor() as usize).min(BLOCK_CELLS - 1);
        let col =
            (((lon - f64::from(key.1)) * CELLS_PER_DEG).floor() as usize).min(BLOCK_CELLS - 1);
        let v = block[row * BLOCK_CELLS + col];
        (v != NO_CHART).then_some(i32::from(v))
    }

    // REQ: OA-REG-099
    #[test]
    fn a_block_no_sector_paints_is_not_held_and_every_lookup_is_what_building_it_gave() {
        let model = squares(&[
            (SetKind::Fus5, 3_000, 42, 43, -88, -87),
            (SetKind::Tav, 2_000, 41, 42, -87, -86),
            // Not a set of interest: painted nowhere.
            (SetKind::Sub, 1_000, 30, 31, -100, -99),
        ]);
        let r = ChartRaster::new(model);
        // Far fewer blocks than the 5 by 5 degrees about the squares hold: only those a square
        // paints (a square also paints the edge row of the block beside it).
        assert!(r.blocks() >= 2 && r.blocks() <= 20, "{}", r.blocks());
        assert_eq!(r.at(42.5, -87.5), Some(3_000));
        assert_eq!(r.at(41.5, -86.5), Some(2_000));
        assert_eq!(r.at(30.5, -99.5), None);
        assert_eq!(r.at(45.0, -80.0), None);
        assert_eq!(r.at(f64::NAN, -87.5), None);
        let mut inside = 0;
        // Latitudes 36 to 44.5: the squares, the edge row of 43 N they paint, and blocks past it.
        for la in -6..=9 {
            for lo in -6..=6 {
                for (dla, dlo) in [
                    (0.001, 0.001),
                    (0.5, 0.5),
                    (0.999, 0.999),
                    (0.0, 0.0),
                    (0.25, 0.75),
                ] {
                    let (lat, lon) = (
                        39.0 + f64::from(la) * 0.5 + dla,
                        -90.0 + f64::from(lo) * 0.5 + dlo,
                    );
                    let got = r.at(lat, lon);
                    assert_eq!(got, lookup_built(&r, lat, lon), "{lat} {lon}");
                    inside += usize::from(got.is_some());
                }
            }
        }
        assert!(inside > 10, "{inside}");
        // The north edge: 43.0 is a row the square of 42 to 43 paints, 43.004 is past it.
        for lat in [42.998, 43.0, 43.001, 43.004, 43.5] {
            assert_eq!(r.at(lat, -87.5), lookup_built(&r, lat, -87.5), "{lat}");
        }
    }

    // REQ: OA-REG-099
    #[test]
    fn a_checkpoint_shares_the_blocks_and_the_model() {
        let r = ChartRaster::new(squares(&[(SetKind::Fus3, 2_500, 42, 43, -88, -87)]));
        let copy = r.checkpoint().unwrap();
        assert!(Arc::ptr_eq(&r.blocks, &copy.blocks));
        assert!(Arc::ptr_eq(&r.model, &copy.model));
        assert_eq!(copy.at(42.5, -87.5), Some(2_500));
        assert_eq!(copy.blocks(), r.blocks());
    }

    // REQ: OA-REG-099
    #[test]
    fn a_model_with_no_sector_holds_no_block() {
        let r = ChartRaster::new(new_model());
        assert_eq!(r.blocks(), 0);
        assert_eq!(r.at(42.5, -87.5), None);
    }
}
