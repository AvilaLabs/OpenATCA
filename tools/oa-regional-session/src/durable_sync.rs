//! The writer thread that makes the input log durable behind the step (row w2-66, group commit).
//! Shell.
//!
//! At each frame cutoff the session writes the record, hands the sync of it to this thread over a
//! bounded channel and goes on with the step: it does not wait for the disk. The thread runs the
//! syncs in the order they were handed over and, after each, publishes how many cutoffs and how
//! many records are on disk (the durable watermark). Nothing is dropped: a full channel makes the
//! caller wait, and a failed sync is kept for the caller to read, which closes the log where it
//! stands. See OA-REG-078 for what is durable when.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Instant;

/// Cutoffs the channel holds: ten seconds at one cutoff a second. A crash loses at most these and
/// the one being synced.
pub const CHANNEL_CUTOFFS: usize = 10;

/// The log is behind when more than this many earlier cutoffs are not yet on disk as the next one
/// is written; it stops being behind when that count is back at [`CAUGHT_UP`] or fewer. One
/// cutoff in flight is the normal state of a log that syncs while the next step runs.
pub const BEHIND_AFTER: u64 = 2;
/// The count of earlier cutoffs not yet on disk at which a raised "log behind" is cleared.
pub const CAUGHT_UP: u64 = 1;

/// One sync: runs on the writer thread, and is `Ok` when what it was made for is on disk.
pub type SyncJob = Box<dyn FnOnce() -> io::Result<()> + Send + 'static>;

/// What the writer thread publishes and the session reads.
// A7.2: cold struct, size guard waived; one per log.
struct Shared {
    /// Cutoffs whose sync has finished, and the records the log held at the last of them.
    durable_cutoffs: AtomicU64,
    durable_records: AtomicU64,
    /// The first sync that failed, or the writer's panic: the log closes where it stands.
    failure: Mutex<Option<String>>,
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
    /// Cutoffs that found the channel full and waited for room.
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
    send: Option<SyncSender<(SyncJob, u64, Instant, bool)>>,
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
            done: Condvar::new(),
        });
        let (send, receive) = sync_channel::<(SyncJob, u64, Instant, bool)>(CHANNEL_CUTOFFS);
        let theirs = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("input-log-sync".into())
            .spawn(move || {
                for (job, records, queued, audit) in receive {
                    if theirs.failure().is_some() {
                        // After a failure nothing more is claimed durable; the queue is emptied
                        // so no caller waits on a full channel.
                        continue;
                    }
                    let started = Instant::now();
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    let queue_ns = crate::wait_split::ns_between(queued, started);
                    let sync_ns = crate::wait_split::since_ns(started);
                    match outcome {
                        Ok(Ok(())) => {
                            theirs.last_queue_ns.store(queue_ns, Ordering::Relaxed);
                            theirs.last_sync_ns.store(sync_ns, Ordering::Relaxed);
                            if audit {
                                theirs.audit_done.fetch_add(1, Ordering::Release);
                            } else {
                                theirs.durable_records.store(records, Ordering::Release);
                                theirs.durable_cutoffs.fetch_add(1, Ordering::Release);
                            }
                            // Wake under the lock, so a waiter cannot miss it between its check
                            // and its wait.
                            drop(
                                theirs
                                    .failure
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner),
                            );
                            theirs.done.notify_all();
                        }
                        Ok(Err(error)) => theirs.fail(error.to_string()),
                        Err(_) => theirs.fail("the sync worker panicked".into()),
                    }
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
    /// cutoff's number (counting from 1). A full channel makes this wait for room, and is counted:
    /// nothing is dropped. `Err` when the writer has stopped.
    pub fn submit(&mut self, job: SyncJob, records: u64) -> Result<u64, String> {
        let Some(send) = self.send.as_ref() else {
            return Err("the sync writer is finished".into());
        };
        match send.try_send((job, records, Instant::now(), false)) {
            Ok(()) => {}
            Err(TrySendError::Full(item)) => {
                self.behind.full_waits = self.behind.full_waits.saturating_add(1);
                send.send(item)
                    .map_err(|_| "the sync writer stopped".to_string())?;
            }
            Err(TrySendError::Disconnected(_)) => return Err("the sync writer stopped".into()),
        }
        self.requested = self.requested.saturating_add(1);
        Ok(self.requested)
    }

    /// Hands over the sync of the entry audit chain's file(s) for the records an input wrote, and
    /// returns its number among the audit syncs (counting from 1). It runs after every sync handed
    /// over before it, so the input's own record is on disk first. It is not a cutoff: it does not
    /// count toward the lag or the durable cutoffs. A full channel makes this wait for room.
    pub fn submit_audit(&mut self, job: SyncJob) -> Result<u64, String> {
        let Some(send) = self.send.as_ref() else {
            return Err("the sync writer is finished".into());
        };
        send.send((job, 0, Instant::now(), true))
            .map_err(|_| "the sync writer stopped".to_string())?;
        self.audit_requested = self.audit_requested.saturating_add(1);
        Ok(self.audit_requested)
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
        self.wait_on(&self.shared.durable_cutoffs, cutoff)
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
        self.wait_on(&self.shared.audit_done, audit)
    }

    fn wait_on(&self, counter: &AtomicU64, cutoff: u64) -> Result<(), String> {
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

    /// Closes the channel, lets every queued sync run and joins the thread. What was durable is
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
