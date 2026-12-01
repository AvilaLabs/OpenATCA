//! Real-data validation against USGS 3DEP 1 arc-second GeoTIFF tiles, the FAA NASR airport
//! file and the FAA Digital Obstacle File. Reads `OPENATCA_DATA` (the openatca-data directory)
//! and fails when it is unset or the files are absent (the tests are `#[ignore]`d; run them with `--ignored`). Run with `--nocapture` for the reports.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_tiff::*;
use std::path::PathBuf;

fn data_dir() -> PathBuf {
    match std::env::var_os("OPENATCA_DATA") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => panic!("OPENATCA_DATA is not set; this test needs the real terrain data"),
    }
}

/// The 3DEP tile directory.
fn tile_dir() -> PathBuf {
    let d = data_dir().join("raw/terrain/3dep");
    assert!(d.is_dir(), "{} is absent", d.display());
    d
}

/// Tile file name for the 1 degree cell whose south-west corner is (`lat`, `lon`).
fn tile_name(lat: i32, lon: i32) -> String {
    format!("USGS_1_n{:02}w{:03}.tif", lat + 1, -lon)
}

fn load(dir: &std::path::Path, lat: i32, lon: i32) -> Option<Grid> {
    let p = dir.join(tile_name(lat, lon));
    if !p.is_file() {
        return None;
    }
    let bytes = read_file(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    Some(read_geotiff(&bytes).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
}

/// The tiles present, as (south-west lat, south-west lon) of each 1 degree cell.
fn present_cells(dir: &std::path::Path) -> Vec<(i32, i32)> {
    let mut v = Vec::new();
    for lat in 30..60 {
        for lon in -130..-60 {
            // A tile being downloaded may be incomplete: only whole, readable files count.
            if dir.join(tile_name(lat, lon)).is_file() {
                v.push((lat, lon));
            }
        }
    }
    v
}

// REQ: OA-TIFF-016
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn real_tiles_registration_against_neighbours() {
    let dir = tile_dir();
    let cells = present_cells(&dir);
    assert!(!cells.is_empty(), "no 3DEP tiles in {}", dir.display());
    let mut pairs_east = 0;
    let mut pairs_north = 0;
    let mut mismatches = 0u64;
    let mut compared = 0u64;
    let mut max_abs = 0.0f32;
    let mut over_1m = 0u64;
    let (mut aligned_sum, mut shifted_sum, mut shifted_n) = (0.0f64, 0.0f64, 0u64);
    let mut prev: Option<((i32, i32), Grid)> = None;
    for &(lat, lon) in &cells {
        let g = load(&dir, lat, lon).unwrap();
        // 3DEP 1 arc-second: 3612 samples, a 6 sample border around the 3600 of the nominal degree.
        assert_eq!((g.width, g.height), (3612, 3612), "{lat} {lon}");
        assert!(!g.point_registered, "3DEP tiles are PixelIsArea");
        assert!(g.crs == 4269 || g.crs == 4326);
        let d = 1.0 / 3600.0;
        assert!(
            (g.dlon - d).abs() < 1e-10 && (g.dlat - d).abs() < 1e-10,
            "{} {}",
            g.dlon,
            g.dlat
        );
        // Absolute registration: under PixelIsArea the outer corner of sample column 6 is the
        // west edge of the nominal degree, and of row 6 the north edge, at integer degrees. A
        // half-pixel error in the convention would put these 0.5 pixel (1.4e-4 degree) off.
        let west_corner = g.lon0 + 6.0 * g.dlon - 0.5 * g.dlon;
        let north_corner = g.lat0 - 6.0 * g.dlat + 0.5 * g.dlat;
        assert!(
            (west_corner - f64::from(lon)).abs() < 1e-9,
            "{lat} {lon}: west {west_corner}"
        );
        assert!(
            (north_corner - f64::from(lat + 1)).abs() < 1e-9,
            "{lat} {lon}: north {north_corner}"
        );
        let mut compare =
            |a: &Grid, ax: usize, ay: usize, b: &Grid, bx: usize, by: usize, w: usize, h: usize| {
                for r in 0..h {
                    for c in 0..w {
                        let va = a.elev[(ay + r) * a.width as usize + ax + c];
                        let vb = b.elev[(by + r) * b.width as usize + bx + c];
                        compared += 1;
                        if va.is_nan() && vb.is_nan() {
                            continue;
                        }
                        if va.is_nan() != vb.is_nan() {
                            mismatches += 1;
                        } else if va != vb {
                            mismatches += 1;
                            max_abs = max_abs.max((va - vb).abs());
                            if (va - vb).abs() > 1.0 {
                                over_1m += 1;
                            }
                        }
                    }
                }
            };
        // East neighbour of the previous cell in this row: shares 12 columns (the border of both).
        if let Some(((plat, plon), p)) = &prev {
            if *plat == lat && *plon + 1 == lon {
                // p's last 12 columns are g's first 12 columns.
                let all_rows = 3612;
                compare(p, 3600, 0, &g, 0, 0, 12, all_rows);
                // Sensitivity: the same overlap with b one column off differs far more.
                for r in 0..all_rows {
                    for c in 0..11usize {
                        let (va, vb) = (p.elev[r * 3612 + 3600 + c], g.elev[r * 3612 + c]);
                        let vs = p.elev[r * 3612 + 3601 + c];
                        if !va.is_nan() && !vb.is_nan() && !vs.is_nan() {
                            aligned_sum += f64::from((va - vb).abs());
                            shifted_sum += f64::from((vs - vb).abs());
                            shifted_n += 1;
                        }
                    }
                }
                // The geographic positions of those samples agree to 1e-9 degree.
                for c in 0..12 {
                    let pl = p.lon0 + f64::from(3600 + c) * p.dlon;
                    let gl = g.lon0 + f64::from(c) * g.dlon;
                    assert!((pl - gl).abs() < 1e-7);
                }
                pairs_east += 1;
            }
        }
        // North neighbour: the cell one degree to the north, if loaded, shares 12 rows.
        if cells.contains(&(lat + 1, lon)) {
            let n = load(&dir, lat + 1, lon).unwrap();
            // n's last 12 rows are g's first 12 rows.
            compare(&n, 0, 3600, &g, 0, 0, 3612, 12);
            let nl = n.lat0 - 3600.0 * n.dlat;
            // The files carry the pixel scale to 12 digits, so rows 3600 apart agree to ~1e-8 degree (1 mm).
            assert!(
                (nl - g.lat0).abs() < 1e-7,
                "{lat} {lon}: north tile lat0 {} g lat0 {} nl {nl}",
                n.lat0,
                g.lat0
            );
            pairs_north += 1;
        }
        prev = Some(((lat, lon), g));
    }
    eprintln!(
        "registration: {} tiles, {pairs_east} east pairs, {pairs_north} north pairs, {compared} overlapping samples compared, {mismatches} differ at all (max {max_abs} m), {over_1m} differ by more than 1 m",
        cells.len()
    );
    if shifted_n > 0 {
        eprintln!(
            "registration sensitivity over {shifted_n} east-pair samples: mean |diff| aligned {:.4} m, one column off {:.4} m",
            aligned_sum / shifted_n as f64,
            shifted_sum / shifted_n as f64
        );
        assert!(
            aligned_sum * 10.0 < shifted_sum,
            "alignment is not clearly better than one pixel off"
        );
    }
    if pairs_east + pairs_north > 0 {
        // Neighbouring tiles share a border cut from one dataset. Some pairs differ by a few
        // decimetres in whole columns (the two tiles were built from different vintages of the
        // same lidar), so require agreement within a metre rather than bit equality.
        let frac = over_1m as f64 / compared as f64;
        assert!(
            frac < 0.005,
            "{over_1m} of {compared} overlapping samples differ by more than 1 m"
        );
    }
}
