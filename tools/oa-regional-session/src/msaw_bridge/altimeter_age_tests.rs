#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::super::*;
use oa_awc::indicated_altitude_ft;
use oa_safety::inhibit::inhibits_new;
use oa_safety::net::{state_table_new, Area};

const HOUR_NS: i64 = 3_600_000_000_000;
/// The setting read at the start, hPa: 30.42 inHg.
const START_HPA: f64 = 1030.0;

/// An aircraft level at a pressure altitude of 3,000 ft, at the one station.
fn level_at_3000() -> MsawTrack {
    MsawTrack {
        lat_deg: 41.0,
        lon_deg: -87.0,
        addr: 0xabc101,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 10.0,
        alt_ft: 3000.0,
        vrate_fpm: 0.0,
        flags: 0,
        ground: oa_msaw::AIRBORNE,
        alt_age_s: 0.0,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    }
}

/// A session whose start gave one observation of one station, made at time 0: the altitude the net
/// judged at `time_ns`, the tracks with no setting of their own, those corrected with the lowest of
/// the last 12 h, and the report.
fn at(time_ns: i64) -> (f32, u64, u64, NetReport) {
    let mut service = regional_msaw_synthetic(4).unwrap();
    service.qnh = Qnh::from_stations(vec![(41.0, -87.0, vec![(0, START_HPA)])], 50.0, 3600);
    let mut states = state_table_new(10_000_000_000, 0).unwrap();
    let frame = regional_msaw_cycle(
        &mut service,
        time_ns,
        &[level_at_3000()],
        &mut states,
        &mut inhibits_new(),
    )
    .unwrap();
    (
        service.rows[0].alt_ft,
        frame.stats.unwrap().qnh_missing,
        service.qnh.stats.fallback,
        frame.report,
    )
}

#[test]
fn a_start_setting_is_used_an_hour_then_as_the_lowest_of_12_h_then_not_at_all() {
    let corrected = indicated_altitude_ft(3000.0, START_HPA).unwrap() as f32;
    assert!((corrected - 3444.0).abs() < 1.0, "{corrected}");
    let degraded = NetReport::Degraded {
        reason: Reason::InputMissing,
        area: Area::Whole,
        count: 1,
    };
    // Inside the age limit: the station's own setting, and nothing is said.
    assert_eq!(at(HOUR_NS / 2), (corrected, 0, 0, NetReport::Running));
    // Three hours old: the aircraft is counted as having no setting and the net reads degraded,
    // but the altitude is still raised by the setting of three hours ago, as the lowest of 12 h.
    assert_eq!(at(3 * HOUR_NS), (corrected, 1, 1, degraded));
    // Past 12 hours: the allowance of 100 ft below the pressure altitude.
    assert_eq!(at(13 * HOUR_NS), (2900.0, 1, 0, degraded));
}
