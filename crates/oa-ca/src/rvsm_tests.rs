//! The vertical minimum of a pair with an aircraft not approved for RVSM (OA-CA-008), in conflict
//! alert and in the probe. Every value below is a SYNTHETIC TEST VALUE.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use alloc::boxed::Box;

use oa_safety::inhibit::inhibits_new;
use oa_safety::net::state_table_new;

use crate::ahead::rvsm_in_reach;
use crate::cycle_equiv::config;
use crate::probe::{
    probe_pair_counting_skips, ProbeTrajectory, NO_PROBE_TIME_MS, PROBE_MAX_GAP_MS,
    PROBE_MAX_SAMPLES,
};
use crate::probe_minima::ProbeMinima;
use crate::types::{CaTrack, AIRBORNE, FIVE_NM_M};
use crate::{alert_log_new, ca_cycle_with_inhibits, ca_new, ca_open, event_log_new};

const S: i64 = 1_000_000_000;

/// Whether conflict alert has an alert open after one cycle of two aircraft head on, 10 km apart,
/// given as altitude, feet, vertical rate, feet per minute, and whether not approved for RVSM.
fn alerts(pair: [(f32, f32, bool); 2]) -> bool {
    alerts_aged(pair, 0)
}

/// The same with the first aircraft's altitude so many tenths of a second old, its rate known to within
/// 2,000 ft a minute.
fn alerts_aged(pair: [(f32, f32, bool); 2], age_ds: u16) -> bool {
    let mut cfg = config();
    cfg.default_volume.h_m = FIVE_NM_M;
    cfg.default_volume.v_ft = 1_000.0;
    cfg.n_volumes = 0;
    let rows = [(0, -0.045, 100.0), (1, 0.045, -100.0)].map(|(at, lon, east)| {
        let (alt_ft, vrate_fpm, no_rvsm) = pair[at];
        CaTrack {
            lon_deg: lon,
            addr: 1 + at as u32,
            vel_east_mps: east,
            r95_m: 50.0,
            alt_ft,
            vrate_fpm,
            ground: AIRBORNE,
            no_rvsm,
            alt_age_ds: if at == 0 { age_ds } else { 0 },
            bound_fpm: if at == 0 && age_ds != 0 { 2_000 } else { 0 },
            ..CaTrack::BARE
        }
    });
    let mut ca = ca_new(&cfg).unwrap();
    ca_cycle_with_inhibits(
        &mut ca,
        S,
        &rows,
        &mut alert_log_new(8).unwrap(),
        &mut event_log_new(8).unwrap(),
        &mut state_table_new(200 * S, S).unwrap(),
        &mut Box::new(inhibits_new()),
    );
    !ca_open(&ca).is_empty()
}

// REQ: OA-CA-008
#[test]
fn a_pair_at_fl290_with_an_aircraft_not_approved_is_held_to_2000_feet() {
    let level = |alt_ft, no_rvsm| (alt_ft, 0.0, no_rvsm);
    assert!(!alerts([level(30_000.0, false), level(31_500.0, false)]));
    assert!(alerts([level(30_000.0, true), level(31_500.0, false)]));
    assert!(alerts([level(30_000.0, false), level(31_500.0, true)]));
    // At FL 290 itself, down to 300 ft under it for the reading, and not an aircraft at FL 280.
    assert!(alerts([level(29_000.0, true), level(30_500.0, false)]));
    assert!(alerts([level(28_700.0, true), level(30_200.0, false)]));
    assert!(!alerts([level(28_000.0, true), level(29_500.0, false)]));
    // More than 2,000 ft apart.
    assert!(!alerts([level(30_000.0, true), level(32_200.0, false)]));
}

// Derivation: with no rate reported an aircraft may climb at the configuration's bound, 8,000 ft a minute, so
// at 20,000 ft it can be at 28,700 ft in 66 s, inside the look-ahead; level it is not there.
// REQ: OA-CA-008
#[test]
fn an_unknown_rate_counts_as_the_fastest_climb() {
    let track = |alt_ft, vrate_fpm, no_rvsm| CaTrack {
        alt_ft,
        vrate_fpm,
        no_rvsm,
        ..CaTrack::BARE
    };
    let ca = ca_new(&config()).unwrap();
    let above = track(35_000.0, 0.0, false);
    assert!(rvsm_in_reach(
        &ca,
        (&track(20_000.0, f32::NAN, true), &above)
    ));
    assert!(!rvsm_in_reach(&ca, (&track(20_000.0, 0.0, true), &above)));
}

// REQ: OA-CA-008
#[test]
fn the_larger_minimum_is_looked_for_where_a_climb_will_be() {
    // 28,000 ft climbing 1,500 ft a minute is at FL 290 in 40 s, 2,500 ft under the other and
    // closing on it: 2,000 ft holds it from 60 s on, 1,000 ft not before 100 s, when the two are
    // over 5 NM apart again.
    let above = (31_500.0, 0.0, false);
    assert!(!alerts([(28_000.0, 1_500.0, false), above]));
    assert!(alerts([(28_000.0, 1_500.0, true), above]));
}

// Derivation: 2,000 ft a minute over 15 s is 500 ft, so an altitude of 28,500 ft can be 29,000 ft by now,
// 1,400 ft under the other: inside 2,000 ft and not inside 1,000. Fresh, it is 200 ft under the floor.
// REQ: OA-CA-008
#[test]
fn an_aged_altitude_counts_as_moved_up_to_fl_290() {
    let pair = |no_rvsm| [(28_500.0, 0.0, no_rvsm), (30_400.0, 0.0, false)];
    assert!(alerts_aged(pair(true), 150));
    assert!(!alerts_aged(pair(false), 150));
    assert!(!alerts_aged(pair(true), 0));
}

/// The probe's first loss of two flights level one above the other for the whole horizon.
fn probe_loses(pair: [(i32, bool); 2]) -> bool {
    probe_loses_coasting(pair, [false; 2])
}

/// The same with each flight's track coasting or not.
fn probe_loses_coasting(pair: [(i32, bool); 2], coasting: [bool; 2]) -> bool {
    let fly = |at: usize| {
        let (alt_ft, no_rvsm) = pair[at];
        let mut out = ProbeTrajectory {
            gufi: [1 + at as u8; 16],
            aircraft_address: 1 + at as u32,
            centre: *b"KZNY",
            plan_id: *b"PLAN1\0\0\0\0\0\0\0",
            r95_mm: 0,
            state_ms: 1_000_000,
            sample_count: 41,
            no_rvsm: u8::from(no_rvsm),
            coasting: u8::from(coasting[at]),
            reserved_sample_count: [0; 4],
            time_ms: [0; PROBE_MAX_SAMPLES],
            lat_e7: [400_000_000; PROBE_MAX_SAMPLES],
            lon_e7: [-900_000_000; PROBE_MAX_SAMPLES],
            altitude_ft: [alt_ft; PROBE_MAX_SAMPLES],
        };
        for step in 0..41_u8 {
            out.time_ms[usize::from(step)] = 1_000_000 + i64::from(step) * PROBE_MAX_GAP_MS;
        }
        out
    };
    let (out, _) = probe_pair_counting_skips(&fly(0), &fly(1), &ProbeMinima::UNIFORM);
    out.first_loss_ms != NO_PROBE_TIME_MS
}

// REQ: OA-CA-008
#[test]
fn the_probe_holds_the_same_pair_to_2000_feet() {
    assert!(!probe_loses([(30_000, false), (31_500, false)]));
    assert!(probe_loses([(30_000, true), (31_500, false)]));
    assert!(probe_loses([(30_000, false), (31_500, true)]));
    assert!(!probe_loses([(28_000, true), (29_500, false)]));
}

// Derivation: without a volume the probe's vertical minimum is 1,000 ft, strict. A pair 1,050 ft
// apart is clear; with one track coasting it is 1,100 ft and lost, and with both 1,200 ft, so 1,150 ft
// is lost only then. Conflict alert widens by the same allowance for each such track.
// REQ: OA-REG-073
#[test]
fn the_probe_widens_for_a_coasting_track_as_conflict_alert_does() {
    let pair = |gap| [(31_000, false), (31_000 + gap, false)];
    assert!(!probe_loses_coasting(pair(1_050), [false, false]));
    assert!(probe_loses_coasting(pair(1_050), [true, false]));
    assert!(probe_loses_coasting(pair(1_050), [false, true]));
    assert!(!probe_loses_coasting(pair(1_150), [true, false]));
    assert!(probe_loses_coasting(pair(1_150), [true, true]));
}
