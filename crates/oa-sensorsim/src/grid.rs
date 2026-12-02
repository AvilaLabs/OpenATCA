//! A synthetic grid of secondary radars over the conterminous US. Core (pure): a function of the
//! configuration; the same configuration gives the same sites, byte for byte.
//!
//! **Everything here is generated, none of it is the real radar network.** No site, bias, period
//! or coverage is taken from FAA or any other external data; each number is a stated choice,
//! marked `GUESS` where nothing sources it, so a run on this grid says how the tracker behaves on
//! a plausible dense network, not where real radars are.
//!
//! * [`CONUS_POLYGON`]: 52 vertices, written by hand from a map of the coastline and the national
//!   borders, accurate to roughly a tenth of a degree (10 km) in most places and worse on the
//!   Great Lakes, which it treats as land. Approximate; it clips the grid, nothing more.
//! * [`lay_grid`]: a hexagonal lattice at a stated spacing (rows `spacing * sqrt(3) / 2` apart,
//!   alternate rows shifted by half a spacing, east-west steps widened by `1 / cos(latitude)` so
//!   the ground spacing stays about constant), anchored at the south-west corner of
//!   [`GRID_SOUTH_DEG`], [`GRID_WEST_DEG`], clipped to the polygon.
//! * Per site: a unique SAC/SIC, a seeded registration bias within stated bounds, a rotation
//!   period (en route 12 s; 4.8 s for the optional terminal sites), a coverage range and an
//!   antenna height.
//! * [`TERMINAL_SITES`]: an optional list of busy-airport positions that get a terminal radar
//!   (4.8 s, shorter coverage) in addition to the grid. GUESS: the list and the positions
//!   (rounded to 0.01 degree, from general knowledge, not from a chart).

use crate::error::SimError;
use crate::geom::{central_angle, elevation_deg, line_of_sight, FT_M, NM_M};
use crate::prng::Rng;
use crate::profile::{SCAN_EN_ROUTE_S, SCAN_TERMINAL_S};

/// Limit: sites in a grid (SAC/SIC are two octets).
pub const MAX_GRID_SITES: usize = 4096;
/// Smallest spacing accepted, nautical miles (a denser grid than this is over the site limit).
pub const MIN_SPACING_NM: f64 = 30.0;
/// Largest spacing accepted, nautical miles.
pub const MAX_SPACING_NM: f64 = 400.0;
/// Southern edge of the lattice, degrees north (south of the Florida Keys and the Rio Grande).
pub const GRID_SOUTH_DEG: f64 = 24.0;
/// Western edge of the lattice, degrees east (west of Cape Flattery).
pub const GRID_WEST_DEG: f64 = -125.5;
/// Northern edge of the lattice, degrees north.
pub const GRID_NORTH_DEG: f64 = 49.5;
/// Eastern edge of the lattice, degrees east.
pub const GRID_EAST_DEG: f64 = -66.0;
/// Spacing of the default grid, nautical miles: the largest of the 10 NM steps tried (80 NM leaves 10 sample points with one site) that keeps every
/// point of the polygon at FL100 and above covered by two sites (see `tests/grid.rs`).
pub const DEFAULT_SPACING_NM: f64 = 70.0;
/// Antenna height above the ellipsoid, metres. GUESS: 30 m, a tower of about 100 ft.
pub const SITE_HEIGHT_M: f64 = 30.0;
/// En-route coverage range, nautical miles. GUESS: 200 NM, a typical long-range SSR; the CAT048
/// element reaches 256 NM. Past the radio horizon the line of sight is what limits it.
pub const EN_ROUTE_COVERAGE_NM: f64 = 200.0;
/// Terminal coverage range, nautical miles. GUESS: 60 NM.
pub const TERMINAL_COVERAGE_NM: f64 = 60.0;
/// Largest registration bias in range, metres, either sign. GUESS: no sourced value (docs/
/// BENCHMARKS.md 3.1 "Gaps"); a few tens of metres is the size registration corrections remove.
pub const MAX_BIAS_RANGE_M: f64 = 100.0;
/// Largest registration bias in azimuth, degrees, either sign. GUESS: 0.1 degree, as above.
pub const MAX_BIAS_AZ_DEG: f64 = 0.1;
/// The cone of silence of the realistic profile, degrees of elevation (`REALISTIC_MSSR`).
pub const CONE_ELEV_DEG: f64 = 45.0;

/// The outline of the conterminous US as `(latitude, longitude)` degrees, counter-clockwise from
/// the Cape Flattery coast. Approximate (see the module comment).
pub const CONUS_POLYGON: [(f64, f64); 52] = [
    (48.4, -124.7),
    (46.2, -124.0),
    (42.0, -124.4),
    (40.4, -124.4),
    (37.8, -122.5),
    (36.6, -121.9),
    (34.5, -120.5),
    (33.7, -118.4),
    (32.5, -117.1),
    (32.5, -114.8),
    (31.3, -111.1),
    (31.3, -108.2),
    (31.8, -106.5),
    (29.8, -104.5),
    (29.0, -103.1),
    (29.7, -101.4),
    (26.0, -97.2),
    (27.8, -97.1),
    (29.3, -94.7),
    (29.6, -93.8),
    (29.1, -90.2),
    (30.2, -88.1),
    (29.7, -85.3),
    (29.0, -83.0),
    (27.0, -82.4),
    (25.2, -81.1),
    (25.8, -80.1),
    (28.4, -80.5),
    (30.7, -81.4),
    (32.0, -80.8),
    (33.8, -78.5),
    (35.2, -75.5),
    (36.9, -76.0),
    (38.9, -74.9),
    (40.5, -74.0),
    (41.0, -72.0),
    (41.3, -70.0),
    (42.6, -70.6),
    (43.7, -69.8),
    (44.8, -66.95),
    (47.4, -69.2),
    (45.0, -71.5),
    (45.0, -74.7),
    (43.3, -79.0),
    (42.0, -83.0),
    (46.5, -84.4),
    (48.0, -89.5),
    (49.0, -95.2),
    (49.0, -104.0),
    (49.0, -114.0),
    (49.0, -123.0),
    (48.6, -123.4),
];

/// Busy airports that get a terminal radar when asked, as `(name, latitude, longitude)`.
/// GUESS: the choice and the positions.
pub const TERMINAL_SITES: [(&str, f64, f64); 12] = [
    ("ATL", 33.64, -84.43),
    ("ORD", 41.98, -87.90),
    ("DFW", 32.90, -97.04),
    ("DEN", 39.86, -104.67),
    ("LAX", 33.94, -118.41),
    ("JFK", 40.64, -73.78),
    ("SFO", 37.62, -122.38),
    ("SEA", 47.45, -122.31),
    ("LAS", 36.08, -115.15),
    ("MIA", 25.79, -80.29),
    ("BOS", 42.36, -71.01),
    ("PHX", 33.43, -112.01),
];

/// What a grid is made of. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridConfig {
    /// Distance between neighbouring grid sites, nautical miles.
    pub spacing_nm: f64,
    /// Seed of the registration biases.
    pub seed: u64,
    /// Also lay a terminal radar at each of [`TERMINAL_SITES`].
    pub terminals: bool,
    /// En-route rotation period, seconds.
    pub en_route_period_s: f64,
    /// En-route coverage range, nautical miles.
    pub en_route_coverage_nm: f64,
}

impl GridConfig {
    /// The default grid at `spacing_nm`: en route 12 s, 200 NM, no terminal sites.
    pub fn new(spacing_nm: f64, seed: u64) -> GridConfig {
        GridConfig {
            spacing_nm,
            seed,
            terminals: false,
            en_route_period_s: SCAN_EN_ROUTE_S,
            en_route_coverage_nm: EN_ROUTE_COVERAGE_NM,
        }
    }
}

/// One generated radar. Plain data (A1); A7.2: cold struct.
#[derive(Debug, Clone, PartialEq)]
pub struct GridSite {
    pub sac: u8,
    pub sic: u8,
    /// A terminal site's airport code, empty for a grid site.
    pub name: String,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub height_m: f64,
    pub period_s: f64,
    pub coverage_nm: f64,
    pub bias_range_m: f64,
    pub bias_az_deg: f64,
}

/// True if `(lat, lon)` is inside the simple polygon `poly` (even-odd rule on the plane of
/// longitude and latitude; the polygon is small enough, and far enough from the poles and the
/// antimeridian, for that to be the right test). A point on an edge may fall either way.
pub fn point_in_polygon(poly: &[(f64, f64)], lat: f64, lon: f64) -> bool {
    let mut inside = false;
    let mut j = poly.len().saturating_sub(1);
    for (i, &(yi, xi)) in poly.iter().enumerate() {
        let (yj, xj) = poly.get(j).copied().unwrap_or((yi, xi));
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// The lattice points of a hexagonal grid at `spacing_nm` inside the lattice box, as
/// `(latitude, longitude)`, in row order from the south, west to east.
pub fn hex_points(spacing_nm: f64) -> Vec<(f64, f64)> {
    let dy_deg = spacing_nm * (3.0_f64.sqrt() / 2.0) / 60.0;
    let mut out = Vec::new();
    let mut row = 0u32;
    loop {
        let lat = GRID_SOUTH_DEG + f64::from(row) * dy_deg;
        if lat > GRID_NORTH_DEG {
            break;
        }
        let dx_deg = spacing_nm / 60.0 / lat.to_radians().cos();
        let shift = if row % 2 == 1 { 0.5 * dx_deg } else { 0.0 };
        let mut col = 0u32;
        loop {
            let lon = GRID_WEST_DEG + shift + f64::from(col) * dx_deg;
            if lon > GRID_EAST_DEG {
                break;
            }
            out.push((lat, lon));
            col += 1;
        }
        row += 1;
    }
    out
}

/// The SAC and SIC of site number `index`: SAC 1 up, SIC 0 to 255 (so no site is 0/0).
fn source_of(index: usize) -> Result<(u8, u8), SimError> {
    let sac = u8::try_from(index / 256 + 1).map_err(|_| SimError::BadSite("grid site count"))?;
    Ok((sac, (index % 256) as u8))
}

/// A seeded value uniform in `[-bound, bound]`, from stream `(seed, index, which)`.
fn biased(seed: u64, index: usize, which: u64, bound: f64) -> f64 {
    let mut rng = Rng::from_stream(seed, index as u64, which);
    (2.0 * rng.unit() - 1.0) * bound
}

/// Lays the grid: every lattice point inside `poly`, then (if asked) the terminal sites, in that
/// order, numbered from zero. Refuses a spacing outside [`MIN_SPACING_NM`], [`MAX_SPACING_NM`],
/// a period or coverage that is not finite and positive, and more than [`MAX_GRID_SITES`] sites.
pub fn lay_grid(poly: &[(f64, f64)], cfg: &GridConfig) -> Result<Vec<GridSite>, SimError> {
    if !(cfg.spacing_nm.is_finite() && (MIN_SPACING_NM..=MAX_SPACING_NM).contains(&cfg.spacing_nm))
    {
        return Err(SimError::BadSite("grid spacing"));
    }
    if !(cfg.en_route_period_s.is_finite() && (0.1..=600.0).contains(&cfg.en_route_period_s)) {
        return Err(SimError::BadSite("grid period"));
    }
    if !(cfg.en_route_coverage_nm.is_finite()
        && cfg.en_route_coverage_nm > 0.0
        && cfg.en_route_coverage_nm <= 256.0)
    {
        return Err(SimError::BadSite("grid coverage"));
    }
    let mut sites = Vec::new();
    let mut place = |name: &str, lat: f64, lon: f64, period_s: f64, coverage_nm: f64| {
        let index = sites.len();
        if index >= MAX_GRID_SITES {
            return Err(SimError::BadSite("grid site count"));
        }
        let (sac, sic) = source_of(index)?;
        sites.push(GridSite {
            sac,
            sic,
            name: name.to_string(),
            lat_deg: lat,
            lon_deg: lon,
            height_m: SITE_HEIGHT_M,
            period_s,
            coverage_nm,
            bias_range_m: biased(cfg.seed, index, 0, MAX_BIAS_RANGE_M),
            bias_az_deg: biased(cfg.seed, index, 1, MAX_BIAS_AZ_DEG),
        });
        Ok(())
    };
    for (lat, lon) in hex_points(cfg.spacing_nm) {
        if point_in_polygon(poly, lat, lon) {
            place(
                "",
                lat,
                lon,
                cfg.en_route_period_s,
                cfg.en_route_coverage_nm,
            )?;
        }
    }
    if cfg.terminals {
        for &(name, lat, lon) in &TERMINAL_SITES {
            place(name, lat, lon, SCAN_TERMINAL_S, TERMINAL_COVERAGE_NM)?;
        }
    }
    Ok(sites)
}

/// True if `site` sees a target at `(lat, lon)` at height `h_m`: inside its coverage range,
/// above its radio horizon (effective earth radius `k`) and outside its cone of silence of
/// `cone_deg` elevation, the tests the simulation makes.
pub fn sees(site: &GridSite, lat: f64, lon: f64, h_m: f64, k: f64, cone_deg: f64) -> bool {
    let theta = central_angle(site.lat_deg, site.lon_deg, lat, lon);
    // Slant range on the sphere between the two points.
    let (r1, r2) = (
        crate::geom::EARTH_MEAN_RADIUS_M + site.height_m,
        crate::geom::EARTH_MEAN_RADIUS_M + h_m,
    );
    let slant = (r1 * r1 + r2 * r2 - 2.0 * r1 * r2 * theta.cos())
        .max(0.0)
        .sqrt();
    slant <= site.coverage_nm * NM_M
        && line_of_sight(site.height_m, h_m, theta, k)
        && elevation_deg(site.height_m, h_m, theta, k) <= cone_deg
}

/// How many of `sites` see a target at `(lat, lon)` and `alt_ft`.
pub fn coverage_count(sites: &[GridSite], lat: f64, lon: f64, alt_ft: f64, k: f64) -> usize {
    let h = alt_ft * FT_M;
    sites
        .iter()
        .filter(|s| sees(s, lat, lon, h, k, CONE_ELEV_DEG))
        .count()
}

/// The sites as a tab-separated table, one line per site after a header: SAC, SIC, name,
/// latitude, longitude, height, period, coverage, range bias, azimuth bias.
pub fn sites_tsv(sites: &[GridSite]) -> String {
    let mut s = String::from(
        "sac\tsic\tname\tlat_deg\tlon_deg\theight_m\tperiod_s\tcoverage_nm\tbias_range_m\tbias_az_deg\n",
    );
    for x in sites {
        s.push_str(&format!(
            "{}\t{}\t{}\t{:.5}\t{:.5}\t{:.1}\t{}\t{}\t{:.3}\t{:.5}\n",
            x.sac,
            x.sic,
            x.name,
            x.lat_deg,
            x.lon_deg,
            x.height_m,
            x.period_s,
            x.coverage_nm,
            x.bias_range_m,
            x.bias_az_deg
        ));
    }
    s
}
