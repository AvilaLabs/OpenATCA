//! Stage timing of one cycle at 10,000 tracks. Ignored unless asked for, in a release build: it
//! always fails, because its failure text is the report (with the oa-ca one, if that test wrote
//! its file to the temp directory first). The floor lookup here is a constant, so its time is the
//! cost of the call and not of any terrain data.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use oa_msaw::*;
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::state_table_new;
use std::time::Instant;

const S: i64 = 1_000_000_000;

fn config(n: usize) -> MsawConfig {
    MsawConfig {
        max_tracks: n,
        max_open: 4_096,
        track_budget: n,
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

fn floor() -> FloorSample {
    FloorSample {
        terrain_ft: 3_000,
        obstacle_ft: FLOOR_NONE,
        obstacle_covered: true,
        mva_ft: 4_000,
        gtm_clearance_ft: FLOOR_NONE,
        apt_clearance_ft: FLOOR_NONE,
        apt_ceiling_ft: FLOOR_NONE,
    }
}

#[test]
#[ignore = "timing harness, run in release"]
fn stage_timing_of_one_cycle_at_ten_thousand_tracks() {
    if cfg!(debug_assertions) {
        return;
    }
    let n = 10_000usize;
    let mut rows = Vec::new();
    let mut seed = 7u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    for k in 0..n {
        rows.push(MsawTrack {
            lat_deg: 25.0 + 23.0 * next(),
            lon_deg: -120.0 + 50.0 * next(),
            addr: k as u32 + 1,
            vel_east_mps: (next() * 250.0) as f32,
            vel_north_mps: (next() * 250.0) as f32,
            r95_m: 50.0,
            alt_ft: (3_500.0 + next() * 30_000.0) as f32,
            vrate_fpm: ((next() - 0.5) * 3_000.0) as f32,
            flags: 0,
            ground: AIRBORNE,
            alt_age_s: 1.0,
            alt_change_10s_ft: 0.0,
            ground_ft: f32::NAN,
        });
    }
    let mut report = String::from("MSAW STAGE TIMING (ms)\n");
    for rep in 0..4u32 {
        let mut st = msaw_new(&config(n)).unwrap();
        let mut alerts = alert_log_new(4_096).unwrap();
        let mut skips = skip_log_new(4_096).unwrap();
        let mut net = state_table_new(10 * S, 2 * S).unwrap();
        let mut inh: Box<InhibitTable> = Box::new(inhibits_new());
        msaw_plan(&mut st, 10 * S, &rows, &mut skips);
        let floors: Vec<FloorSample> = msaw_points(&st).iter().map(|_| floor()).collect();
        msaw_evaluate(
            &mut st,
            &floors,
            &mut alerts,
            &mut skips,
            &mut net,
            &mut inh,
        );
        let t0 = Instant::now();
        let planned = msaw_plan(&mut st, 15 * S, &rows, &mut skips);
        let t1 = Instant::now();
        let floors: Vec<FloorSample> = msaw_points(&st).iter().map(|_| floor()).collect();
        let t2 = Instant::now();
        let out = msaw_evaluate(
            &mut st,
            &floors,
            &mut alerts,
            &mut skips,
            &mut net,
            &mut inh,
        );
        let t3 = Instant::now();
        let ms = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1e3;
        report.push_str(&format!(
            "rep{rep} planned={planned} points={} alerts_opened={} plan {:.3} lookup_call {:.3} evaluate {:.3}\n",
            floors.len(),
            out.stats.opened,
            ms(t0, t1),
            ms(t1, t2),
            ms(t2, t3)
        ));
    }
    let ca = std::fs::read_to_string(std::env::temp_dir().join("oa_ca_stage_report.txt"))
        .unwrap_or_else(|_| String::from("no oa-ca report\n"));
    panic!("{ca}{report}");
}
