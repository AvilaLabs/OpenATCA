//! One row, one critical section (OA-REG-116): the two writers of the outbox's rows, the input
//! log's thread and a fresh one, meet at exact places on a real chain file, and a record whose
//! sync failed is never taken for recorded. Rows go in batches of one write and one sync.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{publish, run_rows, JobRows, Progress};
use crate::entry_audit::{
    append_queued, chain_gap, landed_rows, note_lost, set_row_hook, waiters_for, RowHook,
};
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

/// Runs the rows as the pump does: a job told that the chain is busy, as by a slow sync of the other
/// writer, is tried again until it is let in.
fn run_until_let_in(
    progress: &Mutex<Progress>,
    path: &Path,
    rows: &JobRows,
    cancelled: &dyn Fn() -> bool,
) {
    while run_rows(progress, path, rows.clone(), cancelled, &|| {}) {}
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
                    let cancelled = || given_up && flag.load(Ordering::Acquire);
                    run_until_let_in(progress, path, &job, &cancelled);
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
            holder.join().unwrap();
            other.join().unwrap();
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
        let primary = scope.spawn(|| run_rows(&progress, &path, rows(0, 1), &|| false, &|| {}));
        until("the first writer to hold the path", || {
            held.load(Ordering::Acquire)
        });
        scope.spawn(|| run_until_let_in(&progress, &path, &rows(0, 2), &|| false));
        assert!(!primary.join().unwrap());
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
    publish(&progress, std::iter::once((0, None)));
    progress.lock().unwrap().forget_before(1);
    assert!(!run_rows(&progress, &path, rows(0, 1), &|| false, &|| {}));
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
    let busy = run_rows(&progress, &path, rows(0, 3), &|| true, &|| {});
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
    let cancelled = || cancel.load(Ordering::Acquire);
    run_rows(&progress, &path, rows(0, 3), &cancelled, &|| {});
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
    run_rows(&progress, &path, rows(0, 1), &|| false, &|| {});
    let first = progress.lock().unwrap().results[0];
    assert_eq!(first, Some(None), "lost, not recorded");
    assert!(
        oa_sealed::open_regular(&path).unwrap().1 > 0,
        "the record is in the file: that is the danger"
    );
    // The next writer to take a row is a fresh one; it finds the chain stopped and loses the row.
    test_hooks::clear(&path);
    run_rows(&progress, &path, rows(1, 2), &|| false, &|| {});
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
        let holder = scope.spawn(|| run_rows(&progress, &live, job(0, 1), &|| false, &|| {}));
        until("the sync to be reached", || at.load(Ordering::Acquire));
        // The path is held by the call in its sync: the writer of the row that carries the tally
        // waits, is told busy, counts nothing, and leaves the row without a result.
        let busy = run_rows(&progress, &live, job(1, 2), &|| false, &|| {});
        assert!(busy, "told the chain is held");
        assert!(!progress.lock().unwrap().is_set(1));
        assert_eq!(progress.lock().unwrap().tallied, 0, "nothing counted");
        release.store(true, Ordering::Release);
        assert!(!holder.join().unwrap());
    });
    // Let in, the writer counts the tally once, writes the marker and the row.
    assert!(!run_rows(&progress, &live, job(1, 2), &|| false, &|| {}));
    assert!(
        !run_rows(&progress, &live, job(1, 2), &|| false, &|| {}),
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
    publish(&progress, std::iter::once((0, None)));
    assert!(wake.wait(Duration::from_secs(10)), "the publication rang");
    assert!(progress.lock().unwrap().is_set(0));
}

/// Rows whose sync the disk has been asked for, and the calls the job said it began.
fn counted(path: &Path) -> (Arc<AtomicUsize>, AtomicUsize) {
    let syncs = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&syncs);
    test_hooks::set(
        path,
        Arc::new(move |point| {
            if point == test_hooks::Point::AfterWrite {
                seen.fetch_add(1, Ordering::AcqRel);
            }
            Ok(())
        }),
    );
    (syncs, AtomicUsize::new(0))
}

// Derivation: 200 rows are three batches of 64 and one of 8, so four syncs, and the bytes are those
// of 200 appends, which is what the replay makes. The job begins four calls a batch (it takes the
// file, writes, syncs and one before the first of them) and a fifth, the directory's sync, for the
// batch that makes the file.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn two_hundred_rows_are_four_syncs_and_the_bytes_of_two_hundred_appends() {
    let live_dir = dir("batch-live");
    let live = live_dir.join("entry-audit.log");
    let (syncs, calls) = counted(&live);
    let progress = progress();
    let call = || {
        calls.fetch_add(1, Ordering::AcqRel);
    };
    assert!(!run_rows(&progress, &live, rows(0, 200), &|| false, &call));
    test_hooks::clear(&live);
    assert_eq!(syncs.load(Ordering::Acquire), 4);
    assert_eq!(calls.load(Ordering::Acquire), 4 * 4 + 1);
    assert_eq!(progress.lock().unwrap().first_unset(), 200);
    assert_eq!(progress.lock().unwrap().expected.count, 200);

    let replay_dir = dir("batch-replay");
    let replay = replay_dir.join("entry-audit.log");
    let mut at = oa_audit_core::genesis();
    for abs in 0..200 {
        at = append_queued(&replay, at, event(100 + abs)).unwrap().0;
        assert_eq!(
            progress.lock().unwrap().results[usize::try_from(abs).unwrap()],
            Some(Some(at)),
            "row {abs} has its own position"
        );
    }
    assert_eq!(bytes_of(&live), bytes_of(&replay));
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&replay_dir);
}

// Derivation: a row with no time is one the chain refuses before any call on the disk. It is tried
// alone: the rows before and after it are recorded, and only it is lost.
// REQ: OA-REG-116
#[test]
fn a_row_the_chain_cannot_take_loses_no_other_row() {
    let dir = dir("invalid");
    let path = dir.join("entry-audit.log");
    let progress = progress();
    let mut job = rows(0, 5);
    job[2].1 = queued(0);
    assert!(!run_rows(&progress, &path, job, &|| false, &|| {}));
    let written: Vec<bool> = progress
        .lock()
        .unwrap()
        .results
        .iter()
        .map(|result| result.unwrap().is_some())
        .collect();
    assert_eq!(written, [true, true, false, true, true]);
    assert_eq!(records(&path).len(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: how long a chain has been held is asked to tell a call that hangs. The path is taken
// a second before the batch's sync begins, and at the sync the time is the sync's own.
// REQ: OA-REG-115, OA-REG-116
#[test]
fn the_time_a_path_is_held_is_that_of_the_call_and_not_of_the_batch() {
    let dir = dir("held-for");
    let path = dir.join("entry-audit.log");
    let before = Duration::from_secs(1);
    let hook: RowHook = Arc::new(move |point| {
        if point == "held" {
            std::thread::sleep(before);
        }
    });
    set_row_hook(&path, Some(hook));
    let seen = Arc::new(Mutex::new(None));
    let (asked, noted) = (path.clone(), Arc::clone(&seen));
    test_hooks::set(
        &path,
        Arc::new(move |point| {
            if point == test_hooks::Point::AfterWrite {
                *noted.lock().unwrap() = crate::entry_audit::busy_for(&asked);
            }
            Ok(())
        }),
    );
    let progress = progress();
    assert!(!run_rows(&progress, &path, rows(0, 3), &|| false, &|| {}));
    set_row_hook(&path, None);
    test_hooks::clear(&path);
    let held = seen.lock().unwrap().expect("the path is held at the sync");
    assert!(held < before, "{held:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What [`landed_rows`] finds of rows 1 to 4 (times 101 to 104) on `path`, as the sequence of each.
fn found(path: &Path, at: Checkpoint, tally: Option<DropTally>) -> Vec<Option<u64>> {
    let mut rows = rows(1, 5);
    rows[2].2 = tally;
    landed_rows(path, at, &rows)
        .into_iter()
        .map(|at| at.map(|at| at.count))
        .collect()
}

// Derivation: the chain has row 0, which the restart knows, and then what a writer put behind it before
// it was killed. (a) Rows 1 and 2: they are records 2 and 3. (b) Row 1 and, behind a marker, row 4: 2
// and 4, with 2 and 3 lost. (c) Row 1 and then row 3 with no marker: a writer marks what it
// loses, so row 3 is not its own and only row 1 is taken. (d) Row 1 and a record cut in two: only row
// 1. (e) A record of another before row 1: none. In a copy of the file, which this process knows no
// length of, the chain is walked from its start and the same are found.
// REQ: OA-REG-116
#[test]
fn what_a_writer_left_on_the_chain_is_found_by_its_place_and_only_behind_a_marker_past_a_loss() {
    let dir = dir("landed");
    type Put<'a> = &'a [(u64, bool)];
    let cases: [(&str, Put<'_>, usize, [Option<u64>; 4]); 5] = [
        (
            "two",
            &[(101, false), (102, false)],
            0,
            [Some(2), Some(3), None, None],
        ),
        (
            "marked",
            &[(101, false), (104, true)],
            0,
            [Some(2), None, None, Some(4)],
        ),
        (
            "unmarked",
            &[(101, false), (103, false)],
            0,
            [Some(2), None, None, None],
        ),
        (
            "torn",
            &[(101, false), (102, false)],
            9,
            [Some(2), None, None, None],
        ),
        (
            "other",
            &[(999, false), (101, false)],
            0,
            [None, None, None, None],
        ),
    ];
    for (name, put, cut, expected) in cases {
        let path = dir.join(name);
        let known = append_queued(&path, oa_audit_core::genesis(), event(100))
            .unwrap()
            .0;
        // The writer's records, made in another file so that the path's account stays at row 0.
        let theirs = dir.join(format!("{name}-writer"));
        let mut at = append_queued(&theirs, oa_audit_core::genesis(), event(100))
            .unwrap()
            .0;
        for (time_ns, lost) in put {
            if *lost {
                assert!(note_lost(&theirs, 2, 102, 103));
            }
            at = append_queued(&theirs, at, event(*time_ns)).unwrap().0;
        }
        let bytes = bytes_of(&theirs);
        std::fs::write(&path, &bytes[..bytes.len() - cut]).unwrap();
        let copy = dir.join(format!("{name}-copy"));
        std::fs::write(&copy, &bytes[..bytes.len() - cut]).unwrap();
        assert_eq!(found(&path, known, None), expected, "{name}");
        assert_eq!(
            found(&copy, known, None),
            expected,
            "{name}, with no length"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: of four rows the first landed; ahead of the third the outbox had no room for five more.
// The three rows and the five are lost: the next record is preceded by a marker of eight, with the times
// of the first (row 2, at 102) and the last (row 4, at 104).
// REQ: OA-REG-116
#[test]
fn what_did_not_land_is_counted_with_what_the_outbox_lost_and_marked_ahead_of_the_next_record() {
    let dir = dir("landed-lost");
    let path = dir.join("chain");
    let genesis = oa_audit_core::genesis();
    let known = append_queued(&path, genesis, event(100)).unwrap().0;
    let theirs = dir.join("writer");
    let at = append_queued(&theirs, genesis, event(100)).unwrap().0;
    let at = append_queued(&theirs, at, event(101)).unwrap().0;
    std::fs::write(&path, bytes_of(&theirs)).unwrap();
    let tally = DropTally {
        bind_abs: 3,
        lost: 5,
        first_ns: 102,
        last_ns: 103,
    };
    assert_eq!(
        found(&path, known, Some(tally)),
        [Some(2), None, None, None]
    );
    append_queued(&path, at, event(200)).unwrap();
    let records = records(&path);
    assert_eq!(records.len(), 4);
    let marker = String::from_utf8_lossy(&records[2].1).into_owned();
    assert!(
        marker.starts_with("CHAIN-GAP-V1\nlost\t8\nfirst_ns\t102\nlast_ns\t104\n"),
        "{marker}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: two entries found no room in the outbox and are being counted as lost while a writer
// comes for the chain. Whichever comes first, the count is in the chain's account afterwards: it is
// not put in the slot of which the writer already has a copy, which would overwrite it. The writer
// is started at the point between the look at who holds the path and the count, and given time to
// take the path if it can.
// REQ: OA-REG-116
#[test]
fn a_loss_counted_while_a_writer_takes_the_chain_is_not_lost_itself() {
    let dir = dir("counted");
    let path = dir.join("entry-audit.log");
    let first = append_queued(&path, oa_audit_core::genesis(), event(100))
        .unwrap()
        .0;
    let writer = Arc::new(Mutex::new(None));
    let holds = Arc::new(AtomicBool::new(false));
    let (counted, wait) = std::sync::mpsc::channel::<()>();
    let wait = Arc::new(Mutex::new(wait));
    let hook: RowHook = {
        let (path, writer, holds) = (path.clone(), Arc::clone(&writer), Arc::clone(&holds));
        Arc::new(move |point| match point {
            "note-lost" => {
                let (path, holding) = (path.clone(), Arc::clone(&holds));
                *writer.lock().unwrap() = Some(std::thread::spawn(move || {
                    append_queued(&path, first, event(200)).unwrap().0
                }));
                let began = Instant::now();
                while !holding.load(Ordering::Acquire)
                    && began.elapsed() < Duration::from_millis(500)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            // The writer has its copy of the slot and is about to put it back.
            "releasing" => {
                holds.store(true, Ordering::Release);
                let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(10));
            }
            _ => {}
        })
    };
    set_row_hook(&path, Some(hook));
    let told = note_lost(&path, 2, 150, 160);
    counted.send(()).unwrap();
    let handle = writer.lock().unwrap().take().unwrap();
    let _ = handle.join().unwrap();
    set_row_hook(&path, None);
    assert!(told, "nobody held the path");
    assert_eq!(chain_gap(&path).1, 2, "both are counted");
    let _ = std::fs::remove_dir_all(&dir);
}
