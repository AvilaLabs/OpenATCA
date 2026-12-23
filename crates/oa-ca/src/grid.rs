//! The spatial grid over one cycle's tracks and the scan for pairs near each other. Core (pure).
//!
//! The scheme of `oa-encounter`'s grid (and `oa-track`'s coarse grid): bands of latitude of the
//! configured height, each cut into as many cells of longitude as keep a cell at least as wide
//! as a band is tall at its edge nearest a pole. Unlike the record's, the radius is not fixed:
//! for track `i` it is `T (v_i + v_max) + H_max + r_i + r_max` (look-ahead times the closing
//! speed bound, the largest horizontal minimum, and both 95 % radii), so the scan visits as many
//! bands either side as the radius needs, and each pair is then accepted by its own radius
//! `T (v_i + v_j) + H_max + r_i + r_j`. Each pair is found once, from its lower-numbered track.
//!
//! The pair test is the flat-earth one (east-west scale at the first track's latitude) while the
//! pair's own radius makes it a superset test there ([`flat_valid`]); a pair for which it does not
//! is tested by the chord between the two positions on the sphere ([`chord_d2`]), which has no
//! latitude limit and is no longer than the arc, so it accepts every pair the arc test does.

use alloc::vec::Vec;

use crate::solve::vertical_span;
use crate::state::{CaState, Cand};
use crate::types::{
    CaTrack, CycleStats, COAST_V_ALLOWANCE_FT, F_COAST, F_UNBACKED, F_UNCERTAIN, F_UNSCANNED,
};

/// Metres of a degree of latitude, a lower bound over the sphere the tool measures on.
pub(crate) const M_PER_DEG_LOW: f64 = 110_900.0;
/// The flat-earth test accepts this multiple of the radius, covering its own error.
pub(crate) const CHEAP_MARGIN: f64 = 1.02;
/// The exact test's reach is this multiple of the pair radius (the grid's flat test accepts
/// [`CHEAP_MARGIN`], more, so the exact test never sees less than the grid passes on).
pub(crate) const EXACT_MARGIN: f64 = 1.01;
const MAX_CELLS: u64 = u32::MAX as u64;
/// Metres of the smallest sphere radius the flat test is proved against.
pub(crate) const R_MIN_M: f64 = 6_356_752.0;
/// The flat test is a superset test for a pair while `tan(latitude) * radius / R_MIN_M` is at most
/// this (the error of its east-west scale across the pair, kept inside [`CHEAP_MARGIN`]).
pub(crate) const FLAT_TOL: f64 = 0.02;
/// Latitude, degrees, up to which the cell search is shown to find every pair within its radius
/// (`tests/ca.rs`, the pair at the tangent point). A row above it is still searched and
/// evaluated, but counted in `rows_high_lat` and degrades the net, because the search is not
/// shown complete there.
pub(crate) const MAX_LAT_DEG: f64 = 85.0;

/// `(cells of longitude per band, first cell number per band, cosine of the band's edge nearest
/// a pole)`, or `None` if the cells would not fit a `u32`.
pub(crate) fn grid_tables(band_deg: f64) -> Option<(Vec<u32>, Vec<u32>, Vec<f64>)> {
    let n_bands = oa_ieee::ceil(180.0 / band_deg) as usize;
    let mut lon_cells = Vec::with_capacity(n_bands);
    let mut first_cell = Vec::with_capacity(n_bands);
    let mut cos_edge = Vec::with_capacity(n_bands);
    let mut next = 0u64;
    for b in 0..n_bands {
        let lo = -90.0 + band_deg * b as f64;
        let hi = lo + band_deg;
        let edge = if lo.abs() > hi.abs() {
            lo.abs()
        } else {
            hi.abs()
        };
        let edge = if edge > 90.0 { 90.0 } else { edge };
        let c = oa_math::cos(edge.to_radians());
        let c = if c > 0.0 { c } else { 0.0 };
        let n = (oa_ieee::floor(360.0 * c / band_deg) as u64).max(1);
        if next + n > MAX_CELLS {
            return None;
        }
        lon_cells.push(n as u32);
        first_cell.push(next as u32);
        cos_edge.push(c);
        next += n;
    }
    Some((lon_cells, first_cell, cos_edge))
}

fn lat_band(st: &CaState, lat: f64) -> usize {
    let n = st.lon_cells.len();
    let b = oa_ieee::floor((lat + 90.0) / st.band_deg);
    if b < 0.0 {
        0
    } else if b >= n as f64 {
        n.saturating_sub(1)
    } else {
        b as usize
    }
}

fn lon_cell(st: &CaState, band: usize, lon: f64) -> i64 {
    let n = i64::from(st.lon_cells.get(band).copied().unwrap_or(1));
    i64::rem_euclid(oa_ieee::floor((lon + 180.0) / 360.0 * n as f64) as i64, n)
}

/// Fills the per-track tables and the sorted keys from `st.obs`.
pub(crate) fn grid_build(st: &mut CaState) {
    st.cos_lat.clear();
    st.tan_lat.clear();
    st.speed.clear();
    st.keys.clear();
    for i in 0..st.obs.len() {
        let Some(o) = st.obs.get(i).copied() else {
            break;
        };
        st.cos_lat.push(oa_math::cos(o.lat_deg.to_radians()));
        let (e, n) = (f64::from(o.vel_east_mps), f64::from(o.vel_north_mps));
        st.speed.push(oa_ieee::sqrt(e * e + n * n));
        let band = lat_band(st, o.lat_deg);
        let lo = lon_cell(st, band, o.lon_deg);
        let first = st.first_cell.get(band).copied().unwrap_or(0);
        let cell = u64::from(first) + lo as u64;
        st.keys.push(cell << 32 | i as u64);
    }
    st.keys.sort_unstable();
    // A tangent is kept only for the rows the cycle's largest pair radius does not already cover:
    // at or below `cut` degrees the flat test is valid for every pair of the cycle (stored as 0).
    let radius = max_radius(st) * CHEAP_MARGIN;
    let cut = if radius > 0.0 {
        oa_math::atan(FLAT_TOL * R_MIN_M / radius).to_degrees() * (1.0 - 1e-9)
    } else {
        90.0
    };
    for i in 0..st.obs.len() {
        let lat = st.obs.get(i).map_or(90.0, |o| o.lat_deg.abs());
        let t = if lat <= cut {
            0.0
        } else {
            oa_math::tan(lat.to_radians())
        };
        st.tan_lat
            .push(if t.is_finite() { t } else { f64::INFINITY });
    }
    // Unit vectors are made when a pair needs the chord (rarely), and kept for the cycle.
    st.unit.clear();
    st.unit.resize(st.obs.len(), [f64::NAN; 3]);
}

/// The largest search radius of the cycle, metres (zero for no tracks).
fn max_radius(st: &CaState) -> f64 {
    let vmax = st.speed.iter().copied().fold(0.0f64, oa_math::max_f64);
    let rmax = st
        .obs
        .iter()
        .map(|o| f64::from(o.r95_m))
        .fold(0.0f64, oa_math::max_f64);
    if st.obs.is_empty() {
        0.0
    } else {
        pair_radius(st, vmax, vmax, rmax, rmax)
    }
}

/// Unit vector of the position at `lat_deg`, `lon_deg` on the sphere.
pub(crate) fn unit_vector(lat_deg: f64, lon_deg: f64) -> [f64; 3] {
    let (lat, lon) = (lat_deg.to_radians(), lon_deg.to_radians());
    let cl = oa_math::cos(lat);
    [
        cl * oa_math::cos(lon),
        cl * oa_math::sin(lon),
        oa_math::sin(lat),
    ]
}

/// The unit vector of track `k`, made on first use in the cycle.
fn unit_of(units: &mut [[f64; 3]], obs: &[crate::types::CaTrack], k: usize) -> Option<[f64; 3]> {
    let u = units.get_mut(k)?;
    if u[0].is_nan() {
        let o = obs.get(k)?;
        *u = unit_vector(o.lat_deg, o.lon_deg);
    }
    Some(*u)
}

/// True if the flat test is a superset test for a pair of these latitude tangents (absolute) and
/// this radius, metres: the cosine it takes at the first track's latitude is wrong across the pair
/// by a fraction of at most the larger tangent times the radius over [`R_MIN_M`].
pub(crate) fn flat_valid(tan_a: f64, tan_b: f64, radius_m: f64) -> bool {
    oa_math::max_f64(tan_a, tan_b) * radius_m <= FLAT_TOL * R_MIN_M
}

/// Squared flat-earth separation of `a` and `b` with the east-west scale `cos_a` of `a`'s
/// latitude, metres squared.
pub(crate) fn flat_d2(a: &crate::types::CaTrack, cos_a: f64, b: &crate::types::CaTrack) -> f64 {
    let dy = (b.lat_deg - a.lat_deg) * M_PER_DEG_LOW;
    let mut dl = b.lon_deg - a.lon_deg;
    if dl > 180.0 {
        dl -= 360.0;
    } else if dl < -180.0 {
        dl += 360.0;
    }
    let dx = dl * cos_a * M_PER_DEG_LOW;
    dx * dx + dy * dy
}

/// Squared chord between two unit vectors of positions on the sphere of radius [`R_MIN_M`],
/// metres squared: never more than the squared arc, whatever the latitude.
pub(crate) fn chord_d2(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    (x * x + y * y + z * z) * (R_MIN_M * R_MIN_M)
}

/// The radius of the pair `(a, b)` of speeds and 95 % radii: the closest they can start and
/// still be inside the largest horizontal minimum plus both radii within the look-ahead.
fn pair_radius(st: &CaState, va: f64, vb: f64, ra: f64, rb: f64) -> f64 {
    st.look_ahead_s * (va + vb) + st.h_max_m + ra + rb
}

/// The radius a pair is accepted within: its pair radius with the margin of the flat test.
pub(crate) fn cheap_radius(st: &CaState, va: f64, vb: f64, ra: f64, rb: f64) -> f64 {
    pair_radius(st, va, vb, ra, rb) * CHEAP_MARGIN
}

/// True if `a` and `b`, with both altitudes and rates known, cannot come within the largest
/// vertical limit (plus the coast allowance of the pair) at any time in the look-ahead. The
/// altitude of a track of known rate that is aged may have moved by its drift times the age
/// (OA-CA-064): the separation is taken nearest level.
fn cannot_converge(st: &CaState, a: &crate::types::CaTrack, b: &crate::types::CaTrack) -> bool {
    if !(a.alt_ft.is_finite()
        && b.alt_ft.is_finite()
        && a.vrate_fpm.is_finite()
        && b.vrate_fpm.is_finite())
    {
        return false;
    }
    let mut v = st.v_max_ft;
    for t in [a, b] {
        if t.flags & (F_COAST | F_UNCERTAIN) != 0 {
            v += COAST_V_ALLOWANCE_FT;
        }
    }
    let dz = f64::from(b.alt_ft) - f64::from(a.alt_ft);
    let dvz = (f64::from(b.vrate_fpm) - f64::from(a.vrate_fpm)) / 60.0;
    let moved = crate::cycle::known_moved_ft(a) + crate::cycle::known_moved_ft(b);
    vertical_span(
        crate::solve::nearest_level(dz, moved),
        dvz,
        v,
        st.look_ahead_s,
    )
    .is_none()
}

/// How many tracks, at most, are searched on their own with the cycle's widest reach (the fast
/// tracks of [`reach_of_slow`]); every other track is searched with the widest reach of the rest.
pub(crate) const FAST_TRACKS: usize = 32;

/// How far a track's pair radius can reach: the look-ahead times its speed plus its 95 % radius.
pub(crate) fn weight(st: &CaState, speed: f64, r95_m: f32) -> f64 {
    st.look_ahead_s * speed + f64::from(r95_m)
}

/// The fast tracks and the reach of the others, for the scan: `(cut, vslow, rslow)`.
///
/// A track is fast if its weight is above `cut`, the weight of the `FAST_TRACKS + 1`th largest
/// (infinite when there are not that many tracks, so none is fast); at most `FAST_TRACKS` are, ties
/// at the cut are not. `vslow` and `rslow` are the largest speed and 95 % radius of the tracks that
/// are not fast. Any choice of `cut` is exact (see [`grid_scan`]); this one takes the few tracks
/// that stretch every other track's window out of the window of all the rest.
pub(crate) fn reach_of_slow(st: &CaState) -> (f64, f64, f64) {
    // The `FAST_TRACKS + 1` largest weights, in no order; `lowest` is the least of them. A weight
    // takes the place of the least when it is above it (`max_f64` leaves the least where it is
    // otherwise, and ignores a NaN).
    let mut top = [f64::NEG_INFINITY; FAST_TRACKS + 1];
    let mut lowest = f64::NEG_INFINITY;
    for (k, o) in st.obs.iter().enumerate() {
        let w = weight(st, st.speed.get(k).copied().unwrap_or(0.0), o.r95_m);
        let kept = oa_math::max_f64(lowest, w);
        if kept != lowest {
            if let Some(slot) = top.iter_mut().find(|x| **x == lowest) {
                *slot = kept;
            }
            lowest = top.iter().copied().fold(f64::INFINITY, oa_math::min_f64);
        }
    }
    let cut = if st.obs.len() > FAST_TRACKS {
        lowest
    } else {
        f64::INFINITY
    };
    let (mut vslow, mut rslow) = (0.0f64, 0.0f64);
    for (k, o) in st.obs.iter().enumerate() {
        let v = st.speed.get(k).copied().unwrap_or(0.0);
        if weight(st, v, o.r95_m) > cut {
            continue;
        }
        vslow = oa_math::max_f64(vslow, v);
        rslow = oa_math::max_f64(rslow, f64::from(o.r95_m));
    }
    (cut, vslow, rslow)
}

/// How far, relative to the radius, a window is made wider than the sum of the two weights asks:
/// the sum is made in another order than the pair test's, and differs from it in the last digits.
const WINDOW_SLACK: f64 = 1.0 + 1e-9;

/// The radius the window of a track that is not fast is made for: twice the track's own weight
/// and the horizontal minimum, with the flat test's margin. The track finds only the pairs with a
/// track that is not fast and weighs no more ([`finds_slow_pair`]), and the radius of such a pair
/// is the sum of its two weights and the horizontal minimum, so the window holds every pair the
/// track finds. It never exceeds the radius made from `vslow` and `rslow`, which it is cut to.
pub(crate) fn slow_search_radius(
    st: &CaState,
    vi: f64,
    ri: f64,
    vslow: f64,
    rslow: f64,
    own_weight: f64,
) -> f64 {
    let wide = cheap_radius(st, vi, vslow, ri, rslow);
    let own = (2.0 * own_weight + st.h_max_m) * CHEAP_MARGIN * WINDOW_SLACK;
    // `min_f64` leaves `wide` for a NaN `own`, which no pair radius is (a NaN pair finds nothing).
    oa_math::min_f64(wide, own)
}

/// Whether track `i`, of weight `wi`, finds its pair with track `j`, of weight `wj`, when neither
/// is fast: the one that weighs more finds it, and the lower number if the weights are alike. So
/// every such pair (without a NaN weight, whose pair is never within its radius) is found by
/// exactly one of the two, and the one that finds it has the wider window.
pub(crate) fn finds_slow_pair(wi: f64, i: usize, wj: f64, j: usize) -> bool {
    wj < wi || (wj == wi && j > i)
}

/// The rank of a candidate pair: 0 when either track is backed, else 1 plus the distance of the
/// pair's key from the rotation cursor (the keys of the tracks are in address order).
fn pair_rank(rot: u64, a: &CaTrack, b: &CaTrack) -> u64 {
    if (a.flags & b.flags) & F_UNBACKED == 0 {
        return 0;
    }
    (u64::from(a.addr) << 32 | u64::from(b.addr))
        .wrapping_sub(rot)
        .saturating_add(1)
}

/// Tests the pair of tracks `lo < hi`: the flat or chord separation against the pair's own
/// radius, then the vertical prefilter, and appends it to the candidates if it passes.
fn scan_pair(st: &mut CaState, stats: &mut CycleStats, lo: usize, hi: usize) {
    let (Some(oi), Some(cosl), Some(vi), Some(ti)) = (
        st.obs.get(lo).copied(),
        st.cos_lat.get(lo).copied(),
        st.speed.get(lo).copied(),
        st.tan_lat.get(lo).copied(),
    ) else {
        return;
    };
    let (Some(oj), Some(vj), Some(tj)) = (
        st.obs.get(hi),
        st.speed.get(hi).copied(),
        st.tan_lat.get(hi).copied(),
    ) else {
        return;
    };
    let r = cheap_radius(st, vi, vj, f64::from(oi.r95_m), f64::from(oj.r95_m));
    let d2 = if flat_valid(ti, tj, r) {
        flat_d2(&oi, cosl, oj)
    } else {
        stats.pairs_chord += 1;
        let (Some(ua), Some(ub)) = (
            unit_of(&mut st.unit, &st.obs, lo),
            unit_of(&mut st.unit, &st.obs, hi),
        ) else {
            return;
        };
        chord_d2(&ua, &ub)
    };
    if d2 <= r * r {
        if cannot_converge(st, &oi, oj) {
            stats.pairs_skipped_vertical += 1;
            return;
        }
        stats.candidates += 1;
        let c = Cand {
            rank: pair_rank(st.rot, &oi, oj),
            d2: d2 as u64,
            i: lo as u32,
            j: hi as u32,
        };
        if !keep_nearest(&mut st.cands, st.cfg.max_candidates, c) {
            stats.candidates_dropped += 1;
        }
    }
}

/// Scans every track's neighbourhood, appending the pairs within the flat-earth radius to
/// `st.cands`. Each band step, each search for the first track of a run of cells and each track
/// met in a cell is one unit of work, checked against the budget before it is done; when it runs
/// out the scan stops and the tracks not reached are counted.
///
/// A track's window is wide enough for every pair it can be in: the pair radius with the other
/// track's speed and 95 % radius taken as the largest there is. Left so, one fast or uncertain
/// track would stretch every window. Instead the few tracks with the widest reach (`FAST_TRACKS`,
/// [`reach_of_slow`]) are fast, and a track that is not fast looks only for tracks that are not
/// fast and weigh less (or weigh the same and have a higher number: [`finds_slow_pair`]), with
/// its own weight as the other's greatest; a fast track looks for every track that is not fast and
/// every fast one with a higher number, with the largest speed and radius of all. Each pair is then
/// found once, by the track that has the wider reach of the two or, if
/// both are alike, by the lower number, and its window holds the other track, because the window
/// of a track holds every track within the radius it was made for, whichever of the two the pair
/// test takes the latitude from (the bands it covers hold both, and the cosine the longitude
/// half-width is made with is the least of those of the bands). The pair is tested as `(lo, hi)`,
/// the lower number first, so the separation, the radius and the candidate are what the old scan
/// made of it; the candidates are the same set, in another order, which is no change to the table
/// that keeps the nearest nor to the evaluation order (a total order). The work of a track is
/// never more than the old scan's, since its window is the old one or inside it and the tracks met
/// in it are charged as before.
pub(crate) fn grid_scan(st: &mut CaState, stats: &mut CycleStats) {
    let n = st.obs.len();
    let n_bands = st.lon_cells.len();
    let last = n_bands.saturating_sub(1);
    let vmax = st.speed.iter().copied().fold(0.0f64, oa_math::max_f64);
    let rmax = st
        .obs
        .iter()
        .map(|o| f64::from(o.r95_m))
        .fold(0.0f64, oa_math::max_f64);
    let (cut, vslow, rslow) = reach_of_slow(st);
    let budget = st.cfg.work_budget;
    let mut work = 0u64;
    st.track_work_max = 0;
    // Each cycle starts at the first track the last one did not reach (by address, for the tracks
    // change between cycles), so a stack of tracks that spends the budget cannot hold the tracks
    // after it unscanned for ever (OA-CA-073). A track with no address at or above it starts at
    // the first.
    let start = if n == 0 || st.scan_from == 0 {
        0
    } else {
        st.obs.partition_point(|o| o.addr < st.scan_from) % n
    };
    let mut reached_all = true;
    'tracks: for step in 0..n {
        let i = (start + step) % n;
        let (Some(oi), Some(vi)) = (st.obs.get(i).copied(), st.speed.get(i).copied()) else {
            break;
        };
        let track_start = work;
        'track: {
            let wi = weight(st, vi, oi.r95_m);
            let fast_i = wi > cut;
            let ri = f64::from(oi.r95_m);
            let search = if fast_i {
                cheap_radius(st, vi, vmax, ri, rmax)
            } else {
                slow_search_radius(st, vi, ri, vslow, rslow, wi)
            };
            let rdeg = search / M_PER_DEG_LOW;
            let la = lat_band(st, oi.lat_deg);
            // Bands either side the radius can reach; at least one, at most all of them.
            let k =
                (oa_math::max_f64(oa_ieee::ceil(rdeg / st.band_deg), 1.0) as usize).min(n_bands);
            let b0 = la.saturating_sub(k);
            let b1 = if la + k > last { last } else { la + k };
            let mut cmin = 1.0f64;
            for b in b0..=b1 {
                if work >= budget {
                    stop_scan(st, stats, start, step, n);
                    reached_all = false;
                    break 'tracks;
                }
                if work - track_start >= TRACK_WORK_CAP {
                    mark_unscanned(st, i);
                    stats.tracks_unscanned += 1;
                    break 'track;
                }
                work += 1;
                let c = st.cos_edge.get(b).copied().unwrap_or(0.0);
                if c < cmin {
                    cmin = c;
                }
            }
            // Half-width of the longitude window, degrees; 360 takes every cell of a band.
            let w = if cmin > 0.02 { rdeg / cmin } else { 360.0 };
            // The window's edges as fractions of a turn, the same for every band.
            let turn_lo = (oi.lon_deg - w + 180.0) / 360.0;
            let turn_hi = (oi.lon_deg + w + 180.0) / 360.0;
            // Positions in `keys` never go back from one band to the next: every cell of a band is
            // above every cell of the band before it. `floor` is the least position a search in the
            // current band can return, `next_floor` the greatest position a piece of it ended at.
            let (mut floor, mut next_floor) = (0usize, 0usize);
            for lb in b0..=b1 {
                let nl = i64::from(st.lon_cells.get(lb).copied().unwrap_or(1));
                let first = u64::from(st.first_cell.get(lb).copied().unwrap_or(0));
                let lo = floor_i64(turn_lo * nl as f64);
                let hi = floor_i64(turn_hi * nl as f64);
                let (lo, hi) = if hi - lo + 1 >= nl {
                    (0, nl - 1)
                } else {
                    (lo, hi)
                };
                // The window `lo..=hi` is cut where it crosses a multiple of `nl` (the wrap of the
                // band; at most once, as it is under `nl` cells wide): each piece is a run of
                // consecutive cell numbers, and the keys are sorted by cell number. A piece costs one
                // unit, the search for the first key at or after its first cell, and then every key
                // up to its last cell is met at one unit each; a cell with no track is not visited and
                // costs nothing. The old scan paid one unit for every cell of the piece, empty or not,
                // and a piece has at least one cell, so this never costs more than the old scan did,
                // and finds the same tracks in the same order (the cells of the window in order, the
                // tracks of a cell by number).
                let mut at = lo;
                while at <= hi {
                    let wrap = i64::div_euclid(at, nl)
                        .saturating_add(1)
                        .saturating_mul(nl)
                        .saturating_sub(1);
                    let end = core::cmp::min(wrap, hi);
                    let c_lo = first + i64::rem_euclid(at, nl) as u64;
                    let c_hi = first + i64::rem_euclid(end, nl) as u64;
                    if work >= budget {
                        stop_scan(st, stats, start, step, n);
                        reached_all = false;
                        break 'tracks;
                    }
                    if work - track_start >= TRACK_WORK_CAP {
                        mark_unscanned(st, i);
                        stats.tracks_unscanned += 1;
                        break 'track;
                    }
                    work += 1;
                    let mut p = lower_bound_from(&st.keys, floor, c_lo << 32);
                    while let Some(&key) = st.keys.get(p) {
                        if key >> 32 > c_hi {
                            break;
                        }
                        if work >= budget {
                            stop_scan(st, stats, start, step, n);
                            reached_all = false;
                            break 'tracks;
                        }
                        if work - track_start >= TRACK_WORK_CAP {
                            mark_unscanned(st, i);
                            stats.tracks_unscanned += 1;
                            break 'track;
                        }
                        work += 1;
                        p += 1;
                        let j = (key & 0xFFFF_FFFF) as usize;
                        let Some(oj) = st.obs.get(j) else {
                            continue;
                        };
                        let wj = weight(st, st.speed.get(j).copied().unwrap_or(0.0), oj.r95_m);
                        let fast_j = wj > cut;
                        // The finder: the one that is fast if only one is; of two that are not fast
                        // the one that weighs more (the lower number if alike); two fast tracks can
                        // be one, and `j` is above `i` for the finder.
                        let mine = match (fast_i, fast_j) {
                            (true, false) => true,
                            (false, true) => false,
                            (true, true) => j > i,
                            (false, false) => finds_slow_pair(wi, i, wj, j),
                        };
                        if mine {
                            scan_pair(st, stats, i.min(j), i.max(j));
                        }
                    }
                    next_floor = next_floor.max(p);
                    // The next piece starts after `end`; there is none at the largest `i64`.
                    let Some(next) = end.checked_add(1) else {
                        break;
                    };
                    at = next;
                }
                floor = next_floor;
            }
        }
        st.track_work_max = st.track_work_max.max(work - track_start);
    }
    if reached_all {
        st.scan_from = 0;
    }
    stats.grid_work = work;
}

/// Marks the track at `i` as not reached this cycle.
fn mark_unscanned(st: &mut CaState, i: usize) {
    if let Some(o) = st.obs.get_mut(i) {
        o.flags |= F_UNSCANNED;
    }
}

/// The scan ran out of work at the track `step` places after `start`: the tracks from it on (in
/// the order of the scan) are unscanned, and the next cycle starts at the first of them.
fn stop_scan(st: &mut CaState, stats: &mut CycleStats, start: usize, step: usize, n: usize) {
    stats.tracks_unscanned += (n - step) as u64;
    for k in step..n {
        let at = (start + k) % n;
        mark_unscanned(st, at);
        if k == step {
            st.scan_from = st.obs.get(at).map_or(0, |o| o.addr);
        }
    }
}

/// `oa_ieee::floor(x) as i64`, without the call: the integer part of `x` taken toward zero, one
/// less if that is above `x` (a negative `x` with a fraction). Exact for every `x`: below 2^52 in
/// size the truncation is exact and the compare finds the floor; above it `x` is an integer, so
/// the truncation is `x` itself and the compare is false; the saturation of the cast at the ends
/// of `i64` and its zero for NaN are the cast of `floor` too.
fn floor_i64(x: f64) -> i64 {
    let t = x as i64;
    if (t as f64) > x {
        t.saturating_sub(1)
    } else {
        t
    }
}

/// The first position in `keys` (sorted) of a key at or above `target`, given that every key
/// before `floor` is below it: the answer of `keys.partition_point(|&x| x < target)`. It looks
/// at `floor`, `floor + 1`, `floor + 3`, ... (doubling steps) until it passes the target, then
/// searches the last gap, so it costs the log of the distance from `floor` and not of the length
/// of `keys`.
fn lower_bound_from(keys: &[u64], floor: usize, target: u64) -> usize {
    let mut lo = floor;
    let mut step = 1usize;
    let mut probe = floor;
    while let Some(&key) = keys.get(probe) {
        if key >= target {
            break;
        }
        lo = probe;
        probe = probe.saturating_add(step);
        step = step.saturating_mul(2);
    }
    let end = core::cmp::min(probe, keys.len());
    lo + keys
        .get(lo..end)
        .map_or(0, |gap| gap.partition_point(|&x| x < target))
}

/// Keeps the `cap` smallest candidates (nearest first, ties by track numbers) in `v`, a binary
/// max-heap on `Cand`'s order, so a full table gives up its largest separation, whatever the
/// scan order; bounded (`log cap` steps) and deterministic (the order is total). True if `c` is
/// nothing was dropped; false is one pair dropped (`c`, or the largest pair it displaced), which
/// the caller counts. The separations of flat-tested and chord-tested pairs rank alike only
/// within about 1 %; every drop is counted and degrades the net.
fn keep_nearest(v: &mut alloc::vec::Vec<Cand>, cap: usize, c: Cand) -> bool {
    if v.len() < cap {
        v.push(c);
        let mut k = v.len() - 1;
        while k > 0 {
            let p = (k - 1) / 2;
            let (Some(&a), Some(&b)) = (v.get(k), v.get(p)) else {
                break;
            };
            if a <= b {
                break;
            }
            v.swap(k, p);
            k = p;
        }
        return true;
    }
    let Some(&worst) = v.first() else {
        return false;
    };
    if c >= worst {
        return false;
    }
    if let Some(root) = v.first_mut() {
        *root = c;
    }
    let n = v.len();
    let mut k = 0;
    loop {
        let (l, r) = (2 * k + 1, 2 * k + 2);
        let mut m = k;
        if l < n && v.get(l) > v.get(m) {
            m = l;
        }
        if r < n && v.get(r) > v.get(m) {
            m = r;
        }
        if m == k {
            break;
        }
        v.swap(k, m);
        k = m;
    }
    // The old largest went out in place of `c`.
    false
}

/// The most work one track's search may spend in a cycle (OA-CA-073), 10 times the 672 units of the
/// busiest track of the 17 Nov whole-US hour (p99 512): a stack of tracks on one spot finds each
/// other at a cost that grows with the square of the stack, and a track past this stops and is
/// counted unscanned. Every track is visited within `ceil(tracks x TRACK_WORK_CAP / work budget)`
/// cycles, since each cycle takes at least `work budget / TRACK_WORK_CAP` of them.
pub(crate) const TRACK_WORK_CAP: u64 = 6_720;

/// The exact pair radius, metres: beyond it two tracks cannot be inside the largest minimum and
/// both 95 % radii at any time in the look-ahead, with a margin of 1 % for the scale of the
/// azimuthal projection the pair is measured in.
pub(crate) fn exact_radius(st: &CaState, i: usize, j: usize) -> Option<f64> {
    let (a, b) = (st.obs.get(i)?, st.obs.get(j)?);
    let (va, vb) = (st.speed.get(i).copied()?, st.speed.get(j).copied()?);
    Some(pair_radius(st, va, vb, f64::from(a.r95_m), f64::from(b.r95_m)) * EXACT_MARGIN)
}

/// The grid scan as it was before the cell search resumed from the previous cell's end (`grid.rs`
/// at 86861d0, verbatim): the oracle `cycle_oracle` runs. Test only.
#[cfg(test)]
pub(crate) mod legacy {
    use super::*;

    /// Scans every track's neighbourhood, appending the pairs within the flat-earth radius to
    /// `st.cands`. Each band step, cell probe and track met in a cell is one unit of work, checked
    /// against the budget before it is done; when it runs out the scan stops and the tracks not
    /// reached are counted.
    pub(crate) fn grid_scan(st: &mut CaState, stats: &mut CycleStats) {
        let n = st.obs.len();
        let n_bands = st.lon_cells.len();
        let last = n_bands.saturating_sub(1);
        let vmax = st.speed.iter().copied().fold(0.0f64, oa_math::max_f64);
        let rmax = st
            .obs
            .iter()
            .map(|o| f64::from(o.r95_m))
            .fold(0.0f64, oa_math::max_f64);
        let budget = st.cfg.work_budget;
        let mut work = 0u64;
        'tracks: for i in 0..n {
            let (Some(oi), Some(cosl), Some(vi), Some(ti)) = (
                st.obs.get(i).copied(),
                st.cos_lat.get(i).copied(),
                st.speed.get(i).copied(),
                st.tan_lat.get(i).copied(),
            ) else {
                break;
            };
            let ri = f64::from(oi.r95_m);
            let search = pair_radius(st, vi, vmax, ri, rmax) * CHEAP_MARGIN;
            let rdeg = search / M_PER_DEG_LOW;
            let la = lat_band(st, oi.lat_deg);
            // Bands either side the radius can reach; at least one, at most all of them.
            let k =
                (oa_math::max_f64(oa_ieee::ceil(rdeg / st.band_deg), 1.0) as usize).min(n_bands);
            let b0 = la.saturating_sub(k);
            let b1 = if la + k > last { last } else { la + k };
            let mut cmin = 1.0f64;
            for b in b0..=b1 {
                if work >= budget {
                    stats.tracks_unscanned = (n - i) as u64;
                    break 'tracks;
                }
                work += 1;
                let c = st.cos_edge.get(b).copied().unwrap_or(0.0);
                if c < cmin {
                    cmin = c;
                }
            }
            // Half-width of the longitude window, degrees; 360 takes every cell of a band.
            let w = if cmin > 0.02 { rdeg / cmin } else { 360.0 };
            for lb in b0..=b1 {
                let nl = i64::from(st.lon_cells.get(lb).copied().unwrap_or(1));
                let first = u64::from(st.first_cell.get(lb).copied().unwrap_or(0));
                let lo = oa_ieee::floor((oi.lon_deg - w + 180.0) / 360.0 * nl as f64) as i64;
                let hi = oa_ieee::floor((oi.lon_deg + w + 180.0) / 360.0 * nl as f64) as i64;
                let (lo, hi) = if hi - lo + 1 >= nl {
                    (0, nl - 1)
                } else {
                    (lo, hi)
                };
                for kk in lo..=hi {
                    if work >= budget {
                        stats.tracks_unscanned = (n - i) as u64;
                        break 'tracks;
                    }
                    work += 1;
                    let cell = first + i64::rem_euclid(kk, nl) as u64;
                    let mut p = st.keys.partition_point(|&x| x < cell << 32);
                    while let Some(&key) = st.keys.get(p) {
                        if key >> 32 != cell {
                            break;
                        }
                        if work >= budget {
                            stats.tracks_unscanned = (n - i) as u64;
                            break 'tracks;
                        }
                        work += 1;
                        p += 1;
                        let j = (key & 0xFFFF_FFFF) as usize;
                        if j <= i {
                            continue;
                        }
                        let (Some(oj), Some(vj), Some(tj)) = (
                            st.obs.get(j),
                            st.speed.get(j).copied(),
                            st.tan_lat.get(j).copied(),
                        ) else {
                            continue;
                        };
                        let r = pair_radius(st, vi, vj, ri, f64::from(oj.r95_m)) * CHEAP_MARGIN;
                        let d2 = if flat_valid(ti, tj, r) {
                            flat_d2(&oi, cosl, oj)
                        } else {
                            stats.pairs_chord += 1;
                            let (Some(ua), Some(ub)) = (
                                unit_of(&mut st.unit, &st.obs, i),
                                unit_of(&mut st.unit, &st.obs, j),
                            ) else {
                                continue;
                            };
                            chord_d2(&ua, &ub)
                        };
                        if d2 <= r * r {
                            if cannot_converge(st, &oi, oj) {
                                stats.pairs_skipped_vertical += 1;
                                continue;
                            }
                            stats.candidates += 1;
                            let c = Cand {
                                rank: pair_rank(st.rot, &oi, oj),
                                d2: d2 as u64,
                                i: i as u32,
                                j: j as u32,
                            };
                            if !keep_nearest(&mut st.cands, st.cfg.max_candidates, c) {
                                stats.candidates_dropped += 1;
                            }
                        }
                    }
                }
            }
        }
        stats.grid_work = work;
    }
}

#[cfg(test)]
mod tests {
    //! The pair tests against the exact ones, on deterministic scatters (the geometry is not
    //! proved: it rests on the trigonometry of `oa_math`, which the Kani harnesses do not reach).
    use super::*;
    use crate::types::AIRBORNE;
    use oa_geo::aeqd::{frame_new, project};

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    fn track(lat: f64, lon: f64) -> CaTrack {
        CaTrack {
            lat_deg: lat,
            lon_deg: lon,
            addr: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 0.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: crate::types::NO_REPORT_RATE,
            tracker_rate_q4: 0,
            tracker_half_q4: crate::types::NO_TRACKER_RANGE,
        }
    }

    /// The unit vector, the cosine and the absolute tangent of the latitude of `o`.
    fn vectors_of(o: &CaTrack) -> ([f64; 3], f64, f64) {
        let (sl, cl) = (
            oa_math::sin(o.lat_deg.to_radians()),
            oa_math::cos(o.lat_deg.to_radians()),
        );
        (unit_vector(o.lat_deg, o.lon_deg), cl, sl.abs() / cl)
    }

    /// A position `d` metres (on the sphere of `R_MIN_M`) from `(lat, lon)` toward a bearing.
    fn offset(lat: f64, lon: f64, d: f64, bearing: f64) -> (f64, f64) {
        let (th, p, b) = (d / R_MIN_M, lat.to_radians(), bearing);
        let sp2 = oa_math::sin(p) * oa_math::cos(th)
            + oa_math::cos(p) * oa_math::sin(th) * oa_math::cos(b);
        let p2 = oa_math::asin(sp2.clamp(-1.0, 1.0));
        let dl = oa_math::atan2(
            oa_math::sin(b) * oa_math::sin(th) * oa_math::cos(p),
            oa_math::cos(th) - oa_math::sin(p) * oa_math::sin(p2),
        );
        let mut l = lon + dl.to_degrees();
        if l > 180.0 {
            l -= 360.0;
        } else if l < -180.0 {
            l += 360.0;
        }
        (p2.to_degrees(), l)
    }

    // REQ: OA-CA-010
    #[test]
    fn the_integer_floor_is_the_floor_cast_for_every_float() {
        let mut g = Lcg(77);
        let mut specials = std::vec![
            0.0,
            -0.0,
            0.5,
            -0.5,
            1.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            f64::MAX,
            f64::MIN,
            9_223_372_036_854_775_807.0,
            -9_223_372_036_854_775_808.0,
            4_503_599_627_370_496.0,
            -4_503_599_627_370_496.0,
            4_503_599_627_370_495.5,
            -4_503_599_627_370_495.5,
        ];
        // The neighbours of each in the float order, and of every integer near zero.
        let near: std::vec::Vec<f64> = specials
            .iter()
            .flat_map(|&x| {
                [
                    f64::from_bits(x.to_bits().wrapping_add(1)),
                    f64::from_bits(x.to_bits().wrapping_sub(1)),
                ]
            })
            .collect();
        specials.extend(near);
        for k in -5_000i64..5_000 {
            let x = k as f64 / 8.0;
            specials.push(x);
            specials.push(f64::from_bits(x.to_bits().wrapping_add(1)));
            specials.push(f64::from_bits(x.to_bits().wrapping_sub(1)));
        }
        for _ in 0..500_000 {
            specials.push(f64::from_bits((g.next() * (u64::MAX as f64)) as u64));
            specials.push((g.next() - 0.5) * 2.0e6);
            specials.push((g.next() - 0.5) * 2.0e19);
        }
        for x in specials {
            assert_eq!(floor_i64(x), oa_ieee::floor(x) as i64, "{x:e}");
        }
    }

    // REQ: OA-CA-010
    #[test]
    fn the_search_from_a_floor_is_the_search_of_the_whole_list() {
        let mut g = Lcg(8);
        for case in 0..20_000u32 {
            let n = (g.next() * 40.0) as usize;
            let mut keys: std::vec::Vec<u64> = (0..n).map(|_| (g.next() * 30.0) as u64).collect();
            keys.sort_unstable();
            // Every target, and every floor at or before the first key at or above it.
            for target in 0..32u64 {
                let want = keys.partition_point(|&x| x < target);
                for floor in 0..=want {
                    assert_eq!(
                        lower_bound_from(&keys, floor, target),
                        want,
                        "case {case} target {target} floor {floor} keys {keys:?}"
                    );
                }
            }
        }
        // A list long enough for the doubling steps to run several times, and an empty one.
        let long: std::vec::Vec<u64> = (0..5_000).map(|k| k * 2).collect();
        for target in [0u64, 1, 2, 3, 4_999, 5_000, 9_998, 9_999, 10_000, 20_000] {
            let want = long.partition_point(|&x| x < target);
            for floor in [0, 1, 2, 3, 7, 100, 4_000]
                .into_iter()
                .filter(|&f| f <= want)
            {
                assert_eq!(lower_bound_from(&long, floor, target), want);
            }
        }
        assert_eq!(lower_bound_from(&[], 0, 5), 0);
    }

    // REQ: OA-CA-033
    #[test]
    fn the_chord_is_never_longer_than_the_arc_at_any_latitude() {
        let mut g = Lcg(11);
        for _ in 0..400_000 {
            let lat = (g.next() - 0.5) * 180.0;
            let lon = (g.next() - 0.5) * 360.0;
            let d = 1000.0 + g.next() * 1.0e6;
            let (lat2, lon2) = offset(lat, lon, d, g.next() * core::f64::consts::TAU);
            let (a, b) = (track(lat, lon), track(lat2, lon2));
            let (ua, ub) = (vectors_of(&a).0, vectors_of(&b).0);
            // The arc from the unit vectors: the angle between them, stable for small angles.
            let cross = [
                ua[1] * ub[2] - ua[2] * ub[1],
                ua[2] * ub[0] - ua[0] * ub[2],
                ua[0] * ub[1] - ua[1] * ub[0],
            ];
            let sin_t =
                oa_ieee::sqrt(cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]);
            let cos_t = ua[0] * ub[0] + ua[1] * ub[1] + ua[2] * ub[2];
            let arc = R_MIN_M * oa_math::atan2(sin_t, cos_t);
            let chord = oa_ieee::sqrt(chord_d2(&ua, &ub));
            assert!(
                chord <= arc * (1.0 + 1e-9),
                "{lat} {lon} {d}: {chord} {arc}"
            );
            // And no shorter than the arc by more than its cube term (about d^2 / 24 R^2).
            assert!(
                chord >= arc * (1.0 - 2.0e-2),
                "{lat} {lon} {d}: {chord} {arc}"
            );
        }
    }

    // REQ: OA-CA-033
    #[test]
    fn the_chord_is_never_longer_than_the_exact_distance_the_evaluation_uses() {
        // The exact distance is the projection's, as `evaluate` takes it: the radius of curvature
        // at the first position times the central angle. No margin.
        let mut g = Lcg(31);
        let mut smallest = f64::INFINITY;
        for _ in 0..200_000 {
            let lat = (g.next() - 0.5) * 2.0 * MAX_LAT_DEG;
            let lon = (g.next() - 0.5) * 360.0;
            let d = 100.0 + g.next() * 400_000.0;
            let (lat2, lon2) = offset(lat, lon, d, g.next() * core::f64::consts::TAU);
            let (a, b) = (track(lat, lon), track(lat2, lon2));
            let (ua, ub) = (vectors_of(&a).0, vectors_of(&b).0);
            let chord = oa_ieee::sqrt(chord_d2(&ua, &ub));
            let (x, y) = project(&frame_new(lat, lon), lat2, lon2);
            let exact = oa_ieee::sqrt(x * x + y * y);
            assert!(
                chord <= exact,
                "{lat} {lon} {d}: chord {chord} exact {exact}"
            );
            smallest = smallest.min(exact / chord);
        }
        std::eprintln!("smallest exact/chord ratio {smallest:.9}");
        assert!(smallest >= 1.0);
    }

    // REQ: OA-CA-033
    #[test]
    fn where_the_flat_test_is_valid_it_accepts_every_pair_the_exact_test_accepts() {
        let mut g = Lcg(5);
        let (mut valid, mut invalid, mut near) = (0u64, 0u64, 0u64);
        for _ in 0..600_000 {
            let lat = (g.next() - 0.5) * 2.0 * MAX_LAT_DEG;
            let lon = (g.next() - 0.5) * 360.0;
            // A pair radius as the grid forms it, and a separation up to the exact test's reach.
            let pr = 9_000.0 + g.next() * 260_000.0;
            let r = pr * CHEAP_MARGIN;
            let d = pr * EXACT_MARGIN * oa_ieee::sqrt(oa_ieee::sqrt(g.next()));
            let (lat2, lon2) = offset(lat, lon, d, g.next() * core::f64::consts::TAU);
            let (a, b) = (track(lat, lon), track(lat2, lon2));
            let (_, cos_a, tan_a) = vectors_of(&a);
            let (_, _, tan_b) = vectors_of(&b);
            let (x, y) = project(&frame_new(lat, lon), lat2, lon2);
            let exact = oa_ieee::sqrt(x * x + y * y);
            if exact > pr * EXACT_MARGIN {
                continue;
            }
            if flat_valid(tan_a, tan_b, r) {
                valid += 1;
                let f = oa_ieee::sqrt(flat_d2(&a, cos_a, &b));
                assert!(
                    f <= r,
                    "{lat} {lon} pr {pr}: flat {f} reach {r} exact {exact}"
                );
                if f > pr * 1.005 {
                    near += 1;
                }
            } else {
                invalid += 1;
                // Whatever the flat test would say, the chord test accepts.
                let (ua, ub) = (vectors_of(&a).0, vectors_of(&b).0);
                assert!(
                    oa_ieee::sqrt(chord_d2(&ua, &ub)) <= r,
                    "{lat} {lon} pr {pr}"
                );
            }
        }
        assert!(
            valid > 100_000 && invalid > 50_000,
            "{valid} {invalid} {near}"
        );
    }

    // REQ: OA-CA-034
    #[test]
    fn the_chord_is_finite_symmetric_and_not_negative_and_flat_validity_only_narrows() {
        let mut g = Lcg(23);
        for _ in 0..500_000 {
            let mut v = || {
                [
                    g.next() * 2.0 - 1.0,
                    g.next() * 2.0 - 1.0,
                    g.next() * 2.0 - 1.0,
                ]
            };
            let (a, b) = (v(), v());
            let d = chord_d2(&a, &b);
            assert!(d.is_finite() && d >= 0.0 && d == chord_d2(&b, &a));
            assert_eq!(chord_d2(&a, &a), 0.0);
            // Validity: a pair that is valid stays valid with smaller tangents and radius.
            let t = |x: f64| if x < 0.02 { f64::INFINITY } else { x * x * 5.0 };
            let (ta, tb, r) = (t(g.next()), t(g.next()), 1.0 + g.next() * 3.0e5);
            let (ta2, tb2, r2) = (ta * g.next(), tb * g.next(), r * g.next());
            if flat_valid(ta, tb, r) {
                assert!(ta.is_finite() && tb.is_finite() && flat_valid(ta2, tb2, r2));
            }
        }
    }

    // REQ: OA-CA-033
    #[test]
    fn the_flat_test_is_invalid_exactly_where_it_could_miss_a_pair() {
        // At a radius of 120 km the old cycle-wide limit was 66 degrees; the pair's own radius
        // keeps the flat test valid to there and sends the rest to the chord.
        let r = 120_000.0 * CHEAP_MARGIN;
        let t = |deg: f64| oa_math::tan(deg.to_radians());
        assert!(flat_valid(t(30.0), t(30.0), r));
        assert!(!flat_valid(t(80.0), t(80.0), r));
        // The larger of the two tangents decides.
        assert!(!flat_valid(t(10.0), t(80.0), r));
        assert!(flat_valid(t(0.0), t(0.0), 1.0e6));
        // A pole is never valid.
        assert!(!flat_valid(f64::INFINITY, 0.0, 1.0));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod coverage_tests {
    use super::*;
    use crate::ca_new;
    use crate::types::{
        Area, CaConfig, CaTrack, Volume, AIRBORNE, MAX_VOLUMES, NO_REPORT_RATE, NO_TRACKER_RANGE,
    };

    fn config(grid_band_m: f64) -> CaConfig {
        let volume = Volume {
            area: Area::Box {
                lat_min_e7: -1,
                lat_max_e7: 1,
                lon_min_e7: -1,
                lon_max_e7: 1,
            },
            alt_lo_ft: -100_000,
            alt_hi_ft: 100_000,
            h_m: 5_000.0,
            v_ft: 300.0,
        };
        CaConfig {
            max_tracks: 4,
            max_open: 3,
            max_candidates: 5,
            look_ahead_ns: 120_000_000_000,
            hysteresis_ns: 5_000_000_000,
            work_budget: 100_000,
            eval_budget: 10_000,
            max_speed_mps: 700.0,
            r95_cap_m: 20_000.0,
            grid_band_m,
            default_volume: volume,
            volumes: [volume; MAX_VOLUMES],
            n_volumes: 0,
            vrate_bound_fpm: 8_000.0,
            development_settings: false,
        }
    }

    // Derivation: a band of 0.001 degree makes 180,000 bands of about 360 / 0.001 cells each at the
    // equator, about 4e10 cells in all, above the 2^32 - 1 a cell number can hold, so the tables are
    // refused; a band of 0.01 degree makes about 4e8 cells and is built.
    // REQ: OA-CA-009
    #[test]
    fn a_grid_of_more_cells_than_a_cell_number_holds_is_refused() {
        assert!(grid_tables(0.001).is_none());
        let (lon_cells, first_cell, cos_edge) = grid_tables(0.01).unwrap();
        assert_eq!(lon_cells.len(), 18_000);
        assert_eq!(first_cell.len(), 18_000);
        assert_eq!(cos_edge.len(), 18_000);
    }

    // Derivation: the band that ends at the pole has the edge nearest the pole at 90 degrees, whose
    // cosine in radians is 6.1e-17, above zero, so the cosine is kept and the band has one cell; the
    // tangent of 90 degrees is 1.6e16, finite, so the tangent of a track at the pole is kept as it is.
    // These two values are what make the guards of `grid_tables` and `grid_build` unreachable.
    // REQ: OA-CA-009
    #[test]
    fn the_band_at_the_pole_has_a_positive_cosine_and_a_track_there_a_finite_tangent() {
        let (lon_cells, _, cos_edge) = grid_tables(1.0).unwrap();
        assert_eq!(lon_cells.len(), 180);
        assert_eq!(lon_cells.last().copied(), Some(1));
        assert!(cos_edge[179] > 0.0 && cos_edge[179] < 1e-15);
        let mut st = ca_new(&config(110_900.0)).unwrap();
        assert_eq!(st.band_deg, 1.0);
        st.obs.push(CaTrack {
            lat_deg: 90.0,
            lon_deg: 0.0,
            addr: 1,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 0.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: NO_REPORT_RATE,
            tracker_rate_q4: 0,
            tracker_half_q4: NO_TRACKER_RANGE,
        });
        grid_build(&mut st);
        assert!(st.tan_lat[0].is_finite() && st.tan_lat[0] > 1e15);
        // The pole falls on the upper edge of the last band and is held in it.
        assert_eq!(lat_band(&st, 90.0), 179);
        assert_eq!(lat_band(&st, -90.0), 0);
        // Below the pole of the south is held in the first band (no row has such a latitude).
        assert_eq!(lat_band(&st, -100.0), 0);
    }
}
