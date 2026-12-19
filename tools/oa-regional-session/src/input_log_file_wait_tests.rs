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

/// The limit on a wait in these tests, in place of `WRITER_WAIT` (ten seconds).
const LIMIT: Duration = Duration::from_millis(300);
/// A call that does not return for the length of a test.
const HANG: Duration = Duration::from_secs(3);
/// What a wait may overrun its limit by: the writer is looked at every 50 ms, and a loaded machine
/// is slow.
const SLACK: Duration = Duration::from_millis(250);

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
    /// A cutoff that waits for its own sync and for the audit sync.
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

// Derivation: each call is held for 400 ms and the limit is 1 s. The operator step waits for its
// own sync (the record write and the sync, 800 ms: inside the limit) and then for the audit sync
// (a third 400 ms: 1.2 s from the start). The waits would add to 1.2 s; the one deadline ends
// them at 1 s, in the second wait, and the log is stopped. Without the deadline each wait is
// inside any limit of its own and the step waits the whole of it.
// REQ: OA-REG-115
#[test]
fn slow_calls_in_a_row_that_together_pass_the_limit_end_at_the_limit_not_at_their_sum() {
    let each = Duration::from_millis(400);
    let limit = Duration::from_secs(1);
    let mut run = Run::start(
        "in-a-row",
        Some(limit),
        &[
            ("input-log-write", each),
            ("input-log-sync", each),
            ("audit-sync", each),
        ],
    );
    let waited = run.apply(&operator_step(2));
    eprintln!("three calls of {each:?}: the operator step waited {waited:?} (their sum is 1.2 s)");
    assert!(waited >= limit * 9 / 10, "{waited:?}");
    assert!(waited <= limit + SLACK / 2, "{waited:?}");
    assert_gave_up(run.stopped(), "three slow calls");
    // The first wait was inside the limit: the log's own sync had finished.
    let durable = run.log.session.durable_watermark().unwrap();
    assert!(
        durable.0 >= 1,
        "the cutoff's own sync was durable: {durable:?}"
    );
    let _ = run.finish();
}

// Derivation: the call held 3 s; the limit is 300 ms, so the log stops at the first cutoff that
// waits. Three steps are queued behind it, and the close finds the call still running: it gives the
// writer up at the limit and returns, and the call returns at the end of the 3 s, to nothing.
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
    eprintln!("a hang at close: the close took {took:?} (the call holds {HANG:?})");
    assert!(took <= LIMIT + SLACK, "{took:?}");
    assert!(took < HANG / 2);
    assert_gave_up(summary.stop, "close");
    assert!(summary.durable.as_ref().is_some_and(|d| d.abandoned));
    assert_eq!(
        summary.durable.map(|d| d.durable_cutoffs),
        Some(0),
        "the hung sync is not counted"
    );
}

// Derivation: the sync of the first cutoff is held for 700 ms and the limit is 150 ms. Two plain
// steps queue behind it; the operator step waits and gives the writer up at about 150 ms, with
// the log at the records written. The held sync returns at 700 ms: nothing it does moves a count,
// and neither the records nor the evidence lines behind it are written.
// REQ: OA-REG-115
#[test]
fn a_call_that_returns_after_the_stop_changes_nothing() {
    let late = Duration::from_millis(700);
    let mut run = Run::start(
        "late",
        Some(Duration::from_millis(150)),
        &[("input-log-sync", late)],
    );
    for second in 2..=3 {
        run.apply(&step(second));
    }
    let waited = run.apply(&operator_step(4));
    assert!(waited < late / 2, "{waited:?}");
    let stop = assert_gave_up(run.stopped(), "late");
    let durable_then = run.log.session.durable_watermark().unwrap();
    let (log_then, evidence_then) = (run.log_len(), run.evidence_len());
    // The call returns, and then some.
    std::thread::sleep(late + Duration::from_millis(300));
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

// Derivation: the first record's write is held for 700 ms and the limit is 150 ms. The write is
// already in the call that does not return, so it lands on the disk when the call does (one
// record the stop did not count: the log is longer than the stop says by it and by no more),
// and nothing queued behind it is written.
// REQ: OA-REG-115
#[test]
fn a_write_that_returns_late_lands_alone_and_moves_no_count() {
    let late = Duration::from_millis(700);
    let mut run = Run::start(
        "late-write",
        Some(Duration::from_millis(150)),
        &[("input-log-write", late)],
    );
    for second in 2..=3 {
        run.apply(&step(second));
    }
    run.apply(&operator_step(4));
    let stop = assert_gave_up(run.stopped(), "late write");
    let durable_then = run.log.session.durable_watermark().unwrap();
    let (log_then, evidence_then) = (run.log_len(), run.evidence_len());
    std::thread::sleep(late + Duration::from_millis(300));
    assert_eq!(run.log.session.durable_watermark(), Some(durable_then));
    assert_eq!(run.evidence_len(), evidence_then);
    let landed = run.log_len() - log_then;
    // One input's records only: the three steps' records and the operator step's, a few hundred
    // bytes each, would be several thousand.
    assert!(landed < 4096, "the held write landed {landed} bytes");
    let summary = run.finish();
    assert_eq!(
        summary
            .durable
            .map(|d| (d.durable_cutoffs, d.durable_records)),
        Some(durable_then)
    );
    assert_eq!(stop.records, summary.records);
}

// Derivation: a call held for 2 s with the limit the engine has (10 s): the input that waits
// for it waits the 2 s and the log does not stop. A hang is not a slow disk.
// REQ: OA-REG-115
#[test]
fn a_two_second_stall_is_waited_for_and_does_not_stop_the_log() {
    let mut run = Run::start(
        "two-seconds",
        None,
        &[("input-log-sync", Duration::from_secs(2))],
    );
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
// evidence line). The write is held, so the 513th line finds the channel full: the log is stopped
// at once, no line waits at all, and the lines after it are applied and not logged.
// REQ: OA-REG-115
#[test]
fn a_full_queue_behind_a_hung_write_stops_the_log_at_once_and_no_line_waits() {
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
    let stall = Duration::from_secs(1);
    let mut run = Run::start("audit-write", None, &[("audit-write", stall)]);
    let held = run.apply(&pair_command(2));
    assert!(
        held >= stall * 4 / 5 && held < stall + Duration::from_secs(2),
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
