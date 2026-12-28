//! The velocity shown of a track: whether it is known (OA-TRK-453), and that of a coast
//! (OA-TRK-493).

use super::{blank_measurement, col, load, lookup, ring_ix, ring_len, Tracker, FREE};
use crate::filter::{held_difference_bound, is_held, velocity_after};
use crate::params::{
    COAST_TURN_HOLD_NS, HELD_VELOCITY_LEAST_MPS, VELOCITY_KNOWN_REPORTS, VELOCITY_KNOWN_SPAN_NS,
};
use crate::types::{Measurement, M_HAS_VEL, M_VEL_UNUSED};

/// `m` as the ring keeps it: marked when it carries a velocity that was not used.
pub(super) fn as_kept(m: &Measurement, velocity_used: bool) -> Measurement {
    let mut kept = *m;
    kept.flags &= !M_VEL_UNUSED;
    if !velocity_used {
        kept.flags |= M_VEL_UNUSED;
    }
    kept
}

/// The track's own expected update interval, or the configured one.
fn expected_ns(t: &Tracker, slot: usize) -> i64 {
    let own = col(&t.expected_ns, slot, 0);
    if own > 0 {
        own
    } else {
        t.cfg.expected_interval_ns
    }
}

/// The velocity to show (east and north, m/s) for the track of `key` in a row of the time `at_ns`
/// where it is not the row's own: that of the forecast no further past the filter's newest update
/// than a report is due, since no report says that a turn goes on beyond it (OA-TRK-493). `None`
/// where the row's own is shown. The rows, and so the alerts that read them, keep theirs.
pub fn tracker_shown_velocity(t: &Tracker, key: u32, at_ns: i64) -> Option<(f32, f32)> {
    let slot = lookup(t, key).filter(|&slot| col(&t.state, slot, FREE) != FREE)?;
    let f = t.cur.get(slot)?;
    let hold_ns = i64::max(COAST_TURN_HOLD_NS, expected_ns(t, slot));
    if f.t_ns.saturating_add(hold_ns) >= at_ns {
        return None;
    }
    // The margin covers the rounding of the two velocities to what a row states.
    let most = held_difference_bound(f, hold_ns, at_ns.saturating_sub(f.t_ns));
    if most < HELD_VELOCITY_LEAST_MPS - 0.001 {
        return None;
    }
    velocity_after(f, hold_ns)
}

/// Whether the track's speed and heading are published as known (OA-TRK-453): one of its reports
/// since it began, or began again, or last came back after a gap longer than the coast rule,
/// carried a velocity the filter used, or there are [`VELOCITY_KNOWN_REPORTS`] of those reports and they span
/// [`VELOCITY_KNOWN_SPAN_NS`] (as far back as the ring holds). Read from the ring of the newest reports, which a restart empties;
/// the filter's own velocity is not touched by it. A held track's zero is no report's, so its
/// speed is not known.
pub(super) fn velocity_known(t: &Tracker, slot: usize) -> bool {
    if is_held(&load(&t.cur, slot)) {
        return false;
    }
    let n = ring_len(t, slot);
    let at = |k: usize| col(&t.ring_m, ring_ix(t, slot, k), blank_measurement());
    let limit = t
        .cfg
        .coast_after_intervals
        .saturating_mul(expected_ns(t, slot));
    // The reports of the run since the last gap past the coast rule.
    let from = (1..n)
        .rev()
        .find(|&k| at(k).toa_ns.saturating_sub(at(k - 1).toa_ns) > limit)
        .unwrap_or(0);
    if (from..n).any(|k| at(k).flags & (M_HAS_VEL | M_VEL_UNUSED) == M_HAS_VEL) {
        return true;
    }
    n - from >= VELOCITY_KNOWN_REPORTS
        && at(n - 1).toa_ns.saturating_sub(at(from).toa_ns) >= VELOCITY_KNOWN_SPAN_NS
}
