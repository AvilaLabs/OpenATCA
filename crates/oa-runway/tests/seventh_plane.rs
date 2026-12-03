//! Seventh-train closers for the plane inverse.
#![allow(clippy::unwrap_used)]

use oa_runway::plane::{plane_new, to_geo, Local};

// REQ: OA-DSP-130
#[test]
fn to_geo_refuses_every_non_finite_coordinate() {
    let p = plane_new(41.98, -87.9).unwrap();
    for (east_m, north_m) in [
        (f64::NAN, 0.0),
        (0.0, f64::NAN),
        (f64::INFINITY, 0.0),
        (0.0, f64::NEG_INFINITY),
        (f64::NAN, f64::INFINITY),
        (f64::INFINITY, f64::NEG_INFINITY),
    ] {
        assert!(
            to_geo(&p, Local { east_m, north_m }).is_none(),
            "{east_m} {north_m}"
        );
    }
    assert!(to_geo(
        &p,
        Local {
            east_m: 1.0,
            north_m: 1.0
        }
    )
    .is_some());
}
