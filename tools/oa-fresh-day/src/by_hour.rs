//! The parts of a comparison that a day is too big to hold at once: the record's tracks, the STARS
//! records and the ADS-B reports are read a piece of the run at a time (OA-MEAS-007). Each piece
//! reads [`BEFORE_NS`] and [`AFTER_NS`] more than it judges, so that what stands across an edge is
//! judged once, in its own piece, against all it is set against in one reading. The SFDPS messages
//! and the flight table are held for the whole run by the caller.

use crate::centre::Centre;
use crate::feeds::{
    adsb_seconds, adsb_times, reaching, stars_records, AdsbTimes, Eram, Named, ReadCounts, Stars,
    Window,
};
use crate::grade::Own;
use crate::judges::Judges;
use crate::own_path::{check_paths, path_lines, PathCounts};
use crate::shadow::{
    compare_tracks_labels, ours_in_reference, plan_minute, samples, Cover, RefFlags, Report,
    Tracks, WARMUP_S,
};
use crate::stdds_extract::Track;
use crate::tracks_file::read_frames;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// How long before a piece is read: the warm-up of the track matching and of a path.
const BEFORE_NS: i64 = 600_000_000_000;
/// How long after it: a path is made of positions up to 40 s past its record.
const AFTER_NS: i64 = 60_000_000_000;
/// Reports of one name no further apart than this are one stretch, as the clip's reader has it.
const NAME_GAP_MS: i64 = 60_000;

/// One piece: what is read, and the times (ms) that are judged, from the first up to the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub read: Window,
    pub judged: (i64, i64),
}

/// The pieces of `run`, cut at the multiples of `len_ns` of the clock. The first judges everything
/// before its end and the last everything from its start.
pub fn pieces(run: Window, len_ns: i64) -> Vec<Piece> {
    let len = len_ns.max(1);
    let first = run.from_ns.div_euclid(len);
    let last = run.to_ns.saturating_sub(1).div_euclid(len).max(first);
    (first..=last)
        .map(|n| {
            let (lo, hi) = (n * len, (n + 1) * len);
            Piece {
                read: Window {
                    from_ns: run.from_ns.max(lo - BEFORE_NS),
                    to_ns: run.to_ns.min(hi + AFTER_NS),
                },
                judged: (
                    if n == first { i64::MIN } else { lo / 1_000_000 },
                    if n == last { i64::MAX } else { hi / 1_000_000 },
                ),
            }
        })
        .collect()
}

fn within(part: (i64, i64), t_ms: i64) -> bool {
    (part.0..part.1).contains(&t_ms)
}

/// Adds the figures, differences and notes of `from`, a figure of an output `into` has being
/// summed with it.
pub fn absorb(into: &mut Report, from: Report) {
    for f in from.figures {
        let Some(sum) = into.figures.iter_mut().find(|g| g.output == f.output) else {
            into.figures.push(f);
            continue;
        };
        sum.compared += f.compared;
        sum.agree += f.agree;
        for (class, n) in f.classes {
            *sum.classes.entry(class).or_default() += n;
        }
        for (name, n) in f.other {
            match sum.other.iter_mut().find(|o| o.0 == name) {
                Some(of) => of.1 += n,
                None => sum.other.push((name, n)),
            }
        }
        sum.text.extend(f.text);
    }
    for d in from.differences {
        into.list(d);
    }
    into.notes.extend(from.notes);
    into.pairs.extend(from.pairs);
}

/// The stretches of names of two readings, as one reading would have made them.
fn add_names(into: &mut Vec<Named>, from: &[Named]) {
    for n in from {
        let mut joined = *n;
        into.retain(|o| {
            let one = o.name == joined.name
                && o.first_ms <= joined.last_ms + NAME_GAP_MS
                && o.last_ms >= joined.first_ms - NAME_GAP_MS;
            if one {
                joined.first_ms = joined.first_ms.min(o.first_ms);
                joined.last_ms = joined.last_ms.max(o.last_ms);
            }
            !one
        });
        into.push(joined);
    }
}

/// What the record's updates and the clip held over the run, for the notes.
#[derive(Debug, Default)]
pub struct Seen {
    pub updates: usize,
    pub track_updates: usize,
    /// Addresses with any report, a ground speed, a ground report and code 1200.
    pub addresses: [HashSet<u32>; 4],
    pub speed_reports: usize,
}

/// What the STARS recordings held over the run.
#[derive(Debug, Default)]
pub struct StarsSeen {
    pub counts: ReadCounts,
    pub records: usize,
    pub unknown: Vec<String>,
    pub skipped: Vec<String>,
}

/// Where STARS comes from: the recordings, the compact extract of their tracks, or nowhere.
pub enum StarsFrom<'a> {
    Capture(&'a [PathBuf]),
    Extract(Vec<Track>),
    None,
}

pub struct Inputs<'a> {
    pub run: &'a Path,
    pub clips: &'a [PathBuf],
    pub stars: StarsFrom<'a>,
    pub centre: Centre,
    /// The box the reports are cut to, when the session's were.
    pub area: Option<[i32; 4]>,
    /// The SFDPS messages of the whole run, none without SFDPS.
    pub sfdps: Option<&'a [Eram]>,
    /// The addresses whose report times are kept for the whole run.
    pub wanted: HashSet<u32>,
    pub piece_ns: i64,
}

/// What the pieces gave.
#[derive(Default)]
pub struct Gathered {
    /// The figures against STARS's records, and against SFDPS's positions.
    pub tracks: Report,
    pub positions: Report,
    /// The names every address broadcast over the run, and the report times of those wanted.
    pub adsb: AdsbTimes,
    /// The first STARS record received of each plan and minute.
    pub stars: Vec<Stars>,
    pub seen: Seen,
    pub stars_seen: StarsSeen,
    /// The first and last update, ms.
    pub updates_ms: (i64, i64),
}

/// The window of the record's updates: from the first to a second past the last.
pub fn run_window(run: &Path) -> Result<Window, String> {
    let mut frames = read_frames(run)?.map(|f| f.0);
    let Some(first) = frames.next() else {
        return Err("the run record has no updates".to_string());
    };
    let last = frames.last().unwrap_or(first);
    Ok(Window {
        from_ns: first,
        to_ns: last.saturating_add(1_000_000_000),
    })
}

/// For each piece, the records of its times that were received before what it reads, and after.
type Late = Vec<[Vec<Stars>; 2]>;

fn add_new<'a>(into: &mut Vec<String>, names: impl Iterator<Item = &'a String>) {
    for name in names {
        if !into.contains(name) {
            into.push(name.clone());
        }
    }
}

/// STARS's records of `centre` received in `window`, read from those of the recordings that can
/// hold them. A name gives its recording's start to the second, so the one before it is kept for
/// that second.
fn stars_of(
    files: &[PathBuf],
    window: Window,
    centre: Centre,
) -> Result<(Vec<Stars>, ReadCounts, oa_stdds::Stats), String> {
    let from_ns = window.from_ns.saturating_sub(1_000_000_000);
    let of = reaching(files, Window { from_ns, ..window });
    let (rows, counts, stats) = stars_records(&of, window, &[centre])?;
    Ok((rows.into_iter().next().unwrap_or_default(), counts, stats))
}

/// The first pass over STARS, whose readings do not overlap: the radar cover, the addresses of the
/// run, into `plans` the first record received of each plan and minute, and for each piece the
/// records of its times that were received outside what it reads.
fn count_stars(
    from: &StarsFrom<'_>,
    (run, warm): (Window, i64),
    (centre, len): (Centre, i64),
    (seen, plans): (&mut StarsSeen, &mut Vec<Stars>),
) -> Result<(Cover, bool, Late), String> {
    let mut planned = HashSet::new();
    let cut = pieces(run, len);
    let mut late: Late = cut.iter().map(|_| Default::default()).collect();
    let mut cover = Cover::from_records([]);
    let kept = |t: &&Track| within((warm, run.to_ns / 1_000_000), t.time_ms);
    let mut any = false;
    match from {
        StarsFrom::Capture(files) => {
            for piece in &cut {
                let core = Window {
                    from_ns: run.from_ns.max(piece.judged.0.saturating_mul(1_000_000)),
                    to_ns: run.to_ns.min(piece.judged.1.saturating_mul(1_000_000)),
                };
                let (rows, counts, stats) = stars_of(files, core, centre)?;
                let all = &mut seen.counts;
                all.frames_in_window += counts.frames_in_window;
                seen.records += rows.len();
                for s in &rows {
                    let t = s.track.time_ms.saturating_mul(1_000_000);
                    for (of, [before, after]) in cut.iter().zip(late.iter_mut()) {
                        if of.read.contains(t) && !of.read.contains(s.recv_ns) {
                            let side = if s.recv_ns < of.read.from_ns {
                                &mut *before
                            } else {
                                &mut *after
                            };
                            side.push(*s);
                        }
                    }
                }
                add_new(&mut seen.unknown, stats.unknown.iter().map(|u| &u.text));
                add_new(&mut seen.skipped, stats.skipped.iter().map(|s| &s.0));
                let new = |s: &&Stars| plan_minute(s).is_some_and(|k| planned.insert(k));
                plans.extend(rows.iter().filter(new));
                any |= rows.iter().map(|s| &s.track).any(|t| kept(&t));
                cover.add(rows.iter().map(|s| &s.track).filter(kept));
            }
        }
        StarsFrom::Extract(tracks) => {
            any = tracks.iter().any(|t| kept(&t));
            cover.add(tracks.iter().filter(kept));
        }
        StarsFrom::None => {}
    }
    Ok((cover, any, late))
}

/// The en route positions of the messages that lie in the center, as tracks.
fn positions(rows: &[Eram], centre: Centre, times: (i64, i64)) -> Vec<Track> {
    // The address of ERAM's own ADS-B target where it carried one, else the plan's: a position is of
    // the target, and a filed address may be another aircraft's.
    let mut address_of: HashMap<u128, u32> = rows
        .iter()
        .filter_map(|r| r.address.map(|a| (r.gufi, a)))
        .collect();
    address_of.extend(
        rows.iter()
            .filter_map(|r| r.adsb_address.map(|a| (r.gufi, a))),
    );
    rows.iter()
        .filter_map(|r| {
            let (t, lat, lon, alt) = r.position?;
            if !centre.holds(lat, lon) || !within(times, t) {
                return None;
            }
            Some(Track {
                time_ms: t,
                lat_e7: lat,
                lon_e7: lon,
                alt_ft: alt,
                vx_e2: r.velocity_dkt.map(|v| i32::from(v.0) * 10),
                vy_e2: r.velocity_dkt.map(|v| i32::from(v.1) * 10),
                vvert: None,
                addr: address_of.get(&r.gufi).copied(),
                track_num: None,
                beacon: None,
                adsb: None,
                src: *b"ERAM",
            })
        })
        .collect()
}

/// The figures of one reference as they are gathered.
struct Against {
    tracks: Tracks,
    paths: PathCounts,
    /// What the paths listed, which follows what the tracks listed.
    found: Report,
}

impl Against {
    fn new(labels: (&'static str, &'static str), split: bool, centre: Centre) -> Self {
        Self {
            tracks: Tracks::new(labels, split),
            paths: PathCounts::new(),
            found: Report {
                centre,
                ..Report::default()
            },
        }
    }

    /// Grades those of `read` inside `judged`; the paths are made of all of `read`.
    fn add(
        &mut self,
        read: &[Track],
        judged: (i64, i64),
        frames: &[(i64, Vec<(u32, Own)>)],
        (adsb, begun): (&AdsbTimes, &HashMap<u32, i64>),
        flags: &RefFlags,
    ) {
        let mut records: Vec<Track> = read
            .iter()
            .filter(|t| within(judged, t.time_ms))
            .copied()
            .collect();
        let checks = self
            .tracks
            .add(&mut records, frames.iter().cloned(), adsb, flags);
        let (read_at, into) = ((read, frames), (&mut self.paths, &mut self.found));
        let judged = check_paths(&checks, read_at, (adsb, begun), into);
        self.tracks.judged(&judged);
    }

    fn finish(self, report: &mut Report) {
        self.tracks.finish(report);
        path_lines(self.paths, report);
        absorb(report, self.found);
    }
}

/// The resident peak of this process so far, MB.
fn peak_mb() -> u64 {
    let status = oa_sealed::read_to_string(Path::new("/proc/self/status")).unwrap_or_default();
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .map_or(0, |kb| kb / 1024)
}

/// Reads the run a piece at a time and compares what a piece holds; `judges` are given each
/// piece's updates.
pub fn gather(i: &Inputs<'_>, mut judges: Option<&mut Judges<'_>>) -> Result<Gathered, String> {
    let run = run_window(i.run)?;
    let (w0, w1) = (run.from_ns / 1_000_000, run.to_ns / 1_000_000);
    let warm = w0 + WARMUP_S * 1000;
    let mut out = Gathered {
        updates_ms: (w0, (run.to_ns - 1_000_000_000) / 1_000_000),
        ..Gathered::default()
    };
    out.tracks.centre = i.centre;
    out.positions.centre = i.centre;
    let into = (&mut out.stars_seen, &mut out.stars);
    let (cover, any_stars, mut late) =
        count_stars(&i.stars, (run, warm), (i.centre, i.piece_ns), into)?;
    let [stars_labels, sfdps_labels] = compare_tracks_labels();
    let mut stars = any_stars.then(|| Against::new(stars_labels, true, i.centre));
    let mut sfdps = i.sfdps.map(|_| Against::new(sfdps_labels, false, i.centre));
    let all_positions = i
        .sfdps
        .map_or(Vec::new(), |rows| positions(rows, i.centre, (warm, w1)));
    let mut ours_found = Report {
        centre: i.centre,
        ..Report::default()
    };
    // The holes of the clips are of the whole run: one can outlast what a piece reads.
    let seconds = adsb_seconds(i.clips, run, i.area)?;
    let mut frames = read_frames(i.run)?.peekable();
    let mut held = VecDeque::new();
    // When the run first held each address, which a piece does not read back to.
    let mut begun = HashMap::new();
    let cut = pieces(run, i.piece_ns);
    for (at, piece) in cut.iter().enumerate() {
        while let Some(frame) = frames.next_if(|f| f.0 < piece.read.to_ns) {
            // Each update is read once, so it is counted as it is read.
            out.seen.updates += 1;
            out.seen.track_updates += frame.1.len();
            for (addr, own) in &frame.1 {
                begun.entry(*addr).or_insert(own.time_ns / 1_000_000);
            }
            held.push_back(frame);
        }
        while held.front().is_some_and(|f| f.0 < piece.read.from_ns) {
            held.pop_front();
        }
        let now: &[(i64, Vec<(u32, Own)>)] = held.make_contiguous();
        let mut adsb = adsb_times(i.clips, piece.read, &[i.area])?
            .pop()
            .unwrap_or_default();
        adsb.any_s.clone_from(&seconds);
        keep(&mut out, &adsb, piece.judged, &i.wanted);

        let (rows, extracted);
        let mut flags = RefFlags::default();
        let read: &[Track] = match &i.stars {
            StarsFrom::Capture(files) => {
                let (of, _, _) = stars_of(files, piece.read, i.centre)?;
                let [mut before, after] = late.get_mut(at).map(std::mem::take).unwrap_or_default();
                before.extend(of);
                before.extend(after);
                rows = before;
                for s in &rows {
                    if let Some(num) = s.track.track_num {
                        let key = (s.track.time_ms, s.track.src, num);
                        flags.coasting.extend(s.coasting.then_some(key));
                        flags.placeholder.extend(s.placeholder.then_some(key));
                    }
                }
                extracted = rows.iter().map(|s| s.track).collect::<Vec<_>>();
                &extracted
            }
            StarsFrom::Extract(tracks) => tracks,
            StarsFrom::None => &[],
        };
        let near = |t: &&Track| {
            let ns = t.time_ms.saturating_mul(1_000_000);
            (warm..w1).contains(&t.time_ms) && piece.read.contains(ns)
        };
        let read: Vec<Track> = read.iter().filter(near).copied().collect();
        if let Some(of) = &mut stars {
            of.add(&read, piece.judged, now, (&adsb, &begun), &flags);
            let mut ours = samples(now);
            ours.retain(|s| s.time_ms >= warm && within(piece.judged, s.time_ms));
            let mut found = Report {
                centre: i.centre,
                ..Report::default()
            };
            ours_in_reference(&ours, &read, &adsb, &cover, &mut found);
            absorb(&mut ours_found, found);
        }
        if let Some(of) = &mut sfdps {
            let read: Vec<Track> = all_positions.iter().filter(near).copied().collect();
            of.add(
                &read,
                piece.judged,
                now,
                (&adsb, &begun),
                &RefFlags::default(),
            );
        }
        if let Some(judges) = &mut judges {
            judges.add(now, piece.judged);
        }
        eprintln!(
            "piece {} of {}: peak {} MB so far",
            at + 1,
            cut.len(),
            peak_mb()
        );
    }
    if let Some(of) = stars {
        of.finish(&mut out.tracks);
        absorb(&mut out.tracks, ours_found);
    }
    if let Some(of) = sfdps {
        of.finish(&mut out.positions);
    }
    Ok(out)
}

/// Keeps of a piece's reports what is asked of the whole run.
fn keep(out: &mut Gathered, adsb: &AdsbTimes, judged: (i64, i64), wanted: &HashSet<u32>) {
    let part = |v: &[i64]| {
        let from = v.partition_point(|t| *t < judged.0);
        let to = v.partition_point(|t| *t < judged.1);
        v.get(from..to).unwrap_or_default().to_vec()
    };
    for (into, from) in [
        (&mut out.adsb.all, &adsb.all),
        (&mut out.adsb.ground, &adsb.ground),
    ] {
        for (addr, times) in from.iter().filter(|(a, _)| wanted.contains(a)) {
            let times = part(times);
            if !times.is_empty() {
                into.entry(*addr).or_default().extend(times);
            }
        }
    }
    for (addr, names) in &adsb.names {
        add_names(out.adsb.names.entry(*addr).or_default(), names);
    }
    let some = |v: &Vec<i64>| v.iter().any(|t| within(judged, *t));
    let [all, speed, ground, vfr] = &mut out.seen.addresses;
    all.extend(adsb.all.iter().filter(|(_, v)| some(v)).map(|x| *x.0));
    ground.extend(adsb.ground.iter().filter(|(_, v)| some(v)).map(|x| *x.0));
    vfr.extend(adsb.vfr.iter().filter(|(_, v)| some(v)).map(|x| *x.0));
    for (addr, gs) in &adsb.gs {
        let n = gs.iter().filter(|r| within(judged, r.0)).count();
        out.seen.speed_reports += n;
        speed.extend((n > 0).then_some(*addr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feeds::name_start_ns;

    // REQ: OA-MEAS-007
    #[test]
    fn a_piece_opens_only_the_stars_recordings_that_can_hold_its_frames() {
        // Neither file is there: reading one fails.
        let files = ["030000", "050000"]
            .map(|t| PathBuf::from(format!("made-up/scds-stdds-20300102T{t}Z-0001.oaf.gz")));
        let at =
            |s: i64| files.first().and_then(|f| name_start_ns(f)).unwrap_or(0) + s * 1_000_000_000;
        let read = |from, to| {
            let window = Window {
                from_ns: at(from),
                to_ns: at(to),
            };
            stars_of(&files, window, Centre::default()).map(|r| r.0.len())
        };
        assert_eq!(read(-600, 0), Ok(0));
        assert!(read(-600, 1).is_err_and(|e| e.contains("T030000")));
        // The second in which the next recording starts is still the first's.
        assert!(read(7200, 7300).is_err_and(|e| e.contains("T030000")));
        assert!(read(7201, 7300).is_err_and(|e| e.contains("T050000")));
    }

    // Derivation: the filed address is one aircraft's and ERAM's ADS-B target another's; the second
    // is what the position is of. With no target's address, the filed one.
    // REQ: OA-MEAS-007
    #[test]
    fn a_position_is_of_erams_adsb_target_before_the_address_filed() {
        let row = |gufi, adsb_address| Eram {
            recv_ms: 0,
            ts_ms: 0,
            gufi,
            centre: crate::centre::ZJX.feed_code(),
            callsign: *b"TST1\0\0\0\0",
            address: Some(0xabc001),
            adsb_address,
            status: 0,
            assigned_form: 0,
            assigned_ft: 0,
            assigned_hi_ft: 0,
            controlling: None,
            handoff_event: 0,
            receiving: None,
            transferring: None,
            accepting: None,
            position: Some((1_000, 300_000_000, -820_000_000, None)),
            velocity_dkt: None,
        };
        let rows = [row(1, Some(0xabc002)), row(2, None)];
        let tracks = positions(&rows, crate::centre::ZJX, (0, 2_000));
        let addresses: Vec<_> = tracks.iter().map(|t| t.addr).collect();
        assert_eq!(addresses, [Some(0xabc002), Some(0xabc001)]);
    }
}
