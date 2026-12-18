//! A fixed grid over the bounding boxes of the clearance areas, so a lookup circle visits only the
//! areas near it instead of every one. The answer is exactly that of the linear scan: the highest
//! `ft` of the areas whose [`Area::overlaps`] holds, [`FLOOR_NONE`] if none does. The grid only
//! chooses which areas to test; each is still tested with `overlaps` itself.
//!
//! The grid boxes come from the region `overlaps` can return true for, for a query circle of
//! radius `rad` at (`lat`, `lon`), with `M` the metres per degree and `cos` the query's cosine of
//! latitude, floored at 0.01 (`overlaps` takes the longitude difference the shorter way round, so
//! the antimeridian is not an edge of the grid: an area whose box reaches past 180 either way is
//! checked always, and a query whose box does is the linear scan, OA-MSAW-093):
//!
//! * `Box(s, n, w, e)`: true needs `|lat - clamp(lat, s, n)| <= rad / M` and
//!   `|lon - clamp(lon, w, e)| <= rad / (M * cos)`, so the query's box
//!   `[lat -+ rad/M] x [lon -+ rad/(M cos)]` meets `[s, n] x [w, e]`.
//! * `Circle(la, lo, r)`: true needs `dist <= r + rad`, so `|lat - la| <= (r + rad) / M` and
//!   `|lon - lo| <= (r + rad) / (M |cos la|)`. The area's box is `r / M` by `r / (M |cos la|)`
//!   around its centre and the query's box is widened by `rad / (M |cos la|)`; that is at most
//!   `rad / (M * 0.2)` where `|cos la| >= 0.2`, and a circle nearer a pole than that is checked
//!   always.
//! * `Polygon`: true needs the centre inside, a vertex within `rad` (scaled as the box), or one of
//!   16 points at `rad / M` by `rad / (M cos)` from the centre inside. The inside test can only be
//!   true inside the vertices' bounding box (outside it no edge toggles the test, or an even
//!   number do), so the same query box meets the polygon's bounding box.
//!
//! The query box is widened by `rad / (M * min(cos, 0.2))` in longitude, which covers all three.
//! Both boxes carry a small pad (rounding), and cells past the grid's edge fold into its edge
//! cells (folding keeps every meeting of two ranges). An area whose box is wider than `MAX_SPAN`
//! cells, or that has a non-finite or inverted bound, or a circle with a negative radius, goes in
//! the check-always list. A query with a non-finite or negative radius, or a box of more cells
//! than there are areas, is the linear scan.

use super::floors::Area;
use oa_msaw::FLOOR_NONE;

const M: f64 = 111_194.926_644_558_74;
/// Cell size, degrees.
const CELL_DEG: f64 = 2.0;
const ROWS: usize = 90;
const COLS: usize = 180;
/// The most cells an area may span in either direction before it is checked always.
const MAX_SPAN: usize = 8;
/// Pad on every box, degrees (rounding of the distance tests; far above it, far below a cell).
const PAD_DEG: f64 = 1e-6;
/// The smallest cosine of latitude an indexed circle may have.
const MIN_CIRCLE_COS: f64 = 0.2;

/// The cells of the areas, as a compressed table: `starts[c]..starts[c + 1]` of `items`.
pub struct AreaGrid {
    starts: Vec<u32>,
    items: Vec<u32>,
    always: Vec<u32>,
}

/// A row/column cell range, inclusive.
type Span = (usize, usize, usize, usize);

fn cell(v: f64, origin: f64, n: usize) -> usize {
    // A float cast saturates (below zero and NaN to 0), so the fold into the grid needs no more.
    (((v - origin) / CELL_DEG).floor() as usize).min(n.saturating_sub(1))
}

fn span(south: f64, north: f64, west: f64, east: f64) -> Span {
    (
        cell(south, -90.0, ROWS),
        cell(north, -90.0, ROWS),
        cell(west, -180.0, COLS),
        cell(east, -180.0, COLS),
    )
}

/// The box of the positions the area's overlaps can reach, (south, north, west, east); None if
/// the area is to be checked always.
fn area_box(area: &Area) -> Option<(f64, f64, f64, f64)> {
    let (s, n, w, e) = match area {
        Area::Box(s, n, w, e) => {
            if !(s.is_finite() && n.is_finite() && w.is_finite() && e.is_finite()) || s > n || w > e
            {
                return None;
            }
            (*s, *n, *w, *e)
        }
        Area::Circle(la, lo, r) => {
            let cos = oa_math::cos(la.to_radians()).abs();
            if !(la.is_finite() && lo.is_finite() && r.is_finite())
                || *r < 0.0
                || !circle_cos_fits(cos)
            {
                return None;
            }
            (
                la - r / M,
                la + r / M,
                lo - r / (M * cos),
                lo + r / (M * cos),
            )
        }
        Area::Polygon(v) => {
            let (mut s, mut n, mut w, mut e) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for &(y, x) in v {
                if !(y.is_finite() && x.is_finite()) {
                    return None;
                }
                (s, n, w, e) = (s.min(y), n.max(y), w.min(x), e.max(x));
            }
            if v.is_empty() {
                return None;
            }
            (s, n, w, e)
        }
    };
    let (s, n, w, e) = (s - PAD_DEG, n + PAD_DEG, w - PAD_DEG, e + PAD_DEG);
    // A box that reaches across the antimeridian (or past it, as a longitude given beyond 180 is)
    // is met by queries on the other side, which the grid has no cell for: checked always.
    if w < -180.0 || e > 180.0 {
        return None;
    }
    Some((s, n, w, e))
}

/// True if a circle whose centre has this |cosine of latitude| may be gridded.
fn circle_cos_fits(cos: f64) -> bool {
    cos >= MIN_CIRCLE_COS
}

fn index(row: usize, col: usize) -> usize {
    row.saturating_mul(COLS).saturating_add(col)
}

impl AreaGrid {
    /// The size of the grid's buffers, for the scale tool's memory report.
    pub(crate) fn memory_rows(&self, rows: &mut crate::scale_memory::Rows) {
        let holder = crate::scale_memory::RUNTIME;
        rows.vec(holder, "MSAW area grid", &self.starts);
        rows.vec(holder, "MSAW area grid", &self.items);
        rows.vec(holder, "MSAW area grid", &self.always);
    }
}

impl AreaGrid {
    pub fn empty() -> Self {
        Self {
            starts: Vec::new(),
            items: Vec::new(),
            always: Vec::new(),
        }
    }

    /// The grid of `areas`, which a lookup must be given again (it holds positions in the slice).
    pub fn build(areas: &[(Area, i32)]) -> Self {
        let spans: Vec<Option<Span>> = areas
            .iter()
            .map(|(a, _)| {
                let (s, n, w, e) = area_box(a)?;
                let sp = span(s, n, w, e);
                let fits =
                    sp.1.saturating_sub(sp.0) < MAX_SPAN && sp.3.saturating_sub(sp.2) < MAX_SPAN;
                fits.then_some(sp)
            })
            .collect();
        let mut starts = vec![0u32; ROWS * COLS + 1];
        let mut always = Vec::new();
        for (k, sp) in spans.iter().enumerate() {
            match sp {
                None => always.push(k as u32),
                Some((r0, r1, c0, c1)) => {
                    for r in *r0..=*r1 {
                        for c in *c0..=*c1 {
                            if let Some(n) = starts.get_mut(index(r, c).saturating_add(1)) {
                                *n += 1;
                            }
                        }
                    }
                }
            }
        }
        for i in 1..starts.len() {
            let prev = starts.get(i - 1).copied().unwrap_or(0);
            if let Some(n) = starts.get_mut(i) {
                *n += prev;
            }
        }
        let total = starts.last().copied().unwrap_or(0) as usize;
        let mut items = vec![0u32; total];
        let mut fill = starts.clone();
        for (k, sp) in spans.iter().enumerate() {
            if let Some((r0, r1, c0, c1)) = sp {
                for r in *r0..=*r1 {
                    for c in *c0..=*c1 {
                        let i = index(r, c);
                        let at = fill.get(i).copied().unwrap_or(0) as usize;
                        if let Some(slot) = items.get_mut(at) {
                            *slot = k as u32;
                        }
                        if let Some(f) = fill.get_mut(i) {
                            *f += 1;
                        }
                    }
                }
            }
        }
        Self {
            starts,
            items,
            always,
        }
    }

    /// How many areas are checked always, and how many (area, cell) entries the grid holds.
    #[cfg(test)]
    pub fn sizes(&self) -> (usize, usize) {
        (self.always.len(), self.items.len())
    }

    /// A copy, with the allocations refused instead of aborting.
    pub fn checkpoint(&self) -> Option<Self> {
        Some(Self {
            starts: crate::checkpoint::clone_vec(&self.starts, self.starts.capacity()).ok()?,
            items: crate::checkpoint::clone_vec(&self.items, self.items.capacity()).ok()?,
            always: crate::checkpoint::clone_vec(&self.always, self.always.capacity()).ok()?,
        })
    }

    /// The highest `ft` of the `areas` (the slice this grid was built from) whose circle overlap
    /// holds; [`FLOOR_NONE`] if none does.
    pub fn highest(&self, areas: &[(Area, i32)], lat: f64, lon: f64, rad: f64) -> i32 {
        let mut best = FLOOR_NONE;
        let mut test = |k: u32| {
            if let Some((a, ft)) = areas.get(k as usize) {
                if a.overlaps(lat, lon, rad) {
                    best = best.max(*ft);
                }
            }
        };
        match query_span(areas.len(), lat, lon, rad).filter(|_| !self.starts.is_empty()) {
            None => (0..areas.len()).for_each(|k| test(k as u32)),
            Some(sp) => self.candidates(sp, &mut test),
        }
        best
    }

    /// Calls `f` with the position of every area the grid keeps for the cells of `sp`, and every
    /// area checked always (an area in several cells is given more than once).
    fn candidates(&self, (r0, r1, c0, c1): Span, f: &mut impl FnMut(u32)) {
        for &k in &self.always {
            f(k);
        }
        for r in r0..=r1 {
            let (from, to) = (index(r, c0), index(r, c1).saturating_add(1));
            let lo = self.starts.get(from).copied().unwrap_or(0) as usize;
            let hi = self.starts.get(to).copied().unwrap_or(0) as usize;
            for &k in self.items.get(lo..hi).unwrap_or(&[]) {
                f(k);
            }
        }
    }
}

/// The cells a query circle can reach, widened as the module comment says; `None` where the whole
/// list of areas is to be scanned instead (a query that is not a finite circle, or one whose box
/// holds more cells than there are areas).
fn query_span(n_areas: usize, lat: f64, lon: f64, rad: f64) -> Option<Span> {
    if !(lat.is_finite() && lon.is_finite() && rad.is_finite() && rad >= 0.0) {
        return None;
    }
    let cos = oa_math::cos(lat.to_radians()).clamp(0.01, MIN_CIRCLE_COS);
    let half_lat = rad / M + PAD_DEG;
    let half_lon = rad / (M * cos) + PAD_DEG;
    // A query whose box reaches across the antimeridian meets areas on the other side of it: the
    // linear scan, which `overlaps` answers by the shorter way round.
    if lon - half_lon < -180.0 || lon + half_lon > 180.0 {
        return None;
    }
    let sp = span(
        lat - half_lat,
        lat + half_lat,
        lon - half_lon,
        lon + half_lon,
    );
    let cells = (sp.1 - sp.0 + 1).saturating_mul(sp.3 - sp.2 + 1);
    (cells <= n_areas).then_some(sp)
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

    const NAN: f64 = f64::NAN;

    fn visited(g: &AreaGrid, sp: Span) -> Vec<u32> {
        let mut v = Vec::new();
        g.candidates(sp, &mut |k| v.push(k));
        v.sort_unstable();
        v
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_box_of_each_area_is_the_region_its_overlap_can_reach_plus_the_pad() {
        let p = PAD_DEG;
        assert_eq!(
            area_box(&Area::Box(1.0, 2.0, 3.0, 5.0)),
            Some((1.0 - p, 2.0 + p, 3.0 - p, 5.0 + p))
        );
        // A box of no extent is still a box.
        assert!(area_box(&Area::Box(1.0, 1.0, 3.0, 3.0)).is_some());
        // The circle: radius over metres per degree in latitude, widened by the cosine in longitude.
        let cos = 60.0f64.to_radians().cos().abs();
        assert_eq!(
            area_box(&Area::Circle(60.0, 10.0, 20_000.0)),
            Some((
                60.0 - 20_000.0 / M - p,
                60.0 + 20_000.0 / M + p,
                10.0 - 20_000.0 / (M * cos) - p,
                10.0 + 20_000.0 / (M * cos) + p
            ))
        );
        assert!(area_box(&Area::Circle(60.0, 10.0, 0.0)).is_some());
        assert_eq!(
            area_box(&Area::Polygon(vec![(1.0, 9.0), (4.0, 2.0), (-3.0, 5.0)])),
            Some((-3.0 - p, 4.0 + p, 2.0 - p, 9.0 + p))
        );
        // One vertex is a box of no extent.
        assert_eq!(
            area_box(&Area::Polygon(vec![(1.0, 2.0)])),
            Some((1.0 - p, 1.0 + p, 2.0 - p, 2.0 + p))
        );
    }

    // REQ: OA-MSAW-093
    #[test]
    fn an_area_across_the_antimeridian_is_checked_always_and_a_query_across_it_is_the_linear_scan()
    {
        // A box that reaches past 180 either way, and a circle whose box does, have no box.
        assert_eq!(area_box(&Area::Box(10.0, 12.0, 179.9, 180.5)), None);
        assert_eq!(area_box(&Area::Box(10.0, 12.0, -180.5, -179.9)), None);
        assert_eq!(area_box(&Area::Circle(11.0, 179.995, 5_000.0)), None);
        assert!(area_box(&Area::Circle(11.0, 100.0, 5_000.0)).is_some());
        // A query within reach of the line is no span; one far from it is.
        assert_eq!(query_span(100, 11.0, 179.99, 5_000.0), None);
        assert_eq!(query_span(100, 11.0, -179.99, 5_000.0), None);
        assert!(query_span(100, 11.0, 100.0, 5_000.0).is_some());
        // The grid agrees with the scan across the line: an area on the west side, a query on the
        // east side.
        let areas = vec![
            (Area::Box(10.0, 12.0, -180.0, -179.9), 400),
            (Area::Circle(11.0, -179.99, 3_000.0), 300),
            (Area::Box(10.0, 12.0, 0.0, 1.0), 100),
        ];
        let g = AreaGrid::build(&areas);
        for (lat, lon, rad, want) in [
            (11.0, 179.99, 1_200.0, 400),
            (11.0, 179.995, 100.0, 300),
            (11.0, 179.995, 600.0, 400),
            (11.0, 0.5, 100.0, 100),
            (11.0, 100.0, 1_200.0, FLOOR_NONE),
        ] {
            assert_eq!(g.highest(&areas, lat, lon, rad), want, "{lat} {lon} {rad}");
        }
    }

    // REQ: OA-MSAW-058
    #[test]
    fn an_area_with_a_bad_bound_has_no_box_and_is_checked_always() {
        for bad in [
            Area::Box(NAN, 2.0, 3.0, 5.0),
            Area::Box(1.0, NAN, 3.0, 5.0),
            Area::Box(1.0, 2.0, NAN, 5.0),
            Area::Box(1.0, 2.0, 3.0, NAN),
            Area::Box(1.0, f64::INFINITY, 3.0, 5.0),
            Area::Box(1.0, 2.0, 3.0, f64::INFINITY),
            Area::Box(2.0, 1.0, 3.0, 5.0),
            Area::Box(1.0, 2.0, 5.0, 3.0),
            Area::Circle(NAN, 0.0, 1.0),
            Area::Circle(0.0, NAN, 1.0),
            Area::Circle(0.0, 0.0, NAN),
            Area::Circle(0.0, 0.0, -0.5),
            Area::Circle(0.0, f64::INFINITY, 1.0),
            Area::Polygon(Vec::new()),
            Area::Polygon(vec![(NAN, 1.0)]),
            Area::Polygon(vec![(1.0, 1.0), (2.0, NAN)]),
            Area::Polygon(vec![(f64::INFINITY, 1.0)]),
        ] {
            assert_eq!(area_box(&bad), None, "{bad:?}");
        }
    }

    // REQ: OA-MSAW-058
    #[test]
    fn a_circle_is_gridded_from_a_cosine_of_a_fifth_up() {
        assert!(circle_cos_fits(MIN_CIRCLE_COS));
        assert!(circle_cos_fits(0.200_000_000_000_000_1));
        assert!(!circle_cos_fits(0.199_999_999_999_999_9));
        assert!(circle_cos_fits(1.0));
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_cells_fold_into_the_grid_at_both_ends() {
        assert_eq!(cell(-90.0, -90.0, ROWS), 0);
        assert_eq!(cell(-88.1, -90.0, ROWS), 0);
        assert_eq!(cell(-88.0, -90.0, ROWS), 1);
        assert_eq!(cell(89.9, -90.0, ROWS), 89);
        assert_eq!(cell(90.0, -90.0, ROWS), 89);
        assert_eq!(cell(500.0, -90.0, ROWS), 89);
        assert_eq!(cell(-500.0, -90.0, ROWS), 0);
        assert_eq!(cell(NAN, -90.0, ROWS), 0);
        assert_eq!(cell(-180.0, -180.0, COLS), 0);
        assert_eq!(cell(179.9, -180.0, COLS), 179);
        assert_eq!(cell(-178.1, -180.0, COLS), 0);
        assert_eq!(cell(-177.9, -180.0, COLS), 1);
        assert_eq!(cell(-176.0, -180.0, COLS), 2);
        assert_eq!(cell(359.0, -180.0, COLS), 179);
        assert_eq!(cell(1e9, -180.0, COLS), 179);
        assert_eq!(span(-90.0, 90.0, -180.0, 180.0), (0, 89, 0, 179));
        assert_eq!(
            (index(0, 0), index(0, 1), index(1, 0), index(2, 3)),
            (0, 1, 180, 363)
        );
    }

    // REQ: OA-MSAW-058
    #[test]
    fn a_query_visits_the_areas_of_its_cells_and_those_checked_always_only() {
        let areas = vec![
            (Area::Box(10.5, 10.9, 20.5, 20.9), 1),
            (Area::Box(10.5, 10.9, 24.5, 24.9), 2),
            (Area::Box(-40.9, -40.5, 100.5, 100.9), 3),
            (Area::Box(NAN, 0.0, 0.0, 0.0), 4),
            (Area::Box(10.5, 10.9, 20.5, 20.9), 5),
        ];
        let g = AreaGrid::build(&areas);
        assert_eq!(g.sizes(), (1, 3 + 1));
        let at = |lat: f64, lon: f64, rad: f64| {
            visited(&g, query_span(areas.len(), lat, lon, rad).unwrap())
        };
        assert_eq!(at(10.7, 20.7, 0.0), vec![0, 3, 4]);
        assert_eq!(at(10.7, 24.7, 0.0), vec![1, 3]);
        assert_eq!(at(-40.7, 100.7, 0.0), vec![2, 3]);
        assert_eq!(at(60.0, 60.0, 0.0), vec![3]);
        // A circle of 30 km reaches 1.35 degrees of longitude here (the cosine is floored at a
        // fifth for the grid), so a point 1.8 degrees east of the area still takes its cell, and
        // one 2.3 degrees east takes the next cell too.
        assert_eq!(at(10.7, 22.5, 30_000.0), vec![0, 3, 4]);
        assert_eq!(at(10.7, 23.0, 30_000.0), vec![0, 1, 3, 4]);
        assert_eq!(at(11.9, 20.7, 0.0), vec![0, 3, 4]);
        assert_eq!(at(12.1, 20.7, 0.0), vec![3]);
        assert_eq!(at(12.1, 20.7, 20_000.0), vec![0, 3, 4]);
    }

    // REQ: OA-MSAW-058
    #[test]
    fn a_query_with_more_cells_than_areas_or_no_circle_scans_every_area() {
        // 1 cell: a point query.
        assert!(query_span(1, 10.7, 20.7, 0.0).is_some());
        assert_eq!(query_span(1, 10.7, 20.7, 0.0), Some((50, 50, 100, 100)));
        // 0.54 degrees of latitude and 2.7 of longitude: 2 rows by 2 columns.
        let sp = query_span(4, 10.0, 20.0, 30_000.0).unwrap();
        assert_eq!(sp, (49, 50, 99, 100));
        assert_eq!(query_span(5, 10.0, 20.0, 30_000.0), Some(sp));
        assert_eq!(query_span(3, 10.0, 20.0, 30_000.0), None);
        for bad in [
            (NAN, 0.0, 1.0),
            (0.0, NAN, 1.0),
            (0.0, 0.0, NAN),
            (0.0, 0.0, f64::INFINITY),
            (f64::INFINITY, 0.0, 1.0),
            (0.0, f64::INFINITY, 1.0),
            (0.0, 0.0, -1.0),
        ] {
            assert_eq!(query_span(1_000_000, bad.0, bad.1, bad.2), None, "{bad:?}");
        }
        // On a cell edge the pad takes both cells: four of them.
        assert_eq!(query_span(3, 0.0, 0.0, 0.0), None);
        assert_eq!(query_span(4, 0.0, 0.0, 0.0), Some((44, 45, 89, 90)));
        // The empty grid scans.
        let g = AreaGrid::empty();
        let areas = vec![(Area::Box(0.0, 1.0, 0.0, 1.0), 77)];
        assert_eq!(g.highest(&areas, 0.5, 0.5, 0.0), 77);
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_highest_overlapped_clearance_wins_on_the_grid_and_on_the_scan() {
        let areas = vec![
            (Area::Box(0.0, 1.0, 0.0, 1.0), 900),
            (Area::Box(0.0, 1.0, 0.0, 1.0), 300),
            (Area::Circle(0.5, 0.5, 100.0), 500),
            (Area::Box(5.0, 6.0, 5.0, 6.0), 4_000),
        ];
        let g = AreaGrid::build(&areas);
        // On the grid (4 areas, one cell) and, with a huge radius, on the scan.
        assert_eq!(g.highest(&areas, 0.5, 0.5, 0.0), 900);
        assert_eq!(g.highest(&areas, 0.5, 0.5, 1e12), 4_000);
        assert_eq!(g.highest(&areas, 5.5, 5.5, 0.0), 4_000);
        assert_eq!(g.highest(&areas, 3.0, 3.0, 0.0), FLOOR_NONE);
        let low = vec![
            (Area::Box(0.0, 1.0, 0.0, 1.0), 300),
            (Area::Box(0.0, 1.0, 0.0, 1.0), 900),
        ];
        assert_eq!(AreaGrid::build(&low).highest(&low, 0.5, 0.5, 0.0), 900);
        assert_eq!(
            AreaGrid::build(&low).highest(&low, 0.5, 0.5, f64::NAN),
            FLOOR_NONE
        );
    }

    // REQ: OA-MSAW-093
    #[test]
    fn a_box_or_a_query_that_reaches_exactly_to_the_line_is_still_on_one_side_of_it() {
        // The least east edge whose padded edge is exactly 180 degrees.
        let mut e = 180.0 - PAD_DEG;
        for _ in 0..16 {
            if e + PAD_DEG < 180.0 {
                e = e.next_up();
            } else if e + PAD_DEG > 180.0 {
                e = e.next_down();
            }
        }
        assert_eq!(e + PAD_DEG, 180.0);
        assert!(area_box(&Area::Box(10.0, 12.0, 100.0, e)).is_some());
        assert_eq!(area_box(&Area::Box(10.0, 12.0, 100.0, e.next_up())), None);
        // And the least west edge whose padded edge is exactly -180 degrees.
        let mut w = -180.0 + PAD_DEG;
        for _ in 0..16 {
            if w - PAD_DEG > -180.0 {
                w = w.next_down();
            } else if w - PAD_DEG < -180.0 {
                w = w.next_up();
            }
        }
        assert_eq!(w - PAD_DEG, -180.0);
        assert!(area_box(&Area::Box(10.0, 12.0, w, 100.0)).is_some());
        assert_eq!(area_box(&Area::Box(10.0, 12.0, w.next_down(), 100.0)), None);
        // A query whose box ends exactly on the line, either side of it.
        let (lat, rad) = (11.0_f64, 5_000.0_f64);
        let cos = lat.to_radians().cos().clamp(0.01, MIN_CIRCLE_COS);
        let half_lon = rad / (M * cos) + PAD_DEG;
        let mut east = 180.0 - half_lon;
        let mut west = -180.0 + half_lon;
        for _ in 0..16 {
            if east + half_lon < 180.0 {
                east = east.next_up();
            } else if east + half_lon > 180.0 {
                east = east.next_down();
            }
            if west - half_lon > -180.0 {
                west = west.next_down();
            } else if west - half_lon < -180.0 {
                west = west.next_up();
            }
        }
        assert_eq!((east + half_lon, west - half_lon), (180.0, -180.0));
        assert!(query_span(1_000, lat, east, rad).is_some());
        assert!(query_span(1_000, lat, west, rad).is_some());
        assert_eq!(query_span(1_000, lat, east.next_up(), rad), None);
        assert_eq!(query_span(1_000, lat, west.next_down(), rad), None);
        // Far from the line on the west side is a span, not the scan.
        assert!(query_span(1_000, lat, -100.0, rad).is_some());
    }
}
