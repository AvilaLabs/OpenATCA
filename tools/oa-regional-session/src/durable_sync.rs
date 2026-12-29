//! The writer thread that makes the input log durable behind the step (row w2-66, group commit).
//! Shell.
//!
//! At each frame cutoff the session writes the record, hands the sync of it to this thread over a
//! bounded channel and goes on with the step: it does not wait for the disk. The thread runs the
//! syncs in the order they were handed over and, after each, publishes how many cutoffs and how
//! many records are on disk (the durable watermark). A paced run has a person at it, and its picture
//! comes before its log: it waits for the disk for [`STEP_WAIT`] in a second at the most, all its
//! waits together, and a full channel, or ten seconds waiting behind the sync, that does not clear
//! in that time stops the log where it stands. An unpaced run waits for room, bounded by the limit,
//! as its back pressure (see [`Pacing`]). A failed sync is kept for the caller to read, which closes
//! the log where it stands. See OA-REG-078 for what is durable when.
//!
//! Two kinds of cutoff come here. One closes a second of the session ([`SyncWriter::submit`]). The
//! other is a flush of rows of the entry audit chain ([`SyncWriter::submit_flush`]), and as many
//! come as rows are written, several in one second on a slow disk. Both are numbered, so that a
//! caller can ask whether either is on disk; only the first stands for a second, so only it counts
//! toward the ten and toward "log behind". One flush waits at the most: the session makes the next
//! when the last is on disk, and that one takes every row written meanwhile, up to 64
//! (`entry_pump`).
//!
//! The writes of the input log and its evidence go through the same channel (row w2-67), so the
//! step makes no call on their files and the writer makes them in the order the step did. A write
//! that fails is kept for the caller to read, as a failed sync is.
//!
//! No wait on the writer is without an end (row w5-05). The writer runs one item at a time, so a
//! call that never returns, a disk that hangs without an error, would hold every wait behind it
//! for ever. A wait ends at the first of two things: the input's own deadline, [`WRITER_WAIT`]
//! after it began and shared by every wait it makes, and the call the writer is on having run for
//! [`WRITER_WAIT`] (so a step that reaches the lag limit behind a hung call, which has had its
//! time already, does not wait for another). An item is one call, but for a job of audit rows,
//! which says when it begins each ([`CallClock`]): a long job on a slow disk is not a call that
//! hangs. The wait then gives the writer up: the
//! failure it returns is the disk not answering, the caller stops the log through the path of any
//! failed sync, and nothing waits on that writer again. What the hung call does when it returns
//! changes nothing: no later item runs and no counter moves (see [`Shared::abandon`]). The
//! thread is not killed (std has no way to), and `finish` does not join it for ever.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use crate::loop_wake::LoopWake;

/// Cutoffs that close a second that may wait behind the one being synced: ten seconds. A crash
/// loses at most these, the one being synced and the flushes between them.
pub const CHANNEL_CUTOFFS: usize = 10;

/// The longest an input waits on the writer, and the longest one call may run before the writer
/// is given up on: [`CHANNEL_CUTOFFS`] cutoffs at one cutoff a second, the time the lag limit is
/// itself worth. A disk that has not answered one call in that time is down, not slow: more than
/// the 187 to 690 ms the fsync p95 reached on the development laptop under load, by a factor of
/// fourteen at the least.
pub const WRITER_WAIT: Duration = Duration::from_secs(CHANNEL_CUTOFFS as u64);

/// The longest a paced run waits for the disk in each second of the clock, every wait of that second
/// together, so at most twice this in any one second whatever second of the clock it begins in. A
/// sync of a healthy disk fits, and what is left of the second is far more than a step takes, so a
/// disk that is slow for ever never makes one frame later than this, nor a later frame later still.
pub const STEP_WAIT: Duration = Duration::from_millis(50);

/// How often the close looks again for the writer to finish, which is short as an item that ends
/// is not announced to it.
const ROOM_POLL: Duration = Duration::from_millis(5);

/// How often a wait looks again when nothing woke it. A bound on how late a wait sees the end of
/// the writer or its own deadline.
const POLL: Duration = Duration::from_millis(50);

/// Items the channel holds: the cutoffs, and between them the records, evidence lines and audit
/// syncs. Past it the caller waits, as it does at [`CHANNEL_CUTOFFS`].
const QUEUE_ITEMS: usize = 1024;

/// The bytes of records and evidence lines the queue holds, the item being written among them, and
/// so the memory a disk that does not answer can take: 32 MiB. The eleven seconds the queue may be
/// behind are 5.3 MB of records at 10,000 aircraft, so this is six times the largest load. Past it
/// the queue is full, as it is at [`QUEUE_ITEMS`]; a single item larger than the bound is taken when
/// the queue holds no bytes, so a record is never one the queue can never take.
pub const QUEUE_BYTES: u64 = 32 * 1024 * 1024;

/// The log is behind when more than this many earlier seconds are not yet on disk as the next one
/// is written; it stops being behind when that count is back at [`CAUGHT_UP`] or fewer. One
/// cutoff in flight is the normal state of a log that syncs while the next step runs.
pub const BEHIND_AFTER: u64 = 2;
/// The count of earlier seconds not yet on disk at which a raised "log behind" is cleared.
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
    /// The sync of a cutoff, at which the log held `records` records; `second` when the cutoff
    /// closes a second, and not when it is a flush of the entry audit chain's rows; `at_ns` the
    /// session's time of that second, when it is known.
    Cutoff {
        records: u64,
        second: bool,
        at_ns: Option<i64>,
    },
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
    /// The bytes the job holds until it has run (see [`QUEUE_BYTES`]).
    bytes: u64,
}

/// What the writer thread publishes and the session reads.
// A7.2: cold struct, size guard waived; one per log.
struct Shared {
    /// Cutoffs whose sync has finished, and the records the log held at the last of them.
    durable_cutoffs: AtomicU64,
    durable_records: AtomicU64,
    /// Of those cutoffs, the ones that close a second.
    durable_seconds: AtomicU64,
    /// The session's time of the last of them that had one; `i64::MIN` before the first.
    durable_at_ns: AtomicI64,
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
    /// When the call on the disk the writer is on began (the item's own start until it says it
    /// begins one, [`CallClock`]), as nanoseconds after `epoch` plus one; 0 when it runs no item.
    running_since: AtomicU64,
    /// When the input now being applied began, in the same terms; 0 between inputs.
    input_began: AtomicU64,
    /// The bytes of the items handed over whose job has not ended (see [`QUEUE_BYTES`]).
    queued_bytes: AtomicU64,
    /// Whether a caller gave the writer up (see [`Shared::abandon`]).
    abandoned: AtomicBool,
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

    /// How long the call the writer is on has run; `None` when it is running no item.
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
        self.abandoned.store(true, Ordering::SeqCst);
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
        let Item {
            job, work, queued, ..
        } = item;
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
            .store(self.stamp(started), Ordering::SeqCst);
        // Looked at again now that the call is announced: a caller that gives the writer up either
        // is seen here, and the call is not made, or sees the call as one that is running.
        if self.abandoned.load(Ordering::SeqCst) {
            self.running_since.store(0, Ordering::SeqCst);
            return;
        }
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)) {
            Ok(outcome) => outcome.map_err(|error| error.to_string()),
            Err(_) => Err("the sync worker panicked".into()),
        };
        self.running_since.store(0, Ordering::SeqCst);
        LOG_CALLS.add(started.elapsed());
        if matches!(work, Work::Cutoff { .. }) && outcome.is_ok() {
            took_a_write();
        }
        LONGEST_CALL_NS.fetch_max(crate::wait_split::since_ns(started), Ordering::Relaxed);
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
            (
                Work::Cutoff {
                    records,
                    second,
                    at_ns,
                },
                Ok(()),
            ) => {
                timing();
                if let Some(at_ns) = at_ns {
                    self.durable_at_ns.store(at_ns, Ordering::Release);
                }
                self.durable_records.store(records, Ordering::Release);
                self.durable_seconds
                    .fetch_add(u64::from(second), Ordering::Release);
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

/// Times the calls on the disk of an item that makes several, each from its own start: the limit of
/// a call is not the limit of the item. A7.2: cold struct.
#[derive(Clone)]
pub struct CallClock(Arc<Shared>);

impl CallClock {
    /// The item now running, on whose thread this is called, begins a call.
    pub fn begin(&self) {
        self.0
            .running_since
            .store(self.0.stamp(Instant::now()), Ordering::Release);
    }
}

/// How the run that owns the writer is driven, set by the caller and never inferred from timing.
///
/// A paced run has a person in front of its picture, and the picture comes first: an old picture
/// looks current. It waits for the disk for [`STEP_WAIT`] in a second at the most. A full queue, or
/// ten seconds waiting behind the sync, that does not clear in that time gives the writer up, and the
/// log stops and says so; a sync a step would have waited for goes on behind it.
///
/// An unpaced run has nobody at it (a recording or a script gone through as fast as the machine
/// goes, a measurement, a session being rebuilt from its log): a late picture hurts no one and the
/// log must be whole. It can fill the queue on a healthy disk, and its wait for room is its back
/// pressure: it waits, for no longer than the one deadline of the input ([`WRITER_WAIT`]).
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
    /// The most earlier seconds that were not on disk as a new one was written.
    pub max_lag: u64,
    /// Whether it was still raised when the log closed.
    pub open_at_end: bool,
    /// Times a hand-over found the channel full or the disk ten seconds behind and waited for room.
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
    /// The seconds of the session handed over and not known to be on disk.
    pub seconds_waiting: u64,
    /// The session's time of the last second known to be on disk, when it was named.
    pub durable_at_ns: Option<i64>,
    pub behind: BehindSummary,
}

impl Drained {
    /// A log whose sync is beside the step, which is never behind, with all of it on disk.
    pub(crate) fn beside_step(cutoffs: u64, records: u64) -> Self {
        Self {
            requested_cutoffs: cutoffs,
            durable_cutoffs: cutoffs,
            durable_records: records,
            failure: None,
            abandoned: false,
            seconds_waiting: 0,
            durable_at_ns: None,
            behind: BehindSummary::default(),
        }
    }
}

/// The writer thread and the caller's side of it. A7.2: cold struct; one per log.
pub struct SyncWriter {
    /// Whether a full queue stops the log at once or is waited out (see [`Pacing`]).
    pacing: Pacing,
    send: Option<SyncSender<Item>>,
    shared: Arc<Shared>,
    handle: Option<std::thread::JoinHandle<()>>,
    requested: u64,
    /// Of the cutoffs handed over, the ones that close a second.
    requested_seconds: u64,
    audit_requested: u64,
    behind: BehindSummary,
    raised: bool,
    /// The earlier seconds not yet on disk past which "log behind" is raised: [`BEHIND_AFTER`],
    /// another in a test that holds the strip still on a machine that is not.
    behind_after: u64,
    /// The earlier seconds not yet on disk that leave no room for another: [`CHANNEL_CUTOFFS`],
    /// another in a measurement of what a wider bound would carry.
    most_behind: u64,
    /// The bytes the queue holds: [`QUEUE_BYTES`], fewer in a test.
    most_bytes: u64,
    /// How long a wait lasts and how long a call may run: [`WRITER_WAIT`], shorter in a test.
    limit: Duration,
    /// The second of the clock a paced run last waited in, and what it waited in it (see
    /// [`STEP_WAIT`]).
    waited: (u64, Duration),
}

/// The longest a call of a writer of this process has taken, of those that returned, in ns.
static LONGEST_CALL_NS: AtomicU64 = AtomicU64::new(0);

/// The longest a call on the disk has taken, of any writer of this process: what a healthy disk takes,
/// to be set against the time a stuck one is given.
pub fn longest_call() -> Duration {
    Duration::from_nanos(LONGEST_CALL_NS.load(Ordering::Relaxed))
}

/// The writers this process has started, for [`longest_running_call`].
static WRITERS: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// How long the call on the disk that has run longest, of any writer or [`DiskTry`] of this process, has
/// run; none while none of them runs one. A writer given up counts while its call has not returned.
pub fn longest_running_call() -> Option<Duration> {
    let writers = WRITERS.lock().unwrap_or_else(PoisonError::into_inner);
    let running = writers.iter().filter_map(Weak::upgrade);
    let writing = running.filter_map(|writer| writer.running_for()).max();
    drop(writers);
    let tries = TRIES.lock().unwrap_or_else(PoisonError::into_inner);
    let under_way = tries.iter().filter_map(Weak::upgrade);
    let trying = under_way.filter_map(|began| Some(since(&began)?.elapsed()));
    writing.max(trying.max())
}

/// What calls on the disk that returned have taken, for a measurement: how many, their sum, the longest,
/// and how many took each millisecond, the last for all longer.
struct CallTimes {
    by_ms: [AtomicU32; 1024],
    sum_us: AtomicU64,
    longest_us: AtomicU64,
}

impl CallTimes {
    const fn new() -> Self {
        Self {
            by_ms: [const { AtomicU32::new(0) }; 1024],
            sum_us: AtomicU64::new(0),
            longest_us: AtomicU64::new(0),
        }
    }

    fn add(&self, took: Duration) {
        let us = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.sum_us.fetch_add(us, Ordering::Relaxed);
        self.longest_us.fetch_max(us, Ordering::Relaxed);
        let at = usize::try_from(us / 1000).unwrap_or(1023).min(1023);
        if let Some(count) = self.by_ms.get(at) {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn text(&self) -> String {
        let counts: Vec<u64> = (self.by_ms.iter())
            .map(|count| u64::from(count.load(Ordering::Relaxed)))
            .collect();
        let all: u64 = counts.iter().sum();
        let mut below = 0;
        let p99 = counts.iter().position(|count| {
            below += count;
            below * 100 >= all * 99
        });
        let mean = self.sum_us.load(Ordering::Relaxed) / all.max(1);
        let longest = self.longest_us.load(Ordering::Relaxed);
        format!(
            "{all} made, mean {mean} us, p99 under {} ms, longest {longest} us",
            p99.unwrap_or(0) + 1
        )
    }
}

static LOG_CALLS: CallTimes = CallTimes::new();
static TRY_CALLS: CallTimes = CallTimes::new();

/// The times of the calls of the logs of this process and of its tries of the disk.
pub fn call_times() -> String {
    format!("log {}; tries {}", LOG_CALLS.text(), TRY_CALLS.text())
}

/// How long after the last synced write that returned the disk is tried (OA-REG-157).
pub const TRIED_EVERY: Duration = Duration::from_millis(250);
/// How soon a try that was not made for a call under way is looked at again.
const LOOKED_AGAIN: Duration = Duration::from_millis(20);
/// The bytes a try overwrites.
const TRIED_BYTES: [u8; 4096] = [0; 4096];

/// When a cutoff of a log of this process, or a try of the disk, was last synced.
static LAST_SYNCED: Mutex<Option<Instant>> = Mutex::new(None);
/// When the try under way began, of each [`DiskTry`], for [`longest_running_call`].
static TRIES: Mutex<Vec<Weak<Mutex<Option<Instant>>>>> = Mutex::new(Vec::new());

fn since(at: &Mutex<Option<Instant>>) -> Option<Instant> {
    *at.lock().unwrap_or_else(PoisonError::into_inner)
}

fn took_a_write() {
    *LAST_SYNCED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
}

/// How long until the disk is to be tried, none when now: the last synced write returned `last` ago, and
/// `running` says that a call is under way, which the disk is then seen by.
fn wait_to_try(last: Option<Duration>, running: bool) -> Option<Duration> {
    let fresh = last.and_then(|last| TRIED_EVERY.checked_sub(last));
    fresh
        .filter(|left| !left.is_zero())
        .or(running.then_some(LOOKED_AGAIN))
}

/// Tries the disk of a log's folder between the writes of the log, so that one that takes nothing is seen
/// without waiting for the next (OA-REG-157). One block of the process's own file is overwritten and synced.
/// The file is out of its folder as soon as it is made: nothing reads, copies or replays it, and it goes
/// with the process, however that ends.
pub struct DiskTry {
    folder: PathBuf,
    file: Option<File>,
    began: Arc<Mutex<Option<Instant>>>,
}

impl DiskTry {
    /// Touches the disk at its first try.
    pub fn new(folder: &Path) -> Self {
        let began = Arc::new(Mutex::new(None));
        let mut tries = TRIES.lock().unwrap_or_else(PoisonError::into_inner);
        tries.retain(|try_| try_.strong_count() > 0);
        tries.push(Arc::downgrade(&began));
        Self {
            folder: folder.to_path_buf(),
            file: None,
            began,
        }
    }

    /// Tries the disk if it is time, and gives how long until this is to be called again. It does not
    /// return while the disk does not.
    pub fn look(&mut self) -> Duration {
        let last = since(&LAST_SYNCED).map(|at| at.elapsed());
        if let Some(wait) = wait_to_try(last, longest_running_call().is_some()) {
            return wait;
        }
        self.try_once();
        TRIED_EVERY
    }

    /// One try, which counts as a call under way until it returns. One that fails says nothing: the
    /// log's own writes are what a disk that refuses is found by.
    fn try_once(&mut self) {
        *self.began.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        let began = Instant::now();
        let done = self.write();
        TRY_CALLS.add(began.elapsed());
        *self.began.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if done.is_ok() {
            took_a_write();
        }
    }

    fn write(&mut self) -> io::Result<()> {
        crate::step_io::stall_point(&self.folder, "disk-try");
        let file = match &mut self.file {
            Some(file) => file,
            none => none.insert(one_block(&self.folder)?),
        };
        file.write_all_at(&TRIED_BYTES, 0)?;
        file.sync_data()
    }
}

/// A file of one written block that is in no folder any more, so that a try changes no size and no name.
fn one_block(folder: &Path) -> io::Result<File> {
    let path = folder.join(format!("disk-try.{}", std::process::id()));
    let file = File::create(&path)?;
    std::fs::remove_file(&path)?;
    file.write_all_at(&TRIED_BYTES, 0)?;
    file.sync_all()?;
    Ok(file)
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
            durable_seconds: AtomicU64::new(0),
            durable_at_ns: AtomicI64::new(i64::MIN),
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
            queued_bytes: AtomicU64::new(0),
            abandoned: AtomicBool::new(false),
            wake,
        });
        {
            let mut writers = WRITERS.lock().unwrap_or_else(PoisonError::into_inner);
            writers.retain(|writer| writer.strong_count() > 0);
            writers.push(Arc::downgrade(&shared));
        }
        let (send, receive) = sync_channel::<Item>(QUEUE_ITEMS);
        let theirs = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("input-log-sync".into())
            .spawn(move || {
                for item in receive {
                    let bytes = item.bytes;
                    theirs.run(item);
                    theirs.queued_bytes.fetch_sub(bytes, Ordering::AcqRel);
                }
            })?;
        Ok(Self {
            send: Some(send),
            shared,
            handle: Some(handle),
            requested: 0,
            requested_seconds: 0,
            audit_requested: 0,
            behind: BehindSummary::default(),
            raised: false,
            behind_after: BEHIND_AFTER,
            most_behind: CHANNEL_CUTOFFS as u64,
            most_bytes: QUEUE_BYTES,
            limit: WRITER_WAIT,
            waited: (0, Duration::ZERO),
            pacing: Pacing::Paced,
        })
    }

    /// Hands `job` over for the cutoff that closes a second, at which the log holds `records`
    /// records, and returns the cutoff's number (counting from 1, the flushes of
    /// [`SyncWriter::submit_flush`] among them). With [`CHANNEL_CUTOFFS`] seconds already waiting
    /// behind the one being synced the run waits for room, counted: a paced run for what it may
    /// still wait in this second ([`STEP_WAIT`]), an unpaced one for no longer than the limit. `Err`
    /// when there was none, and the writer is given up, or when the writer has stopped.
    pub fn submit(&mut self, job: SyncJob, records: u64) -> Result<u64, String> {
        self.submit_second(job, records, None)
    }

    /// As [`SyncWriter::submit`], for the second the session names `at_ns` (see
    /// [`SyncWriter::durable_second`]).
    pub fn submit_second(
        &mut self,
        job: SyncJob,
        records: u64,
        at_ns: Option<i64>,
    ) -> Result<u64, String> {
        if self.shared.abandoned.load(Ordering::Acquire) {
            return Err(self.shared.failure().unwrap_or_default());
        }
        let mut waited = false;
        if self.lag() > self.most_behind {
            waited = true;
            self.behind.full_waits = self.behind.full_waits.saturating_add(1);
            let began = Instant::now();
            let room = self.wait_for_room();
            self.charge(began);
            room?;
        }
        self.hand(
            job,
            Work::Cutoff {
                records,
                second: true,
                at_ns,
            },
            0,
            waited,
        )?;
        self.requested_seconds = self.requested_seconds.saturating_add(1);
        self.requested = self.requested.saturating_add(1);
        Ok(self.requested)
    }

    /// As [`SyncWriter::submit`], for a flush of the entry audit chain's rows: the cutoff has a
    /// number in the same count, and stands for no second. It neither meets the lag limit nor counts
    /// toward it (see the module doc for what bounds the flushes that wait); a full queue is met as
    /// any hand-over meets it.
    pub fn submit_flush(&mut self, job: SyncJob, records: u64) -> Result<u64, String> {
        self.hand(
            job,
            Work::Cutoff {
                records,
                second: false,
                at_ns: None,
            },
            0,
            false,
        )?;
        self.requested = self.requested.saturating_add(1);
        Ok(self.requested)
    }

    /// Whether the writer was given up and its thread has not returned from the call it is on: a
    /// thread the operating system has not given back (see `entry_chain_writer`). It ends when the
    /// call returns: the thread then waits on its queue and is in no call, and makes no other.
    pub fn hung(&self) -> bool {
        self.shared.abandoned.load(Ordering::SeqCst)
            && self.shared.running_since.load(Ordering::SeqCst) != 0
    }

    /// How long a wait lasts and how long a call may run before the writer is given up.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// The clock an item that makes several calls on the disk times them by.
    pub fn call_clock(&self) -> CallClock {
        CallClock(Arc::clone(&self.shared))
    }

    /// How long the call the thread is on has run, if it is running an item.
    pub fn call_running_for(&self) -> Option<Duration> {
        self.shared.running_for()
    }

    /// Sets how the run is driven (see [`Pacing`]). Paced until set.
    pub fn set_pacing(&mut self, pacing: Pacing) {
        self.pacing = pacing;
    }

    /// How the run is driven.
    pub fn pacing(&self) -> Pacing {
        self.pacing
    }

    /// The writer is given up because the queue is full or the disk is too far behind, and a paced
    /// run has waited for as long as it may.
    fn stopped(&self, what: &str) -> String {
        self.shared
            .abandon(format!("the disk did not answer: {what}"))
    }

    /// What a paced run may still wait in this second of the clock.
    fn allowance(&self) -> Duration {
        let (second, waited) = self.waited;
        if self.shared.epoch.elapsed().as_secs() == second {
            STEP_WAIT.saturating_sub(waited)
        } else {
            STEP_WAIT
        }
    }

    /// Counts the wait made since `began` against the second it began in.
    fn charge(&mut self, began: Instant) {
        let second = began.saturating_duration_since(self.shared.epoch).as_secs();
        if self.waited.0 != second {
            self.waited = (second, Duration::ZERO);
        }
        self.waited.1 = self.waited.1.saturating_add(began.elapsed());
    }

    /// The instant a paced run stops waiting at, whatever it waits for; none for an unpaced run.
    fn share_ends(&self) -> Option<Instant> {
        let now = Instant::now();
        (self.pacing == Pacing::Paced).then(|| now.checked_add(self.allowance()).unwrap_or(now))
    }

    /// The instant the wait for room now made must end by, as the run is driven.
    fn room_deadline(&self) -> Instant {
        let by = self.deadline();
        self.share_ends().map_or(by, |share| share.min(by))
    }

    /// The wording of the failure a wait that reached its limit returns.
    fn gave_up(&self, what: &str) -> String {
        self.shared.abandon(format!(
            "the disk did not answer within {:?} ({what})",
            self.limit
        ))
    }

    /// The close waited as long as it may and gives the writer up. A call that has run for the whole
    /// limit is a disk that did not answer; otherwise the disk answered every call and there were
    /// more of them than the close has time for.
    fn close_ran_out(&self) {
        let hung = self
            .shared
            .running_for()
            .is_some_and(|ran| ran >= self.limit);
        let what = if hung { "answer" } else { "finish" };
        self.shared.abandon(format!(
            "the disk did not {what} within {:?} (closing the log)",
            self.limit
        ));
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

    /// Whether a wait that ends at `deadline` has run out: the deadline is past, or the call the
    /// writer is on has run for the limit.
    fn expired(&self, deadline: Instant) -> bool {
        Instant::now() >= deadline
            || self
                .shared
                .running_for()
                .is_some_and(|running| running >= self.limit)
    }

    /// Waits until the seconds behind the one being synced leave room, or the writer can finish
    /// no more of them. `Err` when the wait ran out: the writer is given up.
    fn wait_for_room(&self) -> Result<(), String> {
        let deadline = self.room_deadline();
        let mut slot = self
            .shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.shared.abandoned.load(Ordering::Acquire) {
                return Err(slot.clone().unwrap_or_default());
            }
            if self.lag() <= self.most_behind
                || slot.is_some()
                || self.shared.record_lost.load(Ordering::Acquire)
                || self.handle.as_ref().is_some_and(|h| h.is_finished())
            {
                return Ok(());
            }
            if self.expired(deadline) {
                drop(slot);
                return Err(match self.pacing {
                    Pacing::Paced => self.stopped("ten seconds are waiting behind its sync"),
                    Pacing::Unpaced => self.gave_up("waiting for room behind the syncs"),
                });
            }
            slot = self
                .shared
                .done
                .wait_timeout(slot, look_again(deadline))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Sends one item. A full queue is waited on, counted unless `waited` says this hand-over is
    /// counted already: by a paced run for what it may still wait in this second, by an unpaced run
    /// for no longer than the limit. The writer is given up when there is still no room.
    fn hand(&mut self, job: SyncJob, work: Work, bytes: u64, waited: bool) -> Result<(), String> {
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
            bytes,
        };
        match self.try_send(send, item) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Disconnected(_)) => return Err("the sync writer stopped".into()),
            Err(TrySendError::Full(back)) => item = back,
        }
        if !waited {
            self.behind.full_waits = self.behind.full_waits.saturating_add(1);
        }
        let began = Instant::now();
        let handed = self.hand_when_there_is_room(item);
        self.charge(began);
        handed
    }

    /// Sends one item if the queue has room for it and for its bytes. This side alone adds to the
    /// bytes, so room found is room still there.
    fn try_send(&self, send: &SyncSender<Item>, item: Item) -> Result<(), TrySendError<Item>> {
        let (bytes, held) = (item.bytes, self.shared.queued_bytes.load(Ordering::Acquire));
        if bytes > 0 && held > 0 && held.saturating_add(bytes) > self.most_bytes {
            return Err(TrySendError::Full(item));
        }
        self.shared.queued_bytes.fetch_add(bytes, Ordering::AcqRel);
        let sent = send.try_send(item);
        if sent.is_err() {
            self.shared.queued_bytes.fetch_sub(bytes, Ordering::AcqRel);
        }
        sent
    }

    /// The rest of [`SyncWriter::hand`], once the queue was found full.
    fn hand_when_there_is_room(&self, mut item: Item) -> Result<(), String> {
        let by = self.room_deadline();
        loop {
            if self.shared.abandoned.load(Ordering::Acquire) {
                return Err(self.shared.failure().unwrap_or_default());
            }
            if self.expired(by) {
                return Err(match self.pacing {
                    Pacing::Paced => self.stopped("its queue is full"),
                    Pacing::Unpaced => self.gave_up("waiting for room in the queue"),
                });
            }
            std::thread::sleep(ROOM_POLL);
            let Some(send) = self.send.as_ref() else {
                return Err("the sync writer is finished".into());
            };
            match self.try_send(send, item) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err("the sync writer stopped".into()),
                Err(TrySendError::Full(back)) => item = back,
            }
        }
    }

    /// Hands over the sync of the entry audit chain's file(s) for the records an input wrote, and
    /// returns its number among the audit syncs (counting from 1). It runs after every item handed
    /// over before it, so the input's own record is written first. It is not a cutoff: it does not
    /// count toward the lag or the durable cutoffs.
    pub fn submit_audit(&mut self, job: SyncJob) -> Result<u64, String> {
        self.hand(job, Work::Audit, 0, false)?;
        self.audit_requested = self.audit_requested.saturating_add(1);
        Ok(self.audit_requested)
    }

    /// Hands over the write of one record of the log, whose digest is `tail`, which holds `bytes`
    /// bytes until it is written.
    pub fn submit_record(
        &mut self,
        job: SyncJob,
        tail: [u8; 32],
        bytes: u64,
    ) -> Result<(), String> {
        self.hand(job, Work::Record { tail }, bytes, false)
    }

    /// Hands over a write of the evidence, which holds `bytes` bytes until it is written.
    pub fn submit_line(&mut self, job: SyncJob, bytes: u64) -> Result<(), String> {
        self.hand(job, Work::Line, bytes, false)
    }

    /// The bytes of the items handed over whose write has not ended.
    pub fn queued_bytes(&self) -> u64 {
        self.shared.queued_bytes.load(Ordering::Acquire)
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

    /// Earlier seconds not yet on disk, as of now: the cutoffs that close one, and not the flushes
    /// between them. Call it before [`SyncWriter::submit`] for the lag the next one is written under.
    pub fn lag(&self) -> u64 {
        self.requested_seconds
            .saturating_sub(self.shared.durable_seconds.load(Ordering::Acquire))
    }

    /// Tests: the lag past which "log behind" is raised, in place of [`BEHIND_AFTER`].
    #[cfg(test)]
    pub(crate) fn set_behind_after(&mut self, lag: u64) {
        self.behind_after = lag;
    }

    /// Tests: the seconds that may wait behind the one being synced, in place of
    /// [`CHANNEL_CUTOFFS`].
    #[cfg(test)]
    pub(crate) fn set_most_behind(&mut self, seconds: u64) {
        self.most_behind = seconds;
    }

    /// Tests: the bytes the queue holds, in place of [`QUEUE_BYTES`].
    #[cfg(test)]
    pub(crate) fn set_most_bytes(&mut self, bytes: u64) {
        self.most_bytes = bytes;
    }

    /// Notes the lag seen as the cutoff of a second is written and returns whether "log behind" is
    /// raised now: raised past [`BEHIND_AFTER`], cleared at [`CAUGHT_UP`] or less.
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

    /// The session's time of the last second known to be on disk, when it was named.
    pub fn durable_second(&self) -> Option<i64> {
        Some(self.shared.durable_at_ns.load(Ordering::Acquire)).filter(|at| *at != i64::MIN)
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
        self.wait_on(&self.shared.durable_cutoffs, cutoff, true, None)
            .map(|_| ())
    }

    /// Waits until every cutoff handed over is on disk, each as [`SyncWriter::wait_for`]: a disk that
    /// answers is waited for, however many they are.
    pub fn wait_for_each(&self) -> Result<(), String> {
        for cutoff in self.durable().0.saturating_add(1)..=self.requested {
            self.wait_for(cutoff)?;
        }
        Ok(())
    }

    /// The wait of a step for cutoff `cutoff`, as the run is driven: an unpaced run waits as
    /// [`SyncWriter::wait_for`] does; a paced one for what it may still wait in this second, and
    /// `Ok(false)` says the cutoff is not on disk and goes on being behind.
    pub fn step_wait_for(&mut self, cutoff: u64) -> Result<bool, String> {
        let (share, began) = (self.share_ends(), Instant::now());
        let done = self.wait_on(&self.shared.durable_cutoffs, cutoff, true, share);
        self.charge(began);
        done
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
        self.wait_on(&self.shared.audit_done, audit, false, None)
            .map(|_| ())
    }

    /// The wait of a step for audit sync number `audit`, as [`SyncWriter::step_wait_for`].
    pub fn step_wait_for_audit(&mut self, audit: u64) -> Result<bool, String> {
        let (share, began) = (self.share_ends(), Instant::now());
        let done = self.wait_on(&self.shared.audit_done, audit, false, share);
        self.charge(began);
        done
    }

    /// Waits until `counter` is at `cutoff`. The writer is given up at the input's own deadline, or
    /// once a call has run for the limit; with `share` the wait ends then at the latest, and
    /// `Ok(false)` says that the count was not reached and nothing was given up. `of_log` is
    /// whether a record that was not written ends the wait, as it does for a cutoff.
    fn wait_on(
        &self,
        counter: &AtomicU64,
        cutoff: u64,
        of_log: bool,
        share: Option<Instant>,
    ) -> Result<bool, String> {
        let deadline = self.deadline();
        let mut slot = self
            .shared
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            // What a writer that was given up finished before then counts; nothing after.
            if counter.load(Ordering::Acquire) >= cutoff {
                return Ok(true);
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
            if share.is_some_and(|share| Instant::now() >= share) {
                return Ok(false);
            }
            // A bounded wait: the worker's last wake and a thread that ended are both seen.
            slot = self
                .shared
                .done
                .wait_timeout(slot, look_again(share.unwrap_or(deadline)))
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
    /// for the limit (one call of it, for an item that makes several), the writer is given up and
    /// the thread is left (its handle is dropped, so it
    /// runs on detached; it ends when its call returns, finds the writer given up and runs
    /// nothing more, or with the process). The failure then says whether the disk did not answer or
    /// did not finish.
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
                    self.close_ran_out();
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
            seconds_waiting: self.lag(),
            durable_at_ns: self.durable_second(),
            behind,
        }
    }

    /// Tests: what the step waited for this writer in the last second of the clock it waited in.
    #[cfg(test)]
    pub(crate) fn step_waited(&self) -> Duration {
        self.waited.1
    }

    /// Tests: a shorter limit than [`WRITER_WAIT`], so a hang is met in a fraction of a second.
    #[cfg(test)]
    pub(crate) fn set_limit(&mut self, limit: Duration) {
        self.limit = limit;
    }
}

/// How long a wait that ends at `by` sleeps before it looks again.
fn look_again(by: Instant) -> Duration {
    by.saturating_duration_since(Instant::now()).min(POLL)
}

impl Drop for SyncWriter {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
#[path = "durable_sync_tests.rs"]
mod tests;
