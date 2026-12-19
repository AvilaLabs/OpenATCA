//! The writer thread that makes the input log durable behind the step (row w2-66, group commit).
//! Shell.
//!
//! At each frame cutoff the session writes the record, hands the sync of it to this thread over a
//! bounded channel and goes on with the step: it does not wait for the disk. The thread runs the
//! syncs in the order they were handed over and, after each, publishes how many cutoffs and how
//! many records are on disk (the durable watermark). A paced run never waits for room: a full
//! channel, or ten cutoffs waiting behind the sync, stops the log at once where it stands (the disk
//! is down, not slow). An unpaced run waits for room, bounded by the limit, as its back pressure
//! (see [`Pacing`]). A failed sync is kept for the caller to read, which closes the log where it
//! stands. See OA-REG-078 for what is durable when.
//!
//! The writes of the input log and its evidence go through the same channel (row w2-67), so the
//! step makes no call on their files and the writer makes them in the order the step did. A write
//! that fails is kept for the caller to read, as a failed sync is.
//!
//! No wait on the writer is without an end (row w5-05). The writer runs one item at a time, so a
//! call that never returns, a disk that hangs without an error, would hold every wait behind it
//! for ever. A wait ends at the first of two things: the input's own deadline, [`WRITER_WAIT`]
//! after it began and shared by every wait it makes, and the item the writer is running having
//! run for [`WRITER_WAIT`] (so a step that reaches the lag limit behind a hung call, which has
//! had its time already, does not wait for another). The wait then gives the writer up: the
//! failure it returns is the disk not answering, the caller stops the log through the path of any
//! failed sync, and nothing waits on that writer again. What the hung call does when it returns
//! changes nothing: no later item runs and no counter moves (see [`Shared::abandon`]). The
//! thread is not killed (std has no way to), and `finish` does not join it for ever.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::loop_wake::LoopWake;

/// Cutoffs that may wait behind the one being synced: ten seconds at one cutoff a second. A crash
/// loses at most these and the one being synced.
pub const CHANNEL_CUTOFFS: usize = 10;

/// The longest an input waits on the writer, and the longest one item may run before the writer
/// is given up on: [`CHANNEL_CUTOFFS`] cutoffs at one cutoff a second, the time the lag limit is
/// itself worth. A disk that has not answered one call in that time is down, not slow: more than
/// the 187 to 690 ms the fsync p95 reached on the development laptop under load, by a factor of
/// fourteen at the least.
pub const WRITER_WAIT: Duration = Duration::from_secs(CHANNEL_CUTOFFS as u64);

/// How often the close looks again for the writer to finish, which is short as an item that ends
/// is not announced to it.
const ROOM_POLL: Duration = Duration::from_millis(5);

/// How often a wait looks again when nothing woke it. A bound on how late a wait sees the end of
/// the writer or its own deadline.
const POLL: Duration = Duration::from_millis(50);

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
    /// The clock the stamps below count from.
    epoch: Instant,
    /// When the item the writer is running began, as nanoseconds after `epoch` plus one; 0 when it
    /// is running none.
    running_since: AtomicU64,
    /// When the input now being applied began, in the same terms; 0 between inputs.
    input_began: AtomicU64,
    /// Whether a caller gave the writer up (see [`Shared::abandon`]).
    abandoned: AtomicBool,
    /// Set when the thread has ended, however it ended.
    exited: AtomicBool,
    /// Rung wherever `done` is: a cutoff became durable, or the log failed or was given up.
    wake: Arc<LoopWake>,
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
        self.wake.ring();
    }

    fn write_failure(&self) -> Option<(Lost, String)> {
        self.write_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `at` as a stamp: nanoseconds after `epoch`, plus one so that 0 can mean none.
    fn stamp(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_nanos())
            .unwrap_or(u64::MAX - 1)
            .saturating_add(1)
    }

    /// The instant a stamp is.
    fn instant(&self, stamp: u64) -> Option<Instant> {
        self.epoch
            .checked_add(Duration::from_nanos(stamp.saturating_sub(1)))
    }

    /// How long the item the writer is running has been running; `None` when it is running none.
    fn running_for(&self) -> Option<Duration> {
        let since = self.running_since.load(Ordering::Acquire);
        if since == 0 {
            return None;
        }
        let began = self.instant(since)?;
        Some(Instant::now().saturating_duration_since(began))
    }

    /// Gives the writer up: a caller waited as long as it may. The failure becomes `reason` (or
    /// stays the failure that came first, which is returned). From here the writer runs no item,
    /// publishes nothing and takes nothing, so what the log reports at its stop is final: a call
    /// that was running and returns later changes no count, and the items queued behind it are
    /// never run. Done under the lock the writer publishes under, so a publication is wholly
    /// before or wholly refused.
    fn abandon(&self, reason: String) -> String {
        let mut slot = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        self.abandoned.store(true, Ordering::Release);
        // The records the writer has not written are not written now, whatever its queue holds.
        self.record_lost.store(true, Ordering::Release);
        let text = slot.get_or_insert(reason).clone();
        drop(slot);
        self.done.notify_all();
        self.wake.ring();
        text
    }

    /// Runs one item and publishes what it did.
    fn run(&self, item: Item) {
        let Item { job, work, queued } = item;
        // After the writer is given up nothing is run, the evidence lines included: the log is
        // closed where it stood, and a call that was left running is the only one that finishes.
        if self.abandoned.load(Ordering::Acquire) {
            return;
        }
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
        self.running_since
            .store(self.stamp(started), Ordering::Release);
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)) {
            Ok(outcome) => outcome.map_err(|error| error.to_string()),
            Err(_) => Err("the sync worker panicked".into()),
        };
        self.running_since.store(0, Ordering::Release);
        // What a call that returns after the writer was given up did is on disk and nowhere else.
        let mut gate = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        if self.abandoned.load(Ordering::Acquire) {
            return;
        }
        let timing = || {
            let queue_ns = crate::wait_split::ns_between(queued, started);
            self.last_queue_ns.store(queue_ns, Ordering::Relaxed);
            let sync_ns = crate::wait_split::since_ns(started);
            self.last_sync_ns.store(sync_ns, Ordering::Relaxed);
        };
        // Whether a caller may be waiting for what this item did.
        let mut wake = true;
        match (work, outcome) {
            (Work::Cutoff { records }, Ok(())) => {
                timing();
                self.durable_records.store(records, Ordering::Release);
                self.durable_cutoffs.fetch_add(1, Ordering::Release);
            }
            (Work::Audit, Ok(())) => {
                timing();
                self.audit_done.fetch_add(1, Ordering::Release);
            }
            (Work::Record { tail }, Ok(())) => {
                *self
                    .written_tail
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = tail;
                self.records_written.fetch_add(1, Ordering::Release);
                wake = false;
            }
            (Work::Line, Ok(())) => wake = false,
            (Work::Cutoff { .. } | Work::Audit, Err(reason)) => {
                gate.get_or_insert(reason);
            }
            (Work::Record { .. }, Err(reason)) => {
                self.record_lost.store(true, Ordering::Release);
                self.note_write_failure(Lost::Record, reason);
            }
            (Work::Line, Err(reason)) => self.note_write_failure(Lost::Evidence, reason),
        }
        drop(gate);
        if wake {
            self.done.notify_all();
            self.wake.ring();
        }
    }

    fn note_write_failure(&self, what: Lost, reason: String) {
        self.write_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert((what, reason));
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

/// How the run that owns the writer is driven, set by the caller and never inferred from timing.
/// A paced run (a live session, one cutoff a second) never waits for the disk: a full queue, or ten
/// cutoffs waiting behind the sync, means the disk is down and not slow, and the writer is given up
/// at once. An unpaced run (a recording replayed as fast as the machine goes, a measurement) can
/// fill the queue on a healthy disk, and its wait for room is its back pressure: it waits, for no
/// longer than the one deadline of the input ([`WRITER_WAIT`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pacing {
    Paced,
    Unpaced,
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
    /// Times a hand-over found the channel full or the disk ten cutoffs behind: a paced run gave
    /// the writer up at once, an unpaced run waited for room.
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
    /// Whether the writer was given up: a call on its thread did not return in time and was left
    /// running, so the thread may still be alive and the log's files may still be held by it.
    pub abandoned: bool,
    pub behind: BehindSummary,
}

/// The writer thread and the caller's side of it. A7.2: cold struct; one per log.
pub struct SyncWriter {
    /// Whether a full queue stops the log at once or is waited out (see [`Pacing`]).
    pacing: Pacing,
    send: Option<SyncSender<Item>>,
    shared: Arc<Shared>,
    handle: Option<std::thread::JoinHandle<()>>,
    requested: u64,
    audit_requested: u64,
    behind: BehindSummary,
    raised: bool,
    /// The earlier cutoffs not yet on disk past which "log behind" is raised: [`BEHIND_AFTER`],
    /// another in a test that holds the strip still on a machine that is not.
    behind_after: u64,
    /// How long a wait lasts and how long an item may run: [`WRITER_WAIT`], shorter in a test.
    limit: Duration,
}

impl SyncWriter {
    /// Starts the thread. `Err` when the system gives no thread: the caller keeps its own sync.
    pub fn start() -> io::Result<Self> {
        Self::start_with(Arc::new(LoopWake::new()))
    }

    /// As [`SyncWriter::start`], ringing `wake` whenever a cutoff becomes durable or the log fails.
    pub fn start_with(wake: Arc<LoopWake>) -> io::Result<Self> {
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
            epoch: Instant::now(),
            running_since: AtomicU64::new(0),
            input_began: AtomicU64::new(0),
            abandoned: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            wake,
        });
        let (send, receive) = sync_channel::<Item>(QUEUE_ITEMS);
        let theirs = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("input-log-sync".into())
            .spawn(move || {
                for item in receive {
                    theirs.run(item);
                }
                theirs.exited.store(true, Ordering::Release);
            })?;
        Ok(Self {
            send: Some(send),
            shared,
            handle: Some(handle),
            requested: 0,
            audit_requested: 0,
            behind: BehindSummary::default(),
            raised: false,
            behind_after: BEHIND_AFTER,
            limit: WRITER_WAIT,
            pacing: Pacing::Paced,
        })
    }

    /// Hands `job` over for the cutoff at which the log holds `records` records, and returns the
    /// cutoff's number (counting from 1). With [`CHANNEL_CUTOFFS`] cutoffs already waiting behind
    /// the one being synced a paced run gives the writer up at once (the disk is ten seconds
    /// behind: down, not slow); an unpaced run waits for room, counted, for no longer than the
    /// limit. `Err` then, or when the writer has stopped.
    pub fn submit(&mut self, job: SyncJob, records: u64) -> Result<u64, String> {
        if self.shared.abandoned.load(Ordering::Acquire) {
            return Err(self.shared.failure().unwrap_or_default());
        }
        let mut waited = false;
        if self.lag() > CHANNEL_CUTOFFS as u64 {
            if self.pacing == Pacing::Paced {
                return Err(self.stopped("ten cutoffs are waiting behind its sync"));
            }
            waited = true;
            self.behind.full_waits = self.behind.full_waits.saturating_add(1);
            self.wait_for_room()?;
        }
        self.hand(job, Work::Cutoff { records }, waited)?;
        self.requested = self.requested.saturating_add(1);
        Ok(self.requested)
    }

    /// Whether the writer was given up and its thread has not returned from the call it is on: a
    /// thread the operating system has not given back (see `entry_chain_writer`).
    pub fn hung(&self) -> bool {
        self.shared.abandoned.load(Ordering::Acquire) && !self.exited()
    }

    /// How long a wait lasts and how long an item may run before the writer is given up.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Whether the thread has ended.
    pub fn exited(&self) -> bool {
        self.shared.exited.load(Ordering::Acquire)
    }

    /// How long the item the thread is running has run, if it is running one.
    pub fn item_running_for(&self) -> Option<Duration> {
        self.shared.running_for()
    }

    /// Sets how the run is driven (see [`Pacing`]). Paced until set.
    pub fn set_pacing(&mut self, pacing: Pacing) {
        self.pacing = pacing;
    }

    /// The writer is given up now, without a wait: the queue is full or the disk is too far behind.
    /// Counted, and the failure is the disk not answering.
    fn stopped(&mut self, what: &str) -> String {
        self.behind.full_waits = self.behind.full_waits.saturating_add(1);
        self.shared
            .abandon(format!("the disk did not answer: {what}"))
    }

    /// The wording of the failure a wait that reached its limit returns.
    fn gave_up(&self, what: &str) -> String {
        self.shared.abandon(format!(
            "the disk did not answer within {:?} ({what})",
            self.limit
        ))
    }

    /// Starts the deadline of the input now being applied, shared by every wait it makes, at
    /// [`WRITER_WAIT`] from now. `false` when an input began already (the caller that began it ends
    /// it). A wait made outside an input has a deadline of its own, from when it begins.
    pub fn begin_input(&self) -> bool {
        let began = self.shared.stamp(Instant::now());
        self.shared
            .input_began
            .compare_exchange(0, began, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Ends the input [`SyncWriter::begin_input`] began.
    pub fn end_input(&self) {
        self.shared.input_began.store(0, Ordering::Release);
    }

    /// The instant the wait now made must end by.
    fn deadline(&self) -> Instant {
        let began = self.shared.input_began.load(Ordering::Acquire);
        let from = self
            .shared
            .instant(began)
            .filter(|_| began != 0)
            .unwrap_or_else(Instant::now);
        from.checked_add(self.limit).unwrap_or(from)
    }

    /// Whether a wait that ends at `deadline` has run out: the deadline is past, or the item the
    /// writer is running has run for the limit.
    fn expired(&self, deadline: Instant) -> bool {
        Instant::now() >= deadline
            || self
                .shared
                .running_for()
                .is_some_and(|running| running >= self.limit)
    }

    /// Waits until the cutoffs behind the one being synced leave room, or the writer can finish
    /// no more of them. `Err` when the wait ran out: the writer is given up.
    fn wait_for_room(&self) -> Result<(), String> {
        let deadline = self.deadline();
        let mut slot = self
            .shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.shared.abandoned.load(Ordering::Acquire) {
                return Err(slot.clone().unwrap_or_default());
            }
            if self.lag() <= CHANNEL_CUTOFFS as u64
                || slot.is_some()
                || self.shared.record_lost.load(Ordering::Acquire)
                || self.handle.as_ref().is_some_and(|h| h.is_finished())
            {
                return Ok(());
            }
            if self.expired(deadline) {
                drop(slot);
                return Err(self.gave_up("waiting for room behind the syncs"));
            }
            slot = self
                .shared
                .done
                .wait_timeout(slot, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Sends one item. A full queue gives a paced run's writer up at once, and counts it; an
    /// unpaced run's hand-over waits for room, counted unless `waited` says this hand-over is
    /// counted already, and for no longer than the limit.
    fn hand(&mut self, job: SyncJob, work: Work, waited: bool) -> Result<(), String> {
        if self.shared.abandoned.load(Ordering::Acquire) {
            return Err(self.shared.failure().unwrap_or_default());
        }
        let Some(send) = self.send.as_ref() else {
            return Err("the sync writer is finished".into());
        };
        let mut item = Item {
            job,
            work,
            queued: Instant::now(),
        };
        let mut deadline = None;
        loop {
            match send.try_send(item) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err("the sync writer stopped".into()),
                Err(TrySendError::Full(back)) => item = back,
            }
            if self.pacing == Pacing::Paced {
                return Err(self.stopped("its queue is full"));
            }
            let by = match deadline {
                Some(by) => by,
                None => {
                    if !waited {
                        self.behind.full_waits = self.behind.full_waits.saturating_add(1);
                    }
                    let by = self.deadline();
                    deadline = Some(by);
                    by
                }
            };
            if self.shared.abandoned.load(Ordering::Acquire) {
                return Err(self.shared.failure().unwrap_or_default());
            }
            if self.expired(by) {
                return Err(self.gave_up("waiting for room in the queue"));
            }
            std::thread::sleep(ROOM_POLL);
        }
    }

    /// Hands over the sync of the entry audit chain's file(s) for the records an input wrote, and
    /// returns its number among the audit syncs (counting from 1). It runs after every item handed
    /// over before it, so the input's own record is written first. It is not a cutoff: it does not
    /// count toward the lag or the durable cutoffs. A full channel gives the writer up at once.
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

    /// Tests: the lag past which "log behind" is raised, in place of [`BEHIND_AFTER`].
    #[cfg(test)]
    pub(crate) fn set_behind_after(&mut self, lag: u64) {
        self.behind_after = lag;
    }

    /// Notes the lag seen as a cutoff is written and returns whether "log behind" is raised now:
    /// raised past [`BEHIND_AFTER`], cleared at [`CAUGHT_UP`] or less.
    pub fn note_lag(&mut self, lag: u64) -> bool {
        self.behind.max_lag = self.behind.max_lag.max(lag);
        if !self.raised && lag > self.behind_after {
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

    /// Waits until cutoff `cutoff` is on disk. `Err` is the failure that came first, or the disk
    /// not answering in time.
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
        // Not a wait, but the ticket of a command that never leaves "recording" when the call
        // ahead of its sync does not return: that call has run for the limit, so it is given up.
        if self
            .shared
            .running_for()
            .is_some_and(|running| running >= self.limit)
        {
            return Some(Err(self.gave_up("a call on the writer did not return")));
        }
        None
    }

    /// Waits until audit sync number `audit` has run. `Err` is the failure that came first, or the
    /// disk not answering in time.
    pub fn wait_for_audit(&self, audit: u64) -> Result<(), String> {
        self.wait_on(&self.shared.audit_done, audit, false)
    }

    /// `of_log` is whether a record that was not written ends the wait, as it does for a cutoff.
    fn wait_on(&self, counter: &AtomicU64, cutoff: u64, of_log: bool) -> Result<(), String> {
        let deadline = self.deadline();
        let mut slot = self
            .shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            // What a writer that was given up finished before then counts; nothing after.
            if counter.load(Ordering::Acquire) >= cutoff {
                return Ok(());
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
            if self.expired(deadline) {
                drop(slot);
                return Err(self.gave_up(if of_log {
                    "waiting for the log's sync"
                } else {
                    "waiting for the entry audit's sync"
                }));
            }
            // A bounded wait: the worker's last wake and a thread that ended are both seen.
            slot = self
                .shared
                .done
                .wait_timeout(slot, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Whether a caller gave the writer up (see the module doc): the thread may be alive, in a call
    /// that has not returned.
    pub fn abandoned(&self) -> bool {
        self.shared.abandoned.load(Ordering::Acquire)
    }

    /// Closes the channel, lets every queued write and sync run and joins the thread. What was
    /// durable is read after the join, so it is final. The join is bounded: when the writer has
    /// not finished within the limit of the close beginning, or the item it is running has run
    /// for the limit, the writer is given up and the thread is left (its handle is dropped, so it
    /// runs on detached; it ends when its call returns, finds the writer given up and runs
    /// nothing more, or with the process). The failure then says the disk did not answer.
    pub fn finish(&mut self) -> Drained {
        self.send = None;
        if let Some(handle) = self.handle.take() {
            let deadline = Instant::now()
                .checked_add(self.limit)
                .unwrap_or_else(Instant::now);
            loop {
                if handle.is_finished() {
                    if handle.join().is_err() {
                        self.shared.fail("the sync worker panicked".into());
                    }
                    break;
                }
                if self.abandoned() {
                    break;
                }
                if self.expired(deadline) {
                    self.gave_up("closing the log");
                    break;
                }
                let slot = self
                    .shared
                    .failure
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                drop(
                    self.shared
                        .done
                        .wait_timeout(slot, ROOM_POLL)
                        .unwrap_or_else(PoisonError::into_inner),
                );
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
            abandoned: self.abandoned(),
            behind,
        }
    }

    /// Tests: a shorter limit than [`WRITER_WAIT`], so a hang is met in a fraction of a second.
    #[cfg(test)]
    pub(crate) fn set_limit(&mut self, limit: Duration) {
        self.limit = limit;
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
