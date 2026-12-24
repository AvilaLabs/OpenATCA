#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::input_log::LogInput;
use crate::input_log_file::evidence_path;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_recovery::second_stamp;
use crate::spare_rebuild::tests::{bytes_of, end_of, runtime, training_log, written};
use std::io::Write;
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
        let input = LogInput::Step {
            batch: self.load.batch(second).unwrap(),
            stamp: second_stamp(second),
        };
        self.log.apply(&mut self.runtime, &input);
    }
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

// Derivation: the live log may hold 4 records, the two at its start and two cutoffs, and its session
// makes five. The standby ends at the fourth record and says it is out of step while the session goes
// on. A stopped log that ends in part of a record, as on a full disk, is held to the record before.
// REQ: OA-REG-137, OA-REG-078
#[test]
fn a_standby_of_a_log_that_stopped_says_it_is_out_of_step() {
    let (dir, whole) = written("standby-stopped");
    crate::input_log_file::set_thread_limits(Some((4, 1 << 32)));
    let mut live = Live::new(&dir);
    crate::input_log_file::set_thread_limits(None);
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
// Once it is free one of them goes on from the sixth record and is named beside the log. The other is
// refused, and so is one that comes later. No other engine can begin the log, before the death or after.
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
    let standbys = [&dir, &other].map(|at| started(at, &live.path));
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
    let ends = standbys.map(|standby| standby.join().unwrap());
    let first = usize::from(ends[0].is_err());
    let followed = ends[first].as_ref().unwrap();
    assert_eq!((followed.records, followed.cutoffs), (6, 4));
    assert!(followed.engine_gone && followed.in_step());
    let own = [&dir, &other][first].join("standby").join(LOG_FILE);
    assert_eq!(bytes_of(&own).unwrap(), whole);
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
        std::fs::remove_dir_all(&own).unwrap();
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
