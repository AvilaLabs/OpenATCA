//! The NAS route text of a filed route in the runtime's route stage (OA-FLT-073): the flight's own
//! key, the level, and the counts. The flight is the one of the SFDPS fixture message.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::flight::{
    flight_apply_event, flight_driver_new, flight_view_for_gufi, FlightDriver, FlightDriverConfig,
};
use crate::input::{EventKind, NormalizedEvent, SourceKind, NO_REQUESTED_ALTITUDE};
use crate::nas_route_stage::{is_nas_text, level_for, stage, LevelSource, NasRouteState};
use crate::route::{route_store_new, RouteStage};
use oa_regional_input::recordings::test_support::sfdps_route_text_adaptation;

const GUFI: &str = "11111111-2222-3333-4444-555555555555";

/// The flight of the fixture message applied to a driver, and the message's filed route event.
fn flight_with_route(
    route: &str,
    requested_ft: Option<i32>,
    assigned_ft: Option<i32>,
) -> (FlightDriver, NormalizedEvent, crate::input::RouteTexts) {
    let (adapted, _) = sfdps_route_text_adaptation(route, requested_ft, assigned_ft);
    let mut driver = flight_driver_new(FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .unwrap();
    let mut filed = None;
    for event in &adapted.events {
        if event.source == SourceKind::Flight {
            flight_apply_event(&mut driver, event).unwrap();
        } else if matches!(event.kind, EventKind::FiledRoute { .. }) {
            filed = Some(*event);
        }
    }
    (
        driver,
        filed.expect("the message carries a route text"),
        adapted.route_text,
    )
}

fn run(
    driver: &mut FlightDriver,
    event: &NormalizedEvent,
    texts: &crate::input::RouteTexts,
    state: &mut NasRouteState,
) -> RouteStage {
    let model = crate::cli::synthetic_model().unwrap();
    stage(
        &route_store_new([0; 32]),
        &model,
        driver,
        state,
        event,
        texts,
    )
    .unwrap()
}

// REQ: OA-FLT-073
#[test]
fn a_route_text_is_keyed_by_the_flights_own_key_and_resolved_at_the_requested_altitude() {
    // Derivation: the fixture flight has GUFI 11111111-..., address ABCDEF, centre ZXX and
    // requests 35,000 ft. Its text KAAA..FIXA..FIXB..KBBB names two fixes of the synthetic model
    // and resolves to two points. The staged revision carries the key from the flight table (the
    // event itself has address 0), the level came from the request, and the count says so.
    let (mut driver, event, texts) =
        flight_with_route("KAAA..FIXA..FIXB..KBBB", Some(35_000), Some(24_000));
    let EventKind::FiledRoute {
        requested_altitude_ft,
        ..
    } = event.kind
    else {
        panic!("a filed route");
    };
    assert_eq!(requested_altitude_ft, 35_000);
    assert_eq!(event.identity.aircraft_address, 0);
    let mut state = NasRouteState::default();
    let RouteStage::Revision(revision) = run(&mut driver, &event, &texts, &mut state) else {
        panic!("the text resolves");
    };
    assert_eq!(revision.converted.len, 2);
    assert_eq!(revision.evidence.key.aircraft_address, 0xABCDEF);
    assert_eq!(revision.evidence.key.centre, *b"ZXX\0");
    assert_eq!(
        revision.evidence.key.gufi,
        oa_fixm::parse_uuid(GUFI.as_bytes()).unwrap().to_be_bytes()
    );
    let counts = &state.counts;
    assert_eq!(
        (counts.texts, counts.resolved, counts.level_requested),
        (1, 1, 1)
    );
    assert_eq!((counts.level_assigned, counts.level_neither), (0, 0));
    assert!(counts.refused.is_empty());
}

// REQ: OA-FLT-073
#[test]
fn the_level_is_the_request_then_the_assigned_altitude_then_none_and_is_counted() {
    // Derivation: with a request the level is the request; with none the assigned simple altitude
    // (24,000 ft); with neither there is no level. Each is counted under its own name.
    let gufi = oa_fixm::parse_uuid(GUFI.as_bytes()).unwrap();
    for (requested, assigned, want, source) in [
        (
            Some(35_000),
            Some(24_000),
            Some(35_000),
            LevelSource::Requested,
        ),
        (None, Some(24_000), Some(24_000), LevelSource::Assigned),
        (None, None, None, LevelSource::Neither),
    ] {
        let (mut driver, event, texts) =
            flight_with_route("KAAA..FIXA..FIXB..KBBB", requested, assigned);
        let view = flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", event.receipt_ns / 1_000_000)
            .unwrap();
        let EventKind::FiledRoute {
            requested_altitude_ft,
            ..
        } = event.kind
        else {
            panic!("a filed route");
        };
        assert_eq!(level_for(requested_altitude_ft, &view), (want, source));
        let mut state = NasRouteState::default();
        run(&mut driver, &event, &texts, &mut state);
        let c = &state.counts;
        assert_eq!(
            (c.level_requested, c.level_assigned, c.level_neither),
            (
                u64::from(source == LevelSource::Requested),
                u64::from(source == LevelSource::Assigned),
                u64::from(source == LevelSource::Neither)
            )
        );
    }
    assert_eq!(NO_REQUESTED_ALTITUDE, i32::MIN);
}

// REQ: OA-FLT-073
#[test]
fn a_text_for_a_flight_the_table_does_not_hold_is_quarantined_and_counted() {
    // Derivation: the same event staged against a driver that never saw the flight has no flight
    // to take a key from: a refusal with no fence (nothing is shadowed), counted as
    // route_for_unknown_flight, and not counted as put to the resolver.
    let (_, event, texts) = flight_with_route("KAAA..FIXA..FIXB..KBBB", Some(35_000), None);
    let mut empty = flight_driver_new(FlightDriverConfig {
        flight_capacity: 8,
        refusal_log_capacity: 16,
        conflict_log_capacity: 16,
    })
    .unwrap();
    let mut state = NasRouteState::default();
    let RouteStage::Refusal { reason, fence } = run(&mut empty, &event, &texts, &mut state) else {
        panic!("no flight, no route");
    };
    assert_ne!(reason, 0);
    assert!(fence.is_none());
    assert_eq!(
        (state.counts.route_for_unknown_flight, state.counts.texts),
        (1, 0)
    );
}

// REQ: OA-FLT-073
#[test]
fn a_text_the_resolver_refuses_is_counted_by_reason_and_leaves_the_flight_no_route() {
    // Derivation: NOPE is no point of the model, so the whole text is refused as an unknown point,
    // with a fence (a later route of the flight cannot be shadowed by this one failing) and no
    // revision. An airway needs a level: FIXA.J12.FIXB with neither altitude is refused for that.
    let (mut driver, event, texts) =
        flight_with_route("KAAA..FIXA..NOPE..KBBB", Some(35_000), None);
    let mut state = NasRouteState::default();
    let RouteStage::Refusal { fence, .. } = run(&mut driver, &event, &texts, &mut state) else {
        panic!("the text is refused");
    };
    assert!(fence.is_some());
    assert_eq!(state.counts.refused.get("unknown point"), Some(&1));
    assert_eq!((state.counts.texts, state.counts.resolved), (1, 0));
    let (mut driver, event, texts) = flight_with_route("KAAA..FIXA.J12.FIXB..KBBB", None, None);
    let mut state = NasRouteState::default();
    run(&mut driver, &event, &texts, &mut state);
    assert_eq!(state.counts.level_neither, 1);
    assert_eq!(state.counts.refused.values().sum::<u64>(), 1);
}

// REQ: OA-FLT-073
#[test]
fn only_text_with_no_colon_is_nas_text_and_the_instruction_form_goes_the_old_way() {
    // Derivation: the instruction grammar's tokens each hold a colon (FIX:, DCT:, AWY:, PROC:) and
    // a NAS route text never does, so the colon decides which resolver reads the text.
    assert!(is_nas_text(b"KAAA..FIXA..FIXB..KBBB/1532"));
    assert!(!is_nas_text(b"FIX:FIXA:K1:1:- DCT:FIXB:K1:1:-"));
}

// REQ: OA-FLT-073
#[test]
fn the_staged_route_is_the_one_the_conformance_finds_for_the_flights_own_view() {
    // Derivation: a revision staged for the flight is committed, and the conformance's lookup,
    // given the flight's view from the table, finds it by the same key and gives its two points:
    // FIXA at 41.0 N 87.0 W and FIXB at 41.0 N 85.0 W of the synthetic model. A second flight
    // (another GUFI) has none.
    let (mut driver, event, texts) =
        flight_with_route("KAAA..FIXA..FIXB..KBBB", Some(35_000), None);
    let mut state = NasRouteState::default();
    let staged = run(&mut driver, &event, &texts, &mut state);
    let mut store = route_store_new([0; 32]);
    crate::route::route_commit_stage(&mut store, staged);
    let gufi = oa_fixm::parse_uuid(GUFI.as_bytes()).unwrap();
    let cutoff_ms = event.receipt_ns / 1_000_000;
    let view = flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms).unwrap();
    let mut scratch = Vec::new();
    let assoc = crate::route_conform::lookup_route(&store, &view, cutoff_ms, &mut scratch);
    assert!(
        matches!(assoc, crate::route_conform::RouteAssoc::Route { .. }),
        "{assoc:?}"
    );
    assert_eq!(scratch.len(), 2);
    assert!((scratch[0].lat() - 41.0).abs() < 1e-6 && (scratch[0].lon() + 87.0).abs() < 1e-6);
    assert!((scratch[1].lon() + 85.0).abs() < 1e-6);
    let mut other = view;
    other.gufi ^= 1;
    scratch.clear();
    assert_eq!(
        crate::route_conform::lookup_route(&store, &other, cutoff_ms, &mut scratch),
        crate::route_conform::RouteAssoc::NoRoute
    );
}

// REQ: OA-FLT-073
#[test]
fn a_route_with_a_coordinate_point_converts_to_trajectory_points_as_a_direct() {
    // Derivation: `4105N/08600W` is a filed coordinate (source Coordinate, DF path term, joined to
    // the point before it). The trajectory model takes it as it takes a direct connector: a
    // direct-to leg after FIXA, and the route keeps its three points FIXA, the coordinate, FIXB.
    // Before the coordinate source was admitted the conversion refused the route with "unknown
    // source code", so no flight with a coordinate point in its route was ever probed.
    let model = crate::cli::synthetic_model().unwrap();
    let resolved = oa_airspace::shell::nas_route::resolve_nas_route(
        &model,
        "KAAA..FIXA..4105N/08600W..FIXB..KBBB",
        Some(35_000),
        &[],
    )
    .unwrap();
    let route = resolved.resolved.route;
    assert_eq!(route.len, 3);
    let points = crate::route::trajectory_points(&route).unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(
        points[1].geometry,
        oa_flight::trajectory::PathGeometry::DirectTo
    );
}
