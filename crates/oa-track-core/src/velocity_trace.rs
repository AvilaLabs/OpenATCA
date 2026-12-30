//! What the tracker made of each report, written as it happens. For a measurement of the filter
//! only (feature `velocity-trace`): no product program asks for it, and with no writer opened the
//! tracker does what it does without the feature. Nothing here is read by a decision.
//!
//! One record per report offered, [`RECORD_BYTES`] long, little-endian: the report's time and the
//! cutoff it was offered at (i64 ns), its address (u32), sensor (u16), flags (u8) and outcome
//! ([`Outcome`], u8), whether its velocity was dropped by the velocity gate, how often the filter
//! took it up, and [`COLUMNS`] numbers (f32, not a number where there was none).

extern crate std;

use crate::filter::Filter;
use crate::hfilter::HFilter;
use crate::types::{Measurement, TrackerStats, M_HAS_VEL};
use std::boxed::Box;
use std::cell::RefCell;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Mutex;
use std::vec::Vec;

/// The numbers of a record, in order.
pub const COLUMNS: [&str; 51] = [
    "dt_s",
    "d2_first",
    "d2",
    "extra_q",
    "dv_mps",
    "report_east",
    "report_north",
    "report_vel_var",
    "report_lag_s",
    "report_pos_var",
    "miss_m",
    "pos_gate_d2",
    "straight_pred_east",
    "straight_pred_north",
    "straight_pred_var_e",
    "straight_pred_var_n",
    "turn_pred_east",
    "turn_pred_north",
    "turn_pred_var_e",
    "turn_pred_var_n",
    "turn_pred_rate",
    "turn_pred_rate_var",
    "straight_used_var_e",
    "straight_used_var_n",
    "turn_used_var_e",
    "turn_used_var_n",
    "turn_used_rate_var",
    "before_straight_east",
    "before_straight_north",
    "before_turn_east",
    "before_turn_north",
    "before_turn_rate",
    "before_turn_share",
    "before_refusals",
    "after_straight_east",
    "after_straight_north",
    "after_turn_east",
    "after_turn_north",
    "after_turn_rate",
    "after_turn_share",
    "after_refusals",
    "miss_east",
    "miss_north",
    "straight_pred_pos_var_e",
    "straight_pred_pos_cov",
    "straight_pred_pos_var_n",
    "gate_d2_velocity_turned_40",
    "gate_d2_velocity_turned_90",
    "gate_d2_moved_100",
    "moved_east",
    "moved_north",
];
/// Bytes of a record.
pub const RECORD_BYTES: usize = 28 + 4 * COLUMNS.len();

/// What became of a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Outcome {
    Applied = 0,
    Started = 1,
    Refused = 2,
    LateWindow = 3,
    Held = 4,
    LateRing = 5,
    Duplicate = 6,
    PositionRefused = 7,
    Restarted = 8,
    NoRoom = 9,
    Numerical = 10,
    AppliedLate = 11,
    AppliedAsLargeMove = 12,
    BeganAgain = 13,
    Other = 14,
}

static ON: AtomicBool = AtomicBool::new(false);
static CUTOFF_NS: AtomicI64 = AtomicI64::new(0);
static OUT: Mutex<Option<Box<dyn Write + Send>>> = Mutex::new(None);

/// The report being taken, as far as the filter has said.
struct Open {
    toa_ns: i64,
    sensor: u16,
    addr: u32,
    dropped: u8,
    calls: u8,
    n: [f32; COLUMNS.len()],
}

std::thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

/// Has every report from now on written to `out`.
pub fn open(out: Box<dyn Write + Send>) {
    if let Ok(mut held) = OUT.lock() {
        *held = Some(out);
    }
    ON.store(true, Ordering::Relaxed);
}

/// The cutoff at which the reports that follow are offered.
pub fn cutoff(at_ns: i64) {
    CUTOFF_NS.store(at_ns, Ordering::Relaxed);
}

/// Writes out what is left and closes the writer; false if a write failed.
pub fn close() -> bool {
    ON.store(false, Ordering::Relaxed);
    OUT.lock()
        .ok()
        .and_then(|mut held| held.take())
        .is_some_and(|mut out| out.flush().is_ok())
}

fn set(n: &mut [f32; COLUMNS.len()], from: usize, values: &[f64]) {
    for (slot, value) in n.iter_mut().skip(from).zip(values) {
        *slot = *value as f32;
    }
}

fn with_open(m: &Measurement, note: impl FnOnce(&mut Open)) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    OPEN.with(|cell| {
        if let Ok(mut held) = cell.try_borrow_mut() {
            // A replay of the ring takes up other reports of the track again: not this one.
            if let Some(open) = held
                .as_mut()
                .filter(|o| o.toa_ns == m.toa_ns && o.sensor == m.sensor && o.addr == m.addr)
            {
                note(open);
            }
        }
    });
}

fn state(f: &Filter) -> [f64; 7] {
    let [straight, turn] = &f.h.m;
    [
        straight.x[2],
        straight.x[3],
        turn.x[2],
        turn.x[3],
        turn.x[4],
        f.h.mu[1],
        f64::from(f.rej_h),
    ]
}

/// The velocity's statistics against the prediction, before and after the noise its own change
/// asks for (`used`, with `extra_q`).
pub(crate) struct Tested<'a> {
    pub dt: f64,
    pub plain: &'a HFilter,
    pub used: &'a HFilter,
    pub extra_q: f64,
    pub vel: Option<([f64; 2], [f64; 3], f64)>,
    pub d2_first: f64,
    pub miss_m: f64,
    pub pos_gate_d2: f64,
    /// The report's place from the straight model's, and the gate's word on the same report with
    /// its velocity turned by 40 and 90 degrees and with its place moved by `moved`.
    pub miss: [f64; 2],
    pub gate_turned: [f64; 2],
    pub gate_moved: f64,
    pub moved: [f64; 2],
}

pub(crate) fn tested(m: &Measurement, t: &Tested<'_>) {
    with_open(m, |open| {
        open.calls = open.calls.saturating_add(1);
        open.dropped = 0;
        let [ps, pt] = &t.plain.m;
        let [us, ut] = &t.used.m;
        let nan = f64::NAN;
        set(&mut open.n, 0, &[t.dt, t.d2_first, nan, t.extra_q]);
        if let Some((v, var, lag)) = t.vel {
            let dv = oa_math::hypot(v[0] - ps.x[2], v[1] - ps.x[3]);
            set(&mut open.n, 4, &[dv, v[0], v[1], var[0], lag]);
        }
        set(
            &mut open.n,
            9,
            &[
                f64::from(m.pos_cov_m2[0]),
                t.miss_m,
                t.pos_gate_d2,
                ps.x[2],
                ps.x[3],
                ps.p[2][2],
                ps.p[3][3],
                pt.x[2],
                pt.x[3],
                pt.p[2][2],
                pt.p[3][3],
                pt.x[4],
                pt.p[4][4],
                us.p[2][2],
                us.p[3][3],
                ut.p[2][2],
                ut.p[3][3],
                ut.p[4][4],
            ],
        );
        let [east, north] = t.miss;
        let [g40, g90] = t.gate_turned;
        let [me, mn] = t.moved;
        let p = &ps.p;
        set(
            &mut open.n,
            41,
            &[
                east,
                north,
                p[0][0],
                p[0][1],
                p[1][1],
                g40,
                g90,
                t.gate_moved,
                me,
                mn,
            ],
        );
    });
}

/// The velocity gate's distance and whether it dropped the velocity.
pub(crate) fn gated(m: &Measurement, d2: f64, dropped: bool) {
    with_open(m, |open| {
        set(&mut open.n, 2, &[d2]);
        open.dropped = u8::from(dropped);
    });
}

pub(crate) fn begin(m: &Measurement, before: Option<&Filter>) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let mut n = [f32::NAN; COLUMNS.len()];
    if m.flags & M_HAS_VEL != 0 {
        let v = [m.vel_east_mps, m.vel_north_mps, m.vel_cov_m2s2[0]];
        set(&mut n, 5, &v.map(f64::from));
    }
    if let Some(f) = before {
        set(&mut n, 27, &state(f));
    }
    OPEN.with(|cell| {
        *cell.borrow_mut() = Some(Open {
            toa_ns: m.toa_ns,
            sensor: m.sensor,
            addr: m.addr,
            dropped: 0,
            calls: 0,
            n,
        });
    });
}

/// What the counters say became of the report.
fn outcome(a: &TrackerStats, b: &TrackerStats) -> Outcome {
    let rows: [(bool, Outcome); 14] = [
        (a.refused != b.refused, Outcome::Refused),
        (b.time_held > a.time_held, Outcome::Held),
        (b.late_window > a.late_window, Outcome::LateWindow),
        (b.late_ring > a.late_ring, Outcome::LateRing),
        (b.duplicates > a.duplicates, Outcome::Duplicate),
        (
            b.pool_refused > a.pool_refused || b.capacity_refused > a.capacity_refused,
            Outcome::NoRoom,
        ),
        (b.started > a.started, Outcome::Started),
        (
            b.numerical_refused > a.numerical_refused,
            Outcome::Numerical,
        ),
        (b.resyncs > a.resyncs, Outcome::Restarted),
        (
            b.init_implausible > a.init_implausible
                || b.init_window_expired > a.init_window_expired,
            Outcome::BeganAgain,
        ),
        (b.refiltered > a.refiltered, Outcome::AppliedLate),
        (
            b.moves_unconfirmed > a.moves_unconfirmed,
            Outcome::AppliedAsLargeMove,
        ),
        (b.applied > a.applied, Outcome::Applied),
        (b.jump_rejected > a.jump_rejected, Outcome::PositionRefused),
    ];
    rows.iter()
        .find(|(is, _)| *is)
        .map_or(Outcome::Other, |(_, o)| *o)
}

pub(crate) fn end(m: &Measurement, a: &TrackerStats, b: &TrackerStats, after: Option<&Filter>) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let Some(mut open) = OPEN.with(|cell| cell.borrow_mut().take()) else {
        return;
    };
    if let Some(f) = after {
        set(&mut open.n, 34, &state(f));
    }
    let mut row: Vec<u8> = Vec::with_capacity(RECORD_BYTES);
    row.extend_from_slice(&m.toa_ns.to_le_bytes());
    row.extend_from_slice(&CUTOFF_NS.load(Ordering::Relaxed).to_le_bytes());
    row.extend_from_slice(&m.addr.to_le_bytes());
    row.extend_from_slice(&m.sensor.to_le_bytes());
    row.extend_from_slice(&[m.flags, outcome(a, b) as u8]);
    row.extend_from_slice(&[open.dropped, open.calls, 0, 0]);
    for value in open.n {
        row.extend_from_slice(&value.to_le_bytes());
    }
    if let Ok(mut held) = OUT.lock() {
        if held
            .as_mut()
            .is_some_and(|out| out.write_all(&row).is_err())
        {
            // A lost record would read as a report never offered: the file ends here, and `close`
            // says that it did.
            *held = None;
        }
    }
}
