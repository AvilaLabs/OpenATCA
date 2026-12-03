//! In-trail distance on final, on hand-worked cases, refusals and a seeded sweep against a
//! separately written reference.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_terminal_aids::in_trail::*;

/// A requirement matrix that is wrong everywhere it is not set: a pair that reads the wrong cell
/// is below its requirement.
fn decoys() -> Required {
    [[50_000.0; MAX_AIRCRAFT]; MAX_AIRCRAFT]
}

fn ac(key: u32, distance_m: f64, speed_mps: f64) -> Aircraft {
    Aircraft {
        key,
        distance_m,
        speed_mps,
    }
}

fn run(aircraft: &[Aircraft], required: &Required, horizon: f64) -> Vec<Row> {
    assess(aircraft, required, horizon).unwrap().rows().to_vec()
}

fn status_of_pair(gap: f64, required: f64, closure: f64, horizon: f64) -> Status {
    // Leader at 3000 m, follower gap further out; the follower's speed gives the closure.
    let aircraft = [ac(1, 3000.0, 70.0), ac(2, 3000.0 + gap, 70.0 + closure)];
    let mut req = decoys();
    req[0][1] = required;
    run(&aircraft, &req, horizon)[0].status
}

// REQ: OA-DSP-121
#[test]
fn leaders_gaps_and_states_by_distance_not_input_order() {
    let aircraft = [
        ac(7, 12_000.0, 70.0),
        ac(3, 6000.0, 60.0),
        ac(9, 20_000.0, 80.0),
    ];
    let mut req = decoys();
    req[1][0] = 5500.0;
    req[0][2] = 9000.0;
    let rows = run(&aircraft, &req, 50.0);
    assert_eq!(rows.len(), 2);
    // Nearest follower first: input 0 behind input 1.
    assert_eq!((rows[0].follower, rows[0].leader), (0, 1));
    assert_eq!(rows[0].gap_m, 6000.0);
    assert_eq!(rows[0].required_m, 5500.0);
    assert_eq!(rows[0].closure_mps, 10.0);
    // 500 m to give at 10 m/s is exactly 50 s: reaching the requirement is not below it.
    assert_eq!(rows[0].status, Status::Clear);
    assert_eq!((rows[1].follower, rows[1].leader), (2, 0));
    assert_eq!(rows[1].gap_m, 8000.0);
    assert_eq!(rows[1].required_m, 9000.0);
    assert_eq!(rows[1].closure_mps, 10.0);
    assert_eq!(rows[1].status, Status::BelowNow);
}

// REQ: OA-DSP-121
#[test]
fn the_horizon_decides_below_within() {
    let aircraft = [
        ac(7, 12_000.0, 70.0),
        ac(3, 6000.0, 60.0),
        ac(9, 20_000.0, 80.0),
    ];
    let mut req = decoys();
    req[1][0] = 5500.0;
    req[0][2] = 9000.0;
    assert_eq!(run(&aircraft, &req, 49.0)[0].status, Status::Clear);
    assert_eq!(run(&aircraft, &req, 51.0)[0].status, Status::BelowWithin);
    // The pair already below stays below at any horizon.
    assert_eq!(run(&aircraft, &req, 0.0)[1].status, Status::BelowNow);
}

// REQ: OA-DSP-121
#[test]
fn closure_sign_and_equality() {
    // Gap 3000 against 2900: 100 m to give.
    assert_eq!(status_of_pair(3000.0, 2900.0, -10.0, 3600.0), Status::Clear);
    assert_eq!(status_of_pair(3000.0, 2900.0, 0.0, 3600.0), Status::Clear);
    assert_eq!(status_of_pair(3000.0, 2900.0, 1.0, 100.0), Status::Clear);
    assert_eq!(
        status_of_pair(3000.0, 2900.0, 1.0, 101.0),
        Status::BelowWithin
    );
    assert_eq!(status_of_pair(3000.0, 2900.0, 1.0, 99.0), Status::Clear);
    // Exactly at the requirement is not below it; it is below as soon as it closes.
    assert_eq!(status_of_pair(3000.0, 3000.0, 0.0, 600.0), Status::Clear);
    assert_eq!(status_of_pair(3000.0, 3000.0, 1.0, 0.0), Status::Clear);
    assert_eq!(
        status_of_pair(3000.0, 3000.0, 1.0, 1.0),
        Status::BelowWithin
    );
    assert_eq!(status_of_pair(3000.0, 3000.0, -1.0, 600.0), Status::Clear);
    // Just under it, now, whatever the closure.
    assert_eq!(status_of_pair(3000.0, 3000.5, 0.0, 0.0), Status::BelowNow);
    assert_eq!(status_of_pair(3000.0, 3000.5, -20.0, 0.0), Status::BelowNow);
    assert_eq!(
        status_of_pair(3000.0, 3000.5, 20.0, 600.0),
        Status::BelowNow
    );
}

// REQ: OA-DSP-121
#[test]
fn closure_is_follower_speed_less_leader_speed() {
    let aircraft = [ac(1, 1000.0, 90.0), ac(2, 5000.0, 40.0)];
    let mut req = decoys();
    req[0][1] = 100.0;
    let rows = run(&aircraft, &req, 10.0);
    assert_eq!(rows[0].closure_mps, -50.0);
    assert_eq!(rows[0].gap_m, 4000.0);
}

// REQ: OA-DSP-121
#[test]
fn equal_distance_ties_resolve_by_key_whatever_the_input_order() {
    // Keys 2 and 4 at the same distance: 2 leads. Key 8 is behind both.
    let a = [
        ac(4, 5000.0, 70.0),
        ac(2, 5000.0, 70.0),
        ac(8, 9000.0, 70.0),
    ];
    let mut req = decoys();
    req[1][0] = 300.0; // leader input 1 (key 2), follower input 0 (key 4)
    req[0][2] = 4000.0; // leader input 0 (key 4), follower input 2 (key 8)
    let rows = run(&a, &req, 60.0);
    assert_eq!((rows[0].follower, rows[0].leader), (0, 1));
    assert_eq!(rows[0].gap_m, 0.0);
    assert_eq!(rows[0].status, Status::BelowNow);
    assert_eq!((rows[1].follower, rows[1].leader), (2, 0));
    assert_eq!(rows[1].gap_m, 4000.0);
    assert_eq!(rows[1].status, Status::Clear);
    // The same aircraft listed in the opposite order: key 8, key 2, key 4.
    let b = [
        ac(8, 9000.0, 70.0),
        ac(2, 5000.0, 70.0),
        ac(4, 5000.0, 70.0),
    ];
    let mut req = decoys();
    req[1][2] = 300.0; // leader key 2, follower key 4
    req[2][0] = 4000.0; // leader key 4, follower key 8
    let rows = run(&b, &req, 60.0);
    assert_eq!((rows[0].follower, rows[0].leader), (2, 1));
    assert_eq!(rows[0].status, Status::BelowNow);
    assert_eq!((rows[1].follower, rows[1].leader), (0, 2));
    assert_eq!(rows[1].status, Status::Clear);
}

// REQ: OA-DSP-121
#[test]
fn a_nearer_aircraft_leads_even_with_a_higher_key() {
    let a = [ac(1, 8000.0, 70.0), ac(99, 4000.0, 70.0)];
    let mut req = decoys();
    req[1][0] = 1000.0;
    let rows = run(&a, &req, 60.0);
    assert_eq!((rows[0].follower, rows[0].leader), (0, 1));
}

// REQ: OA-DSP-121
#[test]
fn none_or_one_aircraft_has_no_followers() {
    assert!(run(&[], &decoys(), 60.0).is_empty());
    assert!(run(&[ac(1, 100.0, 5.0)], &decoys(), 60.0).is_empty());
}

// REQ: OA-DSP-121
#[test]
fn full_capacity_is_accepted_and_one_more_is_refused() {
    let mut full = Vec::new();
    for i in 0..MAX_AIRCRAFT {
        full.push(ac(i as u32, 1000.0 * (i as f64 + 1.0), 70.0));
    }
    let mut req = decoys();
    for row in req.iter_mut() {
        for cell in row.iter_mut() {
            *cell = 500.0;
        }
    }
    let rows = run(&full, &req, 60.0);
    assert_eq!(rows.len(), MAX_AIRCRAFT - 1);
    for (k, row) in rows.iter().enumerate() {
        assert_eq!((row.follower, row.leader), (k + 1, k));
        assert_eq!(row.gap_m, 1000.0);
        assert_eq!(row.status, Status::Clear);
    }
    full.push(ac(100, 99_000.0, 70.0));
    assert_eq!(full.len(), MAX_AIRCRAFT + 1);
    assert_eq!(
        assess(&full, &req, 60.0).unwrap_err(),
        Refusal::OverCapacity
    );
    // Capacity is judged first.
    assert_eq!(
        assess(&full, &req, f64::NAN).unwrap_err(),
        Refusal::OverCapacity
    );
}

// REQ: OA-DSP-121
#[test]
fn every_refusal_is_named() {
    let ok = [ac(1, 1000.0, 70.0), ac(2, 4000.0, 70.0)];
    let mut req = decoys();
    req[0][1] = 500.0;
    let refuse = |a: &[Aircraft], r: &Required, h: f64| assess(a, r, h).unwrap_err();
    for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(refuse(&ok, &req, v), Refusal::HorizonNotFinite);
        assert_eq!(
            refuse(&[ac(1, v, 70.0)], &req, 60.0),
            Refusal::DistanceNotFinite
        );
        assert_eq!(
            refuse(&[ac(1, 1000.0, v)], &req, 60.0),
            Refusal::SpeedNotFinite
        );
        let mut r = req;
        r[0][1] = v;
        assert_eq!(refuse(&ok, &r, 60.0), Refusal::RequiredNotFinite);
    }
    assert_eq!(refuse(&ok, &req, -0.5), Refusal::HorizonOutOfRange);
    assert_eq!(refuse(&ok, &req, 3600.5), Refusal::HorizonOutOfRange);
    assert_eq!(
        refuse(&[ac(1, -0.5, 70.0)], &req, 60.0),
        Refusal::DistanceOutOfRange
    );
    assert_eq!(
        refuse(&[ac(1, 200_000.5, 70.0)], &req, 60.0),
        Refusal::DistanceOutOfRange
    );
    assert_eq!(
        refuse(&[ac(1, 1000.0, 500.5)], &req, 60.0),
        Refusal::SpeedOutOfRange
    );
    assert_eq!(
        refuse(&[ac(1, 1000.0, -500.5)], &req, 60.0),
        Refusal::SpeedOutOfRange
    );
    let mut r = req;
    r[0][1] = -0.5;
    assert_eq!(refuse(&ok, &r, 60.0), Refusal::RequiredOutOfRange);
    r[0][1] = 100_000.5;
    assert_eq!(refuse(&ok, &r, 60.0), Refusal::RequiredOutOfRange);
    let dup = [
        ac(5, 1000.0, 70.0),
        ac(6, 2000.0, 70.0),
        ac(5, 3000.0, 70.0),
    ];
    assert_eq!(refuse(&dup, &req, 60.0), Refusal::DuplicateKey);
}

// REQ: OA-DSP-121
#[test]
fn limits_are_inclusive_and_accepted() {
    let a = [ac(1, 0.0, 500.0), ac(2, 200_000.0, -500.0)];
    let mut req = decoys();
    req[0][1] = 100_000.0;
    assert!(assess(&a, &req, 3600.0).is_ok());
    req[0][1] = 0.0;
    assert!(assess(&a, &req, 0.0).is_ok());
}

// REQ: OA-DSP-121
#[test]
fn check_order_and_unused_pairs() {
    // A bad value outranks a duplicate key; the horizon is judged before any aircraft; within
    // an aircraft the distance is judged before the speed.
    let both = [ac(5, 1000.0, f64::NAN), ac(5, 2000.0, 70.0)];
    assert_eq!(
        assess(&both, &decoys(), 60.0).unwrap_err(),
        Refusal::SpeedNotFinite
    );
    let bad = [ac(5, f64::NAN, f64::NAN)];
    assert_eq!(
        assess(&bad, &decoys(), f64::NAN).unwrap_err(),
        Refusal::HorizonNotFinite
    );
    assert_eq!(
        assess(&bad, &decoys(), 60.0).unwrap_err(),
        Refusal::DistanceNotFinite
    );
    // Only the pairs in use are read: a bad cell for a pair that is not adjacent is ignored.
    let three = [
        ac(1, 1000.0, 70.0),
        ac(2, 2000.0, 70.0),
        ac(3, 3000.0, 70.0),
    ];
    let mut req = decoys();
    req[0][1] = 100.0;
    req[1][2] = 100.0;
    req[0][2] = f64::NAN;
    req[2][0] = f64::NAN;
    assert!(assess(&three, &req, 60.0).is_ok());
}

// REQ: OA-DSP-121
#[test]
fn counts_record_each_outcome_in_its_own_slot() {
    let ok = [ac(1, 1000.0, 70.0), ac(2, 4000.0, 70.0)];
    let mut req = decoys();
    req[0][1] = 500.0;
    let mut c = RefusalCounts::default();
    assert!(assess_counted(&ok, &req, 60.0, &mut c).is_some());
    assert!(assess_counted(&ok, &req, 60.0, &mut c).is_some());
    assert!(assess_counted(&ok, &req, f64::NAN, &mut c).is_none());
    let dup = [ac(5, 1000.0, 70.0), ac(5, 2000.0, 70.0)];
    assert!(assess_counted(&dup, &req, 60.0, &mut c).is_none());
    assert!(assess_counted(&dup, &req, 60.0, &mut c).is_none());
    let many: Vec<Aircraft> = (0..17).map(|i| ac(i, 1000.0, 70.0)).collect();
    assert!(assess_counted(&many, &req, 60.0, &mut c).is_none());
    assert_eq!(c.accepted, 2);
    assert_eq!(refusal_count(&c, Refusal::HorizonNotFinite), 1);
    assert_eq!(refusal_count(&c, Refusal::DuplicateKey), 2);
    assert_eq!(refusal_count(&c, Refusal::OverCapacity), 1);
    assert_eq!(c.refused.iter().sum::<u32>(), 4);
}

// REQ: OA-DSP-121
#[test]
fn refusal_slots_are_distinct_and_in_order_and_saturate() {
    for (i, r) in REFUSALS.iter().enumerate() {
        assert_eq!(refusal_index(*r), i);
    }
    let mut refused = [0u32; REFUSALS.len()];
    refused[refusal_index(Refusal::OverCapacity)] = u32::MAX;
    let mut c = RefusalCounts {
        accepted: u32::MAX,
        refused,
    };
    let many: Vec<Aircraft> = (0..17).map(|i| ac(i, 1000.0, 70.0)).collect();
    assert!(assess_counted(&many, &decoys(), 60.0, &mut c).is_none());
    assert!(assess_counted(&[], &decoys(), 60.0, &mut c).is_some());
    assert_eq!(c.accepted, u32::MAX);
    assert_eq!(refusal_count(&c, Refusal::OverCapacity), u32::MAX);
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
    /// An integer in `0..n`.
    fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

// REQ: OA-DSP-121
#[test]
fn sweep_of_20000_cases_matches_the_reference() {
    let mut rng = Rng(0x7A11_1A11_0A7C_A002);
    let (mut clear, mut now, mut within) = (0u32, 0u32, 0u32);
    for _ in 0..20_000 {
        let n = rng.below(MAX_AIRCRAFT as u64 + 1) as usize;
        let mut aircraft: Vec<Aircraft> = Vec::new();
        while aircraft.len() < n {
            let key = rng.below(40) as u32;
            if aircraft.iter().any(|a| a.key == key) {
                continue;
            }
            // Distances in 250 m steps, so ties and exact requirements are common.
            let distance_m = 250.0 * rng.below(81) as f64;
            let speed_mps = rng.below(201) as f64 - 80.0;
            aircraft.push(ac(key, distance_m, speed_mps));
        }
        let mut req = decoys();
        for row in req.iter_mut() {
            for cell in row.iter_mut() {
                *cell = if rng.below(2) == 0 {
                    250.0 * rng.below(49) as f64
                } else {
                    rng.below(12_001) as f64
                };
            }
        }
        let horizon = rng.below(121) as f64;
        let rows = run(&aircraft, &req, horizon);

        // The reference sorts, then walks neighbours, and decides by time instead of distance.
        let mut order: Vec<(f64, u32, usize)> = aircraft
            .iter()
            .enumerate()
            .map(|(i, a)| (a.distance_m, a.key, i))
            .collect();
        order.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap().then(x.1.cmp(&y.1)));
        assert_eq!(rows.len(), n.saturating_sub(1));
        for (row, w) in rows.iter().zip(order.windows(2)) {
            let (leader, follower) = (w[0].2, w[1].2);
            let (l, f) = (&aircraft[leader], &aircraft[follower]);
            let gap = f.distance_m - l.distance_m;
            let required = req[leader][follower];
            let closure = f.speed_mps - l.speed_mps;
            let want = if gap < required {
                Status::BelowNow
            } else if closure > 0.0 && (gap - required) / closure < horizon {
                Status::BelowWithin
            } else {
                Status::Clear
            };
            assert_eq!((row.follower, row.leader), (follower, leader));
            assert_eq!(row.gap_m, gap);
            assert_eq!(row.required_m, required);
            assert_eq!(row.closure_mps, closure);
            assert_eq!(
                row.status, want,
                "gap {gap} req {required} closure {closure} h {horizon}"
            );
            match want {
                Status::Clear => clear += 1,
                Status::BelowNow => now += 1,
                Status::BelowWithin => within += 1,
            }
        }
    }
    assert!(clear > 5000, "clear {clear}");
    assert!(now > 5000, "now {now}");
    assert!(within > 1000, "within {within}");
}
