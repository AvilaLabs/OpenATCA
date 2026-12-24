//! The runtime's state as a copy, and the alert nets' part of it as bytes.

use super::*;
use crate::surveillance::alert_state;
use oa_field_codec::Enc;

/// A deep copy of the runtime as the session stages it before a cutoff: every table the runtime
/// holds, so a copy fed the inputs the original is fed next reaches the same state. A node's
/// snapshot is this copy (docs/NODE_NETWORK.md section 6).
pub fn regional_checkpoint_clone(runtime: &RegionalRuntime) -> Result<RegionalRuntime, String> {
    runtime.checkpoint_clone()
}

/// Appends part `part` of the alert nets' state (OA-REG-153). A session with alert state that no
/// part writes is refused by its name, and nothing is appended.
pub(crate) fn encode_alert_state(
    runtime: &RegionalRuntime,
    part: usize,
    enc: &mut Enc,
) -> Result<(), String> {
    let unwritten = [
        ("final monitor", runtime.final_monitor.is_configured()),
        ("mode C intruder alert", runtime.mci.is_some()),
        ("wake cues", runtime.wake.is_some()),
    ]
    .into_iter()
    .find_map(|(name, held)| held.then_some(name))
    .or_else(|| alert_state::unwritten(&runtime.surveillance));
    if let Some(name) = unwritten {
        return Err(format!("alert state: {name} is not written"));
    }
    alert_state::encode(&runtime.surveillance, part, enc);
    Ok(())
}
