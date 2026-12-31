//! The velocity of a forecast without the rest of its row, read from the stored state in place.

use super::{deg, dwell_decay, StoredFilter};
use crate::hfilter::{h_predict_mean, h_transition, mix_weights, HFilter, HModel};
use crate::linalg::sym_unpack;
use crate::params::{NS_PER_S, OMEGA_MAX};
use oa_geo::aeqd::{frame_from_trig, mat2_apply, try_frame_to_true};

impl StoredFilter {
    /// The turn rate of the two models together, rad/s, counterclockwise.
    pub(crate) fn turn_rate(&self) -> f64 {
        self.mu[1] * self.x[1][4]
    }

    /// The horizontal filter taken out, as [`StoredFilter::get`] gives it.
    pub(super) fn horizontal(&self) -> HFilter {
        let [xa, xb] = self.x;
        let [pa, pb] = &self.p;
        HFilter {
            m: [
                HModel {
                    x: xa,
                    p: sym_unpack(pa),
                },
                HModel {
                    x: xb,
                    p: sym_unpack(pb),
                },
            ],
            mu: self.mu,
        }
    }
}

/// The velocity (east and north, m/s) that [`super::filter_output`] gives `after_ns`, more than 0,
/// past the state's own time: to the bit and `None` where it is, with no position, covariance or
/// altitude of the row worked out.
pub(crate) fn velocity_after(f: &StoredFilter, after_ns: i64) -> Option<(f32, f32)> {
    let dt = after_ns as f64 / NS_PER_S as f64;
    let [x, y, vx, vy] = h_predict_mean(&f.horizontal(), dt, dwell_decay(dt), f.h_mode)?;
    let frame = frame_from_trig(deg(f.lat_e7), deg(f.lon_e7), f.trig);
    let (east, north) = mat2_apply(&try_frame_to_true(&frame, x, y)?, (vx, vy));
    Some((east as f32, north as f32))
}

/// The length of `(x, y)` by one square root: for a bound, where a value past the range of its
/// square may as well be infinite, at a fraction of the cost of a scaled one.
fn length(x: f64, y: f64) -> f64 {
    oa_ieee::sqrt(x * x + y * y)
}

/// `of` taken east with east and north with north.
fn paired(a: [f64; 2], b: [f64; 2], of: impl Fn(f64, f64) -> f64) -> [f64; 2] {
    let ([ae, an], [be, bn]) = (a, b);
    [of(ae, be), of(an, bn)]
}

/// The turn model's points at a step, by their moments: the model's predicted probability, the
/// mean velocity turned by the mean turn rate and the covariance of the two (`g`, the mean of
/// rate times velocity), the mean of rate squared times velocity (`k`), of rate squared, the
/// largest rate of a point and the largest speed of one.
struct Turning {
    share: f64,
    g: [f64; 2],
    k: [f64; 2],
    rate_sq: f64,
    rate_max: f64,
    speed_max: f64,
}

/// [`Turning`] after `dt` s, from the two models' velocities and turn rates and five entries of
/// each covariance, mixed as the prediction mixes them. `None` where a variance is not one.
fn turning(f: &StoredFilter, dt: f64) -> Option<Turning> {
    let (share, w) = mix_weights(&f.mu, &h_transition(dwell_decay(dt)), 1);
    let [a, b] = f.x.map(|x| [x[2], x[3], x[4]]);
    let mix = |p: f64, q: f64| w[0] * p + w[1] * q;
    let [vx, vy, rate] = [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])];
    // The velocity's variance, its covariances with the rate, and the rate's variance.
    let [mut var_v, mut cov_x, mut cov_y, mut var_rate] = [0.0; 4];
    for ((x, p), w) in [a, b].iter().zip(&f.p).zip(w) {
        // The packed upper triangle's entries east by east, east by rate, north by north, north
        // by rate and rate by rate.
        let [.., ee, _, er, nn, nr, rr] = *p;
        let d = [x[0] - vx, x[1] - vy, x[2] - rate];
        var_v += w * (ee + nn + d[0] * d[0] + d[1] * d[1]);
        cov_x += w * (er + d[0] * d[2]);
        cov_y += w * (nr + d[1] * d[2]);
        var_rate += w * (rr + d[2] * d[2]);
    }
    if !(var_v >= 0.0 && var_rate >= 0.0) {
        return None;
    }
    // The points lie sqrt(5) deviations from the mean, one axis at a time.
    let reach = |var: f64| oa_ieee::sqrt(5.0 * var);
    let rate_sq = rate * rate + var_rate;
    Some(Turning {
        share,
        g: [rate * vx + cov_x, rate * vy + cov_y],
        k: [
            rate_sq * vx + 2.0 * rate * cov_x,
            rate_sq * vy + 2.0 * rate * cov_y,
        ],
        rate_sq,
        rate_max: rate.abs() + reach(var_rate),
        speed_max: length(vx, vy) + reach(var_v),
    })
}

/// What the plane velocity of the forecast after `held` s and after `row` s can differ by, m/s,
/// the distance its position can move between them, m, and the largest speed either can have.
///
/// The combined velocity is the two stored models' weighted mean, which no step changes, plus
/// the turn model's share of what its points turn by: a point of rate `w` and velocity `v` turns
/// by `R(w dt) v = v + w dt J v - (w dt)^2 v / 2 + r`, `J` the quarter turn, `|r| <= |w dt|^3 |v|
/// / 6`. The straight model turns nothing. The points' means of `w v` and `w^2 v` are `g` and `k`
/// of [`Turning`] (their third central moments are zero by symmetry). The position is the stored
/// mean carried by the combined velocity, plus the turn model's share of its points' departure
/// from their straight lines, at most `|w| dt^2 |v| / 2` each.
fn plane_difference(f: &StoredFilter, held: f64, row: f64) -> Option<(f64, f64, f64)> {
    let [a, b] = f.x.map(|x| [x[2], x[3]]);
    if f.h_mode != 0 {
        let speed = length(a[0], a[1]);
        return Some((0.0, (row - held) * speed, speed));
    }
    let (s, t) = (turning(f, held)?, turning(f, row)?);
    // Past the largest turn rate the model keeps, a point's rate is clamped.
    if !(s.rate_max <= OMEGA_MAX && t.rate_max <= OMEGA_MAX) {
        return None;
    }
    let first = paired(s.g, t.g, |s_g, t_g| {
        t.share * row * t_g - s.share * held * s_g
    });
    let second = paired(s.k, t.k, |s_k, t_k| {
        (t.share * row * row * t_k - s.share * held * held * s_k) / 2.0
    });
    let speed = oa_math::max_f64(s.speed_max, t.speed_max);
    let rest = |m: &Turning, dt: f64| m.share * dt * dt * dt / 6.0 * m.rate_max * m.rate_sq * speed;
    let turned =
        length(-first[1] - second[0], first[0] - second[1]) + rest(&s, held) + rest(&t, row);
    let combined = paired(a, b, |a, b| f.mu[0] * a + f.mu[1] * b);
    let bent = |m: &Turning, dt: f64| m.share * dt * dt / 2.0 * oa_ieee::sqrt(m.rate_sq) * speed;
    let moved = (row - held) * length(combined[0], combined[1]) + bent(&s, held) + bent(&t, row);
    Some((turned, moved, speed))
}

/// An upper bound, m/s, on how far [`velocity_after`] `held_ns` can lie from the velocity of the
/// row [`super::filter_output`] gives `row_ns`, not before it, past the state's own time; from
/// the stored state, with nothing forecast. Infinite, or not a number, where it is not bounded:
/// poleward of 70 degrees, or further than 200 km from the frame's origin.
pub(crate) fn held_difference_bound(f: &StoredFilter, held_ns: i64, row_ns: i64) -> f64 {
    let seconds = |ns: i64| ns as f64 / NS_PER_S as f64;
    let row = seconds(row_ns);
    let Some((turned, moved, speed)) = plane_difference(f, seconds(held_ns), row) else {
        return f64::INFINITY;
    };
    let [sin, cos] = f.trig;
    let tan = (sin / cos).abs();
    let [a, b] = f.x.map(|x| length(x[0], x[1]));
    if !(tan <= 2.75 && oa_math::max_f64(a, b) + row * speed <= 200_000.0) {
        return f64::INFINITY;
    }
    // The frame's plane to true east and north: its norm is under 1.01 within the bound above,
    // and it turns, per metre, by the meridians' convergence, tan(latitude) / radius, and a
    // little more.
    1.01 * turned + (1.3 * tan + 0.1) / 6.33e6 * moved * speed
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::filter::{filter_hold, filter_output, Filter};
    use crate::vfilter::{VFilter, VModel};
    use oa_geo::aeqd::{frame_new, frame_trig};

    /// A seeded generator (splitmix64): std only, the same states on every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        /// Uniform in `[-scale, scale]`.
        fn within(&mut self, scale: f64) -> f64 {
            ((self.next() >> 11) as f64 / (1_u64 << 52) as f64 - 1.0) * scale
        }
    }

    /// A model with the covariance `L L^T` of a random lower triangle, its turn rate row left
    /// out one time in four, so that the turn model's variance floor applies.
    fn model(rng: &mut Rng) -> HModel {
        let reach = [3.0e5, 3.0e5, 300.0, 300.0, 0.1];
        let spread = [300.0, 300.0, 20.0, 20.0, 0.05];
        let mut x = [0.0; 5];
        let mut l = [[0.0; 5]; 5];
        let still = rng.next() % 4 == 0;
        for i in 0..5 {
            x[i] = rng.within(reach[i]);
            if i < 4 || !still {
                for j in 0..=i {
                    l[i][j] = rng.within(spread[i]);
                }
            }
        }
        let mut p = [[0.0; 5]; 5];
        for i in 0..5 {
            for j in 0..=i {
                p[i][j] = (0..5).map(|k| l[i][k] * l[j][k]).sum();
                p[j][i] = p[i][j];
            }
        }
        HModel { x, p }
    }

    fn state(rng: &mut Rng) -> Filter {
        let (lat, lon) = (rng.within(80.0), rng.within(180.0));
        let share = rng.within(0.5) + 0.5;
        let v = VModel {
            x: [30_000.0, 0.0],
            p: [100.0, 0.0, 100.0],
        };
        Filter {
            h: HFilter {
                m: [model(rng), model(rng)],
                mu: [share, 1.0 - share],
            },
            v: VFilter {
                m: [v, v],
                mu: [1.0, 0.0],
            },
            t_ns: 1_000 * NS_PER_S,
            lat_e7: (lat * 1.0e7) as i32,
            lon_e7: (lon * 1.0e7) as i32,
            trig: frame_trig(&frame_new(lat, lon)),
            rej_t_ns: 0,
            rej_lat_e7: 0,
            rej_lon_e7: 0,
            rej_h: 0,
            rej_v: 0,
            has_alt: 1,
            last_baro_alt_ft: 30_000,
            last_baro_t_ns: 0,
            last_baro_quant_ft: 25,
            h_mode: (rng.next() % 8).saturating_sub(4) as u8,
            rej_c: 0,
            reacq: 0,
        }
    }

    /// Whether the two forecasts gave a velocity, after asserting that they are the same bits.
    fn same(f: &Filter, after_ns: i64) -> bool {
        let row = filter_output(f, f.t_ns + after_ns)
            .map(|row| (row.vel_east_mps.to_bits(), row.vel_north_mps.to_bits()));
        let alone = velocity_after(&StoredFilter::new(f), after_ns)
            .map(|(east, north)| (east.to_bits(), north.to_bits()));
        assert_eq!(alone, row, "{after_ns} ns on {f:?}");
        row.is_some()
    }

    /// A state as flight leaves it: velocities near each other, a turn rate and variances from
    /// a ten-thousandth to the size of a turn, so that both sides of the bound are met.
    fn flying(rng: &mut Rng) -> Filter {
        let (lat, lon) = (rng.within(72.0), rng.within(180.0));
        let mut f = state(rng);
        (f.lat_e7, f.lon_e7) = ((lat * 1.0e7) as i32, (lon * 1.0e7) as i32);
        f.trig = frame_trig(&frame_new(lat, lon));
        let size = |rng: &mut Rng| [1.0e-4, 1.0e-3, 1.0e-2, 0.1][(rng.next() % 4) as usize];
        let velocity = [rng.within(300.0), rng.within(300.0)];
        let (rate_size, spread) = (size(rng), size(rng));
        let rate = rng.within(rate_size);
        for m in &mut f.h.m {
            let east = velocity[0] + rng.within(spread * 100.0);
            let north = velocity[1] + rng.within(spread * 100.0);
            m.x = [rng.within(2.0e4), rng.within(2.0e4), east, north, rate];
            let deviation = [50.0, 50.0, spread * 100.0, spread * 100.0, spread];
            let mut l = [[0.0; 5]; 5];
            for i in 0..5 {
                for j in 0..=i {
                    l[i][j] = rng.within(deviation[i] / 2.0);
                }
            }
            for i in 0..5 {
                for j in 0..=i {
                    m.p[i][j] = (0..5).map(|k| l[i][k] * l[j][k]).sum();
                    m.p[j][i] = m.p[i][j];
                }
            }
        }
        f
    }

    // REQ: OA-TRK-493
    #[test]
    fn the_bound_covers_how_far_the_held_velocity_is_from_the_rows() {
        let mut rng = Rng(100);
        let (mut under, mut over) = (0, 0);
        for case in 0..40_000 {
            let f = if case % 4 == 0 {
                state(&mut rng)
            } else {
                flying(&mut rng)
            };
            let held_ns = NS_PER_S + (rng.next() % (6 * NS_PER_S as u64)) as i64;
            let longest = [1, 3, 10, 60][(rng.next() % 4) as usize] * NS_PER_S as u64;
            let row_ns = held_ns + (rng.next() % longest) as i64;
            let stored = StoredFilter::new(&f);
            let bound = held_difference_bound(&stored, held_ns, row_ns);
            let (Some((east, north)), Some(row)) = (
                velocity_after(&stored, held_ns),
                filter_output(&f, f.t_ns + row_ns),
            ) else {
                continue;
            };
            let apart =
                f64::from(east - row.vel_east_mps).hypot(f64::from(north - row.vel_north_mps));
            assert!(
                bound.is_nan() || apart <= bound + 0.001,
                "{apart} over {bound} after {held_ns} and {row_ns} ns on {f:?}"
            );
            if bound < 0.099 {
                under += 1;
            } else {
                over += 1;
            }
        }
        assert!(under > 2_000 && over > 2_000, "{under} {over}");
    }

    // REQ: OA-TRK-493
    #[test]
    fn the_velocity_alone_is_the_forecast_rows_to_the_bit() {
        let mut rng = Rng(493);
        let (mut given, mut refused) = (0, 0);
        for case in 0..4_000 {
            let mut f = state(&mut rng);
            let after_ns = NS_PER_S + (rng.next() % (60 * NS_PER_S as u64)) as i64;
            // Among them the states that are refused, each in its own way, and those past the
            // bound within which the turn's covariance is not formed.
            match case % 16 {
                1 => f.h.m[1].p[0][0] = -1.0,
                2 => f.h.m[1].x[0] = 3.0e7,
                3 => f.h.m[1].p[0][0] = 1.0e120,
                4 => f.h.m[1].x[2] = 1.0e200,
                5 => f.h.m[0].x[2] = f64::NAN,
                6 => {
                    let at_ns = f.t_ns;
                    assert!(filter_hold(&mut f, at_ns));
                }
                _ => {}
            }
            if same(&f, after_ns) {
                given += 1;
            } else {
                refused += 1;
            }
        }
        // Both ways are taken often: not every spoiled state is still spoiled once mixed.
        assert!(given > 2_000 && refused > 400, "{given} {refused}");
    }
}
