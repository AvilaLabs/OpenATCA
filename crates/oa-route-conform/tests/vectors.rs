//! A segment that follows an open or vector procedure leg is not judged laterally (OA-FLT-085):
//! the entry, the inside, the point itself, the point after it, the limit after it, a raised
//! alert through it, a changed route and the flags the caller may leave out.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
use common::*;
use oa_route_conform::*;

// Derivation: four points on the equator at 0, 1, 2 and 3 degrees east (about 111.3 km a degree).
// The segment from point 1 to point 2 follows a vector leg, so point 2 carries the flag. 20 NM is
// 37,040 m, which is 0.3331 degrees of latitude (111,133 m a degree of meridian at the equator).
const AFTER: [bool; 4] = [false, false, true, false];
const TWENTY_NM_DEG: f64 = 0.3331;

fn line() -> [LatLon; 4] {
    [ll(0.0, 0.0), ll(0.0, 1.0), ll(0.0, 2.0), ll(0.0, 3.0)]
}

fn at<'a>(t_s: i64, lat: f64, lon: f64, route: &'a [LatLon], flags: &'a [bool]) -> Input<'a> {
    Input {
        after_vectors: flags,
        ..input(t_s, ll(lat, lon), route)
    }
}

fn step(m: &mut ConformMem, t_s: i64, lat: f64, lon: f64, flags: &[bool]) -> Update {
    let route = line();
    conformer()
        .update(m, &at(t_s, lat, lon, &route, flags))
        .unwrap()
}

fn not_judged(u: &Update) -> bool {
    u.verdict == Verdict::NotJudged(Reason::InVectors)
        && u.evidence.is_none()
        && u.distance_m.is_none()
}

// REQ: OA-FLT-085
#[test]
fn a_track_vectored_20_nm_off_the_line_inside_the_segment_is_not_judged() {
    let mut m = ConformMem::default();
    for t in 1..=6 {
        let u = step(&mut m, t, TWENTY_NM_DEG, 1.5, &AFTER);
        assert!(not_judged(&u), "{u:?}");
        assert!(!u.raised);
    }
    assert_eq!(m.in_vectors_to(), Some(2));
    // The same track on a route that carries no flag is flagged off route: the nuisance.
    let mut m = ConformMem::default();
    step(&mut m, 1, TWENTY_NM_DEG, 1.5, &[]);
    let u = step(&mut m, 2, TWENTY_NM_DEG, 1.5, &[]);
    assert_eq!((u.verdict, u.raised), (Verdict::OffRoute, true));
}

// REQ: OA-FLT-085
#[test]
fn a_track_on_the_line_inside_the_segment_is_not_judged_either_never_read_as_conforming() {
    let mut m = ConformMem::default();
    let u = step(&mut m, 1, 0.0, 1.5, &AFTER);
    assert!(not_judged(&u), "{u:?}");
    assert_ne!(u.verdict, Verdict::NoAlert);
}

// REQ: OA-FLT-085
#[test]
fn the_entry_is_the_segment_start_and_just_before_it_is_judged() {
    // Just before point 1 (0.9999 degrees, 11 m short): the leg is the one before the segment.
    let mut m = ConformMem::default();
    let u = step(&mut m, 1, TWENTY_NM_DEG, 0.9999, &AFTER);
    assert_eq!(u.evidence, Some(Evidence::Outside));
    assert_eq!(m.in_vectors_to(), None);
    // At point 1 and just past it the track is in the segment.
    for (t, lon) in [(1, 1.0), (1, 1.0001)] {
        let mut m = ConformMem::default();
        let u = step(&mut m, t, TWENTY_NM_DEG, lon, &AFTER);
        assert!(not_judged(&u), "{lon} {u:?}");
        assert_eq!(m.in_vectors_to(), Some(2));
    }
}

// REQ: OA-FLT-085
#[test]
fn the_end_point_is_still_inside_and_just_after_it_the_track_is_judged_again() {
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, 0.0, 1.5, &AFTER)));
    // At point 2 itself (0 m): still in the segment.
    assert!(not_judged(&step(&mut m, 2, 0.0, 2.0, &AFTER)));
    // Just after it (0.0001 degrees, 11 m): judged, and within the limit.
    let u = step(&mut m, 3, 0.0, 2.0001, &AFTER);
    assert_eq!(
        (u.evidence, u.verdict),
        (Some(Evidence::Inside), Verdict::NoAlert)
    );
    assert_eq!(m.in_vectors_to(), None);
    // Past the end point and 20 NM off: still not judged, never flagged.
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, TWENTY_NM_DEG, 1.5, &AFTER)));
    let u = step(&mut m, 2, TWENTY_NM_DEG, 2.5, &AFTER);
    assert!(not_judged(&u), "{u:?}");
    assert_eq!(m.in_vectors_to(), Some(2));
    // Within the limit past the end point: judged, and the segment ends there.
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, TWENTY_NM_DEG, 1.5, &AFTER)));
    let u = step(&mut m, 2, 0.0, 2.5, &AFTER);
    assert_eq!(u.evidence, Some(Evidence::Inside));
    assert_eq!(m.in_vectors_to(), None);
    // A later drift to 20 NM off is flagged after two updates, as ever.
    let u = step(&mut m, 3, TWENTY_NM_DEG, 2.5, &AFTER);
    assert_eq!(
        (u.evidence, u.verdict),
        (Some(Evidence::Outside), Verdict::NoAlert)
    );
    let u = step(&mut m, 4, TWENTY_NM_DEG, 2.5, &AFTER);
    assert_eq!((u.verdict, u.raised), (Verdict::OffRoute, true));
}

// REQ: OA-FLT-085
#[test]
fn a_track_nearest_the_leg_after_the_segment_at_20_nm_is_never_flagged() {
    // At longitude 2.5 the nearest candidate is the inside of the leg from point 2 to 3, beyond
    // the segment's end, yet the track has not rejoined the route.
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, TWENTY_NM_DEG, 1.5, &AFTER)));
    for t in 2..=9 {
        let u = step(
            &mut m,
            t,
            TWENTY_NM_DEG,
            2.0 + f64::from(t as i32) / 20.0,
            &AFTER,
        );
        assert!(not_judged(&u), "{t} {u:?}");
        assert!(!u.raised);
    }
    assert_eq!(m.in_vectors_to(), Some(2));
}

// REQ: OA-FLT-085
#[test]
fn a_track_that_returns_to_the_line_before_the_end_point_stays_not_judged_until_it_passes_it() {
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, TWENTY_NM_DEG, 1.5, &AFTER)));
    // Back on the line inside the segment, and back behind the segment's start: still inside.
    assert!(not_judged(&step(&mut m, 2, 0.0, 1.9, &AFTER)));
    assert!(not_judged(&step(&mut m, 3, TWENTY_NM_DEG, 0.5, &AFTER)));
    // Past the end point, judged.
    let u = step(&mut m, 4, 0.0, 2.5, &AFTER);
    assert_eq!(u.evidence, Some(Evidence::Inside));
}

// REQ: OA-FLT-085
#[test]
fn the_limit_after_the_gap_is_exact() {
    // The distance of a track 0.002 degrees off, as the crate measures it, as the limit: not
    // outside it, so the track has rejoined and is judged; one ulp over it has not rejoined.
    let route = line();
    let pos = ll(0.002, 2.5);
    let d = dist(ll(0.0, 2.5), pos);
    let run = |limit: f64| {
        let mut p = policy();
        p.lateral_limit_m = limit;
        let c = RouteConformer::new(p).unwrap();
        let mut m = ConformMem::default();
        let into = Input {
            after_vectors: &AFTER,
            ..input(1, ll(0.0, 1.5), &route)
        };
        assert!(c.update(&mut m, &into).unwrap().evidence.is_none());
        let after = Input {
            after_vectors: &AFTER,
            ..input(2, pos, &route)
        };
        (c.update(&mut m, &after).unwrap(), m.in_vectors_to())
    };
    let (u, _) = run(1000.0);
    let measured = u.distance_m.unwrap();
    assert!((measured - d).abs() < 1e-6, "{measured} {d}");
    let (u, stays) = run(measured);
    assert_eq!((u.evidence, stays), (Some(Evidence::Inside), None));
    let (u, stays) = run(measured.next_down());
    assert!(not_judged(&u), "{u:?}");
    assert_eq!(stays, Some(2));
}

// REQ: OA-FLT-085
#[test]
fn a_raised_alert_stays_raised_through_the_segment_and_ends_after_it() {
    let mut m = ConformMem::default();
    // Raised on the first leg, 221 m off with a limit of 100 m.
    step(&mut m, 1, 0.002, 0.5, &AFTER);
    assert!(step(&mut m, 2, 0.002, 0.5, &AFTER).raised);
    let u = step(&mut m, 3, 0.0, 1.5, &AFTER);
    assert!(not_judged(&u));
    assert!(u.raised, "the segment cleared the alert");
    assert_eq!(u.ended, None);
    // Back inside the limit after the end point twice ends it.
    assert!(step(&mut m, 4, 0.0, 2.5, &AFTER).raised);
    let u = step(&mut m, 5, 0.0, 2.6, &AFTER);
    assert_eq!((u.raised, u.ended), (false, Some(AlertEnd::Cleared)));
}

// REQ: OA-FLT-085
#[test]
fn the_counts_restart_in_the_segment() {
    let mut m = ConformMem::default();
    // One off-route update before the segment, then the segment, then one after it, back within
    // the limit to leave it, then one off route: the two off-route updates are not consecutive,
    // so nothing is raised.
    assert_eq!(
        step(&mut m, 1, 0.002, 0.5, &AFTER).evidence,
        Some(Evidence::Outside)
    );
    assert!(not_judged(&step(&mut m, 2, 0.002, 1.5, &AFTER)));
    let u = step(&mut m, 3, 0.0, 2.5, &AFTER);
    assert_eq!(u.evidence, Some(Evidence::Inside));
    let u = step(&mut m, 4, 0.002, 2.5, &AFTER);
    assert_eq!((u.evidence, u.raised), (Some(Evidence::Outside), false));
}

// REQ: OA-FLT-085
#[test]
fn a_changed_route_forgets_the_segment() {
    let route = line();
    let c = conformer();
    let mut m = ConformMem::default();
    let into = at(1, TWENTY_NM_DEG, 1.5, &route, &AFTER);
    assert!(c.update(&mut m, &into).unwrap().evidence.is_none());
    assert_eq!(m.in_vectors_to(), Some(2));
    let mut next = at(2, TWENTY_NM_DEG, 1.5, &route, &[]);
    next.route_version = 2;
    let u = c.update(&mut m, &next).unwrap();
    assert_eq!(u.evidence, Some(Evidence::Outside));
    assert_eq!(m.in_vectors_to(), None);
}

// REQ: OA-FLT-085
#[test]
fn flags_the_caller_leaves_out_or_cannot_use_judge_every_segment() {
    // A short slice: points past its end are not flagged.
    let mut m = ConformMem::default();
    let u = step(&mut m, 1, TWENTY_NM_DEG, 1.5, &AFTER[..2]);
    assert_eq!(u.evidence, Some(Evidence::Outside));
    // A flag on point 0 (no segment into it) and on the last point's far side change nothing
    // before the track is nearest it.
    let mut m = ConformMem::default();
    let u = step(&mut m, 1, TWENTY_NM_DEG, 0.5, &[true, false, false, false]);
    assert_eq!(u.evidence, Some(Evidence::Outside));
}

// REQ: OA-FLT-085
#[test]
fn a_flag_on_the_last_point_ends_with_the_route() {
    let flags = [false, false, false, true];
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, TWENTY_NM_DEG, 2.5, &flags)));
    assert_eq!(m.in_vectors_to(), Some(3));
    // At the last point it is still inside; beyond it the track is past the route.
    assert!(not_judged(&step(&mut m, 2, 0.0, 3.0, &flags)));
    let u = step(&mut m, 3, 0.0, 3.1, &flags);
    assert_eq!(u.verdict, Verdict::NotJudged(Reason::PastLastPoint));
    assert_eq!(m.in_vectors_to(), None);
}

// REQ: OA-FLT-085
#[test]
fn two_segments_in_one_route_are_each_entered_and_left() {
    let flags = [false, false, true, true];
    let mut m = ConformMem::default();
    assert!(not_judged(&step(&mut m, 1, TWENTY_NM_DEG, 1.5, &flags)));
    assert_eq!(m.in_vectors_to(), Some(2));
    // Past point 2 and 20 NM off it has not rejoined: still the first segment.
    assert!(not_judged(&step(&mut m, 2, TWENTY_NM_DEG, 2.5, &flags)));
    assert_eq!(m.in_vectors_to(), Some(2));
    // Back on the line past point 2, it is on the leg into point 3, a segment too.
    assert!(not_judged(&step(&mut m, 3, 0.0, 2.5, &flags)));
    assert_eq!(m.in_vectors_to(), Some(3));
}
