//! What the host says of its power, and of the node of the network it runs beside the session: the
//! facts the shed of the frame's work goes by ([`crate::frame_work`]).

use super::{surveillance, RegionalRuntime};

/// Takes the host's power state from the input log: on mains, or on battery with the runtime the
/// host says is left (0 when it says none). While on battery every non-safety piece of the frame's
/// work is skipped and the frame says so (OA-REG-117 to OA-REG-124).
pub fn regional_set_power(runtime: &mut RegionalRuntime, power: crate::frame_work::Power) {
    surveillance::surveillance_work(&mut runtime.surveillance).set_power(power);
}

/// Says whether the host runs a node of the network beside this session (OA-REG-131). With one, the
/// node's comparison lane and its link are the first non-safety work shed: the status names `NODE`
/// first among what is shed and the pieces' ranks are one later. The shell asks
/// [`crate::frame_work::FrameWorkState::node_shed`] for each frame and tells its node. Refused, and
/// nothing changes, once a cutoff was taken: what is shed first does not change while the session runs.
pub fn regional_set_node(runtime: &mut RegionalRuntime, configured: bool) -> Result<(), String> {
    if runtime.session.running() {
        return Err(
            "a node is told of before the first cutoff; end the session and start another".into(),
        );
    }
    surveillance::surveillance_work(&mut runtime.surveillance).set_node(configured);
    Ok(())
}
