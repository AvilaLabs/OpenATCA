//! Paths in primary returns (OA-TRK-492). Synthetic plots only, one radar at the origin.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

const PER: i64 = 10_000_000_000;

fn layer() -> PrimaryPaths {
    PrimaryPaths::new(&[PER], 64, 64)
}

/// The plot of a place `x` m east and `y` m north of the radar, at `t_s`.
fn plot(t_s: f64, x: f64, y: f64) -> PrimaryPlot {
    PrimaryPlot {
        t_ns: (t_s * 1e9) as i64,
        range_m: oa_math::hypot(x, y),
        az_deg: oa_math::atan2(x, y).to_degrees().rem_euclid(360.0),
    }
}

/// A straight flight from `at` at `vel` m/s, seen on the turns given, counted from `t0_s`.
fn flight(at: (f64, f64), vel: (f64, f64), t0_s: f64, turns: &[u32]) -> Vec<PrimaryPlot> {
    turns
        .iter()
        .map(|&k| {
            let t = f64::from(k) * 10.0;
            plot(t0_s + t, at.0 + vel.0 * t, at.1 + vel.1 * t)
        })
        .collect()
}

const EIGHT: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7];

/// Offers the flights together, plots of the same time in one call, in the order given; the
/// outcomes of each flight's plots.
fn run(p: &mut PrimaryPaths, flights: &[Vec<PrimaryPlot>]) -> Vec<Vec<Outcome>> {
    let mut all: Vec<(i64, usize, PrimaryPlot)> = flights
        .iter()
        .enumerate()
        .flat_map(|(f, l)| l.iter().map(move |p| (p.t_ns, f, *p)))
        .collect();
    all.sort_by_key(|a| (a.0, a.1));
    let mut out = vec![Vec::new(); flights.len()];
    for same in all.chunk_by(|a, b| a.0 == b.0) {
        let plots: Vec<PrimaryPlot> = same.iter().map(|a| a.2).collect();
        for (a, o) in same.iter().zip(p.offer(0, &plots)) {
            out[a.1].push(*o);
        }
    }
    out
}

/// The plot of each flight, counted from 0, that began a target.
fn begun_at(out: &[Outcome]) -> Option<usize> {
    out.iter().position(|o| o.begun.is_some())
}

fn one_path(out: &[Outcome]) -> bool {
    out.iter().all(|o| o.path == out[0].path && o.path != 0)
}

// REQ: OA-TRK-492
#[test]
fn a_straight_flight_begins_at_its_eighth_plot_and_not_before() {
    let mut p = layer();
    let out = run(
        &mut p,
        &[flight((20_000.0, 30_000.0), (100.0, 0.0), 0.0, &EIGHT)],
    );
    assert!(one_path(&out[0]));
    assert_eq!(begun_at(&out[0]), Some(7));
    let (vx, vy) = out[0][7].begun.unwrap();
    assert!((vx - 100.0).abs() < 0.1 && vy.abs() < 0.1, "{vx} {vy}");
    assert_eq!(p.counts().begun, 1);
}

// REQ: OA-TRK-492
#[test]
fn eight_plots_over_eleven_turns_begin_nothing() {
    for (turns, begins) in [
        ([0, 1, 2, 3, 4, 5, 7, 9], Some(7)),
        ([0, 1, 2, 3, 4, 6, 8, 10], None),
    ] {
        let mut p = layer();
        let out = run(
            &mut p,
            &[flight((20_000.0, 30_000.0), (100.0, 0.0), 0.0, &turns)],
        );
        assert!(one_path(&out[0]));
        assert_eq!(begun_at(&out[0]), begins);
    }
}

// REQ: OA-TRK-492
#[test]
fn a_path_under_the_least_speed_begins_nothing() {
    for (speed, begins) in [(20.0, None), (30.0, Some(7))] {
        let mut p = layer();
        let out = run(
            &mut p,
            &[flight((20_000.0, 30_000.0), (speed, 0.0), 0.0, &EIGHT)],
        );
        assert!(one_path(&out[0]));
        assert_eq!(begun_at(&out[0]), begins);
    }
}

// REQ: OA-TRK-492
#[test]
fn plots_to_either_side_of_a_line_in_turn_begin_nothing() {
    // Far out on a course away from the radar, where 1 km across is inside the gate.
    for (side, begins) in [(0.0, Some(7)), (1000.0, None)] {
        let mut p = layer();
        let plots: Vec<PrimaryPlot> = EIGHT
            .iter()
            .map(|&k| {
                let x = if k % 2 == 0 { side } else { -side };
                let t = f64::from(k) * 10.0;
                plot(t, x, 200_000.0 + 100.0 * t)
            })
            .collect();
        let out = run(&mut p, &[plots]);
        assert!(one_path(&out[0]), "{:?}", out[0]);
        assert_eq!(begun_at(&out[0]), begins);
    }
}

/// `n` flights east at 35 m/s, 5 km apart, each of the turns given.
fn eastward(n: u32, turns: &[u32]) -> Vec<Vec<PrimaryPlot>> {
    (0..n)
        .map(|i| {
            let at = (20_000.0, 30_000.0 + 5000.0 * f64::from(i));
            flight(at, (35.0, 0.0), 0.0, turns)
        })
        .collect()
}

// REQ: OA-TRK-492
#[test]
fn a_path_that_goes_with_the_drift_is_held_counted_and_readable() {
    let mut p = layer();
    run(&mut p, &eastward(10, &EIGHT));
    let before = *p.counts();
    let east = flight((-40_000.0, 10_000.0), (35.0, 0.0), 200.0, &EIGHT);
    let out = run(&mut p, std::slice::from_ref(&east));
    assert_eq!(begun_at(&out[0]), None);
    assert_eq!(p.counts().held_drift, before.held_drift + 1);
    assert_eq!(p.counts().begun, before.begun);
    let held = p.paths(0).find(|v| v.id == out[0][0].path).unwrap();
    assert_eq!((held.state, held.count), (PathState::HeldDrift, 8));
    let newest: Vec<_> = held.plots().collect();
    assert_eq!(newest.len(), 8);
    for ((t, x, y), k) in newest.iter().zip(0..8) {
        assert_eq!(*t, (200 + 10 * k) * 1_000_000_000);
        assert!((x - (-40_000.0 + 350.0 * k as f64)).abs() < 0.1);
        assert!((y - 10_000.0).abs() < 0.1);
    }
    // The same speed across the drift is a target.
    let north = flight((-40_000.0, -20_000.0), (0.0, 35.0), 300.0, &EIGHT);
    let out = run(&mut p, &[north]);
    assert_eq!(begun_at(&out[0]), Some(7));
    assert_eq!(p.counts().begun, before.begun + 1);
}

// The judged path's own sample is one of the paths that make a drift.
// REQ: OA-TRK-492
#[test]
fn seven_paths_make_no_drift_and_eight_do() {
    for (others, begins) in [(6, Some(7)), (7, None)] {
        let mut p = layer();
        let mut flights = eastward(others, &EIGHT[..6]);
        flights.push(flight((-40_000.0, 10_000.0), (35.0, 0.0), 0.0, &EIGHT));
        let out = run(&mut p, &flights);
        assert_eq!(begun_at(out.last().unwrap()), begins, "{others}");
    }
}

// REQ: OA-TRK-492
#[test]
fn paths_that_ended_over_ten_minutes_ago_make_no_drift() {
    for (after_s, begins) in [(300.0, None), (700.0, Some(7))] {
        let mut p = layer();
        run(&mut p, &eastward(10, &EIGHT));
        let late = flight((-40_000.0, 10_000.0), (35.0, 0.0), after_s, &EIGHT);
        let out = run(&mut p, &[late]);
        assert_eq!(begun_at(&out[0]), begins, "{after_s}");
    }
}

// REQ: OA-TRK-492
#[test]
fn a_flight_across_north_is_one_path() {
    let mut p = layer();
    let plots = flight((-3500.0, 500_000.0), (100.0, 0.0), 0.0, &EIGHT);
    assert!(plots[0].az_deg > 359.0 && plots[7].az_deg < 1.0);
    let out = run(&mut p, &[plots]);
    assert!(one_path(&out[0]));
    assert_eq!(begun_at(&out[0]), Some(7));
}

// REQ: OA-TRK-492
#[test]
fn two_crossing_flights_keep_their_own_plots() {
    let mut p = layer();
    let a = flight((10_000.0, 50_000.0), (100.0, 0.0), 0.0, &EIGHT);
    let mut b = flight((14_000.0, 46_150.0), (0.0, 100.0), 0.0, &EIGHT);
    // As they cross, b's plot is 20 m from a's: cheaper for a's path than for b's own.
    b[4] = plot(40.0, 14_000.0, 50_020.0);
    // b's plot comes first in each call.
    let out = run(&mut p, &[b, a]);
    assert!(one_path(&out[0]), "{:?}", out[0]);
    assert!(one_path(&out[1]), "{:?}", out[1]);
    assert_ne!(out[0][0].path, out[1][0].path);
}

// REQ: OA-TRK-492
#[test]
fn a_plot_near_more_paths_than_it_is_judged_against_joins_the_cheapest() {
    let mut p = layer();
    // Twelve lone plots on a line 100 m apart, then one off its first end: the paths met after
    // the plot has its fill are all further, and none of them may take a place.
    let lone: Vec<PrimaryPlot> = (0..12)
        .map(|i| plot(0.0, 20_000.0 + 100.0 * f64::from(i), 30_000.0))
        .collect();
    let first: Vec<u64> = p.offer(0, &lone).iter().map(|o| o.path).collect();
    let late = [plot(10.0, 18_000.0, 30_000.0)];
    assert_eq!(p.offer(0, &late)[0].path, first[0]);
    assert_eq!(p.counts().joined, 1);
}

// REQ: OA-TRK-492
#[test]
fn a_full_pool_sheds_the_shortest_path_and_the_counts_add_up() {
    let mut p = PrimaryPaths::new(&[PER], 3, 4);
    let long = run(
        &mut p,
        &[flight((20_000.0, 30_000.0), (100.0, 0.0), 0.0, &EIGHT[..3])],
    );
    // Five plots far from one another in one call: four are taken, each a path of its own.
    let lone: Vec<PrimaryPlot> = (0..5)
        .map(|i| plot(21.0, -30_000.0 * f64::from(i + 1), 0.0))
        .collect();
    assert_eq!(p.offer(0, &lone).len(), 4);
    let c = *p.counts();
    assert_eq!((c.offered, c.joined, c.started, c.shed_plots), (8, 2, 5, 1));
    let live: Vec<PathView> = p.paths(0).collect();
    assert_eq!(live.len(), 3);
    assert_eq!(c.started, live.len() as u64 + c.ended + c.shed_paths);
    assert_eq!(c.offered, c.joined + c.started + c.shed_plots);
    assert!(live.iter().any(|v| v.id == long[0][0].path && v.count == 3));

    let mut none = PrimaryPaths::new(&[PER], 0, 4);
    assert_eq!(none.offer(0, &lone)[0].path, 0);
    assert_eq!(none.counts().shed_plots, 5);
}

// REQ: OA-TRK-492
#[test]
fn the_same_plots_twice_begin_the_same_targets_bit_for_bit() {
    // Twelve flights among scattered returns.
    let mut seed = 1u64;
    let mut next = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as f64 / f64::from(1u32 << 31)
    };
    let mut flights: Vec<Vec<PrimaryPlot>> = (0..12)
        .map(|i| {
            let a = f64::from(i);
            let vel = (120.0 * oa_math::cos(a), 120.0 * oa_math::sin(a));
            let turns: Vec<u32> = (0..30).collect();
            flight((3000.0 * a, 40_000.0), vel, 0.0, &turns)
        })
        .collect();
    let scattered = (0..600)
        .map(|i| {
            let t = f64::from(i / 20) * 10.0;
            plot(t, 40_000.0 * next(), 20_000.0 + 40_000.0 * next())
        })
        .collect();
    flights.push(scattered);
    let go = || {
        let mut p = PrimaryPaths::new(&[PER], 40, 64);
        let out = run(&mut p, &flights);
        let begun: Vec<(usize, usize, u64, u64, u64)> = out
            .iter()
            .enumerate()
            .flat_map(|(f, l)| {
                l.iter().enumerate().filter_map(move |(i, o)| {
                    let (x, y) = o.begun?;
                    Some((f, i, o.path, x.to_bits(), y.to_bits()))
                })
            })
            .collect();
        (begun, *p.counts())
    };
    let (first, counts) = go();
    assert!(!first.is_empty() && counts.shed_paths > 0, "{counts:?}");
    assert_eq!(go(), (first, counts));
}
