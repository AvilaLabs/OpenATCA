#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use super::*;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

/// A job that finishes only when the test releases it, and says when it has started.
fn gated() -> (SyncJob, mpsc::Sender<()>, mpsc::Receiver<()>) {
    let (open, closed) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let job: SyncJob = Box::new(move || {
        let _ = started_tx.send(());
        closed.recv().map_err(|_| io::Error::other("gate dropped"))
    });
    (job, open, started_rx)
}

fn done() -> SyncJob {
    Box::new(|| Ok(()))
}

// Derivation: three cutoffs of 4, 9 and 15 records are handed over; the writer runs them in
// order, so after the third the watermark is 3 cutoffs and 15 records, and after a join it is
// the same.
// REQ: OA-REG-078
#[test]
fn the_watermark_is_the_last_cutoff_synced_and_the_records_it_held() {
    let mut writer = SyncWriter::start().unwrap();
    for (n, records) in [(1, 4), (2, 9), (3, 15)] {
        assert_eq!(writer.submit(done(), records).unwrap(), n);
    }
    assert_eq!(writer.wait_for(3), Ok(()));
    assert_eq!(writer.durable(), (3, 15));
    let drained = writer.finish();
    assert_eq!(
        (
            drained.requested_cutoffs,
            drained.durable_cutoffs,
            drained.durable_records
        ),
        (3, 3, 15)
    );
    assert_eq!(drained.failure, None);
}

// Derivation: the first job holds the writer (the injected delay, a closed gate, no sleep). Five
// more cutoffs are handed over while it is held: each call returns at once, so the step that
// made them did not wait, and the watermark stays at 0 until the gate opens, then reaches 6.
// REQ: OA-REG-078
#[test]
fn handing_over_a_sync_does_not_wait_for_the_disk() {
    let mut writer = SyncWriter::start().unwrap();
    let (job, open, started) = gated();
    writer.submit(job, 1).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let (back_tx, back_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        for records in 2..=6 {
            writer.submit(done(), records).unwrap();
        }
        back_tx.send(writer.durable()).unwrap();
        writer
    });
    let during = back_rx.recv_timeout(WAIT).unwrap();
    assert_eq!(
        during,
        (0, 0),
        "nothing is on disk while the writer is held"
    );
    open.send(()).unwrap();
    let writer = handle.join().unwrap();
    assert_eq!(writer.wait_for(6), Ok(()));
    assert_eq!(writer.durable(), (6, 6));
}

// Derivation: with the writer held, the lag seen as each cutoff is written is the cutoffs handed
// over and not on disk: 0 before the first, then 1, 2, 3. The line is raised only past 2, so at
// 3. Once the gate opens and all are on disk the lag is 0, which is under the cleared level, so
// the next cutoff clears it; one episode, the largest lag 3.
// REQ: OA-REG-078
#[test]
fn log_behind_is_raised_past_two_cutoffs_and_cleared_when_it_has_caught_up() {
    let mut writer = SyncWriter::start().unwrap();
    let (job, open, started) = gated();
    let mut seen = Vec::new();
    let mut job = Some(job);
    for records in 1..=4u64 {
        let lag = writer.lag();
        seen.push((lag, writer.note_lag(lag)));
        writer
            .submit(job.take().unwrap_or_else(done), records)
            .unwrap();
        if records == 1 {
            started.recv_timeout(WAIT).unwrap();
        }
    }
    assert_eq!(
        seen,
        vec![(0, false), (1, false), (2, false), (3, true)],
        "raised at the third earlier cutoff not on disk"
    );
    open.send(()).unwrap();
    assert_eq!(writer.wait_for(4), Ok(()));
    let lag = writer.lag();
    assert_eq!(lag, 0);
    assert!(!writer.note_lag(lag), "cleared once it has caught up");
    let drained = writer.finish();
    assert_eq!(drained.behind.episodes, 1);
    assert_eq!(drained.behind.max_lag, 3);
    assert!(!drained.behind.open_at_end);
}

// Derivation: the writer holds one cutoff and the channel holds CHANNEL_CUTOFFS more, so cutoff
// CHANNEL_CUTOFFS + 2 finds the disk ten cutoffs behind. The step does not wait for room: the
// writer is given up at once, the failure says the disk did not answer, it is counted once, and
// what the writer held when the gate opens changes nothing.
// REQ: OA-REG-078
#[test]
fn a_full_channel_gives_the_writer_up_at_once_and_counts_it() {
    let mut writer = SyncWriter::start().unwrap();
    let (job, open, started) = gated();
    writer.submit(job, 1).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let total = CHANNEL_CUTOFFS as u64 + 2;
    for records in 2..total {
        writer.submit(done(), records).unwrap();
    }
    let began = std::time::Instant::now();
    let refused = writer.submit(done(), total).unwrap_err();
    assert!(
        began.elapsed() < Duration::from_millis(100),
        "{:?}",
        began.elapsed()
    );
    assert!(refused.contains("did not answer"), "{refused}");
    assert!(writer.abandoned());
    // Nothing waits on it after, and what it finishes when released moves no counter.
    assert!(writer.submit(done(), total + 1).is_err());
    open.send(()).unwrap();
    let drained = writer.finish();
    assert!(drained.abandoned);
    assert_eq!(drained.behind.full_waits, 1);
}

// Derivation: the writer holds one cutoff and the channel holds CHANNEL_CUTOFFS more, so cutoff
// CHANNEL_CUTOFFS + 2 finds no room and waits. It does not return while the gate is closed, is
// counted once, and is handed over (not dropped) when the gate opens: all of them reach disk.
// An unpaced run (a recording replayed as fast as it goes) waits, as the step did before the paced
// stop: the wait is its back pressure.
// REQ: OA-REG-078
#[test]
fn an_unpaced_full_channel_makes_the_step_wait_and_counts_it_and_drops_nothing() {
    let mut writer = SyncWriter::start().unwrap();
    writer.set_pacing(Pacing::Unpaced);
    let (job, open, started) = gated();
    writer.submit(job, 1).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let total = CHANNEL_CUTOFFS as u64 + 2;
    for records in 2..total {
        writer.submit(done(), records).unwrap();
    }
    let returned = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&returned);
    let handle = std::thread::spawn(move || {
        writer.submit(done(), total).unwrap();
        flag.store(true, Ordering::SeqCst);
        writer
    });
    // The writer is held, so the last cutoff cannot be queued: the caller is waiting for room.
    let deadline = std::time::Instant::now() + Duration::from_millis(300);
    while std::time::Instant::now() < deadline {
        assert!(!returned.load(Ordering::SeqCst));
        std::thread::yield_now();
    }
    open.send(()).unwrap();
    let mut writer = handle.join().unwrap();
    assert_eq!(writer.wait_for(total), Ok(()));
    let drained = writer.finish();
    assert_eq!(drained.durable_cutoffs, total, "nothing was dropped");
    assert_eq!(drained.behind.full_waits, 1);
}

// Derivation: a sync that fails is the failure the caller reads; the cutoffs after it are not
// claimed durable, a wait for one of them returns that failure, and the watermark stays at the
// cutoff before it.
// REQ: OA-REG-078
#[test]
fn a_failed_sync_is_kept_and_nothing_after_it_is_claimed_durable() {
    let mut writer = SyncWriter::start().unwrap();
    writer.submit(done(), 3).unwrap();
    writer
        .submit(Box::new(|| Err(io::Error::other("disk gone"))), 7)
        .unwrap();
    writer.submit(done(), 9).unwrap();
    assert_eq!(writer.wait_for(3), Err("disk gone".to_string()));
    let drained = writer.finish();
    assert_eq!(drained.durable_cutoffs, 1);
    assert_eq!(drained.durable_records, 3);
    assert_eq!(drained.failure.as_deref(), Some("disk gone"));
}

// Derivation: a job that panics is a failed sync, not a dead process or a hung wait.
// REQ: OA-REG-078
#[test]
fn a_panicking_sync_is_a_failed_sync() {
    let mut writer = SyncWriter::start().unwrap();
    writer.submit(Box::new(|| panic!("injected")), 1).unwrap();
    assert!(writer.wait_for(1).is_err());
    assert!(writer.failure().is_some());
    let _ = writer.finish();
}

// Derivation: the second record's write fails. The first is held by the log; the third, handed
// over behind the failure, is not written; the cutoff behind them is not claimed durable and a
// wait for it returns the failure; a line handed over after all of it is still written.
// REQ: OA-REG-097
#[test]
fn a_record_that_cannot_be_written_ends_the_log_and_the_evidence_goes_on() {
    let mut writer = SyncWriter::start().unwrap();
    let (first, second) = ([1; 32], [2; 32]);
    writer.submit_record(done(), first).unwrap();
    writer
        .submit_record(Box::new(|| Err(io::Error::other("disk gone"))), second)
        .unwrap();
    let (third_ran, third) = mpsc::channel::<()>();
    writer
        .submit_record(
            Box::new(move || {
                let _ = third_ran.send(());
                Ok(())
            }),
            [3; 32],
        )
        .unwrap();
    let cutoff = writer.submit(done(), 3).unwrap();
    let (line_ran, line) = mpsc::channel::<()>();
    writer
        .submit_line(Box::new(move || {
            let _ = line_ran.send(());
            Ok(())
        }))
        .unwrap();
    line.recv_timeout(WAIT).unwrap();
    assert_eq!(writer.wait_for(cutoff), Err("disk gone".to_string()));
    assert_eq!(writer.records_kept(), Some((1, first)));
    assert_eq!(
        writer.write_failure(),
        Some((Lost::Record, "disk gone".to_string()))
    );
    let written = writer.written();
    assert_eq!((written.lost(0), written.lost(1)), (false, true));
    assert!(third.try_recv().is_err(), "no record follows the lost one");
    let drained = writer.finish();
    assert_eq!((drained.durable_cutoffs, drained.failure), (0, None));
}

// Derivation: with the writer held on its first item, the channel takes QUEUE_ITEMS lines and the
// next finds no room: the writer is given up at once and it is counted once.
// REQ: OA-REG-097
#[test]
fn a_channel_full_of_lines_gives_the_writer_up_at_once_and_counts_it() {
    let mut writer = SyncWriter::start().unwrap();
    let (job, open, started) = gated();
    writer.submit_line(job).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let ran = Arc::new(AtomicU64::new(0));
    let line = |ran: &Arc<AtomicU64>| -> SyncJob {
        let ran = Arc::clone(ran);
        Box::new(move || {
            ran.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    };
    for _ in 0..QUEUE_ITEMS {
        writer.submit_line(line(&ran)).unwrap();
    }
    let began = std::time::Instant::now();
    let refused = writer.submit_line(line(&ran)).unwrap_err();
    assert!(
        began.elapsed() < Duration::from_millis(100),
        "{:?}",
        began.elapsed()
    );
    assert!(refused.contains("did not answer"), "{refused}");
    open.send(()).unwrap();
    let drained = writer.finish();
    assert!(drained.abandoned);
    assert_eq!(drained.behind.full_waits, 1);
}

// Derivation: with the writer held on its first item, the channel takes QUEUE_ITEMS lines and the
// next finds no room: it waits, is counted once, and runs with the others once the gate opens.
// REQ: OA-REG-097
#[test]
fn an_unpaced_channel_full_of_lines_makes_the_step_wait_and_counts_it() {
    let mut writer = SyncWriter::start().unwrap();
    writer.set_pacing(Pacing::Unpaced);
    let (job, open, started) = gated();
    writer.submit_line(job).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let ran = Arc::new(AtomicU64::new(0));
    let line = |ran: &Arc<AtomicU64>| -> SyncJob {
        let ran = Arc::clone(ran);
        Box::new(move || {
            ran.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    };
    for _ in 0..QUEUE_ITEMS {
        writer.submit_line(line(&ran)).unwrap();
    }
    let returned = Arc::new(AtomicBool::new(false));
    let (flag, last) = (Arc::clone(&returned), line(&ran));
    let handle = std::thread::spawn(move || {
        writer.submit_line(last).unwrap();
        flag.store(true, Ordering::SeqCst);
        writer
    });
    let deadline = std::time::Instant::now() + Duration::from_millis(300);
    while std::time::Instant::now() < deadline {
        assert!(!returned.load(Ordering::SeqCst));
        std::thread::yield_now();
    }
    open.send(()).unwrap();
    let mut writer = handle.join().unwrap();
    let drained = writer.finish();
    assert_eq!(ran.load(Ordering::SeqCst), QUEUE_ITEMS as u64 + 1);
    assert_eq!(drained.behind.full_waits, 1);
}

// Derivation: a sync that does not return, a limit of 150 ms. The wait for it ends at the limit
// with the disk not answering; a second wait and a hand-over after that end at once; the call
// returns later and the watermark stays where it was, and the close joins the thread that is
// free by then.
// REQ: OA-REG-115
#[test]
fn a_wait_behind_a_hung_call_ends_at_the_limit_and_nothing_waits_after() {
    let mut writer = SyncWriter::start().unwrap();
    writer.set_limit(Duration::from_millis(150));
    let (job, open, started) = gated();
    let cutoff = writer.submit(job, 5).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let began = std::time::Instant::now();
    let reason = writer.wait_for(cutoff).unwrap_err();
    let waited = began.elapsed();
    assert!(waited >= Duration::from_millis(100), "{waited:?}");
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    assert!(reason.contains("did not answer"), "{reason}");
    assert!(writer.abandoned());
    // Nothing waits on it again.
    let again = std::time::Instant::now();
    assert!(writer.wait_for(cutoff).is_err());
    assert!(writer.wait_for_audit(1).is_err());
    assert!(writer.submit(done(), 6).is_err());
    assert!(writer.submit_line(done()).is_err());
    assert!(again.elapsed() < Duration::from_millis(100));
    open.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(writer.durable(), (0, 0), "the late call counted nothing");
    let drained = writer.finish();
    assert!(drained.abandoned);
    assert_eq!(drained.durable_cutoffs, 0);
    assert_eq!(drained.failure.as_deref(), Some(reason.as_str()));
}

// Derivation: the close finds the call still running and the limit passed: it returns after the
// limit with the writer given up and does not join the thread for ever.
// REQ: OA-REG-115
#[test]
fn the_close_does_not_join_a_hung_writer_for_ever() {
    let mut writer = SyncWriter::start().unwrap();
    writer.set_limit(Duration::from_millis(150));
    let (job, open, started) = gated();
    writer.submit(job, 1).unwrap();
    started.recv_timeout(WAIT).unwrap();
    let began = std::time::Instant::now();
    let drained = writer.finish();
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(drained.abandoned);
    assert!(drained
        .failure
        .is_some_and(|reason| reason.contains("did not answer")));
    drop(open);
}

// Derivation: the writer is given a wake; a cutoff made durable rings it, and so does a sync that
// fails, each within the wait's own limit (ten seconds), where a wake that no one rings would
// leave the wait its whole time.
// REQ: OA-REG-116
#[test]
fn a_cutoff_made_durable_and_a_sync_that_fails_each_ring_the_wake() {
    let wake = Arc::new(LoopWake::new());
    let mut writer = SyncWriter::start_with(Arc::clone(&wake)).unwrap();
    writer.submit(done(), 4).unwrap();
    assert!(wake.wait(WAIT), "the durable cutoff rang");
    assert_eq!(writer.durable(), (1, 4));
    let failing: SyncJob = Box::new(|| Err(io::Error::other("the disk said no")));
    writer.submit(failing, 9).unwrap();
    assert!(wake.wait(WAIT), "the failed sync rang");
    assert!(writer.failure().is_some());
    writer.finish();
}
