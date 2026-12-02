//! A fixed grid over the bounding boxes of the clearance areas, so a lookup circle visits only the
//! areas near it instead of every one. The answer is exactly that of the linear scan: the highest
//! `ft` of the areas whose [`Area::overlaps`] holds, [`FLOOR_NONE`] if none does. The grid only
//! chooses which areas to test; each is still tested with `overlaps` itself.
//!
//! The grid boxes come from the region `overlaps` can return true for, for a query circle of
//! radius `rad` at (`lat`, `lon`), with `M` the metres per degree and `cos` the query's cosine of
//! latitude, floored at 0.01 (no longitude wrap exists in `overlaps`: longitudes are compared as
//! plain numbers, so the antimeridian is only a place where the numbers keep going past 180):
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
    // A float cast saturates, so the fold into the grid needs no range check.
    let i = ((v - origin) / CELL_DEG).floor();
    if i < 0.0 {
        0
    } else {
        (i as usize).min(n.saturating_sub(1))
    }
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
            let cos = la.to_radians().cos().abs();
            if !(la.is_finite() && lo.is_finite() && r.is_finite())
                || *r < 0.0
                || cos < MIN_CIRCLE_COS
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
    Some((s - PAD_DEG, n + PAD_DEG, w - PAD_DEG, e + PAD_DEG))
}

fn index(row: usize, col: usize) -> usize {
    row.saturating_mul(COLS).saturating_add(col)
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
        let linear = || {
            let mut best = FLOOR_NONE;
            for (a, ft) in areas {
                if *ft > best && a.overlaps(lat, lon, rad) {
                    best = *ft;
                }
            }
            best
        };
        if !(lat.is_finite() && lon.is_finite() && rad.is_finite() && rad >= 0.0)
            || self.starts.is_empty()
        {
            return linear();
        }
        let cos = lat.to_radians().cos().clamp(0.01, MIN_CIRCLE_COS);
        let half_lat = rad * (1.0 + 1e-9) / M + PAD_DEG;
        let half_lon = rad * (1.0 + 1e-9) / (M * cos) + PAD_DEG;
        let (r0, r1, c0, c1) = span(
            lat - half_lat,
            lat + half_lat,
            lon - half_lon,
            lon + half_lon,
        );
        let cells = (r1 - r0 + 1).saturating_mul(c1 - c0 + 1);
        if cells > areas.len() {
            return linear();
        }
        let mut best = FLOOR_NONE;
        let mut test = |k: u32| {
            if let Some((a, ft)) = areas.get(k as usize) {
                if *ft > best && a.overlaps(lat, lon, rad) {
                    best = *ft;
                }
            }
        };
        for &k in &self.always {
            test(k);
        }
        for r in r0..=r1 {
            let (from, to) = (index(r, c0), index(r, c1).saturating_add(1));
            let lo = self.starts.get(from).copied().unwrap_or(0) as usize;
            let hi = self.starts.get(to).copied().unwrap_or(0) as usize;
            for &k in self.items.get(lo..hi).unwrap_or(&[]) {
                test(k);
            }
        }
        best
    }
}
