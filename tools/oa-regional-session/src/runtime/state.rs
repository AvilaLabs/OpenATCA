//! The runtime's state as a copy, and the alert nets' part of it as bytes.

use super::*;
use crate::final_monitor::FinalMonitorSession;
use crate::mci_session::MciSession;
use crate::surveillance::alert_state;
use crate::wake_session::WakeSession;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

#[path = "../session_state.rs"]
pub(crate) mod session;

/// A deep copy of the runtime as the session stages it before a cutoff: every table the runtime
/// holds, so a copy fed the inputs the original is fed next reaches the same state. A node's
/// snapshot is this copy (docs/NODE_NETWORK.md section 6).
pub fn regional_checkpoint_clone(runtime: &RegionalRuntime) -> Result<RegionalRuntime, String> {
    runtime.checkpoint_clone()
}

/// The parts of the alert nets' state the runtime holds beside its surveillance, after
/// [`alert_state::PARTS`].
const RUNTIME_PARTS: [&str; 3] = ["final_monitor", "mode_c_intruder", "wake_cues"];

/// The number of parts of the alert nets' state.
pub(crate) const ALERT_PARTS: usize = alert_state::PARTS.len() + RUNTIME_PARTS.len();

/// The name of part `part`.
pub(crate) fn alert_part_name(part: usize) -> &'static str {
    alert_state::PARTS
        .iter()
        .chain(&RUNTIME_PARTS)
        .nth(part)
        .copied()
        .unwrap_or("alert")
}

/// Appends part `part` of the alert nets' state (OA-REG-153).
pub(crate) fn encode_alert_state(runtime: &RegionalRuntime, part: usize, enc: &mut Enc) {
    match part.checked_sub(alert_state::PARTS.len()) {
        None => alert_state::encode(&runtime.surveillance, part, enc),
        Some(0) => final_monitor_encode(&runtime.final_monitor, enc),
        Some(1) => mci_encode(runtime.mci.as_deref(), enc),
        Some(_) => wake_encode(runtime.wake.as_deref(), enc),
    }
}

/// Reads part `part` as [`encode_alert_state`] wrote it into `into`, a runtime of the same
/// configuration. A refusal leaves that net of `into` not to be used.
pub(crate) fn read_alert_state(
    into: &mut RegionalRuntime,
    part: usize,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let Some(of_runtime) = part.checked_sub(alert_state::PARTS.len()) else {
        return alert_state::decode(&mut into.surveillance, part, dec);
    };
    let configured = dec.bool()?;
    match of_runtime {
        0 => {
            let held = into.final_monitor.is_configured();
            refuse_unless(configured == held, "final_monitor.configured")?;
            if configured {
                into.final_monitor.decode(dec)?;
            }
        }
        1 => {
            refuse_unless(configured == into.mci.is_some(), "mci.configured")?;
            if let Some(mci) = &mut into.mci {
                mci.decode(dec)?;
            }
        }
        _ => {
            refuse_unless(configured == into.wake.is_some(), "wake.configured")?;
            if let Some(wake) = &mut into.wake {
                wake.decode(dec)?;
            }
        }
    }
    Ok(())
}

/// Whether the run has a final monitor, then what it holds.
fn final_monitor_encode(monitor: &FinalMonitorSession, enc: &mut Enc) {
    enc.bool(monitor.is_configured());
    if monitor.is_configured() {
        monitor.encode(enc);
    }
}

/// Whether the run has the mode C intruder alert, then what it holds.
fn mci_encode(mci: Option<&MciSession>, enc: &mut Enc) {
    enc.bool(mci.is_some());
    if let Some(mci) = mci {
        mci.encode(enc);
    }
}

/// Whether the run has wake cues, then what they hold.
fn wake_encode(wake: Option<&WakeSession>, enc: &mut Enc) {
    enc.bool(wake.is_some());
    if let Some(wake) = wake {
        wake.encode(enc);
    }
}

#[cfg(test)]
#[path = "alert_state_tests.rs"]
mod tests;
