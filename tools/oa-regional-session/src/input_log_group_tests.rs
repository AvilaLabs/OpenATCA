//! The group commit (OA-REG-078): the sync of a cutoff's record runs on a writer thread behind the
//! step, the step does not wait for the disk, and what is shown, applied and written is what the
//! sequential form gives.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::durable_sync::{Pacing, SyncJob, CHANNEL_CUTOFFS};
use crate::input_log::{replay_log, Durable, Evidence, LogInput, SessionLog};
use crate::runtime::{regional_adaptation_sha256, regional_log_behind, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A sink whose sync (the job the writer thread runs) says it has started, then waits for the
/// test to say how it ends. The delay is the gate, not a sleep.
struct Gate {
    bytes: Vec<u8>,
    entered: Sender<()>,
    release: Arc<Mutex<Receiver<Result<(), String>>>>,
}

impl Write for Gate {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Durable for Gate {
    fn make_durable(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn prepare_sync(&mut self) -> std::io::Result<SyncJob> {
        let (entered, release) = (self.entered.clone(), Arc::clone(&self.release));
        Ok(Box::new(move || {
            let _ = entered.send(());
            let release = release.lock().unwrap();
            // A limit, so a test that fails before it releases the sync does not hang.
            match release.recv_timeout(Duration::from_secs(30)) {
                Ok(Err(why)) => Err(std::io::Error::other(why)),
                Ok(Ok(())) | Err(_) => Ok(()),
            }
        }))
    }
}

fn runtime() -> RegionalRuntime {
    new_runtime(centre_for(LoadVariant::Conus), profile_for(true), false).unwrap()
}

fn steps(count: u32) -> Vec<LogInput> {
    let load = ScaleLoad::new(LoadSpec {
        seed: 7,
        aircraft: 200,
        variant: LoadVariant::Conus,
    });
    (1..=count)
        .map(|second| LogInput::Step {
            batch: load.batch(second).unwrap(),
            stamp: crate::commands::read_stamp(),
        })
        .collect()
}

struct Gated {
    session: SessionLog<Gate>,
    entered: Receiver<()>,
    release: Sender<Result<(), String>>,
}

fn gated(runtime: &RegionalRuntime) -> Gated {
    let (entered_tx, entered) = channel();
    let (release, release_rx) = channel();
    let sink = Gate {
        bytes: Vec::new(),
        entered: entered_tx,
        release: Arc::new(Mutex::new(release_rx)),
    };
    let mut session =
        SessionLog::durable(regional_adaptation_sha256(runtime), sink, 100, 1 << 26).unwrap();
    session.group_commit().unwrap();
    Gated {
        session,
        entered,
        release,
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::yield_now();
    }
}

// Derivation: the writer is held on its first sync (a closed gate), so nothing after it can reach
// the disk. Six steps are applied on this thread while it is held. A step that waited for the disk
// would not return, and the 30 s limit on the gate would end the wait instead: the six steps
// finish in well under that, each publishes a frame, and the log holds nine records though none
// is on disk: the six steps and the three "log behind" records of the steps that find 3, 4 and 5
// cutoffs not on disk (past 2). Opening the gate then puts all of them on disk.
// REQ: OA-REG-078
#[test]
fn a_held_writer_does_not_hold_the_step() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    let started = Instant::now();
    for input in steps(6) {
        let applied = gate.session.apply_live(&mut runtime, &input);
        assert!(applied.frame.is_some(), "the step published a frame");
    }
    assert!(started.elapsed() < Duration::from_secs(20), "a step waited");
    gate.entered.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(gate.session.durable_watermark(), Some((0, 0)));
    assert_eq!(gate.session.log().records(), 9);
    for _ in 0..6 {
        gate.release.send(Ok(())).unwrap();
    }
    let drained = gate.session.drain_writer().unwrap();
    assert_eq!((drained.requested_cutoffs, drained.durable_cutoffs), (6, 6));
    assert_eq!(drained.durable_records, 9);
    assert!(gate.session.stop().is_none());
}

// Derivation: with the writer held, the cutoffs not on disk as the nth step is written are n - 1
// (the first held, the rest queued). The line is raised past 2, so by the fourth step (3 behind),
// and the runtime carries 3. Opening the gate puts all four on disk, with the one "log behind"
// record, five records; the fifth step then finds 0 behind, which is at or under the cleared
// level, and the line is gone.
// REQ: OA-REG-078
#[test]
fn log_behind_is_raised_past_two_seconds_and_cleared_when_the_writer_has_caught_up() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    let mut seen = Vec::new();
    for input in steps(4) {
        gate.session.apply_live(&mut runtime, &input);
        seen.push(regional_log_behind(&runtime));
    }
    assert_eq!(seen, [None, None, None, Some(3)]);
    // The strip is given the same figure at the cutoff's frame.
    assert_eq!(
        crate::runtime::regional_log_behind_notice(&runtime),
        Some(3)
    );
    for _ in 0..5 {
        gate.release.send(Ok(())).unwrap();
    }
    wait_until("the writer to catch up", || {
        gate.session.durable_watermark() == Some((4, 5))
    });
    gate.session.apply_live(&mut runtime, &steps(5).remove(4));
    assert_eq!(regional_log_behind(&runtime), None);
    assert_eq!(crate::runtime::regional_log_behind_notice(&runtime), None);
    let drained = gate.session.drain_writer().unwrap();
    assert_eq!(drained.behind.episodes, 1);
    assert_eq!(drained.behind.max_lag, 3);
    assert!(!drained.behind.open_at_end);
}

// Derivation: the first sync is held in the writer and CHANNEL_CUTOFFS more fit in the channel, so
// step CHANNEL_CUTOFFS + 2 finds the disk ten seconds behind. The step waits for its share of the
// second (50 ms) and no longer, the log is stopped where it stands with the disk not answering, and
// the picture goes on.
// REQ: OA-REG-078
#[test]
fn a_full_channel_stops_the_log_within_the_share_of_the_step_and_the_step_goes_on() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    let all = steps(CHANNEL_CUTOFFS as u32 + 2);
    let (last, first) = all.split_last().unwrap();
    for input in first {
        gate.session.apply_live(&mut runtime, input);
    }
    assert!(gate.session.stop().is_none());
    let began = Instant::now();
    let applied = gate.session.apply_live(&mut runtime, last);
    assert!(
        began.elapsed() < crate::durable_sync::STEP_WAIT * 10,
        "{:?}",
        began.elapsed()
    );
    assert!(applied.frame.is_some(), "the picture is published");
    let stop = gate.session.stop().cloned().expect("the log stopped");
    assert!(stop.reason.contains("did not answer"), "{}", stop.reason);
    for _ in 0..all.len() {
        let _ = gate.release.send(Ok(()));
    }
    let drained = gate.session.drain_writer().unwrap();
    assert!(drained.abandoned);
    assert_eq!(drained.behind.full_waits, 1);
}

// Derivation: the first sync is held in the writer and CHANNEL_CUTOFFS more fit in the channel, so
// step CHANNEL_CUTOFFS + 2 finds no room. It waits (does not return) while the gate is closed,
// and when the gate opens it goes on: every record reaches the disk, and the wait is counted once.
// With the writer held the steps from the fourth on each find a longer lag than the one before, so
// each is preceded by a "log behind" record: the log holds the twelve steps and nine of those.
// REQ: OA-REG-078
#[test]
fn an_unpaced_full_channel_holds_the_step_and_counts_it_and_no_record_is_lost() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    gate.session.set_pacing(Pacing::Unpaced);
    let all = steps(CHANNEL_CUTOFFS as u32 + 2);
    let (last, first) = all.split_last().unwrap();
    for input in first {
        gate.session.apply_live(&mut runtime, input);
    }
    let returned = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            gate.session.apply_live(&mut runtime, last);
            returned.store(true, Ordering::SeqCst);
        });
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            assert!(!returned.load(Ordering::SeqCst), "the step did not wait");
            std::thread::yield_now();
        }
        for _ in 0..all.len() {
            gate.release.send(Ok(())).unwrap();
        }
        call.join().unwrap();
    });
    let drained = gate.session.drain_writer().unwrap();
    assert_eq!(drained.durable_cutoffs, all.len() as u64);
    assert_eq!(drained.behind.full_waits, 1);
    assert_eq!(gate.session.log().records(), 2 * all.len() as u64 - 3);
}

/// A runtime that keeps the entry audit file in `dir`, and a first step whose batch holds an
/// operator request (a command pattern of the operator tests: a registry of principal 51).
fn audited(dir: &std::path::Path) -> (RegionalRuntime, LogInput, std::path::PathBuf) {
    let mut runtime = runtime();
    let path = dir.join("entry-audit.log");
    crate::runtime::regional_set_entry_audit(
        &mut runtime,
        crate::alert_control::AlertControlAudit {
            audit_log: path.clone(),
            checkpoint: oa_audit_core::genesis(),
            registry: oa_audit_core::parse_principal_registry(
                b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n51\toperate\n",
            )
            .unwrap(),
        },
    );
    let LogInput::Step { mut batch, stamp } = steps(1).remove(0) else {
        unreachable!("steps builds steps")
    };
    let mut event = batch.events[0];
    event.kind = crate::input::EventKind::Operator(crate::input::OperatorCommand {
        plan_id: *b"PLAN00000001",
        target_generation: 0,
        view_sequence: 0,
        actor_unit: 51,
        intent: oa_display::interaction::Intent::ClearInterimAltitude,
    });
    event.source = crate::input::SourceKind::Flight;
    batch.events.push(event);
    (runtime, LogInput::Step { batch, stamp }, path)
}

// Derivation: a step whose batch holds an audited operator request waits for its own record to be
// on disk before the entry audit record is written (the audit record may not precede its input).
// With the writer held, the call does not return and no audit file exists; once the gate opens it
// returns, the record is on disk (watermark 1) and the audit file exists. This is the order of a run
// with nobody at it, which is every run that writes its audit records in the step: a paced one waits
// for its share of the second and then writes the audit record behind an input that is not on disk
// (the next test).
// REQ: OA-REG-078
#[test]
fn an_audited_command_is_acknowledged_only_after_its_record_is_durable() {
    let dir = std::env::temp_dir().join(format!("oa-group-audited-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (mut runtime, input, path) = audited(&dir);
    let mut gate = gated(&runtime);
    gate.session.set_pacing(Pacing::Unpaced);
    let released = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            gate.session.apply_live(&mut runtime, &input);
            released.store(true, Ordering::SeqCst);
        });
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            assert!(!released.load(Ordering::SeqCst), "acknowledged too early");
            assert!(!path.exists(), "an audit record before its input");
            std::thread::yield_now();
        }
        gate.release.send(Ok(())).unwrap();
        call.join().unwrap();
    });
    assert!(path.exists(), "the audit record was written after the wait");
    assert_eq!(gate.session.durable_watermark().unwrap().0, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the same step in a paced run, with the writer held for good. The picture is not kept: the
// step returns with its frame, the audit record is written, and neither it nor its input is known to be
// on disk, which the ticket says (no result yet, and the watermark at 0). With the disk let go both
// are, and the ticket says so.
// REQ: OA-REG-115
#[test]
fn an_audited_step_of_a_paced_run_does_not_keep_the_picture_and_says_its_record_is_not_on_disk() {
    let dir = std::env::temp_dir().join(format!("oa-group-paced-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (mut runtime, input, path) = audited(&dir);
    let mut gate = gated(&runtime);
    assert_eq!(gate.session.pacing(), Some(Pacing::Paced));
    let applied = gate.session.apply_live(&mut runtime, &input);
    assert!(applied.frame.is_some(), "the picture is published");
    assert!(path.exists(), "the audit record is written");
    assert_eq!(gate.session.durable_watermark(), Some((0, 0)));
    let ticket = gate.session.take_audit_ticket().expect("a ticket");
    assert_eq!(gate.session.audit_ticket_state(ticket), None);
    gate.release.send(Ok(())).unwrap();
    wait_until("the audit sync", || {
        gate.session.audit_ticket_state(ticket) == Some(Ok(()))
    });
    assert_eq!(gate.session.durable_watermark().unwrap().0, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the first sync fails. The failure is read at the next input, which closes the log
// where it stands (the records held), and every input after it is applied and counted as not
// logged, with its frame published, as for any failed sync.
// REQ: OA-REG-078
#[test]
fn a_sync_that_fails_behind_the_step_closes_the_log_at_the_next_input() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    gate.release.send(Err("disk gone".into())).unwrap();
    let all = steps(12);
    let mut frames = Vec::new();
    let mut inputs = all.iter();
    // Until the writer has reported the failure, the steps are logged.
    for input in inputs.by_ref() {
        frames.push(gate.session.apply_live(&mut runtime, input).frame.is_some());
        if gate.session.stop().is_some() {
            break;
        }
        std::thread::yield_now();
    }
    let stop = gate.session.stop().cloned().expect("logging stopped");
    assert!(stop.reason.contains("disk gone"), "{}", stop.reason);
    let before = gate.session.unlogged();
    for input in inputs.take(2) {
        frames.push(gate.session.apply_live(&mut runtime, input).frame.is_some());
    }
    assert!(frames.iter().all(|published| *published));
    assert_eq!(gate.session.unlogged(), before + 2);
    for _ in 0..12 {
        let _ = gate.release.send(Ok(()));
    }
    let drained = gate.session.drain_writer().unwrap();
    assert_eq!(drained.failure.as_deref(), Some("disk gone"));
    assert_eq!(drained.durable_cutoffs, 0);
}

// Derivation: grouping the sync changes when the disk is told, not what is logged or shown. Ten
// steps through the sequential form and through the group commit give the same frames, pixels,
// evidence lines, log bytes and chain tail.
// REQ: OA-REG-078
#[test]
fn the_group_commit_gives_the_bytes_evidence_and_frames_of_the_sequential_form() {
    let inputs = steps(10);
    let mut results = Vec::new();
    for grouped in [false, true] {
        let mut runtime = runtime();
        let mut session = SessionLog::durable(
            regional_adaptation_sha256(&runtime),
            Vec::new(),
            100,
            1 << 26,
        )
        .unwrap();
        if grouped {
            session.group_commit().unwrap();
        }
        let seen: Vec<_> = inputs
            .iter()
            .map(|input| {
                let applied = if grouped {
                    session.apply_live(&mut runtime, input)
                } else {
                    session.apply_live_sequential(&mut runtime, input)
                };
                (
                    applied.evidence.line(),
                    format!("{:?}", applied.frame),
                    crate::runtime::regional_pixels(&runtime)
                        .ok()
                        .map(<[u8]>::to_vec),
                )
            })
            .collect();
        let drained = session.drain_writer();
        assert_eq!(drained.is_some(), grouped);
        let log = session.into_log();
        let (tail, syncs) = (log.tail(), log.syncs());
        results.push((seen, tail, syncs, log.into_inner()));
    }
    assert_eq!(results[0].2, 10);
    assert_eq!(results[0], results[1]);
}

// Derivation: the "log behind" line is on the console in the live run, so it is in the frames the
// live run's evidence has the digests of; a replay that did not show it would give other digests.
// The line is therefore a record of the log, written before the cutoff it first shows at. Five
// steps with the writer held show it at the fourth (3 behind) and clear it at the fifth, so the
// log holds two more records than steps; replaying it gives the evidence of every record, the
// notices' included, line for line.
// REQ: OA-REG-078
#[test]
fn a_log_behind_line_shown_live_is_a_record_and_a_replay_gives_the_same_evidence() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    let mut live = Vec::new();
    let all = steps(5);
    for (n, input) in all.iter().enumerate() {
        if n == 4 {
            for _ in 0..5 {
                gate.release.send(Ok(())).unwrap();
            }
            wait_until("the writer to catch up", || {
                gate.session.durable_watermark() == Some((4, 5))
            });
        }
        let applied = gate.session.apply_live(&mut runtime, input);
        for notice in gate.session.take_notice_evidence() {
            live.push(notice.line());
        }
        live.push(applied.evidence.line());
    }
    assert_eq!(live.len(), 7, "{live:?}");
    assert!(live[3].contains("log behind 3 s"), "{live:?}");
    assert!(live[5].contains("log caught up"), "{live:?}");
    gate.session.drain_writer().unwrap();
    let bytes = gate.session.into_log().into_inner().bytes;
    let mut fresh = self::runtime();
    let replayed = replay_log(&mut fresh, &bytes).unwrap();
    let replayed: Vec<_> = replayed.iter().map(Evidence::line).collect();
    assert_eq!(live, replayed);
}

/// An operator command the session audits (refused for want of an open alert, which is audited too).
fn pair_command(second: i64) -> LogInput {
    LogInput::AlertControl(crate::alert_control::AlertControlCommand {
        principal: 51,
        time_ns: u64::try_from(second * 1_000_000_000).unwrap(),
        reason: "SECTOR COORDINATION".to_owned(),
        role: None,
        request: crate::alert_control::AlertControlRequest::PairSuppress {
            addr_a: 1,
            addr_b: 2,
            duration_ns: 60_000_000_000,
        },
    })
}

// Derivation: an audited command is not a cutoff, so its record on the entry audit chain is the
// one thing it has to wait for, and it does not: with the writer held on an earlier sync the call
// returns at once (the hold lasts 30 s, so a call that waited would take that long), the record is
// written (the file exists) and the input leaves a ticket. The ticket says the record is not yet on
// disk while the gate is closed and that it is once the gate opens and the sync has run; a second
// reading of the ticket's state with no ticket is an error of the caller, so only the first is made.
// REQ: OA-REG-078
#[test]
fn an_audited_command_returns_at_once_and_its_ticket_is_durable_only_once_its_sync_has_run() {
    let dir = std::env::temp_dir().join(format!("oa-group-audit-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (mut runtime, _, path) = audited(&dir);
    let mut gate = gated(&runtime);
    let release = gate.session.hold_writer_for_test();
    let started = Instant::now();
    gate.session.apply_live(&mut runtime, &pair_command(1));
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the command waited"
    );
    assert!(path.exists(), "the audit record was written");
    let ticket = gate
        .session
        .take_audit_ticket()
        .expect("a sync was left to the writer");
    assert!(
        gate.session.take_audit_ticket().is_none(),
        "a ticket is taken once"
    );
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        assert_eq!(
            gate.session.audit_ticket_state(ticket),
            None,
            "durable too early"
        );
        std::thread::yield_now();
    }
    release.send(()).unwrap();
    wait_until("the audit sync to run", || {
        gate.session.audit_ticket_state(ticket) == Some(Ok(()))
    });
    assert!(gate.session.stop().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the console's next step for a command shown as recording. A sync that has run is
// accepted whatever the age; one that failed is a failure whatever the age; one still waiting is
// waited for until ten seconds (9.999 s is still waiting, 10 s is late), says late once, and then
// waits again.
// REQ: OA-REG-078
#[test]
fn a_recording_still_not_on_disk_is_late_at_ten_seconds_and_says_so_once() {
    use crate::input_log_file::{recording_step, RecordingStep};
    let s = Duration::from_secs;
    assert_eq!(
        recording_step(Some(&Ok(())), s(30), true),
        RecordingStep::Accepted
    );
    assert_eq!(
        recording_step(Some(&Ok(())), s(0), false),
        RecordingStep::Accepted
    );
    assert_eq!(
        recording_step(Some(&Err("x".into())), s(0), false),
        RecordingStep::Failed
    );
    assert_eq!(recording_step(None, s(0), false), RecordingStep::Wait);
    assert_eq!(
        recording_step(None, Duration::from_millis(9_999), false),
        RecordingStep::Wait
    );
    assert_eq!(recording_step(None, s(10), false), RecordingStep::Late);
    assert_eq!(recording_step(None, s(60), true), RecordingStep::Wait);
}

// Derivation: leaving the audit chain's sync to the writer changes when the disk is told, not what
// is written. The same three commands and two steps through the sequential form and through the
// group commit leave the same bytes in the audit file, record for record.
// REQ: OA-REG-078
#[test]
fn the_audit_chain_has_the_bytes_of_the_sequential_form_when_its_sync_is_left_to_the_writer() {
    let mut files = Vec::new();
    for grouped in [false, true] {
        let dir = std::env::temp_dir().join(format!(
            "oa-group-audit-bytes-{grouped}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mut runtime, _, path) = audited(&dir);
        let mut session = SessionLog::durable(
            regional_adaptation_sha256(&runtime),
            Vec::new(),
            100,
            1 << 26,
        )
        .unwrap();
        if grouped {
            session.group_commit().unwrap();
        }
        let plain = steps(2);
        for input in [
            pair_command(1),
            plain[0].clone(),
            pair_command(2),
            pair_command(3),
            plain[1].clone(),
        ] {
            session.apply_live(&mut runtime, &input);
        }
        session.drain_writer();
        // seal-allow: test reads back a file it wrote in its temp dir
        files.push(std::fs::read(&path).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(files[0].len() > 500, "{} bytes", files[0].len());
    assert_eq!(files[0], files[1]);
}
