//! The holds and the sectors as bytes (OA-REG-152). The reader's session is given the same hold
//! limits and sector config as the writer's.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use crate::holds::{hold_session_decode, hold_session_encode};
use crate::runtime::RegionalRuntime;
use crate::sectors::{sector_session_decode, sector_session_encode};

/// The bytes of the holds and sectors, made before anything is appended; `Err` names what has
/// none.
pub(super) fn plan_state_bytes(runtime: &RegionalRuntime) -> Result<Enc, &'static str> {
    let mut enc = Enc::new();
    enc.bool(runtime.holds.is_some());
    if let Some(holds) = runtime.holds.as_deref() {
        hold_session_encode(holds, &mut enc).map_err(|()| "holds")?;
    }
    enc.bool(runtime.sectors.is_some());
    if let Some(sectors) = runtime.sectors.as_deref() {
        sector_session_encode(sectors, &mut enc);
    }
    Ok(enc)
}

/// Reads into `runtime` what [`plan_state_bytes`] made.
pub(super) fn plan_state_decode(
    runtime: &mut RegionalRuntime,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(dec.bool()? == runtime.holds.is_some(), "holds")?;
    if let Some(holds) = runtime.holds.as_deref_mut() {
        hold_session_decode(holds, dec)?;
    }
    refuse_unless(dec.bool()? == runtime.sectors.is_some(), "sectors")?;
    if let Some(sectors) = runtime.sectors.as_deref_mut() {
        sector_session_decode(sectors, dec)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "plan_state_tests.rs"]
mod tests;
