//! What the log of a session says of its host and its mode: the state of the host's power, whether it
//! runs a node of the network, and whether the session is a training session (OA-REG-121,
//! OA-REG-131, OA-TRN-001).

use crate::input_log::{done_evidence, Applied, LogInput, TRAINING_NOT_FIRST};
use crate::runtime::RegionalRuntime;

/// The record kind of [`crate::input_log::LogInput::Node`].
pub const NODE_RECORD_KIND: u8 = 58;

/// Why a log with a record of a node after the first cutoff is refused.
pub const NODE_AFTER_START: &str =
    "a record of a node comes after the first cutoff of the log; the log is refused";

/// Whether a log was refused for a record or a file out of its place, which no torn end makes.
pub fn misplaced(reason: &str) -> bool {
    reason == TRAINING_NOT_FIRST
        || reason == NODE_AFTER_START
        || reason.starts_with(crate::input_log_set::FILES_REFUSED)
}

/// Applies one of the inputs of this file.
pub(crate) fn apply_host(runtime: &mut RegionalRuntime, input: &LogInput) -> Applied {
    match input {
        LogInput::Power {
            on_mains,
            runtime_left_s,
        } => apply_power(runtime, *on_mains, *runtime_left_s),
        LogInput::Training => apply_training(runtime),
        LogInput::Node => apply_node(runtime),
        _ => done_evidence(Err("not a host input".into())),
    }
}

/// Takes the host's power state (OA-REG-121).
fn apply_power(runtime: &mut RegionalRuntime, on_mains: bool, runtime_left_s: u32) -> Applied {
    crate::runtime::regional_set_power(
        runtime,
        crate::frame_work::Power {
            on_mains,
            runtime_left_s,
        },
    );
    done_evidence(Ok(if on_mains {
        "power mains".to_owned()
    } else {
        format!("power battery {runtime_left_s} s")
    }))
}

/// Takes that the host runs a node (OA-REG-131).
fn apply_node(runtime: &mut RegionalRuntime) -> Applied {
    done_evidence(crate::runtime::regional_set_node(runtime, true).map(|()| "node".to_owned()))
}

/// The first record of a training session's log: the session is a training session (OA-TRN-001).
fn apply_training(runtime: &mut RegionalRuntime) -> Applied {
    done_evidence(
        crate::runtime::regional_set_session_mode(runtime, crate::training::SessionMode::Training)
            .map(|()| "session training".into()),
    )
}
