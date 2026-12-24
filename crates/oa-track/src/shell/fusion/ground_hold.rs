//! The advance of the fusion, and the tracks held on the ground in it (OA-TRK-454).

use super::*;
use crate::tracker_hold_on_ground;

/// Processes every bucket that ended before `until_ns`, then runs the tracker to the end of
/// the last of them (its fixed-rate rows, coasting and expiry), whether or not anything was
/// pending: with every sensor quiet, time still passes for the tracks.
pub fn fusion_advance(f: &mut Fusion, until_ns: i64, out: &mut TrackOutput) {
    fusion_advance_with_ground(f, until_ns, core::iter::empty(), out);
}

/// [`fusion_advance`] with the addresses that are on the ground now and the time of the report that
/// says so. Each one's track is held as [`tracker_hold_on_ground`] holds it, after the inputs of the
/// complete buckets are applied and before the tracker's rows are made. Give an address in every
/// advance while it is on the ground, and not after a later position of it: a plot that moves its
/// track, or a late report that has the track filtered again, would otherwise set it going.
pub fn fusion_advance_with_ground(
    f: &mut Fusion,
    until_ns: i64,
    on_ground: impl Iterator<Item = (u32, i64)>,
    out: &mut TrackOutput,
) {
    if !check_advance_time(&mut f.tracker, until_ns) {
        return;
    }
    let complete = until_ns.div_euclid(f.cfg.bucket_ns);
    process_pending(f, complete, out);
    // Every bucket before `complete` is closed, whether or not it held an event: a plot timed
    // inside one is late (OA-TRK-088).
    f.done_bucket = f.done_bucket.max(complete.saturating_sub(1));
    // Up to the last instant before the boundary, as a measurement at the boundary would: the
    // tracker emits a tick at a measurement's own time only after applying it.
    let boundary = complete.saturating_mul(f.cfg.bucket_ns);
    // The first representable bucket can start below the valid negative clock limit.
    let target = boundary.saturating_sub(1).max(-TIME_LIMIT_NS);
    for (address, at_ns) in on_ground {
        tracker_hold_on_ground(&mut f.tracker, address, at_ns);
    }
    mark_adsb_silent(f, target);
    tracker_advance(&mut f.tracker, target, out);
    split_expire(f, target);
}
