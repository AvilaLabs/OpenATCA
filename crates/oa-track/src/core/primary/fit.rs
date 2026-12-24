//! The arithmetic of the primary paths (OA-TRK-492): a plot's place and errors, the filter of a
//! path, the straight line through its newest plots and the drift of a radar. Core (pure).

use super::*;

/// A symmetric or general 2x2 block, row by row.
type M2 = [f64; 4];

pub(super) fn add(a: M2, b: M2) -> M2 {
    let ([a, b0, c, d], [e, f, g, h]) = (a, b);
    [a + e, b0 + f, c + g, d + h]
}

pub(super) fn sub(a: M2, b: M2) -> M2 {
    let ([a, b0, c, d], [e, f, g, h]) = (a, b);
    [a - e, b0 - f, c - g, d - h]
}

pub(super) fn mul(a: M2, b: M2) -> M2 {
    let ([a, b0, c, d], [e, f, g, h]) = (a, b);
    [a * e + b0 * g, a * f + b0 * h, c * e + d * g, c * f + d * h]
}

pub(super) fn scale(k: f64, a: M2) -> M2 {
    a.map(|v| k * v)
}

pub(super) fn tr(a: M2) -> M2 {
    let [a, b, c, d] = a;
    [a, c, b, d]
}

pub(super) fn inv(a: M2) -> M2 {
    let [a, b, c, d] = a;
    let det = a * d - b * c;
    [d / det, -b / det, -c / det, a / det]
}

pub(super) fn apply(a: M2, (x, y): (f64, f64)) -> (f64, f64) {
    let [a, b, c, d] = a;
    (a * x + b * y, c * x + d * y)
}

/// A place in the radar's plane with its range.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Spot {
    pub(super) t_ns: i64,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) valid: bool,
}

impl Spot {
    pub(super) fn of(p: &PrimaryPlot) -> Spot {
        let (s, c) = oa_math::sin_cos(p.az_deg.to_radians());
        let (x, y) = (p.range_m * s, p.range_m * c);
        Spot {
            t_ns: p.t_ns,
            x,
            y,
            valid: x.is_finite() && y.is_finite() && p.range_m >= 1.0,
        }
    }
}

/// The range variance, the cross-range variance and the unit vector of a place.
pub(super) fn errors(x: f64, y: f64) -> (f64, f64, f64, f64) {
    let r = oa_math::max_f64(oa_math::hypot(x, y), 1.0);
    let cross = r * SIGMA_AZ_DEG.to_radians();
    (SIGMA_RANGE_M * SIGMA_RANGE_M, cross * cross, x / r, y / r)
}

/// The covariance of a plot at this place.
pub(super) fn plot_cov(x: f64, y: f64) -> M2 {
    let (a, b, s, c) = errors(x, y);
    let xy = (a - b) * s * c;
    [a * s * s + b * c * c, xy, xy, a * c * c + b * s * s]
}

pub(super) fn secs(ns: i64) -> f64 {
    ns as f64 / 1e9
}

pub(super) fn t_ms(t_ns: i64) -> u32 {
    i64::div_euclid(t_ns, 1_000_000) as u32
}

/// A path's filter: position, velocity and the three blocks of their covariance.
#[derive(Debug, Clone, Copy)]
pub(super) struct Filter {
    pos: (f64, f64),
    vel: (f64, f64),
    pp: M2,
    pv: M2,
    vv: M2,
}

impl Filter {
    pub(super) fn of(p: &Path) -> Filter {
        let [x, y, vx, vy] = p.state.map(f64::from);
        let [a, b, c, d, e, f, g, h, i, j] = p.cov.map(f64::from);
        Filter {
            pos: (x, y),
            vel: (vx, vy),
            pp: [a, b, b, c],
            pv: [d, e, f, g],
            vv: [h, i, i, j],
        }
    }

    fn keep(&self, p: &mut Path) {
        let (x, y) = self.pos;
        let (vx, vy) = self.vel;
        p.state = [x as f32, y as f32, vx as f32, vy as f32];
        let [a, b, _, c] = self.pp;
        let [d, e, f, g] = self.pv;
        let [h, i, _, j] = self.vv;
        p.cov = [a, b, c, d, e, f, g, h, i, j].map(|v| v as f32);
    }

    /// The filter of the two plots that give a path its course.
    fn start(from: (f64, f64), to: (f64, f64), h: f64) -> Filter {
        let [xx, _, _, yy] = plot_cov(to.0, to.1);
        let r = oa_math::max_f64(xx, yy);
        let diag = |v: f64| [v, 0.0, 0.0, v];
        Filter {
            pos: to,
            vel: ((to.0 - from.0) / h, (to.1 - from.1) / h),
            pp: diag(r),
            pv: diag(r / h),
            vv: diag(2.0 * r / (h * h)),
        }
    }

    /// Carried `h` seconds on and updated with the plot at `z`: the filter and the plot's
    /// chi-square.
    fn joined(&self, h: f64, z: (f64, f64)) -> (Filter, f64) {
        let q = ACCEL_MPS2 * ACCEL_MPS2;
        let diag = |v: f64| [v, 0.0, 0.0, v];
        let pos = (self.pos.0 + h * self.vel.0, self.pos.1 + h * self.vel.1);
        let cross = scale(h, add(self.pv, tr(self.pv)));
        let pp = add(
            add(self.pp, cross),
            add(scale(h * h, self.vv), diag(q * h * h * h * h / 4.0)),
        );
        let pv = add(add(self.pv, scale(h, self.vv)), diag(q * h * h * h / 2.0));
        let vv = add(self.vv, diag(q * h * h));
        let si = inv(add(pp, plot_cov(z.0, z.1)));
        let v = (z.0 - pos.0, z.1 - pos.1);
        let w = apply(si, v);
        let d2 = v.0 * w.0 + v.1 * w.1;
        let (kp, kv) = (mul(pp, si), mul(tr(pv), si));
        let dp = apply(kp, v);
        let dv = apply(kv, v);
        let new = Filter {
            pos: (pos.0 + dp.0, pos.1 + dp.1),
            vel: (self.vel.0 + dv.0, self.vel.1 + dv.1),
            pp: sub(pp, mul(kp, pp)),
            pv: sub(pv, mul(kp, pv)),
            vv: sub(vv, mul(kv, pv)),
        };
        (new, d2)
    }
}

/// A pair of a plot and a path that may be joined.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Cand {
    pub(super) cost: f64,
    pub(super) plot: u32,
    pub(super) slot: u32,
    pub(super) id: u64,
}

pub(super) fn cand_order(a: &Cand, b: &Cand) -> core::cmp::Ordering {
    oa_math::cmp_canon_f64(a.cost, b.cost)
        .then(a.plot.cmp(&b.plot))
        .then(a.id.cmp(&b.id))
}

/// What the pair would cost, or `None` if the plot cannot be this path's.
pub(super) fn cost_of(p: &Path, spot: &Spot, period_ns: i64) -> Option<f64> {
    let gap = spot.t_ns.saturating_sub(p.last_t_ns);
    let h = secs(gap);
    let last = p.dots.last()?;
    let (lx, ly) = (f64::from(last.x), f64::from(last.y));
    let dist = oa_math::hypot(spot.x - lx, spot.y - ly);
    if gap as f64 <= MIN_GAP_TURNS * period_ns as f64
        || dist >= SPEED_MAX_MPS * h + PREFILTER_SLACK_M
    {
        return None;
    }
    if p.count < 2 {
        let ([a, _, _, b], [c, _, _, d]) = (plot_cov(spot.x, spot.y), plot_cov(lx, ly));
        let sigma = oa_ieee::sqrt(oa_math::max_f64(a + c, b + d));
        let fast = dist > SPEED_MAX_MPS * h + LONE_SIGMAS * sigma;
        return (!fast).then(|| LONE_COST + dist / (SPEED_MAX_MPS * h));
    }
    let (f, d2) = Filter::of(p).joined(h, (spot.x, spot.y));
    let speed = oa_math::hypot(f.vel.0, f.vel.1);
    let credit = f64::from(p.count.min(LENGTH_CREDIT_MAX));
    (d2 <= GATE_CHI2 && speed <= SPEED_MAX_MPS).then_some(d2 - credit)
}

/// The velocity of the straight line through the newest `hits` plots, if they lie within `turns`
/// turns and on it.
pub(super) fn line_fit(p: &Path, hits: usize, turns: u32, period_ns: i64) -> Option<(f64, f64)> {
    if (p.count as usize) < hits {
        return None;
    }
    let window = p.dots.get(BEGIN_HITS.checked_sub(hits)?..)?;
    let last = window.last()?.t_ms;
    let at = |d: &Dot| f64::from(d.t_ms.wrapping_sub(last) as i32) / 1e3;
    let span = -at(window.first()?);
    if span > (f64::from(turns - 1) + WINDOW_SLACK_TURNS) * secs(period_ns) {
        return None;
    }
    let n = hits as f64;
    let (mut t0, mut x0, mut y0) = (0.0, 0.0, 0.0);
    for d in window {
        t0 += at(d) / n;
        x0 += f64::from(d.x) / n;
        y0 += f64::from(d.y) / n;
    }
    let (mut tt, mut tx, mut ty) = (0.0, 0.0, 0.0);
    for d in window {
        let u = at(d) - t0;
        tt += u * u;
        tx += u * f64::from(d.x);
        ty += u * f64::from(d.y);
    }
    let v = (tx / tt, ty / tt);
    let mut chi = 0.0;
    for d in window {
        let u = at(d) - t0;
        let (x, y) = (f64::from(d.x), f64::from(d.y));
        let (rx, ry) = (x - x0 - v.0 * u, y - y0 - v.1 * u);
        let (a, b, _, _) = errors(x, y);
        chi += (rx * rx + ry * ry) / ((a + b) / 2.0);
    }
    (chi / (2.0 * n - 4.0) <= FIT_MAX).then_some(v)
}

/// A drift sample: the time it was made and the velocity.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Sample {
    pub(super) t_ns: i64,
    pub(super) vel: (f32, f32),
}

/// The drift samples of a radar, oldest first from `next` once full.
#[derive(Debug)]
pub(super) struct Samples {
    pub(super) ring: Vec<Sample>,
    pub(super) next: usize,
}

impl Samples {
    pub(super) fn put(&mut self, s: Sample) {
        if self.ring.len() < DRIFT_SAMPLES_MAX {
            self.ring.push(s);
        } else if let Some(old) = self.ring.get_mut(self.next) {
            *old = s;
            self.next = (self.next + 1) % DRIFT_SAMPLES_MAX;
        }
    }

    /// The drift at `t_ns`, from the samples made before it: the median velocity, when there are
    /// enough and half agree with it.
    pub(super) fn drift(&self, t_ns: i64, work: &mut [Vec<f64>; 2]) -> Option<(f64, f64)> {
        let since = t_ns.saturating_sub(DRIFT_WINDOW_NS);
        let inside = |s: &&Sample| s.t_ns >= since && s.t_ns < t_ns;
        let [xs, ys] = work;
        xs.clear();
        ys.clear();
        for s in self.ring.iter().filter(inside) {
            xs.push(f64::from(s.vel.0));
            ys.push(f64::from(s.vel.1));
        }
        let n = xs.len();
        if n < DRIFT_PATHS_MIN {
            return None;
        }
        let m = (median(xs)?, median(ys)?);
        let near = self.ring.iter().filter(inside).filter(|s| {
            let (x, y) = (f64::from(s.vel.0) - m.0, f64::from(s.vel.1) - m.1);
            oa_math::hypot(x, y) < DRIFT_AGREE_MPS
        });
        (near.count() * 2 >= n).then_some(m)
    }
}

/// The median; the mean of the middle two of an even count.
pub(super) fn median(v: &mut [f64]) -> Option<f64> {
    let (n, mid) = (v.len(), v.len() / 2);
    if mid >= n {
        return None;
    }
    let (low, &mut high, _) = v.select_nth_unstable_by(mid, |a, b| oa_math::cmp_canon_f64(*a, *b));
    if n % 2 == 1 {
        return Some(high);
    }
    let below = low
        .iter()
        .copied()
        .max_by(|a, b| oa_math::cmp_canon_f64(*a, *b))?;
    Some((below + high) / 2.0)
}

/// Adds a plot to a path.
pub(super) fn join(p: &mut Path, spot: &Spot) {
    let h = secs(spot.t_ns.saturating_sub(p.last_t_ns));
    let at = (spot.x, spot.y);
    if p.count == 1 {
        let from = (f64::from(p.state[0]), f64::from(p.state[1]));
        Filter::start(from, at, h).keep(p);
    } else if p.count >= 2 {
        Filter::of(p).joined(h, at).0.keep(p);
    } else {
        p.state = [spot.x as f32, spot.y as f32, 0.0, 0.0];
    }
    p.dots.rotate_left(1);
    if let Some(d) = p.dots.last_mut() {
        *d = Dot {
            t_ms: t_ms(spot.t_ns),
            x: spot.x as f32,
            y: spot.y as f32,
        };
    }
    p.last_t_ns = spot.t_ns;
    p.count = p.count.saturating_add(1);
}
