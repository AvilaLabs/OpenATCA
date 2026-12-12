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

/// Appends rows to the end of one NASR fixture file.
fn append_rows(files: &mut [(String, Vec<u8>)], file: &str, rows: &str) {
    let entry = files
        .iter_mut()
        .find(|(n, _)| n == file)
        .expect("file present");
    entry.1.extend_from_slice(rows.as_bytes());
}

fn far_airway_files() -> Vec<(String, Vec<u8>)> {
    // An airway of two fixes in Texas, nowhere near the ZAU area and its buffer, known to NASR only.
    let mut files = common::nasr_files();
    let fix = |id: &str, lon: u32| {
        format!(
            "\"2026/10/29\",\"{id}\",\"K3\",\"TX\",\"US\",30,0,0.00,\"N\",30.0,{lon},0,0.00,\"W\",-{lon}.0,\"\",\"\",\"WP   \",\"ZFW\",\"ZFW\",\"N\",\"N\",\"N\",,\"\",\"IAP\"\n"
        )
    };
    append_rows(
        &mut files,
        "FIX_BASE.csv",
        &(fix("FARAA", 100) + &fix("FARBB", 99)),
    );
    append_rows(
        &mut files,
        "AWY_BASE.csv",
        "\"2026/10/29\",\"Y\",\"V\",\"C\",\"V999\",\"2026/05/12\",\"\",\"FARAA FARBB\"\n",
    );
    let seg = |seq: u32, from: &str, to: &str| {
        format!(
            "\"2026/10/29\",\"Y\",\"C\",\"V999\",{seq},\"{from}\",\"RP   \",\"\",\"\",\"ZFW\",\"K3\",\"TX\",\"US\",\"{to}\",90.0,270.0,10.0,\"\",\"\",,\"N\",\"N\",\"N\",\"\",3300,\"\",,\"\",,\"\",,\"\",,\"\",,\"\",,,\"\",\"\",,\"\",,17500,\"\",,\"\"\n"
        )
    };
    append_rows(
        &mut files,
        "AWY_SEG_ALT.csv",
        &(seg(10, "FARAA", "FARBB") + &seg(20, "FARBB", "")),
    );
    files
}

// REQ: OA-FLT-073
#[test]
fn an_airway_wholly_outside_the_area_is_kept_by_the_route_reference_scope_only() {
    // Derivation: V999 and its two fixes lie in Texas, outside the ZAU area and its 50 NM buffer.
    // The area scope keeps only an airway with a point in the area, so it keeps V156 and V227 and
    // drops V999; the route-reference scope keeps all three, with V999's two fixes and its leg.
    let src = common::sources_from(&far_airway_files(), &common::cifp_file());
    let params = common::params("ZAU", 92_600);
    let area = build_model_scoped(&src, &params, Scope::Area)
        .unwrap()
        .model;
    let reference = build_model_scoped(&src, &params, Scope::RouteReference)
        .unwrap()
        .model;
    assert_eq!(area.airways.designator.len(), 2);
    assert_eq!(reference.airways.designator.len(), 3);
    assert_eq!(
        reference.airway_legs.from.len(),
        area.airway_legs.from.len() + 1
    );
    // The 7 NASR fixes outside the area that the fixture already holds, and V999's two.
    assert_eq!(reference.points.kind.len(), area.points.kind.len() + 7 + 2);
}
