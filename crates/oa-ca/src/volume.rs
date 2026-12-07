//! Which volume's minima apply to a pair. Core (pure).

use oa_safety::geom::polygon_contains;

use crate::types::{Area, CaConfig, Volume, FIVE_NM_M, THREE_NM_M};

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

/// The minima `(horizontal metres, vertical feet)` that apply to a pair whose midpoint is at
/// `(lat_e7, lon_e7)` and mean altitude `alt_ft` (`None` if either altitude is unknown).
///
/// With a known altitude, the first volume of the list whose area and altitude band hold the
/// midpoint; none: the default volume. With an unknown altitude the band cannot be tested, so the
/// answer is the larger horizontal and the larger vertical minimum among the volumes whose area
/// holds the midpoint (whatever their band) AND the default volume, which a known altitude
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

/// Whether a volume is a 3 NM separation area: its horizontal minimum is 3 NM (OA-CA-070).
fn is_three_nm(v: &Volume) -> bool {
    is_three_nm_minimum(v.h_m)
}

/// Whether a horizontal minimum is 3 NM: within a metre of it (OA-CA-070).
fn is_three_nm_minimum(h_m: f64) -> bool {
    (h_m - THREE_NM_M).abs() < 1.0
}

/// Whether the point `(lat_e7, lon_e7)` at `alt_ft` is in a 3 NM separation area: the first
/// volume of the list whose area and altitude band hold it has a horizontal minimum of 3 NM. The
/// one definition of the area, for the pair minimum and for the display (OA-CA-070).
pub fn in_three_nm_area(cfg: &CaConfig, lat_e7: i32, lon_e7: i32, alt_ft: f64) -> bool {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    cfg.volumes
        .iter()
        .take(n)
        .find(|v| in_area(&v.area, lat_e7, lon_e7) && in_band(v, alt_ft))
        .is_some_and(is_three_nm)
}

/// Whether the point `(lat_e7, lon_e7)` is inside the area of any 3 NM volume, whatever its
/// altitude band. A track above every band whose position is inside one is not eligible for 3 NM,
/// and a pair it is in can have its mean altitude inside the band (OA-CA-070).
pub fn in_three_nm_position(cfg: &CaConfig, lat_e7: i32, lon_e7: i32) -> bool {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    cfg.volumes
        .iter()
        .take(n)
        .any(|v| is_three_nm(v) && in_area(&v.area, lat_e7, lon_e7))
}

/// [`volume_minima`], raised to 5 NM horizontally when `either_ineligible` and the minimum is
/// 3 NM (OA-CA-070): the larger of the two, never a lower value than the volume's.
pub fn pair_minima(
    cfg: &CaConfig,
    lat_e7: i32,
    lon_e7: i32,
    alt_ft: Option<f64>,
    either_ineligible: bool,
) -> (f64, f64) {
    let (h, z) = volume_minima(cfg, lat_e7, lon_e7, alt_ft);
    if either_ineligible && is_three_nm_minimum(h) {
        (FIVE_NM_M, z)
    } else {
        (h, z)
    }
}

/// The largest horizontal and vertical minima of the configuration, default volume included
/// (the radius of the candidate scan and the vertical skip use them: they can only widen). With a
/// 3 NM volume the horizontal one is at least 5 NM, the raised minimum of OA-CA-070.
pub fn volume_maxima(cfg: &CaConfig) -> (f64, f64) {
    let n = cfg.n_volumes.min(cfg.volumes.len());
    let mut h = cfg.default_volume.h_m;
    let mut z = cfg.default_volume.v_ft;
    for v in cfg.volumes.iter().take(n) {
        if v.h_m > h {
            h = v.h_m;
        }
        if is_three_nm(v) {
            h = oa_math::max_f64(h, FIVE_NM_M);
        }
        if v.v_ft > z {
            z = v.v_ft;
        }
    }
    (h, z)
}
