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
/// A second airway J13 over c, d, e, appended after J12's two legs; two-way, no GPS MEA.
fn second_airway(m: &mut Model, c: model::PointIx, d: model::PointIx, e: model::PointIx) {
    let designator = intern(m, "J13");
    m.airways.designator.push(designator);
    m.airways.location.push(b'H');
    m.airways.legs.push(Span {
        start: AirwayLegIx::new(2),
        len: 2,
    });
    m.airway_legs.from.extend([c, d]);
    m.airway_legs.to.extend([d, e]);
    m.airway_legs.mea_ft.extend([6000, 7000]);
    m.airway_legs.mea_opp_ft.extend([model::ALT_NONE; 2]);
    m.airway_legs.gps_mea_ft.extend([model::ALT_NONE; 2]);
    m.airway_legs.mea_dir.extend([model::compass::NONE; 2]);
    m.airway_legs.gps_mea_dir.extend([model::compass::NONE; 2]);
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
        assert!(split_nas_route(bad).is_err(), "{bad:?}");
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
    // A first name that ends in a digit and is no point of the snapshot is a procedure it may
    // lack: it is not named when a later element is the real cause (it was, as the first prefix
    // to fail), and it is still named when nothing else fails.
    let e = resolve_nas_route(&m, "KAAA..PROC1..A..NOPE..KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(e.element.as_deref(), Some("NOPE"));
    let e = resolve_nas_route(&m, "KAAA..PROC1..A..C..KBBB", Some(9000), &[]);
    assert!(e.is_ok(), "{e:?}");
    // Both ends procedures the snapshot lacks: each alone leaves the other unknown, so both go.
    let both = resolve_nas_route(&m, "KAAA..SID1..A..C..STAR2..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(both.route.dropped_procedures, ["SID1", "STAR2"]);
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
    // After A (at the origin, a few metres away) the same choice stands. Candidates equally near
    // (within the 1 NM tie limit) are refused unless they are one place (below).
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
    // Two candidates 0.1 degree north and south of the airport are 6 NM from it, equally near, and
    // 12 NM from each other: they are two places and the route is refused. Two candidates 55 m
    // apart are one place (a VOR and the DME at its site) and either gives the same route.
    let mut tie = world();
    point(&mut tie, "TWIN", "K1", model::point_kind::FIX, 1_000_000, 0);
    point(
        &mut tie,
        "TWIN",
        "K2",
        model::point_kind::FIX,
        -1_000_000,
        0,
    );
    assert_eq!(
        resolve_nas_route(&tie, "KAAA..TWIN..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::AmbiguousPoint)
    );
    let mut site = world();
    point(
        &mut site,
        "SITE",
        "K1",
        model::point_kind::FIX,
        1_000_000,
        0,
    );
    point(
        &mut site,
        "SITE",
        "K2",
        model::point_kind::FIX,
        1_005_000,
        0,
    );
    let ok = resolve_nas_route(&site, "KAAA..SITE..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(ok.resolved.route.len, 1);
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

fn navaid(
    ident: &str,
    lat: f64,
    lon: f64,
    degrees: Option<f64>,
    hemisphere: Option<&str>,
) -> oa_nasr::nav::Navaid {
    let position = oa_nasr::position::Position {
        lat,
        lon,
        published_lat: lat,
        published_lon: lon,
        lat_diff: 0.0,
        lon_diff: 0.0,
    };
    oa_nasr::nav::Navaid {
        line: 7,
        eff_date: "2026/11/01".into(),
        nav_id: ident.into(),
        nav_type: "VORTAC".into(),
        state_code: None,
        city: "TESTVILLE".into(),
        country_code: "US".into(),
        nav_status: "OPERATIONAL IFR".into(),
        name: "TEST".into(),
        region_code: None,
        nas_use_flag: true,
        public_use_flag: true,
        high_alt_artcc_id: None,
        low_alt_artcc_id: None,
        position,
        tacan_dme_position: None,
        elev: None,
        mag_varn: degrees,
        mag_varn_hemis: hemisphere.map(str::to_owned),
        mag_varn_year: Some(2020),
        chan: None,
        freq: None,
        voice_call: None,
        alt_code: None,
        dme_ssv: None,
    }
}

// REQ: OA-FLT-073
#[test]
fn a_latitude_and_longitude_is_one_coordinate_point_for_a_nas_text_and_for_item_15() {
    // Derivation: 4004N/08706W is 40 degrees 04 minutes north and 87 degrees 06 minutes west, so
    // 40 + 4/60 = 40.0666667 and -(87 + 6/60) = -87.1 degrees, in 1e-7 degrees 400666667 and
    // -871000000. No snapshot point is there, so the point is the coordinate kind, carrying its
    // own token as the identifier. The Item 15 resolver gives the same point for the same token.
    let m = world();
    let nas = resolve_nas_route(&m, "KAAA./.4004N/08706W..KBBB", Some(9000), &[]).unwrap();
    let route = &nas.resolved.route;
    assert_eq!(route.len, 1);
    assert!((route.lat_e7[0] - 400_666_667).abs() <= 1);
    assert_eq!(route.lon_e7[0], -871_000_000);
    assert_eq!(
        route.source[0],
        oa_airspace::core::route::RouteSource::Coordinate as u8
    );
    assert_eq!(
        route.class[0],
        oa_airspace::core::route::COORDINATE_POINT_CLASS
    );
    assert_eq!(route.ident[0], label("4004N08706W"));
    let item15 = resolve_icao_item15(
        &m,
        &["4004N08706W".to_owned()],
        Some(9000),
        "KAAA",
        "KBBB",
        &[],
    )
    .unwrap();
    assert_eq!(item15.route.lat_e7[0], route.lat_e7[0]);
    assert_eq!(item15.route.lon_e7[0], route.lon_e7[0]);
    assert_eq!(item15.route.source[0], route.source[0]);
}

// REQ: OA-FLT-073
#[test]
fn a_radial_distance_fix_is_the_point_at_the_true_bearing_and_distance_from_its_navaid() {
    // Derivation: REF is a VOR at 0.1 N, 0.2 E with a NASR variation of 5.00 degrees east. The
    // text REF090010 is the 090 degree magnetic radial at 10 NM, so the true bearing is 90 + 5 =
    // 95 degrees and the distance 10 x 1852 = 18,520 m; the point is the WGS-84 direct solution
    // from REF, computed here with the same geodesy. A west variation of 5.00 degrees gives 85
    // degrees. A navaid whose record gives no variation, or one under another name, gives none
    // and the radial is refused.
    let mut m = world();
    point(
        &mut m,
        "REF",
        "K1",
        model::point_kind::VOR,
        1_000_000,
        2_000_000,
    );
    let navaids = [navaid("REF", 0.1, 0.2, Some(5.0), Some("E"))];
    let variations = oa_airspace::shell::nas_route::nasr_variations(&m, &navaids);
    assert_eq!(variations.len(), 1);
    assert_eq!(variations[0].variation_cdeg, 500);
    assert_eq!(variations[0].epoch.as_deref(), Some("2020"));
    let geo = oa_geo::wgs84();
    let from = oa_geo::LatLon::new(0.1, 0.2).unwrap();
    for (variation, bearing) in [
        (&variations, 95.0),
        (
            &oa_airspace::shell::nas_route::nasr_variations(
                &m,
                &[navaid("REF", 0.1, 0.2, Some(5.0), Some("W"))],
            ),
            85.0,
        ),
    ] {
        let ok = resolve_nas_route(&m, "KAAA./.REF090010..KBBB", Some(9000), variation).unwrap();
        let want = geo.direct(from, bearing, 18_520.0).unwrap().position;
        assert!((f64::from(ok.resolved.route.lat_e7[0]) / 1e7 - want.lat()).abs() < 2e-7);
        assert!((f64::from(ok.resolved.route.lon_e7[0]) / 1e7 - want.lon()).abs() < 2e-7);
        assert_eq!(
            ok.resolved.route.source[0],
            oa_airspace::core::route::RouteSource::Coordinate as u8
        );
    }
    for navaids in [
        [navaid("REF", 0.1, 0.2, None, None)],
        [navaid("OTHER", 0.1, 0.2, Some(5.0), Some("E"))],
        [navaid("REF", 0.1, 0.2, Some(5.0), Some("X"))],
        [navaid("REF", 5.0, 5.0, Some(5.0), Some("E"))],
    ] {
        let none = oa_airspace::shell::nas_route::nasr_variations(&m, &navaids);
        assert!(none.is_empty());
        assert_eq!(
            resolve_nas_route(&m, "KAAA./.REF090010..KBBB", Some(9000), &none)
                .unwrap_err()
                .reason,
            NasRouteReason::Element(Item15Reject::MissingVariation)
        );
    }
}

// REQ: OA-FLT-073
#[test]
fn the_variations_file_round_trips_and_is_refused_for_another_snapshot() {
    // Derivation: a file of one variation, written for a snapshot digest, reads back to the same
    // variation; for another digest, or with a damaged line, it is an error and never a guess.
    let mut m = world();
    point(
        &mut m,
        "REF",
        "K1",
        model::point_kind::VOR,
        1_000_000,
        2_000_000,
    );
    let variations = oa_airspace::shell::nas_route::nasr_variations(
        &m,
        &[navaid("REF", 0.1, 0.2, Some(12.5), Some("W"))],
    );
    let digest = [7u8; 32];
    let text = oa_airspace::shell::nas_route::variations_to_text(&digest, &variations);
    assert_eq!(
        oa_airspace::shell::nas_route::variations_from_text(&digest, &text).unwrap(),
        variations
    );
    assert_eq!(variations[0].variation_cdeg, -1250);
    assert!(oa_airspace::shell::nas_route::variations_from_text(&[8u8; 32], &text).is_err());
    let damaged = format!("{text}REF\tK1\n");
    assert!(oa_airspace::shell::nas_route::variations_from_text(&digest, &damaged).is_err());
    assert!(oa_airspace::shell::nas_route::variations_from_text(&digest, "").is_err());
}

// REQ: OA-FLT-073
#[test]
fn every_refusal_reason_has_its_own_stable_name() {
    use NasRouteReason::{Element, NoAirports, NoPoints, Text};
    let names = [
        (Text, "text"),
        (NoAirports, "no departure or destination"),
        (NoPoints, "no points between the airports"),
        (Element(Item15Reject::MalformedGroup), "malformed element"),
        (Element(Item15Reject::UnknownPoint), "unknown point"),
        (Element(Item15Reject::AmbiguousPoint), "ambiguous point"),
        (Element(Item15Reject::UnknownAirway), "unknown airway"),
        (
            Element(Item15Reject::AirwayDoesNotContainPoint),
            "airway does not contain point",
        ),
        (
            Element(Item15Reject::UnsupportedAirwayConstraint),
            "airway against its direction",
        ),
        (
            Element(Item15Reject::Discontinuity),
            "discontinuity (gap or dogleg)",
        ),
        (
            Element(Item15Reject::UnsupportedProcedure),
            "unsupported procedure",
        ),
        (
            Element(Item15Reject::MissingVariation),
            "radial-distance fix: no magnetic variation",
        ),
        (
            Element(Item15Reject::InvalidVariation),
            "invalid magnetic variation",
        ),
        (Element(Item15Reject::MissingRouteLevel), "no route level"),
        (
            Element(Item15Reject::AltitudeBelowMea),
            "altitude below minimum enroute altitude",
        ),
        (Element(Item15Reject::Capacity), "capacity"),
        (Element(Item15Reject::Model), "model"),
    ];
    for (reason, name) in names {
        assert_eq!(reason.name(), name);
    }
}

// REQ: OA-FLT-073
#[test]
fn the_text_limit_is_inclusive_and_only_four_digits_after_the_last_slash_are_a_time() {
    use oa_airspace::shell::nas_route::MAX_NAS_ROUTE_TEXT_BYTES;
    // Derivation: a text of exactly the limit is taken (empty parts between dots are dropped, so
    // dots pad it), one byte more is refused as text.
    let base = "KAAA.A.KBBB";
    let at_limit = format!(
        "{base}{}",
        ".".repeat(MAX_NAS_ROUTE_TEXT_BYTES - base.len())
    );
    assert_eq!(at_limit.len(), MAX_NAS_ROUTE_TEXT_BYTES);
    assert_eq!(split_nas_route(&at_limit).unwrap().elements, ["A"]);
    let over = format!("{at_limit}.");
    assert_eq!(
        split_nas_route(&over).unwrap_err().reason,
        NasRouteReason::Text
    );
    // A tail after the last slash is a time only with exactly four digits: two digits are part of
    // the destination, and four characters that are not digits are too.
    let r = split_nas_route("KAAA.A.KBBB/16").unwrap();
    assert_eq!((r.destination.as_str(), r.time_hhmm), ("KBBB/16", None));
    let r = split_nas_route("KAAA.A.KBBB/ABCD").unwrap();
    assert_eq!((r.destination.as_str(), r.time_hhmm), ("KBBB/ABCD", None));
    let r = split_nas_route("KAAA.A.KBBB/16075").unwrap();
    assert_eq!((r.destination.as_str(), r.time_hhmm), ("KBBB/16075", None));
    let r = split_nas_route("KAAA.A.KBBB/1607").unwrap();
    assert_eq!((r.destination.as_str(), r.time_hhmm), ("KBBB", Some(1607)));
}

// REQ: OA-FLT-073
#[test]
fn a_token_loses_its_slash_only_when_it_has_the_whole_shape_of_a_coordinate() {
    // Derivation: `DDMMN/DDDMMW` is 12 bytes with N or S at the fifth, a slash at the sixth and E
    // or W at the last. A token that has one of those parts but not the others keeps its slash.
    let elements = |token: &str| {
        split_nas_route(&format!("KAAA./.{token}..KBBB"))
            .unwrap()
            .elements
    };
    assert_eq!(elements("3224N/08345W"), ["3224N08345W"]);
    assert_eq!(elements("3224S/08345E"), ["3224S08345E"]);
    // Thirteen bytes, but N, the slash and W where they belong.
    assert_eq!(elements("3224N/08345WX"), ["3224N/08345WX"]);
    // Twelve bytes with N at the fifth and W at the last, and the slash elsewhere.
    assert_eq!(elements("3224N08/345W"), ["3224N08/345W"]);
    // Twelve bytes with a slash and W at the last, and no N or S at the fifth.
    assert_eq!(elements("AB/DEFGHIJKW"), ["AB/DEFGHIJKW"]);
    // Twelve bytes with N and the slash and no E or W at the last.
    assert_eq!(elements("3224N/08345X"), ["3224N/08345X"]);
}

// REQ: OA-FLT-073
#[test]
fn a_name_is_dropped_from_an_end_only_when_it_ends_in_a_digit_and_the_rest_resolves() {
    // Derivation: world() has the fixes A, B and C, and W1 is added. A procedure name the
    // snapshot lacks ends in a digit; a point it lacks and that has no digit is a plain mistake.
    let mut m = world();
    point(&mut m, "W1", "K1", model::point_kind::FIX, 400, 500);
    let refused = |text: &str| resolve_nas_route(&m, text, Some(9000), &[]).unwrap_err();
    // One element, unknown, ending in a digit: dropping it would leave an empty route, so it is
    // refused and named.
    let e = refused("KAAA..UNK1..KBBB");
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnknownPoint)
    );
    assert_eq!(e.element.as_deref(), Some("UNK1"));
    // The last name alone, and what is left of the route is kept without it.
    let ok = resolve_nas_route(&m, "KAAA..A..UNK1..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(ok.route.elements, ["A"]);
    assert_eq!(ok.route.dropped_procedures, ["UNK1"]);
    // The first name alone, when the last is a known fix that ends in a digit.
    let ok = resolve_nas_route(&m, "KAAA..P1..W1..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(ok.route.elements, ["W1"]);
    assert_eq!(ok.route.dropped_procedures, ["P1"]);
    // A first name without a digit is no procedure, even when the rest resolves.
    let e = refused("KAAA..NOPE..A..KBBB");
    assert_eq!(e.element.as_deref(), Some("NOPE"));
    // Two names, both unknown and both ending in a digit: neither drop resolves alone and a
    // route of two is not one with a middle, so it is refused naming the first.
    let e = refused("KAAA..P1..Q2..KBBB");
    assert_eq!(e.element.as_deref(), Some("P1"));
    let e = refused("KAAA..X1..NOPE..KBBB");
    assert_eq!(e.element.as_deref(), Some("X1"));
    let e = refused("KAAA..NOPE..BAD..C..KBBB");
    assert_eq!(e.element.as_deref(), Some("NOPE"));
    // The route after both drops is the middle.
    let both = resolve_nas_route(&m, "KAAA..P1..A..C..Q2..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(both.route.elements, ["A", "C"]);
    assert_eq!(both.route.dropped_procedures, ["P1", "Q2"]);
    // An airway that the snapshot lacks is named by the element after it.
    let e = refused("KAAA..A.J99.C..KBBB");
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnknownAirway)
    );
    assert_eq!(e.element.as_deref(), Some("C"));
}

// REQ: OA-FLT-073
#[test]
fn a_variations_line_reads_with_labels_of_the_size_the_fix_identity_holds_and_no_more() {
    // Derivation: the identifier is 1 to 12 printable bytes, the region 0 to 4 and the scope 0 to
    // 12; a space is not printable here. A line outside those is an error, never a clipped label.
    use oa_airspace::core::route::{IDENT_BYTES, REGION_BYTES, SCOPE_BYTES};
    let digest = [7u8; 32];
    let file = |ident: &str, region: &str, scope: &str| {
        let mut text = String::from("openatca-nasr-navaid-variations-v1\n");
        for byte in digest {
            text.push_str(&format!("{byte:02x}"));
        }
        text.push_str(&format!(
            "\n{ident}\t{region}\t{scope}\t1\t-1250\t2020\tdoc\tloc\n"
        ));
        text
    };
    let read = |ident: &str, region: &str, scope: &str| {
        oa_airspace::shell::nas_route::variations_from_text(&digest, &file(ident, region, scope))
    };
    let (i, r, c) = (
        "I".repeat(IDENT_BYTES),
        "R".repeat(REGION_BYTES),
        "S".repeat(SCOPE_BYTES),
    );
    let full = read(&i, &r, &c).unwrap();
    assert_eq!(full.len(), 1);
    assert_eq!(full[0].reference.ident, label::<IDENT_BYTES>(&i));
    assert_eq!(full[0].reference.region, label::<REGION_BYTES>(&r));
    assert_eq!(full[0].reference.scope, label::<SCOPE_BYTES>(&c));
    // Region and scope may be empty; the identifier may not.
    assert!(read("REF", "", "").is_ok());
    assert!(read("", "K1", "").is_err());
    // One byte over the size, a space inside, in each of the three.
    assert!(read(&format!("{i}I"), "K1", "").is_err());
    assert!(read("REF", &format!("{r}R"), "").is_err());
    assert!(read("REF", "K1", &format!("{c}S")).is_err());
    assert!(read("R F", "K1", "").is_err());
    assert!(read("REF", "K 1", "").is_err());
    assert!(read("REF", "K1", "S C").is_err());
}

// REQ: OA-FLT-073
#[test]
fn a_navaid_with_two_rows_of_one_identity_gives_one_variation() {
    // Derivation: a VOR and its DME may be two rows of one identity within 1 NM of the NASR record;
    // the variation of that identity is listed once.
    let mut m = world();
    for _ in 0..2 {
        point(
            &mut m,
            "REF",
            "K1",
            model::point_kind::VOR,
            1_000_000,
            2_000_000,
        );
    }
    let variations = oa_airspace::shell::nas_route::nasr_variations(
        &m,
        &[navaid("REF", 0.1, 0.2, Some(12.5), Some("W"))],
    );
    assert_eq!(variations.len(), 1);
}

// REQ: OA-FLT-073
#[test]
fn an_airway_refusal_names_the_constraint_the_airway_fails_and_no_other() {
    // Derivation: J12 runs A, B, C eastbound. Flown from C to A it is against its direction; from
    // A to A it holds no leg between the two; and a designator the snapshot lacks is unknown.
    let m = world();
    let reason = |text: &str| {
        resolve_nas_route(&m, text, Some(9000), &[])
            .unwrap_err()
            .reason
    };
    assert_eq!(
        reason("KAAA..C.J12.A..KBBB"),
        NasRouteReason::Element(Item15Reject::UnsupportedAirwayConstraint)
    );
    assert_eq!(
        reason("KAAA..A.J12.A..KBBB"),
        NasRouteReason::Element(Item15Reject::AirwayDoesNotContainPoint)
    );
    assert_eq!(
        reason("KAAA..A.J99.C..KBBB"),
        NasRouteReason::Element(Item15Reject::UnknownAirway)
    );
}

// REQ: OA-FLT-073
#[test]
fn a_candidate_is_nearest_by_its_longitude_as_well_as_its_latitude() {
    // Derivation: DUP is 0.1 degree east of the departure airport (K1) and 1 degree east (K2),
    // both on the equator, so the near one is K1 whatever the latitudes.
    let mut m = world();
    point(&mut m, "DUP", "K1", model::point_kind::FIX, 0, 1_000_000);
    point(&mut m, "DUP", "K2", model::point_kind::FIX, 0, 10_000_000);
    let ok = resolve_nas_route(&m, "KAAA..DUP..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(ok.resolved.route.region.first(), Some(&label("K1")));
    let choice = ok.resolved.distance_choices.first().unwrap();
    assert!((1_000..=1_200_000).contains(&choice.distance_m));
}

// REQ: OA-FLT-073
#[test]
fn the_element_named_is_found_among_the_prefixes_taken_over_what_lies_between_the_two_ends() {
    // Derivation: W1 is a fix of the snapshot that ends in a digit, and P1 is no point of it. In
    // W1, P1, P1, W1 the first P1 is the first name that fails, and both ends end in a digit. The
    // prefixes are taken over the elements between the two ends first, so the answer is P1, not
    // the last name W1 that a prefix as long as the whole route would give.
    let mut m = world();
    point(&mut m, "W1", "K1", model::point_kind::FIX, 400, 500);
    let e = resolve_nas_route(&m, "KAAA..W1..P1..P1..W1..KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnknownAirway)
    );
    assert_eq!(e.element.as_deref(), Some("P1"));
}

// REQ: OA-FLT-073
#[test]
fn a_route_of_more_elements_than_a_plan_holds_is_refused_naming_the_one_past_the_limit() {
    // Derivation: a plan holds 32 steps. Thirty-three elements fail only as the 33rd is added, so
    // the failing prefix is the whole route and the element named is the last; the empty prefix,
    // which refuses for the same reason (nothing to resolve), is never the one named.
    let m = world();
    let text = format!("KAAA..{}..KBBB", ["A"; 33].join(".."));
    let e = resolve_nas_route(&m, &text, Some(9000), &[]).unwrap_err();
    assert_eq!(e.reason, NasRouteReason::Element(Item15Reject::Capacity));
    assert_eq!(e.element.as_deref(), Some("A"));
}

// REQ: OA-FLT-073
#[test]
fn an_airway_follows_the_airway_before_it_from_the_fix_where_that_one_ended() {
    // Derivation: `A.J12.C.J13.E` is J12 from A to C, then J13 from C (where J12 ended) to E:
    // the exit of one airway is the entry of the next, named once. J12 runs A, B, C and J13 runs
    // C, D, E, so the route is A, B, C, D, E. An airway with no airway before it has no entry,
    // one that does not hold the fix where the last ended is refused as holding no such point.
    let mut m = world();
    let (c, d, e) = (
        model::PointIx::new(3),
        point(&mut m, "D", "K1", model::point_kind::FIX, 400, 500),
        point(&mut m, "E", "K1", model::point_kind::FIX, 500, 600),
    );
    second_airway(&mut m, c, d, e);
    let ok = resolve_nas_route(&m, "KAAA..A.J12.C.J13.E..KBBB", Some(9000), &[]).unwrap();
    let route = &ok.resolved.route;
    assert_eq!(route.len, 5);
    let idents: Vec<_> = (0..5).map(|i| route.ident[i]).collect();
    assert_eq!(idents, ["A", "B", "C", "D", "E"].map(label::<12>).to_vec());
    assert_eq!(route.connected[3], 1);
    assert_eq!(route.connected[4], 1);
    // Level and the minimum enroute altitude of the second airway apply to it.
    assert_eq!(
        resolve_nas_route(&m, "KAAA..A.J12.C.J13.E..KBBB", Some(6500), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::AltitudeBelowMea)
    );
    assert_eq!(
        resolve_nas_route(&m, "KAAA..A.J12.C.J13.A..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::AirwayDoesNotContainPoint)
    );
    assert_eq!(
        resolve_nas_route(&m, "KAAA..J13.E..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::UnknownAirway)
    );
}

// REQ: OA-FLT-073
#[test]
fn a_radial_distance_fix_of_a_five_letter_name_is_read_and_is_never_dropped_as_a_procedure() {
    // Derivation: REFER090010 is eleven bytes, the length of a latitude and longitude written
    // `DDMMN/DDDMMW` without its slash, and is the 090 degree radial at 10 NM of the five-letter
    // name REFER: it resolves as REF090010 does (a variation of 5.00 degrees east, bearing 95,
    // 18,520 m). With no variation it is refused for that; the name of an unknown point with a
    // radial is refused as an unknown point. It ends in a digit, as a SID or STAR name does, but a
    // route is never made by skipping it.
    let mut m = world();
    point(
        &mut m,
        "REFER",
        "K1",
        model::point_kind::VOR,
        1_000_000,
        2_000_000,
    );
    let variations = oa_airspace::shell::nas_route::nasr_variations(
        &m,
        &[navaid("REFER", 0.1, 0.2, Some(5.0), Some("E"))],
    );
    assert_eq!(variations.len(), 1);
    let ok = resolve_nas_route(&m, "KAAA./.REFER090010..KBBB", Some(9000), &variations).unwrap();
    let want = oa_geo::wgs84()
        .direct(oa_geo::LatLon::new(0.1, 0.2).unwrap(), 95.0, 18_520.0)
        .unwrap()
        .position;
    assert!((f64::from(ok.resolved.route.lat_e7[0]) / 1e7 - want.lat()).abs() < 2e-7);
    assert!(ok.route.dropped_procedures.is_empty());
    for text in [
        "KAAA./.REFER090010..KBBB",
        "KAAA..A..REFER090010..KBBB",
        "KAAA..REFER090010..A..KBBB",
    ] {
        assert_eq!(
            resolve_nas_route(&m, text, Some(9000), &[])
                .unwrap_err()
                .reason,
            NasRouteReason::Element(Item15Reject::MissingVariation),
            "{text}"
        );
    }
    for text in ["KAAA..A..NOPEE090010..KBBB", "KAAA..NOPEE090010..A..KBBB"] {
        let e = resolve_nas_route(&m, text, Some(9000), &variations).unwrap_err();
        assert_eq!(
            e.reason,
            NasRouteReason::Element(Item15Reject::UnknownPoint),
            "{text}"
        );
        assert_eq!(e.element.as_deref(), Some("NOPEE090010"), "{text}");
    }
    // A latitude and longitude is still read as one, and one out of range is still refused.
    assert!(resolve_nas_route(&m, "KAAA..A..3224N08345W..KBBB", Some(9000), &[]).is_ok());
    assert_eq!(
        resolve_nas_route(&m, "KAAA..A..9124N08345W..KBBB", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::UnknownPoint)
    );
}

// REQ: OA-FLT-073
#[test]
fn an_airport_with_no_region_code_is_an_end_of_the_route_like_any_other() {
    // Derivation: NASR gives no ICAO region code for an airport outside the area it covers (a
    // Bahamian, Canadian or Mexican airport has the field blank), and such an airport has no
    // procedure in the snapshot; as the departure or destination of a text it is looked up for a
    // SID or STAR of its own, finds none, and the route between the two ends resolves. It was
    // refused as a malformed model for the empty region.
    let mut m = world();
    point(&mut m, "KFFF", "", model::point_kind::AIRPORT, 700, 800);
    for text in [
        "KFFF..A.J12.C..KBBB",
        "KAAA..A.J12.C..KFFF",
        "KFFF..A.J12.C..KFFF",
    ] {
        let ok = resolve_nas_route(&m, text, Some(9000), &[]);
        assert!(ok.is_ok(), "{text}: {ok:?}");
        assert_eq!(ok.unwrap().resolved.route.len, 3, "{text}");
    }
    // The route of the text is still the one between the ends: a name that is no point refuses.
    assert_eq!(
        resolve_nas_route(&m, "KFFF..A..NOPE..KAAA", Some(9000), &[])
            .unwrap_err()
            .reason,
        NasRouteReason::Element(Item15Reject::UnknownPoint)
    );
}

// REQ: OA-FLT-073
#[test]
fn a_text_is_a_coordinate_only_where_every_part_of_its_shape_holds() {
    // Derivation: a latitude and longitude is `DDN DDDE` (7 bytes) or `DDMMN DDDMMW` (11 bytes), the
    // letters being N or S and E or W. A fix named with the length of one and four of the five
    // parts of its shape (each breaks one part) is a name, and resolves as the fix it is; the
    // coordinates themselves are read at both lengths.
    let mut m = world();
    let near_misses = [
        "A2N123E",
        "12X123E",
        "12N12XE",
        "12N123X",
        "12X4N12345W",
        "1234X12345W",
        "1234N1234XW",
        "1234N12345X",
    ];
    for (index, name) in near_misses.iter().enumerate() {
        let at = i32::try_from(index).unwrap() * 100;
        point(
            &mut m,
            name,
            "K1",
            model::point_kind::FIX,
            1_000 + at,
            2_000,
        );
    }
    for name in near_misses {
        let text = format!("KAAA..A..{name}..KBBB");
        let ok = resolve_nas_route(&m, &text, Some(9000), &[]);
        assert!(ok.is_ok(), "{name}: {ok:?}");
        let route = ok.unwrap().resolved.route;
        assert_eq!(route.ident[route.len as usize - 1], label::<12>(name));
    }
    for (text, lat, lon) in [
        ("46N078W", 460_000_000, -780_000_000),
        ("4630N07815W", 465_000_000, -782_500_000),
        ("4630S07815E", -465_000_000, 782_500_000),
    ] {
        let ok = resolve_nas_route(&m, &format!("KAAA..A..{text}..KBBB"), Some(9000), &[]).unwrap();
        let route = ok.resolved.route;
        let last = route.len as usize - 1;
        assert_eq!(
            (route.lat_e7[last], route.lon_e7[last]),
            (lat, lon),
            "{text}"
        );
        assert_eq!(
            route.source[last],
            oa_airspace::core::route::RouteSource::Coordinate as u8
        );
    }
}

// REQ: OA-FLT-073
#[test]
fn a_fix_after_an_airway_is_an_entry_of_the_next_airway_and_not_a_chain() {
    // Derivation: in `A.J12.C..D.J13.E` the fix D follows J12, and D.J13.E is J13 from D to E, with
    // a direct from C to D: A, B, C, D, E. D is no airway, so the text is no chain of airways.
    let mut m = world();
    let (c, d, e) = (
        model::PointIx::new(3),
        point(&mut m, "D", "K1", model::point_kind::FIX, 400, 500),
        point(&mut m, "E", "K1", model::point_kind::FIX, 500, 600),
    );
    second_airway(&mut m, c, d, e);
    let ok = resolve_nas_route(&m, "KAAA..A.J12.C..D.J13.E..KBBB", Some(9000), &[]).unwrap();
    let route = &ok.resolved.route;
    let idents: Vec<_> = (0..route.len as usize).map(|i| route.ident[i]).collect();
    assert_eq!(idents, ["A", "B", "C", "D", "E"].map(label::<12>).to_vec());
}
