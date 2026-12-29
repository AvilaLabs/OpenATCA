//! The stage clock of the scale tool (performance track). Shell (B1, B3, B7).
//!
//! In the product this is the session's own timing of the stages of one step: the frame path brackets
//! each stage with it (37 call sites), it is off unless a measuring program turns it on, and no
//! decision reads what it records.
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
    /// The refusal checks and plan before the step changes anything.
    Plan,
    /// Applying the cutoff's events to the flight, route and surveillance state.
    ApplyEvents,
    /// Closing the cutoff, the notices, the feed states and the frame buffers.
    FrameSetup,
    /// The surveillance frame finish, less the stages inside it.
    FinishOther,
    /// The per-track flight evidence rows: view lookup and trajectory issue.
    FlightRows,
    /// The controller views built and swapped in.
    ControllerViews,
    /// The copy of the observed tracks and the flight-data views.
    FlightData,
    /// The final monitor and the CRDA ghosts.
    FinalMonitor,
    /// The conflict probe cycle.
    ConflictProbe,
    /// Drawing the controls and the final-monitor markers over the frame, less the stages inside.
    PresentControls,
    /// Building the published frame record (the clones it holds).
    FrameAssembly,
    /// The surveillance state's staging and application of each event of the cutoff.
    SurveillanceEvents,
    /// The block placement of the controls redraw (the third declutter pass).
    DeclutterControls,
    /// The raster of the controls redraw.
    RasterControls,
    /// The session brightness applied to the controls redraw.
    Brightness,
    /// The controls redraw's interaction, tool, status, ownership and final-monitor rows.
    ControlsRows,
    /// The controls redraw's label yield, unplaced marks, CRDA ghosts and notices.
    ControlsTail,
    /// The frame's alert overlay, data age, status band and MSAW markers (between the two
    /// declutter passes).
    ScopeOverlays,
    /// The frame's label yield, first reports and overlay base, after the second declutter.
    ScopeTail,
    /// The digest of the controls redraw.
    DigestControls,
    /// The scope build's input rows: the column copy, measurement times and the row store.
    ScopeRows,
    /// The scope build's preparation of the target set from the rows.
    ScopePrepare,
    /// The scope build's marks: alerts, assigned altitudes and held ownership.
    ScopeMarks,
    /// The scope build's measurement time of each row's track.
    ScopeMeasured,
    /// The scope build's row store: the rows added and the store finished.
    ScopeStore,
    /// The copy of each tracker output row into the frame's snapshot (row w2-13).
    RowCopy,
    /// The floor lookups of the terrain warning, left out of its own stage (row w2-65).
    TerrainLookup,
}

pub const STAGE_COUNT: usize = 35;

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
    "plan",
    "apply events",
    "frame setup",
    "finish, other",
    "flight rows",
    "controller views",
    "flight data",
    "final monitor + CRDA",
    "conflict probe",
    "present controls, other",
    "frame assembly",
    "surveillance events",
    "declutter, controls redraw",
    "raster, controls redraw",
    "brightness, controls redraw",
    "controls rows",
    "controls tail",
    "scope overlays",
    "scope tail",
    "digest, controls redraw",
    "scope build, rows",
    "scope build, prepare",
    "scope build, marks",
    "scope build, measurement times",
    "scope build, row store",
    "tracker output row copy",
    "MSAW terrain lookups",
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
        PASSES.with(|p| p.set(([PassCounts::default(); PASS_SLOTS], 0)));
        SHADOW.with(|s| s.set(ShadowCounts::default()));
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

/// `work` inside a bracket for `stage`.
pub fn timed<T>(stage: Stage, work: impl FnOnce() -> T) -> T {
    let mark = enter(stage);
    let done = work();
    leave(mark);
    done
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

/// How many declutter passes a step keeps counts for; a later pass is not counted.
pub const PASS_SLOTS: usize = 4;

/// What one declutter pass did with the blocks' taken-place flags: the blocks it handled, the
/// blocks whose clear-place search was skipped on a flag kept from the pass before, and the
/// blocks it found taken afresh (and then skipped). Counts only; nothing reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassCounts {
    pub groups: u32,
    pub skipped_by_kept_flag: u32,
    pub taken_afresh: u32,
    /// Blocks that came into the pass with a flag from the pass before.
    pub flagged_before: u32,
    /// Of those, the blocks whose flag could not be used because a block placed before them
    /// differed from the pass before (the symbols were the same).
    pub flag_lost_to_placed: u32,
    /// Candidate places tested for "every place taken", places tested for a clear one, and
    /// places scored (the shortened block's placement): counts of the questions asked of the
    /// scene, the same on every run.
    pub taken_probes: u32,
    pub clear_probes: u32,
    pub scored_probes: u32,
    /// Nanoseconds of the pass in the whole, in the "every place taken" test and in choosing the
    /// block (clear place, shortening); zero unless the recorder is on.
    pub pass_ns: u64,
    pub taken_ns: u64,
    pub choose_ns: u64,
}

impl PassCounts {
    /// Adds the questions a block asked of the scene: every place taken, a clear one, scored.
    pub fn add_probes(&mut self, [taken, clear, scored]: [u32; 3]) {
        self.taken_probes += taken;
        self.clear_probes += clear;
        self.scored_probes += scored;
    }

    pub const ZERO: PassCounts = PassCounts {
        groups: 0,
        skipped_by_kept_flag: 0,
        taken_afresh: 0,
        flagged_before: 0,
        flag_lost_to_placed: 0,
        taken_probes: 0,
        clear_probes: 0,
        scored_probes: 0,
        pass_ns: 0,
        taken_ns: 0,
        choose_ns: 0,
    };
}

/// The clock for a timed piece of a pass: `Some` when the recorder is on.
pub fn clock() -> Option<Instant> {
    is_enabled().then(Instant::now)
}

/// Nanoseconds since `clock()` returned `start`; zero for a clock that was off.
pub fn since_ns(start: Option<Instant>) -> u64 {
    start.map_or(0, |at| {
        u64::try_from(at.elapsed().as_nanos()).unwrap_or(u64::MAX)
    })
}

/// What the tracker's shadow scans of one step did: confirmed tracks passed over by the reach
/// bound, and ones the full prediction ran for. Counts only; nothing reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShadowCounts {
    pub skipped: u64,
    pub full: u64,
}

thread_local! {
    static SHADOW: Cell<ShadowCounts> = const { Cell::new(ShadowCounts { skipped: 0, full: 0 }) };
    static PASSES: Cell<([PassCounts; PASS_SLOTS], usize)> =
        const { Cell::new(([PassCounts::ZERO; PASS_SLOTS], 0)) };
}

/// Records one declutter pass of this step. Off, this does nothing.
pub fn count_pass(counts: PassCounts) {
    if !is_enabled() {
        return;
    }
    PASSES.with(|cell| {
        let (mut slots, used) = cell.get();
        if let Some(slot) = slots.get_mut(used) {
            *slot = counts;
        }
        cell.set((slots, used.saturating_add(1)));
    });
}

/// Adds shadow-scan checks to this step's. Off, this does nothing.
pub fn count_shadow(skipped: u64, full: u64) {
    if !is_enabled() || (skipped == 0 && full == 0) {
        return;
    }
    SHADOW.with(|cell| {
        let now = cell.get();
        cell.set(ShadowCounts {
            skipped: now.skipped.saturating_add(skipped),
            full: now.full.saturating_add(full),
        });
    });
}

/// The shadow-scan counts since the last `take_shadow`; clears them.
pub fn take_shadow() -> ShadowCounts {
    if !is_enabled() {
        return ShadowCounts::default();
    }
    SHADOW.with(|cell| cell.replace(ShadowCounts::default()))
}

/// The pass counts since the last `take_passes`, in the order the passes ran; clears them.
pub fn take_passes() -> [PassCounts; PASS_SLOTS] {
    if !is_enabled() {
        return [PassCounts::default(); PASS_SLOTS];
    }
    PASSES.with(|cell| {
        let (slots, _) = cell.replace(([PassCounts::default(); PASS_SLOTS], 0));
        slots
    })
}
