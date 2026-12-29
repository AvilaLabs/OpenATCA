//! The vertical minimum of a pair of which the second aircraft alone is not approved for RVSM and
//! climbs to FL 290 (OA-CA-008). Every configuration value is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used)]

use oa_ca::*;
use oa_safety::inhibit::inhibits_new;
use oa_safety::net::state_table_new;

const S: i64 = 1_000_000_000;

fn config() -> CaConfig {
    let volume = Volume {
        area: Area::Box {
            lat_min_e7: -1,
            lat_max_e7: 1,
            lon_min_e7: -1,
            lon_max_e7: 1,
        },
        alt_lo_ft: -100_000,
        alt_hi_ft: 100_000,
        h_m: 9_260.0,
        v_ft: 1_000.0,
    };
    CaConfig {
        max_tracks: 4,
        max_open: 4,
        max_candidates: 16,
        look_ahead_ns: 120 * S,
        hysteresis_ns: 120 * S,
        work_budget: 1_000_000,
        eval_budget: 10_000,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 10_000.0,
        default_volume: volume,
        volumes: [volume; MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
        vrate_bound_fpm: DEFAULT_VRATE_BOUND_FPM,
    }
}

/// Whether two aircraft head on, 10 km apart, are in conflict: the first level at 31,500 ft, the second
/// climbing from 28,000 ft at 1,500 ft a minute.
fn in_conflict(second_not_approved: bool) -> bool {
    let track = |addr, lon_deg, vel_east_mps| CaTrack {
        lon_deg,
        addr,
        vel_east_mps,
        r95_m: 50.0,
        ground: AIRBORNE,
        ..CaTrack::BARE
    };
    let mut rows = [track(1, -0.045, 100.0), track(2, 0.045, -100.0)];
    (rows[0].alt_ft, rows[0].vrate_fpm) = (31_500.0, 0.0);
    (rows[1].alt_ft, rows[1].vrate_fpm) = (28_000.0, 1_500.0);
    rows[1].no_rvsm = second_not_approved;
    let out = ca_cycle_with_inhibits(
        &mut ca_new(&config()).unwrap(),
        S,
        &rows,
        &mut alert_log_new(8).unwrap(),
        &mut event_log_new(8).unwrap(),
        &mut state_table_new(200 * S, S).unwrap(),
        &mut inhibits_new(),
    );
    out.stats.in_conflict == 1
}

// Derivation: the second is at FL 290 in 40 s, 2,500 ft under the first and closing on it: 2,000 ft holds
// the pair from 60 s on, 1,000 ft not before 100 s, when the two are over 5 NM apart again.
// REQ: OA-CA-008
#[test]
fn the_second_aircraft_of_a_pair_is_held_to_2000_feet_where_it_climbs_to_fl_290() {
    assert!(!in_conflict(false));
    assert!(in_conflict(true));
}
