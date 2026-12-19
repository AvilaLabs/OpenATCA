//! The console's files on the disk are written behind its loop (OA-REG-097, OA-REG-116). Each test
//! runs the real session with a real input log, arms a stall that does not end on one of the files
//! the archive writer writes (the frames, `frames.log`, the journal's log, the preferences),
//! drives the loop's own actions, and says what they took against a healthy run of the same
//! actions, what the close then took, and what it said was not written.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::close_tests::{assert_in_limit, close, session_after, Closing, FOREVER};
use super::log_limit_tests::run_line;
use super::loop_tests::{settled, signin_runner};
use super::*;
use crate::step_io::arm_stall;
use std::time::Duration;

impl SessionRunner {
    /// Waits, for the tests, until the archive writer has written what it was given.
    pub(super) fn archive_settled(&self) {
        let until = Instant::now() + Duration::from_secs(10);
        while !self.archive.idle() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(self.archive.idle(), "the archive writer did not finish");
    }
}

/// The time each of `actions` took, from the loop's call to its return.
fn timed(closing: &mut Closing, actions: &[&str]) -> Vec<Duration> {
    actions
        .iter()
        .map(|line| {
            let began = Instant::now();
            run_line(&mut closing.runner, line);
            began.elapsed()
        })
        .collect()
}

/// The longest of `times`.
fn longest(times: &[Duration]) -> Duration {
    times.iter().copied().max().unwrap()
}

/// What a step on a hung file may take beyond what the healthy one took: the loop makes no call on
/// the disk, so the two differ by the noise of a loaded machine.
fn within_noise(hung: Duration, healthy: Duration) -> bool {
    hung <= healthy * 3 + Duration::from_millis(300)
}

const NEXTS: [&str; 4] = ["NEXT", "NEXT", "NEXT", "NEXT"];

// Derivation: nothing hangs. The frames are written behind the loop, and when the session has
// closed every frame's two files are there with the hashes the manifest names.
// REQ: OA-REG-097
#[test]
fn the_frames_of_a_healthy_session_are_all_on_disk_when_it_has_closed() {
    let mut closing = session_after("archive-healthy", 0);
    timed(&mut closing, &NEXTS);
    let ended = close(closing);
    assert_eq!(ended.result, Ok(()));
    let manifest = ended.manifest().unwrap();
    for sequence in 1..=4 {
        for name in [
            format!("frame-{sequence:04}.txt"),
            format!("frame-{sequence:04}.ppm"),
        ] {
            assert!(ended.output.join(&name).is_file(), "{name}");
            assert!(manifest.contains(&name), "{name}: {manifest}");
        }
    }
    assert!(!manifest.contains("close_incomplete"), "{manifest}");
    assert!(!manifest.contains("not_written"), "{manifest}");
    assert!(ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the files of the frames do not answer, for ever. The loop's actions take what they
// take on a healthy disk, the frames are told as not written once the queue's bytes are spent,
// and the close ends within its limit naming the frame files and the items it did not write, with
// no completion marker.
// REQ: OA-REG-116
#[test]
fn frame_files_that_never_answer_do_not_slow_the_loop_and_the_close_names_them() {
    let mut healthy = session_after("archive-frames-ok", 0);
    let healthy_times = timed(&mut healthy, &NEXTS);
    drop(close(healthy));
    let mut closing = session_after("archive-frames-hung", 0);
    arm_stall(&closing.output, "archive-frame", FOREVER);
    let hung_times = timed(&mut closing, &NEXTS);
    assert!(
        within_noise(longest(&hung_times), longest(&healthy_times)),
        "healthy {healthy_times:?}, hung {hung_times:?}"
    );
    let ended = close(closing);
    assert_in_limit(&ended, "frame files");
    let error = ended.result.clone().unwrap_err();
    assert!(error.contains("frame files"), "{error}");
    let manifest = ended.manifest().unwrap();
    assert!(
        manifest.contains("close_incomplete\tframe files"),
        "{manifest}"
    );
    assert!(
        manifest.contains("archive_items_not_written\t"),
        "{manifest}"
    );
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the queue's bytes are spent while the frame files do not answer. A frame the queue
// cannot take is not written; its row says so, the loop tells it on a console row of the journal at
// the first, and the manifest states it. The loop's action takes what a healthy one does.
// REQ: OA-REG-116
#[test]
fn a_frame_the_queue_cannot_take_is_told_and_marked_and_costs_the_live_picture_nothing() {
    let mut closing = session_after("archive-frames-full", 0);
    arm_stall(&closing.output, "archive-frame", FOREVER);
    let picture = 21 * 1024 * 1024;
    for sequence in [9001, 9002, 9003] {
        assert!(closing
            .runner
            .archive
            .submit_frame(sequence, vec![0; 16], vec![0; picture]));
    }
    let times = timed(&mut closing, &["NEXT", "NEXT"]);
    assert!(longest(&times) < Duration::from_secs(2), "{times:?}");
    assert!(
        closing.runner.current_frame.is_some(),
        "the live frame is there"
    );
    let journal =
        String::from_utf8_lossy(operator_journal_bytes(&closing.runner.journal)).into_owned();
    assert!(
        journal.contains("FRAME FILES NOT WRITTEN; REPORT TO TECHNICIAN (1 SO FAR)"),
        "told once at the first"
    );
    assert!(
        journal.contains("FRAME FILES NOT WRITTEN; REPORT TO TECHNICIAN (2 SO FAR)"),
        "and again at the doubling: {journal}"
    );
    let ended = close(closing);
    let manifest = ended.manifest().unwrap();
    assert!(manifest.contains("\tfile_not_written\n"), "{manifest}");
    assert!(
        manifest.contains("frame_files_not_written\t2\t"),
        "{manifest}"
    );
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: `frames.log` does not answer. The frames the ring lets go are handed over without
// waiting; the close names the frames log as not answering.
// REQ: OA-REG-116
#[test]
fn a_frames_log_that_never_answers_does_not_slow_the_loop_and_the_close_names_it() {
    let mut closing = session_after("archive-frameslog-hung", 0);
    closing.runner.frames = crate::operator_frames::FrameRing::with_capacity(&closing.output, 1)
        .through(closing.runner.archive.clone());
    arm_stall(&closing.output, "archive-frames-log", FOREVER);
    let times = timed(&mut closing, &NEXTS);
    assert!(longest(&times) < Duration::from_secs(2), "{times:?}");
    let ended = close(closing);
    assert_in_limit(&ended, "frames log");
    let manifest = ended.manifest().unwrap();
    assert!(
        manifest.contains("close_incomplete\tframes log"),
        "{manifest}"
    );
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the journal's log does not answer. Rows go on being kept in the window, none is
// overwritten before it is on disk, the window fills, the entries that no longer fit are refused at
// the journal's limit and counted, and no call waits. The close names the journal's log, and
// `operator.tsv` holds every row, the first among them.
// REQ: OA-REG-116
#[test]
fn a_journal_log_that_never_answers_fills_the_window_refuses_entries_and_loses_no_row() {
    let mut closing = session_after("archive-journal-hung", 0);
    let mut journal = crate::operator_journal::OperatorJournal::with_window(8 * 1024);
    journal.spill_through(
        &closing
            .output
            .join(crate::operator_journal::JOURNAL_LOG_FILE),
        closing.runner.archive.clone(),
    );
    closing.runner.journal = journal;
    arm_stall(&closing.output, "archive-journal", FOREVER);
    run_line(&mut closing.runner, "NEXT");
    let first = String::from_utf8_lossy(operator_journal_bytes(&closing.runner.journal))
        .lines()
        .next()
        .unwrap()
        .to_owned();
    let mut slowest = Duration::ZERO;
    for n in 0..400 {
        let began = Instant::now();
        closing
            .runner
            .journal_event(format!("FILL\t{n}\t{}\n", "z".repeat(60)))
            .unwrap();
        slowest = slowest.max(began.elapsed());
    }
    assert!(slowest < Duration::from_millis(250), "{slowest:?}");
    assert!(
        closing.runner.limits.rows_dropped > 0,
        "the rows that no longer fit are counted"
    );
    assert!(
        closing.runner.entry_limit(false).is_some(),
        "an entry that would not fit is refused at the journal's limit"
    );
    let ended = close(closing);
    assert_in_limit(&ended, "journal log");
    let manifest = ended.manifest().unwrap();
    assert!(
        manifest.contains("close_incomplete\toperator journal log"),
        "{manifest}"
    );
    let kept =
        String::from_utf8(oa_sealed::read(ended.output.join("operator.tsv")).unwrap()).unwrap();
    assert!(
        kept.starts_with(&first),
        "the first row is still in the window"
    );
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the preferences' write does not answer. The sign-out takes effect and its row is
// shown at once; the write is handed over after; the close names the preferences file as not
// answering and the manifest says the write was not made.
// REQ: OA-FLT-066
#[test]
fn a_preference_write_that_never_answers_does_not_hold_the_sign_out_and_the_close_names_it() {
    let prefs = std::env::temp_dir().join(format!("oa-archive-op-prefs-{}", std::process::id()));
    let _ = fs::remove_file(&prefs);
    fs::write(&prefs, "controller ALPHA\nbrightness 80\n").unwrap();
    let (mut runner, output, log) = signin_runner("archive-prefs", &prefs);
    arm_stall(&output, "archive-preferences", FOREVER);
    run_line(&mut runner, "SIGNIN 1 ALPHA");
    settled(&mut runner);
    let began = Instant::now();
    run_line(&mut runner, "SIGNOUT 1");
    assert!(began.elapsed() < Duration::from_secs(2));
    assert_eq!(
        crate::runtime::regional_signin_holder(&runner.runtime, 1),
        None,
        "the sign-out took effect"
    );
    runner.close_limit = super::close_tests::LIMIT;
    let identity = CloseIdentity::new(&runner, [1; 32], [2; 32], [3; 32], [4; 32]);
    let began = Instant::now();
    let (_, result) = close_session(runner, Some(identity));
    assert!(began.elapsed() <= super::close_tests::LIMIT + super::close_tests::SLACK);
    assert!(result.unwrap_err().contains("preferences file"));
    let manifest =
        String::from_utf8(oa_sealed::read(output.join("manifest.tsv")).unwrap()).unwrap();
    assert!(
        manifest.contains("close_incomplete\tpreferences file"),
        "{manifest}"
    );
    assert_eq!(
        oa_sealed::read_to_string(&prefs).unwrap(),
        "controller ALPHA\nbrightness 80\n",
        "the file that was there is the file that is there"
    );
    let _ = fs::remove_file(&prefs);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_dir_all(output);
}

// Derivation: a preference write the disk refuses is told on a console row and in the manifest,
// with its reason; the sign-out is not undone.
// REQ: OA-FLT-066
#[test]
fn a_preference_write_the_disk_refuses_is_told_and_stated_in_the_manifest() {
    let prefs =
        std::env::temp_dir().join(format!("oa-archive-op-prefs-bad-{}", std::process::id()));
    let _ = fs::remove_file(&prefs);
    fs::write(&prefs, "controller ALPHA\nbrightness 80\n").unwrap();
    let (mut runner, output, log) = signin_runner("archive-prefs-bad", &prefs);
    // A directory where the new file would be written: it cannot be created.
    let mut beside = prefs.as_os_str().to_owned();
    beside.push(".new");
    fs::create_dir(&beside).unwrap();
    run_line(&mut runner, "SIGNIN 1 ALPHA");
    settled(&mut runner);
    run_line(&mut runner, "SIGNOUT 1");
    runner.archive_settled();
    runner.service().unwrap();
    let journal = String::from_utf8_lossy(operator_journal_bytes(&runner.journal)).into_owned();
    assert!(journal.contains("PREFERENCES NOT SAVED: "), "{journal}");
    let identity = CloseIdentity::new(&runner, [1; 32], [2; 32], [3; 32], [4; 32]);
    let (_, result) = close_session(runner, Some(identity));
    assert_eq!(result, Ok(()));
    let manifest =
        String::from_utf8(oa_sealed::read(output.join("manifest.tsv")).unwrap()).unwrap();
    assert!(
        manifest.contains("preferences_not_saved\t1\t"),
        "{manifest}"
    );
    let _ = fs::remove_dir(&beside);
    let _ = fs::remove_file(&prefs);
    let _ = fs::remove_file(&log);
    let _ = fs::remove_dir_all(output);
}

// Derivation: the journal's log is written and the disk answers. At the close the rows that went to
// the log are off the window, so the log followed by the window is the journal once, with no row
// twice and none missing; the manifest names the log.
// REQ: OA-REG-097
#[test]
fn a_healthy_close_leaves_each_journal_row_once_in_the_log_and_the_window() {
    let mut closing = session_after("archive-journal-ok", 0);
    let mut journal = crate::operator_journal::OperatorJournal::with_window(8 * 1024);
    journal.spill_through(
        &closing
            .output
            .join(crate::operator_journal::JOURNAL_LOG_FILE),
        closing.runner.archive.clone(),
    );
    closing.runner.journal = journal;
    let mut all = String::new();
    for n in 0..400 {
        let row = format!("FILL\t{n:04}\t{}\n", "z".repeat(60));
        closing.runner.journal_event(row.clone()).unwrap();
        all.push_str(&row);
        // A session's rows come far slower than a disk answers.
        closing.runner.archive_settled();
    }
    let ended = close(closing);
    assert_eq!(ended.result, Ok(()));
    let manifest = ended.manifest().unwrap();
    assert!(
        manifest.contains("operator_journal_log\toperator-journal.log\t"),
        "{manifest}"
    );
    let log = String::from_utf8(
        oa_sealed::read(ended.output.join(crate::operator_journal::JOURNAL_LOG_FILE)).unwrap(),
    )
    .unwrap();
    let window =
        String::from_utf8(oa_sealed::read(ended.output.join("operator.tsv")).unwrap()).unwrap();
    let kept = format!("{log}{window}");
    assert!(kept.starts_with(&all), "each row once, in order");
    assert_eq!(kept.matches("FILL\t0399\t").count(), 1);
    let _ = fs::remove_dir_all(&ended.output);
}
