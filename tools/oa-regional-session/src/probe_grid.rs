//! Bucket index over the flights' path boxes, so the probe cycle tests only pairs whose boxes can
//! meet (shell, A8; OA-REG-074).
//!
//! The index is a superset filter in front of `boxes_may_conflict`: it yields every pair that test
//! admits, and `boxes_may_conflict` is then applied to each yielded pair unchanged, so the final
//! candidate set equals the one the all-pairs scan gives. Storage is fixed at construction. A
//! flight whose position is extreme (the test always admits it) or whose box covers more cells
//! than the per-flight limit is not bucketed; it is paired with every other flight instead, which
//! is exact and only slower. Such flights are counted, never dropped.

use crate::probe_cycle::{boxes_may_conflict, reach_lat_e7, reach_lon_e7, FlightBox};

/// Cells are one degree on a side (`FlightBox::cell_range`), which exceeds the prefilter's reach
/// in latitude; the longitude reach is added to a query, not to the cell. A row holds 361 columns:
/// longitude -180 to +180 degrees inclusive.
const CELLS_PER_ROW: i64 = 361;
/// Most cells one flight's box may cover and still be bucketed.
pub(crate) const MAX_CELLS_PER_FLIGHT: usize = 32;

/// A cell number and the flight in it, packed so one sort orders by cell.
fn entry(cell: i64, flight: usize) -> u64 {
    (u64::try_from(cell).unwrap_or(0) << 32) + u64::try_from(flight).unwrap_or(0)
}

/// Fixed-capacity bucket index.
pub(crate) struct ProbeGrid {
    /// Sorted (cell, flight) entries.
    entries: Vec<u64>,
    /// Flights paired with every other flight.
    wide: Vec<u32>,
    is_wide: Vec<bool>,
    /// The last flight to have visited each flight in this query, so one flight is seen once.
    visited: Vec<u32>,
    /// Longitude reach, widest over the bucketed flights.
    lon_reach_e7: i64,
}

impl ProbeGrid {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity.saturating_mul(MAX_CELLS_PER_FLIGHT)),
            wide: Vec::with_capacity(capacity),
            is_wide: vec![false; capacity],
            visited: vec![0; capacity],
            lon_reach_e7: 0,
        }
    }

    /// Flights paired exhaustively this cycle.
    pub(crate) fn off_grid_flights(&self) -> usize {
        self.wide.len()
    }

    /// Bucket `boxes`. A flight is off the grid when the box test always admits it or its box is
    /// wider than `MAX_CELLS_PER_FLIGHT` cells.
    pub(crate) fn build(&mut self, boxes: &[FlightBox]) {
        self.entries.clear();
        self.wide.clear();
        self.visited.fill(0);
        let mut lat_top = 0i64;
        for (index, extent) in boxes.iter().enumerate() {
            let (rows, columns) = extent.cell_span();
            let wide = extent.always_admitted() || rows * columns > MAX_CELLS_PER_FLIGHT as i64;
            if let Some(flag) = self.is_wide.get_mut(index) {
                *flag = wide;
            }
            if wide {
                self.wide.push(u32::try_from(index).unwrap_or(u32::MAX));
                continue;
            }
            lat_top = lat_top.max(extent.abs_lat_e7().saturating_add(reach_lat_e7()));
            let (low_row, high_row, low_column, high_column) = extent.cell_range(0, 0);
            for row in low_row..=high_row {
                for column in low_column..=high_column {
                    self.entries
                        .push(entry(row * CELLS_PER_ROW + column, index));
                }
            }
        }
        self.entries.sort_unstable();
        self.lon_reach_e7 = reach_lon_e7(lat_top);
    }

    /// Call `visit(first, second)` once for every pair (`first < second`) the box test admits.
    /// Returns the number of pairs admitted.
    pub(crate) fn for_each_admitted(
        &mut self,
        boxes: &[FlightBox],
        mut visit: impl FnMut(usize, usize),
    ) -> u64 {
        let mut admitted = 0u64;
        let mut emit = |first: usize, second: usize, admitted: &mut u64| {
            let (low, high) = (first.min(second), first.max(second));
            if let (Some(a), Some(b)) = (boxes.get(low), boxes.get(high)) {
                if boxes_may_conflict(a, b) {
                    *admitted += 1;
                    visit(low, high);
                }
            }
        };
        // Bucketed flights against bucketed flights, found through the cells they share.
        for (first, extent) in boxes.iter().enumerate() {
            if self.is_wide.get(first).copied().unwrap_or(true) {
                continue;
            }
            let stamp = u32::try_from(first + 1).unwrap_or(u32::MAX);
            let (low_row, high_row, low_column, high_column) =
                extent.cell_range(reach_lat_e7(), self.lon_reach_e7);
            for row in low_row..=high_row {
                for column in low_column..=high_column {
                    let cell = row * CELLS_PER_ROW + column;
                    // Flight 0 is never a later partner, so its entries are passed over.
                    let start = self
                        .entries
                        .partition_point(|&packed| packed < entry(cell, 1));
                    for &packed in self.entries.get(start..).unwrap_or(&[]) {
                        if packed >> 32 != u64::try_from(cell).unwrap_or(0) {
                            break;
                        }
                        let second = (packed & 0xffff_ffff) as usize;
                        let Some(seen) = self.visited.get_mut(second) else {
                            continue;
                        };
                        if second <= first || *seen == stamp {
                            continue;
                        }
                        *seen = stamp;
                        emit(first, second, &mut admitted);
                    }
                }
            }
        }
        // Off-grid flights against every flight; two off-grid flights once, from the lower.
        for &wide in &self.wide {
            let wide = wide as usize;
            for other in 0..boxes.len() {
                // Itself, or an off-grid flight below it, which has already paired with it.
                let other_wide = self.is_wide.get(other).copied().unwrap_or(true);
                if other_wide && other <= wide {
                    continue;
                }
                emit(wide, other, &mut admitted);
            }
        }
        admitted
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    impl FlightBox {
        /// A box from its extents, for tests of the prefilter and the bucket index.
        pub(crate) fn from_extent(lat: (i64, i64), lon: (i64, i64), alt: (i64, i64)) -> Self {
            Self {
                lat_min: lat.0,
                lat_max: lat.1,
                lon_min: lon.0,
                lon_max: lon.1,
                alt_min: alt.0,
                alt_max: alt.1,
            }
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn between(&mut self, low: i64, high: i64) -> i64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            low + i64::try_from((self.0 >> 33) % u64::try_from(high - low + 1).unwrap()).unwrap()
        }
    }

    const DEGREE: i64 = 10_000_000;

    type Pairs = Vec<(usize, usize)>;
    type Range = (i64, i64);
    /// A test case: label, flights, latitude and longitude ranges, box side in degrees, and whether
    /// some altitudes are unknown.
    type Case = (&'static str, usize, Range, Range, i64, bool);

    /// A random box inside the given centre ranges, with sides up to `side` degrees.
    fn random_box(
        rng: &mut Lcg,
        lat: Range,
        lon: Range,
        side: i64,
        unknown_altitude: bool,
    ) -> FlightBox {
        let lat_min = rng.between(lat.0, lat.1);
        let lon_min = rng.between(lon.0, lon.1);
        let alt_min = rng.between(0, 40_000);
        let (alt_low, alt_high) = if unknown_altitude && rng.between(0, 9) == 0 {
            (i64::MIN, i64::MAX)
        } else {
            (alt_min, alt_min + rng.between(0, 3_000))
        };
        FlightBox::from_extent(
            (lat_min, lat_min + rng.between(0, side * DEGREE)),
            (lon_min, lon_min + rng.between(0, side * DEGREE)),
            (alt_low, alt_high),
        )
    }

    /// The pairs the all-pairs scan admits, and the pairs the index yields.
    fn both_sets(boxes: &[FlightBox]) -> (Pairs, Pairs, usize) {
        let mut naive = Vec::new();
        for first in 0..boxes.len() {
            for second in first + 1..boxes.len() {
                if boxes_may_conflict(&boxes[first], &boxes[second]) {
                    naive.push((first, second));
                }
            }
        }
        let mut grid = ProbeGrid::new(boxes.len());
        grid.build(boxes);
        let mut found = Vec::new();
        let admitted = grid.for_each_admitted(boxes, |first, second| found.push((first, second)));
        assert_eq!(admitted, found.len() as u64);
        found.sort_unstable();
        (naive, found, grid.off_grid_flights())
    }

    // The index yields exactly the pairs the all-pairs box scan admits: dense, spread, at the edges
    // of the cell grid, across the antimeridian, at high latitude, and with boxes wider than the
    // per-flight cell limit.
    // REQ: OA-REG-074
    #[test]
    fn the_index_yields_exactly_the_pairs_the_all_pairs_scan_admits() {
        let mut rng = Lcg(0x5eed);
        let cases: [Case; 9] = [
            ("dense", 300, (0, 3_000_000), (0, 3_000_000), 0, false),
            (
                "spread",
                800,
                (350 * DEGREE / 10, 470 * DEGREE / 10),
                (-100 * DEGREE, -88 * DEGREE),
                3,
                true,
            ),
            (
                "southern spread",
                400,
                (-60 * DEGREE, -30 * DEGREE),
                (20 * DEGREE, 60 * DEGREE),
                2,
                false,
            ),
            (
                "world edge cells",
                300,
                (-90 * DEGREE, -85 * DEGREE),
                (-180 * DEGREE, -178 * DEGREE),
                1,
                true,
            ),
            (
                "north edge cells",
                300,
                (85 * DEGREE, 90 * DEGREE - 1),
                (170 * DEGREE, 180 * DEGREE),
                1,
                true,
            ),
            (
                "antimeridian",
                400,
                (-10 * DEGREE, 10 * DEGREE),
                (1_780 * DEGREE / 10, 1_800 * DEGREE / 10),
                1,
                true,
            ),
            (
                "high latitude",
                500,
                (60 * DEGREE, 805 * DEGREE / 10),
                (-30 * DEGREE, 30 * DEGREE),
                2,
                true,
            ),
            (
                "wide boxes",
                200,
                (0, 30 * DEGREE),
                (0, 30 * DEGREE),
                12,
                true,
            ),
            (
                "cell boundaries",
                400,
                (0, 3 * DEGREE),
                (0, 3 * DEGREE),
                0,
                false,
            ),
        ];
        let mut with_pairs = 0;
        for (label, count, lat, lon, side, unknown) in cases {
            let mut boxes: Vec<FlightBox> = (0..count)
                .map(|_| random_box(&mut rng, lat, lon, side, unknown))
                .collect();
            if label == "cell boundaries" {
                // Boxes whose edges sit exactly on cell edges and on the reach limit.
                for (index, extent) in boxes.iter_mut().enumerate() {
                    let edge = i64::try_from(index % 3).unwrap() * DEGREE;
                    *extent = FlightBox::from_extent(
                        (edge, edge),
                        (
                            edge + i64::try_from(index % 5).unwrap() * (reach_lon_e7(edge) + 1),
                            edge + 1,
                        ),
                        (10_000, 10_000),
                    );
                }
            }
            let (naive, found, off_grid) = both_sets(&boxes);
            assert_eq!(naive, found, "{label}");
            with_pairs += usize::from(!naive.is_empty());
            if label == "wide boxes" {
                assert!(off_grid > 0, "{label}: some boxes exceed the cell limit");
            }
            if label == "antimeridian" || label == "north edge cells" {
                assert!(
                    off_grid > 0,
                    "{label}: extreme positions are paired exhaustively"
                );
            }
        }
        assert_eq!(with_pairs, 9);
    }

    // The reach in longitude grows with latitude, so a pair near the largest bucketed latitude is
    // found at the widest reach.
    // REQ: OA-REG-074
    #[test]
    fn a_pair_at_the_widest_reach_is_found_at_the_highest_bucketed_latitude() {
        let lat = 790 * DEGREE / 10;
        let reach = reach_lon_e7(lat + reach_lat_e7());
        let a = FlightBox::from_extent((lat, lat), (0, 0), (10_000, 10_000));
        for gap in [reach - 1, reach, reach + 1] {
            let b = FlightBox::from_extent((lat, lat), (gap, gap), (10_000, 10_000));
            let (naive, found, _) = both_sets(&[a, b]);
            assert_eq!(naive, found, "gap {gap}");
        }
        // The pair exactly at the reach is admitted and one past it is not.
        let at = FlightBox::from_extent((lat, lat), (reach, reach), (10_000, 10_000));
        let past = FlightBox::from_extent((lat, lat), (reach + 1, reach + 1), (10_000, 10_000));
        assert!(boxes_may_conflict(&a, &at));
        assert!(!boxes_may_conflict(&a, &past));
    }

    // A grid is reused across cycles: a flight visited in one cycle is visited again in the next.
    // REQ: OA-REG-074
    #[test]
    fn a_grid_reused_for_a_second_cycle_gives_the_same_pairs() {
        let mut rng = Lcg(7);
        let boxes: Vec<FlightBox> = (0..200)
            .map(|_| random_box(&mut rng, (0, 2 * DEGREE), (0, 2 * DEGREE), 1, false))
            .collect();
        let mut grid = ProbeGrid::new(boxes.len());
        let mut sets = Vec::new();
        for _ in 0..3 {
            grid.build(&boxes);
            let mut found = Vec::new();
            grid.for_each_admitted(&boxes, |first, second| found.push((first, second)));
            found.sort_unstable();
            sets.push(found);
        }
        assert!(!sets[0].is_empty());
        assert_eq!(sets[0], sets[1]);
        assert_eq!(sets[1], sets[2]);
    }

    // An entry holds the cell above the flight, so one sort orders by cell and then by flight.
    // REQ: OA-REG-074
    #[test]
    fn an_entry_packs_the_cell_above_the_flight() {
        assert_eq!(entry(3, 5), (3 << 32) + 5);
        assert_eq!(entry(3, 0), 3 << 32);
        assert_eq!(entry(0, 5), 5);
        assert!(entry(2, 9) < entry(3, 1));
        assert!(entry(3, 1) < entry(3, 2));
        assert_eq!(entry(-1, 5), 5);
    }

    // A box of exactly the per-flight cell limit is bucketed; any box of more cells is off the
    // grid, 33 and well above alike.
    // REQ: OA-REG-074
    #[test]
    fn a_box_of_the_cell_limit_is_bucketed_and_a_wider_one_is_off_the_grid() {
        // Cells span rows of 0.5 to 3.5 degrees north and columns of 0.5 to 7.5 degrees east.
        let sized = |rows: i64, columns: i64| {
            FlightBox::from_extent(
                (DEGREE / 2, DEGREE / 2 + (rows - 1) * DEGREE),
                (DEGREE / 2, DEGREE / 2 + (columns - 1) * DEGREE),
                (0, 0),
            )
        };
        for (rows, columns, off_grid) in [(4, 8, 0), (8, 4, 0), (3, 11, 1), (11, 3, 1), (10, 10, 1)]
        {
            let boxed = sized(rows, columns);
            assert_eq!(boxed.cell_span(), (rows, columns));
            let mut grid = ProbeGrid::new(1);
            grid.build(&[boxed]);
            assert_eq!(grid.off_grid_flights(), off_grid, "{rows} x {columns}");
            assert_eq!(grid.is_wide[0], off_grid == 1);
        }
    }
}
