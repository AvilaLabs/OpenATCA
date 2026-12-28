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
    /// The place of the pair's difference in the list, when no class has named it yet.
    pub listed: Option<usize>,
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

/// Whether the reference's velocity is an earlier one of the aircraft's own: the two reports nearest
/// the record both agree with ours and neither with the reference's, which a report of the time
/// before does. Two, so that one bad report says nothing; no more, as a turning aircraft's reports
/// part within seconds.
fn earlier(adsb: &AdsbTimes, addr: u32, t_ms: i64, (theirs, ours): (Motion, Motion)) -> bool {
    let near_ms = ARBITER_NEAR_S * 1000;
    let mut now: Vec<(i64, Motion)> =
        reported(adsb, addr, (t_ms - near_ms, t_ms + near_ms)).collect();
    now.sort_by_key(|r| (r.0 - t_ms).abs());
    now.truncate(2);
    now.len() == 2
        && now.iter().all(|r| agree(ours, r.1) && !agree(theirs, r.1))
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
    let squawk = adsb.squawk.get(&c.addr).and_then(|said| {
        let at = said.partition_point(|s| s.0 <= t_ms + ARBITER_NEAR_S * 1000);
        at.checked_sub(1).and_then(|i| said.get(i)).map(|s| s.1)
    });
    let code = |code: Option<u16>| code.filter(|c| *c != SHARED_CODE);
    let codes = code(c.record.beacon).zip(code(squawk));
    let our_address = c.record.addr == Some(c.addr);
    if !our_address && (elsewhere || codes.is_some_and(|(a, b)| a != b)) {
        return Some(Judged::Another);
    }
    let no_address = c.record.addr.filter(|a| *a != 0).is_none();
    let same = our_address || (no_address && codes.is_some_and(|(a, b)| a == b));
    let near = distance_nm(
        (c.record.lat_e7, c.record.lon_e7),
        (c.own.lat_e7, c.own.lon_e7),
    ) <= POSITION_NM;
    if !near || !(our_address || no_address) {
        return None;
    }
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

/// The reference's paths by producing facility and track number, ours by address, and the
/// reference's positions that carry our address, of the tracks the checks name.
fn paths(
    checks: &[PathCheck],
    records: &[Track],
    frames: &[(i64, Vec<(u32, Own)>)],
) -> (TheirPaths, HashMap<u32, Path>, HashMap<u32, Path>) {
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
    let mut ours: HashMap<u32, Path> = checks.iter().map(|c| (c.addr, Path::new())).collect();
    for (_, frame) in frames {
        for (addr, own) in frame {
            if let Some(path) = ours.get_mut(addr) {
                path.push((own.time_ns / 1_000_000, own.lat_e7, own.lon_e7));
            }
        }
    }
    (theirs, ours, named)
}

/// The columns of [`pair_row`].
pub const PAIR_COLUMNS: &str = "output\tkind\ttime_ms\tsrc\ttrack\tlat\tlon\talt\tvx_e2\tvy_e2\taddr\tbeacon\tadsb\tour_addr\tour_lat\tour_lon\tour_alt\tour_east_mmps\tour_north_mmps\tverdict\tstate";

/// A pair as one row of `pairs.tsv`; `-` for what the record does not state.
fn pair_row(c: &PathCheck, said: &str, state: &str) -> String {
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
    let (theirs, ours, named) = paths(checks, records, frames);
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
        if c.listed.is_some() {
            let elsewhere = stands_elsewhere(named.get(&c.addr), our_path, c);
            let settled = settle(c, their_path, elsewhere, adsb);
            judged.extend(settled.map(|said| (*c, said)));
        }
        let first = begun.get(&c.addr).copied();
        let finding = said.starts_with("FINDING");
        let state = flight_state(adsb, c.addr, t_ms, first);
        report.pairs.push(pair_row(c, said, &state));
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
