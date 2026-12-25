//! The shadow comparison (row w5-03, docs/design/SHADOW_COMPARISON.md): what the session decided
//! over a recorded hour, set against what STARS and ERAM published in their own feeds, per output,
//! with every difference given a class of a closed list or called unexplained.
//!
//! The tracks are graded by the machinery of the sealed-day grader ([`crate::grade`]); this module
//! adds the explanation of what that grader lists, the flight data, the handoffs and the report.
//! Each figure says on what basis it was made: `independent` (the reference is not an input of the
//! session) or `consistency` (the reference is an input, so agreement is a check of our handling,
//! not evidence about the world).

use crate::feeds::{AdsbTimes, Eram, Stars};
use crate::grade::{
    angle_between, compare, gross, report as grade_text, speed_track, speeds_kt, Outcome, Own,
    Totals, MMPS_PER_KT, SPEED_KT,
};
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
/// The ZJX centre code of the SFDPS `flight@centre`.
pub const CENTRE: [u8; 4] = *b"ZJX\0";

/// The closed list of explanations. About the input data and the known limits of the session,
/// never about its results (FRESH_DAY.md, "Differences that are not differences").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Coasting,
    ReferenceSpeedOff,
    ReferenceTrackOff,
    NoMeasure,
    NoneAssigned,
    Ground,
    NoAdsb,
    InputGap,
    VfrCode,
    OutsideCover,
    OtherCentre,
    NotInCapture,
    OutOfOrder,
    FieldMalformed,
    BeforeRun,
    NoAddressInFeed,
    FormNotCompared,
    RowRefused,
    OfferInOtherCopy,
    EndedOnFirstSight,
    AcceptRefused,
    Unexplained,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::Coasting => "reference track coasting, position not measured",
            Class::NoneAssigned => "STARS assigned altitude zero, none assigned",
            Class::ReferenceSpeedOff => {
                "reference speed more than 20 kt from the aircraft's own ADS-B ground speed"
            }
            Class::ReferenceTrackOff => {
                "reference track angle more than 15 degrees from the aircraft's own ADS-B track"
            }
            Class::NoMeasure => {
                "reference record of a track starting or ending, zero velocity and altitude"
            }
            Class::Ground => "ground",
            Class::NoAdsb => "no ADS-B",
            Class::InputGap => "input gap",
            Class::VfrCode => "VFR code 1200, not tracked by STARS",
            Class::OutsideCover => "outside radar cover (cell and altitude band)",
            Class::OtherCentre => "flight of another centre, not kept by design",
            Class::NotInCapture => "callsign not in the SFDPS capture",
            Class::OutOfOrder => "feed message out of order",
            Class::FieldMalformed => "field malformed in the feed",
            Class::BeforeRun => "event before the run began",
            Class::NoAddressInFeed => "plan carries no Mode S address in the feed",
            Class::FormNotCompared => "altitude form not compared",
            Class::RowRefused => {
                "a message of the flight carries a handoff failure, which has no normalized form: the row refused whole"
            }
            Class::OfferInOtherCopy => {
                "the offer is in another centre's copy of the flight, not kept by design"
            }
            Class::EndedOnFirstSight => {
                "plan completed, cancelled or dropped on first sight, no plan to end"
            }
            Class::AcceptRefused => {
                "acceptance by a unit other than the offered one, refused by the session's handoff rule"
            }
            Class::Unexplained => "unexplained",
        }
    }
}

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
    pub fn rate_unexplained_only(&self) -> Option<f64> {
        let explained: u64 = self
            .classes
            .iter()
            .filter(|(c, _)| **c != Class::Unexplained)
            .map(|(_, n)| *n)
            .sum();
        let base = self.compared.saturating_sub(explained);
        (base > 0).then(|| self.agree as f64 / base as f64)
    }
}

/// The whole report. A7.2: cold struct.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub figures: Vec<Figure>,
    pub differences: Vec<Difference>,
    pub notes: Vec<String>,
}

/// The most differences kept in the list per output; the counts are never capped.
pub const MAX_LISTED: usize = 20_000;

impl Report {
    fn list(&mut self, d: Difference) {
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
}

impl Cover {
    pub fn from_records<'a>(records: impl IntoIterator<Item = &'a Track>) -> Self {
        let mut counts = HashMap::new();
        for r in records {
            if let Some(a) = r.alt_ft.filter(|a| *a > 0) {
                let (la, lo) = cell(r.lat_e7, r.lon_e7);
                *counts.entry((la, lo, a.div_euclid(BAND_FT))).or_insert(0) += 1;
            }
        }
        Self { counts }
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
fn arbiter_kt(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<f64> {
    nearest_report(adsb.gs.get(&addr)?, t_ms)
}

/// The track angle (degrees) the aircraft itself reported nearest to `t_ms`, within
/// [`ARBITER_NEAR_S`].
fn arbiter_deg(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<f64> {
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
    if (reference - ours).abs() >= BIG_SPEED_KT
        && (reference - arbiter).abs() < (ours - arbiter).abs()
        && adj.suspects.len() < MAX_SUSPECTS
    {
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

/// One reference's tracks set against ours: `records` is graded by the sealed-day grader, then each
/// gross difference and each record with an address of which we hold no track is given a class.
/// `label` names the output; the independent set (`adsb` false) and the dependent one are two
/// figures when `split` is true (STDDS), and one consistency figure when it is false (SFDPS).
pub fn compare_tracks(
    label: (&'static str, &'static str),
    split: bool,
    records: &mut [Track],
    frames: impl IntoIterator<Item = (i64, Vec<(u32, Own)>)>,
    adsb: &AdsbTimes,
    flags: &RefFlags,
    report: &mut Report,
) -> Totals {
    let mut ind = Figure::new(label.0, Basis::Independent);
    let mut dep = Figure::new(label.1, Basis::Consistency);
    let (mut ind_radar_only, mut dep_radar_only) = (0u64, 0u64);
    let (mut ind_adj, mut dep_adj) = (SpeedAdj::default(), SpeedAdj::default());
    let (mut ind_trk, mut dep_trk) = (TrackAdj::default(), TrackAdj::default());
    let mut listed = Vec::new();
    let mut totals = crate::grade::grade_with(records, frames, &mut |o| match o {
        Outcome::Unmatched { record, by_address } => {
            let independent = split && record.adsb == Some(false);
            let fig = if independent { &mut ind } else { &mut dep };
            let (Some(addr), true) = (record.addr.filter(|a| *a != 0), by_address) else {
                // A record with no address that no track of ours matches: radar only. This feed
                // carries no source for it, so it is not a difference by itself.
                if independent {
                    ind_radar_only += 1;
                } else {
                    dep_radar_only += 1;
                }
                return;
            };
            fig.compared += 1;
            let class = input_class(adsb, addr, record.time_ms).unwrap_or(Class::Unexplained);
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
            let fig = if independent { &mut ind } else { &mut dep };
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
                if independent {
                    &mut ind_adj
                } else {
                    &mut dep_adj
                },
            ) {
                c
            } else if let Some(c) = judge_track(
                record,
                &own,
                &diff,
                (ours_addr, by_address),
                adsb,
                if independent {
                    &mut ind_trk
                } else {
                    &mut dep_trk
                },
            ) {
                c
            } else {
                record
                    .addr
                    .filter(|a| *a != 0)
                    .and_then(|a| input_class(adsb, a, record.time_ms))
                    .unwrap_or(Class::Unexplained)
            };
            fig.differ(class);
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
    for (adj, fig) in [(&ind_adj, &ind), (&dep_adj, &dep)] {
        for (t, addr, reference, ours, arbiter) in &adj.suspects {
            listed.push(Difference {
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
    ind.other.extend(ind_adj.lines());
    dep.other.extend(dep_adj.lines());
    ind.other.extend(ind_trk.lines());
    dep.other.extend(dep_trk.lines());
    finish_tracks(
        (ind, dep),
        (ind_radar_only, dep_radar_only),
        split,
        &mut totals,
        listed,
        report,
    );
    totals
}

/// The figures of `compare_tracks` with their counts and distributions, into the report.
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
            Class::Unexplained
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
fn by_flight(rows: &[Eram]) -> HashMap<u128, Vec<&Eram>> {
    let mut m: HashMap<u128, Vec<&Eram>> = HashMap::new();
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
fn ended(status: u8) -> bool {
    matches!(
        status,
        oa_fixm::STATUS_COMPLETED | oa_fixm::STATUS_CANCELLED | oa_fixm::STATUS_DROPPED
    )
}

/// Whether a message carries an operation the normalizer has no form for (a handoff failure), so
/// that the row is refused whole (OA-FLT-073). An altitude of any form and a handoff retraction
/// are carried or applied and do not refuse the row.
fn no_normalized_form(m: &Eram) -> bool {
    m.handoff_event == oa_fixm::HANDOFF_FAILURE
}

/// The flights ERAM published under ZJX and whether the session holds each.
fn held_figure(flights: &HashMap<u128, Vec<&Eram>>, ours: &Table, report: &mut Report) -> Figure {
    let mut held = Figure::new(
        "flight data: flights ERAM published for ZJX, held by the session",
        Basis::Consistency,
    );
    for (gufi, msgs) in flights {
        let zjx: Vec<&&Eram> = msgs.iter().filter(|m| m.centre == CENTRE).collect();
        let Some(first) = zjx.first() else { continue };
        held.compared += 1;
        if ours.at(*gufi, i64::MAX).is_some() {
            held.agree += 1;
            continue;
        }
        let class = if zjx.iter().all(|m| ended(m.status)) {
            Class::EndedOnFirstSight
        } else if zjx.iter().all(|m| no_normalized_form(m)) {
            Class::RowRefused
        } else {
            Class::Unexplained
        };
        held.differ(class);
        report.list(Difference {
            output: held.output,
            class,
            time_ms: first.recv_ms,
            key: format!("{gufi:032x} {}", callsign(&first.callsign)),
            detail: format!(
                "{} ZJX messages, statuses {:?}, assigned forms {:?}",
                zjx.len(),
                zjx.iter().map(|m| m.status).collect::<BTreeSet<_>>(),
                zjx.iter().map(|m| m.assigned_form).collect::<BTreeSet<_>>()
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
    if m.centre != CENTRE {
        run.other_centre += 1;
        return;
    }
    let t_check = m.recv_ms + LAG_S * 1000;
    // A message older than one already received for the field: the record keeps the newer value
    // by design, so the sample says nothing.
    let out_of_order = m.ts_ms < run.newest_ts;
    run.newest_ts = run.newest_ts.max(m.ts_ms);
    let mut after = msgs.iter().skip(i + 1).filter(|n| n.centre == CENTRE);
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
        // The flight was never held and every message of ZJX's copy ends the plan: the table has
        // no plan to end (the same flights as the held-flight figure).
        if class == Class::Unexplained
            && held.is_none()
            && ours.at(m.gufi, i64::MAX).is_none()
            && msgs
                .iter()
                .filter(|n| n.centre == CENTRE)
                .all(|n| ended(n.status))
        {
            class = Class::EndedOnFirstSight;
        }
        // The row of the message was refused whole, so nothing it carried reached the record.
        if class == Class::Unexplained && no_normalized_form(m) {
            class = Class::RowRefused;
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
/// flight and in none of ZJX's: SFDPS carries each centre's copy of a flight, and the session
/// keeps ZJX's only.
fn offer_only_in_other_copy(msgs: &[&Eram], i: usize) -> bool {
    let offers = |own: bool| {
        msgs.iter()
            .take(i)
            .any(|p| p.handoff_event == oa_fixm::HANDOFF_INITIATION && (p.centre == CENTRE) == own)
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
        oa_fixm::HANDOFF_ACCEPTANCE => (2, None, None, u(m.accepting)),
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
            if m.centre != CENTRE {
                other_centre += 1;
                continue;
            }
            // Order and supersession are of the session's own copy, the only one it keeps.
            let out_of_order = m.ts_ms < newest_ts;
            newest_ts = newest_ts.max(m.ts_ms);
            let t_check = m.recv_ms + LAG_S * 1000;
            let mut after = msgs.iter().skip(i + 1).filter(|n| n.centre == CENTRE);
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
                Class::BeforeRun
            } else if no_normalized_form(m) {
                Class::RowRefused
            } else if held.is_none_or(|h| h.handoff_state == 0)
                && m.handoff_event != oa_fixm::HANDOFF_INITIATION
                && offer_only_in_other_copy(msgs, i)
            {
                Class::OfferInOtherCopy
            } else if m.handoff_event == oa_fixm::HANDOFF_ACCEPTANCE
                && held.is_some_and(|h| {
                    h.handoff_state == 1 && accepted.as_ref().is_some_and(|a| *a != h.handoff_to)
                })
            {
                Class::AcceptRefused
            } else {
                Class::Unexplained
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
}

/// Where the session's flights are looked up for a STARS plan: by the SFDPS GUFI the plan carries
/// (`enhancedData/sfdpsGufi`) when it has one the SFDPS capture also carries, else by callsign.
struct StarsFlights<'a> {
    ours: &'a Table,
    by_call: HashMap<String, Vec<&'a Ours>>,
    sfdps_calls: HashSet<String>,
    zjx_calls: HashSet<String>,
    zjx_gufis: HashSet<u128>,
    gufi_of: &'a HashMap<u64, u128>,
}

/// The flights found for one STARS record, the class a failure to find one takes, and whether the
/// SFDPS GUFI made the join.
struct Found<'a> {
    flights: Vec<&'a Ours>,
    missing: Class,
    by_gufi: bool,
}

impl<'a> StarsFlights<'a> {
    fn new(sfdps: &[Eram], ours: &'a Table, gufi_of: &'a HashMap<u64, u128>) -> Self {
        let mut by_call: HashMap<String, Vec<&Ours>> = HashMap::new();
        for l in ours.iter() {
            by_call.entry(l.callsign.clone()).or_default().push(l);
        }
        Self {
            ours,
            by_call,
            sfdps_calls: sfdps.iter().map(|r| callsign(&r.callsign)).collect(),
            zjx_calls: sfdps
                .iter()
                .filter(|r| r.centre == CENTRE)
                .map(|r| callsign(&r.callsign))
                .collect(),
            zjx_gufis: sfdps
                .iter()
                .filter(|r| r.centre == CENTRE)
                .map(|r| r.gufi)
                .collect(),
            gufi_of,
        }
    }

    fn find(&self, s: &Stars, acid: &str) -> Found<'_> {
        let t = s.track.time_ms;
        if let Some(k) = s.gufi_key {
            return match self.gufi_of.get(&k) {
                Some(g) => Found {
                    flights: self.ours.at(*g, t).into_iter().collect(),
                    // ERAM published the flight; only another centre's flights are left out by design.
                    missing: if self.zjx_gufis.contains(g) {
                        Class::Unexplained
                    } else {
                        Class::OtherCentre
                    },
                    by_gufi: true,
                },
                None => Found {
                    flights: Vec::new(),
                    missing: Class::NotInCapture,
                    by_gufi: true,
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
        } else if self.zjx_calls.contains(acid) {
            Class::Unexplained
        } else {
            Class::OtherCentre
        };
        Found {
            flights: latest.into_values().collect(),
            missing,
            by_gufi: false,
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
    ours: &Table,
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
    let lookup = StarsFlights::new(sfdps, ours, gufi_of);
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    let (mut via_gufi, mut via_call, mut zero_alt, mut nonzero_alt) = (0u64, 0u64, 0u64, 0u64);
    for s in stars {
        let acid = callsign(&s.acid);
        let key = s
            .gufi_key
            .map_or_else(|| acid.clone(), |k| format!("{k:016x}"));
        if key.is_empty() || !seen.insert((key.clone(), s.track.time_ms.div_euclid(60_000))) {
            continue;
        }
        let found = lookup.find(s, &acid);
        if found.by_gufi {
            via_gufi += 1;
        } else {
            via_call += 1;
        }
        let name = if acid.is_empty() { key } else { acid };
        stars_join(&mut join, s, &found, &name, report);
        if let Some(theirs) = s.assigned_ft {
            stars_altitude(&mut alt, s, theirs, &found, &name, report);
            if theirs == 0 {
                zero_alt += 1;
            } else {
                nonzero_alt += 1;
            }
        }
        stars_owner(&mut own, s, &found, &name, report);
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

fn stars_join(join: &mut Figure, s: &Stars, found: &Found<'_>, name: &str, report: &mut Report) {
    let Some(theirs) = s.track.addr.filter(|a| *a != 0) else {
        return;
    };
    join.compared += 1;
    let (class, detail) = if found.flights.is_empty() {
        (
            found.missing,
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
            Class::Unexplained,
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
    found: &Found<'_>,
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
            found.missing
        }
    } else {
        altitude_class(&found.flights, theirs)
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

fn stars_owner(own: &mut Figure, s: &Stars, found: &Found<'_>, name: &str, report: &mut Report) {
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
    own.differ(Class::Unexplained);
    report.list(Difference {
        output: own.output,
        class: Class::Unexplained,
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
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::feeds::text_key;

    fn rec(t_s: i64, lat: i32, lon: i32, addr: Option<u32>, adsb: bool) -> Track {
        Track {
            time_ms: t_s * 1000,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: Some(35_000),
            vx_e2: Some(40_000),
            vy_e2: Some(0),
            vvert: None,
            addr,
            track_num: Some(1),
            beacon: None,
            adsb: Some(adsb),
            src: *b"JAX\0",
        }
    }

    fn own(t_s: i64, lat: i32, lon: i32) -> Own {
        Own {
            time_ns: t_s * 1_000_000_000,
            lat_e7: lat,
            lon_e7: lon,
            alt_ft: 35_000,
            east_mmps: (400.0 * 514.444) as i32,
            north_mmps: 0,
        }
    }

    fn frames(addrs: &[u32]) -> Vec<(i64, Vec<(u32, Own)>)> {
        (0..10)
            .map(|s| {
                (
                    s * 1_000_000_000,
                    addrs
                        .iter()
                        .map(|a| (*a, own(s, 300_000_000, -800_000_000 + (s as i32) * 1000)))
                        .collect(),
                )
            })
            .collect()
    }

    fn adsb_with(addr: u32, seconds: &[i64]) -> AdsbTimes {
        let mut a = AdsbTimes::default();
        a.all
            .insert(addr, seconds.iter().map(|s| s * 1000).collect());
        a.any_s = seconds.to_vec();
        a
    }

    // Derivation: a reference record flying north at the speed we have flying east is gross by its
    // angle alone. Where the aircraft's own ADS-B track is east it is the reference that is off
    // (the class), and where it is north it is ours that is off (unexplained), both counted.
    // REQ: OA-MEAS-007
    #[test]
    fn the_aircrafts_own_track_settles_an_angle_only_difference() {
        for (own_track_ddeg, class, ours, reference) in [
            (900, Class::ReferenceTrackOff, 1, 0),
            (0, Class::Unexplained, 0, 1),
        ] {
            let mut north = rec(3, 300_000_000, -800_003_000, Some(9), false);
            north.vx_e2 = Some(0);
            north.vy_e2 = Some(40_000);
            let mut adsb = adsb_with(9, &[2, 3, 4, 5, 6]);
            adsb.trk.insert(9, vec![(3_000, own_track_ddeg)]);
            let mut report = Report::default();
            compare_tracks(
                ("independent", "dependent"),
                true,
                &mut [north],
                frames(&[9]),
                &adsb,
                &RefFlags::default(),
                &mut report,
            );
            let ind = &report.figures[0];
            assert_eq!((ind.compared, ind.agree), (1, 0));
            assert_eq!(ind.classes.get(&class), Some(&1), "{class:?}");
            let line = |text: &str| {
                ind.other
                    .iter()
                    .rev()
                    .find(|(name, _)| name.trim() == text)
                    .map(|(_, n)| *n)
            };
            assert_eq!(line("arbiter closer to ours"), Some(ours));
            assert_eq!(line("arbiter closer to the reference"), Some(reference));
        }
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_class_is_named_and_the_list_ends_in_unexplained() {
        assert_eq!(Class::Unexplained.name(), "unexplained");
        assert!(Class::Ground < Class::Unexplained);
        assert!(Class::NoAdsb.name().starts_with("no ADS-B"));
    }

    // REQ: OA-MEAS-009
    #[test]
    fn near_finds_a_time_inside_the_margin_and_not_one_a_millisecond_outside() {
        let v = vec![1_000, 5_000, 30_000];
        assert!(!near(Some(&v), 15_000, 9_999));
        assert!(near(Some(&v), 15_000, 10_000));
        assert!(near(Some(&v), 40_000, 10_000));
        assert!(!near(Some(&v), 40_001, 10_000));
        assert!(!near(None, 0, 1_000_000));
    }

    // REQ: OA-MEAS-009
    #[test]
    fn a_hole_in_the_clip_is_a_gap_only_over_twenty_seconds_and_only_between_reports() {
        let any = vec![100, 101, 102, 130, 131];
        assert!(in_input_gap(&any, 115_000));
        assert!(!in_input_gap(&any, 101_500));
        // Exactly 2 x 10 s between two reports is not a gap; one second more is.
        assert!(!in_input_gap(&[100, 120], 110_000));
        assert!(in_input_gap(&[100, 121], 110_000));
        // Before the first report and after the last the clip says nothing.
        assert!(!in_input_gap(&any, 50_000));
        assert!(!in_input_gap(&any, 200_000));
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_record_of_an_address_we_never_tracked_is_explained_only_when_the_input_was_missing() {
        // The record names address 7 at second 4 and we hold no track of 7.
        let mut records = vec![
            rec(4, 300_000_000, -800_004_000, Some(7), false),
            rec(5, 300_000_000, -800_005_000, Some(8), false),
        ];
        let mut adsb = adsb_with(8, &[3, 4, 5, 6]);
        adsb.all.insert(7, vec![100_000]);
        let mut report = Report::default();
        compare_tracks(
            ("independent", "dependent"),
            true,
            &mut records,
            frames(&[9]),
            &adsb,
            &RefFlags::default(),
            &mut report,
        );
        let ind = &report.figures[0];
        assert_eq!(ind.compared, 2);
        // 7 had no report near second 4 (no ADS-B); 8 had them and we hold no track: unexplained.
        assert_eq!(ind.classes.get(&Class::NoAdsb), Some(&1));
        assert_eq!(ind.classes.get(&Class::Unexplained), Some(&1));
        assert_eq!(ind.agree, 0);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_matched_pair_agrees_inside_the_thresholds_and_a_gross_one_is_listed_with_its_class() {
        let mut records = vec![
            // On our line.
            rec(3, 300_000_000, -800_003_000, Some(9), false),
            // 1.2 NM north of it: gross.
            rec(4, 300_200_000, -800_004_000, Some(9), false),
            // The same gross position, but flagged ADS-B: the dependent figure.
            rec(5, 300_200_000, -800_005_000, Some(9), true),
        ];
        let mut adsb = adsb_with(9, &[2, 3, 4, 5, 6]);
        adsb.ground.insert(9, vec![4_000]);
        let mut report = Report::default();
        compare_tracks(
            ("independent", "dependent"),
            true,
            &mut records,
            frames(&[9]),
            &adsb,
            &RefFlags::default(),
            &mut report,
        );
        let (ind, dep) = (&report.figures[0], &report.figures[1]);
        assert_eq!((ind.compared, ind.agree), (2, 1));
        assert_eq!(ind.classes.get(&Class::Ground), Some(&1));
        assert_eq!((dep.compared, dep.agree), (1, 0));
        // The ground report at second 4 is within 10 s of the dependent record at second 5 too.
        assert_eq!(dep.classes.get(&Class::Ground), Some(&1));
        assert_eq!(report.differences.len(), 2);
        assert_eq!(ind.rate(), Some(0.5));
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_gross_difference_of_a_coasting_reference_track_is_that_class_before_any_other() {
        let mut r = rec(4, 300_200_000, -800_004_000, Some(9), false);
        r.track_num = Some(42);
        let mut flags = RefFlags::default();
        flags.coasting.insert((4_000, *b"JAX\0", 42));
        let mut adsb = adsb_with(9, &[2, 3, 4, 5, 6]);
        adsb.ground.insert(9, vec![4_000]);
        let mut report = Report::default();
        compare_tracks(
            ("independent", "dependent"),
            true,
            &mut [r],
            frames(&[9]),
            &adsb,
            &flags,
            &mut report,
        );
        assert_eq!(report.figures[0].classes.get(&Class::Coasting), Some(&1));
        assert_eq!(report.figures[0].classes.get(&Class::Ground), None);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_track_in_a_covered_cell_but_an_altitude_band_with_no_records_is_outside_cover() {
        let mut low: Vec<Track> = (0..200)
            .map(|i| rec(i, 300_000_000, -800_000_000, Some(99), false))
            .collect();
        for r in &mut low {
            r.alt_ft = Some(12_000);
        }
        let cover = Cover::from_records(&low);
        let sample = |alt_ft| Sample {
            time_ms: 150_000,
            addr: 7,
            lat_e7: 300_000_000,
            lon_e7: -800_000_000,
            alt_ft,
        };
        let mut report = Report::default();
        ours_in_reference(
            &[sample(30_000), sample(11_000)],
            &[],
            &AdsbTimes::default(),
            &cover,
            &mut report,
        );
        let f = &report.figures[0];
        assert_eq!(f.classes.get(&Class::OutsideCover), Some(&1));
        assert_eq!(f.unexplained(), 1);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn a_gross_difference_of_a_record_with_zero_velocity_and_zero_altitude_is_no_measure() {
        let mut r = rec(4, 300_000_000, -800_000_000, Some(9), false);
        r.vx_e2 = Some(0);
        r.vy_e2 = Some(0);
        r.alt_ft = Some(0);
        let mut flags = RefFlags::default();
        flags.placeholder.insert((4_000, *b"JAX\0", 1));
        let mut report = Report::default();
        compare_tracks(
            ("independent", "dependent"),
            true,
            &mut [r],
            frames(&[9]),
            &adsb_with(9, &[2, 3, 4, 5, 6]),
            &flags,
            &mut report,
        );
        assert_eq!(report.figures[0].classes.get(&Class::NoMeasure), Some(&1));
        assert_eq!(report.figures[0].unexplained(), 0);
    }

    // REQ: OA-MEAS-008
    #[test]
    fn a_reference_with_no_independence_flag_gives_one_consistency_figure() {
        let mut r = rec(3, 300_000_000, -800_003_000, Some(9), false);
        r.adsb = None;
        let mut report = Report::default();
        compare_tracks(
            ("independent", "consistency"),
            false,
            &mut [r],
            frames(&[9]),
            &adsb_with(9, &[3]),
            &RefFlags::default(),
            &mut report,
        );
        assert_eq!(report.figures.len(), 1);
        assert_eq!(report.figures[0].basis, Basis::Consistency);
        assert_eq!(report.figures[0].agree, 1);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn our_track_is_found_by_address_or_by_gate_and_a_loss_is_classed_by_cover_and_code() {
        let samples = vec![
            Sample {
                time_ms: 60_000,
                addr: 1,
                lat_e7: 300_000_000,
                lon_e7: -800_000_000,
                alt_ft: 0,
            },
            Sample {
                time_ms: 60_000,
                addr: 2,
                lat_e7: 300_000_000,
                lon_e7: -800_000_000,
                alt_ft: 0,
            },
            Sample {
                time_ms: 60_000,
                addr: 3,
                lat_e7: 310_000_000,
                lon_e7: -810_000_000,
                alt_ft: 0,
            },
            Sample {
                time_ms: 60_000,
                addr: 4,
                lat_e7: 100_000_000,
                lon_e7: -500_000_000,
                alt_ft: 0,
            },
        ];
        // Address 1 has a record 20 s away; a record with no address lies within the gate of 2's
        // position at 55 s; 3 squawks 1200; 4 is over a cell with no records.
        let reference = vec![
            rec(80, 301_000_000, -801_000_000, Some(1), false),
            rec(55, 300_050_000, -800_000_000, None, false),
        ];
        let mut adsb = AdsbTimes::default();
        adsb.vfr.insert(3, vec![60_000]);
        let mut cover_records: Vec<Track> = (0..150)
            .map(|i| rec(i, 300_000_000, -800_000_000, Some(99), false))
            .collect();
        cover_records.extend(reference.iter().copied());
        let cover = Cover::from_records(&cover_records);
        let mut report = Report::default();
        ours_in_reference(&samples, &reference, &adsb, &cover, &mut report);
        let f = &report.figures[0];
        assert_eq!((f.compared, f.agree), (4, 2));
        assert_eq!(f.classes.get(&Class::VfrCode), Some(&1));
        assert_eq!(f.classes.get(&Class::OutsideCover), Some(&1));
        assert_eq!(f.unexplained(), 0);
    }

    fn ours_line(t_ms: i64, gufi: u128, alt: i32, owner: &str, ho: u8) -> Ours {
        Ours {
            time_ms: t_ms,
            gufi,
            addr: Some(0xabc001),
            centre: "ZJX".into(),
            callsign: "TST1".into(),
            plan_state: 2,
            assigned_form: oa_flight::ALT_SIMPLE,
            assigned_a: alt,
            assigned_b: 0,
            interim_form: 0,
            interim_a: 0,
            owner: owner.into(),
            handoff_state: ho,
            handoff_from: "-".into(),
            handoff_to: "-".into(),
            handoff_accepted: "-".into(),
            doubt: 0,
        }
    }

    fn unit8(unit: &[u8; 3], sector: &[u8; 2]) -> [u8; 8] {
        [unit[0], unit[1], unit[2], 0, sector[0], sector[1], 0, 0]
    }

    fn eram(recv_ms: i64, gufi: u128) -> Eram {
        Eram {
            recv_ms,
            ts_ms: recv_ms,
            gufi,
            centre: CENTRE,
            callsign: *b"TST1\0\0\0\0",
            address: None,
            status: 0,
            assigned_form: 0,
            assigned_ft: 0,
            assigned_hi_ft: 0,
            controlling: None,
            handoff_event: 0,
            receiving: None,
            transferring: None,
            accepting: None,
            position: None,
            velocity_dkt: None,
        }
    }

    // REQ: OA-MEAS-008
    #[test]
    fn an_assigned_altitude_is_read_from_our_table_five_seconds_after_the_message() {
        let table = Table::new(vec![
            ours_line(1_000, 1, 33_000, "ZJX/12", 0),
            ours_line(104_000, 1, 35_000, "ZJX/12", 0),
        ]);
        let mut a = eram(100_000, 1);
        a.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
        a.assigned_ft = 35_000;
        // Read at 105 s: our record held 35,000 from 104 s: agree.
        let mut b = eram(200_000, 1);
        b.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
        b.assigned_ft = 37_000;
        // The record still holds 35,000 at 205 s: a difference nothing explains.
        let mut report = Report::default();
        compare_flight_data(&[a, b], &table, &mut report);
        let f = &report.figures[1];
        assert_eq!((f.compared, f.agree, f.unexplained()), (2, 1, 1));
        assert_eq!(report.differences.len(), 1);
        assert!(report.differences[0].detail.contains("37000"));
    }

    // REQ: OA-MEAS-009
    #[test]
    fn a_message_followed_by_another_inside_the_lag_and_one_older_than_a_received_one_are_not_samples(
    ) {
        let table = Table::new(vec![ours_line(1_000, 1, 35_000, "ZJX/12", 0)]);
        let mut a = eram(100_000, 1);
        a.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
        a.assigned_ft = 31_000;
        let mut b = eram(102_000, 1);
        b.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
        b.assigned_ft = 35_000;
        // Older by its own time than `b`, received after it.
        let mut c = eram(200_000, 1);
        c.ts_ms = 90_000;
        c.assigned_form = oa_fixm::ALT_FORM_SIMPLE;
        c.assigned_ft = 29_000;
        let mut report = Report::default();
        compare_flight_data(&[a, b, c], &table, &mut report);
        let f = &report.figures[1];
        // `a` is superseded; `b` agrees; `c` is out of order.
        assert_eq!((f.compared, f.agree), (2, 1));
        assert_eq!(f.classes.get(&Class::OutOfOrder), Some(&1));
        assert_eq!(f.other.first().map(|o| o.1), Some(1));
    }

    // REQ: OA-MEAS-007
    #[test]
    fn another_centres_flight_is_counted_apart_and_a_zjx_flight_the_session_lacks_is_a_difference()
    {
        let table = Table::new(Vec::new());
        let mut a = eram(100_000, 1);
        a.centre = *b"ZTL\0";
        a.controlling = Some(unit8(b"ZTL", b"12"));
        let mut b = eram(100_000, 2);
        b.controlling = Some(unit8(b"ZJX", b"12"));
        let mut report = Report::default();
        compare_flight_data(&[a, b], &table, &mut report);
        let held = &report.figures[0];
        assert_eq!((held.compared, held.agree, held.unexplained()), (1, 0, 1));
        let owner = &report.figures[2];
        assert_eq!(
            owner
                .other
                .iter()
                .find(|o| o.0.starts_with("messages of another"))
                .map(|o| o.1),
            Some(1)
        );
        assert_eq!((owner.compared, owner.unexplained()), (1, 1));
    }

    // REQ: OA-MEAS-008
    #[test]
    fn a_handoff_event_leaves_our_record_in_the_state_the_event_names() {
        let mut init = eram(100_000, 1);
        init.handoff_event = oa_fixm::HANDOFF_INITIATION;
        init.transferring = Some(unit8(b"ZJX", b"12"));
        init.receiving = Some(unit8(b"ZTL", b"34"));
        let mut acc = eram(200_000, 1);
        acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
        acc.accepting = Some(unit8(b"ZTL", b"34"));
        let mut offered = ours_line(101_000, 1, 0, "ZJX/12", 1);
        offered.handoff_from = "ZJX/12".into();
        offered.handoff_to = "ZTL/34".into();
        // Our record never reaches accepted: a difference.
        let table = Table::new(vec![offered]);
        let mut report = Report::default();
        compare_handoffs(&[init, acc], &table, &mut report);
        let f = &report.figures[0];
        assert_eq!((f.compared, f.agree), (2, 1));
        assert_eq!(f.unexplained(), 1);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn an_acceptance_by_a_unit_other_than_the_offered_one_is_the_refusal_class() {
        let mut acc = eram(200_000, 1);
        acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
        acc.accepting = Some(unit8(b"SSS", b"1N"));
        let mut init = eram(100_000, 1);
        init.handoff_event = oa_fixm::HANDOFF_INITIATION;
        init.receiving = Some(unit8(b"SSS", b"00"));
        let mut offered = ours_line(101_000, 1, 0, "ZJX/12", 1);
        offered.handoff_to = "SSS/00".into();
        let mut report = Report::default();
        compare_handoffs(&[init, acc], &Table::new(vec![offered]), &mut report);
        let f = &report.figures[0];
        assert_eq!((f.compared, f.agree), (2, 1));
        assert_eq!(f.classes.get(&Class::AcceptRefused), Some(&1));
        assert_eq!(f.unexplained(), 0);
    }

    // Derivation: a block altitude is carried by the session and compares as any other; a message
    // with a handoff failure has no normalized form, so a difference it carries is the refused-row
    // class, and a handoff retraction is applied and gives no class of its own.
    // REQ: OA-MEAS-007
    #[test]
    fn a_handoff_failure_is_the_refused_row_class_and_a_retraction_is_not() {
        let table = Table::new(vec![ours_line(1_000, 1, 0, "ZJX/12", 0)]);
        let mut failure = eram(10_000, 1);
        failure.controlling = Some(unit8(b"ZJX", b"34"));
        failure.handoff_event = oa_fixm::HANDOFF_FAILURE;
        let mut retraction = eram(100_000, 1);
        retraction.controlling = Some(unit8(b"ZJX", b"56"));
        retraction.handoff_event = oa_fixm::HANDOFF_RETRACTION;
        let mut report = Report::default();
        compare_flight_data(&[failure, retraction], &table, &mut report);
        let owner = &report.figures[2];
        assert_eq!(owner.classes.get(&Class::RowRefused), Some(&1));
        assert_eq!(owner.unexplained(), 1);
    }

    // Derivation: a sample of a flight the table never held, whose ZJX messages all end the plan,
    // is the class of the held-flight figure and not unexplained.
    // REQ: OA-MEAS-007
    #[test]
    fn a_sample_of_a_flight_that_ended_on_first_sight_has_that_class() {
        let mut dropped = eram(10_000, 5);
        dropped.controlling = Some(unit8(b"ZJX", b"12"));
        dropped.status = oa_fixm::STATUS_DROPPED;
        let mut report = Report::default();
        compare_flight_data(&[dropped], &Table::new(vec![]), &mut report);
        let owner = &report.figures[2];
        assert_eq!(owner.classes.get(&Class::EndedOnFirstSight), Some(&1));
        assert_eq!(owner.unexplained(), 0);
    }

    // REQ: OA-MEAS-008
    #[test]
    fn an_acceptance_the_owner_change_completed_within_the_lag_agrees() {
        let mut acc = eram(200_000, 1);
        acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
        acc.accepting = Some(unit8(b"ZTL", b"34"));
        // Our record: no handoff, the owner is the accepting unit.
        let table = Table::new(vec![ours_line(201_000, 1, 0, "ZTL/34", 0)]);
        let mut report = Report::default();
        compare_handoffs(&[acc], &table, &mut report);
        assert_eq!(report.figures[0].agree, 1);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn an_acceptance_whose_offer_is_in_another_centres_copy_is_its_own_class() {
        let mut init = eram(100_000, 1);
        init.centre = *b"ZTL\0";
        init.handoff_event = oa_fixm::HANDOFF_INITIATION;
        init.receiving = Some(unit8(b"ZJX", b"34"));
        let mut acc = eram(200_000, 1);
        acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
        acc.accepting = Some(unit8(b"ZJX", b"34"));
        let table = Table::new(vec![ours_line(1_000, 1, 0, "ZTL/12", 0)]);
        let mut report = Report::default();
        compare_handoffs(&[init, acc], &table, &mut report);
        let f = &report.figures[0];
        assert_eq!(f.classes.get(&Class::OfferInOtherCopy), Some(&1));
        assert_eq!(f.unexplained(), 0);
    }

    // REQ: OA-MEAS-007
    #[test]
    fn an_acceptance_with_no_offer_in_the_run_is_an_event_before_the_run() {
        let mut acc = eram(100_000, 1);
        acc.handoff_event = oa_fixm::HANDOFF_ACCEPTANCE;
        acc.accepting = Some(unit8(b"ZTL", b"34"));
        let mut report = Report::default();
        compare_handoffs(
            &[acc],
            &Table::new(vec![ours_line(1_000, 1, 0, "ZJX/12", 0)]),
            &mut report,
        );
        assert_eq!(report.figures[0].classes.get(&Class::BeforeRun), Some(&1));
    }

    // REQ: OA-MEAS-008
    #[test]
    fn stars_and_our_join_agree_on_an_address_and_a_plan_with_no_address_in_the_feed_is_a_class() {
        let mut ours = vec![ours_line(1_000, 1, 35_000, "ZJX/12", 0)];
        let mut no_addr = ours_line(1_000, 2, 35_000, "ZJX/12", 0);
        no_addr.callsign = "TST2".into();
        no_addr.addr = None;
        ours.push(no_addr);
        let table = Table::new(ours);
        let mk = |acid: &[u8; 8], addr: u32, alt: i32| Stars {
            track: rec(100, 300_000_000, -800_000_000, Some(addr), false),
            acid: *acid,
            assigned_ft: Some(alt),
            assigned_beacon: None,
            coast: None,
            coasting: false,
            placeholder: false,
            gufi_key: None,
            cps: [0; 4],
            ocr: 0,
        };
        let stars = vec![
            mk(b"TST1\0\0\0\0", 0xabc001, 35_000),
            mk(b"TST2\0\0\0\0", 0xabc002, 35_000),
            mk(b"TST9\0\0\0\0", 0xabc003, 35_000),
        ];
        let mut zero = mk(b"TST1\0\0\0\0", 0xabc001, 0);
        zero.track.time_ms = 200_000;
        let mut stars = stars;
        stars.push(zero);
        let mut sfdps_row = eram(1_000, 2);
        sfdps_row.callsign = *b"TST2\0\0\0\0";
        let mut report = Report::default();
        compare_with_stars(&stars, &[sfdps_row], &HashMap::new(), &table, &mut report);
        let join = &report.figures[0];
        assert_eq!((join.compared, join.agree), (4, 2));
        assert_eq!(join.classes.get(&Class::NoAddressInFeed), Some(&1));
        assert_eq!(join.classes.get(&Class::NotInCapture), Some(&1));
        let alt = &report.figures[1];
        // TST1 agrees; TST2's altitude agrees too; TST9 has no flight; a second TST1 record
        // carries 0, which is no assigned altitude.
        assert_eq!((alt.compared, alt.agree), (4, 2));
        assert_eq!(alt.classes.get(&Class::NoneAssigned), Some(&1));
    }

    // REQ: OA-MEAS-007
    #[test]
    fn flights_tsv_parses_to_lines_and_a_short_line_is_refused() {
        let text = "time_ns\tgufi\n5000000000\t00000000000000000000000000000001\tABC001\tZJX\tTST1\t2\t1\t35000\t0\t0\t0\tZJX/12\t0\t-\t-\t-\t0\n";
        let lines = parse_flights(text).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            (lines[0].time_ms, lines[0].gufi, lines[0].addr),
            (5000, 1, Some(0xabc001))
        );
        assert_eq!(lines[0].owner, "ZJX/12");
        assert!(parse_flights("h\n1\t2\n").is_err());
    }

    // REQ: OA-MEAS-008
    #[test]
    fn a_stars_plan_with_an_sfdps_gufi_is_joined_by_it_and_not_by_callsign() {
        let mut flight = ours_line(1_000, 7, 35_000, "ZJX/12", 0);
        flight.callsign = "OTHER".into();
        let table = Table::new(vec![flight]);
        let mut gufi_of = HashMap::new();
        gufi_of.insert(text_key(b"us.fdps.test"), 7u128);
        let mut s = Stars {
            track: rec(100, 300_000_000, -800_000_000, Some(0xabc001), false),
            acid: *b"TST1\0\0\0\0",
            assigned_ft: Some(35_000),
            assigned_beacon: None,
            coast: None,
            coasting: false,
            placeholder: false,
            gufi_key: Some(text_key(b"us.fdps.test")),
            cps: *b"C\0\0\0",
            ocr: 0,
        };
        let mut report = Report::default();
        compare_with_stars(&[s], &[], &gufi_of, &table, &mut report);
        // The flight is found by GUFI though its callsign is another; the owner is a centre unit.
        assert_eq!(report.figures[1].agree, 1);
        assert_eq!(report.figures[2].agree, 1);
        // The same record with a GUFI the capture lacks is a class, whatever the callsign says.
        s.gufi_key = Some(text_key(b"us.fdps.absent"));
        let mut report = Report::default();
        compare_with_stars(&[s], &[], &gufi_of, &table, &mut report);
        assert_eq!(
            report.figures[1].classes.get(&Class::NotInCapture),
            Some(&1)
        );
    }

    // REQ: OA-MEAS-008
    #[test]
    fn the_report_names_the_basis_and_a_hole_says_what_is_missing() {
        let mut report = Report::default();
        let mut f = Figure::new("tracks", Basis::Independent);
        f.compared = 4;
        f.agree = 3;
        f.differ(Class::Unexplained);
        report.figures.push(f);
        hole(
            "alerts",
            "no alert element in 100 messages".to_string(),
            &mut report,
        );
        let text = report.text();
        assert!(text.contains("== tracks [independent]"), "{text}");
        assert!(text.contains("agreement 75.00 %"), "{text}");
        assert!(text.contains("HOLE"), "{text}");
        assert!(report.differences_tsv().starts_with("output\tclass"));
    }
}
