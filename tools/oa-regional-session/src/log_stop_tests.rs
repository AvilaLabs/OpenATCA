//! The statement of a log's stop: its line, its file beside the log, and what is read of it
//! (OA-REG-078).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;
use crate::step_io::{arm_held_after, arm_stall};

const SECOND: i64 = 1_000_000_000;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-log-stop-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn note() -> StopNote {
    StopNote {
        records: Some(42),
        unlogged: Some(7),
        on_disk_ns: Some(3_723 * SECOND),
        at_ns: Some(3_734 * SECOND),
        reason: "the disk did not answer".to_owned(),
    }
}

// Derivation: 3,723 s is 01:02:03 and 3,734 s is 01:02:14. What is not known is `-`, a reason with
// a tab or a line's end in it is one field of one line, and the line reads back as what it states.
// REQ: OA-REG-078
#[test]
fn the_line_of_a_stop_is_exact_and_reads_back() {
    assert_eq!(
        note().line(),
        "input_log_stopped\t42\t7\t3723000000000\t3734000000000\t01:02:03\t01:02:14\tthe disk did not answer"
    );
    assert_eq!(StopNote::parse(&note().line()), Some(note()));
    let bare = StopNote {
        reason: "a\tb\nc".to_owned(),
        ..StopNote::default()
    };
    assert_eq!(bare.line(), "input_log_stopped\t-\t-\t-\t-\t-\t-\ta b c");
    assert_eq!(
        StopNote::parse(&bare.line()).unwrap().reason,
        "a b c",
        "a reason is one field"
    );
    for not_one in [
        "",
        "input_log\t42",
        "input_log_stopped\t42\t7",
        "input_log_stopped\tx\t7\t1\t1\t-\t-\tr",
    ] {
        assert_eq!(StopNote::parse(not_one), None, "{not_one}");
    }
}

// REQ: OA-REG-078
#[test]
fn the_words_of_a_stop_say_what_is_known_and_what_is_not() {
    assert_eq!(
        note().text(),
        "INPUT LOG STOPPED AT 01:02:14 (the disk did not answer): 42 records kept, 7 inputs after \
         them not logged; on disk to 01:02:03"
    );
    let bare = StopNote {
        reason: "r".to_owned(),
        ..StopNote::default()
    };
    assert_eq!(
        bare.text(),
        "INPUT LOG STOPPED (r): the records it kept are not stated, the inputs after them were not \
         logged and were not counted; how much was on disk is not known"
    );
}

// Derivation: the file is read back whole. A crash can leave it empty or cut anywhere: every such
// file still says that the log stopped, and none is read as a whole one. No file is no stop.
// REQ: OA-REG-078
#[test]
fn a_stop_file_cut_off_by_a_crash_still_says_that_the_log_stopped() {
    let dir = scratch("cut");
    let path = dir.join("run.log.stopped");
    assert_eq!(read_stop_file(&path), None);
    let file = StopFile::new(path.clone());
    file.write(&note());
    file.wait_until(Instant::now() + Duration::from_secs(20))
        .unwrap();
    assert_eq!(file.progress(), Progress::Written);
    assert!(!file.wanted(true), "it is written once");
    assert_eq!(read_stop_file(&path), Some(note()));
    let whole = oa_sealed::read(&path).unwrap();
    for keep in [0, 1, STOP_HEADER.len(), whole.len() / 2, whole.len() - 1] {
        std::fs::write(&path, &whole[..keep]).unwrap();
        let cut = read_stop_file(&path).expect("the log stopped");
        assert_eq!(cut.records, None, "{keep} bytes are not a whole file");
        assert!(cut.reason.contains("not a whole one"), "{}", cut.reason);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the write is on a thread of its own, so the caller is back at once whatever the disk
// does; a close that waits for it waits to its deadline and says why there is no file. When the
// call returns the file is there.
// REQ: OA-REG-078, OA-REG-097
#[test]
fn a_stop_file_whose_write_hangs_holds_no_one() {
    let dir = scratch("hung");
    let path = dir.join("run.log.stopped");
    let held = arm_held_after(&path, "log-stop-write", 0);
    let file = StopFile::new(path.clone());
    let began = Instant::now();
    file.write(&note());
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(!file.wanted(true), "one thread at a time");
    let refused = file
        .wait_until(Instant::now() + Duration::from_millis(100))
        .unwrap_err();
    assert_eq!(refused, "the disk did not answer");
    assert!(began.elapsed() < Duration::from_secs(5));
    held.release();
    file.wait_until(Instant::now() + Duration::from_secs(20))
        .unwrap();
    assert_eq!(read_stop_file(&path), Some(note()));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the standby takes a log that is marked closed and not stopped for a whole one and goes on from
// it. The stop file is held up while the log closes: until it is there the log is not marked closed.
// REQ: OA-REG-139
#[test]
fn a_log_that_stopped_is_not_marked_closed_before_it_says_so() {
    let dir = scratch("order");
    let path = dir.join("run.log");
    let held = arm_held_after(&stop_path(&path), "log-stop-write", 0);
    let mut log = crate::input_log_file::FileLog::create(&path, [0; 32]).unwrap();
    log.stop_for_test("the disk is full");
    let closed = crate::input_log_file::durable_path(&path);
    let closing = std::thread::spawn(move || log.finish().stop_file_missing);
    while !held.held() {
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(!closed.exists() && !stop_path(&path).exists());
    held.release();
    assert_eq!(closing.join().unwrap(), None);
    assert!(closed.exists() && stop_path(&path).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the folder is not there, so the file cannot be made: that is a failure with its
// reason, tried again at the close, which finds the folder made since.
// REQ: OA-REG-078
#[test]
fn a_stop_file_that_could_not_be_written_is_tried_again() {
    let dir = scratch("again");
    let folder = dir.join("later");
    let path = folder.join("run.log.stopped");
    let file = StopFile::new(path.clone());
    file.write(&note());
    let by = Instant::now() + Duration::from_secs(20);
    assert!(file.wait_until(by).is_err());
    assert!(!file.wanted(false), "not at once");
    assert!(file.wanted(true), "at the close");
    std::fs::create_dir_all(&folder).unwrap();
    file.write(&note());
    file.wait_until(by).unwrap();
    assert_eq!(read_stop_file(&path), Some(note()));
    assert!(
        refuse_stale(&path).unwrap_err().contains("earlier log"),
        "a new log is not begun beside it"
    );
    let begun = crate::input_log_file::FileLog::create(&folder.join("run.log"), [0; 32]);
    assert!(begun.err().unwrap().contains("earlier log"));
    assert!(!folder.join("run.log").exists(), "nothing of it was made");
    assert_eq!(refuse_stale(&dir.join("other.stopped")), Ok(()));
    // What the guard refuses, here a link to itself, has the guard's reason: no earlier log is there.
    let round = dir.join("round");
    std::os::unix::fs::symlink(&round, &round).unwrap();
    let refused = refuse_stale(&round.join("run.log.stopped")).unwrap_err();
    assert!(refused.contains("cannot be resolved"), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: each place a stop is stated is enough by itself: the journal's row, its log of older
// rows, and the marks at the evidence's end. A row about another log is not this one's. A stop file
// that is not whole has the last word on nothing: what another place states is taken.
// REQ: OA-REG-078
#[test]
fn every_place_a_stop_is_stated_is_read() {
    let dir = scratch("places");
    let log = dir.join("run.log");
    std::fs::write(&log, b"x").unwrap();
    assert_eq!(known(&log), None);
    let journal = dir.join("operator.tsv");
    std::fs::write(&journal, journal_row("other.log", &note())).unwrap();
    assert_eq!(known(&log), None, "another log's");
    for name in ["operator.tsv", crate::operator_journal::JOURNAL_LOG_FILE] {
        let path = dir.join(name);
        let text = format!("ACTION\t1\n{}ACTION\t2\n", journal_row("run.log", &note()));
        std::fs::write(&path, text).unwrap();
        assert_eq!(known(&log), Some(note()), "{name}");
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::write(
        crate::input_log_file::evidence_path(&log),
        "0\tcontrol\tab\nstopped\t1\tthe disk is full\nunlogged\t5\n",
    )
    .unwrap();
    let marks = known(&log).unwrap();
    assert_eq!((marks.records, marks.unlogged), (Some(1), Some(5)));
    assert_eq!(marks.reason, "the disk is full");
    assert_eq!(stated(&log), None);
    std::fs::write(stop_path(&log), "").unwrap();
    assert_eq!(
        known(&log).unwrap(),
        marks,
        "an empty stop file adds nothing"
    );
    let mut counted = note();
    counted.unlogged = None;
    std::fs::write(
        stop_path(&log),
        format!("{STOP_HEADER}\n{}\n", counted.line()),
    )
    .unwrap();
    counted.unlogged = Some(5);
    assert_eq!(known(&log), Some(counted), "the count is the evidence's");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a rolling log has one stop file for the folder. A reader is given one chunk, packed or
// not, and the stop is read from the folder's file; for a plain log in the same folder it says
// nothing.
// REQ: OA-REG-078
#[test]
fn the_stop_of_a_rolling_log_is_read_for_each_of_its_chunks() {
    let dir = scratch("chunks");
    std::fs::write(
        dir.join(STOP_FILE),
        format!("{STOP_HEADER}\n{}\n", note().line()),
    )
    .unwrap();
    for name in ["log-000000", "log-000001.gz"] {
        assert_eq!(known(&dir.join(name)), Some(note()), "{name}");
    }
    assert_eq!(known(&dir.join("run.log")), None);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the line names each file that would say how the session ended and is not there, those
// of a console session only for one, and a recorded run's log only until the line of its own close is
// beside it: its manifest names no log.
// REQ: OA-REG-116
#[test]
fn the_files_looked_for_and_not_found_are_named() {
    let dir = scratch("missing");
    let log = dir.join("run.log");
    let named = |console| {
        let line = not_found(&log, console).unwrap();
        let rest = line
            .strip_prefix("LOOKED FOR BESIDE THE LOG AND NOT FOUND: ")
            .unwrap()
            .to_owned();
        rest.split_once("; ").unwrap().0.to_owned()
    };
    assert_eq!(named(false), "run.log.durable, run.log.stopped");
    let chunk = not_found(&dir.join("log-000003.gz"), false).unwrap();
    assert!(
        chunk.contains(&format!(
            "FOUND: {}, {STOP_FILE}; ",
            crate::input_log_file::DURABLE_FILE
        )),
        "{chunk}"
    );
    assert_eq!(
        named(true),
        "manifest.tsv, operator.tsv or operator-journal.log, entry-audit.log, run.log.stopped"
    );
    std::fs::write(dir.join(crate::operator_journal::JOURNAL_LOG_FILE), "").unwrap();
    std::fs::write(dir.join(crate::operator::ENTRY_AUDIT_FILE), "").unwrap();
    std::fs::write(dir.join("manifest.tsv"), "input_log\tother.log\n").unwrap();
    assert_eq!(
        named(true),
        "manifest.tsv (the one there is of another log), run.log.stopped"
    );
    std::fs::write(crate::input_log_file::durable_path(&log), "").unwrap();
    assert_eq!(not_found(&log, false), None);
    assert!(not_found(&log, true).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a stall of the stop file's own label does not touch the step: a log whose disk hung
// stops, its step goes on, and the file says so as soon as its call returns.
// REQ: OA-REG-097
#[test]
fn the_step_of_a_stopped_log_does_not_wait_for_the_stop_file() {
    use crate::input_log::LogInput;
    use crate::input_log_file::FileLog;
    use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
    use crate::scale_run::{centre_for, new_runtime, profile_for};
    let dir = scratch("step");
    let path = dir.join("run.log");
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap();
    let adaptation = crate::runtime::regional_adaptation_sha256(&runtime);
    let mut log = FileLog::create(&path, adaptation).unwrap();
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 20,
        variant: LoadVariant::Conus,
    });
    let mut step = |log: &mut FileLog, second: u32| {
        let input = LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::entry_audit::Stamp {
                wall_ms: 1_700_000_000_000 + i64::from(second) * 1_000,
                monotonic_ns: u64::from(second) * 1_000_000_000,
            },
        };
        let _ = log.apply(&mut runtime, &input);
    };
    step(&mut log, 1);
    assert_eq!(log.stop_note(), None);
    arm_stall(
        &stop_path(&path),
        "log-stop-write",
        Duration::from_secs(3_600),
    );
    log.stop_for_test("the disk did not answer");
    let began = Instant::now();
    for second in 2..8 {
        step(&mut log, second);
    }
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "{:?}",
        began.elapsed()
    );
    assert!(matches!(log.stop_file(), Progress::Writing(_)));
    let kept = log.stop_note().unwrap().clone();
    assert_eq!((kept.records, kept.unlogged), (Some(1), None));
    let summary = log.finish_within(Duration::from_secs(2));
    assert_eq!(
        summary.stop_file_missing.as_deref(),
        Some("the disk did not answer")
    );
    let note = summary.note.unwrap();
    assert_eq!((note.records, note.unlogged), (Some(1), Some(6)));
    assert_eq!(note.at_ns, kept.at_ns);
    let _ = std::fs::remove_dir_all(&dir);
}
