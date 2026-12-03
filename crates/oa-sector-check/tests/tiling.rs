//! Hand-worked tilings: passes, failures with their exact findings, near misses, order.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_sector_check::{Finding, Layer, Owner, Verdict};

fn square() -> Vec<oa_sector_check::Point> {
    rect(0, 0, 10, 10)
}

// REQ: OA-ASP-079
#[test]
fn square_split_in_two_passes() {
    assert_pass(&case(
        square(),
        vec![one(1, rect(0, 0, 5, 10)), one(2, rect(5, 0, 10, 10))],
    ));
}

// REQ: OA-ASP-079
#[test]
fn square_split_in_four_passes_in_either_orientation() {
    let quarters = vec![
        one(1, rect(0, 0, 5, 5)),
        one(2, rect(5, 0, 10, 5)),
        one(3, rect(5, 5, 10, 10)),
        one(4, rect(0, 5, 5, 10)),
    ];
    assert_pass(&case(square(), quarters.clone()));
    // the same tiling with every ring and the boundary stored clockwise
    let flipped: Vec<_> = quarters
        .into_iter()
        .map(|(id, vs)| {
            let vs = vs
                .into_iter()
                .map(|(mut r, f, c)| {
                    r.reverse();
                    (r, f, c)
                })
                .collect();
            (id, vs)
        })
        .collect();
    let mut boundary = square();
    boundary.reverse();
    assert_pass(&case(boundary, flipped));
}

// REQ: OA-ASP-079
#[test]
fn t_junction_passes() {
    // sector 1's right edge has the vertex (5,5) of sectors 2 and 3 in its middle
    assert_pass(&case(
        square(),
        vec![
            one(1, rect(0, 0, 5, 10)),
            one(2, rect(5, 0, 10, 5)),
            one(3, rect(5, 5, 10, 10)),
        ],
    ));
}

// REQ: OA-ASP-079
#[test]
fn l_shaped_sector_passes() {
    let l = vec![
        pt(0, 0),
        pt(10, 0),
        pt(10, 5),
        pt(5, 5),
        pt(5, 10),
        pt(0, 10),
    ];
    assert_pass(&case(square(), vec![one(1, l), one(2, rect(5, 5, 10, 10))]));
}

// REQ: OA-ASP-079
#[test]
fn sector_with_two_volumes_at_different_altitudes_passes() {
    let c = Case {
        boundary: (square(), 0, 1000),
        sectors: vec![
            (
                1,
                vec![(rect(0, 0, 10, 10), 0, 500), (rect(0, 0, 5, 10), 500, 1000)],
            ),
            (2, vec![(rect(5, 0, 10, 10), 500, 1000)]),
        ],
    };
    assert_pass(&c);
}

// REQ: OA-ASP-079
#[test]
fn stacked_layers_with_different_splits_pass() {
    let c = Case {
        boundary: (square(), 0, 1000),
        sectors: vec![
            (1, vec![(rect(0, 0, 5, 10), 0, 500)]),
            (2, vec![(rect(5, 0, 10, 10), 0, 500)]),
            (3, vec![(rect(0, 0, 10, 5), 500, 1000)]),
            (4, vec![(rect(0, 5, 10, 10), 500, 1000)]),
        ],
    };
    assert_pass(&c);
}

// REQ: OA-ASP-079
#[test]
fn one_unit_gap_sliver_fails_with_its_four_edges() {
    let c = case(
        square(),
        vec![one(1, rect(0, 0, 5, 10)), one(2, rect(6, 0, 10, 10))],
    );
    assert_fail(
        &c,
        &[
            unm(L, (5, 0), (5, 10), o(1)),
            unm(L, (6, 0), (5, 0), BD),
            unm(L, (5, 10), (6, 10), BD),
            unm(L, (6, 10), (6, 0), o(2)),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn one_unit_overlap_fails_with_the_repeated_edges() {
    let c = case(
        square(),
        vec![one(1, rect(0, 0, 6, 10)), one(2, rect(5, 0, 10, 10))],
    );
    assert_fail(
        &c,
        &[
            rep(L, (5, 0), (6, 0), o(1), o(2)),
            rep(L, (6, 10), (5, 10), o(1), o(2)),
            unm(L, (5, 0), (6, 0), o(2)),
            unm(L, (6, 0), (6, 10), o(1)),
            unm(L, (5, 10), (5, 0), o(2)),
            unm(L, (6, 10), (5, 10), o(2)),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn missing_sector_leaves_its_half_unmatched() {
    let c = case(square(), vec![one(1, rect(0, 0, 5, 10))]);
    assert_fail(
        &c,
        &[
            unm(L, (5, 0), (5, 10), o(1)),
            unm(L, (10, 0), (5, 0), BD),
            unm(L, (5, 10), (10, 10), BD),
            unm(L, (10, 10), (10, 0), BD),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn duplicated_sector_is_an_overlap_on_every_edge() {
    let c = case(square(), vec![one(1, square()), one(2, square())]);
    assert_fail(
        &c,
        &[
            rep(L, (0, 0), (10, 0), o(1), o(2)),
            rep(L, (10, 0), (10, 10), o(1), o(2)),
            rep(L, (0, 10), (0, 0), o(1), o(2)),
            rep(L, (10, 10), (0, 10), o(1), o(2)),
            unm(L, (0, 0), (10, 0), o(2)),
            unm(L, (10, 0), (10, 10), o(2)),
            unm(L, (0, 10), (0, 0), o(2)),
            unm(L, (10, 10), (0, 10), o(2)),
        ],
    );
}

// REQ: OA-ASP-080
#[test]
fn duplicated_sector_id_is_named() {
    let c = case(square(), vec![one(3, square()), one(3, square())]);
    assert_fail(
        &c,
        &[
            Finding::DuplicateSectorId { sector: 3 },
            rep(L, (0, 0), (10, 0), o(3), o(3)),
            rep(L, (10, 0), (10, 10), o(3), o(3)),
            rep(L, (0, 10), (0, 0), o(3), o(3)),
            rep(L, (10, 10), (0, 10), o(3), o(3)),
            unm(L, (0, 0), (10, 0), o(3)),
            unm(L, (10, 0), (10, 10), o(3)),
            unm(L, (0, 10), (0, 0), o(3)),
            unm(L, (10, 10), (0, 10), o(3)),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn sector_outside_the_boundary_is_unmatched() {
    let c = case(
        square(),
        vec![one(1, square()), one(2, rect(20, 0, 30, 10))],
    );
    assert_fail(
        &c,
        &[
            unm(L, (20, 0), (30, 0), o(2)),
            unm(L, (30, 0), (30, 10), o(2)),
            unm(L, (20, 10), (20, 0), o(2)),
            unm(L, (30, 10), (20, 10), o(2)),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn floor_gap_of_one_foot_leaves_the_boundary_unmatched_in_that_layer() {
    let c = Case {
        boundary: (square(), 0, 1000),
        sectors: vec![
            (1, vec![(square(), 0, 500)]),
            (2, vec![(square(), 501, 1000)]),
        ],
    };
    let thin = Layer {
        floor_ft: 500,
        ceiling_ft: 501,
    };
    assert_fail(
        &c,
        &[
            unm(thin, (0, 0), (0, 10), BD),
            unm(thin, (10, 0), (0, 0), BD),
            unm(thin, (0, 10), (10, 10), BD),
            unm(thin, (10, 10), (10, 0), BD),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn crossed_edges_are_reported_with_both_owners() {
    // sector 2 pokes out of the top-right corner of sector 1 and of the boundary
    let c = case(square(), vec![one(1, square()), one(2, rect(5, 5, 15, 15))]);
    assert_fail(
        &c,
        &[
            Finding::Crossing {
                layer: L,
                first: er(BD, 1),
                second: er(o(2), 0),
            },
            Finding::Crossing {
                layer: L,
                first: er(BD, 2),
                second: er(o(2), 3),
            },
            Finding::Crossing {
                layer: L,
                first: er(o(1), 1),
                second: er(o(2), 0),
            },
            Finding::Crossing {
                layer: L,
                first: er(o(1), 2),
                second: er(o(2), 3),
            },
            unm(L, (5, 5), (15, 5), o(2)),
            unm(L, (15, 5), (15, 15), o(2)),
            unm(L, (5, 15), (5, 5), o(2)),
            unm(L, (15, 15), (5, 15), o(2)),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn hole_left_in_the_middle_is_named_by_the_four_edges_round_it() {
    let c = case(
        rect(0, 0, 12, 12),
        vec![
            one(1, rect(0, 0, 12, 4)),
            one(2, rect(0, 8, 12, 12)),
            one(3, rect(0, 4, 4, 8)),
            one(4, rect(8, 4, 12, 8)),
        ],
    );
    assert_fail(
        &c,
        &[
            unm(L, (4, 4), (4, 8), o(3)),
            unm(L, (8, 4), (4, 4), o(1)),
            unm(L, (4, 8), (8, 8), o(2)),
            unm(L, (8, 8), (8, 4), o(4)),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn a_gap_and_an_overlap_of_equal_area_do_not_cancel() {
    // overlap x 4..6 and gap x 8..10, each 2 x 10 = 20 square units
    let c = case(
        square(),
        vec![one(1, rect(0, 0, 6, 10)), one(2, rect(4, 0, 8, 10))],
    );
    assert_fail(
        &c,
        &[
            rep(L, (4, 0), (6, 0), o(1), o(2)),
            rep(L, (6, 10), (4, 10), o(1), o(2)),
            unm(L, (4, 0), (6, 0), o(2)),
            unm(L, (6, 0), (6, 10), o(1)),
            unm(L, (8, 0), (8, 10), o(2)),
            unm(L, (10, 0), (8, 0), BD),
            unm(L, (4, 10), (4, 0), o(2)),
            unm(L, (6, 10), (4, 10), o(2)),
            unm(L, (8, 10), (10, 10), BD),
            unm(L, (10, 10), (10, 0), BD),
        ],
    );
}

// REQ: OA-ASP-079
#[test]
fn a_boundary_with_no_sectors_is_all_unmatched() {
    let c = case(square(), vec![]);
    assert_fail(
        &c,
        &[
            unm(L, (0, 0), (0, 10), BD),
            unm(L, (10, 0), (0, 0), BD),
            unm(L, (0, 10), (10, 10), BD),
            unm(L, (10, 10), (10, 0), BD),
        ],
    );
}

/// The four findings of a gap of `xb - xa` between two sectors, on a boundary `x0..x1`, `y0..y1`.
fn sliver(xa: i32, xb: i32, y0: i32, y1: i32) -> Vec<Finding> {
    vec![
        unm(L, (xa, y0), (xa, y1), o(1)),
        unm(L, (xb, y0), (xa, y0), BD),
        unm(L, (xa, y1), (xb, y1), BD),
        unm(L, (xb, y1), (xb, y0), o(2)),
    ]
}

// REQ: OA-ASP-079
#[test]
fn a_one_unit_gap_is_found_at_the_extreme_coordinates() {
    let lat = 900_000_000;
    let lon = 900_000_000;
    let c = case(
        rect(-lon, -lat, lon, lat),
        vec![
            one(1, rect(-lon, -lat, 0, lat)),
            one(2, rect(1, -lat, lon, lat)),
        ],
    );
    assert_fail(&c, &sliver(0, 1, -lat, lat));
    // and without the gap it passes, with edges 900_000_000 long in both directions
    assert_pass(&case(
        rect(-lon, -lat, lon, lat),
        vec![
            one(1, rect(-lon, -lat, 0, lat)),
            one(2, rect(0, -lat, lon, lat)),
        ],
    ));
}

// REQ: OA-ASP-079
#[test]
fn extreme_half_globe_tiles_pass() {
    // 180 degrees of longitude and 180 of latitude in one boundary: the edge spans exactly the
    // allowed half turn
    let lat = 900_000_000;
    let lon = 1_800_000_000;
    assert_pass(&case(
        rect(-lon, -lat, 0, lat),
        vec![
            one(1, rect(-lon, -lat, -lon / 2, lat)),
            one(2, rect(-lon / 2, -lat, 0, lat)),
        ],
    ));
    assert_pass(&case(
        rect(0, -lat, lon, lat),
        vec![
            one(1, rect(0, -lat, 1, lat)),
            one(2, rect(1, -lat, lon, lat)),
        ],
    ));
}

// REQ: OA-ASP-081
#[test]
fn near_misses_are_listed_apart_from_the_failure() {
    let c = case(
        square(),
        vec![one(1, rect(0, 0, 5, 10)), one(2, rect(6, 0, 10, 10))],
    );
    let (r, f) = c.run(2, 64);
    assert_eq!(r.verdict, Verdict::Fail);
    assert_eq!((r.blocking, r.near_misses, r.overflow), (4, 8, 0));
    let near: Vec<Finding> = f.iter().copied().filter(Finding::is_near_miss).collect();
    let nm = |owner: Owner, vertex: u32, o2: Owner, edge: u32| Finding::NearMiss {
        layer: L,
        owner,
        vertex,
        other: er(o2, edge),
    };
    assert_eq!(
        near,
        vec![
            nm(o(1), 1, o(2), 0),
            nm(o(1), 1, o(2), 3),
            nm(o(1), 2, o(2), 2),
            nm(o(1), 2, o(2), 3),
            nm(o(2), 0, o(1), 0),
            nm(o(2), 0, o(1), 1),
            nm(o(2), 3, o(1), 1),
            nm(o(2), 3, o(1), 2),
        ]
    );
    // the failures come first in the list, the near misses after them
    assert!(f[..4].iter().all(|x| !x.is_near_miss()));
    // distance 0 asks for none, and a distance below the 1-unit gap finds none
    assert_eq!(c.run(0, 64).0.near_misses, 0);
}

// REQ: OA-ASP-081
#[test]
fn a_distance_below_the_gap_finds_no_near_miss_and_the_gap_itself_is_the_limit() {
    let c = case(
        square(),
        vec![one(1, rect(0, 0, 5, 10)), one(2, rect(7, 0, 10, 10))],
    );
    // the gap is 2 wide: distance 1 sees nothing, distance 2 sees the vertices, at the limit
    assert_eq!(c.run(1, 64).0.near_misses, 0);
    assert_eq!(c.run(2, 64).0.near_misses, 8);
}

// REQ: OA-ASP-081
#[test]
fn a_thin_sector_passes_and_its_neighbours_are_near_misses() {
    let c = case(
        rect(0, 0, 100, 10),
        vec![
            one(1, rect(0, 0, 50, 10)),
            one(2, rect(50, 0, 51, 10)),
            one(3, rect(51, 0, 100, 10)),
        ],
    );
    let (r, f) = c.run(1, 64);
    assert_eq!(r.verdict, Verdict::Pass);
    assert_eq!((r.blocking, r.near_misses, r.stored), (0, 16, 16));
    assert!(f.iter().all(Finding::is_near_miss));
    assert_eq!(c.run(0, 64).0.near_misses, 0);
}

// REQ: OA-ASP-081
#[test]
fn a_vertex_on_another_ring_is_never_a_near_miss() {
    // T-junction: the vertex (5,5) lies on sector 1's edge, 0 away
    let c = case(
        square(),
        vec![
            one(1, rect(0, 0, 5, 10)),
            one(2, rect(5, 0, 10, 5)),
            one(3, rect(5, 5, 10, 10)),
        ],
    );
    let (r, f) = c.run(3, 64);
    assert_eq!(r.verdict, Verdict::Pass);
    assert_eq!(f, vec![]);
}

// REQ: OA-ASP-081
#[test]
fn the_order_of_sectors_in_the_input_changes_nothing() {
    let sectors = vec![
        one(1, rect(0, 0, 12, 4)),
        one(2, rect(0, 8, 12, 12)),
        one(3, rect(0, 4, 4, 8)),
        one(4, rect(8, 4, 12, 8)),
    ];
    let base = case(rect(0, 0, 12, 12), sectors.clone()).run(1, 64);
    assert_eq!(base.0.blocking, 4);
    let mut perm = [0usize, 1, 2, 3];
    let mut seen = 0;
    // every one of the 24 orders, by Heap's algorithm written out
    let mut c = [0usize; 4];
    let mut i = 0;
    let mut orders = vec![perm];
    while i < 4 {
        if c[i] < i {
            if i % 2 == 0 {
                perm.swap(0, i);
            } else {
                perm.swap(c[i], i);
            }
            orders.push(perm);
            c[i] += 1;
            i = 0;
        } else {
            c[i] = 0;
            i += 1;
        }
    }
    for order in orders {
        let shuffled: Vec<_> = order.iter().map(|&k| sectors[k].clone()).collect();
        assert_eq!(case(rect(0, 0, 12, 12), shuffled).run(1, 64), base);
        seen += 1;
    }
    assert_eq!(seen, 24);
}

// REQ: OA-ASP-081
#[test]
fn a_short_list_keeps_the_first_findings_in_order_and_counts_the_rest() {
    let c = case(
        rect(0, 0, 12, 12),
        vec![
            one(1, rect(0, 0, 12, 4)),
            one(2, rect(0, 8, 12, 12)),
            one(3, rect(0, 4, 4, 8)),
            one(4, rect(8, 4, 12, 8)),
        ],
    );
    let all = c.run(0, 64).1;
    assert_eq!(all.len(), 4);
    for room in 0..=5usize {
        let (r, f) = c.run(0, room);
        let kept = room.min(4);
        assert_eq!(f, all[..kept].to_vec(), "room {room}");
        assert_eq!(r.stored, kept);
        assert_eq!(r.overflow, 4 - kept);
        assert_eq!(r.blocking, 4);
        assert_eq!(r.verdict, Verdict::Fail);
    }
}

// REQ: OA-ASP-081
#[test]
fn overflowing_near_misses_are_counted_not_dropped() {
    let c = case(
        rect(0, 0, 100, 10),
        vec![
            one(1, rect(0, 0, 50, 10)),
            one(2, rect(50, 0, 51, 10)),
            one(3, rect(51, 0, 100, 10)),
        ],
    );
    let (r, f) = c.run(1, 10);
    assert_eq!((r.stored, r.overflow, r.near_misses), (10, 6, 16));
    assert_eq!(f.len(), 10);
    // still a pass: only near misses overflowed
    assert_eq!(r.verdict, Verdict::Pass);
}

// REQ: OA-ASP-081
#[test]
fn a_failure_sorts_before_a_near_miss_when_the_list_is_short() {
    let c = case(
        square(),
        vec![one(1, rect(0, 0, 5, 10)), one(2, rect(6, 0, 10, 10))],
    );
    let (r, f) = c.run(2, 4);
    assert_eq!(f.len(), 4);
    assert!(f.iter().all(|x| !x.is_near_miss()));
    assert_eq!(
        (r.stored, r.overflow, r.blocking, r.near_misses),
        (4, 8, 4, 8)
    );
}

// REQ: OA-ASP-079
#[test]
fn volumes_of_one_sector_that_overlap_fail_like_two_sectors() {
    // the same overlap as between two sectors, here between volumes 0 and 1 of sector 1
    let v1 = Owner::Volume {
        sector: 1,
        volume: 1,
    };
    let c = Case {
        boundary: (square(), 0, 1000),
        sectors: vec![(
            1,
            vec![(rect(0, 0, 6, 10), 0, 1000), (rect(5, 0, 10, 10), 0, 1000)],
        )],
    };
    assert_fail(
        &c,
        &[
            rep(L, (5, 0), (6, 0), o(1), v1),
            rep(L, (6, 10), (5, 10), o(1), v1),
            unm(L, (5, 0), (6, 0), v1),
            unm(L, (6, 0), (6, 10), o(1)),
            unm(L, (5, 10), (5, 0), v1),
            unm(L, (6, 10), (5, 10), v1),
        ],
    );
}

// REQ: OA-ASP-080
#[test]
fn a_hole_cut_into_a_volume_by_a_slit_is_a_self_intersection() {
    // a volume ring has no hole; one drawn with a slit to the hole runs over its own slit
    let keyhole = vec![
        pt(0, 0),
        pt(10, 0),
        pt(10, 10),
        pt(0, 10),
        pt(0, 5),
        pt(4, 5),
        pt(4, 6),
        pt(6, 6),
        pt(6, 4),
        pt(4, 4),
        pt(4, 5),
        pt(0, 5),
    ];
    let (r, f) = case(square(), vec![one(1, keyhole)]).run(0, 64);
    assert_eq!(r.verdict, Verdict::Fail);
    assert!(!r.tiling_checked);
    assert!(f.contains(&Finding::SelfIntersection {
        owner: o(1),
        vertex: 4,
        other_vertex: 10
    }));
}

// REQ: OA-ASP-079
#[test]
fn a_hole_filled_by_an_inner_ring_inside_a_volume_is_an_overlap() {
    // an outer volume and an inner one that is meant to be its hole: the inner ring is covered
    // twice, so its four edges are unmatched
    let c = case(square(), vec![one(1, square()), one(2, rect(4, 4, 6, 6))]);
    assert_fail(
        &c,
        &[
            unm(L, (4, 4), (6, 4), o(2)),
            unm(L, (6, 4), (6, 6), o(2)),
            unm(L, (4, 6), (4, 4), o(2)),
            unm(L, (6, 6), (4, 6), o(2)),
        ],
    );
}
