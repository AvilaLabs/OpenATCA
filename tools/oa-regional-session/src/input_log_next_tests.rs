//! A log goes on in a new file before one is full (OA-REG-076, OA-REG-078).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{make_next, NotMade, FILE_EVERY_NS};
use crate::input_log::{InputSide, LogInput, HEADER_BYTES};
use crate::input_log_file::{
    evidence_path, log_files, open_evidence, open_log, replay_check, set_thread_limits, FileLog,
    LogSummary,
};
use crate::input_log_set::{numbered, NextHeader};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-log-next-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

fn size(path: &Path) -> u64 {
    oa_sealed::open_regular(path).unwrap().1
}

/// A session whose log goes on in new files, each of at most `records` records.
pub(super) struct Run {
    pub(super) runtime: RegionalRuntime,
    pub(super) log: FileLog,
    load: ScaleLoad,
    pub(super) path: PathBuf,
}

impl Run {
    pub(super) fn new(dir: &Path, records: u64) -> Self {
        let path = dir.join("run.oalog");
        let runtime = runtime();
        set_thread_limits(Some((records, u64::MAX)));
        let log = FileLog::create(&path, regional_adaptation_sha256(&runtime));
        set_thread_limits(None);
        let mut log = log.unwrap();
        log.go_on_in_new_files();
        let load = ScaleLoad::new(LoadSpec {
            seed: 7,
            aircraft: 10,
            variant: LoadVariant::Conus,
        });
        Self {
            runtime,
            log,
            load,
            path,
        }
    }

    pub(super) fn step(&mut self, second: u32) {
        let input = LogInput::Step {
            batch: self.load.batch(second).unwrap(),
            stamp: crate::scale_recovery::second_stamp(second),
        };
        self.log.apply(&mut self.runtime, &input);
    }

    pub(super) fn file(&self, number: u32) -> PathBuf {
        numbered(&self.path, number)
    }
}

/// The set at `path` holds every record of the run, and replays to its evidence.
pub(super) fn replays_whole(path: &Path, summary: &LogSummary) {
    let evidence = open_evidence(&evidence_path(path)).unwrap();
    let source = open_log(path).unwrap();
    let checked = replay_check(&mut runtime(), &mut InputSide::none(), source, evidence);
    assert_eq!(checked, Ok(usize::try_from(summary.records).unwrap()));
}

// Derivation: a file takes 40 records and the session makes 100 cutoffs, so in one file the log is
// full at the forty-first. It goes on at half, 20, so it takes four files at the least; every input is
// in it, and all of them replay to the evidence of the run. The same with the sync beside the step.
// REQ: OA-REG-076, OA-REG-077, OA-REG-078
#[test]
fn a_session_past_the_limit_of_a_file_has_every_input_in_its_log() {
    for beside in [false, true] {
        let dir = scratch(if beside { "beside" } else { "behind" });
        let mut run = Run::new(&dir, 40);
        run.log.set_pacing(crate::durable_sync::Pacing::Unpaced);
        // "Log behind" is a record of the disk's speed, and is no part of this.
        run.log.set_behind_after_for_test(u64::MAX);
        if beside {
            run.log.sync_beside_step();
        }
        for second in 1..=100 {
            run.step(second);
        }
        let files = [1, 2, 3].map(|number| run.file(number));
        let summary = run.log.finish();
        assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
        assert_eq!(summary.next_file_fault, None);
        assert!(summary.records >= 103, "{}", summary.records);
        for file in files {
            assert!(file.exists(), "{}", file.display());
            assert!(evidence_path(&file).exists());
        }
        replays_whole(&run.path, &summary);
        // The files of the log are the whole of what the run left.
        for file in log_files(&run.path) {
            std::fs::remove_file(file).unwrap();
        }
        std::fs::remove_dir(&dir).unwrap();
    }
}

// Derivation: files change each 300 s of the session, whatever is in them: at second 150 the log is
// in its first file, and behind the cutoff of second 301, 300 s after its first, in the next.
// REQ: OA-REG-076
#[test]
fn a_file_holds_five_minutes_of_the_session() {
    assert_eq!(FILE_EVERY_NS, 300_000_000_000);
    let dir = scratch("interval");
    let mut run = Run::new(&dir, 1 << 20);
    run.log.sync_beside_step();
    for (second, there) in [(1, false), (150, false), (301, true)] {
        run.step(second);
        assert_eq!(run.file(1).exists(), there, "second {second}");
    }
    let summary = run.log.finish();
    assert_eq!(summary.records, 4);
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the next file cannot be made (its unnamed file is a folder). The old file goes on and
// the frame after the first failed try says so, by a record of the log: half of 40 records is 20, the
// try is record 21 and the notice record 22, long before the file is full. Once the file can be made
// the log goes on in it, and the next frame no longer says so. A replay gives the same evidence.
// REQ: OA-REG-076, OA-REG-078
#[test]
fn a_next_file_that_cannot_be_made_is_said_from_the_first_try() {
    let dir = scratch("refused");
    let mut run = Run::new(&dir, 40);
    run.log.sync_beside_step();
    let unnamed = format!("{}.new-{}", run.file(1).display(), std::process::id());
    std::fs::create_dir(&unnamed).unwrap();
    for second in 1..=21 {
        run.step(second);
    }
    assert!(!run.file(1).exists());
    assert!(run.log.stop().is_none());
    std::fs::remove_dir(&unnamed).unwrap();
    for second in 22..=60 {
        run.step(second);
    }
    assert!(run.file(1).exists());
    let summary = run.log.finish();
    assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
    let mut evidence = String::new();
    std::io::Read::read_to_string(
        &mut open_evidence(&evidence_path(&run.path)).unwrap(),
        &mut evidence,
    )
    .unwrap();
    let of = |text: &str| -> Vec<usize> {
        let lines = evidence.lines().enumerate();
        lines
            .filter(|(_, line)| line.ends_with(text))
            .map(|(at, _)| at)
            .collect()
    };
    let tries = of("log goes on");
    assert_eq!(tries[0], 20);
    assert_eq!(of("host notice 10 1"), [21]);
    // The second try made the file, and the next cutoff is the first to know.
    assert_eq!(of("host notice 10 0"), [tries[1] + 1]);
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: half of 40 records is 20, so the record that the log goes on is the 21st, behind the 20th
// cutoff, and the file cannot be made. The session closes there. The notice of it is the last record, so
// a replay reads the log to its end: with the other last, it would wait for a file that never was.
// The same with the sync beside the step.
// REQ: OA-REG-076, OA-REG-077
#[test]
fn a_log_closed_right_after_a_failed_try_is_whole() {
    for beside in [false, true] {
        let dir = scratch(if beside { "last-beside" } else { "last" });
        let mut run = Run::new(&dir, 40);
        run.log.set_pacing(crate::durable_sync::Pacing::Unpaced);
        run.log.set_behind_after_for_test(u64::MAX);
        if beside {
            run.log.sync_beside_step();
        }
        let unnamed = format!("{}.new-{}", run.file(1).display(), std::process::id());
        std::fs::create_dir(&unnamed).unwrap();
        for second in 1..=20 {
            run.step(second);
        }
        let summary = run.log.finish();
        assert_eq!((&summary.stop, summary.records), (&None, 22));
        assert!(summary.next_file_fault.is_some());
        let evidence = oa_sealed::read(evidence_path(&run.path)).unwrap();
        let evidence = String::from_utf8(evidence).unwrap();
        let last: Vec<_> = evidence.lines().skip(20).collect();
        assert_eq!(
            last,
            ["20\tdone\tlog goes on", "21\tdone\thost notice 10 1"]
        );
        replays_whole(&run.path, &summary);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: two engines would go on from one log. The first takes the number of the next file; the
// second is refused it, by name, and its log stops there: the old file holds what it held, not even
// the record that it goes on, so a reader goes on in the first one's file.
// REQ: OA-REG-076, OA-REG-078
#[test]
fn only_one_engine_goes_on_from_a_log() {
    let dir = scratch("two");
    let mut run = Run::new(&dir, 40);
    run.log.sync_beside_step();
    for second in 1..=19 {
        run.step(second);
    }
    let before = size(&run.path);
    assert!(before > HEADER_BYTES as u64);
    let adaptation = regional_adaptation_sha256(&run.runtime);
    let header = NextHeader {
        file: 1,
        training: false,
        sequence: 19,
        previous: [9; 32],
    };
    assert!(make_next(&run.path, &adaptation, &header, &|| {}).is_ok());
    let again = make_next(&run.path, &adaptation, &header, &|| {});
    assert!(matches!(again, Err(NotMade::Taken(path)) if path == run.file(1)));
    run.step(20);
    let with_the_cutoff = size(&run.path);
    let stop = run.log.stop().expect("the log stops").clone();
    assert_eq!(stop.records, 20);
    assert!(
        stop.reason
            .contains("another engine has gone on from this log"),
        "{}",
        stop.reason
    );
    run.step(21);
    let _ = run.log.finish();
    assert!(with_the_cutoff > before);
    assert_eq!(size(&run.path), with_the_cutoff);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the files of an earlier log would be read as those of a new one with its name.
// REQ: OA-REG-076
#[test]
fn a_log_is_not_begun_where_later_files_of_another_are() {
    let dir = scratch("stale");
    let path = dir.join("run.oalog");
    std::fs::write(numbered(&path, 3), b"").unwrap();
    let refused = FileLog::create(&path, [0; 32]).err().expect("refused");
    assert!(
        refused.contains("later files of an earlier log"),
        "{refused}"
    );
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the second file is due at second 301. A log whose caller says when its frames leave
// writes that it goes on there, and not inside the cutoff: the file is not made by the cutoff, and is
// by the call. A redraw between the two is in the old file, so the new one begins behind the frame.
// REQ: OA-REG-076, OA-REG-156
#[test]
fn a_file_due_waits_for_the_frame_of_its_cutoff() {
    let dir = scratch("frame-out");
    let mut run = Run::new(&dir, 1 << 20);
    run.log.go_on_at_frame_out();
    run.log.sync_beside_step();
    for second in [1, 301] {
        run.step(second);
        assert!(!run.file(1).exists(), "second {second}");
    }
    run.log.apply(&mut run.runtime, &LogInput::ClearSelection);
    assert!(!run.file(1).exists());
    run.log.frame_out(&mut run.runtime);
    assert!(run.file(1).exists());
    // A second call has nothing to do.
    run.log.frame_out(&mut run.runtime);
    assert!(!run.file(2).exists());
    let summary = run.log.finish();
    assert_eq!(summary.records, 4);
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a file takes 40 records, and is due at 20. No frame is ever said to have left. It is due
// again at half of what was left, 30, and goes on there without one: not at 20, and before it is full.
// So 100 cutoffs are all logged. Without the second rule the log stops at its 40th record.
// REQ: OA-REG-076
#[test]
fn a_file_near_its_limit_goes_on_with_no_frame_out() {
    let dir = scratch("late-frame");
    let mut run = Run::new(&dir, 40);
    run.log.go_on_at_frame_out();
    run.log.set_pacing(crate::durable_sync::Pacing::Unpaced);
    run.log.set_behind_after_for_test(u64::MAX);
    run.log.sync_beside_step();
    for second in 1..=100 {
        run.step(second);
        if second == 25 {
            assert!(!run.file(1).exists(), "due, and waiting for its frame");
        }
        if second == 35 {
            assert!(run.file(1).exists(), "due again");
        }
    }
    let summary = run.log.finish();
    assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
    assert_eq!(summary.next_file_fault, None);
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a session that ends with a file due and no frame out wrote no record that it goes on:
// its log is one file, whole, of the two cutoffs.
// REQ: OA-REG-076
#[test]
fn a_log_closed_with_a_file_due_ends_in_the_old_one() {
    let dir = scratch("due-closed");
    let mut run = Run::new(&dir, 1 << 20);
    run.log.go_on_at_frame_out();
    run.log.sync_beside_step();
    for second in [1, 301] {
        run.step(second);
    }
    let next = run.file(1);
    let summary = run.log.finish();
    assert_eq!((summary.records, &summary.stop), (2, &None));
    assert!(!next.exists());
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Waits until the writer has done every job it was given so far.
fn drained(run: &mut Run) {
    let (done, wait) = std::sync::mpsc::channel();
    let job = Box::new(move || done.send(()).map_err(std::io::Error::other));
    run.log.session.write_behind(job, 0).unwrap();
    wait.recv_timeout(Duration::from_secs(30)).unwrap();
}

// Derivation: file 1 has its name and the writer is held before it is on disk, so the cutoff of second 601,
// where file 2 is due, does not know what came of file 1 and begins none. The first cutoff after the writer
// has said it begins file 2.
// REQ: OA-REG-076
#[test]
fn a_file_due_while_the_one_before_is_not_yet_known_is_begun_at_the_next_cutoff() {
    let dir = scratch("next-unknown");
    let mut run = Run::new(&dir, 1 << 20);
    run.log.go_on_at_frame_out();
    run.log.set_behind_after_for_test(u64::MAX);
    let held = crate::step_io::arm_held_after(&dir, "input-log-next-sync", 0);
    let shown = |run: &mut Run, second| {
        run.step(second);
        run.log.frame_out(&mut run.runtime);
    };
    for second in [1, 301] {
        shown(&mut run, second);
    }
    let until = Instant::now() + Duration::from_secs(30);
    while !run.file(1).exists() {
        assert!(Instant::now() < until, "file 1");
        std::thread::sleep(Duration::from_millis(1));
    }
    shown(&mut run, 601);
    assert!(run.log.files.asked, "file 1 is not yet known");
    held.release();
    drained(&mut run);
    assert!(!run.file(2).exists());
    shown(&mut run, 602);
    drained(&mut run);
    assert!(run.file(2).exists());
    let summary = run.log.finish();
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the writer is held behind the record that the log goes on and before the job that moves
// the evidence, for that record's own line wants the evidence file, which the test holds. The cutoff
// of second 302 then takes what came of the file. The job still finds it: the line of that cutoff,
// record 3, is the first of the evidence of file 1, and the state of file 1 is written. With one place
// for both, the job finds nothing and file 1 has no evidence.
// REQ: OA-REG-076, OA-REG-156
#[test]
fn a_cutoff_that_takes_what_came_of_a_file_leaves_it_to_the_evidence_job() {
    let dir = scratch("made-race");
    let mut run = Run::new(&dir, 1 << 20);
    run.log.go_on_at_frame_out();
    run.log.set_behind_after_for_test(u64::MAX);
    run.step(1);
    run.step(301);
    drained(&mut run);
    let evidence = std::sync::Arc::clone(&run.log.evidence.file);
    let held = evidence.lock().unwrap();
    run.log.frame_out(&mut run.runtime);
    let until = Instant::now() + Duration::from_secs(30);
    while run.log.files.made.session.lock().unwrap().is_none() {
        assert!(Instant::now() < until, "the next file");
        std::thread::sleep(Duration::from_millis(1));
    }
    run.step(302);
    assert!(!run.log.files.asked, "the cutoff took it");
    drop(held);
    drained(&mut run);
    while !run.log.states_for_test().0 {
        assert!(Instant::now() < until, "the state");
        std::thread::sleep(Duration::from_millis(1));
    }
    let next = run.file(1);
    let state = super::state_path(&run.path, 1);
    let summary = run.log.finish();
    let lines = oa_sealed::read(evidence_path(&next)).unwrap();
    assert!(
        lines.starts_with(b"3\t"),
        "{}",
        String::from_utf8_lossy(&lines)
    );
    assert!(state.exists());
    replays_whole(&run.path, &summary);
    let _ = std::fs::remove_dir_all(&dir);
}
