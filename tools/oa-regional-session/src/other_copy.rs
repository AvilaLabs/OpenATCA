//! What the standby on another machine has of the log (OA-REG-157). Shell.
//!
//! An engine that serves with such a standby shows nothing as accepted that the standby would not have after
//! a takeover. It needs three things of the other: the records it has received, the records it has on its
//! disk, and whether the engine serves alone. Whoever hears the other sets them here; the session and the
//! holder of its frames read them. Records are counted from the first of the log, so `n` says that the first
//! `n` are there.

use crate::loop_wake::LoopWake;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The other machine's copy of one log. A7.2: cold struct; one per log.
pub struct OtherCopy {
    has: AtomicU64,
    disk: AtomicU64,
    /// The records the other has to have before a frame goes out.
    needed: AtomicU64,
    alone: AtomicBool,
    /// Rung for the holder of the frames, and for the loop that serves the session.
    frames: LoopWake,
    entries: Arc<LoopWake>,
}

impl OtherCopy {
    /// Nothing is there yet. `entries` is the wake of the session's loop.
    pub(crate) fn new(entries: Arc<LoopWake>) -> Self {
        Self {
            has: AtomicU64::new(0),
            disk: AtomicU64::new(0),
            needed: AtomicU64::new(0),
            alone: AtomicBool::new(false),
            frames: LoopWake::new(),
            entries,
        }
    }

    /// The other has received the first `records` records. A lower number than before changes nothing.
    pub fn received(&self, records: u64) {
        self.has.fetch_max(records, Ordering::SeqCst);
        self.ring();
    }

    /// The other has the first `records` records on its disk.
    pub fn on_disk(&self, records: u64) {
        self.disk.fetch_max(records, Ordering::SeqCst);
        self.received(records);
    }

    /// Says that the engine serves alone, or no longer. Alone, nothing waits for the other. The caller has
    /// it written where the other cannot take over without it before it says so here.
    pub fn set_alone(&self, alone: bool) {
        self.alone.store(alone, Ordering::SeqCst);
        self.ring();
    }

    /// Whether an entry whose record is among the first `records` may take effect.
    pub(crate) fn may_apply(&self, records: u64) -> bool {
        self.alone.load(Ordering::SeqCst) || self.disk.load(Ordering::SeqCst) >= records
    }

    /// From now on a frame shows what the first `records` records say.
    pub(crate) fn need(&self, records: u64) {
        self.needed.fetch_max(records, Ordering::SeqCst);
    }

    /// Whether the frame made last may go to the displays.
    pub fn frames_may_go(&self) -> bool {
        self.alone.load(Ordering::SeqCst)
            || self.has.load(Ordering::SeqCst) >= self.needed.load(Ordering::SeqCst)
    }

    /// Waits for word of the other, for at most `cap`; for the one holder of the frames.
    pub fn wait(&self, cap: Duration) {
        self.frames.wait(cap);
    }

    fn ring(&self) {
        self.frames.ring();
        self.entries.ring();
    }
}
