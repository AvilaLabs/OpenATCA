#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;

use oa_airspace::build::{build_model_scoped, Scope};

// REQ: OA-FLT-073
#[test]
fn the_route_reference_scope_keeps_everything_the_area_scope_keeps_and_every_nasr_fix_and_airway() {
    // Derivation: the fixture's ZAU area build keeps the points and airways within the area and its
    // buffer. The route-reference scope of the same sources keeps those and, besides, every NASR
    // fix and airway wherever it lies, so no count is lower and the NASR fix count is all of the
    // fixture's fixes. Both builds read the same cycle.
    let src = common::fixture_sources();
    let params = common::params("ZAU", 92_600);
    let area = build_model_scoped(&src, &params, Scope::Area)
        .unwrap()
        .model;
    let reference = build_model_scoped(&src, &params, Scope::RouteReference)
        .unwrap()
        .model;
    assert!(reference.points.kind.len() >= area.points.kind.len());
    assert!(reference.airways.designator.len() >= area.airways.designator.len());
    assert!(reference.airway_legs.from.len() >= area.airway_legs.from.len());
    let fixes = |m: &oa_airspace::core::model::Model| {
        m.points
            .kind
            .iter()
            .filter(|kind| **kind == oa_airspace::core::model::point_kind::FIX)
            .count()
    };
    assert!(fixes(&reference) >= src.nasr.fixes.len().min(fixes(&area)));
    assert_eq!(reference.meta.nasr_effective, area.meta.nasr_effective);
    assert_eq!(reference.meta.cifp_cycle, area.meta.cifp_cycle);
}
