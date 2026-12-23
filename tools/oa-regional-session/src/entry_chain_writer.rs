//! The fresh writer thread for the entry audit chain (OA-REG-116). Shell.
//!
//! The rows of the outbox go to the input log's writer thread while that thread works. When the log
//! has stopped, or its writer was given up because a call on the disk did not return, the rows go
//! to a thread of this kind instead, which does nothing but append them to the chain. A call on it
//! that does not return is given up in the same way: the thread is left (it is not joined), a new
//! one may be started, and at most [`MAX_HUNG_THREADS`] threads that have not returned are alive
//! at once, the log writer's among them. Past that no thread is started and an entry is refused at
//! once, with the reason, rather than leaving a thread more behind every time the disk is asked.
//!
//! A thread that was given up and returns later does nothing more: it runs no job it had queued.
//! The row it was on is its own to finish: it holds the path for the whole of the call
//! (`entry_audit::append_rows`), so no other writer has touched that row, and it publishes the
//! result before the path is freed. The rows behind it wait, without a result, for the path.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Threads that were given up and have not returned that may exist at once, the input log
/// writer's included. Each stands for a call the operating system has not given back, and a disk
/// that is asked again and again would otherwise leave one more for every try. Two lets a log writer
/// that hung and one chain thread that hung both be waited out, and no more.
pub(crate) const MAX_HUNG_THREADS: usize = 2;

/// Jobs a chain thread holds. A job is the unwritten rows of the outbox, and the pump hands over
/// another only when the thread is idle, so one queued job is enough.
const QUEUE_JOBS: usize = 2;

/// One item of work: appends rows to the chain.
pub(crate) type ChainJob = Box<dyn FnOnce() + Send + 'static>;

/// What a thread and the session that owns it both see.
pub(crate) struct ChainShared {
    /// Cleared when the thread's loop ends, whether it was given up or its sender was dropped.
    alive: AtomicBool,
    /// Set when the owner gives the thread up.
    abandoned: AtomicBool,
    /// Nanoseconds after `epoch`, plus one, when the call on the disk now running began (the job's
    /// own start until it makes one); zero when idle.
    running_since: AtomicU64,
    /// Jobs handed over and not yet finished.
    jobs: AtomicU64,
    epoch: Instant,
}

impl ChainShared {
    /// Whether the thread was given up: a job it runs checks this between rows.
    pub(crate) fn cancelled(&self) -> bool {
        self.abandoned.load(Ordering::Acquire)
    }

    /// The job begins a call on the disk: what is timed from here is that call.
    pub(crate) fn begin_call(&self) {
        let since = u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.running_since
            .store(since.saturating_add(1), Ordering::Release);
    }

    /// Whether the thread has not returned.
    pub(crate) fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
}

/// A fresh writer thread. A7.2: cold struct; at most one live per session.
pub(crate) struct ChainThread {
    send: Option<SyncSender<ChainJob>>,
    shared: Arc<ChainShared>,
}

impl ChainThread {
    /// Starts the thread. `Err` when the system gives no thread.
    pub(crate) fn start() -> io::Result<Self> {
        Self::start_with(QUEUE_JOBS)
    }

    /// Starts a thread that holds `queue` jobs at once.
    pub(crate) fn start_with(queue: usize) -> io::Result<Self> {
        let shared = Arc::new(ChainShared {
            alive: AtomicBool::new(true),
            abandoned: AtomicBool::new(false),
            running_since: AtomicU64::new(0),
            jobs: AtomicU64::new(0),
            epoch: Instant::now(),
        });
        let (send, receive) = sync_channel::<ChainJob>(queue);
        let theirs = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("entry-chain".into())
            .spawn(move || {
                for job in receive {
                    if theirs.cancelled() {
                        break;
                    }
                    theirs.begin_call();
                    job();
                    theirs.running_since.store(0, Ordering::Release);
                    theirs.jobs.fetch_sub(1, Ordering::AcqRel);
                }
                theirs.alive.store(false, Ordering::Release);
            })?;
        Ok(Self {
            send: Some(send),
            shared,
        })
    }

    /// What a job on this thread checks to know the thread was given up.
    pub(crate) fn shared(&self) -> Arc<ChainShared> {
        Arc::clone(&self.shared)
    }

    /// Hands a job over without waiting. `Err` when the thread cannot take it.
    pub(crate) fn submit(&self, job: ChainJob) -> Result<(), ()> {
        let Some(send) = self.send.as_ref() else {
            return Err(());
        };
        self.shared.jobs.fetch_add(1, Ordering::AcqRel);
        match send.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.shared.jobs.fetch_sub(1, Ordering::AcqRel);
                Err(())
            }
        }
    }

    /// Whether the thread has no job running or waiting.
    pub(crate) fn idle(&self) -> bool {
        self.shared.jobs.load(Ordering::Acquire) == 0
    }

    /// Jobs handed over and not yet finished, the one running among them.
    pub(crate) fn pending(&self) -> u64 {
        self.shared.jobs.load(Ordering::Acquire)
    }

    /// How long the call on the disk now running has run; `None` when no job runs.
    pub(crate) fn running_for(&self) -> Option<Duration> {
        let since = self.shared.running_since.load(Ordering::Acquire);
        if since == 0 {
            return None;
        }
        let now = u64::try_from(self.shared.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        Some(Duration::from_nanos(now.saturating_sub(since - 1)))
    }

    /// Whether the call on the disk now running has run for `limit` or more.
    pub(crate) fn stuck(&self, limit: Duration) -> bool {
        self.running_for().is_some_and(|ran| ran >= limit)
    }

    /// Gives the thread up: it runs nothing more, and is not joined. Its handle to the shared
    /// state stays with the caller, who counts it while it has not returned.
    pub(crate) fn abandon(mut self) -> Arc<ChainShared> {
        self.shared.abandoned.store(true, Ordering::Release);
        self.send = None;
        Arc::clone(&self.shared)
    }
}

impl Drop for ChainThread {
    fn drop(&mut self) {
        // Closing the session: the thread ends after the job it is on.
        self.shared.abandoned.store(true, Ordering::Release);
    }
}
