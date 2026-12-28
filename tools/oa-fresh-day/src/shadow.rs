//! The shadow comparison (row w5-03, docs/design/SHADOW_COMPARISON.md): what the session decided
//! over a recorded hour, set against what STARS and ERAM published in their own feeds, per output,
//! with every difference given a class of a closed list or called unexplained.
//!
//! The tracks are graded by the machinery of the sealed-day grader ([`crate::grade`]); this module
//! adds the explanation of what that grader lists, the flight data, the handoffs and the report.
//! Each figure says on what basis it was made: `independent` (the reference is not an input of the
//! session) or `consistency` (the reference is an input, so agreement is a check of our handling,
//! not evidence about the world).

use crate::causes::{self, Names};
use crate::centre::Centre;
pub use crate::class::Class;
use crate::feeds::{AdsbTimes, Eram, Stars};
use crate::grade::{
    angle_between, compare, gross, report as grade_text, speed_track, speeds_kt, Outcome, Own,
    Totals, MMPS_PER_KT, SPEED_KT,
};
use crate::own_path::{Judged, PathCheck, Said};
use crate::shadow_unfed::unfed_class;
use crate::stdds_extract::Track;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

/// An ADS-B report this close (either side) to a record counts as the session's input for it.
pub const ADSB_NEAR_S: i64 = 10;
/// Seconds after an SFDPS message at which the session's flight record is read: the cutoff of the
/// second, the step and the next update. A later message of the same flight inside it supersedes
/// the sample.
pub const LAG_S: i64 = 5;
/// Records of the reference in a 1 degree cell, over the window, below which no radar is taken
/// to cover the cell. Our proposal; fixed before the figures were seen.
pub const COVER_MIN_RECORDS: u64 = 100;
/// Seconds at the start of a run that are not compared: the tracker has not yet confirmed what the
/// first reports begin. Our proposal; fixed before the figures were seen.
/// The report of the aircraft that arbitrates a speed difference lies within this of the record.
pub const ARBITER_NEAR_S: i64 = 5;
/// A speed difference between reference and ours at or over this is adjudicated on its own.
pub const MAX_SUSPECTS: usize = 100;
pub const BIG_SPEED_KT: f64 = 60.0;
/// A tracker is taken to agree with the arbiter within this (the gross-difference limit).
pub const SPEED_NEAR_KT: f64 = 20.0;
/// How close, in degrees, a tracker's angle must be to the aircraft's own to be called right.
pub const TRACK_NEAR_DEG: f64 = 15.0;
pub const WARMUP_S: i64 = 120;
/// The height of an altitude band of the radar cover, feet (our proposal: the volume a radar sees
/// narrows with height, so a cell is covered at an altitude only when records of that band are there).
pub const BAND_FT: i32 = 5_000;
/// Seconds between the samples of our tracks that are looked for in the reference.
pub const SAMPLE_S: i64 = 60;
/// A track of ours is found in the reference when it has a record of its address this near in
/// time, or a record with no address inside the gate this near in time.
pub const FIND_S: i64 = 30;
/// ERAM naming STARS's holder this near a sample is the same change of hands seen at two times.
const UNIT_NEAR_MS: i64 = 60_000;

/// On what basis a figure was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The reference is not an input of the session: the figure is evidence.
    Independent,
    /// The reference is an input, or its independence is not known: a check of our handling only.
    Consistency,
}

/// One difference: the output, its class, when, which aircraft or flight, and both values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub output: &'static str,
    pub class: Class,
    pub time_ms: i64,
    pub key: String,
    pub detail: String,
}

/// The counts of one output. A7.2: cold struct.
#[derive(Clone, Debug)]
pub struct Figure {
    pub output: &'static str,
    pub basis: Basis,
    /// What was compared: the denominator of the agreement.
    pub compared: u64,
    pub agree: u64,
    /// Differences by class, and the unexplained count apart.
    pub classes: BTreeMap<Class, u64>,
    /// Counts that are not comparisons (skipped, radar-only), by name.
    pub other: Vec<(&'static str, u64)>,
    /// Free text lines (distributions, notes).
    pub text: Vec<String>,
}

impl Figure {
    pub fn new(output: &'static str, basis: Basis) -> Self {
        Self {
            output,
            basis,
            compared: 0,
            agree: 0,
            classes: BTreeMap::new(),
            other: Vec::new(),
            text: Vec::new(),
        }
    }

    /// The differences of the figure: those that are not agreement.
    pub fn differing(&self) -> u64 {
        self.classes.values().sum()
    }

    pub fn unexplained(&self) -> u64 {
        self.classes.get(&Class::Unexplained).copied().unwrap_or(0)
    }

    /// Records one difference of `class`.
    pub fn differ(&mut self, class: Class) {
        *self.classes.entry(class).or_insert(0) += 1;
    }

    /// Agreement over what was compared, as a fraction; `None` when nothing was compared.
    pub fn rate(&self) -> Option<f64> {
        (self.compared > 0).then(|| self.agree as f64 / self.compared as f64)
    }

    /// The agreement over what was compared leaving out the explained differences: of the
    /// comparisons that no class of input data or known limit accounts for, the share that agree.
    /// A fault of ours is not left out.
    pub fn rate_unexplained_only(&self) -> Option<f64> {
        let explained: u64 = self
            .classes
            .iter()
            .filter(|(c, _)| **c != Class::Unexplained && !c.ours())
            .map(|(_, n)| *n)
            .sum();
        let base = self.compared.saturating_sub(explained);
        (base > 0).then(|| self.agree as f64 / base as f64)
    }
}

/// The whole report. A7.2: cold struct.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The centre the run was of: only its copy of a flight judges our record.
    pub centre: Centre,
    /// The first and the last update of the run, Unix ms; `None` when the report is of no run.
    pub updates_ms: Option<(i64, i64)>,
    pub figures: Vec<Figure>,
    pub differences: Vec<Difference>,
    pub notes: Vec<String>,
    /// A row for each pair the paths saw, with both sides' values: it names aircraft.
    pub pairs: Vec<String>,
}

/// The most differences kept in the list per output; the counts are never capped.
pub const MAX_LISTED: usize = 20_000;

impl Report {
    pub(crate) fn list(&mut self, d: Difference) {
        let n = self
            .differences
            .iter()
            .rev()
            .take(MAX_LISTED)
            .filter(|x| x.output == d.output)
            .count();
        if n < MAX_LISTED {
            self.differences.push(d);
        }
    }

    /// The text of the report: per output the basis, the counts, the agreement, the classes.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for f in &self.figures {
            let _ = writeln!(
                out,
                "== {} [{}]",
                f.output,
                match f.basis {
                    Basis::Independent => "independent",
                    Basis::Consistency => "consistency check, not evidence",
                }
            );
            let pct =
                |r: Option<f64>| r.map_or("n/a".to_string(), |r| format!("{:.2} %", r * 100.0));
            let _ = writeln!(
                out,
                "compared {}\tagree {}\tagreement {}\tagreement over the compared that no class explains {}\tdiffering {}\tunexplained {}",
                f.compared,
                f.agree,
                pct(f.rate()),
                pct(f.rate_unexplained_only()),
                f.differing(),
                f.unexplained()
            );
            for (c, n) in &f.classes {
                let _ = writeln!(out, "class\t{}\t{n}", c.name());
            }
            for (name, n) in &f.other {
                let _ = writeln!(out, "count\t{name}\t{n}");
            }
            for t in &f.text {
                let _ = writeln!(out, "{t}");
            }
            out.push('\n');
        }
        for n in &self.notes {
            let _ = writeln!(out, "note\t{n}");
        }
        out
    }

    /// The difference list as a table, one line each.
    pub fn differences_tsv(&self) -> String {
        let mut out = String::from("output\tclass\ttime_ms\tkey\tdetail\n");
        for d in &self.differences {
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}",
                d.output,
                d.class.name(),
                d.time_ms,
                d.key,
                d.detail
            );
        }
        out
    }
}

/// Whether the sorted list `times` holds a value within `within_ms` of `t_ms`.
pub fn near(times: Option<&Vec<i64>>, t_ms: i64, within_ms: i64) -> bool {
    let Some(v) = times else {
        return false;
    };
    let i = v.partition_point(|x| *x < t_ms.saturating_sub(within_ms));
    v.get(i)
        .is_some_and(|x| *x <= t_ms.saturating_add(within_ms))
}

/// Whether `t_ms` falls inside a hole of the clip: seconds with no report of any aircraft,
/// at least `ADSB_NEAR_S` between the report before and the one after.
pub fn in_input_gap(any_s: &[i64], t_ms: i64) -> bool {
    let s = t_ms.div_euclid(1000);
    let i = any_s.partition_point(|x| *x <= s);
    match (i.checked_sub(1).and_then(|j| any_s.get(j)), any_s.get(i)) {
        (Some(before), Some(after)) => after - before > 2 * ADSB_NEAR_S,
        _ => false,
    }
}

/// The 1 degree cell of a position.
pub fn cell(lat_e7: i32, lon_e7: i32) -> (i32, i32) {
    (lat_e7.div_euclid(10_000_000), lon_e7.div_euclid(10_000_000))
}

/// The volume the reference covers: the 1 degree cells and altitude bands with at least
/// [`COVER_MIN_RECORDS`] records of it over the run, as FRESH_DAY.md reads "outside radar cover".
pub struct Cover {
    counts: HashMap<(i32, i32, i32), u64>,
    /// The addresses of the records, whatever their time.
    addresses: HashSet<u32>,
}

impl Cover {
    pub fn from_records<'a>(records: impl IntoIterator<Item = &'a Track>) -> Self {
        let mut cover = Self {
            counts: HashMap::new(),
            addresses: HashSet::new(),
        };
        cover.add(records);
        cover
    }

    pub fn add<'a>(&mut self, records: impl IntoIterator<Item = &'a Track>) {
        for r in records {
            self.addresses.extend(r.addr.filter(|a| *a != 0));
            if let Some(a) = r.alt_ft.filter(|a| *a > 0) {
                let (la, lo) = cell(r.lat_e7, r.lon_e7);
                *self
                    .counts
                    .entry((la, lo, a.div_euclid(BAND_FT)))
                    .or_insert(0) += 1;
            }
        }
    }

    pub fn covers(&self, lat_e7: i32, lon_e7: i32, alt_ft: i32) -> bool {
        let (la, lo) = cell(lat_e7, lon_e7);
        self.counts
            .get(&(la, lo, alt_ft.div_euclid(BAND_FT)))
            .is_some_and(|n| *n >= COVER_MIN_RECORDS)
    }
}

/// The class of a record the session had no input for, or None when the input was there.
fn input_class(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<Class> {
    let within = ADSB_NEAR_S * 1000;
    if near(adsb.ground.get(&addr), t_ms, within) {
        return Some(Class::Ground);
    }
    if !near(adsb.all.get(&addr), t_ms, within) {
        return Some(if in_input_gap(&adsb.any_s, t_ms) {
            Class::InputGap
        } else {
            Class::NoAdsb
        });
    }
    None
}

fn hex6(a: Option<u32>) -> String {
    a.map_or("-".to_string(), |a| format!("{a:06X}"))
}

/// The ground speed the aircraft itself reported nearest to `t_ms`, within [`ARBITER_NEAR_S`].
pub(crate) fn arbiter_kt(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<f64> {
    nearest_report(adsb.gs.get(&addr)?, t_ms)
}

/// The track angle (degrees) the aircraft itself reported nearest to `t_ms`, within
/// [`ARBITER_NEAR_S`].
pub(crate) fn arbiter_deg(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<f64> {
    nearest_report(adsb.trk.get(&addr)?, t_ms)
}

/// The value of the report of `v` (time ms, tenths) nearest to `t_ms`, within [`ARBITER_NEAR_S`].
fn nearest_report(v: &[(i64, u16)], t_ms: i64) -> Option<f64> {
    let i = v.partition_point(|(t, _)| *t < t_ms);
    let lo = i.checked_sub(1).and_then(|j| v.get(j));
    let best = [lo, v.get(i)]
        .into_iter()
        .flatten()
        .min_by_key(|(t, _)| (t - t_ms).abs())?;
    ((best.0 - t_ms).abs() <= ARBITER_NEAR_S * 1000).then(|| f64::from(best.1) / 10.0)
}

/// Speeds far apart with the aircraft's own nearer the reference's: the tracker is the suspect.
fn suspect_speeds(reference: f64, ours: f64, arbiter: f64) -> bool {
    (reference - ours).abs() >= BIG_SPEED_KT && (reference - arbiter).abs() < (ours - arbiter).abs()
}

/// Whether the pair is one the speed adjudication suspects the tracker of.
fn is_suspect(record: &Track, own: &Own, addr: u32, adsb: &AdsbTimes) -> bool {
    let speeds = speeds_kt(record, own).zip(arbiter_kt(adsb, addr, record.time_ms));
    speeds.is_some_and(|((reference, ours), arbiter)| suspect_speeds(reference, ours, arbiter))
}

/// Leaves `pair` to be judged by the paths: as a speed suspect of the tracker, and when it is an
/// unexplained radar record of the independent set with no address. Any other unexplained pair is
/// left to be written out only. A pair classed on the aircraft's report alone is left too, for the
/// reference's positions to contradict.
fn note_checks(
    checks: &mut Vec<PathCheck>,
    pair: PathCheck,
    class: Class,
    independent: bool,
    adsb: &AdsbTimes,
) {
    let held = !matches!(class, Class::Coasting | Class::NoMeasure);
    if held && is_suspect(&pair.record, &pair.own, pair.addr, adsb) {
        checks.push(PathCheck {
            suspect: true,
            listed: None,
            ..pair
        });
    }
    let no_address = pair.record.addr.filter(|a| *a != 0).is_none();
    if matches!(class, Class::ReferenceSpeedOff | Class::ReferenceTrackOff) {
        checks.push(PathCheck {
            counted: false,
            older: Some(class),
            ..pair
        });
    }
    if class == Class::Unexplained {
        let counted = independent && no_address;
        checks.push(PathCheck { counted, ..pair });
    }
}

/// The speed of a gross pair set against the aircraft's own reported ground speed. Notes it in
/// `adj`; the class [`Class::ReferenceSpeedOff`] when the reference is more than
/// [`SPEED_NEAR_KT`] from the arbiter and ours is not, the pair is gross by speed alone, and
/// otherwise `None`.
fn judge_speed(
    record: &Track,
    own: &Own,
    diff: &crate::grade::Diff,
    (ours_addr, by_address): (u32, bool),
    adsb: &AdsbTimes,
    adj: &mut SpeedAdj,
) -> Option<Class> {
    if !diff.speed_kt.is_some_and(|s| s > SPEED_KT) {
        return None;
    }
    let (reference, ours) = speeds_kt(record, own)?;
    // The aircraft is the one of the track of ours the record was set against: a record with no
    // address was set against the nearest track.
    let Some(arbiter) = arbiter_kt(adsb, ours_addr, record.time_ms) else {
        adj.no_arbiter += 1;
        return None;
    };
    adj.note(reference, ours, arbiter);
    if suspect_speeds(reference, ours, arbiter) && adj.suspects.len() < MAX_SUSPECTS {
        adj.suspects
            .push((record.time_ms, ours_addr, reference, ours, arbiter));
    }
    let position_ok = diff.position_nm <= crate::grade::POSITION_NM;
    // A record set against the nearest track (no address) may be another aircraft: it is counted
    // in the adjudication, and classed only when the address says it is the same one or nothing
    // contradicts it (the tracks, where both move, agree within the track limit).
    let same_aircraft = by_address || diff.track_deg.is_none_or(|t| t <= crate::grade::TRACK_DEG);
    ((reference - arbiter).abs() > SPEED_NEAR_KT
        && (ours - arbiter).abs() <= SPEED_NEAR_KT
        && position_ok
        && same_aircraft)
        .then_some(Class::ReferenceSpeedOff)
}

/// The track angle of a gross pair set against the aircraft's own reported track. Notes it in
/// `adj`; the class [`Class::ReferenceTrackOff`] when the reference is more than
/// [`TRACK_NEAR_DEG`] from the arbiter and ours is not, the pair is gross by its angle (and not
/// its speed), and the same aircraft; otherwise `None`.
fn judge_track(
    record: &Track,
    own: &Own,
    diff: &crate::grade::Diff,
    (ours_addr, by_address): (u32, bool),
    adsb: &AdsbTimes,
    adj: &mut TrackAdj,
) -> Option<Class> {
    if !diff.track_deg.is_some_and(|t| t > crate::grade::TRACK_DEG)
        || diff.speed_kt.is_some_and(|s| s > SPEED_KT)
    {
        return None;
    }
    let (x, y) = (record.vx_e2?, record.vy_e2?);
    let reference = speed_track(f64::from(x) * 0.01, f64::from(y) * 0.01).1;
    let ours = speed_track(
        f64::from(own.east_mmps) / MMPS_PER_KT,
        f64::from(own.north_mmps) / MMPS_PER_KT,
    )
    .1;
    let Some(arbiter) = arbiter_deg(adsb, ours_addr, record.time_ms) else {
        adj.no_arbiter += 1;
        return None;
    };
    let (dr, dw) = (
        angle_between(reference, arbiter),
        angle_between(ours, arbiter),
    );
    adj.with += 1;
    if dr > TRACK_NEAR_DEG && dw > TRACK_NEAR_DEG {
        adj.both_far += 1;
    } else if dw < dr {
        adj.ours += 1;
    } else {
        adj.reference += 1;
    }
    (dr > TRACK_NEAR_DEG
        && dw <= TRACK_NEAR_DEG
        && diff.position_nm <= crate::grade::POSITION_NM
        && by_address)
        .then_some(Class::ReferenceTrackOff)
}

/// What the aircraft's own track says of the track-angle differences between a reference and us.
#[derive(Clone, Debug, Default)]
struct TrackAdj {
    with: u64,
    ours: u64,
    reference: u64,
    both_far: u64,
    no_arbiter: u64,
}

impl TrackAdj {
    fn lines(&self) -> Vec<(&'static str, u64)> {
        vec![
            (
                "track-gross pairs (speed agreeing) with an ADS-B track of the aircraft",
                self.with,
            ),
            ("  arbiter closer to ours", self.ours),
            ("  arbiter closer to the reference", self.reference),
            ("  neither within 15 degrees of the arbiter", self.both_far),
            (
                "track-gross pairs (speed agreeing) with no ADS-B track near the record",
                self.no_arbiter,
            ),
        ]
    }
}

/// What the aircraft's own ground speed says of the speed differences between a reference and us.
#[derive(Clone, Debug, Default)]
struct SpeedAdj {
    /// Speed-gross pairs with an arbiter, and of them those at or over [`BIG_SPEED_KT`].
    with: [u64; 2],
    /// The arbiter is closer to ours, closer to the reference, or equally far.
    ours: [u64; 2],
    reference: [u64; 2],
    both_far: [u64; 2],
    no_arbiter: u64,
    /// The pairs of [`BIG_SPEED_KT`] or more where the arbiter is closer to the reference, the
    /// first [`MAX_SUSPECTS`]: time, address of ours, reference, ours and the aircraft's own speed.
    suspects: Vec<(i64, u32, f64, f64, f64)>,
}

impl SpeedAdj {
    fn note(&mut self, reference: f64, ours: f64, arbiter: f64) {
        let (dr, dw) = ((reference - arbiter).abs(), (ours - arbiter).abs());
        let big = (reference - ours).abs() >= BIG_SPEED_KT;
        for k in 0..=usize::from(big) {
            let slot = |a: &mut [u64; 2]| {
                if let Some(x) = a.get_mut(k) {
                    *x += 1;
                }
            };
            slot(&mut self.with);
            if dr > SPEED_NEAR_KT && dw > SPEED_NEAR_KT {
                slot(&mut self.both_far);
            } else if dw < dr {
                slot(&mut self.ours);
            } else {
                slot(&mut self.reference);
            }
        }
    }

    fn lines(&self) -> Vec<(&'static str, u64)> {
        let at = |a: &[u64; 2], k: usize| a.get(k).copied().unwrap_or(0);
        vec![
            (
                "speed-gross pairs with an ADS-B ground speed of the aircraft",
                at(&self.with, 0),
            ),
            ("  arbiter closer to ours", at(&self.ours, 0)),
            ("  arbiter closer to the reference", at(&self.reference, 0)),
            (
                "  neither within 20 kt of the arbiter",
                at(&self.both_far, 0),
            ),
            (
                "speed-gross pairs of 60 kt or more with an arbiter",
                at(&self.with, 1),
            ),
            ("  arbiter closer to ours", at(&self.ours, 1)),
            ("  arbiter closer to the reference", at(&self.reference, 1)),
            (
                "  neither within 20 kt of the arbiter",
                at(&self.both_far, 1),
            ),
            (
                "speed-gross pairs with no ADS-B ground speed near the record",
                self.no_arbiter,
            ),
        ]
    }
}

/// A reference record whose velocity and altitude are both exactly zero: STARS gave no measured
/// value for them, and a speed of 0 kt at 0 ft is not an aircraft's state.
fn unmeasured(r: &Track) -> bool {
    r.vx_e2 == Some(0) && r.vy_e2 == Some(0) && r.alt_ft == Some(0)
}

/// The records of a reference by time, producing TRACON and track number.
pub type RefKeys = HashSet<(i64, [u8; 4], u32)>;

/// What the reference says of its own records: the ones it marked as coasting, and the ones of a
/// track starting (`new`) or ending (`drop`), which hold no measurement.
#[derive(Clone, Debug, Default)]
pub struct RefFlags {
    pub coasting: RefKeys,
    pub placeholder: RefKeys,
}

/// The track figures of a comparison, gathered from the records a part at a time.
pub struct Tracks {
    split: bool,
    ind: Figure,
    dep: Figure,
    radar_only: (u64, u64),
    adj: (SpeedAdj, SpeedAdj),
    trk: (TrackAdj, TrackAdj),
    listed: Vec<Difference>,
    /// What the paths and the reports said of pairs, which the report counts.
    said: Said,
    pub totals: Totals,
}

impl Tracks {
    pub fn new(label: (&'static str, &'static str), split: bool) -> Self {
        Self {
            split,
            ind: Figure::new(label.0, Basis::Independent),
            dep: Figure::new(label.1, Basis::Consistency),
            radar_only: (0, 0),
            adj: Default::default(),
            trk: Default::default(),
            listed: Vec::new(),
            said: Said::default(),
            totals: Totals::default(),
        }
    }

    /// Grades `records` against `frames` and adds the outcomes. The pairs the paths are to judge
    /// are returned.
    pub fn add(
        &mut self,
        records: &mut [Track],
        frames: impl IntoIterator<Item = (i64, Vec<(u32, Own)>)>,
        adsb: &AdsbTimes,
        flags: &RefFlags,
    ) -> Vec<PathCheck> {
        let Self {
            split,
            ind,
            dep,
            radar_only: (ind_radar_only, dep_radar_only),
            adj: (ind_adj, dep_adj),
            trk: (ind_trk, dep_trk),
            listed,
            said: _,
            totals,
        } = self;
        let split = *split;
        let mut checks = Vec::new();
        let graded = crate::grade::grade_with(records, frames, &mut |o| match o {
            Outcome::Unmatched { record, by_address } => {
                let independent = split && record.adsb == Some(false);
                let fig: &mut Figure = if independent { ind } else { dep };
                let (Some(addr), true) = (record.addr.filter(|a| *a != 0), by_address) else {
                    // A record with no address that no track of ours matches: radar only. This feed
                    // carries no source for it, so it is not a difference by itself.
                    if independent {
                        *ind_radar_only += 1;
                    } else {
                        *dep_radar_only += 1;
                    }
                    return;
                };
                fig.compared += 1;
                let class = input_class(adsb, addr, record.time_ms)
                    .or_else(|| causes::no_track(adsb, addr, record.time_ms))
                    .unwrap_or(Class::Unexplained);
                fig.differ(class);
                listed.push(Difference {
                    output: fig.output,
                    class,
                    time_ms: record.time_ms,
                    key: hex6(Some(addr)),
                    detail: "reference has the address, the session has no track of it".to_string(),
                });
            }
            Outcome::Matched {
                record,
                own,
                diff,
                gross: is_gross,
                ours_addr,
                by_address,
            } => {
                let independent = split && record.adsb == Some(false);
                let fig: &mut Figure = if independent { ind } else { dep };
                fig.compared += 1;
                if !is_gross {
                    fig.agree += 1;
                    return;
                }
                let key = record.track_num.map(|n| (record.time_ms, record.src, n));
                let coasted = key.is_some_and(|k| flags.coasting.contains(&k));
                let no_measure =
                    unmeasured(record) && key.is_some_and(|k| flags.placeholder.contains(&k));
                let class = if coasted {
                    Class::Coasting
                } else if no_measure {
                    Class::NoMeasure
                } else if let Some(c) = judge_speed(
                    record,
                    &own,
                    &diff,
                    (ours_addr, by_address),
                    adsb,
                    if independent { ind_adj } else { dep_adj },
                ) {
                    c
                } else if let Some(c) = judge_track(
                    record,
                    &own,
                    &diff,
                    (ours_addr, by_address),
                    adsb,
                    if independent { ind_trk } else { dep_trk },
                ) {
                    c
                } else {
                    record
                        .addr
                        .filter(|a| *a != 0)
                        .and_then(|a| {
                            input_class(adsb, a, record.time_ms)
                                .or_else(|| causes::own_times(adsb, ours_addr, record, &own))
                        })
                        .unwrap_or(Class::Unexplained)
                };
                fig.differ(class);
                let pair = PathCheck {
                    output: fig.output,
                    suspect: false,
                    counted: true,
                    record: *record,
                    addr: ours_addr,
                    own,
                    listed: matches!(
                        class,
                        Class::Unexplained | Class::ReferenceSpeedOff | Class::ReferenceTrackOff
                    )
                    .then_some(listed.len()),
                    older: None,
                };
                note_checks(&mut checks, pair, class, independent, adsb);
                listed.push(Difference {
                    output: fig.output,
                    class,
                    time_ms: record.time_ms,
                    key: hex6(record.addr),
                    detail: format!(
                        "position {:.2} NM, speed {}, track {}, reference speed {} ours {}, reference altitude {} ours {}",
                        diff.position_nm,
                        diff.speed_kt
                            .map_or("-".to_string(), |v| format!("{v:.0} kt")),
                        diff.track_deg
                            .map_or("-".to_string(), |v| format!("{v:.0} deg")),
                        speeds_kt(record, &own).map_or("-".to_string(), |v| format!("{:.0} kt", v.0)),
                        speeds_kt(record, &own).map_or("-".to_string(), |v| format!("{:.0} kt", v.1)),
                        record.alt_ft.map_or("-".to_string(), |v| format!("{v} ft")),
                        own.alt_ft,
                    ),
                });
            }
        });
        totals.absorb(graded);
        checks
    }

    /// Takes what the paths said of pairs: a class moves the pair out of the unexplained, one the
    /// reference's positions contradict is taken back, and what stays is counted by why.
    pub fn judged(&mut self, judged: &[(PathCheck, Judged)]) {
        for (pair, said) in judged {
            let independent = self.split && pair.output == self.ind.output;
            let class = self.said.note(independent, *said);
            let Some(d) = pair.listed.and_then(|at| self.listed.get_mut(at)) else {
                continue;
            };
            let old = std::mem::replace(&mut d.class, class);
            let fig = if independent {
                &mut self.ind
            } else {
                &mut self.dep
            };
            if let Some(n) = fig.classes.get_mut(&old) {
                *n -= 1;
            }
            fig.differ(class);
            fig.classes.retain(|_, n| *n > 0);
        }
    }

    /// The two figures, their distributions and what is listed, into the report.
    pub fn finish(mut self, report: &mut Report) -> Totals {
        for (adj, fig) in [(&self.adj.0, &self.ind), (&self.adj.1, &self.dep)] {
            for (t, addr, reference, ours, arbiter) in &adj.suspects {
                self.listed.push(Difference {
                    output: fig.output,
                    class: Class::Unexplained,
                    time_ms: *t,
                    key: format!("tracker suspect {}", hex6(Some(*addr))),
                    detail: format!(
                        "reference {reference:.0} kt, ours {ours:.0} kt, the aircraft's own ground speed {arbiter:.0} kt"
                    ),
                });
            }
        }
        for (independent, fig) in [(true, &mut self.ind), (false, &mut self.dep)] {
            let lines = self.said.lines(independent, fig.unexplained());
            fig.other.extend(lines);
        }
        self.ind.other.extend(self.adj.0.lines());
        self.dep.other.extend(self.adj.1.lines());
        self.ind.other.extend(self.trk.0.lines());
        self.dep.other.extend(self.trk.1.lines());
        finish_tracks(
            (self.ind, self.dep),
            self.radar_only,
            self.split,
            &mut self.totals,
            self.listed,
            report,
        );
        self.totals
    }
}

/// The figures of [`Tracks`] with their counts and distributions, into the report.
fn finish_tracks(
    figures: (Figure, Figure),
    radar_only: (u64, u64),
    split: bool,
    totals: &mut Totals,
    listed: Vec<Difference>,
    report: &mut Report,
) {
    let (mut ind, mut dep) = figures;
    ind.other
        .push(("radar-only records, no address, not matched", radar_only.0));
    dep.other
        .push(("radar-only records, no address, not matched", radar_only.1));
    ind.text.push(
        "distributions of the matched pairs, independent set (altitude above FL180 only):"
            .to_string(),
    );
    let text = grade_text(totals);
    for line in text.lines().filter(|l| l.starts_with("independent")) {
        ind.text.push(line.to_string());
    }
    dep.text
        .push("distributions of every matched pair of the reference:".to_string());
    for line in text.lines().filter(|l| l.starts_with("all")) {
        dep.text.push(line.to_string());
    }
    if split {
        report.figures.push(ind);
    }
    report.figures.push(dep);
    for d in listed {
        report.list(d);
    }
}

/// The names of the two figures against STARS's records and of the two against SFDPS's positions.
pub fn compare_tracks_labels() -> [(&'static str, &'static str); 2] {
    [
        (
            "tracks: STDDS records with adsb false against the session",
            "tracks: STDDS records with adsb true against the session",
        ),
        (
            "tracks: SFDPS positions, independent set (none: the feed carries no independence flag)",
            "tracks: SFDPS positions against the session",
        ),
    ]
}

/// The plan of a STARS record and its minute, which are compared once; `None` when it names none.
pub fn plan_minute(s: &Stars) -> Option<(String, i64)> {
    let key = s
        .gufi_key
        .map_or_else(|| callsign(&s.acid), |k| format!("{k:016x}"));
    (!key.is_empty()).then(|| (key, s.track.time_ms.div_euclid(60_000)))
}

/// A sample of one of our tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub time_ms: i64,
    pub addr: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub alt_ft: i32,
}

/// The samples of our tracks, one every [`SAMPLE_S`] seconds of the update times.
pub fn samples(frames: &[(i64, Vec<(u32, Own)>)]) -> Vec<Sample> {
    let mut out = Vec::new();
    let mut next = i64::MIN;
    for (t_ns, tracks) in frames {
        let t_ms = t_ns.div_euclid(1_000_000);
        if t_ms < next {
            continue;
        }
        next = t_ms.div_euclid(SAMPLE_S * 1000) * SAMPLE_S * 1000 + SAMPLE_S * 1000;
        for (addr, o) in tracks {
            out.push(Sample {
                time_ms: t_ms,
                addr: *addr,
                lat_e7: o.lat_e7,
                lon_e7: o.lon_e7,
                alt_ft: o.alt_ft,
            });
        }
    }
    out
}

/// Our tracks looked for in the reference: the other direction of the comparison. A track of ours
/// is found when the reference holds a record of its address within [`FIND_S`], or a record within
/// the gate and [`FIND_S`] / 2 of the sample. One that is not found is classed: on the ground, a VFR
/// code (STARS tracks few of them), over a cell no radar covers, or unexplained.
pub fn ours_in_reference(
    ours: &[Sample],
    reference: &[Track],
    adsb: &AdsbTimes,
    cover: &Cover,
    report: &mut Report,
) {
    let mut by_addr: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut grid: GateGrid = HashMap::new();
    for r in reference {
        if let Some(a) = r.addr.filter(|a| *a != 0) {
            by_addr.entry(a).or_default().push(r.time_ms);
        }
        let key = (
            r.lat_e7.div_euclid(1_000_000),
            r.lon_e7.div_euclid(1_000_000),
            r.time_ms.div_euclid(15_000),
        );
        grid.entry(key).or_default().push((r.lat_e7, r.lon_e7));
    }
    for v in by_addr.values_mut() {
        v.sort_unstable();
    }
    let mut fig = Figure::new("our tracks found in the STDDS records", Basis::Independent);
    for s in ours {
        fig.compared += 1;
        if near(by_addr.get(&s.addr), s.time_ms, FIND_S * 1000) {
            fig.agree += 1;
            continue;
        }
        if gate_hit(&grid, s) {
            fig.agree += 1;
            continue;
        }
        let class = if near(adsb.ground.get(&s.addr), s.time_ms, ADSB_NEAR_S * 1000) {
            Class::Ground
        } else if near(adsb.vfr.get(&s.addr), s.time_ms, 60_000) {
            Class::VfrCode
        } else if !cover.covers(s.lat_e7, s.lon_e7, s.alt_ft) {
            Class::OutsideCover
        } else {
            causes::not_recorded(adsb, s.addr, s.time_ms, cover.addresses.contains(&s.addr))
        };
        fig.differ(class);
        report.list(Difference {
            output: fig.output,
            class,
            time_ms: s.time_ms,
            key: hex6(Some(s.addr)),
            detail: format!(
                "our track has no STDDS record of its address or position, ours at {} ft",
                s.alt_ft
            ),
        });
    }
    report.figures.push(fig);
}

/// Our STDDS records by 1 degree cell and 15 s slot: latitude and longitude in e7 degrees.
type GateGrid = HashMap<(i32, i32, i64), Vec<(i32, i32)>>;

fn gate_hit(grid: &GateGrid, s: &Sample) -> bool {
    let (la, lo, t) = (
        s.lat_e7.div_euclid(1_000_000),
        s.lon_e7.div_euclid(1_000_000),
        s.time_ms.div_euclid(15_000),
    );
    for dt in -1..=1i64 {
        for dla in -1..=1i32 {
            for dlo in -1..=1i32 {
                let Some(v) = grid.get(&(la + dla, lo + dlo, t + dt)) else {
                    continue;
                };
                if v.iter().any(|(a, b)| {
                    crate::grade::distance_nm((*a, *b), (s.lat_e7, s.lon_e7))
                        <= crate::grade::GATE_NM
                }) {
                    return true;
                }
            }
        }
    }
    false
}

/// A line of the session's `flights.tsv`. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ours {
    pub time_ms: i64,
    pub gufi: u128,
    pub addr: Option<u32>,
    pub centre: String,
    pub callsign: String,
    pub plan_state: u8,
    pub assigned_form: u8,
    pub assigned_a: i32,
    pub assigned_b: i32,
    pub interim_form: u8,
    pub interim_a: i32,
    pub owner: String,
    pub handoff_state: u8,
    pub handoff_from: String,
    pub handoff_to: String,
    pub handoff_accepted: String,
    pub doubt: u8,
}

/// The lines of `flights.tsv`, the header skipped; a line that does not parse is an error.
pub fn parse_flights(text: &str) -> Result<Vec<Ours>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        let get = |i: usize| {
            f.get(i)
                .copied()
                .ok_or(format!("flights.tsv line {}: short", n + 1))
        };
        let num = |i: usize| -> Result<i64, String> {
            get(i)?
                .parse::<i64>()
                .map_err(|_| format!("flights.tsv line {}: field {i} is not a number", n + 1))
        };
        out.push(Ours {
            time_ms: num(0)?.div_euclid(1_000_000),
            gufi: u128::from_str_radix(get(1)?, 16)
                .map_err(|_| format!("flights.tsv line {}: bad GUFI", n + 1))?,
            addr: match get(2)? {
                "-" => None,
                h => Some(
                    u32::from_str_radix(h, 16)
                        .map_err(|_| format!("flights.tsv line {}: bad address", n + 1))?,
                ),
            },
            centre: get(3)?.to_string(),
            callsign: get(4)?.to_string(),
            plan_state: u8::try_from(num(5)?).unwrap_or(0),
            assigned_form: u8::try_from(num(6)?).unwrap_or(0),
            assigned_a: i32::try_from(num(7)?).unwrap_or(0),
            assigned_b: i32::try_from(num(8)?).unwrap_or(0),
            interim_form: u8::try_from(num(9)?).unwrap_or(0),
            interim_a: i32::try_from(num(10)?).unwrap_or(0),
            owner: get(11)?.to_string(),
            handoff_state: u8::try_from(num(12)?).unwrap_or(0),
            handoff_from: get(13)?.to_string(),
            handoff_to: get(14)?.to_string(),
            handoff_accepted: get(15)?.to_string(),
            doubt: u8::try_from(num(16)?).unwrap_or(0),
        });
    }
    Ok(out)
}

/// Our flights by GUFI, each in time order.
pub struct Table {
    by_gufi: HashMap<u128, Vec<Ours>>,
}

impl Table {
    pub fn new(lines: Vec<Ours>) -> Self {
        let mut by_gufi: HashMap<u128, Vec<Ours>> = HashMap::new();
        for l in lines {
            by_gufi.entry(l.gufi).or_default().push(l);
        }
        for v in by_gufi.values_mut() {
            v.sort_by_key(|l| l.time_ms);
        }
        Self { by_gufi }
    }

    /// What the table held of the flight at `t_ms`: its last line at or before.
    pub fn at(&self, gufi: u128, t_ms: i64) -> Option<&Ours> {
        let v = self.by_gufi.get(&gufi)?;
        let i = v.partition_point(|l| l.time_ms <= t_ms);
        v.get(i.checked_sub(1)?)
    }

    /// Every line of one flight, in time order.
    pub fn lines_of(&self, gufi: u128) -> &[Ours] {
        self.by_gufi.get(&gufi).map_or(&[], Vec::as_slice)
    }

    /// Every address a line of the table carries.
    pub fn addresses(&self) -> impl Iterator<Item = u32> + '_ {
        self.by_gufi.values().flatten().filter_map(|l| l.addr)
    }

    pub fn flights(&self) -> usize {
        self.by_gufi.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Ours> {
        self.by_gufi.values().flatten()
    }
}

/// A zero padded unit and sector pair as `UNIT/SECTOR`, as `flights.tsv` writes it.
pub fn unit_sector(v: &[u8; 8]) -> String {
    let code = |b: &[u8]| -> String {
        let n = b.iter().position(|x| *x == 0).unwrap_or(b.len());
        b.get(..n)
            .unwrap_or(&[])
            .iter()
            .map(|c| {
                if c.is_ascii_graphic() {
                    char::from(*c)
                } else {
                    '?'
                }
            })
            .collect()
    };
    format!(
        "{}/{}",
        code(v.get(..4).unwrap_or(&[])),
        code(v.get(4..).unwrap_or(&[]))
    )
}

/// The callsign of a row as the join compares it: trimmed and upper case.
pub fn callsign(c: &[u8; 8]) -> String {
    let n = c.iter().position(|x| *x == 0).unwrap_or(c.len());
    String::from_utf8_lossy(c.get(..n).unwrap_or(&[]))
        .trim()
        .to_ascii_uppercase()
}

/// Our assigned altitude form and values for a published form: `None` for a form this check does not
/// compare (altitude at a fix, which the row does not keep whole).
pub fn our_form(published: u8, a_ft: i32, b_ft: i32) -> Option<(u8, i32, i32)> {
    Some(match published {
        oa_fixm::ALT_FORM_SIMPLE => (oa_flight::ALT_SIMPLE, a_ft, 0),
        oa_fixm::ALT_FORM_VFR_PLUS => (oa_flight::ALT_VFR_ON_TOP_PLUS, a_ft, 0),
        oa_fixm::ALT_FORM_VFR => (oa_flight::ALT_VFR, 0, 0),
        oa_fixm::ALT_FORM_BLOCK => (oa_flight::ALT_BLOCK, a_ft, b_ft),
        _ => return None,
    })
}

/// Our plan state for a published status (`Events::status`): active is active or departed.
pub fn status_matches(published: u8, ours: u8) -> bool {
    match published {
        oa_fixm::STATUS_PROPOSED => ours == oa_flight::ST_PROPOSED,
        oa_fixm::STATUS_ACTIVE => ours == oa_flight::ST_ACTIVE || ours == oa_flight::ST_DEPARTED,
        oa_fixm::STATUS_COMPLETED => ours == oa_flight::ST_COMPLETED,
        oa_fixm::STATUS_CANCELLED => ours == oa_flight::ST_CANCELLED,
        oa_fixm::STATUS_DROPPED => ours == oa_flight::ST_DROPPED,
        _ => false,
    }
}

/// What the published messages of a flight say, in the order they were received.
fn by_flight(rows: &[Eram]) -> BTreeMap<u128, Vec<&Eram>> {
    let mut m: BTreeMap<u128, Vec<&Eram>> = BTreeMap::new();
    for r in rows {
        m.entry(r.gufi).or_default().push(r);
    }
    m
}

/// The three fields of the flight data that are compared message by message.
#[derive(Clone, Copy)]
enum Field {
    Assigned,
    Owner,
    Status,
}

impl Field {
    /// Whether the message carries the field.
    fn present(self, m: &Eram) -> bool {
        match self {
            Field::Assigned => m.assigned_form != 0,
            Field::Owner => m.controlling.is_some(),
            Field::Status => m.status != 0,
        }
    }
}

/// One field's figure and the counts that go beside it.
struct FieldRun {
    fig: Figure,
    superseded: u64,
    other_centre: u64,
    newest_ts: i64,
}

impl FieldRun {
    fn new(output: &'static str) -> Self {
        Self {
            fig: Figure::new(output, Basis::Consistency),
            superseded: 0,
            other_centre: 0,
            newest_ts: i64::MIN,
        }
    }

    fn finish(mut self) -> Figure {
        self.fig.other.push((
            "samples dropped: a later message of the flight inside the lag",
            self.superseded,
        ));
        self.fig.other.push((
            "messages of another centre's flights, not kept by design, not compared",
            self.other_centre,
        ));
        self.fig
    }
}

/// Whether a published status is one that ends a plan.
pub(crate) fn ended(status: u8) -> bool {
    matches!(
        status,
        oa_fixm::STATUS_COMPLETED | oa_fixm::STATUS_CANCELLED | oa_fixm::STATUS_DROPPED
    )
}

/// The flights ERAM published under the run's centre and whether the session holds each.
fn held_figure(flights: &BTreeMap<u128, Vec<&Eram>>, ours: &Table, report: &mut Report) -> Figure {
    let mut held = Figure::new(report.centre.held_output, Basis::Consistency);
    let centre = report.centre;
    for (gufi, msgs) in flights {
        let own: Vec<&&Eram> = msgs
            .iter()
            .filter(|m| m.centre == centre.feed_code())
            .collect();
        let Some(first) = own.first() else { continue };
        held.compared += 1;
        if ours.at(*gufi, i64::MAX).is_some() {
            held.agree += 1;
            continue;
        }
        let class = unfed_class(msgs, first, false, ours, report).unwrap_or(Class::Unexplained);
        held.differ(class);
        report.list(Difference {
            output: held.output,
            class,
            time_ms: first.recv_ms,
            key: format!("{gufi:032x} {}", callsign(&first.callsign)),
            detail: format!(
                "{} {} messages, statuses {:?}, assigned forms {:?}",
                own.len(),
                centre.id,
                own.iter().map(|m| m.status).collect::<BTreeSet<_>>(),
                own.iter().map(|m| m.assigned_form).collect::<BTreeSet<_>>()
            ),
        });
    }
    held
}

/// Whether our record has what the message published, with the detail and the class of a
/// difference. `None` when the form is one that is not compared.
fn judge(field: Field, m: &Eram, held: Option<&Ours>) -> Option<(bool, String, Class)> {
    let Some(h) = held else {
        return Some((
            false,
            "no flight of that key in our table".to_string(),
            Class::Unexplained,
        ));
    };
    match field {
        Field::Assigned => {
            let (form, a, b) = our_form(m.assigned_form, m.assigned_ft, m.assigned_hi_ft)?;
            let class = if h.doubt & oa_flight::DOUBT_ASSIGNED != 0 {
                Class::FieldMalformed
            } else {
                Class::Unexplained
            };
            Some((
                (h.assigned_form, h.assigned_a, h.assigned_b) == (form, a, b),
                format!(
                    "published form {} {} {}, ours {} {} {}",
                    form, a, b, h.assigned_form, h.assigned_a, h.assigned_b
                ),
                class,
            ))
        }
        Field::Owner => {
            let theirs = m.controlling.map(|c| unit_sector(&c)).unwrap_or_default();
            Some((
                h.owner == theirs || theirs.starts_with("???"),
                format!("published {theirs}, ours {}", h.owner),
                Class::Unexplained,
            ))
        }
        Field::Status => Some((
            status_matches(m.status, h.plan_state),
            format!("published status {}, ours {}", m.status, h.plan_state),
            Class::Unexplained,
        )),
    }
}

/// One message's sample of one field of one flight.
fn sample_field(
    field: Field,
    run: &mut FieldRun,
    msgs: &[&Eram],
    i: usize,
    ours: &Table,
    report: &mut Report,
) {
    let Some(m) = msgs.get(i) else { return };
    if !field.present(m) {
        return;
    }
    // The session keeps its own centre's copy only, so no other copy supersedes or dates a sample.
    let own = report.centre.feed_code();
    if m.centre != own {
        run.other_centre += 1;
        return;
    }
    let t_check = m.recv_ms + LAG_S * 1000;
    // A message older than one already received for the field: the record keeps the newer value
    // by design, so the sample says nothing.
    let out_of_order = m.ts_ms < run.newest_ts;
    run.newest_ts = run.newest_ts.max(m.ts_ms);
    let mut after = msgs.iter().skip(i + 1).filter(|n| n.centre == own);
    if after.any(|n| n.recv_ms <= t_check && field.present(n)) {
        run.superseded += 1;
        return;
    }
    run.fig.compared += 1;
    if out_of_order {
        run.fig.differ(Class::OutOfOrder);
        return;
    }
    let held = ours.at(m.gufi, t_check);
    let Some((ok, detail, mut class)) = judge(field, m, held) else {
        run.fig.compared -= 1;
        run.fig
            .other
            .push(("altitude form not compared (altitude at a fix)", 1));
        return;
    };
    if ok {
        run.fig.agree += 1;
    } else {
        let owner = matches!(field, Field::Owner);
        if class == Class::Unexplained && owner && taken_in_lag(msgs, m, held, t_check) {
            class = Class::ControlTakenInLag;
        }
        if class == Class::Unexplained {
            class = unfed_class(msgs, m, held.is_some(), ours, report).unwrap_or(class);
        }
        run.fig.differ(class);
        report.list(Difference {
            output: run.fig.output,
            class,
            time_ms: m.recv_ms,
            key: format!("{:032x} {}", m.gufi, callsign(&m.callsign)),
            detail,
        });
    }
}

/// Whether the unit our record shows at `t_check` took control, by a message of this copy,
/// after `m` and before the record was read.
fn taken_in_lag(msgs: &[&Eram], m: &Eram, held: Option<&Ours>, t_check: i64) -> bool {
    let Some(h) = held else { return false };
    msgs.iter().any(|n| {
        n.centre == m.centre
            && n.recv_ms > m.recv_ms
            && n.recv_ms <= t_check
            && matches!(
                n.handoff_event,
                oa_fixm::HANDOFF_ACCEPTANCE | oa_fixm::HANDOFF_TAKE_CONTROL
            )
            && n.accepting.is_some_and(|u| unit_sector(&u) == h.owner)
    })
}

/// Whether the offer `m` was shown, and by `t_check` the receiving unit had the flight.
fn done_in_lag(
    m: &Eram,
    held: Option<&Ours>,
    lines: &[Ours],
    to: Option<&str>,
    t_check: i64,
) -> bool {
    let offer = matches!(
        m.handoff_event,
        oa_fixm::HANDOFF_INITIATION | oa_fixm::HANDOFF_UPDATE
    );
    let Some(to) = to.filter(|_| offer) else {
        return false;
    };
    held.is_some_and(|h| h.handoff_state == oa_flight::HO_NONE && h.owner == to)
        && lines.iter().any(|l| {
            (m.recv_ms - 1000..=t_check).contains(&l.time_ms)
                && l.handoff_state == oa_flight::HO_OFFERED
                && l.handoff_to == to
        })
}

/// The flight data of the session set against what ERAM published (SFDPS): the assigned altitude,
/// the controlling unit and the plan status, each read from our table [`LAG_S`] seconds after a
/// message that carries it. SFDPS is an input of the session, so the figures are checks of the
/// handling (the adapter, the record, the replay), not evidence.
pub fn compare_flight_data(rows: &[Eram], ours: &Table, report: &mut Report) {
    let flights = by_flight(rows);
    let held = held_figure(&flights, ours, report);
    let mut assigned = FieldRun::new("flight data: assigned altitude, SFDPS against the session");
    let mut owner = FieldRun::new("flight data: controlling unit, SFDPS against the session");
    let mut status = FieldRun::new("flight data: plan status, SFDPS against the session");
    for msgs in flights.values() {
        for (field, run) in [
            (Field::Assigned, &mut assigned),
            (Field::Owner, &mut owner),
            (Field::Status, &mut status),
        ] {
            run.newest_ts = i64::MIN;
            for i in 0..msgs.len() {
                sample_field(field, run, msgs, i, ours, report);
            }
        }
    }
    report
        .figures
        .extend([held, assigned.finish(), owner.finish(), status.finish()]);
}

/// Whether the offer of the handoff a message at `i` belongs to is in another centre's copy of the
/// flight and in none of the run's centre `own`: SFDPS carries each centre's copy of a flight, and
/// the session keeps its own only.
fn offer_only_in_other_copy(msgs: &[&Eram], i: usize, own: [u8; 4]) -> bool {
    // The unit the event names: a retraction or a failure names none, and any offer is its own.
    let unit = msgs.get(i).and_then(|m| match m.handoff_event {
        oa_fixm::HANDOFF_ACCEPTANCE | oa_fixm::HANDOFF_TAKE_CONTROL => m.accepting,
        oa_fixm::HANDOFF_INITIATION | oa_fixm::HANDOFF_UPDATE => m.receiving,
        _ => None,
    });
    let offers = |in_own: bool| {
        msgs.iter().take(i).any(|p| {
            p.handoff_event == oa_fixm::HANDOFF_INITIATION
                && (p.centre == own) == in_own
                && unit.is_none_or(|u| p.receiving == Some(u))
        })
    };
    offers(false) && !offers(true)
}

/// What a handoff event leaves our record as, by our state machine.
/// The state, and the from, to and accepting units, an event leaves.
type Expect = (u8, Option<String>, Option<String>, Option<String>);

fn handoff_expect(m: &Eram) -> Option<Expect> {
    let u = |x: Option<[u8; 8]>| x.map(|v| unit_sector(&v));
    Some(match m.handoff_event {
        oa_fixm::HANDOFF_INITIATION => (1, u(m.transferring), u(m.receiving), None),
        oa_fixm::HANDOFF_UPDATE => (1, None, u(m.receiving), None),
        // The accepting unit is the one the record then holds as offered to (OA-FLT-088).
        oa_fixm::HANDOFF_ACCEPTANCE => (2, None, u(m.accepting), u(m.accepting)),
        oa_fixm::HANDOFF_RETRACTION | oa_fixm::HANDOFF_FAILURE | oa_fixm::HANDOFF_TAKE_CONTROL => {
            (0, None, None, None)
        }
        _ => return None,
    })
}

/// The handoffs the session computed against the handoff events ERAM published. Each event is read
/// at our record [`LAG_S`] seconds after it: initiation and update leave it offered (to the unit
/// named), acceptance leaves it accepted by the unit named, retraction, failure and take control
/// leave none, and take control leaves the named unit the owner. SFDPS is the only publisher of
/// handoffs and an input of the session, so the figure is a check of the handoff state machine.
pub fn compare_handoffs(rows: &[Eram], ours: &Table, report: &mut Report) {
    let mut fig = Figure::new(
        "handoffs: SFDPS events against the session's handoff state",
        Basis::Consistency,
    );
    let flights = by_flight(rows);
    let own = report.centre.feed_code();
    let mut dropped = 0u64;
    let mut other_centre = 0u64;
    let mut from_differs = 0u64;
    for (gufi, msgs) in &flights {
        let mut newest_ts = i64::MIN;
        let mut initiated_in_run = false;
        for (i, m) in msgs.iter().enumerate() {
            if m.handoff_event == 0 {
                continue;
            }
            let Some((state, from, to, accepted)) = handoff_expect(m) else {
                continue;
            };
            // An acceptance is of an offer before the run when no earlier initiation or update
            // of the flight, in any centre's copy, names the accepting unit as the receiving one.
            let before_run = if m.handoff_event == oa_fixm::HANDOFF_ACCEPTANCE {
                !msgs.iter().take(i).any(|p| {
                    matches!(
                        p.handoff_event,
                        oa_fixm::HANDOFF_INITIATION | oa_fixm::HANDOFF_UPDATE
                    ) && p.receiving.is_some_and(|r| Some(r) == m.accepting)
                })
            } else {
                !initiated_in_run && m.handoff_event != oa_fixm::HANDOFF_INITIATION
            };
            initiated_in_run |= m.handoff_event == oa_fixm::HANDOFF_INITIATION;
            if m.centre != own {
                other_centre += 1;
                continue;
            }
            // Order and supersession are of the session's own copy, the only one it keeps.
            let out_of_order = m.ts_ms < newest_ts;
            newest_ts = newest_ts.max(m.ts_ms);
            let t_check = m.recv_ms + LAG_S * 1000;
            let mut after = msgs.iter().skip(i + 1).filter(|n| n.centre == own);
            if after.any(|n| n.recv_ms <= t_check && n.handoff_event != 0) {
                dropped += 1;
                continue;
            }
            fig.compared += 1;
            if out_of_order {
                fig.differ(Class::OutOfOrder);
                continue;
            }
            let held = ours.at(*gufi, t_check);
            // The session offers from the unit that owns the flight, so the transferring unit
            // the feed names is counted apart, not compared.
            if from
                .as_ref()
                .is_some_and(|f| held.is_some_and(|h| *f != h.handoff_from))
            {
                from_differs += 1;
            }
            // An acceptance followed within the lag by the unit becoming the controlling unit
            // leaves no handoff: the flight table ends a handoff the owner change completes.
            let completed = m.handoff_event == oa_fixm::HANDOFF_ACCEPTANCE
                && held.is_some_and(|h| {
                    h.handoff_state == 0 && accepted.as_ref().is_some_and(|a| *a == h.owner)
                });
            let ok = completed
                || held.is_some_and(|h| {
                    h.handoff_state == state
                        && to.as_ref().is_none_or(|t| *t == h.handoff_to)
                        && accepted.as_ref().is_none_or(|a| *a == h.handoff_accepted)
                        && (m.handoff_event != oa_fixm::HANDOFF_TAKE_CONTROL
                            || m.accepting.is_none_or(|a| unit_sector(&a) == h.owner))
                });
            if ok {
                fig.agree += 1;
                continue;
            }
            let class = if before_run && held.is_none_or(|h| h.handoff_state == 0) {
                Class::NoOfferPublished
            } else if held.is_none_or(|h| h.handoff_state == 0)
                && m.handoff_event != oa_fixm::HANDOFF_INITIATION
                && offer_only_in_other_copy(msgs, i, own)
            {
                Class::OfferInOtherCopy
            } else if done_in_lag(m, held, ours.lines_of(*gufi), to.as_deref(), t_check) {
                Class::DoneInLag
            } else {
                unfed_class(msgs, m, held.is_some(), ours, report).unwrap_or(Class::Unexplained)
            };
            fig.differ(class);
            report.list(Difference {
                output: fig.output,
                class,
                time_ms: m.recv_ms,
                key: format!("{gufi:032x} {}", callsign(&m.callsign)),
                detail: format!(
                    "event {}, expected state {state}, published to {} accepted {}, ours {}",
                    m.handoff_event,
                    to.as_deref().unwrap_or("-"),
                    accepted.as_deref().unwrap_or("-"),
                    held.map_or("no flight".to_string(), |h| format!(
                        "state {} from {} to {} accepted {} owner {}",
                        h.handoff_state, h.handoff_from, h.handoff_to, h.handoff_accepted, h.owner
                    ))
                ),
            });
        }
    }
    fig.other.push((
        "events dropped: a later event of the flight inside the lag",
        dropped,
    ));
    fig.other.push((
        "events of another centre's flights, not kept by design, not compared",
        other_centre,
    ));
    fig.other.push((
        "events whose transferring unit differs from the offering unit the session holds (not compared)",
        from_differs,
    ));
    report.figures.push(fig);
    crate::shadow_lost::lost_handoffs(&flights, ours, report);
}

/// Where the session's flights are looked up for a STARS plan: by the SFDPS GUFI the plan carries
/// (`enhancedData/sfdpsGufi`) when it has one the SFDPS capture also carries, else by callsign.
struct StarsFlights<'a> {
    ours: &'a Table,
    by_call: HashMap<String, Vec<&'a Ours>>,
    sfdps_calls: HashSet<String>,
    own_calls: HashSet<String>,
    own_gufis: HashSet<u128>,
    gufi_of: &'a HashMap<u64, u128>,
    /// The controlling units this centre's copy of each flight named, by the time received.
    units: HashMap<u128, Vec<(i64, String)>>,
}

/// The flights found for one STARS record, the class a failure to find one takes, and whether the
/// SFDPS GUFI made the join.
struct Found<'a> {
    flights: Vec<&'a Ours>,
    missing: Class,
    by_gufi: bool,
    /// The flight the plan's GUFI names in the capture.
    gufi: Option<u128>,
}

impl Found<'_> {
    /// The class of finding no flight of ours for the plan.
    fn absent(&self, published: &causes::Published, name: &str, t_ms: i64) -> Class {
        if self.missing == Class::Unexplained && published.first_after(self.gufi, name, t_ms) {
            Class::PublishedLater
        } else {
            self.missing
        }
    }
}

impl<'a> StarsFlights<'a> {
    fn new(sfdps: &[Eram], own: [u8; 4], ours: &'a Table, gufi_of: &'a HashMap<u64, u128>) -> Self {
        let mut by_call: HashMap<String, Vec<&Ours>> = HashMap::new();
        for l in ours.iter() {
            by_call.entry(l.callsign.clone()).or_default().push(l);
        }
        let mut units: HashMap<u128, Vec<(i64, String)>> = HashMap::new();
        for r in sfdps.iter().filter(|r| r.centre == own) {
            if let Some(unit) = r.controlling {
                units
                    .entry(r.gufi)
                    .or_default()
                    .push((r.recv_ms, unit_sector(&unit)));
            }
        }
        Self {
            units,
            ours,
            by_call,
            sfdps_calls: sfdps.iter().map(|r| callsign(&r.callsign)).collect(),
            own_calls: sfdps
                .iter()
                .filter(|r| r.centre == own)
                .map(|r| callsign(&r.callsign))
                .collect(),
            own_gufis: sfdps
                .iter()
                .filter(|r| r.centre == own)
                .map(|r| r.gufi)
                .collect(),
            gufi_of,
        }
    }

    /// Why our owner of the flights and STARS's holder (the centre or not) differ, by what ERAM
    /// published: unexplained when we show another unit than the one it last named.
    fn holder_class(&self, flights: &[&Ours], centre: bool, t_ms: i64) -> Class {
        let held = |unit: &str| unit.starts_with('Z');
        let mut class = Class::NoUnitPublished;
        for f in flights {
            let Some(units) = self.units.get(&f.gufi) else {
                continue;
            };
            let at = units.partition_point(|u| u.0 <= t_ms);
            let named = at.checked_sub(1).and_then(|i| units.get(i));
            if f.doubt & oa_flight::DOUBT_OWNER != 0
                && named.is_some_and(|n| n.1.starts_with("???/"))
            {
                return Class::OwnerUnknown;
            }
            let near = units
                .iter()
                .any(|u| (u.0 - t_ms).abs() <= UNIT_NEAR_MS && held(&u.1) == centre);
            if near {
                return Class::UnitChangeNear;
            }
            let Some(named) = named else {
                continue;
            };
            // Ours is none and the first unit named is too new to have been taken in.
            if f.owner == "/" && units.first().is_some_and(|u| u.0 > t_ms - LAG_S * 1000) {
                class = Class::UnitJustNamed;
                continue;
            }
            if named.1 != f.owner {
                return Class::Unexplained;
            }
            class = if held(&f.owner) {
                Class::EramKeepsCentre
            } else {
                Class::EramNamesTerminal
            };
        }
        class
    }

    fn find(&self, s: &Stars, acid: &str) -> Found<'_> {
        let t = s.track.time_ms;
        if let Some(k) = s.gufi_key {
            return match self.gufi_of.get(&k) {
                Some(g) => Found {
                    flights: self.ours.at(*g, t).into_iter().collect(),
                    // ERAM published the flight; only another centre's flights are left out by design.
                    missing: if self.own_gufis.contains(g) {
                        Class::Unexplained
                    } else {
                        Class::OtherCentre
                    },
                    by_gufi: true,
                    gufi: Some(*g),
                },
                None => Found {
                    flights: Vec::new(),
                    missing: Class::NotInCapture,
                    by_gufi: true,
                    gufi: None,
                },
            };
        }
        let mut latest: HashMap<u128, &Ours> = HashMap::new();
        for l in self.by_call.get(acid).into_iter().flatten() {
            if l.time_ms <= t {
                let e = latest.entry(l.gufi).or_insert(*l);
                if l.time_ms >= e.time_ms {
                    *e = *l;
                }
            }
        }
        let missing = if !self.sfdps_calls.contains(acid) {
            Class::NotInCapture
        } else if self.own_calls.contains(acid) {
            Class::Unexplained
        } else {
            Class::OtherCentre
        };
        Found {
            flights: latest.into_values().collect(),
            missing,
            by_gufi: false,
            gufi: None,
        }
    }
}

/// Whether one of the flights holds `theirs` as its assigned or its interim altitude (simple).
fn holds_altitude(flights: &[&Ours], theirs: i32) -> bool {
    flights.iter().any(|f| {
        (f.assigned_form == oa_flight::ALT_SIMPLE && f.assigned_a == theirs)
            || (f.interim_form == oa_flight::ALT_SIMPLE && f.interim_a == theirs)
    })
}

/// The class of a STARS assigned altitude that none of our flights holds.
fn altitude_class(flights: &[&Ours], theirs: i32) -> Class {
    if theirs == 0 {
        Class::NoneAssigned
    } else if flights
        .iter()
        .any(|f| f.doubt & oa_flight::DOUBT_ASSIGNED != 0)
    {
        Class::FieldMalformed
    } else if flights.iter().all(|f| {
        f.assigned_form != oa_flight::ALT_SIMPLE && f.interim_form != oa_flight::ALT_SIMPLE
    }) {
        Class::FormNotCompared
    } else {
        Class::Unexplained
    }
}

/// The flight data against what STARS published about the same flights (STDDS `flightPlan`):
/// STARS is not an input of the session, so these are the comparisons of flight data that are
/// independent. One sample per flight per minute: the address the plan carries against the one our
/// flight holds, the assigned altitude against our assigned or interim altitude, and who holds
/// the track (the centre `C`, or a position symbol) against our owner (a centre unit or not).
pub fn compare_with_stars(
    stars: &[Stars],
    sfdps: &[Eram],
    gufi_of: &HashMap<u64, u128>,
    (ours, names): (&Table, &Names),
    report: &mut Report,
) {
    let mut join = Figure::new(
        "join: STARS association of a plan to an address against ours",
        Basis::Independent,
    );
    let mut alt = Figure::new(
        "flight data: assigned altitude, STARS against the session",
        Basis::Independent,
    );
    let mut own = Figure::new(
        "ownership: STARS position symbol (centre or terminal) against the session's owner",
        Basis::Independent,
    );
    let lookup = StarsFlights::new(sfdps, report.centre.feed_code(), ours, gufi_of);
    let published = causes::Published::new(sfdps, report.centre.feed_code());
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    let (mut via_gufi, mut via_call, mut zero_alt, mut nonzero_alt) = (0u64, 0u64, 0u64, 0u64);
    for s in stars {
        let acid = callsign(&s.acid);
        let Some(plan) = plan_minute(s) else {
            continue;
        };
        let key = plan.0.clone();
        if !seen.insert(plan) {
            continue;
        }
        let found = lookup.find(s, &acid);
        if found.by_gufi {
            via_gufi += 1;
        } else {
            via_call += 1;
        }
        let name = if acid.is_empty() { key } else { acid };
        stars_join(&mut join, s, (&found, &published, names), &name, report);
        if let Some(theirs) = s.assigned_ft {
            stars_altitude(&mut alt, s, theirs, (&found, &published), &name, report);
            if theirs == 0 {
                zero_alt += 1;
            } else {
                nonzero_alt += 1;
            }
        }
        stars_owner(&mut own, s, (&lookup, &found), &name, report);
    }
    join.other
        .push(("plans found by the SFDPS GUFI they carry", via_gufi));
    join.other
        .push(("plans found by callsign (no GUFI in the record)", via_call));
    alt.other.push(("STARS assigned altitude 0", zero_alt));
    alt.other.push((
        "STARS assigned altitude above 0 (all in feet by the values: 1,000 ft steps and the ERAM figure)",
        nonzero_alt,
    ));
    report.figures.extend([join, alt, own]);
}

fn stars_join(
    join: &mut Figure,
    s: &Stars,
    (found, published, names): (&Found<'_>, &causes::Published, &Names),
    name: &str,
    report: &mut Report,
) {
    let Some(theirs) = s.track.addr.filter(|a| *a != 0) else {
        return;
    };
    join.compared += 1;
    let (class, detail) = if found.flights.is_empty() {
        (
            found.absent(published, name, s.track.time_ms),
            "STARS holds a plan with an address, the session holds no flight for it".to_string(),
        )
    } else if found.flights.iter().any(|f| f.addr == Some(theirs)) {
        join.agree += 1;
        return;
    } else if found.flights.iter().all(|f| f.addr.is_none()) {
        join.differ(Class::NoAddressInFeed);
        return;
    } else {
        (
            published.address_class(&found.flights, (theirs, name, s.track.time_ms), names),
            format!(
                "ours hold {}",
                found
                    .flights
                    .iter()
                    .map(|f| hex6(f.addr))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        )
    };
    join.differ(class);
    report.list(Difference {
        output: join.output,
        class,
        time_ms: s.track.time_ms,
        key: format!("{name} {theirs:06X}"),
        detail,
    });
}

fn stars_altitude(
    alt: &mut Figure,
    s: &Stars,
    theirs: i32,
    (found, published): (&Found<'_>, &causes::Published),
    name: &str,
    report: &mut Report,
) {
    alt.compared += 1;
    if holds_altitude(&found.flights, theirs) {
        alt.agree += 1;
        return;
    }
    let class = if found.flights.is_empty() {
        if theirs == 0 {
            Class::NoneAssigned
        } else {
            found.absent(published, name, s.track.time_ms)
        }
    } else {
        match altitude_class(&found.flights, theirs) {
            c @ (Class::Unexplained | Class::FormNotCompared) => published
                .altitude_class(&found.flights, theirs, s.track.time_ms)
                .unwrap_or(c),
            c => c,
        }
    };
    alt.differ(class);
    report.list(Difference {
        output: alt.output,
        class,
        time_ms: s.track.time_ms,
        key: name.to_string(),
        detail: format!(
            "STARS {theirs}, ours {}",
            found
                .flights
                .iter()
                .map(|f| format!(
                    "assigned form {} {} interim form {} {}",
                    f.assigned_form, f.assigned_a, f.interim_form, f.interim_a
                ))
                .collect::<Vec<_>>()
                .join(" | ")
        ),
    });
}

fn stars_owner(
    own: &mut Figure,
    s: &Stars,
    (all, found): (&StarsFlights<'_>, &Found<'_>),
    name: &str,
    report: &mut Report,
) {
    if s.cps == [0; 4] || found.flights.is_empty() {
        return;
    }
    let centre = s.cps.first() == Some(&b'C') && s.cps.get(1).is_none_or(|b| *b == 0);
    own.compared += 1;
    // A centre owner is a unit named Z..; a terminal owner is any other unit; none is neither.
    let held = |f: &&Ours| f.owner.starts_with('Z');
    let agree = found
        .flights
        .iter()
        .any(|f| held(f) == centre && f.owner != "/");
    if agree {
        own.agree += 1;
        return;
    }
    let class = all.holder_class(&found.flights, centre, s.track.time_ms);
    own.differ(class);
    report.list(Difference {
        output: own.output,
        class,
        time_ms: s.track.time_ms,
        key: name.to_string(),
        detail: format!(
            "STARS {}, ours owner {}",
            if centre {
                "centre"
            } else {
                "a position symbol"
            },
            found
                .flights
                .iter()
                .map(|f| f.owner.clone())
                .collect::<Vec<_>>()
                .join(" | ")
        ),
    });
}

/// A figure for what neither feed publishes, so that the report names the hole.
pub fn hole(output: &'static str, evidence: String, report: &mut Report) {
    let mut f = Figure::new(output, Basis::Consistency);
    f.text.push(format!(
        "not published in the feed; cannot be compared (HOLE). Evidence: {evidence}"
    ));
    report.figures.push(f);
}

/// Whether a matched pair of the track grader is a gross difference, for tests of this module.
pub fn is_gross(record: &Track, own: &Own) -> bool {
    gross(&compare(record, own))
}

#[cfg(test)]
#[path = "shadow_tests.rs"]
mod tests;
