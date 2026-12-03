//! The stage clock of the scale tool (performance track). Shell (B1, B3, B7).
//!
//! A recorder, off unless the tool turns it on, that adds the time spent in each stage of one
//! `regional_step` to a fixed array. A bracket is `enter(stage)` before the stage and
//! `leave(mark)` after it. The recorder holds one current stage, so brackets nest without counting
//! a nanosecond twice: `enter` charges the time since the last boundary to the stage that was
//! current and makes the new stage current, and `leave` charges the time to the inner stage and
//! makes the enclosing stage current again. Time outside every bracket is charged to no stage.
//!
//! Off, a bracket reads one thread-local flag: no clock is read and nothing is written. On, a
//! bracket reads the monotonic clock once and updates a fixed array: no allocation. The times are
//! measurements only. The runtime never reads them; they are taken after a frame is computed and
//! never enter a frame, a hash, a log or a decision (RULESET B6). The recorder is per thread, so
//! a run on another thread is not affected.

use std::cell::Cell;
use std::time::Instant;

/// The stages of one step, in the order the step runs them. A stage inside another is charged
/// separately and left out of the outer one (the tracker advance is inside row preparation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    TrackerAdvance,
    PrepareRows,
    ConflictAlert,
    Msaw,
    ScopeBuild,
    Declutter,
    Raster,
    Digest,
}

pub const STAGE_COUNT: usize = 8;

/// The row name of each stage in the stage table, indexed by [`stage_index`].
pub const STAGE_NAMES: [&str; STAGE_COUNT] = [
    "tracker advance",
    "prepare rows",
    "conflict alert",
    "MSAW",
    "scope build",
    "declutter",
    "raster",
    "digest",
];

pub fn stage_index(stage: Stage) -> usize {
    stage as usize
}

/// What the recorder holds: the current stage, when it became current (nanoseconds from the
/// clock's start) and the nanoseconds charged to each stage so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recorder {
    pub current: Option<Stage>,
    pub since_ns: u64,
    pub totals_ns: [u64; STAGE_COUNT],
}

pub const EMPTY: Recorder = Recorder {
    current: None,
    since_ns: 0,
    totals_ns: [0; STAGE_COUNT],
};

/// What `enter` hands back for `leave`: whether the bracket is live and the stage to return to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub live: bool,
    pub prev: Option<Stage>,
}

/// Charges the time since the last boundary to the current stage, if there is one.
fn charge(r: &mut Recorder, now_ns: u64) {
    if let Some(stage) = r.current {
        let elapsed = now_ns.saturating_sub(r.since_ns);
        if let Some(total) = r.totals_ns.get_mut(stage_index(stage)) {
            *total = total.saturating_add(elapsed);
        }
    }
    r.since_ns = now_ns;
}

/// Starts `stage` at `now_ns`; the stage that was current is charged up to here and returned.
pub fn enter_at(r: &mut Recorder, stage: Stage, now_ns: u64) -> Option<Stage> {
    charge(r, now_ns);
    r.current.replace(stage)
}

/// Ends the current stage at `now_ns`, charging it, and makes `prev` current again.
pub fn leave_at(r: &mut Recorder, prev: Option<Stage>, now_ns: u64) {
    charge(r, now_ns);
    r.current = prev;
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static EPOCH: Cell<Option<Instant>> = const { Cell::new(None) };
    static RECORDER: Cell<Recorder> = const { Cell::new(EMPTY) };
}

fn now_ns() -> u64 {
    EPOCH.with(|epoch| {
        let start = epoch.get().unwrap_or_else(|| {
            let now = Instant::now();
            epoch.set(Some(now));
            now
        });
        u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
    })
}

/// Turns the recorder of this thread on or off and clears what it holds.
pub fn set_enabled(on: bool) {
    ON.with(|flag| flag.set(on));
    RECORDER.with(|r| r.set(EMPTY));
}

pub fn is_enabled() -> bool {
    ON.with(Cell::get)
}

/// Clears the nanoseconds and the current stage, before a step. A step that stopped at an error
/// inside a bracket leaves the stage open; this closes it. Nothing when off.
pub fn begin_step() {
    if is_enabled() {
        RECORDER.with(|r| r.set(EMPTY));
    }
}

/// Opens a bracket for `stage`. Off, this is one flag read and the mark is dead.
pub fn enter(stage: Stage) -> Mark {
    if !is_enabled() {
        return Mark {
            live: false,
            prev: None,
        };
    }
    let now = now_ns();
    RECORDER.with(|cell| {
        let mut r = cell.get();
        let prev = enter_at(&mut r, stage, now);
        cell.set(r);
        Mark { live: true, prev }
    })
}

/// Closes the bracket `mark` came from. A dead mark does nothing and reads no clock.
pub fn leave(mark: Mark) {
    if !mark.live {
        return;
    }
    let now = now_ns();
    RECORDER.with(|cell| {
        let mut r = cell.get();
        leave_at(&mut r, mark.prev, now);
        cell.set(r);
    });
}

/// The nanoseconds charged to each stage since the last `begin_step`; all zero when off.
pub fn take() -> [u64; STAGE_COUNT] {
    if !is_enabled() {
        return [0; STAGE_COUNT];
    }
    RECORDER.with(|cell| {
        let r = cell.get();
        cell.set(Recorder {
            totals_ns: [0; STAGE_COUNT],
            ..r
        });
        r.totals_ns
    })
}
