#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::input_log::LogInput;
use crate::input_log_file::evidence_path;
use crate::input_log_set::numbered;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_recovery::second_stamp;
use crate::spare_rebuild::tests::{bytes_of, end_of, runtime, training_log, written};
use std::cell::Cell;
use std::io::Write;
use std::sync::atomic::AtomicI64;
use std::time::Instant;

/// Follows `log` on a thread of its own, with the standby's files in `dir/standby`.
fn started(dir: &Path, log: &Path) -> std::thread::JoinHandle<Result<Followed, String>> {
    let (log, own) = (log.to_owned(), dir.join("standby"));
    std::thread::spawn(move || follow(runtime(LoadVariant::Conus), &log, &own))
}

fn length(path: &Path) -> u64 {
    oa_sealed::open_regular(path).map_or(0, |(_, bytes)| bytes)
}

/// A live session of 30 aircraft whose log is `dir/live.oalog`.
struct Live {
    load: ScaleLoad,
    runtime: RegionalRuntime,
    log: FileLog,
    path: PathBuf,
}

impl Live {
    fn new(dir: &Path) -> Self {
        let mut runtime = runtime(LoadVariant::Conus);
        let path = dir.join("live.oalog");
        let mut log = FileLog::create(&path, regional_adaptation_sha256(&runtime)).unwrap();
        crate::input_log_audit::start(&mut log, &mut runtime).unwrap();
        let load = ScaleLoad::new(LoadSpec {
            seed: 7,
            aircraft: 30,
            variant: LoadVariant::Conus,
        });
        Self {
            load,
            runtime,
            log,
            path,
        }
    }

    fn step(&mut self, second: u32) {
        self.shown(second);
    }

    fn shown(&mut self, second: u32) -> Shown {
        self.given(second, fed(&self.load, second))
    }

    fn given(&mut self, second: u32, batch: ReceiptBatch) -> Shown {
        let input = LogInput::Step {
            batch,
            stamp: second_stamp(second),
        };
        let applied = self.log.apply(&mut self.runtime, &input);
        Shown::of(&self.runtime, &applied)
    }
}

/// What the feed gives at `second`: at the third also a route the session refuses, which waits in the
/// list of quarantined items from then on.
fn fed(load: &ScaleLoad, second: u32) -> ReceiptBatch {
    let mut batch = load.batch(second).unwrap();
    if second == 3 {
        let (at, sequence) = (batch.receipt_ns, (u64::from(second) + 1) << 20);
        let route = format!(
            "v1\t{at}\t{at}\t{sequence}\tROUTE\t{:032x}\tABCDEF\tZAU1\tFILED_ROUTE\tPLAN00000001\tFIXB\tNOT A:ROUTE",
            1
        );
        let route = crate::input::parse_event_line_into(&route, &mut batch.route_text);
        batch.events.push(route.unwrap());
    }
    batch
}

/// What a display is given of one cutoff: the number of the frame, its time, its tracks, its alerts and
/// its lists, and the statuses.
#[derive(Debug)]
struct Shown {
    number: u64,
    picture: (i64, String),
    statuses: String,
    sounds: Vec<oa_display_interface::AuralEvent>,
}

impl Shown {
    fn of(runtime: &RegionalRuntime, applied: &Applied) -> Self {
        let s = &applied.frame.as_ref().unwrap().surveillance;
        let frame = runtime.presentation_frame().unwrap();
        let statuses = frame.statuses.iter().map(|s| s.text.as_str());
        Self {
            number: frame.header.sequence,
            picture: (
                s.time_ns,
                format!(
                    "{:?}{:?}{:?}{:?}",
                    s.tracks, s.flags, s.ca_open, frame.lists
                ),
            ),
            statuses: statuses.collect::<Vec<_>>().join("|"),
            sounds: frame.aural.clone(),
        }
    }
}

type Ended = (Result<Followed, String>, Vec<Shown>);

/// A standby of `log` with a feed of its own, on a thread; its files are in `dir/standby`. The session it
/// goes on with is closed when it has shown five frames.
fn standing_by(
    dir: &Path,
    log: &Path,
    ordered: bool,
) -> (
    std::sync::mpsc::Sender<ReceiptBatch>,
    std::thread::JoinHandle<Ended>,
) {
    standing_by_within(dir, log, ordered, None)
}

/// As [`standing_by`], where each look at the time since it took over finds `look` more of it gone.
fn standing_by_at(
    dir: &Path,
    log: &Path,
    ordered: bool,
    look: std::time::Duration,
) -> (
    std::sync::mpsc::Sender<ReceiptBatch>,
    std::thread::JoinHandle<Ended>,
) {
    spawned(dir, log, ordered, None, look, false)
}

/// As [`standing_by`], with at most `limits` records and bytes in each file of its log. Every cutoff it
/// steps is shown, as when a second has passed.
fn standing_by_within(
    dir: &Path,
    log: &Path,
    ordered: bool,
    limits: Option<(u64, u64)>,
) -> (
    std::sync::mpsc::Sender<ReceiptBatch>,
    std::thread::JoinHandle<Ended>,
) {
    spawned(dir, log, ordered, limits, LONGEST_SILENT, false)
}

fn spawned(
    dir: &Path,
    log: &Path,
    ordered: bool,
    limits: Option<(u64, u64)>,
    look: std::time::Duration,
    from_state: bool,
) -> (
    std::sync::mpsc::Sender<ReceiptBatch>,
    std::thread::JoinHandle<Ended>,
) {
    let (log, own_dir) = (log.to_owned(), dir.join("standby"));
    let (heard, feed) = std::sync::mpsc::channel();
    let standby = std::thread::spawn(move || {
        crate::input_log_file::set_thread_limits(limits);
        test_clock::each_look_takes(look);
        let mut frames = Vec::new();
        let closed = AtomicBool::new(false);
        let own = Own {
            feed,
            at: &mut |_| (),
            ordered: &AtomicBool::new(ordered),
            closed: &closed,
            shown: &mut |runtime, applied| {
                frames.push(Shown::of(runtime, applied));
                closed.store(frames.len() == 5, Ordering::Release);
            },
            taken: &mut || (),
            old_chain: None,
            cover: &|| Some(Cover::FULL),
            seat: None,
        };
        let ended = if from_state {
            let fresh = || Ok(runtime(LoadVariant::Conus));
            let first = runtime(LoadVariant::Conus);
            stand_by_from_state(first, &fresh, &log, &own_dir, Some(own), None)
        } else {
            stand_by(runtime(LoadVariant::Conus), &log, &own_dir, Some(own))
        };
        (ended, frames)
    });
    (heard, standby)
}

// Derivation: a standby is in step with the newest cutoff of its feed at most 2 past the last from the live
// log and at most 2 before it, so not with a feed that is dead. It is judged when the live log gives a new
// one: a feed that goes on while the log gives none changes nothing, since a live engine that is gone leaves
// it so. One whose own log stopped is never in step.
// REQ: OA-REG-144
#[test]
fn a_standby_with_a_seat_is_in_step_by_what_it_had_when_the_live_log_last_gave_a_cutoff() {
    struct Told(Cell<bool>);
    impl Seat for Told {
        fn follows(&self, in_step: bool) {
            self.0.set(in_step);
        }
        fn ordered(&self) {}
        fn mine(&self) -> Result<bool, String> {
            Ok(false)
        }
    }
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 30,
        variant: LoadVariant::Conus,
    });
    let (told, ordered) = (Told(Cell::new(false)), AtomicBool::new(false));
    let seated = Seated {
        seat: &told,
        ordered: &ordered,
        own_stopped: Cell::new(false),
    };
    let (_heard, feed) = std::sync::mpsc::channel();
    let mut held = Held {
        feed,
        at: &mut |_| (),
        told: None,
        cutoffs: (1..=3).map(|second| fed(&load, second)).collect(),
        dropped: None,
    };
    let at = |second| Some(fed(&load, second).receipt_ns);
    let mut judged = Judged::default();
    seated.tell(&mut judged, None, Some(&held));
    assert!(!told.0.get(), "no cutoff from the log yet");
    seated.tell(&mut judged, at(1), Some(&held));
    assert!(told.0.get(), "2 behind");
    held.cutoffs.push_back(fed(&load, 4));
    seated.tell(&mut judged, at(1), Some(&held));
    assert!(told.0.get(), "the log gave no new one");
    seated.tell(&mut judged, Some(0), Some(&held));
    assert!(!told.0.get(), "4 behind");
    seated.tell(&mut judged, at(2), Some(&held));
    assert!(told.0.get());
    // The feed is dead at its cutoff 4: in step 2 cutoffs before the last from the log, and not 3.
    for second in 4..=6 {
        seated.tell(&mut judged, at(second), Some(&held));
        assert!(told.0.get(), "the log at {second}");
    }
    seated.tell(&mut judged, at(7), Some(&held));
    assert!(!told.0.get(), "3 before");
    held.cutoffs.push_back(fed(&load, 7));
    seated.tell(&mut judged, at(8), Some(&held));
    assert!(told.0.get());
    seated.own_stopped.set(true);
    seated.tell(&mut judged, at(8), Some(&held));
    assert!(!told.0.get(), "its own log stopped");
}

// Derivation: a log of 5 cutoffs is given to the standby a byte at a time. With all of a record there
// but its last byte the standby's own log ends at the record before, and with that byte it holds the
// record. Once the live log is closed the two logs are the same bytes, and so are the two evidence
// files, which hold the digests of every frame.
// REQ: OA-REG-137
#[test]
fn a_standby_applies_each_record_when_it_is_whole_and_its_log_is_the_live_one_byte_for_byte() {
    let (dir, log) = written("standby-bytes");
    let (bytes, live) = (bytes_of(&log).unwrap(), dir.join("live.oalog"));
    let own = dir.join("standby").join(LOG_FILE);
    let _engine = crate::log_lock::hold(&live).unwrap();
    let mut out = std::fs::File::create(&live).unwrap();
    let standby = started(&dir, &live);
    let mut from = 0;
    for record in 1..=5 {
        let to = end_of(&log, record);
        for byte in &bytes[from..to - 1] {
            out.write_all(&[*byte]).unwrap();
        }
        std::thread::sleep(TAIL_POLL * 10);
        // Before the first record is whole the standby has not judged the log and has none itself.
        let held = if record == 1 { 0 } else { from as u64 };
        assert_eq!(length(&own), held, "record {record} less a byte");
        out.write_all(&bytes[to - 1..to]).unwrap();
        let begun = Instant::now();
        while length(&own) != to as u64 {
            assert!(begun.elapsed().as_secs() < 60, "record {record}");
            std::thread::sleep(TAIL_POLL);
        }
        from = to;
    }
    // What the closed log left beside it, which a log synced beside its step leaves as well: 5 records
    // and 5 cutoffs on disk, of 5, and never behind.
    let closed = String::from_utf8(bytes_of(durable_path(&log)).unwrap()).unwrap();
    assert_eq!(closed, "durable\t5\t5\t5\t0\t0\t0\t0\n");
    std::fs::write(durable_path(&live), closed).unwrap();
    let followed = standby.join().unwrap().unwrap();
    assert_eq!((followed.records, followed.cutoffs), (5, 5));
    assert!(followed.in_step());
    assert_eq!(bytes_of(&own).unwrap(), bytes);
    let evidence = bytes_of(evidence_path(&log)).unwrap();
    assert_eq!(bytes_of(evidence_path(&own)).unwrap(), evidence);
    let state = oa_sha256::to_hex(&followed.last_state.unwrap());
    let last = String::from_utf8(evidence).unwrap();
    assert!(last.lines().last().unwrap().contains(&state));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the live session writes behind its step, as a console does. The standby starts after its
// third cutoff, takes those from the file and the later ones as they come. The rows before the first
// cutoff and between cutoffs are in its log too.
// REQ: OA-REG-137
#[test]
fn a_standby_that_joins_late_ends_with_the_log_of_the_live_session() {
    let (dir, _) = written("standby-late");
    let mut live = Live::new(&dir);
    (1..=3).for_each(|second| live.step(second));
    let standby = started(&dir, &live.path);
    let notice = LogInput::HostNotice {
        class: crate::host_faults::CLASS_LATE,
        value: 200,
    };
    live.log.apply(&mut live.runtime, &notice);
    (4..=8).for_each(|second| live.step(second));
    assert_eq!(live.log.finish().stop, None);
    let followed = standby.join().unwrap().unwrap();
    assert_eq!(followed.cutoffs, 8);
    assert!(followed.in_step());
    let own = dir.join("standby").join(LOG_FILE);
    assert_eq!(bytes_of(&own).unwrap(), bytes_of(&live.path).unwrap());
    assert_eq!(
        bytes_of(evidence_path(&own)).unwrap(),
        bytes_of(evidence_path(&live.path)).unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a file of the live log takes 16 records and the log goes on at half, so with its two rules
// and 20 cutoffs it is in three files, which begin at the first, seventh and fifteenth cutoff. The standby, there from the start or from the tenth
// cutoff, goes on with it to the end: each of its files is the live one's, byte for byte, and so is the
// evidence of each. The second time the first new file could not be made: the live log stays in its
// file for a while, which the strip says, and the standby reads on there and holds the same records.
// REQ: OA-REG-076, OA-REG-137
#[test]
fn a_standby_goes_on_with_the_live_log_from_file_to_file() {
    for (joins, refused) in [(1, false), (10, false), (1, true)] {
        let (dir, _) = written(&format!("standby-files-{joins}-{refused}"));
        crate::input_log_file::set_thread_limits(Some((16, 1 << 32)));
        let mut live = Live::new(&dir);
        crate::input_log_file::set_thread_limits(None);
        // "Log behind" is a record of the disk's speed, and would fill the files sooner.
        live.log.set_pacing(crate::durable_sync::Pacing::Unpaced);
        live.log.set_behind_after_for_test(u64::MAX);
        live.log.go_on_in_new_files();
        let first = numbered(&live.path, 1);
        let unnamed = format!("{}.new-{}", first.display(), std::process::id());
        if refused {
            // The try is made and has failed before the next cutoff.
            live.log.sync_beside_step();
            std::fs::create_dir(&unnamed).unwrap();
        }
        let mut standby = None;
        for second in 1..=20 {
            if second == joins {
                standby = Some(started(&dir, &live.path));
            }
            live.step(second);
            if refused && second == 7 {
                assert!(!first.exists());
                std::fs::remove_dir(&unnamed).unwrap();
            }
        }
        let summary = live.log.finish();
        assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
        let followed = standby.unwrap().join().unwrap().unwrap();
        assert!(followed.in_step(), "{}", followed.text());
        assert_eq!((followed.records, followed.cutoffs), (summary.records, 20));
        let own = dir.join("standby").join(LOG_FILE);
        let count = |log: &Path| (0..).take_while(|n| numbered(log, *n).exists()).count();
        assert_eq!(count(&live.path), 3);
        if refused {
            // The standby could make the file the live engine could not.
            assert_eq!(count(&own), count(&live.path) + 1);
        } else {
            assert_eq!(count(&own), count(&live.path));
            for number in (0..).take(count(&own)) {
                let (own, live) = (numbered(&own, number), numbered(&live.path, number));
                assert_eq!(bytes_of(&own).unwrap(), bytes_of(&live).unwrap());
                let live = bytes_of(evidence_path(&live)).unwrap();
                assert_eq!(bytes_of(evidence_path(&own)).unwrap(), live);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: the live log may hold 4 records, the two at its start and two cutoffs, and its session
// makes five. The standby ends at the fourth record and says it is out of step while the session goes
// on. A stopped log that ends in part of a record, as on a full disk, is held to the record before.
// REQ: OA-REG-137, OA-REG-078
#[test]
fn a_standby_of_a_log_that_stopped_says_it_is_out_of_step() {
    let (dir, whole) = written("standby-log-stopped");
    crate::input_log_file::set_thread_limits(Some((4, 1 << 32)));
    let mut live = Live::new(&dir);
    crate::input_log_file::set_thread_limits(None);
    // The stop is stated as soon as a step finds the log full, and a standby that sees it reads no
    // further than the disk has: the records are there before their step returns.
    live.log.sync_beside_step();
    (1..=5).for_each(|second| live.step(second));
    let followed = started(&dir, &live.path).join().unwrap().unwrap();
    assert_eq!((followed.records, followed.cutoffs), (4, 2));
    assert_eq!(followed.stopped.as_ref().unwrap().records, Some(4));
    assert!(!followed.in_step());
    assert!(followed.text().contains("OUT OF STEP"));

    let torn = dir.join("torn.oalog");
    let bytes = bytes_of(&whole).unwrap();
    std::fs::write(&torn, &bytes[..end_of(&whole, 3) + 10]).unwrap();
    let stop = bytes_of(stop_path(&live.path)).unwrap();
    std::fs::write(stop_path(&torn), stop).unwrap();
    drop(crate::log_lock::hold(&torn).unwrap());
    let own = dir.join("standby-torn");
    let followed = follow(runtime(LoadVariant::Conus), &torn, &own).unwrap();
    assert_eq!(followed.records, 3);
    assert!(!followed.in_step());
    live.log.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the engine makes 4 cutoffs, 6 records with the two at its start, and dies: it closes
// nothing, and the last write of its log is part of a record. Both standbys wait while its lock is held.
// Once it is free one of them goes on from the sixth record, with a feed that has ended, and is named beside
// the log. The other is refused, and so is one that comes later. No other engine can begin the log, before the death or after.
// REQ: OA-REG-137, OA-REG-138
#[test]
fn one_standby_succeeds_an_engine_that_is_gone_and_a_second_is_refused() {
    let (dir, _) = written("standby-gone");
    let other = dir.join("other");
    std::fs::create_dir(&other).unwrap();
    let mut live = Live::new(&dir);
    live.log.sync_beside_step();
    let adaptation = regional_adaptation_sha256(&live.runtime);
    let begun_again = |path: &Path| FileLog::create(path, adaptation).map(drop).unwrap_err();
    let refused = begun_again(&live.path);
    assert!(
        refused.ends_with("another engine has this log"),
        "{refused}"
    );
    let standbys = [&dir, &other].map(|at| standing_by(at, &live.path, false).1);
    (1..=4).for_each(|second| live.step(second));
    let whole = bytes_of(&live.path).unwrap();
    let sixth = end_of(&live.path, 5);
    // seal-allow: test appends to the log it wrote in its temp dir
    let mut torn = std::fs::OpenOptions::new()
        .append(true)
        .open(&live.path)
        .unwrap();
    torn.write_all(&whole[sixth..sixth + 100]).unwrap();
    let begun = Instant::now();
    for at in [&dir, &other] {
        while length(&at.join("standby").join(LOG_FILE)) != whole.len() as u64 {
            assert!(begun.elapsed().as_secs() < 60);
            std::thread::sleep(TAIL_POLL);
        }
    }
    std::thread::sleep(TAIL_POLL * 10);
    assert!(standbys.iter().all(|standby| !standby.is_finished()));

    drop(live.log);
    let ends = standbys.map(|standby| standby.join().unwrap().0);
    let first = usize::from(ends[0].is_err());
    let followed = ends[first].as_ref().unwrap();
    assert_eq!((followed.records, followed.cutoffs), (6, 4));
    assert!(followed.engine_gone && followed.in_step());
    let own = [&dir, &other][first].join("standby").join(LOG_FILE);
    assert_eq!(followed.took_over, Some(0));
    assert!(bytes_of(&own).unwrap().starts_with(&whole));
    let named = String::from_utf8(bytes_of(successor_path(&live.path)).unwrap()).unwrap();
    assert_eq!(named, format!("successor\t{}\n", own.display()));

    let late = follow(
        runtime(LoadVariant::Conus),
        &live.path,
        &dir.join("standby-later"),
    );
    for refused in [ends[1 - first].as_ref().unwrap_err(), &late.unwrap_err()] {
        assert!(refused.starts_with("another standby went on"), "{refused}");
    }
    let refused = begun_again(&live.path);
    assert!(refused.contains("successor file"), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the live log is in its second file from the seventh cutoff, and its engine dies after the
// tenth. The lock and the successor are beside the first file: the standby finds the lock free at the
// end of the second, holds all ten cutoffs in the same two files, and is named beside the first.
// REQ: OA-REG-137, OA-REG-138
#[test]
fn a_standby_succeeds_an_engine_that_is_gone_in_the_second_file_of_its_log() {
    let (dir, _) = written("standby-gone-files");
    crate::input_log_file::set_thread_limits(Some((16, 1 << 32)));
    let mut live = Live::new(&dir);
    crate::input_log_file::set_thread_limits(None);
    live.log.sync_beside_step();
    live.log.go_on_in_new_files();
    let (heard, standby) = standing_by(&dir, &live.path, false);
    (1..=10).for_each(|second| live.step(second));
    drop(live.log);
    drop(heard);
    let followed = standby.join().unwrap().0.unwrap();
    assert_eq!((followed.cutoffs, followed.took_over), (10, Some(0)));
    assert!(followed.engine_gone && followed.in_step());
    let own = dir.join("standby").join(LOG_FILE);
    for number in [0, 1] {
        let own = bytes_of(numbered(&own, number)).unwrap();
        // Behind them its own log has the step of the frame number.
        assert!(own.starts_with(&bytes_of(numbered(&live.path, number)).unwrap()));
    }
    assert!(!numbered(&live.path, 2).exists());
    assert!(successor_path(&live.path).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the live engine makes 5 cutoffs and dies. The feed gave the standby those five, and 6 and 7
// that no engine stepped; 8 to 11 come after, and the session is closed after the frame of 10. The standby
// shows 6 to 10 and no other, each with the tracks
// and alerts of a session nobody interrupted. Its first frame has a number past any the old engine can
// have shown and says that the picture was absent. The old engine had said that its log was behind, its
// picture late and its host on battery: none of this is said of the new one. The standby's log is the live
// one, byte for byte, then one step of the frame number, and holds the ten cutoffs.
// The route refused at the third cutoff is listed with the time of that cutoff by both.
// REQ: OA-REG-139
#[test]
fn a_standby_goes_on_from_an_engine_that_died_with_the_pictures_of_an_uninterrupted_session() {
    let (dir, _) = written("standby-takeover");
    let whole = dir.join("whole");
    std::fs::create_dir(&whole).unwrap();
    let mut uninterrupted = Live::new(&whole);
    let mut live = Live::new(&dir);
    // With no writer behind the step the line that the log is behind stands until it is cleared.
    live.log.sync_beside_step();
    let (heard, standby) = standing_by(&dir, &live.path, false);
    let mut last_number = 0;
    for second in 1..=5 {
        heard.send(fed(&live.load, second)).unwrap();
        last_number = live.shown(second).number;
        uninterrupted.step(second);
        if second == 4 {
            for said in [
                LogInput::LogBehind { lag: 3 },
                LogInput::HostNotice {
                    class: crate::host_faults::CLASS_LATE,
                    value: 200,
                },
                LogInput::Power {
                    on_mains: false,
                    runtime_left_s: 600,
                },
            ] {
                live.log.apply(&mut live.runtime, &said);
            }
        }
    }
    let set_aside = &uninterrupted.runtime.presentation_frame().unwrap().lists;
    let set_aside = set_aside
        .iter()
        .find(|row| row.list == oa_display_interface::LIST_QUARANTINED);
    assert_eq!(set_aside.unwrap().time_ns, 3_000_000_000);
    let of_the_host = |said: &str| {
        let lines = ["INPUT LOG BEHIND", "PICTURE LATE", "ON BATTERY"];
        lines.map(|line| said.contains(line))
    };
    let last = live.runtime.presentation_frame().unwrap();
    let last = last.statuses.iter().map(|s| s.text.as_str());
    assert_eq!(of_the_host(&last.collect::<Vec<_>>().join("|")), [true; 3]);
    for second in 6..=7 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    drop(live.log);
    for second in 8..=11 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    drop(heard);
    let (ended, frames) = standby.join().unwrap();
    let ended = ended.unwrap();
    assert_eq!((ended.cutoffs, ended.took_over), (5, Some(5)), "{ended:?}");
    assert!(ended.engine_gone && ended.in_step() && !ended.feed_lost);
    let due: Vec<_> = (6..=10).map(|s| uninterrupted.shown(s).picture).collect();
    let pictures: Vec<_> = frames.iter().map(|shown| shown.picture.clone()).collect();
    assert_eq!(pictures, due);
    assert!(frames[0].number > last_number + (1 << 20), "{last_number}");
    assert!(frames[0]
        .statuses
        .contains("ENGINE RESTARTED - PICTURE ABSENT"));

    // A later frame may say that the log of this engine is behind: it steps five cutoffs at once.
    assert_eq!(of_the_host(&frames[0].statuses), [false; 3]);

    let own = dir.join("standby").join(LOG_FILE);
    let (was, is) = (bytes_of(&live.path).unwrap(), bytes_of(&own).unwrap());
    assert!(is.starts_with(&was));
    let adaptation = regional_adaptation_sha256(&live.runtime);
    let mut reader = StreamReader::new(&is[..], &adaptation).unwrap();
    let mut steps_at = Vec::new();
    while let Some((_, input)) = reader.next_record().unwrap() {
        let class = crate::host_faults::CLASS_FRAME_NUMBER;
        if matches!(input, LogInput::HostNotice { class: of, .. } if of == class) {
            steps_at.push(reader.consumed_bytes());
        }
    }
    assert!(
        steps_at.len() == 1 && steps_at[0] > was.len() as u64,
        "{steps_at:?}"
    );
    let again = follow(runtime(LoadVariant::Conus), &own, &dir.join("again")).unwrap();
    assert!(again.in_step());
    assert_eq!(again.cutoffs, 10);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a file takes 16 records and a log goes on at half. The live log, with two rules, is in its
// third file from the fifteenth cutoff, and its engine dies after the seventeenth. The standby takes over
// with 18 to 22. Its own third file has the live one's three cutoffs, the step of the frame number and the
// notice of the absence, so it is half full by the twentieth at the latest and the log goes on in a fourth,
// which the live log never had. The session is then closed and handed to a second standby in the same way,
// which reads the four files and makes 23 and 24. Each picture is the one of a session nobody interrupted,
// and the last log holds all 24 cutoffs.
// REQ: OA-REG-076, OA-REG-138, OA-REG-139
#[test]
fn a_takeover_in_the_third_file_of_the_log_goes_on_in_a_fourth_and_so_does_the_next() {
    let (dir, _) = written("standby-takeover-files");
    let (whole, second_dir) = (dir.join("whole"), dir.join("second"));
    std::fs::create_dir(&whole).unwrap();
    std::fs::create_dir(&second_dir).unwrap();
    let mut uninterrupted = Live::new(&whole);
    let limits = Some((16, 1 << 32));
    crate::input_log_file::set_thread_limits(limits);
    let mut live = Live::new(&dir);
    crate::input_log_file::set_thread_limits(None);
    live.log.sync_beside_step();
    live.log.go_on_in_new_files();
    let (heard, standby) = standing_by_within(&dir, &live.path, false, limits);
    for second in 1..=17 {
        heard.send(fed(&live.load, second)).unwrap();
        live.step(second);
        uninterrupted.step(second);
    }
    drop(live.log);
    for second in 18..=22 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    drop(heard);
    let mut due = |seconds: std::ops::RangeInclusive<u32>| -> Vec<_> {
        seconds.map(|s| uninterrupted.shown(s).picture).collect()
    };
    let pictures =
        |frames: &[Shown]| -> Vec<_> { frames.iter().map(|shown| shown.picture.clone()).collect() };
    let (ended, frames) = standby.join().unwrap();
    let ended = ended.unwrap();
    assert_eq!((ended.cutoffs, ended.took_over), (17, Some(5)), "{ended:?}");
    assert!(ended.engine_gone && ended.in_step() && !ended.feed_lost);
    assert_eq!(pictures(&frames), due(18..=22));
    let own = dir.join("standby").join(LOG_FILE);
    for number in [0, 1, 2] {
        let live = bytes_of(numbered(&live.path, number)).unwrap();
        assert!(bytes_of(numbered(&own, number)).unwrap().starts_with(&live));
    }
    assert!(!numbered(&live.path, 3).exists() && numbered(&own, 3).exists());
    assert!(successor_path(&live.path).exists());

    let (heard, standby) = standing_by_within(&second_dir, &own, true, limits);
    for second in 23..=24 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    drop(heard);
    let (ended, frames) = standby.join().unwrap();
    let ended = ended.unwrap();
    assert_eq!((ended.cutoffs, ended.took_over), (22, Some(2)), "{ended:?}");
    assert_eq!(pictures(&frames), due(23..=24));
    assert!(successor_path(&own).exists());
    let last = second_dir.join("standby").join(LOG_FILE);
    let again = follow(runtime(LoadVariant::Conus), &last, &dir.join("again")).unwrap();
    assert!(again.in_step());
    assert_eq!(again.cutoffs, 24);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a session that its program closes is over, and a standby with the next cutoff in hand does
// not make it. When the switch was ordered it does. When the live log had stopped, the order is refused
// with the reason: the session went on after the log, and the standby has none of that.
// REQ: OA-REG-139, OA-REG-078
#[test]
fn a_closed_session_goes_on_only_when_the_switch_was_ordered_and_a_stopped_one_never() {
    for (name, ordered, stopped) in [
        ("closed", false, false),
        ("ordered", true, false),
        ("stopped", true, true),
    ] {
        let (dir, _) = written(&format!("standby-{name}"));
        crate::input_log_file::set_thread_limits(stopped.then_some((4, 1 << 32)));
        let mut live = Live::new(&dir);
        crate::input_log_file::set_thread_limits(None);
        let (heard, standby) = standing_by(&dir, &live.path, ordered);
        for second in 1..=4 {
            // The standby of the log that stopped may have ended by now.
            let _ = heard.send(fed(&live.load, second));
            if second < 4 {
                live.step(second);
            }
        }
        live.log.finish();
        drop(heard);
        let (ended, frames) = standby.join().unwrap();
        let ended = ended.unwrap();
        let goes_on = ordered && !stopped;
        assert_eq!(ended.took_over, goes_on.then_some(1), "{name} {ended:?}");
        assert_eq!(frames.len(), usize::from(goes_on), "{name}");
        assert_eq!(successor_path(&live.path).exists(), goes_on, "{name}");
        let text = ended.text();
        let refused = text.contains("OUT OF STEP: the live log stopped")
            && text.contains("SWITCH REFUSED: the standby is not in step");
        assert_eq!(refused, stopped, "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: the live log ends at cutoff 2 and is closed for a switch. The feed had given 23 cutoffs by
// then, of which a standby holds the newest 20, so it goes on at 4 without cutoff 3: its first frame says so.
// REQ: OA-REG-142
#[test]
fn a_standby_that_goes_on_without_a_cutoff_of_its_feed_says_so_in_its_first_frame() {
    let (dir, _) = written("standby-lacking");
    let mut live = Live::new(&dir);
    let (heard, standby) = standing_by(&dir, &live.path, true);
    for second in 1..=2 {
        live.step(second);
    }
    for second in 1..=23 {
        heard.send(fed(&live.load, second)).unwrap();
    }
    // The standby takes what its feed gave at each look at the log, some milliseconds apart.
    std::thread::sleep(std::time::Duration::from_millis(500));
    live.log.finish();
    drop(heard);
    let (ended, frames) = standby.join().unwrap();
    let ended = ended.unwrap();
    assert!(ended.feed_lost && ended.took_over == Some(5), "{ended:?}");
    assert_eq!(frames[0].picture.0, fed(&live.load, 4).receipt_ns);
    let said = "UPDATES MISSED AT THE ENGINE CHANGE - REPORT TO TECHNICIAN";
    assert!(frames[0].statuses.contains(said), "{}", frames[0].statuses);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A standby of a live log of 2 cutoffs whose feed has given 1 to `heard` when its engine dies, with each
/// look at the time since it took over `look` further on. Returns the cutoffs whose frames it showed,
/// each with the picture of a session nobody interrupted, and those of its log.
fn taken_over(name: &str, heard: u32, look: std::time::Duration) -> (Vec<u32>, u64) {
    let (shown, due, logged) = taken_over_fed(name, heard, look, fed);
    let shown = shown.iter().map(|shown| {
        let at = due.iter().position(|due| due.picture == shown.picture);
        u32::try_from(at.unwrap()).unwrap() + 1
    });
    (shown.collect(), logged)
}

/// As [`taken_over`], with `give` the feed. Returns the frames it showed, those of the session nobody
/// interrupted, one for each cutoff, and the cutoffs of its log.
fn taken_over_fed(
    name: &str,
    heard: u32,
    look: std::time::Duration,
    give: fn(&ScaleLoad, u32) -> ReceiptBatch,
) -> (Vec<Shown>, Vec<Shown>, u64) {
    let (dir, _) = written(name);
    let whole = dir.join("whole");
    std::fs::create_dir(&whole).unwrap();
    let mut uninterrupted = Live::new(&whole);
    let due: Vec<_> = (1..=heard)
        .map(|second| uninterrupted.given(second, give(&uninterrupted.load, second)))
        .collect();
    let mut live = Live::new(&dir);
    let (feed, standby) = standing_by_at(&dir, &live.path, false, look);
    for second in 1..=heard {
        feed.send(give(&live.load, second)).unwrap();
    }
    (1..=2).for_each(|second| {
        live.given(second, give(&live.load, second));
    });
    drop(live.log);
    drop(feed);
    let (ended, frames) = standby.join().unwrap();
    let ended = ended.unwrap();
    assert_eq!(ended.took_over, Some(u64::from(heard) - 2), "{ended:?}");
    let own = dir.join("standby").join(LOG_FILE);
    let again = follow(runtime(LoadVariant::Conus), &own, &dir.join("again")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (frames, due, again.cutoffs)
}

/// As [`fed`], where one aircraft states a general emergency from the fourth second on.
fn fed_an_emergency(load: &ScaleLoad, second: u32) -> ReceiptBatch {
    let mut batch = fed(load, second);
    if second == 4 {
        let (at, sequence) = (batch.receipt_ns, (u64::from(second) + 1) << 20);
        // One that reports every second, so its track is confirmed by then.
        let heard = |second| {
            let events = load.batch(second).unwrap().events.into_iter();
            events
                .map(|event| event.identity.aircraft_address)
                .collect::<std::collections::BTreeSet<_>>()
        };
        let (one, two, three) = (heard(1), heard(2), heard(3));
        let often = one.iter().find(|a| two.contains(a) && three.contains(a));
        let line = format!(
            "v1\t{at}\t{at}\t{sequence}\tSURVEILLANCE\t{:032x}\t{:06X}\tZAU1\tEMERGENCY\t1",
            0,
            often.unwrap()
        );
        let row = crate::input::parse_event_line_into(&line, &mut batch.route_text);
        batch.events.push(row.unwrap());
    }
    batch
}

// Derivation: the live log ends at cutoff 2 and the feed has given 6. An emergency stated at cutoff 4,
// which is kept back, starts its sound there; at 6 it is still stated. The one frame shown, that of 6,
// has the sound going on, with the time of cutoff 4: a display that was not given the start has it.
// REQ: OA-REG-139
#[test]
fn a_sound_that_began_in_a_cutoff_kept_back_is_in_the_first_frame_shown_with_its_first_time() {
    use oa_display_interface::{AURAL_CONTINUING, AURAL_START};
    let name = "standby-sound";
    let (shown, due, logged) = taken_over_fed(name, 6, std::time::Duration::ZERO, fed_an_emergency);
    let phases = |frame: &Shown| frame.sounds.iter().map(|e| e.phase).collect::<Vec<_>>();
    assert_eq!(phases(&due[2]), Vec::<u8>::new());
    assert_eq!(phases(&due[3]), [AURAL_START]);
    assert_eq!((shown.len(), logged), (1, 6));
    assert_eq!(shown[0].picture, due[5].picture);
    assert_eq!(phases(&shown[0]), [AURAL_CONTINUING]);
    assert_eq!(shown[0].sounds[0].start_ns, due[3].sounds[0].start_ns);
}

// Derivation: the live log ends at cutoff 2 and the feed has given 6, so the standby steps and logs 3 to
// 6. The engine that died can have shown any of them, so the first frame to go out is that of 6, the
// newest held: without the rule it is that of 3, older than what a display may have had. No time passes.
// REQ: OA-REG-139
#[test]
fn a_standby_behind_its_feed_logs_every_cutoff_and_shows_the_newest_first() {
    let (shown, logged) = taken_over("standby-newest", 6, std::time::Duration::ZERO);
    assert_eq!((shown, logged), (vec![6], 6));
}

// Derivation: as above with 0.4 s for each cutoff judged. At 3 and 4 less than a second has passed, at 5
// it is 1.2 s: that frame goes out though 6 is held, and so does every one after it.
// REQ: OA-REG-139
#[test]
fn a_standby_slow_to_catch_up_shows_a_frame_once_a_second_has_passed() {
    let look = std::time::Duration::from_millis(400);
    let (shown, logged) = taken_over("standby-slow", 6, look);
    assert_eq!((shown, logged), (vec![5, 6], 6));
}

// Derivation: the live log has all the feed had given but the next cutoff, 3, which is the first shown.
// REQ: OA-REG-139
#[test]
fn a_standby_in_step_shows_the_next_cutoff_first() {
    let (shown, logged) = taken_over("standby-in-step", 3, std::time::Duration::ZERO);
    assert_eq!((shown, logged), (vec![3], 3));
}

/// What a standby holds that has the live log to second 2 when its feed gives 23 cutoffs.
fn holding<'a>(load: &ScaleLoad, at: &'a mut dyn FnMut(Option<i64>)) -> Held<'a> {
    let (send, feed) = std::sync::mpsc::channel();
    let mut held = Held {
        feed,
        at,
        told: None,
        cutoffs: VecDeque::new(),
        dropped: None,
    };
    for second in 1..=23 {
        send.send(load.batch(second).unwrap()).unwrap();
    }
    held.listen(Some(load.batch(2).unwrap().receipt_ns));
    held
}

// Derivation: the feed gives 23 cutoffs before the live log has one. The standby holds the newest 20, so
// 1 to 3 are given up. From a log that ends at 5 the next cutoff is 6 and none is lacking. The one after 3
// is 4; a log that ends at 2 lacks 3, which is what `feed_lost` states. It says
// where it is when it has a new cutoff from the log and at each it hears, 24 times.
// REQ: OA-REG-139
#[test]
fn a_standby_holds_the_newest_cutoffs_of_its_feed_and_knows_the_last_it_gave_up() {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 1,
        variant: LoadVariant::Conus,
    });
    let at = |second| load.batch(second).unwrap().receipt_ns;
    let (mut told, mut unheard) = (Vec::new(), |_| ());
    let mut tell = |applied| told.push(applied);
    let mut held = holding(&load, &mut tell);
    assert_eq!((held.cutoffs.len(), held.dropped), (20, Some(at(3))));
    assert_eq!(held.next_after(Some(at(5))).unwrap().receipt_ns, at(6));
    assert_eq!(
        holding(&load, &mut unheard)
            .next_after(Some(at(3)))
            .unwrap()
            .receipt_ns,
        at(4)
    );
    assert!(held.dropped > Some(at(2)) && held.dropped <= Some(at(3)));
    assert!(held.next_after(Some(at(23))).is_none());
    assert_eq!(told, vec![Some(at(2)); 24]);
}

// Derivation: a byte of the third record is changed, so its digest is wrong and the standby names it:
// it does not wait for more. A closed log that ends inside a record is a fault as well. A training log
// is refused before the standby makes a directory.
// REQ: OA-REG-137, OA-TRN-007
#[test]
fn a_standby_refuses_a_log_with_a_fault_and_one_of_a_training_session() {
    let (dir, log) = written("standby-refused");
    let own = dir.join("standby");
    let refused = |bytes: &[u8]| {
        std::fs::write(&log, bytes).unwrap();
        let reason = follow(runtime(LoadVariant::Conus), &log, &own).unwrap_err();
        // The thread that writes its states is not waited for, and may still put one there.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::fs::remove_dir_all(&own).is_err() {
            assert!(std::time::Instant::now() < until, "its folder stays");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        reason
    };
    let bytes = bytes_of(&log).unwrap();
    let mut flipped = bytes.clone();
    flipped[end_of(&log, 2) + 20] ^= 1;
    let cut = &bytes[..end_of(&log, 4) + 10];
    let (changed, torn) = (refused(&flipped), refused(cut));
    assert!(changed.contains("record 2"), "{changed}");
    assert!(
        torn.contains("record 4") && torn.contains("truncated"),
        "{torn}"
    );
    let training = follow(runtime(LoadVariant::Conus), &training_log(&dir), &own).unwrap_err();
    assert!(
        training.starts_with("TRAINING REFUSES A LIVE NODE LINK: "),
        "{training}"
    );
    assert!(!own.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[path = "standby_state_tests.rs"]
mod from_state;

// Derivation: the engine writes its order, or that its log stopped, and then closes its log, and both come
// between the two looks of its standby, here at the first of them. However they fall, a log seen closed is
// seen with the other.
// REQ: OA-REG-139, OA-REG-144
#[test]
fn a_log_seen_closed_is_seen_with_the_order_and_with_the_stop() {
    let written = std::cell::Cell::new(false);
    let look = || written.replace(true);
    let (closed, other) = crate::standby_seat::closed_then(look, look);
    assert!(!closed || other);
}

/// What a standby with a feed says while it follows: the last receipt time it applied from the live log, and
/// what its seat was last told of its being in step. The session is its own once `handed_over`.
#[derive(Default)]
struct Watched {
    applied: AtomicI64,
    in_step: AtomicBool,
    handed_over: AtomicBool,
}

impl Seat for Watched {
    fn follows(&self, in_step: bool) {
        self.in_step.store(in_step, Ordering::Release);
    }
    fn ordered(&self) {}
    fn mine(&self) -> Result<bool, String> {
        Ok(self.handed_over.load(Ordering::Acquire))
    }
}

fn waited(what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed().as_secs() < 30, "{what}");
        std::thread::sleep(TAIL_POLL);
    }
}

// Derivation: the disk of the live engine takes no sync from its fourth cutoff on, and a switch is ordered.
// The close of the live log waits the writer's 10 s, gives the writer up and marks the log stopped, and the
// standby, which has the order, goes on with nothing: no engine serves. With a seat the standby is moreover
// still in step for its seat 8 cutoffs after the log gave its last, so nothing refuses the order before the
// live engine stops serving.
// REQ: OA-REG-139, OA-REG-144
#[test]
fn a_switch_ordered_away_from_a_disk_that_takes_no_sync_leaves_no_engine_serving() {
    for (name, seated) in [("stuck-no-seat", false), ("stuck-seat", true)] {
        let (dir, _) = written(&format!("standby-{name}"));
        let mut live = Live::new(&dir);
        let watched = std::sync::Arc::new(Watched::default());
        let (heard, feed) = std::sync::mpsc::channel();
        let (log, own_dir, seen) = (live.path.clone(), dir.join("standby"), watched.clone());
        let standby = std::thread::spawn(move || {
            let mut frames = 0;
            let own = Own {
                feed,
                at: &mut |at| seen.applied.store(at.unwrap_or(0), Ordering::Release),
                ordered: &AtomicBool::new(true),
                closed: &AtomicBool::new(false),
                shown: &mut |_, _| frames += 1,
                taken: &mut || (),
                old_chain: None,
                cover: &|| Some(Cover::FULL),
                seat: seated.then_some(&*seen as &dyn Seat),
            };
            let ended = stand_by(runtime(LoadVariant::Conus), &log, &own_dir, Some(own));
            (ended, frames)
        });
        let applied = |load: &ScaleLoad, second| {
            watched.applied.load(Ordering::Acquire) == fed(load, second).receipt_ns
        };
        for second in 1..=3 {
            heard.send(fed(&live.load, second)).unwrap();
            live.step(second);
        }
        waited("the standby follows", || applied(&live.load, 3));
        let disk = crate::step_io::arm_held_after(&live.path, "input-log-sync", 0);
        live.step(4);
        waited("the disk is met", || disk.held());
        heard.send(fed(&live.load, 4)).unwrap();
        waited("the standby has cutoff 4", || applied(&live.load, 4));
        // The live engine goes on serving; nothing more reaches its file.
        for second in 5..=12 {
            live.step(second);
            heard.send(fed(&live.load, second)).unwrap();
        }
        std::thread::sleep(TAIL_POLL * 50);
        assert!(
            applied(&live.load, 4),
            "{name}: a record was written behind a held sync"
        );
        if seated {
            assert!(
                watched.in_step.load(Ordering::Acquire),
                "in step for its seat, 8 behind"
            );
        }
        let closing = Instant::now();
        let summary = live.log.finish();
        let closed_in = closing.elapsed().as_secs();
        assert!((5..30).contains(&closed_in), "{name}: {closed_in} s");
        assert!(summary.stop.is_some(), "{name}");
        watched.handed_over.store(true, Ordering::Release);
        drop(heard);
        let (ended, frames) = standby.join().unwrap();
        let ended = ended.unwrap();
        assert_eq!(
            (ended.took_over, frames),
            (None, 0),
            "{name} {}",
            ended.text()
        );
        assert!(ended.stopped.is_some(), "{name} {}", ended.text());
        disk.release();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
