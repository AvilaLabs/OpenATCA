//! Every ring finding, and the refusals of coordinates and the antimeridian.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_sector_check::{Finding, Owner, Point, Refusal, Verdict, MAX_LAT, MAX_LON};

fn with_bad_ring(ring: Vec<Point>) -> Case {
    case(rect(0, 0, 10, 10), vec![one(1, ring)])
}

fn ring_only(c: &Case, expected: &[Finding]) {
    let (r, f) = c.run(0, 64);
    assert_eq!(f, expected);
    assert_eq!(r.verdict, Verdict::Fail);
    assert_eq!(
        (r.stored, r.blocking, r.overflow),
        (expected.len(), expected.len(), 0)
    );
    // a ring fault stops the layer check, and the report says so
    assert!(!r.tiling_checked);
}

// REQ: OA-ASP-080
#[test]
fn fewer_than_three_vertices() {
    ring_only(
        &with_bad_ring(vec![pt(0, 0), pt(5, 0)]),
        &[Finding::TooFewVertices { owner: o(1) }],
    );
    ring_only(
        &with_bad_ring(vec![]),
        &[Finding::TooFewVertices { owner: o(1) }],
    );
}

// REQ: OA-ASP-080
#[test]
fn three_vertices_are_enough() {
    let c = with_bad_ring(vec![pt(0, 0), pt(5, 0), pt(0, 5)]);
    assert!(c.run(0, 64).0.tiling_checked);
}

// REQ: OA-ASP-080
#[test]
fn repeated_consecutive_vertex_names_the_first_of_the_pair() {
    ring_only(
        &with_bad_ring(vec![pt(0, 0), pt(5, 0), pt(5, 0), pt(5, 5)]),
        &[Finding::RepeatedVertex {
            owner: o(1),
            vertex: 1,
        }],
    );
}

// REQ: OA-ASP-080
#[test]
fn last_vertex_equal_to_the_first_is_a_repeat() {
    ring_only(
        &with_bad_ring(vec![pt(0, 0), pt(5, 0), pt(5, 5), pt(0, 0)]),
        &[Finding::RepeatedVertex {
            owner: o(1),
            vertex: 3,
        }],
    );
}

// REQ: OA-ASP-080
#[test]
fn zero_area() {
    ring_only(
        &with_bad_ring(vec![pt(0, 0), pt(5, 0), pt(10, 0)]),
        &[Finding::ZeroArea { owner: o(1) }],
    );
}

// REQ: OA-ASP-080
#[test]
fn crossing_edges_of_one_ring() {
    // a bowtie with unequal lobes: edges 0 and 2 cross
    ring_only(
        &with_bad_ring(vec![pt(0, 0), pt(10, 10), pt(10, 0), pt(0, 5)]),
        &[Finding::SelfIntersection {
            owner: o(1),
            vertex: 0,
            other_vertex: 2,
        }],
    );
}

// REQ: OA-ASP-080
#[test]
fn a_vertex_touching_a_far_edge_and_a_fold_back() {
    // vertex 3 (5,0) lies on edge 0, and edge 3 runs back along it
    ring_only(
        &with_bad_ring(vec![pt(0, 0), pt(10, 0), pt(10, 10), pt(5, 0)]),
        &[
            Finding::SelfIntersection {
                owner: o(1),
                vertex: 0,
                other_vertex: 2,
            },
            Finding::SelfIntersection {
                owner: o(1),
                vertex: 3,
                other_vertex: 0,
            },
        ],
    );
}

// REQ: OA-ASP-080
#[test]
fn two_separate_edges_that_touch_end_to_end_at_a_pinch() {
    // a ring that visits (5,5) twice: edges 1 and 4 meet there, as do 2 and 4, 1 and 5, 2 and 5
    let ring = vec![
        pt(0, 0),
        pt(10, 0),
        pt(5, 5),
        pt(10, 10),
        pt(0, 10),
        pt(5, 5),
    ];
    let (r, f) = with_bad_ring(ring).run(0, 64);
    assert_eq!(r.verdict, Verdict::Fail);
    let pair = |a: u32, b: u32| Finding::SelfIntersection {
        owner: o(1),
        vertex: a,
        other_vertex: b,
    };
    assert_eq!(f, vec![pair(1, 4), pair(1, 5), pair(2, 4), pair(2, 5)]);
}

// REQ: OA-ASP-080
#[test]
fn floor_not_below_ceiling_in_a_volume_and_in_the_boundary() {
    for (floor, ceiling) in [(500, 500), (501, 500)] {
        let c = Case {
            boundary: (rect(0, 0, 10, 10), 0, 1000),
            sectors: vec![(1, vec![(rect(0, 0, 10, 10), floor, ceiling)])],
        };
        ring_only(&c, &[Finding::FloorNotBelowCeiling { owner: o(1) }]);
    }
    let c = Case {
        boundary: (rect(0, 0, 10, 10), 7, 7),
        sectors: vec![(1, vec![(rect(0, 0, 10, 10), 0, 1000)])],
    };
    ring_only(&c, &[Finding::FloorNotBelowCeiling { owner: BD }]);
    // one foot of thickness is enough
    let c = Case {
        boundary: (rect(0, 0, 10, 10), 7, 8),
        sectors: vec![(1, vec![(rect(0, 0, 10, 10), 7, 8)])],
    };
    assert_pass(&c);
}

// REQ: OA-ASP-080
#[test]
fn every_bad_ring_is_named_in_one_run_and_the_boundary_first() {
    let c = Case {
        boundary: (vec![pt(0, 0), pt(10, 0)], 0, 1000),
        sectors: vec![
            (
                2,
                vec![(rect(0, 0, 5, 5), 0, 1000), (vec![pt(1, 1)], 0, 1000)],
            ),
            (1, vec![(vec![pt(0, 0), pt(5, 0), pt(10, 0)], 3, 3)]),
        ],
    };
    let (r, f) = c.run(0, 64);
    assert_eq!(
        f,
        vec![
            Finding::TooFewVertices { owner: BD },
            Finding::TooFewVertices {
                owner: Owner::Volume {
                    sector: 2,
                    volume: 1
                }
            },
            Finding::ZeroArea { owner: o(1) },
            Finding::FloorNotBelowCeiling { owner: o(1) },
        ]
    );
    assert_eq!(r.blocking, 4);
}

// REQ: OA-ASP-082
#[test]
fn coordinates_at_the_range_are_accepted_and_one_past_is_refused() {
    let edge = rect(-MAX_LON / 2, -MAX_LAT, MAX_LON / 2, MAX_LAT);
    assert!(case(edge, vec![]).run(0, 8).0.tiling_checked);
    let bad = |ring: Vec<Point>, vertex: u32| {
        let (r, f) = case(ring, vec![]).run(0, 8);
        assert_eq!(
            r.verdict,
            Verdict::Unchecked(Refusal::CoordinateOutOfRange { owner: BD, vertex })
        );
        assert_eq!(
            (r.stored, r.blocking, r.near_misses, r.overflow),
            (0, 0, 0, 0)
        );
        assert!(!r.tiling_checked);
        assert_eq!(f, vec![]);
    };
    bad(rect(0, 0, 10, MAX_LAT + 1), 2);
    bad(rect(0, -MAX_LAT - 1, 10, 10), 0);
    bad(rect(0, 0, MAX_LON + 1, 10), 1);
    bad(rect(-MAX_LON - 1, 0, 10, 10), 0);
    bad(rect(0, 0, 10, i32::MAX), 2);
    bad(rect(i32::MIN, 0, 10, 10), 0);
}

// REQ: OA-ASP-082
#[test]
fn an_edge_over_half_a_turn_of_longitude_is_the_antimeridian() {
    // exactly 180 degrees is allowed
    let half = rect(0, 0, MAX_LON, 10);
    assert!(case(half, vec![]).run(0, 8).0.tiling_checked);
    let (r, _) = case(rect(-900_000_000, 0, 900_000_001, 10), vec![]).run(0, 8);
    assert_eq!(
        r.verdict,
        Verdict::Unchecked(Refusal::Antimeridian {
            owner: BD,
            vertex: 0
        })
    );
    // a sector volume that crosses it, stored as +179 to -179 degrees, is named by its sector
    let wrap = vec![
        pt(1_790_000_000, 0),
        pt(-1_790_000_000, 0),
        pt(-1_790_000_000, 10),
    ];
    let (r, _) = case(rect(0, 0, 10, 10), vec![one(7, wrap)]).run(0, 8);
    assert_eq!(
        r.verdict,
        Verdict::Unchecked(Refusal::Antimeridian {
            owner: o(7),
            vertex: 0
        })
    );
    // two refused rings: the lower sector id is named, whatever the order of the input
    let wrap = vec![
        pt(1_790_000_000, 0),
        pt(-1_790_000_000, 0),
        pt(-1_790_000_000, 10),
    ];
    let big = vec![
        pt(1_790_000_000, 20),
        pt(1_790_000_000, 30),
        pt(-1_790_000_000, 30),
    ];
    let (r, _) = case(rect(0, 0, 10, 10), vec![one(7, wrap), one(3, big)]).run(0, 8);
    // sector 3 is taken before sector 7, whatever the input order
    assert_eq!(
        r.verdict,
        Verdict::Unchecked(Refusal::Antimeridian {
            owner: o(3),
            vertex: 1
        })
    );
}
