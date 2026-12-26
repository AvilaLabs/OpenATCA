//! What the standby on another machine has of the log (OA-REG-157). Shell.
//!
//! An engine that serves with such a standby shows nothing as accepted that the standby would not have after
//! a takeover. It needs three things of the other: how far it has received the log, how far it has it on its
//! disk, and whether the engine serves alone. Whoever hears the other sets them here; the session and the
//! holder of its frames read them. A place in the log is the bytes of all its files up to there, as the
//! keeper of the copy counts them.

use crate::input_log_file::FileLog;
use crate::loop_wake::LoopWake;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

type Taker = Box<dyn Fn(Arc<OtherCopy>) + Send + Sync>;

/// Who takes the copy of each log a session of this process makes.
static TAKER: OnceLock<Taker> = OnceLock::new();

/// Has `take` given the copy of each log of a file that a session of this process makes from now on, for a
/// program whose engine has a standby on another machine. Such a log waits for its copy. Said once.
pub fn at_each_log(take: impl Fn(Arc<OtherCopy>) + Send + Sync + 'static) {
    let _ = TAKER.set(Box::new(take));
}

/// Gives the copy of `log` to whoever takes them.
pub(crate) fn given(mut log: FileLog) -> FileLog {
    if let Some(take) = TAKER.get() {
        take(log.other_copy());
    }
    log
}

/// The other machine's copy of one log. A7.2: cold struct; one per log.
pub struct OtherCopy {
    has: AtomicU64,
    disk: AtomicU64,
    /// Where the other has to be before a frame goes out.
    needed: AtomicU64,
    /// Where the log ends.
    end: AtomicU64,
    /// The console's last line in the log.
    line: Mutex<String>,
    /// Where the other has to be on its disk before ALONE ends.
    whole: AtomicU64,
    alone: AtomicBool,
    made: Instant,
    /// The milliseconds from `made` to the last word of the other.
    heard: AtomicU64,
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
            end: AtomicU64::new(0),
            line: Mutex::new(String::new()),
            whole: AtomicU64::new(0),
            alone: AtomicBool::new(false),
            made: Instant::now(),
            heard: AtomicU64::new(0),
            frames: LoopWake::new(),
            entries,
        }
    }

    /// Keeps `text` as the console's last line; whether it differs from the one before.
    pub(crate) fn line_changes(&self, text: &str) -> bool {
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        let changes = *line != text;
        if changes {
            text.clone_into(&mut line);
        }
        changes
    }

    /// The other has received the log up to `end`. A lower number than before changes nothing, but the other
    /// has said something.
    pub fn received(&self, end: u64) {
        self.heard.store(self.age_ms(), Ordering::SeqCst);
        self.has.fetch_max(end, Ordering::SeqCst);
        self.ring();
    }

    /// The other has the log up to `end` on its disk.
    pub fn on_disk(&self, end: u64) {
        self.disk.fetch_max(end, Ordering::SeqCst);
        self.received(end);
    }

    /// How long the other has said nothing; from the start when it never has.
    pub fn quiet(&self) -> Duration {
        let ms = self
            .age_ms()
            .saturating_sub(self.heard.load(Ordering::SeqCst));
        Duration::from_millis(ms)
    }

    fn age_ms(&self) -> u64 {
        u64::try_from(self.made.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Says that the engine serves alone, or no longer. Alone, nothing waits for the other. The caller has
    /// it written where the other cannot take over without it before it says so here. When it serves alone
    /// no longer, the waits apply at once, and [`OtherCopy::caught_up`] says when the other has all that was
    /// in the log at that moment.
    pub fn set_alone(&self, alone: bool) {
        if self.alone.swap(alone, Ordering::SeqCst) && !alone {
            // After the store above: whatever took effect alone is in these.
            let end = self.end.load(Ordering::SeqCst);
            let end = end.max(self.needed.load(Ordering::SeqCst));
            self.whole.store(end, Ordering::SeqCst);
        }
        self.ring();
    }

    /// Whether the other has on its disk all that the log held when the engine last stopped serving alone.
    pub fn caught_up(&self) -> bool {
        self.disk.load(Ordering::SeqCst) >= self.whole.load(Ordering::SeqCst)
    }

    /// The log ends at `end`.
    pub(crate) fn ends_at(&self, end: u64) {
        self.end.fetch_max(end, Ordering::SeqCst);
    }

    /// Whether an entry whose record ends at `end` may take effect.
    pub(crate) fn may_apply(&self, end: u64) -> bool {
        self.alone.load(Ordering::SeqCst) || self.disk.load(Ordering::SeqCst) >= end
    }

    /// From now on a frame shows what the log says up to `end`.
    pub(crate) fn need(&self, end: u64) {
        self.needed.fetch_max(end, Ordering::SeqCst);
    }

    /// Whether the frame made last may go to the displays.
    pub fn frames_may_go(&self) -> bool {
        self.may_show(self.needed())
    }

    /// Where the other has to be for a frame made now.
    pub(crate) fn needed(&self) -> u64 {
        self.needed.load(Ordering::SeqCst)
    }

    /// Whether a frame that needs the other to be at `needs` may go to the displays.
    pub(crate) fn may_show(&self, needs: u64) -> bool {
        self.alone.load(Ordering::SeqCst) || self.has.load(Ordering::SeqCst) >= needs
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
