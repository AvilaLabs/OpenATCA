//! A recorded day at one-times pace on a real adaptation (OA-REG-097, tracker row w2-66).
//! Shell (B1, B3, B7).
//!
//! `regional-scale-load --whole-nas --pace --snapshot FILE` is the whole-NAS run with three
//! changes. Each update waits for its own second on the wall clock (the clip's first update is
//! second zero), the runtime is built from an adaptation snapshot of the area (the scope view and
//! the parallel-final pairs read from that snapshot's own landing thresholds), and a line per
//! hour of clip time is appended to a file as the run goes, so a run of a day leaves a record if
//! it stops. Wall time, lateness and margin are measured and printed, never hashed or read by a
//! decision (RULESET B6).
//!
//! The deadline of an update is the next second's cutoff. Its margin is that second less the
//! update's lateness (how far past its own cutoff it began, the sleep's overshoot or time lost
//! to the updates before it) and its step; a negative margin is a missed deadline. The feed's
//! read of the next second happens after the update and counts in the next update's lateness.

use crate::whole_nas::{ms, spread, UpdateSample, WholeNasRun};
use oa_airspace::model::{point_kind, str_or_empty, Model};
use oa_fresh_day::centre::Centre;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SECOND_NS: i64 = 1_000_000_000;
/// The largest snapshot file read, bytes.
const MAX_SNAPSHOT_BYTES: u64 = 512 * 1024 * 1024;
/// The most parallel pairs a facility names (`oa_runway::adaptation`).
pub const MAX_PAIRS: usize = 8;
/// Updates in one record line: an hour of one-second updates.
pub const HOUR_UPDATES: usize = 3_600;

/// The pair values of the synthetic whole-NAS adaptation, which the real run also uses: our
/// development settings, not FAA values.
const PAIR_VALUES: &str =
    "ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=16000";

/// An adaptation snapshot to run on, its centre and the scope's view. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RealAdaptation {
    pub snapshot: PathBuf,
    /// The centre whose copy of the flight feed the session takes; the snapshot must be its own.
    pub centre: Centre,
    /// Scope centre latitude and longitude in 1e-7 degree, and the range in whole nautical miles.
    pub view: (i32, i32, u32),
    /// Whether the ADS-B reports outside the centre's box are dropped as the clip is read, so that
    /// a clip of a wider area is run as one cut to the box.
    pub cut: bool,
}

/// The Jacksonville Center scope: centred on the middle of the area, wide enough for all of it.
pub const ZJX_VIEW: (i32, i32, u32) = (310_000_000, -825_000_000, 330);

impl RealAdaptation {
    /// The run of `centre` on `snapshot`: Jacksonville Center with its own view, any other with
    /// the view in the middle of its box, wide enough for the longer side.
    pub fn new(snapshot: PathBuf, centre: Centre) -> Self {
        let view = if centre == oa_fresh_day::centre::ZJX {
            ZJX_VIEW
        } else {
            view_of(centre)
        };
        Self {
            snapshot,
            centre,
            view,
            cut: false,
        }
    }

    /// The box the reports are cut to, when the run cuts them.
    pub fn area(&self) -> Option<[i32; 4]> {
        self.cut.then(|| self.centre.area())
    }

    /// The snapshot's model and hash ([`load_model`]); a package of another centre is refused.
    pub fn load(&self) -> Result<(Model, [u8; 32]), String> {
        let (model, sha) = load_model(&self.snapshot)?;
        if model.meta.artcc != self.centre.id {
            return Err(format!(
                "{}: the map package is of {}, not of {}",
                self.snapshot.display(),
                model.meta.artcc,
                self.centre.id
            ));
        }
        Ok((model, sha))
    }
}

fn view_of(centre: Centre) -> (i32, i32, u32) {
    let mid = |(low, high): (i32, i32)| low + (high - low) / 2;
    let (lat, lon) = (mid(centre.lat), mid(centre.lon));
    let nm = |(low, high): (i32, i32)| f64::from(high - low) * 1e-7 * 60.0;
    let width = nm(centre.lon) * (f64::from(lat) * 1e-7).to_radians().cos();
    // Half the longer side, rounded up.
    let range = (nm(centre.lat).max(width) / 2.0).ceil();
    (lat, lon, range as u32)
}

/// The snapshot's model and the SHA-256 of its encoding in the current form, which is the identity
/// the runtime checks (the file's own bytes may be an older encoding of the same model).
pub fn load_model(path: &Path) -> Result<(Model, [u8; 32]), String> {
    let file = oa_sealed::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_SNAPSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(format!(
            "{}: over {MAX_SNAPSHOT_BYTES} bytes",
            path.display()
        ));
    }
    let model = oa_airspace::core::snapshot::decode(&bytes)
        .map_err(|e| format!("{}: snapshot: {e:?}", path.display()))?;
    let encoded = oa_airspace::core::snapshot::encode(&model)
        .map_err(|e| format!("{}: snapshot encode: {e:?}", path.display()))?;
    Ok((model, oa_sha256::sha256(&encoded)))
}

/// The parallel pairs of the model: every airport and runway number that has both an `L` and an
/// `R` landing threshold, in airport then number order.
pub fn parallel_pairs(model: &Model) -> Vec<(String, String)> {
    let mut ends: BTreeMap<(String, String), [bool; 2]> = BTreeMap::new();
    for (index, kind) in model.points.kind.iter().enumerate() {
        if *kind != point_kind::THRESHOLD {
            continue;
        }
        let (Some(ident), Some(scope)) =
            (model.points.ident.get(index), model.points.scope.get(index))
        else {
            continue;
        };
        let ident = str_or_empty(&model.strings, *ident);
        let airport = str_or_empty(&model.strings, *scope);
        let Some((number, side)) = ident.split_at_checked(ident.len().saturating_sub(1)) else {
            continue;
        };
        let slot = match side {
            "L" => 0,
            "R" => 1,
            _ => continue,
        };
        if number.is_empty() || number.len() > 2 || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Some(flags) = ends
            .entry((airport.to_owned(), number.to_owned()))
            .or_default()
            .get_mut(slot)
        {
            *flags = true;
        }
    }
    ends.into_iter()
        .filter(|(_, flags)| flags[0] && flags[1])
        .map(|(key, _)| key)
        .collect()
}

/// The final-monitor adaptation text for `pairs`, the first [`MAX_PAIRS`] of them.
pub fn final_text(facility: &str, pairs: &[(String, String)]) -> String {
    let mut text = format!("OAFM-1\nfacility={facility}\n");
    for (airport, number) in pairs.iter().take(MAX_PAIRS) {
        text.push_str(&format!(
            "pair={airport},{number}L,{number}R,{PAIR_VALUES}\n"
        ));
    }
    text
}

/// The pair a refusal names (`final-monitor pair KAAA 09L/09R refused: ...`) as airport and
/// number, or `None` when the text is another refusal.
pub fn refused_pair(refusal: &str) -> Option<(String, String)> {
    let rest = refusal.strip_prefix("final-monitor pair ")?;
    let (airport, rest) = rest.split_once(' ')?;
    let (ends, _) = rest.split_once(" refused")?;
    let (first, _) = ends.split_once('/')?;
    let number = first.strip_suffix('L')?;
    Some((airport.to_owned(), number.to_owned()))
}

/// Waits for each update's second on the wall clock. The first update is second zero.
#[derive(Debug, Default)]
pub struct Pacer {
    zero: Option<Instant>,
}

impl Pacer {
    /// The instant of second zero, once the first update has waited.
    pub fn zero(&self) -> Option<Instant> {
        self.zero
    }

    /// Sleeps until update `index` is due and returns how late it began, nanoseconds: zero is
    /// not claimed, the overshoot of the sleep counts.
    pub fn wait(&mut self, index: u32) -> u64 {
        let zero = *self.zero.get_or_insert_with(Instant::now);
        let due = zero + Duration::from_secs(u64::from(index));
        if let Some(rest) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(rest);
        }
        Instant::now()
            .checked_duration_since(due)
            .map_or(0, |late| u64::try_from(late.as_nanos()).unwrap_or(u64::MAX))
    }
}

/// The margin of an update: the second to its deadline less its lateness and its step,
/// nanoseconds. Negative is a missed deadline.
pub fn margin_ns(late_ns: u64, step_ns: u64) -> i64 {
    let used = i64::try_from(late_ns.saturating_add(step_ns)).unwrap_or(i64::MAX);
    SECOND_NS.saturating_sub(used)
}

/// The margin of one update sample.
pub fn sample_margin_ns(sample: &UpdateSample) -> i64 {
    margin_ns(sample.late_ns, sample.step_ns)
}

/// The header of `margins.csv`.
pub const MARGINS_HEADER: &str = "second,late_ms,margin_ms\n";

/// The rows of `margins.csv` of a paced run, without its header: for every update how late its
/// step began and its margin.
pub fn margins_rows(updates: &[UpdateSample]) -> String {
    let mut text = String::new();
    for x in updates {
        text.push_str(&format!(
            "{},{},{}\n",
            x.second,
            ms(x.late_ns),
            signed_ms(sample_margin_ns(x))
        ));
    }
    text
}

/// The nets of a run that did not do their work, each with the reason: the daily report mode
/// writes these as `NOT RUN` where `--gate` would fail them. Each is a difference to resolve.
pub fn not_run(run: &WholeNasRun) -> Vec<(&'static str, &'static str)> {
    let n = &run.nets;
    let mut out = Vec::new();
    if n.msaw_evaluated.saturating_sub(n.msaw_no_coverage) == 0 || run.local_msaw.is_none() {
        out.push(("terrain warning (MSAW)", "no terrain for the area"));
    }
    out.push(("conflict alert", "development CA settings"));
    if n.probe_probed == 0 {
        out.push(("conflict probe", "no flight plans"));
    }
    if run.mci.controlled.total() == 0 {
        out.push(("Mode C intruder alert", "no flight plans"));
    }
    if n.route_judged == 0 {
        out.push(("route conformance", "no flight plans"));
    }
    if n.level_bust_tracks == 0 {
        out.push(("level bust", "no flight plans"));
    }
    if n.final_tracks == 0 {
        out.push((
            "final approach monitor",
            "no aircraft on a final segment of an accepted pair",
        ));
    }
    if n.scope_frames != run.stats.count() {
        out.push(("scope drawn", "not drawn on every update"));
    }
    out
}

/// The `NOT RUN` lines of a run, one per net, and a count line.
pub fn not_run_text(run: &WholeNasRun) -> String {
    let nets = not_run(run);
    let mut text = String::new();
    for (name, reason) in &nets {
        text.push_str(&format!("NOT RUN\t{name}\t{reason}\n"));
    }
    text.push_str(&format!("nets not run {}\n", nets.len()));
    text
}

/// Whether a daily run failed: an update missed its deadline or the scope was not drawn on every
/// update. A net not run does not fail it.
pub fn daily_failed(run: &WholeNasRun) -> bool {
    run.commands
        .as_ref()
        .is_some_and(|c| !crate::whole_nas_commands::passes(c))
        || run.stats.count() == 0
        || run.nets.scope_frames != run.stats.count()
        || run.stats.missed() > 0
}

/// The header of the hourly record.
pub const HOUR_HEADER: &str = "first_update\tupdates\ttracks_max\tstep_p50_ms\tstep_p99_ms\tstep_max_ms\tmargin_min_ms\tlate_max_ms\tmissed\tpeak_rss_mib\n";

/// One record line for a run of updates (at most an hour): the step's spread, the least margin,
/// the greatest lateness, how many updates missed their deadline and the process's peak memory.
pub fn hour_line(first_update: u32, updates: &[UpdateSample]) -> String {
    let steps: Vec<u64> = updates.iter().map(|u| u.step_ns).collect();
    let [p50, _, p99, max] = spread(&steps);
    let margins: Vec<i64> = updates.iter().map(sample_margin_ns).collect();
    let least = margins.iter().copied().min().unwrap_or(0);
    let missed = margins.iter().filter(|m| **m < 0).count();
    let late = updates.iter().map(|u| u.late_ns).max().unwrap_or(0);
    let tracks = updates.iter().map(|u| u.tracks).max().unwrap_or(0);
    let rss = updates.iter().map(|u| u.peak_rss_kib).max().unwrap_or(0) / 1024;
    format!(
        "{first_update}\t{}\t{tracks}\t{}\t{}\t{}\t{}\t{}\t{missed}\t{rss}\n",
        updates.len(),
        ms(p50),
        ms(p99),
        ms(max),
        signed_ms(least),
        ms(late),
    )
}

/// Nanoseconds as milliseconds with two decimals, with a sign when negative.
pub fn signed_ms(ns: i64) -> String {
    let text = ms(ns.unsigned_abs());
    if ns < 0 {
        format!("-{text}")
    } else {
        text
    }
}

/// The report lines of a paced run, from its records: the margin's spread and the missed deadlines.
pub fn report_lines(updates: &[UpdateSample]) -> String {
    crate::update_summary::UpdateSummary::from_slice(updates).paced_lines()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::stage_clock::STAGE_COUNT;

    fn sample(step_ms: u64, late_ms: u64) -> UpdateSample {
        UpdateSample {
            second: 0,
            events: 1,
            tracks: 7,
            feed_ns: 0,
            step_ns: step_ms * 1_000_000,
            late_ns: late_ms * 1_000_000,
            stage_ns: [0; STAGE_COUNT],
            peak_rss_kib: 2048,
        }
    }

    // REQ: OA-REG-097
    #[test]
    fn the_margin_is_the_second_less_lateness_and_step_and_negative_when_missed() {
        assert_eq!(margin_ns(0, 0), 1_000_000_000);
        assert_eq!(margin_ns(100_000_000, 300_000_000), 600_000_000);
        assert_eq!(margin_ns(400_000_000, 600_000_000), 0);
        assert_eq!(margin_ns(400_000_001, 600_000_000), -1);
        assert_eq!(margin_ns(u64::MAX, u64::MAX), SECOND_NS - i64::MAX);
    }

    // REQ: OA-REG-097
    #[test]
    fn an_hour_line_counts_missed_deadlines_and_names_the_least_margin() {
        let updates = [sample(100, 0), sample(900, 200), sample(50, 10)];
        assert_eq!(
            hour_line(3600, &updates),
            "3600\t3\t7\t100.00\t900.00\t900.00\t-100.00\t200.00\t1\t2\n"
        );
        let text = report_lines(&updates);
        assert!(text.contains("missed deadlines 1, margin min -100.00"));
        assert!(text.contains("steps over 100 ms 1; worst step"), "{text}");
    }

    // REQ: OA-REG-097
    #[test]
    fn the_margins_file_has_a_row_per_update_with_lateness_and_signed_margin() {
        let updates = [sample(100, 0), sample(900, 200)];
        assert_eq!(
            format!("{MARGINS_HEADER}{}", margins_rows(&updates)),
            "second,late_ms,margin_ms\n0,0.00,900.00\n0,200.00,-100.00\n"
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn the_pacer_starts_at_the_first_update_and_waits_for_each_second() {
        let mut pacer = Pacer::default();
        let began = Instant::now();
        let first = pacer.wait(0);
        assert!(first < 100_000_000, "the first update is due at once");
        let second = pacer.wait(1);
        assert!(began.elapsed() >= Duration::from_secs(1));
        assert!(second < 500_000_000);
        // An update already past its second is not delayed and reports how late it is.
        let late = pacer.wait(0);
        assert!(late >= 1_000_000_000);
    }

    // REQ: OA-REG-097
    #[test]
    fn pairs_are_the_airport_and_number_with_both_a_left_and_a_right_threshold() {
        let model = crate::measure_access::model_with_thresholds(&[
            ("KAAA", "17L", 300_000_000, -820_000_000),
            ("KAAA", "17R", 300_100_000, -820_000_000),
            ("KAAA", "35L", 300_000_000, -820_100_000),
            ("KBBB", "08L", 310_000_000, -810_000_000),
            ("KBBB", "08R", 310_100_000, -810_000_000),
            ("KBBB", "26R", 310_000_000, -810_100_000),
            ("KCCC", "09", 320_000_000, -800_000_000),
        ]);
        let pairs = parallel_pairs(&model);
        assert_eq!(
            pairs,
            vec![
                ("KAAA".to_owned(), "17".to_owned()),
                ("KBBB".to_owned(), "08".to_owned())
            ]
        );
        assert_eq!(
            final_text("ZJX", &pairs),
            format!(
                "OAFM-1\nfacility=ZJX\npair=KAAA,17L,17R,{PAIR_VALUES}\npair=KBBB,08L,08R,{PAIR_VALUES}\n"
            )
        );
    }

    // REQ: OA-REG-097
    #[test]
    fn a_run_is_of_one_centre_and_refuses_another_centres_map_package() {
        let zau = Centre::named("ZAU").unwrap();
        let dir = std::env::temp_dir().join(format!("oa-package-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("zau.snap");
        let model = crate::whole_nas::synthetic_runway_model();
        std::fs::write(&path, oa_airspace::core::snapshot::encode(&model).unwrap()).unwrap();
        assert!(RealAdaptation::new(path.clone(), zau).load().is_ok());
        let zjx = RealAdaptation::new(path, Centre::default());
        assert!(zjx.load().unwrap_err().contains("is of ZAU, not of ZJX"));
        std::fs::remove_dir_all(&dir).unwrap();
        // Jacksonville keeps its view; another centre's is in the middle of its box.
        assert_eq!(zjx.view, ZJX_VIEW);
        let (lat, lon, range) = view_of(zau);
        assert!(zau.holds(lat, lon));
        // The box is wider than high: 9.92 degrees of longitude at 42.1 north, 220.7 nautical
        // miles either side.
        assert_eq!(range, 221);
    }

    // REQ: OA-REG-097
    #[test]
    fn at_most_eight_pairs_are_named_and_a_refusal_names_its_pair() {
        let many: Vec<(String, String)> =
            (0..12).map(|n| (format!("K{n:03}"), "09".into())).collect();
        assert_eq!(final_text("ZJX", &many).matches("pair=").count(), MAX_PAIRS);
        assert_eq!(
            refused_pair(
                "final-monitor pair KBOW 09L/09R refused: the final courses are closer than the minimum separation"
            ),
            Some(("KBOW".to_owned(), "09".to_owned()))
        );
        assert_eq!(refused_pair("final adaptation facility mismatch"), None);
        assert_eq!(refused_pair("final-monitor pair KBOW 09L/09R"), None);
    }
}
