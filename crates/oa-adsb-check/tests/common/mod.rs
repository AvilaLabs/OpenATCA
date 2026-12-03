//! Shared builders. The scenario values below come from an independent script (WGS-84 Earth-
//! centred vectors with cross-product axes), not from the crate.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb_check::{Config, Plot, Report, Velocity};

pub const SEC: u64 = 1_000_000_000;
pub const T0: u64 = 1_000 * SEC;

/// Site (0, 0, 0 m); target at latitude 1 deg, longitude 0, 10 000 ft (3048 m).
pub const NORTH_RANGE: f64 = 110641.57213135064;
pub const NORTH_GROUND: f64 = 110621.96975938749;
/// Site (0, 0, 0 m); target at latitude 0, longitude 1 deg, 0 ft.
pub const EAST_RANGE: f64 = 111318.07788798446;
/// Site (0, 0, 0 m); target at latitude 1 deg, longitude +0.01 deg, 10 000 ft.
pub const NE_RANGE: f64 = 110647.17389624793;
pub const NE_AZIMUTH: f64 = 0.01006600026511682;
/// The same with longitude -0.01 deg.
pub const NW_AZIMUTH: f64 = 6.273119306914469;
/// The north target after 500 m east (100 m/s for 5 s).
pub const CARRY_EAST_RANGE: f64 = 110642.70189984003;
pub const CARRY_EAST_AZIMUTH: f64 = 0.004519867041027696;
pub const CARRY_WEST_AZIMUTH: f64 = 6.278665440138559;
/// The north target after 300 m north.
pub const CARRY_NORTH_RANGE: f64 = 110941.37527810244;
/// Site (45, -100, 250 m); target (45.5, -99, 20 000 ft).
pub const OFFSET_RANGE: f64 = 96403.0788166263;
pub const OFFSET_AZIMUTH: f64 = 0.9486369899220959;

pub const RANGE_TOL: f64 = 1e-6;
pub const AZ_TOL: f64 = 1e-11;

pub fn config() -> Config {
    Config {
        gate_sigmas: 3.0,
        window: 5,
        bad_needed: 3,
        max_age_ns: 10 * SEC,
        stationary_age_ns: 5 * SEC,
        max_radius_95_m: 2000.0,
        stale_after_ns: 60 * SEC,
    }
}

/// An aircraft at latitude 1 deg, longitude 0, 10 000 ft, at rest, with a 100 m 95% radius.
pub fn report_north() -> Report {
    Report {
        address: 0x00A1_B2C3,
        time_ns: T0,
        latitude_deg: 1.0,
        longitude_deg: 0.0,
        altitude_ft: Some(10_000.0),
        velocity: Some(Velocity {
            east_mps: 0.0,
            north_mps: 0.0,
        }),
        radius_95_m: Some(100.0),
    }
}

/// The plot of that aircraft from a site at (0, 0, 0 m), exactly on it.
pub fn plot_north() -> Plot {
    Plot {
        site_latitude_deg: 0.0,
        site_longitude_deg: 0.0,
        site_height_m: 0.0,
        time_ns: T0,
        range_m: NORTH_RANGE,
        azimuth_rad: 0.0,
        height_ft: None,
        range_sigma_m: 50.0,
        azimuth_sigma_rad: 0.001,
        range_bias_bound_m: 20.0,
        azimuth_bias_bound_rad: 0.0005,
    }
}

pub fn assert_near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} is not within {tol} of {b}");
}
