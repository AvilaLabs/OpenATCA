#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_airspace::core::model::{self, LegIx, Meta, RouteIx, Span, StrIx};
use oa_airspace::shell::nas_route::{resolve_nas_route, NasRouteReason};
use oa_airspace::shell::route_parse::Item15Reject;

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
// ARINC 424 path terminator codes of the model (`model::path_term::NAMES`, one-based).
const CF: u8 = 4;
const DF: u8 = 7;
const HM: u8 = 14;
const IF: u8 = 15;
const RF: u8 = 17;
const TF: u8 = 18;
const VA: u8 = 19;
const VM: u8 = 22;
/// `CONNECTED_AFTER_VECTORS` of the converted route.
const AFTER_VECTORS: u8 = oa_airspace::core::route::CONNECTED_AFTER_VECTORS;

/// One leg: its terminator and its fix (`None` for a leg that ends at no fix).
type Leg = (u8, Option<&'static str>);

/// One route of a procedure: its CIFP route type, its transition identifier and its legs.
type RouteDef = (u8, &'static str, Vec<Leg>);

fn fix_named(m: &Model, ident: &str) -> model::PointIx {
    let row = (0..m.points.kind.len())
        .find(|row| model::str_at(&m.strings, m.points.ident[*row]) == Some(ident))
        .unwrap_or_else(|| panic!("no point {ident}"));
    model::PointIx::new(u32::try_from(row).unwrap())
}

/// Adds a procedure of the airport with the given routes, in the order given. The routes of
/// the procedures added before it are kept.
fn procedure(m: &mut Model, airport: &str, kind: u8, ident: &str, routes: &[RouteDef]) {
    let airport_ix = fix_named(m, airport);
    let ident_ix = intern(m, ident);
    let first_route = u32::try_from(m.routes.route_type.len()).unwrap();
    m.procs.kind.push(kind);
    m.procs.airport.push(airport_ix);
    m.procs.ident.push(ident_ix);
    m.procs.name.push(StrIx::NONE);
    m.procs.routes.push(Span {
        start: RouteIx::new(first_route),
        len: u32::try_from(routes.len()).unwrap(),
    });
    model::bit_push(&mut m.procs.src_nasr, false);
    model::bit_push(&mut m.procs.src_cifp, true);
    model::bit_push(&mut m.procs.coded, true);
    for (route_type, transition, legs) in routes {
        let transition_ix = if transition.is_empty() {
            StrIx::NONE
        } else {
            intern(m, transition)
        };
        m.routes.route_type.push(*route_type);
        m.routes.transition.push(transition_ix);
        m.routes.legs.push(Span {
            start: LegIx::new(u32::try_from(m.legs.fix.len()).unwrap()),
            len: u32::try_from(legs.len()).unwrap(),
        });
        for (term, fix) in legs {
            let fix = fix.map_or(model::PointIx::NONE, |name| fix_named(m, name));
            m.legs.fix.push(fix);
            m.legs.center.push(model::PointIx::NONE);
            m.legs.path_term.push(*term);
            m.legs.turn.push(model::turn::NONE);
            m.legs.course_mag_cdeg.push(model::NONE_U16);
            m.legs.dist_or_time.push(model::NONE_U32);
            m.legs.alt_desc.push(model::alt_desc::NONE);
            m.legs.alt1_ft.push(model::ALT_NONE);
            m.legs.alt2_ft.push(model::ALT_NONE);
            m.legs.speed_kt.push(model::NONE_U16);
            model::bit_push(&mut m.legs.dist_is_time, false);
        }
    }
}

/// Two airports, KAAA and KBBB, a chain of fixes and a SID and a STAR with the routes the CIFP
/// gives such procedures: a SID with a runway transition, a common route and an enroute
/// transition; a STAR with an enroute transition, a common route and a runway transition.
fn procedures_world() -> Model {
    let mut m = fixture();
    let fixes = [
        ("KAAA", model::point_kind::AIRPORT, 0),
        ("KBBB", model::point_kind::AIRPORT, 5_000_000),
        ("RWX", model::point_kind::TERMINAL_WAYPOINT, 10_000),
        ("S1", model::point_kind::TERMINAL_WAYPOINT, 100_000),
        ("S2", model::point_kind::TERMINAL_WAYPOINT, 200_000),
        ("S3", model::point_kind::TERMINAL_WAYPOINT, 300_000),
        ("T1", model::point_kind::FIX, 400_000),
        ("T2", model::point_kind::FIX, 500_000),
        ("Z1", model::point_kind::FIX, 600_000),
        ("E1", model::point_kind::FIX, 4_500_000),
        ("E2", model::point_kind::FIX, 4_600_000),
        ("C1", model::point_kind::TERMINAL_WAYPOINT, 4_700_000),
        ("C2", model::point_kind::TERMINAL_WAYPOINT, 4_800_000),
        ("C3", model::point_kind::TERMINAL_WAYPOINT, 4_900_000),
        ("R1", model::point_kind::TERMINAL_WAYPOINT, 4_950_000),
    ];
    for (ident, kind, lat) in fixes {
        point(&mut m, ident, "K1", kind, lat, 0);
    }
    let sid = model::proc_kind::SID;
    let star = model::proc_kind::STAR;
    procedure(
        &mut m,
        "KAAA",
        sid,
        "SID1",
        &[
            (
                b'4',
                "RW07",
                vec![(VA, None), (VM, None), (CF, Some("RWX"))],
            ),
            (
                b'5',
                "",
                vec![(IF, Some("S1")), (TF, Some("S2")), (TF, Some("S3"))],
            ),
            (
                b'6',
                "T2",
                vec![(IF, Some("S3")), (TF, Some("T1")), (TF, Some("T2"))],
            ),
        ],
    );
    procedure(
        &mut m,
        "KBBB",
        star,
        "STR2",
        &[
            (
                b'4',
                "E1",
                vec![(IF, Some("E1")), (TF, Some("E2")), (TF, Some("C1"))],
            ),
            (
                b'5',
                "",
                vec![(IF, Some("C1")), (TF, Some("C2")), (TF, Some("C3"))],
            ),
            (b'6', "RW25", vec![(IF, Some("C3")), (TF, Some("R1"))]),
        ],
    );
    m
}

fn idents(m: &Model, route: &oa_airspace::core::route::ConvertedRoute) -> Vec<String> {
    let _ = m;
    (0..usize::from(route.len))
        .map(|i| {
            let label = route.ident[i];
            String::from_utf8(label.bytes[..usize::from(label.len)].to_vec()).unwrap()
        })
        .collect()
}

// REQ: OA-RTE-014
#[test]
fn a_sid_with_a_named_transition_is_its_common_route_and_that_transition_in_order() {
    // Derivation: SID1 of KAAA has the common route S1, S2, S3 and the enroute transition T2,
    // which starts again at S3 and goes T1, T2. The text names SID1 and then its transition T2,
    // so the route is the common route and the transition with S3 once (the transition's
    // first fix is the common route's last); the runway transition is not used, the runway not
    // being known. The transition's own name is part of the procedure and is not taken again.
    let m = procedures_world();
    let ok = resolve_nas_route(&m, "KAAA.SID1.T2.KBBB", Some(9000), &[]).unwrap();
    let route = &ok.resolved.route;
    assert_eq!(idents(&m, route), ["S1", "S2", "S3", "T1", "T2"]);
    assert_eq!(&route.connected[..5], &[0, 1, 1, 1, 1]);
    assert_eq!(&route.path_term[..5], &[IF, TF, TF, TF, TF]);
    assert_eq!(
        ok.route.procedure_notes,
        ["SID SID1 at KAAA: common route, enroute transition T2; runway transition left out, the runway is not known"]
    );
    let transition = |i: usize| {
        let t = route.procedure_transition[i];
        String::from_utf8(t.bytes[..usize::from(t.len)].to_vec()).unwrap()
    };
    assert_eq!(
        (0..5).map(transition).collect::<Vec<_>>(),
        ["", "", "", "T2", "T2"]
    );
    assert!(route.procedure_kind[..5]
        .iter()
        .all(|kind| *kind == model::proc_kind::SID));
    // With the airway text after it: the same expansion, and the text goes on from T2.
    let more = resolve_nas_route(&m, "KAAA.SID1.T2..Z1.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(
        idents(&m, &more.resolved.route),
        ["S1", "S2", "S3", "T1", "T2", "Z1"]
    );
    // No transition named: the common route alone.
    let alone = resolve_nas_route(&m, "KAAA.SID1..Z1.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(idents(&m, &alone.resolved.route), ["S1", "S2", "S3", "Z1"]);
}

// REQ: OA-RTE-014
#[test]
fn a_star_with_a_named_transition_is_that_transition_and_its_common_route_in_order() {
    // Derivation: STR2 of KBBB has the enroute transition E1 (E1, E2, C1) and the common route
    // C1, C2, C3. The text files E1 and then STR2, so the route is E1, E2, C1, C2, C3 with E1
    // and C1 once each; the runway transition is left out, the runway not being known.
    let m = procedures_world();
    let ok = resolve_nas_route(&m, "KAAA..Z1.E1.STR2.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(
        idents(&m, &ok.resolved.route),
        ["Z1", "E1", "E2", "C1", "C2", "C3"]
    );
    assert!(ok.resolved.route.procedure_kind[2..6]
        .iter()
        .all(|kind| *kind == model::proc_kind::STAR));
    // A filed fix that is on the transition but is not its name joins it there: E2 is the
    // second fix of E1, so the route is E2, C1, C2, C3.
    let mid = resolve_nas_route(&m, "KAAA..Z1.E2.STR2.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(
        idents(&m, &mid.resolved.route),
        ["Z1", "E2", "C1", "C2", "C3"]
    );
}

// REQ: OA-RTE-014
#[test]
fn a_procedure_revision_the_cycle_does_not_hold_is_refused_by_name() {
    // Derivation: the cycle holds SID1 and STR2; a text naming SID2 or STR1 names another
    // revision of the same procedure, which is not mapped to the one held.
    let m = procedures_world();
    let e = resolve_nas_route(&m, "KAAA.SID2.T2.KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnsupportedProcedure)
    );
    assert_eq!(e.element.as_deref(), Some("SID2"));
    let e = resolve_nas_route(&m, "KAAA..Z1.E1.STR1.KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnsupportedProcedure)
    );
    assert_eq!(e.element.as_deref(), Some("STR1"));
    // A name no procedure of the airport shares is no revision of one: it is dropped as before,
    // and so is a radial and distance that ends in digits.
    let dropped = resolve_nas_route(&m, "KAAA..Z1.OTHER3.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(dropped.route.dropped_procedures, ["OTHER3"]);
}

// REQ: OA-RTE-015
#[test]
fn a_vector_leg_makes_no_fix_and_leaves_the_next_point_unjoined() {
    // Derivation: SID3 climbs on a heading (VA), is vectored (VM) and then flies direct to S3,
    // so the CIFP names no fix for the two vector legs; S1 comes before them. The route is S1
    // and S3 and nothing between: S3 is a point of the data, but there is no path from S1 to
    // it, so it is not joined. A SID that ends in a vector leg leaves the next filed fix
    // unjoined too.
    let mut m = procedures_world();
    let sid = model::proc_kind::SID;
    procedure(
        &mut m,
        "KAAA",
        sid,
        "SID3",
        &[(
            b'5',
            "",
            vec![(IF, Some("S1")), (VA, None), (VM, None), (DF, Some("S3"))],
        )],
    );
    procedure(
        &mut m,
        "KAAA",
        sid,
        "SID4",
        &[(
            b'5',
            "",
            vec![(IF, Some("S1")), (TF, Some("S2")), (VM, None)],
        )],
    );
    let ok = resolve_nas_route(&m, "KAAA.SID3.KBBB", Some(9000), &[]);
    // The text names nothing after the procedure: a route of a SID alone is one it resolves.
    let ok = ok.unwrap();
    let route = &ok.resolved.route;
    assert_eq!(idents(&m, route), ["S1", "S3"]);
    assert_eq!(&route.connected[..2], &[0, AFTER_VECTORS]);
    assert_eq!(&route.path_term[..2], &[IF, DF]);
    let after = resolve_nas_route(&m, "KAAA.SID4..Z1.KBBB", Some(9000), &[]).unwrap();
    let route = &after.resolved.route;
    assert_eq!(idents(&m, route), ["S1", "S2", "Z1"]);
    assert_eq!(&route.connected[..3], &[0, 1, AFTER_VECTORS]);
}

// REQ: OA-RTE-015
#[test]
fn each_leg_kind_that_names_a_fix_keeps_it_and_one_that_names_none_makes_none() {
    // Derivation: a course to fix (CF), a radius to fix (RF) and a hold to manual termination
    // (HM) end at a fix of the data; the converted route keeps the fix and the terminator and
    // joins none of them to the point before, and a leg after a hold to manual termination
    // starts nowhere, so it is not joined either. A hold at the fix just reached adds no
    // second point.
    let mut m = procedures_world();
    let star = model::proc_kind::STAR;
    procedure(
        &mut m,
        "KBBB",
        star,
        "STR3",
        &[(
            b'5',
            "",
            vec![
                (IF, Some("C1")),
                (CF, Some("C2")),
                (RF, Some("C3")),
                (HM, Some("C3")),
                (TF, Some("R1")),
            ],
        )],
    );
    let ok = resolve_nas_route(&m, "KAAA..Z1.STR3.KBBB", Some(9000), &[]).unwrap();
    let route = &ok.resolved.route;
    assert_eq!(idents(&m, route), ["Z1", "C1", "C2", "C3", "R1"]);
    assert_eq!(&route.path_term[1..5], &[IF, CF, RF, TF]);
    assert_eq!(&route.connected[1..5], &[0, 0, 0, AFTER_VECTORS]);
}

// REQ: OA-RTE-016
#[test]
fn a_point_after_an_open_or_vector_leg_is_marked_so_and_any_other_unjoined_point_is_not() {
    // Derivation: ARINC 424 section 5.21 terminators. FA, FC, FD, FM and HM end open at a fix
    // and CA, CD, CI, CR, VA, VD, VI, VM and VR end at no position; the point after either is
    // marked `CONNECTED_AFTER_VECTORS`, whatever its own leg kind. CF, AF, RF, HA, HF and PI end
    // at a fix and are joined to nothing, with a TF after them joined: marked 1, never 2.
    let code = |name: &str| {
        u8::try_from(
            model::path_term::NAMES
                .iter()
                .position(|n| *n == name)
                .unwrap()
                + 1,
        )
        .unwrap()
    };
    let sid = model::proc_kind::SID;
    let run = |legs: Vec<Leg>| {
        let mut m = procedures_world();
        procedure(&mut m, "KAAA", sid, "SID9", &[(b'5', "", legs)]);
        let ok = resolve_nas_route(&m, "KAAA.SID9.KBBB", Some(9000), &[]).unwrap();
        ok.resolved.route.connected[..usize::from(ok.resolved.route.len)].to_vec()
    };
    for name in ["CA", "CD", "CI", "CR", "VA", "VD", "VI", "VM", "VR"] {
        let term = code(name);
        assert_eq!(
            run(vec![(IF, Some("S1")), (term, None), (TF, Some("S2"))]),
            [0, AFTER_VECTORS],
            "{name} then TF"
        );
        assert_eq!(
            run(vec![(IF, Some("S1")), (term, None), (CF, Some("S2"))]),
            [0, AFTER_VECTORS],
            "{name} then CF"
        );
    }
    for name in ["FA", "FC", "FD", "FM", "HM"] {
        let term = code(name);
        assert_eq!(
            run(vec![(IF, Some("S1")), (term, Some("S2")), (TF, Some("S3"))]),
            [0, 0, AFTER_VECTORS],
            "{name} then TF"
        );
    }
    for name in ["CF", "AF", "RF", "HA", "HF", "PI"] {
        let term = code(name);
        assert_eq!(
            run(vec![(IF, Some("S1")), (term, Some("S2")), (TF, Some("S3"))]),
            [0, 0, 1],
            "{name} then TF"
        );
    }
    // The mark ends with the point: the one after is joined again.
    assert_eq!(
        run(vec![
            (IF, Some("S1")),
            (VM, None),
            (TF, Some("S2")),
            (TF, Some("S3"))
        ]),
        [0, AFTER_VECTORS, 1]
    );
}

// REQ: OA-RTE-014
#[test]
fn a_runway_transition_is_used_only_when_the_runway_is_known() {
    // Derivation: the same SID with the runway known is the runway transition RW07 (a vector
    // climb and a course to RWX), then the common route and the transition.
    use oa_airspace::shell::route_parse::{
        resolve_item15_with, resolve_item15_with_runways, AmbiguityPolicy, Choices, Runways,
    };
    let m = procedures_world();
    let elements = ["SID1".to_owned(), "T2".to_owned()];
    let known = resolve_item15_with_runways(
        &m,
        &elements,
        Some(9000),
        "KAAA",
        "KBBB",
        &[],
        Choices {
            policy: AmbiguityPolicy::NearestPrevious,
            runways: Runways {
                departure: Some("07"),
                arrival: None,
            },
        },
    )
    .unwrap();
    assert_eq!(
        idents(&m, &known.route),
        ["RWX", "S1", "S2", "S3", "T1", "T2"]
    );
    let unknown = resolve_item15_with(
        &m,
        &elements,
        Some(9000),
        "KAAA",
        "KBBB",
        &[],
        AmbiguityPolicy::NearestPrevious,
    )
    .unwrap();
    assert_eq!(idents(&m, &unknown.route), ["S1", "S2", "S3", "T1", "T2"]);
}

// REQ: OA-RTE-014
#[test]
fn a_fix_that_a_transition_passes_joins_or_leaves_it_there_and_two_that_differ_are_refused() {
    // Derivation: STR2's transition E1 passes E2 on its way to C1, so a text that files E2 before
    // STR2 joins the transition at E2; a SID's transition T2 passes T1 on its way to T2, so a
    // text that files T1 after SID1 leaves it there, T2 not being flown. Two transitions of
    // STR4 pass E2 and go different ways from it, and the text does not say which: refused.
    let mut m = procedures_world();
    let star = model::proc_kind::STAR;
    let left = resolve_nas_route(&m, "KAAA.SID1.T1.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(idents(&m, &left.resolved.route), ["S1", "S2", "S3", "T1"]);
    procedure(
        &mut m,
        "KBBB",
        star,
        "STR4",
        &[
            (
                b'4',
                "E1",
                vec![(IF, Some("E1")), (TF, Some("E2")), (TF, Some("C1"))],
            ),
            (
                b'4',
                "R1",
                vec![(IF, Some("R1")), (TF, Some("E2")), (TF, Some("C3"))],
            ),
            (b'5', "", vec![(IF, Some("C1")), (TF, Some("C2"))]),
        ],
    );
    let e = resolve_nas_route(&m, "KAAA..Z1.E2.STR4.KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnsupportedProcedure)
    );
    assert_eq!(e.element.as_deref(), Some("STR4"));
}

// REQ: OA-RTE-014
#[test]
fn a_filed_fix_that_ends_several_sids_is_that_fix_and_no_sid_is_chosen_among_them() {
    // Derivation: SID1 and SID5 of KAAA both end at T2 (their transitions), so a text that files
    // T2 first does not say which SID it means; it is the point T2, as any filed fix is, and
    // neither procedure is expanded. With one SID ending there, the procedure is the one named
    // by its last fix (OA-NAM-038), as before.
    let mut m = procedures_world();
    let sid = model::proc_kind::SID;
    let one = resolve_nas_route(&m, "KAAA..T2..Z1..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(
        idents(&m, &one.resolved.route),
        ["S3", "T1", "T2", "Z1"],
        "one SID ends at T2: the transition is the route"
    );
    procedure(
        &mut m,
        "KAAA",
        sid,
        "SID5",
        &[(b'6', "T2", vec![(IF, Some("S1")), (TF, Some("T2"))])],
    );
    let two = resolve_nas_route(&m, "KAAA..T2..Z1..KBBB", Some(9000), &[]).unwrap();
    assert_eq!(idents(&m, &two.resolved.route), ["T2", "Z1"]);
}

// REQ: OA-RTE-014
#[test]
fn only_a_name_and_one_or_two_digits_is_read_as_a_procedure_revision() {
    // Derivation: SID1 is a procedure of the airport whose name without its digits is `SID`. A
    // name of `SID` and three digits is a revision of no procedure (they run to two digits) and
    // is dropped as any procedure name the cycle lacks; one with six digits is a radial and
    // distance, which is no procedure name at all and so is refused as a point.
    let m = procedures_world();
    let dropped = resolve_nas_route(&m, "KAAA.SID123.T2.KBBB", Some(9000), &[]).unwrap();
    assert_eq!(dropped.route.dropped_procedures, ["SID123"]);
    let e = resolve_nas_route(&m, "KAAA.SID090010..Z1.KBBB", Some(9000), &[]).unwrap_err();
    assert_eq!(
        e.reason,
        NasRouteReason::Element(Item15Reject::UnknownPoint)
    );
}
