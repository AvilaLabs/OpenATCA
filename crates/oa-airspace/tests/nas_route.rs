#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_airspace::core::model::{self, AirwayLegIx, LegIx, Meta, RouteIx, Span, StrIx};
use oa_airspace::core::route::Label;
use oa_airspace::shell::nas_route::{resolve_nas_route, split_nas_route, NasRouteReason};
use oa_airspace::shell::route_parse::{resolve_icao_item15, AmbiguityPolicy, Item15Reject};

fn fixture() -> Model {
    Model {
        meta: Meta {
            nasr_effective: 20261101,
            cifp_cycle: 2611,
            artcc: "TEST".into(),
            buffer_m: 0,
            nasr_sha256: [0; 32],
            cifp_sha256: [0; 32],
        },
        strings: model::StrTable::default(),
        points: model::Points::default(),
        vertices: Vec::new(),
        boundaries: model::Boundaries::default(),
        segments: model::Segments::default(),
        airways: model::Airways::default(),
        airway_legs: model::AirwayLegs::default(),
        procs: model::Procs::default(),
        routes: model::Routes::default(),
        legs: model::Legs::default(),
        preferred_route_state: model::preferred_route_state::UNAVAILABLE,
        preferred_routes: model::PreferredRoutes::default(),
        preferred_route_segments: model::PreferredRouteSegments::default(),
        mora: model::Mora::default(),
        unresolved: model::Unresolved::default(),
        disagreements: model::Disagreements::default(),
        cycle_override: None,
    }
}
use model::Model;

fn intern(m: &mut Model, value: &str) -> StrIx {
    let raw = u32::try_from(m.strings.offsets.len() - 1).unwrap();
    m.strings.text.push_str(value);
    m.strings
        .offsets
        .push(u32::try_from(m.strings.text.len()).unwrap());
    StrIx::new(raw)
}
fn point(m: &mut Model, ident: &str, region: &str, kind: u8, lat: i32, lon: i32) -> model::PointIx {
    let ix = u32::try_from(m.points.kind.len()).unwrap();
    m.points.kind.push(kind);
    m.points.lat.push(lat);
    m.points.lon.push(lon);
    m.points.elev_ft.push(model::ELEV_NONE);
    let ident_ix = intern(m, ident);
    let region_ix = intern(m, region);
    m.points.ident.push(ident_ix);
    m.points.alt_ident.push(StrIx::NONE);
    m.points.region.push(region_ix);
    m.points.scope.push(StrIx::NONE);
    m.points.name.push(StrIx::NONE);
    model::PointIx::new(ix)
}
fn label<const N: usize>(value: &str) -> Label<N> {
    let mut bytes = [0; N];
    bytes[..value.len()].copy_from_slice(value.as_bytes());
    Label {
        bytes,
        len: u8::try_from(value.len()).unwrap(),
    }
}
fn airway(m: &mut Model, a: model::PointIx, b: model::PointIx, c: model::PointIx) {
    let designator = intern(m, "J12");
    m.airways.designator.push(designator);
    m.airways.location.push(b'H');
    m.airways.legs.push(Span {
        start: AirwayLegIx::new(0),
        len: 2,
    });
    m.airway_legs.from.extend([a, b]);
    m.airway_legs.to.extend([b, c]);
    m.airway_legs.mea_ft.extend([6000, 7000]);
    m.airway_legs.mea_opp_ft.extend([8000, 9000]);
    m.airway_legs.gps_mea_ft.extend([5000, 6000]);
    m.airway_legs.mea_dir.extend([model::compass::EAST; 2]);
    m.airway_legs.gps_mea_dir.extend([model::compass::EAST; 2]);
    for _ in 0..2 {
        model::bit_push(&mut m.airway_legs.gap, false);
        model::bit_push(&mut m.airway_legs.signal_gap, false);
        model::bit_push(&mut m.airway_legs.dogleg, false);
    }
}
fn sid(m: &mut Model, airport: model::PointIx, first: model::PointIx, last: model::PointIx) {
    let ident = intern(m, "TEST1");
    m.procs.kind.push(model::proc_kind::SID);
    m.procs.airport.push(airport);
    m.procs.ident.push(ident);
    m.procs.name.push(StrIx::NONE);
    m.procs.routes.push(Span {
        start: RouteIx::new(0),
        len: 1,
    });
    model::bit_push(&mut m.procs.src_nasr, false);
    model::bit_push(&mut m.procs.src_cifp, true);
    model::bit_push(&mut m.procs.coded, true);
    let transition = intern(m, "TRANS");
    m.routes.route_type.push(b'4');
    m.routes.transition.push(transition);
    m.routes.legs.push(Span {
        start: LegIx::new(0),
        len: 2,
    });
    m.legs.fix.extend([first, last]);
    m.legs.center.extend([model::PointIx::NONE; 2]);
    m.legs.path_term.extend([15, 18]);
    m.legs.turn.extend([model::turn::NONE; 2]);
    m.legs.course_mag_cdeg.extend([model::NONE_U16; 2]);
    m.legs.dist_or_time.extend([u32::MAX; 2]);
    m.legs.alt_desc.extend([model::alt_desc::NONE; 2]);
    m.legs.alt1_ft.extend([model::ALT_NONE; 2]);
    m.legs.alt2_ft.extend([model::ALT_NONE; 2]);
    m.legs.speed_kt.extend([model::NONE_U16; 2]);
    model::bit_push(&mut m.legs.dist_is_time, false);
    model::bit_push(&mut m.legs.dist_is_time, false);
}

fn world() -> Model {
    // Derivation: a departure airport KAAA at 0,0 and a fix chain A, B, C on airway J12 (the
    // airway of the item 15 fixtures), a SID TEST1 of the airport ending at SIDTF, and two fixes
    // named DUP, one 0.1 degree (6 NM) north of the airport and one 1 degree (60 NM) north.
    let mut m = fixture();
    point(&mut m, "KAAA", "K1", model::point_kind::AIRPORT, 0, 0);
    let a = point(&mut m, "A", "K1", model::point_kind::FIX, 100, 200);
    let b = point(&mut m, "B", "K1", model::point_kind::FIX, 200, 300);
    let c = point(&mut m, "C", "K1", model::point_kind::FIX, 300, 400);
    airway(&mut m, a, b, c);
    m
}

// REQ: OA-FLT-073
#[test]
fn the_text_is_split_at_its_separators_and_the_time_is_kept_apart() {
    // Derivation: the FAA route string joins elements with '.', writes a direct as '..', marks
    // the departure with './.', may star an airport and ends with '/' and the four-digit time.
    let r = split_nas_route("KAAA*./.A.J12.C..B/1607").unwrap();
    assert_eq!(r.departure, "KAAA");
    assert_eq!(r.destination, "B");
    assert_eq!(r.elements, ["A", "J12", "C"]);
    assert_eq!(r.time_hhmm, Some(1607));
    let r = split_nas_route("KAAA..KBBB").unwrap();
    assert!(r.elements.is_empty() && r.time_hhmm.is_none());
    // A latitude and longitude loses its slash; a four-digit tail that is not a time is no time.
    let r = split_nas_route("KAAA./.3224N/08345W..KBBB").unwrap();
    assert_eq!(r.elements, ["3224N08345W"]);
    for bad in ["", "KAAA", "KAAA..\u{7f}", &"A.".repeat(600)] {
        assert_eq!(
            split_nas_route(bad).map_err(|e| e.reason).err().is_some(),
            true,
            "{bad:?}"
        );
    }
}

// REQ: OA-FLT-073
#[test]
fn an_airway_is_expanded_between_its_two_fixes_at_the_level_and_nothing_else_is_kept() {
    // Derivation: A.J12.C is the airway between A and C, and J12 runs A, B, C with a minimum
    // enroute altitude of 6,000 ft on the first leg, so the route is A, B, C. With no level the
    // altitude cannot be checked and the route is refused; below the minimum it is refused.
    let m = world();
    let ok = resolve_nas_route(&m, "KAAA./.A.J12.C..KBBB/1234", Some(9000), &[]).unwrap();
    assert_eq!(ok.resolved.route.len, 3);
    assert_eq!(ok.route.time_hhmm, Some(1234));
    assert_eq!(
        resolve_nas_route(&m, "KAAA..A.J12.C..KBBB", None, &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::MissingRouteLevel)
    );
    assert_eq!(
        resolve_nas_route(&m, "KAAA..A.J12.C..KBBB", Some(5000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::AltitudeBelowMea)
    );
}

// REQ: OA-FLT-073
#[test]
fn a_route_with_one_element_that_fails_is_refused_whole_naming_the_first_failure() {
    // Derivation: A and C resolve and NOPE does not; the route is refused with NOPE named and no
    // partial route. An unknown airway designator and a radial-distance fix with no variation
    // each refuse for their own reason.
    let m = world();
    let e = resolve_nas_route(&m, "KAAA..A..C..NOPE..KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnknownPoint)
    );
    assert_eq!(e.element.as_deref(), Some("NOPE"));
    assert_eq!(
        resolve_nas_route(&m, "KAAA..A.J99.C..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::UnknownAirway)
    );
    let mut radial = world();
    point(&mut radial, "REF", "K1", model::point_kind::FIX, 500, 600);
    assert_eq!(
        resolve_nas_route(&radial, "KAAA./.REF090010..C..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::MissingVariation)
    );
    assert_eq!(
        resolve_nas_route(&m, "KAAA..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::NoPoints
    );
}

// REQ: OA-FLT-073
#[test]
fn an_ambiguous_name_takes_the_candidate_nearest_the_previous_point_and_a_tie_refuses() {
    // Derivation: DUP is at 6 NM and at 60 NM from the departure airport; the route takes the near
    // one, says it chose by distance, and the refusing policy of an Item 15 route refuses it.
    // After A (at the origin, a few metres away) the same choice stands. Two candidates 0.03 NM
    // apart in distance are inside the 1 NM tie limit and the route is refused.
    let mut m = world();
    point(&mut m, "DUP", "K1", model::point_kind::FIX, 1_000_000, 0);
    point(&mut m, "DUP", "K2", model::point_kind::FIX, 10_000_000, 0);
    let ok = resolve_nas_route(&m, "KAAA..DUP..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(ok.resolved.route.region.first(), Some(&label("K1")));
    let choice = ok.resolved.distance_choices.first().unwrap();
    assert_eq!((choice.token.as_str(), choice.candidates), ("DUP", 2));
    assert!((1_000..=1_200_000).contains(&choice.distance_m));
    let refusing = oa_airspace::shell::route_parse::resolve_item15_with(
        &m,
        &["DUP".to_owned()],
        Some(9000),
        "KAAA",
        "KBBB",
        &[],
        AmbiguityPolicy::Refuse,
    );
    assert_eq!(refusing, Err(Item15Reject::AmbiguousPoint));
    assert!(resolve_icao_item15(&m, &["DUP".to_owned()], Some(9000), "KAAA", "KBBB", &[]).is_err());
    let mut tie = world();
    point(&mut tie, "TWIN", "K1", model::point_kind::FIX, 1_000_000, 0);
    point(&mut tie, "TWIN", "K2", model::point_kind::FIX, 1_005_000, 0);
    assert_eq!(
        resolve_nas_route(&tie, "KAAA..TWIN..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::AmbiguousPoint)
    );
}

// REQ: OA-FLT-073
#[test]
fn a_sid_is_expanded_from_its_last_point_and_a_dep_and_destination_need_no_airport_row() {
    // Derivation: the departure's SID TEST1 ends at SIDTF, so the filed SIDTF stands for the
    // procedure; the destination KBBB has no row in the snapshot and the route is still taken,
    // since an airport is only looked up when a procedure or an ambiguity needs it.
    let mut m = world();
    let airport = model::PointIx::new(0);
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
    let ok = resolve_nas_route(&m, "KAAA.SIDTF..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(
        ok.resolved.route.procedure_kind.first(),
        Some(&model::proc_kind::SID)
    );
    assert_eq!(ok.route.destination, "KBBB");
}
