//! What reaches the terrain service's net between cycles, and what the service carries from one
//! cycle to the next as bytes (OA-REG-153). The settings, the floors and the weather are the
//! run's files, loaded before the first cycle and not changed by one, so the caller gives them.

use super::RegionalMsaw;
use oa_field_codec::{CodecError, Dec, Enc};

/// Tells the terrain warning that `n` aircraft the tracker lost reached it as no row: its next
/// cycle counts them and reads degraded for missing input (`oa_msaw::msaw_note_lost_input`).
pub(crate) fn regional_msaw_note_lost_input(service: &mut RegionalMsaw, n: u64) {
    oa_msaw::msaw_note_lost_input(&mut service.state, n);
}

/// The start of the open terrain alert of `key`, when it has one.
pub(crate) fn regional_msaw_start_of(service: &RegionalMsaw, key: u32) -> Option<i64> {
    oa_msaw::msaw_open(&service.state)
        .iter()
        .find(|alert| alert.addr == key)
        .map(|alert| alert.start_ns)
}

/// Gives the open terrain alert of the key `old` to the key `new` (OA-MSAW-207).
pub(crate) fn regional_msaw_rename_key(
    service: &mut RegionalMsaw,
    old: u32,
    new: u32,
) -> oa_msaw::MsawRenamed {
    oa_msaw::msaw_rename_key(&mut service.state, old, new)
}

/// Appends the service's state: the net's, the clock, the count of cycles, the latched failure
/// and what the two logs could not hold.
pub(crate) fn regional_msaw_state_encode(service: &RegionalMsaw, enc: &mut Enc) {
    let RegionalMsaw {
        state,
        settings: _,
        // Its caches give what a lookup without them gives.
        floors: _,
        // What reports taken during the session made of it is written; the rest is its files'.
        qnh,
        folder: _,
        synthetic: _,
        provenance_sha256: _,
        // A cycle empties both logs before it fills them; only the overflow counts stay.
        alerts,
        skips,
        // Scratch: a cycle empties both before it fills them.
        rows: _,
        samples: _,
        last_ns,
        max_rows: _,
        max_points: _,
        max_cycles: _,
        cycles,
        failed,
        // What setup read and refused, to here.
        admitted_cutoff_ms: _,
        dof_rejected_lines: _,
        gtm_areas_refused: _,
        terrain_tiles_not_loaded: _,
        dof_currencies: _,
        chart: _,
        cifp: _,
        // Buffers a frame handed back, emptied.
        spare: _,
    } = service;
    oa_msaw::msaw_encode(state, enc);
    enc.bool(last_ns.is_some());
    enc.i64(last_ns.unwrap_or(0));
    enc.usize(*cycles);
    enc.bool(*failed);
    enc.u64(alerts.overflow);
    enc.u64(skips.overflow);
    qnh.live_encode(enc);
}

/// Reads what [`regional_msaw_state_encode`] wrote into a service made from the same files.
pub(crate) fn regional_msaw_state_decode(
    service: &mut RegionalMsaw,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    oa_msaw::msaw_decode(&mut service.state, dec)?;
    let cycled = dec.bool()?;
    let last_ns = dec.i64()?;
    service.last_ns = cycled.then_some(last_ns);
    service.cycles = dec.usize()?;
    service.failed = dec.bool()?;
    service.alerts.overflow = dec.u64()?;
    service.skips.overflow = dec.u64()?;
    service.qnh.live_decode(dec)
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
