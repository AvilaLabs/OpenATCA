//! Route conformance in a segment that follows an open or vector procedure leg (OA-FLT-085):
//! the route lookup's flags and the session's decisions through and after the segment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use oa_airspace::core::route::{CONNECTED_AFTER_VECTORS, CONNECTED_JOINED};

fn view() -> SharedFlightView {
    // The same flight the seventh-train tests use.
    super::seventh_tests::view()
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

// Derivation: four points on the equator at 0, 1, 2 and 3 degrees east; point 2 follows a vector
// leg, so the segment from point 1 to point 2 is not judged. The limit is 1,000 m. 0.3331 degrees
// of latitude is 20 NM (37,040 m at 111,133 m a degree), 4e-5 degrees is 4.4 m.
struct Vectored;

impl RouteSource for Vectored {
    fn associated(&mut self, _: u32) -> bool {
        true
    }
    fn route(&mut self, _: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc {
        for lon in 0..4 {
            scratch.push(LatLon::new(0.0, f64::from(lon)).unwrap());
        }
        RouteAssoc::Route { version: 1 }
    }
    fn route_with_vectors(
        &mut self,
        address: u32,
        scratch: &mut Vec<LatLon>,
        after_vectors: &mut Vec<bool>,
    ) -> RouteAssoc {
        after_vectors.extend([false, false, true, false]);
        self.route(address, scratch)
    }
}

/// The same route with no flag given, as a source that does not know them gives it.
struct Unflagged;

impl RouteSource for Unflagged {
    fn associated(&mut self, _: u32) -> bool {
        true
    }
    fn route(&mut self, address: u32, scratch: &mut Vec<LatLon>) -> RouteAssoc {
        Vectored.route(address, scratch)
    }
}

fn track(second: i64, lat_e7: i32, lon_e7: i32) -> ObservedTrack {
    ObservedTrack {
        state_ns: second * CUTOFF_NS,
        newest_source_ns: second * CUTOFF_NS,
        address: 7,
        lat_e7,
        lon_e7,
        altitude_ft: i32::MIN,
        vertical_rate_fpm: i32::MIN,
        east_mmps: 0,
        north_mmps: 0,
        r95_mm: 0,
    }
}

const TWENTY_NM: i32 = 3_331_000;
const ONE_AND_A_HALF: i32 = 15_000_000;
const TWO_AND_A_HALF: i32 = 25_000_000;

// REQ: OA-FLT-085
#[test]
fn a_track_vectored_20_nm_off_inside_the_segment_raises_nothing_and_is_counted_as_not_judged() {
    let mut c = RouteConform::new(setup(), 4).unwrap();
    for second in 1..=6 {
        c.run(
            &[track(second, TWENTY_NM, ONE_AND_A_HALF)],
            &[],
            &mut Vectored,
        );
        assert_eq!(c.last().alerts, 0, "second {second}");
    }
    assert_eq!(c.not_judged(Reason::InVectors), 6);
    assert_eq!(c.totals().not_judged[reason_index(Reason::InVectors)], 6);
    let totals = c.totals();
    assert_eq!(
        (
            totals.judged_no_alert,
            totals.judged_off_route,
            totals.raised
        ),
        (0, 0, 0)
    );
    // The same track against a source that gives no flags is flagged off route.
    let mut c = RouteConform::new(setup(), 4).unwrap();
    for second in 1..=2 {
        c.run(
            &[track(second, TWENTY_NM, ONE_AND_A_HALF)],
            &[],
            &mut Unflagged,
        );
    }
    assert_eq!(c.last().alerts, 1);
    assert_eq!(c.not_judged(Reason::InVectors), 0);
}

// REQ: OA-FLT-085
#[test]
fn the_track_is_judged_again_once_back_within_the_limit_past_the_end_point() {
    let mut c = RouteConform::new(setup(), 4).unwrap();
    c.run(&[track(1, TWENTY_NM, ONE_AND_A_HALF)], &[], &mut Vectored);
    // At the end point itself: still not judged. Past it and 20 NM off: not judged and never
    // flagged, however long.
    c.run(&[track(2, 0, 20_000_000)], &[], &mut Vectored);
    for second in 3..=8 {
        c.run(
            &[track(second, TWENTY_NM, TWO_AND_A_HALF)],
            &[],
            &mut Vectored,
        );
        assert_eq!(c.last().alerts, 0, "second {second}");
    }
    assert_eq!(c.not_judged(Reason::InVectors), 8);
    // Back on the line past the point (4.4 m): judged, and the segment ends there.
    c.run(&[track(9, 0, 20_000_400)], &[], &mut Vectored);
    assert_eq!(c.totals().judged_no_alert, 1);
    // A later drift to 20 NM off is flagged after two updates, as without any segment.
    c.run(&[track(10, TWENTY_NM, TWO_AND_A_HALF)], &[], &mut Vectored);
    assert_eq!(c.last().alerts, 0);
    c.run(&[track(11, TWENTY_NM, TWO_AND_A_HALF)], &[], &mut Vectored);
    assert_eq!(c.last().alerts, 1);
    assert_eq!(c.totals().raised, 1);
    assert_eq!(c.not_judged(Reason::InVectors), 8);
}

// REQ: OA-FLT-085
#[test]
fn the_lookup_writes_a_flag_for_each_point_marked_after_vectors_and_only_then() {
    use crate::route::{route_commit_stage, route_store_new, RouteStage};
    let v = view();
    let mut store = route_store_new([0; 32]);
    let mut revision = super::seventh_tests::stored_route(
        &v,
        10,
        7,
        &[(0, 0), (0, 10_000_000), (0, 20_000_000), (0, 30_000_000)],
    );
    revision.converted.connected[..4].copy_from_slice(&[
        0,
        CONNECTED_JOINED,
        CONNECTED_AFTER_VECTORS,
        0,
    ]);
    route_commit_stage(&mut store, RouteStage::Revision(revision));
    let mut scratch = Vec::new();
    let mut flags = Vec::new();
    let assoc = lookup_route_with_vectors(&store, &v, 100, &mut scratch, Some(&mut flags));
    assert!(matches!(assoc, RouteAssoc::Route { .. }));
    assert_eq!(flags, [false, false, true, false]);
    assert_eq!(scratch.len(), 4);
    // Without a vector for the flags the lookup is the one it was.
    let mut plain = Vec::new();
    assert_eq!(lookup_route(&store, &v, 100, &mut plain), assoc);
    assert_eq!(plain, scratch);
    // A route the scratch cannot hold leaves no flags behind.
    let mut full = vec![LatLon::new(1.0, 1.0).unwrap(); SCRATCH_POINTS - 1];
    let mut flags = vec![false; SCRATCH_POINTS - 1];
    let assoc = lookup_route_with_vectors(&store, &v, 100, &mut full, Some(&mut flags));
    assert_eq!(assoc, RouteAssoc::Doubtful);
    assert!(full.is_empty() && flags.is_empty());
}
