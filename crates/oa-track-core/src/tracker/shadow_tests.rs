//! The shadow scan's reach bound ([`filter_out_of_reach`], [`h_reach_m`]): it may pass a track
//! over only when the full prediction would put it out of the radius, and the bounded scan finds
//! the same first track as the full one.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::filter::filter_init;
use crate::hfilter::{dwell_decay, h_predict, h_reach_m, HModel};
use crate::linalg::{M5, V5};
use crate::types::{output_clear, output_new, DEFAULT_CONFIG, M_HAS_VEL};
use oa_geo::aeqd::{frame_new, unproject};

/// A small seeded generator (xorshift64*), so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next()
    }
    /// Log-uniform in `[lo, hi]`.
    fn scale(&mut self, lo: f64, hi: f64) -> f64 {
        (lo.ln() + (hi.ln() - lo.ln()) * self.next()).exp()
    }
}

/// A random positive-semidefinite 5x5: `A A^T`, `A` with the given scales per row, and now and
/// then a rank-deficient one (a zeroed column).
fn random_cov(rng: &mut Rng, scales: [f64; 5]) -> M5 {
    let mut a = [[0.0; 5]; 5];
    for (i, row) in a.iter_mut().enumerate() {
        for v in row.iter_mut() {
            *v = rng.range(-1.0, 1.0) * scales[i];
        }
    }
    if rng.next() < 0.15 {
        let zero = (rng.next() * 5.0) as usize % 5;
        for row in a.iter_mut() {
            row[zero] = 0.0;
        }
    }
    let mut p = [[0.0; 5]; 5];
    for i in 0..5 {
        for j in 0..5 {
            p[i][j] = (0..5).map(|k| a[i][k] * a[j][k]).sum();
        }
    }
    // Exactly symmetric, as the filters keep them.
    for i in 0..5 {
        for j in 0..i {
            p[j][i] = p[i][j];
        }
    }
    p
}

/// A filter with a random state: any position inside 60 km of its frame's origin, any velocity,
/// a turn rate past the clamp, covariances from tight to far larger than the radius.
fn random_filter(rng: &mut Rng) -> Filter {
    let lat_e7 = (rng.range(-70.0, 70.0) * 1.0e7) as i32;
    let lon_e7 = (rng.range(-179.0, 179.0) * 1.0e7) as i32;
    let seed = Measurement {
        toa_ns: 1_000 * NS_PER_S,
        pos_cov_m2: [100.0, 0.0, 100.0],
        lat_e7,
        lon_e7,
        addr: 0x1,
        sensor: 1,
        ..blank_measurement()
    };
    let mut f = filter_init(&seed, 0);
    let big = rng.next() < 0.3;
    let (ps, vs) = if big {
        (rng.scale(10.0, 5.0e4), rng.scale(1.0, 600.0))
    } else {
        (rng.scale(1.0, 300.0), rng.scale(0.5, 30.0))
    };
    let mut models = [f.h.m[0], f.h.m[1]];
    for model in &mut models {
        let omega_scale = rng.scale(1.0e-3, 1.0);
        let speed = rng.range(0.0, 350.0);
        let heading = rng.range(0.0, core::f64::consts::TAU);
        let x: V5 = [
            rng.range(-60_000.0, 60_000.0),
            rng.range(-60_000.0, 60_000.0),
            speed * heading.sin(),
            speed * heading.cos(),
            rng.range(-0.8, 0.8),
        ];
        *model = HModel {
            x,
            p: random_cov(rng, [ps, ps, vs, vs, omega_scale]),
        };
    }
    // Models of one filter sit near one another in practice; most draws pull the second to the
    // first plus a moderate difference, the rest stay independent.
    if rng.next() < 0.7 {
        for k in 0..4 {
            models[1].x[k] =
                models[0].x[k] + rng.range(-1.0, 1.0) * if k < 2 { 500.0 } else { 20.0 };
        }
    }
    let mu0 = match (rng.next() * 6.0) as u32 {
        0 => 0.0,
        1 => 1.0,
        _ => rng.next(),
    };
    f.h = HFilter {
        m: models,
        mu: [mu0, 1.0 - mu0],
    };
    f.t_ns = seed.toa_ns;
    f
}

/// A report `dt_s` after the filter's time at plane position `(x, y)` in the filter's frame.
fn report_at(f: &Filter, dt_s: f64, x: f64, y: f64) -> Measurement {
    let frame = frame_new(f64::from(f.lat_e7) * 1.0e-7, f64::from(f.lon_e7) * 1.0e-7);
    let (lat, lon) = unproject(&frame, x, y).unwrap_or((0.0, 0.0));
    Measurement {
        toa_ns: f.t_ns + (dt_s * NS_PER_S as f64) as i64,
        pos_cov_m2: [100.0, 0.0, 100.0],
        lat_e7: (lat * 1.0e7).round() as i32,
        lon_e7: (lon * 1.0e7).round() as i32,
        addr: 0x2,
        sensor: 1,
        ..blank_measurement()
    }
}

const COAST_S: f64 = 60.0;

/// The predicted mean position, as the miss distance measures it.
fn predicted_mean(f: &Filter, m: &Measurement) -> Option<(f64, f64)> {
    let dt = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
    let pred = h_predict(&f.h, dt, dwell_decay(dt), f.h_mode)?;
    let mean = |i: usize| {
        pred.m
            .iter()
            .zip(pred.mu.iter())
            .map(|(m, w)| w * m.x[i])
            .sum::<f64>()
    };
    Some((mean(0), mean(1)))
}

// REQ: OA-TRK-434
#[test]
fn a_track_the_reach_bound_passes_over_is_never_one_the_full_prediction_would_find() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut skipped, mut kept_in, mut kept_out) = (0u32, 0u32, 0u32);
    for n in 0..60_000 {
        let f = random_filter(&mut rng);
        // Reports from before the filter's time (clamped to none) to the coast limit, near and far.
        let dt = if n % 11 == 0 {
            rng.range(-5.0, 0.0)
        } else if n % 5 == 0 {
            rng.range(0.0, 1.0)
        } else {
            rng.range(0.0, COAST_S)
        };
        let reach_guess = 300.0 * dt.max(0.0) + 3_000.0;
        let near = rng.next() < 0.6;
        let spread = if near { reach_guess } else { 1.0e6 };
        let m = report_at(
            &f,
            dt,
            f.h.m[0].x[0] + rng.range(-spread, spread),
            f.h.m[0].x[1] + rng.range(-spread, spread),
        );
        let miss = filter_miss_m(&f, &m);
        if filter_out_of_reach(&f, &m, SHADOW_RADIUS_M, COAST_S) {
            skipped += 1;
            assert!(
                miss.is_nan() || miss > SHADOW_RADIUS_M,
                "draw {n} skipped but the miss is {miss}"
            );
        } else if miss <= SHADOW_RADIUS_M {
            kept_in += 1;
        } else {
            kept_out += 1;
        }
    }
    // The test has teeth in both directions.
    assert!(skipped > 5_000, "skipped {skipped}");
    assert!(kept_in > 100, "kept inside {kept_in}");
    assert!(kept_out > 100, "kept outside {kept_out}");
}

// REQ: OA-TRK-434
#[test]
fn a_report_inside_the_radius_of_the_predicted_position_is_never_skipped_however_far_it_is() {
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    let mut far_tests = 0u32;
    for n in 0..20_000 {
        let f = random_filter(&mut rng);
        let dt = rng.range(0.0, COAST_S);
        let probe = report_at(&f, dt, 0.0, 0.0);
        let Some((mx, my)) = predicted_mean(&f, &probe) else {
            continue;
        };
        // Put the report a fraction of the radius from the predicted position, in any direction.
        let heading = rng.range(0.0, core::f64::consts::TAU);
        let inside = rng.range(0.0, 0.97) * SHADOW_RADIUS_M;
        let m = report_at(
            &f,
            dt,
            mx + inside * heading.sin(),
            my + inside * heading.cos(),
        );
        let miss = filter_miss_m(&f, &m);
        if miss <= SHADOW_RADIUS_M {
            far_tests += u32::from(
                oa_math::hypot(mx - f.h.m[0].x[0], my - f.h.m[0].x[1]) > 5.0 * SHADOW_RADIUS_M,
            );
            assert!(
                !filter_out_of_reach(&f, &m, SHADOW_RADIUS_M, COAST_S),
                "draw {n}: a report {miss} m from the prediction was skipped"
            );
        }
    }
    // Many of the predictions are far from the model position, so the bound is exercised where
    // it matters.
    assert!(far_tests > 1_000, "{far_tests}");
}

// REQ: OA-TRK-434
#[test]
fn the_reach_bound_falls_through_where_it_cannot_bound() {
    let mut rng = Rng(7);
    let f = random_filter(&mut rng);
    let m = report_at(&f, 5.0, 1.0e6, 1.0e6);
    assert!(filter_out_of_reach(&f, &m, SHADOW_RADIUS_M, COAST_S));
    // Past the coast limit, and for a negative or absent time step, not bounded here.
    let late = report_at(&f, COAST_S + 1.0, 1.0e6, 1.0e6);
    assert!(!filter_out_of_reach(&f, &late, SHADOW_RADIUS_M, COAST_S));
    // A single-model comparison filter is not bounded.
    let mut single = f;
    single.h_mode = 1;
    assert!(!filter_out_of_reach(&single, &m, SHADOW_RADIUS_M, COAST_S));
    // Not finite, or a negative variance on a position or velocity diagonal.
    let mut nan = f;
    nan.h.m[1].x[2] = f64::NAN;
    assert!(!filter_out_of_reach(&nan, &m, SHADOW_RADIUS_M, COAST_S));
    for k in 0..4 {
        let mut neg = f;
        neg.h.m[0].p[k][k] = -1.0e30;
        neg.h.m[1].p[k][k] = -1.0e30;
        assert!(!filter_out_of_reach(&neg, &m, SHADOW_RADIUS_M, COAST_S));
        let mut inf = f;
        inf.h.m[0].p[k][k] = f64::INFINITY;
        inf.h.m[1].p[k][k] = f64::INFINITY;
        assert!(!filter_out_of_reach(&inf, &m, SHADOW_RADIUS_M, COAST_S));
    }
}

/// The truth of aircraft `i` at `t` seconds: east and north of its start, metres, with a
/// manoeuvre of its own kind (straight, turning, or speeding up).
fn truth(i: usize, t: f64, speed: f64, heading: f64) -> (f64, f64, f64, f64) {
    match i % 3 {
        0 => (
            speed * heading.sin() * t,
            speed * heading.cos() * t,
            speed * heading.sin(),
            speed * heading.cos(),
        ),
        1 => {
            // A steady turn at 2 degrees a second.
            let w = 0.035;
            let h = heading + w * t;
            (
                speed / w * ((heading).cos() - h.cos()),
                speed / w * (h.sin() - heading.sin()),
                speed * h.sin(),
                speed * h.cos(),
            )
        }
        _ => {
            // Speeding up at 3 m/s^2.
            let v = speed + 3.0 * t;
            (
                (speed * t + 1.5 * t * t) * heading.sin(),
                (speed * t + 1.5 * t * t) * heading.cos(),
                v * heading.sin(),
                v * heading.cos(),
            )
        }
    }
}

fn scene_report(
    toa_s: f64,
    start: (f64, f64),
    pos: (f64, f64),
    vel: (f64, f64),
    addr: u32,
) -> Measurement {
    let lat = start.0 + pos.1 / 111_320.0;
    let lon = start.1 + pos.0 / (111_320.0 * (start.0.to_radians()).cos());
    Measurement {
        toa_ns: (toa_s * NS_PER_S as f64) as i64 + 1_000 * NS_PER_S,
        pos_cov_m2: [400.0, 0.0, 400.0],
        vel_cov_m2s2: [9.0, 0.0, 9.0],
        vel_east_mps: vel.0 as f32,
        vel_north_mps: vel.1 as f32,
        lat_e7: (lat * 1.0e7) as i32,
        lon_e7: (lon * 1.0e7) as i32,
        addr,
        sensor: 1,
        flags: M_HAS_VEL,
        ..blank_measurement()
    }
}

// REQ: OA-TRK-434
#[test]
fn the_bounded_scan_finds_the_same_first_track_as_the_full_one_over_a_busy_scene() {
    let mut rng = Rng(0x1234_5678_9ABC_DEF1);
    let cfg = TrackerConfig {
        max_tracks: 3_000,
        out_capacity: 1 << 14,
        ..DEFAULT_CONFIG
    };
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut events: Vec<Measurement> = Vec::new();
    let aircraft = 1_600usize;
    let mut tracks = Vec::new();
    for i in 0..aircraft {
        let start = (rng.range(30.0, 33.0), rng.range(-100.0, -97.0));
        let speed = rng.range(80.0, 250.0);
        let heading = rng.range(0.0, core::f64::consts::TAU);
        tracks.push((start, speed, heading));
        for k in 0..30 {
            let ts = k as f64;
            let (x, y, vx, vy) = truth(i, ts, speed, heading);
            events.push(scene_report(
                ts,
                start,
                (x, y),
                (vx, vy),
                0x10_0000 + i as u32,
            ));
        }
    }
    // A second address on top of a tracked aircraft (some within the radius of it, some not), its
    // second report past the plain window: the shadow scan runs for each, and some find a shadow.
    // Others are alone in empty airspace.
    for j in 0..500usize {
        let addr = 0x30_0000 + j as u32;
        let (start, pos0, pos1, v) = if j % 2 == 0 {
            let i = (rng.next() * aircraft as f64) as usize % aircraft;
            let (start, speed, heading) = tracks[i];
            let off = rng.range(0.0, 2_500.0);
            let ang = rng.range(0.0, core::f64::consts::TAU);
            let (x0, y0, vx, vy) = truth(i, 12.0, speed, heading);
            let (x1, y1, _, _) = truth(i, 20.0, speed, heading);
            (
                start,
                (x0 + off * ang.sin(), y0 + off * ang.cos()),
                (x1 + off * ang.sin(), y1 + off * ang.cos()),
                (vx, vy),
            )
        } else {
            let start = (rng.range(30.0, 33.0), rng.range(-100.0, -97.0));
            (start, (0.0, 0.0), (800.0, 300.0), (80.0, 30.0))
        };
        events.push(scene_report(12.0, start, pos0, v, addr));
        events.push(scene_report(20.0, start, pos1, v, addr));
    }
    events.sort_by_key(|m| m.toa_ns);
    for (n, m) in events.iter().enumerate() {
        tracker_update(&mut t, m, &mut out);
        if n % 2_000 == 0 {
            output_clear(&mut out);
        }
    }
    let (skipped, full) = tracker_shadow_scan_counts(&t);
    let stats = tracker_stats(&t);
    assert!(
        stats.init_window_extended > 100,
        "{}",
        stats.init_window_extended
    );
    // Some pairs were refused as shadows, and many candidates were passed over by the bound.
    assert!(
        stats.init_window_expired > 20,
        "{}",
        stats.init_window_expired
    );
    assert!(skipped > 10 * full, "skipped {skipped} full {full}");
    assert!(full > 0);
    // `shadows_confirmed_track` asserted the same first track on every call (a test build).
}

// REQ: OA-TRK-434
#[test]
fn a_mismatch_between_the_scans_is_counted() {
    // The check runs the full scan beside the bounded one and counts a difference; none is
    // expected, so the counter reads zero after a scan.
    let mut t = tracker_new(&TrackerConfig {
        max_tracks: 8,
        out_capacity: 64,
        ..DEFAULT_CONFIG
    })
    .unwrap();
    let m = scene_report(0.0, (31.0, -98.0), (0.0, 0.0), (100.0, 0.0), 0x42);
    assert!(track_begin(&mut t, 0, &m));
    let scan = shadow_scan(&t, 0, &m, true);
    assert_eq!((scan.first, scan.skipped, scan.full), (None, 0, 0));
    // A test build checks every call: one scan compared, no difference.
    assert!(!shadows_confirmed_track(&mut t, 0, &m));
    assert_eq!(tracker_shadow_check_counts(&t), (1, 0));
}

// REQ: OA-TRK-434
#[test]
fn the_reach_bound_itself_covers_the_predicted_mean_without_its_margin() {
    let mut rng = Rng(0xA5A5_5A5A_1357_9BDF);
    let mut tight = 0u32;
    for n in 0..40_000 {
        let f = random_filter(&mut rng);
        let dt = rng.range(0.0, COAST_S);
        let probe = report_at(&f, dt, 0.0, 0.0);
        let Some((mx, my)) = predicted_mean(&f, &probe) else {
            continue;
        };
        let Some(reach) = crate::hfilter::h_reach_m(&f.h, dt, dwell_decay(dt)) else {
            continue;
        };
        let moved = oa_math::hypot(mx - f.h.m[0].x[0], my - f.h.m[0].x[1]);
        assert!(
            moved <= reach,
            "draw {n}: moved {moved} over the bound {reach}"
        );
        tight += u32::from(moved > 0.2 * reach);
    }
    // The bound is not vacuous: in a good share of draws the mean moves a fifth of it or more.
    assert!(tight > 2_000, "{tight}");
}

/// A model at `x` with the given diagonal, and nothing else in its covariance.
fn model_at(x: V5, diag: [f64; 4]) -> HModel {
    let mut p: M5 = [[0.0; 5]; 5];
    for (k, d) in diag.iter().enumerate() {
        p[k][k] = *d;
    }
    HModel { x, p }
}

fn two(m0: HModel, m1: HModel, mu: [f64; 2]) -> HFilter {
    HFilter { m: [m0, m1], mu }
}

fn near(got: Option<f64>, want: f64) {
    let got = got.expect("a bound");
    assert!(
        (got - want).abs() <= 1.0e-12 * want.abs().max(1.0),
        "got {got} want {want}"
    );
}

// REQ: OA-TRK-434
#[test]
fn the_reach_bound_has_the_value_its_derivation_gives_on_hand_computed_filters() {
    let r = 5.0f64.sqrt();
    // `u = 1` is no change of model (the transition is the identity), `u = 0` swaps them.
    // Straight only: the reference position is the first model's, so 10 m/s * ... = 20 m in 2 s.
    let straight = two(
        model_at([3.0, 4.0, 6.0, 8.0, 0.0], [0.0; 4]),
        model_at([0.0; 5], [0.0; 4]),
        [1.0, 0.0],
    );
    near(h_reach_m(&straight, 2.0, 1.0), 20.0);
    // No time: the bound is the offset alone.
    near(h_reach_m(&straight, 0.0, 1.0), 0.0);
    // Turn only: offset 5 + 2 * 10 m/s, and the cubature points' spread
    // sqrt(5) * (sqrt(4 + 5) + 2 * sqrt(9 + 16)).
    let turn = two(
        model_at([0.0; 5], [0.0; 4]),
        model_at([3.0, 4.0, 6.0, 8.0, 0.0], [4.0, 5.0, 9.0, 16.0]),
        [0.0, 1.0],
    );
    near(h_reach_m(&turn, 2.0, 1.0), 25.0 + 13.0 * r);
    // Both, weighted: p0 = (6, 8); the straight model is 3 s * 5 m/s = 15 m on; the turn model
    // is 5 m off, goes 3 s * 10 m/s, and spreads sqrt(5) * (sqrt(25) + 3 * sqrt(1)).
    let m0 = model_at([6.0, 8.0, 3.0, 4.0, 0.0], [9.0, 16.0, 4.0, 0.0]);
    let m1 = model_at([9.0, 12.0, 6.0, 8.0, 0.0], [16.0, 9.0, 1.0, 0.0]);
    let mixed = two(m0, m1, [0.25, 0.75]);
    near(
        h_reach_m(&mixed, 3.0, 1.0),
        0.25 * 15.0 + 0.75 * (35.0 + 8.0 * r),
    );
    // Probabilities that do not sum to one add `|sum - 1| |p0|` (p0 is 10 m from the origin).
    let short = two(m0, m1, [0.5, 0.25]);
    near(
        h_reach_m(&short, 3.0, 1.0),
        0.5 * 15.0 + 0.25 * (35.0 + 8.0 * r) + 0.25 * 10.0,
    );
    let long = two(m0, m1, [0.5, 0.75]);
    near(
        h_reach_m(&long, 3.0, 1.0),
        0.5 * 15.0 + 0.75 * (35.0 + 8.0 * r) + 0.25 * 10.0,
    );
    // `u = 0` swaps the models: the first is now the second's state (offset 5, 10 m/s) with no
    // spread, and the second is the first's (15 m on, and the spread of its covariance).
    near(
        h_reach_m(&mixed, 3.0, 0.0),
        0.75 * 35.0 + 0.25 * (15.0 + r * (5.0 + 3.0 * 2.0)),
    );
}

/// The bound as the derivation states it, written out for each model with the weights spelled
/// from the transition's closed form.
fn reach_reference(h: &HFilter, dt: f64, u: f64) -> Option<f64> {
    let (s0, s1) = (u.powi(6), u.powi(15));
    let pi = [[s0, 1.0 - s0], [1.0 - s1, s1]];
    let p0 = (h.m[0].x[0], h.m[0].x[1]);
    let mut total = 0.0;
    let mut sum = 0.0;
    for j in 0..2 {
        let c = pi[0][j] * h.mu[0] + pi[1][j] * h.mu[1];
        let w = if c > 0.0 {
            [pi[0][j] * h.mu[0] / c, pi[1][j] * h.mu[1] / c]
        } else {
            [1.0, 0.0]
        };
        let mean = |k: usize| w[0] * h.m[0].x[k] + w[1] * h.m[1].x[k];
        let var = |k: usize| {
            (0..2)
                .map(|i| w[i] * (h.m[i].p[k][k] + (h.m[i].x[k] - mean(k)).powi(2)))
                .sum::<f64>()
        };
        if (0..4).any(|k| var(k) < 0.0 || !var(k).is_finite()) {
            return None;
        }
        let mut reach = (mean(0) - p0.0).hypot(mean(1) - p0.1) + dt * mean(2).hypot(mean(3));
        if j == 1 {
            reach += 5.0f64.sqrt() * ((var(0) + var(1)).sqrt() + dt * (var(2) + var(3)).sqrt());
        }
        total += c.abs() * reach;
        sum += c;
    }
    total += (sum - 1.0).abs() * p0.0.hypot(p0.1);
    total.is_finite().then_some(total)
}

// REQ: OA-TRK-434
#[test]
fn the_reach_bound_equals_an_independent_evaluation_over_random_filters() {
    let mut rng = Rng(0x0DDB_1A5E_5BAD_5EED);
    let mut some = 0u32;
    for n in 0..20_000 {
        let mut f = random_filter(&mut rng).h;
        if n % 4 == 0 {
            // Probabilities that do not sum to one.
            f.mu = [rng.next(), rng.next()];
        }
        let dt = rng.range(0.0, 90.0);
        let u = if n % 3 == 0 {
            rng.range(0.0, 1.0)
        } else {
            dwell_decay(dt)
        };
        let want = reach_reference(&f, dt, u);
        let got = h_reach_m(&f, dt, u);
        match (got, want) {
            (Some(g), Some(w)) => {
                some += 1;
                assert!(
                    (g - w).abs() <= 1.0e-9 * w.abs().max(1.0),
                    "draw {n}: {g} {w}"
                );
            }
            (None, None) => {}
            other => panic!("draw {n}: {other:?}"),
        }
    }
    assert!(some > 15_000, "{some}");
}

// REQ: OA-TRK-434
#[test]
fn the_reach_bound_refuses_what_it_cannot_bound_and_nothing_else() {
    let m = |diag: [f64; 4]| model_at([3.0, 4.0, 6.0, 8.0, 0.0], diag);
    let ok = two(m([0.0; 4]), m([0.0; 4]), [1.0, 0.0]);
    // A zero covariance is a covariance (the diagonal test is strict).
    assert!(h_reach_m(&ok, 2.0, 1.0).is_some());
    // A negative or non-finite step, or decay.
    for dt in [-1.0, -1.0e-9, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(h_reach_m(&ok, dt, 1.0), None, "dt {dt}");
    }
    assert!(h_reach_m(&ok, 0.0, 1.0).is_some());
    for u in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(h_reach_m(&ok, 2.0, u), None, "u {u}");
    }
    // A diagonal entry that is negative, NaN or infinite in the model the first weights take,
    // whichever of the four it is, and even where its model's own reach does not use it.
    for k in 0..4 {
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            let mut d = [1.0; 4];
            d[k] = bad;
            let neg = two(m(d), m([1.0; 4]), [0.0, 1.0]);
            assert_eq!(h_reach_m(&neg, 2.0, 1.0), None, "{k} {bad}");
            let neg = two(m([1.0; 4]), m(d), [0.0, 1.0]);
            assert_eq!(h_reach_m(&neg, 2.0, 1.0), None, "{k} {bad}");
        }
    }
    // A negative entry whose pair sum is still positive is refused by its own test.
    let mut d = [5.0; 4];
    d[0] = -1.0;
    assert_eq!(h_reach_m(&two(m(d), m(d), [1.0, 0.0]), 2.0, 1.0), None);
}

// REQ: OA-TRK-434
#[test]
fn a_report_is_out_of_reach_just_past_the_bound_and_not_at_it() {
    let mut rng = Rng(11);
    let mut f = random_filter(&mut rng);
    f.h_mode = 0;
    f.h = two(
        model_at([3.0, 4.0, 6.0, 8.0, 0.0], [0.0; 4]),
        model_at([0.0; 5], [0.0; 4]),
        [1.0, 0.0],
    );
    // Over 2 s the bound is 20 m: out of reach is the distance less 41 m (twice the bound and a
    // metre) over the radius.
    let edge = SHADOW_RADIUS_M + 41.0;
    for (past, out) in [(0.25, true), (-0.25, false), (50.0, true), (-50.0, false)] {
        let m = report_at(&f, 2.0, 3.0 + edge + past, 4.0);
        assert_eq!(
            filter_out_of_reach(&f, &m, SHADOW_RADIUS_M, COAST_S),
            out,
            "{past}"
        );
        let m = report_at(&f, 2.0, 3.0, 4.0 - edge - past);
        assert_eq!(
            filter_out_of_reach(&f, &m, SHADOW_RADIUS_M, COAST_S),
            out,
            "{past}"
        );
    }
    // The coast limit itself is bounded; a hundredth of a second past it is not.
    let far = report_at(&f, COAST_S, 1.0e6, 1.0e6);
    assert!(filter_out_of_reach(&f, &far, SHADOW_RADIUS_M, COAST_S));
    let late = report_at(&f, COAST_S + 0.01, 1.0e6, 1.0e6);
    assert!(!filter_out_of_reach(&f, &late, SHADOW_RADIUS_M, COAST_S));
    // A radius that is not finite is not bounded.
    assert!(!filter_out_of_reach(&f, &far, f64::NAN, COAST_S));
    assert!(!filter_out_of_reach(&f, &far, f64::INFINITY, COAST_S));
}

/// Three tracks 100 km apart under their own addresses: slots 0 and 1 confirmed, slot 2 (one
/// report) tentative. Their last reports are at 5 s.
fn three_tracks() -> (Tracker, f64) {
    let mut t = tracker_new(&TrackerConfig {
        max_tracks: 8,
        out_capacity: 256,
        ..DEFAULT_CONFIG
    })
    .unwrap();
    let mut out = output_new(256);
    let lon = |k: f64| -98.0 + k * 1.05;
    let mut events = Vec::new();
    for s in 0..6 {
        let ts = f64::from(s);
        for (k, addr) in [0x10_0001u32, 0x10_0002].into_iter().enumerate() {
            events.push(scene_report(
                ts,
                (31.0, lon(k as f64)),
                (100.0 * ts, 0.0),
                (100.0, 0.0),
                addr,
            ));
        }
    }
    events.push(scene_report(
        5.0,
        (31.0, lon(2.0)),
        (0.0, 0.0),
        (100.0, 0.0),
        0x10_0003,
    ));
    events.sort_by_key(|m| m.toa_ns);
    for m in &events {
        tracker_update(&mut t, m, &mut out);
    }
    let states: Vec<_> = (0..3).map(|s| col(&t.state, s, FREE)).collect();
    assert_eq!(
        states,
        [CONFIRMED, CONFIRMED, TENTATIVE],
        "the scene's tracks"
    );
    (t, lon(1.0))
}

// REQ: OA-TRK-434
#[test]
fn the_shadow_scan_looks_at_the_confirmed_tracks_of_other_addresses_and_only_those() {
    let (t, lon1) = three_tracks();
    // A report of another address far from both, 5 s after their last: from slot 0 only slot 1 is
    // looked at (not the scanning slot, not the tentative slot 2), and the bound passes it over.
    let far = scene_report(10.0, (40.0, -80.0), (0.0, 0.0), (100.0, 0.0), 0x10_0009);
    let scan = shadow_scan(&t, 0, &far, true);
    assert_eq!((scan.first, scan.skipped, scan.full), (None, 1, 0));
    // The full scan runs the prediction for it instead, and the others the same way.
    let scan = shadow_scan(&t, 0, &far, false);
    assert_eq!((scan.first, scan.skipped, scan.full), (None, 0, 1));
    let scan = shadow_scan(&t, 1, &far, true);
    assert_eq!((scan.first, scan.skipped, scan.full), (None, 1, 0));
    // From a slot that is none of them both confirmed tracks are looked at.
    let scan = shadow_scan(&t, 5, &far, true);
    assert_eq!((scan.first, scan.skipped, scan.full), (None, 2, 0));
    // A report on top of slot 1's predicted position (500 m on at 100 m/s) is found, by the full
    // prediction, and by both scans the same.
    let on = scene_report(10.0, (31.0, lon1), (1_000.0, 20.0), (100.0, 0.0), 0x10_0009);
    for bounded in [true, false] {
        let scan = shadow_scan(&t, 0, &on, bounded);
        assert_eq!((scan.first, scan.skipped, scan.full), (Some(1), 0, 1));
    }
}

// A confirmed track under the scanning track's own address (a state the tracker never makes) is
// no other aircraft: it is passed over though it lies on the report. Mutation killed: `||` to `&&`
// in the test of the scanned slot and the address.
// REQ: OA-TRK-435
#[test]
fn a_confirmed_track_under_the_address_of_the_scanning_track_is_never_found() {
    let (mut t, lon1) = three_tracks();
    let on = scene_report(10.0, (31.0, lon1), (1_000.0, 20.0), (100.0, 0.0), 0x10_0009);
    assert_eq!(shadow_scan(&t, 0, &on, false).first, Some(1));
    t.key[1] = t.key[0];
    for bounded in [true, false] {
        let scan = shadow_scan(&t, 0, &on, bounded);
        assert_eq!((scan.first, scan.skipped, scan.full), (None, 0, 0));
    }
}

// REQ: OA-TRK-434
#[test]
fn the_scan_bounds_a_track_only_within_the_coast_limit_in_whole_seconds() {
    let (mut t, _) = three_tracks();
    // The limit is the drop time in seconds: 60 s by default. A report 5 s on is bounded, one 70 s
    // on (past the limit) goes to the full prediction.
    let far = |at: f64| scene_report(at, (40.0, -80.0), (0.0, 0.0), (100.0, 0.0), 0x10_0009);
    let scan = shadow_scan(&t, 0, &far(10.0), true);
    assert_eq!((scan.skipped, scan.full), (1, 0));
    let scan = shadow_scan(&t, 0, &far(75.0), true);
    assert_eq!((scan.skipped, scan.full), (0, 1));
    // A drop time of 7.5 s has a limit of 7.5: the report at 10 s (5 s on) is inside it, one at
    // 15 s (10 s on) is not.
    t.cfg.drop_after_ns = 7_500_000_000;
    let scan = shadow_scan(&t, 0, &far(10.0), true);
    assert_eq!((scan.skipped, scan.full), (1, 0));
    let scan = shadow_scan(&t, 0, &far(15.0), true);
    assert_eq!((scan.skipped, scan.full), (0, 1));
}

// REQ: OA-TRK-434
#[test]
fn the_check_counts_every_scan_it_compares_and_every_difference_it_finds() {
    let (mut t, _) = three_tracks();
    assert_eq!(tracker_shadow_check_counts(&t), (0, 0));
    let far = scene_report(10.0, (40.0, -80.0), (0.0, 0.0), (100.0, 0.0), 0x10_0009);
    assert!(!shadows_confirmed_track(&mut t, 0, &far));
    assert_eq!(tracker_shadow_check_counts(&t), (1, 0));
    assert!(!shadows_confirmed_track(&mut t, 0, &far));
    assert!(!shadows_confirmed_track(&mut t, 1, &far));
    assert_eq!(tracker_shadow_check_counts(&t), (3, 0));
    assert_eq!(tracker_shadow_scan_counts(&t), (3, 0));
    // The second figure is the mismatches the tracker holds, not a constant.
    t.shadow_mismatches = 4;
    assert_eq!(tracker_shadow_check_counts(&t), (3, 4));
}

// REQ: OA-TRK-434
#[test]
fn the_check_switch_sets_and_clears_the_tracker_flag() {
    let (mut t, _) = three_tracks();
    assert!(!t.shadow_check);
    tracker_set_shadow_check(&mut t, true);
    assert!(t.shadow_check);
    tracker_set_shadow_check(&mut t, false);
    assert!(!t.shadow_check);
}

// REQ: OA-TRK-434
#[test]
fn a_report_exactly_twice_the_reach_plus_one_metre_beyond_the_radius_is_still_predicted() {
    // The pass-over test is strict: at exact equality the track is predicted in full. The radius
    // is made from the same sums the bound makes, so the two sides are equal to the bit.
    let mut rng = Rng(0x5EED);
    let mut equal = 0;
    for _ in 0..200 {
        let f = random_filter(&mut rng);
        let m = report_at(&f, 7.0, f.h.m[0].x[0] + 40_000.0, f.h.m[0].x[1] - 30_000.0);
        let dt = i64::max(m.toa_ns - f.t_ns, 0) as f64 / NS_PER_S as f64;
        let Some(reach) = h_reach_m(&f.h, dt, dwell_decay(dt)) else {
            continue;
        };
        let frame = crate::filter::filter_frame(&f);
        let (zx, zy) = oa_geo::aeqd::project(
            &frame,
            f64::from(m.lat_e7) / 1.0e7,
            f64::from(m.lon_e7) / 1.0e7,
        );
        let away = oa_math::hypot(zx - f.h.m[0].x[0], zy - f.h.m[0].x[1]);
        let radius = away - 2.0 * reach - 1.0;
        if !(radius.is_finite() && radius > 0.0) {
            continue;
        }
        assert!(!filter_out_of_reach(&f, &m, radius, COAST_S));
        assert!(filter_out_of_reach(
            &f,
            &m,
            radius - radius * 1e-12 - 1e-9,
            COAST_S
        ));
        equal += 1;
    }
    assert!(equal > 50, "{equal}");
}
