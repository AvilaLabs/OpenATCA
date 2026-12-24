#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

#[path = "common/route_model.rs"]
mod route_model;
use route_model::*;

use oa_airspace::core::model;
use oa_airspace::core::route::FixIdentity;
use oa_airspace::shell::route_parse::{resolve_icao_item15, Item15Reject, MagneticVariationSource};

fn identity(ident: &str, region: &str, kind: u8) -> FixIdentity {
    FixIdentity {
        ident: label(ident),
        region: label(region),
        scope: label(""),
        class: model::point_kind::class(kind),
    }
}

// REQ: OA-NAM-038
#[test]
fn item15_airway_enumeration_expands_source_legs_and_refuses_unknown_endpoints() {
    let mut m = fixture();
    let a = point(&mut m, "A", "K1", model::point_kind::FIX, 100, 200);
    let b = point(&mut m, "B", "K1", model::point_kind::FIX, 200, 300);
    let c = point(&mut m, "C", "K1", model::point_kind::FIX, 300, 400);
    airway(&mut m, a, b, c);
    let elements = ["A".to_owned(), "J12".to_owned(), "C".to_owned()];
    let result = resolve_icao_item15(&m, &elements, Some(9000), "KAAA", "KBBB", &[]).unwrap();
    assert_eq!(result.route.len, 3);
    assert_eq!(result.route.ident.get(1), Some(&label("B")));
    let bad = ["A".to_owned(), "J12".to_owned(), "NOPE".to_owned()];
    assert_eq!(
        resolve_icao_item15(&m, &bad, Some(9000), "KAAA", "KBBB", &[]),
        Err(Item15Reject::UnknownPoint)
    );
    assert_eq!(
        resolve_icao_item15(&m, &elements, Some(6500), "KAAA", "KBBB", &[]),
        Err(Item15Reject::AltitudeBelowMea)
    );
    assert_eq!(
        resolve_icao_item15(
            &m,
            &["A/A070".into(), "J12".into(), "C".into()],
            None,
            "KAAA",
            "KBBB",
            &[]
        )
        .unwrap()
        .route
        .len,
        3
    );
    assert_eq!(
        resolve_icao_item15(
            &m,
            &["A/A050".into(), "J12".into(), "C".into()],
            None,
            "KAAA",
            "KBBB",
            &[]
        ),
        Err(Item15Reject::AltitudeBelowMea)
    );
    let mut duplicate_context = fixture();
    let selected = point(
        &mut duplicate_context,
        "A",
        "K1",
        model::point_kind::FIX,
        100,
        200,
    );
    point(
        &mut duplicate_context,
        "A",
        "K2",
        model::point_kind::FIX,
        101,
        201,
    );
    let middle = point(
        &mut duplicate_context,
        "B",
        "K1",
        model::point_kind::FIX,
        200,
        300,
    );
    let end = point(
        &mut duplicate_context,
        "C",
        "K1",
        model::point_kind::FIX,
        300,
        400,
    );
    airway(&mut duplicate_context, selected, middle, end);
    let selected_route = resolve_icao_item15(
        &duplicate_context,
        &elements,
        Some(9000),
        "KAAA",
        "KBBB",
        &[],
    )
    .unwrap();
    assert_eq!(selected_route.route.region.first(), Some(&label("K1")));
}

// REQ: OA-NAM-038
#[test]
fn item15_preserves_full_identity_and_refuses_direct_ambiguity() {
    let mut m = fixture();
    point(&mut m, "DUP", "K1", model::point_kind::FIX, 100, 200);
    point(&mut m, "DUP", "K1", model::point_kind::FIX, 101, 201);
    let elements = ["DUP".to_owned()];
    assert_eq!(
        resolve_icao_item15(&m, &elements, Some(10000), "KAAA", "KBBB", &[]),
        Err(Item15Reject::AmbiguousPoint)
    );
}

// REQ: OA-NAM-038
#[test]
fn item15_selects_cifp_sid_by_departure_airport_and_expands_its_route() {
    let mut m = fixture();
    let airport = point(&mut m, "KAAA", "K1", model::point_kind::AIRPORT, 0, 0);
    let first = point(
        &mut m,
        "SIDIF",
        "K1",
        model::point_kind::TERMINAL_WAYPOINT,
        100,
        200,
    );
    let last = point(
        &mut m,
        "SIDTF",
        "K1",
        model::point_kind::TERMINAL_WAYPOINT,
        300,
        400,
    );
    sid(&mut m, airport, first, last);
    let elements = ["SIDTF".to_owned()];
    let result = resolve_icao_item15(&m, &elements, Some(9000), "KAAA", "KBBB", &[]).unwrap();
    assert_eq!(result.route.len, 2);
    assert_eq!(result.route.ident.first(), Some(&label("SIDIF")));
    assert_eq!(
        result.route.procedure_kind.first(),
        Some(&model::proc_kind::SID)
    );
}

// REQ: OA-NAM-038
#[test]
fn bearing_distance_needs_explicit_variation_and_retains_source_provenance() {
    let mut m = fixture();
    let reference_row = point(&mut m, "REF", "K1", model::point_kind::FIX, 0, 0);
    let reference = identity("REF", "K1", model::point_kind::FIX);
    let origin = oa_geo::LatLon::new(0.0, 0.0).unwrap();
    let dest = oa_geo::wgs84()
        .direct(origin, 91.0, 18520.0)
        .unwrap()
        .position;
    let target = point(
        &mut m,
        "TARGET",
        "K1",
        model::point_kind::FIX,
        oa_airspace::core::geom::deg_to_e7(dest.lat()).unwrap(),
        oa_airspace::core::geom::deg_to_e7(dest.lon()).unwrap(),
    );
    let _ = (reference_row, target);
    let elements = ["REF090010".to_owned()];
    assert_eq!(
        resolve_icao_item15(&m, &elements, Some(10000), "KAAA", "KBBB", &[]),
        Err(Item15Reject::MissingVariation)
    );
    let variation = MagneticVariationSource {
        reference,
        variation_cdeg: 100,
        epoch: Some("202611".to_owned()),
        document: "synthetic source row".to_owned(),
        locator: "row-1".to_owned(),
    };
    let result =
        resolve_icao_item15(&m, &elements, Some(10000), "KAAA", "KBBB", &[variation]).unwrap();
    assert_eq!(result.route.len, 1);
    assert_eq!(
        result
            .bearing_distance
            .first()
            .map(|e| e.bearing_magnetic_deg),
        Some(90)
    );
    assert_eq!(
        result.bearing_distance.first().map(|e| e.variation_cdeg),
        Some(100)
    );
    assert_eq!(
        result
            .bearing_distance
            .first()
            .and_then(|e| e.epoch.as_deref()),
        Some("202611")
    );
}

// REQ: OA-NAM-038
#[test]
fn item15_parses_high_levels_metric_and_cruise_climb_without_saturation() {
    let mut m = fixture();
    point(&mut m, "FIX", "K1", model::point_kind::FIX, 100, 200);
    for (token, expected) in [
        ("FIX/F600", Some(60_000)),
        ("FIX/S0840", Some(27_560)),
        ("FIX/M0840", Some(27_560)),
        ("FIX/M090F350", Some(35_000)),
        ("C/FIX/N0120F350PLUS", Some(35_000)),
        ("C/FIX/N0120PLUS", None),
    ] {
        let result =
            resolve_icao_item15(&m, &[token.to_owned()], Some(10000), "KAAA", "KBBB", &[]).unwrap();
        assert_eq!(result.route.len, 1);
        assert_eq!(result.initial_level_ft, Some(10000));
        assert_eq!(
            result
                .level_changes
                .first()
                .map(|change| change.altitude_ft),
            expected
        );
    }
    assert_eq!(
        resolve_icao_item15(
            &m,
            &["FIX/A999".to_owned()],
            Some(10000),
            "KAAA",
            "KBBB",
            &[]
        ),
        Err(Item15Reject::MalformedGroup)
    );
}

// REQ: OA-RTE-003
#[test]
fn item15_unknown_airway_and_airway_gap_refuse_without_partial_route() {
    let mut m = fixture();
    let a = point(&mut m, "A", "K1", model::point_kind::FIX, 100, 200);
    let b = point(&mut m, "B", "K1", model::point_kind::FIX, 200, 300);
    let c = point(&mut m, "C", "K1", model::point_kind::FIX, 300, 400);
    airway(&mut m, a, b, c);
    assert_eq!(
        resolve_icao_item15(
            &m,
            &["A".into(), "J99".into(), "C".into()],
            Some(9000),
            "KAAA",
            "KBBB",
            &[]
        ),
        Err(Item15Reject::UnknownAirway)
    );
    model::bit_set(&mut m.airway_legs.gap, 0, true);
    assert_eq!(
        resolve_icao_item15(
            &m,
            &["A".into(), "J12".into(), "C".into()],
            Some(9000),
            "KAAA",
            "KBBB",
            &[]
        ),
        Err(Item15Reject::Discontinuity)
    );
}
