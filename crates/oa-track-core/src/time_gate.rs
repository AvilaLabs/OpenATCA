//! The tracker's clock decision as a pure function, so it can be proved (docs/VERIFICATION.md).
//!
//! [`gate_decide`] is given the tracker clock and one measurement's time, address and sensor, and
//! says what becomes of the measurement: it is applied ([`Verdict::Accept`]), refused as too old
//! ([`Verdict::Late`]), counted and not applied while a step of the clock is unconfirmed
//! ([`Verdict::Held`]), or it moves the clock ([`Verdict::StepForward`], [`Verdict::StepBack`]).
//! It does no I/O and no allocation: its state is a fixed-size record. The tracker owns the clock
//! and acts on the verdict; the gate only keeps the runs of far-ahead and of late measurements
//! and the table of sensors that recently delivered.
//!
//! No single measurement may move the clock by as much as the drop age (the forward limit is
//! below it): a measurement that did would expire every live track, and the real measurements
//! after it would all be late. Farther than the limit, a step needs a run of consecutive
//! far-ahead measurements from enough distinct sensors and addresses that one faulty or forged
//! source cannot make it; when only the measurement's own track and sensor are live there is
//! nothing to protect and it steps at once. The way back from a clock that is wrong-ahead is the
//! same idea mirrored: a run of late refusals that spans time, is long, and is not one sensor's or
//! one aircraft's; it needs `min(2, live sensors)` of the live sensors, but the sensors that made
//! the last confirmed step forward (while the clock is within the drop age of it) do not count
//! towards that number. The tracker keeps the held measurements of a run and applies
//! them when it confirms: confirmation delays data, it does not lose it.

use crate::params::CLOCK_STEP_CONFIRM;
use oa_field_codec::{CodecError, Dec, Enc};

/// Capacity of the buffer of (sensor, address) pairs of a run: the last this many are kept. The
/// default Kani model uses the smallest value that holds the late run; `kani_full_capacity` uses
/// the production capacity.
#[cfg(any(not(kani), kani_full_capacity))]
pub const RUN_BUF: usize = 8;
#[cfg(all(kani, not(kani_full_capacity)))]
pub const RUN_BUF: usize = 6;
/// Capacity of the table of sensors that recently delivered (sensor id to its newest accepted
/// time). Default Kani proofs use a smaller table; `kani_full_capacity` uses this production size.
#[cfg(any(not(kani), kani_full_capacity))]
pub const SENSOR_TABLE: usize = 64;
#[cfg(all(kani, not(kani_full_capacity)))]
pub const SENSOR_TABLE: usize = 4;
/// Late refusals in a row (with no accepted measurement between) that can step the clock back.
pub const BACK_CONFIRM: u32 = 2 * CLOCK_STEP_CONFIRM;
/// Distinct sensors wanted by a step, when that many are live.
const WANT_SENSORS: usize = 2;
/// Distinct addresses wanted by a step, when that many tracks are live.
const WANT_ADDRS: usize = 3;

/// The times the gate compares with, ns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateCfg {
    /// Farthest a measurement may be ahead of the clock and still be applied without a
    /// confirmed step.
    pub limit_ns: i64,
    /// Out-of-order window: a measurement older than the clock by more is late.
    pub ooo_ns: i64,
    /// A sensor is live when it delivered within this long of the clock.
    pub drop_ns: i64,
}

/// What becomes of a measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Apply it: the clock stays or moves forward by at most the limit.
    Accept,
    /// Older than the clock by more than the window: counted and dropped.
    Late,
    /// Far ahead and not confirmed: counted and not applied.
    Held,
    /// Far ahead and confirmed: the clock takes its time.
    StepForward,
    /// The clock was wrong-ahead: it takes `to_ns`, the newest time of the late run, and the
    /// caller drops what was built on the wrong clock. The measurement is then applied.
    StepBack { to_ns: i64 },
}

/// A run of measurements: how many, the time span, and who they came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    n: u32,
    /// The latest time added (forward run: the one the next must not precede by the window).
    last_ns: i64,
    first_ns: i64,
    newest_ns: i64,
    toa: [i64; RUN_BUF],
    sensor: [u16; RUN_BUF],
    addr: [u32; RUN_BUF],
    head: usize,
    /// Which slots of the two buffers hold a pair (all, once the run is `RUN_BUF` long).
    used: [bool; RUN_BUF],
}

const EMPTY_RUNS: Runs = Runs {
    fwd: EMPTY_RUN,
    back: EMPTY_RUN,
    restarted: false,
};

const EMPTY_RUN: Run = Run {
    n: 0,
    last_ns: 0,
    first_ns: 0,
    newest_ns: 0,
    toa: [0; RUN_BUF],
    sensor: [0; RUN_BUF],
    addr: [0; RUN_BUF],
    head: 0,
    used: [false; RUN_BUF],
};

impl Run {
    fn push(&mut self, toa: i64, addr: u32, sensor: u16) {
        if self.n == 0 {
            self.first_ns = toa;
            self.newest_ns = toa;
        }
        self.newest_ns = self.newest_ns.max(toa);
        self.last_ns = toa;
        self.n = self.n.saturating_add(1);
        // Written through a loop over fixed indices, not a computed one: cheaper to prove.
        for i in 0..RUN_BUF {
            if i == self.head {
                if let Some(x) = self.toa.get_mut(i) {
                    *x = toa;
                }
                if let Some(s) = self.sensor.get_mut(i) {
                    *s = sensor;
                }
                if let Some(a) = self.addr.get_mut(i) {
                    *a = addr;
                }
                if let Some(u) = self.used.get_mut(i) {
                    *u = true;
                }
            }
        }
        self.head = (self.head + 1) % RUN_BUF;
    }

    /// The run already holds this exact measurement (time, address and sensor): a repeat of it
    /// is not another member.
    fn has(&self, toa: i64, addr: u32, sensor: u16) -> bool {
        let mut found = false;
        for i in 0..RUN_BUF {
            if self.used.get(i) == Some(&true)
                && self.toa.get(i) == Some(&toa)
                && self.addr.get(i) == Some(&addr)
                && self.sensor.get(i) == Some(&sensor)
            {
                found = true;
            }
        }
        found
    }

    fn distinct_sensors(&self) -> usize {
        distinct(&self.sensor, &self.used)
    }

    fn distinct_addrs(&self) -> usize {
        distinct(&self.addr, &self.used)
    }

    /// The run comes from at least `min(2, live_sensors)` sensors and `min(3, live_tracks)`
    /// addresses.
    fn spread_ok(&self, live_sensors: usize, live_tracks: usize) -> bool {
        self.distinct_sensors() >= WANT_SENSORS.min(live_sensors)
            && self.distinct_addrs() >= WANT_ADDRS.min(live_tracks)
    }
}

/// The number of distinct values among the used slots of `v`. Plain loops over fixed indices,
/// not iterator chains or computed bounds: the proof (below) is much cheaper over them.
fn distinct<T: Copy + PartialEq>(v: &[T; RUN_BUF], used: &[bool; RUN_BUF]) -> usize {
    let mut n = 0;
    for i in 0..RUN_BUF {
        let mut seen = false;
        for j in 0..i {
            if used.get(j) == Some(&true) && v.get(i) == v.get(j) {
                seen = true;
            }
        }
        if used.get(i) == Some(&true) && !seen {
            n += 1;
        }
    }
    n
}

/// What the decision is told of the live tracks and sensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Live {
    /// Live tracks.
    tracks: usize,
    /// Live sensors (accepted within the drop age of the clock).
    sensors: usize,
    /// Live sensors that count towards a step back: every live sensor, except those that made the
    /// last confirmed step forward while the clock is within the drop age of it. A sensor that put
    /// the clock ahead is the suspect, and must not raise the bar for the real ones.
    sensors_back: usize,
    /// Every live track is the measurement's own address (or there is none) and every live
    /// sensor is its own sensor (or there is none): only its own track is at stake.
    alone: bool,
}

/// The two runs the decision keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Runs {
    /// Consecutive far-ahead measurements, none earlier than the one before by more than the
    /// window.
    fwd: Run,
    /// Late refusals since the last accepted measurement.
    back: Run,
    /// The last far-ahead measurement started a new run (the run before it, if any, was refuted).
    restarted: bool,
}

/// The gate's state: the two runs and the sensor table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateState {
    runs: Runs,
    sensor_id: [u16; SENSOR_TABLE],
    sensor_ns: [i64; SENSOR_TABLE],
    sensor_used: [bool; SENSOR_TABLE],
    /// Table entries reused while the table was full (the least recently accepted sensor lost
    /// its place).
    pub evicted: u64,
    /// The time the clock took at the last confirmed step forward (`i64::MIN`: none, or undone by
    /// a step back), and the sensors of the run that made it.
    step_ns: i64,
    step_sensor: [u16; RUN_BUF],
    step_used: [bool; RUN_BUF],
}

/// A gate with nothing seen.
pub fn gate_new() -> GateState {
    GateState {
        runs: EMPTY_RUNS,
        sensor_id: [0; SENSOR_TABLE],
        sensor_ns: [i64::MIN; SENSOR_TABLE],
        sensor_used: [false; SENSOR_TABLE],
        evicted: 0,
        step_ns: i64::MIN,
        step_sensor: [0; RUN_BUF],
        step_used: [false; RUN_BUF],
    }
}

fn run_encode(run: &Run, enc: &mut Enc) {
    let Run {
        n,
        last_ns,
        first_ns,
        newest_ns,
        toa,
        sensor,
        addr,
        head,
        used,
    } = run;
    enc.u32(*n);
    enc.i64(*last_ns);
    enc.i64(*first_ns);
    enc.i64(*newest_ns);
    for value in toa {
        enc.i64(*value);
    }
    for value in sensor {
        enc.u16(*value);
    }
    for value in addr {
        enc.u32(*value);
    }
    enc.usize(*head);
    for value in used {
        enc.bool(*value);
    }
}

fn run_decode(dec: &mut Dec<'_>) -> Result<Run, CodecError> {
    let run = Run {
        n: dec.u32()?,
        last_ns: dec.i64()?,
        first_ns: dec.i64()?,
        newest_ns: dec.i64()?,
        toa: dec.i64s()?,
        sensor: dec.u16s()?,
        addr: dec.u32s()?,
        head: dec.usize()?,
        used: dec.bools()?,
    };
    if run.head >= RUN_BUF {
        return Err(CodecError::BadValue("gate.head"));
    }
    Ok(run)
}

/// The gate's state as bytes.
pub(crate) fn gate_encode(g: &GateState, enc: &mut Enc) {
    let GateState {
        runs,
        sensor_id,
        sensor_ns,
        sensor_used,
        evicted,
        step_ns,
        step_sensor,
        step_used,
    } = g;
    let Runs {
        fwd,
        back,
        restarted,
    } = runs;
    run_encode(fwd, enc);
    run_encode(back, enc);
    enc.bool(*restarted);
    for value in sensor_id {
        enc.u16(*value);
    }
    for value in sensor_ns {
        enc.i64(*value);
    }
    for value in sensor_used {
        enc.bool(*value);
    }
    enc.u64(*evicted);
    enc.i64(*step_ns);
    for value in step_sensor {
        enc.u16(*value);
    }
    for value in step_used {
        enc.bool(*value);
    }
}

pub(crate) fn gate_decode(dec: &mut Dec<'_>) -> Result<GateState, CodecError> {
    Ok(GateState {
        runs: Runs {
            fwd: run_decode(dec)?,
            back: run_decode(dec)?,
            restarted: dec.bool()?,
        },
        sensor_id: dec.u16s()?,
        sensor_ns: dec.i64s()?,
        sensor_used: dec.bools()?,
        evicted: dec.u64()?,
        step_ns: dec.i64()?,
        step_sensor: dec.u16s()?,
        step_used: dec.bools()?,
    })
}

/// Sensors with a measurement accepted within `drop_ns` of `clock_ns`.
pub fn gate_live_sensors(g: &GateState, clock_ns: i64, drop_ns: i64) -> usize {
    let floor = clock_ns.saturating_sub(drop_ns);
    let mut n = 0;
    for i in 0..SENSOR_TABLE {
        if g.sensor_used.get(i) == Some(&true) && g.sensor_ns.get(i).is_some_and(|&ns| ns >= floor)
        {
            n += 1;
        }
    }
    n
}

/// Live sensors as [`gate_live_sensors`], without those that made the last confirmed step forward
/// while the clock is still within the drop age of it (a clock they may have put ahead is the
/// suspect, and must not raise the bar for the real sensors). Any other time, every live sensor.
fn live_sensors_back(g: &GateState, clock_ns: i64, drop_ns: i64) -> usize {
    let floor = clock_ns.saturating_sub(drop_ns);
    let after_step = g.step_ns != i64::MIN && clock_ns <= g.step_ns.saturating_add(drop_ns);
    let mut n = 0;
    for i in 0..SENSOR_TABLE {
        let live = g.sensor_used.get(i) == Some(&true)
            && g.sensor_ns.get(i).is_some_and(|&ns| ns >= floor);
        let id = g.sensor_id.get(i);
        let mut made_step = false;
        for j in 0..RUN_BUF {
            if after_step && g.step_used.get(j) == Some(&true) && g.step_sensor.get(j) == id {
                made_step = true;
            }
        }
        if live && !made_step {
            n += 1;
        }
    }
    n
}

/// Whether `sensor` is one of the live sensors.
fn sensor_is_live(g: &GateState, clock_ns: i64, drop_ns: i64, sensor: u16) -> bool {
    let floor = clock_ns.saturating_sub(drop_ns);
    let mut live = false;
    for i in 0..SENSOR_TABLE {
        if g.sensor_used.get(i) == Some(&true)
            && g.sensor_id.get(i) == Some(&sensor)
            && g.sensor_ns.get(i).is_some_and(|&ns| ns >= floor)
        {
            live = true;
        }
    }
    live
}

/// Notes that `sensor` delivered a measurement at `toa` that the caller applied without asking
/// the gate (a held one, after its run confirmed).
pub fn gate_note_applied(g: &mut GateState, sensor: u16, toa: i64) {
    sensor_note(g, sensor, toa);
}

/// Whether the last decision started a new run of far-ahead measurements.
pub fn gate_run_restarted(g: &GateState) -> bool {
    g.runs.restarted
}

/// Notes that `sensor` delivered an accepted measurement at `toa`.
fn sensor_note(g: &mut GateState, sensor: u16, toa: i64) {
    let mut found = None;
    let mut free = None;
    let mut oldest = 0;
    let mut oldest_ns = i64::MAX;
    for i in 0..SENSOR_TABLE {
        if g.sensor_used.get(i) == Some(&true) {
            if g.sensor_id.get(i) == Some(&sensor) {
                found = Some(i);
            }
            if let Some(&ns) = g.sensor_ns.get(i) {
                if ns < oldest_ns {
                    oldest_ns = ns;
                    oldest = i;
                }
            }
        } else if free.is_none() {
            free = Some(i);
        }
    }
    let slot = match (found, free) {
        (Some(i), _) | (None, Some(i)) => i,
        // Full: reuse the least recently accepted sensor's place.
        (None, None) => {
            g.evicted = g.evicted.saturating_add(1);
            oldest
        }
    };
    for i in 0..SENSOR_TABLE {
        if i == slot {
            if let Some(u) = g.sensor_used.get_mut(i) {
                *u = true;
            }
            if let Some(id) = g.sensor_id.get_mut(i) {
                *id = sensor;
            }
            if let Some(ns) = g.sensor_ns.get_mut(i) {
                let keep = if found.is_some() { *ns } else { i64::MIN };
                *ns = keep.max(toa);
            }
        }
    }
}

/// Decides what becomes of a measurement at `toa` from `sensor` for `addr`, given the tracker
/// clock (`i64::MIN` before the first measurement), the number of live tracks and whether every
/// live track is the measurement's own address. Records what it needs of the measurement; the
/// caller moves the clock for every verdict but `Late` and `Held`.
#[allow(clippy::too_many_arguments)]
pub fn gate_decide(
    g: &mut GateState,
    cfg: &GateCfg,
    clock_ns: i64,
    toa: i64,
    addr: u32,
    sensor: u16,
    live_tracks: usize,
    own_addr_only: bool,
) -> Verdict {
    let live_sensors = gate_live_sensors(g, clock_ns, cfg.drop_ns);
    let own_sensor_only = live_sensors == 0
        || (live_sensors == 1 && sensor_is_live(g, clock_ns, cfg.drop_ns, sensor));
    let live = Live {
        tracks: live_tracks,
        sensors: live_sensors,
        sensors_back: live_sensors_back(g, clock_ns, cfg.drop_ns),
        alone: own_addr_only && own_sensor_only,
    };
    let mut run = g.runs.fwd;
    if run.n == 0 || toa < run.last_ns.saturating_sub(cfg.ooo_ns) {
        run = EMPTY_RUN;
    }
    let v = runs_decide(&mut g.runs, cfg, clock_ns, toa, addr, sensor, &live);
    match v {
        Verdict::Late | Verdict::Held => {}
        Verdict::Accept => sensor_note(g, sensor, toa),
        Verdict::StepForward => {
            // The sensors of the run that moved the clock, this measurement's among them.
            run.push(toa, addr, sensor);
            g.step_ns = toa;
            g.step_sensor = run.sensor;
            g.step_used = run.used;
            sensor_note(g, sensor, toa);
        }
        Verdict::StepBack { to_ns } => {
            g.step_ns = i64::MIN;
            // What the forged or faulty clock's sensors delivered is in the future of the new one.
            for i in 0..SENSOR_TABLE {
                if g.sensor_ns.get(i).is_some_and(|&ns| ns > to_ns) {
                    if let Some(u) = g.sensor_used.get_mut(i) {
                        *u = false;
                    }
                }
            }
            sensor_note(g, sensor, toa);
        }
    }
    v
}

/// The decision itself, given what is live: the runs and nothing else, so the proofs of the step
/// rules do not carry the sensor table.
fn runs_decide(
    r: &mut Runs,
    cfg: &GateCfg,
    clock_ns: i64,
    toa: i64,
    addr: u32,
    sensor: u16,
    live: &Live,
) -> Verdict {
    r.restarted = false;
    if clock_ns == i64::MIN {
        *r = EMPTY_RUNS;
        return Verdict::Accept;
    }
    if toa < clock_ns.saturating_sub(cfg.ooo_ns) {
        if !r.back.has(toa, addr, sensor) {
            r.back.push(toa, addr, sensor);
        }
        let span = r.back.newest_ns.saturating_sub(r.back.first_ns);
        if r.back.n >= BACK_CONFIRM
            && span >= cfg.ooo_ns
            && r.back.spread_ok(live.sensors_back, live.tracks)
        {
            let to_ns = r.back.newest_ns;
            *r = EMPTY_RUNS;
            return Verdict::StepBack { to_ns };
        }
        return Verdict::Late;
    }
    if toa <= clock_ns.saturating_add(cfg.limit_ns) {
        *r = EMPTY_RUNS;
        return Verdict::Accept;
    }
    // Far ahead.
    let continues = r.fwd.n > 0 && toa >= r.fwd.last_ns.saturating_sub(cfg.ooo_ns);
    if !continues {
        r.fwd = EMPTY_RUN;
        r.restarted = true;
    }
    // An exact repeat of a member adds nothing: a run is of distinct measurements.
    if !r.fwd.has(toa, addr, sensor) {
        r.fwd.push(toa, addr, sensor);
    }
    // With no live track nothing can be expired by it; with only its own track (and its own
    // sensor) live, only that aircraft is affected: nothing to protect, no run needed.
    if live.tracks == 0
        || live.alone
        || (r.fwd.n >= CLOCK_STEP_CONFIRM && r.fwd.spread_ok(live.sensors, live.tracks))
    {
        let restarted = r.restarted;
        *r = EMPTY_RUNS;
        r.restarted = restarted;
        return Verdict::StepForward;
    }
    Verdict::Held
}

#[cfg(all(kani, not(kani_full_capacity)))]
mod proofs {
    //! Kani proof harnesses (docs/VERIFICATION.md). Compiled only under `cargo kani`.
    use super::*;

    fn any_cfg() -> GateCfg {
        let c = GateCfg {
            limit_ns: kani::any(),
            ooo_ns: kani::any(),
            drop_ns: kani::any(),
        };
        // What the configuration check enforces.
        kani::assume(c.ooo_ns >= 0 && c.limit_ns >= c.ooo_ns && c.drop_ns > c.limit_ns);
        // And its time bound: no time over one day.
        kani::assume(c.drop_ns <= 86_400 * 1_000_000_000);
        c
    }

    /// Times within a quarter of the tracker's range (`TIME_LIMIT_NS` is half of `i64::MAX`), so
    /// that differences of two of them do not overflow.
    const BOUND: u64 = 1 << 61;

    /// The clock the tracker holds after a verdict.
    fn next_clock(clock: i64, toa: i64, v: Verdict) -> i64 {
        match v {
            Verdict::Accept => clock.max(toa),
            Verdict::StepForward => toa,
            Verdict::StepBack { to_ns } => to_ns,
            Verdict::Late | Verdict::Held => clock,
        }
    }

    /// The number of distinct values among the first `n` of `v` (independent of the gate's).
    fn count_distinct(v: &[u32], n: usize) -> usize {
        let mut c = 0;
        for i in 0..n {
            let mut seen = false;
            for j in 0..i {
                if v[j] == v[i] {
                    seen = true;
                }
            }
            if !seen {
                c += 1;
            }
        }
        c
    }

    // REQ: OA-TRK-193
    #[kani::proof]
    #[kani::unwind(10)]
    #[kani::solver(cadical)]
    fn gate_decide_is_total() {
        let cfg = any_cfg();
        let mut g = gate_new();
        let mut clock: i64 = kani::any();
        // Any time, address, sensor and track count, the clock included (`i64::MIN` too): no
        // panic, overflow or out-of-bounds access. Six calls fill the four-place sensor table and
        // reuse a place.
        for _ in 0..6 {
            let toa: i64 = kani::any();
            let live: usize = kani::any();
            let v = gate_decide(
                &mut g,
                &cfg,
                clock,
                toa,
                kani::any(),
                kani::any(),
                live,
                kani::any(),
            );
            clock = next_clock(clock, toa, v);
        }
        kani::cover!(true, "gate_decide_is_total reaches its end");
    }

    // REQ: OA-TRK-198
    #[kani::proof]
    #[kani::unwind(10)]
    #[kani::solver(cadical)]
    fn gate_accept_is_within_window_and_limit() {
        // The verdict Accept depends on the clock and the time alone, not on the runs: one call.
        let cfg = any_cfg();
        let mut g = gate_new();
        let clock: i64 = kani::any();
        kani::assume(clock == i64::MIN || clock.unsigned_abs() < BOUND);
        let toa: i64 = kani::any();
        kani::assume(toa.unsigned_abs() < BOUND);
        let live: usize = kani::any();
        let v = gate_decide(
            &mut g,
            &cfg,
            clock,
            toa,
            kani::any(),
            kani::any(),
            live,
            kani::any(),
        );
        if let Verdict::Accept = v {
            if clock != i64::MIN {
                assert!(toa - clock <= cfg.limit_ns);
                assert!(clock - toa <= cfg.ooo_ns);
            }
        }
        kani::cover!(
            true,
            "gate_accept_is_within_window_and_limit reaches its end"
        );
    }

    // REQ: OA-TRK-194
    #[kani::proof]
    #[kani::unwind(10)]
    #[kani::solver(cadical)]
    fn gate_step_forward_needs_a_confirmed_run() {
        let cfg = any_cfg();
        let mut r = EMPTY_RUNS;
        let clock: i64 = kani::any();
        kani::assume(clock.unsigned_abs() < BOUND);
        let live = Live {
            tracks: kani::any(),
            sensors: kani::any(),
            sensors_back: kani::any(),
            alone: kani::any(),
        };
        // With no live track a far-ahead measurement steps at once (nothing can be expired).
        kani::assume(live.tracks > 0);
        let mut addrs = [0u32; 3];
        let mut sensors = [0u32; 3];
        let mut prev = i64::MIN;
        for k in 0..3 {
            let toa: i64 = kani::any();
            let a: u32 = kani::any();
            let s: u16 = kani::any();
            // One unbroken run of far-ahead measurements: nondecreasing, past the limit.
            kani::assume(toa >= prev && toa.unsigned_abs() < BOUND);
            kani::assume(toa > clock + cfg.limit_ns);
            prev = toa;
            addrs[k] = a;
            sensors[k] = u32::from(s);
            let v = runs_decide(&mut r, &cfg, clock, toa, a, s, &live);
            // Far ahead: held or stepped, nothing else.
            assert!(matches!(v, Verdict::Held | Verdict::StepForward));
            if live.alone {
                // Only the measurement's own track and sensor are live: it steps at once.
                assert!(v == Verdict::StepForward);
                kani::cover!(k == 0, "a lone step is reachable");
            } else if k < 2 {
                // Fewer than three in a row never steps.
                assert!(v == Verdict::Held);
            } else if v == Verdict::StepForward {
                assert!(count_distinct(&addrs, 3) >= WANT_ADDRS.min(live.tracks));
                assert!(count_distinct(&sensors, 3) >= WANT_SENSORS.min(live.sensors));
                kani::cover!(true, "a confirmed step is reachable");
            }
        }
        kani::cover!(
            true,
            "gate_step_forward_needs_a_confirmed_run reaches its end"
        );
    }

    // REQ: OA-TRK-195
    #[kani::proof]
    #[kani::unwind(10)]
    #[kani::solver(cadical)]
    fn gate_step_back_needs_span_count_and_spread() {
        let cfg = any_cfg();
        let mut r = EMPTY_RUNS;
        let clock: i64 = kani::any();
        kani::assume(clock.unsigned_abs() < BOUND);
        let live = Live {
            tracks: kani::any(),
            sensors: kani::any(),
            sensors_back: kani::any(),
            alone: kani::any(),
        };
        let mut addrs = [0u32; 6];
        let mut sensors = [0u32; 6];
        let (mut first, mut newest) = (0i64, i64::MIN);
        for k in 0..6 {
            let toa: i64 = kani::any();
            let a: u32 = kani::any();
            let s: u16 = kani::any();
            // Every one is late.
            kani::assume(toa.unsigned_abs() < BOUND && toa < clock - cfg.ooo_ns);
            addrs[k] = a;
            sensors[k] = u32::from(s);
            if k == 0 {
                first = toa;
            }
            newest = newest.max(toa);
            let v = runs_decide(&mut r, &cfg, clock, toa, a, s, &live);
            if k < 5 {
                // Fewer than six refusals never step back.
                assert!(v == Verdict::Late);
            } else {
                match v {
                    Verdict::StepBack { to_ns } => {
                        assert_eq!(to_ns, newest);
                        assert!(newest - first >= cfg.ooo_ns);
                        assert!(count_distinct(&addrs, 6) >= WANT_ADDRS.min(live.tracks));
                        assert!(count_distinct(&sensors, 6) >= WANT_SENSORS.min(live.sensors_back));
                        kani::cover!(true, "a step back is reachable");
                    }
                    Verdict::Late => {}
                    _ => panic!("a late measurement got another verdict"),
                }
            }
        }
        kani::cover!(
            true,
            "gate_step_back_needs_span_count_and_spread reaches its end"
        );
    }
}

#[cfg(all(kani, kani_full_capacity))]
mod proofs_full;

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A full table: sensor `i` last accepted at `times[i]`.
    fn full(times: &[i64; SENSOR_TABLE]) -> GateState {
        let mut g = gate_new();
        for (i, &t) in times.iter().enumerate() {
            gate_note_applied(&mut g, i as u16, t);
        }
        assert_eq!(g.evicted, 0);
        g
    }

    // REQ: OA-TRK-336
    #[test]
    fn the_live_count_of_a_full_table_is_the_number_of_sensors_inside_the_drop_interval() {
        let mut times = [0i64; SENSOR_TABLE];
        for (i, t) in times.iter_mut().enumerate() {
            *t = 1_000 + 10 * i as i64;
        }
        let g = full(&times);
        let drop_ns = 100;
        for clock in [
            0, 900, 1_000, 1_100, 1_345, 1_639, 1_640, 1_739, 1_740, 5_000,
        ] {
            // Counted by hand from the list of times: those at or after `clock - drop`.
            let want = times.iter().filter(|&&t| t >= clock - drop_ns).count();
            assert_eq!(gate_live_sensors(&g, clock, drop_ns), want, "clock {clock}");
        }
        assert_eq!(gate_live_sensors(&g, 1_000, 0), SENSOR_TABLE);
        assert_eq!(gate_live_sensors(&g, 5_000, 0), 0);
    }

    // REQ: OA-TRK-336
    #[test]
    fn the_live_count_of_a_full_table_holds_at_the_signed_extremes_and_never_grows_with_the_clock()
    {
        let mut times = [0i64; SENSOR_TABLE];
        for (i, t) in times.iter_mut().enumerate() {
            *t = match i % 4 {
                0 => i64::MIN,
                1 => i64::MAX,
                2 => 0,
                _ => -1_000 * i as i64,
            };
        }
        let g = full(&times);
        for drop_ns in [0, 1, 86_400 * 1_000_000_000] {
            let mut last = SENSOR_TABLE;
            for clock in [i64::MIN, -5_000, -1, 0, 1, 5_000, i64::MAX - 1, i64::MAX] {
                let n = gate_live_sensors(&g, clock, drop_ns);
                let floor = clock.saturating_sub(drop_ns);
                assert_eq!(n, times.iter().filter(|&&t| t >= floor).count());
                assert!(
                    n <= SENSOR_TABLE && n <= last,
                    "clock {clock} drop {drop_ns}"
                );
                last = n;
            }
        }
    }

    // REQ: OA-TRK-336
    #[test]
    fn the_live_count_of_a_full_table_matches_an_i128_reference_for_random_times_clocks_and_drops()
    {
        const MAX_DROP_NS: u64 = 86_400 * 1_000_000_000;
        // splitmix64: the same sweep on every run, no outside crate.
        struct Sweep(u64);
        impl Sweep {
            fn next(&mut self) -> u64 {
                self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = self.0;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                z ^ (z >> 31)
            }
            /// Any i64, with the extremes and zero drawn often.
            fn time(&mut self) -> i64 {
                match self.next() % 32 {
                    0 => i64::MIN,
                    1 => i64::MAX,
                    2 => 0,
                    _ => self.next() as i64,
                }
            }
        }
        let mut sw = Sweep(0x7a11_9a7e);
        let (mut none_live, mut all_live) = (0u32, 0u32);
        for case in 0..20_000u32 {
            let mut times = [0i64; SENSOR_TABLE];
            for t in &mut times {
                *t = sw.time();
            }
            // Every table holds the signed minimum; the maximum is there half of the time.
            times[0] = i64::MIN;
            if case % 2 == 0 {
                times[1] = i64::MAX;
            }
            let g = full(&times);
            let clock = sw.time();
            let drop_ns = (sw.next() % (MAX_DROP_NS + 1)) as i64;
            // The reference in 128 bits, with no saturation to reason about.
            let floor = (i128::from(clock) - i128::from(drop_ns)).max(i128::from(i64::MIN));
            let want = times.iter().filter(|&&t| i128::from(t) >= floor).count();
            let got = gate_live_sensors(&g, clock, drop_ns);
            assert_eq!(got, want, "case {case}");
            none_live += u32::from(got == 0);
            all_live += u32::from(got == SENSOR_TABLE);
            // The clock moving forward by the same drop never adds a live sensor.
            let later = clock.saturating_add((sw.next() % 1_000_000_000_000) as i64);
            assert!(gate_live_sensors(&g, later, drop_ns) <= got, "case {case}");
        }
        assert!(none_live > 0 && all_live > 100, "{none_live} {all_live}");
    }

    const NS: i64 = 1_000_000_000;
    const CFG: GateCfg = GateCfg {
        limit_ns: 10 * NS,
        ooo_ns: 10 * NS,
        drop_ns: 60 * NS,
    };

    /// Accepts one measurement of sensor `sensor` at `toa` (an address of its own).
    fn feed(
        g: &mut GateState,
        clock: &mut i64,
        toa: i64,
        addr: u32,
        sensor: u16,
        tracks: usize,
    ) -> Verdict {
        let v = gate_decide(g, &CFG, *clock, toa, addr, sensor, tracks, false);
        match v {
            Verdict::Accept | Verdict::StepForward => *clock = (*clock).max(toa),
            Verdict::StepBack { to_ns } => *clock = to_ns,
            Verdict::Late | Verdict::Held => {}
        }
        v
    }

    /// The verdicts of a back-dated burst (six records, three addresses, spanning the window, all
    /// older than the window) from `sensors` in turn, with the clock at `clock`.
    fn burst(g: &mut GateState, clock: i64, sensors: &[u16]) -> Vec<Verdict> {
        let mut c = clock;
        (0..6)
            .map(|k| {
                let toa = clock - 30 * NS + 2 * NS * i64::from(k as u32);
                feed(
                    g,
                    &mut c,
                    toa,
                    0xA0 + k as u32 % 3,
                    sensors[k % sensors.len()],
                    3,
                )
            })
            .collect()
    }

    // Kills mutation: the step back asks for no spread of sensors when the clock was not stepped
    // (the spread is min(2, live sensors) over all live sensors), or asks for one more.
    // REQ: OA-TRK-197
    #[test]
    fn a_late_burst_needs_two_sensors_when_two_are_live_and_the_clock_was_not_stepped() {
        let mut g = gate_new();
        let mut clock = i64::MIN;
        for s in [1u16, 2] {
            feed(&mut g, &mut clock, 100 * NS, 7, s, 3);
        }
        let one = burst(&mut g, clock, &[9]);
        assert!(one.iter().all(|v| *v == Verdict::Late), "{one:?}");
        let mut g = gate_new();
        let mut clock = i64::MIN;
        for s in [1u16, 2] {
            feed(&mut g, &mut clock, 100 * NS, 7, s, 3);
        }
        let two = burst(&mut g, clock, &[9, 10]);
        assert_eq!(two[5], Verdict::StepBack { to_ns: 80 * NS });
        assert!(two[..5].iter().all(|v| *v == Verdict::Late), "{two:?}");
        // One live sensor wants one distinct sensor of the burst.
        let mut g = gate_new();
        let mut clock = i64::MIN;
        feed(&mut g, &mut clock, 100 * NS, 7, 1, 3);
        let one = burst(&mut g, clock, &[9]);
        assert_eq!(one[5], Verdict::StepBack { to_ns: 80 * NS });
    }

    /// Sensors 1, 7 and 8 live with the clock at 130 s, after sensors 7 and 8 confirmed a step
    /// forward to it; then the clock is advanced to `at` seconds by all three. The gate and clock.
    fn after_step(at: i64) -> (GateState, i64) {
        let mut g = gate_new();
        let mut clock = i64::MIN;
        feed(&mut g, &mut clock, 100 * NS, 1, 1, 3);
        assert_eq!(feed(&mut g, &mut clock, 131 * NS, 11, 7, 3), Verdict::Held);
        assert_eq!(feed(&mut g, &mut clock, 132 * NS, 12, 8, 3), Verdict::Held);
        assert_eq!(
            feed(&mut g, &mut clock, 133 * NS, 13, 7, 3),
            Verdict::StepForward
        );
        // The held ones are applied at the new clock, as the tracker does.
        gate_note_applied(&mut g, 7, 131 * NS);
        gate_note_applied(&mut g, 8, 132 * NS);
        let mut t = 133;
        while t < at {
            t = (t + 10).min(at);
            for s in [1u16, 7, 8] {
                assert_eq!(feed(&mut g, &mut clock, t * NS, 20, s, 3), Verdict::Accept);
            }
        }
        (g, clock)
    }

    // Kills mutations: the sensors that made a step forward count as live for the step back; the
    // record outlasts the drop age (or ends one tick early); the completing measurement's sensor
    // is left out of the record.
    // REQ: OA-TRK-197
    #[test]
    fn the_sensors_that_made_a_step_forward_do_not_count_for_the_step_back_within_the_drop_age() {
        // Live: 1 (real), 7 and 8 (made the step). One distinct sensor of the burst is enough.
        for at in [133, 150, 193] {
            let (mut g, clock) = after_step(at);
            assert_eq!(clock, at * NS);
            assert_eq!(gate_live_sensors(&g, clock, CFG.drop_ns), 3, "at {at}");
            let v = burst(&mut g, clock, &[9]);
            assert_eq!(
                v[5],
                Verdict::StepBack {
                    to_ns: clock - 20 * NS
                },
                "at {at}"
            );
        }
        // One second past the drop age of the step the record no longer applies: all three count.
        let (mut g, clock) = after_step(194);
        let v = burst(&mut g, clock, &[9]);
        assert!(v.iter().all(|x| *x == Verdict::Late), "{v:?}");
        let (mut g, clock) = after_step(194);
        let v = burst(&mut g, clock, &[9, 10]);
        assert!(matches!(v[5], Verdict::StepBack { .. }), "{v:?}");
    }

    // Kills mutation: a step back leaves the record of the step forward in place.
    // REQ: OA-TRK-197
    #[test]
    fn a_step_back_clears_the_record_of_the_step_forward() {
        let (mut g, clock) = after_step(150);
        let v = burst(&mut g, clock, &[9]);
        let to = clock - 20 * NS;
        assert_eq!(v[5], Verdict::StepBack { to_ns: to });
        // At the new clock sensors 1, 7 and 8 are live again (their times are past it) or not:
        // the sensors of the table above the new clock are dropped, so only sensor 9 is live.
        assert_eq!(g.step_ns, i64::MIN);
    }

    // Kills mutation: a far-ahead run that was broken before the step still has its sensors in
    // the record.
    // REQ: OA-TRK-197
    #[test]
    fn only_the_sensors_of_the_run_that_made_the_step_are_in_the_record() {
        let mut g = gate_new();
        let mut clock = i64::MIN;
        feed(&mut g, &mut clock, 100 * NS, 1, 1, 3);
        // A far-ahead record from sensor 5, then a run that starts again 20 s earlier.
        assert_eq!(feed(&mut g, &mut clock, 150 * NS, 5, 5, 3), Verdict::Held);
        assert_eq!(feed(&mut g, &mut clock, 130 * NS, 11, 7, 3), Verdict::Held);
        assert_eq!(feed(&mut g, &mut clock, 131 * NS, 12, 8, 3), Verdict::Held);
        assert_eq!(
            feed(&mut g, &mut clock, 132 * NS, 13, 7, 3),
            Verdict::StepForward
        );
        let sensors: Vec<u16> = (0..RUN_BUF)
            .filter(|&i| g.step_used[i])
            .map(|i| g.step_sensor[i])
            .collect();
        assert!(sensors.contains(&7) && sensors.contains(&8), "{sensors:?}");
        assert!(
            !sensors.contains(&5) && !sensors.contains(&1),
            "{sensors:?}"
        );
        assert_eq!(g.step_ns, 132 * NS);
    }

    /// A gate with sensors 1, 2 and 3 last accepted at `times`, and a step forward at `step_ns`
    /// made by sensor 2 alone.
    fn stepped(times: [i64; 3], step_ns: i64) -> GateState {
        let mut g = gate_new();
        for (s, t) in [1u16, 2, 3].into_iter().zip(times) {
            gate_note_applied(&mut g, s, t);
        }
        g.step_ns = step_ns;
        g.step_sensor[0] = 2;
        g.step_used[0] = true;
        g
    }

    // Kills mutation: a sensor counts as live if it is used or recent, not both.
    // REQ: OA-TRK-197
    #[test]
    fn the_live_sensors_for_the_step_back_are_the_used_ones_inside_the_drop_age() {
        let drop_ns = 60 * NS;
        let clock = 200 * NS;
        let mut g = gate_new();
        gate_note_applied(&mut g, 1, 190 * NS);
        gate_note_applied(&mut g, 2, 100 * NS);
        assert_eq!(live_sensors_back(&g, clock, drop_ns), 1);
        assert_eq!(gate_live_sensors(&g, clock, drop_ns), 1);
        // A slot that was dropped (unused) keeps its recent time and does not count.
        gate_note_applied(&mut g, 3, 195 * NS);
        for i in 0..SENSOR_TABLE {
            if g.sensor_id[i] == 3 {
                g.sensor_used[i] = false;
            }
        }
        assert_eq!(live_sensors_back(&g, clock, drop_ns), 1);
        // The edge of the drop age is inside it.
        assert_eq!(live_sensors_back(&g, 160 * NS, 60 * NS), 2);
        assert_eq!(live_sensors_back(&g, 161 * NS, 60 * NS), 1);
    }

    // Kills mutation: the sensor that made the step is matched by inequality, so every other
    // live sensor is left out of the count instead of it.
    // REQ: OA-TRK-197
    #[test]
    fn only_the_sensor_that_made_the_step_is_left_out_of_the_live_count_within_the_drop_age() {
        let drop_ns = 60 * NS;
        let g = stepped([190 * NS, 191 * NS, 192 * NS], 150 * NS);
        let clock = 200 * NS;
        assert_eq!(gate_live_sensors(&g, clock, drop_ns), 3);
        assert_eq!(live_sensors_back(&g, clock, drop_ns), 2);
        // At the last tick of the step's drop age the record still applies, one later it does not.
        assert_eq!(live_sensors_back(&g, 210 * NS, drop_ns), 2);
        assert_eq!(live_sensors_back(&g, 210 * NS + 1, drop_ns), 3);
        // A stale step sensor is not live to begin with, the other two still count.
        let g = stepped([190 * NS, 100 * NS, 192 * NS], 150 * NS);
        assert_eq!(live_sensors_back(&g, clock, drop_ns), 2);
        // With no step on record every live sensor counts.
        let g = stepped([190 * NS, 191 * NS, 192 * NS], i64::MIN);
        assert_eq!(live_sensors_back(&g, clock, drop_ns), 3);
    }

    /// Two sensors live at a clock of 100 s, three live tracks.
    fn two_sensors_at_100() -> (GateState, i64) {
        let mut g = gate_new();
        let mut clock = i64::MIN;
        for s in [1u16, 2] {
            assert_eq!(feed(&mut g, &mut clock, 100 * NS, 7, s, 3), Verdict::Accept);
        }
        (g, clock)
    }

    // Kills mutation: the measurement is alone if its track is the only one or its sensor is the
    // only one, not both (a far-ahead report then steps the clock without a run).
    // REQ: OA-TRK-197
    #[test]
    fn a_far_ahead_report_is_held_unless_both_its_track_and_its_sensor_are_alone() {
        // Its track is the only one, but two sensors are live.
        let (mut g, clock) = two_sensors_at_100();
        let v = gate_decide(&mut g, &CFG, clock, 150 * NS, 7, 1, 1, true);
        assert_eq!(v, Verdict::Held);
        // Its sensor is the only live one, but other tracks are live.
        let mut g = gate_new();
        let mut c = i64::MIN;
        assert_eq!(feed(&mut g, &mut c, 100 * NS, 7, 1, 3), Verdict::Accept);
        let v = gate_decide(&mut g, &CFG, c, 150 * NS, 7, 1, 3, false);
        assert_eq!(v, Verdict::Held);
        // Both: the step is taken at once.
        let v = gate_decide(&mut g, &CFG, c, 150 * NS, 7, 1, 1, true);
        assert_eq!(v, Verdict::StepForward);
    }

    /// The sensors in the record of the step forward.
    fn step_sensors(g: &GateState) -> Vec<u16> {
        let mut v: Vec<u16> = (0..RUN_BUF)
            .filter(|&i| g.step_used[i])
            .map(|i| g.step_sensor[i])
            .collect();
        v.sort_unstable();
        v
    }

    /// A far-ahead report of sensor 5 at 150 s is held; then sensor 7 reports at `toa` with no
    /// live track, which steps the clock at once. The sensors of the record of the step.
    fn step_after_held_run(toa: i64) -> Vec<u16> {
        let mut g = gate_new();
        let mut clock = i64::MIN;
        feed(&mut g, &mut clock, 100 * NS, 1, 1, 3);
        assert_eq!(feed(&mut g, &mut clock, 150 * NS, 5, 5, 3), Verdict::Held);
        let v = gate_decide(&mut g, &CFG, clock, toa, 6, 7, 0, false);
        assert_eq!(v, Verdict::StepForward);
        step_sensors(&g)
    }

    // Kills mutations: the run before the step is kept when the report precedes its last by more
    // than the window (or by exactly it, or only when it is the only member), or dropped when it
    // is at the window or after it.
    // REQ: OA-TRK-197
    #[test]
    fn the_record_of_a_step_keeps_the_held_run_only_up_to_the_out_of_order_window() {
        // The last of the run is 150 s and the window 10 s.
        assert_eq!(step_after_held_run(139 * NS + 999_999_999), vec![7]);
        assert_eq!(step_after_held_run(130 * NS), vec![7]);
        assert_eq!(step_after_held_run(140 * NS), vec![5, 7]);
        assert_eq!(step_after_held_run(140 * NS + 1), vec![5, 7]);
        assert_eq!(step_after_held_run(160 * NS), vec![5, 7]);
    }
}
