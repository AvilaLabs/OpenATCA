//! Real SIDs and STARs of the FAA CIFP, expanded by the route resolver against a route-reference
//! snapshot built from the same cycle. Needs `OPENATCA_CIFP` (path to `FAACIFP18`) and
//! `OPENATCA_ROUTEREF` (the snapshot made by `oa-adapt build --route-reference` from that CIFP);
//! the test is `#[ignore]`d (run it with `--ignored`) and fails when either is unset.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::shell::nas_route::resolve_nas_route;
use oa_arinc424::{parse_reader, PathTerminator, Procedure, ProcedureKind, Route};
use std::fs::File;
use std::io::BufReader;

/// The leg kinds that end at no fix of the data (ARINC 424: a heading, a course, a vector or
/// an intercept to an altitude, a distance, a DME distance or a radial).
fn ends_at_no_fix(term: PathTerminator) -> bool {
    use PathTerminator::{CA, CD, CI, CR, VA, VD, VI, VM, VR};
    matches!(term, CA | CD | CI | CR | VA | VD | VI | VM | VR)
}

/// The fixes a route names in order, as the CIFP records give them.
fn fixes(route: &Route) -> Vec<String> {
    route
        .legs
        .iter()
        .filter(|leg| !ends_at_no_fix(leg.path_terminator))
        .filter_map(|leg| leg.fix.as_ref().map(|fix| fix.ident.clone()))
        .collect()
}

/// The fixes of the routes in order, a fix that repeats the one before it once.
fn joined(routes: &[&Route]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for fix in routes.iter().flat_map(|route| fixes(route)) {
        if out.last() != Some(&fix) {
            out.push(fix);
        }
    }
    out
}

fn idents(route: &oa_airspace::core::route::ConvertedRoute) -> Vec<String> {
    (0..usize::from(route.len))
        .map(|i| {
            let label = route.ident[i];
            String::from_utf8(label.bytes[..usize::from(label.len)].to_vec()).unwrap()
        })
        .collect()
}

// REQ: OA-RTE-014
#[test]
#[ignore = "needs OPENATCA_DATA real data"]
fn real_zjx_procedures_expand_as_the_cifp_has_them() {
    let cifp_path = std::env::var("OPENATCA_CIFP").expect("OPENATCA_CIFP is not set");
    let ref_path = std::env::var("OPENATCA_ROUTEREF").expect("OPENATCA_ROUTEREF is not set");
    // seal-allow: an ignored test of the local FAA CIFP, a public input named by the caller's environment.
    let file = File::open(&cifp_path).unwrap();
    let cifp = parse_reader(BufReader::with_capacity(1 << 16, file), &cifp_path).unwrap();
    // seal-allow: an ignored test of a route reference snapshot built from public FAA data.
    let bytes = std::fs::read(&ref_path).unwrap();
    let model = oa_airspace::snapshot::decode(&bytes).unwrap();
    // The procedures the diagnosis of the beacon-code join found on the ZJX hour, each at one
    // airport that has it.
    let named = [
        ("KAPF", "CSHEL8"),
        ("KCLT", "ICONS8"),
        ("KATL", "GAIRY2"),
        ("KAPF", "SHFTY6"),
        ("KATL", "GNDLF3"),
        ("KFLL", "CUUDA3"),
        ("KRDU", "DMSTR2"),
        ("KSRQ", "BANGZ2"),
        ("KCLT", "STOCR7"),
        ("KBCT", "CLMNT3"),
        ("KSRQ", "LUBBR4"),
        ("KSFB", "TTHOR3"),
        ("KBOS", "ROBUC3"),
        ("KTPA", "BAYPO2"),
    ];
    let mut checked = 0;
    for (airport, name) in named {
        let procedure: &Procedure = cifp
            .procedures
            .iter()
            .find(|p| {
                p.airport_ident == airport && p.ident == name && p.kind != ProcedureKind::Approach
            })
            .unwrap_or_else(|| panic!("{airport} {name} is not in the CIFP"));
        let sid = procedure.kind == ProcedureKind::Sid;
        // ARINC 424 route types: a SID's runway transitions are 1, 4, F and T, its common
        // routes 2, 5 and M, its enroute transitions 3, 6, S and V; a STAR's enroute
        // transitions are 1, 4, 7 and F, its common routes 2, 5, 8 and M, its runway
        // transitions 3, 6, 9 and S.
        let common = |route: &&Route| {
            matches!(route.route_type, '2' | '5' | 'M') || (!sid && route.route_type == '8')
        };
        let enroute = |route: &&Route| {
            if sid {
                matches!(route.route_type, '3' | '6' | 'S' | 'V')
            } else {
                matches!(route.route_type, '1' | '4' | '7' | 'F')
            }
        };
        let commons: Vec<&Route> = procedure.routes.iter().filter(common).collect();
        assert!(commons.len() <= 1, "{airport} {name}");
        let transitions: Vec<&Route> = procedure.routes.iter().filter(enroute).collect();
        // The route and the procedure's far end: a SID is filed first, a STAR last.
        let text = |transition: Option<&Route>| match (sid, transition) {
            (true, Some(t)) => format!("{airport}.{name}.{}.KBBB", t.transition),
            (true, None) => format!("{airport}.{name}.KBBB"),
            (false, Some(t)) => format!("KAAA..{}.{name}.{airport}", t.transition),
            // A lone STAR name would be read as a SID of the first airport, so the common
            // route is filed from its first fix.
            (false, None) => match commons
                .first()
                .and_then(|route| fixes(route).into_iter().next())
            {
                Some(first) => format!("KAAA..{first}.{name}.{airport}"),
                None => format!("KAAA..{name}.{airport}"),
            },
        };
        // A text with a transition, for every transition the procedure has. A transition whose
        // name is also another point of the snapshot (`CHS`, a VOR and an airport) is filed
        // from a departure that decides which it is; the test has no departure, so it is left.
        for transition in &transitions {
            let same_name = (0..model.points.kind.len())
                .filter(|row| {
                    let named = |ix| {
                        oa_airspace::model::str_at(&model.strings, ix)
                            == Some(transition.transition.as_str())
                    };
                    named(model.points.ident[*row]) || named(model.points.alt_ident[*row])
                })
                .count();
            if same_name != 1 {
                continue;
            }
            let mut routes: Vec<&Route> = Vec::new();
            if sid {
                routes.extend(&commons);
                routes.push(transition);
            } else {
                routes.push(transition);
                routes.extend(&commons);
            }
            let expected = joined(&routes);
            let line = text(Some(transition));
            // KAAA and KBBB are not airports of the snapshot: the other end is any fix the
            // route is filed from or to, which the resolver does not need to look up.
            let got = resolve_nas_route(&model, &line, Some(35_000), &[]);
            let Ok(ok) = got else {
                panic!("{line}: {:?}", got.err());
            };
            let got = idents(&ok.resolved.route);
            assert_eq!(got, expected, "{line}");
            checked += 1;
        }
        // And the procedure by its name alone: its common route, when it has one.
        if let [only] = commons.as_slice() {
            let line = text(None);
            let ok = resolve_nas_route(&model, &line, Some(35_000), &[])
                .unwrap_or_else(|e| panic!("{line}: {e:?}"));
            assert_eq!(idents(&ok.resolved.route), joined(&[only]), "{line}");
            checked += 1;
        }
    }
    assert!(checked >= 14, "only {checked} expansions were checked");
}
