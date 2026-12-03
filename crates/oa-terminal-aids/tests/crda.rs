//! The converging-runway ghost, on hand-worked cases, refusals and a seeded sweep against a
//! separately written reference.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_terminal_aids::crda::*;

const TOL: f64 = 1e-9;

fn pt(east_m: f64, north_m: f64) -> Point {
    Point { east_m, north_m }
}

fn approach(east_m: f64, north_m: f64, course_deg: f64, max_m: f64, half_m: f64) -> Approach {
    Approach {
        reference: pt(east_m, north_m),
        course_deg,
        max_distance_m: max_m,
        half_width_m: half_m,
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= TOL
}

fn near_pt(p: Point, east_m: f64, north_m: f64) -> bool {
    near(p.east_m, east_m) && near(p.north_m, north_m)
}

fn ghost_of(o: Outcome) -> Ghost {
    match o {
        Outcome::Ghost(g) => g,
        Outcome::NoGhost => panic!("expected a ghost"),
    }
}

/// The next representable value above (`up`) or below `x`, for a finite non-zero `x`.
fn step(x: f64, up: bool) -> f64 {
    let toward_larger_bits = up == (x > 0.0);
    let bits = x.to_bits();
    f64::from_bits(if toward_larger_bits {
        bits + 1
    } else {
        bits - 1
    })
}

/// Own approach flies north into (0, 0): aircraft are south of it. The other flies east into
/// (3000, 1000): aircraft are west of it.
fn own() -> Approach {
    approach(0.0, 0.0, 0.0, 10_000.0, 400.0)
}

fn other() -> Approach {
    approach(3000.0, 1000.0, 90.0, 12_000.0, 600.0)
}

// REQ: OA-DSP-120
#[test]
fn tie_ghost_keeps_distance_and_lateral_offset() {
    // d = 5000 south of the reference, l = 120 right (east) of a northbound course.
    // Ghost: 5000 west of (3000, 1000), 120 right (south) of an eastbound course.
    let g = ghost_of(ghost(pt(120.0, -5000.0), &own(), &other(), Mode::Tie).unwrap());
    assert!(near_pt(g.position, -2000.0, 880.0));
    assert!(near(g.distance_m, 5000.0));
    assert!(near(g.lateral_m, 120.0));
}

// REQ: OA-DSP-120
#[test]
fn left_of_course_stays_left_on_the_other_approach() {
    // l = -200 (left): the ghost is 200 north of the eastbound course line.
    let g = ghost_of(ghost(pt(-200.0, -5000.0), &own(), &other(), Mode::Tie).unwrap());
    assert!(near_pt(g.position, -2000.0, 1200.0));
    assert!(near(g.lateral_m, -200.0));
}

// REQ: OA-DSP-120
#[test]
fn stagger_adds_its_distance_back() {
    let mode = Mode::Stagger { distance_m: 1500.0 };
    let g = ghost_of(ghost(pt(120.0, -5000.0), &own(), &other(), mode).unwrap());
    assert!(near_pt(g.position, -3500.0, 880.0));
    assert!(near(g.distance_m, 6500.0));
    assert!(near(g.lateral_m, 120.0));
}

// REQ: OA-DSP-120
#[test]
fn stagger_of_zero_is_tie() {
    let p = pt(-33.0, -7777.0);
    let tie = ghost(p, &own(), &other(), Mode::Tie).unwrap();
    let zero = ghost(p, &own(), &other(), Mode::Stagger { distance_m: 0.0 }).unwrap();
    assert_eq!(tie, zero);
}

// REQ: OA-DSP-120
#[test]
fn the_ghost_is_not_tested_against_the_other_region() {
    // Stagger puts the ghost 12,500 back, past the other approach's 12,000.
    let mode = Mode::Stagger { distance_m: 7000.0 };
    let g = ghost_of(ghost(pt(0.0, -5500.0), &own(), &other(), mode).unwrap());
    assert!(near(g.distance_m, 12_500.0));
    assert!(near_pt(g.position, 3000.0 - 12_500.0, 1000.0));
}

// REQ: OA-DSP-120
#[test]
fn the_pair_is_directional_the_other_way_round() {
    // From the eastbound approach to the northbound one: 5000 west of (3000, 1000), 120 south
    // of its line (l = 120 right of eastbound) lands 5000 south of (0, 0), 120 east.
    let p = pt(3000.0 - 5000.0, 1000.0 - 120.0);
    let g = ghost_of(ghost(p, &other(), &own(), Mode::Tie).unwrap());
    assert!(near_pt(g.position, 120.0, -5000.0));
}

// REQ: OA-DSP-120
#[test]
fn oblique_courses_hand_worked() {
    // Own course 180 (southbound), reference (1000, 2000): aircraft are north of it.
    // Aircraft (1250, 6000): d = 4000 back, l = right of southbound = west = -250.
    // Other course 270 (westbound), reference (-500, -800): ghost is d = 4000 east of it,
    // l = -250, right of westbound is north, so -250 is 250 south: (-500 + 4000, -800 - 250).
    let own = approach(1000.0, 2000.0, 180.0, 9000.0, 300.0);
    let other = approach(-500.0, -800.0, 270.0, 9000.0, 300.0);
    let g = ghost_of(ghost(pt(1250.0, 6000.0), &own, &other, Mode::Tie).unwrap());
    assert!(near(g.distance_m, 4000.0));
    assert!(near(g.lateral_m, -250.0));
    assert!(near_pt(g.position, 3500.0, -1050.0));
}

fn mirror_course(c: f64) -> f64 {
    if c == 0.0 {
        0.0
    } else {
        360.0 - c
    }
}

fn mirror_approach(a: &Approach) -> Approach {
    approach(
        -a.reference.east_m,
        a.reference.north_m,
        mirror_course(a.course_deg),
        a.max_distance_m,
        a.half_width_m,
    )
}

// REQ: OA-DSP-120
#[test]
fn mirror_symmetry_across_the_north_axis() {
    // Reflecting east to west reflects every course and swaps left and right, for both
    // approaches, so the ghost of the reflected aircraft is the reflected ghost.
    let own = approach(400.0, -300.0, 30.0, 15_000.0, 900.0);
    let other = approach(-2500.0, 1700.0, 100.0, 20_000.0, 900.0);
    for mode in [Mode::Tie, Mode::Stagger { distance_m: 2222.0 }] {
        // 7000 back along the course, 350 right: inside.
        let (s, c) = (30f64.to_radians().sin(), 30f64.to_radians().cos());
        let p = pt(
            400.0 - 7000.0 * s + 350.0 * c,
            -300.0 - 7000.0 * c - 350.0 * s,
        );
        let a = ghost_of(ghost(p, &own, &other, mode).unwrap());
        let m = ghost_of(
            ghost(
                pt(-p.east_m, p.north_m),
                &mirror_approach(&own),
                &mirror_approach(&other),
                mode,
            )
            .unwrap(),
        );
        assert!(near(m.position.east_m, -a.position.east_m));
        assert!(near(m.position.north_m, a.position.north_m));
        // The reflection swaps left and right.
        assert!(near(m.lateral_m, -a.lateral_m));
        assert!(near(m.distance_m, a.distance_m));
    }
}

// REQ: OA-DSP-120
#[test]
fn tie_ghost_of_a_ghost_returns_to_the_start() {
    let a = approach(-800.0, 1200.0, 37.0, 18_000.0, 1500.0);
    let b = approach(2600.0, -900.0, 251.0, 18_000.0, 1500.0);
    for (d, l) in [
        (4000.0, 700.0),
        (17_500.0, -1499.0),
        (0.5, 0.25),
        (9000.0, -3.0),
    ] {
        let (s, c) = (37f64.to_radians().sin(), 37f64.to_radians().cos());
        let p = pt(-800.0 - d * s + l * c, 1200.0 - d * c - l * s);
        let g = ghost_of(ghost(p, &a, &b, Mode::Tie).unwrap());
        let back = ghost_of(ghost(g.position, &b, &a, Mode::Tie).unwrap());
        assert!(near_pt(back.position, p.east_m, p.north_m));
        assert!(near(back.distance_m, d));
        assert!(near(back.lateral_m, l));
    }
}

// REQ: OA-DSP-120
#[test]
fn stagger_there_and_nothing_back_is_the_stagger_further_in() {
    // Ghost with stagger 800, then the tie ghost back: 800 further back than the start.
    let g = ghost_of(
        ghost(
            pt(50.0, -4000.0),
            &own(),
            &other(),
            Mode::Stagger { distance_m: 800.0 },
        )
        .unwrap(),
    );
    let back = ghost_of(ghost(g.position, &other(), &own(), Mode::Tie).unwrap());
    assert!(near_pt(back.position, 50.0, -4800.0));
}

// REQ: OA-DSP-120
#[test]
fn region_edges_and_one_step_either_side() {
    // Northbound, so the frame is exact: d = -north, l = east.
    let o = own();
    let t = other();
    let inside = |e: f64, n: f64| {
        matches!(
            ghost(pt(e, n), &o, &t, Mode::Tie).unwrap(),
            Outcome::Ghost(_)
        )
    };
    // The far edge, 10,000 back.
    assert!(inside(0.0, -10_000.0));
    assert!(!inside(0.0, step(-10_000.0, false)));
    assert!(inside(0.0, step(-10_000.0, true)));
    // The reference point itself, d = 0, and just past it.
    assert!(inside(0.0, 0.0));
    assert!(!inside(0.0, 1e-300));
    assert!(inside(0.0, -1e-300));
    // The right edge, 400.
    assert!(inside(400.0, -5000.0));
    assert!(!inside(step(400.0, true), -5000.0));
    assert!(inside(step(400.0, false), -5000.0));
    // The left edge, -400.
    assert!(inside(-400.0, -5000.0));
    assert!(!inside(step(-400.0, false), -5000.0));
    assert!(inside(step(-400.0, true), -5000.0));
    // The corners.
    assert!(inside(400.0, -10_000.0));
    assert!(inside(-400.0, 0.0));
    assert!(!inside(401.0, -10_001.0));
}

// REQ: OA-DSP-120
#[test]
fn each_condition_alone_gives_no_ghost() {
    let o = own();
    let t = other();
    let none = |e: f64, n: f64| ghost(pt(e, n), &o, &t, Mode::Tie).unwrap() == Outcome::NoGhost;
    assert!(none(0.0, -10_001.0)); // too far back only
    assert!(none(0.0, 1.0)); // past the reference only
    assert!(none(401.0, -5000.0)); // too far right only
    assert!(none(-401.0, -5000.0)); // too far left only
    assert!(none(5000.0, -5000.0)); // far off to the side
                                    // Inside the other approach's region (west of its reference point) but not the own's.
    assert!(none(-2500.0, 1000.0));
}

// REQ: OA-DSP-120
#[test]
fn the_other_regions_size_does_not_decide_the_own_region() {
    let o = approach(0.0, 0.0, 0.0, 10_000.0, 400.0);
    let tiny = approach(3000.0, 1000.0, 90.0, 1.0, 1.0);
    assert!(matches!(
        ghost(pt(300.0, -9000.0), &o, &tiny, Mode::Tie).unwrap(),
        Outcome::Ghost(_)
    ));
}

// REQ: OA-DSP-120
#[test]
fn every_refusal_is_named() {
    let p = pt(0.0, -5000.0);
    let (o, t) = (own(), other());
    let run = |p: Point, o: &Approach, t: &Approach, m: Mode| ghost(p, o, t, m).unwrap_err();
    let bad = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    for v in bad {
        assert_eq!(
            run(pt(v, 0.0), &o, &t, Mode::Tie),
            Refusal::PositionNotFinite
        );
        assert_eq!(
            run(pt(0.0, v), &o, &t, Mode::Tie),
            Refusal::PositionNotFinite
        );
        let mut a = o;
        a.reference.north_m = v;
        assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::ReferenceNotFinite);
        let mut a = o;
        a.reference.east_m = v;
        assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::ReferenceNotFinite);
        let mut a = o;
        a.course_deg = v;
        assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::CourseNotFinite);
        let mut a = o;
        a.max_distance_m = v;
        assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::MaxDistanceNotFinite);
        let mut a = o;
        a.half_width_m = v;
        assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::HalfWidthNotFinite);
        assert_eq!(
            run(p, &o, &t, Mode::Stagger { distance_m: v }),
            Refusal::StaggerNotFinite
        );
    }
    // Out of range, one past the stated limit each.
    assert_eq!(
        run(pt(200_001.0, 0.0), &o, &t, Mode::Tie),
        Refusal::PositionOutOfRange
    );
    assert_eq!(
        run(pt(0.0, -200_001.0), &o, &t, Mode::Tie),
        Refusal::PositionOutOfRange
    );
    let mut a = o;
    a.reference.east_m = 200_001.0;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::ReferenceOutOfRange);
    let mut a = o;
    a.reference.north_m = -200_001.0;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::ReferenceOutOfRange);
    let mut a = o;
    a.course_deg = 360.0;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::CourseOutOfRange);
    a.course_deg = -0.5;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::CourseOutOfRange);
    let mut a = o;
    a.max_distance_m = 0.5;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::MaxDistanceOutOfRange);
    a.max_distance_m = 100_001.0;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::MaxDistanceOutOfRange);
    let mut a = o;
    a.half_width_m = 0.5;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::HalfWidthOutOfRange);
    a.half_width_m = 20_001.0;
    assert_eq!(run(p, &a, &t, Mode::Tie), Refusal::HalfWidthOutOfRange);
    assert_eq!(
        run(p, &o, &t, Mode::Stagger { distance_m: -1.0 }),
        Refusal::StaggerOutOfRange
    );
    assert_eq!(
        run(
            p,
            &o,
            &t,
            Mode::Stagger {
                distance_m: 20_001.0
            }
        ),
        Refusal::StaggerOutOfRange
    );
}

// REQ: OA-DSP-120
#[test]
fn limits_are_inclusive_and_accepted() {
    let mut a = approach(200_000.0, -200_000.0, 359.999, 100_000.0, 20_000.0);
    a.max_distance_m = 1.0;
    a.half_width_m = 1.0;
    let ok = ghost(
        pt(-200_000.0, 200_000.0),
        &a,
        &a,
        Mode::Stagger {
            distance_m: 20_000.0,
        },
    );
    assert!(ok.is_ok());
    let b = approach(0.0, 0.0, 0.0, 100_000.0, 20_000.0);
    assert!(ghost(pt(0.0, 0.0), &b, &b, Mode::Stagger { distance_m: 0.0 }).is_ok());
}

// REQ: OA-DSP-120
#[test]
fn a_refusal_is_checked_on_the_other_approach_too_and_in_order() {
    let p = pt(0.0, -5000.0);
    let mut bad_other = other();
    bad_other.course_deg = f64::NAN;
    assert_eq!(
        ghost(p, &own(), &bad_other, Mode::Tie).unwrap_err(),
        Refusal::CourseNotFinite
    );
    // Even when the aircraft is outside its own region, a bad other approach is refused.
    assert_eq!(
        ghost(pt(5000.0, 5000.0), &own(), &bad_other, Mode::Tie).unwrap_err(),
        Refusal::CourseNotFinite
    );
    // Order: position, own, other, mode.
    let mut bad_own = own();
    bad_own.half_width_m = f64::NAN;
    let m = Mode::Stagger {
        distance_m: f64::NAN,
    };
    assert_eq!(
        ghost(pt(f64::NAN, 0.0), &bad_own, &bad_other, m).unwrap_err(),
        Refusal::PositionNotFinite
    );
    assert_eq!(
        ghost(p, &bad_own, &bad_other, m).unwrap_err(),
        Refusal::HalfWidthNotFinite
    );
    assert_eq!(
        ghost(p, &own(), &bad_other, m).unwrap_err(),
        Refusal::CourseNotFinite
    );
    assert_eq!(
        ghost(p, &own(), &other(), m).unwrap_err(),
        Refusal::StaggerNotFinite
    );
}

// REQ: OA-DSP-120
#[test]
fn counts_record_each_outcome_in_its_own_slot() {
    let mut c = RefusalCounts::default();
    assert!(ghost_counted(pt(0.0, -5000.0), &own(), &other(), Mode::Tie, &mut c).is_some());
    assert!(ghost_counted(pt(0.0, -5000.0), &own(), &other(), Mode::Tie, &mut c).is_some());
    assert!(ghost_counted(pt(0.0, 5000.0), &own(), &other(), Mode::Tie, &mut c).is_some());
    assert!(ghost_counted(pt(f64::NAN, 0.0), &own(), &other(), Mode::Tie, &mut c).is_none());
    let m = Mode::Stagger { distance_m: -1.0 };
    assert!(ghost_counted(pt(0.0, -5000.0), &own(), &other(), m, &mut c).is_none());
    assert!(ghost_counted(pt(0.0, -5000.0), &own(), &other(), m, &mut c).is_none());
    assert_eq!(c.ghosts, 2);
    assert_eq!(c.no_ghosts, 1);
    assert_eq!(refusal_count(&c, Refusal::PositionNotFinite), 1);
    assert_eq!(refusal_count(&c, Refusal::StaggerOutOfRange), 2);
    assert_eq!(c.refused.iter().sum::<u32>(), 3);
}

// REQ: OA-DSP-120
#[test]
fn refusal_slots_are_distinct_and_in_order() {
    for (i, r) in REFUSALS.iter().enumerate() {
        assert_eq!(refusal_index(*r), i);
    }
    let mut refused = [0u32; REFUSALS.len()];
    refused[0] = u32::MAX;
    let mut c = RefusalCounts {
        ghosts: u32::MAX,
        no_ghosts: u32::MAX,
        refused,
    };
    assert!(ghost_counted(pt(0.0, -5000.0), &own(), &other(), Mode::Tie, &mut c).is_some());
    assert!(ghost_counted(pt(0.0, 5000.0), &own(), &other(), Mode::Tie, &mut c).is_some());
    assert!(ghost_counted(pt(f64::NAN, 0.0), &own(), &other(), Mode::Tie, &mut c).is_none());
    assert_eq!(
        (c.ghosts, c.no_ghosts, c.refused[0]),
        (u32::MAX, u32::MAX, u32::MAX)
    );
}

// ---- seeded sweep against a separately written reference ----

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

/// The reference works in range and compass bearing, with the standard library's functions: the
/// aircraft's range and bearing from the reference point give the angle alpha off the course;
/// `d = -range cos(alpha)` and `l = range sin(alpha)`. The ghost is the range `hypot(d', l)` from
/// the other reference point on the bearing `course2 + atan2(l, -d')`.
fn reference(
    p: Point,
    own: &Approach,
    other: &Approach,
    offset: f64,
) -> Option<(f64, f64, f64, f64)> {
    let de = p.east_m - own.reference.east_m;
    let dn = p.north_m - own.reference.north_m;
    let range = de.hypot(dn);
    let alpha = de.atan2(dn) - own.course_deg.to_radians();
    let d = -range * alpha.cos();
    let l = range * alpha.sin();
    if !(0.0..=own.max_distance_m).contains(&d) || l.abs() > own.half_width_m {
        return None;
    }
    let d2 = d + offset;
    let bearing = other.course_deg.to_radians() + l.atan2(-d2);
    let r2 = d2.hypot(l);
    Some((
        other.reference.east_m + r2 * bearing.sin(),
        other.reference.north_m + r2 * bearing.cos(),
        d2,
        l,
    ))
}

fn random_approach(rng: &mut Rng) -> Approach {
    approach(
        rng.range(-8000.0, 8000.0),
        rng.range(-8000.0, 8000.0),
        rng.range(0.0, 359.999),
        rng.range(2000.0, 30_000.0),
        rng.range(50.0, 4000.0),
    )
}

// REQ: OA-DSP-120
#[test]
fn sweep_of_20000_cases_matches_the_reference() {
    let mut rng = Rng(0x00C0_FFEE_0A7C_A001);
    let (mut inside, mut outside, mut skipped) = (0u32, 0u32, 0u32);
    for _ in 0..20_000 {
        let own = random_approach(&mut rng);
        let other = random_approach(&mut rng);
        let offset = if rng.next_u64() & 1 == 0 {
            0.0
        } else {
            rng.range(0.0, 6000.0)
        };
        let mode = if offset == 0.0 {
            Mode::Tie
        } else {
            Mode::Stagger { distance_m: offset }
        };
        // Half the positions are built inside the own region, half anywhere near.
        let p = if rng.next_u64() & 1 == 0 {
            let d = rng.range(0.0, own.max_distance_m);
            let l = rng.range(-own.half_width_m, own.half_width_m);
            let (s, c) = (
                own.course_deg.to_radians().sin(),
                own.course_deg.to_radians().cos(),
            );
            pt(
                own.reference.east_m - d * s + l * c,
                own.reference.north_m - d * c - l * s,
            )
        } else {
            pt(
                rng.range(-45_000.0, 45_000.0),
                rng.range(-45_000.0, 45_000.0),
            )
        };
        // Leave out positions within a micrometre-scale margin of a region edge.
        let de = p.east_m - own.reference.east_m;
        let dn = p.north_m - own.reference.north_m;
        let th = own.course_deg.to_radians();
        let d = -(de * th.sin() + dn * th.cos());
        let l = de * th.cos() - dn * th.sin();
        let edge = |x: f64, e: f64| (x - e).abs() < 1e-6;
        if edge(d, 0.0) || edge(d, own.max_distance_m) || edge(l.abs(), own.half_width_m) {
            skipped += 1;
            continue;
        }
        let got = ghost(p, &own, &other, mode).unwrap();
        match (got, reference(p, &own, &other, offset)) {
            (Outcome::NoGhost, None) => outside += 1,
            (Outcome::Ghost(g), Some((e, n, d2, l2))) => {
                inside += 1;
                assert!(
                    (g.position.east_m - e).abs() < 1e-6,
                    "east {} vs {}",
                    g.position.east_m,
                    e
                );
                assert!(
                    (g.position.north_m - n).abs() < 1e-6,
                    "north {} vs {}",
                    g.position.north_m,
                    n
                );
                assert!((g.distance_m - d2).abs() < 1e-6);
                assert!((g.lateral_m - l2).abs() < 1e-6);
            }
            (got, want) => panic!("disagree: {got:?} vs {want:?} for {p:?} {own:?}"),
        }
    }
    assert!(inside > 5000, "inside {inside}");
    assert!(outside > 5000, "outside {outside}");
    assert!(skipped < 20);
}
