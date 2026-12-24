//! Scores a fusion run against the ADS-B reports of the same file. Shell (B1).
//!
//! The truth is the file's ADS-B reports, linearly interpolated between two reports at most
//! [`ScoreParams::bracket_ns`] apart. A fused track is joined to an aircraft at a scoring time by
//! position and by Mode 3/A code together: the track's state at that time (its latest row within
//! [`ScoreParams::stale_ns`], moved on by its velocity) must be within [`ScoreParams::gate_m`]
//! horizontally and [`ScoreParams::gate_alt_ft`] vertically (when both have an altitude) of the
//! aircraft, and the two codes must not differ when both have one. A track claims the nearest such
//! aircraft; the nearest claimant of an aircraft is its primary track, the others are duplicates.
//! A code never joins on its own.
//!
//! An aircraft counts for continuity only at the scoring times a radar plot lies within the gate
//! and [`ScoreParams::visible_ns`] of it (the radar saw it); aircraft with no ADS-B are judged
//! against the STARS track records of the same file (docs/PPB_FORMAT.md section 7).

use crate::calendar::format_utc;
use crate::plane::PlaneMap;
use crate::reader::{AdsReport, Capture, StarsRef};
use crate::run::RunResult;
use crate::sites::SiteFit;
use oa_track::radar::{NONE_ALT, NONE_CODE};
use oa_track::{TrackOutput, NO_IDENT, O_HAS_ALT, O_TICK};
use oa_track_score::esassp::Detection;
use oa_track_score::track_score::{
    score_tracks_cover, ScoreParams as LibParams, TruthPoint, DEFAULT_PARAMS,
};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

mod r20;

const EARTH_R_M: f64 = 6_371_008.8;
const NS: i64 = 1_000_000_000;
/// Hash cell size, degrees (about 5.5 km, larger than the gate).
const CELL_DEG: f64 = 0.05;
/// Examples listed of each defect.
pub const EXAMPLES: usize = 3;

/// The scoring settings, all named in the report. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoreParams {
    pub gate_m: f64,
    pub gate_alt_ft: f64,
    pub step_ns: i64,
    pub bracket_ns: i64,
    pub stale_ns: i64,
    pub visible_ns: i64,
    /// A STARS track point with no ADS-B aircraft within this is radar-only traffic, metres.
    pub ref_radius_m: f64,
    /// A track within this of a STARS track point is on the same traffic, metres.
    pub ref_gate_m: f64,
    /// A gap in an aircraft's tracking longer than this is reported, ns.
    pub gap_ns: i64,
    /// A radar-only reference aircraft needs this many track points.
    pub min_ref_points: usize,
    /// An aircraft slower than this over 20 s is on the ground and is not scored, m/s.
    pub min_speed_mps: f64,
    /// A track's newest plot backs a claim when it is within the gate of the aircraft, m.
    pub backing_gate_m: f64,
    /// Swaps with a gap up to this are reported apart from longer ones, ns.
    pub swap_near_ns: i64,
}

/// 1.5 NM, 1000 ft, a 6 s grid, ADS-B reports at most 10 s apart, a track state at most 5 s old,
/// a radar plot within 13 s, 5 NM for radar-only traffic, 4 km to a STARS track point (kept 2 s apart per track), gaps over 36 s (three 12 s scans).
pub const DEFAULT_SCORE: ScoreParams = ScoreParams {
    gate_m: 2_778.0,
    gate_alt_ft: 1_000.0,
    step_ns: 6 * NS,
    bracket_ns: 10 * NS,
    stale_ns: 5 * NS,
    visible_ns: 13 * NS,
    ref_radius_m: 9_260.0,
    ref_gate_m: 4_000.0,
    gap_ns: 36 * NS,
    min_ref_points: 10,
    min_speed_mps: 25.0,
    backing_gate_m: 2_778.0,
    swap_near_ns: 12 * NS,
};

#[derive(Debug, Clone, Copy)]
struct TruthPt {
    t: i64,
    lat: f64,
    lon: f64,
    alt: i32,
    code: u16,
}

struct Truth {
    icao: u32,
    pts: Vec<TruthPt>,
}

#[derive(Debug, Clone, Copy)]
struct Pos {
    lat: f64,
    lon: f64,
    alt: i32,
    code: u16,
}

fn build_truth(ads: &[AdsReport]) -> Vec<Truth> {
    let mut by: BTreeMap<u32, Vec<TruthPt>> = BTreeMap::new();
    for a in ads {
        by.entry(a.icao).or_default().push(TruthPt {
            t: a.time_ns,
            lat: a.lat_deg,
            lon: a.lon_deg,
            alt: a.alt_ft,
            code: a.mode_a,
        });
    }
    by.into_iter()
        .map(|(icao, mut pts)| {
            pts.sort_by_key(|p| p.t);
            pts.dedup_by_key(|p| p.t);
            Truth { icao, pts }
        })
        .collect()
}

fn truth_at(tr: &Truth, t: i64, bracket: i64) -> Option<Pos> {
    let k = tr.pts.partition_point(|p| p.t <= t);
    let a = tr.pts.get(k.checked_sub(1)?)?;
    // No extrapolation: after the last report only that report's own instant is known.
    let b = match tr.pts.get(k) {
        Some(b) => b,
        None if t == a.t => a,
        None => return None,
    };
    if b.t - a.t > bracket && t != a.t {
        return None;
    }
    let f = if b.t > a.t {
        (t - a.t) as f64 / (b.t - a.t) as f64
    } else {
        0.0
    };
    let alt = if a.alt == NONE_ALT || b.alt == NONE_ALT {
        NONE_ALT
    } else {
        a.alt + ((f64::from(b.alt - a.alt)) * f).round() as i32
    };
    Some(Pos {
        lat: a.lat + (b.lat - a.lat) * f,
        lon: a.lon + (b.lon - a.lon) * f,
        alt,
        code: if a.code != NONE_CODE { a.code } else { b.code },
    })
}

/// Ground speed over the 20 s centred on `t`, m/s, from the ADS-B positions at `t - 10 s` and
/// `t + 10 s` (or `t` itself where one is missing); `None` when neither side is known.
fn speed_mps(tr: &Truth, t: i64, bracket: i64) -> Option<f64> {
    let half = 10 * NS;
    let a = truth_at(tr, t - half, bracket);
    let b = truth_at(tr, t + half, bracket);
    let mid = truth_at(tr, t, bracket);
    let (p, q, dt) = match (a, mid, b) {
        (Some(a), _, Some(b)) => (a, b, 2.0 * half as f64),
        (Some(a), Some(m), None) => (a, m, half as f64),
        (None, Some(m), Some(b)) => (m, b, half as f64),
        _ => return None,
    };
    Some(dist_m((p.lat, p.lon), (q.lat, q.lon)) / (dt / 1e9))
}

/// Horizontal distance, metres, on the local plane.
fn dist_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dy = (b.0 - a.0).to_radians() * EARTH_R_M;
    let dx = (b.1 - a.1).to_radians() * EARTH_R_M * ((a.0 + b.0) / 2.0).to_radians().cos();
    dx.hypot(dy)
}

fn cell(lat: f64, lon: f64) -> (i32, i32) {
    (
        (lat / CELL_DEG).floor() as i32,
        (lon / CELL_DEG).floor() as i32,
    )
}

fn near_cells(lat: f64, lon: f64) -> impl Iterator<Item = (i32, i32)> {
    let (a, b) = cell(lat, lon);
    (-1..=1).flat_map(move |i| (-1..=1).map(move |j| (a + i, b + j)))
}

/// The state of a track at `t`, from its latest row at or before it.
#[derive(Debug, Clone, Copy)]
struct State {
    pos: Pos,
    row: usize,
}

fn track_state(out: &TrackOutput, rows: &[usize], t: i64, stale: i64) -> Option<State> {
    let k = rows.partition_point(|&r| out.t_ns.get(r).is_some_and(|&rt| rt <= t));
    let r = *rows.get(k.checked_sub(1)?)?;
    let rt = *out.t_ns.get(r)?;
    if t - rt > stale {
        return None;
    }
    let dt = (t - rt) as f64 / 1e9;
    let lat = f64::from(*out.lat_e7.get(r)?) / 1e7;
    let lon = f64::from(*out.lon_e7.get(r)?) / 1e7;
    let (ve, vn) = (
        f64::from(*out.vel_east_mps.get(r)?),
        f64::from(*out.vel_north_mps.get(r)?),
    );
    let lat2 = lat + (vn * dt / EARTH_R_M).to_degrees();
    let lon2 = lon + (ve * dt / (EARTH_R_M * lat.to_radians().cos())).to_degrees();
    let has_alt = out.flags.get(r).is_some_and(|f| f & O_HAS_ALT != 0);
    let alt = out
        .alt_ft
        .get(r)
        .copied()
        .filter(|a| has_alt && a.is_finite());
    Some(State {
        pos: Pos {
            lat: lat2,
            lon: lon2,
            alt: alt.map_or(NONE_ALT, |a| a.round() as i32),
            code: out
                .ident
                .get(r)
                .copied()
                .filter(|c| *c != NO_IDENT)
                .unwrap_or(NONE_CODE),
        },
        row: r,
    })
}

fn compatible(p: &ScoreParams, track: &Pos, truth: &Pos) -> bool {
    let code_ok = if track.code == NONE_CODE {
        truth.code == NONE_CODE
    } else {
        truth.code == NONE_CODE || track.code == truth.code
    };
    let alt_ok = track.alt == NONE_ALT
        || truth.alt == NONE_ALT
        || f64::from((track.alt - truth.alt).abs()) <= p.gate_alt_ft;
    code_ok && alt_ok
}

/// Nearest-rank percentiles.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pct {
    pub n: usize,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
}

pub fn pct(mut v: Vec<f64>) -> Pct {
    v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    let at = |p: f64| {
        let i = ((p * v.len() as f64).ceil() as usize).saturating_sub(1);
        v.get(i).copied().unwrap_or(f64::NAN)
    };
    Pct {
        n: v.len(),
        p50: at(0.50),
        p95: at(0.95),
        p99: at(0.99),
    }
}

/// An example of a defect: when, which track, which codes.
#[derive(Debug, Clone, PartialEq)]
pub struct Example {
    pub time_ns: i64,
    pub text: String,
}

/// Everything the scorer found. A7.2: cold, one per run.
#[derive(Debug, Clone, Default)]
pub struct ScoreReport {
    pub aircraft: usize,
    pub aircraft_visible: usize,
    pub grid_points: usize,
    pub visible_points: usize,
    pub tracked_points: usize,
    pub error_m: Pct,
    pub error_by_radar: Vec<(String, Pct)>,
    pub error_unattributed: usize,
    pub never_tracked: usize,
    pub first_track_s: Pct,
    pub gaps_over: usize,
    pub gap_s: Pct,
    pub aircraft_with_gap: usize,
    pub lost_for_good: usize,
    pub duplicate_sum: usize,
    pub aircraft_with_duplicates: usize,
    pub duplicate_points: usize,
    /// Every change between runs of at least two scoring times, whatever the gap.
    pub swaps_loose: usize,
    /// Changes between two strong runs, by the gap between them: 12 s or less, and longer.
    pub swaps_near: usize,
    pub swaps_far: usize,
    /// Claims whose row is timed at no plot of the capture, so the swap check could not back
    /// them: over nothing when the tracker leaves plot stamps as they are. A run that moves
    /// stamps makes this large and its swap counts mean nothing.
    pub swap_claims_no_plot: usize,
    pub tracks_total: usize,
    pub tracks_alive_3: usize,
    pub tracks_claiming: usize,
    pub tracks_radar_only: usize,
    pub tracks_unreferenced_coded: usize,
    pub tracks_outside_cover: usize,
    pub cover_radius_m: f64,
    pub false_tracks: usize,
    pub ref_aircraft: usize,
    pub ref_aircraft_tracked: usize,
    pub ref_points: usize,
    pub ref_points_tracked: usize,
    pub split_keys: usize,
    pub split_keys_one_ads: usize,
    pub split_keys_radar_only: usize,
    pub split_keys_false: usize,
    pub split_rows: usize,
    pub code_keys: usize,
    pub code_keys_one_ads: usize,
    pub swap_examples: Vec<Example>,
    /// Every strong swap: the track, the aircraft it left (ICAO address) and the end of its run,
    /// the aircraft it went to and the start of its run.
    pub swaps: Vec<(u32, u32, i64, u32, i64)>,
    pub false_examples: Vec<Example>,
    pub dup_examples: Vec<Example>,
    pub gap_examples: Vec<Example>,
    pub split_examples: Vec<Example>,
    pub esassp: String,
    /// R20 against the radar-visible moving ADS-B aircraft, as the library counts it.
    pub r20_ads: r20::R20Counts,
    /// R20 against those, the slow ADS-B aircraft a radar sees and the STARS Established tracks.
    /// The library's own count of the same: near 9 NM, near 7 NM, away, fewer reports.
    pub r20_library: [u64; 4],
    pub r20_stars: r20::R20Counts,
    pub stars_dups: r20::StarsDups,
    /// Span of the run, hours.
    pub span_h: f64,
    /// Keys with at least [`WANDER_JUMPS`] implied jumps over [`WANDER_MPS`] within [`WANDER_DT_S`]
    /// between consecutive reports.
    pub wander_keys: usize,
    /// ESASSP R2 for the 5 NM and 3 NM services (flights, the share meeting the limit, the lowest).
    pub pu: [oa_track_score::esassp::PuService; 2],
    pub note: Vec<String>,
}

#[derive(Default)]
struct KeyAcc {
    alive: u32,
    coded: u32,
    inside: u32,
    claimed: u32,
    ref_hits: u32,
    /// Scoring time, claimed aircraft, and whether the track's newest plot backs the claim.
    seq: Vec<(i64, u32, bool)>,
}

#[derive(Clone, Copy)]
struct Sample {
    t: i64,
    /// A radar plot lies within the gate and the aircraft moves at the speed floor or more.
    visible: bool,
    /// A radar plot lies within the gate, moving or not.
    seen: bool,
    primary: Option<(u32, f64, Option<u16>)>,
    dups: u8,
}

fn hex(icao: u32) -> String {
    format!("{icao:06x}")
}

fn code_text(c: u16) -> String {
    if c == NONE_CODE {
        "none".to_owned()
    } else {
        format!("{c:04o}")
    }
}

/// Plot positions (time, lat, lon) in time order, from the plane positions STARS gave the plots.
fn plot_points(cap: &Capture, map: &PlaneMap) -> Vec<(i64, f64, f64)> {
    let mut v: Vec<(i64, f64, f64)> = cap
        .plots
        .iter()
        .filter(|p| p.x_nm != 0.0 || p.y_nm != 0.0)
        .map(|p| {
            let (la, lo) = map.to_geodetic(f64::from(p.x_nm), f64::from(p.y_nm));
            (p.time_ns, la, lo)
        })
        .collect();
    v.sort_by_key(|p| p.0);
    v
}

/// What the scoring passes collect.
#[derive(Default)]
struct Accum {
    samples: Vec<Vec<Sample>>,
    keys: BTreeMap<u32, KeyAcc>,
    errors: Vec<(f64, Option<u16>)>,
    ref_pts: BTreeMap<u32, Vec<(i64, bool)>>,
    dup_ex: Vec<(i64, u32, u32, u32)>,
    /// Claims whose row is timed at no plot of the capture.
    no_plot: usize,
}

/// The truth, the radar plots and the live tracks at one scoring time.
struct Step {
    tpos: Vec<Option<Pos>>,
    thash: HashMap<(i32, i32), Vec<usize>>,
    states: Vec<(u32, State)>,
    unclaimed: Vec<u32>,
}

struct Index<'a> {
    cap: &'a Capture,
    out: &'a TrackOutput,
    truths: Vec<Truth>,
    keys: BTreeMap<u32, Vec<usize>>,
    plots: Vec<(i64, f64, f64)>,
    refs_by_bin: BTreeMap<i64, Vec<usize>>,
    /// Centre (latitude, longitude) and radius, metres, of the ADS-B cover: the ADS-B sensor's
    /// position and the 99th percentile of the distance of its reports from it.
    cover: ((f64, f64), f64),
}

fn rows_by_key(out: &TrackOutput) -> BTreeMap<u32, Vec<usize>> {
    let mut m: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, k) in out.addr.iter().enumerate() {
        m.entry(*k).or_default().push(i);
    }
    for v in m.values_mut() {
        v.sort_by_key(|&r| out.t_ns.get(r).copied().unwrap_or(0));
    }
    m
}

/// Scores `run` against the capture's ADS-B reports.
pub fn score(
    cap: &Capture,
    map: &PlaneMap,
    fits: &[SiteFit],
    run: &RunResult,
    p: &ScoreParams,
) -> ScoreReport {
    let mut rep = ScoreReport::default();
    let centre = cap
        .ads_sites
        .first()
        .and_then(|&i| cap.header.sensors.get(i))
        .map_or((cap.header.ref_lat_deg, cap.header.ref_lon_deg), |s| {
            map.to_geodetic(s.x_nm, s.y_nm)
        });
    let radius = pct(cap
        .ads
        .iter()
        .map(|a| dist_m(centre, (a.lat_deg, a.lon_deg)))
        .collect())
    .p99;
    rep.cover_radius_m = radius;
    let ix = Index {
        cover: (centre, radius),
        cap,
        out: &run.out,
        truths: build_truth(&cap.ads),
        keys: rows_by_key(&run.out),
        plots: plot_points(cap, map),
        refs_by_bin: {
            let mut m: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
            for (i, r) in cap.refs.iter().enumerate() {
                m.entry(r.time_ns.div_euclid(p.step_ns))
                    .or_default()
                    .push(i);
            }
            m
        },
    };
    rep.aircraft = ix.truths.len();
    let t0 = (run.first_ns.div_euclid(p.step_ns) + 1) * p.step_ns;
    let t1 = run.last_ns;
    let mut acc = Accum {
        samples: vec![Vec::new(); ix.truths.len()],
        ..Accum::default()
    };
    let mut t = t0;
    while t <= t1 {
        grid_step(&ix, p, run, t, &mut acc);
        t += p.step_ns;
    }
    summarize(&ix, p, run, fits, &acc, &mut rep);
    rep.swap_claims_no_plot = acc.no_plot;
    let samples = std::mem::take(&mut acc.samples);
    for (t, key, a, b) in acc.dup_ex.iter().copied().take(EXAMPLES) {
        rep.dup_examples.push(Example {
            time_ns: t,
            text: format!(
                "{} aircraft {}: tracks {key:#x} and {b:#x} both follow it (code {})",
                format_utc(t),
                hex(a),
                code_text(
                    ix.truths
                        .iter()
                        .find(|x| x.icao == a)
                        .and_then(|x| truth_at(x, t, p.bracket_ns))
                        .map_or(NONE_CODE, |q| q.code)
                )
            ),
        });
    }
    rep.span_h = (run.last_ns - run.first_ns) as f64 / 3.6e12;
    (rep.r20_ads, _) = r20::r20(&ix, p, run, &samples, r20::Truth::AdsOnly);
    (rep.r20_stars, rep.stars_dups) = r20::r20(&ix, p, run, &samples, r20::Truth::AdsAndStars);
    let dets = detections(&ix, cap, map, fits);
    esassp_block(&ix, p, run, &samples, &dets, &mut rep);
    rep
}

fn grid_step(ix: &Index<'_>, p: &ScoreParams, run: &RunResult, t: i64, acc: &mut Accum) {
    // Truth at t, hashed.
    let mut tpos: Vec<Option<Pos>> = Vec::with_capacity(ix.truths.len());
    let mut thash: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (i, tr) in ix.truths.iter().enumerate() {
        let q = truth_at(tr, t, p.bracket_ns);
        if let Some(q) = q {
            thash.entry(cell(q.lat, q.lon)).or_default().push(i);
        }
        tpos.push(q);
    }
    // Radar plots near in time, hashed.
    let lo = ix.plots.partition_point(|x| x.0 < t - p.visible_ns);
    let hi = ix.plots.partition_point(|x| x.0 <= t + p.visible_ns);
    let mut phash: HashMap<(i32, i32), Vec<(f64, f64)>> = HashMap::new();
    for &(_, la, lo2) in ix.plots.get(lo..hi).unwrap_or(&[]) {
        phash.entry(cell(la, lo2)).or_default().push((la, lo2));
    }
    // Live tracks.
    let mut states: Vec<(u32, State)> = Vec::new();
    for (&k, rows) in &ix.keys {
        if let Some(s) = track_state(ix.out, rows, t, p.stale_ns) {
            states.push((k, s));
        }
    }
    // Each track claims the nearest compatible aircraft.
    let mut claimants: HashMap<usize, Vec<(u32, f64, usize)>> = HashMap::new();
    let mut unclaimed: Vec<u32> = Vec::new();
    let mut no_plot = 0usize;
    for (k, s) in &states {
        let mut best: Option<(usize, f64)> = None;
        for c in near_cells(s.pos.lat, s.pos.lon) {
            for &ai in thash.get(&c).map_or(&[][..], Vec::as_slice) {
                let Some(Some(q)) = tpos.get(ai) else {
                    continue;
                };
                let d = dist_m((s.pos.lat, s.pos.lon), (q.lat, q.lon));
                if d <= p.gate_m && compatible(p, &s.pos, q) && best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((ai, d));
                }
            }
        }
        let a = acc.keys.entry(*k).or_default();
        a.alive += 1;
        a.coded += u32::from(s.pos.code != NONE_CODE);
        a.inside += u32::from(dist_m(ix.cover.0, (s.pos.lat, s.pos.lon)) <= ix.cover.1);
        match best {
            Some((ai, d)) => {
                a.claimed += 1;
                if let Some(tr) = ix.truths.get(ai) {
                    let backed = backs_claim(ix, p, run, *k, s.row, t, ai).unwrap_or_else(|| {
                        no_plot += 1usize;
                        false
                    });
                    a.seq.push((t, tr.icao, backed));
                }
                claimants.entry(ai).or_default().push((*k, d, s.row));
            }
            None => unclaimed.push(*k),
        }
    }
    acc.no_plot += no_plot;
    // Samples of each aircraft present at t.
    for (ai, q) in tpos.iter().enumerate() {
        let Some(q) = q else { continue };
        let visible = near_cells(q.lat, q.lon).any(|c| {
            phash.get(&c).is_some_and(|v| {
                v.iter()
                    .any(|&(la, lo2)| dist_m((q.lat, q.lon), (la, lo2)) <= p.gate_m)
            })
        });
        let moving = ix
            .truths
            .get(ai)
            .and_then(|tr| speed_mps(tr, t, p.bracket_ns))
            .is_some_and(|v| v >= p.min_speed_mps);
        let seen = visible;
        let visible = visible && moving;
        let mut s = Sample {
            t,
            visible,
            seen,
            primary: None,
            dups: 0,
        };
        if let Some(list) = claimants.get_mut(&ai) {
            list.sort_by(|a, b| oa_math::cmp_canon_f64(a.1, b.1).then(a.0.cmp(&b.0)));
            if let Some(&(k, d, row)) = list.first() {
                let radar = ix
                    .out
                    .meas_ns
                    .get(row)
                    .and_then(|m| run.plot_radar.get(&(*m, k)))
                    .copied();
                s.primary = Some((k, d, radar));
                if visible {
                    acc.errors.push((d, radar));
                }
            }
            s.dups = u8::try_from(list.len().saturating_sub(1)).unwrap_or(u8::MAX);
            if s.dups > 0 && visible {
                if let (Some(&(k0, _, _)), Some(&(k1, _, _)), Some(tr)) =
                    (list.first(), list.get(1), ix.truths.get(ai))
                {
                    acc.dup_ex.push((t, k0, tr.icao, k1));
                }
            }
        }
        if let Some(v) = acc.samples.get_mut(ai) {
            v.push(s);
        }
    }
    // STARS track points of this bin.
    let step = Step {
        tpos,
        thash,
        states,
        unclaimed,
    };
    ref_step(ix, p, t, &step, acc);
}

fn ref_step(ix: &Index<'_>, p: &ScoreParams, t: i64, step: &Step, acc: &mut Accum) {
    let (tpos, thash, states, unclaimed) = (&step.tpos, &step.thash, &step.states, &step.unclaimed);
    let bin = t.div_euclid(p.step_ns);
    let near_ads = |r: &StarsRef| {
        near_cells(r.lat_deg, r.lon_deg).any(|c| {
            thash.get(&c).is_some_and(|v| {
                v.iter().any(|&ai| {
                    tpos.get(ai).copied().flatten().is_some_and(|q| {
                        dist_m((r.lat_deg, r.lon_deg), (q.lat, q.lon)) <= p.ref_radius_m
                    })
                })
            })
        })
    };
    let hits = |r: &StarsRef| {
        states
            .iter()
            .filter(|(_, s)| dist_m((r.lat_deg, r.lon_deg), (s.pos.lat, s.pos.lon)) <= p.ref_gate_m)
            .map(|(k, _)| *k)
            .collect::<Vec<u32>>()
    };
    // An unclaimed track is confirmed by a STARS point in the bin of the scoring time or the one
    // before it.
    let mut credited: Vec<u32> = Vec::new();
    for b in [bin - 1, bin] {
        for &ri in ix.refs_by_bin.get(&b).map_or(&[][..], Vec::as_slice) {
            let Some(r) = ix.cap.refs.get(ri) else {
                continue;
            };
            for k in hits(r) {
                if unclaimed.contains(&k) && !credited.contains(&k) {
                    credited.push(k);
                }
            }
        }
    }
    for &ri in ix.refs_by_bin.get(&bin).map_or(&[][..], Vec::as_slice) {
        let Some(r) = ix.cap.refs.get(ri) else {
            continue;
        };
        if !near_ads(r) {
            let hit = !hits(r).is_empty();
            acc.ref_pts
                .entry(r.track_no)
                .or_default()
                .push((r.time_ns, hit));
        }
    }
    for k in credited {
        if let Some(a) = acc.keys.get_mut(&k) {
            a.ref_hits += 1;
        }
    }
}

fn summarize(
    ix: &Index<'_>,
    p: &ScoreParams,
    run: &RunResult,
    fits: &[SiteFit],
    acc: &Accum,
    rep: &mut ScoreReport,
) {
    let (samples, errors) = (&acc.samples, &acc.errors);
    rep.grid_points = samples.iter().map(Vec::len).sum();
    rep.error_m = pct(errors.iter().map(|e| e.0).collect());
    rep.error_unattributed = errors.iter().filter(|e| e.1.is_none()).count();
    for (i, f) in fits.iter().enumerate() {
        let v: Vec<f64> = errors
            .iter()
            .filter(|e| e.1 == u16::try_from(i).ok())
            .map(|e| e.0)
            .collect();
        rep.error_by_radar.push((f.name.clone(), pct(v)));
    }
    let (mut firsts, mut gaps) = (Vec::new(), Vec::new());
    for (ai, v) in samples.iter().enumerate() {
        let Some(tr) = ix.truths.get(ai) else {
            continue;
        };
        let vis: Vec<&Sample> = v.iter().filter(|s| s.visible).collect();
        if vis.is_empty() {
            continue;
        }
        rep.aircraft_visible += 1;
        rep.visible_points += vis.len();
        let tracked: Vec<&&Sample> = vis.iter().filter(|s| s.primary.is_some()).collect();
        rep.tracked_points += tracked.len();
        let max_dup = vis.iter().map(|s| usize::from(s.dups)).max().unwrap_or(0);
        rep.duplicate_sum += max_dup;
        rep.aircraft_with_duplicates += usize::from(max_dup > 0);
        rep.duplicate_points += vis.iter().filter(|s| s.dups > 0).count();
        let Some(first) = tracked.first() else {
            rep.never_tracked += 1;
            continue;
        };
        if let Some(f0) = vis.first() {
            firsts.push((first.t - f0.t) as f64 / 1e9);
        }
        let any_gap = continuity(tr, v, p, rep, &mut gaps);
        rep.aircraft_with_gap += usize::from(any_gap);
    }
    rep.first_track_s = pct(firsts);
    rep.gap_s = pct(gaps);
    key_summary(ix, p, &acc.keys, rep);
    ref_summary(p, &acc.ref_pts, rep);
    flag_summary(ix, run, &acc.keys, rep);
}

/// Gaps in the tracking of one aircraft. A stretch of scoring times is unbroken while the aircraft
/// is scored at each (no hole in the ADS-B reports, on the ground or out of sight of the radars
/// ends it); a gap is a tracked time and the next tracked time of one stretch more than
/// `gap_ns` apart, and a stretch that ends more than `gap_ns` after its last tracked time is lost.
/// Returns whether the aircraft had a gap.
fn continuity(
    tr: &Truth,
    v: &[Sample],
    p: &ScoreParams,
    rep: &mut ScoreReport,
    gaps: &mut Vec<f64>,
) -> bool {
    let mut any_gap = false;
    let mut last_tracked: Option<i64> = None;
    let mut last_seen: i64 = 0;
    let mut prev_t: Option<i64> = None;
    let end_stretch = |last_tracked: &mut Option<i64>, last_seen: i64, rep: &mut ScoreReport| {
        if last_tracked.is_some_and(|l| last_seen - l > p.gap_ns) {
            rep.lost_for_good += 1;
        }
        *last_tracked = None;
    };
    for s in v {
        if prev_t.is_some_and(|pt| s.t - pt > 2 * p.step_ns) || !s.visible {
            end_stretch(&mut last_tracked, last_seen, rep);
        }
        prev_t = Some(s.t);
        if !s.visible {
            continue;
        }
        last_seen = s.t;
        if s.primary.is_none() {
            continue;
        }
        if let Some(l) = last_tracked {
            let gap = s.t - l;
            if gap > p.gap_ns {
                rep.gaps_over += 1;
                any_gap = true;
                gaps.push(gap as f64 / 1e9);
                if rep.gap_examples.len() < EXAMPLES {
                    rep.gap_examples.push(Example {
                        time_ns: l,
                        text: format!(
                            "{}: aircraft {} (code {}) untracked {} s",
                            format_utc(l),
                            hex(tr.icao),
                            code_text(truth_at(tr, l, p.bracket_ns).map_or(NONE_CODE, |q| q.code)),
                            gap / NS
                        ),
                    });
                }
            }
        }
        last_tracked = Some(s.t);
    }
    end_stretch(&mut last_tracked, last_seen, rep);
    any_gap
}

fn key_summary(
    ix: &Index<'_>,
    p: &ScoreParams,
    acc: &BTreeMap<u32, KeyAcc>,
    rep: &mut ScoreReport,
) {
    rep.tracks_total = ix.keys.len();
    for (&k, a) in acc {
        if a.alive >= 3 {
            rep.tracks_alive_3 += 1;
        }
        if a.claimed > 0 {
            rep.tracks_claiming += 1;
        } else if a.alive >= 3 {
            if a.inside * 2 < a.alive {
                rep.tracks_outside_cover += 1;
            } else if a.ref_hits * 2 >= a.alive {
                rep.tracks_radar_only += 1;
            } else if a.coded * 2 >= a.alive {
                rep.tracks_unreferenced_coded += 1;
            } else {
                rep.false_tracks += 1;
                if rep.false_examples.len() < EXAMPLES {
                    let rows = ix.keys.get(&k).map_or(&[][..], Vec::as_slice);
                    let first = rows
                        .first()
                        .and_then(|&r| ix.out.t_ns.get(r))
                        .copied()
                        .unwrap_or(0);
                    let code = rows
                        .iter()
                        .filter_map(|&r| ix.out.ident.get(r))
                        .find(|c| **c != NO_IDENT)
                        .copied()
                        .unwrap_or(NONE_CODE);
                    let (la, lo) = rows.first().map_or((0.0, 0.0), |&r| {
                        (
                            f64::from(ix.out.lat_e7.get(r).copied().unwrap_or(0)) / 1e7,
                            f64::from(ix.out.lon_e7.get(r).copied().unwrap_or(0)) / 1e7,
                        )
                    });
                    let near_ads = ix
                        .truths
                        .iter()
                        .filter_map(|tr| truth_at(tr, first, p.bracket_ns))
                        .map(|q| dist_m((la, lo), (q.lat, q.lon)))
                        .fold(f64::INFINITY, f64::min);
                    let bin = first.div_euclid(p.step_ns);
                    let near_ref = (bin - 1..=bin + 1)
                        .filter_map(|b| ix.refs_by_bin.get(&b))
                        .flatten()
                        .filter_map(|&i| ix.cap.refs.get(i))
                        .map(|r| dist_m((la, lo), (r.lat_deg, r.lon_deg)))
                        .fold(f64::INFINITY, f64::min);
                    rep.false_examples.push(Example {
                        time_ns: first,
                        text: format!(
                            "{}: track {k:#x} at {la:.4} {lo:.4}, {} scoring times alive ({} near a STARS track point), code {}; nearest ADS-B aircraft {:.0} m, nearest STARS track point {:.0} m at that time",
                            format_utc(first), a.alive, a.ref_hits, code_text(code), near_ads, near_ref
                        ),
                    });
                }
            }
        }
        let (loose, strong) = swap_runs(&a.seq, p);
        rep.swaps_loose += loose;
        for (a0, end0, a1, start1) in strong {
            let gap = start1 - end0;
            rep.swaps.push((k, a0, end0, a1, start1));
            if gap <= p.swap_near_ns {
                rep.swaps_near += 1;
            } else {
                rep.swaps_far += 1;
            }
            if rep.swap_examples.len() < EXAMPLES {
                rep.swap_examples.push(Example {
                    time_ns: end0,
                    text: format!(
                        "{} to {}: track {k:#x} moves from aircraft {} to aircraft {}, {} s apart",
                        format_utc(end0),
                        format_utc(start1),
                        hex(a0),
                        hex(a1),
                        gap / NS
                    ),
                });
            }
        }
    }
}

/// Identity changes of one track from its claims, one per scoring time in time order. A run is
/// the claims of one aircraft between two other aircraft, at least two entries long. Returns the
/// loose count (every change between neighbouring runs, gaps in time ignored) and the strong
/// changes `(from, end of its run, to, start of its run)`: between neighbouring runs that both
/// hold at least two consecutive scoring steps and are at least half backed by the track's
/// newest plot.
fn swap_runs(seq: &[(i64, u32, bool)], p: &ScoreParams) -> (usize, Vec<(u32, i64, u32, i64)>) {
    // Each run: the aircraft and its entries (time, backed). Two runs of one aircraft with only
    // one-entry stretches of others between them are one run.
    let mut runs: Vec<(u32, Vec<(i64, bool)>)> = Vec::new();
    for chunk in seq.chunk_by(|x, y| x.1 == y.1) {
        let Some(&(_, ic, _)) = chunk.first() else {
            continue;
        };
        if chunk.len() < 2 {
            continue;
        }
        let entries = chunk.iter().map(|e| (e.0, e.2));
        match runs.last_mut() {
            Some(r) if r.0 == ic => r.1.extend(entries),
            _ => runs.push((ic, entries.collect())),
        }
    }
    let strong = |e: &[(i64, bool)]| {
        let mut longest = 1;
        let mut cur = 1;
        for w in e.windows(2) {
            if let [x, y] = w {
                cur = if y.0 - x.0 == p.step_ns { cur + 1 } else { 1 };
                longest = longest.max(cur);
            }
        }
        longest >= 2 && e.iter().filter(|x| x.1).count() * 2 >= e.len()
    };
    let loose = runs.len().saturating_sub(1);
    let mut out = Vec::new();
    for w in runs.windows(2) {
        if let [a, b] = w {
            if let (Some(a_end), Some(b_start)) = (a.1.last(), b.1.first()) {
                if strong(&a.1) && strong(&b.1) {
                    out.push((a.0, a_end.0, b.0, b_start.0));
                }
            }
        }
    }
    (loose, out)
}

/// Whether the track's newest plot at `t` backs its claim on aircraft `ai`: the track is keyed by
/// that aircraft's own address, or its newest applied plot is at most `visible_ns` old and
/// within `backing_gate_m` of the aircraft at the plot's time.
fn backs_claim(
    ix: &Index<'_>,
    p: &ScoreParams,
    run: &RunResult,
    key: u32,
    row: usize,
    t: i64,
    ai: usize,
) -> Option<bool> {
    let Some(tr) = ix.truths.get(ai) else {
        return Some(false);
    };
    if key == tr.icao {
        return Some(true);
    }
    let rows = ix.keys.get(&key).map_or(&[][..], Vec::as_slice);
    let at = rows.partition_point(|&r| r <= row);
    for &r in rows.get(..at).unwrap_or(&[]).iter().rev() {
        let Some(&rt) = ix.out.t_ns.get(r) else {
            return Some(false);
        };
        if t - rt > 2 * p.visible_ns {
            return Some(false);
        }
        let Some(&m) = ix.out.meas_ns.get(r) else {
            continue;
        };
        if !run.plot_radar.contains_key(&(m, key)) {
            continue;
        }
        if !plot_is_recent(t - m, p) {
            return Some(false);
        }
        let Some(q) = truth_at(tr, m, p.bracket_ns) else {
            return Some(false);
        };
        let lo = ix.plots.partition_point(|x| x.0 < m);
        // The row's measurement time must be a capture plot's own time: a run that moved the
        // stamp matches none, and says so instead of reading as an unbacked claim.
        let same: Vec<_> = ix
            .plots
            .get(lo..)
            .unwrap_or(&[])
            .iter()
            .take_while(|x| x.0 == m)
            .collect();
        if same.is_empty() {
            return None;
        }
        return Some(
            same.iter()
                .any(|x| plot_is_near(dist_m((q.lat, q.lon), (x.1, x.2)), p)),
        );
    }
    Some(false)
}

/// A plot backs a claim when it is at most `visible_ns` old.
fn plot_is_recent(age_ns: i64, p: &ScoreParams) -> bool {
    age_ns <= p.visible_ns
}

/// A plot backs a claim when it is within `backing_gate_m` of the aircraft.
fn plot_is_near(d_m: f64, p: &ScoreParams) -> bool {
    d_m <= p.backing_gate_m
}

fn ref_summary(p: &ScoreParams, ref_pts: &BTreeMap<u32, Vec<(i64, bool)>>, rep: &mut ScoreReport) {
    for pts in ref_pts.values() {
        let mut pts = pts.clone();
        pts.sort_by_key(|x| x.0);
        for seg in pts.chunk_by(|a, b| b.0 - a.0 <= 120 * NS) {
            if seg.len() < p.min_ref_points {
                continue;
            }
            rep.ref_aircraft += 1;
            rep.ref_points += seg.len();
            let hits = seg.iter().filter(|x| x.1).count();
            rep.ref_points_tracked += hits;
            rep.ref_aircraft_tracked += usize::from(hits * 2 >= seg.len());
        }
    }
}

fn flag_summary(
    ix: &Index<'_>,
    run: &RunResult,
    acc: &BTreeMap<u32, KeyAcc>,
    rep: &mut ScoreReport,
) {
    let _ = run;
    for (&k, rows) in &ix.keys {
        let flagged = |bit: u16| {
            rows.iter()
                .filter(|&&r| ix.out.flags.get(r).is_some_and(|f| f & bit != 0))
                .count()
        };
        let sp = flagged(oa_track::O_RADARS_SPLIT);
        let cc = flagged(oa_track::O_CODE_CONFLICT);
        let a = acc.get(&k);
        let class = |a: Option<&KeyAcc>| match a {
            Some(a) if a.claimed * 2 >= a.alive.max(1) => 0,
            Some(a) if a.ref_hits * 2 >= a.alive.max(1) => 1,
            _ => 2,
        };
        if sp > 0 {
            rep.split_keys += 1;
            rep.split_rows += sp;
            match class(a) {
                0 => rep.split_keys_one_ads += 1,
                1 => rep.split_keys_radar_only += 1,
                _ => rep.split_keys_false += 1,
            }
            if rep.split_examples.len() < EXAMPLES {
                let first = rows
                    .iter()
                    .find(|&&r| {
                        ix.out
                            .flags
                            .get(r)
                            .is_some_and(|f| f & oa_track::O_RADARS_SPLIT != 0)
                    })
                    .and_then(|&r| ix.out.t_ns.get(r))
                    .copied()
                    .unwrap_or(0);
                let code = rows
                    .iter()
                    .filter_map(|&r| ix.out.ident.get(r))
                    .find(|c| **c != NO_IDENT)
                    .copied()
                    .unwrap_or(NONE_CODE);
                rep.split_examples.push(Example {
                    time_ns: first,
                    text: format!(
                        "{}: track {k:#x} flagged 2AC? on {sp} rows, code {}, judged {}",
                        format_utc(first),
                        code_text(code),
                        match class(a) {
                            0 => "one ADS-B aircraft",
                            1 => "radar-only traffic",
                            _ => "no matching aircraft",
                        }
                    ),
                });
            }
        }
        if cc > 0 {
            rep.code_keys += 1;
            rep.code_keys_one_ads += usize::from(class(a) == 0);
        }
    }
}

/// The radar plots within the library's claim gate of an aircraft's truth, with the scan period
/// of the radar that made them (the cover and ceiling of ESASSP R2).
fn detections(ix: &Index<'_>, cap: &Capture, map: &PlaneMap, fits: &[SiteFit]) -> Vec<Detection> {
    let ids: HashMap<u16, usize> = fits
        .iter()
        .enumerate()
        .map(|(i, f)| (f.site.sensor, i))
        .collect();
    let mut plots: Vec<(i64, f64, f64, i32, i64)> = Vec::new();
    for q in &cap.plots {
        let Some(&si) = ids.get(&(u16::from(q.site) + 1)) else {
            continue;
        };
        if q.x_nm == 0.0 && q.y_nm == 0.0 {
            continue;
        }
        let (la, lo) = map.to_geodetic(f64::from(q.x_nm), f64::from(q.y_nm));
        let period = fits.get(si).map_or(0, |f| (f.period_s * 1e9) as i64);
        plots.push((q.time_ns, la, lo, q.alt_ft, period));
    }
    plots.sort_by_key(|x| x.0);
    let lib = DEFAULT_PARAMS;
    let mut out = Vec::new();
    for (ai, tr) in ix.truths.iter().enumerate() {
        let (Some(first), Some(last)) = (tr.pts.first(), tr.pts.last()) else {
            continue;
        };
        let lo = plots.partition_point(|x| x.0 < first.t);
        let hi = plots.partition_point(|x| x.0 <= last.t);
        for &(t, la, lo2, alt, period) in plots.get(lo..hi).unwrap_or(&[]) {
            let Some(q) = truth_at(tr, t, 10 * NS) else {
                continue;
            };
            if dist_m((q.lat, q.lon), (la, lo2)) > lib.gate_m {
                continue;
            }
            if alt != NONE_ALT
                && q.alt != NONE_ALT
                && (f64::from(alt) - f64::from(q.alt)).abs() > lib.gate_alt_ft
            {
                continue;
            }
            out.push(Detection {
                id: u32::try_from(ai).unwrap_or(u32::MAX),
                t_ns: t,
                period_ns: period,
            });
        }
    }
    out
}

fn esassp_block(
    ix: &Index<'_>,
    p: &ScoreParams,
    run: &RunResult,
    samples: &[Vec<Sample>],
    dets: &[Detection],
    rep: &mut ScoreReport,
) {
    let mut truth = Vec::new();
    let mut idents = Vec::new();
    for (ai, v) in samples.iter().enumerate() {
        let Some(tr) = ix.truths.get(ai) else {
            continue;
        };
        let id = u32::try_from(ai).unwrap_or(u32::MAX);
        let mut last_code = NONE_CODE;
        for s in v.iter().filter(|s| s.visible) {
            let Some(q) = truth_at(tr, s.t, p.bracket_ns) else {
                continue;
            };
            truth.push(TruthPoint {
                id,
                t_ns: s.t,
                lat_deg: q.lat,
                lon_deg: q.lon,
                alt_ft: if q.alt == NONE_ALT {
                    f64::NAN
                } else {
                    f64::from(q.alt)
                },
            });
            if q.code != NONE_CODE && q.code != last_code {
                idents.push(oa_track_score::esassp::TruthIdent {
                    id,
                    t_ns: s.t,
                    mode_a: q.code,
                    addr: tr.icao,
                });
                last_code = q.code;
            }
        }
    }
    let lib = LibParams {
        warmup_ns: 60 * NS,
        ..DEFAULT_PARAMS
    };
    let card = score_tracks_cover(&truth, &idents, dets, &run.out, &lib);
    rep.wander_keys = wandering_keys(ix, run);
    rep.pu = card.esassp.pu;
    rep.r20_library = [
        card.esassp.false_near_3nm,
        card.esassp.false_near_5nm,
        card.esassp.false_away,
        card.esassp.false_short,
    ];
    rep.esassp = card.render("ESASSP");
    rep.note.push(format!(
        "ESASSP block: the library scorer (oa_track_score::track_score, default settings: 1 NM, 500 ft, 6 s grid, 5 s stale) on {} truth points of radar-visible ADS-B aircraft; its claims are by position and altitude only",
        truth.len()
    ));
}

/// A figure to the whole unit, or "none" where there was nothing to measure.
fn whole(x: f64, unit: &str) -> String {
    if x.is_finite() {
        format!("{x:.0} {unit}")
    } else {
        "none".to_string()
    }
}

fn row_of_pct(name: &str, p: &Pct) -> String {
    format!(
        "  {name}: n {}, median {}, p95 {}, p99 {}\n",
        p.n,
        whole(p.p50, "m"),
        whole(p.p95, "m"),
        whole(p.p99, "m")
    )
}

/// Implied speed above which two consecutive reports of a key are a jump, m/s.
const WANDER_MPS: f64 = 500.0;
/// A jump also moves the key further than this, m: two plots of different radars a second apart
/// differ by registration and measurement noise, which is not a wandering track.
const WANDER_MIN_M: f64 = 1_500.0;
/// Reports further apart than this are not compared, s.
const WANDER_DT_S: i64 = 12;
/// Jumps that make a key a wanderer.
const WANDER_JUMPS: usize = 5;

/// Jumps between consecutive reports `(time ns, lat, lon)`: further apart than 0 and at most
/// [`WANDER_DT_S`], at an implied speed over [`WANDER_MPS`] and over `min_m` apart.
fn jumps(points: &[(i64, f64, f64)], min_m: f64) -> usize {
    points
        .windows(2)
        .filter(|w| {
            let (Some(&(t0, la0, lo0)), Some(&(t1, la1, lo1))) = (w.first(), w.get(1)) else {
                return false;
            };
            let dt = t1 - t0;
            let d = dist_m((la0, lo0), (la1, lo1));
            dt > 0 && dt <= WANDER_DT_S * NS && d > min_m && d / (dt as f64 / 1e9) > WANDER_MPS
        })
        .count()
}

/// Keys with [`WANDER_JUMPS`] or more jumps between consecutive non-tick rows.
fn wandering_keys(ix: &Index<'_>, run: &RunResult) -> usize {
    let mut n = 0;
    for rows in ix.keys.values() {
        let mut pts = Vec::new();
        for &r in rows {
            if run.out.flags.get(r).is_none_or(|f| f & O_TICK != 0) {
                continue;
            }
            if let (Some(&t), Some(&la), Some(&lo)) = (
                run.out.t_ns.get(r),
                run.out.lat_e7.get(r),
                run.out.lon_e7.get(r),
            ) {
                pts.push((t, f64::from(la) / 1e7, f64::from(lo) / 1e7));
            }
        }
        n += usize::from(jumps(&pts, WANDER_MIN_M) >= WANDER_JUMPS);
    }
    n
}

fn r20_line(label: &str, c: &r20::R20Counts, hours: f64) -> String {
    let per_h = |n: u64| if hours > 0.0 { n as f64 / hours } else { 0.0 };
    format!(
        "  R20 against {label}: falsely confirmed near a truth within 9 NM {} ({:.2}/h, limit 1/h), within 7 NM {} ({:.2}/h, limit 2/h); away {}, fewer than 3 reports {}; of the 9 NM ones {} are near a STARS record that is not Established (flag only)\n",
        c.near_9nm,
        per_h(c.near_9nm),
        c.near_7nm,
        per_h(c.near_7nm),
        c.away,
        c.short,
        c.near_pending_stars
    )
}

fn r20_text(r: &ScoreReport) -> String {
    let mut s = String::from("R20 (EUROCONTROL-SPEC-0147 Ed 1.3 4.2.16), both ways\n");
    s += &r20_line("ADS-B truth only", &r.r20_ads, r.span_h);
    s += &r20_line(
        "ADS-B (slow aircraft too) plus STARS Established tracks",
        &r.r20_stars,
        r.span_h,
    );
    let lit = |near: u64, coded: u64, dup: usize| (coded as usize + dup, near);
    let (l9, _) = lit(
        r.r20_stars.near_9nm,
        r.r20_stars.near_9nm_coded,
        r.stars_dups.extra_tracks + r.stars_dups.ads_extra_tracks,
    );
    let (l7, _) = lit(
        r.r20_stars.near_7nm,
        r.r20_stars.near_7nm_coded,
        r.stars_dups.extra_tracks + r.stars_dups.ads_extra_tracks,
    );
    let per_h = |n: usize| {
        if r.span_h > 0.0 {
            n as f64 / r.span_h
        } else {
            0.0
        }
    };
    let _ = writeln!(
        s,
        "  R20 read literally (ADS-B plus STARS truth, duplicates counted as false, tracks without a code left out): within 9 NM {l9} ({:.2}/h), within 7 NM {l7} ({:.2}/h); the 7 NM figure adds all duplicates, which have no distance",
        per_h(l9),
        per_h(l7)
    );
    let _ = writeln!(
        s,
        "  duplicates on STARS aircraft: {} STARS tracks seen, {} with more than one of our tracks at once, {} extra tracks",
        r.stars_dups.aircraft, r.stars_dups.aircraft_with_duplicate, r.stars_dups.extra_tracks
    );
    s
}

/// The report as text.
pub fn render(r: &ScoreReport, p: &ScoreParams, label: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "== {label} ==");
    let _ = writeln!(
        s,
        "join: position within {:.0} m and {:.0} ft, codes not differing, track state at most {} s old, ADS-B reports at most {} s apart, scoring every {} s; aircraft scored only while a radar plot is within the gate and they move at {:.0} m/s or more over 20 s",
        p.gate_m, p.gate_alt_ft, p.stale_ns / NS, p.bracket_ns / NS, p.step_ns / NS, p.min_speed_mps
    );
    let _ = writeln!(
        s,
        "ADS-B aircraft {}; seen by a radar plot at some scoring time {}; scoring points {} of which radar-visible {}, tracked {}",
        r.aircraft, r.aircraft_visible, r.grid_points, r.visible_points, r.tracked_points
    );
    s += "position error of the primary track:\n";
    s += &row_of_pct("all", &r.error_m);
    for (n, v) in &r.error_by_radar {
        s += &row_of_pct(&format!("radar {n}"), v);
    }
    let _ = writeln!(
        s,
        "  not attributable to one radar's plot: {}",
        r.error_unattributed
    );
    let _ = writeln!(
        s,
        "continuity: never tracked {}, time to first track median {:.0} s p95 {:.0} s, gaps over {} s: {} (aircraft with a gap {}, lost for good {}), gap length median {} p95 {}",
        r.never_tracked, r.first_track_s.p50, r.first_track_s.p95, p.gap_ns / NS, r.gaps_over,
        r.aircraft_with_gap, r.lost_for_good, whole(r.gap_s.p50, "s"), whole(r.gap_s.p95, "s")
    );
    let _ = writeln!(
        s,
        "duplicates: sum over aircraft of the most tracks at once beyond one {}, aircraft with any {}, scoring points with any {}",
        r.duplicate_sum, r.aircraft_with_duplicates, r.duplicate_points
    );
    let _ = writeln!(
        s,
        "identity swaps (between two strong runs of at least two steps, each half backed by the track's newest plot): {} with a gap of {} s or less, {} longer; loose (any change between runs, any gap) {}",
        r.swaps_near,
        p.swap_near_ns / NS,
        r.swaps_far,
        r.swaps_loose
    );
    let _ = writeln!(
        s,
        "swap check: {} claims whose row is timed at no plot of the capture (not backed; a run that moves plot stamps makes the swap counts above meaningless)",
        r.swap_claims_no_plot
    );
    let _ = writeln!(
        s,
        "tracks {}: alive 3+ scoring times {}, claiming an ADS-B aircraft {}, radar-only traffic (near a STARS track point at half their times or more) {}, on a Mode 3/A code inside the cover with no ADS-B aircraft or STARS track point near {}, false (inside the cover, no code, nothing near) {}, mostly outside the ADS-B cover (radius {:.0} m, 99th percentile of the ADS-B reports from the ADS-B site) and so not judged {}",
        r.tracks_total, r.tracks_alive_3, r.tracks_claiming, r.tracks_radar_only, r.tracks_unreferenced_coded, r.false_tracks, r.cover_radius_m, r.tracks_outside_cover
    );
    let _ = writeln!(
        s,
        "radar-only aircraft in the STARS tracks (no ADS-B within {:.0} m, {}+ points): {}, of which tracked at half their points or more {} ({} of {} points)",
        p.ref_radius_m, p.min_ref_points, r.ref_aircraft, r.ref_aircraft_tracked, r.ref_points_tracked, r.ref_points
    );
    let _ = writeln!(
        s,
        "2AC? (radars split) raised on {} tracks, {} rows: one ADS-B aircraft {}, radar-only {}, no match {}; code conflict raised on {} tracks ({} one ADS-B aircraft)",
        r.split_keys, r.split_rows, r.split_keys_one_ads, r.split_keys_radar_only,
        r.split_keys_false, r.code_keys, r.code_keys_one_ads
    );
    for (name, ex) in [
        ("swap", &r.swap_examples),
        ("false track", &r.false_examples),
        ("duplicate", &r.dup_examples),
        ("gap", &r.gap_examples),
        ("2AC?", &r.split_examples),
    ] {
        for e in ex {
            let _ = writeln!(s, "  example {name}: {}", e.text);
        }
    }
    s += &r.esassp;
    s.push('\n');
    s += &r20_text(r);
    for n in &r.note {
        let _ = writeln!(s, "note: {n}");
    }
    s
}

/// Rows that are not ticks, for a count in a report.
pub fn update_rows(out: &TrackOutput) -> usize {
    out.flags.iter().filter(|f| *f & O_TICK == 0).count()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;

    // REQ: OA-PPB-011
    #[test]
    fn a_jump_is_over_500_mps_and_1500_m_within_12_s() {
        // 0.01 degree of latitude is 1,111.95 m.
        let p = |t_s: i64, dlat: f64| (t_s * NS, dlat, 0.0);
        let j = |v: &[(i64, f64, f64)]| jumps(v, WANDER_MIN_M);
        assert_eq!(j(&[p(0, 0.0), p(1, 0.02)]), 1, "2,224 m in 1 s");
        assert_eq!(j(&[p(0, 0.0), p(2, 0.02)]), 1, "1,112 m/s over 2,224 m");
        // Fast but short: 1,112 m in 2 s is 556 m/s over 1,112 m, which is registration noise.
        assert_eq!(j(&[p(0, 0.0), p(2, 0.01)]), 0, "1,112 m");
        // The distance edge: 0.0135 degree is 1,501 m, 0.0134 is 1,490 m, both at over 500 m/s.
        assert_eq!(j(&[p(0, 0.0), p(1, 0.0135)]), 1, "1,501 m");
        assert_eq!(j(&[p(0, 0.0), p(1, 0.0134)]), 0, "1,490 m");
        // Far but slow: 2,224 m in 5 s is 445 m/s.
        assert_eq!(j(&[p(0, 0.0), p(5, 0.02)]), 0, "445 m/s");
        assert_eq!(j(&[p(0, 0.0), p(4, 0.02)]), 1, "556 m/s");
        assert_eq!(j(&[p(0, 0.0), p(12, 0.1)]), 1, "12 s apart");
        assert_eq!(j(&[p(0, 0.0), p(13, 0.2)]), 0, "13 s apart");
        assert_eq!(j(&[p(1, 0.0), p(1, 0.5)]), 0, "same time");
        assert_eq!(j(&[p(0, 0.0), p(1, 0.02), p(2, 0.0), p(3, 0.02)]), 3);
        // Without the distance floor the short one counts.
        assert_eq!(jumps(&[p(0, 0.0), p(2, 0.01)], 0.0), 1);
        assert_eq!(WANDER_JUMPS, 5);
    }

    fn pos(alt: i32, code: u16) -> Pos {
        Pos {
            lat: 0.0,
            lon: 0.0,
            alt,
            code,
        }
    }

    // REQ: OA-PPB-008
    #[test]
    fn the_join_needs_position_and_never_joins_on_a_code_alone() {
        let p = DEFAULT_SCORE;
        // Equal codes and equal altitudes: compatible; the distance gate is applied by the caller.
        assert!(compatible(&p, &pos(10_000, 0o1234), &pos(10_000, 0o1234)));
        // Different codes, both present: not.
        assert!(!compatible(&p, &pos(10_000, 0o1234), &pos(10_000, 0o1235)));
        // A codeless track claims no coded aircraft; a codeless aircraft takes any track.
        assert!(!compatible(
            &p,
            &pos(10_000, NONE_CODE),
            &pos(10_000, 0o1235)
        ));
        assert!(compatible(
            &p,
            &pos(10_000, NONE_CODE),
            &pos(10_000, NONE_CODE)
        ));
        assert!(compatible(
            &p,
            &pos(10_000, 0o1234),
            &pos(10_000, NONE_CODE)
        ));
        // Altitude gate: 1000 ft is in, 1001 ft is out, on both sides; absent altitude is in.
        assert!(compatible(
            &p,
            &pos(10_000, NONE_CODE),
            &pos(11_000, NONE_CODE)
        ));
        assert!(compatible(
            &p,
            &pos(11_000, NONE_CODE),
            &pos(10_000, NONE_CODE)
        ));
        assert!(!compatible(
            &p,
            &pos(10_000, NONE_CODE),
            &pos(11_001, NONE_CODE)
        ));
        assert!(!compatible(
            &p,
            &pos(11_001, NONE_CODE),
            &pos(10_000, NONE_CODE)
        ));
        assert!(compatible(
            &p,
            &pos(NONE_ALT, NONE_CODE),
            &pos(30_000, NONE_CODE)
        ));
        assert!(compatible(
            &p,
            &pos(30_000, NONE_CODE),
            &pos(NONE_ALT, NONE_CODE)
        ));
        // The join also needs the position: the gate is 2778 m, so a point 2800 m away does not
        // claim whatever its code, and one 2700 m away does (checked with the same distance).
        let d = dist_m((0.0, 0.0), (0.0, 2800.0 / (EARTH_R_M.to_radians())));
        assert!((d - 2800.0).abs() < 0.01);
        assert!(d > p.gate_m);
        let d = dist_m((0.0, 0.0), (2700.0 / EARTH_R_M.to_radians(), 0.0));
        assert!((d - 2700.0).abs() < 0.01);
        assert!(d <= p.gate_m);
    }

    // REQ: OA-PPB-008
    #[test]
    fn truth_is_interpolated_between_reports_and_not_across_a_long_gap() {
        let pt = |t_s: i64, lat: f64, alt: i32, code: u16| TruthPt {
            t: t_s * NS,
            lat,
            lon: 0.0,
            alt,
            code,
        };
        let tr = Truth {
            icao: 1,
            pts: vec![
                pt(0, 10.0, 10_000, NONE_CODE),
                pt(8, 10.8, 10_800, 0o1000),
                pt(30, 12.0, 11_000, 0o1000),
            ],
        };
        let b = 10 * NS;
        let q = truth_at(&tr, 4 * NS, b).unwrap();
        assert!((q.lat - 10.4).abs() < 1e-12);
        assert_eq!(q.alt, 10_400);
        // The code comes from the earlier report, else the later one.
        assert_eq!(q.code, 0o1000);
        // Exactly on a report.
        assert_eq!(truth_at(&tr, 8 * NS, b).unwrap().lat, 10.8);
        // Bracket of 22 s is over the limit: nothing between 8 s and 30 s.
        assert!(truth_at(&tr, 20 * NS, b).is_none());
        // A bracket of exactly the limit is kept; one nanosecond over is not.
        assert!(truth_at(&tr, 4 * NS, 8 * NS).is_some());
        assert!(truth_at(&tr, 4 * NS, 8 * NS - 1).is_none());
        // Before the first report and after the last there is nothing: no extrapolation.
        assert!(truth_at(&tr, -1, b).is_none());
        assert!(truth_at(&tr, 30 * NS + 1, b).is_none());
        assert_eq!(truth_at(&tr, 30 * NS, b).unwrap().lat, 12.0);
    }

    // REQ: OA-PPB-008
    #[test]
    fn percentiles_are_nearest_rank() {
        let p = pct((1..=100).map(f64::from).collect());
        assert_eq!((p.n, p.p50, p.p95, p.p99), (100, 50.0, 95.0, 99.0));
        let p = pct(vec![3.0, 1.0, 2.0]);
        assert_eq!((p.p50, p.p95, p.p99), (2.0, 3.0, 3.0));
        assert_eq!(pct(Vec::new()).n, 0);
        assert!(pct(Vec::new()).p50.is_nan());
    }

    // REQ: OA-PPB-008
    #[test]
    fn times_are_written_as_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(
            format_utc(1_712_951_460_000_000_000),
            "2024-04-12 19:51:00Z"
        );
        assert_eq!(
            format_utc(1_709_164_800_000_000_000 - 1),
            "2024-02-28 23:59:59Z"
        );
        assert_eq!(
            format_utc(1_709_164_800_000_000_000),
            "2024-02-29 00:00:00Z"
        );
    }
}

#[cfg(test)]
mod speed_tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;

    // REQ: OA-PPB-008
    #[test]
    fn an_aircraft_slower_than_the_floor_over_20_s_is_on_the_ground() {
        // One degree of latitude per 111,195 m on the sphere used here; 200 m in 20 s is 10 m/s.
        let per_m = 1.0 / EARTH_R_M.to_radians();
        let mk = |v: f64| Truth {
            icao: 1,
            pts: (0..60)
                .map(|s| TruthPt {
                    t: i64::from(s) * NS,
                    lat: v * f64::from(s) * per_m,
                    lon: 0.0,
                    alt: NONE_ALT,
                    code: NONE_CODE,
                })
                .collect(),
        };
        let b = 10 * NS;
        let v = speed_mps(&mk(10.0), 30 * NS, b).unwrap();
        assert!((v - 10.0).abs() < 1e-6, "{v}");
        let v = speed_mps(&mk(25.0), 30 * NS, b).unwrap();
        assert!((v - 25.0).abs() < 1e-6, "{v}");
        // Near an end of the track only one side is known: the other half is used.
        let v = speed_mps(&mk(25.0), 55 * NS, b).unwrap();
        assert!((v - 25.0).abs() < 1e-6, "{v}");
        let v = speed_mps(&mk(25.0), 3 * NS, b).unwrap();
        assert!((v - 25.0).abs() < 1e-6, "{v}");
        // Outside the track nothing is known.
        assert!(speed_mps(&mk(25.0), 200 * NS, b).is_none());
    }
}

#[cfg(test)]
mod continuity_tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;

    fn sample(t_s: i64, visible: bool, tracked: bool) -> Sample {
        Sample {
            t: t_s * NS,
            visible,
            seen: visible,
            primary: tracked.then_some((1, 0.0, None)),
            dups: 0,
        }
    }

    fn run(v: &[Sample]) -> (usize, usize, Vec<f64>, bool) {
        let tr = Truth {
            icao: 7,
            pts: Vec::new(),
        };
        let mut rep = ScoreReport::default();
        let mut gaps = Vec::new();
        let any = continuity(&tr, v, &DEFAULT_SCORE, &mut rep, &mut gaps);
        (rep.gaps_over, rep.lost_for_good, gaps, any)
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_gap_is_more_than_36_s_between_tracked_times_of_one_stretch() {
        // Tracked at 0 s and 36 s: 36 s is not over the limit. 42 s is.
        let at = |gap: i64| {
            let mut v = vec![sample(0, true, true)];
            let mut t = 6;
            while t < gap {
                v.push(sample(t, true, false));
                t += 6;
            }
            v.push(sample(gap, true, true));
            run(&v)
        };
        assert_eq!(at(36), (0, 0, vec![], false));
        assert_eq!(at(42), (1, 0, vec![42.0], true));
        assert_eq!(at(24).0, 0);
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_time_out_of_sight_or_a_hole_in_the_reports_ends_the_stretch() {
        // Tracked, then out of sight for two minutes, then tracked: not a gap.
        let mut v = vec![sample(0, true, true), sample(6, true, true)];
        for t in (12..=120).step_by(6) {
            v.push(sample(t, false, false));
        }
        v.push(sample(126, true, true));
        assert_eq!(run(&v), (0, 0, vec![], false));
        // A hole of more than two steps between samples does the same.
        let v = vec![sample(0, true, true), sample(18, true, true)];
        assert_eq!(run(&v).0, 0);
        let v = vec![sample(0, true, true), sample(200, true, true)];
        assert_eq!(run(&v), (0, 0, vec![], false));
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_stretch_that_ends_untracked_for_over_36_s_is_lost() {
        let mut v = vec![sample(0, true, true)];
        for t in (6..=42).step_by(6) {
            v.push(sample(t, true, false));
        }
        assert_eq!(run(&v), (0, 1, vec![], false));
        // Seen untracked for exactly 36 s after its last track: not lost.
        let mut v = vec![sample(0, true, true)];
        for t in (6..=36).step_by(6) {
            v.push(sample(t, true, false));
        }
        assert_eq!(run(&v).1, 0);
        // Never tracked: nothing to lose.
        assert_eq!(run(&[sample(0, true, false), sample(6, true, false)]).1, 0);
    }
}

#[cfg(test)]
mod print_tests {
    use super::*;

    // REQ: OA-PPB-008
    #[test]
    fn nothing_to_measure_prints_none_not_nan() {
        assert_eq!(whole(f64::NAN, "s"), "none");
        assert_eq!(whole(f64::INFINITY, "s"), "none");
        assert_eq!(whole(59.6, "s"), "60 s");
        assert_eq!(whole(0.0, "m"), "0 m");
        let empty = row_of_pct("radar X", &pct(Vec::new()));
        assert_eq!(empty, "  radar X: n 0, median none, p95 none, p99 none\n");
        let one = row_of_pct("all", &pct(vec![88.4]));
        assert_eq!(one, "  all: n 1, median 88 m, p95 88 m, p99 88 m\n");
    }
}

#[cfg(test)]
mod swap_tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]
    use super::*;

    /// `n` steps of aircraft `ic` from step `from`, every one backed or none.
    fn steps(ic: u32, from: i64, n: i64, backed: bool) -> Vec<(i64, u32, bool)> {
        (0..n).map(|i| ((from + i) * 6 * NS, ic, backed)).collect()
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_plot_backs_a_claim_up_to_13_s_old_and_1_5_nm_away() {
        let p = DEFAULT_SCORE;
        assert!(plot_is_recent(13 * NS, &p));
        assert!(!plot_is_recent(13 * NS + 1, &p));
        assert!(plot_is_recent(0, &p));
        assert!(plot_is_near(2_778.0, &p));
        assert!(!plot_is_near(2_778.1, &p));
        assert!(plot_is_near(0.0, &p));
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_swap_is_between_two_strong_runs_and_is_stamped_end_to_start() {
        let p = DEFAULT_SCORE;
        let mut s = steps(1, 0, 3, true);
        s.extend(steps(2, 4, 2, true));
        // Run one ends at step 2 (12 s), run two starts at step 4 (24 s): 12 s apart.
        let (loose, strong) = swap_runs(&s, &p);
        assert_eq!(strong, vec![(1, 12 * NS, 2, 24 * NS)]);
        assert_eq!(loose, 1);
        // Back to back: 6 s apart.
        let mut s = steps(1, 0, 2, true);
        s.extend(steps(2, 2, 2, true));
        assert_eq!(swap_runs(&s, &p).1, vec![(1, 6 * NS, 2, 12 * NS)]);
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_run_needs_two_consecutive_steps() {
        let p = DEFAULT_SCORE;
        // One step then a hole of a step: not a run of two consecutive steps.
        let mut s = vec![(0, 1, true), (12 * NS, 1, true)];
        s.extend(steps(2, 4, 2, true));
        assert_eq!(swap_runs(&s, &p).1, vec![]);
        // Loose ignores the hole in time: the two entries of aircraft 1 are a run for it.
        assert_eq!(swap_runs(&s, &p).0, 1);
        // A run of one entry is no run for either count.
        let mut s = steps(1, 0, 1, true);
        s.extend(steps(2, 1, 2, true));
        assert_eq!(swap_runs(&s, &p), (0, vec![]));
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_run_needs_half_its_steps_backed_by_the_newest_plot() {
        let p = DEFAULT_SCORE;
        let half = |first: bool, second: bool| {
            let mut s = vec![(0, 1, first), (6 * NS, 1, second)];
            s.extend(steps(2, 3, 2, true));
            swap_runs(&s, &p).1.len()
        };
        assert_eq!(half(true, false), 1, "one of two is half");
        assert_eq!(half(false, true), 1);
        assert_eq!(half(false, false), 0, "none of two is below half");
        // One backed of three is below half; two of three is above.
        let third = |b: [bool; 3]| {
            let mut s: Vec<_> = (0..3).map(|i| (i * 6 * NS, 1, b[i as usize])).collect();
            s.extend(steps(2, 4, 2, true));
            swap_runs(&s, &p).1.len()
        };
        assert_eq!(third([true, false, false]), 0);
        assert_eq!(third([true, true, false]), 1);
    }

    // REQ: OA-PPB-008
    #[test]
    fn a_weak_run_between_strong_ones_breaks_both_changes() {
        let p = DEFAULT_SCORE;
        // 1 strong, 3 weak, 2 strong: 1 to 3 and 3 to 2 each have a weak side, so none is strong.
        let mut s = steps(1, 0, 2, true);
        s.extend(steps(3, 2, 2, false));
        s.extend(steps(2, 4, 2, true));
        assert_eq!(swap_runs(&s, &p), (2, vec![]));
    }

    // REQ: OA-PPB-008
    #[test]
    fn runs_of_one_aircraft_split_by_a_single_entry_of_another_are_one_run() {
        let p = DEFAULT_SCORE;
        // 1 1 | 3 | 1 1 | 2 2: the lone 3 is no run, the 1s are one run of four steps in two
        // consecutive pairs, and 2 follows it.
        let mut s = steps(1, 0, 2, true);
        s.extend(steps(3, 2, 1, false));
        s.extend(steps(1, 3, 2, true));
        s.extend(steps(2, 5, 2, true));
        let (loose, strong) = swap_runs(&s, &p);
        assert_eq!(loose, 1);
        assert_eq!(strong, vec![(1, 24 * NS, 2, 30 * NS)]);
    }

    // REQ: OA-PPB-008
    #[test]
    fn the_same_aircraft_after_a_weak_one_is_no_swap_and_a_run_of_one_entry_is_none() {
        let p = DEFAULT_SCORE;
        let mut s = steps(1, 0, 2, true);
        s.extend(steps(3, 2, 2, false));
        s.extend(steps(1, 4, 2, true));
        assert_eq!(swap_runs(&s, &p).1, vec![]);
    }
}
