//! Round 4b: conflict alert on the tracker's tracks against the same alert on true states, over
//! five geometries the straight, level round 4 (`alert.rs`) leaves out.
//!
//! Measurement only. The five families, each for radar-only, ADS-B and mixed pairs and for new and
//! settled tracks:
//! * `turn`: aircraft 1 turns at the standard rate (3 deg/s) or half of it (1.5 deg/s) through
//!   90 degrees, into conflict (the turn ends 45 s before the closest approach, which is then 0 NM)
//!   or out of it (it starts 50 s before the point where its straight path would have met aircraft
//!   0, and ends in whatever miss that leaves);
//! * `climb`: aircraft 1 climbs or descends at 500, 1,500 or 3,000 ft/min, crossing the level of
//!   aircraft 0 at the closest approach (1 NM), or levelling off at it 500 ft or 1,500 ft away;
//! * `dropout`: every source loses aircraft 1 for 1, 2 or 4 radar scans (12 s each) ending 0, 12 or
//!   36 s before the closest approach (1 NM, same level);
//! * `vertical`: level aircraft 0, 500, 900, 1,000, 1,100 and 2,000 ft apart (and 0), 1 NM apart
//!   horizontally at the closest approach;
//! * `horizontal`: level and same altitude, passing 5.5, 6, 7 and 8 NM apart.
//!
//! # The true path, by formula
//!
//! `oa_track::synth_truth::state_at`: heading `h`, turn rate `w` (rad/s) and speed `s` constant in
//! a segment; with `w != 0`, `e += s/w (cos h - cos h1)`, `n += s/w (sin h1 - sin h)`, `h1 = h + w dt`;
//! with `w == 0`, `e += s sin h dt`, `n += s cos h dt`; altitude changes by `vrate/60 dt`. Both
//! aircraft are placed so that, with the manoeuvres applied, they are at the origin at the nominal
//! closest-approach time; aircraft 1 is then shifted along the line joining them at their closest
//! approach until the horizontal miss equals the design (iterated, `solve_miss`), and its altitude
//! shifted so that the vertical separation at that moment equals the design.
//!
//! # Minimum separation
//!
//! `sep` finds the horizontal minimum and the vertical separation then, and the smallest of
//! `max(h / 9,260 m, v / 1,000 ft)` over the whole path: a pair violates when that is below 1,
//! that is, when some single moment has both inside the minimum. `min_separation_matches_design`
//! recomputes it by a brute-force 0.01 s grid and compares it with the design. The closest
//! approach of the pair, `tc`, is the moment of that smallest value.
//!
//! The true-state reference carries each aircraft's true vertical rate (round 4 level pairs
//! carry 0, which is the true rate there). The gate is round 4's: where the reference warns, the
//! tracker's tracks must warn, and not more than 10 s later.

use super::alert::{draw_motion, lead, quant, run_geo, Geo, PairOut, ANGLES, LATE_S, TAIL_S};
use super::*;

#[path = "vgate_study.rs"]
mod vgate_study;

const H_MIN_M: f64 = 9260.0;
const V_MIN_FT: f64 = 1000.0;
const SEEDS_REPORT: u64 = 10;
const SEEDS_GATE: u64 = 6;
const SCAN_S: f64 = 12.0;
const GRID_S: f64 = 0.1;
/// Seconds after the nominal closest approach that the paths run.
const SPAN_AFTER_S: f64 = 130.0;
/// The run, for the minimum: from 150 s before to this many seconds after the nominal closest
/// approach. A pair whose closest approach lies after it is judged on the run.
const WINDOW_AFTER_S: f64 = 100.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fam {
    Turn,
    Climb,
    Dropout,
    Vertical,
    Horizontal,
}

const FAMS: [Fam; 5] = [
    Fam::Turn,
    Fam::Climb,
    Fam::Dropout,
    Fam::Vertical,
    Fam::Horizontal,
];

impl Fam {
    fn name(self) -> &'static str {
        match self {
            Fam::Turn => "turn",
            Fam::Climb => "climb_descent",
            Fam::Dropout => "dropout",
            Fam::Vertical => "vertical_miss",
            Fam::Horizontal => "horizontal_pass",
        }
    }
}

/// One manoeuvre of aircraft 1: start relative to the nominal closest approach, duration, turn
/// rate (deg/s) and vertical rate (ft/min). Plain data.
#[derive(Clone, Copy)]
struct Ev {
    start: f64,
    dur: f64,
    turn: f64,
    vr: f64,
}

/// One geometry of a family. Plain data.
#[derive(Clone)]
struct Var {
    fam: Fam,
    name: String,
    /// Designed horizontal miss, m (not used with `straight_anchor`).
    d_m: f64,
    /// Designed vertical separation at the horizontal closest approach, ft.
    v_ft: f64,
    evs: Vec<Ev>,
    /// Aircraft 1 is placed so that its path without the turn passes through aircraft 0's point.
    straight_anchor: bool,
    /// (seconds before the nominal closest approach the dropout ends, length in s).
    drop: Option<(f64, f64)>,
    /// Whether the design says the pair violates the minimum; `None` where it is a result.
    expect_viol: Option<bool>,
}

fn var(fam: Fam, name: String, d_nm: f64, v_ft: f64, expect: Option<bool>) -> Var {
    Var {
        fam,
        name,
        d_m: d_nm * NM_M,
        v_ft,
        evs: Vec::new(),
        straight_anchor: false,
        drop: None,
        expect_viol: expect,
    }
}

fn turn_vars() -> Vec<Var> {
    let mut v = Vec::new();
    for (rn, rate) in [("std", 3.0), ("half", 1.5)] {
        let dur = 90.0 / rate;
        let mut into = var(Fam::Turn, format!("into_{rn}"), 0.0, 0.0, Some(true));
        into.evs.push(Ev {
            start: -45.0 - dur,
            dur,
            turn: rate,
            vr: 0.0,
        });
        let mut out = var(Fam::Turn, format!("out_{rn}"), 0.0, 0.0, None);
        out.straight_anchor = true;
        out.evs.push(Ev {
            start: -50.0,
            dur,
            turn: rate,
            vr: 0.0,
        });
        v.push(into);
        v.push(out);
    }
    v
}

fn climb_vars() -> Vec<Var> {
    let mut v = Vec::new();
    for rate in [500.0, 1500.0, 3000.0] {
        for (mode, off) in [("cross", 0.0), ("level500", 500.0), ("level1500", 1500.0)] {
            let mut x = var(
                Fam::Climb,
                format!("{mode}_{rate:.0}fpm"),
                1.0,
                off,
                Some(off < V_MIN_FT),
            );
            let dur = if mode == "cross" { 400.0 } else { 90.0 };
            x.evs.push(Ev {
                start: -90.0,
                dur,
                turn: 0.0,
                vr: rate,
            });
            v.push(x);
        }
    }
    v
}

fn dropout_vars() -> Vec<Var> {
    let mut v = Vec::new();
    for scans in [1.0, 2.0, 4.0] {
        for back in [0.0, 12.0, 36.0] {
            let mut x = var(
                Fam::Dropout,
                format!("{scans:.0}scan_end{back:.0}s"),
                1.0,
                0.0,
                Some(true),
            );
            x.drop = Some((back, scans * SCAN_S));
            v.push(x);
        }
    }
    v
}

fn vertical_vars() -> Vec<Var> {
    [0.0, 500.0, 900.0, 1000.0, 1100.0, 2000.0]
        .iter()
        .map(|&z| {
            var(
                Fam::Vertical,
                format!("{z:.0}ft"),
                1.0,
                z,
                Some(z < V_MIN_FT),
            )
        })
        .collect()
}

fn horizontal_vars() -> Vec<Var> {
    [5.5, 6.0, 7.0, 8.0]
        .iter()
        .map(|&d| var(Fam::Horizontal, format!("{d}NM"), d, 0.0, Some(false)))
        .collect()
}

fn vars_of(f: Fam) -> Vec<Var> {
    match f {
        Fam::Turn => turn_vars(),
        Fam::Climb => climb_vars(),
        Fam::Dropout => dropout_vars(),
        Fam::Vertical => vertical_vars(),
        Fam::Horizontal => horizontal_vars(),
    }
}

/// One cell: a geometry, a source mix and a track age. Plain data.
#[derive(Clone)]
struct Case {
    var: Var,
    vi: usize,
    src: usize,
    new: bool,
    /// Radars seeing both aircraft, scans 4 s apart (`make_sites`).
    radars: usize,
}

impl Case {
    fn name(&self) -> String {
        format!(
            "{}/{} {} {}",
            self.var.fam.name(),
            self.var.name,
            SRC[self.src],
            if self.new { "new" } else { "settled" }
        ) + if self.radars == 2 { " 2radars" } else { "" }
    }
    fn scn(&self) -> Scn {
        Scn {
            name: "geom",
            id: 60 + self.src as u64,
            radars: self.radars,
            adsb: self.src > 0,
            mixed: self.src == 2,
            paired: false,
        }
    }
}

const SRC: [&str; 3] = ["radar_only", "adsb", "mixed"];

fn cases_of(f: Fam) -> Vec<Case> {
    let mut v = Vec::new();
    for (vi, x) in vars_of(f).into_iter().enumerate() {
        for src in 0..3 {
            for new in [false, true] {
                v.push(Case {
                    var: x.clone(),
                    vi,
                    src,
                    new,
                    radars: 1,
                });
            }
        }
    }
    v
}

fn seed_of(f: Fam, c: &Case, k: u64) -> u64 {
    let fi = FAMS.iter().position(|&x| x == f).unwrap_or(0) as u64;
    1_000_000 * (fi + 1)
        + 500_000 * (c.radars as u64 - 1)
        + 10_000 * c.vi as u64
        + 1_000 * (2 * c.src as u64 + u64::from(c.new))
        + k
}

// ---------------------------------------------------------------- geometry

fn script(t0: f64, tc: f64, tend: f64, evs: &[Ev], sign: (f64, f64)) -> Vec<Seg> {
    let mut segs = Vec::new();
    let mut cur = t0;
    for e in evs {
        let s = tc + e.start;
        if s > cur {
            segs.push(sg(s - cur, 0.0, 0.0));
        }
        let end = (s + e.dur).min(tend);
        segs.push(sg(end - s, sign.0 * e.turn, sign.1 * e.vr));
        cur = end;
    }
    if tend > cur {
        segs.push(sg(tend - cur, 0.0, 0.0));
    }
    segs
}

fn traj(addr: u32, t0: f64, head: f64, speed: f64, alt: f64, segs: Vec<Seg>) -> Traj {
    Traj {
        addr,
        t0_s: t0,
        x0: 0.0,
        y0: 0.0,
        heading_deg: head,
        speed_mps: speed,
        alt_ft: alt,
        segs,
    }
}

fn at(tj: &Traj, t: f64) -> oa_track::synth_truth::State {
    state_at(tj, (t - tj.t0_s).clamp(0.0, duration_s(tj)))
}

/// Moves the path so that it is at the origin at `tc`.
fn anchor(tj: &mut Traj, tc: f64) {
    let p = at(tj, tc);
    tj.x0 -= p.e;
    tj.y0 -= p.n;
}

/// Horizontal closest approach of the two paths over `[lo, hi]`: coarse grid then a bisection on
/// the neighbours. Returns (time, miss in m, east and north of aircraft 1 from aircraft 0).
fn min_h(a: &Traj, b: &Traj, lo: f64, hi: f64) -> (f64, f64, (f64, f64)) {
    let d = |t: f64| {
        let (p, q) = (at(a, t), at(b, t));
        (q.e - p.e, q.n - p.n)
    };
    let mut best = (lo, f64::INFINITY);
    let mut t = lo;
    while t <= hi {
        let r = d(t);
        let h = r.0.hypot(r.1);
        if h < best.1 {
            best = (t, h);
        }
        t += GRID_S;
    }
    let (mut x, mut y) = ((best.0 - GRID_S).max(lo), (best.0 + GRID_S).min(hi));
    for _ in 0..60 {
        let (m1, m2) = (x + (y - x) / 3.0, y - (y - x) / 3.0);
        let (r1, r2) = (d(m1), d(m2));
        if r1.0.hypot(r1.1) < r2.0.hypot(r2.1) {
            y = m2;
        } else {
            x = m1;
        }
    }
    let tm = 0.5 * (x + y);
    let r = d(tm);
    (tm, r.0.hypot(r.1), r)
}

/// Shifts aircraft 1 along the line joining the aircraft at their closest approach until the
/// miss is `d_m` (within 0.01 m).
fn solve_miss(a: &Traj, b: &mut Traj, tc: f64, d_m: f64, side: f64) {
    let (va, vb) = (at(a, tc), at(b, tc));
    let (rx, ry) = (vb.ve - va.ve, vb.vn - va.vn);
    let n = rx.hypot(ry).max(1e-9);
    let u0 = (-ry / n * side, rx / n * side);
    b.x0 += u0.0 * d_m;
    b.y0 += u0.1 * d_m;
    for _ in 0..40 {
        let (_, h, r) = min_h(a, b, tc - 150.0, tc + WINDOW_AFTER_S);
        let err = d_m - h;
        if err.abs() < 0.01 {
            break;
        }
        let u = if h > 1e-6 { (r.0 / h, r.1 / h) } else { u0 };
        b.x0 += u.0 * err;
        b.y0 += u.1 * err;
    }
}

/// The pair's separation over the whole path.
struct Sep {
    /// Horizontal minimum, m, the moment of it and the vertical separation then, ft.
    h_min: f64,
    t_h: f64,
    v_at_h: f64,
    /// Smallest of `max(h / 9,260, v / 1,000)` and the moment of it.
    m_min: f64,
    t_m: f64,
}

fn sep(a: &Traj, b: &Traj, lo: f64, hi: f64, step: f64) -> Sep {
    let mut s = Sep {
        h_min: f64::INFINITY,
        t_h: lo,
        v_at_h: f64::NAN,
        m_min: f64::INFINITY,
        t_m: lo,
    };
    let mut t = lo;
    while t <= hi {
        let (p, q) = (at(a, t), at(b, t));
        let h = (q.e - p.e).hypot(q.n - p.n);
        let v = (q.alt_ft - p.alt_ft).abs();
        if h < s.h_min {
            (s.h_min, s.t_h, s.v_at_h) = (h, t, v);
        }
        let m = (h / H_MIN_M).max(v / V_MIN_FT);
        if m < s.m_min {
            (s.m_min, s.t_m) = (m, t);
        }
        t += step;
    }
    s
}

fn radars_ok(trajs: &[Traj], xy: &[(f64, f64)], lo: f64, hi: f64) -> bool {
    let mut t = lo;
    while t <= hi {
        for tj in trajs {
            let p = at(tj, t);
            if xy
                .iter()
                .any(|r| !(25_000.0..=300_000.0).contains(&(p.e - r.0).hypot(p.n - r.1)))
            {
                return false;
            }
        }
        t += 10.0;
    }
    true
}

fn draw_xy(rng: &mut Rng, trajs: &[Traj], lo: f64, hi: f64, n: usize) -> Vec<(f64, f64)> {
    let mut xy = Vec::new();
    for _ in 0..200 {
        let (b, r) = (360.0 * rng.unit(), 40_000.0 + 60_000.0 * rng.unit());
        let (s, c) = b.to_radians().sin_cos();
        xy = vec![(r * s, r * c)];
        if n == 2 {
            let (b2, r2) = (
                b + 60.0 + 240.0 * rng.unit(),
                40_000.0 + 60_000.0 * rng.unit(),
            );
            let (s2, c2) = b2.to_radians().sin_cos();
            xy.push((r2 * s2, r2 * c2));
        }
        if radars_ok(trajs, &xy, lo, hi) {
            break;
        }
    }
    xy
}

/// A built pair and what its true path does.
struct Built {
    geo: Geo,
    sep: Sep,
    viol: bool,
}

fn build(c: &Case, seed: u64, k: u64) -> Built {
    let mut rng = Rng::from_stream(seed, 61, 0);
    let (tc0, t0) = if c.new { (400.0, 190.0) } else { (500.0, 20.0) };
    let tend = tc0 + SPAN_AFTER_S;
    let m = draw_motion(&mut rng, ANGLES[(k % 3) as usize], 0.0);
    let side = sgn(&mut rng);
    let sign = (sgn(&mut rng), sgn(&mut rng));
    let alt0 = 20_000.0 + 500.0 * rng.unit();
    let vsign = if c.var.evs.iter().any(|e| e.vr != 0.0) {
        -sign.1
    } else {
        sgn(&mut rng)
    };
    let s0 = vec![sg(tend - t0, 0.0, 0.0)];
    let s1 = script(t0, tc0, tend, &c.var.evs, sign);
    let mut a = traj(ADDR0, t0, m.head[0], m.speed[0], alt0, s0);
    let mut b = traj(ADDR0 + 1, t0, m.head[1], m.speed[1], alt0, s1.clone());
    anchor(&mut a, tc0);
    if c.var.straight_anchor {
        b.segs = script(t0, tc0, tend, &[], sign);
        anchor(&mut b, tc0);
        b.segs = s1;
    } else {
        anchor(&mut b, tc0);
        solve_miss(&a, &mut b, tc0, c.var.d_m, side);
    }
    let (th, _, _) = min_h(&a, &b, tc0 - 150.0, tc0 + WINDOW_AFTER_S);
    b.alt_ft += at(&a, th).alt_ft + vsign * c.var.v_ft - at(&b, th).alt_ft;
    let sp = sep(&a, &b, tc0 - 150.0, tc0 + WINDOW_AFTER_S, GRID_S);
    let trajs = vec![a, b];
    let xy = draw_xy(&mut rng, &trajs, t0, tc0 + (TAIL_S as f64), c.radars);
    let drops = vec![
        None,
        c.var.drop.map(|(back, len)| (tc0 - back - len, tc0 - back)),
    ];
    let end_s = ((sp.t_m + (TAIL_S as f64)).ceil()).min(tend - 5.0) as i64;
    Built {
        viol: sp.m_min < 1.0,
        geo: Geo {
            trajs,
            xy,
            tc_s: sp.t_m,
            end_s,
            drops,
        },
        sep: sp,
    }
}

// ---------------------------------------------------------------- running

/// The outcome of one pair. Plain data.
struct Rec {
    case: Case,
    seed: u64,
    angle: f64,
    viol: bool,
    h_min: f64,
    v_at_h: f64,
    out: PairOut,
}

impl Rec {
    fn at_run_end(&self) -> bool {
        let tc0 = if self.case.new { 400.0 } else { 500.0 };
        self.out.tc_s >= tc0 + WINDOW_AFTER_S - 2.0
    }
    fn real_lead(&self) -> Option<f64> {
        lead(&self.out.real, self.out.tc_s)
    }
    fn ref_lead(&self) -> Option<f64> {
        lead(&self.out.refr, self.out.tc_s)
    }
    /// Seconds the tracker's first warning came after the reference's; positive is later.
    fn lateness(&self) -> Option<f64> {
        Some(self.ref_lead()? - self.real_lead()?)
    }
    /// The gate: where the reference warns, the tracker's tracks warn, and not more than
    /// `LATE_S` later.
    fn gate_fails(&self) -> bool {
        self.viol && self.ref_lead().is_some() && self.lateness().is_none_or(|l| l > LATE_S)
    }
}

fn run_case(c: &Case, k: u64) -> Result<Rec, String> {
    let seed = seed_of(c.var.fam, c, k);
    let b = build(c, seed, k);
    let out = run_geo(&b.geo, &c.scn(), false, seed).map_err(|e| format!("{}: {e}", c.name()))?;
    Ok(Rec {
        case: c.clone(),
        seed,
        angle: ANGLES[(k % 3) as usize],
        viol: b.viol,
        h_min: b.sep.h_min,
        v_at_h: b.sep.v_at_h,
        out,
    })
}

fn run_family(f: Fam, seeds: u64) -> Vec<Rec> {
    run_family_r(f, seeds, 1)
}

fn run_family_r(f: Fam, seeds: u64, radars: usize) -> Vec<Rec> {
    let mut v = Vec::new();
    for mut c in cases_of(f) {
        c.radars = radars;
        for k in 0..seeds {
            v.push(run_case(&c, k).unwrap_or_else(|e| panic!("{e}")));
        }
    }
    v
}

// ---------------------------------------------------------------- report

fn q(v: &[f64], p: f64) -> String {
    if v.is_empty() {
        "-".into()
    } else {
        format!("{:.0}", quant(v, p))
    }
}

fn row(recs: &[&Rec]) -> String {
    let viol: Vec<&&Rec> = recs.iter().filter(|r| r.viol).collect();
    let clear: Vec<&&Rec> = recs.iter().filter(|r| !r.viol).collect();
    let warn_ref = viol.iter().filter(|r| r.ref_lead().is_some()).count();
    let warn_real = viol.iter().filter(|r| r.real_lead().is_some()).count();
    let missed = viol.iter().filter(|r| r.real_lead().is_none()).count();
    let missed_ref_warned = viol
        .iter()
        .filter(|r| r.ref_lead().is_some() && r.real_lead().is_none())
        .count();
    let late: Vec<f64> = viol.iter().filter_map(|r| r.lateness()).collect();
    let only: Vec<&&&Rec> = clear
        .iter()
        .filter(|r| !r.out.real.is_empty() && r.out.refr.is_empty())
        .collect();
    let dur: Vec<f64> = only
        .iter()
        .flat_map(|r| r.out.real.iter().map(|a| a.1 - a.0))
        .collect();
    let both = clear
        .iter()
        .filter(|r| !r.out.real.is_empty() && !r.out.refr.is_empty())
        .count();
    let ref_only = clear
        .iter()
        .filter(|r| r.out.real.is_empty() && !r.out.refr.is_empty())
        .count();
    format!(
        "{:>5} {:>5} {:>6} {:>6} {:>7} {:>8} {:>7} | {:>5} {:>7} {:>8} {:>7} {:>6} {:>7} {:>7}",
        recs.len(),
        viol.len(),
        warn_ref,
        warn_real,
        missed,
        missed_ref_warned,
        format!(
            "{}/{}",
            q(&late, 0.5),
            if late.is_empty() {
                "-".to_string()
            } else {
                format!(
                    "{:.0}",
                    late.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                )
            }
        ),
        clear.len(),
        both,
        ref_only,
        only.len(),
        dur.len(),
        q(&dur, 0.5),
        q(&dur, 1.0),
    )
}

const HEAD: &str = "family/source/age                          pairs  viol  w_true w_track  missed miss_rw late_med/worst | clear both_alert true_only trk_only  alerts dur_med dur_max";

fn report_family(f: Fam, tag: &str, recs: &[Rec]) -> String {
    let mut s = String::new();
    for (src, sname) in SRC.iter().enumerate() {
        for new in [false, true] {
            let p: Vec<&Rec> = recs
                .iter()
                .filter(|r| r.case.src == src && r.case.new == new)
                .collect();
            s += &format!(
                "{:<42}{}\n",
                format!(
                    "{}{tag} {} {}",
                    f.name(),
                    sname,
                    if new { "new" } else { "settled" }
                ),
                row(&p)
            );
        }
    }
    s
}

fn failing(recs: &[Rec]) -> String {
    let mut s = String::new();
    for r in recs.iter().filter(|r| r.gate_fails()) {
        let what = match (r.real_lead(), r.ref_lead()) {
            (None, Some(rl)) => format!("MISSED: tracker never warned before the closest approach; true states warned {rl:.0} s ahead"),
            (Some(a), Some(b)) => format!("LATE {:.0} s: tracker warned {a:.0} s ahead, true states {b:.0} s ahead", b - a),
            _ => String::new(),
        };
        s += &format!(
            "  seed={} {} angle={:.0} true h_min={:.0} m v_at_h={:.0} ft tc={:.1} s: {what}\n",
            r.seed,
            r.case.name(),
            r.angle,
            r.h_min,
            r.v_at_h,
            r.out.tc_s
        );
    }
    s
}

fn lateness_gate(f: Fam, recs: &[Rec]) {
    let bad = failing(recs);
    assert!(bad.is_empty(), "{} gate failed:\n{bad}", f.name());
    let worst = recs
        .iter()
        .filter(|r| r.viol)
        .filter_map(Rec::lateness)
        .fold(f64::NEG_INFINITY, f64::max);
    println!("{}: worst lateness {worst:.0} s", f.name());
}

#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn alert_geometry_report() {
    let mut s = String::from("######## round 4b: conflict alert on other geometries ########\n");
    s += &format!(
        "settings as round 4; {SEEDS_REPORT} pairs per geometry, source and age; a pair violates when one moment has horizontal < 9,260 m and vertical < 1,000 ft on the true path\n  w_true = violating pairs the true states warn of by the closest approach; w_track = the tracker's tracks; missed = violating pairs the tracker's tracks never warned of; miss_rw = missed where the true states warned; late = tracker's first warning after the true states', s (median/worst, over pairs both warned); clear = non-violating pairs; both_alert = clear pairs both alert on; true_only = clear pairs only the true states alert on; trk_only = clear pairs only the tracker's tracks alert on, alerts = their number, dur = their length in s\n"
    );
    s += &format!("{HEAD}\n");
    let mut fails = String::new();
    let mut edge = Vec::new();
    for f in FAMS {
        let recs = run_family(f, SEEDS_REPORT);
        edge.extend(recs.iter().filter(|r| r.at_run_end()).map(|r| r.seed));
        s += &report_family(f, "", &recs);
        fails += &failing(&recs);
    }
    s += "== turn and climb_descent again, each aircraft seen by two radars with scans 4 s apart ==\n";
    for f in [Fam::Turn, Fam::Climb] {
        let recs = run_family_r(f, SEEDS_REPORT, 2);
        s += &report_family(f, " 2radars", &recs);
        let bad = recs.iter().filter(|r| r.gate_fails()).count();
        s += &format!(
            "  {} 2radars gate failures: {bad} of {}\n",
            f.name(),
            recs.iter().filter(|r| r.viol).count()
        );
    }
    s += &format!(
        "pairs whose closest approach is within 2 s of the end of the run (still closing; judged on the run): {} seeds {edge:?}\n",
        edge.len()
    );
    s += &format!(
        "== gate failures (real warning missing or more than {LATE_S:.0} s after the true states') ==\n{}",
        if fails.is_empty() { "  none\n".into() } else { fails }
    );
    println!("{s}");
}

// ---------------------------------------------------------------- tests

// The gate of round 4 as a normal test for each family where it holds. `turn` and `climb_descent`
// do not hold (tracker warnings more than 10 s after the true states'), so they are measured in
// the ignored report only, with their failing cases listed there.

#[test]
fn gate_dropout() {
    lateness_gate(Fam::Dropout, &run_family(Fam::Dropout, SEEDS_GATE));
}

#[test]
fn gate_vertical_miss() {
    lateness_gate(Fam::Vertical, &run_family(Fam::Vertical, SEEDS_GATE));
}

/// Every pass here is outside the minimum, so no pair violates and the gate holds trivially; the
/// test checks that, and that the table has no violating pair to hide.
#[test]
fn gate_horizontal_pass() {
    let recs = run_family(Fam::Horizontal, SEEDS_GATE);
    assert!(recs.iter().all(|r| !r.viol));
    lateness_gate(Fam::Horizontal, &recs);
}

#[test]
fn min_separation_matches_design() {
    for f in FAMS {
        for c in cases_of(f).into_iter().filter(|c| c.src == 0) {
            for k in 0..SEEDS_GATE {
                let seed = seed_of(f, &c, k);
                let b = build(&c, seed, k);
                let (a, t) = (&b.geo.trajs[0], &b.geo.trajs[1]);
                let tc0 = if c.new { 400.0 } else { 500.0 };
                // Brute force on a 0.01 s grid around the solver's answer, a different search (the solver's
                // own grid is 0.1 s, so it may sit a few metres above the fine minimum).
                let fine = sep(
                    a,
                    t,
                    b.sep.t_h - 2.0,
                    (b.sep.t_h + 2.0).min(tc0 + WINDOW_AFTER_S),
                    0.01,
                );
                let all = sep(a, t, tc0 - 150.0, tc0 + WINDOW_AFTER_S, 0.05);
                assert!(
                    fine.h_min <= b.sep.h_min + 0.01 && b.sep.h_min - fine.h_min < 5.0,
                    "{} k{k} fine {:.2} at {:.2} coarse {:.2} at {:.2}",
                    c.name(),
                    fine.h_min,
                    fine.t_h,
                    b.sep.h_min,
                    b.sep.t_h
                );
                assert!(
                    all.h_min >= fine.h_min - 0.5,
                    "{} fine {:.1} at {:.2} all {:.1} at {:.2}",
                    c.name(),
                    fine.h_min,
                    fine.t_h,
                    all.h_min,
                    all.t_h
                );
                if !c.var.straight_anchor {
                    assert!(
                        (fine.h_min - c.var.d_m).abs() < 0.5,
                        "{} h {}",
                        c.name(),
                        fine.h_min
                    );
                }
                assert!(
                    (fine.v_at_h - c.var.v_ft).abs() < 0.5,
                    "{} v {} design {}",
                    c.name(),
                    fine.v_at_h,
                    c.var.v_ft
                );
                if let Some(e) = c.var.expect_viol {
                    assert_eq!(b.viol, e, "{} m_min {}", c.name(), b.sep.m_min);
                }
                assert_eq!(b.viol, all.m_min < 1.0, "{}", c.name());
            }
        }
    }
}

#[path = "alert_geoms_cause.rs"]
mod cause;
