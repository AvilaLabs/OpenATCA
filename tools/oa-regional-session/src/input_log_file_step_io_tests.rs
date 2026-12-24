//! The step thread does not call the disk for the input log or its evidence (row w2-67): what they
//! hold is the bytes it was before, and a file operation that stalls does not hold the caller, except
//! where an input has to wait for the writer: a cutoff at the lag limit, and an input that waits for its
//! own record and the audit sync. Those waits end at the writer's limit (OA-REG-115, and
//! `input_log_file_wait_tests.rs`), not at the end of the call, and the entry audit's own write is made on
//! the step thread and is not bounded.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::{FileLog, RollingConfig};
use crate::durable_sync::SyncJob;
use crate::input_log::{Durable, LogInput, SessionLog};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_recovery::second_stamp;
use crate::scale_run::{centre_for, new_runtime, profile_for};
use crate::step_io::{arm_held_after, take_stall, Release};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The seconds of inputs made while the call is held: fewer than the log may fall behind, so no
/// input has a reason to wait.
const BESIDE: u32 = 3;
/// The longest the call is held, after which an input is taken to wait for it. The inputs take a
/// fraction of a second.
const HELD_AT_MOST: Duration = Duration::from_secs(60);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-log-step-io-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

fn step(second: u32) -> LogInput {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 60,
        variant: LoadVariant::Conus,
    });
    LogInput::Step {
        batch: load.batch(second).unwrap(),
        stamp: second_stamp(second),
    }
}

/// An operator command the session audits (refused for want of an open alert, which is audited too).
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

/// Seconds of the run whose bytes are compared, and console lines in each: enough records for the
/// evidence writer's buffer to fill, and the chunks to roll and be removed, several times.
const SECONDS: u32 = 8;
const LINES: u32 = 40;

fn start(dir: &Path, rolling: bool, runtime: &mut RegionalRuntime) -> FileLog {
    let adaptation = regional_adaptation_sha256(runtime);
    let mut log = if rolling {
        FileLog::create_rolling(
            adaptation,
            RollingConfig {
                dir: dir.to_path_buf(),
                chunk_syncs: 2,
                keep: 3,
                cap_bytes: u64::MAX,
            },
        )
        .unwrap()
        .0
    } else {
        FileLog::create(&dir.join("run.log"), adaptation).unwrap()
    };
    log.side_mut().entry_audit_path = Some(dir.join("entry-audit.log"));
    log
}

fn inputs(second: u32) -> Vec<LogInput> {
    let mut inputs = vec![step(second), pair_command(second)];
    inputs.extend((0..LINES).map(|line| LogInput::Console(format!("ZZ {second} {line}"))));
    inputs
}

fn set_audit() -> LogInput {
    LogInput::SetAudit {
        registry: crate::entry_audit::local_unit_registry_text().to_vec(),
    }
}

/// Every file of `dir`, by name, with the digest of its bytes, but the `durable` line, which states the
/// writer's own counts, and the lock, which says nothing.
fn digests(dir: &Path) -> Vec<(String, String)> {
    // seal-allow: test lists the files it wrote in its temp dir
    let mut files: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| {
            // seal-allow: test reads back a file it wrote in its temp dir
            let bytes = std::fs::read(entry.path()).unwrap();
            let digest: String = oa_sha256::sha256(&bytes)
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect();
            (entry.file_name().to_string_lossy().into_owned(), digest)
        })
        .collect();
    files.retain(|(name, _)| !name.contains("durable") && !name.ends_with(".lock"));
    files.sort();
    files
}

/// The run of `inputs` with the sync beside the step, the form that writes on the caller's thread.
fn beside(name: &str, rolling: bool) -> Vec<(String, String)> {
    let dir = scratch(name);
    let mut runtime = runtime();
    let mut log = start(&dir, rolling, &mut runtime);
    log.sync_beside_step();
    log.apply_strict(&mut runtime, &set_audit()).unwrap();
    for second in 1..=SECONDS {
        for input in inputs(second) {
            log.apply(&mut runtime, &input);
        }
    }
    let summary = log.finish();
    assert_eq!(summary.stop, None);
    let files = digests(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    files
}

fn owned(files: &[(&str, &str)]) -> Vec<(String, String)> {
    files
        .iter()
        .map(|(name, digest)| ((*name).to_owned(), (*digest).to_owned()))
        .collect()
}

// Derivation: the digests are those the files had when every write was made by the step thread,
// taken from a run of this test before the writes moved to the writer thread (9c016cf). Re-recorded for the frame's
// `terrain_inhibits` field (OA-CA-062): the evidence state digest hashes the frame's debug text, which now holds it;
// the log, the audit chain and evidence-000005 are unchanged.
// Re-recorded again (15 Dec 2026, OA-CA-078) for the frame's `untracked_pairs` field, which the same digest hashes;
// the log, the audit chain and evidence-000005 are unchanged.
// Re-recorded again for the beacon operation (OA-FLT-083): the frame text prints the flight statistics, whose refusal
// table gained 13 slots (the operation count 21 to 22). With the last 13 values of that one array left out of the text
// the digests of the row above are reproduced (checked); only the evidence digests move, the log and the audit chain
// do not.
// Re-recorded again for the feed owner change and the altitude form not carried (row w5-03): the frame text prints the
// flight statistics, which gained two counters (`feed_owner_changes`, `altitude_forms_not_carried`); only the evidence
// digests move, and the log and the audit chain do not (checked).
// Re-recorded again (17 Dec 2026) for the status-strip safety row 8 -> 10 px for legibility (OA-DIF-030), frame 1200 x 604: the evidence digests hash the picture, which moves; the log and the audit chain
// do not (checked).
// REQ: OA-REG-097
#[test]
fn the_log_evidence_and_audit_chain_have_the_bytes_they_had_before_the_writes_moved() {
    let audit = ("entry-audit.log", "755d9a28aeae3fb3");
    assert_eq!(
        beside("plain-before", false),
        owned(&[
            audit,
            ("run.log", "c30bcd7739b862cb"),
            ("run.log.evidence", "e4b48c28e82edf4d"),
        ])
    );
    assert_eq!(
        beside("rolling-before", true),
        owned(&[
            audit,
            ("evidence-000005.gz", "458c5a203299dd32"),
            ("evidence-000006.gz", "c5d18533716cc7c4"),
            ("evidence-000007.gz", "d41729412ce689d6"),
            ("log-000005.gz", "c4a301db77b1ff05"),
            ("log-000006.gz", "89630f65057ab43c"),
            ("log-000007.gz", "6bc165f39bfc9c74"),
        ])
    );
}

// Derivation: the same inputs through the group commit, each cutoff applied once the one before is
// on disk so no "log behind" record is made, leave the files of the run that wrote on the step
// thread, byte for byte.
// REQ: OA-REG-097
#[test]
fn the_writer_thread_leaves_the_bytes_the_step_thread_left() {
    for (name, rolling) in [("plain-behind", false), ("rolling-behind", true)] {
        let dir = scratch(name);
        let mut runtime = runtime();
        let mut log = start(&dir, rolling, &mut runtime);
        log.apply_strict(&mut runtime, &set_audit()).unwrap();
        for second in 1..=SECONDS {
            for input in inputs(second) {
                log.apply(&mut runtime, &input);
                if matches!(input, LogInput::Step { .. }) {
                    let until = Instant::now() + Duration::from_secs(20);
                    while log.session.durable_watermark().unwrap().0 < u64::from(second) {
                        assert!(Instant::now() < until, "the writer did not catch up");
                        std::thread::yield_now();
                    }
                }
            }
        }
        assert_eq!(log.finish().stop, None);
        assert_eq!(
            digests(&dir),
            beside(&format!("{name}-beside"), rolling),
            "{name}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Lets the held call go on when the sender is dropped, as it is when the test fails too, or after
/// [`HELD_AT_MOST`], and then says so: an input that waits for the call comes back only after that.
fn let_go_in_the_end(held: &Release) -> (Sender<()>, Arc<AtomicBool>) {
    let (passed, told) = std::sync::mpsc::channel();
    let let_go = Arc::new(AtomicBool::new(false));
    let (held, says) = (held.clone(), Arc::clone(&let_go));
    std::thread::spawn(move || {
        let too_long = told.recv_timeout(HELD_AT_MOST) == Err(RecvTimeoutError::Timeout);
        says.store(too_long, Ordering::Release);
        held.release();
    });
    (passed, let_go)
}

/// Runs a log with the first call of the operation `label` held, and gives it the inputs of
/// [`BESIDE`] seconds while the call is held: each comes back before the call does. That is an order
/// of two events and no time, so a pause of the machine, or the audit chain's own file calls on the
/// step thread, which take what the disk takes, are not taken for a wait. The step's own count of
/// its waits for the writer, which end by themselves in a paced run, does not move.
fn assert_no_input_waits(name: &str, rolling: bool, label: &'static str) {
    let dir = scratch(name);
    let mut runtime = runtime();
    let mut log = start(&dir, rolling, &mut runtime);
    // The writer is not given up while the call is held.
    log.set_writer_limit_for_test(HELD_AT_MOST * 2);
    log.apply_strict(&mut runtime, &set_audit()).unwrap();
    let held = arm_held_after(&dir, label, 0);
    let (passed, let_go) = let_go_in_the_end(&held);
    let (mut second, mut beside) = (0, 0);
    while beside < BESIDE {
        second += 1;
        assert!(second <= 2 * SECONDS, "the run never reached {label}");
        beside += u32::from(held.held());
        for (at, input) in inputs(second).iter().enumerate() {
            let (before, waits) = (Instant::now(), log.session.step_waited());
            log.apply(&mut runtime, input);
            let (took, waited) = (before.elapsed(), log.session.step_waited());
            assert!(
                !let_go.load(Ordering::Acquire) && waited == waits,
                "input {at} of second {second} waited for the held {label}: it took {took:?}, \
                 {waited:?} of it in the step's own waits for the writer"
            );
        }
        // The writer gets to the call, or through this second, before the next.
        while !held.held() && log.durable_cutoffs_for_test() < u64::from(second) {
            assert!(log.session.stop().is_none(), "the log stopped");
            std::thread::yield_now();
        }
    }
    drop(passed);
    let summary = log.finish();
    let thread = take_stall(&dir, label).expect("the call was held");
    assert_eq!(summary.stop, None);
    assert_ne!(
        thread,
        std::thread::current().id(),
        "{label} ran on the step thread"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-097
#[test]
fn a_stalled_log_write_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_log_write_does_not_hold_the_step",
        false,
        "input-log-write",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_log_sync_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_log_sync_does_not_hold_the_step",
        false,
        "input-log-sync",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_evidence_write_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_evidence_write_does_not_hold_the_step",
        false,
        "evidence-write",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_chunk_write_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_chunk_write_does_not_hold_the_step",
        true,
        "input-log-write",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_chunk_sync_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_chunk_sync_does_not_hold_the_step",
        true,
        "input-log-sync",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_chunk_create_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_chunk_create_does_not_hold_the_step",
        true,
        "input-log-create",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_chunk_removal_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_chunk_removal_does_not_hold_the_step",
        true,
        "input-log-remove",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_evidence_chunk_write_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_evidence_chunk_write_does_not_hold_the_step",
        true,
        "evidence-write",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_evidence_chunk_create_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_evidence_chunk_create_does_not_hold_the_step",
        true,
        "evidence-create",
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_evidence_chunk_removal_does_not_hold_the_step() {
    assert_no_input_waits(
        "a_stalled_evidence_chunk_removal_does_not_hold_the_step",
        true,
        "evidence-remove",
    );
}

/// A log sink whose write of record `fail_at` (counted from 0) fails, on the caller's thread or
/// on the writer's. The header is write 0 of the file, so it is write `fail_at + 1` that fails.
struct Failing {
    state: Arc<Mutex<(usize, Vec<u8>)>>,
    fail_at: usize,
    queued: bool,
    pending: Vec<Vec<u8>>,
}

fn put(state: &Mutex<(usize, Vec<u8>)>, fail_at: usize, bytes: &[u8]) -> std::io::Result<()> {
    let mut state = state.lock().unwrap();
    let write = state.0;
    state.0 += 1;
    if write == fail_at + 1 {
        return Err(std::io::Error::other("disk gone"));
    }
    state.1.extend_from_slice(bytes);
    Ok(())
}

impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.queued {
            self.pending.push(buf.to_vec());
        } else {
            put(&self.state, self.fail_at, buf)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Durable for Failing {
    fn make_durable(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn set_queued(&mut self, queued: bool) {
        self.queued = queued;
    }

    fn take_write(&mut self) -> Option<(SyncJob, u64)> {
        let writes = std::mem::take(&mut self.pending);
        let (state, fail_at) = (Arc::clone(&self.state), self.fail_at);
        (!writes.is_empty()).then(|| -> (SyncJob, u64) {
            let job = Box::new(move || writes.iter().try_for_each(|b| put(&state, fail_at, b)));
            (job, 0)
        })
    }
}

// Derivation: the write of record 5 fails. On the step thread that stops the log at 5 records,
// and that input and every one after it are counted as not logged. On the writer thread the same
// write fails after later records may have been handed over: once it is read the log holds the
// same 5 records, the same bytes and tail, and counts the same inputs as not logged.
// REQ: OA-REG-097
#[test]
fn a_record_the_writer_cannot_write_is_handled_as_one_the_step_could_not() {
    let mut seen = Vec::new();
    for grouped in [false, true] {
        let mut runtime = runtime();
        let state = Arc::new(Mutex::new((0, Vec::new())));
        let sink = Failing {
            state: Arc::clone(&state),
            fail_at: 5,
            queued: false,
            pending: Vec::new(),
        };
        let adaptation = regional_adaptation_sha256(&runtime);
        let mut session = SessionLog::durable(adaptation, sink, 1_000, 1 << 30).unwrap();
        if grouped {
            session.group_commit().unwrap();
        }
        for second in 1..=3 {
            for input in [step(second), LogInput::Console("ZZ".into())] {
                if grouped {
                    session.apply_live(&mut runtime, &input);
                } else {
                    session.apply_live_sequential(&mut runtime, &input);
                }
            }
        }
        session.drain_writer();
        let stop = session.stop().cloned().expect("the log stopped");
        let log = session.log();
        let bytes = state.lock().unwrap().1.clone();
        seen.push((stop, session.unlogged(), log.records(), log.tail(), bytes));
    }
    assert_eq!(seen[0].0.records, 5);
    assert_eq!(seen[0].0.reason, "input log write failed: disk gone");
    assert_eq!(seen[0].1, 1);
    assert_eq!(seen[0], seen[1]);
}

// Derivation: an evidence line that cannot be written closes the log. On the writer thread the
// failure is read at the next input, with the reason the step thread's own failure gives, and no
// record is appended after that.
// REQ: OA-REG-097
#[test]
fn an_evidence_write_that_fails_on_the_writer_closes_the_log() {
    let mut runtime = runtime();
    let adaptation = regional_adaptation_sha256(&runtime);
    let mut session = SessionLog::durable(adaptation, Vec::new(), 1_000, 1 << 30).unwrap();
    session.group_commit().unwrap();
    session.apply_live(&mut runtime, &step(1));
    session
        .write_behind(Box::new(|| Err(std::io::Error::other("disk gone"))), 0)
        .unwrap();
    let (ran, after) = std::sync::mpsc::channel();
    session
        .write_behind(
            Box::new(move || {
                let _ = ran.send(());
                Ok(())
            }),
            0,
        )
        .unwrap();
    after.recv_timeout(Duration::from_secs(20)).unwrap();
    session.apply_live(&mut runtime, &step(2));
    let stop = session.stop().expect("the log stopped");
    assert_eq!(stop.reason, "evidence write failed: disk gone");
    assert_eq!((stop.records, session.log().records()), (1, 1));
    assert_eq!(session.unlogged(), 1);
}
