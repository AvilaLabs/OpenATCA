//! An area inhibit and the vertical allowance of a coasting pair (OA-CA-035).
//! Every configuration value is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used)]

use oa_ca::*;
use oa_geo::aeqd::{frame_new, unproject};
use oa_safety::inhibit::{
    inhibit_create, inhibits_new, InhibitConfig, InhibitRequest, InhibitTable,
};
use oa_safety::net::{state_table_new, NetId, NET_COUNT};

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
        h_m: 5_000.0,
        v_ft: 300.0,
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

/// A place `east_m` metres east of 41.5 N, 88 W.
fn east(east_m: f64) -> (f64, f64) {
    unproject(&frame_new(41.5, -88.0), east_m, 0.0).unwrap()
}

fn track(addr: u32, east_m: f64, alt_ft: f32, vrate_fpm: f32, flags: u8) -> CaTrack {
    let (lat_deg, lon_deg) = east(east_m);
    CaTrack {
        lat_deg,
        lon_deg,
        addr,
        vel_east_mps: 100.0,
        vel_north_mps: 0.0,
        r95_m: 0.0,
        alt_ft,
        vrate_fpm,
        flags,
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: NO_TRACKER_RANGE,
    }
}

/// An area over both aircraft that ends `edge_m` metres east of 88 W and goes on for 100 s, with a notch
/// across their way from the first of `notch` to the second, metres east.
fn area_to(edge_m: f64, notch: (f64, f64)) -> InhibitTable {
    let policy = InhibitConfig {
        max_duration_ns: [Some(200 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let [edge, from, to] = [edge_m, notch.0, notch.1].map(|m| (east(m).1 * 1e7) as i32);
    let request = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &[
            (414_000_000, -884_000_000),
            (416_000_000, -884_000_000),
            (416_000_000, from),
            (414_500_000, from),
            (414_500_000, to),
            (416_000_000, to),
            (416_000_000, edge),
            (414_000_000, edge),
        ],
        alt_low_ft: 5_000,
        alt_high_ft: 15_000,
        start_ns: S,
        end_ns: 100 * S,
        reason: "SECTOR COORDINATION",
        author: "SUP A",
    };
    let mut inhibits = inhibits_new();
    inhibit_create(&mut inhibits, &policy, &request, S).unwrap();
    inhibits
}

/// No notch on the way: one west of both aircraft.
const WHOLE: (f64, f64) = (-20_000.0, -15_000.0);

/// The pair of these tests with the first aircraft `at_m` metres east of 88 W: level at 9,000 ft, and
/// the second 500 m behind it, `over_ft` over it, descending at 300 ft/min. Whether the alert is hidden.
fn pair_hidden(
    state: &mut CaState,
    inhibits: &mut InhibitTable,
    second: i64,
    (at_m, over_ft): (f64, f32),
    flags: (u8, u8),
) -> bool {
    let rows = [
        track(1, at_m, 9_000.0, 0.0, flags.0),
        track(2, at_m - 500.0, 9_000.0 + over_ft, -300.0, flags.1),
    ];
    let out = ca_cycle_with_inhibits(
        state,
        second * S,
        &rows,
        &mut alert_log_new(8).unwrap(),
        &mut event_log_new(8).unwrap(),
        &mut state_table_new(200 * S, S).unwrap(),
        inhibits,
    );
    assert_eq!(out.stats.in_conflict, 1, "{over_ft} ft over at {second} s");
    out.stats.suppressed == 1
}

// Derivation: the pair closes in height at 5 ft/s. From 800 ft over it is within 300 ft in 100 s, 10 km
// on, and within the 500 ft of two coasting tracks in 60 s, 6 km on. From 950 ft over the first is 130 s,
// past the 120 s looked ahead, the 400 ft of one such track are 110 s, 11 km on, and the 500 ft 90 s, 9 km
// on. From 1,010 ft over only the 500 ft are within it, 102 s and 10.2 km on. The area ends 8, 10, 12 or
// 20 km east of the first aircraft and must hold every loss there is.
// REQ: OA-CA-035
#[test]
fn an_area_hides_a_coasting_pair_only_with_the_loss_of_each_lesser_allowance() {
    for (over_ft, flags, edge_m, hidden) in [
        (800.0, (0, 0), 8_000.0, false),
        (800.0, (F_COAST, F_COAST), 8_000.0, false),
        (800.0, (F_UNCERTAIN, F_UNCERTAIN), 8_000.0, false),
        (800.0, (0, 0), 20_000.0, true),
        (800.0, (F_COAST, F_COAST), 20_000.0, true),
        (950.0, (F_COAST, F_UNCERTAIN), 10_000.0, false),
        (950.0, (0, F_UNCERTAIN), 10_000.0, false),
        (950.0, (F_COAST, F_UNCERTAIN), 12_000.0, true),
        (1_010.0, (F_COAST, F_COAST), 8_000.0, false),
        (1_010.0, (F_COAST, F_COAST), 12_000.0, true),
    ] {
        let mut state = ca_new(&config()).unwrap();
        let mut inhibits = area_to(edge_m, WHOLE);
        let is_hidden = pair_hidden(&mut state, &mut inhibits, 1, (0.0, over_ft), flags);
        assert_eq!(
            is_hidden, hidden,
            "{over_ft} ft over, flags {flags:?}, edge {edge_m} m"
        );
    }
}

// Derivation: the pair, 800 ft over, coasts in the first cycle and not after. 8 km from the end of the
// area, that holds only the loss of the whole allowance, 6 km on; the pair is then 6 km further west, its
// loss 4 km on and in the area. With a notch from 5 to 7 km, the area holds the losses 8 and 10 km on and
// not that one, and after the first cycle the only one there is. Either way the area may hide the pair
// 60 s after the cycle it let it go in and not before, as when it had hidden it first. A pair whose every
// loss it holds from the first is hidden at once. The last pair, 390 ft over with one track coasting, is
// within the 400 ft now and within 300 ft in 18 s, 1.8 km on and past an area that ends at 1 km: the
// area holds no loss to come, and the one that is now lets it go the same.
// REQ: OA-CA-035
#[test]
fn a_pair_shown_for_one_loss_of_several_is_not_hidden_for_60_s() {
    let let_go = [false, false, false, true];
    let both = (F_COAST, F_COAST);
    for (over_ft, coasting, edge_m, notch, first_m, then_m, hidden) in [
        (800.0, both, 8_000.0, WHOLE, 0.0, -6_000.0, let_go),
        (800.0, both, 20_000.0, (5_000.0, 7_000.0), 0.0, 0.0, let_go),
        (800.0, both, 8_000.0, WHOLE, -6_000.0, -6_000.0, [true; 4]),
        (390.0, (F_COAST, 0), 1_000.0, WHOLE, 0.0, -6_000.0, let_go),
    ] {
        let mut state = ca_new(&config()).unwrap();
        let mut inhibits = area_to(edge_m, notch);
        let is_hidden = [1, 2, 60, 61].map(|second| {
            let (at_m, flags) = match second {
                1 => (first_m, coasting),
                _ => (then_m, (0, 0)),
            };
            pair_hidden(&mut state, &mut inhibits, second, (at_m, over_ft), flags)
        });
        assert_eq!(
            is_hidden, hidden,
            "{over_ft} ft over, edge {edge_m} m, notch {notch:?}"
        );
    }
}
