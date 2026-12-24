//! Conflict alert: the solvers, the effective minima, the unknown-altitude rules, the volumes,
//! the grid against brute force, the budgets and the published state, the alert lifecycle,
//! determinism. Every configuration value below is a SYNTHETIC TEST VALUE: none is an ERAM,
//! STARS or 7110.65 number.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_ca::solve::*;
use oa_ca::*;
use oa_geo::aeqd::{frame_new, unproject};
use oa_safety::inhibit::{
    inhibit_config_none, inhibit_create, inhibits_new, pair_suppress_create, suppressed_log,
    InhibitConfig, InhibitRequest,
};
use oa_safety::net::{
    net_status, state_table_new, NetId, NetReport, NetState, Reason, StateTable, NET_COUNT,
};

const S: i64 = 1_000_000_000;
/// No range round the tracker's rate (OA-CA-087).
const NO_TRACKER: (i16, u16) = (0, NO_TRACKER_RANGE);
const BASE: (f64, f64) = (41.5, -88.0);

/// Synthetic test volume.
fn vol(h_m: f64, v_ft: f64) -> Volume {
    Volume {
        area: Area::Box {
            lat_min_e7: -1,
            lat_max_e7: 1,
            lon_min_e7: -1,
            lon_max_e7: 1,
        },
        alt_lo_ft: -100_000,
        alt_hi_ft: 100_000,
        h_m,
        v_ft,
    }
}

/// Synthetic test configuration: look-ahead 120 s, default volume 5,000 m and 300 ft.
fn cfg() -> CaConfig {
    CaConfig {
        max_tracks: 512,
        max_open: 512,
        max_candidates: 4096,
        look_ahead_ns: 120 * S,
        hysteresis_ns: 5 * S,
        vrate_bound_fpm: 8_000.0,
        work_budget: 1_000_000,
        eval_budget: 10_000,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 10_000.0,
        default_volume: vol(5000.0, 300.0),
        volumes: [vol(1.0, 1.0); MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
    }
}

fn place(x: f64, y: f64) -> (f64, f64) {
    unproject(&frame_new(BASE.0, BASE.1), x, y).unwrap()
}

/// A track at `(x, y)` metres from the base point, moving `(ve, vn)` m/s, at `alt` ft level.
fn trk(addr: u32, x: f64, y: f64, ve: f32, vn: f32, alt: f32) -> CaTrack {
    let (lat, lon) = place(x, y);
    CaTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: ve,
        vel_north_mps: vn,
        r95_m: 0.0,
        alt_ft: alt,
        vrate_fpm: if alt.is_nan() { f32::NAN } else { 0.0 },
        flags: 0,
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

struct Rig {
    st: CaState,
    alerts: AlertLog,
    events: EventLog,
    net: StateTable,
}

fn rig_with(c: &CaConfig) -> Rig {
    Rig {
        st: ca_new(c).unwrap(),
        alerts: alert_log_new(256).unwrap(),
        events: event_log_new(256).unwrap(),
        net: state_table_new(10 * S, S).unwrap(),
    }
}

fn rig() -> Rig {
    rig_with(&cfg())
}

fn step(r: &mut Rig, t_s: i64, rows: &[CaTrack]) -> CycleOut {
    ca_cycle(
        &mut r.st,
        t_s * S,
        rows,
        &mut r.alerts,
        &mut r.events,
        &mut r.net,
    )
}

/// Head-on pair on one line, 40 km apart, closing at 400 m/s, same altitude.
fn head_on(alt_b: f32) -> [CaTrack; 2] {
    [
        trk(1, -20_000.0, 0.0, 200.0, 0.0, 10_000.0),
        trk(2, 20_000.0, 0.0, -200.0, 0.0, alt_b),
    ]
}

// REQ: OA-CA-001
#[test]
fn the_horizontal_interval_is_the_solved_quadratic_with_strict_edges() {
    // Head on: 40 km, closing 400 m/s, limit 5 km: inside from (40000 - 5000) / 400 = 87.5 s
    // until it has passed through, clipped to the look-ahead.
    let s = horizontal_span(-40_000.0, 0.0, 400.0, 0.0, 5000.0, 120.0).unwrap();
    assert!((s.lo - 87.5).abs() < 1e-9 && (s.hi - 112.5).abs() < 1e-9 && !s.now);
    // Clipped at the look-ahead.
    let s = horizontal_span(-40_000.0, 0.0, 400.0, 0.0, 5000.0, 100.0).unwrap();
    assert!((s.hi - 100.0).abs() < 1e-12);
    // Not reached in the look-ahead.
    assert!(horizontal_span(-40_000.0, 0.0, 400.0, 0.0, 5000.0, 80.0).is_none());
    // Moving away.
    assert!(horizontal_span(40_000.0, 0.0, 400.0, 0.0, 5000.0, 120.0).is_none());
    // A pass at exactly the limit (tangent) is not inside; a metre inside is.
    assert!(horizontal_span(-40_000.0, 5000.0, 400.0, 0.0, 5000.0, 120.0).is_none());
    let s = horizontal_span(-40_000.0, 4999.0, 400.0, 0.0, 5000.0, 120.0).unwrap();
    assert!(s.lo < s.hi && !s.now);
    // Inside now: current, from zero.
    let s = horizontal_span(1000.0, 0.0, 100.0, 0.0, 5000.0, 120.0).unwrap();
    assert!(s.now && s.lo == 0.0);
    // Exactly at the limit now is not inside now.
    let s = horizontal_span(5000.0, 0.0, -100.0, 0.0, 5000.0, 120.0).unwrap();
    assert!(!s.now);
    // Zero relative velocity: inside for the whole look-ahead or never.
    let s = horizontal_span(1000.0, 0.0, 0.0, 0.0, 5000.0, 120.0).unwrap();
    assert!(s.now && s.lo == 0.0 && s.hi == 120.0);
    assert!(horizontal_span(5000.0, 0.0, 0.0, 0.0, 5000.0, 120.0).is_none());
    assert!(horizontal_span(9000.0, 0.0, 0.0, 0.0, 5000.0, 120.0).is_none());
    // Below the stationary threshold counts as zero.
    assert!(horizontal_span(9000.0, 0.0, 4.0e-5, 0.0, 5000.0, 120.0).is_none());
    // Miss distance over the look-ahead: zero for a head-on, the offset for a parallel pass, the
    // end of the look-ahead when the closest approach is later.
    assert!(horizontal_miss(-40_000.0, 0.0, 400.0, 0.0, 120.0) < 1e-9);
    assert!((horizontal_miss(-40_000.0, 700.0, 400.0, 0.0, 120.0) - 700.0).abs() < 1e-9);
    assert!((horizontal_miss(-80_000.0, 0.0, 400.0, 0.0, 120.0) - 32_000.0).abs() < 1e-9);
}

// REQ: OA-CA-002
#[test]
fn the_vertical_interval_is_linear_with_strict_edges_and_a_level_case() {
    // Level 1,000 ft apart with a 300 ft limit: never; 299 ft apart: always.
    assert!(vertical_span(1000.0, 0.0, 300.0, 120.0).is_none());
    assert!(vertical_span(300.0, 0.0, 300.0, 120.0).is_none());
    let s = vertical_span(299.0, 0.0, 300.0, 120.0).unwrap();
    assert!(s.now && s.lo == 0.0 && s.hi == 120.0);
    // Closing at 10 ft/s from 1,000 ft: inside the 300 ft limit from 70 s to 130 s.
    let s = vertical_span(-1000.0, 10.0, 300.0, 120.0).unwrap();
    assert!((s.lo - 70.0).abs() < 1e-9 && (s.hi - 120.0).abs() < 1e-9 && !s.now);
    // The same with the signs reversed.
    let s = vertical_span(1000.0, -10.0, 300.0, 120.0).unwrap();
    assert!((s.lo - 70.0).abs() < 1e-9);
    // Too slow to arrive in the look-ahead; moving apart.
    assert!(vertical_span(-1000.0, 5.0, 300.0, 120.0).is_none());
    assert!(vertical_span(-1000.0, -10.0, 300.0, 120.0).is_none());
    // Vertical miss: crossing gives zero, level gives the offset, a pass that has not reached it
    // gives the end value.
    assert_eq!(vertical_miss(-1000.0, 10.0, 120.0), 0.0);
    assert_eq!(vertical_miss(500.0, 0.0, 120.0), 500.0);
    assert!((vertical_miss(-2000.0, 10.0, 120.0) - 800.0).abs() < 1e-9);
}

// REQ: OA-CA-003
#[test]
fn a_prediction_reports_time_to_loss_the_misses_and_whether_the_loss_is_current() {
    let v = Vertical {
        dz_ft: 0.0,
        dvz_fps: 0.0,
        v_eff_ft: 300.0,
    };
    let p = predict(-40_000.0, 0.0, 400.0, 0.0, 5000.0, Some(&v), 120.0).unwrap();
    assert!((p.ttl_s - 87.5).abs() < 1e-9 && !p.now);
    assert!(p.h_miss_m < 1e-9 && p.v_miss_ft == 0.0);
    // Vertical convergence delays the start: the horizontal loss starts at 87.5 s but the
    // vertical one at 100 s (dz -1300 ft closing 10 ft/s to 300 ft).
    let v = Vertical {
        dz_ft: -1300.0,
        dvz_fps: 10.0,
        v_eff_ft: 300.0,
    };
    let p = predict(-40_000.0, 0.0, 400.0, 0.0, 5000.0, Some(&v), 120.0).unwrap();
    assert!((p.ttl_s - 100.0).abs() < 1e-9);
    // Horizontal and vertical losses that never overlap: no conflict.
    let v = Vertical {
        dz_ft: -2000.0,
        dvz_fps: 10.0,
        v_eff_ft: 300.0,
    };
    assert!(predict(-40_000.0, 0.0, 400.0, 0.0, 5000.0, Some(&v), 120.0).is_none());
    // Current loss: inside both now.
    let v = Vertical {
        dz_ft: 100.0,
        dvz_fps: 0.0,
        v_eff_ft: 300.0,
    };
    let p = predict(1000.0, 0.0, 10.0, 0.0, 5000.0, Some(&v), 120.0).unwrap();
    assert!(p.now && p.ttl_s == 0.0);
    // Through the cycle: the alert carries start, peak and the misses.
    let mut r = rig();
    step(&mut r, 0, &head_on(10_000.0));
    assert_eq!(ca_open_len(&r.st), 1);
    let a = ca_open(&r.st)[0];
    assert_eq!((a.addr_a, a.addr_b), (1, 2));
    assert!((a.ttl_first_s - 87.5).abs() < 0.5 && (a.ttl_peak_s - 87.5).abs() < 0.5);
    assert!(a.min_h_miss_m < 1.0 && a.min_v_miss_ft == 0.0);
    assert!((a.h_now_peak_m - 40_000.0).abs() < 10.0 && a.flags == 0);
    assert_eq!((a.ticks_conflict, a.ticks_current), (1, 0));
}

// REQ: OA-CA-004
#[test]
fn a_poor_track_widens_the_horizontal_minimum_by_its_95_percent_radius() {
    // Offset 7 km: a pass outside the 5 km minimum, so no alert for healthy tracks.
    let pass = |r95: f32, flags: u8| {
        let mut a = trk(1, -20_000.0, 7000.0, 200.0, 0.0, 10_000.0);
        let mut b = trk(2, 20_000.0, 0.0, -200.0, 0.0, 10_000.0);
        a.r95_m = r95;
        b.r95_m = r95;
        a.flags = flags;
        let mut r = rig();
        step(&mut r, 0, &[a, b]);
        ca_open_len(&r.st)
    };
    assert_eq!(pass(0.0, 0), 0);
    assert_eq!(pass(500.0, 0), 0, "5 km + 1 km is under the 7 km offset");
    // The effective minimum is 5,000 + 2 x 1,100 = 7,200 m, more than the 7,000 m offset.
    assert_eq!(pass(1100.0, 0), 1);
    // An uncertain radius cannot hide a pair: a row with none usable takes the cap (counted).
    let mut a = trk(1, -20_000.0, 7000.0, 200.0, 0.0, 10_000.0);
    let b = trk(2, 20_000.0, 0.0, -200.0, 0.0, 10_000.0);
    a.r95_m = f32::NAN;
    let mut r = rig();
    let out = step(&mut r, 0, &[a, b]);
    assert_eq!(out.stats.r95_clamped, 1);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 1,
            ..
        }
    ));
    assert_eq!(ca_open_len(&r.st), 1);
}

// REQ: OA-CA-004
#[test]
fn the_production_cap_is_100_km_and_the_check_allows_no_more() {
    assert_eq!(R95_CAP_M, 100_000.0);
    assert_eq!(R95_CAP_M, MAX_RADIUS_M / 10.0);
    let at = |cap: f64| CaConfig {
        r95_cap_m: cap,
        ..cfg()
    };
    assert!(ca_check(&at(R95_CAP_M)).is_ok());
    assert_eq!(ca_check(&at(R95_CAP_M + 1.0)).unwrap_err(), "r95_cap_m");
    assert_eq!(ca_check(&at(R95_CAP_M * 2.0)).unwrap_err(), "r95_cap_m");
}

// REQ: OA-CA-004
#[test]
fn a_radius_is_held_to_the_cap_only_above_it() {
    // At the production cap, a radius of 99,999 m and exactly 100,000 m is used as it is and not
    // counted; 100,001 m is held to the cap and counted once. A lone row is enough.
    let c = CaConfig {
        r95_cap_m: R95_CAP_M,
        ..cfg()
    };
    for (radius, clamped) in [
        (99_999.0_f32, 0),
        (100_000.0, 0),
        (100_001.0, 1),
        (250_000.0, 1),
    ] {
        let mut row = trk(1, 0.0, 0.0, 200.0, 0.0, 10_000.0);
        row.r95_m = radius;
        let mut r = rig_with(&c);
        let out = step(&mut r, 0, &[row]);
        assert_eq!(out.stats.r95_clamped, clamped, "radius {radius}");
        assert_eq!(out.input_short, clamped, "radius {radius}");
    }
}

// REQ: OA-CA-004
#[test]
fn a_row_held_to_the_cap_is_marked_for_its_address_and_a_row_at_the_cap_is_not() {
    // The mark is per track: address 2 is above the cap by one metre and 3 is exactly at it. A row
    // the shell gives with the mark already set is cleared and marked only if it is clamped, and
    // the alert flags carry nothing of it.
    let c = CaConfig {
        r95_cap_m: R95_CAP_M,
        ..cfg()
    };
    let mut rows = [
        trk(1, 0.0, 0.0, 200.0, 0.0, 10_000.0),
        trk(2, 0.0, 1.0, 200.0, 0.0, 10_000.0),
        trk(3, 0.0, 2.0, 200.0, 0.0, 10_000.0),
        trk(4, 0.0, 3.0, 200.0, 0.0, 10_000.0),
    ];
    rows[0].r95_m = 1.0;
    rows[0].flags = F_R95_CLAMPED;
    rows[1].r95_m = 100_001.0;
    rows[2].r95_m = 100_000.0;
    rows[3].r95_m = f32::NAN;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &rows);
    assert_eq!(out.stats.r95_clamped, 2);
    assert_eq!(ca_clamped(&r.st).collect::<Vec<_>>(), [2, 4]);
    // The next cycle with nothing above the cap marks nothing.
    rows[1].r95_m = 100_000.0;
    rows[3].r95_m = 1.0;
    let out = step(&mut r, 1, &rows);
    assert_eq!(out.stats.r95_clamped, 0);
    assert_eq!(ca_clamped(&r.st).count(), 0);
}

// REQ: OA-CA-004
#[test]
fn radius_capping_alone_is_reported_without_suppressing_healthy_pair_evaluation() {
    // Two independent head-on pairs: one healthy pair and one with a radius above the configured
    // cap. The rows remain usable, the healthy pair is still evaluated, and only the cap is
    // counted as the input shortfall.
    let mut rows = [
        trk(1, -20_000.0, 0.0, 200.0, 0.0, 10_000.0),
        trk(2, 20_000.0, 0.0, -200.0, 0.0, 10_000.0),
        trk(3, 80_000.0, 0.0, 200.0, 0.0, 10_000.0),
        trk(4, 120_000.0, 0.0, -200.0, 0.0, 10_000.0),
    ];
    rows[2].r95_m = 30_000.0;

    let mut r = rig();
    let out = step(&mut r, 0, &rows);
    assert_eq!(out.stats.r95_clamped, 1);
    assert_eq!((out.work_short, out.input_short), (0, 1));
    assert_eq!(out.stats.not_evaluated, 0);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::RadiusCapped,
            area: oa_safety::net::Area::Whole,
            count: 1,
        }
    ));
    let healthy = ca_open(&r.st)
        .iter()
        .find(|a| a.addr_a == 1 && a.addr_b == 2)
        .expect("healthy pair remains evaluated");
    let capped = ca_open(&r.st)
        .iter()
        .find(|a| a.addr_a == 3 && a.addr_b == 4)
        .expect("capped pair remains evaluated");
    assert_eq!(healthy.h_eff_m, 5_000.0);
    assert_eq!(
        capped.h_eff_m, 25_000.0,
        "the configured 20 km cap is applied"
    );

    // A cap combined with actual upstream loss keeps the generic missing-input reason.
    let mut mixed = rig();
    ca_note_lost_input(&mut mixed.st, 1);
    let out = step(&mut mixed, 0, &rows);
    assert_eq!(out.input_short, 2);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 2,
            ..
        }
    ));

    // A finite over-cap radius mixed with an unusable one is also generic input missing.
    let mut cap_and_invalid = rows;
    cap_and_invalid[0].r95_m = f32::NAN;
    let mut mixed = rig();
    let out = step(&mut mixed, 0, &cap_and_invalid);
    assert_eq!(out.stats.r95_clamped, 2);
    assert_eq!(out.input_short, 2);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 2,
            ..
        }
    ));

    // Work shortfalls retain their higher-priority reason when radius capping is also present.
    let report = net_report_of(&CycleStats {
        r95_clamped: 1,
        not_evaluated: 2,
        ..CycleStats::default()
    });
    assert!(matches!(
        report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            count: 3,
            ..
        }
    ));
}

#[test]
fn upstream_loss_counts_saturate_without_hiding_missing_input() {
    let mut r = rig();
    let mut capped = trk(1, 0.0, 0.0, 0.0, 0.0, 20_000.0);
    capped.r95_m = 21_000.0;
    for (time, lost) in [(0, u64::MAX), (S, 1)] {
        ca_note_lost_input(&mut r.st, lost);
        let out = step(&mut r, time, &[capped]);
        assert_eq!(out.input_short, lost.saturating_add(1));
        assert!(matches!(
            out.report,
            NetReport::Degraded {
                reason: Reason::InputMissing,
                count,
                ..
            } if count == u32::try_from(lost.saturating_add(1)).unwrap_or(u32::MAX)
        ));
    }
    assert_eq!(ca_totals(&r.st).rows_lost_upstream, u64::MAX);
}

// REQ: OA-CA-005
#[test]
fn a_coasting_or_uncertain_track_widens_the_vertical_minimum_and_is_flagged() {
    // 350 ft apart against a 300 ft limit: no alert; with one coasting track the limit is 400 ft.
    let run = |fa: u8, fb: u8| {
        let mut p = head_on(10_350.0);
        p[0].flags = fa;
        p[1].flags = fb;
        let mut r = rig();
        step(&mut r, 0, &p);
        ca_finish(&mut r.st, &mut r.alerts, &mut r.net);
        r.alerts.items.clone()
    };
    assert!(run(0, 0).is_empty());
    let a = run(F_COAST, 0);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].flags & AF_COAST, AF_COAST);
    assert_eq!(a[0].v_eff_ft, 400.0);
    let a = run(0, F_UNCERTAIN);
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].flags & AF_UNCERTAIN, AF_UNCERTAIN);
    // Two poor tracks: 300 + 2 x 100.
    let a = run(F_COAST, F_UNCERTAIN);
    assert_eq!(a[0].v_eff_ft, 500.0);
    assert_eq!(COAST_V_ALLOWANCE_FT, 100.0);
    // Radar-only and unconfirmed identity ride along as flags and change nothing else.
    let a = run(F_COAST | F_RADAR_ONLY, F_IDENTITY_UNCONFIRMED | F_UNCERTAIN);
    assert_eq!(
        a[0].flags & (AF_RADAR_ONLY | AF_IDENTITY_UNCONFIRMED),
        AF_RADAR_ONLY | AF_IDENTITY_UNCONFIRMED
    );
}

// REQ: OA-CA-006, OA-CA-021
#[test]
fn an_unknown_altitude_never_hides_a_horizontal_conflict_and_carries_alt_unknown() {
    for unknown in [(true, false), (false, true), (true, true)] {
        let mut p = head_on(30_000.0);
        // 20,000 ft apart: a known pair is no conflict at all.
        let mut known = rig();
        step(&mut known, 0, &p);
        assert_eq!(ca_open_len(&known.st), 0);
        if unknown.0 {
            p[0].alt_ft = f32::NAN;
            p[0].vrate_fpm = f32::NAN;
        }
        if unknown.1 {
            p[1].alt_ft = f32::NAN;
            p[1].vrate_fpm = f32::NAN;
        }
        let mut r = rig();
        let out = step(&mut r, 0, &p);
        assert_eq!(ca_open_len(&r.st), 1, "{unknown:?}");
        assert_eq!(out.stats.alt_unknown_pairs, 1);
        ca_finish(&mut r.st, &mut r.alerts, &mut r.net);
        let a = r.alerts.items[0];
        assert_eq!(a.flags & AF_ALT_UNKNOWN, AF_ALT_UNKNOWN);
        assert!(a.min_v_miss_ft.is_nan() && a.v_eff_ft.is_nan() && a.alt_ft.is_nan());
        assert!((a.ttl_peak_s - 87.5).abs() < 0.5, "{}", a.ttl_peak_s);
    }
    // A pair that is horizontally clear stays clear without an altitude.
    let mut p = [
        trk(1, -20_000.0, 30_000.0, 200.0, 0.0, f32::NAN),
        trk(2, 20_000.0, 0.0, -200.0, 0.0, 10_000.0),
    ];
    p[0].vrate_fpm = f32::NAN;
    let mut r = rig();
    step(&mut r, 0, &p);
    assert_eq!(ca_open_len(&r.st), 0);
}

// REQ: OA-CA-007
#[test]
fn a_track_that_loses_its_altitude_raises_one_event_per_loss_and_is_still_tested() {
    let mut r = rig();
    let with = |alt: f32| {
        let mut t = trk(7, 0.0, 0.0, 100.0, 0.0, alt);
        if alt.is_nan() {
            t.vrate_fpm = f32::NAN;
        }
        [t]
    };
    let mut raised = Vec::new();
    for (t, alt) in [
        (0, f32::NAN),
        (1, 9000.0),
        (2, f32::NAN),
        (3, f32::NAN),
        (4, 9100.0),
        (5, f32::NAN),
    ] {
        let out = step(&mut r, t, &with(alt));
        raised.push(out.stats.alt_lost);
    }
    // A track that never had an altitude raises nothing; each loss raises one event, once.
    assert_eq!(raised, vec![0, 0, 1, 0, 0, 1]);
    assert_eq!(r.events.items.len(), 2);
    assert_eq!(r.events.items[0].addr, 7);
    assert_eq!(r.events.items[0].last_alt_ft, 9000.0);
    assert_eq!(r.events.items[1].last_alt_ft, 9100.0);
    assert_eq!(r.events.items[1].t_ns, 5 * S);
    assert_eq!(ca_totals(&r.st).alt_lost, 2);
    // The event log is bounded and counts what it loses.
    let mut r = rig();
    r.events = event_log_new(1).unwrap();
    for (t, alt) in [(0, 9000.0), (1, f32::NAN), (2, 9000.0), (3, f32::NAN)] {
        let out = step(&mut r, t, &with(alt));
        if t == 3 {
            assert_eq!(out.stats.alt_lost_dropped, 1);
            assert!(matches!(
                out.report,
                NetReport::Degraded {
                    reason: Reason::BudgetExceeded,
                    count: 1,
                    ..
                }
            ));
        }
    }
    assert_eq!((r.events.items.len(), r.events.overflow), (1, 1));
    // A pair with the lost altitude takes part in the horizontal test at once.
    let mut r = rig();
    let mut p = head_on(30_000.0);
    step(&mut r, 0, &p);
    assert_eq!(ca_open_len(&r.st), 0);
    p[1].alt_ft = f32::NAN;
    p[1].vrate_fpm = f32::NAN;
    let out = step(&mut r, 1, &p);
    assert_eq!((out.stats.alt_lost, ca_open_len(&r.st)), (1, 1));
}

fn area_box() -> Area {
    Area::Box {
        lat_min_e7: 410_000_000,
        lat_max_e7: 420_000_000,
        lon_min_e7: -885_000_000,
        lon_max_e7: -875_000_000,
    }
}

// REQ: OA-CA-008
#[test]
fn the_volume_of_a_pair_is_the_one_holding_its_midpoint_and_altitude() {
    let mut c = cfg();
    // Synthetic: a low box with a small minimum, the same box above it with a larger one.
    c.volumes[0] = Volume {
        area: area_box(),
        alt_lo_ft: 0,
        alt_hi_ft: 18_000,
        h_m: 2000.0,
        v_ft: 200.0,
    };
    c.volumes[1] = Volume {
        area: area_box(),
        alt_lo_ft: 18_001,
        alt_hi_ft: 60_000,
        h_m: 6000.0,
        v_ft: 500.0,
    };
    c.n_volumes = 2;
    let (lat, lon) = (415_000_000, -880_000_000);
    assert_eq!(volume_minima(&c, lat, lon, Some(10_000.0)), (2000.0, 200.0));
    assert_eq!(volume_minima(&c, lat, lon, Some(18_000.0)), (2000.0, 200.0));
    assert_eq!(volume_minima(&c, lat, lon, Some(18_001.0)), (6000.0, 500.0));
    // Above every band, or outside every area: the default volume.
    assert_eq!(volume_minima(&c, lat, lon, Some(70_000.0)), (5000.0, 300.0));
    assert_eq!(
        volume_minima(&c, 300_000_000, lon, Some(10_000.0)),
        (5000.0, 300.0)
    );
    // An unknown altitude takes the larger minima of the volumes holding the point.
    assert_eq!(volume_minima(&c, lat, lon, None), (6000.0, 500.0));
    assert_eq!(volume_minima(&c, 300_000_000, lon, None), (5000.0, 300.0));
    // The default's 5 km is below 5 NM, so the scan reaches 5 NM (OA-CA-070).
    assert_eq!(volume_maxima(&c), (FIVE_NM_M, 500.0));
    // Whatever the altitude, an unknown one never gets a smaller minimum than a known one.
    for alt in [
        -500.0, 0.0, 10_000.0, 18_000.0, 18_001.0, 36_000.0, 60_000.0, 70_000.0,
    ] {
        for la in [lat, 300_000_000] {
            let k = volume_minima(&c, la, lon, Some(alt));
            let u = volume_minima(&c, la, lon, None);
            assert!(u.0 >= k.0 && u.1 >= k.1, "{alt} {la}: {u:?} < {k:?}");
        }
    }
    // Through a cycle: a pass 5,500 m abeam is clear in the low volume and in none of the others.
    let pass = |c: &CaConfig, alt: f32| {
        let mut p = [
            trk(1, -20_000.0, 5500.0, 200.0, 0.0, alt),
            trk(2, 20_000.0, 0.0, -200.0, 0.0, alt),
        ];
        if alt.is_nan() {
            p[0].vrate_fpm = f32::NAN;
            p[1].vrate_fpm = f32::NAN;
        }
        let mut r = rig_with(c);
        step(&mut r, 0, &p);
        ca_open_len(&r.st)
    };
    assert_eq!(pass(&c, 10_000.0), 0);
    assert_eq!(pass(&c, 20_000.0), 1);
    assert_eq!(pass(&c, 36_000.0), 1);
    assert_eq!(pass(&c, f32::NAN), 1);
    // A polygon of oa-safety is an area too (its edge is outside).
    let sq = oa_safety::geom::polygon_new(&[
        (410_000_000, -885_000_000),
        (420_000_000, -885_000_000),
        (420_000_000, -875_000_000),
        (410_000_000, -875_000_000),
    ])
    .unwrap();
    c.volumes[0].area = Area::Polygon(sq);
    assert_eq!(volume_minima(&c, lat, lon, Some(10_000.0)), (2000.0, 200.0));
    assert_eq!(
        volume_minima(&c, 420_000_000, lon, Some(10_000.0)),
        (5000.0, 300.0)
    );
}

// REQ: OA-CA-008
#[test]
fn a_three_nautical_mile_aircraft_alert_volume_overrides_the_five_nautical_mile_default() {
    let mut c = cfg();
    c.default_volume = vol(5.0 * 1852.0, 1000.0);
    c.volumes[0] = Volume {
        area: Area::Box {
            lat_min_e7: 415_000_000,
            lat_max_e7: 416_000_000,
            lon_min_e7: -882_500_000,
            lon_max_e7: -877_500_000,
        },
        alt_lo_ft: 0,
        alt_hi_ft: 40_000,
        h_m: 3.0 * 1852.0,
        v_ft: 1000.0,
    };
    c.n_volumes = 1;

    // The pair is 7,000 m apart at closest approach, between 3 NM and 5 NM. Both aircraft and
    // their midpoint are in the local area, which reaches 20.8 km east and west of the base;
    // shifting 30 km east takes one aircraft and the midpoint out of it.
    let run = |x: f64| {
        let mut r = rig_with(&c);
        let p = [
            trk(1, x - 20_000.0, 2500.0, 200.0, 0.0, 10_000.0),
            trk(2, x + 20_000.0, 9500.0, -200.0, 0.0, 10_000.0),
        ];
        step(&mut r, 0, &p);
        ca_open_len(&r.st)
    };
    assert_eq!(run(0.0), 0, "inside the local area: 7 km exceeds 3 NM");
    assert_eq!(run(30_000.0), 1, "outside: 7 km is within 5 NM");
}

// REQ: OA-CA-070
#[test]
fn a_track_not_eligible_for_three_miles_raises_a_three_mile_pair_to_five_and_never_lowers() {
    let mut c = cfg();
    c.default_volume = vol(5.0 * 1852.0, 1000.0);
    let three = Volume {
        area: area_box(),
        alt_lo_ft: 0,
        alt_hi_ft: 23_000,
        h_m: THREE_NM_M,
        v_ft: 1000.0,
    };
    c.volumes[0] = three;
    c.n_volumes = 1;
    let (lat, lon) = (415_000_000, -880_000_000);
    // One definition of the area: the volume holding the point and the altitude has 3 NM.
    assert!(in_three_nm_area(&c, lat, lon, 10_000.0));
    assert!(in_three_nm_area(&c, lat, lon, 23_000.0));
    assert!(!in_three_nm_area(&c, lat, lon, 23_001.0), "above the band");
    assert!(!in_three_nm_area(&c, 300_000_000, lon, 10_000.0), "outside");
    // The minimum: raised only in a 3 NM volume and only with an ineligible track.
    assert_eq!(
        pair_minima(&c, lat, lon, Some(10_000.0), false),
        (THREE_NM_M, 1000.0)
    );
    assert_eq!(
        pair_minima(&c, lat, lon, Some(10_000.0), true),
        (FIVE_NM_M, 1000.0)
    );
    // The scan radius covers the raised minimum.
    assert_eq!(volume_maxima(&c).0, FIVE_NM_M);
    // Every minimum below 5 NM is raised, 3 NM or not; 5 NM and above are untouched.
    for h in [2000.0, 4000.0, 5000.0, 5556.0, 9259.0] {
        c.volumes[0].h_m = h;
        assert_eq!(pair_minima(&c, lat, lon, Some(10_000.0), false).0, h);
        assert_eq!(pair_minima(&c, lat, lon, Some(10_000.0), true).0, FIVE_NM_M);
        assert!(has_reduced_minimum(&c) && in_reduced_position(&c, lat, lon));
        assert_eq!(volume_maxima(&c).0, FIVE_NM_M, "{h}");
    }
    for h in [9260.0, 12_000.0] {
        c.volumes[0].h_m = h;
        assert_eq!(pair_minima(&c, lat, lon, Some(10_000.0), true).0, h);
        assert!(!has_reduced_minimum(&c) && !in_reduced_position(&c, lat, lon));
    }
    // The 3 NM area of the display's ring is 3 NM within a metre and no other minimum.
    for (h, three) in [
        (5555.0, false),
        (5555.5, true),
        (5556.5, true),
        (5557.0, false),
    ] {
        c.volumes[0].h_m = h;
        assert_eq!(in_three_nm_area(&c, lat, lon, 10_000.0), three, "{h}");
    }
    // The scan radius is the larger of the 5 NM and every volume's: a larger minimum stays.
    c.volumes[0] = three;
    c.volumes[1] = vol(12_000.0, 1000.0);
    c.volumes[1].area = Area::Box {
        lat_min_e7: 1_000_000,
        lat_max_e7: 2_000_000,
        lon_min_e7: 1_000_000,
        lon_max_e7: 2_000_000,
    };
    c.n_volumes = 2;
    assert_eq!(volume_maxima(&c).0, 12_000.0);
    c.volumes[1].h_m = 7000.0;
    assert_eq!(volume_maxima(&c).0, FIVE_NM_M);
    c.n_volumes = 1;
    c.volumes[0] = three;
    // Through a cycle: a pass 7,000 m apart is clear for eligible tracks, an alert otherwise.
    let run = |flags_a: u8, flags_b: u8| {
        let mut r = rig_with(&c);
        let mut p = [
            trk(1, -20_000.0, 2500.0, 200.0, 0.0, 10_000.0),
            trk(2, 20_000.0, 9500.0, -200.0, 0.0, 10_000.0),
        ];
        p[0].flags = flags_a;
        p[1].flags = flags_b;
        step(&mut r, 0, &p);
        let n = ca_open_len(&r.st);
        let flags = ca_open(&r.st).first().map_or(0, |a| a.flags);
        (n, flags)
    };
    assert_eq!(run(0, 0), (0, 0));
    assert_eq!(run(F_SEP_INELIGIBLE, 0).0, 1, "either track raises it");
    assert_eq!(run(0, F_SEP_INELIGIBLE).0, 1);
    assert_eq!(run(F_SEP_INELIGIBLE, F_SEP_INELIGIBLE).0, 1);
    assert_eq!(
        run(F_SEP_INELIGIBLE, 0).1,
        0,
        "the bit is not a doubt flag of the alert"
    );
    // A pair at 24,000 and 22,000 ft has a mean of 23,000, the top of the band: the midpoint is in
    // the 3 NM volume and the upper track above it, so the pair is held at 5 NM (OA-CA-008), with
    // the shell's mark on the upper track or without it.
    assert!(in_reduced_position(&c, lat, lon));
    assert!(!in_reduced_position(&c, 300_000_000, lon));
    // (The vertical minimum is widened so that 2,000 ft apart counts as a loss of vertical separation.)
    let mut tall = c;
    tall.volumes[0].v_ft = 2500.0;
    let band_top = |flags: u8| {
        let mut r = rig_with(&tall);
        let mut p = [
            trk(1, -20_000.0, 2500.0, 200.0, 0.0, 24_000.0),
            trk(2, 20_000.0, 9500.0, -200.0, 0.0, 22_000.0),
        ];
        p[0].flags = flags;
        step(&mut r, 0, &p);
        ca_open_len(&r.st)
    };
    assert_eq!(band_top(0), 1);
    assert_eq!(band_top(F_SEP_INELIGIBLE), 1);
    // 9,500 m apart is outside 5 NM too: still clear.
    let mut r = rig_with(&c);
    let p = [
        trk(1, -20_000.0, 0.0, 200.0, 0.0, 10_000.0),
        trk(2, 20_000.0, 9500.0, -200.0, 0.0, 10_000.0),
    ];
    let mut q = p;
    q[0].flags = F_SEP_INELIGIBLE;
    step(&mut r, 0, &q);
    assert_eq!(ca_open_len(&r.st), 0);
}

// Derivation: the default volume covers every place the listed ones do not take, so a default
// below 5 NM is guarded everywhere, and a listed volume below 5 NM where it is.
// Derivation: the horizontal and the vertical minima each differ when a volume in use has another than
// the default volume; a volume past the count in use is none of the preset's.
// REQ: OA-CA-008
#[test]
fn the_minima_differ_only_when_a_volume_in_use_has_another() {
    let mut c = cfg();
    c.default_volume = vol(9260.0, 1000.0);
    c.volumes[0] = vol(5556.0, 1000.0);
    c.volumes[1] = vol(9260.0, 2000.0);
    for (in_use, differ) in [(0, (false, false)), (1, (true, false)), (2, (true, true))] {
        c.n_volumes = in_use;
        assert_eq!(minima_differ(&c), differ, "{in_use}");
    }
}

// REQ: OA-CA-070
#[test]
fn a_default_volume_below_five_miles_needs_both_tracks_eligible_too() {
    for h in [1300.0, THREE_NM_M, 7000.0] {
        let mut c = cfg();
        c.default_volume = vol(h, 1000.0);
        c.n_volumes = 0;
        let (lat, lon) = (415_000_000, -880_000_000);
        assert_eq!(pair_minima(&c, lat, lon, Some(10_000.0), false).0, h);
        assert_eq!(pair_minima(&c, lat, lon, Some(10_000.0), true).0, FIVE_NM_M);
        assert_eq!(pair_minima(&c, lat, lon, None, true).0, FIVE_NM_M);
        assert!(has_reduced_minimum(&c) && in_reduced_position(&c, 0, 0));
        assert_eq!(volume_maxima(&c).0, FIVE_NM_M);
        // Through a cycle: a pass 8,000 m apart alerts when either track is not eligible.
        let run = |flags: u8| {
            let mut r = rig_with(&c);
            let mut p = [
                trk(1, -20_000.0, 1000.0, 200.0, 0.0, 10_000.0),
                trk(2, 20_000.0, 9000.0, -200.0, 0.0, 10_000.0),
            ];
            p[0].flags = flags;
            step(&mut r, 0, &p);
            ca_open_len(&r.st)
        };
        assert_eq!(run(0), 0, "{h}");
        assert_eq!(run(F_SEP_INELIGIBLE), 1, "{h}");
    }
}

// ---- the minimum of a pair is taken at each aircraft and at the midpoint ----

/// Two aircraft on one meridian, level at `alts`, flying east together: aircraft 1 at the base
/// point and aircraft 2 `apart` metres north of it, so that the separation never changes and the
/// pair is in conflict in a cycle exactly when its minimum is over `apart`.
fn abreast(apart: f64, alts: [f32; 2]) -> [CaTrack; 2] {
    [
        trk(1, 0.0, 0.0, 200.0, 0.0, alts[0]),
        trk(2, 0.0, apart, 200.0, 0.0, alts[1]),
    ]
}

/// Whether the pair is in conflict in its first cycle, the same with the two addresses swapped.
fn in_conflict(c: &CaConfig, pair: [CaTrack; 2]) -> bool {
    let run = |rows: &[CaTrack]| step(&mut rig_with(c), 0, rows).stats.in_conflict == 1;
    let mut swapped = pair;
    (swapped[0].addr, swapped[1].addr) = (pair[1].addr, pair[0].addr);
    let (one, other) = (run(&pair), run(&swapped));
    assert_eq!(one, other, "the two aircraft swapped: {pair:?}");
    one
}

/// 3 NM in `area_box` from `alt_lo_ft` to `alt_hi_ft`, 5 NM elsewhere.
fn three_mile_band(alt_lo_ft: i32, alt_hi_ft: i32) -> CaConfig {
    let mut c = cfg();
    c.default_volume = vol(FIVE_NM_M, 1000.0);
    c.volumes[0] = Volume {
        area: area_box(),
        alt_lo_ft,
        alt_hi_ft,
        h_m: THREE_NM_M,
        v_ft: 1000.0,
    };
    c.n_volumes = 1;
    c
}

const FOUR_NM_M: f64 = 4.0 * 1852.0;

// Derivation: JO 7110.65BB 5-5-4 allows 3 NM within the area, so both aircraft have to be in it.
// At 10,300 and 9,500 ft the mean is 9,900, under the ceiling of 10,000, and one aircraft is over
// it: 5 NM, and 4 NM apart is a conflict.
// REQ: OA-CA-008, OA-CA-070
#[test]
fn a_pair_with_one_aircraft_over_the_ceiling_of_the_three_mile_area_is_judged_at_five() {
    let c = three_mile_band(-1000, 10_000);
    for (alts, conflict) in [
        ([10_300.0, 9_500.0], true),
        ([9_500.0, 10_300.0], true),
        ([10_001.0, 9_500.0], true),
        // Both in the area, the ceiling itself included: 3 NM.
        ([10_000.0, 9_500.0], false),
        ([9_900.0, 9_500.0], false),
        // Both over it.
        ([10_300.0, 10_400.0], true),
    ] {
        assert_eq!(
            in_conflict(&c, abreast(FOUR_NM_M, alts)),
            conflict,
            "{alts:?}"
        );
        // Over 5 NM apart no pair is in conflict, and under 3 NM every one is.
        assert!(!in_conflict(&c, abreast(9_300.0, alts)), "{alts:?}");
        assert!(in_conflict(&c, abreast(5_500.0, alts)), "{alts:?}");
    }
}

// Derivation: as at the ceiling. At 4,900 and 5,400 ft the mean, 5,150, is over the floor of 5,000.
// REQ: OA-CA-008, OA-CA-070
#[test]
fn a_pair_with_one_aircraft_under_the_floor_of_the_three_mile_area_is_judged_at_five() {
    let c = three_mile_band(5_000, 10_000);
    for (alts, conflict) in [
        ([4_900.0, 5_400.0], true),
        ([5_400.0, 4_900.0], true),
        ([4_999.0, 5_400.0], true),
        ([5_000.0, 5_400.0], false),
    ] {
        assert_eq!(
            in_conflict(&c, abreast(FOUR_NM_M, alts)),
            conflict,
            "{alts:?}"
        );
    }
}

// Derivation: the default is 3 NM and the 5 NM volume ends 100 m north of aircraft 1. Aircraft 2
// and the midpoint are north of its edge.
// REQ: OA-CA-008, OA-CA-070
#[test]
fn a_pair_with_one_aircraft_in_a_five_mile_volume_is_judged_at_five_though_its_midpoint_is_not() {
    let edge = |y: f64| (place(0.0, y).0 * 1.0e7) as i32;
    let mut c = cfg();
    c.default_volume = vol(THREE_NM_M, 1000.0);
    let south_of = |y: f64| Volume {
        area: Area::Box {
            lat_min_e7: 410_000_000,
            lat_max_e7: edge(y),
            lon_min_e7: -885_000_000,
            lon_max_e7: -875_000_000,
        },
        ..vol(FIVE_NM_M, 1000.0)
    };
    c.n_volumes = 1;
    let level = [9_000.0, 9_000.0];
    c.volumes[0] = south_of(100.0);
    assert!(in_conflict(&c, abreast(FOUR_NM_M, level)));
    // The other way about: aircraft 2 alone is in it, the area starting 100 m south of it.
    c.volumes[0].area = Area::Box {
        lat_min_e7: edge(FOUR_NM_M - 100.0),
        lat_max_e7: 420_000_000,
        lon_min_e7: -885_000_000,
        lon_max_e7: -875_000_000,
    };
    assert!(in_conflict(&c, abreast(FOUR_NM_M, level)));
    // Neither in it: 3 NM.
    c.volumes[0] = south_of(-100.0);
    assert!(!in_conflict(&c, abreast(FOUR_NM_M, level)));
    // The first volume of the list that holds an aircraft is its own: 3 NM named first over the
    // same place takes it, named second does not.
    c.volumes[0] = south_of(100.0);
    c.volumes[1] = Volume {
        h_m: THREE_NM_M,
        ..south_of(100.0)
    };
    c.n_volumes = 2;
    assert!(in_conflict(&c, abreast(FOUR_NM_M, level)));
    c.volumes.swap(0, 1);
    assert!(!in_conflict(&c, abreast(FOUR_NM_M, level)));
}

// Derivation: aircraft 2 goes from 10,300 to 9,700 ft at 600 ft/min, 10 ft each cycle of 1 s, within
// 1,000 ft of aircraft 1 at 9,500 all through: 5 NM until it is at the ceiling of 10,000, and 3 NM from there.
// Climbing back it is over the ceiling within 30 s, in the look-ahead from the first cycle: 5 NM throughout.
// REQ: OA-CA-008, OA-CA-070
#[test]
fn a_descent_through_the_ceiling_is_held_at_five_until_the_aircraft_is_in_the_area() {
    let c = three_mile_band(-1000, 10_000);
    for (rate, expected) in [(-600.0f32, [31, 30]), (600.0, [0, 61])] {
        let mut r = rig_with(&c);
        let mut cycles = [0, 0];
        for t in 0..=60 {
            let down = 10.0 * t as f32;
            let alt = if rate < 0.0 {
                10_300.0 - down
            } else {
                9_700.0 + down
            };
            let mut rows = abreast(FOUR_NM_M, [9_500.0, alt]);
            rows[1].vrate_fpm = rate;
            let out = step(&mut r, t, &rows);
            assert_eq!(out.stats.evaluated, 1, "{alt}");
            let five = alt > 10_000.0 || rate > 0.0;
            assert_eq!(out.stats.in_conflict, u64::from(five), "{alt}");
            cycles[usize::from(five)] += 1;
        }
        assert_eq!(cycles, expected);
    }
}

/// 1,000 ft up to and including FL 410 and 2,000 ft above it in `area_box`, 5 NM throughout: the
/// minima of JO 7110.65BB 4-5-1a and c, as a preset states them.
fn fl_410() -> CaConfig {
    let mut c = cfg();
    c.default_volume = vol(FIVE_NM_M, 1000.0);
    c.volumes[0] = Volume {
        area: area_box(),
        alt_lo_ft: 41_001,
        alt_hi_ft: 60_000,
        h_m: FIVE_NM_M,
        v_ft: 2000.0,
    };
    c.n_volumes = 1;
    c
}

// Derivation: JO 7110.65BB 4-5-1 gives 1,000 ft "Up to and including FL 410" and 2,000 ft "Above FL
// 410". 41,500 and 40,300 ft are 1,200 ft apart, and their mean, 40,900, is under the level: the
// pair has one aircraft above it, so 2,000 ft. The edge is strict: 2,000 ft apart is no conflict.
// REQ: OA-CA-008
#[test]
fn a_pair_with_one_aircraft_above_fl_410_is_judged_at_two_thousand_feet() {
    let c = fl_410();
    for (alts, conflict) in [
        ([41_500.0, 40_300.0], true),
        ([40_300.0, 41_500.0], true),
        ([41_500.0, 39_501.0], true),
        ([41_500.0, 39_500.0], false),
        ([41_001.0, 39_900.0], true),
        // Neither above it, FL 410 itself included: 1,000 ft.
        ([41_000.0, 40_001.0], true),
        ([41_000.0, 40_000.0], false),
        ([41_000.0, 39_900.0], false),
        ([36_000.0, 35_000.0], false),
        // Both above it, and FL 410 with the next level assigned above it, FL 430.
        ([43_000.0, 41_500.0], true),
        ([45_000.0, 43_000.0], false),
        ([43_000.0, 41_000.0], false),
        ([42_900.0, 41_000.0], true),
    ] {
        assert_eq!(
            in_conflict(&c, abreast(FOUR_NM_M, alts)),
            conflict,
            "{alts:?}"
        );
        // Over 5 NM apart no altitude makes a conflict.
        assert!(!in_conflict(&c, abreast(9_300.0, alts)), "{alts:?}");
    }
}

// Derivation: the volume of 2,000 ft ends 100 m north of aircraft 1, or starts 100 m south of
// aircraft 2. The midpoint is out of it both times; the pair is level, 1,500 ft apart.
// REQ: OA-CA-008
#[test]
fn the_vertical_minimum_of_a_place_only_one_aircraft_is_in_holds_for_the_pair() {
    let edge = |y: f64| (place(0.0, y).0 * 1.0e7) as i32;
    let mut c = cfg();
    c.default_volume = vol(FIVE_NM_M, 1000.0);
    c.n_volumes = 1;
    let apart = [9_000.0, 10_500.0];
    for (south, north, conflict) in [
        (410_000_000, edge(100.0), true),
        (edge(FOUR_NM_M - 100.0), 420_000_000, true),
        (410_000_000, edge(-100.0), false),
        (edge(FOUR_NM_M + 100.0), 420_000_000, false),
        // The midpoint alone is in it: its lookup stays.
        (
            edge(FOUR_NM_M / 2.0 - 100.0),
            edge(FOUR_NM_M / 2.0 + 100.0),
            true,
        ),
    ] {
        c.volumes[0] = Volume {
            area: Area::Box {
                lat_min_e7: south,
                lat_max_e7: north,
                lon_min_e7: -885_000_000,
                lon_max_e7: -875_000_000,
            },
            ..vol(FIVE_NM_M, 2000.0)
        };
        assert_eq!(
            in_conflict(&c, abreast(FOUR_NM_M, apart)),
            conflict,
            "{south} {north}"
        );
    }
}

// Derivation: aircraft 2 climbs away from aircraft 1, level at 39,500 ft, at 10 ft every 10 s from 40,700
// to 41,300 ft: clear of 1,000 ft, not of 2,000. The 120 s look-ahead has the band, from 41,001 ft in whole
// feet, in it from over 40,880 ft: a loss at its very end is none.
// REQ: OA-CA-008, OA-CA-070
#[test]
fn a_climb_away_through_fl_410_is_judged_at_two_thousand_feet_a_look_ahead_before_the_level() {
    let c = fl_410();
    let mut r = rig_with(&c);
    let mut cycles = [0, 0];
    for t in 0..=60 {
        let alt = 40_700.0 + 10.0 * t as f32;
        let mut rows = abreast(FOUR_NM_M, [39_500.0, alt]);
        rows[1].vrate_fpm = 60.0;
        let out = step(&mut r, 10 * t, &rows);
        assert_eq!(out.stats.evaluated + out.stats.pairs_skipped_vertical, 1);
        assert_eq!(out.stats.in_conflict, u64::from(alt > 40_880.0), "{alt}");
        cycles[usize::from(alt > 40_880.0)] += 1;
    }
    assert_eq!(cycles, [19, 42]);
}

// Derivation: aircraft 1 is where a 5 NM volume from 18,000 ft up is named, aircraft 2 and the
// midpoint are not, and 3 NM is the default. Known at 9,000 ft aircraft 1 is under the volume;
// unknown, it may be in it. Unknown for aircraft 2 it changes nothing.
// REQ: OA-CA-006, OA-CA-008
#[test]
fn an_aircraft_of_unknown_altitude_has_the_largest_minimum_of_where_it_is() {
    let mut c = cfg();
    c.default_volume = vol(THREE_NM_M, 1000.0);
    c.volumes[0] = Volume {
        area: Area::Box {
            lat_min_e7: 410_000_000,
            lat_max_e7: (place(0.0, 100.0).0 * 1.0e7) as i32,
            lon_min_e7: -885_000_000,
            lon_max_e7: -875_000_000,
        },
        alt_lo_ft: 18_000,
        alt_hi_ft: 60_000,
        h_m: FIVE_NM_M,
        v_ft: 1000.0,
    };
    c.n_volumes = 1;
    for (alts, conflict) in [
        ([9_000.0, 9_000.0], false),
        ([f32::NAN, 9_000.0], true),
        ([9_000.0, f32::NAN], false),
        ([f32::NAN, f32::NAN], true),
    ] {
        assert_eq!(
            in_conflict(&c, abreast(FOUR_NM_M, alts)),
            conflict,
            "{alts:?}"
        );
    }
}

// Derivation: aircraft 1 alone is in a volume of 12,000 m, over the default 3 NM and over the
// 5 NM an ineligible track is given; the pair stands 11,900 m apart. The candidate scan has to
// find it and the evaluation judge it at 12,000 m, whatever order the budget puts it in.
// REQ: OA-CA-008, OA-CA-009, OA-CA-010
#[test]
fn the_scan_finds_a_pair_that_only_one_aircrafts_own_minimum_holds() {
    let mut c = cfg();
    c.default_volume = vol(THREE_NM_M, 1000.0);
    c.volumes[0] = Volume {
        area: Area::Box {
            lat_min_e7: 410_000_000,
            lat_max_e7: (place(0.0, 100.0).0 * 1.0e7) as i32,
            lon_min_e7: -885_000_000,
            lon_max_e7: -875_000_000,
        },
        ..vol(12_000.0, 1000.0)
    };
    c.n_volumes = 1;
    let level = [9_000.0, 9_000.0];
    let mut pair = abreast(11_900.0, level);
    for t in &mut pair {
        t.vel_east_mps = 0.0;
    }
    assert!(in_conflict(&c, pair));
    let mut apart = abreast(12_100.0, level);
    for t in &mut apart {
        t.vel_east_mps = 0.0;
    }
    assert!(!in_conflict(&c, apart));
    // With a budget of one, the pair is inside its limit now and is taken before one 30 km apart
    // and closing.
    c.eval_budget = 1;
    let mut rows = pair.to_vec();
    rows.push(trk(3, 40_000.0, -30_000.0, 0.0, 200.0, 9_000.0));
    rows.push(trk(4, 40_000.0, 0.0, 0.0, -200.0, 9_000.0));
    let out = step(&mut rig_with(&c), 0, &rows);
    assert_eq!((out.stats.evaluated, out.stats.in_conflict), (1, 1));
    assert!(out.stats.not_evaluated > 0);
}

// REQ: OA-SAF-009, OA-SAF-023, OA-CA-035
#[test]
fn an_area_inhibit_uses_its_altitude_and_half_open_time_window_for_conflict_alert() {
    let mut st = ca_new(&cfg()).unwrap();
    let mut alerts = alert_log_new(16).unwrap();
    let mut events = event_log_new(16).unwrap();
    let mut net = state_table_new(30 * S, 5 * S).unwrap();
    let mut inhibits = inhibits_new();
    let vertices = [
        (414_000_000, -884_000_000),
        (417_000_000, -884_000_000),
        (417_000_000, -876_000_000),
        (414_000_000, -876_000_000),
    ];
    let config = InhibitConfig {
        max_duration_ns: [Some(20 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: Some(20 * S),
        allow_military_group_suppression: false,
    };
    let request = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &vertices,
        alt_low_ft: 9_000,
        alt_high_ft: 11_000,
        start_ns: 0,
        end_ns: 10 * S,
        reason: "SECTOR COORDINATION",
        author: "SUP A",
    };
    inhibit_create(&mut inhibits, &config, &request, S).unwrap();
    let rows = [
        trk(1, -20_000.0, 0.0, 200.0, 0.0, 11_000.0),
        trk(2, 20_000.0, 0.0, -200.0, 0.0, 11_000.0),
    ];
    let first = ca_cycle_with_inhibits(
        &mut st,
        S,
        &rows,
        &mut alerts,
        &mut events,
        &mut net,
        &mut inhibits,
    );
    assert_eq!(first.stats.suppressed, 1);
    assert_eq!(
        ca_open_len(&st),
        1,
        "suppression preserves the detector's conflict instance"
    );
    let instance_start = ca_open(&st)[0].start_ns;
    assert_eq!(instance_start, S);
    assert_ne!(ca_open(&st)[0].flags & AF_SUPPRESSED, 0);
    let receipt = suppressed_log(&inhibits).last().unwrap();
    assert_eq!(
        (receipt.addr_a, receipt.addr_b, receipt.alert_start_ns),
        (1, 2, S)
    );
    let at_end = ca_cycle_with_inhibits(
        &mut st,
        10 * S,
        &rows,
        &mut alerts,
        &mut events,
        &mut net,
        &mut inhibits,
    );
    assert_eq!(at_end.stats.suppressed, 0);
    assert_eq!(
        ca_open_len(&st),
        1,
        "the original alert instance resumes at the end boundary"
    );
    assert_eq!(ca_open(&st)[0].start_ns, instance_start);
    assert_eq!(ca_open(&st)[0].flags & AF_SUPPRESSED, 0);
}

// Derivation: the pair closes head on from 20 km either side of 88 W (about 0.24 degree of longitude
// each), 200 ft apart at most, so it is always in conflict and the midpoint is on 88 W. Largest
// protection: an area hides it only when it holds both aircraft and the midpoint, by position and by
// altitude. A withheld alert of a pair with one aircraft out of the area is what must not happen.
// REQ: OA-CA-035, OA-SAF-009
#[test]
fn an_area_inhibit_hides_a_pair_only_when_it_holds_both_aircraft_and_the_midpoint() {
    // A name, the areas inhibited, each aircraft's altitude, and whether the pair is hidden.
    type Case = (&'static str, Vec<Vec<(i32, i32)>>, [f32; 2], bool);
    let square = |west: i32, east: i32| {
        vec![
            (414_000_000, west),
            (417_000_000, west),
            (417_000_000, east),
            (414_000_000, east),
        ]
    };
    let both = || square(-884_000_000, -876_000_000);
    // A square with a slot cut from the north over 88 W: both aircraft are in it, the midpoint is not.
    let slot = vec![
        (414_000_000, -884_000_000),
        (417_000_000, -884_000_000),
        (417_000_000, -880_500_000),
        (414_500_000, -880_500_000),
        (414_500_000, -879_500_000),
        (417_000_000, -879_500_000),
        (417_000_000, -876_000_000),
        (414_000_000, -876_000_000),
    ];
    let level = [10_000.0, 10_000.0];
    let cases: [Case; 10] = [
        ("both in it", vec![both()], level, true),
        (
            "the midpoint alone",
            vec![square(-881_000_000, -879_000_000)],
            level,
            false,
        ),
        (
            "aircraft 2 out",
            vec![square(-884_000_000, -879_000_000)],
            level,
            false,
        ),
        (
            "aircraft 1 out",
            vec![square(-881_000_000, -876_000_000)],
            level,
            false,
        ),
        // The band is 9,000 to 11,000 ft, both ends in it.
        (
            "both at the ceiling",
            vec![both()],
            [11_000.0, 11_000.0],
            true,
        ),
        (
            "one over the ceiling",
            vec![both()],
            [10_900.0, 11_100.0],
            false,
        ),
        (
            "one under the floor",
            vec![both()],
            [9_100.0, 8_900.0],
            false,
        ),
        (
            "one altitude unknown",
            vec![both()],
            [10_000.0, f32::NAN],
            false,
        ),
        // Each area holds one aircraft and the midpoint: no one area holds the pair.
        (
            "an area for each",
            vec![
                square(-884_000_000, -879_000_000),
                square(-881_000_000, -876_000_000),
            ],
            level,
            false,
        ),
        ("the midpoint out", vec![slot], level, false),
    ];
    let policy = InhibitConfig {
        max_duration_ns: [Some(20 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: Some(20 * S),
        allow_military_group_suppression: false,
    };
    for (name, areas, alts, hidden) in cases {
        let mut r = rig();
        let mut inhibits = inhibits_new();
        for vertices in &areas {
            let request = InhibitRequest {
                net: NetId::ConflictAlert,
                vertices,
                alt_low_ft: 9_000,
                alt_high_ft: 11_000,
                start_ns: 0,
                end_ns: 10 * S,
                reason: "SECTOR COORDINATION",
                author: "SUP A",
            };
            inhibit_create(&mut inhibits, &policy, &request, S).unwrap();
        }
        let rows = [
            trk(1, -20_000.0, 0.0, 200.0, 0.0, alts[0]),
            trk(2, 20_000.0, 0.0, -200.0, 0.0, alts[1]),
        ];
        let out = ca_cycle_with_inhibits(
            &mut r.st,
            S,
            &rows,
            &mut r.alerts,
            &mut r.events,
            &mut r.net,
            &mut inhibits,
        );
        assert_eq!(out.stats.in_conflict, 1, "{name}");
        assert_eq!(out.stats.suppressed, u64::from(hidden), "{name}");
        assert_eq!(
            suppressed_log(&inhibits).len(),
            usize::from(hidden),
            "{name}"
        );
        let flagged = ca_open(&r.st)[0].flags & AF_SUPPRESSED != 0;
        assert_eq!(flagged, hidden, "{name}");
    }
}

// Derivation: the area is 41.4 to 41.7 N, 88.4 to 87.6 W (33 km either side of 88 W) and 9,000 to 11,000
// ft, and both aircraft are in it in every case. The minima are 5 km and 300 ft. Head on from 40 km at
// 400 m/s the loss is 87.5 s on, 2.5 km either side of 88 W. In trail, the first 25 km behind at 250
// m/s and the second at 50, it is 100 s on, 5 km further east for the second. From 26 km east that is
// 31 km, in the area; from 29 km, 34, out of it. Climbing at 1,000 ft/min from 9,000 ft both are at
// 10,458 ft at the head-on loss, and from 9,900 ft at 11,358. A pair of unknown rate may be anywhere
// in 8,000 ft/min of its altitude by then, and is where it is only when the loss is now. In trail from
// 10 km east the two are at 10 and 15 km at the loss and the midpoint at 12.5, in the slot of the
// second area, which none of the three is in now. From 16 km all three are past it.
// REQ: OA-CA-035
#[test]
fn an_area_inhibit_hides_a_predicted_conflict_only_when_the_loss_is_in_it_too() {
    let policy = InhibitConfig {
        max_duration_ns: [Some(20 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let trail = |east: f64| {
        [
            trk(1, east - 25_000.0, 0.0, 250.0, 0.0, 10_000.0),
            trk(2, east, 0.0, 50.0, 0.0, 10_000.0),
        ]
    };
    let meeting = |half_m: f64, alt: f32, rate: f32| {
        [
            trk(1, -half_m, 0.0, 200.0, 0.0, alt),
            trk(2, half_m, 0.0, -200.0, 0.0, alt),
        ]
        .map(|o| CaTrack {
            vrate_fpm: rate,
            ..o
        })
    };
    let square = vec![
        (414_000_000, -884_000_000),
        (417_000_000, -884_000_000),
        (417_000_000, -876_000_000),
        (414_000_000, -876_000_000),
    ];
    // The same with a slot cut from the north, 11.5 to 13.5 km east of 88 W.
    let mut slot = square.clone();
    slot.splice(
        2..2,
        [
            (417_000_000, -878_621_000),
            (414_500_000, -878_621_000),
            (414_500_000, -878_381_000),
            (417_000_000, -878_381_000),
        ],
    );
    for (name, rows, hidden) in [
        ("midpoint then in the slot", trail(10_000.0), false),
        ("midpoint then east of the slot", trail(16_000.0), true),
        ("loss in it", trail(26_000.0), true),
        ("loss past its edge", trail(29_000.0), false),
        (
            "climbing, loss in the band",
            meeting(20_000.0, 9_000.0, 1_000.0),
            true,
        ),
        (
            "climbing, loss over the ceiling",
            meeting(20_000.0, 9_900.0, 1_000.0),
            false,
        ),
        (
            "descending, loss under the floor",
            meeting(20_000.0, 10_000.0, -1_000.0),
            false,
        ),
        (
            "rate unknown, loss to come",
            meeting(20_000.0, 10_000.0, f32::NAN),
            false,
        ),
        (
            "rate unknown, loss now",
            meeting(2_000.0, 10_000.0, f32::NAN),
            true,
        ),
        (
            "climbing, loss now",
            meeting(2_000.0, 11_000.0, 1_000.0),
            true,
        ),
    ] {
        let mut r = rig();
        let mut inhibits = inhibits_new();
        let request = InhibitRequest {
            net: NetId::ConflictAlert,
            vertices: if name.contains("slot") {
                &slot
            } else {
                &square
            },
            alt_low_ft: 9_000,
            alt_high_ft: 11_000,
            start_ns: S,
            end_ns: 10 * S,
            reason: "SECTOR COORDINATION",
            author: "SUP A",
        };
        inhibit_create(&mut inhibits, &policy, &request, S).unwrap();
        let out = ca_cycle_with_inhibits(
            &mut r.st,
            S,
            &rows,
            &mut r.alerts,
            &mut r.events,
            &mut r.net,
            &mut inhibits,
        );
        assert_eq!(out.stats.in_conflict, 1, "{name}");
        assert_eq!(out.stats.suppressed, u64::from(hidden), "{name}");
        assert_eq!(
            suppressed_log(&inhibits).len(),
            usize::from(hidden),
            "{name}"
        );
    }
}

// Derivation: two aircraft level 2 km apart and still, so in loss at every cycle, one at 10,900 ft and
// one that reads the ceiling, 11,000 ft, and 25 ft over it by turns, a second each, for 600 s. The
// area holds the pair at the first and at every second cycle after it. Hidden and shown by turns the
// alert would come up, and sound, 300 times; it comes up once, at the second cycle, and stays. Then the
// aircraft keeps to 11,000 ft. The last cycle out of the area is at 600 s, so the alert is hidden again
// 60 s after it, at 660 s and no sooner, and shown at the first cycle it reads 11,025 ft again, 680 s.
// A receipt is written for each cycle the alert is hidden and no other.
// REQ: OA-CA-035
#[test]
fn an_aircraft_reading_an_inhibits_ceiling_by_turns_does_not_hide_and_show_its_alert_by_turns() {
    let policy = InhibitConfig {
        max_duration_ns: [Some(2_000 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: None,
        allow_military_group_suppression: false,
    };
    let mut r = rig();
    let mut inhibits = inhibits_new();
    let request = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &[
            (414_000_000, -884_000_000),
            (417_000_000, -884_000_000),
            (417_000_000, -876_000_000),
            (414_000_000, -876_000_000),
        ],
        alt_low_ft: 9_000,
        alt_high_ft: 11_000,
        start_ns: S,
        end_ns: 1_000 * S,
        reason: "SECTOR COORDINATION",
        author: "SUP A",
    };
    inhibit_create(&mut inhibits, &policy, &request, S).unwrap();
    let mut hidden = Vec::new();
    for t_s in 1..=750i64 {
        let over = if t_s <= 600 { t_s % 2 == 0 } else { t_s == 680 };
        let rows = [
            trk(1, 0.0, 0.0, 0.0, 0.0, 10_900.0),
            trk(
                2,
                2_000.0,
                0.0,
                0.0,
                0.0,
                if over { 11_025.0 } else { 11_000.0 },
            ),
        ];
        let out = ca_cycle_with_inhibits(
            &mut r.st,
            t_s * S,
            &rows,
            &mut r.alerts,
            &mut r.events,
            &mut r.net,
            &mut inhibits,
        );
        assert_eq!(out.stats.in_conflict, 1, "{t_s}");
        let flagged = ca_open(&r.st)[0].flags & AF_SUPPRESSED != 0;
        assert_eq!(out.stats.suppressed, u64::from(flagged), "{t_s}");
        if flagged {
            hidden.push(t_s);
        }
    }
    let expected: Vec<i64> = [1].into_iter().chain(660..=679).chain(740..=750).collect();
    assert_eq!(hidden, expected);
    assert_eq!(suppressed_log(&inhibits).len(), expected.len());
    assert_eq!(ca_open_len(&r.st), 1);
}

// REQ: OA-SAF-021, OA-SAF-023, OA-CA-035
#[test]
fn pair_suppression_keeps_the_detected_conflict_and_reveals_the_same_alert_after_expiry() {
    let mut st = ca_new(&cfg()).unwrap();
    let mut alerts = alert_log_new(16).unwrap();
    let mut events = event_log_new(16).unwrap();
    let mut net = state_table_new(30 * S, 5 * S).unwrap();
    let mut inhibits = inhibits_new();
    let rows = [
        trk(1, -20_000.0, 0.0, 200.0, 0.0, 10_000.0),
        trk(2, 20_000.0, 0.0, -200.0, 0.0, 10_000.0),
    ];
    ca_cycle(&mut st, 0, &rows, &mut alerts, &mut events, &mut net);
    assert_eq!(ca_open_len(&st), 1);
    let mut control_policy = inhibit_config_none();
    control_policy.max_alert_suppression_ns = Some(5 * S);
    pair_suppress_create(
        &mut inhibits,
        &control_policy,
        &oa_safety::inhibit::PairSuppressRequest {
            addr_a: 1,
            addr_b: 2,
            alert_start_ns: 0,
            start_ns: S,
            end_ns: 3 * S,
            text: oa_safety::inhibit::AlertControlText {
                reason: "COORDINATED",
                author: "SUP A",
            },
        },
        S,
    )
    .unwrap();
    let hidden = ca_cycle_with_inhibits(
        &mut st,
        S,
        &rows,
        &mut alerts,
        &mut events,
        &mut net,
        &mut inhibits,
    );
    assert_eq!(hidden.stats.suppressed, 1);
    assert_eq!(ca_open_len(&st), 1);
    assert_ne!(ca_open(&st)[0].flags & AF_SUPPRESSED, 0);
    assert_eq!(suppressed_log(&inhibits).last().unwrap().alert_start_ns, 0);

    let visible = ca_cycle_with_inhibits(
        &mut st,
        3 * S,
        &rows,
        &mut alerts,
        &mut events,
        &mut net,
        &mut inhibits,
    );
    assert_eq!(visible.stats.suppressed, 0);
    assert_eq!(ca_open_len(&st), 1);
    assert_eq!(ca_open(&st)[0].start_ns, 0);
    assert_eq!(ca_open(&st)[0].flags & AF_SUPPRESSED, 0);
}

// REQ: OA-CA-008
#[test]
fn an_unknown_altitude_never_gets_less_than_the_default_volume_a_known_one_outside_the_bands_gets()
{
    // Synthetic: the default volume (9,000 m, 700 ft) is larger than the area's volume (2,000 m,
    // 200 ft, up to 18,000 ft). Above 18,000 ft a known altitude gets the default; an unknown
    // one must get at least that, not the area's smaller minimum.
    let mut c = cfg();
    c.default_volume = vol(9000.0, 700.0);
    c.volumes[0] = Volume {
        area: area_box(),
        alt_lo_ft: 0,
        alt_hi_ft: 18_000,
        h_m: 2000.0,
        v_ft: 200.0,
    };
    c.n_volumes = 1;
    let (lat, lon) = (415_000_000, -880_000_000);
    assert_eq!(volume_minima(&c, lat, lon, Some(10_000.0)), (2000.0, 200.0));
    assert_eq!(volume_minima(&c, lat, lon, Some(35_000.0)), (9000.0, 700.0));
    assert_eq!(volume_minima(&c, lat, lon, None), (9000.0, 700.0));
    for alt in [
        -500.0, 0.0, 10_000.0, 18_000.0, 18_001.0, 35_000.0, 90_000.0,
    ] {
        let k = volume_minima(&c, lat, lon, Some(alt));
        let u = volume_minima(&c, lat, lon, None);
        assert!(u.0 >= k.0 && u.1 >= k.1, "{alt}: {u:?} < {k:?}");
    }
    // Through a cycle: two aircraft at 35,000 ft in the box, 7,000 m abeam, converging: a conflict
    // with known altitudes (the default's 9,000 m), and the same with one altitude lost.
    let run = |a1: f32, a2: f32| {
        let mut p = [
            trk(1, -20_000.0, 7000.0, 200.0, 0.0, a1),
            trk(2, 20_000.0, 0.0, -200.0, 0.0, a2),
        ];
        let mut r = rig_with(&c);
        // Place the pair inside the box: the base point of the tests is in it.
        for t in &mut p {
            t.vrate_fpm = if t.alt_ft.is_nan() { f32::NAN } else { 0.0 };
        }
        step(&mut r, 0, &p);
        ca_open_len(&r.st)
    };
    assert_eq!(run(35_000.0, 35_000.0), 1);
    assert_eq!(run(35_000.0, f32::NAN), 1);
    assert_eq!(run(f32::NAN, f32::NAN), 1);
    // In the area's own band the smaller minimum applies, and 7,000 m abeam is clear.
    assert_eq!(run(10_000.0, 10_000.0), 0);
}

/// A deterministic scatter of `n` tracks over `span` metres with speeds up to 250 m/s.
fn scatter(n: u32, span: f64, seed: u64) -> Vec<CaTrack> {
    let mut s = seed;
    let mut next = move || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 33) as f64 / (1u64 << 31) as f64
    };
    (0..n)
        .map(|k| {
            let (x, y) = ((next() - 0.5) * span, (next() - 0.5) * span);
            let (ve, vn) = ((next() - 0.5) * 500.0, (next() - 0.5) * 500.0);
            let mut t = trk(100 + k, x, y, ve as f32, vn as f32, 10_000.0);
            t.r95_m = (next() * 300.0) as f32;
            t
        })
        .collect()
}

// REQ: OA-CA-009
#[test]
fn the_grid_finds_every_pair_a_brute_force_test_finds_and_skips_vertical_pairs_counted() {
    let rows = scatter(150, 200_000.0, 7);
    let finest = cfg();
    let mut coarse = cfg();
    coarse.grid_band_m = 1.0e6;
    let mut a = rig_with(&finest);
    let mut b = rig_with(&coarse);
    let oa = step(&mut a, 0, &rows);
    let ob = step(&mut b, 0, &rows);
    assert_eq!(oa.stats.candidates, ob.stats.candidates);
    assert_eq!(oa.stats.in_conflict, ob.stats.in_conflict);
    assert_eq!(ca_open(&a.st), ca_open(&b.st));
    // The oracle: every pair whose exact separation is inside its radius is a candidate.
    let mut inside = 0u64;
    for (i, p) in rows.iter().enumerate() {
        for q in &rows[i + 1..] {
            let f = frame_new(p.lat_deg, p.lon_deg);
            let (x, y) = oa_geo::aeqd::project(&f, q.lat_deg, q.lon_deg);
            let sp = |t: &CaTrack| f64::from(t.vel_east_mps).hypot(f64::from(t.vel_north_mps));
            let radius = 120.0 * (sp(p) + sp(q)) + 5000.0 + f64::from(p.r95_m) + f64::from(q.r95_m);
            if x.hypot(y) <= radius {
                inside += 1;
            }
        }
    }
    assert!(inside > 100 && oa.stats.candidates >= inside, "{inside}");
    assert!(oa.stats.in_conflict > 0);
    // Pairs a volume apart in altitude, both rates known and level, are skipped and counted; the
    // alerts are those of the same traffic with the skip not available (rates unknown).
    let mut high = rows.clone();
    for (k, t) in high.iter_mut().enumerate() {
        t.alt_ft = if k % 2 == 0 { 10_000.0 } else { 14_000.0 };
    }
    let mut r = rig();
    let out = step(&mut r, 0, &high);
    assert!(out.stats.pairs_skipped_vertical > 0);
    assert_eq!(out.stats.pairs_skipped_vertical + out.stats.candidates, {
        let mut r2 = rig();
        // Rates unknown on every track: no pair is skipped (taken as level, flagged).
        for t in &mut high {
            t.vrate_fpm = f32::NAN;
        }
        step(&mut r2, 0, &high).stats.candidates
    });
    // A pair closing vertically within the look-ahead is not skipped.
    let mut p = head_on(14_000.0);
    p[0].vrate_fpm = 2000.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(
        (out.stats.pairs_skipped_vertical, out.stats.candidates),
        (0, 1)
    );
}

/// A stationary pair `d` metres apart at `(x, y)`: inside now for ever, same altitude.
fn still(a: u32, x: f64, y: f64, d: f64) -> [CaTrack; 2] {
    [
        trk(a, x, y, 0.0, 0.0, 10_000.0),
        trk(a + 1, x + d, y, 0.0, 0.0, 10_000.0),
    ]
}

// REQ: OA-CA-010
#[test]
fn under_a_tight_budget_a_distant_pair_closing_fast_is_evaluated_before_a_near_pair_moving_apart() {
    let mut c = cfg();
    c.eval_budget = 1;
    c.look_ahead_ns = 300 * S;
    let mut r = rig_with(&c);
    // 45 NM apart, closing at 1,000 kt combined (514.4 m/s): inside 5 km at about 152 s.
    let nm = 1852.0;
    let kt = 0.514_444_4f32;
    let closing = [
        trk(1, 0.0, 0.0, 500.0 * kt, 0.0, 10_000.0),
        trk(2, 45.0 * nm, 0.0, -500.0 * kt, 0.0, 10_000.0),
    ];
    // 4 NM apart and moving apart at 12 m/s combined: the nearer pair, and never in conflict.
    let apart = [
        trk(3, 0.0, 250_000.0, -6.0, 0.0, 10_000.0),
        trk(4, 4.0 * nm, 250_000.0, 6.0, 0.0, 10_000.0),
    ];
    let out = step(&mut r, 0, &[apart[0], apart[1], closing[0], closing[1]]);
    assert_eq!(
        (
            out.stats.candidates,
            out.stats.evaluated,
            out.stats.not_evaluated
        ),
        (2, 1, 1)
    );
    // The pair that was evaluated is the closing one: its alert is the only one, evaluated.
    let open = ca_open(&r.st);
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].addr_a, open[0].addr_b), (1, 2));
}

// An ineligible pair's limit is 5 NM where a smaller minimum exists (OA-CA-070), and it is ranked
// by that. Derivation: the pair 4.5 NM apart is inside 5 NM now, so its time to reach is zero and
// it takes the one evaluation ahead of the pair 45 NM apart closing at 1,000 kt (about 152 s to
// 5 km); with both its tracks eligible its limit is 5,000 m, the 8,334 m are outside it and moving
// apart, and the closing pair is taken as above.
// REQ: OA-CA-010, OA-CA-070
#[test]
fn under_a_tight_budget_an_ineligible_pair_inside_five_miles_is_ranked_as_inside_its_limit() {
    let mut c = cfg();
    c.eval_budget = 1;
    c.look_ahead_ns = 300 * S;
    let nm = 1852.0;
    let kt = 0.514_444_4f32;
    for (flags, evaluated) in [(F_SEP_INELIGIBLE, (3, 4)), (0, (1, 2))] {
        let mut r = rig_with(&c);
        let mut rows = [
            trk(1, 0.0, 0.0, 500.0 * kt, 0.0, 10_000.0),
            trk(2, 45.0 * nm, 0.0, -500.0 * kt, 0.0, 10_000.0),
            trk(3, 0.0, 250_000.0, -6.0, 0.0, 10_000.0),
            trk(4, 4.5 * nm, 250_000.0, 6.0, 0.0, 10_000.0),
        ];
        rows[2].flags = flags;
        let out = step(&mut r, 0, &rows);
        assert_eq!((out.stats.candidates, out.stats.evaluated), (2, 1));
        let open: Vec<_> = ca_open(&r.st)
            .iter()
            .map(|a| (a.addr_a, a.addr_b))
            .collect();
        assert_eq!(open, [evaluated], "{flags}");
    }
}

// The limit a pair is ranked by is never below what the pair is given, whatever the volumes, the
// place, the altitude and the eligibility; an eligible pair's is the largest configured minimum.
// REQ: OA-CA-010, OA-CA-070
#[test]
fn the_widest_minima_bound_what_any_pair_is_given() {
    let mut seed = 0x5eed_u64;
    let mut next = move |n: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    let minima = [1300.0, 4000.0, THREE_NM_M, 9259.0, FIVE_NM_M, 12_000.0];
    let (mut raised, mut over_midpoint, mut taller) = (0, 0, 0);
    for _ in 0..20_000 {
        let mut c = cfg();
        c.development_settings = next(8) == 0;
        c.default_volume = vol(minima[next(6) as usize], 300.0);
        c.n_volumes = next(4) as usize;
        for v in c.volumes.iter_mut().take(3) {
            *v = vol(minima[next(6) as usize], 100.0 * (1 + next(20)) as f64);
            v.alt_lo_ft = 1_000 * next(20) as i32;
            v.alt_hi_ft = v.alt_lo_ft + 1_000 * next(20) as i32;
            if next(2) == 0 {
                v.area = area_box();
            }
        }
        let (lat, lon) = (
            415_000_000 + 1_000_000 * (next(100) as i32 - 50),
            -880_000_000 + 1_000_000 * (next(100) as i32 - 50),
        );
        let alt = (next(5) != 0).then(|| 1_000.0 * next(45) as f64);
        for ineligible in [false, true] {
            let given = pair_minima(&c, lat, lon, alt, ineligible);
            let widest = widest_minima(&c, ineligible);
            assert!(given.0 <= widest.0 && given.1 <= widest.1, "{c:?}");
            // The pair is given no less than at any of its three places, and no more than the widest.
            let mut place = || {
                let lat = 405_000_000 + 4_000_000 * next(5) as i32;
                let alt = (next(5) != 0).then(|| 1_000.0 * next(45) as f64);
                (lat, -880_000_000, alt)
            };
            let own = [place(), place()];
            let pair = pair_minima_over(&c, (lat, lon, alt), own, ineligible);
            assert!(pair.0 <= widest.0 && pair.1 <= widest.1, "{c:?}");
            assert!(pair.0 >= given.0 && pair.1 >= given.1, "{c:?}");
            for (lat, lon, alt) in own {
                let there = pair_minima(&c, lat, lon, alt, ineligible);
                assert!(pair.0 >= there.0 && pair.1 >= there.1, "{c:?}");
            }
            over_midpoint += u32::from(pair.0 > given.0);
            taller += u32::from(pair.1 > given.1);
        }
        let n = c.n_volumes;
        let configured = c.volumes[..n]
            .iter()
            .fold(c.default_volume.h_m, |h, v| h.max(v.h_m));
        assert_eq!(widest_minima(&c, false).0, configured);
        assert_eq!(widest_minima(&c, true), volume_maxima(&c));
        raised += u32::from(volume_maxima(&c).0 > configured);
    }
    assert!(raised > 1_000, "{raised}");
    assert!(over_midpoint > 1_000, "{over_midpoint}");
    assert!(taller > 1_000, "{taller}");
}

// With no minimum below 5 NM the eligibility flag changes nothing: under a budget that leaves
// most pairs out, the pairs evaluated and the alerts are those of the same traffic unflagged.
// REQ: OA-CA-010, OA-CA-070
#[test]
fn with_no_reduced_minimum_the_eligibility_flag_changes_no_alert() {
    let mut c = cfg();
    c.default_volume = vol(FIVE_NM_M, 1000.0);
    c.eval_budget = 7;
    let alerts = |flagged: bool| {
        let mut r = rig_with(&c);
        let mut rows = scatter(120, 120_000.0, 11);
        for (k, row) in rows.iter_mut().enumerate() {
            row.flags = if flagged && k % 3 == 0 {
                F_SEP_INELIGIBLE
            } else {
                0
            };
        }
        let mut seen = Vec::new();
        for t in 0..5 {
            let out = step(&mut r, t, &rows);
            assert!(out.stats.not_evaluated > 0);
            seen.extend(
                ca_open(&r.st)
                    .iter()
                    .map(|a| (a.addr_a, a.addr_b, a.start_ns, a.peak_ns, a.flags)),
            );
        }
        seen
    };
    let plain = alerts(false);
    assert!(!plain.is_empty());
    assert_eq!(plain, alerts(true));
}

// REQ: OA-CA-010
#[test]
fn over_budget_the_closest_pairs_are_evaluated_the_rest_counted_and_open_alerts_kept() {
    let mut c = cfg();
    c.eval_budget = 1;
    c.hysteresis_ns = 3 * S;
    let mut r = rig_with(&c);
    let far = still(3, 100_000.0, 0.0, 2000.0);
    let near = still(1, 0.0, 0.0, 500.0);
    // Alone, the far pair is evaluated and opens its alert.
    let out = step(&mut r, 0, &far);
    assert_eq!((out.stats.evaluated, out.stats.not_evaluated), (1, 0));
    assert_eq!(out.report, NetReport::Running);
    // With the near pair added, only the near pair (the smaller separation) is evaluated; the
    // far pair is counted and its alert is kept alive across more than the hysteresis.
    let both = [near[0], near[1], far[0], far[1]];
    for t in 1..=10 {
        let out = step(&mut r, t, &both);
        assert_eq!(
            (out.stats.evaluated, out.stats.not_evaluated),
            (1, 1),
            "{t}"
        );
        assert!(matches!(
            out.report,
            NetReport::Degraded {
                reason: Reason::BudgetExceeded,
                count: 1,
                ..
            }
        ));
    }
    let open = ca_open(&r.st);
    assert_eq!(open.len(), 2);
    let far_alert = open.iter().find(|a| a.addr_a == 3).unwrap();
    assert_eq!(
        (far_alert.ticks_unevaluated, far_alert.ticks_conflict),
        (10, 1)
    );
    assert_eq!(far_alert.end_ns, 10 * S);
    assert_eq!(ca_totals(&r.st).not_evaluated, 10);
    // The same priority holds with the pairs in the other order of addresses (ties by address).
    let mut r = rig_with(&c);
    let first = still(5, 0.0, 0.0, 1000.0);
    let second = still(1, 100_000.0, 0.0, 1000.0);
    step(&mut r, 0, &[first[0], first[1], second[0], second[1]]);
    assert_eq!(ca_open(&r.st)[0].addr_a, 1);
    // A grid work budget that runs out counts the tracks it did not reach and degrades the net.
    let mut c = cfg();
    c.work_budget = 3;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &[near[0], near[1], far[0], far[1]]);
    assert!(out.stats.tracks_unscanned > 0);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            ..
        }
    ));
    // A candidate table that fills drops, counts and degrades.
    let mut c = cfg();
    c.max_candidates = 1;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &[near[0], near[1], far[0], far[1]]);
    assert_eq!(out.stats.candidates_dropped, 1);
    assert_eq!(
        out.stats.candidates,
        out.stats.evaluated + out.stats.not_evaluated
    );
    // The pair given up is the one with the larger separation, in either scan order.
    assert_eq!(
        ca_open(&r.st).iter().map(|a| a.addr_a).collect::<Vec<_>>(),
        [1]
    );
    let mut r = rig_with(&c);
    step(&mut r, 0, &[far[0], far[1], near[0], near[1]]);
    assert_eq!(
        ca_open(&r.st).iter().map(|a| a.addr_a).collect::<Vec<_>>(),
        [1]
    );
    // Many pairs, a small table: the table holds exactly the nearest, whatever the row order.
    let mut c = cfg();
    c.max_candidates = 5;
    c.look_ahead_ns = 10 * S;
    let rows: Vec<CaTrack> = (0..20u32)
        .flat_map(|k| {
            still(
                10 + 2 * k,
                30_000.0 * f64::from(k),
                0.0,
                100.0 + 200.0 * f64::from(k),
            )
        })
        .collect();
    let mut want: Option<Vec<u32>> = None;
    for order in 0..3 {
        let mut rows = rows.clone();
        match order {
            1 => rows.reverse(),
            2 => rows.rotate_left(7),
            _ => {}
        }
        let mut r = rig_with(&c);
        let out = step(&mut r, 0, &rows);
        assert_eq!(out.stats.candidates, 20);
        assert_eq!(out.stats.candidates_dropped, 15);
        let got: Vec<u32> = ca_open(&r.st).iter().map(|a| a.addr_a).collect();
        assert!(got.len() <= 5);
        if let Some(w) = &want {
            assert_eq!(&got, w);
        }
        want = Some(got);
    }
    // Rows past the track capacity are counted and degrade it.
    let mut c = cfg();
    c.max_tracks = 3;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &[near[0], near[1], far[0], far[1]]);
    assert_eq!(out.stats.rows_over_capacity, 1);
    assert!(matches!(out.report, NetReport::Degraded { .. }));
    // A full open table drops and counts.
    let mut c = cfg();
    c.max_open = 1;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &[near[0], near[1], far[0], far[1]]);
    assert_eq!((out.stats.opened, out.stats.open_dropped), (1, 1));
    assert!(matches!(out.report, NetReport::Degraded { .. }));
}

// REQ: OA-CA-011
#[test]
fn every_cycle_publishes_the_net_state_and_a_refused_cycle_is_unavailable() {
    let mut r = rig();
    let status = |r: &Rig, t: i64| {
        net_status(
            &r.net,
            &oa_safety::inhibit::inhibits_new(),
            NetId::ConflictAlert,
            t * S,
        )
        .state
    };
    // Never reported: unavailable.
    assert!(matches!(
        status(&r, 0),
        NetState::Unavailable {
            reason: Reason::NeverReported
        }
    ));
    let rows = head_on(10_000.0);
    let out = step(&mut r, 10, &rows);
    assert_eq!(out.report, NetReport::Running);
    assert_eq!(status(&r, 10), NetState::Running);
    // A report older than the table's staleness limit reads as unavailable, not running.
    assert!(matches!(
        status(&r, 30),
        NetState::Unavailable {
            reason: Reason::StateStale
        }
    ));
    // A cycle not after the last is refused, counted, and published as unavailable.
    let out = step(&mut r, 10, &rows);
    assert_eq!(out.stats.out_of_order, 1);
    assert_eq!(out.stats.cycles, 0);
    assert!(matches!(
        status(&r, 10),
        NetState::Unavailable {
            reason: Reason::SurveillanceLost
        }
    ));
    let out = step(&mut r, 9, &rows);
    assert_eq!(out.stats.out_of_order, 1);
    assert_eq!(
        out.stats.net_refused, 1,
        "a second report that is not worse is refused"
    );
    // The next good cycle runs again.
    let out = step(&mut r, 11, &rows);
    assert_eq!(out.report, NetReport::Running);
    assert_eq!(status(&r, 11), NetState::Running);
    // Degraded states carry the count and read as degraded.
    let mut c = cfg();
    c.eval_budget = 1;
    let mut r = rig_with(&c);
    let two = [still(1, 0.0, 0.0, 500.0), still(3, 100_000.0, 0.0, 700.0)].concat();
    step(&mut r, 1, &two);
    assert!(matches!(
        status(&r, 1),
        NetState::Degraded {
            reason: Reason::BudgetExceeded,
            count: 1,
            ..
        }
    ));
    // Rows left out (a bad position, a duplicate address) degrade it as input missing.
    let mut bad = two.clone();
    bad[1].lat_deg = f64::NAN;
    let mut r = rig();
    let out = step(&mut r, 1, &bad);
    assert_eq!(out.stats.rows_bad, 1);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 1,
            ..
        }
    ));
    // A refused configuration is published as unavailable too.
    let mut net = state_table_new(10 * S, S).unwrap();
    assert!(ca_publish_refused(&mut net, 5 * S));
    assert!(matches!(
        net_status(
            &net,
            &oa_safety::inhibit::inhibits_new(),
            NetId::ConflictAlert,
            5 * S
        )
        .state,
        NetState::Unavailable {
            reason: Reason::InputMissing
        }
    ));
    // Rows lost before the cycle (told by the caller) are an input shortfall: not running.
    let mut r = rig();
    let both = [still(1, 0.0, 0.0, 500.0), still(3, 0.0, 50_000.0, 500.0)].concat();
    let out = step(&mut r, 0, &both);
    assert_eq!(out.report, NetReport::Running);
    ca_note_lost_input(&mut r.st, 4);
    let out = step(&mut r, 1, &both);
    assert_eq!(out.stats.rows_lost_upstream, 4);
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            count: 4,
            ..
        }
    ));
    // The note covers one cycle only.
    assert_eq!(step(&mut r, 2, &both).report, NetReport::Running);
    // Work and input shortfalls in one cycle: the report is the work's reason with the count of
    // both, and the two counts are given apart.
    let mut c = cfg();
    c.eval_budget = 1;
    let mut r = rig_with(&c);
    ca_note_lost_input(&mut r.st, 3);
    let out = step(&mut r, 0, &both);
    assert_eq!((out.work_short, out.input_short), (1, 3));
    assert!(matches!(
        out.report,
        NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            count: 4,
            ..
        }
    ));
}

// With a hysteresis of 3 s, as the core test config has it (OA-CA-063): an alert whose pair is out of conflict is closed in
// the first cycle that is 3 s or more after its last cycle in conflict, and not before; a pair back
// in conflict in that very cycle continues it, and in the next it is a new alert.
// REQ: OA-CA-012, OA-CA-063
#[test]
fn the_3_s_hysteresis_closes_in_the_cycle_3_s_after_the_last_conflict_and_a_return_in_it_continues()
{
    let mut c = cfg();
    c.hysteresis_ns = 3 * S;
    let pair = still(1, 0.0, 0.0, 500.0);
    // In conflict at 0 and 1; out at 2 and 3 (the alert is open, 2 s and then 2 s after its end at 1
    // s is under 3 s); closed at 4, the cycle 3 s after the last conflict at 1.
    let mut r = rig_with(&c);
    for (t, present) in [(0, true), (1, true), (2, false), (3, false)] {
        let out = step(&mut r, t, if present { &pair } else { &[] });
        assert_eq!((out.stats.closed, ca_open_len(&r.st)), (0, 1), "{t}");
    }
    let out = step(&mut r, 4, &[]);
    assert_eq!((out.stats.closed, ca_open_len(&r.st)), (1, 0));
    assert_eq!(
        (r.alerts.items[0].start_ns, r.alerts.items[0].end_ns),
        (0, S)
    );
    // Back in conflict at 4, exactly 3 s after the last conflict: the same alert.
    let mut r = rig_with(&c);
    for (t, present) in [(0, true), (1, true), (2, false), (3, false), (4, true)] {
        let out = step(&mut r, t, if present { &pair } else { &[] });
        assert_eq!(out.stats.closed, 0, "{t}");
    }
    assert_eq!(ca_open_len(&r.st), 1);
    assert_eq!(ca_open(&r.st)[0].ticks_conflict, 3);
    // Back at 5: the alert closed at 4, and this is a new one.
    let mut r = rig_with(&c);
    for (t, present) in [
        (0, true),
        (1, true),
        (2, false),
        (3, false),
        (4, false),
        (5, true),
    ] {
        step(&mut r, t, if present { &pair } else { &[] });
    }
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(ca_open_len(&r.st), 1);
    assert_eq!(ca_open(&r.st)[0].start_ns, 5 * S);
}

// With the session's hold of 120 s (OA-CA-076): a pair that leaves conflict and returns within 120 s
// of its last cycle in conflict is the same alert, with one start and one count; the alert closes
// in the first cycle 120 s after that last cycle, and a return after it is a new alert. A pair
// with a track that is gone is held only 5 s (`ABSENT_TRACK_HOLD_NS`).
// REQ: OA-CA-076
#[test]
fn a_pair_back_in_conflict_within_the_120_s_hold_is_the_one_alert_and_the_hold_ends_it_at_120_s() {
    let mut c = cfg();
    c.hysteresis_ns = 120 * S;
    let pair = still(1, 0.0, 0.0, 500.0);
    // The two aircraft still there and 100 km apart: out of conflict.
    let apart = still(1, 0.0, 0.0, 100_000.0);
    // In conflict at 0 and 1, apart until 100, back at 101 (100 s after the last): one alert.
    let mut r = rig_with(&c);
    for t in 0..=101 {
        let out = step(&mut r, t, if t <= 1 || t == 101 { &pair } else { &apart });
        assert_eq!((out.stats.closed, ca_open_len(&r.st)), (0, 1), "{t}");
    }
    assert_eq!(ca_open(&r.st)[0].start_ns, 0);
    assert_eq!(ca_open(&r.st)[0].ticks_conflict, 3);
    // Back in the cycle exactly 120 s after the last in conflict (1 s, so at 121): the same alert, which
    // the hold has not yet ended; the close test runs after the pair is recorded.
    let mut r = rig_with(&c);
    for t in 0..=121 {
        let out = step(&mut r, t, if t <= 1 || t == 121 { &pair } else { &apart });
        assert_eq!((out.stats.closed, ca_open_len(&r.st)), (0, 1), "{t}");
    }
    assert_eq!(
        (ca_open(&r.st)[0].start_ns, ca_open(&r.st)[0].ticks_conflict),
        (0, 3)
    );
    // Apart from 2: open through 120 (119 s after the last at 1), closed at 121.
    let mut r = rig_with(&c);
    for t in 0..=120 {
        let out = step(&mut r, t, if t <= 1 { &pair } else { &apart });
        assert_eq!((out.stats.closed, ca_open_len(&r.st)), (0, 1), "{t}");
    }
    let out = step(&mut r, 121, &apart);
    assert_eq!((out.stats.closed, ca_open_len(&r.st)), (1, 0));
    assert_eq!(
        (r.alerts.items[0].start_ns, r.alerts.items[0].end_ns),
        (0, S)
    );
    // Back at 122: a new alert.
    step(&mut r, 122, &pair);
    assert_eq!((r.alerts.items.len(), ca_open_len(&r.st)), (1, 1));
    assert_eq!(ca_open(&r.st)[0].start_ns, 122 * S);
    // A pair whose tracks are gone is closed 5 s after its last conflict, not 120 s.
    let mut r = rig_with(&c);
    for (t, present) in [
        (0, true),
        (1, true),
        (2, false),
        (3, false),
        (4, false),
        (5, false),
        (6, false),
    ] {
        let out = step(&mut r, t, if present { &pair } else { &[] });
        assert_eq!(out.stats.closed, u64::from(t == 6), "{t}");
    }
    assert_eq!(ca_open_len(&r.st), 0);
}

// With the open table full of alerts that are only being held (out of conflict, inside the 120 s
// hold), a pair entering conflict gets an alert: the held alert with the oldest last conflict is
// finished into the log and counted as evicted, not as dropped. When every alert in the table is in
// conflict now, the new pair is dropped and counted, as before (OA-CA-076).
// REQ: OA-CA-076
#[test]
fn a_pair_entering_conflict_takes_the_place_of_the_oldest_held_alert_when_the_table_is_full() {
    let mut c = cfg();
    c.hysteresis_ns = 120 * S;
    c.max_open = 2;
    let (p1, p2, p3) = (1, 3, 5);
    let at = |x: f64, a: u32, near: bool| still(a, x, 0.0, if near { 500.0 } else { 100_000.0 });
    let mut r = rig_with(&c);
    // The first pair in conflict at 0 and 1 s, the second at 0 to 3 s; then both apart.
    for t in 0..=3 {
        let rows = [at(0.0, p1, t <= 1), at(300_000.0, p2, true)].concat();
        step(&mut r, t, &rows);
    }
    assert_eq!(ca_open_len(&r.st), 2);
    for t in 4..10 {
        let rows = [at(0.0, p1, false), at(300_000.0, p2, false)].concat();
        let out = step(&mut r, t, &rows);
        assert_eq!((out.stats.closed, ca_open_len(&r.st)), (0, 2), "{t}");
    }
    // A third pair is in conflict: the first pair's alert (last conflict 1 s) is the one to go.
    let rows = [
        at(0.0, p1, false),
        at(300_000.0, p2, false),
        at(600_000.0, p3, true),
    ]
    .concat();
    let out = step(&mut r, 10, &rows);
    assert_eq!(
        (
            out.stats.opened,
            out.stats.open_dropped,
            out.stats.open_evicted,
            out.stats.closed
        ),
        (1, 0, 1, 1)
    );
    let held: Vec<u32> = ca_open(&r.st).iter().map(|a| a.addr_a).collect();
    assert_eq!(held, [p2, p3]);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(
        (r.alerts.items[0].addr_a, r.alerts.items[0].end_ns),
        (p1, S)
    );
    // A fourth pair in conflict while both open alerts are in conflict is dropped and counted.
    let rows = [
        at(0.0, p1, false),
        at(300_000.0, p2, true),
        at(600_000.0, p3, true),
        at(900_000.0, 7, true),
    ]
    .concat();
    let out = step(&mut r, 11, &rows);
    assert_eq!(
        (
            out.stats.opened,
            out.stats.open_dropped,
            out.stats.open_evicted
        ),
        (0, 1, 0)
    );
    // The alerts in conflict kept their identity, whichever pair was evaluated first.
    let starts: Vec<i64> = ca_open(&r.st).iter().map(|a| a.start_ns).collect();
    assert_eq!(starts, [0, 10 * S]);
}

// A cycle that cannot evaluate every candidate keeps the alerts it did not reach alive, and a pair
// entering conflict while the table is full must not take the place of one of them: the pass that
// gives room runs after the keeping alive (OA-CA-076).
// REQ: OA-CA-076
#[test]
fn an_alert_a_short_cycle_keeps_alive_is_never_the_one_a_full_table_gives_up() {
    let mut c = cfg();
    c.hysteresis_ns = 120 * S;
    c.max_open = 2;
    c.eval_budget = 2;
    let near = |a: u32, x: f64| still(a, x, 0.0, 500.0);
    let mut r = rig_with(&c);
    // Two pairs open at 0 s.
    step(&mut r, 0, &[near(1, 0.0), near(3, 300_000.0)].concat());
    assert_eq!(ca_open_len(&r.st), 2);
    // At 1 s a third pair, closer than the others so it is evaluated first, is in conflict, and only
    // two of the three candidates are evaluated: the table is full of alerts in conflict now.
    let third = still(5, 600_000.0, 0.0, 100.0);
    let rows = [near(1, 0.0), near(3, 300_000.0), third].concat();
    let out = step(&mut r, 1, &rows);
    assert_eq!(out.stats.open_evicted, 0);
    assert_eq!(out.stats.closed, 0);
    let starts: Vec<i64> = ca_open(&r.st).iter().map(|a| a.start_ns).collect();
    assert_eq!(starts, [0, 0]);
    assert_eq!(r.alerts.items.len(), 0);
}

// With the table full, a pair entering conflict under an area inhibition is evaluated once: it is
// recorded once as suppressed, and takes the place of the held alert (OA-CA-076).
// REQ: OA-CA-076
#[test]
fn a_pair_that_waits_for_room_is_suppressed_and_audited_once() {
    let mut c = cfg();
    c.hysteresis_ns = 120 * S;
    c.max_open = 1;
    let mut r = rig_with(&c);
    let mut inhibits = inhibits_new();
    let vertices = [
        (414_000_000, -884_000_000),
        (417_000_000, -884_000_000),
        (417_000_000, -876_000_000),
        (414_000_000, -876_000_000),
    ];
    let config = InhibitConfig {
        max_duration_ns: [Some(20 * S); NET_COUNT],
        max_start_ahead_ns: Some(0),
        max_extent_e7: Some(30_000_000),
        max_alert_suppression_ns: Some(20 * S),
        allow_military_group_suppression: false,
    };
    let request = InhibitRequest {
        net: NetId::ConflictAlert,
        vertices: &vertices,
        alt_low_ft: 9_000,
        alt_high_ft: 11_000,
        start_ns: 0,
        end_ns: 10 * S,
        reason: "SECTOR COORDINATION",
        author: "SUP A",
    };
    inhibit_create(&mut inhibits, &config, &request, S).unwrap();
    let mut cycle = |r: &mut Rig, t: i64, rows: &[CaTrack]| {
        ca_cycle_with_inhibits(
            &mut r.st,
            t * S,
            rows,
            &mut r.alerts,
            &mut r.events,
            &mut r.net,
            &mut inhibits,
        )
    };
    // The pair at 5,000 ft is outside the inhibition's altitudes and opens at 1 s.
    let low = |d: f64| {
        [
            trk(1, 0.0, 60_000.0, 0.0, 0.0, 5_000.0),
            trk(2, d, 60_000.0, 0.0, 0.0, 5_000.0),
        ]
    };
    cycle(&mut r, 1, &low(500.0));
    assert_eq!(ca_open_len(&r.st), 1);
    // At 2 s it is apart, and a pair at 11,000 ft inside the inhibition closes: it is suppressed.
    let high = [
        trk(3, -20_000.0, 0.0, 200.0, 0.0, 11_000.0),
        trk(4, 20_000.0, 0.0, -200.0, 0.0, 11_000.0),
    ];
    let rows = [low(100_000.0).to_vec(), high.to_vec()].concat();
    let out = cycle(&mut r, 2, &rows);
    assert_eq!((out.stats.open_evicted, out.stats.suppressed), (1, 1));
    assert_eq!(ca_open_len(&r.st), 1);
    assert_ne!(ca_open(&r.st)[0].flags & AF_SUPPRESSED, 0);
    let receipts = suppressed_log(&inhibits)
        .iter()
        .filter(|x| (x.addr_a, x.addr_b) == (3, 4))
        .count();
    assert_eq!(receipts, 1);
}

// REQ: OA-CA-012
#[test]
fn one_conflict_is_one_alert_with_a_start_a_peak_and_an_end_after_the_hysteresis() {
    let mut r = rig();
    // A pair closing from 40 km: the time to loss falls each second and the peak is the last.
    let closing = |t: i64| {
        let d = t as f64 * 400.0;
        [
            trk(1, -20_000.0 + d / 2.0, 0.0, 200.0, 0.0, 10_000.0),
            trk(2, 20_000.0 - d / 2.0, 0.0, -200.0, 0.0, 10_000.0),
        ]
    };
    for t in 0..4 {
        step(&mut r, t, &closing(t));
    }
    assert_eq!(ca_open_len(&r.st), 1);
    let a = ca_open(&r.st)[0];
    assert_eq!((a.start_ns, a.end_ns, a.peak_ns), (0, 3 * S, 3 * S));
    assert!(a.ttl_first_s > a.ttl_peak_s + 2.0);
    assert_eq!(a.ticks_conflict, 4);
    // The pair leaves (no rows): the alert stays open for the hysteresis, then ends at its last
    // conflict cycle, and is logged once.
    for t in 4..8 {
        step(&mut r, t, &[]);
        assert_eq!(r.alerts.items.len(), 0, "{t}");
    }
    let out = step(&mut r, 8, &[]);
    assert_eq!(out.stats.closed, 1);
    assert_eq!(ca_open_len(&r.st), 0);
    assert_eq!(r.alerts.items.len(), 1);
    assert_eq!(r.alerts.items[0].end_ns, 3 * S);
    // A conflict that comes back inside the hysteresis is the same alert; after it, a new one.
    let mut r = rig();
    let pair = still(1, 0.0, 0.0, 500.0);
    for (t, present) in [
        (0, true),
        (1, true),
        (2, false),
        (3, false),
        (4, true),
        (5, true),
    ] {
        step(&mut r, t, if present { &pair } else { &[] });
    }
    assert_eq!(ca_open_len(&r.st), 1);
    assert_eq!(ca_open(&r.st)[0].ticks_conflict, 4);
    for t in 6..20 {
        step(&mut r, t, if t == 14 { &pair } else { &[] });
    }
    ca_finish(&mut r.st, &mut r.alerts, &mut r.net);
    assert_eq!(r.alerts.items.len(), 2);
    assert_eq!(
        (r.alerts.items[0].start_ns, r.alerts.items[0].end_ns),
        (0, 5 * S)
    );
    assert_eq!(r.alerts.items[1].start_ns, 14 * S);
    // A current loss counts its current cycles.
    assert_eq!(r.alerts.items[0].ticks_current, 4);
}

// REQ: OA-CA-011, OA-CA-012, OA-CA-015
#[test]
fn paired_conflict_and_control_timeline_reports_surveillance_loss_and_recovery() {
    // Synthetic truth: addresses 1/2 close head-on from 40 km at 400 m/s, so their predicted
    // loss begins at 87.5 s. The control pair is 250 km north and has enough speed
    // to reach the minimum from 7 km away within the look-ahead. Its two tracks are
    // actually flying apart, so the exact evaluation never opens an alert.
    let closing = |t: i64| {
        let d = t as f64 * 400.0;
        [
            trk(1, -20_000.0 + d / 2.0, 0.0, 200.0, 0.0, 10_000.0),
            trk(2, 20_000.0 - d / 2.0, 0.0, -200.0, 0.0, 10_000.0),
        ]
    };
    let control = |t: i64| {
        let offset = 3_500.0 + t as f64 * 20.0;
        [
            trk(3, -offset, 250_000.0, -20.0, 0.0, 10_000.0),
            trk(4, offset, 250_000.0, 20.0, 0.0, 10_000.0),
        ]
    };
    let mut r = rig();

    let mut rows = closing(0).to_vec();
    rows.extend(control(0));
    let healthy = step(&mut r, 0, &rows);
    assert_eq!(healthy.report, NetReport::Running);
    assert_eq!((healthy.stats.opened, healthy.stats.closed), (1, 0));
    assert_eq!(healthy.stats.evaluated, 2);
    assert_eq!(ca_open_len(&r.st), 1);
    let initial = ca_open(&r.st)[0];
    assert_eq!((initial.addr_a, initial.addr_b), (1, 2));
    assert!((initial.ttl_first_s - 87.5).abs() < 0.5);

    // One surveillance row has an invalid position and is rejected for three cycles. The
    // input shortfall is explicit, the control pair is still evaluated, and the active alert is
    // held during the short gap.
    let mut held = None;
    for t in 1..=3 {
        let mut degraded_pair = closing(t);
        degraded_pair[1].lat_deg = f64::NAN;
        let mut degraded_rows = degraded_pair.to_vec();
        degraded_rows.extend(control(t));
        let out = step(&mut r, t, &degraded_rows);
        assert_eq!((out.input_short, out.stats.rows_bad), (1, 1));
        assert_eq!(out.stats.evaluated, 1, "covered control pair at cycle {t}");
        assert!(matches!(out.report, NetReport::Degraded { .. }));
        assert_eq!((out.stats.opened, out.stats.closed), (0, 0));
        assert_eq!(ca_open_len(&r.st), 1);
        held = Some(ca_open(&r.st)[0]);
    }
    let during_gap = held.expect("gap cycles ran");
    assert_eq!((during_gap.addr_a, during_gap.addr_b), (1, 2));
    assert_eq!(during_gap.start_ns, 0);
    assert_eq!(during_gap.ticks_unevaluated, 3);
    assert_eq!(during_gap.ttl_first_s, initial.ttl_first_s);

    // Recovery restores full pair coverage before hysteresis expires; it continues the same alert.
    rows = closing(4).to_vec();
    rows.extend(control(4));
    let recovered = step(&mut r, 4, &rows);
    assert_eq!(recovered.report, NetReport::Running);
    assert_eq!((recovered.stats.opened, recovered.stats.closed), (0, 0));
    assert_eq!(recovered.stats.evaluated, 2);
    assert_eq!(ca_open_len(&r.st), 1);
    assert_eq!(ca_open(&r.st)[0].start_ns, 0);
    assert_eq!(ca_open(&r.st)[0].ticks_conflict, 2);

    // Declared scoring set: one truth-positive pair and one truth-negative control pair.
    let misses = usize::from(
        !ca_open(&r.st)
            .iter()
            .any(|a| (a.addr_a, a.addr_b) == (1, 2)),
    );
    let nuisance_alerts = usize::from(
        ca_open(&r.st)
            .iter()
            .any(|a| (a.addr_a, a.addr_b) == (3, 4)),
    );
    assert_eq!((misses, nuisance_alerts), (0, 0));
}

// REQ: OA-CA-013, OA-CA-064
#[test]
fn a_configuration_out_of_range_is_refused_naming_the_value() {
    let bad = |f: &dyn Fn(&mut CaConfig)| {
        let mut c = cfg();
        f(&mut c);
        ca_check(&c).err().unwrap()
    };
    assert!(ca_check(&cfg()).is_ok());
    assert_eq!(bad(&|c| c.max_tracks = 0), "max_tracks");
    assert_eq!(bad(&|c| c.max_open = 0), "max_open");
    assert_eq!(bad(&|c| c.max_candidates = 0), "max_candidates");
    // The candidate table's limit is 2^27 pairs (75,491,328 pairs of the largest offline profile fit
    // with room): the limit itself is accepted, one past it is refused by name.
    let mut at_limit = cfg();
    at_limit.max_candidates = 1 << 27;
    assert!(ca_check(&at_limit).is_ok());
    assert_eq!(bad(&|c| c.max_candidates = (1 << 27) + 1), "max_candidates");
    assert_eq!(bad(&|c| c.look_ahead_ns = 0), "look_ahead_ns");
    assert_eq!(bad(&|c| c.look_ahead_ns = 20_000 * S), "look_ahead_ns");
    assert_eq!(bad(&|c| c.hysteresis_ns = 0), "hysteresis_ns");
    assert_eq!(bad(&|c| c.work_budget = 0), "work_budget");
    assert_eq!(bad(&|c| c.eval_budget = 0), "eval_budget");
    assert_eq!(bad(&|c| c.max_speed_mps = 0.0), "max_speed_mps");
    assert_eq!(bad(&|c| c.max_speed_mps = f64::NAN), "max_speed_mps");
    assert_eq!(bad(&|c| c.r95_cap_m = -1.0), "r95_cap_m");
    assert_eq!(bad(&|c| c.grid_band_m = 10.0), "grid_band_m");
    assert_eq!(bad(&|c| c.n_volumes = MAX_VOLUMES + 1), "n_volumes");
    assert_eq!(bad(&|c| c.default_volume.h_m = 0.0), "volume h_m");
    assert_eq!(
        bad(&|c| c.default_volume.v_ft = f64::INFINITY),
        "volume v_ft"
    );
    assert_eq!(
        bad(&|c| c.default_volume.alt_lo_ft = 200_000),
        "volume altitude band reversed"
    );
    assert_eq!(
        bad(&|c| {
            // The filler volume is below the plausibility floors; give it valid minima so the
            // area is what is refused.
            c.volumes[0].h_m = 1000.0;
            c.volumes[0].v_ft = 300.0;
            c.volumes[0].area = Area::Box {
                lat_min_e7: 10,
                lat_max_e7: 5,
                lon_min_e7: 0,
                lon_max_e7: 1,
            };
            c.n_volumes = 1;
        }),
        "volume box empty or reversed"
    );
    // The bound of an unknown rate is positive and below what a report may carry.
    for v in [
        0.0,
        -1.0,
        f64::NAN,
        f64::INFINITY,
        MAX_ABS_VRATE_FPM,
        MIN_VRATE_BOUND_FPM - 1.0,
    ] {
        assert_eq!(bad(&|c| c.vrate_bound_fpm = v), "vrate_bound_fpm");
    }
    // The floor itself is accepted, and moves an unknown age's altitude past the whole range.
    assert_eq!(MIN_VRATE_BOUND_FPM, 2_000.0);
    let (_, _, moved) = oa_ca::solve::rate_bound(
        (-100_000.0, 100_000.0),
        (f32::NAN, 0.0),
        (ALT_AGE_UNKNOWN_DS, 0),
        (MIN_VRATE_BOUND_FPM, MIN_VRATE_BOUND_FPM),
    )
    .unwrap();
    assert!(moved > 2.0 * MAX_ABS_ALT_FT);
    // A look-ahead and speed whose reach is beyond what the solver is proved for.
    assert_eq!(
        bad(&|c| {
            c.look_ahead_ns = 5000 * S;
            c.max_speed_mps = 900.0;
        }),
        "look-ahead reach beyond the solver bound"
    );
    assert!(ca_new(&{
        let mut c = cfg();
        c.eval_budget = 0;
        c
    })
    .is_err());
}

// REQ: OA-CA-014
#[test]
fn a_full_alert_log_counts_what_it_loses_and_degrades_the_net() {
    let mut r = rig();
    r.alerts = alert_log_new(1).unwrap();
    let rows = [
        still(1, 0.0, 0.0, 500.0),
        still(3, 100_000.0, 0.0, 500.0),
        still(5, 200_000.0, 0.0, 500.0),
    ]
    .concat();
    step(&mut r, 0, &rows);
    assert_eq!(ca_open_len(&r.st), 3);
    let mut dropped = 0;
    for t in 1..=6 {
        let out = step(&mut r, t, &[]);
        dropped += out.stats.alerts_dropped;
        if out.stats.closed > 0 {
            assert!(matches!(
                out.report,
                NetReport::Degraded {
                    reason: Reason::BudgetExceeded,
                    count: 2,
                    ..
                }
            ));
        }
    }
    assert_eq!(
        (r.alerts.items.len(), r.alerts.overflow, dropped),
        (1, 2, 2)
    );
    // The consumer clears the log, keeping the allocation and the count.
    alert_log_clear(&mut r.alerts);
    assert_eq!((r.alerts.items.len(), r.alerts.overflow), (0, 2));
    // Alerts the log cannot hold when the run ends come after the last report: they are counted
    // apart and the final net state shows them.
    let mut r = rig();
    r.alerts = alert_log_new(1).unwrap();
    step(&mut r, 0, &rows);
    assert_eq!(ca_open_len(&r.st), 3);
    assert_eq!(ca_finish(&mut r.st, &mut r.alerts, &mut r.net), 3);
    let t = ca_totals(&r.st);
    assert_eq!((t.alerts_dropped, t.finish_dropped), (2, 2));
    let st = net_status(
        &r.net,
        &oa_safety::inhibit::inhibits_new(),
        NetId::ConflictAlert,
        0,
    )
    .state;
    assert!(matches!(
        st,
        NetState::Degraded {
            reason: Reason::BudgetExceeded,
            count: 2,
            ..
        }
    ));
}

// REQ: OA-CA-015
#[test]
fn the_alerts_do_not_depend_on_row_order_and_bad_or_duplicate_rows_are_left_out_and_counted() {
    let rows = scatter(120, 150_000.0, 11);
    let mut shuffled = rows.clone();
    shuffled.reverse();
    shuffled.rotate_left(37);
    let mut a = rig();
    let mut b = rig();
    for t in 0..3 {
        let oa = step(&mut a, t, &rows);
        let ob = step(&mut b, t, &shuffled);
        assert_eq!(oa, ob);
    }
    assert_eq!(ca_open(&a.st), ca_open(&b.st));
    assert!(ca_open_len(&a.st) > 0);
    assert_eq!(ca_totals(&a.st), ca_totals(&b.st));
    // Two rows with one address are both left out (which is right is not known) and counted.
    let mut r = rig();
    let mut p = head_on(10_000.0).to_vec();
    p.push(p[0]);
    let out = step(&mut r, 0, &p);
    assert_eq!((out.stats.rows_duplicate, out.stats.tracks), (2, 1));
    assert_eq!(ca_open_len(&r.st), 0);
    // A row with a speed over the configured bound, or a non-finite value, is refused as bad.
    let mut r = rig();
    let mut p = head_on(10_000.0);
    p[0].vel_east_mps = 800.0;
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    let mut p = head_on(10_000.0);
    p[1].alt_ft = f32::INFINITY;
    p[0].vrate_fpm = 1.0e9;
    let out = step(&mut r, 1, &p);
    assert_eq!(out.stats.rows_bad, 2);
}

// REQ: OA-CA-015
#[test]
fn bad_row_reasons_are_counted_independently_and_may_overlap() {
    let mut p = head_on(10_000.0);
    p[0].lat_deg = 91.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_lat, 1);

    let mut p = head_on(10_000.0);
    p[0].lon_deg = 181.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_lon, 1);

    let mut p = head_on(10_000.0);
    p[0].vel_east_mps = f32::NAN;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_velocity_component, 1);
    assert_eq!(out.stats.rows_bad_speed, 0);

    let mut p = head_on(10_000.0);
    p[0].vel_east_mps = 701.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_speed, 1);

    let mut p = head_on(10_000.0);
    p[0].alt_ft = 100_001.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_altitude, 1);

    let mut p = head_on(10_000.0);
    p[0].vrate_fpm = 60_001.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_vrate, 1);

    let mut p = head_on(10_000.0);
    p[0].lat_deg = f64::NAN;
    p[0].lon_deg = 181.0;
    p[0].vel_north_mps = f32::INFINITY;
    p[0].alt_ft = f32::INFINITY;
    p[0].vrate_fpm = -60_001.0;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.rows_bad, 1);
    assert_eq!(out.stats.rows_bad_lat, 1);
    assert_eq!(out.stats.rows_bad_lon, 1);
    assert_eq!(out.stats.rows_bad_velocity_component, 1);
    assert_eq!(out.stats.rows_bad_speed, 0);
    assert_eq!(out.stats.rows_bad_altitude, 1);
    assert_eq!(out.stats.rows_bad_vrate, 1);
    assert_eq!(ca_totals(&r.st).rows_bad, 1);
    assert_eq!(ca_totals(&r.st).rows_bad_lat, 1);
    assert_eq!(ca_totals(&r.st).rows_bad_lon, 1);
    assert_eq!(ca_totals(&r.st).rows_bad_velocity_component, 1);
    assert_eq!(ca_totals(&r.st).rows_bad_altitude, 1);
    assert_eq!(ca_totals(&r.st).rows_bad_vrate, 1);
    let _ = step(&mut r, 1, &p);
    assert_eq!(ca_totals(&r.st).rows_bad, 2);
    assert_eq!(ca_totals(&r.st).rows_bad_lat, 2);
    assert_eq!(ca_totals(&r.st).rows_bad_lon, 2);
    assert_eq!(ca_totals(&r.st).rows_bad_velocity_component, 2);
    assert_eq!(ca_totals(&r.st).rows_bad_altitude, 2);
    assert_eq!(ca_totals(&r.st).rows_bad_vrate, 2);
}

// Kills reverting the one-endpoint candidate check to a both-endpoints check.
// REQ: OA-CA-016
#[test]
fn one_ground_endpoint_excludes_a_candidate_pair() {
    let mut r = rig();
    let mut p = still(1, 0.0, 0.0, 500.0);
    p[1].ground = ON_GROUND;
    let expected_pair_count = p.len() * p.len().saturating_sub(1) / 2;
    let prior_open_count = ca_open_len(&r.st);
    let out = step(&mut r, 0, &p);
    assert_eq!(out.stats.ground_excluded, expected_pair_count as u64);
    assert_eq!(out.stats.closed, prior_open_count as u64);
    assert_eq!(out.stats.ground_closed, prior_open_count as u64);
    assert_eq!(ca_open_len(&r.st), prior_open_count);
    assert_eq!(out.report, NetReport::Running);
    let mut r = rig();
    let mut uncertain_ground = head_on(10_000.0);
    uncertain_ground[1].ground = GROUND_UNKNOWN;
    let out = step(&mut r, 0, &uncertain_ground);
    assert_eq!(out.stats.ground_excluded, 0);
    assert!(ca_open_len(&r.st) > 0);
}

// Kills raising the reserved one-on-the-ground flag or the ground field of an alert: a pair with
// an aircraft on the ground is not judged, so no open or logged alert carries either.
// REQ: OA-CA-016
#[test]
fn no_alert_carries_the_reserved_ground_flag_or_field() {
    assert_eq!(AF_ONE_GROUND, 32);
    let mut r = rig();
    let p = head_on(10_000.0);
    step(&mut r, 0, &p);
    let open_count = ca_open_len(&r.st);
    assert!(open_count > 0);
    for a in ca_open(&r.st).iter() {
        assert_eq!(a.flags & AF_ONE_GROUND, 0);
        assert_eq!(a.ground_either, 0);
    }
    let mut grounded = p;
    grounded[1].ground = ON_GROUND;
    for t in 1..4 {
        let out = step(&mut r, t, &grounded);
        assert_eq!(out.stats.ground_excluded, 1);
        assert_eq!(ca_open_len(&r.st), 0);
    }
    assert_eq!(r.alerts.items.len(), open_count);
    // A pair on the ground from its first cycle never opens an alert.
    let mut r2 = rig();
    step(&mut r2, 0, &grounded);
    step(&mut r2, 1, &grounded);
    assert_eq!(ca_open_len(&r2.st), 0);
    assert!(r2.alerts.items.is_empty());
    for a in r.alerts.items.iter() {
        assert_eq!(a.flags & AF_ONE_GROUND, 0);
        assert_eq!(a.ground_either, 0);
    }
}

// Kills generic-close logging and duplicate close-reason entries for a B-only ground transition.
// REQ: OA-CA-016
#[test]
fn one_ground_endpoint_closes_and_logs_the_open_instance_with_reason_once() {
    let mut r = rig();
    let p = head_on(10_000.0);
    step(&mut r, 0, &p);
    let original = ca_open(&r.st)
        .first()
        .copied()
        .expect("open conflict instance");
    let open_count = ca_open_len(&r.st);
    let alert_log_count = r.alerts.items.len();
    assert!(open_count > 0);
    let mut grounded = p;
    grounded[1].ground = ON_GROUND;
    let close_time_s = 1;
    let out = step(&mut r, close_time_s, &grounded);
    assert_eq!(
        ca_open_len(&r.st),
        open_count.saturating_sub(out.stats.closed as usize)
    );
    assert!(out.stats.ground_excluded > 0);
    assert_eq!(out.stats.closed, open_count as u64);
    assert_eq!(out.stats.ground_closed, open_count as u64);
    assert_eq!(ca_totals(&r.st).ground_closed, open_count as u64);
    let closed_entries = r
        .alerts
        .items
        .get(alert_log_count..)
        .expect("new alert log range");
    assert_eq!(closed_entries.len(), open_count);
    let closed = closed_entries
        .first()
        .copied()
        .expect("closed alert log entry");
    assert_eq!(
        (closed.addr_a, closed.addr_b, closed.start_ns, closed.end_ns),
        (
            original.addr_a,
            original.addr_b,
            original.start_ns,
            close_time_s * S
        )
    );
    assert_ne!(original.flags & AF_GROUND_CLOSED, AF_GROUND_CLOSED);
    assert_eq!(closed.flags & AF_GROUND_CLOSED, AF_GROUND_CLOSED);

    let open_before_next = ca_open_len(&r.st);
    let next = step(&mut r, close_time_s + 1, &grounded);
    assert_eq!(next.stats.closed, open_before_next as u64);
    assert_eq!(next.stats.ground_closed, open_before_next as u64);
    assert_eq!(r.alerts.items.len(), alert_log_count + open_count);

    alert_log_clear(&mut r.alerts);
    assert!(r.alerts.items.is_empty());
    assert_eq!(r.alerts.overflow, 0);
    step(&mut r, close_time_s + 2, &p);
    let reopened = ca_open(&r.st).first().copied().expect("new alert instance");
    assert!(reopened.start_ns > original.start_ns);
    assert_ne!(reopened.flags & AF_GROUND_CLOSED, AF_GROUND_CLOSED);
    let finishing = ca_open_len(&r.st);
    assert_eq!(
        ca_finish(&mut r.st, &mut r.alerts, &mut r.net),
        finishing as u64
    );
    assert!(r
        .alerts
        .items
        .iter()
        .all(|alert| alert.flags & AF_GROUND_CLOSED != AF_GROUND_CLOSED));
}

// REQ: OA-CA-017
#[test]
fn an_unknown_vertical_rate_is_flagged_and_the_pair_still_tested_vertically_within_the_bound() {
    // 4,000 ft apart and no rate for one of them: the level assumption would clear the pair, a
    // rate nobody knows might not. Tested against the bound (OA-CA-064), flagged RATE_UNKNOWN
    // (and not ALT_UNKNOWN).
    let mut p = head_on(14_000.0);
    p[1].vrate_fpm = f32::NAN;
    let mut r = rig();
    let out = step(&mut r, 0, &p);
    assert_eq!(
        (out.stats.rate_unknown_pairs, out.stats.alt_unknown_pairs),
        (1, 0)
    );
    ca_finish(&mut r.st, &mut r.alerts, &mut r.net);
    let a = r.alerts.items[0];
    assert_eq!(a.flags & AF_RATE_UNKNOWN, AF_RATE_UNKNOWN);
    assert_eq!(a.flags & AF_ALT_UNKNOWN, 0);
    assert!(a.min_v_miss_ft.is_finite() && a.v_eff_ft == 300.0);
    // With both rates known the same pair is vertically clear.
    let mut r = rig();
    step(&mut r, 0, &head_on(14_000.0));
    assert_eq!(ca_open_len(&r.st), 0);
}

// REQ: OA-CA-027
#[test]
fn the_conflict_decision_agrees_with_a_brute_force_scan_of_sampled_times_within_a_metre() {
    // The tested counterpart of the proofs of OA-CA-020: pseudo-random pairs over the stated
    // ranges, the decision against a scan of the look-ahead every 1/8 s, with a 1 m tolerance
    // in distance (and 1 ft vertically) and the scan's own resolution.
    const TOL_M: f64 = 1.0;
    const TOL_FT: f64 = 1.0;
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut u = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as f64 / (1u64 << 53) as f64
    };
    let (mut hits, mut clear) = (0u32, 0u32);
    for _ in 0..40_000 {
        let t_max = 30.0 + u() * 270.0;
        let h = 500.0 + u() * 20_000.0;
        let (rx, ry) = ((u() - 0.5) * 120_000.0, (u() - 0.5) * 120_000.0);
        let sp = u() * 700.0;
        let ang = u() * std::f64::consts::TAU;
        let (vx, vy) = (sp * ang.cos(), sp * ang.sin());
        let (dz, dvz, v) = (
            (u() - 0.5) * 6000.0,
            (u() - 0.5) * 60.0,
            100.0 + u() * 1500.0,
        );
        // Brute force: the first sampled time with both separations inside the limits less the
        // tolerance (a certain loss) and the last sampled time inside them plus the tolerance.
        let (mut certain, mut possible) = (false, false);
        let steps = (t_max * 8.0) as usize;
        for k in 0..=steps {
            let t = (k as f64 / 8.0).min(t_max);
            let d = ((rx + vx * t).hypot(ry + vy * t), (dz + dvz * t).abs());
            certain |= d.0 < h - TOL_M && d.1 < v - TOL_FT;
            possible |= d.0 < h + TOL_M && d.1 < v + TOL_FT;
        }
        let z = Vertical {
            dz_ft: dz,
            dvz_fps: dvz,
            v_eff_ft: v,
        };
        let got = conflict_span(rx, ry, vx, vy, h, Some(&z), t_max).is_some();
        // A certain loss is a conflict; no conflict means no sampled time was even possibly
        // inside. (A conflict whose overlap falls between two samples, shorter than 1/8 s of the
        // pass at speed, may be neither: the scan's resolution, not the decision's error.)
        if certain {
            assert!(
                got,
                "missed: {rx} {ry} {vx} {vy} {h} {dz} {dvz} {v} {t_max}"
            );
            hits += 1;
        }
        if !possible && !got {
            clear += 1;
        }
        if got && !possible {
            // The overlap between two samples: it must be shorter than one scan step at the
            // closing speed and the vertical rate allow, so the 1 m tolerance is not the margin.
            let s = conflict_span(rx, ry, vx, vy, h, Some(&z), t_max).unwrap();
            assert!(
                s.hi - s.lo <= 0.125 + 1e-9 || s.now,
                "invented: {rx} {ry} {vx} {vy} {h} {dz} {dvz} {v} {t_max} {s:?}"
            );
        }
    }
    assert!(hits > 500 && clear > 500, "{hits} {clear}");
}

// REQ: OA-CA-028
#[test]
fn a_pair_inside_a_limit_now_always_has_a_span_even_by_a_hair() {
    // Starting a hair inside the horizontal limit, in every direction of motion, slow, fast or
    // stationary: always a current span from zero.
    let h = 5000.0;
    for margin in [1.0, 1e-3, 1e-6, 1e-9, 1e-12] {
        for k in 0..64 {
            let ang = f64::from(k) / 64.0 * std::f64::consts::TAU;
            let (rx, ry) = ((h - margin) * ang.cos(), (h - margin) * ang.sin());
            for sp in [0.0, 4.0e-5, 1.0e-3, 1.0, 250.0, 700.0] {
                for dir in 0..8 {
                    let d = f64::from(dir) / 8.0 * std::f64::consts::TAU;
                    let (vx, vy) = (sp * d.cos(), sp * d.sin());
                    if rx * rx + ry * ry >= h * h {
                        continue;
                    }
                    let s = horizontal_span(rx, ry, vx, vy, h, 120.0)
                        .unwrap_or_else(|| panic!("none: {margin} {k} {sp} {dir}"));
                    assert!(s.now && s.lo == 0.0 && s.hi >= 0.0 && s.hi <= 120.0);
                }
            }
        }
        // Vertically: a hair inside the limit, climbing or descending at any rate or level.
        let v = 1000.0;
        for dz in [v - margin, margin - v, 0.0] {
            for dvz in [
                0.0, 4.0e-5, -4.0e-5, 1e-3, -1e-3, 50.0, -50.0, 2000.0, -2000.0,
            ] {
                let s = vertical_span(dz, dvz, v, 120.0)
                    .unwrap_or_else(|| panic!("none: {margin} {dz} {dvz}"));
                assert!(s.now && s.lo == 0.0 && s.hi >= 0.0 && s.hi <= 120.0);
            }
        }
    }
    // The exact edge is not inside, in either dimension.
    assert!(horizontal_span(h, 0.0, 0.0, 0.0, h, 120.0).is_none());
    assert!(vertical_span(1000.0, 0.0, 1000.0, 120.0).is_none());
    // Conflict (both) from a hair inside both, whatever the relative velocity.
    let z = Vertical {
        dz_ft: 1000.0 - 1e-9,
        dvz_fps: 20.0,
        v_eff_ft: 1000.0,
    };
    let p = predict(h - 1e-9, 0.0, 300.0, 0.0, h, Some(&z), 120.0).unwrap();
    assert!(p.now && p.ttl_s == 0.0);
}

/// The decision of one pair against a scan of the look-ahead every 1/8 s, with the tolerances of
/// the test below. Returns `(certain, got)` after asserting the two rules.
fn scan_agrees(p: [f64; 9]) -> (bool, bool) {
    const TOL_M: f64 = 1.0;
    const TOL_FT: f64 = 1.0;
    let [rx, ry, vx, vy, h, dz, dvz, v, t_max] = p;
    let (mut certain, mut possible) = (false, false);
    let steps = (t_max * 8.0) as usize;
    for k in 0..=steps {
        let t = (k as f64 / 8.0).min(t_max);
        let d = ((rx + vx * t).hypot(ry + vy * t), (dz + dvz * t).abs());
        certain |= d.0 < h - TOL_M && d.1 < v - TOL_FT;
        possible |= d.0 < h + TOL_M && d.1 < v + TOL_FT;
    }
    let z = Vertical {
        dz_ft: dz,
        dvz_fps: dvz,
        v_eff_ft: v,
    };
    let span = conflict_span(rx, ry, vx, vy, h, Some(&z), t_max);
    if certain {
        assert!(span.is_some(), "missed: {p:?}");
    }
    if let Some(s) = span {
        assert!(
            possible || s.hi - s.lo <= 0.125 + 1e-9 || s.now,
            "invented: {p:?} {s:?}"
        );
        assert!(0.0 <= s.lo && s.lo <= s.hi && s.hi <= t_max, "{p:?} {s:?}");
    }
    (certain, span.is_some())
}

// REQ: OA-CA-027
#[test]
fn the_decision_agrees_with_a_scan_for_stationary_level_current_and_edge_pairs() {
    let mut s = 0xD1B5_4A32_D192_ED03u64;
    let mut u = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as f64 / (1u64 << 53) as f64
    };
    let tau = std::f64::consts::TAU;
    let (mut certain_n, mut got_n) = ([0u32; 4], [0u32; 4]);
    for n in 0..40_000u32 {
        let kind = (n % 4) as usize;
        let t_max = 30.0 + u() * 270.0;
        let h = 500.0 + u() * 20_000.0;
        let v = 100.0 + u() * 1500.0;
        let sp = u() * 700.0;
        let ang = u() * tau;
        let (mut vx, mut vy) = (sp * ang.cos(), sp * ang.sin());
        let mut dvz = (u() - 0.5) * 60.0;
        let mut dz = (u() - 0.5) * 3000.0;
        let a = u() * tau;
        let d: f64;
        match kind {
            // Stationary or slower than the threshold, close enough to be inside, near the edge.
            0 => {
                let sp = if n % 8 == 0 { 0.0 } else { u() * 4.0e-5 };
                vx = sp * ang.cos();
                vy = sp * ang.sin();
                d = h + (u() - 0.5) * 6.0;
            }
            // Level (no relative rate, or one under the threshold) and a vertical separation at the
            // edge.
            1 => {
                dvz = if n % 8 == 1 {
                    0.0
                } else {
                    (u() - 0.5) * 8.0e-5
                };
                dz = v + (u() - 0.5) * 6.0;
                dz = if n % 2 == 0 { dz } else { -dz };
                d = u() * h * 1.5;
            }
            // Current: inside both now, by a margin of a hair to a few metres.
            2 => {
                d = h - 10f64.powf(-9.0 + u() * 9.0);
                dz = v - 10f64.powf(-9.0 + u() * 9.0);
            }
            // At the edge of the look-ahead: the pair reaches the limit about at t_max.
            _ => {
                let toward = (u() - 0.5) * 6.0;
                vx = -sp * a.cos();
                vy = -sp * a.sin();
                d = h + sp * t_max + toward;
                dz = (u() - 0.5) * v;
                dvz = 0.0;
            }
        }
        let (rx, ry) = (d * a.cos(), d * a.sin());
        let (c, g) = scan_agrees([rx, ry, vx, vy, h, dz, dvz, v, t_max]);
        certain_n[kind] += u32::from(c);
        got_n[kind] += u32::from(g);
    }
    // Every kind produced both certain losses and decisions, so none is tested vacuously.
    for k in 0..4 {
        assert!(
            certain_n[k] > 100 && got_n[k] > 100,
            "{k} {certain_n:?} {got_n:?}"
        );
    }
}

// REQ: OA-CA-013
#[test]
fn a_log_too_large_to_allocate_is_an_error_not_an_abort() {
    assert!(alert_log_new(usize::MAX).is_err());
    assert!(event_log_new(usize::MAX).is_err());
    assert!(alert_log_new(4).is_ok() && event_log_new(4).is_ok());
}

/// A track at `(lat, lon)` degrees with a 95 % radius and a velocity, at 10,000 ft, level.
fn at(addr: u32, lat: f64, lon: f64, ve: f32, vn: f32, r95: f32) -> CaTrack {
    CaTrack {
        lat_deg: lat,
        lon_deg: lon,
        addr,
        vel_east_mps: ve,
        vel_north_mps: vn,
        r95_m: r95,
        alt_ft: 10_000.0,
        vrate_fpm: 0.0,
        flags: 0,
        ground: AIRBORNE,
        alt_age_ds: 0,
        bound_fpm: 0,
        report_rate_q4: oa_ca::NO_REPORT_RATE,
        tracker_rate_q4: 0,
        tracker_half_q4: oa_ca::NO_TRACKER_RANGE,
    }
}

/// The second track of a pair whose first is at `(lat, lon)`: the point of the circle of angular
/// radius `th` about it farthest in longitude (the tangent point), east or west.
fn tangent_point(lat: f64, lon: f64, th: f64, east: bool) -> (f64, f64) {
    let p = lat.to_radians();
    let lat2 = (p.sin() / th.cos()).asin().to_degrees();
    let dl = (th.sin() / p.cos()).asin().to_degrees();
    (lat2, lon + if east { dl } else { -dl })
}

// REQ: OA-CA-033
#[test]
fn the_grid_finds_a_pair_at_its_radius_in_every_direction_up_to_85_degrees_of_latitude() {
    // The hardest pair for the cell search: at the reach of the pair, at the tangent point, where
    // the longitude difference is greatest. Two aircraft at 300 m/s: a radius of 77 km.
    for band_m in [10_000.0, 100_000.0, 1.0e6] {
        let mut c = cfg();
        c.grid_band_m = band_m;
        let mut deg10 = -850i32;
        while deg10 <= 850 {
            let lat = f64::from(deg10) / 10.0;
            let radius = 120.0 * 600.0 + 5000.0;
            for east in [true, false] {
                // An angular distance that puts the exact separation at the pair's radius.
                let mut th = radius / 6_356_752.0;
                let (mut lat2, mut lon2) = (0.0, 0.0);
                for _ in 0..4 {
                    (lat2, lon2) = tangent_point(lat.abs(), 10.0, th, east);
                    if lat < 0.0 {
                        lat2 = -lat2;
                    }
                    let (x, y) = oa_geo::aeqd::project(&frame_new(lat, 10.0), lat2, lon2);
                    th *= radius / x.hypot(y);
                }
                let rows = [
                    at(1, lat, 10.0, 300.0, 0.0, 0.0),
                    at(2, lat2, lon2, -300.0, 0.0, 0.0),
                ];
                let mut r = rig_with(&c);
                let out = step(&mut r, 0, &rows);
                assert_eq!(out.stats.candidates, 1, "{lat} {east} {band_m}");
                // The tangent point is poleward of the first track: past 85 it is a counted row, and
                // is still found.
                assert_eq!(out.stats.rows_high_lat, u64::from(lat2.abs() > 85.0));
            }
            deg10 += 5;
        }
    }
}

// REQ: OA-CA-033
#[test]
fn a_busy_scatter_at_high_latitude_with_a_capped_radius_is_evaluated_and_running() {
    // 60 N, 70 N and 80 N: a track with the largest radius the cap allows used to set the
    // latitude limit of the whole cycle (about 46 degrees for it) and degrade the net.
    for (lat0, seed) in [(60.0, 3u64), (70.0, 4), (80.0, 5)] {
        let mut s = seed;
        let mut next = move || {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (s >> 33) as f64 / (1u64 << 31) as f64
        };
        let f = frame_new(lat0, 20.0);
        let mut rows: Vec<CaTrack> = (0..200)
            .map(|k| {
                let (x, y) = ((next() - 0.5) * 300_000.0, (next() - 0.5) * 300_000.0);
                let (lat, lon) = unproject(&f, x, y).unwrap();
                let (ve, vn) = ((next() - 0.5) * 500.0, (next() - 0.5) * 500.0);
                at(
                    100 + k,
                    lat,
                    lon,
                    ve as f32,
                    vn as f32,
                    (next() * 300.0) as f32,
                )
            })
            .collect();
        rows[7].r95_m = 20_000.0;
        let mut fine = cfg();
        fine.max_tracks = 256;
        fine.max_candidates = 40_000;
        let mut coarse = fine;
        coarse.grid_band_m = 1.0e6;
        let (mut a, mut b) = (rig_with(&fine), rig_with(&coarse));
        let (oa, ob) = (step(&mut a, 0, &rows), step(&mut b, 0, &rows));
        assert_eq!(oa.stats.candidates, ob.stats.candidates);
        assert_eq!(ca_open(&a.st), ca_open(&b.st));
        // The oracle: every pair whose exact separation is inside its radius is a candidate.
        let mut inside = 0u64;
        let sp = |t: &CaTrack| f64::from(t.vel_east_mps).hypot(f64::from(t.vel_north_mps));
        for (i, p) in rows.iter().enumerate() {
            for q in &rows[i + 1..] {
                let (x, y) =
                    oa_geo::aeqd::project(&frame_new(p.lat_deg, p.lon_deg), q.lat_deg, q.lon_deg);
                let radius =
                    120.0 * (sp(p) + sp(q)) + 5000.0 + f64::from(p.r95_m) + f64::from(q.r95_m);
                inside += u64::from(x.hypot(y) <= radius);
            }
        }
        assert!(
            inside > 100 && oa.stats.candidates >= inside,
            "{lat0} {inside}"
        );
        assert!(oa.stats.pairs_chord > 0, "{lat0}");
        assert_eq!(oa.stats.rows_high_lat, 0);
        assert_eq!(oa.stats.r95_clamped, 0);
        assert_eq!(oa.report, NetReport::Running, "{lat0}");
    }
}

// REQ: OA-CA-033
#[test]
fn rows_above_85_degrees_are_counted_and_the_net_is_degraded_for_input() {
    let rows = [
        at(1, 85.0, 10.0, 100.0, 0.0, 0.0),
        at(2, 85.5, 10.0, 100.0, 0.0, 0.0),
        at(3, -86.0, 10.0, 100.0, 0.0, 0.0),
        at(4, 60.0, 10.0, 100.0, 0.0, 0.0),
    ];
    let mut r = rig();
    let out = step(&mut r, 0, &rows);
    assert_eq!(out.stats.rows_high_lat, 2);
    assert_eq!(out.work_short, 0);
    assert_eq!(out.input_short, 2);
    assert_eq!(
        out.report,
        NetReport::Degraded {
            reason: Reason::InputMissing,
            area: oa_safety::net::Area::Whole,
            count: 2
        }
    );
}

// REQ: OA-CA-033
#[test]
fn pairs_straddling_the_antimeridian_are_found_inside_their_reach_and_not_beyond_it() {
    // Two aircraft at 300 m/s: a pair radius of 120 * 600 + 5 NM, the scan's largest minimum with
    // a default below it (OA-CA-070). The second track is the point
    // `frac` of the radius due east (or west) of the first by the exact projection, with the first
    // placed so that the pair has the antimeridian between them; the oracle is that projection.
    let radius = 120.0 * 600.0 + FIVE_NM_M;
    for band_m in [10_000.0, 100_000.0, 1.0e6] {
        let mut c = cfg();
        c.grid_band_m = band_m;
        for lat in [60.0, 75.0, 84.9, -60.0, -75.0, -84.9] {
            for east in [true, false] {
                for (frac, found) in [(0.99, 1u64), (1.05, 0)] {
                    for swap in [false, true] {
                        let d = frac * radius;
                        let half = d / (110_900.0 * f64::cos(f64::to_radians(lat))) / 2.0;
                        let lon1 = if east { 180.0 - half } else { -180.0 + half };
                        let f = frame_new(lat, lon1);
                        let (lat2, lon2) = unproject(&f, if east { d } else { -d }, 0.0).unwrap();
                        // They straddle the antimeridian.
                        assert!(lon1 * lon2 < 0.0, "{lat} {east} {lon1} {lon2}");
                        let (x, y) = oa_geo::aeqd::project(&f, lat2, lon2);
                        assert_eq!(x.hypot(y) <= radius, found == 1, "{lat} {east} {frac}");
                        let (a, b) = (
                            at(1, lat, lon1, 300.0, 0.0, 0.0),
                            at(2, lat2, lon2, -300.0, 0.0, 0.0),
                        );
                        let rows = if swap { [b, a] } else { [a, b] };
                        let mut r = rig_with(&c);
                        let out = step(&mut r, 0, &rows);
                        assert_eq!(
                            out.stats.candidates, found,
                            "lat {lat} east {east} frac {frac} swap {swap} band {band_m}"
                        );
                    }
                }
            }
        }
    }
}

// Mutation: replace ca_checkpoint with None; this owning-package test also checks the clone path.
#[test]
fn ca_checkpoint_copies_open_state_and_continues_independently() {
    let mut source = rig();
    let rows = head_on(10_000.0);
    step(&mut source, 0, &rows);

    let expected_open = ca_open(&source.st).to_vec();
    assert!(!expected_open.is_empty());
    let expected_totals = ca_totals(&source.st);
    let checkpoint = ca_checkpoint(&source.st).expect("open conflict state checkpoints");
    assert_eq!(ca_open(&checkpoint), expected_open.as_slice());
    assert_eq!(ca_totals(&checkpoint), expected_totals);

    let mut resumed = rig();
    resumed.st = checkpoint;
    ca_note_lost_input(&mut source.st, 1);
    let source_next = step(&mut source, 1, &rows);
    let resumed_next = step(&mut resumed, 1, &rows);
    assert_ne!(source_next, resumed_next);

    let source_continued = step(&mut source, 2, &rows);
    let resumed_continued = step(&mut resumed, 2, &rows);
    assert_eq!(source_continued, resumed_continued);
}

/// Three isolated pairs, 500 m apart each and 100 km from the next: three candidates, three
/// alerts opened in the first cycle.
fn three_pairs() -> Vec<CaTrack> {
    [
        still(1, 0.0, 0.0, 500.0),
        still(3, 100_000.0, 0.0, 500.0),
        still(5, 200_000.0, 0.0, 500.0),
    ]
    .concat()
}

// Every table the regional profile sizes from its traffic holds exactly its capacity without a
// drop and, one past it, counts the loss and degrades the net (it is never shown clear). The
// candidate table, the open table and the closed-alert log, each at N and at N - 1 for three pairs.
// Mutation killed: `<` to `<=` in the room tests of the candidate, open and log tables.
// REQ: OA-CA-010, OA-CA-014
#[test]
fn each_table_holds_exactly_its_capacity_and_one_past_it_is_counted_and_degrades_the_net() {
    let rows = three_pairs();
    // Candidate table.
    let mut c = cfg();
    c.max_candidates = 3;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &rows);
    assert_eq!((out.stats.candidates, out.stats.candidates_dropped), (3, 0));
    assert_eq!(out.report, NetReport::Running);
    assert_eq!(ca_open_len(&r.st), 3);
    c.max_candidates = 2;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &rows);
    assert_eq!((out.stats.candidates, out.stats.candidates_dropped), (3, 1));
    assert!(matches!(out.report, NetReport::Degraded { .. }));
    assert_eq!(ca_open_len(&r.st), 2);
    // Open table.
    let mut c = cfg();
    c.max_open = 3;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &rows);
    assert_eq!((out.stats.opened, out.stats.open_dropped), (3, 0));
    assert_eq!(out.report, NetReport::Running);
    c.max_open = 2;
    let mut r = rig_with(&c);
    let out = step(&mut r, 0, &rows);
    assert_eq!((out.stats.opened, out.stats.open_dropped), (2, 1));
    assert!(matches!(out.report, NetReport::Degraded { .. }));
    // Closed-alert log: the three alerts end together once the pairs are gone.
    let mut r = rig();
    r.alerts = alert_log_new(3).unwrap();
    step(&mut r, 0, &rows);
    let mut dropped = 0;
    for t in 1..=6 {
        let out = step(&mut r, t, &[]);
        dropped += out.stats.alerts_dropped;
        assert_eq!(out.report, NetReport::Running);
    }
    assert_eq!(
        (r.alerts.items.len(), r.alerts.overflow, dropped),
        (3, 0, 0)
    );
    let mut r = rig();
    r.alerts = alert_log_new(2).unwrap();
    step(&mut r, 0, &rows);
    let mut degraded = false;
    for t in 1..=6 {
        let out = step(&mut r, t, &[]);
        dropped += out.stats.alerts_dropped;
        degraded |= matches!(out.report, NetReport::Degraded { .. });
    }
    assert_eq!(
        (r.alerts.items.len(), r.alerts.overflow, dropped),
        (2, 1, 1)
    );
    assert!(degraded);
}

// A cycle finds no more candidate pairs than the grid spent work on: each pair is appended after
// the unit of work for the track met in a cell, so the candidate table never needs more entries
// than the work budget, the bound the regional profile sizes it to. Twenty stacked aircraft (190
// pairs) at every budget from 1 to 700: the candidates never exceed the work done, and the work
// never exceeds the budget; with the budget met, every pair is found.
// Mutation killed: counting a candidate without its unit of work, or letting work pass the budget.
// REQ: OA-CA-010
#[test]
fn a_cycle_finds_no_more_candidate_pairs_than_the_work_budget() {
    let rows: Vec<CaTrack> = (0..20u32)
        .map(|k| trk(10 + k, f64::from(k) * 10.0, 0.0, 0.0, 0.0, 10_000.0))
        .collect();
    let mut all_found = None;
    for budget in 1..=700u64 {
        let mut c = cfg();
        c.work_budget = budget;
        c.max_candidates = 4096;
        let mut r = rig_with(&c);
        let out = step(&mut r, 0, &rows);
        assert!(out.stats.grid_work <= budget, "budget {budget}");
        assert!(
            out.stats.candidates <= out.stats.grid_work,
            "budget {budget}"
        );
        assert_eq!(out.stats.candidates_dropped, 0);
        if out.stats.tracks_unscanned == 0 {
            all_found.get_or_insert((budget, out.stats.candidates));
        }
    }
    let (budget, found) = all_found.expect("a budget of 700 covers 20 aircraft");
    assert_eq!(found, 190);
    assert!(budget >= 190, "190 pairs need at least 190 units of work");
}

/// A head-on pair 40 km apart whose horizontal loss lasts from 87.5 s to 112.5 s of the 120 s
/// look-ahead, `dz_ft` apart, with the rates of `a` and `b` (NaN for unknown).
fn stacked(dz_ft: f32, rate_a: f32, rate_b: f32) -> [CaTrack; 2] {
    let mut p = head_on(10_000.0 + dz_ft);
    p[0].vrate_fpm = rate_a;
    p[1].vrate_fpm = rate_b;
    p
}

fn alerts_for(rows: &[CaTrack]) -> (usize, Rig) {
    let mut r = rig();
    step(&mut r, 0, rows);
    (ca_open_len(&r.st), r)
}

// REQ: OA-CA-064
#[test]
fn one_unknown_rate_is_bounded_and_the_bound_is_met_at_its_edge() {
    // The unknown aircraft may close 8,000 ft/min (133.33 ft/s), so the pair reaches the 300 ft
    // limit from `dz` after (dz - 300) / 133.33 s, and the loss overlaps the horizontal one
    // (until 112.5 s, a few ms more on the chart) while dz - 300 < 15,000. The pair is tested
    // 100 ft either side of that edge; `the_bounded_span_...` tests the edge itself.
    for (dz, alert) in [(15_200.0, true), (15_400.0, false), (4_000.0, true)] {
        // Either aircraft may be the one without a rate.
        for rows in [stacked(dz, 0.0, f32::NAN), stacked(dz, f32::NAN, 0.0)] {
            let (open, r) = alerts_for(&rows);
            assert_eq!(open == 1, alert, "dz {dz}");
            if alert {
                let a = ca_open(&r.st)[0];
                assert_eq!(a.flags & AF_RATE_UNKNOWN, AF_RATE_UNKNOWN);
                assert_eq!(a.v_eff_ft, 300.0);
            }
        }
    }
}

// REQ: OA-CA-064
#[test]
fn both_unknown_rates_are_bounded_at_twice_the_rate() {
    // Both may close, 266.67 ft/s: the edge is at 112.5 * 266.67 + 300 = 30,300 ft.
    for (dz, alert) in [(30_200.0, true), (30_400.0, false)] {
        let (open, _) = alerts_for(&stacked(dz, f32::NAN, f32::NAN));
        assert_eq!(open == 1, alert, "dz {dz}");
    }
}

// REQ: OA-CA-064
#[test]
fn a_known_rate_counts_in_the_bound_of_the_pair() {
    // The known aircraft climbs 6,000 ft/min toward the other, which may descend 8,000: closure
    // 14,000 ft/min, the edge at 112.5 * 233.33 + 300 = 26,550 ft. Climbing away shortens it:
    // closure 2,000 ft/min, the edge at 112.5 * 33.33 + 300 = 4,050 ft.
    for (dz, rate_a, alert) in [
        (26_450.0, 6_000.0, true),
        (26_650.0, 6_000.0, false),
        (3_950.0, -6_000.0, true),
        (4_150.0, -6_000.0, false),
    ] {
        let (open, _) = alerts_for(&stacked(dz, rate_a, f32::NAN));
        assert_eq!(open == 1, alert, "dz {dz} rate {rate_a}");
    }
}

// REQ: OA-CA-064
#[test]
fn a_transport_emergency_descent_with_no_rate_is_alerted_and_so_is_its_known_twin() {
    // 7,000 ft/min down from 11,667 ft above reaches the traffic's level in 100 s, inside the
    // horizontal loss: alerted with the rate known, and with it unknown.
    let (open, r) = alerts_for(&stacked(11_667.0, 0.0, -7_000.0));
    assert_eq!(open, 1);
    assert_eq!(ca_open(&r.st)[0].flags & AF_RATE_UNKNOWN, 0);
    let (open, r) = alerts_for(&stacked(11_667.0, 0.0, f32::NAN));
    assert_eq!(open, 1);
    assert_eq!(ca_open(&r.st)[0].flags & AF_RATE_UNKNOWN, AF_RATE_UNKNOWN);
    // Faster than the bound is outside what the bound covers: 9,000 ft/min from 16,000 ft above
    // reaches the limit in 105 s and is alerted when the rate is known, not when it is unknown.
    assert_eq!(alerts_for(&stacked(16_000.0, 0.0, -9_000.0)).0, 1);
    assert_eq!(alerts_for(&stacked(16_000.0, 0.0, f32::NAN)).0, 0);
}

// REQ: OA-CA-064
#[test]
fn an_unknown_altitude_keeps_the_horizontal_only_test() {
    let mut p = head_on(f32::NAN);
    p[0].vrate_fpm = f32::NAN;
    let (open, r) = alerts_for(&p);
    assert_eq!(open, 1);
    let a = ca_open(&r.st)[0];
    assert_eq!(a.flags & AF_ALT_UNKNOWN, AF_ALT_UNKNOWN);
    assert_eq!(a.flags & AF_RATE_UNKNOWN, 0);
    assert!(a.v_eff_ft.is_nan());
}

// REQ: OA-CA-064
#[test]
fn the_bounded_span_holds_the_span_of_every_rate_in_the_range() {
    // Soundness: for any known relative rate inside the range, the vertical interval of the
    // known rate lies inside the bounded one, so no loss that a known rate in the range gives
    // is dropped or starts later.
    let bound = 8_000.0 / 60.0;
    for dz in [
        -20_000.0, -5_000.0, -400.0, 0.0, 250.0, 301.0, 3_000.0, 12_000.0, 40_000.0,
    ] {
        for (lo, hi) in [(-bound, bound), (-2.0 * bound, 2.0 * bound), (-3.0, 90.0)] {
            let wide = bounded_vertical_span(dz, lo, hi, 300.0, 120.0);
            for k in 0..=40 {
                let r = lo + (hi - lo) * f64::from(k) / 40.0;
                if let Some(s) = vertical_span(dz, r, 300.0, 120.0) {
                    let w = wide.expect("a rate in the range loses separation");
                    assert!(
                        w.lo <= s.lo + 1e-9 && w.hi + 1e-9 >= s.hi,
                        "dz {dz} rate {r}"
                    );
                    assert_eq!(w.now, s.now);
                }
            }
        }
    }
    // The edge: from 15,300 ft at 133.33 ft/s the 300 ft limit is reached at 112.5 s exactly.
    let edge = |dz: f64| bounded_vertical_span(dz, -bound, bound, 300.0, 112.5);
    assert!(edge(15_299.0).is_some() && edge(15_301.0).is_none());
    // The span of a range, to the end: a pair exactly at the limit is not inside, so the slowest
    // rate does not keep it in (it ends at the end of the fastest closing); inside, the rate
    // nearest to level does.
    let ends = |dz: f64, lo: f64, hi: f64| {
        let s = bounded_vertical_span(dz, lo, hi, 300.0, 120.0).unwrap();
        (s.lo, s.hi, s.now)
    };
    assert_eq!(ends(300.0, -50.0, 50.0), (0.0, 12.0, false));
    assert_eq!(ends(-300.0, -50.0, 50.0), (0.0, 12.0, false));
    assert_eq!(ends(0.0, -50.0, 50.0), (0.0, 120.0, true));
    assert_eq!(ends(0.0, 10.0, 50.0), (0.0, 30.0, true));
    assert_eq!(ends(0.0, -50.0, -10.0), (0.0, 30.0, true));
    assert_eq!(ends(-5_000.0, -50.0, 50.0), (94.0, 120.0, false));
    assert_eq!(
        bounded_vertical_span(5_000.0, -100.0, -20.0, 300.0, 300.0).map(|s| (s.lo, s.hi.round())),
        Some((47.0, 265.0))
    );
    // A range of one rate is that rate.
    assert_eq!(
        bounded_vertical_span(3_000.0, -40.0, -40.0, 300.0, 120.0),
        vertical_span(3_000.0, -40.0, 300.0, 120.0)
    );
    // A pair that cannot close within the look-ahead gives no span.
    assert!(bounded_vertical_span(20_000.0, -100.0, 100.0, 300.0, 120.0).is_none());
}

// REQ: OA-CA-064
#[test]
fn the_rate_bound_is_only_for_known_altitudes_with_an_unknown_rate() {
    let rb = |alt: (f32, f32), rate: (f32, f32), age: (u16, u16)| {
        rate_bound(alt, rate, age, (8_000.0, 8_000.0))
    };
    assert_eq!(rb((1000.0, 5000.0), (0.0, 0.0), (0, 0)), None);
    assert_eq!(rb((f32::NAN, 5000.0), (f32::NAN, 0.0), (0, 0)), None);
    assert_eq!(rb((1000.0, f32::NAN), (0.0, f32::NAN), (0, 0)), None);
    let (dz, (lo, hi), moved) = rb((1000.0, 5000.0), (600.0, f32::NAN), (900, 50)).unwrap();
    assert_eq!(dz, 4000.0);
    assert!((lo - (-8_000.0 - 600.0) / 60.0).abs() < 1e-12);
    assert!((hi - (8_000.0 - 600.0) / 60.0).abs() < 1e-12);
    // Only the aircraft of unknown rate may have moved unseen: 8,000 ft/min for 5 s.
    assert!((moved - 8_000.0 / 60.0 * 5.0).abs() < 1e-9);
    // Both unknown: the two ages add; the known aircraft's age counts for nothing.
    let (_, _, moved) = rb((1000.0, 5000.0), (f32::NAN, f32::NAN), (100, 50)).unwrap();
    assert!((moved - 8_000.0 / 60.0 * 15.0).abs() < 1e-9);
    let (_, _, moved) = rb((1000.0, 5000.0), (0.0, f32::NAN), (900, 0)).unwrap();
    assert_eq!(moved, 0.0);
}

// REQ: OA-CA-064
#[test]
fn each_aircraft_of_unknown_rate_has_its_own_bound() {
    let rb = |bound: (f64, f64)| {
        rate_bound((1000.0, 5000.0), (f32::NAN, f32::NAN), (100, 50), bound).unwrap()
    };
    // The first aircraft's bound is for its range and its age (10 s) only, the second's for its own
    // (5 s): 6,000 and 24,000 ft/min.
    let (_, (lo, hi), moved) = rb((6_000.0, 24_000.0));
    assert!((lo - (-24_000.0 - 6_000.0) / 60.0).abs() < 1e-12);
    assert!((hi - (24_000.0 + 6_000.0) / 60.0).abs() < 1e-12);
    assert!((moved - (6_000.0 / 60.0 * 10.0 + 24_000.0 / 60.0 * 5.0)).abs() < 1e-9);
    // Swapped bounds change the moved distance, not the range: the ages stay with their aircraft.
    let (_, (lo2, hi2), moved2) = rb((24_000.0, 6_000.0));
    assert_eq!((lo2, hi2), (lo, hi));
    assert!((moved2 - (24_000.0 / 60.0 * 10.0 + 6_000.0 / 60.0 * 5.0)).abs() < 1e-9);
    // A known rate takes no bound at all.
    let (_, (lo3, hi3), moved3) = rate_bound(
        (1000.0, 5000.0),
        (600.0, f32::NAN),
        (900, 50),
        (99_999.0, 6_000.0),
    )
    .unwrap();
    assert!((lo3 - (-6_000.0 - 600.0) / 60.0).abs() < 1e-12);
    assert!((hi3 - (6_000.0 - 600.0) / 60.0).abs() < 1e-12);
    assert!((moved3 - 6_000.0 / 60.0 * 5.0).abs() < 1e-9);
}

// REQ: OA-CA-064
#[test]
fn the_bounded_prediction_misses_vertically_by_the_rate_that_closes_most() {
    let hs = Span {
        lo: 0.0,
        hi: 120.0,
        now: true,
    };
    // 5,000 ft above, the pair may close 100 ft/s (relative rate -100) or open at 50: the miss
    // is that of the closing rate, which passes through level (zero), not the opening one (5,000).
    let p = predict_bounded(&hs, 7.0, (5_000.0, (-100.0, 50.0), 0.0), 300.0, 120.0).unwrap();
    assert_eq!((p.v_miss_ft, p.h_miss_m, p.now), (0.0, 7.0, false));
    // And 5,000 ft below, the same from the other end of the range.
    let p = predict_bounded(&hs, 7.0, (-5_000.0, (-50.0, 100.0), 0.0), 300.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 0.0);
    // No rate in the range loses separation: no prediction.
    assert!(predict_bounded(&hs, 7.0, (40_000.0, (-100.0, 100.0), 0.0), 300.0, 120.0).is_none());
    // A separation known to 500 ft: 3,500 ft is 3,000 ft at nearest, and the closing rate of 10
    // ft/s for 120 s leaves 1,800 ft, from either side.
    let p = predict_bounded(&hs, 7.0, (3_500.0, (-10.0, 5.0), 500.0), 2_000.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 1_800.0);
    let p = predict_bounded(&hs, 7.0, (-3_500.0, (-5.0, 10.0), 500.0), 2_000.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 1_800.0);
    // Past the 500 ft by one foot more or less: 1,801 and 1,799 ft.
    let p = predict_bounded(&hs, 7.0, (3_501.0, (-10.0, 5.0), 500.0), 2_000.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 1_801.0);
    let p = predict_bounded(&hs, 7.0, (3_499.0, (-10.0, 5.0), 500.0), 2_000.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 1_799.0);
    let p = predict_bounded(&hs, 7.0, (-3_501.0, (-5.0, 10.0), 500.0), 2_000.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 1_801.0);
    let p = predict_bounded(&hs, 7.0, (-3_499.0, (-5.0, 10.0), 500.0), 2_000.0, 120.0).unwrap();
    assert_eq!(p.v_miss_ft, 1_799.0);
}

// REQ: OA-CA-064
#[test]
fn an_altitude_known_only_to_its_age_widens_the_span_from_the_nearest_separation() {
    let ends = |dz: f64, moved: f64| {
        aged_vertical_span(dz, -10.0, 10.0, moved, 300.0, 120.0).map(|s| (s.lo, s.hi, s.now))
    };
    // No age is the bounded span, including an end before the look-ahead's.
    for dz in [3_000.0, 0.0, 250.0, -250.0, -3_000.0] {
        assert_eq!(
            aged_vertical_span(dz, -10.0, 10.0, 0.0, 300.0, 120.0),
            bounded_vertical_span(dz, -10.0, 10.0, 300.0, 120.0)
        );
    }
    let opening = bounded_vertical_span(0.0, 5.0, 10.0, 300.0, 120.0);
    assert_eq!(opening.map(|s| s.hi), Some(60.0));
    assert_eq!(
        aged_vertical_span(0.0, 5.0, 10.0, 0.0, 300.0, 120.0),
        opening
    );
    // A little age ends the loss with the look-ahead.
    assert_eq!(ends(0.0, 1.0), Some((0.0, 120.0, true)));
    // 3,000 ft apart that may have moved 2,000: 1,000 apart at nearest, 700 ft over the limit at 10
    // ft/s, 70 s, and in loss from then to the end whatever the separation turns out to be.
    assert_eq!(ends(3_000.0, 2_000.0), Some((70.0, 120.0, false)));
    assert_eq!(ends(-3_000.0, 2_000.0), Some((70.0, 120.0, false)));
    // Nearest separation exactly at the limit is not inside; a foot closer is.
    assert_eq!(ends(2_300.0, 2_000.0), Some((0.0, 120.0, false)));
    assert_eq!(ends(2_300.0, 2_001.0), Some((0.0, 120.0, true)));
    assert_eq!(ends(-2_300.0, 2_001.0), Some((0.0, 120.0, true)));
    // Inside the age of the altitude, level is possible.
    assert_eq!(ends(1_500.0, 2_000.0), Some((0.0, 120.0, true)));
    // Too far for the rate and the age together: none.
    assert_eq!(ends(30_000.0, 2_000.0), None);
}

// REQ: OA-CA-064
#[test]
fn a_stale_altitude_of_an_unknown_rate_track_brings_a_distant_pair_into_the_alert() {
    // 15,400 ft apart is outside the 15,300 ft edge of the unknown rate (the 100 ft margin of
    // `one_unknown_rate_is_bounded...`); one second of age on the unknown track moves it 133 ft.
    let aged = |dz: f32, rate_a: f32, rate_b: f32, age_a: u16, age_b: u16| {
        let mut p = stacked(dz, rate_a, rate_b);
        p[0].alt_age_ds = age_a;
        p[1].alt_age_ds = age_b;
        alerts_for(&p).0
    };
    assert_eq!(aged(15_400.0, 0.0, f32::NAN, 0, 0), 0);
    assert_eq!(aged(15_400.0, 0.0, f32::NAN, 0, 10), 1);
    assert_eq!(aged(15_400.0, f32::NAN, 0.0, 10, 0), 1);
    // The age of a known-rate track counts for nothing.
    assert_eq!(aged(15_400.0, 0.0, f32::NAN, 600, 0), 0);
    // Both unknown, 200 ft past their edge: two ages of 1 s each.
    assert_eq!(aged(30_500.0, f32::NAN, f32::NAN, 0, 0), 0);
    assert_eq!(aged(30_500.0, f32::NAN, f32::NAN, 10, 10), 1);
    // A 38 s old altitude with no rate: 8,000 ft/min covers 5,000 ft.
    assert_eq!(aged(20_000.0, 0.0, f32::NAN, 0, 380), 1);
    assert_eq!(aged(20_500.0, 0.0, f32::NAN, 0, 380), 0);
}

/// The production bound (OA-CA-064) on the test configuration.
fn production() -> CaConfig {
    CaConfig {
        vrate_bound_fpm: DEFAULT_VRATE_BOUND_FPM,
        ..cfg()
    }
}

/// Alerts opened at the first cycle of `rows` under `c`, with the alert.
fn first_cycle(c: &CaConfig, rows: &[CaTrack]) -> Option<Alert> {
    let mut r = rig_with(c);
    step(&mut r, 0, rows);
    ca_open(&r.st).first().copied()
}

/// `stacked` with the unknown altitude ages of the two tracks.
fn aged_pair(dz: f32, rate_a: f32, rate_b: f32, age_a: u16, age_b: u16) -> [CaTrack; 2] {
    let mut p = stacked(dz, rate_a, rate_b);
    p[0].alt_age_ds = age_a;
    p[1].alt_age_ds = age_b;
    p
}

// REQ: OA-CA-064
#[test]
fn the_production_bound_is_10000_feet_a_minute_and_is_met_at_its_edge_through_the_cycle() {
    assert_eq!(DEFAULT_VRATE_BOUND_FPM, 10_000.0);
    let c = production();
    // Head-on, 40 km apart: the horizontal loss ends at about 112.5 s. One unknown rate closes at
    // most 166.67 ft/s, so the pair is inside the 300 ft limit from about 19,050 ft at the end of
    // it; 100 ft either side is clear of the chart's few-second shift of the horizontal loss.
    for (dz, alert) in [(18_950.0, true), (19_150.0, false)] {
        for rows in [stacked(dz, 0.0, f32::NAN), stacked(dz, f32::NAN, 0.0)] {
            assert_eq!(first_cycle(&c, &rows).is_some(), alert, "dz {dz}");
        }
        // The same below, from the other side.
        for rows in [stacked(-dz, 0.0, f32::NAN), stacked(-dz, f32::NAN, 0.0)] {
            assert_eq!(first_cycle(&c, &rows).is_some(), alert, "dz {}", -dz);
        }
    }
    // Both unknown: twice the rate, about 300 + 333.33 * 112.5 = 37,800 ft.
    for (dz, alert) in [(37_700.0, true), (37_900.0, false)] {
        assert_eq!(
            first_cycle(&c, &stacked(dz, f32::NAN, f32::NAN)).is_some(),
            alert,
            "dz {dz}"
        );
    }
}

/// The separation at which `alert` turns from true (at `lo`) to false (at `hi`), to the
/// neighbouring single-precision numbers (a few thousandths of a foot here).
fn edge_of(alert: impl Fn(f32) -> bool, mut lo: f32, mut hi: f32) -> f64 {
    assert!(alert(lo) && !alert(hi));
    loop {
        let mid = lo + (hi - lo) / 2.0;
        // Down to the neighbouring single-precision numbers.
        if mid == lo || mid == hi {
            break;
        }
        if alert(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    f64::from(lo)
}

// REQ: OA-CA-064
#[test]
fn a_known_nonzero_rate_on_either_aircraft_shifts_the_edge_by_its_own_amount() {
    let c = production();
    let at = |rows: &dyn Fn(f32) -> [CaTrack; 2], lo: f32, hi: f32| {
        edge_of(|dz| first_cycle(&c, &rows(dz)).is_some(), lo, hi)
    };
    // The edge with the rate unknown on the second aircraft and level first: the base.
    let base = at(&|dz| stacked(dz, 0.0, f32::NAN), 18_000.0, 20_000.0);
    // A known rate of r ft/s on the other aircraft moves the edge by r times the end of the
    // horizontal loss (the base less the 300 ft limit over 166.67 ft/s).
    let end_s = (base - 300.0) / (DEFAULT_VRATE_BOUND_FPM / 60.0);
    assert!((100.0..130.0).contains(&end_s), "{end_s}");
    // The second aircraft climbs away at 6,000 ft/min (the unknown first one): 4,000 ft/min closing.
    let away = at(&|dz| stacked(dz, f32::NAN, 6_000.0), 6_000.0, 12_000.0);
    assert!(
        (away - (300.0 + 4_000.0 / 60.0 * end_s)).abs() < 0.05,
        "{away}"
    );
    // The first descends away at 6,000 ft/min (the unknown second one): the same edge.
    let away_i = at(&|dz| stacked(dz, -6_000.0, f32::NAN), 6_000.0, 12_000.0);
    assert!((away_i - away).abs() < 0.05, "{away_i}");
    // The second descends toward the first at 6,000 ft/min: 16,000 ft/min closing.
    let toward = at(&|dz| stacked(dz, f32::NAN, -6_000.0), 25_000.0, 35_000.0);
    assert!(
        (toward - (300.0 + 16_000.0 / 60.0 * end_s)).abs() < 0.05,
        "{toward}"
    );
    // A known rate of exactly the bound, the other unknown: it can double it.
    let doubled = at(&|dz| stacked(dz, f32::NAN, -10_000.0), 30_000.0, 45_000.0);
    assert!(
        (doubled - (300.0 + 20_000.0 / 60.0 * end_s)).abs() < 0.05,
        "{doubled}"
    );
}

// REQ: OA-CA-064
#[test]
fn a_track_bound_of_its_own_moves_the_edge_by_its_own_rate_and_zero_is_the_default() {
    let c = production();
    let edge = |bound_a: u16, bound_b: u16| {
        edge_of(
            |dz| {
                let mut rows = stacked(dz, f32::NAN, f32::NAN);
                rows[0].bound_fpm = bound_a;
                rows[1].bound_fpm = bound_b;
                first_cycle(&c, &rows).is_some()
            },
            15_000.0,
            80_000.0,
        )
    };
    let base = edge(0, 0);
    // Zero and the default itself are the same bound.
    assert!((edge(10_000, 10_000) - base).abs() < 0.05);
    assert!((edge(0, 10_000) - base).abs() < 0.05);
    // Both unknown and 10,000 ft/min each: 300 + 20,000 ft/min over the end of the horizontal
    // loss. One aircraft at 23,117: the sum of the two bounds.
    let end_s = (base - 300.0) / (2.0 * DEFAULT_VRATE_BOUND_FPM / 60.0);
    assert!((100.0..130.0).contains(&end_s), "{end_s}");
    let wide = edge(23_117, 0);
    assert!(
        (wide - (300.0 + (23_117.0 + 10_000.0) / 60.0 * end_s)).abs() < 0.1,
        "{wide}"
    );
    // The same from the other aircraft, and one unit of bound moves the edge by one unit's worth.
    assert!((edge(0, 23_117) - wide).abs() < 0.05);
    let one_more = edge(23_118, 0);
    assert!(((one_more - wide) - 1.0 / 60.0 * end_s).abs() < 0.01);
}

// REQ: OA-CA-064
#[test]
fn the_age_of_one_tenth_and_of_the_greatest_count_move_the_edge_by_their_own_distance() {
    let c = production();
    let edge_at = |age_a: u16, age_b: u16| {
        edge_of(
            |dz| first_cycle(&c, &aged_pair(dz, 0.0, f32::NAN, age_a, age_b)).is_some(),
            18_000.0,
            40_000.0,
        )
    };
    let base = edge_at(0, 0);
    let tenth = 10_000.0 / 60.0 / 10.0;
    // Each tenth of a second moves the edge by 16.67 ft, whichever count of the unknown aircraft.
    for age in [1u16, 2, 7, 300, 600] {
        let moved = edge_at(0, age) - base;
        assert!(
            (moved - f64::from(age) * tenth).abs() < 0.05,
            "age {age}: {moved}"
        );
    }
    // The age of the known-rate aircraft counts for nothing, the unknown one's counts whichever
    // aircraft it is.
    assert!((edge_at(600, 0) - base).abs() < 0.05);
    let first_unknown = edge_of(
        |dz| first_cycle(&c, &aged_pair(dz, f32::NAN, 0.0, 3, 600)).is_some(),
        18_000.0,
        40_000.0,
    );
    assert!(
        (first_unknown - base - 3.0 * tenth).abs() < 0.05,
        "{first_unknown}"
    );
    // The greatest count (6,553.5 s) leaves no vertical information: any separation alerts on
    // the horizontal loss, and so does the next one down.
    let alert =
        |dz: f32, age: u16| first_cycle(&c, &aged_pair(dz, 0.0, f32::NAN, 0, age)).is_some();
    for age in [u16::MAX, u16::MAX - 1] {
        assert!(alert(40_000.0, age));
        assert!(alert(-40_000.0, age));
    }
    // Age 0 is the bound alone.
    assert!(!alert(40_000.0, 0));
}

// REQ: OA-CA-064
#[test]
fn a_pair_level_with_zero_or_negative_zero_separation_is_alerted_alike() {
    let c = production();
    let a = first_cycle(&c, &stacked(0.0, 0.0, f32::NAN)).unwrap();
    let b = first_cycle(&c, &stacked(-0.0, 0.0, f32::NAN)).unwrap();
    assert_eq!(
        (a.ttl_first_s, a.min_v_miss_ft, a.v_eff_ft),
        (b.ttl_first_s, b.min_v_miss_ft, b.v_eff_ft)
    );
    let aged = first_cycle(&c, &aged_pair(0.0, 0.0, f32::NAN, 0, 5)).unwrap();
    let aged_neg = first_cycle(&c, &aged_pair(-0.0, 0.0, f32::NAN, 0, 5)).unwrap();
    assert_eq!(
        (aged.ttl_first_s, aged.min_v_miss_ft),
        (aged_neg.ttl_first_s, aged_neg.min_v_miss_ft)
    );
}

/// Reference for the unknown-rate prediction that shares nothing with the solver: the earliest
/// second, to a hundredth, at which a pair that flies straight from separation `dz0` ft at the
/// relative rate `rate_fps` ft/s is inside the 300 ft limit while the head-on pair of `stacked` is
/// inside 5,000 m (the pair passes at 100 s, and is inside from `enters_s` to 200 s less that),
/// `None` when it never is.
fn earliest_loss(dz0: f64, rate_fps: f64, enters_s: f64) -> Option<f64> {
    let mut t = 0.0_f64;
    while t <= 120.0 {
        let horizontal = (t - 100.0).abs() < 100.0 - enters_s;
        let vertical = (dz0 + rate_fps * t).abs() < 300.0;
        if horizontal && vertical {
            return Some(t);
        }
        t += 0.01;
    }
    None
}

// REQ: OA-CA-064
#[test]
fn every_sampled_rate_and_separation_that_conflicts_is_alerted_no_later_than_the_sample() {
    let c = production();
    let bound = DEFAULT_VRATE_BOUND_FPM;
    let nan = f32::NAN;
    // The chart's own time to the horizontal loss, from a pair that is level and stays level.
    let enters = f64::from(
        first_cycle(&c, &stacked(0.0, 0.0, 0.0))
            .unwrap()
            .ttl_first_s,
    );
    assert!((87.0..88.0).contains(&enters), "{enters}");
    // (rate_a, rate_b) of the pair: unknown on either or both, and a known rate on the other.
    let rate_sets: [(f32, f32); 6] = [
        (nan, nan),
        (nan, 0.0),
        (0.0, nan),
        (nan, 3_000.0),
        (-2_000.0, nan),
        (nan, -10_000.0),
    ];
    let separations = [
        0.0f32, 300.0, -5_000.0, 7_500.0, 14_000.0, 18_700.0, -19_100.0, 40_000.0,
    ];
    let ages: [(u16, u16); 4] = [(0, 0), (1, 1), (60, 300), (600, 0)];
    let mut conflicts = 0;
    for &(ra, rb) in &rate_sets {
        for &dz in &separations {
            for &(age_a, age_b) in &ages {
                let rows = aged_pair(dz, ra, rb, age_a, age_b);
                let alert = first_cycle(&c, &rows);
                // Rates (ft/s) and moves (ft) each unknown aircraft may have, sampled across the
                // whole range, edges included.
                let rate_samples = |known: f32, unknown: bool| -> Vec<f64> {
                    if unknown {
                        (-4..=4)
                            .map(|k| f64::from(k) / 4.0 * bound / 60.0)
                            .collect()
                    } else {
                        vec![f64::from(known) / 60.0]
                    }
                };
                let move_samples = |unknown: bool, age: u16| -> Vec<f64> {
                    let m = if unknown {
                        bound / 60.0 * f64::from(age) / 10.0
                    } else {
                        0.0
                    };
                    (-2..=2).map(|k| f64::from(k) / 2.0 * m).collect()
                };
                let (ua, ub) = (ra.is_nan(), rb.is_nan());
                let mut earliest: Option<f64> = None;
                for r_a in rate_samples(ra, ua) {
                    for r_b in rate_samples(rb, ub) {
                        for d_a in move_samples(ua, age_a) {
                            for d_b in move_samples(ub, age_b) {
                                let sep = f64::from(dz) + d_b - d_a;
                                if let Some(t) = earliest_loss(sep, r_b - r_a, enters) {
                                    earliest = Some(earliest.map_or(t, |e: f64| e.min(t)));
                                }
                            }
                        }
                    }
                }
                if let Some(t) = earliest {
                    conflicts += 1;
                    let a = alert.unwrap_or_else(|| {
                        panic!("no alert: rates {ra} {rb}, dz {dz}, ages {age_a} {age_b}, sample at {t}")
                    });
                    assert!(
                        f64::from(a.ttl_first_s) <= t + 0.05,
                        "late: rates {ra} {rb}, dz {dz}, ages {age_a} {age_b}: ttl {} sample {t}",
                        a.ttl_first_s
                    );
                }
            }
        }
    }
    // The sweep reaches conflicts in both directions of every kind, so the loop above is not
    // vacuous.
    assert!(conflicts > 80, "{conflicts}");
}

// REQ: OA-CA-064
#[test]
fn the_bounded_functions_give_finite_ordered_results_for_extreme_inputs() {
    let extremes = [
        0.0,
        -0.0,
        1.0e-300,
        1.0,
        300.0,
        1.0e6,
        MAX_ABS_ALT_FT,
        1.0e12,
    ];
    for &dz in &extremes {
        for &moved in &extremes {
            for &sign in &[1.0, -1.0] {
                let Some(s) = aged_vertical_span(sign * dz, -166.7, 166.7, moved, 300.0, 120.0)
                else {
                    continue;
                };
                assert!(s.lo.is_finite() && s.hi.is_finite());
                assert!(
                    0.0 <= s.lo && s.lo <= s.hi && s.hi <= 120.0,
                    "{dz} {moved} {s:?}"
                );
                let hs = Span {
                    lo: 0.0,
                    hi: 120.0,
                    now: true,
                };
                if let Some(p) =
                    predict_bounded(&hs, 5.0, (sign * dz, (-166.7, 166.7), moved), 300.0, 120.0)
                {
                    assert!(p.v_miss_ft.is_finite() && p.v_miss_ft >= 0.0);
                    assert!(p.ttl_s.is_finite() && 0.0 <= p.ttl_s && p.ttl_s <= 120.0);
                }
            }
        }
    }
}

// REQ: OA-CA-065
#[test]
fn the_range_of_an_unknown_rate_is_the_reported_rate_plus_or_minus_its_margin() {
    let q4 = |fpm: f64| (fpm / 4.0) as i16;
    let range = |own: u16, q: i16| unknown_rate_range(10_000.0, own, q, NO_TRACKER);
    // Nothing reported: the default bound either way.
    assert_eq!(range(0, NO_REPORT_RATE), (-10_000.0, 10_000.0));
    // A reported level rate: the floor of 1,000 either way.
    assert_eq!(range(0, 0), (-1_000.0, 1_000.0));
    // Below 4,000 ft/min the floor is the margin, at 4,000 the two terms are equal, above it a
    // quarter of the rate is. The sign of the rate moves the whole interval with it, and the
    // interval always holds zero: an aircraft may level off.
    assert_eq!(range(0, q4(3_996.0)), (0.0, 4_996.0));
    assert_eq!(range(0, q4(4_000.0)), (0.0, 5_000.0));
    assert_eq!(range(0, q4(4_004.0)), (0.0, 5_005.0));
    assert_eq!(range(0, q4(-3_996.0)), (-4_996.0, 0.0));
    assert_eq!(range(0, q4(-4_000.0)), (-5_000.0, 0.0));
    assert_eq!(range(0, q4(-4_004.0)), (-5_005.0, 0.0));
    assert_eq!(range(0, q4(8_000.0)), (0.0, 10_000.0));
    assert_eq!(range(0, q4(-8_000.0)), (-10_000.0, 0.0));
    assert_eq!(range(0, q4(-40.0)), (-1_040.0, 960.0));
    // The one step either side of no rate is not the step of no report.
    assert_eq!(range(0, 1), (-996.0, 1_004.0));
    assert_eq!(range(0, -1), (-1_004.0, 996.0));
    // The bound the shell raised for a fast aircraft is kept, whatever else the track holds.
    assert_eq!(range(23_117, NO_REPORT_RATE), (-23_117.0, 23_117.0));
    assert_eq!(range(1, NO_REPORT_RATE), (-1.0, 1.0));
    // With a reported rate the number is the growth of the margin for the age of the report, added
    // to the margin, one foot a minute at a time, and the interval still holds zero.
    assert_eq!(range(1, q4(-4_000.0)), (-5_001.0, 0.0));
    assert_eq!(range(1, q4(4_000.0)), (0.0, 5_001.0));
    assert_eq!(range(500, 0), (-1_500.0, 1_500.0));
    assert_eq!(range(2_000, q4(-4_000.0)), (-7_000.0, 0.0));
    assert_eq!(range(2_000, q4(4_000.0)), (0.0, 7_000.0));
    assert_eq!(range(2_000, q4(-8_000.0)), (-12_000.0, 0.0));
    assert_eq!(range(65_535, 0), (-66_535.0, 66_535.0));
    // The default is the configuration's.
    assert_eq!(
        unknown_rate_range(4_321.0, 0, NO_REPORT_RATE, NO_TRACKER),
        (-4_321.0, 4_321.0)
    );
    assert_eq!(NO_REPORT_RATE, i16::MIN);
    assert_eq!(RATE_INTERVAL_FLOOR_FPM, 1_000.0);
    assert_eq!(RATE_INTERVAL_FRACTION, 0.25);
    assert_eq!(REPORT_RATE_STEP_FPM, 4.0);
}

// REQ: OA-CA-065
#[test]
fn the_range_form_of_the_bound_is_the_bound_for_ranges_either_way_and_ages_the_larger_end() {
    for bound in [
        (2_000.0, 8_000.0),
        (10_000.0, 10_000.0),
        (23_117.0, 6_000.0),
    ] {
        for rate in [
            (f32::NAN, f32::NAN),
            (600.0, f32::NAN),
            (f32::NAN, -90.0),
            (1.0, 2.0),
        ] {
            let a = rate_bound((100.0, 6_000.0), rate, (123, 456), bound);
            let b = rate_range_bound(
                (100.0, 6_000.0),
                rate,
                (123, 456),
                ((-bound.0, bound.0), (-bound.1, bound.1)),
                (0.0, 0.0),
            );
            assert_eq!(a, b);
        }
    }
    // An asymmetric range: the relative rate is the difference of the ends, and the altitude may
    // have moved the larger end of each range over the age of its aircraft (5 s and 10 s).
    let r = |ranges| {
        rate_range_bound(
            (1000.0, 5000.0),
            (f32::NAN, f32::NAN),
            (50, 100),
            ranges,
            (0.0, 0.0),
        )
        .unwrap()
    };
    let (dz, (lo, hi), moved) = r(((3_000.0, 5_000.0), (-9_000.0, -3_000.0)));
    assert_eq!(dz, 4_000.0);
    assert!((lo - (-9_000.0 - 5_000.0) / 60.0).abs() < 1e-12);
    assert!((hi - (-3_000.0 - 3_000.0) / 60.0).abs() < 1e-12);
    assert!((moved - (5_000.0 / 60.0 * 5.0 + 9_000.0 / 60.0 * 10.0)).abs() < 1e-9);
    // The larger end whichever side it is on.
    let (_, _, moved) = r(((-5_000.0, -3_000.0), (3_000.0, 9_000.0)));
    assert!((moved - (5_000.0 / 60.0 * 5.0 + 9_000.0 / 60.0 * 10.0)).abs() < 1e-9);
    // A known rate takes no range and no age.
    let (_, (lo, hi), moved) = rate_range_bound(
        (1000.0, 5000.0),
        (600.0, f32::NAN),
        (900, 50),
        ((99_999.0, 99_999.0), (-1_000.0, 3_000.0)),
        (0.0, 0.0),
    )
    .unwrap();
    assert!((lo - (-1_000.0 - 600.0) / 60.0).abs() < 1e-12);
    assert!((hi - (3_000.0 - 600.0) / 60.0).abs() < 1e-12);
    assert!((moved - 3_000.0 / 60.0 * 5.0).abs() < 1e-9);
    // A known rate drifts: its altitude may have moved the drift times its age (OA-CA-065, step 4),
    // 600 ft/min over 9 s is 90 ft, and a pair of known rates is then bounded.
    let (_, (lo, hi), moved) = rate_range_bound(
        (1000.0, 5000.0),
        (600.0, -300.0),
        (90, 0),
        ((-1.0, 1.0), (-1.0, 1.0)),
        (600.0, 700.0),
    )
    .unwrap();
    assert!((lo - (-300.0 - 600.0) / 60.0).abs() < 1e-12 && lo == hi);
    assert!((moved - 600.0 / 60.0 * 9.0).abs() < 1e-9);
    // Known rates and unknown altitudes are not bounded.
    assert_eq!(
        rate_range_bound(
            (1.0, 2.0),
            (0.0, 0.0),
            (0, 0),
            ((-1.0, 1.0), (-1.0, 1.0)),
            (0.0, 0.0)
        ),
        None
    );
    assert_eq!(
        rate_range_bound(
            (f32::NAN, 2.0),
            (f32::NAN, 0.0),
            (0, 0),
            ((-1.0, 1.0), (-1.0, 1.0)),
            (0.0, 0.0)
        ),
        None
    );
}

// REQ: OA-CA-065
#[test]
fn the_vertical_span_of_a_range_of_rates_is_loss_exactly_when_a_rate_and_a_time_lose() {
    // The reference does not use the solver: a rate in `[lo, hi]` ft/s over a time in `[0, T]` moves
    // the separation by anything in `[min(0, lo T), max(0, hi T)]` (the product of a rate and a
    // time is largest at the ends of both), so some pair of them is inside the limit `v`
    // exactly when `dz + that` meets `(-v, v)`.
    let (v, t) = (300.0, 120.0);
    let mut cases = 0;
    for dz in [
        -20_000.0, -9_000.0, -5_000.0, -1_500.0, -301.0, -299.0, 0.0, 299.0, 301.0, 1_500.0,
        5_000.0, 9_000.0, 20_000.0,
    ] {
        for q in [
            i16::MIN,
            0,
            1,
            -1,
            250,
            -250,
            1_000,
            -1_000,
            1_001,
            -1_001,
            2_000,
            -2_000,
        ] {
            for ends in [(0.0, 0.0), (-5.0, 5.0), (-80.0, 20.0), (-20.0, 80.0)] {
                let (lo, hi) = if q == i16::MIN {
                    ends
                } else {
                    let (a, b) = unknown_rate_range(10_000.0, 0, q, NO_TRACKER);
                    (a / 60.0, b / 60.0)
                };
                let lo_move = if lo * t < 0.0 { lo * t } else { 0.0 };
                let hi_move = if hi * t > 0.0 { hi * t } else { 0.0 };
                let want = dz + lo_move < v && dz + hi_move > -v;
                let got = bounded_vertical_span(dz, lo, hi, v, t).is_some();
                assert_eq!(got, want, "dz {dz} q {q} ends {ends:?} range {lo} {hi}");
                // The age of the altitude widens the separation either way and never narrows it.
                let aged = aged_vertical_span(dz, lo, hi, 50.0, v, t).is_some();
                let want_aged = dz - 50.0 + lo_move < v && dz + 50.0 + hi_move > -v;
                assert_eq!(aged, want_aged, "aged dz {dz} q {q} ends {ends:?}");
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 13 * 12 * 4);
}

// REQ: OA-CA-065
#[test]
fn a_reported_rate_moves_the_edge_to_its_own_interval_through_the_cycle() {
    let c = production();
    // The top of the separations that alert, from the pair above and the range of the one below
    // that closes `closing` ft/min at most: the search runs from 90 % of a rough value of it, which
    // is above the bottom of them (the pair passes each other before the horizontal loss when
    // the range closes too fast for a small separation), to 130 %.
    let edge = |q: i16, rough: f32| {
        edge_of(
            |dz| {
                let mut rows = stacked(dz, 0.0, f32::NAN);
                rows[1].report_rate_q4 = q;
                first_cycle(&c, &rows).is_some()
            },
            rough * 0.9,
            rough * 1.3,
        )
    };
    // The default: the unknown aircraft may close 10,000 ft/min.
    let base = edge(NO_REPORT_RATE, 19_000.0);
    let end_s = (base - 300.0) / (10_000.0 / 60.0);
    assert!((100.0..130.0).contains(&end_s), "{end_s}");
    // The aircraft above, descending at r: the worst closing is the low end of its range, in
    // ft/min: r = 0 closes 1,000, r = -4,000 closes 5,000 (both terms of the margin meet),
    // r = -4,004 closes 5,005, r = -8,000 closes 10,000, r = -2,000 closes 3,000.
    for (q, closing) in [
        (0, 1_000.0),
        (-500, 3_000.0),
        (-1_000, 5_000.0),
        (-1_001, 5_005.0),
        (-2_000, 10_000.0),
        (-1, 1_004.0),
        (1, 996.0),
    ] {
        let want = 300.0 + closing / 60.0 * end_s;
        let got = edge(q, want as f32);
        assert!((got - want).abs() < 0.1, "q {q}: {got} against {want}");
    }
    // Climbing away at 4,000 ft/min the range is 0 to 5,000 away: no separation closes.
    let mut away = stacked(9_000.0, 0.0, f32::NAN);
    away[1].report_rate_q4 = 1_000;
    assert!(first_cycle(&c, &away).is_none());
    // The sign matters: the same rate toward the other aircraft is the other edge.
    let mut toward = stacked(9_000.0, 0.0, f32::NAN);
    toward[1].report_rate_q4 = -1_000;
    assert!(first_cycle(&c, &toward).is_some());
    // The aircraft below climbing toward the one above is the mirror image.
    let mut mirror = stacked(-9_000.0, 0.0, f32::NAN);
    mirror[1].report_rate_q4 = 1_000;
    assert!(first_cycle(&c, &mirror).is_some());
    mirror[1].report_rate_q4 = -1_000;
    assert!(first_cycle(&c, &mirror).is_none());
    // A known rate on the track makes the reported one count for nothing.
    let mut known = stacked(8_000.0, 0.0, 0.0);
    known[1].report_rate_q4 = -2_000;
    assert!(first_cycle(&c, &known).is_none());
    // The first aircraft's own report is read as its own.
    let mut first = stacked(9_000.0, f32::NAN, 0.0);
    first[0].report_rate_q4 = 1_000;
    assert!(first_cycle(&c, &first).is_some());
    first[0].report_rate_q4 = -1_000;
    assert!(first_cycle(&c, &first).is_none());
}

// REQ: OA-CA-065
#[test]
fn the_age_of_the_altitude_still_widens_a_reported_rate_interval_by_its_larger_end() {
    let c = production();
    let edge = |q: i16, age: u16, rough: f32| {
        edge_of(
            |dz| {
                let mut rows = aged_pair(dz, 0.0, f32::NAN, 0, age);
                rows[1].report_rate_q4 = q;
                first_cycle(&c, &rows).is_some()
            },
            rough * 0.9,
            rough * 1.5,
        )
    };
    for (q, larger) in [(0, 1_000.0), (-1_000, 5_000.0), (-2_000, 10_000.0)] {
        let rough = (300.0 + larger / 60.0 * 112.0) as f32;
        let base = edge(q, 0, rough);
        for age in [1u16, 50, 300] {
            let moved = edge(q, age, rough) - base;
            let want = larger / 60.0 * f64::from(age) / 10.0;
            assert!(
                (moved - want).abs() < 0.1,
                "q {q} age {age}: {moved} {want}"
            );
        }
    }
}

// REQ: OA-CA-064
// REQ: OA-CA-065
#[test]
fn the_altitude_of_a_known_rate_ages_by_the_drift_of_the_track_and_the_alert_is_not_rate_unknown() {
    let c = production();
    // Two level tracks, 600 ft/min of drift each, reports 10 s old: each altitude may have moved
    // 600 / 60 * 10 = 100 ft, so the pair may be 200 ft nearer than its separation. The limit is
    // 300 ft: 490 ft apart may be 290, 510 ft apart no nearer than 310.
    let rows = |dz: f32, drift: u16, age: u16| {
        let mut p = stacked(dz, 0.0, 0.0);
        for t in &mut p {
            t.bound_fpm = drift;
            t.alt_age_ds = age;
        }
        p
    };
    let alert = |dz, drift, age| first_cycle(&c, &rows(dz, drift, age));
    let a = alert(490.0, 600, 100).expect("the aged pair alerts");
    assert_eq!(a.flags & AF_RATE_UNKNOWN, 0, "its rates are known");
    assert!(alert(510.0, 600, 100).is_none());
    // Each factor: no age, no drift, or one more tenth of a second of age than the edge.
    assert!(alert(490.0, 600, 0).is_none());
    assert!(alert(490.0, 0, 100).is_none());
    assert!(alert(490.0, 600, 99).is_none() == (490.0 - 2.0 * 600.0 / 60.0 * 9.9 >= 300.0));
    // One aged track moves half as much: 100 ft, so 390 ft apart alerts and 410 does not.
    let one = |dz: f32| {
        let mut p = rows(dz, 600, 100);
        p[1].bound_fpm = 0;
        first_cycle(&c, &p)
    };
    assert!(one(390.0).is_some());
    assert!(one(410.0).is_none());
}

// REQ: OA-CA-064
#[test]
fn a_pair_with_one_unknown_rate_is_counted_even_when_no_rate_can_bring_it_inside_the_limit() {
    // The pair is far apart vertically (40,000 ft), so no rate within the bound can bring it
    // inside the limit while it is inside the horizontal one, and no alert opens; the pair is
    // still counted as of unknown rate, whichever aircraft is the unknown one, and a pair of two
    // known rates (one with an aged altitude) is not.
    for rows in [
        stacked(40_000.0, 0.0, f32::NAN),
        stacked(40_000.0, f32::NAN, 0.0),
    ] {
        let mut r = rig_with(&production());
        let out = step(&mut r, 0, &rows);
        assert_eq!(out.stats.rate_unknown_pairs, 1);
        assert_eq!(ca_open_len(&r.st), 0);
    }
    let mut known = stacked(40_000.0, 0.0, 0.0);
    known[0].bound_fpm = 600;
    known[0].alt_age_ds = 100;
    let mut r = rig_with(&production());
    let out = step(&mut r, 0, &known);
    assert_eq!(out.stats.rate_unknown_pairs, 0);
    assert_eq!(ca_open_len(&r.st), 0);
}

// A pair of two aircraft the shell names untracked is counted in conflict and raises no alert; one
// named alone, two others, and a pair never named alert as they did (OA-CA-078).
// REQ: OA-CA-078
#[test]
fn a_pair_of_two_untracked_aircraft_is_in_conflict_and_raises_no_alert() {
    let pair = still(1, 0.0, 0.0, 500.0);
    let cycle = |untracked: &[u32]| {
        let mut r = rig();
        assert_eq!(ca_set_untracked(&mut r.st, untracked), 0);
        let out = step(&mut r, 0, &pair);
        (out.stats, ca_open_len(&r.st), r.alerts.items.len())
    };
    // Not named: an alert, as before the list existed.
    let (stats, open, _) = cycle(&[]);
    assert_eq!(
        (stats.in_conflict, stats.untracked_pairs, stats.opened),
        (1, 0, 1)
    );
    assert_eq!(open, 1);
    // Both named, in either order: in conflict, counted, nothing opened.
    for named in [[1, 2], [2, 1]] {
        let (stats, open, logged) = cycle(&named);
        assert_eq!(
            (
                stats.in_conflict,
                stats.untracked_pairs,
                stats.opened,
                stats.suppressed
            ),
            (1, 1, 0, 0),
            "{named:?}"
        );
        assert_eq!((open, logged), (0, 0));
        assert_eq!(stats.evaluated, 1);
    }
    // Either one alone, or two others: the pair alerts.
    for named in [&[1][..], &[2], &[3, 4], &[1, 3], &[2, 3], &[3]] {
        let (stats, open, _) = cycle(named);
        assert_eq!(
            (stats.untracked_pairs, stats.opened, open),
            (0, 1, 1),
            "{named:?}"
        );
    }
    // A pair named but not in conflict (100 km apart) is not counted.
    let mut r = rig();
    ca_set_untracked(&mut r.st, &[1, 2]);
    let out = step(&mut r, 0, &still(1, 0.0, 0.0, 100_000.0));
    assert_eq!((out.stats.in_conflict, out.stats.untracked_pairs), (0, 0));
    // Three named aircraft in a row of pairs: each pair of two named is counted once.
    let mut r = rig();
    ca_set_untracked(&mut r.st, &[1, 2, 3]);
    let rows = [
        trk(1, 0.0, 0.0, 0.0, 0.0, 10_000.0),
        trk(2, 500.0, 0.0, 0.0, 0.0, 10_000.0),
        trk(3, 1_000.0, 0.0, 0.0, 0.0, 10_000.0),
    ];
    let out = step(&mut r, 0, &rows);
    assert_eq!((out.stats.in_conflict, out.stats.untracked_pairs), (3, 3));
    assert_eq!(ca_open_len(&r.st), 0);
    // The count is in the run's totals.
    assert_eq!(ca_totals(&r.st).untracked_pairs, 3);
}

// The list is for the next cycle alone, a refused cycle included, and an alert open from before is
// neither extended nor kept past what any alert whose pair left conflict is (OA-CA-078).
// REQ: OA-CA-078
#[test]
fn the_list_of_untracked_aircraft_serves_one_cycle_and_does_not_extend_an_alert_already_open() {
    let pair = still(1, 0.0, 0.0, 500.0);
    // One cycle: named at 0, not named at 1: the pair alerts at 1.
    let mut r = rig();
    ca_set_untracked(&mut r.st, &[1, 2]);
    assert_eq!(step(&mut r, 0, &pair).stats.untracked_pairs, 1);
    let out = step(&mut r, 1, &pair);
    assert_eq!(
        (
            out.stats.untracked_pairs,
            out.stats.opened,
            ca_open_len(&r.st)
        ),
        (0, 1, 1)
    );
    // A cycle refused for its time (not after the last) takes the list with it.
    let mut r = rig();
    step(&mut r, 5, &pair);
    ca_set_untracked(&mut r.st, &[1, 2]);
    let refused = step(&mut r, 5, &pair);
    assert_eq!(refused.stats.out_of_order, 1);
    let next = step(&mut r, 6, &pair);
    assert_eq!((next.stats.untracked_pairs, ca_open_len(&r.st)), (0, 1));
    // An alert open at 0 and 1 is not extended at 2 and 3 where the pair is named, and closes as
    // one whose pair left conflict does (the 5 s hysteresis of the test configuration after its
    // last cycle in conflict, here 1).
    let mut r = rig();
    step(&mut r, 0, &pair);
    step(&mut r, 1, &pair);
    assert_eq!(ca_open(&r.st)[0].ticks_conflict, 2);
    for t in 2..=6 {
        ca_set_untracked(&mut r.st, &[1, 2]);
        let out = step(&mut r, t, &pair);
        assert_eq!((out.stats.untracked_pairs, out.stats.opened), (1, 0), "{t}");
        assert_eq!(
            ca_open(&r.st).first().map(|a| a.ticks_conflict),
            (t < 6).then_some(2),
            "{t}"
        );
    }
    assert_eq!((ca_open_len(&r.st), r.alerts.items.len()), (0, 1));
    assert_eq!(r.alerts.items[0].end_ns, S);
    // The pair is named, then not: a new alert, since the old one has closed.
    let out = step(&mut r, 7, &pair);
    assert_eq!((out.stats.opened, ca_open_len(&r.st)), (1, 1));
}

// Addresses given one at a time fill the reserved table as the slice does, and never grow it
// (OA-CA-078).
// REQ: OA-CA-078
#[test]
fn addresses_given_one_at_a_time_fill_the_reserved_table_and_never_grow_it() {
    let mut c = cfg();
    c.max_tracks = 3;
    let mut r = rig_with(&c);
    let reserved = ca_buffers(&r.st).untracked.capacity();
    ca_untracked_begin(&mut r.st);
    assert!([9, 3, 7]
        .into_iter()
        .all(|a| ca_untracked_push(&mut r.st, a)));
    ca_untracked_end(&mut r.st);
    assert_eq!(ca_buffers(&r.st).untracked, &vec![3, 7, 9]);
    // Beginning again empties it; what does not fit is refused, and a repeat is dropped at the end.
    ca_untracked_begin(&mut r.st);
    let named: Vec<bool> = (1..=5).map(|a| ca_untracked_push(&mut r.st, a)).collect();
    assert_eq!(named, [true, true, true, false, false]);
    ca_untracked_end(&mut r.st);
    assert_eq!(ca_buffers(&r.st).untracked, &vec![1, 2, 3]);
    ca_untracked_begin(&mut r.st);
    ca_untracked_end(&mut r.st);
    assert!(ca_buffers(&r.st).untracked.is_empty());
    assert_eq!(ca_buffers(&r.st).untracked.capacity(), reserved);
}

// The list is kept sorted and without repeats, and what does not fit is left out and keeps
// alerting (OA-CA-078).
// REQ: OA-CA-078
#[test]
fn the_list_is_sorted_and_what_does_not_fit_is_left_out_to_keep_alerting() {
    let mut r = rig();
    assert_eq!(ca_set_untracked(&mut r.st, &[9, 3, 3, 7, 1, 9]), 0);
    assert_eq!(ca_buffers(&r.st).untracked, &vec![1, 3, 7, 9]);
    // A second list replaces the first.
    assert_eq!(ca_set_untracked(&mut r.st, &[4]), 0);
    assert_eq!(ca_buffers(&r.st).untracked, &vec![4]);
    assert_eq!(ca_set_untracked(&mut r.st, &[]), 0);
    assert!(ca_buffers(&r.st).untracked.is_empty());
    // A table for two tracks names the first two and reports one left out; the pair of the one
    // left out and a named one alerts.
    let mut c = cfg();
    c.max_tracks = 2;
    let mut r = rig_with(&c);
    assert_eq!(ca_set_untracked(&mut r.st, &[1, 2, 3]), 1);
    assert_eq!(ca_buffers(&r.st).untracked, &vec![1, 2]);
    let out = step(&mut r, 0, &still(1, 0.0, 0.0, 500.0));
    assert_eq!((out.stats.untracked_pairs, out.stats.opened), (1, 0));
    let mut r = rig_with(&c);
    assert_eq!(ca_set_untracked(&mut r.st, &[1, 3, 2]), 1);
    let out = step(&mut r, 0, &still(2, 0.0, 0.0, 500.0));
    assert_eq!((out.stats.untracked_pairs, out.stats.opened), (0, 1));
    // The checkpoint of the state holds the list's place.
    let copy = ca_checkpoint(&r.st).unwrap();
    assert_eq!(
        ca_buffers(&copy).untracked.capacity(),
        ca_buffers(&r.st).untracked.capacity()
    );
}

// A grade never changes the moment an alert fires: the alert opens at the grade of the loss its own
// first cycle found (the first and the soonest time are one), the same pair on the next cycle has
// the grade it fired at, and only a cycle that finds the loss sooner past a limit raises it.
// REQ: OA-CA-074
#[test]
fn an_alert_fires_at_the_grade_of_its_first_cycle_and_keeps_it_on_the_next() {
    use oa_ca::grade::{grade_at, Grade};
    // (half the gap in metres, grade). Closing at 400 m/s to a 5 km limit: 45 s, 87.5 s and 22.5 s.
    for (half_m, want) in [
        (11_500.0, Grade::Caution),
        (20_000.0, Grade::Advisory),
        (7_000.0, Grade::Warning),
    ] {
        let mut r = rig();
        let rows = |t: f64| {
            [
                trk(1, -half_m + 200.0 * t, 0.0, 200.0, 0.0, 10_000.0),
                trk(2, half_m - 200.0 * t, 0.0, -200.0, 0.0, 10_000.0),
            ]
        };
        step(&mut r, 0, &rows(0.0));
        let fired = ca_open(&r.st)[0];
        assert_eq!(
            fired.ttl_first_s, fired.ttl_peak_s,
            "the alert fires on one finding"
        );
        assert_eq!(grade_at(&fired), want, "{half_m}");
        // One cycle later the loss is 1 s nearer; the grade is the one it fired at.
        step(&mut r, 1, &rows(1.0));
        let next = ca_open(&r.st)[0];
        assert_eq!(next.start_ns, fired.start_ns);
        assert_eq!(grade_at(&next), want, "{half_m} on the next cycle");
    }
}

/// The unknown aircraft of a pair given a range of `half_fpm` either side of `rate_fpm` round the
/// tracker's rate, in the steps of the field (OA-CA-087).
fn with_tracker_range(
    mut rows: [CaTrack; 2],
    at: usize,
    rate_fpm: f64,
    half_fpm: f64,
) -> [CaTrack; 2] {
    rows[at].tracker_rate_q4 = (rate_fpm / TRACKER_RANGE_STEP_FPM) as i16;
    rows[at].tracker_half_q4 = (half_fpm / TRACKER_RANGE_STEP_FPM) as u16;
    rows
}

// REQ: OA-CA-087
#[test]
fn a_range_round_the_trackers_rate_clears_a_level_pair_2000_ft_apart_which_the_flat_bound_alerts() {
    // The pair is level, its horizontal loss from 87.5 s to 112.5 s, the limit 300 ft. With the
    // unknown rate held to the flat 8,000 ft/min it is alerted 2,000 ft apart, as it was. With a
    // range of 800 ft/min (13.33 ft/s) round the tracker's level rate the vertical loss is reached
    // by 112.5 s only from 300 + 112.5 * 13.33 = 1,800 ft or less: 2,000 ft is cleared.
    for at in [0usize, 1] {
        let mut rows = stacked(2_000.0, 0.0, 0.0);
        rows[at].vrate_fpm = f32::NAN;
        assert_eq!(alerts_for(&rows).0, 1, "flat bound, unknown aircraft {at}");
        let ranged = with_tracker_range(rows, at, 0.0, 800.0);
        assert_eq!(alerts_for(&ranged).0, 0, "range, 2,000 ft, aircraft {at}");
        // Inside the 1,800 ft the range still alerts, flagged as of unknown rate.
        let mut near = stacked(1_700.0, 0.0, 0.0);
        near[at].vrate_fpm = f32::NAN;
        let (open, r) = alerts_for(&with_tracker_range(near, at, 0.0, 800.0));
        assert_eq!(open, 1, "range, 1,700 ft, aircraft {at}");
        assert_eq!(ca_open(&r.st)[0].flags & AF_RATE_UNKNOWN, AF_RATE_UNKNOWN);
    }
}

// REQ: OA-CA-087
#[test]
fn a_truth_rate_at_the_edge_of_the_range_still_alerts_and_one_past_it_does_not() {
    // The unknown aircraft is above the other and may descend 800 ft/min toward it; its twin with
    // that rate known is the truth at the edge of the range. The twin, and the pair with the
    // range, alert at 1,750 ft (inside the 1,800 ft of the range) and neither does at 1,850 ft.
    for (dz, alert) in [(1_750.0, true), (1_850.0, false)] {
        let twin = stacked(dz, 0.0, -800.0);
        assert_eq!(alerts_for(&twin).0 == 1, alert, "twin, {dz} ft");
        let mut rows = stacked(dz, 0.0, 0.0);
        rows[1].vrate_fpm = f32::NAN;
        let ranged = with_tracker_range(rows, 1, 0.0, 800.0);
        assert_eq!(alerts_for(&ranged).0 == 1, alert, "range, {dz} ft");
    }
    // A range centred off zero holds the zero too: the aircraft may have levelled off, or may be
    // going the other way at the same speed, so the range is [-0, 1,400] and a descent of 1,300
    // ft/min is inside it.
    let mut rows = stacked(2_300.0, 0.0, 0.0);
    rows[1].vrate_fpm = f32::NAN;
    // Climbing at 600 +- 800: [-200, 1,400] holds the level case and 1,300 down is outside it, so
    // 2,300 ft apart (reached by 1,400 ft/min in 112.5 s only up to 2,175 ft) is cleared.
    let ranged = with_tracker_range(rows, 1, 600.0, 800.0);
    assert_eq!(alerts_for(&ranged).0, 0);
}

// REQ: OA-CA-087
#[test]
fn the_range_round_the_trackers_rate_holds_zero_and_stands_only_for_the_flat_range_when_narrower() {
    let r = |centre: f64, half: f64| {
        (
            (centre / TRACKER_RANGE_STEP_FPM) as i16,
            (half / TRACKER_RANGE_STEP_FPM) as u16,
        )
    };
    let flat = |report: i16, tracker: (i16, u16)| unknown_rate_range(8_000.0, 0, report, tracker);
    // None given: the flat bound. One given: it, widened to hold zero either way.
    assert_eq!(flat(NO_REPORT_RATE, NO_TRACKER), (-8_000.0, 8_000.0));
    assert_eq!(flat(NO_REPORT_RATE, r(0.0, 800.0)), (-800.0, 800.0));
    assert_eq!(flat(NO_REPORT_RATE, r(2_000.0, 800.0)), (0.0, 2_800.0));
    assert_eq!(flat(NO_REPORT_RATE, r(-2_000.0, 800.0)), (-2_800.0, 0.0));
    // A range wider than the flat bound is not used.
    assert_eq!(flat(NO_REPORT_RATE, r(0.0, 9_000.0)), (-8_000.0, 8_000.0));
    // With a report the report's range stands, whatever the tracker's: the report's is 1,000 either
    // side of 0 (the floor), and neither a narrower nor a wider tracker range changes it.
    assert_eq!(flat(0, r(0.0, 800.0)), (-1_000.0, 1_000.0));
    assert_eq!(flat(0, r(0.0, 1_200.0)), (-1_000.0, 1_000.0));
    // A report of -3,000 ft/min, 5 s old: 1,000 either side and 386 ft/min for each second of its
    // age, 1,930, so [-5,930, 0] once held to zero. A tracker range of 200 +- 2,880 is
    // [-2,680, 3,080], narrower, and would exclude [-5,930, -2,680] of what the aircraft reported;
    // the report's range stands.
    assert_eq!(
        unknown_rate_range(8_000.0, 1_930, -750, r(200.0, 2_880.0)),
        (-5_930.0, 0.0),
        "the report's range stands against an offset tracker range"
    );
    // A bound the shell raised for the track stands too: a range inside it does not replace it.
    assert_eq!(
        unknown_rate_range(8_000.0, 12_000, NO_REPORT_RATE, r(0.0, 9_000.0)),
        (-12_000.0, 12_000.0)
    );
    assert_eq!(
        unknown_rate_range(8_000.0, 12_000, NO_REPORT_RATE, r(0.0, 800.0)),
        (-12_000.0, 12_000.0)
    );
}
