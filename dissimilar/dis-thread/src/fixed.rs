//! Integer trigonometry and local lengths (DIS-11). No floating point.
//!
//! Sine and cosine come from a table of 3,601 entries, one per 0.1 degree, scale 1e9, built once
//! by an integer Taylor series (scale 1e18, `i128`) on the first quadrant and mirrored. Between
//! entries the value is interpolated linearly, an error under 4e-7.

use std::sync::OnceLock;

/// Scale of the table values: 1.0 is `ONE`.
pub const ONE: i64 = 1_000_000_000;
/// Pi at scale 1e18.
const PI_E18: i128 = 3_141_592_653_589_793_238;
const E18: i128 = 1_000_000_000_000_000_000;
/// One entry per 0.1 degree.
const STEPS: usize = 3600;

struct Table {
    sin: Vec<i64>,
}

fn quadrant_sin(k: i128) -> i64 {
    // x = pi * k / 1800 radians, scale 1e18, k in 0..=900.
    let x = PI_E18 * k / 1800;
    let x2 = x * x / E18;
    let mut term = x;
    let mut sum = x;
    let mut n: i128 = 1;
    while n < 12 {
        // term *= -x^2 / ((2n)(2n+1))
        term = -term * x2 / E18 / ((2 * n) * (2 * n + 1));
        sum += term;
        n += 1;
    }
    // Round from scale 1e18 to 1e9.
    let r = (sum + 500_000_000) / 1_000_000_000;
    i64::try_from(r).unwrap_or(0)
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        let mut sin = vec![0i64; STEPS + 1];
        for k in 0..=900usize {
            let v = quadrant_sin(k as i128);
            if let Some(s) = sin.get_mut(k) {
                *s = v;
            }
            // sin(180 - a) = sin(a)
            if let Some(s) = sin.get_mut(1800 - k) {
                *s = v;
            }
            // sin(180 + a) = -sin(a); sin(360 - a) = -sin(a)
            if let Some(s) = sin.get_mut(1800 + k) {
                *s = -v;
            }
            if let Some(s) = sin.get_mut(STEPS - k) {
                *s = -v;
            }
        }
        Table { sin }
    })
}

fn sin_at(i: usize) -> i64 {
    table().sin.get(i).copied().unwrap_or(0)
}

/// Sine of an angle in 1e-7 degree, scale `ONE`.
pub fn sin_e7(angle_e7: i64) -> i64 {
    let full = 3_600_000_000i64;
    let a = angle_e7.rem_euclid(full);
    let step = 1_000_000i64; // 0.1 degree in 1e-7 degree
    let i = usize::try_from(a / step).unwrap_or(0);
    let frac = a % step;
    let lo = sin_at(i);
    let hi = sin_at(i + 1);
    lo + (hi - lo) * frac / step
}

/// Cosine of an angle in 1e-7 degree, scale `ONE`.
pub fn cos_e7(angle_e7: i64) -> i64 {
    sin_e7(angle_e7 + 900_000_000)
}

/// Sine and cosine of an angle in 0.1 degree.
pub fn sin_cos_tenth(angle_tenth: i64) -> (i64, i64) {
    (
        sin_e7(angle_tenth * 1_000_000),
        cos_e7(angle_tenth * 1_000_000),
    )
}

/// Millimetres of one degree of latitude at `lat_e7` (WGS-84 series).
pub fn mm_per_deg_lat(lat_e7: i64) -> i64 {
    let c2 = cos_e7(2 * lat_e7);
    let c4 = cos_e7(4 * lat_e7);
    111_132_954 - 559_822 * c2 / ONE + 1_175 * c4 / ONE
}

/// Millimetres of one degree of longitude at `lat_e7` (WGS-84 series); at least 1,000,000.
pub fn mm_per_deg_lon(lat_e7: i64) -> i64 {
    let c1 = cos_e7(lat_e7);
    let c3 = cos_e7(3 * lat_e7);
    let c5 = cos_e7(5 * lat_e7);
    (111_412_840 * c1 / ONE - 93_500 * c3 / ONE + 118 * c5 / ONE).max(1_000_000)
}

/// North and east displacement in millimetres of the point `(lat2, lon2)` from `(lat1, lon1)`, the
/// lengths taken at the mean latitude. Longitude difference wraps at 180 degrees.
pub fn offset_mm(lat1_e7: i64, lon1_e7: i64, lat2_e7: i64, lon2_e7: i64) -> (i64, i64) {
    let mid = (lat1_e7 + lat2_e7) / 2;
    let mut dlon = lon2_e7 - lon1_e7;
    if dlon > 1_800_000_000 {
        dlon -= 3_600_000_000;
    } else if dlon < -1_800_000_000 {
        dlon += 3_600_000_000;
    }
    let n = (lat2_e7 - lat1_e7) as i128 * mm_per_deg_lat(mid) as i128 / 10_000_000;
    let e = dlon as i128 * mm_per_deg_lon(mid) as i128 / 10_000_000;
    (clamp_i64(n), clamp_i64(e))
}

/// The point reached from `(lat, lon)` by moving `n_mm` north and `e_mm` east.
pub fn displace_e7(lat_e7: i64, lon_e7: i64, n_mm: i64, e_mm: i64) -> (i64, i64) {
    let dlat = n_mm as i128 * 10_000_000 / mm_per_deg_lat(lat_e7) as i128;
    let dlon = e_mm as i128 * 10_000_000 / mm_per_deg_lon(lat_e7) as i128;
    let lat = (lat_e7 as i128 + dlat).clamp(-900_000_000, 900_000_000);
    let mut lon = lon_e7 as i128 + dlon;
    while lon > 1_800_000_000 {
        lon -= 3_600_000_000;
    }
    while lon < -1_800_000_000 {
        lon += 3_600_000_000;
    }
    (clamp_i64(lat), clamp_i64(lon))
}

fn clamp_i64(v: i128) -> i64 {
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

/// East and north velocity in mm/s from a ground speed in 0.1 kt and a track in 0.1 degree.
pub fn velocity_mmps(gs_tenth_kt: i64, track_tenth: i64) -> (i64, i64) {
    // 1 kt = 1852000 mm / 3600 s; 0.1 kt = 1852 / 36 mm/s.
    let v = gs_tenth_kt * 1852 / 36;
    let (s, c) = sin_cos_tenth(track_tenth);
    (v * s / ONE, v * c / ONE)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    // Derivation: the table value at every 0.1 degree is compared with the library sine (a test may
    // use floating point, the thread may not); the two differ by under 2e-9.
    // REQ: OA-DIS-003
    #[test]
    fn the_integer_table_matches_the_library_sine() {
        for k in 0..3600i64 {
            let a = (k as f64) * 0.1f64.to_radians();
            let got = sin_e7(k * 1_000_000) as f64 / ONE as f64;
            assert!(
                (got - a.sin()).abs() < 2e-9,
                "k={k} got={got} want={}",
                a.sin()
            );
            let gotc = cos_e7(k * 1_000_000) as f64 / ONE as f64;
            assert!((gotc - a.cos()).abs() < 2e-9, "k={k}");
        }
    }

    // Derivation: between two entries the linear interpolation is within 4e-7 of the library sine.
    // REQ: OA-DIS-003
    #[test]
    fn interpolation_is_within_four_parts_in_ten_million() {
        for a in [
            1_234_567i64,
            400_000_001,
            1_234_567_890,
            2_999_999_999,
            -45_000_001,
        ] {
            let want = (a as f64 / 1e7).to_radians().sin();
            let got = sin_e7(a) as f64 / ONE as f64;
            assert!((got - want).abs() < 4e-7, "a={a}");
        }
    }

    // Derivation: the WGS-84 series gives 110,574 m at the equator and 111,694 m at the pole for a
    // degree of latitude, and 111,319 m at the equator for longitude, from the published ellipsoid.
    // REQ: OA-DIS-003
    #[test]
    fn degree_lengths_match_the_ellipsoid() {
        assert!((mm_per_deg_lat(0) - 110_574_000).abs() < 3_000);
        assert!((mm_per_deg_lat(900_000_000) - 111_694_000).abs() < 3_000);
        assert!((mm_per_deg_lon(0) - 111_319_000).abs() < 3_000);
        // At 30 degrees: 110,852 m and 96,486 m (the usual table).
        assert!((mm_per_deg_lat(300_000_000) - 110_852_000).abs() < 3_000);
        assert!((mm_per_deg_lon(300_000_000) - 96_486_000).abs() < 3_000);
    }

    // Derivation: 450 kt on track 090 is 231.5 m/s east and 0 north; on track 000 it is 0 east.
    // REQ: OA-DIS-003
    #[test]
    fn velocity_components() {
        let (e, n) = velocity_mmps(4500, 900);
        assert!((e - 231_500).abs() < 100 && n.abs() < 10, "{e} {n}");
        let (e, n) = velocity_mmps(4500, 0);
        assert!(e.abs() < 10 && (n - 231_500).abs() < 100, "{e} {n}");
        let (e, n) = velocity_mmps(1000, 2250);
        assert!(
            (e + 36_380).abs() < 100 && (n + 36_380).abs() < 100,
            "{e} {n}"
        );
    }

    // Derivation: a displacement of 1 km north and 2 km east and the offset back agree within
    // 200 mm (the length of a degree of longitude is taken at the mean latitude one way and at the
    // start the other, a difference of 8 cm here), and a longitude difference across 180 degrees
    // wraps.
    // REQ: OA-DIS-003
    #[test]
    fn displace_and_offset_round_trip() {
        let (lat, lon) = displace_e7(300_000_000, -820_000_000, 1_000_000, 2_000_000);
        let (n, e) = offset_mm(300_000_000, -820_000_000, lat, lon);
        assert!(
            (n - 1_000_000).abs() < 200 && (e - 2_000_000).abs() < 200,
            "{n} {e}"
        );
        let (_, e) = offset_mm(0, 1_799_999_000, 0, -1_799_999_000);
        assert!(e > 0 && e < 1_000_000, "{e}");
    }
}
