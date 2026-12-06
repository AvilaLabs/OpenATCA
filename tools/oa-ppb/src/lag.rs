//! The time lag of each radar against the raw ADS-B reports, measured without the tracker.
//! Shell (B1): for each radar plot that carries a discrete Mode 3/A code, the one ADS-B aircraft
//! that reports that code, within 1 NM and 300 ft of the plot at the plot's time, is found; its
//! reports either side of the plot are interpolated to the plot's time, and the plot's offset
//! from that position along the aircraft's track is the lag in metres, and divided by its speed
//! the lag in seconds (negative: the plot is behind the ADS-B position).

use crate::reader::{AdsReport, Capture, NM_M};
use crate::sites::SiteFit;
use oa_track::radar::{
    plot_convert, polar_to_geodetic, radar_geom, RadarPlot, FT_M, NONE_ALT, NONE_CODE, NO_BIAS,
};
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
    /// The offset (east, north), the velocity, the unit vector away from the radar, the slant
    /// range, and the plot covariance the fusion uses (east-east, east-north, north-north).
    pub off: [f64; 2],
    pub vel: [f64; 2],
    pub radial: [f64; 2],
    pub range_m: f64,
    pub cov: [f64; 3],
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
        let plot = RadarPlot {
            time_ns: p.time_ns,
            range_m: p.range_nm * NM_M,
            az_deg: az,
            alt_ft: p.alt_ft,
            addr: oa_track::NO_ADDR,
            label: oa_track::NO_ADDR,
            mode_a: p.mode_a,
        };
        let Ok(conv) = plot_convert(
            g,
            &fit.site,
            &plot,
            &NO_BIAS,
            Some((h, 1.0)),
            oa_track::NO_ADDR,
        ) else {
            continue;
        };
        let cov = conv.m.pos_cov_m2.map(f64::from);
        out.push(LagSample {
            radar: ri,
            off: [ox, oy],
            vel: [vx, vy],
            radial: [rx, ry],
            range_m: p.range_nm * NM_M,
            cov,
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
    v.sort_by(|a, b| oa_math::cmp_canon_f64(*a, *b));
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

/// What a least-squares fit of one radar's offsets to a range bias, an azimuth bias and a time
/// offset leaves. Plain data (A1).
#[derive(Debug, Clone, Copy)]
pub struct BiasFit {
    pub n: usize,
    pub range_m: f64,
    pub az_deg: f64,
    pub time_s: f64,
    /// Mean of the offset's chi-square (2 degrees of freedom) before and after the fit, and the
    /// share of them within 5.99 (the 95 % point).
    pub chi2_raw: f64,
    pub chi2_fit: f64,
    pub within_raw: f64,
    pub within_fit: f64,
}

fn chi2(o: [f64; 2], c: [f64; 3]) -> f64 {
    let det = c[0] * c[2] - c[1] * c[1];
    if det <= 0.0 {
        return f64::NAN;
    }
    (o[0] * o[0] * c[2] - 2.0 * o[0] * o[1] * c[1] + o[1] * o[1] * c[0]) / det
}

// The indices run over fixed 3x3 and 3x2 arrays, so none is out of range.
#[allow(clippy::indexing_slicing)]
fn solve3(a: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(a);
    if d.abs() < 1e-12 {
        return None;
    }
    let mut x = [0.0; 3];
    for (k, xk) in x.iter_mut().enumerate() {
        let mut m = a;
        for (i, row) in m.iter_mut().enumerate() {
            row[k] = b[i];
        }
        *xk = det(m) / d;
    }
    Some(x)
}

/// Weighted least squares of `off = range * radial + azimuth * (pi/180) * range_m * across + time * vel`
/// over the samples, each weighted by the inverse of its own covariance.
#[allow(clippy::indexing_slicing)]
pub fn bias_fit(v: &[&LagSample]) -> Option<BiasFit> {
    let (mut a, mut b) = ([[0.0f64; 3]; 3], [0.0f64; 3]);
    for x in v {
        let c = x.cov;
        let det = c[0] * c[2] - c[1] * c[1];
        if det <= 0.0 {
            continue;
        }
        let w = [[c[2] / det, -c[1] / det], [-c[1] / det, c[0] / det]];
        let across = [-x.radial[1], x.radial[0]];
        let k = x.range_m * std::f64::consts::PI / 180.0;
        let h = [
            [x.radial[0], across[0] * k, x.vel[0]],
            [x.radial[1], across[1] * k, x.vel[1]],
        ];
        for i in 0..3 {
            for j in 0..3 {
                for p in 0..2 {
                    for q in 0..2 {
                        a[i][j] += h[p][i] * w[p][q] * h[q][j];
                    }
                }
            }
            for p in 0..2 {
                for q in 0..2 {
                    b[i] += h[p][i] * w[p][q] * x.off[q];
                }
            }
        }
    }
    let th = solve3(a, b)?;
    let (mut r0, mut r1, mut w0, mut w1, mut n) = (0.0, 0.0, 0usize, 0usize, 0usize);
    for x in v {
        let across = [-x.radial[1], x.radial[0]];
        let k = x.range_m * std::f64::consts::PI / 180.0;
        let fit = [
            x.radial[0] * th[0] + across[0] * k * th[1] + x.vel[0] * th[2],
            x.radial[1] * th[0] + across[1] * k * th[1] + x.vel[1] * th[2],
        ];
        let c0 = chi2(x.off, x.cov);
        let c1 = chi2([x.off[0] - fit[0], x.off[1] - fit[1]], x.cov);
        if c0.is_nan() || c1.is_nan() {
            continue;
        }
        n += 1;
        r0 += c0;
        r1 += c1;
        w0 += usize::from(c0 <= 5.99);
        w1 += usize::from(c1 <= 5.99);
    }
    let nf = n.max(1) as f64;
    Some(BiasFit {
        n,
        range_m: th[0],
        az_deg: th[1],
        time_s: th[2],
        chi2_raw: r0 / nf,
        chi2_fit: r1 / nf,
        within_raw: w0 as f64 / nf,
        within_fit: w1 as f64 / nf,
    })
}

/// The fit of each radar, and of each radar and hour.
pub fn bias_report(samples: &[LagSample], fits: &[SiteFit]) -> String {
    use std::fmt::Write;
    let mut s = String::from(
        "least-squares fit of each radar's plot offsets to a range bias, an azimuth bias and a time offset; chi-square of the offset against the plot covariance the fusion uses (2 degrees of freedom: mean 2, 95 % under 5.99 if the noise model is right):\n",
    );
    let mut groups: BTreeMap<(usize, Option<i64>), Vec<&LagSample>> = BTreeMap::new();
    for x in samples {
        groups.entry((x.radar, None)).or_default().push(x);
        groups.entry((x.radar, Some(x.hour))).or_default().push(x);
    }
    for ((radar, hour), v) in &groups {
        if v.len() < 30 {
            continue;
        }
        let Some(f) = bias_fit(v) else { continue };
        let name = fits.get(*radar).map_or("?", |f| f.name.as_str());
        let when = hour.map_or("all".to_owned(), |h| {
            format!("{:02}Z day {}", h.rem_euclid(24), h.div_euclid(24))
        });
        let _ = writeln!(
            s,
            "  {name:>4} {when:>14}: n {:6}  range {:7.1} m  azimuth {:7.4} deg  time {:6.2} s  |  chi2 mean {:7.2} -> {:6.2}, within 5.99 {:4.0}% -> {:4.0}%",
            f.n, f.range_m, f.az_deg, f.time_s, f.chi2_raw, f.chi2_fit, f.within_raw * 100.0, f.within_fit * 100.0
        );
    }
    s
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    /// A sample of an aircraft flying east at 100 m/s, due north of the radar at `range_m` (so
    /// the line from the radar is north), whose plot is `lag` seconds behind, with `radial_m`
    /// range bias and `across_m` of cross-range bias.
    fn sample(i: usize, lag: f64, radial_m: f64, across_m: f64) -> LagSample {
        let vel = [100.0, if i % 2 == 0 { 40.0 } else { -40.0 }];
        let radial = [0.0, 1.0];
        let across = [-radial[1], radial[0]];
        let off = [
            vel[0] * lag + across[0] * across_m + radial[0] * radial_m,
            vel[1] * lag + across[1] * across_m + radial[1] * radial_m,
        ];
        LagSample {
            radar: 0,
            hour: 0,
            along_m: lag * 107.7,
            across_m: 0.0,
            radial_m,
            cross_m: across_m,
            speed_mps: 107.7,
            off,
            vel,
            radial,
            range_m: 50_000.0,
            cov: [400.0, 0.0, 400.0],
        }
    }

    #[test]
    fn the_lag_in_seconds_is_the_along_track_offset_over_the_speed() {
        let s = sample(0, -1.5, 0.0, 0.0);
        assert!((s.lag_s() + 1.5).abs() < 1e-9);
    }

    #[test]
    fn the_percentile_takes_the_element_at_the_fraction_and_the_last_past_the_end() {
        let mut v = [4.0, 1.0, 3.0, 2.0];
        assert_eq!(pct(&mut v, 0.5), 3.0);
        assert_eq!(pct(&mut v, 0.0), 1.0);
        assert_eq!(pct(&mut v, 1.0), 4.0);
        assert!(pct(&mut [], 0.5).is_nan());
    }

    #[test]
    fn the_chi_square_of_an_offset_is_its_quadratic_form_and_nan_without_a_covariance() {
        assert!((chi2([20.0, 0.0], [400.0, 0.0, 400.0]) - 1.0).abs() < 1e-12);
        assert!((chi2([20.0, 20.0], [400.0, 0.0, 400.0]) - 2.0).abs() < 1e-12);
        // Correlated: the form (x^2 c - 2xy b + y^2 a) / det.
        let c = chi2([10.0, 10.0], [400.0, 200.0, 400.0]);
        assert!(
            (c - (100.0 * 400.0 * 2.0 - 2.0 * 100.0 * 200.0) / (160_000.0 - 40_000.0)).abs()
                < 1e-12
        );
        assert!(chi2([1.0, 1.0], [1.0, 1.0, 1.0]).is_nan());
        assert!(chi2([1.0, 1.0], [1.0, 2.0, 1.0]).is_nan());
    }

    #[test]
    fn a_three_by_three_system_is_solved_and_a_singular_one_is_refused() {
        let a = [[2.0, 0.0, 1.0], [0.0, 3.0, 0.0], [1.0, 0.0, 4.0]];
        let x = solve3(a, [5.0, 6.0, 9.0]).unwrap();
        assert!((x[0] - 11.0 / 7.0).abs() < 1e-12);
        assert!((x[1] - 2.0).abs() < 1e-12);
        assert!((x[2] - 13.0 / 7.0).abs() < 1e-12);
        assert!(solve3(
            [[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 1.0, 1.0]],
            [1.0, 2.0, 3.0]
        )
        .is_none());
    }

    #[test]
    fn the_fit_recovers_the_range_azimuth_and_time_offsets_that_made_the_samples() {
        // 130 m of range, 100 m of cross-range at 50 km (0.1146 degrees), 1.5 s behind.
        let v: Vec<LagSample> = (0..60).map(|i| sample(i, -1.5, 130.0, 100.0)).collect();
        let r: Vec<&LagSample> = v.iter().collect();
        let f = bias_fit(&r).unwrap();
        assert_eq!(f.n, 60);
        assert!((f.range_m - 130.0).abs() < 1e-6, "{}", f.range_m);
        assert!((f.az_deg - 100.0 / 50_000.0 * 180.0 / std::f64::consts::PI).abs() < 1e-6);
        assert!((f.time_s + 1.5).abs() < 1e-6, "{}", f.time_s);
        assert!(f.chi2_raw > 1.0 && f.chi2_fit < 1e-9);
        assert_eq!((f.within_fit, f.within_raw < 1.0), (1.0, true));
    }

    #[test]
    fn a_sample_without_a_covariance_is_left_out_and_samples_that_do_not_span_are_refused() {
        let mut v: Vec<LagSample> = (0..10).map(|i| sample(i, -1.0, 0.0, 0.0)).collect();
        v[0].cov = [1.0, 1.0, 1.0];
        let r: Vec<&LagSample> = v.iter().collect();
        assert_eq!(bias_fit(&r).unwrap().n, 9);
        // One sample cannot fix three unknowns.
        assert!(bias_fit(&r[..1]).is_none());
    }

    #[test]
    fn the_reports_name_a_radar_with_thirty_samples_and_leave_out_one_with_fewer() {
        let mk = |n| -> Vec<LagSample> { (0..n).map(|i| sample(i, -1.5, 0.0, 0.0)).collect() };
        let lag = lag_report(&mk(30), &[]);
        assert!(
            lag.contains("n     30") && lag.contains("median  -1.50"),
            "{lag}"
        );
        let bias = bias_report(&mk(30), &[]);
        assert!(
            bias.contains("n     30") && bias.contains("time  -1.50 s"),
            "{bias}"
        );
        assert!(!lag_report(&mk(29), &[]).contains("n     29"));
        assert!(!bias_report(&mk(29), &[]).contains("n     29"));
    }
}
