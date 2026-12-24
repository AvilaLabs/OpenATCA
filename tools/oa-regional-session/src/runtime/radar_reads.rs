//! What the shell reads of the session's radar fusion, and the check of a log's radar record.

use super::{surveillance, RegionalRuntime};
use crate::radar_fusion::RadarFusionOptions;

/// The rate of the radar fusion's drill, or none without a radar.
#[cfg(test)]
pub(crate) fn regional_radar_drill(runtime: &RegionalRuntime) -> Option<u32> {
    surveillance::surveillance_radar(&runtime.surveillance).map(|r| r.drill())
}

/// The number of address-bearing radar plots the 3 NM mode can hold between two frames: the
/// session's track capacity (`max_tracks` of the surveillance profile).
pub(crate) fn regional_radar_capacity(runtime: &RegionalRuntime) -> usize {
    runtime.profile.surveillance.max_tracks
}

/// Plots of addresses the 3 NM mode's record had no room for, the session total.
pub(crate) fn regional_radar_unrecorded(runtime: &RegionalRuntime) -> u64 {
    surveillance::surveillance_radar_unrecorded(&runtime.surveillance)
}

/// Checks the site table digest and radar options a log was written under against this session's,
/// and says them as the record's evidence. A session with no radar, another table or other options
/// refuses and says so.
pub(crate) fn regional_check_radar(
    runtime: &RegionalRuntime,
    logged: &[u8; 32],
    options: RadarFusionOptions,
) -> Result<String, String> {
    let table = oa_sha256::to_hex(logged);
    let words = options.words();
    match surveillance::surveillance_radar(&runtime.surveillance) {
        Some(radar) if radar.sites_sha256() == *logged && radar.options() == options => {
            Ok(format!("radar site table {table} {words}"))
        }
        Some(radar) => Err(format!(
            "the log was written under radar site table {table} ({words}) and this session was given {} ({})",
            oa_sha256::to_hex(&radar.sites_sha256()),
            radar.options().words()
        )),
        None => Err(format!(
            "the log was written under radar site table {table} and this session was given none"
        )),
    }
}

/// The paths in the primary returns, and the returns not handed over to them; `None` unless the
/// run asked.
pub(crate) fn regional_primary_targets(
    runtime: &RegionalRuntime,
) -> Option<(&crate::primary_paths::Targets, u64)> {
    let radar = surveillance::surveillance_radar(&runtime.surveillance)?;
    Some((radar.targets()?, radar.untaken_lost()))
}
