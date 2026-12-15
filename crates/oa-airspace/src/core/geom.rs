//! Geometry the selection and the report need, on top of `oa-geo`. **Core** (B1, B7): pure functions
//! of coordinates.
//!
//! * [`Area`]: the selection area, the union of the ARTCC's HIGH and LOW polygons and a buffer
//!   around their edges (OA-ASP-002). A point is in the area when it is inside either polygon
//!   or its geodesic distance to the nearest polygon edge is at most the buffer.
//! * The nearest-edge distance is found in two steps so the build stays fast: a spherical
//!   estimate per edge (cross-track on a sphere of the mean radius, off by at most about 0.4 %
//!   from the ellipsoid, plus the bow of the great circle away from the geodesic, up to 80 m on
//!   a 600 NM edge) decides every point outside the grey band around the buffer (1 % of it, or
//!   the scale error plus the bow bound of the edge when that is larger); only the rest are
//!   measured exactly (geodesic inverse and direct problems along the edge).
//! * [`edge_separations`]: per boundary, the largest geodesic-versus-rhumb separation over its
//!   edges (OA-ASP-005).
//! * Sampling helpers turn boundary descriptions (vertices, arcs, circles) into dense point
//!   lists used only for the "does it touch the area" tests; the model keeps the exact
//!   description. A volume touches the area when a point of its outline is in the area (inside
//!   a polygon or within the buffer of an edge), when an outline edge crosses an edge of the
//!   area, when a vertex of the area is within the buffer of an outline edge, or when a vertex
//!   of the area is inside the outline (OA-ASP-065). The outline is dense enough that each
//!   chord lies within [`ARC_CHORD_M`] of the curve it stands for.
//!
//! Coordinates enter as the model's 1e-7 degree integers, so selection is a function of the
//! values the snapshot stores. Trigonometry and rounding come from `oa_math` and `oa_ieee`, not
//! the platform library, so the same snapshot selects the same volumes on every machine (B6).

use oa_geo::{wgs84, Ellipsoid, GeoError, LatLon, Polygon};

/// Degrees per model unit.
pub const DEG_PER_E7: f64 = 1e-7;
/// Mean earth radius used by the spherical estimate, metres.
const R_MEAN_M: f64 = 6_371_008.8;
/// Smallest relative margin around the buffer inside which the exact distance decides (see
/// [`grey_m`] for the wider band of a long edge).
const GREY: f64 = 0.01;
/// Largest relative error of the spherical estimate from the scale difference between the
/// sphere and the ellipsoid (0.42 % at 24 degrees north), rounded up.
const SCALE_ERR: f64 = 0.005;
/// WGS 84 flattening, for the bow bound of [`bow_bound_m`].
const FLATTENING: f64 = 1.0 / 298.257_223_563;
/// Spacing of the points sampled along a long edge for intersection tests, metres.
pub const SAMPLE_STEP_M: f64 = 20_000.0;
/// Spacing of the points of a densified geodesic, rhumb or parallel edge, metres. Each point
/// is on the edge, and the great-circle chord between neighbours leaves the geodesic by far
/// less than a millimetre (the chord of a parallel by under a metre at 80 degrees).
pub const DENSE_STEP_M: f64 = 5_000.0;
/// Largest distance between a densified arc and the arc itself, metres.
pub const ARC_CHORD_M: f64 = 0.2;
/// Spacing along a parallel of latitude, where the chord leaves the parallel by about
/// `step^2 * tan(latitude) / (8 * R)`, metres.
const PARALLEL_STEP_M: f64 = 1_000.0;
/// Most points of one densified arc.
const MAX_ARC_POINTS: usize = 20_000;
/// Most sample points one boundary may produce (OA-ASP-074); a boundary that would need more is
/// refused before any point is made.
pub const MAX_BOUNDARY_SAMPLES: usize = 1 << 20;
/// Maximum rings accepted by the public Vec-based area constructor.
pub const MAX_AREA_RINGS: usize = 32;
/// Maximum aggregate input edges accepted by the public Vec-based area constructor. This matches
/// the existing per-ring Polygon vertex ceiling, while permitting a single maximum-size ring.
pub const MAX_AREA_EDGES: usize = 100_000;
/// Most edge tests one [`samples_touch_area`] call may make (samples times the area's edges,
/// dense edges and vertices); a call that would pass it is refused before any test is made.
pub const MAX_TOUCH_WORK: u64 = 1 << 34;
/// How far an arc's coded radius may differ from the distance between its centre and either
/// end before the build reports the volume, metres. The radius is coded in tenths of a
/// nautical mile (ARINC 424 cols 71-74), so rounding alone moves it by up to 0.05 NM
/// (92.6 m); one more metre covers the whole-metre storage and the 1e-7 degree positions.
pub const ARC_RADIUS_TOLERANCE_M: f64 = 92.6 + 1.0;

/// Degrees from a model unit value.
pub fn e7_to_deg(v: i32) -> f64 {
    f64::from(v) * DEG_PER_E7
}

/// Model units from degrees, rounded to nearest; `None` outside the `i32` range or non-finite.
pub fn deg_to_e7(d: f64) -> Option<i32> {
    let v = oa_ieee::round(d * 1e7);
    if v.is_finite() && v >= f64::from(i32::MIN) && v <= f64::from(i32::MAX) {
        Some(v as i32)
    } else {
        None
    }
}

/// A validated coordinate from model units.
pub fn latlon_e7(lat: i32, lon: i32) -> Result<LatLon, GeoError> {
    LatLon::new(e7_to_deg(lat), e7_to_deg(lon))
}

type V3 = [f64; 3];

fn unit(p: LatLon) -> V3 {
    let (la, lo) = (p.lat().to_radians(), p.lon().to_radians());
    let (sla, cla) = oa_math::sin_cos(la);
    let (slo, clo) = oa_math::sin_cos(lo);
    [cla * clo, cla * slo, sla]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: V3) -> f64 {
    oa_ieee::sqrt(dot(a, a))
}

/// Angle between two unit vectors, radians.
fn angle(a: V3, b: V3) -> f64 {
    oa_math::atan2(norm(cross(a, b)), dot(a, b))
}

/// One polygon edge with what the spherical estimate needs.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived
struct Edge {
    a: LatLon,
    b: LatLon,
    a3: V3,
    b3: V3,
    /// Unit normal of the great-circle plane through the edge; zero for a degenerate edge.
    n3: V3,
    /// Unit vector to the middle of the edge, and half its angular length, radians.
    c3: V3,
    half: f64,
    /// Bound on how far the great circle through the end points lies from the geodesic, metres.
    bow_m: f64,
}

fn edge_of(a: LatLon, b: LatLon) -> Edge {
    let (a3, b3) = (unit(a), unit(b));
    let c = cross(a3, b3);
    let n = norm(c);
    let n3 = if n > 1e-12 {
        [c[0] / n, c[1] / n, c[2] / n]
    } else {
        [0.0; 3]
    };
    let m = [a3[0] + b3[0], a3[1] + b3[1], a3[2] + b3[2]];
    let mn = norm(m);
    let c3 = if mn > 1e-9 {
        [m[0] / mn, m[1] / mn, m[2] / mn]
    } else {
        a3
    };
    Edge {
        a,
        b,
        a3,
        b3,
        n3,
        c3,
        half: angle(a3, b3) / 2.0,
        bow_m: bow_bound_m(angle(a3, b3) * R_MEAN_M),
    }
}

/// Bound on the offset between the great circle through two geodetic coordinates and the
/// geodesic between them, for an edge of `len_m` metres: 1.25 times `f * L^2 / (8 R)`, the
/// measured worst case (80 m at 600 NM) being 0.99 times that term.
fn bow_bound_m(len_m: f64) -> f64 {
    1.25 * FLATTENING * len_m * len_m / (8.0 * R_MEAN_M)
}

/// Half-width of the band around the buffer inside which the spherical estimate for `e` does
/// not decide: the larger of [`GREY`] of the buffer and the scale error plus the bow bound.
fn grey_m(e: &Edge, buffer_m: f64) -> f64 {
    oa_math::max_f64(GREY * buffer_m, SCALE_ERR * buffer_m + e.bow_m)
}

/// Spherical estimate of the distance from `p` to the edge, metres.
fn approx_edge_m(e: &Edge, p: V3) -> f64 {
    let mut best = oa_math::min_f64(angle(p, e.a3), angle(p, e.b3));
    if norm(e.n3) > 0.5 {
        let s = dot(e.n3, p);
        // Foot of the perpendicular on the great circle, then check it lies between a and b.
        let q = [p[0] - s * e.n3[0], p[1] - s * e.n3[1], p[2] - s * e.n3[2]];
        if norm(q) > 1e-12 && dot(cross(e.a3, q), e.n3) >= 0.0 && dot(cross(q, e.b3), e.n3) >= 0.0 {
            best = oa_math::min_f64(best, oa_math::asin(oa_math::min_f64(s.abs(), 1.0)));
        }
    }
    best * R_MEAN_M
}

/// Exact geodesic distance from `p` to the geodesic segment `a`-`b`, metres: a scan along the
/// segment brackets the nearest point, golden-section search refines it.
pub fn exact_edge_m(ell: &Ellipsoid, a: LatLon, b: LatLon, p: LatLon) -> Result<f64, GeoError> {
    const SCAN: usize = 16;
    const GOLDEN: f64 = 0.618_033_988_749_894_9;
    let ab = ell.inverse(a, b)?;
    let len = ab.distance_m;
    if len < 1e-6 {
        return Ok(ell.inverse(a, p)?.distance_m);
    }
    let f = |s: f64| -> Result<f64, GeoError> {
        let q = ell
            .direct(a, ab.azimuth1_deg, oa_math::clamp_f64(s, 0.0, len))?
            .position;
        Ok(ell.inverse(q, p)?.distance_m)
    };
    let mut best = (0usize, f64::INFINITY);
    for i in 0..=SCAN {
        let d = f(len * i as f64 / SCAN as f64)?;
        if d < best.1 {
            best = (i, d);
        }
    }
    let step = len / SCAN as f64;
    let mut lo = oa_math::max_f64(best.0 as f64 - 1.0, 0.0) * step;
    let mut hi = oa_math::min_f64(best.0 as f64 + 1.0, SCAN as f64) * step;
    let mut x1 = hi - GOLDEN * (hi - lo);
    let mut x2 = lo + GOLDEN * (hi - lo);
    let (mut f1, mut f2) = (f(x1)?, f(x2)?);
    let mut top = oa_math::min_f64(oa_math::min_f64(best.1, f1), f2);
    for _ in 0..40 {
        if f1 < f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - GOLDEN * (hi - lo);
            f1 = f(x1)?;
            top = oa_math::min_f64(top, f1);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + GOLDEN * (hi - lo);
            f2 = f(x2)?;
            top = oa_math::min_f64(top, f2);
        }
    }
    Ok(top)
}

/// Bounding box in degrees; used only to skip points that cannot be in the area.
///
/// The latitude range includes the poleward bulge of every geodesic edge (OA-ASP-008). The
/// longitude range is unwrapped: `max_lon - min_lon` is the true width, and either end may lie
/// outside [-180, 180] when the area crosses the antimeridian. Always test longitudes with
/// [`lon_overlaps`], which compares modulo 360 degrees.
// A7.2: cold struct, size guard waived (one per build).
#[derive(Clone, Copy, Debug)]
pub struct Bbox {
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
}

/// Wraps a longitude difference into [-180, 180).
fn wrap180(d: f64) -> f64 {
    d - 360.0 * oa_ieee::floor((d + 180.0) / 360.0)
}

/// True when the longitude intervals [`a_lo`, `a_hi`] and [`b_lo`, `b_hi`] share a point
/// modulo 360 degrees. Each interval is unwrapped (its ends may lie outside [-180, 180]) and
/// at most 360 degrees wide, so shifts of up to two turns cover every case.
pub fn lon_overlaps(a_lo: f64, a_hi: f64, b_lo: f64, b_hi: f64) -> bool {
    [-720.0, -360.0, 0.0, 360.0, 720.0]
        .iter()
        .any(|k| a_lo <= b_hi + k && a_hi >= b_lo + k)
}

/// The longitude range of a sequence of longitudes, unwrapped around the first one: each value
/// is placed within 180 degrees of `reference`, so the range covers every value modulo 360.
fn lon_range(reference: f64, lons: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    let mut range: Option<(f64, f64)> = None;
    for l in lons {
        let u = reference + wrap180(l - reference);
        range = Some(match range {
            Some((lo, hi)) => (oa_math::min_f64(lo, u), oa_math::max_f64(hi, u)),
            None => (u, u),
        });
    }
    range
}

/// Latitude of the geodesic's northern or southern vertex between `a` and `b`, when it lies
/// inside the edge (the forward azimuth changes from north-going to south-going or the other
/// way), else `None`. Clairaut's relation on the ellipsoid: `cos(beta) sin(azimuth)` is constant
/// along the geodesic, where `beta` is the reduced latitude, so the vertex is where
/// `cos(beta_max) = |cos(beta_a) sin(azimuth_a)|`. Returns the signed latitude of the vertex
/// (positive for a northern one).
fn edge_vertex_lat(ell: &Ellipsoid, a: LatLon, b: LatLon) -> Result<Option<f64>, GeoError> {
    let inv = ell.inverse(a, b)?;
    let (c1, c2) = (
        oa_math::cos(inv.azimuth1_deg.to_radians()),
        oa_math::cos(inv.azimuth2_deg.to_radians()),
    );
    if c1 * c2 >= 0.0 {
        return Ok(None);
    }
    let f1 = 1.0 - ell.flattening();
    let beta_a = oa_math::atan(f1 * oa_math::tan(a.lat().to_radians()));
    let k = oa_math::min_f64(
        (oa_math::cos(beta_a) * oa_math::sin(inv.azimuth1_deg.to_radians())).abs(),
        1.0,
    );
    let beta_max = oa_math::acos(k);
    let lat = oa_math::atan(oa_math::tan(beta_max) / f1).to_degrees();
    Ok(Some(if c1 > 0.0 { lat } else { -lat }))
}

/// Bounding box of one ring of geodesic edges, for skipping points that cannot be inside it:
/// the latitude range includes the poleward bulge of every edge, the longitude range is
/// unwrapped as in [`Bbox`] (test with [`lon_overlaps`]), and both are padded by a millionth
/// of a degree. `None` when a box is not a safe filter: the ring is wider than 120 degrees of
/// longitude, reaches past 80 degrees of latitude, or an edge cannot be solved.
pub fn ring_bbox(ell: &Ellipsoid, ring: &[LatLon]) -> Option<Bbox> {
    const PAD: f64 = 1e-6;
    let first = ring.first()?;
    let (lo, hi) = lon_range(first.lon(), ring.iter().map(|v| v.lon()))?;
    let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
    for (i, a) in ring.iter().enumerate() {
        let b = ring.get((i + 1) % ring.len()).copied().unwrap_or(*a);
        min_lat = oa_math::min_f64(min_lat, a.lat());
        max_lat = oa_math::max_f64(max_lat, a.lat());
        if let Some(v) = edge_vertex_lat(ell, *a, b).ok()? {
            min_lat = oa_math::min_f64(min_lat, v);
            max_lat = oa_math::max_f64(max_lat, v);
        }
    }
    if hi - lo > 120.0 || oa_math::max_f64(min_lat.abs(), max_lat.abs()) > 80.0 {
        return None;
    }
    Some(Bbox {
        min_lat: min_lat - PAD,
        max_lat: max_lat + PAD,
        min_lon: lo - PAD,
        max_lon: hi + PAD,
    })
}

/// The selection area: polygons, the buffer, and prepared edges.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived
pub struct Area {
    pub ell: Ellipsoid,
    polys: Vec<Polygon>,
    /// The rings the polygons were built from (their vertices, for containment tests).
    pub rings: Vec<Vec<LatLon>>,
    edges: Vec<Edge>,
    /// The same rings as dense chords (see [`DENSE_STEP_M`]), for the crossing tests.
    dense: Vec<Edge>,
    /// The longest half-length among `dense`, radians.
    dense_half: f64,
    pub buffer_m: f64,
    /// Bounding box of the area including the buffer; `None` when the rings are too wide for a
    /// box to be a safe filter (more than 120 degrees of longitude, or near a pole).
    pub bbox: Option<Bbox>,
}

/// Number of polygon boundary edges retained by this area. Callers that need a strict work bound
/// can reject oversized geometry before invoking point containment.
pub fn area_edge_count(area: &Area) -> usize {
    area.edges.len()
}

/// Builds an area from rings of vertices. There may be at most [`MAX_AREA_RINGS`] rings and
/// [`MAX_AREA_EDGES`] aggregate input vertices, and all rings together may produce at most
/// [`MAX_BOUNDARY_SAMPLES`] dense points. The count limits are checked before geometry
/// allocations; dense sampling uses one shared budget across the rings. Each ring must also be a
/// valid geodesic polygon for `oa-geo`; the error says which limit it broke.
pub fn build_area(rings: Vec<Vec<LatLon>>, buffer_m: f64) -> Result<Area, GeoError> {
    let edge_count = preflight_area_counts(rings.iter().map(Vec::len))?;
    let ell = wgs84();
    let mut polys = Vec::with_capacity(rings.len());
    let mut edges = Vec::with_capacity(edge_count);
    let (mut min_lat, mut max_lat) = (f64::INFINITY, f64::NEG_INFINITY);
    let reference = rings.iter().flatten().next().map_or(0.0, |v| v.lon());
    let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
    for ring in &rings {
        polys.push(Polygon::new(&ell, ring)?);
        if let Some((lo, hi)) = lon_range(reference, ring.iter().map(|v| v.lon())) {
            min_lon = oa_math::min_f64(min_lon, lo);
            max_lon = oa_math::max_f64(max_lon, hi);
        }
        for (i, a) in ring.iter().enumerate() {
            let b = ring.get((i + 1) % ring.len()).copied().unwrap_or(*a);
            edges.push(edge_of(*a, b));
            min_lat = oa_math::min_f64(min_lat, a.lat());
            max_lat = oa_math::max_f64(max_lat, a.lat());
            // A geodesic bulges poleward between its ends (OA-ASP-008).
            if let Some(v) = edge_vertex_lat(&ell, *a, b)? {
                min_lat = oa_math::min_f64(min_lat, v);
                max_lat = oa_math::max_f64(max_lat, v);
            }
        }
    }
    let mut dense = Vec::new();
    let mut dense_remaining = MAX_BOUNDARY_SAMPLES;
    for ring in &rings {
        let pts = dense_ring_samples_within(&ell, ring, &mut dense_remaining)?;
        dense.extend(closed_edges(&pts));
    }
    let dense_half = dense
        .iter()
        .fold(0.0_f64, |m, e| oa_math::max_f64(m, e.half));
    let dlat = buffer_m / 110_000.0 + 0.01;
    let worst_lat = oa_math::min_f64(oa_math::max_f64(min_lat.abs(), max_lat.abs()) + dlat, 89.0);
    let dlon = buffer_m
        / (111_000.0 * oa_math::max_f64(oa_math::cos(worst_lat.to_radians()), 0.05))
        + 0.01;
    let bbox = if edges.is_empty() || max_lon - min_lon > 120.0 || worst_lat > 80.0 {
        None
    } else {
        Some(Bbox {
            min_lat: min_lat - dlat,
            max_lat: max_lat + dlat,
            min_lon: min_lon - dlon,
            max_lon: max_lon + dlon,
        })
    };
    Ok(Area {
        ell,
        polys,
        rings,
        edges,
        dense,
        dense_half,
        buffer_m,
        bbox,
    })
}

/// Validate the aggregate input shape without allocating geometry storage.
fn preflight_area_counts(ring_lengths: impl IntoIterator<Item = usize>) -> Result<usize, GeoError> {
    let mut ring_count = 0usize;
    let mut edge_count = 0usize;
    for ring_length in ring_lengths {
        ring_count = ring_count
            .checked_add(1)
            .ok_or(GeoError::BadParameter("area ring count overflow"))?;
        if ring_count > MAX_AREA_RINGS {
            return Err(GeoError::BadParameter("too many area rings"));
        }
        edge_count = edge_count
            .checked_add(ring_length)
            .ok_or(GeoError::BadParameter("area edge count overflow"))?;
        if edge_count > MAX_AREA_EDGES {
            return Err(GeoError::BadParameter("too many area edges"));
        }
    }
    Ok(edge_count)
}

/// Build a bounded geometry from the model's E7 coordinate representation. This cold adapter
/// rejects over-capacity requests before allocating or converting any vertices.
pub fn build_area_e7(rings_e7: &[&[(i32, i32)]], buffer_m: f64) -> Result<Area, GeoError> {
    const MAX_RINGS: usize = 32;
    const MAX_EDGES: usize = 4_096;
    if rings_e7.len() > MAX_RINGS {
        return Err(GeoError::BadParameter("too many area rings"));
    }
    let mut total = 0usize;
    for ring in rings_e7 {
        if ring.len() < 3 {
            return Err(GeoError::BadParameter(
                "area ring has fewer than three vertices",
            ));
        }
        total = total
            .checked_add(ring.len())
            .ok_or(GeoError::BadParameter("area vertex count overflow"))?;
        if total > MAX_EDGES {
            return Err(GeoError::BadParameter("too many area edges"));
        }
    }
    let mut rings = Vec::with_capacity(rings_e7.len());
    for ring in rings_e7 {
        let mut converted = Vec::with_capacity(ring.len());
        for (lat_e7, lon_e7) in ring.iter().copied() {
            converted.push(LatLon::new(
                f64::from(lat_e7) * DEG_PER_E7,
                f64::from(lon_e7) * DEG_PER_E7,
            )?);
        }
        rings.push(converted);
    }
    build_area(rings, buffer_m)
}

fn in_bbox(area: &Area, p: LatLon) -> bool {
    match area.bbox {
        Some(b) => {
            p.lat() >= b.min_lat
                && p.lat() <= b.max_lat
                && lon_overlaps(p.lon(), p.lon(), b.min_lon, b.max_lon)
        }
        None => true,
    }
}

/// True when `p` is inside any of the area's polygons (no buffer).
pub fn area_inside(area: &Area, p: LatLon) -> bool {
    in_bbox(area, p) && area.polys.iter().any(|poly| poly.contains(p))
}

/// E7-coordinate facade for bounded callers that already enforce a vertex/edge budget.
pub fn area_inside_e7(area: &Area, lat_e7: i32, lon_e7: i32) -> Result<bool, GeoError> {
    let lat = f64::from(lat_e7) * DEG_PER_E7;
    let lon = f64::from(lon_e7) * DEG_PER_E7;
    let point = LatLon::new(lat, lon)?;
    Ok(area_inside(area, point))
}

/// Great-circle interpolation between two shared-trajectory knots. `fraction` is inclusive
/// `[0, 1]`; outputs use the airspace model's E7 quantization with specified IEEE rounding.
pub fn interpolate_e7(
    a_lat_e7: i32,
    a_lon_e7: i32,
    b_lat_e7: i32,
    b_lon_e7: i32,
    fraction: f64,
) -> Result<(i32, i32), GeoError> {
    if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
        return Err(GeoError::BadParameter("interpolation fraction"));
    }
    let a = LatLon::new(
        f64::from(a_lat_e7) * DEG_PER_E7,
        f64::from(a_lon_e7) * DEG_PER_E7,
    )?;
    let b = LatLon::new(
        f64::from(b_lat_e7) * DEG_PER_E7,
        f64::from(b_lon_e7) * DEG_PER_E7,
    )?;
    let ell = wgs84();
    let inverse = ell.inverse(a, b)?;
    let position = ell
        .direct(a, inverse.azimuth1_deg, inverse.distance_m * fraction)?
        .position;
    let lat = oa_ieee::round(position.lat() / DEG_PER_E7);
    let lon = oa_ieee::round(position.lon() / DEG_PER_E7);
    if !lat.is_finite()
        || !lon.is_finite()
        || lat < f64::from(i32::MIN)
        || lat > f64::from(i32::MAX)
        || lon < f64::from(i32::MIN)
        || lon > f64::from(i32::MAX)
    {
        return Err(GeoError::BadParameter("interpolated E7 overflow"));
    }
    Ok((lat as i32, lon as i32))
}

/// Exact ellipsoidal distance between two E7 positions.
pub fn distance_e7(
    a_lat_e7: i32,
    a_lon_e7: i32,
    b_lat_e7: i32,
    b_lon_e7: i32,
) -> Result<f64, GeoError> {
    let a = LatLon::new(
        f64::from(a_lat_e7) * DEG_PER_E7,
        f64::from(a_lon_e7) * DEG_PER_E7,
    )?;
    let b = LatLon::new(
        f64::from(b_lat_e7) * DEG_PER_E7,
        f64::from(b_lon_e7) * DEG_PER_E7,
    )?;
    Ok(wgs84().inverse(a, b)?.distance_m)
}

/// Exact distance from an E7 position to the nearest area boundary edge.
pub fn area_edge_distance_e7(area: &Area, lat_e7: i32, lon_e7: i32) -> Result<f64, GeoError> {
    let point = LatLon::new(
        f64::from(lat_e7) * DEG_PER_E7,
        f64::from(lon_e7) * DEG_PER_E7,
    )?;
    area_edge_distance_m(area, point)
}

/// Geodesic distance from `p` to the nearest edge of any polygon, metres (exact).
pub fn area_edge_distance_m(area: &Area, p: LatLon) -> Result<f64, GeoError> {
    area_edge_distance_counted_m(area, p, &mut 0)
}

/// [`area_edge_distance_m`], and `solved` counts the edges whose exact distance was found, which
/// the distance alone cannot say of how much the pruning left out.
fn area_edge_distance_counted_m(
    area: &Area,
    p: LatLon,
    solved: &mut usize,
) -> Result<f64, GeoError> {
    // The exact distance of one edge is a scan and a search of tens of geodesic solutions, so it
    // is found only for the edges whose cheap estimate leaves them able to be the nearest. The
    // estimate is within `SCALE_ERR` of the exact distance and the edge's bow bound, so an edge
    // whose least possible distance is over the greatest the nearest one can be is not the
    // nearest. The distance returned is the same one the full scan returns.
    let p3 = unit(p);
    let mut nearest_at_most = f64::INFINITY;
    for e in &area.edges {
        let estimate = approx_edge_m(e, p3);
        nearest_at_most =
            oa_math::min_f64(nearest_at_most, (estimate + e.bow_m) / (1.0 - SCALE_ERR));
    }
    let mut best = f64::INFINITY;
    for e in &area.edges {
        let at_least = (approx_edge_m(e, p3) - e.bow_m) / (1.0 + SCALE_ERR);
        if at_least <= nearest_at_most {
            *solved = solved.saturating_add(1);
            best = oa_math::min_f64(best, exact_edge_m(&area.ell, e.a, e.b, p)?);
        }
    }
    Ok(best)
}

/// Whether the geodesic distance from an E7 position to the nearest area boundary edge is over
/// `limit_m`: the answer of `area_edge_distance_e7(..)? > limit_m`, found without the exact
/// distance when the spherical estimates decide it. `known` holds the exact distance of this
/// position once it has been found, so a position asked about twice is solved at most once. The
/// estimate of each edge is within `SCALE_ERR` of the exact distance and the edge's bow bound
/// (the bounds of [`area_edge_distance_counted_m`]), so the nearest edge is at least the least
/// over the edges of `(estimate - bow) / (1 + SCALE_ERR)` away, and at most the least of
/// `(estimate + bow) / (1 - SCALE_ERR)`; a limit outside both is decided, and only a limit
/// between them needs the exact distance. An edge the bounds leave out is never solved, here or
/// in the exact distance.
pub fn area_edge_distance_over_e7(
    area: &Area,
    lat_e7: i32,
    lon_e7: i32,
    limit_m: f64,
    known: &mut Option<f64>,
) -> Result<bool, GeoError> {
    if let Some(distance) = *known {
        return Ok(distance > limit_m);
    }
    let point = LatLon::new(
        f64::from(lat_e7) * DEG_PER_E7,
        f64::from(lon_e7) * DEG_PER_E7,
    )?;
    let p3 = unit(point);
    let mut nearest_at_most = f64::INFINITY;
    let mut nearest_at_least = f64::INFINITY;
    for e in &area.edges {
        let estimate = approx_edge_m(e, p3);
        nearest_at_most =
            oa_math::min_f64(nearest_at_most, (estimate + e.bow_m) / (1.0 - SCALE_ERR));
        nearest_at_least =
            oa_math::min_f64(nearest_at_least, (estimate - e.bow_m) / (1.0 + SCALE_ERR));
    }
    if nearest_at_least > limit_m {
        return Ok(true);
    }
    if nearest_at_most <= limit_m {
        return Ok(false);
    }
    let distance = area_edge_distance_m(area, point)?;
    *known = Some(distance);
    Ok(distance > limit_m)
}

/// [`area_edge_distance_m`] with the exact distance found for every edge, for a test to compare.
#[cfg(test)]
fn area_edge_distance_unpruned_m(area: &Area, p: LatLon) -> Result<f64, GeoError> {
    let mut best = f64::INFINITY;
    for e in &area.edges {
        best = oa_math::min_f64(best, exact_edge_m(&area.ell, e.a, e.b, p)?);
    }
    Ok(best)
}

/// True when `p` is inside a polygon or within the buffer of an edge. The estimate and exact
/// refinement passes scan the prepared edges without allocating query-sized temporary storage.
pub fn area_contains(area: &Area, p: LatLon) -> Result<bool, GeoError> {
    if !in_bbox(area, p) {
        return Ok(false);
    }
    if area.polys.iter().any(|poly| poly.contains(p)) {
        return Ok(true);
    }
    let p3 = unit(p);
    let mut undecided = false;
    for e in &area.edges {
        let estimate = approx_edge_m(e, p3);
        let grey = grey_m(e, area.buffer_m);
        if estimate < area.buffer_m - grey {
            return Ok(true);
        }
        undecided |= estimate <= area.buffer_m + grey;
    }
    if !undecided {
        return Ok(false);
    }
    // Within the grey band: measure the edges that could be that close exactly.
    for e in &area.edges {
        let estimate = approx_edge_m(e, p3);
        if estimate <= area.buffer_m + 2.0 * grey_m(e, area.buffer_m)
            && exact_edge_m(&area.ell, e.a, e.b, p)? <= area.buffer_m
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Points along the geodesic from `a` to `b`, from `a` up to but not including `b`, at most
/// `step_m` apart.
pub fn edge_samples(
    ell: &Ellipsoid,
    a: LatLon,
    b: LatLon,
    step_m: f64,
) -> Result<Vec<LatLon>, GeoError> {
    let mut remaining = MAX_BOUNDARY_SAMPLES;
    edge_samples_within(ell, a, b, step_m, &mut remaining)
}

/// The error of a boundary that needs more than [`MAX_BOUNDARY_SAMPLES`] points.
fn over_sample_budget() -> GeoError {
    GeoError::BadParameter("boundary sample count exceeds the work budget")
}

/// Takes `n` points from `remaining`, or refuses.
fn take_samples(remaining: &mut usize, n: usize) -> Result<(), GeoError> {
    *remaining = remaining.checked_sub(n).ok_or_else(over_sample_budget)?;
    Ok(())
}

/// [`edge_samples`], drawing its point count from `remaining` before making any point.
fn edge_samples_within(
    ell: &Ellipsoid,
    a: LatLon,
    b: LatLon,
    step_m: f64,
    remaining: &mut usize,
) -> Result<Vec<LatLon>, GeoError> {
    let inv = ell.inverse(a, b)?;
    let n = (oa_ieee::ceil(inv.distance_m / step_m) as usize).clamp(1, 10_000);
    take_samples(remaining, n)?;
    let mut out = Vec::with_capacity(n);
    out.push(a);
    for i in 1..n {
        out.push(
            ell.direct(a, inv.azimuth1_deg, inv.distance_m * i as f64 / n as f64)?
                .position,
        );
    }
    Ok(out)
}

/// Samples of a ring joined by geodesics (closing edge included).
pub fn ring_samples(ell: &Ellipsoid, ring: &[LatLon]) -> Result<Vec<LatLon>, GeoError> {
    ring_samples_at(ell, ring, SAMPLE_STEP_M)
}

/// The points of a ring's geodesic edges `step_m` apart, within the sample budget.
fn ring_samples_at(ell: &Ellipsoid, ring: &[LatLon], step_m: f64) -> Result<Vec<LatLon>, GeoError> {
    let mut remaining = MAX_BOUNDARY_SAMPLES;
    ring_samples_within(ell, ring, step_m, &mut remaining)
}

/// Samples a ring while consuming a caller-shared bound.
fn ring_samples_within(
    ell: &Ellipsoid,
    ring: &[LatLon],
    step_m: f64,
    remaining: &mut usize,
) -> Result<Vec<LatLon>, GeoError> {
    let mut out = Vec::new();
    for (i, a) in ring.iter().enumerate() {
        let b = ring.get((i + 1) % ring.len()).copied().unwrap_or(*a);
        out.extend(edge_samples_within(ell, *a, b, step_m, remaining)?);
    }
    Ok(out)
}

/// Samples of a ring joined by geodesics, dense enough for exact edge tests (closing edge
/// included): the points are [`DENSE_STEP_M`] apart.
pub fn dense_ring_samples(ell: &Ellipsoid, ring: &[LatLon]) -> Result<Vec<LatLon>, GeoError> {
    ring_samples_at(ell, ring, DENSE_STEP_M)
}

fn dense_ring_samples_within(
    ell: &Ellipsoid,
    ring: &[LatLon],
    remaining: &mut usize,
) -> Result<Vec<LatLon>, GeoError> {
    ring_samples_within(ell, ring, DENSE_STEP_M, remaining)
}

/// Points along the rhumb line from `a` to `b`, from `a` up to but not including `b`, at most
/// `step_m` apart.
fn rhumb_samples(
    ell: &Ellipsoid,
    a: LatLon,
    b: LatLon,
    step_m: f64,
    remaining: &mut usize,
) -> Result<Vec<LatLon>, GeoError> {
    let inv = ell.rhumb_inverse(a, b)?;
    let n = (oa_ieee::ceil(inv.distance_m / step_m) as usize).clamp(1, 10_000);
    take_samples(remaining, n)?;
    let mut out = Vec::with_capacity(n);
    out.push(a);
    for i in 1..n {
        out.push(ell.rhumb_point_at_fraction(a, b, i as f64 / n as f64)?);
    }
    Ok(out)
}

/// A boundary record as the sampler needs it: the via code, the point (none for a circle), the
/// arc or circle centre and radius in metres.
#[derive(Clone, Copy, Debug)]
// A7.2: cold struct, size guard waived
pub struct SegIn {
    pub via: u8,
    pub pos: Option<LatLon>,
    pub centre: Option<LatLon>,
    pub radius_m: f64,
}

/// Points of an arc of the circle of radius `radius_m` around `centre`, from bearing
/// `from_deg` through `sweep_deg`, up to but not including the far end. The spacing keeps each
/// chord within [`ARC_CHORD_M`] of the arc.
fn arc_samples(
    ell: &Ellipsoid,
    centre: LatLon,
    radius_m: f64,
    from_deg: f64,
    sweep_deg: f64,
    remaining: &mut usize,
) -> Result<Vec<LatLon>, GeoError> {
    let r = oa_math::max_f64(radius_m, 2.0 * ARC_CHORD_M);
    let max_step_deg = (2.0 * oa_math::acos(1.0 - ARC_CHORD_M / r)).to_degrees();
    let n = (oa_ieee::ceil(sweep_deg.abs() / max_step_deg) as usize).clamp(1, MAX_ARC_POINTS);
    take_samples(remaining, n)?;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let brg = from_deg + sweep_deg * i as f64 / n as f64;
        out.push(ell.direct(centre, brg, radius_m)?.position);
    }
    Ok(out)
}

/// The sweep of an arc segment from its start to the next point: bearings from the centre to
/// each end, positive clockwise, negative for a counter-clockwise arc.
fn arc_sweep(
    ell: &Ellipsoid,
    via: u8,
    centre: LatLon,
    a: LatLon,
    b: LatLon,
) -> Result<(f64, f64), GeoError> {
    use crate::core::model::via;
    let from = ell.inverse(centre, a)?.azimuth1_deg;
    let to = ell.inverse(centre, b)?.azimuth1_deg;
    let cw = oa_math::rem_euclid(to - from, 360.0);
    Ok((from, if via == via::ARC_CW { cw } else { cw - 360.0 }))
}

/// Dense points of an ARINC 424 style boundary: geodesic edges as geodesics and rhumb edges as
/// rhumb lines, [`DENSE_STEP_M`] apart; arcs and circles at their coded radius around their
/// centres, with the arc's ends at the stored points. Only used to test whether the volume
/// touches the area; the model keeps the exact description.
pub fn segment_samples(ell: &Ellipsoid, segs: &[SegIn]) -> Result<Vec<LatLon>, GeoError> {
    let mut remaining = MAX_BOUNDARY_SAMPLES;
    segment_samples_within(ell, segs, &mut remaining)
}

/// [`segment_samples`] using the caller's already-accounted boundary sample budget.
fn segment_samples_within(
    ell: &Ellipsoid,
    segs: &[SegIn],
    remaining: &mut usize,
) -> Result<Vec<LatLon>, GeoError> {
    use crate::core::model::via;
    let mut out = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        let next = segs.get((i + 1) % segs.len()).and_then(|n| n.pos);
        match s.via {
            via::CIRCLE => {
                if let Some(c) = s.centre {
                    out.extend(arc_samples(ell, c, s.radius_m, 0.0, 360.0, remaining)?);
                }
            }
            via::ARC_CW | via::ARC_CCW => {
                if let (Some(a), Some(b), Some(c)) = (s.pos, next, s.centre) {
                    let (from, sweep) = arc_sweep(ell, s.via, c, a, b)?;
                    let mut arc = arc_samples(ell, c, s.radius_m, from, sweep, remaining)?;
                    // The stored start point, not the point at the coded radius on its bearing.
                    if let Some(first) = arc.first_mut() {
                        *first = a;
                    }
                    out.extend(arc);
                } else if let Some(a) = s.pos {
                    take_samples(remaining, 1)?;
                    out.push(a);
                }
            }
            via::RHUMB => {
                if let (Some(a), Some(b)) = (s.pos, next) {
                    out.extend(rhumb_samples(ell, a, b, DENSE_STEP_M, remaining)?);
                } else if let Some(a) = s.pos {
                    take_samples(remaining, 1)?;
                    out.push(a);
                }
            }
            _ => {
                if let (Some(a), Some(b)) = (s.pos, next) {
                    out.extend(edge_samples_within(ell, a, b, DENSE_STEP_M, remaining)?);
                } else if let Some(a) = s.pos {
                    take_samples(remaining, 1)?;
                    out.push(a);
                }
            }
        }
    }
    Ok(out)
}

/// Why a model boundary could not be made into an [`Area`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryAreaError {
    /// No such boundary row, or its segment rows are missing.
    NoSuchBoundary,
    /// The boundary has no segment rows (a NASR boundary keeps vertices, not segments).
    NoOutline,
    /// A CIFP volume whose records end without the end marker: the source does not say how the
    /// outline closes, so its shape is not precise (OA-ASP-069) and is not turned into an area.
    Incomplete,
    /// The outline sampled or built no valid area (a bad coordinate, or a limit).
    Geometry,
}

/// The outline of CIFP boundary `row` as one [`Area`] with no buffer: geodesic and rhumb edges as
/// their lines and arcs and circles at their coded radius, sampled as [`segment_samples`] does.
/// The area is the outline's own shape, so a query against it never reads the model's selection
/// buffer. Boundaries without segment rows and incomplete volumes are refused, never guessed.
pub fn boundary_area(m: &crate::core::model::Model, row: usize) -> Result<Area, BoundaryAreaError> {
    use crate::core::model::{bit_get, POS_NONE};
    let b = &m.boundaries;
    let span = b.segs.get(row).ok_or(BoundaryAreaError::NoSuchBoundary)?;
    if span.len == 0 {
        return Err(BoundaryAreaError::NoOutline);
    }
    if bit_get(&b.incomplete, row) {
        return Err(BoundaryAreaError::Incomplete);
    }
    let start = span.start.row();
    let end = start
        .checked_add(span.len as usize)
        .ok_or(BoundaryAreaError::NoSuchBoundary)?;
    let g = &m.segments;
    let mut segs = Vec::with_capacity(span.len as usize);
    for i in start..end {
        let (Some(&via), Some(&lat), Some(&lon), Some(&alat), Some(&alon), Some(&radius)) = (
            g.via.get(i),
            g.lat.get(i),
            g.lon.get(i),
            g.arc_lat.get(i),
            g.arc_lon.get(i),
            g.radius_m.get(i),
        ) else {
            return Err(BoundaryAreaError::NoSuchBoundary);
        };
        segs.push(SegIn {
            via,
            pos: (lat != POS_NONE)
                .then(|| latlon_e7(lat, lon).ok())
                .flatten(),
            centre: (alat != POS_NONE)
                .then(|| latlon_e7(alat, alon).ok())
                .flatten(),
            radius_m: f64::from(radius),
        });
    }
    let samples = segment_samples(&wgs84(), &segs).map_err(|_| BoundaryAreaError::Geometry)?;
    build_area(vec![samples], 0.0).map_err(|_| BoundaryAreaError::Geometry)
}

/// The largest amount, metres, by which an arc's coded radius differs from the distance between
/// its centre and either of its two stored end points; 0 when the boundary has no arc with both
/// ends. The sampler uses the coded radius (what the model stores), so a gap here is a volume
/// whose stored description disagrees with itself.
pub fn arc_radius_gap_m(ell: &Ellipsoid, segs: &[SegIn]) -> Result<f64, GeoError> {
    use crate::core::model::via;
    let mut worst = 0.0_f64;
    for (i, s) in segs.iter().enumerate() {
        if !matches!(s.via, via::ARC_CW | via::ARC_CCW) {
            continue;
        }
        let next = segs.get((i + 1) % segs.len()).and_then(|n| n.pos);
        if let (Some(a), Some(b), Some(c)) = (s.pos, next, s.centre) {
            for end in [a, b] {
                worst =
                    oa_math::max_f64(worst, (ell.inverse(c, end)?.distance_m - s.radius_m).abs());
            }
        }
    }
    Ok(worst)
}

/// The edges of a closed polyline: each point to the next, and the last back to the first.
/// A single point has one degenerate edge.
fn closed_edges(pts: &[LatLon]) -> Vec<Edge> {
    pts.iter()
        .enumerate()
        .map(|(i, a)| edge_of(*a, pts.get((i + 1) % pts.len()).copied().unwrap_or(*a)))
        .collect()
}

/// True when the short great-circle arcs `p` and `q` share a point. Arcs are far shorter than a
/// quarter turn here: each lies in one plane, and they cross when each one's ends fall on
/// opposite sides of the other's plane and the plane-intersection point nearer to both is
/// between the ends of both. Two arcs on one circle meet when one holds an end of the other.
fn arcs_cross(p: &Edge, q: &Edge) -> bool {
    if norm(p.n3) < 0.5 || norm(q.n3) < 0.5 {
        return false;
    }
    let side = |n: V3, v: V3| dot(n, v);
    let (s1, s2) = (side(q.n3, p.a3), side(q.n3, p.b3));
    let (t1, t2) = (side(p.n3, q.a3), side(p.n3, q.b3));
    if (s1 > 0.0 && s2 > 0.0) || (s1 < 0.0 && s2 < 0.0) {
        return false;
    }
    if (t1 > 0.0 && t2 > 0.0) || (t1 < 0.0 && t2 < 0.0) {
        return false;
    }
    let x = cross(p.n3, q.n3);
    let xn = norm(x);
    if xn < 1e-9 {
        // One circle (or nearly): overlap when an end of either arc is within the other.
        let within = |e: &Edge, v: V3| angle(e.a3, v) + angle(v, e.b3) <= 2.0 * e.half + 1e-10;
        return within(p, q.a3) || within(p, q.b3) || within(q, p.a3) || within(q, p.b3);
    }
    let x = [x[0] / xn, x[1] / xn, x[2] / xn];
    let sign = if dot(x, p.c3) >= 0.0 { 1.0 } else { -1.0 };
    let x = [sign * x[0], sign * x[1], sign * x[2]];
    dot(x, q.c3) > 0.0
}

/// True when `p` is within the area's buffer of the short edge `e`.
fn within_buffer_of_edge(area: &Area, e: &Edge, p: LatLon) -> Result<bool, GeoError> {
    let est = approx_edge_m(e, unit(p));
    let g = grey_m(e, area.buffer_m);
    if est < area.buffer_m - g {
        return Ok(true);
    }
    if est > area.buffer_m + g {
        return Ok(false);
    }
    Ok(exact_edge_m(&area.ell, e.a, e.b, p)? <= area.buffer_m)
}

/// True when the closed polyline `pts` has an edge crossing a (dense) edge of the area, or an
/// edge within the buffer of a vertex of the area. Together with "a point of the polyline is in
/// the area" and "a vertex of the area is inside the polyline" these are all the ways the
/// polyline can touch the buffered area: two edges that do not cross are nearest at an end of
/// one of them.
fn polyline_meets_area(area: &Area, pts: &[LatLon]) -> Result<bool, GeoError> {
    let edges = closed_edges(pts);
    for e in &edges {
        let reach = oa_math::cos(e.half + area.dense_half + 1e-7);
        if area
            .dense
            .iter()
            .any(|d| dot(e.c3, d.c3) >= reach && arcs_cross(e, d))
        {
            return Ok(true);
        }
    }
    if area.buffer_m > 0.0 {
        for v in area.rings.iter().flatten() {
            for e in &edges {
                if within_buffer_of_edge(area, e, *v)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// True when a set of boundary samples touches the area. The samples are the points of a closed
/// outline in order, dense enough that each chord stands for the edge it replaces (see
/// [`segment_samples`] and [`dense_ring_samples`]). The outline touches the area when some
/// sample is in the area, some edge of the outline crosses an edge of the area or comes within
/// the buffer of a vertex of the area, or some vertex of the area lies inside the outline (a
/// volume that encloses the area).
pub fn samples_touch_area(area: &Area, samples: &[LatLon]) -> Result<bool, GeoError> {
    samples_touch_area_within(area, samples, MAX_TOUCH_WORK)
}

/// [`samples_touch_area`] with its work budget given: the edge tests it would make are counted
/// from the sizes first, and a call over `max_work` is refused before any test.
pub fn samples_touch_area_within(
    area: &Area,
    samples: &[LatLon],
    max_work: u64,
) -> Result<bool, GeoError> {
    if samples.is_empty() {
        return Ok(false);
    }
    let per_sample =
        area.edges.len() + area.dense.len() + area.rings.iter().map(Vec::len).sum::<usize>();
    let work = (samples.len() as u64).saturating_mul(per_sample as u64);
    if work > max_work {
        return Err(GeoError::BadParameter(
            "boundary against area tests exceed the work budget",
        ));
    }
    if let Some(b) = area.bbox {
        let (mut lo_la, mut hi_la) = (f64::INFINITY, f64::NEG_INFINITY);
        for s in samples {
            lo_la = oa_math::min_f64(lo_la, s.lat());
            hi_la = oa_math::max_f64(hi_la, s.lat());
        }
        // The samples are dense, so their extent stands for the outline's.
        let reference = samples.first().map_or(0.0, |s| s.lon());
        let (lo_lo, hi_lo) =
            lon_range(reference, samples.iter().map(|s| s.lon())).unwrap_or((reference, reference));
        if hi_la < b.min_lat
            || lo_la > b.max_lat
            || !lon_overlaps(lo_lo, hi_lo, b.min_lon, b.max_lon)
        {
            return Ok(false);
        }
    }
    for s in samples {
        if area_contains(area, *s)? {
            return Ok(true);
        }
    }
    // Fewer than three distinct samples enclose nothing; any other failure to form the outline
    // is a fault in the input and goes to the caller (never read as "not touching").
    let outline = match Polygon::new(&area.ell, samples) {
        Ok(o) => Some(o),
        Err(GeoError::BadPolygon("fewer than 3 distinct vertices")) => None,
        Err(e) => return Err(e),
    };
    if polyline_meets_area(area, samples)? {
        return Ok(true);
    }
    if let Some(outline) = outline {
        for ring in &area.rings {
            if ring.iter().any(|v| outline.contains(*v)) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The closed outline of the one-degree cell with southwest corner (`lat`, `lon`): meridians
/// are geodesics (two points), parallels are sampled [`PARALLEL_STEP_M`] apart.
fn cell_outline(lat: i32, lon: i32) -> Result<Vec<LatLon>, GeoError> {
    let (la, lo) = (f64::from(lat), f64::from(lon));
    let mut out = Vec::new();
    for (row, from, to) in [(la, lo, lo + 1.0), (la + 1.0, lo + 1.0, lo)] {
        let row = oa_math::min_f64(row, 90.0);
        let len_m = 111_000.0 * oa_math::cos(row.to_radians()).abs();
        let n = (oa_ieee::ceil(len_m / PARALLEL_STEP_M) as usize).clamp(1, 400);
        for i in 0..n {
            let t = i as f64 / n as f64;
            out.push(LatLon::new(
                row,
                oa_math::clamp_f64(from + (to - from) * t, -180.0, 180.0),
            )?);
        }
    }
    Ok(out)
}

/// True when the one-degree cell with southwest corner (`lat`, `lon`) overlaps the area: a
/// polygon vertex lies in the cell, or the cell's outline (meridians and parallels) has a point
/// in the area, crosses an edge of the area, or comes within the buffer of a vertex of the area.
pub fn cell_overlaps_area(area: &Area, lat: i32, lon: i32) -> Result<bool, GeoError> {
    let (la, lo) = (f64::from(lat), f64::from(lon));
    if let Some(b) = area.bbox {
        if la + 1.0 < b.min_lat
            || la > b.max_lat
            || !lon_overlaps(lo, lo + 1.0, b.min_lon, b.max_lon)
        {
            return Ok(false);
        }
    }
    for ring in &area.rings {
        if ring.iter().any(|v| {
            v.lat() >= la && v.lat() <= la + 1.0 && lon_overlaps(v.lon(), v.lon(), lo, lo + 1.0)
        }) {
            return Ok(true);
        }
    }
    let outline = cell_outline(lat, lon)?;
    for p in &outline {
        if area_contains(area, *p)? {
            return Ok(true);
        }
    }
    polyline_meets_area(area, &outline)
}

/// The largest geodesic-versus-rhumb separation over a ring's edges (closing edge included).
#[derive(Clone, Copy, Debug, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct RingSeparation {
    /// Largest separation, metres.
    pub max_m: f64,
    /// 0-based edge where it occurs: edge `i` joins vertex `i` to vertex `i + 1` (the last edge
    /// joins the last vertex back to the first).
    pub edge: usize,
    /// Fraction along that edge's rhumb line at which it occurs.
    pub at_fraction: f64,
    /// Length of that edge, metres (geodesic).
    pub edge_len_m: f64,
}

/// Maximum geodesic-versus-rhumb separation over the edges of a ring (OA-ASP-005). Edges with
/// coincident endpoints contribute nothing. An edge `oa-geo` cannot evaluate (a pole) is an
/// error.
pub fn edge_separations(ell: &Ellipsoid, ring: &[LatLon]) -> Result<RingSeparation, GeoError> {
    let mut best: Option<RingSeparation> = None;
    for (i, a) in ring.iter().enumerate() {
        let b = ring.get((i + 1) % ring.len()).copied().unwrap_or(*a);
        if *a == b {
            continue;
        }
        let sep = ell.geodesic_rhumb_separation(*a, b, 64)?;
        if best.is_none_or(|x| sep.max_m > x.max_m) {
            best = Some(RingSeparation {
                max_m: sep.max_m,
                edge: i,
                at_fraction: sep.at_fraction,
                edge_len_m: sep.geodesic_m,
            });
        }
    }
    Ok(best.unwrap_or(RingSeparation {
        max_m: 0.0,
        edge: 0,
        at_fraction: 0.0,
        edge_len_m: 0.0,
    }))
}

/// Geodesic distance between two positions, metres.
pub fn distance_m(ell: &Ellipsoid, a: LatLon, b: LatLon) -> Result<f64, GeoError> {
    Ok(ell.inverse(a, b)?.distance_m)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn public_area_preflight_enforces_ring_and_aggregate_edge_caps() {
        assert_eq!(
            preflight_area_counts(std::iter::repeat_n(3, MAX_AREA_RINGS)),
            Ok(MAX_AREA_RINGS * 3)
        );
        assert_eq!(preflight_area_counts([MAX_AREA_EDGES]), Ok(MAX_AREA_EDGES));
        assert_eq!(
            preflight_area_counts(std::iter::repeat_n(0, MAX_AREA_RINGS + 1)),
            Err(GeoError::BadParameter("too many area rings"))
        );
        assert_eq!(
            preflight_area_counts([MAX_AREA_EDGES, 1]),
            Err(GeoError::BadParameter("too many area edges"))
        );
        assert_eq!(
            preflight_area_counts([1, usize::MAX]),
            Err(GeoError::BadParameter("area edge count overflow"))
        );
    }

    #[test]
    fn area_constructor_rejects_oversized_shape_before_polygon_validation() {
        let point = LatLon::new(0.0, 0.0).unwrap();
        let too_many_rings = vec![Vec::new(); MAX_AREA_RINGS + 1];
        assert!(matches!(
            build_area(too_many_rings, 0.0),
            Err(GeoError::BadParameter("too many area rings"))
        ));
        let too_many_edges = vec![vec![point; MAX_AREA_EDGES + 1]];
        assert!(matches!(
            build_area(too_many_edges, 0.0),
            Err(GeoError::BadParameter("too many area edges"))
        ));
    }

    #[test]
    fn ring_sampler_refuses_when_the_shared_area_budget_is_empty() {
        let ell = wgs84();
        let ring = [
            LatLon::new(0.0, 0.0).unwrap(),
            LatLon::new(0.0, 1.0).unwrap(),
            LatLon::new(1.0, 0.0).unwrap(),
        ];
        let mut remaining = 0;
        assert_eq!(
            dense_ring_samples_within(&ell, &ring, &mut remaining),
            Err(GeoError::BadParameter(
                "boundary sample count exceeds the work budget"
            ))
        );
        assert_eq!(remaining, 0);
    }

    // REQ: OA-ASP-074
    #[test]
    fn incomplete_segment_fallbacks_debit_the_shared_sample_budget() {
        use crate::core::model::via;

        let ell = wgs84();
        let a = LatLon::new(12.0, -40.0).unwrap();
        let incomplete = |via, pos| SegIn {
            via,
            pos,
            centre: None,
            radius_m: 0.0,
        };
        let cases = [
            ("arc", vec![incomplete(via::ARC_CW, Some(a))]),
            (
                "rhumb",
                vec![
                    incomplete(via::RHUMB, Some(a)),
                    incomplete(via::GEODESIC, None),
                ],
            ),
            (
                "default",
                vec![
                    incomplete(via::MAX + 1, Some(a)),
                    incomplete(via::GEODESIC, None),
                ],
            ),
        ];
        for (name, segs) in cases {
            let mut remaining = 0;
            assert_eq!(
                segment_samples_within(&ell, &segs, &mut remaining),
                Err(GeoError::BadParameter(
                    "boundary sample count exceeds the work budget"
                )),
                "the {name} fallback must charge its single sample before appending"
            );
            assert_eq!(
                remaining, 0,
                "the {name} refusal does not underflow the budget"
            );
        }
    }

    // REQ: OA-ASP-074
    #[test]
    fn incomplete_segment_fallback_refuses_after_valid_sampling_exhausts_budget() {
        use crate::core::model::via;

        let ell = wgs84();
        let a = LatLon::new(12.0, -40.0).unwrap();
        let b = LatLon::new(12.0, -39.9).unwrap();
        let segs = [
            SegIn {
                via: via::GEODESIC,
                pos: Some(a),
                centre: None,
                radius_m: 0.0,
            },
            SegIn {
                via: via::RHUMB,
                pos: Some(b),
                centre: None,
                radius_m: 0.0,
            },
            SegIn {
                via: via::GEODESIC,
                pos: None,
                centre: None,
                radius_m: 0.0,
            },
        ];
        let expected_first_edge = edge_samples(&ell, a, b, DENSE_STEP_M).unwrap().len();
        let mut remaining = expected_first_edge;
        assert_eq!(
            segment_samples_within(&ell, &segs, &mut remaining),
            Err(GeoError::BadParameter(
                "boundary sample count exceeds the work budget"
            ))
        );
        assert_eq!(remaining, 0);
    }

    // REQ: OA-ASP-002
    #[test]
    fn the_spherical_estimate_stays_within_the_scale_error_plus_the_bow_bound_of_the_exact_distance(
    ) {
        let ell = wgs84();
        let (mut worst_ratio, mut worst_bow): (f64, f64) = (0.0, 0.0);
        for lat in [24.0, 35.0, 50.0, 60.0] {
            for az0 in [90.0, 60.0, 30.0, 0.0] {
                for len_nm in [50.0, 100.0, 200.0, 300.0, 450.0, 600.0] {
                    let a = LatLon::new(lat, -100.0).unwrap();
                    let b = ell.direct(a, az0, len_nm * 1852.0).unwrap().position;
                    let e = edge_of(a, b);
                    let inv = ell.inverse(a, b).unwrap();
                    for ti in 1..30 {
                        let t = inv.distance_m * f64::from(ti) / 30.0;
                        let q = ell.direct(a, inv.azimuth1_deg, t).unwrap();
                        for side in [90.0, -90.0] {
                            for d in [200.0, 1000.0, 10_000.0, 30_000.0] {
                                let p = ell
                                    .direct(q.position, q.azimuth2_deg + side, d)
                                    .unwrap()
                                    .position;
                                let ap = approx_edge_m(&e, unit(p));
                                let ex = exact_edge_m(&ell, a, b, p).unwrap();
                                let allowed = SCALE_ERR * ex + e.bow_m;
                                assert!(
                                    (ap - ex).abs() <= allowed,
                                    "lat {lat} az {az0} len {len_nm}: {ap} vs {ex}"
                                );
                                worst_ratio = worst_ratio.max((ap - ex).abs() / allowed);
                                if d < 300.0 {
                                    worst_bow = worst_bow.max((ap - ex).abs() / e.bow_m);
                                }
                            }
                        }
                    }
                }
            }
        }
        // The bound is not slack by more than the margin built into it.
        assert!(
            worst_ratio > 0.5 && worst_bow > 0.5,
            "{worst_ratio} {worst_bow}"
        );
    }

    // Derivation: the answer is `exact > limit` for every limit, and the exact distance is solved
    // only for a limit between the bounds of the estimate: a limit of half the distance or twice
    // it and a hundred metres is decided from the estimates alone (the bounds are within 0.5 per
    // cent and the bow of an edge of a few kilometres), a limit at the distance or a metre to
    // either side of it is not.
    //
    // Kills mutation: a bound on the wrong side of a limit, `>` for `>=` at a limit equal to the
    // distance, a result that is not cached.
    // REQ: OA-ASP-002
    #[test]
    fn the_distance_over_a_limit_is_the_exact_distance_compared_with_it() {
        let round: Vec<(i32, i32)> = (0..40)
            .map(|i| {
                let a = f64::from(i) * core::f64::consts::TAU / 40.0;
                (
                    350_000_000 + (a.sin() * 3_600_000.0) as i32,
                    -900_000_000 + (a.cos() * 4_400_000.0) as i32,
                )
            })
            .collect();
        let area = build_area_e7(&[round.as_slice()], 0.0).unwrap();
        let (mut decided, mut solved) = (0, 0);
        for dlat in [-2.0, -0.5, -0.03, -0.01, 0.0, 0.01, 0.2, 0.3, 2.0] {
            for dlon in [-6.0, -1.0, -0.03, -0.02, 0.0, 0.02, 0.5, 0.7, 6.0] {
                let (lat_e7, lon_e7) = (
                    350_000_000 + (dlat * 1e7) as i32,
                    -900_000_000 + (dlon * 1e7) as i32,
                );
                let exact = area_edge_distance_e7(&area, lat_e7, lon_e7).unwrap();
                for limit in [
                    -1.0,
                    0.0,
                    0.02,
                    exact * 0.5,
                    exact - 1.0,
                    exact,
                    exact + 1.0,
                    exact * 2.0 + 100.0,
                    1.0e9,
                ] {
                    let mut known = None;
                    let over = area_edge_distance_over_e7(&area, lat_e7, lon_e7, limit, &mut known)
                        .unwrap();
                    assert_eq!(
                        over,
                        exact > limit,
                        "{dlat} {dlon} limit {limit} exact {exact}"
                    );
                    match known {
                        Some(distance) => {
                            assert_eq!(distance, exact);
                            solved += 1;
                        }
                        None => decided += 1,
                    }
                    // A second question of the same position is answered from what is known.
                    let again =
                        area_edge_distance_over_e7(&area, lat_e7, lon_e7, limit, &mut known)
                            .unwrap();
                    assert_eq!(again, over);
                    if exact > 1_000.0 && (limit == exact * 0.5 || limit == exact * 2.0 + 100.0) {
                        assert_eq!(known, None, "{dlat} {dlon} limit {limit}");
                    }
                    if limit == exact {
                        assert_eq!(known, Some(exact));
                    }
                }
                let mut known = Some(5.0);
                assert!(
                    !area_edge_distance_over_e7(&area, lat_e7, lon_e7, 5.0, &mut known).unwrap()
                );
                assert!(
                    area_edge_distance_over_e7(&area, lat_e7, lon_e7, 4.999, &mut known).unwrap()
                );
            }
        }
        assert!(decided > 200 && solved > 20, "{decided} {solved}");
        // A position that is no coordinate is refused and leaves nothing known.
        let mut known = None;
        assert!(area_edge_distance_over_e7(&area, 910_000_000, 0, 1.0, &mut known).is_err());
        assert_eq!(known, None);
    }

    // Kills mutation: a pruning bound that drops the nearest edge (the bow or scale term left
    // out, `<=` for `>=`), or a distance that differs from the exact scan of every edge.
    // REQ: OA-ASP-002
    #[test]
    fn the_pruned_edge_distance_is_the_exact_scan_of_every_edge() {
        // A 40-sided ring of about 40 km radius around (35, -90), and a long thin one.
        let round: Vec<(i32, i32)> = (0..40)
            .map(|i| {
                let a = f64::from(i) * core::f64::consts::TAU / 40.0;
                (
                    350_000_000 + (a.sin() * 3_600_000.0) as i32,
                    -900_000_000 + (a.cos() * 4_400_000.0) as i32,
                )
            })
            .collect();
        let thin: [(i32, i32); 4] = [
            (350_000_000, -950_000_000),
            (350_000_000, -850_000_000),
            (350_300_000, -850_000_000),
            (350_300_000, -950_000_000),
        ];
        for ring in [round.as_slice(), thin.as_slice()] {
            let area = build_area_e7(&[ring], 0.0).unwrap();
            for dlat in [-2.0, -0.5, -0.01, 0.0, 0.01, 0.3, 2.0] {
                for dlon in [-6.0, -1.0, -0.02, 0.0, 0.02, 0.7, 6.0] {
                    let p = LatLon::new(35.0 + dlat, -90.0 + dlon).unwrap();
                    assert_eq!(
                        area_edge_distance_m(&area, p).unwrap(),
                        area_edge_distance_unpruned_m(&area, p).unwrap(),
                        "{dlat} {dlon}"
                    );
                }
            }
        }
    }
    // Derivation: an edge is solved only if its least possible distance, (estimate - bow) over
    // (1 + SCALE_ERR), is within the greatest the nearest can be, the least over the edges of
    // (estimate + bow) over (1 - SCALE_ERR). The estimate is within SCALE_ERR of the exact
    // distance and the bow, so with `x` the exact distance of the nearest edge and `x_i` of edge i
    // an edge is solved only if
    //   x_i (1 - E) - 2 bow_i <= (1 + E) ((1 + E) x + 2 bow) / (1 - E),  E = SCALE_ERR.
    // The test counts the edges of a 40-gon that meet it, from their exact distances, for a point
    // 500 km from its centre (the ring has a radius of about 25 km, so about 13 of the 40 edges
    // face the point within 2% of the nearest), and the solutions found must not exceed the count.
    //
    // Kills mutation: `/` made `%` in `at_least` (the bound is a remainder, nearly 0, so every
    // edge is solved: 40).
    // REQ: OA-ASP-002
    #[test]
    fn a_far_point_has_the_exact_distance_of_only_the_edges_that_can_be_nearest() {
        let ring: Vec<(i32, i32)> = (0..40)
            .map(|i| {
                let a = f64::from(i) * core::f64::consts::TAU / 40.0;
                (
                    350_000_000 + (a.sin() * 2_300_000.0) as i32,
                    -900_000_000 + (a.cos() * 2_800_000.0) as i32,
                )
            })
            .collect();
        let area = build_area_e7(&[ring.as_slice()], 0.0).unwrap();
        let p = LatLon::new(35.0, -84.0).unwrap();
        let p3 = unit(p);
        let exact: Vec<f64> = area
            .edges
            .iter()
            .map(|e| exact_edge_m(&area.ell, e.a, e.b, p).unwrap())
            .collect();
        let x = exact.iter().copied().fold(f64::INFINITY, f64::min);
        let bow = area.edges.iter().map(|e| e.bow_m).fold(0.0, f64::max);
        let e = SCALE_ERR;
        let allowed = ((1.0 + e) * ((1.0 + e) * x + 2.0 * bow) / (1.0 - e) + 2.0 * bow) / (1.0 - e);
        let can_be_nearest = exact.iter().filter(|&&d| d <= allowed).count();
        assert!(approx_edge_m(&area.edges[0], p3) > 400_000.0);
        assert!(
            (8..=16).contains(&can_be_nearest),
            "{can_be_nearest} of 40 edges can be nearest"
        );
        let mut solved = 0;
        let d = area_edge_distance_counted_m(&area, p, &mut solved).unwrap();
        assert_eq!(d, x);
        assert!(
            (1..=can_be_nearest).contains(&solved),
            "{solved} edges solved, at most {can_be_nearest} can be nearest"
        );
    }

    // Derivation: the bow bound of an edge 1,100 km long is about 100 m, as wide as the distance
    // of a point from it. A point 19 m west of a meridian edge that long has the estimate of that
    // edge plus its bow, about 119 m, and a short edge of another ring 39 m away has an estimate
    // of 39 m and no bow. The nearest, the long edge, is kept because its least possible distance
    // takes the bow away, (19 - 100) / 1.005, under 39 / 0.995; with the bow added instead,
    // (19 + 100) / 1.005 = 118 m is over 39 / 0.995 = 39.2 m and the long edge is left out, and
    // the distance returned is the short edge's, 39 m.
    //
    // Kills mutation: `-` made `+` in `at_least` (the bow added to the estimate, not taken from it).
    // REQ: OA-ASP-002
    #[test]
    fn a_long_edge_with_a_wide_bow_is_not_pruned_by_a_short_edge_farther_away() {
        let long: [(i32, i32); 4] = [
            (250_000_000, -900_000_000),
            (350_000_000, -900_000_000),
            (350_000_000, -899_700_000),
            (250_000_000, -899_700_000),
        ];
        let short: [(i32, i32); 4] = [
            (299_999_000, -900_007_000),
            (300_001_000, -900_007_000),
            (300_001_000, -900_006_000),
            (299_999_000, -900_006_000),
        ];
        let area = build_area_e7(&[long.as_slice(), short.as_slice()], 0.0).unwrap();
        let widest = area.edges.iter().map(|e| e.bow_m).fold(0.0, f64::max);
        assert!((90.0..=110.0).contains(&widest), "{widest} m");
        let p = LatLon::new(30.0, -90.0002).unwrap();
        let pruned = area_edge_distance_m(&area, p).unwrap();
        assert_eq!(pruned, area_edge_distance_unpruned_m(&area, p).unwrap());
        assert!((18.0..=20.0).contains(&pruned), "{pruned} m");
    }
}
