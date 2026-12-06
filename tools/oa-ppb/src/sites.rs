//! Each radar's site, scan period, scan epoch and the registration STARS applied. Shell (B1).

use crate::plane::PlaneMap;
use crate::reader::{Calib, Capture, NM_M};
use oa_track::radar::{polar_of, radar_geom, RadarSite, FT_M, NONE_ALT};

/// Antenna height above the ellipsoid given to every site, metres. The header does not give it.
pub const ANTENNA_HEIGHT_M: f64 = 30.0;
/// Range and azimuth sigma given to every site: the network profile's own values
/// (`crates/oa-track/tests/network_world`, 70 m and 0.08 degrees).
pub const SIGMA_RANGE_M: f64 = 70.0;
pub const SIGMA_AZ_DEG: f64 = 0.08;
const NS: f64 = 1e9;
/// Most plots a period search reads in one stage.
const SEARCH_PLOTS: usize = 20_000;
/// Smallest and largest scan period searched, seconds.
const PERIOD_MIN_S: f64 = 3.0;
const PERIOD_MAX_S: f64 = 13.0;
/// A site needs at least this many plots for a period to be fitted.
pub const MIN_PLOTS_FOR_FIT: usize = 200;

/// What the file says about one radar. Plain data (A1).
#[derive(Debug, Clone, PartialEq)]
pub struct SiteFit {
    pub name: String,
    pub site: RadarSite,
    pub plots: usize,
    /// Fitted period, seconds, and the coherence of the fit (1 is a perfect period).
    pub period_s: f64,
    pub coherence: f64,
    /// Registration STARS applied to this radar's reports (plane position against the raw
    /// report), with how many plots it was taken over; the median, not the mean.
    pub calib: Calib,
    pub calib_n: usize,
}

/// Coherence of the scan phase `(t - t0) / period - az / 360` over the samples, and its mean
/// angle in turns.
fn coherence(t0: f64, samples: &[(f64, f64)], period_s: f64) -> (f64, f64) {
    let (mut c, mut s) = (0.0f64, 0.0f64);
    for (t, az) in samples {
        let ph = ((t - t0) / period_s - az / 360.0) * std::f64::consts::TAU;
        c += ph.cos();
        s += ph.sin();
    }
    let n = samples.len().max(1) as f64;
    (c.hypot(s) / n, s.atan2(c) / std::f64::consts::TAU)
}

fn stride(v: &[(f64, f64)], max: usize) -> Vec<(f64, f64)> {
    let step = v.len().div_ceil(max).max(1);
    v.iter().step_by(step).copied().collect()
}

fn best_period(t0: f64, v: &[(f64, f64)], lo: f64, hi: f64, step: f64) -> (f64, f64) {
    let mut best = (0.0, lo);
    let n = ((hi - lo) / step).ceil() as usize;
    for i in 0..=n {
        let p = lo + step * i as f64;
        let (r, _) = coherence(t0, v, p);
        if r > best.0 {
            best = (r, p);
        }
    }
    best
}

/// Scan period and epoch from `(time s, azimuth deg)` samples in time order: a coarse search over
/// the first ten minutes, then finer ones over the first hour and the whole span, each narrowing
/// around the last. Returns `(period s, epoch s, coherence)`; the epoch is a north crossing.
pub fn fit_scan(v: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    let t0 = v.first()?.0;
    let last = v.last()?.0;
    let upto = |sec: f64| -> Vec<(f64, f64)> {
        stride(
            &v.iter()
                .take_while(|(t, _)| *t - t0 <= sec)
                .copied()
                .collect::<Vec<_>>(),
            SEARCH_PLOTS,
        )
    };
    let (_, p1) = best_period(t0, &upto(600.0), PERIOD_MIN_S, PERIOD_MAX_S, 0.01);
    let (_, p2) = best_period(t0, &upto(3600.0), p1 - 0.012, p1 + 0.012, 0.001);
    let all = stride(v, SEARCH_PLOTS);
    let p3 = if last - t0 > 3600.0 {
        best_period(t0, &all, p2 - 0.0012, p2 + 0.0012, 0.0001).1
    } else {
        p2
    };
    let (r, turns) = coherence(t0, &all, p3);
    Some((p3, t0 + turns * p3, r))
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

/// Fits every radar (not the ADS-B sensors) of a capture. The sensor id of a site is its header
/// index plus one.
pub fn fit_sites(cap: &Capture, map: &PlaneMap) -> Vec<SiteFit> {
    let mut out = Vec::new();
    for (i, sensor) in cap.header.sensors.iter().enumerate() {
        if cap.ads_sites.contains(&i) {
            continue;
        }
        let (lat, lon) = map.to_geodetic(sensor.x_nm, sensor.y_nm);
        let mine: Vec<&crate::reader::PpbPlot> = cap
            .plots
            .iter()
            .filter(|p| usize::from(p.site) == i)
            .collect();
        let mut v: Vec<(f64, f64)> = mine
            .iter()
            .map(|p| {
                (
                    p.time_ns as f64 / NS,
                    f64::from(p.acp) * 360.0 / crate::reader::ACP_COUNTS,
                )
            })
            .collect();
        v.sort_by(|a, b| oa_math::cmp_canon_f64(a.0, b.0));
        let (period_s, epoch_s, coh) = if mine.len() >= MIN_PLOTS_FOR_FIT {
            fit_scan(&v).unwrap_or((12.0, 0.0, 0.0))
        } else {
            (12.0, 0.0, 0.0)
        };
        let site = RadarSite {
            lat_deg: lat,
            lon_deg: lon,
            height_m: ANTENNA_HEIGHT_M,
            sigma_range_m: SIGMA_RANGE_M,
            sigma_az_deg: SIGMA_AZ_DEG,
            range_quantum_m: 0.0,
            alt_quantum_ft: 100,
            period_ns: (period_s * NS).round() as i64,
            epoch_ns: (epoch_s * NS).round() as i64,
            sensor: u16::try_from(i + 1).unwrap_or(u16::MAX),
        };
        let g = radar_geom(&site);
        let step = mine.len().div_ceil(40_000).max(1);
        let (mut daz, mut drg) = (Vec::new(), Vec::new());
        for p in mine.iter().step_by(step) {
            if p.x_nm == 0.0 && p.y_nm == 0.0 {
                continue;
            }
            let (la, lo) = map.to_geodetic(f64::from(p.x_nm), f64::from(p.y_nm));
            let h = if p.alt_ft == NONE_ALT {
                0.0
            } else {
                f64::from(p.alt_ft) * FT_M
            };
            let (rho, az) = polar_of(&g, la, lo, h);
            let raw_az = f64::from(p.acp) * 360.0 / crate::reader::ACP_COUNTS;
            daz.push((az - raw_az + 540.0).rem_euclid(360.0) - 180.0);
            if p.alt_ft != NONE_ALT {
                drg.push(rho - p.range_nm * NM_M);
            }
        }
        let calib_n = daz.len();
        out.push(SiteFit {
            name: sensor.name.clone(),
            site,
            plots: mine.len(),
            period_s,
            coherence: coh,
            calib: Calib {
                range_m: median(&mut drg),
                az_deg: median(&mut daz),
                time_s: 0.0,
            },
            calib_n,
        });
    }
    out
}
