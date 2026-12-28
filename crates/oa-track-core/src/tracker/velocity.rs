//! Whether the velocity a row shows is known (OA-TRK-453).

use super::{blank_measurement, col, load, ring_ix, ring_len, Tracker};
use crate::filter::is_held;
use crate::params::{VELOCITY_KNOWN_REPORTS, VELOCITY_KNOWN_SPAN_NS};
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
    let own = col(&t.expected_ns, slot, 0);
    let limit = t.cfg.coast_after_intervals.saturating_mul(if own > 0 {
        own
    } else {
        t.cfg.expected_interval_ns
    });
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
