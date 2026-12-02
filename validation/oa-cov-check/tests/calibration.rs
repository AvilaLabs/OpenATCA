//! Calibration of the uncertainty the tracker states for each track (row w2-53, first step).
//!
//! Measurement only. Synthetic worlds (exact analytic paths from `oa_track::synth_truth`, radar
//! plots and ADS-B reports generated with the declared sensor errors) go through the fusion
//! layer and the tracker's public API. For every output row of a track the error against the
//! truth at the row's own time is normalised by the covariance the row states, and the table of
//! results is printed. Nothing here asserts a calibration figure: the test fails only on
//! structural errors (no data, a broken covariance, a non-finite value, rows lost).
//!
//! # What is measured (defined before any result was read; RULESET G6)
//!
//! * Position: `d2 = e' P^-1 e`, `e` the horizontal east-north error (truth minus track) and `P`
//!   the row's `pos_cov_m2`; expected mean 2 (two degrees of freedom). Also the share of errors
//!   inside `r95_m_of(P)`, the 95% radius the tracker publishes (expected 95%).
//! * Velocity: the same with `vel_cov_m2s2`, against the truth velocity at the row time.
//! * Altitude and vertical rate: `e^2 / var` with `alt_var_ft2` and `vrate_var_fps2`; expected
//!   mean 1. Rows without altitude (`O_HAS_ALT` clear) are counted, not measured.
//! * The share inside the 95% chi-square bound is printed for every metric.
//! * Interval: the mean is a ratio estimate over tracks. The unit of independence is the track
//!   (one aircraft's rows are correlated), so for T tracks with `n_t` rows and sum `s_t`,
//!   `m = sum s_t / sum n_t`, `var(m) = T/(T-1) * sum (s_t - m n_t)^2 / (sum n_t)^2`, and the 95%
//!   interval is `m` plus or minus `t(T-1) * sqrt(var)` (Student t, 2.0 beyond 30 degrees of
//!   freedom). One track gives no interval. A track is one `(seed, scenario, key)`.
//! * Rows are split into update rows (not `O_TICK`) and tick rows (`O_TICK`, the 1 Hz output).
//! * Splits overlap (a row is in `all`, in a motion cell, a phase cell, ...). Every cell of every
//!   split is printed, with its number of rows and tracks, including empty ones.
//! * Look-ahead: for every live confirmed track every 30 s from 60 s, `tracker_predict` to 30, 60
//!   and 120 s ahead against truth at that time (its covariance is the one the tracker states for
//!   that time), and the straight-line prediction conflict alert makes (`oa-ca` predicts in a
//!   straight line from a row's position and velocity; the only uncertainty it uses is that
//!   row's current 95% radius, not grown with the look-ahead), reconstructed from the track's
//!   row at the sample time.
//!
//! # Truth association
//!
//! An ADS-B-keyed track is the aircraft whose address is its key. A radar-keyed track takes the
//! scoring label of the newest plot logged for its key at or before the row's time
//! (`fusion_assign_log`); a mis-association therefore shows as a large error rather than being
//! dropped. A row whose label is not an aircraft of the world (a false plot) is refused and
//! counted.
//!
//! # Honest limits
//!
//! The sensor errors are generated exactly as declared to the tracker (Gaussian, no bias, no
//! clutter), so a miscalibration found here is the tracker's own, and a calibration found here
//! does not cover a mis-declared sensor. Registration is the fusion default. Paths are
//! constant-rate turns and climbs only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_geo::aeqd::{frame_new, unproject, Frame};
use oa_sensorsim::geom::offset_deg;
use oa_sensorsim::prng::Rng;
use oa_track::fusion::{
    fusion_adsb, fusion_advance, fusion_assign_log, fusion_config, fusion_new, fusion_plots,
    fusion_stats, fusion_tracker, fusion_tracker_config, Fusion,
};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, RadarSite, FT_M, NONE_CODE};
use oa_track::synth_truth::{duration_s, state_at, Seg, Traj};
use oa_track::{
    output_new, r95_m_of, tracker_live, tracker_predict, Measurement, OutRow, TrackOutput,
    DEFAULT_CONFIG, MAX_AIRCRAFT_ADDRESS, M_HAS_VEL, NO_ADDR, NO_IDENT, O_COAST, O_HAS_ALT, O_TICK,
};
use std::collections::BTreeMap;

const NS: i64 = 1_000_000_000;
const PERIOD_NS: i64 = 12 * NS;
/// Seconds of simulated time per world.
const RUN_S: i64 = 720;
/// Seconds of path per aircraft (longer than the run so look-ahead truth exists).
const TRAJ_S: f64 = 900.0;
const N_AC: usize = 8;
const ADDR0: u32 = 0x40_0000;
const SEEDS: [u64; 5] = [11, 22, 33, 44, 55];
/// Window after a manoeuvre starts or ends that counts as "just after", seconds (one scan).
const WIN_S: f64 = 12.0;
const SIGMA_RANGE_M: f64 = 70.0;
const SIGMA_AZ_DEG: f64 = 0.08;
const MIN_RANGE_M: f64 = 10_000.0;
const MAX_RANGE_M: f64 = 350_000.0;
const PD: f64 = 0.95;
const ADSB_POS_SIGMA_M: f64 = 30.0;
const ADSB_VEL_SIGMA_MPS: f64 = 2.0;
const ADSB_VRATE_SIGMA_FPM: f64 = 100.0;
/// ADS-B velocity lags the position by this long (`oa_track_core::params::VEL_LAG_S`).
const ADSB_VEL_LAG_S: f64 = 1.0;
const CLOSE_M: f64 = 40_000.0;
const LONG_M: f64 = 150_000.0;
const CHI2_95: [f64; 3] = [0.0, 3.841_458_821, 5.991_464_547];
const WGS84_A: f64 = 6_378_137.0;
const WGS84_E2: f64 = 0.006_694_379_990_14;

const CELLS: &[&str] = &[
    "all",
    "straight_level",
    "turning",
    "climb_descend",
    "after_manoeuvre_start",
    "after_manoeuvre_end",
    "other_phase",
    "coasting",
    "not_coasting",
    "radar_only",
    "adsb_only",
    "both",
    "no_radar",
    "one_radar",
    "several_radars",
    "close_lt40km",
    "mid_40_150km",
    "long_ge150km",
    "range_na",
];
const METRICS: [&str; 4] = ["pos", "vel", "alt", "vrate"];
const METRIC_DOF: [usize; 4] = [2, 2, 1, 1];
const KINDS: [&str; 2] = ["update", "tick"];
const HORIZONS: [i64; 3] = [30, 60, 120];
const VARIANTS: [&str; 2] = ["tracker_predict", "ca_straight"];
const PATHS: [&str; 2] = ["straight", "turning"];
const SRCS: [&str; 3] = ["all", "radar_only", "adsb_fed"];

fn ix(name: &str) -> usize {
    CELLS.iter().position(|c| *c == name).unwrap()
}

// ---------------------------------------------------------------- geometry and truth

/// East and north metres from point 0 to point 1 (WGS-84 radii at the mean latitude).
fn enu_m(lat0: f64, lon0: f64, lat1: f64, lon1: f64) -> (f64, f64) {
    let lat_mid = 0.5 * (lat0 + lat1);
    let (s, c) = lat_mid.to_radians().sin_cos();
    let w2 = 1.0 - WGS84_E2 * s * s;
    let m = WGS84_A * (1.0 - WGS84_E2) / (w2 * w2.sqrt());
    let n = WGS84_A / w2.sqrt();
    (
        (lon1 - lon0).to_radians() * n * c,
        (lat1 - lat0).to_radians() * m,
    )
}

/// The truth at one instant. Plain data.
struct Tr {
    lat: f64,
    lon: f64,
    x: f64,
    y: f64,
    alt_ft: f64,
    vr_fpm: f64,
    ve: f64,
    vn: f64,
    turn: bool,
    climb: bool,
    start_win: bool,
    end_win: bool,
}

fn is_man(s: &Seg) -> bool {
    s.turn_dps != 0.0 || s.vrate_fpm != 0.0
}

/// (turning, climbing or descending, just after a manoeuvre starts, just after one ends) at `dt`.
fn seg_flags(tj: &Traj, dt: f64) -> (bool, bool, bool, bool) {
    let mut start = 0.0;
    let mut prev: Option<&Seg> = None;
    let n = tj.segs.len();
    for (k, s) in tj.segs.iter().enumerate() {
        let end = start + s.dur_s;
        if dt < end || k + 1 == n {
            let differs =
                prev.is_some_and(|p| p.turn_dps != s.turn_dps || p.vrate_fpm != s.vrate_fpm);
            let near = dt - start < WIN_S;
            let sw = is_man(s) && differs && near;
            let ew = prev.is_some_and(is_man) && differs && near;
            return (s.turn_dps != 0.0, s.vrate_fpm != 0.0, sw, ew);
        }
        prev = Some(s);
        start = end;
    }
    (false, false, false, false)
}

fn truth_at(frame: &Frame, tj: &Traj, t_s: f64) -> Option<Tr> {
    let dt = t_s - tj.t0_s;
    let dur = duration_s(tj);
    if !(0.0..=dur).contains(&dt) {
        return None;
    }
    let s = state_at(tj, dt);
    let (lat, lon) = unproject(frame, s.e, s.n)?;
    let (lo, hi) = ((dt - 0.5).max(0.0), (dt + 0.5).min(dur));
    let (a, b) = (state_at(tj, lo), state_at(tj, hi));
    let (la, loa) = unproject(frame, a.e, a.n)?;
    let (lb, lob) = unproject(frame, b.e, b.n)?;
    let (de, dn) = enu_m(la, loa, lb, lob);
    let w = hi - lo;
    let (turn, climb, start_win, end_win) = seg_flags(tj, dt);
    Some(Tr {
        lat,
        lon,
        x: s.e,
        y: s.n,
        alt_ft: s.alt_ft,
        vr_fpm: s.vrate_fpm,
        ve: de / w,
        vn: dn / w,
        turn,
        climb,
        start_win,
        end_win,
    })
}

/// Whether any turning segment overlaps `[a_s, b_s]` (seconds from the path's start).
fn turning_between(tj: &Traj, a_s: f64, b_s: f64) -> bool {
    let mut s = 0.0;
    for seg in &tj.segs {
        let e = s + seg.dur_s;
        if seg.turn_dps != 0.0 && s < b_s && e > a_s {
            return true;
        }
        s = e;
    }
    false
}

// ---------------------------------------------------------------- the worlds

/// One world design. Plain data.
struct Scn {
    name: &'static str,
    id: u64,
    radars: usize,
    adsb: bool,
}

const SCNS: [Scn; 5] = [
    Scn {
        name: "radar1",
        id: 1,
        radars: 1,
        adsb: false,
    },
    Scn {
        name: "radar3",
        id: 2,
        radars: 3,
        adsb: false,
    },
    Scn {
        name: "adsb",
        id: 3,
        radars: 0,
        adsb: true,
    },
    Scn {
        name: "both1",
        id: 4,
        radars: 1,
        adsb: true,
    },
    Scn {
        name: "both3",
        id: 5,
        radars: 3,
        adsb: true,
    },
];

/// Site positions in the plane. An ADS-B-only world still configures one site (it sends no plot).
fn site_xy(radars: usize) -> Vec<(f64, f64)> {
    if radars >= 3 {
        vec![
            (-60_000.0, -35_000.0),
            (60_000.0, -35_000.0),
            (0.0, 70_000.0),
        ]
    } else {
        vec![(0.0, 0.0)]
    }
}

fn make_sites(frame: &Frame, xy: &[(f64, f64)]) -> Vec<RadarSite> {
    xy.iter()
        .enumerate()
        .map(|(i, &(x, y))| {
            let (lat, lon) = unproject(frame, x, y).unwrap();
            RadarSite {
                lat_deg: lat,
                lon_deg: lon,
                height_m: 300.0,
                sigma_range_m: SIGMA_RANGE_M,
                sigma_az_deg: SIGMA_AZ_DEG,
                range_quantum_m: 0.0,
                alt_quantum_ft: 100,
                period_ns: PERIOD_NS,
                epoch_ns: (i as i64 * 4_000_000_003) % PERIOD_NS,
                sensor: (i + 1) as u16,
            }
        })
        .collect()
}

fn sg(dur_s: f64, turn_dps: f64, vrate_fpm: f64) -> Seg {
    Seg {
        dur_s,
        turn_dps,
        vrate_fpm,
    }
}

fn sgn(rng: &mut Rng) -> f64 {
    if rng.chance(0.5) {
        1.0
    } else {
        -1.0
    }
}

/// One aircraft: straight, turn, straight, climb or descent, straight, a coordinated turn and
/// climb, straight, a second turn, straight, a second climb or descent, then straight.
fn one_traj(rng: &mut Rng, i: usize) -> Traj {
    let rho = 20_000.0 + 240_000.0 * rng.unit();
    let brg = 360.0 * rng.unit();
    let (sb, cb) = brg.to_radians().sin_cos();
    let heading = (brg + 180.0 + 140.0 * (rng.unit() - 0.5)).rem_euclid(360.0);
    let speed = 130.0 + 120.0 * rng.unit();
    let alt = 10_000.0 + 1_500.0 * i as f64 + 500.0 * rng.unit();
    let mut segs = vec![sg(90.0 + 60.0 * rng.unit(), 0.0, 0.0)];
    let turn = sgn(rng) * (1.5 + 1.5 * rng.unit());
    segs.push(sg(30.0 + 30.0 * rng.unit(), turn, 0.0));
    segs.push(sg(60.0 + 40.0 * rng.unit(), 0.0, 0.0));
    let vr = sgn(rng) * (1_500.0 + 1_000.0 * rng.unit());
    segs.push(sg(60.0 + 30.0 * rng.unit(), 0.0, vr));
    segs.push(sg(60.0 + 40.0 * rng.unit(), 0.0, 0.0));
    segs.push(sg(40.0, sgn(rng) * 2.0, sgn(rng) * 1_500.0));
    segs.push(sg(60.0 + 40.0 * rng.unit(), 0.0, 0.0));
    let turn2 = sgn(rng) * (1.5 + 1.5 * rng.unit());
    segs.push(sg(30.0 + 30.0 * rng.unit(), turn2, 0.0));
    segs.push(sg(60.0 + 40.0 * rng.unit(), 0.0, 0.0));
    let vr2 = sgn(rng) * (1_500.0 + 1_000.0 * rng.unit());
    segs.push(sg(60.0 + 30.0 * rng.unit(), 0.0, vr2));
    let used: f64 = segs.iter().map(|s| s.dur_s).sum();
    segs.push(sg((TRAJ_S - used).max(30.0), 0.0, 0.0));
    Traj {
        addr: ADDR0 + i as u32,
        t0_s: 0.0,
        x0: rho * sb,
        y0: rho * cb,
        heading_deg: heading,
        speed_mps: speed,
        alt_ft: alt,
        segs,
    }
}

fn make_trajs(seed: u64, scn: &Scn) -> Vec<Traj> {
    let mut rng = Rng::from_stream(seed, scn.id, 0);
    (0..N_AC).map(|i| one_traj(&mut rng, i)).collect()
}

/// Per aircraft, a window (seconds) in which every source loses it, for every second aircraft.
fn dropouts(seed: u64, scn: &Scn) -> Vec<Option<(f64, f64)>> {
    let mut rng = Rng::from_stream(seed, scn.id, 3);
    (0..N_AC)
        .map(|i| {
            let a = 150.0 + 350.0 * rng.unit();
            let len = 30.0 + 40.0 * rng.unit();
            (i % 2 == 1).then_some((a, a + len))
        })
        .collect()
}

fn dropped(d: Option<(f64, f64)>, t_s: f64) -> bool {
    d.is_some_and(|(a, b)| t_s >= a && t_s < b)
}

fn site_plots(
    frame: &Frame,
    site: &RadarSite,
    trajs: &[Traj],
    drops: &[Option<(f64, f64)>],
    rng: &mut Rng,
) -> Vec<RadarPlot> {
    let g = radar_geom(site);
    let mut v = Vec::new();
    for (fi, tj) in trajs.iter().enumerate() {
        for k in 0..=(RUN_S * NS / PERIOD_NS) {
            let base = site.epoch_ns + k * PERIOD_NS;
            let Some(t0) = truth_at(frame, tj, base as f64 / 1e9) else {
                continue;
            };
            let (_, az0) = polar_of(&g, t0.lat, t0.lon, t0.alt_ft * FT_M);
            let t_ns = base + (az0 / 360.0 * PERIOD_NS as f64) as i64;
            if t_ns <= 0 || t_ns >= RUN_S * NS {
                continue;
            }
            let t_s = t_ns as f64 / 1e9;
            let Some(tr) = truth_at(frame, tj, t_s) else {
                continue;
            };
            let (rho, az) = polar_of(&g, tr.lat, tr.lon, tr.alt_ft * FT_M);
            if !(MIN_RANGE_M..=MAX_RANGE_M).contains(&rho)
                || dropped(drops.get(fi).copied().flatten(), t_s)
                || !rng.chance(PD)
            {
                continue;
            }
            v.push(RadarPlot {
                time_ns: t_ns,
                range_m: rho + SIGMA_RANGE_M * rng.normal(),
                az_deg: (az + SIGMA_AZ_DEG * rng.normal()).rem_euclid(360.0),
                alt_ft: ((tr.alt_ft / 100.0).round() * 100.0) as i32,
                addr: NO_ADDR,
                label: tj.addr,
                mode_a: NONE_CODE,
            });
        }
    }
    v.sort_by_key(|p| p.time_ns);
    v
}

fn adsb_msgs(
    frame: &Frame,
    trajs: &[Traj],
    drops: &[Option<(f64, f64)>],
    seed: u64,
    scn: &Scn,
) -> Vec<Measurement> {
    let mut rng = Rng::from_stream(seed, scn.id, 200);
    let mut v = Vec::new();
    for (fi, tj) in trajs.iter().enumerate() {
        let phase = rng.unit();
        for k in 1..RUN_S {
            let t_s = k as f64 + phase;
            if dropped(drops.get(fi).copied().flatten(), t_s) {
                continue;
            }
            let (Some(tr), Some(tv)) = (
                truth_at(frame, tj, t_s),
                truth_at(frame, tj, t_s - ADSB_VEL_LAG_S),
            ) else {
                continue;
            };
            let (n1, n2) = (rng.normal(), rng.normal());
            let Some((lat, lon)) =
                offset_deg(tr.lat, tr.lon, ADSB_POS_SIGMA_M * n1, ADSB_POS_SIGMA_M * n2)
            else {
                continue;
            };
            let (v1, v2, v3) = (rng.normal(), rng.normal(), rng.normal());
            let vp = ADSB_POS_SIGMA_M * ADSB_POS_SIGMA_M;
            let vv = ADSB_VEL_SIGMA_MPS * ADSB_VEL_SIGMA_MPS;
            v.push(Measurement {
                toa_ns: (t_s * 1e9) as i64,
                pos_cov_m2: [vp as f32, 0.0, vp as f32],
                vel_cov_m2s2: [vv as f32, 0.0, vv as f32],
                vel_east_mps: (tv.ve + ADSB_VEL_SIGMA_MPS * v1) as f32,
                vel_north_mps: (tv.vn + ADSB_VEL_SIGMA_MPS * v2) as f32,
                lat_e7: (lat * 1e7).round() as i32,
                lon_e7: (lon * 1e7).round() as i32,
                alt_ft: ((tr.alt_ft / 25.0).round() * 25.0) as i32,
                vrate_fpm: (tr.vr_fpm + ADSB_VRATE_SIGMA_FPM * v3).round() as i32,
                addr: tj.addr,
                alt_quant_ft: 25,
                sensor: 100,
                ident: NO_IDENT,
                flags: M_HAS_VEL,
                category: 0,
                vel_lag_s: ADSB_VEL_LAG_S as f32,
            });
        }
    }
    v.sort_by_key(|m| m.toa_ns);
    v
}

// ---------------------------------------------------------------- running the tracker

/// One look-ahead sample: the tracker's prediction `h_s` ahead and the track's row at the
/// sample time.
struct Pred {
    key: u32,
    now_ns: i64,
    h_s: i64,
    at: OutRow,
    now: OutRow,
}

/// A finished run. Plain data.
struct Run {
    out: TrackOutput,
    log: BTreeMap<u32, Vec<(i64, u32)>>,
    preds: Vec<Pred>,
    /// Plots refused by validation, plots late, queue overflow, output rows lost.
    lost: [u64; 4],
}

fn sample_preds(f: &Fusion, now_ns: i64, preds: &mut Vec<Pred>) {
    let t = fusion_tracker(f);
    for (key, _) in tracker_live(t) {
        let Some((now, true, _)) = tracker_predict(t, key, now_ns) else {
            continue;
        };
        for h in HORIZONS {
            if let Some((at, _, _)) = tracker_predict(t, key, now_ns + h * NS) {
                preds.push(Pred {
                    key,
                    now_ns,
                    h_s: h,
                    at,
                    now,
                });
            }
        }
    }
}

fn run_world(
    scn: &Scn,
    seed: u64,
    frame: &Frame,
    sites: &[RadarSite],
    trajs: &[Traj],
) -> Result<Run, String> {
    let drops = dropouts(seed, scn);
    let plots: Vec<Vec<RadarPlot>> = sites
        .iter()
        .enumerate()
        .map(|(si, s)| {
            if scn.radars == 0 {
                return Vec::new();
            }
            let mut rng = Rng::from_stream(seed, scn.id, 100 + si as u64);
            site_plots(frame, s, trajs, &drops, &mut rng)
        })
        .collect();
    let adsb = if scn.adsb {
        adsb_msgs(frame, trajs, &drops, seed, scn)
    } else {
        Vec::new()
    };
    let tc = fusion_tracker_config(&DEFAULT_CONFIG, sites);
    let mut cfg = fusion_config(tc);
    cfg.log_assign = true;
    let mut f = fusion_new(&cfg, sites).map_err(|e| format!("{e}"))?;
    let mut out = output_new(1 << 18);
    let mut next_p = vec![0usize; plots.len()];
    let mut next_a = 0usize;
    let mut preds = Vec::new();
    for sec in 1..=RUN_S {
        let until = sec * NS;
        for (si, list) in plots.iter().enumerate() {
            let from = next_p[si];
            let mut to = from;
            while to < list.len() && list[to].time_ns < until {
                to += 1;
            }
            if to > from {
                fusion_plots(&mut f, si, &list[from..to]);
            }
            next_p[si] = to;
        }
        while next_a < adsb.len() && adsb[next_a].toa_ns < until {
            fusion_adsb(&mut f, &adsb[next_a]);
            next_a += 1;
        }
        fusion_advance(&mut f, until, &mut out);
        if sec >= 60 && sec % 30 == 0 {
            sample_preds(&f, until, &mut preds);
        }
    }
    let log = fusion_assign_log(&f);
    let mut map: BTreeMap<u32, Vec<(i64, u32)>> = BTreeMap::new();
    for i in 0..log.key.len() {
        map.entry(log.key[i])
            .or_default()
            .push((log.t_ns[i], log.label[i]));
    }
    for v in map.values_mut() {
        v.sort_unstable();
    }
    let st = fusion_stats(&f);
    let lost = [st.plots_refused, st.late, st.pending_overflow, out.overflow];
    Ok(Run {
        out,
        log: map,
        preds,
        lost,
    })
}

// ---------------------------------------------------------------- statistics

/// Student t 97.5% quantile for `df` degrees of freedom (2.0 beyond 30).
fn t_crit(df: usize) -> f64 {
    const T: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
        2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
        2.052, 2.048, 2.045, 2.042,
    ];
    if df == 0 {
        f64::NAN
    } else {
        T.get(df - 1).copied().unwrap_or(2.0)
    }
}

/// Accumulates normalised errors by block (track).
#[derive(Default)]
struct Acc {
    /// Track id -> (rows, sum of d2).
    blocks: BTreeMap<u64, (u64, f64)>,
    inside: u64,
    aux_n: u64,
    aux_in: u64,
}

impl Acc {
    fn add(&mut self, tid: u64, d2: f64, dof: usize, aux: Option<bool>) {
        let b = self.blocks.entry(tid).or_default();
        b.0 += 1;
        b.1 += d2;
        if d2 <= CHI2_95[dof] {
            self.inside += 1;
        }
        if let Some(x) = aux {
            self.aux_n += 1;
            self.aux_in += u64::from(x);
        }
    }
}

/// The summary of an [`Acc`]. Plain data.
struct Summ {
    n: u64,
    tracks: usize,
    mean: f64,
    ci: Option<(f64, f64)>,
    inside: f64,
    aux: Option<f64>,
}

fn summarize(a: &Acc) -> Summ {
    let n: u64 = a.blocks.values().map(|b| b.0).sum();
    let s: f64 = a.blocks.values().map(|b| b.1).sum();
    let tracks = a.blocks.len();
    let mean = if n > 0 { s / n as f64 } else { f64::NAN };
    let ci = (tracks >= 2).then(|| {
        let resid: f64 = a
            .blocks
            .values()
            .map(|b| {
                let r = b.1 - mean * b.0 as f64;
                r * r
            })
            .sum();
        let t = tracks as f64;
        let var = t / (t - 1.0) * resid / (n as f64 * n as f64);
        let h = t_crit(tracks - 1) * var.sqrt();
        (mean - h, mean + h)
    });
    Summ {
        n,
        tracks,
        mean,
        ci,
        inside: if n > 0 {
            100.0 * a.inside as f64 / n as f64
        } else {
            f64::NAN
        },
        aux: (a.aux_n > 0).then(|| 100.0 * a.aux_in as f64 / a.aux_n as f64),
    }
}

fn line(label: &str, dof: usize, a: &Acc) -> String {
    let s = summarize(a);
    if s.n == 0 {
        return format!("{label} rows=0 tracks=0 mean=n/a");
    }
    let ci = s.ci.map_or("n/a (one track)".to_string(), |(lo, hi)| {
        format!("[{lo:.3},{hi:.3}]")
    });
    let aux = s.aux.map_or(String::new(), |x| format!(" in_r95={x:.2}%"));
    format!(
        "{label} rows={} tracks={} mean={:.3} exp={dof} ratio={:.3} ci95={ci} in_chi2_95={:.2}%{aux}",
        s.n,
        s.tracks,
        s.mean,
        s.mean / dof as f64,
        s.inside
    )
}

/// `d2` of a 2-D error under covariance `[ee, en, nn]`: `Err("bad_cov")` for a broken one (not
/// finite, a negative variance, a clearly negative determinant), `Err("singular_cov")` for one
/// that cannot be inverted.
fn nees2(e: f64, n: f64, c: [f32; 3]) -> Result<f64, &'static str> {
    let (ee, en, nn) = (f64::from(c[0]), f64::from(c[1]), f64::from(c[2]));
    if !(ee.is_finite() && en.is_finite() && nn.is_finite() && e.is_finite() && n.is_finite()) {
        return Err("bad_cov");
    }
    let det = ee * nn - en * en;
    if ee < 0.0 || nn < 0.0 || det < -1e-5 * ee * nn {
        return Err("bad_cov");
    }
    if det <= 0.0 {
        return Err("singular_cov");
    }
    Ok((nn * e * e - 2.0 * en * e * n + ee * n * n) / det)
}

fn nees1(e: f64, var: f32) -> Result<f64, &'static str> {
    let v = f64::from(var);
    if !(v.is_finite() && e.is_finite()) || v < 0.0 {
        return Err("bad_cov");
    }
    if v == 0.0 {
        return Err("singular_cov");
    }
    Ok(e * e / v)
}

// ---------------------------------------------------------------- evaluating rows

/// What the evaluation needs of one world. Plain data.
struct World<'a> {
    scn: &'a Scn,
    seed: u64,
    frame: &'a Frame,
    xy: &'a [(f64, f64)],
    trajs: &'a [Traj],
}

/// Everything accumulated over all worlds. Plain data.
#[derive(Default)]
struct Store {
    cells: BTreeMap<(usize, usize, usize), Acc>,
    seeds: BTreeMap<(u64, usize, usize), Acc>,
    look: BTreeMap<(usize, usize, usize, usize), Acc>,
    refused: BTreeMap<&'static str, u64>,
    offered: u64,
    used: u64,
    preds_offered: u64,
    preds_used: u64,
}

impl Store {
    fn refuse(&mut self, why: &'static str) {
        *self.refused.entry(why).or_default() += 1;
    }
}

/// One normalised error to record. Plain data.
#[derive(Clone, Copy)]
struct Obs {
    kind: usize,
    metric: usize,
    seed: u64,
    tid: u64,
    d2: f64,
    aux: Option<bool>,
}

fn record(st: &mut Store, cells: &[usize], o: &Obs) {
    let dof = METRIC_DOF[o.metric];
    for &c in cells {
        st.cells
            .entry((o.kind, c, o.metric))
            .or_default()
            .add(o.tid, o.d2, dof, o.aux);
    }
    st.seeds
        .entry((o.seed, o.kind, o.metric))
        .or_default()
        .add(o.tid, o.d2, dof, o.aux);
}

fn label_of(key: u32, t_ns: i64, log: &BTreeMap<u32, Vec<(i64, u32)>>) -> Option<u32> {
    if key <= MAX_AIRCRAFT_ADDRESS {
        return Some(key);
    }
    let v = log.get(&key)?;
    let pos = v.partition_point(|&(t, _)| t <= t_ns);
    let e = if pos == 0 { v.first() } else { v.get(pos - 1) };
    e.map(|&(_, l)| l)
}

fn ac_index(label: u32) -> Option<usize> {
    let i = usize::try_from(label.checked_sub(ADDR0)?).ok()?;
    (i < N_AC).then_some(i)
}

fn ctx_cells(w: &World, key: u32, flags: u16, tr: &Tr) -> Vec<usize> {
    let mut v = vec![ix("all")];
    if !tr.turn && !tr.climb {
        v.push(ix("straight_level"));
    }
    if tr.turn {
        v.push(ix("turning"));
    }
    if tr.climb {
        v.push(ix("climb_descend"));
    }
    if tr.start_win {
        v.push(ix("after_manoeuvre_start"));
    }
    if tr.end_win {
        v.push(ix("after_manoeuvre_end"));
    }
    if !tr.start_win && !tr.end_win {
        v.push(ix("other_phase"));
    }
    v.push(ix(if flags & O_COAST != 0 {
        "coasting"
    } else {
        "not_coasting"
    }));
    v.push(ix(if key > MAX_AIRCRAFT_ADDRESS {
        "radar_only"
    } else if w.scn.radars == 0 {
        "adsb_only"
    } else {
        "both"
    }));
    v.push(ix(match w.scn.radars {
        0 => "no_radar",
        1 => "one_radar",
        _ => "several_radars",
    }));
    v.push(ix(range_cell(w, tr)));
    v
}

fn range_cell(w: &World, tr: &Tr) -> &'static str {
    if w.scn.radars == 0 {
        return "range_na";
    }
    let d =
        w.xy.iter()
            .take(w.scn.radars)
            .map(|&(x, y)| (tr.x - x).hypot(tr.y - y))
            .fold(f64::INFINITY, f64::min);
    if d < CLOSE_M {
        "close_lt40km"
    } else if d >= LONG_M {
        "long_ge150km"
    } else {
        "mid_40_150km"
    }
}

fn tid_of(w: &World, key: u32) -> u64 {
    (w.seed << 40) | (w.scn.id << 32) | u64::from(key)
}

/// Records one metric's result, counting a refusal. `bad_cov` and `singular_cov` are separate
/// counts; only the first is a structural failure.
fn put(st: &mut Store, cells: &[usize], o: Obs, r: Result<f64, &'static str>) {
    match r {
        Ok(d2) => record(st, cells, &Obs { d2, ..o }),
        Err(why) => st.refuse(why),
    }
}

fn eval_rows(w: &World, run: &Run, st: &mut Store) {
    let o = &run.out;
    for (i, &t_ns) in o.t_ns.iter().enumerate() {
        st.offered += 1;
        let key = o.addr[i];
        let flags = o.flags[i];
        let Some(label) = label_of(key, t_ns, &run.log) else {
            st.refuse("no_label_logged");
            continue;
        };
        let Some(tj) = ac_index(label).and_then(|k| w.trajs.get(k)) else {
            st.refuse("label_not_an_aircraft");
            continue;
        };
        let Some(tr) = truth_at(w.frame, tj, t_ns as f64 / 1e9) else {
            st.refuse("outside_truth");
            continue;
        };
        let finite = [o.vel_east_mps[i], o.vel_north_mps[i]]
            .iter()
            .all(|v| v.is_finite())
            && o.lat_e7[i] != i32::MIN;
        if !finite {
            st.refuse("nonfinite_value");
            continue;
        }
        st.used += 1;
        let cells = ctx_cells(w, key, flags, &tr);
        let base = Obs {
            kind: usize::from(flags & O_TICK != 0),
            metric: 0,
            seed: w.seed,
            tid: tid_of(w, key),
            d2: 0.0,
            aux: None,
        };
        let (lat, lon) = (f64::from(o.lat_e7[i]) / 1e7, f64::from(o.lon_e7[i]) / 1e7);
        let (pe, pn) = enu_m(lat, lon, tr.lat, tr.lon);
        let within = pe.hypot(pn) <= r95_m_of(&o.pos_cov_m2[i]);
        put(
            st,
            &cells,
            Obs {
                aux: Some(within),
                ..base
            },
            nees2(pe, pn, o.pos_cov_m2[i]),
        );
        eval_other(st, &cells, base, o, i, &tr);
    }
}

/// Velocity, altitude and vertical rate of row `i` against the truth `tr`.
fn eval_other(st: &mut Store, cells: &[usize], base: Obs, o: &TrackOutput, i: usize, tr: &Tr) {
    let (ve, vn) = (
        tr.ve - f64::from(o.vel_east_mps[i]),
        tr.vn - f64::from(o.vel_north_mps[i]),
    );
    let vel = Obs { metric: 1, ..base };
    put(st, cells, vel, nees2(ve, vn, o.vel_cov_m2s2[i]));
    if o.flags[i] & O_HAS_ALT == 0 {
        st.refuse("no_altitude_stated");
        st.refuse("no_vertical_rate_stated");
        return;
    }
    let ea = tr.alt_ft - f64::from(o.alt_ft[i]);
    put(
        st,
        cells,
        Obs { metric: 2, ..base },
        nees1(ea, o.alt_var_ft2[i]),
    );
    let er = (tr.vr_fpm - f64::from(o.vrate_fpm[i])) / 60.0;
    put(
        st,
        cells,
        Obs { metric: 3, ..base },
        nees1(er, o.vrate_var_fps2[i]),
    );
}

fn eval_preds(w: &World, run: &Run, st: &mut Store) {
    for p in &run.preds {
        st.preds_offered += 1;
        let Some(tj) = label_of(p.key, p.now_ns, &run.log)
            .and_then(ac_index)
            .and_then(|k| w.trajs.get(k))
        else {
            st.refuse("pred_no_aircraft");
            continue;
        };
        let (now_s, at_s) = (p.now_ns as f64 / 1e9, (p.now_ns / NS + p.h_s) as f64);
        let Some(tr) = truth_at(w.frame, tj, at_s) else {
            st.refuse("pred_truth_ends_before_horizon");
            continue;
        };
        let path = usize::from(turning_between(tj, now_s - tj.t0_s, at_s - tj.t0_s));
        let h = HORIZONS.iter().position(|&x| x == p.h_s).unwrap_or(0);
        let src = if p.key > MAX_AIRCRAFT_ADDRESS { 1 } else { 2 };
        st.preds_used += 1;
        // The tracker's own prediction and its stated covariance for that time.
        let (la, lo) = (f64::from(p.at.lat_e7) / 1e7, f64::from(p.at.lon_e7) / 1e7);
        let (e, n) = enu_m(la, lo, tr.lat, tr.lon);
        let r95 = r95_m_of(&p.at.pos_cov_m2);
        let tp = nees2(e, n, p.at.pos_cov_m2).map(|d| (d, e.hypot(n) <= r95));
        // Conflict alert's prediction: the row at the sample time, straight line, current r95.
        let (lb, ob) = (f64::from(p.now.lat_e7) / 1e7, f64::from(p.now.lon_e7) / 1e7);
        let (e2, n2) = enu_m(lb, ob, tr.lat, tr.lon);
        let hh = p.h_s as f64;
        let (e2, n2) = (
            e2 - f64::from(p.now.vel_east_mps) * hh,
            n2 - f64::from(p.now.vel_north_mps) * hh,
        );
        let r95n = r95_m_of(&p.now.pos_cov_m2);
        let ca = nees2(e2, n2, p.now.pos_cov_m2).map(|d| (d, e2.hypot(n2) <= r95n));
        let tid = tid_of(w, p.key);
        for (variant, r) in [tp, ca].into_iter().enumerate() {
            match r {
                Ok((d2, inside)) => {
                    for s in [0, src] {
                        st.look.entry((variant, h, path, s)).or_default().add(
                            tid,
                            d2,
                            2,
                            Some(inside),
                        );
                    }
                }
                Err(why) => st.refuse(why),
            }
        }
    }
}

// ---------------------------------------------------------------- the report

fn report(st: &Store, worlds: usize) -> String {
    let mut s = String::new();
    s += &format!(
        "oa-cov-check calibration: {worlds} worlds ({} scenarios x {} seeds), {N_AC} aircraft, {RUN_S} s each\n",
        SCNS.len(),
        SEEDS.len()
    );
    s += &format!(
        "rows offered={} evaluated={}; look-ahead samples offered={} evaluated={}\n",
        st.offered, st.used, st.preds_offered, st.preds_used
    );
    s += "refusals (counted, not measured):\n";
    for (why, n) in &st.refused {
        s += &format!("  {why}={n}\n");
    }
    s += "per-seed, all update rows:\n";
    for seed in SEEDS {
        for (m, name) in METRICS.iter().enumerate() {
            let empty = Acc::default();
            let a = st.seeds.get(&(seed, 0, m)).unwrap_or(&empty);
            s += &line(&format!("  seed={seed} {name:<6}"), METRIC_DOF[m], a);
            s += "\n";
        }
    }
    for (k, kind) in KINDS.iter().enumerate() {
        for (m, name) in METRICS.iter().enumerate() {
            s += &format!(
                "== {kind} rows, {name} (expected mean {}) ==\n",
                METRIC_DOF[m]
            );
            for (c, cell) in CELLS.iter().enumerate() {
                let empty = Acc::default();
                let a = st.cells.get(&(k, c, m)).unwrap_or(&empty);
                s += &line(&format!("  {cell:<22}"), METRIC_DOF[m], a);
                s += "\n";
            }
        }
    }
    s += "== look-ahead position (expected mean 2; in_r95 expected 95%) ==\n";
    for (v, variant) in VARIANTS.iter().enumerate() {
        for (h, hz) in HORIZONS.iter().enumerate() {
            for (p, path) in PATHS.iter().enumerate() {
                for (c, src) in SRCS.iter().enumerate() {
                    let empty = Acc::default();
                    let a = st.look.get(&(v, h, p, c)).unwrap_or(&empty);
                    s += &line(&format!("  {variant} +{hz}s {path:<8} {src:<10}"), 2, a);
                    s += "\n";
                }
            }
        }
    }
    s
}

fn run_all() -> (Store, usize) {
    let mut st = Store::default();
    let mut worlds = 0;
    let mut lost = [0u64; 4];
    for scn in &SCNS {
        for seed in SEEDS {
            let frame = frame_new(39.0, -98.0);
            let xy = site_xy(scn.radars);
            let sites = make_sites(&frame, &xy);
            let trajs = make_trajs(seed, scn);
            let run = run_world(scn, seed, &frame, &sites, &trajs).unwrap();
            for (a, b) in lost.iter_mut().zip(run.lost) {
                *a += b;
            }
            let w = World {
                scn,
                seed,
                frame: &frame,
                xy: &xy,
                trajs: &trajs,
            };
            let before = st.used;
            eval_rows(&w, &run, &mut st);
            eval_preds(&w, &run, &mut st);
            println!(
                "world {} seed {seed}: rows={} evaluated={} look_ahead_samples={}",
                scn.name,
                run.out.t_ns.len(),
                st.used - before,
                run.preds.len()
            );
            assert!(
                st.used > before,
                "no evaluated rows in {} seed {seed}",
                scn.name
            );
            worlds += 1;
        }
    }
    println!(
        "run losses: plots_refused={} plots_late={} queue_overflow={} output_rows_lost={}",
        lost[0], lost[1], lost[2], lost[3]
    );
    assert_eq!(lost[3], 0, "output rows were lost");
    assert_eq!(lost[2], 0, "the input queue overflowed");
    assert_eq!(lost[0], 0, "plots were refused by validation");
    (st, worlds)
}

#[test]
fn calibration_table() {
    let (st, worlds) = run_all();
    println!("{}", report(&st, worlds));
    // Structural checks only; no calibration figure is asserted (the bar is set after the numbers).
    assert!(st.used > 0 && st.preds_used > 0, "no data");
    assert_eq!(
        st.refused.get("bad_cov").copied().unwrap_or(0),
        0,
        "a stated covariance is broken (not finite, negative variance or determinant)"
    );
    assert_eq!(
        st.refused.get("nonfinite_value").copied().unwrap_or(0),
        0,
        "a row value is not finite"
    );
    let rows: u64 = st
        .cells
        .iter()
        .filter(|((k, c, m), _)| *k == 0 && *c == ix("all") && *m == 0)
        .map(|(_, a)| summarize(a).n)
        .sum();
    assert!(rows > 0, "no update rows evaluated");
}

/// The machinery on errors of known covariance: the mean of d2 is about 2 and the block interval
/// covers it. This checks the harness, not the product.
#[test]
fn machinery_control() {
    let mut rng = Rng::from_stream(7, 7, 7);
    let mut acc = Acc::default();
    let c = [400.0_f32, 120.0, 250.0];
    // Cholesky factor of the covariance.
    let l11 = 20.0_f64;
    let l21 = 6.0_f64;
    let l22 = (250.0_f64 - 36.0).sqrt();
    for tid in 0..40u64 {
        for _ in 0..50 {
            let (a, b) = (rng.normal(), rng.normal());
            let (e, n) = (l11 * a, l21 * a + l22 * b);
            let d2 = nees2(e, n, c).unwrap();
            acc.add(tid, d2, 2, None);
        }
    }
    let s = summarize(&acc);
    assert_eq!(s.n, 2000);
    assert_eq!(s.tracks, 40);
    assert!((s.mean - 2.0).abs() < 0.25, "control mean {}", s.mean);
    let (lo, hi) = s.ci.unwrap();
    assert!(
        lo > 1.5 && hi < 2.5 && hi > lo,
        "control interval [{lo},{hi}]"
    );
    assert!(s.inside > 90.0 && s.inside < 99.0);
}
