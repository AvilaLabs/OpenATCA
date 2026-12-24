//! What the bridge to the neighbouring facilities needs of the runtime (OA-IFC-023, OA-IFC-034).

use super::RegionalRuntime;
use crate::flight::FlightDriver;
use crate::surveillance;

/// Gives `act` the session's flight table and its centre.
pub(crate) fn with_flights<T>(
    runtime: &mut RegionalRuntime,
    act: impl FnOnce(&mut FlightDriver, [u8; 4]) -> T,
) -> T {
    let centre = runtime.centre;
    act(&mut runtime.flights, centre)
}

/// Tells the session which neighbours' links are lost (`oa_regional_session::interfacility`), so
/// that the next frame names each in a required status of the presentation and on the track-loss
/// row (OA-DSP-197 to OA-DSP-199). A link that has come back is left out of the list.
pub fn regional_set_peer_links(
    runtime: &mut RegionalRuntime,
    links: &[crate::interfacility::PeerLink],
) {
    let lost: Vec<[u8; 4]> = links
        .iter()
        .filter(|link| link.lost)
        .map(|link| link.name)
        .collect();
    surveillance::surveillance_set_peer_links(&mut runtime.surveillance, &lost);
}
