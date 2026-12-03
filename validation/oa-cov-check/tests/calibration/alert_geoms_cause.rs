//! Where the lateness of the tracker's warning comes from, measured on the cases the gate fails,
//! and why the tracker's tracks alone alert on passes of 5.5 to 8 NM. Measurement only.
//!
//! Definitions (fixed before the numbers were read):
//! * `t_m`: the moment the manoeuvre starts (the nominal closest approach plus the event's start).
//! * `t_ref`, `t_real`: the first second of the alert on true states, and on the tracker's tracks,
//!   that warns by the closest approach.
//! * Unavoidable wait: from `t_ref` to the second radar plot of the aircraft after `t_m`, or 0 if
//!   that plot is earlier than `t_ref`. One plot after `t_m` is the first measurement that can
//!   differ from the old motion, but a rate or a velocity change needs two measurements made
//!   after `t_m`; so the second is the earliest a filter that infers the change from plots alone
//!   could know. It is the figure most open to argument, so the first and third plots are printed.
//! * Tracker response: from the later of `t_ref` and the second plot, to the first second at which
//!   the tracker's rows, run through `oa_ca::solve::predict` as the session does (planar
//!   approximation of the projection, same radius, same vertical allowance), are in conflict
//!   continuously up to `t_real`.
//! * Alert logic: `t_real` less that second.
//!   The three add up to `t_real - t_ref`, the lateness.

use super::alert::{ca_track, PairOut};
use super::*;
use oa_ca::solve::{predict, Prediction, Vertical};
use oa_ca::{CaTrack, COAST_V_ALLOWANCE_FT, F_COAST, F_UNCERTAIN};

type Rows = BTreeMap<(i64, usize), OutRow>;

fn rows_of(o: &PairOut) -> Rows {
    o.trace
        .iter()
        .filter_map(|(s, k, r)| Some(((*s, (*k)?), *r)))
        .collect()
}

fn k_of(r: &Rec) -> u64 {
    r.seed % 1000
}

fn tc0_of(r: &Rec) -> f64 {
    if r.case.new {
        400.0
    } else {
        500.0
    }
}

/// `predict` with the inputs given by the caller: relative position and velocity, the effective
/// radius, and the vertical part.
fn pr(rel: (f64, f64), vrel: (f64, f64), h_eff: f64, z: Option<Vertical>) -> Option<Prediction> {
    predict(rel.0, rel.1, vrel.0, vrel.1, h_eff, z.as_ref(), 120.0)
}

fn v_eff_of(a: &CaTrack, b: &CaTrack) -> f64 {
    let mut v = V_MIN_FT;
    for o in [a, b] {
        if o.flags & (F_COAST | F_UNCERTAIN) != 0 {
            v += COAST_V_ALLOWANCE_FT;
        }
    }
    v
}

/// The session's prediction for two tracker rows.
fn pred_rows(a: &OutRow, b: &OutRow) -> Option<Prediction> {
    let (ca, cb) = (ca_track(a), ca_track(b));
    let rel = enu_m(ca.lat_deg, ca.lon_deg, cb.lat_deg, cb.lon_deg);
    let vrel = (
        f64::from(cb.vel_east_mps - ca.vel_east_mps),
        f64::from(cb.vel_north_mps - ca.vel_north_mps),
    );
    let known = [ca.alt_ft, cb.alt_ft, ca.vrate_fpm, cb.vrate_fpm]
        .iter()
        .all(|x| x.is_finite());
    let z = known.then(|| Vertical {
        dz_ft: f64::from(cb.alt_ft - ca.alt_ft),
        dvz_fps: f64::from(cb.vrate_fpm - ca.vrate_fpm) / 60.0,
        v_eff_ft: v_eff_of(&ca, &cb),
    });
    pr(
        rel,
        vrel,
        H_MIN_M + f64::from(ca.r95_m) + f64::from(cb.r95_m),
        z,
    )
}

/// Decomposition of one failing pair.
#[derive(Clone)]
struct Dec {
    late: f64,
    unavoidable: f64,
    response: f64,
    logic: f64,
    plots: [f64; 3],
    t50: f64,
    t90: f64,
    alt_err_90: f64,
    name: String,
    t_m: f64,
}

fn plot_times(r: &Rec, t_m: f64) -> [f64; 3] {
    let mut v: Vec<f64> = r
        .out
        .plots
        .iter()
        .filter(|p| p.1 == ADDR0 + 1 && p.0 > t_m)
        .map(|p| p.0)
        .collect();
    v.sort_by(|a, b| a.total_cmp(b));
    let g = |i: usize| v.get(i).copied().unwrap_or(f64::NAN);
    [g(0), g(1), g(2)]
}

/// First second at or after `t_m` when the tracker's response reaches `frac` of the true one.
fn reach(r: &Rec, rows: &Rows, tj: &Traj, t_m: f64, frac: f64) -> Option<(f64, f64)> {
    let turn = r.case.var.evs.first().is_some_and(|e| e.turn != 0.0);
    let pre = at(tj, t_m - 1.0);
    let mut sec = t_m.ceil() as i64;
    while (sec as f64) < t_m + 150.0 {
        let (Some(row), true) = (rows.get(&(sec, 1)), sec >= 0) else {
            sec += 1;
            continue;
        };
        let tr = at(tj, sec as f64);
        let ok = if turn {
            let (dx, dy) = (tr.ve - pre.ve, tr.vn - pre.vn);
            let n2 = dx * dx + dy * dy;
            let dot = (f64::from(row.vel_east_mps) - pre.ve) * dx
                + (f64::from(row.vel_north_mps) - pre.vn) * dy;
            n2.sqrt() >= 20.0 && dot / n2 >= frac
        } else {
            tr.vrate_fpm != 0.0
                && f64::from(row.vrate_fpm) * tr.vrate_fpm.signum() >= frac * tr.vrate_fpm.abs()
        };
        if ok {
            return Some((sec as f64, f64::from(row.alt_ft) - tr.alt_ft));
        }
        sec += 1;
    }
    None
}

fn decompose(r: &Rec) -> Option<Dec> {
    let b = build(&r.case, r.seed, k_of(r));
    let tj = b.geo.trajs.get(1)?;
    let tc = r.out.tc_s;
    let t_ref = tc - r.ref_lead()?;
    let t_real = tc - r.real_lead()?;
    let t_m = tc0_of(r) + r.case.var.evs.first()?.start;
    let rows = rows_of(&r.out);
    let plots = plot_times(r, t_m);
    let mut t_in = t_real;
    let mut s = t_real as i64;
    while s as f64 >= t_real - 90.0 {
        let on = match (rows.get(&(s, 0)), rows.get(&(s, 1))) {
            (Some(a), Some(c)) => pred_rows(a, c).is_some(),
            _ => false,
        };
        if !on {
            break;
        }
        t_in = s as f64;
        s -= 1;
    }
    let u = (plots[1] - t_ref).max(0.0);
    let (t50, _) = reach(r, &rows, tj, t_m, 0.5).unwrap_or((f64::NAN, 0.0));
    let (t90, e90) = reach(r, &rows, tj, t_m, 0.9).unwrap_or((f64::NAN, f64::NAN));
    Some(Dec {
        late: t_real - t_ref,
        unavoidable: u,
        response: t_in - (t_ref + u),
        logic: t_real - t_in,
        plots: [plots[0] - t_m, plots[1] - t_m, plots[2] - t_m],
        t50: t50 - t_m,
        t90: t90 - t_m,
        alt_err_90: e90,
        name: r.case.name(),
        t_m,
    })
}

fn ms(v: &[f64]) -> String {
    let w = v
        .iter()
        .copied()
        .filter(|x| x.is_finite())
        .fold(f64::NEG_INFINITY, f64::max);
    format!(
        "{:>6} /{:>5}",
        q(v, 0.5),
        if w.is_finite() {
            format!("{w:.0}")
        } else {
            "-".into()
        }
    )
}

type Col = (&'static str, fn(&Dec) -> f64);

fn table(f: Fam, d: &[Dec]) -> String {
    let c = |g: fn(&Dec) -> f64| -> Vec<f64> { d.iter().map(g).collect() };
    let cols: [Col; 10] = [
        ("lateness t_real-t_ref", |x| x.late),
        ("unavoidable (to 2nd plot)", |x| x.unavoidable),
        ("tracker response", |x| x.response),
        ("alert logic (cycles)", |x| x.logic),
        ("1st plot after t_m", |x| x.plots[0]),
        ("2nd plot after t_m", |x| x.plots[1]),
        ("3rd plot after t_m", |x| x.plots[2]),
        ("tracker 50% after t_m", |x| x.t50),
        ("tracker 90% after t_m", |x| x.t90),
        ("altitude error at 90% (ft)", |x| x.alt_err_90.abs()),
    ];
    let mut s = format!(
        "-- {} radar-only failing pairs: {} (median / worst, seconds) --\n",
        f.name(),
        d.len()
    );
    for (n, g) in cols {
        s += &format!("  {n:<30} {}\n", ms(&c(g)));
    }
    s
}

// ---------------------------------------------------------------- traces

fn trace_one(r: &Rec, d: &Dec) -> String {
    let b = build(&r.case, r.seed, k_of(r));
    let (a0, tj) = (&b.geo.trajs[0], &b.geo.trajs[1]);
    let tc = r.out.tc_s;
    let (t_ref, t_real) = (
        tc - r.ref_lead().unwrap_or(0.0),
        tc - r.real_lead().unwrap_or(0.0),
    );
    let rows = rows_of(&r.out);
    let mut s = format!(
        "== seed {} {}: manoeuvre starts {:.0}, true states warn {:.0}, tracker warns {:.0}, closest approach {:.0} (all s on the run clock); late {:.0} s ==\n  plots of aircraft 1 after the start (s after start): {:.1} {:.1} {:.1}\n  columns: t | plots received this second (time:alt as reported) | tracker alt, sd ft | tracker vrate fpm, sd fpm, mu_v | true alt, vrate | tracker v east,north, true | r95 m | tracker prediction ttl/h_miss/v_miss (or none) | true-state prediction\n",
        r.seed, d.name, d.t_m, t_ref, t_real, tc, d.late, d.plots[0], d.plots[1], d.plots[2]
    );
    let (lo, hi) = (d.t_m as i64 - 12, t_real as i64 + 6);
    for sec in lo..=hi {
        let pl: Vec<String> = r
            .out
            .plots
            .iter()
            .filter(|p| p.1 == ADDR0 + 1 && p.0 > sec as f64 - 1.0 && p.0 <= sec as f64)
            .map(|p| format!("{:.1}:{:.0}", p.0, p.2))
            .collect();
        let tr = at(tj, sec as f64);
        let ta = at(a0, sec as f64);
        let rr = rows.get(&(sec, 1));
        let ra = rows.get(&(sec, 0));
        let pt = match (ra, rr) {
            (Some(x), Some(y)) => fmt_pred(pred_rows(x, y)),
            _ => "n/a".into(),
        };
        let truth = true_pred(&ta, &tr);
        let (alt, asd, vr, vsd, mu, ve, vn, r95) = rr.map_or(
            (
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
                f64::NAN,
            ),
            |w| {
                (
                    f64::from(w.alt_ft),
                    f64::from(w.alt_var_ft2).sqrt(),
                    f64::from(w.vrate_fpm),
                    f64::from(w.vrate_var_fps2).sqrt() * 60.0,
                    f64::from(w.mu_v[0]),
                    f64::from(w.vel_east_mps),
                    f64::from(w.vel_north_mps),
                    r95_m_of(&w.pos_cov_m2),
                )
            },
        );
        let mark = if sec as f64 == t_real {
            " <- tracker alert"
        } else {
            ""
        };
        let mark2 = if sec as f64 == t_ref {
            " <- true-state alert"
        } else {
            ""
        };
        s += &format!(
            "  {:>4} | {:<22} | {:>8.0} {:>5.0} | {:>6.0} {:>5.0} {:>4.2} | {:>8.0} {:>6.0} | {:>6.1} {:>6.1} {:>6.1} {:>6.1} | {:>5.0} | {} | {}{mark}{mark2}\n",
            sec, pl.join(" "), alt, asd, vr, vsd, mu, tr.alt_ft, tr.vrate_fpm, ve, vn, tr.ve, tr.vn, r95, pt, truth
        );
    }
    s
}

fn fmt_pred(p: Option<Prediction>) -> String {
    p.map_or("none".into(), |p| {
        format!("{:.0}/{:.0}/{:.0}", p.ttl_s, p.h_miss_m, p.v_miss_ft)
    })
}

fn true_pred(a: &oa_track::synth_truth::State, b: &oa_track::synth_truth::State) -> String {
    let z = Vertical {
        dz_ft: b.alt_ft - a.alt_ft,
        dvz_fps: (b.vrate_fpm - a.vrate_fpm) / 60.0,
        v_eff_ft: V_MIN_FT,
    };
    fmt_pred(pr(
        (b.e - a.e, b.n - a.n),
        (b.ve - a.ve, b.vn - a.vn),
        H_MIN_M,
        Some(z),
    ))
}

// ---------------------------------------------------------------- long alerts on clear passes

fn long_alert_trace(r: &Rec, a: &oa_ca::Alert) -> String {
    let b = build(&r.case, r.seed, k_of(r));
    let (t0, t1) = (a.start_ns as f64 / 1e9, a.end_ns as f64 / 1e9);
    let rows = rows_of(&r.out);
    let mut s = format!(
        "== seed {} {}: alert {:.0} to {:.0} s ({:.0} s), true closest approach {:.0} m ({:.0} ft); alert's smallest predicted miss {:.0} m, h_eff at peak {:.0} m, ticks {} ==\n  columns: t | h_now tracker, true | r95 a, b | h_eff | predicted miss: tracker / tracker positions+velocity without radius / tracker positions with radius and true velocity / true states | in conflict: tracker, no radius, true velocity, true\n",
        r.seed, r.case.name(), t0, t1, t1 - t0, r.h_min, r.v_at_h, a.min_h_miss_m, a.h_eff_m, a.ticks_conflict
    );
    let mut n = [0u32; 4];
    for sec in (t0 as i64 - 3)..=(t1 as i64 + 4) {
        let (Some(x), Some(y)) = (rows.get(&(sec, 0)), rows.get(&(sec, 1))) else {
            continue;
        };
        let (ca, cb) = (ca_track(x), ca_track(y));
        let rel = enu_m(ca.lat_deg, ca.lon_deg, cb.lat_deg, cb.lon_deg);
        let vrel = (
            f64::from(cb.vel_east_mps - ca.vel_east_mps),
            f64::from(cb.vel_north_mps - ca.vel_north_mps),
        );
        let (ta, tb) = (
            at(&b.geo.trajs[0], sec as f64),
            at(&b.geo.trajs[1], sec as f64),
        );
        let trel = (tb.e - ta.e, tb.n - ta.n);
        let tv = (tb.ve - ta.ve, tb.vn - ta.vn);
        let (r1, r2) = (f64::from(ca.r95_m), f64::from(cb.r95_m));
        let heff = H_MIN_M + r1 + r2;
        // Level pairs: altitude and rate known, same altitude, both rates 0: only the horizontal part matters.
        let z = Some(Vertical {
            dz_ft: 0.0,
            dvz_fps: 0.0,
            v_eff_ft: V_MIN_FT,
        });
        let p = [
            pr(rel, vrel, heff, z),
            pr(rel, vrel, H_MIN_M, z),
            pr(rel, tv, heff, z),
            pr(trel, tv, H_MIN_M, z),
        ];
        for (i, x) in p.iter().enumerate() {
            n[i] += u32::from(x.is_some());
        }
        let m = |i: usize| p[i].map_or("-".to_string(), |q| format!("{:.0}", q.h_miss_m));
        s += &format!(
            "  {:>4} | {:>6.0} {:>6.0} | {:>5.0} {:>5.0} | {:>6.0} | {:>6} {:>6} {:>6} {:>6} | {} {} {} {}\n",
            sec, rel.0.hypot(rel.1), trel.0.hypot(trel.1), r1, r2, heff, m(0), m(1), m(2), m(3),
            u8::from(p[0].is_some()), u8::from(p[1].is_some()), u8::from(p[2].is_some()), u8::from(p[3].is_some())
        );
    }
    s += &format!(
        "  seconds in conflict over the alert: as run {}, without radius {}, true velocity {}, all true {} (hysteresis is 3 s)\n",
        n[0], n[1], n[2], n[3]
    );
    s
}

#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn alert_cause_report() {
    let mut all: Vec<(Rec, Dec)> = Vec::new();
    println!("######## TABLES ########");
    for f in [Fam::Turn, Fam::Climb] {
        let mut d = Vec::new();
        for r in run_family(f, SEEDS_REPORT) {
            if r.case.src == 0 && r.gate_fails() {
                if let Some(x) = decompose(&r) {
                    d.push(x.clone());
                    all.push((r, x));
                }
            }
        }
        let neg = d.iter().filter(|x| x.response < 0.0).count();
        println!("{}  pairs whose response is negative (tracker alerted before the second plot): {neg}\n", table(f, &d));
    }
    all.sort_by(|a, b| b.1.late.total_cmp(&a.1.late));
    println!("######## TRACES ########");
    for (r, d) in all.iter().take(5) {
        println!("{}", trace_one(r, d));
    }
    println!("######## LONG ALERTS ########");
    let recs = run_family(Fam::Horizontal, SEEDS_REPORT);
    let mut longs: Vec<(f64, usize, oa_ca::Alert)> = Vec::new();
    for (i, r) in recs.iter().enumerate() {
        if r.case.src == 0 && r.out.refr.is_empty() {
            for a in &r.out.real_alerts {
                longs.push(((a.end_ns - a.start_ns) as f64 / 1e9, i, *a));
            }
        }
    }
    longs.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, i, a) in longs.iter().take(3) {
        println!("{}", long_alert_trace(&recs[*i], a));
    }
}

// ---------------------------------------------------------------- fused-run plot causes

use super::alert::{ALT_ON, FORENSICS};
use std::sync::atomic::Ordering as AtOrd;

fn action_name(a: u8) -> &'static str {
    match a {
        1 => "applied",
        2 => "held",
        3 => "unassigned",
        4 => "refused",
        5 => "mismatch",
        6 => "deferred",
        7 => "init",
        _ => "no-row",
    }
}

/// The case and pair index a seed of `seed_of` stands for.
fn case_of_seed(seed: u64) -> Option<(Case, u64)> {
    let fi = (seed / 1_000_000).checked_sub(1)? as usize;
    let fam = *FAMS.get(fi)?;
    let radars = 1 + ((seed % 1_000_000) / 500_000) as usize;
    let vi = ((seed % 500_000) / 10_000) as usize;
    let sn = (seed % 10_000) / 1_000;
    let k = seed % 1_000;
    let mut c = cases_of(fam)
        .into_iter()
        .find(|c| c.vi == vi && c.src == (sn / 2) as usize && c.new == (sn % 2 == 1))?;
    c.radars = radars;
    Some((c, k))
}

/// For the aircraft-1 plots from the start of the manoeuvre to the tracker's alert (or 90 s):
/// one line each, and the tally of what happened to them. Returns (text, tally by cause).
fn plot_causes(r: &Rec) -> (String, BTreeMap<String, usize>) {
    let o = &r.out;
    let tc0 = tc0_of(r);
    let t_m = tc0 + r.case.var.evs.first().map_or(0.0, |e| e.start);
    let t_real = r.real_lead().map_or(t_m + 90.0, |l| o.tc_s - l);
    let tj = &build(&r.case, r.seed, k_of(r)).geo.trajs[1];
    let mut s = format!(
        "seed {} {}: manoeuvre {:.0}, true-state alert {}, tracker alert {}\n   t-t_m  plot  true  action(sel key,cost)  | tracker alt vrate (track) | d_altrej d_resync d_jump d_moveAlt d_preGate\n",
        r.seed,
        r.case.name(),
        t_m,
        r.ref_lead().map_or("-".into(), |l| format!("{:.0}", o.tc_s - l)),
        r.real_lead().map_or("-".into(), |l| format!("{:.0}", o.tc_s - l)),
    );
    let mut tally: BTreeMap<String, usize> = BTreeMap::new();
    let end = (t_real + 6.0).min(t_m + 90.0);
    for p in o
        .plots
        .iter()
        .filter(|p| p.1 == ADDR0 + 1 && p.0 >= t_m - 1.0 && p.0 <= end)
    {
        let sec = p.0.ceil() as i64;
        let f = o
            .forensic
            .iter()
            .find(|f| f.1 == p.1 && (f.0 - p.0).abs() < 1e-3);
        let (act, key, cost) = f.map_or(("no-row", u32::MAX, f64::NAN), |f| {
            (action_name(f.2), f.3, f.4)
        });
        let cur = o.stat_rows.iter().find(|x| x.0 == sec);
        let prev = o.stat_rows.iter().find(|x| x.0 == sec - 1);
        let d = |g: fn(&super::alert::StatRow) -> u64| match (cur, prev) {
            (Some(a), Some(b)) => g(a) - g(b),
            _ => 0,
        };
        let (da, dr, dj, dm, dp) = (d(|x| x.1), d(|x| x.2), d(|x| x.3), d(|x| x.4), d(|x| x.5));
        let rows: Vec<&OutRow> = o
            .trace
            .iter()
            .filter(|t| t.0 == sec && t.1 == Some(1))
            .map(|t| &t.2)
            .collect();
        let trk = rows
            .iter()
            .map(|w| format!("{:#x}:{:.0}/{:.0}", w.addr & 0xfff, w.alt_ft, w.vrate_fpm))
            .collect::<Vec<_>>()
            .join(",");
        let cause = if act == "applied" && da > 0 && dr == 0 {
            "applied, altitude refused by the filter gate"
        } else if act == "applied" && dr > 0 {
            "applied, track restarted (resync)"
        } else if act == "applied" {
            "applied, altitude accepted"
        } else if dp > 0 && act != "applied" {
            "not joined: fusion vertical pre-gate counted"
        } else {
            act
        };
        *tally.entry(cause.to_string()).or_insert(0) += 1;
        s += &format!(
            "  {:>6.1} {:>6.0} {:>6.0} {:<10}({:#x},{:.1}) | {} | {} {} {} {} {}\n",
            p.0 - t_m,
            p.2,
            at(tj, p.0).alt_ft,
            act,
            key & 0xfff,
            cost,
            trk,
            da,
            dr,
            dj,
            dm,
            dp
        );
    }
    (s, tally)
}

#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn fused_plot_cause_report() {
    FORENSICS.store(true, AtOrd::Relaxed);
    let mut recs: Vec<Rec> = Vec::new();
    for seed in [2_040_002_u64, 2_070_003, 2_031_003, 2_070_000, 2_071_002] {
        let (c, k) = case_of_seed(seed).expect("seed");
        recs.push(run_case(&c, k).expect("run"));
    }
    // Five more failures at 1,500 ft/min, radar only, one radar.
    let mut extra = 0;
    for c in cases_of(Fam::Climb)
        .into_iter()
        .filter(|c| c.src == 0 && c.var.name.ends_with("_1500fpm"))
    {
        for k in 0..SEEDS_REPORT {
            let s = seed_of(Fam::Climb, &c, k);
            if extra < 5 && ![2_040_002, 2_070_003, 2_031_003, 2_070_000, 2_071_002].contains(&s) {
                let r = run_case(&c, k).expect("run");
                if r.gate_fails() {
                    recs.push(r);
                    extra += 1;
                }
            }
        }
    }
    let mut total: BTreeMap<String, usize> = BTreeMap::new();
    let mut s = String::new();
    for r in &recs {
        let (t, tally) = plot_causes(r);
        s += &t;
        s += &format!("  tally {tally:?}\n");
        for (k, v) in tally {
            *total.entry(k).or_insert(0) += v;
        }
    }
    s += &format!(
        "== cause of every aircraft-1 plot from the manoeuvre to the tracker alert, {} pairs ==\n",
        recs.len()
    );
    for (k, v) in &total {
        s += &format!("  {v:>4}  {k}\n");
    }
    println!("{s}");
}

/// The climb family, ADS-B only and mixed, with the altitude restart on the reported rate off
/// and on, same pairs and noise: `ALT_SEEDS` A runs pairs 0 to 39 of each case, B pairs 100 to
/// 139. One radar and two.
#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn alt_restart_alert_report() {
    let first: u64 = if std::env::var("ALT_SEEDS").as_deref() == Ok("B") {
        100
    } else {
        0
    };
    for on in [false, true] {
        ALT_ON.store(on, AtOrd::Relaxed);
        let mut s = format!(
            "######## alt_restart_on_rate = {on}, pairs {first}..{} ########\n{HEAD}\n",
            first + 40
        );
        for radars in [1, 2] {
            let mut recs = Vec::new();
            for mut c in cases_of(Fam::Climb) {
                if c.src == 0 {
                    continue;
                }
                c.radars = radars;
                for k in first..first + 40 {
                    recs.push(run_case(&c, k).expect("run"));
                }
            }
            let tag = if radars == 2 { " 2radars" } else { "" };
            s += &report_family(Fam::Climb, tag, &recs);
            s += &format!(
                "  climb{tag}: gate failures {} of {} violating pairs\n",
                recs.iter().filter(|r| r.gate_fails()).count(),
                recs.iter().filter(|r| r.viol).count()
            );
        }
        println!("{s}");
    }
    ALT_ON.store(false, AtOrd::Relaxed);
}
