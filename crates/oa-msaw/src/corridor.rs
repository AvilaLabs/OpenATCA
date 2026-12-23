//! The grid index of the corridors: every corridor is entered under each 0.1-degree cell its
//! bounding box touches, so that a point looks at the corridors of its own cell and not at all of
//! them. A point is only ever inside a corridor whose bounding box holds the point's centre, so the
//! answer is that of looking at every corridor ([`crate::calc::corridor_hit_linear`], tested
//! against). Core (pure).

use alloc::vec::Vec;

use crate::calc::{
    aligned, corridor_hit_for_geom, corridor_hit_geom, hit_union, runway_elev_at, CorridorGeom,
    M_PER_DEG, RAD_PER_DEG,
};
use crate::types::{Corridor, CorridorHit, MsawConfig, SamplePoint};

/// The cell of the index, 1e-7 degree (0.1 degree).
const CELL_E7: i32 = 1_000_000;
/// A bounding box is widened by this, 1e-7 degree (22 m), which covers the rounding of the
/// corner positions and of a point's coordinates.
const MARGIN_E7: f64 = 2_000.0;
/// The cells of a whole turn of longitude.
const RING_CELLS: i32 = (3_600_000_000_i64 / CELL_E7 as i64) as i32;

/// A column carried across the antimeridian onto the ring of columns `-RING_CELLS / 2` to
/// `RING_CELLS / 2 - 1` (OA-MSAW-093): east of 180 is west of -180. A column inside is unchanged.
fn fold_col(col: i32) -> i32 {
    let r = i32::rem_euclid(col, RING_CELLS);
    if r >= RING_CELLS / 2 {
        r - RING_CELLS
    } else {
        r
    }
}

/// The last of `RING_CELLS` columns from `first`: a span past a whole turn is the whole ring.
fn last_col(first: i32, last: i32) -> i32 {
    last.min(first.saturating_add(RING_CELLS - 1))
}

/// The entries of the index: (cell latitude, cell longitude, corridor number), sorted.
// A7.2: cold struct (one per run), size guard waived
#[derive(Debug, Default)]
pub struct CorridorIndex {
    entries: Vec<(i32, i32, u16)>,
    /// The query-independent values of each corridor, by corridor number.
    geoms: Vec<CorridorGeom>,
}

/// The working space of [`CorridorIndex::near_into`]: the corridors found, and for each corridor
/// the number of the last query that found it (a stamp, so that a corridor met again in another
/// cell of the same query is known without a search of the list). Reused by every query.
// A7.2: cold struct (one per caller), size guard waived
#[derive(Debug, Default)]
pub struct NearScratch {
    found: Vec<u16>,
    stamp: Vec<u32>,
    generation: u32,
}

impl NearScratch {
    pub fn new() -> Self {
        Self::default()
    }

    /// The corridors the last query found, in the order found.
    pub fn found(&self) -> &[u16] {
        &self.found
    }
}

impl CorridorIndex {
    /// How many entries the index holds (a corridor has one for each cell its box touches).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries, read only: for the memory report of the scale tool.
    pub fn entries(&self) -> &Vec<(i32, i32, u16)> {
        &self.entries
    }

    pub fn checkpoint(&self) -> Option<Self> {
        let mut entries = Vec::new();
        entries.try_reserve_exact(self.entries.len()).ok()?;
        entries.extend(self.entries.iter().copied());
        let mut geoms = Vec::new();
        geoms.try_reserve_exact(self.geoms.len()).ok()?;
        geoms.extend(self.geoms.iter().copied());
        Some(Self { entries, geoms })
    }

    /// [`corridor_hit_for`](crate::calc::corridor_hit_for) of corridor `k` of `cfg` (the
    /// configuration the index was built from), from the values held at build; `None` for a
    /// number that names no corridor.
    pub fn hit_for(
        &self,
        cfg: &MsawConfig,
        k: u16,
        lat_e7: i32,
        lon_e7: i32,
        radius_m: f64,
        track_deg: i16,
    ) -> Option<CorridorHit> {
        let c = cfg.corridors.get(usize::from(k))?;
        let g = self.geoms.get(usize::from(k))?;
        corridor_hit_for_geom(c, g, lat_e7, lon_e7, radius_m, track_deg, cfg)
    }

    /// [`corridor_hit_ft`](crate::calc::corridor_hit_ft) of corridor `k` of `cfg`, likewise.
    pub fn hit_ft(
        &self,
        cfg: &MsawConfig,
        k: u16,
        lat_e7: i32,
        lon_e7: i32,
        radius_m: f64,
    ) -> Option<CorridorHit> {
        let c = cfg.corridors.get(usize::from(k))?;
        let g = self.geoms.get(usize::from(k))?;
        corridor_hit_geom(c, g, lat_e7, lon_e7, radius_m, cfg)
    }
}

/// The cells, as (south, north, west, east) inclusive, that the bounding box of the corridor
/// touches. The corners are put where `corridor_hit_ft` puts the frame of the corridor.
// E8: the values are held within the i32 range before the cast.
#[allow(clippy::cast_possible_truncation)]
fn cells_of(c: &Corridor) -> (i32, i32, i32, i32) {
    let thr_lat = f64::from(c.thr_lat_e7) * 1.0e-7;
    let cos_lat = oa_math::cos(thr_lat * RAD_PER_DEG);
    let (sin_b, cos_b) = oa_math::sin_cos(c.out_bearing_deg * RAD_PER_DEG);
    let (mut la0, mut la1) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut lo0, mut lo1) = (f64::INFINITY, f64::NEG_INFINITY);
    for (along, cross) in [
        (0.0, -c.near_half_width_m),
        (0.0, c.near_half_width_m),
        (c.length_m, c.far_half_width_m),
        (c.length_m, -c.far_half_width_m),
    ] {
        let dx = along * sin_b + cross * cos_b;
        let dy = along * cos_b - cross * sin_b;
        let la = f64::from(c.thr_lat_e7) + dy / M_PER_DEG * 1.0e7;
        let lo = f64::from(c.thr_lon_e7) + dx / (M_PER_DEG * cos_lat) * 1.0e7;
        la0 = oa_math::min_f64(la0, la);
        la1 = oa_math::max_f64(la1, la);
        lo0 = oa_math::min_f64(lo0, lo);
        lo1 = oa_math::max_f64(lo1, lo);
    }
    let cell =
        |v: f64| oa_math::clamp_f64(oa_ieee::floor(v / f64::from(CELL_E7)), -2.0e3, 2.0e3) as i32;
    (
        cell(la0 - MARGIN_E7),
        cell(la1 + MARGIN_E7),
        cell(lo0 - MARGIN_E7),
        cell(lo1 + MARGIN_E7),
    )
}

/// The index of the corridors of `cfg`, or the refusal if the allocator has no room.
pub fn corridor_index_new(cfg: &MsawConfig) -> Result<CorridorIndex, &'static str> {
    let mut n = 0u64;
    for c in cfg.corridors.iter() {
        let (a0, a1, b0, b1) = cells_of(c);
        let (h, w) = (i64::from(a1 - a0) + 1, i64::from(last_col(b0, b1) - b0) + 1);
        n = n.saturating_add(h.saturating_mul(w).unsigned_abs());
    }
    let mut entries: Vec<(i32, i32, u16)> = Vec::new();
    entries
        .try_reserve_exact(usize::try_from(n).map_err(|_| "corridors: the index is too large")?)
        .map_err(|_| "corridors: the index cannot be allocated")?;
    for (k, c) in cfg.corridors.iter().enumerate() {
        let (a0, a1, b0, b1) = cells_of(c);
        let k = u16::try_from(k).map_err(|_| "corridors")?;
        for a in a0..=a1 {
            for b in b0..=last_col(b0, b1) {
                entries.push((a, fold_col(b), k));
            }
        }
    }
    entries.sort_unstable();
    let mut geoms: Vec<CorridorGeom> = Vec::new();
    geoms
        .try_reserve_exact(cfg.corridors.len())
        .map_err(|_| "corridors: the index cannot be allocated")?;
    geoms.extend(cfg.corridors.iter().map(CorridorGeom::of));
    Ok(CorridorIndex { entries, geoms })
}

impl CorridorIndex {
    /// The numbers of the corridors whose cells the box of `radius_m` around a point touches (a
    /// superset of those that can hold or reach a circle of that radius), each once, in the order
    /// the cells list them.
    pub fn near(&self, lat_e7: i32, lon_e7: i32, radius_m: f64) -> Vec<u16> {
        let mut scratch = NearScratch::new();
        self.near_into(lat_e7, lon_e7, radius_m, &mut scratch);
        scratch.found
    }

    /// [`near`](Self::near) into the caller's scratch, which holds the answer until the next
    /// query. No allocation once the scratch has met an index of this size.
    // E8: the values are held within the i32 range before the cast.
    #[allow(clippy::cast_possible_truncation)]
    pub fn near_into<'a>(
        &self,
        lat_e7: i32,
        lon_e7: i32,
        radius_m: f64,
        scratch: &'a mut NearScratch,
    ) -> &'a [u16] {
        let dlat = radius_m / M_PER_DEG * 1.0e7 + MARGIN_E7;
        // The widest the degree of longitude is: the narrowest, at the latitude of the point.
        let cos_lat =
            oa_math::max_f64(oa_math::cos(f64::from(lat_e7) * 1.0e-7 * RAD_PER_DEG), 0.05);
        let dlon = radius_m / (M_PER_DEG * cos_lat) * 1.0e7 + MARGIN_E7;
        let cell = |v: f64| {
            oa_math::clamp_f64(oa_ieee::floor(v / f64::from(CELL_E7)), -2.0e3, 2.0e3) as i32
        };
        let (a0, a1) = (
            cell(f64::from(lat_e7) - dlat),
            cell(f64::from(lat_e7) + dlat),
        );
        let (b0, b1) = (
            cell(f64::from(lon_e7) - dlon),
            cell(f64::from(lon_e7) + dlon),
        );
        scratch.found.clear();
        // Grown to one stamp per corridor of the index, never shrunk.
        let stamps = self.geoms.len().max(scratch.stamp.len());
        scratch.stamp.resize(stamps, 0);
        scratch.generation = scratch.generation.wrapping_add(1);
        if scratch.generation == 0 {
            // The stamps have come round: none may survive into the new count.
            scratch.stamp.fill(0);
            scratch.generation = 1;
        }
        let generation = scratch.generation;
        for a in a0..=a1 {
            for b in b0..=last_col(b0, b1) {
                let b = fold_col(b);
                let from = self.entries.partition_point(|&(x, y, _)| (x, y) < (a, b));
                for &(x, y, k) in self.entries.get(from..).unwrap_or(&[]) {
                    if (x, y) != (a, b) {
                        break;
                    }
                    match scratch.stamp.get_mut(usize::from(k)) {
                        Some(seen) if *seen == generation => {}
                        Some(seen) => {
                            *seen = generation;
                            scratch.found.push(k);
                        }
                        // A number past the corridors of the index (none is built): by search.
                        None => {
                            if !scratch.found.contains(&k) {
                                scratch.found.push(k);
                            }
                        }
                    }
                }
            }
        }
        &scratch.found
    }
}

/// What the corridors say of a point: the union of the hits of the corridors of the point's cell
/// that hold the point's whole query circle, `None` if none does.
pub fn corridor_hit_at(
    cfg: &MsawConfig,
    ix: &CorridorIndex,
    p: &SamplePoint,
) -> Option<CorridorHit> {
    let cell = (
        i32::div_euclid(p.lat_e7, CELL_E7),
        i32::div_euclid(p.lon_e7, CELL_E7),
    );
    let from = ix.entries.partition_point(|&(a, b, _)| (a, b) < cell);
    let mut best: Option<CorridorHit> = None;
    for &(a, b, k) in ix.entries.get(from..).unwrap_or(&[]) {
        if (a, b) != cell {
            break;
        }
        if let Some(h) = ix.hit_for(
            cfg,
            k,
            p.lat_e7,
            p.lon_e7,
            f64::from(p.radius_m),
            p.track_deg,
        ) {
            best = Some(hit_union(best, h));
        }
    }
    best
}

/// The runway elevation at a point if the point itself is over the pavement of a runway strip of the
/// point's cell (the lowest of them where strips overlap), see [`crate::calc::runway_elev_at`].
pub fn corridor_runway_elev_at(
    cfg: &MsawConfig,
    ix: &CorridorIndex,
    p: &SamplePoint,
    radius_m: f64,
) -> Option<i32> {
    let cell = (
        i32::div_euclid(p.lat_e7, CELL_E7),
        i32::div_euclid(p.lon_e7, CELL_E7),
    );
    let from = ix.entries.partition_point(|&(a, b, _)| (a, b) < cell);
    let mut best: Option<i32> = None;
    for &(a, b, k) in ix.entries.get(from..).unwrap_or(&[]) {
        if (a, b) != cell {
            break;
        }
        let Some(c) = cfg.corridors.get(usize::from(k)) else {
            continue;
        };
        if !aligned(c, p.track_deg, cfg.capture_heading_deg) {
            continue;
        }
        if let Some(e) = runway_elev_at(c, p.lat_e7, p.lon_e7, radius_m) {
            best = Some(best.map_or(e, |b| b.min(e)));
        }
    }
    best
}

#[cfg(kani)]
mod proofs {
    //! Kani proof harnesses (docs/VERIFICATION.md). Compiled only under `cargo kani`.
    use super::*;

    // REQ: OA-MSAW-093
    #[kani::proof]
    fn a_folded_column_is_a_column_of_the_ring_and_the_same_one_modulo_a_turn() {
        let col: i32 = kani::any();
        let folded = fold_col(col);
        let half = RING_CELLS / 2;
        assert!(folded >= -half && folded < half);
        assert!((i64::from(folded) - i64::from(col)).rem_euclid(i64::from(RING_CELLS)) == 0);
        // A column already inside the ring is unchanged.
        if col >= -half && col < half {
            assert!(folded == col);
        }
        kani::cover!(true, "a_folded_column_is_a_column_of_the_ring_and_the_same_one_modulo_a_turn reaches its end");
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use crate::calc::geom_tests::{config, random_corridor, Rng};
    use crate::calc::{corridor_hit_for, corridor_hit_ft};
    use alloc::vec;

    /// The old `near`: a fresh list, each corridor found tested against it by search.
    fn near_old(ix: &CorridorIndex, lat_e7: i32, lon_e7: i32, radius_m: f64) -> Vec<u16> {
        let dlat = radius_m / M_PER_DEG * 1.0e7 + MARGIN_E7;
        let cos_lat =
            oa_math::max_f64(oa_math::cos(f64::from(lat_e7) * 1.0e-7 * RAD_PER_DEG), 0.05);
        let dlon = radius_m / (M_PER_DEG * cos_lat) * 1.0e7 + MARGIN_E7;
        let cell = |v: f64| {
            oa_math::clamp_f64(oa_ieee::floor(v / f64::from(CELL_E7)), -2.0e3, 2.0e3) as i32
        };
        let (a0, a1) = (
            cell(f64::from(lat_e7) - dlat),
            cell(f64::from(lat_e7) + dlat),
        );
        let (b0, b1) = (
            cell(f64::from(lon_e7) - dlon),
            cell(f64::from(lon_e7) + dlon),
        );
        let mut out: Vec<u16> = Vec::new();
        for a in a0..=a1 {
            for b in b0..=b1 {
                let from = ix.entries.partition_point(|&(x, y, _)| (x, y) < (a, b));
                for &(x, y, k) in ix.entries.get(from..).unwrap_or(&[]) {
                    if (x, y) != (a, b) {
                        break;
                    }
                    if !out.contains(&k) {
                        out.push(k);
                    }
                }
            }
        }
        out
    }

    fn index_of(corridors: Vec<crate::types::Corridor>) -> (MsawConfig, CorridorIndex) {
        let mut cfg = config();
        cfg.corridors = corridors.into_boxed_slice();
        let ix = corridor_index_new(&cfg).expect("the index fits");
        (cfg, ix)
    }

    /// Corridors that share cells, so that one is met from several cells of a query.
    fn crowded(r: &mut Rng, n: usize) -> Vec<crate::types::Corridor> {
        (0..n)
            .map(|_| {
                let mut c = random_corridor(r);
                c.thr_lat_e7 = 400_000_000 + r.pick(60_000_000) as i32;
                c.thr_lon_e7 = -900_000_000 + r.pick(60_000_000) as i32;
                if c.length_m < 2_000.0 {
                    c.length_m = 2_000.0 + r.range(0.0, 30_000.0);
                }
                c
            })
            .collect()
    }

    // REQ: OA-MSAW-093
    #[test]
    fn the_columns_fold_across_180_and_a_span_is_held_to_one_turn() {
        let half = RING_CELLS / 2;
        assert_eq!((RING_CELLS, half), (3_600, 1_800));
        // The columns of the ring are -1,800 to 1,799; east of the last is the first.
        assert_eq!(fold_col(0), 0);
        assert_eq!(fold_col(half - 1), half - 1);
        assert_eq!(fold_col(half), -half);
        assert_eq!(fold_col(-half), -half);
        assert_eq!(fold_col(-half - 1), half - 1);
        assert_eq!(fold_col(RING_CELLS), 0);
        assert_eq!(fold_col(-RING_CELLS), 0);
        assert_eq!(fold_col(half + 5 * RING_CELLS), -half);
        // A span of a whole turn or more is the whole ring and no more; a short one is as it is.
        assert_eq!(last_col(0, 10), 10);
        assert_eq!(last_col(0, RING_CELLS - 1), RING_CELLS - 1);
        assert_eq!(last_col(0, 100_000), RING_CELLS - 1);
        assert_eq!(last_col(10, 100_000), 10 + RING_CELLS - 1);
        assert_eq!(last_col(-10, 100_000), RING_CELLS - 11);
        assert_eq!(last_col(i32::MAX - 3, i32::MAX), i32::MAX);
    }

    // REQ: OA-MSAW-093
    #[test]
    fn the_index_holds_exactly_the_entries_it_counted_across_180_and_near_the_pole() {
        let mut r = Rng(93);
        let mut list = Vec::new();
        for (lat, lon, length) in [
            (400_000_000, 1_799_950_000, 30_000.0),
            (400_000_000, -1_799_950_000, 30_000.0),
            (-250_000_000, 900_000_000, 2_000.0),
            (850_000_000, 0, 150_000.0),
        ] {
            let mut c = random_corridor(&mut r);
            c.thr_lat_e7 = lat;
            c.thr_lon_e7 = lon;
            c.length_m = length;
            c.out_bearing_deg = 90.0;
            list.push(c);
        }
        let (_cfg, ix) = index_of(list);
        assert!(!ix.entries.is_empty());
        // The count taken before the allocation is the count of entries pushed.
        assert_eq!(ix.entries.len(), ix.entries.capacity());
        // And of each corridor alone, whatever its shape: a count that is short or long by a whole
        // row of cells leaves the allocation not the size of the entries (a count half of the
        // true one would not, so the shapes are many).
        let mut shapes = [0usize; 4];
        for k in 0..120 {
            let mut c = random_corridor(&mut r);
            c.thr_lon_e7 = if k % 3 == 0 {
                1_799_000_000 + r.pick(2_000_000) as i32
            } else {
                c.thr_lon_e7
            };
            let (_cfg, one) = index_of(vec![c]);
            assert_eq!(one.entries.len(), one.entries.capacity(), "{k}: {c:?}");
            shapes[(one.entries.len() % 4).min(3)] += 1;
        }
        assert!(shapes.iter().filter(|n| **n > 0).count() >= 2, "{shapes:?}");
        // The two corridors at the line share cells on both sides of it.
        assert!(ix.entries.iter().any(|&(_, b, _)| b == -1_800));
        assert!(ix.entries.iter().any(|&(_, b, _)| b == 1_799));
    }

    // REQ: OA-MSAW-054
    #[test]
    fn the_scratch_lookup_finds_the_corridors_the_old_lookup_did_in_the_same_order() {
        let mut r = Rng(0x00C0_FFEE);
        let mut scratch = NearScratch::new();
        let mut longest = 0;
        let mut cases = 0;
        for round in 0..40 {
            let (_cfg, ix) = index_of(crowded(&mut r, [1, 3, 12, 60][round % 4]));
            for _ in 0..300 {
                let la = 400_000_000 + r.pick(70_000_000) as i32 - 5_000_000;
                let lo = -900_000_000 + r.pick(70_000_000) as i32 - 5_000_000;
                let rad = [0.0, 100.0, 5_000.0, 40_000.0, 150_000.0][r.pick(5) as usize];
                let old = near_old(&ix, la, lo, rad);
                longest = longest.max(old.len());
                assert_eq!(ix.near_into(la, lo, rad, &mut scratch), &old[..]);
                assert_eq!(scratch.found(), &old[..]);
                assert_eq!(ix.near(la, lo, rad), old);
                cases += 1;
            }
        }
        assert!(cases >= 12_000);
        // Some queries found several corridors, each met from more than one cell.
        assert!(longest >= 5, "{longest}");
    }

    // REQ: OA-MSAW-054
    #[test]
    fn a_corridor_met_in_several_cells_is_listed_once_and_a_scratch_is_reusable() {
        let mut r = Rng(5);
        let mut c = random_corridor(&mut r);
        c.thr_lat_e7 = 400_000_000;
        c.thr_lon_e7 = -900_000_000;
        c.length_m = 30_000.0;
        c.out_bearing_deg = 45.0;
        let (_cfg, ix) = index_of(vec![c, c]);
        assert!(ix.len() > 2);
        let mut s = NearScratch::new();
        assert_eq!(
            ix.near_into(400_000_000, -900_000_000, 20_000.0, &mut s),
            &[0, 1]
        );
        // The same scratch, asked again, and asked elsewhere, then again.
        assert_eq!(
            ix.near_into(400_000_000, -900_000_000, 20_000.0, &mut s),
            &[0, 1]
        );
        assert!(ix.near_into(0, 0, 100.0, &mut s).is_empty());
        assert_eq!(
            ix.near_into(400_000_000, -900_000_000, 0.0, &mut s),
            &[0, 1]
        );
        // A scratch that has served a larger index is as good for a smaller one.
        let (_c2, small) = index_of(vec![c]);
        assert_eq!(
            small.near_into(400_000_000, -900_000_000, 0.0, &mut s),
            &[0]
        );
    }

    // REQ: OA-MSAW-054
    #[test]
    fn a_number_past_the_stamps_is_still_listed_once_by_search() {
        // An index whose entries name corridors it holds no values for (none is built so): each is
        // listed once, in the order the cells give them.
        let ix = CorridorIndex {
            entries: vec![(0, 0, 7), (0, 1, 3), (0, 1, 7), (0, 2, 3)],
            geoms: Vec::new(),
        };
        let mut s = NearScratch::new();
        assert_eq!(ix.near_into(0, 0, 20_000.0, &mut s), &[7, 3]);
        assert!(s.stamp.is_empty());
        // A corridor with stamps and one without in the same query.
        let ix = CorridorIndex {
            entries: vec![(0, 0, 0), (0, 0, 5), (0, 1, 0), (0, 1, 5)],
            geoms: vec![CorridorGeom::default()],
        };
        let mut s = NearScratch::new();
        assert_eq!(ix.near_into(0, 0, 20_000.0, &mut s), &[0, 5]);
        assert_eq!(s.stamp, vec![1]);
    }

    // REQ: OA-MSAW-054
    #[test]
    fn a_stamp_count_that_wraps_clears_the_stamps() {
        let mut r = Rng(9);
        let mut c = random_corridor(&mut r);
        c.thr_lat_e7 = 400_000_000;
        c.thr_lon_e7 = -900_000_000;
        c.length_m = 10_000.0;
        let (_cfg, ix) = index_of(vec![c]);
        let mut s = NearScratch::new();
        assert_eq!(ix.near_into(400_000_000, -900_000_000, 0.0, &mut s), &[0]);
        assert_eq!(s.generation, 1);
        // The next count is zero: the stamps are cleared and the count restarts at one, or the
        // stamp of the first query would hide the corridor.
        s.generation = u32::MAX;
        assert_eq!(ix.near_into(400_000_000, -900_000_000, 0.0, &mut s), &[0]);
        assert_eq!(s.generation, 1);
        assert_eq!(s.stamp, vec![1]);
        // One short of the wrap needs no clearing.
        s.generation = u32::MAX - 1;
        assert_eq!(ix.near_into(400_000_000, -900_000_000, 0.0, &mut s), &[0]);
        assert_eq!(s.generation, u32::MAX);
    }

    // REQ: OA-MSAW-054
    #[test]
    fn the_index_hits_equal_the_old_hits_and_a_checkpoint_keeps_them() {
        let mut r = Rng(0xFEED_0054);
        let (cfg, ix) = index_of(crowded(&mut r, 40));
        let copy = ix.checkpoint().expect("the copy fits");
        for _ in 0..6_000 {
            let k = r.pick(40) as u16;
            let c = cfg.corridors[usize::from(k)];
            let la = c
                .thr_lat_e7
                .saturating_add(r.pick(2_000_000) as i32 - 1_000_000);
            let lo = c
                .thr_lon_e7
                .saturating_add(r.pick(2_000_000) as i32 - 1_000_000);
            let rad = [0.0, 10.0, 300.0, 3_000.0][r.pick(4) as usize];
            let track = r.pick(361) as i16 - 1;
            for i in [&ix, &copy] {
                assert_eq!(
                    i.hit_ft(&cfg, k, la, lo, rad),
                    corridor_hit_ft(&c, la, lo, rad, &cfg)
                );
                assert_eq!(
                    i.hit_for(&cfg, k, la, lo, rad, track),
                    corridor_hit_for(&c, la, lo, rad, track, &cfg)
                );
            }
        }
        // A number that names no corridor has no hit.
        assert_eq!(ix.hit_ft(&cfg, 40, 0, 0, 0.0), None);
        assert_eq!(ix.hit_for(&cfg, 40, 0, 0, 0.0, 0), None);
        assert_eq!(copy.geoms.len(), ix.geoms.len());
        assert_eq!(copy.geoms, ix.geoms);
    }

    /// `cargo test --release -p oa-msaw near_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn near_timing() {
        let mut r = Rng(77);
        let (_cfg, ix) = index_of(crowded(&mut r, 300));
        let q: Vec<(i32, i32, f64)> = (0..20_000)
            .map(|_| {
                (
                    400_000_000 + r.pick(60_000_000) as i32,
                    -900_000_000 + r.pick(60_000_000) as i32,
                    [100.0, 3_000.0, 20_000.0][r.pick(3) as usize],
                )
            })
            .collect();
        let (mut old_ns, mut new_ns, mut sum) = (u128::MAX, u128::MAX, 0usize);
        let mut s = NearScratch::new();
        for _ in 0..15 {
            let t = std::time::Instant::now();
            for &(la, lo, rad) in &q {
                sum += near_old(&ix, la, lo, rad).len();
            }
            old_ns = old_ns.min(t.elapsed().as_nanos());
            let t = std::time::Instant::now();
            for &(la, lo, rad) in &q {
                sum += ix.near_into(la, lo, rad, &mut s).len();
            }
            new_ns = new_ns.min(t.elapsed().as_nanos());
        }
        std::println!(
            "near: old {} ns/call, new {} ns/call (300 corridors, {} entries, {sum})",
            old_ns / q.len() as u128,
            new_ns / q.len() as u128,
            ix.len()
        );
    }

    // REQ: OA-MSAW-054
    #[test]
    fn an_index_entry_the_configuration_does_not_hold_gives_no_runway_elevation() {
        // An index that names corridors 0 and 1 of a configuration that holds none (the index is
        // built from its configuration, so only a mismatched pair reaches this): the entries are
        // skipped and the answer is none, whatever follows them.
        let ix = CorridorIndex {
            entries: vec![(0, 0, 0), (0, 0, 1)],
            geoms: Vec::new(),
        };
        let cfg = config();
        assert!(cfg.corridors.is_empty());
        let p = SamplePoint {
            lat_e7: 0,
            lon_e7: 0,
            radius_m: 0.0,
            track_deg: 90,
        };
        assert_eq!(corridor_runway_elev_at(&cfg, &ix, &p, 0.0), None);
        // A cell the index does not hold is none as well.
        let far = SamplePoint {
            lat_e7: 300_000_000,
            ..p
        };
        assert_eq!(corridor_runway_elev_at(&cfg, &ix, &far, 0.0), None);
    }
}
