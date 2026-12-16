//! Shared helpers: points, a policy, an inverse distance, and a seeded generator.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_geo::{wgs84, LatLon};
use oa_route_conform::*;

pub const SEC: i64 = 1_000_000_000;

pub fn ll(lat: f64, lon: f64) -> LatLon {
    LatLon::new(lat, lon).unwrap()
}

pub fn policy() -> Policy {
    Policy {
        lateral_limit_m: 100.0,
        raise_after: 2,
        clear_after: 2,
        max_gap_ns: 60 * SEC,
    }
}

pub fn conformer() -> RouteConformer {
    RouteConformer::new(policy()).unwrap()
}

/// The geodesic distance in metres between two points, from `oa-geo` directly.
pub fn dist(a: LatLon, b: LatLon) -> f64 {
    wgs84().inverse(a, b).unwrap().distance_m
}

/// The route along the equator from longitude 0 to 1 degree (about 111 km).
pub fn equator() -> [LatLon; 2] {
    [ll(0.0, 0.0), ll(0.0, 1.0)]
}

/// A position `lat` degrees off the equator route, half way along it. Its distance to the route
/// is the meridian arc from the equator, `dist(ll(0.0, 0.5), ll(lat, 0.5))`.
pub fn off(lat: f64) -> LatLon {
    ll(lat, 0.5)
}

pub fn input<'a>(t_s: i64, pos: LatLon, route: &'a [LatLon]) -> Input<'a> {
    Input {
        time_ns: t_s * SEC,
        position: Some(pos),
        r95_m: Some(0.0),
        route,
        route_version: 1,
        route_doubtful: false,
        after_vectors: &[],
    }
}

/// SplitMix64.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[lo, hi)`.
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        let u = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        lo + (hi - lo) * u
    }
}
