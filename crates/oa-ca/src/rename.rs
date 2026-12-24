//! Renaming a track's key in the conflict alert state. Core (pure).
//!
//! The tracker gives an aircraft another key when a radar-only track takes the address its
//! ADS-B reports carry, or ends into the address track of the same aircraft. The alerts the
//! old key was in must go on under the new key, from their own first cycle, or the pair would
//! be two alerts for a cycle and its start would be lost.

use crate::state::{alert_push, AltRec, CaState};
use crate::types::{Alert, AlertLog, AF_SAME_AIRCRAFT};
use core::cmp::Ordering;

/// What [`ca_rename_key`] did. Plain counts. A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaRenamed {
    /// Open alerts that named the old key and now name the new one (before any merge).
    pub alerts: u32,
    /// Of them, pairs that already had an alert under the new key: one alert is kept, the one
    /// with the earlier start, with the worst of both (see [`merge_alerts`]).
    pub merged: u32,
    /// Alerts between the two keys themselves: one aircraft, not a pair, so the alert ends, into
    /// the alert log with [`AF_SAME_AIRCRAFT`].
    pub self_pairs: u32,
    /// Altitude records (the memory of a lost altitude) moved to the new key.
    pub altitudes: u32,
}

/// Gives the alerts and altitude records of the key `old` to the key `new`. Each alert keeps its
/// start, peak and counts; its pair is put in order again (`addr_a < addr_b`), which the rename
/// reverses when the old key was the larger. Where the new key already had an alert with the same
/// partner, one alert stands with the worst of both ([`merge_alerts`]). An alert between `old` and
/// `new` is one aircraft: it ends as a normal close, pushed into `log` with [`AF_SAME_AIRCRAFT`]
/// and counted in the totals as closed (and as dropped when the log is full, in `log.overflow`).
/// Where the new key already had an altitude record it stands and the old one is dropped. Nothing
/// happens when the keys are equal or the new key is zero.
pub fn ca_rename_key(st: &mut CaState, log: &mut AlertLog, old: u32, new: u32) -> CaRenamed {
    let mut out = CaRenamed::default();
    if old == new || new == 0 {
        return out;
    }
    // From the last alert back, so that removing one leaves the indices still to visit as they are.
    for at in (0..st.open.len()).rev() {
        let Some(alert) = st.open.get(at).copied() else {
            continue;
        };
        if alert.addr_a != old && alert.addr_b != old {
            continue;
        }
        out.alerts += 1;
        let partner = if alert.addr_a == old {
            alert.addr_b
        } else {
            alert.addr_a
        };
        if partner == new {
            let mut ended = st.open.remove(at);
            ended.flags |= AF_SAME_AIRCRAFT;
            close_same_aircraft(st, log, &ended);
            out.self_pairs += 1;
            continue;
        }
        let pair = (partner.min(new), partner.max(new));
        let renamed = Alert {
            addr_a: pair.0,
            addr_b: pair.1,
            ..alert
        };
        let standing = st.open.iter().position(|o| (o.addr_a, o.addr_b) == pair);
        match standing.and_then(|j| st.open.get_mut(j)) {
            Some(slot) => {
                *slot = merge_alerts(slot, &renamed, old, new);
                st.open.remove(at);
                out.merged += 1;
            }
            None => {
                if let Some(slot) = st.open.get_mut(at) {
                    *slot = renamed;
                }
            }
        }
    }
    // Pair order, then the earlier start first.
    st.open
        .sort_unstable_by_key(|a| (a.addr_a, a.addr_b, a.start_ns));
    let had_new = st.alt_prev.iter().any(|rec| rec.addr == new);
    if had_new {
        st.alt_prev.retain(|rec: &AltRec| rec.addr != old);
    } else {
        for rec in st.alt_prev.iter_mut().filter(|rec| rec.addr == old) {
            rec.addr = new;
            out.altitudes += 1;
        }
        st.alt_prev.sort_unstable_by_key(|rec| rec.addr);
    }
    out
}

/// Writes the close of an alert that lay between the two keys of one aircraft, as the cycle
/// writes any close: into the log (or counted dropped there), and in the totals.
fn close_same_aircraft(st: &mut CaState, log: &mut AlertLog, ended: &Alert) {
    let mut overflowed = st.totals.count_overflow;
    let mut bump = |total: &mut u64| match total.checked_add(1) {
        Some(value) => *total = value,
        None => {
            *total = u64::MAX;
            overflowed = true;
        }
    };
    bump(&mut st.totals.closed);
    if !alert_push(log, ended) {
        bump(&mut st.totals.alerts_dropped);
    }
    st.totals.count_overflow = overflowed;
}

/// `b` is a more urgent peak than `a`: the smaller time to loss, then the smaller predicted
/// horizontal miss, then the earlier peak cycle (the cycle's own order of peaks).
fn worse_peak(b: &Alert, a: &Alert) -> bool {
    match oa_math::cmp_canon_f32(b.ttl_peak_s, a.ttl_peak_s) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => match oa_math::cmp_canon_f32(b.h_miss_peak_m, a.h_miss_peak_m) {
            Ordering::Less => true,
            Ordering::Greater => false,
            Ordering::Equal => b.peak_ns < a.peak_ns,
        },
    }
}

/// Joins two alerts of one pair into the one that stands: `standing`, which the new key had, and
/// `renamed`, the old key's alert already given the new pair. Each field takes the worst of both.
///
/// - The alert with the earlier start is the base (`start_ns`, `ttl_first_s`, the pair). With equal
///   starts the alert of the smaller original key wins: the old key's if `old < new`, else the
///   standing one.
/// - `end_ns` is the later; `flags` and `ground_either` are the union.
/// - `min_h_miss_m` and `min_v_miss_ft` are the smaller (a NaN, no altitude, yields to a number).
/// - The peak (`peak_ns`, `ttl_peak_s`, the miss and separation at the peak, the effective limits,
///   the altitude and the position) is that of the alert with the more urgent peak (smaller
///   `ttl_peak_s`, then smaller `h_miss_peak_m`, then earlier `peak_ns`; the base if all equal).
/// - `later_ds` is the smaller: lost by the minima of now as late as either was.
/// - `area_shown` is the larger: an alert an area has let go is not hidden sooner for the merge.
/// - The three tick counts mean cycles of the alert. Two alerts of one pair that were open in
///   the same cycle (their spans share a cycle: the later start is not after the earlier end)
///   counted those cycles twice, so the larger of each count stands; alerts whose spans are
///   apart count different cycles, so the counts are summed (saturating).
fn merge_alerts(standing: &Alert, renamed: &Alert, old: u32, new: u32) -> Alert {
    let renamed_first = renamed.start_ns < standing.start_ns
        || (renamed.start_ns == standing.start_ns && old == old.min(new));
    let (first, second) = if renamed_first {
        (renamed, standing)
    } else {
        (standing, renamed)
    };
    let mut out = *first;
    out.end_ns = first.end_ns.max(second.end_ns);
    out.flags = first.flags | second.flags;
    out.ground_either = first.ground_either | second.ground_either;
    out.later_ds = first.later_ds.min(second.later_ds);
    // The later second out of every area, so the alert stays shown as long as either would.
    out.area_shown = first.area_shown.max(second.area_shown);
    out.min_h_miss_m = oa_math::min_f32(first.min_h_miss_m, second.min_h_miss_m);
    out.min_v_miss_ft = oa_math::min_f32(first.min_v_miss_ft, second.min_v_miss_ft);
    let peak = if worse_peak(second, first) {
        second
    } else {
        first
    };
    out.peak_ns = peak.peak_ns;
    out.ttl_peak_s = peak.ttl_peak_s;
    out.h_now_peak_m = peak.h_now_peak_m;
    out.h_miss_peak_m = peak.h_miss_peak_m;
    out.h_eff_m = peak.h_eff_m;
    out.v_eff_ft = peak.v_eff_ft;
    out.alt_ft = peak.alt_ft;
    out.lat_e7 = peak.lat_e7;
    out.lon_e7 = peak.lon_e7;
    let same_cycles = second.start_ns <= first.end_ns;
    let count = |a: u32, b: u32| {
        if same_cycles {
            a.max(b)
        } else {
            a.saturating_add(b)
        }
    };
    out.ticks_conflict = count(first.ticks_conflict, second.ticks_conflict);
    out.ticks_current = count(first.ticks_current, second.ticks_current);
    out.ticks_unevaluated = count(first.ticks_unevaluated, second.ticks_unevaluated);
    out
}
