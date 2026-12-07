//! Renaming a track's key in the terrain warning state. Core (pure).
//!
//! The tracker gives an aircraft another key when a radar-only track takes the address its ADS-B
//! reports carry, or ends into the address track of the same aircraft. An open alert goes on under
//! the new key from its own first cycle, or the track would have two alerts for a cycle and its
//! start would be lost.

use crate::state::MsawState;
use crate::types::{Alert, END_CLEAR};

/// What [`msaw_rename_key`] did. Plain counts. A7.2: cold struct, size guard waived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MsawRenamed {
    /// Open alerts that named the old key and now name the new one (before any merge).
    pub alerts: u32,
    /// Of them, tracks that already had an alert under the new key: one is kept, the one with the
    /// earlier start, with the worst of both (see [`merge_alerts`]).
    pub merged: u32,
}

/// Gives the open alert of the key `old` to the key `new`, keeping its start, peak and counts, and
/// keeps the open alerts in address order. Where the new key already had an alert, one stands with
/// the worst of both ([`merge_alerts`]). Nothing happens when the keys are equal or the new key is
/// zero. The planned tracks and sample points are made again every cycle and hold no key between
/// them. A terrain alert is one track's, so there is no alert between two keys to end.
pub fn msaw_rename_key(st: &mut MsawState, old: u32, new: u32) -> MsawRenamed {
    let mut out = MsawRenamed::default();
    if old == new || new == 0 {
        return out;
    }
    let Some(at) = st.open.iter().position(|a| a.addr == old) else {
        return out;
    };
    let mut renamed = st.open.remove(at);
    renamed.addr = new;
    out.alerts = 1;
    match st.open.iter_mut().find(|a| a.addr == new) {
        Some(standing) => {
            *standing = merge_alerts(standing, &renamed, old, new);
            out.merged = 1;
        }
        None => st.open.push(renamed),
    }
    // Address order, the earlier start first.
    st.open.sort_unstable_by_key(|a| (a.addr, a.start_ns));
    out
}

/// Joins two alerts of one track into the one that stands. Each field takes the worst of both.
///
/// - The alert with the earlier start is the base: `start_ns`, the position, altitude, rate,
///   speed, velocity and ground track of the first cycle. With equal starts the alert of the
///   smaller original key wins: the old key's if `old < new`, else the one the new key had.
/// - `end_ns` is the later; `flags` the union; `cycles` the larger; `peak` the higher grade;
///   `caution_ns` and `warning_ns` the earlier of those that are set; `ttv_min_s` the smaller.
/// - `worst_margin_ft` is the smaller; the rest of the worst point (`worst_floor_ft`,
///   `worst_kind`, its position, radius, sample index, cycle time, flags, corridor kinds and
///   `r95_m`) is that of the alert with the smaller margin (the base if equal).
/// - A held-open lost-protection state (`end_reason` other than [`END_CLEAR`]) is kept if either
///   alert has it; with both, the reason of the later `protect_ns` (the base's if equal), and
///   `protect_ns` is the later.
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
    out.cycles = first.cycles.max(second.cycles);
    out.peak = first.peak.max(second.peak);
    out.caution_ns = earlier(first.caution_ns, second.caution_ns);
    out.warning_ns = earlier(first.warning_ns, second.warning_ns);
    out.ttv_min_s = oa_math::min_f32(first.ttv_min_s, second.ttv_min_s);
    if second.worst_margin_ft < first.worst_margin_ft {
        out.worst_margin_ft = second.worst_margin_ft;
        out.worst_floor_ft = second.worst_floor_ft;
        out.worst_kind = second.worst_kind;
        out.worst_lat_e7 = second.worst_lat_e7;
        out.worst_lon_e7 = second.worst_lon_e7;
        out.worst_radius_m = second.worst_radius_m;
        out.worst_k = second.worst_k;
        out.worst_ns = second.worst_ns;
        out.worst_flags = second.worst_flags;
        out.worst_kinds = second.worst_kinds;
        out.r95_m = second.r95_m;
    }
    // A held-open state is kept if either alert has it; with both, the later protection time's.
    let held = if first.end_reason == END_CLEAR
        || (second.end_reason != END_CLEAR && second.protect_ns > first.protect_ns)
    {
        second
    } else {
        first
    };
    out.end_reason = held.end_reason;
    out.protect_ns = first.protect_ns.max(second.protect_ns);
    out
}

/// The earlier of two optional times; the one that is set if only one is.
fn earlier(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod merge_tests {
    use super::merge_alerts;
    use crate::types::{
        Alert, FloorKind, Grade, END_CLEAR, END_LOST_ALTITUDE_MISSING, END_LOST_ALTITUDE_STALE,
    };

    const S: i64 = 1_000_000_000;

    /// An alert of `addr` from `start` s to `end` s, every figure a round value.
    fn synth(addr: u32, start: i64, end: i64) -> Alert {
        Alert {
            addr,
            start_ns: start * S,
            end_ns: end * S,
            caution_ns: Some(start * S),
            warning_ns: None,
            peak: Grade::Caution,
            lat_e7: 415_000_000,
            lon_e7: -880_000_000,
            alt_ft: 6_000.0,
            vrate_fpm: -500.0,
            speed_mps: 100.0,
            worst_margin_ft: 300.0,
            worst_floor_ft: 5_500,
            worst_kind: FloorKind::Terrain,
            worst_lat_e7: 415_000_100,
            worst_lon_e7: -880_000_100,
            worst_radius_m: 50.0,
            worst_k: 4,
            worst_ns: start * S,
            worst_flags: 1,
            r95_m: 60.0,
            vel_east_mps: 10.0,
            vel_north_mps: 20.0,
            ttv_min_s: 40.0,
            track_deg: 90,
            worst_kinds: 1,
            cycles: 5,
            flags: 2,
            end_reason: END_CLEAR,
            protect_ns: 0,
        }
    }

    /// The worse alert, every worst figure distinct from `synth`'s.
    fn worse(addr: u32, start: i64, end: i64) -> Alert {
        Alert {
            peak: Grade::Warning,
            warning_ns: Some(start * S + 1),
            worst_margin_ft: -200.0,
            worst_floor_ft: 6_100,
            worst_kind: FloorKind::Obstacle,
            worst_lat_e7: 416_000_000,
            worst_lon_e7: -881_000_000,
            worst_radius_m: 70.0,
            worst_k: 9,
            worst_ns: end * S,
            worst_flags: 4,
            r95_m: 90.0,
            ttv_min_s: 0.0,
            worst_kinds: 3,
            cycles: 8,
            flags: 8,
            ..synth(addr, start, end)
        }
    }

    // The earlier-start alert has the later end and the milder figures; the later alert has the
    // worse margin, floor, peak, hold and time to violation.
    // REQ: OA-MSAW-207
    #[test]
    fn a_joined_alert_has_the_worst_of_both_the_earlier_start_and_the_later_end() {
        for (old, new) in [(5, 9), (9, 5)] {
            for earlier_is_old in [true, false] {
                let mut mild = synth(0, 1, 9);
                mild.vrate_fpm = -111.0;
                let mut bad = worse(0, 2, 5);
                bad.vrate_fpm = -999.0;
                let (a, b) = if earlier_is_old {
                    (mild, bad)
                } else {
                    (bad, mild)
                };
                let (renamed, standing) = (Alert { addr: new, ..a }, Alert { addr: new, ..b });
                let kept = merge_alerts(&standing, &renamed, old, new);
                let label = format!("{old}->{new}, earlier is old {earlier_is_old}");
                assert_eq!(kept.addr, new, "{label}");
                assert_eq!((kept.start_ns, kept.end_ns), (S, 9 * S), "{label}");
                // First-cycle figures: the earlier alert's.
                assert_eq!(kept.vrate_fpm, -111.0, "{label}");
                assert_eq!(kept.caution_ns, Some(S), "{label}");
                // The worst point: the worse alert's, whole.
                assert_eq!(kept.worst_margin_ft, -200.0, "{label}");
                assert_eq!(kept.worst_floor_ft, 6_100, "{label}");
                assert_eq!(kept.worst_kind, FloorKind::Obstacle, "{label}");
                assert_eq!(
                    (kept.worst_lat_e7, kept.worst_lon_e7, kept.worst_radius_m),
                    (416_000_000, -881_000_000, 70.0),
                    "{label}"
                );
                assert_eq!((kept.worst_k, kept.worst_ns), (9, 5 * S), "{label}");
                assert_eq!((kept.worst_flags, kept.worst_kinds), (4, 3), "{label}");
                assert_eq!(kept.r95_m, 90.0, "{label}");
                // The smallest time to violation, the largest count, the higher grade, the union.
                assert_eq!(kept.ttv_min_s, 0.0, "{label}");
                assert_eq!(kept.cycles, 8, "{label}");
                assert_eq!(kept.peak, Grade::Warning, "{label}");
                assert_eq!(kept.warning_ns, Some(2 * S + 1), "{label}");
                assert_eq!(kept.flags, 2 | 8, "{label}");
            }
        }
    }

    // Each comparison on both sides.
    // REQ: OA-MSAW-207
    #[test]
    fn each_field_of_a_joined_alert_takes_the_worse_on_either_side() {
        let merge = |a: Alert, b: Alert| merge_alerts(&b, &a, 5, 9);
        // Margin: the smaller; equal margins keep the base (the earlier start) worst point.
        for (ma, mb) in [(10.0f32, 20.0f32), (20.0, 10.0), (15.0, 15.0)] {
            let mut a = synth(9, 1, 3);
            a.worst_margin_ft = ma;
            a.worst_floor_ft = 1;
            let mut b = synth(9, 2, 4);
            b.worst_margin_ft = mb;
            b.worst_floor_ft = 2;
            let kept = merge(a, b);
            assert_eq!(kept.worst_margin_ft, ma.min(mb));
            assert_eq!(
                kept.worst_floor_ft,
                if mb < ma { 2 } else { 1 },
                "{ma} {mb}"
            );
        }
        // Time to violation, cycles, end, caution and warning times.
        for (xa, xb) in [(1.0f32, 2.0f32), (2.0, 1.0)] {
            let mut a = synth(9, 1, 3);
            a.ttv_min_s = xa;
            let mut b = synth(9, 2, 4);
            b.ttv_min_s = xb;
            assert_eq!(merge(a, b).ttv_min_s, xa.min(xb));
        }
        for (ca, cb) in [(3u32, 4u32), (4, 3), (4, 4)] {
            let mut a = synth(9, 1, 3);
            a.cycles = ca;
            let mut b = synth(9, 2, 4);
            b.cycles = cb;
            assert_eq!(merge(a, b).cycles, ca.max(cb));
        }
        for (ea, eb) in [(3, 4), (4, 3), (4, 4)] {
            let kept = merge(synth(9, 1, ea), synth(9, 2, eb));
            assert_eq!(kept.end_ns, ea.max(eb) * S);
        }
        for (wa, wb, expect) in [
            (Some(5), Some(7), Some(5)),
            (Some(7), Some(5), Some(5)),
            (Some(5), None, Some(5)),
            (None, Some(7), Some(7)),
            (None, None, None),
        ] {
            let mut a = synth(9, 1, 3);
            a.warning_ns = wa;
            a.caution_ns = wa;
            let mut b = synth(9, 2, 4);
            b.warning_ns = wb;
            b.caution_ns = wb;
            let kept = merge(a, b);
            assert_eq!((kept.warning_ns, kept.caution_ns), (expect, expect));
        }
        // Grade: either side higher.
        for (ga, gb, expect) in [
            (Grade::Caution, Grade::Warning, Grade::Warning),
            (Grade::Warning, Grade::Caution, Grade::Warning),
            (Grade::Caution, Grade::Caution, Grade::Caution),
        ] {
            let mut a = synth(9, 1, 3);
            a.peak = ga;
            let mut b = synth(9, 2, 4);
            b.peak = gb;
            assert_eq!(merge(a, b).peak, expect);
        }
    }

    // Equal starts: the alert of the smaller original key stands (the old key's if it is the
    // smaller). The first-cycle marker is the speed.
    // REQ: OA-MSAW-207
    #[test]
    fn with_equal_starts_the_alert_of_the_smaller_original_key_stands() {
        for (old, new, expect) in [(5, 9, 1.0f32), (9, 5, 2.0)] {
            let mut renamed = synth(new, 3, 5);
            renamed.speed_mps = 1.0;
            let mut standing = synth(new, 3, 5);
            standing.speed_mps = 2.0;
            let kept = merge_alerts(&standing, &renamed, old, new);
            assert_eq!(kept.speed_mps, expect, "{old}->{new}");
        }
        // One tick earlier wins against the smaller key, whichever alert it is.
        for (old, new) in [(5, 9), (9, 5)] {
            let mut renamed = synth(new, 3, 5);
            renamed.speed_mps = 1.0;
            let mut standing = synth(new, 3, 5);
            standing.start_ns -= 1;
            standing.speed_mps = 2.0;
            let kept = merge_alerts(&standing, &renamed, old, new);
            assert_eq!(
                (kept.speed_mps, kept.start_ns),
                (2.0, 3 * S - 1),
                "{old}->{new}"
            );
        }
    }

    // A held-open lost-protection state is kept if either alert has it; with both, the later
    // protection time and its reason.
    // REQ: OA-MSAW-207
    #[test]
    fn a_held_open_lost_protection_state_is_kept_with_the_later_time() {
        let held = |reason: u8, protect_s: i64| Alert {
            end_reason: reason,
            protect_ns: protect_s * S,
            ..synth(9, 1, 3)
        };
        let clear = synth(9, 2, 4);
        // Either alert held, the other clear: kept, whichever is the earlier.
        for (a, b) in [
            (held(END_LOST_ALTITUDE_STALE, 7), clear),
            (clear, held(END_LOST_ALTITUDE_STALE, 7)),
        ] {
            let kept = merge_alerts(&b, &a, 5, 9);
            assert_eq!(
                (kept.end_reason, kept.protect_ns),
                (END_LOST_ALTITUDE_STALE, 7 * S)
            );
        }
        // The reason follows the held alert, not the protection time alone: a clear alert whose
        // time is later (not a state the cycle writes) does not clear it.
        let late_clear = Alert {
            protect_ns: 9 * S,
            ..clear
        };
        for (a, b) in [
            (held(END_LOST_ALTITUDE_STALE, 7), late_clear),
            (late_clear, held(END_LOST_ALTITUDE_STALE, 7)),
        ] {
            assert_eq!(
                merge_alerts(&b, &a, 5, 9).end_reason,
                END_LOST_ALTITUDE_STALE
            );
        }
        // Neither: clear, with no protection time.
        let kept = merge_alerts(&clear, &synth(9, 1, 3), 5, 9);
        assert_eq!((kept.end_reason, kept.protect_ns), (END_CLEAR, 0));
        // Both, either order and either start: the later protection time and its reason.
        for (stale_at, missing_at) in [(7, 8), (8, 7)] {
            let stale = held(END_LOST_ALTITUDE_STALE, stale_at);
            let missing = Alert {
                start_ns: 2 * S,
                ..held(END_LOST_ALTITUDE_MISSING, missing_at)
            };
            let expect = if stale_at > missing_at {
                END_LOST_ALTITUDE_STALE
            } else {
                END_LOST_ALTITUDE_MISSING
            };
            for (a, b) in [(stale, missing), (missing, stale)] {
                let kept = merge_alerts(&b, &a, 5, 9);
                assert_eq!(kept.end_reason, expect, "{stale_at} {missing_at}");
                assert_eq!(kept.protect_ns, stale_at.max(missing_at) * S);
            }
        }
        // The same protection time: the reason of the alert that stands (the earlier start).
        let stale = held(END_LOST_ALTITUDE_STALE, 7);
        let missing = Alert {
            start_ns: 2 * S,
            ..held(END_LOST_ALTITUDE_MISSING, 7)
        };
        assert_eq!(
            merge_alerts(&missing, &stale, 5, 9).end_reason,
            END_LOST_ALTITUDE_STALE
        );
        assert_eq!(
            merge_alerts(&stale, &missing, 5, 9).end_reason,
            END_LOST_ALTITUDE_STALE
        );
    }
}
