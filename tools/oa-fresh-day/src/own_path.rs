//! Whose velocity is off in a pair the track figures cannot explain: the reference's, or ours,
//! each set against the path the reference's own successive positions make of its track.

use std::collections::{BTreeMap, HashMap};

use crate::feeds::AdsbTimes;
use crate::grade::{
    angle_between, distance_nm, speed_track, Own, MMPS_PER_KT, POSITION_NM, SPEED_KT,
    SPEED_NOT_PROVIDED, TRACK_DEG, TRACK_MIN_KT,
};
use crate::shadow::{arbiter_deg, arbiter_kt, Class, Difference, Report, ARBITER_NEAR_S};
use crate::stdds_extract::Track;

/// A path is made of two positions around the record, one not after it and one not before, this
/// far apart. STARS publishes a track every 5 to 60 s, so the two need not be the same distance off.
const SPAN_MS: std::ops::RangeInclusive<i64> = 20_000..=40_000;
/// The aircraft's own track angles within this of the record say whether it turns.
const WINDOW_MS: i64 = 20_000;
/// The aircraft's own track angle changing by more than this within the window is a turn.
const TURN_DEG: f64 = 10.0;
/// A track of ours first held this short before the record has just started.
const STARTED_MS: i64 = 60_000;
/// The Mode A code many aircraft flying by sight squawk at once: it names none of them.
const SHARED_CODE: u16 = 1200;
/// How old a velocity of the aircraft's own the reference's may still be.
const EARLIER_MS: i64 = 30_000;
/// A position of the reference's track this near the record's time says whose track it is.
const BESIDE_MS: i64 = 60_000;
/// Fewer reports of the aircraft than this in the ten seconds before the record are sparse.
const SPARSE_REPORTS: usize = 3;

/// With no velocity report for longer than this our track stands on its forecast.
const COAST_MS: i64 = 5_000;
/// The reports this long before the last one say whether the aircraft was turning.
const TURN_BEFORE_MS: i64 = 15_000;
/// The aircraft's track angle changing by more than this is a turn a forecast would carry on.
const CARRIED_DEG: f64 = 5.0;
/// A gap in the reports that ended this long before the record or less may still bend ours.
const GAP_BACK_MS: i64 = 30_000;
/// Over this with no velocity report is a gap after which a step of ours is our own.
const GAP_MS: i64 = 3_000;
/// Our row that took a report is the first this long after it or less.
const TAKEN_MS: i64 = 1_200;
/// A position this near the aircraft's reported one is its own.
const REPORTED_NM: f64 = 0.25;
/// A report this far from our track carried to its time is far off (250 m).
const FAR_NM: f64 = 0.135;

/// A pair to be judged by the paths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathCheck {
    pub output: &'static str,
    /// A speed suspect of the tracker; otherwise an unexplained radar pair with no address.
    pub suspect: bool,
    /// Counted by its verdict; a pair that is not is only written out.
    pub counted: bool,
    pub record: Track,
    /// The address of the track of ours the record was set against.
    pub addr: u32,
    pub own: Own,
    /// The place of the pair's difference in the list, when no class has named it yet or the one
    /// that has may still be taken back.
    pub listed: Option<usize>,
    /// A class given on the aircraft's report alone, which the reference's positions may
    /// contradict.
    pub older: Option<Class>,
}

/// What the references settle of a pair no class has named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judged {
    /// The reference's velocity is off both its own path and the aircraft's report, and ours
    /// agrees with both, for one aircraft.
    Disproved,
    /// The record is of another aircraft than our track.
    Another,
    /// Both references agree with the reference's velocity and neither with ours.
    OursOff,
    /// The reference's velocity is one the aircraft had before; what it reports now is ours.
    Earlier,
    /// Ours is off by a known fault of ours, whose class this is.
    Ours(Class),
    /// Ours is what the aircraft reported before and after the record and the reference's is not.
    Followed,
    /// Ours is where the aircraft reported to be and the reference's is not.
    Placed,
    /// The reference's positions contradict the pair's class, and nothing else is settled.
    Unsettled,
    /// Nothing is settled, for a reason that can be stated.
    Noted(Why),
}

/// Why the references settle nothing of a pair within the position limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    /// Neither an address, a code nor the reference's positions show the record to be our
    /// aircraft's.
    NotShownSame,
    /// Fewer than two velocity reports within 5 s, and ours is still the last one reported.
    FewReports,
    /// Each velocity agrees with one of the two nearest reports, ours with the nearest.
    EachInTurn,
    /// Fewer than two velocity reports within 5 s and ours has left the last one: a finding, no
    /// reason.
    OursLeft,
}

/// The lines of [`Why`] in the report; the first three say that neither side can be judged.
const WHY_LINES: [(Why, &str); 4] = [
    (
        Why::NotShownSame,
        "unexplained, neither side can be judged: not shown to be the same aircraft",
    ),
    (
        Why::FewReports,
        "unexplained, neither side can be judged: no two velocity reports within 5 s, ours still the last one",
    ),
    (
        Why::EachInTurn,
        "unexplained, neither side can be judged: the two nearest reports bear out each velocity in turn",
    ),
    (
        Why::OursLeft,
        "findings: no two velocity reports within 5 s, and ours has left the last one",
    ),
];

/// What the paths and reports said of the pairs, counted apart for the two figures of a
/// reference: the independent one and the other.
#[derive(Clone, Debug, Default)]
pub struct Said {
    ours_off: [u64; 2],
    why: BTreeMap<(bool, Why), u64>,
}

impl Said {
    /// Counts `said` of a pair and gives the class the pair has by it.
    pub fn note(&mut self, independent: bool, said: Judged) -> Class {
        match said {
            Judged::Disproved => return Class::ReferenceVelocityDisproved,
            Judged::Another => return Class::AnotherAircraft,
            Judged::Earlier => return Class::ReferenceVelocityEarlier,
            Judged::Ours(class) => return class,
            Judged::Followed => return Class::ReportsFollowed,
            Judged::Placed => return Class::ReportsPlaced,
            Judged::OursOff => {
                if let Some(n) = self.ours_off.get_mut(usize::from(!independent)) {
                    *n += 1;
                }
            }
            Judged::Noted(why) => *self.why.entry((independent, why)).or_default() += 1,
            Judged::Unsettled => {}
        }
        Class::Unexplained
    }

    /// The count lines of a figure that has `unexplained` differences left.
    pub fn lines(&self, independent: bool, unexplained: u64) -> Vec<(&'static str, u64)> {
        let ours_off = self.ours_off.get(usize::from(!independent));
        let mut out = vec![(
            "findings: STARS's positions and the report bear its velocity out, not ours",
            ours_off.copied().unwrap_or(0),
        )];
        let mut stated = 0;
        for (why, line) in WHY_LINES {
            let n = self.why.get(&(independent, why)).copied().unwrap_or(0);
            stated += if why == Why::OursLeft { 0 } else { n };
            out.push((line, n));
        }
        out.push(("unexplained, neither side can be judged, in all", stated));
        out.push((
            "unexplained with no cause and no reason",
            unexplained.saturating_sub(stated),
        ));
        out
    }
}

/// Whether a record that carries our address, of those in `named` near the pair's time, stands
/// more than the position limit from the pair's record: the record is carried along our track,
/// `ours`, to the other's time.
fn stands_elsewhere(named: Option<&Path>, ours: Option<&Path>, c: &PathCheck) -> bool {
    let near_ms = ARBITER_NEAR_S * 1000;
    let (Some(named), Some(ours)) = (named, ours) else {
        return false;
    };
    let t_ms = c.record.time_ms;
    let mut near = named.iter().filter(|r| (r.0 - t_ms).abs() <= near_ms);
    near.any(|&(t, lat, lon)| {
        let at = ours.partition_point(|p| p.0 < t);
        let after = ours.get(at).filter(|p| p.0 - t <= near_ms);
        let before = at.checked_sub(1).and_then(|i| ours.get(i));
        let before = before.filter(|p| t - p.0 <= near_ms);
        let here = match (before, after) {
            (Some(a), Some(b)) => {
                let share = (t - a.0) as f64 / (b.0 - a.0).max(1) as f64;
                let between = |x: i32, y: i32| x + (f64::from(y - x) * share) as i32;
                (between(a.1, b.1), between(a.2, b.2))
            }
            (Some(p), None) | (None, Some(p)) => (p.1, p.2),
            (None, None) => return false,
        };
        // The difference first: two western longitudes do not add up in 32 bits.
        let carried = (
            c.record.lat_e7 + (here.0 - c.own.lat_e7),
            c.record.lon_e7 + (here.1 - c.own.lon_e7),
        );
        distance_nm((lat, lon), carried) > POSITION_NM
    })
}

/// The velocities the aircraft reported from `from_ms` to `to_ms`, with their times: the speed and
/// the track of one message.
fn reported(
    adsb: &AdsbTimes,
    addr: u32,
    (from_ms, to_ms): (i64, i64),
) -> impl Iterator<Item = (i64, Motion)> + '_ {
    let speeds = adsb.gs.get(&addr).map_or(&[][..], Vec::as_slice);
    let tracks = adsb.trk.get(&addr).map_or(&[][..], Vec::as_slice);
    let from = speeds.partition_point(|r| r.0 < from_ms);
    let speeds = speeds.get(from..).unwrap_or_default().iter();
    speeds
        .take_while(move |r| r.0 <= to_ms)
        .filter_map(|&(t, speed)| {
            let at = tracks.binary_search_by_key(&t, |r| r.0).ok()?;
            let track = tracks.get(at)?.1;
            Some((t, (f64::from(speed) / 10.0, f64::from(track) / 10.0)))
        })
}

/// The two velocity reports of the aircraft nearest `t_ms`, of those within 5 s; the nearer first.
fn nearest_two(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Vec<Motion> {
    let near_ms = ARBITER_NEAR_S * 1000;
    let mut near: Vec<(i64, Motion)> =
        reported(adsb, addr, (t_ms - near_ms, t_ms + near_ms)).collect();
    near.sort_by_key(|r| (r.0 - t_ms).abs());
    near.into_iter().take(2).map(|r| r.1).collect()
}

/// Whether the reference's velocity is an earlier one of the aircraft's own: the two reports nearest
/// the record both agree with ours and neither with the reference's, which a report of the time
/// before does. Two, so that one bad report says nothing; no more, as a turning aircraft's reports
/// part within seconds.
fn earlier(adsb: &AdsbTimes, addr: u32, t_ms: i64, (theirs, ours): (Motion, Motion)) -> bool {
    let now = nearest_two(adsb, addr, t_ms);
    now.len() == 2
        && now.iter().all(|r| agree(ours, *r) && !agree(theirs, *r))
        && reported(adsb, addr, (t_ms - EARLIER_MS, t_ms)).any(|r| agree(theirs, r.1))
}

/// Whether the reference's own positions show its track to be this aircraft's: two or more near the
/// record's time, each within the position limit of a place the aircraft reported about then.
fn beside(their_path: Option<&Path>, places: Option<&Vec<(i64, i32, i32)>>, t_ms: i64) -> bool {
    let (Some(path), Some(places)) = (their_path, places) else {
        return false;
    };
    let near = || path.iter().filter(|p| (p.0 - t_ms).abs() <= BESIDE_MS);
    near().count() >= 2
        && near().all(|&(t, lat, lon)| {
            let from = places.partition_point(|p| p.0 < t - EARLIER_MS);
            let about = places.get(from..).unwrap_or_default().iter();
            about
                .take_while(|p| p.0 <= t + ARBITER_NEAR_S * 2000)
                .any(|p| distance_nm((lat, lon), (p.1, p.2)) <= POSITION_NM)
        })
}

/// What a record and our track are to each other, when they are within the position limit and the
/// record is of our address or of none: `Some(true)` when the address or a discrete code shows
/// them to be one aircraft, `Some(false)` when neither does.
fn of_ours(c: &PathCheck, squawk: Option<u16>) -> Option<bool> {
    let near = distance_nm(
        (c.record.lat_e7, c.record.lon_e7),
        (c.own.lat_e7, c.own.lon_e7),
    ) <= POSITION_NM;
    let our_address = c.record.addr == Some(c.addr);
    let no_address = c.record.addr.filter(|a| *a != 0).is_none();
    let codes = codes(c, squawk);
    let same = our_address || (no_address && codes.is_some_and(|(a, b)| a == b));
    (near && (our_address || no_address)).then_some(same)
}

/// The record's beacon code and ours, when both say one that names an aircraft.
fn codes(c: &PathCheck, squawk: Option<u16>) -> Option<(u16, u16)> {
    let code = |code: Option<u16>| code.filter(|c| *c != SHARED_CODE);
    code(c.record.beacon).zip(code(squawk))
}

/// The code our aircraft squawked by 5 s after `t_ms`.
fn squawked(adsb: &AdsbTimes, addr: u32, t_ms: i64) -> Option<u16> {
    let said = adsb.squawk.get(&addr)?;
    let at = said.partition_point(|s| s.0 <= t_ms + ARBITER_NEAR_S * 1000);
    at.checked_sub(1).and_then(|i| said.get(i)).map(|s| s.1)
}

/// Judges a pair by what neither side's velocity says, and then by the references of the
/// velocity. `their_path` holds the reference's own positions of the track, and `elsewhere` says
/// whether our address stands away from the record in the reference.
fn settle(
    c: &PathCheck,
    their_path: Option<&Path>,
    elsewhere: bool,
    adsb: &AdsbTimes,
) -> Option<Judged> {
    let t_ms = c.record.time_ms;
    let squawk = squawked(adsb, c.addr, t_ms);
    let differ = codes(c, squawk).is_some_and(|(a, b)| a != b);
    if c.record.addr != Some(c.addr) && (elsewhere || differ) {
        return Some(Judged::Another);
    }
    let same = of_ours(c, squawk)?;
    let (theirs, ours) = (stated(&c.record)?, ours_stated(&c.own)?);
    let report = arbiter_kt(adsb, c.addr, t_ms).zip(arbiter_deg(adsb, c.addr, t_ms));
    if let (true, Some(path), Some(report)) = (same, motion(their_path, t_ms), report) {
        let borne = |said| (agree(said, path), agree(said, report));
        match (borne(theirs), borne(ours)) {
            ((false, false), (true, true)) => return Some(Judged::Disproved),
            ((true, true), (false, false)) => return Some(Judged::OursOff),
            _ => {}
        }
    }
    let shown = same || beside(their_path, adsb.places.get(&c.addr), t_ms);
    (shown && earlier(adsb, c.addr, t_ms, (theirs, ours))).then_some(Judged::Earlier)
}

/// Why nothing is settled of a pair within the position limit; `None` when no reason can be stated.
fn why(c: &PathCheck, their_path: Option<&Path>, adsb: &AdsbTimes) -> Option<Why> {
    let t_ms = c.record.time_ms;
    let near = distance_nm(
        (c.record.lat_e7, c.record.lon_e7),
        (c.own.lat_e7, c.own.lon_e7),
    ) <= POSITION_NM;
    if !near {
        return None;
    }
    let same = of_ours(c, squawked(adsb, c.addr, t_ms));
    let beside = beside(their_path, adsb.places.get(&c.addr), t_ms);
    if same != Some(true) && !(same.is_some() && beside) {
        return Some(Why::NotShownSame);
    }
    let (theirs, ours) = (stated(&c.record)?, ours_stated(&c.own)?);
    match nearest_two(adsb, c.addr, t_ms).as_slice() {
        [first, second] => {
            let each = agree(ours, *first) && (agree(theirs, *first) || agree(theirs, *second));
            each.then_some(Why::EachInTurn)
        }
        _ => {
            let last = reported(adsb, c.addr, (t_ms - BESIDE_MS, t_ms)).last();
            let left = last.is_some_and(|r| !agree(ours, r.1));
            Some(if left { Why::OursLeft } else { Why::FewReports })
        }
    }
}

/// The reference's velocity and ours, of a pair within the position limit that is shown to be one
/// aircraft and whose two velocities differ.
fn differing(
    c: &PathCheck,
    their_path: Option<&Path>,
    adsb: &AdsbTimes,
) -> Option<(Motion, Motion)> {
    let t_ms = c.record.time_ms;
    let near = distance_nm(
        (c.record.lat_e7, c.record.lon_e7),
        (c.own.lat_e7, c.own.lon_e7),
    ) <= POSITION_NM;
    let same = of_ours(c, squawked(adsb, c.addr, t_ms))?;
    let (theirs, ours) = (stated(&c.record)?, ours_stated(&c.own)?);
    let shown = same || beside(their_path, adsb.places.get(&c.addr), t_ms);
    (near && shown && !agree(theirs, ours)).then_some((theirs, ours))
}

/// Our velocity on the row that took a report of time `t_ms`.
fn taken(rows: &[Own], t_ms: i64) -> Option<(&Own, Motion)> {
    let at = rows.partition_point(|o| o.time_ns < t_ms.saturating_mul(1_000_000));
    let row = rows.get(at)?;
    let near = row.time_ns / 1_000_000 - t_ms <= TAKEN_MS;
    near.then(|| ours_stated(row)).flatten().map(|v| (row, v))
}

/// The class of a difference in velocity that our forecast makes, ours being off what the aircraft
/// reported next, or else last. No report has come for [`GAP_MS`] and ours, which was on the last
/// one when it took it, has turned since; or none for [`COAST_MS`] and the aircraft was turning;
/// or the first report after a gap is one ours has turned past.
fn carried(
    c: &PathCheck,
    their_path: Option<&Path>,
    adsb: &AdsbTimes,
    rows: &[Own],
) -> Option<Class> {
    let t_ms = c.record.time_ms;
    let (_, ours) = differing(c, their_path, adsb)?;
    let said: Vec<(i64, Motion)> = reported(
        adsb,
        c.addr,
        (t_ms - BESIDE_MS, t_ms + ARBITER_NEAR_S * 1000),
    )
    .collect();
    let (past, next) = said.split_at(said.partition_point(|r| r.0 <= t_ms));
    let last = *past.last()?;
    if agree(ours, next.first().unwrap_or(&last).1) {
        return None;
    }
    let turned_since = t_ms - last.0 > GAP_MS
        && ours.0 > TRACK_MIN_KT
        && taken(rows, last.0).is_some_and(|(_, then)| {
            agree(then, last.1) && angle_between(then.1, ours.1) > CARRIED_DEG
        });
    if turned_since {
        return Some(Class::OursCoastedTurn);
    }
    if t_ms - last.0 > COAST_MS {
        let turned = past.iter().any(|r| {
            r.0 >= last.0 - TURN_BEFORE_MS && angle_between(r.1 .1, last.1 .1) > CARRIED_DEG
        });
        return turned.then_some(Class::OursCoastedTurn);
    }
    let gap = past
        .windows(2)
        .rev()
        .filter_map(|w| Some((w.first()?, w.get(1)?)))
        .find(|(a, b)| b.0 - a.0 > COAST_MS && b.0 >= t_ms - GAP_BACK_MS)?;
    // Degrees to the right, from -180 to 180.
    let right = |from: f64, to: f64| (to - from + 540.0).rem_euclid(360.0) - 180.0;
    let turn = right(gap.0 .1 .1, last.1 .1);
    let beyond = right(last.1 .1, ours.1);
    let past_it = turn.abs() > CARRIED_DEG && beyond.abs() > TRACK_DEG && turn * beyond > 0.0;
    past_it.then_some(Class::OursTurnAcrossGap)
}

/// [`Class::OursSpeedFromMiss`]: in the 30 s before, the first report after a gap was far off our
/// track, our speed after it was not the report's, and at the record ours is still not the speed
/// the aircraft reported next, or else last.
fn missed(
    c: &PathCheck,
    their_path: Option<&Path>,
    adsb: &AdsbTimes,
    rows: &[Own],
) -> Option<Class> {
    let t_ms = c.record.time_ms;
    let (_, ours) = differing(c, their_path, adsb)?;
    let said: Vec<(i64, Motion)> = reported(
        adsb,
        c.addr,
        (t_ms - BESIDE_MS, t_ms + ARBITER_NEAR_S * 1000),
    )
    .collect();
    let past = said.partition_point(|r| r.0 <= t_ms);
    let now = said.get(past).or_else(|| said.get(past.checked_sub(1)?))?;
    if (ours.0 - now.1 .0).abs() <= SPEED_KT {
        return None;
    }
    let places = adsb.places.get(&c.addr)?;
    let after_gap = said.get(..past)?.windows(2).filter_map(|w| {
        let (before, report) = (w.first()?, w.get(1)?);
        (report.0 - before.0 > GAP_MS && report.0 >= t_ms - GAP_BACK_MS).then_some(report)
    });
    let moved = after_gap.into_iter().any(|report| {
        let at = rows.partition_point(|o| o.time_ns < report.0.saturating_mul(1_000_000));
        let previous = at.checked_sub(1).and_then(|i| rows.get(i));
        let place = places.iter().find(|p| p.0 == report.0);
        let (Some(previous), Some(place), Some((_, took))) =
            (previous, place, taken(rows, report.0))
        else {
            return false;
        };
        let Some((kt, deg)) = ours_stated(previous) else {
            return false;
        };
        let hours = (report.0 - previous.time_ns / 1_000_000) as f64 / 3_600_000.0;
        let (east, north) = deg.to_radians().sin_cos();
        let degrees = |e7: i32| f64::from(e7) * 1e-7;
        let lat = degrees(previous.lat_e7) + north * kt * hours / 60.0;
        let shrink = lat.to_radians().cos();
        let lon = degrees(previous.lon_e7) + east * kt * hours / 60.0 / shrink.max(0.1);
        let carried = ((lat * 1e7) as i32, (lon * 1e7) as i32);
        distance_nm((place.1, place.2), carried) > FAR_NM && (took.0 - report.1 .0).abs() > SPEED_KT
    });
    moved.then_some(Class::OursSpeedFromMiss)
}

/// [`Judged::Followed`]: velocity reports of the aircraft within 5 s on both sides of the record
/// each agree with ours and not with the reference's. It says our filter follows the reports, not
/// that they are right: the reference's own positions take it back where their motion agrees with
/// its velocity and not with ours.
fn followed(c: &PathCheck, their_path: Option<&Path>, adsb: &AdsbTimes) -> Option<Judged> {
    let t_ms = c.record.time_ms;
    let (theirs, ours) = differing(c, their_path, adsb)?;
    let near_ms = ARBITER_NEAR_S * 1000;
    let said: Vec<(i64, Motion)> =
        reported(adsb, c.addr, (t_ms - near_ms, t_ms + near_ms)).collect();
    let (past, next) = said.split_at(said.partition_point(|r| r.0 <= t_ms));
    let ours_alone = |r: &(i64, Motion)| agree(ours, r.1) && !agree(theirs, r.1);
    let both = ours_alone(past.last()?) && ours_alone(next.first()?);
    let taken_back =
        motion(their_path, t_ms).is_some_and(|path| agree(theirs, path) && !agree(ours, path));
    (both && !taken_back).then_some(Judged::Followed)
}

/// [`Judged::Placed`]: the record, over the position limit from ours and shown by address or code to
/// be our aircraft's, is that far too from where the aircraft's reports within 5 s before and after
/// it put the aircraft at its time, and ours is within [`REPORTED_NM`] of there. As
/// [`followed`], it says we are on the source we track from.
fn placed(c: &PathCheck, adsb: &AdsbTimes) -> Option<Judged> {
    let t_ms = c.record.time_ms;
    let apart = |a: (i32, i32), b: (i32, i32)| distance_nm(a, b) > POSITION_NM;
    let record = (c.record.lat_e7, c.record.lon_e7);
    let ours = (c.own.lat_e7, c.own.lon_e7);
    let coded = codes(c, squawked(adsb, c.addr, t_ms)).is_some_and(|(a, b)| a == b);
    if !apart(record, ours) || !(c.record.addr == Some(c.addr) || coded) {
        return None;
    }
    let places = adsb.places.get(&c.addr)?;
    let next = places.partition_point(|p| p.0 <= t_ms);
    let before = places.get(next.checked_sub(1)?)?;
    let after = places.get(next)?;
    let near_ms = ARBITER_NEAR_S * 1000;
    if t_ms - before.0 > near_ms || after.0 - t_ms > near_ms {
        return None;
    }
    let part = (t_ms - before.0) as f64 / (after.0 - before.0) as f64;
    let at = |a: i32, b: i32| (f64::from(a) + part * (f64::from(b) - f64::from(a))) as i32;
    let there = (at(before.1, after.1), at(before.2, after.2));
    (apart(record, there) && distance_nm(ours, there) <= REPORTED_NM).then_some(Judged::Placed)
}

/// Whether the reference's own positions contradict a class given on the aircraft's report alone:
/// their motion agrees with the reference's velocity and not with ours, in what the class is about.
fn contradicted(c: &PathCheck, class: Class, their_path: Option<&Path>) -> bool {
    let (Some(path), Some(theirs), Some(ours)) = (
        motion(their_path, c.record.time_ms),
        stated(&c.record),
        ours_stated(&c.own),
    ) else {
        return false;
    };
    match class {
        Class::ReferenceSpeedOff => {
            (path.0 - theirs.0).abs() <= SPEED_KT && (path.0 - ours.0).abs() > SPEED_KT
        }
        Class::ReferenceTrackOff => {
            path.0 > TRACK_MIN_KT
                && angle_between(path.1, theirs.1) <= TRACK_DEG
                && angle_between(path.1, ours.1) > TRACK_DEG
        }
        _ => false,
    }
}

/// Positions of one track: time (ms), latitude and longitude (1e-7 degree).
type Path = Vec<(i64, i32, i32)>;

/// The reference's paths by producing facility and track number.
type TheirPaths = HashMap<([u8; 4], u32), Path>;

/// Ground speed (kt) and track angle (degree).
type Motion = (f64, f64);

/// The motion between the two positions around `t_ms` whose middle is nearest it, of those
/// [`SPAN_MS`] apart; of two as near, the longer.
fn motion(path: Option<&Path>, t_ms: i64) -> Option<Motion> {
    let path = path?;
    let around = |from: i64, to: i64| {
        let at = |t| path.partition_point(|p| p.0 < t);
        path.get(at(from)..at(to + 1)).unwrap_or_default()
    };
    let before = around(t_ms - SPAN_MS.end(), t_ms);
    let after = around(t_ms, t_ms + SPAN_MS.end());
    let pairs = before
        .iter()
        .flat_map(|a| after.iter().map(move |b| (a, b)));
    let (a, b) = pairs
        .filter(|(a, b)| SPAN_MS.contains(&(b.0 - a.0)))
        .min_by_key(|(a, b)| ((a.0 + b.0 - 2 * t_ms).abs(), a.0 - b.0))?;
    let hours = (b.0 - a.0) as f64 / 3_600_000.0;
    let degrees = |x: i32| f64::from(x) * 1e-7;
    let mid = (degrees(a.1) + degrees(b.1)) / 2.0;
    let east = (degrees(b.2) - degrees(a.2)) * 60.0 * mid.to_radians().cos();
    let north = (degrees(b.1) - degrees(a.1)) * 60.0;
    Some(speed_track(east / hours, north / hours))
}

/// Whether two motions are within the limits of the track figures.
fn agree(a: Motion, b: Motion) -> bool {
    let slow = a.0 <= TRACK_MIN_KT || b.0 <= TRACK_MIN_KT;
    (a.0 - b.0).abs() <= SPEED_KT && (slow || angle_between(a.1, b.1) <= TRACK_DEG)
}

/// What the paths say of a pair: `theirs` and `ours` are the stated velocities, `their_path` and
/// `our_path` the motion each side's positions make.
fn verdict(
    (theirs, ours): (Option<Motion>, Option<Motion>),
    their_path: Option<Motion>,
    our_path: Option<Motion>,
) -> &'static str {
    let (Some(theirs), Some(ours)) = (theirs, ours) else {
        return "a velocity not stated";
    };
    let Some(path) = their_path else {
        return "too few positions of the reference's track";
    };
    let ours_own = our_path.map(|own| agree(ours, own));
    match (agree(theirs, path), agree(ours, path), ours_own) {
        (false, true, _) => "the reference's velocity is off its own path, ours agrees with it",
        (true, true, _) => "both velocities agree with the reference's path",
        (true, false, Some(true)) => "each agrees with its own path and the paths differ",
        (true, false, Some(false)) => "FINDING: ours is off both paths, the reference's agrees",
        (true, false, None) => "ours is off the reference's path, too few positions of ours",
        (false, false, Some(true)) => "the reference's is off its path, ours agrees with our own",
        (false, false, _) => "neither velocity agrees with the reference's path",
    }
}

/// The state of the flight at the record, which says why a velocity of ours may be off.
fn flight_state(adsb: &AdsbTimes, addr: u32, t_ms: i64, first_ms: Option<i64>) -> String {
    let said = adsb.trk.get(&addr).map_or(&[][..], Vec::as_slice);
    let mut near = said.iter().filter(|r| (r.0 - t_ms).abs() <= WINDOW_MS);
    let turning = near.next().is_some_and(|a| {
        near.any(|b| angle_between(f64::from(a.1) / 10.0, f64::from(b.1) / 10.0) > TURN_DEG)
    });
    let started = first_ms.is_none_or(|first| t_ms - first < STARTED_MS);
    let reports = adsb.all.get(&addr).map_or(0, |v| {
        v.iter()
            .filter(|t| (t_ms - 10_000..=t_ms).contains(*t))
            .count()
    });
    let states = [
        (turning, "turning"),
        (started, "just started"),
        (reports < SPARSE_REPORTS, "sparse reports"),
    ];
    let found: Vec<&str> = states.iter().filter(|s| s.0).map(|s| s.1).collect();
    if found.is_empty() {
        "steady".to_string()
    } else {
        found.join(", ")
    }
}

fn stated(record: &Track) -> Option<Motion> {
    let (x, y) = (record.vx_e2?, record.vy_e2?);
    Some(speed_track(f64::from(x) * 0.01, f64::from(y) * 0.01))
}

fn ours_stated(own: &Own) -> Option<Motion> {
    let known = own.east_mmps != SPEED_NOT_PROVIDED && own.north_mmps != SPEED_NOT_PROVIDED;
    known.then(|| {
        speed_track(
            f64::from(own.east_mmps) / MMPS_PER_KT,
            f64::from(own.north_mmps) / MMPS_PER_KT,
        )
    })
}

/// The reference's paths by producing facility and track number, ours by address, the
/// reference's positions that carry our address, and our rows, of the tracks the checks name.
fn paths(checks: &[PathCheck], records: &[Track], frames: &[Update]) -> Paths {
    let key = |r: &Track| r.track_num.map(|n| (r.src, n));
    let mut theirs: TheirPaths = checks
        .iter()
        .filter_map(|c| Some((key(&c.record)?, Path::new())))
        .collect();
    for r in records {
        if let Some(path) = key(r).and_then(|k| theirs.get_mut(&k)) {
            path.push((r.time_ms, r.lat_e7, r.lon_e7));
        }
    }
    theirs.values_mut().for_each(|p| p.sort_unstable());
    let mut named: HashMap<u32, Path> = checks.iter().map(|c| (c.addr, Path::new())).collect();
    for r in records {
        if let Some(path) = r.addr.and_then(|a| named.get_mut(&a)) {
            path.push((r.time_ms, r.lat_e7, r.lon_e7));
        }
    }
    let mut rows: HashMap<u32, Vec<Own>> = checks.iter().map(|c| (c.addr, Vec::new())).collect();
    for (_, frame) in frames {
        for (addr, own) in frame {
            if let Some(of) = rows.get_mut(addr) {
                of.push(*own);
            }
        }
    }
    let place = |o: &Own| (o.time_ns / 1_000_000, o.lat_e7, o.lon_e7);
    let ours = rows
        .iter()
        .map(|(addr, of)| (*addr, of.iter().map(place).collect()))
        .collect();
    Paths {
        theirs,
        ours,
        named,
        rows,
    }
}

/// What the checks are judged against.
struct Paths {
    theirs: TheirPaths,
    ours: HashMap<u32, Path>,
    named: HashMap<u32, Path>,
    rows: HashMap<u32, Vec<Own>>,
}

/// The columns of [`pair_row`].
pub const PAIR_COLUMNS: &str = "output\tkind\ttime_ms\tsrc\ttrack\tlat\tlon\talt\tvx_e2\tvy_e2\taddr\tbeacon\tadsb\tour_addr\tour_lat\tour_lon\tour_alt\tour_east_mmps\tour_north_mmps\tverdict\tstate\tsettled";

/// A pair as one row of `pairs.tsv`; `-` for what the record does not state.
fn pair_row(c: &PathCheck, said: &str, state: &str, settled: &str) -> String {
    fn or<T: ToString>(v: Option<T>) -> String {
        v.map_or("-".to_string(), |v| v.to_string())
    }
    let (r, own) = (&c.record, &c.own);
    let kind = match (c.suspect, c.counted) {
        (true, _) => "suspect",
        (false, true) => "radar",
        (false, false) => "other",
    };
    [
        c.output.to_string(),
        kind.to_string(),
        r.time_ms.to_string(),
        String::from_utf8_lossy(&r.src)
            .trim_end_matches('\0')
            .to_string(),
        or(r.track_num),
        r.lat_e7.to_string(),
        r.lon_e7.to_string(),
        or(r.alt_ft),
        or(r.vx_e2),
        or(r.vy_e2),
        or(r.addr),
        or(r.beacon),
        or(r.adsb.map(u8::from)),
        c.addr.to_string(),
        own.lat_e7.to_string(),
        own.lon_e7.to_string(),
        own.alt_ft.to_string(),
        own.east_mmps.to_string(),
        own.north_mmps.to_string(),
        said.to_string(),
        state.to_string(),
        settled.to_string(),
    ]
    .join("\t")
}

/// How many pairs the paths judged each way, by the output they are of.
pub type PathCounts = BTreeMap<(&'static str, String), u64>;

/// One update of our record: its time (ns) and the tracks by address.
pub type Update = (i64, Vec<(u32, Own)>);

/// Judges `checks` by the paths of `records` and `frames`, counts them into `counts` and lists the
/// suspects and the findings in `report`. `begun` is when the run first held each address (ms),
/// which `frames` need not reach back to. Returns what the references settle of the pairs no
/// class has named.
pub fn check_paths(
    checks: &[PathCheck],
    (records, frames): (&[Track], &[Update]),
    (adsb, begun): (&AdsbTimes, &HashMap<u32, i64>),
    (counts, report): (&mut PathCounts, &mut Report),
) -> Vec<(PathCheck, Judged)> {
    let Paths {
        theirs,
        ours,
        named,
        rows,
    } = paths(checks, records, frames);
    let mut judged = Vec::new();
    for c in checks {
        let t_ms = c.record.time_ms;
        let their_path = c
            .record
            .track_num
            .and_then(|n| theirs.get(&(c.record.src, n)));
        let our_path = ours.get(&c.addr);
        let said = verdict(
            (stated(&c.record), ours_stated(&c.own)),
            motion(their_path, t_ms),
            motion(our_path, t_ms),
        );
        let taken_back = c.older.map(|class| contradicted(c, class, their_path));
        if taken_back == Some(false) {
            continue;
        }
        let mut settled_as = None;
        if c.listed.is_some() {
            let rows = rows.get(&c.addr).map_or(&[][..], Vec::as_slice);
            let elsewhere = stands_elsewhere(named.get(&c.addr), our_path, c);
            let settled = settle(c, their_path, elsewhere, adsb);
            // What the reference is at fault for comes first; a cause of ours names our own.
            let settled = settled
                .filter(|said| *said != Judged::OursOff)
                .or_else(|| missed(c, their_path, adsb, rows).map(Judged::Ours))
                .or_else(|| carried(c, their_path, adsb, rows).map(Judged::Ours))
                .or_else(|| followed(c, their_path, adsb))
                .or_else(|| placed(c, adsb))
                .or(settled)
                .or_else(|| why(c, their_path, adsb).map(Judged::Noted))
                .or(taken_back.map(|_| Judged::Unsettled));
            settled_as = settled;
            judged.extend(settled.map(|said| (*c, said)));
        }
        let first = begun.get(&c.addr).copied();
        let finding = said.starts_with("FINDING");
        let state = flight_state(adsb, c.addr, t_ms, first);
        let settled_as = settled_as.map_or("-".to_string(), |s| format!("{s:?}"));
        report.pairs.push(pair_row(c, said, &state, &settled_as));
        if !c.counted {
            continue;
        }
        let line = if c.suspect {
            format!("tracker suspect\t{said}\t{state}")
        } else if finding {
            format!("radar pair\t{said}\t{state}")
        } else {
            format!("radar pair\t{said}\t-")
        };
        if c.suspect || finding {
            report.list(Difference {
                output: c.output,
                class: Class::Unexplained,
                time_ms: t_ms,
                key: format!("path {:06X}", c.addr),
                detail: line.replace('\t', ": "),
            });
        }
        *counts.entry((c.output, line)).or_default() += 1;
    }
    judged
}

/// Adds the counts to the figure of each output.
pub fn path_lines(counts: PathCounts, report: &mut Report) {
    for ((output, line), n) in counts {
        if let Some(figure) = report.figures.iter_mut().find(|f| f.output == output) {
            figure.text.push(format!("path\t{line}\t{n}"));
        }
    }
}

#[cfg(test)]
#[path = "own_path_tests.rs"]
mod tests;
