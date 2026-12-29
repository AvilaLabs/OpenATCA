//! A disk that hangs, and a disk that is only slow (row w5-05). The writer is one thread that runs
//! everything handed to it in order, so a call that does not return holds every wait behind it.
//! No wait is without an end: each ends at the limit (a short one here, set on the writer, in
//! place of `WRITER_WAIT`), the log is stopped through the path of any failed sync, and nothing
//! waits on that writer again. Each test states what the input waited and what the log did.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::{evidence_path, FileLog, LogSummary};
use crate::durable_sync::Pacing;
use crate::input::{EventKind, OperatorCommand, SourceKind};
use crate::input_log::{LogInput, LogStop};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_recovery::second_stamp;
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::step_io::arm_stall;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// One scenario at a time: the entry audit's table of chains is one lock for the process, and a
/// stalled audit write holds it, so a second scenario's audited command would wait behind the first's
/// stall (which is a finding in itself, listed in the report, and not what these scenarios time).
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The limit on a wait in these tests, in place of `WRITER_WAIT` (ten seconds). The tests tell what
/// waited for the limit from what did not wait, and what stopped at the limit from what was held
/// for ever, by a factor and not by milliseconds, so a loaded machine cannot turn one into the
/// other: an input that waits takes the limit (two seconds) and one that does not takes a few
/// milliseconds, and a call that is held lasts a day.
const LIMIT: Duration = Duration::from_secs(2);
/// A call that does not return for the length of a test.
const HANG: Duration = FOREVER;
/// What a wait may overrun its limit by: the writer is looked at every 50 ms and a loaded machine
/// is slow, but a wait that is not ended by the limit is not ended at all (a day).
const SLACK: Duration = Duration::from_secs(5);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-log-wait-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The length of a file the test wrote.
fn size_of(path: &std::path::Path) -> u64 {
    oa_sealed::open_regular(path).unwrap().1
}

/// The bytes of a file the test wrote.
fn bytes_of(path: &std::path::Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    oa_sealed::open_regular(path)
        .unwrap()
        .0
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

fn step(second: u32) -> LogInput {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 20,
        variant: LoadVariant::Conus,
    });
    LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: second_stamp(second),
    }
}

/// A step whose batch holds an operator request, with the entry audit on: the one kind of cutoff
/// that waits for its own sync and then for the audit sync (`overlap_is_safe` is false for it).
fn operator_step(second: u32) -> LogInput {
    let LogInput::Step { mut batch, stamp } = step(second) else {
        unreachable!("step builds steps")
    };
    let mut event = batch.events[0];
    event.kind = EventKind::Operator(OperatorCommand {
        plan_id: *b"PLAN00000001",
        target_generation: 0,
        view_sequence: 0,
        actor_unit: 51,
        intent: oa_display::interaction::Intent::ClearInterimAltitude,
    });
    event.source = SourceKind::Flight;
    batch.events.push(event);
    LogInput::Step { batch, stamp }
}

/// An operator command the session audits, which does not wait for the audit sync.
fn pair_command(second: u32) -> LogInput {
    LogInput::AlertControl(crate::alert_control::AlertControlCommand {
        principal: 1,
        time_ns: u64::from(second) * 1_000_000_000,
        reason: "SECTOR COORDINATION".to_owned(),
        role: None,
        request: crate::alert_control::AlertControlRequest::PairSuppress {
            addr_a: 1,
            addr_b: 2,
            duration_ns: 60_000_000_000,
        },
    })
}

fn set_audit() -> LogInput {
    LogInput::SetAudit {
        registry: b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n51\toperate\n".to_vec(),
    }
}

/// What kind of input a test waits with.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// A cutoff that does not wait for its sync.
    Plain,
    /// A cutoff that waits for its own sync and for the audit sync, in a run with nobody at it: a
    /// paced one waits for its share of the second only.
    Operator,
    /// A command that leaves a ticket for its audit sync and does not wait.
    Audited,
}

/// A run of the log on a real file with the writer and the entry audit, with stalls armed.
struct Run {
    log: FileLog,
    runtime: RegionalRuntime,
    dir: PathBuf,
    _alone: std::sync::MutexGuard<'static, ()>,
}

impl Run {
    /// `limit` is the wait limit of the writer (`None`: the one the engine has). The stalls are
    /// armed after the audit is set up.
    fn start(name: &str, limit: Option<Duration>, stalls: &[(&'static str, Duration)]) -> Self {
        let alone = ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = scratch(name);
        let mut runtime = runtime();
        let adaptation = regional_adaptation_sha256(&runtime);
        let mut log = FileLog::create(&dir.join("run.log"), adaptation).unwrap();
        log.side_mut().entry_audit_path = Some(dir.join("entry-audit.log"));
        log.apply_strict(&mut runtime, &set_audit()).unwrap();
        if let Some(limit) = limit {
            log.session.set_writer_limit(limit);
        }
        for (label, time) in stalls {
            arm_stall(&dir, label, *time);
        }
        Self {
            log,
            runtime,
            dir,
            _alone: alone,
        }
    }

    fn apply(&mut self, input: &LogInput) -> Duration {
        let before = Instant::now();
        self.log.apply(&mut self.runtime, input);
        before.elapsed()
    }

    /// Waits until the disk has every cutoff made so far: cutoffs made faster than a slow disk takes
    /// them raise "log behind", which a run compared byte for byte must not.
    fn caught_up(&self) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.log.behind_s_for_test() > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn stopped(&self) -> Option<LogStop> {
        self.log.session.stop().cloned()
    }

    fn log_len(&self) -> u64 {
        size_of(&self.dir.join("run.log"))
    }

    fn evidence_len(&self) -> u64 {
        size_of(&evidence_path(&self.dir.join("run.log")))
    }

    fn finish(self) -> LogSummary {
        let summary = self.log.finish();
        let _ = std::fs::remove_dir_all(&self.dir);
        summary
    }

    /// The close with `limit` in place of [`super::FINISH_LIMIT`]; the directory is left for the
    /// test to read and remove.
    fn finish_within(self, limit: Duration) -> (LogSummary, PathBuf) {
        (self.log.finish_within(limit), self.dir)
    }
}

/// The reason a log stopped because the disk did not answer says so.
fn assert_gave_up(stop: Option<LogStop>, what: &str) -> LogStop {
    let stop = stop.unwrap_or_else(|| panic!("{what}: the log did not stop"));
    assert!(
        stop.reason.contains("did not answer"),
        "{what}: the stop does not say the disk did not answer: {}",
        stop.reason
    );
    stop
}

/// One hang of `label` with one kind of input. Returns what the input waited. After the stop the
/// session goes on: later inputs of every kind do not wait at all.
fn hang_case(label: &'static str, kind: Kind) -> Duration {
    let what = format!("{label} with {kind:?}");
    let mut run = Run::start(&what.replace(' ', "-"), Some(LIMIT), &[(label, HANG)]);
    if matches!(kind, Kind::Operator) {
        run.log.set_pacing(Pacing::Unpaced);
    }
    let waited = match kind {
        Kind::Plain => {
            // An audit sync only comes of an audited input: it is the first, and it is the call
            // that hangs; the cutoffs after it queue behind it until the lag limit.
            if label == "audit-sync" {
                assert!(run.apply(&pair_command(1)) < LIMIT / 2, "{what}");
            }
            let mut longest = Duration::ZERO;
            for second in 2..=14 {
                longest = longest.max(run.apply(&step(second)));
            }
            longest
        }
        Kind::Operator => run.apply(&operator_step(2)),
        Kind::Audited => {
            // A sync of the log only comes of a cutoff: it is the first, and its sync is the call
            // that hangs; the command's audit sync queues behind it.
            if label == "input-log-sync" {
                assert!(run.apply(&step(1)) < LIMIT / 2, "{what}");
            }
            let command = run.apply(&pair_command(2));
            assert!(
                command < LIMIT / 2,
                "{what}: the command waited {command:?}"
            );
            let ticket = run
                .log
                .take_audit_ticket()
                .expect("the command left a ticket");
            // Shown as recording until the ticket says otherwise: the call ahead of its sync has
            // run for the limit, so the ticket fails and the log is stopped.
            let began = Instant::now();
            let state = loop {
                if let Some(state) = run.log.audit_ticket_state(ticket) {
                    break state;
                }
                assert!(
                    began.elapsed() < LIMIT * 4,
                    "{what}: the ticket never ended"
                );
                std::thread::sleep(Duration::from_millis(10));
            };
            assert!(state.is_err(), "{what}: {state:?}");
            began.elapsed()
        }
    };
    assert_gave_up(run.stopped(), &what);
    assert!(waited <= LIMIT + SLACK, "{what}: waited {waited:?}");
    if matches!(kind, Kind::Operator) {
        assert!(waited >= LIMIT * 4 / 5, "{what}: waited only {waited:?}");
    }
    // The log is stopped: nothing after waits on the writer, whatever it is, and the pictures go on.
    for (n, input) in [
        step(20),
        operator_step(21),
        pair_command(22),
        LogInput::Console("ZZ after".into()),
    ]
    .iter()
    .enumerate()
    {
        let after = run.apply(input);
        assert!(
            after < LIMIT / 2,
            "{what}: input {n} after the stop took {after:?}"
        );
    }
    eprintln!("{what}: the input waited {waited:?}, then the log stopped");
    let summary = run.finish();
    assert!(summary.stop.is_some(), "{what}");
    waited
}

// REQ: OA-REG-115
#[test]
fn a_hung_log_write_ends_every_kind_of_wait_at_the_limit_and_stops_the_log() {
    for kind in [Kind::Plain, Kind::Operator, Kind::Audited] {
        hang_case("input-log-write", kind);
    }
}

// REQ: OA-REG-115
#[test]
fn a_hung_log_sync_ends_every_kind_of_wait_at_the_limit_and_stops_the_log() {
    for kind in [Kind::Plain, Kind::Operator, Kind::Audited] {
        hang_case("input-log-sync", kind);
    }
}

// REQ: OA-REG-115
#[test]
fn a_hung_audit_sync_ends_every_kind_of_wait_at_the_limit_and_stops_the_log() {
    for kind in [Kind::Plain, Kind::Operator, Kind::Audited] {
        hang_case("audit-sync", kind);
    }
}

// Derivation: the record's write and the sync are held for 1.4 s each and the limit is 4 s. The
// operator step waits for its own sync (the write and the sync, 2.8 s: inside the limit) and then
// for the audit sync, which is held for 4 s. Each wait is inside a limit of its own, and the
// two come to 6.8 s; the one deadline ends them at 4 s, in the second wait, and the log is
// stopped. Without the deadline the step waits the 6.8 s. The bound is 5.5 s, 1.3 s from each.
// REQ: OA-REG-115
#[test]
fn slow_calls_in_a_row_that_together_pass_the_limit_end_at_the_limit_not_at_their_sum() {
    let each = Duration::from_millis(1_400);
    let audit = Duration::from_secs(4);
    let limit = Duration::from_secs(4);
    let mut run = Run::start(
        "in-a-row",
        Some(limit),
        &[
            ("input-log-write", each),
            ("input-log-sync", each),
            ("audit-sync", audit),
        ],
    );
    run.log.set_pacing(Pacing::Unpaced);
    let waited = run.apply(&operator_step(2));
    eprintln!("calls of {each:?}, {each:?} and {audit:?}: the operator step waited {waited:?} (their sum is 6.8 s)");
    assert!(waited >= limit * 9 / 10, "{waited:?}");
    assert!(waited <= limit + Duration::from_millis(1_500), "{waited:?}");
    assert_gave_up(run.stopped(), "slow calls in a row");
    // The first wait was inside the limit: the log's own sync had finished.
    let durable = run.log.session.durable_watermark().unwrap();
    assert!(
        durable.0 >= 1,
        "the cutoff's own sync was durable: {durable:?}"
    );
    let _ = run.finish();
}

// Derivation: the call is held for ever; the limit is 2 s, so the log stops at the first cutoff that
// waits. Three steps are queued behind it, and the close finds the call still running: it gives the
// writer up at the limit and returns.
// REQ: OA-REG-115
#[test]
fn a_hang_at_close_is_given_up_at_the_limit_and_the_close_says_so() {
    let mut run = Run::start("close", Some(LIMIT), &[("input-log-sync", HANG)]);
    for second in 2..=4 {
        assert!(run.apply(&step(second)) < LIMIT / 2);
    }
    assert!(run.stopped().is_none(), "no input has waited yet");
    let began = Instant::now();
    let summary = run.finish();
    let took = began.elapsed();
    eprintln!("a hang at close: the close took {took:?} (the call holds for ever)");
    assert!(took <= LIMIT + SLACK, "{took:?}");
    assert_gave_up(summary.stop, "close");
    assert!(summary.durable.as_ref().is_some_and(|d| d.abandoned));
    assert_eq!(
        summary.durable.map(|d| d.durable_cutoffs),
        Some(0),
        "the hung sync is not counted"
    );
}

// Derivation: the sync of the first cutoff is held until the test lets it go and the limit is 1 s.
// Two plain steps queue behind it; the operator step waits and gives the writer up at about 1 s,
// with the log at the records written. The held sync is then let go: nothing it does moves a
// count, and neither the records nor the evidence lines behind it are written.
// REQ: OA-REG-115
#[test]
fn a_call_that_returns_after_the_stop_changes_nothing() {
    let mut run = Run::start("late", Some(Duration::from_secs(1)), &[]);
    run.log.set_pacing(Pacing::Unpaced);
    let held = crate::step_io::arm_held_after(&run.dir, "input-log-sync", 0);
    for second in 2..=3 {
        run.apply(&step(second));
    }
    // Lines of the console queue their records and evidence behind the held sync, and a late return
    // must write none of them.
    for n in 0..3 {
        run.apply(&LogInput::Console(format!("ZZ {n}")));
    }
    let waited = run.apply(&operator_step(4));
    assert!(held.held(), "the sync is the call that is held");
    assert!(waited <= Duration::from_secs(1) + SLACK, "{waited:?}");
    let stop = assert_gave_up(run.stopped(), "late");
    let durable_then = run.log.session.durable_watermark().unwrap();
    let (log_then, evidence_then) = (run.log_len(), run.evidence_len());
    // The call returns, and then some.
    held.release();
    std::thread::sleep(AFTER_RELEASE);
    assert_eq!(run.log.session.durable_watermark(), Some(durable_then));
    assert_eq!(
        run.log_len(),
        log_then,
        "no record was written after the stop"
    );
    assert_eq!(
        run.evidence_len(),
        evidence_then,
        "no line was written after the stop"
    );
    let summary = run.finish();
    let drained = summary.durable.expect("a writer ran");
    assert_eq!(
        (drained.durable_cutoffs, drained.durable_records),
        durable_then,
        "the count the stop reported is the count at the end"
    );
    assert!(drained.abandoned);
    assert_eq!(summary.stop.map(|s| s.records), Some(stop.records));
    assert_eq!(stop.records, summary.records, "the stop and the log agree");
}

// What a second of the session that waits behind the disk holds in memory: the bytes of its record.
// REQ: OA-REG-115
#[test]
#[ignore = "a figure for the requirement"]
fn measured_bytes_of_a_second_that_waits() {
    use crate::input_log::InputLogWriter;
    use std::io::Write;
    let adaptation = regional_adaptation_sha256(&runtime());
    for aircraft in [20, 1_000, 10_000] {
        let load = ScaleLoad::new(LoadSpec {
            seed: 7,
            aircraft,
            variant: LoadVariant::Conus,
        });
        let mut writer = InputLogWriter::new(Vec::new(), adaptation, 100, 64 << 20).unwrap();
        for second in 2..=12 {
            writer
                .append(&LogInput::Step {
                    batch: load.batch(second).unwrap(),
                    stamp: second_stamp(second),
                })
                .unwrap();
        }
        let _ = writeln!(
            std::io::stderr(),
            "MEASURED {aircraft} aircraft: eleven seconds are {} bytes",
            writer.into_inner().len()
        );
    }
}

// Derivation: a call of the disk is held for a day and the limit on it is 20 s, far past what the
// twelve steps take, so nothing but the bound ends anything. Every step holds an operator request with the audit in the step, the
// one kind that waits for its own sync and for the audit's. In a paced run each waits for its
// share of the second and goes on behind: the steps publish their frames, the audited request leaves
// a ticket that says its record is not known to be on disk, and the log is not stopped while ten
// seconds wait behind the one held (steps 1 to 11). The twelfth stops it. No step waits longer
// than its share, 50 ms; the time allowed is ten times that for a loaded machine. The strip then
// has the stopped line; with no second on disk it names none.
// REQ: OA-REG-115
#[test]
fn an_operator_step_of_a_paced_run_waits_for_its_share_and_the_log_goes_on_behind_to_its_bound() {
    for label in ["input-log-write", "input-log-sync"] {
        let mut run = Run::start(
            &format!("paced-{label}"),
            Some(Duration::from_secs(20)),
            &[(label, HANG)],
        );
        for second in 2..=12 {
            let waited = run.apply(&operator_step(second));
            assert!(
                waited < crate::durable_sync::STEP_WAIT * 10,
                "{label}: step {second} waited {waited:?}"
            );
            assert_eq!(run.stopped(), None, "{label}: step {second}");
            let ticket = run.log.take_audit_ticket();
            assert!(
                ticket.is_some_and(|ticket| run.log.audit_ticket_state(ticket).is_none()),
                "{label}: step {second} says its record is not on disk"
            );
        }
        let waited = run.apply(&operator_step(13));
        assert!(
            waited < crate::durable_sync::STEP_WAIT * 10,
            "{label}: {waited:?}"
        );
        assert_gave_up(run.stopped(), label);
        assert_eq!(run.log.session.durable_second(), None);
        let (_, dir) = run.finish_within(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The records in the log file at `path`, counted as a reader of the log reads them.
fn records_in(path: &std::path::Path) -> u64 {
    use crate::input_log::LogReader;
    let bytes = bytes_of(path);
    let adaptation = regional_adaptation_sha256(&runtime());
    let mut reader = LogReader::new(&bytes[..], &adaptation).unwrap();
    let mut records = 0;
    while let Ok(Some(_)) = reader.next_record() {
        records += 1;
    }
    records
}

/// How long a test looks after a held call is let go for what it should not do: the call has
/// nothing to do but return, so a beat is long, and a longer one only makes a slower test.
const AFTER_RELEASE: Duration = Duration::from_secs(1);

// Derivation: the first record's write is held until the test lets it go and the limit is 1 s.
// The write is already in the call that does not return, so it lands on the disk when the call
// does (one record the stop did not count: the log is longer than the stop says by it and by no
// more), and nothing queued behind it is written.
// REQ: OA-REG-115
#[test]
fn a_write_that_returns_late_lands_alone_and_moves_no_count() {
    let mut run = Run::start("late-write", Some(Duration::from_secs(1)), &[]);
    run.log.set_pacing(Pacing::Unpaced);
    let held = crate::step_io::arm_held_after(&run.dir, "input-log-write", 0);
    for second in 2..=3 {
        run.apply(&step(second));
    }
    for n in 0..3 {
        run.apply(&LogInput::Console(format!("ZZ {n}")));
    }
    run.apply(&operator_step(4));
    assert!(held.held(), "the write is the call that is held");
    let stop = assert_gave_up(run.stopped(), "late write");
    let durable_then = run.log.session.durable_watermark().unwrap();
    let evidence_then = run.evidence_len();
    held.release();
    std::thread::sleep(AFTER_RELEASE);
    assert_eq!(run.log.session.durable_watermark(), Some(durable_then));
    assert_eq!(run.evidence_len(), evidence_then);
    // One record only: the write that was in the call. The records queued behind it are not
    // written, so the log holds the stop's count and that one more.
    assert_eq!(
        records_in(&run.dir.join("run.log")),
        stop.records + 1,
        "the held write landed alone"
    );
    let summary = run.finish();
    assert_eq!(
        summary
            .durable
            .map(|d| (d.durable_cutoffs, d.durable_records)),
        Some(durable_then)
    );
    assert_eq!(stop.records, summary.records);
}

// Derivation: a call held for 2 s with the limit the engine has (10 s): the input of an unpaced run
// that waits for it waits the 2 s and the log does not stop. A hang is not a slow disk.
// REQ: OA-REG-115
#[test]
fn a_two_second_stall_is_waited_for_and_does_not_stop_the_log() {
    let mut run = Run::start(
        "two-seconds",
        None,
        &[("input-log-sync", Duration::from_secs(2))],
    );
    run.log.set_pacing(Pacing::Unpaced);
    let waited = run.apply(&operator_step(2));
    eprintln!("a 2 s stall: the operator step waited {waited:?}");
    assert!(waited >= Duration::from_millis(1500), "{waited:?}");
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    assert!(run.stopped().is_none());
    let summary = run.finish();
    assert_eq!(summary.stop, None);
    assert!(!summary.durable.expect("a writer ran").abandoned);
}

// Derivation: the channel holds 1,024 items and each console line is two (its record and its
// evidence line). The write is held, so the 513th line finds the channel full: it waits for its share
// of the second (50 ms), the log is stopped, and the lines after it are applied and not logged.
// REQ: OA-REG-115
#[test]
fn a_full_queue_behind_a_hung_write_stops_the_log_and_no_line_waits_past_its_share() {
    let mut run = Run::start("queue-full", Some(LIMIT), &[("input-log-write", HANG)]);
    let mut longest = Duration::ZERO;
    for n in 0..700 {
        longest = longest.max(run.apply(&LogInput::Console(format!("ZZ {n}"))));
    }
    eprintln!("a full queue: the longest line waited {longest:?}");
    assert!(longest < LIMIT / 2, "{longest:?}");
    assert_gave_up(run.stopped(), "a full queue");
    let _ = run.finish();
}

// Derivation: the channel holds 1,024 items and each console line is two (its record and its
// evidence line). The write is held, so the 513th line finds the channel full and waits for room;
// the limit ends that wait, and the lines after it are not handed over at all.
// REQ: OA-REG-115
#[test]
fn an_unpaced_full_queue_behind_a_hung_write_ends_at_the_limit() {
    let mut run = Run::start(
        "queue-full-unpaced",
        Some(LIMIT),
        &[("input-log-write", HANG)],
    );
    run.log.set_pacing(Pacing::Unpaced);
    let mut longest = Duration::ZERO;
    for n in 0..700 {
        longest = longest.max(run.apply(&LogInput::Console(format!("ZZ {n}"))));
    }
    eprintln!("a full queue: the longest line waited {longest:?}");
    assert!(longest >= LIMIT * 4 / 5, "{longest:?}");
    assert!(longest <= LIMIT + SLACK, "{longest:?}");
    assert_gave_up(run.stopped(), "a full queue");
    let _ = run.finish();
}

// A stall in the audit chain's own write is not on the writer: the step makes it, on its own
// thread, and a deadline cannot interrupt a write in progress. The audited command that makes
// the record waits for it, and for one stall only. It is not bounded here (see OS_FAULTS.md).
// REQ: OA-REG-097
#[test]
fn a_stalled_audit_write_holds_the_audited_command_that_makes_it_and_no_other_input() {
    let stall = Duration::from_secs(4);
    let mut run = Run::start("audit-write", None, &[("audit-write", stall)]);
    let held = run.apply(&pair_command(2));
    assert!(
        held >= stall * 4 / 5 && held < stall + Duration::from_secs(5),
        "{held:?}"
    );
    for input in [step(3), operator_step(4), LogInput::Console("ZZ".into())] {
        assert!(run.apply(&input) < stall / 2);
    }
    assert!(run.stopped().is_none());
    let _ = run.finish();
}

// Derivation: the same inputs run twice, once with the engine's limit and once with another that
// is also never reached. No call is held, so the log, the evidence and the audit chain are the
// same bytes: the limit changes what happens at a hang and nothing else. A run in which the disk
// fell more than two cutoffs behind (a loaded machine) holds a "log behind" record the other may
// not, which is not what is compared: the pair is run again, up to five times.
// REQ: OA-REG-115
#[test]
fn without_a_stall_the_bytes_are_the_same_whatever_the_limit() {
    let once = |limit: Option<Duration>| {
        let mut run = Run::start("same-bytes", limit, &[]);
        for second in 2..=6 {
            run.apply(&step(second));
            run.caught_up();
            run.apply(&pair_command(second));
            run.apply(&LogInput::Console(format!("ZZ {second}")));
        }
        run.apply(&operator_step(7));
        let dir = run.dir.clone();
        let summary = run.log.finish();
        assert_eq!(summary.stop, None);
        let behind = summary.durable.map_or(0, |d| d.behind.episodes);
        let files = vec![
            bytes_of(&dir.join("run.log")),
            bytes_of(&evidence_path(&dir.join("run.log"))),
            bytes_of(&dir.join("entry-audit.log")),
        ];
        let _ = std::fs::remove_dir_all(&dir);
        drop(run._alone);
        (files, behind)
    };
    for _ in 0..5 {
        let (engine, behind_a) = once(None);
        let (other, behind_b) = once(Some(Duration::from_secs(3)));
        if behind_a + behind_b > 0 {
            continue;
        }
        assert!(!engine[0].is_empty() && !engine[2].is_empty());
        assert_eq!(engine[0], other[0], "the input log");
        assert_eq!(engine[1], other[1], "the evidence");
        assert_eq!(engine[2], other[2], "the entry audit chain");
        return;
    }
    panic!("the disk was behind in every run");
}

/// A call that does not return for as long as the process lives.
const FOREVER: Duration = Duration::from_secs(24 * 3600);
/// The close's limit in these tests, in place of [`super::FINISH_LIMIT`] (twenty seconds).
const CLOSE: Duration = Duration::from_secs(3);

/// A run of six steps, an audited command and an operator step, closed with `limit` and the
/// stalls given; what the close took, what it says and the directory.
fn closed_with(name: &str, stalls: &[(&'static str, Duration)]) -> (Duration, LogSummary, PathBuf) {
    let mut run = Run::start(name, Some(LIMIT), stalls);
    run.log.set_pacing(Pacing::Unpaced);
    for second in 2..=6 {
        run.apply(&step(second));
    }
    run.apply(&pair_command(6));
    run.apply(&operator_step(7));
    let began = Instant::now();
    let (summary, dir) = run.finish_within(CLOSE);
    (began.elapsed(), summary, dir)
}

// Derivation: the evidence file's flush never returns. The close waits for it until its one
// deadline (three seconds here, twenty in the engine) and gives it up: the summary names the file,
// the stop says the file did not answer, and what the log and the entry audit hold is as it was.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_evidence_file_hung_for_ever_ends_at_its_limit_and_names_the_file() {
    let (took, summary, dir) = closed_with("close-evidence", &[("evidence-close", FOREVER)]);
    assert!(took <= CLOSE + SLACK, "{took:?}");
    assert_eq!(summary.unanswered, vec![super::EVIDENCE_FILE]);
    let stop = assert_gave_up(summary.stop.clone(), "evidence");
    assert!(stop.reason.contains("evidence"), "{}", stop.reason);
    assert!(summary
        .line()
        .contains("CLOSE INCOMPLETE: evidence file DID NOT ANSWER"));
    assert!(summary.records > 0, "what was logged stays");
    assert!(size_of(&dir.join("run.log")) > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the durable line's file never answers. The evidence is whole (its own call returned)
// and only that line is missing; the close ends at its deadline.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_durable_line_file_hung_for_ever_ends_at_its_limit_and_names_the_file() {
    let (took, summary, dir) = closed_with("close-durable", &[("durable-write", FOREVER)]);
    assert!(took <= CLOSE + SLACK, "{took:?}");
    assert_eq!(summary.unanswered, vec![super::DURABLE_LINE_FILE]);
    assert_eq!(summary.stop, None, "the run's own records are whole");
    assert!(
        String::from_utf8(bytes_of(&evidence_path(&dir.join("run.log"))))
            .unwrap()
            .lines()
            .count()
            > 5
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the log's own sync never returns, as at the first cutoff of a run. The writer is given
// up at its limit (two seconds here, ten in the engine) and the close is over inside its own.
// REQ: OA-REG-116
#[test]
fn a_close_with_the_input_log_hung_for_ever_ends_at_its_limit() {
    let (took, summary, dir) = closed_with("close-log", &[("input-log-sync", FOREVER)]);
    assert!(took <= CLOSE + SLACK, "{took:?}");
    assert!(summary.durable.as_ref().is_some_and(|d| d.abandoned));
    assert_gave_up(summary.stop, "log");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the log, the evidence file and the durable line's file all never answer. The three
// waits share one deadline, so the close is over at it and not at three times it.
// REQ: OA-REG-116
#[test]
fn a_close_with_every_file_hung_for_ever_ends_at_one_limit_not_at_their_sum() {
    let (took, summary, dir) = closed_with(
        "close-all",
        &[
            ("input-log-sync", FOREVER),
            ("evidence-close", FOREVER),
            ("durable-write", FOREVER),
        ],
    );
    // Three waits that each ran to the limit would take three times it: the bound is twice.
    assert!(took <= CLOSE * 2, "{took:?}");
    assert!(summary.unanswered.contains(&super::EVIDENCE_FILE));
    assert!(summary.unanswered.contains(&super::DURABLE_LINE_FILE));
    assert_gave_up(summary.stop, "all");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The durable line with the most cutoffs the disk was ever behind set to 0: it is how far one sync
/// ran behind at its worst moment, which is the machine's load and not the close's, and it moves
/// nothing else of the files.
fn durable_without_the_lag(line: &str) -> String {
    let mut fields: Vec<&str> = line.trim_end().split('\t').collect();
    if let Some(lag) = fields.get_mut(5) {
        *lag = "0";
    }
    format!("{}\n", fields.join("\t"))
}

/// The digests of the files of a healthy run, closed with the engine's own limits: the log, the
/// evidence, the entry audit chain and the durable line's text. `None` when the disk was behind at all.
fn healthy_close_files(name: &str) -> Option<[String; 4]> {
    let mut run = Run::start(name, None, &[]);
    for second in 2..=6 {
        run.apply(&step(second));
        run.caught_up();
        run.apply(&pair_command(second));
        run.apply(&LogInput::Console(format!("ZZ {second}")));
    }
    run.apply(&operator_step(7));
    let dir = run.dir.clone();
    let summary = run.log.finish();
    assert_eq!(summary.stop, None);
    assert!(summary.unanswered.is_empty());
    // A run in which "log behind" was raised has a line of it in the log; the digests are of a run
    // where it was not.
    let behind = summary.durable.is_some_and(|d| d.behind.episodes != 0);
    let hex = |bytes: &[u8]| oa_sha256::to_hex(&oa_sha256::sha256(bytes));
    let files = [
        hex(&bytes_of(&dir.join("run.log"))),
        hex(&bytes_of(&evidence_path(&dir.join("run.log")))),
        hex(&bytes_of(&dir.join("entry-audit.log"))),
        durable_without_the_lag(
            &String::from_utf8(bytes_of(&super::durable_path(&dir.join("run.log")))).unwrap(),
        ),
    ];
    let _ = std::fs::remove_dir_all(&dir);
    drop(run._alone);
    (!behind).then_some(files)
}

// Derivation: the digests are those the close gave before it ran its file calls on threads of its
// own, taken once from the run of the commit before this change (the same session, the same
// limits). A healthy close writes the same lines in the same order to the same files.
// REQ: OA-REG-116
#[test]
fn a_healthy_close_gives_byte_for_byte_the_files_the_unbounded_close_gave() {
    for i in 0..5 {
        if let Some(files) = healthy_close_files(&format!("golden{i}")) {
            assert_eq!(
                files,
                [
                    "31a6420245aa2eed45c744e9668dfe77b8d5ac75454e9008d09f8c370e02e7b5",
                    "10a57805ca90e8ce8e3d0bd077a97de6c14612f1ac21cf7afc32bb3300a54062",
                    "3e54a1ff68cd7f9e632c0d8f3a421bdd113e0b1ffc3b5057986b10191e4666d1",
                    "durable\t17\t6\t6\t0\t0\t0\t0\n",
                ]
            );
            return;
        }
    }
    panic!("the disk was behind in every run");
}

// Derivation: the largest load the engine is measured at, 10,000 aircraft, and the eleven seconds
// that may wait: with the disk held on its first call the queue takes the record of each of them,
// four times over, and by the bytes the log itself hands over with each. So the bound on the bytes
// is met by no load before the bound on the seconds.
// REQ: OA-REG-115
#[test]
fn the_bytes_the_queue_holds_are_four_times_what_eleven_seconds_of_10000_aircraft_take() {
    use crate::durable_sync::{SyncWriter, QUEUE_BYTES};
    use crate::input_log::InputLogWriter;
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 10_000,
        variant: LoadVariant::Conus,
    });
    let adaptation = regional_adaptation_sha256(&runtime());
    let mut log = InputLogWriter::new(Vec::new(), adaptation, 100, 64 << 20).unwrap();
    log.append(&LogInput::Step {
        batch: load.batch(2).unwrap(),
        stamp: second_stamp(2),
    })
    .unwrap();
    let second = log.into_inner().len() as u64;
    assert!(second > 300_000, "{second} bytes are a second of the load");
    let mut writer = SyncWriter::start().unwrap();
    let (open, held) = std::sync::mpsc::channel::<()>();
    let hold = Box::new(move || held.recv().map_err(|_| std::io::Error::other("let go")));
    writer.submit_record(hold, [0; 32], second).unwrap();
    for _ in 1..4 * 11 {
        writer
            .submit_record(Box::new(|| Ok(())), [0; 32], second)
            .unwrap();
    }
    assert_eq!(writer.queued_bytes(), 44 * second);
    assert!(44 * second <= QUEUE_BYTES, "{second} bytes a second");
    open.send(()).unwrap();
    assert_eq!(writer.finish().failure, None);
}

// Derivation: the bytes counted are those the log hands over: with the writer held at its first
// write and a bound of a few records, the paced log stops at the bound with the queue's own words,
// long before it is ten seconds behind.
// REQ: OA-REG-115
#[test]
fn a_log_whose_queue_is_full_of_bytes_stops_and_says_so() {
    let mut run = Run::start("bytes", None, &[]);
    run.log.session.set_most_bytes(3_000);
    let held = crate::step_io::arm_held_after(&run.dir, "input-log-write", 0);
    let mut second = 1;
    while run.stopped().is_none() {
        second += 1;
        assert!(second < 10, "the bound on the bytes is the first met");
        run.apply(&step(second));
    }
    let stop = run.stopped().unwrap();
    assert!(stop.reason.contains("its queue is full"), "{}", stop.reason);
    held.release();
    let _ = run.finish();
}
