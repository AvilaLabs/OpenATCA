//! Where an audited command's wait goes (row w2-66, measurement only). Shell.
//!
//! An audited input waits for two things before the console acknowledges it: its cutoff's sync on
//! the writer thread (which is queued behind earlier cutoffs' syncs, then runs the fdatasync), and
//! its record on the entry audit chain (written and synced by the step). The figures are summed
//! here as the waits happen and read, and cleared, by a measurement that wants one command's split.
//! Nothing reads them in a session that is not measured, and nothing here changes what is waited
//! for.

use std::sync::atomic::{AtomicU64, Ordering};

static LOG_QUEUE_NS: AtomicU64 = AtomicU64::new(0);
static LOG_SYNC_NS: AtomicU64 = AtomicU64::new(0);
static LOG_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static AUDIT_NS: AtomicU64 = AtomicU64::new(0);
static AUDIT_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static AUDIT_QUEUE_NS: AtomicU64 = AtomicU64::new(0);
static AUDIT_SYNC_NS: AtomicU64 = AtomicU64::new(0);

/// The time an audited step spent in each wait, nanoseconds.
// A7.2: cold struct, size guard waived; one per measured command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Split {
    /// The cutoff's sync job lay in the writer's queue (alignment with the per-cutoff batch, and
    /// the syncs ahead of it).
    pub log_queue_ns: u64,
    /// The writer's sync of the cutoff, the fdatasync itself.
    pub log_sync_ns: u64,
    /// The step's own time waiting for that cutoff to be durable.
    pub log_wait_ns: u64,
    /// The step's time in the entry audit chain's append: the write, with the sync left to the
    /// writer.
    pub audit_ns: u64,
    /// The step's time waiting for the audit chain's sync to run, and that sync's time in the
    /// writer's queue and in the fdatasync itself.
    pub audit_wait_ns: u64,
    pub audit_queue_ns: u64,
    pub audit_sync_ns: u64,
}

/// One audited cutoff's wait on the writer: how long the step waited, and the queue and sync time
/// of the job it waited for.
pub(crate) fn note_log_wait(wait_ns: u64, queue_ns: u64, sync_ns: u64) {
    LOG_WAIT_NS.fetch_add(wait_ns, Ordering::Relaxed);
    LOG_QUEUE_NS.fetch_add(queue_ns, Ordering::Relaxed);
    LOG_SYNC_NS.fetch_add(sync_ns, Ordering::Relaxed);
}

/// One wait on the audit chain's sync: how long the step waited, and the queue and sync time of
/// the job it waited for.
pub(crate) fn note_audit_wait(wait_ns: u64, queue_ns: u64, sync_ns: u64) {
    AUDIT_WAIT_NS.fetch_add(wait_ns, Ordering::Relaxed);
    AUDIT_QUEUE_NS.fetch_add(queue_ns, Ordering::Relaxed);
    AUDIT_SYNC_NS.fetch_add(sync_ns, Ordering::Relaxed);
}

/// One append to the entry audit chain.
pub(crate) fn note_audit(ns: u64) {
    AUDIT_NS.fetch_add(ns, Ordering::Relaxed);
}

/// The figures since the last call, which are then cleared.
pub fn take() -> Split {
    Split {
        log_queue_ns: LOG_QUEUE_NS.swap(0, Ordering::Relaxed),
        log_sync_ns: LOG_SYNC_NS.swap(0, Ordering::Relaxed),
        log_wait_ns: LOG_WAIT_NS.swap(0, Ordering::Relaxed),
        audit_ns: AUDIT_NS.swap(0, Ordering::Relaxed),
        audit_wait_ns: AUDIT_WAIT_NS.swap(0, Ordering::Relaxed),
        audit_queue_ns: AUDIT_QUEUE_NS.swap(0, Ordering::Relaxed),
        audit_sync_ns: AUDIT_SYNC_NS.swap(0, Ordering::Relaxed),
    }
}

/// Nanoseconds from `since` to now, saturating.
pub(crate) fn since_ns(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Nanoseconds from `from` to `to`, saturating.
pub(crate) fn ns_between(from: std::time::Instant, to: std::time::Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_nanos()).unwrap_or(u64::MAX)
}
