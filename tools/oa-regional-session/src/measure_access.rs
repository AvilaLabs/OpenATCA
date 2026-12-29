//! The items of the session that only the measurement crate reaches (row w2-66). The module is built
//! with the `measure` feature, which `oa-regional-measure` turns on and no product program does, so
//! the session's own API carries nothing for the harness. Each item is a thin way into a crate-private
//! one; none changes how the session behaves.

use crate::entry_audit::Stamp;
use crate::runtime::RegionalRuntime;
use crate::scale_memory::Rows;

/// The console row for an accepted tool entry (`operator::ctl_label`).
pub fn ctl_label(command: oa_display::core::ctl_tools::CtlCommand) -> String {
    crate::operator::ctl_label(command)
}

/// The console's copy of a regional frame into the centre of a native frame
/// (`operator::centre_into_native`).
pub fn centre_into_native(
    pixels: &[u8],
    scope: (u32, u32),
    buffer: &mut [u8],
    width: u32,
    height: u32,
) -> Result<(), String> {
    crate::operator::centre_into_native(pixels, scope, buffer, width, height)
}

/// The clocks the log gives cutoff `second` (`scale_recovery::second_stamp`).
pub fn second_stamp(second: u32) -> Stamp {
    crate::scale_recovery::second_stamp(second)
}

/// The size of every structure the runtime holds, for the memory report (`RegionalRuntime::memory_rows`).
pub fn runtime_memory_rows(runtime: &RegionalRuntime, rows: &mut Rows) {
    runtime.memory_rows(rows);
}

pub use crate::msaw_provider::regional::RegionalProvenance;

/// A scope with another centre and range between two frames (a test of the harness uses it).
pub fn set_scope_view(
    runtime: &mut RegionalRuntime,
    centre_lat_e7: i32,
    centre_lon_e7: i32,
    range_nm: f64,
) -> Result<(), String> {
    crate::runtime::regional_set_scope_view(runtime, centre_lat_e7, centre_lon_e7, range_nm)
}

/// An adapted model holding the given landing thresholds (airport, end, lat, lon in E7), for the
/// harness's tests of the parallel-final pairs.
pub fn model_with_thresholds(thresholds: &[(&str, &str, i32, i32)]) -> oa_airspace::model::Model {
    crate::final_monitor::test_support::model_with_thresholds(thresholds)
}

/// Every alert the conflict-alert service holds open at this moment, shown or only held
/// (`runtime::conformance::regional_ca_open_all`), for the run's record at its end (row w2-67).
pub fn ca_open_all(runtime: &RegionalRuntime) -> Vec<oa_ca::Alert> {
    crate::runtime::conformance::regional_ca_open_all(runtime).to_vec()
}

/// Whether an open alert is shown at `time_ns` (`surveillance::ca_alert_shown`).
pub fn ca_alert_shown(alert: &oa_ca::Alert, time_ns: i64) -> bool {
    crate::surveillance::ca_alert_shown(alert, time_ns)
}

/// Inhibits conflict alert in a rectangle from `now_ns` to the end of the run, with none of the
/// limits a facility's policy sets on an inhibit. The corners are south-west and north-east.
pub fn inhibit_conflict_alert(
    runtime: &mut RegionalRuntime,
    south_west: (i32, i32),
    north_east: (i32, i32),
    band_ft: (i32, i32),
    now_ns: i64,
) -> Result<(), String> {
    crate::runtime::regional_measure_inhibit(runtime, (south_west, north_east), band_ft, now_ns)
}

/// The vertical-rate bound in force (`surveillance::ca_vrate_bound_fpm`).
pub fn ca_vrate_bound_fpm() -> f64 {
    crate::surveillance::ca_vrate_bound_fpm()
}

pub use crate::surveillance::rate_rows::RateRow;

/// What the conflict alert was given for each aircraft at the last frame, which was at `time_ns`
/// (`runtime::regional_rate_rows`), for the count of the unknown rates (rows w4-21, w2-54).
pub fn rate_rows(runtime: &RegionalRuntime, time_ns: i64) -> Vec<RateRow> {
    crate::runtime::regional_rate_rows(runtime, time_ns)
}
