//! A session is taken up again from a log that went on in later files (OA-REG-076, OA-REG-109).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input_log::{InputSide, LogInput};
use crate::input_log_file::{
    evidence_path, open_evidence, open_log, replay_check, set_thread_limits, FileLog,
};
use crate::input_log_recover::{resume, Resumed};
use crate::input_log_set::numbered;
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::path::{Path, PathBuf};

/// The cutoffs of the run nobody interrupts.
const SECONDS: u32 = 45;
/// The records a file may hold: the log goes on at half.
const RECORDS: u64 = 16;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-log-resume-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

/// A log that goes on in new files of at most [`RECORDS`] records, each cutoff on disk when its step
/// returns.
fn new_log(path: &Path, runtime: &RegionalRuntime) -> FileLog {
    set_thread_limits(Some((RECORDS, u64::MAX)));
    let log = FileLog::create(path, regional_adaptation_sha256(runtime));
    set_thread_limits(None);
    let mut log = log.unwrap();
    log.sync_beside_step();
    log.go_on_in_new_files();
    log
}

/// The evidence of the cutoff: the digests of its frame, its pixels and the session's state.
fn step(runtime: &mut RegionalRuntime, log: &mut FileLog, second: u32) -> String {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 10,
        variant: LoadVariant::Conus,
    });
    let input = LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: crate::scale_recovery::second_stamp(second),
    };
    let line = log.apply(runtime, &input).evidence.line();
    assert!(line.starts_with("frame\t"), "{line}");
    line
}

/// The run nobody interrupts, in `dir`: the evidence of each cutoff, and what the disk held behind
/// the cutoff at which its log had gone on `files` times and `more` cutoffs after, in `dir/crash`.
fn run(dir: &Path, files: u32, more: u32) -> (Vec<String>, PathBuf) {
    let path = dir.join("run.oalog");
    let crash = dir.join("crash");
    std::fs::create_dir(&crash).unwrap();
    let crashed = crash.join("run.oalog");
    let mut runtime = runtime();
    let mut log = new_log(&path, &runtime);
    crate::input_log_audit::start(&mut log, &mut runtime).unwrap();
    let mut left = None;
    let mut lines = Vec::new();
    for second in 1..=SECONDS {
        lines.push(step(&mut runtime, &mut log, second));
        if left.is_none() && numbered(&path, files).exists() {
            left = Some(more);
        }
        if left == Some(0) {
            std::fs::write(crate::log_lock::lock_path(&crashed), "").unwrap();
            for number in 0..=files {
                std::fs::copy(numbered(&path, number), numbered(&crashed, number)).unwrap();
            }
        }
        left = left.map(|left| left.wrapping_sub(1));
    }
    assert!(log.finish().stop.is_none());
    assert!(crashed.exists() && !numbered(&crashed, files + 1).exists());
    (lines, crashed)
}

/// Takes the session up from `crashed` in a new log and runs it to the end. Every cutoff from there
/// on, and the last one before, has the evidence of `lines`, and the new log alone replays to it all.
fn taken_up(dir: &Path, crashed: &Path, lines: &[String]) -> Resumed {
    let mut runtime = runtime();
    let path = dir.join("again.oalog");
    let log = new_log(&path, &runtime);
    let (mut log, resumed) = resume(crashed, None, log, &mut runtime).unwrap();
    assert_eq!(resumed.new_log_stop, None);
    let done = usize::try_from(resumed.cutoffs).unwrap();
    assert!(done > 0 && done < lines.len());
    let state = oa_sha256::to_hex(&resumed.last_state.unwrap());
    assert!(lines[done - 1].contains(&state), "cutoff {done}");
    for (second, line) in (1..).zip(lines).skip(done) {
        assert_eq!(
            &step(&mut runtime, &mut log, second),
            line,
            "cutoff {second}"
        );
    }
    let summary = log.finish();
    assert_eq!((&summary.stop, summary.unlogged), (&None, 0));
    let evidence = open_evidence(&evidence_path(&path)).unwrap();
    let source = open_log(&path).unwrap();
    let mut side = InputSide::none();
    let checked = replay_check(&mut self::runtime(), &mut side, source, evidence);
    assert_eq!(checked, Ok(usize::try_from(summary.records).unwrap()));
    resumed
}

fn cut(path: &Path, bytes: u64) {
    // seal-allow: test cuts a file it wrote in its temp dir
    let file = std::fs::File::options().write(true).open(path).unwrap();
    let length = file.metadata().unwrap().len();
    file.set_len(length - bytes).unwrap();
}

// Derivation: the disk of an engine killed three cutoffs after its log went on, once and four times,
// holds every cutoff. The session is taken up at the next with nothing cut, and from there on is the
// one nobody interrupted: the same frame, pixels and state at every cutoff.
// REQ: OA-REG-076, OA-REG-109
#[test]
fn a_session_is_taken_up_from_a_log_that_went_on_once_or_several_times() {
    for files in [1, 4] {
        let dir = scratch(&format!("files-{files}"));
        let (lines, crashed) = run(&dir, files, 3);
        let resumed = taken_up(&dir, &crashed, &lines);
        assert_eq!(resumed.cut_bytes, 0);
        // The two rules the log begins with, a cutoff each second, and the record of each new file.
        assert_eq!(resumed.records, 2 + resumed.cutoffs + u64::from(files));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: the last file ends 17 bytes short of its last record, a cutoff. That one is cut and the
// session is taken up at it, so one cutoff fewer comes from the log than when the file is whole.
// REQ: OA-REG-076, OA-REG-109
#[test]
fn a_session_is_taken_up_from_a_log_whose_last_file_is_torn() {
    let dir = scratch("torn");
    let (lines, crashed) = run(&dir, 2, 3);
    let whole = crate::input_log_recover::recover_prefix(open_log(&crashed).unwrap(), 0).unwrap();
    cut(&numbered(&crashed, 2), 17);
    let resumed = taken_up(&dir, &crashed, &lines);
    assert_eq!(resumed.records, whole.records - 1);
    assert!(resumed.cut_bytes > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the engine is killed when the next file is there and holds no record. The record that
// the log goes on is in the old file or, when the kill came before it was written, is torn there. Both
// times the session is taken up at the next cutoff, and no cutoff is lost.
// REQ: OA-REG-076, OA-REG-109
#[test]
fn a_session_is_taken_up_between_the_making_of_a_file_and_its_first_record() {
    for torn in [false, true] {
        let dir = scratch(&format!("empty-{torn}"));
        let (lines, crashed) = run(&dir, 2, 0);
        let header = std::fs::metadata(numbered(&crashed, 2)).unwrap().len();
        assert_eq!(header, 85);
        if torn {
            cut(&numbered(&crashed, 1), 17);
        }
        let resumed = taken_up(&dir, &crashed, &lines);
        assert_eq!(resumed.records, 2 + resumed.cutoffs + 2);
        assert_eq!(resumed.cut_bytes > 0, torn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: an engine is killed while the strip says that its log cannot start its next file. The
// notice is in the log, so the rebuilt session says it too. It was said of the old engine's log: the
// restart takes it off, and the first frame of the new engine does not say it.
// REQ: OA-REG-076, OA-REG-109
#[test]
fn a_notice_left_standing_by_the_old_log_is_taken_off_at_the_restart() {
    let dir = scratch("notice");
    let path = dir.join("run.oalog");
    let unnamed = format!(
        "{}.new-{}",
        numbered(&path, 1).display(),
        std::process::id()
    );
    std::fs::create_dir(&unnamed).unwrap();
    let mut first = runtime();
    let mut log = new_log(&path, &first);
    crate::input_log_audit::start(&mut log, &mut first).unwrap();
    for second in 1..=8 {
        step(&mut first, &mut log, second);
    }
    let _ = log.finish();
    let mut second = runtime();
    let again = dir.join("again.oalog");
    let new = new_log(&again, &second);
    let (mut log, resumed) = resume(&path, None, new, &mut second).unwrap();
    let cutoffs = u32::try_from(resumed.cutoffs).unwrap();
    let says = |runtime: &RegionalRuntime| {
        let frame = runtime.presentation_frame().unwrap();
        let mut texts = frame.statuses.iter().map(|status| status.text.as_str());
        texts.any(|text| text.starts_with("INPUT LOG CANNOT START ITS NEXT FILE"))
    };
    assert!(says(&second));
    step(&mut second, &mut log, cutoffs + 1);
    assert!(!says(&second));
    let _ = log.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Restarts from `old` into the new log `new` of `dir`.
fn restarted(dir: &Path, old: &Path, new: &str) -> Result<Resumed, String> {
    let mut runtime = runtime();
    let log = new_log(&dir.join(new), &runtime);
    resume(old, None, log, &mut runtime).map(|(log, resumed)| {
        assert_eq!(log.finish().stop, None);
        resumed
    })
}

// Derivation: the engine only hangs, so it has its log still: a restart from it would make a second
// engine of one session.
// REQ: OA-REG-138, OA-REG-109
#[test]
fn restart_is_refused_while_an_engine_has_the_log() {
    let dir = scratch("restart-held");
    let path = dir.join("run.oalog");
    let mut runtime = runtime();
    let mut log = new_log(&path, &runtime);
    step(&mut runtime, &mut log, 1);
    let why = restarted(&dir, &path, "again.oalog").unwrap_err();
    assert!(why.contains("another engine has this log"), "{why}");
    assert!(log.finish().stop.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a standby took the successor name of the log and goes on with the session.
// REQ: OA-REG-138, OA-REG-109
#[test]
fn restart_is_refused_when_another_log_went_on_and_names_it() {
    let dir = scratch("restart-succeeded");
    let (_, crashed) = run(&dir, 1, 3);
    let other = dir.join("standby").join("session.oalog");
    crate::log_lock::succeed(&crashed, &other).unwrap();
    let why = restarted(&dir, &crashed, "again.oalog").unwrap_err();
    assert!(why.contains(other.to_str().unwrap()), "{why}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a restart that ended after it wrote its recovery line left that file. The next one is
// made all the same, and keeps it.
// REQ: OA-REG-109
#[test]
fn restart_is_made_again_after_one_that_ended_behind_its_recovery_line() {
    let dir = scratch("restart-again");
    let (_, crashed) = run(&dir, 1, 3);
    let line = PathBuf::from(format!("{}.recovery", crashed.display()));
    std::fs::write(&line, "an earlier try\n").unwrap();
    restarted(&dir, &crashed, "again.oalog").unwrap();
    assert_eq!(bytes_of(&line), "an earlier try\n");
    let _ = std::fs::remove_dir_all(&dir);
}

fn bytes_of(path: &Path) -> String {
    String::from_utf8(oa_sealed::read(path).unwrap()).unwrap()
}
