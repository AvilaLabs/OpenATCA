//! Calibration of the uncertainty the tracker states for each track (row w2-53, first step).
//!
//! Measurement only. Synthetic worlds (exact analytic paths from `oa_track_score::synth_truth`, radar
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
use oa_track::fusion_params::{REG_PRIOR_SIGMA_AZ_DEG, REG_PRIOR_SIGMA_RANGE_M};
use oa_track::radar::{polar_of, radar_geom, RadarPlot, RadarSite, FT_M, NONE_CODE};
use oa_track::{
    output_new, r95_m_of, tracker_live, tracker_predict, Measurement, OutRow, TrackOutput,
    DEFAULT_CONFIG, MAX_AIRCRAFT_ADDRESS, M_HAS_VEL, NO_ADDR, NO_IDENT, O_COAST, O_HAS_ALT, O_TICK,
};
use oa_track_score::synth_truth::{duration_s, state_at, Seg, Traj};
use std::collections::BTreeMap;

#[path = "calibration/alert.rs"]
mod alert;
#[path = "calibration/alert_geoms.rs"]
mod alert_geoms;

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
const TURN_CLASSES: [&str; 5] = [
    "no_turn_in_window",
    "turn_starts_in_window",
    "turning_under_20s",
    "established_continues",
    "established_ends_inside",
];
const NM_M: f64 = 1852.0;

/// How altitude is reported. `Base` is the first measurement: 25 ft for ADS-B, 100 ft for radar,
/// no other noise. `NoQuant` reports 1 ft steps with 5 ft Gaussian noise (the tracker's declared
/// base term). `Q25` quantises both sources at 25 ft. Plain data.
#[derive(Clone, Copy, PartialEq)]
enum AltMode {
    Base,
    NoQuant,
    Q25,
}

impl AltMode {
    fn adsb_quant(self) -> u16 {
        match self {
            AltMode::Base | AltMode::Q25 => 25,
            AltMode::NoQuant => 1,
        }
    }
    fn radar_quant(self) -> u16 {
        match self {
            AltMode::Base => 100,
            AltMode::Q25 => 25,
            AltMode::NoQuant => 1,
        }
    }
    fn noise_ft(self) -> f64 {
        if self == AltMode::NoQuant {
            5.0
        } else {
            0.0
        }
    }
}

/// One run of every world: how altitude is reported, whether radar registration is on, which
/// worlds and seeds, and whether the radars carry a bias drawn from the tracker's prior.
struct Variant {
    name: &'static str,
    alt: AltMode,
    registration: bool,
    /// Metrics (indexes into METRICS) printed for this variant; the base prints everything.
    metrics: &'static [usize],
    scns: &'static [Scn],
    seeds: &'static [u64],
    bias: bool,
    /// Print the tick error by time since the last update.
    tickage: bool,
}

const VARIANTS_RUN: [Variant; 6] = [
    Variant {
        name: "base",
        alt: AltMode::Base,
        registration: true,
        metrics: &[0, 1, 2, 3],
        scns: &SCNS,
        seeds: &SEEDS,
        bias: false,
        tickage: true,
    },
    Variant {
        name: "alt_no_quantisation",
        alt: AltMode::NoQuant,
        registration: true,
        metrics: &[2],
        scns: &SCNS,
        seeds: &SEEDS,
        bias: false,
        tickage: false,
    },
    Variant {
        name: "alt_25ft_both",
        alt: AltMode::Q25,
        registration: true,
        metrics: &[2],
        scns: &SCNS,
        seeds: &SEEDS,
        bias: false,
        tickage: false,
    },
    Variant {
        name: "registration_off",
        alt: AltMode::Base,
        registration: false,
        metrics: &[0],
        scns: &SCNS,
        seeds: &SEEDS,
        bias: false,
        tickage: true,
    },
    Variant {
        name: "biased_registration_on",
        alt: AltMode::Base,
        registration: true,
        metrics: &[0],
        scns: &BIAS_SCNS,
        seeds: &SEEDS10,
        bias: true,
        tickage: false,
    },
    Variant {
        name: "biased_registration_off",
        alt: AltMode::Base,
        registration: false,
        metrics: &[0],
        scns: &BIAS_SCNS,
        seeds: &SEEDS10,
        bias: true,
        tickage: false,
    },
];

/// An altitude report: truth plus noise, rounded to `q` feet.
fn alt_report(alt_ft: f64, q: u16, noise_ft: f64, rng: &mut Rng) -> i32 {
    let noisy = if noise_ft > 0.0 {
        alt_ft + noise_ft * rng.normal()
    } else {
        alt_ft
    };
    let q = f64::from(q);
    ((noisy / q).round() * q) as i32
}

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
    /// Only every second aircraft (the even ones) reports ADS-B.
    mixed: bool,
    /// Every odd aircraft flies the even one's script, 12 km to the side and 2,000 ft above.
    paired: bool,
}

impl Scn {
    fn has_adsb(&self, i: usize) -> bool {
        self.adsb && (!self.mixed || i % 2 == 0)
    }
}

const SCNS: [Scn; 5] = [
    Scn {
        name: "radar1",
        id: 1,
        radars: 1,
        adsb: false,
        mixed: false,
        paired: false,
    },
    Scn {
        name: "radar3",
        id: 2,
        radars: 3,
        adsb: false,
        mixed: false,
        paired: false,
    },
    Scn {
        name: "adsb",
        id: 3,
        radars: 0,
        adsb: true,
        mixed: false,
        paired: false,
    },
    Scn {
        name: "both1",
        id: 4,
        radars: 1,
        adsb: true,
        mixed: false,
        paired: false,
    },
    Scn {
        name: "both3",
        id: 5,
        radars: 3,
        adsb: true,
        mixed: false,
        paired: false,
    },
];

/// Worlds with a bias drawn per radar from the tracker's registration prior.
const BIAS_SCNS: [Scn; 6] = [
    Scn {
        name: "bias_radar1",
        id: 11,
        radars: 1,
        adsb: false,
        mixed: false,
        paired: false,
    },
    Scn {
        name: "bias_radar3",
        id: 12,
        radars: 3,
        adsb: false,
        mixed: false,
        paired: false,
    },
    Scn {
        name: "mixed1",
        id: 13,
        radars: 1,
        adsb: true,
        mixed: true,
        paired: false,
    },
    Scn {
        name: "mixed3",
        id: 14,
        radars: 3,
        adsb: true,
        mixed: true,
        paired: false,
    },
    Scn {
        name: "pair_radar1",
        id: 15,
        radars: 1,
        adsb: false,
        mixed: false,
        paired: true,
    },
    Scn {
        name: "pair_radar3",
        id: 16,
        radars: 3,
        adsb: false,
        mixed: false,
        paired: true,
    },
];
const SEEDS10: [u64; 10] = [101, 102, 103, 104, 105, 106, 107, 108, 109, 110];
/// Lateral offset of the second aircraft of a pair, metres.
const PAIR_OFFSET_M: f64 = 12_000.0;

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

fn make_sites(frame: &Frame, xy: &[(f64, f64)], alt: AltMode) -> Vec<RadarSite> {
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
                alt_quantum_ft: alt.radar_quant(),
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
    let mut v: Vec<Traj> = (0..N_AC).map(|i| one_traj(&mut rng, i)).collect();
    if scn.paired {
        for i in (1..N_AC).step_by(2) {
            let mut t = v[i - 1].clone();
            let (sh, ch) = t.heading_deg.to_radians().sin_cos();
            t.addr = ADDR0 + i as u32;
            t.x0 += PAIR_OFFSET_M * ch;
            t.y0 -= PAIR_OFFSET_M * sh;
            t.alt_ft += 2_000.0;
            t.speed_mps *= 1.03;
            v[i] = t;
        }
    }
    v
}

/// Per radar, a (range m, azimuth deg) bias drawn from the registration prior times `scale`, or
/// zeros; the first radar's is `first` when that is given.
fn make_biases(
    seed: u64,
    scn: &Scn,
    n: usize,
    on: bool,
    scale: f64,
    first: Option<(f64, f64)>,
) -> Vec<(f64, f64)> {
    let mut rng = Rng::from_stream(seed, scn.id, 7);
    (0..n)
        .map(|i| {
            let (a, b) = (rng.normal(), rng.normal());
            if let (0, Some(f)) = (i, first) {
                f
            } else if on {
                (
                    scale * REG_PRIOR_SIGMA_RANGE_M * a,
                    scale * REG_PRIOR_SIGMA_AZ_DEG * b,
                )
            } else {
                (0.0, 0.0)
            }
        })
        .collect()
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
    alt: AltMode,
    bias: (f64, f64),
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
                range_m: rho + bias.0 + SIGMA_RANGE_M * rng.normal(),
                az_deg: (az + bias.1 + SIGMA_AZ_DEG * rng.normal()).rem_euclid(360.0),
                alt_ft: alt_report(tr.alt_ft, alt.radar_quant(), alt.noise_ft(), rng),
                addr: NO_ADDR,
                label: tj.addr,
                mode_a: NONE_CODE,
                primary_only: false,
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
    alt: AltMode,
) -> Vec<Measurement> {
    let mut rng = Rng::from_stream(seed, scn.id, 200);
    let mut v = Vec::new();
    for (fi, tj) in trajs.iter().enumerate() {
        if !scn.has_adsb(fi) {
            continue;
        }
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
                alt_ft: alt_report(tr.alt_ft, alt.adsb_quant(), alt.noise_ft(), &mut rng),
                vrate_fpm: (tr.vr_fpm + ADSB_VRATE_SIGMA_FPM * v3).round() as i32,
                addr: tj.addr,
                alt_quant_ft: alt.adsb_quant(),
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
    /// Sampled on the 30 s grid of the first measurement (the others are extra, every 10 s).
    on30: bool,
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
                    on30: (now_ns / NS) % 30 == 0,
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
    var: &Variant,
) -> Result<Run, String> {
    let drops = dropouts(seed, scn);
    let biases = make_biases(seed, scn, sites.len(), var.bias, 1.0, None);
    let plots: Vec<Vec<RadarPlot>> = sites
        .iter()
        .enumerate()
        .map(|(si, s)| {
            if scn.radars == 0 {
                return Vec::new();
            }
            let mut rng = Rng::from_stream(seed, scn.id, 100 + si as u64);
            site_plots(frame, s, trajs, &drops, &mut rng, var.alt, biases[si])
        })
        .collect();
    let adsb = if scn.adsb {
        adsb_msgs(frame, trajs, &drops, seed, scn, var.alt)
    } else {
        Vec::new()
    };
    let tc = fusion_tracker_config(&DEFAULT_CONFIG, sites);
    let mut cfg = fusion_config(tc);
    cfg.log_assign = true;
    cfg.registration = var.registration;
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
        if sec >= 60 && sec % 10 == 0 {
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
    sum_sd: f64,
    sum_e2: f64,
}

impl Acc {
    /// `se` is the stated spread and the squared error, both per axis.
    fn add(&mut self, tid: u64, d2: f64, dof: usize, aux: Option<bool>, se: (f64, f64)) {
        let b = self.blocks.entry(tid).or_default();
        b.0 += 1;
        b.1 += d2;
        if d2 <= CHI2_95[dof] {
            self.inside += 1;
        }
        self.sum_sd += se.0;
        self.sum_e2 += se.1;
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
        "{label} rows={} tracks={} mean={:.3} exp={dof} ratio={:.3} ci95={ci} in_chi2_95={:.2}%{aux} sd={:.3} rms_err={:.3}",
        s.n,
        s.tracks,
        s.mean,
        s.mean / dof as f64,
        s.inside,
        a.sum_sd / s.n as f64,
        (a.sum_e2 / s.n as f64).sqrt()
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

/// Samples of (stated r95 m, error m, track id) by (variant, source, range class, settled).
type R95Samples = BTreeMap<(usize, usize, usize, usize, usize), Vec<(f64, f64, u64)>>;

/// What a row is, for the bias and tick-age tables. Plain data.
#[derive(Clone, Copy)]
struct XCtx {
    scn: u64,
    group: usize,
    tbin: usize,
    src: usize,
    age_bin: Option<usize>,
    motion: [bool; 3],
}

/// One pair of aircraft at one sample: stated sum of r95, error of the relative position, and
/// each aircraft's own error. Plain data.
#[derive(Clone, Copy)]
struct PairSample {
    sum_r95: f64,
    rel: f64,
    own: (f64, f64),
    tid: u64,
}

fn tbin_of(t_ns: i64) -> usize {
    let s = t_ns as f64 / 1e9;
    if s < 60.0 {
        0
    } else if s < 300.0 {
        1
    } else {
        2
    }
}

fn age_bin(a: f64) -> usize {
    if a < 4.0 {
        0
    } else if a < 8.0 {
        1
    } else if a < 12.0 {
        2
    } else {
        3
    }
}

/// Everything accumulated over all worlds. Plain data.
#[derive(Default)]
struct Store {
    cells: BTreeMap<(usize, usize, usize), Acc>,
    seeds: BTreeMap<(u64, usize, usize), Acc>,
    look: BTreeMap<(usize, usize, usize, usize), Acc>,
    lookc: BTreeMap<(usize, usize, usize, usize), Acc>,
    r95: R95Samples,
    vage: BTreeMap<(usize, usize), VAge>,
    /// Position by (scenario id, aircraft group, time bin, kind).
    xpos: BTreeMap<(u64, usize, usize, usize), Acc>,
    /// Position by (scenario id, seed, aircraft group, kind).
    xseed: BTreeMap<(u64, u64, usize, usize), Acc>,
    /// Tick rows by (source, time since last update bin, motion, metric).
    tickage: BTreeMap<(usize, usize, usize, usize), Acc>,
    /// Conflict-alert-style relative error of pairs by (horizon, settled).
    pairs: BTreeMap<(usize, usize), Vec<PairSample>>,
    xctx: Option<XCtx>,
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

    fn record_x(&mut self, o: &Obs) {
        let Some(x) = self.xctx else { return };
        let se = (o.sd, o.e2);
        let dof = METRIC_DOF[o.metric];
        if o.metric == 0 {
            let a = self
                .xpos
                .entry((x.scn, x.group, x.tbin, o.kind))
                .or_default();
            a.add(o.tid, o.d2, dof, o.aux, se);
            let a = self
                .xseed
                .entry((x.scn, o.seed, x.group, o.kind))
                .or_default();
            a.add(o.tid, o.d2, dof, o.aux, se);
        }
        if o.metric <= 1 && o.kind == 1 {
            if let Some(b) = x.age_bin {
                for m in 0..4 {
                    if m == 3 || x.motion[m] {
                        let a = self.tickage.entry((x.src, b, m, o.metric)).or_default();
                        a.add(o.tid, o.d2, dof, o.aux, se);
                    }
                }
            }
        }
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
    sd: f64,
    e2: f64,
}

fn record(st: &mut Store, cells: &[usize], o: &Obs) {
    let dof = METRIC_DOF[o.metric];
    for &c in cells {
        st.cells.entry((o.kind, c, o.metric)).or_default().add(
            o.tid,
            o.d2,
            dof,
            o.aux,
            (o.sd, o.e2),
        );
    }
    st.seeds.entry((o.seed, o.kind, o.metric)).or_default().add(
        o.tid,
        o.d2,
        dof,
        o.aux,
        (o.sd, o.e2),
    );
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
        Ok(d2) => {
            record(st, cells, &Obs { d2, ..o });
            st.record_x(&Obs { d2, ..o });
        }
        Err(why) => st.refuse(why),
    }
}

fn eval_rows(w: &World, run: &Run, st: &mut Store) {
    let o = &run.out;
    let mut last: BTreeMap<u32, i64> = BTreeMap::new();
    for (i, &t_ns) in o.t_ns.iter().enumerate() {
        st.offered += 1;
        let key = o.addr[i];
        let flags = o.flags[i];
        let is_tick = flags & O_TICK != 0;
        if !is_tick {
            last.insert(key, t_ns);
        }
        let Some(label) = label_of(key, t_ns, &run.log) else {
            st.refuse("no_label_logged");
            continue;
        };
        let ai = ac_index(label);
        let Some(tj) = ai.and_then(|k| w.trajs.get(k)) else {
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
        let age = if is_tick {
            last.get(&key).map(|&l| (t_ns - l) as f64 / 1e9)
        } else {
            None
        };
        st.xctx = Some(XCtx {
            scn: w.scn.id,
            group: usize::from(w.scn.has_adsb(ai.unwrap_or(0))),
            tbin: tbin_of(t_ns),
            src: if key > MAX_AIRCRAFT_ADDRESS { 1 } else { 2 },
            age_bin: age.map(age_bin),
            motion: [!tr.turn && !tr.climb, tr.turn, tr.climb],
        });
        let cells = ctx_cells(w, key, flags, &tr);
        let base = Obs {
            kind: usize::from(is_tick),
            metric: 0,
            seed: w.seed,
            tid: tid_of(w, key),
            d2: 0.0,
            aux: None,
            sd: 0.0,
            e2: 0.0,
        };
        let (lat, lon) = (f64::from(o.lat_e7[i]) / 1e7, f64::from(o.lon_e7[i]) / 1e7);
        let (pe, pn) = enu_m(lat, lon, tr.lat, tr.lon);
        let within = pe.hypot(pn) <= r95_m_of(&o.pos_cov_m2[i]);
        put(
            st,
            &cells,
            Obs {
                aux: Some(within),
                sd: sd_of(o.pos_cov_m2[i]),
                e2: 0.5 * (pe * pe + pn * pn),
                ..base
            },
            nees2(pe, pn, o.pos_cov_m2[i]),
        );
        eval_other(st, &cells, base, o, i, &tr);
        eval_vage(st, w, o, i, tj, &tr);
    }
}

/// Velocity, altitude and vertical rate of row `i` against the truth `tr`.
fn eval_other(st: &mut Store, cells: &[usize], base: Obs, o: &TrackOutput, i: usize, tr: &Tr) {
    let (ve, vn) = (
        tr.ve - f64::from(o.vel_east_mps[i]),
        tr.vn - f64::from(o.vel_north_mps[i]),
    );
    let vel = Obs {
        metric: 1,
        sd: sd_of(o.vel_cov_m2s2[i]),
        e2: 0.5 * (ve * ve + vn * vn),
        ..base
    };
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
        Obs {
            metric: 2,
            sd: f64::from(o.alt_var_ft2[i]).max(0.0).sqrt(),
            e2: ea * ea,
            ..base
        },
        nees1(ea, o.alt_var_ft2[i]),
    );
    let er = (tr.vr_fpm - f64::from(o.vrate_fpm[i])) / 60.0;
    put(
        st,
        cells,
        Obs {
            metric: 3,
            sd: f64::from(o.vrate_var_fps2[i]).max(0.0).sqrt(),
            e2: er * er,
            ..base
        },
        nees1(er, o.vrate_var_fps2[i]),
    );
}

fn range_ix(w: &World, tr: &Tr) -> usize {
    match range_cell(w, tr) {
        "close_lt40km" => 0,
        "mid_40_150km" => 1,
        "long_ge150km" => 2,
        _ => 3,
    }
}

/// Whether any segment overlapping `[a_s, b_s]` satisfies `f`.
fn seg_overlap(tj: &Traj, a_s: f64, b_s: f64, f: fn(&Seg) -> bool) -> bool {
    let mut s = 0.0;
    for seg in &tj.segs {
        let e = s + seg.dur_s;
        if f(seg) && s < b_s && e > a_s {
            return true;
        }
        s = e;
    }
    false
}

/// Seconds since the last manoeuvre ended at or before `t_s` (infinite if none has).
fn since_man_end(tj: &Traj, t_s: f64) -> f64 {
    let mut s = 0.0;
    let mut last: Option<f64> = None;
    for seg in &tj.segs {
        let e = s + seg.dur_s;
        if is_man(seg) && e <= t_s {
            last = Some(e);
        }
        s = e;
    }
    last.map_or(f64::INFINITY, |e| t_s - e)
}

/// The look-ahead window `[a_s, b_s]` against the turn: 0 no turn in it, 1 a turn starts inside it
/// (straight at `a_s`), 2 turning at `a_s` for under 20 s, 3 turning for 20 s or more and still
/// turning at `b_s`, 4 turning for 20 s or more and the turn ends inside the window.
fn turn_class(tj: &Traj, a_s: f64, b_s: f64) -> usize {
    let mut s = 0.0;
    for seg in &tj.segs {
        let e = s + seg.dur_s;
        if a_s < e {
            if seg.turn_dps != 0.0 {
                return if a_s - s < 20.0 {
                    2
                } else if e >= b_s {
                    3
                } else {
                    4
                };
            }
            break;
        }
        s = e;
    }
    usize::from(turning_between(tj, a_s, b_s))
}

/// Seconds since the current pure climb or descent began, if `dt` is inside one.
fn climb_age(tj: &Traj, dt: f64) -> Option<f64> {
    let mut s = 0.0;
    let n = tj.segs.len();
    for (k, seg) in tj.segs.iter().enumerate() {
        let e = s + seg.dur_s;
        if dt < e || k + 1 == n {
            return (k > 0 && seg.turn_dps == 0.0 && seg.vrate_fpm != 0.0).then_some(dt - s);
        }
        s = e;
    }
    None
}

fn sd_of(c: [f32; 3]) -> f64 {
    (0.5 * (f64::from(c[0]) + f64::from(c[2]))).max(0.0).sqrt()
}

/// Vertical-rate error against time since a climb began, for one source class and 5 s bin.
#[derive(Default)]
struct VAge {
    n: u64,
    lag: f64,
    e2: f64,
    sd: f64,
    d2: f64,
    mu: f64,
    tv: f64,
}

fn eval_vage(st: &mut Store, w: &World, o: &TrackOutput, i: usize, tj: &Traj, tr: &Tr) {
    if o.flags[i] & O_TICK == 0 || o.flags[i] & O_HAS_ALT == 0 {
        return;
    }
    let Some(age) = climb_age(tj, o.t_ns[i] as f64 / 1e9 - tj.t0_s) else {
        return;
    };
    if age >= 60.0 {
        return;
    }
    let key = o.addr[i];
    let src = if key > MAX_AIRCRAFT_ADDRESS {
        1
    } else if w.scn.radars == 0 {
        0
    } else {
        2
    };
    let dir = if tr.vr_fpm >= 0.0 { 1.0 } else { -1.0 };
    let err = (f64::from(o.vrate_fpm[i]) - tr.vr_fpm) / 60.0;
    let var = f64::from(o.vrate_var_fps2[i]);
    if !(err.is_finite() && var.is_finite() && var > 0.0) {
        return;
    }
    let a = st.vage.entry((src, (age / 5.0) as usize)).or_default();
    a.n += 1;
    a.lag += dir * err;
    a.e2 += err * err;
    a.sd += var.sqrt();
    a.d2 += err * err / var;
    a.mu += f64::from(o.mu_v[i][1]);
    a.tv += tr.vr_fpm.abs() / 60.0;
}

/// A look-ahead error against truth. Plain data.
struct LookErr {
    d2: f64,
    inside: bool,
    sd: f64,
    e2: f64,
    r95: f64,
    err: f64,
}

fn look_err(e: f64, n: f64, c: [f32; 3]) -> Result<LookErr, &'static str> {
    let d2 = nees2(e, n, c)?;
    let r95 = r95_m_of(&c);
    let err = e.hypot(n);
    Ok(LookErr {
        d2,
        inside: err <= r95,
        sd: sd_of(c),
        e2: 0.5 * (e * e + n * n),
        r95,
        err,
    })
}

/// What a look-ahead sample is, for the tables. Plain data.
struct PredCtx {
    h: usize,
    path: usize,
    class: usize,
    src: usize,
    level: bool,
    settled: bool,
    range: usize,
    tid: u64,
}

impl Store {
    fn add_look(&mut self, variant: usize, c: &PredCtx, on30: bool, l: &LookErr) {
        let se = (l.sd, l.e2);
        for s in [0, c.src] {
            if on30 {
                let a = self.look.entry((variant, c.h, c.path, s)).or_default();
                a.add(c.tid, l.d2, 2, Some(l.inside), se);
            }
            let a = self.lookc.entry((variant, c.h, c.class, s)).or_default();
            a.add(c.tid, l.d2, 2, Some(l.inside), se);
        }
        // Straight and level for the whole window, 30 and 60 s ahead; "settled" is 20 s or more after
        // the last manoeuvre ended.
        if c.h <= 1 && c.level {
            for settled in 0..=usize::from(c.settled) {
                self.r95
                    .entry((variant, c.h, c.src, c.range, settled))
                    .or_default()
                    .push((l.r95, l.err, c.tid));
            }
        }
    }
}

/// One aircraft's conflict-alert-style look-ahead error at one sample, kept for pairing.
struct PairObs {
    ai: usize,
    e: (f64, f64),
    r95: f64,
    level: bool,
    settled: bool,
    tid: u64,
}

type PairGroups = BTreeMap<(i64, usize), Vec<PairObs>>;

fn collect_pairs(st: &mut Store, groups: &PairGroups) {
    for (&(_, h), v) in groups {
        for k in 0..N_AC / 2 {
            let a = v.iter().find(|o| o.ai == 2 * k);
            let b = v.iter().find(|o| o.ai == 2 * k + 1);
            let (Some(a), Some(b)) = (a, b) else { continue };
            if !(a.level && b.level) {
                continue;
            }
            let s = PairSample {
                sum_r95: a.r95 + b.r95,
                rel: (a.e.0 - b.e.0).hypot(a.e.1 - b.e.1),
                own: (a.e.0.hypot(a.e.1), b.e.0.hypot(b.e.1)),
                tid: a.tid,
            };
            st.pairs.entry((h, 0)).or_default().push(s);
            if a.settled && b.settled {
                st.pairs.entry((h, 1)).or_default().push(s);
            }
        }
    }
}

fn eval_preds(w: &World, run: &Run, st: &mut Store) {
    let mut groups = PairGroups::new();
    for p in &run.preds {
        st.preds_offered += 1;
        let ai = label_of(p.key, p.now_ns, &run.log).and_then(ac_index);
        let Some((ai, tj)) = ai.and_then(|k| w.trajs.get(k).map(|t| (k, t))) else {
            st.refuse("pred_no_aircraft");
            continue;
        };
        let (now_s, at_s) = (p.now_ns as f64 / 1e9, (p.now_ns / NS + p.h_s) as f64);
        let (Some(tr), Some(tn)) = (truth_at(w.frame, tj, at_s), truth_at(w.frame, tj, now_s))
        else {
            st.refuse("pred_truth_ends_before_horizon");
            continue;
        };
        let (a, b) = (now_s - tj.t0_s, at_s - tj.t0_s);
        let c = PredCtx {
            h: HORIZONS.iter().position(|&x| x == p.h_s).unwrap_or(0),
            path: usize::from(turning_between(tj, a, b)),
            class: turn_class(tj, a, b),
            src: if p.key > MAX_AIRCRAFT_ADDRESS { 1 } else { 2 },
            level: !seg_overlap(tj, a, b, is_man),
            settled: since_man_end(tj, a) >= 20.0,
            range: range_ix(w, &tn),
            tid: tid_of(w, p.key),
        };
        st.preds_used += 1;
        // The tracker's own prediction and its stated covariance for that time.
        let (la, lo) = (f64::from(p.at.lat_e7) / 1e7, f64::from(p.at.lon_e7) / 1e7);
        let (e, n) = enu_m(la, lo, tr.lat, tr.lon);
        let tp = look_err(e, n, p.at.pos_cov_m2);
        // Conflict alert's prediction: the row at the sample time, straight line, current r95.
        let (lb, ob) = (f64::from(p.now.lat_e7) / 1e7, f64::from(p.now.lon_e7) / 1e7);
        let (e2, n2) = enu_m(lb, ob, tr.lat, tr.lon);
        let hh = p.h_s as f64;
        let (e2, n2) = (
            e2 - f64::from(p.now.vel_east_mps) * hh,
            n2 - f64::from(p.now.vel_north_mps) * hh,
        );
        let ca = look_err(e2, n2, p.now.pos_cov_m2);
        if let (true, 1, Ok(l)) = (w.scn.paired && c.h <= 1, c.src, &ca) {
            groups.entry((p.now_ns, c.h)).or_default().push(PairObs {
                ai,
                e: (e2, n2),
                r95: l.r95,
                level: c.level,
                settled: c.settled,
                tid: c.tid,
            });
        }
        for (variant, r) in [tp, ca].into_iter().enumerate() {
            match r {
                Ok(l) => st.add_look(variant, &c, p.on30, &l),
                Err(why) => st.refuse(why),
            }
        }
    }
    collect_pairs(st, &groups);
}

// ---------------------------------------------------------------- the report

fn report_rows(st: &Store, metrics: &[usize]) -> String {
    let mut s = String::new();
    for (k, kind) in KINDS.iter().enumerate() {
        for &m in metrics {
            let name = METRICS[m];
            s += &format!(
                "== {kind} rows, {name} (expected mean {}; sd and rms_err are per axis, m, m/s, ft or ft/s) ==\n",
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
    s
}

fn report_look(st: &Store) -> String {
    let mut s = String::from(
        "== look-ahead position, 30 s grid (expected mean 2; in_r95 expected 95%) ==\n",
    );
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
    s += "== look-ahead position by turn class, 10 s grid ==\n";
    for (v, variant) in VARIANTS.iter().enumerate() {
        for (h, hz) in HORIZONS.iter().enumerate() {
            for (k, class) in TURN_CLASSES.iter().enumerate() {
                for (c, src) in SRCS.iter().enumerate() {
                    let empty = Acc::default();
                    let a = st.lookc.get(&(v, h, k, c)).unwrap_or(&empty);
                    s += &line(&format!("  {variant} +{hz}s {class:<22} {src:<10}"), 2, a);
                    s += "\n";
                }
            }
        }
    }
    s
}

fn quantile95(mut x: Vec<f64>) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    x.sort_by(|a, b| a.total_cmp(b));
    let i = ((0.95 * x.len() as f64).ceil() as usize).saturating_sub(1);
    x[i.min(x.len() - 1)]
}

/// 95% interval of the 95th percentile, resampling whole tracks (200 draws, fixed seed).
fn boot_q95(data: &[(f64, u64)]) -> Option<(f64, f64)> {
    let mut groups: BTreeMap<u64, Vec<f64>> = BTreeMap::new();
    for &(v, t) in data {
        groups.entry(t).or_default().push(v);
    }
    let g: Vec<&Vec<f64>> = groups.values().collect();
    if g.len() < 2 {
        return None;
    }
    let mut rng = Rng::from_seed(12_345);
    let mut qs = Vec::new();
    for _ in 0..200 {
        let mut x = Vec::new();
        for _ in 0..g.len() {
            let k = ((rng.unit() * g.len() as f64) as usize).min(g.len() - 1);
            x.extend_from_slice(g[k]);
        }
        qs.push(quantile95(x));
    }
    qs.sort_by(|a, b| a.total_cmp(b));
    Some((qs[5], qs[194]))
}

fn ci_str(ci: Option<(f64, f64)>, scale: f64) -> String {
    ci.map_or("[n/a]".to_string(), |(lo, hi)| {
        format!("[{:.3},{:.3}]", lo / scale, hi / scale)
    })
}

fn report_r95(st: &Store) -> String {
    let mut s = String::from("== straight and level for the whole window, 30 and 60 s ahead: stated r95 against the radius holding 95% of the errors (NM) ==\n  stated = mean and median of the r95 the variant states; honest = 95th percentile of the error with a 95% interval resampling tracks; k = 95th percentile of error / stated r95\n");
    for (v, variant) in VARIANTS.iter().enumerate() {
        for (h, hz) in HORIZONS.iter().enumerate().take(2) {
            for (src, sname) in [(1usize, "radar_only"), (2, "adsb_fed")] {
                for (rg, rname) in ["close_lt40km", "mid_40_150km", "long_ge150km", "range_na"]
                    .iter()
                    .enumerate()
                {
                    for settled in 0..2usize {
                        let e = Vec::new();
                        let d: &Vec<(f64, f64, u64)> =
                            st.r95.get(&(v, h, src, rg, settled)).unwrap_or(&e);
                        let lab = format!(
                            "  {variant} +{}s {sname:<10} {rname:<13} settled={settled}",
                            hz
                        );
                        if d.is_empty() {
                            s += &format!("{lab} samples=0\n");
                            continue;
                        }
                        let n = d.len() as f64;
                        let tracks: std::collections::BTreeSet<u64> =
                            d.iter().map(|x| x.2).collect();
                        let mut stated: Vec<f64> = d.iter().map(|x| x.0).collect();
                        let mean = stated.iter().sum::<f64>() / n;
                        stated.sort_by(|a, b| a.total_cmp(b));
                        let med = stated[stated.len() / 2];
                        let errs: Vec<(f64, u64)> = d.iter().map(|x| (x.1, x.2)).collect();
                        let honest = quantile95(errs.iter().map(|x| x.0).collect());
                        let ci = boot_q95(&errs);
                        let ks: Vec<(f64, u64)> = d.iter().map(|x| (x.1 / x.0, x.2)).collect();
                        let k = quantile95(ks.iter().map(|x| x.0).collect());
                        let kci = boot_q95(&ks);
                        let inside = 100.0 * d.iter().filter(|x| x.1 <= x.0).count() as f64 / n;
                        s += &format!(
                            "{lab} samples={} tracks={} stated_mean={:.3} stated_median={:.3} honest={:.3} ci={} k={:.2} kci={} inside_stated={:.1}%\n",
                            d.len(),
                            tracks.len(),
                            mean / NM_M,
                            med / NM_M,
                            honest / NM_M,
                            ci_str(ci, NM_M),
                            k,
                            ci_str(kci, 1.0),
                            inside
                        );
                    }
                }
            }
        }
    }
    s
}

fn report_pairs(st: &Store) -> String {
    let mut s = String::from("== pairs of radar-only aircraft seen by the same radars, conflict-alert-style straight line (NM) ==\n  sum_r95 = r95 of the two tracks added, as conflict alert adds them; rel_honest = 95th percentile of the error of the relative position; own_honest = 95th percentile of the single-aircraft error; intervals resample pairs by aircraft pair\n");
    for (h, hz) in HORIZONS.iter().enumerate().take(2) {
        for settled in 0..2usize {
            let e = Vec::new();
            let d: &Vec<PairSample> = st.pairs.get(&(h, settled)).unwrap_or(&e);
            let lab = format!("  +{hz}s settled={settled}");
            if d.is_empty() {
                s += &format!("{lab} samples=0\n");
                continue;
            }
            let n = d.len() as f64;
            let tracks: std::collections::BTreeSet<u64> = d.iter().map(|x| x.tid).collect();
            let rel: Vec<(f64, u64)> = d.iter().map(|x| (x.rel, x.tid)).collect();
            let own: Vec<(f64, u64)> = d
                .iter()
                .flat_map(|x| [(x.own.0, x.tid), (x.own.1, x.tid)])
                .collect();
            let sum_mean = d.iter().map(|x| x.sum_r95).sum::<f64>() / n;
            let inside = 100.0 * d.iter().filter(|x| x.rel <= x.sum_r95).count() as f64 / n;
            let rel_q = quantile95(rel.iter().map(|x| x.0).collect());
            let own_q = quantile95(own.iter().map(|x| x.0).collect());
            s += &format!(
                "{lab} samples={} pairs={} sum_r95_mean={:.3} rel_honest={:.3} ci={} own_honest={:.3} ci={} inside_sum={:.1}%\n",
                d.len(),
                tracks.len(),
                sum_mean / NM_M,
                rel_q / NM_M,
                ci_str(boot_q95(&rel), NM_M),
                own_q / NM_M,
                ci_str(boot_q95(&own), NM_M),
                inside
            );
        }
    }
    s
}

fn seed_means(st: &Store, var: &Variant, scn: u64, group: usize, kind: usize) -> String {
    let mut out = String::new();
    let mut vals = Vec::new();
    for &seed in var.seeds {
        let m = st.xseed.get(&(scn, seed, group, kind)).map(summarize);
        match m {
            Some(x) if x.n > 0 => {
                out += &format!(" {:.2}", x.mean);
                vals.push(x.mean);
            }
            _ => out += " n/a",
        }
    }
    let lo = vals.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    format!(
        "{out} (min {lo:.2}, max {hi:.2}, {} of {} seeds with rows)",
        vals.len(),
        var.seeds.len()
    )
}

fn report_bias(st: &Store, var: &Variant) -> String {
    let mut s = String::from("== position by aircraft group and time since the start (expected mean 2); group 0 = aircraft without ADS-B, group 1 = aircraft with ADS-B ==\n");
    let bins = ["t<60s", "60<=t<300s", "t>=300s"];
    for scn in var.scns {
        for group in 0..2usize {
            for (k, kind) in KINDS.iter().enumerate() {
                for (b, bin) in bins.iter().enumerate() {
                    let e = Acc::default();
                    let a = st.xpos.get(&(scn.id, group, b, k)).unwrap_or(&e);
                    s += &line(
                        &format!("  {} group{group} {kind:<6} {bin:<10}", scn.name),
                        2,
                        a,
                    );
                    s += "\n";
                }
                s += &format!(
                    "  {} group{group} {kind:<6} per-seed mean NEES:{}\n",
                    scn.name,
                    seed_means(st, var, scn.id, group, k)
                );
            }
        }
    }
    s
}

fn report_tickage(st: &Store) -> String {
    let mut s = String::from("== tick rows by time since the last update row of the track and by motion (expected mean 2) ==\n");
    for (src, sname) in [(1usize, "radar_only"), (2, "adsb_fed")] {
        for (m, mname) in ["pos", "vel"].iter().enumerate() {
            for (b, bin) in ["0-4s", "4-8s", "8-12s", "over12s"].iter().enumerate() {
                for (mo, moname) in ["straight_level", "turning", "climb_descend", "all"]
                    .iter()
                    .enumerate()
                {
                    let e = Acc::default();
                    let a = st.tickage.get(&(src, b, mo, m)).unwrap_or(&e);
                    s += &line(
                        &format!("  {sname:<10} {mname} {bin:<8} {moname:<14}"),
                        2,
                        a,
                    );
                    s += "\n";
                }
            }
        }
    }
    s
}

fn report_vage(st: &Store) -> String {
    let mut s = String::from(
        "== vertical rate against time since a pure climb or descent began (tick rows) ==\n  lag = tracker minus truth in the direction of the climb, ft/s; sd = stated sigma, ft/s; mu = mean climb-model probability\n",
    );
    for (src, name) in ["adsb_only", "radar_only", "both"].iter().enumerate() {
        for bin in 0..12usize {
            let e = Default::default();
            let a: &VAge = st.vage.get(&(src, bin)).unwrap_or(&e);
            let n = a.n as f64;
            if a.n == 0 {
                s += &format!("  {name:<10} age=[{},{})s rows=0\n", bin * 5, bin * 5 + 5);
                continue;
            }
            s += &format!(
                "  {name:<10} age=[{},{})s rows={} truth_rate={:.1} lag={:.2} rms_err={:.2} sd={:.2} mean_d2={:.2} mu_climb={:.3}\n",
                bin * 5,
                bin * 5 + 5,
                a.n,
                a.tv / n,
                a.lag / n,
                (a.e2 / n).sqrt(),
                a.sd / n,
                a.d2 / n,
                a.mu / n
            );
        }
    }

    s
}

fn report(st: &Store, var: &Variant, worlds: usize) -> String {
    let mut s = format!(
        "######## variant {} (altitude mode {}, registration {}) ########\n",
        var.name,
        match var.alt {
            AltMode::Base => "25 ft ADS-B / 100 ft radar",
            AltMode::NoQuant => "1 ft with 5 ft noise",
            AltMode::Q25 => "25 ft both",
        },
        var.registration
    );
    s += &format!(
        "oa-cov-check calibration: {worlds} worlds ({} scenarios x {} seeds), {N_AC} aircraft, {RUN_S} s each, radar bias from the registration prior: {}\n",
        var.scns.len(),
        var.seeds.len(),
        var.bias
    );
    s += &format!(
        "rows offered={} evaluated={}; look-ahead samples offered={} evaluated={}\n",
        st.offered, st.used, st.preds_offered, st.preds_used
    );
    s += "refusals (counted, not measured):\n";
    for (why, n) in &st.refused {
        s += &format!("  {why}={n}\n");
    }
    if var.name == "base" {
        s += "per-seed, all update rows:\n";
        for seed in SEEDS {
            for (m, name) in METRICS.iter().enumerate() {
                let empty = Acc::default();
                let a = st.seeds.get(&(seed, 0, m)).unwrap_or(&empty);
                s += &line(&format!("  seed={seed} {name:<6}"), METRIC_DOF[m], a);
                s += "\n";
            }
        }
    }
    s += &report_rows(st, var.metrics);
    if var.name == "base" {
        s += &report_look(st);
        s += &report_vage(st);
    }
    if var.name == "base" || var.bias {
        s += &report_r95(st);
    }
    if var.bias {
        s += &report_bias(st, var);
        s += &report_pairs(st);
    }
    if var.tickage {
        s += &report_tickage(st);
    }
    s
}

fn run_all() -> Vec<Store> {
    let mut stores = Vec::new();
    for var in &VARIANTS_RUN {
        let mut st = Store::default();
        let mut lost = [0u64; 4];
        for scn in var.scns {
            for &seed in var.seeds {
                let frame = frame_new(39.0, -98.0);
                let xy = site_xy(scn.radars);
                let sites = make_sites(&frame, &xy, var.alt);
                let trajs = make_trajs(seed, scn);
                let run = run_world(scn, seed, &frame, &sites, &trajs, var).unwrap();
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
                if var.name == "base" {
                    println!(
                        "world {} seed {seed}: rows={} evaluated={} look_ahead_samples={}",
                        scn.name,
                        run.out.t_ns.len(),
                        st.used - before,
                        run.preds.len()
                    );
                }
                assert!(
                    st.used > before,
                    "no evaluated rows in {} seed {seed}",
                    scn.name
                );
            }
        }
        println!(
            "run losses ({}): plots_refused={} plots_late={} queue_overflow={} output_rows_lost={}",
            var.name, lost[0], lost[1], lost[2], lost[3]
        );
        assert_eq!(lost[3], 0, "output rows were lost");
        assert_eq!(lost[2], 0, "the input queue overflowed");
        assert_eq!(lost[0], 0, "plots were refused by validation");
        stores.push(st);
    }
    stores
}

#[test]
fn calibration_table() {
    let stores = run_all();
    for (var, st) in VARIANTS_RUN.iter().zip(&stores) {
        let worlds = var.scns.len() * var.seeds.len();
        println!("{}", report(st, var, worlds));
    }
    // Structural checks only; no calibration figure is asserted (the bar is set after the numbers).
    for (var, st) in VARIANTS_RUN.iter().zip(&stores) {
        assert!(st.used > 0 && st.preds_used > 0, "no data in {}", var.name);
        assert_eq!(
            st.refused.get("bad_cov").copied().unwrap_or(0),
            0,
            "a stated covariance is broken in {} (not finite, negative variance or determinant)",
            var.name
        );
        assert_eq!(
            st.refused.get("nonfinite_value").copied().unwrap_or(0),
            0,
            "a row value is not finite in {}",
            var.name
        );
    }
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
            acc.add(tid, d2, 2, None, (0.0, 0.0));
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
