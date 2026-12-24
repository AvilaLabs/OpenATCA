//! What a session whose input log stops in mid-session leaves on disk (OA-REG-078, OA-REG-116):
//! the console's own session, on real files in its own output directory, closed by its close or
//! dropped as a killed process drops it, then read by the replay, with and without the evidence
//! check, and by the bundle.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::log_limit_tests::{accept_controls, accepting_runtime, run_line, SQUARE};
use super::loop_tests::{entry_line, nothing_waits};
use super::*;
use crate::step_io::arm_held_after;
use std::time::Duration;

/// How long anything these tests wait for may take on a loaded machine.
const WAIT: Duration = Duration::from_secs(30);

/// Seconds of the recording stepped before the log stops, and in all at a second each.
const BEFORE: u64 = 6;
const SECONDS: u64 = 10;
/// Steps of a minute after them: an hour of the session.
const MINUTES: u64 = 60;

/// Two aircraft for [`SECONDS`] seconds and then once a minute for an hour. With `pair` the second is
/// a flight of its own as well, so that a command can name the two.
fn recording(pair: bool) -> String {
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv");
    let source = String::from_utf8(oa_sealed::read(example).unwrap()).unwrap();
    let mut text: String = source
        .lines()
        .filter(|line| !line.contains("\tCOMMAND\t"))
        .filter(|line| {
            line.split('\t')
                .nth(1)
                .and_then(|ns| ns.parse::<u64>().ok())
                .is_none_or(|ns| ns <= 2_000_000_000)
        })
        .map(|line| format!("{line}\n"))
        .collect();
    let second = if pair { "\tCALLSIGN\tABC102" } else { "" };
    let minutes = (1..=MINUTES).map(|m| SECONDS + m * 60);
    for (at, now) in (3..=SECONDS).chain(minutes).enumerate() {
        let (ns, at) = (now * 1_000_000_000, i64::try_from(at).unwrap());
        for (flight, west, speed, callsign) in [
            (1, -870_000_000 + 12_000 * at, 100_000, "\tCALLSIGN\tABC101"),
            (2, -869_900_000 - 12_000 * at, -100_000, second),
        ] {
            text.push_str(&format!(
                "v1\t{ns}\t{ns}\t{}\tSURVEILLANCE\t0000000000000000000000000000000{flight}\tABC10{flight}\tZAU1\tPOS\t410000000\t{west}\t10000\t{speed}\t0\t0{callsign}\n",
                100 + 2 * at + flight
            ));
        }
        if pair && at == 0 {
            text.push_str(&format!("v1\t{ns}\t{ns}\t20\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tIDENTITY\tABC102\tKAAA\tKBBB\n"));
        }
    }
    text
}

/// A console session with its log in its own output directory, as the device session has it, and
/// its entries deferred, stepped [`BEFORE`] seconds.
struct Session {
    runner: SessionRunner,
    output: PathBuf,
    log: PathBuf,
    /// Whether it takes control commands (see [`accept_controls`]).
    controls: bool,
}

fn session(name: &str) -> Session {
    session_with(name, false)
}

/// As [`session`], one that takes control commands.
fn session_with_controls(name: &str) -> Session {
    session_with(name, true)
}

fn session_with(name: &str, controls: bool) -> Session {
    let output = std::env::temp_dir().join(format!("oa-stopped-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&output);
    let log = output.join(DEVICE_LOG_FILE);
    let batches = parse_recording(recording(controls).as_bytes()).unwrap();
    let source = crate::cli::ModelSource::Synthetic;
    let (mut runner, _, _) = init_runner(&output, &source, batches, Some(&log)).unwrap();
    if controls {
        accept_controls(&mut runner, &log);
    }
    run_line(&mut runner, "NEXT");
    run_line(&mut runner, "NEXT");
    run_line(&mut runner, "SELECT ABC101");
    run_line(&mut runner, "ACTOR 1");
    runner.input(&LogInput::DeferEntries).unwrap();
    for _ in 2..BEFORE {
        run_line(&mut runner, "NEXT");
    }
    Session {
        runner,
        output,
        log,
        controls,
    }
}

/// What a session left, with the text of its files.
struct Left {
    output: PathBuf,
    log: PathBuf,
    controls: bool,
}

impl Session {
    fn next(&mut self, n: u64) {
        for _ in 0..n {
            run_line(&mut self.runner, "NEXT");
        }
    }

    /// The log stops, as a disk that is too slow stops it.
    fn stop(&mut self) {
        let log = self.runner.log.as_mut().unwrap();
        log.stop_for_test("the disk did not answer: ten seconds are waiting behind its sync");
    }

    /// Lets the loop pass until `done` or the time is well past.
    fn pass_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let began = Instant::now();
        while !done(self) {
            assert!(began.elapsed() < WAIT, "waited for {what}");
            self.runner.service().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether the entry chain's file holds `text`.
    fn chain_says(&self, text: &str) -> bool {
        oa_sealed::read(self.output.join(ENTRY_AUDIT_FILE))
            .is_ok_and(|bytes| bytes.windows(text.len()).any(|at| at == text.as_bytes()))
    }

    /// The command that reaches [`close_session`] at its QUIT.
    fn quit(self) -> (Left, Result<(), String>) {
        let identity = CloseIdentity::new(&self.runner, [1; 32], [2; 32], [3; 32], [4; 32]);
        let (_, result) = close_session(self.runner, Some(identity));
        let left = Left {
            output: self.output,
            log: self.log,
            controls: self.controls,
        };
        (left, result)
    }

    /// The process ends with nothing closed: what its files hold is what the system was handed.
    fn killed(self) -> Left {
        std::mem::forget(self.runner);
        Left {
            output: self.output,
            log: self.log,
            controls: self.controls,
        }
    }
}

impl Left {
    fn text(&self, name: &str) -> Option<String> {
        oa_sealed::read(self.output.join(name))
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The replay of the log, with the evidence check or without it.
    fn replay(&self, check: bool) -> Result<String, String> {
        let evidence = crate::input_log_file::evidence_path(&self.log);
        if self.controls {
            return crate::cli::replay_given_log(
                accepting_runtime(),
                &self.log,
                &crate::cli::MsawSource::Disabled,
                check.then_some(evidence.as_path()),
            );
        }
        replay_input_log(
            &self.log,
            &crate::cli::ModelSource::Synthetic,
            check.then_some(evidence.as_path()),
        )
    }

    /// Both replays, neither an error, each of which says that the log stopped in the second
    /// `stopped` and that it vouches for the session to there.
    fn replays(&self, stopped: u64) -> [String; 2] {
        [false, true].map(|check| {
            let text = match self.replay(check) {
                Ok(text) => text,
                Err(error) => panic!("check {check}: the replay is an error: {error}"),
            };
            assert!(
                text.contains(&format!("INPUT LOG STOPPED AT 00:00:0{stopped} ")),
                "check {check}: {text}"
            );
            let vouches = format!(
                "THIS REPLAY VOUCHES FOR THE SESSION TO 00:00:0{stopped} AND FOR NOTHING AFTER IT"
            );
            assert!(text.ends_with(&vouches), "check {check}: {text}");
            // It says what is written and concludes nothing of a command from it.
            assert!(!text.contains("it took effect,"), "{text}");
            assert!(!text.contains("the session ended first"), "{text}");
            text
        })
    }

    /// The bundle of a run whose log stopped is refused, and says why.
    fn assert_no_bundle(&self) {
        crate::bundle::write_run_files(&self.output, crate::scale_load::LoadVariant::Dense, false)
            .unwrap();
        let refused = crate::bundle::export(&self.output, &self.output.join("bundle")).unwrap_err();
        assert!(refused.contains("the run's log stopped"), "{refused}");
    }

    /// The session closed in order with a partial log: its manifest and its marker say so.
    fn assert_closed_partial(&self, unlogged: bool) {
        let manifest = self.text("manifest.tsv").unwrap();
        let line = manifest
            .lines()
            .find(|line| line.starts_with("input_log_stopped\t"))
            .unwrap_or_else(|| panic!("the manifest names no stop: {manifest}"));
        let cells: Vec<&str> = line.split('\t').collect();
        // The records kept, the inputs not logged, the last second on disk, the second of the stop.
        assert!(cells[1].parse::<u64>().unwrap() > 0, "{line}");
        assert_eq!(cells[2].parse::<u64>().unwrap() > 0, unlogged, "{line}");
        assert!(cells[5].starts_with("00:00:0"), "{line}");
        assert_eq!(cells[6], format!("00:00:0{BEFORE}"), "{line}");
        assert!(cells[7].contains("the disk did not answer"), "{line}");
        assert!(
            self.text("COMPLETE").is_none(),
            "a partial log is not a complete record"
        );
        let marker = self.text("CLOSED_LOG_PARTIAL").unwrap();
        let hash = oa_sha256::to_hex(&oa_sha256::sha256(manifest.as_bytes()));
        assert_eq!(marker, format!("{hash}\n{line}\n"));
    }
}

impl Drop for Left {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.output);
    }
}

// Derivation: the log stops after the sixth second, the session goes on for four more and closes in
// order. The record of the session is a part of it and everything that is left says so: the
// manifest, with the records kept, the inputs not logged, the last second on disk and the reason;
// a marker that is not COMPLETE; the replay, with and without the evidence check, which matches as
// far as it goes and vouches to the sixth second; and the bundle, which is refused.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn a_log_that_stopped_in_mid_session_is_not_closed_as_complete_and_every_reader_says_so() {
    let mut session = session("quit");
    session.stop();
    session.next(SECONDS - BEFORE);
    let (left, result) = session.quit();
    assert_eq!(result, Ok(()));
    left.assert_closed_partial(true);
    for text in left.replays(BEFORE) {
        assert!(text.contains("inputs after them not logged"), "{text}");
    }
    left.assert_no_bundle();
}

// Derivation: the same with the log's writer in a call that does not return, which is given up at
// its limit: the stop is the log's own.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn a_log_whose_writer_was_given_up_in_mid_session_is_not_closed_as_complete() {
    let mut session = session("hung");
    let log = session.runner.log.as_mut().unwrap();
    log.set_writer_limit_for_test(Duration::from_millis(300));
    let held = arm_held_after(&session.log, "input-log-sync", 0);
    session.next(1);
    let began = Instant::now();
    while !held.held() {
        assert!(began.elapsed() < WAIT, "the sync is held");
        std::thread::sleep(Duration::from_millis(5));
    }
    // The picture goes on, and the log behind it to its bound: ten steps behind the one that is
    // held. The next stops it.
    std::thread::sleep(Duration::from_millis(400));
    session.next(14);
    let (left, result) = session.quit();
    held.release();
    assert_eq!(result, Ok(()));
    let manifest = left.text("manifest.tsv").unwrap();
    assert!(manifest.contains("\ninput_log_stopped\t"), "{manifest}");
    assert!(left.text("COMPLETE").is_none());
    assert!(left.text("CLOSED_LOG_PARTIAL").is_some());
    left.assert_no_bundle();
}

/// An entry admitted in the log's last second, whose record the writer is held at.
fn entry_held_at_its_record(name: &str) -> (Session, crate::step_io::Release) {
    let mut session = session(name);
    let held = arm_held_after(&session.output, "audit-write", 0);
    run_line(&mut session.runner, "SELECT ABC101");
    run_line(&mut session.runner, entry_line(0));
    session.next(1);
    let began = Instant::now();
    while !held.held() {
        assert!(began.elapsed() < WAIT, "the record's write is held");
        std::thread::sleep(Duration::from_millis(5));
    }
    (session, held)
}

/// The same with the log stopped before the record is known, so that the log has the entry and
/// nothing of what it came to.
fn entry_across_the_stop(name: &str) -> (Session, crate::step_io::Release) {
    let (mut session, held) = entry_held_at_its_record(name);
    session.stop();
    (session, held)
}

/// The line of the replay that is about the one entry of the session.
fn entry_of(text: &str) -> &str {
    line_of(text, "flight entry")
}

/// The one line of the replay about a command whose text has `words`.
fn line_of<'a>(text: &'a str, words: &str) -> &'a str {
    let mut lines = text
        .lines()
        .filter(|line| line.starts_with("outcome_not_logged\t") && line.contains(words));
    match (lines.next(), lines.next()) {
        (Some(line), None) => line,
        (first, second) => panic!("one line about {words}: {first:?} {second:?} in {text}"),
    }
}

/// What the replay says where the chain has a record of a command and no refusal, of a log that
/// stopped in the second after [`BEFORE`].
fn not_known(record: u64) -> String {
    let stopped = BEFORE + 1;
    format!(
        "recorded as {record}, no refusal on the chain; whether it took effect is not known: the log had stopped at 00:00:0{stopped}"
    )
}

/// What it adds of a session that was killed.
const NO_MANIFEST: &str = ", no manifest of the session's close is beside it";

// Derivation: the entry took effect after the log had stopped, and the session closed in order. Its
// record is on the chain and no refusal is. The replay says that and that it does not know the
// outcome, although nothing was lost: a refusal can be missing for a reason it cannot see.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn an_entry_applied_after_the_stop_is_recorded_and_its_outcome_is_not_known() {
    let (mut session, held) = entry_across_the_stop("applied");
    held.release();
    session.pass_until("the entry", |s| nothing_waits(&s.runner));
    session.next(1);
    let (left, result) = session.quit();
    assert_eq!(result, Ok(()));
    // The count of losses no chain could take is one for the process, and the tests beside this one
    // may have raised it: the manifest is read without it, and then with it.
    let manifest: String = left
        .text("manifest.tsv")
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("entry_audit_uncounted\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(left.output.join("manifest.tsv"), &manifest).unwrap();
    for text in left.replays(BEFORE + 1) {
        let line = entry_of(&text);
        assert!(line.starts_with("outcome_not_logged\t3\t"), "{line}");
        assert!(line.ends_with(&not_known(3)), "{line}");
    }
    left.assert_no_bundle();
    // A refusal may be among entries that were lost, and the replay says that some were.
    let lost = format!("{manifest}entry_audit_uncounted\t1\n");
    fs::write(left.output.join("manifest.tsv"), lost).unwrap();
    for text in left.replays(BEFORE + 1) {
        let line = entry_of(&text);
        let lost = format!("{}, entries were lost from the chain", not_known(3));
        assert!(line.ends_with(&lost), "{line}");
    }
}

// Derivation: the flush of the entry's record is in the log and its sync is held, so the entry has
// not taken effect when the log stops: the log has the entry as recorded and nothing of what it came
// to. It took effect after, and the chain has nothing past the log. The record is found on the chain
// from the command, since the row it was queued as is gone from the log's table.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn an_entry_recorded_in_the_log_and_applied_after_the_stop_has_an_outcome_that_was_not_logged() {
    let (mut session, record) = entry_held_at_its_record("flushed");
    // The writer is past the step's own sync, so the next is the flush's.
    let held = arm_held_after(&session.log, "input-log-sync", 0);
    record.release();
    session.pass_until("the flush's sync", |_| held.held());
    session.stop();
    held.release();
    session.pass_until("the entry", |s| nothing_waits(&s.runner));
    let left = session.killed();
    for text in left.replays(BEFORE + 1) {
        let line = entry_of(&text);
        assert!(line.starts_with("outcome_not_logged\t3\t"), "{line}");
        let said = format!("{}{NO_MANIFEST}", not_known(3));
        assert!(line.ends_with(&said), "{line}");
        assert!(!text.contains("entry_chain_after_log"), "{text}");
    }
}

// Derivation: a take whose time ran out has its record queued with no one waiting for it, and the
// log stops before the record is on the chain. It has its outcome already and is of no command that
// waits, so the replay has no line for it. The same take entered again and sent does wait: its line
// is of its own record, and the record of the expired one, of the same position and flight, is not
// taken for a second record of it nor for its refusal.
// REQ: OA-REG-116, OA-AUDIT-018
#[test]
fn an_expired_take_whose_record_waits_at_the_stop_is_not_a_command_with_no_outcome() {
    let mut session = session("expired-take");
    run_line(&mut session.runner, "SELECT ABC101");
    run_line(&mut session.runner, "HO_OFFER 2");
    session.next(1);
    session.pass_until("the offer", |s| nothing_waits(&s.runner));
    run_line(&mut session.runner, "SELECT ABC101");
    run_line(&mut session.runner, "ACTOR 2");
    // Its record is on the chain, and the log says so, before the next is held: the count of records
    // after the log's end is of those that follow.
    session.pass_until("the position's record", |s| {
        s.chain_says("from\tunit 1\n") && nothing_waits(&s.runner)
    });
    let mut at = |millis: u64, line: &str| {
        let stamp = ClockStamp {
            wall_ms: 1_000,
            monotonic_ns: millis * 1_000_000,
        };
        let action = parse_action(line).unwrap();
        assert!(!session.runner.action(action, stamp).unwrap());
    };
    at(0, "HO_TAKE 2");
    let held = arm_held_after(&session.output, "audit-write", 0);
    at(6_000, "ENTER");
    at(6_100, "HO_TAKE 2");
    at(6_200, "ENTER");
    at(7_000, "NEXT");
    session.pass_until("the expired take's write", |_| held.held());
    session.stop();
    held.release();
    session.pass_until("the second take", |s| nothing_waits(&s.runner));
    assert!(session.chain_says("result\tEXPIRED"));
    let (left, result) = session.quit();
    assert_eq!(result, Ok(()));
    for text in left.replays(BEFORE + 2) {
        // The start is record 1, the offer 3, the expired take 5 and the take that was sent 6; 2 and 4
        // are the position selected before each.
        let line = line_of(&text, "");
        assert!(line.starts_with("outcome_not_logged\t6\t"), "{line}");
        assert!(line.contains("TakeHandoff"), "{line}");
        assert!(
            line.contains("\trecorded as 6, no refusal on the chain; "),
            "{line}"
        );
        // The expired take, the take that was sent and the end of the session.
        assert!(text.contains("\nentry_chain_after_log\t3\t"), "{text}");
    }
}

// Derivation: the entry's record was not on disk in its time, so the entry was refused, after the
// log had stopped. The record and, behind it, its refusal are on the chain: the replay says that it
// was refused and why.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn an_entry_refused_after_the_stop_is_told_from_the_entry_chain() {
    let (mut session, held) = entry_across_the_stop("refused");
    let log = session.runner.log.as_mut().unwrap();
    log.set_entry_limit_for_test(Duration::from_millis(50));
    std::thread::sleep(Duration::from_millis(60));
    session.pass_until("the refusal", |s| s.runner.waiting_entries.is_empty());
    held.release();
    session.pass_until("the refusal's record", |s| s.chain_says("REFUSED: "));
    let (left, result) = session.quit();
    assert_eq!(result, Ok(()));
    for text in left.replays(BEFORE + 1) {
        let line = entry_of(&text);
        assert!(line.starts_with("outcome_not_logged\t3\t"), "{line}");
        assert!(
            line.contains("\trecorded as 3 and refused as 4: "),
            "{line}"
        );
        assert!(line.contains("not recorded"), "{line}");
    }
}

// Derivation: the process is killed an hour of the session's time after its log stopped: nothing was
// closed, so there is no manifest and no marker, the evidence that was in the process's buffer is
// lost, and the inputs since were never counted. The file beside the log says that it stopped, and
// when; the replay matches as far as the evidence goes and vouches to that second; the restart is
// told, and so is whoever makes a bundle of the run.
// REQ: OA-REG-078, OA-REG-109
#[test]
fn a_process_killed_an_hour_after_its_log_stopped_leaves_a_trace_that_every_reader_reads() {
    let mut session = session("killed");
    session.stop();
    session.next(SECONDS - BEFORE + MINUTES);
    let clock = crate::runtime::regional_clock_ns(&session.runner.runtime);
    let hour = i64::try_from(SECONDS + MINUTES * 60).unwrap() * 1_000_000_000;
    assert_eq!(clock, Some(hour), "an hour later");
    let left = session.killed();
    assert!(left.text("manifest.tsv").is_none());
    for text in left.replays(BEFORE) {
        assert!(
            text.contains("were not logged and were not counted"),
            "{text}"
        );
    }
    let stop_file = left.text("session.oalog.stopped").unwrap();
    assert!(stop_file.contains("the disk did not answer"), "{stop_file}");
    left.assert_no_bundle();
}

// Derivation: the same with an entry across the stop. The chain goes on past the log and has no
// refusal of it, and nothing says that the session closed, so what the replay can say is that. The
// chain has two records past the log: the entry's, and the engine's own at the next step, a minute on.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn an_entry_across_the_stop_of_a_killed_session_has_an_outcome_that_was_not_logged() {
    let (mut session, held) = entry_across_the_stop("killed-entry");
    held.release();
    session.pass_until("the entry", |s| nothing_waits(&s.runner));
    session.next(MINUTES);
    let left = session.killed();
    for text in left.replays(BEFORE + 1) {
        let line = entry_of(&text);
        assert!(line.starts_with("outcome_not_logged\t3\t"), "{line}");
        let said = format!("{}{NO_MANIFEST}", not_known(3));
        assert!(line.ends_with(&said), "{line}");
        assert!(
            text.contains("\nentry_chain_after_log\t2\t00:01:10\n"),
            "{text}"
        );
    }
}

// Derivation: the file beside the log cannot be made (a folder has its name), so the journal, which
// has the stop, goes to the disk at once and not when it is full: the process killed after it leaves
// the stop there, and the replay and the bundle read it.
// REQ: OA-REG-078
#[test]
fn a_stop_whose_file_cannot_be_written_is_on_the_disk_in_the_journal() {
    let mut session = session("journal");
    fs::create_dir(session.output.join("session.oalog.stopped")).unwrap();
    session.stop();
    session.next(1);
    let journal = session
        .output
        .join(crate::operator_journal::JOURNAL_LOG_FILE);
    let began = Instant::now();
    let says = || {
        oa_sealed::read(&journal).is_ok_and(|text| {
            String::from_utf8_lossy(&text).contains("INPUT_LOG\tsession.oalog\tinput_log_stopped\t")
        })
    };
    while !says() {
        assert!(began.elapsed() < WAIT, "the journal is on the disk");
        session.next(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = session.killed();
    // The file is there as something no stop file is, which says that the log stopped and no more;
    // the journal says the rest.
    let _ = left.replays(BEFORE);
    left.assert_no_bundle();
}

// Derivation: a close given up before its manifest is whole writes a manifest of what it knows. The
// log had stopped before the close began, so that is in it, with no marker.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn a_close_that_is_given_up_says_that_the_log_had_stopped() {
    let mut session = session("given-up");
    session.stop();
    session.next(1);
    session.runner.close_limit = super::close_tests::LIMIT;
    crate::step_io::arm_stall(
        &session.output,
        "close-operator journal",
        super::close_tests::FOREVER,
    );
    let (left, result) = session.quit();
    assert!(result.is_err());
    let manifest = left.text("manifest.tsv").unwrap();
    assert!(manifest.contains("\nclose_incomplete\t"), "{manifest}");
    assert!(manifest.contains("\ninput_log_stopped\t"), "{manifest}");
    assert!(left.text("COMPLETE").is_none());
    assert!(left.text("CLOSED_LOG_PARTIAL").is_none());
}

/// Leaves the bytes of the file `from` in `to`.
fn copy_of(from: &Path, to: &Path) {
    fs::write(to, oa_sealed::read(from).unwrap()).unwrap();
}

/// The files beside a log that say that it stopped.
const TOLD_BY: [&str; 3] = [
    "session.oalog.stopped",
    "operator.tsv",
    "operator-journal.log",
];

/// What the text of a `CA_SUPPRESS` has and that of no other command here.
const SUPPRESSION: &str = "CONTROLLER ENTRY";

/// Position 1 suppresses the alert of the two aircraft, and the command waits for its record.
fn suppress_the_pair(session: &mut Session) {
    run_line(&mut session.runner, "SELECT ABC101");
    run_line(&mut session.runner, "CA_SUPPRESS ABC102");
    let waits = !nothing_waits(&session.runner);
    let journal =
        String::from_utf8_lossy(operator_journal_bytes(&session.runner.journal)).into_owned();
    assert!(waits, "the suppression waits: {journal}");
}

/// A suppression for a group, which is on the chain whether it is accepted or refused.
const GROUP: &str = "CA_GROUP 1 operate 60 ABC101,ABC102 EXERCISE";

impl Session {
    /// `n` more cutoffs, with a command at each that is on the chain before the next.
    fn next_with_commands(&mut self, n: u64) {
        for _ in 0..n {
            self.next(1);
            run_line(&mut self.runner, GROUP);
            self.pass_until("the command", |s| nothing_waits(&s.runner));
        }
    }
}

// Derivation: the stop is on the disk nowhere (its file and the journal were lost with the machine).
// The chain beside the log goes on through commands of 14 cutoffs past the log's last second, two
// more than a log that had not stopped can be behind, so the replay says that the log had stopped
// and vouches to its last second; and so says whoever makes a bundle of the run, whose evidence here
// is whole for the log. With no chain either nothing tells it, and the replay names what it did not
// find.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn a_stop_that_is_stated_nowhere_is_told_by_the_entry_chain() {
    let mut session = session_with_controls("chain-tells");
    session.stop();
    session.next_with_commands(14);
    let left = session.killed();
    for name in TOLD_BY {
        let _ = fs::remove_file(left.output.join(name));
    }
    let text = left.replay(false).unwrap();
    let told = "INPUT LOG STOPPED (not stated anywhere: the log ends at 00:00:06 and the entry chain goes on to 00:10:10, with commands of 14 cutoffs)";
    assert!(text.contains(told), "{text}");
    assert!(
        text.ends_with("TO 00:00:06 AND FOR NOTHING AFTER IT"),
        "{text}"
    );
    let evidence: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with(|c: char| c.is_ascii_digit()))
        .collect();
    let path = crate::input_log_file::evidence_path(&left.log);
    fs::write(path, format!("{}\n", evidence.join("\n"))).unwrap();
    left.assert_no_bundle();
    fs::remove_file(left.output.join(ENTRY_AUDIT_FILE)).unwrap();
    let text = left.replay(false).unwrap();
    assert!(!text.contains("STOPPED"), "{text}");
    assert!(
        text.contains("\nLOOKED FOR BESIDE THE LOG AND NOT FOUND: manifest.tsv, operator.tsv or operator-journal.log, entry-audit.log, session.oalog.stopped; "),
        "{text}"
    );
}

// Derivation: the log of a session that was killed after a stop is copied without its files, as one
// given to `--input-log` from elsewhere is. Nothing beside it says that it stopped, so the replay
// does not, and it names every file it looked for; the log's entry has no chain to be told by.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn a_log_replayed_away_from_its_files_says_which_it_did_not_find() {
    let (mut session, held) = entry_across_the_stop("elsewhere");
    held.release();
    session.pass_until("the entry", |s| nothing_waits(&s.runner));
    let mut left = session.killed();
    let folder = left.output.join("elsewhere");
    fs::create_dir(&folder).unwrap();
    let copy = folder.join("session.oalog");
    copy_of(&left.log, &copy);
    left.log = copy;
    let text = left.replay(false).unwrap();
    assert!(!text.contains("STOPPED"), "{text}");
    let line = entry_of(&text);
    assert!(
        line.contains(
            "\tno entry-audit.log is beside the log; whether it took effect is not known: "
        ),
        "{line}"
    );
    assert!(
        text.contains("\nLOOKED FOR BESIDE THE LOG AND NOT FOUND: manifest.tsv, operator.tsv or operator-journal.log, entry-audit.log, session.oalog.stopped; "),
        "{text}"
    );
}

// Derivation: a recording has a cutoff a minute, and the machine is lost with the log four cutoffs
// behind the chain, as a log that never stopped may be. That is four minutes of the session's time,
// and the log is sound: the replay does not say that it stopped, and says how far the chain goes on.
// REQ: OA-REG-078, OA-REG-116
#[test]
fn a_sound_log_a_few_cutoffs_behind_is_not_a_stopped_one_whatever_the_time_between_them() {
    let mut session = session_with_controls("gaps");
    session.next(SECONDS - BEFORE);
    session.next_with_commands(2);
    let behind = session.output.join("behind.oalog");
    copy_of(&session.log, &behind);
    session.next_with_commands(4);
    let left = session.killed();
    // What the disk held then, to its last whole record.
    let whole = crate::input_log_recover::recover_log_file(&behind).unwrap();
    let mut held = oa_sealed::read(left.output.join("behind.oalog")).unwrap();
    held.truncate(usize::try_from(whole.whole_bytes).unwrap());
    std::fs::write(&left.log, held).unwrap();
    // The files the log went on in since were not on it.
    for number in 1.. {
        let later = crate::input_log_set::numbered(&left.log, number);
        let _ = std::fs::remove_file(crate::input_log_file::evidence_path(&later));
        if std::fs::remove_file(later).is_err() {
            break;
        }
    }
    let text = left.replay(false).unwrap();
    assert!(!text.contains("STOPPED"), "{text}");
    let after = text
        .lines()
        .find(|line| line.starts_with("entry_chain_after_log\t"))
        .unwrap_or_else(|| panic!("the chain goes on: {text}"));
    assert!(after.ends_with("\t00:06:10"), "{after}");
}

// Derivation: the suppression of a pair is refused after the stop, its record not on disk in time.
// The refusal is made from the command alone and does not name the alert that was open when the
// command was entered, which its record does: the texts of the two always differ, and the refusal is
// found by the position, the action, the target and the time.
// REQ: OA-REG-116
#[test]
fn a_pair_suppression_refused_after_the_stop_is_refused_on_the_chain_although_the_texts_differ() {
    let mut session = session_with_controls("pair");
    let held = arm_held_after(&session.output, "audit-write", 0);
    suppress_the_pair(&mut session);
    session.next(1);
    session.pass_until("the record's write", |_| held.held());
    session.stop();
    let log = session.runner.log.as_mut().unwrap();
    log.set_entry_limit_for_test(Duration::from_millis(50));
    std::thread::sleep(Duration::from_millis(60));
    session.pass_until("the refusal", |s| s.runner.recording.is_empty());
    held.release();
    session.pass_until("its record", |s| s.chain_says("result\trefused"));
    let chain = oa_sealed::read(session.output.join(ENTRY_AUDIT_FILE)).unwrap();
    let chain = String::from_utf8_lossy(&chain).into_owned();
    let starts: Vec<&str> = chain
        .match_indices("alert_start_ns\t")
        .filter_map(|(at, _)| chain[at..].lines().next())
        .collect();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert_ne!(starts[0], starts[1], "the two texts differ");
    let left = session.killed();
    for text in left.replays(BEFORE + 1) {
        let line = line_of(&text, SUPPRESSION);
        assert!(line.starts_with("outcome_not_logged\t2\t"), "{line}");
        assert!(
            line.contains("\trecorded as 2 and refused as 3: "),
            "{line}"
        );
    }
}

// Derivation: an area inhibit is held behind a pair suppression on the same table: it is not checked
// and has no record queued when the log stops, so the log has the command and nothing else of it.
// After the stop both are recorded. The replay finds the record of the second from the command.
// REQ: OA-REG-116
#[test]
fn a_command_held_behind_another_and_recorded_after_the_stop_is_found_on_the_chain() {
    let mut session = session_with_controls("behind");
    let held = arm_held_after(&session.output, "audit-write", 0);
    suppress_the_pair(&mut session);
    let inhibit = format!("CA_INHIBIT 53 configure 60 0 60000 {SQUARE} EXERCISE");
    run_line(&mut session.runner, &inhibit);
    session.next(1);
    session.pass_until("the record's write", |_| held.held());
    session.stop();
    held.release();
    session.pass_until("both", |s| nothing_waits(&s.runner));
    assert!(session.chain_says("CA-AREA vertices=4"), "it is recorded");
    let left = session.killed();
    for text in left.replays(BEFORE + 1) {
        for (words, record) in [(SUPPRESSION, 2), ("principal: 53", 3)] {
            let line = line_of(&text, words);
            let said = format!("{}{NO_MANIFEST}", not_known(record));
            assert!(line.ends_with(&said), "{line}");
        }
    }
}

// Derivation: the same suppression entered twice in one second. The first takes effect after the
// stop and the second, checked after it, is refused: the pair is suppressed. The chain has one
// record and one refusal in the same words, position and time, and nothing on it says which of the
// two commands was refused.
// REQ: OA-REG-116
#[test]
fn the_same_suppression_entered_twice_in_one_second_is_one_the_chain_cannot_tell() {
    let mut session = session_with_controls("twice");
    let held = arm_held_after(&session.output, "audit-write", 0);
    suppress_the_pair(&mut session);
    suppress_the_pair(&mut session);
    session.next(1);
    session.pass_until("the record's write", |_| held.held());
    session.stop();
    held.release();
    session.pass_until("both", |s| nothing_waits(&s.runner));
    session.pass_until("the refusal's record", |s| s.chain_says("result\trefused"));
    let left = session.killed();
    for text in left.replays(BEFORE + 1) {
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| line.contains(SUPPRESSION))
            .collect();
        assert_eq!(lines.len(), 2, "{text}");
        for line in lines {
            assert!(line.starts_with("outcome_not_logged\t-\t"), "{line}");
            assert!(
                line.contains("\tthe chain cannot tell which: its position, action, target and time are those of 2 command(s) of the log, records 2, refusals 3; whether it took effect is not known: "),
                "{line}"
            );
        }
    }
}

// Derivation: a flight entry sent twice in one step. The first waits for its record and the second
// is refused at once, as an earlier one on the flight is still recording; its refusal is queued
// behind the first's record. After the stop the first takes effect. The refusal on the chain has the
// position, the target, the time and the words of the first, and it is not of the first.
// REQ: OA-REG-116
#[test]
fn a_flight_entry_sent_twice_in_one_step_is_not_said_to_be_refused() {
    let mut session = session("sent-twice");
    let held = arm_held_after(&session.output, "audit-write", 0);
    run_line(&mut session.runner, "SELECT ABC101");
    run_line(&mut session.runner, entry_line(0));
    run_line(&mut session.runner, entry_line(0));
    session.next(1);
    session.pass_until("the record's write", |_| held.held());
    session.stop();
    held.release();
    session.pass_until("the entry", |s| nothing_waits(&s.runner));
    session.pass_until("the refusal's record", |s| s.chain_says("REFUSED: "));
    let left = session.killed();
    for text in left.replays(BEFORE + 1) {
        let line = entry_of(&text);
        assert!(
            line.contains("\tthe chain cannot tell which: its position, action, target and time are those of 2 command(s) of the log, records 3, refusals 4; "),
            "{line}"
        );
    }
}
