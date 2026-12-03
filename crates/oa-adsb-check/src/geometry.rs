//! The slant range and azimuth of a target seen from a site, on the WGS-84 ellipsoid.
//!
//! Both points go to Earth-centred coordinates; the line from the site to the target is then
//! resolved on the site's east, north and up axes. The ellipsoid constants come from `oa-geo`.

use core::f64::consts::TAU;

/// A geodetic position. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Geodetic {
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Height above the ellipsoid, metres.
    pub height_m: f64,
}

/// What a site would measure of a target. Plain data.
#[derive(Debug, Clone, Copy, PartialEq)]
// A7.2: cold struct, size guard waived
pub struct Prediction {
    /// Straight-line distance, metres.
    pub range_m: f64,
    /// Clockwise from true north, radians in `[0, 2*pi)`.
    pub azimuth_rad: f64,
    /// Distance in the site's horizontal plane, metres.
    pub ground_m: f64,
}

#[derive(Clone, Copy)]
// A7.2: cold struct, size guard waived
struct V {
    x: f64,
    y: f64,
    z: f64,
}

// A7.2: cold struct, size guard waived
struct Frame {
    east: V,
    north: V,
    up: V,
}

fn dot(a: V, b: V) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn sub(a: V, b: V) -> V {
    V {
        x: a.x - b.x,
        y: a.y - b.y,
        z: a.z - b.z,
    }
}

fn add_scaled(a: V, d: V, s: f64) -> V {
    V {
        x: a.x + s * d.x,
        y: a.y + s * d.y,
        z: a.z + s * d.z,
    }
}

fn frame(lat_deg: f64, lon_deg: f64) -> Frame {
    let (sp, cp) = oa_math::sin_cos(lat_deg.to_radians());
    let (sl, cl) = oa_math::sin_cos(lon_deg.to_radians());
    Frame {
        east: V {
            x: -sl,
            y: cl,
            z: 0.0,
        },
        north: V {
            x: -sp * cl,
            y: -sp * sl,
            z: cp,
        },
        up: V {
            x: cp * cl,
            y: cp * sl,
            z: sp,
        },
    }
}

/// Earth-centred coordinates of a geodetic position, for the ellipsoid `a` (equatorial radius)
/// and `e2` (first eccentricity squared).
fn ecef(p: Geodetic, a: f64, e2: f64) -> V {
    let (sp, cp) = oa_math::sin_cos(p.lat_deg.to_radians());
    let (sl, cl) = oa_math::sin_cos(p.lon_deg.to_radians());
    let n = a / oa_ieee::sqrt(1.0 - e2 * sp * sp);
    V {
        x: (n + p.height_m) * cp * cl,
        y: (n + p.height_m) * cp * sl,
        z: (n * (1.0 - e2) + p.height_m) * sp,
    }
}

/// The compass angle of an east and a north component, in `[0, 2*pi)`.
fn azimuth(east: f64, north: f64) -> f64 {
    let az = oa_math::atan2(east, north);
    // The sign bit, so that -0.0 also takes the wrapped branch (to 0.0) and no comparison sits
    // on the boundary.
    if oa_math::is_sign_negative_canon_f64(az) {
        let wrapped = az + TAU;
        // A tiny negative angle can round up to exactly 2*pi.
        if wrapped >= TAU {
            0.0
        } else {
            wrapped
        }
    } else {
        az
    }
}

/// The range and azimuth from `site` to `target` after the target moves `east_north_m` metres
/// along its own local east and north axes. Every input must be finite and in range.
pub fn predict(site: Geodetic, target: Geodetic, east_north_m: (f64, f64)) -> Prediction {
    let ellipsoid = oa_geo::wgs84();
    let a = ellipsoid.equatorial_radius();
    let f = ellipsoid.flattening();
    let e2 = f * (2.0 - f);
    let site_frame = frame(site.lat_deg, site.lon_deg);
    let target_frame = frame(target.lat_deg, target.lon_deg);
    let moved = add_scaled(
        add_scaled(ecef(target, a, e2), target_frame.east, east_north_m.0),
        target_frame.north,
        east_north_m.1,
    );
    let d = sub(moved, ecef(site, a, e2));
    let east = dot(d, site_frame.east);
    let north = dot(d, site_frame.north);
    let ground = oa_math::hypot(east, north);
    Prediction {
        range_m: oa_math::hypot(ground, dot(d, site_frame.up)),
        azimuth_rad: azimuth(east, north),
        ground_m: ground,
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    // REQ: OA-TRK-425
    #[test]
    fn azimuth_quadrants() {
        let half_pi = core::f64::consts::FRAC_PI_2;
        assert_eq!(azimuth(0.0, 1.0), 0.0);
        assert!(!oa_math::is_sign_negative_canon_f64(azimuth(-0.0, 1.0)));
        assert!((azimuth(1.0, 0.0) - half_pi).abs() < 1e-14);
        assert!((azimuth(0.0, -1.0) - 2.0 * half_pi).abs() < 1e-14);
        assert!((azimuth(-1.0, 0.0) - 3.0 * half_pi).abs() < 1e-14);
    }

    // REQ: OA-TRK-425
    #[test]
    fn a_tiny_negative_angle_never_gives_two_pi() {
        // atan2(-1e-300, 1.0) is -1e-300; adding 2*pi rounds to exactly 2*pi.
        let az = azimuth(-1e-300, 1.0);
        assert_eq!(az, 0.0);
        let az = azimuth(-1e-10, 1.0);
        assert!(az < TAU && az > 6.0);
    }
}
