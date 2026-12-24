//! What the tests of the terrain warning share: a made-up configuration, a corridor, a track and one
//! cycle over given floors. Not every test file uses every item.
#![allow(dead_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_msaw::*;
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::{state_table_new, StateTable};

pub const S: i64 = 1_000_000_000;

pub fn cfg() -> MsawConfig {
    MsawConfig {
        max_tracks: 64,
        max_open: 8,
        track_budget: 32,
        look_ahead_s: 60.0,
        warning_s: 20.0,
        samples: 13,
        hysteresis_ns: 5 * S,
        terrain_clearance_ft: 500,
        obstacle_clearance_ft: 500,
        max_speed_mps: 400.0,
        wide_degrade_share: 0.5,
        approach_allowance_ft: 300,
        approach_min_clearance_ft: 100,
        departure_min_clearance_ft: 100,
        velocity_uncertainty_mps: 5.0,
        max_altitude_age_s: 12.0,
        stale_hold_s: 30.0,
        altitude_loss_degrade_share: 0.5,
        terminal_lookahead_s: 15.0,
        capture_heading_deg: 30.0,
        corridors: Box::default(),
    }
}

/// A corridor every geometry check accepts.
pub fn blank_corridor() -> Corridor {
    Corridor {
        kind: CK_APPROACH,
        thr_lat_e7: 0,
        thr_lon_e7: 0,
        out_bearing_deg: 0.0,
        length_m: 1.0,
        near_half_width_m: 1.0,
        far_half_width_m: 1.0,
        thr_elev_ft: 0,
        faf_alt_ft: 0,
        land_from_m: 0.0,
        pave_half_m: 0.0,
        far_elev_ft: 0,
        path_angle_deg: 3.0,
        tch_ft: 50,
    }
}

pub struct Rig {
    pub st: MsawState,
    pub alerts: AlertLog,
    pub skips: SkipLog,
    pub net: StateTable,
    pub inh: Box<InhibitTable>,
}

pub fn rig(c: &MsawConfig) -> Rig {
    Rig {
        st: msaw_new(c).unwrap(),
        alerts: alert_log_new(1000).unwrap(),
        skips: skip_log_new(1000).unwrap(),
        net: state_table_new(10 * S, 2 * S).unwrap(),
        inh: Box::new(inhibits_new()),
    }
}

pub fn tr(addr: u32, lat: f64, lon: f64, ve: f32, vn: f32, alt: f32, vr: f32) -> MsawTrack {
    MsawTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: ve,
        vel_north_mps: vn,
        r95_m: 50.0,
        alt_ft: alt,
        vrate_fpm: vr,
        flags: 0,
        ground: AIRBORNE,
        alt_age_s: 0.0,
        alt_change_10s_ft: 0.0,
        ground_ft: f32::NAN,
    }
}

/// One cycle with floors from `world` (terrain, obstacle, chart in feet at a point).
pub fn cycle(
    r: &mut Rig,
    t: i64,
    rows: &[MsawTrack],
    world: &dyn Fn(i32, i32) -> FloorSample,
) -> CycleOut {
    cycle_with_lookup(r, t, rows, |point| world(point.lat_e7, point.lon_e7))
}

pub fn cycle_with_lookup(
    r: &mut Rig,
    t: i64,
    rows: &[MsawTrack],
    lookup: impl Fn(&SamplePoint) -> FloorSample,
) -> CycleOut {
    msaw_plan(&mut r.st, t, rows, &mut r.skips);
    let floors: Vec<FloorSample> = msaw_points(&r.st).iter().map(lookup).collect();
    msaw_evaluate(
        &mut r.st,
        &floors,
        &mut r.alerts,
        &mut r.skips,
        &mut r.net,
        &mut r.inh,
    )
}

pub fn flat(terrain: i32, mva: i32) -> impl Fn(i32, i32) -> FloorSample {
    move |_, _| FloorSample {
        terrain_ft: terrain,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: mva,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    }
}
