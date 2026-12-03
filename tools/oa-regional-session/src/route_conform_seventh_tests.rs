//! Seventh-train mutant closers for the route conformance session: the route lookup's scratch
//! limit, the slot table's refusal count, the accuracy radius's unit and the name fitting
//! (OA-FLT-062).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::flight::{EffectiveClearance, SharedAltitude};
use crate::route::{route_commit_stage, route_store_new, RouteStage};

fn view() -> SharedFlightView {
    let none = SharedAltitude {
        form: oa_flight::ALT_NONE,
        reserved_form: [0; 3],
        a_ft: 0,
        b_ft: 0,
    };
    SharedFlightView {
        gufi: 1,
        address: 0xABC101,
        centre: *b"ZME\0",
        plan_id: *b"PLAN00000001",
        plan_state: oa_flight::ST_ACTIVE,
        reserved_after_plan_state: [0; 3],
        plan_stamp: oa_flight::Stamp::default(),
        assigned: none,
        reserved_after_assigned: [0; 4],
        assigned_stamp: oa_flight::Stamp::default(),
        interim: none,
        reserved_after_interim: [0; 4],
        interim_stamp: oa_flight::Stamp::default(),
        effective_clearance: EffectiveClearance {
            kind: oa_flight::ALT_NONE,
            reserved_before_altitude: [0; 3],
            altitude_ft: 0,
            supported_as_single_level: false,
            reserved_after_supported: [0; 3],
        },
        callsign: *b"AAL123\0\0",
        departure: [0; 12],
        arrival: [0; 12],
        reserved_before_identity_stamp: [0; 4],
        identity_stamp: oa_flight::Stamp::default(),
        address_stamp: oa_flight::Stamp::default(),
        owner_unit: *b"ZME\0\x31\x34\0\0",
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

fn stored_route(
    view: &SharedFlightView,
    source_ms: i64,
    text: u8,
    points: &[(i32, i32)],
) -> RouteRevision {
    use oa_airspace::core::route::{empty_converted_route, RouteFailure, RouteReport};
    let mut converted = empty_converted_route();
    for (at, (lat, lon)) in points.iter().enumerate() {
        converted.lat_e7[at] = *lat;
        converted.lon_e7[at] = *lon;
    }
    converted.len = points.len() as u16;
    RouteRevision {
        evidence: oa_flight::trajectory::RevisionEvidence {
            source_ms,
            available_ms: source_ms,
            message_id: 1,
            payload_sha256: [text; 32],
            key: flight_key(view),
            reserved: [0; 4],
        },
        text_sha256: [text; 32],
        report: RouteReport {
            failure: RouteFailure::None,
            offered: 0,
            resolved: 0,
            unsupported: 0,
            refused: 0,
            unexamined: 0,
            work_used: 0,
            work_limit: oa_airspace::core::route::MAX_ROUTE_WORK,
        },
        converted,
    }
}

const ONE_POINT: [(i32, i32); 1] = [(0, 0)];

fn lookup(prefill: usize, points: &[(i32, i32)]) -> (usize, RouteAssoc) {
    let v = view();
    let mut store = route_store_new([0; 32]);
    route_commit_stage(
        &mut store,
        RouteStage::Revision(stored_route(&v, 10, 7, points)),
    );
    let mut scratch = vec![LatLon::new(1.0, 1.0).unwrap(); prefill];
    let assoc = lookup_route(&store, &v, 100, &mut scratch);
    (scratch.len(), assoc)
}

// REQ: OA-FLT-062
// Derivation: the scratch holds SCRATCH_POINTS (256). With 255 points already in it one more fits
// (256, kept); with 256 in it the next does not fit, the scratch is cleared and the route is doubtful.
#[test]
fn the_scratch_takes_a_point_up_to_its_capacity_and_not_one_past_it() {
    assert_eq!(SCRATCH_POINTS, 256);
    assert_eq!(
        lookup(SCRATCH_POINTS - 1, &ONE_POINT),
        (
            SCRATCH_POINTS,
            RouteAssoc::Route {
                version: 0x0707_0707_0707_0707
            }
        )
    );
    assert_eq!(
        lookup(SCRATCH_POINTS, &ONE_POINT),
        (0, RouteAssoc::Doubtful)
    );
}

fn setup() -> RouteConformSetup {
    RouteConformSetup {
        limit_mm: 1_000_000,
        raise_after: 2,
        clear_after: 2,
        gap_s: 60,
        work_cap: 2,
    }
}

struct Equator;

impl RouteSource for Equator {
    fn associated(&mut self, _: u32) -> bool {
        true
    }
    fn route(&mut self, _: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc {
        scratch.push(LatLon::new(0.0, 0.0).unwrap());
        scratch.push(LatLon::new(0.0, 1.0).unwrap());
        RouteAssoc::Route { version: 1 }
    }
}

fn track(address: u32, second: i64, r95_mm: u32) -> ObservedTrack {
    ObservedTrack {
        state_ns: second * CUTOFF_NS,
        newest_source_ns: second * CUTOFF_NS,
        address,
        lat_e7: 1_000_000,
        lon_e7: 5_000_000,
        altitude_ft: i32::MIN,
        vertical_rate_fpm: i32::MIN,
        east_mmps: 0,
        north_mmps: 0,
        r95_mm,
    }
}

// REQ: OA-FLT-062
#[test]
fn the_slot_table_counts_every_track_it_refuses_on_every_cutoff() {
    let mut c = RouteConform::new(setup(), 1).unwrap();
    assert_eq!(c.table_full(), 0);
    c.run(
        &[track(1, 1, 0), track(2, 1, 0), track(3, 1, 0)],
        &[],
        &mut Equator,
    );
    assert_eq!(c.table_full(), 2);
    c.run(
        &[track(1, 2, 0), track(2, 2, 0), track(3, 2, 0)],
        &[],
        &mut Equator,
    );
    assert_eq!(c.table_full(), 4);
}

// REQ: OA-FLT-062
// Derivation: 0.1 degree of latitude off the route is about 11.1 km; the limit is 1000 m. With a
// radius of 0 the track is outside by 10.1 km and two updates raise the alert. A radius of 12,000,000
// mm is 12,000 m: 11.1 - 12 is under the limit, so it is not outside and nothing is raised. (Read
// as a remainder, or in any other unit, the radius would be 0 or far off and the alert would differ.)
#[test]
fn the_accuracy_radius_is_millimetres_and_widens_the_band() {
    let alerts = |r95_mm: u32| {
        let mut c = RouteConform::new(setup(), 4).unwrap();
        c.run(&[track(1, 1, r95_mm)], &[], &mut Equator);
        c.run(&[track(1, 2, r95_mm)], &[], &mut Equator);
        c.last().alerts
    };
    assert_eq!(alerts(0), 1);
    assert_eq!(alerts(12_000_000), 0);
    assert_eq!(alerts(5_000_000), 1);
}

// REQ: OA-FLT-062
// Derivation: "RTE" with three of five names is `RTE UAL12 AAL345 DAL8 +2`, 24 characters; two names
// `RTE UAL12 AAL345 +3`, 19; one `RTE UAL12 +4`, 12; none `RTE +5`, 6, which is given even when it
// does not fit.
#[test]
fn names_are_cut_one_whole_name_at_a_time_and_never_below_none() {
    let names: Vec<String> = ["UAL12", "AAL345", "DAL8", "N1", "N2"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let fit = |room| fit_names("RTE", &names, "", room);
    assert_eq!(fit(1000), "RTE UAL12 AAL345 DAL8 +2");
    assert_eq!(fit(24), "RTE UAL12 AAL345 DAL8 +2");
    assert_eq!(fit(23), "RTE UAL12 AAL345 +3");
    assert_eq!(fit(19), "RTE UAL12 AAL345 +3");
    assert_eq!(fit(18), "RTE UAL12 +4");
    assert_eq!(fit(12), "RTE UAL12 +4");
    assert_eq!(fit(11), "RTE +5");
    assert_eq!(fit(0), "RTE +5");
    assert_eq!(fit_names("RTE", &names[..1], " X", 0), "RTE +1 X");
}
