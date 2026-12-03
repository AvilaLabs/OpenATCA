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
    make_with(src, src.quant(), rate_fpm, level_s, scan_s, seed)
}

/// As [`make`] with the altitude step `quant_ft` instead of the source's.
pub fn make_with(
    src: Src,
    quant_ft: f64,
    rate_fpm: f64,
    level_s: f64,
    scan_s: f64,
    seed: u64,
) -> Vec<Measurement> {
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
        m.alt_ft = quantise(alt, quant_ft) as i32;
        m.alt_quant_ft = quant_ft as u16;
        m.vel_lag_s = 1.0;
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
    trace_q(cfg, src.quant(), ms, level_s)
}

fn trace_q(cfg: &TrackerConfig, quant_ft: f64, ms: &[Measurement], level_s: f64) -> Vec<Plot> {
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
        let var = f64::from(pre.alt_var_ft2) + alt_var(quant_ft);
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

/// What the ADS-B reports of a garble run carry as vertical rate. Plain data.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RateMode {
    /// The true rate with 64 fpm of noise.
    True,
    /// No rate in the report.
    Absent,
    /// A rate unrelated to the truth: uniform within +/-6,000 fpm on every report.
    Wrong,
}

/// One garble cell: source, scan interval, climbing or level, garble probability, the rate the
/// ADS-B reports carry. Plain data.
#[derive(Clone, Copy)]
pub struct Cell {
    pub src: Src,
    pub scan_s: f64,
    pub climbing: bool,
    pub p: f64,
    pub rate: RateMode,
}

/// `runs` runs of `n` reports every `scan_s`, each altitude garbled with probability `p` by a
/// uniform draw within +/-5,000 ft of the truth.
pub fn garble_run(cfg: &TrackerConfig, cell: Cell, n: usize, runs: u64, seed0: u64) -> Garble {
    let Cell {
        src,
        scan_s,
        climbing,
        p,
        rate,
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
            m.vel_lag_s = 1.0;
            m.vrate_fpm = match (src == Src::AdsbRate, rate) {
                (true, RateMode::True) => (tr.vrate_fpm + 64.0 * rng.normal()).round() as i32,
                (true, RateMode::Wrong) => (12_000.0 * (rng.uniform() - 0.5)).round() as i32,
                _ => NONE_I32,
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
        "{:<13}{:>5}{:>8}{:>5} | {:>7}{:>8}{:>9}{:>10}{:>9}{:>9}{:>9}{:>9}",
        "source",
        "scan",
        "profile",
        "p%",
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
                let g = garble_run(
                    &DEFAULT_CONFIG,
                    Cell {
                        src,
                        scan_s: scan,
                        climbing,
                        p,
                        rate: RateMode::True,
                    },
                    n,
                    runs,
                    77,
                );
                println!(
                    "{:<13}{:>5.0}{:>8}{:>5.0} | {:>7}{:>8}{:>9}{:>10.0}{:>9.0}{:>9}{:>9.1}{:>9}",
                    src.name(),
                    scan,
                    if climbing { "climb" } else { "level" },
                    p * 100.0,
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

// ---------------------------------------------------------------- off against on

/// The default configuration with the altitude restart on the reported rate on.
pub fn config_on() -> TrackerConfig {
    TrackerConfig {
        alt_restart_on_rate: true,
        ..DEFAULT_CONFIG
    }
}

/// The seed set of a report: `ALT_SEEDS` is A (the set constants are chosen on) or B (the set
/// they are reported on). Returns the offset added to every seed.
fn seed_offset() -> u64 {
    match std::env::var("ALT_SEEDS").as_deref() {
        Ok("B") => 900_000,
        _ => 0,
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if v.is_empty() {
        f64::NAN
    } else {
        v[((v.len() - 1) as f64 * p).round() as usize]
    }
}

/// One cell of the response table for one configuration: median, 95th percentile and largest
/// seconds to follow, runs that never followed, median and largest peak error.
fn response_cell(
    cfg: &TrackerConfig,
    quant: f64,
    rate: f64,
    scan: f64,
    seeds: u64,
    off: u64,
) -> String {
    let (mut fol, mut peak) = (Vec::new(), Vec::new());
    let mut never = 0;
    let mut runs = 0;
    for seed in off..off + seeds {
        // The climb starts at a random moment between two reports.
        let start = 60.0 + scan * Rng(7919 * seed + 1).uniform();
        for sign in [1.0, -1.0] {
            let ms = make_with(Src::AdsbRate, quant, sign * rate, start, scan, seed);
            let rows = trace_q(cfg, quant, &ms, start);
            let sm = summarise(&rows, ALT0_FT + 13.0 * (seed % 7) as f64);
            runs += 1;
            peak.push(sm.peak_err_ft);
            match sm.follow_s {
                Some(x) => fol.push(x),
                None => never += 1,
            }
        }
    }
    let fmax = fol.iter().copied().fold(0.0, f64::max);
    format!(
        "{:>5.1} {:>5.1} {:>5.1} {:>3}/{:<3} {:>5.0} {:>5.0}",
        pct(&mut fol, 0.5),
        pct(&mut fol, 0.95),
        fmax,
        never,
        runs,
        pct(&mut peak, 0.5),
        peak.iter().copied().fold(0.0, f64::max)
    )
}

/// ADS-B with a vertical rate, level then a climb or descent starting at a random moment between
/// reports, off against on, same seeds: seconds from the start until the tracker's altitude is
/// within 150 ft of the report (300 ft or more from the level), and the peak error.
#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn alt_restart_response_report() {
    let off = seed_offset();
    let (c0, c1) = (DEFAULT_CONFIG, config_on());
    println!("seeds +{off}, 40 seeds x climb and descent; follow med/p95/max s, never/runs, peak med/max ft");
    println!(
        "{:>4} {:>4} {:>5} | {:^41} | {:^41}",
        "scan", "q_ft", "fpm", "off", "on"
    );
    for scan in [1.0, 2.0, 5.0, 10.0] {
        for quant in [25.0, 100.0] {
            for rate in [500.0, 1000.0, 1500.0, 2000.0, 3000.0, 6000.0] {
                println!(
                    "{:>4.0} {:>4.0} {:>5.0} | {} | {}",
                    scan,
                    quant,
                    rate,
                    response_cell(&c0, quant, rate, scan, 40, off),
                    response_cell(&c1, quant, rate, scan, 40, off)
                );
            }
        }
    }
}

/// Garbled single altitudes, off against on, same seeds and the same garbles: 24,000 reports a
/// cell. wrongRS is garbled altitudes more than 500 ft off the truth that the track followed to
/// within 150 ft; longest is the longest stretch with the track more than 500 ft wrong.
#[test]
#[ignore = "report: run with --ignored --nocapture"]
fn alt_restart_garble_report() {
    let off = seed_offset();
    let (c0, c1) = (DEFAULT_CONFIG, config_on());
    println!(
        "seeds +{off}; per cell 12 runs x 2,000 reports; wrongRS/longest_s/peak_ft/n>1000/rms_ft, off | on"
    );
    for scan in [1.0, 5.0, 10.0] {
        for climbing in [false, true] {
            for rate in [RateMode::True, RateMode::Absent, RateMode::Wrong] {
                for p in [0.01, 0.05] {
                    let cell = Cell {
                        src: Src::AdsbRate,
                        scan_s: scan,
                        climbing,
                        p,
                        rate,
                    };
                    let f = |g: &Garble| {
                        format!(
                            "{:>4}/{:>5.0}/{:>5.0}/{:>4}/{:>6.1}",
                            g.wrong_restarts,
                            g.longest_wrong_s,
                            g.peak_err_ft,
                            g.plots_over_1000,
                            (g.sum_sq_err / g.plots.max(1) as f64).sqrt()
                        )
                    };
                    let a = garble_run(&c0, cell, 2_000, 12, 77 + off);
                    let b = garble_run(&c1, cell, 2_000, 12, 77 + off);
                    println!(
                        "scan {:>2.0} {:<5} rate {:<6} p {:>2.0}% reports {} garbled {:>5} | {} | {}",
                        scan,
                        if climbing { "climb" } else { "level" },
                        format!("{rate:?}"),
                        p * 100.0,
                        a.plots,
                        a.garbled,
                        f(&a),
                        f(&b)
                    );
                }
            }
        }
    }
}
