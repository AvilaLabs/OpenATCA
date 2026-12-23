//! Shell-side policy adapter for the pure tracker core.

#[cfg(test)]
pub(crate) use oa_track_core::tracker_latch_radar_for_test;
pub(crate) use oa_track_core::{
    check_advance_time, tracker_advance, tracker_clear_radars_split, tracker_complete_report,
    tracker_end_key, tracker_flush, tracker_forecast_before, tracker_has_key, tracker_held_ident,
    tracker_is_confirmed, tracker_live_iter, tracker_new, tracker_note_radar_disagreement,
    tracker_observed_ident, tracker_predict_checked, tracker_predict_for_association,
    tracker_radar_latched, tracker_rekey, tracker_report_said, tracker_retire,
    tracker_set_adsb_silent, tracker_set_code_conflict, tracker_set_expected_interval,
    tracker_set_radars_split, tracker_stats, tracker_tentative_iter, tracker_update, ReportExtra,
    Tracker,
};
#[cfg(test)]
pub(crate) use oa_track_core::{
    measurement_check, r95_m_of, tracker_config, tracker_forecast, tracker_live, tracker_log,
    tracker_predict,
};

use oa_track_core::types::OutRow;
use oa_track_core::{tracker_altitude_forecast, PredictError};

/// Applies caller policy to the core's plain altitude forecast before building the full row.
#[cfg(test)]
pub(crate) fn tracker_predict_if_altitude(
    tracker: &Tracker,
    key: u32,
    at_ns: i64,
    accept: impl FnOnce(f32, f32, i64) -> bool,
) -> Result<Option<(OutRow, i64)>, PredictError> {
    if let Some((altitude_ft, variance_ft2, last_update_ns)) =
        tracker_altitude_forecast(tracker, key, at_ns)?
    {
        if !accept(altitude_ft, variance_ft2, last_update_ns) {
            return Ok(None);
        }
    }
    tracker_predict_checked(tracker, key, at_ns)
        .map(|(row, _, last_update_ns)| Some((row, last_update_ns)))
}

/// Applies caller policy to the core's plain altitude forecast before building association inputs.
pub(crate) fn tracker_predict_for_association_if_altitude(
    tracker: &Tracker,
    key: u32,
    at_ns: i64,
    accept: impl FnOnce(f32, f32, i64) -> bool,
) -> Result<Option<(OutRow, i64)>, PredictError> {
    if let Some((altitude_ft, variance_ft2, last_update_ns)) =
        tracker_altitude_forecast(tracker, key, at_ns)?
    {
        if !accept(altitude_ft, variance_ft2, last_update_ns) {
            return Ok(None);
        }
    }
    tracker_predict_for_association(tracker, key, at_ns).map(Some)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::types::{output_new, Measurement, DEFAULT_CONFIG, M_HAS_VEL, NONE_I32};

    fn fix(alt_ft: i32) -> Measurement {
        Measurement {
            toa_ns: 10_000_000_000,
            pos_cov_m2: [100.0, 0.0, 100.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            vel_east_mps: 100.0,
            vel_north_mps: 0.0,
            lat_e7: 400_000_000,
            lon_e7: -1_000_000_000,
            alt_ft,
            vrate_fpm: 0,
            addr: 0xA0_0001,
            alt_quant_ft: 25,
            sensor: 7,
            ident: crate::types::NO_IDENT,
            flags: M_HAS_VEL,
            category: 0,
            vel_lag_s: 0.0,
        }
    }

    // REQ: OA-TRK-035
    #[test]
    fn the_altitude_policy_is_asked_only_of_a_track_that_has_a_vertical_forecast() {
        let mut t = tracker_new(&DEFAULT_CONFIG).unwrap();
        let mut out = output_new(256);
        tracker_update(&mut t, &fix(NONE_I32), &mut out);
        // No altitude to forecast: the policy is not consulted and the row is returned.
        let got = tracker_predict_for_association_if_altitude(
            &t,
            0xA0_0001,
            11_000_000_000,
            |_, _, _| panic!("asked of a track with no altitude"),
        );
        assert!(got.unwrap().is_some());
        let mut t = tracker_new(&DEFAULT_CONFIG).unwrap();
        tracker_update(&mut t, &fix(20_000), &mut out);
        let at = 11_000_000_000;
        let refused =
            tracker_predict_for_association_if_altitude(&t, 0xA0_0001, at, |_, _, _| false);
        assert!(refused.unwrap().is_none());
        let taken =
            tracker_predict_for_association_if_altitude(&t, 0xA0_0001, at, |a, _, _| a > 19_000.0);
        assert!(taken.unwrap().is_some());
    }
}
