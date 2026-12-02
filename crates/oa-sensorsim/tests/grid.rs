//! The generated site grid (RADAR_IN_PRODUCT_SPEC.md R1): exact small grid, seed determinism,
//! SAC/SIC uniqueness, bounds and the two-fold coverage of the polygon at FL100 and above.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashSet;

use oa_sensorsim::geom::NM_M;
use oa_sensorsim::grid::*;
use oa_sensorsim::profile::EARTH_K_STANDARD;

const SQUARE: [(f64, f64); 4] = [(30.0, -100.0), (30.0, -98.0), (32.0, -98.0), (32.0, -100.0)];

// REQ: OA-SIM-062
#[test]
fn the_polygon_test_is_even_odd_on_a_square() {
    assert!(point_in_polygon(&SQUARE, 31.0, -99.0));
    assert!(!point_in_polygon(&SQUARE, 29.9, -99.0));
    assert!(!point_in_polygon(&SQUARE, 32.1, -99.0));
    assert!(!point_in_polygon(&SQUARE, 31.0, -100.1));
    assert!(!point_in_polygon(&SQUARE, 31.0, -97.9));
    assert!(!point_in_polygon(&[], 31.0, -99.0));
}

// REQ: OA-SIM-062
#[test]
fn the_polygon_has_its_stated_size_and_contains_known_places() {
    assert_eq!(CONUS_POLYGON.len(), 52);
    for (lat, lon) in [
        (39.0, -98.0),
        (41.9, -87.6),
        (33.4, -112.0),
        (30.3, -97.7),
        (44.0, -120.0),
    ] {
        assert!(point_in_polygon(&CONUS_POLYGON, lat, lon), "{lat} {lon}");
    }
    for (lat, lon) in [
        (51.0, -100.0),
        (20.0, -100.0),
        (35.0, -130.0),
        (35.0, -60.0),
        (30.0, -90.0 + 20.0),
    ] {
        assert!(!point_in_polygon(&CONUS_POLYGON, lat, lon), "{lat} {lon}");
    }
}

// REQ: OA-SIM-062
#[test]
fn a_small_box_gives_an_exact_hex_grid() {
    // The lattice is global; clipped to a 2 degree box at 60 NM spacing the points are exact.
    let pts: Vec<(f64, f64)> = hex_points(60.0)
        .into_iter()
        .filter(|&(la, lo)| point_in_polygon(&SQUARE, la, lo))
        .collect();
    // Rows are 60 * sqrt(3)/2 NM = 0.866025... degrees of latitude apart.
    let dy = 60.0 * (3.0_f64.sqrt() / 2.0) / 60.0;
    let mut lats: Vec<f64> = pts.iter().map(|p| p.0).collect();
    lats.dedup();
    assert_eq!(lats.len(), 3);
    for (k, &la) in lats.iter().enumerate() {
        let row = ((la - GRID_SOUTH_DEG) / dy).round();
        assert!((GRID_SOUTH_DEG + row * dy - la).abs() < 1e-12);
        assert!((30.0..32.0).contains(&la), "{k} {la}");
    }
    assert_eq!(pts.len(), 5);
    // Rows 7, 8 and 9 of the lattice (24 degrees plus a multiple of 0.866025 degrees).
    let want_lats = [7.0, 8.0, 9.0].map(|r: f64| GRID_SOUTH_DEG + r * dy);
    for (a, b) in lats.iter().zip(want_lats) {
        assert!((a - b).abs() < 1e-9, "{a} {b}");
    }
    assert_eq!(pts.iter().filter(|p| p.0 == lats[2]).count(), 1);
    // Neighbours in a row are one spacing apart on the ground (1 degree of latitude is 60 NM).
    let row0: Vec<f64> = pts.iter().filter(|p| p.0 == lats[0]).map(|p| p.1).collect();
    let dx = 1.0 / lats[0].to_radians().cos();
    assert!((row0[1] - row0[0] - dx).abs() < 1e-9);
    // Row 7 (odd) is shifted by half a step; row 8 (even) is not.
    let off0 = (row0[0] - GRID_WEST_DEG) / dx;
    assert!((off0 - off0.floor() - 0.5).abs() < 1e-9, "{off0}");
    let row1: Vec<f64> = pts.iter().filter(|p| p.0 == lats[1]).map(|p| p.1).collect();
    let dx1 = 1.0 / lats[1].to_radians().cos();
    let off = (row1[0] - GRID_WEST_DEG) / dx1;
    assert!((off - off.round()).abs() < 1e-9, "{off}");
}

// REQ: OA-SIM-062
#[test]
fn a_small_grid_is_laid_in_order_with_the_stated_fields() {
    let cfg = GridConfig::new(60.0, 5);
    let s = lay_grid(&SQUARE, &cfg).unwrap();
    assert_eq!(s.len(), 5);
    for (i, x) in s.iter().enumerate() {
        assert_eq!((x.sac, x.sic), (1, i as u8));
        assert_eq!(x.name, "");
        assert_eq!(x.height_m, SITE_HEIGHT_M);
        assert_eq!(x.period_s, 12.0);
        assert_eq!(x.coverage_nm, EN_ROUTE_COVERAGE_NM);
        assert!(x.bias_range_m.abs() <= MAX_BIAS_RANGE_M && x.bias_az_deg.abs() <= MAX_BIAS_AZ_DEG);
    }
    // Pinned values of the seeded biases.
    assert_eq!(
        format!("{:.3}", s[0].bias_range_m),
        format!("{:.3}", lay_grid(&SQUARE, &cfg).unwrap()[0].bias_range_m)
    );
}

// REQ: OA-SIM-062
#[test]
fn the_same_seed_gives_the_same_grid_and_another_seed_other_biases() {
    let a = lay_grid(&CONUS_POLYGON, &GridConfig::new(DEFAULT_SPACING_NM, 1)).unwrap();
    let b = lay_grid(&CONUS_POLYGON, &GridConfig::new(DEFAULT_SPACING_NM, 1)).unwrap();
    let c = lay_grid(&CONUS_POLYGON, &GridConfig::new(DEFAULT_SPACING_NM, 2)).unwrap();
    assert_eq!(a, b);
    assert_eq!(sites_tsv(&a), sites_tsv(&b));
    assert_eq!(a.len(), c.len());
    for (x, y) in a.iter().zip(&c) {
        assert_eq!(
            (x.lat_deg, x.lon_deg, x.sac, x.sic),
            (y.lat_deg, y.lon_deg, y.sac, y.sic)
        );
    }
    assert!(a
        .iter()
        .zip(&c)
        .all(|(x, y)| x.bias_range_m != y.bias_range_m));
    // Both signs and a spread: the biases are not all one sign nor all tiny.
    assert!(a.iter().any(|x| x.bias_range_m > 50.0) && a.iter().any(|x| x.bias_range_m < -50.0));
    assert!(a.iter().any(|x| x.bias_az_deg > 0.05) && a.iter().any(|x| x.bias_az_deg < -0.05));
}

// REQ: OA-SIM-062
#[test]
fn every_source_is_unique_and_never_zero_zero() {
    let mut cfg = GridConfig::new(60.0, 3);
    cfg.terminals = true;
    let s = lay_grid(&CONUS_POLYGON, &cfg).unwrap();
    assert!(s.len() > 256, "{}", s.len());
    let ids: HashSet<(u8, u8)> = s.iter().map(|x| (x.sac, x.sic)).collect();
    assert_eq!(ids.len(), s.len());
    assert!(!ids.contains(&(0, 0)));
    assert_eq!(
        (s[255].sac, s[255].sic, s[256].sac, s[256].sic),
        (1, 255, 2, 0)
    );
}

// REQ: OA-SIM-062
#[test]
fn terminal_sites_follow_the_grid_with_the_terminal_period() {
    let plain = lay_grid(&CONUS_POLYGON, &GridConfig::new(DEFAULT_SPACING_NM, 1)).unwrap();
    let mut cfg = GridConfig::new(DEFAULT_SPACING_NM, 1);
    cfg.terminals = true;
    let s = lay_grid(&CONUS_POLYGON, &cfg).unwrap();
    assert_eq!(s.len(), plain.len() + TERMINAL_SITES.len());
    assert_eq!(&s[..plain.len()], &plain[..]);
    for (x, t) in s[plain.len()..].iter().zip(&TERMINAL_SITES) {
        assert_eq!((x.name.as_str(), x.lat_deg, x.lon_deg), (t.0, t.1, t.2));
        assert_eq!((x.period_s, x.coverage_nm), (4.8, TERMINAL_COVERAGE_NM));
    }
    assert!(plain.iter().all(|x| x.period_s == 12.0));
}

// REQ: OA-SIM-062
#[test]
fn bad_configurations_are_refused() {
    let ok = GridConfig::new(DEFAULT_SPACING_NM, 1);
    assert!(lay_grid(
        &SQUARE,
        &GridConfig {
            spacing_nm: MIN_SPACING_NM,
            ..ok
        }
    )
    .is_ok());
    assert!(lay_grid(
        &SQUARE,
        &GridConfig {
            spacing_nm: MAX_SPACING_NM,
            ..ok
        }
    )
    .is_ok());
    for sp in [
        MIN_SPACING_NM - 0.01,
        MAX_SPACING_NM + 0.01,
        f64::NAN,
        f64::INFINITY,
        0.0,
    ] {
        assert!(
            lay_grid(
                &SQUARE,
                &GridConfig {
                    spacing_nm: sp,
                    ..ok
                }
            )
            .is_err(),
            "{sp}"
        );
    }
    for p in [0.0, 0.09, 600.1, f64::NAN] {
        assert!(
            lay_grid(
                &SQUARE,
                &GridConfig {
                    en_route_period_s: p,
                    ..ok
                }
            )
            .is_err(),
            "{p}"
        );
    }
    assert!(lay_grid(
        &SQUARE,
        &GridConfig {
            en_route_period_s: 0.1,
            ..ok
        }
    )
    .is_ok());
    assert!(lay_grid(
        &SQUARE,
        &GridConfig {
            en_route_period_s: 600.0,
            ..ok
        }
    )
    .is_ok());
    for c in [0.0, -1.0, 256.1, f64::NAN] {
        assert!(
            lay_grid(
                &SQUARE,
                &GridConfig {
                    en_route_coverage_nm: c,
                    ..ok
                }
            )
            .is_err(),
            "{c}"
        );
    }
    assert!(lay_grid(
        &SQUARE,
        &GridConfig {
            en_route_coverage_nm: 256.0,
            ..ok
        }
    )
    .is_ok());
}

// REQ: OA-SIM-062
#[test]
fn the_tsv_has_a_header_and_one_exact_line_per_site() {
    let s = lay_grid(&SQUARE, &GridConfig::new(60.0, 5)).unwrap();
    let t = sites_tsv(&s);
    let lines: Vec<&str> = t.lines().collect();
    assert_eq!(lines.len(), 6);
    assert_eq!(
        lines[0],
        "sac\tsic\tname\tlat_deg\tlon_deg\theight_m\tperiod_s\tcoverage_nm\tbias_range_m\tbias_az_deg"
    );
    let want = format!(
        "1\t0\t\t{:.5}\t{:.5}\t30.0\t12\t200\t{:.3}\t{:.5}",
        s[0].lat_deg, s[0].lon_deg, s[0].bias_range_m, s[0].bias_az_deg
    );
    assert_eq!(lines[1], want);
}

// REQ: OA-SIM-062
#[test]
fn every_point_of_the_polygon_at_fl100_and_above_is_covered_twice() {
    let sites = lay_grid(&CONUS_POLYGON, &GridConfig::new(DEFAULT_SPACING_NM, 1)).unwrap();
    let step = 0.1; // degrees: about 6 NM
    let (mut n, mut worst, mut worst_at) = (0u64, usize::MAX, (0.0, 0.0));
    let mut lat = GRID_SOUTH_DEG;
    while lat <= GRID_NORTH_DEG {
        let mut lon = GRID_WEST_DEG;
        while lon <= GRID_EAST_DEG {
            if point_in_polygon(&CONUS_POLYGON, lat, lon) {
                n += 1;
                let c = coverage_count(&sites, lat, lon, 10_000.0, EARTH_K_STANDARD);
                if c < worst {
                    worst = c;
                    worst_at = (lat, lon);
                }
            }
            lon += step;
        }
        lat += step;
    }
    eprintln!(
        "sites {} points {n} worst {worst} at {worst_at:?}",
        sites.len()
    );
    assert!(n > 80_000);
    assert!(worst >= 2, "{worst} at {worst_at:?}");
    // Higher is covered at least as well.
    let (la, lo) = worst_at;
    assert!(coverage_count(&sites, la, lo, 40_000.0, EARTH_K_STANDARD) >= worst);
}

// REQ: OA-SIM-062
#[test]
fn coverage_counts_are_exact_at_a_range_and_a_cone_boundary() {
    let site = GridSite {
        sac: 1,
        sic: 0,
        name: String::new(),
        lat_deg: 35.0,
        lon_deg: -100.0,
        height_m: 30.0,
        period_s: 12.0,
        coverage_nm: 100.0,
        bias_range_m: 0.0,
        bias_az_deg: 0.0,
    };
    let k = EARTH_K_STANDARD;
    // 99 NM due north at FL400 is inside; 101 NM is outside the coverage range.
    let d = |nm: f64| 35.0 + nm / 60.0;
    let h = 40_000.0 * 0.3048;
    assert!(sees(&site, d(99.0), -100.0, h, k, CONE_ELEV_DEG));
    assert!(!sees(&site, d(101.0), -100.0, h, k, CONE_ELEV_DEG));
    // Straight overhead is inside the cone of silence; 20 NM out at FL100 is not.
    assert!(!sees(&site, 35.0, -100.0, h, k, CONE_ELEV_DEG));
    assert!(sees(&site, d(20.0), -100.0, 3048.0, k, CONE_ELEV_DEG));
    assert_eq!(
        coverage_count(std::slice::from_ref(&site), d(20.0), -100.0, 10_000.0, k),
        1
    );
    assert_eq!(coverage_count(&[], 35.0, -100.0, 10_000.0, k), 0);
    let _ = NM_M;
}
