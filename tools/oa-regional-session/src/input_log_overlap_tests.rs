//! The sync of a cutoff's record runs beside the step and the frame waits for it: a good sync, a
//! failed one, a panic in the step, and the same bytes, evidence and frames as the sequential form.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use crate::input_log::{Durable, LogInput, SessionLog};
use crate::runtime::{regional_adaptation_sha256, RegionalRuntime};
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_run::{centre_for, new_runtime, profile_for};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

/// A sink whose sync says it has started, then waits for the test to say how it ends.
struct Gate {
    bytes: Vec<u8>,
    entered: Sender<()>,
    release: Receiver<Result<(), String>>,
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
        let _ = self.entered.send(());
        // A limit, so a test whose assertion fails before it releases the sync fails and never hangs.
        match self.release.recv_timeout(Duration::from_secs(30)) {
            Ok(Err(why)) => Err(std::io::Error::other(why)),
            Ok(Ok(())) | Err(_) => Ok(()),
        }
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
        release: release_rx,
    };
    let session =
        SessionLog::durable(regional_adaptation_sha256(runtime), sink, 100, 1 << 26).unwrap();
    Gated {
        session,
        entered,
        release,
    }
}

/// What a run of inputs left behind, to compare two forms.
fn trace(
    session: &mut SessionLog<Vec<u8>>,
    runtime: &mut RegionalRuntime,
    inputs: &[LogInput],
    overlapped: bool,
) -> Vec<(String, String, Option<Vec<u8>>)> {
    inputs
        .iter()
        .map(|input| {
            let applied = if overlapped {
                session.apply_live(runtime, input)
            } else {
                session.apply_live_sequential(runtime, input)
            };
            (
                applied.evidence.line(),
                format!("{:?}", applied.frame),
                crate::runtime::regional_pixels(runtime)
                    .ok()
                    .map(<[u8]>::to_vec),
            )
        })
        .collect()
}

// A good sync: the step finishes while the sync is held, and the frame still waits for it.
// REQ: OA-REG-078
#[test]
fn the_frame_is_not_released_before_the_sync_finishes() {
    let mut runtime = runtime();
    let mut gate = gated(&runtime);
    let input = steps(1).remove(0);
    let released = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            let applied = gate.session.apply_live(&mut runtime, &input);
            released.store(true, Ordering::SeqCst);
            applied.frame.is_some()
        });
        gate.entered
            .recv_timeout(Duration::from_secs(20))
            .expect("the sync started");
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !released.load(Ordering::SeqCst),
            "the frame left before the sync finished"
        );
        gate.release.send(Ok(())).unwrap();
        assert!(call.join().unwrap(), "the step published a frame");
    });
    assert!(gate.session.stop().is_none());
    assert_eq!(gate.session.log().syncs(), 1);
}

// A failed sync: the same stop, count, evidence, frame and next step as the sequential form.
// REQ: OA-REG-078
#[test]
fn a_failed_sync_ends_as_it_does_in_the_sequential_form() {
    let inputs = steps(3);
    let run = |overlapped: bool| {
        let mut runtime = runtime();
        let mut gate = gated(&runtime);
        gate.release.send(Err("disk gone".into())).unwrap();
        let mut seen = Vec::new();
        for input in &inputs {
            let applied = if overlapped {
                gate.session.apply_live(&mut runtime, input)
            } else {
                gate.session.apply_live_sequential(&mut runtime, input)
            };
            seen.push((
                applied.evidence.line(),
                format!("{:?}", applied.frame),
                crate::runtime::regional_pixels(&runtime)
                    .ok()
                    .map(<[u8]>::to_vec),
            ));
        }
        let stop = gate.session.stop().cloned();
        let unlogged = gate.session.unlogged();
        let (records, failures, syncs) = {
            let log = gate.session.log();
            (log.records(), log.failures(), log.syncs())
        };
        (seen, stop, unlogged, records, failures, syncs)
    };
    let (sequential, overlapped) = (run(false), run(true));
    assert_eq!(sequential, overlapped);
    let stop = overlapped.1.expect("logging stopped");
    assert!(stop.reason.contains("disk gone"), "{}", stop.reason);
    assert_eq!(
        (overlapped.2, overlapped.4),
        (2, 1),
        "two inputs unlogged, one failure counted"
    );
    assert!(
        overlapped.0[0].1.starts_with("Some("),
        "the step that met the failure published"
    );
}

// A panic in the step: the worker is joined, its outcome recorded, and the step's panic goes on.
// REQ: OA-REG-078
#[test]
fn a_panic_in_the_step_joins_the_worker_and_records_the_sync() {
    for sync_fails in [false, true] {
        let runtime = runtime();
        let mut gate = gated(&runtime);
        gate.release
            .send(if sync_fails {
                Err("disk gone".into())
            } else {
                Ok(())
            })
            .unwrap();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            gate.session
                .overlapped::<()>(<Gate as Durable>::make_durable, false, |_side| {
                    panic!("step failed")
                })
        }));
        let payload = outcome.expect_err("the step's panic surfaces");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"step failed"));
        assert!(
            gate.entered.try_recv().is_ok(),
            "the sync ran and was joined"
        );
        match (sync_fails, gate.session.stop()) {
            (false, None) => assert_eq!(gate.session.log().syncs(), 1),
            (true, Some(stop)) => assert!(stop.reason.contains("disk gone"), "{}", stop.reason),
            other => panic!("unexpected outcome {other:?}"),
        }
    }
}

// The log bytes, evidence lines, frames and pixels of a run are those of the sequential form.
// REQ: OA-REG-078
#[test]
fn the_overlapped_form_gives_the_bytes_evidence_and_frames_of_the_sequential_form() {
    let inputs = steps(10);
    let mut results = Vec::new();
    for overlapped in [false, true] {
        let mut runtime = runtime();
        let mut session = SessionLog::durable(
            regional_adaptation_sha256(&runtime),
            Vec::new(),
            100,
            1 << 26,
        )
        .unwrap();
        let seen = trace(&mut session, &mut runtime, &inputs, overlapped);
        let log = session.into_log();
        let (tail, syncs) = (log.tail(), log.syncs());
        results.push((seen, tail, syncs, log.into_inner()));
    }
    assert_eq!(results[0].2, 10);
    assert_eq!(results[0], results[1]);
    assert!(results[1].0.iter().all(|row| row.1.starts_with("Some(")));
}

// The one step that writes outside the session is not overlapped; plain steps are.
// REQ: OA-REG-078
#[test]
fn only_a_step_with_nothing_to_audit_is_overlapped() {
    let runtime = runtime();
    let input = steps(1).remove(0);
    assert!(crate::input_log::overlap_is_safe(&runtime, &input));
    assert!(!crate::input_log::overlap_is_safe(
        &runtime,
        &LogInput::Deselect
    ));
}

// The worker thread is refused: the sync runs on this thread before the step, and is counted.
// REQ: OA-REG-078
#[test]
fn a_refused_worker_syncs_before_the_step() {
    let runtime = runtime();
    let mut gate = gated(&runtime);
    gate.release.send(Ok(())).unwrap();
    let mut synced_before_step = false;
    gate.session
        .overlapped::<()>(<Gate as Durable>::make_durable, true, |_side| {
            synced_before_step = gate.entered.try_recv().is_ok();
        });
    assert!(synced_before_step, "the step ran before the sync");
    assert!(gate.session.stop().is_none());
    assert_eq!(gate.session.log().syncs(), 1);
    assert_eq!(gate.session.log().sync_fallbacks(), 1);
    // A worker that was made is not a fallback.
    gate.release.send(Ok(())).unwrap();
    gate.session
        .overlapped::<()>(<Gate as Durable>::make_durable, false, |_side| {});
    assert_eq!(gate.session.log().sync_fallbacks(), 1);
    assert_eq!(gate.session.log().syncs(), 2);
}

// Refusing the worker for every cutoff gives the bytes, evidence, frames and pixels of the
// sequential form, and counts each cutoff as a fallback.
// REQ: OA-REG-078
#[test]
fn a_refused_worker_gives_the_bytes_evidence_and_frames_of_the_sequential_form() {
    let inputs = steps(10);
    let mut results = Vec::new();
    for refuse in [None, Some(true)] {
        let mut runtime = runtime();
        let mut session = SessionLog::durable(
            regional_adaptation_sha256(&runtime),
            Vec::new(),
            100,
            1 << 26,
        )
        .unwrap();
        let seen: Vec<_> = inputs
            .iter()
            .map(|input| {
                let applied = match refuse {
                    None => session.apply_live_sequential(&mut runtime, input),
                    Some(refuse) => session.apply_live_with(&mut runtime, input, refuse),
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
        let log = session.into_log();
        let (tail, syncs, fallbacks) = (log.tail(), log.syncs(), log.sync_fallbacks());
        results.push((seen, tail, syncs, log.into_inner(), fallbacks));
    }
    assert_eq!((results[0].4, results[1].4), (0, 10));
    results[1].4 = 0;
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0].2, 10);
}

// What a failed sync does to `unlogged`, in each form: the record reached the log, so the input
// that met the failure is not counted; each later input is. The three forms agree on all of it.
// REQ: OA-REG-078
#[test]
fn a_failed_sync_counts_the_same_in_every_form() {
    let inputs = steps(3);
    let mut seen = Vec::new();
    for form in ["sequential", "overlapped", "refused worker"] {
        let mut runtime = runtime();
        let mut gate = gated(&runtime);
        gate.release.send(Err("disk gone".into())).unwrap();
        let mut counts = Vec::new();
        let mut frames = Vec::new();
        for input in &inputs {
            let applied = match form {
                "sequential" => gate.session.apply_live_sequential(&mut runtime, input),
                "overlapped" => gate.session.apply_live_with(&mut runtime, input, false),
                _ => gate.session.apply_live_with(&mut runtime, input, true),
            };
            frames.push((applied.evidence.line(), format!("{:?}", applied.frame)));
            counts.push(gate.session.unlogged());
        }
        let log = gate.session.log();
        let stop = gate.session.stop().cloned().expect("logging stopped");
        assert!(stop.reason.contains("disk gone"), "{form}: {}", stop.reason);
        assert_eq!(stop.records, 1, "{form}");
        assert_eq!(counts, [0, 1, 2], "{form}");
        assert_eq!((log.failures(), log.syncs()), (1, 0), "{form}");
        assert!(
            frames.iter().all(|row| row.1.starts_with("Some(")),
            "{form}"
        );
        seen.push((frames, counts, stop, log.sync_fallbacks()));
    }
    assert_eq!((seen[0].3, seen[1].3, seen[2].3), (0, 0, 1));
    seen.iter_mut().for_each(|row| row.3 = 0);
    assert_eq!(seen[0], seen[1]);
    assert_eq!(seen[0], seen[2]);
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

// The audited case: a step whose batch holds an operator request, with the entry audit on, is not
// overlapped. It syncs first on the caller's thread, so nothing of the step (and no audit file)
// exists while the sync is held, and the result is that of the sequential form.
// REQ: OA-REG-078
#[test]
fn an_audited_step_syncs_first_and_is_never_overlapped() {
    let dir = std::env::temp_dir().join(format!("oa-overlap-audited-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut runtime, input, path) = audited(&dir);
    assert!(!crate::input_log::overlap_is_safe(&runtime, &input));
    let mut gate = gated(&runtime);
    let released = AtomicBool::new(false);
    let overlapped = std::thread::scope(|scope| {
        let call = scope.spawn(|| {
            let applied = gate.session.apply_live(&mut runtime, &input);
            released.store(true, Ordering::SeqCst);
            format!("{:?}", applied.frame)
        });
        gate.entered
            .recv_timeout(Duration::from_secs(20))
            .expect("the sync started");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!released.load(Ordering::SeqCst), "left before the sync");
        assert!(
            !path.exists(),
            "the audit file exists while the sync is held"
        );
        gate.release.send(Ok(())).unwrap();
        call.join().unwrap()
    });
    assert_eq!(gate.session.log().sync_fallbacks(), 0);
    assert_eq!(gate.session.log().syncs(), 1);
    assert!(
        path.exists(),
        "the refusal is on the audit chain once released"
    );
    let seq_dir = dir.join("sequential");
    std::fs::create_dir_all(&seq_dir).unwrap();
    let (mut runtime_seq, input_seq, seq_path) = audited(&seq_dir);
    let mut session = SessionLog::durable(
        regional_adaptation_sha256(&runtime_seq),
        Vec::new(),
        100,
        1 << 26,
    )
    .unwrap();
    let sequential = format!(
        "{:?}",
        session
            .apply_live_sequential(&mut runtime_seq, &input_seq)
            .frame
    );
    assert_eq!(overlapped, sequential);
    // The records are variable length, so the same records are compared by what they hold (the
    // action and the details of each, less the clock readings), not by the size of the file.
    let records = |runtime: &RegionalRuntime, path: &std::path::Path| {
        let checkpoint = crate::runtime::regional_entry_checkpoint(runtime).unwrap();
        let mut held = Vec::new();
        oa_audit_log::shell::read_records(path, checkpoint, &mut |record| {
            // Without the clock readings, which differ between two runs and so in digit count.
            let details = String::from_utf8_lossy(
                &record.event.details[..usize::from(record.event.details_len)],
            )
            .lines()
            .filter(|line| !line.starts_with("wall_ms\t") && !line.starts_with("monotonic_ns\t"))
            .collect::<Vec<_>>()
            .join("\n");
            held.push((record.event.action, record.event.target_len, details));
        })
        .unwrap();
        held
    };
    let overlapped_records = records(&runtime, &path);
    let sequential_records = records(&runtime_seq, &seq_path);
    assert!(!overlapped_records.is_empty());
    assert_eq!(
        overlapped_records, sequential_records,
        "the same audit records"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
