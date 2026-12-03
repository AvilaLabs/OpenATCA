//! Measurement: can a radar's coverage be learned from aircraft whose position is known from
//! ADS-B, well enough for the per-radar silence history of `radar_history.rs` to use it? The
//! history only works where we know what each radar can see; the product has no coverage model.
//! Wherever an ADS-B aircraft was, a radar either reported it or did not, so each radar gets a
//! fixed grid of (range, azimuth, altitude) cells with two counts, scans seen and scans missed.
//! This file builds nothing in the product. It replays the scenarios of `radar_history.rs` through
//! the real fusion, reads its assignment log, and folds the history three ways side by side: with
//! the scenario's own coverage (truth), with the learned map, and with no coverage (every scan of
//! the radar counts).
//!
//! The reports are `#[ignore]`d for their size and need a recorded clip. Run in release mode:
//! `LC_CLIP=<clip> cargo test --release -p oa-track --test learned_coverage -- --ignored
//! --nocapture learned_coverage_report_set0` (and `..._set1_heldout`, `..._volume`).
//! Variables: `LC_CLIP` is the OAF1 clip of recorded ADS-B frames (no default; reports skip when it
//! is unset); `LC_LEARN_H` the hours learned from, from the first frame (6 by default);
//! `LC_TEST_TO_H` the end hour of the test window, which starts where learning ends (24).
//!
//! Definitions (all in this file, none in the product):
//! * Grid: range bins of 10 NM from 10 to 250 NM, azimuth bins of 5 degrees, altitude bands 0-3,
//!   3-6, 6-10, 10-18, 18-28 and 28+ thousand ft. A cell holds scans seen and scans missed.
//! * KNOWN SEEN: at least 30 scans and the one-sided 95 % Wilson lower bound of the detection rate
//!   at least 0.80. KNOWN BLIND: at least 30 scans and the upper bound at most 0.20. Everything
//!   else is UNKNOWN. Silence counts only in KNOWN SEEN cells; unknown is never taken as either.
//!   ASSUMPTION: scans of one aircraft are treated as independent, which they are not (an aircraft
//!   crosses a cell in about five scans), so the bound is looser than its name.
//! * The ADS-B aircraft are recorded, never invented. The radar that learns is placed at the
//!   centre of the clip's frame. The scenario's radar B uses the grid by the polar position of the
//!   track as seen from B, so the cell looked up is a cell of the learning radar at the same
//!   range, azimuth and altitude.
//! * True coverage, which the learner never sees: line of sight over a smooth 4/3 earth, a blocked
//!   azimuth sector with a higher floor, detection 0.95 clear and 0.70 within 10 NM of the edge,
//!   and a cone of silence. REAL RADAR MISSES ARE NOT AVAILABLE: every miss here is drawn from
//!   that model, so the learner is only tested against a world that has the shape it assumes.
//! * Guard (proposed): a scan in which the radar also missed most (under half) of the ADS-B
//!   aircraft that sit in KNOWN SEEN cells, with at least 10 such aircraft, does not count its
//!   silence. It is evaluated on the recorded traffic of the test window, at a fixed hour.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::needless_range_loop
)]

mod network_world;

use network_world::*;
use oa_geo::aeqd::{frame_new, project, unproject};
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_advance, fusion_assign_log, fusion_plots_for_sensor, fusion_set_radar_split,
    fusion_tracker,
};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, FT_M, NONE_CODE};
use oa_track::{output_clear, tracker_live, NO_ADDR, O_RADARS_SPLIT};
use std::collections::BTreeMap;

const NM: f64 = 1852.0;
const SCANS: i64 = 24;
const RUN_S: i64 = 300;
const CONFIRM_S: f64 = 34.0;
const OUTAGE_AT: i64 = 8;
const NS_TRIED: [u16; 9] = [1, 2, 3, 4, 5, 6, 8, 10, 12];
const CHOSEN_N: u16 = 8;
const SCAN_S: f64 = 12.0;

// ---------------------------------------------------------------- the learned grid

const R_BINS: usize = 24;
const AZ_BINS: usize = 72;
const ALT_BINS: usize = 6;
const CELLS: usize = R_BINS * AZ_BINS * ALT_BINS;
const ALT_EDGES_FT: [i32; 5] = [3_000, 6_000, 10_000, 18_000, 28_000];
const BAND_NAMES: [&str; ALT_BINS] = ["0-3k", "3-6k", "6-10k", "10-18k", "18-28k", "28k+"];
const MIN_SCANS: u32 = 30;
const SEEN_LOWER: f64 = 0.80;
const BLIND_UPPER: f64 = 0.20;
const Z95: f64 = 1.645;

/// One cell: scans seen and scans missed.
type Cnt = [u16; 2];

/// The per-radar state: one count pair per cell, 41 472 bytes.
struct Grid {
    c: Vec<Cnt>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Know {
    Seen,
    Blind,
    Unknown,
}

fn band(alt_ft: i32) -> usize {
    ALT_EDGES_FT.iter().take_while(|e| alt_ft >= **e).count()
}

/// Cell index of a position, `None` outside 10 to 250 NM.
fn cell_of(rho_nm: f64, az_deg: f64, alt_ft: i32) -> Option<usize> {
    if !(10.0..250.0).contains(&rho_nm) {
        return None;
    }
    let r = ((rho_nm - 10.0) / 10.0) as usize;
    let a = ((az_deg.rem_euclid(360.0) / 5.0) as usize).min(AZ_BINS - 1);
    Some((band(alt_ft) * AZ_BINS + a) * R_BINS + r)
}

/// One-sided 95 % Wilson bound on a rate: lower if `lower`, else upper.
fn wilson(k: u32, n: u32, lower: bool) -> f64 {
    let (k, n) = (f64::from(k), f64::from(n));
    let p = k / n;
    let z2 = Z95 * Z95;
    let mid = p + z2 / (2.0 * n);
    let half = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt();
    let d = 1.0 + z2 / n;
    if lower {
        (mid - half) / d
    } else {
        (mid + half) / d
    }
}

fn know(c: Cnt) -> Know {
    let (s, m) = (u32::from(c[0]), u32::from(c[1]));
    let n = s + m;
    if n < MIN_SCANS {
        Know::Unknown
    } else if wilson(s, n, true) >= SEEN_LOWER {
        Know::Seen
    } else if wilson(s, n, false) <= BLIND_UPPER {
        Know::Blind
    } else {
        Know::Unknown
    }
}

impl Grid {
    fn new() -> Grid {
        Grid {
            c: vec![[0, 0]; CELLS],
        }
    }
    fn add(&mut self, i: usize, seen: bool) {
        let c = &mut self.c[i];
        if c[0] == u16::MAX || c[1] == u16::MAX {
            c[0] /= 2;
            c[1] /= 2;
        }
        c[usize::from(!seen)] += 1;
    }
    fn at(&self, rho_nm: f64, az: f64, alt_ft: i32) -> Know {
        cell_of(rho_nm, az, alt_ft).map_or(Know::Unknown, |i| know(self.c[i]))
    }
}

// ---------------------------------------------------------------- true coverage

/// The simulation's true coverage; the learner never sees it.
#[derive(Clone, Copy, Debug)]
struct Truth {
    max_nm: f64,
    /// Blocked azimuth sector: edge azimuth, side (+1 or -1) and width 90 degrees; below `floor_ft`
    /// nothing is seen inside it.
    sector: Option<(f64, f64, f64)>,
    /// Range gate: edge in NM and whether the inside is the visible side.
    gate: Option<(f64, bool)>,
    /// Detection rate of every aircraft in the clear, and near the edge.
    pd_clear: f64,
    pd_edge: f64,
}

const BASE: Truth = Truth {
    max_nm: 200.0,
    sector: Some((100.0, 1.0, 12_000.0)),
    gate: None,
    pd_clear: 0.95,
    pd_edge: 0.70,
};

fn wrap180(d: f64) -> f64 {
    (d + 540.0).rem_euclid(360.0) - 180.0
}

impl Truth {
    fn pd(&self, rho_nm: f64, az: f64, alt_ft: i32) -> f64 {
        let h = f64::from(alt_ft).max(0.0) * FT_M;
        // Radio horizon over a smooth 4/3 earth, 300 m antenna.
        let los_nm = 4.12 * (300f64.sqrt() + h.sqrt()) / 1.852;
        let reach = los_nm.min(self.max_nm);
        if rho_nm > reach {
            return 0.0;
        }
        // Cone of silence above 40 degrees elevation.
        if rho_nm * NM < (h - 300.0).max(0.0) / 40f64.to_radians().tan() {
            return 0.0;
        }
        if let Some((edge, side, floor)) = self.sector {
            let d = wrap180(az - edge);
            if d * side > 0.0 && d.abs() <= 90.0 && f64::from(alt_ft) < floor {
                return 0.0;
            }
        }
        if let Some((g, inside)) = self.gate {
            if (rho_nm <= g) != inside {
                return 0.0;
            }
        }
        if rho_nm > reach - 10.0 {
            self.pd_edge
        } else {
            self.pd_clear
        }
    }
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
    id: u32,
    s: Vec<Samp>,
}

const MAX_GAP_S: f64 = 15.0;

fn interp(s: &[Samp], t: f64) -> Option<(f64, f64, f64)> {
    let i = s.partition_point(|p| p.t <= t);
    if i == 0 || i >= s.len() {
        return None;
    }
    let (a, b) = (s[i - 1], s[i]);
    let dt = b.t - a.t;
    if dt > MAX_GAP_S || dt <= 0.0 {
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
/// per address, in a plane around the clip's centre; the radar is at the origin of that plane.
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
    let mut by: BTreeMap<u32, Vec<Samp>> = BTreeMap::new();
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
        by.entry(r.icao[i]).or_default().push(Samp {
            t,
            x: x as f32,
            y: y as f32,
            alt,
        });
    }
    let mut out: Vec<Series> = by.into_iter().map(|(id, s)| Series { id, s }).collect();
    for s in &mut out {
        s.s.sort_by(|a, b| a.t.total_cmp(&b.t));
        s.s.dedup_by(|b, a| b.t - a.t < 0.05);
    }
    out.retain(|s| s.s.len() >= 20);
    Some(out)
}

/// (range NM, azimuth, altitude ft) of a plane position seen from the radar at the origin.
fn polar_xy(p: (f64, f64, f64)) -> (f64, f64, i32) {
    (
        p.0.hypot(p.1) / NM,
        p.0.atan2(p.1).to_degrees().rem_euclid(360.0),
        p.2 as i32,
    )
}

/// A weak transponder: an eighth of the addresses, for the learning variants that ask for it.
fn weak(id: u32) -> bool {
    (id.wrapping_mul(2_654_435_761) >> 8) % 8 == 0
}

/// What happens to the radar after the map was learned.
#[derive(Clone, Copy, Debug)]
struct State {
    out: bool,
    /// Factor on every aircraft's detection rate (the whole radar degrades).
    scale: f64,
}

const CLEAN: State = State {
    out: false,
    scale: 1.0,
};

/// Learn a grid from the scans of `ss` between `from_s` and `to_s` seconds, one scan every 12 s,
/// under `truth`. `weak_share`: if true, the weak addresses are detected half as often.
fn learn(
    ss: &[Series],
    truth: &Truth,
    scale: f64,
    from_s: f64,
    to_s: f64,
    weak_share: bool,
) -> Grid {
    let mut g = Grid::new();
    let mut rng = Rng::from_seed(77);
    for s in ss {
        let (a, b) = (s.s[0].t.max(from_s), s.s[s.s.len() - 1].t.min(to_s));
        let mut t = (a / SCAN_S).ceil() * SCAN_S;
        let wk = if weak_share && weak(s.id) { 0.5 } else { 1.0 };
        while t < b {
            if let Some(p) = interp(&s.s, t) {
                let (rho, az, alt) = polar_xy(p);
                if let Some(i) = cell_of(rho, az, alt) {
                    let pd = truth.pd(rho, az, alt) * scale * wk;
                    g.add(i, rng.unit() < pd);
                }
            }
            t += SCAN_S;
        }
    }
    g
}

// ---------------------------------------------------------------- the scenarios

#[derive(Clone, Copy, PartialEq, Debug)]
enum Case {
    Hidden {
        sep_m: f64,
        after_s: f64,
    },
    Entering {
        from_s: f64,
    },
    /// One aircraft seen with `pd`; with `global` the whole radar is at that rate.
    Both {
        pd: f64,
        global: bool,
    },
    /// The whole radar out for `scans` scans from `OUTAGE_AT`.
    Outage {
        scans: i64,
    },
    /// Only this aircraft's transponder off for `scans` scans from `OUTAGE_AT`.
    Off {
        scans: i64,
    },
    Shadow {
        out_s: f64,
    },
}

#[derive(Clone, Copy)]
struct Cell {
    case: Case,
    pair: (usize, usize),
    /// The map was learned before the change the case describes (sector blocked, whole-radar
    /// detection fallen), so it is out of date in the run.
    stale: bool,
}

fn near() -> (usize, usize) {
    (8, 9)
}
fn far() -> (usize, usize) {
    (7, 8)
}
fn seeds(set: u64) -> std::ops::RangeInclusive<u64> {
    1 + 1000 * set..=200 + 1000 * set
}

fn truth_xy(w: &World, c: &Cell, label: u32, t_s: f64) -> (f64, f64) {
    let x0 = (w.xy[c.pair.0].0 + w.xy[c.pair.1].0) / 2.0;
    let y0 = w.xy[c.pair.0].1 + 40_000.0;
    let north = match (label, c.case) {
        (1, Case::Hidden { sep_m, .. }) => sep_m,
        _ => 0.0,
    };
    (x0 + 120.0 * t_s, y0 + north)
}

fn scan_ns(k: i64) -> i64 {
    (10 + 12 * k) * NS + NS / 10
}

fn polar(w: &World, c: &Cell, site: usize, label: u32, t_s: f64) -> (f64, f64) {
    let g = radar_geom(&w.sites[site]);
    let (x, y) = truth_xy(w, c, label, t_s);
    let (lat, lon) = unproject(&w.frame, x, y).unwrap();
    polar_of(&g, lat, lon, 20_000.0 * FT_M)
}

/// What B does in scan `k`: (emits plots of aircraft 0, of aircraft 1, B can see the position).
fn b_scan(w: &World, c: &Cell, k: i64, rng: &mut Rng) -> (bool, bool, bool) {
    let t = scan_ns(k) as f64 / 1e9;
    match c.case {
        Case::Hidden { after_s, .. } => {
            let first = (((CONFIRM_S + after_s - 10.0 - 0.1) / 12.0).ceil()) as i64;
            (false, k >= first, true)
        }
        Case::Entering { from_s } => (t >= from_s, false, t >= from_s),
        Case::Both { pd, .. } => (rng.unit() < pd, false, true),
        Case::Outage { scans } | Case::Off { scans } => {
            (!(OUTAGE_AT..OUTAGE_AT + scans).contains(&k), false, true)
        }
        Case::Shadow { out_s } => {
            let edge = polar(w, c, c.pair.1, 0, out_s).1;
            let before = wrap180(polar(w, c, c.pair.1, 0, 0.0).1 - edge);
            let masked = wrap180(polar(w, c, c.pair.1, 0, t).1 - edge) * before > 0.0;
            (!masked, false, !masked)
        }
    }
}

/// The radar state in scan `k` of the cell.
fn state_of(c: &Cell, k: i64) -> State {
    match c.case {
        Case::Outage { scans } => State {
            out: (OUTAGE_AT..OUTAGE_AT + scans).contains(&k),
            scale: 1.0,
        },
        Case::Both { pd, global: true } => State {
            out: false,
            scale: pd / 0.95,
        },
        _ => CLEAN,
    }
}

/// The truth the map is learned under, and the truth the run is under.
fn truths(w: &World, c: &Cell) -> (Truth, f64, Truth) {
    let mut now = BASE;
    let mut learn_t = BASE;
    let mut learn_scale = 1.0;
    match c.case {
        Case::Entering { from_s } => {
            let g = |t| polar(w, c, c.pair.1, 0, t).0 / NM;
            let edge = g(from_s);
            let inside = g(f64::from(RUN_S as i32)) < edge;
            now.gate = Some((edge, inside));
            learn_t = now;
        }
        Case::Shadow { out_s } => {
            let edge = polar(w, c, c.pair.1, 0, out_s).1;
            let before = wrap180(polar(w, c, c.pair.1, 0, 0.0).1 - edge);
            now.sector = Some((edge, before.signum(), 40_000.0));
            if !c.stale {
                learn_t = now;
            }
        }
        Case::Both { pd, global: true } if !c.stale => learn_scale = pd / 0.95,
        _ => {}
    }
    (learn_t, learn_scale, now)
}

/// A scenario with its three coverage sources worked out for each of B's scans.
struct Prepared {
    name: String,
    fam: &'static str,
    cell: Cell,
    /// B can see the track's position (scenario truth), per scan.
    truth: Vec<bool>,
    /// The learned map says KNOWN SEEN at the track's position, per scan.
    seen: Vec<bool>,
    /// The guard trips, per scan.
    trip: Vec<bool>,
}

/// Which ADS-B aircraft are in KNOWN SEEN cells at test time `t0 + t` and how many of them the
/// radar, in `state`, would detect (drawn once from `rng`).
fn guard_trips(
    ss: &[Series],
    map: &Grid,
    truth: &Truth,
    states: &dyn Fn(i64) -> State,
    nscans: i64,
    t0: f64,
) -> Vec<bool> {
    let mut rng = Rng::from_seed(9);
    (0..nscans)
        .map(|k| {
            let t = t0 + (10 + 12 * k) as f64;
            let st = states(k);
            let (mut n, mut hit) = (0u32, 0u32);
            for s in ss {
                if let Some(p) = interp(&s.s, t) {
                    let (rho, az, alt) = polar_xy(p);
                    if map.at(rho, az, alt) == Know::Seen {
                        n += 1;
                        let pd = if st.out {
                            0.0
                        } else {
                            truth.pd(rho, az, alt) * st.scale
                        };
                        hit += u32::from(rng.unit() < pd);
                    }
                }
            }
            n >= 10 && f64::from(hit) < 0.5 * f64::from(n)
        })
        .collect()
}

fn prepare(
    w: &World,
    ss: &[Series],
    learn_to_s: f64,
    test_t0: f64,
    name: String,
    fam: &'static str,
    cell: Cell,
) -> Prepared {
    let (lt, ls, now) = truths(w, &cell);
    let map = learn(ss, &lt, ls, 0.0, learn_to_s, false);
    let b = cell.pair.1;
    let (mut truth, mut seen) = (Vec::new(), Vec::new());
    let mut dummy = Rng::from_seed(1);
    for k in 0..SCANS {
        truth.push(b_scan(w, &cell, k, &mut dummy).2);
        let t = scan_ns(k) as f64 / 1e9;
        let (rho, az) = polar(w, &cell, b, 0, t);
        seen.push(map.at(rho / NM, az, 20_000) == Know::Seen);
    }
    let trip = guard_trips(ss, &map, &now, &|k| state_of(&cell, k), SCANS, test_t0);
    Prepared {
        name,
        fam,
        cell,
        truth,
        seen,
        trip,
    }
}

fn cells(w: &World, sss: &[Vec<Series>; 2], learn_to_s: f64, test_t0: f64) -> Vec<Prepared> {
    let mut v = Vec::new();
    let mut add = |name: String, fam: &'static str, case: Case, pair: (usize, usize), stale| {
        let cell = Cell { case, pair, stale };
        let ss = &sss[usize::from(pair == near())];
        v.push(prepare(w, ss, learn_to_s, test_t0, name, fam, cell));
    };
    for (g, pair) in [("far (7,8)", far()), ("near (8,9)", near())] {
        for after in [12.0f64, 30.0, 120.0] {
            for m in [0.3, 0.5, 1.0, 1.5] {
                add(
                    format!("hidden {g} +{after:.0} s {m} NM"),
                    "hidden",
                    Case::Hidden {
                        sep_m: m * NM,
                        after_s: after,
                    },
                    pair,
                    false,
                );
            }
        }
        for from in [100.0f64, 180.0] {
            add(
                format!("entering {g} at {from:.0} s"),
                "entering",
                Case::Entering { from_s: from },
                pair,
                false,
            );
            add(
                format!("shadow {g} out at {from:.0} s"),
                "shadow",
                Case::Shadow { out_s: from },
                pair,
                false,
            );
            add(
                format!("shadow {g} out at {from:.0} s, map learned before the block"),
                "shadow-stale",
                Case::Shadow { out_s: from },
                pair,
                true,
            );
        }
        for pd in [0.9f64, 0.7] {
            add(
                format!("both {g} pd {pd} everywhere"),
                "both",
                Case::Both { pd, global: true },
                pair,
                false,
            );
        }
        add(
            format!("both {g} pd 0.7 everywhere, map learned at 0.95"),
            "both-stale",
            Case::Both {
                pd: 0.7,
                global: true,
            },
            pair,
            true,
        );
        add(
            format!("weak transponder {g} pd 0.5"),
            "weak",
            Case::Both {
                pd: 0.5,
                global: false,
            },
            pair,
            false,
        );
        for n in [3i64, 6, 10] {
            add(
                format!("outage {g} {n} scans"),
                "outage",
                Case::Outage { scans: n },
                pair,
                false,
            );
        }
        add(
            format!("transponder off 60 s {g}"),
            "off",
            Case::Off { scans: 5 },
            pair,
            false,
        );
    }
    v
}

// ---------------------------------------------------------------- the history (copied)

#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
struct History {
    last_scan: u32,
    silent_run: u16,
    joins: u16,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Scan {
    OutOfReach,
    Silent,
    Elsewhere,
    Joined,
}

fn step(h: &mut History, scan_no: u32, s: Scan) -> Option<u16> {
    if h.last_scan >= scan_no && h.last_scan != 0 {
        return None;
    }
    h.last_scan = scan_no;
    match s {
        Scan::OutOfReach => None,
        Scan::Silent => {
            h.silent_run = h.silent_run.saturating_add(1);
            None
        }
        Scan::Elsewhere => {
            h.silent_run = 0;
            None
        }
        Scan::Joined => {
            let run = h.silent_run;
            h.silent_run = 0;
            h.joins = h.joins.saturating_add(1);
            Some(run)
        }
    }
}

/// Coverage sources side by side.
const SRC: [&str; 4] = ["truth", "learned", "learned+guard", "none"];

#[derive(Clone, Copy)]
struct Arrival {
    /// Silent run per source.
    run: [u16; 4],
    /// Scans since the last reset, and of them the scans the map or the guard did not decide
    /// (learned, learned+guard).
    span: u16,
    undecided: [u16; 2],
    label: u32,
}

#[derive(Default)]
struct Outcome {
    live: usize,
    arrivals: Vec<Arrival>,
    track_scans: u64,
    flagged: bool,
}

fn arrivals(
    a_site: usize,
    b_site: usize,
    log: &oa_track::fusion::AssignLog,
    p: &Prepared,
    emitted: &[bool],
) -> Vec<Arrival> {
    let mut by_key: BTreeMap<u32, Vec<(i64, usize, u32)>> = BTreeMap::new();
    for i in 0..log.key.len() {
        by_key.entry(log.key[i]).or_default().push((
            log.t_ns[i],
            usize::from(log.radar[i]),
            log.label[i],
        ));
    }
    let mut out = Vec::new();
    for v in by_key.values_mut() {
        v.sort_unstable();
        if v.len() < 3 || v[0].1 != a_site {
            continue;
        }
        let conf = v[2].0;
        let h0 = History {
            joins: v.iter().filter(|e| e.1 == b_site && e.0 <= conf).count() as u16,
            ..History::default()
        };
        let mut h = [h0; 4];
        let (mut span, mut und) = (0u16, [0u16; 2]);
        for k in 0..SCANS {
            let ku = k as usize;
            let tb = scan_ns(k);
            if tb <= conf {
                continue;
            }
            let joined = v
                .iter()
                .find(|e| e.1 == b_site && (e.0 - tb).abs() < 6 * NS);
            let can = [p.truth[ku], p.seen[ku], p.seen[ku] && !p.trip[ku], true];
            let s = |c: bool| {
                if joined.is_some() {
                    Scan::Joined
                } else if !c {
                    Scan::OutOfReach
                } else if emitted[ku] {
                    Scan::Elsewhere
                } else {
                    Scan::Silent
                }
            };
            let n = k as u32 + 1;
            let mut runs = [None; 4];
            for i in 0..4 {
                runs[i] = step(&mut h[i], n, s(can[i]));
            }
            span += 1;
            und[0] += u16::from(!can[1]);
            und[1] += u16::from(!can[2]);
            if let (Some(r0), Some(r1), Some(r2), Some(r3), Some(j)) =
                (runs[0], runs[1], runs[2], runs[3], joined)
            {
                out.push(Arrival {
                    run: [r0, r1, r2, r3],
                    span,
                    undecided: und,
                    label: j.2,
                });
            }
            if joined.is_some() || (emitted[ku] && can[0]) {
                span = 0;
                und = [0; 2];
            }
        }
    }
    out
}

fn plot(
    w: &World,
    c: &Cell,
    site: usize,
    label: u32,
    k: i64,
    off: i64,
    rng: &mut Rng,
) -> RadarPlot {
    let t_ns = scan_ns(k) - NS / 10 + off + i64::from(label) * 10_000_000;
    let (rho, az) = polar(w, c, site, label, t_ns as f64 / 1e9);
    RadarPlot {
        time_ns: t_ns,
        range_m: rho + SIGMA_RANGE_M * rng.normal(),
        az_deg: (az + SIGMA_AZ_DEG * rng.normal()).rem_euclid(360.0),
        alt_ft: 20_000,
        addr: NO_ADDR,
        label,
        mode_a: NONE_CODE,
    }
}

fn run(w: &World, p: &Prepared, seed: u64) -> Outcome {
    let c = p.cell;
    let mut rng = Rng::from_seed(seed);
    let (a, b) = c.pair;
    let mut plots: Vec<Vec<RadarPlot>> = vec![Vec::new(); w.sites.len()];
    for k in 0..SCANS {
        plots[a].push(plot(w, &c, a, 0, k, 0, &mut rng));
    }
    let mut emitted = Vec::new();
    for k in 0..SCANS {
        let (e0, e1, _) = b_scan(w, &c, k, &mut rng);
        for (label, e) in [(0u32, e0), (1u32, e1)] {
            if e {
                plots[b].push(plot(w, &c, b, label, k, NS / 10, &mut rng));
            }
        }
        emitted.push(e0 || e1);
    }
    for list in &mut plots {
        list.sort_by_key(|p| p.time_ns);
    }
    let mut f = network_fusion(&w.sites, true, 4096);
    fusion_set_radar_split(&mut f, true, false);
    let mut out = big_output();
    let mut next = vec![0usize; plots.len()];
    let mut o = Outcome::default();
    for sec in 1..=RUN_S {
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
        for i in 0..out.addr.len() {
            o.flagged |= out.flags[i] & O_RADARS_SPLIT != 0;
        }
        output_clear(&mut out);
        if sec >= 40 {
            o.track_scans += tracker_live(fusion_tracker(&f)).len() as u64;
        }
    }
    o.live = tracker_live(fusion_tracker(&f)).len();
    o.arrivals = arrivals(a, b, fusion_assign_log(&f), p, &emitted);
    o
}

// ---------------------------------------------------------------- reports

fn env(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

fn pct(a: usize, b: usize) -> f64 {
    100.0 * a as f64 / b.max(1) as f64
}

/// Per-family totals at `n`, for each source: hidden runs, caught, not caught and undecided; look-alike
/// arrivals at run >= n, per 1000 track-scans, runs with any, and arrivals the map left undecided.
#[derive(Default, Clone, Copy)]
struct Tot {
    hid: usize,
    caught: [usize; 4],
    undec: [usize; 2],
    runs: usize,
    any: [usize; 4],
    ev: [usize; 4],
    ts: u64,
    arr_undec: [usize; 2],
    arr: usize,
}

fn tally(all: &[Prepared], res: &[Vec<Outcome>], n: u16, pick: &dyn Fn(&Prepared) -> bool) -> Tot {
    let mut t = Tot::default();
    for (p, outs) in all.iter().zip(res) {
        if !pick(p) {
            continue;
        }
        if p.fam == "hidden" {
            for o in outs.iter().filter(|o| o.live < 2) {
                t.hid += 1;
                let l1: Vec<&Arrival> = o.arrivals.iter().filter(|a| a.label == 1).collect();
                for s in 0..4 {
                    t.caught[s] += usize::from(l1.iter().any(|a| a.run[s] >= n));
                }
                for s in 0..2 {
                    // not caught, and the merge arrival came after enough scans that the
                    // undecided scans are what stopped the run
                    t.undec[s] += usize::from(
                        !l1.iter().any(|a| a.run[s + 1] >= n)
                            && l1.iter().any(|a| a.span >= n && a.undecided[s] > 0),
                    );
                }
            }
        } else {
            for o in outs {
                t.runs += 1;
                t.ts += o.track_scans;
                t.arr += o.arrivals.len();
                for s in 0..4 {
                    let e = o.arrivals.iter().filter(|a| a.run[s] >= n).count();
                    t.ev[s] += e;
                    t.any[s] += usize::from(e > 0);
                }
                for s in 0..2 {
                    t.arr_undec[s] += o
                        .arrivals
                        .iter()
                        .filter(|a| a.span >= n && a.undecided[s] > 0 && a.run[s + 1] < n)
                        .count();
                }
            }
        }
    }
    t
}

fn compute(
    set: u64,
    ss: &[Vec<Series>; 2],
    learn_to_s: f64,
    test_t0: f64,
) -> (Vec<Prepared>, Vec<Vec<Outcome>>) {
    let w = world(16, 8);
    let all = cells(&w, ss, learn_to_s, test_t0);
    let res = all
        .iter()
        .map(|p| seeds(set).map(|s| run(&w, p, s)).collect())
        .collect();
    (all, res)
}

fn report(set: u64, ss: &[Vec<Series>; 2], learn_h: f64, test_to_h: f64) -> String {
    let test_t0 = busiest_hour(&ss[0], learn_h * 3600.0, test_to_h * 3600.0);
    let (all, res) = compute(set, ss, learn_h * 3600.0, test_t0);
    let mut text = format!(
        "learned coverage, seed set {set}: seeds {:?}; learned from hours 0 to {learn_h}; guard evaluated on recorded traffic at hour {:.1}\nGrid state per radar: {} bytes ({} cells x 4)\n\n",
        seeds(set),
        test_t0 / 3600.0,
        CELLS * 4,
        CELLS
    );
    for (i, name) in ["far", "near"].iter().enumerate() {
        let c = Cell {
            case: Case::Outage { scans: 0 },
            pair: if i == 0 { far() } else { near() },
            stale: false,
        };
        let w = world(16, 8);
        let (r0, a0) = polar(&w, &c, c.pair.1, 0, 0.0);
        let (r1, a1) = polar(&w, &c, c.pair.1, 0, 300.0);
        let (lo, med, hi) = guard_population(&ss[i], learn_h * 3600.0, test_t0);
        text += &format!(
            "{name} pair: the track is {:.0} to {:.0} NM from B at azimuth {a0:.0} to {a1:.0}; grid reaches 10 to 250 NM; guard hour starts at {:.1} h with KNOWN SEEN aircraft in the clean map min {lo} median {med} max {hi} over 24 scans\n",
            r0 / NM,
            r1 / NM,
            test_t0 / 3600.0
        );
    }
    text += "\nTABLE A (read at chosen N = 8): per family, three coverage sources side by side (plus the guard).\nHidden = hidden runs (live tracks < 2); caught = a label-1 arrival of silent run >= N; undecided = not caught, the arrival came after >= N scans, and some of those scans were not KNOWN SEEN (or guarded).\nLook-alikes: ev = arrivals of run >= N (false flags) per 1000 track-scans; any = runs with at least one; undecided = arrivals with run < N after >= N scans of which some were not KNOWN SEEN.\n";
    let fams: [(&str, &[&str]); 11] = [
        ("hidden, all", &["hidden"]),
        ("entering", &["entering"]),
        ("shadow, map has the block", &["shadow"]),
        ("shadow, block after learning", &["shadow-stale"]),
        ("both pd .9/.7 everywhere, learned at that rate", &["both"]),
        (
            "both pd .7, learned at .95 (rate fell after)",
            &["both-stale"],
        ),
        ("weak transponder .5", &["weak"]),
        ("outage 3/6/10 scans (whole radar)", &["outage"]),
        ("transponder off 60 s", &["off"]),
        (
            "all look-alikes, map right (entering, shadow, both, weak, outage, off)",
            &["entering", "shadow", "both", "weak", "outage", "off"],
        ),
        (
            "all look-alikes, map wrong (stale shadow, stale both)",
            &["shadow-stale", "both-stale"],
        ),
    ];
    let line = |label: &str, n: u16| -> String {
        let fam = fams.iter().find(|f| f.0 == label).unwrap().1;
        let t = tally(&all, &res, n, &|p| fam.contains(&p.fam));
        if fam == ["hidden"] {
            let mut s = format!("  {label}: {} hidden runs;", t.hid);
            for i in 0..4 {
                s += &format!(
                    " {} caught {} = {:.1}%;",
                    SRC[i],
                    t.caught[i],
                    pct(t.caught[i], t.hid)
                );
            }
            s += &format!(" undecided learned {} guard {}\n", t.undec[0], t.undec[1]);
            s
        } else {
            let mut s = format!(
                "  {label}: {} runs, {} arrivals, {} track-scans;",
                t.runs, t.arr, t.ts
            );
            for i in 0..4 {
                s += &format!(
                    " {} ev {} = {:.2}/1000 any {}/{};",
                    SRC[i],
                    t.ev[i],
                    1000.0 * t.ev[i] as f64 / t.ts.max(1) as f64,
                    t.any[i],
                    t.runs
                );
            }
            s += &format!(
                " undecided learned {} guard {}\n",
                t.arr_undec[0], t.arr_undec[1]
            );
            s
        }
    };
    for n in NS_TRIED {
        text += &format!("N = {n}{}\n", if n == CHOSEN_N { " <- chosen" } else { "" });
        for f in fams {
            text += &line(f.0, n);
        }
    }
    // Worst cells first at N = CHOSEN_N.
    text += &format!("\nTABLE B: worst cells first at N = {CHOSEN_N}. Look-alike cells ranked by learned false flags minus truth false flags; hidden cells by caught shortfall (truth minus learned).\n");
    let mut rows: Vec<(i64, String)> = Vec::new();
    for (p, outs) in all.iter().zip(&res) {
        let t = tally(&all[..], &res[..], CHOSEN_N, &|q| std::ptr::eq(q, p));
        let _ = outs;
        if p.fam == "hidden" {
            let d = t.caught[0] as i64 - t.caught[1] as i64;
            rows.push((
                d,
                format!(
                    "{}: hidden {}; caught truth {} learned {} guard {} none {}; undecided learned {}",
                    p.name, t.hid, t.caught[0], t.caught[1], t.caught[2], t.caught[3], t.undec[0]
                ),
            ));
        } else {
            let d = t.ev[1] as i64 - t.ev[0] as i64;
            rows.push((
                d,
                format!(
                    "{}: false-flag arrivals truth {} learned {} guard {} none {} over {} track-scans; undecided learned {} guard {}",
                    p.name, t.ev[0], t.ev[1], t.ev[2], t.ev[3], t.ts, t.arr_undec[0], t.arr_undec[1]
                ),
            ));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    for (d, r) in rows.iter().take(25) {
        text += &format!("  [{d:+}] {r}\n");
    }
    // Map coverage along the scenario tracks.
    text += "\nTABLE C: share of B's 24 scans in which the learned map says KNOWN SEEN at the track, and share the guard tripped, per distinct cell family (far / near)\n";
    for p in &all {
        if p.fam == "hidden" && !p.name.contains("+12 s 0.3") {
            continue;
        }
        text += &format!(
            "  {}: known seen {}/{}; truth can-see {}/{}; guard tripped {}/{}\n",
            p.name,
            p.seen.iter().filter(|x| **x).count(),
            SCANS,
            p.truth.iter().filter(|x| **x).count(),
            SCANS,
            p.trip.iter().filter(|x| **x).count(),
            SCANS
        );
    }
    text
}

/// The failure cases a 300 s run cannot hold: the radar out for `scans` scans, then back, as a
/// history over the scenario's own aircraft line. No fusion: the returning plot is taken to join
/// the track. Returns the run at the arrival per source, and whether the guard tripped in
/// the outage.
fn long_outage(
    w: &World,
    ss: &[Series],
    learn_to_s: f64,
    test_t0: f64,
    pair: (usize, usize),
    scans: i64,
) -> String {
    let cell = Cell {
        case: Case::Outage { scans },
        pair,
        stale: false,
    };
    let map = learn(ss, &BASE, 1.0, 0.0, learn_to_s, false);
    let total = OUTAGE_AT + scans + 1;
    let trips = guard_trips(ss, &map, &BASE, &|k| state_of(&cell, k), total, test_t0);
    let mut h = [History::default(); 4];
    let mut run = [0u16; 4];
    let mut known = 0;
    for k in 0..total {
        let (rho, az) = polar(w, &cell, pair.1, 0, scan_ns(k) as f64 / 1e9);
        let seen = map.at(rho / NM, az, 20_000) == Know::Seen;
        known += i64::from(seen);
        let can = [true, seen, seen && !trips[k as usize], true];
        let silent = (OUTAGE_AT..OUTAGE_AT + scans).contains(&k);
        for i in 0..4 {
            let s = if !silent {
                Scan::Joined
            } else if can[i] {
                Scan::Silent
            } else {
                Scan::OutOfReach
            };
            if let Some(r) = step(&mut h[i], k as u32 + 1, s) {
                run[i] = r;
            }
        }
    }
    let tripped = trips[OUTAGE_AT as usize..(OUTAGE_AT + scans) as usize]
        .iter()
        .filter(|x| **x)
        .count();
    format!(
        "  outage {} scans ({} min) pair {:?}: run at the return truth {} learned {} learned+guard {} none {}; KNOWN SEEN in {known} of {total} scans; guard tripped in {tripped} of {scans} outage scans; false flag at N={CHOSEN_N}: truth {} learned {} guard {} none {}\n",
        scans,
        scans * 12 / 60,
        pair,
        run[0],
        run[1],
        run[2],
        run[3],
        run[0] >= CHOSEN_N,
        run[1] >= CHOSEN_N,
        run[2] >= CHOSEN_N,
        run[3] >= CHOSEN_N
    )
}

/// How much of the volume the learned map knows, by hours learned from, per altitude band.
fn volume_report(ss: &[Series], test_from_s: f64, test_to_s: f64) -> String {
    let mut text = format!(
        "VOLUME: share KNOWN SEEN of what flies in hours {:.0} to {:.0}, by hours learned from (clean world {:?} pd {:.2}). cells = distinct cells flown in the test window; volume = aircraft-scans (one per 12 s). 'wrong' = share of KNOWN SEEN volume whose true rate is below 0.80.\n",
        test_from_s / 3600.0,
        test_to_s / 3600.0,
        (BASE.max_nm, BASE.sector),
        BASE.pd_clear
    );
    // The test positions, once.
    let mut pos: Vec<(usize, f64, f64, i32)> = Vec::new();
    for s in ss {
        let (a, b) = (
            s.s[0].t.max(test_from_s),
            s.s[s.s.len() - 1].t.min(test_to_s),
        );
        let mut t = (a / SCAN_S).ceil() * SCAN_S;
        while t < b {
            if let Some(p) = interp(&s.s, t) {
                let (rho, az, alt) = polar_xy(p);
                if let Some(i) = cell_of(rho, az, alt) {
                    pos.push((i, rho, az, alt));
                }
            }
            t += SCAN_S;
        }
    }
    text += &format!(
        "test volume inside the grid: {} aircraft-scans\n",
        pos.len()
    );
    for (variant, weak_share) in [
        ("all transponders normal", false),
        ("an eighth of aircraft at half power", true),
    ] {
        text += &format!("{variant}\n");
        for h in [1.0f64, 2.0, 4.0, 6.0] {
            let g = learn(ss, &BASE, 1.0, 0.0, h * 3600.0, weak_share);
            let (mut cells_f, mut cells_s) = ([0usize; ALT_BINS], [0usize; ALT_BINS]);
            let (mut vol, mut vseen, mut vblind, mut vwrong) = (
                [0usize; ALT_BINS],
                [0usize; ALT_BINS],
                [0usize; ALT_BINS],
                [0usize; ALT_BINS],
            );
            let mut seen_cells = std::collections::BTreeSet::new();
            for &(i, rho, az, alt) in &pos {
                let b = band(alt);
                let k = know(g.c[i]);
                vol[b] += 1;
                vseen[b] += usize::from(k == Know::Seen);
                vblind[b] += usize::from(k == Know::Blind);
                vwrong[b] += usize::from(k == Know::Seen && BASE.pd(rho, az, alt) < 0.80);
                if seen_cells.insert(i) {
                    cells_f[b] += 1;
                    cells_s[b] += usize::from(k == Know::Seen);
                }
            }
            text += &format!("  {h} h learned:\n");
            for b in 0..ALT_BINS {
                text += &format!(
                    "    {:>6}: cells flown {} known seen {:.1}%; volume {} known seen {:.1}% blind {:.1}% wrong {:.2}% of seen\n",
                    BAND_NAMES[b],
                    cells_f[b],
                    pct(cells_s[b], cells_f[b]),
                    vol[b],
                    pct(vseen[b], vol[b]),
                    pct(vblind[b], vol[b]),
                    pct(vwrong[b], vseen[b])
                );
            }
            text += &format!(
                "    all: cells flown {} known seen {:.1}%; volume {} known seen {:.1}%\n",
                cells_f.iter().sum::<usize>(),
                pct(cells_s.iter().sum(), cells_f.iter().sum()),
                vol.iter().sum::<usize>(),
                pct(vseen.iter().sum(), vol.iter().sum())
            );
        }
    }
    text
}

/// The series moved so that a radar at plane position (`dx`, `dy`) is at the origin.
fn shifted(ss: &[Series], dx: f64, dy: f64) -> Vec<Series> {
    ss.iter()
        .map(|s| Series {
            id: s.id,
            s: s.s
                .iter()
                .map(|p| Samp {
                    x: (f64::from(p.x) - dx) as f32,
                    y: (f64::from(p.y) - dy) as f32,
                    ..*p
                })
                .collect(),
        })
        .collect()
}

/// Where the learning radar stands among the recorded traffic. A radar can stand anywhere, and the
/// scenario's B looks up fixed (range, azimuth) cells, so the placement decides whether recorded
/// aircraft ever fly in them. Chosen from the learning hours only, never the test hours: the
/// placement on a 20 km grid within 160 km of the clip's centre with the most KNOWN SEEN scans along
/// that pair's scenario track (24 at most), the nearer to the centre on a tie.
fn choose_placement(
    ss: &[Series],
    learn_to_s: f64,
    pair: &(usize, usize),
) -> (f64, f64, usize, usize) {
    let w = world(16, 8);
    let probes: Vec<(f64, f64)> = [pair]
        .iter()
        .flat_map(|pair| {
            let c = Cell {
                case: Case::Outage { scans: 0 },
                pair: **pair,
                stale: false,
            };
            (0..SCANS)
                .map(|k| {
                    let (rho, az) = polar(&w, &c, pair.1, 0, scan_ns(k) as f64 / 1e9);
                    (rho / NM, az)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let (mut best, mut at, mut centre) = (-1i64, (0.0f64, 0.0f64), 0usize);
    for iy in -8..=8 {
        for ix in -8..=8 {
            let (dx, dy) = (f64::from(ix) * 20_000.0, f64::from(iy) * 20_000.0);
            let g = learn(&shifted(ss, dx, dy), &BASE, 1.0, 0.0, learn_to_s, false);
            let n = probes
                .iter()
                .filter(|(r, a)| g.at(*r, *a, 20_000) == Know::Seen)
                .count();
            if ix == 0 && iy == 0 {
                centre = n;
            }
            let near_c = ix * ix + iy * iy;
            let better = n as i64 > best
                || (n as i64 == best
                    && near_c < ((at.0 / 20_000.0).powi(2) + (at.1 / 20_000.0).powi(2)) as i32);
            if better {
                (best, at) = (n as i64, (dx, dy));
            }
        }
    }
    (at.0, at.1, best as usize, centre)
}

/// The recorded traffic as seen from each pair's own B radar: [far, near].
fn clip_series(learn_h: f64, test_to_h: f64) -> Option<[Vec<Series>; 2]> {
    let Ok(clip) = std::env::var("LC_CLIP") else {
        println!("LC_CLIP is not set: skipped");
        return None;
    };
    let Some(ss) = load(&clip, 0.0, test_to_h) else {
        println!("clip missing or unreadable: skipped");
        return None;
    };
    let mut out = [Vec::new(), Vec::new()];
    for (i, (name, pair)) in [("far", far()), ("near", near())].iter().enumerate() {
        let (dx, dy, n, centre) = choose_placement(&ss, learn_h * 3600.0, pair);
        println!(
            "{name} pair: learning radar placed {:.0} km east and {:.0} km north of the clip's centre ({n} of 24 track scans KNOWN SEEN; {centre} of 24 at the centre)",
            dx / 1000.0,
            dy / 1000.0
        );
        out[i] = shifted(&ss, dx, dy);
    }
    Some(out)
}

/// Start (seconds) of the test-window hour with the most aircraft-scans, for the guard.
fn busiest_hour(ss: &[Series], from_s: f64, to_s: f64) -> f64 {
    let mut n = vec![0usize; ((to_s - from_s) / 3600.0).ceil() as usize];
    for s in ss {
        for p in &s.s {
            if p.t >= from_s && p.t < to_s {
                n[((p.t - from_s) / 3600.0) as usize] += 1;
            }
        }
    }
    let best = (0..n.len())
        .max_by_key(|i| (n[*i], std::cmp::Reverse(*i)))
        .unwrap_or(0);
    from_s + best as f64 * 3600.0
}

/// The guard's population: how many recorded aircraft sit in KNOWN SEEN cells of the map learned
/// from the clean world, over 24 scans from `t0`: (min, median, max).
fn guard_population(ss: &[Series], learn_to_s: f64, t0: f64) -> (u32, u32, u32) {
    let map = learn(ss, &BASE, 1.0, 0.0, learn_to_s, false);
    let mut v: Vec<u32> = (0..SCANS)
        .map(|k| {
            let t = t0 + (10 + 12 * k) as f64;
            ss.iter()
                .filter_map(|s| interp(&s.s, t))
                .filter(|p| {
                    let (r, a, h) = polar_xy(*p);
                    map.at(r, a, h) == Know::Seen
                })
                .count() as u32
        })
        .collect();
    v.sort_unstable();
    (v[0], v[v.len() / 2], v[v.len() - 1])
}

fn hours() -> (f64, f64) {
    (
        env("LC_LEARN_H", "6").parse().unwrap(),
        env("LC_TEST_TO_H", "24").parse().unwrap(),
    )
}

/// Set 0, the seeds 1 to 200 the threshold was chosen on, with the failure cases and the volume.
// REQ: OA-TRK-323, OA-TRK-429, OA-TRK-431
#[test]
#[ignore = "report: needs a recorded clip (LC_CLIP); 200 seeds per cell"]
fn learned_coverage_report_set0() {
    let (lh, th) = hours();
    let Some(ss) = clip_series(lh, th) else {
        return;
    };
    println!("{}", report(0, &ss, lh, th));
}

/// Set 1, seeds 1001 to 1200, run once with N fixed from set 0.
// REQ: OA-TRK-323, OA-TRK-429, OA-TRK-431
#[test]
#[ignore = "report: needs a recorded clip (LC_CLIP); 200 seeds per cell"]
fn learned_coverage_report_set1_heldout() {
    let (lh, th) = hours();
    let Some(ss) = clip_series(lh, th) else {
        return;
    };
    println!("{}", report(1, &ss, lh, th));
}

/// Volume known at 1, 2, 4 and 6 hours, and the two long outages.
// REQ: OA-TRK-323, OA-TRK-431
#[test]
#[ignore = "report: needs a recorded clip (LC_CLIP)"]
fn learned_coverage_report_volume_and_outages() {
    let (lh, th) = hours();
    let Some(ss) = clip_series(lh, th) else {
        return;
    };
    println!(
        "aircraft series {} (airborne, >= 1500 ft, >= 20 reports) in hours 0 to {th}",
        ss[0].len()
    );
    for (i, name) in ["far", "near"].iter().enumerate() {
        println!(
            "radar placed for the {name} pair\n{}",
            volume_report(&ss[i], lh * 3600.0, th * 3600.0)
        );
    }
    let w = world(16, 8);
    let t0 = busiest_hour(&ss[0], lh * 3600.0, th * 3600.0);
    println!("LONG OUTAGES (history only, no fusion; map learned in a clean world; guard on recorded traffic at hour {:.1})", t0 / 3600.0);
    for pair in [far(), near()] {
        for scans in [10i64, 100] {
            print!(
                "{}",
                long_outage(
                    &w,
                    &ss[usize::from(pair == near())],
                    lh * 3600.0,
                    t0,
                    pair,
                    scans
                )
            );
        }
    }
}

// ---------------------------------------------------------------- tests that need no data

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn the_grid_is_a_fixed_forty_one_thousand_bytes_per_radar() {
    assert_eq!(CELLS, 10_368);
    assert_eq!(CELLS * std::mem::size_of::<Cnt>(), 41_472);
    assert_eq!(Grid::new().c.len(), CELLS);
    assert_eq!(std::mem::size_of::<History>(), 8);
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn cells_are_binned_by_range_azimuth_and_altitude_band() {
    assert_eq!(cell_of(9.9, 0.0, 20_000), None);
    assert_eq!(cell_of(250.0, 0.0, 20_000), None);
    let a = cell_of(10.0, 0.0, 0).unwrap();
    assert_eq!(a, 0);
    assert_eq!(cell_of(19.9, 4.9, 2_999), Some(0));
    assert_eq!(cell_of(20.0, 4.9, 2_999), Some(1));
    assert_eq!(cell_of(10.0, 5.0, 2_999), Some(R_BINS));
    assert_eq!(cell_of(10.0, 360.0, 2_999), cell_of(10.0, 0.0, 2_999));
    assert_eq!(cell_of(10.0, 0.0, 3_000), Some(AZ_BINS * R_BINS));
    assert_eq!(band(27_999), 4);
    assert_eq!(band(28_000), 5);
    assert_eq!(band(60_000), 5);
    assert_eq!(cell_of(249.9, 359.9, 60_000), Some(CELLS - 1));
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn a_cell_is_known_seen_only_with_thirty_scans_and_a_lower_bound_of_point_eight() {
    assert_eq!(know([29, 0]), Know::Unknown, "29 scans is too few");
    assert_eq!(know([30, 0]), Know::Seen);
    assert_eq!(know([28, 2]), Know::Seen, "28 of 30: bound just over 0.8");
    assert_eq!(know([27, 3]), Know::Unknown, "27 of 30 is below the bound");
    assert_eq!(know([0, 30]), Know::Blind);
    assert_eq!(
        know([3, 27]),
        Know::Unknown,
        "3 of 30 is not provably blind"
    );
    assert_eq!(know([2, 28]), Know::Blind);
    assert_eq!(know([35, 35]), Know::Unknown);
    assert!(wilson(28, 30, true) >= 0.80 && wilson(27, 30, true) < 0.80);
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn the_true_coverage_has_a_horizon_a_blocked_sector_an_edge_and_a_cone() {
    let t = BASE;
    // 28 kft: horizon 4.12 (sqrt 300 + sqrt 8534) km = 460 km = 248 NM, so the 200 NM range binds.
    assert!((t.pd(150.0, 300.0, 28_000) - 0.95).abs() < 1e-12);
    assert!(
        (t.pd(195.0, 300.0, 28_000) - 0.70).abs() < 1e-12,
        "near the edge"
    );
    assert_eq!(t.pd(201.0, 300.0, 28_000), 0.0, "past the range");
    // 2000 ft: horizon 4.12 (17.3 + 24.7) km = 173 km = 93 NM.
    assert_eq!(t.pd(100.0, 300.0, 2_000), 0.0, "below the horizon");
    assert!((t.pd(60.0, 300.0, 2_000) - 0.95).abs() < 1e-12);
    // Blocked sector 100 to 190 degrees below 12 kft.
    assert_eq!(t.pd(60.0, 150.0, 8_000), 0.0);
    assert!((t.pd(60.0, 150.0, 15_000) - 0.95).abs() < 1e-12);
    assert!((t.pd(60.0, 90.0, 8_000) - 0.95).abs() < 1e-12);
    // Cone: 60 kft at 10 NM is above 40 degrees; the grid starts at 10 NM, so lower aircraft never show it.
    assert_eq!(t.pd(10.0, 300.0, 60_000), 0.0);
    assert!(t.pd(10.0, 300.0, 45_000) > 0.0);
    assert_eq!(
        Truth {
            gate: Some((50.0, true)),
            ..t
        }
        .pd(60.0, 300.0, 20_000),
        0.0
    );
    assert!(
        Truth {
            gate: Some((50.0, true)),
            ..t
        }
        .pd(40.0, 300.0, 20_000)
            > 0.0
    );
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn a_grid_learned_from_a_clear_sky_is_known_seen_and_one_from_a_blind_sector_is_known_blind() {
    // One aircraft series circling at 60 NM and 20 kft for two hours, then one in the blocked sector.
    let mk = |az0: f64| -> Series {
        let mut s = Vec::new();
        let mut t = 0.0;
        while t < 7200.0 {
            let az = (az0 + t * 0.001).to_radians();
            s.push(Samp {
                t,
                x: (60.0 * NM * az.sin()) as f32,
                y: (60.0 * NM * az.cos()) as f32,
                alt: 8_000,
            });
            t += 10.0;
        }
        Series { id: 1, s }
    };
    let clear = learn(&[mk(250.0)], &BASE, 1.0, 0.0, 7200.0, false);
    let blocked = learn(&[mk(120.0)], &BASE, 1.0, 0.0, 7200.0, false);
    assert_eq!(clear.at(60.0, 250.1 + 0.2, 8_000), Know::Seen);
    assert_eq!(blocked.at(60.0, 123.0, 8_000), Know::Blind);
    // An aircraft never there leaves the cell unknown.
    assert_eq!(clear.at(100.0, 10.0, 8_000), Know::Unknown);
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn the_guard_trips_in_an_outage_and_not_when_one_sector_goes_dark() {
    let mut s = Vec::new();
    let mut ss = Vec::new();
    for i in 0..20 {
        s.clear();
        let mut t = 0.0;
        while t < 4000.0 {
            let az = (230.0 + f64::from(i) * 2.0 + t * 0.0005).to_radians();
            s.push(Samp {
                t,
                x: (60.0 * NM * az.sin()) as f32,
                y: (60.0 * NM * az.cos()) as f32,
                alt: 20_000,
            });
            t += 10.0;
        }
        ss.push(Series {
            id: i,
            s: s.clone(),
        });
    }
    let map = learn(&ss, &BASE, 1.0, 0.0, 3000.0, false);
    let out = |k: i64| State {
        out: (2..5).contains(&k),
        scale: 1.0,
    };
    let trips = guard_trips(&ss, &map, &BASE, &out, 6, 3200.0);
    assert_eq!(trips, [false, false, true, true, true, false]);
    // Falling to 0.7 everywhere stays over half detected: no trip, which the report shows.
    let low = |_k: i64| State {
        out: false,
        scale: 0.7 / 0.95,
    };
    assert!(guard_trips(&ss, &map, &BASE, &low, 6, 3200.0)
        .iter()
        .all(|t| !*t));
}

// REQ: OA-TRK-323, OA-TRK-431
#[test]
fn the_history_counts_silent_scans_once_and_unknown_cells_not_at_all() {
    let mut h = History::default();
    assert_eq!(step(&mut h, 1, Scan::Silent), None);
    assert_eq!(step(&mut h, 1, Scan::Silent), None, "a scan counts once");
    assert_eq!(step(&mut h, 2, Scan::OutOfReach), None);
    assert_eq!(step(&mut h, 3, Scan::Silent), None);
    assert_eq!(h.silent_run, 2);
    assert_eq!(step(&mut h, 4, Scan::Joined), Some(2));
}
