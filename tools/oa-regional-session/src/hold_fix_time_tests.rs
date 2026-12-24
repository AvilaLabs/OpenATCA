//! The time to a hold's fix.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

fn fix(name: &str) -> t::FixIdentity {
    let ident = |text: &str| {
        let mut bytes = [0; 12];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        t::RouteIdentifier {
            len: u8::try_from(text.len()).unwrap(),
            bytes,
        }
    };
    t::FixIdentity {
        ident: ident(name),
        region: *b"US\0\0",
        scope: ident("ZAU"),
        class: 1,
    }
}

/// A point on the equator, `lon` tenths of a degree east.
fn point(name: &str, lon: i32) -> t::RoutePoint {
    t::RoutePoint {
        lat_e7: 0,
        lon_e7: lon * 1_000_000,
        min_altitude_ft: t::NO_ALTITUDE_FT,
        max_altitude_ft: t::NO_ALTITUDE_FT,
        min_speed_mmps: t::NO_SPEED_MMPS,
        max_speed_mmps: t::NO_SPEED_MMPS,
        fix: fix(name),
        altitude_constraint_kind: t::AltitudeConstraintKind::None,
        speed_constraint_kind: t::SpeedConstraintKind::None,
        geometry: t::PathGeometry::GreatCircleLeg,
        speed_reference: t::SpeedReference::GroundSpeed,
        reserved: [0; 1],
    }
}

/// The time to `at` for an aircraft at 0, 0 at 1,000 s with a groundspeed of 200 m/s, bound for `next`.
fn time(points: &[t::RoutePoint], next: Option<&str>, at: &str, speed_mmps: u32) -> FixTime {
    let key = t::FlightKey {
        gufi: [1; 16],
        aircraft_address: 1,
        centre: *b"KZAU",
        plan_id: *b"PLAN-A\0\0\0\0\0\0",
    };
    let input = t::TrajectoryIssueInput {
        key,
        route: t::RouteProvenance {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 1,
            payload_sha256: [7; 32],
            key,
            reserved: [0; 4],
        },
        cutoff_ms: 1_000_000,
        max_track_age_ms: 5_000,
        owner: t::OwnerProvenance {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 4,
            owner_unit: *b"ZAU1\0\0\0\0",
            owner_state: t::OwnerState::Known,
            reserved: [0; 7],
        },
        route_cursor: next.map(|next| t::ActiveRouteCursor {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 2,
            route_payload_sha256: [7; 32],
            key,
            next_fix: fix(next),
            reserved: [0; 5],
        }),
        track: t::CurrentTrack {
            state_ms: 1_000_000,
            newest_source_ms: 999_000,
            available_ms: 1_000_000,
            message_id: 3,
            aircraft_address: 1,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft: 10_000,
            vertical_rate_fpm: 0,
            groundspeed_mmps: speed_mmps,
        },
        clearance: t::Clearance {
            source_ms: 999_000,
            available_ms: 999_500,
            message_id: 5,
            min_altitude_ft: 0,
            max_altitude_ft: 40_000,
            altitude_at_fix_ft: t::NO_ALTITUDE_FT,
            form: t::ClearanceForm::Window,
            reserved: [0; 3],
        },
        eta_target: t::EtaTarget {
            present: false,
            fix: fix("AAA"),
        },
        points,
    };
    let mut name = FixId::default();
    name[..at.len()].copy_from_slice(at.as_bytes());
    time_to_fix(&input, &name)
}

/// Seconds after 1,000 s, for a time near an expected one.
fn after_s(ms: i64) -> f64 {
    (ms - 1_000_000) as f64 / 1000.0
}

// REQ: OA-FLT-087
// Derivation: a tenth of a degree of the equator is 11,119.5 m on the library's sphere, 55.6 s at
// 200 m/s. BBB is 0.5 degrees away in a line (278.0 s), and by CCC at 0.8 it is 0.8 and 0.3 back
// (611.6 s); a line is all that is known without the leg, after vectors, or with the fix there twice.
#[test]
fn the_time_to_the_fix_is_along_the_route_or_not_before_the_straight_line() {
    let (a, b, c) = (point("AAA", 2), point("BBB", 5), point("CCC", 8));
    let along = |points: &[t::RoutePoint], next| match time(points, Some(next), "BBB", 200_000) {
        FixTime::Along(ms) => after_s(ms),
        other => panic!("{other:?}"),
    };
    assert!((along(&[a, b, c], "AAA") - 278.0).abs() < 0.5);
    assert!((along(&[c, b], "CCC") - 611.6).abs() < 0.5);
    let vectors = t::RoutePoint {
        geometry: t::PathGeometry::VectorsGap,
        ..b
    };
    let far = point("BBB", 9);
    for (points, next) in [
        (vec![a, b, c], None),
        (vec![a, vectors, c], Some("AAA")),
        (vec![a, far, c, b], Some("AAA")),
    ] {
        let FixTime::NotBefore(ms) = time(&points, next, "BBB", 200_000) else {
            panic!("{next:?}");
        };
        assert!((after_s(ms) - 278.0).abs() < 0.5, "{ms}");
    }
}

// REQ: OA-FLT-087
// Derivation: a fix behind the active leg, one the route does not name (a longer name that begins with
// it is another fix), and a track that does not move have no time.
#[test]
fn a_fix_behind_or_off_the_route_and_a_track_with_no_speed_have_no_time() {
    let points = [point("AAA", 2), point("BBB", 5), point("CCC", 8)];
    let at = |next, fix, speed| time(&points, next, fix, speed);
    assert_eq!(at(Some("CCC"), "BBB", 200_000), FixTime::NotAhead);
    let off = FixTime::Unknown("NOT ON ROUTE");
    assert_eq!(at(Some("AAA"), "BB", 200_000), off);
    assert_eq!(at(Some("AAA"), "DDD", 200_000), off);
    let still = FixTime::Unknown("NO SPEED");
    assert_eq!(at(Some("AAA"), "BBB", 0), still);
    assert_eq!(at(None, "BBB", 0), still);
}

// REQ: OA-FLT-087
// Derivation: 2 NM is 3,704 m. On the library's sphere 0.0333 degrees of the equator is 3,702.8 m and
// 0.0334 is 3,713.9 m, 18.6 s at 200 m/s. An aircraft at the fix is at it whatever its leg is.
#[test]
fn an_aircraft_within_two_miles_of_the_fix_has_reached_it() {
    let at = |lon_e7, next| {
        let fix = t::RoutePoint {
            lon_e7,
            ..point("BBB", 0)
        };
        time(&[fix, point("CCC", 8)], next, "BBB", 200_000)
    };
    for next in [Some("BBB"), Some("CCC"), None] {
        assert_eq!(at(333_000, next), FixTime::AtFix);
    }
    let FixTime::Along(ms) = at(334_000, Some("BBB")) else {
        panic!("not reached");
    };
    assert!((after_s(ms) - 18.6).abs() < 0.1, "{ms}");
    assert_eq!(at(334_000, Some("CCC")), FixTime::NotAhead);
}
