//! Why a vertical rate is unknown to the conflict alert, and what each alert of an unknown rate was
//! given second by second (rows w4-21, w2-54). Shell (B1, B3, B7).
//!
//! `regional-scale-load --clip FILE --alert-dump DIR --alert-rates` writes beside the alert tables:
//! `rate_first.csv` (one row an alert: both aircraft at its first second in conflict),
//! `rate_pairs.csv` (one row a second for every alert whose first second had an unknown rate, while it
//! is shown: whether the engine had the pair in conflict, the horizontal loss interval, and what it
//! was given of each altitude and rate; and, with no start, a sample of the candidates of an unknown
//! rate the engine had no alert for), `rate_candidates.csv` (pair-seconds of candidates by the
//! age and the spacing of the reports, one second in ten) and `rate_deviation.csv` (aircraft-seconds
//! by the tracker's deviation, one second in ten). It only reads; nothing the session presents
//! changes. The first two name aircraft: they are working files of the run that made them, and only
//! the counts `tools/measure/alert_rates.py` takes from them are written down.

use crate::input::{EventKind, NormalizedEvent};
use crate::measure_access::RateRow;
use crate::surveillance::ObservedTrack;
use oa_ca::solve::{horizontal_span, Span};
use oa_ca::{CaConfig, CaTrack};
use oa_geo::aeqd::{frame_new, project, try_frame_from_true_velocity_at};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

const SECOND_NS: i64 = 1_000_000_000;
/// The candidates and the deviations are counted one second in this many.
const SAMPLE_S: i64 = 10;
/// A silence this long makes the next report the first of a new track, ms.
const NEW_TRACK_MS: i64 = 60_000;
/// One candidate pair in this many, by its addresses, is written when the engine had no alert for it.
const DECLINED_SHARE: u32 = 8;
/// How many different altitudes, all whole hundreds, make an aircraft one that reports in 100 ft.
const HUNDREDS_SEEN: usize = 5;

/// The edges of the ages of a report, seconds: up to 1, to 5, to 10, to 20, and older.
const AGE_EDGES_S: [f64; 4] = [1.0, 5.0, 10.0, 20.0];
const AGES: usize = AGE_EDGES_S.len() + 1;
/// The deviation of the tracker's rate: known, within what a range is trusted for, above it.
const STDS: usize = 3;

/// A pair by its older (or sparser) aircraft: both within 2 s, both within 10, one over 10.
const SPACINGS: usize = 3;

/// What the run heard of one aircraft.
#[derive(Clone, Debug)]
struct Aircraft {
    first_ms: i64,
    last_ms: i64,
    /// Between the two newest reports; none after a new track's first.
    gap_ms: Option<i64>,
    altitudes: [i32; HUNDREDS_SEEN],
    altitudes_n: usize,
    /// It reported an altitude that is no whole hundred.
    by_25: bool,
    /// Sampled seconds by age, newest report with a rate, first minute and deviation.
    cells: Vec<u32>,
}

impl Aircraft {
    fn new(ms: i64) -> Self {
        Self {
            first_ms: ms,
            last_ms: ms,
            gap_ms: None,
            altitudes: [0; HUNDREDS_SEEN],
            altitudes_n: 0,
            by_25: false,
            cells: Vec::new(),
        }
    }

    fn heard(&mut self, ms: i64, altitude_ft: Option<i32>) {
        if ms > self.last_ms {
            let gap = ms - self.last_ms;
            if gap > NEW_TRACK_MS {
                self.first_ms = ms;
                self.gap_ms = None;
            } else {
                self.gap_ms = Some(gap);
            }
            self.last_ms = ms;
        }
        if let Some(ft) = altitude_ft {
            self.by_25 |= ft % 100 != 0;
            let held = self.altitudes_n;
            if held < HUNDREDS_SEEN && !self.altitudes.iter().take(held).any(|&a| a == ft) {
                if let Some(slot) = self.altitudes.get_mut(held) {
                    *slot = ft;
                    self.altitudes_n += 1;
                }
            }
        }
    }

    fn steps(&self) -> &'static str {
        if self.by_25 {
            "25"
        } else if self.altitudes_n == HUNDREDS_SEEN {
            "100"
        } else {
            "not told"
        }
    }
}

fn age_class(age_s: f64) -> usize {
    AGE_EDGES_S.iter().filter(|&&edge| age_s > edge).count()
}

fn std_class(std_fps: f64) -> usize {
    use oa_track_core::params::RATE_KNOWN_MAX_STD_FPS;
    if std_fps <= RATE_KNOWN_MAX_STD_FPS {
        0
    } else if std_fps <= crate::surveillance::RATE_RANGE_MAX_STD_FPS {
        1
    } else {
        2
    }
}

/// The class of a pair from the larger of its two times, seconds; none when one is not known.
fn spacing_class(a: Option<f64>, b: Option<f64>) -> Option<usize> {
    let larger = a?.max(b?);
    Some(if larger <= 2.0 {
        0
    } else if larger <= 10.0 {
        1
    } else {
        2
    })
}

/// The horizontal part of a pair and its vertical limit, as the conflict alert works them out.
#[derive(Clone, Copy, Debug)]
struct Geometry {
    span: Option<Span>,
    v_eff_ft: f64,
}

/// `oa_ca`'s evaluation of the pair up to the vertical part, from its own functions, with the lower
/// address first as its tables have it. None when the chart refuses the pair.
fn geometry(cfg: &CaConfig, a: &CaTrack, b: &CaTrack) -> Option<Geometry> {
    let frame = frame_new(a.lat_deg, a.lon_deg);
    let (x, y) = project(&frame, b.lat_deg, b.lon_deg);
    let known = a.alt_ft.is_finite() && b.alt_ft.is_finite();
    let mid_alt = (f64::from(a.alt_ft) + f64::from(b.alt_ft)) / 2.0;
    let e7 = |p: f64, q: f64| ((p + q) / 2.0 * 1.0e7).round() as i32;
    let (h_m, v_ft) = oa_ca::pair_minima(
        cfg,
        e7(a.lat_deg, b.lat_deg),
        e7(a.lon_deg, b.lon_deg),
        known.then_some(mid_alt),
        (a.flags | b.flags) & oa_ca::F_SEP_INELIGIBLE != 0,
    );
    let poor = [a, b]
        .iter()
        .filter(|t| t.flags & (oa_ca::F_COAST | oa_ca::F_UNCERTAIN) != 0)
        .count();
    let velocity = |x: f64, y: f64, t: &CaTrack| {
        try_frame_from_true_velocity_at(
            &frame,
            x,
            y,
            f64::from(t.vel_east_mps),
            f64::from(t.vel_north_mps),
        )
    };
    let (va, vb) = (velocity(0.0, 0.0, a)?, velocity(x, y, b)?);
    Some(Geometry {
        span: horizontal_span(
            x,
            y,
            vb.0 - va.0,
            vb.1 - va.1,
            h_m + f64::from(a.r95_m) + f64::from(b.r95_m),
            cfg.look_ahead_ns as f64 / SECOND_NS as f64,
        ),
        v_eff_ft: v_ft + poor as f64 * oa_ca::COAST_V_ALLOWANCE_FT,
    })
}

/// Pair-seconds of one class of candidate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Candidates {
    seconds: u64,
    rate_unknown: u64,
}

/// The tables of one run. A7.2: cold struct.
pub struct RateDump {
    config: CaConfig,
    dir: PathBuf,
    pairs: BufWriter<fs::File>,
    /// The pair and the row of each alert's first second.
    first: Vec<(u32, u32, String)>,
    /// The alerts seen, and whether a rate was unknown at the first second.
    seen: BTreeMap<(u32, u32, i64), bool>,
    aircraft: BTreeMap<u32, Aircraft>,
    by_age: [Candidates; SPACINGS],
    by_gap: [Candidates; SPACINGS],
    /// Candidates with an aircraft whose last two reports the run did not hear.
    gap_not_told: u64,
}

/// A number, empty when it is not one.
fn number(value: f64) -> String {
    if value.is_finite() {
        value.to_string()
    } else {
        String::new()
    }
}

fn optional<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

/// What a row says of each aircraft, and what the row of an alert's first second says beside it.
const SIDE: &str = "alt_ft,rate_fpm,bound_fpm,report_q4,tracker_q4,tracker_half_q4,alt_age_ds,tracker_fpm,reported_fpm";
const OWN: &str =
    "std_fps,outcome,report_age_s,altitude_age_s,gap_s,first_minute,code,code_age_s,untracked";

fn side_text(r: &RateRow) -> String {
    let row = &r.row;
    format!(
        "{},{},{},{},{},{},{},{},{}",
        number(f64::from(row.alt_ft)),
        number(f64::from(row.vrate_fpm)),
        row.bound_fpm,
        row.report_rate_q4,
        row.tracker_rate_q4,
        row.tracker_half_q4,
        row.alt_age_ds,
        number(f64::from(r.tracker_rate_fpm)),
        optional(r.reported_fpm),
    )
}

fn sides(names: &str, prefix: &str) -> String {
    let named: Vec<String> = names.split(',').map(|n| format!("{prefix}_{n}")).collect();
    named.join(",")
}

impl RateDump {
    /// The tables of a run on the conflict-alert settings `config`, written into `dir`.
    pub fn new(config: CaConfig, dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let path = dir.join("rate_pairs.csv");
        oa_sealed::refuse(&path).map_err(|e| format!("guarded output: {e}"))?;
        let mut pairs = BufWriter::new(fs::File::create(path).map_err(|e| e.to_string())?);
        writeln!(
            pairs,
            "second,a,b,start_s,conflict,untracked,h_lo,h_hi,h_now,v_eff_ft,{},{}",
            sides(SIDE, "a"),
            sides(SIDE, "b")
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            config,
            dir: dir.to_path_buf(),
            pairs,
            first: Vec::new(),
            seen: BTreeMap::new(),
            aircraft: BTreeMap::new(),
            by_age: Default::default(),
            by_gap: Default::default(),
            gap_not_told: 0,
        })
    }

    /// One event before the session takes it.
    pub fn note(&mut self, event: &NormalizedEvent) {
        if let EventKind::Position { altitude_ft, .. } = event.kind {
            let ms = event.source_ns / 1_000_000;
            self.aircraft
                .entry(event.identity.aircraft_address)
                .or_insert_with(|| Aircraft::new(ms))
                .heard(ms, altitude_ft);
        }
    }

    /// The frame just made at `time_ns`: the rows the conflict alert was given, the frame's tracks
    /// (both in address order), the alerts shown and every alert held open.
    pub fn frame(
        &mut self,
        time_ns: i64,
        rows: &[RateRow],
        tracks: &[ObservedTrack],
        shown: &[oa_ca::Alert],
        open: &[oa_ca::Alert],
    ) -> Result<(), String> {
        for alert in shown {
            let find = |address: u32| {
                rows.binary_search_by_key(&address, |r| r.row.addr)
                    .ok()
                    .and_then(|at| rows.get(at))
            };
            let (Some(a), Some(b)) = (find(alert.addr_a), find(alert.addr_b)) else {
                continue;
            };
            let key = (alert.addr_a, alert.addr_b, alert.start_ns);
            let unknown = match self.seen.get(&key) {
                Some(&unknown) => unknown,
                None => {
                    let unknown = alert.flags & oa_ca::AF_RATE_UNKNOWN != 0;
                    self.seen.insert(key, unknown);
                    self.first_row(time_ns, alert, [a, b], tracks);
                    unknown
                }
            };
            if unknown {
                let start = Some(alert.start_ns / SECOND_NS);
                self.pair_row(time_ns, start, alert.end_ns == time_ns, [a, b])?;
            }
        }
        if (time_ns / SECOND_NS) % SAMPLE_S == 0 {
            self.deviations(time_ns, rows);
            self.candidates(time_ns, rows, tracks, open)?;
        }
        Ok(())
    }

    fn first_row(
        &mut self,
        time_ns: i64,
        alert: &oa_ca::Alert,
        pair: [&RateRow; 2],
        tracks: &[ObservedTrack],
    ) {
        let own = |r: &RateRow| {
            let heard = self.aircraft.get(&r.row.addr);
            let since = |ns: i64| (time_ns - ns) as f64 / SECOND_NS as f64;
            format!(
                "{},{},{},{},{},{},{},{},{}",
                number(r.tracker_std_fps),
                optional(r.outcome),
                optional(newest_ns(tracks, r.row.addr).map(since)),
                optional(r.altitude_ns.map(since)),
                optional(heard.and_then(|h| h.gap_ms).map(|ms| ms as f64 / 1000.0)),
                optional(heard.map(|h| u8::from(first_minute(h, time_ns)))),
                optional(r.code.map(|(code, _)| format!("{code:04o}"))),
                optional(r.code.map(|(_, at)| since(at))),
                u8::from(r.untracked_code),
            )
        };
        let [a, b] = pair;
        let row = format!(
            "{:06x},{:06x},{},{},{},{},{},{}",
            alert.addr_a,
            alert.addr_b,
            alert.start_ns / SECOND_NS,
            u8::from(alert.flags & oa_ca::AF_RATE_UNKNOWN != 0),
            side_text(a),
            own(a),
            side_text(b),
            own(b),
        );
        self.first.push((alert.addr_a, alert.addr_b, row));
    }

    fn pair_row(
        &mut self,
        time_ns: i64,
        start_s: Option<i64>,
        conflict: bool,
        [a, b]: [&RateRow; 2],
    ) -> Result<(), String> {
        let geometry = geometry(&self.config, &a.row, &b.row);
        let span = geometry.and_then(|g| g.span);
        writeln!(
            self.pairs,
            "{},{:06x},{:06x},{},{},{},{},{},{},{},{},{}",
            time_ns / SECOND_NS,
            a.row.addr,
            b.row.addr,
            optional(start_s),
            u8::from(conflict),
            u8::from(a.untracked_code && b.untracked_code),
            optional(span.map(|s| s.lo)),
            optional(span.map(|s| s.hi)),
            u8::from(span.is_some_and(|s| s.now)),
            optional(geometry.map(|g| g.v_eff_ft)),
            side_text(a),
            side_text(b),
        )
        .map_err(|e| e.to_string())
    }

    fn deviations(&mut self, time_ns: i64, rows: &[RateRow]) {
        for r in rows {
            if r.row.ground == oa_ca::ON_GROUND || !r.tracker_std_fps.is_finite() {
                continue;
            }
            let (Some(at), Some(heard)) = (r.altitude_ns, self.aircraft.get_mut(&r.row.addr))
            else {
                continue;
            };
            let age = age_class((time_ns - at) as f64 / SECOND_NS as f64);
            let first = usize::from(first_minute(heard, time_ns));
            let rate = usize::from(r.reported_fpm.is_some());
            heard.cells.resize(AGES * 2 * 2 * STDS, 0);
            let cell = ((age * 2 + rate) * 2 + first) * STDS + std_class(r.tracker_std_fps);
            if let Some(n) = heard.cells.get_mut(cell) {
                *n += 1;
            }
        }
    }

    /// Counts the candidates: two aircraft not on the ground with known altitudes at least the
    /// vertical limit apart, that would come inside the horizontal limit within the look-ahead on a
    /// straight line, with no alert open, and not both on code 1200.
    fn candidates(
        &mut self,
        time_ns: i64,
        rows: &[RateRow],
        tracks: &[ObservedTrack],
        open: &[oa_ca::Alert],
    ) -> Result<(), String> {
        let held: BTreeSet<(u32, u32)> = open.iter().map(|a| (a.addr_a, a.addr_b)).collect();
        let mut by_lat: Vec<&RateRow> = rows
            .iter()
            .filter(|r| r.row.ground != oa_ca::ON_GROUND && r.row.alt_ft.is_finite())
            .collect();
        by_lat.sort_by_key(|r| (r.row.lat_deg * 1.0e7).round() as i64);
        let look_ahead_s = self.config.look_ahead_ns as f64 / SECOND_NS as f64;
        // How far an aircraft reaches toward another within the look-ahead, its radius with it.
        let reach = |t: &CaTrack| {
            f64::from(t.vel_east_mps).hypot(f64::from(t.vel_north_mps)) * look_ahead_s
                + f64::from(t.r95_m)
        };
        let widest = by_lat.iter().map(|r| reach(&r.row)).fold(0.0, f64::max);
        let h_max = oa_ca::volume_maxima(&self.config).0;
        const DEG_M: f64 = 111_000.0;
        for (i, p) in by_lat.iter().enumerate() {
            let own = reach(&p.row) + h_max;
            let east_m = DEG_M * p.row.lat_deg.to_radians().cos();
            for q in by_lat.iter().skip(i + 1) {
                let north = (q.row.lat_deg - p.row.lat_deg) * DEG_M;
                if north > (own + widest) * 1.02 {
                    break;
                }
                let limit = (own + reach(&q.row)) * 1.05;
                if north > limit || (q.row.lon_deg - p.row.lon_deg).abs() * east_m > limit * 1.05 {
                    continue;
                }
                let (a, b) = if p.row.addr < q.row.addr {
                    (p, q)
                } else {
                    (q, p)
                };
                if a.untracked_code && b.untracked_code || held.contains(&(a.row.addr, b.row.addr))
                {
                    continue;
                }
                let Some(g) = geometry(&self.config, &a.row, &b.row) else {
                    continue;
                };
                let apart = (f64::from(a.row.alt_ft) - f64::from(b.row.alt_ft)).abs();
                if g.span.is_some_and(|s| s.now || s.lo < s.hi) && apart >= g.v_eff_ft {
                    self.count_candidate(time_ns, [a, b], tracks);
                    let unknown = a.row.vrate_fpm.is_nan() || b.row.vrate_fpm.is_nan();
                    if unknown && (a.row.addr ^ b.row.addr) % DECLINED_SHARE == 0 {
                        self.pair_row(time_ns, None, false, [a, b])?;
                    }
                }
            }
        }
        Ok(())
    }

    fn count_candidate(&mut self, time_ns: i64, pair: [&RateRow; 2], tracks: &[ObservedTrack]) {
        let unknown = u64::from(pair.iter().any(|r| r.row.vrate_fpm.is_nan()));
        let [age_a, age_b] = pair.map(|r| {
            newest_ns(tracks, r.row.addr).map(|ns| (time_ns - ns) as f64 / SECOND_NS as f64)
        });
        let [gap_a, gap_b] = pair.map(|r| {
            let gap = self.aircraft.get(&r.row.addr)?.gap_ms?;
            Some(gap as f64 / 1000.0)
        });
        let by_gap = spacing_class(gap_a, gap_b);
        self.gap_not_told += u64::from(by_gap.is_none());
        for (table, class) in [
            (&mut self.by_age, spacing_class(age_a, age_b)),
            (&mut self.by_gap, by_gap),
        ] {
            if let Some(cell) = class.and_then(|c| table.get_mut(c)) {
                cell.seconds += 1;
                cell.rate_unknown += unknown;
            }
        }
    }

    /// Writes the tables that are kept to the end of the run.
    pub fn finish(mut self) -> Result<(), String> {
        self.pairs.flush().map_err(|e| e.to_string())?;
        let write = |name: &str, text: &str| {
            let path = self.dir.join(name);
            oa_sealed::refuse(&path).map_err(|e| format!("guarded output: {e}"))?;
            fs::write(&path, text).map_err(|e| e.to_string())
        };
        write("rate_first.csv", &self.first_text())?;
        write("rate_candidates.csv", &self.candidates_text())?;
        write("rate_deviation.csv", &self.deviation_text())
    }

    /// The first rows, each with the altitude steps of both aircraft, which the whole run tells.
    fn first_text(&self) -> String {
        let steps = |address: &u32| {
            self.aircraft
                .get(address)
                .map_or("not told", Aircraft::steps)
        };
        let mut out = format!(
            "a,b,start_s,rate_unknown,{},{},{},{},a_steps,b_steps\n",
            sides(SIDE, "a"),
            sides(OWN, "a"),
            sides(SIDE, "b"),
            sides(OWN, "b")
        );
        for (a, b, row) in &self.first {
            let _ = writeln!(out, "{row},{},{}", steps(a), steps(b));
        }
        out
    }

    fn candidates_text(&self) -> String {
        let mut out = String::from("by,class,pair_seconds_sampled,rate_unknown\n");
        for (by, table) in [("age", &self.by_age), ("gap", &self.by_gap)] {
            for (class, cell) in ["both within 2 s", "both within 10 s", "one over 10 s"]
                .iter()
                .zip(table)
            {
                let _ = writeln!(out, "{by},{class},{},{}", cell.seconds, cell.rate_unknown);
            }
        }
        let _ = writeln!(out, "gap,not told,{},", self.gap_not_told);
        out
    }

    fn deviation_text(&self) -> String {
        let mut sums: BTreeMap<(&str, usize), u64> = BTreeMap::new();
        for heard in self.aircraft.values() {
            for (cell, &n) in heard.cells.iter().enumerate().filter(|(_, &n)| n > 0) {
                *sums.entry((heard.steps(), cell)).or_default() += u64::from(n);
            }
        }
        let mut out = String::from("steps,age,rate,first_minute,deviation,aircraft_seconds\n");
        let ages = ["up to 1 s", "1 to 5", "5 to 10", "10 to 20", "over 20"];
        let stds = ["up to 5 ft/s", "5 to 20 ft/s", "over 20 ft/s"];
        for ((steps, cell), n) in sums {
            let (rest, std) = (cell / STDS, cell % STDS);
            let _ = writeln!(
                out,
                "{steps},{},{},{},{},{n}",
                ages.get(rest / 4).unwrap_or(&""),
                rest / 2 % 2,
                rest % 2,
                stds.get(std).unwrap_or(&""),
            );
        }
        out
    }
}

/// When the newest report of the track at `address` was made.
fn newest_ns(tracks: &[ObservedTrack], address: u32) -> Option<i64> {
    let at = tracks.binary_search_by_key(&address, |t| t.address).ok()?;
    tracks.get(at).map(|t| t.newest_source_ns)
}

fn first_minute(heard: &Aircraft, time_ns: i64) -> bool {
    time_ns / 1_000_000 - heard.first_ms < NEW_TRACK_MS
}

/// How the reported rate of an aircraft ages in the feed, from its consecutive reports (row w2-62,
/// [`crate::rate_stats`]): the change of the rate per second, over all gaps and by the class of the
/// gap, and the gap between reports.
pub(crate) fn rate_stats_text(r: &crate::rate_stats::RateStats) -> String {
    let (pairs, rate_pairs) = r.pairs();
    let q = |class: Option<usize>, num: u64, den: u64| {
        r.change_quantile(class, num, den)
            .map_or("none".to_string(), |v| v.to_string())
    };
    let g = |num: u64, den: u64| {
        r.gap_quantile_s(num, den)
            .map_or("none".to_string(), |v| v.to_string())
    };
    let mut out = format!(
        "reported vertical rate of consecutive reports: {pairs} pairs of reports of one aircraft, {rate_pairs} with a rate in both and a gap of at least 1 s\n"
    );
    out.push_str("change of the reported rate, ft/min per s (upper edge of a 10 ft/min per s bin)\tpairs\tp50\tp99\tp99.9\tp99.99\tmax\n");
    let classes = [
        (None, "all gaps".to_string()),
        (Some(0), "gap up to 2 s".to_string()),
        (Some(1), "gap over 2 s to 6 s".to_string()),
        (Some(2), "gap over 6 s to 12 s".to_string()),
        (Some(3), "gap over 12 s".to_string()),
    ];
    for (class, label) in classes {
        let n = class.map_or(rate_pairs, |c| r.class_pairs(c));
        let max = if class.is_none() {
            r.largest_fpm_s().to_string()
        } else {
            "-".to_string()
        };
        out.push_str(&format!(
            "{label}\t{n}\t{}\t{}\t{}\t{}\t{max}\n",
            q(class, 50, 100),
            q(class, 99, 100),
            q(class, 999, 1000),
            q(class, 9999, 10000),
        ));
    }
    out.push_str(&format!(
        "gap between consecutive reports of one aircraft, s (upper edge of a 1 s bin): p50 {} p90 {} p99 {} p99.9 {} p99.99 {}; over 12 s {}, over 25 s {}, over 60 s {} of {pairs}\n",
        g(50, 100),
        g(90, 100),
        g(99, 100),
        g(999, 1000),
        g(9999, 10000),
        r.gaps_over_s(12),
        r.gaps_over_s(25),
        r.gaps_over_s(60),
    ));
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // REQ: OA-REG-069
    #[test]
    fn an_aircraft_is_told_by_its_gaps_and_its_altitudes() {
        let mut heard = Aircraft::new(1_000);
        assert_eq!((heard.gap_ms, heard.steps()), (None, "not told"));
        for (ms, ft) in [
            (1_000, 100),
            (6_000, 200),
            (6_000, 200),
            (5_000, 300),
            (9_500, 400),
        ] {
            heard.heard(ms, Some(ft));
        }
        assert_eq!((heard.first_ms, heard.gap_ms), (1_000, Some(3_500)));
        assert_eq!(heard.steps(), "not told", "four altitudes");
        heard.heard(10_000, Some(500));
        assert_eq!(heard.steps(), "100");
        assert!(first_minute(&heard, 60 * SECOND_NS) && !first_minute(&heard, 61 * SECOND_NS));
        heard.heard(70_001, Some(525));
        assert_eq!((heard.first_ms, heard.gap_ms), (70_001, None));
        assert_eq!(heard.steps(), "25");
    }

    // REQ: OA-REG-069
    #[test]
    fn the_classes_hold_their_upper_edges() {
        let ages = [0.0, 1.0, 1.1, 5.0, 10.0, 20.0, 20.1].map(age_class);
        assert_eq!(ages, [0, 0, 1, 1, 2, 3, 4]);
        assert_eq!([5.0, 5.1, 20.0, 20.1].map(std_class), [0, 1, 1, 2]);
        assert_eq!(spacing_class(Some(2.0), Some(1.0)), Some(0));
        assert_eq!(spacing_class(Some(2.0), Some(2.1)), Some(1));
        assert_eq!(spacing_class(Some(10.1), Some(0.0)), Some(2));
        assert_eq!(spacing_class(None, Some(0.0)), None);
    }

    fn row(address: u32, lon_deg: f64, east_mps: f32, alt_ft: f32) -> RateRow {
        RateRow {
            row: CaTrack {
                lat_deg: 40.0,
                lon_deg,
                addr: address,
                vel_east_mps: east_mps,
                vel_north_mps: 0.0,
                r95_m: 50.0,
                alt_ft,
                vrate_fpm: f32::NAN,
                flags: 0,
                ground: 0,
                alt_age_ds: 0,
                bound_fpm: 0,
                report_rate_q4: oa_ca::NO_REPORT_RATE,
                tracker_rate_q4: 0,
                tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
            },
            tracker_rate_fpm: 0.0,
            tracker_std_fps: 30.0,
            reported_fpm: None,
            outcome: Some(2),
            altitude_ns: Some(0),
            code: None,
            untracked_code: false,
        }
    }

    fn dumped(name: &str, rows: &[RateRow]) -> (u64, String) {
        let dir = std::env::temp_dir().join(format!("oa-rate-dump-{name}-{}", std::process::id()));
        let profile = crate::scale_run::profile_for(false);
        let config = crate::surveillance::regional_ca_config(profile.surveillance, None);
        let mut dump = RateDump::new(config, &dir).unwrap();
        dump.frame(10 * SECOND_NS, rows, &[], &[], &[]).unwrap();
        dump.frame(11 * SECOND_NS, rows, &[], &[], &[]).unwrap();
        let untold = dump.gap_not_told;
        dump.finish().unwrap();
        // seal-allow: test reads the table it wrote in its temp dir
        let pairs = fs::read_to_string(dir.join("rate_pairs.csv")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        (untold, pairs)
    }

    // Two aircraft head on, 8.5 km and 5,000 ft apart, are a candidate, counted in the one sampled
    // second and written with no start; side by side, at one altitude or both on 1200 they are not.
    // REQ: OA-REG-069
    #[test]
    fn a_candidate_closes_apart_in_altitude_and_is_no_pair_of_two_untracked() {
        let west = row(0x10, -90.0, 100.0, 5_000.0);
        let east = row(0x18, -89.9, -100.0, 10_000.0);
        let (untold, pairs) = dumped("closing", &[west, east]);
        assert_eq!(untold, 1, "no report was heard, so no spacing is told");
        let written: Vec<&str> = pairs.lines().skip(1).collect();
        assert_eq!(written.len(), 1, "{pairs}");
        assert!(written[0].starts_with("10,000010,000018,,0,0,"), "{pairs}");
        let mut none = vec![[west, row(0x18, -89.9, 100.0, 10_000.0)]];
        none.push([west, row(0x18, -89.9, -100.0, 5_100.0)]);
        let mut untracked = [west, east];
        for r in &mut untracked {
            r.untracked_code = true;
        }
        none.push(untracked);
        for (i, rows) in none.iter().enumerate() {
            let (untold, pairs) = dumped(&format!("none{i}"), rows);
            assert_eq!((untold, pairs.lines().count()), (0, 1), "{i}: {pairs}");
        }
    }
}
