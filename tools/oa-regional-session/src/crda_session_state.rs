//! The last frame of a runway pairing as bytes (OA-REG-155). The pairs are the run's file's: the
//! state holds its digest, and a session with another is refused by name.

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

/// Appends whether the run pairs runways and, with it, its file's digest and the last frame.
pub(crate) fn pairing_frame_encode(crda: Option<&CrdaSession>, enc: &mut Enc) {
    enc.bool(crda.is_some());
    let Some(CrdaSession {
        sha256,
        pairs: _,
        frame,
    }) = crda
    else {
        return;
    };
    enc.raw(sha256);
    let CrdaFrame {
        ghosts,
        stopped,
        over_capacity,
        counts,
        tracks_unavailable,
    } = frame;
    enc.usize(ghosts.len());
    for ghost in ghosts {
        enc.u32(ghost.address);
        enc.u8(ghost.pair);
        enc.u8(ghost.on_approach);
        enc.i32(ghost.lat_e7);
        enc.i32(ghost.lon_e7);
    }
    for &count in stopped {
        enc.u32(count);
    }
    enc.u32(*over_capacity);
    enc.u32(counts.ghosts);
    enc.u32(counts.no_ghosts);
    for &count in &counts.refused {
        enc.u32(count);
    }
    enc.bool(*tracks_unavailable);
}

/// Reads what [`pairing_frame_encode`] wrote into a session of the same file, or of none.
pub(crate) fn pairing_frame_decode(
    crda: Option<&mut CrdaSession>,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(dec.bool()? == crda.is_some(), "runway pairing")?;
    let Some(CrdaSession {
        sha256,
        pairs,
        frame,
    }) = crda
    else {
        return Ok(());
    };
    refuse_unless(dec.arr::<32>()? == *sha256, "crda.config")?;
    frame.clear();
    for _ in 0..dec.len(MAX_GHOSTS, "crda.ghosts")? {
        let ghost = CrdaGhost {
            address: dec.u32()?,
            pair: dec.u8()?,
            on_approach: dec.u8()?,
            lat_e7: dec.i32()?,
            lon_e7: dec.i32()?,
        };
        let known = usize::from(ghost.pair) < pairs.len() && ghost.on_approach < 2;
        refuse_unless(known, "crda.ghost")?;
        frame.ghosts.push(ghost);
    }
    for count in &mut frame.stopped {
        *count = dec.u32()?;
    }
    frame.over_capacity = dec.u32()?;
    frame.counts.ghosts = dec.u32()?;
    frame.counts.no_ghosts = dec.u32()?;
    for count in &mut frame.counts.refused {
        *count = dec.u32()?;
    }
    frame.tracks_unavailable = dec.bool()?;
    Ok(())
}
