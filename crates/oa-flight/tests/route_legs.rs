//! The route leg lengths a caller computes once per flight (`route_leg_lengths`) and the
//! predictor that looks them up (`issue_trajectory_samples_with_legs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_arguments
)]

use oa_flight::trajectory::*;

const EMPTY_SAMPLE: HorizonOutput = HorizonOutput {
    horizon_ms: 0,
    predicted_time_ms: 0,
    lat_e7: 0,
    lon_e7: 0,
    altitude_ft: NO_ALTITUDE_FT,
    groundspeed_mmps: 0,
    flags: 0,
    available: Availability::Unavailable,
    refusal: Refusal::None,
    reserved: [0; 2],
};

fn fix(id: usize) -> FixIdentity {
    FixIdentity {
        ident: RouteIdentifier {
            len: 3,
            bytes: [
                b'F',
                b'A' + u8::try_from(id % 26).unwrap(),
                b'a' + u8::try_from(id / 26).unwrap(),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ],
        },
        region: *b"US\0\0",
        scope: RouteIdentifier {
            len: 3,
            bytes: *b"ZAU\0\0\0\0\0\0\0\0\0",
        },
        class: 1,
    }
}

fn point(id: usize, lat_e7: i32, lon_e7: i32) -> RoutePoint {
    RoutePoint {
        lat_e7,
        lon_e7,
        min_altitude_ft: NO_ALTITUDE_FT,
        max_altitude_ft: NO_ALTITUDE_FT,
        min_speed_mmps: NO_SPEED_MMPS,
        max_speed_mmps: NO_SPEED_MMPS,
        fix: fix(id),
        altitude_constraint_kind: AltitudeConstraintKind::None,
        speed_constraint_kind: SpeedConstraintKind::None,
        geometry: PathGeometry::GreatCircleLeg,
        speed_reference: SpeedReference::GroundSpeed,
        reserved: [0; 1],
    }
}

/// A flight at (`lat_e7`, `lon_e7`) bound for the route's point `active`.
fn issue<'a>(
    lat_e7: i32,
    lon_e7: i32,
    active: usize,
    points: &'a [RoutePoint],
) -> TrajectoryIssueInput<'a> {
    let key = FlightKey {
        gufi: [1; 16],
        aircraft_address: 1,
        centre: *b"KZNY",
        plan_id: *b"PLAN-A\0\0\0\0\0\0",
    };
    let next_fix = points[active].fix;
    TrajectoryIssueInput {
        key,
        route: RouteProvenance {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 1,
            payload_sha256: [7; 32],
            key,
            reserved: [0; 4],
        },
        cutoff_ms: 1_000_000,
        max_track_age_ms: 5_000,
        owner: OwnerProvenance {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 4,
            owner_unit: *b"ZAU1\0\0\0\0",
            owner_state: OwnerState::Known,
            reserved: [0; 7],
        },
        route_cursor: Some(ActiveRouteCursor {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 2,
            route_payload_sha256: [7; 32],
            key,
            next_fix,
            reserved: [0; 5],
        }),
        track: CurrentTrack {
            state_ms: 1_000_000,
            newest_source_ms: 999_000,
            available_ms: 1_000_000,
            message_id: 3,
            aircraft_address: 1,
            lat_e7,
            lon_e7,
            altitude_ft: 10_000,
            vertical_rate_fpm: 0,
            groundspeed_mmps: 100_000,
        },
        clearance: Clearance {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 5,
            min_altitude_ft: 0,
            max_altitude_ft: 40_000,
            altitude_at_fix_ft: NO_ALTITUDE_FT,
            form: ClearanceForm::Window,
            reserved: [0; 3],
        },
        eta_target: EtaTarget {
            present: false,
            fix: next_fix,
        },
        points,
    }
}

/// Metres in one degree of arc along a meridian or the equator, within a half percent of any
/// earth model: 111.2 km on the sphere, 110.6 to 111.3 km on the ellipsoid.
fn about_a_degree(metres: f64, degrees: f64) -> bool {
    (metres / degrees - 111_000.0).abs() < 700.0
}

// Each entry is a length in metres from where the flight is, then along the route; the count is
// the points from the active one on.
// REQ: OA-REG-060
#[test]
fn route_leg_lengths_are_the_metres_from_the_flight_then_along_the_route() {
    // The flight is at 1 N, 1 E; the route runs due east along 1 N to 2 E, then north to 3 N,
    // then due east along 3 N to 5 E.
    let route = [
        point(0, 10_000_000, 20_000_000),
        point(1, 30_000_000, 20_000_000),
        point(2, 30_000_000, 50_000_000),
    ];
    let input = issue(10_000_000, 10_000_000, 0, &route);
    let mut legs = [0.0f64; MAX_ROUTE_POINTS];
    assert_eq!(route_leg_lengths(&input, &mut legs), Some(3));
    // A degree of longitude at 1 N is 0.99985 of one at the equator; at 3 N, 0.99863.
    assert!(about_a_degree(legs[0], 1.0 * 0.999_85), "{}", legs[0]);
    assert!(about_a_degree(legs[1], 2.0), "{}", legs[1]);
    assert!(about_a_degree(legs[2], 3.0 * 0.998_63), "{}", legs[2]);
    // The slots past the count are untouched.
    assert_eq!(legs[3], 0.0);
    // Starting at the second point: entry 0 is the distance from the flight to it.
    let input = issue(0, 0, 1, &route);
    let mut legs = [0.0f64; MAX_ROUTE_POINTS];
    assert_eq!(route_leg_lengths(&input, &mut legs), Some(2));
    // 3 N, 2 E from the origin: about 3.6 degrees of arc.
    assert!(
        legs[0] > 3.5 * 111_000.0 && legs[0] < 3.7 * 111_000.0,
        "{}",
        legs[0]
    );
    assert!(about_a_degree(legs[1], 3.0 * 0.998_63), "{}", legs[1]);
    assert_eq!(legs[2], 0.0);
    // The last point: one entry.
    let input = issue(0, 0, 2, &route);
    assert_eq!(route_leg_lengths(&input, &mut legs), Some(1));
}

// A refused input and a buffer too short for the legs give none; one just long enough gives all.
// REQ: OA-REG-060
#[test]
fn no_leg_lengths_for_a_refused_input_or_a_short_buffer() {
    let route = [
        point(0, 10_000_000, 20_000_000),
        point(1, 30_000_000, 20_000_000),
        point(2, 30_000_000, 50_000_000),
    ];
    let mut refused = issue(0, 0, 0, &route);
    refused.route_cursor = None;
    assert_eq!(
        route_leg_lengths(&refused, &mut [0.0; MAX_ROUTE_POINTS]),
        None
    );
    let input = issue(0, 0, 0, &route);
    assert_eq!(route_leg_lengths(&input, &mut [0.0; 2]), None);
    assert_eq!(route_leg_lengths(&input, &mut [0.0; 3]), Some(3));
}

// Looking the lengths up gives the very samples computing them does, from every point on the
// route, over a route of many legs of different lengths; a slice of the wrong length is ignored.
// REQ: OA-REG-060
#[test]
fn supplied_leg_lengths_give_the_same_samples_as_computing_them() {
    let mut route: Vec<RoutePoint> = (1..=30usize)
        .map(|index| {
            let lat = i32::try_from((index * 7_919) % 90_000).unwrap() - 45_000;
            point(index, lat, 40_000 * i32::try_from(index).unwrap())
        })
        .collect();
    route.push(point(99, 0, 200_000_000));
    let offsets: Vec<i64> = (0..=40).map(|step| step * 30_000).collect();
    for active in [0usize, 3, 17] {
        let input = issue(0, 0, active, &route);
        let mut legs = [0.0f64; MAX_ROUTE_POINTS];
        let count = route_leg_lengths(&input, &mut legs).unwrap();
        assert_eq!(count, route.len() - active);
        let (mut plain, mut cached) = ([EMPTY_SAMPLE; 41], [EMPTY_SAMPLE; 41]);
        let first = issue_trajectory_samples(&input, &offsets, &mut plain);
        let second =
            issue_trajectory_samples_with_legs(&input, &legs[..count], &offsets, &mut cached);
        assert_eq!(first.eta.refusal, Refusal::None);
        assert_eq!(first.eta.refusal, second.eta.refusal);
        assert_eq!(plain, cached, "active {active}");
        // The samples move along the route: the last is not the first.
        assert_ne!(plain[0], plain[40]);
        // A slice of the wrong length is ignored.
        let mut ignored = [EMPTY_SAMPLE; 41];
        issue_trajectory_samples_with_legs(&input, &[1.0f64; 3], &offsets, &mut ignored);
        assert_eq!(plain, ignored, "active {active}");
        // Lengths that differ from the real ones change the samples: they are used.
        let mut stretched = [EMPTY_SAMPLE; 41];
        let doubled: Vec<f64> = legs[..count].iter().map(|leg| leg * 2.0).collect();
        issue_trajectory_samples_with_legs(&input, &doubled, &offsets, &mut stretched);
        assert_ne!(plain, stretched, "active {active}");
    }
}
