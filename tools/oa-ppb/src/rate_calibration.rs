//! How well the tracker's vertical rate and its stated standard deviation describe the rate the
//! ADS-B altitudes of the aircraft it holds give (row w4-21): the figures a range round a
//! track's rate (OA-CA-087) is chosen from. Shell (B1, B3): a measuring aid, not an output of the
//! engine. Aggregates only; no row of the file is quoted.

use crate::incident::{HOLD_ALT_FT, HOLD_RADIUS_M};
use crate::truth::{dist_m, Truth, NS};
use oa_track::radar::NONE_ALT;
use oa_track::{TrackOutput, O_HAS_ALT, O_TICK};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Edges of the bins of the tracker's standard deviation of the rate, feet per second: a track
/// is in the bin whose lower edge it exceeds and whose upper edge it does not.
const BINS: [(f64, f64); 4] = [(0.0, 5.0), (5.0, 10.0), (10.0, 15.0), (15.0, 20.0)];
/// Half-widths of the spans the truth rate is smoothed over, seconds: the first is the one the
/// choice is made on, the others show how much the choice depends on it.
const SPANS_S: [f64; 3] = [5.0, 3.0, 10.0];
/// The multiples of the standard deviation tried for the range, in the order printed.
const SIGMAS: [f64; 7] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0];
/// The fewest altitude reports a smoothed truth rate is made of.
const MIN_REPORTS: usize = 4;

/// The rate of the altitude reports of `reports` (time, feet) within `half_s` of `t_ns`, feet per
/// second: the least-squares slope. `None` when too few reports are there, or they do not cover
/// half of the span.
fn truth_rate_fps(reports: &[(i64, f64)], t_ns: i64, half_s: f64) -> Option<f64> {
    let half_ns = (half_s * NS as f64) as i64;
    let lo = reports.partition_point(|r| r.0 < t_ns - half_ns);
    let hi = reports.partition_point(|r| r.0 <= t_ns + half_ns);
    let part = reports.get(lo..hi)?;
    let (first, last) = (part.first()?, part.last()?);
    if part.len() < MIN_REPORTS || ((last.0 - first.0) as f64 / NS as f64) < half_s {
        return None;
    }
    let n = part.len() as f64;
    let mean_t = part
        .iter()
        .map(|r| (r.0 - t_ns) as f64 / NS as f64)
        .sum::<f64>()
        / n;
    let mean_z = part.iter().map(|r| r.1).sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for r in part {
        let dt = (r.0 - t_ns) as f64 / NS as f64 - mean_t;
        num += dt * (r.1 - mean_z);
        den += dt * dt;
    }
    (den > 0.0).then(|| num / den)
}

/// What one bin of one span counted.
#[derive(Debug, Clone, Copy, Default)]
struct Tally {
    n: u64,
    /// Truth rates within 1, 2 and 3 standard deviations of the tracker's rate.
    within: [u64; 3],
    /// Truth rates inside each of [`SIGMAS`] round the tracker's rate, widened to hold zero.
    ranges: [u64; SIGMAS.len()],
}

impl Tally {
    fn add(&mut self, rate_fps: f64, std_fps: f64, truth_fps: f64) {
        self.n += 1;
        for (k, slot) in self.within.iter_mut().enumerate() {
            *slot += u64::from((truth_fps - rate_fps).abs() <= (k + 1) as f64 * std_fps);
        }
        for (slot, sigmas) in self.ranges.iter_mut().zip(SIGMAS) {
            let lo = (rate_fps - sigmas * std_fps).min(0.0);
            let hi = (rate_fps + sigmas * std_fps).max(0.0);
            *slot += u64::from(truth_fps >= lo && truth_fps <= hi);
        }
    }
}

fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        "-".to_owned()
    } else {
        format!("{:.2}", 100.0 * part as f64 / whole as f64)
    }
}

/// The altitude reports of each aircraft of the truth, as `(time, feet)`.
fn altitude_reports(truth: &Truth) -> BTreeMap<u32, Vec<(i64, f64)>> {
    truth
        .aircraft()
        .map(|icao| {
            let list = truth
                .reports(icao)
                .iter()
                .filter(|r| r.alt_ft != NONE_ALT)
                .map(|r| (r.time_ns, f64::from(r.alt_ft)))
                .collect();
            (icao, list)
        })
        .collect()
}

/// The one aircraft of the truth the track at `at` (degrees, feet) holds: within the holding gate
/// of the incident replay, and the only aircraft in it (`None` when two are, or none).
fn held_aircraft(at: (f64, f64, f64), near: &[(u32, f64, f64, f64)]) -> Option<u32> {
    let mut found = None;
    for &(icao, lat, lon, alt) in near {
        if dist_m((at.0, at.1), (lat, lon)) <= HOLD_RADIUS_M && (alt - at.2).abs() <= HOLD_ALT_FT {
            if found.is_some() {
                return None;
            }
            found = Some(icao);
        }
    }
    found
}

/// The tallies of the tracks of `out`, one per span and bin, and the rows that held no single
/// aircraft or whose aircraft had no smoothed rate.
fn tally(out: &TrackOutput, truth: &Truth) -> (Vec<[Tally; BINS.len()]>, u64, u64) {
    let alts = altitude_reports(truth);
    let mut tallies = vec![[Tally::default(); BINS.len()]; SPANS_S.len()];
    let (mut ambiguous, mut no_truth) = (0u64, 0u64);
    let mut seconds: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (i, (t, flags)) in out.t_ns.iter().zip(&out.flags).enumerate() {
        if flags & O_TICK != 0 && flags & O_HAS_ALT != 0 && t.rem_euclid(NS) == 0 {
            seconds.entry(t.div_euclid(NS)).or_default().push(i);
        }
    }
    for (second, rows) in seconds {
        let t_ns = second * NS;
        let near: Vec<(u32, f64, f64, f64)> = truth
            .aircraft()
            .filter_map(|icao| {
                let p = truth.at(icao, t_ns)?;
                Some((icao, p.lat_deg, p.lon_deg, p.alt_ft?))
            })
            .collect();
        for i in rows {
            let (Some(&lat), Some(&lon), Some(&alt), Some(&rate), Some(&var)) = (
                out.lat_e7.get(i),
                out.lon_e7.get(i),
                out.alt_ft.get(i),
                out.vrate_fpm.get(i),
                out.vrate_var_fps2.get(i),
            ) else {
                continue;
            };
            let std_fps = f64::from(var).sqrt();
            let Some(bin) = BINS.iter().position(|b| std_fps > b.0 && std_fps <= b.1) else {
                continue;
            };
            let at = (f64::from(lat) / 1e7, f64::from(lon) / 1e7, f64::from(alt));
            let Some(icao) = held_aircraft(at, &near) else {
                ambiguous += 1;
                continue;
            };
            let reports = alts.get(&icao).map_or(&[][..], Vec::as_slice);
            for (k, half) in SPANS_S.iter().enumerate() {
                let Some(truth_fps) = truth_rate_fps(reports, t_ns, *half) else {
                    no_truth += u64::from(k == 0);
                    continue;
                };
                if let Some(slot) = tallies.get_mut(k).and_then(|t| t.get_mut(bin)) {
                    slot.add(f64::from(rate) / 60.0, std_fps, truth_fps);
                }
            }
        }
    }
    (tallies, ambiguous, no_truth)
}

/// The calibration table: for each span of the smoothed truth rate and each bin of the tracker's
/// standard deviation, the rows counted, the share of truth rates within 1, 2 and 3 standard
/// deviations of the tracker's rate, and the share inside the range of each multiple of the
/// standard deviation widened to hold zero.
pub fn calibration_lines(out: &TrackOutput, truth: &Truth) -> String {
    let (tallies, ambiguous, no_truth) = tally(out, truth);
    let mut text = format!(
        "rate calibration of the radar-only tracks against the ADS-B altitudes of the aircraft they hold ({ambiguous} rows held no single aircraft, {no_truth} had no smoothed truth rate)\n"
    );
    for (span, per_bin) in SPANS_S.iter().zip(&tallies) {
        let _ = writeln!(
            text,
            "truth rate: least squares over +-{span} s of altitude reports"
        );
        for (bin, t) in BINS.iter().zip(per_bin) {
            let ranges: Vec<String> = SIGMAS
                .iter()
                .zip(&t.ranges)
                .map(|(k, c)| format!("{k}s {}", percent(*c, t.n)))
                .collect();
            let _ = writeln!(
                text,
                "  sigma {}-{} ft/s: {} rows; within 1/2/3 sigma {}/{}/{} %; inside the range of K sigma, widened to hold zero (%): {}",
                bin.0,
                bin.1,
                t.n,
                percent(t.within[0], t.n),
                percent(t.within[1], t.n),
                percent(t.within[2], t.n),
                ranges.join(", ")
            );
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn climb(rate_fps: f64) -> Vec<(i64, f64)> {
        (0..30)
            .map(|s| (s * NS, 1_000.0 + rate_fps * s as f64))
            .collect()
    }

    #[test]
    fn a_steady_climb_gives_its_rate() {
        let r = truth_rate_fps(&climb(10.0), 15 * NS, 5.0).unwrap_or(f64::NAN);
        assert!((r - 10.0).abs() < 1e-9);
    }

    #[test]
    fn too_few_or_too_short_a_run_gives_none() {
        assert!(truth_rate_fps(&climb(10.0), 100 * NS, 5.0).is_none());
        let sparse: Vec<(i64, f64)> = vec![(10 * NS, 0.0), (19 * NS, 90.0)];
        assert!(truth_rate_fps(&sparse, 15 * NS, 5.0).is_none());
    }

    #[test]
    fn a_range_holds_zero_and_a_distant_truth_rate_is_outside() {
        let mut t = Tally::default();
        t.add(10.0, 2.0, 11.0);
        t.add(10.0, 2.0, 20.0);
        t.add(10.0, 2.0, 0.0);
        assert_eq!(t.n, 3);
        // Zero is inside every range by the widening; 20 ft/s is inside only from 5 sigma.
        assert_eq!(t.ranges[0], 2);
        assert_eq!(t.ranges[4], 3);
        assert_eq!(t.within, [1, 1, 1]);
    }
}
