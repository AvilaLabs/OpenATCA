//! Bounded index for the radar-polar coarse association predicate. Core (pure).
//!
//! A regular posting is ordered by the upper-bounded uncertainty band, slant-range cell, then
//! track index. Queries seek the radial interval for each occupied band and retain postings whose
//! wrapped cross-range is within that band's upper edge. Every other track has one ALWAYS
//! posting. The posting ranges only narrow the work; `coarse_passes` remains the deciding
//! predicate while each posting is visited.

use crate::core::coarse::{sort_budgeted, sort_values_budgeted};

const RANGE_CELL_M: f64 = 500.0;
const RANGE_MAX_M: f64 = 16_000_000.0;
const GROUND_MAX_M: f64 = 33_554_432.0;
const AZ_ABS_MAX_DEG: f64 = 720.0;
const WIDTH_CELL_M: f64 = 512.0;
const WIDTH_BANDS: u8 = 9;
const ALWAYS_BAND: u8 = u8::MAX;
const RADIAL_CELLS_MAX: u32 = 32_000;
const RADIX_BUCKETS: usize = 256;
/// Work charged per value (a count and a placement in each of two passes) and for the bucket
/// tables (two sweeps of 256 buckets in each pass).
const RADIX_WORK_PER_VALUE: usize = 4;
const RADIX_WORK_FIXED: usize = 1_024;

/// Fixed-capacity polar candidate index, one per radar. Capacity is the configured track limit.
// A7.2: cold subsystem.
#[derive(Debug, Default)]
pub(crate) struct PolarIndex {
    /// Packed `(band: 8, range cell: 24, track index: 32)` keys, sorted at build.
    pub(crate) keys: Vec<u64>,
    /// Fixed scratch for allocation-free ordering of candidate track indexes.
    pub(crate) sort_scratch: Vec<u32>,
    /// Half-open offsets of each regular width band in `keys`; the last is the ALWAYS start.
    pub(crate) band_starts: [usize; WIDTH_BANDS as usize + 1],
    pub(crate) max_tracks: usize,
}

/// Allocates all posting storage once for at most `capacity` tracks.
pub(crate) fn polar_new(capacity: usize) -> PolarIndex {
    PolarIndex {
        keys: Vec::with_capacity(capacity),
        sort_scratch: vec![0; capacity],
        band_starts: [0; WIDTH_BANDS as usize + 1],
        max_tracks: capacity,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PolarBuildResult {
    Complete { work: usize, track_visits: usize },
    Capped { work: usize, track_visits: usize },
}

/// Builds one posting for each included track. `skip` excludes hard-taken and wide-list tracks.
/// Invalid or unsupported terms use ALWAYS so IEEE NaN comparison behavior cannot hide a track.
/// Build work charges each input visit and every sort operation before it occurs.
pub(crate) fn polar_build(
    ix: &mut PolarIndex,
    n: usize,
    mut terms: impl FnMut(usize) -> Option<(f64, f64, f64, f64)>,
    mut skip: impl FnMut(usize) -> bool,
    remaining: &mut usize,
    spent: &mut usize,
) -> PolarBuildResult {
    ix.keys.clear();
    ix.band_starts.fill(0);
    if n > ix.max_tracks || n > ix.sort_scratch.len() {
        return PolarBuildResult::Capped {
            work: 0,
            track_visits: 0,
        };
    }
    let mut track_visits = 0usize;
    let mut band_counts = [0usize; WIDTH_BANDS as usize];
    for i in 0..n {
        if !charge(remaining, spent) {
            ix.keys.clear();
            return PolarBuildResult::Capped {
                work: *spent,
                track_visits,
            };
        }
        track_visits = track_visits.saturating_add(1);
        if skip(i) {
            continue;
        }
        let packed = match terms(i) {
            Some((rho, az, ground, sigma)) => regular_key(rho, az, ground, sigma, i as u32),
            None => None,
        }
        .unwrap_or_else(|| key(ALWAYS_BAND, 0, i as u32));
        if let Some(count) = band_counts.get_mut((packed >> 56) as usize) {
            let Some(next) = count.checked_add(1) else {
                ix.keys.clear();
                ix.band_starts.fill(0);
                return PolarBuildResult::Capped {
                    work: *spent,
                    track_visits,
                };
            };
            *count = next;
        }
        ix.keys.push(packed);
    }
    if !sort_budgeted(&mut ix.keys, remaining, spent) {
        ix.keys.clear();
        ix.band_starts.fill(0);
        return PolarBuildResult::Capped {
            work: *spent,
            track_visits,
        };
    }
    let mut start = 0usize;
    for (band, count) in band_counts.into_iter().enumerate() {
        let Some(next) = start.checked_add(count) else {
            ix.keys.clear();
            ix.band_starts.fill(0);
            return PolarBuildResult::Capped {
                work: *spent,
                track_visits,
            };
        };
        if let Some(slot) = ix.band_starts.get_mut(band) {
            *slot = start;
        }
        start = next;
    }
    if let Some(slot) = ix.band_starts.last_mut() {
        *slot = start;
    }
    PolarBuildResult::Complete {
        work: *spent,
        track_visits,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PolarQueryResult {
    Complete { work: usize },
    Capped { work: usize },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PolarQuerySpec {
    pub plot: (f64, f64),
    pub search_width: f64,
    pub exact_window: f64,
    /// The room `out` was given (its capacity): a query that would pass it is capped.
    pub out_limit: usize,
}

/// Returns the sorted tracks accepted by `coarse_passes` for a plot, after a conservative posting
/// lookup at `search_width`. Unsupported query values scan every posting. A cap or undersized
/// output clears `out`; callers must mark the graph incomplete and defer all anonymous plots in
/// the radar-bucket.
pub(crate) fn polar_query(
    ix: &mut PolarIndex,
    out: &mut Vec<u32>,
    spec: PolarQuerySpec,
    mut terms: impl FnMut(u32) -> Option<(f64, f64, f64, f64)>,
    remaining: &mut usize,
    spent: &mut usize,
) -> PolarQueryResult {
    let (plot_rho, plot_az) = spec.plot;
    let (search_width, exact_window) = (spec.search_width, spec.exact_window);
    let out_limit = spec.out_limit;
    out.clear();
    if !(plot_rho.is_finite()
        && plot_az.is_finite()
        && plot_az.abs() <= AZ_ABS_MAX_DEG
        && search_width.is_finite()
        && (0.0..=WIDTH_BANDS as f64 * WIDTH_CELL_M).contains(&search_width)
        && exact_window.is_finite()
        && exact_window >= 0.0)
    {
        return all(ix, out, spec, &mut terms, remaining, spent);
    }

    for band in 0..WIDTH_BANDS {
        let width_hi = (f64::from(band) + 1.0) * WIDTH_CELL_M;
        if f64::from(band) * WIDTH_CELL_M > search_width {
            continue;
        }
        let lo = oa_math::max_f64(plot_rho - width_hi, 0.0);
        let hi = oa_math::min_f64(plot_rho + width_hi, RANGE_MAX_M);
        if hi < 0.0 || lo > RANGE_MAX_M {
            continue;
        }
        // The extra full cell on either side covers endpoint rounding, including equality at a
        // cell boundary. All regular rho values are in [0, RANGE_MAX_M].
        let first = ((lo / RANGE_CELL_M) as u32)
            .saturating_sub(1)
            .min(RADIAL_CELLS_MAX);
        let last = ((hi / RANGE_CELL_M) as u32)
            .saturating_add(1)
            .min(RADIAL_CELLS_MAX);
        let band_index = band as usize;
        let Some((&band_start, &band_end)) = ix
            .band_starts
            .get(band_index)
            .zip(ix.band_starts.get(band_index.saturating_add(1)))
        else {
            return capped(out, *spent);
        };
        if band_start == band_end {
            continue;
        }
        let Some(band_keys) = ix.keys.get(band_start..band_end) else {
            return capped(out, *spent);
        };
        let start = match lower_bound(band_keys, band, first, false, remaining, spent) {
            Some(i) => match band_start.checked_add(i) {
                Some(value) => value,
                None => return capped(out, *spent),
            },
            None => return capped(out, *spent),
        };
        let end = match lower_bound(band_keys, band, last, true, remaining, spent) {
            Some(i) => match band_start.checked_add(i) {
                Some(value) => value,
                None => return capped(out, *spent),
            },
            None => return capped(out, *spent),
        };
        for &packed in ix.keys.get(start..end).unwrap_or(&[]) {
            if !charge(remaining, spent) {
                return capped(out, *spent);
            }
            let track = packed as u32;
            let Some(track_terms) = terms(track) else {
                return capped(out, *spent);
            };
            if crate::core::coarse::coarse_passes(exact_window, (plot_rho, plot_az), track_terms)
                && !push_within_limit(out, out_limit, track)
            {
                return capped(out, *spent);
            }
        }
    }
    let always = ix.band_starts.last().copied().unwrap_or(ix.keys.len());
    for &packed in ix.keys.get(always..).unwrap_or(&[]) {
        if !charge(remaining, spent) {
            return capped(out, *spent);
        }
        if (packed >> 56) as u8 != ALWAYS_BAND {
            break;
        }
        let track = packed as u32;
        let Some(track_terms) = terms(track) else {
            return capped(out, *spent);
        };
        if crate::core::coarse::coarse_passes(exact_window, (plot_rho, plot_az), track_terms)
            && !push_within_limit(out, out_limit, track)
        {
            return capped(out, *spent);
        }
    }
    order(ix, out, remaining, spent)
}

fn regular_key(rho: f64, az: f64, ground: f64, sigma: f64, track: u32) -> Option<u64> {
    let width = 3_000.0 + 8.0 * sigma;
    if !(rho.is_finite()
        && (0.0..=RANGE_MAX_M).contains(&rho)
        && az.is_finite()
        && az.abs() <= AZ_ABS_MAX_DEG
        && ground.is_finite()
        && (1.0..GROUND_MAX_M).contains(&ground)
        && sigma.is_finite()
        && width.is_finite()
        && (1.0..=WIDTH_BANDS as f64 * WIDTH_CELL_M).contains(&width))
    {
        return None;
    }
    let band = (width / WIDTH_CELL_M) as u8;
    if band >= WIDTH_BANDS {
        return None;
    }
    let cell = (rho / RANGE_CELL_M) as u32;
    Some(key(band, cell, track))
}

fn key(band: u8, cell: u32, track: u32) -> u64 {
    (u64::from(band) << 56) | (u64::from(cell) << 32) | u64::from(track)
}

fn lower_bound(
    keys: &[u64],
    band: u8,
    cell: u32,
    after: bool,
    remaining: &mut usize,
    spent: &mut usize,
) -> Option<usize> {
    let target = key(band, cell, if after { u32::MAX } else { 0 });
    let (mut lo, mut hi) = (0usize, keys.len());
    while lo < hi {
        if !charge(remaining, spent) {
            return None;
        }
        let mid = lo + (hi - lo) / 2;
        let value = *keys.get(mid)?;
        if if after {
            value <= target
        } else {
            value < target
        } {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    Some(lo)
}

fn all(
    ix: &mut PolarIndex,
    out: &mut Vec<u32>,
    spec: PolarQuerySpec,
    terms: &mut impl FnMut(u32) -> Option<(f64, f64, f64, f64)>,
    remaining: &mut usize,
    spent: &mut usize,
) -> PolarQueryResult {
    let (plot, exact_window) = (spec.plot, spec.exact_window);
    for &packed in &ix.keys {
        if !charge(remaining, spent) {
            return capped(out, *spent);
        }
        let track = packed as u32;
        let Some(track_terms) = terms(track) else {
            return capped(out, *spent);
        };
        if crate::core::coarse::coarse_passes(exact_window, plot, track_terms)
            && !push_within_limit(out, spec.out_limit, track)
        {
            return capped(out, *spent);
        }
    }
    order(ix, out, remaining, spent)
}

fn order(
    ix: &mut PolarIndex,
    out: &mut Vec<u32>,
    remaining: &mut usize,
    spent: &mut usize,
) -> PolarQueryResult {
    let len = out.len();
    if len < 2 {
        return PolarQueryResult::Complete { work: *spent };
    }
    let levels = len.ilog2() as usize;
    let heap_bound = len.saturating_mul(5usize.saturating_add(6usize.saturating_mul(levels)));
    let radix_work = len
        .saturating_mul(RADIX_WORK_PER_VALUE)
        .saturating_add(RADIX_WORK_FIXED);
    let ordered = if radix_work < heap_bound {
        radix_order_budgeted(ix, out, radix_work, remaining, spent)
    } else {
        sort_values_budgeted(out, remaining, spent)
    };
    if !ordered {
        return capped(out, *spent);
    }
    PolarQueryResult::Complete { work: *spent }
}

fn radix_order_budgeted(
    ix: &mut PolarIndex,
    out: &mut [u32],
    required: usize,
    remaining: &mut usize,
    spent: &mut usize,
) -> bool {
    let Some(scratch) = ix.sort_scratch.get_mut(..out.len()) else {
        return false;
    };
    if !charge_many(remaining, spent, required) {
        return false;
    }
    radix_pass(out, scratch, 0) && radix_pass(scratch, out, 8)
}

fn radix_pass(source: &[u32], target: &mut [u32], shift: usize) -> bool {
    let bucket = |value: u32| ((value >> shift) & 0xff) as usize;
    let mut positions = [0usize; RADIX_BUCKETS];
    for &value in source {
        let Some(count) = positions.get_mut(bucket(value)) else {
            return false;
        };
        let Some(next) = count.checked_add(1) else {
            return false;
        };
        *count = next;
    }
    let mut offset = 0usize;
    for position in &mut positions {
        let Some(next) = offset.checked_add(*position) else {
            return false;
        };
        *position = offset;
        offset = next;
    }
    for &value in source {
        let Some(position) = positions.get_mut(bucket(value)) else {
            return false;
        };
        let Some(slot) = target.get_mut(*position) else {
            return false;
        };
        *slot = value;
        let Some(next) = position.checked_add(1) else {
            return false;
        };
        *position = next;
    }
    true
}

fn capped(out: &mut Vec<u32>, work: usize) -> PolarQueryResult {
    out.clear();
    PolarQueryResult::Capped { work }
}

fn push_within_limit(out: &mut Vec<u32>, limit: usize, value: u32) -> bool {
    if out.len() >= limit {
        return false;
    }
    out.push(value);
    true
}

fn charge(remaining: &mut usize, spent: &mut usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    *spent = spent.saturating_add(1);
    true
}

fn charge_many(remaining: &mut usize, spent: &mut usize, amount: usize) -> bool {
    let Some(next_spent) = spent.checked_add(amount) else {
        return false;
    };
    if *remaining < amount {
        return false;
    }
    *remaining -= amount;
    *spent = next_spent;
    true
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
    use crate::core::coarse::coarse_passes;
    use crate::shell::footprint::polar_buffers;

    const BUILD_WORK: usize = 4_000_000;
    const QUERY_WORK: usize = 300_000;

    fn build(rows: &[(f64, f64, f64, f64)]) -> PolarIndex {
        let mut index = polar_new(rows.len());
        let mut remaining = BUILD_WORK;
        let mut spent = 0;
        let result = polar_build(
            &mut index,
            rows.len(),
            |i| rows.get(i).copied(),
            |_| false,
            &mut remaining,
            &mut spent,
        );
        assert!(matches!(
            result,
            PolarBuildResult::Complete { work, .. } if work <= BUILD_WORK
        ));
        index
    }

    fn query(
        index: &mut PolarIndex,
        rows: &[(f64, f64, f64, f64)],
        plot: (f64, f64),
        budget: usize,
    ) -> (PolarQueryResult, Vec<u32>) {
        let mut out = Vec::with_capacity(rows.len());
        let mut remaining = budget;
        let mut spent = 0;
        let result = polar_query(
            index,
            &mut out,
            PolarQuerySpec {
                plot,
                search_width: 4_500.0,
                exact_window: 3_000.0,
                out_limit: rows.len(),
            },
            |i| rows.get(i as usize).copied(),
            &mut remaining,
            &mut spent,
        );
        (result, out)
    }

    fn next_up(x: f64) -> f64 {
        if x == 0.0 {
            return f64::from_bits(1);
        }
        let bits = x.to_bits();
        f64::from_bits(if x > 0.0 { bits + 1 } else { bits - 1 })
    }

    #[test]
    fn exact_predicate_superset_covers_width_range_and_azimuth_boundaries() {
        let plot_rho = 100_000.0;
        let ground = 100_000.0;
        let mut rows = Vec::new();
        for band in 5..=8 {
            let edge = (f64::from(band) + 1.0) * WIDTH_CELL_M;
            for width in [next_up(f64::from(band) * WIDTH_CELL_M), edge, next_up(edge)] {
                let sigma = (width - 3_000.0) / 8.0;
                rows.push((plot_rho + width, 359.999, ground, sigma));
                rows.push((plot_rho - width, 0.001, ground, sigma));
                rows.push((plot_rho, 360.0 + width.to_degrees() / ground, ground, sigma));
            }
        }
        let mut index = build(&rows);
        let (result, candidates) = query(&mut index, &rows, (plot_rho, 0.0), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Complete { work } if work <= QUERY_WORK));
        assert!(candidates.windows(2).all(|w| w[0] < w[1]));
        for (i, track) in rows.iter().enumerate() {
            if coarse_passes(3_000.0, (plot_rho, 0.0), *track) {
                assert!(candidates.binary_search(&(i as u32)).is_ok(), "missed {i}");
            }
        }
    }

    // REQ: OA-TRK-300
    #[test]
    fn a_build_of_more_tracks_than_either_limit_holds_is_capped_before_any_work() {
        let rows = [(5_000.0, 1.0, 100.0, 0.0); 3];
        for (max_tracks, scratch) in [(2usize, 3usize), (3, 2)] {
            let mut index = polar_new(3);
            index.max_tracks = max_tracks;
            index.sort_scratch.truncate(scratch);
            let (mut remaining, mut spent) = (BUILD_WORK, 0);
            let result = polar_build(
                &mut index,
                rows.len(),
                |i| rows.get(i).copied(),
                |_| false,
                &mut remaining,
                &mut spent,
            );
            assert_eq!(
                result,
                PolarBuildResult::Capped {
                    work: 0,
                    track_visits: 0
                }
            );
            assert_eq!((remaining, spent), (BUILD_WORK, 0));
        }
    }

    // REQ: OA-TRK-300
    #[test]
    fn ordering_takes_the_radix_passes_only_where_they_cost_less_than_the_heap() {
        let mut index = polar_new(1_000);
        for (len, radix) in [(4usize, false), (64, true), (1_000, true)] {
            let mut out: Vec<u32> = (0..len as u32).rev().collect();
            let (mut remaining, mut spent) = (1usize << 20, 0usize);
            let result = order(&mut index, &mut out, &mut remaining, &mut spent);
            assert!(matches!(result, PolarQueryResult::Complete { .. }), "{len}");
            assert!(out.windows(2).all(|w| w[0] < w[1]), "{len}");
            // the radix route charges its whole fixed bound at once
            let radix_work = len * 4 + 1_024;
            assert_eq!(spent == radix_work, radix, "{len}: {spent}");
            assert_eq!(remaining, (1usize << 20) - spent, "{len}");
        }
    }

    #[test]
    fn exceptional_terms_are_always_included_and_invalid_plot_uses_full_scan() {
        let rows = [
            (5_000.0, 1.0, 0.0, 0.0),
            (5_000.0, f64::NAN, 100.0, 0.0),
            (f64::INFINITY, 1.0, 100.0, 0.0),
            (5_000.0, 1.0, f64::INFINITY, 0.0),
            (5_000.0, 1.0, 100.0, f64::NAN),
            (5_000.0, 1.0e6, 100.0, 0.0),
        ];
        let mut index = build(&rows);
        let (result, candidates) = query(&mut index, &rows, (5_000.0, 0.0), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Complete { work } if work <= QUERY_WORK));
        for (i, track) in rows.iter().enumerate() {
            if coarse_passes(3_000.0, (5_000.0, 0.0), *track) {
                assert!(candidates.binary_search(&(i as u32)).is_ok(), "missed {i}");
            }
        }
        let (result, candidates) = query(&mut index, &rows, (5_000.0, f64::INFINITY), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Complete { work } if work <= QUERY_WORK));
        for (i, track) in rows.iter().enumerate() {
            assert_eq!(
                candidates.binary_search(&(i as u32)).is_ok(),
                coarse_passes(3_000.0, (5_000.0, f64::INFINITY), *track),
                "track {i}"
            );
        }
    }

    // REQ: OA-TRK-220, OA-TRK-221, OA-TRK-306
    #[test]
    fn real_radar_geometry_at_poles_seam_and_nadir_matches_every_coarse_edge() {
        use crate::core::radar::{
            plot_convert, polar_of, radar_geom, RadarPlot, RadarSite, NONE_ALT, NONE_CODE, NO_BIAS,
        };
        use crate::core::types::NO_ADDR;
        for (lat, lon) in [(0.0, 179.999), (85.0, 179.999), (90.0, 0.0), (-90.0, 30.0)] {
            let site = RadarSite {
                lat_deg: lat,
                lon_deg: lon,
                height_m: 0.0,
                sigma_range_m: 70.0,
                sigma_az_deg: 0.08,
                range_quantum_m: 0.0,
                alt_quantum_ft: 100,
                period_ns: 4_800_000_000,
                epoch_ns: 0,
                sensor: 1,
            };
            let geom = radar_geom(&site);
            let frame = oa_geo::aeqd::frame_new(lat, lon);
            let mut rows = Vec::new();
            for (east, north) in [
                (0.0, 0.0),
                (0.01, 0.0),
                (-0.01, 0.0),
                (30_000.0, 0.0),
                (-30_000.0, 0.0),
                (0.0, 30_000.0),
            ] {
                let (target_lat, target_lon) =
                    oa_geo::aeqd::unproject(&frame, east, north).unwrap();
                let (rho, az) = polar_of(&geom, target_lat, target_lon, 8_000.0);
                let plot = RadarPlot {
                    time_ns: 0,
                    range_m: rho,
                    az_deg: az,
                    alt_ft: NONE_ALT,
                    addr: NO_ADDR,
                    label: NO_ADDR,
                    mode_a: NONE_CODE,
                    primary_only: false,
                };
                let converted =
                    plot_convert(&geom, &site, &plot, &NO_BIAS, Some((8_000.0, 25.0)), 1).unwrap();
                rows.push((rho, az, converted.geo.ground_m, 20.0));
            }
            assert!(rows[0].2 < 1.0, "overhead geometry: {:?}", rows[0]);
            let mut index = build(&rows);
            for &(rho, az, _, _) in &rows {
                let (result, candidates) = query(&mut index, &rows, (rho, az), QUERY_WORK);
                assert!(matches!(result, PolarQueryResult::Complete { .. }));
                let expected: Vec<u32> = rows
                    .iter()
                    .enumerate()
                    .filter(|(_, track)| coarse_passes(3_000.0, (rho, az), **track))
                    .map(|(i, _)| i as u32)
                    .collect();
                assert_eq!(candidates, expected, "site {lat}, {lon}; plot {rho}, {az}");
            }
        }
    }

    #[test]
    fn incomplete_build_and_query_clear_partial_outputs() {
        let rows = [(20_000.0, 0.0, 20_000.0, 0.0); 8];
        let mut index = polar_new(rows.len());
        let mut remaining = 1;
        let mut spent = 0;
        assert!(matches!(
            polar_build(
                &mut index,
                rows.len(),
                |i| rows.get(i).copied(),
                |_| false,
                &mut remaining,
                &mut spent,
            ),
            PolarBuildResult::Capped { .. }
        ));
        assert!(index.keys.is_empty());

        let mut index = build(&rows);
        let mut out = Vec::with_capacity(rows.len());
        out.push(999);
        let mut remaining = 0;
        let mut spent = 0;
        assert!(matches!(
            polar_query(
                &mut index,
                &mut out,
                PolarQuerySpec {
                    plot: (20_000.0, 0.0),
                    search_width: 4_500.0,
                    exact_window: 3_000.0,
                    out_limit: rows.len(),
                },
                |i| rows.get(i as usize).copied(),
                &mut remaining,
                &mut spent,
            ),
            PolarQueryResult::Capped { .. }
        ));
        assert!(out.is_empty());

        let mut out = Vec::with_capacity(rows.len() - 1);
        let mut remaining = QUERY_WORK;
        let mut spent = 0;
        assert!(matches!(
            polar_query(
                &mut index,
                &mut out,
                PolarQuerySpec {
                    plot: (f64::NAN, 0.0),
                    search_width: 4_500.0,
                    exact_window: 3_000.0,
                    out_limit: rows.len() - 1,
                },
                |i| rows.get(i as usize).copied(),
                &mut remaining,
                &mut spent,
            ),
            PolarQueryResult::Capped { .. }
        ));
        assert!(out.is_empty());
    }

    #[test]
    // The polar lookup is independent of plot altitude; this isolates its 8,192-track candidate
    // reduction in the missing-altitude association workload.
    fn polar_query_8192_track_case_excludes_irrelevant_candidates() {
        let rows: Vec<_> = (0..8_192)
            .map(|i| {
                let az = (i as f64) * (360.0 / 8_192.0);
                let rho = 100_000.0 + ((i % 9) as f64 - 4.0) * 750.0;
                (rho, az, 100_000.0, 0.0)
            })
            .collect();
        let mut index = build(&rows);
        let (result, candidates) = query(&mut index, &rows, (100_000.0, 0.0), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Complete { work } if work <= QUERY_WORK));
        assert!(
            candidates.len() < rows.len() / 8,
            "{} candidates",
            candidates.len()
        );
        for (i, track) in rows.iter().enumerate() {
            if coarse_passes(3_000.0, (100_000.0, 0.0), *track) {
                assert!(candidates.binary_search(&(i as u32)).is_ok(), "missed {i}");
            }
        }
    }

    #[test]
    fn radix_order_has_an_exact_budget_boundary_and_keeps_its_buffer() {
        let rows: Vec<_> = (0..128)
            .map(|i| (20_000.0 + i as f64, i as f64, 20_000.0, 0.0))
            .collect();
        let mut index = build(&rows);
        let buffers = polar_buffers(&index);
        let (result, candidates) = query(&mut index, &rows, (f64::NAN, f64::NAN), QUERY_WORK);
        let PolarQueryResult::Complete { work } = result else {
            panic!("complete query was capped");
        };
        assert_eq!(candidates, (0..rows.len() as u32).collect::<Vec<_>>());
        assert_eq!(polar_buffers(&index), buffers);

        let (result, candidates) = query(
            &mut index,
            &rows,
            (f64::NAN, f64::NAN),
            work.saturating_sub(1),
        );
        assert!(matches!(result, PolarQueryResult::Capped { .. }));
        assert!(candidates.is_empty());
        assert_eq!(polar_buffers(&index), buffers);

        let (result, candidates) = query(&mut index, &rows, (f64::NAN, f64::NAN), work);
        assert!(matches!(
            result,
            PolarQueryResult::Complete { work: exact } if exact == work
        ));
        assert_eq!(candidates, (0..rows.len() as u32).collect::<Vec<_>>());
        assert_eq!(polar_buffers(&index), buffers);
    }

    /// Regular tracks of several widths near the plot and two with no usable terms, so a query
    /// meets the regular bands and the ALWAYS postings.
    fn mixed_rows() -> Vec<(f64, f64, f64, f64)> {
        let mut rows = Vec::new();
        for i in 0..6 {
            rows.push((
                100_000.0 + 400.0 * f64::from(i),
                0.0,
                100_000.0,
                20.0 * f64::from(i),
            ));
        }
        rows.push((f64::NAN, 0.0, 100_000.0, 0.0));
        rows.push((100_100.0, f64::INFINITY, 100_000.0, 0.0));
        rows
    }

    // Derivation: a regular key is `(band << 56) | (range cell << 32) | track` with the band
    // `(3000 + 8 sigma) / 512` truncated and the cell `rho / 500` truncated. At rho 5000 and sigma
    // 0 the width is 3000, band 5 (2560 <= 3000 < 3072), cell 10.
    #[test]
    fn a_regular_key_packs_band_cell_and_track_exactly() {
        assert_eq!(
            regular_key(5_000.0, 1.0, 100.0, 0.0, 7),
            Some((5u64 << 56) | (10u64 << 32) | 7)
        );
        assert_eq!(key(ALWAYS_BAND, 0, 9), (255u64 << 56) | 9);
        assert_eq!(key(1, 2, 3), (1u64 << 56) | (2u64 << 32) | 3);
        // cell boundaries: 499.999 is cell 0 and 500 is cell 1
        assert_eq!(regular_key(499.999, 0.0, 100.0, 0.0, 0), Some(5u64 << 56));
        assert_eq!(
            regular_key(500.0, 0.0, 100.0, 0.0, 0),
            Some((5u64 << 56) | (1u64 << 32))
        );
    }

    // Derivation: each condition of a regular posting has its edge. Range 0 to 16,000,000 inclusive;
    // azimuth magnitude at most 720; ground range at least 1 and under 33,554,432; width
    // 3000 + 8 sigma at least 1 and at most 9 * 512 = 4608, and a band of 9 (width 4608) is refused
    // because only bands 0 to 8 exist.
    #[test]
    fn a_posting_is_regular_only_inside_every_edge_of_its_terms() {
        let ok = |rho, az, ground, sigma| regular_key(rho, az, ground, sigma, 0).is_some();
        assert!(ok(0.0, 0.0, 1.0, 0.0));
        assert!(!ok(-0.001, 0.0, 1.0, 0.0));
        assert!(ok(RANGE_MAX_M, 0.0, 1.0, 0.0));
        assert!(!ok(RANGE_MAX_M + 1.0, 0.0, 1.0, 0.0));
        assert!(!ok(f64::NAN, 0.0, 1.0, 0.0));
        assert!(ok(1.0, 720.0, 1.0, 0.0));
        assert!(ok(1.0, -720.0, 1.0, 0.0));
        assert!(!ok(1.0, 720.000_001, 1.0, 0.0));
        assert!(!ok(1.0, f64::NAN, 1.0, 0.0));
        assert!(!ok(1.0, 0.0, 0.999_999, 0.0));
        assert!(ok(1.0, 0.0, GROUND_MAX_M - 1.0, 0.0));
        assert!(!ok(1.0, 0.0, GROUND_MAX_M, 0.0));
        assert!(!ok(1.0, 0.0, f64::INFINITY, 0.0));
        assert!(!ok(1.0, 0.0, 1.0, f64::NAN));
        assert!(!ok(1.0, 0.0, 1.0, f64::INFINITY));
        // width 1: sigma = -2999 / 8; just under it is refused
        assert!(ok(1.0, 0.0, 1.0, -2_999.0 / 8.0));
        assert!(!ok(1.0, 0.0, 1.0, -2_999.001 / 8.0));
        // width 4607.99 is band 8, and 4608 would be band 9, which does not exist
        assert!(ok(1.0, 0.0, 1.0, (4_607.9 - 3_000.0) / 8.0));
        assert_eq!(
            regular_key(1.0, 0.0, 1.0, (4_607.9 - 3_000.0) / 8.0, 0),
            Some(8u64 << 56)
        );
        assert!(!ok(1.0, 0.0, 1.0, (4_608.0 - 3_000.0) / 8.0));
    }

    // Derivation: a skipped track is visited (counted) but gets no posting, a track with no terms
    // or unusable ones gets an ALWAYS posting, and band starts are the running counts: here tracks
    // 0, 1 (band 5), 2 (band 6: width 3000 + 8 * 40 = 3320 / 512 = 6), 3 skipped, 4 ALWAYS (no terms).
    #[test]
    fn build_skips_counts_visits_and_lays_out_the_band_starts() {
        let rows: Vec<Option<(f64, f64, f64, f64)>> = vec![
            Some((1_000.0, 0.0, 1_000.0, 0.0)),
            Some((2_000.0, 0.0, 2_000.0, 0.0)),
            Some((3_000.0, 0.0, 3_000.0, 40.0)),
            Some((4_000.0, 0.0, 4_000.0, 0.0)),
            None,
        ];
        let mut index = polar_new(5);
        let (mut remaining, mut spent) = (BUILD_WORK, 0);
        let result = polar_build(
            &mut index,
            5,
            |i| rows[i],
            |i| i == 3,
            &mut remaining,
            &mut spent,
        );
        let PolarBuildResult::Complete { work, track_visits } = result else {
            panic!("capped");
        };
        assert_eq!(track_visits, 5);
        assert!(work >= 5 && work == spent);
        assert_eq!(index.keys.len(), 4);
        assert_eq!(
            index.keys,
            vec![
                (5u64 << 56) | (2u64 << 32),
                (5u64 << 56) | (4u64 << 32) | 1,
                (6u64 << 56) | (6u64 << 32) | 2,
                (255u64 << 56) | 4,
            ]
        );
        assert_eq!(index.band_starts, [0, 0, 0, 0, 0, 0, 2, 3, 3, 3]);
        // the next build starts from nothing
        let (mut remaining, mut spent) = (BUILD_WORK, 0);
        polar_build(
            &mut index,
            0,
            |_| None,
            |_| false,
            &mut remaining,
            &mut spent,
        );
        assert!(index.keys.is_empty());
        assert_eq!(index.band_starts, [0; 10]);
    }

    // Derivation: every budget below the whole cost caps the build and leaves nothing; the budget of
    // the whole cost completes. The loop charges one per track and the sort the rest, so the
    // smallest complete budget W is found and every budget under it is tried.
    #[test]
    fn a_build_budget_one_short_of_its_whole_cost_leaves_an_empty_index() {
        let rows = mixed_rows();
        let run = |budget: usize| {
            let mut index = polar_new(rows.len());
            let (mut remaining, mut spent) = (budget, 0);
            let result = polar_build(
                &mut index,
                rows.len(),
                |i| rows.get(i).copied(),
                |_| false,
                &mut remaining,
                &mut spent,
            );
            (result, index)
        };
        let PolarBuildResult::Complete { work: whole, .. } = run(BUILD_WORK).0 else {
            panic!("capped");
        };
        assert!(whole > rows.len());
        for budget in 0..whole {
            let (result, index) = run(budget);
            assert!(
                matches!(result, PolarBuildResult::Capped { .. }),
                "{budget}"
            );
            assert!(index.keys.is_empty(), "{budget}");
            assert_eq!(index.band_starts, [0; 10], "{budget}");
        }
        let (result, index) = run(whole);
        assert_eq!(
            result,
            PolarBuildResult::Complete {
                work: whole,
                track_visits: rows.len()
            }
        );
        assert_eq!(index.keys.len(), rows.len());
    }

    // Derivation: a query at budget b for b below the whole cost W is capped with nothing out (at
    // the lookup of either end, at a posting, at an ALWAYS posting or at the ordering), and at W it
    // completes with exactly the tracks the coarse predicate accepts; this is true of the posting
    // lookup (a valid plot) and of the full scan (a NaN plot).
    #[test]
    fn every_budget_short_of_the_whole_query_cost_is_capped_with_nothing_out() {
        let rows = mixed_rows();
        for plot in [(100_000.0, 0.0), (f64::NAN, 0.0)] {
            let mut index = build(&rows);
            let (result, expected) = query(&mut index, &rows, plot, QUERY_WORK);
            let PolarQueryResult::Complete { work: whole } = result else {
                panic!("capped");
            };
            assert!(!expected.is_empty());
            for budget in 0..whole {
                let (result, out) = query(&mut index, &rows, plot, budget);
                assert!(
                    matches!(result, PolarQueryResult::Capped { .. }),
                    "{plot:?} {budget}"
                );
                assert!(out.is_empty());
            }
            let (result, out) = query(&mut index, &rows, plot, whole);
            assert_eq!(result, PolarQueryResult::Complete { work: whole });
            assert_eq!(out, expected);
        }
    }

    // Derivation: the output limit is the room given; as many accepted tracks as the limit is
    // complete and one fewer is capped, in the posting lookup (valid plot) and the full scan.
    #[test]
    fn an_output_limit_one_short_of_the_accepted_tracks_is_capped() {
        let rows = mixed_rows();
        for plot in [(100_000.0, 0.0), (f64::NAN, 0.0)] {
            let mut index = build(&rows);
            let (_, accepted) = query(&mut index, &rows, plot, QUERY_WORK);
            let n = accepted.len();
            assert!(n >= 3);
            for (limit, complete) in [(n, true), (n - 1, false), (0, false)] {
                let mut out = Vec::new();
                let (mut remaining, mut spent) = (QUERY_WORK, 0);
                let result = polar_query(
                    &mut index,
                    &mut out,
                    PolarQuerySpec {
                        plot,
                        search_width: 4_500.0,
                        exact_window: 3_000.0,
                        out_limit: limit,
                    },
                    |i| rows.get(i as usize).copied(),
                    &mut remaining,
                    &mut spent,
                );
                assert_eq!(
                    matches!(result, PolarQueryResult::Complete { .. }),
                    complete,
                    "{plot:?} {limit}"
                );
                assert_eq!(out.len(), if complete { n } else { 0 });
            }
        }
    }

    // Derivation: the posting lookup is used only for a finite plot, azimuth within 720, a search
    // width of 0 to 4608 inclusive and a finite non-negative exact window; each value outside that
    // falls back to the full scan, which returns what the predicate accepts. The result is the same
    // set either way for a plot the index can serve.
    #[test]
    fn the_edges_of_the_posting_lookup_and_the_full_scan_agree_with_the_predicate() {
        let rows = mixed_rows();
        let mut index = build(&rows);
        let mut run = |plot: (f64, f64), search_width: f64, exact_window: f64| {
            let mut out = Vec::with_capacity(rows.len());
            let (mut remaining, mut spent) = (QUERY_WORK, 0);
            let result = polar_query(
                &mut index,
                &mut out,
                PolarQuerySpec {
                    plot,
                    search_width,
                    exact_window,
                    out_limit: rows.len(),
                },
                |i| rows.get(i as usize).copied(),
                &mut remaining,
                &mut spent,
            );
            assert!(matches!(result, PolarQueryResult::Complete { .. }));
            let expected: Vec<u32> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| coarse_passes(exact_window, plot, **row))
                .map(|(i, _)| i as u32)
                .collect();
            (out, expected)
        };
        for (plot, width, window) in [
            ((100_000.0, 0.0), 0.0, 3_000.0),
            ((100_000.0, 0.0), 4_608.0, 3_000.0),
            ((100_000.0, 0.0), 4_608.1, 3_000.0),
            ((100_000.0, 0.0), -1.0, 3_000.0),
            ((100_000.0, 0.0), f64::NAN, 3_000.0),
            ((100_000.0, 0.0), 4_500.0, 0.0),
            ((100_000.0, 0.0), 4_500.0, -1.0),
            ((100_000.0, 0.0), 4_500.0, f64::NAN),
            ((100_000.0, 0.0), 4_500.0, f64::INFINITY),
            ((100_000.0, 720.0), 4_500.0, 3_000.0),
            ((100_000.0, 720.1), 4_500.0, 3_000.0),
            ((100_000.0, f64::NAN), 4_500.0, 3_000.0),
            ((f64::INFINITY, 0.0), 4_500.0, 3_000.0),
        ] {
            let (out, expected) = run(plot, width, window);
            // The lookup never accepts what the predicate refuses. It is also complete when the
            // search width reaches the widest band of the tracks (4608 here), and for a search
            // width of 0 it looks in band 0 only, where no regular track of these rows is, so it
            // returns only the ALWAYS tracks the predicate accepts. Every other value is a full scan.
            let scanned = !(width.is_finite()
                && (0.0..=4_608.0).contains(&width)
                && window.is_finite()
                && window >= 0.0
                && plot.0.is_finite()
                && plot.1.is_finite()
                && plot.1.abs() <= 720.0);
            assert!(
                out.iter().all(|t| expected.contains(t)),
                "{plot:?} {width} {window}"
            );
            if scanned || width >= 4_500.0 {
                assert_eq!(out, expected, "{plot:?} {width} {window}");
            } else {
                let always: Vec<u32> = expected.iter().copied().filter(|t| *t >= 6).collect();
                assert_eq!(out, always, "{plot:?} {width} {window}");
            }
        }
    }

    // Derivation: a plot beyond the far end of every range cell (20,000,000 m) or before the near end
    // (-10,000 m, with every band wider than 4608 m short of reaching 0) has no regular posting in
    // reach, so only the ALWAYS postings are tried; those the predicate accepts are returned.
    #[test]
    fn a_plot_out_of_range_of_every_band_is_served_from_the_always_postings_only() {
        let rows = mixed_rows();
        for plot in [(20_000_000.0, 0.0), (-10_000.0, 0.0)] {
            let mut index = build(&rows);
            let (result, out) = query(&mut index, &rows, plot, QUERY_WORK);
            assert!(matches!(result, PolarQueryResult::Complete { .. }));
            let regular_in_reach: Vec<u32> = out.iter().copied().filter(|t| *t < 6).collect();
            assert!(regular_in_reach.is_empty(), "{plot:?}: {out:?}");
            for t in [6u32, 7] {
                assert_eq!(
                    out.contains(&t),
                    coarse_passes(3_000.0, plot, rows[t as usize]),
                    "{plot:?} {t}"
                );
            }
        }
    }

    // Derivation: a track whose terms vanish after the build (the closure gives None) cannot be
    // judged, so the query is capped with nothing out, whether the track is regular, ALWAYS or met in
    // the full scan.
    #[test]
    fn a_track_whose_terms_are_gone_caps_the_query_wherever_it_is_met() {
        let rows = mixed_rows();
        for (plot, gone) in [
            ((100_000.0, 0.0), 1u32),
            ((100_000.0, 0.0), 6),
            ((f64::NAN, 0.0), 2),
            ((f64::NAN, 0.0), 7),
        ] {
            let mut index = build(&rows);
            let mut out = Vec::with_capacity(rows.len());
            let (mut remaining, mut spent) = (QUERY_WORK, 0);
            let result = polar_query(
                &mut index,
                &mut out,
                PolarQuerySpec {
                    plot,
                    search_width: 4_500.0,
                    exact_window: 3_000.0,
                    out_limit: rows.len(),
                },
                |i| {
                    if i == gone {
                        None
                    } else {
                        rows.get(i as usize).copied()
                    }
                },
                &mut remaining,
                &mut spent,
            );
            assert!(
                matches!(result, PolarQueryResult::Capped { .. }),
                "{plot:?} {gone}"
            );
            assert!(out.is_empty());
        }
    }

    // Derivation: band starts that point past the postings (a damaged index) cap the query and clear
    // the output, in the lookup of a band and in the last start; and an ordering scratch smaller than
    // the answer (64 tracks, 8 slots, past the 64-track radix break-even) is capped, not overrun.
    #[test]
    fn a_damaged_index_or_a_scratch_too_small_for_the_answer_is_capped() {
        let rows = mixed_rows();
        let mut index = build(&rows);
        let good = index.band_starts;
        index.band_starts[5] = 1_000;
        index.band_starts[6] = 2_000;
        let (result, out) = query(&mut index, &rows, (100_000.0, 0.0), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Capped { .. }));
        assert!(out.is_empty());
        index.band_starts = good;
        let (result, _) = query(&mut index, &rows, (100_000.0, 0.0), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Complete { .. }));

        let many: Vec<_> = (0..64)
            .map(|i| (100_000.0 + f64::from(i), 0.0, 100_000.0, 0.0))
            .collect();
        let mut index = build(&many);
        index.sort_scratch.truncate(8);
        let (result, out) = query(&mut index, &many, (100_000.0, 0.0), QUERY_WORK);
        assert!(matches!(result, PolarQueryResult::Capped { .. }));
        assert!(out.is_empty());
    }

    // Derivation: charging one takes one from what is left and adds one to what is spent, refuses at
    // zero without changing either, and saturates the spent count; charging many refuses an amount
    // over what is left or one that overflows the spent count, and takes exactly the amount otherwise.
    #[test]
    fn charges_take_exactly_what_they_say_and_refuse_without_changing_anything() {
        let (mut remaining, mut spent) = (0usize, 5usize);
        assert!(!charge(&mut remaining, &mut spent));
        assert_eq!((remaining, spent), (0, 5));
        let (mut remaining, mut spent) = (1usize, 5usize);
        assert!(charge(&mut remaining, &mut spent));
        assert_eq!((remaining, spent), (0, 6));
        let (mut remaining, mut spent) = (1usize, usize::MAX);
        assert!(charge(&mut remaining, &mut spent));
        assert_eq!((remaining, spent), (0, usize::MAX));

        let (mut remaining, mut spent) = (10usize, 3usize);
        assert!(charge_many(&mut remaining, &mut spent, 10));
        assert_eq!((remaining, spent), (0, 13));
        let (mut remaining, mut spent) = (10usize, 3usize);
        assert!(!charge_many(&mut remaining, &mut spent, 11));
        assert_eq!((remaining, spent), (10, 3));
        let (mut remaining, mut spent) = (10usize, usize::MAX);
        assert!(!charge_many(&mut remaining, &mut spent, 1));
        assert_eq!((remaining, spent), (10, usize::MAX));
        let (mut remaining, mut spent) = (10usize, 3usize);
        assert!(charge_many(&mut remaining, &mut spent, 0));
        assert_eq!((remaining, spent), (10, 3));
    }

    // Derivation: fewer than two tracks are already in order, so ordering them costs nothing and
    // leaves the answer as it is.
    #[test]
    fn ordering_fewer_than_two_tracks_costs_nothing() {
        let mut index = polar_new(4);
        for out in [vec![], vec![9u32]] {
            let mut out = out;
            let before = out.clone();
            let (mut remaining, mut spent) = (7usize, 0usize);
            let result = order(&mut index, &mut out, &mut remaining, &mut spent);
            assert_eq!(result, PolarQueryResult::Complete { work: 0 });
            assert_eq!((remaining, spent, out), (7, 0, before));
        }
    }

    // REQ: OA-TRK-300
    #[test]
    fn a_sigma_so_large_that_the_width_overflows_is_never_a_regular_posting() {
        assert_eq!(regular_key(5_000.0, 1.0, 100.0, f64::MAX, 7), None);
        assert!(regular_key(5_000.0, 1.0, 100.0, 100.0, 7).is_some());
    }
}
