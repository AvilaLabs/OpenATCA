//! A seeded sweep of 20 000 synthetic aircraft and plots against a reference written separately:
//! WGS-84 Earth-centred vectors with axes built by cross products, standard-library maths.
//!
//! The reference and the crate use the same model (a tangent-plane carry by the velocity, the
//! straight line from the site resolved on the site's east, north and up axes), so the sweep
//! checks the arithmetic and the frames, not the model. Stated tolerances: 1e-6 m in range and
//! 1e-9 rad in azimuth, 1e-9 relative in the bounds.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use core::f64::consts::{PI, TAU};
use oa_adsb_check::*;

const A: f64 = 6_378_137.0;
const F: f64 = 1.0 / 298.257_223_563;
const COUNT: usize = 20_000;

struct Rng(u64);

impl Rng {
    fn step(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 11
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        self.step() as f64 / (1_u64 << 53) as f64
    }

    fn between(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

type V3 = [f64; 3];

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit_vec(a: V3) -> V3 {
    let n = dot(a, a).sqrt();
    [a[0] / n, a[1] / n, a[2] / n]
}

fn ecef(lat: f64, lon: f64, h: f64) -> V3 {
    let e2 = F * (2.0 - F);
    let (p, l) = (lat.to_radians(), lon.to_radians());
    let n = A / (1.0 - e2 * p.sin() * p.sin()).sqrt();
    [
        (n + h) * p.cos() * l.cos(),
        (n + h) * p.cos() * l.sin(),
        (n * (1.0 - e2) + h) * p.sin(),
    ]
}

/// East, north and up unit vectors from the geodetic normal and the polar axis.
fn axes(lat: f64, lon: f64) -> (V3, V3, V3) {
    let (p, l) = (lat.to_radians(), lon.to_radians());
    let up = [p.cos() * l.cos(), p.cos() * l.sin(), p.sin()];
    let east = unit_vec(cross([0.0, 0.0, 1.0], up));
    let north = cross(up, east);
    (east, north, up)
}

/// Range, azimuth in `[0, 2 pi)` and ground range.
fn reference(site: V3, target: V3, carry: (f64, f64)) -> (f64, f64, f64) {
    let (te, tn, _) = axes(target[0], target[1]);
    let t0 = ecef(target[0], target[1], target[2]);
    let t = [
        t0[0] + carry.0 * te[0] + carry.1 * tn[0],
        t0[1] + carry.0 * te[1] + carry.1 * tn[1],
        t0[2] + carry.0 * te[2] + carry.1 * tn[2],
    ];
    let s = ecef(site[0], site[1], site[2]);
    let d = [t[0] - s[0], t[1] - s[1], t[2] - s[2]];
    let (e, n, u) = axes(site[0], site[1]);
    let (de, dn, du) = (dot(d, e), dot(d, n), dot(d, u));
    let ground = (de * de + dn * dn).sqrt();
    let az = de.atan2(dn).rem_euclid(TAU);
    ((ground * ground + du * du).sqrt(), az, ground)
}

fn wrap(d: f64) -> f64 {
    if d > PI {
        d - TAU
    } else if d < -PI {
        d + TAU
    } else {
        d
    }
}

#[test]
fn twenty_thousand_aircraft_against_the_separate_reference() {
    let mut rng = Rng(0x0AD5_B202_6001);
    let mut cfg = config();
    cfg.max_age_ns = 30 * SEC;
    let k = RADIUS_95_PER_SIGMA;
    let (mut range_in, mut range_out, mut az_in, mut az_out) = (0, 0, 0, 0);
    let (mut both_in, mut ambiguous) = (0, 0);
    let mut moving = 0;
    let mut from_plot_height = 0;
    for n in 0..COUNT {
        let site_lat = rng.between(-60.0, 60.0);
        let site_lon = rng.between(-179.0, 179.0);
        let site_h = rng.between(0.0, 1500.0);
        let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
        let lat = site_lat + sign * rng.between(0.05, 2.5);
        let mut lon = site_lon + rng.between(-2.5, 2.5);
        if lon > 180.0 {
            lon -= 360.0;
        } else if lon < -180.0 {
            lon += 360.0;
        }
        let alt_ft = rng.between(0.0, 45_000.0);
        let has_velocity = rng.unit() < 0.5;
        let (velocity, dt_s) = if has_velocity {
            moving += 1;
            (
                Some(Velocity {
                    east_mps: rng.between(-300.0, 300.0),
                    north_mps: rng.between(-300.0, 300.0),
                }),
                rng.between(-20.0, 20.0),
            )
        } else {
            (None, rng.between(-4.0, 4.0))
        };
        let plot_ns = (T0 as i64 + (dt_s * 1e9).round() as i64) as u64;
        let report_altitude = rng.unit() < 0.7;
        let plot_height = if report_altitude {
            (rng.unit() < 0.5).then(|| rng.between(0.0, 45_000.0))
        } else {
            from_plot_height += 1;
            Some(alt_ft)
        };
        let radius = rng.between(5.0, 1500.0);
        let range_sigma = rng.between(10.0, 150.0);
        let az_sigma = rng.between(2.0e-4, 3.0e-3);
        let range_bias = rng.between(0.0, 50.0);
        let az_bias = rng.between(0.0, 1.0e-3);
        let report = Report {
            address: (n as u32) & MAX_ADDRESS,
            time_ns: T0,
            latitude_deg: lat,
            longitude_deg: lon,
            altitude_ft: report_altitude.then_some(alt_ft),
            velocity,
            radius_95_m: Some(radius),
        };
        // The reference's age is the integer difference of the times, as the crate takes it.
        let age_s = (plot_ns as i64 - T0 as i64) as f64 / 1e9;
        let carry = velocity.map_or((0.0, 0.0), |v| (v.east_mps * age_s, v.north_mps * age_s));
        let (ref_range, ref_az, ground) = reference(
            [site_lat, site_lon, site_h],
            [lat, lon, alt_ft * 0.3048],
            carry,
        );
        // The bounds, from the formulas written out again.
        let s = radius / k;
        let ref_range_bound = 3.0 * (range_sigma * range_sigma + s * s).sqrt() + range_bias;
        let t = (s / ground).min(PI);
        let ref_az_bound = 3.0 * (az_sigma * az_sigma + t * t).sqrt() + az_bias;
        let range_m = (ref_range + rng.between(-1.0, 1.0) * 1.5 * ref_range_bound).max(1.0);
        let off = rng.between(-1.0, 1.0) * 1.5 * ref_az_bound;
        let mut az = (ref_az + off).rem_euclid(TAU);
        if az >= TAU {
            az = 0.0;
        }
        let plot = Plot {
            site_latitude_deg: site_lat,
            site_longitude_deg: site_lon,
            site_height_m: site_h,
            time_ns: plot_ns,
            range_m,
            azimuth_rad: az,
            height_ft: plot_height,
            range_sigma_m: range_sigma,
            azimuth_sigma_rad: az_sigma,
            range_bias_bound_m: range_bias,
            azimuth_bias_bound_rad: az_bias,
        };
        let r = residual(&report, &plot, &cfg).unwrap_or_else(|e| panic!("aircraft {n}: {e:?}"));

        assert!(
            (r.predicted_range_m - ref_range).abs() <= 1e-6,
            "aircraft {n}"
        );
        assert!(
            wrap(r.predicted_azimuth_rad - ref_az).abs() <= 1e-9,
            "aircraft {n}"
        );
        let ref_range_diff = range_m - ref_range;
        let ref_az_diff = wrap(az - ref_az);
        assert!(
            (r.range_diff_m - ref_range_diff).abs() <= 1e-6,
            "aircraft {n}"
        );
        assert!(
            wrap(r.azimuth_diff_rad - ref_az_diff).abs() <= 1e-9,
            "aircraft {n}"
        );
        assert!(
            (r.range_bound_m - ref_range_bound).abs() <= 1e-9 * ref_range_bound,
            "aircraft {n}"
        );
        assert!(
            (r.azimuth_bound_rad - ref_az_bound).abs() <= 1e-9 * ref_az_bound,
            "aircraft {n}"
        );
        assert!((r.position_sigma_m - s).abs() <= 1e-12 * s, "aircraft {n}");
        assert!(r.azimuth_diff_rad.abs() <= PI);

        // The flags follow the reference except within the tolerance of a bound.
        let range_margin = (ref_range_diff.abs() - ref_range_bound).abs();
        let az_margin = (ref_az_diff.abs() - ref_az_bound).abs();
        if range_margin > 1e-6 {
            assert_eq!(
                r.range_inside,
                ref_range_diff.abs() <= ref_range_bound,
                "aircraft {n}"
            );
        } else {
            ambiguous += 1;
        }
        if az_margin > 1e-9 {
            assert_eq!(
                r.azimuth_inside,
                ref_az_diff.abs() <= ref_az_bound,
                "aircraft {n}"
            );
        } else {
            ambiguous += 1;
        }
        assert_eq!(r.inside(), r.range_inside && r.azimuth_inside);
        if r.range_inside {
            range_in += 1;
        } else {
            range_out += 1;
        }
        if r.azimuth_inside {
            az_in += 1;
        } else {
            az_out += 1;
        }
        if r.inside() {
            both_in += 1;
        }
    }
    // The offsets are 1.5 bounds wide, so a third of the plots should be outside in each axis.
    assert!(
        range_in >= 10_000 && range_out >= 5_000,
        "range {range_in} in, {range_out} out"
    );
    assert!(
        az_in >= 10_000 && az_out >= 5_000,
        "azimuth {az_in} in, {az_out} out"
    );
    assert!(
        (6_000..=COUNT - 8_000).contains(&both_in),
        "{both_in} inside both"
    );
    assert!(
        ambiguous <= 5,
        "{ambiguous} flags within the tolerance of a bound"
    );
    assert!((9_000..=11_000).contains(&moving), "{moving} moving");
    assert!(
        from_plot_height >= 5_000,
        "{from_plot_height} used the plot height"
    );
}
