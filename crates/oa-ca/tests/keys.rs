//! The key table of the conflict-alert configuration and `ca_check` agree: each range of the
//! table is the range the check enforces, at both sides of each end. Every configuration value
//! here is a SYNTHETIC TEST VALUE.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_ca::keys::CA_KEYS;
use oa_ca::*;
use oa_safety::geom::{polygon_new, MAX_VERTICES};
use oa_safety::keys::{Bound, KeyDoc};

const S: i64 = 1_000_000_000;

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

fn cfg() -> CaConfig {
    CaConfig {
        max_tracks: 512,
        max_open: 512,
        max_candidates: 4096,
        look_ahead_ns: 120 * S,
        hysteresis_ns: 5 * S,
        work_budget: 1_000_000,
        eval_budget: 10_000,
        max_speed_mps: 700.0,
        r95_cap_m: 20_000.0,
        grid_band_m: 10_000.0,
        default_volume: vol(5000.0, 300.0),
        volumes: [vol(1.0, 1.0); MAX_VOLUMES],
        n_volumes: 0,
        development_settings: false,
        vrate_bound_fpm: DEFAULT_VRATE_BOUND_FPM,
    }
}

/// Sets the field a key names to `v`; false for a key with no single field of that name.
fn set(c: &mut CaConfig, name: &str, v: f64) -> bool {
    match name {
        "max_tracks" => c.max_tracks = v as usize,
        "max_open" => c.max_open = v as usize,
        "max_candidates" => c.max_candidates = v as usize,
        "look_ahead_ns" => c.look_ahead_ns = v as i64,
        "hysteresis_ns" => c.hysteresis_ns = v as i64,
        "vrate_bound_fpm" => c.vrate_bound_fpm = v,
        "work_budget" => c.work_budget = v as u64,
        "eval_budget" => c.eval_budget = v as usize,
        "max_speed_mps" => c.max_speed_mps = v,
        "r95_cap_m" => c.r95_cap_m = v,
        "grid_band_m" => c.grid_band_m = v,
        "n_volumes" => c.n_volumes = v as usize,
        "volume h_m" => c.default_volume.h_m = v,
        "volume v_ft" => c.default_volume.v_ft = v,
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
    let e = ca_check(&c).expect_err(key.name);
    assert!(names(e, key), "{} at {v}: refused as {e}", key.name);
}

fn not_refused_at(key: &KeyDoc, v: f64) {
    let mut c = cfg();
    assert!(set(&mut c, key.name, v));
    if let Err(e) = ca_check(&c) {
        assert!(!names(e, key), "{} at {v}: refused as {e}", key.name);
    }
}

// REQ: OA-CA-071
#[test]
fn every_range_of_the_key_table_is_the_range_ca_check_enforces() {
    let mut by_hand = Vec::new();
    for key in &CA_KEYS {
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
    assert_eq!(
        by_hand,
        [
            "volume alt_lo_ft",
            "volume alt_hi_ft",
            "volume lat_e7",
            "volume lon_e7",
            "volume polygon vertices"
        ]
    );
}

// REQ: OA-CA-071
#[test]
fn every_key_of_the_configuration_has_a_row_and_each_row_says_what_it_does() {
    // Naming every field makes a new field of the configuration fail to build here.
    let CaConfig {
        max_tracks: _,
        max_open: _,
        max_candidates: _,
        look_ahead_ns: _,
        hysteresis_ns: _,
        work_budget: _,
        eval_budget: _,
        max_speed_mps: _,
        r95_cap_m: _,
        grid_band_m: _,
        default_volume: _,
        volumes: _,
        n_volumes: _,
        development_settings: _,
        vrate_bound_fpm: _,
    } = cfg();
    let fields = [
        "max_tracks",
        "max_open",
        "max_candidates",
        "look_ahead_ns",
        "hysteresis_ns",
        "vrate_bound_fpm",
        "work_budget",
        "eval_budget",
        "max_speed_mps",
        "r95_cap_m",
        "grid_band_m",
        "n_volumes",
    ];
    let own: Vec<&str> = CA_KEYS
        .iter()
        .map(|k| k.name)
        .filter(|n| !n.starts_with("volume "))
        .collect();
    assert_eq!(own, fields);
    assert!(CA_KEYS.iter().any(|k| k.name == "volume h_m"));
    for (i, k) in CA_KEYS.iter().enumerate() {
        assert!(!k.ty.is_empty() && !k.unit.is_empty() && !k.purpose.is_empty());
        assert!(CA_KEYS[..i].iter().all(|o| o.name != k.name), "{}", k.name);
    }
}

// REQ: OA-CA-071
#[test]
fn the_area_and_altitude_band_rows_are_the_ranges_ca_check_enforces() {
    let with_box = |lat_min_e7, lat_max_e7, lon_min_e7, lon_max_e7| {
        let mut c = cfg();
        c.default_volume.area = Area::Box {
            lat_min_e7,
            lat_max_e7,
            lon_min_e7,
            lon_max_e7,
        };
        ca_check(&c)
    };
    let off = Err("volume box off the globe");
    assert_eq!(with_box(0, 900_000_000, 0, 1), Ok(()));
    assert_eq!(with_box(-900_000_000, 0, 0, 1), Ok(()));
    assert_eq!(with_box(0, 900_000_001, 0, 1), off);
    assert_eq!(with_box(-900_000_001, 0, 0, 1), off);
    assert_eq!(with_box(0, 1, 0, 1_800_000_000), Ok(()));
    assert_eq!(with_box(0, 1, -1_800_000_000, 0), Ok(()));
    assert_eq!(with_box(0, 1, 0, 1_800_000_001), off);
    assert_eq!(with_box(0, 1, -1_800_000_001, 0), off);
    assert_eq!(with_box(1, 1, 0, 1), Err("volume box empty or reversed"));

    let band = |lo, hi| {
        let mut c = cfg();
        c.default_volume.alt_lo_ft = lo;
        c.default_volume.alt_hi_ft = hi;
        ca_check(&c)
    };
    assert_eq!(band(500, 500), Ok(()));
    assert_eq!(band(501, 500), Err("volume altitude band reversed"));

    let ring = |n: usize| {
        let v: Vec<(i32, i32)> = (0..n)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / n as f64;
                ((a.sin() * 1.0e6) as i32, (a.cos() * 1.0e6) as i32)
            })
            .collect();
        let mut c = cfg();
        c.default_volume.area = Area::Polygon(polygon_new(&v).unwrap());
        ca_check(&c)
    };
    assert_eq!(ring(3), Ok(()));
    assert_eq!(ring(MAX_VERTICES), Ok(()));
    assert!(polygon_new(&[(0, 0), (1, 1)]).is_err());
}

/// The checks of `ca_check` before the key table, with their numbers written out.
fn original_ca_check(c: &CaConfig) -> Result<(), &'static str> {
    let pos = |x: f64| x.is_finite() && x > 0.0;
    if c.max_tracks == 0 || c.max_tracks > 1 << 20 {
        return Err("max_tracks");
    }
    if c.max_open == 0 || c.max_open > 1 << 20 {
        return Err("max_open");
    }
    if c.max_candidates == 0 || c.max_candidates > 1 << 27 {
        return Err("max_candidates");
    }
    if c.look_ahead_ns <= 0 || (c.look_ahead_ns as f64) > 1.0e4 * 1.0e9 {
        return Err("look_ahead_ns");
    }
    if c.hysteresis_ns <= 0 {
        return Err("hysteresis_ns");
    }
    if !(c.vrate_bound_fpm >= 2_000.0 && c.vrate_bound_fpm < 6.0e4) {
        return Err("vrate_bound_fpm");
    }
    if c.work_budget == 0 {
        return Err("work_budget");
    }
    if c.eval_budget == 0 {
        return Err("eval_budget");
    }
    if !(pos(c.max_speed_mps) && c.max_speed_mps <= 1.0e3) {
        return Err("max_speed_mps");
    }
    if !(pos(c.r95_cap_m) && c.r95_cap_m <= R95_CAP_M) {
        return Err("r95_cap_m");
    }
    if !(c.grid_band_m.is_finite() && (1_000.0..=1.0e6).contains(&c.grid_band_m)) {
        return Err("grid_band_m");
    }
    if c.n_volumes > MAX_VOLUMES {
        return Err("n_volumes");
    }
    let used = std::iter::once(&c.default_volume).chain(c.volumes.iter().take(c.n_volumes));
    let mut h_max = 0.0_f64;
    for v in used {
        if !(pos(v.h_m) && v.h_m <= 1.0e5) {
            return Err("volume h_m");
        }
        if v.h_m < 926.0 {
            return Err("volume h_m below 0.5 NM");
        }
        if !(pos(v.v_ft) && v.v_ft <= 1.0e5) {
            return Err("volume v_ft");
        }
        if v.v_ft < 200.0 {
            return Err("volume v_ft below 200 ft");
        }
        if v.alt_lo_ft > v.alt_hi_ft {
            return Err("volume altitude band reversed");
        }
        h_max = h_max.max(v.h_m);
    }
    let reach = c.look_ahead_ns as f64 / 1.0e9 * 2.0 * c.max_speed_mps + h_max + 2.0 * c.r95_cap_m;
    if reach * 1.02 > 1.0e6 {
        return Err("look-ahead reach beyond the solver bound");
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
    v.extend([926.0, 925.9, 200.0, 199.9, 5000.0, 99_999.0, 100_001.0]);
    v
}

// REQ: OA-CA-071
#[test]
fn ca_check_gives_the_result_of_the_original_checks_on_boundary_values() {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let pools: Vec<(&KeyDoc, Vec<f64>)> = CA_KEYS.iter().map(|k| (k, pool(k))).collect();
    let (mut ok, mut refused) = (0, 0);
    for _ in 0..40_000 {
        let mut c = cfg();
        for (key, values) in &pools {
            if next() % 3 == 0 {
                set(
                    &mut c,
                    key.name,
                    values[(next() % values.len() as u64) as usize],
                );
            }
        }
        let want = original_ca_check(&c);
        assert_eq!(
            ca_check(&c),
            want,
            "{:?}",
            (c.look_ahead_ns, c.max_speed_mps, c.n_volumes)
        );
        if want.is_ok() {
            ok += 1;
        } else {
            refused += 1;
        }
    }
    // Both outcomes are common, so the comparison is not of refusals only.
    assert!(ok > 2_000 && refused > 2_000, "{ok} {refused}");
}
