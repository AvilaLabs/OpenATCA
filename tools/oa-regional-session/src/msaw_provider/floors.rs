//! The floor lookups the core asks for: terrain, obstacles and charts at a sample point. Shell
//! (B3): it reads files. Every answer is conservative (a number that is too high, never too low)
//! or absent:
//!
//! * Terrain is the highest elevation of every sample that touches the circle of the point's
//!   radius, rounded up to whole feet, read from a grid of 0.002-degree cells per tile (`coarse`)
//!   that holds, for each cell, the highest sample touching it; the lookup widens the circle's
//!   cells by one. A point is looked up in a cell of 0.002 degrees and a radius bucket of 250 m:
//!   the lookup is made at the cell's centre with the bucket's radius plus the cell's half
//!   diagonal, which covers every circle in the cell and bucket. If any cell under the circle is
//!   nodata or in a tile that is not loaded, the answer is absent: no lower bound is used. A tile
//!   is read and reduced once, at setup (`prepare_terrain`), and its samples are dropped; no lookup
//!   reads a file, and a tile that is not loaded is no coverage. Tiles do not need to share a lattice. The query over the samples themselves (`oa-tiff`'s
//!   conservative query) is the oracle of the tests. A tile that declares no nodata and holds an
//!   elevation outside -1,500 ft to 29,500 ft is refused whole and counted (`tiles_void_refused`):
//!   its cells are no coverage, like a tile that is not loaded.
//! * Obstacles are the highest top of every obstacle within the circle (distances taken with the
//!   smallest metre-per-degree scales, which only adds obstacles); none is not an absence of data.
//!   An obstacle's top is its AMSL height plus its vertical accuracy, and it counts when the
//!   circle reaches within its horizontal accuracy of its position; the DOF README's table gives
//!   both, and a blank or unknown code takes the largest value in it.
//! * The chart is the highest minimum altitude of the FUS3, FUS5 and TAV sectors that contain the
//!   point, absent where no sector of any of them does.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use oa_dof::Dof;
#[cfg(test)]
use oa_msaw::{corridor_hit_for, corridor_hit_ft};
use oa_msaw::{
    Corridor, FloorSample, MsawConfig, NearScratch, SamplePoint, CK_APPROACH, CK_DEPARTURE,
    FLOOR_NONE,
};
use oa_mva::Model;
use oa_sealed::Sealed;
use oa_sha256::sha256;
use oa_tiff::{Grid, TileSet, METRES_PER_FOOT};

use crate::checkpoint::{CellMap, CellSet};
use crate::msaw_provider::area_grid::AreaGrid;
use crate::msaw_provider::chart_raster::ChartRaster;
use crate::msaw_provider::coarse::{Coarse, CoarseTerrain, CELLS_PER_DEG};
use crate::msaw_provider::guard::{open_guarded, OpenFail};

/// The obstacle index cell, degrees.
const OBST_CELL_DEG: f64 = 0.1;
/// Metres per degree of latitude (the airport area distances).
const METRES_PER_DEG: f64 = 111_194.926_644_558_74;
/// Metres per degree of latitude, the smallest anywhere (at the equator).
const M_PER_DEG_LAT_MIN: f64 = 110_500.0;

/// What the lookups did. A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FloorStats {
    pub points: u64,
    pub cache_hits: u64,
    pub terrain_queries: u64,
    /// Terrain queries that gave no complete answer: the sum of the four that follow.
    pub terrain_absent: u64,
    /// The circle reaches an area no tile holds (a tile absent, or the edge of the data).
    pub terrain_missing: u64,
    /// The circle holds a sample that is nodata in every tile (and none is missing).
    pub terrain_nodata: u64,
    /// Always zero: each tile is reduced alone, so tiles need not share a lattice.
    pub terrain_misaligned: u64,
    /// Any other refusal of the query.
    pub terrain_refused: u64,
    pub tiles_loaded: u64,
    /// Tile files opened for reading, at setup. A lookup opens none: this must not move after
    /// `prepare_terrain`.
    pub tile_reads: u64,
    pub tiles_absent: u64,
    /// Tiles read again after being dropped (none: a reduced tile stays).
    pub tiles_reloaded: u64,
    /// Wall time, nanoseconds: in the terrain query itself, reading tiles from disk, in the
    /// obstacle index and in the chart.
    pub ns_terrain: u64,
    pub ns_tile_read: u64,
    /// Of `ns_tile_read`, the part spent reducing a tile to its grid.
    pub ns_tile_reduce: u64,
    pub ns_obstacle: u64,
    pub ns_chart: u64,
    /// Always zero (see `terrain_misaligned`).
    pub blocks_misaligned: u64,
    pub chart_absent: u64,
    /// Bytes the reduced terrain grids hold, and the one-degree blocks of the chart raster built.
    pub terrain_grid_bytes: u64,
    /// Terrain lookups refused by the configured retained-tile, resident-byte or cell-visit caps.
    pub terrain_budget_refused: u64,
    pub tiles_refused: u64,
    /// Tiles the adapted airport and clearance areas reach that the terrain directory does not hold.
    pub tiles_needed_missing: u64,
    /// Tiles the adapted areas reach that were refused (budget, void or unreadable). A start with
    /// one is refused, so a running session holds zero; the whole-NAS gate checks it anyway.
    pub tiles_needed_refused: u64,
    /// Tiles outside every adapted area that could not be read (corrupt, truncated, sealed); each
    /// is refused, named, and counted here and in `tiles_refused`.
    pub tiles_corrupt_refused: u64,
    /// Tiles refused whole because the file declares no nodata and holds an elevation outside
    /// -1,500 ft to 29,500 ft (a void sentinel read as a height); their cells are no coverage.
    /// Also counted in `tiles_refused`.
    pub tiles_void_refused: u64,
    pub chart_blocks: u64,
    /// Clearance areas `set_areas` refused as malformed (no requirement states this yet); each is missing from the
    /// floor, so any above zero degrades the terrain warning.
    pub areas_refused: u64,
}

/// One obstacle: latitude and longitude in 1e-7 degree, top in feet MSL (with its vertical
/// accuracy added), record number, and horizontal accuracy in whole metres (the position may be
/// off by that much, so the obstacle counts for a circle that reaches within it).
type Obstacle = (i32, i32, i32, u32, u16);

/// The obstacles in a grid of cells for the circle query.
// A7.2: cold struct, size guard waived
#[derive(Debug, Default)]
pub struct ObstacleIndex {
    cells: CellMap<(i32, i32), Vec<Obstacle>>,
    pub count: usize,
    /// The extent of the DOF file the obstacles came from, 1e-7 degree: south, north, west, east
    /// (the bounding area of its obstacles). `None`: no extent was given (the data is taken as
    /// covering everywhere, as a test hands it over).
    pub extent: Option<(i32, i32, i32, i32)>,
    /// How many states and countries the file names.
    pub regions: usize,
    /// The coverage of the files loaded: the union of each file's own covered cells of
    /// [`COVER_CELL_DEG`] (see [`cover_cells`]; a bounding box of a state would cover its
    /// neighbours). `None`: no extent was given.
    coverage: Option<CellSet<(i32, i32)>>,
    /// The files the set is made of.
    pub files: usize,
}

impl ObstacleIndex {
    fn checkpoint(&self) -> Option<Self> {
        let coverage = match &self.coverage {
            Some(source) => Some(crate::checkpoint::clone_set(source).ok()?),
            None => None,
        };
        let cells = crate::checkpoint::clone_map_with(&self.cells, |items| {
            crate::checkpoint::clone_vec(items, items.capacity())
        })
        .ok()?;
        Some(Self {
            cells,
            count: self.count,
            extent: self.extent,
            regions: self.regions,
            coverage,
            files: self.files,
        })
    }
}

/// The cells of the coverage of obstacle data, degrees.
const COVER_CELL_DEG: f64 = 0.5;

fn cell_of(deg: f64, size: f64) -> i32 {
    (deg / size).floor() as i32
}

/// A column index carried across the antimeridian: the columns of a whole turn of longitude are
/// one ring, so a column past the last (east of 180) is the same column west of -180 (OA-MSAW-093).
/// A column inside the ring is unchanged.
fn fold_col(col: i32, size: f64) -> i32 {
    let ring = (360.0 / size).round() as i32;
    let half = ring / 2;
    (col + half).rem_euclid(ring) - half
}

/// The columns of the cells that the longitudes `lon - dlon` to `lon + dlon` touch, each folded
/// across the antimeridian and none twice (a span of a whole turn or more is the whole ring).
fn cols_of(lon: f64, dlon: f64, size: f64) -> impl Iterator<Item = i32> {
    let (c0, c1) = (cell_of(lon - dlon, size), cell_of(lon + dlon, size));
    let ring = (360.0 / size).round() as i32;
    let last = c1.min(c0.saturating_add(ring - 1));
    (c0..=last).map(move |c| fold_col(c, size))
}

/// The difference of two longitudes in degrees by the shorter way round, `to - from` (OA-MSAW-093).
fn lon_diff_deg(to: f64, from: f64) -> f64 {
    let d = to - from;
    if d > 180.0 {
        d - 360.0
    } else if d < -180.0 {
        d + 360.0
    } else {
        d
    }
}

/// The copy of the longitude `lon` (a whole number of turns from it) nearest the longitude
/// `centre`: the one to compare with an area that is about `centre` (OA-MSAW-093).
fn near_lon(lon: f64, centre: f64) -> f64 {
    centre + lon_diff_deg(lon, centre)
}

/// How far, in cells, an obstacle cell must lie on each side of an empty cell for it to count as an
/// interior gap.
const GAP_CELLS: i32 = 4;

/// The covered cells of one file's positions (1e-7 degree): the cells that hold an obstacle, and an
/// empty cell with obstacle cells on both sides of it within [`GAP_CELLS`] along its row or column.
/// Empty cells connected to a file's bounding edge remain uncovered. Fill each file's interior
/// gaps before taking the union of the files.
fn cover_cells(points: impl Iterator<Item = (i32, i32)>) -> CellSet<(i32, i32)> {
    const NEIGHBOURS: [(i32, i32); 8] = [
        (-1, -1),
        (-1, 0),
        (-1, 1),
        (0, -1),
        (0, 1),
        (1, -1),
        (1, 0),
        (1, 1),
    ];
    let mut have = CellSet::default();
    for (la, lo) in points {
        have.insert((
            cell_of(f64::from(la) / 1e7, COVER_CELL_DEG),
            fold_col(cell_of(f64::from(lo) / 1e7, COVER_CELL_DEG), COVER_CELL_DEG),
        ));
    }
    let (Some(a0), Some(a1), Some(b0), Some(b1)) = (
        have.iter().map(|c| c.0).min(),
        have.iter().map(|c| c.0).max(),
        have.iter().map(|c| c.1).min(),
        have.iter().map(|c| c.1).max(),
    ) else {
        return have;
    };
    let side = |a: i32, b: i32, da: i32, db: i32| {
        (1..=GAP_CELLS).any(|k| have.contains(&(a + da * k, b + db * k)))
    };
    let mut exterior = CellSet::default();
    let mut pending: Vec<_> = (a0..=a1)
        .flat_map(|a| [(a, b0), (a, b1)])
        .chain((b0..=b1).flat_map(|b| [(a0, b), (a1, b)]))
        .collect();
    while let Some((a, b)) = pending.pop() {
        if !(a0..=a1).contains(&a)
            || !(b0..=b1).contains(&b)
            || have.contains(&(a, b))
            || !exterior.insert((a, b))
        {
            continue;
        }
        pending.extend(NEIGHBOURS.iter().map(|(da, db)| (a + da, b + db)));
    }
    let mut gaps = Vec::new();
    for a in a0..=a1 {
        for b in b0..=b1 {
            if !have.contains(&(a, b))
                && !exterior.contains(&(a, b))
                && ((side(a, b, 0, -1) && side(a, b, 0, 1))
                    || (side(a, b, -1, 0) && side(a, b, 1, 0)))
            {
                gaps.push((a, b));
            }
        }
    }
    have.extend(gaps);
    have
}

/// Indexes the obstacles of `d` (position 1e-7 degree, top feet above mean sea level), each with
/// its vertical accuracy added to the top and its horizontal accuracy as the reach of its position.
pub fn obstacle_index(d: &Dof) -> ObstacleIndex {
    let mut ix = ObstacleIndex::from_accurate_points(
        d.lat_e7
            .iter()
            .zip(d.lon_e7.iter())
            .zip(d.amsl_ft.iter())
            .zip(d.v_acc.iter().zip(d.h_acc.iter()))
            .map(|(((&la, &lo), &top), (&v, &h))| {
                (
                    la,
                    lo,
                    top.saturating_add(i32::from(oa_dof::vertical_accuracy_bound_ft(v))),
                    oa_dof::horizontal_accuracy_bound_m(h),
                )
            }),
    );
    let bounds = |v: &[i32]| v.iter().copied().min().zip(v.iter().copied().max());
    if let (Some((s, n)), Some((w, e))) = (bounds(&d.lat_e7), bounds(&d.lon_e7)) {
        ix.extent = Some((s, n, w, e));
        ix.coverage = Some(cover_cells(
            d.lat_e7.iter().zip(d.lon_e7.iter()).map(|(&a, &b)| (a, b)),
        ));
    }
    ix.files = 1;
    let mut r: Vec<[u8; 2]> = d.oas_code.clone();
    r.sort_unstable();
    r.dedup();
    ix.regions = r.len();
    ix
}

impl ObstacleIndex {
    /// An index of obstacles given as (latitude 1e-7 degree, longitude 1e-7 degree, top feet MSL).
    pub fn from_points(points: impl Iterator<Item = (i32, i32, i32)>) -> ObstacleIndex {
        ObstacleIndex::from_accurate_points(points.map(|(la, lo, top)| (la, lo, top, 0)))
    }

    /// An index of obstacles given as (latitude 1e-7 degree, longitude 1e-7 degree, top feet MSL,
    /// horizontal accuracy metres). The obstacle is listed in every cell its position's
    /// footprint, the square of the accuracy about it, touches, and counts for a circle that
    /// reaches within the accuracy of its position. The top is taken as given.
    pub fn from_accurate_points(
        points: impl Iterator<Item = (i32, i32, i32, u16)>,
    ) -> ObstacleIndex {
        let mut ix = ObstacleIndex::default();
        for (la, lo, top, h_m) in points {
            let rec = ix.count as u32;
            let (lat, lon) = (f64::from(la) / 1e7, f64::from(lo) / 1e7);
            let dlat = f64::from(h_m) / M_PER_DEG_LAT_MIN;
            // The footprint is widest in longitude at its higher-latitude edge.
            let cos = oa_math::cos((lat.abs() + dlat).min(89.99).to_radians()).max(0.01);
            let dlon = f64::from(h_m) / (M_PER_DEG_LAT_MIN * cos);
            for a in cell_of(lat - dlat, OBST_CELL_DEG)..=cell_of(lat + dlat, OBST_CELL_DEG) {
                for b in cols_of(lon, dlon, OBST_CELL_DEG) {
                    ix.cells
                        .entry((a, b))
                        .or_default()
                        .push((la, lo, top, rec, h_m));
                }
            }
            ix.count += 1;
        }
        ix
    }

    /// The number of covered cells; `None` where no coverage was given.
    pub fn covered_cells(&self) -> Option<usize> {
        self.coverage.as_ref().map(|c| c.len())
    }

    /// True if the circle of `radius_m` around the point lies inside the coverage of the files the
    /// obstacles came from (or no extent was given): obstacle data covers it. A point outside has
    /// no obstacle data, which is no coverage, never "no obstacle".
    pub fn covers(&self, lat: f64, lon: f64, radius_m: f64) -> bool {
        let Some(cells) = &self.coverage else {
            return true;
        };
        let cos = oa_math::cos(lat.to_radians()).max(0.01);
        let (dlat, dlon) = (
            radius_m / M_PER_DEG_LAT_MIN,
            radius_m / (M_PER_DEG_LAT_MIN * cos),
        );
        // The circle's four corners and its centre usually fall in one cell: a cell is looked up
        // once, whichever of the five points it holds.
        let mut seen = [(0, 0); 5];
        let mut held = 0;
        for (a, b) in [
            (-1.0, -1.0),
            (-1.0, 1.0),
            (1.0, -1.0),
            (1.0, 1.0),
            (0.0, 0.0),
        ] {
            let key = (
                cell_of(lat + a * dlat, COVER_CELL_DEG),
                fold_col(cell_of(lon + b * dlon, COVER_CELL_DEG), COVER_CELL_DEG),
            );
            if seen.iter().take(held).any(|k| *k == key) {
                continue;
            }
            if !cells.contains(&key) {
                return false;
            }
            if let Some(slot) = seen.get_mut(held) {
                *slot = key;
            }
            held += 1;
        }
        true
    }

    /// Adds the obstacles and the coverage of `o`: the set of several files. The coverage is the
    /// union of each file's own, the extent the box around both.
    pub fn merge(&mut self, o: ObstacleIndex) {
        let base = self.count;
        for (k, v) in o.cells {
            let e = self.cells.entry(k).or_default();
            e.extend(
                v.into_iter()
                    .map(|(la, lo, t, r, h)| (la, lo, t, r + base as u32, h)),
            );
        }
        self.count += o.count;
        self.regions += o.regions;
        self.files += o.files;
        self.extent = match (self.extent, o.extent) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.max(b.3))),
            (a, b) => a.or(b),
        };
        self.coverage = match (self.coverage.take(), o.coverage) {
            (Some(mut a), Some(b)) => {
                a.extend(b);
                Some(a)
            }
            (a, b) => a.or(b),
        };
    }

    /// The highest obstacle within `radius_m` of the point: its top (feet), its record number in
    /// the order the points were given, and its distance (metres).
    pub fn highest_record_within(
        &self,
        lat: f64,
        lon: f64,
        radius_m: f64,
    ) -> Option<(i32, u32, f64)> {
        let cos = oa_math::cos(lat.to_radians()).max(0.01);
        let (dlat, dlon) = (
            radius_m / M_PER_DEG_LAT_MIN,
            radius_m / (M_PER_DEG_LAT_MIN * cos),
        );
        let mut best: Option<(i32, u32, f64)> = None;
        for a in cell_of(lat - dlat, OBST_CELL_DEG)..=cell_of(lat + dlat, OBST_CELL_DEG) {
            for b in cols_of(lon, dlon, OBST_CELL_DEG) {
                for &(la, lo, top, rec, h_m) in self.cells.get(&(a, b)).map_or(&[][..], |v| &v[..])
                {
                    let dy = (f64::from(la) / 1e7 - lat) * M_PER_DEG_LAT_MIN;
                    let dx = lon_diff_deg(f64::from(lo) / 1e7, lon) * M_PER_DEG_LAT_MIN * cos;
                    let d = (dx * dx + dy * dy).sqrt();
                    if d <= radius_m + f64::from(h_m) && best.is_none_or(|(t, _, _)| top > t) {
                        best = Some((top, rec, d));
                    }
                }
            }
        }
        best
    }

    /// The highest top within `radius_m` of the point among the obstacles `keep` accepts (it is
    /// given the obstacle's latitude and longitude, 1e-7 degree, and its top), feet;
    /// [`FLOOR_NONE`] if there is none.
    pub fn highest_where(
        &self,
        lat: f64,
        lon: f64,
        radius_m: f64,
        keep: &dyn Fn(i32, i32, i32) -> bool,
    ) -> i32 {
        let cos = oa_math::cos(lat.to_radians()).max(0.01);
        let (dlat, dlon) = (
            radius_m / M_PER_DEG_LAT_MIN,
            radius_m / (M_PER_DEG_LAT_MIN * cos),
        );
        let mut best = FLOOR_NONE;
        for a in cell_of(lat - dlat, OBST_CELL_DEG)..=cell_of(lat + dlat, OBST_CELL_DEG) {
            for b in cols_of(lon, dlon, OBST_CELL_DEG) {
                for &(la, lo, top, _, h_m) in self.cells.get(&(a, b)).map_or(&[][..], |v| &v[..]) {
                    let dy = (f64::from(la) / 1e7 - lat) * M_PER_DEG_LAT_MIN;
                    let dx = lon_diff_deg(f64::from(lo) / 1e7, lon) * M_PER_DEG_LAT_MIN * cos;
                    let reach = radius_m + f64::from(h_m);
                    if dx * dx + dy * dy <= reach * reach && top > best && keep(la, lo, top) {
                        best = top;
                    }
                }
            }
        }
        best
    }

    /// The highest top within `radius_m` of the point, feet; [`FLOOR_NONE`] if there is none.
    pub fn highest_within(&self, lat: f64, lon: f64, radius_m: f64) -> i32 {
        let cos = oa_math::cos(lat.to_radians()).max(0.01);
        let dlat = radius_m / M_PER_DEG_LAT_MIN;
        let dlon = radius_m / (M_PER_DEG_LAT_MIN * cos);
        let (a0, a1) = (
            cell_of(lat - dlat, OBST_CELL_DEG),
            cell_of(lat + dlat, OBST_CELL_DEG),
        );
        let mut best = FLOOR_NONE;
        for a in a0..=a1 {
            for b in cols_of(lon, dlon, OBST_CELL_DEG) {
                let Some(v) = self.cells.get(&(a, b)) else {
                    continue;
                };
                for &(la, lo, top, _, h_m) in v {
                    let dy = (f64::from(la) / 1e7 - lat) * M_PER_DEG_LAT_MIN;
                    let dx = lon_diff_deg(f64::from(lo) / 1e7, lon) * M_PER_DEG_LAT_MIN * cos;
                    let reach = radius_m + f64::from(h_m);
                    if dx * dx + dy * dy <= reach * reach && top > best {
                        best = top;
                    }
                }
            }
        }
        best
    }
}

/// An area with its own clearance above terrain (degrees).
#[derive(Debug, Clone, PartialEq)]
pub enum Area {
    /// South, north, west, east.
    Box(f64, f64, f64, f64),
    /// Vertices as (latitude, longitude).
    Polygon(Vec<(f64, f64)>),
    /// Centre latitude, longitude and radius in metres.
    Circle(f64, f64, f64),
}

impl Area {
    /// True if the area can be looked up without a panic and with a meaning: a box has finite
    /// bounds with south <= north and west <= east (`f64::clamp` panics on NaN or inverted bounds),
    /// a circle a finite centre and a finite radius of zero or more, a polygon three or more
    /// finite vertices. `set_areas` refuses every other area.
    pub fn is_well_formed(&self) -> bool {
        match self {
            Area::Box(s, n, w, e) => {
                s.is_finite() && n.is_finite() && w.is_finite() && e.is_finite() && s <= n && w <= e
            }
            Area::Circle(la, lo, r) => {
                la.is_finite() && lo.is_finite() && r.is_finite() && *r >= 0.0
            }
            Area::Polygon(v) => {
                v.len() >= 3 && v.iter().all(|&(y, x)| y.is_finite() && x.is_finite())
            }
        }
    }

    pub fn holds(&self, lat: f64, lon: f64) -> bool {
        match self {
            Area::Box(s, n, w, e) => {
                let lon = near_lon(lon, (w + e) / 2.0);
                lat >= *s && lat <= *n && lon >= *w && lon <= *e
            }
            Area::Circle(la, lo, r) => {
                let dy = (lat - la) * 111_194.926_644_558_74;
                let dx =
                    lon_diff_deg(lon, *lo) * 111_194.926_644_558_74 * oa_math::cos(la.to_radians());
                dx * dx + dy * dy <= r * r
            }
            Area::Polygon(v) => {
                // The vertices as one piece: each the copy of its longitude nearest the first
                // vertex's (a polygon is under half a turn wide), and the query the copy nearest
                // the middle of them, so a polygon across the antimeridian is a polygon.
                let first = v.first().map_or(0.0, |p| p.1);
                let near = |x: f64| first + lon_diff_deg(x, first);
                let (lo_x, hi_x) = v.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &(_, x)| {
                    (lo.min(near(x)), hi.max(near(x)))
                });
                let lon = near_lon(lon, (lo_x + hi_x) / 2.0);
                let mut inside = false;
                let mut j = v.len().saturating_sub(1);
                for (i, &(yi, xi)) in v.iter().enumerate() {
                    let (yj, xj) = v.get(j).copied().unwrap_or((yi, xi));
                    let (xi, xj) = (near(xi), near(xj));
                    if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
                        inside = !inside;
                    }
                    j = i;
                }
                inside
            }
        }
    }
}

impl Area {
    /// True if any part of the circle of `radius_m` around (`lat`, `lon`) lies in the area: the
    /// conservative direction for an area that raises the floor. A polygon is tested by its
    /// vertices, the circle's centre and 16 points of the circle's edge.
    pub fn overlaps(&self, lat: f64, lon: f64, radius_m: f64) -> bool {
        const M: f64 = 111_194.926_644_558_74;
        let cos = oa_math::cos(lat.to_radians()).max(0.01);
        match self {
            Area::Box(s, n, w, e) => {
                let lon = near_lon(lon, (w + e) / 2.0);
                let (ny, nx) = (lat.clamp(*s, *n), lon.clamp(*w, *e));
                let (dy, dx) = ((lat - ny) * M, (lon - nx) * M * cos);
                dx * dx + dy * dy <= radius_m * radius_m
            }
            Area::Circle(la, lo, r) => {
                let dy = (lat - la) * M;
                let dx = lon_diff_deg(lon, *lo) * M * oa_math::cos(la.to_radians());
                (dx * dx + dy * dy).sqrt() <= r + radius_m
            }
            Area::Polygon(v) => {
                if self.holds(lat, lon) {
                    return true;
                }
                if v.iter().any(|&(vy, vx)| {
                    let (dy, dx) = ((vy - lat) * M, lon_diff_deg(vx, lon) * M * cos);
                    dx * dx + dy * dy <= radius_m * radius_m
                }) {
                    return true;
                }
                (0..16).any(|k| {
                    let a = f64::from(k) * core::f64::consts::TAU / 16.0;
                    self.holds(
                        lat + radius_m * oa_math::cos(a) / M,
                        lon + radius_m * oa_math::sin(a) / (M * cos),
                    )
                })
            }
        }
    }
}

/// An airport terminal area: a circle around the airport reference point, below a ceiling, with a
/// clearance above terrain in place of the general one (A2.08 gives legacy's terrain inhibit
/// areas around airports for practice, visual and circling approaches; this lowers the clearance
/// there and inhibits nothing). Development values, set by the configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AirportArea {
    pub lat: f64,
    pub lon: f64,
    pub radius_m: f64,
    /// The airport elevation plus the ceiling above ground, feet MSL.
    pub ceiling_ft: i32,
    pub clearance_ft: i32,
}

/// The working space of the obstacle lookup: the corridors that count for the point being looked up
/// (indices), and the corridor search's scratch.
// A7.2: cold struct, size guard waived
#[derive(Debug, Default)]
struct Holding {
    held: Vec<u16>,
    near: NearScratch,
}

/// The lookups with their data and cache. A7.2: cold struct, size guard waived.
pub struct Floors {
    tile_dir: Option<PathBuf>,
    /// The terrain was given whole (a test), none is read from `tile_dir`.
    preloaded: bool,
    /// The terrain tiles were read at setup (`prepare_terrain`): no lookup reads a file.
    terrain_ready: bool,
    /// Held once for the whole net and shared by a checkpoint: not written after setup.
    coarse: Arc<CoarseTerrain>,
    /// The tiles reduced, by the south-west corner of their cell.
    loaded: BTreeSet<(i32, i32)>,
    absent: BTreeSet<(i32, i32)>,
    refused: BTreeSet<(i32, i32)>,
    terrain_limits: Option<TerrainServiceLimits>,
    terrain_hashes: Vec<(String, [u8; 32])>,
    /// Names of the tiles the adapted areas reach and the directory lacks, from setup.
    needed_missing: Vec<String>,
    /// Every tile refused at setup, with the reason, in the order refused.
    refused_tiles: Vec<(String, &'static str)>,
    /// The cells (south, north, west, east) the refused tiles span: a lookup is checked against the
    /// refused tiles only when its box reaches this.
    refused_extent: Option<(i32, i32, i32, i32)>,
    obstacles: Option<ObstacleIndex>,
    chart: Option<ChartRaster>,
    areas: Vec<(Area, i32)>,
    /// The grid over `areas`, rebuilt whenever they are set.
    area_grid: AreaGrid,
    /// Sorted by latitude (the caller's order is kept).
    airports: Vec<AirportArea>,
    /// The largest airport radius, in degrees of latitude: set with `airports`, never stale.
    airport_reach_deg: f64,
    /// The working space of the obstacle lookup, reused by every point.
    holding: Holding,
    /// The corridors of the net, for the obstacles an approach surface stands for.
    corridors: Option<Box<MsawConfig>>,
    /// The grid index of those corridors.
    cidx: Option<oa_msaw::CorridorIndex>,
    pub stats: FloorStats,
}

impl ObstacleIndex {
    /// The size of the obstacle grid, for the scale tool's memory report.
    fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        rows.map_vecs(
            crate::scale_memory::RUNTIME,
            "MSAW obstacle cells",
            &self.cells,
        );
        if let Some(cover) = &self.coverage {
            rows.hash_set(
                crate::scale_memory::RUNTIME,
                "MSAW obstacle coverage set",
                cover,
            );
        }
    }
}

impl Floors {
    /// The size of the terrain, obstacle and chart tables and the area lookups, for the scale
    /// tool's memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        let holder = crate::scale_memory::RUNTIME;
        self.coarse.memory_rows(rows);
        if let Some(obstacles) = &self.obstacles {
            obstacles.memory_rows(rows);
        }
        if let Some(chart) = &self.chart {
            chart.memory_rows(rows);
        }
        self.area_grid.memory_rows(rows);
        rows.vec(holder, "MSAW airport areas", &self.airports);
        rows.vec(holder, "MSAW clearance areas", &self.areas);
    }

    pub fn checkpoint(&self) -> Option<Self> {
        let areas = self
            .areas
            .iter()
            .map(|(area, clearance)| Some((checkpoint_area(area)?, *clearance)))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            tile_dir: self.tile_dir.clone(),
            preloaded: self.preloaded,
            terrain_ready: self.terrain_ready,
            coarse: Arc::clone(&self.coarse),
            loaded: self.loaded.clone(),
            absent: self.absent.clone(),
            refused: self.refused.clone(),
            terrain_limits: self.terrain_limits,
            terrain_hashes: crate::checkpoint::clone_vec(
                &self.terrain_hashes,
                self.terrain_hashes.capacity(),
            )
            .ok()?,
            needed_missing: self.needed_missing.clone(),
            refused_tiles: self.refused_tiles.clone(),
            refused_extent: self.refused_extent,
            obstacles: match &self.obstacles {
                Some(index) => Some(index.checkpoint()?),
                None => None,
            },
            chart: match &self.chart {
                Some(chart) => Some(chart.checkpoint()?),
                None => None,
            },
            areas: crate::checkpoint::clone_vec(&areas, self.areas.capacity()).ok()?,
            area_grid: self.area_grid.checkpoint()?,
            airports: crate::checkpoint::clone_vec(&self.airports, self.airports.capacity())
                .ok()?,
            airport_reach_deg: self.airport_reach_deg,
            holding: Holding::default(),
            corridors: self.corridors.clone(),
            cidx: match &self.cidx {
                Some(index) => Some(index.checkpoint()?),
                None => None,
            },
            stats: self.stats,
        })
    }
}

fn checkpoint_area(area: &Area) -> Option<Area> {
    Some(match area {
        Area::Box(south, north, west, east) => Area::Box(*south, *north, *west, *east),
        Area::Polygon(points) => {
            Area::Polygon(crate::checkpoint::clone_vec(points, points.capacity()).ok()?)
        }
        Area::Circle(lat, lon, radius) => Area::Circle(*lat, *lon, *radius),
    })
}

/// Optional bounds for a reusable terrain service. `max_resident_bytes` caps retained coarse
/// cache data; `max_working_bytes` caps the simultaneous source, decode, cache and parser memory.
/// Unbounded legacy constructors retain their historical behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TerrainServiceLimits {
    pub max_tiles: usize,
    pub max_file_bytes: u64,
    pub max_grid_bytes: usize,
    pub max_working_bytes: usize,
    pub max_resident_bytes: usize,
    pub max_query_cells: u64,
}

/// Whether a circle of `radius_m` at (`lat`, `lon`) can touch the corridor: its centre is within
/// the corridor widened by the radius (a bound that only adds).
fn reaches(c: &Corridor, lat: f64, lon: f64, radius_m: f64) -> bool {
    let (tlat, tlon) = (f64::from(c.thr_lat_e7) / 1e7, f64::from(c.thr_lon_e7) / 1e7);
    let dy = (lat - tlat) * 111_200.0;
    let dx = lon_diff_deg(lon, tlon) * 111_200.0 * oa_math::cos(tlat.to_radians());
    let b = c.out_bearing_deg.to_radians();
    let along = dx * oa_math::sin(b) + dy * oa_math::cos(b);
    let across = (dx * oa_math::cos(b) - dy * oa_math::sin(b)).abs();
    let wide = c.near_half_width_m.max(c.far_half_width_m);
    along >= -radius_m && along <= c.length_m + radius_m && across <= wide + 2.0 * radius_m
}

/// Whole feet rounded up, held to the range of an `i32` with room for a clearance.
pub fn ceil_ft(m: f64) -> i32 {
    (m / METRES_PER_FOOT).ceil().clamp(-1.0e6, 1.0e6) as i32
}

/// The 3DEP tile name of the 1-degree cell whose south-west corner is (`lat`, `lon`), western
/// hemisphere only (`None` elsewhere: there is no such tile).
pub fn tile_name(lat: i32, lon: i32) -> Option<String> {
    if lon >= 0 {
        return None;
    }
    Some(format!("USGS_1_n{:02}w{:03}.tif", lat + 1, -lon))
}

/// What `Floors::prepare_terrain` did. A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerrainPrep {
    /// Tile files the directory holds.
    pub listed: usize,
    /// Of those, tiles read and reduced, and tiles refused (past the tile budget, void, or over the
    /// resident-memory bound).
    pub loaded: u64,
    pub refused: u64,
    /// Names of the tiles the adapted areas reach that the directory lacks.
    pub needed_missing: Vec<String>,
}

/// The most entries read from a terrain directory.
const MAX_TILE_DIR_ENTRIES: usize = 65_536;
/// The widest an adapted area's bounding box may be, in degrees a side, to name tiles it reaches.
const MAX_NEEDED_SPAN: i32 = 20;

/// Adds the one-degree cells a box (south, north, west, east, degrees) touches. A box that is not
/// finite, or wider than [`MAX_NEEDED_SPAN`] degrees a side, adds none and is an error naming why:
/// its tiles cannot be named, and an area that could not be checked is never skipped quietly.
fn add_box_cells(
    out: &mut BTreeSet<(i32, i32)>,
    s: f64,
    n: f64,
    w: f64,
    e: f64,
) -> Result<(), String> {
    if !(s.is_finite() && n.is_finite() && w.is_finite() && e.is_finite()) {
        return Err(format!(
            "its box (south {s}, north {n}, west {w}, east {e}) is not finite"
        ));
    }
    let (a0, a1) = (s.min(n).floor() as i32, s.max(n).floor() as i32);
    let (b0, b1) = (w.min(e).floor() as i32, w.max(e).floor() as i32);
    if a1 - a0 > MAX_NEEDED_SPAN || b1 - b0 > MAX_NEEDED_SPAN {
        return Err(format!(
            "its box (south {s}, north {n}, west {w}, east {e}) is wider than {MAX_NEEDED_SPAN} degrees a side"
        ));
    }
    for la in a0..=a1 {
        for lo in b0..=b1 {
            out.insert((la, lo));
        }
    }
    Ok(())
}

/// Adds the cells the bounding box of a circle touches.
fn add_circle_cells(
    out: &mut BTreeSet<(i32, i32)>,
    lat: f64,
    lon: f64,
    radius_m: f64,
) -> Result<(), String> {
    let dlat = radius_m / METRES_PER_DEG;
    let dlon = dlat / oa_math::cos(lat.to_radians()).max(0.01);
    add_box_cells(out, lat - dlat, lat + dlat, lon - dlon, lon + dlon)
}

/// The cell (south-west corner) of a 3DEP tile file name, the inverse of [`tile_name`]; `None` for
/// any other name.
fn cell_of_tile_name(name: &str) -> Option<(i32, i32)> {
    let rest = name.strip_prefix("USGS_1_n")?.strip_suffix(".tif")?;
    let (lat, lon) = rest.split_once('w')?;
    if lat.len() != 2
        || lon.len() != 3
        || !(lat.bytes().chain(lon.bytes())).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (lat, lon): (i32, i32) = (lat.parse().ok()?, lon.parse().ok()?);
    (lon > 0).then_some((lat - 1, -lon))
}

/// What reading one terrain source gave.
enum TileRead {
    Grid(Grid, [u8; 32]),
    /// A read cap was reached: the tile is not read.
    Budget,
    /// The file declares no nodata and holds an elevation no land has: refused whole.
    Void,
}

/// Reads one terrain source under explicit file, decode and combined working-memory caps.
fn read_tile_bounded(
    path: &Path,
    limits: TerrainServiceLimits,
    retained_bytes: usize,
) -> Result<TileRead, String> {
    // Reserve every remaining cache byte before parsing. The actual accepted geographic
    // extent is checked after decoding, before any coarse-grid insertion; filenames alone
    // cannot establish a trusted grid footprint for the transient-memory calculation.
    let Some(future_retained_bytes) = limits.max_resident_bytes.checked_sub(retained_bytes) else {
        return Ok(TileRead::Budget);
    };
    let fixed_bytes = retained_bytes
        .checked_add(future_retained_bytes)
        .and_then(|n| n.checked_add(limits.max_grid_bytes))
        .and_then(|n| n.checked_add(oa_tiff::MAX_READ_SCRATCH_BYTES));
    let Some(input_budget) =
        fixed_bytes.and_then(|fixed| limits.max_working_bytes.checked_sub(fixed))
    else {
        return Ok(TileRead::Budget);
    };
    let input_limit = usize::try_from(limits.max_file_bytes)
        .unwrap_or(usize::MAX)
        .min(input_budget);
    let file = open_guarded(Sealed::production(), path).map_err(|e| match e {
        OpenFail::Refused(m) | OpenFail::Io(m) => m,
    })?;
    let mut bytes = Vec::new();
    let mut limited = std::io::Read::take(
        file,
        u64::try_from(input_limit)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    );
    std::io::Read::read_to_end(&mut limited, &mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > input_limit {
        return Ok(TileRead::Budget);
    }
    let read_limits = oa_tiff::ReadLimits {
        max_grid_bytes: limits.max_grid_bytes,
        max_working_bytes: limits.max_working_bytes,
        max_retained_bytes: limits.max_resident_bytes,
        retained_bytes,
        future_retained_bytes,
    };
    let hash = sha256(&bytes);
    let grid = match oa_tiff::read_geotiff_bounded(&bytes, read_limits) {
        Ok(grid) => grid,
        Err(oa_tiff::TiffError::ReadBudgetExceeded { .. }) => return Ok(TileRead::Budget),
        Err(oa_tiff::TiffError::ImplausibleElevation { .. }) => return Ok(TileRead::Void),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    Ok(TileRead::Grid(grid, hash))
}

fn retained_budget_fits(limits: TerrainServiceLimits, retained_bytes: usize) -> bool {
    retained_bytes < limits.max_resident_bytes
}

impl Floors {
    pub fn new(
        tile_dir: Option<PathBuf>,
        obstacles: Option<ObstacleIndex>,
        chart: Option<Model>,
    ) -> Floors {
        Floors {
            tile_dir,
            preloaded: false,
            terrain_ready: false,
            coarse: Arc::new(CoarseTerrain::default()),
            loaded: BTreeSet::new(),
            absent: BTreeSet::new(),
            refused: BTreeSet::new(),
            terrain_limits: None,
            terrain_hashes: Vec::new(),
            needed_missing: Vec::new(),
            refused_tiles: Vec::new(),
            refused_extent: None,
            obstacles,
            chart: chart.map(ChartRaster::new),
            areas: Vec::new(),
            area_grid: AreaGrid::empty(),
            airports: Vec::new(),
            airport_reach_deg: 0.0,
            holding: Holding::default(),
            corridors: None,
            cidx: None,
            stats: FloorStats::default(),
        }
    }

    /// Installs explicit startup limits for future lazy terrain reads and per-query work.
    pub(crate) fn set_terrain_limits(&mut self, limits: TerrainServiceLimits) {
        self.terrain_limits = Some(limits);
    }

    /// SHA-256 hashes for the exact terrain bytes actually decoded by this service, in load order.
    pub fn terrain_hashes(&self) -> &[(String, [u8; 32])] {
        &self.terrain_hashes
    }

    /// Lookups over tiles held in memory (a test hands them over); no file is read.
    pub fn with_tiles(
        set: TileSet,
        obstacles: Option<ObstacleIndex>,
        chart: Option<Model>,
    ) -> Floors {
        let mut f = Floors::new(Some(PathBuf::new()), obstacles, chart);
        f.install_tiles(&set);
        f
    }

    /// Hands the lookups tiles held in memory, so no file is read.
    fn install_tiles(&mut self, set: &TileSet) {
        self.preloaded = true;
        let mut coarse = CoarseTerrain::default();
        if let Some(held) = Arc::get_mut(&mut self.coarse) {
            std::mem::swap(held, &mut coarse);
        }
        for g in &set.tiles {
            coarse.add_grid(g);
        }
        self.coarse = Arc::new(coarse);
        self.stats.terrain_grid_bytes = self.coarse.bytes() as u64;
    }

    /// A test swaps the terrain and obstacles of floors built from files for data held in
    /// memory; the chart stays.
    #[cfg(test)]
    pub(crate) fn replace_floor_data_for_test(
        &mut self,
        set: &TileSet,
        obstacles: Option<ObstacleIndex>,
    ) {
        self.install_tiles(set);
        self.obstacles = obstacles;
    }

    /// Areas with their own clearance above terrain; where several hold a point the highest wins.
    /// Gives the lookups the corridors of the net. Where a lookup circle is wholly inside corridors
    /// that all have a surface (approach corridors and runway strips) and no departure corridor
    /// reaches it, an obstacle whose top is not above the highest surface of those corridors at
    /// the obstacle's own position, less the allowance, is left out: the surface stands for it.
    /// Elsewhere every obstacle counts.
    pub fn set_corridors(&mut self, cfg: &MsawConfig) {
        self.corridors = (!cfg.corridors.is_empty()).then(|| Box::new(cfg.clone()));
        self.cidx = if !cfg.corridors.is_empty() {
            oa_msaw::corridor_index_new(cfg).ok()
        } else {
            None
        };
    }

    /// The highest obstacle top for the lookup circle at (`lat`, `lon`) of `radius_m`, for a track
    /// with ground track `track_deg` (whole degrees, -1: none): the approach corridors and runway
    /// strips that count are those the track is aligned with.
    fn obstacle_top(
        &self,
        lat: f64,
        lon: f64,
        radius_m: f64,
        track_deg: i16,
        holding: &mut Holding,
    ) -> i32 {
        holding.held.clear();
        let Some(ix) = self.obstacles.as_ref() else {
            return FLOOR_NONE;
        };
        let (Some(cfg), Some(cidx)) = (self.corridors.as_deref(), self.cidx.as_ref()) else {
            return ix.highest_within(lat, lon, radius_m);
        };
        let (la, lo) = ((lat * 1e7).round() as i32, (lon * 1e7).round() as i32);
        for &k in cidx.near_into(la, lo, radius_m, &mut holding.near) {
            let Some(c) = cfg.corridors.get(usize::from(k)) else {
                continue;
            };
            if c.kind == CK_DEPARTURE {
                if reaches(c, lat, lon, radius_m) {
                    return ix.highest_within(lat, lon, radius_m);
                }
            } else if cidx.hit_for(cfg, k, la, lo, radius_m, track_deg).is_some() {
                holding.held.push(k);
            }
        }
        let holding = &holding.held;
        if holding.is_empty() {
            return ix.highest_within(lat, lon, radius_m);
        }
        // The surface falls toward the threshold: an obstacle at the edge of the circle can be above
        // the surface at the centre by the tangent of the angle times the radius. Only where the
        // allowance covers that over this lookup's whole radius may the surface stand for the
        // obstacles under it; otherwise every obstacle counts.
        let held = |k: &u16| cfg.corridors.get(usize::from(*k));
        let rise_ft = holding
            .iter()
            .filter_map(held)
            .filter(|c| c.kind == CK_APPROACH)
            .map(|c| oa_math::tan(c.path_angle_deg.to_radians()) * radius_m / 0.3048)
            .fold(0.0, f64::max);
        if rise_ft > f64::from(cfg.approach_allowance_ft) {
            return ix.highest_within(lat, lon, radius_m);
        }
        ix.highest_where(lat, lon, radius_m, &|ola, olo, top| {
            let surface = holding
                .iter()
                .filter_map(|&k| {
                    cidx.hit_ft(cfg, k, ola, olo, 0.0)
                        .and_then(|h| h.surface_ft)
                })
                .max();
            surface.is_none_or(|s| top > s)
        })
    }

    /// Sets the clearance areas, refusing each malformed one (see [`Area::is_well_formed`]): it is
    /// left out, counted in `stats.areas_refused` and returned in the count. The lookups only ever
    /// see areas that cannot make `overlaps` panic.
    pub fn set_areas(&mut self, mut areas: Vec<(Area, i32)>) -> u64 {
        let before = areas.len();
        areas.retain(|(a, _)| a.is_well_formed());
        let refused = (before - areas.len()) as u64;
        self.stats.areas_refused = self.stats.areas_refused.saturating_add(refused);
        self.area_grid = AreaGrid::build(&areas);
        self.areas = areas;
        refused
    }

    /// Sets the airport areas, which must be sorted by latitude (the lookup bisects on it), and the
    /// reach the lookup bisects by: the one place `airports` changes after construction.
    pub fn set_airports(&mut self, airports: Vec<AirportArea>) {
        self.airport_reach_deg =
            airports.iter().map(|a| a.radius_m).fold(0.0, f64::max) / METRES_PER_DEG;
        self.airports = airports;
    }

    /// The airport area clearance and ceiling over a lookup circle (the cell's centre and the
    /// radius that covers the point's query circle): the areas that hold the whole circle, so that
    /// a point near an edge errs toward the general clearance; [`FLOOR_NONE`] twice if none.
    fn apt_at(&self, clat: f64, clon: f64, radius_m: f64) -> (i32, i32) {
        const M: f64 = METRES_PER_DEG;
        let mut best: Option<(i32, i32)> = None;
        // The areas are sorted by latitude: only those within the largest radius are looked at.
        let reach = self.airport_reach_deg;
        let from = self.airports.partition_point(|a| a.lat < clat - reach);
        let to = self.airports.partition_point(|a| a.lat <= clat + reach);
        for a in self.airports.get(from..to).unwrap_or(&[]) {
            let (dy, dx) = (
                (a.lat - clat) * M,
                lon_diff_deg(a.lon, clon) * M * oa_math::cos(a.lat.to_radians()),
            );
            if (dx * dx + dy * dy).sqrt() + radius_m <= a.radius_m {
                best = Some(match best {
                    None => (a.clearance_ft, a.ceiling_ft),
                    Some((c0, k0)) => (c0.min(a.clearance_ft), k0.min(a.ceiling_ft)),
                });
            }
        }
        best.unwrap_or((FLOOR_NONE, FLOOR_NONE))
    }

    /// The clearance of the areas over a lookup circle: the highest of those it overlaps at all (an
    /// area that raises the floor errs to the high side); [`FLOOR_NONE`] if none does.
    fn gtm_at(&self, clat: f64, clon: f64, radius_m: f64) -> i32 {
        self.area_grid.highest(&self.areas, clat, clon, radius_m)
    }

    pub fn has_chart(&self) -> bool {
        self.chart.is_some()
    }

    /// Refuses the tile of a cell whole, counted: its cells have no coverage, never a floor.
    fn refuse_void_tile(&mut self, cell: (i32, i32)) {
        self.refuse_cell(cell, "void", false);
        self.stats.tiles_void_refused += 1;
    }

    /// Refuses the tile of a cell, counted and named: its cells are no coverage. `budget` also
    /// counts it as a budget refusal (past the tile or resident-byte budget).
    fn refuse_cell(&mut self, cell: (i32, i32), why: &'static str, budget: bool) {
        self.refused.insert(cell);
        self.stats.tiles_refused += 1;
        if budget {
            self.stats.terrain_budget_refused += 1;
        }
        if let Some(name) = tile_name(cell.0, cell.1) {
            self.refused_tiles.push((name, why));
        }
        self.refused_extent = Some(match self.refused_extent {
            Some((s, n, w, e)) => (s.min(cell.0), n.max(cell.0), w.min(cell.1), e.max(cell.1)),
            None => (cell.0, cell.0, cell.1, cell.1),
        });
    }

    /// The tiles refused at setup, by file name with the reason.
    pub fn refused_tiles(&self) -> &[(String, &'static str)] {
        &self.refused_tiles
    }

    /// True if a tile refused at setup lies under the coarse-cell box (`i0, i1, j0, j1`).
    fn box_reaches_refused(&self, (i0, i1, j0, j1): (i32, i32, i32, i32)) -> bool {
        let Some((s, n, w, e)) = self.refused_extent else {
            return false;
        };
        let per_deg = CELLS_PER_DEG as i32;
        let (la0, la1) = (i0.div_euclid(per_deg), i1.div_euclid(per_deg));
        let (lo0, lo1) = (j0.div_euclid(per_deg), j1.div_euclid(per_deg));
        if la1 < s || la0 > n || lo1 < w || lo0 > e {
            return false;
        }
        self.refused
            .iter()
            .any(|&(la, lo)| la >= la0 && la <= la1 && lo >= lo0 && lo <= lo1)
    }

    /// Reduces the tile of a cell into the coarse grid if that is not done; a cell with no file is
    /// noted (once). A tile that is there and cannot be read is an error, never a missing one.
    /// Setup only: [`Self::prepare_terrain`] is its one caller.
    fn ensure_tile(&mut self, cell: (i32, i32)) -> Result<(), String> {
        if self.preloaded
            || self.loaded.contains(&cell)
            || self.absent.contains(&cell)
            || self.refused.contains(&cell)
        {
            return Ok(());
        }
        let Some(dir) = self.tile_dir.clone() else {
            return Ok(());
        };
        match tile_name(cell.0, cell.1).map(|n| dir.join(n)) {
            Some(p) => {
                let sealed = Sealed::production();
                sealed.check(&p).map_err(|r| r.to_string())?;
                if !p.is_file() {
                    self.absent.insert(cell);
                    self.stats.tiles_absent += 1;
                    return Ok(());
                }
                if self
                    .terrain_limits
                    .is_some_and(|limits| !retained_budget_fits(limits, self.coarse.bytes()))
                {
                    self.refuse_cell(cell, "over the tile budget", true);
                    return Ok(());
                }
                self.stats.tile_reads += 1;
                let t0 = Instant::now();
                let (g, hash) = match self.terrain_limits {
                    Some(limits) => match read_tile_bounded(&p, limits, self.coarse.bytes())? {
                        TileRead::Grid(grid, hash) => (grid, Some(hash)),
                        TileRead::Budget => {
                            self.refuse_cell(cell, "over the tile budget", true);
                            return Ok(());
                        }
                        TileRead::Void => {
                            self.refuse_void_tile(cell);
                            return Ok(());
                        }
                    },
                    None => {
                        let bytes =
                            oa_tiff::read_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                        match oa_tiff::read_geotiff(&bytes) {
                            Ok(grid) => (grid, None),
                            Err(oa_tiff::TiffError::ImplausibleElevation { .. }) => {
                                self.refuse_void_tile(cell);
                                return Ok(());
                            }
                            Err(e) => return Err(format!("{}: {e}", p.display())),
                        }
                    }
                };
                if let Some(limits) = self.terrain_limits {
                    let span_lat = (f64::from(g.height.saturating_sub(1)) * g.dlat).abs();
                    let span_lon = (f64::from(g.width.saturating_sub(1)) * g.dlon).abs();
                    let south = g.lat0 - span_lat;
                    let west = g.lon0;
                    let block_rows = ((g.lat0 * 500.0).floor() as i32)
                        .div_euclid(500)
                        .abs_diff(((south * 500.0).floor() as i32).div_euclid(500))
                        as usize
                        + 1;
                    let block_cols = ((g.lon0 * 500.0).floor() as i32)
                        .div_euclid(500)
                        .abs_diff((((west + span_lon) * 500.0).floor() as i32).div_euclid(500))
                        as usize
                        + 1;
                    let potential_bytes = block_rows
                        .saturating_mul(block_cols)
                        .saturating_mul(500 * 500 * 2);
                    if span_lat > 1.1
                        || span_lon > 1.1
                        || self.coarse.bytes().saturating_add(potential_bytes)
                            > limits.max_resident_bytes
                    {
                        self.refuse_cell(cell, "over the resident-byte budget", true);
                        return Ok(());
                    }
                }
                let t1 = Instant::now();
                Arc::get_mut(&mut self.coarse)
                    .ok_or("the terrain is shared and cannot take another tile")?
                    .add_grid(&g);
                if let Some(hash) = hash {
                    self.terrain_hashes.push((p.display().to_string(), hash));
                    self.terrain_hashes.sort_by(|a, b| a.0.cmp(&b.0));
                }
                self.stats.ns_tile_reduce += t1.elapsed().as_nanos() as u64;
                self.stats.terrain_grid_bytes = self.coarse.bytes() as u64;
                self.stats.ns_tile_read += t0.elapsed().as_nanos() as u64;
                self.loaded.insert(cell);
                self.stats.tiles_loaded += 1;
            }
            None => {
                self.absent.insert(cell);
                self.stats.tiles_absent += 1;
            }
        }
        Ok(())
    }

    /// Reads the tiles of the terrain directory, once, at setup: every tile file it holds, up to the
    /// tile budget (a tile past it is refused and counted as budget-refused). The tiles the adapted
    /// areas reach come first, then the rest, each group in order of cell.
    /// After this no lookup reads a file or decodes a tile; a cell no tile was read for is no
    /// coverage. A tile that is there and cannot be read is an error here. The tiles the adapted
    /// airport and clearance areas reach that the directory lacks are counted in
    /// `stats.tiles_needed_missing` and named by [`Self::needed_tiles_missing`]. A service with no
    /// directory, or with its terrain handed over whole, has nothing to read.
    pub fn prepare_terrain(&mut self) -> Result<TerrainPrep, String> {
        let mut prep = TerrainPrep::default();
        if self.preloaded || self.terrain_ready {
            return Ok(prep);
        }
        let Some(dir) = self.tile_dir.clone() else {
            return Ok(prep);
        };
        let mut listed = BTreeSet::new();
        // The guard's walk skips a sealed entry. It follows a symlinked directory (once) and lists
        // a symlinked file as a file; a tile is read from the directory itself, so a tile name
        // under a subdirectory, or a tile file that is a symlink, is refused by name.
        let walk = oa_sealed::walk_unsealed(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for file in walk.files.iter().take(MAX_TILE_DIR_ENTRIES) {
            let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(cell) = cell_of_tile_name(name) else {
                continue;
            };
            if file.parent() != Some(dir.as_path()) {
                return Err(format!(
                    "{name}: a terrain tile under a subdirectory ({}) is refused; tiles are read from the terrain directory itself",
                    file.display()
                ));
            }
            if file.is_symlink() {
                return Err(format!(
                    "{name}: a terrain tile that is a symbolic link is refused; a tile is a regular file in the terrain directory"
                ));
            }
            listed.insert(cell);
        }
        prep.listed = listed.len();
        let (loaded0, refused0) = (self.stats.tiles_loaded, self.stats.tiles_refused);
        let needed = self.needed_cells().map_err(|e| {
            format!("{e}; the terrain tiles the area reaches cannot be named, so the session does not start")
        })?;
        let first = listed.iter().filter(|cell| needed.contains(*cell));
        let rest = listed.iter().filter(|cell| !needed.contains(*cell));
        for &cell in first.chain(rest) {
            let per_deg = CELLS_PER_DEG as i32;
            let over_budget = self.terrain_limits.is_some_and(|limits| {
                let (i, j) = (cell.0 * per_deg, cell.1 * per_deg);
                self.tile_budget_refuses(limits, (i, i, j, j))
            });
            let is_needed = needed.contains(&cell);
            if over_budget {
                self.refuse_cell(cell, "over the tile budget", true);
            } else if let Err(e) = self.ensure_tile(cell) {
                if is_needed {
                    self.stats.tiles_needed_refused += 1;
                    return Err(format!(
                        "{e}; the adapted areas reach this tile, so the session does not start without it"
                    ));
                }
                self.refuse_cell(cell, "unreadable", false);
                self.stats.tiles_corrupt_refused += 1;
            }
            if is_needed && self.refused.contains(&cell) {
                self.stats.tiles_needed_refused += 1;
                let (name, why) = self.refused_tiles.last().cloned().unwrap_or_default();
                return Err(format!(
                    "{name}: a terrain tile the adapted areas reach was refused ({why}); the session does not start without it"
                ));
            }
        }
        prep.loaded = self.stats.tiles_loaded - loaded0;
        prep.refused = self.stats.tiles_refused - refused0;
        let mut missing = Vec::new();
        for cell in needed {
            if !listed.contains(&cell) {
                if let Some(name) = tile_name(cell.0, cell.1) {
                    missing.push(name);
                }
            }
        }
        self.stats.tiles_needed_missing = missing.len() as u64;
        self.needed_missing = missing.clone();
        prep.needed_missing = missing;
        self.terrain_ready = true;
        Ok(prep)
    }

    /// The lowest and highest terrain, feet, under a box of degrees (south, north, west, east),
    /// from the terrain read at setup. `None` while no terrain is read, and where a cell of the
    /// box has no terrain (see [`CoarseTerrain::span`]).
    pub fn terrain_span(&self, south: f64, north: f64, west: f64, east: f64) -> Option<(i32, i32)> {
        if !self.preloaded && !self.terrain_ready {
            return None;
        }
        self.coarse.span(south, north, west, east)
    }

    /// Names of the tiles the adapted areas reach that the terrain directory did not hold when it
    /// was read.
    pub fn needed_tiles_missing(&self) -> &[String] {
        &self.needed_missing
    }

    /// The one-degree cells (south-west corners) the airport areas and the clearance areas
    /// reach, by their bounding boxes (see [`add_box_cells`]).
    fn needed_cells(&self) -> Result<BTreeSet<(i32, i32)>, String> {
        let mut out = BTreeSet::new();
        for (k, a) in self.airports.iter().enumerate() {
            add_circle_cells(&mut out, a.lat, a.lon, a.radius_m)
                .map_err(|why| format!("airport area {k} ({}, {}): {why}", a.lat, a.lon))?;
        }
        for (k, (area, _)) in self.areas.iter().enumerate() {
            let (kind, reached) = match area {
                Area::Box(s, n, w, e) => ("box", add_box_cells(&mut out, *s, *n, *w, *e)),
                Area::Circle(la, lo, r) => ("circle", add_circle_cells(&mut out, *la, *lo, *r)),
                Area::Polygon(v) => {
                    let (mut s, mut n, mut w, mut e) = (
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                        f64::INFINITY,
                        f64::NEG_INFINITY,
                    );
                    for &(lat, lon) in v {
                        s = s.min(lat);
                        n = n.max(lat);
                        w = w.min(lon);
                        e = e.max(lon);
                    }
                    ("polygon", add_box_cells(&mut out, s, n, w, e))
                }
            };
            reached.map_err(|why| format!("clearance area {k} (a {kind}): {why}"))?;
        }
        Ok(out)
    }

    #[cfg(test)]
    fn terrain_ft(&mut self, lat: f64, lon: f64, radius_m: f64) -> Result<i32, String> {
        self.terrain_timed(lat, lon, radius_m, Instant::now()).0
    }

    /// The terrain lookup, timed from `t0` (the clock read the caller already has); the clock at
    /// its end is handed back for the next stage.
    fn terrain_timed(
        &mut self,
        lat: f64,
        lon: f64,
        radius_m: f64,
        t0: Instant,
    ) -> (Result<i32, String>, Instant) {
        let tile0 = self.stats.ns_tile_read;
        let r = self.terrain_query(lat, lon, radius_m);
        let t1 = Instant::now();
        let spent = t1.duration_since(t0).as_nanos() as u64;
        self.stats.ns_terrain += spent.saturating_sub(self.stats.ns_tile_read - tile0);
        (r, t1)
    }

    /// True if reading the tiles under the coarse-cell box (`i0, i1, j0, j1`) would pass the tile
    /// budget: the tiles loaded so far plus those of the box not yet loaded (a tile refused as void
    /// or unreadable, or that the directory lacks, holds no slot). The box's tiles are
    /// distinct and few (under ten degrees a side), so they are counted as they are visited and
    /// nothing is allocated. The old code stopped counting once the box held more tiles than the
    /// budget; that cannot change the answer (the tiles counted by then are, with those tried,
    /// already more than the budget), so nothing stops here.
    fn tile_budget_refuses(
        &self,
        limits: TerrainServiceLimits,
        (i0, i1, j0, j1): (i32, i32, i32, i32),
    ) -> bool {
        let per_deg = CELLS_PER_DEG as i32;
        let mut new_needed = 0usize;
        for la in i0.div_euclid(per_deg)..=i1.div_euclid(per_deg) {
            for lo in j0.div_euclid(per_deg)..=j1.div_euclid(per_deg) {
                let c = (la, lo);
                if !self.loaded.contains(&c) {
                    new_needed += 1;
                }
            }
        }
        self.loaded.len().saturating_add(new_needed) > limits.max_tiles
    }

    fn terrain_query(&mut self, lat: f64, lon: f64, radius_m: f64) -> Result<i32, String> {
        self.stats.terrain_queries += 1;
        let (i0, i1, j0, j1) = CoarseTerrain::cell_box(lat, lon, radius_m);
        if let Some(limits) = self.terrain_limits {
            let rows = i64::from(i1) - i64::from(i0) + 1;
            let cols = i64::from(j1) - i64::from(j0) + 1;
            let visits = if rows <= 0 || cols <= 0 {
                u64::MAX
            } else {
                (rows as u64).saturating_mul(cols as u64)
            };
            if visits > limits.max_query_cells {
                self.stats.terrain_absent += 1;
                self.stats.terrain_refused += 1;
                self.stats.terrain_budget_refused += 1;
                return Ok(FLOOR_NONE);
            }
        }
        // Tiles come in at setup; a step reads no file. Terrain that was never prepared fails the
        // cycle by name, never reads here and never reads as "no tile".
        if !self.preloaded && !self.terrain_ready {
            return Err("terrain tiles were not read at setup".to_string());
        }
        match self.coarse.lookup(lat, lon, radius_m) {
            Coarse::Peak(ft) => Ok(ft),
            Coarse::Missing => {
                self.stats.terrain_absent += 1;
                // A tile refused at setup is told from a tile the directory never held.
                if self.box_reaches_refused((i0, i1, j0, j1)) {
                    self.stats.terrain_budget_refused += 1;
                } else {
                    self.stats.terrain_missing += 1;
                }
                Ok(FLOOR_NONE)
            }
            Coarse::Nodata => {
                self.stats.terrain_absent += 1;
                self.stats.terrain_nodata += 1;
                Ok(FLOOR_NONE)
            }
            Coarse::TooLarge => {
                self.stats.terrain_absent += 1;
                self.stats.terrain_refused += 1;
                Ok(FLOOR_NONE)
            }
        }
    }

    fn chart_ft(&mut self, lat: f64, lon: f64) -> i32 {
        let Some(r) = &self.chart else {
            return FLOOR_NONE;
        };
        let best = r.at(lat, lon).unwrap_or(FLOOR_NONE);
        self.stats.chart_blocks = r.blocks() as u64;
        if best == FLOOR_NONE {
            self.stats.chart_absent += 1;
        }
        best
    }

    /// Nothing to prepare: every lookup is made at the point itself with its own radius.
    pub fn prepare(&mut self, _points: &[SamplePoint]) -> Result<(), String> {
        Ok(())
    }

    /// The floor sample at a point, looked up at the point itself over its own radius (no cell and no
    /// radius bucket: the circle is exactly the point's). A terrain file that cannot be read is an
    /// error.
    pub fn floor_at(&mut self, p: &SamplePoint) -> Result<FloorSample, String> {
        self.stats.points += 1;
        let (lat, lon) = (f64::from(p.lat_e7) / 1e7, f64::from(p.lon_e7) / 1e7);
        let radius = f64::from(p.radius_m);
        // One clock read between stages: each stage ends where the next begins.
        let t0 = Instant::now();
        let mva_ft = self.chart_ft(lat, lon);
        let t1 = Instant::now();
        self.stats.ns_chart += t1.duration_since(t0).as_nanos() as u64;
        let (terrain_ft, t2) = if self.tile_dir.is_some() {
            let (r, t2) = self.terrain_timed(lat, lon, radius, t1);
            (r?, t2)
        } else {
            (FLOOR_NONE, t1)
        };
        let mut holding = std::mem::take(&mut self.holding);
        let obstacle_ft = self.obstacle_top(lat, lon, radius, p.track_deg, &mut holding);
        self.holding = holding;
        self.stats.ns_obstacle += t2.elapsed().as_nanos() as u64;
        let gtm_clearance_ft = self.gtm_at(lat, lon, radius);
        let (apt_clearance_ft, apt_ceiling_ft) = self.apt_at(lat, lon, radius);
        Ok(FloorSample {
            terrain_ft,
            obstacle_ft,
            obstacle_covered: self
                .obstacles
                .as_ref()
                .is_some_and(|o| o.covers(lat, lon, radius)),
            mva_ft,
            gtm_clearance_ft,
            apt_clearance_ft,
            apt_ceiling_ft,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )]
    use super::*;

    const DOF_HEADER: &str = "  CURRENCY DATE = 09/27/26\r\n\
        LATITUDE     LONGITUDE     OBSTACLE             AGL   AMSL LT ACC MAR FAA          ACTION\r\n\
OAS#      V CO ST CITY             DEG MIN SEC  DEG MIN SEC   TYPE                 HT    HT     H V IND STUDY           JDATE\r\n\
-------------------------------------------------------------------------------------------------------------------------------\r\n";
    const DOF_LINE: &str = "01-001307 O US AL DAUPHIN ISLAND   30 10 45.00N 088 04 39.00W RIG                1 00236 00236 R 5 D M 1990ASO01578OE C 2014138 ";

    /// One obstacle at the given position (latitude `DD MM SS.SSN`, longitude `DDD MM SS.SSW`),
    /// AMSL 236 ft, with the horizontal and vertical accuracy codes given.
    fn dof_with(lat: &str, lon: &str, h: u8, v: u8) -> Dof {
        let mut l = DOF_LINE.to_string();
        l.replace_range(35..47, lat);
        l.replace_range(48..61, lon);
        let mut bytes = l.into_bytes();
        bytes[97] = h;
        bytes[99] = v;
        let mut file = DOF_HEADER.as_bytes().to_vec();
        file.extend_from_slice(&bytes);
        file.extend_from_slice(b"\r\n");
        let d = oa_dof::parse_dof(&file).unwrap();
        assert_eq!(
            (d.lat_e7.len(), d.rejected_total),
            (1, 0),
            "{lat} {lon} {h} {v}"
        );
        assert_eq!((d.h_acc[0], d.v_acc[0], d.amsl_ft[0]), (h, v, 236));
        d
    }

    const LAT: &str = "30 10 45.00N";
    const LON: &str = "088 04 39.00W";

    /// Latitude, longitude of the first obstacle of `d`, degrees.
    fn at(d: &Dof) -> (f64, f64) {
        (f64::from(d.lat_e7[0]) / 1e7, f64::from(d.lon_e7[0]) / 1e7)
    }

    // REQ: OA-DOF-012
    #[test]
    fn the_obstacle_top_adds_the_vertical_accuracy_of_its_code() {
        // AMSL 236 ft plus the DOF README's vertical accuracy: A 3, B 10, C 20, D 50, E 125,
        // F 250, G 500, H 1000 ft; I (unknown) and a blank take the largest, 1000 ft.
        let want = [
            (b'A', 239),
            (b'B', 246),
            (b'C', 256),
            (b'D', 286),
            (b'E', 361),
            (b'F', 486),
            (b'G', 736),
            (b'H', 1236),
            (b'I', 1236),
            (b' ', 1236),
        ];
        for (code, top) in want {
            let d = dof_with(LAT, LON, b'1', code);
            let (lat, lon) = at(&d);
            let ix = obstacle_index(&d);
            assert_eq!(
                ix.highest_within(lat, lon, 1.0),
                top,
                "code {}",
                char::from(code)
            );
        }
    }

    // REQ: OA-DOF-012
    #[test]
    fn the_obstacle_counts_for_a_circle_within_its_horizontal_accuracy_of_its_position() {
        // The README's horizontal accuracy in feet times 0.3048, rounded up to a metre: 1 = 20 ft
        // = 6.096 -> 7 m, 2 = 50 ft = 15.24 -> 16, 3 = 100 ft = 30.48 -> 31, 4 = 250 ft = 76.2 ->
        // 77, 5 = 500 ft = 152.4 -> 153, 6 = 1000 ft = 304.8 -> 305, 7 = 0.5 NM = 926, 8 = 1 NM =
        // 1852; 9 (unknown) and a blank take the largest, 1852. Vertical code A adds 3 ft: 239.
        let want = [
            (b'1', 7.0),
            (b'2', 16.0),
            (b'3', 31.0),
            (b'4', 77.0),
            (b'5', 153.0),
            (b'6', 305.0),
            (b'7', 926.0),
            (b'8', 1852.0),
            (b'9', 1852.0),
            (b' ', 1852.0),
        ];
        for (code, reach) in want {
            let d = dof_with(LAT, LON, code, b'A');
            let (lat, lon) = at(&d);
            let ix = obstacle_index(&d);
            // A circle of radius 0 centred due north of the obstacle by the reach, 0.1 m
            // under it and 0.1 m over it (110,500 m per degree of latitude is the scale used).
            let north = |m: f64| lat + m / M_PER_DEG_LAT_MIN;
            assert_eq!(
                ix.highest_within(north(reach - 0.1), lon, 0.0),
                239,
                "code {} just inside",
                char::from(code)
            );
            assert_eq!(
                ix.highest_within(north(reach + 0.1), lon, 0.0),
                FLOOR_NONE,
                "code {} just outside",
                char::from(code)
            );
            // The circle's own radius adds to the reach, to the metre.
            assert_eq!(ix.highest_within(north(reach + 49.9), lon, 50.0), 239);
            assert_eq!(
                ix.highest_within(north(reach + 50.1), lon, 50.0),
                FLOOR_NONE
            );
            // The same obstacle is found by the other queries within the same reach.
            let hit = ix
                .highest_record_within(north(reach - 0.1), lon, 0.0)
                .unwrap();
            assert_eq!((hit.0, hit.1), (239, 0));
            assert!((hit.2 - (reach - 0.1)).abs() < 1e-6, "{hit:?}");
            assert!(ix
                .highest_record_within(north(reach + 0.1), lon, 0.0)
                .is_none());
            assert_eq!(
                ix.highest_where(north(reach - 0.1), lon, 0.0, &|_, _, _| true),
                239
            );
            assert_eq!(
                ix.highest_where(north(reach + 0.1), lon, 0.0, &|_, _, _| true),
                FLOOR_NONE
            );
        }
    }

    // REQ: OA-DOF-012
    #[test]
    fn an_obstacle_near_a_cell_edge_reaches_the_neighbouring_cell_by_its_footprint() {
        // 30 05 59.64 N is 30.0999 degrees: 0.0001 degree (11.05 m) under the 0.1-degree cell
        // edge at 30.1. Code 3 is 31 m: its footprint, 31 / 110,500 = 0.00028 degree, crosses
        // the edge into the next cell north; its longitude (88.0775 W) is mid-cell, so it is in
        // two cells and no more. A circle of radius 0 at 30.10005 is in the cell north of the
        // obstacle, (30.10005 - 30.0999) * 110,500 = 16.6 m from it: inside the 31 m.
        let d = dof_with("30 05 59.64N", LON, b'3', b'A');
        let ix = obstacle_index(&d);
        assert_eq!(ix.cells.values().map(Vec::len).sum::<usize>(), 2);
        assert!(ix.cells.contains_key(&(300, -881)) && ix.cells.contains_key(&(301, -881)));
        let (_, lon) = at(&d);
        assert_eq!(cell_of(30.10005, OBST_CELL_DEG), 301);
        assert_eq!(ix.highest_within(30.10005, lon, 0.0), 239);
        // Without accuracy the same obstacle is in its own cell only, and that circle misses it.
        let plain = ObstacleIndex::from_points(std::iter::once((d.lat_e7[0], d.lon_e7[0], 239)));
        assert_eq!(plain.cells.values().map(Vec::len).sum::<usize>(), 1);
        assert_eq!(plain.highest_within(30.10005, lon, 0.0), FLOOR_NONE);
        // A small accuracy that stays inside the cell lists the obstacle once: 7 m (code 1) from
        // 30.0999 reaches 30.09996, under the edge.
        let d = dof_with("30 05 59.64N", LON, b'1', b'A');
        assert_eq!(
            obstacle_index(&d)
                .cells
                .values()
                .map(Vec::len)
                .sum::<usize>(),
            1
        );
        // The longitude edge: 88 00 00.36 W is -88.0001, 0.0001 degree (9.6 m at this latitude)
        // from the edge at -88.0, in cell -881; code 3 (31 m) reaches 0.00032 degree east, into
        // cell -880, where a circle at -87.99995 is 14.3 m away (0.00015 * 110,500 * cos 30.18).
        let d = dof_with(LAT, "088 00 00.36W", b'3', b'A');
        let ix = obstacle_index(&d);
        assert_eq!(ix.cells.values().map(Vec::len).sum::<usize>(), 2);
        assert!(ix.cells.contains_key(&(301, -881)) && ix.cells.contains_key(&(301, -880)));
        let (lat, _) = at(&d);
        assert_eq!(cell_of(-87.99995, OBST_CELL_DEG), -880);
        assert_eq!(ix.highest_within(lat, -87.99995, 0.0), 239);
        // 0.0005 degree east is 47.8 m: beyond the 31 m.
        assert_eq!(ix.highest_within(lat, -87.9996, 0.0), FLOOR_NONE);
    }

    // REQ: OA-DOF-012
    #[test]
    fn merged_files_keep_each_obstacles_accuracy_and_record() {
        let a = obstacle_index(&dof_with(LAT, LON, b'3', b'A'));
        let d = dof_with("30 20 00.00N", LON, b'8', b'H');
        let b = obstacle_index(&d);
        let mut all = a;
        all.merge(b);
        assert_eq!(all.count, 2);
        let (lat, lon) = at(&d);
        // The second file's obstacle: 236 + 1000 ft, found 1800 m north of itself (1852 m reach),
        // and it is record 1 after the merge.
        let q = lat + 1800.0 / M_PER_DEG_LAT_MIN;
        let hit = all.highest_record_within(q, lon, 0.0).unwrap();
        assert_eq!((hit.0, hit.1), (1236, 1));
        assert_eq!(
            all.highest_within(lat + 1900.0 / M_PER_DEG_LAT_MIN, lon, 0.0),
            FLOOR_NONE
        );
    }

    /// A GeoTIFF of 32-bit floats, one strip, little endian, sample (0, 0) centred on
    /// (`lat0`, `lon0`) with `step` degrees between samples, `PixelIsArea`, NAD83.
    fn geotiff(
        w: u32,
        h: u32,
        data: &[f32],
        lat0: f64,
        lon0: f64,
        step: f64,
        nodata: Option<&str>,
    ) -> Vec<u8> {
        let mut out = vec![b'I', b'I', 42, 0, 0, 0, 0, 0];
        let strip_at = out.len() as u32;
        for v in data {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let strip_len = out.len() as u32 - strip_at;
        let short = |t: u16, v: &[u16]| {
            (
                t,
                3u16,
                v.len() as u32,
                v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(),
            )
        };
        let long = |t: u16, v: u32| (t, 4u16, 1u32, v.to_le_bytes().to_vec());
        let dbl = |t: u16, v: &[f64]| {
            (
                t,
                12u16,
                v.len() as u32,
                v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(),
            )
        };
        let mut ents = vec![
            long(256, w),
            long(257, h),
            short(258, &[32]),
            short(259, &[1]),
            short(262, &[1]),
            long(273, strip_at),
            short(277, &[1]),
            long(278, h),
            long(279, strip_len),
            short(339, &[3]),
            dbl(33550, &[step, step, 0.0]),
            // Raster (0, 0) is the outer corner of the first pixel.
            dbl(
                33922,
                &[0.0, 0.0, 0.0, lon0 - step / 2.0, lat0 + step / 2.0, 0.0],
            ),
            short(
                34735,
                &[1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4269],
            ),
        ];
        if let Some(text) = nodata {
            let mut b = text.as_bytes().to_vec();
            b.push(0);
            ents.push((42113, 2, b.len() as u32, b));
        }
        let mut entries = Vec::new();
        for (tag, typ, count, payload) in ents {
            let mut value = [0u8; 4];
            if payload.len() <= 4 {
                value[..payload.len()].copy_from_slice(&payload);
            } else {
                if out.len() % 2 == 1 {
                    out.push(0);
                }
                value = (out.len() as u32).to_le_bytes();
                out.extend_from_slice(&payload);
            }
            entries.push((tag, typ, count, value));
        }
        if out.len() % 2 == 1 {
            out.push(0);
        }
        let ifd = out.len() as u32;
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, typ, count, value) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&typ.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value);
        }
        out.extend_from_slice(&[0, 0, 0, 0]);
        out[4..8].copy_from_slice(&ifd.to_le_bytes());
        out
    }

    /// A directory holding the one tile of the 1-degree cell 30 to 31 N, 89 to 88 W, a 41 by 41
    /// patch of 100 m terrain about (30.5, -88.5) with `sentinel` in one corner sample.
    fn tile_dir(name: &str, sentinel: f32, nodata: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-floors-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = vec![100.0f32; 41 * 41];
        data[0] = sentinel;
        // Sample (0, 0) is the north-west corner: 30.52 N, -88.52 W.
        let bytes = geotiff(41, 41, &data, 30.52, -88.52, 0.001, nodata);
        std::fs::write(dir.join("USGS_1_n31w089.tif"), bytes).unwrap();
        dir
    }

    fn limits() -> TerrainServiceLimits {
        TerrainServiceLimits {
            max_tiles: 64,
            max_file_bytes: 128 * 1024 * 1024,
            max_grid_bytes: 128 * 1024 * 1024,
            max_working_bytes: 640 * 1024 * 1024,
            max_resident_bytes: 128 * 1024 * 1024,
            max_query_cells: 250_000,
        }
    }

    // REQ: OA-TIFF-096
    #[test]
    fn a_tile_with_a_void_sentinel_and_no_declared_nodata_is_refused_whole_and_counted() {
        // 100 m = 328.08 ft, rounded up to 329. The query circle (50 m at 30.5, -88.5) is far from
        // the corner sample that holds the sentinel, yet the whole tile is refused.
        for bounded in [false, true] {
            for sentinel in [-9999.0f32, -32768.0] {
                let dir = tile_dir("void", sentinel, None);
                let mut f = Floors::new(Some(dir.clone()), None, None);
                if bounded {
                    f.set_terrain_limits(limits());
                }
                f.prepare_terrain().unwrap();
                assert_eq!(f.terrain_ft(30.5, -88.5, 50.0).unwrap(), FLOOR_NONE);
                assert_eq!(f.stats.tiles_void_refused, 1, "{bounded} {sentinel}");
                assert_eq!(f.stats.tiles_refused, 1);
                assert_eq!(f.stats.tiles_loaded, 0);
                assert_eq!(f.stats.terrain_absent, 1);
                // A lookup on a refused tile is told from one on a tile the directory lacks.
                assert_eq!(f.stats.terrain_missing, 0);
                assert_eq!(f.stats.terrain_budget_refused, 1);
                // Asked again, the tile is not read again and is still no coverage.
                assert_eq!(f.terrain_ft(30.5, -88.5, 50.0).unwrap(), FLOOR_NONE);
                assert_eq!((f.stats.tiles_void_refused, f.stats.tiles_refused), (1, 1));
                assert_eq!(f.stats.terrain_absent, 2);
                assert!(f.terrain_hashes().is_empty());
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    // REQ: OA-TIFF-096
    #[test]
    fn a_declared_nodata_tile_and_a_plausible_tile_still_load() {
        for bounded in [false, true] {
            // The sentinel is declared nodata: the tile loads, the corner sample is nodata, and
            // the circle that does not touch it reads 329 ft.
            let dir = tile_dir("declared", -9999.0, Some("-9999"));
            let mut f = Floors::new(Some(dir.clone()), None, None);
            if bounded {
                f.set_terrain_limits(limits());
            }
            f.prepare_terrain().unwrap();
            assert_eq!(f.terrain_ft(30.5, -88.5, 50.0).unwrap(), 329);
            assert_eq!((f.stats.tiles_loaded, f.stats.tiles_void_refused), (1, 0));
            std::fs::remove_dir_all(dir).unwrap();
            // No declared nodata and every sample plausible (the corner at -457.2 m, the limit):
            // loads.
            let dir = tile_dir("plausible", -457.2, None);
            let mut f = Floors::new(Some(dir.clone()), None, None);
            if bounded {
                f.set_terrain_limits(limits());
            }
            f.prepare_terrain().unwrap();
            assert_eq!(f.terrain_ft(30.5, -88.5, 50.0).unwrap(), 329);
            assert_eq!((f.stats.tiles_loaded, f.stats.tiles_refused), (1, 0));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn copy_tile(dir: &Path, name: &str) {
        let bytes = std::fs::read(dir.join("USGS_1_n31w089.tif")).unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
    }

    fn at_point() -> SamplePoint {
        SamplePoint {
            lat_e7: 305_000_000,
            lon_e7: -885_000_000,
            radius_m: 50.0,
            track_deg: -1,
        }
    }

    // Mutation killed: a lookup that reads a file or decodes a tile. The reads are counted at
    // setup and must not move over any number of lookups, in the tile, beside it and far away.
    // REQ: OA-REG-099
    #[test]
    fn a_step_reads_no_tile_after_setup() {
        let dir = tile_dir("noread", 100.0, None);
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.set_terrain_limits(limits());
        assert_eq!((f.stats.tile_reads, f.stats.tiles_loaded), (0, 0));
        let prep = f.prepare_terrain().unwrap();
        assert_eq!((prep.listed, prep.loaded, prep.refused), (1, 1, 0));
        assert_eq!((f.stats.tile_reads, f.stats.tiles_loaded), (1, 1));
        assert_eq!(f.terrain_hashes().len(), 1);
        let setup = (
            f.stats.tile_reads,
            f.stats.tiles_loaded,
            f.stats.ns_tile_read,
        );
        // Lookups inside the tile, across its edge and in tiles that exist as files nowhere.
        // A tile file appearing in the directory after setup is not read either.
        copy_tile(&dir, "USGS_1_n31w088.tif");
        for (lat, lon) in [
            (30.5, -88.5),
            (30.9999, -88.9999),
            (30.5, -87.9999),
            (31.5, -88.5),
            (45.0, -100.0),
            (0.0, 0.0),
        ] {
            for radius in [1.0, 50.0, 5_000.0] {
                f.terrain_ft(lat, lon, radius).unwrap();
            }
        }
        f.floor_at(&at_point()).unwrap();
        assert_eq!(
            (
                f.stats.tile_reads,
                f.stats.tiles_loaded,
                f.stats.ns_tile_read
            ),
            setup
        );
        assert_eq!(f.terrain_ft(30.5, -88.5, 50.0).unwrap(), 329);
        assert_eq!(f.terrain_ft(30.5, -87.5, 50.0).unwrap(), FLOOR_NONE);
        assert_eq!(f.stats.tile_reads, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Mutation killed: reading a tile in a lookup when setup did not.
    // REQ: OA-REG-099
    #[test]
    fn terrain_that_was_not_read_at_setup_fails_the_lookup_and_reads_nothing() {
        let dir = tile_dir("unprepared", 100.0, None);
        let mut f = Floors::new(Some(dir.clone()), None, None);
        let refused = "terrain tiles were not read at setup".to_string();
        assert_eq!(f.terrain_ft(30.5, -88.5, 50.0), Err(refused.clone()));
        assert_eq!(f.floor_at(&at_point()).err(), Some(refused));
        assert_eq!((f.stats.tile_reads, f.stats.tiles_loaded), (0, 0));
        f.prepare_terrain().unwrap();
        assert_eq!(f.terrain_ft(30.5, -88.5, 50.0).unwrap(), 329);
        // Preparing again reads nothing more.
        assert_eq!(f.prepare_terrain().unwrap(), TerrainPrep::default());
        assert_eq!(f.stats.tile_reads, 1);
        // No directory: no terrain lookup, no read, and nothing to prepare.
        let mut none = Floors::new(None, None, None);
        assert_eq!(none.prepare_terrain().unwrap(), TerrainPrep::default());
        assert_eq!(none.floor_at(&at_point()).unwrap().terrain_ft, FLOOR_NONE);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Mutation killed: a tile budget off by one, or taken in another order than cell order.
    // REQ: OA-REG-099
    #[test]
    fn the_tile_budget_is_met_at_setup_in_order_of_cell_with_the_rest_refused_and_counted() {
        let dir = tile_dir("budget", 100.0, None);
        copy_tile(&dir, "USGS_1_n31w090.tif");
        copy_tile(&dir, "USGS_1_n31w088.tif");
        for (max_tiles, loaded, refused) in [(3usize, 3u64, 0u64), (2, 2, 1), (1, 1, 2), (0, 0, 3)]
        {
            let mut f = Floors::new(Some(dir.clone()), None, None);
            f.set_terrain_limits(TerrainServiceLimits {
                max_tiles,
                ..limits()
            });
            let prep = f.prepare_terrain().unwrap();
            assert_eq!(
                (prep.listed, prep.loaded, prep.refused),
                (3, loaded, refused),
                "{max_tiles}"
            );
            assert_eq!(f.stats.terrain_budget_refused, refused);
            assert_eq!(f.stats.tiles_refused, refused);
            // Cells are taken west to east: w090, w089, w088 (no area names one first).
            let held: Vec<bool> = [-90, -89, -88]
                .iter()
                .map(|&lon| f.loaded.contains(&(30, lon)))
                .collect();
            let expect = [loaded >= 1, loaded >= 2, loaded >= 3];
            assert_eq!(held, expect, "{max_tiles}");
            let cut: Vec<bool> = [-90, -89, -88]
                .iter()
                .map(|&lon| f.refused.contains(&(30, lon)))
                .collect();
            assert_eq!(cut, expect.map(|h| !h), "{max_tiles}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Mutation killed: the tiles the adapted areas need taken after the rest, or not taken first.
    // REQ: OA-REG-099
    #[test]
    fn the_tiles_the_adapted_areas_reach_are_read_before_the_rest_under_the_budget() {
        let dir = tile_dir("priority", 100.0, None);
        copy_tile(&dir, "USGS_1_n31w090.tif");
        copy_tile(&dir, "USGS_1_n31w088.tif");
        for (max_tiles, expect) in [
            (3usize, [true, true, true]),
            (2, [true, false, true]),
            (1, [false, false, true]),
        ] {
            let mut f = Floors::new(Some(dir.clone()), None, None);
            f.set_terrain_limits(TerrainServiceLimits {
                max_tiles,
                ..limits()
            });
            // An airport area in cell (30, -88): its tile is taken first, then w090, w089.
            f.set_airports(vec![AirportArea {
                lat: 30.5,
                lon: -87.5,
                radius_m: 5_000.0,
                ceiling_ft: 3_000,
                clearance_ft: 200,
            }]);
            f.prepare_terrain().unwrap();
            let held: Vec<bool> = [-90, -89, -88]
                .iter()
                .map(|&lon| f.loaded.contains(&(30, lon)))
                .collect();
            assert_eq!(held, expect, "{max_tiles}");
        }
        // No room for even the needed tile: the start is refused, naming it.
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.set_terrain_limits(TerrainServiceLimits {
            max_tiles: 0,
            ..limits()
        });
        f.set_airports(vec![AirportArea {
            lat: 30.5,
            lon: -87.5,
            radius_m: 5_000.0,
            ceiling_ft: 3_000,
            clearance_ft: 200,
        }]);
        let err = f.prepare_terrain().unwrap_err();
        assert!(err.starts_with("USGS_1_n31w088.tif: "), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A directory of `n` tiles in the cells of latitude 30, longitude -89 and -1 westward.
    fn n_tile_dir(name: &str, n: usize) -> PathBuf {
        let dir = tile_dir(name, 100.0, None);
        for w in 1..n {
            copy_tile(&dir, &format!("USGS_1_n31w{w:03}.tif"));
        }
        dir
    }

    // Mutation killed: a budget off by one at the real default (64), a refusal not named or not
    // counted, or a lookup on a refused tile counted as a tile the directory lacks.
    // REQ: OA-REG-099
    #[test]
    fn a_tile_outside_every_area_past_the_default_budget_is_refused_named_and_counted() {
        for (n, loaded, refused) in [(63usize, 63u64, 0u64), (64, 64, 0), (65, 64, 1)] {
            let dir = n_tile_dir("n-tiles", n);
            let mut f = Floors::new(Some(dir.clone()), None, None);
            f.set_terrain_limits(limits());
            assert_eq!(limits().max_tiles, 64);
            let prep = f.prepare_terrain().unwrap();
            assert_eq!(
                (prep.listed, prep.loaded, prep.refused),
                (n, loaded, refused)
            );
            assert_eq!(f.stats.tiles_needed_refused, 0);
            assert_eq!(f.stats.terrain_budget_refused, refused);
            // Cells are taken in order; the last of them, longitude -1, is the one past 64.
            let names: Vec<&str> = f.refused_tiles().iter().map(|(n, _)| n.as_str()).collect();
            if refused == 0 {
                assert!(names.is_empty());
            } else {
                assert_eq!(names, ["USGS_1_n31w001.tif"]);
                assert_eq!(f.refused_tiles()[0].1, "over the tile budget");
            }
            // A lookup in the refused tile's cell is a refusal, never a tile the directory lacks.
            assert_eq!(f.terrain_ft(30.5, -0.5, 50.0).unwrap(), FLOOR_NONE);
            assert_eq!(
                f.stats.terrain_budget_refused,
                refused + u64::from(refused > 0)
            );
            assert_eq!(f.stats.terrain_missing, u64::from(refused == 0));
            // A lookup on a cell no tile was ever in is missing, whatever was refused.
            assert_eq!(f.terrain_ft(10.5, -60.5, 50.0).unwrap(), FLOOR_NONE);
            assert_eq!(f.stats.terrain_missing, u64::from(refused == 0) + 1);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Floors with one box over the 65 cells of latitude 30 to 34 and longitude -101 to -89, and a
    /// directory holding a tile in each (the first is the tile `tile_dir` writes).
    fn sixty_five_needed(name: &str, tiles: usize) -> (Floors, PathBuf) {
        let dir = tile_dir(name, 100.0, None);
        let mut cells = Vec::new();
        for la in 30..=34 {
            for lo in -101..=-89 {
                cells.push((la, lo));
            }
        }
        for &(la, lo) in cells.iter().take(tiles) {
            let n = tile_name(la, lo).unwrap();
            if n != "USGS_1_n31w089.tif" {
                copy_tile(&dir, &n);
            }
        }
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.set_terrain_limits(limits());
        f.set_areas(vec![(Area::Box(30.2, 34.8, -100.8, -88.2), 500)]);
        (f, dir)
    }

    // Mutation killed: a needed tile lost to the budget without the start refused, or one not named.
    // REQ: OA-REG-099
    #[test]
    fn a_needed_tile_past_the_default_budget_refuses_the_start_by_name() {
        // 64 needed tiles fit; the 65th, in order of cell the last, does not.
        let (mut f, dir) = sixty_five_needed("needed65", 65);
        assert_eq!(f.needed_cells().unwrap().len(), 65);
        let err = f.prepare_terrain().unwrap_err();
        assert!(err.starts_with("USGS_1_n35w089.tif: "), "{err}");
        assert!(err.contains("over the tile budget"), "{err}");
        assert!(
            err.contains("the session does not start without it"),
            "{err}"
        );
        assert_eq!(
            (f.stats.tiles_loaded, f.stats.tiles_needed_refused),
            (64, 1)
        );
        std::fs::remove_dir_all(dir).unwrap();
        // 64 of them in the directory (the 65th absent): the start goes ahead, the absence named.
        let (mut f, dir) = sixty_five_needed("needed64", 64);
        let prep = f.prepare_terrain().unwrap();
        assert_eq!(
            (prep.loaded, prep.refused, f.stats.tiles_needed_refused),
            (64, 0, 0)
        );
        assert_eq!(f.needed_tiles_missing(), ["USGS_1_n35w089.tif"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Mutation killed: a void or corrupt refused tile holding a slot of the budget, so that a good
    // tile after it is refused. The corrupt tile sorts first (cell 29, -90), then 64 good tiles.
    // REQ: OA-REG-099
    #[test]
    fn only_tiles_that_loaded_count_toward_the_tile_budget() {
        for (good, loaded, refused) in [(63usize, 63u64, 1u64), (64, 64, 1), (65, 64, 2)] {
            let dir = tile_dir("budget-loaded", 100.0, None);
            std::fs::write(dir.join("USGS_1_n30w090.tif"), b"not a tiff").unwrap();
            for k in 0..good - 1 {
                copy_tile(&dir, &format!("USGS_1_n31w{:03}.tif", 90 + k));
            }
            let mut f = Floors::new(Some(dir.clone()), None, None);
            f.set_terrain_limits(limits());
            let prep = f.prepare_terrain().unwrap();
            assert_eq!(prep.listed, good + 1, "{good}");
            assert_eq!((prep.loaded, prep.refused), (loaded, refused), "{good}");
            assert_eq!(f.stats.tiles_corrupt_refused, 1, "{good}");
            assert_eq!(f.stats.terrain_budget_refused, refused - 1, "{good}");
            let names: Vec<&str> = f.refused_tiles().iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names[0], "USGS_1_n30w090.tif", "{good}");
            assert_eq!(f.refused_tiles()[0].1, "unreadable", "{good}");
            if good == 65 {
                assert_eq!(names[1], "USGS_1_n31w089.tif");
                assert_eq!(f.refused_tiles()[1].1, "over the tile budget");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    // Mutation killed: a needed tile that is void or corrupt let through, or an unneeded one that
    // fails the start.
    // REQ: OA-REG-099
    #[test]
    fn a_void_or_corrupt_tile_fails_the_start_only_if_an_area_reaches_it() {
        let area = vec![(Area::Box(30.2, 30.8, -88.9, -88.1), 500)];
        // Void and needed: the start is refused by name.
        let dir = tile_dir("void-needed", -9999.0, None);
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.set_areas(area.clone());
        let err = f.prepare_terrain().unwrap_err();
        assert!(err.starts_with("USGS_1_n31w089.tif: "), "{err}");
        assert!(err.contains("(void)"), "{err}");
        assert_eq!(f.stats.tiles_needed_refused, 1);
        std::fs::remove_dir_all(dir).unwrap();
        // Corrupt and needed: refused by name.
        let dir = tile_dir("corrupt-needed", 100.0, None);
        std::fs::write(dir.join("USGS_1_n31w089.tif"), b"not a tiff").unwrap();
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.set_areas(area.clone());
        let err = f.prepare_terrain().unwrap_err();
        assert!(err.contains("USGS_1_n31w089.tif"), "{err}");
        assert!(
            err.contains("the session does not start without it"),
            "{err}"
        );
        assert_eq!(f.stats.tiles_needed_refused, 1);
        std::fs::remove_dir_all(dir).unwrap();
        // Void, corrupt and not needed: the start goes ahead, each named and counted.
        let dir = tile_dir("void-unneeded", -9999.0, None);
        std::fs::write(dir.join("USGS_1_n41w088.tif"), b"not a tiff").unwrap();
        let mut f = Floors::new(Some(dir.clone()), None, None);
        let prep = f.prepare_terrain().unwrap();
        assert_eq!((prep.listed, prep.loaded, prep.refused), (2, 0, 2));
        assert_eq!(
            f.refused_tiles(),
            [
                ("USGS_1_n31w089.tif".to_string(), "void"),
                ("USGS_1_n41w088.tif".to_string(), "unreadable")
            ]
        );
        assert_eq!(
            (
                f.stats.tiles_refused,
                f.stats.tiles_void_refused,
                f.stats.tiles_corrupt_refused,
                f.stats.tiles_needed_refused
            ),
            (2, 1, 1, 0)
        );
        // And with no area at all, the corrupt tile over the budget is the same.
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Mutation killed: a tile in a subdirectory or a symbolic link read as if it were in the
    // directory.
    // REQ: OA-REG-099
    #[test]
    fn a_tile_under_a_subdirectory_or_that_is_a_symbolic_link_is_refused_by_name() {
        let dir = tile_dir("sub", 100.0, None);
        std::fs::create_dir_all(dir.join("more")).unwrap();
        std::fs::copy(
            dir.join("USGS_1_n31w089.tif"),
            dir.join("more/USGS_1_n31w090.tif"),
        )
        .unwrap();
        let mut f = Floors::new(Some(dir.clone()), None, None);
        let err = f.prepare_terrain().unwrap_err();
        assert!(err.starts_with("USGS_1_n31w090.tif: "), "{err}");
        assert!(err.contains("under a subdirectory"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
        let dir = tile_dir("link", 100.0, None);
        std::os::unix::fs::symlink(
            dir.join("USGS_1_n31w089.tif"),
            dir.join("USGS_1_n31w091.tif"),
        )
        .unwrap();
        let mut f = Floors::new(Some(dir.clone()), None, None);
        let err = f.prepare_terrain().unwrap_err();
        assert!(err.starts_with("USGS_1_n31w091.tif: "), "{err}");
        assert!(err.contains("symbolic link"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
        // A file that only looks like a tile (another name) and a plain tile are no trouble.
        let dir = tile_dir("plain", 100.0, None);
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let mut f = Floors::new(Some(dir.clone()), None, None);
        assert_eq!(f.prepare_terrain().unwrap().loaded, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // REQ: OA-REG-099
    #[test]
    fn the_tiles_the_adapted_areas_reach_and_the_directory_lacks_are_named_at_setup() {
        let dir = tile_dir("needed", 100.0, None);
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.set_areas(vec![
            // Inside the one tile held.
            (Area::Box(30.2, 30.8, -88.9, -88.1), 500),
            // Another tile.
            (Area::Box(40.5, 40.6, -80.5, -80.4), 500),
            // A circle on a corner of four cells, a polygon over two cells.
            (Area::Circle(45.0, -100.0, 1_000.0), 500),
            (
                Area::Polygon(vec![(10.2, -70.5), (10.3, -69.5), (10.4, -70.2)]),
                500,
            ),
        ]);
        f.set_airports(vec![AirportArea {
            lat: 30.5,
            lon: -88.5,
            radius_m: 5_000.0,
            ceiling_ft: 3_000,
            clearance_ft: 200,
        }]);
        let prep = f.prepare_terrain().unwrap();
        let names: Vec<&str> = prep.needed_missing.iter().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "USGS_1_n11w071",
                "USGS_1_n11w070",
                "USGS_1_n41w081",
                "USGS_1_n45w101",
                "USGS_1_n45w100",
                "USGS_1_n46w101",
                "USGS_1_n46w100",
            ]
            .map(|n| format!("{n}.tif"))
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
        );
        assert_eq!(f.stats.tiles_needed_missing, 7);
        assert_eq!(f.needed_tiles_missing(), prep.needed_missing.as_slice());
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Mutation killed: a box at the span limit refused, one past it accepted, or a non-finite box
    // or circle skipped without an error.
    // REQ: OA-REG-099
    #[test]
    fn the_cells_a_box_names_stop_at_the_span_limit_and_a_circle_takes_its_bounding_box() {
        let span = f64::from(MAX_NEEDED_SPAN);
        let mut cells = BTreeSet::new();
        assert!(add_box_cells(&mut cells, 10.5, 10.5 + span, -80.5, -80.5).is_ok());
        assert_eq!(cells.len(), MAX_NEEDED_SPAN as usize + 1);
        let mut wide = BTreeSet::new();
        assert!(add_box_cells(&mut wide, 10.5, 10.5, -80.5, -80.5 + span).is_ok());
        assert_eq!(wide.len(), MAX_NEEDED_SPAN as usize + 1);
        let mut over = BTreeSet::new();
        let e = add_box_cells(&mut over, 10.5, 11.5 + span, -80.5, -80.5).unwrap_err();
        assert!(e.contains("wider than 20 degrees a side"), "{e}");
        let e = add_box_cells(&mut over, 10.5, 10.5, -80.5, -80.5 + span + 1.0).unwrap_err();
        assert!(e.contains("wider than 20 degrees a side"), "{e}");
        let e = add_box_cells(&mut over, f64::NAN, 10.5, -80.5, -80.5).unwrap_err();
        assert!(e.contains("not finite"), "{e}");
        assert!(add_box_cells(&mut over, 10.5, f64::INFINITY, -80.5, -80.5).is_err());
        assert!(add_box_cells(&mut over, 10.5, 10.5, f64::NAN, -80.5).is_err());
        assert!(add_box_cells(&mut over, 10.5, 10.5, -80.5, f64::NEG_INFINITY).is_err());
        assert!(add_circle_cells(&mut over, 45.0, -100.0, f64::NAN).is_err());
        assert!(add_circle_cells(&mut over, f64::NAN, -100.0, 1_000.0).is_err());
        assert!(over.is_empty());
        // Swapped bounds name the same cells.
        let mut swapped = BTreeSet::new();
        assert!(add_box_cells(&mut swapped, 12.5, 10.5, -78.5, -80.5).is_ok());
        assert_eq!(swapped.len(), 3 * 3);
        let mut circle = BTreeSet::new();
        assert!(add_circle_cells(&mut circle, 45.0, -100.0, 1_000.0).is_ok());
        assert_eq!(circle.len(), 4);
        let mut inside = BTreeSet::new();
        assert!(add_circle_cells(&mut inside, 45.5, -100.5, 1_000.0).is_ok());
        assert_eq!(inside.len(), 1);
    }

    // Mutation killed: an area whose tiles cannot be named skipped, so the start goes on without it.
    // REQ: OA-REG-099
    #[test]
    fn an_area_too_wide_or_not_finite_refuses_the_start_and_names_the_area() {
        let dir = std::env::temp_dir().join(format!("oa-floors-span-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let airport = |lat: f64, radius_m: f64| AirportArea {
            lat,
            lon: -80.5,
            radius_m,
            ceiling_ft: 3_000,
            clearance_ft: 500,
        };
        // A malformed area never reaches here: `set_areas` refuses it and counts it.
        let cases: [(Option<Area>, Option<AirportArea>, bool, &str); 7] = [
            (Some(Area::Box(10.5, 30.5, -80.5, -80.5)), None, true, ""),
            (
                Some(Area::Box(10.5, 31.5, -80.5, -80.5)),
                None,
                false,
                "clearance area 0 (a box)",
            ),
            (
                Some(Area::Polygon(vec![
                    (10.5, -80.5),
                    (31.5, -80.5),
                    (10.5, -79.5),
                ])),
                None,
                false,
                "clearance area 0 (a polygon)",
            ),
            (None, Some(airport(45.0, 1_000.0)), true, ""),
            (
                None,
                Some(airport(45.0, 2_500_000.0)),
                false,
                "airport area 0 (45, -80.5)",
            ),
            (None, Some(airport(f64::NAN, 1_000.0)), false, "not finite"),
            (None, Some(airport(45.0, f64::NAN)), false, "airport area 0"),
        ];
        for (area, airport, ok, named) in cases {
            let mut f = Floors::new(Some(dir.clone()), None, None);
            f.set_terrain_limits(limits());
            if let Some(area) = area {
                assert_eq!(f.set_areas(vec![(area, 500)]), 0);
            }
            if let Some(airport) = airport {
                f.set_airports(vec![airport]);
            }
            let r = f.prepare_terrain();
            assert_eq!(r.is_ok(), ok, "{named}: {r:?}");
            if let Err(e) = r {
                assert!(e.contains(named), "{e}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // REQ: OA-REG-099
    #[test]
    fn a_tile_file_name_is_read_back_to_its_cell_and_nothing_else_is_a_tile() {
        for (lat, lon) in [(30, -89), (0, -1), (46, -100), (-1, -179), (89, -10)] {
            let name = tile_name(lat, lon).unwrap();
            assert_eq!(cell_of_tile_name(&name), Some((lat, lon)), "{name}");
        }
        assert_eq!(cell_of_tile_name("USGS_1_n31w089.tif"), Some((30, -89)));
        for bad in [
            "USGS_1_n31w89.tif",
            "USGS_1_n3w089.tif",
            "USGS_1_n31w0890.tif",
            "USGS_1_n31w089.tiff",
            "USGS_1_n31w089.tif.part",
            "USGS_1_n31e089.tif",
            "USGS_1_n31w000.tif",
            "USGS_1_n3aw089.tif",
            "USGS_1_n31w08x.tif",
            "usgs_1_n31w089.tif",
            "USGS_13_n31w089.tif",
            "",
        ] {
            assert_eq!(cell_of_tile_name(bad), None, "{bad}");
        }
    }

    /// `covers` as it was: the five points looked up one after the other.
    fn covers_old(ix: &ObstacleIndex, lat: f64, lon: f64, radius_m: f64) -> bool {
        let Some(cells) = &ix.coverage else {
            return true;
        };
        let cos = lat.to_radians().cos().max(0.01);
        let (dlat, dlon) = (
            radius_m / M_PER_DEG_LAT_MIN,
            radius_m / (M_PER_DEG_LAT_MIN * cos),
        );
        [
            (-1.0, -1.0),
            (-1.0, 1.0),
            (1.0, -1.0),
            (1.0, 1.0),
            (0.0, 0.0),
        ]
        .iter()
        .all(|&(a, b)| {
            cells.contains(&(
                cell_of(lat + a * dlat, COVER_CELL_DEG),
                cell_of(lon + b * dlon, COVER_CELL_DEG),
            ))
        })
    }

    // Mutation killed: a corner left unchecked because another fell in the same cell, or a cell
    // taken for held that was not. Both sides of every cell edge are asked, at many radii.
    // REQ: OA-REG-099
    #[test]
    fn the_coverage_check_equals_the_five_lookups_it_replaces() {
        let mut r = Rng(0x00c0_ffee);
        let mut ix = ObstacleIndex::default();
        assert!(ix.covers(40.0, -88.0, 100.0) && covers_old(&ix, 40.0, -88.0, 100.0));
        let mut cells = CellSet::default();
        for a in 78..84 {
            for b in -180..-174 {
                if r.unit() < 0.7 {
                    cells.insert((a, b));
                }
            }
        }
        ix.coverage = Some(cells);
        let (mut yes, mut no) = (0, 0);
        for _ in 0..20_000 {
            // Points about the cell edges of 0.5 degree, and radii from none to several cells.
            let edge_lat = f64::from(r.pick(8) as i32 + 78) * COVER_CELL_DEG;
            let edge_lon = f64::from(r.pick(8) as i32 - 180) * COVER_CELL_DEG;
            let (lat, lon) = (
                edge_lat + r.range(-0.01, 0.01) * [0.0, 1.0, 20.0][r.pick(3)],
                edge_lon + r.range(-0.01, 0.01) * [0.0, 1.0, 20.0][r.pick(3)],
            );
            let radius = [0.0, 10.0, 500.0, 5_000.0, 40_000.0, 90_000.0][r.pick(6)];
            let got = ix.covers(lat, lon, radius);
            assert_eq!(
                got,
                covers_old(&ix, lat, lon, radius),
                "{lat} {lon} {radius}"
            );
            if got {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 500 && no > 500, "{yes} {no}");
    }

    // REQ: OA-REG-099
    #[test]
    fn a_checkpoint_shares_the_terrain_it_does_not_copy_it() {
        let dir = tile_dir("shared", 100.0, None);
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.prepare_terrain().unwrap();
        let copy = f.checkpoint().unwrap();
        assert!(Arc::ptr_eq(&f.coarse, &copy.coarse));
        assert_eq!(copy.stats.tile_reads, 1);
        assert_eq!(copy.terrain_hashes(), f.terrain_hashes());
        let mut copy = copy;
        assert_eq!(copy.terrain_ft(30.5, -88.5, 50.0).unwrap(), 329);
        assert_eq!(copy.stats.tile_reads, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // ---- Terrain-warning lookups: the old code is the oracle of the new. ----

    /// The old `apt_at`: the reach recomputed on every call.
    fn apt_at_old(f: &Floors, clat: f64, clon: f64, radius_m: f64) -> (i32, i32) {
        const M: f64 = 111_194.926_644_558_74;
        let mut best: Option<(i32, i32)> = None;
        let reach = f.airports.iter().map(|a| a.radius_m).fold(0.0, f64::max) / M;
        let from = f.airports.partition_point(|a| a.lat < clat - reach);
        let to = f.airports.partition_point(|a| a.lat <= clat + reach);
        for a in f.airports.get(from..to).unwrap_or(&[]) {
            let (dy, dx) = (
                (a.lat - clat) * M,
                lon_diff_deg(a.lon, clon) * M * a.lat.to_radians().cos(),
            );
            if (dx * dx + dy * dy).sqrt() + radius_m <= a.radius_m {
                best = Some(match best {
                    None => (a.clearance_ft, a.ceiling_ft),
                    Some((c0, k0)) => (c0.min(a.clearance_ft), k0.min(a.ceiling_ft)),
                });
            }
        }
        best.unwrap_or((FLOOR_NONE, FLOOR_NONE))
    }

    /// The old `gtm_at`: every area, in order.
    fn gtm_at_old(f: &Floors, clat: f64, clon: f64, radius_m: f64) -> i32 {
        let mut best = FLOOR_NONE;
        for (a, ft) in &f.areas {
            if *ft > best && a.overlaps(clat, clon, radius_m) {
                best = *ft;
            }
        }
        best
    }

    /// The tile budget check with its `BTreeSet` (the rule: only loaded tiles count).
    fn tile_budget_refuses_old(
        f: &Floors,
        limits: TerrainServiceLimits,
        (i0, i1, j0, j1): (i32, i32, i32, i32),
    ) -> bool {
        let per_deg = CELLS_PER_DEG as i32;
        let (la0, la1) = (i0.div_euclid(per_deg), i1.div_euclid(per_deg));
        let (lo0, lo1) = (j0.div_euclid(per_deg), j1.div_euclid(per_deg));
        let mut candidates = BTreeSet::new();
        for la in la0..=la1 {
            for lo in lo0..=lo1 {
                candidates.insert((la, lo));
                if candidates.len() > limits.max_tiles.saturating_add(1) {
                    break;
                }
            }
            if candidates.len() > limits.max_tiles.saturating_add(1) {
                break;
            }
        }
        // Only tiles that loaded hold a slot: a refused or absent one does not.
        let new_needed = candidates.iter().filter(|c| !f.loaded.contains(c)).count();
        f.loaded.len().saturating_add(new_needed) > limits.max_tiles
    }

    /// A fixed-seed generator (splitmix64).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }
        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.unit()
        }
        fn pick(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// A random centre: anywhere, near the poles, or across the antimeridian.
    fn centre(r: &mut Rng) -> (f64, f64) {
        match r.pick(6) {
            0 => (r.range(88.0, 90.0), r.range(-180.0, 180.0)),
            1 => (r.range(-90.0, -88.0), r.range(-180.0, 180.0)),
            2 => (r.range(-60.0, 60.0), r.range(178.0, 182.0)),
            3 => (r.range(-60.0, 60.0), r.range(-182.0, -178.0)),
            _ => (r.range(-90.0, 90.0), r.range(-180.0, 180.0)),
        }
    }

    fn random_area(r: &mut Rng) -> Area {
        let (la, lo) = centre(r);
        // Tiny, ordinary, large and very large, by half-size in degrees.
        let half = match r.pick(5) {
            0 => r.range(1e-6, 1e-4),
            1 | 2 => r.range(0.01, 0.5),
            3 => r.range(1.0, 6.0),
            _ => r.range(10.0, 60.0),
        };
        match r.pick(3) {
            0 => Area::Box(
                la - half,
                la + half,
                lo - half,
                lo + half * r.range(0.5, 2.0),
            ),
            1 => Area::Circle(la, lo, half * 111_000.0 * r.range(0.5, 1.5)),
            _ => {
                let n = 3 + r.pick(5);
                Area::Polygon(
                    (0..n)
                        .map(|k| {
                            let a = k as f64 * core::f64::consts::TAU / n as f64;
                            let m = half * r.range(0.4, 1.0);
                            (la + m * a.sin(), lo + m * a.cos())
                        })
                        .collect(),
                )
            }
        }
    }

    fn random_radius(r: &mut Rng) -> f64 {
        match r.pick(4) {
            0 => 0.0,
            1 => r.range(0.0, 100.0),
            2 => r.range(0.0, 5_000.0),
            _ => r.range(0.0, 60_000.0),
        }
    }

    /// Queries on and about the edges of `areas`: corners and sides of boxes, the rim of circles
    /// at the exact distance and a hair either side, the vertices of polygons.
    fn edge_queries(areas: &[(Area, i32)]) -> Vec<(f64, f64, f64)> {
        const M: f64 = 111_194.926_644_558_74;
        let mut q = Vec::new();
        for (a, _) in areas {
            match a {
                Area::Box(s, n, w, e) => {
                    for (la, lo) in [(*s, *w), (*n, *e), (*s, *e), (*n, *w), ((s + n) / 2.0, *w)] {
                        q.push((la, lo, 0.0));
                        q.push((la, lo, 250.0));
                        q.push((la + 1e-3, lo, 0.0));
                        q.push((la, lo - 1e-3, 0.0));
                    }
                    let cos = ((s + n) / 2.0).to_radians().cos().max(0.01);
                    q.push((*s - 500.0 / M, (w + e) / 2.0, 500.0));
                    q.push((*s - 500.0 / M, (w + e) / 2.0, 499.999));
                    q.push(((s + n) / 2.0, *e + 500.0 / (M * cos), 500.0));
                }
                Area::Circle(la, lo, rr) => {
                    let cos = la.to_radians().cos();
                    for k in [0.999_999, 1.0, 1.000_001] {
                        q.push((la + rr * k / M, *lo, 0.0));
                        if cos > 1e-6 {
                            q.push((*la, lo + rr * k / (M * cos), 0.0));
                        }
                        q.push((la - rr * k / M, *lo, 10.0));
                    }
                }
                Area::Polygon(v) => {
                    for &(y, x) in v {
                        q.push((y, x, 0.0));
                        q.push((y + 100.0 / M, x, 99.9));
                        q.push((y - 100.0 / M, x, 100.0));
                    }
                }
            }
        }
        q
    }

    /// The cells of a point in the cell of coverage (`a`, `b`), at its centre.
    fn cover_point(a: i32, b: i32) -> (i32, i32) {
        (
            ((f64::from(a) + 0.5) * COVER_CELL_DEG * 1e7) as i32,
            ((f64::from(b) + 0.5) * COVER_CELL_DEG * 1e7) as i32,
        )
    }

    // REQ: OA-MSAW-044
    #[test]
    fn the_covered_cells_are_the_cells_of_obstacles_and_the_gaps_a_ring_encloses() {
        // No obstacle: no cell. One: its own cell, whatever the sign.
        assert!(cover_cells(std::iter::empty()).is_empty());
        for cell in [(20, 20), (0, 0), (-3, 7)] {
            let got = cover_cells(std::iter::once(cover_point(cell.0, cell.1)));
            assert_eq!(got, CellSet::from_iter([cell]));
        }
        // A row, however long, encloses nothing: the empty cells between are open to the edge.
        let row = (0..5).filter(|b| *b != 2).map(|b| cover_point(10, b));
        assert_eq!(
            cover_cells(row),
            CellSet::from_iter([(10, 0), (10, 1), (10, 3), (10, 4)])
        );
        // A closed ring of cells encloses its 3 by 3 inside, which is covered.
        let ring: Vec<(i32, i32)> = (0..5)
            .flat_map(|a| (0..5).map(move |b| (a, b)))
            .filter(|&(a, b)| a == 0 || a == 4 || b == 0 || b == 4)
            .collect();
        assert_eq!(ring.len(), 16);
        let got = cover_cells(ring.iter().map(|&(a, b)| cover_point(a, b)));
        let all: CellSet<(i32, i32)> = (0..5).flat_map(|a| (0..5).map(move |b| (a, b))).collect();
        assert_eq!(got, all);
        // A ring with a gap in its wall is open: the inside is not covered.
        let open = ring
            .iter()
            .filter(|&&c| c != (0, 2))
            .map(|&(a, b)| cover_point(a, b));
        let got = cover_cells(open);
        assert_eq!(got.len(), 15);
        assert!(!got.contains(&(2, 2)));
    }

    /// Timing of the obstacle cell lookups: `cargo test --release obstacle_cell_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn obstacle_cell_timing() {
        let mut r = Rng(0x0B57);
        let pts: Vec<(i32, i32, i32, u16)> = (0..400_000)
            .map(|_| {
                let (la, lo) = (r.range(30.0, 45.0), r.range(-100.0, -80.0));
                (
                    (la * 1e7) as i32,
                    (lo * 1e7) as i32,
                    100 + r.pick(2_000) as i32,
                    r.pick(60) as u16,
                )
            })
            .collect();
        let ix = ObstacleIndex::from_accurate_points(pts.into_iter());
        let q: Vec<(f64, f64, f64)> = (0..20_000)
            .map(|_| {
                (
                    r.range(30.0, 45.0),
                    r.range(-100.0, -80.0),
                    r.range(500.0, 9_000.0),
                )
            })
            .collect();
        let mut best = u128::MAX;
        let mut sum = 0i64;
        for _ in 0..25 {
            let t = Instant::now();
            for &(la, lo, rad) in &q {
                sum += i64::from(ix.highest_within(la, lo, rad));
            }
            best = best.min(t.elapsed().as_nanos());
        }
        println!(
            "highest_within: {} ns/call over {} cells, check {sum}",
            best / q.len() as u128,
            ix.cells.len()
        );
    }

    /// The memory report names every table of the provider, with the bytes in use of the ones
    /// this test fills.
    #[test]
    fn the_memory_report_lists_every_table_of_the_floors() {
        let mut ix = ObstacleIndex::from_points(std::iter::once((300_000_000, -880_000_000, 900)));
        ix.coverage = Some([(0, 0)].into_iter().collect());
        let mut f = Floors::new(None, Some(ix), Some(Model::default()));
        f.set_areas(vec![(Area::Circle(10.0, 10.0, 500.0), 1000)]);
        f.airports = Vec::with_capacity(3);
        let mut rows = crate::scale_memory::Rows::default();
        f.memory_rows(&mut rows);
        let names: Vec<&str> = rows.rows().iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "MSAW coarse terrain blocks (table)",
                "MSAW coarse terrain blocks (values)",
                "MSAW coarse terrain lows (table)",
                "MSAW coarse terrain lows (values)",
                "MSAW obstacle cells (table)",
                "MSAW obstacle cells (values)",
                "MSAW obstacle coverage set",
                "MSAW chart raster blocks (table)",
                "MSAW chart raster blocks (values)",
                "MSAW area grid",
                "MSAW airport areas",
                "MSAW clearance areas",
            ]
        );
        let used = |name: &str| {
            let row = rows.rows().iter().find(|r| r.name == name).unwrap();
            assert_eq!(row.holder, crate::scale_memory::RUNTIME);
            (row.columns, row.used_bytes, row.reserved_bytes)
        };
        let point = core::mem::size_of::<(i32, i32, i32, u32, u16)>() as u64;
        assert_eq!(used("MSAW obstacle cells (values)").1, point);
        let areas = core::mem::size_of::<(Area, i32)>() as u64;
        assert_eq!(used("MSAW clearance areas").1, areas);
        let (columns, in_use, _) = used("MSAW area grid");
        assert_eq!(columns, 3);
        assert!(in_use > 0);
        assert_eq!(used("MSAW airport areas").1, 0);
        assert!(used("MSAW airport areas").2 > 0);
    }

    fn floors_with(areas: Vec<(Area, i32)>) -> Floors {
        let mut f = Floors::new(None, None, None);
        f.set_areas(areas);
        f
    }

    // REQ: OA-MSAW-093
    #[test]
    fn terrain_west_of_the_antimeridian_is_read_and_the_east_side_is_counted_as_no_coverage() {
        let tiles = TileSet {
            tiles: vec![Grid {
                width: 101,
                height: 101,
                lon0: -180.0,
                lat0: 41.0,
                dlon: 0.01,
                dlat: 0.01,
                elev: vec![100.0; 101 * 101],
                nodata_count: 0,
                point_registered: false,
                crs: 4269,
                vertical_cs: None,
            }],
        };
        let mut f = Floors::with_tiles(tiles, None, None);
        // A wrapped path point (OA-MSAW-093) lands west of the line and finds the tile of that side.
        let seen = f.terrain_ft(40.5, -179.95, 50.0).unwrap();
        assert!(seen > 300 && seen < 400, "{seen}");
        assert_eq!(f.stats.terrain_missing, 0);
        // The same place east of the line (180.05) is a block that is not held: no floor, counted.
        assert_eq!(f.terrain_ft(40.5, 180.05, 50.0).unwrap(), FLOOR_NONE);
        assert_eq!(f.stats.terrain_missing, 1);
        // Right at the line the box reaches the cells east of it, which no tile holds: no floor,
        // counted, never read as clear.
        assert_eq!(f.terrain_ft(40.5, -179.9995, 50.0).unwrap(), FLOOR_NONE);
        assert_eq!(f.stats.terrain_missing, 2);
        // The file names of the 3DEP tiles stop at the line: the tile west of it has a name, and
        // none east of it does.
        assert_eq!(tile_name(40, -180).as_deref(), Some("USGS_1_n41w180.tif"));
        assert_eq!(tile_name(40, 179), None);
        assert_eq!(tile_name(40, 180), None);
    }

    // Derivation: one tile holds the cell 40..41 N, 89..88 W (101 by 101 points of 0.01 degree at
    // 100 m). A point in the cell reads a floor; a point in the cell beside it (41..42 N), of which no
    // tile is held, has no floor (`FLOOR_NONE`) and is counted as missing; it is never 0 ft, which
    // would read as sea level. A circle that reaches over the edge into the empty cell has no floor
    // either: one missing cell decides the answer.
    //
    // Kills mutation: a missing cell read as 0 ft or as the neighbouring cell's terrain, the missing
    // count not kept, a box that reaches a missing cell answered from the cells that are held.
    // REQ: OA-MSAW-093
    #[test]
    fn a_cell_with_no_tile_beside_a_held_one_is_no_floor_and_never_sea_level() {
        let tiles = TileSet {
            tiles: vec![Grid {
                width: 101,
                height: 101,
                lon0: -89.0,
                lat0: 41.0,
                dlon: 0.01,
                dlat: 0.01,
                elev: vec![100.0; 101 * 101],
                nodata_count: 0,
                point_registered: false,
                crs: 4269,
                vertical_cs: None,
            }],
        };
        let mut f = Floors::with_tiles(tiles, None, None);
        let held = f.terrain_ft(40.5, -88.5, 50.0).unwrap();
        assert!(held > 300 && held < 400, "{held}");
        assert_eq!(f.stats.terrain_missing, 0);
        assert_eq!(f.terrain_ft(41.5, -88.5, 50.0).unwrap(), FLOOR_NONE);
        assert_eq!(f.stats.terrain_missing, 1);
        // On the edge of the held cell, a circle of 5 km reaches the cell beside it.
        assert_eq!(f.terrain_ft(40.999, -88.5, 5_000.0).unwrap(), FLOOR_NONE);
        assert_eq!(f.stats.terrain_missing, 2);
    }

    // REQ: OA-MSAW-091
    #[test]
    fn each_malformed_area_is_refused_and_counted_and_each_good_one_is_kept() {
        let nan = f64::NAN;
        let inf = f64::INFINITY;
        let good = [
            Area::Box(1.0, 2.0, 3.0, 4.0),
            Area::Box(1.0, 1.0, 3.0, 3.0),
            Area::Circle(10.0, 10.0, 0.0),
            Area::Circle(-10.0, 10.0, 500.0),
            Area::Polygon(vec![(0.0, 0.0), (0.0, 1.0), (1.0, 0.0)]),
        ];
        let bad = [
            Area::Box(nan, 2.0, 3.0, 4.0),
            Area::Box(1.0, nan, 3.0, 4.0),
            Area::Box(1.0, 2.0, nan, 4.0),
            Area::Box(1.0, 2.0, 3.0, nan),
            Area::Box(-inf, 2.0, 3.0, 4.0),
            Area::Box(1.0, inf, 3.0, 4.0),
            Area::Box(1.0, 2.0, -inf, 4.0),
            Area::Box(1.0, 2.0, 3.0, inf),
            Area::Box(2.0, 1.0, 3.0, 4.0),
            Area::Box(1.0, 2.0, 4.0, 3.0),
            Area::Circle(nan, 10.0, 5.0),
            Area::Circle(inf, 10.0, 5.0),
            Area::Circle(10.0, nan, 5.0),
            Area::Circle(10.0, -inf, 5.0),
            Area::Circle(10.0, 10.0, -1.0),
            Area::Circle(10.0, 10.0, -0.000_001),
            Area::Circle(10.0, 10.0, nan),
            Area::Circle(10.0, 10.0, inf),
            Area::Polygon(Vec::new()),
            Area::Polygon(vec![(0.0, 0.0)]),
            Area::Polygon(vec![(0.0, 0.0), (1.0, 1.0)]),
            Area::Polygon(vec![(0.0, 0.0), (0.0, 1.0), (nan, 0.0)]),
            Area::Polygon(vec![(0.0, 0.0), (0.0, inf), (1.0, 0.0)]),
            Area::Polygon(vec![(-inf, 0.0), (0.0, 1.0), (1.0, 0.0)]),
            Area::Polygon(vec![(0.0, 0.0), (0.0, 1.0), (1.0, nan)]),
        ];
        for a in &good {
            assert!(a.is_well_formed(), "{a:?}");
        }
        for a in &bad {
            assert!(!a.is_well_formed(), "{a:?}");
            let mut f = Floors::new(None, None, None);
            let all: Vec<(Area, i32)> = vec![(a.clone(), 9_000), (good[0].clone(), 700)];
            assert_eq!(f.set_areas(all), 1, "{a:?}");
            assert_eq!(f.stats.areas_refused, 1);
            assert_eq!(f.areas.len(), 1);
            // The lookup over the refused area's own place does not panic and ignores it.
            assert_eq!(f.gtm_at(1.5, 3.5, 100.0), 700);
            assert_eq!(f.gtm_at(f64::NAN, f64::NAN, f64::NAN), FLOOR_NONE);
        }
        let mut f = Floors::new(None, None, None);
        let mixed: Vec<(Area, i32)> = bad
            .iter()
            .chain(good.iter())
            .map(|a| (a.clone(), 100))
            .collect();
        assert_eq!(f.set_areas(mixed), bad.len() as u64);
        assert_eq!(f.stats.areas_refused, bad.len() as u64);
        assert_eq!(f.areas.len(), good.len());
        // A second set adds to the count and replaces the areas.
        assert_eq!(f.set_areas(vec![(Area::Circle(0.0, 0.0, -1.0), 1)]), 1);
        assert_eq!(f.stats.areas_refused, bad.len() as u64 + 1);
        assert!(f.areas.is_empty());
        assert_eq!(f.set_areas(Vec::new()), 0);
    }

    /// An f64 of any bit pattern, now and then a plain value so well-formed areas are common.
    fn any_f64(r: &mut Rng) -> f64 {
        match r.pick(4) {
            0 => r.range(-100.0, 100.0),
            1 => [
                0.0,
                -0.0,
                1.0,
                -1.0,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::MAX,
                f64::MIN,
                f64::MIN_POSITIVE,
            ][r.pick(10)],
            _ => f64::from_bits(r.next()),
        }
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_area_lookup_never_panics_for_any_bit_pattern_in_an_area_or_a_query() {
        let mut r = Rng(0xBAD_F10A7);
        let mut kept = 0usize;
        for _ in 0..12_000 {
            let areas: Vec<(Area, i32)> = (0..3)
                .map(|_| {
                    let a = match r.pick(3) {
                        0 => Area::Box(
                            any_f64(&mut r),
                            any_f64(&mut r),
                            any_f64(&mut r),
                            any_f64(&mut r),
                        ),
                        1 => Area::Circle(any_f64(&mut r), any_f64(&mut r), any_f64(&mut r)),
                        _ => Area::Polygon(
                            (0..r.pick(6))
                                .map(|_| (any_f64(&mut r), any_f64(&mut r)))
                                .collect(),
                        ),
                    };
                    (a, 100 + r.pick(900) as i32)
                })
                .collect();
            let mut f = Floors::new(None, None, None);
            let refused = f.set_areas(areas);
            kept += f.areas.len();
            assert_eq!(f.stats.areas_refused, refused);
            for _ in 0..3 {
                let (la, lo, rad) = (any_f64(&mut r), any_f64(&mut r), any_f64(&mut r));
                let _ = f.gtm_at(la, lo, rad);
                for (a, _) in &f.areas {
                    let _ = a.overlaps(la, lo, rad);
                    let _ = a.holds(la, lo);
                }
            }
        }
        // Enough of the areas were well formed that the lookup itself was exercised.
        assert!(kept > 2_000, "{kept}");
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_gridded_area_lookup_equals_the_scan_of_every_area() {
        let mut r = Rng(0x00A5_EA01);
        for count in [1usize, 7, 100, 400] {
            let mut areas: Vec<(Area, i32)> = (0..count)
                .map(|_| (random_area(&mut r), 100 + r.pick(5_000) as i32))
                .collect();
            // Degenerate and odd areas, which the grid must not lose.
            areas.push((Area::Polygon(Vec::new()), 9_000));
            areas.push((Area::Polygon(vec![(10.0, 10.0)]), 9_001));
            areas.push((Area::Polygon(vec![(10.0, 10.0), (11.0, 12.0)]), 9_002));
            areas.push((Area::Circle(90.0, 0.0, 50_000.0), 9_003));
            areas.push((Area::Circle(-89.99, 45.0, 5.0), 9_004));
            areas.push((Area::Circle(30.0, 179.9, 80_000.0), 9_005));
            areas.push((Area::Box(-91.0, 91.0, -200.0, 200.0), 9_006));
            areas.push((Area::Circle(10.0, 10.0, -1.0), 9_008));
            let f = floors_with(areas);
            let mut cases = edge_queries(&f.areas);
            for _ in 0..8_000 {
                let (la, lo) = centre(&mut r);
                cases.push((la, lo, random_radius(&mut r)));
            }
            assert!(cases.len() >= 5_000, "{}", cases.len());
            for (la, lo, rad) in cases {
                assert_eq!(
                    f.gtm_at(la, lo, rad),
                    gtm_at_old(&f, la, lo, rad),
                    "{count} areas, at {la} {lo} radius {rad}"
                );
            }
        }
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_gridded_area_lookup_is_the_scan_for_odd_queries() {
        let f = floors_with(vec![
            (Area::Box(0.0, 1.0, 0.0, 1.0), 500),
            (Area::Circle(0.5, 0.5, 100.0), 700),
            (Area::Polygon(vec![(0.0, 0.0), (0.0, 1.0), (1.0, 0.5)]), 600),
        ]);
        let radii = [-5.0, f64::NAN, f64::INFINITY, 1e12, 0.0];
        for rad in radii {
            for (la, lo) in [
                (0.5, 0.5),
                (f64::NAN, 0.5),
                (0.5, f64::INFINITY),
                (1e9, 0.0),
            ] {
                assert_eq!(f.gtm_at(la, lo, rad), gtm_at_old(&f, la, lo, rad));
            }
        }
        // Exact values: inside, on the edge, a hair outside, far.
        assert_eq!(f.gtm_at(0.5, 0.5, 0.0), 700);
        assert_eq!(f.gtm_at(0.0, 0.0, 0.0), 600);
        assert_eq!(f.gtm_at(-1e-9, 0.5, 0.0), FLOOR_NONE);
        assert_eq!(f.gtm_at(40.0, 40.0, 10.0), FLOOR_NONE);
        // The empty grid is the empty scan.
        assert_eq!(floors_with(Vec::new()).gtm_at(0.0, 0.0, 10.0), FLOOR_NONE);
    }

    // REQ: OA-MSAW-058
    #[test]
    fn a_wide_or_odd_area_is_checked_always_and_a_small_one_is_gridded() {
        let g = |a: Area| AreaGrid::build(&[(a, 1)]);
        let small = g(Area::Box(10.5, 10.9, 20.5, 20.9));
        assert_eq!(small.sizes(), (0, 1));
        // Eight cells wide is gridded, nine is not.
        let eight = g(Area::Box(10.5, 10.9, 20.5, 35.9));
        assert_eq!(eight.sizes(), (0, 8));
        let nine = g(Area::Box(10.5, 10.9, 20.5, 37.9));
        assert_eq!(nine.sizes(), (1, 0));
        let ok_tall = g(Area::Box(10.5, 24.9, 20.5, 20.9));
        assert_eq!(ok_tall.sizes(), (0, 8));
        let tall = g(Area::Box(10.5, 26.9, 20.5, 20.9));
        assert_eq!(tall.sizes().0, 1);
        for odd in [
            Area::Box(f64::NAN, 1.0, 0.0, 1.0),
            Area::Box(2.0, 1.0, 0.0, 1.0),
            Area::Box(0.0, 1.0, 5.0, 4.0),
            Area::Circle(89.0, 0.0, 10.0),
            Area::Circle(10.0, 0.0, -1.0),
            Area::Circle(10.0, f64::INFINITY, 1.0),
            Area::Polygon(Vec::new()),
            Area::Polygon(vec![(1.0, f64::NAN)]),
        ] {
            let grid = g(odd.clone());
            assert_eq!(grid.sizes().0, 1, "{odd:?}");
        }
        // A circle at 78 degrees (cosine 0.208) is gridded, at 79 (0.191) it is not.
        assert_eq!(g(Area::Circle(78.0, 0.0, 100.0)).sizes().0, 0);
        assert_eq!(g(Area::Circle(79.0, 0.0, 100.0)).sizes().0, 1);
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_area_grid_checkpoint_answers_as_the_grid_does() {
        let mut r = Rng(7);
        let f = floors_with((0..50).map(|_| (random_area(&mut r), 300)).collect());
        let c = f.checkpoint().unwrap();
        for _ in 0..500 {
            let (la, lo) = centre(&mut r);
            let rad = random_radius(&mut r);
            assert_eq!(c.gtm_at(la, lo, rad), gtm_at_old(&f, la, lo, rad));
        }
    }

    fn airport(
        lat: f64,
        lon: f64,
        radius_m: f64,
        clearance_ft: i32,
        ceiling_ft: i32,
    ) -> AirportArea {
        AirportArea {
            lat,
            lon,
            radius_m,
            ceiling_ft,
            clearance_ft,
        }
    }

    // REQ: OA-REG-099
    #[test]
    fn the_stored_airport_reach_equals_the_old_lookup_and_follows_the_airports() {
        let mut r = Rng(0xA1B2);
        let mut f = Floors::new(None, None, None);
        assert_eq!(f.apt_at(1.0, 1.0, 0.0), (FLOOR_NONE, FLOOR_NONE));
        for round in 0..4 {
            let n = [3usize, 30, 500, 1][round];
            let mut ports: Vec<AirportArea> = (0..n)
                .map(|_| {
                    let (la, lo) = centre(&mut r);
                    airport(
                        la,
                        lo,
                        r.range(100.0, 80_000.0),
                        r.pick(900) as i32,
                        r.pick(9_000) as i32,
                    )
                })
                .collect();
            ports.sort_by(|a, b| a.lat.total_cmp(&b.lat));
            let biggest = ports.iter().map(|a| a.radius_m).fold(0.0, f64::max);
            f.set_airports(ports);
            assert_eq!(f.airport_reach_deg, biggest / METRES_PER_DEG);
            let mut cases = Vec::new();
            for a in &f.airports {
                cases.push((a.lat, a.lon, 0.0));
                cases.push((a.lat, a.lon, a.radius_m));
                cases.push((a.lat, a.lon, a.radius_m + 1e-6));
                cases.push((a.lat + a.radius_m / METRES_PER_DEG, a.lon, 0.0));
            }
            for _ in 0..6_000 {
                let (la, lo) = centre(&mut r);
                cases.push((la, lo, random_radius(&mut r)));
            }
            for (la, lo, rad) in cases {
                assert_eq!(
                    f.apt_at(la, lo, rad),
                    apt_at_old(&f, la, lo, rad),
                    "{la} {lo} {rad}"
                );
            }
        }
        // A reach that follows the change: the second set holds a larger airport and the first
        // is replaced, not added to.
        f.set_airports(vec![airport(10.0, 10.0, 1_000.0, 50, 2_000)]);
        assert_eq!(f.apt_at(10.0, 10.0, 0.0), (50, 2_000));
        assert_eq!(f.airport_reach_deg, 1_000.0 / METRES_PER_DEG);
        f.set_airports(vec![
            airport(10.0, 10.0, 1_000.0, 50, 2_000),
            airport(10.3, 10.0, 40_000.0, 70, 3_000),
        ]);
        assert_eq!(f.airport_reach_deg, 40_000.0 / METRES_PER_DEG);
        // Latitude 10.0 is 0.3 degrees (33 km) from the large one: reach decides the slice.
        assert_eq!(f.apt_at(10.0, 10.0, 0.0), (50, 2_000));
        assert_eq!(f.apt_at(10.0, 10.0, 6_000.0), (70, 3_000));
        f.set_airports(Vec::new());
        assert_eq!(f.airport_reach_deg, 0.0);
        assert_eq!(f.apt_at(10.0, 10.0, 0.0), (FLOOR_NONE, FLOOR_NONE));
        // The checkpoint carries the reach.
        f.set_airports(vec![airport(10.0, 10.0, 1_000.0, 50, 2_000)]);
        let c = f.checkpoint().unwrap();
        assert_eq!(c.airport_reach_deg, 1_000.0 / METRES_PER_DEG);
        assert_eq!(c.apt_at(10.0, 10.0, 0.0), (50, 2_000));
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_tile_budget_check_equals_the_old_set_based_one() {
        let mut r = Rng(0x71_1E5);
        let per_deg = CELLS_PER_DEG as i32;
        for _ in 0..4_000 {
            let mut f = Floors::new(None, None, None);
            for set in [0, 1, 2] {
                for _ in 0..r.pick(6) {
                    let c = (r.pick(8) as i32 - 4, r.pick(8) as i32 - 4);
                    match set {
                        0 => f.loaded.insert(c),
                        1 => f.absent.insert(c),
                        _ => f.refused.insert(c),
                    };
                }
            }
            let mut l = limits();
            l.max_tiles = [0, 1, 3, 6, 12, usize::MAX][r.pick(6)];
            let (la, lo) = (r.pick(8) as i32 - 4, r.pick(8) as i32 - 4);
            let (h, w) = (r.pick(5) as i32, r.pick(5) as i32);
            let b = (
                la * per_deg + r.pick(per_deg as usize) as i32,
                (la + h) * per_deg + r.pick(per_deg as usize) as i32,
                lo * per_deg + r.pick(per_deg as usize) as i32,
                (lo + w) * per_deg + r.pick(per_deg as usize) as i32,
            );
            assert_eq!(
                f.tile_budget_refuses(l, b),
                tile_budget_refuses_old(&f, l, b),
                "{b:?} {} {:?} {:?} {:?}",
                l.max_tiles,
                f.loaded,
                f.absent,
                f.refused
            );
        }
    }

    /// Times old against new per point; `cargo test --release -- --ignored lookup_timing --nocapture`.
    #[test]
    #[ignore]
    fn lookup_timing() {
        use std::hint::black_box;
        let mut r = Rng(99);
        let ports = |r: &mut Rng, n: usize| {
            let mut p: Vec<AirportArea> = (0..n)
                .map(|_| {
                    let (la, lo) = (r.range(25.0, 49.0), r.range(-125.0, -67.0));
                    airport(la, lo, r.range(2_000.0, 40_000.0), 200, 4_000)
                })
                .collect();
            p.sort_by(|a, b| a.lat.total_cmp(&b.lat));
            p
        };
        for n_areas in [100usize, 1_000] {
            let areas: Vec<(Area, i32)> = (0..n_areas)
                .map(|_| {
                    let (la, lo) = (r.range(25.0, 49.0), r.range(-125.0, -67.0));
                    let half = r.range(0.01, 0.3);
                    let a = match r.pick(3) {
                        0 => Area::Box(la - half, la + half, lo - half, lo + half),
                        1 => Area::Circle(la, lo, half * 100_000.0),
                        _ => Area::Polygon(vec![
                            (la - half, lo - half),
                            (la + half, lo - half),
                            (la, lo + half),
                        ]),
                    };
                    (a, 100 + r.pick(3_000) as i32)
                })
                .collect();
            let mut f = floors_with(areas);
            f.set_airports(ports(&mut r, 500));
            let q: Vec<(f64, f64, f64)> = (0..20_000)
                .map(|_| {
                    (
                        r.range(25.0, 49.0),
                        r.range(-125.0, -67.0),
                        r.range(0.0, 4_000.0),
                    )
                })
                .collect();
            let t = Instant::now();
            let mut acc = 0i64;
            for &(la, lo, rad) in &q {
                acc += i64::from(gtm_at_old(&f, la, lo, rad));
                let a = apt_at_old(&f, la, lo, rad);
                acc += i64::from(a.0) + i64::from(a.1);
            }
            let old = t.elapsed();
            let t = Instant::now();
            let mut acc2 = 0i64;
            for &(la, lo, rad) in &q {
                acc2 += i64::from(f.gtm_at(la, lo, rad));
                let a = f.apt_at(la, lo, rad);
                acc2 += i64::from(a.0) + i64::from(a.1);
            }
            let new = t.elapsed();
            assert_eq!(black_box(acc), black_box(acc2));
            let per = |d: std::time::Duration| d.as_secs_f64() * 1e6 / q.len() as f64;
            println!(
                "{n_areas} areas, 500 airports: old {:.3} us/point, new {:.3} us/point",
                per(old),
                per(new)
            );
        }
        // Per-cell hashing: SipHash lookups against the whole obstacle lookup.
        let mut ix = ObstacleIndex::default();
        for _ in 0..200_000 {
            let (la, lo) = (r.range(25.0, 49.0), r.range(-125.0, -67.0));
            let key = (cell_of(la, OBST_CELL_DEG), cell_of(lo, OBST_CELL_DEG));
            ix.cells.entry(key).or_default().push((
                (la * 1e7) as i32,
                (lo * 1e7) as i32,
                500,
                0,
                10,
            ));
        }
        let q: Vec<(f64, f64, f64)> = (0..50_000)
            .map(|_| {
                (
                    r.range(25.0, 49.0),
                    r.range(-125.0, -67.0),
                    r.range(100.0, 4_000.0),
                )
            })
            .collect();
        let t = Instant::now();
        let mut acc = 0i64;
        for &(la, lo, rad) in &q {
            acc += i64::from(ix.highest_within(la, lo, rad));
        }
        let whole = t.elapsed();
        let t = Instant::now();
        let mut hits = 0usize;
        for &(la, lo, rad) in &q {
            let cos = la.to_radians().cos().max(0.01);
            let (dlat, dlon) = (rad / M_PER_DEG_LAT_MIN, rad / (M_PER_DEG_LAT_MIN * cos));
            for a in cell_of(la - dlat, OBST_CELL_DEG)..=cell_of(la + dlat, OBST_CELL_DEG) {
                for b in cell_of(lo - dlon, OBST_CELL_DEG)..=cell_of(lo + dlon, OBST_CELL_DEG) {
                    hits += usize::from(black_box(ix.cells.get(&(a, b))).is_some());
                }
            }
        }
        let hashing = t.elapsed();
        println!(
            "obstacle lookup {:.3} us/point, of which cell lookups {:.3} us/point ({:.1}%) [{acc} {hits}]",
            whole.as_secs_f64() * 1e6 / q.len() as f64,
            hashing.as_secs_f64() * 1e6 / q.len() as f64,
            100.0 * hashing.as_secs_f64() / whole.as_secs_f64()
        );
    }

    /// The old `obstacle_top`: the corridors that count held as references in a fresh `Vec`.
    fn obstacle_top_old(f: &Floors, lat: f64, lon: f64, radius_m: f64, track_deg: i16) -> i32 {
        let Some(ix) = f.obstacles.as_ref() else {
            return FLOOR_NONE;
        };
        let (Some(cfg), Some(cidx)) = (f.corridors.as_deref(), f.cidx.as_ref()) else {
            return ix.highest_within(lat, lon, radius_m);
        };
        let (la, lo) = ((lat * 1e7).round() as i32, (lon * 1e7).round() as i32);
        let mut holding: Vec<&Corridor> = Vec::new();
        for k in cidx.near(la, lo, radius_m) {
            let Some(c) = cfg.corridors.get(usize::from(k)) else {
                continue;
            };
            if c.kind == CK_DEPARTURE {
                if reaches(c, lat, lon, radius_m) {
                    return ix.highest_within(lat, lon, radius_m);
                }
            } else if corridor_hit_for(c, la, lo, radius_m, track_deg, cfg).is_some() {
                holding.push(c);
            }
        }
        if holding.is_empty() {
            return ix.highest_within(lat, lon, radius_m);
        }
        let rise_ft = holding
            .iter()
            .filter(|c| c.kind == CK_APPROACH)
            .map(|c| oa_math::tan(c.path_angle_deg.to_radians()) * radius_m / 0.3048)
            .fold(0.0, f64::max);
        if rise_ft > f64::from(cfg.approach_allowance_ft) {
            return ix.highest_within(lat, lon, radius_m);
        }
        ix.highest_where(lat, lon, radius_m, &|ola, olo, top| {
            let surface = holding
                .iter()
                .filter_map(|c| corridor_hit_ft(c, ola, olo, 0.0, cfg).and_then(|h| h.surface_ft))
                .max();
            surface.is_none_or(|s| top > s)
        })
    }

    fn corridor(kind: u8, lat: f64, lon: f64, bearing: f64) -> Corridor {
        Corridor {
            kind,
            thr_lat_e7: (lat * 1e7) as i32,
            thr_lon_e7: (lon * 1e7) as i32,
            out_bearing_deg: bearing,
            length_m: 20_000.0,
            near_half_width_m: 3_000.0,
            far_half_width_m: 4_000.0,
            thr_elev_ft: 0,
            faf_alt_ft: 3_000,
            land_from_m: 0.0,
            pave_half_m: 0.0,
            far_elev_ft: 0,
            path_angle_deg: 3.0,
            tch_ft: 50,
        }
    }

    fn msaw_config(corridors: Vec<Corridor>) -> MsawConfig {
        MsawConfig {
            max_tracks: 64,
            max_open: 8,
            track_budget: 32,
            look_ahead_s: 60.0,
            warning_s: 20.0,
            samples: 13,
            hysteresis_ns: 5_000_000_000,
            terrain_clearance_ft: 500,
            obstacle_clearance_ft: 500,
            max_speed_mps: 400.0,
            wide_degrade_share: 0.5,
            approach_allowance_ft: 300,
            approach_min_clearance_ft: 100,
            departure_min_clearance_ft: 100,
            velocity_uncertainty_mps: 5.0,
            max_altitude_age_s: 12.0,
            stale_hold_s: 30.0,
            altitude_loss_degrade_share: 0.5,
            terminal_lookahead_s: 15.0,
            capture_heading_deg: 30.0,
            corridors: corridors.into_boxed_slice(),
        }
    }

    /// Obstacles `(lat, lon, top_ft)`.
    fn obstacle_floors(obstacles: &[(f64, f64, i32)], cfg: &MsawConfig) -> Floors {
        let mut ix = ObstacleIndex::default();
        for &(la, lo, top) in obstacles {
            ix.cells
                .entry((cell_of(la, OBST_CELL_DEG), cell_of(lo, OBST_CELL_DEG)))
                .or_default()
                .push((
                    (la * 1e7).round() as i32,
                    (lo * 1e7).round() as i32,
                    top,
                    0,
                    5,
                ));
            ix.count += 1;
        }
        let mut f = Floors::new(None, Some(ix), None);
        f.set_corridors(cfg);
        f
    }

    /// The point `along_m` out of the threshold on an eastward centreline at 30 N, -88 W.
    fn east_of_threshold(along_m: f64) -> (f64, f64) {
        let cos = 30.0f64.to_radians().cos();
        (30.0, -88.0 + along_m / (METRES_PER_DEG * cos))
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_obstacle_top_under_an_approach_surface_is_left_out_and_all_count_when_the_circle_is_wide(
    ) {
        // An approach flown westward onto a threshold with the strip running east: its surface
        // is (50 + 0.1719 ft per m) - 300 ft over the threshold, so 560 ft at 5 km.
        let cfg = msaw_config(vec![corridor(CK_APPROACH, 30.0, -88.0, 90.0)]);
        let (la5, lo5) = east_of_threshold(5_000.0);
        let (_, lo5b) = east_of_threshold(5_100.0);
        let mut f = obstacle_floors(&[(la5, lo5, 400), (la5, lo5b, 900)], &cfg);
        let mut holding = Holding::default();
        let mut top = |f: &Floors, lat: f64, lon: f64, rad: f64, trk: i16| {
            let (new, old) = (
                f.obstacle_top(lat, lon, rad, trk, &mut holding),
                obstacle_top_old(f, lat, lon, rad, trk),
            );
            assert_eq!(new, old, "{lat} {lon} {rad} {trk}");
            new
        };
        // Only the 400 ft obstacle: under the surface, so left out.
        assert_eq!(top(&f, la5, lo5, 20.0, 270), FLOOR_NONE);
        // Both in reach: the one above the surface counts.
        assert_eq!(top(&f, la5, (lo5 + lo5b) / 2.0, 200.0, 270), 900);
        // A track that is not aligned with the approach is not held by it: every obstacle counts.
        assert_eq!(top(&f, la5, lo5, 20.0, 0), 400);
        // A circle so wide that the surface may not stand for the obstacles: all count (the
        // rise over 2 km is 344 ft against the 300 ft allowance).
        assert_eq!(top(&f, la5, lo5, 2_000.0, 270), 900);
        assert_eq!(top(&f, la5, lo5, 1_700.0, 270), 900);
        // Where the rise is just inside the allowance the surface still stands for them.
        let narrow = {
            let (la, lo) = east_of_threshold(5_000.0);
            f.set_corridors(&msaw_config(vec![corridor(CK_APPROACH, 30.0, -88.0, 90.0)]));
            top(&f, la, lo, 1_700.0, 270)
        };
        assert_eq!(narrow, 900);
        // The count of corridors that hold stays in the scratch, not across calls.
        assert!(holding.held.is_empty() || holding.held.len() == 1);
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_obstacle_top_with_corridors_equals_the_old_lookup() {
        let mut r = Rng(0x0B57);
        let cfg = msaw_config(vec![
            corridor(CK_APPROACH, 30.0, -88.0, 90.0),
            corridor(CK_APPROACH, 30.05, -88.0, 100.0),
            corridor(CK_DEPARTURE, 29.9, -88.0, 270.0),
            corridor(1, 30.0, -88.0, 90.0),
        ]);
        let obstacles: Vec<(f64, f64, i32)> = (0..400)
            .map(|_| {
                (
                    r.range(29.8, 30.2),
                    r.range(-88.3, -87.7),
                    r.pick(2_000) as i32,
                )
            })
            .collect();
        let f = obstacle_floors(&obstacles, &cfg);
        let mut holding = Holding::default();
        let mut distinct = std::collections::BTreeSet::new();
        for _ in 0..6_000 {
            let (la, lo) = (r.range(29.8, 30.2), r.range(-88.3, -87.7));
            let rad = [10.0, 100.0, 1_000.0, 1_700.0, 2_500.0][r.pick(5)];
            let trk = [270i16, 280, 90, 0, -1][r.pick(5)];
            let new = f.obstacle_top(la, lo, rad, trk, &mut holding);
            assert_eq!(
                new,
                obstacle_top_old(&f, la, lo, rad, trk),
                "{la} {lo} {rad} {trk}"
            );
            distinct.insert(new);
        }
        assert!(distinct.len() > 20, "{}", distinct.len());
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_stage_clocks_all_count_time() {
        let dir = tile_dir("clocks", 100.0, None);
        let mut f = Floors::new(Some(dir.clone()), None, None);
        f.prepare_terrain().unwrap();
        let p = SamplePoint {
            lat_e7: 305_000_000,
            lon_e7: -885_000_000,
            radius_m: 50.0,
            track_deg: -1,
        };
        f.floor_at(&p).unwrap();
        let mut grew = (false, false, false);
        for _ in 0..200 {
            let before = (f.stats.ns_chart, f.stats.ns_terrain, f.stats.ns_obstacle);
            f.floor_at(&p).unwrap();
            grew.0 |= f.stats.ns_chart > before.0;
            grew.1 |= f.stats.ns_terrain > before.1;
            grew.2 |= f.stats.ns_obstacle > before.2;
        }
        assert_eq!(grew, (true, true, true));
        assert!(f.stats.ns_tile_read > 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // REQ: OA-MSAW-093
    /// An obstacle on one side of the antimeridian is found by a lookup on the other, by the
    /// true distance, in every lookup of the index; one beyond the radius is not.
    #[test]
    fn an_obstacle_is_found_across_the_antimeridian_by_its_true_distance() {
        // 0.002 degree of longitude at 60 degrees north is 110.5 m: the two sides are that far
        // apart across the line.
        for (own, other) in [(1_799_990_000, -179.999), (-1_799_990_000, 179.999)] {
            let ix = ObstacleIndex::from_points(std::iter::once((600_000_000, own, 900)));
            assert_eq!(ix.highest_within(60.0, other, 120.0), 900, "{other}");
            assert_eq!(ix.highest_within(60.0, other, 100.0), FLOOR_NONE, "{other}");
            let (top, record, d) = ix.highest_record_within(60.0, other, 120.0).unwrap();
            assert_eq!((top, record), (900, 0));
            assert!((d - 110.5).abs() < 0.5, "{d}");
            assert_eq!(ix.highest_record_within(60.0, other, 100.0), None);
            assert_eq!(
                ix.highest_where(60.0, other, 120.0, &|_, _, t| t > 800),
                900
            );
            assert_eq!(
                ix.highest_where(60.0, other, 120.0, &|_, _, t| t < 800),
                FLOOR_NONE
            );
            assert_eq!(
                ix.highest_where(60.0, other, 100.0, &|_, _, _| true),
                FLOOR_NONE
            );
            // A lookup far from the line is as before.
            assert_eq!(ix.highest_within(60.0, 0.0, 5000.0), FLOOR_NONE);
        }
    }

    // REQ: OA-MSAW-093
    #[test]
    fn a_clearance_area_holds_and_overlaps_across_the_antimeridian_by_the_shorter_way_round() {
        // 0.02 degree of longitude at 11 degrees north is 2.2 km: the two sides are that far apart.
        let boxed = Area::Box(10.0, 12.0, -180.0, -179.9);
        assert!(boxed.holds(11.0, -179.95));
        assert!(!boxed.holds(11.0, 179.99));
        assert!(boxed.overlaps(11.0, 179.99, 1_200.0));
        assert!(!boxed.overlaps(11.0, 179.99, 1_000.0));
        assert!(!boxed.overlaps(11.0, 179.5, 5_000.0));
        // A box that stands east of the line the other way: the same by symmetry.
        let east = Area::Box(10.0, 12.0, 179.9, 180.0);
        assert!(east.holds(11.0, 179.95));
        assert!(east.overlaps(11.0, -179.99, 1_200.0));
        assert!(!east.overlaps(11.0, -179.99, 1_000.0));
        assert!(!east.holds(11.0, -179.99));
        let circle = Area::Circle(11.0, -179.99, 3_000.0);
        assert!(circle.holds(11.0, 179.995));
        assert!(!circle.holds(11.0, 179.9));
        assert!(circle.overlaps(11.0, 179.99, 100.0));
        assert!(!circle.overlaps(11.0, 179.9, 100.0));
        // A polygon of one piece across the line, vertices on both sides of it.
        let poly = Area::Polygon(vec![
            (10.0, 179.9),
            (12.0, 179.9),
            (12.0, -179.9),
            (10.0, -179.9),
        ]);
        for lon in [179.95, 179.99, 180.0, -179.99, -179.95] {
            assert!(poly.holds(11.0, lon), "{lon}");
        }
        for lon in [0.0, 179.5, -179.5, 100.0] {
            assert!(!poly.holds(11.0, lon), "{lon}");
        }
        assert!(poly.overlaps(11.0, 179.85, 8_000.0));
        assert!(!poly.overlaps(11.0, 179.5, 8_000.0));
        // An airport area across the line holds a lookup circle on the other side.
        let mut f = Floors::new(None, None, None);
        f.set_airports(vec![AirportArea {
            lat: 11.0,
            lon: -179.99,
            radius_m: 10_000.0,
            ceiling_ft: 3_000,
            clearance_ft: 200,
        }]);
        assert_eq!(f.apt_at(11.0, 179.995, 1_000.0), (200, 3_000));
        assert_eq!(f.apt_at(11.0, 179.5, 1_000.0), (FLOOR_NONE, FLOOR_NONE));
        // The same areas through the grid: a query across the line is the linear scan.
        let mut g = Floors::new(None, None, None);
        g.set_areas(vec![(boxed, 400), (circle, 300)]);
        assert_eq!(g.gtm_at(11.0, 179.99, 1_200.0), 400);
        assert_eq!(g.gtm_at(11.0, -179.99, 1_200.0), 400);
        assert_eq!(g.gtm_at(11.0, 179.995, 100.0), 300);
        assert_eq!(g.gtm_at(11.0, 179.995, 600.0), 400);
        assert_eq!(g.gtm_at(11.0, 100.0, 1_200.0), FLOOR_NONE);
    }

    // REQ: OA-MSAW-093
    #[test]
    fn obstacle_coverage_and_a_corridor_reach_hold_across_the_antimeridian() {
        let mut ix = ObstacleIndex::from_points(std::iter::once((600_000_000, 1_799_990_000, 700)));
        ix.coverage = Some(cover_cells(
            [(600_000_000, 1_799_990_000), (600_000_000, -1_799_990_000)].into_iter(),
        ));
        assert!(ix.covers(60.1, 179.995, 100.0));
        assert!(ix.covers(60.1, -179.995, 100.0));
        assert!(!ix.covers(60.1, 100.0, 100.0));
        let c = Corridor {
            kind: oa_msaw::CK_APPROACH,
            thr_lat_e7: 600_000_000,
            thr_lon_e7: 1_799_990_000,
            out_bearing_deg: 90.0,
            length_m: 5000.0,
            near_half_width_m: 200.0,
            far_half_width_m: 400.0,
            thr_elev_ft: 0,
            faf_alt_ft: 0,
            land_from_m: 0.0,
            pave_half_m: 0.0,
            far_elev_ft: 0,
            path_angle_deg: 3.0,
            tch_ft: 50,
        };
        // 1 km east of the threshold along the bearing is across the line (0.018 degree).
        assert!(reaches(&c, 60.0, -179.992, 100.0));
        assert!(!reaches(&c, 60.0, -179.5, 100.0));
        assert!(reaches(&c, 60.0, 179.9985, 100.0));
        assert_eq!(fold_col(1800, 0.1), -1800);
        assert_eq!(fold_col(-1801, 0.1), 1799);
        assert_eq!(fold_col(5, 0.1), 5);
        assert!((lon_diff_deg(-179.99, 179.99) - 0.02).abs() < 1e-9);
        assert!((lon_diff_deg(10.0, -20.0) - 30.0).abs() < 1e-12);
    }

    // REQ: OA-MSAW-093
    #[test]
    fn the_longitude_helpers_are_exact_at_the_edges_and_for_a_whole_turn() {
        // A ring of an odd number of columns: the fold is by half of it, rounded down.
        let size = 360.0 / 7.0;
        assert_eq!(fold_col(0, size), 0);
        assert_eq!(fold_col(3, size), 3);
        assert_eq!(fold_col(4, size), -3);
        assert_eq!(fold_col(-4, size), 3);
        // Exactly half a turn is half a turn either way round.
        assert_eq!(lon_diff_deg(180.0, 0.0), 180.0);
        assert_eq!(lon_diff_deg(-180.0, 0.0), -180.0);
        // The copy of a longitude nearest a centre across the line.
        assert!((near_lon(179.0, -179.0) - -181.0).abs() < 1e-12);
        assert!((near_lon(-179.0, 179.0) - 181.0).abs() < 1e-12);
        // A span of a whole turn or more is the whole ring, each column once; a short one is not.
        for dlon in [180.0, 400.0] {
            let cols: Vec<i32> = cols_of(0.0, dlon, 0.5).collect();
            let unique: std::collections::BTreeSet<i32> = cols.iter().copied().collect();
            assert_eq!((cols.len(), unique.len()), (720, 720), "{dlon}");
        }
        assert_eq!(cols_of(10.0, 0.6, 0.5).count(), 4);
    }

    // REQ: OA-MSAW-093
    #[test]
    fn a_box_across_the_antimeridian_holds_and_overlaps_by_its_middle() {
        let b = Area::Box(10.0, 20.0, 170.0, 190.0);
        assert!(b.holds(15.0, -175.0));
        assert!(b.holds(15.0, 175.0));
        assert!(!b.holds(15.0, -150.0));
        assert!(b.overlaps(15.0, -175.0, 100.0));
        assert!(!b.overlaps(15.0, -150.0, 100.0));
        // At 60 degrees a hundredth of a degree of longitude is 556 m, of latitude 1,112 m, and the
        // box's own edge is the nearest point.
        let b = Area::Box(59.0, 60.0, 30.0, 40.0);
        assert!(b.overlaps(60.0, 40.01, 600.0));
        assert!(!b.overlaps(60.0, 40.01, 500.0));
        assert!(b.overlaps(60.01, 35.0, 1_200.0));
        assert!(!b.overlaps(60.01, 35.0, 1_000.0));
    }

    // REQ: OA-MSAW-093
    #[test]
    fn a_circle_holds_and_overlaps_by_metres_in_both_axes_across_the_line() {
        let c = Area::Circle(60.0, 179.9, 20_000.0);
        // 0.15 degree of longitude at 60 degrees is 8,340 m; 0.3 is 16,679 m; 0.5 is 27,799 m.
        assert!(c.holds(60.0, -179.95));
        assert!(c.holds(60.0, -179.8));
        assert!(!c.holds(60.0, -179.5));
        // A tenth of a degree of latitude is 11,119 m, 0.3 is 33,358 m.
        assert!(c.holds(60.1, 179.9));
        assert!(!c.holds(60.3, 179.9));
        assert!(!c.holds(60.1, -179.5));
        assert!(c.overlaps(60.0, -179.7, 3_000.0));
        assert!(!c.overlaps(60.0, -179.7, 2_000.0));
        assert!(c.overlaps(60.3, 179.9, 14_000.0));
        assert!(!c.overlaps(60.3, 179.9, 12_000.0));
    }

    // REQ: OA-MSAW-093
    #[test]
    fn a_polygon_is_reached_by_a_vertex_inside_the_radius_when_no_other_test_finds_it() {
        // A thin triangle 250 m east of the point at 60 degrees: the point is outside it, and so
        // are the 16 points of the circle's edge at 400 m (the triangle is under 20 m across).
        let east = |m: f64| 60.0_f64.to_radians().cos().recip() * m / 111_194.926_644_558_74;
        let lon0 = 30.0;
        let p = Area::Polygon(vec![
            (60.0, lon0 + east(250.0)),
            (60.0 + 10.0 / 111_194.9, lon0 + east(250.0)),
            (60.0 + 5.0 / 111_194.9, lon0 + east(260.0)),
        ]);
        assert!(!p.holds(60.0, lon0));
        assert!(p.overlaps(60.0, lon0, 400.0));
        assert!(!p.overlaps(60.0, lon0, 200.0));
        // North of the point by 250 m, the same.
        let n = |m: f64| m / 111_194.926_644_558_74;
        let p = Area::Polygon(vec![
            (60.0 + n(250.0), lon0),
            (60.0 + n(260.0), lon0 + east(5.0)),
            (60.0 + n(250.0), lon0 + east(10.0)),
        ]);
        assert!(p.overlaps(60.0, lon0, 400.0));
        assert!(!p.overlaps(60.0, lon0, 200.0));
    }

    // REQ: OA-MSAW-093
    #[test]
    fn a_corridor_is_reached_along_and_across_by_metres_at_its_own_latitude() {
        let mut c = Corridor {
            kind: oa_msaw::CK_APPROACH,
            thr_lat_e7: 600_000_000,
            thr_lon_e7: 300_000_000,
            out_bearing_deg: 0.0,
            length_m: 10_000.0,
            near_half_width_m: 200.0,
            far_half_width_m: 400.0,
            thr_elev_ft: 0,
            faf_alt_ft: 0,
            land_from_m: 0.0,
            pave_half_m: 0.0,
            far_elev_ft: 0,
            path_angle_deg: 3.0,
            tch_ft: 50,
        };
        // North: 0.05 degree is 5,560 m, inside; 0.3 degree is 33,360 m, outside.
        assert!(reaches(&c, 60.05, 30.0, 100.0));
        assert!(!reaches(&c, 60.3, 30.0, 100.0));
        // East, on a corridor that runs east and is 20 km long: 0.3 degree of longitude at 60
        // degrees is 16,680 m along it, inside; 0.5 degree is 27,800 m, outside.
        c.out_bearing_deg = 90.0;
        c.length_m = 20_000.0;
        assert!(reaches(&c, 60.0, 30.3, 100.0));
        assert!(!reaches(&c, 60.0, 30.5, 100.0));
    }

    // REQ: OA-MSAW-093
    #[test]
    fn an_obstacle_south_of_the_point_in_the_cell_below_it_is_found() {
        // 59.99 is in the 0.1 degree cell below 60.01; they are 2,210 m apart.
        let ix = ObstacleIndex::from_points(std::iter::once((599_900_000, 300_000_000, 900)));
        let found = ix.highest_record_within(60.01, 30.0, 3_000.0);
        assert_eq!(found.map(|r| (r.0, r.1)), Some((900, 0)));
        assert_eq!(ix.highest_where(60.01, 30.0, 3_000.0, &|_, _, _| true), 900);
        assert!(ix.highest_record_within(60.01, 30.0, 2_000.0).is_none());
        assert_eq!(
            ix.highest_where(60.01, 30.0, 2_000.0, &|_, _, _| true),
            FLOOR_NONE
        );
    }
}
