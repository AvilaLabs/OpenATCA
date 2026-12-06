//! The map from the STARS plane (nautical miles from the reference point) to latitude and
//! longitude, fitted to the file's own pairs. Shell (B1).
//!
//! The file gives each report both a plane position and a latitude and longitude, but not the
//! projection (docs/PPB_FORMAT.md section 5). A stereographic inverse of the reference point
//! left a mean error of 145 m; a cubic in the plane coordinates fitted to the pairs leaves the
//! rounding of the one-second latitude and longitude.

use crate::reader::PlaneSample;

const TERMS: usize = 10;
/// Plane coordinates are divided by this before the polynomial, nautical miles.
const SCALE_NM: f64 = 100.0;
/// Metres per degree of latitude used to report a fit's residual (one nautical mile a minute).
const M_PER_DEG: f64 = 111_120.0;

/// A cubic map from plane to geodetic coordinates. Plain data (A1).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaneMap {
    pub ref_lat_deg: f64,
    pub ref_lon_deg: f64,
    lat: [f64; TERMS],
    lon: [f64; TERMS],
    /// Median, 95th and 99th percentile of the fit's residual over its samples, metres.
    pub resid_m: [f64; 3],
    pub samples: usize,
}

fn terms(x_nm: f64, y_nm: f64) -> [f64; TERMS] {
    let (u, v) = (x_nm / SCALE_NM, y_nm / SCALE_NM);
    [
        1.0,
        u,
        v,
        u * u,
        u * v,
        v * v,
        u * u * u,
        u * u * v,
        u * v * v,
        v * v * v,
    ]
}

/// Solves `a x = b` by Gaussian elimination with partial pivoting; `None` for a singular system.
fn solve(mut a: [[f64; TERMS]; TERMS], mut b: [f64; TERMS]) -> Option<[f64; TERMS]> {
    for c in 0..TERMS {
        let p = (c..TERMS).max_by(|&i, &j| {
            let (x, y) = (
                a.get(i)
                    .and_then(|r| r.get(c))
                    .copied()
                    .unwrap_or(0.0)
                    .abs(),
                a.get(j)
                    .and_then(|r| r.get(c))
                    .copied()
                    .unwrap_or(0.0)
                    .abs(),
            );
            oa_math::cmp_canon_f64(x, y)
        })?;
        a.swap(c, p);
        b.swap(c, p);
        let piv = *a.get(c)?.get(c)?;
        if piv.abs() < 1e-12 {
            return None;
        }
        for r in c + 1..TERMS {
            let f = *a.get(r)?.get(c)? / piv;
            let row_c = *a.get(c)?;
            let bc = *b.get(c)?;
            for (k, rc) in row_c.iter().enumerate().skip(c) {
                *a.get_mut(r)?.get_mut(k)? -= f * rc;
            }
            *b.get_mut(r)? -= f * bc;
        }
    }
    let mut x = [0.0; TERMS];
    for r in (0..TERMS).rev() {
        let mut s = *b.get(r)?;
        for k in r + 1..TERMS {
            s -= *a.get(r)?.get(k)? * *x.get(k)?;
        }
        *x.get_mut(r)? = s / *a.get(r)?.get(r)?;
    }
    Some(x)
}

fn apply(c: &[f64; TERMS], t: &[f64; TERMS]) -> f64 {
    c.iter().zip(t).map(|(a, b)| a * b).sum()
}

impl PlaneMap {
    /// Fits the map to `samples`; `None` with fewer than 200 or a singular system.
    pub fn fit(ref_lat_deg: f64, ref_lon_deg: f64, samples: &[PlaneSample]) -> Option<PlaneMap> {
        if samples.len() < 200 {
            return None;
        }
        let cos_ref = ref_lat_deg.to_radians().cos();
        let mut ata = [[0.0; TERMS]; TERMS];
        let (mut atl, mut ato) = ([0.0; TERMS], [0.0; TERMS]);
        for s in samples {
            let t = terms(s.x_nm, s.y_nm);
            let dlat = s.lat_deg - ref_lat_deg;
            let dlon = (s.lon_deg - ref_lon_deg) * cos_ref;
            for (i, ti) in t.iter().enumerate() {
                for (j, tj) in t.iter().enumerate() {
                    if let Some(c) = ata.get_mut(i).and_then(|r| r.get_mut(j)) {
                        *c += ti * tj;
                    }
                }
                if let Some(c) = atl.get_mut(i) {
                    *c += ti * dlat;
                }
                if let Some(c) = ato.get_mut(i) {
                    *c += ti * dlon;
                }
            }
        }
        let lat = solve(ata, atl)?;
        let lon = solve(ata, ato)?;
        let mut m = PlaneMap {
            ref_lat_deg,
            ref_lon_deg,
            lat,
            lon,
            resid_m: [0.0; 3],
            samples: samples.len(),
        };
        let mut res: Vec<f64> = samples
            .iter()
            .map(|s| {
                let (la, lo) = m.to_geodetic(s.x_nm, s.y_nm);
                let dy = (la - s.lat_deg) * M_PER_DEG;
                let dx = (lo - s.lon_deg) * M_PER_DEG * s.lat_deg.to_radians().cos();
                dx.hypot(dy)
            })
            .collect();
        res.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
        let at = |p: f64| {
            let i = ((p * res.len() as f64).ceil() as usize).saturating_sub(1);
            res.get(i).copied().unwrap_or(f64::NAN)
        };
        m.resid_m = [at(0.5), at(0.95), at(0.99)];
        Some(m)
    }

    /// Latitude and longitude of a plane position, degrees.
    pub fn to_geodetic(&self, x_nm: f64, y_nm: f64) -> (f64, f64) {
        let t = terms(x_nm, y_nm);
        let lat = self.ref_lat_deg + apply(&self.lat, &t);
        let cos_ref = self.ref_lat_deg.to_radians().cos();
        (lat, self.ref_lon_deg + apply(&self.lon, &t) / cos_ref)
    }
}
