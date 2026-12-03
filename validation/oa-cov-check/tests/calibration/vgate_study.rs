//! The vertical-gate study (`FusionConfig::vgate_study`, variants 1 to 4 against the design, 0).
//! Measurement only; nothing here turns a variant on.
//!
//! * `vgate_benefit_report`: the alert families `climb_descent`, `turn` and `vertical_miss` of
//!   `alert_geoms` (radar only, new and settled tracks, one and two radars), each variant on the
//!   same seeds: lateness, misses, tracker-only alerts, seconds with two tracks for one aircraft
//!   and seconds with the best altitude of an aircraft's tracks more than 300 ft wrong.
//! * `vgate_harm_report`: synthetic worlds of two to four aircraft at different altitudes close
//!   together horizontally (crossing, parallel, one climbing through the other's level, one
//!   overtaking), with the same code, different codes or none, 12 s and 4.8 s scans, one and two
//!   radars, plot dropouts and garbled altitudes. Every world is made once from its seed and given
//!   to the five variants, so the comparison is paired. Per run: plots given to a track whose
//!   plots mostly belong to another aircraft (`wrong`), changes of aircraft within one track's
//!   plots (`swaps`), seconds an aircraft that is tracked and still has plots has no track whose
//!   last plot was its own (`hidden`), times it falls from tracked to untracked (`lost`), seconds
//!   with two tracks of its own (`dup`) and seconds the best altitude among its tracks is more
//!   than 300 ft wrong (`alt`). Everything here is synthetic.

use super::alert::{PairOut, CODES, FORENSICS, VGATE};
use super::*;
use std::sync::atomic::Ordering as AO;

const VARIANTS_N: usize = 6;
const CODE_NAMES: [&str; 3] = ["none", "same", "diff"];
const STUDY_VARIANTS: [u8; 4] = [0, 2, 3, 5];

/// Written straight to stderr, which the test harness does not capture, so a lane run that times
/// out still shows what finished.
fn emit(s: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{s}");
}
const ALT_BAD_FT: f64 = 300.0;

// ---------------------------------------------------------------- benefit

#[derive(Default, Clone)]
struct Acc {
    pairs: usize,
    viol: usize,
    late: Vec<f64>,
    over10: usize,
    missed: usize,
    trk_only: usize,
    two_s: u64,
    alt_s: u64,
    worst_two: (u64, u64),
    worst_alt: (u64, u64),
    worst_late: (f64, u64),
}

fn extras(geo: &Geo, out: &PairOut) -> (u64, u64) {
    let frame = frame_new(39.0, -98.0);
    let mut by: BTreeMap<(i64, usize), Vec<&OutRow>> = BTreeMap::new();
    for (sec, k, r) in &out.trace {
        if let Some(k) = k {
            by.entry((*sec, *k)).or_default().push(r);
        }
    }
    let (mut two, mut wrong) = (0, 0);
    for (k, tj) in geo.trajs.iter().enumerate() {
        for sec in 1..=geo.end_s {
            let Some(rows) = by.get(&(sec, k)) else {
                continue;
            };
            if rows.len() >= 2 {
                two += 1;
            }
            let Some(tr) = truth_at(&frame, tj, sec as f64) else {
                continue;
            };
            let best = rows
                .iter()
                .filter(|r| r.flags & O_HAS_ALT != 0)
                .map(|r| (f64::from(r.alt_ft) - tr.alt_ft).abs())
                .fold(f64::INFINITY, f64::min);
            if best.is_finite() && best > ALT_BAD_FT {
                wrong += 1;
            }
        }
    }
    (two, wrong)
}

fn benefit_run(f: Fam, radars: usize, ks: std::ops::Range<u64>) -> Acc {
    let mut a = Acc::default();
    for mut c in cases_of(f).into_iter().filter(|c| c.src == 0) {
        c.radars = radars;
        for k in ks.clone() {
            let seed = seed_of(f, &c, k);
            let b = build(&c, seed, k);
            let out = run_geo(&b.geo, &c.scn(), false, seed).unwrap_or_else(|e| panic!("{e}"));
            let (two, wrong) = extras(&b.geo, &out);
            let r = Rec {
                case: c.clone(),
                seed,
                angle: ANGLES[(k % 3) as usize],
                viol: b.viol,
                h_min: b.sep.h_min,
                v_at_h: b.sep.v_at_h,
                out,
            };
            a.pairs += 1;
            a.two_s += two;
            a.alt_s += wrong;
            if two > a.worst_two.0 {
                a.worst_two = (two, seed);
            }
            if wrong > a.worst_alt.0 {
                a.worst_alt = (wrong, seed);
            }
            if r.viol {
                a.viol += 1;
                if let Some(l) = r.lateness() {
                    a.late.push(l);
                    if l > a.worst_late.0 {
                        a.worst_late = (l, seed);
                    }
                }
                if r.real_lead().is_none() {
                    a.missed += 1;
                }
                if r.gate_fails() {
                    a.over10 += 1;
                }
            } else if !r.out.real.is_empty() && r.out.refr.is_empty() {
                a.trk_only += 1;
            }
        }
    }
    a
}

fn benefit_line(a: &Acc) -> String {
    format!(
        "pairs {:>4} viol {:>4} late_med {:>5} late_worst {:>5.0}(seed {}) over10 {:>3} missed {:>3} trk_only {:>3} two_trk_s {:>5}(worst {} seed {}) alt>300_s {:>5}(worst {} seed {})",
        a.pairs,
        a.viol,
        super::q(&a.late, 0.5),
        a.worst_late.0.max(0.0),
        a.worst_late.1,
        a.over10,
        a.missed,
        a.trk_only,
        a.two_s,
        a.worst_two.0,
        a.worst_two.1,
        a.alt_s,
        a.worst_alt.0,
        a.worst_alt.1,
    )
}

fn benefit_all() {
    let seeds = env_u64("VG_SEEDS", 20);
    let mut s = format!(
        "######## vgate study, benefit: alert families, radar only, seeds k=0..{seeds} per geometry, source and age; by the Mode 3/A codes on the plots ########\n"
    );
    for codes in 0..3u8 {
        CODES.store(codes, AO::Relaxed);
        for v in STUDY_VARIANTS {
            VGATE.store(v, AO::Relaxed);
            for (f, radars) in [
                (Fam::Climb, 1),
                (Fam::Climb, 2),
                (Fam::Turn, 1),
                (Fam::Turn, 2),
                (Fam::Vertical, 1),
            ] {
                let a = benefit_run(f, radars, 0..seeds);
                emit(&format!(
                    "codes {:<4} v{v} {:<14} {}r  {}",
                    CODE_NAMES[codes as usize],
                    f.name(),
                    radars,
                    benefit_line(&a)
                ));
            }
        }
    }
    VGATE.store(0, AO::Relaxed);
    CODES.store(0, AO::Relaxed);
    s.clear();
}

// ---------------------------------------------------------------- lateness parts

/// One late climb split along the time from the reference alert to the tracker's: the reference
/// alert before the manoeuvre (`pre`), the wait for the first plot after it (`wait`), from that
/// plot to the first second a track of the aircraft is within 300 ft of the true altitude
/// (`alt`, where plots the gates refuse and a second track's start show), from there to the
/// first second a track holds half the true climb rate (`rate`, the filter converging), and from
/// there to conflict alert's first alert (`ca`, its prediction and persistence). The parts are
/// clamped to run in that order and between the reference's alert and the tracker's, so they add
/// up to the lateness.
#[derive(Clone, Default)]
struct Parts {
    seed: u64,
    late: f64,
    pre: f64,
    wait: f64,
    alt: f64,
    rate: f64,
    ca: f64,
    /// Plot actions (see `action_label`) of the aircraft's plots in the `alt` stretch.
    acts: BTreeMap<&'static str, u64>,
    /// Pairs the vertical pre-gate rejected in the seconds of the `alt` stretch.
    pre_gate: u64,
    /// The aircraft's held rate against the true rate (ratio, 0 for none) at its first three
    /// plots from the moment the altitude is right.
    rate_at_plots: Vec<f64>,
}

fn action_label(a: u8) -> &'static str {
    use oa_track::fusion::{
        FORENSIC_APPLIED, FORENSIC_DEFERRED, FORENSIC_HELD, FORENSIC_INIT, FORENSIC_MISMATCH,
        FORENSIC_REFUSED, FORENSIC_UNASSIGNED,
    };
    match a {
        FORENSIC_APPLIED => "applied",
        FORENSIC_HELD => "held (ambiguous)",
        FORENSIC_UNASSIGNED => "no pair in the gates (vertical or horizontal)",
        FORENSIC_REFUSED => "refused (prediction or conversion)",
        FORENSIC_MISMATCH => "hard-gate mismatch",
        FORENSIC_DEFERRED => "deferred (graph incomplete)",
        FORENSIC_INIT => "started or fed a candidate",
        _ => "other",
    }
}

fn parts_of(r: &Rec, geo: &Geo) -> Option<Parts> {
    let tj = geo.trajs.get(1)?;
    let tc = r.out.tc_s;
    let t_ref = tc - r.ref_lead()?;
    let t_real = tc - r.real_lead()?;
    let tc0 = if r.case.new { 400.0 } else { 500.0 };
    let t_m = tc0 + r.case.var.evs.first()?.start;
    let frame = frame_new(39.0, -98.0);
    let mut by: BTreeMap<i64, Vec<&OutRow>> = BTreeMap::new();
    for (sec, k, row) in &r.out.trace {
        if *k == Some(1) {
            by.entry(*sec).or_default().push(row);
        }
    }
    let p0 = t_ref.max(t_m);
    let mut plot_t: Vec<f64> = r
        .out
        .plots
        .iter()
        .filter(|p| p.1 == ADDR0 + 1 && p.0 > t_m)
        .map(|p| p.0)
        .collect();
    plot_t.sort_by(|a, b| a.total_cmp(b));
    let t1 = plot_t.first().copied().unwrap_or(t_real);
    let first_sec = |ok: &dyn Fn(&OutRow, &oa_track::synth_truth::State) -> bool, from: f64| {
        let mut sec = from.ceil() as i64;
        while (sec as f64) < t_m + 200.0 {
            if let Some(rows) = by.get(&sec) {
                let tr = at(tj, sec as f64);
                if rows.iter().any(|row| ok(row, &tr)) {
                    return Some(sec as f64);
                }
            }
            sec += 1;
        }
        None
    };
    let alt_ok = |row: &OutRow, tr: &oa_track::synth_truth::State| {
        row.flags & O_HAS_ALT != 0 && (f64::from(row.alt_ft) - tr.alt_ft).abs() < ALT_BAD_FT
    };
    let rate_ok = |row: &OutRow, tr: &oa_track::synth_truth::State| {
        tr.vrate_fpm != 0.0
            && f64::from(row.vrate_fpm) * tr.vrate_fpm.signum() >= 0.5 * tr.vrate_fpm.abs()
    };
    let t_alt = first_sec(&|row, tr| alt_ok(row, tr), t1).unwrap_or(t_real);
    let t_rate = first_sec(&|row, tr| alt_ok(row, tr) && rate_ok(row, tr), t_alt).unwrap_or(t_real);
    let _ = &frame;
    let lo = t_ref.min(t_real);
    let p1 = t1.clamp(p0, t_real.max(p0));
    let p2 = t_alt.clamp(p1, t_real.max(p1));
    let p3 = t_rate.clamp(p2, t_real.max(p2));
    let mut acts: BTreeMap<&'static str, u64> = BTreeMap::new();
    for f in &r.out.forensic {
        if f.1 == ADDR0 + 1 && f.0 >= t1 - 0.001 && f.0 <= p2 + 1.0 {
            *acts.entry(action_label(f.2)).or_default() += 1;
        }
    }
    let pre_gate: u64 = r
        .out
        .stat_rows
        .windows(2)
        .filter(|w| w[1].0 as f64 >= t1.floor() && (w[1].0 as f64) <= p2.ceil())
        .map(|w| w[1].5.saturating_sub(w[0].5))
        .sum();
    let rate_at_plots: Vec<f64> = plot_t
        .iter()
        .filter(|&&t| t >= p2)
        .take(3)
        .map(|&t| {
            let sec = t.floor() as i64;
            let tr = at(tj, t);
            by.get(&sec)
                .into_iter()
                .flatten()
                .filter(|row| alt_ok(row, &tr))
                .map(|row| f64::from(row.vrate_fpm) / tr.vrate_fpm)
                .fold(0.0, f64::max)
        })
        .collect();
    Some(Parts {
        seed: r.seed,
        late: t_real - t_ref,
        pre: (t_m - lo).max(0.0).min((t_real - t_ref).max(0.0)),
        wait: p1 - p0,
        alt: p2 - p1,
        rate: p3 - p2,
        ca: t_real - p3,
        acts,
        pre_gate,
        rate_at_plots,
    })
}

fn col(v: &[Parts], f: fn(&Parts) -> f64) -> String {
    let x: Vec<f64> = v.iter().map(f).collect();
    let w = x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    format!("{:>6.1} / {:>5.1}", super::super::alert::quant(&x, 0.5), w)
}

/// The benefit and lateness reports share process-wide switches, so one test runs them in turn.
#[test]
#[ignore = "report for the lane workflow"]
fn vgate_bl_report() {
    benefit_all();
    lateness_all();
}

fn lateness_all() {
    let seeds = env_u64("VG_SEEDS", 20);
    FORENSICS.store(true, AO::Relaxed);
    let mut s = String::from(
        "######## vgate study, lateness parts of the 40 latest radar-only climbs (median / worst, s) ########
",
    );
    for (codes, v) in [
        (1u8, 0u8),
        (1, 2),
        (1, 3),
        (1, 5),
        (2, 0),
        (2, 2),
        (2, 3),
        (2, 5),
        (0, 0),
        (0, 3),
    ] {
        CODES.store(codes, AO::Relaxed);
        VGATE.store(v, AO::Relaxed);
        let mut all = Vec::new();
        for radars in [1, 2] {
            for mut c in cases_of(Fam::Climb).into_iter().filter(|c| c.src == 0) {
                c.radars = radars;
                for k in 0..seeds {
                    let seed = seed_of(Fam::Climb, &c, k);
                    let b = build(&c, seed, k);
                    let out =
                        run_geo(&b.geo, &c.scn(), false, seed).unwrap_or_else(|e| panic!("{e}"));
                    let r = Rec {
                        case: c.clone(),
                        seed,
                        angle: ANGLES[(k % 3) as usize],
                        viol: b.viol,
                        h_min: b.sep.h_min,
                        v_at_h: b.sep.v_at_h,
                        out,
                    };
                    if r.viol {
                        if let Some(p) = parts_of(&r, &b.geo) {
                            all.push(p);
                        }
                    }
                }
            }
        }
        all.sort_by(|a, b| b.late.total_cmp(&a.late));
        all.truncate(40);
        s += &format!(
            "-- variant {v}: {} climbs, lateness {} \n",
            all.len(),
            col(&all, |p| p.late)
        );
        for (n, f) in [
            (
                "reference alert before the manoeuvre",
                (|p: &Parts| p.pre) as fn(&Parts) -> f64,
            ),
            ("wait for the first plot after it", |p| p.wait),
            ("first plot to altitude right (gates, second track)", |p| {
                p.alt
            }),
            ("altitude right to half the true rate (filter)", |p| p.rate),
            ("rate right to the alert (conflict alert)", |p| p.ca),
        ] {
            s += &format!("   {n:<52} {}\n", col(&all, f));
        }
        let mut acts: BTreeMap<&str, u64> = BTreeMap::new();
        for p in &all {
            for (k, n) in &p.acts {
                *acts.entry(k).or_default() += n;
            }
        }
        s += &format!(
            "   plots of the aircraft in the first-plot-to-altitude stretch, by what the fusion did: {acts:?}\n   vertical pre-gate pairs rejected in those seconds (all aircraft): {}\n",
            all.iter().map(|p| p.pre_gate).sum::<u64>()
        );
        let rr: Vec<f64> = all
            .iter()
            .flat_map(|p| p.rate_at_plots.iter().copied())
            .collect();
        s += &format!(
            "   held climb rate / true rate at the first three plots after the altitude is right: median {:.2}, p10 {:.2}\n   worst: seed {} lateness {:.0}\n",
            super::super::alert::quant(&rr, 0.5),
            super::super::alert::quant(&rr, 0.1),
            all.first().map_or(0, |p| p.seed),
            all.first().map_or(0.0, |p| p.late)
        );
    }
    VGATE.store(0, AO::Relaxed);
    CODES.store(0, AO::Relaxed);
    FORENSICS.store(false, AO::Relaxed);
    emit(&s);
}

// ---------------------------------------------------------------- harm worlds

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Crossing,
    Parallel,
    ClimbThrough,
    Overtake,
}

const KINDS: [Kind; 4] = [
    Kind::Crossing,
    Kind::Parallel,
    Kind::ClimbThrough,
    Kind::Overtake,
];

#[derive(Clone, Copy, Debug)]
struct HCell {
    kind: Kind,
    n: usize,
    /// 0 the same code, 1 different codes, 2 none.
    codes: u8,
    period_s: f64,
    radars: usize,
    drop: f64,
    garble: f64,
}

impl HCell {
    fn name(&self) -> String {
        format!(
            "{:?} n{} code{} scan{} r{} drop{:.0} garble{:.0}",
            self.kind,
            self.n,
            ["same", "diff", "none"][self.codes as usize],
            self.period_s,
            self.radars,
            self.drop * 100.0,
            self.garble * 100.0
        )
    }
    fn id(&self) -> u64 {
        let k = KINDS.iter().position(|&x| x == self.kind).unwrap_or(0) as u64;
        k + 4 * (self.n as u64)
            + 32 * u64::from(self.codes)
            + 128 * u64::from(self.period_s < 6.0)
            + 256 * (self.radars as u64)
            + 1024 * ((self.drop * 10.0).round() as u64)
            + 8192 * ((self.garble * 100.0).round() as u64)
    }
}

const TC_S: f64 = 180.0;
const END_S: i64 = 330;

fn world_trajs(c: &HCell, seed: u64) -> Vec<Traj> {
    let mut rng = Rng::from_stream(seed, 7700 + c.id(), 0);
    let d_m = (0.2 + 2.8 * rng.unit()) * NM_M;
    let v_ft = 500.0 + 1_500.0 * rng.unit();
    let h0 = 360.0 * rng.unit();
    let s0 = 200.0 + 50.0 * rng.unit();
    let alt0 = 20_000.0 + 500.0 * rng.unit();
    // The meeting point, 60 to 90 km from the first radar.
    let (px, py) = (45_000.0 + 20_000.0 * rng.unit(), 40_000.0 * rng.unit());
    let mut v = Vec::new();
    for j in 0..c.n {
        let side = if j % 2 == 1 { 1.0 } else { -1.0 };
        let rank = j.div_ceil(2) as f64;
        let (head, speed, lateral, alt) = if j == 0 {
            (h0, s0, 0.0, alt0)
        } else {
            let lat = side * d_m * rank;
            match c.kind {
                Kind::Crossing => {
                    let ang = 30.0 + 120.0 * rng.unit();
                    (
                        (h0 + side * ang).rem_euclid(360.0),
                        s0 + 20.0 * (rng.unit() - 0.5),
                        lat,
                        alt0 - side * v_ft * rank,
                    )
                }
                Kind::Parallel => (
                    (h0 + 2.0 * (rng.unit() - 0.5)).rem_euclid(360.0),
                    s0 + 6.0 * (rng.unit() - 0.5),
                    lat,
                    alt0 - side * v_ft * rank,
                ),
                Kind::ClimbThrough => (
                    (h0 + side * (rng.unit() * 60.0)).rem_euclid(360.0),
                    s0 + 10.0 * (rng.unit() - 0.5),
                    lat,
                    alt0 - v_ft * rank,
                ),
                Kind::Overtake => (
                    h0,
                    s0 + 20.0 + 12.0 * (j as f64 - 1.0),
                    lat,
                    alt0 - side * v_ft * rank,
                ),
            }
        };
        // Where it is at TC_S: the meeting point plus the lateral offset across the first
        // aircraft's track.
        let (sh0, ch0) = h0.to_radians().sin_cos();
        let (mx, my) = (px + lateral * ch0, py - lateral * sh0);
        let (sh, ch) = head.to_radians().sin_cos();
        let segs = if c.kind == Kind::ClimbThrough && j == 1 {
            let vr = 1_500.0 + 1_500.0 * rng.unit();
            let half = v_ft / vr * 60.0;
            vec![
                sg(TC_S - half, 0.0, 0.0),
                sg(2.0 * half, 0.0, vr),
                sg(400.0, 0.0, 0.0),
            ]
        } else {
            vec![sg(400.0, 0.0, 0.0)]
        };
        v.push(Traj {
            addr: ADDR0 + j as u32,
            t0_s: 0.0,
            x0: mx - speed * sh * TC_S,
            y0: my - speed * ch * TC_S,
            heading_deg: head,
            speed_mps: speed,
            alt_ft: alt,
            segs,
        });
    }
    v
}

fn code_of(c: &HCell, j: usize) -> u16 {
    match c.codes {
        0 => 0o2345,
        1 => 0o2000 + 0o111 * (j as u16 + 1),
        _ => NONE_CODE,
    }
}

fn world_plots(
    c: &HCell,
    seed: u64,
    frame: &Frame,
    sites: &[RadarSite],
    trajs: &[Traj],
) -> Vec<Vec<RadarPlot>> {
    sites
        .iter()
        .enumerate()
        .map(|(si, site)| {
            let mut rng = Rng::from_stream(seed, 7800 + c.id(), si as u64);
            let g = radar_geom(site);
            let mut v = Vec::new();
            for (j, tj) in trajs.iter().enumerate() {
                let mut k = 0;
                loop {
                    let base = site.epoch_ns + k * site.period_ns;
                    k += 1;
                    if base > END_S * NS {
                        break;
                    }
                    let Some(t0) = truth_at(frame, tj, base as f64 / 1e9) else {
                        continue;
                    };
                    let (_, az0) = polar_of(&g, t0.lat, t0.lon, t0.alt_ft * FT_M);
                    let t_ns = base + (az0 / 360.0 * site.period_ns as f64) as i64;
                    if t_ns <= 0 || t_ns >= END_S * NS {
                        continue;
                    }
                    let Some(tr) = truth_at(frame, tj, t_ns as f64 / 1e9) else {
                        continue;
                    };
                    let (rho, az) = polar_of(&g, tr.lat, tr.lon, tr.alt_ft * FT_M);
                    // The draws are taken whether or not the plot is kept, so a dropout rate
                    // changes only which plots exist.
                    let (keep, garbled, off) = (rng.unit(), rng.unit(), rng.unit());
                    let (nr, na) = (rng.normal(), rng.normal());
                    if !(MIN_RANGE_M..=MAX_RANGE_M).contains(&rho) || keep < c.drop {
                        continue;
                    }
                    let alt = if garbled < c.garble {
                        tr.alt_ft + 6_000.0 * (off - 0.5) * 2.0
                    } else {
                        tr.alt_ft
                    };
                    v.push(RadarPlot {
                        time_ns: t_ns,
                        range_m: rho + SIGMA_RANGE_M * nr,
                        az_deg: (az + SIGMA_AZ_DEG * na).rem_euclid(360.0),
                        alt_ft: ((alt / 100.0).round() * 100.0) as i32,
                        addr: NO_ADDR,
                        label: tj.addr,
                        mode_a: code_of(c, j),
                    });
                }
            }
            v.sort_by_key(|p| p.time_ns);
            v
        })
        .collect()
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Harm {
    wrong: u64,
    swaps: u64,
    hidden: u64,
    lost: u64,
    dup: u64,
    alt: u64,
}

impl Harm {
    fn add(&mut self, o: &Harm) {
        self.wrong += o.wrong;
        self.swaps += o.swaps;
        self.hidden += o.hidden;
        self.lost += o.lost;
        self.dup += o.dup;
        self.alt += o.alt;
    }
    fn key(&self) -> [u64; 6] {
        [
            self.wrong,
            self.swaps,
            self.hidden,
            self.lost,
            self.dup,
            self.alt,
        ]
    }
}

fn run_variant(
    vg: u8,
    frame: &Frame,
    sites: &[RadarSite],
    trajs: &[Traj],
    plots: &[Vec<RadarPlot>],
) -> Result<Harm, String> {
    let base = oa_track::TrackerConfig { ..DEFAULT_CONFIG };
    let mut cfg = fusion_config(fusion_tracker_config(&base, sites));
    cfg.log_assign = true;
    cfg.registration = true;
    cfg.vgate_study = vg;
    let mut f = fusion_new(&cfg, sites).map_err(|e| format!("{e}"))?;
    let mut out = output_new(1 << 16);
    let mut next = vec![0usize; plots.len()];
    for sec in 1..=END_S {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let from = next[si];
            let mut to = from;
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > from {
                fusion_plots(&mut f, si, &list[from..to]);
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
    }
    if out.overflow != 0 {
        return Err("output rows lost".into());
    }
    let log = fusion_assign_log(&f);
    let mut h = Harm::default();
    // Plots of each key, in time order.
    let mut per_key: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..log.key.len() {
        per_key
            .entry(log.key[i])
            .or_default()
            .push((log.t_ns[i], log.label[i]));
    }
    for v in per_key.values_mut() {
        v.sort_unstable();
        let mut counts: BTreeMap<u32, u64> = BTreeMap::new();
        for &(_, l) in v.iter() {
            *counts.entry(l).or_default() += 1;
        }
        let top = counts.values().copied().max().unwrap_or(0);
        h.wrong += v.len() as u64 - top;
        h.swaps += v.windows(2).filter(|w| w[0].1 != w[1].1).count() as u64;
    }
    let label_at = |key: u32, t: i64| -> Option<u32> {
        let v = per_key.get(&key)?;
        let pos = v.partition_point(|&(tt, _)| tt <= t);
        v.get(pos.saturating_sub(1)).map(|x| x.1)
    };
    // Rows of each aircraft's tracks, by second.
    let mut own: Vec<BTreeMap<i64, BTreeMap<u32, f64>>> = vec![BTreeMap::new(); trajs.len()];
    for i in 0..out.t_ns.len() {
        let t = out.t_ns[i];
        let sec = -(-t).div_euclid(NS);
        let Some(l) = label_at(out.addr[i], t) else {
            continue;
        };
        let Some(j) = ac_index(l) else { continue };
        let alt = if out.flags[i] & O_HAS_ALT != 0 {
            f64::from(out.alt_ft[i])
        } else {
            f64::NAN
        };
        if let Some(m) = own.get_mut(j) {
            m.entry(sec).or_default().insert(out.addr[i], alt);
        }
    }
    let last_plot: Vec<i64> = (0..trajs.len())
        .map(|j| {
            plots
                .iter()
                .flatten()
                .filter(|p| p.label == ADDR0 + j as u32)
                .map(|p| p.time_ns / NS)
                .max()
                .unwrap_or(0)
        })
        .collect();
    for (j, tj) in trajs.iter().enumerate() {
        let Some(m) = own.get(j) else { continue };
        let Some(&first) = m.keys().next() else {
            continue;
        };
        let mut was = false;
        for sec in first..=last_plot[j].min(END_S) {
            let rows = m.get(&sec);
            let has = rows.is_some_and(|r| !r.is_empty());
            if !has {
                h.hidden += 1;
                if was {
                    h.lost += 1;
                }
            }
            was = has;
            if let Some(r) = rows {
                if r.len() >= 2 {
                    h.dup += 1;
                }
                if let Some(tr) = truth_at(frame, tj, sec as f64) {
                    let best = r
                        .values()
                        .filter(|a| a.is_finite())
                        .map(|a| (a - tr.alt_ft).abs())
                        .fold(f64::INFINITY, f64::min);
                    if best.is_finite() && best > ALT_BAD_FT {
                        h.alt += 1;
                    }
                }
            }
        }
    }
    Ok(h)
}

/// One world through the five variants.
fn run_world(c: &HCell, seed: u64) -> Result<[Harm; VARIANTS_N], String> {
    let frame = frame_new(39.0, -98.0);
    let xy: Vec<(f64, f64)> = [(0.0, 0.0), (-30_000.0, 70_000.0)]
        .into_iter()
        .take(c.radars)
        .collect();
    let mut sites = make_sites(&frame, &xy, AltMode::Base);
    for s in &mut sites {
        s.period_ns = (c.period_s * 1e9) as i64;
        s.epoch_ns %= s.period_ns;
    }
    let trajs = world_trajs(c, seed);
    let plots = world_plots(c, seed, &frame, &sites, &trajs);
    let mut r = [Harm::default(); VARIANTS_N];
    for (v, slot) in r.iter_mut().enumerate() {
        *slot = run_variant(v as u8, &frame, &sites, &trajs, &plots)?;
    }
    Ok(r)
}

fn all_cells(garble: f64) -> Vec<HCell> {
    let mut v = Vec::new();
    for kind in KINDS {
        for n in [2, 4] {
            for codes in 0..3 {
                for period_s in [12.0, 4.8] {
                    for radars in [1, 2] {
                        for drop in [0.0, 0.1, 0.3] {
                            v.push(HCell {
                                kind,
                                n,
                                codes,
                                period_s,
                                radars,
                                drop,
                                garble,
                            });
                        }
                    }
                }
            }
        }
    }
    v
}

#[derive(Default, Clone)]
struct CellRes {
    sum: [Harm; VARIANTS_N],
    /// Worst single world of each variant for each of the six measures: (value, seed).
    worst: [[(u64, u64); 6]; VARIANTS_N],
    seeds: u64,
}

fn run_cell(c: &HCell, seeds: std::ops::Range<u64>) -> CellRes {
    let mut res = CellRes::default();
    for seed in seeds {
        let r = run_world(c, seed).unwrap_or_else(|e| panic!("{}: {e}", c.name()));
        res.seeds += 1;
        for (v, h) in r.iter().enumerate() {
            res.sum[v].add(h);
            for (m, x) in h.key().into_iter().enumerate() {
                if x > res.worst[v][m].0 {
                    res.worst[v][m] = (x, seed);
                }
            }
        }
    }
    res
}

fn par_cells(cells: &[HCell], seeds: std::ops::Range<u64>) -> Vec<CellRes> {
    let threads = 2;
    let mut out: Vec<Option<CellRes>> = vec![None; cells.len()];
    let chunks: Vec<(usize, &[HCell])> = {
        let per = cells.len().div_ceil(threads).max(1);
        cells
            .chunks(per)
            .enumerate()
            .map(|(i, c)| (i * per, c))
            .collect()
    };
    let parts: Vec<Vec<(usize, CellRes)>> = std::thread::scope(|sc| {
        let hs: Vec<_> = chunks
            .iter()
            .map(|&(start, cs)| {
                let seeds = seeds.clone();
                sc.spawn(move || {
                    cs.iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let r = run_cell(c, seeds.clone());
                            let line = (0..VARIANTS_N)
                                .map(|v| format!("v{v}{:?}", r.sum[v].key()))
                                .collect::<Vec<_>>()
                                .join(" ");
                            emit(&format!("CELL {} seeds {}: {line}", c.name(), r.seeds));
                            (start + i, r)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for p in parts {
        for (i, r) in p {
            out[i] = Some(r);
        }
    }
    out.into_iter().map(Option::unwrap_or_default).collect()
}

const MEASURES: [&str; 6] = ["wrong", "swaps", "hidden_s", "lost", "dup_s", "alt_s"];

fn table(title: &str, cells: &[HCell], res: &[CellRes], pick: &dyn Fn(&HCell) -> String) -> String {
    let mut groups: BTreeMap<String, [Harm; VARIANTS_N]> = BTreeMap::new();
    let mut seeds: BTreeMap<String, u64> = BTreeMap::new();
    for (c, r) in cells.iter().zip(res) {
        let g = groups.entry(pick(c)).or_default();
        for (slot, h) in g.iter_mut().zip(&r.sum) {
            slot.add(h);
        }
        *seeds.entry(pick(c)).or_default() += r.seeds;
    }
    let mut s = format!("== {title} ==\n");
    for (g, h) in &groups {
        s += &format!("{g:<28} worlds {:>6}\n", seeds[g]);
        for (v, x) in h.iter().enumerate() {
            s += &format!(
                "   v{v}: {}\n",
                MEASURES
                    .iter()
                    .zip(x.key())
                    .map(|(n, k)| format!("{n} {k:>6}"))
                    .collect::<Vec<_>>()
                    .join("  ")
            );
        }
    }
    s
}

fn env_u64(name: &str, d: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

#[test]
#[ignore = "report: run with --ignored --nocapture; VG_SCREEN, VG_FULL, VG_GARBLE (percent), VG_KIND"]
fn vgate_harm_report() {
    let kind = std::env::var("VG_KIND").ok().and_then(|k| k.parse().ok());
    harm_report(
        kind,
        env_u64("VG_GARBLE", 0) as f64 / 100.0,
        env_u64("VG_SCREEN", 20),
        env_u64("VG_FULL", 200),
    );
}

macro_rules! harm_lane {
    ($name:ident, $kind:expr, $garble:expr) => {
        #[test]
        #[ignore = "report for the lane workflow: 20 screening seeds, 200 more where a variant differs"]
        fn $name() {
            harm_report(Some($kind), $garble, 20, 200);
        }
    };
}
harm_lane!(vgate_harm_k0_crossing, 0, 0.0);
harm_lane!(vgate_harm_k1_parallel, 1, 0.0);
harm_lane!(vgate_harm_k2_climb_through, 2, 0.0);
harm_lane!(vgate_harm_k3_overtake, 3, 0.0);
harm_lane!(vgate_garble1_climb_through, 2, 0.01);
harm_lane!(vgate_garble5_climb_through, 2, 0.05);

fn harm_report(kind: Option<usize>, garble: f64, screen: u64, full: u64) {
    let mut cells = all_cells(garble);
    if let Some(k) = kind {
        cells.retain(|c| KINDS.get(k) == Some(&c.kind));
    }
    let t0 = std::time::Instant::now();
    let mut s = format!(
        "######## vgate study, harm: {} cells, screening seeds 0..{screen}, full seeds 1000..{} for cells where any variant differs from 0, garble {:.0}% ########\n",
        cells.len(),
        1000 + full,
        garble * 100.0
    );
    let scr = par_cells(&cells, 0..screen);
    s += &format!("screening done in {:.0} s\n", t0.elapsed().as_secs_f64());
    s += &table("screening, all cells, by kind", &cells, &scr, &|c| {
        format!("{:?}", c.kind)
    });
    let hit: Vec<usize> = (0..cells.len())
        .filter(|&i| (1..VARIANTS_N).any(|v| scr[i].sum[v] != scr[i].sum[0]))
        .collect();
    s += &format!(
        "cells where a variant differs from 0 in screening: {} of {}\n",
        hit.len(),
        cells.len()
    );
    emit(&s);
    s.clear();
    let hc: Vec<HCell> = hit.iter().map(|&i| cells[i]).collect();
    let fr = par_cells(&hc, 1000..1000 + full);
    s += &format!("full done in {:.0} s\n", t0.elapsed().as_secs_f64());
    for (title, f) in [
        (
            "kind",
            (&|c: &HCell| format!("{:?}", c.kind)) as &dyn Fn(&HCell) -> String,
        ),
        ("codes", &|c: &HCell| {
            ["same", "diff", "none"][c.codes as usize].to_string()
        }),
        ("scan and radars", &|c: &HCell| {
            format!("scan{} r{}", c.period_s, c.radars)
        }),
        ("dropout", &|c: &HCell| format!("drop{:.0}", c.drop * 100.0)),
        ("aircraft", &|c: &HCell| format!("n{}", c.n)),
    ] {
        s += &table(
            &format!("full seeds, cells that showed anything, by {title}"),
            &hc,
            &fr,
            f,
        );
    }
    s += &table("full seeds, all of those cells", &hc, &fr, &|_| {
        "all".to_string()
    });
    s += "== worst single world per variant (full seeds) ==\n";
    for v in 0..VARIANTS_N {
        for (m, name) in MEASURES.iter().enumerate() {
            let mut best = (0, 0, 0usize);
            for (i, r) in fr.iter().enumerate() {
                let w = r.worst[v][m];
                if w.0 > best.0 {
                    best = (w.0, w.1, i);
                }
            }
            if best.0 > 0 {
                s += &format!(
                    "v{v} {:<9} {:>4} seed {} cell {}\n",
                    name,
                    best.0,
                    best.1,
                    hc[best.2].name()
                );
            }
        }
    }
    s += "== cells where the variants differ, full seeds, variant 0 then the others (sums) ==\n";
    for (i, c) in hc.iter().enumerate() {
        let r = &fr[i];
        s += &format!("{}\n", c.name());
        for v in 0..VARIANTS_N {
            s += &format!("   v{v} {:?}\n", r.sum[v].key());
        }
    }
    emit(&s);
}

/// The study's harness itself: a fixed world run twice gives the same numbers.
#[test]
fn vgate_harness_is_deterministic() {
    let c = HCell {
        kind: Kind::ClimbThrough,
        n: 2,
        codes: 0,
        period_s: 12.0,
        radars: 1,
        drop: 0.1,
        garble: 0.0,
    };
    let a = run_world(&c, 5).unwrap();
    let b = run_world(&c, 5).unwrap();
    assert_eq!(a, b);
}
