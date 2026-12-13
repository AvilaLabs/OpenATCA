//! ESASSP tracker metrics for the track scorecard. Core (pure): a function of its arguments.
//!
//! The scorer ([`crate::track_score`]) hands this module one sample per truth aircraft and
//! scoring time (the primary track, if any, and its horizontal error) plus the track rows; the
//! metrics here are computed from those. The standard is EUROCONTROL-SPEC-0147 Edition 1.3,
//! Volume 1 (ESASSP). The document itself is not in the repository; the limits and the R-numbers
//! are the ones recorded in docs/BENCHMARKS.md 3.1, and each is cited where it is used.
//!
//! # Definitions
//!
//! * **Frame period.** The scoring step ([`crate::track_score::ScoreParams::step_ns`], 6 s by
//!   default) is the grid of the truth and of the long-gap count (R3); R2 uses the MI of each
//!   service.
//! * **Position RMS per flight (R4).** For each aircraft tracked at least once, the root of the
//!   mean squared horizontal error over the scoring times it is tracked (the scorer's pooled
//!   errors, so gated at the claim gate). The report gives the share of such flights at or below
//!   each limit, and the p50, p95 and maximum of the per-flight RMS. Flights never tracked are not
//!   in it (they are `never_tracked`).
//! * **Probability of update per flight (R2).** The MI method of ESASSP Ed 1.3 Vol 1 §4.2.2.1.1
//!   (pp. 48-50), assessed for two services, each with its own measurement interval (MI, §4.2.1,
//!   limited by R1): 5 NM at 6 s (R1 recommended) and 3 NM at 5 s (R1 mandatory).
//!   - *Coverage (§4.1.3.1, §4.2.2.1.1 "entirely located within the CAV").* A scoring time of a
//!     flight is inside the MI cover when a radar whose scan period is at most the MI covers it
//!     (the caller's [`Detection`]s: a plot of that radar within one of its periods of the time).
//!     A portion counts (NT) only when it lies inside one run of such times. Times outside are
//!     reported apart with the periods of the radars that do cover them. With no detections
//!     given every time is inside the cover.
//!   - *Portions (§4.2.2.1.1, Figure 7 and the note on p. 51).* The flight's trajectory is cut
//!     into portions of one MI, centred on the flight's first target report: portion `j` is
//!     `[t0 - MI/2 + j MI, t0 - MI/2 + (j + 1) MI)`, `t0` the first report (the first covered time
//!     when there is none). A report on a boundary belongs to the portion that starts there.
//!   - *Updated (NR).* A portion with at least one valid target report. A report is a non-tick row
//!     of any track that claims the flight at the scoring time whose period `(t - step, t]`
//!     holds the row; each report counts once, so a supernumerary track (§4.1.7.4) adds nothing
//!     and the track that updated counts, not the nearest. A coasted row is not a new
//!     measurement and is not a report; the figure with coasted rows counted is printed apart,
//!     marked for information (§4.1.7.1 leaves their validity to local rules).
//!   - *Short flights (Eq. 1 and 2).* NT of 100 or more: PU = NR / NT. Fewer: PU = 1 - (NT - NR)
//!     / 100, at least 0. A flight with NT of 0 has no expected period and is not in the count.
//!   - Limit: at least 97% per flight; the pass needs every flight to meet it (R22: a flight
//!     below it is investigated). The data-age condition of R2 (global only) is not applied.
//!   - *Ceiling.* The share of flights that could pass at all: PU with every portion holding a
//!     detection of any radar counted as updated.
//!   - *Warm-up.* Scoring times in the first `warmup_ns` of the run are not scored for R2 and R3
//!     (no system starts at a recording's first second).
//! * **Long gaps (R3).** Positions are the updated periods of a flight. A position follows a long
//!   gap when the time since the flight's previous updated period exceeds `3` periods. The first
//!   position of a flight, and the first after a hole in the truth, has no predecessor and is not
//!   counted. The share is long-gap positions over counted positions, pooled over flights. Times
//!   are those of the scoring grid.
//! * **Falsely confirmed tracks (R20).** A track the scorer calls alive at a scoring time (the
//!   tracker published it) that never claims a truth aircraft, with at least 3 reports (published
//!   rows that are not ticks). Near: its closest approach to any truth aircraft at the scoring
//!   times it was alive is within the vicinity ([`VICINITY_3NM_M`], [`VICINITY_5NM_M`]). Away:
//!   not within [`VICINITY_3NM_M`]. The rate is per hour of the scored span (first to last
//!   truth time). A track with fewer than 3 reports is counted apart, in `false_short`.
//! * **Incorrect identity (R15).** At each scoring time an aircraft is tracked, the primary
//!   track's latest row is one track update. Its Mode A code is compared with the truth code in
//!   force at that time, and its address (when the key is an aircraft address, not a radar handle,
//!   and the row is not [`O_IDENTITY_UNCONFIRMED`]) with the truth address. A pair with a value on
//!   both sides is compared; the update is incorrect when any compared pair differs. An update
//!   with nothing comparable is not in the rate. The rate is incorrect over compared updates.
//! * **Identity change delay (R13).** A truth identity change is a truth Mode A sample that
//!   differs from the previous one of the aircraft (both present). The delay is from the time of
//!   that sample to the time of the first row of the aircraft's primary track that shows the new
//!   code, found at scoring times from the change on and before the next change. A change that no
//!   primary row shows is counted in `idchg_unshown` and fails the limit.

use crate::core::esassp_data::{
    flight_corr, flight_rows, proximity, row_alt, rows_in, DataItems, FlightRef, Puc, Rms, SumSq,
    ALT_TOL_FT, PUC_ALT_MIN, PUC_ID_MIN,
};
use crate::core::track_score::percentiles;
use oa_track::core::types::{
    TrackOutput, NO_ADDR, NO_IDENT, O_IDENTITY_UNCONFIRMED, O_TICK, RADAR_KEY_BASE,
};
use std::collections::BTreeMap;

const NM_M: f64 = 1_852.0;

/// Vicinity of a true track for the near count (R20), 3 NM service: 9 NM. From the 3 NM
/// Recommended column of docs/BENCHMARKS.md 3.1 ("within 9 NM").
pub const VICINITY_3NM_M: f64 = 9.0 * NM_M;
/// Vicinity for the 5 NM service: 7 NM (docs/BENCHMARKS.md 3.1, "within 7 NM").
pub const VICINITY_5NM_M: f64 = 7.0 * NM_M;
/// Reports a false track needs to count (R20).
pub const MIN_REPORTS: usize = 3;
/// Long-gap threshold, update periods (R3).
pub const LONG_GAP_PERIODS: i64 = 3;
/// Limits, all quoted with their source. R4: 3 NM Mandatory 300 m, 5 NM Mandatory 500 m, 3 NM
/// Recommended 210 m, 5 NM Recommended 350 m.
pub const RMS_LIMITS_M: [f64; 4] = [300.0, 500.0, 210.0, 350.0];
/// R2: probability of update per flight, at least 97%.
pub const PU_MIN: f64 = 0.97;
/// Short-flight rule (§4.2.2.1.1): under this many portions PU is `1 - (NT - NR) / 100` (Eq. 2).
pub const PU_SHORT_PORTIONS: u64 = 100;
/// The services R2 is assessed for: name and measurement interval, ns. 5 NM: R1 recommended 6 s;
/// 3 NM: R1 mandatory 5 s (docs/BENCHMARKS.md 3.1).
pub const SERVICES: [(&str, i64); 2] = [("5 NM", 6_000_000_000), ("3 NM", 5_000_000_000)];
/// Distinct covering-radar periods listed for the points outside a cover.
pub const OUTSIDE_PERIODS: usize = 4;
/// R3: share of positions after a long gap, at most 0.5%.
pub const LONG_GAP_MAX: f64 = 0.005;
/// R20: falsely confirmed tracks near a true track per hour, 3 NM and 5 NM.
pub const FALSE_PER_HOUR_3NM: f64 = 1.0;
pub const FALSE_PER_HOUR_5NM: f64 = 2.0;
/// R15: incorrect identity rate limit, 0.1% (docs/BENCHMARKS.md 3.1, ESASSP Ed 1.3 Vol 1
/// Tables 3 and 4, the same at 3 NM and 5 NM).
pub const WRONG_ID_MAX: f64 = 0.001;
/// R13: identity change delay, seconds, 3 NM and 5 NM.
pub const ID_DELAY_3NM_S: f64 = 15.0;
pub const ID_DELAY_5NM_S: f64 = 24.0;

/// One truth identity sample of aircraft `id` from `t_ns` on. `mode_a` is [`NO_IDENT`] and
/// `addr` is [`NO_ADDR`] when the truth has none. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TruthIdent {
    pub id: u32,
    pub t_ns: i64,
    pub mode_a: u16,
    pub addr: u32,
}

/// A radar plot matched to truth aircraft `id` at `t_ns` (within the claim gate), with the scan
/// period of the radar that made it. The scorer's cover and ceiling come from these. Plain data
/// (A1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Detection {
    pub id: u32,
    pub t_ns: i64,
    pub period_ns: i64,
}

/// One truth aircraft at one scoring time. Plain data (A1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct GridPt {
    pub id: u32,
    pub t_ns: i64,
    /// Primary track key, when the aircraft is tracked.
    pub key: Option<u32>,
    /// Horizontal error of that track, metres.
    pub dist_m: f64,
    /// The truth position and altitude (feet, NaN without one) of the aircraft at this time.
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_ft: f64,
    /// Track minus truth, east and north, metres; NaN when not tracked.
    pub err_e_m: f64,
    pub err_n_m: f64,
    /// First sample of a life segment of the aircraft.
    pub seg_start: bool,
    /// The keys claiming the aircraft at this time, `claimants[cl_lo..cl_hi]`.
    pub cl_lo: usize,
    pub cl_hi: usize,
}

/// R2 for one service. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PuService {
    /// Measurement interval, seconds.
    pub mi_s: f64,
    /// Flights with at least one portion in the cover.
    pub flights: u64,
    /// Of those, flights under [`PU_SHORT_PORTIONS`] portions (Eq. 2).
    pub short_flights: u64,
    /// Portions in the cover and portions updated, all flights.
    pub nt: u64,
    pub nr: u64,
    pub pu_min: f64,
    /// Share of flights at or above [`PU_MIN`].
    pub meeting: f64,
    /// The same with coasted rows counted as updates (for information).
    pub coasted_meeting: f64,
    /// Share of flights whose ceiling reaches [`PU_MIN`]; meaningful with a cover.
    pub ceiling_meeting: f64,
    /// Scoring times outside the cover: with a slower radar covering, by period (ns, count), and
    /// with none; counts past [`OUTSIDE_PERIODS`] distinct periods are in `outside_other`.
    pub outside_slower: [(i64, u64); OUTSIDE_PERIODS],
    pub outside_other: u64,
    pub outside_none: u64,
}

/// The ESASSP metrics of one run. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Esassp {
    /// Scoring step, seconds (the grid of R3).
    pub period_s: f64,
    /// Scored span, hours.
    pub hours: f64,
    /// Flights with a position RMS.
    pub rms_flights: u64,
    pub rms_p50: f64,
    pub rms_p95: f64,
    pub rms_max: f64,
    /// Share of flights at or below each of [`RMS_LIMITS_M`].
    pub rms_within: [f64; 4],
    /// R2 for each of [`SERVICES`].
    pub pu: [PuService; 2],
    /// Whether detections were given (a cover and a ceiling exist).
    pub cover_known: bool,
    pub gap_positions: u64,
    pub gap_long: u64,
    pub false_near_3nm: u64,
    pub false_near_5nm: u64,
    pub false_away: u64,
    pub false_short: u64,
    pub id_compared: u64,
    pub id_wrong: u64,
    /// Truth identity changes, those shown, and the delay p95 and max in seconds.
    pub idchg: u64,
    pub idchg_unshown: u64,
    pub idchg_p95: f64,
    pub idchg_max: f64,
    /// R5, R6, R7, R10, R11, R14, R16, R17 and R18 (see [`crate::esassp_data`]).
    pub items: DataItems,
}

fn share(n: u64, d: u64) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64
    }
}

fn verdict(ok: bool) -> &'static str {
    if ok {
        "PASS"
    } else {
        "FAIL"
    }
}

impl Esassp {
    /// The block as text, one metric per line. `swaps` and `duplicates` are the scorecard's own
    /// counts, shown beside the ESASSP lines with our target of 0.
    pub fn render(&self, swaps: u64, duplicates: u64) -> String {
        let per_h = |n: u64| {
            if self.hours > 0.0 {
                n as f64 / self.hours
            } else {
                f64::INFINITY
            }
        };
        // With no span the rate is infinite, so any false track fails.
        let rate_ok = |n: u64, lim: f64| n == 0 || per_h(n) <= lim;
        let mut s = format!(
            "  ESASSP (EUROCONTROL-SPEC-0147 ed 1.3, limits as in docs/BENCHMARKS.md 3.1), \
             scoring step {:.0} s, span {:.4} h\n",
            self.period_s, self.hours
        );
        s += &format!(
            "    position RMS per flight (R4), {} flights: p50 {:.1} p95 {:.1} max {:.1} m\n",
            self.rms_flights, self.rms_p50, self.rms_p95, self.rms_max
        );
        let names = ["3 NM", "5 NM", "3 NM recommended", "5 NM recommended"];
        for ((lim, w), n) in RMS_LIMITS_M.iter().zip(&self.rms_within).zip(names) {
            s += &format!(
                "      within {lim:.0} m ({n}, limit all flights): {:.1}% {}\n",
                w * 100.0,
                verdict(self.rms_flights == 0 || *w >= 1.0)
            );
        }
        for ((name, _), v) in SERVICES.iter().zip(&self.pu) {
            s += &format!(
                "    probability of update per flight (R2) at {name} (MI {:.0} s, Ed 1.3 \
                 4.2.2.1.1), {} flights ({} under {PU_SHORT_PORTIONS} portions, Eq. 2): lowest \
                 {:.2}%, {:.1}% of flights at or above {:.0}% (limit all flights) {}\n",
                v.mi_s,
                v.flights,
                v.short_flights,
                v.pu_min * 100.0,
                v.meeting * 100.0,
                PU_MIN * 100.0,
                verdict(v.flights == 0 || v.meeting >= 1.0)
            );
            s += &format!(
                "      portions updated {} of {} in the MI cover; coasted rows are not updates\n",
                v.nr, v.nt
            );
            if self.cover_known {
                let mut out = String::new();
                for (p, n) in v.outside_slower.iter().filter(|(_, n)| *n > 0) {
                    out += &format!("{:.1} s radars {n}, ", *p as f64 / 1e9);
                }
                s += &format!(
                    "      outside the MI cover: {}{} covered only by {}no radar {}\n",
                    v.outside_slower.iter().map(|x| x.1).sum::<u64>()
                        + v.outside_other
                        + v.outside_none,
                    " scoring times,",
                    out,
                    v.outside_none
                );
                s += &format!(
                    "      per-flight ceiling (flights that could pass at all): {:.1}%\n",
                    v.ceiling_meeting * 100.0
                );
            } else {
                s += "      no detections given: every scoring time counts as inside the cover\n";
            }
            s += &format!(
                "      for information, coasted rows counted as updates: {:.1}% of flights at or \
                 above {:.0}%\n",
                v.coasted_meeting * 100.0,
                PU_MIN * 100.0
            );
        }
        let g = share(self.gap_long, self.gap_positions);
        s += &format!(
            "    long gaps (R3): {} of {} positions follow a gap over {LONG_GAP_PERIODS} periods \
             = {:.3}% (limit {:.1}%) {}\n",
            self.gap_long,
            self.gap_positions,
            g * 100.0,
            LONG_GAP_MAX * 100.0,
            verdict(g <= LONG_GAP_MAX)
        );
        s += &format!(
            "    falsely confirmed tracks (R20), at least {MIN_REPORTS} reports: near a true \
             track {} within 9 NM ({:.2}/h, limit {:.0}/h at 3 NM) {}, {} within 7 NM \
             ({:.2}/h, limit {:.0}/h at 5 NM) {}; away from any {}; with fewer reports {}\n",
            self.false_near_3nm,
            per_h(self.false_near_3nm),
            FALSE_PER_HOUR_3NM,
            verdict(rate_ok(self.false_near_3nm, FALSE_PER_HOUR_3NM)),
            self.false_near_5nm,
            per_h(self.false_near_5nm),
            FALSE_PER_HOUR_5NM,
            verdict(rate_ok(self.false_near_5nm, FALSE_PER_HOUR_5NM)),
            self.false_away,
            self.false_short
        );
        if self.id_compared == 0 {
            s += "    incorrect identity: not measured (no comparable identity)\n";
        } else {
            let r = share(self.id_wrong, self.id_compared);
            s += &format!(
                "    incorrect identity: {} of {} updates = {:.4}% (limit {:.2}%) {}\n",
                self.id_wrong,
                self.id_compared,
                r * 100.0,
                WRONG_ID_MAX * 100.0,
                verdict(r <= WRONG_ID_MAX)
            );
        }
        if self.idchg == 0 {
            s += "    identity change delay (R13): none observed\n";
        } else {
            let ok3 = self.idchg_unshown == 0 && self.idchg_max <= ID_DELAY_3NM_S;
            let ok5 = self.idchg_unshown == 0 && self.idchg_max <= ID_DELAY_5NM_S;
            s += &format!(
                "    identity change delay (R13): {} changes, {} never shown, p95 {:.1} max {:.1} s \
                 (limit {ID_DELAY_3NM_S:.0} s at 3 NM {}, {ID_DELAY_5NM_S:.0} s at 5 NM {})\n",
                self.idchg,
                self.idchg_unshown,
                self.idchg_p95,
                self.idchg_max,
                verdict(ok3),
                verdict(ok5)
            );
        }
        s += &self.items.render();
        s += &format!(
            "    own targets: identity swaps {swaps} (target 0) {}, duplicate tracks {duplicates} \
             (target 0) {}",
            verdict(swaps == 0),
            verdict(duplicates == 0)
        );
        s
    }
}

/// The latest row of `ix` at or before `t`.
fn row_at(out: &TrackOutput, ix: &[usize], t: i64) -> Option<usize> {
    let k = ix.partition_point(|&r| out.t_ns.get(r).is_some_and(|&rt| rt <= t));
    ix.get(k.checked_sub(1)?).copied()
}

/// The truth identity of `list` (time order) in force at `t`.
fn ident_at(list: &[TruthIdent], t: i64) -> Option<&TruthIdent> {
    let k = list.partition_point(|i| i.t_ns <= t);
    list.get(k.checked_sub(1)?)
}

/// What [`esassp_of`] reads.
pub(crate) struct Inputs<'a> {
    pub grid: &'a [GridPt],
    pub out: &'a TrackOutput,
    pub keys: &'a BTreeMap<u32, Vec<usize>>,
    pub idents: &'a [TruthIdent],
    pub step_ns: i64,
    /// Tracks alive and never claiming, with their closest approach to any truth, metres.
    pub false_tracks: &'a [(u32, f64)],
    pub span_ns: i64,
    /// The keys claiming each grid point (`GridPt::cl_lo..cl_hi`).
    pub claimants: &'a [u32],
    /// Radar plots matched to truth aircraft; empty when not known.
    pub detections: &'a [Detection],
    /// Scoring times before this are not scored for R2 and R3.
    pub warm_end_ns: i64,
}

/// Radar periods above this are not considered by the cover.
const MAX_PERIOD_NS: i64 = 30_000_000_000;

/// The events of one flight's R2: report times (non-tick rows of the claimants), coasted-inclusive
/// times, and per grid point whether it was updated.
struct Events {
    reports: Vec<i64>,
    with_coasted: Vec<i64>,
    updated: Vec<bool>,
    /// The reports as (time, row), time order.
    rows: Vec<(i64, usize)>,
    /// Times of the reports with a correct altitude (R7, §4.2.8) and a correct identity (R14,
    /// §4.2.12); `id_assessable` is false when the truth has no identity for the flight.
    alt_ok: Vec<i64>,
    id_ok: Vec<i64>,
    id_assessable: bool,
}

/// The rows of every key claiming each point of `pts` in the point's period `(t - step, t]`.
fn claimant_events(i: &Inputs, pts: &[&GridPt]) -> Events {
    let mut ev = Events {
        reports: Vec::new(),
        with_coasted: Vec::new(),
        updated: vec![false; pts.len()],
        rows: Vec::new(),
        alt_ok: Vec::new(),
        id_ok: Vec::new(),
        id_assessable: false,
    };
    for (n, g) in pts.iter().enumerate() {
        if g.t_ns < i.warm_end_ns {
            continue;
        }
        let lo = g.t_ns.saturating_sub(i.step_ns);
        for key in i.claimants.get(g.cl_lo..g.cl_hi).unwrap_or(&[]) {
            let ix = i.keys.get(key).map_or(&[][..], Vec::as_slice);
            let at = |r: usize| i.out.t_ns.get(r).copied().unwrap_or(i64::MAX);
            let a = ix.partition_point(|&r| at(r) <= lo);
            let b = ix.partition_point(|&r| at(r) <= g.t_ns);
            for &r in ix.get(a..b).unwrap_or(&[]) {
                ev.with_coasted.push(at(r));
                if i.out.flags.get(r).is_some_and(|f| f & O_TICK == 0) {
                    ev.reports.push(at(r));
                    ev.rows.push((at(r), r));
                    if let Some(u) = ev.updated.get_mut(n) {
                        *u = true;
                    }
                }
            }
        }
    }
    ev.reports.sort_unstable();
    ev.with_coasted.sort_unstable();
    ev.rows.sort_unstable();
    ev
}

/// Fills the times of the reports with a correct altitude and a correct identity. Altitude:
/// within [`ALT_TOL_FT`] of the reference at the report's time (§4.2.8). Identity: the row's Mode A
/// code equals the truth's in force at the report's time, both present (§4.2.12); the transition
/// period after a change, which §4.2.12 leaves unassessed, is not excluded.
fn correct_times(i: &Inputs, ev: &mut Events, idl: Option<&Vec<TruthIdent>>, fref: &FlightRef) {
    ev.id_assessable = idl.is_some_and(|l| l.iter().any(|t| t.mode_a != NO_IDENT));
    for &(t, r) in &ev.rows {
        let alt = row_alt(i.out, r);
        if let (Some(a), Some(rf)) = (alt, fref.at(t)) {
            if (a - rf.alt_ft).abs() <= ALT_TOL_FT {
                ev.alt_ok.push(t);
            }
        }
        let mode = i.out.ident.get(r).copied().unwrap_or(NO_IDENT);
        let truth = idl.and_then(|l| ident_at(l, t));
        if mode != NO_IDENT && truth.is_some_and(|x| x.mode_a == mode) {
            ev.id_ok.push(t);
        }
    }
}

/// The shortest period of a radar covering the flight at `t` (a detection of it within one of its
/// periods), from the flight's detections `dets` (time order).
fn cover_period(dets: &[(i64, i64)], t: i64) -> Option<i64> {
    let a = dets.partition_point(|d| d.0 < t.saturating_sub(MAX_PERIOD_NS));
    let b = dets.partition_point(|d| d.0 <= t.saturating_add(MAX_PERIOD_NS));
    dets.get(a..b)
        .unwrap_or(&[])
        .iter()
        .filter(|d| d.1 > 0 && d.0.abs_diff(t) <= d.1.unsigned_abs())
        .map(|d| d.1)
        .min()
}

/// Runs of consecutive covered times of `pts` (scored ones), as `(first, last)` times.
/// A new life segment of the truth (`seg_start`: a hole larger than the scoring step) starts a new
/// run.
fn cover_runs(pts: &[&GridPt], covered: &[bool]) -> Vec<(i64, i64)> {
    let mut runs: Vec<(i64, i64)> = Vec::new();
    let mut prev_covered = false;
    for (g, &c) in pts.iter().zip(covered) {
        if !c {
            prev_covered = false;
            continue;
        }
        match runs.last_mut() {
            Some(r) if prev_covered && !g.seg_start => r.1 = g.t_ns,
            _ => runs.push((g.t_ns, g.t_ns)),
        }
        prev_covered = true;
    }
    runs
}

/// Portions of `mi` ns centred on `t0` (portion `j` is `[t0 - mi/2 + j mi, + mi)`) entirely inside
/// a run, and those holding an event of `events` (time order). Events on a boundary belong to the
/// portion that starts there.
fn count_portions(runs: &[(i64, i64)], events: &[i64], t0: i64, mi: i64) -> (u64, u64) {
    let base = t0.saturating_sub(mi / 2);
    let (mut nt, mut nr) = (0u64, 0u64);
    for &(ts, te) in runs {
        let jlo = -i64::div_euclid(base.saturating_sub(ts), mi);
        let jhi = i64::div_euclid(te.saturating_sub(base), mi) - 1;
        if jhi < jlo {
            continue;
        }
        nt += (jhi - jlo + 1) as u64;
        let start = base.saturating_add(jlo.saturating_mul(mi));
        let end = base.saturating_add((jhi + 1).saturating_mul(mi));
        let a = events.partition_point(|&x| x < start);
        let mut last = i64::MIN;
        for &x in events.get(a..).unwrap_or(&[]) {
            if x >= end {
                break;
            }
            let j = i64::div_euclid(x.saturating_sub(base), mi);
            if j != last {
                nr += 1;
                last = j;
            }
        }
    }
    (nt, nr)
}

/// PU of a flight from its portions (Eq. 1 and 2), or `None` with no portion.
fn pu_of(nt: u64, nr: u64) -> Option<f64> {
    if nt == 0 {
        None
    } else if nt < PU_SHORT_PORTIONS {
        Some(oa_math::max_f64(
            0.0,
            1.0 - (nt - nr.min(nt)) as f64 / PU_SHORT_PORTIONS as f64,
        ))
    } else {
        Some(nr as f64 / nt as f64)
    }
}

/// What one flight adds to one service's R2.
struct FlightPu {
    nt: u64,
    nr: u64,
    pu: Option<f64>,
    coasted: Option<f64>,
    ceiling: Option<f64>,
    /// Portions with a correct altitude and with a correct identity (§4.2.2.1.2).
    nc_alt: u64,
    nc_id: u64,
}

/// R2 of one flight for the measurement interval `mi`; `covered` per scored point.
fn flight_pu(runs: &[(i64, i64)], ev: &Events, dets: &[i64], mi: i64) -> FlightPu {
    let t0 = ev
        .reports
        .iter()
        .copied()
        .find(|&x| runs.iter().any(|r| x >= r.0 && x <= r.1))
        .or_else(|| runs.first().map(|r| r.0))
        .unwrap_or(0);
    let (nt, nr) = count_portions(runs, &ev.reports, t0, mi);
    let (_, nc) = count_portions(runs, &ev.with_coasted, t0, mi);
    let (_, nd) = count_portions(runs, dets, t0, mi);
    let (_, nc_alt) = count_portions(runs, &ev.alt_ok, t0, mi);
    let (_, nc_id) = count_portions(runs, &ev.id_ok, t0, mi);
    FlightPu {
        nc_alt,
        nc_id,
        nt,
        nr,
        pu: pu_of(nt, nr),
        coasted: pu_of(nt, nc),
        ceiling: pu_of(nt, nd),
    }
}

/// R2 of every flight, one service.
#[derive(Default)]
struct ServiceAcc {
    pus: Vec<f64>,
    coasted: Vec<f64>,
    ceiling: Vec<f64>,
    short: u64,
    nt: u64,
    nr: u64,
    outside: BTreeMap<i64, u64>,
    outside_none: u64,
    alt: PucAcc,
    id: PucAcc,
}

/// PUC of every flight for one data item (§4.2.2.1.2): Eq. 4 and 5 with NR as the denominator.
#[derive(Default)]
struct PucAcc {
    pus: Vec<f64>,
    nr: u64,
    nc: u64,
}

impl PucAcc {
    fn add(&mut self, nr: u64, nc: u64) {
        if let Some(pu) = pu_of(nr, nc.min(nr)) {
            self.pus.push(pu);
            self.nr += nr;
            self.nc += nc.min(nr);
        }
    }

    /// `above`: the per-flight level a flight must be at or above to be counted as meeting.
    fn finish(self, above: f64) -> Puc {
        Puc {
            flights: self.pus.len() as u64,
            nr: self.nr,
            nc: self.nc,
            pu_min: if self.pus.is_empty() {
                0.0
            } else {
                self.pus
                    .iter()
                    .copied()
                    .fold(f64::INFINITY, oa_math::min_f64)
            },
            meeting: self.pus.iter().filter(|&&u| u >= above - 1e-9).count() as u64,
        }
    }
}

impl ServiceAcc {
    fn finish(self, mi: i64, cover_known: bool) -> PuService {
        let meeting = |v: &[f64]| {
            share(
                v.iter().filter(|&&u| u >= PU_MIN - 1e-9).count() as u64,
                v.len() as u64,
            )
        };
        let mut v = PuService {
            mi_s: mi as f64 / 1e9,
            flights: self.pus.len() as u64,
            short_flights: self.short,
            nt: self.nt,
            nr: self.nr,
            // Compared with a margin for the division's rounding (0.97 is not exact in binary).
            meeting: meeting(&self.pus),
            coasted_meeting: meeting(&self.coasted),
            ceiling_meeting: if cover_known {
                meeting(&self.ceiling)
            } else {
                0.0
            },
            outside_none: self.outside_none,
            ..PuService::default()
        };
        v.pu_min = self
            .pus
            .iter()
            .copied()
            .fold(f64::INFINITY, oa_math::min_f64);
        if self.pus.is_empty() {
            v.pu_min = 0.0;
        }
        for (n, (p, c)) in self.outside.into_iter().enumerate() {
            match v.outside_slower.get_mut(n) {
                Some(slot) => *slot = (p, c),
                None => v.outside_other += c,
            }
        }
        v
    }
}

/// Adds one flight's R2 to each service's tally, with the outside-cover counts.
fn flight_services(
    i: &Inputs,
    pts: &[&GridPt],
    ev: &Events,
    dets: &[(i64, i64)],
    acc: &mut [ServiceAcc; 2],
) {
    let scored: Vec<&GridPt> = pts
        .iter()
        .copied()
        .filter(|g| g.t_ns >= i.warm_end_ns)
        .collect();
    let det_times: Vec<i64> = dets.iter().map(|d| d.0).collect();
    for ((_, mi), a) in SERVICES.iter().zip(acc.iter_mut()) {
        let mut covered = Vec::with_capacity(scored.len());
        for g in &scored {
            let p = if i.detections.is_empty() {
                Some(0)
            } else {
                cover_period(dets, g.t_ns)
            };
            let ok = p.is_some_and(|p| p <= *mi);
            if !ok {
                match p {
                    Some(p) => *a.outside.entry(round_period(p)).or_insert(0) += 1,
                    None => a.outside_none += 1,
                }
            }
            covered.push(ok);
        }
        let runs = cover_runs(&scored, &covered);
        let f = flight_pu(&runs, ev, &det_times, *mi);
        a.nt += f.nt;
        a.nr += f.nr;
        if let (Some(pu), Some(c), Some(d)) = (f.pu, f.coasted, f.ceiling) {
            a.pus.push(pu);
            a.coasted.push(c);
            a.ceiling.push(d);
            a.short += u64::from(f.nt < PU_SHORT_PORTIONS);
            if ev.id_assessable {
                a.id.add(f.nr, f.nc_id);
            }
            a.alt.add(f.nr, f.nc_alt);
        }
    }
}

/// A period rounded to 0.1 s, so radars of one rotation rate list once.
fn round_period(p: i64) -> i64 {
    i64::div_euclid(p + 50_000_000, 100_000_000) * 100_000_000
}

/// R20: the false tracks of the run, split by reports and by the distance of their closest approach.
fn count_false_tracks(i: &Inputs, e: &mut Esassp) {
    for &(key, near) in i.false_tracks {
        let ix = i.keys.get(&key).map_or(&[][..], Vec::as_slice);
        let reports = ix
            .iter()
            .filter(|&&r| i.out.flags.get(r).is_some_and(|f| f & O_TICK == 0))
            .count();
        if reports < MIN_REPORTS {
            e.false_short += 1;
        } else if near <= VICINITY_3NM_M {
            e.false_near_3nm += 1;
            e.false_near_5nm += u64::from(near <= VICINITY_5NM_M);
        } else {
            e.false_away += 1;
        }
    }
}

/// R6 over the whole run: at each scoring time, the latest report of each tracked aircraft.
fn proximity_rms(i: &Inputs) -> ([Rms; 2], u64) {
    let mut prox = [SumSq::default(); 2];
    let mut examined = 0;
    for group in i.grid.chunk_by(|a, b| a.t_ns == b.t_ns) {
        let rows: Vec<(f64, f64, i64)> = group
            .iter()
            .filter_map(|g| {
                let ix = g.key.and_then(|k| i.keys.get(&k))?;
                let t = rows_in(i.out, ix, g.t_ns.saturating_sub(i.step_ns), g.t_ns)
                    .filter_map(|r| i.out.t_ns.get(r).copied())
                    .max()?;
                Some((g.lat_deg, g.lon_deg, t))
            })
            .collect();
        examined += proximity(&rows, &mut prox);
    }
    let [a, b] = prox;
    ([a.rms(), b.rms()], examined)
}

/// The ESASSP block of a run.
pub(crate) fn esassp_of(i: &Inputs) -> Esassp {
    let mut e = Esassp {
        period_s: i.step_ns as f64 / 1e9,
        hours: i.span_ns as f64 / 3.6e12,
        ..Esassp::default()
    };
    let mut flights: BTreeMap<u32, Vec<&GridPt>> = BTreeMap::new();
    for g in i.grid {
        flights.entry(g.id).or_default().push(g);
    }
    let mut idl: BTreeMap<u32, Vec<TruthIdent>> = BTreeMap::new();
    for t in i.idents {
        idl.entry(t.id).or_default().push(*t);
    }
    for v in idl.values_mut() {
        v.sort_by_key(|t| t.t_ns);
    }
    let mut rms = Vec::new();
    let mut delays = Vec::new();
    e.cover_known = !i.detections.is_empty();
    let mut dets: BTreeMap<u32, Vec<(i64, i64)>> = BTreeMap::new();
    for d in i.detections {
        dets.entry(d.id).or_default().push((d.t_ns, d.period_ns));
    }
    for v in dets.values_mut() {
        v.sort_unstable();
    }
    let mut acc: [ServiceAcc; 2] = Default::default();
    let mut row_acc = crate::core::esassp_data::RowAcc::default();
    let gap_ns = LONG_GAP_PERIODS.saturating_mul(i.step_ns);
    for (id, pts) in &flights {
        let (mut sq, mut n_tracked) = (0.0f64, 0u64);
        let mut last_upd: Option<i64> = None;
        let fref = FlightRef::new(pts);
        let mut ev = claimant_events(i, pts);
        correct_times(i, &mut ev, idl.get(id), &fref);
        flight_rows(i.out, i.keys, pts, &fref, i.step_ns, &mut row_acc);
        flight_corr(pts, &fref, &mut e.items.corr);
        flight_services(
            i,
            pts,
            &ev,
            dets.get(id).map_or(&[][..], Vec::as_slice),
            &mut acc,
        );
        for (n, g) in pts.iter().enumerate() {
            if g.seg_start {
                last_upd = None;
            }
            let Some(key) = g.key else { continue };
            n_tracked += 1;
            sq += g.dist_m * g.dist_m;
            let ix = i.keys.get(&key).map_or(&[][..], Vec::as_slice);
            if g.t_ns >= i.warm_end_ns && ev.updated.get(n).copied().unwrap_or(false) {
                if let Some(l) = last_upd {
                    e.gap_positions += 1;
                    e.gap_long += u64::from(g.t_ns.saturating_sub(l) > gap_ns);
                }
                last_upd = Some(g.t_ns);
            }
            // Identity of the update.
            let Some(r) = row_at(i.out, ix, g.t_ns) else {
                continue;
            };
            let Some(t) = idl.get(id).and_then(|l| ident_at(l, g.t_ns)) else {
                continue;
            };
            let mode = i.out.ident.get(r).copied().unwrap_or(NO_IDENT);
            let flags = i.out.flags.get(r).copied().unwrap_or(0);
            let (mut cmp, mut bad) = (false, false);
            if mode != NO_IDENT && t.mode_a != NO_IDENT {
                cmp = true;
                bad |= mode != t.mode_a;
            }
            if key < RADAR_KEY_BASE && flags & O_IDENTITY_UNCONFIRMED == 0 && t.addr != NO_ADDR {
                cmp = true;
                bad |= key != t.addr;
            }
            e.id_compared += u64::from(cmp);
            e.id_wrong += u64::from(cmp && bad);
        }
        if n_tracked > 0 {
            rms.push(oa_ieee::sqrt(sq / n_tracked as f64));
        }
        // Identity changes of this flight.
        if let Some(l) = idl.get(id) {
            for k in 1..l.len() {
                let (Some(a), Some(b)) = (l.get(k - 1), l.get(k)) else {
                    continue;
                };
                let nxt = l.get(k + 1);
                if a.mode_a == NO_IDENT || b.mode_a == NO_IDENT || a.mode_a == b.mode_a {
                    continue;
                }
                e.idchg += 1;
                let until = nxt.map_or(i64::MAX, |x| x.t_ns);
                let mut shown = None;
                for g in pts.iter().filter(|g| g.t_ns >= b.t_ns && g.t_ns < until) {
                    let Some(ix) = g.key.and_then(|k| i.keys.get(&k)) else {
                        continue;
                    };
                    let first = ix.iter().copied().find(|&r| {
                        i.out
                            .t_ns
                            .get(r)
                            .is_some_and(|&rt| rt >= b.t_ns && rt <= g.t_ns)
                            && i.out.ident.get(r) == Some(&b.mode_a)
                    });
                    if let Some(rt) = first.and_then(|r| i.out.t_ns.get(r)) {
                        shown = Some(rt.saturating_sub(b.t_ns) as f64 / 1e9);
                        break;
                    }
                }
                match shown {
                    Some(d) => delays.push(d),
                    None => e.idchg_unshown += 1,
                }
            }
        }
    }
    e.rms_flights = rms.len() as u64;
    for (k, lim) in RMS_LIMITS_M.iter().enumerate() {
        let n = rms.iter().filter(|&&r| r <= *lim).count() as u64;
        if let Some(w) = e.rms_within.get_mut(k) {
            *w = share(n, e.rms_flights);
        }
    }
    e.rms_max = rms.iter().copied().fold(0.0, oa_math::max_f64);
    let p = percentiles(rms);
    (e.rms_p50, e.rms_p95) = (p.p50, p.p95);
    row_acc.finish(&mut e.items);
    (e.items.prox, e.items.prox_pairs) = proximity_rms(i);
    for (k, ((_, mi), mut a)) in SERVICES.iter().zip(acc).enumerate() {
        if let Some(v) = e.items.puc_alt.get_mut(k) {
            *v = std::mem::take(&mut a.alt).finish(PUC_ALT_MIN);
        }
        if let Some(v) = e.items.puc_id.get_mut(k) {
            *v = std::mem::take(&mut a.id).finish(PUC_ID_MIN);
        }
        if let Some(v) = e.pu.get_mut(k) {
            *v = a.finish(*mi, e.cover_known);
        }
    }
    e.idchg_max = delays.iter().copied().fold(0.0, oa_math::max_f64);
    e.idchg_p95 = percentiles(delays).p95;
    count_false_tracks(i, &mut e);
    e
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    #[test]
    fn a_flight_exactly_at_the_level_meets_it() {
        let mut a = PucAcc::default();
        a.add(100, 98);
        a.add(100, 97);
        a.add(100, 100);
        let p = a.finish(0.98);
        assert_eq!((p.flights, p.nr, p.nc, p.meeting), (3, 300, 295, 2));
        assert!((p.pu_min - 0.97).abs() < 1e-12);
    }
}
