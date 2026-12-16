//! The active leg of a flight whose source sends no cursor (OA-REG-073, OA-FLT-062). The trajectory
//! predictor needs the next fix of the route the aircraft is flying to; SFDPS names none, and
//! nothing else sets one. This derives it from the track and the route the flight holds, with the
//! route conformance's own search (`oa_route_conform::nearest_on_route`) and its own limit, so the
//! conflict probe and route conformance never disagree about which leg a flight is on. Class:
//! shell (pure).
//!
//! * The leg is the one holding the nearest point of the route to the track. A flight conformance
//!   would not judge (behind the first point, beyond the last) or would call off route (its
//!   distance less its 95 percent radius over the lateral limit) has no leg: the cursor stays
//!   missing and the predictor answers `ActiveLegUnknown`. Never a guess.
//! * A flight on a leg that follows an open or vector procedure leg (`after_vectors`, as route
//!   conformance reads it, OA-FLT-085) has no leg either: the route has no path there.
//! * The next fix is the end of that leg; a flight nearest a point of the route is read as on the
//!   leg that begins at it.
//! * Hold. A flight keeps the leg it was given the last cycle (same route text) while the track is
//!   still inside it, not beyond its end, not off route and not nearer another leg by
//!   [`LEG_HOLD_MARGIN_M`], so a flight near a turn or between two close legs does not flip.

use oa_flight::trajectory::RoutePoint;
use oa_route_conform::{classify, nearest_on_route, Evidence, LatLon, Place, MAX_ROUTE_POINTS};

/// How much nearer another leg must be, in metres, before a held leg is given up. Ours: a track's
/// position noise is hundreds of metres and the lateral limit of the conformance is kilometres, so
/// a margin of one kilometre keeps a flight on its leg through the noise and still moves it to a
/// leg it has clearly turned onto. It is not an FAA value.
pub const LEG_HOLD_MARGIN_M: f64 = 1_000.0;

/// The next fix of a leg as an index into the route's points.
pub type NextIndex = usize;

fn route_of(points: &[RoutePoint]) -> Option<Vec<LatLon>> {
    if !(2..=MAX_ROUTE_POINTS).contains(&points.len()) {
        return None;
    }
    points
        .iter()
        .map(|p| LatLon::new(f64::from(p.lat_e7) / 1e7, f64::from(p.lon_e7) / 1e7).ok())
        .collect()
}

/// The index of the point the flight is flying to, or `None` when it has no leg (see the module).
/// `held` is the index given the last cycle for the same route; `limit_m` is the lateral limit of
/// the route conformance and `r95_m` the track's own 95 percent radius. `after_vectors` holds a
/// flag for each point that the segment into it follows an open or vector leg; empty or short
/// means none.
pub fn next_fix_index(
    points: &[RoutePoint],
    position: LatLon,
    r95_m: f64,
    limit_m: f64,
    held: Option<NextIndex>,
    after_vectors: &[bool],
) -> Option<NextIndex> {
    let route = route_of(points)?;
    let ell = oa_geo::wgs84();
    let near = nearest_on_route(&ell, &route, position)?;
    if near.place != Place::Along || classify(near.distance_m, r95_m, limit_m) == Evidence::Outside
    {
        return None;
    }
    // Candidate `2 j` is point j, `2 i + 1` the inside of leg i; the leg that holds it ends at
    // the next point.
    let next = near.candidate / 2 + 1;
    if next >= route.len() || after_vectors.get(next) == Some(&true) {
        return None;
    }
    if let Some(held) = held.filter(|h| *h != next && (1..route.len()).contains(h)) {
        let leg = route.get(held - 1..=held)?;
        if let Some(own) = nearest_on_route(&ell, leg, position) {
            // Not past its end (candidate 2 of the two points), still along, not off route, and
            // not clearly farther than the nearest leg.
            if own.place == Place::Along
                && after_vectors.get(held) != Some(&true)
                && own.candidate != 2
                && classify(own.distance_m, r95_m, limit_m) != Evidence::Outside
                && own.distance_m <= near.distance_m + LEG_HOLD_MARGIN_M
            {
                return Some(held);
            }
        }
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use oa_flight::trajectory::{
        AltitudeConstraintKind, FixIdentity, PathGeometry, RouteIdentifier, SpeedConstraintKind,
        SpeedReference,
    };

    // Derivation: a route of four points on the equator, 0, 1, 2 and 3 degrees east (111 km a
    // degree). The legs are 0 to 1, 1 to 2 and 2 to 3, so the next fix of a track on a leg is the
    // index of that leg's end.
    fn point(lon_deg: i32) -> RoutePoint {
        RoutePoint {
            lat_e7: 0,
            lon_e7: lon_deg * 10_000_000,
            min_altitude_ft: oa_flight::trajectory::NO_ALTITUDE_FT,
            max_altitude_ft: oa_flight::trajectory::NO_ALTITUDE_FT,
            min_speed_mmps: oa_flight::trajectory::NO_SPEED_MMPS,
            max_speed_mmps: oa_flight::trajectory::NO_SPEED_MMPS,
            fix: FixIdentity {
                ident: RouteIdentifier {
                    len: 1,
                    bytes: [b'A' + lon_deg as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                },
                region: *b"US\0\0",
                scope: RouteIdentifier {
                    len: 0,
                    bytes: [0; 12],
                },
                class: 0,
            },
            altitude_constraint_kind: AltitudeConstraintKind::None,
            speed_constraint_kind: SpeedConstraintKind::None,
            geometry: PathGeometry::GreatCircleLeg,
            speed_reference: SpeedReference::GroundSpeed,
            reserved: [0; 1],
        }
    }

    fn route() -> Vec<RoutePoint> {
        (0..4).map(point).collect()
    }

    fn at(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).unwrap()
    }

    const LIMIT: f64 = 5_000.0;

    // REQ: OA-FLT-062
    #[test]
    fn a_track_inside_a_leg_is_given_the_end_of_that_leg() {
        let r = route();
        assert_eq!(
            next_fix_index(&r, at(0.0, 0.5), 100.0, LIMIT, None, &[]),
            Some(1)
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 1.5), 100.0, LIMIT, None, &[]),
            Some(2)
        );
        // A track 3 km north of the second leg is still within the limit.
        assert_eq!(
            next_fix_index(&r, at(0.027, 2.5), 100.0, LIMIT, None, &[]),
            Some(3)
        );
    }

    // REQ: OA-FLT-062
    #[test]
    fn no_leg_for_a_track_conformance_would_not_judge_or_would_call_off_route() {
        let r = route();
        // Behind the first point and beyond the last: not judged by the conformance, no leg.
        assert_eq!(
            next_fix_index(&r, at(0.0, -0.5), 100.0, LIMIT, None, &[]),
            None
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 3.5), 100.0, LIMIT, None, &[]),
            None
        );
        // 20 km off the route with a 100 m radius: outside the limit, no leg.
        assert_eq!(
            next_fix_index(&r, at(0.18, 1.5), 100.0, LIMIT, None, &[]),
            None
        );
        // The same distance with a radius that covers it is not outside: it gets the leg.
        assert_eq!(
            next_fix_index(&r, at(0.18, 1.5), 16_000.0, LIMIT, None, &[]),
            Some(2)
        );
        // One point, none, and more points than the library takes: no leg.
        assert_eq!(
            next_fix_index(&r[..1], at(0.0, 0.0), 100.0, LIMIT, None, &[]),
            None
        );
        assert_eq!(
            next_fix_index(&[], at(0.0, 0.0), 100.0, LIMIT, None, &[]),
            None
        );
        let long: Vec<RoutePoint> = (0..=MAX_ROUTE_POINTS as i32)
            .map(|i| point(i % 4))
            .collect();
        assert_eq!(
            next_fix_index(&long, at(0.0, 0.5), 100.0, LIMIT, None, &[]),
            None
        );
    }

    // Derivation: the track is on the first point of the second leg, a point of the route: it is
    // read as on the leg that begins there, so the next fix is the point after it.
    // REQ: OA-FLT-062
    #[test]
    fn a_track_at_a_point_is_on_the_leg_that_begins_there() {
        let r = route();
        assert_eq!(
            next_fix_index(&r, at(0.0, 1.0), 100.0, LIMIT, None, &[]),
            Some(2)
        );
    }

    // Derivation: a held leg is kept while the track is inside it and no other leg is nearer by
    // more than the margin, and given up once the track is past its end or another leg is nearer
    // by more than the margin. The track 500 m past the end of the first leg (next fix 1), by a
    // route that turns north there, is nearer the second leg by about 500 m: within the margin.
    // REQ: OA-FLT-062
    #[test]
    fn a_held_leg_is_kept_inside_the_margin_and_given_up_past_its_end_or_outside_it() {
        let mut r = route();
        // Turn the second leg north: points 0 (0,0), 1 (0,1), 2 (1,1), 3 (1,2) in degrees.
        r[2].lat_e7 = 10_000_000;
        r[2].lon_e7 = 10_000_000;
        r[3].lat_e7 = 10_000_000;
        r[3].lon_e7 = 20_000_000;
        // Inside the first leg, 800 m north of it (nearer the first leg): held 1 is next 1.
        assert_eq!(
            next_fix_index(&r, at(0.0072, 0.5), 100.0, LIMIT, Some(1), &[]),
            Some(1)
        );
        // Held leg 1 (next fix 2 is the leg from point 1 to 2) while the track is on leg 0 but
        // within the margin of leg 1's start: 700 m before the turn, 700 m off leg 1.
        let near_turn = at(0.0, 0.99370);
        assert_eq!(
            next_fix_index(&r, near_turn, 100.0, LIMIT, Some(2), &[]),
            Some(2)
        );
        // The same track with no held leg is given the leg it is on.
        assert_eq!(
            next_fix_index(&r, near_turn, 100.0, LIMIT, None, &[]),
            Some(1)
        );
        // Far from the held leg (2): the nearest is given.
        assert_eq!(
            next_fix_index(&r, at(0.0, 0.5), 100.0, LIMIT, Some(2), &[]),
            Some(1)
        );
        // Past the end of the held leg 1 (at its end point, 111 m off it, well inside the margin):
        // the next leg is given, and far past it the same.
        assert_eq!(
            next_fix_index(&r, at(0.001, 1.0), 100.0, LIMIT, Some(1), &[]),
            Some(2)
        );
        assert_eq!(
            next_fix_index(&r, at(0.5, 1.0), 100.0, LIMIT, Some(1), &[]),
            Some(2)
        );
        // A held index outside the route is ignored.
        assert_eq!(
            next_fix_index(&r, at(0.0, 0.5), 100.0, LIMIT, Some(9), &[]),
            Some(1)
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 0.5), 100.0, LIMIT, Some(0), &[]),
            Some(1)
        );
    }

    // Derivation: the route of four points on the equator; the leg from point 1 to point 2
    // follows a vector leg (point 2 is flagged), so a track on it has no leg, as the route
    // conformance does not judge it. The legs before and after it are given as ever, and a held
    // leg that is flagged is not kept.
    // REQ: OA-FLT-085
    #[test]
    fn a_flight_on_a_leg_that_follows_vectors_has_no_leg() {
        let r = route();
        let flags = [false, false, true, false];
        assert_eq!(
            next_fix_index(&r, at(0.0, 1.5), 100.0, LIMIT, None, &flags),
            None
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 0.5), 100.0, LIMIT, None, &flags),
            Some(1)
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 2.5), 100.0, LIMIT, None, &flags),
            Some(3)
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 1.5), 100.0, LIMIT, Some(2), &flags),
            None
        );
        // Held on the leg before it, nearest the flagged one just past the turn: not kept.
        assert_eq!(
            next_fix_index(&r, at(0.0, 1.0005), 100.0, LIMIT, Some(1), &flags),
            None
        );
        assert_eq!(
            next_fix_index(&r, at(0.0, 1.5), 100.0, LIMIT, None, &[]),
            Some(2)
        );
        // Nearest the leg after the segment but 20 NM off, as route conformance keeps such a
        // track in the segment: off route, so no leg either.
        assert_eq!(
            next_fix_index(&r, at(0.3331, 2.5), 100.0, LIMIT, None, &flags),
            None
        );
    }

    // Derivation: the cycle's held leg is the last cycle's answer, fed back. The route turns north at
    // point 1 (0, 1 deg). Cycle 1 has the track on the second leg (north of the turn): next fix 2.
    // Cycle 2 has it 700 m short of the turn, on leg 0 and 700 m from leg 1: the held leg is
    // within the margin (1,000 m) of the nearest, so it stays 2; cycle 3 has it half way along
    // leg 0, far from the held leg, so it goes back to 1. Without the feedback cycle 2 would be 1
    // (the test above).
    // REQ: OA-FLT-062
    #[test]
    fn the_held_leg_is_carried_from_cycle_to_cycle_and_given_up_when_the_track_leaves_it() {
        let mut r = route();
        r[2].lat_e7 = 10_000_000;
        r[2].lon_e7 = 10_000_000;
        r[3].lat_e7 = 10_000_000;
        r[3].lon_e7 = 20_000_000;
        let mut held = None;
        let mut answers = Vec::new();
        for track in [at(0.5, 1.0), at(0.0, 0.99370), at(0.0, 0.5)] {
            held = next_fix_index(&r, track, 100.0, LIMIT, held, &[]);
            answers.push(held);
        }
        assert_eq!(answers, [Some(2), Some(2), Some(1)]);
    }
}
