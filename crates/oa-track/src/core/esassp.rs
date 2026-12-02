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
//! * **Frame period.** The expected update period is the scorecard's own scoring step
//!   ([`crate::track_score::ScoreParams::step_ns`], 6 s by default). One scoring time of an
//!   aircraft is one expected period.
//! * **Position RMS per flight (R4).** For each aircraft tracked at least once, the root of the
//!   mean squared horizontal error over the scoring times it is tracked (the scorer's pooled
//!   errors, so gated at the claim gate). The report gives the share of such flights at or below
//!   each limit, and the p50, p95 and maximum of the per-flight RMS. Flights never tracked are not
//!   in it (they are `never_tracked`).
//! * **Probability of update per flight (R2).** Updated periods over expected periods. A period
//!   (the scoring time `t` and the step before it, `(t - step, t]`) is updated when the aircraft's
//!   primary track published a row in it that is not a fixed-rate tick. Limit: at least 97% per
//!   flight; the pass needs every flight to meet it (R22: a flight below it is investigated). The
//!   data-age condition of R2 is not applied.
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

use crate::core::track_score::percentiles;
use crate::core::types::{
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

/// One truth aircraft at one scoring time. Plain data (A1).
#[derive(Debug, Clone, Copy)]
pub(crate) struct GridPt {
    pub id: u32,
    pub t_ns: i64,
    /// Primary track key, when the aircraft is tracked.
    pub key: Option<u32>,
    /// Horizontal error of that track, metres.
    pub dist_m: f64,
    /// First sample of a life segment of the aircraft.
    pub seg_start: bool,
}

/// The ESASSP metrics of one run. Plain data (A1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Esassp {
    /// Expected update period, seconds.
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
    /// Flights with at least one expected period.
    pub pu_flights: u64,
    pub pu_min: f64,
    /// Share of flights at or above [`PU_MIN`].
    pub pu_meeting: f64,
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
             expected update period {:.0} s (the scoring step), span {:.4} h\n",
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
        s += &format!(
            "    probability of update per flight (R2), {} flights: lowest {:.2}%, \
             {:.1}% of flights at or above {:.0}% (limit all flights) {}\n",
            self.pu_flights,
            self.pu_min * 100.0,
            self.pu_meeting * 100.0,
            PU_MIN * 100.0,
            verdict(self.pu_flights == 0 || self.pu_meeting >= 1.0)
        );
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
        s += &format!(
            "    own targets: identity swaps {swaps} (target 0) {}, duplicate tracks {duplicates} \
             (target 0) {}",
            verdict(swaps == 0),
            verdict(duplicates == 0)
        );
        s
    }
}

/// Whether `ix` (a key's rows in time order) has a non-tick row in `(lo, hi]`.
fn updated_in(out: &TrackOutput, ix: &[usize], lo: i64, hi: i64) -> bool {
    let at = |r: usize| out.t_ns.get(r).copied().unwrap_or(i64::MAX);
    let a = ix.partition_point(|&r| at(r) <= lo);
    let b = ix.partition_point(|&r| at(r) <= hi);
    ix.get(a..b)
        .unwrap_or(&[])
        .iter()
        .any(|&r| out.flags.get(r).is_some_and(|f| f & O_TICK == 0))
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
    let (mut rms, mut pus) = (Vec::new(), Vec::new());
    let mut delays = Vec::new();
    let gap_ns = LONG_GAP_PERIODS.saturating_mul(i.step_ns);
    for (id, pts) in &flights {
        let (mut sq, mut n_tracked, mut upd) = (0.0f64, 0u64, 0u64);
        let mut last_upd: Option<i64> = None;
        for g in pts {
            if g.seg_start {
                last_upd = None;
            }
            let Some(key) = g.key else { continue };
            n_tracked += 1;
            sq += g.dist_m * g.dist_m;
            let ix = i.keys.get(&key).map_or(&[][..], Vec::as_slice);
            if updated_in(i.out, ix, g.t_ns.saturating_sub(i.step_ns), g.t_ns) {
                upd += 1;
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
        pus.push(upd as f64 / pts.len() as f64);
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
    e.pu_flights = pus.len() as u64;
    e.pu_min = pus.iter().copied().fold(f64::INFINITY, oa_math::min_f64);
    if pus.is_empty() {
        e.pu_min = 0.0;
    }
    // Compared with a margin for the division's rounding (0.97 is not exact in binary).
    e.pu_meeting = share(
        pus.iter().filter(|&&u| u >= PU_MIN - 1e-9).count() as u64,
        e.pu_flights,
    );
    e.idchg_max = delays.iter().copied().fold(0.0, oa_math::max_f64);
    e.idchg_p95 = percentiles(delays).p95;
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
    e
}
