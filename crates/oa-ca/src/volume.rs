//! Which volume's minima apply to a pair. Core (pure).

use oa_safety::geom::polygon_contains;

use crate::types::{Area, CaConfig, Volume, FIVE_NM_M, MAX_VOLUMES, THREE_NM_M};

fn in_area(a: &Area, lat_e7: i32, lon_e7: i32) -> bool {
    match a {
        Area::Box {
            lat_min_e7,
            lat_max_e7,
            lon_min_e7,
            lon_max_e7,
        } => {
            lat_e7 >= *lat_min_e7
                && lat_e7 <= *lat_max_e7
                && lon_e7 >= *lon_min_e7
                && lon_e7 <= *lon_max_e7
        }
        Area::Polygon(p) => polygon_contains(p, lat_e7, lon_e7),
    }
}

fn in_band(v: &Volume, alt_ft: f64) -> bool {
    alt_ft >= f64::from(v.alt_lo_ft) && alt_ft <= f64::from(v.alt_hi_ft)
}

/// The minima `(horizontal metres, vertical feet)` at the point `(lat_e7, lon_e7)` and `alt_ft`
/// (`None` if it is unknown). A pair's are not one lookup but [`pair_minima_over`].
///
/// With a known altitude, the first volume of the list whose area and altitude band hold the
/// point; none: the default volume. With an unknown altitude the band cannot be tested, so the
/// answer is the larger horizontal and the larger vertical minimum among the volumes whose area
/// holds the point (whatever their band) AND the default volume, which a known altitude
/// outside every band would get: a missing altitude never picks a smaller minimum than any
/// altitude would (M5 rule 4). Work: at most [`crate::MAX_VOLUMES`] volumes.
pub fn volume_minima(cfg: &CaConfig, lat_e7: i32, lon_e7: i32, alt_ft: Option<f64>) -> (f64, f64) {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    let mut best = (cfg.default_volume.h_m, cfg.default_volume.v_ft);
    for v in cfg.volumes.iter().take(n) {
        if !in_area(&v.area, lat_e7, lon_e7) {
            continue;
        }
        match alt_ft {
            Some(a) => {
                if in_band(v, a) {
                    return (v.h_m, v.v_ft);
                }
            }
            None => {
                if v.h_m > best.0 {
                    best.0 = v.h_m;
                }
                if v.v_ft > best.1 {
                    best.1 = v.v_ft;
                }
            }
        }
    }
    match alt_ft {
        Some(_) => (cfg.default_volume.h_m, cfg.default_volume.v_ft),
        None => best,
    }
}

/// Some of the volumes of a configuration: bit `k` for volume `k`.
pub(crate) type VolumeSet = u32;
pub(crate) const ALL_VOLUMES: VolumeSet = VolumeSet::MAX;
const _: () = assert!(MAX_VOLUMES <= VolumeSet::BITS as usize);

/// The volumes `among`, in the order of the list, each with its own bit.
pub(crate) fn volumes_among(
    cfg: &CaConfig,
    among: VolumeSet,
) -> impl Iterator<Item = (&Volume, VolumeSet)> {
    let all = cfg.volumes.iter().take(cfg.n_volumes).zip(0u32..);
    all.map(|(v, k)| (v, 1 << k))
        .filter(move |(_, own)| among & own != 0)
}

/// The work of one lookup of a place in every one of `among`: a unit for each corner of a polygon and for each box.
pub(crate) fn lookup_work(cfg: &CaConfig, among: VolumeSet) -> u64 {
    volumes_among(cfg, among)
        .map(|(v, _)| match &v.area {
            Area::Box { .. } => 1,
            Area::Polygon(p) => u64::from(p.n),
        })
        .sum()
}

/// The vertical minimum at and above FL 290 between an aircraft not approved for RVSM and any
/// other, feet (JO 7110.65BB 4-5-1 b), and the lowest altitude judged to be at that flight level:
/// FL 290 less the 300 ft a level aircraft may read off it, as at FL 410 (41,300 ft).
pub const RVSM_SEPARATION_FT: f64 = 2000.0;
pub const RVSM_FLOOR_FT: f64 = 29_000.0 - 300.0;

/// `v_ft`, raised to [`RVSM_SEPARATION_FT`] when either of a pair is not approved and neither is
/// below [`RVSM_FLOOR_FT`]. `highest` are the highest altitudes each is at in the time judged, NaN
/// if unknown, which counts as not below (OA-CA-008).
pub(crate) fn rvsm_vertical(v_ft: f64, not_approved: bool, highest: [f64; 2]) -> f64 {
    if not_approved && !highest.iter().any(|alt| *alt < RVSM_FLOOR_FT) {
        oa_math::max_f64(v_ft, RVSM_SEPARATION_FT)
    } else {
        v_ft
    }
}

/// The largest minima, each by itself, that [`volume_minima`] gives at the point for any altitude from
/// `low` to `high`, or for an unknown one, when only the volumes `among` can hold it. They change only where a
/// band begins, or just over the end of one; the ends are whole
/// feet, so half a foot over one is in no band that begins at the next.
/// Work: each area at most once, none after one that holds the point at every altitude, and, for a range, each band
/// against the changes in it, at most two a volume.
pub(crate) fn largest_minima_at(
    cfg: &CaConfig,
    among: VolumeSet,
    (lat_e7, lon_e7): (i32, i32),
    altitudes: Option<(f64, f64)>,
) -> (f64, f64) {
    let larger =
        |a: (f64, f64), b: (f64, f64)| (oa_math::max_f64(a.0, b.0), oa_math::max_f64(a.1, b.1));
    let of = |v: &Volume| (v.h_m, v.v_ft);
    let Some((low, high)) = altitudes else {
        return volumes_among(cfg, among)
            .filter(|(v, _)| in_area(&v.area, lat_e7, lon_e7))
            .fold(of(&cfg.default_volume), |m, (v, _)| larger(m, of(v)));
    };
    let mut holding = 0;
    for (v, own) in volumes_among(cfg, among) {
        let (floor, ceiling) = (f64::from(v.alt_lo_ft), f64::from(v.alt_hi_ft));
        if ceiling >= low && floor <= high && in_area(&v.area, lat_e7, lon_e7) {
            holding |= own;
            if floor <= low && high <= ceiling {
                break;
            }
        }
    }
    let at = |alt: f64| {
        let first = volumes_among(cfg, holding).find(|(v, _)| in_band(v, alt));
        of(first.map_or(&cfg.default_volume, |(v, _)| v))
    };
    volumes_among(cfg, holding)
        .flat_map(|(v, _)| [f64::from(v.alt_lo_ft), f64::from(v.alt_hi_ft) + 0.5])
        .filter(|alt| low < *alt && *alt <= high)
        .fold(at(low), |m, alt| larger(m, at(alt)))
}

/// Whether a horizontal minimum of this configuration is one only a pair of eligible tracks may
/// be given (OA-CA-070): below 5 NM, and not of the built-in development settings.
fn is_reduced_minimum(cfg: &CaConfig, h_m: f64) -> bool {
    !cfg.development_settings && h_m < FIVE_NM_M
}

/// Whether the minimum conflict alert uses for an aircraft at `(lat_e7, lon_e7)` and `alt_ft` is
/// 3 NM, within a metre: that of the first volume of the list whose area and altitude band hold
/// it, else the default volume's. The display draws the 3 NM ring by it (OA-DSP-140).
pub fn in_three_nm_area(cfg: &CaConfig, lat_e7: i32, lon_e7: i32, alt_ft: f64) -> bool {
    let (h_m, _) = volume_minima(cfg, lat_e7, lon_e7, Some(alt_ft));
    (h_m - THREE_NM_M).abs() < 1.0
}

/// Whether a pair could be given a minimum below 5 NM at the point `(lat_e7, lon_e7)`, whatever
/// its altitude: the default volume's minimum is below it (the default covers every place the
/// listed volumes do not take), or a listed volume below it holds the point, whatever that
/// volume's band (OA-CA-070).
pub fn in_reduced_position(cfg: &CaConfig, lat_e7: i32, lon_e7: i32) -> bool {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    is_reduced_minimum(cfg, cfg.default_volume.h_m)
        || cfg
            .volumes
            .iter()
            .take(n)
            .any(|v| is_reduced_minimum(cfg, v.h_m) && in_area(&v.area, lat_e7, lon_e7))
}

/// Whether any volume of an issued preset, the default included, has a horizontal minimum below
/// 5 NM, so that the eligibility mode has something to judge (OA-CA-070).
pub fn has_reduced_minimum(cfg: &CaConfig) -> bool {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    is_reduced_minimum(cfg, cfg.default_volume.h_m)
        || cfg
            .volumes
            .iter()
            .take(n)
            .any(|v| is_reduced_minimum(cfg, v.h_m))
}

/// Whether two volumes of `cfg`, the default included, have different horizontal minima, and whether
/// two have different vertical ones.
pub fn minima_differ(cfg: &CaConfig) -> (bool, bool) {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    let differ = |minimum: fn(&Volume) -> f64| {
        let first = minimum(&cfg.default_volume);
        cfg.volumes.iter().take(n).any(|v| minimum(v) != first)
    };
    (differ(|v| v.h_m), differ(|v| v.v_ft))
}

/// [`volume_minima`], raised to 5 NM horizontally when `either_ineligible` and the minimum is
/// below it (OA-CA-070): never a lower value than the volume's.
pub fn pair_minima(
    cfg: &CaConfig,
    lat_e7: i32,
    lon_e7: i32,
    alt_ft: Option<f64>,
    either_ineligible: bool,
) -> (f64, f64) {
    let (h, z) = volume_minima(cfg, lat_e7, lon_e7, alt_ft);
    if either_ineligible && is_reduced_minimum(cfg, h) {
        (FIVE_NM_M, z)
    } else {
        (h, z)
    }
}

/// A place a minimum is looked up at: latitude and longitude, 1e-7 degree, and altitude, feet
/// (`None` if it is unknown).
pub type Place = (i32, i32, Option<f64>);

/// The minima of a pair (OA-CA-008): horizontally and vertically, each by itself, the largest of
/// [`pair_minima`] at the midpoint `mid` and at each aircraft's own place `own`, so that a pair is
/// given a smaller minimum only where both aircraft are. Work: three lookups.
pub fn pair_minima_over(
    cfg: &CaConfig,
    mid: Place,
    own: [Place; 2],
    either_ineligible: bool,
) -> (f64, f64) {
    let at = |(lat_e7, lon_e7, alt_ft): Place| {
        pair_minima(cfg, lat_e7, lon_e7, alt_ft, either_ineligible)
    };
    let (mut h, mut z) = at(mid);
    for place in own {
        let there = at(place);
        h = oa_math::max_f64(h, there.0);
        z = oa_math::max_f64(z, there.1);
    }
    (h, z)
}

/// The largest minima the configuration can give any pair (the radius of the candidate scan and
/// the vertical skip use them: they can only widen): [`widest_minima`] of a pair with an
/// ineligible track.
pub fn volume_maxima(cfg: &CaConfig) -> (f64, f64) {
    widest_minima(cfg, true)
}

/// An upper bound on what [`pair_minima_over`] gives a pair anywhere: the largest horizontal and
/// vertical minima of the configuration, default volume included, and with `either_ineligible`
/// the horizontal one at least 5 NM where any minimum is below it (OA-CA-070). Conflict alert
/// ranks the pairs under its evaluation budget by it.
pub fn widest_minima(cfg: &CaConfig, either_ineligible: bool) -> (f64, f64) {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    let mut h = cfg.default_volume.h_m;
    let mut z = cfg.default_volume.v_ft;
    for v in cfg.volumes.iter().take(n) {
        if v.h_m > h {
            h = v.h_m;
        }
        if v.v_ft > z {
            z = v.v_ft;
        }
    }
    if either_ineligible && has_reduced_minimum(cfg) {
        h = oa_math::max_f64(h, FIVE_NM_M);
    }
    (h, z)
}
