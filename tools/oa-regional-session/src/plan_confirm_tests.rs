#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
//! The position check of a code join (OA-FLT-084): the decision on a plan and a track, the
//! table of a cutoff's joins and the airports of the adaptation.

use crate::plan_confirm::{
    bucket_of, judge, CodeConfirm, ConfirmTally, Expect, Judged, Outcome, Seen, AIRPORT_M, BUCKETS,
    CORRIDOR_M,
};
use crate::plan_join::CodeJoin;
use oa_geo::LatLon;

/// A route along 41.0 N from 87.0 W to 85.0 W (about 168 km).
fn route() -> Vec<LatLon> {
    vec![
        LatLon::new(41.0, -87.0).unwrap(),
        LatLon::new(41.0, -85.0).unwrap(),
    ]
}

/// Degrees of latitude for `m` metres north, close enough for placing a track about a metre
/// either side of a distance (a degree of latitude is about 111.2 km).
fn north(m: f64) -> f64 {
    m / 111_200.0
}

fn seen(lat: f64, lon: f64) -> Seen {
    Seen {
        lat_e7: (lat * 1e7).round() as i32,
        lon_e7: (lon * 1e7).round() as i32,
        altitude_ft: 10_000,
        rate_fpm: 0,
    }
}

fn expect<'a>(route: Option<&'a [LatLon]>, state: u8) -> Expect<'a> {
    Expect {
        route,
        departure: Some(LatLon::new(41.0, -87.0).unwrap()),
        arrival: Some(LatLon::new(41.0, -85.0).unwrap()),
        state,
        levels: (Some(10_000), None),
    }
}

// Derivation: the route runs along 41.0 N; a track 10 km north of it is inside the 18.52 km
// corridor, one 2 km beyond the corridor is outside; the level is the plan's, so only the place
// decides.
// REQ: OA-FLT-084
#[test]
fn a_track_on_the_route_corridor_is_confirmed_and_just_outside_it_is_not() {
    let r = route();
    let e = expect(Some(&r), oa_flight::ST_DEPARTED);
    let inside = judge(seen(41.0 + north(CORRIDOR_M - 1_000.0), -86.0), &e);
    assert_eq!(inside.outcome, Outcome::OnRoute);
    assert!(inside.route_m.is_some_and(|m| m < 18_520));
    let outside = judge(seen(41.0 + north(CORRIDOR_M + 2_000.0), -86.0), &e);
    assert_eq!(outside.outcome, Outcome::Outside);
    // The same place near an airport is no help when the route is resolved.
    let near_airport = judge(seen(41.0 + north(CORRIDOR_M + 2_000.0), -87.0), &e);
    assert_eq!(near_airport.outcome, Outcome::Outside);
}

// Derivation: no resolved route; the plan is departed, the departure airport at 87.0 W and the
// arrival at 85.0 W. A track 50 km from an airport is within the 55.56 km reach; one 60 km from
// both is not.
// REQ: OA-FLT-084
#[test]
fn with_no_resolved_route_a_track_near_an_airport_is_confirmed_and_far_from_both_is_not() {
    let e = expect(None, oa_flight::ST_DEPARTED);
    // 50 km east of the departure airport, then 60 km north of it.
    let lon_per_km = 1.0 / (111.32 * 41.0_f64.to_radians().cos());
    let near = judge(seen(41.0, -87.0 + 50.0 * lon_per_km), &e);
    assert_eq!(near.outcome, Outcome::NearAirport);
    assert_eq!(near.route_m, None);
    let far = judge(seen(41.0 + north(AIRPORT_M + 5_000.0), -87.0), &e);
    assert_eq!(far.outcome, Outcome::Far);
    // Between the two airports and far from both.
    let middle = judge(seen(41.0, -86.0), &e);
    assert_eq!(middle.outcome, Outcome::Far);
    // Near the arrival airport.
    let arriving = judge(seen(41.0, -85.0 - 30.0 * lon_per_km), &e);
    assert_eq!(arriving.outcome, Outcome::NearAirport);
}

// Derivation: the resolved route is the part of the filed route between the SID and STAR the
// snapshot lacks, so it begins 80 km east of the departure airport and ends 80 km west of the arrival
// one. A track at the departure airport (behind the first leg) or at the arrival airport (beyond the
// last) is by that airport; a track 60 km from the airport (20 km behind the first point), past the airport's
// reach, is not, and nor is one beside a leg.
// REQ: OA-FLT-084
#[test]
fn a_track_beyond_either_end_of_a_resolved_route_is_by_the_airport_at_that_end() {
    let lon_per_km = 1.0 / (111.32 * 41.0_f64.to_radians().cos());
    let r = vec![
        LatLon::new(41.0, -87.0 + 80.0 * lon_per_km).unwrap(),
        LatLon::new(41.0, -85.0 - 80.0 * lon_per_km).unwrap(),
    ];
    let e = expect(Some(&r), oa_flight::ST_DEPARTED);
    let at_departure = judge(seen(41.0, -87.0 + 5.0 * lon_per_km), &e);
    assert_eq!(at_departure.outcome, Outcome::NearAirport);
    assert!(at_departure.route_m.is_some_and(|m| m > 18_520));
    let at_arrival = judge(seen(41.0, -85.0 - 5.0 * lon_per_km), &e);
    assert_eq!(at_arrival.outcome, Outcome::NearAirport);
    // 20 km behind the first point and 60 km from the airport: neither near it nor on the route.
    let adrift = judge(seen(41.0, -87.0 + 60.0 * lon_per_km), &e);
    assert_eq!(adrift.outcome, Outcome::Outside);
    // Beside the middle of a leg, near no end: the airports do not help.
    let beside = judge(seen(41.0 + north(CORRIDOR_M + 2_000.0), -86.0), &e);
    assert_eq!(beside.outcome, Outcome::Outside);
}

// Derivation: a plan not known to have departed (active) is by its departure airport only, so a
// track near its arrival airport is not confirmed; a departed one may be at either end. A plan
// that names no airport the adaptation holds has nothing to confirm by.
// REQ: OA-FLT-084
#[test]
fn the_phase_of_the_flight_says_which_airport_counts() {
    let lon_per_km = 1.0 / (111.32 * 41.0_f64.to_radians().cos());
    let at_arrival = seen(41.0, -85.0 - 10.0 * lon_per_km);
    assert_eq!(
        judge(at_arrival, &expect(None, oa_flight::ST_ACTIVE)).outcome,
        Outcome::Far
    );
    assert_eq!(
        judge(at_arrival, &expect(None, oa_flight::ST_DEPARTED)).outcome,
        Outcome::NearAirport
    );
    let at_departure = seen(41.0, -87.0 + 10.0 * lon_per_km);
    assert_eq!(
        judge(at_departure, &expect(None, oa_flight::ST_ACTIVE)).outcome,
        Outcome::NearAirport
    );
    let none = Expect {
        departure: None,
        arrival: None,
        ..expect(None, oa_flight::ST_DEPARTED)
    };
    assert_eq!(judge(at_departure, &none).outcome, Outcome::NoReference);
}

// Derivation: a plan that is not flying (proposed, or one the table no longer holds) confirms
// nothing, and a track with no position cannot be placed.
// REQ: OA-FLT-084
#[test]
fn a_plan_not_flying_or_a_track_with_no_position_is_not_confirmed() {
    let r = route();
    let on = seen(41.0, -86.0);
    assert_eq!(
        judge(on, &expect(Some(&r), oa_flight::ST_PROPOSED)).outcome,
        Outcome::NotFlying
    );
    let lost = Seen {
        lat_e7: i32::MIN,
        lon_e7: i32::MIN,
        ..on
    };
    assert_eq!(
        judge(lost, &expect(Some(&r), oa_flight::ST_ACTIVE)).outcome,
        Outcome::NoPosition
    );
}

// Derivation: the plan states 10,000 ft. A track level at 10,200 is within the 300 ft tolerance;
// level at 11,000 is not; one climbing through 8,000 is moving toward the level and one descending
// through 8,000 is moving away from it; at 36,500 against FL370 the tolerance is 200 ft, so
// 36,750 is out and 36,850 in. A plan that states no level, and a track with no altitude, are not
// contradicted.
// REQ: OA-FLT-084
#[test]
fn an_altitude_the_plan_does_not_allow_is_not_confirmed() {
    let r = route();
    let e = expect(Some(&r), oa_flight::ST_DEPARTED);
    let at = |altitude_ft, rate_fpm| Seen {
        altitude_ft,
        rate_fpm,
        ..seen(41.0, -86.0)
    };
    assert_eq!(judge(at(10_200, 0), &e).outcome, Outcome::OnRoute);
    assert_eq!(judge(at(11_000, 0), &e).outcome, Outcome::Altitude);
    assert_eq!(judge(at(8_000, 1_500), &e).outcome, Outcome::OnRoute);
    assert_eq!(judge(at(8_000, -1_500), &e).outcome, Outcome::Altitude);
    assert_eq!(judge(at(8_000, 100), &e).outcome, Outcome::Altitude);
    assert_eq!(judge(at(8_000, i32::MIN), &e).outcome, Outcome::Altitude);
    let high = Expect {
        levels: (Some(37_000), None),
        ..e
    };
    assert_eq!(judge(at(36_850, 0), &high).outcome, Outcome::OnRoute);
    assert_eq!(judge(at(36_750, 0), &high).outcome, Outcome::Altitude);
    // The interim level counts too.
    let interim = Expect {
        levels: (Some(37_000), Some(10_000)),
        ..e
    };
    assert_eq!(judge(at(10_000, 0), &interim).outcome, Outcome::OnRoute);
    let none = Expect {
        levels: (None, None),
        ..e
    };
    assert_eq!(judge(at(2_000, 0), &none).outcome, Outcome::OnRoute);
    assert_eq!(judge(at(i32::MIN, 0), &e).outcome, Outcome::OnRoute);
    // An altitude that does not fit is no better at the airport.
    let airport = expect(None, oa_flight::ST_DEPARTED);
    let near = Seen {
        altitude_ft: 11_000,
        ..seen(41.0, -86.9)
    };
    assert_eq!(judge(near, &airport).outcome, Outcome::Altitude);
}

fn join(key: u32, gufi: u128, agrees: bool) -> CodeJoin {
    CodeJoin {
        key,
        slot: u32::try_from(gufi).unwrap(),
        code: 0o4123,
        agrees,
        gufi,
    }
}

fn on_route() -> Judged {
    Judged {
        outcome: Outcome::OnRoute,
        route_m: Some(1_000),
    }
}

fn outside() -> Judged {
    Judged {
        outcome: Outcome::Outside,
        route_m: Some(50_000),
    }
}

/// One cutoff of the table: the joins, what each is judged, and the counts it gives.
fn cutoff(
    table: &mut CodeConfirm,
    joins: &[(CodeJoin, Judged)],
    tally: Option<&mut ConfirmTally>,
) -> crate::plan_confirm::ConfirmFrame {
    let list: Vec<CodeJoin> = joins.iter().map(|(j, _)| *j).collect();
    table.begin(&list, &[]);
    for (j, judged) in joins {
        let (at, _) = table.find(j.key).expect("the join has a row");
        table.record(at, *judged);
    }
    table.finish(tally)
}

// Derivation: a join confirmed at one cutoff and outside the corridor at the next is counted as
// having left, at that next cutoff and not again; the join that was never confirmed is not counted
// as having left; the one that comes back is confirmed again and counted confirmed.
// REQ: OA-FLT-084
#[test]
fn a_confirmed_join_that_leaves_the_corridor_is_unconfirmed_the_next_cutoff_and_counted() {
    let mut table = CodeConfirm::new(8);
    let mut tally = ConfirmTally::default();
    let (a, b) = (join(1, 1, true), join(2, 2, false));
    let f = cutoff(
        &mut table,
        &[(a, on_route()), (b, outside())],
        Some(&mut tally),
    );
    assert_eq!(
        (f.code_joins, f.confirmed, f.unconfirmed, f.left),
        (2, 1, 1, 0)
    );
    let f = cutoff(
        &mut table,
        &[(a, outside()), (b, outside())],
        Some(&mut tally),
    );
    assert_eq!((f.confirmed, f.unconfirmed, f.left), (0, 2, 1));
    assert_eq!(f.by_outcome[Outcome::Outside.index()], 2);
    let f = cutoff(
        &mut table,
        &[(a, outside()), (b, outside())],
        Some(&mut tally),
    );
    assert_eq!(f.left, 0, "counted once");
    let f = cutoff(
        &mut table,
        &[(a, on_route()), (b, outside())],
        Some(&mut tally),
    );
    assert_eq!((f.confirmed, f.left), (1, 0));
    assert_eq!(tally.left, 1);
    assert_eq!(tally.left_plans.len(), 1);
    assert_eq!(tally.confirmed_plans.len(), 1);
    assert_eq!(tally.unconfirmed_plans.len(), 2);
    assert_eq!(tally.agree_confirmed.len(), 1);
    assert_eq!(tally.agree_frames, [2, 4]);
}

// Derivation: a join the plan changed hands on (another plan on the same track) is a new join, not
// one that left; a cutoff that looked at no track leaves the memory alone, so the next one still
// knows what was confirmed.
// REQ: OA-FLT-084
#[test]
fn a_new_plan_on_the_track_is_not_a_departure_and_a_cutoff_that_looked_at_nothing_forgets_nothing()
{
    let mut table = CodeConfirm::new(8);
    cutoff(&mut table, &[(join(1, 1, false), on_route())], None);
    let f = cutoff(&mut table, &[(join(1, 2, false), outside())], None);
    assert_eq!((f.unconfirmed, f.left), (1, 0));
    cutoff(&mut table, &[(join(1, 2, false), on_route())], None);
    // A cutoff with the join and no look at its track.
    table.begin(&[join(1, 2, false)], &[]);
    let f = table.finish(None);
    assert_eq!((f.code_joins, f.not_checked, f.left), (1, 1, 0));
    let f = cutoff(&mut table, &[(join(1, 2, false), outside())], None);
    assert_eq!(f.left, 1);
}

// Derivation: a pick the plan's own address refused is judged for the measurement and never
// counted as a join of the cutoff.
// REQ: OA-FLT-084
#[test]
fn a_refused_pick_is_measured_and_is_not_a_join() {
    let mut table = CodeConfirm::new(8);
    let mut tally = ConfirmTally::default();
    let pick = join(7, 9, false);
    table.begin(&[join(1, 1, true)], &[pick]);
    for (key, judged) in [(1, on_route()), (7, on_route())] {
        let (at, _) = table.find(key).unwrap();
        table.record(at, judged);
    }
    let f = table.finish(Some(&mut tally));
    assert_eq!((f.code_joins, f.confirmed), (1, 1));
    assert_eq!(tally.disagree_confirmed.len(), 1);
    assert_eq!(tally.disagree_frames, [1, 1]);
    assert_eq!(tally.agree_frames, [1, 1]);
}

// Derivation: the buckets are 2, 5, 10, 20, 40 and 80 NM, then farther, then no route to measure.
#[test]
fn the_distance_buckets_run_from_two_nautical_miles_to_none() {
    assert_eq!(bucket_of(Some(0)), 0);
    assert_eq!(bucket_of(Some(3_704)), 0);
    assert_eq!(bucket_of(Some(3_705)), 1);
    assert_eq!(bucket_of(Some(18_520)), 2);
    assert_eq!(bucket_of(Some(148_160)), 5);
    assert_eq!(bucket_of(Some(148_161)), BUCKETS - 2);
    assert_eq!(bucket_of(None), BUCKETS - 1);
}
