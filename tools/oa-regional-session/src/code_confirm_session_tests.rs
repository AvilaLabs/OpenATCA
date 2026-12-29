//! The position check of a code join through the real session (OA-FLT-084): a plan joined to a
//! track by its beacon code is drawn and judged only while the track is where the plan expects it.
//! Flight data, route and surveillance rows go into the runtime; the drawn plan is read from the
//! frame's flight rows and the route conformance from the text the scope draws. No observed track,
//! route source or store is made by hand.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::entry_audit::Stamp;
use crate::input::NormalizedEvent;
use crate::input_log::{apply_with, InputSide, LogInput, LogReader, LoggedSession};
use crate::plan_confirm::{ConfirmFrame, Outcome};
use crate::route_conform::RouteConformSetup;
use crate::runtime::read_frame::published::offer_of;
use crate::runtime::{
    regional_adaptation_sha256, regional_association_tally, regional_confirm_last,
    regional_enable_association_tally, regional_enable_route_conform, regional_new, regional_step,
    regional_text_rows_for_test, RegionalRuntime,
};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_airspace::core::model;
use oa_display_interface as dif;

const SECOND: i64 = 1_000_000_000;
/// The time of cutoff 0, as the beacon join's tests have it.
const START: i64 = 1_800_000_000_000_000_000;
const ROUTE_A: &str = "FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-";
/// From FIXA to FIXC, 41.5 N 86.0 W: a line that leaves the aircraft of the scene 40 NM behind.
const ROUTE_NORTH: &str = "FIX:FIXA:K1:1:- DCT:FIXC:K1:1:-";
const GUFI: u128 = 1;
const AIRCRAFT: u32 = 0x00ab_c101;
const OTHER: u32 = 0x00ab_c102;
/// The address a plan states for an aircraft that has no track: its code may join it all the same,
/// and its route is in the store, which keys a route by an address.
const GHOST: u32 = 0x00ab_c1ff;
const CODE: &str = "4123";
/// 10 km north of the route A line at 86.0 W: inside the corridor, far outside a 1 NM limit.
const NEAR_ROUTE: (i32, i32) = (410_899_000, -860_000_000);
/// 25 km north of it: outside the corridor.
const OFF_ROUTE: (i32, i32) = (412_248_000, -860_000_000);
/// 20 km east of the departure airport KAAA (41.0 N 87.0 W), and 150 km north of it.
const NEAR_AIRPORT: (i32, i32) = (410_000_000, -867_650_000);
const FAR_FROM_AIRPORTS: (i32, i32) = (423_490_000, -870_000_000);

fn setup() -> RouteConformSetup {
    RouteConformSetup {
        limit_mm: 1_852_000,
        raise_after: 2,
        clear_after: 2,
        gap_s: 600,
        work_cap: 100,
    }
}

fn add_point(model: &mut model::Model, kind: u8, ident: &str, region: &str, at: (i32, i32)) {
    let intern = |model: &mut model::Model, text: &str| {
        let raw = model.strings.offsets.len() - 1;
        let index = model::StrIx::new(u32::try_from(raw).unwrap());
        model.strings.text.push_str(text);
        model
            .strings
            .offsets
            .push(u32::try_from(model.strings.text.len()).unwrap());
        index
    };
    let ident = intern(model, ident);
    let region = intern(model, region);
    model.points.kind.push(kind);
    model.points.lat.push(at.0);
    model.points.lon.push(at.1);
    model.points.elev_ft.push(model::ELEV_NONE);
    model.points.ident.push(ident);
    model.points.alt_ident.push(model::StrIx::NONE);
    model.points.region.push(region);
    model.points.scope.push(model::StrIx::NONE);
    model.points.name.push(model::StrIx::NONE);
    for (column, value) in [
        (0, false),
        (1, false),
        (2, true),
        (3, false),
        (4, false),
        (5, false),
        (6, false),
    ] {
        let target = match column {
            0 => &mut model.points.src_nasr,
            1 => &mut model.points.src_cifp,
            2 => &mut model.points.in_area,
            3 => &mut model.points.cls_b,
            4 => &mut model.points.cls_c,
            5 => &mut model.points.cls_d,
            _ => &mut model.points.cls_e,
        };
        model::bit_push(target, value);
    }
}

/// The synthetic adaptation (FIXA 41 N 87 W, FIXB 41 N 85 W) with FIXC, 41.5 N 86.0 W, and the
/// airports KAAA at FIXA and KBBB at FIXB.
fn runtime() -> RegionalRuntime {
    let mut model = crate::cli::synthetic_model().unwrap();
    add_point(
        &mut model,
        model::point_kind::FIX,
        "FIXC",
        "K1",
        (415_000_000, -860_000_000),
    );
    add_point(
        &mut model,
        model::point_kind::AIRPORT,
        "KAAA",
        "K1",
        (410_000_000, -870_000_000),
    );
    add_point(
        &mut model,
        model::point_kind::AIRPORT,
        "KBBB",
        "K1",
        (410_000_000, -850_000_000),
    );
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let config = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    regional_new(model, oa_sha256::sha256(&bytes), *b"ZAU1", config).unwrap()
}

/// One scene: a plan with the code 4123 and a track that squawks it.
#[derive(Clone, Copy)]
struct Scene {
    at: (i32, i32),
    altitude_ft: i32,
    assigned_ft: i32,
    /// The filed route; none files none.
    route: Option<&'static str>,
    /// The address the plan states, if any; the track at that address gives the plan's callsign.
    plan_address: Option<u32>,
    /// A second aircraft at this place, at [`OTHER`], squawking nothing.
    other: Option<(i32, i32)>,
    /// The plan holds the code.
    code: bool,
    /// A route amendment: (second, text).
    amend: Option<(i64, &'static str)>,
    /// A second at which the assigned level changes: (second, feet).
    reassign: Option<(i64, i32)>,
    /// The callsign the aircraft says.
    said: Option<&'static str>,
}

const BASE: Scene = Scene {
    at: NEAR_ROUTE,
    altitude_ft: 10_000,
    assigned_ft: 10_000,
    route: Some(ROUTE_A),
    plan_address: Some(GHOST),
    other: None,
    code: true,
    amend: None,
    reassign: None,
    said: Some("ABC101"),
};

/// Numbers the rows of one run, so every row's sequence is its own.
struct Rows(u64);

impl Rows {
    fn row(
        &mut self,
        receipt: i64,
        source_ns: i64,
        source: &str,
        address: u32,
        body: &str,
    ) -> NormalizedEvent {
        self.0 += 1;
        crate::test_texts::parse(&format!(
            "v1\t{receipt}\t{source_ns}\t{}\t{source}\t{GUFI:032X}\t{address:06X}\tZAU1\t{body}",
            self.0
        ))
        .expect("valid synthetic row")
    }
}

/// The rows of the cutoff at `second`: two reports of the aircraft, then (at the first) the plan,
/// then the amendments.
fn cutoff(rows: &mut Rows, scene: &Scene, second: i64) -> ReceiptBatch {
    let t = START + second * SECOND;
    let mut events = Vec::new();
    let call = |address| {
        let own = (scene.plan_address == Some(address)).then_some("ABC101");
        let said = scene.said.filter(|_| address == AIRCRAFT).or(own);
        said.map_or(String::new(), |name| format!("\tCALLSIGN\t{name}"))
    };
    for source_ns in [t - SECOND / 2, t] {
        events.push(rows.row(
            t,
            source_ns,
            "SURVEILLANCE",
            AIRCRAFT,
            &format!(
                "POS\t{}\t{}\t{}\t0\t0\t0{}\tACCURACY\t10000\t2000\t0\tOK\tSQUAWK\t{CODE}",
                scene.at.0,
                scene.at.1,
                scene.altitude_ft,
                call(AIRCRAFT)
            ),
        ));
        if let Some(at) = scene.other {
            events.push(rows.row(
                t,
                source_ns,
                "SURVEILLANCE",
                OTHER,
                &format!(
                    "POS\t{}\t{}\t30000\t0\t0\t0{}\tACCURACY\t10000\t2000\t0\tOK",
                    at.0,
                    at.1,
                    call(OTHER)
                ),
            ));
        }
    }
    let flight =
        |rows: &mut Rows, body: &str, address: u32| rows.row(t, t, "FLIGHT", address, body);
    if second == 1 {
        let plan = "PLAN00000001";
        events.push(flight(rows, &format!("FLIGHT\tPLAN\t{plan}\t2"), 0));
        if let Some(address) = scene.plan_address {
            events.push(flight(rows, "FLIGHT\tADDRESS", address));
        }
        events.push(flight(
            rows,
            "FLIGHT\tIDENTITY_PARTIAL\tABC101\tKAAA\tKBBB",
            0,
        ));
        events.push(flight(
            rows,
            &format!("FLIGHT\tASSIGNED\t{}", scene.assigned_ft),
            0,
        ));
        events.push(flight(rows, "FLIGHT\tOWNER\tSECTOR1", 0));
        if scene.code {
            events.push(flight(rows, &format!("FLIGHT\tBEACON\t{CODE}"), 0));
        }
        if let Some(route) = scene.route {
            events.push(rows.row(
                t,
                t,
                "ROUTE",
                scene.plan_address.unwrap_or(0),
                &format!("FILED_ROUTE\t{plan}\tFIXB\t{route}"),
            ));
        }
    }
    if let Some((_, feet)) = scene.reassign.filter(|(at, _)| *at == second) {
        events.push(flight(rows, &format!("FLIGHT\tASSIGNED\t{feet}"), 0));
    }
    if let Some((_, route)) = scene.amend.filter(|(at, _)| *at == second) {
        events.push(rows.row(
            t,
            t,
            "ROUTE",
            scene.plan_address.unwrap_or(0),
            &format!("FILED_ROUTE\tPLAN00000001\tFIXB\t{route}"),
        ));
    }
    ReceiptBatch {
        route_text: crate::test_texts::compact(&mut events),
        receipt_ns: t,
        source_clock_regressions: 0,
        events,
    }
}

/// What one cutoff showed of the scene's flight.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
    drawn: Option<u128>,
    /// The scope draws the route alert (`RTE`).
    rte: bool,
    confirm: ConfirmFrame,
    digest: [u8; 32],
}

fn run(scene: &Scene, seconds: i64, conform: bool) -> Vec<Shown> {
    let mut runtime = runtime();
    if conform {
        regional_enable_route_conform(&mut runtime, setup()).unwrap();
    }
    let mut rows = Rows(0);
    (1..=seconds)
        .map(|second| {
            let frame = regional_step(&mut runtime, &cutoff(&mut rows, scene, second)).unwrap();
            Shown {
                drawn: frame
                    .flights
                    .iter()
                    .find(|row| row.address == AIRCRAFT)
                    .and_then(|row| row.view.as_ref())
                    .map(|view| view.gufi),
                rte: regional_text_rows_for_test(&runtime)
                    .iter()
                    .any(|row| row.split(' ').any(|word| word == "RTE")),
                confirm: regional_confirm_last(&runtime).unwrap(),
                digest: frame.surveillance.frame_sha256,
            }
        })
        .collect()
}

fn last(shown: &[Shown]) -> &Shown {
    shown.last().unwrap()
}

// Derivation: the plan holds code 4123 and no address; its route runs along 41.0 N and the aircraft,
// squawking 4123, is 10 km north of it, inside the 10 NM corridor. The join is confirmed, so the
// plan is the track's drawn plan and the route conformance judges it against the 1 NM limit: the
// aircraft is off its route and the scope draws `RTE`.
// REQ: OA-FLT-084
#[test]
fn a_code_join_on_the_route_corridor_is_confirmed_and_drives_the_drawn_plan_and_conformance() {
    let shown = run(&BASE, 8, true);
    let end = last(&shown);
    assert_eq!(end.drawn, Some(GUFI));
    assert!(end.rte, "the confirmed plan's route is judged");
    assert_eq!((end.confirm.code_joins, end.confirm.confirmed), (1, 1));
    assert_eq!(
        end.confirm.by_outcome[Outcome::OnRoute.index()],
        1,
        "{:?}",
        end.confirm
    );
}

// Derivation: a plan that states no address at all (only the beacon code joins it) is keyed by the
// plan, address 0, in the route store, so its route resolves and the join on its corridor is confirmed
// like any other. Before the store keyed by plan this plan had no route and stayed unconfirmed.
// REQ: OA-FLT-084
#[test]
fn a_plan_with_no_address_stores_its_route_and_its_code_join_is_confirmed_on_it() {
    let scene = Scene {
        plan_address: None,
        ..BASE
    };
    let shown = run(&scene, 8, true);
    let end = last(&shown);
    assert_eq!(end.drawn, Some(GUFI));
    assert!(end.rte, "the confirmed plan's route is judged");
    assert_eq!(
        end.confirm.by_outcome[Outcome::OnRoute.index()],
        1,
        "{:?}",
        end.confirm
    );
}

// Derivation: the same scene with the aircraft 25 km north of the route, outside the corridor: the
// code join stands (it still answers the conflict alert's question) but is not confirmed, so no
// plan is drawn and no route is judged.
// REQ: OA-FLT-084
#[test]
fn just_outside_the_corridor_the_code_join_is_not_confirmed_and_draws_nothing() {
    let scene = Scene {
        at: OFF_ROUTE,
        ..BASE
    };
    let shown = run(&scene, 8, true);
    let end = last(&shown);
    assert_eq!(end.drawn, None);
    assert!(!end.rte);
    assert_eq!(
        (
            end.confirm.code_joins,
            end.confirm.confirmed,
            end.confirm.unconfirmed
        ),
        (1, 0, 1)
    );
    assert_eq!(
        end.confirm.by_outcome[Outcome::Outside.index()],
        1,
        "{:?}",
        end.confirm
    );
    let mut runtime = runtime();
    let mut rows = Rows(0);
    for second in 1..=8 {
        regional_step(&mut runtime, &cutoff(&mut rows, &scene, second)).unwrap();
    }
    assert!(
        crate::runtime::regional_plan_joined(&runtime, AIRCRAFT),
        "it is still joined by the code, for the conflict alert"
    );
}

// Derivation: the plan files no route; the aircraft is 20 km from KAAA, the plan's departure
// airport, which the adaptation holds, so the join is confirmed and the plan is drawn; 150 km north
// of it, and far from KBBB too, it is not.
// REQ: OA-FLT-084
#[test]
fn with_no_resolved_route_a_code_join_near_the_departure_airport_is_confirmed_and_far_from_it_not()
{
    let near = run(
        &Scene {
            route: None,
            at: NEAR_AIRPORT,
            ..BASE
        },
        8,
        true,
    );
    assert_eq!(last(&near).drawn, Some(GUFI));
    assert_eq!(
        last(&near).confirm.by_outcome[Outcome::NearAirport.index()],
        1,
        "{:?}",
        last(&near).confirm
    );
    let far = run(
        &Scene {
            route: None,
            at: FAR_FROM_AIRPORTS,
            ..BASE
        },
        8,
        true,
    );
    assert_eq!(last(&far).drawn, None);
    assert_eq!(
        last(&far).confirm.by_outcome[Outcome::Far.index()],
        1,
        "{:?}",
        last(&far).confirm
    );
}

// Derivation: the aircraft is on the route and level at 10,000 ft; the plan's assigned level is
// 20,000 ft, which it is neither at nor climbing toward: not confirmed.
// REQ: OA-FLT-084
#[test]
fn a_level_the_plan_does_not_state_is_not_confirmed() {
    let shown = run(
        &Scene {
            assigned_ft: 20_000,
            ..BASE
        },
        8,
        true,
    );
    assert_eq!(last(&shown).drawn, None);
    assert_eq!(
        last(&shown).confirm.by_outcome[Outcome::Altitude.index()],
        1,
        "{:?}",
        last(&shown).confirm
    );
}

// Derivation: the aircraft stands 10 km north of route A and the join is confirmed from the first
// cutoff the track is joined; at cutoff 5 the route is amended to the line from FIXA to FIXC, which
// the aircraft is 40 NM from. At that cutoff the join is unconfirmed, the plan is no longer drawn,
// the departure is counted once, and the alert the route conformance raised on the old route is not
// raised on the new one.
// REQ: OA-FLT-084
#[test]
fn a_confirmed_join_that_leaves_the_corridor_is_unconfirmed_at_once_and_counted() {
    let shown = run(
        &Scene {
            amend: Some((5, ROUTE_NORTH)),
            ..BASE
        },
        8,
        true,
    );
    let drawn: Vec<bool> = shown.iter().map(|s| s.drawn.is_some()).collect();
    assert!(drawn[3], "cutoff 4 is confirmed");
    assert!(!drawn[4], "cutoff 5, the amendment, is not");
    let left: Vec<u32> = shown.iter().map(|s| s.confirm.left).collect();
    assert_eq!(left.iter().sum::<u32>(), 1, "counted once: {left:?}");
    assert_eq!(left[4], 1);
    assert_eq!(
        shown[4].confirm.by_outcome[Outcome::Outside.index()],
        1,
        "{:?}",
        shown[4].confirm
    );
}

// Derivation: the same for a level: the plan is reassigned 20,000 ft at cutoff 5, and the join is
// unconfirmed at that cutoff.
// REQ: OA-FLT-084
#[test]
fn a_confirmed_join_whose_level_stops_fitting_is_unconfirmed_at_once_and_counted() {
    let shown = run(
        &Scene {
            reassign: Some((5, 20_000)),
            ..BASE
        },
        8,
        true,
    );
    assert!(shown[3].drawn.is_some());
    assert_eq!(shown[4].drawn, None);
    assert_eq!(shown[4].confirm.left, 1);
}

// Derivation: the plan states the aircraft's address and callsign and holds the code; the aircraft
// is 25 km off the route, where a code join is not confirmed. The address join draws the plan all
// the same, as it does when the plan holds no code at all: the check does not touch it, and the
// two runs show the same plan and the same frame.
// REQ: OA-FLT-084
#[test]
fn an_address_join_is_unaffected_by_the_check() {
    let with = Scene {
        at: OFF_ROUTE,
        plan_address: Some(AIRCRAFT),
        ..BASE
    };
    let without = Scene {
        code: false,
        ..with
    };
    let a = run(&with, 8, true);
    let b = run(&without, 8, true);
    assert_eq!(last(&a).drawn, Some(GUFI));
    assert_eq!(last(&b).drawn, Some(GUFI));
    assert_eq!(
        last(&a).confirm.confirmed,
        0,
        "the code join itself is not confirmed"
    );
    assert_eq!(last(&a).confirm.code_joins, 1);
    assert_eq!(last(&b).confirm.code_joins, 0);
    assert_eq!(
        a.iter()
            .map(|s| (s.drawn, s.rte, s.digest))
            .collect::<Vec<_>>(),
        b.iter()
            .map(|s| (s.drawn, s.rte, s.digest))
            .collect::<Vec<_>>()
    );
}

// Derivation: the measurement keeps what the check found over the run. The scene runs 8 cutoffs, a
// plan that agrees with its own address on the aircraft and is on its route is confirmed and counted
// as an agreeing pick; the run's tally holds it.
// REQ: OA-FLT-084
#[test]
fn the_run_s_tally_counts_confirmed_and_agreeing_joins() {
    let mut runtime = runtime();
    regional_enable_association_tally(&mut runtime).unwrap();
    let mut rows = Rows(0);
    let scene = Scene {
        plan_address: Some(AIRCRAFT),
        ..BASE
    };
    for second in 1..=8 {
        regional_step(&mut runtime, &cutoff(&mut rows, &scene, second)).unwrap();
    }
    let tally = regional_association_tally(&runtime).unwrap().unwrap().join;
    assert_eq!(tally.confirm.confirmed_plans.len(), 1);
    assert_eq!(tally.confirm.unconfirmed_plans.len(), 0);
    assert_eq!(tally.confirm.agree_confirmed.len(), 1);
    assert_eq!(tally.both_agree.len(), 1);
    assert_eq!(tally.confirm.left, 0);
    assert!(tally.confirm.agree_frames[1] > 0);
    assert_eq!(tally.confirm.agree_frames[0], tally.confirm.agree_frames[1]);
}

// Derivation: the plan holds the code 4123 and states the address of the aircraft at OTHER, which is
// on the scene and squawks nothing; the aircraft at AIRCRAFT squawks 4123 and is on the plan's route.
// The code alone picks AIRCRAFT, the address refuses the pick, so it is no join and is never drawn:
// the plan is drawn on OTHER by its address. The measurement checks the refused pick all the same
// and counts it as one the check would have confirmed.
// REQ: OA-FLT-084
#[test]
fn a_pick_the_address_refused_is_measured_and_never_drawn() {
    let scene = Scene {
        plan_address: Some(OTHER),
        other: Some(NEAR_AIRPORT),
        ..BASE
    };
    let mut runtime = runtime();
    regional_enable_association_tally(&mut runtime).unwrap();
    let mut rows = Rows(0);
    let mut drawn = Vec::new();
    for second in 1..=8 {
        let frame = regional_step(&mut runtime, &cutoff(&mut rows, &scene, second)).unwrap();
        drawn = frame
            .flights
            .iter()
            .map(|row| (row.address, row.view.as_ref().map(|view| view.gufi)))
            .collect();
    }
    assert_eq!(drawn, vec![(AIRCRAFT, None), (OTHER, Some(GUFI))]);
    let tally = regional_association_tally(&runtime).unwrap().unwrap().join;
    assert_eq!(tally.both_disagree.len(), 1);
    assert_eq!(tally.confirm.disagree_confirmed.len(), 1);
    assert_eq!(tally.by_code.len(), 0, "no join was made");
    let end = regional_confirm_last(&runtime).unwrap();
    assert_eq!(end.code_joins, 0);
}

// Derivation: the aircraft is on the route with the plan's code and says another flight's callsign:
// the place alone would confirm the join, the name vetoes it, so no plan is drawn and no route
// judged, while the code join still answers the conflict alert. Saying the plan's callsign with the
// priority prefix or a padded number is the same flight.
// REQ: OA-FLT-093
#[test]
fn a_track_that_says_another_callsign_is_not_confirmed_by_its_code() {
    let other = run(
        &Scene {
            said: Some("XYZ9"),
            ..BASE
        },
        8,
        true,
    );
    let end = last(&other);
    assert_eq!(end.drawn, None);
    assert!(!end.rte);
    assert_eq!((end.confirm.code_joins, end.confirm.confirmed), (1, 0));
    assert_eq!(
        end.confirm.by_outcome[Outcome::OtherName.index()],
        1,
        "{:?}",
        end.confirm
    );
    for said in ["ABC101", "LABC101", "ABC0101", "XY101"] {
        let scene = Scene {
            said: Some(said),
            ..BASE
        };
        assert_eq!(last(&run(&scene, 8, true)).drawn, Some(GUFI), "{said}");
    }
}

// Derivation: the aircraft says no callsign. It has not been tracked long enough to be taken for
// one that says none, so its place confirms nothing for 30 s; from then on the place decides.
// REQ: OA-FLT-093
#[test]
fn a_track_that_has_said_no_callsign_is_confirmed_only_after_30_s_without_one() {
    let scene = Scene { said: None, ..BASE };
    let shown = run(&scene, 40, true);
    let end = last(&shown);
    assert_eq!(end.drawn, Some(GUFI));
    let first = shown.iter().position(|s| s.drawn.is_some()).unwrap();
    assert!((30..=33).contains(&first), "drawn from cutoff {first}");
    assert_eq!(
        shown[first - 1].confirm.by_outcome[Outcome::NoNameYet.index()],
        1,
        "{:?}",
        shown[first - 1].confirm
    );
}

// Derivation: the plan is ABC101 and the aircraft, outside the corridor, squawks its code. Saying
// ABC101 or nothing it is offered the plan as unconfirmed; saying another flight's callsign it is
// not. The conflict alert's question, whether the track has a plan, is answered the same.
// REQ: OA-FLT-097
#[test]
fn an_unconfirmed_code_join_is_not_offered_on_a_track_that_says_another_callsign() {
    let offer = |said| {
        let scene = Scene {
            at: OFF_ROUTE,
            said,
            ..BASE
        };
        let mut runtime = runtime();
        let mut rows = Rows(0);
        let mut view = None;
        for second in 1..=8 {
            let frame = regional_step(&mut runtime, &cutoff(&mut rows, &scene, second)).unwrap();
            view = frame.flight_data.into_iter().next();
        }
        (
            offer_of(&runtime, &view.unwrap()),
            crate::runtime::regional_plan_joined(&runtime, AIRCRAFT),
            crate::runtime::regional_code_offer_withheld(&runtime),
        )
    };
    let offered = Ok((dif::JOIN_CODE_UNCONFIRMED, AIRCRAFT));
    assert_eq!(offer(Some("ABC101")), (offered, true, false));
    assert_eq!(offer(None), (offered, true, false));
    assert_eq!(offer(Some("XYZ202")), (Err(AIRCRAFT), true, true));
}

fn logged(scene: &Scene, seconds: i64) -> (Vec<u8>, Vec<String>) {
    let mut session = LoggedSession::new(runtime(), Vec::new(), 1_000, 64 << 20).unwrap();
    let mut rows = Rows(0);
    let mut inputs = vec![LogInput::EnableRouteConform(setup())];
    for second in 1..=seconds {
        inputs.push(LogInput::Step {
            batch: cutoff(&mut rows, scene, second),
            stamp: Stamp {
                wall_ms: 1_700_000_000_000 + second * 1_000,
                monotonic_ns: u64::try_from(second * SECOND).unwrap(),
            },
        });
    }
    let lines = inputs
        .iter()
        .map(|input| {
            session
                .apply(input)
                .expect("the log takes the input")
                .evidence
                .line()
        })
        .collect();
    (session.into_log().into_inner(), lines)
}

// Derivation: the scene with the amendment that takes the aircraft out of the corridor, run live and
// replayed from its log, gives the same evidence line (frame, pixel, state and alert digests) at
// every record, and a second live run gives the same frames and counts: a confirmation is a function
// of the events alone.
// REQ: OA-FLT-084, OA-REG-077
#[test]
fn the_same_events_give_the_same_confirmations_live_replayed_and_on_a_second_runtime() {
    let scene = Scene {
        amend: Some((5, ROUTE_NORTH)),
        ..BASE
    };
    let first = run(&scene, 8, true);
    assert_eq!(first, run(&scene, 8, true));
    assert!(first.iter().any(|s| s.drawn.is_some()) && first.iter().any(|s| s.confirm.left == 1));
    let (bytes, live) = logged(&scene, 8);
    let mut replay = runtime();
    let adaptation = regional_adaptation_sha256(&replay);
    let mut reader = LogReader::new(&bytes, &adaptation).unwrap();
    let mut side = InputSide::none();
    let mut lines = Vec::new();
    while let Some((_, input)) = reader.next_record().unwrap() {
        lines.push(apply_with(&mut replay, &mut side, &input).evidence.line());
    }
    assert_eq!(lines, live);
    assert_eq!(
        regional_confirm_last(&replay),
        Some(last(&first).confirm),
        "the replay ends with the live run's counts"
    );
}

// Derivation: the table of the cutoff and the airports are reserved when the buffers are made and
// keep that capacity over every cutoff (OA-REG-081).
// REQ: OA-REG-081
#[test]
fn the_confirmation_buffers_keep_their_reserved_size_across_cutoffs() {
    let scene = Scene {
        amend: Some((5, ROUTE_NORTH)),
        ..BASE
    };
    let mut runtime = runtime();
    let mut rows = Rows(0);
    let mut bytes = Vec::new();
    for second in 1..=8 {
        regional_step(&mut runtime, &cutoff(&mut rows, &scene, second)).unwrap();
        bytes.push(crate::runtime::regional_confirm_reserved_bytes(&runtime).unwrap());
    }
    assert!(bytes.iter().all(|&b| b == bytes[0] && b > 0), "{bytes:?}");
}
