//! Close aircraft on paths that aircraft really flew (w1-10 evidence). Pairs of airborne aircraft
//! that came within 2 NM and 500 ft of each other for 60 s or more, and single aircraft with turns
//! and climbs, are found in a recorded ADS-B clip (adsb.lol, ODbL), stripped of address and
//! callsign, and fed to the same radar model and radar geometry as `radar_split.rs`: once with each
//! aircraft seen by one radar only and once with both radars seeing both, off, free and local
//! tracks. The recorded data stays local: the report prints counts and distributions only, never a
//! row, callsign or address, and the test skips cleanly when the clip is missing. Run:
//! `OPENATCA_DATA=<data root> RE_CLIP=<clip> RE_FROM_H=0 RE_TO_H=6 cargo test --release -p oa-track
//! --test real_encounters -- --ignored --nocapture`.
//! Variables: `OPENATCA_DATA` is the data root the seal guard needs; `RE_CLIP` is the OAF1 clip of
//! ADS-B frames to read (no default; the report skips when it is unset); `RE_FROM_H` and `RE_TO_H`
//! pick the hours of the clip; `RE_MAX_GAP` relaxes the stale limit (15 s by default); `RE_LABEL`
//! names the run.
//! The harness parts (the cell runner, the radar errors, the measures) are copied from
//! `radar_split.rs` so that file can change on its own.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::{frame_new, project, unproject};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_plots_for_sensor, fusion_set_local_tracks,
    fusion_set_radar_split, fusion_tracker,
};
use oa_track::radar::RadarPlot;
use oa_track::{output_clear, tracker_live, tracker_predict};
use std::collections::{BTreeMap, HashMap};

const NM: f64 = 1852.0;
/// Seconds of the run from which the measures count, as in `radar_split.rs`.
const COVER_FROM_S: i64 = 130;
/// A track last fed longer ago than this (three scans) no longer follows anything.
const STALE_S: i64 = 36;
/// Window around the closest point: this many seconds before it, and the rest after (300 s).
const BEFORE_S: f64 = 190.0;
const WINDOW_S: usize = 300;
/// The recorded gaps over this are stale: 15 s, or `RE_MAX_GAP` seconds when the report is asked
/// to relax it (labelled as such in the report).
fn max_gap_s() -> f64 {
    static G: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *G.get_or_init(|| {
        std::env::var("RE_MAX_GAP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(15.0)
    })
}

// ---------------------------------------------------------------- recorded flights

#[derive(Clone, Copy)]
struct Samp {
    t: f64,
    x: f32,
    y: f32,
    alt: i32,
}

struct Series {
    call: [u8; 8],
    s: Vec<Samp>,
}

/// Position at `t` by linear interpolation, if both neighbours are within [`max_gap_s()`].
fn interp(s: &[Samp], t: f64) -> Option<(f64, f64, f64)> {
    let i = s.partition_point(|p| p.t <= t);
    if i == 0 || i >= s.len() {
        return None;
    }
    let (a, b) = (s[i - 1], s[i]);
    let dt = b.t - a.t;
    if dt > max_gap_s() || dt <= 0.0 {
        return None;
    }
    let f = (t - a.t) / dt;
    Some((
        f64::from(a.x) + f * f64::from(b.x - a.x),
        f64::from(a.y) + f * f64::from(b.y - a.y),
        f64::from(a.alt) + f * f64::from(b.alt - a.alt),
    ))
}

/// The airborne reports of the clip between `from_h` and `to_h` hours after its first, one series
/// per address, in a plane around the clip's centre. `None` if the clip is missing or sealed.
fn load(path: &str, from_h: f64, to_h: f64) -> Option<Vec<Series>> {
    if !std::path::Path::new(path).exists() {
        return None;
    }
    let (r, _bad, _dropped, sealed) = oa_truth::clip::read_clip_counted(
        path,
        oa_truth::clip::MAX_CLIP_BYTES,
        oa_truth::clip::MAX_CLIP_ROWS,
    )
    .ok()?;
    assert_eq!(sealed, 0, "the clip has rows in a sealed window");
    let first = *r.time_ns.iter().min()?;
    let (mut la, mut lb, mut oa, mut ob) = (90.0f64, -90.0f64, 180.0f64, -180.0f64);
    for (a, o) in r.lat_e7.iter().zip(&r.lon_e7) {
        let (a, o) = (f64::from(*a) * 1e-7, f64::from(*o) * 1e-7);
        la = la.min(a);
        lb = lb.max(a);
        oa = oa.min(o);
        ob = ob.max(o);
    }
    let frame = frame_new((la + lb) / 2.0, (oa + ob) / 2.0);
    let mut by: BTreeMap<u32, Series> = BTreeMap::new();
    for i in 0..r.icao.len() {
        let t = (r.time_ns[i] - first) as f64 / 1e9;
        if t < from_h * 3600.0 || t >= to_h * 3600.0 {
            continue;
        }
        let alt = r.baro_alt_ft[i];
        if r.flags[i] & oa_adsb::F_GROUND != 0 || alt == oa_adsb::NONE_I32 || alt < 1500 {
            continue;
        }
        let (x, y) = project(
            &frame,
            f64::from(r.lat_e7[i]) * 1e-7,
            f64::from(r.lon_e7[i]) * 1e-7,
        );
        let e = by.entry(r.icao[i]).or_insert(Series {
            call: [0; 8],
            s: Vec::new(),
        });
        if r.callsign[i].iter().any(|c| *c > b' ') {
            e.call = r.callsign[i];
        }
        e.s.push(Samp {
            t,
            x: x as f32,
            y: y as f32,
            alt,
        });
    }
    let mut out: Vec<Series> = by.into_values().collect();
    for s in &mut out {
        s.s.sort_by(|a, b| a.t.total_cmp(&b.t));
        s.s.dedup_by(|b, a| b.t - a.t < 0.05);
    }
    out.retain(|s| s.s.len() >= 20);
    Some(out)
}

// ---------------------------------------------------------------- finding close pairs

/// A pair that stayed within 2 NM and 500 ft for 60 s or more.
#[derive(Clone, Copy)]
struct Enc {
    a: usize,
    b: usize,
    start: f64,
    end: f64,
    tc: f64,
    dmin: f64,
    dvert: f64,
}

struct Run {
    start: f64,
    last: f64,
    dmin: f64,
    tc: f64,
    dvert: f64,
}

/// Every run of 60 s or more with both within `h_m` horizontally and `v_ft` vertically, found at
/// `step` second steps.
fn find_pairs(ss: &[Series], step: f64, h_m: f64, v_ft: f64) -> Vec<Enc> {
    let lo = ss.iter().map(|s| s.s[0].t).fold(f64::INFINITY, f64::min);
    let hi = ss
        .iter()
        .map(|s| s.s[s.s.len() - 1].t)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut open: HashMap<(usize, usize), Run> = HashMap::new();
    let mut done = Vec::new();
    let mut t = lo;
    while t <= hi {
        let mut here: Vec<(usize, (f64, f64, f64))> = Vec::new();
        for (i, s) in ss.iter().enumerate() {
            if s.s[0].t <= t && t <= s.s[s.s.len() - 1].t {
                if let Some(p) = interp(&s.s, t) {
                    here.push((i, p));
                }
            }
        }
        let mut grid: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (n, (_, p)) in here.iter().enumerate() {
            grid.entry(((p.0 / h_m).floor() as i32, (p.1 / h_m).floor() as i32))
                .or_default()
                .push(n);
        }
        let mut touched: Vec<(usize, usize)> = Vec::new();
        for (&(cx, cy), cell) in &grid {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let Some(other) = grid.get(&(cx + dx, cy + dy)) else {
                        continue;
                    };
                    for &m in cell {
                        for &n in other {
                            if m >= n {
                                continue;
                            }
                            let (pa, pb) = (here[m].1, here[n].1);
                            let d = ((pa.0 - pb.0).powi(2) + (pa.1 - pb.1).powi(2)).sqrt();
                            let dv = (pa.2 - pb.2).abs();
                            if d > h_m || dv > v_ft {
                                continue;
                            }
                            let key = (here[m].0.min(here[n].0), here[m].0.max(here[n].0));
                            touched.push(key);
                            let r = open.entry(key).or_insert(Run {
                                start: t,
                                last: t,
                                dmin: f64::INFINITY,
                                tc: t,
                                dvert: dv,
                            });
                            r.last = t;
                            if d < r.dmin {
                                (r.dmin, r.tc, r.dvert) = (d, t, dv);
                            }
                        }
                    }
                }
            }
        }
        touched.sort_unstable();
        let ended: Vec<(usize, usize)> = open
            .iter()
            .filter(|(k, r)| r.last < t && touched.binary_search(k).is_err())
            .map(|(k, _)| *k)
            .collect();
        for k in ended {
            let r = open.remove(&k).unwrap();
            if r.last - r.start >= 60.0 {
                done.push(Enc {
                    a: k.0,
                    b: k.1,
                    start: r.start,
                    end: r.last,
                    tc: r.tc,
                    dmin: r.dmin,
                    dvert: r.dvert,
                });
            }
        }
        t += step;
    }
    for (k, r) in open {
        if r.last - r.start >= 60.0 {
            done.push(Enc {
                a: k.0,
                b: k.1,
                start: r.start,
                end: r.last,
                tc: r.tc,
                dmin: r.dmin,
                dvert: r.dvert,
            });
        }
    }
    done.sort_by(|x, y| x.tc.total_cmp(&y.tc));
    done
}

/// Drops an encounter of a pair whose closest time is within one window (300 s) of one already
/// kept for the same pair, keeping the closer. Returns the rest and how many were removed.
fn dedupe(mut v: Vec<Enc>) -> (Vec<Enc>, usize) {
    v.sort_by(|x, y| (x.a, x.b).cmp(&(y.a, y.b)).then(x.tc.total_cmp(&y.tc)));
    let mut out: Vec<Enc> = Vec::new();
    let mut removed = 0;
    for e in v {
        match out.last_mut() {
            Some(l) if l.a == e.a && l.b == e.b && (e.tc - l.tc).abs() < WINDOW_S as f64 => {
                removed += 1;
                if e.dmin < l.dmin {
                    *l = e;
                }
            }
            _ => out.push(e),
        }
    }
    out.sort_by(|x, y| x.tc.total_cmp(&y.tc));
    (out, removed)
}

#[derive(Default)]
struct Rejects {
    same_callsign: usize,
    constant_offset: usize,
    stale: usize,
    short: usize,
}

/// Why an encounter is not kept, if it is not: the callsigns match, the offset between the two is
/// nearly constant and under 100 m (one aircraft under two addresses), a recorded gap over 15 s in
/// the window, or the window not covered.
fn judge(ss: &[Series], e: &Enc, rej: &mut Rejects) -> bool {
    let (a, b) = (&ss[e.a], &ss[e.b]);
    if a.call.iter().any(|c| *c > b' ') && a.call == b.call {
        rej.same_callsign += 1;
        return false;
    }
    let (mut n, mut sx, mut sy, mut sxx, mut syy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut t = e.start;
    while t <= e.end {
        if let (Some(p), Some(q)) = (interp(&a.s, t), interp(&b.s, t)) {
            let (dx, dy) = (p.0 - q.0, p.1 - q.1);
            n += 1.0;
            sx += dx;
            sy += dy;
            sxx += dx * dx;
            syy += dy * dy;
        }
        t += 2.0;
    }
    if n > 0.0 {
        let (mx, my) = (sx / n, sy / n);
        let sd = ((sxx / n - mx * mx).max(0.0) + (syy / n - my * my).max(0.0)).sqrt();
        if mx.hypot(my) < 100.0 && sd < 30.0 {
            rej.constant_offset += 1;
            return false;
        }
    }
    let (t0, t1) = (e.tc - BEFORE_S, e.tc - BEFORE_S + WINDOW_S as f64);
    for s in [a, b] {
        if s.s[0].t > t0 || s.s[s.s.len() - 1].t < t1 {
            rej.short += 1;
            return false;
        }
    }
    for s in [a, b] {
        let i = s.s.partition_point(|p| p.t < t0).saturating_sub(1);
        let j = s.s.partition_point(|p| p.t <= t1).min(s.s.len() - 1);
        if s.s[i..=j].windows(2).any(|w| w[1].t - w[0].t > max_gap_s()) {
            rej.stale += 1;
            return false;
        }
    }
    true
}

type Pt = (f64, f64, i32);

/// The 1 Hz path of a series over the window starting at `t0`, `None` where it has a gap.
fn path_of(s: &[Samp], t0: f64) -> Option<Vec<Pt>> {
    (0..=WINDOW_S)
        .map(|k| interp(s, t0 + k as f64).map(|p| (p.0, p.1, (p.2 / 100.0).round() as i32 * 100)))
        .collect()
}

/// Moves the paths so that their middle (at `centre_k` s) is at (`x0`, `y0`) and the middle's
/// course over the window is east, the way `radar_split.rs` flies its aircraft.
fn place(paths: &[Vec<Pt>], centre_k: usize, (x0, y0): (f64, f64)) -> Vec<Vec<Pt>> {
    let mid = |k: usize| {
        let n = paths.len() as f64;
        (
            paths.iter().map(|p| p[k].0).sum::<f64>() / n,
            paths.iter().map(|p| p[k].1).sum::<f64>() / n,
        )
    };
    let (m0, m1, mc) = (mid(0), mid(WINDOW_S), mid(centre_k));
    let th = (m1.1 - m0.1).atan2(m1.0 - m0.0);
    let (c, s) = (th.cos(), th.sin());
    paths
        .iter()
        .map(|p| {
            p.iter()
                .map(|&(x, y, a)| {
                    let (dx, dy) = (x - mc.0, y - mc.1);
                    (x0 + dx * c + dy * s, y0 - dx * s + dy * c, a)
                })
                .collect()
        })
        .collect()
}

/// Largest turn rate (degrees a second) of a path, from headings over 10 s, and the altitude
/// range (ft).
fn turn_and_climb(p: &[Pt]) -> (f64, f64) {
    let h = |k: usize| (p[k + 5].1 - p[k - 5].1).atan2(p[k + 5].0 - p[k - 5].0);
    let mut worst = 0.0f64;
    for k in 5..p.len() - 15 {
        let mut d = h(k + 10) - h(k);
        while d > std::f64::consts::PI {
            d -= std::f64::consts::TAU;
        }
        while d < -std::f64::consts::PI {
            d += std::f64::consts::TAU;
        }
        worst = worst.max(d.abs().to_degrees() / 10.0);
    }
    let lo = p.iter().map(|q| q.2).min().unwrap();
    let hi = p.iter().map(|q| q.2).max().unwrap();
    (worst, f64::from(hi - lo))
}

/// Course (degrees) of a series at `t`, from positions 10 s apart.
fn course(s: &[Samp], t: f64) -> Option<f64> {
    let (p, q) = (interp(s, t - 5.0)?, interp(s, t + 5.0)?);
    Some((q.0 - p.0).atan2(q.1 - p.1).to_degrees())
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Shape {
    /// Same course (under 15 degrees) and under 0.5 NM at the closest point.
    Formation,
    /// Same course, 0.5 NM or more apart.
    Parallel,
    Converging,
    Opposite,
}

fn shape_of(ss: &[Series], e: &Enc) -> Shape {
    let (mut sum, mut n) = (0.0, 0.0);
    let mut t = e.start;
    while t <= e.end {
        if let (Some(a), Some(b)) = (course(&ss[e.a].s, t), course(&ss[e.b].s, t)) {
            let mut d = (a - b).abs() % 360.0;
            if d > 180.0 {
                d = 360.0 - d;
            }
            sum += d;
            n += 1.0;
        }
        t += 4.0;
    }
    let d = if n > 0.0 { sum / n } else { 90.0 };
    if d < 15.0 {
        if e.dmin < 0.5 * NM {
            Shape::Formation
        } else {
            Shape::Parallel
        }
    } else if d > 150.0 {
        Shape::Opposite
    } else {
        Shape::Converging
    }
}

// ---------------------------------------------------------------- the radar harness (copied)

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Off,
    Free,
    Local(f64),
}

#[derive(Clone, Copy)]
struct Errs {
    sigma_range_m: f64,
    sigma_az_deg: f64,
    az_bias_deg: f64,
    offset_m: (f64, f64),
    clock_ns: i64,
    period_s: i64,
}

const NO_ERRS: Errs = Errs {
    sigma_range_m: SIGMA_RANGE_M,
    sigma_az_deg: SIGMA_AZ_DEG,
    az_bias_deg: 0.0,
    offset_m: (0.0, 0.0),
    clock_ns: 0,
    period_s: 12,
};

fn at(p: &[Pt], t_s: f64) -> (f64, f64, i32) {
    let k = t_s.clamp(0.0, (p.len() - 1) as f64 - 1e-6);
    let i = k as usize;
    let f = k - i as f64;
    let (a, b) = (p[i], p[i + 1]);
    (
        a.0 + f * (b.0 - a.0),
        a.1 + f * (b.1 - a.1),
        ((f64::from(a.2) + f * f64::from(b.2 - a.2)) / 100.0).round() as i32 * 100,
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Seen {
    /// Each aircraft by one radar only (aircraft i by radar i).
    One,
    /// Every radar sees every aircraft.
    Both,
}

#[allow(clippy::too_many_arguments)]
fn plots_of(
    w: &World,
    site: usize,
    label: u32,
    path: &[Pt],
    (offset_ns, _): (i64, i64),
    e: &Errs,
    rng: &mut Rng,
) -> Vec<RadarPlot> {
    let g = oa_track::radar::radar_geom(&w.sites[site]);
    (0..)
        .map(|k| (10 + e.period_s * k) * NS + offset_ns + i64::from(label) * 10_000_000)
        .take_while(|t| *t <= 299 * NS)
        .map(|t_ns| {
            let (x, y, alt) = at(path, t_ns as f64 / 1e9);
            let (lat, lon) = unproject(&w.frame, x + e.offset_m.0, y + e.offset_m.1).unwrap();
            let h = f64::from(alt) * oa_track::radar::FT_M;
            let (rho, az) = oa_track::radar::polar_of(&g, lat, lon, h);
            RadarPlot {
                time_ns: t_ns + e.clock_ns,
                range_m: rho + e.sigma_range_m * rng.normal(),
                az_deg: (az + e.sigma_az_deg * rng.normal() + e.az_bias_deg).rem_euclid(360.0),
                alt_ft: alt,
                addr: oa_track::NO_ADDR,
                label,
                mode_a: oa_track::radar::NONE_CODE,
            }
        })
        .collect()
}

#[derive(Default, Clone)]
struct Out {
    /// Aircraft-seconds from [`COVER_FROM_S`] with no live track fed by the aircraft's own plots
    /// within [`STALE_S`], and the aircraft-seconds its own track was over 1 NM from it.
    no_track_s: i64,
    off_1nm_s: i64,
    /// Aircraft-runs with any such second.
    no_track_aircraft: usize,
    off_aircraft: usize,
    errs: Vec<f64>,
    wrong_joins: usize,
    /// Wrong-join keys where one radar's own plots mix both aircraft (3 or more of each), and the
    /// rest, where each radar's plots are of one aircraft and the key joins the radars.
    wj_one_radar: usize,
    wj_cross: usize,
    wj_unclear: usize,
    /// Share of the commonest aircraft in each radar's plots (3 or more) on a wrong-join key.
    purity: Vec<f64>,
    dup_s: i64,
    last_dup_s: Option<i64>,
    joins: u64,
}

/// How a key fed by plots of two aircraft is mixed.
#[derive(Debug, PartialEq, Clone, Copy)]
enum WjClass {
    /// Some radar supplied 3 or more plots of each of two aircraft.
    OneRadarMixed,
    /// Each radar with 3 or more plots is at least 90 % one aircraft, and the radars disagree
    /// about which.
    CrossRadar,
    Unclear,
}

/// Classifies a key from its plot counts by (radar ordinal in the site list, aircraft), and
/// returns each radar's purity (share of its commonest aircraft; radars with 3 plots or more).
/// The radars are the ones present on the key, whatever their ordinals.
fn classify(per: &BTreeMap<(u16, u32), usize>) -> (WjClass, Vec<f64>) {
    let mut radars: Vec<u16> = per.keys().map(|k| k.0).collect();
    radars.dedup();
    let mut mixed = false;
    let mut pur = Vec::new();
    let mut top: Vec<u32> = Vec::new();
    let mut all_pure = true;
    for r in radars {
        let counts: Vec<(u32, usize)> = per
            .iter()
            .filter(|((rr, _), _)| *rr == r)
            .map(|((_, l), n)| (*l, *n))
            .collect();
        let total: usize = counts.iter().map(|c| c.1).sum();
        mixed |= counts.iter().filter(|c| c.1 >= 3).count() > 1;
        if total < 3 {
            continue;
        }
        let (l, n) = counts
            .iter()
            .copied()
            .max_by_key(|c| (c.1, std::cmp::Reverse(c.0)))
            .unwrap();
        let p = n as f64 / total as f64;
        pur.push(p);
        all_pure &= p >= 0.9;
        top.push(l);
    }
    let class = if mixed {
        WjClass::OneRadarMixed
    } else if all_pure && top.len() >= 2 && top.iter().any(|l| *l != top[0]) {
        WjClass::CrossRadar
    } else {
        WjClass::Unclear
    };
    (class, pur)
}

/// A fresh track: its key, forecast position, position at its last plot and that plot's time.
type Fresh = (u32, (f64, f64), (f64, f64), i64);

/// One run of the paths (one or two aircraft, placed by [`place`] about the radars) with this seed.
#[allow(clippy::too_many_lines)]
fn run(paths: &[Vec<Pt>], seen: Seen, err: bool, seed: u64, mode: Mode) -> Out {
    let mut w = world(16, 8);
    let mut rng = Rng::from_seed(seed);
    let radars = [8usize, 9usize];
    let errs: Vec<Errs> = (0..2)
        .map(|i| {
            if !err {
                return NO_ERRS;
            }
            let ang = std::f64::consts::TAU * rng.unit();
            let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
            let off = 0.16 * 1852.0;
            Errs {
                sigma_range_m: if i == 0 {
                    25.0 * 0.3048
                } else {
                    100.0 * 0.3048
                },
                sigma_az_deg: (if i == 0 { 1e-3f64 } else { 3e-3f64 }).to_degrees(),
                az_bias_deg: sign * 0.13,
                offset_m: (off * ang.cos(), off * ang.sin()),
                clock_ns: if i == 1 { 2 * NS } else { 0 },
                period_s: if i == 1 { 5 } else { 12 },
            }
        })
        .collect();
    if err {
        w.sites[radars[1]].period_ns = 5 * NS;
    }
    let n = paths.len();
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for (i, (&site, off)) in radars.iter().zip([0i64, NS / 10]).enumerate() {
        for (label, path) in paths.iter().enumerate() {
            if seen == Seen::One && n == 2 && label != i {
                continue;
            }
            plots[site].extend(plots_of(
                &w,
                site,
                label as u32,
                path,
                (off, 0),
                &errs[i],
                &mut rng,
            ));
        }
        plots[site].sort_by_key(|p| p.time_ns);
    }
    let mut f = network_fusion(&w.sites, true, 4096);
    match mode {
        Mode::Off => {}
        Mode::Free => fusion_set_radar_split(&mut f, true, true),
        Mode::Local(m) => fusion_set_local_tracks(&mut f, true, m),
    }
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut o = Out::default();
    // Last plot time on each key by aircraft, read from the assignment log as it grows.
    let mut last: BTreeMap<(u32, u32), i64> = BTreeMap::new();
    let mut read = 0usize;
    let (mut gone, mut offr) = ([false; 2], [false; 2]);
    for sec in 1..=WINDOW_S as i64 {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let mut to = next[si];
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > next[si] {
                assert!(fusion_plots_for_sensor(
                    &mut f,
                    w.sites[si].sensor,
                    &list[next[si]..to]
                ));
            }
            next[si] = to;
        }
        fusion_advance(&mut f, until, &mut out);
        output_clear(&mut out);
        let a = fusion_assign_log(&f);
        for i in read..a.key.len() {
            let e = last.entry((a.key[i], a.label[i])).or_insert(0);
            *e = (*e).max(a.t_ns[i]);
        }
        read = a.key.len();
        // Tracks fed within STALE_S, with their position forecast to the second and at the last plot.
        let mut fresh: Vec<Fresh> = Vec::new();
        for (k, _) in tracker_live(fusion_tracker(&f)) {
            let Some((row, _, lastp)) = tracker_predict(fusion_tracker(&f), k, until) else {
                continue;
            };
            if (until - lastp) / NS > STALE_S {
                continue;
            }
            let p = project(
                &w.frame,
                f64::from(row.lat_e7) / 1e7,
                f64::from(row.lon_e7) / 1e7,
            );
            let Some((row, _, _)) = tracker_predict(fusion_tracker(&f), k, lastp) else {
                continue;
            };
            let q = project(
                &w.frame,
                f64::from(row.lat_e7) / 1e7,
                f64::from(row.lon_e7) / 1e7,
            );
            fresh.push((k, p, q, lastp));
        }
        let d =
            |p: (f64, f64), q: (f64, f64, i32)| ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt();
        if sec >= COVER_FROM_S {
            for (l, path) in paths.iter().enumerate() {
                let tr = at(path, sec as f64);
                let own: Vec<f64> = fresh
                    .iter()
                    .filter(|(k, ..)| {
                        last.get(&(*k, l as u32))
                            .is_some_and(|t| until - *t <= STALE_S * NS)
                    })
                    .map(|(_, p, ..)| d(*p, tr))
                    .collect();
                if own.is_empty() {
                    o.no_track_s += 1;
                    gone[l] = true;
                } else {
                    let best = own.iter().copied().fold(f64::INFINITY, f64::min);
                    o.errs.push(best);
                    if best > NM {
                        o.off_1nm_s += 1;
                        offr[l] = true;
                    }
                }
            }
        }
        if n == 1 && sec >= 40 {
            let near = fresh
                .iter()
                .filter(|(_, _, q, lastp)| d(*q, at(&paths[0], *lastp as f64 / 1e9)) <= NM)
                .count();
            if near >= 2 {
                o.dup_s += 1;
                o.last_dup_s = Some(sec);
            }
        }
    }
    o.no_track_aircraft = gone.iter().filter(|g| **g).count();
    o.off_aircraft = offr.iter().filter(|g| **g).count();
    let a = fusion_assign_log(&f);
    let mut cnt: BTreeMap<u32, BTreeMap<u32, usize>> = BTreeMap::new();
    for i in 0..a.key.len() {
        *cnt.entry(a.key[i])
            .or_default()
            .entry(a.label[i])
            .or_default() += 1;
    }
    o.wrong_joins = cnt
        .values()
        .filter(|c| c.values().filter(|n| **n >= 3).count() > 1)
        .count();
    for (key, c) in &cnt {
        if c.values().filter(|n| **n >= 3).count() > 1 {
            // One radar's own plots on the key mix both aircraft, or each radar's are of one
            // aircraft and the key joins the radars wrongly.
            let mut per: BTreeMap<(u16, u32), usize> = BTreeMap::new();
            for i in (0..a.key.len()).filter(|&i| a.key[i] == *key) {
                *per.entry((a.radar[i], a.label[i])).or_default() += 1;
            }
            let (class, pur) = classify(&per);
            o.purity.extend(pur);
            match class {
                WjClass::OneRadarMixed => o.wj_one_radar += 1,
                WjClass::CrossRadar => o.wj_cross += 1,
                WjClass::Unclear => o.wj_unclear += 1,
            }
        }
    }
    o.joins = oa_track::fusion::fusion_local_stats(&f).joins;
    o
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p) as usize]
}

/// All runs of a case, three threads.
fn runs_of(cases: &[Vec<Vec<Pt>>], seen: Seen, err: bool, mode: Mode) -> Vec<Out> {
    let idx: Vec<usize> = (0..cases.len()).collect();
    let mut outs: Vec<(usize, Out)> = std::thread::scope(|sc| {
        let hs: Vec<_> = idx
            .chunks(idx.len().div_ceil(3).max(1))
            .map(|ch| {
                sc.spawn(move || {
                    ch.iter()
                        .map(|&i| (i, run(&cases[i], seen, err, 1 + i as u64, mode)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    outs.sort_by_key(|(i, _)| *i);
    outs.into_iter().map(|(_, o)| o).collect()
}

fn line(name: &str, mname: &str, outs: &[Out]) -> (i64, String) {
    let n = outs.len();
    let hid = outs.iter().filter(|o| o.no_track_s > 0).count();
    let secs: i64 = outs.iter().map(|o| o.no_track_s).sum();
    let off = outs.iter().filter(|o| o.off_1nm_s > 0).count();
    let offs: i64 = outs.iter().map(|o| o.off_1nm_s).sum();
    let dups: Vec<&Out> = outs.iter().filter(|o| o.dup_s > 0).collect();
    let dsec: i64 = dups.iter().map(|o| o.dup_s).sum();
    let jt =
        dups.iter().filter_map(|o| o.last_dup_s).sum::<i64>() as f64 / dups.len().max(1) as f64;
    let mut errs: Vec<f64> = outs.iter().flat_map(|o| o.errs.iter().copied()).collect();
    (
        secs + offs,
        format!(
            "{name} | {mname} | runs {n} | no own track: runs {hid} secs {secs} | track >1 NM off: runs {off} secs {offs} | wrong joins {} | duplicates (single): runs {} secs {dsec} last-dup t {jt:.0} s | err p50 {:.0} p95 {:.0} m | joins {}\n",
            outs.iter().map(|o| o.wrong_joins).sum::<usize>(),
            dups.len(),
            pct(&mut errs, 0.5),
            pct(&mut errs, 0.95),
            outs.iter().map(|o| o.joins).sum::<u64>(),
        ),
    )
}

// ---------------------------------------------------------------- the report

fn env(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

fn hist(name: &str, edges: &[f64], vals: &[f64]) -> String {
    let mut s = format!("  {name}:");
    for w in edges.windows(2) {
        let c = vals.iter().filter(|v| **v >= w[0] && **v < w[1]).count();
        s += &format!(" [{:.2},{:.2}) {c};", w[0], w[1]);
    }
    s + "\n"
}

/// The pairs and singles of the clip `RE_CLIP` between `RE_FROM_H` and `RE_TO_H` hours, in every
/// mode. Aggregates only. `RE_LABEL` names the run.
// REQ: OA-TRK-323
#[test]
#[ignore = "report: needs a recorded clip and OPENATCA_DATA"]
#[allow(clippy::too_many_lines)]
fn real_encounters_report() {
    let Ok(clip) = std::env::var("RE_CLIP") else {
        println!("RE_CLIP is not set: skipped");
        return;
    };
    let (from_h, to_h): (f64, f64) = (
        env("RE_FROM_H", "0").parse().unwrap(),
        env("RE_TO_H", "1000").parse().unwrap(),
    );
    let Some(ss) = load(&clip, from_h, to_h) else {
        println!("clip missing: skipped");
        return;
    };
    let span = ss
        .iter()
        .map(|s| s.s[s.s.len() - 1].t)
        .fold(0.0f64, f64::max)
        - ss.iter().map(|s| s.s[0].t).fold(f64::INFINITY, f64::min);
    let mut gaps: Vec<f64> = ss
        .iter()
        .flat_map(|s| s.s.windows(2).map(|w| w[1].t - w[0].t))
        .collect();
    let (g50, g90) = (pct(&mut gaps, 0.5), pct(&mut gaps, 0.9));
    let over = gaps.iter().filter(|g| **g > 15.0).count() as f64 / gaps.len().max(1) as f64;
    let mut text = format!(
        "recorded gaps between reports: median {g50:.1} s, p90 {g90:.1} s, over 15 s {:.1} %; stale limit used {} s\n[{}] aircraft series {} spanning {:.2} h\n",
        100.0 * over,
        max_gap_s(),
        env("RE_LABEL", "?"),
        ss.len(),
        span / 3600.0
    );
    // Pairs.
    let found = find_pairs(&ss, 2.0, 2.0 * NM, 500.0);
    let mut rej = Rejects::default();
    let kept: Vec<Enc> = found
        .iter()
        .copied()
        .filter(|e| judge(&ss, e, &mut rej))
        .collect();
    let (kept, dups_removed) = dedupe(kept);
    text += &format!(
        "pairs found {}; rejected: same callsign {}, constant offset under 100 m {}, stale gap over 15 s {}, window not covered {}; same pair again within 300 s removed {dups_removed}; kept {}\n",
        found.len(),
        rej.same_callsign,
        rej.constant_offset,
        rej.stale,
        rej.short,
        kept.len()
    );
    let d: Vec<f64> = kept.iter().map(|e| e.dmin / NM).collect();
    let v: Vec<f64> = kept.iter().map(|e| e.dvert).collect();
    text += &hist(
        "closest horizontal NM",
        &[0.0, 0.25, 0.5, 1.0, 1.5, 2.01],
        &d,
    );
    text += &hist(
        "vertical ft at closest",
        &[0.0, 100.0, 200.0, 300.0, 400.0, 500.01],
        &v,
    );
    let shapes: Vec<Shape> = kept.iter().map(|e| shape_of(&ss, e)).collect();
    let count = |s: Shape| shapes.iter().filter(|x| **x == s).count();
    text += &format!(
        "  shape: formation-like (same course, under 0.5 NM) {}; parallel-like (same course, 0.5 NM or more) {}; converging {}; opposite {}\n",
        count(Shape::Formation),
        count(Shape::Parallel),
        count(Shape::Converging),
        count(Shape::Opposite)
    );
    let cases: Vec<Vec<Vec<Pt>>> = {
        let w = world(16, 8);
        let at0 = ((w.xy[8].0 + w.xy[9].0) / 2.0, w.xy[8].1 + 40_000.0);
        kept.iter()
            .filter_map(|e| {
                let t0 = e.tc - BEFORE_S;
                let p = [path_of(&ss[e.a].s, t0)?, path_of(&ss[e.b].s, t0)?];
                Some(place(&p, BEFORE_S as usize, at0))
            })
            .collect()
    };
    text += &format!("pairs tested {}\n", cases.len());
    let mut lines: Vec<(i64, String)> = Vec::new();
    let modes = [
        ("off", Mode::Off),
        ("free", Mode::Free),
        ("L400", Mode::Local(400.0)),
    ];
    for (sn, seen) in [
        ("each by one radar", Seen::One),
        ("both radars both", Seen::Both),
    ] {
        for err in [false, true] {
            for (mn, mode) in modes {
                if cases.is_empty() {
                    continue;
                }
                let outs = runs_of(&cases, seen, err, mode);
                lines.push(line(&format!("PAIRS {sn} err{}", u8::from(err)), mn, &outs));
            }
        }
    }
    // Wrong joins with both radars seeing both, no ATC-302 errors: per pair, its closest
    // distance bin, vertical bin and shape, and whether the mixed key's plots came from one radar
    // or from both. Counts only, in no particular order.
    if !cases.is_empty() {
        let kept_ok: Vec<&Enc> = kept
            .iter()
            .filter(|e| {
                path_of(&ss[e.a].s, e.tc - BEFORE_S).is_some()
                    && path_of(&ss[e.b].s, e.tc - BEFORE_S).is_some()
            })
            .collect();
        for (mn, mode) in modes {
            let outs = runs_of(&cases, Seen::Both, false, mode);
            let mut table: BTreeMap<String, usize> = BTreeMap::new();
            for (o, e) in outs.iter().zip(&kept_ok) {
                if o.wrong_joins == 0 {
                    continue;
                }
                let db = ["<0.25 NM", "0.25-0.5", "0.5-1", "1-1.5", "1.5-2"][[0.25, 0.5, 1.0, 1.5]
                    .iter()
                    .filter(|b| e.dmin / NM >= **b)
                    .count()];
                let vb = ["<100 ft", "100-200", "200-300", "300-400", "400-500"][[
                    100.0, 200.0, 300.0, 400.0,
                ]
                .iter()
                .filter(|b| e.dvert >= **b)
                .count()];
                let k = format!(
                    "{mn}: dist {db}, vert {vb}, {:?}, keys: one radar mixed {}, cross-radar {}, unclear {}",
                    shape_of(&ss, e),
                    o.wj_one_radar,
                    o.wj_cross,
                    o.wj_unclear
                );
                *table.entry(k).or_default() += 1;
            }
            let sum = |f: fn(&Out) -> usize| outs.iter().map(f).sum::<usize>();
            let mut pur: Vec<f64> = outs.iter().flat_map(|o| o.purity.iter().copied()).collect();
            text += &format!(
                "WRONG JOINS both-see-both err0 {mn}: one radar mixed {}, cross-radar {}, unclear {}\n",
                sum(|o| o.wj_one_radar),
                sum(|o| o.wj_cross),
                sum(|o| o.wj_unclear)
            );
            text += &hist(
                "  purity per radar (share of commonest aircraft)",
                &[0.0, 0.5, 0.6, 0.7, 0.8, 0.9, 1.001],
                &pur,
            );
            pur.clear();
            for (k, n) in table {
                text += &format!("  {n} pair(s): {k}\n");
            }
        }
    }
    // Singles, stratified by the largest turn rate.
    let bands = [0.0, 0.1, 0.5, 1.5, 1e9];
    let mut cand: Vec<Vec<(usize, Vec<Pt>)>> = vec![Vec::new(); 4];
    let w = world(16, 8);
    let at0 = ((w.xy[8].0 + w.xy[9].0) / 2.0, w.xy[8].1 + 40_000.0);
    for (i, s) in ss.iter().enumerate() {
        let mut t0 = s.s[0].t;
        let end = s.s[s.s.len() - 1].t;
        while t0 + WINDOW_S as f64 <= end {
            if let Some(p) = path_of(&s.s, t0) {
                let sp = ((p[WINDOW_S].0 - p[0].0).hypot(p[WINDOW_S].1 - p[0].1)) / WINDOW_S as f64;
                if sp > 40.0 {
                    let (tr, _) = turn_and_climb(&p);
                    if let Some(b) = (0..4).find(|b| tr >= bands[*b] && tr < bands[b + 1]) {
                        cand[b].push((i, p));
                    }
                    break;
                }
            }
            t0 += 60.0;
        }
    }
    let mut singles: Vec<Vec<Vec<Pt>>> = Vec::new();
    let mut per_band = Vec::new();
    for c in &cand {
        let take = 75.min(c.len());
        per_band.push((c.len(), take));
        for j in 0..take {
            let (_, p) = &c[j * c.len() / take.max(1)];
            singles.push(place(std::slice::from_ref(p), WINDOW_S / 2, at0));
        }
    }
    text += &format!(
        "singles: candidates and taken per turn-rate band [<0.1, 0.1-0.5, 0.5-1.5, >=1.5 deg/s] {per_band:?}; total {}\n",
        singles.len()
    );
    for err in [false, true] {
        for (mn, mode) in modes {
            if singles.is_empty() {
                continue;
            }
            let outs = runs_of(&singles, Seen::Both, err, mode);
            lines.push(line(
                &format!("SINGLES both radars err{}", u8::from(err)),
                mn,
                &outs,
            ));
            // By band.
            let mut at = 0;
            for (bi, (_, take)) in per_band.iter().enumerate() {
                lines.push(line(
                    &format!("  SINGLES band{bi} err{}", u8::from(err)),
                    mn,
                    &outs[at..at + take],
                ));
                at += take;
            }
        }
    }
    lines.sort_by_key(|l| std::cmp::Reverse(l.0));
    text += "cells, worst first (seconds without own track plus seconds over 1 NM):\n";
    for (_, l) in &lines {
        text += l;
    }
    println!("\n{text}");
}

// ---------------------------------------------------------------- tests of the reader and finder

fn straight(call: u8, x0: f32, y0: f32, vx: f32, alt: i32, n: usize) -> Series {
    Series {
        call: [call; 8],
        s: (0..n)
            .map(|k| Samp {
                t: k as f64 * 2.0,
                x: x0 + vx * k as f32 * 2.0,
                y: y0,
                alt,
            })
            .collect(),
    }
}

// REQ: OA-TRK-323
#[test]
fn the_finder_keeps_a_pair_that_stays_close_and_drops_one_that_passes() {
    let close = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'B', 0.0, 1000.0, 100.0, 20_200, 400),
    ];
    let e = find_pairs(&close, 2.0, 2.0 * NM, 500.0);
    assert_eq!(e.len(), 1);
    assert!((e[0].dmin - 1000.0).abs() < 1.0);
    assert!((e[0].dvert - 200.0).abs() < 1.0);
    // Opposite courses at 200 m/s closing speed are inside 2 NM for 37 s: not a pair.
    let pass = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'B', 80_000.0, 500.0, -100.0, 20_000, 400),
    ];
    assert!(find_pairs(&pass, 2.0, 2.0 * NM, 500.0).is_empty());
    let fast = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'B', 80_000.0, 500.0, -400.0, 20_000, 400),
    ];
    assert!(find_pairs(&fast, 2.0, 2.0 * NM, 500.0).is_empty());
    let apart = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'B', 0.0, 1000.0, 100.0, 21_000, 400),
    ];
    assert!(find_pairs(&apart, 2.0, 2.0 * NM, 500.0).is_empty());
}

// REQ: OA-TRK-323
#[test]
fn the_judge_rejects_one_aircraft_under_two_addresses_and_stale_gaps() {
    let mut r = Rejects::default();
    let same = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'A', 0.0, 1000.0, 100.0, 20_000, 400),
    ];
    let e = find_pairs(&same, 2.0, 2.0 * NM, 500.0)[0];
    assert!(!judge(&same, &e, &mut r));
    assert_eq!(r.same_callsign, 1);
    let twin = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'B', 0.0, 60.0, 100.0, 20_000, 400),
    ];
    let e = find_pairs(&twin, 2.0, 2.0 * NM, 500.0)[0];
    assert!(!judge(&twin, &e, &mut r));
    assert_eq!(r.constant_offset, 1);
    let mut gap = [
        straight(b'A', 0.0, 0.0, 100.0, 20_000, 400),
        straight(b'B', 0.0, 1000.0, 100.0, 20_000, 400),
    ];
    let mid = Enc {
        tc: 400.0,
        ..find_pairs(&gap, 2.0, 2.0 * NM, 500.0)[0]
    };
    assert!(judge(&gap, &mid, &mut r));
    gap[1].s.retain(|p| !(300.0..330.0).contains(&p.t));
    assert!(!judge(&gap, &mid, &mut r));
    assert_eq!(r.stale, 1);
}

// REQ: OA-TRK-323
#[test]
fn place_puts_the_middle_at_the_target_flying_east_and_keeps_the_separation() {
    let p = |dy: f64| -> Vec<Pt> {
        (0..=WINDOW_S)
            .map(|k| (5.0 * k as f64 * 0.6, 5.0 * k as f64 * 0.8 + dy, 20_000))
            .collect()
    };
    let placed = place(&[p(0.0), p(500.0)], 190, (1000.0, 2000.0));
    let (a, b) = (placed[0][190], placed[1][190]);
    assert!(((a.0 + b.0) / 2.0 - 1000.0).abs() < 1e-6 && ((a.1 + b.1) / 2.0 - 2000.0).abs() < 1e-6);
    assert!(((a.0 - b.0).hypot(a.1 - b.1) - 500.0).abs() < 1e-6);
    assert!((placed[0][WINDOW_S].1 - placed[0][0].1).abs() < 1e-6);
    assert!(placed[0][WINDOW_S].0 > placed[0][0].0);
}

// REQ: OA-TRK-323
#[test]
fn the_turn_measure_reads_a_straight_line_as_zero_and_a_turn_as_its_rate() {
    let line: Vec<Pt> = (0..=WINDOW_S)
        .map(|k| (100.0 * k as f64, 0.0, 20_000))
        .collect();
    assert!(turn_and_climb(&line).0 < 1e-9);
    let (v, rate) = (100.0f64, 2.0f64.to_radians());
    let r = v / rate;
    let arc: Vec<Pt> = (0..=WINDOW_S)
        .map(|k| {
            let a = rate * k as f64;
            (r * a.sin(), r * (1.0 - a.cos()), 20_000 + k as i32 * 10)
        })
        .collect();
    let (t, c) = turn_and_climb(&arc);
    assert!((t - 2.0).abs() < 0.05, "{t}");
    assert!((c - 3000.0).abs() < 1.0);
}

// REQ: OA-TRK-323
#[test]
fn a_missing_clip_skips_cleanly() {
    assert!(load("/nonexistent/clip.oaf", 0.0, 1.0).is_none());
}

// REQ: OA-TRK-323
#[test]
fn the_wrong_join_classifier_reads_radars_by_their_ordinals() {
    let m = |v: &[((u16, u32), usize)]| v.iter().copied().collect::<BTreeMap<_, _>>();
    // Radar 8 supplies 4 plots of each aircraft: one radar mixed.
    let (c, _) = classify(&m(&[((8, 0), 4), ((8, 1), 4), ((9, 0), 5)]));
    assert_eq!(c, WjClass::OneRadarMixed);
    // Radar 8 is aircraft 0, radar 9 aircraft 1, both pure: cross-radar.
    let (c, p) = classify(&m(&[((8, 0), 9), ((9, 1), 10)]));
    assert_eq!(c, WjClass::CrossRadar);
    assert_eq!(p, [1.0, 1.0]);
    // Radar 8 is 80 % aircraft 0 (2 plots of the other): neither.
    let (c, _) = classify(&m(&[((8, 0), 8), ((8, 1), 2), ((9, 1), 10)]));
    assert_eq!(c, WjClass::Unclear);
    // Both radars agree on one aircraft: unclear, not a cross-radar join.
    let (c, _) = classify(&m(&[((8, 0), 9), ((9, 0), 10), ((9, 1), 1)]));
    assert_eq!(c, WjClass::Unclear);
}
