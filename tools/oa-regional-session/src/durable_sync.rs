//! The writer thread that makes the input log durable behind the step (row w2-66, group commit).
//! Shell.
//!
//! At each frame cutoff the session writes the record, hands the sync of it to this thread over a
//! bounded channel and goes on with the step: it does not wait for the disk. The thread runs the
//! syncs in the order they were handed over and, after each, publishes how many cutoffs and how
//! many records are on disk (the durable watermark). Nothing is dropped: a full channel makes the
//! caller wait, and a failed sync is kept for the caller to read, which closes the log where it
//! stands. See OA-REG-078 for what is durable when.
//!
//! The writes of the input log and its evidence go through the same channel (row w2-67), so the
//! step makes no call on their files and the writer makes them in the order the step did. A write
//! that fails is kept for the caller to read, as a failed sync is.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;

/// Cutoffs that may wait behind the one being synced: ten seconds at one cutoff a second. A crash
/// loses at most these and the one being synced.
pub const CHANNEL_CUTOFFS: usize = 10;

/// Items the channel holds: the cutoffs, and between them the records, evidence lines and audit
/// syncs. Past it the caller waits, as it does at [`CHANNEL_CUTOFFS`].
const QUEUE_ITEMS: usize = 1024;

/// The log is behind when more than this many earlier cutoffs are not yet on disk as the next one
/// is written; it stops being behind when that count is back at [`CAUGHT_UP`] or fewer. One
/// cutoff in flight is the normal state of a log that syncs while the next step runs.
pub const BEHIND_AFTER: u64 = 2;
/// The count of earlier cutoffs not yet on disk at which a raised "log behind" is cleared.
pub const CAUGHT_UP: u64 = 1;

/// One sync: runs on the writer thread, and is `Ok` when what it was made for is on disk.
pub type SyncJob = Box<dyn FnOnce() -> io::Result<()> + Send + 'static>;

/// Which write failed on the writer thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// A record of the log: the log holds the records written before it.
    Record,
    /// A line of the evidence.
    Evidence,
}

/// What an item of the channel is.
#[derive(Clone, Copy)]
enum Work {
    /// The sync of a cutoff, at which the log held `records` records.
    Cutoff { records: u64 },
    /// The sync of the entry audit chain.
    Audit,
    /// The write of the record whose digest is `tail`.
    Record { tail: [u8; 32] },
    /// The write of evidence.
    Line,
}

/// One item of the channel. A7.2: cold struct.
struct Item {
    job: SyncJob,
    work: Work,
    queued: Instant,
}

/// What the writer thread publishes and the session reads.
// A7.2: cold struct, size guard waived; one per log.
struct Shared {
    /// Cutoffs whose sync has finished, and the records the log held at the last of them.
    durable_cutoffs: AtomicU64,
    durable_records: AtomicU64,
    /// The first sync that failed, or the writer's panic: the log closes where it stands.
    failure: Mutex<Option<String>>,
    /// The first write that failed.
    write_failure: Mutex<Option<(Lost, String)>>,
    /// Whether a record failed to be written: no later record is written and no later cutoff is
    /// claimed, so the log stays a prefix.
    record_lost: AtomicBool,
    /// Records of the log written, and the digest of the last.
    records_written: AtomicU64,
    written_tail: Mutex<[u8; 32]>,
    /// Syncs of the entry audit chain that have finished (see [`SyncWriter::submit_audit`]).
    audit_done: AtomicU64,
    /// The queue time and the sync time of the cutoff last finished, nanoseconds (measurement).
    last_queue_ns: AtomicU64,
    last_sync_ns: AtomicU64,
    /// Woken after each sync, so a caller waiting for one cutoff can look again.
    done: Condvar,
}

impl Shared {
    fn failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn fail(&self, reason: String) {
        let mut slot = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        slot.get_or_insert(reason);
        drop(slot);
        self.done.notify_all();
    }

    fn fail_write(&self, what: Lost, reason: String) {
        if what == Lost::Record {
            self.record_lost.store(true, Ordering::Release);
        }
        self.write_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert((what, reason));
        self.wake();
    }

    fn write_failure(&self) -> Option<(Lost, String)> {
        self.write_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Wakes a waiter, under its lock, so it cannot miss this between its check and its wait.
    fn wake(&self) {
        drop(self.failure.lock().unwrap_or_else(PoisonError::into_inner));
        self.done.notify_all();
    }

    /// Runs one item and publishes what it did.
    fn run(&self, item: Item) {
        let Item { job, work, queued } = item;
        let record_lost = self.record_lost.load(Ordering::Acquire);
        // After a failed sync nothing more is claimed durable, and after a record that was not
        // written no record follows it; the queue is still emptied, so no caller waits on a full
        // channel. Evidence is written whatever failed, as the lines that say where the log
        // stopped are.
        let skip = match work {
            Work::Cutoff { .. } => record_lost || self.failure().is_some(),
            Work::Audit => self.failure().is_some(),
            Work::Record { .. } => record_lost,
            Work::Line => false,
        };
        if skip {
            return;
        }
        let started = Instant::now();
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)) {
            Ok(outcome) => outcome.map_err(|error| error.to_string()),
            Err(_) => Err("the sync worker panicked".into()),
        };
        let timing = || {
            let queue_ns = crate::wait_split::ns_between(queued, started);
            self.last_queue_ns.store(queue_ns, Ordering::Relaxed);
            let sync_ns = crate::wait_split::since_ns(started);
            self.last_sync_ns.store(sync_ns, Ordering::Relaxed);
        };
        match (work, outcome) {
            (Work::Cutoff { records }, Ok(())) => {
                timing();
                self.durable_records.store(records, Ordering::Release);
                self.durable_cutoffs.fetch_add(1, Ordering::Release);
                self.wake();
            }
            (Work::Audit, Ok(())) => {
                timing();
                self.audit_done.fetch_add(1, Ordering::Release);
                self.wake();
            }
            (Work::Record { tail }, Ok(())) => {
                *self
                    .written_tail
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = tail;
                self.records_written.fetch_add(1, Ordering::Release);
            }
            (Work::Line, Ok(())) => {}
            (Work::Cutoff { .. } | Work::Audit, Err(reason)) => self.fail(reason),
            (Work::Record { .. }, Err(reason)) => self.fail_write(Lost::Record, reason),
            (Work::Line, Err(reason)) => self.fail_write(Lost::Evidence, reason),
        }
    }
}

/// What the writer has written of the log, for the jobs that follow a record. A7.2: cold struct.
#[derive(Clone)]
pub struct Written(Arc<Shared>);

impl Written {
    /// Whether record `record` (counted from 0) was not written and will not be.
    pub fn lost(&self, record: u64) -> bool {
        self.0.record_lost.load(Ordering::Acquire)
            && record >= self.0.records_written.load(Ordering::Acquire)
    }
}

/// How far behind the step the log was over the run, for the evidence.
// A7.2: cold struct, size guard waived; one per log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BehindSummary {
    /// Times "log behind" was raised.
    pub episodes: u64,
    /// The most earlier cutoffs that were not on disk as a new one was written.
    pub max_lag: u64,
    /// Whether it was still raised when the log closed.
    pub open_at_end: bool,
    /// Times a hand-over found the channel full and waited for room.
    pub full_waits: u64,
}

/// What the log holds on disk when the writer has stopped.
// A7.2: cold struct, size guard waived; one per log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drained {
    pub requested_cutoffs: u64,
    pub durable_cutoffs: u64,
    pub durable_records: u64,
    pub failure: Option<String>,
    pub behind: BehindSummary,
}

/// The writer thread and the caller's side of it. A7.2: cold struct; one per log.
pub struct SyncWriter {
    send: Option<SyncSender<Item>>,
    shared: Arc<Shared>,
    handle: Option<std::thread::JoinHandle<()>>,
    requested: u64,
    audit_requested: u64,
    behind: BehindSummary,
    raised: bool,
}

impl SyncWriter {
    /// Starts the thread. `Err` when the system gives no thread: the caller keeps its own sync.
    pub fn start() -> io::Result<Self> {
        let shared = Arc::new(Shared {
            durable_cutoffs: AtomicU64::new(0),
            durable_records: AtomicU64::new(0),
            audit_done: AtomicU64::new(0),
            last_queue_ns: AtomicU64::new(0),
            last_sync_ns: AtomicU64::new(0),
            failure: Mutex::new(None),
            write_failure: Mutex::new(None),
            record_lost: AtomicBool::new(false),
            records_written: AtomicU64::new(0),
            written_tail: Mutex::new([0; 32]),
            done: Condvar::new(),
        });
        let (send, receive) = sync_channel::<Item>(QUEUE_ITEMS);
        let theirs = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("input-log-sync".into())
            .spawn(move || {
                for item in receive {
                    theirs.run(item);
                }
            })?;
        Ok(Self {
            send: Some(send),
            shared,
            handle: Some(handle),
            requested: 0,
            audit_requested: 0,
            behind: BehindSummary::default(),
            raised: false,
        })
    }

    /// Hands `job` over for the cutoff at which the log holds `records` records, and returns the
    /// cutoff's number (counting from 1). With [`CHANNEL_CUTOFFS`] cutoffs waiting behind the one
    /// being synced this waits for room, and is counted: nothing is dropped. `Err` when the writer
    /// has stopped.
    pub fn submit(&mut self, job: SyncJob, records: u64) -> Result<u64, String> {
        let mut waited = false;
        if self.lag() > CHANNEL_CUTOFFS as u64 {
            waited = true;
            self.behind.full_waits = self.behind.full_waits.saturating_add(1);
            self.wait_for_room();
        }
        self.hand(job, Work::Cutoff { records }, waited)?;
        self.requested = self.requested.saturating_add(1);
        Ok(self.requested)
    }

    /// Waits until the cutoffs behind the one being synced leave room, or the writer can finish
    /// no more of them.
    fn wait_for_room(&self) {
        let mut slot = self
            .shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while self.lag() > CHANNEL_CUTOFFS as u64
            && slot.is_none()
            && !self.shared.record_lost.load(Ordering::Acquire)
            && !self.handle.as_ref().is_some_and(|h| h.is_finished())
        {
            slot = self
                .shared
                .done
                .wait_timeout(slot, std::time::Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Sends one item. A full channel makes this wait for room, counted unless `waited` says this
    /// hand-over is counted already.
    fn hand(&mut self, job: SyncJob, work: Work, waited: bool) -> Result<(), String> {
        let Some(send) = self.send.as_ref() else {
            return Err("the sync writer is finished".into());
        };
        let item = Item {
            job,
            work,
            queued: Instant::now(),
        };
        match send.try_send(item) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(item)) => {
                if !waited {
                    self.behind.full_waits = self.behind.full_waits.saturating_add(1);
                }
                send.send(item)
                    .map_err(|_| "the sync writer stopped".to_string())
            }
            Err(TrySendError::Disconnected(_)) => Err("the sync writer stopped".into()),
        }
    }

    /// Hands over the sync of the entry audit chain's file(s) for the records an input wrote, and
    /// returns its number among the audit syncs (counting from 1). It runs after every item handed
    /// over before it, so the input's own record is written first. It is not a cutoff: it does not
    /// count toward the lag or the durable cutoffs. A full channel makes this wait for room.
    pub fn submit_audit(&mut self, job: SyncJob) -> Result<u64, String> {
        self.hand(job, Work::Audit, false)?;
        self.audit_requested = self.audit_requested.saturating_add(1);
        Ok(self.audit_requested)
    }

    /// Hands over the write of one record of the log, whose digest is `tail`.
    pub fn submit_record(&mut self, job: SyncJob, tail: [u8; 32]) -> Result<(), String> {
        self.hand(job, Work::Record { tail }, false)
    }

    /// Hands over a write of the evidence.
    pub fn submit_line(&mut self, job: SyncJob) -> Result<(), String> {
        self.hand(job, Work::Line, false)
    }

    /// The log held `records` records, the last with digest `tail`, when its writes began to come
    /// here. Called before the first of them.
    pub fn start_at(&mut self, records: u64, tail: [u8; 32]) {
        self.shared
            .records_written
            .store(records, Ordering::Release);
        *self
            .shared
            .written_tail
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = tail;
    }

    /// The first write that failed, if any.
    pub fn write_failure(&self) -> Option<(Lost, String)> {
        self.shared.write_failure()
    }

    /// When a record failed to be written: the records the log holds, and the digest of the last.
    pub fn records_kept(&self) -> Option<(u64, [u8; 32])> {
        self.shared.record_lost.load(Ordering::Acquire).then(|| {
            (
                self.shared.records_written.load(Ordering::Acquire),
                *self
                    .shared
                    .written_tail
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
            )
        })
    }

    /// What the writer has written, for a job that runs after a record's.
    pub fn written(&self) -> Written {
        Written(Arc::clone(&self.shared))
    }

    /// Earlier cutoffs not yet on disk, as of now; call it before [`SyncWriter::submit`] for the
    /// lag the next cutoff is written under.
    pub fn lag(&self) -> u64 {
        self.requested
            .saturating_sub(self.shared.durable_cutoffs.load(Ordering::Acquire))
    }

    /// Notes the lag seen as a cutoff is written and returns whether "log behind" is raised now:
    /// raised past [`BEHIND_AFTER`], cleared at [`CAUGHT_UP`] or less.
    pub fn note_lag(&mut self, lag: u64) -> bool {
        self.behind.max_lag = self.behind.max_lag.max(lag);
        if !self.raised && lag > BEHIND_AFTER {
            self.raised = true;
            self.behind.episodes = self.behind.episodes.saturating_add(1);
        } else if self.raised && lag <= CAUGHT_UP {
            self.raised = false;
        }
        self.raised
    }

    /// Cutoffs on disk, and the records the log held at the last of them.
    pub fn durable(&self) -> (u64, u64) {
        (
            self.shared.durable_cutoffs.load(Ordering::Acquire),
            self.shared.durable_records.load(Ordering::Acquire),
        )
    }

    /// The queue time and the sync time of the cutoff last finished, nanoseconds.
    pub fn last_timing(&self) -> (u64, u64) {
        (
            self.shared.last_queue_ns.load(Ordering::Relaxed),
            self.shared.last_sync_ns.load(Ordering::Relaxed),
        )
    }

    /// The first failure, if any.
    pub fn failure(&self) -> Option<String> {
        self.shared.failure()
    }

    /// Waits until cutoff `cutoff` is on disk. `Err` is the failure that came first.
    pub fn wait_for(&self, cutoff: u64) -> Result<(), String> {
        self.wait_on(&self.shared.durable_cutoffs, cutoff, true)
    }

    /// Where audit sync number `audit` stands, without waiting: `None` while it is queued or
    /// running, `Some(Ok)` when it has run, `Some(Err)` with the failure that came first.
    pub fn audit_state(&self, audit: u64) -> Option<Result<(), String>> {
        if self.shared.audit_done.load(Ordering::Acquire) >= audit {
            return Some(Ok(()));
        }
        if let Some(reason) = self.shared.failure() {
            return Some(Err(reason));
        }
        if self.handle.as_ref().is_some_and(|h| h.is_finished()) {
            return Some(Err("the sync writer stopped".into()));
        }
        None
    }

    /// Waits until audit sync number `audit` has run. `Err` is the failure that came first.
    pub fn wait_for_audit(&self, audit: u64) -> Result<(), String> {
        self.wait_on(&self.shared.audit_done, audit, false)
    }

    /// `of_log` is whether a record that was not written ends the wait, as it does for a cutoff.
    fn wait_on(&self, counter: &AtomicU64, cutoff: u64, of_log: bool) -> Result<(), String> {
        let mut slot = self
            .shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // A test never waits for ever: a sync that is lost makes it fail in half a minute.
        #[cfg(test)]
        let give_up = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if counter.load(Ordering::Acquire) >= cutoff {
                return Ok(());
            }
            #[cfg(test)]
            if Instant::now() > give_up {
                return Err("the test gave up waiting for the sync".into());
            }
            if let Some(reason) = slot.clone() {
                return Err(reason);
            }
            if let Some((Lost::Record, reason)) = self.shared.write_failure().filter(|_| of_log) {
                return Err(reason);
            }
            if self.handle.as_ref().is_some_and(|h| h.is_finished()) {
                return Err("the sync writer stopped".into());
            }
            // A bounded wait: the worker's last wake and a thread that ended are both seen.
            slot = self
                .shared
                .done
                .wait_timeout(slot, std::time::Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Closes the channel, lets every queued write and sync run and joins the thread. What was durable is
    /// read after the join, so it is final.
    pub fn finish(&mut self) -> Drained {
        self.send = None;
        if let Some(handle) = self.handle.take() {
            if handle.join().is_err() {
                self.shared.fail("the sync worker panicked".into());
            }
        }
        let (durable_cutoffs, durable_records) = self.durable();
        let mut behind = self.behind;
        behind.open_at_end = self.raised;
        Drained {
            requested_cutoffs: self.requested,
            durable_cutoffs,
            durable_records,
            failure: self.shared.failure(),
            behind,
        }
    }
}

impl Drop for SyncWriter {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
#[path = "durable_sync_tests.rs"]
mod tests;
