//! The measured offset between two radars' fits, per radar pair (core, pure).
//!
//! **Window fit.** [`WinFit`] keeps one radar's plots of one track as running sums over two half
//! buckets (no plot list): counts, time, east, north, their products and squares, and the plot
//! covariance terms weighted by 1, t and t^2, so that a straight least-squares fit, its value at
//! any time, its covariance and its own chi-square are all read from the sums. A bucket fills to
//! half the window; then the older one is dropped, so the fit spans between half a window and a
//! whole one. A fit whose own chi-square is above the 1e-4 quantile is not straight (a turn) and
//! is refused ([`WinFit::eval`] gives `straight == false`).
//!
//! **Pair calibration.** [`PairCal`] is a recursive least squares in information form with
//! forgetting for the five parameters of `D = c + tau v + a_i r_i w_i - a_j r_j w_j`: the
//! difference `D` of radar i's and radar j's fitted positions of one aircraft (the same address)
//! at one time, in metres. `c` is the sensor offsets' difference, `tau` the clock offset
//! difference times the velocity, and `a` an azimuth bias times the range and the unit
//! perpendicular of the line of sight. The scatter left after the fit is measured from the sums
//! (never assumed): `s2` per axis. Nothing here reads a registration sigma or any truth.
//!
//! Bounded: fixed arrays only. A pair with fewer than [`CAL_MIN_REFS`] distinct addresses in the
//! last [`CAL_REF_WINDOW_NS`] is not calibrated and gives no prediction.

#![allow(clippy::indexing_slicing)]

use oa_ieee::sqrt;

/// Plots in the whole window (a named constant; the join reports 8, 15 and 25).
pub const WIN_PLOTS: usize = 25;
/// Plots a fit needs before it is read.
pub const WIN_MIN_PLOTS: u32 = 4;
/// Distinct addresses a pair needs in its last [`CAL_REF_WINDOW_NS`] to be calibrated.
pub const CAL_MIN_REFS: usize = 12;
/// References of the window that must have flown near the target's velocity, and how near
/// (as a fraction of their speed), for the offset to be predicted for it.
pub const CAL_VEL_COVER: usize = 3;
pub const CAL_VEL_TOL: f64 = 0.3;
/// Address slots a pair remembers.
pub const CAL_REF_SLOTS: usize = 16;
/// Age past which a reference no longer counts, ns (10 minutes).
pub const CAL_REF_WINDOW_NS: i64 = 600_000_000_000;
/// Time constant of forgetting, seconds.
pub const CAL_TAU_S: f64 = 300.0;
/// Least time between two updates of one pair from one address, ns.
pub const CAL_REF_PERIOD_NS: i64 = 20_000_000_000;
/// Floor of the measured scatter, metres squared per axis.
const S2_FLOOR: f64 = 2500.0;
/// The scale of the azimuth columns, metres (the parameter is the azimuth bias times this).
const AZ_SCALE_M: f64 = 1.0e5;
/// The 1e-4 two-sided normal quantile used for the chi-square limit.
const Z_1E4: f64 = 3.719;

/// The chi-square limit (1e-4 quantile) for `dof` degrees of freedom (the table to 6, Wilson-Hilferty above).
pub fn chi2_limit(dof: u32) -> f64 {
    match dof {
        1 => return 15.14,
        2 => return 18.42,
        3 => return 21.11,
        4 => return 23.51,
        5 => return 25.74,
        6 => return 27.86,
        _ => {}
    }
    let k = f64::from(dof.max(1));
    let a = 2.0 / (9.0 * k);
    let b = 1.0 - a + Z_1E4 * sqrt(a);
    k * b * b * b
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Bucket {
    n: u32,
    st: f64,
    stt: f64,
    sx: f64,
    sy: f64,
    stx: f64,
    sty: f64,
    sxx: f64,
    syy: f64,
    /// Plot covariance (ee, en, nn) summed with weights 1, t, t^2.
    c0: [f64; 3],
    c1: [f64; 3],
    c2: [f64; 3],
    tmin: f64,
    tmax: f64,
}

/// A fit read at one time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WinEval {
    pub pos: [f64; 2],
    /// Velocity, metres per second.
    pub vel: [f64; 2],
    /// Covariance of the fitted value `[ee, en, nn]`.
    pub cov: [f64; 3],
    pub n: u32,
    /// Both axes' own chi-square is within its limit.
    pub straight: bool,
}

/// One radar's plots on one track as sums over two half buckets. Times are seconds from the
/// record's own base; positions metres in the record's own frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WinFit {
    cur: Bucket,
    old: Bucket,
    half: u32,
    /// Plots ever added.
    pub total: u64,
}

impl WinFit {
    pub fn new(window: usize) -> Self {
        WinFit {
            cur: Bucket::default(),
            old: Bucket::default(),
            half: u32::try_from(window.div_ceil(2)).unwrap_or(13).max(2),
            total: 0,
        }
    }

    pub fn add(&mut self, t: f64, x: f64, y: f64, cov: [f64; 3]) {
        if self.cur.n >= self.half {
            self.old = self.cur;
            self.cur = Bucket::default();
        }
        let b = &mut self.cur;
        if b.n == 0 {
            b.tmin = t;
            b.tmax = t;
        }
        b.tmin = b.tmin.min(t);
        b.tmax = b.tmax.max(t);
        b.n += 1;
        b.st += t;
        b.stt += t * t;
        b.sx += x;
        b.sy += y;
        b.stx += t * x;
        b.sty += t * y;
        b.sxx += x * x;
        b.syy += y * y;
        for (k, c) in cov.iter().enumerate() {
            b.c0[k] += c;
            b.c1[k] += t * c;
            b.c2[k] += t * t * c;
        }
        self.total += 1;
    }

    /// Plots held now.
    pub fn len(&self) -> u32 {
        self.cur.n + self.old.n
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// First and last plot time held.
    pub fn span(&self) -> Option<(f64, f64)> {
        match (self.old.n > 0, self.cur.n > 0) {
            (true, true) => Some((
                self.old.tmin.min(self.cur.tmin),
                self.old.tmax.max(self.cur.tmax),
            )),
            (true, false) => Some((self.old.tmin, self.old.tmax)),
            (false, true) => Some((self.cur.tmin, self.cur.tmax)),
            _ => None,
        }
    }

    fn sum(&self) -> Bucket {
        let (a, b) = (&self.old, &self.cur);
        let mut s = Bucket {
            n: a.n + b.n,
            st: a.st + b.st,
            stt: a.stt + b.stt,
            sx: a.sx + b.sx,
            sy: a.sy + b.sy,
            stx: a.stx + b.stx,
            sty: a.sty + b.sty,
            sxx: a.sxx + b.sxx,
            syy: a.syy + b.syy,
            ..Bucket::default()
        };
        for k in 0..3 {
            s.c0[k] = a.c0[k] + b.c0[k];
            s.c1[k] = a.c1[k] + b.c1[k];
            s.c2[k] = a.c2[k] + b.c2[k];
        }
        s
    }

    /// The straight fit at time `tc`, `None` with fewer than [`WIN_MIN_PLOTS`] plots or no spread
    /// in time.
    pub fn eval(&self, tc: f64) -> Option<WinEval> {
        let s = self.sum();
        if s.n < WIN_MIN_PLOTS {
            return None;
        }
        let n = f64::from(s.n);
        let tbar = s.st / n;
        let stt = s.stt - s.st * s.st / n;
        if stt.is_nan() || stt <= 1.0e-6 {
            return None;
        }
        let sxt = s.stx - s.st * s.sx / n;
        let syt = s.sty - s.st * s.sy / n;
        let (vx, vy) = (sxt / stt, syt / stt);
        let pos = [s.sx / n + vx * (tc - tbar), s.sy / n + vy * (tc - tbar)];
        let beta = (tc - tbar) / stt;
        let alpha = 1.0 / n - beta * tbar;
        let mut cov = [0.0; 3];
        for (k, c) in cov.iter_mut().enumerate() {
            *c = alpha * alpha * s.c0[k] + 2.0 * alpha * beta * s.c1[k] + beta * beta * s.c2[k];
        }
        let ssx = s.sxx - s.sx * s.sx / n - sxt * sxt / stt;
        let ssy = s.syy - s.sy * s.sy / n - syt * syt / stt;
        let dof = s.n - 2;
        let (mx, my) = (s.c0[0] / n, s.c0[2] / n);
        let lim = chi2_limit(dof);
        let straight = mx > 0.0 && my > 0.0 && ssx <= lim * mx && ssy <= lim * my;
        (pos[0].is_finite() && cov[0] > 0.0 && cov[2] > 0.0).then_some(WinEval {
            pos,
            vel: [vx, vy],
            cov,
            n: s.n,
            straight,
        })
    }
}

/// One reference's contribution: the design rows and the observed offset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairObs {
    /// D = fit_i - fit_j, metres.
    pub d: [f64; 2],
    /// The two rows of the design (east, north) on the five scaled parameters.
    pub a: [[f64; 5]; 2],
}

/// Builds the design of an offset from the two fits' positions and velocities and the two radars'
/// positions, all in one frame (metres).
pub fn pair_obs(
    ei: &WinEval,
    ej: &WinEval,
    radar_i: [f64; 2],
    radar_j: [f64; 2],
) -> Option<PairObs> {
    let col = |e: &WinEval, r: [f64; 2]| {
        let (rx, ry) = (e.pos[0] - r[0], e.pos[1] - r[1]);
        let range = sqrt(rx * rx + ry * ry);
        (range > 1.0).then(|| [-ry / AZ_SCALE_M, rx / AZ_SCALE_M])
    };
    let ci = col(ei, radar_i)?;
    let cj = col(ej, radar_j)?;
    let v = [0.5 * (ei.vel[0] + ej.vel[0]), 0.5 * (ei.vel[1] + ej.vel[1])];
    Some(PairObs {
        d: [ei.pos[0] - ej.pos[0], ei.pos[1] - ej.pos[1]],
        a: [
            [1.0, 0.0, v[0], ci[0], -cj[0]],
            [0.0, 1.0, v[1], ci[1], -cj[1]],
        ],
    })
}

/// The prediction of an offset and the covariance it is tested against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Predicted {
    pub e: [f64; 2],
    /// `[ee, en, nn]` of `s2 (H L^-1 H' + I)`.
    pub s: [f64; 3],
    pub s2: f64,
}

/// The calibration of one radar pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairCal {
    info: [[f64; 5]; 5],
    eta: [f64; 5],
    yy: f64,
    /// Effective number of observations (each two equations).
    weight: f64,
    last_ns: i64,
    refs: [(u32, i64); CAL_REF_SLOTS],
    /// The velocity (m/s) each reference slot was taken at.
    vels: [[f64; 2]; CAL_REF_SLOTS],
}

impl Default for PairCal {
    fn default() -> Self {
        PairCal::new()
    }
}

impl PairCal {
    pub const fn new() -> Self {
        PairCal {
            info: [[0.0; 5]; 5],
            eta: [0.0; 5],
            yy: 0.0,
            weight: 0.0,
            last_ns: i64::MIN,
            refs: [(u32::MAX, i64::MIN); CAL_REF_SLOTS],
            vels: [[0.0; 2]; CAL_REF_SLOTS],
        }
    }

    /// Distinct addresses seen within the reference window of `now_ns`.
    pub fn refs(&self, now_ns: i64) -> usize {
        self.refs
            .iter()
            .filter(|(a, t)| *a != u32::MAX && now_ns.saturating_sub(*t) <= CAL_REF_WINDOW_NS)
            .count()
    }

    /// Whether at least [`CAL_VEL_COVER`] references of the window flew within
    /// [`CAL_VEL_TOL`] of `v` (the offset's clock term is `tau v`, and references that all fly
    /// one velocity cannot separate it from the sensor offset, so a target flying another
    /// velocity is an extrapolation the fit's own scatter does not show).
    pub fn covers(&self, now_ns: i64, v: [f64; 2]) -> bool {
        self.refs
            .iter()
            .zip(&self.vels)
            .filter(|((a, t), r)| {
                *a != u32::MAX && now_ns.saturating_sub(*t) <= CAL_REF_WINDOW_NS && {
                    let (dx, dy) = (v[0] - r[0], v[1] - r[1]);
                    let speed = sqrt(r[0] * r[0] + r[1] * r[1]);
                    sqrt(dx * dx + dy * dy) <= CAL_VEL_TOL * speed
                }
            })
            .count()
            >= CAL_VEL_COVER
    }

    pub fn calibrated(&self, now_ns: i64) -> bool {
        self.refs(now_ns) >= CAL_MIN_REFS
    }

    /// Takes one reference (address `addr`) at `now_ns`. At most one per address per
    /// [`CAL_REF_PERIOD_NS`]; returns whether it was taken.
    pub fn update(&mut self, now_ns: i64, addr: u32, o: &PairObs) -> bool {
        let slot = match self.refs.iter().position(|(a, _)| *a == addr) {
            Some(i) => i,
            None => self
                .refs
                .iter()
                .enumerate()
                .min_by_key(|(_, (a, t))| if *a == u32::MAX { i64::MIN } else { *t })
                .map_or(0, |(i, _)| i),
        };
        if self.refs[slot].0 == addr && now_ns.saturating_sub(self.refs[slot].1) < CAL_REF_PERIOD_NS
        {
            return false;
        }
        if self.last_ns != i64::MIN {
            let dt = (now_ns.saturating_sub(self.last_ns)) as f64 / 1.0e9;
            if dt > 0.0 {
                let f = oa_math::exp(-dt / CAL_TAU_S);
                for r in &mut self.info {
                    for v in r.iter_mut() {
                        *v *= f;
                    }
                }
                for v in &mut self.eta {
                    *v *= f;
                }
                self.yy *= f;
                self.weight *= f;
            }
        }
        for (row, y) in o.a.iter().zip(o.d) {
            for p in 0..5 {
                for q in 0..5 {
                    self.info[p][q] += row[p] * row[q];
                }
                self.eta[p] += row[p] * y;
            }
            self.yy += y * y;
        }
        self.weight += 1.0;
        self.last_ns = now_ns;
        self.refs[slot] = (addr, now_ns);
        self.vels[slot] = [o.a[0][2], o.a[1][2]];
        true
    }

    /// Predicts the offset `o` (its `d` is the observed one) and its covariance. `None` while
    /// not calibrated or when the fit is singular.
    pub fn predict(&self, now_ns: i64, o: &PairObs) -> Option<Predicted> {
        if !self.calibrated(now_ns)
            || self.weight * 2.0 <= 6.0
            || !self.covers(now_ns, [o.a[0][2], o.a[1][2]])
        {
            return None;
        }
        // Solve (info + ridge) [theta | H'] = [eta | rows].
        let mut m = [[0.0f64; 8]; 5];
        for (p, row) in m.iter_mut().enumerate() {
            row[..5].copy_from_slice(&self.info[p]);
            row[p] += 1.0e-6;
            row[5] = self.eta[p];
            row[6] = o.a[0][p];
            row[7] = o.a[1][p];
        }
        for c in 0..5 {
            let piv = (c..5).max_by(|&a, &b| m[a][c].abs().total_cmp(&m[b][c].abs()))?;
            if m[piv][c].abs().is_nan() || m[piv][c].abs() <= 1.0e-12 {
                return None;
            }
            m.swap(c, piv);
            for r in 0..5 {
                if r != c {
                    let k = m[r][c] / m[c][c];
                    for q in c..8 {
                        let v = m[c][q];
                        m[r][q] -= k * v;
                    }
                }
            }
        }
        let th: [f64; 5] = core::array::from_fn(|p| m[p][5] / m[p][p]);
        let hl: [[f64; 5]; 2] =
            core::array::from_fn(|r| core::array::from_fn(|p| m[p][6 + r] / m[p][p]));
        let ss = self.yy - (0..5).map(|p| self.eta[p] * th[p]).sum::<f64>();
        let s2 = (ss / (2.0 * self.weight - 5.0)).max(S2_FLOOR);
        let pred = |r: usize| (0..5).map(|p| o.a[r][p] * th[p]).sum::<f64>();
        let e = [o.d[0] - pred(0), o.d[1] - pred(1)];
        let hh = |r: usize, q: usize| (0..5).map(|p| o.a[q][p] * hl[r][p]).sum::<f64>();
        let s = [s2 * (hh(0, 0) + 1.0), s2 * hh(0, 1), s2 * (hh(1, 1) + 1.0)];
        s.iter()
            .all(|v| v.is_finite())
            .then_some(Predicted { e, s, s2 })
    }
}

/// `e' S^-1 e` and the bound `|e| + 3 sqrt(lmax S)` of a prediction.
pub fn test_stats(p: &Predicted) -> Option<(f64, f64, f64)> {
    let [a, b, c] = p.s;
    let det = a * c - b * b;
    if !(det > 0.0 && a > 0.0) {
        return None;
    }
    let t2 = (p.e[0] * p.e[0] * c - 2.0 * p.e[0] * p.e[1] * b + p.e[1] * p.e[1] * a) / det;
    let half = 0.5 * (a + c);
    let spread = sqrt(0.25 * (a - c) * (a - c) + b * b);
    let sig = sqrt(half + spread);
    let ue = sqrt(p.e[0] * p.e[0] + p.e[1] * p.e[1]);
    Some((t2, ue + 3.0 * sig, 3.0 * sig))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn lcg(s: &mut u64) -> f64 {
        *s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*s >> 11) as f64) / ((1u64 << 53) as f64)
    }

    #[test]
    fn a_straight_line_is_read_back_and_a_turn_is_not_straight() {
        let mut w = WinFit::new(25);
        for k in 0..25 {
            let t = f64::from(k) * 12.0;
            w.add(t, 100.0 + 200.0 * t, -50.0 + 10.0 * t, [100.0, 0.0, 100.0]);
        }
        let e = w.eval(150.0).unwrap();
        assert!((e.pos[0] - (100.0 + 200.0 * 150.0)).abs() < 1e-3);
        assert!((e.vel[1] - 10.0).abs() < 1e-6);
        assert!(e.straight);
        assert!(w.len() >= 13 && w.len() <= 25);
        let mut c = WinFit::new(25);
        for k in 0..25 {
            let t = f64::from(k) * 12.0;
            c.add(t, 100.0 * t + 0.5 * t * t * 0.1, 0.0, [100.0, 0.0, 100.0]);
        }
        assert!(!c.eval(150.0).unwrap().straight);
    }

    #[test]
    fn five_parameters_are_recovered_and_the_scatter_is_measured() {
        let mut cal = PairCal::new();
        let mut s = 7u64;
        let (ri, rj) = ([-100_000.0, 0.0], [0.0, -120_000.0]);
        for k in 0..60u32 {
            let pos = [
                (lcg(&mut s) - 0.5) * 20_000.0,
                (lcg(&mut s) - 0.5) * 20_000.0,
            ];
            let vel = [100.0 + 100.0 * lcg(&mut s), -80.0 * lcg(&mut s)];
            let mk = |p: [f64; 2], n: f64| WinEval {
                pos: [p[0] + n, p[1] - n],
                vel,
                cov: [1.0, 0.0, 1.0],
                n: 25,
                straight: true,
            };
            let ei = mk(pos, 0.0);
            let ej = mk(pos, 0.0);
            let mut o = pair_obs(&ei, &ej, ri, rj).unwrap();
            let truth = [30.0, -20.0, 1.5, 4.0e-4 * 1.0e5, -2.0e-4 * 1.0e5];
            for r in 0..2 {
                o.d[r] =
                    (0..5).map(|p| o.a[r][p] * truth[p]).sum::<f64>() + (lcg(&mut s) - 0.5) * 20.0;
            }
            cal.update(i64::from(k) * 30_000_000_000, 0x100 + k, &o);
        }
        let now = 59 * 30_000_000_000;
        assert!(cal.calibrated(now));
        let pos = [1000.0, 2000.0];
        let e = WinEval {
            pos,
            vel: [150.0, -20.0],
            cov: [1.0, 0.0, 1.0],
            n: 25,
            straight: true,
        };
        let mut o = pair_obs(&e, &e, ri, rj).unwrap();
        let truth = [30.0, -20.0, 1.5, 4.0e-4 * 1.0e5, -2.0e-4 * 1.0e5];
        for r in 0..2 {
            o.d[r] = (0..5).map(|p| o.a[r][p] * truth[p]).sum::<f64>();
        }
        let p = cal.predict(now, &o).unwrap();
        assert!(p.e[0].abs() < 20.0 && p.e[1].abs() < 20.0, "{:?}", p.e);
        assert!(p.s2 >= S2_FLOOR);
    }

    #[test]
    fn a_target_flying_another_velocity_than_the_references_is_not_predicted() {
        // Derivation: twelve references all fly east at 100 m/s, so the clock term cannot be told
        // from the sensor offset. A target east at 100 m/s is predicted; one north at 100 m/s
        // (a difference of 141 m/s, over 0.3 of 100) and one east at 140 m/s (40 over 30) are not;
        // one east at 125 m/s (25 under 30) is.
        let mut cal = PairCal::new();
        let mk = |v: [f64; 2], y: f64| {
            let e = WinEval {
                pos: [0.0, y],
                vel: v,
                cov: [1.0, 0.0, 1.0],
                n: 25,
                straight: true,
            };
            pair_obs(&e, &e, [-1e5, 0.0], [0.0, -1e5]).unwrap()
        };
        for k in 0..14u32 {
            let o = mk([100.0, 0.0], 5000.0 + 700.0 * f64::from(k));
            cal.update(i64::from(k) * 30_000_000_000, k, &o);
        }
        let now = 14 * 30_000_000_000;
        assert!(cal.predict(now, &mk([100.0, 0.0], 6000.0)).is_some());
        assert!(cal.predict(now, &mk([125.0, 0.0], 6000.0)).is_some());
        assert!(cal.predict(now, &mk([140.0, 0.0], 6000.0)).is_none());
        assert!(cal.predict(now, &mk([0.0, 100.0], 6000.0)).is_none());
    }

    #[test]
    fn fewer_than_twelve_addresses_is_not_calibrated() {
        let mut cal = PairCal::new();
        let e = WinEval {
            pos: [0.0, 5000.0],
            vel: [100.0, 0.0],
            cov: [1.0, 0.0, 1.0],
            n: 25,
            straight: true,
        };
        let o = pair_obs(&e, &e, [-1e5, 0.0], [0.0, -1e5]).unwrap();
        for k in 0..11u32 {
            cal.update(i64::from(k) * 30_000_000_000, k, &o);
        }
        assert!(cal.predict(300_000_000_000, &o).is_none());
        // The same address twice within the period is taken once.
        assert!(!cal.update(300_000_000_001, 10, &o));
    }

    #[test]
    fn the_chi_square_limit_matches_the_table_where_it_has_one() {
        assert!((chi2_limit(2) - 18.42).abs() < 1e-9);
        // Wilson-Hilferty at 7 degrees of freedom against the table value 29.88.
        assert!((chi2_limit(7) - 29.88).abs() < 0.8);
        assert!(chi2_limit(23) > 50.0);
    }
}
