//! The airport's local east-north plane. Core (pure).
//!
//! The plane is a tangent plane about the airport reference point with the ellipsoid's exact
//! local scales: `east = N cos(lat0) dlon (1 - tan(lat0) dlat)` and
//! `north = M dlat + tan(lat0) east^2 / (2 R)`, with the meridian radius `M`, the prime-vertical
//! radius `N` and the mean radius `R = sqrt(M N)` at the origin (WGS-84, from oa-geo). The
//! `(1 - tan(lat0) dlat)` factor is the first-order change of `cos(lat)` along the meridian, and
//! the `east^2` term is the poleward curvature of the parallel: a straight (geodesic) line due
//! east from the origin drifts toward the equator by that much, so without it the plane's
//! distances are wrong by tens of metres at 19 km and 64 degrees. Together they bring the error
//! to the third order in distance. The
//! conversion itself is a few multiplications and no library call; the scales are found once, in
//! [`plane_new`], with `oa_math`.
//!
//! Extent and error: the plane is defined for points within [`EXTENT_M`] of the origin (a disc),
//! and [`to_local`] refuses (returns `None` for) any point past it. Within the extent and
//! for an origin up to [`MAX_ORIGIN_LAT_DEG`], the distance from the origin the plane gives
//! differs from the WGS-84 geodesic distance by at most [`PLANE_ERROR_BOUND_M`]; the test
//! `plane_error_against_geodesic_is_within_the_stated_bound` checks that over a grid of origins
//! and bearings and fails if the bound is exceeded.

use oa_geo::wgs84;

/// The radius of the disc the plane covers, metres. Our own choice: it holds a runway, its
/// approach and departure areas ([`crate::runway`]) and the airfield around them, and keeps
/// `dlat` under 0.2 degrees so the second-order error stays small.
pub const EXTENT_M: f64 = 20_000.0;

/// The highest origin latitude (north or south) the plane is built for, degrees. Our own choice:
/// at 80 degrees `tan(lat0)` is 5.7 and the east factor is still far from zero over the extent.
pub const MAX_ORIGIN_LAT_DEG: f64 = 80.0;

/// The largest difference, metres, between the plane's distance from the origin and the WGS-84
/// geodesic distance, anywhere in the extent, for an origin within [`MAX_ORIGIN_LAT_DEG`].
/// Measured by the test named in the module doc (worst case 1.05 m, at 80 degrees south and 20 km), then
/// rounded up; it is a stated bound, not a
/// derivation. A runway is at least 30 m wide, so this is small beside what the test decides.
pub const PLANE_ERROR_BOUND_M: f64 = 1.5;

/// A point on the earth, degrees. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Geo {
    pub lat_deg: f64,
    pub lon_deg: f64,
}

/// A position in an airport's plane, metres east and north of its origin. Plain data. Any value
/// is allowed: a non-finite one is an unknown position and counts as occupying.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Local {
    pub east_m: f64,
    pub north_m: f64,
}

/// The plane about one airport reference point. Fields are private: [`plane_new`] is the only way
/// to make one, so its scales are always the ellipsoid's.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Plane {
    lat0_deg: f64,
    lon0_deg: f64,
    /// Metres of north per degree of latitude (`M` times pi/180).
    m_per_deg_lat: f64,
    /// Metres of east per degree of longitude at the origin (`N cos(lat0)` times pi/180).
    m_per_deg_lon: f64,
    /// `tan(lat0)`.
    tan_lat0: f64,
    /// `tan(lat0) / (2 R)`, per metre: the curvature term of `north`.
    half_curv: f64,
}

/// A plane about `(lat0_deg, lon0_deg)`. `None` for a non-finite origin, a longitude outside
/// [-180, 180] or a latitude beyond [`MAX_ORIGIN_LAT_DEG`].
pub fn plane_new(lat0_deg: f64, lon0_deg: f64) -> Option<Plane> {
    if !(lat0_deg.is_finite() && lon0_deg.is_finite()) {
        return None;
    }
    if !(-MAX_ORIGIN_LAT_DEG..=MAX_ORIGIN_LAT_DEG).contains(&lat0_deg) {
        return None;
    }
    if !(-180.0..=180.0).contains(&lon0_deg) {
        return None;
    }
    let e = wgs84();
    let a = e.equatorial_radius();
    let f = e.flattening();
    let e2 = f * (2.0 - f);
    let (s, c) = oa_math::sin_cos(lat0_deg.to_radians());
    let w = oa_ieee::sqrt(1.0 - e2 * s * s);
    let n = a / w;
    let m = a * (1.0 - e2) / (w * w * w);
    let deg = core::f64::consts::PI / 180.0;
    let r = oa_ieee::sqrt(m * n);
    Some(Plane {
        lat0_deg,
        lon0_deg,
        m_per_deg_lat: m * deg,
        m_per_deg_lon: n * c * deg,
        tan_lat0: s / c,
        half_curv: s / c / (2.0 * r),
    })
}

/// The plane's origin, degrees.
pub fn plane_origin(p: &Plane) -> Geo {
    Geo {
        lat_deg: p.lat0_deg,
        lon_deg: p.lon0_deg,
    }
}

fn short_longitude_delta_degrees(delta: f64) -> f64 {
    if delta > 180.0 {
        delta - 360.0
    } else if delta < -180.0 {
        delta + 360.0
    } else {
        delta
    }
}

/// Degrees to the plane. `None` for a non-finite input or a point whose plane distance from the
/// origin, `sqrt(east^2 + north^2)`, exceeds [`EXTENT_M`] (a disc, so the stated error bound,
/// which is a distance from the origin, covers every point accepted). A longitude difference past 180 degrees is taken the short way
/// round.
pub fn to_local(p: &Plane, g: Geo) -> Option<Local> {
    if !(g.lat_deg.is_finite() && g.lon_deg.is_finite()) {
        return None;
    }
    let dlat = g.lat_deg - p.lat0_deg;
    let north0 = p.m_per_deg_lat * dlat;
    if !(-EXTENT_M..=EXTENT_M).contains(&north0) {
        return None;
    }
    let dlon = short_longitude_delta_degrees(g.lon_deg - p.lon0_deg);
    let dlat_rad = dlat * (core::f64::consts::PI / 180.0);
    let east = p.m_per_deg_lon * dlon * (1.0 - p.tan_lat0 * dlat_rad);
    if !(-EXTENT_M..=EXTENT_M).contains(&east) {
        return None;
    }
    let north = north0 + p.half_curv * east * east;
    // The disc, compared so that a NaN fails it (the sum is finite here: each term is within
    // the per-axis guards above, and the guards are only there to bound the arithmetic).
    if !(-EXTENT_M..=EXTENT_M).contains(&north)
        || !(0.0..=EXTENT_M * EXTENT_M).contains(&(east * east + north * north))
    {
        return None;
    }
    Some(Local {
        east_m: east,
        north_m: north,
    })
}

/// The plane back to degrees: the exact inverse of [`to_local`]'s formulas, for a position in the
/// plane's own extent. `None` for a non-finite input or a point whose distance from the origin
/// exceeds [`EXTENT_M`], so a position it gives is one [`to_local`] would accept.
pub fn to_geo(p: &Plane, l: Local) -> Option<Geo> {
    // The range below also refuses a non-finite input. The guards stay as the first thing said,
    // one per coordinate.
    if !l.east_m.is_finite() {
        return None;
    }
    if !l.north_m.is_finite() {
        return None;
    }
    if !(0.0..=EXTENT_M * EXTENT_M).contains(&(l.east_m * l.east_m + l.north_m * l.north_m)) {
        return None;
    }
    let north0 = l.north_m - p.half_curv * l.east_m * l.east_m;
    let dlat = north0 / p.m_per_deg_lat;
    let dlat_rad = dlat * (core::f64::consts::PI / 180.0);
    let dlon = l.east_m / (p.m_per_deg_lon * (1.0 - p.tan_lat0 * dlat_rad));
    let geo = Geo {
        lat_deg: p.lat0_deg + dlat,
        lon_deg: p.lon0_deg + dlon,
    };
    if !geo.lat_deg.is_finite() {
        return None;
    }
    if !geo.lon_deg.is_finite() {
        return None;
    }
    Some(geo)
}

/// Map true east/north ground velocity at `g` to the airport plane's coordinate derivative.
/// Position and velocity must use the same coordinate frame when an airport-plane axis is applied.
pub fn true_velocity_to_local(p: &Plane, g: Geo, east_mps: f64, north_mps: f64) -> Option<Local> {
    let local = to_local(p, g)?;
    if !east_mps.is_finite() || !north_mps.is_finite() || !(-90.0..=90.0).contains(&g.lat_deg) {
        return None;
    }
    let ellipsoid = wgs84();
    let a = ellipsoid.equatorial_radius();
    let flattening = ellipsoid.flattening();
    let eccentricity_sq = flattening * (2.0 - flattening);
    let latitude_rad = g.lat_deg.to_radians();
    let (sin_latitude, cos_latitude) = oa_math::sin_cos(latitude_rad);
    let denominator = 1.0 - eccentricity_sq * sin_latitude * sin_latitude;
    if !(denominator.is_finite() && denominator > 0.0 && cos_latitude > 0.0) {
        return None;
    }
    let root = oa_ieee::sqrt(denominator);
    let prime_vertical = a / root;
    let meridional = a * (1.0 - eccentricity_sq) / (denominator * root);
    let radians_per_second_north = north_mps / meridional;
    let radians_per_second_east = east_mps / (prime_vertical * cos_latitude);
    let degrees_per_radian = 180.0 / core::f64::consts::PI;
    let latitude_delta_rad = (g.lat_deg - p.lat0_deg).to_radians();
    let longitude_delta_deg = short_longitude_delta_degrees(g.lon_deg - p.lon0_deg);
    let east_factor = 1.0 - p.tan_lat0 * latitude_delta_rad;
    let east_mps = p.m_per_deg_lon
        * (radians_per_second_east * degrees_per_radian * east_factor
            - longitude_delta_deg * p.tan_lat0 * radians_per_second_north);
    let north_mps = p.m_per_deg_lat * radians_per_second_north * degrees_per_radian
        + 2.0 * p.half_curv * local.east_m * east_mps;
    if east_mps.is_finite() && north_mps.is_finite() {
        Some(Local {
            east_m: east_mps,
            north_m: north_mps,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::short_longitude_delta_degrees;

    #[test]
    fn longitude_delta_wrap_preserves_endpoints_and_wraps_just_outside() {
        assert_eq!(short_longitude_delta_degrees(180.0), 180.0);
        assert_eq!(short_longitude_delta_degrees(-180.0), -180.0);
        assert_eq!(short_longitude_delta_degrees(180.001), -179.999);
        assert_eq!(short_longitude_delta_degrees(-180.001), 179.999);
    }
}
