//! The close of an operated session ends within one limit whatever file does not answer
//! (OA-REG-116). Each test runs the real session with a real input log, entry chain and refusal
//! record, arms a stall that does not end on one file (or on several), closes the session with
//! `close_session` and a limit of twelve seconds in place of the engine's seventy-five, and says what the
//! close took, what it told and what files it left.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::log_limit_tests::{logged_runner_after, logged_runner_sync, run_line};
use super::*;
use crate::step_io::arm_stall;
use std::time::Duration;

impl SessionRunner {
    /// The close of the log, with no limit but the ones its own waits have; the form the tests
    /// use. A session closes through [`close_session`].
    pub(super) fn finish_log(&mut self) -> Result<(), String> {
        let gate = CloseGate::unbounded();
        self.finish_log_gated(&gate)
    }
}

impl CloseGate {
    /// A gate that is never given up and has no deadline of its own, for a close driven directly.
    pub(super) fn unbounded() -> Self {
        let far = Instant::now()
            .checked_add(Duration::from_secs(3600))
            .unwrap_or_else(Instant::now);
        Self::new(Path::new(""), far)
    }
}

/// A call that does not return for as long as the process lives.
pub(super) const FOREVER: Duration = Duration::from_secs(24 * 3600);
/// The close's limit in these tests: 12 s. Its waits end at 8 s and the calls after them (the
/// processor report, the journal, the hashes) have the next 2 s, a sixth as in the engine: a
/// third of a second would be given up on a disk that other tests sync to at the same time (a
/// close given up at the processor report, seen once in thirty runs under load), and two seconds
/// is a hundred times what those calls take when the disk is free.
pub(super) const LIMIT: Duration = Duration::from_secs(12);
/// What a close may overrun its limit by on a loaded machine.
pub(super) const SLACK: Duration = Duration::from_secs(3);

/// A session that has an input log with its writer, an entry chain with a record, and a refusal
/// record, ready to close.
pub(super) struct Closing {
    pub(super) runner: SessionRunner,
    pub(super) output: PathBuf,
    pub(super) log: PathBuf,
}

pub(super) fn session(name: &str) -> Closing {
    session_after(name, 5)
}

/// As [`session`], with `nexts` frames stepped first (the recording holds four).
pub(super) fn session_after(name: &str, nexts: usize) -> Closing {
    let log = std::env::temp_dir().join(format!("oa-close-{name}-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_after(name, &log, true, false, nexts);
    // A session handed over before its first frame has no view to enter a command against.
    if nexts > 0 {
        run_line(&mut runner, "CA_GROUP 1 operate 60 ABC101,ABC102 EXERCISE");
        runner.actor = Some(1);
        assert!(runner
            .record_limit_refusal("A ROW THE CONSOLE REFUSED")
            .unwrap());
    }
    runner.close_limit = LIMIT;
    runner
        .log
        .as_mut()
        .unwrap()
        .set_writer_limit_for_test(Duration::from_millis(300));
    Closing {
        runner,
        output,
        log,
    }
}

/// What a close came to.
pub(super) struct Ended {
    pub(super) took: Duration,
    pub(super) result: Result<(), String>,
    pub(super) output: PathBuf,
}

impl Ended {
    pub(super) fn manifest(&self) -> Option<String> {
        oa_sealed::read(self.output.join("manifest.tsv"))
            .ok()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    pub(super) fn complete(&self) -> bool {
        self.output.join("COMPLETE").exists()
    }
}

pub(super) fn close(closing: Closing) -> Ended {
    let identity = CloseIdentity::new(&closing.runner, [1; 32], [2; 32], [3; 32], [4; 32]);
    let began = Instant::now();
    let (_, result) = close_session(closing.runner, Some(identity));
    let took = began.elapsed();
    let _ = fs::remove_file(&closing.log);
    Ended {
        took,
        result,
        output: closing.output,
    }
}

pub(super) fn assert_in_limit(ended: &Ended, what: &str) {
    assert!(
        ended.took <= LIMIT + SLACK,
        "{what}: the close took {:?}",
        ended.took
    );
}

// Derivation: nothing hangs. The close is the one that was, in the same order: the manifest names
// the files, the completion marker holds its hash, and nothing is said to be incomplete.
// REQ: OA-REG-116
#[test]
fn a_healthy_close_writes_the_whole_record_and_the_marker_and_is_incomplete_in_nothing() {
    let ended = close(session("healthy"));
    assert_eq!(ended.result, Ok(()));
    let manifest = ended.manifest().unwrap();
    assert!(!manifest.contains("close_incomplete"), "{manifest}");
    for key in [
        "OA_OPERATED_MANIFEST",
        "input_sha256",
        "model_sha256",
        "executable_sha256",
        "settings",
        "operator_journal",
        "processor_report",
        "script_sha256",
        "entry_audit",
        "refusal_audit",
    ] {
        assert!(
            manifest.lines().any(|line| line.starts_with(key)),
            "{key}: {manifest}"
        );
    }
    let marker =
        String::from_utf8(oa_sealed::read(ended.output.join("COMPLETE")).unwrap()).unwrap();
    assert_eq!(
        marker.trim(),
        oa_sha256::to_hex(&oa_sha256::sha256(manifest.as_bytes()))
    );
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the evidence file's close never returns. The log's own close gives it up at the
// close's waits, the manifest is written with the file named and the record stated incomplete, no
// completion marker is written, the exit is an error, and what was written stays.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_evidence_file_hung_for_ever_states_the_record_incomplete_and_writes_no_marker()
{
    let closing = session("evidence");
    arm_stall(
        &crate::input_log_file::evidence_path(&closing.log),
        "evidence-close",
        FOREVER,
    );
    let ended = close(closing);
    assert_in_limit(&ended, "evidence");
    let error = ended.result.clone().unwrap_err();
    assert!(error.contains("evidence file"), "{error}");
    let manifest = ended.manifest().unwrap();
    // The line says what did not answer and no time of a wait it did not make.
    assert!(
        manifest.contains("close_incomplete\tevidence file\tdid not answer\n"),
        "{manifest}"
    );
    // The log's stop is stated beside it, and its own file is there: that disk answers.
    assert!(manifest.contains("\ninput_log_stopped\t"), "{manifest}");
    assert!(!manifest.contains("input_log_stop_file"), "{manifest}");
    assert!(!ended.complete());
    assert!(ended.output.join("operator.tsv").exists());
    assert!(ended.output.join(ENTRY_AUDIT_FILE).exists());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the input log's sync never returns, from the third of the recording's four frames on.
// The writer is given up at its limit, by the log's own close or, when a command is still shown as
// recording, by the wait for it that comes first; the close goes on with the rest and ends inside
// its own limit. The last of the log is not known to be on disk, so the manifest names it and no
// completion marker is written.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn a_close_with_the_input_log_hung_for_ever_ends_inside_its_limit() {
    for recording in [false, true] {
        let mut closing = session_after(&format!("log-{recording}"), 2);
        let held = crate::step_io::arm_held_after(&closing.log, "input-log-sync", 0);
        run_line(&mut closing.runner, "NEXT");
        if recording {
            run_line(
                &mut closing.runner,
                "CA_GROUP 1 operate 60 ABC101,ABC102 EXERCISE",
            );
        }
        let ended = close(closing);
        assert!(held.held(), "the sync is the call that is held");
        assert_in_limit(&ended, "log");
        let error = ended.result.clone().unwrap_err();
        assert!(error.contains("input log"), "{recording}: {error}");
        let manifest = ended.manifest().unwrap();
        assert!(
            manifest.contains("close_incomplete\tinput log\tdid not answer\n"),
            "{recording}: {manifest}"
        );
        assert!(!ended.complete(), "{recording}");
        held.release();
        let _ = fs::remove_dir_all(&ended.output);
    }
}

// Derivation: the durable line's file never answers: it is named, and the record is incomplete.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_durable_line_file_hung_for_ever_names_the_file() {
    let closing = session("durable");
    arm_stall(
        &crate::input_log_file::durable_path(&closing.log),
        "durable-write",
        FOREVER,
    );
    let ended = close(closing);
    assert_in_limit(&ended, "durable");
    let error = ended.result.clone().unwrap_err();
    assert!(
        error.contains("durable line file"),
        "{error} (the close took {:?})",
        ended.took
    );
    assert!(ended
        .manifest()
        .unwrap()
        .contains("close_incomplete\tdurable line file"));
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the refusal record's thread is in a write that never returns. The close waits for it
// at most what is left of the close's waits, counts the record lost, and names the file.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_refusal_record_hung_for_ever_names_it_and_counts_the_loss() {
    let log = std::env::temp_dir().join(format!("oa-close-refusal-{}.oalog", std::process::id()));
    let (mut runner, output) = logged_runner_sync("refusal", &log, true, false);
    arm_stall(
        &std::path::absolute(output.join(REFUSAL_AUDIT_FILE)).unwrap(),
        "audit-write",
        FOREVER,
    );
    runner.actor = Some(1);
    assert!(runner
        .record_limit_refusal("A ROW THE CONSOLE REFUSED")
        .unwrap());
    runner.close_limit = LIMIT;
    let ended = close(Closing {
        runner,
        output,
        log,
    });
    assert_in_limit(&ended, "refusal");
    assert!(ended.result.clone().unwrap_err().contains("refusal record"));
    let manifest = ended.manifest().unwrap();
    assert!(
        manifest.contains("close_incomplete\trefusal record"),
        "{manifest}"
    );
    assert!(manifest.contains("refusal_audit_lost\t1"), "{manifest}");
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: each file the close itself reads or writes after the waits is hung in turn at the
// call that names it. The close that is behind it at its limit less the manifest's reserve is
// given up, the manifest states the record incomplete with the call it was at, and nothing is
// written after it: no marker, and nothing the left-behind thread writes late.
// REQ: OA-REG-116
#[test]
fn a_close_with_any_file_it_writes_or_hashes_hung_for_ever_states_the_record_incomplete() {
    for step in [
        "close-processor report",
        "close-operator journal",
        "close-entry chain",
        "close-entry chain hash",
        "close-refusal record hash",
        "close-input log hash",
        "close-frames",
    ] {
        let closing = session(&step.replace(' ', "-"));
        arm_stall(&closing.output, step, FOREVER);
        let ended = close(closing);
        assert_in_limit(&ended, step);
        let called = step.trim_start_matches("close-");
        let error = ended.result.clone().unwrap_err();
        assert!(error.contains(called), "{step}: {error}");
        let manifest = ended.manifest().unwrap();
        assert!(
            manifest.contains(&format!("close_incomplete\t{called}\t")),
            "{step}: {manifest}"
        );
        assert!(!ended.complete(), "{step}");
        // The thread left behind is still asleep in its call: nothing more is written by it.
        std::thread::sleep(Duration::from_millis(200));
        assert!(!ended.complete(), "{step}");
        let _ = fs::remove_dir_all(&ended.output);
    }
}

// Derivation: the manifest itself never returns from its write. The close cannot state anything
// in a file that does not answer: it ends at its limit, the terminal says so, and the exit is an
// error; no marker.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_manifest_hung_for_ever_ends_at_its_limit_with_an_error() {
    let closing = session("manifest");
    arm_stall(&closing.output, "close-manifest", FOREVER);
    let ended = close(closing);
    assert!(
        ended.took >= LIMIT - Duration::from_millis(200),
        "{:?}",
        ended.took
    );
    assert_in_limit(&ended, "manifest");
    let error = ended.result.clone().unwrap_err();
    assert!(error.contains("manifest did not finish"), "{error}");
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: every file at once: the evidence, the durable line, the entry chain's hash, the
// refusal record's hash, the journal and the frames. Their waits do not add: one limit for all.
// REQ: OA-REG-116
#[test]
fn a_close_with_every_file_hung_for_ever_ends_at_one_limit_not_at_their_sum() {
    let closing = session("together");
    arm_stall(
        &crate::input_log_file::evidence_path(&closing.log),
        "evidence-close",
        FOREVER,
    );
    arm_stall(
        &crate::input_log_file::durable_path(&closing.log),
        "durable-write",
        FOREVER,
    );
    for step in [
        "close-operator journal",
        "close-entry chain hash",
        "close-refusal record hash",
        "close-frames",
    ] {
        arm_stall(&closing.output, step, FOREVER);
    }
    let ended = close(closing);
    assert_in_limit(&ended, "together");
    assert!(ended.result.clone().unwrap_err().contains("did not"));
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

/// A session with `frames` frames stepped, the writer of the archive held for `stall` at its first
/// frame, closed as a session that ended in an error closes: with no identity.
fn error_exit(name: &str, frames: usize, stall: Duration, limit: Duration) -> (Ended, Duration) {
    error_exit_with(name, frames, stall, limit, |_| ())
}

/// As [`error_exit`], with `prepare` run on the output directory before the frames.
fn error_exit_with(
    name: &str,
    frames: usize,
    stall: Duration,
    limit: Duration,
    prepare: impl FnOnce(&Path),
) -> (Ended, Duration) {
    let mut closing = session_after(name, 0);
    prepare(&closing.output);
    arm_stall(&closing.output, "archive-frame", stall);
    for _ in 0..frames {
        run_line(&mut closing.runner, "NEXT");
    }
    closing.runner.close_limit = limit;
    let began = Instant::now();
    let (_, result) = close_session(closing.runner, None);
    let took = began.elapsed();
    let _ = fs::remove_file(&closing.log);
    (
        Ended {
            took,
            result,
            output: closing.output,
        },
        took,
    )
}

// Derivation: a session ends in an error with frames still queued behind a writer that is slow (one
// second, in a close that has thirty). The close of an error is the close of the entries, the log
// and the archive: every frame's files and the journal are on disk when it returns, and there is no
// manifest. The writer is waited for by a bound of ten seconds, ten times the stall.
// REQ: OA-REG-116
#[test]
fn a_session_that_ends_in_an_error_has_its_queued_frames_and_its_journal_on_disk_after_the_exit() {
    let (ended, _) = error_exit(
        "error-slow",
        4,
        Duration::from_secs(1),
        Duration::from_secs(30),
    );
    assert_eq!(ended.result, Ok(()));
    for sequence in 1..=4 {
        for name in [
            format!("frame-{sequence:04}.txt"),
            format!("frame-{sequence:04}.ppm"),
        ] {
            assert!(ended.output.join(&name).is_file(), "{name}");
        }
    }
    assert!(ended.output.join("operator.tsv").is_file());
    assert!(!ended.output.join("manifest.tsv").exists());
    assert!(!ended.complete());
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the same exit with the frame files hung for good. The close ends inside its limit
// (a day against three seconds), the journal is written all the same, and the result says what the
// close left out: the file that did not answer, and the items the archive writer did not write
// (the four frames, two files each, are queued behind the one that hangs, so at least one is
// unwritten). The terminal line is the same function's as the close of a session that names itself
// (`say_close_left_out`).
// REQ: OA-REG-116
#[test]
fn a_session_that_ends_in_an_error_with_its_frame_files_hung_for_ever_ends_within_the_limit() {
    let (ended, took) = error_exit("error-hung", 4, FOREVER, LIMIT);
    assert!(took <= LIMIT + SLACK, "{took:?}");
    assert!(ended.output.join("operator.tsv").is_file());
    assert!(!ended.output.join("manifest.tsv").exists());
    let error = ended.result.clone().unwrap_err();
    assert!(error.starts_with("the close is incomplete: "), "{error}");
    assert!(error.contains(" did not answer"), "{error}");
    assert!(error.contains("archive items not written"), "{error}");
    assert!(error.ends_with("; REPORT TO TECHNICIAN"), "{error}");
    assert!(!error.contains("operator.tsv was not written"), "{error}");
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the journal cannot be written (a file of that name is there already, which the
// create-new write refuses). The close of an error says so in its result, with nothing else
// left out, and the log's own error is not replaced by it: a log that cannot be closed gives its
// error first and the journal's after.
// REQ: OA-REG-116
#[test]
fn a_session_that_ends_in_an_error_says_when_operator_tsv_could_not_be_written() {
    let (ended, _) = error_exit_with(
        "error-journal",
        2,
        Duration::ZERO,
        Duration::from_secs(30),
        |output| fs::write(output.join("operator.tsv"), b"in the way").unwrap(),
    );
    let error = ended.result.clone().unwrap_err();
    assert!(error.contains("operator.tsv was not written"), "{error}");
    assert!(!error.contains(" did not answer"), "{error}");
    assert_eq!(
        oa_sealed::read(ended.output.join("operator.tsv")).unwrap(),
        b"in the way"
    );
    let _ = fs::remove_dir_all(&ended.output);
}

// Derivation: the log's error and the records' are both kept, the log's first (an error said
// twice is said once), and the session's own error stays first of all in `with_close_result`.
// REQ: OA-REG-116
#[test]
fn the_errors_of_a_close_are_all_kept_and_the_sessions_own_stays_first() {
    assert_eq!(
        all_errors([Err("the log".to_owned()), Err("the records".to_owned())]),
        Err("the log; the records".to_owned())
    );
    assert_eq!(
        all_errors([Ok(()), Err("the records".to_owned())]),
        Err("the records".to_owned())
    );
    assert_eq!(
        all_errors([Err("given up".to_owned()), Err("given up".to_owned())]),
        Err("given up".to_owned())
    );
    assert_eq!(all_errors([Ok(()), Ok(())]), Ok(()));
    let said = with_close_result(
        "the script failed".into(),
        (
            None,
            Err("the close is incomplete: x did not answer".into()),
        ),
    );
    assert_eq!(
        said,
        "the script failed; the close of its files: the close is incomplete: x did not answer"
    );
    assert_eq!(
        with_close_result("the script failed".into(), (None, Ok(()))),
        "the script failed"
    );
}

// Derivation: the manifest names the input log with its length and the hash of its ends, so that a manifest and a log can be
// told to belong to one another. The log of a session that closed whole is read as closed normally
// beside its manifest; the log of one that did not, is not; and bytes that are not the log the
// manifest names make the manifest another session's, which says nothing of it.
// REQ: OA-REG-116
#[test]
fn the_manifest_names_the_log_and_its_hash_and_closed_normally_reads_it_only_for_that_log() {
    let name_of = |log: &Path| crate::operator::log_file_name(log);
    let whole = session("named");
    let log = whole.log.clone();
    let output = whole.output.clone();
    let identity = CloseIdentity::new(&whole.runner, [1; 32], [2; 32], [3; 32], [4; 32]);
    let (_, result) = close_session(whole.runner, Some(identity));
    assert_eq!(result, Ok(()));
    let manifest =
        String::from_utf8(oa_sealed::read(output.join("manifest.tsv")).unwrap()).unwrap();
    let bytes = oa_sealed::read(&log).unwrap();
    let line = format!(
        "input_log\t{}\t{}\t{}\n",
        name_of(&log),
        bytes.len(),
        oa_sha256::to_hex(&oa_sha256::sha256(&bytes))
    );
    assert!(manifest.contains(&line), "{line}: {manifest}");
    let beside = output.join(name_of(&log));
    fs::write(&beside, oa_sealed::read(&log).unwrap()).unwrap();
    fs::write(
        crate::input_log_file::durable_path(&beside),
        oa_sealed::read(crate::input_log_file::durable_path(&log)).unwrap(),
    )
    .unwrap();
    assert!(crate::cli::closed_normally(&beside));
    // The same manifest, a log of other bytes: another session's manifest, so the durable line
    // decides.
    fs::remove_file(output.join("COMPLETE")).unwrap();
    assert!(!crate::cli::closed_normally(&beside), "this log, no marker");
    let mut other = bytes.clone();
    other.push(b'x');
    fs::write(&beside, other).unwrap();
    assert!(
        crate::cli::closed_normally(&beside),
        "bytes the manifest does not name"
    );
    let _ = fs::remove_file(&log);
    let _ = fs::remove_dir_all(&output);
}

// Derivation: a close given up writes a manifest that names the log without its hash, says what
// did not answer and how long the close had run, and not a wait that was not made.
// REQ: OA-REG-116
#[test]
fn a_close_given_up_says_how_long_it_ran_and_not_a_wait_it_did_not_make() {
    let closing = session("said");
    arm_stall(&closing.output, "close-entry chain hash", FOREVER);
    let log = closing.log.clone();
    let ended = close(closing);
    let manifest = ended.manifest().unwrap();
    assert!(
        manifest.contains(&format!(
            "input_log\t{}\t-\t-\n",
            crate::operator::log_file_name(&log)
        )),
        "{manifest}"
    );
    let line = manifest
        .lines()
        .find(|line| line.starts_with("close_incomplete\t"))
        .unwrap();
    assert!(
        line.starts_with(
            "close_incomplete\tentry chain hash\tdid not answer; the close was given up after "
        ),
        "{line}"
    );
    assert!(!line.contains("within"), "{line}");
    let error = ended.result.clone().unwrap_err();
    assert!(error.contains("was given up after"), "{error}");
    let _ = fs::remove_dir_all(&ended.output);
}
