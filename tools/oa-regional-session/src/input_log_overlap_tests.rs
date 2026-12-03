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
        match self.release.recv() {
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
                .overlapped::<()>(<Gate as Durable>::make_durable, |_side| {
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
