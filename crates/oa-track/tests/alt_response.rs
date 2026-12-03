//! How fast the tracker's altitude follows a climb or descent that starts after level flight
//! (report only; run with `--ignored --nocapture`). One aircraft flies east at 200 m/s, level for
//! `level_s`, then climbs or descends at a constant rate. Radar plots: Mode C in 100 ft steps, no
//! velocity, no vertical rate; ADS-B reports: 25 ft steps, with velocity, with or without the
//! vertical rate. Counters are read from the tracker's own stats after every report.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_new, tracker_predict, tracker_stats, tracker_update, Measurement,
    TrackerConfig, DEFAULT_CONFIG, NONE_I32,
};

const ADDR: u32 = 0xA0_1234;
const ALT0_FT: f64 = 20_000.0;
const WINDOW_S: f64 = 120.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Src {
    Radar,
    AdsbRate,
    AdsbNoRate,
}

impl Src {
    fn name(self) -> &'static str {
        match self {
            Src::Radar => "radar",
            Src::AdsbRate => "adsb+vrate",
            Src::AdsbNoRate => "adsb-novrate",
        }
    }
    fn quant(self) -> f64 {
        if self == Src::Radar {
            100.0
        } else {
            25.0
        }
    }
}

/// One report after the manoeuvre starts. Plain data.
#[derive(Clone, Debug)]
pub struct Plot {
    pub t_since_s: f64,
    pub plot_ft: f64,
    pub true_ft: f64,
    pub pred_ft: f64,
    pub innov_ft: f64,
    pub sigma_ft: f64,
    pub refused: bool,
    pub after_ft: f64,
    pub path: &'static str,
}

fn quantise(x: f64, q: f64) -> f64 {
    (x / q).round() * q
}

fn alt_var(q: f64) -> f64 {
    q * q / 12.0 + 25.0
}

/// The reports of one run: first at 0 s, every `scan_s`, until `level_s + WINDOW_S`.
pub fn make(src: Src, rate_fpm: f64, level_s: f64, scan_s: f64, seed: u64) -> Vec<Measurement> {
    let mut rng = Rng(1000 + seed);
    let off = 13.0 * (seed % 7) as f64;
    let f = frame0();
    let mut ms = Vec::new();
    let mut k = 0.0;
    while k * scan_s <= level_s + WINDOW_S {
        let t = k * scan_s;
        let dt = (t - level_s).max(0.0);
        let alt = ALT0_FT + off + rate_fpm / 60.0 * dt;
        let vr = if t > level_s { rate_fpm } else { 0.0 };
        let tr = Truth {
            e: 200.0 * t,
            n: 0.0,
            ve: 200.0,
            vn: 0.0,
            alt_ft: alt,
            vrate_fpm: vr,
        };
        let radar = src == Src::Radar;
        let mut m = measure(
            &f,
            ADDR,
            t,
            &tr,
            if radar { 100.0 } else { SIGMA_POS },
            if radar { None } else { Some(SIGMA_VEL) },
            false,
            &mut rng,
        );
        m.alt_ft = quantise(alt, src.quant()) as i32;
        m.alt_quant_ft = src.quant() as u16;
        m.vrate_fpm = if src == Src::AdsbRate {
            (vr + 64.0 * rng.normal()).round() as i32
        } else {
            NONE_I32
        };
        ms.push(m);
        k += 1.0;
    }
    ms
}

/// Runs `ms` through a tracker with `cfg`; returns the reports from the manoeuvre's start.
pub fn trace(cfg: &TrackerConfig, src: Src, ms: &[Measurement], level_s: f64) -> Vec<Plot> {
    let mut t = tracker_new(cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rows = Vec::new();
    let t0 = ms[0].toa_ns;
    for m in ms {
        let pre = tracker_predict(&t, ADDR, m.toa_ns).map(|(r, _, _)| r);
        let s0 = *tracker_stats(&t);
        tracker_update(&mut t, m, &mut out);
        let s1 = *tracker_stats(&t);
        let post = tracker_predict(&t, ADDR, m.toa_ns).map(|(r, _, _)| r);
        let since = (m.toa_ns - t0) as f64 / 1.0e9 - level_s;
        let (Some(pre), Some(post)) = (pre, post) else {
            continue;
        };
        if since <= 0.0 {
            continue;
        }
        let var = f64::from(pre.alt_var_ft2) + alt_var(src.quant());
        let sigma = var.sqrt();
        let innov = f64::from(m.alt_ft) - f64::from(pre.alt_ft);
        let refused = s1.alt_rejected > s0.alt_rejected;
        let path = if s1.moves_alt_restarted > s0.moves_alt_restarted {
            "large-move restart"
        } else if s1.resyncs > s0.resyncs {
            "horizontal resync"
        } else if refused && (f64::from(post.alt_ft) - f64::from(m.alt_ft)).abs() < 60.0 {
            "refusal run restart"
        } else if refused {
            "refused"
        } else {
            "gate"
        };
        rows.push(Plot {
            t_since_s: since,
            plot_ft: f64::from(m.alt_ft),
            true_ft: 0.0,
            pred_ft: f64::from(pre.alt_ft),
            innov_ft: innov,
            sigma_ft: sigma,
            refused,
            after_ft: f64::from(post.alt_ft),
            path,
        });
    }
    rows
}

/// What one run shows. Plain data.
#[derive(Clone, Debug)]
pub struct Summary {
    /// Reports the altitude gate refused.
    pub refused: usize,
    /// Seconds from the start of the manoeuvre to the first report after which the tracker's
    /// altitude is within 150 ft of the plot with the plot 300 ft or more from the level (None if
    /// never in the window).
    pub follow_s: Option<f64>,
    pub follow_path: &'static str,
    /// Largest distance between the tracker's altitude after the report and the plot, ft.
    pub peak_err_ft: f64,
    /// Innovation / sigma at the first report 300 ft or more from the level.
    pub first_z: f64,
}

pub fn summarise(rows: &[Plot], level_ft: f64) -> Summary {
    let mut s = Summary {
        refused: rows.iter().filter(|r| r.refused).count(),
        follow_s: None,
        follow_path: "-",
        peak_err_ft: 0.0,
        first_z: f64::NAN,
    };
    for r in rows {
        s.peak_err_ft = s.peak_err_ft.max((r.after_ft - r.plot_ft).abs());
        if (r.plot_ft - level_ft).abs() >= 300.0 {
            if s.first_z.is_nan() {
                s.first_z = r.innov_ft / r.sigma_ft;
            }
            if s.follow_s.is_none() && (r.after_ft - r.plot_ft).abs() <= 150.0 {
                s.follow_s = Some(r.t_since_s);
                s.follow_path = r.path;
            }
        }
    }
    s
}

fn med(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() {
        f64::NAN
    } else {
        v[v.len() / 2]
    }
}

pub const RATES: [f64; 5] = [500.0, 1000.0, 1500.0, 2000.0, 3000.0];
const SEEDS: u64 = 5;

/// One row per (source, rate, level time, scan): over `SEEDS` runs, climbs and descents alike.
pub fn table(cfg: &TrackerConfig, src: Src, scans: &[f64]) -> String {
    let mut s = String::new();
    s += &format!(
        "{:<13}{:>6}{:>6}{:>6} | {:>7} {:>9} {:>6} {:>9} {:>9} | paths\n",
        "source", "fpm", "lvl_s", "scan", "refused", "first_z", "follow", "follow_max", "peak_err"
    );
    for &scan in scans {
        for level_s in [60.0, 300.0] {
            for rate in RATES {
                let (mut refused, mut z, mut fol, mut peak) = (vec![], vec![], vec![], vec![]);
                let mut paths: Vec<&'static str> = Vec::new();
                let mut never = 0;
                for seed in 0..SEEDS {
                    for sign in [1.0, -1.0] {
                        let ms = make(src, sign * rate, level_s, scan, seed);
                        let rows = trace(cfg, src, &ms, level_s);
                        let sm = summarise(&rows, ALT0_FT + 13.0 * (seed % 7) as f64);
                        refused.push(sm.refused as f64);
                        z.push(sm.first_z.abs());
                        peak.push(sm.peak_err_ft);
                        match sm.follow_s {
                            Some(x) => fol.push(x),
                            None => never += 1,
                        }
                        if !paths.contains(&sm.follow_path) {
                            paths.push(sm.follow_path);
                        }
                    }
                }
                let fmax = fol.iter().copied().fold(0.0, f64::max);
                s += &format!(
                    "{:<13}{:>6.0}{:>6.0}{:>6.1} | {:>7.0} {:>9.1} {:>6.1} {:>9.1} {:>9.0} | {:?} never={}\n",
                    src.name(),
                    rate,
                    level_s,
                    scan,
                    med(&mut refused),
                    med(&mut z),
                    med(&mut fol),
                    fmax,
                    peak.iter().copied().fold(0.0, f64::max),
                    paths,
                    never
                );
            }
        }
    }
    s
}

fn example(cfg: &TrackerConfig, src: Src, rate: f64, level_s: f64, scan: f64) -> String {
    let ms = make(src, rate, level_s, scan, 0);
    let rows = trace(cfg, src, &ms, level_s);
    let mut s = format!(
        "-- {} {rate:.0} fpm, level {level_s:.0} s, scan {scan} s: t_since plot pred innov sigma refused after path\n",
        src.name()
    );
    for r in rows.iter().take(9) {
        s += &format!(
            "  {:>6.1} {:>7.0} {:>8.1} {:>7.1} {:>6.1} {:<5} {:>8.1} {}\n",
            r.t_since_s,
            r.plot_ft,
            r.pred_ft,
            r.innov_ft,
            r.sigma_ft,
            r.refused,
            r.after_ft,
            r.path
        );
    }
    s
}

pub fn report(cfg: &TrackerConfig) -> String {
    let mut s = String::new();
    s += &table(cfg, Src::Radar, &[4.8, 6.0, 12.0]);
    s += &example(cfg, Src::Radar, 1500.0, 300.0, 12.0);
    s += &example(cfg, Src::Radar, 3000.0, 60.0, 12.0);
    s += &example(cfg, Src::Radar, 1500.0, 300.0, 4.8);
    s += &table(cfg, Src::AdsbRate, &[1.0, 5.0]);
    s += &table(cfg, Src::AdsbNoRate, &[1.0, 5.0]);
    s
}

#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn altitude_response_report() {
    println!("{}", report(&DEFAULT_CONFIG));
}

/// The report with the prototype rule at `k` (0 is the default).
pub fn config_k(k: u8) -> TrackerConfig {
    TrackerConfig {
        alt_resync_consistent_k: k,
        ..DEFAULT_CONFIG
    }
}

#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn altitude_response_report_with_rule() {
    for k in [2, 3] {
        println!("######## alt_resync_consistent_k = {k} ########");
        println!("{}", report(&config_k(k)));
    }
}

// ---------------------------------------------------------------- garbled altitudes

/// Truth of the garble runs: the aircraft swings east and west (so a long run stays near the
/// frame's origin) and is level at `ALT0_FT` or, when `climbing`, climbs 1,500 fpm for 300 s then
/// descends 1,500 fpm for 300 s, over and over.
fn garble_truth(t: f64, climbing: bool) -> Truth {
    let (e, ve) = (20_000.0 * (t / 200.0).sin(), 100.0 * (t / 200.0).cos());
    let (alt, vr) = if climbing {
        let ph = t % 600.0;
        if ph < 300.0 {
            (ALT0_FT + 25.0 * ph, 1_500.0)
        } else {
            (ALT0_FT + 25.0 * (600.0 - ph), -1_500.0)
        }
    } else {
        (ALT0_FT, 0.0)
    };
    Truth {
        e,
        n: 0.0,
        ve,
        vn: 0.0,
        alt_ft: alt,
        vrate_fpm: vr,
    }
}

/// Results of garble runs, summed. Plain data.
#[derive(Default, Clone, Debug)]
pub struct Garble {
    pub plots: usize,
    pub garbled: usize,
    pub wrong_restarts: usize,
    pub peak_err_ft: f64,
    pub longest_wrong_s: f64,
    pub plots_over_1000: usize,
    pub sum_sq_err: f64,
    pub false_rate_rows: usize,
    pub rows: usize,
}

/// One garble cell: source, scan interval, climbing or level, garble probability. Plain data.
#[derive(Clone, Copy)]
pub struct Cell {
    pub src: Src,
    pub scan_s: f64,
    pub climbing: bool,
    pub p: f64,
}

/// `runs` runs of `n` reports every `scan_s`, each altitude garbled with probability `p` by a
/// uniform draw within +/-5,000 ft of the truth.
pub fn garble_run(cfg: &TrackerConfig, cell: Cell, n: usize, runs: u64, seed0: u64) -> Garble {
    let Cell {
        src,
        scan_s,
        climbing,
        p,
    } = cell;
    let mut g = Garble::default();
    for run in 0..runs {
        let mut rng = Rng(seed0 + 17 * run);
        let mut t = tracker_new(cfg).unwrap();
        let mut out = output_new(cfg.out_capacity);
        let f = frame0();
        let radar = src == Src::Radar;
        let mut wrong_since: Option<f64> = None;
        for i in 0..n {
            let ts = i as f64 * scan_s;
            let tr = garble_truth(ts, climbing);
            let mut m = measure(
                &f,
                ADDR,
                ts,
                &tr,
                if radar { 100.0 } else { SIGMA_POS },
                if radar { None } else { Some(SIGMA_VEL) },
                false,
                &mut rng,
            );
            let garbled = rng.uniform() < p;
            let alt = if garbled {
                tr.alt_ft + 10_000.0 * (rng.uniform() - 0.5)
            } else {
                tr.alt_ft
            };
            m.alt_ft = quantise(alt, src.quant()) as i32;
            m.alt_quant_ft = src.quant() as u16;
            m.vrate_fpm = if src == Src::AdsbRate {
                (tr.vrate_fpm + 64.0 * rng.normal()).round() as i32
            } else {
                NONE_I32
            };
            tracker_update(&mut t, &m, &mut out);
            let Some((row, _, _)) = tracker_predict(&t, ADDR, m.toa_ns) else {
                continue;
            };
            g.plots += 1;
            let err = (f64::from(row.alt_ft) - tr.alt_ft).abs();
            g.peak_err_ft = g.peak_err_ft.max(err);
            g.sum_sq_err += err * err;
            if garbled {
                g.garbled += 1;
                if (alt - tr.alt_ft).abs() > 500.0 && (f64::from(row.alt_ft) - alt).abs() <= 150.0 {
                    g.wrong_restarts += 1;
                }
            }
            if err > 1_000.0 {
                g.plots_over_1000 += 1;
            }
            if err > 500.0 {
                let s0 = *wrong_since.get_or_insert(ts);
                g.longest_wrong_s = g.longest_wrong_s.max(ts - s0 + scan_s);
            } else {
                wrong_since = None;
            }
            if !climbing && f64::from(row.vrate_var_fps2) <= 25.0 {
                g.rows += 1;
                if f64::from(row.vrate_fpm).abs() > 300.0 {
                    g.false_rate_rows += 1;
                }
            }
        }
    }
    g
}

#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn garble_report() {
    println!(
        "{:<13}{:>5}{:>8}{:>5}{:>3} | {:>7}{:>8}{:>9}{:>10}{:>9}{:>9}{:>9}{:>9}",
        "source",
        "scan",
        "profile",
        "p%",
        "k",
        "plots",
        "garbled",
        "wrongRS",
        "longest_s",
        "peak_ft",
        "n>1000",
        "rms_ft",
        "falseVR"
    );
    for (src, scan, n, runs) in [
        (Src::Radar, 12.0, 2_000, 10),
        (Src::AdsbRate, 1.0, 2_000, 10),
        (Src::AdsbRate, 5.0, 2_000, 10),
    ] {
        for climbing in [false, true] {
            for p in [0.0, 0.01, 0.05] {
                for k in [0, 2, 3] {
                    let g = garble_run(
                        &config_k(k),
                        Cell {
                            src,
                            scan_s: scan,
                            climbing,
                            p,
                        },
                        n,
                        runs,
                        77,
                    );
                    println!(
                        "{:<13}{:>5.0}{:>8}{:>5.0}{:>3} | {:>7}{:>8}{:>9}{:>10.0}{:>9.0}{:>9}{:>9.1}{:>9}",
                        src.name(),
                        scan,
                        if climbing { "climb" } else { "level" },
                        p * 100.0,
                        k,
                        g.plots,
                        g.garbled,
                        g.wrong_restarts,
                        g.longest_wrong_s,
                        g.peak_err_ft,
                        g.plots_over_1000,
                        (g.sum_sq_err / g.plots.max(1) as f64).sqrt(),
                        if climbing {
                            "-".to_string()
                        } else {
                            format!("{}/{}", g.false_rate_rows, g.rows)
                        }
                    );
                }
            }
        }
    }
}

/// Chooses between agreement tolerances: on the seed set named by `ALT_SEEDS` (A or B), how many
/// of 80 clean 3,000 ft/min radar climbs (12 s scans) restart on the second refused altitude
/// (follow at 24 s or earlier), and the wrong restarts in 100 runs (200,000 plots) of level
/// radar flight at 12 s with 5% garbled altitudes, with `k` of 2.
#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn tolerance_choice_report() {
    let set = std::env::var("ALT_SEEDS").unwrap_or_else(|_| "A".into());
    let base: u64 = if set == "A" { 1_000 } else { 900_000 };
    let cfg = config_k(2);
    let (mut fast, mut total) = (0, 0);
    for seed in 0..40 {
        for sign in [1.0, -1.0] {
            let ms = make(Src::Radar, sign * 3_000.0, 60.0, 12.0, base + seed);
            let rows = trace(&cfg, Src::Radar, &ms, 60.0);
            let sm = summarise(&rows, ALT0_FT + 13.0 * ((base + seed) % 7) as f64);
            total += 1;
            if sm.follow_s.is_some_and(|s| s <= 24.0) {
                fast += 1;
            }
        }
    }
    let g = garble_run(
        &cfg,
        Cell {
            src: Src::Radar,
            scan_s: 12.0,
            climbing: false,
            p: 0.05,
        },
        2_000,
        100,
        base,
    );
    let g0 = garble_run(
        &config_k(0),
        Cell {
            src: Src::Radar,
            scan_s: 12.0,
            climbing: false,
            p: 0.05,
        },
        2_000,
        100,
        base,
    );
    println!(
        "seeds {set}: 3000 fpm restarted by 24 s: {fast}/{total}; level 5% garble, wrong restarts k=2 {} (off {}), plots over 1000 ft {} (off {}), rms {:.1} (off {:.1}), garbled {}",
        g.wrong_restarts,
        g0.wrong_restarts,
        g.plots_over_1000,
        g0.plots_over_1000,
        (g.sum_sq_err / g.plots as f64).sqrt(),
        (g0.sum_sq_err / g0.plots as f64).sqrt(),
        g.garbled
    );
}
