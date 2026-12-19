//! One row, one critical section (OA-REG-116): the two writers of the outbox's rows, the input
//! log's thread and a fresh one, meet at exact places on a real chain file, and a record whose
//! sync failed is never taken for recorded.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{publish, run_rows, JobRows, Progress};
use crate::entry_audit::{append_queued, note_lost, set_row_hook, waiters_for, RowHook};
use crate::entry_pending::{DropTally, Queued};
use oa_audit_core::{Action, Checkpoint, Event, Role};
use oa_audit_log::shell::test_hooks;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn dir(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "oa-entry-row-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn event(time_ns: u64) -> Event {
    let (target, target_len) = oa_audit_core::target(b"ENTRY unit=1 addr=ABC101").unwrap();
    let (details, details_len) = oa_audit_core::details(b"CONTROLLER-ENTRY-V1\nrow\n").unwrap();
    Event {
        principal: 1,
        role: Role::Operate,
        action: Action::ControllerEntry,
        target,
        target_len,
        time_ns,
        details,
        details_len,
    }
}

fn queued(time_ns: u64) -> Queued {
    Queued::from_event(&event(time_ns), None, None).unwrap()
}

fn progress() -> Arc<Mutex<Progress>> {
    Arc::new(Mutex::new(Progress {
        expected: oa_audit_core::genesis(),
        base: 0,
        results: Vec::new(),
        tallied: 0,
        wake: Arc::new(crate::loop_wake::LoopWake::new()),
    }))
}

/// Rows `from..to` as a job holds them, with no tally.
fn rows(from: u64, to: u64) -> JobRows {
    (from..to)
        .map(|abs| (abs, queued(100 + abs), None))
        .collect()
}

fn records(path: &Path) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut file = oa_sealed::open_regular(path).unwrap().0;
    let end = oa_audit_log::shell::verify_from(
        &mut file,
        oa_audit_log::shell::Verified::genesis(),
        Checkpoint {
            count: u64::MAX,
            tail: [0; 32],
        },
        None,
        &mut |record| {
            out.push((
                record.sequence,
                record.event.details[..usize::from(record.event.details_len)].to_vec(),
            ));
        },
    );
    let _ = end;
    out
}

fn bytes_of(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    oa_sealed::open_regular(path)
        .unwrap()
        .0
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

/// Waits until `done` holds, for at most ten seconds.
fn until(what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "waited for {what}"
        );
        std::thread::yield_now();
    }
}

/// Which of two writers holds the path first.
#[derive(Clone, Copy, Debug)]
enum First {
    /// The input log's writer, handed row 0.
    Primary,
    /// The fresh writer, handed rows 0 and 1.
    Fresh,
}

// Derivation: the sequence that corrupted the first design is a writer that has passed its check,
// is overtaken by the other, and then appends a row the other has read as open. Here the writer
// that holds the path stops, inside the turn and with the other known to be waiting for the path
// (the waiter count is read, nothing sleeps); the pump gives the input log's writer up while they
// are both there; and only then does the holder go on. Whichever is first, the other finds the row
// done or is told to do nothing: the chain holds each row once, in order, both rows have a
// result, and the position after the second is the chain's own, so a third row can follow.
// REQ: OA-REG-116
#[test]
fn two_writers_meeting_at_a_row_write_it_once_in_either_order_and_the_chain_goes_on() {
    for first in [First::Primary, First::Fresh] {
        let dir = dir("meet");
        let path = dir.join("entry-audit.log");
        let progress = progress();
        // Set by the pump when it gives the input log's writer up, with both writers in the turn.
        let primary_given_up = Arc::new(AtomicBool::new(false));
        let go = Arc::new(AtomicBool::new(false));
        let held = Arc::new(AtomicBool::new(false));
        let hook: RowHook = {
            let (path, held, go) = (path.clone(), Arc::clone(&held), Arc::clone(&go));
            let progress = Arc::clone(&progress);
            Arc::new(move |point| {
                // The invariant, at every moment a path is freed: each record on the chain has its
                // result, and no result is for a record that is not there.
                if point == "releasing" {
                    let on_chain = if path.exists() {
                        records(&path).len()
                    } else {
                        0
                    };
                    let published = progress
                        .lock()
                        .unwrap()
                        .results
                        .iter()
                        .flatten()
                        .filter(|result| result.is_some())
                        .count();
                    assert_eq!(on_chain, published, "a record landed and was not published");
                }
                if point == "held" && !held.swap(true, Ordering::AcqRel) {
                    until("the other writer to wait and the pump to act", || {
                        waiters_for(&path) >= 1 && go.load(Ordering::Acquire)
                    });
                }
            })
        };
        set_row_hook(&path, Some(hook));
        let primary_rows = || rows(0, 1);
        let fresh_rows = || rows(0, 2);
        std::thread::scope(|scope| {
            let run = |job: JobRows, given_up: bool| {
                let (progress, path, flag) = (&progress, &path, &primary_given_up);
                move || {
                    run_rows(progress, path, job, &|| {
                        given_up && flag.load(Ordering::Acquire)
                    })
                }
            };
            let (holder, other) = match first {
                First::Primary => (run(primary_rows(), true), run(fresh_rows(), false)),
                First::Fresh => (run(fresh_rows(), false), run(primary_rows(), true)),
            };
            let holder = scope.spawn(holder);
            until("the first writer to hold the path", || {
                held.load(Ordering::Acquire)
            });
            let other = scope.spawn(other);
            until("the second writer to wait", || waiters_for(&path) >= 1);
            primary_given_up.store(true, Ordering::Release);
            go.store(true, Ordering::Release);
            assert!(!holder.join().unwrap(), "{first:?}");
            assert!(!other.join().unwrap(), "{first:?}");
        });
        set_row_hook(&path, None);
        let progress = progress.lock().unwrap();
        let found = records(&path);
        assert_eq!(found.len(), 2, "{first:?}: each row once");
        assert_eq!([found[0].0, found[1].0], [1, 2], "{first:?}: in order");
        assert!(progress.is_set(0) && progress.is_set(1), "{first:?}");
        assert_eq!(progress.expected.count, 2, "{first:?}");
        assert_eq!(
            progress
                .results
                .iter()
                .flatten()
                .filter(|r| r.is_none())
                .count(),
            0,
            "{first:?}: no row is lost although the other writer had passed its first check"
        );
        // A third row follows the position the two left.
        let after = append_queued(&path, progress.expected, event(300))
            .unwrap()
            .0;
        assert_eq!(after.count, 3, "{first:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// Derivation: the disk comes back after a stall. The fresh writer was handed rows 0 and 1 while
// the input log's writer was still inside row 0, and waits for the path. Row 0 is published, and
// the step takes its result in a flush and forgets it before the fresh writer has the path. The
// fresh writer must still know that row 0 is done: the chain holds each row once, row 1 has its
// result, and a third row follows. Without that, row 0 was written twice and every later row of
// the session was refused, because the chain was one record longer than its position said.
// REQ: OA-REG-116
#[test]
fn a_row_whose_result_a_flush_has_taken_is_not_written_again_by_a_job_that_still_holds_it() {
    let dir = dir("flushed");
    let path = dir.join("entry-audit.log");
    let progress = progress();
    let held = Arc::new(AtomicBool::new(false));
    let flushed = Arc::new(AtomicBool::new(false));
    let hook: RowHook = {
        let (path, progress) = (path.clone(), Arc::clone(&progress));
        let (held, flushed) = (Arc::clone(&held), Arc::clone(&flushed));
        Arc::new(move |point| {
            if point == "held" && !held.swap(true, Ordering::AcqRel) {
                until("the fresh writer to wait", || waiters_for(&path) >= 1);
            }
            // Row 0 has its result and the path is not free yet: the flush takes the result here.
            if point == "published" && !flushed.swap(true, Ordering::AcqRel) {
                progress.lock().unwrap().forget_before(1);
            }
        })
    };
    set_row_hook(&path, Some(hook));
    std::thread::scope(|scope| {
        let primary = scope.spawn(|| run_rows(&progress, &path, rows(0, 1), &|| false));
        until("the first writer to hold the path", || {
            held.load(Ordering::Acquire)
        });
        let fresh = scope.spawn(|| run_rows(&progress, &path, rows(0, 2), &|| false));
        assert!(!primary.join().unwrap());
        assert!(!fresh.join().unwrap());
    });
    set_row_hook(&path, None);
    assert_eq!(records(&path).len(), 2, "each row once");
    let progress = progress.lock().unwrap();
    assert_eq!(progress.base, 1);
    assert!(
        matches!(progress.results.as_slice(), [Some(Some(_))]),
        "row 1 is recorded, not lost"
    );
    let after = append_queued(&path, progress.expected, event(300))
        .unwrap()
        .0;
    assert_eq!(after.count, 3, "the chain goes on");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the same for a row a flush has taken as lost: its entry was refused, so a job that
// still holds the row must not put it on the chain afterwards.
// REQ: OA-REG-116
#[test]
fn a_row_a_flush_has_taken_as_lost_is_not_written_later() {
    let dir = dir("flushed-lost");
    let path = dir.join("entry-audit.log");
    let progress = progress();
    publish(&progress, 0, None);
    progress.lock().unwrap().forget_before(1);
    assert!(!run_rows(&progress, &path, rows(0, 1), &|| false));
    assert!(!path.exists(), "nothing is written");
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the writer that was given up before it took the path does nothing, whatever it was
// handed; the cancel is read with the path held, so the other writer's row cannot be written twice
// by it. The row is written by the one that holds it.
// REQ: OA-REG-116
#[test]
fn a_writer_given_up_before_it_takes_the_path_writes_nothing() {
    let dir = dir("given-up");
    let path = dir.join("entry-audit.log");
    let progress = progress();
    let busy = run_rows(&progress, &path, rows(0, 3), &|| true);
    assert!(!busy);
    assert!(!path.exists());
    assert!(!progress.lock().unwrap().is_set(0));
    // Given up only once it holds the path: the check inside the turn finds it and skips the row.
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let hook: RowHook = Arc::new(move |point| {
        if point == "before-claim" {
            flag.store(true, Ordering::Release);
        }
    });
    set_row_hook(&path, Some(hook));
    run_rows(&progress, &path, rows(0, 3), &|| {
        cancel.load(Ordering::Acquire)
    });
    set_row_hook(&path, None);
    // The early check before the turn saw the flag clear; the one inside the turn saw it set.
    assert!(!progress.lock().unwrap().is_set(0));
    assert!(!path.exists() || records(&path).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a record is accepted only when it is durable. The append writes it, the sync fails,
// the cut that should roll it back fails too, and the path is poisoned: the record is in the file's
// pages and nowhere known to be on disk. The row's result is `None`, and nothing asks the chain
// afterwards, so a writer that takes the next row cannot find that record and call it recorded.
// REQ: OA-REG-116
#[test]
fn a_record_whose_sync_failed_and_whose_cut_failed_is_never_published_as_recorded() {
    let dir = dir("poison");
    let path = dir.join("entry-audit.log");
    test_hooks::set(
        &path,
        Arc::new(|point| match point {
            test_hooks::Point::AfterWrite => Err(io::Error::other("sync refused by the test")),
            test_hooks::Point::Cut => Err(io::Error::other("cut refused by the test")),
        }),
    );
    let progress = progress();
    run_rows(&progress, &path, rows(0, 1), &|| false);
    let first = progress.lock().unwrap().results[0];
    assert_eq!(first, Some(None), "lost, not recorded");
    assert!(
        oa_sealed::open_regular(&path).unwrap().1 > 0,
        "the record is in the file: that is the danger"
    );
    // The next writer to take a row is a fresh one; it finds the chain stopped and loses the row.
    test_hooks::clear(&path);
    run_rows(&progress, &path, rows(1, 2), &|| false);
    assert_eq!(progress.lock().unwrap().results[1], Some(None));
    assert_eq!(progress.lock().unwrap().expected, oa_audit_core::genesis());
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the entries the outbox had no room for are counted by the one that holds the path,
// when it takes the row they go ahead of, and only once. A writer that finds the path held by a
// call that has not returned counts nothing and leaves the row without a result; when it is let in
// it writes the marker and the row. A replay counts the same entries before the same row and
// appends, so the bytes are the same.
// REQ: OA-REG-116
#[test]
fn a_loss_tally_met_while_the_path_is_busy_is_counted_once_and_the_chain_equals_the_replays() {
    let live_dir = dir("tally-live");
    let live = live_dir.join("entry-audit.log");
    // Row 0 is held in its sync by a call this test releases; row 1 carries the tally.
    let release = Arc::new(AtomicBool::new(false));
    let at = Arc::new(AtomicBool::new(false));
    let (flag, reached) = (Arc::clone(&release), Arc::clone(&at));
    test_hooks::set(
        &live,
        Arc::new(move |point| {
            if point == test_hooks::Point::AfterWrite {
                reached.store(true, Ordering::Release);
                until("the call to be let go", || flag.load(Ordering::Acquire));
            }
            Ok(())
        }),
    );
    let tally = DropTally {
        bind_abs: 1,
        lost: 5,
        first_ns: 7,
        last_ns: 9,
    };
    let job = |from: u64, to: u64| -> JobRows {
        (from..to)
            .map(|abs| (abs, queued(100 + abs), (abs == 1).then_some(tally)))
            .collect()
    };
    let progress = progress();
    std::thread::scope(|scope| {
        let holder = scope.spawn(|| run_rows(&progress, &live, job(0, 1), &|| false));
        until("the sync to be reached", || at.load(Ordering::Acquire));
        // The path is held by the call in its sync: the writer of the row that carries the tally
        // waits, is told busy, counts nothing, and leaves the row without a result.
        let busy = run_rows(&progress, &live, job(1, 2), &|| false);
        assert!(busy, "told the chain is held");
        assert!(!progress.lock().unwrap().is_set(1));
        assert_eq!(progress.lock().unwrap().tallied, 0, "nothing counted");
        release.store(true, Ordering::Release);
        assert!(!holder.join().unwrap());
    });
    // Let in, the writer counts the tally once, writes the marker and the row.
    assert!(!run_rows(&progress, &live, job(1, 2), &|| false));
    assert!(
        !run_rows(&progress, &live, job(1, 2), &|| false),
        "a second time is a skip"
    );
    test_hooks::clear(&live);
    assert!(progress.lock().unwrap().is_set(1));
    assert_eq!(progress.lock().unwrap().tallied, 2);
    let found = records(&live);
    let texts: Vec<String> = found
        .iter()
        .map(|(_, details)| String::from_utf8_lossy(details).into_owned())
        .collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[1].contains("CHAIN-GAP-V1\nlost\t5\nfirst_ns\t7\nlast_ns\t9"),
        "{}",
        texts[1]
    );

    // The replay: the same entries counted before the same row, then the row.
    let replay_dir = dir("tally-replay");
    let replay = replay_dir.join("entry-audit.log");
    let mut at = oa_audit_core::genesis();
    at = append_queued(&replay, at, event(100)).unwrap().0;
    assert!(note_lost(&replay, 5, 7, 9));
    at = append_queued(&replay, at, event(101)).unwrap().0;
    assert_eq!(at.count, 3);
    assert_eq!(
        bytes_of(&live),
        bytes_of(&replay),
        "the chain, byte for byte"
    );
    let _ = (publish, Duration::ZERO);
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&replay_dir);
}

// Derivation: a row's result is published under the progress lock, and the wake is rung after the
// lock is freed; a waiter that takes the ring finds the result already there.
// REQ: OA-REG-116
#[test]
fn a_published_row_rings_the_wake_after_its_result_is_set() {
    let progress = progress();
    let wake = Arc::clone(&progress.lock().unwrap().wake);
    assert!(!wake.wait(Duration::from_millis(5)), "nothing rung yet");
    publish(&progress, 0, None);
    assert!(wake.wait(Duration::from_secs(10)), "the publication rang");
    assert!(progress.lock().unwrap().is_set(0));
}
