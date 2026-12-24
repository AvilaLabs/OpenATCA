//! The radar simulation. Core (pure): a function of the truth, the site and the seed.
//!
//! For every truth leg and every antenna revolution the beam crosses the aircraft once. The
//! crossing time is solved so that the beam azimuth equals the aircraft's azimuth at that very
//! time, with the aircraft moving during the scan: with `t_k` the start of the revolution and
//! `P` its period, the beam is at `az0 + 360 (t - t_k) / P`, and the fixed-point iteration
//! `t <- t_k + P * ((az(t) - az0) mod 360) / 360` converges because the aircraft's angular rate
//! is far below the beam's (it is stopped after [`MAX_SOLVE_ITER`] steps or when the time moves
//! by under [`SOLVE_TOL_NS`], and a crossing whose azimuth residual is still over
//! [`SOLVE_TOL_DEG`] is dropped and counted, which only happens within metres of the antenna).
//! The antenna turns clockwise.
//!
//! Truth is queried with `oa_truth::truth_at`, which answers in whole milliseconds and refuses
//! to extrapolate; the sub-millisecond remainder is applied with the truth velocity. A plot is
//! therefore only produced where truth exists at the crossing time. Pressure altitude is taken
//! as height above the ellipsoid, and an aircraft with no altitude (on the ground) is placed at
//! zero height for geometry. The remainder is applied flat except within 0.1 degrees of a pole,
//! where the geodesic direct problem is used.
//!
//! Randomness: one stream per (aircraft, revolution) from [`crate::prng::Rng::from_stream`], so
//! an aircraft's plots do not depend on which other aircraft are in the truth. Draw order per
//! crossing is fixed: detection, Mode A presence, altitude presence, range noise, azimuth noise,
//! false-plot chance (then azimuth, range), split chance (then two signs). The opt-in effects of
//! [`crate::realism`] draw from streams of their own, so they never move those draws.

use oa_adsb::NON_ICAO;
use oa_asterix::units::CAT048_RHO_NM;
use oa_truth::{
    aircraft_addrs, leg_end_ns, leg_start_ns, legs_of, truth_at, LegIx, Truth, TruthQuery,
};

use crate::error::SimError;
use crate::geom::{
    az_diff, central_angle, elevation_deg, frame_at, line_of_sight, polar_of, wrap360, Frame, FT_M,
    NM_M,
};
use crate::plots::{
    cat048_rho, plots_len, plots_push, Plot, Plots, KIND_CLUTTER, KIND_FALSE, KIND_FRUIT,
    KIND_GHOST, KIND_RING, KIND_SPLIT, KIND_TRUE, MAX_PLOTS, NONE_ADDR, NONE_ALT, NONE_CODE,
};
use crate::prng::Rng;
use crate::profile::RadarProfile;
use crate::realism::{
    annulus_point, blind, fade_step, garble_chance, mirror_ghost, pd_range_factor, poisson,
    ring_mean, Realism, MAX_CLUSTERS, MAX_MEAN_PLOTS, SALT_CENTRE, SALT_CLUTTER, SALT_FADE,
    SALT_FRUIT, SALT_GARBLE, SALT_GARBLE_MODE, SALT_GHOST, SALT_JITTER, SALT_PD_RANGE, SALT_RING,
};

/// Limit: iterations of the crossing-time solve.
pub const MAX_SOLVE_ITER: u32 = 12;
/// The crossing time has converged when it moves by no more than this, nanoseconds.
pub const SOLVE_TOL_NS: i64 = 1_000;
/// A solved crossing is kept when the beam and target azimuths agree to this, degrees.
pub const SOLVE_TOL_DEG: f64 = 1.0e-4;
/// Limit: maximum range an ASTERIX CAT048 I048/040 can carry, metres (65 535 counts of 1/256 NM).
pub const MAX_CAT048_RANGE_M: f64 = 65_535.0 * CAT048_RHO_NM * NM_M;

/// A radar site and its run settings. Plain data (A1); A7.2: cold struct, size guard waived.
///
/// There is deliberately no `Default`: the two biases, the split geometry and the earth-radius
/// factor have no sourced value (docs/BENCHMARKS.md 3.1, "Gaps"), so every run states them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadarSite {
    pub lat_deg: f64,
    pub lon_deg: f64,
    /// Antenna height above the ellipsoid, metres.
    pub height_m: f64,
    /// Rotation period, seconds (see `SCAN_TERMINAL_S`, `SCAN_EN_ROUTE_S`); converted once to
    /// whole nanoseconds.
    pub rotation_period_s: f64,
    /// Beam azimuth at `epoch_ns`, degrees clockwise from north.
    pub initial_az_deg: f64,
    /// The instant (Unix ns) at which the beam is at `initial_az_deg`; scan 0 starts here.
    pub epoch_ns: i64,
    /// Maximum slant range of coverage, metres.
    pub coverage_range_m: f64,
    /// Effective earth radius factor of the line-of-sight test (assumption; the standard value
    /// is 4/3, `EARTH_K_STANDARD`).
    pub earth_k: f64,
    pub profile: RadarProfile,
    /// Range bias, metres, added to every measured range. No default.
    pub bias_range_m: f64,
    /// Azimuth bias, degrees, added to every measured azimuth. No default.
    pub bias_az_deg: f64,
    /// Split plots: range offset of the second plot, metres (parameter, no sourced value).
    pub split_dr_m: f64,
    /// Split plots: azimuth offset of the second plot, degrees (parameter, no sourced value).
    pub split_daz_deg: f64,
    pub sac: u8,
    pub sic: u8,
}

/// What a run did. Plain record (A1); A7.2: cold struct.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SimStats {
    pub aircraft: u64,
    pub legs: u64,
    /// Revolution-aircraft pairs examined (a leg overlapping a revolution).
    pub crossings: u64,
    /// No truth at the crossing time (leg gap, bracket or uncertainty refusal, or past the leg).
    pub no_truth: u64,
    /// The crossing-time solve did not converge to [`SOLVE_TOL_DEG`].
    pub unsolved: u64,
    /// Outside the coverage range.
    pub out_of_range: u64,
    /// Inside the range but below the horizon.
    pub below_horizon: u64,
    /// In coverage (range and line of sight).
    pub in_coverage: u64,
    /// In coverage and not detected.
    pub missed: u64,
    /// True plots produced.
    pub detected: u64,
    pub false_plots: u64,
    pub split_plots: u64,
    /// In range and line of sight but hidden by the cone of silence or the terrain mask (not
    /// counted in `in_coverage`).
    pub blind: u64,
    /// Clutter plots (ground, weather, anomalous propagation).
    pub clutter_plots: u64,
    /// Reflection ghost plots.
    pub ghost_plots: u64,
    /// FRUIT residual plots.
    pub fruit_plots: u64,
    /// Side-lobe ring-around plots.
    pub ring_plots: u64,
    /// True plots whose replies were garbled.
    pub garbled_plots: u64,
    /// Detections dropped because the measured range or azimuth was not finite.
    pub non_finite: u64,
    /// True and split plots not given because their measured range does not fit the CAT048 element:
    /// of an aircraft so near the antenna that the errors take it below zero, or past the last count.
    pub range_unfit: u64,
}

fn check_site(s: &RadarSite) -> Result<(), SimError> {
    let fin = |v: f64| v.is_finite();
    if !(fin(s.lat_deg) && (-90.0..=90.0).contains(&s.lat_deg)) {
        return Err(SimError::BadSite("latitude"));
    }
    if !(fin(s.lon_deg) && (-180.0..=180.0).contains(&s.lon_deg)) {
        return Err(SimError::BadSite("longitude"));
    }
    if !(fin(s.height_m) && (-500.0..=9000.0).contains(&s.height_m)) {
        return Err(SimError::BadSite("height"));
    }
    // At least 0.1 s, so the period is a whole number of nanoseconds over 1e8.
    if !(fin(s.rotation_period_s) && (0.1..=600.0).contains(&s.rotation_period_s)) {
        return Err(SimError::BadSite("rotation period"));
    }
    // Half the nanosecond range either side of zero (the year 2116 is 4.5e18), so a scan index
    // and a scan start stay in range for any plausible window.
    if !(i64::MIN / 2..=i64::MAX / 2).contains(&s.epoch_ns) {
        return Err(SimError::BadSite("epoch"));
    }
    if !(fin(s.initial_az_deg) && (0.0..360.0).contains(&s.initial_az_deg)) {
        return Err(SimError::BadSite("initial azimuth"));
    }
    if !(fin(s.coverage_range_m)
        && s.coverage_range_m > 0.0
        && s.coverage_range_m <= MAX_CAT048_RANGE_M)
    {
        return Err(SimError::BadSite("coverage range"));
    }
    if !(fin(s.earth_k) && (0.5..=4.0).contains(&s.earth_k)) {
        return Err(SimError::BadSite("earth radius factor"));
    }
    if !(fin(s.bias_range_m) && s.bias_range_m.abs() <= 10_000.0) {
        return Err(SimError::BadSite("range bias"));
    }
    if !(fin(s.bias_az_deg) && s.bias_az_deg.abs() <= 10.0) {
        return Err(SimError::BadSite("azimuth bias"));
    }
    if !(fin(s.split_dr_m) && s.split_dr_m.abs() <= 10_000.0) {
        return Err(SimError::BadSite("split range offset"));
    }
    if !(fin(s.split_daz_deg) && s.split_daz_deg.abs() <= 10.0) {
        return Err(SimError::BadSite("split azimuth offset"));
    }
    let p = &s.profile;
    if !(fin(p.range_sigma_m) && p.range_sigma_m >= 0.0) {
        return Err(SimError::BadSite("range sigma"));
    }
    if !(fin(p.az_sigma_deg) && p.az_sigma_deg >= 0.0) {
        return Err(SimError::BadSite("azimuth sigma"));
    }
    if !(fin(p.range_quantum_m) && p.range_quantum_m >= 0.0) {
        return Err(SimError::BadSite("range quantum"));
    }
    if p.alt_quantum_ft <= 0 {
        return Err(SimError::BadSite("altitude quantum"));
    }
    for (v, w) in [
        (p.pd, "detection probability"),
        (p.pd_mode_a, "Mode A probability"),
        (p.pd_alt, "altitude probability"),
        (p.false_rate, "false rate"),
        (p.split_rate, "split rate"),
    ] {
        if !(0.0..=1.0).contains(&v) {
            return Err(SimError::BadSite(w));
        }
    }
    check_realism(&p.realism)
}

fn check_realism(z: &Realism) -> Result<(), SimError> {
    let fin = |v: f64| v.is_finite();
    let unit = |v: f64| (0.0..=1.0).contains(&v);
    if let Some(f) = &z.fade {
        if !((1.0..=1.0e6).contains(&f.mean_len_scans)) {
            return Err(SimError::BadSite("fade length"));
        }
        if !(f.pd > 0.0 && f.pd <= 1.0) {
            return Err(SimError::BadSite("fade detection probability"));
        }
    }
    if let Some(r) = &z.pd_range {
        if !((0.0..1.0).contains(&r.knee_frac) && unit(r.edge_factor)) {
            return Err(SimError::BadSite("range detection curve"));
        }
    }
    if let Some(e) = z.cone_elev_deg {
        if !(fin(e) && (0.0..=90.0).contains(&e)) {
            return Err(SimError::BadSite("cone of silence"));
        }
    }
    if let Some(t) = &z.terrain {
        if t.horizon_deg.is_empty() || !t.horizon_deg.iter().all(|h| fin(*h)) {
            return Err(SimError::BadSite("terrain mask"));
        }
    }
    let cluster = |n: u32, mean: f64, radius: f64| {
        n <= MAX_CLUSTERS && (0.0..=MAX_MEAN_PLOTS).contains(&mean) && fin(radius) && radius >= 0.0
    };
    if let Some(g) = &z.ground {
        let ok = cluster(g.clusters, g.mean_plots, g.radius_m);
        if !(ok && fin(g.max_range_m) && g.max_range_m >= 0.0) {
            return Err(SimError::BadSite("ground clutter"));
        }
    }
    if let Some(w) = &z.weather {
        let ok = cluster(w.cells, w.mean_plots, w.radius_m);
        if !(ok && fin(w.wind_east_mps) && fin(w.wind_north_mps)) {
            return Err(SimError::BadSite("weather clutter"));
        }
    }
    if let Some(a) = &z.anomalous {
        let ok = cluster(a.patches, a.mean_plots, a.radius_m) && unit(a.p_active);
        if !(ok
            && fin(a.min_range_m)
            && a.min_range_m >= 0.0
            && a.max_range_m >= a.min_range_m
            && fin(a.max_range_m))
        {
            return Err(SimError::BadSite("anomalous propagation"));
        }
    }
    if let Some(r) = &z.reflector {
        let ok = fin(r.az_deg) && (0.0..360.0).contains(&r.az_deg) && unit(r.pd);
        if !(ok
            && fin(r.range_m)
            && r.range_m > 0.0
            && fin(r.half_width_m)
            && r.half_width_m >= 0.0)
        {
            return Err(SimError::BadSite("reflector"));
        }
    }
    if let Some(f) = &z.fruit {
        if !(0.0..=MAX_MEAN_PLOTS).contains(&f.mean_per_scan) {
            return Err(SimError::BadSite("fruit"));
        }
    }
    if let Some(r) = &z.ring_around {
        let ok = fin(r.max_range_m) && r.max_range_m > 0.0 && unit(r.suppression);
        let ok = ok && (0.0..=MAX_MEAN_PLOTS).contains(&r.plots_at_zero);
        if !(ok && r.spread_deg > 0.0 && r.spread_deg <= 90.0) {
            return Err(SimError::BadSite("ring-around"));
        }
    }
    if let Some(g) = &z.garble {
        let ok = fin(g.dr_m) && g.dr_m >= 0.0 && g.daz_deg > 0.0 && g.daz_deg <= 90.0;
        if !(ok && unit(g.base_rate) && unit(g.pair_rate) && unit(g.mode_s_ac_share)) {
            return Err(SimError::BadSite("garble"));
        }
    }
    if let Some(d) = &z.drift {
        if !(fin(d.range_m_per_h) && fin(d.az_deg_per_h)) {
            return Err(SimError::BadSite("registration drift"));
        }
    }
    if !(fin(z.time_jitter_s) && (0.0..=10.0).contains(&z.time_jitter_s)) {
        return Err(SimError::BadSite("time jitter"));
    }
    Ok(())
}

/// The time the beam is at `az_deg` in the revolution that starts at `start`.
fn beam_time(site: &RadarSite, start: i64, az_deg: f64) -> i64 {
    let p_ns = period_ns(site);
    let frac = wrap360(az_deg - site.initial_az_deg) / 360.0;
    start
        .saturating_add((frac * p_ns as f64).round() as i64)
        .min(start.saturating_add(p_ns - 1))
}

/// The scan period in whole nanoseconds.
pub fn period_ns(site: &RadarSite) -> i64 {
    (site.rotation_period_s * 1.0e9).round() as i64
}

/// Start of revolution `k`, Unix ns.
pub fn scan_start_ns(site: &RadarSite, k: i64) -> i64 {
    site.epoch_ns
        .saturating_add(k.saturating_mul(period_ns(site)))
}

/// The instant the beam crosses north in revolution `k`, Unix ns: the moment a real radar sends
/// its north marker (CAT034 I034/000 message type 1).
pub fn north_time_ns(site: &RadarSite, k: i64) -> i64 {
    beam_time(site, scan_start_ns(site, k), 0.0)
}

/// The beam azimuth at `t_ns`, degrees in `[0, 360)`.
pub fn beam_az_deg(site: &RadarSite, t_ns: i64) -> f64 {
    let p = period_ns(site);
    let into = (i128::from(t_ns) - i128::from(site.epoch_ns)).rem_euclid(i128::from(p)) as i64;
    wrap360(site.initial_az_deg + 360.0 * into as f64 / p as f64)
}

/// Where the truth puts an aircraft at a time (sub-millisecond remainder applied).
#[derive(Debug, Clone, Copy)]
struct Pos {
    lat: f64,
    lon: f64,
    alt_ft: Option<f64>,
}

fn truth_pos(truth: &Truth, addr: u32, t_ns: i64) -> Option<Pos> {
    let t_ms = t_ns.div_euclid(1_000_000);
    let rem_s = t_ns.rem_euclid(1_000_000) as f64 * 1.0e-9;
    match truth_at(truth, addr, t_ms) {
        TruthQuery::Ok(s) => {
            // No remainder, no offset: the truth position as it is, at any latitude. A
            // remainder is applied flat where that is valid and by the geodesic direct problem
            // near a pole, where the flat step is not.
            let (lat, lon) = if t_ns.rem_euclid(1_000_000) == 0 {
                (s.lat_deg, s.lon_deg)
            } else {
                let (e, n) = (s.vel_east_mps * rem_s, s.vel_north_mps * rem_s);
                crate::geom::offset_deg(s.lat_deg, s.lon_deg, e, n)
                    .or_else(|| crate::geom::offset_geodesic_deg(s.lat_deg, s.lon_deg, e, n))?
            };
            let alt_ft = s
                .baro_alt_ft
                .map(|a| a + s.vert_rate_fpm.unwrap_or(0.0) / 60.0 * rem_s);
            Some(Pos { lat, lon, alt_ft })
        }
        _ => None,
    }
}

fn height_m(p: &Pos) -> f64 {
    p.alt_ft.unwrap_or(0.0) * FT_M
}

/// Result of the crossing-time solve for one aircraft and revolution.
enum Solve {
    NoTruth,
    Unsolved,
    At(i64, Pos),
}

fn solve_crossing(
    truth: &Truth,
    addr: u32,
    site: &RadarSite,
    frame: &Frame,
    scan_start: i64,
    first_guess: i64,
) -> Solve {
    let p_ns = period_ns(site);
    let mut t = first_guess;
    for _ in 0..MAX_SOLVE_ITER {
        let Some(p) = truth_pos(truth, addr, t) else {
            return Solve::NoTruth;
        };
        let (_, az) = polar_of(frame, p.lat, p.lon, height_m(&p));
        let frac = wrap360(az - site.initial_az_deg) / 360.0;
        let t_new = scan_start
            .saturating_add((frac * p_ns as f64).round() as i64)
            .min(scan_start.saturating_add(p_ns - 1));
        let moved = (t_new - t).abs();
        t = t_new;
        if moved <= SOLVE_TOL_NS {
            break;
        }
    }
    let Some(p) = truth_pos(truth, addr, t) else {
        return Solve::NoTruth;
    };
    let (_, az) = polar_of(frame, p.lat, p.lon, height_m(&p));
    if az_diff(beam_az_deg(site, t), az).abs() > SOLVE_TOL_DEG {
        return Solve::Unsolved;
    }
    Solve::At(t, p)
}

/// Mode A codes handed out to aircraft: every 12-bit code but 0000 and the emergency codes
/// 7500, 7600 and 7700, in ascending order. The truth carries no squawk, so the simulation
/// assigns each aircraft (by its rank in the truth's address order) the next code, wrapping
/// after 4092 aircraft.
fn mode_a_codes() -> Vec<u16> {
    (1u16..=0o7777)
        .filter(|c| !matches!(*c, 0o7500 | 0o7600 | 0o7700))
        .collect()
}

fn quantise_alt(alt_ft: f64, q: i32) -> i32 {
    let q = f64::from(q);
    ((alt_ft / q).round() * q) as i32
}

/// Simulates one radar over the truth, for revolutions overlapping `[from_ns, to_ns)`. Returns
/// the plots in time order (ties in generation order) and the counts. Refuses an invalid site
/// (E5) and a run that would pass [`MAX_PLOTS`].
pub fn simulate_radar(
    truth: &Truth,
    site: &RadarSite,
    seed: u64,
    from_ns: i64,
    to_ns: i64,
) -> Result<(Plots, SimStats), SimError> {
    check_site(site)?;
    let frame = frame_at(site.lat_deg, site.lon_deg, site.height_m);
    let prof = &site.profile;
    let p_ns = period_ns(site);
    let codes = mode_a_codes();
    let mut stats = SimStats::default();
    let mut rows: Vec<Plot> = Vec::new();
    let addrs = aircraft_addrs(truth);
    let rz = &prof.realism;
    // The revolutions that have an aircraft in the run, for the clutter that has none.
    let (mut scan_lo, mut scan_hi) = (i64::MAX, i64::MIN);
    for (rank, &addr) in addrs.iter().enumerate() {
        let range = legs_of(truth, addr);
        stats.aircraft += 1;
        let mode_a = codes.get(rank % codes.len()).copied().unwrap_or(NONE_CODE);
        let rep_addr = if addr & NON_ICAO == 0 && prof.mode_s {
            addr
        } else {
            NONE_ADDR
        };
        let mut fading: Option<bool> = None;
        let mut fade_rng = Rng::from_stream(seed, u64::from(addr) | SALT_FADE, 0);
        for l in 0..range.count {
            let leg = LegIx(range.first.0 + l);
            let (Some(ls), Some(le)) = (leg_start_ns(truth, leg), leg_end_ns(truth, leg)) else {
                continue;
            };
            stats.legs += 1;
            let (lo, hi) = (ls.max(from_ns), le.min(to_ns.saturating_sub(1)));
            if lo > hi {
                continue;
            }
            let (Some(d0), Some(d1)) =
                (lo.checked_sub(site.epoch_ns), hi.checked_sub(site.epoch_ns))
            else {
                return Err(SimError::BadSite("epoch"));
            };
            let (k0, k1) = (d0.div_euclid(p_ns), d1.div_euclid(p_ns));
            scan_lo = scan_lo.min(k0);
            scan_hi = scan_hi.max(k1);
            for k in k0..=k1 {
                stats.crossings += 1;
                let start = scan_start_ns(site, k);
                let guess = start.saturating_add(p_ns / 2).clamp(ls, le);
                let (t, pos) = match solve_crossing(truth, addr, site, &frame, start, guess) {
                    Solve::NoTruth => {
                        stats.no_truth += 1;
                        continue;
                    }
                    Solve::Unsolved => {
                        stats.unsolved += 1;
                        continue;
                    }
                    Solve::At(t, p) => (t, p),
                };
                if t < from_ns || t >= to_ns {
                    continue;
                }
                let h = height_m(&pos);
                let (r_true, az_true) = polar_of(&frame, pos.lat, pos.lon, h);
                if r_true > site.coverage_range_m {
                    stats.out_of_range += 1;
                    continue;
                }
                let theta = central_angle(site.lat_deg, site.lon_deg, pos.lat, pos.lon);
                if !line_of_sight(site.height_m, h, theta, site.earth_k) {
                    stats.below_horizon += 1;
                    continue;
                }
                if rz.cone_elev_deg.is_some() || rz.terrain.is_some() {
                    let el = elevation_deg(site.height_m, h, theta, site.earth_k);
                    if blind(rz, el, az_true) {
                        stats.blind += 1;
                        continue;
                    }
                }
                stats.in_coverage += 1;
                let mut rng = Rng::from_stream(seed, u64::from(addr), k as u64);
                let mut det = rng.chance(prof.pd);
                let has_a = rng.chance(prof.pd_mode_a);
                let has_alt = rng.chance(prof.pd_alt);
                let (nr, na) = (rng.normal(), rng.normal());
                let false_hit = rng.chance(prof.false_rate);
                let (fa, fr) = (rng.unit(), rng.unit());
                let split_hit = rng.chance(prof.split_rate);
                let (s1, s2) = (rng.chance(0.5), rng.chance(0.5));
                if let Some(f) = &rz.fade {
                    let fade = fade_step(f, fading, &mut fade_rng);
                    fading = Some(fade);
                    det = !fade;
                }
                if let Some(pr) = &rz.pd_range {
                    let mut r2 = Rng::from_stream(seed, u64::from(addr) | SALT_PD_RANGE, k as u64);
                    let seen = r2.chance(pd_range_factor(pr, r_true, site.coverage_range_m));
                    det = det && seen;
                }
                if !det {
                    stats.missed += 1;
                    continue;
                }
                // Registration drift grows linearly from the site's epoch.
                let (drift_r, drift_az) = rz.drift.map_or((0.0, 0.0), |d| {
                    let hours = (t - site.epoch_ns) as f64 / 3.6e12;
                    (d.range_m_per_h * hours, d.az_deg_per_h * hours)
                });
                let mut range_m = r_true + (site.bias_range_m + drift_r) + prof.range_sigma_m * nr;
                if prof.range_quantum_m > 0.0 {
                    range_m = (range_m / prof.range_quantum_m).round() * prof.range_quantum_m;
                }
                let az_deg =
                    wrap360(az_true + (site.bias_az_deg + drift_az) + prof.az_sigma_deg * na);
                let alt_ft = match pos.alt_ft {
                    Some(a) if has_alt => quantise_alt(a, prof.alt_quantum_ft),
                    _ => NONE_ALT,
                };
                if !(range_m.is_finite() && az_deg.is_finite()) {
                    stats.non_finite += 1;
                    continue;
                }
                if cat048_rho(range_m).is_none() {
                    stats.range_unfit += 1;
                    continue;
                }
                let time_ns = if rz.time_jitter_s > 0.0 {
                    let mut rj = Rng::from_stream(seed, u64::from(addr) | SALT_JITTER, k as u64);
                    t.saturating_add((rz.time_jitter_s * 1.0e9 * rj.normal()).round() as i64)
                } else {
                    t
                };
                let base = Plot {
                    time_ns,
                    scan: k,
                    kind: KIND_TRUE,
                    range_m,
                    az_deg,
                    alt_ft,
                    mode_a: if has_a { mode_a } else { NONE_CODE },
                    addr: rep_addr,
                    garbled: false,
                    truth_addr: addr,
                    truth_range_m: r_true,
                    truth_az_deg: az_true,
                };
                rows.push(base);
                stats.detected += 1;
                if split_hit {
                    let sg = |b: bool| if b { 1.0 } else { -1.0 };
                    let range_m = range_m + sg(s1) * site.split_dr_m;
                    if cat048_rho(range_m).is_some() {
                        rows.push(Plot {
                            kind: KIND_SPLIT,
                            range_m,
                            az_deg: wrap360(az_deg + sg(s2) * site.split_daz_deg),
                            ..base
                        });
                        stats.split_plots += 1;
                    } else {
                        stats.range_unfit += 1;
                    }
                }
                if let Some(rf) = &rz.reflector {
                    let mut rg = Rng::from_stream(seed, u64::from(addr) | SALT_GHOST, k as u64);
                    let shown = rg.chance(rf.pd);
                    if let Some((gr, gaz)) = mirror_ghost(rf, range_m, az_deg) {
                        if shown && gr <= site.coverage_range_m {
                            rows.push(Plot {
                                time_ns: beam_time(site, start, gaz),
                                kind: KIND_GHOST,
                                range_m: gr,
                                az_deg: gaz,
                                truth_addr: NONE_ADDR,
                                truth_range_m: 0.0,
                                truth_az_deg: 0.0,
                                ..base
                            });
                            stats.ghost_plots += 1;
                        }
                    }
                }
                if let Some(ra) = &rz.ring_around {
                    let mut rr = Rng::from_stream(seed, u64::from(addr) | SALT_RING, k as u64);
                    let n = poisson(ring_mean(ra, range_m), &mut rr);
                    for _ in 0..n {
                        let off = (2.0 * rr.unit() - 1.0) * ra.spread_deg;
                        let az = wrap360(az_deg + off);
                        rows.push(Plot {
                            time_ns: beam_time(site, start, az),
                            kind: KIND_RING,
                            az_deg: az,
                            truth_addr: NONE_ADDR,
                            truth_range_m: 0.0,
                            truth_az_deg: 0.0,
                            ..base
                        });
                        stats.ring_plots += 1;
                    }
                }
                if false_hit {
                    // Uniform in area over the coverage disc, uniform in azimuth; the time is
                    // when the beam is at that azimuth in the same revolution.
                    let az = fa * 360.0;
                    let ft = beam_time(site, start, az);
                    rows.push(Plot {
                        time_ns: ft,
                        scan: k,
                        kind: KIND_FALSE,
                        range_m: site.coverage_range_m * fr.sqrt(),
                        az_deg: az,
                        alt_ft: NONE_ALT,
                        mode_a: NONE_CODE,
                        addr: NONE_ADDR,
                        garbled: false,
                        truth_addr: NONE_ADDR,
                        truth_range_m: 0.0,
                        truth_az_deg: 0.0,
                    });
                    stats.false_plots += 1;
                }
                if rows.len() > MAX_PLOTS {
                    return Err(SimError::TooManyPlots);
                }
            }
        }
    }
    if scan_lo <= scan_hi {
        clutter_plots(site, seed, (scan_lo, scan_hi), &mut rows, &mut stats);
    }
    if let (Some(f), true) = (&rz.fruit, scan_lo <= scan_hi) {
        fruit_plots(
            site,
            seed,
            f.mean_per_scan,
            (scan_lo, scan_hi),
            &codes,
            addrs.len(),
            &mut rows,
        );
        stats.fruit_plots = rows.iter().filter(|r| r.kind == KIND_FRUIT).count() as u64;
    }
    if let Some(g) = &rz.garble {
        garble_rows(g, seed, &mut rows, &mut stats, prof.alt_quantum_ft);
    }
    if rows.len() > MAX_PLOTS {
        return Err(SimError::TooManyPlots);
    }
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|&i| (rows.get(i).map_or(i64::MAX, |r| r.time_ns), i));
    let mut plots = Plots::default();
    for i in order {
        if let Some(r) = rows.get(i) {
            plots_push(&mut plots, r);
        }
    }
    debug_assert_eq!(plots_len(&plots), rows.len());
    Ok((plots, stats))
}

/// One cluster plot at (`x`, `y`) metres east and north of the radar, in revolution `k` starting
/// at `start`, if it is inside the coverage range.
fn clutter_plot(site: &RadarSite, start: i64, k: i64, x: f64, y: f64) -> Option<Plot> {
    let range = x.hypot(y);
    if !(range.is_finite() && range <= site.coverage_range_m) {
        return None;
    }
    let az = wrap360(x.atan2(y).to_degrees());
    Some(Plot {
        time_ns: beam_time(site, start, az),
        scan: k,
        kind: KIND_CLUTTER,
        range_m: range,
        az_deg: az,
        alt_ft: NONE_ALT,
        mode_a: NONE_CODE,
        addr: NONE_ADDR,
        garbled: false,
        truth_addr: NONE_ADDR,
        truth_range_m: 0.0,
        truth_az_deg: 0.0,
    })
}

/// FRUIT residual plots for revolutions `scans` (inclusive): per revolution a Poisson count of
/// plots at a range uniform over the coverage and an azimuth uniform over the turn, each with the
/// Mode A code of a random one of the `n_aircraft` aircraft (by rank, as assigned to the real
/// plots), no altitude and no address.
fn fruit_plots(
    site: &RadarSite,
    seed: u64,
    mean: f64,
    scans: (i64, i64),
    codes: &[u16],
    n_aircraft: usize,
    rows: &mut Vec<Plot>,
) {
    if n_aircraft == 0 {
        return;
    }
    for k in scans.0..=scans.1 {
        let start = scan_start_ns(site, k);
        let mut r = Rng::from_stream(seed, SALT_FRUIT, k as u64);
        for _ in 0..poisson(mean, &mut r) {
            let (az, range, pick) = (r.unit() * 360.0, r.unit() * site.coverage_range_m, r.unit());
            let rank = ((pick * n_aircraft as f64) as usize).min(n_aircraft - 1);
            rows.push(Plot {
                time_ns: beam_time(site, start, az),
                scan: k,
                kind: KIND_FRUIT,
                range_m: range,
                az_deg: az,
                alt_ft: NONE_ALT,
                mode_a: codes
                    .get(rank % codes.len().max(1))
                    .copied()
                    .unwrap_or(NONE_CODE),
                addr: NONE_ADDR,
                garbled: false,
                truth_addr: NONE_ADDR,
                truth_range_m: 0.0,
                truth_az_deg: 0.0,
            });
        }
    }
}

/// One kind of cluster: how many, how big, how often present and where they sit and move.
struct ClusterSpec {
    kind: u64,
    n: u32,
    mean_plots: f64,
    radius_m: f64,
    p_active: f64,
    /// Centres are uniform in area between these ranges of the radar, metres.
    centre_m: (f64, f64),
    /// Drift of the centres, metres per second east and north.
    wind_mps: (f64, f64),
}

/// Clutter clusters for revolutions `scans` (inclusive): ground, weather and anomalous
/// propagation. Each cluster has its centre drawn once (stream `SALT_CENTRE`, kind, index) and
/// its presence, count and scatter from a stream per (kind, index, revolution). A cluster's
/// drift is counted from the first of `scans`.
fn clutter_plots(
    site: &RadarSite,
    seed: u64,
    scans: (i64, i64),
    rows: &mut Vec<Plot>,
    stats: &mut SimStats,
) {
    let rz = &site.profile.realism;
    let mut specs: Vec<ClusterSpec> = Vec::new();
    if let Some(g) = &rz.ground {
        specs.push(ClusterSpec {
            kind: 1,
            n: g.clusters,
            mean_plots: g.mean_plots,
            radius_m: g.radius_m,
            p_active: 1.0,
            centre_m: (0.0, g.max_range_m),
            wind_mps: (0.0, 0.0),
        });
    }
    if let Some(w) = &rz.weather {
        specs.push(ClusterSpec {
            kind: 2,
            n: w.cells,
            mean_plots: w.mean_plots,
            radius_m: w.radius_m,
            p_active: 1.0,
            centre_m: (0.0, site.coverage_range_m),
            wind_mps: (w.wind_east_mps, w.wind_north_mps),
        });
    }
    if let Some(a) = &rz.anomalous {
        specs.push(ClusterSpec {
            kind: 3,
            n: a.patches,
            mean_plots: a.mean_plots,
            radius_m: a.radius_m,
            p_active: a.p_active,
            centre_m: (a.min_range_m, a.max_range_m),
            wind_mps: (0.0, 0.0),
        });
    }
    let first = scan_start_ns(site, scans.0);
    for sp in &specs {
        for idx in 0..u64::from(sp.n) {
            let mut c = Rng::from_stream(seed, SALT_CENTRE | sp.kind, idx);
            let (x0, y0) = annulus_point(sp.centre_m.0, sp.centre_m.1, &mut c);
            for k in scans.0..=scans.1 {
                let start = scan_start_ns(site, k);
                let dt_s = (start - first) as f64 * 1.0e-9;
                let (x, y) = (x0 + sp.wind_mps.0 * dt_s, y0 + sp.wind_mps.1 * dt_s);
                let mut r = Rng::from_stream(seed, SALT_CLUTTER | (sp.kind << 16) | idx, k as u64);
                let active = r.chance(sp.p_active);
                let count = poisson(sp.mean_plots, &mut r);
                for _ in 0..count {
                    let (n1, n2) = (r.normal(), r.normal());
                    if !active {
                        continue;
                    }
                    if let Some(p) =
                        clutter_plot(site, start, k, x + sp.radius_m * n1, y + sp.radius_m * n2)
                    {
                        rows.push(p);
                        stats.clutter_plots += 1;
                    }
                }
            }
        }
    }
}

/// Whether a true plot is a Mode A/C reply, the only kind that garbles: one without a Mode S
/// address always is, and a Mode S aircraft's reply is with the chance `mode_s_ac_share`
/// (drawn from the aircraft's own stream for the revolution).
fn mode_ac_reply(g: &crate::realism::Garble, seed: u64, r: &Plot) -> bool {
    r.addr == NONE_ADDR
        || Rng::from_stream(
            seed,
            u64::from(r.truth_addr) | SALT_GARBLE_MODE,
            r.scan as u64,
        )
        .chance(g.mode_s_ac_share)
}

/// Garbles Mode A/C plots whose reply overlaps another Mode A/C plot's in the same revolution: within
/// `dr_m` in range and `daz_deg` in azimuth (both inclusive). The chance is [`garble_chance`] for
/// the number of such neighbours; a garbled plot gets its Mode A code XORed with a nonzero 12-bit
/// mask, its altitude moved by one to five quanta up or down, and the garbled flag. Each plot
/// draws from its own stream (aircraft, revolution), so a plot's draws do not depend on others.
fn garble_rows(
    g: &crate::realism::Garble,
    seed: u64,
    rows: &mut [Plot],
    stats: &mut SimStats,
    alt_quantum_ft: i32,
) {
    // (scan, azimuth, range, row) of every true plot, in revolution then azimuth order.
    let mut ord: Vec<(i64, f64, f64, usize)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.kind == KIND_TRUE && mode_ac_reply(g, seed, r))
        .map(|(i, r)| (r.scan, r.az_deg, r.range_m, i))
        .collect();
    ord.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(oa_math::cmp_canon_f64(a.1, b.1))
            .then(a.3.cmp(&b.3))
    });
    let mut neighbours = vec![0u32; rows.len()];
    let mut lo = 0;
    while lo < ord.len() {
        let scan = ord.get(lo).map_or(0, |o| o.0);
        let hi = lo
            + ord
                .get(lo..)
                .map_or(0, |t| t.iter().take_while(|o| o.0 == scan).count());
        let grp = ord.get(lo..hi).unwrap_or(&[]);
        let m = grp.len();
        for (gi, me) in grp.iter().enumerate() {
            let mut n = 0u32;
            // Forward round the circle while the azimuth offset stays inside the window, then
            // backward; a neighbour is on one side only because the window is at most 90 degrees.
            for forward in [true, false] {
                for step in 1..m {
                    let j = if forward {
                        (gi + step) % m
                    } else {
                        (gi + m - step) % m
                    };
                    let Some(o) = grp.get(j) else { break };
                    let passed_end = if forward { j < gi } else { j > gi };
                    let mut d = if forward { o.1 - me.1 } else { me.1 - o.1 };
                    if passed_end {
                        d += 360.0;
                    }
                    if d > g.daz_deg {
                        break;
                    }
                    n += u32::from((o.2 - me.2).abs() <= g.dr_m);
                }
            }
            if let Some(c) = neighbours.get_mut(me.3) {
                *c = n;
            }
        }
        lo = hi;
    }
    for &(_, _, _, i) in &ord {
        let n = neighbours.get(i).copied().unwrap_or(0);
        let Some(r) = rows.get_mut(i) else { continue };
        let mut rng = Rng::from_stream(seed, u64::from(r.truth_addr) | SALT_GARBLE, r.scan as u64);
        let hit = rng.chance(garble_chance(g, n));
        let mask = 1 + (rng.next_u64() % 0o7777) as u16;
        let up = rng.chance(0.5);
        let steps = 1 + (rng.next_u64() % 5) as i32;
        if !hit {
            continue;
        }
        r.garbled = true;
        stats.garbled_plots += 1;
        if r.mode_a != NONE_CODE {
            r.mode_a ^= mask;
        }
        if r.alt_ft != NONE_ALT {
            let d = steps.saturating_mul(alt_quantum_ft);
            r.alt_ft = if up {
                r.alt_ft.saturating_add(d)
            } else {
                r.alt_ft.saturating_sub(d)
            };
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use oa_adsb::{reports_push, Reports, ROW_EMPTY};
    use oa_truth::{build_truth, DEFAULT_CONFIG};

    const T0: i64 = 1_700_000_000_000_000_000;

    /// One aircraft at (`lat`, 10 degrees east) moving east at 100 m/s, a report a second.
    fn truth_at_lat(lat: f64) -> Truth {
        let mut r = Reports::default();
        for k in 0..60i64 {
            let (la, lo) =
                crate::geom::offset_geodesic_deg(lat, 10.0, 100.0 * k as f64, 0.0).unwrap();
            let mut row = ROW_EMPTY;
            row.icao = 0xd00001;
            row.time_ns = T0 + k * 1_000_000_000;
            row.lat_e7 = (la * 1e7).round() as i32;
            row.lon_e7 = (lo * 1e7).round() as i32;
            row.baro_alt_ft = 30_000;
            row.nic = 8;
            row.nac_p = 10;
            row.sil = 3;
            row.version = 2;
            reports_push(&mut r, &row);
        }
        build_truth(&r, &DEFAULT_CONFIG).unwrap().0
    }

    // REQ: OA-SIM-030
    #[test]
    fn the_truth_position_near_the_pole_is_kept_at_whole_and_fractional_milliseconds() {
        for lat in [45.0, 89.95] {
            let truth = truth_at_lat(lat);
            let whole = T0 + 20_000_000_000;
            let p0 = truth_pos(&truth, 0xd00001, whole).unwrap();
            // The whole-millisecond time is the truth position, untouched by any offset.
            let q = truth_pos(&truth, 0xd00001, whole + 1).unwrap();
            // 1 ns at 100 m/s is 1e-7 m: the fractional position is the same to well under a
            // millimetre, and finite.
            let (d, _) = crate::geom::polar_of(
                &crate::geom::frame_at(p0.lat, p0.lon, 0.0),
                q.lat,
                q.lon,
                0.0,
            );
            assert!(d < 1e-3, "lat {lat}: {d}");
            let half = truth_pos(&truth, 0xd00001, whole + 500_000).unwrap();
            let (d, _) = crate::geom::polar_of(
                &crate::geom::frame_at(p0.lat, p0.lon, 0.0),
                half.lat,
                half.lon,
                0.0,
            );
            // 0.5 ms at 100 m/s is 5 cm.
            assert!((d - 0.05).abs() < 0.005, "lat {lat}: {d}");
        }
    }
}
