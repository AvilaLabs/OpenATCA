//! Seventh-train mutant closers for the converging-runway geometry: the reach limit and the
//! distance it is measured with (OA-FLT-064).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{distance, geometry, ApproachSpec, PairMode, PairSpec};
use oa_runway::plane::Local;

fn approach(lat_e7: i32, length_m: u32, half_width_m: u32) -> ApproachSpec {
    ApproachSpec {
        name: *b"28R\0\0\0\0\0",
        lat_e7,
        lon_e7: -879_000_000,
        course_mdeg: 270_000,
        length_m,
        half_width_m,
        floor_ft: -2000,
        ceiling_ft: 60_000,
    }
}

fn pair(lat_a: i32, lat_b: i32, length_m: u32, half_width_m: u32) -> PairSpec {
    PairSpec {
        approaches: [
            approach(lat_a, length_m, half_width_m),
            approach(lat_b, length_m, half_width_m),
        ],
        mode: PairMode::Tie,
    }
}

// REQ: OA-FLT-064
// Derivation: the distance of a local point from the plane origin, 3 and 4 metres, is 5; 6 and 8
// is 10; the origin is 0.
#[test]
fn the_distance_is_the_euclidean_norm() {
    let at = |east_m, north_m| distance(Local { east_m, north_m });
    assert_eq!(at(3.0, 4.0), 5.0);
    assert_eq!(at(-6.0, 8.0), 10.0);
    assert_eq!(at(0.0, 0.0), 0.0);
}

// REQ: OA-FLT-064
// Derivation: both references at one point put the plane there, distance 0, so the reach is the
// length plus the half width: 19500 + 500 = 20000 m, the plane's extent, is kept; one metre more is
// refused.
#[test]
fn a_region_reaching_exactly_the_planes_extent_is_kept_and_one_metre_more_is_refused() {
    let lat = 419_500_000;
    assert!(geometry(0, &pair(lat, lat, 19_500, 500)).is_ok());
    assert!(geometry(0, &pair(lat, lat, 19_501, 500)).is_err());
    assert!(geometry(0, &pair(lat, lat, 19_500, 501)).is_err());
    let e = geometry(0, &pair(lat, lat, 19_501, 500)).err().unwrap();
    assert!(e.contains("crda pair 1 approach 28R reaches"), "{e}");
}

// REQ: OA-FLT-064
// Derivation: references 0.27 degrees of latitude apart (about 30.0 km) are each about 15.0 km from
// the midpoint; 15.0 + 4.9 = 19.9 km fits and 15.0 + 5.1 = 20.1 km does not, so the distance of
// the reference from the midpoint counts toward the reach.
#[test]
fn the_reach_adds_the_distance_of_the_reference_from_the_midpoint() {
    let (a, b) = (418_650_000, 421_350_000);
    assert!(geometry(0, &pair(a, b, 4_900, 0)).is_ok());
    assert!(geometry(0, &pair(a, b, 5_100, 0)).is_err());
}
