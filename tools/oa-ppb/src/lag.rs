//! The time lag of each radar against the raw ADS-B reports, measured without the tracker.
//! Shell (B1): for each radar plot that carries a discrete Mode 3/A code, the one ADS-B aircraft
//! that reports that code, within 1 NM and 300 ft of the plot at the plot's time, is found; its
//! reports either side of the plot are interpolated to the plot's time, and the plot's offset
//! from that position along the aircraft's track is the lag in metres, and divided by its speed
//! the lag in seconds (negative: the plot is behind the ADS-B position).

use crate::reader::{AdsReport, Capture, NM_M};
use crate::sites::SiteFit;
use oa_track::radar::{polar_to_geodetic, radar_geom, FT_M, NONE_ALT, NONE_CODE};
use std::collections::BTreeMap;

const NS: f64 = 1e9;
/// The ADS-B reports either side of a plot must be no further apart than this, seconds.
const BRACKET_MAX_S: f64 = 6.0;
/// The plot must lie within this distance of the interpolated report, metres (1 NM).
const MATCH_M: f64 = NM_M;
/// And within this much of its altitude, feet.
const MATCH_ALT_FT: f64 = 300.0;
/// Slower aircraft have no track direction to read the lag along, metres per second.
const MIN_SPEED_MPS: f64 = 50.0;
/// Metres per degree of latitude.
const M_PER_DEG: f64 = 111_320.0;

/// One matched plot: its offset from the ADS-B position at its time. Plain data (A1).
#[derive(Debug, Clone, Copy)]
pub struct LagSample {
    pub radar: usize,
    pub hour: i64,
    /// Offset along the track, metres (negative: behind).
    pub along_m: f64,
    pub across_m: f64,
    /// Offset along the line from the radar, metres, and across it.
    pub radial_m: f64,
    pub cross_m: f64,
    pub speed_mps: f64,
}

impl LagSample {
    pub fn lag_s(&self) -> f64 {
        self.along_m / self.speed_mps
    }
}

fn ads_by_aircraft(ads: &[AdsReport]) -> BTreeMap<u32, Vec<&AdsReport>> {
    let mut m: BTreeMap<u32, Vec<&AdsReport>> = BTreeMap::new();
    for a in ads {
        m.entry(a.icao).or_default().push(a);
    }
    for v in m.values_mut() {
        v.sort_by_key(|a| a.time_ns);
    }
    m
}

/// The aircraft that report each discrete code.
fn by_code(by: &BTreeMap<u32, Vec<&AdsReport>>) -> BTreeMap<u16, Vec<u32>> {
    let mut m: BTreeMap<u16, Vec<u32>> = BTreeMap::new();
    for (icao, v) in by {
        let mut codes: Vec<u16> = v
            .iter()
            .filter(|a| {
                a.mode_a != NONE_CODE && oa_track::code_conflict::code_is_discrete(a.mode_a)
            })
            .map(|a| a.mode_a)
            .collect();
        codes.sort_unstable();
        codes.dedup();
        for c in codes {
            m.entry(c).or_default().push(*icao);
        }
    }
    m
}

/// The two reports of the aircraft either side of `t_ns`, close enough together.
fn bracket<'a>(v: &[&'a AdsReport], t_ns: i64) -> Option<(&'a AdsReport, &'a AdsReport)> {
    let i = v.partition_point(|a| a.time_ns <= t_ns);
    let (a, b) = (v.get(i.checked_sub(1)?)?, v.get(i)?);
    (((b.time_ns - a.time_ns) as f64) / NS <= BRACKET_MAX_S && b.time_ns > a.time_ns)
        .then_some((*a, *b))
}

/// Every plot matched to one ADS-B aircraft, with its offset.
pub fn lag_samples(cap: &Capture, fits: &[SiteFit]) -> Vec<LagSample> {
    let by = ads_by_aircraft(&cap.ads);
    let codes = by_code(&by);
    let geoms: Vec<_> = fits.iter().map(|f| radar_geom(&f.site)).collect();
    let ids: BTreeMap<u16, usize> = fits
        .iter()
        .enumerate()
        .map(|(i, f)| (f.site.sensor, i))
        .collect();
    let mut out = Vec::new();
    for p in &cap.plots {
        if p.mode_a == NONE_CODE || !oa_track::code_conflict::code_is_discrete(p.mode_a) {
            continue;
        }
        let Some(&ri) = ids.get(&(u16::from(p.site) + 1)) else {
            continue;
        };
        let Some(cands) = codes.get(&p.mode_a) else {
            continue;
        };
        let (Some(g), Some(fit)) = (geoms.get(ri), fits.get(ri)) else {
            continue;
        };
        let az = f64::from(p.acp) * 360.0 / crate::reader::ACP_COUNTS;
        let mut hit: Option<(f64, &AdsReport, &AdsReport)> = None;
        let mut n_hit = 0usize;
        for icao in cands {
            let Some(v) = by.get(icao) else { continue };
            let Some((a, b)) = bracket(v, p.time_ns) else {
                continue;
            };
            let w = (p.time_ns - a.time_ns) as f64 / (b.time_ns - a.time_ns) as f64;
            let alt = f64::from(a.alt_ft) + w * f64::from(b.alt_ft - a.alt_ft);
            if p.alt_ft != NONE_ALT && (alt - f64::from(p.alt_ft)).abs() > MATCH_ALT_FT {
                continue;
            }
            let h = if p.alt_ft == NONE_ALT {
                alt * FT_M
            } else {
                f64::from(p.alt_ft) * FT_M
            };
            let Ok(geo) = polar_to_geodetic(g, p.range_nm * NM_M, az, h) else {
                continue;
            };
            let (lat, lon) = (
                a.lat_deg + w * (b.lat_deg - a.lat_deg),
                a.lon_deg + w * (b.lon_deg - a.lon_deg),
            );
            let kx = M_PER_DEG * lat.to_radians().cos();
            let d = ((geo.lon_deg - lon) * kx).hypot((geo.lat_deg - lat) * M_PER_DEG);
            if d <= MATCH_M {
                n_hit += 1;
                hit = Some((d, a, b));
            }
        }
        let (Some((_, a, b)), 1) = (hit, n_hit) else {
            continue;
        };
        let w = (p.time_ns - a.time_ns) as f64 / (b.time_ns - a.time_ns) as f64;
        let (lat, lon) = (
            a.lat_deg + w * (b.lat_deg - a.lat_deg),
            a.lon_deg + w * (b.lon_deg - a.lon_deg),
        );
        let kx = M_PER_DEG * lat.to_radians().cos();
        let dt = (b.time_ns - a.time_ns) as f64 / NS;
        let (vx, vy) = (
            (b.lon_deg - a.lon_deg) * kx / dt,
            (b.lat_deg - a.lat_deg) * M_PER_DEG / dt,
        );
        let speed = vx.hypot(vy);
        if speed < MIN_SPEED_MPS {
            continue;
        }
        let h = f64::from(a.alt_ft) * FT_M;
        let Ok(geo) = polar_to_geodetic(g, p.range_nm * NM_M, az, h) else {
            continue;
        };
        let (ox, oy) = ((geo.lon_deg - lon) * kx, (geo.lat_deg - lat) * M_PER_DEG);
        let (ux, uy) = (vx / speed, vy / speed);
        let (sx, sy) = (
            (lon - fit.site.lon_deg) * kx,
            (lat - fit.site.lat_deg) * M_PER_DEG,
        );
        let rng = sx.hypot(sy).max(1.0);
        let (rx, ry) = (sx / rng, sy / rng);
        out.push(LagSample {
            radar: ri,
            hour: p.time_ns.div_euclid(3_600_000_000_000),
            along_m: ox * ux + oy * uy,
            across_m: -ox * uy + oy * ux,
            radial_m: ox * rx + oy * ry,
            cross_m: -ox * ry + oy * rx,
            speed_mps: speed,
        });
    }
    out
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64) * q) as usize)
        .or(v.last())
        .copied()
        .unwrap_or(f64::NAN)
}

/// The report: per radar, then per radar and hour.
pub fn lag_report(samples: &[LagSample], fits: &[SiteFit]) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let mut groups: BTreeMap<(usize, Option<i64>), Vec<&LagSample>> = BTreeMap::new();
    for x in samples {
        groups.entry((x.radar, None)).or_default().push(x);
        groups.entry((x.radar, Some(x.hour))).or_default().push(x);
    }
    let _ = writeln!(
        s,
        "plot lag against raw ADS-B (plot matched to the one aircraft with its discrete code within 1 NM and 300 ft; lag = along-track offset / speed, negative = plot behind):"
    );
    for ((radar, hour), v) in &groups {
        if v.len() < 30 {
            continue;
        }
        let name = fits.get(*radar).map_or("?", |f| f.name.as_str());
        let mut lag: Vec<f64> = v.iter().map(|x| x.lag_s()).collect();
        let mut along: Vec<f64> = v.iter().map(|x| x.along_m).collect();
        let n = v.len() as f64;
        let mean = lag.iter().sum::<f64>() / n;
        let sd = (lag.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt();
        let rad = v.iter().map(|x| x.radial_m).sum::<f64>() / n;
        let cro = v.iter().map(|x| x.cross_m).sum::<f64>() / n;
        let acr = v.iter().map(|x| x.across_m).sum::<f64>() / n;
        let when = hour.map_or("all".to_owned(), |h| {
            format!("{:02}Z day {}", h.rem_euclid(24), h.div_euclid(24))
        });
        let _ = writeln!(
            s,
            "  {name:>4} {when:>14}: n {:6}  lag s median {:6.2} mean {:6.2} sd {:5.2} p10 {:6.2} p90 {:6.2}  along m median {:6.0}  across-track mean {:5.0} m  radial mean {:5.0} m cross mean {:5.0} m",
            v.len(),
            pct(&mut lag, 0.5),
            mean,
            sd,
            pct(&mut lag, 0.1),
            pct(&mut lag, 0.9),
            pct(&mut along, 0.5),
            acr,
            rad,
            cro
        );
    }
    s
}
