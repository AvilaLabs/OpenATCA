//! The key table of the MSAW configuration and `msaw_check` agree: each range of the table is the
//! range the check enforces, at both sides of each end. Every configuration value here is made up
//! for the test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_msaw::keys::MSAW_KEYS;
use oa_msaw::*;
use oa_safety::keys::{Bound, KeyDoc};

const S: i64 = 1_000_000_000;

fn cfg() -> MsawConfig {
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
fn corridor() -> Corridor {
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

/// Sets the field a key names to `v`; false for a key with no single field of that name.
fn set(c: &mut MsawConfig, name: &str, v: f64) -> bool {
    match name {
        "max_tracks" => c.max_tracks = v as usize,
        "max_open" => c.max_open = v as usize,
        "track_budget" => c.track_budget = v as usize,
        "look_ahead_s" => c.look_ahead_s = v,
        "warning_s" => c.warning_s = v,
        "samples" => c.samples = v as usize,
        "hysteresis_ns" => c.hysteresis_ns = v as i64,
        "terrain_clearance_ft" => c.terrain_clearance_ft = v as i32,
        "obstacle_clearance_ft" => c.obstacle_clearance_ft = v as i32,
        "approach_allowance_ft" => c.approach_allowance_ft = v as i32,
        "approach_min_clearance_ft" => c.approach_min_clearance_ft = v as i32,
        "departure_min_clearance_ft" => c.departure_min_clearance_ft = v as i32,
        "max_speed_mps" => c.max_speed_mps = v,
        "wide_degrade_share" => c.wide_degrade_share = v,
        "max_altitude_age_s" => c.max_altitude_age_s = v,
        "stale_hold_s" => c.stale_hold_s = v,
        "altitude_loss_degrade_share" => c.altitude_loss_degrade_share = v,
        "terminal_lookahead_s" => c.terminal_lookahead_s = v,
        "capture_heading_deg" => c.capture_heading_deg = v,
        "velocity_uncertainty_mps" => c.velocity_uncertainty_mps = v,
        _ => return false,
    }
    true
}

fn step_down(key: &KeyDoc, v: f64) -> f64 {
    if key.ty == "f64" {
        v.next_down()
    } else {
        v - 1.0
    }
}

fn step_up(key: &KeyDoc, v: f64) -> f64 {
    if key.ty == "f64" {
        v.next_up()
    } else {
        v + 1.0
    }
}

/// True when the refusal names the key (a key may add words after its name).
fn names(err: &str, key: &KeyDoc) -> bool {
    err == key.name || err.starts_with(&format!("{} ", key.name))
}

fn refused_at(key: &KeyDoc, v: f64) {
    let mut c = cfg();
    assert!(set(&mut c, key.name, v));
    let e = msaw_check(&c).expect_err(key.name);
    assert!(names(e, key), "{} at {v}: refused as {e}", key.name);
}

fn not_refused_at(key: &KeyDoc, v: f64) {
    let mut c = cfg();
    assert!(set(&mut c, key.name, v));
    if let Err(e) = msaw_check(&c) {
        assert!(!names(e, key), "{} at {v}: refused as {e}", key.name);
    }
}

// REQ: OA-MSAW-206
#[test]
fn every_range_of_the_key_table_is_the_range_msaw_check_enforces() {
    let mut by_hand = Vec::new();
    for key in &MSAW_KEYS {
        if !set(&mut cfg(), key.name, 1.0) {
            by_hand.push(key.name);
            continue;
        }
        match key.min {
            Bound::Incl(m) => {
                not_refused_at(key, m);
                // An unsigned field cannot hold a value below zero.
                if m > 0.0 || !key.ty.starts_with('u') {
                    refused_at(key, step_down(key, m));
                }
            }
            Bound::Excl(m) => {
                refused_at(key, m);
                not_refused_at(key, step_up(key, m));
            }
            Bound::Unbounded | Bound::Field(_) => {}
        }
        match key.max {
            Bound::Incl(m) => {
                not_refused_at(key, m);
                refused_at(key, step_up(key, m));
            }
            Bound::Excl(m) => {
                refused_at(key, m);
                not_refused_at(key, step_down(key, m));
            }
            Bound::Unbounded | Bound::Field(_) => {}
        }
        if key.ty == "f64" {
            refused_at(key, f64::NAN);
            refused_at(key, f64::INFINITY);
        }
    }
    assert_eq!(by_hand, ["max_tracks times samples", "corridors"]);
}

// REQ: OA-MSAW-206
#[test]
fn the_bounds_set_by_another_key_are_checked_against_that_key() {
    let with = |f: &dyn Fn(&mut MsawConfig)| {
        let mut c = cfg();
        f(&mut c);
        msaw_check(&c)
    };
    assert_eq!(with(&|c| c.warning_s = 60.0), Ok(()));
    assert_eq!(
        with(&|c| c.warning_s = 60.000_000_000_000_01),
        Err("warning_s")
    );
    assert_eq!(with(&|c| c.stale_hold_s = 12.0), Ok(()));
    assert_eq!(
        with(&|c| c.stale_hold_s = 11.999_999_999_999_998),
        Err("stale_hold_s")
    );
    assert_eq!(with(&|c| c.terminal_lookahead_s = 60.0), Ok(()));
    assert_eq!(
        with(&|c| c.terminal_lookahead_s = 60.000_000_000_000_01),
        Err("terminal_lookahead_s")
    );
}

// REQ: OA-MSAW-206
#[test]
fn the_derived_and_listed_rows_are_the_ranges_msaw_check_enforces() {
    let points = |tracks: usize, samples: usize| {
        let mut c = cfg();
        c.max_tracks = tracks;
        c.samples = samples;
        msaw_check(&c)
    };
    assert_eq!(points(1 << 20, 16), Ok(()));
    assert_eq!(points(1 << 20, 17), Err("max_tracks times samples"));
    let corridors = |n: usize| {
        let mut c = cfg();
        c.corridors = vec![corridor(); n].into_boxed_slice();
        msaw_check(&c)
    };
    assert_eq!(corridors(0), Ok(()));
    assert_eq!(corridors(MAX_CORRIDORS), Ok(()));
    assert_eq!(corridors(MAX_CORRIDORS + 1), Err("corridors"));
}

// REQ: OA-MSAW-206
#[test]
fn every_key_of_the_configuration_has_a_row_and_each_row_says_what_it_does() {
    // Naming every field makes a new field of the configuration fail to build here.
    let MsawConfig {
        max_tracks: _,
        max_open: _,
        track_budget: _,
        look_ahead_s: _,
        warning_s: _,
        samples: _,
        hysteresis_ns: _,
        terrain_clearance_ft: _,
        obstacle_clearance_ft: _,
        max_speed_mps: _,
        wide_degrade_share: _,
        approach_allowance_ft: _,
        approach_min_clearance_ft: _,
        departure_min_clearance_ft: _,
        velocity_uncertainty_mps: _,
        max_altitude_age_s: _,
        stale_hold_s: _,
        altitude_loss_degrade_share: _,
        terminal_lookahead_s: _,
        capture_heading_deg: _,
        corridors: _,
    } = cfg();
    let fields = [
        "max_tracks",
        "max_open",
        "track_budget",
        "look_ahead_s",
        "warning_s",
        "samples",
        "hysteresis_ns",
        "terrain_clearance_ft",
        "obstacle_clearance_ft",
        "approach_allowance_ft",
        "approach_min_clearance_ft",
        "departure_min_clearance_ft",
        "max_speed_mps",
        "wide_degrade_share",
        "max_altitude_age_s",
        "stale_hold_s",
        "altitude_loss_degrade_share",
        "terminal_lookahead_s",
        "capture_heading_deg",
        "velocity_uncertainty_mps",
        "corridors",
    ];
    let mut own: Vec<&str> = MSAW_KEYS.iter().map(|k| k.name).collect();
    own.retain(|n| *n != "max_tracks times samples");
    assert_eq!(own, fields);
    for (i, k) in MSAW_KEYS.iter().enumerate() {
        assert!(!k.ty.is_empty() && !k.unit.is_empty() && !k.purpose.is_empty());
        assert!(
            MSAW_KEYS[..i].iter().all(|o| o.name != k.name),
            "{}",
            k.name
        );
    }
}

/// The checks of `msaw_check` before the key table (without the corridors), numbers written out.
fn original_msaw_check(c: &MsawConfig) -> Result<(), &'static str> {
    let pos = |x: f64| x.is_finite() && x > 0.0;
    if c.max_tracks == 0 || c.max_tracks > 1 << 20 {
        return Err("max_tracks");
    }
    if c.max_open == 0 || c.max_open > 1 << 20 {
        return Err("max_open");
    }
    if c.track_budget == 0 {
        return Err("track_budget");
    }
    if !(pos(c.look_ahead_s) && c.look_ahead_s <= 600.0) {
        return Err("look_ahead_s");
    }
    if !(c.warning_s.is_finite() && c.warning_s >= 0.0 && c.warning_s <= c.look_ahead_s) {
        return Err("warning_s");
    }
    if c.samples < 2 || c.samples > 32 {
        return Err("samples");
    }
    if c.max_tracks.saturating_mul(c.samples) > 1 << 24 {
        return Err("max_tracks times samples");
    }
    if c.hysteresis_ns <= 0 {
        return Err("hysteresis_ns");
    }
    for (v, name) in [
        (c.terrain_clearance_ft, "terrain_clearance_ft"),
        (c.obstacle_clearance_ft, "obstacle_clearance_ft"),
        (c.approach_allowance_ft, "approach_allowance_ft"),
        (c.approach_min_clearance_ft, "approach_min_clearance_ft"),
        (c.departure_min_clearance_ft, "departure_min_clearance_ft"),
    ] {
        if !(0..=100_000).contains(&v) {
            return Err(name);
        }
    }
    if !(pos(c.max_speed_mps) && c.max_speed_mps <= 1.0e3) {
        return Err("max_speed_mps");
    }
    if !(c.wide_degrade_share.is_finite()
        && c.wide_degrade_share >= 0.0
        && c.wide_degrade_share <= 1.0)
    {
        return Err("wide_degrade_share");
    }
    if !(c.max_altitude_age_s.is_finite() && c.max_altitude_age_s > 0.0) {
        return Err("max_altitude_age_s");
    }
    if !(c.stale_hold_s.is_finite()
        && c.stale_hold_s >= c.max_altitude_age_s
        && c.stale_hold_s <= 600.0)
    {
        return Err("stale_hold_s");
    }
    if !(c.altitude_loss_degrade_share.is_finite()
        && c.altitude_loss_degrade_share >= 0.0
        && c.altitude_loss_degrade_share <= 1.0)
    {
        return Err("altitude_loss_degrade_share");
    }
    if !(c.terminal_lookahead_s.is_finite()
        && c.terminal_lookahead_s > 0.0
        && c.terminal_lookahead_s <= c.look_ahead_s)
    {
        return Err("terminal_lookahead_s");
    }
    if !(c.capture_heading_deg.is_finite()
        && c.capture_heading_deg > 0.0
        && c.capture_heading_deg <= 90.0)
    {
        return Err("capture_heading_deg");
    }
    if !(c.velocity_uncertainty_mps.is_finite()
        && c.velocity_uncertainty_mps >= 0.0
        && c.velocity_uncertainty_mps <= 1.0e3)
    {
        return Err("velocity_uncertainty_mps");
    }
    let half_step = c.look_ahead_s / ((c.samples - 1) as f64) / 2.0;
    if 10_000.0 + c.velocity_uncertainty_mps * c.look_ahead_s + c.max_speed_mps * half_step > 2.0e5
    {
        return Err("look_ahead_s and samples: query radius beyond the bound");
    }
    Ok(())
}

/// Values worth trying for a key: its bounds and their neighbours, and the odd numbers.
fn pool(key: &KeyDoc) -> Vec<f64> {
    let mut v = vec![
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -1.0,
        1.0,
        2.0,
        1.0e7,
    ];
    for b in [key.min, key.max] {
        if let Bound::Incl(m) | Bound::Excl(m) = b {
            v.extend([m, step_down(key, m), step_up(key, m)]);
        }
    }
    v.extend([12.0, 11.9, 30.0, 59.9, 60.0, 60.1, 20.0, 100.0, 16.0, 17.0]);
    v
}

// REQ: OA-MSAW-206
#[test]
fn msaw_check_gives_the_result_of_the_original_checks_on_boundary_values() {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let pools: Vec<(&KeyDoc, Vec<f64>)> = MSAW_KEYS.iter().map(|k| (k, pool(k))).collect();
    let (mut ok, mut refused) = (0, 0);
    for _ in 0..40_000 {
        let mut c = cfg();
        for (key, values) in &pools {
            if next() % 4 == 0 {
                set(
                    &mut c,
                    key.name,
                    values[(next() % values.len() as u64) as usize],
                );
            }
        }
        let want = original_msaw_check(&c);
        assert_eq!(
            msaw_check(&c),
            want,
            "{:?}",
            (c.max_tracks, c.look_ahead_s, c.samples)
        );
        if want.is_ok() {
            ok += 1;
        } else {
            refused += 1;
        }
    }
    assert!(ok > 2_000 && refused > 2_000, "{ok} {refused}");
}
