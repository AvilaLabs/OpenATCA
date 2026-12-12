#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_airspace::core::route::{empty_converted_route, RouteSource};
use oa_flight::trajectory::{
    self as t, AltitudeConstraintKind, PathGeometry, SpeedConstraintKind, SpeedReference,
};
use oa_regional_session::flight::{EffectiveClearance, SharedAltitude, SharedFlightView};
use oa_regional_session::route::{
    canonical_route_digest, clearance_evidence, route_commit_stage, route_event, route_issue,
    route_stage_event, route_store_new, trajectory_points, RouteStore, MAX_ROUTE_REVISIONS,
};
use oa_regional_session::surveillance::ObservedTrack;
use oa_regional_session::{EventKind, Identity, NormalizedEvent, SourceKind};

const CENTRE: [u8; 4] = *b"ZAU1";
const ADDRESS: u32 = 0x00ab_cdef;
const PLAN: [u8; 12] = *b"PLAN00000001";
const ROUTE_TEXT: &str = "FIX:FIXA:K1:1:- FIX:FIXB:K1:1:-";

// Kills mutation: reject valid trailing-NUL native centre keys before route lookup.
// REQ: OA-REG-018
#[test]
fn native_zau_route_key_reaches_consumer_and_malformed_centres_refuse() {
    let gufi = 0x1234;
    let model = oa_regional_session::cli::synthetic_model().expect("synthetic model is valid");
    let mut store = route_store_new([0xA5; 32]);
    let mut native = file_route(gufi, PLAN, 1, 1_000, 1_000, ROUTE_TEXT);
    native.centre = *b"ZAU\0";
    let stage = route_stage_event(&store, &model, &native, &texts())
        .expect("padded three-letter native centre is a valid full key");
    route_commit_stage(&mut store, stage);
    let admitted_revisions = store.revisions.len();
    assert!(admitted_revisions > 0);
    assert_eq!(store.revisions[0].evidence.key.centre, native.centre);
    let mut flight = view(gufi, PLAN);
    flight.centre = *b"ZAU\0";
    assert!(route_issue(&store, &flight, &observed(), 10_000_000_000, 1).is_ok());

    for centre in [*b"Z\0AU", [0; 4], *b"ZA!0"] {
        let mut invalid = file_route(gufi, PLAN, 2, 2_000, 2_000, ROUTE_TEXT);
        invalid.centre = centre;
        // No usable key: set aside alone with no fence, never an error that stops the step.
        assert!(matches!(
            route_stage_event(&store, &model, &invalid, &texts()),
            Ok(oa_regional_session::route::RouteStage::Refusal { fence: None, .. })
        ));
        assert_eq!(store.revisions.len(), admitted_revisions);
    }
}

fn event(
    gufi: u128,
    _plan_id: [u8; 12],
    sequence: u64,
    source_ms: i64,
    receipt_ms: i64,
    kind: EventKind,
) -> NormalizedEvent {
    NormalizedEvent {
        source_ns: source_ms * 1_000_000,
        receipt_ns: receipt_ms * 1_000_000,
        input_receipt_ns: receipt_ms * 1_000_000,
        sequence,
        source_message_id: None,
        source: SourceKind::Route,
        identity: Identity {
            flight_gufi: gufi,
            aircraft_address: ADDRESS,
        },
        centre: CENTRE,
        kind,
    }
}

thread_local! {
    /// The texts of every route event this test thread made, which their references name.
    static TEXTS: std::cell::RefCell<oa_regional_session::RouteTexts> =
        const { std::cell::RefCell::new(oa_regional_session::RouteTexts::new()) };
}

fn kept_text(text: &str) -> oa_regional_session::RouteTextRef {
    TEXTS.with(|texts| {
        texts
            .borrow_mut()
            .push(text.as_bytes())
            .expect("test text fits")
    })
}

fn texts() -> oa_regional_session::RouteTexts {
    TEXTS.with(|texts| texts.borrow().clone())
}

fn file_route(
    gufi: u128,
    plan_id: [u8; 12],
    sequence: u64,
    source_ms: i64,
    receipt_ms: i64,
    text: &str,
) -> NormalizedEvent {
    let place = kept_text(text);
    event(
        gufi,
        plan_id,
        sequence,
        source_ms,
        receipt_ms,
        EventKind::FiledRoute {
            plan_id,
            meter_fix: [0; 8],
            text: place,
            requested_altitude_ft: oa_regional_session::input::NO_REQUESTED_ALTITUDE,
        },
    )
}

fn cursor(
    gufi: u128,
    plan_id: [u8; 12],
    sequence: u64,
    source_ms: i64,
    receipt_ms: i64,
    digest: [u8; 32],
    fix_text: &str,
) -> NormalizedEvent {
    let place = kept_text(fix_text);
    event(
        gufi,
        plan_id,
        sequence,
        source_ms,
        receipt_ms,
        EventKind::ActiveCursor {
            plan_id,
            route_payload_sha256: digest,
            fix: place,
        },
    )
}

fn view(gufi: u128, plan_id: [u8; 12]) -> SharedFlightView {
    SharedFlightView {
        gufi,
        address: ADDRESS,
        centre: CENTRE,
        plan_id,
        plan_state: oa_flight::ST_ACTIVE,
        reserved_after_plan_state: [0; 3],
        plan_stamp: oa_flight::Stamp::default(),
        assigned: SharedAltitude {
            form: oa_flight::ALT_NONE,
            reserved_form: [0; 3],
            a_ft: 0,
            b_ft: 0,
        },
        reserved_after_assigned: [0; 4],
        assigned_stamp: oa_flight::Stamp::default(),
        interim: SharedAltitude {
            form: oa_flight::ALT_NONE,
            reserved_form: [0; 3],
            a_ft: 0,
            b_ft: 0,
        },
        reserved_after_interim: [0; 4],
        interim_stamp: oa_flight::Stamp::default(),
        effective_clearance: EffectiveClearance {
            kind: oa_flight::ALT_NONE,
            reserved_before_altitude: [0; 3],
            altitude_ft: 0,
            supported_as_single_level: false,
            reserved_after_supported: [0; 3],
        },
        callsign: [0; 8],
        departure: [0; 12],
        arrival: [0; 12],
        reserved_before_identity_stamp: [0; 4],
        identity_stamp: oa_flight::Stamp::default(),
        address_stamp: oa_flight::Stamp::default(),
        owner_unit: [0; 8],
        owner_stamp: oa_flight::Stamp::default(),
        handoff_state: oa_flight::HO_NONE,
        handoff_from: [0; 8],
        handoff_to: [0; 8],
        handoff_accepted_by: [0; 8],
        reserved_before_handoff_stamp: [0; 7],
        handoff_stamp: oa_flight::Stamp::default(),
        doubt: 0,
        reserved_tail: [0; 7],
    }
}

fn observed() -> ObservedTrack {
    ObservedTrack {
        state_ns: 10_000_000_000,
        newest_source_ns: 10_000_000_000,
        address: ADDRESS,
        lat_e7: 410_000_000,
        lon_e7: -870_000_000,
        altitude_ft: 25_000,
        vertical_rate_fpm: 0,
        east_mmps: 100_000,
        north_mmps: 0,
        r95_mm: 1_000,
    }
}

fn store_with_route(gufi: u128, plan_id: [u8; 12]) -> RouteStore {
    let model = oa_regional_session::cli::synthetic_model().expect("synthetic model is valid");
    let mut store = route_store_new([0xA5; 32]);
    route_event(
        &mut store,
        &model,
        &file_route(gufi, plan_id, 1, 1_000, 1_000, ROUTE_TEXT),
        &texts(),
    )
    .expect("synthetic route converts");
    store
}

#[test]
fn canonical_digest_binds_snapshot_text_and_complete_converted_provenance() {
    let gufi = 0x1234;
    let model = oa_regional_session::cli::synthetic_model().expect("synthetic model is valid");
    let mut first = route_store_new([1; 32]);
    let mut second = route_store_new([2; 32]);
    route_event(
        &mut first,
        &model,
        &file_route(gufi, PLAN, 1, 1_000, 1_000, ROUTE_TEXT),
        &texts(),
    )
    .unwrap();
    route_event(
        &mut second,
        &model,
        &file_route(gufi, PLAN, 1, 1_000, 1_000, ROUTE_TEXT),
        &texts(),
    )
    .unwrap();
    let first_revision = first.revisions.first().unwrap();
    let second_revision = second.revisions.first().unwrap();
    assert_ne!(
        first_revision.evidence.payload_sha256,
        second_revision.evidence.payload_sha256
    );
    assert_eq!(first_revision.evidence.key.gufi, gufi.to_be_bytes());
    assert_eq!(
        first_revision.text_sha256,
        oa_sha256::sha256(ROUTE_TEXT.as_bytes())
    );
    assert_eq!(
        first_revision.converted.source.first().copied(),
        Some(RouteSource::DirectFix as u8)
    );

    let mut changed_provenance = first_revision.converted.clone();
    *changed_provenance.procedure_ident.get_mut(0).unwrap() = oa_airspace::core::route::Label {
        bytes: *b"PROC________",
        len: 4,
    };
    *changed_provenance.gps_mea_dir.get_mut(0).unwrap() = oa_airspace::core::model::compass::NORTH;
    let digest_with_changed_provenance = canonical_route_digest(
        [1; 32],
        first_revision.text_sha256,
        first_revision.report,
        &changed_provenance,
    )
    .unwrap();
    assert_ne!(
        first_revision.evidence.payload_sha256,
        digest_with_changed_provenance
    );

    let mut changed_model = model.clone();
    *changed_model.points.lat.get_mut(0).unwrap() += 1;
    let mut changed_model_store = route_store_new([1; 32]);
    route_event(
        &mut changed_model_store,
        &changed_model,
        &file_route(gufi, PLAN, 1, 1_000, 1_000, ROUTE_TEXT),
        &texts(),
    )
    .unwrap();
    assert_ne!(
        first_revision.evidence.payload_sha256,
        changed_model_store
            .revisions
            .first()
            .unwrap()
            .evidence
            .payload_sha256
    );

    let changed_text = "FIX:FIXB:K1:1:- FIX:FIXA:K1:1:-";
    let mut third = route_store_new([1; 32]);
    route_event(
        &mut third,
        &model,
        &file_route(gufi, PLAN, 1, 1_000, 1_000, changed_text),
        &texts(),
    )
    .unwrap();
    assert_ne!(
        first_revision.evidence.payload_sha256,
        third.revisions.first().unwrap().evidence.payload_sha256
    );
}

#[test]
fn altitude_speed_mea_and_procedure_channels_are_mapped_independently() {
    let mut route = empty_converted_route();
    route.len = 2;
    *route.source.get_mut(0).unwrap() = RouteSource::DirectFix as u8;
    *route.source.get_mut(1).unwrap() = RouteSource::Procedure as u8;
    *route.path_term.get_mut(1).unwrap() = 18; // TF
    *route.connected.get_mut(1).unwrap() = 1;
    *route.alt_desc.get_mut(1).unwrap() = oa_airspace::core::model::alt_desc::BETWEEN;
    *route.alt1_ft.get_mut(1).unwrap() = 17_000; // BETWEEN: high
    *route.alt2_ft.get_mut(1).unwrap() = 10_000; // BETWEEN: low
    *route.mea_ft.get_mut(1).unwrap() = 12_000;
    *route.mea_dir.get_mut(1).unwrap() = oa_airspace::core::model::compass::NORTH;
    *route.speed_kt.get_mut(1).unwrap() = 450;
    *route.procedure_airport_ident.get_mut(1).unwrap() = oa_airspace::core::route::Label {
        bytes: *b"KORD________",
        len: 4,
    };
    *route.procedure_airport_region.get_mut(1).unwrap() = oa_airspace::core::route::Label {
        bytes: *b"K1__",
        len: 2,
    };
    *route.procedure_ident.get_mut(1).unwrap() = oa_airspace::core::route::Label {
        bytes: *b"STAR________",
        len: 4,
    };
    *route.procedure_transition.get_mut(1).unwrap() = oa_airspace::core::route::Label {
        bytes: *b"TRANS_______",
        len: 5,
    };
    *route.procedure_kind.get_mut(1).unwrap() = 1;
    *route.procedure_route_type.get_mut(1).unwrap() = b'A';
    let points = trajectory_points(&route).expect("supported route point channels map");
    let tf = points.get(1).unwrap();
    assert_eq!(tf.min_altitude_ft, 12_000);
    assert_eq!(tf.max_altitude_ft, 17_000);
    assert_eq!(tf.altitude_constraint_kind, AltitudeConstraintKind::Window);
    assert_eq!(tf.min_speed_mmps, t::NO_SPEED_MMPS);
    assert_eq!(tf.max_speed_mmps, 231_500);
    assert_eq!(tf.speed_constraint_kind, SpeedConstraintKind::Maximum);
    assert_eq!(tf.speed_reference, SpeedReference::IndicatedAirspeed);
    assert_eq!(tf.geometry, PathGeometry::GreatCircleLeg);

    *route.gps_mea_ft.get_mut(1).unwrap() = 14_000;
    assert!(
        trajectory_points(&route).is_err(),
        "GPS MEA is not inferred without equipment evidence"
    );
    *route.gps_mea_ft.get_mut(1).unwrap() = oa_airspace::core::model::ALT_NONE;
    *route.turn.get_mut(1).unwrap() = oa_airspace::core::model::turn::LEFT;
    assert!(
        trajectory_points(&route).is_err(),
        "turn constraints are explicitly unsupported"
    );
}

#[test]
fn path_term_and_source_pairs_have_explicit_geometry() {
    let mut route = empty_converted_route();
    route.len = 2;
    *route.source.get_mut(0).unwrap() = RouteSource::Procedure as u8;
    *route.path_term.get_mut(0).unwrap() = 15; // initial fix
    *route.source.get_mut(1).unwrap() = RouteSource::Procedure as u8;
    *route.path_term.get_mut(1).unwrap() = 7; // DF
    *route.connected.get_mut(1).unwrap() = 1;
    let points = trajectory_points(&route).unwrap();
    assert_eq!(
        points.first().unwrap().geometry,
        PathGeometry::GreatCircleLeg
    ); // no preceding route edge
    assert_eq!(points.get(1).unwrap().geometry, PathGeometry::DirectTo);

    *route.path_term.get_mut(1).unwrap() = 18; // TF
    assert_eq!(
        trajectory_points(&route).unwrap().get(1).unwrap().geometry,
        PathGeometry::GreatCircleLeg
    );
    *route.path_term.get_mut(1).unwrap() = 17; // RF is not in the accepted IF/DF/TF set
    assert!(trajectory_points(&route).is_err());

    *route.source.get_mut(1).unwrap() = RouteSource::DirectConnector as u8;
    *route.path_term.get_mut(1).unwrap() = oa_airspace::core::model::path_term::NONE;
    assert!(
        trajectory_points(&route).is_err(),
        "the converter explicitly marks a DCT edge DF"
    );
    *route.path_term.get_mut(1).unwrap() = 7;
    assert_eq!(
        trajectory_points(&route).unwrap().get(1).unwrap().geometry,
        PathGeometry::DirectTo
    );
}

#[test]
fn newer_cursor_replaces_old_unknown_fix_and_new_plan_blocks_old_cursor() {
    let gufi = 0x9876;
    let mut store = store_with_route(gufi, PLAN);
    let route_hash = store.revisions.first().unwrap().text_sha256;
    route_event(
        &mut store,
        &oa_regional_session::cli::synthetic_model().unwrap(),
        &cursor(
            gufi,
            PLAN,
            2,
            2_000,
            2_000,
            route_hash,
            "FIX:MISSING:K1:1:-",
        ),
        &texts(),
    )
    .unwrap();
    route_event(
        &mut store,
        &oa_regional_session::cli::synthetic_model().unwrap(),
        &cursor(gufi, PLAN, 3, 3_000, 3_000, route_hash, "FIX:FIXA:K1:1:-"),
        &texts(),
    )
    .unwrap();
    let output = route_issue(&store, &view(gufi, PLAN), &observed(), 10_000_000_000, 1)
        .expect("latest cursor is selected");
    assert_eq!(output.prior_route_points_ignored, 0);

    let next_plan = *b"PLAN00000002";
    let mut changed = store_with_route(gufi, next_plan);
    route_event(
        &mut changed,
        &oa_regional_session::cli::synthetic_model().unwrap(),
        &cursor(gufi, PLAN, 4, 4_000, 4_000, route_hash, "FIX:FIXA:K1:1:-"),
        &texts(),
    )
    .unwrap();
    assert!(route_issue(
        &changed,
        &view(gufi, next_plan),
        &observed(),
        10_000_000_000,
        2
    )
    .is_err());
}

#[test]
fn older_same_source_conflict_is_not_hidden_by_newer_cursor() {
    let gufi = 0x4321;
    let mut store = store_with_route(gufi, PLAN);
    let route_hash = store.revisions.first().unwrap().text_sha256;
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    route_event(
        &mut store,
        &model,
        &cursor(gufi, PLAN, 2, 2_000, 2_000, route_hash, "FIX:FIXA:K1:1:-"),
        &texts(),
    )
    .unwrap();
    route_event(
        &mut store,
        &model,
        &cursor(gufi, PLAN, 3, 3_000, 3_000, route_hash, "FIX:FIXA:K1:1:-"),
        &texts(),
    )
    .unwrap();
    route_event(
        &mut store,
        &model,
        &cursor(gufi, PLAN, 4, 2_000, 2_000, route_hash, "FIX:FIXB:K1:1:-"),
        &texts(),
    )
    .unwrap();
    assert!(route_issue(&store, &view(gufi, PLAN), &observed(), 10_000_000_000, 3).is_err());
}

#[test]
fn cursor_timestamp_and_store_budgets_are_checked_before_storage_or_scan() {
    let gufi = 0x1111;
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    let mut store = route_store_new([0; 32]);
    let bad = cursor(gufi, PLAN, 1, 2_000, 1_000, [0; 32], "FIX:FIXA:K1:1:-");
    assert!(route_event(&mut store, &model, &bad, &texts()).is_err());
    assert!(store.cursors.is_empty() && store.cursor_text_hashes.is_empty());

    let fractional = event(
        gufi,
        PLAN,
        1,
        1_000,
        1_000,
        EventKind::ActiveCursor {
            plan_id: PLAN,
            route_payload_sha256: [0; 32],
            fix: kept_text(""),
        },
    );
    let mut fractional = fractional;
    fractional.source_ns += 1;
    assert!(route_event(&mut store, &model, &fractional, &texts()).is_err());
    assert!(store.cursors.is_empty());

    let mut over = route_store_new([0; 32]);
    let empty_cursor = t::ActiveRouteCursor {
        source_ms: 1,
        available_ms: 1,
        message_id: 1,
        route_payload_sha256: [0; 32],
        key: t::FlightKey {
            gufi: gufi.to_be_bytes(),
            aircraft_address: ADDRESS,
            centre: CENTRE,
            plan_id: PLAN,
        },
        next_fix: t::FixIdentity {
            ident: t::RouteIdentifier {
                len: 0,
                bytes: [0; 12],
            },
            region: [0; 4],
            scope: t::RouteIdentifier {
                len: 0,
                bytes: [0; 12],
            },
            class: 0,
        },
        reserved: [0; 5],
    };
    over.cursors = vec![empty_cursor; MAX_ROUTE_REVISIONS + 1];
    over.cursor_text_hashes = vec![[0; 32]; MAX_ROUTE_REVISIONS + 1];
    assert!(route_issue(&over, &view(gufi, PLAN), &observed(), 10_000_000_000, 4).is_err());

    let mut oversized = empty_converted_route();
    oversized.len = u16::MAX;
    assert!(trajectory_points(&oversized).is_err());
}

#[test]
fn explicit_interim_clear_stamp_remains_the_effective_state_provenance() {
    let gufi = 0x2222;
    let mut store = store_with_route(gufi, PLAN);
    let route_hash = store.revisions.first().unwrap().text_sha256;
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    route_event(
        &mut store,
        &model,
        &cursor(gufi, PLAN, 2, 2_000, 2_000, route_hash, "FIX:FIXA:K1:1:-"),
        &texts(),
    )
    .unwrap();
    let mut flight = view(gufi, PLAN);
    flight.assigned.form = oa_flight::ALT_SIMPLE;
    flight.assigned.a_ft = 30_000;
    flight.assigned_stamp = oa_flight::Stamp {
        ts_ms: 1_000,
        avail_ms: 1_000,
        msg: 1,
    };
    flight.interim.form = oa_flight::ALT_NIL;
    flight.interim_stamp = oa_flight::Stamp {
        ts_ms: 5_000,
        avail_ms: 9_000,
        msg: 2,
    };
    let evidence = clearance_evidence(&flight);
    assert!(!evidence.in_doubt);
    let clearance = evidence.clearance;
    assert_eq!(clearance.form, t::ClearanceForm::Exact);
    assert_eq!(clearance.min_altitude_ft, 30_000);
    assert_eq!(
        (
            clearance.source_ms,
            clearance.available_ms,
            clearance.message_id
        ),
        (5_000, 9_000, 2)
    );
    assert!(route_issue(&store, &flight, &observed(), 10_000_000_000, 5).is_ok());

    flight.plan_stamp = oa_flight::Stamp {
        ts_ms: 11_000,
        avail_ms: 11_000,
        msg: 3,
    };
    assert!(
        route_issue(&store, &flight, &observed(), 10_000_000_000, 6).is_err(),
        "a future flight snapshot is refused at the requested cutoff"
    );
}

// REQ: OA-FLT-045
#[test]
fn a_clearance_or_owner_in_doubt_is_never_issued_as_a_sure_value() {
    // The view carries an exact 30,000 ft assigned clearance and a known owner. Expected: with no
    // doubt the evidence is Exact 30,000 ft, not in doubt, and the issue names neither the owner
    // nor the clearance as unavailable. A doubt on the assigned altitude (bit 2) or on the interim
    // altitude (bit 4) flags the evidence in doubt and the issue reports the clearance as
    // unavailable. A doubt on the owner (bit 16) leaves the clearance sure but reports the owner
    // as unknown. The stored values are not altered by the doubt.
    let gufi = 0x3333;
    let mut store = store_with_route(gufi, PLAN);
    let route_hash = store.revisions.first().unwrap().text_sha256;
    let model = oa_regional_session::cli::synthetic_model().unwrap();
    route_event(
        &mut store,
        &model,
        &cursor(gufi, PLAN, 2, 2_000, 2_000, route_hash, "FIX:FIXA:K1:1:-"),
        &texts(),
    )
    .unwrap();
    let mut flight = view(gufi, PLAN);
    flight.assigned.form = oa_flight::ALT_SIMPLE;
    flight.assigned.a_ft = 30_000;
    flight.assigned_stamp = oa_flight::Stamp {
        ts_ms: 1_000,
        avail_ms: 1_000,
        msg: 1,
    };
    flight.interim.form = oa_flight::ALT_NIL;
    flight.interim_stamp = flight.assigned_stamp;
    flight.owner_unit = *b"ZAU12\0\0\0";
    let issue = |flight: &SharedFlightView| {
        route_issue(&store, flight, &observed(), 10_000_000_000, 5).unwrap()
    };

    let sure = clearance_evidence(&flight);
    assert!(!sure.in_doubt);
    assert_eq!(sure.clearance.form, t::ClearanceForm::Exact);
    assert_eq!(sure.clearance.min_altitude_ft, 30_000);
    let out = issue(&flight);
    // The cursor makes the active leg known, so the horizons are available and the flags real.
    assert_eq!(out.horizons[0].refusal, t::Refusal::None);
    assert_eq!(out.model_flags & t::MODEL_CLEARANCE_UNAVAILABLE, 0);
    assert_eq!(out.model_flags & t::MODEL_OWNER_UNKNOWN, 0);

    for bit in [oa_flight::DOUBT_ASSIGNED, oa_flight::DOUBT_INTERIM] {
        let mut doubtful = flight;
        doubtful.doubt = bit;
        let evidence = clearance_evidence(&doubtful);
        assert!(evidence.in_doubt, "bit {bit}");
        assert_eq!(doubtful.assigned.a_ft, 30_000);
        let out = issue(&doubtful);
        assert_ne!(
            out.model_flags & t::MODEL_CLEARANCE_UNAVAILABLE,
            0,
            "bit {bit}"
        );
    }

    let mut owner_doubt = flight;
    owner_doubt.doubt = oa_flight::DOUBT_OWNER;
    assert!(!clearance_evidence(&owner_doubt).in_doubt);
    let out = issue(&owner_doubt);
    assert_ne!(out.model_flags & t::MODEL_OWNER_UNKNOWN, 0);
    assert_eq!(out.model_flags & t::MODEL_CLEARANCE_UNAVAILABLE, 0);
}

// Derivation: the synthetic route is FIXA (41.0 N, 87.0 W) to FIXB (41.0 N, 85.0 W), 168 km. A
// track at 86.5 W on the line is inside the one leg, whose end is FIXB; the source sent no cursor, so
// the issue has none unless the leg is derived from the track. A track 22 km north of the line (41.2 N,
// 100 m of radius) is outside a 5 km limit: no leg, so no cursor and no guess. A track west of the
// first point is behind it: not on the route, no leg.
// REQ: OA-FLT-062
#[test]
fn a_flight_with_no_source_cursor_is_given_the_leg_its_track_is_on_or_none() {
    use oa_flight::trajectory::{Availability, Refusal};
    let gufi = 0x5151;
    let store = store_with_route(gufi, PLAN);
    let track = |lat_e7: i32, lon_e7: i32| ObservedTrack {
        lat_e7,
        lon_e7,
        ..observed()
    };
    let issue = |track: &ObservedTrack, limit: Option<f64>| {
        let flight = view(gufi, PLAN);
        match limit {
            Some(limit_m) => oa_regional_session::route::route_issue_deriving_leg(
                &store,
                &flight,
                track,
                10_000_000_000,
                1,
                limit_m,
            ),
            None => route_issue(&store, &flight, track, 10_000_000_000, 1),
        }
        .expect("the route is selected")
    };
    // No cursor from the source and no limit given: the predictor does not know the leg.
    let on_line = track(410_000_000, -865_000_000);
    let none = issue(&on_line, None);
    assert_eq!(none.horizons[0].available, Availability::Unavailable);
    assert_eq!(none.horizons[0].refusal, Refusal::ActiveLegUnknown);
    // The same track with the limit: the leg is derived and the predictor goes on.
    let derived = issue(&on_line, Some(5_000.0));
    // (The fixture states no clearance, so the issue goes on to the next refusal: the clearance
    // form. The leg is known, which is what is under test.)
    assert_ne!(derived.horizons[0].refusal, Refusal::ActiveLegUnknown);
    assert_eq!(
        derived.horizons[0].refusal,
        Refusal::UnsupportedClearanceForm
    );
    // Off the route by more than the limit, and behind the first point: no leg.
    for (lat_e7, lon_e7) in [(412_000_000, -865_000_000), (410_000_000, -880_000_000)] {
        let out = issue(&track(lat_e7, lon_e7), Some(5_000.0));
        assert_eq!(
            out.horizons[0].refusal,
            Refusal::ActiveLegUnknown,
            "{lat_e7} {lon_e7}"
        );
    }
}

// A track is stale once its age at the cutoff is over the larger of 5 s and twice its source's
// declared update interval (OA-REG-073, Connor 12 Dec 2026). The age is the cutoff less the
// newest source time.
// Kills mutation: `>=` for `>` at the limit, a limit that ignores the interval, or one that
// shrinks below 5 s.
// REQ: OA-REG-073
#[test]
fn a_track_is_stale_only_past_the_larger_of_five_seconds_and_twice_its_sources_interval() {
    use oa_flight::trajectory::Refusal;
    use oa_regional_session::route::{
        route_issue_for_source, ADSBLOL_ARCHIVE_INTERVAL_MS, EN_ROUTE_RADAR_INTERVAL_MS,
        LIVE_ADSB_INTERVAL_MS,
    };
    let gufi = 0x5252;
    let store = store_with_route(gufi, PLAN);
    let cutoff_ns = 100_000_000_000;
    let stale = |interval_ms: i64, age_ms: i64| {
        let track = ObservedTrack {
            state_ns: cutoff_ns,
            newest_source_ns: cutoff_ns - age_ms * 1_000_000,
            ..observed()
        };
        let out = route_issue_for_source(
            &store,
            &view(gufi, PLAN),
            &track,
            cutoff_ns,
            1,
            interval_ms,
        )
        .expect("the route is selected");
        out.horizons[0].refusal == Refusal::StaleTrack
    };
    for (interval_ms, limit_ms) in [
        (LIVE_ADSB_INTERVAL_MS, 5_000),
        (EN_ROUTE_RADAR_INTERVAL_MS, 24_000),
        (ADSBLOL_ARCHIVE_INTERVAL_MS, 40_000),
    ] {
        assert!(!stale(interval_ms, limit_ms), "{interval_ms} at {limit_ms}");
        assert!(
            stale(interval_ms, limit_ms + 1),
            "{interval_ms} at {limit_ms}.001"
        );
    }
    // A source faster than 2.5 s never tightens the 5 s floor.
    assert!(!stale(100, 5_000) && stale(100, 5_001));
}
